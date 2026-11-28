//! Exploitation : agrégats journaliers et purge, /metrics Prometheus, rapports SLA, sauvegarde.
use std::fmt::Write;
use std::time::Duration;

use actix_web::{HttpRequest, HttpResponse, http::header, rt, web, web::Data};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::MySqlPool;
use tracing::{error, info};

use crate::auth::Admin;
use crate::error::{ApiError, ApiResult};

// ---------- Rétention ----------

pub async fn setting_i64(pool: &MySqlPool, key: &str, default: i64) -> i64 {
    sqlx::query_scalar::<_, Option<i64>>(
        "SELECT CAST(`value` AS SIGNED) FROM settings WHERE `key` = ?",
    )
    .bind(key)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or(default)
}

/// Recalcule les agrégats des 7 derniers jours puis purge par jours entiers :
/// un jour est soit complet dans `checks`, soit absent, jamais à moitié (agrégats justes).
/// Recalcule les agrégats des `days` derniers jours depuis la table brute.
pub async fn rollup(pool: &MySqlPool, days: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO check_daily (app_id, day, up, degraded, total, latency_sum, latency_count)
         SELECT app_id, DATE(checked_at), SUM(status <> 'down'), SUM(status = 'degraded'), COUNT(*), COALESCE(SUM(latency_ms), 0), COUNT(latency_ms)
         FROM checks WHERE checked_at >= UTC_DATE() - INTERVAL ? DAY GROUP BY app_id, DATE(checked_at)
         ON DUPLICATE KEY UPDATE up = VALUES(up), degraded = VALUES(degraded), total = VALUES(total),
                                 latency_sum = VALUES(latency_sum), latency_count = VALUES(latency_count)",
    )
    .bind(days)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn housekeeping(pool: &MySqlPool) -> Result<(), sqlx::Error> {
    let retention = setting_i64(pool, "retention_days", 30).await.max(7);
    rollup(pool, 7).await?;
    let mut purged = 0u64;
    loop {
        let n = sqlx::query(
            "DELETE FROM checks WHERE checked_at < UTC_DATE() - INTERVAL ? DAY LIMIT 10000",
        )
        .bind(retention)
        .execute(pool)
        .await?
        .rows_affected();
        purged += n;
        if n < 10000 {
            break;
        }
    }
    for q in [
        "DELETE FROM sessions WHERE expires_at < NOW()",
        "DELETE FROM login_challenges WHERE expires_at < NOW()",
        "DELETE FROM oidc_states WHERE expires_at < NOW()",
        "DELETE FROM notification_deliveries WHERE status <> 'pending' AND created_at < NOW() - INTERVAL 90 DAY",
        "DELETE FROM audit_log WHERE created_at < NOW() - INTERVAL 365 DAY",
    ] {
        sqlx::query(q).execute(pool).await?;
    }
    if purged > 0 {
        info!("housekeeping: purged {purged} raw checks older than {retention} days");
    }
    Ok(())
}

pub fn spawn_housekeeping(pool: MySqlPool) {
    rt::spawn(async move {
        let mut tick = rt::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            if let Err(e) = housekeeping(&pool).await {
                error!("housekeeping failed: {e}");
            }
        }
    });
}

// ---------- Prometheus ----------

fn esc_label(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ")
}

#[derive(sqlx::FromRow)]
struct MetricRow {
    id: u64,
    name: String,
    group_name: Option<String>,
    status: String,
    enabled: bool,
    latency_ms: Option<u32>,
    up24: i64,
    total24: i64,
}

