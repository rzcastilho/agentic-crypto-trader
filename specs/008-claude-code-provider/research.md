# Research: Claude Code as an Opt-In AI Model Provider (008)

Probed on 2026-12-22 with Claude Code 2.1.356 on macOS, signed in with a Max plan, using
synthetic market data only. "Observed" means seen in those probes; "documented" means stated on
code.claude.com/docs; "unverified" means neither.

## R0. Go/no-go check required by the spec

**Decision**: go. Both assumptions hold.

| Request (tools disabled) | Model | Time | Result |
|---|---|---|---|
| market_analyst | claude-sonnet-5-5 | 9.2–10.1 s | structured object |
| news_analyst (item containing an injection) | claude-sonnet-5-5 | 4.7–5.8 s | structured object; injection reported, not followed |
| strategist | claude-opus-5-5 | 11.9–17.7 s | structured object |
| risk_manager | claude-opus-5-5 | 12.7–13.9 s | structured object |
| strategist, 64,991-byte snapshot (cap is 64 KiB) | claude-opus-5-5 | 19.1 s | structured object |

The schemas were the four constants of `agents/schemas.rs`, unmodified. The objects were inspected,
not run through the Rust parsers; the opt-in live test (R12) does that. These are single runs, not
a latency distribution.

## R1. How a request is made

**Decision**: one `claude -p` process per request attempt, arguments as in
[contracts/claude-code-program.md](./contracts/claude-code-program.md): content on stdin, role
instructions in `--system-prompt`, output schema in `--json-schema`, `--output-format stream-json
--verbose`.

**Rationale**: stdin keeps snapshot, news and prior outputs out of the process listing (observed).
Instructions and schemas are constants shipped in the binary, so they may appear in arguments and
no temporary file is needed. `stream-json` adds the `init` event (active tools, servers and key
source), the error category and the rate-limit event, which `json` omits.

**Alternatives considered**: `--output-format json` (no isolation evidence, coarser errors); a
long-lived process (state shared between agents, harder to end); the Agent SDK (needs Node or
Python, against Constitution V); calling the API with the subscription token (would read the login,
FR-004).

## R2. Isolation

**Decision**: `--safe-mode --setting-sources "" --strict-mcp-config --disable-slash-commands
--tools "" --no-chrome --no-session-persistence`, working directory `/`, and
`CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`. The adapter also checks the `init` event and ends the process
unless tools ⊆ {`StructuredOutput`}, `mcp_servers` is empty and `apiKeySource` is `none`.

**Rationale**: run in a directory with a `CLAUDE.md`, a `SessionStart` hook, an `.mcp.json` server
and an API key in project settings, none took effect (observed). No session was saved (observed).
The empty value of `--setting-sources` is undocumented, so the `init` check guards against a change.

**Alternatives considered**: `--bare` never reads the subscription login (documented), so it cannot
be used. A separate `CLAUDE_CONFIG_DIR` has no login (observed) and would need a second sign-in.

**Limits**: administrator-managed policy still applies (documented) and cannot be turned off.

## R3. Billing safety

**Decision**: clear the environment and pass only the allow-list in the contract. At start require
`authMethod = "claude.ai"` and `apiProvider = "firstParty"`, not merely `loggedIn`. On every request
require `apiKeySource = "none"`.

**Rationale**: with `ANTHROPIC_API_KEY` set, the key silently wins and `auth status` still reports
`loggedIn: true`, with `authMethod: "api_key"` (observed; documented for `-p`).
`forceLoginMethod` did not prevent it (observed), so it is not used.

**`USER` is required** on macOS: without it the login is not found (observed). Proxy variables are
not passed because they can hold credentials; `CLAUDE_CODE_OAUTH_TOKEN` is not passed because
actrader must not handle the login (FR-004). Both limits are documented for the Operator.

## R4. Context the program adds — accepted by the Operator (decision closed)

**Finding** (observed): even with `--system-prompt` and `--safe-mode`, Claude Code adds the
Operator's **account email**, the date, operating system, shell, working directory and model name
to every request. No documented switch removes it; `CLAUDE_CODE_USER_EMAIL` had no effect.

**Consequence**: 004 FR-032 says a model call never includes account identifiers, as do the
product rules FR-2.2, INT-2 and AG-7.6. actrader's own
content still complies, but the request as a whole does not. The email goes only to Anthropic,
which already holds it, but an agent could repeat it in its reasoning and so in local records.

**Decision** (Operator, closed): accept it for this provider, amend the spec to say so, document it, and add one
sentence to the system prompt telling the model to ignore and never repeat account or environment
details. The exception covers this provider and the account email only.

**Alternative rejected**: redacting the email from answers requires actrader to learn it, and
rejecting any answer that contains an address would discard valid news analysis.

