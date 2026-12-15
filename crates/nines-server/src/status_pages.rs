//! Status pages multiples : branding, domaine, langue, affichage, et toutes les sorties publiques
//! (page, historique, détail d'incident, Atom, JSON, embed, badges).
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use actix_multipart::Multipart;
use actix_web::{
    HttpRequest, HttpResponse,
    http::{StatusCode, header},
    web::{self, Bytes, Data},
};
use askama::Template;
use chrono::Utc;
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{MySql, MySqlPool, Transaction};

use crate::error::{ApiError, ApiResult};
use crate::i18n::{LANGUAGES, tr};
use crate::incidents;
use crate::pages::{
    self, AppRow, PageAdmin, PageError, PageResult, Shell, human, iso, redirect, render,
    same_origin, shell,
};
use crate::pages_incidents::{IncidentCard, StepView, cards, step_views};
use crate::settings::BACKGROUNDS;
use crate::svg;

// ---------- Modèle ----------

#[derive(sqlx::FromRow, Clone, Serialize)]
pub struct StatusPage {
    pub id: u64,
    pub slug: String,
    pub title: String,
    pub tagline: String,
    pub background: String,
    pub domain: Option<String>,
    pub language: String,
    pub accent: String,
    pub has_logo: bool,
    pub header_links: Option<String>,
    pub footer_links: Option<String>,
    pub hide_powered: bool,
    pub show_uptime: bool,
    pub show_latency: bool,
    pub history_days: u16,
    pub timezone: String,
    pub all_apps: bool,
    pub subscriptions: bool,
    pub is_private: bool,
    pub is_default: bool,
}

macro_rules! page_select {
    ($tail:literal) => {
        concat!(
            "SELECT id, slug, title, tagline, background, domain, CAST(language AS CHAR) AS language, accent,
                    logo IS NOT NULL AS has_logo, header_links, footer_links, hide_powered, show_uptime, show_latency,
                    history_days, CAST(timezone AS CHAR) AS timezone, all_apps, subscriptions, is_private, is_default FROM status_pages ",
            $tail
        )
    };
}

#[derive(Clone, Serialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

/// Une ligne par lien : "Libellé | https://…".
pub fn parse_links(text: Option<&str>) -> Vec<Link> {
    text.unwrap_or("")
        .lines()
        .filter_map(|l| {
            let (label, url) = l.split_once('|')?;
            Some(Link {
                label: label.trim().to_owned(),
                url: url.trim().to_owned(),
            })
        })
        .filter(|l| !l.label.is_empty() && !l.url.is_empty())
        .collect()
}

pub async fn list(pool: &MySqlPool) -> ApiResult<Vec<StatusPage>> {
    Ok(
        sqlx::query_as(page_select!("ORDER BY is_default DESC, title"))
            .fetch_all(pool)
            .await?,
    )
}

