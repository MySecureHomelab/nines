<p align="center">
  <img src="wiki/images/banner.png" alt="A nines public status page in a browser: all systems operational, 99.98% uptime over 30 days, 90-day uptime bars per service" width="100%">
</p>

<h1 align="center">nines</h1>

<p align="center">
  <strong>Self-hosted status pages and uptime monitoring, with the pro features built in.</strong><br>
  Monitors, alerting, on-call, incidents, public status pages, SLA reports and a full JSON API.<br>
  One Rust binary and a MariaDB database.
</p>

<p align="center">
  <a href="https://github.com/MySecureHomelab/nines/wiki">Documentation</a> ·
  <a href="https://github.com/MySecureHomelab/nines/wiki/Installation">Installation</a> ·
  <a href="https://github.com/MySecureHomelab/nines/wiki/API">API</a> ·
  <a href="openapi.yaml">OpenAPI spec</a>
</p>

---

## Why nines

- **Everything in one place.** Checks, alerts, incident updates and public status pages share one data model. An outage opens an alert, can declare an incident and shows up on the status page without any glue scripts.
- **The pro part is not a paid tier.** Roles, SSO, 2FA, API tokens, audit log, escalation, on-call rotations, maintenance windows, SLA reports and backups are all included.
- **API first.** Anything you can do in the admin, you can script through the JSON API. Every route is described in an [OpenAPI 3.1](openapi.yaml) file.
- **Small to run.** One server process and MariaDB, with migrations applied automatically at start-up. Several instances can share one database.

## Features

### Monitoring

| Check type | Target | What it verifies |
| --- | --- | --- |
| **HTTP(S)** | URL | Method, headers, body, Basic or Bearer auth, accepted status codes (`200-299, 301, 2xx`), redirects on or off, TLS verification, keyword present or absent, regex, JSON path value (`$.status`), certificate expiry |
| **TLS certificate** | `host:port` | The handshake succeeds against public roots, and the certificate is not about to expire: degraded below the warning threshold (14 days by default), down once expired |
| **TCP port** | `host:port` | The port accepts connections: databases, SMTP, SSH, brokers |
| **Ping (ICMP)** | host | 1 to 10 echo requests: round-trip time and packet loss |
| **DNS record** | name | A, AAAA, CNAME, MX, TXT, NS, SOA, CAA, SRV or PTR, custom resolver, expected values, change detection |
| **Heartbeat (push)** | none | Your cron job or worker calls a private URL; nines alerts when it goes quiet |

Each monitor has an interval and a timeout. It can retry quickly before a failure counts, and it can have a latency threshold. A check is **up**, **degraded** (still available and shown, but no alert) or **down**. Raw checks are kept 24 hours, status changes for a retention period; daily rollups are kept forever.

- **Test** a monitor from its form before saving it, and **Check now** from its page (or `POST /api/apps/{id}/check`).
- **Multi-region probes:** run `nines-server probe` in other regions or networks and check an app from several locations. It is down only when a quorum agrees; a failure seen from fewer locations shows as degraded, with the locations that see it.

### Auto-discovery

Declare monitors next to your services, in Docker labels, Kubernetes annotations (Ingress, HTTPRoute, Service) or `NinesMonitor` custom resources. An agent syncs them to nines and writes the result back in each `NinesMonitor` status. It only adds and updates: a container or Ingress removed by mistake keeps its monitor, which goes down and alerts.

```yaml
labels:
  nines.enable: "true"
  nines.target: "https://api.example.com/health"
  nines.config.keyword: "ok"
```

### Alerting and on-call

- An alert opens after *N* consecutive failures. It notifies **once on failure and once on recovery**, so a flapping service does not flood anyone.
- **20 notification channels:** Slack, Discord, Microsoft Teams, Telegram, Mattermost, Rocket.Chat, Google Chat, Matrix, Signal, PagerDuty, Opsgenie, Grafana OnCall, incident.io, ntfy, Gotify, Pushover, Email (SMTP), Twilio SMS, signed Webhook and Apprise (100+ services).
- Each channel has its own routing (all apps, groups or single apps), event filters, minimum severity, quiet hours and message templates.
- **Escalation** to more channels when nobody acknowledges an alert, and **reminders** while it stays open.
- **On-call rotations** name the person on duty in every notification.
- **Maintenance windows** keep checks running but silence alerts, and status pages show "Maintenance".
- Notifications go through a durable queue with retries. Every delivery is logged and can be resent in one click.
- **Integrations:** Prometheus Alertmanager, Grafana or any JSON sender declare incidents through an inbound webhook, and resolve them when the alert clears.

### Incidents and status pages

