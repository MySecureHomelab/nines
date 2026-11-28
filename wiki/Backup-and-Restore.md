# Backup and restore

nines has two complementary ways to save data:

| Method | Contains | Use it for |
| --- | --- | --- |
| Database dump (`mariadb-dump`) | Everything: configuration, users, history, incidents, audit. | Disaster recovery, upgrades. |
| Configuration export (JSON) | Settings, groups, apps, channels, status pages, on-call schedules. | Copying a set-up to another instance, versioning the configuration. |

Both need the same `SECRET_KEY` to be useful: secrets inside them are encrypted
with it. Store the key separately from the backups.

## Database dump

```bash
docker compose exec -T mariadb \
  mariadb-dump -unines -pnines --single-transaction nines | gzip > nines-$(date +%F).sql.gz

# restore into an empty database
gunzip -c nines-2026-11-28.sql.gz | docker compose exec -T mariadb mariadb -unines -pnines nines
```

## Configuration export

**Admin › Backup › Download**, or:

```bash
curl -s https://status.example.com/api/backup \
  -H "Authorization: Bearer $NINES_TOKEN" -o nines-backup.json
```

The file (`nines_backup: 1`) contains:

| Section | Content |
| --- | --- |
| `settings` | Every instance setting as key/value. |
| `groups` | Name, order, collapsed flag. |
| `apps` | All app fields, the group by name, and `config_encrypted` (the monitor config, still encrypted). |
| `channels` | Name, kind, enabled, all_apps, options (events, severity, escalation, quiet hours, templates), followed apps and groups by name, and `config_encrypted`. |
| `status_pages` | All page settings, selected apps by name, the logo in base64. |
| `oncall_schedules` | Name, rotation, start date, members by email. |

Not included: users, API tokens, check history and aggregates, alerts,
deliveries, incidents, maintenance windows, the audit log,
[integrations](Integrations), [probes](Probes) and the locations of apps
(`local_check`, `probe_ids`, `quorum`), status page [subscribers](Subscribers).
The `subscriptions` flag of a status page is exported but not imported: turn it
on again after an import.

## Import

**Admin › Backup › Import**, or:

```bash
curl -X POST https://status.example.com/api/backup \
  -H "Authorization: Bearer $NINES_TOKEN" -H "Content-Type: application/json" \
  --data-binary @nines-backup.json
# {"created":{"groups":2,"apps":14,"channels":3,"status_pages":1}}
```

Import **merges** into the current configuration and never overwrites:

| Item | Skipped when | Notes |
| --- | --- | --- |
| Group | a group with the same name exists | |
| App | an app with the same name exists | Validated like a new app; an invalid one aborts the whole import. Its group is matched by name. |
| Channel | a channel with the same name exists, or the kind is unknown | Followed apps and groups are matched by name. |
| Status page | a page with the same slug exists | The custom domain is restored unless another page already uses it; the page becomes the default if it was the default in the backup. |
| On-call schedule | a schedule with the same name exists, or the date is invalid | Members are matched by email; unknown emails are dropped. |

Things to know:

- Settings (instance name, retention, reminders, SLA target) are restored: the
  values of the backup replace the current ones, validated like `PUT /api/settings`.
- Everything runs in one transaction: either the whole import applies, or nothing.
- With a different `SECRET_KEY`, encrypted configs cannot be read: imported
  channels have no usable credentials (their deliveries fail until the secrets
  are re-entered), and imported monitors silently fall back to their default
  config (method, headers, authentication, keyword and other options are lost).
- Heartbeat monitors keep their push token (same `SECRET_KEY`), so existing
  jobs keep working.
- Import only creates; to update an existing object, edit it or delete it first.
