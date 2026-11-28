# Probes

A probe runs checks from another region or network and reports the results to
the server. An app can be checked from several **locations** (the server and
any number of probes); it is down only when a quorum of them sees it down. A
failure seen from fewer locations is shown as degraded, with the locations that
see it.

```
[eu-west]  nines-server probe ─┐  GET  /api/probe/jobs
[us-east]  nines-server probe ─┼─ POST /api/probe/results ──► nines server ──► quorum ──► check
                               │                               (location "server")
```

A probe is the same binary as the server, started as `nines-server probe`. It
needs no database and no `SECRET_KEY`, only the server URL and its token.

## Creating a probe

Admins open **Admin › Probes**, type a name and click **Create probe**.

| Name rules | |
| --- | --- |
| Characters | 1 to 64: letters, digits, `-` and `_`; stored in lower case (`EU-West` becomes `eu-west`). |
| Unique | Two probes cannot share a name. |
| Reserved | `server` names the nines server itself. |

The page then shows the probe token, `nprobe_` followed by 48 hex characters.
**It is shown once**: the server keeps only its hash. Lost tokens cannot be
recovered: delete the probe and create it again. The same page prints a
`docker run` command with the URL and the token filled in.

With the API (admin): `POST /api/probes` with `{"name": "eu-west"}` returns
`201 {"id": 2, "token": "nprobe_..."}`.

## Running a probe

| Variable | Meaning |
| --- | --- |
| `NINES_URL` | URL of the nines server, e.g. `https://status.example.com`. Use HTTPS: monitor configs, secrets included, travel to the probe. |
| `NINES_PROBE_TOKEN` | The `nprobe_...` token. |
| `RUST_LOG` | Log filter, `info` by default. |

Docker:

```bash
docker run -d --name nines-probe-eu-west --restart unless-stopped \
  -e NINES_URL=https://status.example.com \
  -e NINES_PROBE_TOKEN=nprobe_... \
  ghcr.io/mysecurehomelab/nines nines-server probe
```

Kubernetes, with the [Helm chart](Helm-Chart#probes):

```yaml
probes:
  - name: eu-west
    existingSecret: nines-probe-eu-west   # key NINES_PROBE_TOKEN
```

The probe polls `GET /api/probe/jobs` every 2 seconds, runs the checks that
are due (up to 50 per poll, in parallel, with the app's `retries`), and sends
the results in one `POST /api/probe/results`. It sends its version in an
`X-Nines-Version` header. When the server refuses the token, it logs
`the server refused the probe token` and waits 30 seconds. [Ping
monitors](Monitors#ping) need the same ICMP permissions as on the server (see
[Installation](Installation#ping-monitors-in-containers)).

**Admin › Probes** lists each probe with its state (**Online** when seen in the
last minute, **Offline**, or **Never connected**), the number of apps it
checks, its version and when it was last seen.

## Choosing the locations of an app

When at least one probe exists, the app form has a **Locations** section for
HTTP, TLS, TCP, ping and DNS apps:

- **Server**: the nines server checks the app itself (on by default);
- one box per probe;
- **Down when**: *a majority of locations fail* (default), *any location fails*,
  or *N locations fail*.

At least one location is required. Heartbeats have no locations: pushes reach
the server.

The same settings in the API (`POST /api/apps`, `PATCH /api/apps/{id}`):

| Field | Default | Meaning |
| --- | --- | --- |
| `local_check` | `true` | The server checks the app. |
| `probe_ids` | `[]` | Probes that check the app. Unknown ids are ignored. `GET /api/apps/{id}` returns the current list. |
| `quorum` | `0` | Locations that must see the app down for it to be down: `0` = majority, `1` to `10` = that many (capped to the number of locations reporting). |

```bash
curl -s -X PATCH "$NINES/api/apps/3" -H "Authorization: Bearer $NINES_TOKEN" \
  -H "Content-Type: application/json" -d '{"local_check": true, "probe_ids": [1, 2], "quorum": 2}'
```

Each location has its own schedule and checks the app every
`interval_seconds`.

## Quorum

Each location's latest result is kept. When a result arrives, it is combined
with the latest **fresh** results of the app's other locations: results older
than `3 × interval_seconds + 60` seconds do not vote, so a probe that stops
reporting does not hold an app up or down.

| Fresh results | Combined status | Message |
| --- | --- | --- |
| at least the quorum are `down` | `down` | `down from eu-west, us-east (2/3)` |
| some `down`, fewer than the quorum | `degraded` | `down from eu-west only (1/3, quorum 2)` |
| none `down`, some `degraded` | `degraded` | `degraded from us-east` |
| all `up` | `up` | |

The quorum is the majority of the fresh results (2 of 3, 3 of 4) when
`quorum` is `0`, else `quorum`, capped to the number of fresh results.

The combined result is what nines records: it is the check written to the
history, the app status, the uptime, the SLA and what alerting counts. nines
records one combined check per interval, plus one each time the combined
status changes, however many locations report: [failure
tolerance](Status-and-Uptime#failure-tolerance) (`alert_after`) counts
intervals, as with a single location. The HTTP status and latency of a check
are those of the location that just reported.

Heartbeats are pushed, not checked: they ignore locations and stay on the
server. **Check now** on an app checked by probes only runs from the server
and shows the result without recording it (the server does not vote).

An app checked from the server only behaves exactly as before: no quorum.

The app page shows a **Locations** table with the latest result of each
location: result, HTTP status, response time, detail and time.

## Deleting a probe

Deleting a probe (**Admin › Probes**, or `DELETE /api/probes/{id}`) removes its
results. Apps that were checked only by this probe are switched back to the
server, so they keep being checked. Removing a location from an app also
forgets that location's last result.

## Security

- The token is stored as a SHA-256 hash and only accepted on
  `/api/probe/jobs` and `/api/probe/results`. It gives no access to the rest of
  the API.
- A probe only receives the apps assigned to it, and results for other apps are
  ignored.
- Jobs include the full monitor config, HTTP auth secrets included, in clear:
  run probes on hosts you trust, and reach the server over HTTPS.

Probes and app locations are not part of the
[configuration export](Backup-and-Restore); a database dump keeps them.

## API

| Call | Credential | Result |
| --- | --- | --- |
| `GET /api/probes` | admin | Probes with `id`, `name`, `version`, `last_seen_at`, `created_at`, `apps`, `online`. |
| `POST /api/probes` | admin | `201 {"id", "token"}`; the token is shown once. |
| `DELETE /api/probes/{id}` | admin | `204`, or `404`. |
| `GET /api/probe/jobs` | probe token | Due checks of this probe, claimed. |
| `POST /api/probe/results` | probe token | `{"recorded": n}`. |

The probe endpoints are described in the OpenAPI file for completeness; the
probe binary is their only intended client.
