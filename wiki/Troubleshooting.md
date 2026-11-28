# Troubleshooting

## Start-up

| Message | Cause and fix |
| --- | --- |
| `fatal: SECRET_KEY must be set (generate one with openssl rand -hex 32)` | Set `SECRET_KEY`. |
| `fatal: SECRET_KEY must be at least 32 characters` | Use a longer key, e.g. `openssl rand -hex 32` (64 characters). |
| `DATABASE_URL must be set` | Set `DATABASE_URL=mysql://user:pass@host:3306/nines`. |
| `cannot connect to database` | MariaDB is not reachable yet, or the credentials are wrong. With Compose, the server waits for the MariaDB health check. |
| `database migration failed` | Read the error that follows. A migration that was edited after being applied, or a database written by a newer version, stops the start. Restore a dump of the matching version. |

Raise verbosity with `RUST_LOG=debug` (or `info,nines_server=debug`).

## Lost admin password

Any other admin can reset it by deleting and recreating the account, or by
creating a new admin. If no admin can sign in, delete the admin accounts in the
database and restart; a new admin is created and its password printed in the log:

```bash
docker compose exec mariadb mariadb -unines -pnines nines \
  -e "DELETE FROM users WHERE role = 'admin';"
docker compose restart server
docker compose logs server | grep -A1 "Admin account created"
```

This deletes the sessions, tokens and on-call memberships of those accounts.

## Signing in

| Symptom | Cause and fix |
| --- | --- |
| Signed in, but immediately back on the login page | The browser dropped the `Secure` cookie on plain HTTP. Use HTTPS, or `http://localhost`, or set `COOKIE_SECURE=false` for HTTP on another host. |
| `too many attempts, retry later` | 10 failed attempts from your IP in 15 minutes. Wait. Behind a proxy without `TRUST_PROXY=true`, all users share one IP and lock each other out. |
| `totp code required` from the API | The account has 2FA; send `"totp":"123456"` with the login. |
| `the sign-in expired, start again` | The 2FA step took more than 5 minutes, or the SSO round trip more than 10. |
| 2FA codes always rejected | The server clock is off by more than 30 seconds. Sync it with NTP. |
| No "Sign in with SSO" button | `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` and `PUBLIC_URL` (or `OIDC_REDIRECT_URL`) must all be set. |
| `SSO error: discovery failed` | nines cannot fetch `<issuer>/.well-known/openid-configuration`. Check the issuer URL (no trailing path mistakes) and outbound access. |
| `SSO error: token endpoint returned 401` | Wrong client secret, or redirect URI not registered exactly as `<PUBLIC_URL>/auth/oidc/callback`. |
| `no account exists for this email, ask an admin` | `OIDC_AUTO_CREATE=false` and no user has this email. |

## Monitors

| Error | Meaning |
| --- | --- |
| `unexpected status 503 (accepted: 2xx)` | The status code is not in `accepted` (or not `expected_status`). |
| `keyword “...” not found` / `found forbidden keyword “...”` | Body condition failed. Only the first 1 MB is read. |
| `$.status is error (expected ok)` / `$.status not found in the response` | JSON path condition failed. |
| `body is not valid JSON` | `json_path` is set but the body does not parse. |
| `error sending request: ... certificate ...` | TLS verification failed. Fix the certificate, or set `ignore_tls` if this is expected. |
| `certificate expires in 9 days` (degraded) | Below `cert_warn_days`. |
| `slow: 1240 ms (threshold 800 ms)` (degraded) | Latency above `degraded_ms`. |
| `connection timed out` / `connection failed: Connection refused` | TCP or TLS target unreachable. |
| `cannot open an ICMP socket (needs CAP_NET_RAW)` | Ping needs privileges, see [Installation](Installation#ping-monitors-in-containers). |
| `no reply from 10.0.0.1` | No echo reply: host down, or ICMP filtered. |
| `no A record` / `lookup failed: ...` | DNS name does not resolve with this record type. |
| `expected 203.0.113.10 but got ...` | DNS answer misses an expected value. |
| `no heartbeat for 2h 5m` / `no heartbeat received yet` | The job did not push within `interval_seconds + grace_seconds`. |

Push endpoint answers:

| Answer | Meaning |
| --- | --- |
| `404 not found` | Unknown token, app paused, or not a heartbeat app. After a [backup import](Backup-and-Restore), heartbeat apps have a new token. |
| `429` | More than one push per second for this app. |

Validation messages such as `timeout_seconds must be 1 to 60 and below
interval_seconds` or `add a port, like host:5432` name the field to fix.

## Notifications

| Symptom | Cause and fix |
| --- | --- |
| Nothing is sent at all | Check that the channel is enabled, routed to the app (all apps, the app, or its group), and subscribed to the event. Use **Send test** first. |
| Only some events arrive | Quiet hours drop `up`, `reminder` and low/medium incidents; escalation channels only get alerts after N minutes without acknowledgement and never get incidents; `min_severity` filters incidents. |
| No notification for an outage | The alert did not open: fewer than `alert_after` consecutive failures, a `degraded` result (not an outage), or an active maintenance window. |
| No incident notification | Automatic incidents do not notify; their alert does. |
| Delivery `failed` with `HTTP 4xx: ...` | The provider rejected it: wrong URL, token or chat id. Fix the channel, then **Retry** the delivery. |
| Delivery `failed` with `channel disabled` | The channel was disabled while the delivery was queued. |
| Links missing from messages | `PUBLIC_URL` is not set. |
| Channel worked, then fails after a restart | `SECRET_KEY` changed; re-enter the channel secrets. |

## Status pages

| Symptom | Cause and fix |
| --- | --- |
| An app is missing | It is paused, not public, or not selected on that page. |
| The custom domain shows the default page | The `Host` header reaching nines differs from the configured domain: check the reverse proxy forwards `Host`. |
| `slug must use a-z, 0-9 and dashes` | Also returned for reserved slugs: `admin`, `api`, `assets`, `login`, `incidents`, `embed`, `badge`. |
| Uptime shows `—` | No check in the window yet. |
| Feed or JSON links use the wrong host | Set `PUBLIC_URL`. |
