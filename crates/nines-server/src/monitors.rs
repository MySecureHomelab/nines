//! Types de moniteurs : catalogue, validation de la configuration, et exécution d'un check.
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{ApiError, ApiResult};

// ---------- Catalogue ----------

pub struct Kind {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Libellé et exemple du champ "cible".
    pub target_label: &'static str,
    pub target_placeholder: &'static str,
}

pub const KINDS: &[Kind] = &[
    Kind { key: "http", label: "HTTP(S)", description: "Status code, headers, body, keyword or JSON value, certificate.", target_label: "URL", target_placeholder: "https://example.com/health" },
    Kind { key: "tls", label: "TLS certificate", description: "Validity and days until expiry, on any TLS port.", target_label: "Host and port", target_placeholder: "example.com:443" },
    Kind { key: "tcp", label: "TCP port", description: "The port accepts connections: databases, SMTP, SSH…", target_label: "Host and port", target_placeholder: "db.internal:5432" },
    Kind { key: "ping", label: "Ping (ICMP)", description: "Host answers, packet loss and round-trip time.", target_label: "Host", target_placeholder: "10.0.0.1" },
    Kind { key: "dns", label: "DNS record", description: "A record resolves, to an expected value, and does not change.", target_label: "Domain name", target_placeholder: "example.com" },
    Kind { key: "heartbeat", label: "Heartbeat (push)", description: "Your cron or worker calls a URL; nines alerts when it goes quiet.", target_label: "", target_placeholder: "" },
];

pub fn kind(key: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.key == key)
}

pub const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
pub const RECORD_TYPES: &[&str] = &["A", "AAAA", "CNAME", "MX", "TXT", "NS", "SOA", "CAA", "SRV", "PTR"];
pub const MASK: &str = "********";

/// Options propres au type. Tout est optionnel : chaque type n'utilise que ses champs.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Config {
    // HTTP
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Une ligne par en-tête : "Nom: valeur".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// none, basic ou bearer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_secret: Option<String>,
    /// Codes acceptés : "200-299, 301" ou "2xx". Vide : le code attendu de l'app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_redirects: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore_tls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword_absent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regex: Option<String>,
    /// Chemin simple : "$.status" ou "$.items[0].state".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_expected: Option<String>,
    // HTTP + TLS
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cert_warn_days: Option<u32>,
    // Ping
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u8>,
    // DNS
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolver: Option<String>,
    /// Valeurs attendues, séparées par des virgules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_on_change: Option<bool>,
    // Heartbeat
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grace_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_token: Option<String>,
}

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

impl Config {
    pub fn warn_days(&self) -> i64 {
        i64::from(self.cert_warn_days.unwrap_or(14))
    }

    pub fn grace(&self) -> i64 {
        i64::from(self.grace_seconds.unwrap_or(60))
    }

    /// Copie pour l'API : le secret d'auth est masqué ; le token de push seulement si demandé.
    pub fn redacted(&self, hide_push: bool) -> Self {
        let mut c = self.clone();
        if c.auth_secret.is_some() {
            c.auth_secret = Some(MASK.into());
        }
        if hide_push && c.push_token.is_some() {
            c.push_token = Some(MASK.into());
        }
        c
    }
}

pub fn decrypt(blob: Option<&str>) -> Config {
    blob.and_then(crate::crypto::decrypt).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn encrypt(c: &Config) -> String {
    crate::crypto::encrypt(&serde_json::to_string(c).unwrap_or_default())
}

// ---------- Validation ----------

fn bad(m: &str) -> ApiError {
    ApiError::BadRequest(m.into())
}

/// "200-299, 301, 4xx" → plages inclusives.
pub fn parse_accepted(s: &str) -> Result<Vec<(u16, u16)>, ApiError> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let range = if let Some(d) = part.strip_suffix("xx").and_then(|d| d.parse::<u16>().ok()) {
            (d * 100, d * 100 + 99)
        } else if let Some((a, b)) = part.split_once('-') {
            (a.trim().parse().map_err(|_| bad("invalid status range"))?, b.trim().parse().map_err(|_| bad("invalid status range"))?)
        } else {
            let c: u16 = part.parse().map_err(|_| bad("accepted codes look like 200-299, 301 or 2xx"))?;
            (c, c)
        };
        if range.0 < 100 || range.1 > 599 || range.0 > range.1 {
            return Err(bad("status codes must be between 100 and 599"));
        }
        out.push(range);
    }
    if out.is_empty() {
        return Err(bad("set at least one accepted status code"));
    }
    Ok(out)
}

