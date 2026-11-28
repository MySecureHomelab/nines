//! Abonnés des status pages : email (double opt-in), webhook Slack, webhook HTTPS.
//!
//! Les visiteurs reçoivent les incidents publics et les maintenances publiques de la page, pour
//! tous ses services ou une sélection. Les liens de confirmation et de désinscription sont signés
//! (HMAC dérivé de SECRET_KEY) : rien à stocker, rien à deviner.
use std::collections::{HashMap, HashSet};
use std::env;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use actix_web::{
    HttpRequest, HttpResponse,
    rt,
    web::{self, Bytes, Data},
};
use askama::Template;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use sqlx::{MySqlConnection, MySqlPool};
use tracing::{error, warn};

use crate::auth::{Admin, client_ip, token_hash};
use crate::crypto;
use crate::error::{ApiError, ApiResult};
use crate::pages::{PageAdmin, PageError, PageResult, Shell, redirect, render, same_origin, shell};
use crate::status_pages::{self, Chrome, StatusPage};


// ---------- Textes (langue de la page) ----------

fn t(lang: &str, key: &str) -> &'static str {
    let fr = lang == "fr";
    macro_rules! tr {
        ($($k:literal => $en:literal, $fr:literal;)*) => {
            match key { $($k => if fr { $fr } else { $en },)* _ => "" }
        };
    }
    tr! {
        "subscribe" => "Subscribe to updates", "S'abonner aux mises à jour";
        "lead" => "Get a message when an incident is declared or updated, and when a maintenance is planned.", "Recevez un message quand un incident est déclaré ou mis à jour, et quand une maintenance est planifiée.";
        "email" => "Email", "Email";
        "slack" => "Slack", "Slack";
        "webhook" => "Webhook", "Webhook";
        "email_label" => "Email address", "Adresse email";
        "slack_label" => "Slack incoming webhook URL", "URL du webhook entrant Slack";
        "webhook_label" => "HTTPS endpoint (JSON POST)", "Endpoint HTTPS (POST JSON)";
        "services" => "Services", "Services";
        "all_services" => "All services", "Tous les services";
        "button" => "Subscribe", "S'abonner";
        "sent_title" => "Check your inbox", "Vérifiez votre boîte mail";
        "sent_text" => "We sent a confirmation link. Your subscription starts once you open it.", "Nous avons envoyé un lien de confirmation. L'abonnement commence quand vous l'ouvrez.";
        "done_title" => "You are subscribed", "Vous êtes abonné";
        "done_text" => "A confirmation message was sent to this destination.", "Un message de confirmation a été envoyé à cette destination.";
        "confirmed_title" => "Subscription confirmed", "Abonnement confirmé";
        "confirmed_text" => "You will receive the next updates of this status page.", "Vous recevrez les prochaines mises à jour de cette page de statut.";
        "unsub_title" => "Unsubscribe", "Se désabonner";
        "unsub_text" => "Stop receiving updates from this status page?", "Ne plus recevoir les mises à jour de cette page de statut ?";
        "unsub_button" => "Unsubscribe", "Se désabonner";
        "unsubscribed_title" => "You are unsubscribed", "Vous êtes désabonné";
        "unsubscribed_text" => "You will not receive any more messages.", "Vous ne recevrez plus de message.";
        "invalid_title" => "Link expired or invalid", "Lien expiré ou invalide";
        "invalid_text" => "Subscribe again from the status page.", "Abonnez-vous de nouveau depuis la page de statut.";
        "confirm_subject" => "Confirm your subscription", "Confirmez votre abonnement";
        "confirm_body" => "Open this link to receive the status updates of", "Ouvrez ce lien pour recevoir les mises à jour de";
        "confirm_ignore" => "If you did not ask for it, ignore this message.", "Si vous n'êtes pas à l'origine de cette demande, ignorez ce message.";
        "welcome_body" => "You are subscribed to the status updates of", "Vous êtes abonné aux mises à jour de";
        "incident" => "Incident", "Incident";
        "maintenance" => "Scheduled maintenance", "Maintenance planifiée";
        "maintenance_started" => "Maintenance started", "Maintenance en cours";
        "affected" => "Affected services", "Services concernés";
        "view" => "View on the status page", "Voir sur la page de statut";
        "footer" => "You receive this because you subscribed to", "Vous recevez ce message car vous êtes abonné à";
        "unsubscribe" => "Unsubscribe", "Se désabonner";
        "from" => "From", "Du";
        "to" => "to", "au";
        "investigating" => "Investigating", "Investigation";
        "identified" => "Identified", "Identifié";
        "monitoring" => "Monitoring", "Surveillance";
        "resolved" => "Resolved", "Résolu";
        "low" => "low", "faible";
        "medium" => "medium", "moyenne";
        "high" => "high", "élevée";
        "critical" => "critical", "critique";
        "severity" => "severity", "sévérité";
    }
}

// ---------- Validation ----------

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::BadRequest(m.into())
}

