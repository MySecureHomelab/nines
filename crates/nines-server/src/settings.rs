use actix_web::{HttpResponse, web, web::Data};
use serde::{Deserialize, Serialize};
use sqlx::MySqlPool;

use crate::auth::Admin;
use crate::error::{ApiError, ApiResult};

/// Fonds tramés de la page publique (rendus par assets/app.js).
pub const BACKGROUNDS: &[(&str, &str)] = &[
    ("aurora", "Aurora"),
    ("tide", "Tide"),
    ("ember", "Ember"),
    ("mono", "Mono"),
    ("none", "None"),
];

#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    pub instance_name: String,
    pub tagline: String,
    pub background: String,
}

pub async fn load(pool: &MySqlPool) -> Result<Settings, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT `key`, `value` FROM settings")
        .fetch_all(pool)
        .await?;
    let get = |k: &str, default: &str| {
        rows.iter()
            .find(|(key, _)| key == k)
            .map_or_else(|| default.to_owned(), |(_, v)| v.clone())
    };
    Ok(Settings {
        instance_name: get("instance_name", "nines"),
        tagline: get("tagline", "Live status of our services"),
        background: get("background", "aurora"),
    })
}

impl Settings {
    pub fn validate(mut self) -> ApiResult<Self> {
        self.instance_name = self.instance_name.trim().to_owned();
        self.tagline = self.tagline.trim().to_owned();
        if !(1..=64).contains(&self.instance_name.chars().count()) {
            return Err(ApiError::BadRequest(
                "instance_name must be 1 to 64 characters".into(),
            ));
        }
        if self.tagline.chars().count() > 160 {
            return Err(ApiError::BadRequest(
                "tagline must be at most 160 characters".into(),
            ));
        }
        if !BACKGROUNDS.iter().any(|(k, _)| *k == self.background) {
            return Err(ApiError::BadRequest("unknown background".into()));
        }
        Ok(self)
    }
}

pub async fn save(pool: &MySqlPool, s: &Settings) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    for (k, v) in [
        ("instance_name", &s.instance_name),
        ("tagline", &s.tagline),
        ("background", &s.background),
    ] {
        sqlx::query("INSERT INTO settings (`key`, `value`) VALUES (?, ?) ON DUPLICATE KEY UPDATE `value` = VALUES(`value`)")
            .bind(k)
            .bind(v)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn get_settings(_: Admin, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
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
