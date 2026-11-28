//! Canaux de notification : catalogue des types, rendu des messages, envoi, et worker de la file.
use std::time::Duration;

use actix_web::rt;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::Sha256;
use sqlx::MySqlPool;
use tracing::{error, info, warn};

use crate::auth::{hex, random_hex};
use crate::crypto;

// ---------- Catalogue ----------

#[derive(Clone, Copy, PartialEq)]
pub enum FieldType {
    Text,
    Secret,
    Url,
    Number,
    Select(&'static [(&'static str, &'static str)]),
}

pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub ty: FieldType,
    pub required: bool,
    pub placeholder: &'static str,
    pub help: &'static str,
    pub default: &'static str,
}

pub struct Kind {
    pub key: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub fields: &'static [Field],
}

const fn f(
    key: &'static str,
    label: &'static str,
    ty: FieldType,
    required: bool,
    placeholder: &'static str,
    help: &'static str,
) -> Field {
    Field {
        key,
        label,
        ty,
        required,
        placeholder,
        help,
        default: "",
    }
}

const fn fd(
    key: &'static str,
    label: &'static str,
    ty: FieldType,
    default: &'static str,
    help: &'static str,
) -> Field {
    Field {
        key,
        label,
        ty,
        required: true,
        placeholder: default,
        help,
        default,
    }
}

use FieldType::{Number, Secret, Select, Text, Url};

const WEBHOOK_URL: Field = f(
    "webhook_url",
    "Webhook URL",
    Secret,
    true,
    "https://…",
    "Kept encrypted, never shown again.",
);
const SEVERITY: &[(&str, &str)] = &[
    ("critical", "Critical"),
    ("error", "Error"),
    ("warning", "Warning"),
    ("info", "Info"),
];
const PRIORITY_5: &[(&str, &str)] = &[
    ("5", "5 · Max"),
    ("4", "4 · High"),
    ("3", "3 · Default"),
    ("2", "2 · Low"),
    ("1", "1 · Min"),
];

pub const CATEGORIES: &[&str] = &[
    "Chat",
    "Incident management",
    "Push",
    "Email & SMS",
    "Developer",
];

