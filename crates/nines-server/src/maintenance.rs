//! Fenêtres de maintenance : les checks continuent, mais aucune alerte ne s'ouvre ni ne relance.
use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{MySqlConnection, MySqlPool};

use crate::auth::{Editor, Viewer};
use crate::error::{ApiError, ApiResult};

pub async fn active_for(conn: &mut MySqlConnection, app_id: u64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM maintenances m JOIN maintenance_apps ma ON ma.maintenance_id = m.id
                       WHERE ma.app_id = ? AND NOW(3) >= m.starts_at AND NOW(3) < m.ends_at)",
    )
    .bind(app_id)
    .fetch_one(conn)
    .await
}

/// Apps actuellement en maintenance (pour l'affichage).
pub async fn active_apps(pool: &MySqlPool) -> Result<Vec<u64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT ma.app_id FROM maintenances m JOIN maintenance_apps ma ON ma.maintenance_id = m.id
         WHERE NOW(3) >= m.starts_at AND NOW(3) < m.ends_at",
    )
    .fetch_all(pool)
    .await
}

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Maintenance {
    pub id: u64,
    pub title: String,
    pub message: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub public: bool,
}

impl Maintenance {
    pub fn state(&self) -> &'static str {
        let now = Utc::now();
        if now < self.starts_at {
            "scheduled"
        } else if now < self.ends_at {
            "in_progress"
        } else {
            "completed"
        }
    }
}

/// `scope` : "upcoming" (en cours + à venir), "past" ou "all".
pub async fn list(pool: &MySqlPool, scope: &str, public_only: bool) -> ApiResult<Vec<Maintenance>> {
    Ok(sqlx::query_as(
        "SELECT id, title, message, starts_at, ends_at, public FROM maintenances
         WHERE (? = 'all' OR (? = 'upcoming' AND ends_at > NOW(3)) OR (? = 'past' AND ends_at <= NOW(3)))
           AND (NOT ? OR public)
         ORDER BY CASE WHEN ? = 'past' THEN -UNIX_TIMESTAMP(starts_at) ELSE UNIX_TIMESTAMP(starts_at) END LIMIT 200",
    )
    .bind(scope)
    .bind(scope)
    .bind(scope)
    .bind(public_only)
    .bind(scope)
    .fetch_all(pool)
    .await?)
}

