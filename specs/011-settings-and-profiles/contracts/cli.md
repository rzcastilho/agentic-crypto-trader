# Contract: CLI additions (011)

Conventions (NFR-8.4, Constitution V): human output without colour on stdout; `--json` prints one
JSON document; errors on stderr stating what happened / what the system did / what to do;
exit `0` success, `1` failure or refusal, `2` usage error (clap, existing mapping).

## `actrader profile list [--json]`

Human: one line per profile `<name>  <path>  <n> settings`, sorted by name; "no profiles found
in <dir>" (exit 0) when none. JSON: `{ "dir": "…", "profiles": [{ "name", "path", "settings": n,
"valid": bool, "error": null|"…" }] }`. An invalid file is listed with `valid: false`, not fatal.

## `actrader profile show <name> [--json]`

Human: each setting `key = value` in file notation, then validation result. JSON:
`{ "name", "path", "settings": { "risk_per_trade": "0.5%", "strategy_profile": "breakout",
"ai.tier.news_analyst": "standard", … }, "valid": bool, "errors": [] }`. Missing name → exit 1,
stderr lists the names found.

## `actrader profile delete <name> [--yes]`

- TTY on stdin and no `--yes`: prompt `Delete profile <name>? [y/N] `; `y`/`yes`
  (case-insensitive) deletes; anything else prints "Nothing was deleted." exit 1.
- No TTY and no `--yes`: exit 1, "Refused: no terminal to confirm on. Pass --yes to delete
  profile <name>."
- Missing name: exit 1 listing names found.
- Recording: if a Running Instance's control inbox is reachable, the delete is sent as an inbox
  request `{"action":"config_profile_delete","name":…}` and the Instance deletes and records it;
  otherwise the CLI deletes and logs `profile deleted` via `tracing` (no trail entry).

## `actrader start … [--profile <name>] [--limit key=value]… [--strategy-profile <name>] [--tier role=tier]…`

New flags `--strategy-profile` and repeatable `--tier role=tier` (command-line layer). Startup
summary adds rows `strategy profile` and `tier <role>` with source, and for every limit looser than
default the suffix `looser than default — <consequence in quote currency for the allocation>`.
Refusal on any invalid / unknown / inconsistent value: exit 1, stderr names setting, value, bound
and source (`profile cautious (<path>)`), "no Instance was started".

## `actrader status <instance> [--json]`

Rows gain strategy profile and tiers; sources include `Operator, dashboard (<UTC>)`; pending
values shown as `pending: <value>, takes effect about HH:MM UTC`. JSON adds `"pending"` per setting.
