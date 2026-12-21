# Contract: Dashboard HTTP interface (007)

Supersedes `specs/001-cli-walking-skeleton/contracts/dashboard.md` (placeholder page). Served by
`actrader start` (live) and `actrader dashboard` (stored, read-only) on `127.0.0.1:<port>` only.

## 1. Request guard (every route, every method)

Evaluated before routing, in this order:

| # | Check | Failure response |
|---|---|---|
| 1 | `Host` header present and exactly `127.0.0.1:<port>` or `localhost:<port>` (own port) | `421 Misdirected Request`, `text/plain`, body `"refused: unknown host\n"`, no record content |
| 2 | Method is `GET` or `HEAD` → allowed (go to route) | — |
| 3 | Otherwise `Origin` equals `http://127.0.0.1:<port>` or `http://localhost:<port>`; when `Origin` is absent, the origin of `Referer` must; when both absent → fail | `403 Forbidden`, `text/plain`, `"refused: cross-origin request\n"`, handler not invoked |
| 4 | `X-Actrader-Session` equals the session secret (constant-time) | `403 Forbidden`, `"refused: missing or wrong session token\n"`, handler not invoked |

The session secret (64 hex chars, 256 bits, per process) appears only as
`<meta name="actrader-session" content="…">` in pages served by this process. It never appears in
logs, records, URLs, or any other response. This feature registers **no** route accepting a
state-changing method: after a passing guard, `POST`/`PUT`/`PATCH`/`DELETE` reach the router and
receive `405`. The guard is proven with a test-only `POST /probe` route (unit tests only).

## 2. Common response headers

```text
Cache-Control: no-store                      (assets: public, max-age=31536000, immutable)
Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'
X-Content-Type-Options: nosniff
X-Frame-Options: DENY
Referrer-Policy: no-referrer
```

No response body contains an absolute URL to any host other than the dashboard's own origin; no
page loads fonts, images, scripts, or styles from elsewhere (FR-005).

## 3. Routes

| Method | Path | Live | Stored | Response |
|---|---|---|---|---|
| GET/HEAD | `/` | ✓ | ✓ | Instance view HTML (§4). Query `trades_page=<n≥1>` selects the trades-list page |
| GET/HEAD | `/records/latest` | ✓ | ✓ | `303 See Other` → `/records/<id>`; none yet → 200 HTML "no Decision Record yet" page with first-cycle info |
| GET/HEAD | `/records/{record_id}` | ✓ | ✓ | Decision Record HTML (§5). Optional `highlight=exit&rule=<rule>` |
| GET | `/events` | ✓ | — | `text/event-stream` (§6). Stored: `404` plain text |
| GET | `/api/state` | ✓ | ✓ | `application/json` InstanceViewState (contracts/view-state.md) |
| GET | `/api/records/{record_id}/live` | ✓ | — | `application/json` `{ "unrealized": "...", "status": "open"\|"closed", "version": n }` for the record's position |
| GET/HEAD | `/assets/app-<hash>.js` | ✓ | ✓ | `text/javascript; charset=utf-8`, embedded |
| GET/HEAD | `/assets/app-<hash>.css` | ✓ | ✓ | `text/css; charset=utf-8`, embedded |
| any | other | | | `404` plain text "not found" |

`{record_id}` not a valid id → `400` HTML error page; valid but unknown → `404` HTML error page;
known `cycle_id` whose record is not yet written → `200` "record not finished — follow the live
feed" page (not an error). Every HTML error page states what happened, what the system did
("nothing was changed"), what to do, and links to `/` (FR-026).

## 4. Instance view HTML (stable hooks for tests and the script)

- `<html data-mode="live|final" data-version="<n>">`; `<meta name="actrader-session">`.
- `<header id="instance-header">` with `data-field` = `exchange`, `pair`, `interval`, `mode`,
  `simulated` (text `SIMULATED — paper trading`), `state`, `last-market-data`, `data-state`
  (`fresh` or `STALE: <reasons>`), and a client-managed `<div id="disconnected" hidden>` banner.
- `<div id="integrity-warning">` when verification failed: `record integrity check failed at entry
  <n> — run: actrader verify <id>`.
