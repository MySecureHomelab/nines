//! `nines` : client en ligne de commande de l'API nines (token API, idéalement admin).
mod agent;

use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::{env, fs};

use clap::{Args, Parser, Subcommand};
use reqwest::Method;
use serde_json::{Value, json};

pub(crate) type R<T> = Result<T, String>;

#[derive(Parser)]
#[command(name = "nines", version, about = "Command-line client for the nines API")]
struct Cli {
    /// Instance URL (or NINES_URL, or the saved login).
    #[arg(long, global = true)]
    url: Option<String>,
    /// API token (or NINES_TOKEN, or the saved login).
    #[arg(long, global = true)]
    token: Option<String>,
    /// Print the raw JSON instead of a table.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Save the instance URL and an API token (create it in Account → API tokens).
    Login {
        /// Instance URL, e.g. https://status.example.com
        url: String,
    },
    /// Forget the saved login.
    Logout,
    /// Show the account behind the token.
    Whoami,
    /// Status of every app; exits with code 1 when an enabled app is down.
    Status,
    /// Monitored apps.
    #[command(subcommand)]
    Apps(AppsCmd),
    /// Incidents.
    #[command(subcommand)]
    Incidents(IncidentsCmd),
    /// Alerts.
    #[command(subcommand)]
    Alerts(AlertsCmd),
    /// Configuration backup.
    #[command(subcommand)]
    Backup(BackupCmd),
    /// Discovery agents: sync monitors declared in Docker labels or Kubernetes annotations.
    /// They only create and update monitors, never delete them.
    #[command(subcommand)]
    Agent(AgentCmd),
    /// Raw API call: `nines api GET apps`, `nines api PATCH apps/3 -d '{"enabled":false}'`.
    /// A path without a leading `/` is relative to /api/.
    Api {
        method: String,
        path: String,
        /// JSON body, `@file` to read a file, or `-` for stdin.
        #[arg(short, long)]
        data: Option<String>,
    },
}

#[derive(Subcommand)]
enum AgentCmd {
    /// Read `nines.*` labels of the containers of a Docker host.
    Docker {
        /// Source name shown in nines (default docker:<hostname>).
        #[arg(long)]
        source: Option<String>,
        /// Docker endpoint (default DOCKER_HOST, then unix:///var/run/docker.sock).
        #[arg(long)]
        docker_host: Option<String>,
        /// Seconds between two syncs.
        #[arg(long, default_value_t = 60)]
        interval: u64,
        /// Sync once and exit.
        #[arg(long)]
        once: bool,
    },
    /// Read `nines.io/*` annotations of Ingresses, HTTPRoutes and Services, and NinesMonitor resources.
    Kubernetes {
        /// Source name shown in nines.
        #[arg(long, default_value = "k8s:cluster")]
        source: String,
        /// Only this namespace (default all).
        #[arg(long)]
        namespace: Option<String>,
        /// API server URL outside the cluster, e.g. http://127.0.0.1:8001 with `kubectl proxy`.
        #[arg(long)]
        api_server: Option<String>,
        /// Bearer token for --api-server.
        #[arg(long, env = "KUBE_TOKEN", hide_env_values = true)]
        kube_token: Option<String>,
        #[arg(long, default_value_t = 60)]
        interval: u64,
        #[arg(long)]
        once: bool,
    },
}

#[derive(Subcommand)]
enum AppsCmd {
    /// List apps.
    List {
        #[arg(long)]
        group: Option<u64>,
    },
    /// Show one app.
    Get { id: u64 },
    /// Create an app.
    Create(CreateApp),
    /// Pause monitoring.
    Pause { id: u64 },
    /// Resume monitoring.
    Resume { id: u64 },
    /// Delete an app and its history.
    Delete { id: u64 },
    /// Latest checks of an app.
    Checks {
        id: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Args)]
