//! Synchro des apps déclarées par les agents (labels Docker, annotations Kubernetes).
//!
//! Ajout et mise à jour seulement : une app qui n'est plus déclarée est gardée (et continue
//! d'être vérifiée), c'est justement ce qui révèle une ressource supprimée par erreur.
use actix_web::{HttpResponse, web, web::Data};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::MySqlPool;

use crate::apps::{self, App, AppFields};
use crate::auth::Editor;
use crate::error::{ApiError, ApiResult};
use crate::monitors::Config;

const MAX_MONITORS: usize = 1000;

type SeenRow = (u64, String, Option<String>, Option<chrono::DateTime<chrono::Utc>>);

#[derive(Deserialize)]
pub struct SyncBody {
    source: String,
    #[serde(default)]
    monitors: Vec<Desired>,
}

/// Monitor tel que déclaré. Un champ absent garde la valeur actuelle (ou le défaut à la création).
#[derive(Deserialize)]
pub struct Desired {
    external_id: String,
    name: String,
    group: Option<String>,
    #[serde(default = "http")]
    check_type: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    config: Config,
    public: Option<bool>,
    public_name: Option<String>,
    description: Option<String>,
    expected_status: Option<u16>,
    interval_seconds: Option<u32>,
    timeout_seconds: Option<u32>,
    retries: Option<u8>,
    degraded_ms: Option<u32>,
    alert_after: Option<u8>,
    auto_incident: Option<String>,
}

fn http() -> String {
    "http".into()
}

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::BadRequest(m.into())
}

pub fn valid_source(s: &str) -> ApiResult<()> {
    if (1..=128).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '-' | '/')) {
        Ok(())
    } else {
        Err(bad("source must be 1 to 128 characters: letters, digits, : . _ - /"))
    }
}

enum Change {
    Created(u64),
    Updated(u64),
    Unchanged(u64),
}

async fn group_id(pool: &MySqlPool, name: Option<&str>) -> ApiResult<Option<u64>> {
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
        return Ok(None);
    };
    let found: Option<u64> = sqlx::query_scalar("SELECT id FROM app_groups WHERE name = ?")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    match found {
        Some(id) => Ok(Some(id)),
        None => apps::insert_group(pool, name).await.map(Some),
    }
}

/// Ce qui compte pour décider d'une mise à jour (la config est comparée en JSON).
fn same(a: &App, f: &AppFields) -> bool {
    a.name == f.name
        && a.group_id == f.group_id
        && a.public_name == f.public_name
        && a.description == f.description
        && a.public == f.public
        && a.check_type == f.check_type
        && a.url == f.url
        && serde_json::to_value(a.config()).ok() == serde_json::to_value(&f.config).ok()
        && a.expected_status == f.expected_status
        && a.interval_seconds == f.interval_seconds
        && a.timeout_seconds == f.timeout_seconds
        && a.retries == f.retries
        && a.degraded_ms == f.degraded_ms
        && a.alert_after == f.alert_after
        && a.auto_incident == f.auto_incident
}

