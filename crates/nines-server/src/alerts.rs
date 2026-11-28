//! Moteur d'alertes : transforme les checks en épisodes de panne et met les notifications en file.
use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{MySql, MySqlPool, Transaction};

use crate::auth::Admin;
use crate::channels;
use crate::error::{ApiError, ApiResult};
use crate::incidents;
use crate::notify::{Event, human_duration};

/// Résultat d'un check tel que le moteur en a besoin.
pub struct CheckResult<'a> {
    pub up: bool,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u32>,
    pub error: Option<&'a str>,
}

#[derive(sqlx::FromRow)]
struct AppState {
    name: String,
    url: String,
    group_name: Option<String>,
    alert_after: u8,
    consecutive_failures: u32,
    auto_incident: String,
}

/// À appeler dans la transaction qui enregistre le check.
/// Down : ouvre une alerte au N-ième échec consécutif. Up : résout l'alerte ouverte.
pub async fn on_check(
    tx: &mut Transaction<'_, MySql>,
    app_id: u64,
    instance: &str,
    c: &CheckResult<'_>,
) -> Result<(), sqlx::Error> {
    let app: AppState = sqlx::query_as(
        "SELECT a.name, a.url, g.name AS group_name, a.alert_after, a.consecutive_failures,
                CAST(a.auto_incident AS CHAR) AS auto_incident
         FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id WHERE a.id = ? FOR UPDATE",
    )
    .bind(app_id)
    .fetch_one(&mut **tx)
    .await?;
    let open: Option<(u64, DateTime<Utc>, Option<String>)> =
        sqlx::query_as("SELECT id, started_at, cause FROM alerts WHERE app_id = ? AND resolved_at IS NULL ORDER BY id DESC LIMIT 1")
            .bind(app_id)
            .fetch_optional(&mut **tx)
            .await?;

    let failures = if c.up {
        0
    } else {
        app.consecutive_failures + 1
    };
    sqlx::query("UPDATE apps SET consecutive_failures = ? WHERE id = ?")
        .bind(failures)
        .bind(app_id)
        .execute(&mut **tx)
        .await?;

    let mut ev = Event {
        event: String::new(),
        instance: instance.to_owned(),
        app_id: Some(app_id),
        app_name: app.name,
        app_url: app.url,
        group: app.group_name,
        alert_id: None,
        started_at: None,
        resolved_at: None,
        cause: c.error.map(str::to_owned),
        http_status: c.http_status,
        latency_ms: c.latency_ms,
        link: None,
    };

    match (c.up, open) {
        (false, None) if failures >= u32::from(app.alert_after) => {
            let id = sqlx::query("INSERT INTO alerts (app_id, cause) VALUES (?, ?)")
                .bind(app_id)
                .bind(c.error)
                .execute(&mut **tx)
                .await?
                .last_insert_id();
            let started: DateTime<Utc> =
                sqlx::query_scalar("SELECT started_at FROM alerts WHERE id = ?")
                    .bind(id)
                    .fetch_one(&mut **tx)
                    .await?;
            ev.event = "down".into();
            ev.alert_id = Some(id);
            ev.started_at = Some(started);
            ev.link = channels::public_link(&format!("/admin/alerts/{id}"));
            incidents::on_alert_opened(
                tx,
                app_id,
                &ev.app_name,
                id,
                c.error,
                &app.auto_incident,
                failures,
            )
            .await?;
            enqueue(tx, app_id, id, &ev).await
        }
        (true, Some((id, started, cause))) => {
            sqlx::query("UPDATE alerts SET resolved_at = NOW(3) WHERE id = ?")
                .bind(id)
                .execute(&mut **tx)
                .await?;
            let resolved: DateTime<Utc> =
                sqlx::query_scalar("SELECT resolved_at FROM alerts WHERE id = ?")
                    .bind(id)
                    .fetch_one(&mut **tx)
                    .await?;
            ev.event = "up".into();
            ev.alert_id = Some(id);
            ev.started_at = Some(started);
            ev.resolved_at = Some(resolved);
            ev.cause = cause;
            ev.link = channels::public_link(&format!("/admin/alerts/{id}"));
            let down_for = human_duration((resolved - started).num_seconds());
            incidents::on_alert_resolved(tx, id, &ev.app_name, &down_for).await?;
            enqueue(tx, app_id, id, &ev).await
        }
        _ => Ok(()),
    }
}

async fn enqueue(
    tx: &mut Transaction<'_, MySql>,
    app_id: u64,
    alert_id: u64,
    ev: &Event,
) -> Result<(), sqlx::Error> {
    let payload = serde_json::to_string(ev).unwrap_or_default();
    for channel in channels::for_app(tx, app_id).await? {
        sqlx::query("INSERT INTO notification_deliveries (channel_id, alert_id, event, payload) VALUES (?, ?, ?, ?)")
            .bind(channel)
            .bind(alert_id)
            .bind(&ev.event)
            .bind(&payload)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

pub async fn acknowledge(pool: &MySqlPool, id: u64, user_id: u64) -> ApiResult<()> {
    let res = sqlx::query("UPDATE alerts SET acknowledged_at = NOW(3), acknowledged_by = ? WHERE id = ? AND acknowledged_at IS NULL")
        .bind(user_id)
        .bind(id)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM alerts WHERE id = ?)")
            .bind(id)
            .fetch_one(pool)
            .await?;
        return Err(if exists {
            ApiError::Conflict("already acknowledged".into())
        } else {
            ApiError::NotFound
        });
    }
    Ok(())
}

