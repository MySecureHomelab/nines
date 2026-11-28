# Auto-discovery

Declare monitors where services are deployed: in Docker labels or Kubernetes
annotations. A small agent reads them and syncs nines through `POST /api/sync`.

**Agents only add and update.** When a container, Ingress or Service disappears,
its monitor is kept and keeps being checked: if the resource was removed by
mistake, the monitor goes down and alerts. Delete the monitor in nines (admin or
API) when the removal was intended.

```
[Docker host]  nines agent docker      ─┐
[Cluster]      nines agent kubernetes  ─┼─ POST /api/sync ──► nines server
[Other host]   nines agent docker      ─┘
```

Each agent has a **source** (`docker:host-1`, `k8s:prod`). Monitors are matched
by source and a stable external id, so renaming a monitor does not create a new
one, and several agents can feed one server.

> The check runs from the nines server (and the [probes](Probes) chosen for the
> app in the admin), not from the agent. The target must be reachable from
> there: a public URL, an Ingress host, or an internal DNS name the server can
> resolve. Sync does not change the locations of an app.

## Docker

### Labels

Add `nines.enable=true` and the monitor fields to the container:

```yaml
services:
  api:
    image: acme/api
    labels:
      nines.enable: "true"
      nines.name: "Public API"
      nines.group: "Production"
      nines.type: "http"
      nines.target: "https://api.example.com/health"
      nines.interval: "30"
      nines.retries: "1"
      nines.config.json_path: "$.status"
      nines.config.json_expected: "ok"
      # A second monitor on the same container
      nines.monitors.db.type: "tcp"
      nines.monitors.db.target: "db.internal:5432"
      # A heartbeat for a job run by this container
      nines.monitors.backup.type: "heartbeat"
      nines.monitors.backup.interval: "86400"
      nines.monitors.backup.config.grace_seconds: "1800"
```

The base monitor exists when the labels give a `target` (or a `type`, for a
heartbeat). Named monitors (`nines.monitors.<key>.*`) inherit `group`,
`interval`, `timeout`, `retries`, `degraded-ms`, `alert-after`, `public` and
`auto-incident` from the base labels; their name defaults to
`<service> <key>`.

The external id is `<compose project>/<compose service>/<key>`, or
`<container name>/<key>` outside Compose. Replicas of one service share it and
produce one monitor.

### Secrets

Labels are visible to anyone who can run `docker inspect`. For HTTP auth, put
the secret in the agent's environment and reference the variable:

```yaml
      nines.config.auth: "bearer"
      nines.auth-secret-env: "API_HEALTH_TOKEN"   # read from the agent's environment
```

### Running the agent

```bash
NINES_URL=https://status.example.com NINES_TOKEN=nines_... \
  docker compose -f deploy/docker/compose.agent.yml up -d
```

Or directly: `nines agent docker --source docker:host-1`. It reads
`DOCKER_HOST` (default `unix:///var/run/docker.sock`); `tcp://` endpoints work
with a socket proxy that only allows container listing.

## Kubernetes

### Annotations