fn valid_email(e: &str) -> bool {
    let Some((local, domain)) = e.rsplit_once('@') else { return false };
    e.len() <= 254 && !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !e.chars().any(|c| c.is_whitespace() || c == ',' || c == '<' || c == '>')
}

/// Adresses non routables sur Internet : refusées (un visiteur ne doit pas faire appeler le réseau interne).
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_documentation() || (v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])),
        IpAddr::V6(v) => v.is_loopback() || v.is_unspecified() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80 || v.to_ipv4_mapped().is_some_and(|m| is_private(IpAddr::V4(m))),
    }
}

/// URL HTTPS publique ; Slack : seulement hooks.slack.com. Vérifiée à l'abonnement et à chaque envoi.
async fn check_url(kind: &str, raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| "invalid URL".to_owned())?;
    if url.scheme() != "https" || raw.len() > 1024 || !url.username().is_empty() {
        return Err("the URL must be https".into());
    }
    let host = url.host_str().ok_or("invalid URL")?.to_owned();
    if kind == "slack" && host != "hooks.slack.com" {
        return Err("a Slack incoming webhook starts with https://hooks.slack.com/".into());
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<IpAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => tokio::net::lookup_host((host.as_str(), port)).await.map_err(|_| "this host does not resolve".to_owned())?.map(|a| a.ip()).collect(),
    };
    if addrs.is_empty() || addrs.into_iter().any(is_private) {
        return Err("this URL points to a private network".into());
    }
    Ok(url)
}

// ---------- Liens ----------

/// Racine publique de la page : son domaine personnalisé, sinon PUBLIC_URL.
fn root(p: &StatusPage) -> Option<String> {
    match &p.domain {
        Some(d) => Some(format!("https://{d}")),
        None => env::var("PUBLIC_URL").ok().filter(|u| !u.is_empty()).map(|u| u.trim_end_matches('/').to_owned()),
    }
}

/// Chemin de la page sous sa racine ("" ou "/s/<slug>").
fn base(p: &StatusPage) -> String {
    if p.is_default || p.domain.is_some() { String::new() } else { format!("/s/{}", p.slug) }
}

fn signed(p: &StatusPage, action: &str, id: u64) -> Option<String> {
    root(p).map(|r| format!("{r}/{action}/{id}/{}", crypto::sign(&format!("{action}:{id}"))))
}

// ---------- Mise en file ----------

#[derive(sqlx::FromRow)]
struct Sub {
    id: u64,
    all_apps: bool,
}

/// Abonnés confirmés de la page concernés par ces apps (aucune app = toute la page).
async fn recipients(conn: &mut MySqlConnection, page_id: u64, apps: &HashSet<u64>) -> Result<Vec<u64>, sqlx::Error> {
    let subs: Vec<Sub> = sqlx::query_as("SELECT id, all_apps FROM subscribers WHERE page_id = ? AND confirmed_at IS NOT NULL")
        .bind(page_id)
        .fetch_all(&mut *conn)
        .await?;
    let mut out = Vec::new();
    for s in subs {
        if s.all_apps || apps.is_empty() {
            out.push(s.id);
            continue;
        }
        let mine: Vec<u64> = sqlx::query_scalar("SELECT app_id FROM subscriber_apps WHERE subscriber_id = ?")
            .bind(s.id)
            .fetch_all(&mut *conn)
            .await?;
        if mine.iter().any(|a| apps.contains(a)) {
            out.push(s.id);
        }
    }
    Ok(out)
}

/// Pages ouvertes aux abonnements qui affichent au moins une de ces apps (ou toutes si aucune).
async fn pages_for(conn: &mut MySqlConnection, apps: &HashSet<u64>) -> Result<Vec<StatusPage>, sqlx::Error> {
    let mut out = Vec::new();
    for p in status_pages::subscribable(&mut *conn).await? {
        if p.all_apps {
            out.push(p);
            continue;
        }
        // Sans app concernée, l'incident n'est visible que sur les pages qui montrent tout.
        if apps.is_empty() {
            continue;
        }
        let on_page: Vec<u64> = sqlx::query_scalar("SELECT app_id FROM status_page_apps WHERE page_id = ?")
            .bind(p.id)
            .fetch_all(&mut *conn)
            .await?;
        if on_page.iter().any(|a| apps.contains(a)) {
            out.push(p);
        }
    }
    Ok(out)
}

