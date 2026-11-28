use std::env;

use actix_web::{HttpResponse, web, web::Data};
use argon2::{Argon2, password_hash::PasswordHasher};
use serde::Deserialize;
use sqlx::MySqlPool;
use tracing::warn;

use crate::auth::random_hex;
use crate::error::{ApiError, ApiResult};

pub fn hash_password(password: &str) -> String {
    Argon2::default()
        .hash_password(password.as_bytes())
        .expect("argon2 hashing failed")
        .to_string()
}

pub fn validate_password(password: &str) -> ApiResult<()> {
    if (12..=256).contains(&password.chars().count()) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "password must be 12 to 256 characters".into(),
        ))
    }
}

/// Crée un admin si aucun n'existe, et affiche son mot de passe une seule fois dans les logs.
pub async fn seed_admin(pool: &MySqlPool) -> Result<(), sqlx::Error> {
    let has_admin: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE role = 'admin')")
            .fetch_one(pool)
            .await?;
    if has_admin {
        return Ok(());
    }

    let email = env::var("ADMIN_EMAIL").unwrap_or_else(|_| "admin@localhost".into());
    let password = random_hex(18);
    sqlx::query("INSERT INTO users (email, password_hash, role) VALUES (?, ?, 'admin')")
        .bind(&email)
        .bind(hash_password(&password))
        .execute(pool)
        .await?;

    warn!("==============================================================");
    warn!(" Admin account created: {email}");
    warn!(" Password: {password}");
    warn!(" Shown only once, change it with PUT /api/auth/password.");
    warn!("==============================================================");
    Ok(())
}

pub fn register_allowed() -> bool {
    matches!(
        env::var("ALLOW_REGISTER").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes")
    )
}

#[derive(Deserialize)]
pub struct RegisterBody {
    email: String,
    password: String,
}

/// Inscription publique : crée toujours un `member` (abonnements aux events uniquement).
pub async fn register_member(
    pool: &MySqlPool,
    email: &str,
    password: String,
) -> ApiResult<(u64, String)> {
    if !register_allowed() {
        return Err(ApiError::Forbidden);
    }

    let email = email.trim().to_lowercase();
    let valid_email = email.len() <= 255
        && email
            .split_once('@')
            .is_some_and(|(user, domain)| !user.is_empty() && domain.contains('.'));
    if !valid_email {
        return Err(ApiError::BadRequest("invalid email".into()));
    }
    validate_password(&password)?;

    // Argon2 est volontairement lent : hors du thread actix.
    let password_hash = web::block(move || hash_password(&password))
        .await
        .map_err(|_| ApiError::Internal)?;

    let res = sqlx::query("INSERT INTO users (email, password_hash, role) VALUES (?, ?, 'member')")
        .bind(&email)
        .bind(password_hash)
        .execute(pool)
        .await
        .map_err(|e| match ApiError::from(e) {
            ApiError::Conflict(_) => ApiError::Conflict("email already registered".into()),
            other => other,
        })?;
    Ok((res.last_insert_id(), email))
}

pub async fn register(
    pool: Data<MySqlPool>,
    body: web::Json<RegisterBody>,
) -> ApiResult<HttpResponse> {
    let body = body.into_inner();
    let (id, email) = register_member(&pool, &body.email, body.password).await?;
    Ok(HttpResponse::Created()
        .json(serde_json::json!({ "id": id, "email": email, "role": "member" })))
}
