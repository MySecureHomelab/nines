//! Pages admin de l'alerting : panneau des alertes, détail, canaux de notification.
// Les templates comparent des littéraux de boucle via .to_string() (askama les type en &&str).
#![allow(clippy::cmp_owned)]
use actix_web::{
    HttpRequest,
    http::StatusCode,
    web::{self, Bytes, Data},
};
use askama::Template;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};
use sqlx::MySqlPool;

use crate::alerts::{self, DeliveryJson};
use crate::channels::{self, ChannelInput};
use crate::error::ApiError;
use crate::notify::{self, CATEGORIES, FieldType, KINDS, human_duration};
use crate::pages::{
    CheckRow, PageAdmin, PageEditor, PageError, PageResult, PageViewer, Shell, Stat, human, iso,
    redirect, render, same_origin, shell,
};
use crate::svg;

fn with_status(res: PageResult, error: bool) -> PageResult {
    let mut res = res?;
    if error {
        *res.status_mut() = StatusCode::BAD_REQUEST;
    }
    Ok(res)
}

// ---------- Livraisons (partagé) ----------

struct DeliveryRow {
    id: u64,
    channel_id: u64,
    channel_name: String,
    kind: String,
    alert_id: Option<u64>,
    event: String,
    status: String,
    attempts: u8,
    error: String,
    at_iso: String,
    at_human: String,
    next_iso: String,
    next_human: String,
    can_retry: bool,
}

fn delivery_rows(list: Vec<DeliveryJson>) -> Vec<DeliveryRow> {
    list.into_iter()
        .map(|d| DeliveryRow {
            can_retry: d.status == "failed" && d.event != "test",
            next_iso: if d.status == "pending" {
                iso(d.next_attempt_at)
            } else {
                String::new()
            },
            next_human: human(d.next_attempt_at),
            id: d.id,
            channel_id: d.channel_id,
            channel_name: d.channel_name,
            kind: d.channel_kind,
            alert_id: d.alert_id,
            event: d.event,
            status: d.status,
            attempts: d.attempts,
            error: d.last_error.unwrap_or_default(),
            at_iso: iso(d.sent_at.unwrap_or(d.created_at)),
            at_human: human(d.sent_at.unwrap_or(d.created_at)),
        })
        .collect()
}

struct ChannelChip {
    kind: String,
    name: String,
    status: String,
}

// ---------- Panneau des alertes ----------

struct AlertCard {
    id: u64,
    app_id: u64,
    app_name: String,
    started_iso: String,
    started_human: String,
    duration: String,
    cause: String,
    cause_full: String,
    acked_by: Option<String>,
    chips: Vec<ChannelChip>,
}

struct AlertRow {
    id: u64,
    app_name: String,
    started_iso: String,
    started_human: String,
    duration: String,
    cause: String,
    cause_full: String,
    notified: i64,
    failed: i64,
}

#[derive(sqlx::FromRow)]
struct AlertDb {
    id: u64,
    app_id: u64,
    app_name: String,
    started_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
    cause: Option<String>,
    acked_by: Option<String>,
    acknowledged_at: Option<DateTime<Utc>>,
    notified: i64,
    failed: i64,
    incident_id: Option<u64>,
}

macro_rules! alert_select {
    ($tail:literal) => {
        concat!(
            "SELECT al.id, al.app_id, a.name AS app_name, al.started_at, al.resolved_at, al.cause,
                    u.email AS acked_by, al.acknowledged_at,
                    (SELECT COUNT(*) FROM notification_deliveries d WHERE d.alert_id = al.id AND d.status = 'sent') AS notified,
                    (SELECT COUNT(*) FROM notification_deliveries d WHERE d.alert_id = al.id AND d.status = 'failed') AS failed,
                    al.incident_id
             FROM alerts al JOIN apps a ON a.id = al.app_id LEFT JOIN users u ON u.id = al.acknowledged_by ",
            $tail
        )
    };
}

fn duration_until(start: DateTime<Utc>, end: Option<DateTime<Utc>>) -> String {
    human_duration((end.unwrap_or_else(Utc::now) - start).num_seconds())
}

