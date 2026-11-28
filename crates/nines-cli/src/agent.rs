//! Agents de découverte : lisent les labels Docker ou les annotations Kubernetes et synchronisent
//! les monitors déclarés via `POST /api/sync`. Ajout et mise à jour seulement, jamais de suppression.
use std::collections::BTreeMap;
use std::time::Duration;
use std::{env, fs, thread};

use base64::Engine;
use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::{Client, R};

// ---------- Schéma commun des labels ----------

/// Champs hérités par les monitors nommés (`<prefix>monitors.<key>.*`) depuis le monitor de base.
const INHERITED: &[&str] = &["group", "interval", "timeout", "retries", "degraded-ms", "alert-after", "public", "auto-incident"];
const NUM_CONFIG: &[&str] = &["cert_warn_days", "count", "grace_seconds"];
const BOOL_CONFIG: &[&str] = &["follow_redirects", "ignore_tls", "keyword_absent", "alert_on_change"];

type Fields = BTreeMap<String, String>;
type SecretFn<'a> = Box<dyn Fn(&str) -> R<String> + 'a>;

/// Ce que la plateforme sait déduire d'elle-même pour une ressource.
pub struct Defaults<'a> {
    pub name: String,
    pub external_id: String,
    pub check_type: Option<String>,
    pub target: Option<String>,
    /// Résout une référence de secret (`auth-secret`) en valeur.
    pub secret: SecretFn<'a>,
}

/// Sépare les champs du monitor de base de ceux des monitors nommés.
fn split(labels: &BTreeMap<String, String>, prefix: &str) -> (Fields, BTreeMap<String, Fields>) {
    let (mut base, mut named) = (Fields::new(), BTreeMap::<String, Fields>::new());
    for (k, v) in labels {
        let Some(rest) = k.strip_prefix(prefix) else { continue };
        if let Some(m) = rest.strip_prefix("monitors.") {
            if let Some((key, field)) = m.split_once('.') {
                named.entry(key.to_owned()).or_default().insert(field.to_owned(), v.clone());
            }
        } else {
            base.insert(rest.to_owned(), v.clone());
        }
    }
    (base, named)
}

fn parse_bool(v: &str) -> R<bool> {
    match v.trim().to_lowercase().as_str() {
        "true" | "yes" | "1" | "on" => Ok(true),
        "false" | "no" | "0" | "off" => Ok(false),
        _ => Err(format!("{v:?} is not a boolean")),
    }
}

fn parse_num(v: &str, field: &str) -> R<Value> {
    v.trim().parse::<u64>().map(Value::from).map_err(|_| format!("{field}: {v:?} is not a number"))
}

pub fn enabled(labels: &BTreeMap<String, String>, prefix: &str) -> bool {
    ["enable", "enabled"].iter().any(|k| labels.get(&format!("{prefix}{k}")).is_some_and(|v| parse_bool(v).unwrap_or(false)))
}

/// Config du type : objet JSON `config`, complété champ par champ par `config.<option>`.
fn config(f: &Fields, d: &Defaults<'_>) -> R<Value> {
    let mut c: Map<String, Value> = match f.get("config") {
        Some(j) => serde_json::from_str(j).map_err(|e| format!("config: invalid JSON: {e}"))?,
        None => Map::new(),
    };
    for (k, v) in f {
        let Some(opt) = k.strip_prefix("config.") else { continue };
        let opt = opt.replace('-', "_");
        let val = if NUM_CONFIG.contains(&opt.as_str()) {
            parse_num(v, &opt)?
        } else if BOOL_CONFIG.contains(&opt.as_str()) {
            Value::Bool(parse_bool(v)?)
        } else {
            Value::String(v.clone())
        };
        c.insert(opt, val);
    }
    if let Some(r) = f.get("auth-secret") {
        c.insert("auth_secret".into(), Value::String((d.secret)(r)?));
    }
    Ok(Value::Object(c))
}

