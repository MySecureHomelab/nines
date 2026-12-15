# Status pages

A status page is the public view of a set of apps. nines can serve several
pages, each with its own address, language, branding and app selection. Pages
are managed by admins in **Admin › Status pages** (there is no JSON API for
managing them).

A first page with the slug `default` exists from installation and is the
default page.

## Addresses

| URL | Serves |
| --- | --- |
| `/` | The page whose custom domain matches the request `Host`, otherwise the default page. |
| `/s/<slug>` | The page with this slug. |
| `/incidents`, `/s/<slug>/incidents` | Incident history (last 100), `?app=<id>` to filter. |
| `/incidents/<id>`, `/s/<slug>/incidents/<id>` | Incident timeline. `404` unless the incident is public and touches an app of the page. |
| `/incidents.atom`, `/s/<slug>/incidents.atom` | Atom feed of the last 50 public incidents. |
| `/embed`, `/s/<slug>/embed` | Compact widget for iframes. |
| `/subscribe`, `/s/<slug>/subscribe` | Subscription form, when the page accepts [subscribers](Subscribers). |
| `/api/public/status?page=<slug>` | JSON summary. |
| `/badge/<app id>/status.svg`, `/badge/<app id>/uptime.svg` | Per-app SVG badges. |

Exactly one page is the default; **Make default** moves the flag. The default
page cannot be deleted.

### Custom domain

Set `domain` (for example `status.example.com`) and point that name at nines.
Requests whose `Host` (port ignored) equals the domain get this page on `/`,
`/incidents`, `/incidents.atom`, `/embed` and `/api/public/status`. A domain can
belong to one page only. Behind a reverse proxy, forward the original `Host`.

## Settings

