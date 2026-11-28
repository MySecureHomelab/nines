//! Journal d'audit : toute requête qui modifie quelque chose est tracée (qui, quoi, résultat, IP).
use actix_web::{
    Error, HttpResponse,
    body::MessageBody,
    dev::{ServiceRequest, ServiceResponse},
    http::Method,
    middleware::Next,
    web::{self, Data},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::MySqlPool;
use tracing::error;

use crate::auth::{self, Admin};
use crate::error::ApiResult;

/// Libellé lisible pour les actions courantes ; sinon "MÉTHODE motif".
fn label(method: &Method, pattern: &str, status: u16) -> String {
    let m = method.as_str();
    let login = matches!(pattern, "/login" | "/api/auth/login" | "/login/2fa");
    if login && status >= 400 {
        return "Failed sign-in".into();
    }
    let known = match (m, pattern) {
        ("POST", "/login") | ("POST", "/api/auth/login") => "Signed in",
        ("POST", "/login/2fa") => "Completed 2FA sign-in",
        ("POST", "/logout") | ("POST", "/api/auth/logout") => "Signed out",
        ("POST", "/register") | ("POST", "/api/auth/register") => "Registered",
        ("POST", "/account/password") | ("PUT", "/api/auth/password") => "Changed password",
        ("POST", "/admin/apps/new") | ("POST", "/api/apps") => "Created app",
        ("POST", "/admin/apps/{id}/edit") | ("PATCH", "/api/apps/{id}") => "Updated app",
        ("POST", "/admin/apps/{id}/delete") | ("DELETE", "/api/apps/{id}") => "Deleted app",
        ("POST", "/admin/apps/{id}/toggle") => "Paused or resumed app",
        ("POST", "/admin/channels/new/{kind}") | ("POST", "/api/channels") => "Created channel",
        ("POST", "/admin/channels/{id}") | ("PUT", "/api/channels/{id}") => "Updated channel",
        ("POST", "/admin/channels/{id}/delete") | ("DELETE", "/api/channels/{id}") => {
            "Deleted channel"
        }
        ("POST", "/admin/incidents/new") | ("POST", "/api/incidents") => "Declared incident",
        ("POST", "/admin/incidents/{id}/steps") | ("POST", "/api/incidents/{id}/updates") => {
            "Posted incident update"
        }
        ("POST", "/admin/alerts/{id}/ack") | ("POST", "/api/alerts/{id}/ack") => {
            "Acknowledged alert"
        }
        ("POST", "/admin/users") | ("POST", "/api/users") => "Created user",
        ("POST", "/admin/users/{id}/role") | ("PATCH", "/api/users/{id}") => "Changed user role",
        ("POST", "/admin/users/{id}/delete") | ("DELETE", "/api/users/{id}") => "Deleted user",
        ("POST", "/account/tokens") | ("POST", "/api/tokens") => "Created API token",
        ("POST", "/admin/settings") | ("PUT", "/api/settings") => "Updated settings",
        ("POST", "/admin/groups") | ("POST", "/api/groups") => "Created group",
        ("POST", "/admin/groups/{id}/rename") | ("PATCH", "/api/groups/{id}") => "Renamed group",
        ("POST", "/admin/groups/{id}/delete") | ("DELETE", "/api/groups/{id}") => "Deleted group",
        ("POST", "/admin/groups/{id}/collapse") => "Toggled group collapse",
        ("POST", "/admin/reorder/{what}") => "Reordered status page",
        ("POST", "/admin/channels/{id}/test") | ("POST", "/api/channels/{id}/test") => {
            "Sent test notification"
        }
        ("POST", "/admin/deliveries/{id}/retry") | ("POST", "/api/deliveries/{id}/retry") => {
            "Retried notification"
        }
        ("POST", "/admin/incidents/{id}/edit") | ("PATCH", "/api/incidents/{id}") => {
            "Edited incident"
        }
        ("POST", "/admin/incidents/{id}/delete") | ("DELETE", "/api/incidents/{id}") => {
            "Deleted incident"
        }
        ("POST", "/admin/maintenance/new") | ("POST", "/api/maintenances") => {
            "Scheduled maintenance"
        }
        ("POST", "/admin/maintenance/{id}") | ("PUT", "/api/maintenances/{id}") => {
            "Updated maintenance"
        }
        ("POST", "/admin/maintenance/{id}/end") => "Ended maintenance",
        ("POST", "/admin/maintenance/{id}/delete") | ("DELETE", "/api/maintenances/{id}") => {
            "Deleted maintenance"
        }
        ("POST", "/admin/oncall") | ("POST", "/api/oncall") => "Created on-call schedule",
        ("POST", "/admin/oncall/{id}") | ("PUT", "/api/oncall/{id}") => "Updated on-call schedule",
        ("POST", "/admin/oncall/{id}/delete") | ("DELETE", "/api/oncall/{id}") => {
            "Deleted on-call schedule"
        }
        ("POST", "/admin/status-pages/new") => "Created status page",
        ("POST", "/admin/status-pages/{id}") => "Updated status page",
        ("POST", "/admin/status-pages/{id}/default") => "Changed default status page",
        ("POST", "/admin/status-pages/{id}/delete") => "Deleted status page",
        ("POST", "/admin/status-pages/{id}/logo") => "Uploaded status page logo",
        ("POST", "/admin/status-pages/{id}/logo/delete") => "Removed status page logo",
        ("POST", "/admin/backup/import") | ("POST", "/api/backup") => "Imported backup",
        ("POST", "/api/sync") => "Synced declared monitors",
        ("POST", "/admin/integrations") | ("POST", "/api/inbound-hooks") => "Created integration",
        ("POST", "/admin/probes") | ("POST", "/api/probes") => "Created probe",
        ("POST", "/admin/probes/{id}/delete") | ("DELETE", "/api/probes/{id}") => "Deleted probe",
        ("POST", "/admin/integrations/{id}/delete") | ("DELETE", "/api/inbound-hooks/{id}") => "Deleted integration",
        ("POST", "/admin/status-pages/{id}/subscribers/{sid}/delete") | ("DELETE", "/api/subscribers/{id}") => "Removed subscriber",
        ("POST", "/admin/apps/{id}/check") | ("POST", "/api/apps/{id}/check") => "Ran check now",
        ("POST", "/admin/apps/test") => "Tested app settings",
        ("POST", "/admin/users/{id}/reset-2fa") => "Reset user 2FA",
        ("POST", "/account/tokens/{id}/delete") | ("DELETE", "/api/tokens/{id}") => {
            "Revoked API token"
        }
        ("POST", "/account/2fa/start") => "Started 2FA setup",
        ("POST", "/account/2fa/confirm") => "Turned on 2FA",
        ("POST", "/account/2fa/disable") => "Turned off 2FA",
        _ => "",
    };
    if known.is_empty() {
        format!("{m} {pattern}")
    } else {
        known.to_owned()
    }
}

pub async fn middleware(
    req: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    let path = req.path().to_owned();
    let tracked = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && [
            "/admin",
            "/api",
            "/account",
            "/login",
            "/logout",
            "/register",
        ]
        .iter()
        .any(|p| path.starts_with(p))
        // Rapports des sondes : machine à machine, toutes les quelques secondes.
        && !path.starts_with("/api/probe/");
    if !tracked {
        return next.call(req).await;
    }
    // Identité résolue avant l'appel : un logout supprime la session.
    let user = auth::current_user(req.request()).await;
    let ip = auth::client_ip(req.request()).map(|ip| ip.to_string());
    let pool = req.app_data::<Data<MySqlPool>>().cloned();
    let method = req.method().clone();
    let res = next.call(req).await?;
    let pattern = res
        .request()
        .match_pattern()
        .unwrap_or_else(|| path.clone());
    if let Some(pool) = pool {
        let status = res.status().as_u16();
        // Login réussi : l'identité est celle de la session que la réponse vient d'ouvrir.
        let user = match user {
            Some(u) => Some(u),
            None if status < 400 => match res.response().cookies().find(|c| c.name() == auth::COOKIE && !c.value().is_empty()) {
                Some(c) => sqlx::query_as::<_, auth::AuthUser>(
                    "SELECT u.id, u.email, CAST(u.role AS CHAR) AS role FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ?",
                )
                .bind(auth::token_hash(c.value()))
                .fetch_optional(pool.get_ref())
                .await
                .ok()
                .flatten(),
                None => None,
            },
            None => None,
        };
        let actor = user
            .as_ref()
            .map_or_else(|| "anonymous".to_owned(), |u| u.email.clone());
        let result = sqlx::query("INSERT INTO audit_log (user_id, actor, action, target, status, ip) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(user.map(|u| u.id))
            .bind(actor)
            .bind(label(&method, &pattern, status))
            .bind(path.chars().take(255).collect::<String>())
            .bind(status)
            .bind(ip)
            .execute(pool.get_ref())
            .await;
        if let Err(e) = result {
            error!("audit insert failed: {e}");
        }
    }
    Ok(res)
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Entry {
    pub id: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub status: u16,
    pub ip: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Page de résultats, du plus récent au plus ancien ; `before` = id du dernier élément vu.
pub async fn list(
    pool: &MySqlPool,
    before: Option<u64>,
    actor: Option<&str>,
    limit: u32,
) -> ApiResult<Vec<Entry>> {
    Ok(sqlx::query_as(
        "SELECT id, actor, action, target, status, ip, created_at FROM audit_log
         WHERE (? IS NULL OR id < ?) AND (? IS NULL OR actor = ?) ORDER BY id DESC LIMIT ?",
    )
    .bind(before)
    .bind(before)
    .bind(actor)
    .bind(actor)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

#[derive(Deserialize)]
pub struct Query {
    before: Option<u64>,
    actor: Option<String>,
    limit: Option<u32>,
}

pub async fn api_list(
    _: Admin,
    pool: Data<MySqlPool>,
    q: web::Query<Query>,
) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(
        list(
            &pool,
            q.before,
            q.actor.as_deref(),
            q.limit.unwrap_or(100).clamp(1, 1000),
        )
        .await?,
    ))
}
