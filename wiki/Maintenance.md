# Maintenance

A maintenance window tells nines that some apps are expected to fail during a
planned period. Editors manage windows in **Admin › Maintenance** or with
`/api/maintenances`.

## Fields

| Field | Rules |
| --- | --- |
| `title` | 1 to 200 characters. |
| `message` | Up to 5000 characters, shown on status pages. |
| `starts_at`, `ends_at` | `ends_at` after `starts_at`, at most 30 days apart. API: RFC 3339 timestamps (`2026-12-01T22:00:00Z`). The admin form uses a date-time field interpreted as **UTC**. |
| `public` | Default `true`. Non-public windows still silence alerts but are not shown on status pages. |
| `app_ids` | At least one app. |

A window is `scheduled` before its start, `in_progress` between start and end,
`completed` after.

## Effect

During a window, for each selected app:

| Behaviour | During the window |
| --- | --- |
| Checks | Run and are recorded as usual. |
| Uptime and SLA | Unchanged: failed checks still count as down. |
| New alerts | Never opened. |
| Escalation and reminders of an already open alert | Paused. |
| Recovery of an already open alert | Resolves and notifies as usual. |
| Status pages, embed, JSON | The app shows **Maintenance**. |
| Status badge | `maintenance` (blue). |

If the app still fails when the window ends, the next failed check opens an
alert immediately (the consecutive failure counter keeps counting during the
window). See [Alerting](Alerting#maintenance-suppression).

Status pages list public windows that are in progress or upcoming and touch at
least one app of the page, with their apps, times and message.

Public windows are also sent to the page's [subscribers](Subscribers): once
when the window is created with a start in the future, and once when it
starts.

## Ending early

**End now** in the admin sets the end of an in-progress window to the current
time. With the API, `PUT` the window with a new `ends_at`.

## API

```bash
curl -X POST https://status.example.com/api/maintenances \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{"title":"Database upgrade","message":"Short interruptions are expected.",
       "starts_at":"2026-12-01T22:00:00Z","ends_at":"2026-12-01T23:30:00Z","app_ids":[1,2]}'
```

| Call | Role |
| --- | --- |
| `GET /api/maintenances?scope=all\|upcoming\|past` | viewer |
| `GET /api/maintenances/{id}` | viewer |
| `POST /api/maintenances` | editor |
| `PUT /api/maintenances/{id}` (full replacement) | editor |
| `DELETE /api/maintenances/{id}` | editor |

`upcoming` means in progress or future. Lists return at most 200 windows.
