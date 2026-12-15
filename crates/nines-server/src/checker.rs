use std::time::Duration;

use actix_web::rt;
use chrono::{DateTime, Utc};
use sqlx::MySqlPool;
use tracing::{error, info};

use crate::monitors::{self, Clients, Outcome, Status, Target};
use crate::{alerts, settings};

#[derive(sqlx::FromRow)]
struct DueApp {
    id: u64,
    name: String,
    check_type: String,
    url: String,
    config: Option<String>,
    expected_status: u16,
    interval_seconds: u32,
    timeout_seconds: u32,
    retries: u8,
    degraded_ms: u32,
    last_push_at: Option<DateTime<Utc>>,
    dns_last: Option<String>,
    created_at: DateTime<Utc>,
}

/// Boucle de planification : toutes les 2s, lance les checks des apps arrivées à échéance.
// Plusieurs instances possibles : chaque check est pris par un UPDATE conditionnel (une seule instance gagne).
/// Clients HTTP partagés par le planificateur et les checks à la demande.
fn clients() -> std::sync::Arc<Clients> {
    static C: std::sync::OnceLock<std::sync::Arc<Clients>> = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Arc::new(Clients::new())).clone()
}

/// « Check now » : exécute et enregistre le check tout de suite (alerting compris).
/// None pour un heartbeat dans les temps (rien à vérifier côté serveur).
pub async fn check_now(pool: &MySqlPool, app_id: u64) -> Result<Option<Outcome>, sqlx::Error> {
    let local: bool = sqlx::query_scalar("SELECT local_check FROM apps WHERE id = ?").bind(app_id).fetch_one(pool).await?;
    let app: DueApp = sqlx::query_as(
        "SELECT id, name, CAST(check_type AS CHAR) AS check_type, url, config, expected_status,
                interval_seconds, timeout_seconds, retries, degraded_ms, last_push_at, dns_last, created_at
         FROM apps WHERE id = ?",
    ).bind(app_id).fetch_one(pool).await?;
    let Some(out) = run(&app, &clients()).await else { return Ok(None) };
    // Vérifiée seulement par des sondes : le serveur ne vote pas, le résultat est indicatif.
    if local || app.check_type == "heartbeat" {
        record(pool, app.id, 0, &out).await?;
    }
    Ok(Some(out))
}

/// « Test » du formulaire : exécute un check avec des réglages pas encore enregistrés.
pub async fn test(f: &crate::apps::AppFields, dns_last: Option<&str>) -> Outcome {
    let target = Target {
        kind: &f.check_type,
        target: &f.url,
        config: &f.config,
        expected_status: f.expected_status,
        timeout: Duration::from_secs(f.timeout_seconds.into()),
        degraded_ms: f.degraded_ms,
        dns_last,
    };
    monitors::run(&target, &clients()).await
}

pub fn spawn(pool: MySqlPool) {
    let clients = clients();

    rt::spawn(async move {
        let mut tick = rt::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            let due: Vec<DueApp> = match sqlx::query_as(
                "SELECT id, name, CAST(check_type AS CHAR) AS check_type, url, config, expected_status,
                        interval_seconds, timeout_seconds, retries, degraded_ms, last_push_at, dns_last, created_at
                 FROM apps WHERE enabled AND (local_check OR check_type = 'heartbeat') AND next_check_at <= NOW(3)",
            )
            .fetch_all(&pool)
            .await
            {
                Ok(d) => d,
                Err(e) => {
                    error!("scheduler query failed: {e}");
                    continue;
                }
            };

            for app in due {
                // Reprogrammé avant de lancer : un check lent ne sera pas relancé en double.
                match sqlx::query(
                    "UPDATE apps SET next_check_at = NOW(3) + INTERVAL interval_seconds SECOND
                     WHERE id = ? AND next_check_at <= NOW(3)",
                )
                .bind(app.id)
                .execute(&pool)
                .await
                {
                    Ok(r) if r.rows_affected() == 1 => {}
                    Ok(_) => continue,
                    Err(e) => {
                        error!("reschedule app {} failed: {e}", app.id);
                        continue;
                    }
                }
                let (pool, clients) = (pool.clone(), clients.clone());
                rt::spawn(async move {
                    let Some(out) = run(&app, &clients).await else {
                        return;
                    };
                    if let Err(e) = record(&pool, app.id, 0, &out).await {
                        error!("record check for app {} failed: {e}", app.id);
                    }
                    info!(
                        "check {} [{}] -> {} ({:?}, {:?}ms){}",
                        app.name,
                        app.check_type,
                        out.status.as_str(),
                        out.http_status,
                        out.latency_ms,
                        out.error.as_deref().map(|e| format!(" {e}")).unwrap_or_default()
                    );
                });
            }
        }
    });
}

