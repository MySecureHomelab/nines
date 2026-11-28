# On-call

An on-call schedule is an ordered list of users who take turns for a fixed
number of days. nines does not page people by itself: it adds the current
on-call members to every notification, so the channel message says who is
responsible.

## Fields

| Field | Rules |
| --- | --- |
| `name` | 1 to 128 characters, unique. |
| `rotation_days` | 1 to 90. Length of one shift. |
| `starts_on` | Date (`YYYY-MM-DD`) when the first member's first shift starts. |
| `member_ids` | User ids, in rotation order. The same user may appear more than once. |

## Who is on call

For today's UTC date:

```
index = floor(days since starts_on / rotation_days) mod number_of_members
```

Before `starts_on`, the first member is on call. A schedule without members has
nobody on call. Shifts change at 00:00 UTC.

Example: `rotation_days: 7`, `starts_on: 2026-12-07`, members Alice, Bob, Carol.
Alice covers 7 to 13 December, Bob 14 to 20, Carol 21 to 27, then Alice again.

The admin page and `GET /api/oncall` show, for each schedule, the current member
(`on_call`) and the next one (`next`).

## In notifications

At the moment an alert or incident event is queued, nines collects the current
member of every schedule:

```
On call: alice@example.com (Primary), dave@example.com (Database)
```

This line is appended to every alert, reminder and incident notification, and is
available as `{{on_call}}` in [templates](Notification-Channels#templates) and as
`on_call` in the [webhook payload](Notification-Channels#webhook-payload). It is
computed per event, not per app: every schedule is included in every
notification.

## API

```bash
curl -X POST https://status.example.com/api/oncall \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{"name":"Primary","rotation_days":7,"starts_on":"2026-12-07","member_ids":[2,5,7]}'
```

| Call | Role |
| --- | --- |
| `GET /api/oncall` | viewer |
| `POST /api/oncall` (returns `{"id": ...}`) | editor |
| `PUT /api/oncall/{id}` (full replacement, returns `204`, `404` for an unknown id) | editor |
| `DELETE /api/oncall/{id}` | editor |

In the list, `members` is an array of `[user_id, email]` pairs. Deleting a user
removes them from every schedule.