async fn enqueue(conn: &mut MySqlConnection, subscriber: u64, event: &str, subject: &str, body: &str, link: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO subscriber_messages (subscriber_id, event, subject, body, link) VALUES (?, ?, ?, ?, ?)")
        .bind(subscriber)
        .bind(event)
        .bind(subject.chars().take(255).collect::<String>())
        .bind(body)
        .bind(link)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Incident public déclaré ou mis à jour : une mise à jour par abonné concerné.
pub async fn on_incident(conn: &mut MySqlConnection, incident_id: u64) -> Result<(), sqlx::Error> {
    let row: Option<(String, String, String, bool)> = sqlx::query_as(
        "SELECT title, CAST(severity AS CHAR), CAST(status AS CHAR), public FROM incidents WHERE id = ?",
    )
    .bind(incident_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((title, severity, status, true)) = row else { return Ok(()) };
    let message: Option<String> = sqlx::query_scalar("SELECT message FROM incident_updates WHERE incident_id = ? ORDER BY id DESC LIMIT 1")
        .bind(incident_id)
        .fetch_optional(&mut *conn)
        .await?;
    let affected: Vec<(u64, String)> = sqlx::query_as(
        "SELECT a.id, COALESCE(a.public_name, a.name) FROM incident_apps ia JOIN apps a ON a.id = ia.app_id WHERE ia.incident_id = ? ORDER BY a.name",
    )
    .bind(incident_id)
    .fetch_all(&mut *conn)
    .await?;
    let ids: HashSet<u64> = affected.iter().map(|a| a.0).collect();
    for p in pages_for(conn, &ids).await? {
        let l = p.language.as_str();
        let subject = format!("[{}] {}: {} · {}", p.title, t(l, "incident"), title, t(l, &status));
        let mut body = format!("{} · {} {}\n\n{}", t(l, &status), t(l, "severity"), t(l, &severity), message.clone().unwrap_or_default());
        if !affected.is_empty() {
            body.push_str(&format!("\n\n{}: {}", t(l, "affected"), affected.iter().map(|a| a.1.as_str()).collect::<Vec<_>>().join(", ")));
        }
        let link = root(&p).map(|r| format!("{r}{}/incidents/{incident_id}", base(&p)));
        for s in recipients(conn, p.id, &ids).await? {
            enqueue(conn, s, "incident", &subject, &body, link.as_deref()).await?;
        }
    }
    Ok(())
}

/// Maintenance publique planifiée (`phase` = "scheduled") ou commencée ("started").
pub async fn on_maintenance(conn: &mut MySqlConnection, id: u64, phase: &str) -> Result<(), sqlx::Error> {
    type Row = (String, String, DateTime<Utc>, DateTime<Utc>, bool);
    let row: Option<Row> =
        sqlx::query_as("SELECT title, message, starts_at, ends_at, public FROM maintenances WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((title, message, starts, ends, true)) = row else { return Ok(()) };
    let ids: HashSet<u64> = sqlx::query_scalar::<_, u64>("SELECT app_id FROM maintenance_apps WHERE maintenance_id = ?")
        .bind(id)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
    let fmt = |d: DateTime<Utc>| d.format("%Y-%m-%d %H:%M UTC").to_string();
    for p in pages_for(conn, &ids).await? {
        let l = p.language.as_str();
        let head = if phase == "started" { t(l, "maintenance_started") } else { t(l, "maintenance") };
        let subject = format!("[{}] {head}: {title}", p.title);
        let body = format!("{} {} {} {}\n\n{message}", t(l, "from"), fmt(starts), t(l, "to"), fmt(ends));
        let link = root(&p).map(|r| format!("{r}{}/", base(&p)));
        for s in recipients(conn, p.id, &ids).await? {
            enqueue(conn, s, "maintenance", &subject, &body, link.as_deref()).await?;
        }
    }
    Ok(())
}

// ---------- Envoi ----------

#[derive(sqlx::FromRow)]
struct Due {
    id: u64,
    attempts: u8,
    event: String,
    subject: String,
    body: String,
    link: Option<String>,
    subscriber_id: u64,
    kind: String,
    target: String,
    page_id: u64,
}

fn smtp() -> Option<Result<(lettre::AsyncSmtpTransport<lettre::Tokio1Executor>, String), String>> {
    let url = env::var("SMTP_URL").ok().filter(|u| !u.is_empty())?;
    let from = env::var("SMTP_FROM").unwrap_or_default();
    Some(
        lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::from_url(&url)
            .map(|b| (b.timeout(Some(Duration::from_secs(20))).build(), from))
            .map_err(|e| format!("invalid SMTP_URL: {e}")),
    )
}

pub fn email_enabled() -> bool {
    env::var("SMTP_URL").is_ok_and(|u| !u.is_empty()) && env::var("SMTP_FROM").is_ok_and(|f| !f.is_empty())
}

/// `footer` : phrase de bas de message (pourquoi on le reçoit, comment se désabonner).
#[allow(clippy::too_many_arguments)]
async fn deliver(http: &reqwest::Client, kind: &str, target: &str, subject: &str, body: &str, unsub: Option<&str>, footer: Option<&str>, event: &str, link: Option<&str>) -> Result<(), String> {
    match kind {
        "email" => {
            use lettre::{AsyncTransport, Message, message::header::ContentType};
            let (transport, from) = smtp().ok_or("email is not configured (SMTP_URL, SMTP_FROM)")??;
            let mut text = body.to_owned();
            if let Some(l) = link {
                text.push_str(&format!("\n\n{l}"));
            }
            if let Some(f) = footer {
                text.push_str(&format!("\n\n--\n{f}"));
            }
            let mut msg = Message::builder()
                .from(from.parse().map_err(|e| format!("invalid SMTP_FROM: {e}"))?)
                .to(target.parse().map_err(|e| format!("invalid address: {e}"))?)
                .subject(subject)
                .header(ContentType::TEXT_PLAIN);
            if let Some(u) = unsub {
                // Désinscription en un clic depuis le client mail (RFC 8058).
                msg = msg.header(ListUnsubscribe(format!("<{u}>"))).header(ListUnsubscribePost);
            }
            let msg = msg.body(text).map_err(|e| e.to_string())?;
            transport.send(msg).await.map(|_| ()).map_err(|e| e.to_string())
        }
        "slack" | "webhook" => {
            let url = check_url(kind, target).await?;
            let payload = if kind == "slack" {
                let mut text = format!("*{subject}*\n{body}");
                if let Some(l) = link {
                    text.push_str(&format!("\n<{l}|{}>", if l.contains("/incidents/") { "Details" } else { "Status page" }));
                }
                json!({ "text": text })
            } else {
                json!({ "event": event, "subject": subject, "body": body, "link": link, "unsubscribe": unsub, "sent_at": Utc::now() })
            };
            let res = http.post(url).json(&payload).send().await.map_err(|e| e.to_string())?;
            if res.status().is_success() { Ok(()) } else { Err(format!("HTTP {}", res.status().as_u16())) }
        }
        _ => Err("unknown kind".into()),
    }
}

#[derive(Clone)]
struct ListUnsubscribe(String);
impl lettre::message::header::Header for ListUnsubscribe {
    fn name() -> lettre::message::header::HeaderName {
        lettre::message::header::HeaderName::new_from_ascii_str("List-Unsubscribe")
    }
    fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.to_owned()))
    }
    fn display(&self) -> lettre::message::header::HeaderValue {
        lettre::message::header::HeaderValue::new(Self::name(), self.0.clone())
    }
}

