use actix_web::{HttpResponse, web, web::Data};
use serde::{Deserialize, Serialize};
use sqlx::MySqlPool;

use crate::auth::{Admin, Viewer};
use crate::error::{ApiError, ApiResult};

/// Fonds tramés des status pages (rendus par assets/app.js).
pub const BACKGROUNDS: &[(&str, &str)] = &[
    ("aurora", "Aurora"),
    ("tide", "Tide"),
    ("ember", "Ember"),
    ("mono", "Mono"),
    ("none", "None"),
];

/// Réglages de l'instance (le branding public vit dans chaque status page).
#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    pub instance_name: String,
    #[serde(default = "d_retention")]
    pub retention_days: u32,
    #[serde(default)]
    pub remind_every_minutes: u32,
    #[serde(default = "d_sla")]
    pub sla_target: f64,
}

/// Nom de l'instance seul, lu au moment d'envoyer une alerte (pas à chaque check).
pub async fn instance_name(conn: &mut sqlx::MySqlConnection) -> Result<String, sqlx::Error> {
    let v: Option<String> = sqlx::query_scalar("SELECT `value` FROM settings WHERE `key` = 'instance_name'")
        .fetch_optional(conn)
        .await?;
    Ok(v.unwrap_or_else(|| "nines".into()))
}

fn d_retention() -> u32 {
    30
}

fn d_sla() -> f64 {
    99.9
}

pub async fn load(pool: &MySqlPool) -> Result<Settings, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT `key`, `value` FROM settings")
        .fetch_all(pool)
        .await?;
    let get = |k: &str| {
        rows.iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
    };
    Ok(Settings {
        instance_name: get("instance_name").unwrap_or_else(|| "nines".into()),
        retention_days: get("retention_days")
            .and_then(|v| v.parse().ok())
            .unwrap_or(30),
        remind_every_minutes: get("remind_every_minutes")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        sla_target: get("sla_target")
            .and_then(|v| v.parse().ok())
            .unwrap_or(99.9),
    })
}

impl Settings {
    pub fn validate(mut self) -> ApiResult<Self> {
        self.instance_name = self.instance_name.trim().to_owned();
        if !(1..=64).contains(&self.instance_name.chars().count()) {
            return Err(ApiError::BadRequest(
                "instance_name must be 1 to 64 characters".into(),
            ));
        }
        if !(7..=3650).contains(&self.retention_days) {
            return Err(ApiError::BadRequest(
                "retention_days must be 7 to 3650".into(),
            ));
        }
        if self.remind_every_minutes > 1440 {
            return Err(ApiError::BadRequest(
                "remind_every_minutes must be at most 1440".into(),
            ));
        }
        if !(50.0..=100.0).contains(&self.sla_target) {
            return Err(ApiError::BadRequest(
                "sla_target must be between 50 and 100".into(),
            ));
        }
        Ok(self)
    }
}

pub async fn save(pool: &MySqlPool, s: &Settings) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    write(&mut tx, s).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn write(tx: &mut sqlx::Transaction<'_, sqlx::MySql>, s: &Settings) -> Result<(), sqlx::Error> {
    for (k, v) in [
        ("instance_name", s.instance_name.clone()),
        ("retention_days", s.retention_days.to_string()),
        ("remind_every_minutes", s.remind_every_minutes.to_string()),
        ("sla_target", s.sla_target.to_string()),
    ] {
        sqlx::query("INSERT INTO settings (`key`, `value`) VALUES (?, ?) ON DUPLICATE KEY UPDATE `value` = VALUES(`value`)")
            .bind(k)
            .bind(v)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

pub async fn get_settings(_: Viewer, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(load(&pool).await?))
}

pub async fn put_settings(
    _: Admin,
    pool: Data<MySqlPool>,
    body: web::Json<Settings>,
) -> ApiResult<HttpResponse> {
    let s = body.into_inner().validate()?;
    save(&pool, &s).await?;
    Ok(HttpResponse::Ok().json(s))
}
