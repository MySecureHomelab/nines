//! Incidents : déclaration manuelle ou automatique, étapes de résolution, API admin.
use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{MySql, MySqlPool, Transaction};

use crate::auth::{Editor, Viewer};
use crate::error::{ApiError, ApiResult};

pub const SEVERITIES: &[&str] = &["low", "medium", "high", "critical"];
pub const STATUSES: &[&str] = &["investigating", "identified", "monitoring", "resolved"];

fn rank(severity: &str) -> usize {
    SEVERITIES.iter().position(|s| *s == severity).unwrap_or(0)
}

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct Incident {
    pub id: u64,
    pub title: String,
    pub severity: String,
    pub status: String,
    pub source: String,
    pub public: bool,
    pub created_by: Option<String>,
    pub started_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

macro_rules! incident_select {
    ($tail:literal) => {
        concat!(
            "SELECT i.id, i.title, CAST(i.severity AS CHAR) AS severity, CAST(i.status AS CHAR) AS status,
                    CAST(i.source AS CHAR) AS source, i.public, u.email AS created_by, i.started_at, i.resolved_at, i.updated_at
             FROM incidents i LEFT JOIN users u ON u.id = i.created_by ",
            $tail
        )
    };
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Step {
    pub id: u64,
    pub status: String,
    pub message: String,
    pub author: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct AffectedApp {
    pub id: u64,
    pub name: String,
    pub status: String,
}

pub async fn fetch(pool: &MySqlPool, id: u64) -> ApiResult<Incident> {
    Ok(sqlx::query_as(incident_select!("WHERE i.id = ?"))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

/// `state` : "open", "resolved" ou "all". `public_only` pour la status page.
pub async fn list(
    pool: &MySqlPool,
    state: &str,
    public_only: bool,
    app_id: Option<u64>,
    limit: u32,
) -> ApiResult<Vec<Incident>> {
    Ok(sqlx::query_as(incident_select!(
        "WHERE (? = 'all' OR (? = 'open' AND i.status <> 'resolved') OR (? = 'resolved' AND i.status = 'resolved'))
           AND (NOT ? OR i.public)
           AND (? IS NULL OR EXISTS (SELECT 1 FROM incident_apps ia WHERE ia.incident_id = i.id AND ia.app_id = ?))
         ORDER BY i.started_at DESC LIMIT ?"
    ))
    .bind(state)
    .bind(state)
    .bind(state)
    .bind(public_only)
    .bind(app_id)
    .bind(app_id)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

/// Étapes, de la plus récente à la plus ancienne.
pub async fn steps(pool: &MySqlPool, id: u64) -> Result<Vec<Step>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.id, CAST(s.status AS CHAR) AS status, s.message, u.email AS author, s.created_at
         FROM incident_updates s LEFT JOIN users u ON u.id = s.author_id
         WHERE s.incident_id = ? ORDER BY s.created_at DESC, s.id DESC",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

pub async fn affected(pool: &MySqlPool, id: u64) -> Result<Vec<AffectedApp>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id, a.name, CAST(a.status AS CHAR) AS status FROM incident_apps ia JOIN apps a ON a.id = ia.app_id
         WHERE ia.incident_id = ? ORDER BY a.name",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

// ---------- Écriture ----------

#[derive(Deserialize)]
pub struct NewIncident {
    pub title: String,
    pub severity: String,
    #[serde(default = "investigating")]
    pub status: String,
    pub message: String,
    #[serde(default = "yes")]
    pub public: bool,
    #[serde(default)]
    pub app_ids: Vec<u64>,
}

fn investigating() -> String {
    "investigating".into()
}

fn yes() -> bool {
    true
}

fn valid_title(t: &str) -> ApiResult<String> {
    let t = t.trim();
    if (1..=200).contains(&t.chars().count()) {
        Ok(t.to_owned())
    } else {
        Err(ApiError::BadRequest(
            "title must be 1 to 200 characters".into(),
        ))
    }
}

fn valid_severity(s: &str) -> ApiResult<()> {
    if SEVERITIES.contains(&s) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "severity must be low, medium, high or critical".into(),
        ))
    }
}

fn valid_status(s: &str) -> ApiResult<()> {
    if STATUSES.contains(&s) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "status must be investigating, identified, monitoring or resolved".into(),
        ))
    }
}

fn valid_message(m: &str) -> ApiResult<String> {
    let m = m.trim();
    if (1..=5000).contains(&m.chars().count()) {
        Ok(m.to_owned())
    } else {
        Err(ApiError::BadRequest(
            "message must be 1 to 5000 characters".into(),
        ))
    }
}

#[allow(clippy::too_many_arguments)] // ponytail: insertion brute partagée par la déclaration manuelle et automatique
async fn insert(
    tx: &mut Transaction<'_, MySql>,
    title: &str,
    severity: &str,
    status: &str,
    source: &str,
    public: bool,
    author: Option<u64>,
    app_ids: &[u64],
    message: &str,
) -> Result<u64, sqlx::Error> {
    let id = sqlx::query(
        "INSERT INTO incidents (title, severity, status, source, public, created_by, resolved_at)
         VALUES (?, ?, ?, ?, ?, ?, IF(? = 'resolved', NOW(3), NULL))",
    )
    .bind(title)
    .bind(severity)
    .bind(status)
    .bind(source)
    .bind(public)
    .bind(author)
    .bind(status)
    .execute(&mut **tx)
    .await?
    .last_insert_id();
    for app in app_ids {
        sqlx::query("INSERT IGNORE INTO incident_apps (incident_id, app_id) VALUES (?, ?)")
            .bind(id)
            .bind(app)
            .execute(&mut **tx)
            .await?;
    }
    sqlx::query("INSERT INTO incident_updates (incident_id, status, message, author_id) VALUES (?, ?, ?, ?)")
        .bind(id)
        .bind(status)
        .bind(message)
        .bind(author)
        .execute(&mut **tx)
        .await?;
    Ok(id)
}

/// Incident déclaré par une intégration entrante (Alertmanager, Grafana…) : pas d'auteur humain,
/// mais canaux et abonnés notifiés comme pour une déclaration manuelle.
pub async fn declare_external(pool: &MySqlPool, title: &str, severity: &str, public: bool, app_ids: &[u64], message: &str) -> ApiResult<u64> {
    let title: String = title.trim().chars().take(200).collect();
    let title = if title.is_empty() { "Alert".to_owned() } else { title };
    let message: String = message.trim().chars().take(5000).collect();
    let message = if message.is_empty() { title.clone() } else { message };
    let severity = if SEVERITIES.contains(&severity) { severity } else { "medium" };
    let mut tx = pool.begin().await?;
    let id = insert(&mut tx, &title, severity, "investigating", "manual", public, None, app_ids, &message).await?;
    notify(&mut tx, id).await?;
    crate::subscribers::on_incident(&mut tx, id).await?;
    tx.commit().await?;
    Ok(id)
}

/// Résolution venue d'une intégration ; false si l'incident était déjà résolu (rien à faire).
pub async fn resolve_external(pool: &MySqlPool, id: u64, message: &str) -> ApiResult<bool> {
    let mut tx = pool.begin().await?;
    let status: Option<String> = sqlx::query_scalar("SELECT CAST(status AS CHAR) FROM incidents WHERE id = ? FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    if status.as_deref().is_none_or(|s| s == "resolved") {
        return Ok(false);
    }
    push_step(&mut tx, id, "resolved", message, None).await?;
    notify(&mut tx, id).await?;
    crate::subscribers::on_incident(&mut tx, id).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn declare(pool: &MySqlPool, input: NewIncident, author: u64) -> ApiResult<u64> {
    let title = valid_title(&input.title)?;
    valid_severity(&input.severity)?;
    valid_status(&input.status)?;
    let message = valid_message(&input.message)?;
    let mut tx = pool.begin().await?;
    let id = insert(
        &mut tx,
        &title,
        &input.severity,
        &input.status,
        "manual",
        input.public,
        Some(author),
        &input.app_ids,
        &message,
    )
    .await?;
    notify(&mut tx, id).await?;
    crate::subscribers::on_incident(&mut tx, id).await?;
    tx.commit().await?;
    Ok(id)
}

#[derive(Deserialize)]
pub struct IncidentMeta {
    pub title: String,
    pub severity: String,
    #[serde(default = "yes")]
    pub public: bool,
    #[serde(default)]
    pub app_ids: Vec<u64>,
}

pub async fn update_meta(pool: &MySqlPool, id: u64, m: IncidentMeta) -> ApiResult<()> {
    let title = valid_title(&m.title)?;
    valid_severity(&m.severity)?;
    fetch(pool, id).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE incidents SET title = ?, severity = ?, public = ? WHERE id = ?")
        .bind(title)
        .bind(&m.severity)
        .bind(m.public)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM incident_apps WHERE incident_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    for app in &m.app_ids {
        sqlx::query("INSERT IGNORE INTO incident_apps (incident_id, app_id) VALUES (?, ?)")
            .bind(id)
            .bind(app)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Ajoute une étape ; elle fixe le statut de l'incident (résolu, ou ré-ouvert si on repart d'un résolu).
async fn push_step(
    tx: &mut Transaction<'_, MySql>,
    id: u64,
    status: &str,
    message: &str,
    author: Option<u64>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO incident_updates (incident_id, status, message, author_id) VALUES (?, ?, ?, ?)")
        .bind(id)
        .bind(status)
        .bind(message)
        .bind(author)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE incidents SET status = ?, resolved_at = IF(? = 'resolved', COALESCE(resolved_at, NOW(3)), NULL) WHERE id = ?",
    )
    .bind(status)
    .bind(status)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn post_step(
    pool: &MySqlPool,
    id: u64,
    status: &str,
    message: &str,
    author: u64,
) -> ApiResult<()> {
    valid_status(status)?;
    let message = valid_message(message)?;
    fetch(pool, id).await?;
    let mut tx = pool.begin().await?;
    push_step(&mut tx, id, status, &message, Some(author)).await?;
    notify(&mut tx, id).await?;
    crate::subscribers::on_incident(&mut tx, id).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn remove(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let res = sqlx::query("DELETE FROM incidents WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Prévient les canaux concernés d'une déclaration ou d'une nouvelle étape d'incident manuel.
/// Les incidents automatiques ne notifient pas : l'alerte qui les a ouverts l'a déjà fait.
async fn notify(tx: &mut Transaction<'_, MySql>, id: u64) -> Result<(), sqlx::Error> {
    let (title, severity, status, source): (String, String, String, String) = sqlx::query_as(
        "SELECT title, CAST(severity AS CHAR), CAST(status AS CHAR), CAST(source AS CHAR) FROM incidents WHERE id = ?",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    if source != "manual" {
        return Ok(());
    }
    let message: Option<String> = sqlx::query_scalar(
        "SELECT message FROM incident_updates WHERE incident_id = ? ORDER BY id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let apps: Vec<String> = sqlx::query_scalar("SELECT a.name FROM incident_apps ia JOIN apps a ON a.id = ia.app_id WHERE ia.incident_id = ? ORDER BY a.name")
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
    let instance: Option<String> =
        sqlx::query_scalar("SELECT `value` FROM settings WHERE `key` = 'instance_name'")
            .fetch_optional(&mut **tx)
            .await?;
    let mut ev = crate::notify::Event {
        event: "incident".into(),
        instance: instance.unwrap_or_else(|| "nines".into()),
        app_name: apps.join(", "),
        started_at: Some(Utc::now()),
        incident_id: Some(id),
        incident_title: Some(title),
        incident_status: Some(status),
        severity: Some(severity.clone()),
        message,
        link: crate::channels::public_link(&format!("/admin/incidents/{id}")),
        ..Default::default()
    };
    ev.on_call = crate::oncall::current(tx).await?;
    let payload = serde_json::to_string(&ev).unwrap_or_default();
    let urgent = matches!(severity.as_str(), "high" | "critical");
    for r in crate::channels::for_incident(tx, id).await? {
        let quiet = r.in_quiet_hours(Utc::now().time()) && !urgent;
        if r.events.split(',').any(|e| e == "incident")
            && r.accepts_severity(&severity)
            && r.escalate_after_minutes == 0
            && !quiet
        {
            crate::alerts::insert_delivery(tx, r.id, None, Some(id), "incident", &payload).await?;
        }
    }
    Ok(())
}

// ---------- Déclenchement automatique (appelé depuis le moteur d'alertes) ----------

/// À l'ouverture d'une alerte : rattache à l'incident ouvert de l'app, ou en déclare un.
pub async fn on_alert_opened(
    tx: &mut Transaction<'_, MySql>,
    app_id: u64,
    app_name: &str,
    alert_id: u64,
    cause: Option<&str>,
    auto: &str,
    failures: u32,
) -> Result<(), sqlx::Error> {
    if !SEVERITIES.contains(&auto) {
        return Ok(());
    }
    let cause = cause.unwrap_or("check failed");
    let open: Option<(u64, String, String)> = sqlx::query_as(
        "SELECT i.id, CAST(i.severity AS CHAR), CAST(i.status AS CHAR) FROM incidents i
         JOIN incident_apps ia ON ia.incident_id = i.id
         WHERE ia.app_id = ? AND i.status <> 'resolved' ORDER BY i.id DESC LIMIT 1",
    )
    .bind(app_id)
    .fetch_optional(&mut **tx)
    .await?;

    let incident_id = match open {
        Some((id, severity, status)) => {
            if rank(auto) > rank(&severity) {
                sqlx::query("UPDATE incidents SET severity = ? WHERE id = ?")
                    .bind(auto)
                    .bind(id)
                    .execute(&mut **tx)
                    .await?;
            }
            push_step(
                tx,
                id,
                &status,
                &format!("{app_name} is failing again ({cause})."),
                None,
            )
            .await?;
            id
        }
        None => {
            let message = format!(
                "Automatically declared after {failures} failed checks on {app_name}: {cause}"
            );
            insert(
                tx,
                &format!("{app_name} is down"),
                auto,
                "investigating",
                "auto",
                true,
                None,
                &[app_id],
                &message,
            )
            .await?
        }
    };
    sqlx::query("UPDATE alerts SET incident_id = ? WHERE id = ?")
        .bind(incident_id)
        .bind(alert_id)
        .execute(&mut **tx)
        .await?;
    crate::subscribers::on_incident(tx, incident_id).await
}

/// À la résolution d'une alerte : un incident automatique dont toutes les alertes sont closes se résout seul ;
/// un incident manuel reçoit seulement une note, l'humain garde la main.
pub async fn on_alert_resolved(
    tx: &mut Transaction<'_, MySql>,
    alert_id: u64,
    app_name: &str,
    down_for: &str,
) -> Result<(), sqlx::Error> {
    let Some(incident_id): Option<u64> =
        sqlx::query_scalar("SELECT incident_id FROM alerts WHERE id = ?")
            .bind(alert_id)
            .fetch_one(&mut **tx)
            .await?
    else {
        return Ok(());
    };
    let (source, status): (String, String) = sqlx::query_as(
        "SELECT CAST(source AS CHAR), CAST(status AS CHAR) FROM incidents WHERE id = ? FOR UPDATE",
    )
    .bind(incident_id)
    .fetch_one(&mut **tx)
    .await?;
    if status == "resolved" {
        return Ok(());
    }
    let others: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alerts WHERE incident_id = ? AND resolved_at IS NULL AND id <> ?",
    )
    .bind(incident_id)
    .bind(alert_id)
    .fetch_one(&mut **tx)
    .await?;
    if source == "auto" && others == 0 {
        push_step(
            tx,
            incident_id,
            "resolved",
            &format!("{app_name} is back up after {down_for}. Resolved automatically."),
            None,
        )
        .await?;
    } else {
        push_step(
            tx,
            incident_id,
            &status,
            &format!("{app_name} is back up after {down_for}."),
            None,
        )
        .await?;
    }
    crate::subscribers::on_incident(tx, incident_id).await
}

// ---------- API ----------

#[derive(Deserialize)]
pub struct ListQuery {
    state: Option<String>,
    app_id: Option<u64>,
    limit: Option<u32>,
}

pub async fn api_list(
    _: Viewer,
    pool: Data<MySqlPool>,
    q: web::Query<ListQuery>,
) -> ApiResult<HttpResponse> {
    let state = q.state.as_deref().unwrap_or("all");
    if !matches!(state, "all" | "open" | "resolved") {
        return Err(ApiError::BadRequest(
            "state must be all, open or resolved".into(),
        ));
    }
    Ok(HttpResponse::Ok().json(
        list(
            &pool,
            state,
            false,
            q.app_id,
            q.limit.unwrap_or(100).clamp(1, 1000),
        )
        .await?,
    ))
}

async fn full(pool: &MySqlPool, id: u64) -> ApiResult<serde_json::Value> {
    let incident = fetch(pool, id).await?;
    let alert_ids: Vec<u64> =
        sqlx::query_scalar("SELECT id FROM alerts WHERE incident_id = ? ORDER BY id")
            .bind(id)
            .fetch_all(pool)
            .await?;
    Ok(json!({
        "incident": incident,
        "apps": affected(pool, id).await?,
        "steps": steps(pool, id).await?,
        "alert_ids": alert_ids,
    }))
}

pub async fn api_get(
    _: Viewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(full(&pool, id.into_inner()).await?))
}

pub async fn api_create(
    admin: Editor,
    pool: Data<MySqlPool>,
    body: web::Json<NewIncident>,
) -> ApiResult<HttpResponse> {
    let id = declare(&pool, body.into_inner(), admin.0.id).await?;
    Ok(HttpResponse::Created().json(full(&pool, id).await?))
}

/// PATCH : seuls les champs présents changent.
#[derive(Deserialize)]
pub struct IncidentPatch {
    title: Option<String>,
    severity: Option<String>,
    public: Option<bool>,
    app_ids: Option<Vec<u64>>,
}

pub async fn api_update(
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<IncidentPatch>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    let cur = fetch(&pool, id).await?;
    let p = body.into_inner();
    let app_ids = match p.app_ids {
        Some(ids) => ids,
        None => sqlx::query_scalar("SELECT app_id FROM incident_apps WHERE incident_id = ?")
            .bind(id)
            .fetch_all(pool.get_ref())
            .await?,
    };
    let meta = IncidentMeta {
        title: p.title.unwrap_or(cur.title),
        severity: p.severity.unwrap_or(cur.severity),
        public: p.public.unwrap_or(cur.public),
        app_ids,
    };
    update_meta(&pool, id, meta).await?;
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

#[derive(Deserialize)]
pub struct StepBody {
    status: String,
    message: String,
}

pub async fn api_step(
    admin: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<StepBody>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    post_step(&pool, id, &body.status, &body.message, admin.0.id).await?;
    Ok(HttpResponse::Created().json(full(&pool, id).await?))
}