#[derive(Template)]
#[template(path = "admin_alerts.html")]
struct AlertsPage {
    shell: Shell,
    stats: Vec<Stat>,
    active: Vec<AlertCard>,
    history: Vec<AlertRow>,
    deliveries: Vec<DeliveryRow>,
    has_channels: bool,
}

#[derive(sqlx::FromRow)]
struct ChipDb {
    alert_id: Option<u64>,
    kind: String,
    name: String,
    status: String,
}

pub async fn alerts(PageViewer(user): PageViewer, pool: Data<MySqlPool>) -> PageResult {
    let active: Vec<AlertDb> = sqlx::query_as(alert_select!(
        "WHERE al.resolved_at IS NULL ORDER BY al.started_at DESC"
    ))
    .fetch_all(pool.get_ref())
    .await?;
    let history: Vec<AlertDb> = sqlx::query_as(alert_select!(
        "WHERE al.resolved_at IS NOT NULL ORDER BY al.started_at DESC LIMIT 50"
    ))
    .fetch_all(pool.get_ref())
    .await?;
    // Dernier état de chaque canal pour les alertes actives.
    let chips: Vec<ChipDb> = sqlx::query_as(
        "SELECT d.alert_id, c.kind, c.name, CAST(d.status AS CHAR) AS status
         FROM notification_deliveries d JOIN notification_channels c ON c.id = d.channel_id
         JOIN alerts al ON al.id = d.alert_id
         WHERE al.resolved_at IS NULL AND d.event = 'down' ORDER BY d.id",
    )
    .fetch_all(pool.get_ref())
    .await?;

    let count_since = |sql: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(pool.get_ref())
                .await
        }
    };
    let week =
        count_since("SELECT COUNT(*) FROM alerts WHERE started_at >= NOW() - INTERVAL 7 DAY")
            .await?;
    let sent = count_since("SELECT COUNT(*) FROM notification_deliveries WHERE status = 'sent' AND created_at >= NOW() - INTERVAL 1 DAY").await?;
    let failed = count_since("SELECT COUNT(*) FROM notification_deliveries WHERE status = 'failed' AND created_at >= NOW() - INTERVAL 1 DAY").await?;
    let mttr: Option<i64> = sqlx::query_scalar(
        "SELECT CAST(AVG(TIMESTAMPDIFF(SECOND, started_at, resolved_at)) AS SIGNED) FROM alerts
         WHERE resolved_at IS NOT NULL AND started_at >= NOW() - INTERVAL 30 DAY",
    )
    .fetch_one(pool.get_ref())
    .await?;
    let has_channels: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM notification_channels)")
            .fetch_one(pool.get_ref())
            .await?;

    render(AlertsPage {
        shell: shell(&pool, &user, "alerts").await?,
        stats: vec![
            Stat {
                label: "Active",
                value: active.len().to_string(),
                hint: format!(
                    "{} unacknowledged",
                    active
                        .iter()
                        .filter(|a| a.acknowledged_at.is_none())
                        .count()
                ),
                tone: if active.is_empty() { "up" } else { "down" },
            },
            Stat {
                label: "Alerts 7d",
                value: week.to_string(),
                hint: "opened".into(),
                tone: "none",
            },
            Stat {
                label: "MTTR 30d",
                value: mttr.map_or_else(|| "—".into(), human_duration),
                hint: "mean time to recover".into(),
                tone: "none",
            },
            Stat {
                label: "Sent 24h",
                value: sent.to_string(),
                hint: "notifications".into(),
                tone: "none",
            },
            Stat {
                label: "Failed 24h",
                value: failed.to_string(),
                hint: "after all retries".into(),
                tone: if failed > 0 { "down" } else { "none" },
            },
        ],
        active: active
            .into_iter()
            .map(|a| AlertCard {
                chips: chips
                    .iter()
                    .filter(|c| c.alert_id == Some(a.id))
                    .map(|c| ChannelChip {
                        kind: c.kind.clone(),
                        name: c.name.clone(),
                        status: c.status.clone(),
                    })
                    .collect(),
                id: a.id,
                app_id: a.app_id,
                app_name: a.app_name,
                started_iso: iso(a.started_at),
                started_human: human(a.started_at),
                duration: duration_until(a.started_at, None),
                cause: crate::monitors::readable_error(&a.cause.clone().unwrap_or_default()),
                cause_full: a.cause.unwrap_or_default(),
                acked_by: a
                    .acked_by
                    .or(a.acknowledged_at.map(|_| "a deleted user".into())),
            })
            .collect(),
        history: history
            .into_iter()
            .map(|a| AlertRow {
                id: a.id,
                app_name: a.app_name,
                started_iso: iso(a.started_at),
                started_human: human(a.started_at),
                duration: duration_until(a.started_at, a.resolved_at),
                cause: crate::monitors::readable_error(&a.cause.clone().unwrap_or_default()),
                cause_full: a.cause.unwrap_or_default(),
                notified: a.notified,
                failed: a.failed,
            })
            .collect(),
        deliveries: delivery_rows(alerts::deliveries(&pool, None, None, 30).await?),
        has_channels,
    })
}

