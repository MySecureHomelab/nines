# SLA reports

A report gives, for one UTC calendar month, each app's uptime compared with the
instance target (`sla_target`, default 99.9, see
[Configuration](Configuration#instance-settings)). It is available in
**Admin › Reports** (viewer), as JSON or as CSV. The admin page is laid out for
printing, so the browser's print dialog produces a PDF.

## Columns

| Column | Computation |
| --- | --- |
| `uptime` | Available checks / all checks of the month, from the daily aggregates (see [Status and uptime](Status-and-Uptime#uptime)). Empty when the app had no check. |
| `checks` | Number of checks in the month. |
| `downtime_minutes` | Total time covered by alerts, clipped to the month (an alert still open counts until now), in whole minutes. |
| `alerts` | Alerts that started in the month. |
| `incidents` | Incidents that started in the month and affect the app. |
| `met` | `uptime >= sla_target`. Empty without checks. |

`uptime` and `downtime_minutes` measure different things: uptime counts failed
checks, downtime counts alert time. Failures that never reached `alert_after`
lower uptime but add no downtime; time between the outage start and the alert
opening is not downtime either. Checks during [maintenance](Maintenance) count
normally in uptime, and no alert (so no downtime) is opened during it.

The current day is aggregated hourly; generating a report refreshes today's
aggregate first, so the current month is up to date.

Every app is listed, including paused ones, ordered like the status page
(group order, then app order).

## API

```bash
curl -s "https://status.example.com/api/reports/sla?month=2026-11" \
  -H "Authorization: Bearer $NINES_TOKEN"
```

```json
{
  "month": "2026-11",
  "sla_target": 99.9,
  "apps": [
    { "app_id": 3, "app": "API", "group": "Core", "uptime": 99.871, "checks": 43200,
      "downtime_minutes": 52, "alerts": 2, "incidents": 1, "met": false }
  ]
}
```

`month` defaults to the current month; it must be `YYYY-MM` (`400` otherwise).

Add `format=csv` for a CSV attachment named `nines-sla-2026-11.csv`:

```
app,group,uptime_percent,checks,downtime_minutes,alerts,incidents,sla_target,sla_met
"API","Core",99.8710,43200,52,2,1,99.9,false
```

Text fields are quoted, and values starting with `=`, `+`, `-` or `@` are
prefixed with `'` so spreadsheets do not evaluate them as formulas.