pub async fn fetch(pool: &MySqlPool, id: u64) -> ApiResult<StatusPage> {
    Ok(sqlx::query_as(page_select!("WHERE id = ?"))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

pub async fn by_id(pool: &MySqlPool, id: u64) -> ApiResult<StatusPage> {
    fetch(pool, id).await
}

/// Pages qui acceptent des abonnés.
pub async fn subscribable(conn: &mut sqlx::MySqlConnection) -> Result<Vec<StatusPage>, sqlx::Error> {
    sqlx::query_as(page_select!("WHERE subscriptions")).fetch_all(conn).await
}

/// (id, nom public) des apps affichées par la page, pour choisir ses abonnements.
pub async fn public_apps(pool: &MySqlPool, p: &StatusPage) -> Result<Vec<(u64, String)>, sqlx::Error> {
    Ok(page_apps(pool, p).await?.into_iter().map(|a| (a.id, a.public_name.unwrap_or(a.name))).collect())
}

async fn by_slug(pool: &MySqlPool, slug: &str) -> Result<Option<StatusPage>, sqlx::Error> {
    sqlx::query_as(page_select!("WHERE slug = ?"))
        .bind(slug)
        .fetch_optional(pool)
        .await
}

async fn default_page(pool: &MySqlPool) -> Result<StatusPage, PageError> {
    let p: Option<StatusPage> =
        sqlx::query_as(page_select!("ORDER BY is_default DESC, id LIMIT 1"))
            .fetch_optional(pool)
            .await?;
    p.ok_or(PageError(ApiError::NotFound))
}

fn host_of(req: &HttpRequest) -> String {
    let info = req.connection_info();
    info.host().split(':').next().unwrap_or("").to_lowercase()
}

/// Page servie : par slug (`/s/{slug}`), sinon par domaine personnalisé (Host), sinon la page par défaut.
/// Renvoie aussi le préfixe des liens internes de la page.
pub async fn resolve(
    req: &HttpRequest,
    pool: &MySqlPool,
    slug: Option<&str>,
) -> Result<(StatusPage, String), PageError> {
    let (p, base) = resolve_any(req, pool, slug).await?;
    if p.is_private && !is_admin(req).await {
        return Err(ApiError::NotFound.into());
    }
    Ok((p, base))
}

/// Une page privée n'existe que pour un admin connecté : 404 pour tous les autres (crawlers compris).
async fn is_admin(req: &HttpRequest) -> bool {
    crate::auth::current_user(req).await.is_some_and(|u| u.role == "admin")
}

/// Même résolution que `resolve`, sans le contrôle des pages privées.
async fn resolve_any(
    req: &HttpRequest,
    pool: &MySqlPool,
    slug: Option<&str>,
) -> Result<(StatusPage, String), PageError> {
    if let Some(slug) = slug {
        let p = by_slug(pool, slug)
            .await?
            .ok_or(PageError(ApiError::NotFound))?;
        let base = format!("/s/{}", p.slug);
        return Ok((p, base));
    }
    let host = host_of(req);
    if let Some(p) = sqlx::query_as::<_, StatusPage>(page_select!("WHERE domain = ?"))
        .bind(&host)
        .fetch_optional(pool)
        .await?
    {
        return Ok((p, String::new()));
    }
    Ok((default_page(pool).await?, String::new()))
}

/// Apps visibles sur une page : publiques, actives, et sélectionnées si la page ne montre pas tout.
async fn page_apps(pool: &MySqlPool, p: &StatusPage) -> Result<Vec<AppRow>, sqlx::Error> {
    let selected: HashSet<u64> = if p.all_apps {
        HashSet::new()
    } else {
        sqlx::query_scalar("SELECT app_id FROM status_page_apps WHERE page_id = ?")
            .bind(p.id)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect()
    };
    Ok(pages::load_apps(pool)
        .await?
        .into_iter()
        .filter(|a| a.enabled && a.public && (p.all_apps || selected.contains(&a.id)))
        .collect())
}

/// Incidents publics visibles sur la page.
async fn page_incidents(
    pool: &MySqlPool,
    p: &StatusPage,
    state: &str,
    app: Option<u64>,
    limit: u32,
) -> ApiResult<Vec<incidents::Incident>> {
    let list = incidents::list(pool, state, true, app, limit).await?;
    if p.all_apps || list.is_empty() {
        return Ok(list);
    }
    // Incidents qui touchent au moins une app affichée par la page (publique, active, sélectionnée).
    let mut qb = sqlx::QueryBuilder::new(
        "SELECT DISTINCT ia.incident_id FROM incident_apps ia
         JOIN apps a ON a.id = ia.app_id AND a.enabled AND a.public
         JOIN status_page_apps s ON s.app_id = a.id AND s.page_id = ",
    );
    qb.push_bind(p.id).push(" WHERE ia.incident_id IN ");
    let ids: Vec<u64> = list.iter().map(|i| i.id).collect();
    crate::pages_incidents::push_in(&mut qb, &ids);
    let shown: HashSet<u64> = qb.build_query_scalar::<u64>().fetch_all(pool).await?.into_iter().collect();
    Ok(list.into_iter().filter(|i| shown.contains(&i.id)).collect())
}

// ---------- Habillage commun ----------

pub struct Chrome {
    pub id: u64,
    pub title: String,
    pub base: String,
    pub lang: String,
    pub has_logo: bool,
    pub header: Vec<Link>,
    pub footer: Vec<Link>,
    pub hide_powered: bool,
    pub utc: bool,
    pub subscriptions: bool,
}

impl Chrome {
    pub(crate) fn of(p: &StatusPage, base: &str) -> Self {
        Self {
            id: p.id,
            title: p.title.clone(),
            base: base.to_owned(),
            lang: p.language.clone(),
            has_logo: p.has_logo,
            header: parse_links(p.header_links.as_deref()),
            footer: parse_links(p.footer_links.as_deref()),
            hide_powered: p.hide_powered,
            subscriptions: p.subscriptions,
            utc: p.timezone == "utc",
        }
    }

    pub fn t(&self, key: &str) -> &'static str {
        tr(&self.lang, key)
    }

    pub fn home(&self) -> String {
        if self.base.is_empty() {
            "/".into()
        } else {
            self.base.clone()
        }
    }
}

// ---------- Page de statut ----------

struct PubApp {
    name: String,
    description: String,
    status: String,
    uptime: String,
    bars: String,
}

struct PubGroup {
    name: String,
    status: &'static str,
    collapsed: bool,
    apps: Vec<PubApp>,
}

pub struct MaintenanceView {
    title: String,
    message: String,
    state: &'static str,
    starts_iso: String,
    starts_human: String,
    ends_iso: String,
    ends_human: String,
    apps: Vec<String>,
}

#[derive(Template)]
#[template(path = "public.html")]
struct PublicPage {
    c: Chrome,
    p: StatusPage,
    banner: &'static str,
    gauge: String,
    uptime_30: String,
    avg_latency: String,
    apps_up: usize,
    apps_total: usize,
    groups: Vec<PubGroup>,
    maintenances: Vec<MaintenanceView>,
    active_incidents: Vec<IncidentCard>,
    recent_incidents: Vec<IncidentCard>,
    updated: String,
    updated_iso: String,
}

async fn maintenance_views(
    pool: &MySqlPool,
    app_ids: &HashSet<u64>,
) -> ApiResult<Vec<MaintenanceView>> {
    let mut out = Vec::new();
    for m in crate::maintenance::list(pool, "upcoming", true).await? {
        let apps = crate::maintenance::apps_of(pool, m.id).await?;
        if !apps.iter().any(|(id, _)| app_ids.contains(id)) {
            continue;
        }
        out.push(MaintenanceView {
            state: m.state(),
            starts_iso: iso(m.starts_at),
            starts_human: human(m.starts_at),
            ends_iso: iso(m.ends_at),
            ends_human: human(m.ends_at),
            apps: apps
                .into_iter()
                .filter(|(id, _)| app_ids.contains(id))
                .map(|(_, n)| n)
                .collect(),
            title: m.title,
            message: m.message,
        });
    }
    Ok(out)
}

/// Statut public d'une app : "maintenance" pendant une fenêtre, sinon le dernier état.
fn public_status(a: &AppRow, in_maintenance: &HashSet<u64>) -> String {
    if in_maintenance.contains(&a.id) {
        "maintenance".into()
    } else {
        a.status.clone()
    }
}

/// Rendu d'une page publique gardé 10 s : chaque visiteur ne relance pas la douzaine de requêtes.
/// Le rendu ne dépend que de la page (pas du visiteur), le contrôle d'accès est fait avant.
// ponytail: cache par processus, sans éviction (une entrée par page) ; chaque instance a le sien.
type PageCache = HashMap<(u64, String), (std::time::Instant, String)>;
static PAGE_CACHE: std::sync::LazyLock<std::sync::Mutex<PageCache>> = std::sync::LazyLock::new(Default::default);
const PAGE_TTL: std::time::Duration = std::time::Duration::from_secs(10);

async fn render_status(pool: &MySqlPool, p: StatusPage, base: String) -> PageResult {
    let key = (p.id, base.clone());
    let hit = PAGE_CACHE
        .lock()
        .ok()
        .and_then(|c| c.get(&key).filter(|(at, _)| at.elapsed() < PAGE_TTL).map(|(_, h)| h.clone()));
    let html = match hit {
        Some(h) => h,
        None => {
            let h = render_status_html(pool, p, base).await?;
            if let Ok(mut c) = PAGE_CACHE.lock() {
                c.insert(key, (std::time::Instant::now(), h.clone()));
            }
            h
        }
    };
    Ok(HttpResponse::Ok().content_type("text/html; charset=utf-8").body(html))
}

async fn render_status_html(pool: &MySqlPool, p: StatusPage, base: String) -> Result<String, PageError> {
    let apps = page_apps(pool, &p).await?;
    let ids: HashSet<u64> = apps.iter().map(|a| a.id).collect();
    let in_mt: HashSet<u64> = crate::maintenance::active_apps(pool)
        .await?
        .into_iter()
        .collect();
    let days = i64::from(p.history_days);
    let daily = pages::daily_uptime(pool, days).await?;
    let month = pages::window_stats(pool, 24 * 30).await?;
    let day = pages::window_stats(pool, 24).await?;
    let c = Chrome::of(&p, &base);

    let mut groups: Vec<PubGroup> = Vec::new();
    for a in &apps {
        let name = a
            .group_name
            .clone()
            .unwrap_or_else(|| c.t("services").to_owned());
        if groups.last().is_none_or(|g| g.name != name) {
            groups.push(PubGroup {
                name,
                status: "none",
                collapsed: a.group_collapsed.unwrap_or(false),
                apps: Vec::new(),
            });
        }
        let m = month.get(&a.id);
        groups.last_mut().unwrap().apps.push(PubApp {
            name: a
                .public_name
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| a.name.clone()),
            description: a.description.clone().unwrap_or_default(),
            status: public_status(a, &in_mt),
            uptime: svg::fmt_pct(m.and_then(|m| svg::pct(m.up, m.total))),
            bars: svg::uptime_bars(&pages::day_series(days, daily.get(&a.id))),
        });
    }
    for g in &mut groups {
        g.status = pages::group_status(g.apps.iter().map(|a| a.status.as_str()));
    }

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
    let statuses: Vec<String> = apps.iter().map(|a| public_status(a, &in_mt)).collect();
    let banner = banner_for(&statuses);
    let active = cards(pool, page_incidents(pool, &p, "open", None, 20).await?).await?;
    let recent_list: Vec<_> = page_incidents(pool, &p, "resolved", None, 20)
        .await?
        .into_iter()
        .filter(|i| {
            i.resolved_at
                .is_some_and(|r| Utc::now() - r < chrono::Duration::days(7))
        })
        .collect();
    let now = Utc::now();
    let page = PublicPage {
        maintenances: maintenance_views(pool, &ids).await?,
        active_incidents: active,
        recent_incidents: cards(pool, recent_list).await?,
        banner,
        gauge: svg::gauge(uptime),
        uptime_30: svg::fmt_pct(uptime),
        avg_latency: pages::latency_label(
            (!lat.is_empty()).then(|| lat.iter().sum::<i64>() / lat.len() as i64),
        ),
        apps_up: statuses.iter().filter(|s| *s == "up" || *s == "degraded").count(),
        apps_total: apps.len(),
        groups,
        updated: human(now),
        updated_iso: iso(now),
        c,
        p,
    };
    page.render().map_err(|e| {
        tracing::error!("template error: {e}");
        PageError(ApiError::Internal)
    })
}