#[derive(Clone)]
struct ListUnsubscribePost;
impl lettre::message::header::Header for ListUnsubscribePost {
    fn name() -> lettre::message::header::HeaderName {
        lettre::message::header::HeaderName::new_from_ascii_str("List-Unsubscribe-Post")
    }
    fn parse(_: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self)
    }
    fn display(&self) -> lettre::message::header::HeaderValue {
        lettre::message::header::HeaderValue::new(Self::name(), "List-Unsubscribe=One-Click".to_owned())
    }
}

const BACKOFF: [u64; 4] = [30, 300, 1800, 3600];

pub fn spawn_worker(pool: MySqlPool) {
    let http = reqwest::Client::builder()
        .user_agent(concat!("nines/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client");
    rt::spawn(async move {
        let mut tick = rt::time::interval(Duration::from_secs(5));
        let mut n: u64 = 0;
        loop {
            tick.tick().await;
            n += 1;
            if let Err(e) = tick_once(&pool, &http, n).await {
                error!("subscriber worker: {e}");
            }
        }
    });
}

async fn tick_once(pool: &MySqlPool, http: &reqwest::Client, n: u64) -> Result<(), sqlx::Error> {
    // Début des maintenances publiques : annoncé une fois (marquage conditionnel, multi-instance).
    let started: Vec<u64> = sqlx::query_scalar(
        "SELECT id FROM maintenances WHERE public AND NOT start_announced AND starts_at <= NOW(3) AND ends_at > NOW(3)",
    )
    .fetch_all(pool)
    .await?;
    for id in started {
        let mut tx = pool.begin().await?;
        let won = sqlx::query("UPDATE maintenances SET start_announced = TRUE WHERE id = ? AND NOT start_announced")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;
        if won {
            on_maintenance(&mut tx, id, "started").await?;
        }
        tx.commit().await?;
    }
    // Inscriptions jamais confirmées : oubliées après 7 jours.
    if n.is_multiple_of(720) {
        sqlx::query("DELETE FROM subscribers WHERE confirmed_at IS NULL AND created_at < NOW(3) - INTERVAL 7 DAY")
            .execute(pool)
            .await?;
    }
    let due: Vec<Due> = sqlx::query_as(
        "SELECT m.id, m.attempts, m.event, m.subject, m.body, m.link, s.id AS subscriber_id, CAST(s.kind AS CHAR) AS kind, s.target, s.page_id
         FROM subscriber_messages m JOIN subscribers s ON s.id = m.subscriber_id
         WHERE m.status = 'pending' AND m.next_attempt_at <= NOW(3) ORDER BY m.id LIMIT 25",
    )
    .fetch_all(pool)
    .await?;
    for d in due {
        let claimed = sqlx::query(
            "UPDATE subscriber_messages SET next_attempt_at = NOW(3) + INTERVAL 5 MINUTE WHERE id = ? AND status = 'pending' AND next_attempt_at <= NOW(3)",
        )
        .bind(d.id)
        .execute(pool)
        .await?;
        if claimed.rows_affected() != 1 {
            continue;
        }
        let Some(target) = crypto::decrypt(&d.target) else {
            fail(pool, d.id, 99, "cannot decrypt the destination (SECRET_KEY changed?)").await?;
            continue;
        };
        let page = status_pages::by_id(pool, d.page_id).await.ok();
        let unsub = page.as_ref().and_then(|p| signed(p, "unsubscribe", d.subscriber_id));
        let unsub = if d.event == "confirm" { None } else { unsub };
        let footer = match (&page, &unsub) {
            (Some(p), Some(u)) => Some(format!("{} {}.\n{}: {u}", t(&p.language, "footer"), p.title, t(&p.language, "unsubscribe"))),
            _ => None,
        };
        match deliver(http, &d.kind, &target, &d.subject, &d.body, unsub.as_deref(), footer.as_deref(), &d.event, d.link.as_deref()).await {
            Ok(()) => {
                sqlx::query("UPDATE subscriber_messages SET status = 'sent', attempts = attempts + 1, sent_at = NOW(3), error = NULL WHERE id = ?")
                    .bind(d.id)
                    .execute(pool)
                    .await?;
            }
            Err(e) => {
                warn!("subscriber message {} failed: {e}", d.id);
                fail(pool, d.id, d.attempts, &e).await?;
            }
        }
    }
    Ok(())
}

async fn fail(pool: &MySqlPool, id: u64, attempts: u8, err: &str) -> Result<(), sqlx::Error> {
    let err: String = err.chars().take(512).collect();
    match BACKOFF.get(usize::from(attempts)) {
        Some(wait) => sqlx::query("UPDATE subscriber_messages SET attempts = attempts + 1, error = ?, next_attempt_at = NOW(3) + INTERVAL ? SECOND WHERE id = ?")
            .bind(&err)
            .bind(wait)
            .bind(id)
            .execute(pool)
            .await
            .map(|_| ()),
        None => sqlx::query("UPDATE subscriber_messages SET status = 'failed', attempts = attempts + 1, error = ? WHERE id = ?")
            .bind(&err)
            .bind(id)
            .execute(pool)
            .await
            .map(|_| ()),
    }
}

// ---------- Pages publiques ----------

/// 10 inscriptions par IP et par heure (en mémoire, par instance).
#[derive(Default)]
pub struct SubscribeLimiter(Mutex<HashMap<IpAddr, (u32, Instant)>>);

impl SubscribeLimiter {
    fn allow(&self, ip: Option<IpAddr>) -> bool {
        let Some(ip) = ip else { return true };
        let mut map = self.0.lock().unwrap();
        if map.len() > 10_000 {
            map.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(3600));
        }
        let e = map.entry(ip).or_insert((0, Instant::now()));
        if e.1.elapsed() >= Duration::from_secs(3600) {
            *e = (0, Instant::now());
        }
        e.0 += 1;
        e.0 <= 10
    }
}

