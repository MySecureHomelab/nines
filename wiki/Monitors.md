# Monitors

A monitor is called an **app** in nines. Each app has one check type, a target,
type-specific options in a `config` object, and common scheduling and alerting
fields.

| Type | `check_type` | Target (`url` field) | Checks |
| --- | --- | --- | --- |
| [HTTP(S)](#http) | `http` | URL | Status code, headers, body keyword, regex or JSON value, certificate expiry. |
| [TLS certificate](#tls) | `tls` | `host:port` (port defaults to 443) | Handshake, certificate validity and days until expiry. |
| [TCP port](#tcp) | `tcp` | `host:port` (port required) | The port accepts a connection. |
| [Ping](#ping) | `ping` | Host name or IP | ICMP echo replies, packet loss, round-trip time. |
| [DNS record](#dns) | `dns` | Domain name | The record resolves, optionally to expected values, optionally without changing. |
| [Heartbeat](#heartbeat) | `heartbeat` | none | Your job calls a URL; nines alerts when the calls stop. |

## Common fields

| Field | Default | Range | Meaning |
| --- | --- | --- | --- |
| `name` | required | 1 to 128 characters | Internal name, also used in notifications. |
| `public_name` | empty | up to 128 | Name shown on status pages instead of `name`. |
| `description` | empty | up to 255 | Shown under the name on status pages. |
| `public` | `true` | | Shown on status pages and badges. |
| `enabled` | `true` | | `false` pauses the app: no checks, no alerts. |
| `group_id` | none | | See [Configuration](Configuration#groups). |
| `check_type` | `http` | see table above | |
| `url` | empty | | The target. Normalised on save (see each type). |
| `interval_seconds` | `60` | 10 to 86400 | Time between two checks. |
| `timeout_seconds` | `10` | 1 to 60, and below `interval_seconds` | Timeout of one attempt. |
| `retries` | `0` | 0 to 5 | Extra attempts, 1 second apart, when an attempt is `down`. The check is `down` only if every attempt is. Ignored by heartbeat. |
| `degraded_ms` | `0` | 0 to 60000 | Latency above this marks the check `degraded`. `0` disables it. |
| `expected_status` | `200` | 100 to 599 | HTTP only: the accepted code when `config.accepted` is empty. |
| `alert_after` | `2` | 1 to 20 | Consecutive failures before the app is `down` and an alert opens; earlier ones show as `degraded`. See [failure tolerance](Status-and-Uptime#failure-tolerance). |
| `auto_incident` | `off` | `off`, `low`, `medium`, `high`, `critical` | Declare an incident of this severity when an alert opens. See [Incidents](Incidents#automatic-incidents). |
| `local_check` | `true` | | The nines server checks the app. See [Probes](Probes#choosing-the-locations-of-an-app). |
| `probe_ids` | `[]` | ids of [probes](Probes) | Probes that also (or instead) check the app. Returned by `GET /api/apps/{id}` only. |
| `quorum` | `0` | 0 to 10 | With several locations: how many must see the app down for it to be down. `0` is the majority. |

### Scheduling

A scheduler wakes up every 2 seconds and runs every enabled app whose next
check is due. The next check is booked *before* the check runs, so a slow check
is never started twice. Saving an app (create or edit) schedules a check right
away. Apps checked from [probes](Probes) are also scheduled by each probe; the
results of all locations are combined by quorum.

### Test and Check now

| Button | Where | What it does |
| --- | --- | --- |
| **Test** | App form (new or edit), HTTP, TLS, TCP, ping and DNS | Runs one attempt from the server with the values in the form, saved or not, and shows the result under the form: status, HTTP status, response time, certificate expiry or DNS answer, and the error. Nothing is recorded and no alert is opened. Masked secrets (`********`) reuse the stored ones. `retries` and probes are not used. Invalid values show the validation error instead. |
| **Check now** | App page (not for heartbeats or paused apps) | Runs the check from the server, with its retries, and records it like a scheduled check: history, status, uptime and alerting. The next scheduled check is not moved. For an app checked by [probes](Probes) only, the result is shown but not recorded. A paused app is refused (`400`). |

Both need the editor role. In the API, `POST /api/apps/{id}/check` is
**Check now** and returns the result of the run:

```bash
curl -s -X POST "$NINES/api/apps/3/check" -H "Authorization: Bearer $NINES_TOKEN"
```

```json
{
  "status": "down",
  "http_status": 503,
  "latency_ms": 212,
  "metric": null,
  "error": "unexpected status 503 (accepted: 2xx)",
  "error_detail": "unexpected status 503 (accepted: 2xx)",
  "cert_expires_at": null,
  "dns_answer": null
}
```

`error` is the readable cause (`Connection refused`, `DNS lookup failed`...)
and `error_detail` the full message. These are the values of this run; the
recorded check can differ, for example `degraded` with
`unconfirmed failure 1/2` (see
[failure tolerance](Status-and-Uptime#failure-tolerance)) or the combined
result of several [locations](Probes#quorum). For a heartbeat whose last push is
on time, nothing is recorded and the answer is
`{"status": "up", "error": null, "note": "heartbeat on time: nothing to check"}`;
a late heartbeat records its `down` check.

### Results

Each run writes one check with a status:

| Status | Meaning |
| --- | --- |
| `up` | Every condition passed. |
| `degraded` | The target answered, but something deserves attention: slow response, certificate close to expiry, packet loss, DNS answer changed. Counts as available: no alert, no downtime. |
| `down` | A condition failed `alert_after` times in a row. Counts against uptime. A failure not confirmed yet is stored as `degraded` (`unconfirmed failure N/M`). |

A check also stores the HTTP status (HTTP only), the latency in ms, a free
`metric` (days until certificate expiry for HTTP and TLS, packet loss percent for
ping) and an `error` message (the reason for `down` or `degraded`, 512 characters
max). The latest state is the app `status`: `unknown` (never checked), `up`,
`degraded` or `down`.

`degraded_ms` applies to every type except heartbeat: after the type-specific
checks, an `up` result whose latency exceeds the threshold becomes `degraded`
with the message `slow: 1240 ms (threshold 800 ms)`.

---

## HTTP

Sends one request and evaluates the response in this order: status code, body
conditions (keyword, then regex, then JSON path), certificate expiry. The first
failing condition sets the error.

| `config` field | Default | Limits | Meaning |
| --- | --- | --- | --- |
| `method` | `GET` | `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS` | Request method. |
| `headers` | empty | 8 KB | One header per line, `Name: value`. Names and values are validated. |
| `body` | empty | 64 KB | Request body, sent as is. Set a `Content-Type` header yourself. |
| `auth` | `none` | `none`, `basic`, `bearer` | Authentication. |
| `auth_user` | | required for `basic` | User name. |
| `auth_secret` | | required for `basic` and `bearer` | Password or token. Encrypted, returned as `********`. |
| `accepted` | empty | codes 100 to 599 | Accepted status codes: `200-299, 301`, `2xx`, `2xx,4xx`... Empty means `expected_status` only. |
| `follow_redirects` | `true` | | Follow up to 10 redirects. With `false`, a 301/302 is evaluated as is. |
| `ignore_tls` | `false` | | Accept invalid or self-signed certificates. Also disables the expiry check. |
| `keyword` | empty | 500 characters | Text that must appear in the body (case-sensitive). |
| `keyword_absent` | `false` | | Fail when `keyword` *is* found. |
| `regex` | empty | valid regex | The body must match (Rust `regex` syntax). |
| `json_path` | empty | `$`-rooted path | Value to read from a JSON body: `$.status`, `$.items[0].state`, `$["key with dots"]`. |
| `json_expected` | empty | | Expected value at `json_path`, compared as text (`true`, `3`, `ok`). Empty: the path only has to exist. |
| `cert_warn_days` | `14` | 1 to 365 | `degraded` when the certificate expires in fewer days; `down` once expired. |

Details:

- The target must be an `http://` or `https://` URL of at most 2048 characters.
- Body conditions read at most the first 1 MB of the body. Without a body
  condition, the body is not read and latency is the time to the response headers;
  with one, latency includes reading the body.
- Connection errors are reported with their full cause chain, for example
  `error sending request: client error (Connect): tcp connect error: Connection refused`.
- Requests use the user agent `nines/<version>`.

Example: an API health endpoint that must return `{"status":"ok"}` within 800 ms,
with one retry:

```json
{
  "name": "API",
  "check_type": "http",
  "url": "https://api.example.com/health",
  "retries": 1,
  "degraded_ms": 800,
  "config": { "accepted": "2xx", "json_path": "$.status", "json_expected": "ok" }
}
```

Example: a POST with a bearer token and a forbidden keyword:

```json
{
  "name": "Search",
  "url": "https://search.example.com/query",
  "config": {
    "method": "POST",
    "headers": "Content-Type: application/json",
    "body": "{\"q\":\"ping\"}",
    "auth": "bearer",
    "auth_secret": "s3cr3t-token",
    "keyword": "\"error\"",
    "keyword_absent": true
  }
}
```

## TLS

Opens a TCP connection, performs a TLS handshake (with SNI) against the Mozilla
root store bundled in the binary, and reads the leaf certificate.

| `config` field | Default | Limits | Meaning |
| --- | --- | --- | --- |
| `cert_warn_days` | `14` | 1 to 365 | `degraded` below this many days, `down` once expired. |

- Target: `host:port`, `host` (port 443), or `[ipv6]:port`. It is stored
  normalised as `host:port`.
- A handshake failure (untrusted chain, name mismatch, protocol error) is `down`.
- `metric` is the number of days left, to one decimal; the expiry date is shown
  on the app page.
- Latency is connection plus handshake time.

```json
{ "name": "Mail TLS", "check_type": "tls", "url": "mail.example.com:993", "config": { "cert_warn_days": 21 } }
```

## TCP

Opens a TCP connection and closes it. `up` if the connection is accepted within
the timeout.

- Target: `host:port` or `[ipv6]:port`. The port is required.
- No `config` fields.

```json
{ "name": "Postgres", "check_type": "tcp", "url": "db.internal:5432", "interval_seconds": 30 }
```

## Ping

Sends ICMP echo requests (32-byte payload) one after the other.

| `config` field | Default | Limits | Meaning |
| --- | --- | --- | --- |
| `count` | `3` | 1 to 10 | Echo requests per check. |

- Target: a host name or an IPv4/IPv6 address. Names are resolved first; the
  first address is used.
- Each request waits at most `timeout_seconds`, capped at 5 seconds.
- No reply at all: `down` (`no reply from 10.0.0.1`, metric 100).
- Some replies lost: `degraded` (`33% packet loss`), metric is the loss percent.
- Latency is the average round-trip time of the replies.

ICMP needs an unprivileged ICMP socket (`net.ipv4.ping_group_range`) or a raw
socket (root or `CAP_NET_RAW`). nines tries the first and falls back to the
second; when both fail, checks are `down` with
`cannot open an ICMP socket (needs CAP_NET_RAW)`. See
[Installation](Installation#ping-monitors-in-containers).

```json
{ "name": "Core router", "check_type": "ping", "url": "10.0.0.1", "config": { "count": 5 } }
```

## DNS

Resolves one record type and compares the answer.

| `config` field | Default | Limits | Meaning |
| --- | --- | --- | --- |
| `record_type` | `A` | `A`, `AAAA`, `CNAME`, `MX`, `TXT`, `NS`, `SOA`, `CAA`, `SRV`, `PTR` | Record to query. |
| `resolver` | system | an IP address | Resolver to query (UDP and TCP, port 53). Empty uses the system resolver configuration. |
| `expected` | empty | | Comma-separated values that must all appear in the answer. |
| `alert_on_change` | `false` | | `degraded` when the answer differs from the previous check. |

- Target: a domain name; a trailing dot is removed. An IP address is accepted
  only with `record_type: PTR`.
- Only records of the requested type count (a CNAME chain followed for an `A`
  query does not count as an answer). No record: `down` (`no A record`).
- The answer is the sorted, de-duplicated list of values, joined with `, ` (for
  example `10 mx1.example.com, 20 mx2.example.com` for MX). It is kept as the
  app's last answer.
- `expected` comparison ignores case, a trailing dot and surrounding double
  quotes. A missing value is `down`: `expected 203.0.113.10 but got 203.0.113.11`.
- `alert_on_change` marks only the check where the change is seen as
  `degraded` (`answer changed: was ...`); the next check compares against the new
  answer. Editing the app forgets the last answer.

```json
{
  "name": "Website A record",
  "check_type": "dns",
  "url": "www.example.com",
  "config": { "resolver": "1.1.1.1", "expected": "203.0.113.10", "alert_on_change": true }
}
```

## Heartbeat

A heartbeat monitor never contacts anything. Your job (cron, backup script,
queue worker) calls a push URL; nines marks the monitor `down` when no push
arrives in time.

| `config` field | Default | Limits | Meaning |
| --- | --- | --- | --- |
| `grace_seconds` | `60` | 0 to 86400 | Extra delay tolerated after `interval_seconds`. |
| `push_token` | generated | read-only | 48 hex characters, created by the server at creation and kept across edits. Shown to editors and admins, masked for viewers. |

Set `interval_seconds` to the expected period of the job. At each scheduled
check, if the last push is older than `interval_seconds + grace_seconds`, nines
records a `down` check (`no heartbeat for 2h 5m`). A new monitor gets the same
delay after its creation before it is considered late (`no heartbeat received
yet`). When pushes are on time, the scheduled check records nothing: each push
writes its own check.

`timeout_seconds`, `retries` and `degraded_ms` do not apply to heartbeats.

### Push URL

```
GET  /push/{push_token}
POST /push/{push_token}
```

| Query parameter | Default | Meaning |
| --- | --- | --- |
| `status` | `up` | `up` or `down`. `down` records a failed check immediately. |
| `msg` | empty | Message stored with the check; with `status=down`, it is the failure cause shown in alerts. |
| `ping` | empty | Duration of the job in ms, stored as the check latency. |

Responses: `200 {"ok":true}`; `404` for an unknown token or a paused app;
`429` when the previous push was less than one second ago (the push is not
recorded); `400` for a `status` other than `up` or `down`.

The token is the only credential: treat the URL as a secret. Push URLs are not
written to the [audit log](Audit-Log).

Examples:

```bash
# crontab: nightly backup, interval_seconds=86400, grace_seconds=1800
0 3 * * * /usr/local/bin/backup.sh && curl -fsS -m 10 https://status.example.com/push/9f2c...e41

# report failures with the cause and the duration
start=$(date +%s%3N)
if ./job.sh; then s=up; m=ok; else s=down; m="exit $?"; fi
curl -fsS -m 10 --get "https://status.example.com/push/9f2c...e41" \
  --data-urlencode "status=$s" --data-urlencode "msg=$m" \
  --data "ping=$(( $(date +%s%3N) - start ))"
```

A `down` push counts like any failed check: the alert opens after `alert_after`
consecutive failures. The next `up` push resolves it.

---

## Editing and secrets

- `PATCH /api/apps/{id}` changes only the fields you send. A `config` object, when
  sent, replaces the stored config entirely; send `"auth_secret": "********"` (or
  `""`) to keep the stored secret.
- Changing `check_type` re-validates the target and config for the new type;
  fields of other types are dropped.
- Every save clears the stored certificate expiry and last DNS answer and
  schedules an immediate check.

See [API](API) and the OpenAPI file for the full schemas.
