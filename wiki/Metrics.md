# Metrics

nines exposes Prometheus metrics on `GET /metrics`.

## Enabling

Set `METRICS_TOKEN` to a random value of at least 16 characters and restart:

```bash
METRICS_TOKEN=$(openssl rand -hex 24)
```

Without a valid token configured, `/metrics` returns `404`. With one, requests
must send `Authorization: Bearer <METRICS_TOKEN>` (compared in constant time),
otherwise `401`. Session cookies and API tokens are not accepted on this endpoint.

```yaml
# prometheus.yml
scrape_configs:
  - job_name: nines
    scheme: https
    metrics_path: /metrics
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/nines_token
    static_configs:
      - targets: ["status.example.com"]
```

## Metrics

| Metric | Labels | Value |
| --- | --- | --- |
| `nines_app_up` | `app_id`, `app`, `group` | `1` last check up or degraded, `0` last check down, `-1` unknown or paused. |
| `nines_app_latency_ms` | `app_id`, `app` | Latency of the latest check (apps with a latency only). |
| `nines_app_uptime_ratio_24h` | `app_id`, `app` | Share (0 to 1) of non-down checks over the last 24 hours (apps with checks only). |
| `nines_alerts_open` | | Open alerts. |
| `nines_incidents_open` | | Unresolved incidents. |
| `nines_deliveries_pending` | | Notifications waiting in the queue (including those waiting for a retry). |

All values are gauges computed at scrape time. `group` is empty for apps
without a group.

```
# HELP nines_app_up 1 if the last check succeeded (up or degraded), 0 if it failed, -1 if unknown or paused.
# TYPE nines_app_up gauge
nines_app_up{app_id="3",app="API",group="Core"} 1
# HELP nines_app_latency_ms Response time of the last check.
# TYPE nines_app_latency_ms gauge
nines_app_latency_ms{app_id="3",app="API"} 84
# HELP nines_app_uptime_ratio_24h Share of successful checks over 24 hours.
# TYPE nines_app_uptime_ratio_24h gauge
nines_app_uptime_ratio_24h{app_id="3",app="API"} 0.998611
# TYPE nines_alerts_open gauge
nines_alerts_open 0
# TYPE nines_incidents_open gauge
nines_incidents_open 0
# TYPE nines_deliveries_pending gauge
nines_deliveries_pending 0
```

Example alert rules:

```yaml
groups:
  - name: nines
    rules:
      - alert: NinesNotificationsStuck
        expr: nines_deliveries_pending > 20
        for: 15m
      - alert: NinesAppDown
        expr: nines_app_up == 0
        for: 5m
```

## Health

`GET /health` (no authentication) returns `200 {"status":"ok","db":"ok"}`, or
`503 {"status":"degraded","db":"down"}` when the database does not answer. The
Docker image uses it as its `HEALTHCHECK`.