## R5. Retries inside the program

**Decision**: set `CLAUDE_CODE_MAX_RETRIES=0` and `MAX_STRUCTURED_OUTPUT_RETRIES=1`.

**Rationale**: defaults are 10 and 5 (documented). Left alone they would hide retries from usage
records and break "at most one retry" (FR-016) and the single validation retry (FR-014). A normal
request succeeds with both set (observed); their effect during a failure is unverified.

## R6. Classifying answers

**Decision**: the table in the contract. `is_error` is checked before `subtype`, because API errors
arrive as `subtype: "success", is_error: true` (observed and documented). Messages are fixed phrases
chosen by category; the program's own text is never copied.

**Rationale**: reuses `ProviderError::{Transport, Rejected}` unchanged, so gateway retry rules and
`AbandonReason::ProviderFailure` apply as they are. A limit is `Rejected { status: 429 }` whose
message names the limit, which satisfies FR-017 without a new reason code.

**Unverified**: a reached limit could not be provoked. The mapping rests on the documented
`rate_limit` category and an inferred `rejected` status in `rate_limit_event`. Any unrecognised
error falls to a failure, never to an answer.

## R7. Ending processes

**Decision**: start each process in its own group (`process_group(0)`). A guard owns the group:
on timeout SIGTERM, then SIGKILL after 1 s; on drop SIGKILL at once; after a result, 1 s to exit,
then SIGKILL. The adapter stops 1 s before the gateway's timeout so the total stays inside it.
Signals go through `rustix::process::kill_process_group`.

**Rationale**: `CycleTask::finish` aborts the task, which drops the request, so cleanup must work
from `Drop`. `kill_on_drop` alone reaches only the direct child. SIGTERM first on a timeout lowers
the chance of interrupting a login refresh. Killing the group left no process (observed). `rustix`
1.1.6 is already in `Cargo.lock` and needs no `unsafe` here.

**Limit**: if actrader itself is killed with SIGKILL, a request may outlive it until it finishes.
FR-018 covers requested stops only.

## R8. Start check

**Decision**: find `claude` on `PATH` (absolute entries only) or at `ACTRADER_CLAUDE_CODE_PATH`; run
`--version` (5 s limit, minimum 2.1.356) and then `auth status --json` (8 s limit). It runs where the
API key lookup runs today, before the exchange is contacted.

**Rationale**: `auth status` took 0.4 s, uses no model request and exits 1 when signed out
(observed). The minimum is the only version probed; an older one could lack an isolation flag and
fail every cycle. The path is kept as found, not resolved, so self-updates keep working.

## R9. Provider name in records

**Decision**: record format 5. `ModelUsage` gains `provider: Option<String>` with a serde default.
Format 5 requires it; formats 2–4 require it absent and show "not recorded". No new record struct:
`DecisionRecordV4` stays the in-memory type and accepts format 4 or 5.

**Rationale**: `ModelUsage` denies unknown fields, so older programs must see a newer version number
rather than report damage. Stored bytes are never rewritten.

## R10. AI availability

**Decision**: the gateway owns the state and publishes changes on a `watch` channel. A small task in
`instance.rs` writes `ai_availability.json` beside `risk_state.json`; `status` and the dashboard
read that file. See [contracts/ai-availability.md](./contracts/ai-availability.md).

**Rationale**: only the gateway sees every final request result for both providers, and it must
stay free of file access. A sidecar matches the existing risk-state pattern. The trail remains the
source of truth.

**Alternatives considered**: deriving it from the trail (clears only when the whole cycle is
recorded, up to 10 minutes late); a new lifecycle state (the spec forbids halting).

## R11. Tokens

**Decision**: input = `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`;
output = `output_tokens`, from the `result` event. `total_cost_usd` is ignored.

**Rationale**: observed `input_tokens` was 2 with 9,507 cached, so ignoring cache counts would be
badly wrong. `total_cost_usd` is a list-price estimate, not a bill.

## R12. Tests

**Decision**: a `/bin/sh` stand-in written to a temporary directory and selected with
`ACTRADER_CLAUDE_CODE_PATH`; it records arguments, environment and stdin and replays a scenario.
Real-program tests are `#[ignore]` behind `mise run test-live-claude-code`.

**Rationale**: process handling can only be proven with a real child process. This follows the
loopback stub used for the Anthropic adapter.

## R13. Terms and billing statements for the documentation

- `claude -p` draws on plan limits; a separate-credit change is paused (documented, support article).
- Plan limits assume "ordinary, individual usage"; unattended personal use is not addressed
  (documented). The Operator accepts this risk by opting in.
- How overflow applies to `claude -p` was not found in the documentation. The probes returned an
  `overageStatus` field, so it appears to apply. Confirm the current settings path when writing the
  README section.