pub struct AppOpt {
    pub id: u64,
    pub name: String,
    pub checked: bool,
}

#[derive(Template)]
#[template(path = "public_subscribe.html")]
struct SubscribePage {
    c: Chrome,
    /// form, sent, done, confirmed, unsubscribe, unsubscribed, invalid
    state: &'static str,
    error: Option<String>,
    kind: String,
    target: String,
    all_apps: bool,
    apps: Vec<AppOpt>,
    email: bool,
    action: String,
}

impl SubscribePage {
    fn t(&self, key: &str) -> &'static str {
        t(&self.c.lang, key)
    }
}

async fn page_apps(pool: &MySqlPool, p: &StatusPage, checked: &[u64]) -> ApiResult<Vec<AppOpt>> {
    Ok(status_pages::public_apps(pool, p)
        .await?
        .into_iter()
        .map(|(id, name)| AppOpt { checked: checked.contains(&id), id, name })
        .collect())
}

fn page_of(p: &StatusPage, base: &str, state: &'static str) -> SubscribePage {
    SubscribePage {
        c: Chrome::of(p, base),
        state,
        error: None,
        kind: if email_enabled() { "email".into() } else { "slack".into() },
        target: String::new(),
        all_apps: true,
        apps: Vec::new(),
        email: email_enabled(),
        action: format!("{base}/subscribe"),
    }
}

pub async fn form(req: HttpRequest, pool: Data<MySqlPool>, slug: Option<web::Path<String>>) -> PageResult {
    let (p, base) = status_pages::resolve(&req, &pool, slug.as_deref().map(String::as_str)).await?;
    if !p.subscriptions {
        return Err(ApiError::NotFound.into());
    }
    let mut page = page_of(&p, &base, "form");
    page.apps = page_apps(&pool, &p, &[]).await?;
    render(page)
}