// ---------- Détail d'une alerte ----------

struct TimelineItem {
    tone: &'static str,
    kind: Option<String>,
    title: String,
    detail: String,
    at_iso: String,
    at_human: String,
    at: DateTime<Utc>,
}

#[derive(Template)]
#[template(path = "admin_alert.html")]
struct AlertDetail {
    shell: Shell,
    id: u64,
    app_id: u64,
    app_name: String,
    resolved: bool,
    acked: bool,
    incident_id: Option<u64>,
    duration: String,
    started_human: String,
    cause: String,
    timeline: Vec<TimelineItem>,
    deliveries: Vec<DeliveryRow>,
    dots: String,
    checks: Vec<CheckRow>,
}

#[derive(sqlx::FromRow)]
struct CheckDb {
    checked_at: DateTime<Utc>,
    status: String,
    http_status: Option<u16>,
    latency_ms: Option<u32>,
    error: Option<String>,
}

pub async fn alert_detail(
    PageViewer(user): PageViewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    let id = id.into_inner();
    let a: AlertDb = sqlx::query_as(alert_select!("WHERE al.id = ?"))
        .bind(id)
        .fetch_one(pool.get_ref())
        .await?;
    let deliveries = alerts::deliveries(&pool, Some(id), None, 200).await?;

    let mut timeline = vec![TimelineItem {
        tone: "down",
        kind: None,
        title: "Alert opened".into(),
        detail: a.cause.clone().unwrap_or_default(),
        at_iso: iso(a.started_at),
        at_human: human(a.started_at),
        at: a.started_at,
    }];
    for d in &deliveries {
        let at = d.sent_at.unwrap_or(d.created_at);
        timeline.push(TimelineItem {
            tone: match d.status.as_str() {
                "sent" => "up",
                "failed" => "down",
                _ => "warn",
            },
            kind: Some(d.channel_kind.clone()),
            title: format!(
                "{} notification {} via {}",
                if d.event == "down" {
                    "Outage"
                } else {
                    "Recovery"
                },
                match d.status.as_str() {
                    "sent" => "sent",
                    "failed" => "failed",
                    _ => "queued",
                },
                d.channel_name
            ),
            detail: d
                .last_error
                .clone()
                .unwrap_or_else(|| format!("{} attempt(s)", d.attempts)),
            at_iso: iso(at),
            at_human: human(at),
            at,
        });
    }
    if let Some(at) = a.acknowledged_at {
        timeline.push(TimelineItem {
            tone: "info",
            kind: None,
            title: format!(
                "Acknowledged by {}",
                a.acked_by
                    .clone()
                    .unwrap_or_else(|| "a deleted user".into())
            ),
            detail: String::new(),
            at_iso: iso(at),
            at_human: human(at),
            at,
        });
    }
    if let Some(at) = a.resolved_at {
        timeline.push(TimelineItem {
            tone: "up",
            kind: None,
            title: "Resolved, the app is back up".into(),
            detail: format!("Down for {}", duration_until(a.started_at, Some(at))),
            at_iso: iso(at),
            at_human: human(at),
            at,
        });
    }
    timeline.sort_by_key(|t| t.at);

    // Checks autour de l'épisode : un peu avant l'ouverture, jusqu'à la résolution.
    let checks: Vec<CheckDb> = sqlx::query_as(
        "SELECT checked_at, CAST(status AS CHAR) AS status, http_status, latency_ms, error FROM checks
         WHERE app_id = ? AND checked_at >= ? AND checked_at <= ? ORDER BY checked_at DESC LIMIT 120",
    )
    .bind(a.app_id)
    .bind(a.started_at - Duration::minutes(10))
    .bind(a.resolved_at.map_or_else(Utc::now, |r| r + Duration::minutes(2)))
    .fetch_all(pool.get_ref())
    .await?;
    let ups: Vec<&str> = checks.iter().rev().map(|c| c.status.as_str()).collect();

    render(AlertDetail {
        shell: shell(&pool, &user, "alerts").await?,
        id: a.id,
        app_id: a.app_id,
        app_name: a.app_name,
        resolved: a.resolved_at.is_some(),
        acked: a.acknowledged_at.is_some(),
        incident_id: a.incident_id,
        duration: duration_until(a.started_at, a.resolved_at),
        started_human: human(a.started_at),
        cause: a.cause.unwrap_or_default(),
        timeline,
        deliveries: delivery_rows(deliveries),
        dots: svg::dots(&ups),
        checks: crate::pages::group_checks(
            checks
                .into_iter()
                .map(|c| (c.status, c.http_status.map_or_else(|| "—".into(), |s| s.to_string()), c.latency_ms, c.error, c.checked_at))
                .collect(),
            30,
        ),
    })
}

