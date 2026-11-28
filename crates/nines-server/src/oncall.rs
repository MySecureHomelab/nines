//! Plannings d'astreinte : rotation des membres tous les N jours depuis une date de départ.
use actix_web::{HttpResponse, web, web::Data};
use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{MySqlConnection, MySqlPool};

use crate::apps::valid_name;
use crate::auth::{Editor, Viewer};
use crate::error::{ApiError, ApiResult};

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Schedule {
    pub id: u64,
    pub name: String,
    pub rotation_days: u16,
    pub starts_on: NaiveDate,
}

/// Index du membre d'astreinte un jour donné.
pub fn index_on(
    starts_on: NaiveDate,
    rotation_days: u16,
    members: usize,
    today: NaiveDate,
) -> Option<usize> {
    if members == 0 {
        return None;
    }
    let days = (today - starts_on).num_days().max(0);
    Some((days / i64::from(rotation_days.max(1))) as usize % members)
}

#[derive(Serialize)]
pub struct ScheduleView {
    #[serde(flatten)]
    pub schedule: Schedule,
    pub members: Vec<(u64, String)>,
    pub on_call: Option<String>,
    pub next: Option<String>,
}

async fn members(conn: &mut MySqlConnection, id: u64) -> Result<Vec<(u64, String)>, sqlx::Error> {
    sqlx::query_as("SELECT u.id, u.email FROM oncall_members m JOIN users u ON u.id = m.user_id WHERE m.schedule_id = ? ORDER BY m.position")
        .bind(id)
        .fetch_all(conn)
        .await
}

pub async fn views(conn: &mut MySqlConnection) -> Result<Vec<ScheduleView>, sqlx::Error> {
    let schedules: Vec<Schedule> = sqlx::query_as(
        "SELECT id, name, rotation_days, starts_on FROM oncall_schedules ORDER BY name",
    )
    .fetch_all(&mut *conn)
    .await?;
    let today = Utc::now().date_naive();
    let mut out = Vec::with_capacity(schedules.len());
    for s in schedules {
        let m = members(&mut *conn, s.id).await?;
        let idx = index_on(s.starts_on, s.rotation_days, m.len(), today);
        out.push(ScheduleView {
            on_call: idx.map(|i| m[i].1.clone()),
            next: idx
                .filter(|_| m.len() > 1)
                .map(|i| m[(i + 1) % m.len()].1.clone()),
            members: m,
            schedule: s,
        });
    }
    Ok(out)
}

/// "alice@x (Primary), bob@y (Database)" — ajouté aux notifications.
pub async fn current(conn: &mut MySqlConnection) -> Result<Option<String>, sqlx::Error> {
    let parts: Vec<String> = views(conn)
        .await?
        .into_iter()
        .filter_map(|v| v.on_call.map(|who| format!("{who} ({})", v.schedule.name)))
        .collect();
    Ok((!parts.is_empty()).then(|| parts.join(", ")))
}

#[derive(Deserialize)]
pub struct Input {
    pub name: String,
    pub rotation_days: u16,
    pub starts_on: NaiveDate,
    #[serde(default)]
    pub member_ids: Vec<u64>,
}

pub async fn save(pool: &MySqlPool, id: Option<u64>, i: &Input) -> ApiResult<u64> {
    let name = valid_name(&i.name)?;
    if !(1..=90).contains(&i.rotation_days) {
        return Err(ApiError::BadRequest("rotation must be 1 to 90 days".into()));
    }
    let mut tx = pool.begin().await?;
    let id = match id {
        Some(id) => {
            let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM oncall_schedules WHERE id = ?)")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
            if !exists {
                return Err(ApiError::NotFound);
            }
            sqlx::query("UPDATE oncall_schedules SET name = ?, rotation_days = ?, starts_on = ? WHERE id = ?")
                .bind(&name)
                .bind(i.rotation_days)
                .bind(i.starts_on)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM oncall_members WHERE schedule_id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            id
        }
        None => sqlx::query(
            "INSERT INTO oncall_schedules (name, rotation_days, starts_on) VALUES (?, ?, ?)",
        )
        .bind(&name)
        .bind(i.rotation_days)
        .bind(i.starts_on)
        .execute(&mut *tx)
        .await?
        .last_insert_id(),
    };
    for (pos, user) in i.member_ids.iter().enumerate() {
        sqlx::query("INSERT INTO oncall_members (schedule_id, position, user_id) VALUES (?, ?, ?)")
            .bind(id)
            .bind(pos as u16)
            .bind(user)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(id)
}

pub async fn remove(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let res = sqlx::query("DELETE FROM oncall_schedules WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub async fn api_list(_: Viewer, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    let mut conn = pool.acquire().await?;
    Ok(HttpResponse::Ok().json(views(&mut conn).await?))
}

pub async fn api_create(
    _: Editor,
    pool: Data<MySqlPool>,
    body: web::Json<Input>,
) -> ApiResult<HttpResponse> {
    let id = save(&pool, None, &body).await?;
    Ok(HttpResponse::Created().json(serde_json::json!({ "id": id })))
}

pub async fn api_update(
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<Input>,
) -> ApiResult<HttpResponse> {
    save(&pool, Some(id.into_inner()), &body).await?;
    Ok(HttpResponse::NoContent().finish())
}

pub async fn api_delete(
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    remove(&pool, id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}

#[cfg(test)]
mod tests {
    use super::index_on;
    use chrono::NaiveDate;

    #[test]
    fn rotation_cycles_through_members() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let d = |n| start + chrono::Duration::days(n);
        assert_eq!(index_on(start, 7, 3, d(0)), Some(0));
        assert_eq!(index_on(start, 7, 3, d(6)), Some(0));
        assert_eq!(index_on(start, 7, 3, d(7)), Some(1));
        assert_eq!(index_on(start, 7, 3, d(21)), Some(0));
        assert_eq!(
            index_on(start, 7, 3, start - chrono::Duration::days(5)),
            Some(0),
            "before start: first member"
        );
        assert_eq!(index_on(start, 7, 0, d(3)), None);
    }
}
