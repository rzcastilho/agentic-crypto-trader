# Contract: placeholder dashboard (HTTP)

Feature `001-cli-walking-skeleton`. Requirements: FR-025–FR-027, NFR-3.2, NFR-8.2.

- Bound to `127.0.0.1:<port>` only (IPv4 loopback). Not reachable from another machine.
- Served by the `actrader` process for the Instance's lifetime; port released on Stopped.
- No TLS, no authentication (loopback only in this feature). No state-changing endpoints.

| Method | Path | Status | Body |
|---|---|---|---|
| GET | `/` | 200, `Content-Type: text/html; charset=utf-8` | page below, rendered from current state on every request |
| HEAD | `/` | 200 | headers only |
| other | `/` | 405 | plain text |
| any | other paths | 404 | plain text |

Response headers on every reply: `Cache-Control: no-store`,
`Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'`,
`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`.

## Page content (required elements)

Self-contained HTML5 (inline CSS only, no scripts, no external resources). All dynamic values
are HTML-escaped. Each value appears as visible text with a label, so state is conveyed by text,
not colour (NFR-8.2). Test hooks: each value is inside an element with a `data-field` attribute.

| `data-field` | Content |
|---|---|
| `id` | Instance identifier |
| `exchange` | `binance` |
| `pair` | e.g. `BTC/USDT` |
| `interval` | e.g. `1h` |
| `mode` | `paper` |
| `allocation` | e.g. `1000 USDT` |
| `state` | e.g. `Running` |
| `state-reason` | e.g. `startup complete` |
| `state-changed-at` | RFC 3339 UTC |
| `limit-<key>` | one per limit, value and source label |

Title: `actrader — <pair> <interval> (<state>)`. A note states that this is a placeholder and
nothing trades in this version.