fn monitor(key: &str, own: &Fields, base: &Fields, d: &Defaults<'_>) -> R<Value> {
    let get = |k: &str| own.get(k).or_else(|| INHERITED.contains(&k).then(|| base.get(k)).flatten());
    let check_type = get("type").cloned().or_else(|| d.check_type.clone()).unwrap_or_else(|| "http".into());
    let target = get("target").cloned().or_else(|| d.target.clone()).unwrap_or_default();
    let name = own.get("name").cloned().unwrap_or_else(|| if key == "default" { d.name.clone() } else { format!("{} {key}", d.name) });
    let mut m = json!({
        "external_id": format!("{}/{key}", d.external_id),
        "name": name,
        "check_type": check_type,
        "target": target,
        "config": config(own, d)?,
    });
    for (label, field) in [("group", "group"), ("public-name", "public_name"), ("description", "description"), ("auto-incident", "auto_incident")] {
        if let Some(v) = get(label) {
            m[field] = Value::String(v.clone());
        }
    }
    for (label, field) in [("interval", "interval_seconds"), ("timeout", "timeout_seconds"), ("retries", "retries"), ("degraded-ms", "degraded_ms"), ("alert-after", "alert_after"), ("expected-status", "expected_status")] {
        if let Some(v) = get(label) {
            m[field] = parse_num(v, label)?;
        }
    }
    if let Some(v) = get("public") {
        m["public"] = Value::Bool(parse_bool(v)?);
    }
    Ok(m)
}

/// Monitors déclarés par une ressource. Le monitor de base existe si la plateforme sait déduire une
/// cible, ou si les labels en donnent une (ou un type, pour un heartbeat).
pub fn monitors(labels: &BTreeMap<String, String>, prefix: &str, d: &Defaults<'_>) -> Vec<R<Value>> {
    let (base, named) = split(labels, prefix);
    let mut out = Vec::new();
    let has_base = d.target.is_some() || base.contains_key("target") || base.contains_key("type");
    if has_base || named.is_empty() {
        out.push(monitor("default", &base, &base, d));
    }
    for (key, own) in &named {
        out.push(monitor(key, own, &base, d));
    }
    out
}

// ---------- Boucle de synchro ----------

pub struct Run {
    pub source: String,
    pub interval: u64,
    pub once: bool,
}

/// `collect` renvoie les monitors vus et les erreurs de lecture (ressource, message).
/// `after` reçoit la réponse de synchro (l'opérateur Kubernetes y lit les ids pour les statuts).
pub fn sync_loop(api: &Client, run: &Run, collect: &dyn Fn() -> R<(Vec<Value>, Vec<String>)>, after: &dyn Fn(&Value)) -> R<()> {
    loop {
        match collect() {
            Err(e) => eprintln!("[{}] discovery failed: {e}", run.source),
            Ok((monitors, problems)) => {
                for p in &problems {
                    eprintln!("[{}] skipped: {p}", run.source);
                }
                // Un monitor par external_id (réplicas d'un même service compose).
                let mut seen = std::collections::HashSet::new();
                let monitors: Vec<Value> = monitors.into_iter().filter(|m| seen.insert(m["external_id"].to_string())).collect();
                match api.call(Method::POST, "sync", Some(json!({ "source": run.source, "monitors": monitors }))) {
                    Err(e) => eprintln!("[{}] sync failed: {e}", run.source),
                    Ok(r) => {
                        report(&run.source, monitors.len(), &r);
                        after(&r);
                    }
                }
            }
        }
        if run.once {
            return Ok(());
        }
        thread::sleep(Duration::from_secs(run.interval));
    }
}

fn report(source: &str, declared: usize, r: &Value) {
    let n = |k: &str| r[k].as_array().map_or(0, Vec::len);
    println!(
        "[{source}] {declared} declared · {} created · {} updated · {} unchanged · {} errors · {} no longer declared (kept)",
        n("created"),
        n("updated"),
        r["unchanged"].as_u64().unwrap_or(0),
        n("errors"),
        n("missing"),
    );
    for e in r["errors"].as_array().into_iter().flatten() {
        eprintln!("[{source}] {}: {}", e["external_id"].as_str().unwrap_or("?"), e["error"].as_str().unwrap_or("?"));
    }
}

