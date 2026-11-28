# Incidents

An incident is the human-facing account of a problem: a title, a severity, the
affected apps and a timeline of updates. Alerts are for operators; incidents are
what users see on [status pages](Status-Pages).

## Fields

| Field | Values | Notes |
| --- | --- | --- |
| `title` | 1 to 200 characters | |
| `severity` | `low`, `medium`, `high`, `critical` | |
| `status` | `investigating`, `identified`, `monitoring`, `resolved` | Set by the latest update. |
| `source` | `manual`, `auto` | `auto` = declared by an alert. |
| `public` | default `true` | Non-public incidents never appear on status pages, feeds or JSON. |
| affected apps | list of app ids | Decides which status pages show it and which channels are notified. |

## Updates

Every incident starts with an update, and each new update (status and message,
1 to 5000 characters) sets the incident status:

- posting `resolved` sets `resolved_at` (kept if it was already resolved);
- posting any other status on a resolved incident **reopens** it and clears `resolved_at`.

The statuses do not have to follow the order Investigating → Identified →
Monitoring → Resolved; any status can be posted at any time.

On public pages the timeline shows each update's status, message and time, but
never its author.

## Manual incidents

Declared from **Admin › Incidents › New** or the API (editor):

```bash
curl -X POST https://status.example.com/api/incidents \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{"title":"Elevated error rate on the API","severity":"high",
       "message":"We are investigating increased 5xx responses.","app_ids":[3]}'

curl -X POST https://status.example.com/api/incidents/17/updates \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{"status":"resolved","message":"Fixed by rolling back release 2.14.1."}'
```

`status` defaults to `investigating` and `public` to `true`.
`PATCH /api/incidents/{id}` edits the title, severity, visibility and affected
apps. Only the fields sent change; `app_ids`, when sent, replaces the app list.
It does not change the status and does not notify.

The declaration and every update of a **manual** incident send an `incident`
event to the channels that:

- follow all apps, or follow at least one affected app or its group;
- subscribe to the `incident` event;
- accept the severity (`min_severity`);
- are not escalation channels;
- are not in quiet hours, unless the severity is `high` or `critical`.

## Automatic incidents

Set `auto_incident` on an app to a severity to have alerts declare incidents.
When an alert of that app opens:

- if an unresolved incident already affects the app (manual or automatic), the
  alert is attached to it, its severity is raised to the app's `auto_incident`
  if higher, and an update `API is failing again (<cause>).` is added with the
  current status;
- otherwise a public `auto` incident `API is down` is declared with status
  `investigating`, affecting that app, with the message
  `Automatically declared after 2 failed checks on API: <cause>`.

When an attached alert resolves:

- an `auto` incident with no other open alert is resolved automatically
  (`API is back up after 4m 12s. Resolved automatically.`);
- otherwise (a manual incident, or other alerts still open) an update
  `API is back up after 4m 12s.` is added and the status is left to humans.

Automatic incidents and their automatic updates do **not** send `incident`
notifications: the alert already notified `down` and `up`. Updates posted by a
person on an `auto` incident do not notify either. Status page
[subscribers](Subscribers) do receive them when the incident is public.

## Incidents from other tools

[Integrations](Integrations) let Prometheus Alertmanager, Grafana or any JSON
sender declare incidents (with the integration's apps, severity and public
flag) and resolve them when the alert clears (`Resolved by <name>.`). They
notify channels like a manual declaration.

## Public display

On the status page of every page that shows at least one affected app:

- `/` (or `/s/<slug>`) lists active incidents and those resolved in the last 7 days;
- `/incidents` lists the last 100, filterable by app (`?app=<id>`);
- `/incidents/{id}` shows the full timeline;
- `/incidents.atom` is an Atom feed of the last 50;
- `/api/public/status` lists open incidents.

See [Status pages](Status-Pages). Public incidents are also sent to the
[subscribers](Subscribers) of these pages: at declaration, at each update and at
resolution.

## API

| Call | Role |
| --- | --- |
| `GET /api/incidents?state=open\|resolved\|all&app_id=&limit=` | viewer |
| `GET /api/incidents/{id}` (incident, apps, updates, attached alert ids) | viewer |
| `POST /api/incidents` | editor |
| `PATCH /api/incidents/{id}` | editor |
| `POST /api/incidents/{id}/updates` | editor |
| `DELETE /api/incidents/{id}` | editor |
