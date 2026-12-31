# Research: Settings, Limits, and Strategy Profiles (011)

Phase 0 of the plan. Each item: Decision, Rationale, Alternatives considered. Every
Technical Context unknown is resolved here; no item needs an Operator answer.

Codebase facts these decisions rest on (read at plan time):

- `crates/actrader/src/config/limits.rs` already holds the RP-9 table (`LIMITS: [LimitSpec; 13]`,
  `tightest/default/loosest`, `Unit`) and parses/validates values; `approval_expiry` is bounded at
  1440 min there and against the interval by `check_approval_expiry_vs_interval`.
- `config/resolve.rs` layers `default ← account ← profile ← command line` with `Source` labels;
  `config/ai.rs` already resolves `tiers: BTreeMap<AgentRole, Sourced<ModelTier>>`.
- `config/mod.rs::ProfileName` accepts `[a-z0-9_-]{1,64}`; profiles live at
  `Paths::profile_file(name)` = `<config>/profiles/<name>.toml`.
- `control/desk.rs` is the single per-Instance actor serialising Operator controls (010), with
  record-before-act (`APPEND_ATTEMPTS = 3`) and request-id idempotency.
- `audit/operator_action.rs` (entry v1, envelope `operator_action`) and `RECORD_FORMAT_VERSION = 7`.
- `audit/record.rs` pins `versions.strategy_profile == "trend_following@1"` (`STRATEGY_PROFILE`).
- `approval/request.rs::EXPIRY_CAP = 30 min` is a constant; `instance.rs` builds
  `PolicyLimits::from_resolved(config)` once at start.
- `agents/containment.rs::CONTROL_VOCABULARY` strips control keys from agent output by key name.

---

## R1. Where the per-Instance values live during a run

**Decision**: A new pure module `config/settings.rs` defines `SettingsInForce` (ten limits,
Strategy Profile, four tiers, each `Sourced`) and `SettingsBook` (in-force + at most one pending
value per setting + promotion time). The `SettingsBook` is owned by the existing control desk
actor (010). Consumers (cycle runner, policy input builder, position monitor, approval gate)
read an `Arc<SettingsInForce>` snapshot through a `tokio::sync::watch` channel the desk
publishes on promotion only.

**Rationale**: The desk already serialises Operator requests one at a time in arrival order
(FR-017), already does record-before-act with retries (FR-016), and already remembers outcomes
per request id (FR-013). A `watch` of an immutable snapshot means a cycle clones one `Arc` at its
start and keeps it to the end (FR-011, US1-AS4, US5-AS5); between-cycle checks borrow the current
snapshot, which never contains a pending value (clarify: pending is display-only).

**Alternatives considered**: (a) `RwLock<ResolvedConfig>` mutated in place — rejected: a cycle
could observe a half-updated config and pending would leak into evaluations. (b) A second actor
for settings — rejected (Constitution IX): two serialisers for Operator requests would need
cross-ordering for "stale confirmation" checks the desk already does.

## R2. Promotion point (pending → in force)

**Decision**: The desk computes `promote_at = next candle close of the Instance interval after
the change` using the injected `Clock`, and promotes all pending values at the earlier of
(a) a `CycleStarting` notification the cycle runner sends to the desk **before** it snapshots
settings (scheduled or requested cycle), and (b) a desk timer at `promote_at`. Promotion appends
an `operator_action` status entry `settings_promoted` referencing the original action ids with
`in_force_from` (a status progression, not a new action type in the history list).

**Rationale**: Matches clarify-session rule exactly; Killed/Halted Instances run no cycles but
still promote at the candle close. Sending the notification through the desk channel keeps
ordering: a change that arrives before `CycleStarting` is promoted for that cycle, one after is
pending for the next.

**Alternatives considered**: Promote lazily when a consumer reads — rejected: between-cycle halt
checks would decide promotion timing, and the read-only view could not show "in force from".

## R3. Limit-value representation, notation, precision