pub async fn alert_ack(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    match alerts::acknowledge(&pool, id, user.id).await {
        Ok(()) | Err(ApiError::Conflict(_)) => Ok(redirect(&format!("/admin/alerts/{id}"))),
        Err(e) => Err(e.into()),
    }
}

pub async fn delivery_retry(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    alerts::retry_delivery(&pool, id.into_inner()).await?;
    let back = req
        .headers()
        .get("Referer")
        .and_then(|r| r.to_str().ok())
        .and_then(|r| r.split_once("/admin/").map(|(_, p)| format!("/admin/{p}")))
        .unwrap_or_else(|| "/admin/alerts".into());
    Ok(redirect(&back))
}

// ---------- Canaux : liste ----------

struct ChannelCard {
    id: u64,
    name: String,
    kind: String,
    kind_label: &'static str,
    enabled: bool,
    scope: String,
    last_status: String,
    last_iso: String,
    last_human: String,
    sent_7d: i64,
    failed_7d: i64,
}

#[derive(Template)]
#[template(path = "admin_channels.html")]
struct ChannelsPage {
    shell: Shell,
    channels: Vec<ChannelCard>,
}

#[derive(sqlx::FromRow)]
struct ChannelStats {
    channel_id: u64,
    sent: i64,
    failed: i64,
}

pub async fn channels(PageViewer(user): PageViewer, pool: Data<MySqlPool>) -> PageResult {
    let list = channels::list(&pool).await?;
    let stats: Vec<ChannelStats> = sqlx::query_as(
        "SELECT channel_id, CAST(SUM(status = 'sent') AS SIGNED) AS sent, CAST(SUM(status = 'failed') AS SIGNED) AS failed
         FROM notification_deliveries WHERE created_at >= NOW() - INTERVAL 7 DAY GROUP BY channel_id",
    )
    .fetch_all(pool.get_ref())
    .await?;
    let mut cards = Vec::with_capacity(list.len());
    for c in list {
        let last = alerts::deliveries(&pool, None, Some(c.id), 1)
            .await?
            .into_iter()
            .next();
        let st = stats.iter().find(|s| s.channel_id == c.id);
        cards.push(ChannelCard {
            id: c.id,
            kind_label: c.kind_def().map_or("Unknown", |k| k.label),
            scope: if c.all_apps {
                "All apps".into()
            } else if c.app_ids.is_empty() && c.group_ids.is_empty() {
                "Not routed yet".into()
            } else {
                let mut parts = Vec::new();
                if !c.group_ids.is_empty() {
                    parts.push(format!(
                        "{} group{}",
                        c.group_ids.len(),
                        if c.group_ids.len() > 1 { "s" } else { "" }
                    ));
                }
                if !c.app_ids.is_empty() {
                    parts.push(format!(
                        "{} app{}",
                        c.app_ids.len(),
                        if c.app_ids.len() > 1 { "s" } else { "" }
                    ));
                }
                parts.join(" · ")
            },
            last_status: last.as_ref().map(|d| d.status.clone()).unwrap_or_default(),
            last_iso: last
                .as_ref()
                .map(|d| iso(d.sent_at.unwrap_or(d.created_at)))
                .unwrap_or_default(),
            last_human: last
                .as_ref()
                .map(|d| human(d.sent_at.unwrap_or(d.created_at)))
                .unwrap_or_default(),
            sent_7d: st.map_or(0, |s| s.sent),
            failed_7d: st.map_or(0, |s| s.failed),
            name: c.name,
            kind: c.kind,
            enabled: c.enabled,
        });
    }
    render(ChannelsPage {
        shell: shell(&pool, &user, "channels").await?,
        channels: cards,
    })
}