fn hostname() -> String {
    env::var("HOSTNAME")
        .ok()
        .or_else(|| fs::read_to_string("/etc/hostname").ok())
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "local".into())
}

pub fn default_docker_source() -> String {
    format!("docker:{}", hostname())
}

// ---------- Docker ----------

pub struct Docker {
    http: reqwest::blocking::Client,
    base: String,
}

impl Docker {
    /// `DOCKER_HOST` : unix:///chemin (défaut /var/run/docker.sock) ou tcp://hôte:port.
    pub fn connect(host: Option<String>) -> R<Self> {
        let host = host.or_else(|| env::var("DOCKER_HOST").ok()).unwrap_or_else(|| "unix:///var/run/docker.sock".into());
        let builder = reqwest::blocking::Client::builder().timeout(Duration::from_secs(30));
        if let Some(path) = host.strip_prefix("unix://") {
            #[cfg(unix)]
            {
                let http = builder.unix_socket(std::path::PathBuf::from(path)).build().map_err(|e| e.to_string())?;
                return Ok(Self { http, base: "http://docker".into() });
            }
            #[cfg(not(unix))]
            return Err(format!("unix sockets are not supported here: {path}"));
        }
        let base = host.replacen("tcp://", "http://", 1);
        Ok(Self { http: builder.build().map_err(|e| e.to_string())?, base: base.trim_end_matches('/').to_owned() })
    }

    pub fn collect(&self) -> R<(Vec<Value>, Vec<String>)> {
        // filters={"label":["nines.enable=true"]}, encodé.
        let filters = "%7B%22label%22%3A%5B%22nines.enable%3Dtrue%22%5D%7D";
        let res = self
            .http
            .get(format!("{}/containers/json?all=true&filters={filters}", self.base))
            .send()
            .map_err(|e| format!("cannot reach Docker at {}: {e}", self.base))?;
        if !res.status().is_success() {
            return Err(format!("Docker returned {}", res.status()));
        }
        let containers: Vec<Value> = res.json().map_err(|e| e.to_string())?;
        let (mut out, mut problems) = (Vec::new(), Vec::new());
        for c in containers {
            let labels: BTreeMap<String, String> = c["Labels"]
                .as_object()
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
                .unwrap_or_default();
            if !enabled(&labels, "nines.") {
                continue;
            }
            let container = c["Names"][0].as_str().unwrap_or("container").trim_start_matches('/').to_owned();
            let (project, service) = (labels.get("com.docker.compose.project"), labels.get("com.docker.compose.service"));
            let d = Defaults {
                name: service.cloned().unwrap_or_else(|| container.clone()),
                external_id: match (project, service) {
                    (Some(p), Some(s)) => format!("{p}/{s}"),
                    _ => container.clone(),
                },
                check_type: None,
                target: None,
                // Le secret vit dans l'environnement de l'agent, pas dans les labels (visibles par docker inspect).
                secret: Box::new(|var: &str| env::var(var).map_err(|_| format!("auth-secret: the agent has no {var} variable"))),
            };
            let labels = rename_secret_env(labels);
            for m in monitors(&labels, "nines.", &d) {
                match m {
                    Ok(m) => out.push(m),
                    Err(e) => problems.push(format!("container {container}: {e}")),
                }
            }
        }
        Ok((out, problems))
    }
}

/// Côté Docker, la référence de secret s'écrit `auth-secret-env` (nom de variable de l'agent).
fn rename_secret_env(labels: BTreeMap<String, String>) -> BTreeMap<String, String> {
    labels.into_iter().map(|(k, v)| (k.replace("auth-secret-env", "auth-secret"), v)).collect()
}

