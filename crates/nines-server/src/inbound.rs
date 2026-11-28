#![allow(clippy::cmp_owned)]
//! Webhooks entrants : Prometheus Alertmanager, Grafana et JSON générique déclarent des incidents
//! (canaux et abonnés notifiés) et les résolvent quand l'alerte externe se résout.
use actix_web::{HttpRequest, HttpResponse, web::{self, Bytes, Data}};
use askama::Template;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::MySqlPool;

use crate::auth::{Editor, random_hex, token_hash};
use crate::crypto;
use crate::error::{ApiError, ApiResult};
use crate::incidents;
use crate::pages::{PageEditor, PageError, PageResult, Shell, redirect, render, same_origin, shell};

pub const KINDS: &[(&str, &str)] = &[("alertmanager", "Prometheus Alertmanager"), ("grafana", "Grafana alerting"), ("generic", "Generic JSON")];
/// Limite d'actix pour un corps brut (256 Kio) ; au-delà, 413.
const MAX_BODY: usize = 256 * 1024;

// ---------- Lecture des formats ----------

/// Une alerte externe, quel que soit le format d'origine.
#[derive(Debug, PartialEq)]
pub struct Alert {
    pub fingerprint: String,
    pub firing: bool,
    pub title: String,
    pub message: String,
    pub severity: Option<String>,
}

/// critical / high / warning / info… -> les quatre sévérités de nines.
fn severity(label: &str) -> Option<String> {
    match label.to_lowercase().as_str() {
        "critical" | "crit" | "emergency" | "fatal" | "page" | "p1" => Some("critical"),
        "high" | "error" | "major" | "p2" => Some("high"),
        "warning" | "warn" | "medium" | "minor" | "p3" => Some("medium"),
        "info" | "low" | "notice" | "p4" | "p5" => Some("low"),
        _ => None,
    }
    .map(str::to_owned)
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_owned()
}

/// Alertmanager et Grafana partagent la forme `{ alerts: [{ status, labels, annotations, fingerprint }] }`.
fn parse_grouped(v: &Value) -> Vec<Alert> {
    v.get("alerts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|a| {
            let labels = a.get("labels").cloned().unwrap_or(json!({}));
            let ann = a.get("annotations").cloned().unwrap_or(json!({}));
            let name = s(&labels, "alertname");
            let summary = s(&ann, "summary");
            let title = match (name.is_empty(), summary.is_empty()) {
                (false, false) => format!("{name}: {summary}"),
                (false, true) => name.clone(),
                (true, false) => summary.clone(),
                (true, true) => "Alert".into(),
            };
            let description = s(&ann, "description");
            let fingerprint = match s(a, "fingerprint") {
                f if !f.is_empty() => f,
                // Sans empreinte : les labels triés identifient l'alerte.
                _ => labels.as_object().map(|m| { let mut l: Vec<String> = m.iter().map(|(k, v)| format!("{k}={v}")).collect(); l.sort(); l.join(",") }).unwrap_or_default(),
            };
            Alert {
                fingerprint: fingerprint.chars().take(255).collect(),
                firing: s(a, "status") != "resolved",
                message: if description.is_empty() { summary } else { description },
                severity: severity(&s(&labels, "severity")),
                title,
            }
        })
        .collect()
}

/// `{ "title", "status": "firing" | "resolved", "severity", "message", "fingerprint" }`, ou une liste.
fn parse_generic(v: &Value) -> Vec<Alert> {
    let one = |a: &Value| {
        let title = s(a, "title");
        Alert {
            fingerprint: match s(a, "fingerprint") { f if !f.is_empty() => f, _ => title.clone() }.chars().take(255).collect(),
            firing: !matches!(s(a, "status").to_lowercase().as_str(), "resolved" | "ok" | "up"),
            message: s(a, "message"),
            severity: severity(&s(a, "severity")),
            title: if title.is_empty() { "Alert".into() } else { title },
        }
    };
    match v {
        Value::Array(items) => items.iter().map(one).collect(),
        other => vec![one(other)],
    }
}

pub fn parse(kind: &str, v: &Value) -> Vec<Alert> {
    match kind {
        "generic" => parse_generic(v),
        _ => parse_grouped(v),
    }
}

// ---------- Réception ----------

#[derive(sqlx::FromRow)]
struct Hook {
    id: u64,
    name: String,
    kind: String,
    severity: String,
    public: bool,
}

