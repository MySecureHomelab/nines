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

> The check runs from the nines server, not from the agent. The target must be
> reachable from the server: a public URL, an Ingress host, or an internal DNS
> name the server can resolve.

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
hold URLs or JSON) use the `nines.io/` prefix and the same fields as Docker:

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
HTTPRoutes and Services, and a one-replica Deployment running as non-root with
a read-only file system. Change `--source k8s:my-cluster` to the cluster name.

Outside the cluster, for testing, run it against `kubectl proxy`:

```bash
kubectl proxy &
nines agent kubernetes --api-server http://127.0.0.1:8001 --source k8s:dev --once
```

`--namespace` limits it to one namespace. HTTPRoutes are skipped when the
Gateway API is not installed.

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
per-monitor `errors` (an invalid monitor does not block the others), and
`missing`: monitors of this source that are no longer declared, with their
`last_seen_at`. They are not deleted. In the admin, declared apps show
"managed by <source>" and the last time they were declared.