#[derive(Template)]
#[template(path = "void.html")]
struct Void;

/// Accueil : une page privée ne renvoie qu'une page vide animée (404, rien de la page).
pub async fn status(req: HttpRequest, pool: Data<MySqlPool>) -> PageResult {
    let (p, base) = resolve_any(&req, &pool, None).await?;
    if p.is_private && !is_admin(&req).await {
        let html = Void.render().map_err(|_| ApiError::Internal)?;
        return Ok(HttpResponse::NotFound()
            .content_type("text/html; charset=utf-8")
            .insert_header(("X-Robots-Tag", "noindex"))
            .body(html));
    }
    render_status(&pool, p, base).await
}

pub async fn status_slug(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    slug: web::Path<String>,
) -> PageResult {
    let (p, base) = resolve(&req, &pool, Some(&slug)).await?;
    render_status(&pool, p, base).await
}

// ---------- Historique et détail d'incident ----------

#[derive(Template)]
#[template(path = "public_incidents.html")]
struct HistoryPage {
    c: Chrome,
    incidents: Vec<IncidentCard>,
    apps: Vec<(u64, String, bool)>,
    filtered: bool,
}

#[derive(serde::Deserialize)]
pub struct HistoryQuery {
    app: Option<u64>,
}

async fn render_history(
    pool: &MySqlPool,
    p: StatusPage,
    base: String,
    app: Option<u64>,
) -> PageResult {
    let list = page_incidents(pool, &p, "all", app, 100).await?;
    let apps = page_apps(pool, &p).await?;
    render(HistoryPage {
        incidents: cards(pool, list).await?,
        apps: apps
            .into_iter()
            .map(|a| (a.id, a.public_name.unwrap_or(a.name), app == Some(a.id)))
            .collect(),
        filtered: app.is_some(),
        c: Chrome::of(&p, &base),
    })
}

pub async fn history(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    q: web::Query<HistoryQuery>,
) -> PageResult {
    let (p, base) = resolve(&req, &pool, None).await?;
    render_history(&pool, p, base, q.app).await
}

pub async fn history_slug(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    slug: web::Path<String>,
    q: web::Query<HistoryQuery>,
) -> PageResult {
    let (p, base) = resolve(&req, &pool, Some(&slug)).await?;
    render_history(&pool, p, base, q.app).await
}

#[derive(Template)]
#[template(path = "public_incident.html")]
struct IncidentPage {
    c: Chrome,
    i: IncidentCard,
    steps: Vec<StepView>,
    updated_iso: String,
    updated_human: String,
}

async fn render_incident(pool: &MySqlPool, p: StatusPage, base: String, id: u64) -> PageResult {
    // Visible seulement si public et rattaché à la page.
    let visible = page_incidents(pool, &p, "all", None, 1000)
        .await?
        .into_iter()
        .find(|i| i.id == id);
    let Some(incident) = visible else {
        return Err(ApiError::NotFound.into());
    };
    let steps = incidents::steps(pool, id).await?;
    let updated = steps.first().map_or(incident.started_at, |s| s.created_at);
    render(IncidentPage {
        i: cards(pool, vec![incident]).await?.remove(0),
        // Le public ne voit pas qui a écrit : seulement le contenu.
        steps: step_views(steps)
            .into_iter()
            .map(|mut s| {
                s.author.clear();
                s
            })
            .collect(),
        updated_iso: iso(updated),
        updated_human: human(updated),
        c: Chrome::of(&p, &base),
    })
}

pub async fn incident(req: HttpRequest, pool: Data<MySqlPool>, id: web::Path<u64>) -> PageResult {
    let (p, base) = resolve(&req, &pool, None).await?;
    render_incident(&pool, p, base, id.into_inner()).await
}

pub async fn incident_slug(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    path: web::Path<(String, u64)>,
) -> PageResult {
    let (slug, id) = path.into_inner();
    let (p, base) = resolve(&req, &pool, Some(&slug)).await?;
    render_incident(&pool, p, base, id).await
}

// ---------- Atom, JSON, embed ----------