- `<section id="halts">` one `<div class="halt" data-rule>` per active halt: cause, measured,
  limit, since, resume condition, sentence "Exits and protective stops keep working."
- `<section id="first-cycle">` (until the first record): `data-field="first-cycle-at"`,
  `data-countdown-to="<RFC3339>"`, `data-server-now`, warm-up text when pending.
- `<section id="no-action-note">` when cycles exist and no trade: explanation + link
  `/records/latest`.
- `<section id="chart">` inline `<svg role="img" aria-labelledby>`; markers are
  `<a href="/records/<id>[?highlight=exit&rule=…]" class="marker" data-kind="entry|exit">` with
  `<title>` text; gap texts below the SVG.
- `<section id="position">` `data-field` = `quantity`, `average-entry`, `current-value`,
  `unrealized`, `unrealized-pct`, `distance-to-stop`, `distance-to-stop-pct`,
  `distance-to-target`, `distance-to-target-pct`, `valued-at`; or `data-field="no-position"`.
- `<section id="orders">` `<table>` rows `data-order-id`; or "There are no open orders."
- `<section id="capital">` `data-field` = `allocation`, `free-cash`, `reserved-cash`, `equity`,
  `result-today`.
- `<section id="risk">` one `<tr data-limit="<key>">` per limit: name (help term), limit,
  measured, `<meter>`-like bar (`<span class="bar" data-pct>`), status text.
- `<section id="activity">` `<ol aria-live="polite">`; stored mode: "Instance stopped — no live
  activity" + link to latest record; feed pause/resume `<button>` (disabled when disconnected).
- `<section id="trades">` table 50 rows max, links to entry and exit records, "older"/"newer" links.
- `<section id="final-state">` stored mode: stop reason, "final stored state, as of <UTC>", and
  remaining position statement.
- Loading/skeleton: panels whose source has not produced data yet render
  `<div class="skeleton" aria-busy="true">loading — last data at <time|unknown></div>`.

## 5. Decision Record HTML

`<article id="decision-record" data-record-id data-seq>` containing, in this order, sections with
ids `summary`, `snapshot`, `agents`, `proposal`, `objections`, `policy`, `orders-fills`, `result`.
- `#summary`: `data-field` = `outcome`, `why`, `max-loss`, `max-loss-share` (or the not-taken /
  nothing-at-risk / see-entry text), optional integrity warning.
- `#policy`: one `<tr data-rule="<rule_id>" data-result="pass|fail">` per rule; failed rows
  first, result cell text `PASS` / `FAILED`.
- `#result`: when open, `data-field="live-unrealized"` updated from `/events` `state` or
  `/api/records/{id}/live`; with `highlight=exit`, the exit row has class `highlight` and text
  "closed by <rule name>".
- Agent/announcement text appears only as escaped text nodes inside `<p class="agent-text">`
  (white-space: pre-wrap). No `href` is ever generated from stored text.
- No approval or Trade Review heading exists.

## 6. Server-Sent Events (`/events`, live only)

```text
retry: 1000

event: state
id: <version>
data: {InstanceViewState JSON}

event: activity
id: a<seq>
data: {ActivityEvent JSON}

event: heartbeat
data: {"now":"2026-12-21T10:07:00Z","version":42}
```

Order on connect: one `state`, then the activity backlog (≤ 200, oldest first), then live
`state`/`activity` events as they occur (state coalesced to ≤ 1 per 250 ms) and a `heartbeat`
every 1 s. When the Instance stops, the server sends `event: stopped` with
`{"at": "...", "reason": "..."}` and closes the stream. Client rule: no message for 5 s →
disconnected banner (`stale since <time of last message>`), figures labelled "last known",
interactive controls (`button`, marker selection) disabled, links kept; any message → banner
cleared, state replaced.

## 7. Client script obligations (`app.js`)

- Writes only via `textContent`, `setAttribute` (non-`on*`, non-`href` except `/records/<id>`
  built from validated id pattern `^[0-9a-f-]{36}$`), `createElementNS`, `classList`, `hidden`.
- Contains none of: `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write`, `eval`,
  `new Function`, `setTimeout("…")`, external URLs.
- Sends no non-GET request in this feature; reads the session meta only to attach
  `X-Actrader-Session` for later features' helper (unused here).