- Incidents are declared by hand or **automatically** from alerts. They have four severities and a public timeline: Investigating, Identified, Monitoring, Resolved.
- **Several status pages.** Each has its own slug or custom domain, language (English or French), logo, accent color, header and footer links, and selection of services.
- Pages show 90-day uptime bars, response time, active and past incidents, and upcoming maintenance.
- Atom feed, public JSON, iframe embed, and SVG badges for status and uptime.
- **Subscribers:** visitors subscribe to a page's incidents and maintenance by email (double opt-in), Slack or webhook, for all services or a selection, with one-click unsubscribe.

### Access, security and operations

- Roles: `admin`, `editor`, `viewer` and `member`.
- Password sign-in with **TOTP 2FA**, **OpenID Connect SSO**, and personal **API tokens** with read or write scope.
- **Audit log** of every write, with actor, result and IP address.
- Secrets (channel credentials, monitor auth, TOTP) are encrypted at rest with AES-256-GCM and never returned by the API.
- Strict Content Security Policy, same-origin checks on forms, `SameSite=Strict` session cookie, login rate limiting.
- Monthly **SLA reports** against a target, as a page, JSON or CSV.
- **Backup and restore** of the whole configuration as JSON.
- **Prometheus** `/metrics` endpoint and a `/health` probe.

## Quick start

```bash
git clone https://github.com/MySecureHomelab/nines.git
cd nines
export SECRET_KEY="$(openssl rand -hex 32)"   # keep it safe: it encrypts stored secrets
docker compose up -d --build
docker compose logs server | grep -A1 "Admin account created"
```

Open <http://localhost:8080/login> and sign in with the email and password printed in the log. Add your first app from **Apps → New app**; its first check runs within a few seconds. The public status page is at <http://localhost:8080/>.

Prefer a prebuilt image? Releases are published as `ghcr.io/mysecurehomelab/nines:<version>` and `:latest` ([changelog](CHANGELOG.md)).

