//! SSO OpenID Connect : authorization code + PKCE, identité lue sur l'endpoint userinfo.
//!
//! Le token vient directement du token endpoint (TLS + client secret) : pas besoin de vérifier
//! la signature de l'id_token pour lire l'identité via userinfo.
use std::env;

use actix_web::{
    HttpRequest, HttpResponse,
    cookie::time::Duration as CookieDuration,
    http::header,
    web::{self, Data},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::MySqlPool;
use tracing::warn;

use crate::auth::{self, level, random_hex, token_hash};
use crate::error::ApiError;
use crate::pages::{PageError, PageResult};
use crate::users::hash_password;

pub struct Config {
    issuer: String,
    client_id: String,
    client_secret: String,
    redirect: String,
    default_role: String,
    auto_create: bool,
}

pub fn config() -> Option<Config> {
    let get = |k: &str| env::var(k).ok().filter(|v| !v.trim().is_empty());
    let issuer = get("OIDC_ISSUER")?;
    let redirect = get("OIDC_REDIRECT_URL").or_else(|| {
        get("PUBLIC_URL").map(|u| format!("{}/auth/oidc/callback", u.trim_end_matches('/')))
    })?;
    let default_role = get("OIDC_DEFAULT_ROLE").unwrap_or_else(|| "viewer".into());
    Some(Config {
        issuer: issuer.trim_end_matches('/').to_owned(),
        client_id: get("OIDC_CLIENT_ID")?,
        client_secret: get("OIDC_CLIENT_SECRET")?,
        redirect,
        default_role: if crate::users::ROLES.contains(&default_role.as_str()) {
            default_role
        } else {
            "viewer".into()
        },
        auto_create: get("OIDC_AUTO_CREATE").is_none_or(|v| v != "false"),
    })
}

/// Libellé du bouton "Sign in with …" (None si le SSO n'est pas configuré).
pub fn button_label() -> Option<String> {
    config().map(|_| {
        env::var("OIDC_LABEL")
            .ok()
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| "SSO".into())
    })
}

#[derive(Deserialize)]
struct Discovery {
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: String,
}

async fn discover(client: &reqwest::Client, cfg: &Config) -> Result<Discovery, PageError> {
    let url = format!("{}/.well-known/openid-configuration", cfg.issuer);
    let res = client
        .get(&url)
        .send()
        .await
        .map_err(|e| sso_error(format!("discovery failed: {e}")))?;
    res.json()
        .await
        .map_err(|e| sso_error(format!("invalid discovery document: {e}")))
}

fn sso_error(msg: String) -> PageError {
    warn!("oidc: {msg}");
    PageError(ApiError::BadRequest(format!("SSO error: {msg}")))
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
}

