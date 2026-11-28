//! Sondes distantes : `nines-server probe` tourne dans une autre région ou un autre réseau,
//! récupère ses checks à faire, les exécute et renvoie les résultats. Le serveur agrège par quorum.
use std::env;
use std::time::Duration;

use actix_web::{HttpRequest, HttpResponse, http::header, web::{self, Bytes, Data}};
use askama::Template;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::MySqlPool;
use tracing::{error, info, warn};

use crate::auth::{Admin, random_hex, token_hash};
use crate::error::{ApiError, ApiResult};
use crate::monitors::{self, Clients, Outcome, Status, Target};
use crate::pages::{PageAdmin, PageError, PageResult, Shell, redirect, render, same_origin, shell};

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::BadRequest(m.into())
}

pub fn valid_name(n: &str) -> ApiResult<String> {
    let n = n.trim().to_lowercase();
    if (1..=64).contains(&n.len()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        Ok(n)
    } else {
        Err(bad("a probe name is 1 to 64 characters: letters, digits, - and _ (e.g. eu-west)"))
    }
}

// ---------- Authentification des sondes ----------

/// Sonde derrière le token `nprobe_…` ; met à jour sa dernière visite et sa version.
async fn probe_of(req: &HttpRequest, pool: &MySqlPool) -> ApiResult<u64> {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|t| t.starts_with("nprobe_"))
        .ok_or(ApiError::Unauthorized)?;
    let id: Option<u64> = sqlx::query_scalar("SELECT id FROM probes WHERE token_hash = ?").bind(token_hash(token)).fetch_optional(pool).await?;
    let id = id.ok_or(ApiError::Unauthorized)?;
    let version = req.headers().get("x-nines-version").and_then(|v| v.to_str().ok()).map(|v| v.chars().take(32).collect::<String>());
    sqlx::query("UPDATE probes SET last_seen_at = NOW(3), version = COALESCE(?, version) WHERE id = ?").bind(version).bind(id).execute(pool).await?;
    Ok(id)
}

// ---------- API des sondes ----------

#[derive(Serialize, Deserialize, sqlx::FromRow)]
pub struct Job {
    pub app_id: u64,
    pub check_type: String,
    pub url: String,
    #[serde(skip_serializing, default)]
    #[sqlx(rename = "config")]
    pub config_blob: Option<String>,
    #[sqlx(skip)]
    #[serde(default)]
    pub config: monitors::Config,
    pub expected_status: u16,
    pub timeout_seconds: u32,
    pub retries: u8,
    pub degraded_ms: u32,
    pub dns_last: Option<String>,
}

/// GET /api/probe/jobs : checks à faire maintenant par cette sonde (réservés, pas de doublon).
pub async fn jobs(req: HttpRequest, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    let probe = probe_of(&req, &pool).await?;
    let mut due: Vec<Job> = sqlx::query_as(
        "SELECT a.id AS app_id, CAST(a.check_type AS CHAR) AS check_type, a.url, a.config, a.expected_status, a.timeout_seconds,
                a.retries, a.degraded_ms, a.dns_last
         FROM app_probes ap JOIN apps a ON a.id = ap.app_id
         WHERE ap.probe_id = ? AND ap.next_check_at <= NOW(3) AND a.enabled AND a.check_type <> 'heartbeat' LIMIT 50",
    )
    .bind(probe)
    .fetch_all(pool.get_ref())
    .await?;
    let mut out = Vec::new();
    for mut j in due.drain(..) {
        let claimed = sqlx::query(
            "UPDATE app_probes ap JOIN apps a ON a.id = ap.app_id SET ap.next_check_at = NOW(3) + INTERVAL a.interval_seconds SECOND
             WHERE ap.app_id = ? AND ap.probe_id = ? AND ap.next_check_at <= NOW(3)",
        )
        .bind(j.app_id)
        .bind(probe)
        .execute(pool.get_ref())
        .await?;
        if claimed.rows_affected() == 1 {
            // La config (secrets compris) part en clair vers la sonde : elle est de confiance (token, TLS).
            j.config = monitors::decrypt(j.config_blob.as_deref());
            out.push(j);
        }
    }
    Ok(HttpResponse::Ok().json(out))
}

