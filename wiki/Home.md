![A nines public status page in a browser: all systems operational, 99.98% uptime over 30 days, 90-day uptime bars per service](images/banner.png)

# nines

**Self-hosted status pages and uptime monitoring, with the pro features built in.**

nines checks your services on a schedule, opens an alert when one fails, notifies
the people who need to know through 20 channel types, tracks incidents from
declaration to resolution, and publishes one or more public status pages. It is a
single Rust binary backed by MariaDB.

| At a glance | |
| --- | --- |
| Check types | 6: HTTP(S), TLS, TCP, ping, DNS, heartbeat |
| Notification channels | 20, including Apprise for 100+ more services |
| States | up, degraded, down, plus maintenance and paused |
| Access | 4 roles, TOTP 2FA, OIDC SSO, scoped API tokens |
| Runs on | One Rust binary and MariaDB; several instances can share the database |
| API | JSON, every feature, [OpenAPI 3.1](https://github.com/MySecureHomelab/nines/blob/main/openapi.yaml) |

---

## What it does

| Area | Summary |
| --- | --- |
| [Monitors](Monitors) | Six check types: HTTP(S), TLS certificate, TCP port, ping (ICMP), DNS record and heartbeat (push). Per-type options, fast retries, a latency threshold for "degraded". **Test** unsaved settings from the form, **Check now** from the app page. |
| [Auto-discovery](Auto-Discovery) | Monitors declared in Docker labels, Kubernetes annotations and `NinesMonitor` resources, synced by an agent that writes the result back in the resource status. Add and update only: a removed resource keeps its monitor and alerts. |
| [Probes](Probes) | Remote probes check apps from other regions or networks; an app is down only when a quorum of locations agrees, otherwise degraded with the locations that see the failure. |
| [Status and uptime](Status-and-Uptime) | Up, degraded, down; uptime as the share of non-failed checks; daily rollups kept forever, raw checks kept 24 h, status changes for a retention period. |
| [Alerting](Alerting) | An alert opens after N consecutive failures, notifies once on failure and once on recovery, escalates and repeats reminders until acknowledged. |
| [Integrations](Integrations) | Inbound webhooks: Prometheus Alertmanager, Grafana or any JSON sender declare incidents and resolve them when the alert clears. |
| [Notification channels](Notification-Channels) | Slack, Discord, Teams, Telegram, Mattermost, Rocket.Chat, Google Chat, Matrix, Signal, PagerDuty, Opsgenie, Grafana OnCall, incident.io, ntfy, Gotify, Pushover, Email, Twilio SMS, signed Webhook, Apprise. Routing, filters, quiet hours, templates. |
| [Incidents](Incidents) | Manual or automatic, four severities, a timeline of updates (Investigating, Identified, Monitoring, Resolved), public or private. |
| [Maintenance](Maintenance) | Planned windows: checks continue, alerts stay silent, the status page says "Maintenance". |
| [On-call](On-Call) | Rotations every N days; the current person is added to every notification. |
| [Status pages](Status-Pages) | Several pages, each with its slug or custom domain, language, branding and app selection. Atom feed, JSON, iframe embed, SVG badges. |
| [Subscribers](Subscribers) | Visitors subscribe to a page's incidents and maintenance by email (double opt-in), Slack or webhook, for all services or a selection. |
| [Users and roles](Users-and-Roles) | `admin`, `editor`, `viewer`, `member`. |
| [Authentication](Authentication) | Sessions, TOTP 2FA, OpenID Connect SSO, personal API tokens with scopes. |
| [Audit log](Audit-Log) | Every write request, with actor, result and IP. |
| [SLA reports](SLA-Reports) | Monthly uptime per app against a target, as a page, JSON or CSV. |
| [Backup and restore](Backup-and-Restore) | JSON export of the configuration, merge import. |
| [Metrics](Metrics) | Prometheus endpoint. |
| [API](API) | JSON API for everything above, described by an OpenAPI 3.1 file. |
| [CLI](CLI) | `nines` command-line client: status, apps, incidents, alerts, backups and raw API calls. |

## Quick start

```bash
git clone https://github.com/MySecureHomelab/nines.git
cd nines
export SECRET_KEY="$(openssl rand -hex 32)"   # keep it: it encrypts stored secrets
docker compose up -d --build
docker compose logs server | grep -A1 "Admin account created"
```

Open <http://localhost:8080/login>, sign in with the email and password printed in
the log, then change the password from **Account**. See [Installation](Installation)
for production settings.

## Concepts in one paragraph

An **app** is one monitored target (a URL, a host, a DNS name or a job that pushes
heartbeats). Apps can belong to a **group**. Each run of a monitor writes a **check**
(`up`, `degraded` or `down`). Consecutive `down` checks open an **alert**; notifications
for alerts and incidents are queued as **deliveries** to **channels**. An **incident**
is the human-facing story of an outage, shown on **status pages**. A **maintenance**
window mutes alerting for selected apps.

## Pages

- [Installation](Installation) - Docker Compose, environment variables, reverse proxy.
- [Helm chart](Helm-Chart) - Kubernetes install: server, MariaDB, agent, probes, `NinesMonitor` CRD.
- [Configuration](Configuration) - instance settings, groups, secrets.
- [Troubleshooting](Troubleshooting) - common errors and their fix.
- [Security](Security) - what is protected and how.
- [Multi-instance](Multi-Instance) - running several servers on one database.
