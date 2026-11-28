use std::time::{Duration, Instant};

use actix_web::rt;
use sqlx::MySqlPool;
use tracing::{error, info};

use crate::{alerts, settings};

#[derive(sqlx::FromRow)]
struct DueApp {
    id: u64,
    name: String,
    url: String,
    expected_status: u16,
    timeout_seconds: u32,
}

struct Outcome {
    up: bool,
    http_status: Option<u16>,
    latency_ms: Option<u32>,
    error: Option<String>,
}

/// Boucle de planification : toutes les 2s, lance les checks des apps arrivées à échéance.
// Plusieurs instances possibles : chaque check est pris par un UPDATE conditionnel (une seule instance gagne).
pub fn spawn(pool: MySqlPool) {
    let client = reqwest::Client::builder()
        .user_agent(concat!("nines/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client");

    rt::spawn(async move {
        let mut tick = rt::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            let due: Vec<DueApp> = match sqlx::query_as(
                "SELECT id, name, url, expected_status, timeout_seconds FROM apps
                 WHERE enabled AND next_check_at <= NOW(3)",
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
                let (pool, client) = (pool.clone(), client.clone());
                rt::spawn(async move {
                    let out = check_http(&client, &app).await;
                    if let Err(e) = record(&pool, app.id, &out).await {
                        error!("record check for app {} failed: {e}", app.id);
                    }
                    info!(
                        "check {} -> {} ({:?}, {:?}ms){}",
                        app.name,
                        if out.up { "up" } else { "down" },
                        out.http_status,
                        out.latency_ms,
                        out.error
                            .as_deref()
                            .map(|e| format!(" {e}"))
                            .unwrap_or_default()
                    );
                });
            }
        }
    });
}

async fn check_http(client: &reqwest::Client, app: &DueApp) -> Outcome {
    let start = Instant::now();
    let res = client
        .get(&app.url)
        .timeout(Duration::from_secs(app.timeout_seconds.into()))
        .send()
        .await;
    let latency_ms = Some(start.elapsed().as_millis().min(u32::MAX as u128) as u32);
    match res {
        Ok(r) => {
            let code = r.status().as_u16();
            let up = code == app.expected_status;
            Outcome {
                up,
                http_status: Some(code),
                latency_ms,
                error: (!up).then(|| format!("expected {}, got {code}", app.expected_status)),
            }
        }
        Err(e) => Outcome {
            up: false,
            http_status: None,
            latency_ms: None,
            error: Some(e.to_string().chars().take(512).collect()),
        },
    }
}

async fn record(pool: &MySqlPool, app_id: u64, out: &Outcome) -> Result<(), sqlx::Error> {
    let instance = &settings::load(pool).await?.instance_name;
    let status = if out.up { "up" } else { "down" };
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO checks (app_id, status, http_status, latency_ms, error) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(app_id)
    .bind(status)
    .bind(out.http_status)
    .bind(out.latency_ms)
    .bind(&out.error)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE apps SET status = ?, last_checked_at = NOW(3) WHERE id = ?")
        .bind(status)
        .bind(app_id)
        .execute(&mut *tx)
        .await?;
    let check = alerts::CheckResult {
        up: out.up,
        http_status: out.http_status,
        latency_ms: out.latency_ms,
        error: out.error.as_deref(),
    };
    alerts::on_check(&mut tx, app_id, instance, &check).await?;
    tx.commit().await
}
