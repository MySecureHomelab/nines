//! Pages HTML rendues côté serveur (askama, échappement automatique).
#![allow(clippy::cmp_owned)]
use std::{collections::HashMap, future::Future, pin::Pin};

use actix_web::{
    FromRequest, HttpRequest, HttpResponse, ResponseError,
    cookie::time::Duration as CookieDuration,
    dev::Payload,
    http::{StatusCode, header},
    web::{self, Data},
};
use askama::Template;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::Deserialize;
use sqlx::MySqlPool;
use tracing::error;

use crate::apps::{self, AppFields};
use crate::auth::{self, AuthUser, LoginLimiter};
use crate::error::ApiError;
use crate::settings;
use crate::svg;
use crate::users;

// ---------- Plomberie ----------

#[derive(Debug)]
pub struct PageError(pub ApiError);

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl From<ApiError> for PageError {
    fn from(e: ApiError) -> Self {
        Self(e)
    }
}

impl From<sqlx::Error> for PageError {
    fn from(e: sqlx::Error) -> Self {
        Self(e.into())
    }
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    code: u16,
    message: String,
}

impl ResponseError for PageError {
    fn status_code(&self) -> StatusCode {
        self.0.status_code()
    }

    fn error_response(&self) -> HttpResponse {
        match self.0 {
            ApiError::Unauthorized => redirect("/login"),
            _ => {
                let page = ErrorPage {
                    code: self.status_code().as_u16(),
                    message: self.0.to_string(),
                };
                HttpResponse::build(self.status_code())
                    .content_type("text/html; charset=utf-8")
                    .body(page.render().unwrap_or_default())
            }
        }
    }
}

pub type PageResult = Result<HttpResponse, PageError>;

pub fn render(t: impl Template) -> PageResult {
    let body = t.render().map_err(|e| {
        error!("template error: {e}");
        PageError(ApiError::Internal)
    })?;
    Ok(HttpResponse::Ok()
        .content_type("text/html; charset=utf-8")
        .body(body))
}

pub fn redirect(to: &str) -> HttpResponse {
    HttpResponse::SeeOther()
        .insert_header((header::LOCATION, to))
        .finish()
}

/// Défense en profondeur contre le CSRF (en plus du cookie SameSite=Strict) :
/// un POST de formulaire venant d'une autre origine est refusé.
pub fn same_origin(req: &HttpRequest) -> Result<(), PageError> {
    let Some(origin) = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|o| o.to_str().ok())
    else {
        return Ok(());
    };
    let host = req.connection_info().host().to_owned();
    let origin_host = origin.split_once("://").map_or(origin, |(_, h)| h);
    if origin_host == host {
        Ok(())
    } else {
        Err(PageError(ApiError::BadRequest(
            "cross-origin request rejected".into(),
        )))
    }
}

/// Utilisateur connecté ; sinon redirection vers /login.
pub struct PageUser(pub AuthUser);

impl FromRequest for PageUser {
    type Error = PageError;
    type Future = Pin<Box<dyn Future<Output = Result<Self, PageError>>>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let fut = AuthUser::from_request(req, payload);
        Box::pin(async move { fut.await.map(PageUser).map_err(PageError) })
    }
}

/// Extracteurs de pages par rôle minimum. Un member (abonné public) qui tente l'admin est
/// renvoyé vers /login, qui le redirige vers son compte ; les autres refus donnent une page 403.
macro_rules! page_role {
    ($name:ident, $min:expr) => {
        pub struct $name(pub AuthUser);

        impl FromRequest for $name {
            type Error = PageError;
            type Future = Pin<Box<dyn Future<Output = Result<Self, PageError>>>>;

            fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
                let fut = AuthUser::from_request(req, payload);
                Box::pin(async move {
                    let user = fut.await.map_err(PageError)?;
                    match auth::level(&user.role) {
                        0 => Err(PageError(ApiError::Unauthorized)),
                        l if l >= $min => Ok($name(user)),
                        _ => Err(PageError(ApiError::Forbidden)),
                    }
                })
            }
        }
    };
}

page_role!(PageViewer, 1);
page_role!(PageEditor, 2);
page_role!(PageAdmin, 3);

/// Données communes au layout de l'espace connecté.
pub struct Shell {
    pub instance: String,
    pub email: String,
    pub is_admin: bool,
    /// Editor ou admin : peut modifier apps, incidents, maintenances.
    pub can_edit: bool,
    pub role: String,
    pub nav: &'static str,
    pub active_alerts: i64,
    pub open_incidents: i64,
}

pub async fn shell(
    pool: &MySqlPool,
    user: &AuthUser,
    nav: &'static str,
) -> Result<Shell, PageError> {
    let (active_alerts, open_incidents): (i64, i64) = if auth::level(&user.role) >= 1 {
        sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM alerts WHERE resolved_at IS NULL),
                    (SELECT COUNT(*) FROM incidents WHERE status <> 'resolved')",
        )
        .fetch_one(pool)
        .await?
    } else {
        (0, 0)
    };
    Ok(Shell {
        open_incidents,
        active_alerts,
        instance: settings::load(pool).await?.instance_name,
        email: user.email.clone(),
        is_admin: auth::level(&user.role) >= 3,
        can_edit: auth::level(&user.role) >= 2,
        role: user.role.clone(),
        nav,
    })
}

pub fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn human(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

pub fn latency_label(ms: Option<i64>) -> String {
    ms.map_or_else(|| "—".into(), |ms| format!("{ms} ms"))
}

/// "1 check", "3 checks".
pub fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n.abs() == 1 { one } else { many })
}

// ---------- Requêtes de stats ----------

#[derive(sqlx::FromRow)]
pub struct AppRow {
    pub id: u64,
    pub group_id: Option<u64>,
    pub group_name: Option<String>,
    pub group_collapsed: Option<bool>,
    pub name: String,
    pub public_name: Option<String>,
    pub description: Option<String>,
    pub public: bool,
    pub url: String,
    pub enabled: bool,
    pub status: String,
    pub last_checked_at: Option<DateTime<Utc>>,
}

/// Ordre d'affichage : groupes puis apps selon leur `sort_order`, sans groupe en dernier.
pub async fn load_apps(pool: &MySqlPool) -> Result<Vec<AppRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id, a.group_id, g.name AS group_name, g.collapsed AS group_collapsed, a.name, a.public_name,
                a.description, a.public, a.url, a.enabled, CAST(a.status AS CHAR) AS status, a.last_checked_at
         FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id
         ORDER BY g.id IS NULL, g.sort_order, g.name, a.sort_order, a.name",
    )
    .fetch_all(pool)
    .await
}

#[derive(sqlx::FromRow)]
pub struct WindowStat {
    pub app_id: u64,
    pub up: i64,
    pub total: i64,
    pub avg_latency: Option<i64>,
}