pub async fn form_slug(req: HttpRequest, pool: Data<MySqlPool>, slug: web::Path<String>) -> PageResult {
    form(req, pool, Some(slug)).await
}

pub async fn form_default(req: HttpRequest, pool: Data<MySqlPool>) -> PageResult {
    form(req, pool, None).await
}

pub async fn submit_slug(req: HttpRequest, pool: Data<MySqlPool>, limiter: Data<SubscribeLimiter>, slug: web::Path<String>, body: Bytes) -> PageResult {
    submit(req, pool, limiter, Some(slug.into_inner()), body).await
}

pub async fn submit_default(req: HttpRequest, pool: Data<MySqlPool>, limiter: Data<SubscribeLimiter>, body: Bytes) -> PageResult {
    submit(req, pool, limiter, None, body).await
}

async fn submit(req: HttpRequest, pool: Data<MySqlPool>, limiter: Data<SubscribeLimiter>, slug: Option<String>, body: Bytes) -> PageResult {
    same_origin(&req)?;
    let (p, base) = status_pages::resolve(&req, &pool, slug.as_deref()).await?;
    if !p.subscriptions {
        return Err(ApiError::NotFound.into());
    }
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(&body).map_err(|_| PageError(bad("invalid form")))?;
    let get = |k: &str| pairs.iter().find(|(key, _)| key == k).map(|(_, v)| v.trim().to_owned()).unwrap_or_default();
    let kind = get("kind");
    let target = get("target");
    let all_apps = pairs.iter().any(|(k, _)| k == "all_apps");
    let chosen: Vec<u64> = pairs.iter().filter(|(k, _)| k == "apps").filter_map(|(_, v)| v.parse().ok()).collect();

    let mut page = page_of(&p, &base, "form");
    page.kind.clone_from(&kind);
    page.target.clone_from(&target);
    page.all_apps = all_apps;
    page.apps = page_apps(&pool, &p, &chosen).await?;
    let allowed: HashSet<u64> = page.apps.iter().map(|a| a.id).collect();
    let chosen: Vec<u64> = chosen.into_iter().filter(|a| allowed.contains(a)).collect();

    let result = async {
        if !limiter.allow(client_ip(&req)) {
            return Err(ApiError::TooManyRequests);
        }
        if root(&p).is_none() {
            return Err(bad("subscriptions need PUBLIC_URL (or a custom domain) to build their links"));
        }
        if !all_apps && chosen.is_empty() {
            return Err(bad("choose at least one service"));
        }
        create(&pool, &p, &kind, &target, all_apps, &chosen).await
    }
    .await;
    match result {
        Ok(state) => {
            let mut done = page_of(&p, &base, state);
            done.kind = kind;
            render(done)
        }
        Err(ApiError::BadRequest(m) | ApiError::Conflict(m)) => {
            page.error = Some(m);
            let mut res = render(page)?;
            *res.status_mut() = actix_web::http::StatusCode::BAD_REQUEST;
            Ok(res)
        }
        Err(ApiError::TooManyRequests) => {
            page.error = Some("Too many attempts, try again later.".into());
            let mut res = render(page)?;
            *res.status_mut() = actix_web::http::StatusCode::TOO_MANY_REQUESTS;
            Ok(res)
        }
        Err(e) => Err(e.into()),
    }
}

