# Alerting

An **alert** is one outage episode of one app: it opens after repeated
failures and resolves on the first successful check. Notifications are sent for
alert transitions, not for every check.

## Lifecycle

```
check down ── failures < alert_after ──> nothing
check down ── failures = alert_after ──> alert opens ──> "down" notifications
...           (escalation, reminders while unacknowledged)
check up or degraded ──────────────────> alert resolves ──> "up" notifications
```

1. Each failed check increments the app's consecutive failure counter, including
   the unconfirmed ones shown as `degraded` (see
   [failure tolerance](Status-and-Uptime#failure-tolerance)); an `up` check, or a
   check degraded for another reason (slow, certificate), resets it to 0. With `retries`, a check is `down` only after
   all its attempts fail (see [Monitors](Monitors#common-fields)).
2. When the counter reaches `alert_after` (default 2) and the app has no open
   alert, an alert opens with the failure message as its **cause**, and a `down`
   event is queued for every routed channel.
3. Further failures do not notify again (see [reminders](#reminders)).
4. The first `up` or `degraded` check resolves the alert and queues an `up` event
   with the outage duration.

With `interval_seconds: 60` and `alert_after: 2`, an outage is notified 1 to 2
minutes after it starts. Lower `alert_after` or the interval for faster
detection; raise it to tolerate blips.

If `auto_incident` is set on the app, opening the alert also declares or updates
an incident; see [Incidents](Incidents#automatic-incidents).

## Maintenance suppression

While an app is inside an active [maintenance window](Maintenance):

- checks run and are recorded normally (they count in uptime);
- no new alert opens, whatever the number of failures;
- an alert that was already open gets no escalation and no reminders;
- an alert that was already open still resolves, and its `up` notification is sent.

If the app is still failing when the window ends, the next `down` check opens an
alert immediately, because the failure counter kept counting.

## Acknowledgement

Acknowledging an alert (admin **Alerts** page, or `POST /api/alerts/{id}/ack`,
editor) records who and when. It stops escalation and reminders for that alert.
It does not resolve the alert: only a successful check does. A second
acknowledgement returns `409`.

## Escalation

A channel with `escalate_after_minutes` > 0 is an **escalation channel**. For
each alert it follows:

- it does not receive the initial `down` event;
- once the alert has been open, unacknowledged, for at least N minutes, it
  receives the `down` event (once per alert);
- it receives the `up` event and reminders only if it was escalated for that alert.

Escalation is evaluated every 30 seconds. Typical set-up: a chat channel without
escalation, and a PagerDuty or SMS channel with `escalate_after_minutes: 15`.

## Reminders

With the instance setting `remind_every_minutes` > 0, every open, unacknowledged
alert sends a `reminder` event every N minutes (counted from the alert start,
then from the previous reminder). Reminders go to the channels that subscribe to
the `reminder` event (escalation channels only once escalated). They are not sent
during maintenance or quiet hours.

## Quiet hours

A channel can define a UTC window (`quiet_start`, `quiet_end`, `HH:MM`, may cross
midnight such as `22:00`-`07:00`). Inside the window:

| Event | Delivered |
| --- | --- |
| `down` | yes |
| escalated `down` | yes |
| `up` | no |
| `reminder` | no |
| `incident` | only `high` and `critical` |

Suppressed events are dropped, not delayed.

## Routing

The channels notified for an app are the **enabled** channels that follow all
apps, follow this app, or follow its group. Each one then applies its
[event filter](Notification-Channels#filters), escalation and quiet hours. See
[Notification channels](Notification-Channels#routing).

## The on-call line

When at least one [on-call schedule](On-Call) has a current member, every alert
and incident notification carries `On call: alice@example.com (Primary)`.

## Delivery queue

Notifications are not sent from the check itself. Each one is written as a
**delivery** (channel, event, payload) in the same transaction as the check,
then a worker sends it.

- The worker polls every 2 seconds and takes up to 20 due deliveries per pass.
- A delivery is claimed with a 5-minute lease, so a single instance sends it even
  with [several servers](Multi-Instance).
- Channel templates are applied at send time.
- On failure, it is retried after 30 s, 2 min, 10 min, 30 min and 1 h. After the
  sixth failed attempt it is marked `failed`.
- A delivery for a channel that was disabled after it was queued fails at once
  (`channel disabled`).
- Every attempt stores its error (provider status and the start of the body,
  e.g. `HTTP 401: invalid_token`).

The delivery log is on the alert page and the channel page, and in
`GET /api/deliveries` and `GET /api/alerts/{id}`. **Retry** (editor) puts a
delivery back in the queue immediately with its attempt count reset, whatever
its status. Finished deliveries are deleted after 90 days.

## Alerts in the API

| Call | Role |
| --- | --- |
| `GET /api/alerts?state=active\|resolved\|all&app_id=&limit=` | viewer |
| `GET /api/alerts/{id}` (alert and its deliveries) | viewer |
| `POST /api/alerts/{id}/ack` | editor |
| `GET /api/deliveries?channel_id=&limit=` | viewer |
| `POST /api/deliveries/{id}/retry` | editor |
