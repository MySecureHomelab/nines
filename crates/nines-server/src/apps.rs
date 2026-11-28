use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::MySqlPool;

use crate::auth::{Editor, Viewer, level, token_hash};
use crate::monitors::{self, Config};
use crate::error::{ApiError, ApiResult};

// ---------- Groupes ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct Group {
    id: u64,
    name: String,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize)]
pub struct GroupBody {
    name: String,
}

pub fn valid_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if (1..=128).contains(&name.chars().count()) {
        Ok(name.to_owned())
    } else {
        Err(ApiError::BadRequest(
            "name must be 1 to 128 characters".into(),
        ))
    }
}

async fn fetch_group(pool: &MySqlPool, id: u64) -> ApiResult<Group> {
    Ok(
        sqlx::query_as("SELECT id, name, created_at FROM app_groups WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

pub async fn list_groups(_: Viewer, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    let groups: Vec<Group> =
        sqlx::query_as("SELECT id, name, created_at FROM app_groups ORDER BY name")
            .fetch_all(pool.get_ref())
            .await?;
    Ok(HttpResponse::Ok().json(groups))
}

pub async fn create_group(
    _: Editor,
    pool: Data<MySqlPool>,
    body: web::Json<GroupBody>,
) -> ApiResult<HttpResponse> {
    let id = insert_group(pool.get_ref(), &body.name).await?;
    Ok(HttpResponse::Created().json(fetch_group(pool.get_ref(), id).await?))
}

pub async fn insert_group(pool: &MySqlPool, name: &str) -> ApiResult<u64> {
    let res = sqlx::query("INSERT INTO app_groups (name) VALUES (?)")
        .bind(valid_name(name)?)
        .execute(pool)
        .await?;
    Ok(res.last_insert_id())
}

pub async fn rename_group(pool: &MySqlPool, id: u64, name: &str) -> ApiResult<()> {
    let name = valid_name(name)?;
    fetch_group(pool, id).await?;
    sqlx::query("UPDATE app_groups SET name = ? WHERE id = ?")
        .bind(name)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Supprime le groupe ; ses apps restent, sans groupe.
pub async fn remove_group(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let res = sqlx::query("DELETE FROM app_groups WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub async fn update_group(
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<GroupBody>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    rename_group(pool.get_ref(), id, &body.name).await?;
    Ok(HttpResponse::Ok().json(fetch_group(pool.get_ref(), id).await?))
}

pub async fn delete_group(
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    remove_group(pool.get_ref(), id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}

// ---------- Apps ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct App {
    pub id: u64,
    pub group_id: Option<u64>,
    /// Agent qui déclare l'app (`docker:host-1`, `k8s:prod`), None si créée à la main.
    pub source: Option<String>,
    pub external_id: Option<String>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub name: String,
    pub public_name: Option<String>,
    pub description: Option<String>,
    pub public: bool,
    pub enabled: bool,
    pub check_type: String,
    pub url: String,
    pub expected_status: u16,
    pub interval_seconds: u32,
    pub timeout_seconds: u32,
    pub alert_after: u8,
    pub auto_incident: String,
    #[serde(skip)]
    pub config_blob: Option<String>,
    pub retries: u8,
    pub degraded_ms: u32,
    /// Vérifiée depuis le serveur (en plus des sondes éventuelles) ; quorum 0 = majorité.
    pub local_check: bool,
    pub quorum: u8,
    pub last_push_at: Option<DateTime<Utc>>,
    pub cert_expires_at: Option<DateTime<Utc>>,
    pub dns_last: Option<String>,
    pub status: String,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// sqlx n'accepte que des requêtes littérales : on concatène à la compilation.
macro_rules! app_select {
    ($tail:literal) => {
        concat!(
            "SELECT id, group_id, source, external_id, last_seen_at, name, public_name, description, public, enabled, CAST(check_type AS CHAR) AS check_type, url,
             expected_status, interval_seconds, timeout_seconds, alert_after,
             CAST(auto_incident AS CHAR) AS auto_incident, config AS config_blob, retries, degraded_ms, local_check, quorum,
             last_push_at, cert_expires_at, dns_last, CAST(status AS CHAR) AS status,
             last_checked_at, created_at, updated_at FROM apps ",
            $tail
        )
    };
}

impl App {
    /// Libellé du type de check ("HTTP(S)", "Ping (ICMP)"…).
    pub fn kind_label(&self) -> &'static str {
        monitors::kind(&self.check_type).map_or("HTTP(S)", |k| k.label)
    }

    pub fn config(&self) -> Config {
        monitors::decrypt(self.config_blob.as_deref())
    }
}

/// Vue API : l'app et sa config (secret d'auth masqué, token de push réservé aux éditeurs).
fn api_json(app: &App, role: &str) -> serde_json::Value {
    let mut v = serde_json::to_value(app).unwrap_or_default();
    v["config"] = serde_json::to_value(app.config().redacted(level(role) < 2)).unwrap_or_default();
    v
}

/// Champs éditables d'une app, validés avant chaque écriture.
pub struct AppFields {
    pub group_id: Option<u64>,
    pub name: String,
    pub public_name: Option<String>,
    pub description: Option<String>,
    pub public: bool,
    pub enabled: bool,
    pub check_type: String,
    pub url: String,
    pub config: Config,
    pub expected_status: u16,
    pub interval_seconds: u32,
    pub timeout_seconds: u32,
    pub retries: u8,
    pub degraded_ms: u32,
    pub alert_after: u8,
    pub auto_incident: String,
}

impl AppFields {
    /// `existing` : config actuelle, pour garder les secrets masqués et le token de push.
    pub fn validate(mut self, existing: Option<&Config>) -> ApiResult<Self> {
        self.name = valid_name(&self.name)?;
        self.public_name = self
            .public_name
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty());
        if self
            .public_name
            .as_ref()
            .is_some_and(|n| n.chars().count() > 128)
        {
            return Err(ApiError::BadRequest(
                "public name must be at most 128 characters".into(),
            ));
        }
        self.description = self
            .description
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        if self
            .description
            .as_ref()
            .is_some_and(|d| d.chars().count() > 255)
        {
            return Err(ApiError::BadRequest(
                "description must be at most 255 characters".into(),
            ));
        }
        let (target, config) = monitors::validate(
            &self.check_type,
            &self.url,
            std::mem::take(&mut self.config),
            existing,
        )?;
        (self.url, self.config) = (target, config);
        if self.retries > 5 {
            return Err(ApiError::BadRequest("retries must be 0 to 5".into()));
        }
        if self.degraded_ms > 60_000 {
            return Err(ApiError::BadRequest(
                "degraded threshold must be at most 60000 ms".into(),
            ));
        }
        if !(100..=599).contains(&self.expected_status) {
            return Err(ApiError::BadRequest(
                "expected_status must be 100 to 599".into(),
            ));
        }
        if !(10..=86_400).contains(&self.interval_seconds) {
            return Err(ApiError::BadRequest(
                "interval_seconds must be 10 to 86400".into(),
            ));
        }
        if !(1..=60).contains(&self.timeout_seconds)
            || (self.check_type != "heartbeat" && self.timeout_seconds >= self.interval_seconds)
        {
            return Err(ApiError::BadRequest(
                "timeout_seconds must be 1 to 60 and below interval_seconds".into(),
            ));
        }
        if self.auto_incident != "off"
            && !crate::incidents::SEVERITIES.contains(&self.auto_incident.as_str())
        {
            return Err(ApiError::BadRequest(
                "auto_incident must be off, low, medium, high or critical".into(),
            ));
        }
        if !(1..=20).contains(&self.alert_after) {
            return Err(ApiError::BadRequest("alert_after must be 1 to 20".into()));
        }
        Ok(self)
    }

    fn push_hash(&self) -> Option<String> {
        (self.check_type == "heartbeat")
            .then(|| self.config.push_token.as_deref().map(token_hash))
            .flatten()
    }
}

#[derive(Deserialize)]
pub struct CreateApp {
    name: String,
    public_name: Option<String>,
    description: Option<String>,
    public: Option<bool>,
    check_type: Option<String>,
    #[serde(default)]
    url: String,
    config: Option<Config>,
    retries: Option<u8>,
    degraded_ms: Option<u32>,
    local_check: Option<bool>,
    probe_ids: Option<Vec<u64>>,
    quorum: Option<u8>,
    group_id: Option<u64>,
    enabled: Option<bool>,
    expected_status: Option<u16>,
    interval_seconds: Option<u32>,
    timeout_seconds: Option<u32>,
    alert_after: Option<u8>,
    auto_incident: Option<String>,
}

/// Distingue `"group_id": null` (retirer du groupe) d'un champ absent (ne rien changer).
fn present_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(d).map(Some)
}

fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<u64>>, D::Error> {
    Option::deserialize(d).map(Some)
}

#[derive(Deserialize)]
pub struct PatchApp {
    name: Option<String>,
    #[serde(default, deserialize_with = "present_str")]
    public_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present_str")]
    description: Option<Option<String>>,
    public: Option<bool>,
    check_type: Option<String>,
    url: Option<String>,
    config: Option<Config>,
    retries: Option<u8>,
    degraded_ms: Option<u32>,
    local_check: Option<bool>,
    probe_ids: Option<Vec<u64>>,
    quorum: Option<u8>,
    #[serde(default, deserialize_with = "present")]
    group_id: Option<Option<u64>>,
    enabled: Option<bool>,
    expected_status: Option<u16>,
    interval_seconds: Option<u32>,
    timeout_seconds: Option<u32>,
    alert_after: Option<u8>,
    auto_incident: Option<String>,
}

pub async fn fetch_app(pool: &MySqlPool, id: u64) -> ApiResult<App> {
    Ok(sqlx::query_as(app_select!("WHERE id = ?"))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

pub async fn fetch_external(pool: &MySqlPool, source: &str, external_id: &str) -> ApiResult<Option<App>> {
    Ok(sqlx::query_as(app_select!("WHERE source = ? AND external_id = ?"))
        .bind(source)
        .bind(external_id)
        .fetch_optional(pool)
        .await?)
}

#[derive(Deserialize)]
pub struct AppFilter {
    group_id: Option<u64>,
}

pub async fn list_apps(
    Viewer(user): Viewer,
    pool: Data<MySqlPool>,
    q: web::Query<AppFilter>,
) -> ApiResult<HttpResponse> {
    let apps: Vec<App> =
        sqlx::query_as(app_select!("WHERE ? IS NULL OR group_id = ? ORDER BY name"))
            .bind(q.group_id)
            .bind(q.group_id)
            .fetch_all(pool.get_ref())
            .await?;
    Ok(HttpResponse::Ok().json(apps.iter().map(|a| api_json(a, &user.role)).collect::<Vec<_>>()))
}

pub async fn get_app(
    Viewer(user): Viewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    let app = fetch_app(pool.get_ref(), id.into_inner()).await?;
    let mut v = api_json(&app, &user.role);
    v["probe_ids"] = serde_json::json!(crate::probes::probe_ids(pool.get_ref(), app.id).await?);
    Ok(HttpResponse::Ok().json(v))
}

pub async fn create_app(
    Editor(user): Editor,
    pool: Data<MySqlPool>,
    body: web::Json<CreateApp>,
) -> ApiResult<HttpResponse> {
    let b = body.into_inner();
    let (b_local, b_probes, b_quorum) = (b.local_check, b.probe_ids.clone(), b.quorum);
    let f = AppFields {
        group_id: b.group_id,
        name: b.name,
        public_name: b.public_name,
        description: b.description,
        public: b.public.unwrap_or(true),
        enabled: b.enabled.unwrap_or(true),
        check_type: b.check_type.unwrap_or_else(|| "http".into()),
        url: b.url,
        config: b.config.unwrap_or_default(),
        expected_status: b.expected_status.unwrap_or(200),
        interval_seconds: b.interval_seconds.unwrap_or(60),
        timeout_seconds: b.timeout_seconds.unwrap_or(10),
        retries: b.retries.unwrap_or(0),
        degraded_ms: b.degraded_ms.unwrap_or(0),
        alert_after: b.alert_after.unwrap_or(2),
        auto_incident: b.auto_incident.unwrap_or_else(|| "off".into()),
    }
    .validate(None)?;
    let id = insert_app(pool.get_ref(), &f).await?;
    if (b_local.is_some() || b_probes.is_some() || b_quorum.is_some())
        && let Err(e) = crate::probes::set_locations(pool.get_ref(), id, b_local.unwrap_or(true), b_probes.as_deref().unwrap_or(&[]), b_quorum.unwrap_or(0)).await
    {
        remove_app(pool.get_ref(), id).await?;
        return Err(e);
    }
    let app = fetch_app(pool.get_ref(), id).await?;
    Ok(HttpResponse::Created().json(api_json(&app, &user.role)))
}

pub async fn insert_app(pool: impl sqlx::MySqlExecutor<'_>, f: &AppFields) -> ApiResult<u64> {
    let res = sqlx::query(
        "INSERT INTO apps (group_id, name, public_name, description, public, enabled, check_type, url, config,
                           push_token_hash, expected_status, interval_seconds, timeout_seconds, retries, degraded_ms,
                           alert_after, auto_incident)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(f.group_id)
    .bind(&f.name)
    .bind(&f.public_name)
    .bind(&f.description)
    .bind(f.public)
    .bind(f.enabled)
    .bind(&f.check_type)
    .bind(&f.url)
    .bind(monitors::encrypt(&f.config))
    .bind(f.push_hash())
    .bind(f.expected_status)
    .bind(f.interval_seconds)
    .bind(f.timeout_seconds)
    .bind(f.retries)
    .bind(f.degraded_ms)
    .bind(f.alert_after)
    .bind(&f.auto_incident)
    .execute(pool)
    .await?;
    Ok(res.last_insert_id())
}

/// next_check_at = maintenant : la nouvelle config est vérifiée tout de suite.
pub async fn save_app(pool: &MySqlPool, id: u64, f: &AppFields) -> ApiResult<()> {
    sqlx::query(
        "UPDATE apps SET group_id = ?, name = ?, public_name = ?, description = ?, public = ?, enabled = ?, check_type = ?, url = ?,
         config = ?, push_token_hash = ?, expected_status = ?, interval_seconds = ?, timeout_seconds = ?, retries = ?, degraded_ms = ?,
         alert_after = ?, auto_incident = ?, dns_last = NULL, cert_expires_at = NULL, next_check_at = NOW(3) WHERE id = ?",
    )
    .bind(f.group_id)
    .bind(&f.name)
    .bind(&f.public_name)
    .bind(&f.description)
    .bind(f.public)
    .bind(f.enabled)
    .bind(&f.check_type)
    .bind(&f.url)
    .bind(monitors::encrypt(&f.config))
    .bind(f.push_hash())
    .bind(f.expected_status)
    .bind(f.interval_seconds)
    .bind(f.timeout_seconds)
    .bind(f.retries)
    .bind(f.degraded_ms)
    .bind(f.alert_after)
    .bind(&f.auto_incident)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn remove_app(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    let res = sqlx::query("DELETE FROM apps WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

pub async fn update_app(
    Editor(user): Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<PatchApp>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    let cur = fetch_app(pool.get_ref(), id).await?;
    let p = body.into_inner();
    let existing = cur.config();
    let locations = (p.local_check, p.probe_ids.clone(), p.quorum);
    let (cur_local, cur_quorum) = (cur.local_check, cur.quorum);
    let f = AppFields {
        group_id: p.group_id.unwrap_or(cur.group_id),
        name: p.name.unwrap_or(cur.name),
        public_name: p.public_name.unwrap_or(cur.public_name),
        description: p.description.unwrap_or(cur.description),
        public: p.public.unwrap_or(cur.public),
        enabled: p.enabled.unwrap_or(cur.enabled),
        check_type: p.check_type.unwrap_or(cur.check_type),
        url: p.url.unwrap_or(cur.url),
        config: p.config.unwrap_or_else(|| existing.clone()),
        expected_status: p.expected_status.unwrap_or(cur.expected_status),
        interval_seconds: p.interval_seconds.unwrap_or(cur.interval_seconds),
        timeout_seconds: p.timeout_seconds.unwrap_or(cur.timeout_seconds),
        retries: p.retries.unwrap_or(cur.retries),
        degraded_ms: p.degraded_ms.unwrap_or(cur.degraded_ms),
        alert_after: p.alert_after.unwrap_or(cur.alert_after),
        auto_incident: p.auto_incident.unwrap_or(cur.auto_incident),
    }
    .validate(Some(&existing))?;
    let set = locations.0.is_some() || locations.1.is_some() || locations.2.is_some();
    let probes = match locations.1 {
        Some(p) => p,
        None => crate::probes::probe_ids(pool.get_ref(), id).await?,
    };
    let (local, quorum) = (locations.0.unwrap_or(cur_local), locations.2.unwrap_or(cur_quorum));
    if set {
        crate::probes::check_locations(pool.get_ref(), local, &probes, quorum).await?;
    }
    save_app(pool.get_ref(), id, &f).await?;
    if set {
        crate::probes::set_locations(pool.get_ref(), id, local, &probes, quorum).await?;
    }
    let app = fetch_app(pool.get_ref(), id).await?;
    Ok(HttpResponse::Ok().json(api_json(&app, &user.role)))
}

pub async fn delete_app(
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    let res = sqlx::query("DELETE FROM apps WHERE id = ?")
        .bind(id.into_inner())
        .execute(pool.get_ref())
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(HttpResponse::NoContent().finish())
}

// ---------- Historique ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct Check {
    id: u64,
    checked_at: DateTime<Utc>,
    status: String,
    http_status: Option<u16>,
    latency_ms: Option<u32>,
    metric: Option<f64>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct ChecksQuery {
    limit: Option<u32>,
}

/// Derniers checks d'une app, du plus récent au plus ancien (100 par défaut, 1000 max).
pub async fn list_checks(
    _: Viewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    q: web::Query<ChecksQuery>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    fetch_app(pool.get_ref(), id).await?;
    let checks: Vec<Check> = sqlx::query_as(
        "SELECT id, checked_at, CAST(status AS CHAR) AS status, http_status, latency_ms, metric, error
         FROM checks WHERE app_id = ? ORDER BY checked_at DESC LIMIT ?",
    )
    .bind(id)
    .bind(q.limit.unwrap_or(100).clamp(1, 1000))
    .fetch_all(pool.get_ref())
    .await?;
    Ok(HttpResponse::Ok().json(checks))
}

/// POST /api/apps/{id}/check : check immédiat, enregistré comme les autres.
pub async fn check_app(_: Editor, pool: Data<MySqlPool>, id: web::Path<u64>) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    if !fetch_app(pool.get_ref(), id).await?.enabled {
        return Err(ApiError::BadRequest("this app is paused: resume it to check it".into()));
    }
    Ok(HttpResponse::Ok().json(match crate::checker::check_now(pool.get_ref(), id).await? {
        Some(out) => out.to_json(),
        None => serde_json::json!({ "status": "up", "error": null, "note": "heartbeat on time: nothing to check" }),
    }))
}

// ---------- Heartbeat ----------

#[derive(Deserialize)]
pub struct PushQuery {
    /// up (défaut) ou down.
    status: Option<String>,
    msg: Option<String>,
    /// Durée du job en ms, affichée comme latence.
    ping: Option<u32>,
}

/// GET ou POST /push/{token} : le job signale qu'il tourne. Public, authentifié par le token.
pub async fn push(
    pool: Data<MySqlPool>,
    token: web::Path<String>,
    q: web::Query<PushQuery>,
) -> ApiResult<HttpResponse> {
    let down = match q.status.as_deref().unwrap_or("up") {
        "up" => false,
        "down" => true,
        _ => return Err(ApiError::BadRequest("status must be up or down".into())),
    };
    let id: Option<u64> = sqlx::query_scalar(
        "SELECT id FROM apps WHERE push_token_hash = ? AND check_type = 'heartbeat' AND enabled",
    )
    .bind(token_hash(&token))
    .fetch_optional(pool.get_ref())
    .await?;
    let id = id.ok_or(ApiError::NotFound)?;
    // Un envoi par seconde au plus : chaque push écrit un check.
    let fresh = sqlx::query(
        "UPDATE apps SET last_push_at = NOW(3)
         WHERE id = ? AND (last_push_at IS NULL OR last_push_at < NOW(3) - INTERVAL 1 SECOND)",
    )
    .bind(id)
    .execute(pool.get_ref())
    .await?;
    if fresh.rows_affected() == 0 {
        return Err(ApiError::TooManyRequests);
    }
    let msg = q.msg.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned);
    let out = monitors::pushed(down, msg, q.ping);
    crate::checker::record(pool.get_ref(), id, 0, &out).await?;
    Ok(HttpResponse::Ok().json(serde_json::json!({ "ok": true })))
}
