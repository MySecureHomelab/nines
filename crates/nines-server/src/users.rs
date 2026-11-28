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

// ---------- Gestion des utilisateurs (admin) ----------

pub const ROLES: &[&str] = &["admin", "editor", "viewer", "member"];

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct UserInfo {
    pub id: u64,
    pub email: String,
    pub role: String,
    pub totp_enabled: bool,
    pub sso: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub async fn list(pool: &MySqlPool) -> ApiResult<Vec<UserInfo>> {
    Ok(sqlx::query_as(
        "SELECT id, email, CAST(role AS CHAR) AS role, totp_enabled, oidc_subject IS NOT NULL AS sso, created_at
         FROM users ORDER BY FIELD(role, 'admin', 'editor', 'viewer', 'member'), email",
    )
    .fetch_all(pool)
    .await?)
}

fn valid_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    let ok = email.len() <= 255
        && email
            .split_once('@')
            .is_some_and(|(u, d)| !u.is_empty() && d.contains('.'));
    if ok {
        Ok(email)
    } else {
        Err(ApiError::BadRequest("invalid email".into()))
    }
}

fn valid_role(role: &str) -> ApiResult<()> {
    if ROLES.contains(&role) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "role must be admin, editor, viewer or member".into(),
        ))
    }
}

/// Crée un utilisateur avec un mot de passe aléatoire, renvoyé une seule fois.
pub async fn create(pool: &MySqlPool, email: &str, role: &str) -> ApiResult<(u64, String)> {
    let email = valid_email(email)?;
    valid_role(role)?;
    let password = random_hex(12);
    let hash = {
        let p = password.clone();
        web::block(move || hash_password(&p))
            .await
            .map_err(|_| ApiError::Internal)?
    };
    let id = sqlx::query("INSERT INTO users (email, password_hash, role) VALUES (?, ?, ?)")
        .bind(&email)
        .bind(hash)
        .bind(role)
        .execute(pool)
        .await
        .map_err(|e| match ApiError::from(e) {
            ApiError::Conflict(_) => {
                ApiError::Conflict("a user with this email already exists".into())
            }
            other => other,
        })?
        .last_insert_id();
    Ok((id, password))
}

async fn admin_count(pool: &MySqlPool) -> ApiResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE role = 'admin'")
            .fetch_one(pool)
            .await?,
    )
}

async fn role_of(pool: &MySqlPool, id: u64) -> ApiResult<String> {
    Ok(
        sqlx::query_scalar("SELECT CAST(role AS CHAR) FROM users WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

/// Le dernier admin ne peut être ni rétrogradé ni supprimé : l'instance resterait sans administrateur.
pub async fn set_role(pool: &MySqlPool, id: u64, role: &str) -> ApiResult<()> {
    valid_role(role)?;
    if role_of(pool, id).await? == "admin" && role != "admin" && admin_count(pool).await? <= 1 {
        return Err(ApiError::BadRequest(
            "the last admin cannot be demoted".into(),
        ));
    }
    sqlx::query("UPDATE users SET role = ? WHERE id = ?")
        .bind(role)
        .bind(id)
        .execute(pool)
        .await?;
    // Un changement de rôle ferme les sessions : les droits sont relus à la prochaine connexion.
    sqlx::query("DELETE FROM sessions WHERE user_id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn remove(pool: &MySqlPool, id: u64, actor: u64) -> ApiResult<()> {
    if id == actor {
        return Err(ApiError::BadRequest(
            "you cannot delete your own account".into(),
        ));
    }
    if role_of(pool, id).await? == "admin" && admin_count(pool).await? <= 1 {
        return Err(ApiError::BadRequest(
            "the last admin cannot be deleted".into(),
        ));
    }
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct NewUser {
    email: String,
    role: String,
}

#[derive(Deserialize)]
pub struct RoleBody {
    role: String,
}

pub async fn api_list(_: crate::auth::Admin, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(list(&pool).await?))
}

pub async fn api_create(
    _: crate::auth::Admin,
    pool: Data<MySqlPool>,
    body: web::Json<NewUser>,
) -> ApiResult<HttpResponse> {
    let (id, password) = create(&pool, &body.email, &body.role).await?;
    Ok(HttpResponse::Created().json(serde_json::json!({ "id": id, "password": password })))
}

pub async fn api_set_role(
    _: crate::auth::Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: web::Json<RoleBody>,
) -> ApiResult<HttpResponse> {
    set_role(&pool, id.into_inner(), &body.role).await?;
    Ok(HttpResponse::NoContent().finish())
}

pub async fn api_delete(
    admin: crate::auth::Admin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> ApiResult<HttpResponse> {
    remove(&pool, id.into_inner(), admin.0.id).await?;
    Ok(HttpResponse::NoContent().finish())
}
