# Authentication

nines accepts three kinds of credentials:

| Credential | Obtained from | Lifetime | Sent as |
| --- | --- | --- | --- |
| Session | Sign-in page, `POST /api/auth/login`, SSO | 30 days | `nines_session` cookie, or `Authorization: Bearer <session token>` |
| API token | **Account › API tokens**, `POST /api/tokens` | Until expiry or revocation | `Authorization: Bearer nines_...` |
| Metrics token | `METRICS_TOKEN` environment variable | Until changed | `Authorization: Bearer <METRICS_TOKEN>`, on `/metrics` only |

The bearer header wins over the cookie when both are present.

## Passwords and sessions

- Passwords are 12 to 256 characters and hashed with Argon2 (default parameters).
- Signing in creates a random 256-bit session token; only its SHA-256 hash is
  stored. The cookie is `HttpOnly`, `SameSite=Strict`, `Path=/`, `Secure` (unless
  `COOKIE_SECURE=false`), and lasts 30 days.
- `POST /api/auth/login` returns the same token in the body, usable as a bearer
  token by scripts:

```bash
curl -s -X POST https://status.example.com/api/auth/login \
  -H "Content-Type: application/json" \
  -d '{"email":"you@example.com","password":"...","totp":"123456"}'
# {"token":"5e1f...","user":{"id":1,"email":"you@example.com","role":"admin"}}
```

- Signing out deletes the session. Changing the password deletes all *other*
  sessions of the user. Changing a user's role deletes all of their sessions.
- Unknown emails take the same time to reject as wrong passwords (a dummy hash is
  verified), so sign-in does not reveal which emails exist.

### Brute-force protection

After **10 failed sign-ins from one IP within 15 minutes**, that IP gets
`429 too many attempts, retry later` until the window ends; a successful sign-in
resets its counter. Wrong 2FA codes count as failures too. The counter is kept
in memory per server process. Behind a reverse proxy set `TRUST_PROXY=true`, or
every client shares the proxy's IP.

## Two-factor authentication (TOTP)

Users enable 2FA from **Account**:

1. **Start** generates a secret and shows a QR code (`otpauth://`, SHA-1,
   6 digits, 30 s) and the secret in text.
2. **Confirm** with a code from the authenticator app turns 2FA on.

Once on:

- the sign-in page asks for the code after the password; the pending sign-in is
  valid 5 minutes and accepts 5 wrong codes;
- `POST /api/auth/login` requires the `totp` field
  (`400 totp code required` without it);
- codes of the previous, current and next 30-second step are accepted.

Users can turn 2FA off from **Account**. An admin can reset it from **Admin ›
Users** for a user who lost their device. The TOTP secret is stored encrypted
with `SECRET_KEY`. API tokens are not affected by 2FA. There is no JSON API for
enrolling 2FA.

## Single sign-on (OIDC)

nines supports OpenID Connect with the authorization code flow and PKCE (S256),
for providers such as Authentik, Keycloak, Okta, Google or Microsoft Entra ID.

### Set-up

1. Create a confidential client at the provider with the redirect URI
   `<PUBLIC_URL>/auth/oidc/callback` (or the value of `OIDC_REDIRECT_URL`) and the
   scopes `openid email profile`.
2. Set the environment and restart:

```bash
OIDC_ISSUER=https://auth.example.com/application/o/nines
OIDC_CLIENT_ID=nines
OIDC_CLIENT_SECRET=...
OIDC_DEFAULT_ROLE=viewer
OIDC_LABEL=Authentik
PUBLIC_URL=https://status.example.com
```

The sign-in page then shows **Sign in with Authentik**, which goes to
`/auth/oidc`. nines reads `<issuer>/.well-known/openid-configuration` on each
sign-in.

### Account matching

After the code exchange, nines calls the provider's userinfo endpoint and reads
`sub`, `email` and `email_verified`:

1. a user already linked to this `sub` signs in;
2. otherwise a user with the same email is linked to this `sub` and signs in;
3. otherwise, if `OIDC_AUTO_CREATE` is not `false`, a user is created with
   `OIDC_DEFAULT_ROLE` and a random unusable password;
4. otherwise sign-in is refused (`no account exists for this email, ask an admin`).

Sign-in is refused when the provider shares no email, or reports
`email_verified: false`. The email match in step 2 trusts the provider: only use
providers that verify emails.

SSO sign-ins skip the nines 2FA prompt (the provider handles MFA). The SSO state
is valid 10 minutes and single-use. SSO users keep a local password they do not
know; an admin can still manage them like any user.

## API tokens

Personal tokens for scripts and integrations, managed from **Account** or the
API (viewer and above).

```bash
curl -X POST https://status.example.com/api/tokens \
  -H "Authorization: Bearer $SESSION" -H "Content-Type: application/json" \
  -d '{"name":"grafana","scope":"read","expires_in_days":365}'
# {"token":"nines_3f9c0d2e7a1b4c5d6e7f8091a2b3c4d5e6f70812"}
```

| Field | Default | Rules |
| --- | --- | --- |
| `name` | required | 1 to 128 characters. |
| `scope` | `read` | `read`: `GET` and `HEAD` only, any other method returns `403`. `write`: every method. Viewers can only create `read` tokens. |
| `expires_in_days` | `0` | 0 to 3650. `0` never expires. |

- The token is `nines_` followed by 40 hex characters. It is shown once; nines
  stores its SHA-256 hash and its first 12 characters (shown in the list as the
  prefix).
- A token acts as its owner, with the owner's **current** role. Scope only
  restricts it further.
- The list shows creation, expiry and last use.
- Users revoke their own tokens; admins can revoke any token by id
  (`DELETE /api/tokens/{id}`).
