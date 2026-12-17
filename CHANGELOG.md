# Changelog

All notable changes to nines are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/). The version comes from
`Cargo.toml` (`workspace.package.version`); the release workflow tags and
publishes it.

## [Unreleased]

## [1.2.0] - 2026-12-17

Status pages can be private, check history takes far less space, and public
pages and `/metrics` get faster on large instances.

### Added
- Status pages: `is_private` option. A private page is visible only to a
  signed-in admin; every other visitor gets `404` on all of its addresses
  (page, incidents, Atom feed, JSON, embed, subscription form, logo, theme),
  like an unknown slug. Served at `/` (default page or custom domain), it shows
  an empty animated page with a `404` status and `noindex`. Existing
  subscribers keep their confirm and unsubscribe links. Migration `0015`.

### Changed
- Retention: raw checks are kept 24 hours; after that only status changes are
  kept, up to `retention_days`. `check_daily` is updated as each check is
  written instead of being recomputed by the hourly housekeeping. The admin's
  latest checks and `GET /api/apps/{id}/checks` show every check of the last
  24 hours, then status changes only. Migration `0014` marks the status changes
  of existing history and rebuilds the last 7 days of rollups: it can take a
  while on a large `checks` table, and the next housekeeping run deletes the
  older raw checks that are not status changes.

### Performance
- Public status pages are cached for 10 seconds, read the current day from the
  daily rollups and load incidents in batches.
- `/metrics` computes the 24-hour uptime in a single pass; the "Recent
  failures" list uses a new index on `checks (status, checked_at)` (migration
  `0016`).
- The instance name is read only when an alert is sent, not on every check.

### Security
- Dependency updates: lettre 0.11.26, serde_json 1.0.157, rustls, aes-gcm
  0.11. HTTP/2 support is dropped from the built-in server (actix-web without
  default features); serve HTTP/2 from the reverse proxy.

## [1.1.0] - 2026-11-28

The status page gains subscribers, monitors can run from several regions, alerting
tools can declare incidents, and Kubernetes gets an operator and a Helm chart.

### Added
- Status pages: click and drag across the uptime bars to see the uptime,
  downtime and degraded time of a period. "Powered by nines" links to the
  repository.
- Status page subscribers: with the new `subscriptions` page option, visitors
  subscribe by email (double opt-in, needs `SMTP_URL` and `SMTP_FROM`), Slack
  or HTTPS webhook, for all services or a selection. They receive public
  incidents (declaration, updates, resolution, automatic incidents included)
  and public maintenance (when scheduled ahead and when it starts), in the
  page's language. Signed confirmation and unsubscribe links, one-click
  unsubscribe (RFC 8058), destinations encrypted and masked in the admin,
  retries, 10 subscriptions per IP per hour. Admin page per status page and
  `GET /api/subscribers`, `DELETE /api/subscribers/{id}` (admin). Migration
  `0011`.
- Monitors: **Test** in the app form runs the check with the unsaved values
  (stored secrets reused when masked) without recording anything; **Check
  now** on the app page and `POST /api/apps/{id}/check` (editor) run and
  record a check immediately.
- Integrations (inbound webhooks): `POST /hooks/{token}` accepts Prometheus
  Alertmanager, Grafana and generic JSON alerts, declares one incident per
  alert fingerprint (default severity, severity label mapping, affected apps,
  public flag), ignores repeats and resolves the incident when the alert
  resolves. Incidents notify channels and subscribers. Admin › Integrations and
  `GET/POST /api/inbound-hooks`, `DELETE /api/inbound-hooks/{id}` (editor).
  Migration `0012`.
- Multi-region probes: `nines-server probe` (`NINES_URL`, `NINES_PROBE_TOKEN`)
  runs checks from other networks and reports them. Apps get locations
  (`local_check`, `probe_ids`, `quorum`; 0 = majority): down only when the
  quorum of fresh location results agrees, degraded otherwise, with a
  Locations table on the app page. Admin › Probes and `GET/POST /api/probes`,
  `DELETE /api/probes/{id}` (admin); probe API `GET /api/probe/jobs`,
  `POST /api/probe/results`. Helm values `probes`. Migration `0013`.
- Kubernetes: `NinesMonitor` custom resource (`nines.io/v1alpha1`,
  `deploy/kubernetes/crds/ninesmonitor.yaml`), read by `nines agent
  kubernetes`, which writes `appId`, `state` (`synced` or `error`), `message`,
  `observedGeneration` and `lastSyncedAt` in its status when they change.
  `POST /api/sync` returns `ids` (external id to app id).