pub const KINDS: &[Kind] = &[
    Kind {
        key: "slack",
        label: "Slack",
        category: "Chat",
        description: "Incoming webhook, color-coded messages.",
        fields: &[WEBHOOK_URL],
    },
    Kind {
        key: "discord",
        label: "Discord",
        category: "Chat",
        description: "Channel webhook with rich embeds.",
        fields: &[WEBHOOK_URL],
    },
    Kind {
        key: "teams",
        label: "Microsoft Teams",
        category: "Chat",
        description: "Workflows webhook, Adaptive Cards.",
        fields: &[f(
            "webhook_url",
            "Workflow URL",
            Secret,
            true,
            "https://…logic.azure.com/…",
            "Teams › Workflows › “Post to a channel when a webhook request is received”.",
        )],
    },
    Kind {
        key: "telegram",
        label: "Telegram",
        category: "Chat",
        description: "Bot message to a chat, group or channel.",
        fields: &[
            f(
                "bot_token",
                "Bot token",
                Secret,
                true,
                "123456:ABC-DEF…",
                "From @BotFather.",
            ),
            f(
                "chat_id",
                "Chat ID",
                Text,
                true,
                "-1001234567890",
                "User, group or channel id. Add the bot to the chat first.",
            ),
            fd(
                "api_url",
                "API URL",
                Url,
                "https://api.telegram.org",
                "Change only for a self-hosted Bot API server.",
            ),
        ],
    },
    Kind {
        key: "mattermost",
        label: "Mattermost",
        category: "Chat",
        description: "Incoming webhook with attachments.",
        fields: &[
            WEBHOOK_URL,
            f(
                "channel",
                "Channel override",
                Text,
                false,
                "town-square",
                "Optional, the webhook default is used otherwise.",
            ),
        ],
    },
    Kind {
        key: "rocketchat",
        label: "Rocket.Chat",
        category: "Chat",
        description: "Incoming webhook integration.",
        fields: &[WEBHOOK_URL],
    },
    Kind {
        key: "google_chat",
        label: "Google Chat",
        category: "Chat",
        description: "Space webhook (Apps & integrations).",
        fields: &[WEBHOOK_URL],
    },
    Kind {
        key: "matrix",
        label: "Matrix",
        category: "Chat",
        description: "Message to a room via the client API.",
        fields: &[
            f(
                "homeserver",
                "Homeserver URL",
                Url,
                true,
                "https://matrix.org",
                "",
            ),
            f(
                "room_id",
                "Room ID",
                Text,
                true,
                "!abcdef:matrix.org",
                "Internal room id, not the alias. The bot user must be in the room.",
            ),
            f(
                "access_token",
                "Access token",
                Secret,
                true,
                "syt_…",
                "Token of a dedicated bot user.",
            ),
        ],
    },
    Kind {
        key: "signal",
        label: "Signal",
        category: "Chat",
        description: "Through a signal-cli REST API server.",
        fields: &[
            f(
                "api_url",
                "signal-cli REST API URL",
                Url,
                true,
                "http://signal-api:8080",
                "github.com/bbernhard/signal-cli-rest-api",
            ),
            f(
                "number",
                "Sender number",
                Text,
                true,
                "+33600000000",
                "Registered number.",
            ),
            f(
                "recipients",
                "Recipients",
                Text,
                true,
                "+33611111111, +33622222222",
                "Comma separated numbers or group ids.",
            ),
        ],
    },
    Kind {
        key: "pagerduty",
        label: "PagerDuty",
        category: "Incident management",
        description: "Events API v2: triggers, then auto-resolves.",
        fields: &[
            f(
                "routing_key",
                "Integration key",
                Secret,
                true,
                "32 characters",
                "Service › Integrations › Events API v2.",
            ),
            fd("severity", "Severity", Select(SEVERITY), "critical", ""),
        ],
    },
    Kind {
        key: "opsgenie",
        label: "Opsgenie",
        category: "Incident management",
        description: "Creates and closes alerts.",
        fields: &[
            f(
                "api_key",
                "API key",
                Secret,
                true,
                "API integration key",
                "Settings › Integrations › API.",
            ),
            fd(
                "region",
                "Region",
                Select(&[("us", "US"), ("eu", "EU")]),
                "us",
                "",
            ),
            fd(
                "priority",
                "Priority",
                Select(&[
                    ("P1", "P1 · Critical"),
                    ("P2", "P2 · High"),
                    ("P3", "P3 · Moderate"),
                    ("P4", "P4 · Low"),
                    ("P5", "P5 · Info"),
                ]),
                "P1",
                "",
            ),
        ],
    },
    Kind {
        key: "grafana_oncall",
        label: "Grafana OnCall",
        category: "Incident management",
        description: "Formatted webhook integration, auto-resolve.",
        fields: &[f(
            "webhook_url",
            "Integration URL",
            Secret,
            true,
            "https://oncall…/integrations/v1/formatted_webhook/…",
            "",
        )],
    },
    Kind {
        key: "incident_io",
        label: "incident.io",
        category: "Incident management",
        description: "HTTP alert source, firing and resolved.",
        fields: &[
            f(
                "url",
                "Alert source URL",
                Url,
                true,
                "https://api.incident.io/v2/alert_events/http/…",
                "",
            ),
            f(
                "token",
                "Bearer token",
                Secret,
                true,
                "",
                "Shown when creating the HTTP alert source.",
            ),
        ],
    },
    Kind {
        key: "ntfy",
        label: "ntfy",
        category: "Push",
        description: "Push to phones, self-hosted or ntfy.sh.",
        fields: &[
            fd("server", "Server", Url, "https://ntfy.sh", ""),
            f(
                "topic",
                "Topic",
                Text,
                true,
                "nines-alerts",
                "Pick a hard-to-guess name on public servers.",
            ),
            f(
                "token",
                "Access token",
                Secret,
                false,
                "tk_…",
                "Only for protected topics.",
            ),
            fd("priority", "Priority", Select(PRIORITY_5), "5", ""),
        ],
    },
    Kind {
        key: "gotify",
        label: "Gotify",
        category: "Push",
        description: "Self-hosted push server.",
        fields: &[
            f(
                "server",
                "Server",
                Url,
                true,
                "https://gotify.example.com",
                "",
            ),
            f(
                "token",
                "Application token",
                Secret,
                true,
                "",
                "Apps › create an application.",
            ),
            fd(
                "priority",
                "Priority",
                Number,
                "8",
                "0 to 10. 8+ rings on Android.",
            ),
        ],
    },
    Kind {
        key: "pushover",
        label: "Pushover",
        category: "Push",
        description: "Mobile push, with emergency priority.",
        fields: &[
            f("user_key", "User or group key", Secret, true, "", ""),
            f("app_token", "Application token", Secret, true, "", ""),
            fd(
                "priority",
                "Priority",
                Select(&[
                    ("2", "Emergency · repeats until acknowledged"),
                    ("1", "High"),
                    ("0", "Normal"),
                    ("-1", "Low"),
                ]),
                "1",
                "",
            ),
        ],
    },
    Kind {
        key: "email",
        label: "Email",
        category: "Email & SMS",
        description: "Any SMTP server.",
        fields: &[
            f("host", "SMTP host", Text, true, "smtp.example.com", ""),
            fd(
                "port",
                "Port",
                Number,
                "587",
                "587 STARTTLS · 465 TLS · 25 none",
            ),
            fd(
                "security",
                "Security",
                Select(&[
                    ("starttls", "STARTTLS"),
                    ("tls", "TLS"),
                    ("none", "None (local relay only)"),
                ]),
                "starttls",
                "",
            ),
            f("username", "Username", Text, false, "", ""),
            f("password", "Password", Secret, false, "", ""),
            f("from", "From", Text, true, "nines <alerts@example.com>", ""),
            f(
                "to",
                "To",
                Text,
                true,
                "ops@example.com, oncall@example.com",
                "Comma separated.",
            ),
        ],
    },
    Kind {
        key: "twilio",
        label: "Twilio SMS",
        category: "Email & SMS",
        description: "Text messages for critical on-call.",
        fields: &[
            f("account_sid", "Account SID", Text, true, "AC…", ""),
            f("auth_token", "Auth token", Secret, true, "", ""),
            f(
                "from",
                "From number",
                Text,
                true,
                "+15005550006",
                "A Twilio number or messaging service SID.",
            ),
            f(
                "to",
                "To",
                Text,
                true,
                "+33600000000",
                "Comma separated numbers.",
            ),
        ],
    },
    Kind {
        key: "webhook",
        label: "Webhook",
        category: "Developer",
        description: "Signed JSON POST to any URL.",
        fields: &[
            f(
                "url",
                "URL",
                Url,
                true,
                "https://example.com/hooks/nines",
                "",
            ),
            f(
                "secret",
                "Signing secret",
                Secret,
                false,
                "",
                "Signs the body: X-Nines-Signature: sha256=HMAC(secret, body).",
            ),
        ],
    },
    Kind {
        key: "apprise",
        label: "Apprise",
        category: "Developer",
        description: "100+ more services via an Apprise API server.",
        fields: &[
            f(
                "api_url",
                "Apprise API notify URL",
                Url,
                true,
                "http://apprise:8000/notify/nines",
                "Stateful key URL, or /notify with the URLs below.",
            ),
            f(
                "urls",
                "Apprise URLs",
                Secret,
                false,
                "tgram://…, mailto://…",
                "Optional when the key already has URLs configured.",
            ),
        ],
    },
];

