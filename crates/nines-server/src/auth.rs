use std::{
    collections::HashMap,
    env,
    future::Future,
    net::IpAddr,
    pin::Pin,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use actix_web::{
    FromRequest, HttpRequest, HttpResponse,
    cookie::{Cookie, SameSite, time::Duration as CookieDuration},
    dev::Payload,
    http::header::AUTHORIZATION,
    web::{self, Data},
};
use argon2::{
    Argon2,
    password_hash::{PasswordVerifier, phc::PasswordHash},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::MySqlPool;

use crate::error::{ApiError, ApiResult};
use crate::users::{hash_password, validate_password};

pub const COOKIE: &str = "nines_session";
pub const SESSION_DAYS: i64 = 30;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("os rng unavailable");
    hex(&bytes)
}

pub fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| {
        Argon2::default()
            .verify_password(password.as_bytes(), &h)
            .is_ok()
    })
}

/// Hash bidon vérifié quand l'email n'existe pas : même temps de réponse, pas d'énumération.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| hash_password("not-a-real-password"));

pub fn request_token(req: &HttpRequest) -> Option<String> {
    req.headers()
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(|t| t.trim().to_owned())
        .or_else(|| req.cookie(COOKIE).map(|c| c.value().to_owned()))
}

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct AuthUser {
    pub id: u64,
    pub email: String,
    pub role: String,
}

impl FromRequest for AuthUser {
    type Error = ApiError;
    type Future = Pin<Box<dyn Future<Output = ApiResult<Self>>>>;

    fn from_request(req: &HttpRequest, _: &mut Payload) -> Self::Future {
        let pool = req.app_data::<Data<MySqlPool>>().cloned();
        let token = request_token(req);
        Box::pin(async move {
            let (Some(pool), Some(token)) = (pool, token) else {
                return Err(ApiError::Unauthorized);
            };
            sqlx::query_as(
                "SELECT u.id, u.email, CAST(u.role AS CHAR) AS role
                 FROM sessions s JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ? AND s.expires_at > NOW()",
            )
            .bind(token_hash(&token))
            .fetch_optional(pool.get_ref())
            .await?
            .ok_or(ApiError::Unauthorized)
        })
    }
}

/// Comme `AuthUser`, mais refuse tout ce qui n'est pas admin.
pub struct Admin(pub AuthUser);

impl FromRequest for Admin {
    type Error = ApiError;
    type Future = Pin<Box<dyn Future<Output = ApiResult<Self>>>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let user = AuthUser::from_request(req, payload);
        Box::pin(async move {
            let user = user.await?;
            if user.role == "admin" {
                Ok(Admin(user))
            } else {
                Err(ApiError::Forbidden)
            }
        })
    }
}

/// Anti brute-force : 10 échecs par IP sur 15 min.
// ponytail: en mémoire, par process ; à déplacer en base si plusieurs instances.
#[derive(Default)]
pub struct LoginLimiter(Mutex<HashMap<IpAddr, (u32, Instant)>>);

const MAX_FAILURES: u32 = 10;
const WINDOW: Duration = Duration::from_secs(15 * 60);

impl LoginLimiter {
    fn blocked(&self, ip: IpAddr) -> bool {
        let map = self.0.lock().unwrap();
        map.get(&ip)
            .is_some_and(|(n, t)| *n >= MAX_FAILURES && t.elapsed() < WINDOW)
    }

    fn fail(&self, ip: IpAddr) {
        let mut map = self.0.lock().unwrap();
        if map.len() > 10_000 {
            map.retain(|_, (_, t)| t.elapsed() < WINDOW);
        }
        let entry = map.entry(ip).or_insert((0, Instant::now()));
        if entry.1.elapsed() >= WINDOW {
            *entry = (0, Instant::now());
        }
        entry.0 += 1;
    }

    fn reset(&self, ip: IpAddr) {
        self.0.lock().unwrap().remove(&ip);
    }
}

/// Derrière un reverse proxy, TRUST_PROXY=true pour lire X-Forwarded-For (sinon tout le monde a l'IP du proxy).
fn client_ip(req: &HttpRequest) -> Option<IpAddr> {
    let trust_proxy = matches!(env::var("TRUST_PROXY").as_deref(), Ok("1" | "true"));
    let info = req.connection_info();
    let addr = if trust_proxy {
        info.realip_remote_addr()
    } else {
        info.peer_addr()
    }?;
    addr.parse()
        .ok()
        .or_else(|| addr.parse::<std::net::SocketAddr>().ok().map(|s| s.ip()))
}