/// Uptime et latence moyenne par app sur les `hours` dernières heures.
/// Au-delà de 48 h, lu dans les agrégats journaliers (la table brute est purgée selon la rétention).
pub async fn window_stats(
    pool: &MySqlPool,
    hours: i64,
) -> Result<HashMap<u64, WindowStat>, sqlx::Error> {
    let rows: Vec<WindowStat> = if hours <= 48 {
        sqlx::query_as(
            "SELECT app_id, CAST(SUM(status <> 'down') AS SIGNED) AS up, COUNT(*) AS total,
                    CAST(ROUND(AVG(latency_ms)) AS SIGNED) AS avg_latency
             FROM checks WHERE checked_at >= NOW() - INTERVAL ? HOUR GROUP BY app_id",
        )
        .bind(hours)
        .fetch_all(pool)
        .await?
    } else {
        // Jours passés depuis les agrégats, aujourd'hui depuis la table brute (à jour à la seconde).
        sqlx::query_as(
            "SELECT app_id, CAST(SUM(up) AS SIGNED) AS up, CAST(SUM(total) AS SIGNED) AS total,
                    CAST(ROUND(SUM(lsum) / NULLIF(SUM(lcount), 0)) AS SIGNED) AS avg_latency
             FROM (
                 SELECT app_id, up, total, latency_sum AS lsum, latency_count AS lcount
                 FROM check_daily WHERE day >= UTC_DATE() - INTERVAL ? DAY AND day < UTC_DATE()
                 UNION ALL
                 SELECT app_id, SUM(status <> 'down'), COUNT(*), COALESCE(SUM(latency_ms), 0), COUNT(latency_ms)
                 FROM checks WHERE checked_at >= UTC_DATE() GROUP BY app_id
             ) t GROUP BY app_id",
        )
        .bind(hours / 24)
        .fetch_all(pool)
        .await?
    };
    Ok(rows.into_iter().map(|r| (r.app_id, r)).collect())
}

#[derive(sqlx::FromRow)]
struct DayBucket {
    app_id: u64,
    day: NaiveDate,
    up: i64,
    degraded: i64,
    total: i64,
}

/// Un jour d'historique : `up` inclut les checks dégradés (disponibles).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayStat {
    pub up: i64,
    pub degraded: i64,
    pub total: i64,
}

/// Uptime par jour (UTC) sur les `days` derniers jours, par app.
pub async fn daily_uptime(
    pool: &MySqlPool,
    days: i64,
) -> Result<HashMap<u64, HashMap<NaiveDate, DayStat>>, sqlx::Error> {
    // Jours passés : agrégats ; aujourd'hui : table brute (à jour à la seconde).
    let rows: Vec<DayBucket> = sqlx::query_as(
        "SELECT app_id, day, CAST(up AS SIGNED) AS up, CAST(degraded AS SIGNED) AS degraded, CAST(total AS SIGNED) AS total
         FROM check_daily WHERE day >= UTC_DATE() - INTERVAL ? DAY AND day < UTC_DATE()
         UNION ALL
         SELECT app_id, DATE(checked_at) AS day, CAST(SUM(status <> 'down') AS SIGNED) AS up,
                CAST(SUM(status = 'degraded') AS SIGNED) AS degraded, COUNT(*) AS total
         FROM checks WHERE checked_at >= UTC_DATE() GROUP BY app_id, DATE(checked_at)",
    )
    .bind(days - 1)
    .fetch_all(pool)
    .await?;
    let mut map: HashMap<u64, HashMap<NaiveDate, DayStat>> = HashMap::new();
    for r in rows.into_iter().filter(|r| r.total > 0) {
        map.entry(r.app_id).or_default().insert(r.day, DayStat { up: r.up, degraded: r.degraded, total: r.total });
    }
    Ok(map)
}

pub fn day_series<T: Copy>(
    days: i64,
    per_day: Option<&HashMap<NaiveDate, T>>,
) -> Vec<(NaiveDate, Option<T>)> {
    let today = Utc::now().date_naive();
    (0..days)
        .rev()
        .map(|i| {
            let d = today - Duration::days(i);
            (d, per_day.and_then(|m| m.get(&d).copied()))
        })
        .collect()
}

#[derive(sqlx::FromRow)]
struct SparkPoint {
    app_id: u64,
    status: String,
    latency_ms: Option<u32>,
}

/// Les 40 derniers checks (24 h max) de chaque app, du plus ancien au plus récent.
async fn spark_points(
    pool: &MySqlPool,
) -> Result<HashMap<u64, Vec<(Option<u32>, bool)>>, sqlx::Error> {
    let rows: Vec<SparkPoint> = sqlx::query_as(
        "SELECT app_id, status, latency_ms FROM (
             SELECT app_id, checked_at, CAST(status AS CHAR) AS status, latency_ms,
                    ROW_NUMBER() OVER (PARTITION BY app_id ORDER BY checked_at DESC) AS rn
             FROM checks WHERE checked_at >= NOW() - INTERVAL 1 DAY
         ) t WHERE rn <= 40 ORDER BY app_id, checked_at",
    )
    .fetch_all(pool)
    .await?;
    let mut map: HashMap<u64, Vec<(Option<u32>, bool)>> = HashMap::new();
    for r in rows {
        map.entry(r.app_id)
            .or_default()
            .push((r.latency_ms, r.status != "down"));
    }
    Ok(map)
}

// ---------- Statut agrégé ----------

pub fn group_status<'a>(statuses: impl Iterator<Item = &'a str>) -> &'static str {
    let (mut any_down, mut any_up, mut any_degraded) = (false, false, false);
    for s in statuses {
        any_down |= s == "down";
        any_up |= s == "up";
        any_degraded |= s == "degraded";
    }
    match (any_down, any_up || any_degraded) {
        (true, true) => "warn",
        (true, false) => "down",
        (false, true) if any_degraded => "warn",
        (false, true) => "up",
        _ => "none",
    }
}

// ---------- Auth ----------

#[derive(Template)]
#[template(path = "auth.html")]
struct AuthPage {
    instance: String,
    register: bool,
    register_allowed: bool,
    email: String,
    error: Option<String>,
    /// Étape 2FA : jeton du challenge en cours.
    challenge: Option<String>,
    sso_label: Option<String>,
}

#[derive(Deserialize)]
pub struct AuthForm {
    email: String,
    password: String,
    confirm: Option<String>,
}

fn home_for(user: &AuthUser) -> &'static str {
    if auth::level(&user.role) >= 1 {
        "/admin"
    } else {
        "/account"
    }
}