pub async fn start(pool: Data<MySqlPool>) -> PageResult {
    let cfg = config().ok_or(PageError(ApiError::NotFound))?;
    let d = discover(&client(), &cfg).await?;
    let state = random_hex(24);
    let verifier = random_hex(32);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    sqlx::query("INSERT INTO oidc_states (state_hash, verifier, expires_at) VALUES (?, ?, NOW() + INTERVAL 10 MINUTE)")
        .bind(token_hash(&state))
        .bind(&verifier)
        .execute(pool.get_ref())
        .await?;
    let mut url =
        reqwest::Url::parse(&d.authorization_endpoint).map_err(|e| sso_error(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &cfg.client_id)
        .append_pair("redirect_uri", &cfg.redirect)
        .append_pair("scope", "openid email profile")
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(HttpResponse::SeeOther()
        .insert_header((header::LOCATION, url.as_str()))
        .finish())
}

#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

#[derive(Deserialize)]
struct UserInfo {
    sub: String,
    email: Option<String>,
    email_verified: Option<bool>,
}

pub async fn callback(
    _req: HttpRequest,
    pool: Data<MySqlPool>,
    q: web::Query<Callback>,
) -> PageResult {
    let cfg = config().ok_or(PageError(ApiError::NotFound))?;
    if let Some(e) = &q.error {
        return Err(sso_error(format!("provider returned {e}")));
    }
    let (Some(code), Some(state)) = (&q.code, &q.state) else {
        return Err(sso_error("missing code or state".into()));
    };
    let verifier: Option<String> = sqlx::query_scalar(
        "SELECT verifier FROM oidc_states WHERE state_hash = ? AND expires_at > NOW()",
    )
    .bind(token_hash(state))
    .fetch_optional(pool.get_ref())
    .await?;
    sqlx::query("DELETE FROM oidc_states WHERE state_hash = ?")
        .bind(token_hash(state))
        .execute(pool.get_ref())
        .await?;
    let verifier = verifier.ok_or_else(|| sso_error("the sign-in expired, start again".into()))?;

    let http = client();
    let d = discover(&http, &cfg).await?;
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", cfg.redirect.as_str()),
        ("client_id", cfg.client_id.as_str()),
        ("client_secret", cfg.client_secret.as_str()),
        ("code_verifier", verifier.as_str()),
    ];
    let res = http
        .post(&d.token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| sso_error(format!("token request failed: {e}")))?;
    if !res.status().is_success() {
        return Err(sso_error(format!(
            "token endpoint returned {}",
            res.status().as_u16()
        )));
    }
    let token: TokenResponse = res
        .json()
        .await
        .map_err(|e| sso_error(format!("invalid token response: {e}")))?;
    let info: UserInfo = http
        .get(&d.userinfo_endpoint)
        .bearer_auth(&token.access_token)
        .send()
        .await
        .map_err(|e| sso_error(format!("userinfo failed: {e}")))?
        .json()
        .await
        .map_err(|e| sso_error(format!("invalid userinfo: {e}")))?;
    let email = info
        .email
        .map(|e| e.trim().to_lowercase())
        .ok_or_else(|| sso_error("the provider did not share an email".into()))?;
    if info.email_verified == Some(false) {
        return Err(sso_error(
            "the email is not verified by the provider".into(),
        ));
    }

    // Compte lié par `sub`, sinon rattaché par email, sinon créé.
    let existing: Option<u64> = sqlx::query_scalar("SELECT id FROM users WHERE oidc_subject = ?")
        .bind(&info.sub)
        .fetch_optional(pool.get_ref())
        .await?;
    let user_id = match existing {
        Some(id) => id,
        None => {
            let by_email: Option<u64> = sqlx::query_scalar("SELECT id FROM users WHERE email = ?")
                .bind(&email)
                .fetch_optional(pool.get_ref())
                .await?;
            match by_email {
                Some(id) => {
                    sqlx::query("UPDATE users SET oidc_subject = ? WHERE id = ?")
                        .bind(&info.sub)
                        .bind(id)
                        .execute(pool.get_ref())
                        .await?;
                    id
                }
                None if cfg.auto_create => {
                    let hash = web::block(move || hash_password(&random_hex(24)))
                        .await
                        .map_err(|_| PageError(ApiError::Internal))?;
                    sqlx::query("INSERT INTO users (email, password_hash, role, oidc_subject) VALUES (?, ?, ?, ?)")
                        .bind(&email)
                        .bind(hash)
                        .bind(&cfg.default_role)
                        .bind(&info.sub)
                        .execute(pool.get_ref())
                        .await?
                        .last_insert_id()
                }
                None => {
                    return Err(sso_error(
                        "no account exists for this email, ask an admin".into(),
                    ));
                }
            }
        }
    };
    let role: String = sqlx::query_scalar("SELECT CAST(role AS CHAR) FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_one(pool.get_ref())
        .await?;
    let session = auth::session_for(&pool, user_id).await?;
    Ok(HttpResponse::SeeOther()
        .insert_header((
            header::LOCATION,
            if level(&role) >= 1 {
                "/admin"
            } else {
                "/account"
            },
        ))
        .cookie(auth::session_cookie(
            &session,
            CookieDuration::days(auth::SESSION_DAYS),
        ))
        .finish())
}