/// POST /api/probe/results : `[{ app_id, status, http_status, latency_ms, error, … }]`.
pub async fn results(req: HttpRequest, pool: Data<MySqlPool>, body: Bytes) -> ApiResult<HttpResponse> {
    let probe = probe_of(&req, &pool).await?;
    let items: Vec<Value> = serde_json::from_slice(&body).map_err(|_| bad("expected a JSON array of results"))?;
    let mut recorded = 0;
    for v in items.iter().take(200) {
        let Some(app_id) = v.get("app_id").and_then(Value::as_u64) else { continue };
        let assigned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM app_probes WHERE app_id = ? AND probe_id = ?)")
            .bind(app_id)
            .bind(probe)
            .fetch_one(pool.get_ref())
            .await?;
        let Some(out) = Outcome::from_report(v).filter(|_| assigned) else { continue };
        crate::checker::record(&pool, app_id, probe, &out).await?;
        recorded += 1;
    }
    Ok(HttpResponse::Ok().json(json!({ "recorded": recorded })))
}

// ---------- Emplacements d'une app ----------

/// Contrôle sans écriture, avant d'enregistrer l'app (sinon une app sauvée aurait des emplacements refusés).
pub async fn check_locations(pool: &MySqlPool, local: bool, probe_ids: &[u64], quorum: u8) -> ApiResult<()> {
    if quorum > 10 {
        return Err(bad("quorum must be 0 (majority) to 10"));
    }
    if local {
        return Ok(());
    }
    let known: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM probes WHERE FIND_IN_SET(id, ?)")
        .bind(probe_ids.iter().map(u64::to_string).collect::<Vec<_>>().join(","))
        .fetch_one(pool)
        .await?;
    if known == 0 {
        return Err(bad("check the app from the server or from at least one probe"));
    }
    Ok(())
}

/// Où l'app est vérifiée. Au moins un emplacement ; les sondes inconnues sont ignorées.
pub async fn set_locations(pool: &MySqlPool, app_id: u64, local: bool, probe_ids: &[u64], quorum: u8) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM app_probes WHERE app_id = ? AND probe_id NOT IN (SELECT id FROM probes WHERE FIND_IN_SET(id, ?))")
        .bind(app_id)
        .bind(probe_ids.iter().map(u64::to_string).collect::<Vec<_>>().join(","))
        .execute(&mut *tx)
        .await?;
    for p in probe_ids {
        sqlx::query("INSERT IGNORE INTO app_probes (app_id, probe_id) SELECT ?, id FROM probes WHERE id = ?")
            .bind(app_id)
            .bind(p)
            .execute(&mut *tx)
            .await?;
    }
    let probes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_probes WHERE app_id = ?").bind(app_id).fetch_one(&mut *tx).await?;
    if !local && probes == 0 {
        return Err(bad("check the app from the server or from at least one probe"));
    }
    if quorum > 10 {
        return Err(bad("quorum must be 0 (majority) to 10"));
    }
    sqlx::query("UPDATE apps SET local_check = ?, quorum = ? WHERE id = ?").bind(local).bind(quorum).bind(app_id).execute(&mut *tx).await?;
    // Emplacements retirés : leurs derniers résultats ne votent plus.
    sqlx::query("DELETE FROM location_results WHERE app_id = ? AND ((probe_id = 0 AND NOT ?) OR (probe_id <> 0 AND probe_id NOT IN (SELECT probe_id FROM app_probes WHERE app_id = ?)))")
        .bind(app_id)
        .bind(local)
        .bind(app_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn probe_ids(pool: &MySqlPool, app_id: u64) -> Result<Vec<u64>, sqlx::Error> {
    sqlx::query_scalar("SELECT probe_id FROM app_probes WHERE app_id = ? ORDER BY probe_id").bind(app_id).fetch_all(pool).await
}

/// Dernier résultat de chaque emplacement, pour la page de l'app.
#[derive(sqlx::FromRow)]
pub struct LocationRow {
    pub name: String,
    pub status: String,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u32>,
    pub error: Option<String>,
    pub checked_at: DateTime<Utc>,
}

pub async fn locations(pool: &MySqlPool, app_id: u64) -> Result<Vec<LocationRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT COALESCE(p.name, 'server') AS name, CAST(lr.status AS CHAR) AS status, lr.http_status, lr.latency_ms, lr.error, lr.checked_at
         FROM location_results lr LEFT JOIN probes p ON p.id = lr.probe_id WHERE lr.app_id = ? ORDER BY lr.probe_id",
    )
    .bind(app_id)
    .fetch_all(pool)
    .await
}

