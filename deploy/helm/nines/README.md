# nines Helm chart

Self-hosted status pages and uptime monitoring. This chart installs the nines
server with a bundled MariaDB 11 (or an external database), and optionally the
Kubernetes auto-discovery agent, remote probes, and the `NinesMonitor` CRD.

Full documentation: [Helm chart wiki page](https://github.com/MySecureHomelab/nines/wiki/Helm-Chart).

## Install

```bash
helm install nines ./deploy/helm/nines -n nines --create-namespace \
  --set server.adminEmail=you@example.com
kubectl -n nines logs deploy/nines | grep -A1 "Admin account created"
```

`SECRET_KEY` and the MariaDB password are generated on first install and kept
across upgrades (read back with `lookup`). With GitOps tools that only run
`helm template`, set `server.existingSecret` and `mariadb.auth.existingSecret`
instead, or a new key is generated at every sync. Never change `SECRET_KEY`.

## Main values

| Key | Default | Description |
| --- | --- | --- |
| `image.repository` / `image.tag` | `ghcr.io/mysecurehomelab/nines` / appVersion | Image of the server, agent and probes. |
| `server.enabled` | `true` | Server Deployment, Service, Secret. |
| `server.replicaCount` | `1` | Several replicas share the database; PDB when > 1. |
| `server.secretKey` / `server.existingSecret` | generated | `SECRET_KEY` (>= 32 chars). |
| `server.publicUrl` | first Ingress host | `PUBLIC_URL`. |
| `server.adminEmail` | `admin@localhost` | `ADMIN_EMAIL`. |
| `server.allowRegister` | `false` | `ALLOW_REGISTER`. |
| `server.trustProxy` | `true` | `TRUST_PROXY`. |
| `server.cookieSecure` | `true` | `COOKIE_SECURE`. |
| `server.logLevel` | `info` | `RUST_LOG`. |
| `server.metricsToken` | `""` | `METRICS_TOKEN` (>= 16 chars), enables `/metrics`. |
| `server.oidc.*` | | `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`, `OIDC_REDIRECT_URL`, `OIDC_DEFAULT_ROLE`, `OIDC_AUTO_CREATE`, `OIDC_LABEL`. |
| `server.smtp.url` / `server.smtp.from` | `""` | `SMTP_URL` (secret), `SMTP_FROM`. |
| `server.extraEnv` / `server.envFrom` | `[]` | Extra variables and sources. |
| `server.ingress.*` | disabled | `className`, `annotations`, `hosts`, `tls`. |
| `server.metrics.scrapeAnnotations` | `false` | `prometheus.io/*` pod annotations. |
| `mariadb.enabled` | `true` | Bundled MariaDB StatefulSet. |
| `mariadb.auth.*` | `nines` / generated | Database, user, password or `existingSecret`. |
| `mariadb.persistence.*` | `8Gi`, RWO | Data volume. |
| `externalDatabase.url` / `.existingSecret` | `""` | `DATABASE_URL` when `mariadb.enabled=false`. |
| `agent.enabled` | `false` | Kubernetes agent. |
| `agent.token` / `agent.existingSecret` | | nines API token (`NINES_TOKEN`). |
| `agent.source` | `k8s:<release>` | Source name of this cluster. |
| `agent.namespace` | `""` | One namespace only (Role instead of ClusterRole). |
| `agent.url` | in-cluster server | `NINES_URL`. |
| `agent.rbac.readSecrets` | `false` | Read Secrets for `auth-secret` / `authSecretRef`. |
| `probes` | `[]` | `[{name, token \| existingSecret}]`, one Deployment each. |
| `probe.url` | in-cluster server | `NINES_URL` of the probes. |

Every value is commented in [`values.yaml`](values.yaml) and validated by
[`values.schema.json`](values.schema.json).

## Probe-only release

```yaml
server: { enabled: false }
mariadb: { enabled: false }
probe:
  url: https://status.example.com
probes:
  - name: us-east
    existingSecret: nines-probe-us-east   # key NINES_PROBE_TOKEN
```

## Notes

- The server, MariaDB Secrets and the MariaDB volume are kept on
  `helm uninstall`.
- Helm installs `crds/` only on first install. Upgrade the CRD with
  `kubectl apply -f crds/ninesmonitor.yaml`.
