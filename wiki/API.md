# API

Everything the admin can do with apps, alerts, channels, incidents, maintenance,
on-call, users, tokens, reports, backup, settings, integrations, probes and
status page subscribers is available as a JSON API under `/api`. Status page
management, 2FA enrolment and logo upload are only in the web admin.

The full reference is the OpenAPI 3.1 file at the root of the repository:
**[openapi.yaml](https://github.com/MySecureHomelab/nines/blob/main/openapi.yaml)**.
Load it in Swagger UI, Redoc, Postman or an OpenAPI client generator.

## Conventions

- Requests and responses are JSON (`Content-Type: application/json`), except the
  CSV report and `/metrics`.
- Timestamps are RFC 3339 in UTC (`2026-11-28T14:03:12.481Z`). Dates are
  `YYYY-MM-DD`.
- Ids are positive integers.
- Lists accept `limit` (default 100, clamped to 1..1000) where documented.
- `POST` that creates returns `201` with the object; `DELETE` returns `204`.
- `PATCH` changes only the fields sent (apps, groups, incidents, user role). `PUT` replaces
  the whole object (channels, maintenance, on-call, settings).
- Write-only secrets come back as `********`; sending `********` or an empty value
  keeps the stored secret.
- Unknown JSON fields are ignored.

## Authentication

Send a bearer token:

```bash
export NINES=https://status.example.com
export NINES_TOKEN=nines_3f9c0d2e7a1b4c5d6e7f8091a2b3c4d5e6f70812
curl -s "$NINES/api/auth/me" -H "Authorization: Bearer $NINES_TOKEN"
# {"id":1,"email":"you@example.com","role":"admin"}
```

The token is either a personal API token (`nines_...`, see
[Authentication](Authentication#api-tokens)) or a session token from
`POST /api/auth/login`. The `nines_session` cookie is accepted as well. `read`
API tokens are refused (`403`) on any method other than `GET` and `HEAD`.

## Roles

| Minimum role | Operations |
| --- | --- |
| public | `POST /api/auth/register` (with `ALLOW_REGISTER`), `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/public/status`, `GET/POST /push/{token}`, `POST /hooks/{token}`, `GET /health` |
| probe token | `GET /api/probe/jobs`, `POST /api/probe/results` (bearer `nprobe_...`, see [Probes](Probes)) |
| any signed-in user | `GET /api/auth/me`, `PUT /api/auth/password` |
| viewer | every `GET` on groups, apps, checks, notification kinds, channels, alerts, deliveries, incidents, maintenances, on-call, SLA reports, settings; `GET/POST /api/tokens`, `DELETE /api/tokens/{id}` |
| editor | write operations on groups, apps, incidents and their updates, maintenances, on-call; `POST /api/apps/{id}/check`; `POST /api/sync`; `POST /api/alerts/{id}/ack`; `POST /api/deliveries/{id}/retry`; `GET/POST /api/inbound-hooks`, `DELETE /api/inbound-hooks/{id}` |
| admin | channels (`POST`, `PUT`, `DELETE`, test), users, `GET /api/audit`, `GET/POST /api/backup`, `PUT /api/settings`, `GET/POST /api/probes`, `DELETE /api/probes/{id}`, `GET /api/subscribers`, `DELETE /api/subscribers/{id}` |

Each operation in `openapi.yaml` carries its minimum role in `x-min-role`.

## Errors

Every error has the same shape:

```json
{ "error": "interval_seconds must be 10 to 86400" }
```

| Status | `error` | When |
| --- | --- | --- |
| `400` | specific message | Validation failure, malformed JSON or query string, reference to a missing object (`referenced resource not found`), invalid database value (`invalid value`). |
| `401` | `authentication required` | No credential, or an unknown, expired or revoked one. |
| `403` | `forbidden` | Role too low, `read` token on a write method, registration closed. |
| `404` | `not found` | Unknown id or route, or a path id that is not a number. |
| `409` | specific message or `already exists` | Unique constraint (name, email, slug), alert already acknowledged. |
| `429` | `too many attempts, retry later` | Sign-in rate limit, 2FA attempts, heartbeat push more than once per second. |
| `500` | `internal error` | Unexpected database error (details in the server log). |
| `502` | `{"ok":false,"error":"..."}` | Channel test rejected by the provider. |

## Examples

Create an HTTP monitor in a new group:

```bash
gid=$(curl -s -X POST "$NINES/api/groups" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" -d '{"name":"Core"}' | jq .id)

curl -s -X POST "$NINES/api/apps" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" \
  -d "{\"name\":\"API\",\"group_id\":$gid,\"url\":\"https://api.example.com/health\",
       \"interval_seconds\":30,\"timeout_seconds\":5,\"retries\":1,\"degraded_ms\":800,
       \"config\":{\"accepted\":\"2xx\"}}"
```

Pause a monitor and resume it:

```bash
curl -s -X PATCH "$NINES/api/apps/3" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" -d '{"enabled":false}'
curl -s -X PATCH "$NINES/api/apps/3" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" -d '{"enabled":true}'
```

Create a heartbeat monitor and read its push token:

```bash
curl -s -X POST "$NINES/api/apps" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"name":"Nightly backup","check_type":"heartbeat","interval_seconds":86400,"config":{"grace_seconds":1800}}' \
  | jq -r '.config.push_token'
```

List active alerts and acknowledge one:

```bash
curl -s "$NINES/api/alerts?state=active" -H "Authorization: Bearer $NINES_TOKEN"
curl -s -X POST "$NINES/api/alerts/42/ack" -H "Authorization: Bearer $NINES_TOKEN"
```

Run a check now and record it (see [Monitors](Monitors#test-and-check-now)):

```bash
curl -s -X POST "$NINES/api/apps/3/check" -H "Authorization: Bearer $NINES_TOKEN"
```

Check an app from the server and two [probes](Probes), down when two agree:

```bash
curl -s -X PATCH "$NINES/api/apps/3" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" -d '{"local_check":true,"probe_ids":[1,2],"quorum":2}'
```

Create an Alertmanager [integration](Integrations) and print its URL:

```bash
curl -s -X POST "$NINES/api/inbound-hooks" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" -d '{"name":"Prometheus","kind":"alertmanager"}' | jq -r .url
```

Last 20 checks of an app:

```bash
curl -s "$NINES/api/apps/3/checks?limit=20" -H "Authorization: Bearer $NINES_TOKEN"
```

Last month's SLA as CSV:

```bash
curl -s "$NINES/api/reports/sla?month=2026-10&format=csv" \
  -H "Authorization: Bearer $NINES_TOKEN" -o sla-2026-10.csv
```

More examples per feature: [Monitors](Monitors), [Notification channels](Notification-Channels#api-example),
[Incidents](Incidents#manual-incidents), [Maintenance](Maintenance#api),
[On-call](On-Call#api), [Users and roles](Users-and-Roles#managing-users),
[Backup and restore](Backup-and-Restore), [Auto-discovery](Auto-Discovery#sync-api),
[Subscribers](Subscribers#api), [Integrations](Integrations#api), [Probes](Probes#api).

## Public endpoints

| Endpoint | Description |
| --- | --- |
| `GET /api/public/status?page=<slug>` | Status summary as JSON, CORS `*`. See [Status pages](Status-Pages#json). |
| `GET/POST /push/{token}` | Heartbeat push. See [Monitors](Monitors#push-url). |
| `POST /hooks/{token}` | Alerts from Alertmanager, Grafana or generic JSON. See [Integrations](Integrations#receiving-alerts). |
| `GET/POST /subscribe`, `/s/{slug}/subscribe`, `/subscribe/confirm/{id}/{sig}`, `GET/POST /unsubscribe/{id}/{sig}` | Subscription pages (HTML). See [Subscribers](Subscribers). |
| `GET /health` | Liveness and database check. |
| `GET /metrics` | Prometheus, with `METRICS_TOKEN`. See [Metrics](Metrics). |