fn origin(req: &HttpRequest) -> String {
    std::env::var("PUBLIC_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .map_or_else(
            || {
                let info = req.connection_info();
                format!("{}://{}", info.scheme(), info.host())
            },
            |u| u.trim_end_matches('/').to_owned(),
        )
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

async fn render_atom(
    req: &HttpRequest,
    pool: &MySqlPool,
    p: StatusPage,
    base: String,
) -> Result<HttpResponse, PageError> {
    let list = page_incidents(pool, &p, "all", None, 50).await?;
    let root = format!("{}{}", origin(req), base);
    let updated = list.first().map_or_else(Utc::now, |i| i.updated_at);
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\">\n<title>{} — {}</title>\n<id>{root}/incidents.atom</id>\n<link href=\"{root}/\"/>\n<link rel=\"self\" href=\"{root}/incidents.atom\"/>\n<updated>{}</updated>\n",
        xml(&p.title),
        xml(tr(&p.language, "incident_history")),
        updated.to_rfc3339()
    );
    let ids: Vec<u64> = list.iter().map(|i| i.id).collect();
    let mut last = crate::pages_incidents::last_updates(pool, &ids).await?;
    for i in list {
        let (status, message) = last.remove(&i.id).unwrap_or_default();
        let _ = write!(
            out,
            "<entry>\n<title>[{}] {}</title>\n<id>{root}/incidents/{}</id>\n<link href=\"{root}/incidents/{}\"/>\n<published>{}</published>\n<updated>{}</updated>\n<summary>{}: {}</summary>\n</entry>\n",
            xml(tr(&p.language, &i.severity)),
            xml(&i.title),
            i.id,
            i.id,
            i.started_at.to_rfc3339(),
            i.updated_at.to_rfc3339(),
            xml(tr(&p.language, &status)),
            xml(&message)
        );
    }
    out.push_str("</feed>\n");
    Ok(HttpResponse::Ok()
        .content_type("application/atom+xml; charset=utf-8")
        .body(out))
}

pub async fn atom(req: HttpRequest, pool: Data<MySqlPool>) -> Result<HttpResponse, PageError> {
    let (p, base) = resolve(&req, &pool, None).await?;
    render_atom(&req, &pool, p, base).await
}

pub async fn atom_slug(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    slug: web::Path<String>,
) -> Result<HttpResponse, PageError> {
    let (p, base) = resolve(&req, &pool, Some(&slug)).await?;
    render_atom(&req, &pool, p, base).await
}

async fn summary_json(
    pool: &MySqlPool,
    p: &StatusPage,
    req: &HttpRequest,
    base: &str,
) -> ApiResult<Value> {
    let apps = page_apps(pool, p).await?;
    let in_mt: HashSet<u64> = crate::maintenance::active_apps(pool)
        .await?
        .into_iter()
        .collect();
    let month = pages::window_stats(pool, 24 * 30).await?;
    let statuses: Vec<String> = apps.iter().map(|a| public_status(a, &in_mt)).collect();
    let overall = match banner_for(&statuses) {
        "warn" => "partial_outage",
        "down" => "major_outage",
        "degraded" => "degraded_performance",
        "maintenance" => "maintenance",
        "up" => "operational",
        _ => "unknown",
    };
    let root = format!("{}{}", origin(req), base);
    let incidents: Vec<Value> = page_incidents(pool, p, "open", None, 50)
        .await?
        .into_iter()
        .map(|i| json!({ "id": i.id, "title": i.title, "severity": i.severity, "status": i.status, "started_at": i.started_at, "url": format!("{root}/incidents/{}", i.id) }))
        .collect();
    Ok(json!({
        "page": { "title": p.title, "slug": p.slug, "url": format!("{root}/") },
        "status": overall,
        "apps": apps.iter().zip(&statuses).map(|(a, s)| json!({
            "id": a.id,
            "name": a.public_name.clone().unwrap_or_else(|| a.name.clone()),
            "group": a.group_name,
            "status": s,
            "uptime_30d": month.get(&a.id).and_then(|m| svg::pct(m.up, m.total)),
        })).collect::<Vec<_>>(),
        "incidents": incidents,
        "updated_at": Utc::now(),
    }))
}

#[derive(serde::Deserialize)]
pub struct JsonQuery {
    page: Option<String>,
}

/// JSON public, lisible depuis n'importe quelle origine (aucune donnée privée).
pub async fn public_json(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    q: web::Query<JsonQuery>,
) -> Result<HttpResponse, PageError> {
    let (p, base) = resolve(&req, &pool, q.page.as_deref()).await?;
    let body = summary_json(&pool, &p, &req, &base).await?;
    Ok(HttpResponse::Ok()
        .insert_header((header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"))
        .insert_header((header::CACHE_CONTROL, "max-age=30"))
        .json(body))
}

#[derive(Template)]
#[template(path = "embed.html")]
struct EmbedPage {
    c: Chrome,
    theme: &'static str,
    banner: &'static str,
    apps: Vec<(String, String)>,
    link: String,
}

/// Bandeau global : panne partielle, panne majeure, performances dégradées (aucune panne),
/// maintenance (rien d'autre à signaler), opérationnel.
pub fn banner_for(statuses: &[String]) -> &'static str {
    let live = || statuses.iter().map(String::as_str).filter(|s| *s != "maintenance");
    match pages::group_status(live()) {
        "down" => "down",
        "warn" if live().any(|s| s == "down") => "warn",
        "warn" => "degraded",
        _ if statuses.iter().any(|s| s == "maintenance") => "maintenance",
        "up" => "up",
        _ => "none",
    }
}

#[derive(serde::Deserialize, Default)]
pub struct EmbedQuery {
    theme: Option<String>,
}

async fn render_embed(
    req: &HttpRequest,
    pool: &MySqlPool,
    p: StatusPage,
    base: String,
) -> PageResult {
    let apps = page_apps(pool, &p).await?;
    let in_mt: HashSet<u64> = crate::maintenance::active_apps(pool)
        .await?
        .into_iter()
        .collect();
    let statuses: Vec<String> = apps.iter().map(|a| public_status(a, &in_mt)).collect();
    let banner = banner_for(&statuses);
    let link = format!("{}{}/", origin(req), base);
    let q = web::Query::<EmbedQuery>::from_query(req.query_string()).map(web::Query::into_inner).unwrap_or_default();
    let theme = match q.theme.as_deref() {
        Some("light") => "theme-light",
        Some("dark") => "theme-dark",
        _ => "",
    };
    let mut res = render(EmbedPage {
        theme,
        banner,
        apps: apps
            .into_iter()
            .zip(statuses)
            .map(|(a, s)| (a.public_name.unwrap_or(a.name), s))
            .collect(),
        link,
        c: Chrome::of(&p, &base),
    })?;
    // Intégrable partout : on remplace la politique anti-iframe par défaut.
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; frame-ancestors *; base-uri 'none'"),
    );
    h.insert(
        header::X_FRAME_OPTIONS,
        header::HeaderValue::from_static("ALLOWALL"),
    );
    Ok(res)
}