// ---------- Canaux : galerie ----------

struct KindView {
    key: &'static str,
    label: &'static str,
    description: &'static str,
}

struct CategoryView {
    name: &'static str,
    kinds: Vec<KindView>,
}

#[derive(Template)]
#[template(path = "admin_channel_gallery.html")]
struct GalleryPage {
    shell: Shell,
    total: usize,
    categories: Vec<CategoryView>,
}

pub async fn channel_gallery(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
    render(GalleryPage {
        shell: shell(&pool, &user, "channels").await?,
        total: KINDS.len(),
        categories: CATEGORIES
            .iter()
            .map(|cat| CategoryView {
                name: cat,
                kinds: KINDS
                    .iter()
                    .filter(|k| k.category == *cat)
                    .map(|k| KindView {
                        key: k.key,
                        label: k.label,
                        description: k.description,
                    })
                    .collect(),
            })
            .collect(),
    })
}

// ---------- Canaux : formulaire ----------

struct OptView {
    value: String,
    label: String,
    selected: bool,
}

struct FieldView {
    key: &'static str,
    label: &'static str,
    input: &'static str,
    value: String,
    required: bool,
    optional: bool,
    placeholder: String,
    help: &'static str,
    options: Vec<OptView>,
    secret_set: bool,
}

struct Pick {
    id: u64,
    name: String,
    hint: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "admin_channel_form.html")]
struct ChannelForm {
    shell: Shell,
    kind: &'static str,
    kind_label: &'static str,
    kind_description: &'static str,
    edit_id: Option<u64>,
    name: String,
    enabled: bool,
    all_apps: bool,
    fields: Vec<FieldView>,
    apps: Vec<Pick>,
    groups: Vec<Pick>,
    error: Option<String>,
    notice: Option<String>,
    deliveries: Vec<DeliveryRow>,
    events: Vec<(&'static str, &'static str, bool)>,
    min_severity: String,
    escalate_after_minutes: u32,
    quiet_start: String,
    quiet_end: String,
    title_template: String,
    body_template: String,
}

/// Valeurs saisies (ou stockées), clés de config sans préfixe.
struct FormState {
    name: String,
    enabled: bool,
    all_apps: bool,
    config: Map<String, Value>,
    app_ids: Vec<u64>,
    group_ids: Vec<u64>,
    options: channels::Options,
}

fn parse_form(body: &Bytes) -> Result<FormState, PageError> {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body)
        .map_err(|e| PageError(ApiError::BadRequest(format!("invalid form: {e}"))))?;
    let mut st = FormState {
        name: String::new(),
        enabled: false,
        all_apps: false,
        config: Map::new(),
        app_ids: Vec::new(),
        group_ids: Vec::new(),
        options: channels::Options {
            events: Vec::new(),
            ..Default::default()
        },
    };
    for (k, v) in pairs {
        match k.as_str() {
            "name" => st.name = v,
            "enabled" => st.enabled = true,
            "all_apps" => st.all_apps = true,
            "apps" => st.app_ids.extend(v.parse::<u64>().ok()),
            "groups" => st.group_ids.extend(v.parse::<u64>().ok()),
            "events" => st.options.events.push(v),
            "min_severity" => st.options.min_severity = v,
            "escalate_after_minutes" => st.options.escalate_after_minutes = v.parse().unwrap_or(0),
            "quiet_start" => st.options.quiet_start = Some(v),
            "quiet_end" => st.options.quiet_end = Some(v),
            "title_template" => st.options.title_template = Some(v),
            "body_template" => st.options.body_template = Some(v),
            _ => {
                if let Some(key) = k.strip_prefix("cfg_") {
                    st.config.insert(key.to_owned(), Value::String(v));
                }
            }
        }
    }
    Ok(st)
}

