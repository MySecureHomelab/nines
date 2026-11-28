//! Pages HTML rendues côté serveur (askama, échappement automatique).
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
use crate::auth::{self, Admin, AuthUser, LoginLimiter};
use crate::error::ApiError;
use crate::settings::{self, BACKGROUNDS, Settings};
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
            ApiError::Forbidden => redirect("/account"),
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
pub struct PageUser(AuthUser);

impl FromRequest for PageUser {
    type Error = PageError;
    type Future = Pin<Box<dyn Future<Output = Result<Self, PageError>>>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let fut = AuthUser::from_request(req, payload);
        Box::pin(async move { fut.await.map(PageUser).map_err(PageError) })
    }
}

/// Admin connecté ; un member est renvoyé vers /account.
pub struct PageAdmin(pub AuthUser);

impl FromRequest for PageAdmin {
    type Error = PageError;
    type Future = Pin<Box<dyn Future<Output = Result<Self, PageError>>>>;

    fn from_request(req: &HttpRequest, payload: &mut Payload) -> Self::Future {
        let fut = Admin::from_request(req, payload);
        Box::pin(async move { fut.await.map(|a| PageAdmin(a.0)).map_err(PageError) })
    }
}

/// Données communes au layout de l'espace connecté.
pub struct Shell {
    pub instance: String,
    pub email: String,
    pub is_admin: bool,
    pub nav: &'static str,
    pub active_alerts: i64,
    pub open_incidents: i64,
}

pub async fn shell(
    pool: &MySqlPool,
    user: &AuthUser,
    nav: &'static str,
) -> Result<Shell, PageError> {
    let (active_alerts, open_incidents): (i64, i64) = if user.role == "admin" {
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
        is_admin: user.role == "admin",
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

// ---------- Requêtes de stats ----------

#[derive(sqlx::FromRow)]
struct AppRow {
    id: u64,
    group_id: Option<u64>,
    group_name: Option<String>,
    name: String,
    url: String,
    enabled: bool,
    status: String,
    last_checked_at: Option<DateTime<Utc>>,
}

async fn load_apps(pool: &MySqlPool) -> Result<Vec<AppRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id, a.group_id, g.name AS group_name, a.name, a.url, a.enabled,
                CAST(a.status AS CHAR) AS status, a.last_checked_at
         FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id
         ORDER BY g.name IS NULL, g.name, a.name",
    )
    .fetch_all(pool)
    .await
}

#[derive(sqlx::FromRow)]
struct WindowStat {
    app_id: u64,
    up: i64,
    total: i64,
    avg_latency: Option<i64>,
}

/// Uptime et latence moyenne par app sur les `hours` dernières heures.
async fn window_stats(
    pool: &MySqlPool,
    hours: i64,
) -> Result<HashMap<u64, WindowStat>, sqlx::Error> {
    let rows: Vec<WindowStat> = sqlx::query_as(
        "SELECT app_id, CAST(SUM(status = 'up') AS SIGNED) AS up, COUNT(*) AS total,
                CAST(ROUND(AVG(latency_ms)) AS SIGNED) AS avg_latency
         FROM checks WHERE checked_at >= NOW() - INTERVAL ? HOUR GROUP BY app_id",
    )
    .bind(hours)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.app_id, r)).collect())
}

#[derive(sqlx::FromRow)]
struct DayBucket {
    app_id: u64,
    day: NaiveDate,
    up: i64,
    total: i64,
}

/// Uptime par jour (UTC) sur les `days` derniers jours, par app.
// ponytail: agrège la table brute à chaque affichage ; table de rollup journalière quand l'historique grossit.
async fn daily_uptime(
    pool: &MySqlPool,
    days: i64,
) -> Result<HashMap<u64, HashMap<NaiveDate, f64>>, sqlx::Error> {
    let rows: Vec<DayBucket> = sqlx::query_as(
        "SELECT app_id, DATE(checked_at) AS day, CAST(SUM(status = 'up') AS SIGNED) AS up, COUNT(*) AS total
         FROM checks WHERE checked_at >= UTC_DATE() - INTERVAL ? DAY GROUP BY app_id, day",
    )
    .bind(days - 1)
    .fetch_all(pool)
    .await?;
    let mut map: HashMap<u64, HashMap<NaiveDate, f64>> = HashMap::new();
    for r in rows {
        if let Some(p) = svg::pct(r.up, r.total) {
            map.entry(r.app_id).or_default().insert(r.day, p);
        }
    }
    Ok(map)
}

