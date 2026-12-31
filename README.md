# actrader

Agentic crypto trader. Each Instance trades one pair on one interval; this stage runs it on live
exchange market data (public endpoints only — no credential is read or needed).

## Commands

```bash
actrader start BTC/USDT 1h     # validates the pair, loads rules, fees and warm-up history
actrader list
actrader status <id>           # human output, with a Market section
actrader status <id> --json    # { "instance": {…}, "market": {…} | null }
actrader stop <id>             # closes the live feed and releases every connection
actrader verify <id>           # checks the Instance's audit trail; exit 0 intact, 1 failed
actrader verify <id> --json    # one document, shaped by the verify-report schema
actrader record show <id>      # the latest Decision Record: agents, proposal, verdicts, outcome
actrader record show <id> --id <record-id> [--json]
actrader dashboard <id>        # reopen a stopped Instance's dashboard, read-only (Ctrl-C to exit)
actrader start BTC/USDT 1h --fresh                 # paper only: a new Instance and simulated account
actrader start BTC/USDT 1h --allocation 500 --on-difference resume-previous|start-fresh
actrader reconcile <id> [--json]  # re-run reconciliation on a running Instance (clears an unsure halt)
```

`start` refuses a pair the exchange does not list or does not trade on spot (exit 2, with the
closest matches), and an interval the exchange does not offer. It exits 1 when the exchange cannot
be reached or the history cannot be loaded within 60 seconds. Neither case leaves a running
Instance.

## Dashboard