pub fn kind(key: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.key == key)
}

pub const MASK: &str = "********";

/// Valide une config contre son type. `existing` permet de garder les secrets non ressaisis.
pub fn validate_config(
    kind: &Kind,
    input: &Map<String, Value>,
    existing: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for field in kind.fields {
        let raw = input
            .get(field.key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let keep = field.ty == FieldType::Secret && (raw.is_empty() || raw == MASK);
        let value = if keep {
            existing
                .and_then(|e| e.get(field.key))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        } else if raw.is_empty() {
            field.default.to_owned()
        } else {
            raw
        };
        if value.is_empty() {
            if field.required {
                return Err(format!("{} is required", field.label));
            }
            continue;
        }
        if value.len() > 2048 {
            return Err(format!("{} is too long", field.label));
        }
        match field.ty {
            FieldType::Url => match reqwest::Url::parse(&value) {
                Ok(u) if matches!(u.scheme(), "http" | "https") => {}
                _ => return Err(format!("{} must be an http(s) URL", field.label)),
            },
            FieldType::Number if value.parse::<i64>().is_err() => {
                return Err(format!("{} must be a number", field.label));
            }
            FieldType::Select(opts) if !opts.iter().any(|(v, _)| *v == value) => {
                return Err(format!("{} has an invalid value", field.label));
            }
            // Les webhooks secrets doivent rester des URLs valides.
            FieldType::Secret
                if field.key.ends_with("url")
                    && !reqwest::Url::parse(&value)
                        .is_ok_and(|u| matches!(u.scheme(), "http" | "https")) =>
            {
                return Err(format!("{} must be an http(s) URL", field.label));
            }
            _ => {}
        }
        out.insert(field.key.to_owned(), Value::String(value));
    }
    Ok(out)
}

/// Config renvoyée par l'API : secrets masqués.
pub fn redact(kind: &Kind, cfg: &Map<String, Value>) -> Map<String, Value> {
    let mut out = cfg.clone();
    for field in kind.fields.iter().filter(|f| f.ty == FieldType::Secret) {
        if out.contains_key(field.key) {
            out.insert(field.key.to_owned(), Value::String(MASK.into()));
        }
    }
    out
}

pub fn encrypt_config(cfg: &Map<String, Value>) -> String {
    crypto::encrypt(&Value::Object(cfg.clone()).to_string())
}

pub fn decrypt_config(blob: &str) -> Map<String, Value> {
    crypto::decrypt(blob)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

// ---------- Événement ----------

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Event {
    /// down, up, reminder, incident ou test.
    pub event: String,
    pub instance: String,
    pub app_id: Option<u64>,
    pub app_name: String,
    pub app_url: String,
    pub group: Option<String>,
    pub alert_id: Option<u64>,
    pub started_at: Option<DateTime<Utc>>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub cause: Option<String>,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u32>,
    pub link: Option<String>,
    #[serde(default)]
    pub incident_id: Option<u64>,
    #[serde(default)]
    pub incident_title: Option<String>,
    #[serde(default)]
    pub incident_status: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    /// Personnes d'astreinte au moment de l'événement.
    #[serde(default)]
    pub on_call: Option<String>,
    /// Titre et corps rendus depuis le template du canal (appliqués à l'envoi).
    #[serde(skip)]
    pub custom_title: Option<String>,
    #[serde(skip)]
    pub custom_body: Option<String>,
}

pub fn human_duration(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        3600..86400 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        _ => format!("{}d {}h", s / 86400, s % 86400 / 3600),
    }
}

impl Event {
    pub fn test(instance: &str, kind_label: &str, link: Option<String>) -> Self {
        Self {
            event: "test".into(),
            instance: instance.into(),
            app_name: format!("{kind_label} channel"),
            started_at: Some(Utc::now()),
            link,
            ..Default::default()
        }
    }

    /// "problem" (panne, rappel, incident en cours), "recovery" (retour, incident résolu) ou "test".
    pub fn phase(&self) -> &'static str {
        match self.event.as_str() {
            "down" | "reminder" => "problem",
            "up" => "recovery",
            "incident" if self.incident_status.as_deref() == Some("resolved") => "recovery",
            "incident" => "problem",
            _ => "test",
        }
    }

    fn is_down(&self) -> bool {
        self.phase() == "problem"
    }

    fn duration(&self) -> Option<i64> {
        Some((self.resolved_at? - self.started_at?).num_seconds())
    }

    /// Clé stable entre l'ouverture et la résolution (PagerDuty, Opsgenie, OnCall, incident.io).
    fn dedup_key(&self) -> String {
        match (self.alert_id, self.incident_id) {
            (Some(id), _) => format!("nines-alert-{id}"),
            (None, Some(id)) => format!("nines-incident-{id}"),
            _ => format!(
                "nines-test-{}",
                self.started_at.map_or(0, |t| t.timestamp())
            ),
        }
    }

    fn default_title(&self) -> String {
        let incident = self.incident_title.clone().unwrap_or_default();
        match self.event.as_str() {
            "down" => format!("🔴 {} is down", self.app_name),
            "up" => format!("🟢 {} is back up", self.app_name),
            "reminder" => format!("⏰ {} is still down", self.app_name),
            "incident" if self.phase() == "recovery" => format!("✅ Resolved: {incident}"),
            "incident" => {
                let icon = match self.severity.as_deref() {
                    Some("critical") => "🔴",
                    Some("high") => "🟠",
                    Some("medium") => "🟡",
                    _ => "🔵",
                };
                format!("{icon} Incident: {incident}")
            }
            _ => format!("🔔 Test notification from {}", self.instance),
        }
    }

    fn default_lines(&self) -> Vec<String> {
        let mut l = Vec::new();
        match self.event.as_str() {
            "down" => {
                l.extend(self.cause.clone());
                if let Some(t) = self.started_at {
                    l.push(format!("Since {}", t.format("%Y-%m-%d %H:%M:%S UTC")));
                }
            }
            "reminder" => {
                if let Some(t) = self.started_at {
                    l.push(format!(
                        "Down for {}, not acknowledged",
                        human_duration((Utc::now() - t).num_seconds())
                    ));
                }
                l.extend(self.cause.clone());
            }
            "up" => {
                if let Some(d) = self.duration() {
                    l.push(format!("Down for {}", human_duration(d)));
                }
                if let (Some(code), Some(ms)) = (self.http_status, self.latency_ms) {
                    l.push(format!("HTTP {code} in {ms} ms"));
                }
            }
            "incident" => {
                l.push(format!(
                    "Severity: {} · Status: {}",
                    self.severity.as_deref().unwrap_or("-"),
                    self.incident_status.as_deref().unwrap_or("-")
                ));
                l.extend(self.message.clone());
                if !self.app_name.is_empty() {
                    l.push(format!("Affected: {}", self.app_name));
                }
            }
            _ => l.push(format!(
                "If you can read this, your {} works.",
                self.app_name
            )),
        }
        if !self.app_url.is_empty() && self.event != "incident" {
            l.push(self.app_url.clone());
        }
        if let Some(oc) = &self.on_call {
            l.push(format!("On call: {oc}"));
        }
        l
    }

    pub fn title(&self) -> String {
        self.custom_title
            .clone()
            .unwrap_or_else(|| self.default_title())
    }

    /// Lignes de détail, sans mise en forme.
    pub fn lines(&self) -> Vec<String> {
        match &self.custom_body {
            Some(b) => b.lines().map(str::to_owned).collect(),
            None => self.default_lines(),
        }
    }

    pub fn text(&self) -> String {
        let mut s = self.title();
        for line in self.lines() {
            s.push('\n');
            s.push_str(&line);
        }
        s
    }

    /// Remplace les variables `{{app}}`, `{{event}}`, `{{cause}}`, `{{duration}}`, `{{link}}`, `{{instance}}`,
    /// `{{title}}`, `{{severity}}`, `{{status}}`, `{{message}}`, `{{on_call}}` dans un template de canal.
    pub fn render_template(&self, tpl: &str) -> String {
        let duration = self
            .started_at
            .map(|s| human_duration((self.resolved_at.unwrap_or_else(Utc::now) - s).num_seconds()))
            .unwrap_or_default();
        let app = if self.event == "incident" {
            self.incident_title.clone().unwrap_or_default()
        } else {
            self.app_name.clone()
        };
        [
            ("{{app}}", app),
            ("{{event}}", self.event.clone()),
            ("{{cause}}", self.cause.clone().unwrap_or_default()),
            ("{{duration}}", duration),
            ("{{link}}", self.link.clone().unwrap_or_default()),
            ("{{instance}}", self.instance.clone()),
            ("{{title}}", self.default_title()),
            ("{{severity}}", self.severity.clone().unwrap_or_default()),
            (
                "{{status}}",
                self.incident_status.clone().unwrap_or_default(),
            ),
            ("{{message}}", self.message.clone().unwrap_or_default()),
            ("{{on_call}}", self.on_call.clone().unwrap_or_default()),
        ]
        .iter()
        .fold(tpl.to_owned(), |acc, (k, v)| acc.replace(k, v))
    }

    pub fn apply_templates(&mut self, title: Option<&str>, body: Option<&str>) {
        self.custom_title = title
            .filter(|t| !t.trim().is_empty())
            .map(|t| self.render_template(t));
        self.custom_body = body
            .filter(|b| !b.trim().is_empty())
            .map(|b| self.render_template(b));
    }

    fn color(&self) -> (&'static str, u32) {
        match self.phase() {
            "problem" => ("#f2555a", 0xf2555a),
            "recovery" => ("#3ecf8e", 0x3ecf8e),
            _ => ("#5b9bff", 0x5b9bff),
        }
    }

    fn webhook_body(&self) -> Value {
        json!({
            "event": self.event,
            "phase": self.phase(),
            "instance": self.instance,
            "title": self.title(),
            "message": self.lines().join("\n"),
            "app": self.app_id.map(|id| json!({ "id": id, "name": self.app_name, "url": self.app_url, "group": self.group })),
            "alert": self.alert_id.map(|id| json!({
                "id": id,
                "started_at": self.started_at,
                "resolved_at": self.resolved_at,
                "duration_seconds": self.duration(),
                "cause": self.cause,
            })),
            "incident": self.incident_id.map(|id| json!({
                "id": id,
                "title": self.incident_title,
                "severity": self.severity,
                "status": self.incident_status,
                "message": self.message,
                "affected": self.app_name,
            })),
            "check": { "http_status": self.http_status, "latency_ms": self.latency_ms },
            "on_call": self.on_call,
            "link": self.link,
            "timestamp": Utc::now(),
        })
    }
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ---------- Envoi ----------

type SendResult = Result<(), String>;

fn get<'a>(cfg: &'a Map<String, Value>, key: &str) -> &'a str {
    cfg.get(key).and_then(Value::as_str).unwrap_or("")
}