/// POST /hooks/{token}
pub async fn receive(pool: Data<MySqlPool>, token: web::Path<String>, body: Bytes) -> ApiResult<HttpResponse> {
    let hook: Option<Hook> = sqlx::query_as("SELECT id, name, CAST(kind AS CHAR) AS kind, CAST(severity AS CHAR) AS severity, public FROM inbound_hooks WHERE token_hash = ?")
        .bind(token_hash(&token))
        .fetch_optional(pool.get_ref())
        .await?;
    let hook = hook.ok_or(ApiError::NotFound)?;
    if body.len() > MAX_BODY {
        return Err(ApiError::BadRequest("payload too large".into()));
    }
    let v: Value = serde_json::from_slice(&body).map_err(|_| ApiError::BadRequest("the body must be JSON".into()))?;
    let alerts = parse(&hook.kind, &v);
    let apps: Vec<u64> = sqlx::query_scalar("SELECT app_id FROM inbound_hook_apps WHERE hook_id = ?").bind(hook.id).fetch_all(pool.get_ref()).await?;
    // Un envoi à la fois par intégration (toutes instances) : deux livraisons de la même alerte
    // ne déclarent pas deux incidents.
    let mut lock = pool.acquire().await?;
    let name = format!("nines-hook-{}", hook.id);
    let got: Option<i64> = sqlx::query_scalar("SELECT GET_LOCK(?, 10)").bind(&name).fetch_one(&mut *lock).await?;
    if got != Some(1) {
        return Err(ApiError::TooManyRequests);
    }
    let result = process(&pool, &hook, &apps, &alerts).await;
    let _ = sqlx::query("SELECT RELEASE_LOCK(?)").bind(&name).execute(&mut *lock).await;
    let (declared, resolved, ignored) = result?;
    sqlx::query("UPDATE inbound_hooks SET received = received + 1, last_received_at = NOW(3) WHERE id = ?").bind(hook.id).execute(pool.get_ref()).await?;
    Ok(HttpResponse::Ok().json(json!({ "alerts": alerts.len(), "declared": declared, "resolved": resolved, "ignored": ignored })))
}

async fn process(pool: &MySqlPool, hook: &Hook, apps: &[u64], alerts: &[Alert]) -> ApiResult<(u32, u32, u32)> {
    let (mut declared, mut resolved, mut ignored) = (0, 0, 0);
    for a in alerts.iter().filter(|a| !a.fingerprint.is_empty()) {
        let open: Option<u64> = sqlx::query_scalar(
            "SELECT ii.incident_id FROM inbound_incidents ii JOIN incidents i ON i.id = ii.incident_id
             WHERE ii.hook_id = ? AND ii.fingerprint = ? AND i.status <> 'resolved'",
        )
        .bind(hook.id)
        .bind(&a.fingerprint)
        .fetch_optional(pool)
        .await?;
        match (a.firing, open) {
            // Toujours en cours : Alertmanager renvoie l'alerte à chaque repeat_interval, on ne répète pas.
            (true, Some(_)) | (false, None) => ignored += 1,
            (true, None) => {
                let sev = a.severity.as_deref().unwrap_or(&hook.severity);
                let message = if a.message.is_empty() { format!("Reported by {}.", hook.name) } else { a.message.clone() };
                let id = incidents::declare_external(pool, &a.title, sev, hook.public, apps, &message).await?;
                sqlx::query("REPLACE INTO inbound_incidents (hook_id, fingerprint, incident_id) VALUES (?, ?, ?)")
                    .bind(hook.id)
                    .bind(&a.fingerprint)
                    .bind(id)
                    .execute(pool)
                    .await?;
                declared += 1;
            }
            (false, Some(id)) => {
                if incidents::resolve_external(pool, id, &format!("Resolved by {}.", hook.name)).await? {
                    resolved += 1;
                }
            }
        }
    }
    Ok((declared, resolved, ignored))
}

// ---------- Gestion ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct HookView {
    pub id: u64,
    pub name: String,
    pub kind: String,
    pub severity: String,
    pub public: bool,
    pub received: u32,
    pub last_received_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    #[serde(skip)]
    pub token: String,
    #[sqlx(skip)]
    pub url: String,
}

fn hook_url(token: &str) -> String {
    let path = format!("/hooks/{token}");
    crate::channels::public_link(&path).unwrap_or(path)
}

async fn list(pool: &MySqlPool) -> ApiResult<Vec<HookView>> {
    let mut rows: Vec<HookView> = sqlx::query_as(
        "SELECT id, name, CAST(kind AS CHAR) AS kind, CAST(severity AS CHAR) AS severity, public, received, last_received_at, created_at, token
         FROM inbound_hooks ORDER BY name",
    )
    .fetch_all(pool)
    .await?;
    for r in &mut rows {
        r.url = hook_url(&crypto::decrypt(&r.token).unwrap_or_default());
    }
    Ok(rows)
}

#[derive(Deserialize)]
pub struct Input {
    pub name: String,
    pub kind: String,
    #[serde(default = "medium")]
    pub severity: String,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub app_ids: Vec<u64>,
}

fn medium() -> String {
    "medium".into()
}

