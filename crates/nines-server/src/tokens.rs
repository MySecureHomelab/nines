//! Tokens d'API personnels : portée read/write, expiration, révocation.
use actix_web::{HttpResponse, web, web::Data};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::MySqlPool;

use crate::apps::valid_name;
use crate::auth::{AuthUser, TOKEN_PREFIX, Viewer, level, random_hex, token_hash};
use crate::error::{ApiError, ApiResult};

#[derive(Serialize, sqlx::FromRow)]
pub struct TokenInfo {
    pub id: u64,
    pub name: String,
    pub prefix: String,
    pub scope: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

pub async fn list(pool: &MySqlPool, user_id: u64) -> ApiResult<Vec<TokenInfo>> {
    Ok(sqlx::query_as(
        "SELECT id, name, prefix, CAST(scope AS CHAR) AS scope, expires_at, last_used_at, created_at
         FROM api_tokens WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?)
}

/// Renvoie le token en clair, une seule fois. `days` = 0 : sans expiration.
pub async fn create(
    pool: &MySqlPool,
    user: &AuthUser,
    name: &str,
    scope: &str,
    days: u32,
) -> ApiResult<String> {
    let name = valid_name(name)?;
    if !matches!(scope, "read" | "write") {
        return Err(ApiError::BadRequest("scope must be read or write".into()));
    }
    if scope == "write" && level(&user.role) < 2 {
        return Err(ApiError::BadRequest(
            "viewers can only create read tokens".into(),
        ));
    }
    if days > 3650 {
        return Err(ApiError::BadRequest(
            "expiry must be at most 3650 days".into(),
        ));
    }
    let token = format!("{TOKEN_PREFIX}{}", random_hex(20));
    sqlx::query(
        "INSERT INTO api_tokens (user_id, name, token_hash, prefix, scope, expires_at)
         VALUES (?, ?, ?, ?, ?, IF(? = 0, NULL, NOW() + INTERVAL ? DAY))",
    )
    .bind(user.id)
    .bind(name)
    .bind(token_hash(&token))
    .bind(&token[..12])
    .bind(scope)
    .bind(days)
    .bind(days)
    .execute(pool)
    .await?;
    Ok(token)
}

pub async fn revoke(pool: &MySqlPool, user: &AuthUser, id: u64) -> ApiResult<()> {
    // Un admin peut révoquer n'importe quel token ; les autres seulement les leurs.
    let res = sqlx::query("DELETE FROM api_tokens WHERE id = ? AND (user_id = ? OR ?)")
        .bind(id)
        .bind(user.id)
        .bind(level(&user.role) >= 3)
        .execute(pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct NewToken {
    name: String,
    #[serde(default = "read")]
    scope: String,
    #[serde(default)]
    expires_in_days: u32,
}

fn read() -> String {
    "read".into()
}

pub async fn api_list(Viewer(user): Viewer, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(list(&pool, user.id).await?))
}

pub async fn api_create(
    Viewer(user): Viewer,
    pool: Data<MySqlPool>,
    body: web::Json<NewToken>,
) -> ApiResult<HttpResponse> {
    let token = create(&pool, &user, &body.name, &body.scope, body.expires_in_days).await?;
    Ok(HttpResponse::Created().json(serde_json::json!({ "token": token })))
}

pub async fn api_delete(
    Viewer(user): Viewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    revoke(&pool, &user, id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}
