# Multi-instance

Several nines servers can share one database, for availability or to spread
checks. Every instance runs the web server, the check scheduler, the
notification worker and the housekeeping task; coordination happens in the
database.

## How work is shared

| Task | Coordination |
| --- | --- |
| Checks | Every 2 seconds each instance lists due apps, then claims each one with a conditional `UPDATE` that moves its next check time. Only the instance whose update succeeds runs the check. |
| Notifications | A pending delivery is claimed with a conditional `UPDATE` that leases it for 5 minutes. Only the winner sends it; if that instance dies mid-send, the delivery is picked up again after the lease. |
| Escalations | Recorded with `INSERT IGNORE` on (alert, channel): one instance wins and queues the escalation. |
| Reminders | Claimed with a conditional `UPDATE` of the alert's last reminder time. |
| Alert state | Each check result locks its app row (`SELECT ... FOR UPDATE`) while updating the failure counter and opening or resolving the alert. |
| Housekeeping | Runs on every instance; the operations (rollups, deletes) are idempotent. |
| Migrations | Applied at start-up by each instance; sqlx records applied migrations, so later instances skip them. Start one instance first after an upgrade. |

Checks are spread by whichever instance claims them first, not by region or
target. All instances should be able to reach every target; otherwise a check
claimed by an instance without access reports `down`.

## Requirements

- Same `SECRET_KEY` on every instance (otherwise each one fails to read the
  secrets written by the others).
- Same `PUBLIC_URL`, OIDC and `METRICS_TOKEN` settings.
- Clocks in sync (NTP). Scheduling uses the database clock (`NOW()`), but
  heartbeat deadlines and quiet hours use the server clock.
- A load balancer in front of the web servers. Sessions are in the database, so
  no stickiness is needed.

## Limits

- The sign-in rate limiter is kept in memory per process: with N instances
  behind a load balancer, a client can make up to 10 failed attempts per
  instance per 15 minutes. The same holds for the subscription form (10 per IP
  per hour, per instance).
- Subscriber messages and [probe](Probes) jobs are claimed with conditional
  updates, like checks: each is sent or handed out once.
- Each instance keeps its own HTTP clients and scheduler; there is no leader
  election and no cross-instance view in the admin.
