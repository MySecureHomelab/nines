# Subscribers

Visitors of a [status page](Status-Pages) can subscribe to its updates by
email, Slack or webhook. They receive the page's public incidents and public
maintenance windows, for every service of the page or only the ones they pick.

Subscriptions are off by default. Turn them on per page in
**Admin › Status pages › (page)** with **Let visitors subscribe to updates**
(`subscriptions`). The page header then shows a **Subscribe** link.

## Requirements

| Need | Why |
| --- | --- |
| `PUBLIC_URL`, or a [custom domain](Status-Pages#custom-domain) on the page | Confirmation, unsubscribe and incident links are absolute. Without either, the form refuses subscriptions (`subscriptions need PUBLIC_URL (or a custom domain) to build their links`). A page with a custom domain builds its links on `https://<domain>`. |
| `SMTP_URL` and `SMTP_FROM` | Email subscriptions only. Without both, the form offers Slack and webhook only. See [Installation](Installation#environment-variables). |

`SMTP_URL` takes the server, port, credentials and TLS mode in one URL:

| Example | Connection |
| --- | --- |
| `smtps://user:pass@smtp.example.com:465` | TLS from the first byte. |
| `smtp://user:pass@smtp.example.com:587?tls=required` | STARTTLS, refused if the server does not offer it. |

URL-encode special characters of the user and password. `SMTP_FROM` is the
sender, e.g. `Status <status@example.com>`. These variables only serve
subscribers; the [Email channel](Notification-Channels) has its own SMTP
settings.

## Subscribing

The form is at `/subscribe` (the page chosen by the `Host` header, else the
default page) or `/s/<slug>/subscribe`. It returns `404` when the page does not
accept subscriptions.

| Kind | Destination | Confirmation |
| --- | --- | --- |
| Email | An email address (lower-cased). | Double opt-in: nines sends a link, the subscription starts when it is opened. |
| Slack | A Slack incoming webhook URL. Only `https://hooks.slack.com/...` is accepted. | A welcome message is posted at once; the subscription is active if Slack accepts it. |
| Webhook | An `https://` URL of at most 1024 characters, without user info, whose host resolves to public addresses only. | Same as Slack: the welcome message must get a `2xx` answer. |

**Services**: *All services*, or a selection among the apps the page shows
(at least one). A subscriber with a selection receives an incident or a
maintenance only when it touches one of the selected apps.

Rules:

- One subscription per destination and page. Submitting a destination that is
  not confirmed yet updates its service selection (and an email gets a new
  confirmation message, see below). A confirmed destination is left as it is:
  nobody can change what an address receives without its consent. To change
  services, unsubscribe and subscribe again.
- An email waiting for confirmation gets at most one confirmation message every
  10 minutes. Confirmation links never expire, but unconfirmed subscriptions are
  deleted after 7 days.
- A Slack or webhook destination that refuses the welcome message is not saved:
  the form shows `the destination refused the test message: <cause>`.
- 10 submissions per client IP per hour, then `429` with `Too many attempts,
  try again later.` The counter is kept in memory by each server instance.
- The form, the messages and the confirmation pages use the page's language
  (`en` or `fr`).

## What subscribers receive

| Event | Sent when |
| --- | --- |
| `incident` | A public incident is declared (admin, API, [integration](Integrations) or [automatically](Incidents#automatic-incidents) from an alert), each time an update is posted on it, when an alert attaches to it, and when it is resolved (by hand, by an integration or automatically). |
| `maintenance` | A public maintenance window is created with a start in the future ("Scheduled maintenance"), and when a public window starts ("Maintenance started"). The start is announced once; editing a window so that it starts in the future again announces its start again. |

Private incidents and maintenance windows are never sent. An incident or
window reaches the subscribers of every page that accepts subscriptions and
shows at least one of its apps; one without affected apps reaches only the
pages that show all public apps (the only pages where it is visible).

Unlike [notification channels](Notification-Channels), subscribers also get
automatic incidents and their automatic updates: they have no alert to tell
them.

### Message content

| Part | Incident | Maintenance |
| --- | --- | --- |
| Subject | `[Acme status] Incident: API is down · Investigating` | `[Acme status] Scheduled maintenance: Database upgrade` or `[Acme status] Maintenance started: Database upgrade` |
| Body | Status and severity, the latest update, then `Affected services: API, Website` | `From 2026-12-01 22:00 UTC to 2026-12-01 23:00 UTC`, then the window's message |
| Link | The incident on the status page (`/incidents/<id>` or `/s/<slug>/incidents/<id>`) | The status page |

Per kind:

- **Email**: plain text: body, link, then a footer with the reason and the
  unsubscribe link. Messages carry `List-Unsubscribe` and
  `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058), so mail
  clients can offer a one-click unsubscribe.
- **Slack**: `{"text": "*<subject>*\n<body>\n<link|Details>"}` (`Status page`
  for maintenance).
- **Webhook**: a JSON `POST`:

```json
{
  "event": "incident",
  "subject": "[Acme status] Incident: API is down · Investigating",
  "body": "Investigating · severity high\n\nWe are looking into errors on the API.\n\nAffected services: API",
  "link": "https://status.example.com/incidents/17",
  "unsubscribe": "https://status.example.com/unsubscribe/42/5d1c0f2a9b8e7d6c5b4a39281706f5e4",
  "sent_at": "2026-11-28T14:03:15.120Z"
}
```

`event` is `incident`, `maintenance`, or `subscribed` for the welcome message.
Requests use the user agent `nines/<version>`, a 15-second timeout, and do not
follow redirects (a `3xx` is a failure). Subscriber webhooks are not signed:
keep the URL unguessable if the receiver acts on it.

### Delivery and retries

Messages are queued and sent by a worker every 5 seconds. A failed send is
retried after 30 seconds, 5 minutes, 30 minutes and 1 hour, then marked failed.
Slack and webhook URLs are checked again at every send, so a host that starts
resolving to a private address is refused. Each instance of a
[multi-instance](Multi-Instance) set-up claims messages with a conditional
update: each message is sent once.

## Unsubscribing

Every message except the email confirmation carries a signed link
`/unsubscribe/<id>/<signature>`. `GET` shows a confirmation button; `POST`
(the button, or a mail client's one-click unsubscribe) deletes the
subscription. An invalid or already used link shows "Link expired or invalid".

The signature is an HMAC-SHA256 of the action and the subscriber id with a key
derived from `SECRET_KEY`, so links need no storage and cannot be guessed.
Changing `SECRET_KEY` invalidates every confirmation and unsubscribe link.

## Managing subscribers

Admins open **Admin › Status pages › (page) › Subscribers**
(`/admin/status-pages/<id>/subscribers`): counts of subscribers, confirmed
subscribers, messages sent and failed in the last 30 days, and one row per
subscriber with its masked destination (`a••••@example.com`,
`hooks.slack.com/…`), kind, services (all or selected), state and date. The
trash button removes a subscriber.

Destinations are stored encrypted with `SECRET_KEY` (see
[Security](Security#secrets)) and never shown in full, in the admin or the API.

## API

| Call | Role | Result |
| --- | --- | --- |
| `GET /api/subscribers?page_id=<id>` | admin | Up to 1000 subscribers, newest first, all pages without `page_id`. |
| `DELETE /api/subscribers/{id}` | admin | `204`, or `404`. |

```bash
curl -s "$NINES/api/subscribers?page_id=1" -H "Authorization: Bearer $NINES_TOKEN"
```

```json
[
  { "id": 42, "page_id": 1, "kind": "email", "target": "o••••@example.com", "all_apps": true,
    "confirmed_at": "2026-11-28T14:10:02.512Z", "created_at": "2026-11-28T14:09:40.003Z" }
]
```

Subscribers are not part of the [configuration export](Backup-and-Restore);
a database dump keeps them.
