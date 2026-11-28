//! Pages des incidents : gestion admin et pages publiques (liste, historique, détail).
// Les templates comparent des littéraux de boucle via .to_string() (askama les type en &&str).
#![allow(clippy::cmp_owned)]
use actix_web::{
    HttpRequest,
    http::StatusCode,
    web::{self, Bytes, Data},
};
use askama::Template;
use chrono::Utc;
use serde::Deserialize;
use sqlx::MySqlPool;

use crate::error::ApiError;
use crate::incidents::{self, Incident, NewIncident, STATUSES};
use crate::notify::human_duration;
use crate::pages::{
    PageAdmin, PageError, PageResult, Shell, Stat, human, iso, redirect, render, same_origin, shell,
};
use crate::settings::{self, Settings};

// ---------- Vues partagées ----------

pub struct IncidentCard {
    pub id: u64,
    pub title: String,
    pub severity: String,
    pub status: String,
    pub source: String,
    pub public: bool,
    pub resolved: bool,
    pub duration: String,
    pub started_iso: String,
    pub started_human: String,
    pub apps: Vec<String>,
    pub last_message: String,
}

async fn cards(pool: &MySqlPool, list: Vec<Incident>) -> Result<Vec<IncidentCard>, sqlx::Error> {
    let mut out = Vec::with_capacity(list.len());
    for i in list {
        let apps = incidents::affected(pool, i.id)
            .await?
            .into_iter()
            .map(|a| a.name)
            .collect();
        let last: Option<String> =
            sqlx::query_scalar("SELECT message FROM incident_updates WHERE incident_id = ? ORDER BY created_at DESC, id DESC LIMIT 1")
                .bind(i.id)
                .fetch_optional(pool)
                .await?;
        let last_message = last.unwrap_or_default();
        out.push(IncidentCard {
            id: i.id,
            duration: human_duration(
                (i.resolved_at.unwrap_or_else(Utc::now) - i.started_at).num_seconds(),
            ),
            started_iso: iso(i.started_at),
            started_human: human(i.started_at),
            resolved: i.resolved_at.is_some(),
            apps,
            last_message,
            title: i.title,
            severity: i.severity,
            status: i.status,
            source: i.source,
            public: i.public,
        });
    }
    Ok(out)
}

pub struct StepView {
    pub status: String,
    pub message: String,
    pub author: String,
    pub at_iso: String,
    pub at_human: String,
}

fn step_views(steps: Vec<incidents::Step>) -> Vec<StepView> {
    steps
        .into_iter()
        .map(|s| StepView {
            status: s.status,
            message: s.message,
            author: s.author.unwrap_or_else(|| "nines".into()),
            at_iso: iso(s.created_at),
            at_human: human(s.created_at),
        })
        .collect()
}

/// Étapes du flux de résolution avec leur état ("done", "current", "todo").
pub struct Stage {
    pub key: &'static str,
    pub state: &'static str,
}

fn stages(current: &str) -> Vec<Stage> {
    let at = STATUSES.iter().position(|s| *s == current).unwrap_or(0);
    STATUSES
        .iter()
        .enumerate()
        .map(|(i, key)| Stage {
            key,
            state: if i < at || current == "resolved" {
                "done"
            } else if i == at {
                "current"
            } else {
                "todo"
            },
        })
        .collect()
}

struct Pick {
    id: u64,
    name: String,
    hint: String,
    selected: bool,
}

async fn app_picks(pool: &MySqlPool, selected: &[u64]) -> Result<Vec<Pick>, sqlx::Error> {
    let apps: Vec<(u64, String, Option<String>)> =
        sqlx::query_as("SELECT a.id, a.name, g.name FROM apps a LEFT JOIN app_groups g ON g.id = a.group_id ORDER BY a.name")
            .fetch_all(pool)
            .await?;
    Ok(apps
        .into_iter()
        .map(|(id, name, group)| Pick {
            selected: selected.contains(&id),
            id,
            name,
            hint: group.unwrap_or_default(),
        })
        .collect())
}

/// Champs de formulaire d'incident (les apps sont un champ répété).
#[derive(Default)]
struct IncidentFormState {
    title: String,
    severity: String,
    status: String,
    message: String,
    public: bool,
    app_ids: Vec<u64>,
}

fn parse_form(body: &Bytes) -> Result<IncidentFormState, PageError> {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body)
        .map_err(|e| PageError(ApiError::BadRequest(format!("invalid form: {e}"))))?;
    let mut st = IncidentFormState::default();
    for (k, v) in pairs {
        match k.as_str() {
            "title" => st.title = v,
            "severity" => st.severity = v,
            "status" => st.status = v,
            "message" => st.message = v,
            "public" => st.public = true,
            "apps" => st.app_ids.extend(v.parse::<u64>().ok()),
            _ => {}
        }
    }
    Ok(st)
}

// ---------- Admin : liste ----------