/// Relance une livraison (échouée ou non) immédiatement, compteur remis à zéro.
pub async fn retry_delivery(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let res = sqlx::query(
        "UPDATE notification_deliveries SET status = 'pending', attempts = 0, next_attempt_at = NOW(3)
         WHERE id = ? AND event <> 'test'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

// ---------- API ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct AlertJson {
    id: u64,
    app_id: u64,
    app_name: String,
    started_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
    cause: Option<String>,
    acknowledged_at: Option<DateTime<Utc>>,
    acknowledged_by: Option<String>,
}

#[derive(Deserialize)]
pub struct AlertQuery {
    state: Option<String>,
    app_id: Option<u64>,
    limit: Option<u32>,
}

pub async fn api_list(
    _: Admin,
    pool: Data<MySqlPool>,
    q: web::Query<AlertQuery>,
) -> ApiResult<HttpResponse> {
    let state = q.state.as_deref().unwrap_or("all");
    if !matches!(state, "all" | "active" | "resolved") {
        return Err(ApiError::BadRequest(
            "state must be all, active or resolved".into(),
        ));
    }
    let alerts: Vec<AlertJson> = sqlx::query_as(
        "SELECT al.id, al.app_id, a.name AS app_name, al.started_at, al.resolved_at, al.cause, al.acknowledged_at,
                u.email AS acknowledged_by
         FROM alerts al JOIN apps a ON a.id = al.app_id LEFT JOIN users u ON u.id = al.acknowledged_by
         WHERE (? = 'all' OR (? = 'active' AND al.resolved_at IS NULL) OR (? = 'resolved' AND al.resolved_at IS NOT NULL))
           AND (? IS NULL OR al.app_id = ?)
         ORDER BY al.started_at DESC LIMIT ?",
    )
    .bind(state)
    .bind(state)
    .bind(state)
    .bind(q.app_id)
    .bind(q.app_id)
    .bind(q.limit.unwrap_or(100).clamp(1, 1000))
    .fetch_all(pool.get_ref())
    .await?;
    Ok(HttpResponse::Ok().json(alerts))
}

pub async fn api_get(
    _: Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    let alert: AlertJson = sqlx::query_as(
        "SELECT al.id, al.app_id, a.name AS app_name, al.started_at, al.resolved_at, al.cause, al.acknowledged_at,
                u.email AS acknowledged_by
         FROM alerts al JOIN apps a ON a.id = al.app_id LEFT JOIN users u ON u.id = al.acknowledged_by WHERE al.id = ?",
    )
    .bind(id)
    .fetch_one(pool.get_ref())
    .await?;
    let deliveries = deliveries(&pool, Some(id), None, 200).await?;
    Ok(HttpResponse::Ok().json(serde_json::json!({ "alert": alert, "deliveries": deliveries })))
}

pub async fn api_ack(
    admin: Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    acknowledge(&pool, id.into_inner(), admin.0.id).await?;
    Ok(HttpResponse::NoContent().finish())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct DeliveryJson {
    pub id: u64,
    pub channel_id: u64,
    pub channel_name: String,
    pub channel_kind: String,
    pub alert_id: Option<u64>,
    pub event: String,
    pub status: String,
    pub attempts: u8,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub sent_at: Option<DateTime<Utc>>,
    pub next_attempt_at: DateTime<Utc>,
}

pub async fn deliveries(
    pool: &MySqlPool,
    alert_id: Option<u64>,
    channel_id: Option<u64>,
    limit: u32,
) -> Result<Vec<DeliveryJson>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.id, d.channel_id, c.name AS channel_name, c.kind AS channel_kind, d.alert_id,
                CAST(d.event AS CHAR) AS event, CAST(d.status AS CHAR) AS status, d.attempts, d.last_error,
                d.created_at, d.sent_at, d.next_attempt_at
         FROM notification_deliveries d JOIN notification_channels c ON c.id = d.channel_id
         WHERE (? IS NULL OR d.alert_id = ?) AND (? IS NULL OR d.channel_id = ?)
         ORDER BY d.id DESC LIMIT ?",
    )
    .bind(alert_id)
    .bind(alert_id)
    .bind(channel_id)
    .bind(channel_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}

#[derive(Deserialize)]
pub struct DeliveryQuery {
    channel_id: Option<u64>,
    limit: Option<u32>,
}

pub async fn api_deliveries(
    _: Admin,
    pool: Data<MySqlPool>,
    q: web::Query<DeliveryQuery>,
) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(
        deliveries(
            &pool,
            None,
            q.channel_id,
            q.limit.unwrap_or(100).clamp(1, 1000),
        )
        .await?,
    ))
}

pub async fn api_retry(
    _: Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    retry_delivery(&pool, id.into_inner()).await?;
    Ok(HttpResponse::Accepted().finish())
}