For production (reverse proxy, `PUBLIC_URL`, cookies, SSO), see [Installation](https://github.com/MySecureHomelab/nines/wiki/Installation).

## Configuration

nines reads its configuration from environment variables. Everything else is set from the admin or the API.

| Variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_URL` | required | MariaDB or MySQL URL, e.g. `mysql://nines:nines@mariadb:3306/nines` |
| `SECRET_KEY` | required | 32+ characters; encrypts stored secrets. Never change it once set. |
| `PUBLIC_URL` | empty | Public base URL, used for links in notifications and feeds, and for the OIDC redirect |
| `PORT` / `BIND_ADDR` | `8080` / `0.0.0.0` | Listening port and address |
| `ADMIN_EMAIL` | `admin@localhost` | Email of the admin created on first start |
| `ALLOW_REGISTER` | `false` | Lets people create `member` accounts to follow events |
| `TRUST_PROXY` | `false` | Read the client IP from `X-Forwarded-For` behind a reverse proxy |
| `COOKIE_SECURE` | `true` | Drop the `Secure` cookie flag (only for plain HTTP outside localhost) |
| `METRICS_TOKEN` | empty | Enables `/metrics`, protected by this bearer token (16+ characters) |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | empty | Enable single sign-on; see also `OIDC_REDIRECT_URL`, `OIDC_DEFAULT_ROLE`, `OIDC_AUTO_CREATE`, `OIDC_LABEL` |
| `SMTP_URL`, `SMTP_FROM` | empty | SMTP server and sender for status page subscribers, e.g. `smtps://user:pass@smtp.example.com:465` |
| `RUST_LOG` | `info` | Log filter |

Full reference: [Installation](https://github.com/MySecureHomelab/nines/wiki/Installation) and [Configuration](https://github.com/MySecureHomelab/nines/wiki/Configuration).

## API

Sign in, or create a personal token from **Account → API tokens**. Then send it as a bearer token:

```bash
TOKEN=nines_...

# Monitor a JSON health endpoint, retry once before counting a failure
curl -s -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  http://localhost:8080/api/apps -d '{
    "name": "API health",
    "check_type": "http",
    "url": "https://api.example.com/health",
    "config": { "json_path": "$.status", "json_expected": "ok" },
    "retries": 1,
    "degraded_ms": 800
  }'

# Declare an incident on the status page
curl -s -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  http://localhost:8080/api/incidents -d '{
    "title": "Degraded search performance",
    "severity": "medium",
    "status": "investigating",
    "message": "We are looking into slow search results.",
    "public": true,
    "app_ids": [3]
  }'

# Heartbeat from a cron job
0 3 * * * /usr/local/bin/backup.sh && curl -fsS https://status.example.com/push/<token>
```

[`openapi.yaml`](openapi.yaml) describes every route, its schemas and the role it requires. Overview and more examples: [API](https://github.com/MySecureHomelab/nines/wiki/API).

## CLI

`nines` drives an instance from the terminal with an API token (an admin's, for every command):

```bash
cargo install --path crates/nines-cli
nines login https://status.example.com        # prompts for the token
nines status                                   # exit code 1 when something is down
nines apps create --name Database --type tcp --target db.internal:5432 --retries 1
nines incidents declare --title "Search is slow" --message "Investigating." --app 3
nines api GET "reports/sla?month=2026-11"      # any endpoint
```

It is also in the Docker image: `docker compose exec -e NINES_URL=http://127.0.0.1:8080 -e NINES_TOKEN=nines_... server nines status`. See [CLI](https://github.com/MySecureHomelab/nines/wiki/CLI).

## Documentation

The [wiki](https://github.com/MySecureHomelab/nines/wiki) covers every feature in detail:

| Getting started | Monitoring and alerting | Communication | Access and operations |
| --- | --- | --- | --- |
| [Installation](https://github.com/MySecureHomelab/nines/wiki/Installation) · [Helm chart](https://github.com/MySecureHomelab/nines/wiki/Helm-Chart) | [Monitors](https://github.com/MySecureHomelab/nines/wiki/Monitors) · [Probes](https://github.com/MySecureHomelab/nines/wiki/Probes) | [Incidents](https://github.com/MySecureHomelab/nines/wiki/Incidents) · [Integrations](https://github.com/MySecureHomelab/nines/wiki/Integrations) | [Users and roles](https://github.com/MySecureHomelab/nines/wiki/Users-and-Roles) |
| [Configuration](https://github.com/MySecureHomelab/nines/wiki/Configuration) | [Auto-discovery](https://github.com/MySecureHomelab/nines/wiki/Auto-Discovery) · [Status and uptime](https://github.com/MySecureHomelab/nines/wiki/Status-and-Uptime) | [Maintenance](https://github.com/MySecureHomelab/nines/wiki/Maintenance) | [Authentication](https://github.com/MySecureHomelab/nines/wiki/Authentication) |
| [Troubleshooting](https://github.com/MySecureHomelab/nines/wiki/Troubleshooting) | [Alerting](https://github.com/MySecureHomelab/nines/wiki/Alerting) | [Status pages](https://github.com/MySecureHomelab/nines/wiki/Status-Pages) · [Subscribers](https://github.com/MySecureHomelab/nines/wiki/Subscribers) | [Audit log](https://github.com/MySecureHomelab/nines/wiki/Audit-Log) |
| [Security](https://github.com/MySecureHomelab/nines/wiki/Security) | [Notification channels](https://github.com/MySecureHomelab/nines/wiki/Notification-Channels) | | [SLA reports](https://github.com/MySecureHomelab/nines/wiki/SLA-Reports) |
| [Multi-instance](https://github.com/MySecureHomelab/nines/wiki/Multi-Instance) | [On-call](https://github.com/MySecureHomelab/nines/wiki/On-Call) | | [Backup and restore](https://github.com/MySecureHomelab/nines/wiki/Backup-and-Restore) |
| [API](https://github.com/MySecureHomelab/nines/wiki/API) · [CLI](https://github.com/MySecureHomelab/nines/wiki/CLI) | | | [Metrics](https://github.com/MySecureHomelab/nines/wiki/Metrics) |

A GitHub Action rebuilds the wiki from the [`wiki/`](wiki) folder of this repository on every push to `main`. Edit the files here, not in the wiki UI.

## Development

```bash
docker compose up -d mariadb
cp .env.example .env && set -a && . ./.env && set +a
cargo run -p nines-server            # http://localhost:8080
cargo test -p nines-server
cargo clippy -p nines-server
```

| Path | Content |
| --- | --- |
| `crates/nines-cli` | `nines` command-line client |
| `crates/nines-server/src` | Server: actix-web handlers, scheduler, monitors, notification workers |
| `crates/nines-server/migrations` | SQL migrations (`NNNN_name.sql`), embedded at build time and applied at start-up |
| `crates/nines-server/templates` | Server-rendered pages (askama) |
| `crates/nines-server/assets` | CSS and dependency-free JavaScript |
| `deploy/` | Docker Compose, Kubernetes manifests (agent with RBAC, `NinesMonitor` CRD and examples), Helm chart |
| `wiki/` | Documentation, mirrored to the GitHub wiki |
| `openapi.yaml` | API specification |

Stack: Rust 2024, actix-web 4, sqlx with MariaDB, askama, reqwest with rustls, hickory-resolver, surge-ping.

Lost the admin password? Run `DELETE FROM users WHERE role = 'admin'` and restart. A new admin is created and its password is printed in the logs.

## License

[MIT](LICENSE)