/// None : rien à enregistrer (heartbeat dans les temps, le push enregistre lui-même).
async fn run(app: &DueApp, clients: &Clients) -> Option<Outcome> {
    let config = monitors::decrypt(app.config.as_deref());
    if app.check_type == "heartbeat" {
        return monitors::heartbeat(app.last_push_at, app.created_at, i64::from(app.interval_seconds), config.grace());
    }
    let target = Target {
        kind: &app.check_type,
        target: &app.url,
        config: &config,
        expected_status: app.expected_status,
        timeout: Duration::from_secs(app.timeout_seconds.into()),
        degraded_ms: app.degraded_ms,
        dns_last: app.dns_last.as_deref(),
    };
    let mut out = monitors::run(&target, clients).await;
    // Relances rapides : une panne n'est comptée qu'après `retries` échecs de suite.
    for _ in 0..app.retries {
        if out.status != Status::Down {
            break;
        }
        rt::time::sleep(Duration::from_secs(1)).await;
        out = monitors::run(&target, clients).await;
    }
    Some(out)
}

/// Tolérance : un échec n'est une panne qu'au `alert_after`-ième de suite. Avant, il est
/// enregistré « degraded » (disponible, sans alerte) avec sa cause, pour ne pas afficher de faux
/// « Down » sur un raté isolé.
fn confirm(status: Status, error: Option<&str>, failures_before: u32, alert_after: u8) -> (Status, Option<String>) {
    let nth = failures_before + 1;
    if status != Status::Down || nth >= u32::from(alert_after) {
        return (status, error.map(str::to_owned));
    }
    let cause = error.unwrap_or("check failed");
    (Status::Degraded, Some(format!("unconfirmed failure {nth}/{alert_after}: {cause}")))
}

/// Statut agrégé sur plusieurs emplacements : panne si au moins `quorum` emplacements sont en
/// panne (0 = majorité) ; une panne vue par moins d'emplacements est un dégradé, avec qui la voit.
pub fn quorum_status(results: &[(String, Status)], quorum: u8) -> (Status, Option<String>) {
    let total = results.len();
    if total == 0 {
        return (Status::Up, None);
    }
    let need = if quorum == 0 { total / 2 + 1 } else { usize::from(quorum).min(total) };
    let down: Vec<&str> = results.iter().filter(|r| r.1 == Status::Down).map(|r| r.0.as_str()).collect();
    if down.len() >= need {
        return (Status::Down, Some(format!("down from {} ({}/{total})", down.join(", "), down.len())));
    }
    if !down.is_empty() {
        return (Status::Degraded, Some(format!("down from {} only ({}/{total}, quorum {need})", down.join(", "), down.len())));
    }
    let degraded: Vec<&str> = results.iter().filter(|r| r.1 == Status::Degraded).map(|r| r.0.as_str()).collect();
    if degraded.is_empty() {
        (Status::Up, None)
    } else {
        (Status::Degraded, Some(format!("degraded from {}", degraded.join(", "))))
    }
}

