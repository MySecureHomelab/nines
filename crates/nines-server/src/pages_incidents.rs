//! Pages des incidents : gestion admin et pages publiques (liste, historique, détail).
// Les templates comparent des littéraux de boucle via .to_string() (askama les type en &&str).
#![allow(clippy::cmp_owned)]
use actix_web::{
    HttpRequest,
    http::StatusCode,
    web::{self, Bytes, Data},
};
use std::collections::HashMap;

use askama::Template;
use chrono::Utc;
use serde::Deserialize;
use sqlx::{MySql, MySqlPool, QueryBuilder};

use crate::error::ApiError;
use crate::incidents::{self, Incident, NewIncident, STATUSES};
use crate::notify::human_duration;
use crate::pages::{
    PageEditor, PageError, PageResult, PageViewer, Shell, Stat, human, iso, redirect, render,
    same_origin, shell,
};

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

/// Ajoute `(?, ?, …)` lié aux `ids` : clause `IN` sûre (valeurs liées, jamais interpolées).
pub fn push_in(qb: &mut QueryBuilder<MySql>, ids: &[u64]) {
    qb.push("(");
    let mut sep = qb.separated(", ");
    for id in ids {
        sep.push_bind(*id);
    }
    qb.push(")");
}

/// Dernière mise à jour (statut, message) de chaque incident, en une requête.
pub async fn last_updates(pool: &MySqlPool, ids: &[u64]) -> Result<HashMap<u64, (String, String)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut qb = QueryBuilder::new(
        "SELECT incident_id, status, message FROM (
             SELECT incident_id, CAST(status AS CHAR) AS status, message,
                    ROW_NUMBER() OVER (PARTITION BY incident_id ORDER BY created_at DESC, id DESC) AS rn
             FROM incident_updates WHERE incident_id IN ",
    );
    push_in(&mut qb, ids);
    qb.push(") t WHERE rn = 1");
    let rows: Vec<(u64, String, String)> = qb.build_query_as().fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(id, s, m)| (id, (s, m))).collect())
}

pub async fn cards(
    pool: &MySqlPool,
    list: Vec<Incident>,
) -> Result<Vec<IncidentCard>, sqlx::Error> {
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<u64> = list.iter().map(|i| i.id).collect();
    let mut qb = QueryBuilder::new(
        "SELECT ia.incident_id, a.name FROM incident_apps ia JOIN apps a ON a.id = ia.app_id WHERE ia.incident_id IN ",
    );
    push_in(&mut qb, &ids);
    qb.push(" ORDER BY a.name");
    let rows: Vec<(u64, String)> = qb.build_query_as().fetch_all(pool).await?;
    let mut apps_of: HashMap<u64, Vec<String>> = HashMap::new();
    for (id, name) in rows {
        apps_of.entry(id).or_default().push(name);
    }
    let mut last = last_updates(pool, &ids).await?;
    let mut out = Vec::with_capacity(list.len());
    for i in list {
        let apps = apps_of.remove(&i.id).unwrap_or_default();
        let last_message = last.remove(&i.id).map(|(_, m)| m).unwrap_or_default();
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

pub fn step_views(steps: Vec<incidents::Step>) -> Vec<StepView> {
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

pub async fn list(PageViewer(user): PageViewer, pool: Data<MySqlPool>) -> PageResult {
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
    PageEditor(user): PageEditor,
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
    PageEditor(user): PageEditor,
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
    PageViewer(user): PageViewer,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    detail_page(&pool, &user, id.into_inner(), None).await
}

pub async fn post_step(
    req: HttpRequest,
    PageEditor(user): PageEditor,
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
    PageEditor(user): PageEditor,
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
    _: PageEditor,
    pool: Data<MySqlPool>,
    id: web::Path<u64>,
) -> PageResult {
    same_origin(&req)?;
    incidents::remove(&pool, id.into_inner()).await?;
    Ok(redirect("/admin/incidents"))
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