pub async fn embed(req: HttpRequest, pool: Data<MySqlPool>) -> PageResult {
    let (p, base) = resolve(&req, &pool, None).await?;
    render_embed(&req, &pool, p, base).await
}

pub async fn embed_slug(
    req: HttpRequest,
    pool: Data<MySqlPool>,
    slug: web::Path<String>,
) -> PageResult {
    let (p, base) = resolve(&req, &pool, Some(&slug)).await?;
    render_embed(&req, &pool, p, base).await
}

// ---------- Badges SVG ----------

fn badge(label: &str, value: &str, color: &str) -> String {
    // Largeur approximative : ~6,5 px par caractère en 11px Verdana.
    let w = |s: &str| (s.chars().count() as f64 * 6.5 + 12.0).round() as u32;
    let (lw, vw) = (w(label), w(value));
    let total = lw + vw;
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{total}\" height=\"20\" role=\"img\" aria-label=\"{label}: {value}\">\
<linearGradient id=\"s\" x2=\"0\" y2=\"100%\"><stop offset=\"0\" stop-color=\"#bbb\" stop-opacity=\".1\"/><stop offset=\"1\" stop-opacity=\".1\"/></linearGradient>\
<clipPath id=\"r\"><rect width=\"{total}\" height=\"20\" rx=\"3\" fill=\"#fff\"/></clipPath>\
<g clip-path=\"url(#r)\"><rect width=\"{lw}\" height=\"20\" fill=\"#555\"/><rect x=\"{lw}\" width=\"{vw}\" height=\"20\" fill=\"{color}\"/><rect width=\"{total}\" height=\"20\" fill=\"url(#s)\"/></g>\
<g fill=\"#fff\" text-anchor=\"middle\" font-family=\"Verdana,Geneva,DejaVu Sans,sans-serif\" font-size=\"11\">\
<text x=\"{}\" y=\"14\">{label}</text><text x=\"{}\" y=\"14\">{value}</text></g></svg>",
        lw / 2,
        lw + vw / 2
    )
}