| Setting | Rules | Effect |
| --- | --- | --- |
| `title` | 1 to 128 characters | Page title and feed title. |
| `slug` | 1 to 64 characters, `a-z`, `0-9`, `-`; unique; not `admin`, `api`, `assets`, `login`, `incidents`, `embed`, `badge` | Path `/s/<slug>`. |
| `tagline` | up to 160 characters | Subtitle. |
| `background` | `aurora`, `tide`, `ember`, `mono`, `none` | Animated or plain background. |
| `domain` | host name with a dot, up to 253 characters, or empty | See [Custom domain](#custom-domain). |
| `language` | `en` or `fr` | Language of the public texts, feed and embed. |
| `accent` | `#rrggbb` | Accent colour, served as `/page-assets/<id>/theme.css`. |
| logo | PNG, JPEG or WebP, 512 KB max | Detected from the file content; SVG is refused. Served from `/page-assets/<id>/logo`. |
| `header_links`, `footer_links` | up to 8 lines each, `Label \| https://...`, labels 1 to 40 characters, http(s) URLs | Links in the header and footer. |
| `hide_powered` | | Hide "Powered by nines" (a link to the project repository). |
| `show_uptime` | default on | Show uptime figures. |
| `show_latency` | default on | Show the average latency. |
| `history_days` | `30`, `60` or `90` | Number of daily uptime bars per app. |
| `timezone` | `local` or `utc` | Show dates in the visitor's time zone or in UTC. |
| `all_apps` | default on | Show every public app, or only the selected ones. |
| `subscriptions` | default off | Let visitors subscribe to incidents and maintenance by email, Slack or webhook, and show a **Subscribe** link in the header. See [Subscribers](Subscribers). |
| `is_private` | default off | Only signed-in admins can see the page. See [Private pages](#private-pages). |

## Private pages

A private page exists only for a signed-in admin. For everyone else, every
address of the page (`/s/<slug>`, its incidents, Atom feed, JSON, embed,
subscription form, logo and theme) answers `404`, the same as an unknown slug,
so nothing reveals the page or gets indexed. When the private page is served at
`/` (the default page, or a custom domain), visitors get an empty animated page
with a `404` status and `noindex`, without any title, branding or data.

Existing subscribers keep their confirm and unsubscribe links.

## Which apps appear

An app is shown on a page when it is **enabled**, **public**, and either the page
shows all apps or the app is selected. Per app, set:

- `public_name`: the name shown instead of the internal `name`;
- `description`: one line under the name;
- `public: false`: hide it from every page and badge.

Apps are grouped by [group](Configuration#groups) (apps without a group under
"Services"). The order of groups and apps, and whether a group starts collapsed,
are set by drag and drop in **Admin › Apps** and **Admin › Groups** (editor) and
apply to every page.

Incidents and maintenance windows are shown on a page when they are public and
touch at least one app of that page.

## Page content

- A banner with the overall state: operational, degraded, partial or major
  outage, maintenance (rules in [Status and uptime](Status-and-Uptime#group-and-page-status)).
- A 30-day uptime gauge, the average latency over 24 hours, and the count of
  available apps.
- Active and upcoming public maintenance windows.
- Active incidents, and incidents resolved in the last 7 days.
- Each group with its apps: status, 30-day uptime and daily bars. Each bar is
  green with a red part (down) and an orange part (degraded) at the top,
  proportional to their share of the day's checks; a single bad check stays
  visible. Hover a bar for the day's uptime and estimated minutes down or
  degraded. **Click and drag across the bars** to select a period (a click
  selects one day): the panel under the bars shows its uptime, estimated
  downtime and degraded time, and the number of days with issues. Escape or ×
  clears it; the page does not auto-refresh while a period is selected.

## Subscriptions

With `subscriptions` on, visitors subscribe from `/subscribe` (or
`/s/<slug>/subscribe`) by email (double opt-in, needs `SMTP_URL` and
`SMTP_FROM`), Slack or an HTTPS webhook, for all services of the page or a
selection. They receive the page's public incidents (declaration, each update,
resolution) and public maintenance windows (when scheduled ahead and when they
start), in the page's language. Links in the messages need `PUBLIC_URL` or a
custom domain. The page's **Subscribers** button in the admin lists them. Details
in [Subscribers](Subscribers).

## Atom feed

`/incidents.atom` (or `/s/<slug>/incidents.atom`) lists the last 50 public
incidents of the page. Each entry has the severity and title, the incident URL,
publication and update times, and the latest update as summary. Absolute URLs
use `PUBLIC_URL`, or the request scheme and host when it is not set.

## JSON

`GET /api/public/status` (optionally `?page=<slug>`) needs no authentication and
is readable from any origin (`Access-Control-Allow-Origin: *`), cached 30
seconds:

```json
{
  "page": { "title": "Acme status", "slug": "default", "url": "https://status.example.com/" },
  "status": "partial_outage",
  "apps": [
    { "id": 3, "name": "API", "group": "Core", "status": "down", "uptime_30d": 99.42 },
    { "id": 4, "name": "Website", "group": "Core", "status": "up", "uptime_30d": 100.0 }
  ],
  "incidents": [
    { "id": 17, "title": "API is down", "severity": "high", "status": "investigating",
      "started_at": "2026-11-28T14:03:12.481Z", "url": "https://status.example.com/incidents/17" }
  ],
  "updated_at": "2026-11-28T14:05:00Z"
}
```

`status` is `operational`, `degraded_performance`, `partial_outage`,
`major_outage`, `maintenance` or `unknown`; app `status` is `unknown`, `up`, `degraded`, `down` or `maintenance`.

## Embed

`/embed` is a small page meant for an iframe: the overall state and each app with
its status, linking to the full page. It is the only page allowed in a frame on
other sites (`frame-ancestors *`).

```html
<iframe src="https://status.example.com/embed?theme=light" width="320" height="240"
        style="border:0" title="Service status"></iframe>
```

`?theme=light` or `?theme=dark` forces the theme to match the host site; without
it the embed follows the visitor's system theme. The banner shows maintenance
like the full page.

## Badges

Badges exist for every enabled, public app, independently of status pages:

| Badge | Values |
| --- | --- |
| `/badge/<id>/status.svg` | `up` (green), `degraded` (amber), `down` (red), `maintenance` (blue), `pending` (grey, never checked) |
| `/badge/<id>/uptime.svg` | 30-day uptime, coloured green from 99.9 %, amber from 95 %, red below |

They are cached 60 seconds and allowed cross-origin.

```markdown
![API status](https://status.example.com/badge/3/status.svg)
![API uptime](https://status.example.com/badge/3/uptime.svg)
```
