# Installation

nines is one binary (`nines-server`) and a MariaDB database. Migrations are
embedded in the binary and applied at every start, so there is no separate
migration step.

## Docker Compose

The repository ships a `compose.yml` with MariaDB 11 and the server built from the
`Dockerfile`:

```bash
git clone https://github.com/MySecureHomelab/nines.git
cd nines
cat > .env <<EOF
SECRET_KEY=$(openssl rand -hex 32)
PUBLIC_URL=https://status.example.com
ADMIN_EMAIL=you@example.com
EOF
docker compose up -d --build
```

Compose reads `.env` for the variables it forwards (see the table below). The
server listens on port 8080. The MariaDB credentials in `compose.yml`
(`nines`/`nines`, root `root`) are for development; change them, and stop
publishing port 3306, before exposing the host.

The image is `debian:bookworm-slim` with `ca-certificates` and `curl`, and has a
`HEALTHCHECK` on `GET /health` every 30 seconds.

### First sign-in

On first start, when no admin exists, nines creates one with the address in
`ADMIN_EMAIL` and a random password, printed **once** in the log:

```bash
docker compose logs server | grep -A1 "Admin account created"
```

```
 Admin account created: you@example.com
 Password: 3c1f0e9a...
```

Sign in at `/login` and change the password from **Account** (or
`PUT /api/auth/password`). If the password is lost, see
[Troubleshooting](Troubleshooting#lost-admin-password).

## Published image

Releases are published to the GitHub Container Registry as
`ghcr.io/mysecurehomelab/nines`, tagged with the version (`1.0.0`) and `latest`.
To run it without building, replace `build: .` in `compose.yml` with:

```yaml
  server:
    image: ghcr.io/mysecurehomelab/nines:1.0.0
```

Pin a version rather than `latest` in production, and read the
[changelog](https://github.com/MySecureHomelab/nines/blob/main/CHANGELOG.md)
before upgrading.

### Publishing a release (maintainers)

1. Bump `version` under `[workspace.package]` in `Cargo.toml` and move the
   `Unreleased` entries of `CHANGELOG.md` under a `## [x.y.z] - date` heading.
2. Commit and push to `main`.
3. Run the **Release** workflow from the Actions tab (or
   `gh workflow run release.yml`). It builds amd64 and arm64 in parallel on native
   runners, pushes the multi-arch `ghcr.io/<owner>/nines:<version>` and `:latest`,
   tags `v<version>` and creates the GitHub release from the changelog section. Running it again
   for the same version pushes the image again and leaves the release as is.

The first push creates the package as private; make it public once from the
package settings on GitHub.

## Kubernetes

The Helm chart in `deploy/helm/nines` installs the server, a bundled MariaDB or
an external database, and optionally the Kubernetes agent and remote probes.
See [Helm chart](Helm-Chart).

## Running from source

Requires a recent stable Rust toolchain (edition 2024).

```bash
docker compose up -d mariadb
cp .env.example .env            # then set SECRET_KEY
set -a && . ./.env && set +a
cargo run -p nines-server
```

`cargo build --release -p nines-server` produces `target/release/nines-server`.

## Environment variables

These are all the variables the server reads.

| Variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_URL` | none, required | MariaDB / MySQL URL, e.g. `mysql://nines:nines@mariadb:3306/nines`. The server exits if it is missing or unreachable. |
| `SECRET_KEY` | none, required | At least 32 characters. Derives the AES-256-GCM key that encrypts channel secrets, monitor configs and TOTP secrets. Generate with `openssl rand -hex 32`. Never change it afterwards: values encrypted with the old key can no longer be read. |
| `PORT` | `8080` | Listening port. |
| `BIND_ADDR` | `0.0.0.0` | Listening address. |
| `RUST_LOG` | `info` | Log filter (`tracing` env-filter syntax, e.g. `info,sqlx=warn`). |
| `PUBLIC_URL` | empty | Public base URL, e.g. `https://status.example.com`. Used for links in notifications, the OIDC redirect URI, and the absolute URLs of the Atom feed, embed and JSON. Without it, notifications carry no link and public outputs use the request host. |
| `ADMIN_EMAIL` | `admin@localhost` | Email of the admin created when none exists. |
| `ALLOW_REGISTER` | `false` | `1`, `true`, `TRUE` or `yes` opens `/register` and `POST /api/auth/register`, which create `member` accounts only. |
| `TRUST_PROXY` | `false` | `1` or `true`: take the client IP from `Forwarded` / `X-Forwarded-For`. Set it behind a reverse proxy, otherwise every client shares the proxy IP for the login rate limit and the audit log. Leave it off when the server is reachable directly. |
| `COOKIE_SECURE` | `true` | `0` or `false` drops the `Secure` flag of the session cookie. Only for plain HTTP on a host other than `localhost`. |
| `METRICS_TOKEN` | empty | Enables `GET /metrics` with `Authorization: Bearer <token>`. Must be at least 16 characters; shorter or empty disables the endpoint. See [Metrics](Metrics). |
| `OIDC_ISSUER` | empty | OpenID Connect issuer URL. SSO is enabled when the issuer, client id, client secret and a redirect URI (explicit or from `PUBLIC_URL`) are all set. See [Authentication](Authentication#single-sign-on-oidc). |
| `OIDC_CLIENT_ID` | empty | OIDC client id. |
| `OIDC_CLIENT_SECRET` | empty | OIDC client secret. |
| `OIDC_REDIRECT_URL` | `<PUBLIC_URL>/auth/oidc/callback` | Redirect URI registered at the provider. |
| `OIDC_DEFAULT_ROLE` | `viewer` | Role of accounts created at their first SSO sign-in: `admin`, `editor`, `viewer` or `member`. Any other value falls back to `viewer`. |
| `OIDC_AUTO_CREATE` | `true` | `false` refuses SSO sign-ins for emails that have no account yet. |
| `OIDC_LABEL` | `SSO` | Text of the "Sign in with ..." button. |
| `SMTP_URL` | empty | SMTP server for [status page subscribers](Subscribers), e.g. `smtps://user:pass@smtp.example.com:465` (TLS) or `smtp://user:pass@smtp.example.com:587?tls=required` (STARTTLS). Email subscriptions are offered when both `SMTP_URL` and `SMTP_FROM` are set. The [Email channel](Notification-Channels) does not use it. |
| `SMTP_FROM` | empty | Sender of subscriber emails, e.g. `Status <status@example.com>`. |

`compose.yml` forwards every variable above except `PORT`, `BIND_ADDR`,
`OIDC_REDIRECT_URL` and `OIDC_AUTO_CREATE`; add them to the `server.environment`
block if you need them.

`nines-server probe` (a remote [probe](Probes)) reads none of these: only
`NINES_URL`, `NINES_PROBE_TOKEN` and `RUST_LOG`.

## Reverse proxy

Terminate TLS in front of nines and forward the original host. Set
`TRUST_PROXY=true` and `PUBLIC_URL` to the public URL.

Caddy:

```caddyfile
status.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

nginx:

```nginx
location / {
    proxy_pass         http://127.0.0.1:8080;
    proxy_set_header   Host              $host;
    proxy_set_header   X-Forwarded-For   $proxy_add_x_forwarded_for;
    proxy_set_header   X-Forwarded-Proto $scheme;
}
```

Status pages with a [custom domain](Status-Pages#custom-domain) are selected by
the `Host` header, so the proxy must pass it through unchanged.

## Ping monitors in containers

The [ping monitor](Monitors#ping) opens an unprivileged ICMP socket and falls back
to a raw socket. Docker's default profile allows both (the container runs as
root and keeps `CAP_NET_RAW`). If you run the container as a non-root user or
drop capabilities, either keep `CAP_NET_RAW` or allow unprivileged ping with the
`net.ipv4.ping_group_range` sysctl:

```yaml
services:
  server:
    cap_add: [NET_RAW]
    sysctls:
      net.ipv4.ping_group_range: "0 2147483647"
```

## Upgrading

Pull the new image (or the new code and rebuild) and restart. Migrations run
automatically at start-up.
Take a database dump first (see [Backup and restore](Backup-and-Restore)).

```bash
git pull
docker compose up -d --build
```