pub async fn all(pool: &MySqlPool) -> Result<Vec<(u64, String)>, sqlx::Error> {
    sqlx::query_as("SELECT id, name FROM probes ORDER BY name").fetch_all(pool).await
}

// ---------- Gestion ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct ProbeView {
    pub id: u64,
    pub name: String,
    pub version: Option<String>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub apps: i64,
    #[sqlx(skip)]
    pub online: bool,
}

async fn list(pool: &MySqlPool) -> ApiResult<Vec<ProbeView>> {
    let mut rows: Vec<ProbeView> = sqlx::query_as(
        "SELECT p.id, p.name, p.version, p.last_seen_at, p.created_at, (SELECT COUNT(*) FROM app_probes ap WHERE ap.probe_id = p.id) AS apps
         FROM probes p ORDER BY p.name",
    )
    .fetch_all(pool)
    .await?;
    for r in &mut rows {
        // Une sonde interroge toutes les quelques secondes : muette depuis 1 min = hors ligne.
        r.online = r.last_seen_at.is_some_and(|t| Utc::now() - t < chrono::Duration::seconds(60));
    }
    Ok(rows)
}

pub async fn create(pool: &MySqlPool, name: &str) -> ApiResult<(u64, String)> {
    let name = valid_name(name)?;
    if name == "server" {
        return Err(bad("the name server is reserved for the nines server itself"));
    }
    let token = format!("nprobe_{}", random_hex(24));
    let id = sqlx::query("INSERT INTO probes (name, token_hash) VALUES (?, ?)")
        .bind(&name)
        .bind(token_hash(&token))
        .execute(pool)
        .await
        .map_err(|e| match ApiError::from(e) {
            ApiError::Conflict(_) => ApiError::Conflict("a probe with this name already exists".into()),
            other => other,
        })?
        .last_insert_id();
    Ok((id, token))
}

