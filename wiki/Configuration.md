# Configuration

nines has three layers of configuration:

1. **Environment variables**, read at start-up: database, secret key, URLs, SSO,
   metrics, SMTP for subscribers. See [Installation](Installation#environment-variables).
2. **Instance settings**, stored in the database and edited in **Admin › Settings**
   or with `PUT /api/settings` (admin).
3. **Objects** managed in the admin or the [API](API): apps, groups, channels,
   status pages, maintenance windows, on-call schedules, users,
   [integrations](Integrations), [probes](Probes) and status page
   [subscribers](Subscribers).

## Instance settings

| Setting | Default | Range | Effect |
| --- | --- | --- | --- |
| `instance_name` | `nines` | 1 to 64 characters | Shown in the admin, on the sign-in page and in every notification (footer, `{{instance}}`). |
| `retention_days` | `30` | 7 to 3650 | Status changes older than this are deleted by the hourly housekeeping (other raw checks after 24 h). Daily aggregates are kept forever. See [Status and uptime](Status-and-Uptime#retention-and-rollups). |
| `remind_every_minutes` | `0` | 0 to 1440 | Re-notify open, unacknowledged alerts every N minutes. `0` disables reminders. See [Alerting](Alerting#reminders). |
| `sla_target` | `99.9` | 50 to 100 | Uptime target used by the [SLA reports](SLA-Reports). |

Example:

```bash
curl -X PUT https://status.example.com/api/settings \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{"instance_name":"Acme status","retention_days":90,"remind_every_minutes":30,"sla_target":99.95}'
```

`PUT` replaces the settings: a field you omit returns to its default
(`instance_name` is required).

Branding of public pages (title, tagline, background, logo, accent colour,
language) belongs to each [status page](Status-Pages), not to the instance.

## Groups

A group is a named set of apps. Groups are used for:

- the sections of status pages (apps without a group appear under "Services");
- [channel routing](Notification-Channels#routing): a channel can follow whole groups;
- the `group` label of [Prometheus metrics](Metrics) and the `group` column of
  [SLA reports](SLA-Reports).

Group names are unique (1 to 128 characters). Deleting a group keeps its apps,
without a group. The order of groups and of apps inside them, and whether a
group starts collapsed on status pages, are set by drag and drop in the admin.

## Apps

Every monitored target is an *app*. The fields common to every type
(`name`, `interval_seconds`, `timeout_seconds`, `alert_after`, ...) and the
per-type options are described in [Monitors](Monitors).

## Secrets at rest

Secret values are encrypted in the database with AES-256-GCM, using a key
derived (SHA-256) from `SECRET_KEY`:

- the configuration of every notification channel;
- the configuration of every monitor (HTTP auth secrets, heartbeat push tokens);
- TOTP secrets of users with 2FA;
- the destinations of status page [subscribers](Subscribers) (email addresses,
  Slack and webhook URLs);
- the URL tokens of [integrations](Integrations).

The API and the admin never return a stored secret: they show `********`.
Sending `********` or an empty value back keeps the stored secret, so a form
can be re-submitted without retyping it.

There is no key rotation. If `SECRET_KEY` changes, stored secrets can no
longer be decrypted: channels lose their credentials (they must be re-entered),
monitor configs fall back to defaults, users with 2FA cannot complete
sign-in until an admin resets their 2FA, messages to subscribers fail
(`cannot decrypt the destination`), and subscription confirmation and
unsubscribe links stop working. Keep the key with your database
backups.

## Limits

| Limit | Value |
| --- | --- |
| JSON request body | 20 MB |
| HTML form body | 16 KB |
| Status page logo | 512 KB, PNG, JPEG or WebP |
| Raw check history returned by the API | 1000 per request |
| Integration webhook body (`POST /hooks/{token}`) | 256 KB |
| Subscriptions | 10 per client IP per hour, per instance |
| Probe | 50 jobs per poll, 200 results per report |