/// Crée (ou réutilise) l'abonné. Email : confirmation par lien. Slack / webhook : message d'accueil,
/// qui doit passer pour que l'abonnement soit pris.
async fn create(pool: &MySqlPool, p: &StatusPage, kind: &str, target: &str, all_apps: bool, apps: &[u64]) -> ApiResult<&'static str> {
    let l = p.language.as_str();
    let target = match kind {
        "email" if !email_enabled() => return Err(bad("email subscriptions are not available on this page")),
        "email" if !valid_email(target) => return Err(bad("enter a valid email address")),
        "email" => target.to_lowercase(),
        "slack" | "webhook" => check_url(kind, target).await.map_err(bad)?.to_string(),
        _ => return Err(bad("choose email, Slack or webhook")),
    };
    let hash = token_hash(&format!("{kind}:{target}"));
    let existing: Option<(u64, Option<DateTime<Utc>>)> = sqlx::query_as("SELECT id, confirmed_at FROM subscribers WHERE page_id = ? AND target_hash = ?")
        .bind(p.id)
        .bind(&hash)
        .fetch_optional(pool)
        .await?;
    // Déjà confirmée : rien ne change sans son accord (sinon n'importe qui pourrait réduire ce
    // qu'une adresse reçoit). Pour changer de services : se désabonner puis se réabonner.
    if let Some((_, Some(_))) = existing {
        return Ok("done");
    }
    let mut tx = pool.begin().await?;
    let id = match existing {
        Some((id, _)) => {
            sqlx::query("UPDATE subscribers SET all_apps = ? WHERE id = ?").bind(all_apps).bind(id).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM subscriber_apps WHERE subscriber_id = ?").bind(id).execute(&mut *tx).await?;
            id
        }
        None => sqlx::query("INSERT INTO subscribers (page_id, kind, target, target_hash, all_apps) VALUES (?, ?, ?, ?, ?)")
            .bind(p.id)
            .bind(kind)
            .bind(crypto::encrypt(&target))
            .bind(&hash)
            .bind(all_apps)
            .execute(&mut *tx)
            .await?
            .last_insert_id(),
    };
    if !all_apps {
        for a in apps {
            sqlx::query("INSERT IGNORE INTO subscriber_apps (subscriber_id, app_id) VALUES (?, ?)").bind(id).bind(a).execute(&mut *tx).await?;
        }
    }
    if kind == "email" {
        // Une seule confirmation en attente à la fois (pas de spam par répétition du formulaire).
        let pending: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM subscriber_messages WHERE subscriber_id = ? AND event = 'confirm' AND created_at > NOW(3) - INTERVAL 10 MINUTE)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        if !pending {
            let link = signed(p, "subscribe/confirm", id).unwrap_or_default();
            let colon = if l == "fr" { " :" } else { ":" };
            let body = format!("{} {}{colon}\n\n{link}\n\n{}", t(l, "confirm_body"), p.title, t(l, "confirm_ignore"));
            enqueue(&mut tx, id, "confirm", &format!("[{}] {}", p.title, t(l, "confirm_subject")), &body, None).await?;
        }
        tx.commit().await?;
        return Ok("sent");
    }
    // Slack / webhook : on vérifie tout de suite que la destination accepte nos messages.
    let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).redirect(reqwest::redirect::Policy::none()).build().map_err(|_| ApiError::Internal)?;
    let unsub = signed(p, "unsubscribe", id);
    let welcome = format!("{} {}.", t(l, "welcome_body"), p.title);
    deliver(&http, kind, &target, &format!("[{}] {}", p.title, t(l, "confirmed_title")), &welcome, unsub.as_deref(), None, "subscribed", root(p).map(|r| format!("{r}{}/", base(p))).as_deref())
        .await
        .map_err(|e| bad(format!("the destination refused the test message: {e}")))?;
    sqlx::query("UPDATE subscribers SET confirmed_at = COALESCE(confirmed_at, NOW(3)) WHERE id = ?").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok("done")
}

async fn subscriber_page(pool: &MySqlPool, id: u64) -> Option<StatusPage> {
    let page_id: u64 = sqlx::query_scalar("SELECT page_id FROM subscribers WHERE id = ?").bind(id).fetch_optional(pool).await.ok()??;
    status_pages::by_id(pool, page_id).await.ok()
}

async fn invalid(req: &HttpRequest, pool: &MySqlPool) -> PageResult {
    let (p, base) = status_pages::resolve(req, pool, None).await?;
    let mut res = render(page_of(&p, &base, "invalid"))?;
    *res.status_mut() = actix_web::http::StatusCode::NOT_FOUND;
    Ok(res)
}

pub async fn confirm(req: HttpRequest, pool: Data<MySqlPool>, path: web::Path<(u64, String)>) -> PageResult {
    let (id, sig) = path.into_inner();
    let page = if crypto::verify(&format!("subscribe/confirm:{id}"), &sig) { subscriber_page(&pool, id).await } else { None };
    let Some(p) = page else { return invalid(&req, &pool).await };
    sqlx::query("UPDATE subscribers SET confirmed_at = COALESCE(confirmed_at, NOW(3)) WHERE id = ?").bind(id).execute(pool.get_ref()).await?;
    render(page_of(&p, &base(&p), "confirmed"))
}

pub async fn unsubscribe_page(req: HttpRequest, pool: Data<MySqlPool>, path: web::Path<(u64, String)>) -> PageResult {
    let (id, sig) = path.into_inner();
    let page = if crypto::verify(&format!("unsubscribe:{id}"), &sig) { subscriber_page(&pool, id).await } else { None };
    let Some(p) = page else { return invalid(&req, &pool).await };
    let mut out = page_of(&p, &base(&p), "unsubscribe");
    out.action = format!("/unsubscribe/{id}/{sig}");
    render(out)
}

/// POST : bouton de la page, ou désinscription en un clic d'un client mail (signature = autorisation).
pub async fn unsubscribe(req: HttpRequest, pool: Data<MySqlPool>, path: web::Path<(u64, String)>) -> PageResult {
    let (id, sig) = path.into_inner();
    let page = if crypto::verify(&format!("unsubscribe:{id}"), &sig) { subscriber_page(&pool, id).await } else { None };
    let Some(p) = page else { return invalid(&req, &pool).await };
    sqlx::query("DELETE FROM subscribers WHERE id = ?").bind(id).execute(pool.get_ref()).await?;
    render(page_of(&p, &base(&p), "unsubscribed"))
}

// ---------- Admin ----------

