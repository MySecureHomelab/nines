# nines

Self-hosted status & uptime monitoring.

## Dev

```bash
docker compose up -d --build        # mariadb + server sur http://localhost:8080
```

Ou serveur en local :

```bash
docker compose up -d mariadb
cp .env.example .env && set -a && . ./.env && set +a && cargo run -p nines-server
```

Migrations : `crates/nines-server/migrations/NNNN_nom.sql`, embarquées au build et jouées au démarrage.

## Moniteurs

| Type | Cible | Options |
|---|---|---|
| `http` | URL | méthode, en-têtes, body, auth Basic/Bearer, codes acceptés (`200-299, 301, 2xx`), redirections, ignorer TLS, mot-clé présent/absent, regex, valeur JSON (`$.a.b[0]`), alerte certificat |
| `tls` | `host:port` (443 par défaut) | jours avant expiration (14 par défaut) : dégradé en dessous, panne une fois expiré |
| `tcp` | `host:port` | le port accepte la connexion |
| `ping` | hôte | 1 à 10 pings ICMP : perte partielle = dégradé, aucune réponse = panne |
| `dns` | nom | type d'enregistrement, résolveur, valeurs attendues, dégradé si la réponse change |
| `heartbeat` | — | le job appelle `GET/POST /push/{token}?status=up\|down&msg=…&ping=ms` ; panne après intervalle + marge sans appel |

