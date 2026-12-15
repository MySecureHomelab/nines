# Status and uptime

## App status

| Status | Set when | Public display | Prometheus `nines_app_up` |
| --- | --- | --- | --- |
| `unknown` | The app has never been checked. | Pending (grey) | `-1` |
| `up` | The last check was `up`. | Operational | `1` |
| `degraded` | The last check was `degraded`, or failed without being confirmed yet (see below). | Degraded (amber) | `1` |
| `down` | The last check was `down`: a failure confirmed by `alert_after` failures in a row. | Down (red) | `0` |
| paused | `enabled` is false. The app keeps its last status but is hidden from status pages and badges. | not shown | `-1` |
| maintenance | The app is in an active [maintenance window](Maintenance). Display only: checks keep their real status. | Maintenance (blue) | real status |

`degraded` counts as **available** everywhere: uptime, SLA, `apps up` counters,
and alerting (a degraded check resets the consecutive failure counter and
resolves an open alert).

### Failure tolerance

A failed check is a **down** only once it is confirmed: when it is the
`alert_after`-th failure in a row (2 by default). Before that it is stored as
`degraded` with the message `unconfirmed failure N/M: <cause>`, so a single
blip never shows "Down" on a status page nor lowers the uptime. Unconfirmed
failures still count towards `alert_after`; the confirming check and the next
ones are `down` until the app recovers. Earlier unconfirmed checks are not
rewritten, so downtime starts at the confirmation. With `alert_after: 1` there
is no tolerance.

`retries` is the other, shorter tolerance: it re-runs a failed check within
the same run (1 second apart) before it counts as a failure at all.

### Several locations

An app checked from the server and [probes](Probes) gets one combined status
per result: `down` when at least the quorum of locations (`quorum`, `0` for the
majority) see it down, `degraded` when fewer do
(`down from eu-west only (1/3, quorum 2)`). Only results from the last
`3 × interval_seconds + 60` seconds vote. The combined status is the one
recorded, so uptime, SLA and alerting see a failure only when the quorum
agrees. Failure tolerance then applies to the combined status. See
[Probes](Probes#quorum).

## Uptime

Uptime is the share of checks that were not `down`:

```
uptime % = 100 × (checks up or degraded) / (all checks)
```

It is a count of checks, not of time. An app checked every 30 seconds weighs
twice as much per hour as one checked every 60 seconds in a combined figure,
and a gap without checks (paused app, server stopped) does not count at all.
Downtime in [SLA reports](SLA-Reports) is measured separately, from alert
durations.

Displayed percentages are rounded **down** to two decimals (`99.999` shows as
`99.99%`, never `100.00%`); exactly 100 shows `100%`. Without any check the value
is `—`.

Colours for uptime values:

| Uptime | Tone |
| --- | --- |
| 99.9 % or more | green |
| 95 % to 99.9 % | amber |
| below 95 % | red |

### Windows

| Figure | Source |
| --- | --- |
| 24 hours (admin, Prometheus `nines_app_uptime_ratio_24h`) | raw checks of the last 24 hours |
| 30 days (status pages, JSON `uptime_30d`, badge `uptime 30d`) | daily aggregates of the previous 30 UTC days, plus today's raw checks |
| Daily bars (status pages, 30, 60 or 90 days) | one bar per UTC day: aggregates for past days, raw checks for today |
| Monthly ([SLA reports](SLA-Reports)) | daily aggregates of the UTC calendar month |

## Group and page status

A group, and the banner of a status page, combine the statuses of their apps
(apps in maintenance are left out of this computation):

| Apps | Result |
| --- | --- |
| all `up` | operational |
| at least one `degraded`, none `down` | degraded performance |
| some `down` and some `up` or `degraded` | partial outage ("warn") |
| all `down` | major outage |
| none checked yet | no data |

If the result is operational or no data and at least one app is in maintenance,
the banner shows maintenance instead. The JSON endpoint reports the same result
as `operational`, `degraded_performance`, `partial_outage`, `major_outage`,
`maintenance` or `unknown`. The banner, the embed and the JSON use the same rule.

## Retention and rollups

Two tables hold check data:

- `checks`: one row per check, with status, latency, HTTP status, metric, error and
  whether the status changed from the previous check.
- `check_daily`: one row per app per UTC day with the count of available checks,
  the total count and the latency sum.

A housekeeping task runs at start-up and then every hour. It:

1. deletes checks older than 24 hours, except status changes;
2. deletes status changes older than `retention_days` (default 30, minimum 7),
   in batches of 10 000;
3. deletes expired sessions, 2FA challenges and SSO states;
4. deletes finished notification deliveries older than 90 days;
5. deletes audit entries older than 365 days.

`check_daily` is updated by each check as it is written. Aggregates are never deleted, so 30/60/90-day bars and SLA reports for any past
month stay available after the raw checks are gone. Deleting an app deletes its
checks and aggregates.

The admin's latest-checks list and `GET /api/apps/{id}/checks` show every check
of the last 24 hours, then only status changes, back `retention_days` at most.
