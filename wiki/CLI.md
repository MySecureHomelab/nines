# CLI

`nines` is the command-line client of the [API](API). It talks to an instance
with a personal API token, so it can run from a laptop, a CI job or inside the
server container. Use a token of an **admin** account to have every command
available: backup, users and settings are admin-only (see
[Users and roles](Users-and-Roles)).

## Install

From source (Rust toolchain required):

```bash
cargo install --path crates/nines-cli     # installs the `nines` binary
```

The Docker image ships it next to the server:

```bash
docker compose exec -e NINES_URL=http://127.0.0.1:8080 -e NINES_TOKEN=nines_... server nines status
```

## Sign in

Create a token in **Account → API tokens** (scope `write` for commands that
change something), then:

```bash
nines login https://status.example.com       # prompts for the token, hidden
echo "$NINES_TOKEN" | nines login https://status.example.com   # non-interactive
nines whoami
nines logout
```

`login` checks the token against `GET /api/auth/me` and saves the URL and token
to `$XDG_CONFIG_HOME/nines/config.json` (default `~/.config/nines/config.json`),
readable by its owner only (mode `0600`). It warns when the token does not
belong to an admin.

Each run takes the URL and token from, in order: `--url` / `--token`, the
`NINES_URL` / `NINES_TOKEN` environment variables, then the saved login.

## Commands

| Command | What it does |
| --- | --- |
| `nines status` | Every app with its type, status and last check, then a summary. Exits with `1` when an enabled app is down. |
| `nines apps list [--group ID]` | List apps. |
| `nines apps get ID` | One app, with its type options (`config`; secrets masked). |
| `nines apps create --name N [--type T] [--target X] [options]` | Create an app. Options: `--group`, `--interval`, `--timeout`, `--retries`, `--degraded-ms`, `--config JSON`, `--private`. Prints the push URL of a heartbeat. |
| `nines apps pause ID` / `resume ID` | Stop or restart monitoring. |
| `nines apps delete ID` | Delete an app and its history. |
| `nines apps checks ID [--limit N]` | Latest checks (default 20). |
| `nines incidents list [--state all\|open\|resolved]` | List incidents. |
| `nines incidents get ID` | One incident with its affected apps and timeline. |
| `nines incidents declare --title T --message M [--severity S] [--app ID]... [--private]` | Declare an incident (severity `medium` by default). |
| `nines incidents update ID --status S --message M` | Post an update: `investigating`, `identified`, `monitoring` or `resolved`. |
| `nines incidents resolve ID [--message M]` | Resolve an incident. |
| `nines alerts list [--state active\|resolved\|all]` | List alerts (active by default). |
| `nines alerts ack ID` | Acknowledge an alert: stops escalation and reminders. |
| `nines backup export [-o FILE]` | Export the configuration (stdout by default). |
| `nines backup import FILE` | Import a backup (creates what does not exist). |
| `nines agent docker [--source S] [--interval N] [--once]` | Sync monitors declared in Docker labels, see [Auto-discovery](Auto-Discovery). |
| `nines agent kubernetes [--source S] [--namespace NS] [--api-server URL] [--once]` | Sync monitors declared in Kubernetes annotations and [`NinesMonitor` resources](Auto-Discovery#ninesmonitor-resources), and write each `NinesMonitor`'s `status` (app id, `synced` or `error`). |
| `nines api METHOD PATH [-d DATA]` | Raw call to any endpoint; prints the JSON response. |

Add `--json` to any command to print the raw API response instead of a table,
for scripts and `jq`.

### Raw API calls

`nines api` covers every route of the API, including the ones without a
dedicated command (channels, maintenance, on-call, users, tokens, settings,
reports, integrations, probes, subscribers, check now). A path without a leading `/` is relative to `/api/`. The body is a
JSON string, `@file` to read a file, or `-` for stdin.

```bash
nines api GET settings
nines api GET "reports/sla?month=2026-11"
nines api PATCH apps/3 -d '{"degraded_ms": 800}'
nines api POST maintenances -d @maintenance.json
nines api POST apps/3/check                      # run a check now
nines api POST probes -d '{"name": "eu-west"}'   # prints the probe token once
nines api GET /health
```

## Examples

```bash
# Monitor a database port, retry once before counting a failure
nines apps create --name "Database" --type tcp --target db.internal:5432 --retries 1

# Heartbeat for a cron job; the push URL is printed
nines apps create --name "Nightly backup" --type heartbeat --interval 86400 \
  --config '{"grace_seconds": 1800}'

# HTTP check with a JSON assertion
nines apps create --name "API" --target https://api.example.com/health \
  --config '{"json_path": "$.status", "json_expected": "ok"}' --degraded-ms 800

# Incident lifecycle
nines incidents declare --title "Search is slow" --severity medium \
  --message "We are investigating." --app 3
nines incidents update 12 --status identified --message "A bad index was found."
nines incidents resolve 12

# Gate a deployment on the platform being healthy
nines status > /dev/null || { echo "something is down"; exit 1; }

# Nightly configuration backup
nines backup export -o "nines-$(date +%F).json"
```

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success. |
| `1` | `nines status` only: at least one enabled app is down. |
| `2` | Error: not logged in, network failure, invalid input, or an API error (the message shows the HTTP status and the error text). |