/// Désactivé sans METRICS_TOKEN ; sinon `Authorization: Bearer <METRICS_TOKEN>`.
pub async fn metrics(req: HttpRequest, pool: Data<MySqlPool>) -> HttpResponse {
    let Some(expected) = std::env::var("METRICS_TOKEN")
        .ok()
        .filter(|t| t.len() >= 16)
    else {
        return HttpResponse::NotFound().finish();
    };
    let given = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or("");
    // Comparaison en temps constant.
    let same = given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0;
    if !same {
        return HttpResponse::Unauthorized().finish();
    }
    let rows: Vec<MetricRow> = match sqlx::query_as(
        "SELECT a.id, a.name, g.name AS group_name, CAST(a.status AS CHAR) AS status, a.enabled,
                (SELECT latency_ms FROM checks c WHERE c.app_id = a.id ORDER BY c.id DESC LIMIT 1) AS latency_ms,
                CAST(COALESCE((SELECT SUM(status <> 'down') FROM checks c WHERE c.app_id = a.id AND c.checked_at >= NOW() - INTERVAL 1 DAY), 0) AS SIGNED) AS up24,
                (SELECT COUNT(*) FROM checks c WHERE c.app_id = a.id AND c.checked_at >= NOW() - INTERVAL 1 DAY) AS total24
         FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id ORDER BY a.id",
    )
    .fetch_all(pool.get_ref())
    .await
    {
        Ok(r) => r,
        Err(e) => {
            error!("metrics query failed: {e}");
            return HttpResponse::InternalServerError().finish();
        }
    };
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM alerts WHERE resolved_at IS NULL),
                (SELECT COUNT(*) FROM incidents WHERE status <> 'resolved'),
                (SELECT COUNT(*) FROM notification_deliveries WHERE status = 'pending')",
    )
    .fetch_one(pool.get_ref())
    .await
    .unwrap_or((0, 0, 0));

    let mut out = String::new();
    out.push_str("# HELP nines_app_up 1 if the last check succeeded (up or degraded), 0 if it failed, -1 if unknown or paused.\n# TYPE nines_app_up gauge\n");
    for r in &rows {
        let v = match (r.enabled, r.status.as_str()) {
            (true, "up" | "degraded") => 1,
            (true, "down") => 0,
            _ => -1,
        };
        let _ = writeln!(
            out,
            "nines_app_up{{app_id=\"{}\",app=\"{}\",group=\"{}\"}} {v}",
            r.id,
            esc_label(&r.name),
            esc_label(r.group_name.as_deref().unwrap_or(""))
        );
    }
    out.push_str("# HELP nines_app_latency_ms Response time of the last check.\n# TYPE nines_app_latency_ms gauge\n");
    for r in rows.iter().filter(|r| r.latency_ms.is_some()) {
        let _ = writeln!(
            out,
            "nines_app_latency_ms{{app_id=\"{}\",app=\"{}\"}} {}",
            r.id,
            esc_label(&r.name),
            r.latency_ms.unwrap_or(0)
        );
    }
    out.push_str("# HELP nines_app_uptime_ratio_24h Share of successful checks over 24 hours.\n# TYPE nines_app_uptime_ratio_24h gauge\n");
    for r in rows.iter().filter(|r| r.total24 > 0) {
        let _ = writeln!(
            out,
            "nines_app_uptime_ratio_24h{{app_id=\"{}\",app=\"{}\"}} {:.6}",
            r.id,
            esc_label(&r.name),
            r.up24 as f64 / r.total24 as f64
        );
    }
    let _ = write!(
        out,
        "# TYPE nines_alerts_open gauge\nnines_alerts_open {}\n# TYPE nines_incidents_open gauge\nnines_incidents_open {}\n# TYPE nines_deliveries_pending gauge\nnines_deliveries_pending {}\n",
        counts.0, counts.1, counts.2
    );
    HttpResponse::Ok()
        .content_type("text/plain; version=0.0.4")
        .body(out)
}

// ---------- Rapports SLA ----------

#[derive(Serialize)]
pub struct ReportRow {
    pub app_id: u64,
    pub app: String,
    pub group: String,
    pub uptime: Option<f64>,
    pub checks: i64,
    pub downtime_minutes: i64,
    pub alerts: i64,
    pub incidents: i64,
    pub met: Option<bool>,
}

impl ReportRow {
    pub fn uptime_label(&self) -> String {
        crate::svg::fmt_pct(self.uptime)
    }
}

pub fn month_bounds(month: &str) -> ApiResult<(NaiveDate, NaiveDate)> {
    let start = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
        .map_err(|_| ApiError::BadRequest("month must be YYYY-MM".into()))?;
    let end = if start.month() == 12 {
        NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
    }
    .ok_or(ApiError::Internal)?;
    Ok((start, end))
}

pub fn current_month() -> String {
    Utc::now().format("%Y-%m").to_string()
}