**Decision**: Keep `LimitValue = rust_decimal::Decimal` in the percent number (`1` = 1 %) as
`limits.rs` already does. Add `parse_form(key, text)` for the dashboard (number only, unit fixed
by the field) and enforce precision by `Decimal::scale()`: ≤ 2 for `Percent`/`Ratio`, 0 for
`Seconds`/`Minutes`/`Count`; reject empty, non-numeric, negative, exponent notation. Files keep
the 001 notation (`"1%"`, `"60s"`, plain ratio). Saved profiles are written with the same
serializer the file parser round-trips (`"0.5%"`).

**Rationale**: Constitution IV; zero new parsing grammar for files; precision rule is testable
by scale, not by string length.

**Alternatives considered**: Store fractions (`0.01`) — rejected: diverges from 001 files and
from every existing display.

## R4. Loosening direction

**Decision**: `fn direction(spec, in_force, new) -> Change { Loosen, Tighten, Unchanged }` in
`limits.rs`, computed from the sign of `(loosest − tightest)`: for every limit except
`min_reward_to_risk` loosest > tightest so "larger is looser"; for reward-to-risk loosest <
tightest so "smaller is looser". Always compared against the **in-force** value (FR-014).
`position_value_cap` has default = loosest (100 %), so it can only be tightened from default
and loosened back.

**Rationale**: Derived from the table itself, so no per-limit switch can drift from RP-9.

**Alternatives considered**: A hand-written per-limit flag — rejected as duplicate truth.

## R5. Approval-expiry bound and its use

**Decision**: The per-Instance loosest bound is `min(1440, interval minutes)` (existing
`check_approval_expiry_vs_interval`), default `min(30, interval minutes)`. Replace
`approval::request::expires_at(created_at, interval)` with
`expires_at(created_at, interval, expiry_in_force: Duration)` = `min(next close, created_at +
expiry_in_force)`; `EXPIRY_CAP` becomes the default only. The value is read from the in-force
snapshot when the request is created and stored on it (already stored as `expires_at`), so open
requests never change.

**Rationale**: FR-008 and clarify; minimal change to 009's tested function (its tests keep
passing with 30 min passed in).

**Alternatives considered**: Re-computing open requests' expiry — rejected by the spec.

## R6. Placement window

**Decision**: The placement window value is captured into the entry's execution context when the
entry order is created (from the in-force snapshot of the cycle that decided it) and the position
monitor uses that captured value, never the current snapshot.

**Rationale**: Spec: "an entry in flight keeps the window it started with". Today the window is
the RP-9 default threaded from `ResolvedConfig`; capturing it per entry is the smallest change.

**Alternatives considered**: Global read at check time — rejected (would change in-flight
entries).

## R7. Consequence figures for confirmations

**Decision**: A pure module `control/consequence.rs` (sibling to `control/confirm.rs`, which
already computes kill/close figures) with `fn consequence(key, old, new, &ConsequenceFigures) ->
Consequence { lines, floor_rule, figures_used }`. `ConsequenceFigures` carries: Instance capital
(allocation − net realised losses, capped at allocation), capital at UTC-day start, peak equity,
today's realised loss and drawdown, entries today, last price (optional), recent average traded
value per interval (optional, from the market snapshot already held), quote asset, interval.
All arithmetic in `Decimal`, amounts rounded **down** to the quote asset's display precision
(2 dp for USDT) so a stated limit is never larger than the real one. Missing price/volume →
the line says "current figure unavailable" and uses the largest value the new bound permits.

**Rationale**: Pure, unit-testable per limit (SC-002), reuses figures the desk already gathers
for 010 confirmations (`ConfirmFigures`, `LimitFigures`).

**Alternatives considered**: Compute in the dashboard view layer — rejected: the CLI `status`
"looser than default" line needs the same text; one source of truth.

## R8. Confirmation binding and staleness

**Decision**: `POST /api/settings/{key}/preview` returns the classification, warnings, and —
for a loosening — the exact confirmation text plus a `confirm_token` bound to
`(key, in_force_value, new_value, request_id)` and valid 5 minutes (same as 009's
`RAISE_TOKEN_VALIDITY`), drawn from the injected token source. `POST /api/settings/{key}` with
the token applies; if the in-force value differs from the bound one the desk refuses with
`stale` and the new in-force value. The record stores the exact text shown.