fn list(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

async fn check(res: Result<reqwest::Response, reqwest::Error>) -> SendResult {
    let res = res.map_err(|e| e.to_string())?;
    let status = res.status();
    if status.is_success() {
        return Ok(());
    }
    let body: String = res
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect();
    Err(format!("HTTP {}: {}", status.as_u16(), body.trim()))
}

async fn post_json(client: &reqwest::Client, url: &str, body: &Value) -> SendResult {
    check(client.post(url).json(body).send().await).await
}

pub async fn send(
    client: &reqwest::Client,
    kind: &str,
    cfg: &Map<String, Value>,
    ev: &Event,
) -> SendResult {
    let (hex_color, int_color) = ev.color();
    let title = ev.title();
    let lines = ev.lines();
    let body = lines.join("\n");
    match kind {
        "slack" => {
            let blocks = json!([
                { "type": "section", "text": { "type": "mrkdwn", "text": format!("*{title}*\n{body}") } },
                { "type": "context", "elements": [{ "type": "mrkdwn", "text": format!("nines · {}", ev.instance) }] }
            ]);
            post_json(client, get(cfg, "webhook_url"), &json!({ "text": title, "attachments": [{ "color": hex_color, "blocks": blocks }] })).await
        }
        "discord" => {
            let mut embed = json!({
                "title": title,
                "description": body,
                "color": int_color,
                "timestamp": Utc::now(),
                "footer": { "text": format!("nines · {}", ev.instance) },
            });
            if let Some(link) = &ev.link {
                embed["url"] = json!(link);
            }
            post_json(
                client,
                get(cfg, "webhook_url"),
                &json!({ "username": "nines", "embeds": [embed] }),
            )
            .await
        }
        "teams" => {
            let color = match ev.phase() {
                "problem" => "Attention",
                "recovery" => "Good",
                _ => "Accent",
            };
            let mut card = json!({
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "type": "AdaptiveCard",
                "version": "1.4",
                "body": [
                    { "type": "TextBlock", "size": "Medium", "weight": "Bolder", "text": title, "color": color, "wrap": true },
                    { "type": "TextBlock", "text": lines.join("\n\n"), "wrap": true, "isSubtle": true }
                ]
            });
            if let Some(link) = &ev.link {
                card["actions"] =
                    json!([{ "type": "Action.OpenUrl", "title": "Open in nines", "url": link }]);
            }
            post_json(
                client,
                get(cfg, "webhook_url"),
                &json!({ "type": "message", "attachments": [{ "contentType": "application/vnd.microsoft.card.adaptive", "content": card }] }),
            )
            .await
        }
        "telegram" => {
            let base = get(cfg, "api_url").trim_end_matches('/');
            let text = format!("<b>{}</b>\n{}", esc_html(&title), esc_html(&body));
            let url = format!("{base}/bot{}/sendMessage", get(cfg, "bot_token"));
            post_json(client, &url, &json!({ "chat_id": get(cfg, "chat_id"), "text": text, "parse_mode": "HTML", "disable_web_page_preview": true })).await
        }
        "mattermost" | "rocketchat" => {
            let attachment = json!({ "fallback": ev.text(), "color": hex_color, "title": title, "title_link": ev.link, "text": body });
            let mut payload = if kind == "mattermost" {
                json!({ "username": "nines", "attachments": [attachment] })
            } else {
                json!({ "alias": "nines", "text": title, "attachments": [attachment] })
            };
            let channel = get(cfg, "channel");
            if !channel.is_empty() {
                payload["channel"] = json!(channel);
            }
            post_json(client, get(cfg, "webhook_url"), &payload).await
        }
        "google_chat" => {
            post_json(
                client,
                get(cfg, "webhook_url"),
                &json!({ "text": format!("*{title}*\n{body}") }),
            )
            .await
        }
        "matrix" => {
            let mut url = reqwest::Url::parse(get(cfg, "homeserver")).map_err(|e| e.to_string())?;
            url.path_segments_mut()
                .map_err(|_| "invalid homeserver URL".to_owned())?
                .pop_if_empty()
                .extend([
                    "_matrix",
                    "client",
                    "v3",
                    "rooms",
                    get(cfg, "room_id"),
                    "send",
                    "m.room.message",
                    &random_hex(8),
                ]);
            let html = format!(
                "<strong>{}</strong><br>{}",
                esc_html(&title),
                esc_html(&body).replace('\n', "<br>")
            );
            let payload = json!({ "msgtype": "m.text", "body": ev.text(), "format": "org.matrix.custom.html", "formatted_body": html });
            check(
                client
                    .put(url)
                    .bearer_auth(get(cfg, "access_token"))
                    .json(&payload)
                    .send()
                    .await,
            )
            .await
        }
        "signal" => {
            let url = format!("{}/v2/send", get(cfg, "api_url").trim_end_matches('/'));
            post_json(client, &url, &json!({ "message": ev.text(), "number": get(cfg, "number"), "recipients": list(get(cfg, "recipients")) })).await
        }
        "pagerduty" => {
            const URL: &str = "https://events.pagerduty.com/v2/enqueue";
            let key = get(cfg, "routing_key");
            let trigger = json!({
                "routing_key": key,
                "event_action": "trigger",
                "dedup_key": ev.dedup_key(),
                "payload": {
                    "summary": title,
                    "source": if ev.app_url.is_empty() { &ev.instance } else { &ev.app_url },
                    "severity": get(cfg, "severity"),
                    "timestamp": ev.started_at,
                    "component": ev.app_name,
                    "group": ev.group,
                    "custom_details": { "cause": ev.cause, "http_status": ev.http_status, "latency_ms": ev.latency_ms },
                },
                "links": ev.link.as_ref().map(|l| json!([{ "href": l, "text": "Open in nines" }])).unwrap_or(json!([])),
            });
            let resolve = json!({ "routing_key": key, "event_action": "resolve", "dedup_key": ev.dedup_key() });
            match ev.phase() {
                "problem" => post_json(client, URL, &trigger).await,
                "recovery" => post_json(client, URL, &resolve).await,
                _ => {
                    post_json(client, URL, &trigger).await?;
                    post_json(client, URL, &resolve).await
                }
            }
        }
        "opsgenie" => {
            let base = if get(cfg, "region") == "eu" {
                "https://api.eu.opsgenie.com"
            } else {
                "https://api.opsgenie.com"
            };
            let auth = format!("GenieKey {}", get(cfg, "api_key"));
            let create = json!({
                "message": title.chars().take(130).collect::<String>(),
                "alias": ev.dedup_key(),
                "description": body,
                "priority": get(cfg, "priority"),
                "source": "nines",
                "tags": ["nines"],
                "details": { "app": ev.app_name, "url": ev.app_url, "link": ev.link.clone().unwrap_or_default() },
            });
            let close_url = format!(
                "{base}/v2/alerts/{}/close?identifierType=alias",
                ev.dedup_key()
            );
            let close = || {
                client
                    .post(&close_url)
                    .header("Authorization", &auth)
                    .json(&json!({ "source": "nines", "note": body }))
                    .send()
            };
            match ev.phase() {
                "problem" => {
                    check(
                        client
                            .post(format!("{base}/v2/alerts"))
                            .header("Authorization", &auth)
                            .json(&create)
                            .send()
                            .await,
                    )
                    .await
                }
                "recovery" => check(close().await).await,
                _ => {
                    check(
                        client
                            .post(format!("{base}/v2/alerts"))
                            .header("Authorization", &auth)
                            .json(&create)
                            .send()
                            .await,
                    )
                    .await?;
                    check(close().await).await
                }
            }
        }
        "grafana_oncall" => {
            let state = if ev.is_down() { "alerting" } else { "ok" };
            post_json(
                client,
                get(cfg, "webhook_url"),
                &json!({ "alert_uid": ev.dedup_key(), "title": title, "state": state, "message": body, "link_to_upstream_details": ev.link }),
            )
            .await
        }
        "incident_io" => {
            let status = if ev.is_down() { "firing" } else { "resolved" };
            let payload = json!({
                "title": title,
                "description": body,
                "deduplication_key": ev.dedup_key(),
                "status": status,
                "source_url": ev.link,
                "metadata": { "app": ev.app_name, "url": ev.app_url, "group": ev.group, "cause": ev.cause },
            });
            check(
                client
                    .post(get(cfg, "url"))
                    .bearer_auth(get(cfg, "token"))
                    .json(&payload)
                    .send()
                    .await,
            )
            .await
        }
        "ntfy" => {
            let tags = match ev.phase() {
                "problem" => "rotating_light",
                "recovery" => "white_check_mark",
                _ => "bell",
            };
            let mut payload = json!({
                "topic": get(cfg, "topic"),
                "title": title,
                "message": body,
                "priority": get(cfg, "priority").parse::<u8>().unwrap_or(5),
                "tags": [tags],
            });
            if let Some(link) = &ev.link {
                payload["click"] = json!(link);
            }
            let mut req = client
                .post(get(cfg, "server").trim_end_matches('/'))
                .json(&payload);
            let token = get(cfg, "token");
            if !token.is_empty() {
                req = req.bearer_auth(token);
            }
            check(req.send().await).await
        }
        "gotify" => {
            let url = format!("{}/message", get(cfg, "server").trim_end_matches('/'));
            let mut payload = json!({ "title": title, "message": body, "priority": get(cfg, "priority").parse::<i64>().unwrap_or(8) });
            if let Some(link) = &ev.link {
                payload["extras"] = json!({ "client::notification": { "click": { "url": link } } });
            }
            check(
                client
                    .post(url)
                    .header("X-Gotify-Key", get(cfg, "token"))
                    .json(&payload)
                    .send()
                    .await,
            )
            .await
        }
        "pushover" => {
            let priority: i64 = get(cfg, "priority").parse().unwrap_or(1);
            let mut payload = json!({
                "token": get(cfg, "app_token"),
                "user": get(cfg, "user_key"),
                "title": title,
                "message": body,
                // Une récupération ne doit jamais réveiller en urgence.
                "priority": if ev.is_down() { priority } else { priority.min(0) },
            });
            if ev.is_down() && priority == 2 {
                payload["retry"] = json!(60);
                payload["expire"] = json!(3600);
            }
            if let Some(link) = &ev.link {
                payload["url"] = json!(link);
                payload["url_title"] = json!("Open in nines");
            }
            post_json(client, "https://api.pushover.net/1/messages.json", &payload).await
        }
        "email" => send_email(cfg, ev).await,
        "twilio" => {
            let sid = get(cfg, "account_sid");
            let url = format!("https://api.twilio.com/2010-04-01/Accounts/{sid}/Messages.json");
            let text: String = ev.text().chars().take(1500).collect();
            for to in list(get(cfg, "to")) {
                let form = [
                    ("To", to.as_str()),
                    ("From", get(cfg, "from")),
                    ("Body", text.as_str()),
                ];
                check(
                    client
                        .post(&url)
                        .basic_auth(sid, Some(get(cfg, "auth_token")))
                        .form(&form)
                        .send()
                        .await,
                )
                .await?;
            }
            Ok(())
        }
        "webhook" => {
            let body = ev.webhook_body().to_string();
            let mut req = client
                .post(get(cfg, "url"))
                .header("Content-Type", "application/json")
                .header("X-Nines-Event", &ev.event);
            let secret = get(cfg, "secret");
            if !secret.is_empty() {
                req = req.header(
                    "X-Nines-Signature",
                    format!("sha256={}", sign(secret, &body)),
                );
            }
            check(req.body(body).send().await).await
        }
        "apprise" => {
            let kind = match ev.phase() {
                "problem" => "failure",
                "recovery" => "success",
                _ => "info",
            };
            let mut payload = json!({ "title": title, "body": body, "type": kind });
            let urls = get(cfg, "urls");
            if !urls.is_empty() {
                payload["urls"] = json!(urls);
            }
            post_json(client, get(cfg, "api_url"), &payload).await
        }
        other => Err(format!("unknown channel type {other}")),
    }
}

pub fn sign(secret: &str, body: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac accepts any key length");
    mac.update(body.as_bytes());
    hex(&mac.finalize().into_bytes())
}

async fn send_email(cfg: &Map<String, Value>, ev: &Event) -> SendResult {
    use lettre::{
        AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor, message::header::ContentType,
        transport::smtp::authentication::Credentials,
    };

    let host = get(cfg, "host");
    let port: u16 = get(cfg, "port")
        .parse()
        .map_err(|_| "invalid port".to_owned())?;
    let mut builder = match get(cfg, "security") {
        "tls" => AsyncSmtpTransport::<Tokio1Executor>::relay(host).map_err(|e| e.to_string())?,
        "none" => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host),
        _ => {
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host).map_err(|e| e.to_string())?
        }
    }
    .port(port)
    .timeout(Some(Duration::from_secs(20)));
    let user = get(cfg, "username");
    if !user.is_empty() {
        builder = builder.credentials(Credentials::new(
            user.to_owned(),
            get(cfg, "password").to_owned(),
        ));
    }
    let transport = builder.build();

    let mut msg = Message::builder()
        .from(
            get(cfg, "from")
                .parse()
                .map_err(|e| format!("invalid From: {e}"))?,
        )
        .subject(ev.title())
        .header(ContentType::TEXT_PLAIN);
    for to in list(get(cfg, "to")) {
        msg = msg.to(to
            .parse()
            .map_err(|e| format!("invalid recipient {to}: {e}"))?);
    }
    let mut text = ev.lines().join("\n");
    if let Some(link) = &ev.link {
        text.push_str(&format!("\n\nOpen in nines: {link}"));
    }
    text.push_str(&format!("\n\n— nines · {}", ev.instance));
    let msg = msg.body(text).map_err(|e| e.to_string())?;
    transport
        .send(msg)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("nines/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client")
}