async fn auth_page(
    pool: &MySqlPool,
    register: bool,
    email: String,
    error: Option<String>,
) -> PageResult {
    let page = AuthPage {
        instance: settings::load(pool).await?.instance_name,
        register,
        register_allowed: users::register_allowed(),
        email,
        error,
        challenge: None,
        sso_label: crate::oidc::button_label(),
    };
    let status = if page.error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    let mut res = render(page)?;
    *res.status_mut() = status;
    Ok(res)
}

fn logged_in(user: &AuthUser, token: &str) -> HttpResponse {
    HttpResponse::SeeOther()
        .insert_header((header::LOCATION, home_for(user)))
        .cookie(auth::session_cookie(
            token,
            CookieDuration::days(auth::SESSION_DAYS),
        ))
        .finish()
}

pub async fn login_page(req: HttpRequest, pool: Data<MySqlPool>) -> PageResult {
    if let Ok(user) = AuthUser::extract(&req).await {
        return Ok(redirect(home_for(&user)));
    }
    auth_page(&pool, false, String::new(), None).await
}

pub async fn login_submit(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    limiter: Data<LoginLimiter>,
    form: web::Form<AuthForm>,
) -> PageResult {
    same_origin(&req)?;
    let form = form.into_inner();
    match auth::authenticate(&req, &pool, &limiter, &form.email, form.password).await {
        Ok(auth::Login::Session(user, token)) => Ok(logged_in(&user, &token)),
        Ok(auth::Login::NeedsTotp(challenge)) => totp_page(&pool, challenge, None).await,
        Err(e @ (ApiError::BadRequest(_) | ApiError::TooManyRequests)) => {
            auth_page(&pool, false, form.email, Some(e.to_string())).await
        }
        Err(e) => Err(e.into()),
    }
}

async fn totp_page(pool: &MySqlPool, challenge: String, error: Option<String>) -> PageResult {
    let failed = error.is_some();
    let mut res = render(AuthPage {
        instance: settings::load(pool).await?.instance_name,
        register: false,
        register_allowed: false,
        email: String::new(),
        error,
        challenge: Some(challenge),
        sso_label: None,
    })?;
    if failed {
        *res.status_mut() = StatusCode::BAD_REQUEST;
    }
    Ok(res)
}

#[derive(Deserialize)]
pub struct TotpForm {
    challenge: String,
    code: String,
}

