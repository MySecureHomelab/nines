use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::MySqlPool;

use crate::auth::{Editor, Viewer};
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
    pub status: String,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// sqlx n'accepte que des requêtes littérales : on concatène à la compilation.
macro_rules! app_select {
    ($tail:literal) => {
        concat!(
            "SELECT id, group_id, name, public_name, description, public, enabled, CAST(check_type AS CHAR) AS check_type, url,
             expected_status, interval_seconds, timeout_seconds, alert_after,
             CAST(auto_incident AS CHAR) AS auto_incident, CAST(status AS CHAR) AS status,
             last_checked_at, created_at, updated_at FROM apps ",
            $tail
        )
    };
}

/// Champs éditables d'une app, validés avant chaque écriture.
pub struct AppFields {
    pub group_id: Option<u64>,
    pub name: String,
    pub public_name: Option<String>,
    pub description: Option<String>,
    pub public: bool,
    pub enabled: bool,
    pub url: String,
    pub expected_status: u16,
    pub interval_seconds: u32,
    pub timeout_seconds: u32,
    pub alert_after: u8,
    pub auto_incident: String,
}

impl AppFields {
    pub fn validate(mut self) -> ApiResult<Self> {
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
        self.url = self.url.trim().to_owned();
        let url = reqwest::Url::parse(&self.url)
            .map_err(|_| ApiError::BadRequest("invalid url".into()))?;
        if !matches!(url.scheme(), "http" | "https") || self.url.len() > 2048 {
            return Err(ApiError::BadRequest(
                "url must be http(s) and at most 2048 characters".into(),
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
            || self.timeout_seconds >= self.interval_seconds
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
}

#[derive(Deserialize)]
pub struct CreateApp {
    name: String,
    public_name: Option<String>,
    description: Option<String>,
    public: Option<bool>,
    url: String,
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
    url: Option<String>,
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

#[derive(Deserialize)]
pub struct AppFilter {
    group_id: Option<u64>,
}

pub async fn list_apps(
    _: Viewer,
    pool: Data<MySqlPool>,
    q: web::Query<AppFilter>,
) -> ApiResult<HttpResponse> {
    let apps: Vec<App> =
        sqlx::query_as(app_select!("WHERE ? IS NULL OR group_id = ? ORDER BY name"))
            .bind(q.group_id)
            .bind(q.group_id)
            .fetch_all(pool.get_ref())
            .await?;
    Ok(HttpResponse::Ok().json(apps))
}

pub async fn get_app(
    _: Viewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(fetch_app(pool.get_ref(), id.into_inner()).await?))
}

pub async fn create_app(
    _: Editor,
    pool: Data<MySqlPool>,
    body: web::Json<CreateApp>,
) -> ApiResult<HttpResponse> {
    let b = body.into_inner();
    let f = AppFields {
        group_id: b.group_id,
        name: b.name,
        public_name: b.public_name,
        description: b.description,
        public: b.public.unwrap_or(true),
        enabled: b.enabled.unwrap_or(true),
        url: b.url,
        expected_status: b.expected_status.unwrap_or(200),
        interval_seconds: b.interval_seconds.unwrap_or(60),
        timeout_seconds: b.timeout_seconds.unwrap_or(10),
        alert_after: b.alert_after.unwrap_or(2),
        auto_incident: b.auto_incident.unwrap_or_else(|| "off".into()),
    }
    .validate()?;
    let id = insert_app(pool.get_ref(), &f).await?;
    Ok(HttpResponse::Created().json(fetch_app(pool.get_ref(), id).await?))
}

pub async fn insert_app(pool: &MySqlPool, f: &AppFields) -> ApiResult<u64> {
    let res = sqlx::query(
        "INSERT INTO apps (group_id, name, public_name, description, public, enabled, url, expected_status,
                           interval_seconds, timeout_seconds, alert_after, auto_incident)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(f.group_id)
    .bind(&f.name)
    .bind(&f.public_name)
    .bind(&f.description)
    .bind(f.public)
    .bind(f.enabled)
    .bind(&f.url)
    .bind(f.expected_status)
    .bind(f.interval_seconds)
    .bind(f.timeout_seconds)
    .bind(f.alert_after)
    .bind(&f.auto_incident)
    .execute(pool)
    .await?;
    Ok(res.last_insert_id())
}

/// next_check_at = maintenant : la nouvelle config est vérifiée tout de suite.
pub async fn save_app(pool: &MySqlPool, id: u64, f: &AppFields) -> ApiResult<()> {
    sqlx::query(
        "UPDATE apps SET group_id = ?, name = ?, public_name = ?, description = ?, public = ?, enabled = ?, url = ?, expected_status = ?,
         interval_seconds = ?, timeout_seconds = ?, alert_after = ?, auto_incident = ?, next_check_at = NOW(3) WHERE id = ?",
    )
    .bind(f.group_id)
    .bind(&f.name)
    .bind(&f.public_name)
    .bind(&f.description)
    .bind(f.public)
    .bind(f.enabled)
    .bind(&f.url)
    .bind(f.expected_status)
    .bind(f.interval_seconds)
    .bind(f.timeout_seconds)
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
    _: Editor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<PatchApp>,
) -> ApiResult<HttpResponse> {
    let id = id.into_inner();
    let cur = fetch_app(pool.get_ref(), id).await?;
    let p = body.into_inner();
    let f = AppFields {
        group_id: p.group_id.unwrap_or(cur.group_id),
        name: p.name.unwrap_or(cur.name),
        public_name: p.public_name.unwrap_or(cur.public_name),
        description: p.description.unwrap_or(cur.description),
        public: p.public.unwrap_or(cur.public),
        enabled: p.enabled.unwrap_or(cur.enabled),
        url: p.url.unwrap_or(cur.url),
        expected_status: p.expected_status.unwrap_or(cur.expected_status),
        interval_seconds: p.interval_seconds.unwrap_or(cur.interval_seconds),
        timeout_seconds: p.timeout_seconds.unwrap_or(cur.timeout_seconds),
        alert_after: p.alert_after.unwrap_or(cur.alert_after),
        auto_incident: p.auto_incident.unwrap_or(cur.auto_incident),
    }
    .validate()?;
    save_app(pool.get_ref(), id, &f).await?;
    Ok(HttpResponse::Ok().json(fetch_app(pool.get_ref(), id).await?))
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
        "SELECT id, checked_at, CAST(status AS CHAR) AS status, http_status, latency_ms, error
         FROM checks WHERE app_id = ? ORDER BY checked_at DESC LIMIT ?",
    )
    .bind(id)
    .bind(q.limit.unwrap_or(100).clamp(1, 1000))
    .fetch_all(pool.get_ref())
    .await?;
    Ok(HttpResponse::Ok().json(checks))
}
