//! Pages admin de la plateforme : compte (tokens, 2FA), utilisateurs, audit, maintenances,
// Les templates comparent des littéraux de boucle via .to_string() (askama les type en &&str).
#![allow(clippy::cmp_owned)]
//! astreintes, rapports SLA, sauvegarde, réglages et ordre d'affichage.
use actix_multipart::Multipart;
use actix_web::{
    HttpRequest, HttpResponse,
    http::StatusCode,
    web::{self, Bytes, Data},
};
use askama::Template;
use chrono::{Duration, NaiveDate, Utc};
use futures_util::StreamExt;
use serde::Deserialize;
use sqlx::MySqlPool;

use crate::auth::{self, AuthUser, level};
use crate::error::ApiError;
use crate::maintenance;
use crate::oncall;
use crate::ops;
use crate::pages::{
    PageAdmin, PageEditor, PageError, PageResult, PageUser, PageViewer, SavedQuery, Shell, human,
    iso, redirect, render, same_origin, shell,
};
use crate::settings::{self, Settings};
use crate::tokens;
use crate::totp;
use crate::users;

fn with_error(res: PageResult, failed: bool) -> PageResult {
    let mut res = res?;
    if failed {
        *res.status_mut() = StatusCode::BAD_REQUEST;
    }
    Ok(res)
}

fn pairs(body: &Bytes) -> Result<Vec<(String, String)>, PageError> {
    serde_urlencoded::from_bytes(body)
        .map_err(|e| PageError(ApiError::BadRequest(format!("invalid form: {e}"))))
}

fn get<'a>(p: &'a [(String, String)], k: &str) -> &'a str {
    p.iter()
        .find(|(key, _)| key == k)
        .map_or("", |(_, v)| v.as_str())
}

fn ids(p: &[(String, String)], k: &str) -> Vec<u64> {
    p.iter()
        .filter(|(key, _)| key == k)
        .filter_map(|(_, v)| v.parse().ok())
        .collect()
}

// ---------- Compte : mot de passe, tokens, 2FA ----------