// ---------- Kubernetes ----------

pub struct Kube {
    http: reqwest::blocking::Client,
    base: String,
    token: Option<String>,
    namespace: Option<String>,
    /// NinesMonitor vus au dernier passage, pour écrire leur statut après la synchro.
    crs: std::cell::RefCell<Vec<Cr>>,
}

/// Une ressource NinesMonitor : où écrire le statut, et ce qu'elle a donné.
struct Cr {
    namespace: String,
    name: String,
    generation: i64,
    status: Value,
    external_id: String,
    error: Option<String>,
}

const SA: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

impl Kube {
    /// Dans le cluster : compte de service monté. Ailleurs : `--api-server` (ex. `kubectl proxy`).
    pub fn connect(api_server: Option<String>, token: Option<String>, namespace: Option<String>) -> R<Self> {
        let builder = reqwest::blocking::Client::builder().timeout(Duration::from_secs(30));
        if let Some(base) = api_server {
            let http = builder.build().map_err(|e| e.to_string())?;
            return Ok(Self { http, base: base.trim_end_matches('/').to_owned(), token, namespace, crs: Default::default() });
        }
        let (Ok(host), Ok(port)) = (env::var("KUBERNETES_SERVICE_HOST"), env::var("KUBERNETES_SERVICE_PORT")) else {
            return Err("not running in a cluster: pass --api-server (for example http://127.0.0.1:8001 with `kubectl proxy`)".into());
        };
        let ca = fs::read(format!("{SA}/ca.crt")).map_err(|e| format!("{SA}/ca.crt: {e}"))?;
        let ca = reqwest::Certificate::from_pem(&ca).map_err(|e| e.to_string())?;
        let token = fs::read_to_string(format!("{SA}/token")).map_err(|e| format!("{SA}/token: {e}"))?;
        let host = if host.contains(':') { format!("[{host}]") } else { host };
        let http = builder.add_root_certificate(ca).build().map_err(|e| e.to_string())?;
        Ok(Self { http, base: format!("https://{host}:{port}"), token: Some(token.trim().to_owned()), namespace, crs: Default::default() })
    }

    fn get(&self, path: &str) -> R<Option<Value>> {
        let mut req = self.http.get(format!("{}{path}", self.base));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let res = req.send().map_err(|e| format!("cannot reach the Kubernetes API at {}: {e}", self.base))?;
        match res.status().as_u16() {
            // Ressource absente du cluster (Gateway API pas installée).
            404 => Ok(None),
            s if (200..300).contains(&s) => res.json().map(Some).map_err(|e| e.to_string()),
            s => Err(format!("{path}: Kubernetes returned {s}")),
        }
    }

    fn list(&self, group: &str, resource: &str) -> R<Vec<Value>> {
        let ns = self.namespace.as_ref().map(|n| format!("/namespaces/{n}")).unwrap_or_default();
        let path = format!("{group}{ns}/{resource}");
        Ok(self.get(&path)?.and_then(|v| v["items"].as_array().cloned()).unwrap_or_default())
    }