pub fn session_cookie(value: &str, max_age: CookieDuration) -> Cookie<'static> {
    // COOKIE_SECURE=false seulement pour du http hors localhost.
    let secure = !matches!(env::var("COOKIE_SECURE").as_deref(), Ok("0" | "false"));
    Cookie::build(COOKIE, value.to_owned())
        .path("/")
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Strict)
        .max_age(max_age)
        .finish()
}

async fn create_session(pool: &MySqlPool, user_id: u64) -> ApiResult<String> {
    let token = random_hex(32);
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?, ?, NOW() + INTERVAL ? DAY)",
    )
    .bind(token_hash(&token))
    .bind(user_id)
    .bind(SESSION_DAYS)
    .execute(pool)
    .await?;
    Ok(token)
}

#[derive(Deserialize)]
pub struct LoginBody {
    email: String,
    password: String,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: u64,
    email: String,
    role: String,
    password_hash: String,
}

/// Vérifie les identifiants (avec l'anti brute-force) et ouvre une session.
pub async fn authenticate(
    req: &HttpRequest,
    pool: &MySqlPool,
    limiter: &LoginLimiter,
    email: &str,
    password: String,
) -> ApiResult<(AuthUser, String)> {
    let ip = client_ip(req);
    if ip.is_some_and(|ip| limiter.blocked(ip)) {
        return Err(ApiError::TooManyRequests);
    }

    let email = email.trim().to_lowercase();
    let user: Option<UserRow> = sqlx::query_as(
        "SELECT id, email, CAST(role AS CHAR) AS role, password_hash FROM users WHERE email = ?",
    )
    .bind(&email)
    .fetch_optional(pool)
    .await?;

    let stored = user
        .as_ref()
        .map(|u| u.password_hash.clone())
        .unwrap_or_else(|| DUMMY_HASH.clone());
    let ok = web::block(move || verify(&password, &stored))
        .await
        .map_err(|_| ApiError::Internal)?;

    let Some(user) = user.filter(|_| ok) else {
        if let Some(ip) = ip {
            limiter.fail(ip);
        }
        return Err(ApiError::BadRequest("invalid email or password".into()));
    };
    if let Some(ip) = ip {
        limiter.reset(ip);
    }

    let token = create_session(pool, user.id).await?;
    Ok((
        AuthUser {
            id: user.id,
            email: user.email,
            role: user.role,
        },
        token,
    ))
}

pub async fn login(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    limiter: Data<LoginLimiter>,
    body: web::Json<LoginBody>,
) -> ApiResult<HttpResponse> {
    let body = body.into_inner();
    let (user, token) = authenticate(&req, &pool, &limiter, &body.email, body.password).await?;
    Ok(HttpResponse::Ok()
        .cookie(session_cookie(&token, CookieDuration::days(SESSION_DAYS)))
        .json(serde_json::json!({ "token": token, "user": user })))
}

/// Supprime la session de la requête (si elle en a une).
pub async fn revoke(req: &HttpRequest, pool: &MySqlPool) -> ApiResult<()> {
    if let Some(token) = request_token(req) {
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
            .bind(token_hash(&token))
            .execute(pool)
            .await?;
    }
    Ok(())
}

pub async fn logout(req: HttpRequest, pool: Data<MySqlPool>) -> ApiResult<HttpResponse> {
    revoke(&req, &pool).await?;
    Ok(HttpResponse::NoContent()
        .cookie(session_cookie("", CookieDuration::ZERO))
        .finish())
}

pub async fn me(user: AuthUser) -> HttpResponse {
    HttpResponse::Ok().json(user)
}

#[derive(Deserialize)]
pub struct PasswordBody {
    current_password: String,
    new_password: String,
}

/// Change le mot de passe et révoque toutes les autres sessions de l'utilisateur.
pub async fn update_password(
    req: &HttpRequest,
    pool: &MySqlPool,
    user_id: u64,
    current_password: String,
    new_password: String,
) -> ApiResult<()> {
    validate_password(&new_password)?;
    let stored: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_one(pool)
        .await?;

    let new_hash = web::block(move || {
        verify(&current_password, &stored).then(|| hash_password(&new_password))
    })
    .await
    .map_err(|_| ApiError::Internal)?
    .ok_or_else(|| ApiError::BadRequest("current password is wrong".into()))?;

    let current = request_token(req)
        .map(|t| token_hash(&t))
        .unwrap_or_default();
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
        .bind(new_hash)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?")
        .bind(user_id)
        .bind(current)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn change_password(
    req: HttpRequest,
    user: AuthUser,
    pool: Data<MySqlPool>,
    body: web::Json<PasswordBody>,
) -> ApiResult<HttpResponse> {
    let body = body.into_inner();
    update_password(
        &req,
        &pool,
        user.id,
        body.current_password,
        body.new_password,
    )
    .await?;
    Ok(HttpResponse::NoContent().finish())
}