struct CreateApp {
    #[arg(long)]
    name: String,
    /// http, tls, tcp, ping, dns or heartbeat.
    #[arg(long = "type", default_value = "http")]
    kind: String,
    /// URL, host:port, host or domain name (none for heartbeat).
    #[arg(long, default_value = "")]
    target: String,
    #[arg(long)]
    group: Option<u64>,
    #[arg(long)]
    interval: Option<u32>,
    #[arg(long)]
    timeout: Option<u32>,
    #[arg(long)]
    retries: Option<u8>,
    /// Degraded above this latency, in ms.
    #[arg(long)]
    degraded_ms: Option<u32>,
    /// Type options as JSON, e.g. '{"keyword":"ok"}'.
    #[arg(long)]
    config: Option<String>,
    /// Hide from status pages.
    #[arg(long)]
    private: bool,
}

#[derive(Subcommand)]
enum IncidentsCmd {
    /// List incidents.
    List {
        /// all, open or resolved.
        #[arg(long, default_value = "all")]
        state: String,
    },
    /// Show an incident with its timeline.
    Get { id: u64 },
    /// Declare an incident.
    Declare {
        #[arg(long)]
        title: String,
        /// low, medium, high or critical.
        #[arg(long, default_value = "medium")]
        severity: String,
        #[arg(long)]
        message: String,
        /// Affected app id (repeat for several).
        #[arg(long = "app")]
        apps: Vec<u64>,
        /// Keep it off the status pages.
        #[arg(long)]
        private: bool,
    },
    /// Post an update: investigating, identified, monitoring or resolved.
    Update {
        id: u64,
        #[arg(long)]
        status: String,
        #[arg(long)]
        message: String,
    },
    /// Resolve an incident.
    Resolve {
        id: u64,
        #[arg(long, default_value = "This incident has been resolved.")]
        message: String,
    },
}

#[derive(Subcommand)]
enum AlertsCmd {
    /// List alerts.
    List {
        /// all, active or resolved.
        #[arg(long, default_value = "active")]
        state: String,
    },
    /// Acknowledge an alert (stops escalation and reminders).
    Ack { id: u64 },
}

#[derive(Subcommand)]
enum BackupCmd {
    /// Export the configuration (stdout, or a file).
    Export {
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Import a backup file (creates what does not exist yet).
    Import { file: PathBuf },
}

// ---------- Config ----------

fn config_path() -> R<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("cannot find the config directory (set HOME or XDG_CONFIG_HOME)")?;
    Ok(base.join("nines").join("config.json"))
}

fn load_config() -> Value {
    config_path()
        .ok()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(json!({}))
}

fn save_config(url: &str, token: &str) -> R<PathBuf> {
    let path = config_path()?;
    fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(|e| e.to_string())?;
    let body = serde_json::to_string_pretty(&json!({ "url": url, "token": token })).unwrap_or_default();
    // Le fichier contient le token : lisible par son propriétaire seulement.
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).map_err(|e| e.to_string())?;
        f.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(path)
}

// ---------- Client ----------

pub(crate) struct Client {
    url: String,
    token: String,
    http: reqwest::blocking::Client,
}

impl Client {
    fn new(url: String, token: String) -> R<Self> {
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("nines-cli/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { url: url.trim_end_matches('/').to_owned(), token, http })
    }

    pub(crate) fn call(&self, method: Method, path: &str, body: Option<Value>) -> R<Value> {
        let path = if path.starts_with('/') { path.to_owned() } else { format!("/api/{path}") };
        let mut req = self.http.request(method, format!("{}{path}", self.url)).bearer_auth(&self.token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().map_err(|e| format!("cannot reach {}: {e}", self.url))?;
        let code = res.status();
        let text = res.text().map_err(|e| e.to_string())?;
        let value = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) };
        if code.is_success() {
            Ok(value)
        } else {
            let msg = value.get("error").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| value.to_string());
            Err(format!("{} {msg}", code.as_u16()))
        }
    }

    fn get(&self, path: &str) -> R<Value> {
        self.call(Method::GET, path, None)
    }
}

// ---------- Sortie ----------

fn field(v: &Value, key: &str) -> String {
    match key.split('.').try_fold(v, |cur, k| cur.get(k)) {
        None | Some(Value::Null) => "-".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "yes" } else { "no" }.into(),
        Some(other) => other.to_string(),
    }
}

