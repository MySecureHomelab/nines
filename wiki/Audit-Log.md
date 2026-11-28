# Audit log

Every request that can change something is recorded: who, what, the result and
the client IP. Admins read it in **Admin › Audit** or with `GET /api/audit`.

## What is recorded

A request is recorded when its method is not `GET`, `HEAD` or `OPTIONS` and its
path starts with `/admin`, `/api`, `/account`, `/login`, `/logout` or
`/register`. This includes failed and rejected requests (wrong password,
validation errors, `403`). Heartbeat pushes (`/push/...`), public pages and
read-only calls are not recorded.

| Field | Content |
| --- | --- |
| `actor` | Email of the user, or `anonymous`. For a successful sign-in, the user who just signed in. |
| `action` | A readable label for known actions, otherwise `METHOD /route/pattern`. |
| `target` | The request path (255 characters max), e.g. `/api/apps/12`. |
| `status` | HTTP status of the response. |
| `ip` | Client IP (from `X-Forwarded-For` / `Forwarded` when `TRUST_PROXY=true`). |
| `created_at` | Time of the request. |

Labels include: `Signed in`, `Failed sign-in`, `Completed 2FA sign-in`,
`Signed out`, `Registered`, `Changed password`, `Created app`, `Updated app`,
`Deleted app`, `Paused or resumed app`, `Created channel`, `Updated channel`,
`Deleted channel`, `Sent test notification`, `Retried notification`,
`Declared incident`, `Posted incident update`, `Edited incident`,
`Deleted incident`, `Acknowledged alert`, `Created user`, `Changed user role`,
`Deleted user`, `Reset user 2FA`, `Created API token`, `Revoked API token`,
`Started 2FA setup`, `Turned on 2FA`, `Turned off 2FA`, `Updated settings`,
`Created group`, `Renamed group`, `Deleted group`, `Toggled group collapse`,
`Reordered status page`, `Scheduled maintenance`, `Updated maintenance`,
`Ended maintenance`, `Deleted maintenance`, `Created on-call schedule`,
`Updated on-call schedule`, `Deleted on-call schedule`, `Created status page`,
`Updated status page`, `Changed default status page`, `Deleted status page`,
`Uploaded status page logo`, `Removed status page logo`, `Imported backup`.

Only metadata is stored: request bodies, passwords and tokens are never written
to the log.

## Retention

Entries older than 365 days are deleted by the hourly housekeeping. Deleting a
user keeps their entries (the actor email remains).

## API

```bash
# newest 100
curl -s https://status.example.com/api/audit -H "Authorization: Bearer $NINES_TOKEN"

# next page, one actor
curl -s "https://status.example.com/api/audit?before=4810&actor=bob@example.com&limit=50" \
  -H "Authorization: Bearer $NINES_TOKEN"
```

Results are ordered newest first. Paginate with `before` set to the `id` of the
last entry received. `actor` is an exact match. `limit` is 1 to 1000 (default
100).