// ---------- Worker de la file ----------

/// Délai avant la tentative n+1 ; après la dernière, la notification passe en `failed`.
const BACKOFF_SECS: &[i64] = &[30, 120, 600, 1800, 3600];

#[derive(sqlx::FromRow)]
struct Due {
    id: u64,
    attempts: u8,
    payload: String,
    kind: String,
    config: String,
    enabled: bool,
    title_template: Option<String>,
    body_template: Option<String>,
}

// Plusieurs instances possibles : une livraison est prise par un UPDATE conditionnel (bail de 5 min).
pub fn spawn_worker(pool: MySqlPool) {
    let client = http_client();
    rt::spawn(async move {
        let mut tick = rt::time::interval(Duration::from_secs(2));
        let mut n: u64 = 0;
        loop {
            tick.tick().await;
            n += 1;
            // Toutes les 30 s : escalades et rappels des alertes non acquittées.
            if n.is_multiple_of(15)
                && let Err(e) = crate::alerts::escalate_and_remind(&pool).await
            {
                error!("escalation/reminders failed: {e}");
            }
            let due: Vec<Due> = match sqlx::query_as(
                "SELECT d.id, d.attempts, d.payload, c.kind, c.config, c.enabled, c.title_template, c.body_template
                 FROM notification_deliveries d JOIN notification_channels c ON c.id = d.channel_id
                 WHERE d.status = 'pending' AND d.next_attempt_at <= NOW(3) ORDER BY d.id LIMIT 20",
            )
            .fetch_all(&pool)
            .await
            {
                Ok(d) => d,
                Err(e) => {
                    error!("delivery queue query failed: {e}");
                    continue;
                }
            };
            for d in due {
                // Bail de 5 min : la même livraison n'est pas reprise pendant l'envoi.
                let claimed = sqlx::query(
                    "UPDATE notification_deliveries SET next_attempt_at = NOW(3) + INTERVAL 5 MINUTE
                     WHERE id = ? AND status = 'pending' AND next_attempt_at <= NOW(3)",
                )
                .bind(d.id)
                .execute(&pool)
                .await
                .is_ok_and(|r| r.rows_affected() == 1);
                if !claimed {
                    continue;
                }
                let (pool, client) = (pool.clone(), client.clone());
                rt::spawn(async move {
                    let result = if !d.enabled {
                        Err("channel disabled".to_owned())
                    } else {
                        match serde_json::from_str::<Event>(&d.payload) {
                            Ok(mut ev) => {
                                ev.apply_templates(
                                    d.title_template.as_deref(),
                                    d.body_template.as_deref(),
                                );
                                send(&client, &d.kind, &decrypt_config(&d.config), &ev).await
                            }
                            Err(e) => Err(format!("invalid payload: {e}")),
                        }
                    };
                    let final_attempt = !d.enabled || usize::from(d.attempts) >= BACKOFF_SECS.len();
                    if let Err(e) =
                        record_attempt(&pool, d.id, d.attempts, &result, final_attempt).await
                    {
                        error!("record delivery {} failed: {e}", d.id);
                    }
                    match result {
                        Ok(()) => info!("notification {} sent via {}", d.id, d.kind),
                        Err(e) => warn!("notification {} via {} failed: {e}", d.id, d.kind),
                    }
                });
            }
        }
    });
}