fn valid_host(h: &str) -> bool {
    !h.is_empty() && h.len() <= 253 && (h.parse::<IpAddr>().is_ok() || h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')))
}

/// "host:port", "[v6]:port" ou "host" (port par défaut).
pub fn split_host_port(target: &str, default_port: Option<u16>) -> Result<(String, u16), ApiError> {
    let t = target.trim();
    let (host, port) = if let Some(rest) = t.strip_prefix('[') {
        let (h, p) = rest.split_once(']').ok_or_else(|| bad("invalid IPv6 address"))?;
        (h.to_owned(), p.strip_prefix(':').map(str::to_owned))
    } else if t.matches(':').count() == 1 {
        let (h, p) = t.split_once(':').unwrap_or((t, ""));
        (h.to_owned(), Some(p.to_owned()))
    } else {
        (t.to_owned(), None)
    };
    if !valid_host(&host) {
        return Err(bad("invalid host name"));
    }
    let port = match port {
        Some(p) => p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| bad("port must be 1 to 65535"))?,
        None => default_port.ok_or_else(|| bad("add a port, like host:5432"))?,
    };
    Ok((host, port))
}

/// Vérifie la cible et normalise la config. `existing` garde le secret d'auth et le token de push.
pub fn validate(kind: &str, target: &str, mut c: Config, existing: Option<&Config>) -> ApiResult<(String, Config)> {
    let target = target.trim().to_owned();
    if c.auth_secret.as_deref() == Some(MASK) || (c.auth_secret.as_deref().is_some_and(str::is_empty) && existing.is_some()) {
        c.auth_secret = existing.and_then(|e| e.auth_secret.clone());
    }
    // Le token de push est toujours généré ici, jamais fourni par le client.
    c.push_token = existing.and_then(|e| e.push_token.clone());
    let mut out = Config::default();
    match kind {
        "http" => {
            let url = reqwest::Url::parse(&target).map_err(|_| bad("invalid url"))?;
            if !matches!(url.scheme(), "http" | "https") || target.len() > 2048 {
                return Err(bad("url must be http(s) and at most 2048 characters"));
            }
            let method = opt(&c.method).unwrap_or("GET").to_uppercase();
            if !METHODS.contains(&method.as_str()) {
                return Err(bad("unsupported HTTP method"));
            }
            out.method = (method != "GET").then_some(method);
            if let Some(h) = opt(&c.headers) {
                for line in h.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    let (name, value) = line.split_once(':').ok_or_else(|| bad("headers: one per line, as Name: value"))?;
                    reqwest::header::HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| bad("invalid header name"))?;
                    reqwest::header::HeaderValue::from_str(value.trim()).map_err(|_| bad("invalid header value"))?;
                }
                if h.len() > 8192 {
                    return Err(bad("headers are too long"));
                }
                out.headers = Some(h.to_owned());
            }
            if let Some(b) = opt(&c.body) {
                if b.len() > 65536 {
                    return Err(bad("request body must be at most 64 KB"));
                }
                out.body = Some(b.to_owned());
            }
            match opt(&c.auth).unwrap_or("none") {
                "none" => {}
                a @ ("basic" | "bearer") => {
                    if a == "basic" && opt(&c.auth_user).is_none() {
                        return Err(bad("basic auth needs a username"));
                    }
                    if opt(&c.auth_secret).is_none() {
                        return Err(bad("set the password or token"));
                    }
                    out.auth = Some(a.to_owned());
                    out.auth_user = clean(c.auth_user);
                    out.auth_secret = clean(c.auth_secret);
                }
                _ => return Err(bad("auth must be none, basic or bearer")),
            }
            if let Some(a) = opt(&c.accepted) {
                parse_accepted(a)?;
                out.accepted = Some(a.to_owned());
            }
            out.follow_redirects = c.follow_redirects.filter(|f| !f);
            out.ignore_tls = c.ignore_tls.filter(|i| *i);
            if let Some(k) = opt(&c.keyword) {
                if k.chars().count() > 500 {
                    return Err(bad("keyword is too long"));
                }
                out.keyword = Some(k.to_owned());
                out.keyword_absent = c.keyword_absent.filter(|a| *a);
            }
            if let Some(r) = opt(&c.regex) {
                regex::Regex::new(r).map_err(|e| ApiError::BadRequest(format!("invalid regex: {e}")))?;
                out.regex = Some(r.to_owned());
            }
            if let Some(p) = opt(&c.json_path) {
                parse_json_path(p)?;
                out.json_path = Some(p.to_owned());
                out.json_expected = c.json_expected.map(|v| v.trim().to_owned());
            }
            out.cert_warn_days = c.cert_warn_days.filter(|d| *d != 14);
            if out.cert_warn_days.is_some_and(|d| !(1..=365).contains(&d)) {
                return Err(bad("certificate warning must be 1 to 365 days"));
            }
            Ok((target, out))
        }
        "tls" | "tcp" => {
            let (host, port) = split_host_port(&target, (kind == "tls").then_some(443))?;
            if kind == "tls" {
                out.cert_warn_days = c.cert_warn_days.filter(|d| *d != 14);
                if out.cert_warn_days.is_some_and(|d| !(1..=365).contains(&d)) {
                    return Err(bad("certificate warning must be 1 to 365 days"));
                }
            }
            let host = if host.contains(':') { format!("[{host}]") } else { host };
            Ok((format!("{host}:{port}"), out))
        }
        "ping" => {
            if !valid_host(&target) {
                return Err(bad("invalid host name"));
            }
            out.count = c.count.filter(|n| *n != 3);
            if out.count.is_some_and(|n| !(1..=10).contains(&n)) {
                return Err(bad("send 1 to 10 pings"));
            }
            Ok((target, out))
        }
        "dns" => {
            let name = target.trim_end_matches('.');
            if !valid_host(name) || name.parse::<IpAddr>().is_ok() && opt(&c.record_type) != Some("PTR") {
                return Err(bad("invalid domain name"));
            }
            let rtype = opt(&c.record_type).unwrap_or("A").to_uppercase();
            if !RECORD_TYPES.contains(&rtype.as_str()) {
                return Err(bad("unsupported record type"));
            }
            out.record_type = (rtype != "A").then_some(rtype);
            if let Some(r) = opt(&c.resolver) {
                r.parse::<IpAddr>().map_err(|_| bad("resolver must be an IP address, like 1.1.1.1"))?;
                out.resolver = Some(r.to_owned());
            }
            out.expected = clean(c.expected);
            out.alert_on_change = c.alert_on_change.filter(|a| *a);
            Ok((name.to_owned(), out))
        }
        "heartbeat" => {
            out.grace_seconds = c.grace_seconds.filter(|g| *g != 60);
            if out.grace_seconds.is_some_and(|g| g > 86400) {
                return Err(bad("grace period must be at most 86400 seconds"));
            }
            // Le token est créé une fois et conservé (le cron l'utilise).
            out.push_token = c.push_token.or_else(|| Some(crate::auth::random_hex(24)));
            Ok((String::new(), out))
        }
        _ => Err(bad("unknown check type")),
    }
}

