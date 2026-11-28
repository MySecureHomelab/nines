# Users and roles

## Roles

Roles are ordered: `member` < `viewer` < `editor` < `admin`. Each role has every
right of the roles below it.

| Role | Intended for | Can |
| --- | --- | --- |
| `member` | Public sign-ups (`ALLOW_REGISTER`) | Sign in, manage their own account (password, 2FA). No access to the admin or the data API. |
| `viewer` | Read-only staff, dashboards | Read everything in the admin and the API except users, audit log, backup and instance settings edits: apps, checks, groups, alerts, deliveries, channels (secrets masked), incidents, maintenance, on-call, SLA reports, settings. Create `read` API tokens. |
| `editor` | Operators | Everything a viewer can, plus: create, edit, pause and delete apps and groups; acknowledge alerts; retry deliveries; declare, update and delete incidents; manage maintenance windows and on-call schedules; reorder status page content; create `write` API tokens; see heartbeat push tokens. |
| `admin` | Instance owners | Everything, plus: notification channels (create, edit, test, delete), status pages, users and roles, 2FA reset, audit log, backup export and import, instance settings. |

The minimum role of every API operation is listed in [API](API#roles) and in the
OpenAPI file (`x-min-role`).

## The first admin

At start-up, if no user has the `admin` role, nines creates one with the email in
`ADMIN_EMAIL` (default `admin@localhost`) and a random 36-character password,
written once to the log. See [Installation](Installation#first-sign-in).

## Managing users

In **Admin › Users** or with the API (admin):

```bash
# create: a random 24-character password is returned once
curl -X POST https://status.example.com/api/users \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{"email":"bob@example.com","role":"editor"}'
# {"id":5,"password":"8c0e2b..."}

# change role
curl -X PATCH https://status.example.com/api/users/5 \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  -d '{"role":"viewer"}'
```

Rules:

- Emails are trimmed, lower-cased and unique.
- Changing a role signs the user out everywhere (sessions are deleted). Their API
  tokens are kept and act with the new role.
- The last admin cannot be demoted or deleted.
- You cannot delete your own account.
- Deleting a user deletes their sessions, API tokens and on-call memberships.
  Their audit entries, incident updates and acknowledgements remain, without the
  link to the account.
- Admins can reset another user's 2FA from **Admin › Users**.

The user list shows whether 2FA is on and whether the account is linked to SSO.

## Public registration

With `ALLOW_REGISTER=true`, `/register` and `POST /api/auth/register` let anyone
create an account with an email and a password (12 to 256 characters). Such
accounts are always `member`; an admin can promote them.

```bash
curl -X POST https://status.example.com/api/auth/register \
  -H "Content-Type: application/json" \
  -d '{"email":"jane@example.com","password":"correct horse battery"}'
```
