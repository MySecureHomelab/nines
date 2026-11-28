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

## Pages

| URL | Accès |
|---|---|
| `/` | public : status page (fond configurable dans Settings) |
| `/incidents`, `/incidents/{id}` | public : historique et détail des incidents publics |
| `/login`, `/register` | public (`/register` seulement si `ALLOW_REGISTER=true`) |
| `/account` | connecté : profil, changement de mot de passe |
| `/admin`, `/admin/apps`, `/admin/apps/{id}`, `/admin/groups`, `/admin/settings` | admin |
| `/admin/alerts`, `/admin/alerts/{id}`, `/admin/channels`, `/admin/channels/new` | admin |
| `/admin/incidents`, `/admin/incidents/new`, `/admin/incidents/{id}` | admin |

## API

Auth : `POST /api/auth/login` renvoie un `token` (et pose un cookie). Ensuite `Authorization: Bearer <token>`.

| Route | Accès |
|---|---|
| `POST /api/auth/register` | public si `ALLOW_REGISTER=true`, crée un `member` |
| `POST /api/auth/login`, `POST /api/auth/logout`, `GET /api/auth/me` | — |
| `PUT /api/auth/password` `{current_password, new_password}` | connecté |
| `GET/POST /api/groups`, `PATCH/DELETE /api/groups/{id}` | admin |
| `GET/POST /api/apps` (`?group_id=`), `GET/PATCH/DELETE /api/apps/{id}` | admin |
| `GET /api/apps/{id}/checks?limit=100` | admin |
| `GET/PUT /api/settings` `{instance_name, tagline, background}` | admin |
| `GET /api/notification-kinds` (schéma des 20 types) | admin |
| `GET/POST /api/channels`, `GET/PUT/DELETE /api/channels/{id}`, `POST /api/channels/{id}/test` | admin |
| `GET /api/alerts?state=active\|resolved&app_id=`, `GET /api/alerts/{id}`, `POST /api/alerts/{id}/ack` | admin |
| `GET /api/deliveries?channel_id=`, `POST /api/deliveries/{id}/retry` | admin |
| `GET /api/incidents?state=open\|resolved&app_id=`, `POST /api/incidents` `{title, severity, status, message, public, app_ids}` | admin |
| `GET/PATCH/DELETE /api/incidents/{id}`, `POST /api/incidents/{id}/updates` `{status, message}` | admin |

Mot de passe admin perdu : `DELETE FROM users WHERE role='admin'` puis redémarrer, un nouveau est généré dans les logs.
