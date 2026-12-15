//! Moteur d'alertes : transforme les checks en épisodes de panne et met les notifications en file.
use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{MySql, MySqlPool, Transaction};

use crate::auth::{Editor, Viewer};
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
/// Down : ouvre une alerte au N-ième échec consécutif (sauf en maintenance). Up : résout l'alerte ouverte.
pub async fn on_check(
    tx: &mut Transaction<'_, MySql>,
    app_id: u64,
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
        app_id: Some(app_id),
        app_name: app.name,
        app_url: app.url,
        group: app.group_name,
        cause: c.error.map(str::to_owned),
        http_status: c.http_status,
        latency_ms: c.latency_ms,
        ..Default::default()
    };

    match (c.up, open) {
        (false, None) if failures >= u32::from(app.alert_after) => {
            // Fenêtre de maintenance : on mesure, mais on ne réveille personne.
            if crate::maintenance::active_for(tx, app_id).await? {
                return Ok(());
            }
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
            ev.instance = crate::settings::instance_name(tx).await?;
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
            enqueue(tx, app_id, id, &mut ev).await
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
            ev.instance = crate::settings::instance_name(tx).await?;
            ev.event = "up".into();
            ev.alert_id = Some(id);
            ev.started_at = Some(started);
            ev.resolved_at = Some(resolved);
            ev.cause = cause;
            ev.link = channels::public_link(&format!("/admin/alerts/{id}"));
            let down_for = human_duration((resolved - started).num_seconds());
            incidents::on_alert_resolved(tx, id, &ev.app_name, &down_for).await?;
            enqueue(tx, app_id, id, &mut ev).await
        }
        _ => Ok(()),
    }
}

/// Faut-il prévenir ce canal pour cet événement d'alerte ?
/// - le canal doit suivre ce type d'événement ;
/// - un canal d'escalade ne reçoit la panne que par la tâche d'escalade, et le retour seulement s'il a été escaladé ;
/// - en heures calmes, seules les pannes passent (pas les retours ni les rappels).
fn wants(route: &channels::Route, event: &str, escalated: bool) -> bool {
    if !route.events.split(',').any(|e| e == event) {
        return false;
    }
    if route.escalate_after_minutes > 0 && !escalated {
        return false;
    }
    !(event != "down" && route.in_quiet_hours(Utc::now().time()))
}

/// Met en file l'événement d'alerte pour chaque canal concerné.
pub async fn enqueue(
    tx: &mut Transaction<'_, MySql>,
    app_id: u64,
    alert_id: u64,
    ev: &mut Event,
) -> Result<(), sqlx::Error> {
    ev.on_call = crate::oncall::current(tx).await?;
    let payload = serde_json::to_string(ev).unwrap_or_default();
    let escalated: Vec<u64> =
        sqlx::query_scalar("SELECT channel_id FROM alert_escalations WHERE alert_id = ?")
            .bind(alert_id)
            .fetch_all(&mut **tx)
            .await?;
    for route in channels::for_app(tx, app_id).await? {
        if wants(&route, &ev.event, escalated.contains(&route.id)) {
            insert_delivery(tx, route.id, Some(alert_id), None, &ev.event, &payload).await?;
        }
    }
    Ok(())
}