async fn sync_one(pool: &MySqlPool, source: &str, d: Desired) -> ApiResult<Change> {
    if !(1..=255).contains(&d.external_id.len()) {
        return Err(bad("external_id must be 1 to 255 characters"));
    }
    let cur = apps::fetch_external(pool, source, &d.external_id).await?;
    let existing = cur.as_ref().map(App::config);
    let keep = |f: fn(&App) -> u32, default: u32| cur.as_ref().map_or(default, f);
    let fields = AppFields {
        group_id: match &d.group {
            Some(g) => group_id(pool, Some(g)).await?,
            None => cur.as_ref().and_then(|a| a.group_id),
        },
        name: d.name,
        public_name: d.public_name.or_else(|| cur.as_ref().and_then(|a| a.public_name.clone())),
        description: d.description.or_else(|| cur.as_ref().and_then(|a| a.description.clone())),
        public: d.public.unwrap_or_else(|| cur.as_ref().is_none_or(|a| a.public)),
        // Mise en pause faite dans l'admin : respectée.
        enabled: cur.as_ref().is_none_or(|a| a.enabled),
        check_type: d.check_type,
        url: d.target,
        config: d.config,
        expected_status: d.expected_status.unwrap_or_else(|| cur.as_ref().map_or(200, |a| a.expected_status)),
        interval_seconds: d.interval_seconds.unwrap_or_else(|| keep(|a| a.interval_seconds, 60)),
        timeout_seconds: d.timeout_seconds.unwrap_or_else(|| keep(|a| a.timeout_seconds, 10)),
        retries: d.retries.unwrap_or_else(|| cur.as_ref().map_or(0, |a| a.retries)),
        degraded_ms: d.degraded_ms.unwrap_or_else(|| keep(|a| a.degraded_ms, 0)),
        alert_after: d.alert_after.unwrap_or_else(|| cur.as_ref().map_or(2, |a| a.alert_after)),
        auto_incident: d.auto_incident.unwrap_or_else(|| cur.as_ref().map_or_else(|| "off".into(), |a| a.auto_incident.clone())),
    }
    .validate(existing.as_ref())?;

    let change = match &cur {
        Some(a) if same(a, &fields) => Change::Unchanged(a.id),
        Some(a) => {
            apps::save_app(pool, a.id, &fields).await?;
            Change::Updated(a.id)
        }
        None => {
            let id = apps::insert_app(pool, &fields).await?;
            sqlx::query("UPDATE apps SET source = ?, external_id = ? WHERE id = ?")
                .bind(source)
                .bind(&d.external_id)
                .bind(id)
                .execute(pool)
                .await?;
            Change::Created(id)
        }
    };
    let id = match change {
        Change::Created(id) | Change::Updated(id) | Change::Unchanged(id) => id,
    };
    sqlx::query("UPDATE apps SET last_seen_at = NOW(3) WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(change)
}

/// POST /api/sync : l'agent envoie tout ce qu'il voit pour sa source.
pub async fn api_sync(_: Editor, pool: Data<MySqlPool>, body: web::Json<SyncBody>) -> ApiResult<HttpResponse> {
    let b = body.into_inner();
    valid_source(&b.source)?;
    if b.monitors.len() > MAX_MONITORS {
        return Err(bad(format!("at most {MAX_MONITORS} monitors per sync")));
    }
    let declared: Vec<String> = b.monitors.iter().map(|m| m.external_id.clone()).collect();
    let (mut created, mut updated, mut unchanged, mut errors) = (vec![], vec![], vec![], vec![]);
    // external_id -> id de l'app, pour que l'agent puisse l'écrire dans le statut de la ressource.
    let mut ids = serde_json::Map::new();
    for d in b.monitors {
        let ext = d.external_id.clone();
        match sync_one(&pool, &b.source, d).await {
            Ok(Change::Created(id)) => {
                ids.insert(ext.clone(), json!(id));
                created.push(json!({ "id": id, "external_id": ext }));
            }
            Ok(Change::Updated(id)) => {
                ids.insert(ext.clone(), json!(id));
                updated.push(json!({ "id": id, "external_id": ext }));
            }
            Ok(Change::Unchanged(id)) => {
                ids.insert(ext.clone(), json!(id));
                unchanged.push(id);
            }
            Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => errors.push(json!({ "external_id": ext, "error": m })),
            Err(e) => return Err(e),
        }
    }
    // Plus déclarées : gardées telles quelles, signalées pour que l'agent le journalise.
    let rows: Vec<SeenRow> =
        sqlx::query_as("SELECT id, name, external_id, last_seen_at FROM apps WHERE source = ? ORDER BY id")
            .bind(&b.source)
            .fetch_all(pool.get_ref())
            .await?;
    let missing: Vec<Value> = rows
        .into_iter()
        .filter(|(_, _, ext, _)| ext.as_ref().is_some_and(|e| !declared.contains(e)))
        .map(|(id, name, ext, seen)| json!({ "id": id, "name": name, "external_id": ext, "last_seen_at": seen }))
        .collect();
    Ok(HttpResponse::Ok().json(json!({
        "source": b.source,
        "created": created,
        "updated": updated,
        "unchanged": unchanged.len(),
        "errors": errors,
        "missing": missing,
        "ids": ids,
    })))
}

#[cfg(test)]
mod tests {
    #[test]
    fn sources() {
        assert!(super::valid_source("docker:host-1").is_ok());
        assert!(super::valid_source("k8s:prod/eu").is_ok());
        assert!(super::valid_source("").is_err());
        assert!(super::valid_source("bad source").is_err());
    }
}