#[derive(Template)]
#[template(path = "admin_incidents.html")]
struct IncidentsPage {
    shell: Shell,
    stats: Vec<Stat>,
    open: Vec<IncidentCard>,
    resolved: Vec<IncidentCard>,
}

pub async fn list(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>) -> PageResult {
    let open = cards(
        &pool,
        incidents::list(&pool, "open", false, None, 200).await?,
    )
    .await?;
    let resolved = cards(
        &pool,
        incidents::list(&pool, "resolved", false, None, 50).await?,
    )
    .await?;
    let month: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM incidents WHERE started_at >= NOW() - INTERVAL 30 DAY",
    )
    .fetch_one(pool.get_ref())
    .await?;
    let mttr: Option<i64> = sqlx::query_scalar(
        "SELECT CAST(AVG(TIMESTAMPDIFF(SECOND, started_at, resolved_at)) AS SIGNED) FROM incidents
         WHERE resolved_at IS NOT NULL AND started_at >= NOW() - INTERVAL 30 DAY",
    )
    .fetch_one(pool.get_ref())
    .await?;
    let severe = open
        .iter()
        .filter(|i| matches!(i.severity.as_str(), "high" | "critical"))
        .count();
    render(IncidentsPage {
        shell: shell(&pool, &user, "incidents").await?,
        stats: vec![
            Stat {
                label: "Open",
                value: open.len().to_string(),
                hint: "in progress".into(),
                tone: if open.is_empty() { "up" } else { "down" },
            },
            Stat {
                label: "High & critical",
                value: severe.to_string(),
                hint: "open now".into(),
                tone: if severe > 0 { "down" } else { "none" },
            },
            Stat {
                label: "Incidents 30d",
                value: month.to_string(),
                hint: "declared".into(),
                tone: "none",
            },
            Stat {
                label: "MTTR 30d",
                value: mttr.map_or_else(|| "—".into(), human_duration),
                hint: "mean time to resolve".into(),
                tone: "none",
            },
        ],
        open,
        resolved,
    })
}

// ---------- Admin : déclaration ----------

