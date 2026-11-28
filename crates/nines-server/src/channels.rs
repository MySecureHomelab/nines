//! Canaux de notification : stockage, routage vers les apps, API admin.
use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{MySql, MySqlPool, Transaction};

use crate::apps::valid_name;
use crate::auth::{Admin, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::notify::{self, Event, FieldType};
use crate::settings;

#[derive(sqlx::FromRow)]
struct ChannelRow {
    id: u64,
    name: String,
    kind: String,
    enabled: bool,
    all_apps: bool,
    events: String,
    min_severity: String,
    escalate_after_minutes: u32,
    quiet_start: Option<chrono::NaiveTime>,
    quiet_end: Option<chrono::NaiveTime>,
    title_template: Option<String>,
    body_template: Option<String>,
    config: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

pub struct Channel {
    pub id: u64,
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    pub all_apps: bool,
    pub options: Options,
    pub config: Map<String, Value>,
    pub app_ids: Vec<u64>,
    pub group_ids: Vec<u64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Channel {
    pub fn kind_def(&self) -> Option<&'static notify::Kind> {
        notify::kind(&self.kind)
    }

    /// Représentation API : secrets masqués.
    pub fn to_json(&self) -> Value {
        let config = self
            .kind_def()
            .map_or_else(Map::new, |k| notify::redact(k, &self.config));
        json!({
            "id": self.id,
            "name": self.name,
            "kind": self.kind,
            "enabled": self.enabled,
            "all_apps": self.all_apps,
            "events": self.options.events,
            "min_severity": self.options.min_severity,
            "escalate_after_minutes": self.options.escalate_after_minutes,
            "quiet_start": self.options.quiet_start,
            "quiet_end": self.options.quiet_end,
            "title_template": self.options.title_template,
            "body_template": self.options.body_template,
            "app_ids": self.app_ids,
            "group_ids": self.group_ids,
            "config": config,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        })
    }
}

async fn links(pool: &MySqlPool, id: u64) -> Result<(Vec<u64>, Vec<u64>), sqlx::Error> {
    let apps =
        sqlx::query_scalar("SELECT app_id FROM channel_apps WHERE channel_id = ? ORDER BY app_id")
            .bind(id)
            .fetch_all(pool)
            .await?;
    let groups = sqlx::query_scalar(
        "SELECT group_id FROM channel_groups WHERE channel_id = ? ORDER BY group_id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok((apps, groups))
}

async fn hydrate(pool: &MySqlPool, r: ChannelRow) -> Result<Channel, sqlx::Error> {
    let (app_ids, group_ids) = links(pool, r.id).await?;
    Ok(Channel {
        id: r.id,
        name: r.name,
        kind: r.kind,
        enabled: r.enabled,
        all_apps: r.all_apps,
        options: Options {
            events: r
                .events
                .split(',')
                .filter(|e| !e.is_empty())
                .map(str::to_owned)
                .collect(),
            min_severity: r.min_severity,
            escalate_after_minutes: r.escalate_after_minutes,
            quiet_start: r.quiet_start.map(|t| t.format("%H:%M").to_string()),
            quiet_end: r.quiet_end.map(|t| t.format("%H:%M").to_string()),
            title_template: r.title_template,
            body_template: r.body_template,
        },
        config: notify::decrypt_config(&r.config),
        app_ids,
        group_ids,
        created_at: r.created_at,
        updated_at: r.updated_at,
    })
}

pub async fn fetch(pool: &MySqlPool, id: u64) -> ApiResult<Channel> {
    let row: ChannelRow = sqlx::query_as(
        "SELECT id, name, kind, enabled, all_apps, CAST(events AS CHAR) AS events, CAST(min_severity AS CHAR) AS min_severity, escalate_after_minutes, quiet_start, quiet_end, title_template, body_template, config, created_at, updated_at FROM notification_channels WHERE id = ?",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(hydrate(pool, row).await?)
}

pub async fn list(pool: &MySqlPool) -> ApiResult<Vec<Channel>> {
    let rows: Vec<ChannelRow> = sqlx::query_as(
        "SELECT id, name, kind, enabled, all_apps, CAST(events AS CHAR) AS events, CAST(min_severity AS CHAR) AS min_severity, escalate_after_minutes, quiet_start, quiet_end, title_template, body_template, config, created_at, updated_at FROM notification_channels ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(hydrate(pool, r).await?);
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct ChannelInput {
    pub name: String,
    pub kind: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub all_apps: bool,
    #[serde(default)]
    pub config: Map<String, Value>,
    #[serde(default)]
    pub app_ids: Vec<u64>,
    #[serde(default)]
    pub group_ids: Vec<u64>,
    #[serde(default, flatten)]
    pub options: Options,
}

fn yes() -> bool {
    true
}

pub const EVENTS: &[&str] = &["down", "up", "reminder", "incident"];

/// Filtres et personnalisation d'un canal.
#[derive(Deserialize, Serialize, Clone)]
pub struct Options {
    #[serde(default = "all_events")]
    pub events: Vec<String>,
    #[serde(default = "low")]
    pub min_severity: String,
    #[serde(default)]
    pub escalate_after_minutes: u32,
    /// "HH:MM" UTC, ou vide.
    #[serde(default)]
    pub quiet_start: Option<String>,
    #[serde(default)]
    pub quiet_end: Option<String>,
    #[serde(default)]
    pub title_template: Option<String>,
    #[serde(default)]
    pub body_template: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            events: all_events(),
            min_severity: low(),
            escalate_after_minutes: 0,
            quiet_start: None,
            quiet_end: None,
            title_template: None,
            body_template: None,
        }
    }
}

fn all_events() -> Vec<String> {
    EVENTS.iter().map(|e| (*e).to_owned()).collect()
}

fn low() -> String {
    "low".into()
}

fn parse_time(v: &Option<String>, field: &str) -> ApiResult<Option<chrono::NaiveTime>> {
    match v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(t) => chrono::NaiveTime::parse_from_str(t, "%H:%M")
            .map(Some)
            .map_err(|_| ApiError::BadRequest(format!("{field} must be HH:MM"))),
    }
}

struct CleanOptions {
    events: String,
    min_severity: String,
    escalate_after_minutes: u32,
    quiet_start: Option<chrono::NaiveTime>,
    quiet_end: Option<chrono::NaiveTime>,
    title_template: Option<String>,
    body_template: Option<String>,
}

fn clean(o: &Options) -> ApiResult<CleanOptions> {
    if o.events.iter().any(|e| !EVENTS.contains(&e.as_str())) {
        return Err(ApiError::BadRequest(
            "events must be among down, up, reminder, incident".into(),
        ));
    }
    if !crate::incidents::SEVERITIES.contains(&o.min_severity.as_str()) {
        return Err(ApiError::BadRequest(
            "min_severity must be low, medium, high or critical".into(),
        ));
    }
    if o.escalate_after_minutes > 1440 {
        return Err(ApiError::BadRequest(
            "escalation must be at most 1440 minutes".into(),
        ));
    }
    let (qs, qe) = (
        parse_time(&o.quiet_start, "quiet_start")?,
        parse_time(&o.quiet_end, "quiet_end")?,
    );
    if qs.is_some() != qe.is_some() {
        return Err(ApiError::BadRequest(
            "set both quiet hours bounds, or none".into(),
        ));
    }
    let tpl = |v: &Option<String>, max: usize| -> ApiResult<Option<String>> {
        match v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(t) if t.chars().count() <= max => Ok(Some(t.to_owned())),
            Some(_) => Err(ApiError::BadRequest("template is too long".into())),
        }
    };
    Ok(CleanOptions {
        events: o.events.join(","),
        min_severity: o.min_severity.clone(),
        escalate_after_minutes: o.escalate_after_minutes,
        quiet_start: qs,
        quiet_end: qe,
        title_template: tpl(&o.title_template, 255)?,
        body_template: tpl(&o.body_template, 4000)?,
    })
}

/// Crée (id = None) ou met à jour un canal ; les secrets non ressaisis sont conservés.
pub async fn save(pool: &MySqlPool, id: Option<u64>, input: ChannelInput) -> ApiResult<u64> {
    let name = valid_name(&input.name)?;
    let kind = notify::kind(&input.kind)
        .ok_or_else(|| ApiError::BadRequest("unknown channel type".into()))?;
    let existing = match id {
        Some(id) => {
            let cur = fetch(pool, id).await?;
            if cur.kind != input.kind {
                return Err(ApiError::BadRequest(
                    "the type of a channel cannot change".into(),
                ));
            }
            Some(cur.config)
        }
        None => None,
    };
    let config = notify::validate_config(kind, &input.config, existing.as_ref())
        .map_err(ApiError::BadRequest)?;
    let blob = notify::encrypt_config(&config);
    let o = clean(&input.options)?;

    let mut tx = pool.begin().await?;
    let id = match id {
        Some(id) => {
            sqlx::query(
                "UPDATE notification_channels SET name = ?, enabled = ?, all_apps = ?, config = ?, events = ?, min_severity = ?,
                 escalate_after_minutes = ?, quiet_start = ?, quiet_end = ?, title_template = ?, body_template = ? WHERE id = ?",
            )
                .bind(&name)
                .bind(input.enabled)
                .bind(input.all_apps)
                .bind(&blob)
                .bind(&o.events)
                .bind(&o.min_severity)
                .bind(o.escalate_after_minutes)
                .bind(o.quiet_start)
                .bind(o.quiet_end)
                .bind(&o.title_template)
                .bind(&o.body_template)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            id
        }
        None => sqlx::query(
            "INSERT INTO notification_channels (name, kind, enabled, all_apps, config, events, min_severity,
             escalate_after_minutes, quiet_start, quiet_end, title_template, body_template)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
            .bind(&name)
            .bind(kind.key)
            .bind(input.enabled)
            .bind(input.all_apps)
            .bind(&blob)
        .bind(&o.events)
        .bind(&o.min_severity)
        .bind(o.escalate_after_minutes)
        .bind(o.quiet_start)
        .bind(o.quiet_end)
        .bind(&o.title_template)
        .bind(&o.body_template)
            .execute(&mut *tx)
            .await?
            .last_insert_id(),
    };
    replace_links(&mut tx, id, &input.app_ids, &input.group_ids).await?;
    tx.commit().await?;
    Ok(id)
}

async fn replace_links(
    tx: &mut Transaction<'_, MySql>,
    id: u64,
    apps: &[u64],
    groups: &[u64],
) -> ApiResult<()> {
    sqlx::query("DELETE FROM channel_apps WHERE channel_id = ?")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM channel_groups WHERE channel_id = ?")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    for app in apps {
        sqlx::query("INSERT IGNORE INTO channel_apps (channel_id, app_id) VALUES (?, ?)")
            .bind(id)
            .bind(app)
            .execute(&mut **tx)
            .await?;
    }
    for group in groups {
        sqlx::query("INSERT IGNORE INTO channel_groups (channel_id, group_id) VALUES (?, ?)")
            .bind(id)
            .bind(group)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

pub async fn remove(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let res = sqlx::query("DELETE FROM notification_channels WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Canal routé, avec ses options de filtrage.
#[derive(sqlx::FromRow)]
pub struct Route {
    pub id: u64,
    pub events: String,
    pub min_severity: String,
    pub escalate_after_minutes: u32,
    pub quiet_start: Option<chrono::NaiveTime>,
    pub quiet_end: Option<chrono::NaiveTime>,
}

impl Route {
    /// Fenêtre calme en UTC, qui peut passer minuit (22:00 → 07:00).
    pub fn in_quiet_hours(&self, now: chrono::NaiveTime) -> bool {
        match (self.quiet_start, self.quiet_end) {
            (Some(s), Some(e)) if s <= e => now >= s && now < e,
            (Some(s), Some(e)) => now >= s || now < e,
            _ => false,
        }
    }

    pub fn accepts_severity(&self, severity: &str) -> bool {
        let rank = |s: &str| {
            crate::incidents::SEVERITIES
                .iter()
                .position(|x| *x == s)
                .unwrap_or(0)
        };
        rank(severity) >= rank(&self.min_severity)
    }
}

/// Canaux actifs qui doivent être prévenus pour une app : tous, liés à l'app, ou liés à son groupe.
pub async fn for_app(
    tx: &mut Transaction<'_, MySql>,
    app_id: u64,
) -> Result<Vec<Route>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id, CAST(c.events AS CHAR) AS events, CAST(c.min_severity AS CHAR) AS min_severity,
                c.escalate_after_minutes, c.quiet_start, c.quiet_end
         FROM notification_channels c
         WHERE c.enabled AND (
             c.all_apps
             OR EXISTS (SELECT 1 FROM channel_apps ca WHERE ca.channel_id = c.id AND ca.app_id = ?)
             OR EXISTS (SELECT 1 FROM channel_groups cg JOIN apps a ON a.group_id = cg.group_id
                        WHERE cg.channel_id = c.id AND a.id = ?)
         )",
    )
    .bind(app_id)
    .bind(app_id)
    .fetch_all(&mut **tx)
    .await
}

/// Canaux pour un incident : ceux qui suivent au moins une app touchée, ou tous les canaux "all apps".
pub async fn for_incident(
    tx: &mut Transaction<'_, MySql>,
    incident_id: u64,
) -> Result<Vec<Route>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id, CAST(c.events AS CHAR) AS events, CAST(c.min_severity AS CHAR) AS min_severity,
                c.escalate_after_minutes, c.quiet_start, c.quiet_end
         FROM notification_channels c
         WHERE c.enabled AND (
             c.all_apps
             OR EXISTS (SELECT 1 FROM channel_apps ca JOIN incident_apps ia ON ia.app_id = ca.app_id
                        WHERE ca.channel_id = c.id AND ia.incident_id = ?)
             OR EXISTS (SELECT 1 FROM channel_groups cg JOIN apps a ON a.group_id = cg.group_id
                        JOIN incident_apps ia ON ia.app_id = a.id WHERE cg.channel_id = c.id AND ia.incident_id = ?)
         )",
    )
    .bind(incident_id)
    .bind(incident_id)
    .fetch_all(&mut **tx)
    .await
}

/// (id, nom, type) des canaux actifs qui seraient prévenus pour cette app.
pub async fn routed_to(
    pool: &MySqlPool,
    app_id: u64,
) -> Result<Vec<(u64, String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id, c.name, c.kind FROM notification_channels c
         WHERE c.enabled AND (
             c.all_apps
             OR EXISTS (SELECT 1 FROM channel_apps ca WHERE ca.channel_id = c.id AND ca.app_id = ?)
             OR EXISTS (SELECT 1 FROM channel_groups cg JOIN apps a ON a.group_id = cg.group_id
                        WHERE cg.channel_id = c.id AND a.id = ?)
         ) ORDER BY c.name",
    )
    .bind(app_id)
    .bind(app_id)
    .fetch_all(pool)
    .await
}