Annotations (not labels: label values are limited to 63 characters and cannot
hold URLs or JSON) use the `nines.io/` prefix and the same fields as Docker.
[NinesMonitor resources](#ninesmonitor-resources) are the alternative when a
monitor does not belong to one Ingress or Service.

```yaml
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: shop
  annotations:
    nines.io/enabled: "true"
    nines.io/group: "Production"
    nines.io/config: '{"keyword": "ok"}'
    nines.io/degraded-ms: "800"
spec:
  tls: [{ hosts: [shop.example.com] }]
  rules:
    - host: shop.example.com
      http:
        paths: [{ path: /health, pathType: Prefix, backend: { service: { name: shop, port: { number: 80 } } } }]
```

| Resource | Default check | Default target |
| --- | --- | --- |
| Ingress | `http` | `https://<host><path>` of the first rule (`http://` when the host has no `tls` block) |
| HTTPRoute (Gateway API) | `http` | `https://<first hostname>/` |
| Service | `tcp` | load balancer address if any, else `<name>.<namespace>.svc.cluster.local`, first port |

Any field overrides the default (`nines.io/target`, `nines.io/type`, ...).
Named monitors work as with Docker: `nines.io/monitors.<key>.type`, etc. The
external id is `<namespace>/<kind>/<name>/<key>`, the default name the
resource name.

HTTP auth secrets come from a Kubernetes Secret in the same namespace:
`nines.io/auth-secret: <secret>/<key>`. This needs the commented `secrets` rule
of the RBAC manifest; prefer a namespaced Role.

### Running the agent

```bash
kubectl create namespace nines
kubectl -n nines create secret generic nines-agent \
  --from-literal=NINES_URL=https://status.example.com --from-literal=NINES_TOKEN=nines_...
kubectl apply -f deploy/kubernetes/nines-agent.yaml
```

The manifest creates a ServiceAccount with read-only access to Ingresses,
HTTPRoutes, Services and `NinesMonitor` resources (plus write access to their
`status`), and a one-replica Deployment running as non-root with a read-only
file system. Change `--source k8s:my-cluster` to the cluster name. The
[Helm chart](Helm-Chart#kubernetes-agent) installs the same agent with
`agent.enabled: true`.

Outside the cluster, for testing, run it against `kubectl proxy`:

```bash
kubectl proxy &
nines agent kubernetes --api-server http://127.0.0.1:8001 --source k8s:dev --once
```

`--namespace` limits it to one namespace. HTTPRoutes are skipped when the
Gateway API is not installed, `NinesMonitor` resources when their CRD is not.

### NinesMonitor resources

A `NinesMonitor` (`nines.io/v1alpha1`, short name `nm`) declares one monitor as
a Kubernetes resource of its own, instead of annotations on an Ingress or a
Service. Install the CRD once (the [Helm chart](Helm-Chart#ninesmonitor) does
it):

```bash
kubectl apply -f deploy/kubernetes/crds/ninesmonitor.yaml
```

```yaml
apiVersion: nines.io/v1alpha1
kind: NinesMonitor
metadata:
  name: shop-api
  namespace: shop
spec:
  name: Shop API
  type: http
  target: https://shop.example.com/health
  group: Production
  interval: 30
  degradedMs: 800
  alertAfter: 2
  public: true
  config:
    json_path: $.status
    json_expected: ok
    auth: bearer
  authSecretRef:
    name: shop-health-token
    key: token
```

More examples (TCP, heartbeat) are in `deploy/kubernetes/examples/ninesmonitor.yaml`.

| `spec` field | Monitor field | Notes |
| --- | --- | --- |
| `name` | `name` | Default: `metadata.name`. |
| `type` | `check_type` | `http` (default), `tls`, `tcp`, `ping`, `dns`, `heartbeat`. |
| `target` | `target` | Not used by heartbeat. |
| `group` | `group` | Created when missing. |
| `interval`, `timeout` | `interval_seconds`, `timeout_seconds` | Seconds. |
| `retries`, `degradedMs`, `alertAfter`, `expectedStatus` | `retries`, `degraded_ms`, `alert_after`, `expected_status` | |
| `public`, `publicName`, `description` | `public`, `public_name`, `description` | |
| `autoIncident` | `auto_incident` | `off`, `low`, `medium`, `high`, `critical`. |
| `config` | `config` | Type options of [Monitors](Monitors), with their API names (`json_path`, `ignore_tls`, `record_type`, `grace_seconds`...). |
| `authSecretRef` | `config.auth_secret` | `{name, key}` of a Secret in the resource's namespace; read by the agent (needs the `secrets` rule). |

The CRD schema validates the ranges (`interval` 10 to 86400, `timeout` 1 to
60, ...) when the resource is applied. As everywhere in auto-discovery, fields
left out keep their value in nines, and the agent only adds and updates:
deleting a `NinesMonitor` keeps its monitor.

The external id is `<namespace>/ninesmonitor/<name>/default`.

After each sync, the agent writes the result in the resource's `status`
subresource:

| `status` field | Value |
| --- | --- |
| `appId` | Id of the monitor in nines. |
| `state` | `synced`, or `error` when the resource could not be read (for example a missing Secret) or the server rejected the monitor. |
| `message` | The error, empty when synced. |
| `observedGeneration` | `metadata.generation` of the synced spec. |
| `lastSyncedAt` | Time of the status write (RFC 3339, UTC). |

The status is written only when it changes (state, message, app id or
generation), not at every sync, so a stable resource is not rewritten every
minute. `kubectl get nm -A` shows the app id and the state.

## Fields

The same field names work in both prefixes (`nines.` for Docker, `nines.io/`
for Kubernetes):

| Field | Meaning |
| --- | --- |
| `enable` / `enabled` | `true` to declare monitors (Docker filters on `nines.enable`). |
| `name` | Monitor name. |
| `type` | `http`, `tls`, `tcp`, `ping`, `dns` or `heartbeat`. |
| `target` | URL, `host:port`, host or domain name, as in [Monitors](Monitors). |
| `group` | Group name; created when missing. |
| `interval`, `timeout` | Seconds. |
| `retries`, `degraded-ms`, `alert-after`, `expected-status` | As in [Monitors](Monitors). |
| `public`, `public-name`, `description` | Status page visibility and texts. |
| `auto-incident` | `off`, `low`, `medium`, `high` or `critical`. |
| `config` | Type options as a JSON object. |
| `config.<option>` | One type option, e.g. `config.keyword`, `config.ignore_tls`, `config.record_type`. |
| `auth-secret-env` (Docker) / `auth-secret` (Kubernetes) | Secret for HTTP auth, read by the agent. |

Fields that are not declared keep their current value in nines (or the default
when the monitor is created), so settings such as `alert-after` or
`auto-incident` can also be tuned in the admin. Fields that are declared are
written back at every sync. Pausing a declared monitor in the admin is kept.

## Sync API

`POST /api/sync` (editor role) takes the full list of what one source declares:

```json
{
  "source": "docker:host-1",
  "monitors": [
    { "external_id": "shop/api/default", "name": "Public API", "check_type": "http",
      "target": "https://api.example.com/health", "group": "Production",
      "interval_seconds": 30, "config": { "json_path": "$.status", "json_expected": "ok" } }
  ]
}
```

The response lists what was `created` and `updated`, the `unchanged` count,
per-monitor `errors` (an invalid monitor does not block the others),
`missing`: monitors of this source that are no longer declared, with their
`last_seen_at` (they are not deleted), and `ids`: the app id of every monitor
synced without error, by external id. The Kubernetes agent uses `ids` to write
`status.appId` of `NinesMonitor` resources.

```json
{
  "source": "k8s:prod",
  "created": [{ "id": 42, "external_id": "shop/ninesmonitor/shop-api/default" }],
  "updated": [],
  "unchanged": 3,
  "errors": [],
  "missing": [],
  "ids": { "shop/ninesmonitor/shop-api/default": 42, "shop/ingress/shop/default": 7 }
}
``` In the admin, declared apps show
"managed by <source>" and the last time they were declared.