async fn record_attempt(
    pool: &MySqlPool,
    id: u64,
    attempts: u8,
    result: &SendResult,
    final_attempt: bool,
) -> Result<(), sqlx::Error> {
    match result {
        Ok(()) => {
            sqlx::query("UPDATE notification_deliveries SET status = 'sent', attempts = attempts + 1, last_error = NULL, sent_at = NOW(3) WHERE id = ?")
                .bind(id)
                .execute(pool)
                .await?;
        }
        Err(e) => {
            let err: String = e.chars().take(512).collect();
            if final_attempt {
                sqlx::query("UPDATE notification_deliveries SET status = 'failed', attempts = attempts + 1, last_error = ? WHERE id = ?")
                    .bind(err)
                    .bind(id)
                    .execute(pool)
                    .await?;
            } else {
                sqlx::query(
                    "UPDATE notification_deliveries SET attempts = attempts + 1, last_error = ?,
                     next_attempt_at = NOW(3) + INTERVAL ? SECOND WHERE id = ?",
                )
                .bind(err)
                .bind(BACKOFF_SECS[usize::from(attempts)])
                .bind(id)
                .execute(pool)
                .await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_well_formed() {
        let mut keys: Vec<_> = KINDS.iter().map(|k| k.key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), KINDS.len(), "duplicate kind key");
        for k in KINDS {
            assert!(
                CATEGORIES.contains(&k.category),
                "{} has unknown category",
                k.key
            );
            for f in k.fields {
                if let FieldType::Select(opts) = f.ty {
                    assert!(
                        f.default.is_empty() || opts.iter().any(|(v, _)| *v == f.default),
                        "{}.{} default",
                        k.key,
                        f.key
                    );
                }
            }
        }
    }

    #[test]
    fn config_validation_keeps_secrets_and_applies_defaults() {
        let ntfy = kind("ntfy").unwrap();
        let input: Map<String, Value> =
            serde_json::from_value(json!({ "topic": "alerts", "token": "" })).unwrap();
        let existing: Map<String, Value> =
            serde_json::from_value(json!({ "topic": "old", "token": "tk_secret" })).unwrap();
        let cfg = validate_config(ntfy, &input, Some(&existing)).unwrap();
        assert_eq!(cfg["topic"], "alerts");
        assert_eq!(
            cfg["token"], "tk_secret",
            "blank secret keeps the stored one"
        );
        assert_eq!(cfg["server"], "https://ntfy.sh", "default applied");
        assert_eq!(redact(ntfy, &cfg)["token"], MASK);

        let bad: Map<String, Value> =
            serde_json::from_value(json!({ "topic": "x", "server": "ftp://nope" })).unwrap();
        assert!(validate_config(ntfy, &bad, None).is_err());
        let slack = kind("slack").unwrap();
        let bad: Map<String, Value> =
            serde_json::from_value(json!({ "webhook_url": "not a url" })).unwrap();
        assert!(
            validate_config(slack, &bad, None).is_err(),
            "secret URLs are validated too"
        );
        assert!(
            validate_config(slack, &Map::new(), None).is_err(),
            "required"
        );
    }

    #[test]
    fn webhook_signature_is_hmac_sha256() {
        // Vecteur RFC 4231 #2.
        assert_eq!(
            sign("Jefe", "what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(human_duration(42), "42s");
        assert_eq!(human_duration(192), "3m 12s");
        assert_eq!(human_duration(7500), "2h 5m");
        assert_eq!(human_duration(90000), "1d 1h");
    }
}