#[derive(Serialize, sqlx::FromRow)]
pub struct SubscriberRow {
    pub id: u64,
    pub page_id: u64,
    pub kind: String,
    #[serde(skip)]
    pub target_blob: String,
    #[sqlx(skip)]
    pub target: String,
    pub all_apps: bool,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// "a••••@example.com", "hooks.slack.com/…" : assez pour reconnaître, pas pour réutiliser.
fn masked(kind: &str, blob: &str) -> String {
    let v = crypto::decrypt(blob).unwrap_or_default();
    if kind == "email" {
        match v.split_once('@') {
            Some((l, d)) => format!("{}••••@{d}", l.chars().next().unwrap_or('•')),
            None => "••••".into(),
        }
    } else {
        reqwest::Url::parse(&v).ok().and_then(|u| u.host_str().map(|h| format!("{h}/…"))).unwrap_or_else(|| "••••".into())
    }
}

async fn list(pool: &MySqlPool, page_id: Option<u64>) -> ApiResult<Vec<SubscriberRow>> {
    let mut rows: Vec<SubscriberRow> = sqlx::query_as(
        "SELECT id, page_id, CAST(kind AS CHAR) AS kind, target AS target_blob, all_apps, confirmed_at, created_at
         FROM subscribers WHERE ? IS NULL OR page_id = ? ORDER BY id DESC LIMIT 1000",
    )
    .bind(page_id)
    .bind(page_id)
    .fetch_all(pool)
    .await?;
    for r in &mut rows {
        r.target = masked(&r.kind, &r.target_blob);
    }
    Ok(rows)
}

#[derive(serde::Deserialize)]
pub struct ListQuery {
    page_id: Option<u64>,
}

pub async fn api_list(_: Admin, pool: Data<MySqlPool>, q: web::Query<ListQuery>) -> ApiResult<HttpResponse> {
    Ok(HttpResponse::Ok().json(list(&pool, q.page_id).await?))
}

pub async fn api_delete(_: Admin, pool: Data<MySqlPool>, id: web::Path<u64>) -> ApiResult<HttpResponse> {
    let r = sqlx::query("DELETE FROM subscribers WHERE id = ?").bind(id.into_inner()).execute(pool.get_ref()).await?;
    if r.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(HttpResponse::NoContent().finish())
}

#[derive(Template)]
#[template(path = "admin_subscribers.html")]
struct AdminSubscribers {
    shell: Shell,
    page: StatusPage,
    rows: Vec<SubscriberRow>,
    confirmed: usize,
    sent_30d: i64,
    failed_30d: i64,
    email: bool,
}

pub async fn admin_page(PageAdmin(user): PageAdmin, pool: Data<MySqlPool>, id: web::Path<u64>) -> PageResult {
    let page = status_pages::by_id(&pool, id.into_inner()).await?;
    let rows = list(&pool, Some(page.id)).await?;
    let (sent_30d, failed_30d): (i64, i64) = sqlx::query_as(
        "SELECT CAST(COALESCE(SUM(m.status = 'sent'), 0) AS SIGNED), CAST(COALESCE(SUM(m.status = 'failed'), 0) AS SIGNED)
         FROM subscriber_messages m JOIN subscribers s ON s.id = m.subscriber_id WHERE s.page_id = ? AND m.created_at > NOW(3) - INTERVAL 30 DAY",
    )
    .bind(page.id)
    .fetch_one(pool.get_ref())
    .await?;
    render(AdminSubscribers {
        shell: shell(&pool, &user, "status_pages").await?,
        confirmed: rows.iter().filter(|r| r.confirmed_at.is_some()).count(),
        rows,
        page,
        sent_30d,
        failed_30d,
        email: email_enabled(),
    })
}

pub async fn admin_delete(req: HttpRequest, PageAdmin(_): PageAdmin, pool: Data<MySqlPool>, path: web::Path<(u64, u64)>) -> PageResult {
    same_origin(&req)?;
    let (page_id, id) = path.into_inner();
    sqlx::query("DELETE FROM subscribers WHERE id = ? AND page_id = ?").bind(id).bind(page_id).execute(pool.get_ref()).await?;
    Ok(redirect(&format!("/admin/status-pages/{page_id}/subscribers")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_and_private_networks() {
        assert!(valid_email("ops@example.com"));
        assert!(!valid_email("ops@localhost"));
        assert!(!valid_email("a b@example.com"));
        assert!(!valid_email("a@b.com, c@d.com"));
        for ip in ["10.0.0.1", "192.168.1.2", "127.0.0.1", "169.254.1.1", "100.64.0.1", "::1", "fd00::1", "fe80::1", "::ffff:10.0.0.1"] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "2606:4700::1111"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn every_text_is_translated() {
        for k in ["subscribe", "lead", "confirm_subject", "unsubscribe", "maintenance_started", "investigating", "critical"] {
            assert!(!t("en", k).is_empty() && !t("fr", k).is_empty(), "{k}");
        }
    }
}