Communs : `retries` (0 à 5 relances à 1 s avant de compter une panne) et `degraded_ms` (au-dessus, l'app est **dégradée** : disponible, sans alerte, visible). Les HTTPS suivent aussi l'expiration de leur certificat. Config stockée chiffrée, secrets masqués dans l'API.

## Alerting & notifications

- **Alertes** : une alerte s'ouvre après `alert_after` échecs consécutifs (2 par défaut, réglable par app). Une seule notification part par changement d'état : une à la panne, une au rétablissement.
- **20 canaux** : Slack, Discord, Microsoft Teams, Telegram, Mattermost, Rocket.Chat, Google Chat, Matrix, Signal, PagerDuty, Opsgenie, Grafana OnCall, incident.io, ntfy, Gotify, Pushover, Email (SMTP), Twilio SMS, Webhook signé, Apprise (+100 services).
- **Routage** : chaque canal suit toutes les apps, des groupes ou des apps précises.
- **Envoi** : file en base, retries à 30 s, 2 min, 10 min, 30 min puis 1 h. Chaque envoi est journalisé et peut être relancé depuis le panneau.
- **Secrets** : chiffrés au repos (AES-256-GCM) avec `SECRET_KEY` (obligatoire), jamais renvoyés par l'API (`********`).
- **Webhook** : `X-Nines-Signature: sha256=<HMAC-SHA256(secret, body)>` et `X-Nines-Event: down|up|test`.

## Incidents

- **Déclaration** : manuelle depuis l'admin ou l'API, ou automatique à l'ouverture d'une alerte si l'app a `auto_incident` (low, medium, high, critical).
- **Étapes de résolution** : chaque update fait passer l'incident par Investigating → Identified → Monitoring → Resolved. On peut rouvrir en postant une étape non résolue.
- **Incident automatique** : il se résout seul quand toutes ses alertes sont closes.
- **Incident manuel touché par une alerte** : l'alerte s'y rattache, la sévérité monte au besoin, et il reçoit une note au retour de l'app. L'humain garde la main sur sa fermeture.
- **Public** : `/` affiche les incidents actifs et ceux des 7 derniers jours, `/incidents` l'historique filtrable par service, `/incidents/{id}` la timeline. Un incident `public: false` n'y apparaît jamais.

## Plateforme

- **Rôles** :
  - `viewer` : lecture seule ;
  - `editor` : apps, groupes, incidents, maintenances, acquittements, astreintes ;
  - `admin` : tout le reste (canaux, status pages, utilisateurs, audit, backup, réglages) ;
  - `member` : abonné public, pas d'accès à l'admin.
- **Tokens d'API** : préfixe `nines_`, portée `read` (GET seulement) ou `write`, expiration et révocation. Le token n'est montré qu'une fois et seul son hash est stocké.
- **2FA TOTP** : enrôlement par QR code. Le login (page et API, champ `totp`) exige alors le code. Un admin peut réinitialiser la 2FA d'un utilisateur.
- **SSO OIDC** : code d'autorisation avec PKCE. Variables `OIDC_ISSUER`, `OIDC_CLIENT_ID` et `OIDC_CLIENT_SECRET` ; redirect URI `<PUBLIC_URL>/auth/oidc/callback`. Le compte est rattaché par email, ou créé avec `OIDC_DEFAULT_ROLE`.
- **Journal d'audit** : chaque requête qui modifie quelque chose (y compris les logins ratés) est enregistrée avec l'acteur, l'action, le résultat et l'IP. Conservé 365 jours.
- **Maintenance** : pendant une fenêtre planifiée, les checks continuent mais aucune alerte ne s'ouvre et aucun rappel ne part. La status page affiche « Maintenance ».
- **Alerting avancé** :
  - par canal : choix des événements (panne, retour, rappel, incident) et sévérité minimum des incidents ;
  - escalade après N minutes sans acquittement ;
  - heures calmes en UTC (seules les pannes et les incidents high/critical passent) ;
  - templates titre et corps avec des variables `{{app}}`, `{{cause}}`, `{{duration}}`… ;
  - rappels toutes les N minutes (réglages) tant que l'alerte n'est pas acquittée.
- **Astreintes** : rotation des membres tous les N jours. La personne d'astreinte est ajoutée à chaque notification.
- **Rétention** : la table brute `checks` est purgée au-delà de `retention_days` (7 à 3650). Les agrégats journaliers `check_daily` sont conservés indéfiniment et servent à l'uptime 7 j, 30 j et 90 jours ainsi qu'aux rapports.
- **Multi-instance** : checks et envois sont pris par un `UPDATE` conditionnel, donc une seule instance traite chaque élément.
- **Rapports SLA** : uptime mensuel par app comparé à l'objectif (réglages), avec la durée de panne, les alertes et les incidents. Export CSV, ou impression en PDF depuis la page.
- **Prometheus** : `/metrics`, avec `Authorization: Bearer $METRICS_TOKEN`.
- **Backup** : export JSON de la configuration (secrets des canaux toujours chiffrés : il faut la même `SECRET_KEY`) et import en fusion.

## Status pages

- **Plusieurs pages** : chacune a son titre, son tagline, son fond, son logo (PNG, JPEG ou WebP), sa couleur d'accent, ses liens dans le header et le footer, et l'option de masquer « Powered by ».
- **Adresse** : la page par défaut est servie sur `/`, les autres sur `/s/<slug>`. Une page peut aussi avoir un domaine personnalisé, servi d'après l'en-tête `Host`.
- **Langue** : anglais ou français.
- **Affichage** : uptime et latence affichables ou non, historique sur 30, 60 ou 90 jours, dates dans le fuseau du visiteur ou en UTC.
- **Apps** : toutes les apps publiques, ou une sélection. Par app : nom public, description, visibilité publique. L'ordre des apps et des groupes se règle par glisser-déposer, et un groupe peut être replié.
- **Sorties publiques** :
  - `/incidents.atom` : flux Atom des incidents ;
  - `/api/public/status?page=<slug>` : JSON accessible depuis n'importe quelle origine ;
  - `/embed` : widget intégrable en iframe ;
  - `/badge/<id>/status.svg` et `/badge/<id>/uptime.svg` : badges SVG.

## Pages

| URL | Accès |
|---|---|
| `/` | public : status page (fond configurable dans Settings) |
| `/incidents`, `/incidents/{id}` | public : historique et détail des incidents publics |
| `/login`, `/register` | public (`/register` seulement si `ALLOW_REGISTER=true`) |
| `/account` | connecté : profil, changement de mot de passe |
| `/admin`, `/admin/apps`, `/admin/apps/{id}`, `/admin/groups`, `/admin/settings` | admin |
| `/admin/alerts`, `/admin/alerts/{id}`, `/admin/channels`, `/admin/channels/new` | admin |
| `/admin/incidents`, `/admin/incidents/new`, `/admin/incidents/{id}` | viewer (lecture), editor (écriture) |
| `/admin/maintenance`, `/admin/oncall`, `/admin/reports` | viewer (lecture), editor (écriture) |
| `/admin/status-pages`, `/admin/users`, `/admin/audit`, `/admin/backup`, `/admin/settings` | admin |
| `/account` (mot de passe, 2FA, tokens d'API) | connecté |
| `/s/{slug}`, `/s/{slug}/incidents`, `/embed`, `/badge/{id}/{status,uptime}.svg`, `/incidents.atom` | public |

## Documentation

Doc complète en anglais dans [`wiki/`](wiki/Home.md), synchronisée vers le wiki GitHub par `.github/workflows/wiki-sync.yml` à chaque push sur `main` (créer une première page du wiki dans l'UI une fois). Spec API : [`openapi.yaml`](openapi.yaml) (OpenAPI 3.1).

## API

Auth : `POST /api/auth/login` renvoie un `token` (et pose un cookie). Ensuite `Authorization: Bearer <token>`.

| Route | Accès |
|---|---|
| `POST /api/auth/register` | public si `ALLOW_REGISTER=true`, crée un `member` |
| `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/auth/me` | — |
| `PUT /api/auth/password` `{current_password, new_password}` | connecté |
| `GET/POST /api/groups`, `PATCH/DELETE /api/groups/{id}` | viewer / editor |
| `GET/POST /api/apps` (`?group_id=`), `GET/PATCH/DELETE /api/apps/{id}` | viewer / editor |
| `GET /api/apps/{id}/checks?limit=100` | viewer |
| `GET/PUT /api/settings` `{instance_name, retention_days, remind_every_minutes, sla_target}` | admin |
| `GET /api/notification-kinds` (schéma des 20 types) | viewer |
| `GET/POST /api/channels`, `GET/PUT/DELETE /api/channels/{id}`, `POST /api/channels/{id}/test` | viewer / admin |
| `GET /api/alerts?state=active\|resolved&app_id=`, `GET /api/alerts/{id}`, `POST /api/alerts/{id}/ack` | viewer / editor |
| `GET /api/deliveries?channel_id=`, `POST /api/deliveries/{id}/retry` | viewer / editor |
| `GET /api/incidents?state=open\|resolved&app_id=`, `POST /api/incidents` `{title, severity, status, message, public, app_ids}` | viewer / editor |
| `GET/PATCH/DELETE /api/incidents/{id}`, `POST /api/incidents/{id}/updates` `{status, message}` | editor |
| `GET/POST /api/maintenances`, `GET/PUT/DELETE /api/maintenances/{id}` | viewer / editor |
| `GET/POST /api/oncall`, `PUT/DELETE /api/oncall/{id}` | viewer / editor |
| `GET /api/reports/sla?month=YYYY-MM&format=csv` | viewer |
| `GET/POST /api/tokens`, `DELETE /api/tokens/{id}` | connecté |
| `GET/POST /api/users`, `PATCH/DELETE /api/users/{id}` | admin |
| `GET /api/audit?actor=&before=` | admin |
| `GET/POST /api/backup` | admin |
| `GET /api/public/status?page=` | public |
| `GET/POST /push/{token}` (heartbeat) | token de push |

Mot de passe admin perdu : `DELETE FROM users WHERE role='admin'` puis redémarrer, un nouveau est généré dans les logs.