pub async fn fetch(pool: &MySqlPool, id: u64) -> ApiResult<Maintenance> {
    Ok(sqlx::query_as(
        "SELECT id, title, message, starts_at, ends_at, public FROM maintenances WHERE id = ?",
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

pub async fn apps_of(pool: &MySqlPool, id: u64) -> Result<Vec<(u64, String)>, sqlx::Error> {
    sqlx::query_as("SELECT a.id, COALESCE(a.public_name, a.name) FROM maintenance_apps ma JOIN apps a ON a.id = ma.app_id WHERE ma.maintenance_id = ? ORDER BY a.name")
        .bind(id)
        .fetch_all(pool)
        .await
}

#[derive(Deserialize, Clone)]
pub struct Input {
    pub title: String,
    #[serde(default)]
    pub message: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    #[serde(default = "yes")]
    pub public: bool,
    #[serde(default)]
    pub app_ids: Vec<u64>,
}

fn yes() -> bool {
    true
}

/// Les formulaires envoient "2026-11-28T18:00" (datetime-local), interprété en UTC.
pub fn parse_local(v: &str) -> ApiResult<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(v.trim(), "%Y-%m-%dT%H:%M")
        .map(|n| n.and_utc())
        .map_err(|_| ApiError::BadRequest("invalid date".into()))
}

fn validate(i: &Input) -> ApiResult<String> {
    let title = i.title.trim();
    if !(1..=200).contains(&title.chars().count()) {
        return Err(ApiError::BadRequest(
            "title must be 1 to 200 characters".into(),
        ));
    }
    if i.ends_at <= i.starts_at {
        return Err(ApiError::BadRequest(
            "the window must end after it starts".into(),
        ));
    }
    if (i.ends_at - i.starts_at).num_days() > 30 {
        return Err(ApiError::BadRequest(
            "a window can last 30 days at most".into(),
        ));
    }
    if i.message.chars().count() > 5000 {
        return Err(ApiError::BadRequest("message is too long".into()));
    }
    if i.app_ids.is_empty() {
        return Err(ApiError::BadRequest("select at least one app".into()));
    }
    Ok(title.to_owned())
}

pub async fn save(pool: &MySqlPool, id: Option<u64>, i: &Input, author: u64) -> ApiResult<u64> {
    let title = validate(i)?;
    let created = id.is_none();
    let mut tx = pool.begin().await?;
    let id = match id {
        Some(id) => {
            let res = sqlx::query("UPDATE maintenances SET title = ?, message = ?, starts_at = ?, ends_at = ?, public = ? WHERE id = ?")
                .bind(&title)
                .bind(i.message.trim())
                .bind(i.starts_at)
                .bind(i.ends_at)
                .bind(i.public)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            if res.rows_affected() == 0 && !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM maintenances WHERE id = ?)").bind(id).fetch_one(&mut *tx).await? {
                return Err(ApiError::NotFound);
            }
            sqlx::query("DELETE FROM maintenance_apps WHERE maintenance_id = ?").bind(id).execute(&mut *tx).await?;
            // Fenêtre repoussée dans le futur : son début sera de nouveau annoncé.
            sqlx::query("UPDATE maintenances SET start_announced = FALSE WHERE id = ? AND starts_at > NOW(3)").bind(id).execute(&mut *tx).await?;
            id
        }
        None => sqlx::query("INSERT INTO maintenances (title, message, starts_at, ends_at, public, created_by) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&title)
            .bind(i.message.trim())
            .bind(i.starts_at)
            .bind(i.ends_at)
            .bind(i.public)
            .bind(author)
            .execute(&mut *tx)
            .await?
            .last_insert_id(),
    };
    for app in &i.app_ids {
        sqlx::query("INSERT IGNORE INTO maintenance_apps (maintenance_id, app_id) VALUES (?, ?)")
            .bind(id)
            .bind(app)
            .execute(&mut *tx)
            .await?;
    }
    // Planifiée à l'avance : annoncée aux abonnés maintenant ; son début le sera par le worker.
    if created && i.starts_at > chrono::Utc::now() {
        crate::subscribers::on_maintenance(&mut tx, id, "scheduled").await?;
    }
    tx.commit().await?;
    Ok(id)
}

pub async fn remove(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let res = sqlx::query("DELETE FROM maintenances WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Termine une maintenance en cours maintenant.
pub async fn end_now(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    sqlx::query("UPDATE maintenances SET ends_at = GREATEST(starts_at + INTERVAL 1 SECOND, NOW(3)) WHERE id = ? AND ends_at > NOW(3)")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn full(pool: &MySqlPool, id: u64) -> ApiResult<serde_json::Value> {
    let m = fetch(pool, id).await?;
    let apps: Vec<u64> = apps_of(pool, id)
        .await?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    Ok(serde_json::json!({ "maintenance": m, "state": m.state(), "app_ids": apps }))
}

#[derive(Deserialize)]
pub struct ListQuery {
    scope: Option<String>,
}

pub async fn api_list(
    _: Viewer,
    pool: Data<MySqlPool>,
    q: web::Query<ListQuery>,
) -> ApiResult<HttpResponse> {
    let scope = q.scope.as_deref().unwrap_or("all");
    if !matches!(scope, "all" | "upcoming" | "past") {
        return Err(ApiError::BadRequest(
            "scope must be all, upcoming or past".into(),
        ));
    }
    Ok(HttpResponse::Ok().json(list(&pool, scope, false).await?))
}

pub async fn api_get(
    _: Viewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(full(&pool, id.into_inner()).await?))
}

pub async fn api_create(
    Editor(user): Editor,
    pool: Data<MySqlPool>,
    body: web::Json<Input>,
) -> ApiResult<HttpResponse> {
    let id = save(&pool, None, &body, user.id).await?;
    Ok(HttpResponse::Created().json(full(&pool, id).await?))
}

pub async fn api_update(
    Editor(user): Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<Input>,
) -> ApiResult<HttpResponse> {
    let id = save(&pool, Some(id.into_inner()), &body, user.id).await?;
    Ok(HttpResponse::Ok().json(full(&pool, id).await?))
}

pub async fn api_delete(
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    remove(&pool, id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}
