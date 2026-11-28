# Notification channels

A channel is one destination for notifications: a Slack webhook, an SMTP
mailbox, a PagerDuty service... Channels are managed by admins (**Admin ›
Channels**, or `POST/PUT/DELETE /api/channels`); viewers can read them with
secrets masked.

## Events

| Event | Sent when | Phase |
| --- | --- | --- |
| `down` | An alert opens, or an [escalation](Alerting#escalation) fires. | problem |
| `up` | An alert resolves. | recovery |
| `reminder` | An open alert is still unacknowledged after `remind_every_minutes`. | problem |
| `incident` | A **manual** incident is declared or gets an update. | problem, or recovery when the update is `resolved` |
| `test` | **Send test** in the admin or `POST /api/channels/{id}/test`. | test |

The phase drives colours (red, green, blue) and, for incident-management tools,
whether the event triggers or resolves.

## Channel options

| Field | Default | Meaning |
| --- | --- | --- |
| `name` | required | 1 to 128 characters. |
| `kind` | required | One of the 20 kinds below. Cannot change after creation. |
| `enabled` | `true` | Disabled channels are not routed; already queued deliveries fail. |
| `all_apps` | `false` | Follow every app. |
| `app_ids`, `group_ids` | empty | Apps and groups followed when `all_apps` is false. |
| `events` | all four | Subset of `down`, `up`, `reminder`, `incident`. |
| `min_severity` | `low` | Minimum severity of `incident` events. Has no effect on alert events. |
| `escalate_after_minutes` | `0` | 0 to 1440. > 0 makes it an [escalation channel](Alerting#escalation). |
| `quiet_start`, `quiet_end` | none | UTC `HH:MM`, both or neither. See [quiet hours](Alerting#quiet-hours). |
| `title_template` | none | Up to 255 characters. See [templates](#templates). |
| `body_template` | none | Up to 4000 characters. |
| `config` | | Kind-specific fields, below. |

### Routing

A channel receives the events of an app when it is enabled and any of these is
true: `all_apps`, the app is in `app_ids`, the app's group is in `group_ids`. For
an incident, a channel is notified when it follows all apps or follows at least
one affected app (directly or through its group). An incident without affected
apps only reaches `all_apps` channels.

### Filters

In order, a delivery is created only if:

1. the event is in `events`;
2. for `incident`: the severity is at least `min_severity`, and the channel is not
   an escalation channel (escalation channels never receive incident events);
3. escalation rules allow it (alert events);
4. it is not suppressed by quiet hours.

## The 20 kinds

Fields marked *secret* are encrypted at rest and returned as `********`. Fields
with a default may be left empty. `GET /api/notification-kinds` returns this
catalogue as JSON.

### Chat

| Kind (`kind`) | Fields | Notes |
| --- | --- | --- |
| Slack (`slack`) | `webhook_url` (secret, required) | Incoming webhook. Colour bar per phase, title in bold, footer `nines · <instance>`. |
| Discord (`discord`) | `webhook_url` (secret, required) | Channel webhook, one embed with colour, timestamp and link. Posts as `nines`. |
| Microsoft Teams (`teams`) | `webhook_url` (secret, required) | Workflows webhook ("Post to a channel when a webhook request is received"). Adaptive Card 1.4 with an "Open in nines" button. |
| Telegram (`telegram`) | `bot_token` (secret, required), `chat_id` (required), `api_url` (default `https://api.telegram.org`) | `sendMessage` with HTML formatting. Add the bot to the chat first. `api_url` is for a self-hosted Bot API server. |
| Mattermost (`mattermost`) | `webhook_url` (secret, required), `channel` (optional override) | Incoming webhook with a coloured attachment. |
| Rocket.Chat (`rocketchat`) | `webhook_url` (secret, required) | Incoming webhook integration. |
| Google Chat (`google_chat`) | `webhook_url` (secret, required) | Space webhook, plain text with the title in bold. |
| Matrix (`matrix`) | `homeserver` (required), `room_id` (required, internal id like `!abc:matrix.org`), `access_token` (secret, required) | `m.room.message` with HTML body via the client-server API v3. The user of the token must be in the room. |
| Signal (`signal`) | `api_url` (required), `number` (required), `recipients` (required, comma-separated) | Through a [signal-cli REST API](https://github.com/bbernhard/signal-cli-rest-api) server (`POST /v2/send`). |

### Incident management

| Kind | Fields | Notes |
| --- | --- | --- |
| PagerDuty (`pagerduty`) | `routing_key` (secret, required), `severity` (`critical`, `error`, `warning`, `info`; default `critical`) | Events API v2. Problem events `trigger`, recovery events `resolve`, with a stable `dedup_key` (`nines-alert-<id>` or `nines-incident-<id>`). A test triggers then resolves. |
| Opsgenie (`opsgenie`) | `api_key` (secret, required), `region` (`us` or `eu`; default `us`), `priority` (`P1`..`P5`; default `P1`) | Creates an alert with `alias` = dedup key, closes it by alias on recovery. Message truncated to 130 characters. |
| Grafana OnCall (`grafana_oncall`) | `webhook_url` (secret, required) | Formatted webhook integration: `state` `alerting` or `ok`, `alert_uid` = dedup key. |
| incident.io (`incident_io`) | `url` (required), `token` (secret, required) | HTTP alert source: `status` `firing` or `resolved`, `deduplication_key`, metadata (app, url, group, cause). |

### Push

| Kind | Fields | Notes |
| --- | --- | --- |
| ntfy (`ntfy`) | `server` (default `https://ntfy.sh`), `topic` (required), `token` (secret, optional), `priority` (`1`..`5`; default `5`) | JSON publish to the server root, with tags and a click link. Use a hard-to-guess topic on public servers. |
| Gotify (`gotify`) | `server` (required), `token` (secret, required, application token), `priority` (number 0 to 10; default `8`) | `POST /message`. Priority 8 and above rings on Android. |
| Pushover (`pushover`) | `user_key` (secret, required), `app_token` (secret, required), `priority` (`2` emergency, `1` high, `0` normal, `-1` low; default `1`) | Emergency priority repeats every 60 s for up to 1 h until acknowledged in Pushover. Recoveries are sent at priority 0 at most. |

### Email and SMS

| Kind | Fields | Notes |
| --- | --- | --- |
| Email (`email`) | `host` (required), `port` (default `587`), `security` (`starttls`, `tls`, `none`; default `starttls`), `username`, `password` (secret), `from` (required, e.g. `nines <alerts@example.com>`), `to` (required, comma-separated) | Plain-text mail via SMTP, 20 s timeout. Subject is the title; body ends with the link and `— nines · <instance>`. `none` sends without encryption: use only for a local relay. |
| Twilio SMS (`twilio`) | `account_sid` (required), `auth_token` (secret, required), `from` (required, number or messaging service SID), `to` (required, comma-separated) | One SMS per recipient, text truncated to 1500 characters. |

### Developer

| Kind | Fields | Notes |
| --- | --- | --- |
| Webhook (`webhook`) | `url` (required), `secret` (secret, optional) | Signed JSON `POST`. See [Webhook payload](#webhook-payload). |
| Apprise (`apprise`) | `api_url` (required), `urls` (secret, optional) | Through an [Apprise API](https://github.com/caronc/apprise-api) server: `{title, body, type}` with `type` `failure`, `success` or `info`. Use a stateful key URL (`/notify/<key>`), or `/notify` with `urls`. |

Validation rules: required fields must be set; `url`-type fields and secret fields
whose key ends in `url` must be `http(s)` URLs; numbers must parse; select fields
must use a listed value; every value is at most 2048 characters. Unknown keys are
dropped.

All HTTP-based kinds use a 15-second timeout and the user agent
`nines/<version>`. A non-2xx answer is a failure, retried by the
[delivery queue](Alerting#delivery-queue).

## Message content

Without templates, the title and lines are:

| Event | Title | Lines |
| --- | --- | --- |
| `down` | `API is down` | cause; `Since 2026-11-28 14:03:12 UTC`; app URL |
| `up` | `API is back up` | `Down for 4m 12s`; `HTTP 200 in 85 ms` (when known); app URL |
| `reminder` | `API is still down` | `Down for 1h 5m, not acknowledged`; cause; app URL |
| `incident` | `Incident: <title>`, or `Resolved: <title>` | `Severity: high · Status: identified`; update message; `Affected: <apps>` |
| `test` | `Test notification from <instance>` | `If you can read this, your Slack channel works.` |

Default titles start with an emoji that depends on the event: a red circle
(`down`), a green circle (`up`), an alarm clock (`reminder`), a circle coloured by
severity (`incident`: red critical, orange high, yellow medium, blue low), a check
mark (resolved incident) and a bell (`test`). Use `title_template` to send titles
without it.

Every event adds `On call: ...` when an [on-call](On-Call) member is current. The
link to the alert or incident in the admin is added by the kinds that support
links, when `PUBLIC_URL` is set.

### Templates

`title_template` and `body_template` replace the default title and lines (each
body line becomes one line). Empty templates keep the defaults. Variables:

| Variable | Value |
| --- | --- |
| `{{app}}` | App name; for incident events, the incident title. |
| `{{event}}` | `down`, `up`, `reminder`, `incident` or `test`. |
| `{{cause}}` | Failure message of the alert. |
| `{{duration}}` | Time since the start, or total outage duration once resolved (`3m 12s`, `2h 5m`, `1d 1h`). |
| `{{link}}` | Link to the alert or incident (needs `PUBLIC_URL`). |
| `{{instance}}` | Instance name. |
| `{{title}}` | The default title. |
| `{{severity}}` | Incident severity. |
| `{{status}}` | Incident status. |
| `{{message}}` | Latest incident update. |
| `{{on_call}}` | Current on-call members. |

Unknown variables are left as is; variables with no value become empty.
Templates are not applied to test messages.

Example for a terse SMS channel:

```
title_template: [{{event}}] {{app}}
body_template:  {{cause}} ({{duration}})
                {{link}}
```

## Webhook payload

The `webhook` kind posts this JSON with `Content-Type: application/json` and
`X-Nines-Event: down|up|reminder|incident|test`:

```json
{
  "event": "down",
  "phase": "problem",
  "instance": "Acme status",
  "title": "<red circle emoji> API is down",
  "message": "unexpected status 503 (accepted: 2xx)\nSince 2026-11-28 14:03:12 UTC\nhttps://api.example.com/health",
  "app": { "id": 3, "name": "API", "url": "https://api.example.com/health", "group": "Core" },
  "alert": {
    "id": 42,
    "started_at": "2026-11-28T14:03:12.481Z",
    "resolved_at": null,
    "duration_seconds": null,
    "cause": "unexpected status 503 (accepted: 2xx)"
  },
  "incident": null,
  "check": { "http_status": 503, "latency_ms": 112 },
  "on_call": "alice@example.com (Primary)",
  "link": "https://status.example.com/admin/alerts/42",
  "timestamp": "2026-11-28T14:03:14.002Z"
}
```

For `incident` events, `alert` and `app` are `null` and `incident` holds `id`,
`title`, `severity`, `status`, `message` and `affected` (comma-separated app
names). `title` and `message` reflect the channel templates.

With a `secret`, the request carries
`X-Nines-Signature: sha256=<hex HMAC-SHA256(secret, raw body)>`. Verify it on the
raw bytes before parsing:

```python
import hmac, hashlib

def valid(secret: bytes, body: bytes, header: str) -> bool:
    expected = "sha256=" + hmac.new(secret, body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected, header)
```

## Testing a channel

**Send test** (admin) or `POST /api/channels/{id}/test` sends a `test` event
synchronously, bypassing the queue, the filters and the templates. The answer is
`200 {"ok":true}` or `502 {"ok":false,"error":"HTTP 404: ..."}`, and the attempt is
recorded in the delivery log. Test deliveries cannot be retried.

## API example

```bash
curl -X POST https://status.example.com/api/channels \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{
    "name": "On-call SMS",
    "kind": "twilio",
    "all_apps": true,
    "events": ["down", "up"],
    "escalate_after_minutes": 15,
    "config": {
      "account_sid": "ACxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
      "auth_token": "your-auth-token",
      "from": "+15005550006",
      "to": "+33600000000"
    }
  }'
```

`PUT /api/channels/{id}` is a full replacement: send every option you want to
keep. Secret fields left empty or set to `********` keep their stored value.