#[derive(sqlx::FromRow)]
struct ReportDb {
    id: u64,
    name: String,
    group_name: Option<String>,
    up: Option<i64>,
    total: Option<i64>,
    downtime: Option<i64>,
    alerts: i64,
    incidents: i64,
}

pub async fn report(pool: &MySqlPool, month: &str) -> ApiResult<(Vec<ReportRow>, f64)> {
    let (start, end) = month_bounds(month)?;
    // La journée en cours n'est agrégée que toutes les heures : on la rafraîchit avant le rapport.
    rollup(pool, 1).await?;
    let target =
        sqlx::query_scalar::<_, String>("SELECT `value` FROM settings WHERE `key` = 'sla_target'")
            .fetch_optional(pool)
            .await?
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(99.9);
    let rows: Vec<ReportDb> = sqlx::query_as(
        "SELECT a.id, a.name, g.name AS group_name,
                CAST((SELECT SUM(d.up) FROM check_daily d WHERE d.app_id = a.id AND d.day >= ? AND d.day < ?) AS SIGNED) AS up,
                CAST((SELECT SUM(d.total) FROM check_daily d WHERE d.app_id = a.id AND d.day >= ? AND d.day < ?) AS SIGNED) AS total,
                CAST((SELECT SUM(TIMESTAMPDIFF(SECOND, GREATEST(al.started_at, ?), LEAST(COALESCE(al.resolved_at, NOW(3)), ?)))
                      FROM alerts al WHERE al.app_id = a.id AND al.started_at < ? AND COALESCE(al.resolved_at, NOW(3)) > ?) AS SIGNED) AS downtime,
                (SELECT COUNT(*) FROM alerts al WHERE al.app_id = a.id AND al.started_at >= ? AND al.started_at < ?) AS alerts,
                (SELECT COUNT(*) FROM incidents i JOIN incident_apps ia ON ia.incident_id = i.id
                 WHERE ia.app_id = a.id AND i.started_at >= ? AND i.started_at < ?) AS incidents
         FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id ORDER BY g.sort_order, g.name, a.sort_order, a.name",
    )
    .bind(start)
    .bind(end)
    .bind(start)
    .bind(end)
    .bind(start)
    .bind(end)
    .bind(end)
    .bind(start)
    .bind(start)
    .bind(end)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    Ok((
        rows.into_iter()
            .map(|r| {
                let uptime = crate::svg::pct(r.up.unwrap_or(0), r.total.unwrap_or(0));
                ReportRow {
                    app_id: r.id,
                    app: r.name,
                    group: r.group_name.unwrap_or_default(),
                    met: uptime.map(|u| u >= target),
                    uptime,
                    checks: r.total.unwrap_or(0),
                    downtime_minutes: r.downtime.unwrap_or(0).max(0) / 60,
                    alerts: r.alerts,
                    incidents: r.incidents,
                }
            })
            .collect(),
        target,
    ))
}

/// Champ CSV : guillemets doublés, et neutralisation des formules (=, +, -, @) pour les tableurs.
fn csv_field(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@']) {
        format!("'{s}")
    } else {
        s.to_owned()
    };
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub fn report_csv(rows: &[ReportRow], target: f64) -> String {
    let mut out = String::from(
        "app,group,uptime_percent,checks,downtime_minutes,alerts,incidents,sla_target,sla_met\n",
    );
    for r in rows {
        let _ = writeln!(
            out,
            "{},{},{},{},{},{},{},{},{}",
            csv_field(&r.app),
            csv_field(&r.group),
            r.uptime.map(|u| format!("{u:.4}")).unwrap_or_default(),
            r.checks,
            r.downtime_minutes,
            r.alerts,
            r.incidents,
            target,
            r.met.map(|m| m.to_string()).unwrap_or_default()
        );
    }
    out
}

#[derive(Deserialize)]
pub struct MonthQuery {
    pub month: Option<String>,
    pub format: Option<String>,
}

pub async fn api_report(
    _: crate::auth::Viewer,
    pool: Data<MySqlPool>,
    q: web::Query<MonthQuery>,
) -> ApiResult<HttpResponse> {
    let month = q.month.clone().unwrap_or_else(current_month);
    let (rows, target) = report(&pool, &month).await?;
    if q.format.as_deref() == Some("csv") {
        return Ok(HttpResponse::Ok()
            .content_type("text/csv; charset=utf-8")
            .insert_header((
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"nines-sla-{month}.csv\""),
            ))
            .body(report_csv(&rows, target)));
    }
    Ok(HttpResponse::Ok().json(json!({ "month": month, "sla_target": target, "apps": rows })))
}