/// Tableau aligné : (titre, clé JSON, éventuellement pointée).
fn table(rows: &[Value], cols: &[(&str, &str)]) {
    let cells: Vec<Vec<String>> = rows.iter().map(|r| cols.iter().map(|(_, k)| field(r, k)).collect()).collect();
    let widths: Vec<usize> = cols
        .iter()
        .enumerate()
        .map(|(i, (h, _))| cells.iter().map(|c| c[i].chars().count()).chain([h.len()]).max().unwrap_or(0))
        .collect();
    let line = |vals: Vec<String>| {
        let parts: Vec<String> = vals.iter().zip(&widths).map(|(v, w)| format!("{v:<w$}")).collect();
        println!("{}", parts.join("  ").trim_end());
    };
    line(cols.iter().map(|(h, _)| h.to_uppercase()).collect());
    for c in cells {
        line(c);
    }
    if rows.is_empty() {
        println!("(none)");
    }
}

fn kv(v: &Value, keys: &[&str]) {
    let w = keys.iter().map(|k| k.len()).max().unwrap_or(0);
    for k in keys {
        println!("{k:<w$}  {}", field(v, k));
    }
}

fn pretty(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn read_data(d: &str) -> R<Value> {
    let text = if d == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
        s
    } else if let Some(path) = d.strip_prefix('@') {
        fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?
    } else {
        d.to_owned()
    };
    serde_json::from_str(&text).map_err(|e| format!("invalid JSON body: {e}"))
}

// ---------- Commandes ----------

const APP_COLS: &[(&str, &str)] = &[("id", "id"), ("name", "name"), ("type", "check_type"), ("target", "url"), ("status", "status"), ("enabled", "enabled"), ("last check", "last_checked_at")];