/// Agrège le résultat d'un emplacement avec les derniers résultats frais des autres.
/// `location` : 0 = le serveur, sinon l'id de la sonde. Une app sans sonde garde le résultat tel quel.
async fn aggregate(tx: &mut sqlx::MySqlConnection, app_id: u64, location: u64, out: &Outcome) -> Result<Option<(Status, Option<String>)>, sqlx::Error> {
    let (interval, local, quorum, probes): (u32, bool, u8, i64) = sqlx::query_as(
        "SELECT interval_seconds, local_check, quorum, (SELECT COUNT(*) FROM app_probes WHERE app_id = a.id) FROM apps a WHERE id = ?",
    )
    .bind(app_id)
    .fetch_one(&mut *tx)
    .await?;
    // Une seule source de vérité : le serveur seul, ou un heartbeat (poussé, sans emplacement).
    let heartbeat: bool = sqlx::query_scalar("SELECT check_type = 'heartbeat' FROM apps WHERE id = ?").bind(app_id).fetch_one(&mut *tx).await?;
    if (probes == 0 && local) || heartbeat {
        return Ok(None);
    }
    sqlx::query(
        "REPLACE INTO location_results (app_id, probe_id, status, http_status, latency_ms, error, checked_at) VALUES (?, ?, ?, ?, ?, ?, NOW(3))",
    )
    .bind(app_id)
    .bind(location)
    .bind(out.status.as_str())
    .bind(out.http_status)
    .bind(out.latency_ms)
    .bind(out.error.as_deref().map(|e| e.chars().take(512).collect::<String>()))
    .execute(&mut *tx)
    .await?;
    // Emplacements actifs, résultats récents seulement : une sonde muette ne fait pas de vote.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT COALESCE(p.name, 'server'), CAST(lr.status AS CHAR) FROM location_results lr
         LEFT JOIN probes p ON p.id = lr.probe_id
         WHERE lr.app_id = ? AND lr.checked_at >= NOW(3) - INTERVAL ? SECOND
           AND ((lr.probe_id = 0 AND ?) OR lr.probe_id IN (SELECT probe_id FROM app_probes WHERE app_id = ?))
         ORDER BY lr.probe_id",
    )
    .bind(app_id)
    .bind(interval * 3 + 60)
    .bind(local)
    .bind(app_id)
    .fetch_all(&mut *tx)
    .await?;
    let results: Vec<(String, Status)> = rows
        .into_iter()
        .map(|(n, s)| (n, match s.as_str() { "down" => Status::Down, "degraded" => Status::Degraded, _ => Status::Up }))
        .collect();
    Ok(Some(quorum_status(&results, quorum)))
}