#[derive(Template)]
#[template(path = "admin_incident_form.html")]
struct DeclarePage {
    shell: Shell,
    f: IncidentFormState,
    apps: Vec<Pick>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct NewQuery {
    app: Option<u64>,
}

pub async fn new(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    q: web::Query<NewQuery>,
) -> PageResult {
    let f = IncidentFormState {
        severity: "medium".into(),
        status: "investigating".into(),
        public: true,
        app_ids: q.app.into_iter().collect(),
        ..Default::default()
    };
    render(DeclarePage {
        shell: shell(&pool, &user, "incidents").await?,
        apps: app_picks(&pool, &f.app_ids).await?,
        f,
        error: None,
    })
}

pub async fn create(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let f = parse_form(&body)?;
    let input = NewIncident {
        title: f.title.clone(),
        severity: f.severity.clone(),
        status: f.status.clone(),
        message: f.message.clone(),
        public: f.public,
        app_ids: f.app_ids.clone(),
    };
    match incidents::declare(&pool, input, user.id).await {
        Ok(id) => Ok(redirect(&format!("/admin/incidents/{id}"))),
        Err(ApiError::BadRequest(msg)) => {
            let mut res = render(DeclarePage {
                shell: shell(&pool, &user, "incidents").await?,
                apps: app_picks(&pool, &f.app_ids).await?,
                f,
                error: Some(msg),
            })?;
            *res.status_mut() = StatusCode::BAD_REQUEST;
            Ok(res)
        }
        Err(e) => Err(e.into()),
    }
}

// ---------- Admin : détail ----------

#[derive(Template)]
#[template(path = "admin_incident.html")]
struct DetailPage {
    shell: Shell,
    i: IncidentCard,
    created_by: String,
    stages: Vec<Stage>,
    steps: Vec<StepView>,
    affected: Vec<incidents::AffectedApp>,
    alerts: Vec<(u64, String, bool)>,
    apps: Vec<Pick>,
    next_status: &'static str,
    error: Option<String>,
}

async fn detail_page(
    pool: &MySqlPool,
    user: &crate::auth::AuthUser,
    id: u64,
    error: Option<String>,
) -> PageResult {
    let incident = incidents::fetch(pool, id).await?;
    let created_by = incident.created_by.clone().unwrap_or_else(|| {
        if incident.source == "auto" {
            "nines (automatic)".into()
        } else {
            "a deleted user".into()
        }
    });
    let affected = incidents::affected(pool, id).await?;
    let selected: Vec<u64> = affected.iter().map(|a| a.id).collect();
    let alerts: Vec<(u64, String, bool)> = sqlx::query_as(
        "SELECT al.id, a.name, al.resolved_at IS NULL FROM alerts al JOIN apps a ON a.id = al.app_id WHERE al.incident_id = ? ORDER BY al.id DESC",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let at = STATUSES
        .iter()
        .position(|s| *s == incident.status)
        .unwrap_or(0);
    let failed = error.is_some();
    let mut res = render(DetailPage {
        shell: shell(pool, user, "incidents").await?,
        stages: stages(&incident.status),
        steps: step_views(incidents::steps(pool, id).await?),
        apps: app_picks(pool, &selected).await?,
        next_status: STATUSES[(at + 1).min(STATUSES.len() - 1)],
        i: cards(pool, vec![incident]).await?.remove(0),
        created_by,
        affected,
        alerts,
        error,
    })?;
    if failed {
        *res.status_mut() = StatusCode::BAD_REQUEST;
    }
    Ok(res)
}

pub async fn detail(
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    detail_page(&pool, &user, id.into_inner(), None).await
}

pub async fn post_step(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    let f = parse_form(&body)?;
    match incidents::post_step(&pool, id, &f.status, &f.message, user.id).await {
        Ok(()) => Ok(redirect(&format!("/admin/incidents/{id}"))),
        Err(ApiError::BadRequest(msg)) => detail_page(&pool, &user, id, Some(msg)).await,
        Err(e) => Err(e.into()),
    }
}

pub async fn edit(
    req: HttpRequest,
    PageAdmin(user): PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
    body: Bytes,
) -> PageResult {
    same_origin(&req)?;
    let id = id.into_inner();
    let f = parse_form(&body)?;
    let meta = incidents::IncidentMeta {
        title: f.title,
        severity: f.severity,
        public: f.public,
        app_ids: f.app_ids,
    };
    match incidents::update_meta(&pool, id, meta).await {
        Ok(()) => Ok(redirect(&format!("/admin/incidents/{id}"))),
        Err(ApiError::BadRequest(msg)) => detail_page(&pool, &user, id, Some(msg)).await,
        Err(e) => Err(e.into()),
    }
}

pub async fn delete(
    req: HttpRequest,
    _: PageAdmin,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    incidents::remove(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/incidents"))
}

// ---------- Public ----------

/// Incidents publics pour la status page : en cours, et résolus ces 7 derniers jours.
pub async fn public_summary(
    pool: &MySqlPool,
) -> Result<(Vec<IncidentCard>, Vec<IncidentCard>), sqlx::Error> {
    let open = incidents::list(pool, "open", true, None, 20)
        .await
        .map_err(api_to_sqlx)?;
    let recent: Vec<Incident> = incidents::list(pool, "resolved", true, None, 20)
        .await
        .map_err(api_to_sqlx)?
        .into_iter()
        .filter(|i| {
            i.resolved_at
                .is_some_and(|r| Utc::now() - r < chrono::Duration::days(7))
        })
        .collect();
    Ok((cards(pool, open).await?, cards(pool, recent).await?))
}

fn api_to_sqlx(e: ApiError) -> sqlx::Error {
    sqlx::Error::Protocol(e.to_string())
}

#[derive(Template)]
#[template(path = "public_incidents.html")]
struct PublicHistory {
    s: Settings,
    incidents: Vec<IncidentCard>,
    apps: Vec<(u64, String, bool)>,
    filtered: bool,
}

#[derive(Deserialize)]
pub struct HistoryQuery {
    app: Option<u64>,
}

pub async fn public_history(pool: Data<MySqlPool>, q: web::Query<HistoryQuery>) -> PageResult {
    let list = incidents::list(&pool, "all", true, q.app, 100).await?;
    let apps: Vec<(u64, String)> =
        sqlx::query_as("SELECT id, name FROM apps WHERE enabled ORDER BY name")
            .fetch_all(pool.get_ref())
            .await?;
    render(PublicHistory {
        s: settings::load(&pool).await?,
        incidents: cards(&pool, list).await?,
        apps: apps
            .into_iter()
            .map(|(id, name)| (id, name, q.app == Some(id)))
            .collect(),
        filtered: q.app.is_some(),
    })
}

#[derive(Template)]
#[template(path = "public_incident.html")]
struct PublicIncident {
    s: Settings,
    i: IncidentCard,
    steps: Vec<StepView>,
    updated_iso: String,
    updated_human: String,
}

pub async fn public_detail(pool: Data<MySqlPool>, id: web::Path<u64>) -> PageResult {
    let incident = incidents::fetch(&pool, id.into_inner()).await?;
    if !incident.public {
        return Err(ApiError::NotFound.into());
    }
    let id = incident.id;
    let steps = incidents::steps(&pool, id).await?;
    let updated = steps.first().map_or(incident.started_at, |s| s.created_at);
    render(PublicIncident {
        s: settings::load(&pool).await?,
        i: cards(&pool, vec![incident]).await?.remove(0),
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
    })
}

#[cfg(test)]
mod tests {
    use super::stages;

    #[test]
    fn stages_follow_the_current_status() {
        let s: Vec<_> = stages("identified").iter().map(|s| s.state).collect();
        assert_eq!(s, ["done", "current", "todo", "todo"]);
        let s: Vec<_> = stages("resolved").iter().map(|s| s.state).collect();
        assert_eq!(s, ["done", "done", "done", "done"]);
    }
}
