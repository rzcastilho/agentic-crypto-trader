# Contract: Placeholder dashboard — changes in feature 002

Base contract: [`specs/001-cli-walking-skeleton/contracts/dashboard.md`](../../001-cli-walking-skeleton/contracts/dashboard.md)
(loopback only, `GET /` only, no assets, HTML-escaped values). Requirements: FR-028, FR-9.15.

## Additions to `GET /`

- `<head>` gains `<meta http-equiv="refresh" content="5">` (automatic reload every 5 s).
- A `<header class="market">` element above the 001 content, rendered from the in-process market
  view (not the snapshot file):

| Element | Content |
|---|---|
| `data-field="pair"` | canonical pair and exchange name, e.g. `BTC/USDT on binance` |
| `data-field="last-received"` | latest of the three last-received times (RFC 3339 UTC), or `no data yet` |
| `data-field="data-state"` | `fresh` or `STALE: <reasons joined by "; ">` |
| `data-field="feed"` | `live` · `reconnecting, polling` · `polling only` |
| `data-field="clock"` | `clock offset +42 ms (ok)` · `clock offset +1500 ms (entries will be blocked)` · `clock offset unknown (entries will be blocked)` |
| `data-field="warm-up"` | `warm-up complete` or the countdown text from the CLI contract |

- No exchange symbol, URL, or error code appears in the page (FR-028, SC-008).
- Stale / disconnected state is shown as text (readable without colour); a CSS class
  `stale`/`fresh` may add colour.
- When the Instance is not Running (Starting, Stopping), the header shows the last known values
  with the state.

Tests assert on `data-field` attributes using the 001 raw-socket client.