fn run(cli: Cli) -> R<ExitCode> {
    let saved = load_config();
    let url = cli.url.clone().or_else(|| env::var("NINES_URL").ok()).or_else(|| saved["url"].as_str().map(str::to_owned));
    let token = cli.token.clone().or_else(|| env::var("NINES_TOKEN").ok()).or_else(|| saved["token"].as_str().map(str::to_owned));

    match cli.cmd {
        Cmd::Login { url } => {
            let token = match token.filter(|_| cli.token.is_some() || env::var("NINES_TOKEN").is_ok()) {
                Some(t) => t,
                None if std::io::stdin().is_terminal() => rpassword::prompt_password("API token: ").map_err(|e| e.to_string())?,
                None => {
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
                    s
                }
            };
            let token = token.trim().to_owned();
            let me = Client::new(url.clone(), token.clone())?.get("auth/me")?;
            let path = save_config(&url, &token)?;
            println!("Logged in to {url} as {} ({}). Saved to {}.", field(&me, "email"), field(&me, "role"), path.display());
            if me["role"] != "admin" {
                eprintln!("warning: this token is not an admin's; admin commands (backup, users, settings) will be refused.");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Cmd::Logout => {
            let path = config_path()?;
            match fs::remove_file(&path) {
                Ok(()) => println!("Removed {}.", path.display()),
                Err(_) => println!("Not logged in."),
            }
            return Ok(ExitCode::SUCCESS);
        }
        _ => {}
    }

    let (Some(url), Some(token)) = (url, token) else {
        return Err("not logged in: run `nines login <url>`, or set NINES_URL and NINES_TOKEN".into());
    };
    let c = Client::new(url, token)?;
    let json = cli.json;
    let show = |v: &Value, f: &dyn Fn(&Value)| if json { pretty(v) } else { f(v) };

    match cli.cmd {
        Cmd::Login { .. } | Cmd::Logout => unreachable!(),
        Cmd::Whoami => show(&c.get("auth/me")?, &|v| kv(v, &["id", "email", "role"])),
        Cmd::Status => {
            let apps = c.get("apps")?;
            let list = apps.as_array().cloned().unwrap_or_default();
            let down = list.iter().filter(|a| a["enabled"] == true && a["status"] == "down").count();
            show(&apps, &|_| {
                table(&list, &[("id", "id"), ("name", "name"), ("type", "check_type"), ("status", "status"), ("last check", "last_checked_at")]);
                let count = |s: &str| list.iter().filter(|a| a["enabled"] == true && a["status"] == s).count();
                let paused = list.iter().filter(|a| a["enabled"] == false).count();
                println!("\n{} up · {} degraded · {down} down · {paused} paused", count("up"), count("degraded"));
            });
            return Ok(if down > 0 { ExitCode::from(1) } else { ExitCode::SUCCESS });
        }
        Cmd::Apps(a) => match a {
            AppsCmd::List { group } => {
                let v = c.get(&match group {
                    Some(g) => format!("apps?group_id={g}"),
                    None => "apps".into(),
                })?;
                show(&v, &|v| table(v.as_array().map_or(&[][..], Vec::as_slice), APP_COLS));
            }
            AppsCmd::Get { id } => show(&c.get(&format!("apps/{id}"))?, &|v| {
                kv(v, &["id", "name", "check_type", "url", "status", "enabled", "group_id", "interval_seconds", "timeout_seconds", "retries", "degraded_ms", "alert_after", "last_checked_at", "cert_expires_at", "dns_last"]);
                println!("{:<16}  {}", "config", v["config"]);
            }),
            AppsCmd::Create(o) => {
                let mut body = json!({
                    "name": o.name, "check_type": o.kind, "url": o.target, "public": !o.private,
                });
                for (k, val) in [("group_id", o.group.map(Value::from)), ("interval_seconds", o.interval.map(Value::from)), ("timeout_seconds", o.timeout.map(Value::from)), ("retries", o.retries.map(Value::from)), ("degraded_ms", o.degraded_ms.map(Value::from))] {
                    if let Some(val) = val {
                        body[k] = val;
                    }
                }
                if let Some(cfg) = o.config {
                    body["config"] = read_data(&cfg)?;
                }
                let v = c.call(Method::POST, "apps", Some(body))?;
                show(&v, &|v| {
                    println!("Created app #{} ({}).", field(v, "id"), field(v, "name"));
                    if let Some(t) = v["config"]["push_token"].as_str() {
                        println!("Push URL: {}/push/{t}", c.url);
                    }
                });
            }
            AppsCmd::Pause { id } | AppsCmd::Resume { id } => {
                let enabled = matches!(a, AppsCmd::Resume { .. });
                let v = c.call(Method::PATCH, &format!("apps/{id}"), Some(json!({ "enabled": enabled })))?;
                show(&v, &|v| println!("{} {}.", field(v, "name"), if enabled { "resumed" } else { "paused" }));
            }
            AppsCmd::Delete { id } => {
                c.call(Method::DELETE, &format!("apps/{id}"), None)?;
                if !json {
                    println!("Deleted app #{id}.");
                }
            }
            AppsCmd::Checks { id, limit } => {
                let v = c.get(&format!("apps/{id}/checks?limit={limit}"))?;
                show(&v, &|v| table(v.as_array().map_or(&[][..], Vec::as_slice), &[("when", "checked_at"), ("status", "status"), ("http", "http_status"), ("ms", "latency_ms"), ("value", "metric"), ("detail", "error")]));
            }
        },
        Cmd::Incidents(i) => match i {
            IncidentsCmd::List { state } => {
                let v = c.get(&format!("incidents?state={state}"))?;
                show(&v, &|v| table(v.as_array().map_or(&[][..], Vec::as_slice), &[("id", "id"), ("title", "title"), ("severity", "severity"), ("status", "status"), ("public", "public"), ("started", "started_at"), ("resolved", "resolved_at")]));
            }
            IncidentsCmd::Get { id } => show(&c.get(&format!("incidents/{id}"))?, &print_incident),
            IncidentsCmd::Declare { title, severity, message, apps, private } => {
                let v = c.call(Method::POST, "incidents", Some(json!({ "title": title, "severity": severity, "message": message, "app_ids": apps, "public": !private })))?;
                show(&v, &|v| println!("Declared incident #{}.", field(v, "incident.id")));
            }
            IncidentsCmd::Update { id, status, message } => {
                let v = c.call(Method::POST, &format!("incidents/{id}/updates"), Some(json!({ "status": status, "message": message })))?;
                show(&v, &print_incident);
            }
            IncidentsCmd::Resolve { id, message } => {
                let v = c.call(Method::POST, &format!("incidents/{id}/updates"), Some(json!({ "status": "resolved", "message": message })))?;
                show(&v, &|_| println!("Resolved incident #{id}."));
            }
        },
        Cmd::Alerts(a) => match a {
            AlertsCmd::List { state } => {
                let v = c.get(&format!("alerts?state={state}"))?;
                show(&v, &|v| table(v.as_array().map_or(&[][..], Vec::as_slice), &[("id", "id"), ("app", "app_name"), ("started", "started_at"), ("resolved", "resolved_at"), ("acked by", "acknowledged_by"), ("cause", "cause")]));
            }
            AlertsCmd::Ack { id } => {
                let v = c.call(Method::POST, &format!("alerts/{id}/ack"), None)?;
                show(&v, &|_| println!("Acknowledged alert #{id}."));
            }
        },
        Cmd::Backup(b) => match b {
            BackupCmd::Export { output } => {
                let v = c.get("backup")?;
                let text = serde_json::to_string_pretty(&v).unwrap_or_default();
                match output {
                    Some(p) => {
                        fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
                        eprintln!("Saved to {}.", p.display());
                    }
                    None => println!("{text}"),
                }
            }
            BackupCmd::Import { file } => {
                let data = read_data(&format!("@{}", file.display()))?;
                let v = c.call(Method::POST, "backup", Some(data))?;
                show(&v, &|v| {
                    let created = v["created"].as_object().map(|m| m.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                    println!("Imported: {}.", if created.is_empty() { "nothing new".into() } else { created });
                });
            }
        },
        Cmd::Agent(a) => match a {
            AgentCmd::Docker { source, docker_host, interval, once } => {
                let run = agent::Run { source: source.unwrap_or_else(agent::default_docker_source), interval: interval.max(5), once };
                let docker = agent::Docker::connect(docker_host)?;
                if !run.once {
                    println!("[{}] watching Docker, syncing every {}s", run.source, run.interval);
                }
                agent::sync_loop(&c, &run, &|| docker.collect(), &|_| {})?;
            }
            AgentCmd::Kubernetes { source, namespace, api_server, kube_token, interval, once } => {
                let run = agent::Run { source, interval: interval.max(5), once };
                let kube = agent::Kube::connect(api_server, kube_token, namespace)?;
                if !run.once {
                    println!("[{}] watching Kubernetes, syncing every {}s", run.source, run.interval);
                }
                agent::sync_loop(&c, &run, &|| kube.collect(), &|r| kube.write_status(r))?;
            }
        },
        Cmd::Api { method, path, data } => {
            let method = Method::from_bytes(method.to_uppercase().as_bytes()).map_err(|_| "invalid HTTP method")?;
            let body = data.as_deref().map(read_data).transpose()?;
            let v = c.call(method, &path, body)?;
            if !v.is_null() {
                pretty(&v);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn print_incident(v: &Value) {
    let i = &v["incident"];
    let apps: Vec<String> = v["apps"].as_array().into_iter().flatten().map(|a| field(a, "name")).collect();
    let apps = if apps.is_empty() { "-".into() } else { apps.join(", ") };
    for (k, val) in [("id", field(i, "id")), ("title", field(i, "title")), ("severity", field(i, "severity")), ("status", field(i, "status")), ("public", field(i, "public")), ("started", field(i, "started_at")), ("resolved", field(i, "resolved_at")), ("apps", apps)] {
        println!("{k:<9} {val}");
    }
    println!();
    for s in v["steps"].as_array().into_iter().flatten() {
        println!("{}  {:<13}  {}", field(s, "created_at"), field(s, "status"), field(s, "message"));
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_and_paths() {
        let v = json!({ "a": { "b": 3 }, "s": "x", "n": null, "t": true });
        assert_eq!(field(&v, "a.b"), "3");
        assert_eq!(field(&v, "s"), "x");
        assert_eq!(field(&v, "n"), "-");
        assert_eq!(field(&v, "missing.key"), "-");
        assert_eq!(field(&v, "t"), "yes");
        assert!(read_data("{\"ok\":1}").is_ok());
        assert!(read_data("nope").is_err());
    }

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let c = Cli::try_parse_from(["nines", "apps", "create", "--name", "x", "--type", "tcp", "--target", "db:5432", "--json"]).unwrap();
        assert!(c.json);
    }
}