// ---------- JSON path ----------

#[derive(Debug, PartialEq)]
enum Seg {
    Key(String),
    Index(usize),
}

fn parse_json_path(p: &str) -> ApiResult<Vec<Seg>> {
    let rest = p.trim().strip_prefix('$').ok_or_else(|| bad("JSON path starts with $, like $.status"))?;
    let mut segs = Vec::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '.' => {
                let mut key = String::new();
                while let Some(&n) = chars.peek() {
                    if n == '.' || n == '[' {
                        break;
                    }
                    key.push(n);
                    chars.next();
                }
                if key.is_empty() {
                    return Err(bad("invalid JSON path"));
                }
                segs.push(Seg::Key(key));
            }
            '[' => {
                let mut idx = String::new();
                for n in chars.by_ref() {
                    if n == ']' {
                        break;
                    }
                    idx.push(n);
                }
                let idx = idx.trim().trim_matches('"').trim_matches('\'');
                match idx.parse::<usize>() {
                    Ok(i) => segs.push(Seg::Index(i)),
                    Err(_) if !idx.is_empty() => segs.push(Seg::Key(idx.to_owned())),
                    Err(_) => return Err(bad("invalid JSON path")),
                }
            }
            _ => return Err(bad("invalid JSON path")),
        }
    }
    Ok(segs)
}

fn json_lookup<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    parse_json_path(path).ok()?.iter().try_fold(v, |cur, seg| match seg {
        Seg::Key(k) => cur.get(k),
        Seg::Index(i) => cur.get(*i),
    })
}

fn json_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ---------- Exécution ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Up,
    Degraded,
    Down,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Up => "up",
            Status::Degraded => "degraded",
            Status::Down => "down",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub status: Status,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u32>,
    pub error: Option<String>,
    pub metric: Option<f64>,
    pub cert_expires_at: Option<DateTime<Utc>>,
    pub dns_answer: Option<String>,
}