    fn secret(&self, ns: &str, reference: &str) -> R<String> {
        let (name, key) = reference.split_once('/').ok_or("auth-secret must be <secret>/<key>")?;
        let s = self.get(&format!("/api/v1/namespaces/{ns}/secrets/{name}"))?.ok_or(format!("secret {ns}/{name} not found"))?;
        let b64 = s["data"][key].as_str().ok_or(format!("secret {ns}/{name} has no key {key}"))?;
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string())?;
        String::from_utf8(raw).map(|v| v.trim_end().to_owned()).map_err(|_| "secret is not UTF-8".into())
    }

    /// Statut des NinesMonitor : id de l'app, synced ou error, avec le message. Écrit seulement s'il change.
    pub fn write_status(&self, response: &Value) {
        for cr in self.crs.borrow().iter() {
            let api_error = response["errors"].as_array().into_iter().flatten().find(|e| e["external_id"] == cr.external_id.as_str()).and_then(|e| e["error"].as_str());
            let error = cr.error.as_deref().or(api_error);
            let app_id = response["ids"][&cr.external_id].as_u64();
            let (state, message) = match (error, app_id) {
                (Some(e), _) => ("error", e.to_owned()),
                (None, Some(_)) => ("synced", String::new()),
                (None, None) => continue,
            };
            let same = cr.status["state"] == state && cr.status["message"].as_str().unwrap_or("") == message && cr.status["appId"].as_u64() == app_id && cr.status["observedGeneration"].as_i64() == Some(cr.generation);
            if same {
                continue;
            }
            let mut status = json!({ "state": state, "message": message, "observedGeneration": cr.generation, "lastSyncedAt": chrono_now() });
            if let Some(id) = app_id {
                status["appId"] = json!(id);
            }
            let url = format!("{}/apis/nines.io/v1alpha1/namespaces/{}/ninesmonitors/{}/status", self.base, cr.namespace, cr.name);
            let mut req = self.http.patch(url).header("Content-Type", "application/merge-patch+json").body(json!({ "status": status }).to_string());
            if let Some(t) = &self.token {
                req = req.bearer_auth(t);
            }
            match req.send() {
                Ok(r) if r.status().is_success() => {}
                Ok(r) => eprintln!("ninesmonitor {}/{}: status update returned {}", cr.namespace, cr.name, r.status()),
                Err(e) => eprintln!("ninesmonitor {}/{}: status update failed: {e}", cr.namespace, cr.name),
            }
        }
    }

    /// NinesMonitor -> monitor de synchro. Les champs suivent l'API (camelCase côté Kubernetes).
    fn cr_monitor(&self, cr: &Value, ns: &str, name: &str) -> R<Value> {
        let spec = &cr["spec"];
        let mut m = json!({
            "external_id": format!("{ns}/ninesmonitor/{name}/default"),
            "name": spec["name"].as_str().unwrap_or(name),
            "check_type": spec["type"].as_str().unwrap_or("http"),
            "target": spec["target"].as_str().unwrap_or(""),
            "config": spec.get("config").cloned().unwrap_or(json!({})),
        });
        for (k, f) in [("group", "group"), ("publicName", "public_name"), ("description", "description"), ("autoIncident", "auto_incident")] {
            if let Some(v) = spec[k].as_str() {
                m[f] = json!(v);
            }
        }
        for (k, f) in [("interval", "interval_seconds"), ("timeout", "timeout_seconds"), ("retries", "retries"), ("degradedMs", "degraded_ms"), ("alertAfter", "alert_after"), ("expectedStatus", "expected_status")] {
            if let Some(v) = spec[k].as_u64() {
                m[f] = json!(v);
            }
        }
        if let Some(v) = spec["public"].as_bool() {
            m["public"] = json!(v);
        }
        if let (Some(sn), Some(key)) = (spec["authSecretRef"]["name"].as_str(), spec["authSecretRef"]["key"].as_str()) {
            m["config"]["auth_secret"] = json!(self.secret(ns, &format!("{sn}/{key}"))?);
        }
        Ok(m)
    }

    pub fn collect(&self) -> R<(Vec<Value>, Vec<String>)> {
        let mut found: Vec<(&str, Value, Option<String>, Option<String>)> = Vec::new();
        for ing in self.list("/apis/networking.k8s.io/v1", "ingresses")? {
            let (t, target) = ingress_target(&ing);
            found.push(("ingress", ing, t, target));
        }
        for route in self.list("/apis/gateway.networking.k8s.io/v1", "httproutes")? {
            let target = route["spec"]["hostnames"][0].as_str().map(|h| format!("https://{h}/"));
            found.push(("httproute", route, Some("http".into()), target));
        }
        for svc in self.list("/api/v1", "services")? {
            let target = service_target(&svc);
            found.push(("service", svc, Some("tcp".into()), target));
        }
        let (mut out, mut problems) = (Vec::new(), Vec::new());
        // Ressources NinesMonitor (CRD installé) : une ressource = un monitor, statut écrit en retour.
        let mut crs = Vec::new();
        for cr in self.list("/apis/nines.io/v1alpha1", "ninesmonitors")? {
            let ns = cr["metadata"]["namespace"].as_str().unwrap_or("default").to_owned();
            let name = cr["metadata"]["name"].as_str().unwrap_or("?").to_owned();
            let mut entry = Cr {
                external_id: format!("{ns}/ninesmonitor/{name}/default"),
                generation: cr["metadata"]["generation"].as_i64().unwrap_or(0),
                status: cr.get("status").cloned().unwrap_or(json!({})),
                namespace: ns.clone(),
                name: name.clone(),
                error: None,
            };
            match self.cr_monitor(&cr, &ns, &name) {
                Ok(m) => out.push(m),
                Err(e) => {
                    problems.push(format!("ninesmonitor {ns}/{name}: {e}"));
                    entry.error = Some(e);
                }
            }
            crs.push(entry);
        }
        *self.crs.borrow_mut() = crs;
        for (kind, obj, check_type, target) in found {
            let annotations: BTreeMap<String, String> = obj["metadata"]["annotations"]
                .as_object()
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
                .unwrap_or_default();
            if !enabled(&annotations, "nines.io/") {
                continue;
            }
            let ns = obj["metadata"]["namespace"].as_str().unwrap_or("default").to_owned();
            let name = obj["metadata"]["name"].as_str().unwrap_or("?").to_owned();
            let ns_for_secret = ns.clone();
            let d = Defaults {
                name: name.clone(),
                external_id: format!("{ns}/{kind}/{name}"),
                check_type,
                target,
                secret: Box::new(move |r: &str| self.secret(&ns_for_secret, r)),
            };
            for m in monitors(&annotations, "nines.io/", &d) {
                match m {
                    Ok(m) => out.push(m),
                    Err(e) => problems.push(format!("{kind} {ns}/{name}: {e}")),
                }
            }
        }
        Ok((out, problems))
    }
}