**Rationale**: FR-017, US2-AS8; mirrors 009 threshold raise and 010 preview/act shape so the
dashboard JS and guard code are reused.

**Alternatives considered**: Re-sending the text from the browser — rejected: the record must
hold what the server showed, not what a client claims.

## R9. Strategy Profiles as shipped content

**Decision**: Four Markdown files embedded with `include_str!` under
`crates/actrader/src/agents/strategy_profiles/` (`trend_following.md`, `mean_reversion.md`,
`breakout.md`, `discretionary.md`), each with a TOML front-matter block (`name`, `version`,
`parameters` table shown read-only). A `StrategyProfile` enum with `id()` like
`trend_following@1`. The Strategist's prior part `strategy_profile` (already a `PriorKind`)
carries the selected profile's text. `STRATEGY_PROFILE` constant check in `record.rs` is
replaced by validation that the value is one of the shipped `name@version` ids.

**Rationale**: Constitution V (embedded, no asset dir); versioned content; Strategist input is
the only place it lands (FR-024).

**Alternatives considered**: Profile text in the Strategist's system instructions — rejected:
changing profile would change `agent_instructions` version and the prompt cache key per
Instance.

## R10. Discretionary style output

**Decision**: Add `chosen_style: Option<Style>` to the Strategist output struct
(`deny_unknown_fields` kept), where `Style ∈ {trend_following, mean_reversion, breakout}`.
Validation in `agents/outputs.rs`: required and valid when the profile in force is
discretionary; must be absent otherwise (absent-or-null tolerated, any value under a fixed
profile is an invalid output). Invalid → the existing 004 invalid-output path (one retry with
`previous_validation_error`, then no order).

**Rationale**: FR-025; uses the existing typed-output path; no free text interpreted.

**Alternatives considered**: Parse style from rationale text — forbidden by Constitution I.

## R11. Recording: trail format v8

**Decision**: `RECORD_FORMAT_VERSION` 7 → 8. `operator_action` body v1 → v2 adding
`settings: Option<SettingsChange>` and new `action_type` values `limit_change`,
`strategy_profile_change`, `model_tier_change`, `config_profile_saved`,
`config_profile_overwritten`, `config_profile_deleted`, plus status entry `settings_promoted`.
`outcome` adds `pending` (applied, effective from next cycle) and `cancelled_pending`. Decision
Record v8: `versions.strategy_profile` becomes any shipped id, new `strategy_choice
{ profile, version, chosen_style }`, `config` map includes `strategy_profile` and `tier.<role>`.
Order and trade execution entries gain `strategy_profile` (optional; absent in v1–v7 → read as
`trend_following@1`, which is what those versions ran). A refuse-to-overwrite generator writes
fixture `tests/fixtures/audit/trail-v1-…-v8/`; all earlier fixtures still verify.

**Rationale**: FR-039/NFR-10.5; follows the exact pattern of v6→v7 (010). The defaulting rule
is true history, not invention.

**Alternatives considered**: New envelope kind `settings_action` — rejected: spec says the
DM-21 Operator Action type list is extended; one history fold.

## R12. Configuration Profile files and names

**Decision**: Keep the existing location `<config>/profiles/<name>.toml` and 001 file grammar;
add the top-level key `strategy_profile = "breakout"`; tiers use the existing `[ai.tier]`
table already parsed by `config/ai.rs` (keys `market_analyst`, `news_analyst`, `strategist`,
`risk_manager`, values `standard`/`advanced`).
`ProfileName` becomes `[A-Za-z0-9_-]{1,40}`, case-sensitive (spec rule). Write via the existing
`paths::create_0600` pattern: temp file in the same dir with mode 0600 + `rename` (atomic
overwrite). Saving from the dashboard is a desk request (so it is serialised and recorded);
file I/O is done by the desk task, never by the policy path.

**Rationale**: FR-036/FR-038, NFR-3.9; no new format.