impl Outcome {
    /// Vue JSON (API « check now », test du formulaire).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": self.status.as_str(),
            "http_status": self.http_status,
            "latency_ms": self.latency_ms,
            "metric": self.metric,
            "error": self.error.as_deref().map(readable_error),
            "error_detail": self.error,
            "cert_expires_at": self.cert_expires_at,
            "dns_answer": self.dns_answer,
        })
    }

    /// Résultat envoyé par une sonde (même forme que `to_json`).
    pub fn from_report(v: &serde_json::Value) -> Option<Self> {
        let status = match v.get("status")?.as_str()? {
            "up" => Status::Up,
            "degraded" => Status::Degraded,
            "down" => Status::Down,
            _ => return None,
        };
        let u32_of = |k: &str| v.get(k).and_then(serde_json::Value::as_u64).and_then(|n| u32::try_from(n).ok());
        Some(Self {
            status,
            http_status: u32_of("http_status").and_then(|n| u16::try_from(n).ok()),
            latency_ms: u32_of("latency_ms"),
            error: v.get("error_detail").or_else(|| v.get("error")).and_then(serde_json::Value::as_str).map(|e| truncate(e.to_owned())),
            metric: v.get("metric").and_then(serde_json::Value::as_f64),
            cert_expires_at: v.get("cert_expires_at").and_then(serde_json::Value::as_str).and_then(|d| d.parse().ok()),
            dns_answer: v.get("dns_answer").and_then(serde_json::Value::as_str).map(|d| d.chars().take(1024).collect()),
        })
    }

    fn down(msg: impl Into<String>) -> Self {
        Self { status: Status::Down, http_status: None, latency_ms: None, error: Some(truncate(msg.into())), metric: None, cert_expires_at: None, dns_answer: None }
    }

    fn up(latency: Option<u32>) -> Self {
        Self { status: Status::Up, http_status: None, latency_ms: latency, error: None, metric: None, cert_expires_at: None, dns_answer: None }
    }

    /// Passe en dégradé (si pas déjà en panne), avec la raison.
    fn degrade(&mut self, why: String) {
        if self.status == Status::Up {
            self.status = Status::Degraded;
            self.error = Some(truncate(why));
        }
    }

    fn fail(&mut self, why: String) {
        self.status = Status::Down;
        self.error = Some(truncate(why));
    }
}

fn truncate(s: String) -> String {
    s.chars().take(512).collect()
}

fn ms(d: Duration) -> u32 {
    d.as_millis().min(u128::from(u32::MAX)) as u32
}

/// Ce dont un check a besoin, indépendamment de la base.
pub struct Target<'a> {
    pub kind: &'a str,
    pub target: &'a str,
    pub config: &'a Config,
    pub expected_status: u16,
    pub timeout: Duration,
    pub degraded_ms: u32,
    pub dns_last: Option<&'a str>,
}

/// Clients HTTP partagés : un par combinaison (suivre les redirections, vérifier le TLS).
pub struct Clients {
    clients: [reqwest::Client; 4],
}

impl Clients {
    pub fn new() -> Self {
        let make = |follow: bool, verify: bool| {
            reqwest::Client::builder()
                .user_agent(concat!("nines/", env!("CARGO_PKG_VERSION")))
                .redirect(if follow { reqwest::redirect::Policy::limited(10) } else { reqwest::redirect::Policy::none() })
                .tls_danger_accept_invalid_certs(!verify)
                .tls_info(true)
                .build()
                .expect("http client")
        };
        Self { clients: [make(true, true), make(true, false), make(false, true), make(false, false)] }
    }

    fn get(&self, follow: bool, verify: bool) -> &reqwest::Client {
        &self.clients[usize::from(!follow) * 2 + usize::from(!verify)]
    }
}

impl Default for Clients {
    fn default() -> Self {
        Self::new()
    }
}

pub async fn run(t: &Target<'_>, clients: &Clients) -> Outcome {
    let mut out = match t.kind {
        "http" => http(t, clients).await,
        "tls" => tls(t).await,
        "tcp" => tcp(t).await,
        "ping" => ping(t).await,
        "dns" => dns(t).await,
        other => Outcome::down(format!("unsupported check type {other}")),
    };
    if t.degraded_ms > 0
        && let Some(l) = out.latency_ms.filter(|l| *l > t.degraded_ms) {
            out.degrade(format!("slow: {l} ms (threshold {} ms)", t.degraded_ms));
        }
    out
}

fn cert_expiry(der: &[u8]) -> Option<DateTime<Utc>> {
    let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
    DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0)
}