#[allow(clippy::too_many_arguments)] // ponytail: tout le contexte du formulaire, une struct dédiée n'apporterait rien
async fn channel_form(
    pool: &MySqlPool,
    user: &crate::auth::AuthUser,
    kind: &'static notify::Kind,
    edit_id: Option<u64>,
    st: FormState,
    stored_secrets: &Map<String, Value>,
    error: Option<String>,
    notice: Option<String>,
) -> PageResult {
    let apps: Vec<(u64, String, Option<String>)> = sqlx::query_as(
        "SELECT a.id, a.name, g.name FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id ORDER BY a.name",
    )
    .fetch_all(pool)
    .await?;
    let groups: Vec<(u64, String, i64)> = sqlx::query_as(
        "SELECT g.id, g.name, COUNT(a.id) FROM app_groups g LEFT JOIN apps a ON a.group_id = g.id GROUP BY g.id ORDER BY g.name",
    )
    .fetch_all(pool)
    .await?;
    let deliveries = match edit_id {
        Some(id) => delivery_rows(alerts::deliveries(pool, None, Some(id), 15).await?),
        None => Vec::new(),
    };
    let fields = kind
        .fields
        .iter()
        .map(|f| {
            let value = if f.ty == FieldType::Secret {
                String::new()
            } else {
                st.config
                    .get(f.key)
                    .and_then(Value::as_str)
                    .map_or_else(|| f.default.to_owned(), str::to_owned)
            };
            let secret_set = f.ty == FieldType::Secret
                && stored_secrets
                    .get(f.key)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
            FieldView {
                key: f.key,
                label: f.label,
                input: match f.ty {
                    FieldType::Secret => "password",
                    FieldType::Url => "url",
                    FieldType::Number => "number",
                    FieldType::Select(_) => "select",
                    FieldType::Text => "text",
                },
                options: match f.ty {
                    FieldType::Select(opts) => opts
                        .iter()
                        .map(|(v, l)| OptView {
                            value: (*v).into(),
                            label: (*l).into(),
                            selected: *v == value,
                        })
                        .collect(),
                    _ => Vec::new(),
                },
                placeholder: if secret_set {
                    "Saved · leave blank to keep".into()
                } else {
                    f.placeholder.into()
                },
                required: f.required && !secret_set,
                optional: !f.required,
                help: f.help,
                secret_set,
                value,
            }
        })
        .collect();
    let failed = error.is_some();
    with_status(
        render(ChannelForm {
            shell: shell(pool, user, "channels").await?,
            kind: kind.key,
            kind_label: kind.label,
            kind_description: kind.description,
            edit_id,
            name: st.name,
            enabled: st.enabled,
            all_apps: st.all_apps,
            fields,
            apps: apps
                .into_iter()
                .map(|(id, name, group)| Pick {
                    selected: st.app_ids.contains(&id),
                    id,
                    name,
                    hint: group.unwrap_or_default(),
                })
                .collect(),
            groups: groups
                .into_iter()
                .map(|(id, name, n)| Pick {
                    selected: st.group_ids.contains(&id),
                    id,
                    name,
                    hint: format!("{n} app{}", if n == 1 { "" } else { "s" }),
                })
                .collect(),
            error,
            notice,
            deliveries,
            events: [
                ("down", "Outage"),
                ("up", "Recovery"),
                ("reminder", "Reminder"),
                ("incident", "Incident"),
            ]
            .into_iter()
            .map(|(k, l)| (k, l, st.options.events.iter().any(|e| e == k)))
            .collect(),
            min_severity: st.options.min_severity.clone(),
            escalate_after_minutes: st.options.escalate_after_minutes,
            quiet_start: st.options.quiet_start.clone().unwrap_or_default(),
            quiet_end: st.options.quiet_end.clone().unwrap_or_default(),
            title_template: st.options.title_template.clone().unwrap_or_default(),
            body_template: st.options.body_template.clone().unwrap_or_default(),
        }),
        failed,
    )
}

