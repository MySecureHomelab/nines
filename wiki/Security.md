# Security

This page lists the protections built into nines and the settings that depend
on your deployment.

## Deployment checklist

| Item | Why |
| --- | --- |
| Generate `SECRET_KEY` with `openssl rand -hex 32` and store it with your backups. | It encrypts every stored secret; it cannot be rotated. |
| Serve nines over HTTPS and keep `COOKIE_SECURE=true`. | Session cookies are only sent over TLS. |
| Set `TRUST_PROXY=true` only behind a reverse proxy that sets `X-Forwarded-For`. | Otherwise clients could spoof their IP in the rate limiter and the audit log. |
| Set `PUBLIC_URL`. | Links in notifications, the OIDC redirect and feed URLs then never depend on the request `Host`. |
| Change the default MariaDB passwords and do not publish port 3306. | `compose.yml` is a development set-up. |
| Change the first admin's password, enable 2FA for admins. | |
| Keep `ALLOW_REGISTER=false` unless you need public members. | |
| Use a long, random `METRICS_TOKEN`, or leave it empty. | |

## Secrets

- **Encryption at rest:** channel configs, monitor configs (HTTP auth secrets,
  heartbeat tokens), TOTP secrets, subscriber destinations (email addresses,
  Slack and webhook URLs) and integration URL tokens are encrypted with
  AES-256-GCM, with a random
  96-bit nonce per value and a key derived from `SECRET_KEY` (SHA-256). The
  server refuses to start without a key of at least 32 characters.
- **Never echoed:** the API and the admin return `********` for secrets. Heartbeat
  push tokens and integration URLs are visible to editors and admins only.
  Subscriber destinations are only shown masked (`a••••@example.com`,
  `hooks.slack.com/…`), to admins.
- **Hashed credentials:** passwords use Argon2; session tokens, API tokens, 2FA
  challenges, OIDC states, heartbeat push tokens, probe tokens and integration
  tokens are stored as SHA-256 hashes (integration tokens also encrypted, to be
  shown again). API tokens, probe tokens and new users' passwords are shown
  once.
- Backup exports keep channel and monitor configs encrypted.

## Authentication

- Session cookie `nines_session`: `HttpOnly`, `SameSite=Strict`, `Secure`, 30 days.
- Sign-in: 10 failures per IP per 15 minutes, then `429`. Unknown emails take the
  same time as wrong passwords.
- 2FA: TOTP, 5-minute pending sign-in, 5 attempts.
- OIDC: authorization code with PKCE (S256), single-use state valid 10 minutes.
  Accounts are matched by `sub`, then by email; an existing account is linked by
  email when the provider does not report `email_verified: false`. Only connect
  providers that verify email addresses, or set `OIDC_AUTO_CREATE=false` and
  create accounts yourself (linking by email still applies).
- API tokens: `read` scope limited to `GET`/`HEAD`; tokens act with their owner's
  current role.
- Role changes sign the user out everywhere.

See [Authentication](Authentication).

## Browser protections

Every response carries:

```
Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:;
                         connect-src 'self'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'
X-Content-Type-Options: nosniff
Referrer-Policy: same-origin
X-Frame-Options: DENY
```

No inline script or style is used; the status page accent colour is served as a
stylesheet. Only `/embed` relaxes framing (`frame-ancestors *`) so it can be
placed in an iframe.

Cross-site request forgery: the session cookie is `SameSite=Strict`, and the
sign-in and admin forms reject requests whose `Origin` header does not match the
host.

Uploads: status page logos are accepted only when their content is PNG, JPEG or
WebP (SVG is refused because it can carry script), 512 KB max.

CSV exports neutralise cells starting with `=`, `+`, `-` or `@`.

## Outbound requests

Monitors and channels make requests from the server's network position:

- Editors can point HTTP, TCP, TLS, ping and DNS monitors at any host the server
  can reach, including internal addresses, and see the resulting status codes and
  error messages. Give the editor role only to people you would let probe that
  network, or run nines where it cannot reach sensitive internal services.
- Channel URLs (webhooks, ntfy, Gotify, Apprise, Signal, Matrix) are set by admins.
- `ignore_tls` on an HTTP monitor accepts any certificate for that monitor only.
- **Subscriber webhooks** are set by anonymous visitors, so they are guarded
  against server-side request forgery: `https://` only, no user info in the
  URL, no redirects followed, and the host must resolve only to public
  addresses (private, loopback, link-local, unspecified, CGNAT `100.64.0.0/10`, IPv6 unique-local
  and IPv4 documentation ranges are refused, IPv4-mapped IPv6 included). The check
  runs at subscription and again before every send. Slack subscriptions accept
  `https://hooks.slack.com/` only.
- **Probes** receive the configs of the apps assigned to them, HTTP auth
  secrets included, in clear: run them on trusted hosts and point `NINES_URL`
  at HTTPS. See [Probes](Probes#security).

## Webhook authenticity

Set a signing secret on webhook channels and verify
`X-Nines-Signature: sha256=<HMAC-SHA256(secret, body)>` on receipt; see
[Notification channels](Notification-Channels#webhook-payload).

## Signed links

Subscription confirmation and unsubscribe links
(`/subscribe/confirm/<id>/<sig>`, `/unsubscribe/<id>/<sig>`) carry an
HMAC-SHA256 signature (128 bits, hex) of the action and the subscriber id. Its
key is derived from `SECRET_KEY` and differs from the encryption key; signatures
are compared in constant time. Nothing is stored, ids cannot be enumerated, and
changing `SECRET_KEY` invalidates every link.

## Public surface

Without authentication, anyone can read: status pages, incident history of
public incidents, the Atom feed, the embed, `/api/public/status`, badges of
public apps, `/health`. Non-public apps, private incidents and maintenance
windows never appear there, and public incident timelines hide their authors.
`/push/{token}` accepts writes from anyone holding a token, and so does
`/hooks/{token}`: an [integration](Integrations) URL is a credential that can
open and resolve incidents, possibly public ones. Treat it like a password and
delete the integration if it leaks. The subscription form is public too: it
checks the `Origin` header, is limited to 10 submissions per IP per hour, sends
email only after double opt-in, and only sends to Slack or webhook destinations
that accept a welcome message. Probe endpoints (`/api/probe/*`) accept only
probe tokens (`nprobe_...`), which give access to nothing else.

## Audit

Every write request, including failed sign-ins, is recorded with actor, action,
status and IP for 365 days. See [Audit log](Audit-Log).