/// Applique la règle d'expiration : expiré = panne, sous le seuil = dégradé ; metric = jours restants.
fn apply_cert(out: &mut Outcome, expires: DateTime<Utc>, warn_days: i64) {
    let days = (expires - Utc::now()).num_seconds() as f64 / 86400.0;
    out.metric = Some((days * 10.0).floor() / 10.0);
    out.cert_expires_at = Some(expires);
    if days < 0.0 {
        out.fail("certificate has expired".into());
    } else if days < warn_days as f64 {
        out.degrade(format!("certificate expires in {} days", days.floor()));
    }
}

const MAX_BODY: usize = 1024 * 1024;

async fn http(t: &Target<'_>, clients: &Clients) -> Outcome {
    let c = t.config;
    let verify = !c.ignore_tls.unwrap_or(false);
    let client = clients.get(c.follow_redirects.unwrap_or(true), verify);
    let method = reqwest::Method::from_bytes(c.method.as_deref().unwrap_or("GET").as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut req = client.request(method, t.target).timeout(t.timeout);
    for line in c.headers.as_deref().unwrap_or("").lines() {
        if let Some((k, v)) = line.split_once(':') {
            req = req.header(k.trim(), v.trim());
        }
    }
    if let Some(b) = &c.body {
        req = req.body(b.clone());
    }
    match c.auth.as_deref() {
        Some("basic") => req = req.basic_auth(c.auth_user.clone().unwrap_or_default(), c.auth_secret.clone()),
        Some("bearer") => req = req.bearer_auth(c.auth_secret.clone().unwrap_or_default()),
        _ => {}
    }
    let start = Instant::now();
    let res = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            // Chaîne complète de l'erreur : "error sending request" seul ne dit rien.
            let mut msg = e.to_string();
            let mut src = std::error::Error::source(&e);
            while let Some(s) = src {
                msg = format!("{msg}: {s}");
                src = s.source();
            }
            return Outcome::down(msg);
        }
    };
    let code = res.status().as_u16();
    let mut out = Outcome::up(None);
    out.http_status = Some(code);
    let der = res.extensions().get::<reqwest::tls::TlsInfo>().and_then(|i| i.peer_certificate().map(<[u8]>::to_vec));

    let accepted = match &c.accepted {
        Some(a) => parse_accepted(a).unwrap_or_default(),
        None => vec![(t.expected_status, t.expected_status)],
    };
    if !accepted.iter().any(|(a, b)| (*a..=*b).contains(&code)) {
        out.fail(format!("unexpected status {code} (accepted: {})", c.accepted.clone().unwrap_or_else(|| t.expected_status.to_string())));
    }

    let needs_body = c.keyword.is_some() || c.regex.is_some() || c.json_path.is_some();
    if needs_body {
        let mut body = Vec::new();
        let mut res = res;
        loop {
            match res.chunk().await {
                Ok(Some(chunk)) => {
                    body.extend_from_slice(&chunk);
                    if body.len() >= MAX_BODY {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    out.latency_ms = Some(ms(start.elapsed()));
                    out.fail(format!("failed to read the body: {e}"));
                    return out;
                }
            }
        }
        out.latency_ms = Some(ms(start.elapsed()));
        let text = String::from_utf8_lossy(&body);
        if out.status != Status::Down
            && let Some(k) = &c.keyword {
                let found = text.contains(k.as_str());
                if c.keyword_absent.unwrap_or(false) && found {
                    out.fail(format!("found forbidden keyword “{k}”"));
                } else if !c.keyword_absent.unwrap_or(false) && !found {
                    out.fail(format!("keyword “{k}” not found"));
                }
            }
        if out.status != Status::Down
            && let Some(r) = c.regex.as_deref().and_then(|r| regex::Regex::new(r).ok())
                && !r.is_match(&text) {
                    out.fail(format!("body does not match /{}/", r.as_str()));
                }
        if out.status != Status::Down
            && let Some(p) = &c.json_path {
                match serde_json::from_str::<Value>(&text) {
                    Err(_) => out.fail("body is not valid JSON".into()),
                    Ok(v) => match (json_lookup(&v, p), &c.json_expected) {
                        (None, _) => out.fail(format!("{p} not found in the response")),
                        (Some(found), Some(exp)) if !exp.is_empty() && json_text(found) != *exp => {
                            out.fail(format!("{p} is {} (expected {exp})", json_text(found)));
                        }
                        _ => {}
                    },
                }
            }
    } else {
        out.latency_ms = Some(ms(start.elapsed()));
    }

    if verify
        && let Some(exp) = der.as_deref().and_then(cert_expiry) {
            apply_cert(&mut out, exp, c.warn_days());
        }
    out
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            Arc::new(
                rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                    .with_safe_default_protocol_versions()
                    .expect("tls versions")
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            )
        })
        .clone()
}