pub async fn record(pool: &MySqlPool, app_id: u64, location: u64, out: &Outcome) -> Result<(), sqlx::Error> {
    let instance = &settings::load(pool).await?.instance_name;
    let mut tx = pool.begin().await?;
    let (failures, alert_after, prev_status): (u32, u8, String) =
        sqlx::query_as("SELECT consecutive_failures, alert_after, CAST(status AS CHAR) FROM apps WHERE id = ? FOR UPDATE")
            .bind(app_id)
            .fetch_one(&mut *tx)
            .await?;
    // Plusieurs emplacements : le quorum décide du statut, la cause dit qui voit quoi.
    let agg = aggregate(&mut tx, app_id, location, out).await?;
    // Un résultat par emplacement arrive à chaque intervalle : on n'enregistre (et n'alerte) qu'une
    // évaluation par intervalle, sauf changement de statut, pour que alert_after compte des intervalles.
    if let Some((status, _)) = &agg {
        let last: Option<(String, bool)> = sqlx::query_as(
            "SELECT CAST(c.status AS CHAR), c.checked_at > NOW(3) - INTERVAL (a.interval_seconds - 1) SECOND
             FROM checks c JOIN apps a ON a.id = c.app_id WHERE c.app_id = ? ORDER BY c.id DESC LIMIT 1",
        )
        .bind(app_id)
        .fetch_optional(&mut *tx)
        .await?;
        let recent_same = last.is_some_and(|(s, recent)| recent && (s == status.as_str() || (s == "degraded" && *status == Status::Down && failures + 1 < u32::from(alert_after))));
        if recent_same {
            return tx.commit().await;
        }
    }
    let (raw_status, raw_error) = match &agg {
        Some((s, e)) => (*s, e.clone().or_else(|| out.error.clone())),
        None => (out.status, out.error.clone()),
    };
    let out = &Outcome { status: raw_status, error: raw_error, ..out.clone() };
    let (shown, error) = confirm(out.status, out.error.as_deref(), failures, alert_after);
    let status = shown.as_str();
    // Seuls les changements d'état survivent aux 24 h de brut (voir ops::housekeeping).
    sqlx::query(
        "INSERT INTO checks (app_id, status, http_status, latency_ms, metric, error, transition) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(app_id)
    .bind(status)
    .bind(out.http_status)
    .bind(out.latency_ms)
    .bind(out.metric)
    .bind(&error)
    .bind(prev_status != status)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO check_daily (app_id, day, up, degraded, total, latency_sum, latency_count)
         VALUES (?, UTC_DATE(), ?, ?, 1, ?, ?)
         ON DUPLICATE KEY UPDATE up = up + VALUES(up), degraded = degraded + VALUES(degraded), total = total + 1,
                                 latency_sum = latency_sum + VALUES(latency_sum), latency_count = latency_count + VALUES(latency_count)",
    )
    .bind(app_id)
    .bind(u32::from(status != "down"))
    .bind(u32::from(status == "degraded"))
    .bind(u64::from(out.latency_ms.unwrap_or(0)))
    .bind(u32::from(out.latency_ms.is_some()))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE apps SET status = ?, last_checked_at = NOW(3),
                cert_expires_at = COALESCE(?, cert_expires_at), dns_last = COALESCE(?, dns_last)
         WHERE id = ?",
    )
    .bind(status)
    .bind(out.cert_expires_at)
    .bind(&out.dns_answer)
    .bind(app_id)
    .execute(&mut *tx)
    .await?;
    // Dégradé = disponible. L'alerting compte l'échec réel (non confirmé compris) pour atteindre le seuil.
    let check = alerts::CheckResult {
        up: out.status != Status::Down,
        http_status: out.http_status,
        latency_ms: out.latency_ms,
        error: out.error.as_deref(),
    };
    alerts::on_check(&mut tx, app_id, instance, &check).await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_confirmed_at_alert_after() {
        let (s, e) = confirm(Status::Down, Some("refused"), 0, 3);
        assert_eq!(s, Status::Degraded);
        assert_eq!(e.as_deref(), Some("unconfirmed failure 1/3: refused"));
        assert_eq!(confirm(Status::Down, Some("refused"), 1, 3).0, Status::Degraded);
        assert_eq!(confirm(Status::Down, Some("refused"), 2, 3).0, Status::Down, "third in a row is down");
        assert_eq!(confirm(Status::Down, Some("refused"), 7, 3).0, Status::Down, "stays down");
        assert_eq!(confirm(Status::Down, None, 0, 1).0, Status::Down, "alert_after 1: no tolerance");
        let (s, e) = confirm(Status::Degraded, Some("slow"), 0, 3);
        assert_eq!((s, e.as_deref()), (Status::Degraded, Some("slow")), "real degraded is untouched");
        assert_eq!(confirm(Status::Up, None, 2, 3).0, Status::Up);
    }

    #[test]
    fn quorum_decides_down() {
        let r = |v: &[(&str, Status)]| v.iter().map(|(n, s)| (n.to_string(), *s)).collect::<Vec<_>>();
        let three = r(&[("server", Status::Up), ("eu", Status::Down), ("us", Status::Up)]);
        assert_eq!(quorum_status(&three, 0).0, Status::Degraded, "1/3 is not a majority");
        assert!(quorum_status(&three, 0).1.unwrap().contains("eu only"));
        assert_eq!(quorum_status(&three, 1).0, Status::Down, "quorum 1: any location");
        let two_down = r(&[("server", Status::Down), ("eu", Status::Down), ("us", Status::Up)]);
        assert_eq!(quorum_status(&two_down, 0).0, Status::Down);
        assert_eq!(quorum_status(&two_down, 3).0, Status::Degraded, "quorum 3 needs all three");
        assert_eq!(quorum_status(&r(&[("eu", Status::Down)]), 5).0, Status::Down, "quorum capped to the locations");
        assert_eq!(quorum_status(&r(&[("a", Status::Up), ("b", Status::Degraded)]), 0).0, Status::Degraded);
        assert_eq!(quorum_status(&[], 0).0, Status::Up);
    }
}