**Alternatives considered**: Keep the 64-char lowercase rule — rejected: spec fixes 1–40 with
upper case allowed. Consequence: a hand-written profile whose name is 41–64 chars is refused at
start with the accepted form (recorded in plan Complexity Tracking as a behaviour change).

## R13. CLI `profile` subcommand

**Decision**: `actrader profile list [--json]`, `actrader profile show <name> [--json]`,
`actrader profile delete <name> [--yes]`. Interactive detection via
`std::io::IsTerminal` on stdin (std, no new crate). Delete with an Instance store available
(any Running Instance owner process) is sent through the existing CLI control inbox (010) as a
`config_profile_delete` request so it is recorded; otherwise the CLI deletes the file and logs
the deletion via `tracing`.

**Rationale**: FR-037, NFR-8.4; no new dependency; reuses the inbox.

**Alternatives considered**: `dialoguer` crate — rejected (new dependency for one prompt).

## R14. Dashboard settings page

**Decision**: New route `GET /settings` (server-rendered HTML in the style of
`dashboard/instance_page.rs`, embedded assets), `GET /api/settings` (JSON view), `POST
/api/settings/{key}/preview`, `POST /api/settings/{key}`, `POST /api/settings/profile/preview`,
`POST /api/settings/profile`. All POSTs go through `dashboard/guard.rs` (session secret,
own-origin, own-host). SSE (`/events`) emits a `settings` event on change/promotion so
other screens update and stale forms are detected. Read-only reopen renders the same page with
`controls = false`. History paged at 50 via `?page=n`.

**Rationale**: Reuses 007/009/010 protection and rendering; no client framework (Constitution V,
IX).

**Alternatives considered**: Inline settings in the risk panel — rejected: page must hold 16
rows plus history.

## R15. Agents cannot change settings

**Decision**: Extend `CONTROL_VOCABULARY` with every limit name from `LIMITS` (generated from
the table, not hand-listed), `strategy_profile`, `profile`, `model_tier`, `tier`, `tiers`,
`configuration_profile`. Keep the existing ignored-attempt record and warning. Settings are
written only by the desk; no agent-facing type has a handle to the desk (compile-time:
`agents` and `gateway` modules gain no import of `control`).

**Rationale**: FR-031/FR-032; extends 004 FR-026 path. Note: `chosen_style` is deliberately not
in the vocabulary — it is a typed output label (US3-AS5).

**Alternatives considered**: Free-text scanning — forbidden (Constitution I, existing rule).

## R16. Startup summary and status

**Decision**: `output.rs` startup summary rows already print value + source; add the Strategy
Profile and four tier rows and a `looser than default — <consequence>` suffix for limits whose
direction vs default is `Loosen`, computed by R7 with allocation as capital and no market
figures (largest-permitted fallback). `status` reads the Instance's latest settings snapshot
(persisted in the lifecycle record at start, on every promotion, and on every pending-set change,
with pending values and `promote_at`) and shows source `Operator, dashboard
(<UTC>)` for changed values, plus pending values.

**Rationale**: FR-034.

**Alternatives considered**: Status querying the live process — rejected: `status` must work
for stopped Instances; the persisted snapshot already exists for other fields.

## R17. Testing approach

**Decision**: Unit tests (pure): bounds both sides per limit, precision, direction, consequence
per limit (500 USDT → 25 USDT), promotion timing with fake clock, profile name rule. Integration
tests (`crates/actrader/tests/settings_*.rs`) with existing fakes (`tests/common/fake_binance.rs`,
`fake_anthropic.rs`, `dashboard.rs`, `control.rs`): page rendering, preview/apply, stale token,
duplicate request id, unwritable trail, Killed/Halted change, tighten-below-loss halt after
promotion only, agent control attempts, discretionary style, tier per role in usage records,
profile save/overwrite/delete, CLI profile commands via `assert_cmd`, fixture v8 migration.
Proptest: random in-bound values round-trip through file serializer and parser.

**Rationale**: Constitution III, VI; mirrors 010 test layout.

**Alternatives considered**: Browser tests — rejected; HTML assertions on server-rendered pages
suffice and stay hermetic.