fn strip_brackets(h: &str) -> &str {
    h.trim_start_matches('[').trim_end_matches(']')
}

async fn tls(t: &Target<'_>) -> Outcome {
    let Ok((host, port)) = split_host_port(t.target, Some(443)) else {
        return Outcome::down("invalid target");
    };
    let host = strip_brackets(&host).to_owned();
    let start = Instant::now();
    let tcp = match tokio::time::timeout(t.timeout, tokio::net::TcpStream::connect((host.as_str(), port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Outcome::down(format!("connection failed: {e}")),
        Err(_) => return Outcome::down("connection timed out"),
    };
    let Ok(name) = rustls::pki_types::ServerName::try_from(host.clone()) else {
        return Outcome::down("invalid server name");
    };
    let connector = tokio_rustls::TlsConnector::from(tls_config());
    let stream = match tokio::time::timeout(t.timeout, connector.connect(name, tcp)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Outcome::down(format!("TLS handshake failed: {e}")),
        Err(_) => return Outcome::down("TLS handshake timed out"),
    };
    let mut out = Outcome::up(Some(ms(start.elapsed())));
    match stream.get_ref().1.peer_certificates().and_then(|c| c.first()).and_then(|c| cert_expiry(c.as_ref())) {
        Some(exp) => apply_cert(&mut out, exp, t.config.warn_days()),
        None => out.fail("no certificate presented".into()),
    }
    out
}

async fn tcp(t: &Target<'_>) -> Outcome {
    let Ok((host, port)) = split_host_port(t.target, None) else {
        return Outcome::down("invalid target");
    };
    let start = Instant::now();
    match tokio::time::timeout(t.timeout, tokio::net::TcpStream::connect((strip_brackets(&host), port))).await {
        Ok(Ok(_)) => Outcome::up(Some(ms(start.elapsed()))),
        Ok(Err(e)) => Outcome::down(format!("connection failed: {e}")),
        Err(_) => Outcome::down("connection timed out"),
    }
}

async fn resolve_ip(host: &str) -> Result<IpAddr, String> {
    if let Ok(ip) = host.parse() {
        return Ok(ip);
    }
    tokio::net::lookup_host((host, 0)).await.map_err(|e| format!("cannot resolve {host}: {e}"))?.next().map(|a| a.ip()).ok_or_else(|| format!("cannot resolve {host}"))
}

fn ping_client(ip: IpAddr) -> std::io::Result<surge_ping::Client> {
    let kind = if ip.is_ipv4() { surge_ping::ICMP::V4 } else { surge_ping::ICMP::V6 };
    // Socket ICMP "datagram" sans privilège si possible, sinon socket brute (root / CAP_NET_RAW).
    surge_ping::Client::new(&surge_ping::Config::builder().kind(kind).build())
        .or_else(|_| surge_ping::Client::new(&surge_ping::Config::builder().kind(kind).sock_type_hint(socket2::Type::RAW).build()))
}

async fn ping(t: &Target<'_>) -> Outcome {
    let ip = match resolve_ip(t.target).await {
        Ok(ip) => ip,
        Err(e) => return Outcome::down(e),
    };
    let client = match ping_client(ip) {
        Ok(c) => c,
        Err(e) => return Outcome::down(format!("cannot open an ICMP socket (needs CAP_NET_RAW): {e}")),
    };
    let count = t.config.count.unwrap_or(3).clamp(1, 10);
    let mut id = [0u8; 2];
    let _ = getrandom::fill(&mut id);
    let mut pinger = client.pinger(ip, surge_ping::PingIdentifier(u16::from_be_bytes(id))).await;
    pinger.timeout(t.timeout.min(Duration::from_secs(5)));
    let mut rtts = Vec::new();
    for seq in 0..u16::from(count) {
        if let Ok((_, rtt)) = pinger.ping(surge_ping::PingSequence(seq), &[0u8; 32]).await {
            rtts.push(rtt);
        }
    }
    let loss = 100.0 * f64::from(u16::from(count) - rtts.len() as u16) / f64::from(count);
    if rtts.is_empty() {
        let mut out = Outcome::down(format!("no reply from {ip}"));
        out.metric = Some(100.0);
        return out;
    }
    let avg = rtts.iter().sum::<Duration>() / rtts.len() as u32;
    let mut out = Outcome::up(Some(ms(avg).max(1)));
    out.metric = Some(loss);
    if loss > 0.0 {
        out.degrade(format!("{loss:.0}% packet loss"));
    }
    out
}

fn norm(v: &str) -> String {
    v.trim().trim_end_matches('.').trim_matches('"').to_lowercase()
}

async fn dns(t: &Target<'_>) -> Outcome {
    use hickory_resolver::{
        Resolver,
        config::{NameServerConfig, ResolverConfig},
        net::runtime::TokioRuntimeProvider,
        proto::rr::RecordType,
    };
    let c = t.config;
    let rtype: RecordType = c.record_type.as_deref().unwrap_or("A").parse().unwrap_or(RecordType::A);
    let builder = match c.resolver.as_deref().and_then(|r| r.parse::<IpAddr>().ok()) {
        Some(ip) => Resolver::builder_with_config(ResolverConfig::from_name_servers(vec![NameServerConfig::udp_and_tcp(ip)]), TokioRuntimeProvider::default()),
        None => match Resolver::builder(TokioRuntimeProvider::default()) {
            Ok(b) => b,
            Err(e) => return Outcome::down(format!("cannot read the system resolver: {e}")),
        },
    };
    let resolver = match builder.build() {
        Ok(r) => r,
        Err(e) => return Outcome::down(format!("resolver error: {e}")),
    };
    let start = Instant::now();
    let lookup = match tokio::time::timeout(t.timeout, resolver.lookup(t.target, rtype)).await {
        Ok(Ok(l)) => l,
        Ok(Err(e)) => return Outcome::down(format!("lookup failed: {e}")),
        Err(_) => return Outcome::down("lookup timed out"),
    };
    let mut answers: Vec<String> = lookup
        .answers()
        .iter()
        .filter(|r| r.record_type() == rtype)
        .map(|r| r.data.to_string().trim_end_matches('.').to_owned())
        .collect();
    answers.sort();
    answers.dedup();
    let mut out = Outcome::up(Some(ms(start.elapsed())));
    if answers.is_empty() {
        out.fail(format!("no {rtype} record"));
        return out;
    }
    let joined: String = answers.join(", ").chars().take(1024).collect();
    out.dns_answer = Some(joined.clone());
    if let Some(exp) = c.expected.as_deref().filter(|e| !e.trim().is_empty()) {
        let got: Vec<String> = answers.iter().map(|a| norm(a)).collect();
        let missing: Vec<&str> = exp.split(',').map(str::trim).filter(|e| !e.is_empty() && !got.contains(&norm(e))).collect();
        if !missing.is_empty() {
            out.fail(format!("expected {} but got {joined}", missing.join(", ")));
            return out;
        }
    }
    if c.alert_on_change.unwrap_or(false)
        && let Some(prev) = t.dns_last.filter(|p| *p != joined) {
            out.degrade(format!("answer changed: was {prev}"));
        }
    out
}

/// Heartbeat : en panne si rien reçu depuis l'intervalle + la marge (le check ne contacte rien).
pub fn heartbeat(last_push: Option<DateTime<Utc>>, created: DateTime<Utc>, interval: i64, grace: i64) -> Option<Outcome> {
    let deadline = interval + grace;
    let now = Utc::now();
    match last_push {
        Some(t) if (now - t).num_seconds() <= deadline => None,
        Some(t) => Some(Outcome::down(format!("no heartbeat for {}", crate::notify::human_duration((now - t).num_seconds())))),
        // Jamais reçu : on laisse le temps du premier envoi après la création.
        None if (now - created).num_seconds() <= deadline => None,
        None => Some(Outcome::down("no heartbeat received yet")),
    }
}

pub fn pushed(status_down: bool, msg: Option<String>, latency: Option<u32>) -> Outcome {
    if status_down {
        let mut o = Outcome::down(msg.unwrap_or_else(|| "reported down by the job".into()));
        o.latency_ms = latency;
        o
    } else {
        let mut o = Outcome::up(latency);
        o.error = msg.map(truncate);
        o
    }
}

/// Cause courte et lisible d'une erreur de check ; le texte complet reste en infobulle.
/// Garde un éventuel préfixe "unconfirmed failure N/M: ".
pub fn readable_error(raw: &str) -> String {
    let (prefix, rest) = match raw.split_once(": ") {
        Some((p, r)) if p.starts_with("unconfirmed failure") => (format!("{p}: "), r),
        _ => (String::new(), raw),
    };
    let l = rest.to_lowercase();
    let short = if l.contains("connection refused") {
        "Connection refused"
    } else if l.contains("timed out") || l.contains("timeout") || l.contains("deadline has elapsed") {
        "Timed out"
    } else if l.contains("dns error") || l.contains("failed to lookup") || l.contains("cannot resolve") || l.contains("name or service not known") || l.contains("nodename nor servname") {
        "DNS lookup failed"
    } else if l.contains("certificate") && (l.contains("expired") || l.contains("invalid") || l.contains("unknownissuer") || l.contains("not valid")) {
        "Invalid TLS certificate"
    } else if l.contains("handshake") {
        "TLS handshake failed"
    } else if l.contains("connection reset") {
        "Connection reset"
    } else if l.contains("no route to host") {
        "No route to host"
    } else if l.contains("network is unreachable") {
        "Network unreachable"
    } else if l.starts_with("error sending request") {
        "Request failed"
    } else {
        return raw.to_owned();
    };
    format!("{prefix}{short}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_codes() {
        assert_eq!(parse_accepted("200-299, 301").unwrap(), vec![(200, 299), (301, 301)]);
        assert_eq!(parse_accepted("2xx,4xx").unwrap(), vec![(200, 299), (400, 499)]);
        assert!(parse_accepted("700").is_err());
        assert!(parse_accepted("300-200").is_err());
        assert!(parse_accepted("").is_err());
    }

    #[test]
    fn host_port() {
        assert_eq!(split_host_port("db:5432", None).unwrap(), ("db".into(), 5432));
        assert_eq!(split_host_port("example.com", Some(443)).unwrap(), ("example.com".into(), 443));
        assert_eq!(split_host_port("[::1]:8443", None).unwrap(), ("::1".into(), 8443));
        assert!(split_host_port("db", None).is_err());
        assert!(split_host_port("db:0", None).is_err());
        assert!(split_host_port("bad host:1", None).is_err());
    }

    #[test]
    fn json_paths() {
        let v: Value = serde_json::from_str(r#"{"status":"ok","items":[{"state":"up"}],"n":3}"#).unwrap();
        assert_eq!(json_lookup(&v, "$.status").map(json_text).as_deref(), Some("ok"));
        assert_eq!(json_lookup(&v, "$.items[0].state").map(json_text).as_deref(), Some("up"));
        assert_eq!(json_lookup(&v, "$.n").map(json_text).as_deref(), Some("3"));
        assert!(json_lookup(&v, "$.missing").is_none());
        assert!(parse_json_path("status").is_err());
    }

    #[test]
    fn validation_keeps_secrets_and_creates_push_tokens() {
        let old = Config { auth: Some("bearer".into()), auth_secret: Some("s3cret".into()), ..Default::default() };
        let input = Config { auth: Some("bearer".into()), auth_secret: Some(MASK.into()), ..Default::default() };
        let (_, c) = validate("http", "https://a.b", input, Some(&old)).unwrap();
        assert_eq!(c.auth_secret.as_deref(), Some("s3cret"));
        let (t, hb) = validate("heartbeat", "ignored", Config::default(), None).unwrap();
        assert!(t.is_empty() && hb.push_token.as_ref().is_some_and(|t| t.len() == 48));
        let (_, kept) = validate("heartbeat", "", Config::default(), Some(&hb)).unwrap();
        assert_eq!(kept.push_token, hb.push_token, "token survives edits");
        assert!(validate("tcp", "db", Config::default(), None).is_err());
        assert_eq!(validate("tls", "example.com", Config::default(), None).unwrap().0, "example.com:443");
        assert!(validate("dns", "example.com", Config { record_type: Some("BOGUS".into()), ..Default::default() }, None).is_err());
    }

    #[test]
    fn readable_errors() {
        assert_eq!(readable_error("error sending request for url (https://a.b/): client error (Connect): tcp connect error: Connection refused (os error 111)"), "Connection refused");
        assert_eq!(readable_error("unconfirmed failure 1/3: connection timed out"), "unconfirmed failure 1/3: Timed out");
        assert_eq!(readable_error("error sending request for url (https://x/): dns error: failed to lookup address information"), "DNS lookup failed");
        assert_eq!(readable_error("keyword “ok” not found"), "keyword “ok” not found", "own messages stay as they are");
    }

    #[test]
    fn heartbeat_deadline() {
        let now = Utc::now();
        assert!(heartbeat(Some(now), now, 60, 60).is_none());
        assert!(heartbeat(Some(now - chrono::Duration::seconds(200)), now, 60, 60).is_some());
        assert!(heartbeat(None, now, 60, 60).is_none(), "grace after creation");
        assert!(heartbeat(None, now - chrono::Duration::seconds(500), 60, 60).is_some());
    }
}