struct TokenRow {
    id: u64,
    name: String,
    prefix: String,
    scope: String,
    expires: String,
    last_used: String,
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage {
    shell: Shell,
    role: String,
    totp_enabled: bool,
    enroll_secret: Option<String>,
    enroll_qr: String,
    tokens: Vec<TokenRow>,
    new_token: Option<String>,
    can_write_tokens: bool,
    notice: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
struct AccountExtras {
    enroll_secret: Option<String>,
    new_token: Option<String>,
    notice: Option<String>,
    error: Option<String>,
}

async fn account_page(pool: &MySqlPool, user: &AuthUser, x: AccountExtras) -> PageResult {
    let totp_enabled: bool = sqlx::query_scalar("SELECT totp_enabled FROM users WHERE id = ?")
        .bind(user.id)
        .fetch_one(pool)
        .await?;
    let instance = settings::load(pool).await?.instance_name;
    let enroll_qr = x
        .enroll_secret
        .as_deref()
        .map(|s| totp::qr_svg(&totp::otpauth_uri(&instance, &user.email, s)))
        .unwrap_or_default();
    let failed = x.error.is_some();
    with_error(
        render(AccountPage {
            shell: shell(pool, user, "account").await?,
            role: user.role.clone(),
            totp_enabled,
            enroll_qr,
            enroll_secret: x.enroll_secret,
            tokens: tokens::list(pool, user.id)
                .await?
                .into_iter()
                .map(|t| TokenRow {
                    id: t.id,
                    name: t.name,
                    prefix: t.prefix,
                    scope: t.scope,
                    expires: t
                        .expires_at
                        .map_or_else(|| "never".into(), |d| d.format("%Y-%m-%d").to_string()),
                    last_used: t.last_used_at.map_or_else(|| "never".into(), human),
                })
                .collect(),
            new_token: x.new_token,
            can_write_tokens: level(&user.role) >= 2,
            notice: x.notice,
            error: x.error,
        }),
        failed,
    )
}

pub async fn account(
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    q: web::Query<SavedQuery>,
) -> PageResult {
    let notice = q
        .saved
        .map(|_| "Password changed. Your other sessions were signed out.".to_owned());
    account_page(
        &pool,
        &user,
        AccountExtras {
            notice,
            ..Default::default()
        },
    )
    .await
}

pub async fn account_password(
    req: HttpRequest,
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    let result = if get(&p, "new_password") != get(&p, "confirm") {
        Err(ApiError::BadRequest("new passwords do not match".into()))
    } else {
        auth::update_password(
            &req,
            &pool,
            user.id,
            get(&p, "current_password").to_owned(),
            get(&p, "new_password").to_owned(),
        )
        .await
    };
    match result {
        Ok(()) => Ok(redirect("/account?saved=1")),
        Err(ApiError::BadRequest(m)) => {
            account_page(
                &pool,
                &user,
                AccountExtras {
                    error: Some(m),
                    ..Default::default()
                },
            )
            .await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn token_create(
    req: HttpRequest,
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    if level(&user.role) < 1 {
        return Err(ApiError::Forbidden.into());
    }
    let p = pairs(&body)?;
    let days: u32 = get(&p, "days").parse().unwrap_or(90);
    match tokens::create(&pool, &user, get(&p, "name"), get(&p, "scope"), days).await {
        Ok(t) => {
            account_page(
                &pool,
                &user,
                AccountExtras {
                    new_token: Some(t),
                    ..Default::default()
                },
            )
            .await
        }
        Err(ApiError::BadRequest(m)) => {
            account_page(
                &pool,
                &user,
                AccountExtras {
                    error: Some(m),
                    ..Default::default()
                },
            )
            .await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn token_delete(
    req: HttpRequest,
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    tokens::revoke(&pool, &user, id.into_inner()).await?;
    Ok(redirect("/account"))
}

pub async fn totp_start(
    req: HttpRequest,
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
) -> PageResult {
    same_origin(&req)?;
    let secret = totp::begin_enroll(&pool, user.id).await?;
    account_page(
        &pool,
        &user,
        AccountExtras {
            enroll_secret: Some(secret),
            ..Default::default()
        },
    )
    .await
}

pub async fn totp_confirm(
    req: HttpRequest,
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    match totp::confirm_enroll(&pool, user.id, get(&p, "code")).await {
        Ok(()) => {
            account_page(
                &pool,
                &user,
                AccountExtras {
                    notice: Some("Two-factor authentication is on.".into()),
                    ..Default::default()
                },
            )
            .await
        }
        Err(ApiError::BadRequest(m)) => {
            let secret = totp::stored_secret(&pool, user.id).await?;
            account_page(
                &pool,
                &user,
                AccountExtras {
                    enroll_secret: secret,
                    error: Some(m),
                    ..Default::default()
                },
            )
            .await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn totp_disable(
    req: HttpRequest,
    PageUser(user): PageUser,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    match totp::disable(&pool, user.id, Some(get(&p, "code"))).await {
        Ok(()) => {
            account_page(
                &pool,
                &user,
                AccountExtras {
                    notice: Some("Two-factor authentication is off.".into()),
                    ..Default::default()
                },
            )
            .await
        }
        Err(ApiError::BadRequest(m)) => {
            account_page(
                &pool,
                &user,
                AccountExtras {
                    error: Some(m),
                    ..Default::default()
                },
            )
            .await
        }
        Err(e) => Err(e.into()),
    }
}

// ---------- Utilisateurs ----------

#[derive(Template)]
#[template(path = "admin_users.html")]
struct UsersPage {
    shell: Shell,
    me: u64,
    users: Vec<users::UserInfo>,
    created: Option<(String, String)>,
    error: Option<String>,
}

async fn users_page(
    pool: &MySqlPool,
    user: &AuthUser,
    created: Option<(String, String)>,
    error: Option<String>,
) -> PageResult {
    let failed = error.is_some();
    with_error(
        render(UsersPage {
            shell: shell(pool, user, "users").await?,
            me: user.id,
            users: users::list(pool).await?,
            created,
            error,
        }),
        failed,
    )
}

pub async fn users_list(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
    users_page(&pool, &user, None, None).await
}

pub async fn user_create(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    match users::create(&pool, get(&p, "email"), get(&p, "role")).await {
        Ok((_, password)) => {
            users_page(
                &pool,
                &user,
                Some((get(&p, "email").trim().to_lowercase(), password)),
                None,
            )
            .await
        }
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => {
            users_page(&pool, &user, None, Some(m)).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn user_role(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    match users::set_role(&pool, id.into_inner(), get(&p, "role")).await {
        Ok(()) => Ok(redirect("/admin/users")),
        Err(ApiError::BadRequest(m)) => users_page(&pool, &user, None, Some(m)).await,
        Err(e) => Err(e.into()),
    }
}

pub async fn user_reset_2fa(
    req: HttpRequest,
    _: PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    totp::disable(&pool, id.into_inner(), None).await?;
    Ok(redirect("/admin/users"))
}

pub async fn user_delete(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    match users::remove(&pool, id.into_inner(), user.id).await {
        Ok(()) => Ok(redirect("/admin/users")),
        Err(ApiError::BadRequest(m)) => users_page(&pool, &user, None, Some(m)).await,
        Err(e) => Err(e.into()),
    }
}

// ---------- Audit ----------

struct AuditRow {
    actor: String,
    action: String,
    target: String,
    status: u16,
    ok: bool,
    ip: String,
    at_iso: String,
    at_human: String,
}

#[derive(Template)]
#[template(path = "admin_audit.html")]
struct AuditPage {
    shell: Shell,
    rows: Vec<AuditRow>,
    next: Option<u64>,
    actor: String,
}

#[derive(Deserialize)]
pub struct AuditQuery {
    before: Option<u64>,
    actor: Option<String>,
}

pub async fn audit(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    q: web::Query<AuditQuery>,
) -> PageResult {
    let actor = q.actor.clone().filter(|a| !a.is_empty());
    let list = crate::audit::list(&pool, q.before, actor.as_deref(), 100).await?;
    let next = (list.len() == 100)
        .then(|| list.last().map(|e| e.id))
        .flatten();
    render(AuditPage {
        shell: shell(&pool, &user, "audit").await?,
        rows: list
            .into_iter()
            .map(|e| AuditRow {
                ok: e.status < 400,
                at_iso: iso(e.created_at),
                at_human: human(e.created_at),
                actor: e.actor,
                action: e.action,
                target: e.target,
                status: e.status,
                ip: e.ip.unwrap_or_default(),
            })
            .collect(),
        next,
        actor: actor.unwrap_or_default(),
    })
}

// ---------- Maintenances ----------

struct MtRow {
    id: u64,
    title: String,
    state: &'static str,
    public: bool,
    starts: String,
    ends: String,
    apps: String,
}

#[derive(Template)]
#[template(path = "admin_maintenances.html")]
struct MaintenancesPage {
    shell: Shell,
    upcoming: Vec<MtRow>,
    past: Vec<MtRow>,
}

async fn mt_rows(pool: &MySqlPool, scope: &str) -> Result<Vec<MtRow>, PageError> {
    let mut out = Vec::new();
    for m in maintenance::list(pool, scope, false).await? {
        let apps = maintenance::apps_of(pool, m.id).await?;
        out.push(MtRow {
            state: m.state(),
            starts: m.starts_at.format("%Y-%m-%d %H:%M").to_string(),
            ends: m.ends_at.format("%Y-%m-%d %H:%M").to_string(),
            apps: apps
                .into_iter()
                .map(|(_, n)| n)
                .collect::<Vec<_>>()
                .join(", "),
            id: m.id,
            title: m.title,
            public: m.public,
        });
    }
    Ok(out)
}

pub async fn maintenances(PageViewer(user): PageViewer, pool: Data<MySqlPool>) -> PageResult {
    render(MaintenancesPage {
        shell: shell(&pool, &user, "maintenance").await?,
        upcoming: mt_rows(&pool, "upcoming").await?,
        past: mt_rows(&pool, "past").await?,
    })
}

struct Pick {
    id: u64,
    name: String,
    hint: String,
    selected: bool,
}

async fn app_picks(pool: &MySqlPool, selected: &[u64]) -> Result<Vec<Pick>, sqlx::Error> {
    let apps: Vec<(u64, String, Option<String>)> =
        sqlx::query_as("SELECT a.id, a.name, g.name FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id ORDER BY a.name").fetch_all(pool).await?;
    Ok(apps
        .into_iter()
        .map(|(id, name, g)| Pick {
            selected: selected.contains(&id),
            id,
            name,
            hint: g.unwrap_or_default(),
        })
        .collect())
}

struct MtForm {
    title: String,
    message: String,
    starts: String,
    ends: String,
    public: bool,
    app_ids: Vec<u64>,
}

#[derive(Template)]
#[template(path = "admin_maintenance_form.html")]
struct MaintenanceFormPage {
    shell: Shell,
    id: Option<u64>,
    state: &'static str,
    f: MtForm,
    apps: Vec<Pick>,
    error: Option<String>,
}

async fn mt_form(
    pool: &MySqlPool,
    user: &AuthUser,
    id: Option<u64>,
    state: &'static str,
    f: MtForm,
    error: Option<String>,
) -> PageResult {
    let failed = error.is_some();
    with_error(
        render(MaintenanceFormPage {
            shell: shell(pool, user, "maintenance").await?,
            apps: app_picks(pool, &f.app_ids).await?,
            id,
            state,
            f,
            error,
        }),
        failed,
    )
}

pub async fn maintenance_new(PageEditor(user): PageEditor, pool: Data<MySqlPool>) -> PageResult {
    let start = Utc::now() + Duration::hours(1);
    let f = MtForm {
        title: String::new(),
        message: String::new(),
        starts: start.format("%Y-%m-%dT%H:00").to_string(),
        ends: (start + Duration::hours(1))
            .format("%Y-%m-%dT%H:00")
            .to_string(),
        public: true,
        app_ids: Vec::new(),
    };
    mt_form(&pool, &user, None, "scheduled", f, None).await
}

fn mt_input(
    p: &[(String, String)],
) -> Result<(MtForm, Result<maintenance::Input, ApiError>), PageError> {
    let f = MtForm {
        title: get(p, "title").to_owned(),
        message: get(p, "message").to_owned(),
        starts: get(p, "starts_at").to_owned(),
        ends: get(p, "ends_at").to_owned(),
        public: !get(p, "public").is_empty(),
        app_ids: ids(p, "apps"),
    };
    let input = (|| {
        Ok(maintenance::Input {
            title: f.title.clone(),
            message: f.message.clone(),
            starts_at: maintenance::parse_local(&f.starts)?,
            ends_at: maintenance::parse_local(&f.ends)?,
            public: f.public,
            app_ids: f.app_ids.clone(),
        })
    })();
    Ok((f, input))
}

pub async fn maintenance_create(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let (f, input) = mt_input(&pairs(&body)?)?;
    let result = match input {
        Ok(i) => maintenance::save(&pool, None, &i, user.id)
            .await
            .map(|_| ()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => Ok(redirect("/admin/maintenance")),
        Err(ApiError::BadRequest(m)) => mt_form(&pool, &user, None, "scheduled", f, Some(m)).await,
        Err(e) => Err(e.into()),
    }
}

pub async fn maintenance_edit(
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    let m = maintenance::fetch(&pool, id.into_inner()).await?;
    let f = MtForm {
        title: m.title.clone(),
        message: m.message.clone(),
        starts: m.starts_at.format("%Y-%m-%dT%H:%M").to_string(),
        ends: m.ends_at.format("%Y-%m-%dT%H:%M").to_string(),
        public: m.public,
        app_ids: maintenance::apps_of(&pool, m.id)
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect(),
    };
    mt_form(&pool, &user, Some(m.id), m.state(), f, None).await
}

pub async fn maintenance_update(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    let state = maintenance::fetch(&pool, id).await?.state();
    let (f, input) = mt_input(&pairs(&body)?)?;
    let result = match input {
        Ok(i) => maintenance::save(&pool, Some(id), &i, user.id)
            .await
            .map(|_| ()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => Ok(redirect("/admin/maintenance")),
        Err(ApiError::BadRequest(m)) => mt_form(&pool, &user, Some(id), state, f, Some(m)).await,
        Err(e) => Err(e.into()),
    }
}

pub async fn maintenance_end(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    maintenance::end_now(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/maintenance"))
}

pub async fn maintenance_delete(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    maintenance::remove(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/maintenance"))
}

// ---------- Astreintes ----------

struct SchedCard {
    view: oncall::ScheduleView,
    /// Utilisateurs pas encore membres, pour les ajouter.
    others: Vec<(u64, String)>,
}

#[derive(Template)]
#[template(path = "admin_oncall.html")]
struct OncallPage {
    shell: Shell,
    schedules: Vec<SchedCard>,
    users: Vec<(u64, String)>,
    error: Option<String>,
}

async fn oncall_page(pool: &MySqlPool, user: &AuthUser, error: Option<String>) -> PageResult {
    let mut conn = pool.acquire().await?;
    let schedules = oncall::views(&mut conn).await?;
    let users: Vec<(u64, String)> = sqlx::query_as(
        "SELECT id, email FROM users WHERE role IN ('admin', 'editor', 'viewer') ORDER BY email",
    )
    .fetch_all(pool)
    .await?;
    let failed = error.is_some();
    let schedules = schedules
        .into_iter()
        .map(|view| SchedCard {
            others: users
                .iter()
                .filter(|u| !view.members.contains(u))
                .cloned()
                .collect(),
            view,
        })
        .collect();
    with_error(
        render(OncallPage {
            shell: shell(pool, user, "oncall").await?,
            schedules,
            users,
            error,
        }),
        failed,
    )
}

pub async fn oncall_list(PageViewer(user): PageViewer, pool: Data<MySqlPool>) -> PageResult {
    oncall_page(&pool, &user, None).await
}

fn oncall_input(p: &[(String, String)]) -> Result<oncall::Input, ApiError> {
    Ok(oncall::Input {
        name: get(p, "name").to_owned(),
        rotation_days: get(p, "rotation_days")
            .parse()
            .map_err(|_| ApiError::BadRequest("rotation must be a number of days".into()))?,
        starts_on: NaiveDate::parse_from_str(get(p, "starts_on"), "%Y-%m-%d")
            .map_err(|_| ApiError::BadRequest("invalid start date".into()))?,
        member_ids: ids(p, "members"),
    })
}

pub async fn oncall_create(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    let result = match oncall_input(&p) {
        Ok(i) => oncall::save(&pool, None, &i).await.map(|_| ()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => Ok(redirect("/admin/oncall")),
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => {
            oncall_page(&pool, &user, Some(m)).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn oncall_update(
    req: HttpRequest,
    PageEditor(user): PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    let result = match oncall_input(&p) {
        Ok(i) => oncall::save(&pool, Some(id.into_inner()), &i)
            .await
            .map(|_| ()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => Ok(redirect("/admin/oncall")),
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => {
            oncall_page(&pool, &user, Some(m)).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn oncall_delete(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    oncall::remove(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/oncall"))
}

// ---------- Rapports SLA ----------

#[derive(Template)]
#[template(path = "admin_reports.html")]
struct ReportsPage {
    shell: Shell,
    month: String,
    prev: String,
    next: Option<String>,
    target: f64,
    rows: Vec<ops::ReportRow>,
    met: usize,
    measured: usize,
}

pub async fn reports(
    PageViewer(user): PageViewer,
    pool: Data<MySqlPool>,
    q: web::Query<ops::MonthQuery>,
) -> Result<HttpResponse, PageError> {
    let month = q.month.clone().unwrap_or_else(ops::current_month);
    let (start, end) = ops::month_bounds(&month)?;
    let (rows, target) = ops::report(&pool, &month).await?;
    if q.format.as_deref() == Some("csv") {
        return Ok(HttpResponse::Ok()
            .content_type("text/csv; charset=utf-8")
            .insert_header((
                "Content-Disposition",
                format!("attachment; filename=\"nines-sla-{month}.csv\""),
            ))
            .body(ops::report_csv(&rows, target)));
    }
    let prev = (start - Duration::days(1)).format("%Y-%m").to_string();
    let next = (end <= Utc::now().date_naive()).then(|| end.format("%Y-%m").to_string());
    let measured = rows.iter().filter(|r| r.uptime.is_some()).count();
    let met = rows.iter().filter(|r| r.met == Some(true)).count();
    render(ReportsPage {
        shell: shell(&pool, &user, "reports").await?,
        month,
        prev,
        next,
        target,
        rows,
        met,
        measured,
    })
}

// ---------- Sauvegarde ----------

#[derive(Template)]
#[template(path = "admin_backup.html")]
struct BackupPage {
    shell: Shell,
    result: Option<String>,
    error: Option<String>,
}

pub async fn backup(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
    render(BackupPage {
        shell: shell(&pool, &user, "backup").await?,
        result: None,
        error: None,
    })
}

pub async fn backup_download(
    _: PageAdmin,
    pool: Data<MySqlPool>,
) -> Result<HttpResponse, PageError> {
    Ok(ops::backup_response(&ops::export(&pool).await?))
}

pub async fn backup_import(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    mut form: Multipart,
) -> PageResult {
    same_origin(&req)?;
    let mut data = Vec::new();
    while let Some(field) = form.next().await {
        let mut field =
            field.map_err(|e| PageError(ApiError::BadRequest(format!("upload failed: {e}"))))?;
        while let Some(chunk) = field.next().await {
            let chunk = chunk
                .map_err(|e| PageError(ApiError::BadRequest(format!("upload failed: {e}"))))?;
            if data.len() + chunk.len() > 20 * 1024 * 1024 {
                return Err(ApiError::BadRequest("backup file too large".into()).into());
            }
            data.extend_from_slice(&chunk);
        }
    }
    let parsed: Result<serde_json::Value, _> = serde_json::from_slice(&data);
    let outcome = match parsed {
        Ok(v) => ops::import(&pool, &v).await,
        Err(e) => Err(ApiError::BadRequest(format!("invalid JSON: {e}"))),
    };
    let (result, error) = match outcome {
        Ok(created) => {
            let summary: Vec<String> = created
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| format!("{v} {}", k.replace('_', " ")))
                .collect();
            (
                Some(if summary.is_empty() {
                    "Nothing new to import.".into()
                } else {
                    format!("Imported {}.", summary.join(", "))
                }),
                None,
            )
        }
        Err(ApiError::BadRequest(m)) => (None, Some(m)),
        Err(e) => return Err(e.into()),
    };
    let failed = error.is_some();
    with_error(
        render(BackupPage {
            shell: shell(&pool, &user, "backup").await?,
            result,
            error,
        }),
        failed,
    )
}

// ---------- Réglages de l'instance ----------

#[derive(Template)]
#[template(path = "admin_settings.html")]
struct SettingsPage {
    shell: Shell,
    s: Settings,
    saved: bool,
    error: Option<String>,
    sso: bool,
    metrics: bool,
}

fn settings_page_of(shell: Shell, s: Settings, saved: bool, error: Option<String>) -> SettingsPage {
    SettingsPage {
        shell,
        s,
        saved,
        error,
        sso: crate::oidc::config().is_some(),
        metrics: std::env::var("METRICS_TOKEN").is_ok_and(|t| t.len() >= 16),
    }
}

pub async fn settings_page(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    q: web::Query<SavedQuery>,
) -> PageResult {
    let s = settings::load(&pool).await?;
    render(settings_page_of(
        shell(&pool, &user, "settings").await?,
        s,
        q.saved.is_some(),
        None,
    ))
}

pub async fn settings_save(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let p = pairs(&body)?;
    let form = Settings {
        instance_name: get(&p, "instance_name").to_owned(),
        retention_days: get(&p, "retention_days").parse().unwrap_or(0),
        remind_every_minutes: get(&p, "remind_every_minutes").parse().unwrap_or(0),
        sla_target: get(&p, "sla_target").parse().unwrap_or(0.0),
    };
    match form.clone().validate() {
        Ok(s) => {
            settings::save(&pool, &s).await?;
            Ok(redirect("/admin/settings?saved=1"))
        }
        Err(ApiError::BadRequest(m)) => with_error(
            render(settings_page_of(
                shell(&pool, &user, "settings").await?,
                form,
                false,
                Some(m),
            )),
            true,
        ),
        Err(e) => Err(e.into()),
    }
}

// ---------- Ordre d'affichage ----------

#[derive(Deserialize)]
pub struct Order {
    ids: Vec<u64>,
}

/// Réordonne des apps ou des groupes (glisser-déposer) : `{ "ids": [3, 1, 2] }`.
pub async fn reorder(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    what: web::Path<String>,
    body: web::Json<Order>,
) -> Result<HttpResponse, PageError> {
    same_origin(&req)?;
    let table = match what.as_str() {
        "apps" => "UPDATE apps SET sort_order = ? WHERE id = ?",
        "groups" => "UPDATE app_groups SET sort_order = ? WHERE id = ?",
        _ => return Err(ApiError::NotFound.into()),
    };
    if body.ids.len() > 5000 {
        return Err(ApiError::BadRequest("too many items".into()).into());
    }
    let mut tx = pool.begin().await?;
    for (pos, id) in body.ids.iter().enumerate() {
        sqlx::query(table)
            .bind(pos as i64)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(HttpResponse::NoContent().finish())
}

pub async fn group_collapse(
    req: HttpRequest,
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    sqlx::query("UPDATE app_groups SET collapsed = NOT collapsed WHERE id = ?")
        .bind(id.into_inner())
        .execute(pool.get_ref())
        .await?;
    Ok(redirect("/admin/groups"))
}
