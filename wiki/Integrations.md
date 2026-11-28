# Integrations

An integration is an inbound webhook: Prometheus Alertmanager, Grafana
alerting or any tool that can `POST` JSON declares [incidents](Incidents) in
nines, and resolves them when its alert clears. The incidents notify
[channels](Notification-Channels) and, when public, the
[subscribers](Subscribers) of the status pages, like a declaration by hand.

Integrations are managed by editors in **Admin › Integrations** or with the
[API](API).

## Creating an integration

| Field | Rules | Effect |
| --- | --- | --- |
| `name` | 1 to 128 characters, unique | Shown in the admin and in the resolution update (`Resolved by <name>.`). |
| `kind` | `alertmanager`, `grafana` or `generic` | Payload format, see below. |
| `severity` | `low`, `medium` (default), `high`, `critical` | Severity of incidents whose alert has no recognised severity label. |
| `app_ids` | optional | Apps attached to every incident of this integration (status pages show the incident on the pages of these apps). |
| `public` | default off | Incidents are public: shown on status pages and sent to subscribers. |

Creating it returns its URL:

```
https://status.example.com/hooks/3f9c0d2e7a1b4c5d6e7f8091a2b3c4d5e6f708129a0b1c2d
```

The 48 hex characters are a random token, and the URL is the only credential:
anyone who has it can open and resolve incidents. It is built on `PUBLIC_URL`
(a bare `/hooks/<token>` path without it). The token is stored encrypted and
hashed; editors and admins can read the URL again in the list. Deleting the
integration makes the URL answer `404`.

The list shows, per integration, its format, URL, default severity, the number
of requests received and the time of the last one.

## Receiving alerts

`POST /hooks/{token}` takes a JSON body (up to 256 KB) and answers:

```json
{ "alerts": 2, "declared": 1, "resolved": 1, "ignored": 0 }
```

| Status | When |
| --- | --- |
| `200` | Body read; the counts say what was done. |
| `400` | The body is not JSON (`the body must be JSON`). |
| `404` | Unknown token (or deleted integration). |
| `413` | Body too large. |
| `429` | Another delivery to the same integration was still being processed after 10 seconds. Deliveries to one integration are handled one at a time, on every server instance, so two copies of an alert never declare two incidents. |

Each alert of the payload is matched by its **fingerprint**, per integration:

| Alert | Open incident for this fingerprint | Result |
| --- | --- | --- |
| firing | none | An incident is declared: status `investigating`, the alert's title, severity and message (`Reported by <name>.` when the alert has none), the integration's apps and `public` flag. Counted in `declared`. |
| firing | yes | Ignored: Alertmanager and Grafana repeat firing alerts, nines does not repeat the incident. Counted in `ignored`. |
| resolved | yes | The incident is resolved with the update `Resolved by <name>.` Counted in `resolved`. |
| resolved | none | Ignored. |

An incident resolved by hand frees its fingerprint: the next firing
notification of that alert opens a new incident. Alerts whose fingerprint is
empty are skipped. Incident titles are cut at 200 characters, messages at 5000.

Requests to `/hooks/` are not written to the [audit log](Audit-Log); the
incidents they create appear in the incident list with no author.

### Severity

The alert's severity label (Alertmanager and Grafana: `labels.severity`;
generic: `severity`) is mapped, ignoring case. Any other value, or no label,
uses the integration's default severity.

| Label | nines severity |
| --- | --- |
| `critical`, `crit`, `emergency`, `fatal`, `page`, `p1` | `critical` |
| `high`, `error`, `major`, `p2` | `high` |
| `warning`, `warn`, `medium`, `minor`, `p3` | `medium` |
| `info`, `low`, `notice`, `p4`, `p5` | `low` |

## Formats

### Alertmanager and Grafana

Both send `{ "alerts": [ ... ] }`; nines reads, per alert:

| Field | Used as |
| --- | --- |
| `status` | `resolved` resolves; any other value is firing. |
| `labels.alertname`, `annotations.summary` | Title: `<alertname>: <summary>`, or whichever exists, else `Alert`. |
| `annotations.description` | Message; `annotations.summary` when there is no description. |
| `labels.severity` | Severity, see above. |
| `fingerprint` | Fingerprint. Without one, the sorted labels (`alertname="DiskFull",instance="db1"`). |

Prometheus Alertmanager, in `alertmanager.yml`:

```yaml
route:
  receiver: nines
receivers:
  - name: nines
    webhook_configs:
      - url: https://status.example.com/hooks/3f9c0d2e...
        send_resolved: true      # the default; needed to resolve incidents
```

Grafana alerting: **Alerting › Contact points › Add contact point**, integration
**Webhook**, method `POST`, URL the integration URL. Use it in a notification
policy. Grafana sends resolved alerts unless **Disable resolved message** is
checked.

### Generic JSON

One object, or an array of objects:

| Field | Default | Meaning |
| --- | --- | --- |
| `title` | `Alert` | Incident title. |
| `status` | firing | `resolved`, `ok` or `up` (lower case) resolve; anything else is firing. |
| `severity` | integration default | See [Severity](#severity). |
| `message` | `Reported by <name>.` | First update of the incident. |
| `fingerprint` | the title | Identifies the alert between the firing and the resolved call. |

```bash
HOOK=https://status.example.com/hooks/3f9c0d2e...

# open
curl -s -X POST "$HOOK" -H "Content-Type: application/json" \
  -d '{"title":"Backup failed","severity":"warning","message":"The nightly backup exited with code 2.","fingerprint":"backup-nightly"}'

# resolve
curl -s -X POST "$HOOK" -H "Content-Type: application/json" \
  -d '{"fingerprint":"backup-nightly","status":"resolved"}'
```

## API

| Call | Role | Result |
| --- | --- | --- |
| `GET /api/inbound-hooks` | editor | Every integration with its `url`. |
| `POST /api/inbound-hooks` | editor | `201 {"id": 3, "url": "https://.../hooks/..."}` |
| `DELETE /api/inbound-hooks/{id}` | editor | `204`, or `404`. |
| `POST /hooks/{token}` | the token | Receive alerts, see above. |

```bash
curl -s -X POST "$NINES/api/inbound-hooks" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"name":"Prometheus prod","kind":"alertmanager","severity":"high","public":false,"app_ids":[3]}'
```

Integrations are not part of the [configuration export](Backup-and-Restore);
a database dump keeps them.
