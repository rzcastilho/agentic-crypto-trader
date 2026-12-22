# Contract: CLI changes (007)

Extends `specs/001-cli-walking-skeleton/contracts/cli.md`. Exit codes follow `AppError`:
`0` success, `1` runtime error, `2` invalid input, `3` unknown Instance. Errors go to stderr in
the three-part form (what happened / what the system did / what to do).

## New: `actrader dashboard <INSTANCE_ID> [--port <1024-65535>]`

Reopens a non-running Instance's dashboard read-only from its stored records.

| Case | stdout | stderr | Exit |
|---|---|---|---|
| Stopped/Failed/Killed, or live state with dead process | exactly one line `http://127.0.0.1:<port>/` then serves until SIGINT/SIGTERM | operational logs only (tracing, never the session secret) | `0` after interrupt |
| Malformed id | — | `"<id>" is not an Instance identifier` … | `2` |
| Unknown id | — | `no Instance "<id>"` / nothing read / run `actrader list` | `3` |
| Running (state Starting/Running/Halted/Stopping **and** process alive) | — | `Instance <id> is running; its dashboard is <address>` / nothing was started / open that address | `1` |
| `--port` outside 1024–65535 or not a number | — | existing `DashboardPort` message | `2` |
| `--port` busy | — | `cannot listen on 127.0.0.1:<port>: <io error>` / nothing is served / choose another --port, or omit it | `1` |
| Instance record or trail unreadable/corrupt | — | `cannot read <file>: <cause>` / nothing is served / check the file; run `actrader verify <id>` | `1` |

Guarantees (tested): no write, rename, lock, or create under the data directory (byte-for-byte
hash identical before and after, SC-008); no outbound network connection of any kind; no
exchange adapter, AI gateway, news client, or execution task constructed; no JSON option
(Constitution V requires JSON only for list/status actions). Port without `--port` is
OS-assigned; the start-time port is never reused automatically.

## Changed: `actrader start`

Unchanged flags and output. The printed dashboard address now serves the full Instance view
(contracts/dashboard-http.md) instead of the 001 placeholder.

## Unchanged

`status`, `list`, `stop`, `resume`, `risk`, `verify`, `trades`, `record show` output is
unchanged. `record show` shares its trail decoder with the dashboard (`audit::records`); its
text and JSON output stay byte-identical (existing tests guard this).