pub async fn login_totp(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    limiter: Data<LoginLimiter>,
    form: web::Form<TotpForm>,
) -> PageResult {
    same_origin(&req)?;
    let form = form.into_inner();
    match auth::complete_totp(&req, &pool, &limiter, &form.challenge, &form.code).await {
        Ok((user, token)) => Ok(logged_in(&user, &token)),
        Err(ApiError::BadRequest(msg)) if msg == "invalid code" => {
            totp_page(&pool, form.challenge, Some(msg)).await
        }
        Err(e @ (ApiError::BadRequest(_) | ApiError::TooManyRequests)) => {
            auth_page(&pool, false, String::new(), Some(e.to_string())).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn register_page(pool: Data<MySqlPool>) -> PageResult {
    if !users::register_allowed() {
        return Err(ApiError::NotFound.into());
    }
    auth_page(&pool, true, String::new(), None).await
}

pub async fn register_submit(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    limiter: Data<LoginLimiter>,
    form: web::Form<AuthForm>,
) -> PageResult {
    same_origin(&req)?;
    if !users::register_allowed() {
        return Err(ApiError::NotFound.into());
    }
    let form = form.into_inner();
    if form.confirm.as_deref() != Some(form.password.as_str()) {
        return auth_page(
            &pool,
            true,
            form.email,
            Some("passwords do not match".into()),
        )
        .await;
    }
    match users::register_member(&pool, &form.email, form.password.clone()).await {
        Ok(_) => {
            match auth::authenticate(&req, &pool, &limiter, &form.email, form.password).await? {
                auth::Login::Session(user, token) => Ok(logged_in(&user, &token)),
                auth::Login::NeedsTotp(_) => Ok(redirect("/login")),
            }
        }
        Err(e @ (ApiError::BadRequest(_) | ApiError::Conflict(_))) => {
            auth_page(&pool, true, form.email, Some(e.to_string())).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn logout(req: HttpRequest, pool: Data<MySqlPool>) -> PageResult {
    same_origin(&req)?;
    auth::revoke(&req, &pool).await?;
    Ok(HttpResponse::SeeOther()
        .insert_header((header::LOCATION, "/login"))
        .cookie(auth::session_cookie("", CookieDuration::ZERO))
        .finish())
}

#[derive(Deserialize)]
pub struct SavedQuery {
    pub saved: Option<u8>,
}

// ---------- Admin : vue d'ensemble & liste ----------

struct AdminApp {
    id: u64,
    name: String,
    group: String,
    url: String,
    status: String,
    uptime: String,
    uptime_tone: &'static str,
    latency: String,
    spark: String,
    last_iso: String,
    last_human: String,
}

async fn admin_apps(pool: &MySqlPool, group: Option<u64>) -> Result<Vec<AdminApp>, sqlx::Error> {
    let apps = load_apps(pool).await?;
    let day = window_stats(pool, 24).await?;
    let sparks = spark_points(pool).await?;
    Ok(apps
        .into_iter()
        .filter(|a| group.is_none() || a.group_id == group)
        .map(|a| {
            let d = day.get(&a.id);
            let p = d.and_then(|d| svg::pct(d.up, d.total));
            AdminApp {
                id: a.id,
                group: a.group_name.unwrap_or_else(|| "—".into()),
                url: a.url,
                status: if a.enabled { a.status } else { "paused".into() },
                uptime: svg::fmt_pct(p),
                uptime_tone: svg::tone(p),
                latency: latency_label(d.and_then(|d| d.avg_latency)),
                spark: sparks
                    .get(&a.id)
                    .map(|p| svg::sparkline(p))
                    .unwrap_or_default(),
                last_iso: a.last_checked_at.map(iso).unwrap_or_default(),
                last_human: a.last_checked_at.map_or_else(|| "never".into(), human),
                name: a.name,
            }
        })
        .collect())
}

pub struct Stat {
    pub label: &'static str,
    pub value: String,
    pub hint: String,
    pub tone: &'static str,
}

struct Failure {
    app_id: u64,
    app: String,
    at_iso: String,
    at_human: String,
    error: String,
    error_full: String,
    count: usize,
}

#[derive(sqlx::FromRow)]
struct FailureRow {
    app_id: u64,
    name: String,
    checked_at: DateTime<Utc>,
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "admin_overview.html")]
struct Overview {
    shell: Shell,
    stats: Vec<Stat>,
    failures: Vec<Failure>,
    apps: Vec<AdminApp>,
    reorder: bool,
}

pub async fn overview(PageViewer(user): PageViewer, pool: Data<MySqlPool>) -> PageResult {
    let apps = admin_apps(&pool, None).await?;
    let day = window_stats(&pool, 24).await?;
    let (up, total) = day
        .values()
        .fold((0, 0), |(u, t), d| (u + d.up, t + d.total));
    let lat: Vec<i64> = day.values().filter_map(|d| d.avg_latency).collect();
    let uptime = svg::pct(up, total);
    let count = |s: &str| apps.iter().filter(|a| a.status == s).count();

    let failures: Vec<FailureRow> = sqlx::query_as(
        "SELECT c.app_id, a.name, c.checked_at, c.error FROM checks c JOIN apps a ON a.id = c.app_id
         WHERE c.status = 'down' ORDER BY c.checked_at DESC LIMIT 200",
    )
    .fetch_all(pool.get_ref())
    .await?;

    render(Overview {
        reorder: false,
        shell: shell(&pool, &user, "overview").await?,
        stats: vec![
            Stat {
                label: "Apps",
                value: apps.len().to_string(),
                hint: format!("{} paused", count("paused")),
                tone: "none",
            },
            Stat {
                label: "Up",
                value: count("up").to_string(),
                hint: "operational".into(),
                tone: "up",
            },
            Stat {
                label: "Down",
                value: count("down").to_string(),
                hint: "failing now".into(),
                tone: if count("down") > 0 { "down" } else { "none" },
            },
            Stat {
                label: "Uptime 24h",
                value: svg::fmt_pct(uptime),
                hint: plural(total, "check", "checks"),
                tone: svg::tone(uptime),
            },
            Stat {
                label: "Latency 24h",
                value: latency_label(
                    (!lat.is_empty()).then(|| lat.iter().sum::<i64>() / lat.len() as i64),
                ),
                hint: "average".into(),
                tone: "none",
            },
        ],
        failures: {
            // Échecs consécutifs d'une même app pour la même cause : une ligne, avec le compte.
            let mut out: Vec<Failure> = Vec::new();
            for f in failures {
                let full = f.error.unwrap_or_default();
                let error = crate::monitors::readable_error(&full);
                let full_list = out.len() == 8;
                match out.last_mut() {
                    Some(last) if last.app_id == f.app_id && last.error == error => last.count += 1,
                    _ if full_list => break,
                    _ => out.push(Failure { app_id: f.app_id, app: f.name, at_iso: iso(f.checked_at), at_human: human(f.checked_at), error, error_full: full, count: 1 }),
                }
            }
            out
        },
        apps,
    })
}

struct GroupChip {
    id: u64,
    name: String,
    active: bool,
    count: i64,
}

#[derive(Template)]
#[template(path = "admin_apps.html")]
struct AppsPage {
    shell: Shell,
    all_active: bool,
    total: i64,
    chips: Vec<GroupChip>,
    apps: Vec<AdminApp>,
    /// Glisser-déposer actif : liste complète (pas de filtre) et droit d'édition.
    reorder: bool,
}

#[derive(Deserialize)]
pub struct AppsQuery {
    group: Option<u64>,
}

async fn group_list(pool: &MySqlPool) -> Result<Vec<(u64, String)>, sqlx::Error> {
    sqlx::query_as("SELECT id, name FROM app_groups ORDER BY name")
        .fetch_all(pool)
        .await
}

pub async fn apps_list(
    PageViewer(user): PageViewer,
    pool: Data<MySqlPool>,
    q: web::Query<AppsQuery>,
) -> PageResult {
    let counts: Vec<(Option<u64>, i64)> = sqlx::query_as("SELECT group_id, COUNT(*) FROM apps GROUP BY group_id")
        .fetch_all(pool.get_ref())
        .await?;
    let count_of = |g: u64| counts.iter().find(|(id, _)| *id == Some(g)).map_or(0, |c| c.1);
    render(AppsPage {
        reorder: q.group.is_none() && auth::level(&user.role) >= 2,
        shell: shell(&pool, &user, "apps").await?,
        all_active: q.group.is_none(),
        total: counts.iter().map(|c| c.1).sum(),
        chips: group_list(&pool)
            .await?
            .into_iter()
            .map(|(id, name)| GroupChip {
                count: count_of(id),
                id,
                name,
                active: q.group == Some(id),
            })
            .collect(),
        apps: admin_apps(&pool, q.group).await?,
    })
}

// ---------- Admin : détail d'une app ----------

pub struct CheckRow {
    pub status: String,
    pub http_status: String,
    pub latency: String,
    pub error: String,
    pub error_full: String,
    /// Nombre de checks consécutifs identiques regroupés dans cette ligne.
    pub count: usize,
    pub at_iso: String,
    pub at_human: String,
}

/// Un check à afficher : (statut, valeur affichée, latence, erreur brute, date).
pub type CheckItem = (String, String, Option<u32>, Option<String>, DateTime<Utc>);

/// Regroupe les checks consécutifs identiques (statut, valeur, erreur), du plus récent au plus ancien.
pub fn group_checks(items: Vec<CheckItem>, max_rows: usize) -> Vec<CheckRow> {
    // (premier check du groupe = le plus récent, compte, latence min, latence max)
    let mut rows: Vec<(CheckItem, usize, Option<u32>, Option<u32>)> = Vec::new();
    for it in items {
        if let Some((head, n, lo, hi)) = rows.last_mut()
            && head.0 == it.0 && head.1 == it.1 && head.3 == it.3 {
                *n += 1;
                if let Some(l) = it.2 {
                    *lo = Some(lo.map_or(l, |x| x.min(l)));
                    *hi = Some(hi.map_or(l, |x| x.max(l)));
                }
                continue;
            }
        if rows.len() == max_rows {
            break;
        }
        let lat = it.2;
        rows.push((it, 1, lat, lat));
    }
    rows.into_iter()
        .map(|((status, value, _, error, at), count, lo, hi)| CheckRow {
            latency: match (lo, hi) {
                (Some(lo), Some(hi)) if lo != hi => format!("{lo}–{hi} ms"),
                (_, hi) => latency_label(hi.map(i64::from)),
            },
            error: error.as_deref().map(crate::monitors::readable_error).unwrap_or_default(),
            error_full: error.unwrap_or_default(),
            count,
            http_status: value,
            at_iso: iso(at),
            at_human: human(at),
            status,
        })
        .collect()
}

#[derive(sqlx::FromRow)]
struct CheckDb {
    checked_at: DateTime<Utc>,
    status: String,
    http_status: Option<u16>,
    latency_ms: Option<u32>,
    metric: Option<f64>,
    error: Option<String>,
}

/// Valeur principale d'un check selon le type : code HTTP, perte ping, jours de certificat.
fn check_value(kind: &str, c: &CheckDb) -> String {
    match (kind, c.http_status, c.metric) {
        (_, Some(code), _) => code.to_string(),
        ("ping", _, Some(m)) => format!("{m:.0}% loss"),
        ("tls", _, Some(m)) => format!("{m:.0} d"),
        _ => "—".into(),
    }
}

#[derive(Template)]
#[template(path = "admin_app.html")]
struct AppDetail {
    shell: Shell,
    app: apps::App,
    group: String,
    status: String,
    stats: Vec<Stat>,
    gauge: String,
    uptime_30: String,
    chart: String,
    chart_window: String,
    dots: String,
    checks: Vec<CheckRow>,
    channels: Vec<(u64, String, String)>,
    open_alert: Option<u64>,
    open_incident: Option<(u64, String)>,
    /// URL de push complète (heartbeat, éditeurs seulement).
    push_url: Option<String>,
    sla_target: String,
    /// Dernier résultat par emplacement (apps vérifiées depuis plusieurs endroits).
    locations: Vec<crate::probes::LocationRow>,
    cert_days: Option<i64>,
}

async fn app_window(
    pool: &MySqlPool,
    id: u64,
    hours: i64,
) -> Result<(Option<f64>, Option<i64>), sqlx::Error> {
    let stats = window_stats(pool, hours).await?;
    let s = stats.get(&id);
    Ok((
        s.and_then(|s| svg::pct(s.up, s.total)),
        s.and_then(|s| s.avg_latency),
    ))
}

pub async fn app_detail(
    PageViewer(user): PageViewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    let id = id.into_inner();
    let app = apps::fetch_app(&pool, id).await?;
    let group = match app.group_id {
        Some(g) => {
            sqlx::query_scalar("SELECT name FROM app_groups WHERE id = ?")
                .bind(g)
                .fetch_one(pool.get_ref())
                .await?
        }
        None => "—".to_owned(),
    };

    let (u24, l24) = app_window(&pool, id, 24).await?;
    let (u7, _) = app_window(&pool, id, 24 * 7).await?;
    let (u30, _) = app_window(&pool, id, 24 * 30).await?;

    let to = Utc::now();
    let from = to - Duration::hours(24);
    let day: Vec<CheckDb> = sqlx::query_as(
        "SELECT checked_at, CAST(status AS CHAR) AS status, http_status, latency_ms, metric, error
         FROM checks WHERE app_id = ? AND checked_at >= ? ORDER BY checked_at",
    )
    .bind(id)
    .bind(from)
    .fetch_all(pool.get_ref())
    .await?;
    let points: Vec<_> = day
        .iter()
        .map(|c| (c.checked_at, c.latency_ms, c.status != "down"))
        .collect();
    // Fenêtre resserrée sur les données réelles (30 min minimum) pour une app récente.
    let chart_from = day.first().map_or(from, |c| {
        c.checked_at.min(to - Duration::minutes(30)).max(from)
    });
    let span = to - chart_from;
    let chart_window = if span >= Duration::hours(23) {
        "Last 24h".to_owned()
    } else if span >= Duration::hours(1) {
        format!("Last {}h", (span.num_minutes() + 59) / 60)
    } else {
        format!("Last {} min", span.num_minutes().max(1))
    };
    let last: Vec<&str> = day.iter().rev().take(120).rev().map(|c| c.status.as_str()).collect();

    let recent: Vec<CheckDb> = sqlx::query_as(
        "SELECT checked_at, CAST(status AS CHAR) AS status, http_status, latency_ms, metric, error
         FROM checks WHERE app_id = ? ORDER BY checked_at DESC LIMIT 500",
    )
    .bind(id)
    .fetch_all(pool.get_ref())
    .await?;

    let channels = crate::channels::routed_to(&pool, id).await?;
    let open_alert: Option<u64> = sqlx::query_scalar(
        "SELECT id FROM alerts WHERE app_id = ? AND resolved_at IS NULL LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool.get_ref())
    .await?;
    let open_incident: Option<(u64, String)> = sqlx::query_as(
        "SELECT i.id, i.title FROM incidents i JOIN incident_apps ia ON ia.incident_id = i.id
         WHERE ia.app_id = ? AND i.status <> 'resolved' ORDER BY i.id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool.get_ref())
    .await?;
    let sh = shell(&pool, &user, "apps").await?;
    let cfg = app.config();
    let push_url = (app.check_type == "heartbeat" && sh.can_edit)
        .then_some(cfg.push_token.as_ref())
        .flatten()
        .map(|t| {
            let path = format!("/push/{t}");
            crate::channels::public_link(&path).unwrap_or(path)
        });
    let cert_days = app.cert_expires_at.map(|e| (e - Utc::now()).num_days());
    let fourth = match app.check_type.as_str() {
        "http" => Stat {
            label: "Expect",
            value: cfg.accepted.clone().unwrap_or_else(|| app.expected_status.to_string()),
            hint: format!("{} · every {}s", cfg.method.as_deref().unwrap_or("GET"), app.interval_seconds),
            tone: "none",
        },
        "tls" => Stat {
            label: "Certificate",
            value: cert_days.map_or("—".into(), |d| plural(d, "day", "days")),
            hint: app.cert_expires_at.map(|e| format!("expires {}", e.format("%Y-%m-%d"))).unwrap_or_default(),
            tone: match cert_days {
                Some(d) if d < 0 => "down",
                Some(d) if d < cfg.warn_days() => "warn",
                Some(_) => "up",
                None => "none",
            },
        },
        "ping" => Stat {
            label: "Packet loss",
            value: day.last().and_then(|c| c.metric).map_or("—".into(), |m| format!("{m:.0}%")),
            hint: format!("{} every {}s", plural(i64::from(cfg.count.unwrap_or(3)), "ping", "pings"), app.interval_seconds),
            tone: "none",
        },
        "dns" => Stat {
            label: "Record",
            value: cfg.record_type.clone().unwrap_or_else(|| "A".into()),
            hint: cfg.resolver.clone().map_or("system resolver".into(), |r| format!("via {r}")),
            tone: "none",
        },
        "tcp" => Stat {
            label: "Port",
            value: app.url.rsplit(':').next().unwrap_or("—").to_owned(),
            hint: format!("every {}s · timeout {}s", app.interval_seconds, app.timeout_seconds),
            tone: "none",
        },
        _ => Stat {
            label: "Last push",
            value: app.last_push_at.map_or("never".into(), human),
            hint: format!("expected every {}s + {}s grace", app.interval_seconds, cfg.grace()),
            tone: "none",
        },
    };
    let kind = app.check_type.clone();
    let sla_target = crate::settings::load(&pool).await?.sla_target;
    render(AppDetail {
        locations: crate::probes::locations(&pool, id).await?,
        sla_target: format!("{sla_target}"),
        push_url,
        cert_days,
        channels,
        open_alert,
        open_incident,
        shell: sh,
        status: if app.enabled {
            app.status.clone()
        } else {
            "paused".into()
        },
        group,
        stats: vec![
            Stat {
                label: "Uptime 24h",
                value: svg::fmt_pct(u24),
                hint: String::new(),
                tone: svg::tone(u24),
            },
            Stat {
                label: "Uptime 7d",
                value: svg::fmt_pct(u7),
                hint: String::new(),
                tone: svg::tone(u7),
            },
            Stat {
                label: "Latency 24h",
                value: latency_label(l24),
                hint: "average".into(),
                tone: "none",
            },
            fourth,
        ],
        gauge: svg::gauge(u30),
        uptime_30: svg::fmt_pct(u30),
        chart: svg::latency_chart(&points, chart_from, to),
        chart_window,
        dots: svg::dots(&last),
        checks: group_checks(
            recent
                .into_iter()
                .map(|c| (c.status.clone(), check_value(&kind, &c), c.latency_ms, c.error.clone(), c.checked_at))
                .collect(),
            40,
        ),
        app,
    })
}

// ---------- Admin : formulaire d'app ----------

struct GroupOpt {
    id: u64,
    name: String,
    selected: bool,
}

/// Champs du formulaire : tous en texte, le type choisi décide lesquels comptent.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AppForm {
    name: String,
    public_name: String,
    description: String,
    public: Option<String>,
    check_type: String,
    url: String,
    group_id: String,
    expected_status: String,
    interval_seconds: String,
    timeout_seconds: String,
    retries: String,
    degraded_ms: String,
    alert_after: String,
    auto_incident: String,
    enabled: Option<String>,
    // HTTP
    method: String,
    headers: String,
    body: String,
    auth: String,
    auth_user: String,
    auth_secret: String,
    accepted: String,
    no_redirects: Option<String>,
    ignore_tls: Option<String>,
    keyword: String,
    keyword_absent: Option<String>,
    regex: String,
    json_path: String,
    json_expected: String,
    cert_warn_days: String,
    // Ping, DNS, heartbeat
    count: String,
    record_type: String,
    resolver: String,
    expected: String,
    alert_on_change: Option<String>,
    grace_seconds: String,
    // Emplacements : le serveur, et des sondes cochées en `probe_<id>`.
    local_check: Option<String>,
    quorum: String,
    #[serde(flatten)]
    extra: HashMap<String, String>,
}

fn some(v: &str) -> Option<String> {
    Some(v.trim().to_owned()).filter(|v| !v.is_empty())
}

impl AppForm {
    fn from_app(a: apps::App) -> Self {
        let c = a.config();
        let n = |v: Option<u32>| v.map(|v| v.to_string()).unwrap_or_default();
        let on = |b: Option<bool>| b.unwrap_or(false).then(|| "on".to_owned());
        Self {
            name: a.name.clone(),
            public_name: a.public_name.clone().unwrap_or_default(),
            description: a.description.clone().unwrap_or_default(),
            public: a.public.then(|| "on".into()),
            check_type: a.check_type.clone(),
            url: a.url.clone(),
            group_id: a.group_id.map(|g| g.to_string()).unwrap_or_default(),
            expected_status: a.expected_status.to_string(),
            interval_seconds: a.interval_seconds.to_string(),
            timeout_seconds: a.timeout_seconds.to_string(),
            retries: a.retries.to_string(),
            degraded_ms: if a.degraded_ms > 0 { a.degraded_ms.to_string() } else { String::new() },
            alert_after: a.alert_after.to_string(),
            auto_incident: a.auto_incident.clone(),
            enabled: a.enabled.then(|| "on".into()),
            method: c.method.clone().unwrap_or_else(|| "GET".into()),
            headers: c.headers.clone().unwrap_or_default(),
            body: c.body.clone().unwrap_or_default(),
            auth: c.auth.clone().unwrap_or_else(|| "none".into()),
            auth_user: c.auth_user.clone().unwrap_or_default(),
            auth_secret: if c.auth_secret.is_some() { crate::monitors::MASK.into() } else { String::new() },
            accepted: c.accepted.clone().unwrap_or_default(),
            no_redirects: c.follow_redirects.map(|f| !f).and_then(|b| on(Some(b))),
            ignore_tls: on(c.ignore_tls),
            keyword: c.keyword.clone().unwrap_or_default(),
            keyword_absent: on(c.keyword_absent),
            regex: c.regex.clone().unwrap_or_default(),
            json_path: c.json_path.clone().unwrap_or_default(),
            json_expected: c.json_expected.clone().unwrap_or_default(),
            cert_warn_days: n(c.cert_warn_days),
            count: n(c.count.map(u32::from)),
            record_type: c.record_type.clone().unwrap_or_else(|| "A".into()),
            resolver: c.resolver.clone().unwrap_or_default(),
            expected: c.expected.clone().unwrap_or_default(),
            alert_on_change: on(c.alert_on_change),
            grace_seconds: n(c.grace_seconds),
            local_check: a.local_check.then(|| "on".to_owned()),
            quorum: a.quorum.to_string(),
            extra: HashMap::new(),
        }
    }

    async fn check_locations(&self, pool: &MySqlPool) -> Result<(), ApiError> {
        if self.check_type == "heartbeat" {
            return Ok(());
        }
        crate::probes::check_locations(pool, self.local_check.is_some(), &self.probe_ids(), self.quorum.trim().parse().unwrap_or(0)).await
    }

    fn probe_ids(&self) -> Vec<u64> {
        self.extra.keys().filter_map(|k| k.strip_prefix("probe_")?.parse().ok()).collect()
    }

    /// Enregistre les emplacements (sauf heartbeat : rien à vérifier, il est poussé).
    async fn save_locations(&self, pool: &MySqlPool, id: u64) -> Result<(), ApiError> {
        if self.check_type == "heartbeat" {
            return Ok(());
        }
        let quorum = self.quorum.trim().parse::<u8>().unwrap_or(0);
        crate::probes::set_locations(pool, id, self.local_check.is_some(), &self.probe_ids(), quorum).await
    }

    fn config(&self) -> Result<crate::monitors::Config, ApiError> {
        let num = |v: &str, field: &str| -> Result<Option<u32>, ApiError> {
            match v.trim() {
                "" => Ok(None),
                t => t
                    .parse()
                    .map(Some)
                    .map_err(|_| ApiError::BadRequest(format!("{field} must be a number"))),
            }
        };
        Ok(crate::monitors::Config {
            method: some(&self.method),
            headers: some(&self.headers),
            body: some(&self.body),
            auth: some(&self.auth),
            auth_user: some(&self.auth_user),
            auth_secret: some(&self.auth_secret),
            accepted: some(&self.accepted),
            follow_redirects: Some(self.no_redirects.is_none()),
            ignore_tls: Some(self.ignore_tls.is_some()),
            keyword: some(&self.keyword),
            keyword_absent: Some(self.keyword_absent.is_some()),
            regex: some(&self.regex),
            json_path: some(&self.json_path),
            json_expected: some(&self.json_expected),
            cert_warn_days: num(&self.cert_warn_days, "certificate warning")?,
            count: num(&self.count, "ping count")?
                .map(|c| u8::try_from(c).unwrap_or(u8::MAX)),
            record_type: some(&self.record_type),
            resolver: some(&self.resolver),
            expected: some(&self.expected),
            alert_on_change: Some(self.alert_on_change.is_some()),
            grace_seconds: num(&self.grace_seconds, "grace period")?,
            push_token: None,
        })
    }
}

#[derive(Template)]
#[template(path = "admin_app_form.html")]
struct AppFormPage {
    shell: Shell,
    managed: Option<String>,
    kinds: &'static [crate::monitors::Kind],
    methods: &'static [&'static str],
    record_types: &'static [&'static str],
    target_label: &'static str,
    target_placeholder: &'static str,
    /// (id, nom, cochée) des sondes ; vide = section masquée (le serveur seul).
    probes: Vec<(u64, String, bool)>,
    edit_id: Option<u64>,
    f: AppForm,
    enabled: bool,
    groups: Vec<GroupOpt>,
    error: Option<String>,
}

impl AppForm {
    fn parse(&self, existing: Option<&crate::monitors::Config>) -> Result<AppFields, ApiError> {
        let num = |v: &str, field: &str| {
            v.trim()
                .parse::<u32>()
                .map_err(|_| ApiError::BadRequest(format!("{field} must be a number")))
        };
        let expected = num(&self.expected_status, "expected status")?;
        AppFields {
            group_id: match self.group_id.as_str() {
                "" => None,
                g => Some(
                    g.parse()
                        .map_err(|_| ApiError::BadRequest("invalid group".into()))?,
                ),
            },
            name: self.name.clone(),
            public_name: Some(self.public_name.clone()),
            description: Some(self.description.clone()),
            public: self.public.is_some(),
            enabled: self.enabled.is_some(),
            check_type: self.check_type.clone(),
            url: self.url.clone(),
            config: self.config()?,
            retries: u8::try_from(num(&self.retries, "retries")?)
                .map_err(|_| ApiError::BadRequest("retries must be 0 to 5".into()))?,
            degraded_ms: match self.degraded_ms.trim() {
                "" => 0,
                v => num(v, "degraded threshold")?,
            },
            expected_status: u16::try_from(expected)
                .map_err(|_| ApiError::BadRequest("invalid expected status".into()))?,
            interval_seconds: num(&self.interval_seconds, "interval")?,
            timeout_seconds: num(&self.timeout_seconds, "timeout")?,
            alert_after: u8::try_from(num(&self.alert_after, "alert after")?)
                .map_err(|_| ApiError::BadRequest("alert after must be 1 to 20".into()))?,
            auto_incident: self.auto_incident.clone(),
        }
        .validate(existing)
    }
}

async fn app_form_page(
    pool: &MySqlPool,
    user: &AuthUser,
    edit_id: Option<u64>,
    f: AppForm,
    error: Option<String>,
) -> PageResult {
    let selected = f.group_id.parse::<u64>().ok();
    let kind = crate::monitors::kind(&f.check_type).unwrap_or(&crate::monitors::KINDS[0]);
    let managed = match edit_id {
        Some(id) => sqlx::query_scalar("SELECT source FROM apps WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .flatten(),
        None => None,
    };
    let page = AppFormPage {
        shell: shell(pool, user, "apps").await?,
        managed,
        kinds: crate::monitors::KINDS,
        methods: crate::monitors::METHODS,
        record_types: crate::monitors::RECORD_TYPES,
        target_label: kind.target_label,
        target_placeholder: kind.target_placeholder,
        probes: {
            let picked = f.probe_ids();
            crate::probes::all(pool).await?.into_iter().map(|(id, n)| (id, n, picked.contains(&id))).collect()
        },
        edit_id,
        enabled: f.enabled.is_some(),
        groups: group_list(pool)
            .await?
            .into_iter()
            .map(|(id, name)| GroupOpt {
                id,
                name,
                selected: selected == Some(id),
            })
            .collect(),
        f,
        error,
    };
    let status = if page.error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    let mut res = render(page)?;
    *res.status_mut() = status;
    Ok(res)
}

#[derive(Deserialize)]
pub struct NewAppQuery {
    group: Option<u64>,
}

pub async fn app_new(
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    q: web::Query<NewAppQuery>,
) -> PageResult {
    let f = AppForm {
        group_id: q.group.map(|g| g.to_string()).unwrap_or_default(),
        check_type: "http".into(),
        method: "GET".into(),
        auth: "none".into(),
        record_type: "A".into(),
        retries: "0".into(),
        expected_status: "200".into(),
        interval_seconds: "60".into(),
        timeout_seconds: "10".into(),
        alert_after: "2".into(),
        auto_incident: "off".into(),
        public: Some("on".into()),
        enabled: Some("on".into()),
        local_check: Some("on".into()),
        quorum: "0".into(),
        ..Default::default()
    };
    app_form_page(&pool, &user, None, f, None).await
}

pub async fn app_create(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    form: web::Form<AppForm>,
) -> PageResult {
    same_origin(&req)?;
    let f = form.into_inner();
    let result = match f.parse(None) {
        Ok(fields) => match apps::insert_app(pool.get_ref(), &fields).await {
            Ok(id) => match f.save_locations(&pool, id).await {
                Ok(()) => Ok(id),
                Err(e) => {
                    apps::remove_app(&pool, id).await?;
                    Err(e)
                }
            },
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    };
    match result {
        Ok(id) => Ok(redirect(&format!("/admin/apps/{id}"))),
        Err(ApiError::BadRequest(msg) | ApiError::Conflict(msg)) => {
            app_form_page(&pool, &user, None, f, Some(msg)).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn app_edit(
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    let id = id.into_inner();
    let mut f = AppForm::from_app(apps::fetch_app(&pool, id).await?);
    for p in crate::probes::probe_ids(&pool, id).await? {
        f.extra.insert(format!("probe_{p}"), "on".into());
    }
    app_form_page(&pool, &user, Some(id), f, None).await
}

pub async fn app_update(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    form: web::Form<AppForm>,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    let existing = apps::fetch_app(&pool, id).await?.config();
    let f = form.into_inner();
    let result = match f.parse(Some(&existing)) {
        Ok(fields) => match f.check_locations(&pool).await {
            Ok(()) => match apps::save_app(&pool, id, &fields).await {
                Ok(()) => f.save_locations(&pool, id).await,
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => Ok(redirect(&format!("/admin/apps/{id}"))),
        Err(ApiError::BadRequest(msg) | ApiError::Conflict(msg)) => {
            app_form_page(&pool, &user, Some(id), f, Some(msg)).await
        }
        Err(e) => Err(e.into()),
    }
}

/// « Check now » : le résultat apparaît en tête de l'historique au retour sur la page.
pub async fn app_check_now(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    if apps::fetch_app(&pool, id).await?.enabled {
        crate::checker::check_now(&pool, id).await?;
    }
    Ok(redirect(&format!("/admin/apps/{id}")))
}

#[derive(Deserialize)]
pub struct TestQuery {
    id: Option<u64>,
}

/// « Test » du formulaire : exécute le check avec les valeurs saisies, sans rien enregistrer.
pub async fn app_test(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    q: web::Query<TestQuery>,
    form: web::Form<AppForm>,
) -> Result<HttpResponse, PageError> {
    same_origin(&req)?;
    let existing = match q.id {
        Some(id) => Some(apps::fetch_app(&pool, id).await?),
        None => None,
    };
    let fields = match form.parse(existing.as_ref().map(apps::App::config).as_ref()) {
        Ok(f) => f,
        Err(ApiError::BadRequest(m)) => return Ok(HttpResponse::Ok().json(serde_json::json!({ "status": "invalid", "error": m }))),
        Err(e) => return Err(e.into()),
    };
    if fields.check_type == "heartbeat" {
        return Ok(HttpResponse::Ok().json(serde_json::json!({ "status": "info", "error": "A heartbeat waits for your job to call its push URL: there is nothing to test from here." })));
    }
    let out = crate::checker::test(&fields, existing.as_ref().and_then(|a| a.dns_last.as_deref())).await;
    Ok(HttpResponse::Ok().json(out.to_json()))
}

pub async fn app_toggle(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    let res =
        sqlx::query("UPDATE apps SET enabled = NOT enabled, next_check_at = NOW(3) WHERE id = ?")
            .bind(id)
            .execute(pool.get_ref())
            .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::NotFound.into());
    }
    Ok(redirect(&format!("/admin/apps/{id}")))
}

pub async fn app_delete(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    apps::remove_app(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/apps"))
}

// ---------- Admin : groupes ----------

#[derive(sqlx::FromRow)]
struct GroupRow {
    id: u64,
    name: String,
    apps: i64,
    collapsed: bool,
    created_at: DateTime<Utc>,
}

#[derive(Template)]
#[template(path = "admin_groups.html")]
struct GroupsPage {
    shell: Shell,
    groups: Vec<GroupRow>,
    error: Option<String>,
}

async fn groups_page(pool: &MySqlPool, user: &AuthUser, error: Option<String>) -> PageResult {
    let groups = sqlx::query_as(
        "SELECT g.id, g.name, COUNT(a.id) AS apps, g.collapsed, g.created_at
         FROM app_groups g LEFT JOIN apps a ON a.group_id = g.id GROUP BY g.id ORDER BY g.sort_order, g.name",
    )
    .fetch_all(pool)
    .await?;
    let page = GroupsPage {
        shell: shell(pool, user, "groups").await?,
        groups,
        error,
    };
    let status = if page.error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    let mut res = render(page)?;
    *res.status_mut() = status;
    Ok(res)
}

pub async fn groups(PageViewer(user): PageViewer, pool: Data<MySqlPool>) -> PageResult {
    groups_page(&pool, &user, None).await
}

#[derive(Deserialize)]
pub struct NameForm {
    name: String,
}

fn group_result(r: Result<(), ApiError>) -> Result<Option<String>, PageError> {
    match r {
        Ok(()) => Ok(None),
        Err(ApiError::Conflict(_)) => Ok(Some("a group with this name already exists".into())),
        Err(ApiError::BadRequest(m)) => Ok(Some(m)),
        Err(e) => Err(e.into()),
    }
}

pub async fn group_create(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    form: web::Form<NameForm>,
) -> PageResult {
    same_origin(&req)?;
    match group_result(apps::insert_group(&pool, &form.name).await.map(|_| ()))? {
        None => Ok(redirect("/admin/groups")),
        err => groups_page(&pool, &user, err).await,
    }
}

pub async fn group_rename(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    form: web::Form<NameForm>,
) -> PageResult {
    same_origin(&req)?;
    match group_result(apps::rename_group(&pool, id.into_inner(), &form.name).await)? {
        None => Ok(redirect("/admin/groups")),
        err => groups_page(&pool, &user, err).await,
    }
}

pub async fn group_delete(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    apps::remove_group(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/groups"))
}

// ---------- Assets ----------

pub async fn asset(path: web::Path<String>) -> HttpResponse {
    let (body, ctype): (&'static str, &str) = match path.as_str() {
        "app.css" => (include_str!("../assets/app.css"), "text/css; charset=utf-8"),
        "app.js" => (
            include_str!("../assets/app.js"),
            "text/javascript; charset=utf-8",
        ),
        "logo.svg" => {
            // Servi seul (favicon), le SVG n'hérite d'aucune couleur : gris lisible sur les deux thèmes.
            return HttpResponse::Ok()
                .content_type("image/svg+xml")
                .insert_header((header::CACHE_CONTROL, "no-cache"))
                .body(include_str!("../templates/logo.svg").replace("currentColor", "#8b8b94"));
        }
        _ => return HttpResponse::NotFound().finish(),
    };
    HttpResponse::Ok()
        .content_type(ctype)
        .insert_header((header::CACHE_CONTROL, "no-cache"))
        .body(body)
}

#[cfg(test)]
mod group_tests {
    use super::*;

    #[test]
    fn consecutive_identical_checks_are_grouped() {
        let t = Utc::now();
        let it = |s: &str, v: &str, l: Option<u32>, e: Option<&str>| (s.to_string(), v.to_string(), l, e.map(str::to_owned), t);
        let rows = group_checks(
            vec![it("up", "200", Some(60), None), it("up", "200", Some(380), None), it("up", "200", Some(58), None), it("down", "—", None, Some("connection refused")), it("up", "200", Some(70), None)],
            10,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].count, rows[0].latency.as_str()), (3, "58–380 ms"));
        assert_eq!(rows[1].error, "Connection refused");
        assert_eq!(rows[2].count, 1);
        assert_eq!(group_checks(vec![it("up", "200", Some(1), None), it("down", "—", None, None)], 1).len(), 1, "max rows");
    }
}

#[cfg(test)]
mod tests {
    use super::group_status;

    #[test]
    fn group_status_reflects_worst_case() {
        assert_eq!(group_status(["up", "up"].into_iter()), "up");
        assert_eq!(group_status(["up", "down"].into_iter()), "warn");
        assert_eq!(group_status(["down"].into_iter()), "down");
        assert_eq!(group_status(["up", "degraded"].into_iter()), "warn");
        assert_eq!(group_status(["unknown"].into_iter()), "none");
        assert_eq!(group_status([].into_iter()), "none");
    }
}
