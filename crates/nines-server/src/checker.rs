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
pub fn spawn(pool: MySqlPool) {
    let clients = std::sync::Arc::new(Clients::new());

    rt::spawn(async move {
        let mut tick = rt::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            let due: Vec<DueApp> = match sqlx::query_as(
                "SELECT id, name, CAST(check_type AS CHAR) AS check_type, url, config, expected_status,
                        interval_seconds, timeout_seconds, retries, degraded_ms, last_push_at, dns_last, created_at
                 FROM apps WHERE enabled AND next_check_at <= NOW(3)",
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
                    if let Err(e) = record(&pool, app.id, &out).await {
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

pub async fn record(pool: &MySqlPool, app_id: u64, out: &Outcome) -> Result<(), sqlx::Error> {
    let instance = &settings::load(pool).await?.instance_name;
    let mut tx = pool.begin().await?;
    let (failures, alert_after): (u32, u8) =
        sqlx::query_as("SELECT consecutive_failures, alert_after FROM apps WHERE id = ? FOR UPDATE")
            .bind(app_id)
            .fetch_one(&mut *tx)
            .await?;
    let (shown, error) = confirm(out.status, out.error.as_deref(), failures, alert_after);
    let status = shown.as_str();
    sqlx::query(
        "INSERT INTO checks (app_id, status, http_status, latency_ms, metric, error) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(app_id)
    .bind(status)
    .bind(out.http_status)
    .bind(out.latency_ms)
    .bind(out.metric)
    .bind(&error)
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
}