async fn remove(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    // Une app vérifiée seulement par cette sonde repasse sur le serveur plutôt que de ne plus l'être.
    sqlx::query("UPDATE apps SET local_check = TRUE WHERE id IN (SELECT app_id FROM app_probes WHERE probe_id = ?) AND NOT local_check
                 AND (SELECT COUNT(*) FROM app_probes x WHERE x.app_id = apps.id) = 1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM location_results WHERE probe_id = ?").bind(id).execute(&mut *tx).await?;
    let r = sqlx::query("DELETE FROM probes WHERE id = ?").bind(id).execute(&mut *tx).await?;
    if r.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct NewProbe {
    name: String,
}

pub async fn api_list(_: Admin, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(list(&pool).await?))
}

pub async fn api_create(_: Admin, pool: Data<MySqlPool>, body: web::Json<NewProbe>) -> ApiResult<HttpResponse> {
    let (id, token) = create(&pool, &body.name).await?;
    Ok(HttpResponse::Created().json(json!({ "id": id, "token": token })))
}

pub async fn api_delete(_: Admin, pool: Data<MySqlPool>, id: web::Path<u64>) -> ApiResult<HttpResponse> {
    remove(&pool, id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}

#[derive(Template)]
#[template(path = "admin_probes.html")]
struct ProbesPage {
    shell: Shell,
    probes: Vec<ProbeView>,
    created: Option<(String, String)>,
    error: Option<String>,
    server_url: String,
}

async fn page(pool: &MySqlPool, user: &crate::auth::AuthUser, created: Option<(String, String)>, error: Option<String>) -> PageResult {
    render(ProbesPage {
        shell: shell(pool, user, "probes").await?,
        probes: list(pool).await?,
        created,
        error,
        server_url: crate::channels::public_link("").unwrap_or_else(|| "https://status.example.com".into()),
    })
}

pub async fn admin_page(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
    page(&pool, &user, None, None).await
}

pub async fn admin_create(req: HttpRequest, PageAdmin(user): PageAdmin, pool: Data<MySqlPool>, form: web::Form<NewProbe>) -> PageResult {
    same_origin(&req)?;
    match create(&pool, &form.name).await {
        Ok((_, token)) => page(&pool, &user, Some((valid_name(&form.name).unwrap_or_default(), token)), None).await,
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => page(&pool, &user, None, Some(m)).await,
        Err(e) => Err(PageError(e)),
    }
}

pub async fn admin_delete(req: HttpRequest, _: PageAdmin, pool: Data<MySqlPool>, id: web::Path<u64>) -> PageResult {
    same_origin(&req)?;
    remove(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/probes"))
}

// ---------- Mode sonde ----------

async fn run_job(job: &Job, clients: &Clients) -> Outcome {
    let target = Target {
        kind: &job.check_type,
        target: &job.url,
        config: &job.config,
        expected_status: job.expected_status,
        timeout: Duration::from_secs(job.timeout_seconds.into()),
        degraded_ms: job.degraded_ms,
        dns_last: job.dns_last.as_deref(),
    };
    let mut out = monitors::run(&target, clients).await;
    for _ in 0..job.retries {
        if out.status != Status::Down {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        out = monitors::run(&target, clients).await;
    }
    out
}

/// `nines-server probe` : NINES_URL et NINES_PROBE_TOKEN ; aucune base, aucune SECRET_KEY.
pub async fn run_probe() -> std::io::Result<()> {
    let url = env::var("NINES_URL").map_err(|_| std::io::Error::other("set NINES_URL to the nines server URL"))?;
    let token = env::var("NINES_PROBE_TOKEN").map_err(|_| std::io::Error::other("set NINES_PROBE_TOKEN (create the probe in Admin → Probes)"))?;
    let url = url.trim_end_matches('/').to_owned();
    let http = reqwest::Client::builder()
        .user_agent(concat!("nines-probe/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(std::io::Error::other)?;
    let clients = std::sync::Arc::new(Clients::new());
    info!("probe polling {url}");
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        let res = http.get(format!("{url}/api/probe/jobs")).bearer_auth(&token).header("x-nines-version", env!("CARGO_PKG_VERSION")).send().await;
        let jobs: Vec<Job> = match res {
            Ok(r) if r.status().is_success() => r.json().await.unwrap_or_default(),
            Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                error!("the server refused the probe token");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
            Ok(r) => {
                warn!("jobs request returned {}", r.status());
                continue;
            }
            Err(e) => {
                warn!("cannot reach {url}: {e}");
                continue;
            }
        };
        if jobs.is_empty() {
            continue;
        }
        // Checks en parallèle, résultats envoyés ensemble.
        let handles: Vec<_> = jobs
            .into_iter()
            .map(|j| {
                let clients = clients.clone();
                actix_web::rt::spawn(async move {
                    let out = run_job(&j, &clients).await;
                    let mut v = out.to_json();
                    v["app_id"] = json!(j.app_id);
                    v
                })
            })
            .collect();
        let mut results = Vec::new();
        for h in handles {
            if let Ok(v) = h.await {
                results.push(v);
            }
        }
        if let Err(e) = http.post(format!("{url}/api/probe/results")).bearer_auth(&token).json(&results).send().await {
            warn!("cannot send {} results: {e}", results.len());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        assert_eq!(super::valid_name(" EU-West ").unwrap(), "eu-west");
        assert!(super::valid_name("eu west").is_err());
        assert!(super::valid_name("").is_err());
    }
}
