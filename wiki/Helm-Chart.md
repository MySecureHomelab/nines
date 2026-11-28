# Helm chart

The chart in `deploy/helm/nines` installs nines on Kubernetes: the server, a
bundled MariaDB (or an external database), and optionally the
[Kubernetes agent](Auto-Discovery#kubernetes) and remote probes. It has no chart
dependencies.

| Component | Default | Resources |
| --- | --- | --- |
| Server | on | Deployment, Service (port 8080), Secret, optional Ingress, PodDisruptionBudget when `replicaCount > 1` |
| MariaDB 11 | on | StatefulSet (one replica), headless Service, Secret, 8 Gi volume |
| Kubernetes agent | off | Deployment, ServiceAccount, ClusterRole (or Role), Secret |
| Probes | none | one Deployment and Secret per entry of `probes` |
| `NinesMonitor` CRD | always | `crds/ninesmonitor.yaml` |

Every pod runs as non-root with a read-only root file system, no capabilities
and the `RuntimeDefault` seccomp profile (MariaDB runs as its `mysql` user,
999, with a writable file system).

## Install

```bash
git clone https://github.com/MySecureHomelab/nines.git
helm install nines nines/deploy/helm/nines -n nines --create-namespace \
  --set server.adminEmail=you@example.com \
  --set server.ingress.enabled=true \
  --set server.ingress.className=nginx \
  --set 'server.ingress.hosts[0].host=status.example.com' \
  --set 'server.ingress.tls[0].secretName=nines-tls' \
  --set 'server.ingress.tls[0].hosts[0]=status.example.com'
```

`PUBLIC_URL` is derived from the first Ingress host (`https://` when the host is
listed under `tls`); set `server.publicUrl` to override it.

The server waits for MariaDB, applies the migrations and creates the admin.
Its random password is printed **once** in the log:

```bash
kubectl -n nines logs deploy/nines | grep -A1 "Admin account created"
```

Without an Ingress: `kubectl -n nines port-forward svc/nines 8080:8080`, then
open `http://localhost:8080`.

For anything beyond a test, put the values in a file:

```yaml
# values-prod.yaml
server:
  adminEmail: you@example.com
  replicaCount: 2
  metricsToken: ""          # openssl rand -hex 24 to enable /metrics
  smtp:
    url: smtps://user:pass@smtp.example.com:465
    from: "Status <status@example.com>"
  ingress:
    enabled: true
    className: nginx
    annotations:
      cert-manager.io/cluster-issuer: letsencrypt
    hosts:
      - host: status.example.com
        paths: [{ path: /, pathType: Prefix }]
    tls:
      - secretName: nines-tls
        hosts: [status.example.com]
mariadb:
  persistence:
    size: 20Gi
```

```bash
helm upgrade --install nines nines/deploy/helm/nines -n nines -f values-prod.yaml
```

## Secrets

| Secret | Holds | Created |
| --- | --- | --- |
| `<release>-nines` | `SECRET_KEY`, and `DATABASE_URL`, `OIDC_CLIENT_SECRET`, `METRICS_TOKEN`, `SMTP_URL` when set in the values | with the server |
| `<release>-nines-mariadb` | `mariadb-password` | with the bundled MariaDB |
| `<release>-nines-agent` | `NINES_TOKEN` | when `agent.token` is set |
| `<release>-nines-probe-<name>` | `NINES_PROBE_TOKEN` | when `probes[].token` is set |

The release name is used alone when it already contains `nines` (release
`nines` gives `nines`, `nines-mariadb`, ...).

`SECRET_KEY` and the MariaDB password are generated on first install (64 and
32 random characters) and read back from the existing Secret at every upgrade,
so they never change. Both Secrets carry `helm.sh/resource-policy: keep`: they
survive `helm uninstall`, like the MariaDB volume, and a reinstall with the same
release name picks them up again.

> Back up `SECRET_KEY` with your database dumps (see
> [Backup and restore](Backup-and-Restore)). A database restored without it
> loses channel secrets, encrypted monitor configs and TOTP secrets.
>
> ```bash
> kubectl -n nines get secret nines -o jsonpath='{.data.SECRET_KEY}' | base64 -d
> ```

**GitOps (Argo CD, Flux with `helm template`).** Values are read back with
Helm's `lookup`, which returns nothing when the chart is only templated: a new
key would be generated at every sync. Create the Secrets yourself and reference
them:

```bash
kubectl -n nines create secret generic nines-secret-key \
  --from-literal=SECRET_KEY=$(openssl rand -hex 32)
kubectl -n nines create secret generic nines-mariadb \
  --from-literal=mariadb-password=$(openssl rand -hex 16)
```

```yaml
server:
  existingSecret: nines-secret-key      # key: server.existingSecretKey (SECRET_KEY)
mariadb:
  auth:
    existingSecret: nines-mariadb       # key: mariadb.auth.existingSecretKey (mariadb-password)
```

Other secrets (`OIDC_CLIENT_SECRET`, `METRICS_TOKEN`, `SMTP_URL`) can come from
any Secret through `server.envFrom`:

```yaml
server:
  envFrom:
    - secretRef: { name: nines-extra }
```

The MariaDB password goes into `DATABASE_URL`: use URL-safe characters only
(letters, digits, `.`, `_`, `~`, `-`).

## Database

**Bundled MariaDB** (`mariadb.enabled: true`, default): one StatefulSet replica
of `mariadb:11` with a random root password, the `nines` database and user, and
a `ReadWriteOnce` volume (`mariadb.persistence`). It suits a single cluster; for
high availability use a managed or replicated database.

**External database**: disable MariaDB and give the URL, inline or from a
Secret:

```yaml
mariadb:
  enabled: false
externalDatabase:
  url: mysql://nines:pass@db.example.com:3306/nines
  # or:
  # existingSecret: nines-db
  # existingSecretKey: DATABASE_URL
```

## Configuration

Each value maps to a variable of [Installation](Installation#environment-variables):

| Value | Variable | Default |
| --- | --- | --- |
| `server.secretKey` / `server.existingSecret` | `SECRET_KEY` | generated |
| `server.publicUrl` | `PUBLIC_URL` | first Ingress host |
| `server.adminEmail` | `ADMIN_EMAIL` | `admin@localhost` |
| `server.allowRegister` | `ALLOW_REGISTER` | `false` |
| `server.trustProxy` | `TRUST_PROXY` | `true` (behind the Ingress controller) |
| `server.cookieSecure` | `COOKIE_SECURE` | `true` |
| `server.logLevel` | `RUST_LOG` | `info` |
| `server.metricsToken` | `METRICS_TOKEN` | empty (disabled) |
| `server.oidc.issuer`, `.clientId`, `.clientSecret`, `.redirectUrl`, `.defaultRole`, `.autoCreate`, `.label` | `OIDC_*` | see [Authentication](Authentication#single-sign-on-oidc) |
| `server.smtp.url`, `server.smtp.from` | `SMTP_URL`, `SMTP_FROM` | empty |

`server.extraEnv` adds variables, `server.envFrom` adds whole Secrets or
ConfigMaps. Pod scheduling (`nodeSelector`, `tolerations`, `affinity`,
`topologySpreadConstraints`), resources, security contexts and probes are
under `server.*`, `mariadb.*`, `agent.*` and `probe.*`. The full list with
comments is in `values.yaml`; `values.schema.json` rejects invalid values at
install time.

Set `TRUST_PROXY` to `false` (`server.trustProxy: false`) if the Service is
exposed directly (`LoadBalancer`, `NodePort`) without a proxy.

### Several replicas

`server.replicaCount: 2` runs two servers on the same database; a
PodDisruptionBudget keeps `server.pdb.minAvailable` (1) running during node
drains. Read [Multi-instance](Multi-Instance) for how work is shared and its
limits. On upgrades the first new pod applies the migrations; the others skip
them.

### Metrics

With `server.metricsToken` set, `/metrics` requires
`Authorization: Bearer <token>` (see [Metrics](Metrics)).
`server.metrics.scrapeAnnotations: true` adds the `prometheus.io/*` annotations
to the pods; your Prometheus pod scrape job must send the token.

### Ping monitors

Pods run without `CAP_NET_RAW`. The server and probe pods set the
`net.ipv4.ping_group_range` sysctl (allowed by default since Kubernetes 1.18) so
[ping monitors](Monitors#ping) open unprivileged ICMP sockets. Remove it from
`server.podSecurityContext.sysctls` if your policy forbids sysctls; ping checks
will then fail.

## Kubernetes agent

The agent syncs the monitors declared in `nines.io/*` annotations and in
`NinesMonitor` resources (see [Auto-discovery](Auto-Discovery#kubernetes)).

1. In nines, create an API token: **Account → API tokens**, scope write, editor
   role.
2. Enable the agent:

```yaml
agent:
  enabled: true
  token: nines_...              # or existingSecret: nines-agent (key NINES_TOKEN)
  # source: k8s:prod            # default k8s:<release name>
  # interval: 60
  # namespace: shop             # one namespace only, with a Role instead of a ClusterRole
  # url: https://status.example.com   # default: the server of this release
```

| Permission | Resources |
| --- | --- |
| `get`, `list` | `ingresses` (networking.k8s.io), `httproutes` (gateway.networking.k8s.io), `services`, `ninesmonitors` (nines.io) |
| `get`, `patch`, `update` | `ninesmonitors/status` |
| `get` | `secrets`, only with `agent.rbac.readSecrets: true` |

`nines.io/auth-secret` annotations and `authSecretRef` need
`agent.rbac.readSecrets`. Cluster-wide, it grants read access to every Secret:
prefer `agent.namespace`, or set `agent.rbac.create: false` and bind your own
namespaced Roles to the agent's ServiceAccount (`agent.serviceAccount.name`).

The agent can also run alone in a cluster that has no server:

```yaml
server: { enabled: false }
mariadb: { enabled: false }
agent:
  enabled: true
  url: https://status.example.com
  existingSecret: nines-agent
```

## NinesMonitor

The chart installs the `NinesMonitor` CRD (`nines.io/v1alpha1`, short name
`nm`). Without Helm: `kubectl apply -f deploy/kubernetes/crds/ninesmonitor.yaml`.

```yaml
apiVersion: nines.io/v1alpha1
kind: NinesMonitor
metadata:
  name: shop-api
  namespace: shop
spec:
  name: Shop API              # default: metadata.name
  type: http                  # http, tls, tcp, ping, dns, heartbeat
  target: https://shop.example.com/health
  group: Production
  interval: 30
  degradedMs: 800
  public: true
  config:
    json_path: $.status
    json_expected: ok
  authSecretRef: { name: shop-health-token, key: token }
```

The fields are those of the [annotations](Auto-Discovery#fields) in camelCase
(`degradedMs`, `alertAfter`, `expectedStatus`, `publicName`, `autoIncident`);
`config` takes the type options of [Monitors](Monitors). The agent writes the
result of each sync in the status:

```bash
kubectl get nm -A
```

```
NAMESPACE   NAME       TYPE   TARGET                            APP   STATE    AGE
shop        shop-api   http   https://shop.example.com/health   42    synced   3m
```

`STATE` is `synced` or `error`, with the reason in `.status.message` (see
[Auto-discovery](Auto-Discovery#ninesmonitor-resources)). As with annotations,
deleting a `NinesMonitor` does not delete the monitor in nines.
More examples: `deploy/kubernetes/examples/ninesmonitor.yaml`.

Helm installs CRDs on the first install only and never upgrades or deletes
them. After a chart upgrade that changes the CRD, apply it yourself:

```bash
kubectl apply -f deploy/helm/nines/crds/ninesmonitor.yaml
```

## Probes

A [probe](Probes) runs checks for the server from another network or region,
and reports the results back. Create the probe in nines first: **Admin ›
Probes**, type a name, **Create probe**. The `nprobe_...` token is shown
**once**; copy it, then add one entry per region:

```yaml
probes:
  - name: eu-west               # lowercase letters, digits and dashes
    token: nprobe_...           # or existingSecret (key NINES_PROBE_TOKEN)
```

The entry `name` only names the Kubernetes resources; the token decides which
probe of nines it is. Use the same name in both places to keep them easy to
match. Each entry creates a Deployment `<release>-nines-probe-<name>` running
`nines-server probe` with `NINES_URL` and `NINES_PROBE_TOKEN`. `NINES_URL` is
the in-cluster Service of the release when the server is enabled, otherwise
`probe.url` (required). An entry can override `url`, `replicaCount`,
`resources`, `nodeSelector`, `tolerations` and `affinity`; the defaults are
under `probe`. Then pick the probe in the **Locations** of each app.

Probes are usually installed in other clusters. Install the chart there with
only the probes:

```yaml
# values-probe.yaml
server:
  enabled: false
mariadb:
  enabled: false
probe:
  url: https://status.example.com
probes:
  - name: us-east
    existingSecret: nines-probe-us-east
```

```bash
kubectl create namespace nines
kubectl -n nines create secret generic nines-probe-us-east --from-literal=NINES_PROBE_TOKEN=...
helm install nines-probe nines/deploy/helm/nines -n nines -f values-probe.yaml
```

## Upgrading

Read the [changelog](https://github.com/MySecureHomelab/nines/blob/main/CHANGELOG.md),
take a database dump (see [Backup and restore](Backup-and-Restore)), then:

```bash
git -C nines pull
helm upgrade nines nines/deploy/helm/nines -n nines -f values-prod.yaml
```

The image tag follows the chart's `appVersion`; pin another with `image.tag`.
Migrations run when the new pods start.

## Uninstalling

```bash
helm uninstall nines -n nines
```

The server and MariaDB Secrets, the MariaDB volume and the CRD are kept. Delete
them only when the data is no longer needed:

```bash
kubectl -n nines delete secret nines nines-mariadb
kubectl -n nines delete pvc data-nines-mariadb-0
kubectl delete crd ninesmonitors.nines.io   # also deletes every NinesMonitor
```