fn day_series(
    days: i64,
    per_day: Option<&HashMap<NaiveDate, f64>>,
) -> Vec<(NaiveDate, Option<f64>)> {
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
            .push((r.latency_ms, r.status == "up"));
    }
    Ok(map)
}

// ---------- Page publique ----------

struct PubApp {
    name: String,
    status: String,
    uptime: String,
    bars: String,
}

struct PubGroup {
    name: String,
    status: &'static str,
    apps: Vec<PubApp>,
}

#[derive(Template)]
#[template(path = "public.html")]
struct PublicPage {
    s: Settings,
    banner: &'static str,
    banner_text: &'static str,
    gauge: String,
    uptime_30: String,
    avg_latency: String,
    apps_up: usize,
    apps_total: usize,
    groups: Vec<PubGroup>,
    updated: String,
    updated_iso: String,
    active_incidents: Vec<crate::pages_incidents::IncidentCard>,
    recent_incidents: Vec<crate::pages_incidents::IncidentCard>,
}

const PUBLIC_DAYS: i64 = 90;

fn group_status<'a>(statuses: impl Iterator<Item = &'a str>) -> &'static str {
    let (mut any_down, mut any_up) = (false, false);
    for s in statuses {
        any_down |= s == "down";
        any_up |= s == "up";
    }
    match (any_down, any_up) {
        (true, true) => "warn",
        (true, false) => "down",
        (false, true) => "up",
        _ => "none",
    }
}

pub async fn public(pool: Data<MySqlPool>) -> PageResult {
    let s = settings::load(&pool).await?;
    // Les apps en pause ne sont pas affichées publiquement ; l'URL n'est jamais exposée.
    let apps: Vec<AppRow> = load_apps(&pool)
        .await?
        .into_iter()
        .filter(|a| a.enabled)
        .collect();
    let daily = daily_uptime(&pool, PUBLIC_DAYS).await?;
    let month = window_stats(&pool, 24 * 30).await?;
    let day = window_stats(&pool, 24).await?;

    let mut groups: Vec<PubGroup> = Vec::new();
    for a in &apps {
        let name = a.group_name.clone().unwrap_or_else(|| "Services".into());
        if groups.last().is_none_or(|g| g.name != name) {
            groups.push(PubGroup {
                name,
                status: "none",
                apps: Vec::new(),
            });
        }
        let m = month.get(&a.id);
        groups.last_mut().unwrap().apps.push(PubApp {
            name: a.name.clone(),
            status: a.status.clone(),
            uptime: svg::fmt_pct(m.and_then(|m| svg::pct(m.up, m.total))),
            bars: svg::uptime_bars(&day_series(PUBLIC_DAYS, daily.get(&a.id))),
        });
    }
    for g in &mut groups {
        g.status = group_status(g.apps.iter().map(|a| a.status.as_str()));
    }

    let ids: Vec<u64> = apps.iter().map(|a| a.id).collect();
    let (up, total) = month
        .values()
        .filter(|m| ids.contains(&m.app_id))
        .fold((0, 0), |(u, t), m| (u + m.up, t + m.total));
    let lat: Vec<i64> = day
        .values()
        .filter(|d| ids.contains(&d.app_id))
        .filter_map(|d| d.avg_latency)
        .collect();
    let uptime = svg::pct(up, total);
    let apps_up = apps.iter().filter(|a| a.status == "up").count();
    let (banner, banner_text) = match group_status(apps.iter().map(|a| a.status.as_str())) {
        "up" => ("up", "All systems operational"),
        "warn" => ("warn", "Partial outage"),
        "down" => ("down", "Major outage"),
        _ => ("none", "Awaiting first checks"),
    };
    let (active_incidents, recent_incidents) =
        crate::pages_incidents::public_summary(&pool).await?;
    let now = Utc::now();
    render(PublicPage {
        active_incidents,
        recent_incidents,
        s,
        banner,
        banner_text,
        gauge: svg::gauge(uptime),
        uptime_30: svg::fmt_pct(uptime),
        avg_latency: latency_label(
            (!lat.is_empty()).then(|| lat.iter().sum::<i64>() / lat.len() as i64),
        ),
        apps_up,
        apps_total: apps.len(),
        groups,
        updated: human(now),
        updated_iso: iso(now),
    })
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
}