/// Ingress : https si l'hôte est couvert par un bloc tls, chemin de la première règle.
fn ingress_target(ing: &Value) -> (Option<String>, Option<String>) {
    let rule = &ing["spec"]["rules"][0];
    let Some(host) = rule["host"].as_str() else {
        return (Some("http".into()), None);
    };
    let tls = ing["spec"]["tls"].as_array().into_iter().flatten().any(|t| t["hosts"].as_array().into_iter().flatten().any(|h| h.as_str() == Some(host)));
    let path = rule["http"]["paths"][0]["path"].as_str().unwrap_or("/");
    (Some("http".into()), Some(format!("{}://{host}{path}", if tls { "https" } else { "http" })))
}

/// Service : adresse du load balancer si elle existe, sinon le nom DNS interne, premier port.
fn service_target(svc: &Value) -> Option<String> {
    let port = svc["spec"]["ports"][0]["port"].as_u64()?;
    let lb = &svc["status"]["loadBalancer"]["ingress"][0];
    let host = lb["hostname"].as_str().or_else(|| lb["ip"].as_str()).map(str::to_owned).unwrap_or_else(|| {
        format!("{}.{}.svc.cluster.local", svc["metadata"]["name"].as_str().unwrap_or("?"), svc["metadata"]["namespace"].as_str().unwrap_or("default"))
    });
    Some(format!("{host}:{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn defaults(target: Option<&str>) -> Defaults<'static> {
        Defaults {
            name: "api".into(),
            external_id: "shop/api".into(),
            check_type: None,
            target: target.map(str::to_owned),
            secret: Box::new(|v: &str| Ok(format!("secret-of-{v}"))),
        }
    }

    #[test]
    fn docker_labels() {
        let l = labels(&[
            ("nines.enable", "true"),
            ("nines.target", "https://api.example.com/health"),
            ("nines.group", "Production"),
            ("nines.interval", "30"),
            ("nines.config.json_path", "$.status"),
            ("nines.config.ignore-tls", "yes"),
            ("nines.auth-secret", "API_TOKEN"),
            ("nines.monitors.db.type", "tcp"),
            ("nines.monitors.db.target", "db:5432"),
            ("nines.monitors.db.interval", "120"),
            ("other.label", "x"),
        ]);
        assert!(enabled(&l, "nines."));
        let m: Vec<Value> = monitors(&l, "nines.", &defaults(None)).into_iter().map(Result::unwrap).collect();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0]["external_id"], "shop/api/default");
        assert_eq!(m[0]["check_type"], "http");
        assert_eq!(m[0]["interval_seconds"], 30);
        assert_eq!(m[0]["config"]["json_path"], "$.status");
        assert_eq!(m[0]["config"]["ignore_tls"], true);
        assert_eq!(m[0]["config"]["auth_secret"], "secret-of-API_TOKEN");
        assert_eq!(m[1]["name"], "api db");
        assert_eq!(m[1]["target"], "db:5432");
        assert_eq!(m[1]["interval_seconds"], 120, "own value wins");
        assert_eq!(m[1]["group"], "Production", "group is inherited");
        assert!(m[1]["config"].get("json_path").is_none(), "config is not inherited");
    }

    #[test]
    fn named_only_and_errors() {
        let l = labels(&[("nines.enable", "true"), ("nines.monitors.hb.type", "heartbeat")]);
        let m = monitors(&l, "nines.", &defaults(None));
        assert_eq!(m.len(), 1, "no base monitor without a target");
        let bad = labels(&[("nines.enable", "true"), ("nines.target", "x"), ("nines.interval", "soon")]);
        assert!(monitors(&bad, "nines.", &defaults(None))[0].is_err());
        assert!(!enabled(&labels(&[("nines.enable", "false")]), "nines."));
    }

    #[test]
    fn kubernetes_targets() {
        let ing = json!({"spec": {"rules": [{"host": "shop.example.com", "http": {"paths": [{"path": "/health"}]}}], "tls": [{"hosts": ["shop.example.com"]}]}});
        assert_eq!(ingress_target(&ing).1.as_deref(), Some("https://shop.example.com/health"));
        let plain = json!({"spec": {"rules": [{"host": "a.example.com"}]}});
        assert_eq!(ingress_target(&plain).1.as_deref(), Some("http://a.example.com/"));
        let svc = json!({"metadata": {"name": "db", "namespace": "prod"}, "spec": {"ports": [{"port": 5432}]}});
        assert_eq!(service_target(&svc).as_deref(), Some("db.prod.svc.cluster.local:5432"));
        let lb = json!({"metadata": {"name": "web"}, "spec": {"ports": [{"port": 443}]}, "status": {"loadBalancer": {"ingress": [{"ip": "203.0.113.7"}]}}});
        assert_eq!(service_target(&lb).as_deref(), Some("203.0.113.7:443"));
        let a = labels(&[("nines.io/enabled", "true"), ("nines.io/config", r#"{"keyword":"ok"}"#)]);
        let m = monitors(&a, "nines.io/", &defaults(Some("https://shop.example.com/health")));
        assert_eq!(m[0].as_ref().unwrap()["config"]["keyword"], "ok");
        assert_eq!(m[0].as_ref().unwrap()["target"], "https://shop.example.com/health");
    }
}

/// Date RFC 3339 en UTC, sans dépendance de date.
fn chrono_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Algorithme civil de Howard Hinnant (jours depuis 1970 -> date grégorienne).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod date_tests {
    #[test]
    fn rfc3339() {
        let d = super::chrono_now();
        assert_eq!(d.len(), 20);
        assert!(d.starts_with("20") && d.ends_with('Z') && &d[10..11] == "T");
    }
}