pub fn public_link(path: &str) -> Option<String> {
    std::env::var("PUBLIC_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .map(|u| format!("{}{path}", u.trim_end_matches('/')))
}

/// Envoi de test immédiat (synchrone), tracé dans le journal des livraisons.
pub async fn send_test(pool: &MySqlPool, id: u64) -> ApiResult<Result<(), String>> {
    let ch = fetch(pool, id).await?;
    let kind = ch.kind_def().ok_or(ApiError::Internal)?;
    let instance = settings::load(pool).await?.instance_name;
    let ev = Event::test(&instance, kind.label, public_link("/admin/alerts"));
    let result = notify::send(&notify::http_client(), &ch.kind, &ch.config, &ev).await;
    let (status, err) = match &result {
        Ok(()) => ("sent", None),
        Err(e) => ("failed", Some(e.chars().take(512).collect::<String>())),
    };
    sqlx::query(
        "INSERT INTO notification_deliveries (channel_id, event, status, attempts, payload, last_error, sent_at)
         VALUES (?, 'test', ?, 1, ?, ?, IF(? = 'sent', NOW(3), NULL))",
    )
    .bind(id)
    .bind(status)
    .bind(serde_json::to_string(&ev).unwrap_or_default())
    .bind(err)
    .bind(status)
    .execute(pool)
    .await?;
    Ok(result)
}

// ---------- API ----------

#[derive(Serialize)]
struct FieldJson {
    key: &'static str,
    label: &'static str,
    #[serde(rename = "type")]
    ty: &'static str,
    required: bool,
    default: &'static str,
    help: &'static str,
    options: Vec<&'static str>,
}

pub async fn api_kinds(_: Viewer) -> HttpResponse {
    let kinds: Vec<Value> = notify::KINDS
        .iter()
        .map(|k| {
            let fields: Vec<FieldJson> = k
                .fields
                .iter()
                .map(|f| FieldJson {
                    key: f.key,
                    label: f.label,
                    ty: match f.ty {
                        FieldType::Text => "text",
                        FieldType::Secret => "secret",
                        FieldType::Url => "url",
                        FieldType::Number => "number",
                        FieldType::Select(_) => "select",
                    },
                    required: f.required,
                    default: f.default,
                    help: f.help,
                    options: match f.ty {
                        FieldType::Select(o) => o.iter().map(|(v, _)| *v).collect(),
                        _ => Vec::new(),
                    },
                })
                .collect();
            json!({ "key": k.key, "label": k.label, "category": k.category, "description": k.description, "fields": fields })
        })
        .collect();
    HttpResponse::Ok().json(kinds)
}

pub async fn api_list(_: Viewer, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    let list: Vec<Value> = list(&pool).await?.iter().map(Channel::to_json).collect();
    Ok(HttpResponse::Ok().json(list))
}

pub async fn api_get(
    _: Viewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(fetch(&pool, id.into_inner()).await?.to_json()))
}

pub async fn api_create(
    _: Admin,
    pool: Data<MySqlPool>,
    body: web::Json<ChannelInput>,
) -> ApiResult<HttpResponse> {
    let id = save(&pool, None, body.into_inner()).await?;
    Ok(HttpResponse::Created().json(fetch(&pool, id).await?.to_json()))
}

/// Remplacement complet ; un secret absent ou égal à "********" est conservé.
pub async fn api_update(
    _: Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<ChannelInput>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    save(&pool, Some(id), body.into_inner()).await?;
    Ok(HttpResponse::Ok().json(fetch(&pool, id).await?.to_json()))
}

pub async fn api_delete(
    _: Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    remove(&pool, id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}

pub async fn api_test(
    _: Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    Ok(match send_test(&pool, id.into_inner()).await? {
        Ok(()) => HttpResponse::Ok().json(json!({ "ok": true })),
        Err(e) => HttpResponse::BadGateway().json(json!({ "ok": false, "error": e })),
    })
}