fn kind_or_404(key: &str) -> Result<&'static notify::Kind, PageError> {
    notify::kind(key).ok_or(PageError(ApiError::NotFound))
}

pub async fn channel_new(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    kind: web::Path<String>,
) -> PageResult {
    let kind = kind_or_404(&kind)?;
    let st = FormState {
        name: kind.label.to_owned(),
        enabled: true,
        all_apps: true,
        config: Map::new(),
        app_ids: Vec::new(),
        group_ids: Vec::new(),
        options: channels::Options::default(),
    };
    channel_form(&pool, &user, kind, None, st, &Map::new(), None, None).await
}

fn input_of(kind: &notify::Kind, st: &FormState) -> ChannelInput {
    ChannelInput {
        name: st.name.clone(),
        kind: kind.key.to_owned(),
        enabled: st.enabled,
        all_apps: st.all_apps,
        config: st.config.clone(),
        app_ids: st.app_ids.clone(),
        group_ids: st.group_ids.clone(),
        options: st.options.clone(),
    }
}

pub async fn channel_create(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    kind: web::Path<String>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let kind = kind_or_404(&kind)?;
    let st = parse_form(&body)?;
    match channels::save(&pool, None, input_of(kind, &st)).await {
        Ok(id) => Ok(redirect(&format!("/admin/channels/{id}?created=1"))),
        Err(ApiError::BadRequest(msg) | ApiError::Conflict(msg)) => {
            channel_form(&pool, &user, kind, None, st, &Map::new(), Some(msg), None).await
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(serde::Deserialize)]
pub struct EditQuery {
    created: Option<u8>,
    saved: Option<u8>,
}

pub async fn channel_edit(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    q: web::Query<EditQuery>,
) -> PageResult {
    let ch = channels::fetch(&pool, id.into_inner()).await?;
    let kind = kind_or_404(&ch.kind)?;
    let notice = if q.created.is_some() {
        Some("Channel created. Send a test to check the configuration.".into())
    } else {
        q.saved.map(|_| "Changes saved.".into())
    };
    let st = FormState {
        name: ch.name.clone(),
        enabled: ch.enabled,
        all_apps: ch.all_apps,
        config: ch.config.clone(),
        app_ids: ch.app_ids.clone(),
        group_ids: ch.group_ids.clone(),
        options: ch.options.clone(),
    };
    channel_form(
        &pool,
        &user,
        kind,
        Some(ch.id),
        st,
        &ch.config,
        None,
        notice,
    )
    .await
}

pub async fn channel_update(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let ch = channels::fetch(&pool, id.into_inner()).await?;
    let kind = kind_or_404(&ch.kind)?;
    let st = parse_form(&body)?;
    match channels::save(&pool, Some(ch.id), input_of(kind, &st)).await {
        Ok(_) => Ok(redirect(&format!("/admin/channels/{}?saved=1", ch.id))),
        Err(ApiError::BadRequest(msg) | ApiError::Conflict(msg)) => {
            channel_form(
                &pool,
                &user,
                kind,
                Some(ch.id),
                st,
                &ch.config,
                Some(msg),
                None,
            )
            .await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn channel_test(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    let ch = channels::fetch(&pool, id.into_inner()).await?;
    let kind = kind_or_404(&ch.kind)?;
    let result = channels::send_test(&pool, ch.id).await?;
    let st = FormState {
        name: ch.name.clone(),
        enabled: ch.enabled,
        all_apps: ch.all_apps,
        config: ch.config.clone(),
        app_ids: ch.app_ids.clone(),
        group_ids: ch.group_ids.clone(),
        options: ch.options.clone(),
    };
    match result {
        Ok(()) => {
            channel_form(
                &pool,
                &user,
                kind,
                Some(ch.id),
                st,
                &ch.config,
                None,
                Some(format!("Test notification sent via {}.", kind.label)),
            )
            .await
        }
        Err(e) => {
            channel_form(
                &pool,
                &user,
                kind,
                Some(ch.id),
                st,
                &ch.config,
                Some(format!("Test failed: {e}")),
                None,
            )
            .await
        }
    }
}

pub async fn channel_delete(
    req: HttpRequest,
    _: PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    channels::remove(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/channels"))
}