// ---------- Sauvegarde ----------

/// Export de toute la configuration (pas l'historique). Les secrets des canaux restent chiffrés :
/// l'import exige la même SECRET_KEY.
pub async fn export(pool: &MySqlPool) -> ApiResult<Value> {
    let settings: Vec<(String, String)> = sqlx::query_as("SELECT `key`, `value` FROM settings")
        .fetch_all(pool)
        .await?;
    let groups: Vec<(String, i32, bool)> =
        sqlx::query_as("SELECT name, sort_order, collapsed FROM app_groups ORDER BY id")
            .fetch_all(pool)
            .await?;
    #[derive(sqlx::FromRow, Serialize)]
    struct AppRow {
        name: String,
        public_name: Option<String>,
        description: Option<String>,
        public: bool,
        sort_order: i32,
        group: Option<String>,
        enabled: bool,
        check_type: String,
        url: String,
        expected_status: u16,
        interval_seconds: u32,
        timeout_seconds: u32,
        alert_after: u8,
        auto_incident: String,
        retries: u8,
        degraded_ms: u32,
        /// Chiffrée : comme les canaux, l'import exige la même SECRET_KEY.
        config_encrypted: Option<String>,
    }
    let apps: Vec<AppRow> = sqlx::query_as(
        "SELECT a.name, a.public_name, a.description, a.public, a.sort_order, g.name AS `group`, a.enabled,
                CAST(a.check_type AS CHAR) AS check_type, a.url, a.expected_status, a.interval_seconds, a.timeout_seconds,
                a.alert_after, CAST(a.auto_incident AS CHAR) AS auto_incident, a.retries, a.degraded_ms,
                a.config AS config_encrypted
         FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id ORDER BY a.id",
    )
    .fetch_all(pool)
    .await?;
    let mut channels = Vec::new();
    for c in crate::channels::list(pool).await? {
        let raw: String =
            sqlx::query_scalar("SELECT config FROM notification_channels WHERE id = ?")
                .bind(c.id)
                .fetch_one(pool)
                .await?;
        let app_names: Vec<String> = sqlx::query_scalar("SELECT a.name FROM channel_apps ca JOIN apps a ON a.id = ca.app_id WHERE ca.channel_id = ?").bind(c.id).fetch_all(pool).await?;
        let group_names: Vec<String> = sqlx::query_scalar("SELECT g.name FROM channel_groups cg JOIN app_groups g ON g.id = cg.group_id WHERE cg.channel_id = ?").bind(c.id).fetch_all(pool).await?;
        channels.push(json!({
            "name": c.name, "kind": c.kind, "enabled": c.enabled, "all_apps": c.all_apps,
            "options": c.options, "config_encrypted": raw, "apps": app_names, "groups": group_names,
        }));
    }
    let pages = crate::status_pages::export_all(pool).await?;
    let mut conn = pool.acquire().await?;
    let schedules: Vec<Value> = crate::oncall::views(&mut conn)
        .await?
        .into_iter()
        .map(|v| json!({ "name": v.schedule.name, "rotation_days": v.schedule.rotation_days, "starts_on": v.schedule.starts_on, "members": v.members.into_iter().map(|m| m.1).collect::<Vec<_>>() }))
        .collect();
    Ok(json!({
        "nines_backup": 1,
        "exported_at": Utc::now(),
        "settings": settings.into_iter().map(|(k, v)| json!({ "key": k, "value": v })).collect::<Vec<_>>(),
        "groups": groups.into_iter().map(|(n, o, c)| json!({ "name": n, "sort_order": o, "collapsed": c })).collect::<Vec<_>>(),
        "apps": apps,
        "channels": channels,
        "status_pages": pages,
        "oncall_schedules": schedules,
    }))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// Import en fusion : ce qui existe déjà (même nom ou slug) est conservé tel quel.
pub async fn import(pool: &MySqlPool, data: &Value) -> ApiResult<Value> {
    if data.get("nines_backup").and_then(Value::as_i64) != Some(1) {
        return Err(ApiError::BadRequest("not a nines backup file".into()));
    }
    let mut created = serde_json::Map::new();
    let mut count = |k: &str| {
        *created.entry(k.to_owned()).or_insert(json!(0)) =
            json!(created.get(k).and_then(Value::as_i64).unwrap_or(0) + 1)
    };
    // Réglages : les valeurs de la sauvegarde remplacent les actuelles (validées comme via l'API).
    let mut st = crate::settings::load(pool).await?;
    let saved: std::collections::HashMap<String, String> = data
        .get("settings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|kv| (s(kv, "key"), s(kv, "value")))
        .collect();
    if !saved.is_empty() {
        if let Some(v) = saved.get("instance_name") {
            st.instance_name = v.clone();
        }
        if let Some(v) = saved.get("retention_days").and_then(|v| v.parse().ok()) {
            st.retention_days = v;
        }
        if let Some(v) = saved.get("remind_every_minutes").and_then(|v| v.parse().ok()) {
            st.remind_every_minutes = v;
        }
        if let Some(v) = saved.get("sla_target").and_then(|v| v.parse().ok()) {
            st.sla_target = v;
        }
        st = st.validate()?;
    }
    let mut tx = pool.begin().await?;
    if !saved.is_empty() {
        crate::settings::write(&mut tx, &st).await?;
        count("settings");
    }
    for g in data
        .get("groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let r = sqlx::query(
            "INSERT IGNORE INTO app_groups (name, sort_order, collapsed) VALUES (?, ?, ?)",
        )
        .bind(s(g, "name"))
        .bind(g.get("sort_order").and_then(Value::as_i64).unwrap_or(0))
        .bind(g.get("collapsed").and_then(Value::as_bool).unwrap_or(false))
        .execute(&mut *tx)
        .await?;
        if r.rows_affected() == 1 {
            count("groups");
        }
    }
    for a in data
        .get("apps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM apps WHERE name = ?)")
            .bind(s(a, "name"))
            .fetch_one(&mut *tx)
            .await?;
        if exists {
            continue;
        }
        // Passée comme config existante : le token de push du heartbeat survit à la restauration.
        let imported = crate::monitors::decrypt(a.get("config_encrypted").and_then(Value::as_str));
        let fields = crate::apps::AppFields {
            group_id: match a.get("group").and_then(Value::as_str) {
                Some(g) => {
                    sqlx::query_scalar("SELECT id FROM app_groups WHERE name = ?")
                        .bind(g)
                        .fetch_optional(&mut *tx)
                        .await?
                }
                None => None,
            },
            name: s(a, "name"),
            public_name: a
                .get("public_name")
                .and_then(Value::as_str)
                .map(str::to_owned),
            description: a
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned),
            public: a.get("public").and_then(Value::as_bool).unwrap_or(true),
            enabled: a.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            check_type: a.get("check_type").and_then(Value::as_str).unwrap_or("http").to_owned(),
            url: s(a, "url"),
            config: imported.clone(),
            retries: a.get("retries").and_then(Value::as_u64).unwrap_or(0) as u8,
            degraded_ms: a.get("degraded_ms").and_then(Value::as_u64).unwrap_or(0) as u32,
            expected_status: a
                .get("expected_status")
                .and_then(Value::as_u64)
                .unwrap_or(200) as u16,
            interval_seconds: a
                .get("interval_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(60) as u32,
            timeout_seconds: a
                .get("timeout_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(10) as u32,
            alert_after: a.get("alert_after").and_then(Value::as_u64).unwrap_or(2) as u8,
            auto_incident: a
                .get("auto_incident")
                .and_then(Value::as_str)
                .unwrap_or("off")
                .to_owned(),
        }
        .validate(Some(&imported))?;
        let id = crate::apps::insert_app(&mut *tx, &fields).await?;
        sqlx::query("UPDATE apps SET sort_order = ? WHERE id = ?")
            .bind(a.get("sort_order").and_then(Value::as_i64).unwrap_or(0))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        count("apps");
    }
    for c in data
        .get("channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM notification_channels WHERE name = ?)")
                .bind(s(c, "name"))
                .fetch_one(&mut *tx)
                .await?;
        if exists || crate::notify::kind(&s(c, "kind")).is_none() {
            continue;
        }
        let o = c.get("options").cloned().unwrap_or(json!({}));
        let events = o
            .get("events")
            .and_then(Value::as_array)
            .map(|e| {
                e.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_else(|| "down,up,reminder,incident".into());
        let id = sqlx::query(
            "INSERT INTO notification_channels (name, kind, enabled, all_apps, config, events, min_severity, escalate_after_minutes,
                                                quiet_start, quiet_end, title_template, body_template)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(s(c, "name"))
        .bind(s(c, "kind"))
        .bind(c.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .bind(c.get("all_apps").and_then(Value::as_bool).unwrap_or(false))
        .bind(s(c, "config_encrypted"))
        .bind(events)
        .bind(o.get("min_severity").and_then(Value::as_str).unwrap_or("low"))
        .bind(o.get("escalate_after_minutes").and_then(Value::as_u64).unwrap_or(0))
        .bind(o.get("quiet_start").and_then(Value::as_str))
        .bind(o.get("quiet_end").and_then(Value::as_str))
        .bind(o.get("title_template").and_then(Value::as_str))
        .bind(o.get("body_template").and_then(Value::as_str))
        .execute(&mut *tx)
        .await?
        .last_insert_id();
        for name in c
            .get("apps")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            sqlx::query("INSERT IGNORE INTO channel_apps (channel_id, app_id) SELECT ?, id FROM apps WHERE name = ?").bind(id).bind(name).execute(&mut *tx).await?;
        }
        for name in c
            .get("groups")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            sqlx::query("INSERT IGNORE INTO channel_groups (channel_id, group_id) SELECT ?, id FROM app_groups WHERE name = ?").bind(id).bind(name).execute(&mut *tx).await?;
        }
        count("channels");
    }
    for p in data
        .get("status_pages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if crate::status_pages::import_one(&mut tx, p).await? {
            count("status_pages");
        }
    }
    for sch in data
        .get("oncall_schedules")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(starts_on) = sch
            .get("starts_on")
            .and_then(Value::as_str)
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        else {
            continue;
        };
        let r = sqlx::query(
            "INSERT IGNORE INTO oncall_schedules (name, rotation_days, starts_on) VALUES (?, ?, ?)",
        )
        .bind(s(sch, "name"))
        .bind(
            sch.get("rotation_days")
                .and_then(Value::as_u64)
                .unwrap_or(7)
                .clamp(1, 90),
        )
        .bind(starts_on)
        .execute(&mut *tx)
        .await?;
        if r.rows_affected() == 1 {
            let id = r.last_insert_id();
            for (pos, email) in sch
                .get("members")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .enumerate()
            {
                sqlx::query("INSERT INTO oncall_members (schedule_id, position, user_id) SELECT ?, ?, id FROM users WHERE email = ?")
                    .bind(id)
                    .bind(pos as u16)
                    .bind(email)
                    .execute(&mut *tx)
                    .await?;
            }
            count("oncall_schedules");
        }
    }
    tx.commit().await?;
    Ok(Value::Object(created))
}

pub fn backup_response(data: &Value) -> HttpResponse {
    HttpResponse::Ok()
        .content_type("application/json")
        .insert_header((
            header::CONTENT_DISPOSITION,
            format!(
                "attachment; filename=\"nines-backup-{}.json\"",
                Utc::now().format("%Y%m%d-%H%M")
            ),
        ))
        .body(serde_json::to_string_pretty(data).unwrap_or_default())
}

pub async fn api_export(_: Admin, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    Ok(backup_response(&export(&pool).await?))
}

pub async fn api_import(
    _: Admin,
    pool: Data<MySqlPool>,
    body: web::Json<Value>,
) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(json!({ "created": import(&pool, &body).await? })))
}

/// Logo en base64 dans l'export des status pages.
pub fn b64(data: &[u8]) -> String {
    STANDARD.encode(data)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    STANDARD.decode(s).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_neutralises_formulas_and_quotes() {
        assert_eq!(csv_field("=cmd()"), "\"'=cmd()\"");
        assert_eq!(csv_field("a \"b\""), "\"a \"\"b\"\"\"");
        assert_eq!(
            month_bounds("2026-12").unwrap().1,
            NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()
        );
        assert!(month_bounds("2026-13").is_err());
    }
}