- Helm chart in `deploy/helm/nines`: server, bundled MariaDB or external
  database, Kubernetes agent, probes and the `NinesMonitor` CRD.

### Changed
- Status pages: each daily bar is proportional, with only the share of down
  (red) and degraded (orange) checks colored instead of the whole bar. Daily
  rollups now store the degraded count (migration `0010`).
- Failure tolerance: a failed check only marks the app down once it is the
  `alert_after`-th failure in a row. Earlier failures are recorded as
  `degraded` ("unconfirmed failure N/M"), so a single blip no longer shows
  "Down" on status pages nor lowers the uptime.
- Interface polish across the admin and status pages:
  - response time chart with crisp HTML axes and a tighter scale; the check
    strip fills the width and shows degraded checks;
  - selects and collapsible sections get chevrons, form rows align, short
    numeric fields are grouped, labels are consistent;
  - one type scale, three radii and two control heights as CSS tokens; colors
    use `light-dark()`, so a theme can be forced;
  - numeric columns aligned right, relative dates in one compact format with the
    exact date on hover;
  - one empty state component; consecutive identical checks and failures are
    grouped with a count; readable failure causes (full message on hover);
  - audit log shows readable actions and results; app pages show the SLA target
    and a single metadata strip; group filters show counts;
  - status pages: "Degraded performance" banner (also in the embed and JSON as
    `degraded_performance`), legible navigation over the background, footer at
    the bottom, compact gauge and 30-day bars on phones, page scroll kept over
    the bars;
  - embed: `?theme=light|dark`, and it now shows maintenance;
  - one keyboard focus ring everywhere.

## [1.0.0] - 2026-11-28

First stable release. The API (`openapi.yaml`), the label and annotation
schema of auto-discovery, and the CLI commands are now considered stable.

### Added
- `nines` command-line client (`crates/nines-cli`), authenticated with an API
  token: login, status (exit code 1 when an app is down), apps, incidents,
  alerts, backup and raw API calls, with `--json` output. Shipped in the Docker
  image.
- Auto-discovery: `nines agent docker` reads `nines.*` container labels and
  `nines agent kubernetes` reads `nines.io/*` annotations of Ingresses,
  HTTPRoutes and Services, and sync them through the new `POST /api/sync`.
  Sync only creates and updates monitors, never deletes them; declared apps
  show their source and last declaration in the admin. Deployment examples in
  `deploy/`.

## [0.1.0] - 2026-11-28

First release.

### Monitoring
- Check types: HTTP(S) (method, headers, body, Basic/Bearer auth, accepted
  status codes, redirects, TLS verification, keyword, regex, JSON path,
  certificate expiry), TLS certificate, TCP port, ping (ICMP), DNS record
  (record type, resolver, expected values, change detection) and heartbeat
  (push URL).
- States up, degraded and down; quick retries; latency threshold.
- Groups, drag and drop ordering, retention of raw checks and daily rollups.

### Alerting
- Alerts after N consecutive failures, one notification on failure and one on
  recovery, acknowledgement, escalation and reminders.
- 20 notification channels with routing, event filters, minimum severity,
  quiet hours, message templates, a durable delivery queue and delivery log.
- On-call rotations and maintenance windows.

### Incidents and status pages
- Manual and automatic incidents with four severities and a public timeline.
- Multiple status pages with slug or custom domain, English or French,
  branding, service selection, Atom feed, public JSON, iframe embed and SVG
  badges.

### Platform
- Roles (admin, editor, viewer, member), TOTP 2FA, OpenID Connect SSO,
  personal API tokens with scopes, audit log.
- SLA reports (page, JSON, CSV), configuration backup and restore, Prometheus
  metrics, multi-instance scheduling on one database.
- JSON API described by `openapi.yaml`, documentation in the GitHub wiki.

[Unreleased]: https://github.com/MySecureHomelab/nines/compare/v1.2.0...HEAD
[1.2.0]: https://github.com/MySecureHomelab/nines/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/MySecureHomelab/nines/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/MySecureHomelab/nines/compare/v0.1.0...v1.0.0
[0.1.0]: https://github.com/MySecureHomelab/nines/releases/tag/v0.1.0