fn svg_response(body: String) -> HttpResponse {
    HttpResponse::Ok()
        .content_type("image/svg+xml")
        .insert_header((header::CACHE_CONTROL, "max-age=60"))
        .insert_header((header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"))
        .body(body)
}

/// `kind` : "status" ou "uptime". Seules les apps publiques et actives ont un badge.
pub async fn badge_svg(
    pool: Data<MySqlPool>,
    path: web::Path<(u64, String)>,
) -> Result<HttpResponse, PageError> {
    let (id, kind) = path.into_inner();
    let app: Option<(String, bool, bool)> =
        sqlx::query_as("SELECT CAST(status AS CHAR), public, enabled FROM apps WHERE id = ?")
            .bind(id)
            .fetch_optional(pool.get_ref())
            .await?;
    let Some((status, true, true)) = app else {
        return Err(ApiError::NotFound.into());
    };
    let in_mt = crate::maintenance::active_apps(&pool).await?.contains(&id);
    Ok(match kind.as_str() {
        "status.svg" => {
            let (value, color) = match (in_mt, status.as_str()) {
                (true, _) => ("maintenance", "#2563eb"),
                (_, "up") => ("up", "#16a34a"),
                (_, "down") => ("down", "#dc2626"),
                (_, "degraded") => ("degraded", "#d97706"),
                _ => ("pending", "#9f9f9f"),
            };
            svg_response(badge("status", value, color))
        }
        "uptime.svg" => {
            let month = pages::window_stats(&pool, 24 * 30).await?;
            let p = month.get(&id).and_then(|m| svg::pct(m.up, m.total));
            let color = match svg::tone(p) {
                "up" => "#16a34a",
                "warn" => "#d97706",
                "down" => "#dc2626",
                _ => "#9f9f9f",
            };
            svg_response(badge("uptime 30d", &svg::fmt_pct(p), color))
        }
        _ => return Err(ApiError::NotFound.into()),
    })
}

// ---------- Logo et thème ----------

pub async fn logo(req: HttpRequest, pool: Data<MySqlPool>, id: web::Path<u64>) -> Result<HttpResponse, PageError> {
    let admin = is_admin(&req).await;
    let row: Option<(Option<Vec<u8>>, Option<String>)> =
        sqlx::query_as("SELECT logo, logo_type FROM status_pages WHERE id = ? AND (NOT is_private OR ?)")
            .bind(id.into_inner())
            .bind(admin)
            .fetch_optional(pool.get_ref())
            .await?;
    match row {
        Some((Some(data), Some(ctype))) => Ok(HttpResponse::Ok()
            .content_type(ctype)
            .insert_header((header::CACHE_CONTROL, "no-cache"))
            .body(data)),
        _ => Err(ApiError::NotFound.into()),
    }
}

/// Couleur d'accent de la page, servie en CSS (pas de style inline : CSP stricte).
pub async fn theme(req: HttpRequest, pool: Data<MySqlPool>, id: web::Path<u64>) -> HttpResponse {
    let admin = is_admin(&req).await;
    let accent: Option<String> = sqlx::query_scalar("SELECT accent FROM status_pages WHERE id = ? AND (NOT is_private OR ?)")
        .bind(id.into_inner())
        .bind(admin)
        .fetch_optional(pool.get_ref())
        .await
        .ok()
        .flatten();
    let accent = accent
        .filter(|a| valid_hex(a))
        .unwrap_or_else(|| "#3ecf8e".into());
    HttpResponse::Ok()
        .content_type("text/css")
        .insert_header((header::CACHE_CONTROL, "no-cache"))
        .body(format!(":root {{ --accent: {accent}; }}\n"))
}

fn valid_hex(a: &str) -> bool {
    a.len() == 7 && a.starts_with('#') && a[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Seuls PNG, JPEG et WebP sont acceptés (détection par signature ; pas de SVG, qui peut porter du script).
fn sniff_image(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.len() > 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

// ---------- Écriture ----------

pub struct Input {
    pub title: String,
    pub slug: String,
    pub tagline: String,
    pub background: String,
    pub domain: String,
    pub language: String,
    pub accent: String,
    pub header_links: String,
    pub footer_links: String,
    pub hide_powered: bool,
    pub show_uptime: bool,
    pub show_latency: bool,
    pub history_days: u16,
    pub timezone: String,
    pub all_apps: bool,
    pub subscriptions: bool,
    pub is_private: bool,
    pub app_ids: Vec<u64>,
}

const RESERVED: &[&str] = &[
    "admin",
    "api",
    "assets",
    "login",
    "incidents",
    "embed",
    "badge",
];

fn validate_links(text: &str, which: &str) -> ApiResult<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() > 8 {
        return Err(ApiError::BadRequest(format!("{which}: 8 links at most")));
    }
    for l in &lines {
        let Some((label, url)) = l.split_once('|') else {
            return Err(ApiError::BadRequest(format!(
                "{which}: one link per line, as “Label | https://…”"
            )));
        };
        if label.trim().is_empty() || label.trim().chars().count() > 40 {
            return Err(ApiError::BadRequest(format!(
                "{which}: labels must be 1 to 40 characters"
            )));
        }
        if !reqwest::Url::parse(url.trim()).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
            || url.len() > 500
        {
            return Err(ApiError::BadRequest(format!(
                "{which}: links must be http(s) URLs"
            )));
        }
    }
    Ok(lines.join("\n"))
}

fn validate(i: &Input) -> ApiResult<(String, String, Option<String>, String, String)> {
    let title = i.title.trim();
    if !(1..=128).contains(&title.chars().count()) {
        return Err(ApiError::BadRequest(
            "title must be 1 to 128 characters".into(),
        ));
    }
    let slug = i.slug.trim().to_lowercase();
    if slug.is_empty()
        || slug.len() > 64
        || !slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        || RESERVED.contains(&slug.as_str())
    {
        return Err(ApiError::BadRequest(
            "slug must use a-z, 0-9 and dashes".into(),
        ));
    }
    let domain = i.domain.trim().to_lowercase();
    let domain = if domain.is_empty() {
        None
    } else if domain.len() <= 253
        && domain.contains('.')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        Some(domain)
    } else {
        return Err(ApiError::BadRequest(
            "domain must be a host name like status.example.com".into(),
        ));
    };
    if i.tagline.chars().count() > 160 {
        return Err(ApiError::BadRequest(
            "tagline must be at most 160 characters".into(),
        ));
    }
    if !BACKGROUNDS.iter().any(|(k, _)| *k == i.background) {
        return Err(ApiError::BadRequest("unknown background".into()));
    }
    if !LANGUAGES.iter().any(|(k, _)| *k == i.language) {
        return Err(ApiError::BadRequest("unknown language".into()));
    }
    if !valid_hex(&i.accent) {
        return Err(ApiError::BadRequest(
            "accent must be a #rrggbb color".into(),
        ));
    }
    if !matches!(i.history_days, 30 | 60 | 90) {
        return Err(ApiError::BadRequest(
            "history must be 30, 60 or 90 days".into(),
        ));
    }
    if !matches!(i.timezone.as_str(), "local" | "utc") {
        return Err(ApiError::BadRequest("timezone must be local or utc".into()));
    }
    Ok((
        title.to_owned(),
        slug,
        domain,
        validate_links(&i.header_links, "Header links")?,
        validate_links(&i.footer_links, "Footer links")?,
    ))
}

pub async fn save(pool: &MySqlPool, id: Option<u64>, i: &Input) -> ApiResult<u64> {
    let (title, slug, domain, header_links, footer_links) = validate(i)?;
    let mut tx = pool.begin().await?;
    let q = |sql| {
        sqlx::query(sql)
            .bind(title.clone())
            .bind(slug.clone())
            .bind(i.tagline.trim().to_owned())
            .bind(i.background.clone())
            .bind(domain.clone())
            .bind(i.language.clone())
            .bind(i.accent.to_lowercase())
            .bind(header_links.clone())
            .bind(footer_links.clone())
            .bind(i.hide_powered)
            .bind(i.show_uptime)
            .bind(i.show_latency)
            .bind(i.history_days)
            .bind(i.timezone.clone())
            .bind(i.all_apps)
            .bind(i.subscriptions)
            .bind(i.is_private)
    };
    let result = match id {
        Some(id) => q("UPDATE status_pages SET title = ?, slug = ?, tagline = ?, background = ?, domain = ?, language = ?, accent = ?,
                       header_links = ?, footer_links = ?, hide_powered = ?, show_uptime = ?, show_latency = ?, history_days = ?,
                       timezone = ?, all_apps = ?, subscriptions = ?, is_private = ? WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map(|_| id),
        None => q("INSERT INTO status_pages (title, slug, tagline, background, domain, language, accent, header_links, footer_links,
                   hide_powered, show_uptime, show_latency, history_days, timezone, all_apps, subscriptions, is_private) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .execute(&mut *tx)
            .await
            .map(|r| r.last_insert_id()),
    };
    let id = result.map_err(|e| match ApiError::from(e) {
        ApiError::Conflict(_) => {
            ApiError::Conflict("this slug or domain is already used by another page".into())
        }
        other => other,
    })?;
    sqlx::query("DELETE FROM status_page_apps WHERE page_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    for app in &i.app_ids {
        sqlx::query("INSERT IGNORE INTO status_page_apps (page_id, app_id) VALUES (?, ?)")
            .bind(id)
            .bind(app)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(id)
}

pub async fn make_default(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    fetch(pool, id).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE status_pages SET is_default = (id = ?)")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn remove(pool: &MySqlPool, id: u64) -> ApiResult<()> {
    if fetch(pool, id).await?.is_default {
        return Err(ApiError::BadRequest(
            "make another page the default before deleting this one".into(),
        ));
    }
    sqlx::query("DELETE FROM status_pages WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

// ---------- Sauvegarde ----------

pub async fn export_all(pool: &MySqlPool) -> ApiResult<Vec<Value>> {
    let mut out = Vec::new();
    for p in list(pool).await? {
        let logo: Option<(Option<Vec<u8>>, Option<String>)> =
            sqlx::query_as("SELECT logo, logo_type FROM status_pages WHERE id = ?")
                .bind(p.id)
                .fetch_optional(pool)
                .await?;
        let apps: Vec<String> = sqlx::query_scalar("SELECT a.name FROM status_page_apps s JOIN apps a ON a.id = s.app_id WHERE s.page_id = ?").bind(p.id).fetch_all(pool).await?;
        let mut v = serde_json::to_value(&p).unwrap_or_default();
        if let Some((Some(data), Some(t))) = logo {
            v["logo_base64"] = json!(crate::ops::b64(&data));
            v["logo_type"] = json!(t);
        }
        v["apps"] = json!(apps);
        out.push(v);
    }
    Ok(out)
}

pub async fn import_one(tx: &mut Transaction<'_, MySql>, v: &Value) -> Result<bool, sqlx::Error> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM status_pages WHERE slug = ?)")
            .bind(s("slug"))
            .fetch_one(&mut **tx)
            .await?;
    if exists || s("slug").is_empty() {
        return Ok(false);
    }
    let logo = v
        .get("logo_base64")
        .and_then(Value::as_str)
        .and_then(crate::ops::unb64)
        .filter(|d| sniff_image(d).is_some());
    // Domaine gardé s'il est valide et pas déjà pris par une page existante.
    let domain = s("domain").trim().to_lowercase();
    let mut domain = (domain.len() <= 253
        && domain.contains('.')
        && domain.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'))
    .then_some(domain);
    if let Some(d) = &domain {
        let taken: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM status_pages WHERE domain = ?)")
            .bind(d)
            .fetch_one(&mut **tx)
            .await?;
        if taken {
            domain = None;
        }
    }
    let id = sqlx::query(
        "INSERT INTO status_pages (slug, title, tagline, background, domain, language, accent, logo, logo_type, header_links, footer_links,
                                   hide_powered, show_uptime, show_latency, history_days, timezone, all_apps, subscriptions, is_private)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(s("slug"))
    .bind(s("title"))
    .bind(s("tagline"))
    .bind(if BACKGROUNDS.iter().any(|(k, _)| *k == s("background")) { s("background") } else { "aurora".into() })
    .bind(domain)
    .bind(if s("language") == "fr" { "fr" } else { "en" })
    .bind(if valid_hex(&s("accent")) { s("accent") } else { "#3ecf8e".into() })
    .bind(logo.as_deref())
    .bind(logo.as_deref().and_then(sniff_image))
    .bind(v.get("header_links").and_then(Value::as_str))
    .bind(v.get("footer_links").and_then(Value::as_str))
    .bind(b("hide_powered", false))
    .bind(b("show_uptime", true))
    .bind(b("show_latency", true))
    .bind(v.get("history_days").and_then(Value::as_u64).unwrap_or(90))
    .bind(if s("timezone") == "utc" { "utc" } else { "local" })
    .bind(b("all_apps", true))
    .bind(b("subscriptions", false))
    .bind(b("is_private", false))
    .execute(&mut **tx)
    .await?
    .last_insert_id();
    for name in v
        .get("apps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        sqlx::query("INSERT IGNORE INTO status_page_apps (page_id, app_id) SELECT ?, id FROM apps WHERE name = ?").bind(id).bind(name).execute(&mut **tx).await?;
    }
    if b("is_default", false) {
        sqlx::query("UPDATE status_pages SET is_default = (id = ?)")
            .bind(id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(true)
}

// ---------- Admin ----------

#[derive(Template)]
#[template(path = "admin_status_pages.html")]
struct ListPage {
    shell: Shell,
    pages: Vec<StatusPage>,
    counts: HashMap<u64, i64>,
}

impl ListPage {
    fn count(&self, id: &u64) -> i64 {
        self.counts.get(id).copied().unwrap_or(0)
    }
}

pub async fn admin_list(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
    let counts: Vec<(u64, i64)> =
        sqlx::query_as("SELECT page_id, COUNT(*) FROM status_page_apps GROUP BY page_id")
            .fetch_all(pool.get_ref())
            .await?;
    render(ListPage {
        shell: shell(&pool, &user, "status_pages").await?,
        pages: list(&pool).await?,
        counts: counts.into_iter().collect(),
    })
}

struct Pick {
    id: u64,
    name: String,
    hint: String,
    selected: bool,
}

struct Opt {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

#[derive(Template)]
#[template(path = "admin_status_page_form.html")]
struct FormPage {
    shell: Shell,
    id: Option<u64>,
    is_default: bool,
    has_logo: bool,
    f: Input,
    backgrounds: Vec<Opt>,
    languages: Vec<Opt>,
    apps: Vec<Pick>,
    error: Option<String>,
    notice: Option<String>,
}

async fn form_page(
    pool: &MySqlPool,
    user: &crate::auth::AuthUser,
    id: Option<u64>,
    f: Input,
    error: Option<String>,
    notice: Option<String>,
) -> PageResult {
    let (is_default, has_logo) = match id {
        Some(id) => {
            let p = fetch(pool, id).await?;
            (p.is_default, p.has_logo)
        }
        None => (false, false),
    };
    let apps: Vec<(u64, String, Option<String>)> =
        sqlx::query_as("SELECT a.id, a.name, g.name FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id ORDER BY a.name").fetch_all(pool).await?;
    let failed = error.is_some();
    let mut res = render(FormPage {
        shell: shell(pool, user, "status_pages").await?,
        backgrounds: BACKGROUNDS
            .iter()
            .map(|(v, l)| Opt {
                value: v,
                label: l,
                selected: *v == f.background,
            })
            .collect(),
        languages: LANGUAGES
            .iter()
            .map(|(v, l)| Opt {
                value: v,
                label: l,
                selected: *v == f.language,
            })
            .collect(),
        apps: apps
            .into_iter()
            .map(|(aid, name, g)| Pick {
                selected: f.app_ids.contains(&aid),
                id: aid,
                name,
                hint: g.unwrap_or_default(),
            })
            .collect(),
        id,
        is_default,
        has_logo,
        f,
        error,
        notice,
    })?;
    if failed {
        *res.status_mut() = StatusCode::BAD_REQUEST;
    }
    Ok(res)
}

fn blank() -> Input {
    Input {
        title: String::new(),
        slug: String::new(),
        tagline: String::new(),
        background: "aurora".into(),
        domain: String::new(),
        language: "en".into(),
        accent: "#3ecf8e".into(),
        header_links: String::new(),
        footer_links: String::new(),
        hide_powered: false,
        show_uptime: true,
        show_latency: true,
        history_days: 90,
        timezone: "local".into(),
        all_apps: true,
        subscriptions: false,
        is_private: false,
        app_ids: Vec::new(),
    }
}

fn parse_form(body: &Bytes) -> Result<Input, PageError> {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body)
        .map_err(|e| PageError(ApiError::BadRequest(format!("invalid form: {e}"))))?;
    let mut f = blank();
    (f.hide_powered, f.show_uptime, f.show_latency, f.all_apps) = (false, false, false, false);
    (f.subscriptions, f.is_private) = (false, false);
    for (k, v) in pairs {
        match k.as_str() {
            "title" => f.title = v,
            "slug" => f.slug = v,
            "tagline" => f.tagline = v,
            "background" => f.background = v,
            "domain" => f.domain = v,
            "language" => f.language = v,
            "accent" => f.accent = v,
            "header_links" => f.header_links = v,
            "footer_links" => f.footer_links = v,
            "hide_powered" => f.hide_powered = true,
            "show_uptime" => f.show_uptime = true,
            "show_latency" => f.show_latency = true,
            "history_days" => f.history_days = v.parse().unwrap_or(0),
            "timezone" => f.timezone = v,
            "all_apps" => f.all_apps = true,
            "subscriptions" => f.subscriptions = true,
            "is_private" => f.is_private = true,
            "apps" => f.app_ids.extend(v.parse::<u64>().ok()),
            _ => {}
        }
    }
    Ok(f)
}

async fn input_of(pool: &MySqlPool, p: &StatusPage) -> Result<Input, sqlx::Error> {
    Ok(Input {
        title: p.title.clone(),
        slug: p.slug.clone(),
        tagline: p.tagline.clone(),
        background: p.background.clone(),
        domain: p.domain.clone().unwrap_or_default(),
        language: p.language.clone(),
        accent: p.accent.clone(),
        header_links: p.header_links.clone().unwrap_or_default(),
        footer_links: p.footer_links.clone().unwrap_or_default(),
        hide_powered: p.hide_powered,
        show_uptime: p.show_uptime,
        show_latency: p.show_latency,
        history_days: p.history_days,
        timezone: p.timezone.clone(),
        all_apps: p.all_apps,
        subscriptions: p.subscriptions,
        is_private: p.is_private,
        app_ids: sqlx::query_scalar("SELECT app_id FROM status_page_apps WHERE page_id = ?")
            .bind(p.id)
            .fetch_all(pool)
            .await?,
    })
}

pub async fn admin_new(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
    form_page(&pool, &user, None, blank(), None, None).await
}

pub async fn admin_create(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let f = parse_form(&body)?;
    match save(&pool, None, &f).await {
        Ok(id) => Ok(redirect(&format!("/admin/status-pages/{id}?saved=1"))),
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => {
            form_page(&pool, &user, None, f, Some(m), None).await
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(serde::Deserialize)]
pub struct SavedQuery {
    saved: Option<u8>,
}

pub async fn admin_edit(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    q: web::Query<SavedQuery>,
) -> PageResult {
    let p = fetch(&pool, id.into_inner()).await?;
    let f = input_of(&pool, &p).await?;
    form_page(
        &pool,
        &user,
        Some(p.id),
        f,
        None,
        q.saved.map(|_| "Saved.".into()),
    )
    .await
}

pub async fn admin_update(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    fetch(&pool, id).await?;
    let f = parse_form(&body)?;
    match save(&pool, Some(id), &f).await {
        Ok(_) => Ok(redirect(&format!("/admin/status-pages/{id}?saved=1"))),
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => {
            form_page(&pool, &user, Some(id), f, Some(m), None).await
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn admin_default(
    req: HttpRequest,
    _: PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    make_default(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/status-pages"))
}

pub async fn admin_delete(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    match remove(&pool, id).await {
        Ok(()) => Ok(redirect("/admin/status-pages")),
        Err(ApiError::BadRequest(m)) => {
            let p = fetch(&pool, id).await?;
            let f = input_of(&pool, &p).await?;
            form_page(&pool, &user, Some(id), f, Some(m), None).await
        }
        Err(e) => Err(e.into()),
    }
}

const MAX_LOGO: usize = 512 * 1024;

pub async fn admin_logo(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    mut form: Multipart,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    let p = fetch(&pool, id).await?;
    let mut data = Vec::new();
    while let Some(field) = form.next().await {
        let mut field =
            field.map_err(|e| PageError(ApiError::BadRequest(format!("upload failed: {e}"))))?;
        if field.name() != Some("logo") {
            continue;
        }
        while let Some(chunk) = field.next().await {
            let chunk = chunk
                .map_err(|e| PageError(ApiError::BadRequest(format!("upload failed: {e}"))))?;
            if data.len() + chunk.len() > MAX_LOGO {
                let f = input_of(&pool, &p).await?;
                return form_page(
                    &pool,
                    &user,
                    Some(id),
                    f,
                    Some("the logo must be at most 512 KB".into()),
                    None,
                )
                .await;
            }
            data.extend_from_slice(&chunk);
        }
    }
    let Some(ctype) = sniff_image(&data) else {
        let f = input_of(&pool, &p).await?;
        return form_page(
            &pool,
            &user,
            Some(id),
            f,
            Some("the logo must be a PNG, JPEG or WebP image".into()),
            None,
        )
        .await;
    };
    sqlx::query("UPDATE status_pages SET logo = ?, logo_type = ? WHERE id = ?")
        .bind(&data)
        .bind(ctype)
        .bind(id)
        .execute(pool.get_ref())
        .await?;
    Ok(redirect(&format!("/admin/status-pages/{id}?saved=1")))
}

pub async fn admin_logo_delete(
    req: HttpRequest,
    _: PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    sqlx::query("UPDATE status_pages SET logo = NULL, logo_type = NULL WHERE id = ?")
        .bind(id)
        .execute(pool.get_ref())
        .await?;
    Ok(redirect(&format!("/admin/status-pages/{id}?saved=1")))
}

#[cfg(test)]
mod banner_tests {
    use super::banner_for;

    #[test]
    fn banners() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(banner_for(&v(&["up", "up"])), "up");
        assert_eq!(banner_for(&v(&["up", "degraded"])), "degraded");
        assert_eq!(banner_for(&v(&["up", "down"])), "warn");
        assert_eq!(banner_for(&v(&["degraded", "down"])), "warn");
        assert_eq!(banner_for(&v(&["down"])), "down");
        assert_eq!(banner_for(&v(&["up", "maintenance"])), "maintenance");
        assert_eq!(banner_for(&v(&["down", "maintenance"])), "down");
        assert_eq!(banner_for(&v(&[])), "none");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_images() {
        let l = parse_links(Some(
            "Website | https://a.b\nbad line\n | https://x\nDocs|https://d.e",
        ));
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].label, "Docs");
        assert!(validate_links("Site | javascript:alert(1)", "x").is_err());
        assert!(validate_links("Site | https://ok.dev", "x").is_ok());
        assert_eq!(
            sniff_image(&[0x89, b'P', b'N', b'G', 0, 0]),
            Some("image/png")
        );
        assert_eq!(sniff_image(b"<svg onload=alert(1)>"), None);
        assert!(valid_hex("#a1B2c3") && !valid_hex("red") && !valid_hex("#12345"));
    }
}