pub async fn create(pool: &MySqlPool, i: &Input) -> ApiResult<(u64, String)> {
    let name = crate::apps::valid_name(&i.name)?;
    if !KINDS.iter().any(|(k, _)| *k == i.kind) {
        return Err(ApiError::BadRequest("kind must be alertmanager, grafana or generic".into()));
    }
    if !incidents::SEVERITIES.contains(&i.severity.as_str()) {
        return Err(ApiError::BadRequest("severity must be low, medium, high or critical".into()));
    }
    let token = random_hex(24);
    let mut tx = pool.begin().await?;
    let id = sqlx::query("INSERT INTO inbound_hooks (name, kind, token, token_hash, severity, public) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&name)
        .bind(&i.kind)
        .bind(crypto::encrypt(&token))
        .bind(token_hash(&token))
        .bind(&i.severity)
        .bind(i.public)
        .execute(&mut *tx)
        .await
        .map_err(|e| match ApiError::from(e) {
            ApiError::Conflict(_) => ApiError::Conflict("an integration with this name already exists".into()),
            other => other,
        })?
        .last_insert_id();
    for a in &i.app_ids {
        sqlx::query("INSERT IGNORE INTO inbound_hook_apps (hook_id, app_id) SELECT ?, id FROM apps WHERE id = ?").bind(id).bind(a).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok((id, hook_url(&token)))
}

async fn remove(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let r = sqlx::query("DELETE FROM inbound_hooks WHERE id = ?").bind(id).execute(pool).await?;
    if r.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub async fn api_list(_: Editor, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    let rows = list(&pool).await?;
    Ok(HttpResponse::Ok().json(rows.iter().map(|r| { let mut v = serde_json::to_value(r).unwrap_or_default(); v["url"] = json!(r.url); v }).collect::<Vec<_>>()))
}

pub async fn api_create(_: Editor, pool: Data<MySqlPool>, body: web::Json<Input>) -> ApiResult<HttpResponse> {
    let (id, url) = create(&pool, &body).await?;
    Ok(HttpResponse::Created().json(json!({ "id": id, "url": url })))
}

pub async fn api_delete(_: Editor, pool: Data<MySqlPool>, id: web::Path<u64>) -> ApiResult<HttpResponse> {
    remove(&pool, id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}

#[derive(Template)]
#[template(path = "admin_integrations.html")]
struct IntegrationsPage {
    shell: Shell,
    hooks: Vec<HookView>,
    apps: Vec<(u64, String)>,
    kinds: &'static [(&'static str, &'static str)],
    error: Option<String>,
    created: Option<String>,
}

async fn page(pool: &MySqlPool, user: &crate::auth::AuthUser, error: Option<String>, created: Option<String>) -> PageResult {
    let apps: Vec<(u64, String)> = sqlx::query_as("SELECT id, name FROM apps ORDER BY name").fetch_all(pool).await?;
    render(IntegrationsPage { shell: shell(pool, user, "integrations").await?, hooks: list(pool).await?, apps, kinds: KINDS, error, created })
}

pub async fn admin_page(PageEditor(user): PageEditor, pool: Data<MySqlPool>) -> PageResult {
    page(&pool, &user, None, None).await
}

pub async fn admin_create(req: HttpRequest, PageEditor(user): PageEditor, pool: Data<MySqlPool>, body: Bytes) -> PageResult {
    same_origin(&req)?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(&body).map_err(|_| PageError(ApiError::BadRequest("invalid form".into())))?;
    let get = |k: &str| pairs.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let input = Input {
        name: get("name"),
        kind: get("kind"),
        severity: get("severity"),
        public: pairs.iter().any(|(k, _)| k == "public"),
        app_ids: pairs.iter().filter(|(k, _)| k == "apps").filter_map(|(_, v)| v.parse().ok()).collect(),
    };
    match create(&pool, &input).await {
        Ok((_, url)) => page(&pool, &user, None, Some(url)).await,
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => page(&pool, &user, Some(m), None).await,
        Err(e) => Err(e.into()),
    }
}

pub async fn admin_delete(req: HttpRequest, _: PageEditor, pool: Data<MySqlPool>, id: web::Path<u64>) -> PageResult {
    same_origin(&req)?;
    remove(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/integrations"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alertmanager_payload() {
        let v = json!({ "status": "firing", "alerts": [
            { "status": "firing", "fingerprint": "abc", "labels": { "alertname": "HighErrorRate", "severity": "critical" }, "annotations": { "summary": "5xx above 5%", "description": "api 5xx rate is 7%" } },
            { "status": "resolved", "labels": { "alertname": "DiskFull", "instance": "db1" }, "annotations": {} }
        ]});
        let a = parse("alertmanager", &v);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0], Alert { fingerprint: "abc".into(), firing: true, title: "HighErrorRate: 5xx above 5%".into(), message: "api 5xx rate is 7%".into(), severity: Some("critical".into()) });
        assert!(!a[1].firing);
        assert_eq!(a[1].fingerprint, "alertname=\"DiskFull\",instance=\"db1\"", "labels identify an alert without fingerprint");
        assert_eq!(a[1].severity, None, "falls back to the integration's severity");
    }

    #[test]
    fn generic_payload() {
        let a = parse("generic", &json!({ "title": "Backup failed", "severity": "warning" }));
        assert_eq!((a[0].fingerprint.as_str(), a[0].firing, a[0].severity.as_deref()), ("Backup failed", true, Some("medium")));
        let b = parse("generic", &json!([{ "title": "x", "status": "resolved", "fingerprint": "k" }]));
        assert!(!b[0].firing && b[0].fingerprint == "k");
    }
}