`actrader start` serves the Instance's dashboard on `127.0.0.1` and prints its address (`actrader
list` shows it too). Open it in a browser; nothing else is needed.

- **Instance page** (`/`): a `SIMULATED — paper trading` header, the pair and interval, the
  chart with trade markers, the open position and its orders, capital, the current cycle and the
  activity feed, and the risk panel listing every limit with how close it is, in words. A halt
  shows as a banner on every page. It updates live (server-sent events) without reloading and
  says so when the feed is stale or the Instance process is gone.
- **Decision Record page** (`/records/<id>`, `/records/latest`): one cycle read as a story —
  summary, market snapshot, each agent's report, the proposal, objections, Policy results, orders
  and fills, and the result with the maximum loss. Agent text is shown literally, never as
  markup. Terms such as *stop* or *drawdown* carry a plain-language explanation on hover or
  keyboard focus. Trails that fail verification show a warning.
- **Reopen**: `actrader dashboard <id>` serves a stopped Instance's final stored state from its
  records. It writes nothing, and refuses a running Instance (it names that Instance's address).

The dashboard is read-only and private: it listens on the loopback only, refuses any request with
a foreign `Host`, answers every state-changing method with `403`/`405`, loads no external
resource, and logs method and route template only. It never contacts the exchange or a model
provider. Contracts: `specs/007-instance-dashboard/contracts/`.

## Market status

`status` adds a **Market** section (`market` in `--json`, shaped by
`specs/002-exchange-market-data/contracts/market-status.schema.json`; the 001 `instance` fields
are unchanged):

| Line | Meaning |
|---|---|
| Rules / Fees | price and quantity steps, order size and value limits, maker/taker fees |
| Warm-up | `complete`, or the closed candles still missing per series and an estimate |
| Feed | `live`, `reconnecting (attempt N, next try …), polling`, or `polling` |
| Bid / ask, Volume | latest top of book, current-candle and 24-hour volume |
| Data | `fresh`, or `STALE` with the reasons (bid/ask older than 10 s, candle missed, gap, pair not trading) |
| Clock offset | machine clock against the exchange, checked at start and every 5 minutes; beyond 1 s blocks entries |
| Entries | `allowed by market data`, or `will be blocked` with the reasons |

A Market header reading `not current` means the snapshot is older than 5 s or its owner is gone.
The dashboard shows the same fields.

## Restart and recovery

`start` on the same exchange, pair, interval and mode as an earlier Instance **resumes** that
Instance: same id, position, stops, risk state and simulated account. It does not matter whether
the earlier process was stopped, killed, crashed or its machine slept. Before the first decision
cycle recovery reads what the Instance knew, asks the exchange what happened while it was away,
settles every order that was in flight, and prints a **recovery summary**. A killed process shows as
`Failed  stopped unexpectedly, offline since …` in `list` and `status` until it is resumed.

The first four lines of the summary are fixed, in this order: `offline:` (when and for how long),
`position:` (open size, stop and target, confirmed or not), `state:` (Running or Halted, and why)
and `action needed:` (`none`, or the one thing to do). Detail lines follow: how it stopped, fills
and stop/target triggers found, orders looked up or cancelled, approvals expired, skipped cycles,
a daily reset that happened while down and partial records set aside. No cycle is run late and no
order is placed twice.

| Start | Result |
|-------|--------|
| no earlier Instance | a new one |
| earlier Instance still running | nothing changes, exit 1, the message names its id and dashboard address |
| earlier Instance not running | resume |
| `--allocation`, `--profile` or `--strategy-profile` differs from the earlier settings | at a terminal, a question (1 resume with previous settings, 2 start fresh); with no terminal, exit 2 with nothing changed unless `--on-difference resume-previous` or `start-fresh` is given |
| `--fresh` (paper only; live mode exits 2) | a new Instance and account; the earlier one is marked superseded, its records stay readable and its open position is left behind, not closed |

`--on-difference resume-previous` resumes with the earlier settings and lists the requested values
that were not applied.

When recovery cannot explain a difference (an order intent it cannot settle, records and exchange
that disagree, an unreadable state file, a clock behind the last recorded time) the Instance is
**Halted**: no new entry, any resting stop stays, and an open position without one is sold. The
message says what failed, what was done and what to do. `resume` does not clear this halt; fix the
cause and run `actrader reconcile <id>`, or stop the Instance and `start --fresh`.

With no connection at start, the Instance runs with entries held ("reconciliation pending") and
retries every 15 s. A gap in the 15-second liveness record while running (the machine slept, the
network dropped) is an **offline period**: the skipped cycles are listed and reconciliation runs
again before the next cycle. A sibling Instance that stops unexpectedly raises a Warning in the
account alerts; Instances never touch each other's records.

Recovery never calls a model and runs without any provider, news or notification service. The
dashboard shows the latest summary on the front page, with a dismiss button and a reconcile button
for an unsure halt.

### Recovery record files

```text
<state>/instances/<id>.json                       lifecycle record, schema version 2 (superseded_by, orderly_stop, last_liveness_at, recovery)
<state>/instances/keys/<hash>.lock                 one owner per exchange, pair, interval and mode
<state>/records/<id>/venue.jsonl                   simulated venue record: every order the Instance sent and its outcome (0600)
<state>/records/<id>/liveness/<YYYY-MM-DD>.jsonl   15 s liveness ticks, daily segments (0600)
<state>/records/<id>/*.quarantine-<ts>             exact bytes of a torn final record, set aside (0600)
```

`trail.jsonl` is record format 10: it adds the `recovery` entry (the summary), order `intent` and
`intent_resolved` events and the new skip reasons. Older Instances stay readable.

## Audit trail

Every Instance records each candle close as a decision entry in an append-only, hash-chained
trail, so later tampering is detectable. Contracts and entities live under
`specs/003-audit-trail/` (`contracts/cli.md`, `data-model.md`).

### Record store layout

```text
<state>/instances/<id>.json              lifecycle record
<state>/instances/<id>.checkpoint.json   entry count and chain head of the trail
<state>/records/<id>/trail.jsonl         the audit trail, one JSON entry per line (0600)
<state>/records/<id>/oplog.jsonl         operational log, kept apart from the trail (0600)
<state>/records/<id>/market/             raw market data: candles-<interval>.jsonl, book/<day>.jsonl
```

Directories are `0700` and files `0600`; a looser mode is tightened with a warning. `<state>` is
`<ACTRADER_HOME>/state` when that is set. Times are stored as UTC RFC 3339 (`Z`) and shown to the
operator in local time with the zone named.

### Verifying

`actrader verify <id>` reads the trail without writing to it, in any lifecycle state. It exits 0
for an intact trail (including an empty one), 1 for a failure, 2 for a usage error and 3 for an
unknown id. A failure names the first bad entry and its kind (content altered, entry missing, out of
order or inserted, end truncated, bad correction reference, unreadable, unsupported format version,
interrupted final write) on stderr in the usual `error:` / `done:` / `fix:` shape. Keep the files as
they are when it fails.

`status` gains an **Audit** section (`audit` in `--json`): entry count, last entry, checkpoint
state, location and operational-log write failures.

### Halted

If the trail cannot be written (disk full, permission lost), the Instance moves to **Halted**: no
further cycle runs and nothing is written to the trail. The dashboard stays up and `status` shows
the reason. There is no automatic resume: `stop` the Instance (exit 0), fix the cause and `start` a
new one. A Halted process that is killed becomes Failed, with the halt reason kept.

### Operational log and market data

`oplog.jsonl` holds one JSON line per event at `info` and above, including a `cycle complete` line
with stage timings; `ACTRADER_LOG` only filters stderr. A failing log is a warning, not a halt.
Raw best bid/ask observations are kept for a year; older whole days are replaced by one summary per
candle of the Instance's interval. Closed candles and the trail are never compacted.

## Agent team

At every on-time candle close the Instance runs four agents through the model gateway: a market
analyst and a news analyst (in parallel, blind to each other), then a strategist, then a risk
manager. The system sizes any entry itself and the risk manager can only approve, reduce or veto
it. The outcome is one Decision Record: `no_action`, `entry_proposed` (a proposal only — nothing is
ever ordered in this version), `abandoned` or `skipped`. Read it with `actrader record show`.

### Credential

With the default `anthropic` provider, `start` needs a model provider credential and refuses to start without one (exit 1, nothing
created). It is never a command-line option. It is read from, in order:

1. `<home>/config/secrets.toml`, key `ai_provider_api_key`. The file must be owner-only
   (`chmod 600`); a group- or world-readable file is refused without being read.
2. The `ACTRADER_AI_API_KEY` environment variable.

```toml
# <home>/config/secrets.toml (mode 0600)
ai_provider_api_key = "sk-ant-..."
```

`status` reports only where the credential came from, never its value.

### `ai.*` settings

An `[ai]` table in the account or profile configuration (the same layers as the other settings;
`status` shows each value with its source). None is a risk limit and no agent can change them.

```toml
[ai]
provider = "anthropic"                    # or "claude_code", see "Claude Code provider"
daily_spend_cap = "3.60"                  # most AI spend per UTC day, in the quote asset

[ai.model]
standard = "claude-sonnet-5-5"            # analysts
advanced = "claude-opus-5-5"              # strategist and risk manager

[ai.tier]
market_analyst = "standard"               # move a role to another tier

[ai.price.standard]                       # per million tokens; unset prices make the cost "unknown"
input_per_mtok = "3"
output_per_mtok = "15"
```

### AI spend controls

Every Instance has a daily cap on what its agents may spend. Set it with `ai.daily_spend_cap` in a
configuration layer or with `actrader start <PAIR> <INTERVAL> --ai-daily-cap <AMOUNT>` (the option
wins). It is a positive amount with at most two decimal places, not above the allocation; zero,
negative, malformed or too large is refused at start with the reason on stderr. With no cap given,
the startup summary shows a proposed one, labelled "proposed from interval". A cap is never off.

- **Prices are required to enforce a cap.** The cost of a request is `tokens × ai.price.<tier>.*`
  in the quote asset (convert yourself if your provider bills in another currency). With the
  Anthropic provider every tier in use must be priced or `start` is refused. With the
  `claude_code` provider unpriced tiers are allowed: the cap is then "not enforced" (or "partly
  enforced" when only some tiers are priced) and `status` and the startup summary say so.
- **Daily cap reached.** No agent is invoked for a new entry until 00:00 UTC; the Instance still
  looks after an open position with a smaller set of agents and its stops, which are never
  paused. Raising the cap takes effect from the next cycle and asks for the settings-page
  confirmation, which states the most the Instance may then spend per day. Lowering needs none.
- **30-day spend.** AI spend over the rolling 30 days raises a warning above 2 % of the
  allocation and halts entries above 5 %. These two percentages are fixed. A halt ends only when
  you resume it on the costs page with an explicit acknowledgement (`resume_ai_spend`); it clears
  that halt alone and never a drawdown, daily-loss or audit-write halt.
- **Costs page.** The dashboard serves `/costs` (and `/api/costs` as JSON): today against the cap,
  the 30-day figure against both thresholds, per-day fees and AI spend, per-role and per-trade AI
  spend, and the total cost as a share of the allocation. `actrader status` shows the same
  figures under `AI spend` (`ai_spend` in `--json`). A request whose cost cannot be computed is
  counted and marked "unknown", never guessed.

No agent output, news item or announcement can change a cap, a price or a threshold, or halt or
resume the Instance; an attempt is ignored and recorded in the Decision Record.

## Claude Code provider

As an opt-in, the four agents can run through the [Claude Code](https://code.claude.com/docs)
program on the same machine, under your own Claude subscription login, instead of the per-token
Anthropic API. The default stays `anthropic`.

### Setup

1. Install Claude Code, version 2.1.356 or later.
2. Sign in with your subscription, as the user that runs actrader: `claude auth login`.
3. Select the provider:

   ```toml
   [ai]
   provider = "claude_code"
   ```

No API key is needed, looked up or used. `claude` is found on `PATH`, or at
`ACTRADER_CLAUDE_CODE_PATH` (an absolute path). `start` checks that the program runs and is signed
in with a subscription, without making a model request, and creates no Instance when it is not.
actrader never reads your login.

### Limits, cost and terms

- Agents share your plan's session and weekly limits with your own Claude use. At a limit, cycles
  end with no entry and are tried again at the next candle. `status` and the dashboard show that AI
  is unavailable and since when. Exits and protective stops keep working.
- **Usage credits can cost money.** If they are turned on in your Claude account, requests past the
  limit are billed, and actrader neither blocks nor detects this. Turn them off or set a monthly
  spend limit on claude.ai under
  [Settings > Usage](https://support.claude.com/en/articles/12429409-manage-usage-credits-for-paid-claude-plans).
- Cost is recorded as "unknown" unless you set `ai.price.*`. With prices set it is an estimate of
  what the API would charge, not a bill.
- The billing rules for this use of a subscription can change.
- The provider's terms do not expressly cover unattended personal use. You decide whether yours
  fits them, and accept that risk by selecting this provider.

### What leaves the machine

Each request runs `claude` once, with every tool disabled, no personal or project settings,
memory, hooks or tool servers, and no saved session.

- **Claude Code adds context to every request that actrader cannot remove: your account email**,
  the date, the operating system, the shell, the working directory (`/`) and the model name.
- The program gets a short allow-list of environment variables. API keys, actrader and exchange
  secrets, proxy variables and `CLAUDE_CODE_OAUTH_TOKEN` are not passed, so a machine that needs a
  proxy or that token cannot use this provider.
- Policy your administrator manages for Claude Code still applies.
- Stopping an Instance ends any request in progress. If actrader itself is killed (`SIGKILL`), a
  request may keep running until it finishes.

## Environment

| Variable | Effect |
|---|---|
| `ACTRADER_AI_API_KEY` | model provider credential, used when `secrets.toml` has none |
| `ACTRADER_CLAUDE_CODE_PATH` | absolute path of the `claude` program, for the `claude_code` provider |
| `ACTRADER_ANTHROPIC_URL` | override the model API base URL; `https://`, or `http://` for loopback hosts only |
| `ACTRADER_HOME` | put configuration in `<home>/config` and state in `<home>/state` |
| `ACTRADER_BINANCE_REST_URL` | override the exchange REST base URL; `http://` only for loopback hosts |
| `ACTRADER_BINANCE_STREAM_URL` | override the exchange stream base URL; `ws://` only for loopback hosts |
| `ACTRADER_LOG` | log filter (`tracing` syntax); default `warn` |

An unusable override exits 2 and starts nothing. At `ACTRADER_LOG=info` the log adds connect, reconnect, backfill
and warm-up events; warnings (shown by default) cover stale data, clock drift, rules-refresh
failures and rate-limit pauses.

## Development

Everything runs through [mise](https://mise.jdx.dev) with the pinned toolchain in `mise.toml`.

```bash
mise install
mise run check       # fmt, clippy -D warnings, hermetic tests, release build
mise run deny        # licences and advisories
mise run test-live   # ignored tests against the real public endpoints (needs network)
mise run test-live-ai  # ignored tests against the real model API (needs network and a credential)
mise run test-e2e    # ignored spawned-binary agent test on loopback stubs (waits up to 5 minutes)
mise run fixtures    # regenerate the indicator oracle fixtures (ignored generator test)
mise run fixtures-audit  # write the v1 audit-trail fixture (refuses to overwrite)
```

The default test suite needs no network: exchanges are faked on loopback. See
`specs/002-exchange-market-data/quickstart.md` for the full validation walk-through.