#[derive(Deserialize)]
pub struct AuthForm {
    email: String,
    password: String,
    confirm: Option<String>,
}

fn home_for(user: &AuthUser) -> &'static str {
    if user.role == "admin" {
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
        Ok((user, token)) => Ok(logged_in(&user, &token)),
        Err(e @ (ApiError::BadRequest(_) | ApiError::TooManyRequests)) => {
            auth_page(&pool, false, form.email, Some(e.to_string())).await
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
            let (user, token) =
                auth::authenticate(&req, &pool, &limiter, &form.email, form.password).await?;
            Ok(logged_in(&user, &token))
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

// ---------- Compte ----------

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage {
    shell: Shell,
    role: String,
    saved: bool,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct SavedQuery {
    saved: Option<u8>,
}

pub async fn account(
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    q: web::Query<SavedQuery>,
) -> PageResult {
    render(AccountPage {
        shell: shell(&pool, &user, "account").await?,
        role: user.role,
        saved: q.saved.is_some(),
        error: None,
    })
}

#[derive(Deserialize)]
pub struct PasswordForm {
    current_password: String,
    new_password: String,
    confirm: String,
}

pub async fn account_password(
    req: HttpRequest,
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    form: web::Form<PasswordForm>,
) -> PageResult {
    same_origin(&req)?;
    let form = form.into_inner();
    let result = if form.new_password != form.confirm {
        Err(ApiError::BadRequest("new passwords do not match".into()))
    } else {
        auth::update_password(
            &req,
            &pool,
            user.id,
            form.current_password,
            form.new_password,
        )
        .await
    };
    match result {
        Ok(()) => Ok(redirect("/account?saved=1")),
        Err(ApiError::BadRequest(msg)) => {
            let mut res = render(AccountPage {
                shell: shell(&pool, &user, "account").await?,
                role: user.role,
                saved: false,
                error: Some(msg),
            })?;
            *res.status_mut() = StatusCode::BAD_REQUEST;
            Ok(res)
        }
        Err(e) => Err(e.into()),
    }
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
}

pub async fn overview(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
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
         WHERE c.status = 'down' ORDER BY c.checked_at DESC LIMIT 8",
    )
    .fetch_all(pool.get_ref())
    .await?;

    render(Overview {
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
                hint: format!("{total} checks"),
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
        failures: failures
            .into_iter()
            .map(|f| Failure {
                app_id: f.app_id,
                app: f.name,
                at_iso: iso(f.checked_at),
                at_human: human(f.checked_at),
                error: f.error.unwrap_or_default(),
            })
            .collect(),
        apps,
    })
}

struct GroupChip {
    id: u64,
    name: String,
    active: bool,
}

#[derive(Template)]
#[template(path = "admin_apps.html")]
struct AppsPage {
    shell: Shell,
    all_active: bool,
    chips: Vec<GroupChip>,
    apps: Vec<AdminApp>,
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
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    q: web::Query<AppsQuery>,
) -> PageResult {
    render(AppsPage {
        shell: shell(&pool, &user, "apps").await?,
        all_active: q.group.is_none(),
        chips: group_list(&pool)
            .await?
            .into_iter()
            .map(|(id, name)| GroupChip {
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
    pub at_iso: String,
    pub at_human: String,
}

#[derive(sqlx::FromRow)]
struct CheckDb {
    checked_at: DateTime<Utc>,
    status: String,
    http_status: Option<u16>,
    latency_ms: Option<u32>,
    error: Option<String>,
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
    PageAdmin(user): PageAdmin,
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
        "SELECT checked_at, CAST(status AS CHAR) AS status, http_status, latency_ms, error
         FROM checks WHERE app_id = ? AND checked_at >= ? ORDER BY checked_at",
    )
    .bind(id)
    .bind(from)
    .fetch_all(pool.get_ref())
    .await?;
    let points: Vec<_> = day
        .iter()
        .map(|c| (c.checked_at, c.latency_ms, c.status == "up"))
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
    let last: Vec<bool> = day
        .iter()
        .rev()
        .take(90)
        .rev()
        .map(|c| c.status == "up")
        .collect();

    let recent: Vec<CheckDb> = sqlx::query_as(
        "SELECT checked_at, CAST(status AS CHAR) AS status, http_status, latency_ms, error
         FROM checks WHERE app_id = ? ORDER BY checked_at DESC LIMIT 50",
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
    render(AppDetail {
        channels,
        open_alert,
        open_incident,
        shell: shell(&pool, &user, "apps").await?,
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
            Stat {
                label: "Expect",
                value: app.expected_status.to_string(),
                hint: format!(
                    "every {}s · timeout {}s",
                    app.interval_seconds, app.timeout_seconds
                ),
                tone: "none",
            },
        ],
        gauge: svg::gauge(u30),
        uptime_30: svg::fmt_pct(u30),
        chart: svg::latency_chart(&points, chart_from, to),
        chart_window,
        dots: svg::dots(&last),
        checks: recent
            .into_iter()
            .map(|c| CheckRow {
                http_status: c
                    .http_status
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "—".into()),
                latency: latency_label(c.latency_ms.map(i64::from)),
                error: c.error.unwrap_or_default(),
                at_iso: iso(c.checked_at),
                at_human: human(c.checked_at),
                status: c.status,
            })
            .collect(),
        app,
    })
}

// ---------- Admin : formulaire d'app ----------

struct GroupOpt {
    id: u64,
    name: String,
    selected: bool,
}

#[derive(Deserialize, Default)]
pub struct AppForm {
    name: String,
    url: String,
    group_id: String,
    expected_status: String,
    interval_seconds: String,
    timeout_seconds: String,
    alert_after: String,
    auto_incident: String,
    enabled: Option<String>,
}

#[derive(Template)]
#[template(path = "admin_app_form.html")]
struct AppFormPage {
    shell: Shell,
    edit_id: Option<u64>,
    f: AppForm,
    enabled: bool,
    groups: Vec<GroupOpt>,
    error: Option<String>,
}

impl AppForm {
    fn parse(&self) -> Result<AppFields, ApiError> {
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
            enabled: self.enabled.is_some(),
            url: self.url.clone(),
            expected_status: u16::try_from(expected)
                .map_err(|_| ApiError::BadRequest("invalid expected status".into()))?,
            interval_seconds: num(&self.interval_seconds, "interval")?,
            timeout_seconds: num(&self.timeout_seconds, "timeout")?,
            alert_after: u8::try_from(num(&self.alert_after, "alert after")?)
                .map_err(|_| ApiError::BadRequest("alert after must be 1 to 20".into()))?,
            auto_incident: self.auto_incident.clone(),
        }
        .validate()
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
    let page = AppFormPage {
        shell: shell(pool, user, "apps").await?,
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
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    q: web::Query<NewAppQuery>,
) -> PageResult {
    let f = AppForm {
        group_id: q.group.map(|g| g.to_string()).unwrap_or_default(),
        expected_status: "200".into(),
        interval_seconds: "60".into(),
        timeout_seconds: "10".into(),
        alert_after: "2".into(),
        auto_incident: "off".into(),
        enabled: Some("on".into()),
        ..Default::default()
    };
    app_form_page(&pool, &user, None, f, None).await
}

pub async fn app_create(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    form: web::Form<AppForm>,
) -> PageResult {
    same_origin(&req)?;
    let f = form.into_inner();
    let result = match f.parse() {
        Ok(fields) => apps::insert_app(&pool, &fields).await,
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
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    let id = id.into_inner();
    let a = apps::fetch_app(&pool, id).await?;
    let f = AppForm {
        name: a.name,
        url: a.url,
        group_id: a.group_id.map(|g| g.to_string()).unwrap_or_default(),
        expected_status: a.expected_status.to_string(),
        interval_seconds: a.interval_seconds.to_string(),
        timeout_seconds: a.timeout_seconds.to_string(),
        alert_after: a.alert_after.to_string(),
        auto_incident: a.auto_incident,
        enabled: a.enabled.then(|| "on".into()),
    };
    app_form_page(&pool, &user, Some(id), f, None).await
}

pub async fn app_update(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    form: web::Form<AppForm>,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    apps::fetch_app(&pool, id).await?;
    let f = form.into_inner();
    let result = match f.parse() {
        Ok(fields) => apps::save_app(&pool, id, &fields).await,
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

pub async fn app_toggle(
    req: HttpRequest,
    _: PageAdmin,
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
    _: PageAdmin,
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
        "SELECT g.id, g.name, COUNT(a.id) AS apps, g.created_at
         FROM app_groups g LEFT JOIN apps a ON a.group_id = g.id GROUP BY g.id ORDER BY g.name",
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

pub async fn groups(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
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
    PageAdmin(user): PageAdmin,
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
    PageAdmin(user): PageAdmin,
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
    _: PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    apps::remove_group(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/groups"))
}

// ---------- Admin : réglages ----------

struct BgOpt {
    key: &'static str,
    label: &'static str,
    selected: bool,
}

#[derive(Template)]
#[template(path = "admin_settings.html")]
struct SettingsPage {
    shell: Shell,
    s: Settings,
    backgrounds: Vec<BgOpt>,
    saved: bool,
    error: Option<String>,
}

fn bg_opts(selected: &str) -> Vec<BgOpt> {
    BACKGROUNDS
        .iter()
        .map(|(key, label)| BgOpt {
            key,
            label,
            selected: *key == selected,
        })
        .collect()
}

pub async fn settings_page(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    q: web::Query<SavedQuery>,
) -> PageResult {
    let s = settings::load(&pool).await?;
    render(SettingsPage {
        shell: shell(&pool, &user, "settings").await?,
        backgrounds: bg_opts(&s.background),
        s,
        saved: q.saved.is_some(),
        error: None,
    })
}

pub async fn settings_save(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    form: web::Form<Settings>,
) -> PageResult {
    same_origin(&req)?;
    let form = form.into_inner();
    match form.clone().validate() {
        Ok(s) => {
            settings::save(&pool, &s).await?;
            Ok(redirect("/admin/settings?saved=1"))
        }
        Err(ApiError::BadRequest(msg)) => {
            let mut res = render(SettingsPage {
                shell: shell(&pool, &user, "settings").await?,
                backgrounds: bg_opts(&form.background),
                s: form,
                saved: false,
                error: Some(msg),
            })?;
            *res.status_mut() = StatusCode::BAD_REQUEST;
            Ok(res)
        }
        Err(e) => Err(e.into()),
    }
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
mod tests {
    use super::group_status;

    #[test]
    fn group_status_reflects_worst_case() {
        assert_eq!(group_status(["up", "up"].into_iter()), "up");
        assert_eq!(group_status(["up", "down"].into_iter()), "warn");
        assert_eq!(group_status(["down"].into_iter()), "down");
        assert_eq!(group_status(["unknown"].into_iter()), "none");
        assert_eq!(group_status([].into_iter()), "none");
    }
}