pub async fn insert_delivery(
    tx: &mut Transaction<'_, MySql>,
    channel_id: u64,
    alert_id: Option<u64>,
    incident_id: Option<u64>,
    event: &str,
    payload: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO notification_deliveries (channel_id, alert_id, incident_id, event, payload) VALUES (?, ?, ?, ?, ?)")
        .bind(channel_id)
        .bind(alert_id)
        .bind(incident_id)
        .bind(event)
        .bind(payload)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct OpenAlert {
    id: u64,
    app_id: u64,
    name: String,
    url: String,
    group_name: Option<String>,
    started_at: DateTime<Utc>,
    cause: Option<String>,
    minutes_open: i64,
    minutes_since_reminder: i64,
}

/// Tâche périodique : escalades (alerte non acquittée depuis N minutes) et rappels.
pub async fn escalate_and_remind(pool: &MySqlPool) -> Result<(), sqlx::Error> {
    let remind_every: i64 = sqlx::query_scalar(
        "SELECT CAST(`value` AS SIGNED) FROM settings WHERE `key` = 'remind_every_minutes'",
    )
    .fetch_optional(pool)
    .await?
    .unwrap_or(0);
    let instance = crate::settings::load(pool).await?.instance_name;
    let open: Vec<OpenAlert> = sqlx::query_as(
        "SELECT al.id, al.app_id, a.name, a.url, g.name AS group_name, al.started_at, al.cause,
                TIMESTAMPDIFF(MINUTE, al.started_at, NOW(3)) AS minutes_open,
                TIMESTAMPDIFF(MINUTE, COALESCE(al.last_reminder_at, al.started_at), NOW(3)) AS minutes_since_reminder
         FROM alerts al JOIN apps a ON a.id = al.app_id LEFT JOIN app_groups g ON g.id = a.group_id
         WHERE al.resolved_at IS NULL AND al.acknowledged_at IS NULL",
    )
    .fetch_all(pool)
    .await?;
    for a in open {
        let mut tx = pool.begin().await?;
        if crate::maintenance::active_for(&mut tx, a.app_id).await? {
            tx.rollback().await?;
            continue;
        }
        let mut ev = Event {
            event: "down".into(),
            instance: instance.clone(),
            app_id: Some(a.app_id),
            app_name: a.name,
            app_url: a.url,
            group: a.group_name,
            alert_id: Some(a.id),
            started_at: Some(a.started_at),
            cause: a.cause,
            link: channels::public_link(&format!("/admin/alerts/{}", a.id)),
            ..Default::default()
        };
        ev.on_call = crate::oncall::current(&mut tx).await?;
        let escalated: Vec<u64> =
            sqlx::query_scalar("SELECT channel_id FROM alert_escalations WHERE alert_id = ?")
                .bind(a.id)
                .fetch_all(&mut *tx)
                .await?;
        let routes = channels::for_app(&mut tx, a.app_id).await?;

        // Escalade : premier envoi de la panne vers les canaux "après N minutes".
        let down_payload = serde_json::to_string(&ev).unwrap_or_default();
        for r in routes
            .iter()
            .filter(|r| r.escalate_after_minutes > 0 && !escalated.contains(&r.id))
        {
            if a.minutes_open >= i64::from(r.escalate_after_minutes) {
                let won = sqlx::query(
                    "INSERT IGNORE INTO alert_escalations (alert_id, channel_id) VALUES (?, ?)",
                )
                .bind(a.id)
                .bind(r.id)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                    == 1;
                if won && r.events.split(',').any(|e| e == "down") {
                    insert_delivery(&mut tx, r.id, Some(a.id), None, "down", &down_payload).await?;
                }
            }
        }

        // Rappel : toutes les N minutes tant que personne n'a acquitté.
        let due = remind_every > 0
            && a.minutes_since_reminder >= remind_every
            && sqlx::query(
                "UPDATE alerts SET last_reminder_at = NOW(3)
                 WHERE id = ? AND COALESCE(last_reminder_at, started_at) <= NOW(3) - INTERVAL ? MINUTE",
            )
            .bind(a.id)
            .bind(remind_every)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                == 1;
        if due {
            ev.event = "reminder".into();
            let payload = serde_json::to_string(&ev).unwrap_or_default();
            for r in &routes {
                if wants(r, "reminder", escalated.contains(&r.id)) {
                    insert_delivery(&mut tx, r.id, Some(a.id), None, "reminder", &payload).await?;
                }
            }
        }
        tx.commit().await?;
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
    _: Viewer,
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
    _: Viewer,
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
    admin: Editor,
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
    _: Viewer,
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
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    retry_delivery(&pool, id.into_inner()).await?;
    Ok(HttpResponse::Accepted().finish())
}
