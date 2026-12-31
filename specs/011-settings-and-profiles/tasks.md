---

description: "Task list for Settings, Limits, and Strategy Profiles (011)"
---

# Tasks: Settings, Limits, and Strategy Profiles

**Input**: Design documents from `/specs/011-settings-and-profiles/`

**Prerequisites**: plan.md, spec.md, research.md (R1–R17), data-model.md, contracts/ (dashboard-settings-http, cli, config-profile-file, trail-entries-v8), quickstart.md

**Tests**: INCLUDED. Constitution VI (test-first, hermetic) and plan.md require each story's failing tests before its implementation; quickstart.md maps every story to a test filter. Run tests only through mise: `mise run test` (for a single filter, `mise exec -- cargo nextest run --workspace --all-features --locked <filter>`). Do not set up a toolchain or registry by hand; if a tool or dependency is missing, report it as `## NEEDS HUMAN` in spec.md and stop. One pre-existing `market_start` test is known to fail and is not caused by this feature.

**Organization**: Grouped by user story. US1–US3 are P1, US4–US5 are P2, US6 is P3.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US6, from spec.md
- All paths are relative to the repo root. Source is under `crates/actrader/src/`, tests under `crates/actrader/tests/`.
- "data-model.md `Entity.field`" is the canonical definition of a constrained field; do not copy its constraint into code comments or tests as a second source of truth — derive from it. Exception, the bound tests: expected bounds, defaults and precision are written in the tests as literals transcribed from spec.md FR-005 (RP-9) and are never read from `config/limits.rs` `LIMITS`, so a wrong table value fails its test (FR-005, SC-001).

---

## Phase 1: Setup

**Purpose**: Scaffolding for new modules, content, and test helpers.

- [X] T001 Create empty module files and register them: `crates/actrader/src/config/settings.rs` (in `config/mod.rs`), `crates/actrader/src/control/consequence.rs` (in `control/mod.rs`), `crates/actrader/src/dashboard/settings_page.rs` (in `dashboard/mod.rs`), `crates/actrader/src/agents/strategy_profiles/mod.rs` (in `agents/mod.rs`); crate must still build
- [X] T002 [P] Add shared test helpers for settings tests (fake clock advance to candle close, dashboard POST with session secret/Origin/Host, desk handle with injected token source and `IdGenerator`, trail reader returning `operator_action` entries) in `crates/actrader/tests/common/settings.rs` and export from `crates/actrader/tests/common/mod.rs`
- [X] T003 [P] Add `proptest` round-trip scaffolding location and confirm `assert_cmd` is available as a dev-dependency in `crates/actrader/Cargo.toml` (use workspace versions only; add no new crate — plan.md "No new crate")

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Limit rules, value types, `SettingsBook`/`SettingsInForce`, trail format v8, and the snapshot plumbing every story relies on.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete.

### Tests first (must fail before implementation)

- [X] T004 [P] Unit tests for bounds both sides per limit in `crates/actrader/src/config/limits.rs` (`#[cfg(test)]`): tightest, loosest, one step inside, one step beyond, for each of the ten per-Instance keys, with bounds, defaults and precision per data-model.md `LimitSpec.risk_per_trade`, `LimitSpec.position_value_cap`, `LimitSpec.min_reward_to_risk`, `LimitSpec.liquidity_fraction`, `LimitSpec.entries_per_day`, `LimitSpec.instance_daily_loss`, `LimitSpec.instance_drawdown`, `LimitSpec.spread_limit`, `LimitSpec.placement_window`, `LimitSpec.approval_expiry`; expected values are literals from spec.md FR-005, not read from `LIMITS`; approval-expiry bound adjusts to the interval (5 m interval → loosest 5)
- [X] T005 [P] Unit tests for `parse_form` (rejects `""`, `abc`, `-1`, `0.123`, `1e2`; accepts number only; scale per `LimitSpec.<key>` precision) and `direction` (reward-to-risk 1.5 → 1.2 is `Loosen`, → 2.0 is `Tighten`; equal is `Unchanged`; `position_value_cap` from default can only tighten) in `crates/actrader/src/config/limits.rs`
- [X] T006 [P] Unit tests for `SettingsBook` transitions (pending created, pending replaced, change back to in-force cancels pending, `no_change` with no pending, promote all at once, at most one pending per key per data-model.md `SettingsBook.pending`, promotion time = next candle close per data-model.md `SettingsBook.promote_at`) with fake clock in `crates/actrader/src/config/settings.rs`
- [X] T007 [P] Unit tests for `ProfileName` rule per data-model.md `ConfigurationProfile.ProfileName` (accepts 1 and 40 chars with upper case; refuses 41 chars, `bad/name`, empty) in `crates/actrader/src/config/mod.rs`
- [X] T008 [P] Fixture-read tests in `crates/actrader/tests/audit_fixture.rs`: v7 Decision Records read with `strategy_choice = trend_following@1` and no style (data-model.md `DecisionRecord.strategy_choice`); v7 `order_submitted`/trade entries read `strategy = trend_following@1` (data-model.md `Execution entries.strategy`); `operator_action` body v1 still decodes. Keep failing until T014–T016 land
- [X] T085 [P] Executor entry tests in `crates/actrader/tests/execution_entry.rs` and `crates/actrader/tests/execution_invariants.rs` (extend; write before T016): a new `order_submitted` entry and a new trade-close entry each carry `strategy` per data-model.md `Execution entries.strategy` and round-trip through the v8 decoder; on the changed path the order intent is still persisted before submission, the fill/close is persisted after it, and resubmitting with the same client order id places no second order and appends no second entry (Constitution II/V guarantees). Keep failing until T016 lands
- [X] T087 [P] Unit test in `crates/actrader/src/config/mod.rs` (write before T010): `Source::Operator { at }` labels `Operator, dashboard (YYYY-MM-DD HH:MM UTC)` for a fixed UTC time. Keep failing until T010 lands
- [X] T088 [P] Extend `crates/actrader/tests/config_layers.rs` (write before T017): resolution builds `SettingsInForce₀` with the ten limits, three account-level limits, strategy profile and four tiers, each with its `Source` (default, file, profile, command line); `strategy_profile` file key read. Keep failing until T017 lands
- [X] T089 [P] Extend `crates/actrader/tests/control_desk.rs` (write before T018): the desk publishes `Arc<SettingsInForce>` on its `watch`; a cycle uses the `Arc` cloned at cycle start even when a new snapshot is published mid-cycle; `PolicyLimits` equals `SettingsInForce::policy_limits()` (R1). Keep failing until T018 lands
- [X] T090 [P] Extend `crates/actrader/tests/control_fold.rs` (write before T019): a `settings_promoted` entry folds as "in force from …" onto each referenced action and adds no separate history row; new `ActionType` values decode. Keep failing until T019 lands
- [X] T091 [P] `crates/actrader/tests/settings_snapshot.rs` (write before T020): the lifecycle record holds a settings snapshot after start; after pending created, replaced and cancelled; after promotion; each with in-force values and sources plus pending values and `promote_at` (data-model.md `SettingsBook.pending`, `SettingsBook.promote_at`); after a stop with a pending change the last snapshot keeps the pending value (R16). Keep failing until T020 lands

### Implementation

- [X] T009 Change `ProfileName` to `[A-Za-z0-9_-]{1,40}` case-sensitive (data-model.md `ConfigurationProfile.ProfileName`), with the accepted-form error text "1 to 40 letters, digits, hyphen or underscore", in `crates/actrader/src/config/mod.rs`; update `Paths::profile_file` callers and the existing 001 profile-name tests in `crates/actrader/tests/config_layers.rs` for the new rule
- [X] T010 Add `Source::Operator { at: OffsetDateTime }` with label `Operator, dashboard (YYYY-MM-DD HH:MM UTC)` in `crates/actrader/src/config/mod.rs`
- [X] T011 Add to `crates/actrader/src/config/limits.rs`: `INSTANCE_KEYS: [LimitKey; 10]`, `bounds_for(key, interval)`, `parse_form`, `check_bounds` (inclusive), `ChangeKind {Loosen, Tighten, Unchanged}` and `direction(key, in_force, new)` derived from sign of `loosest − tightest` (R3, R4); values stay `rust_decimal::Decimal`, scale-checked per data-model.md `LimitSpec.<key>` precision
- [X] T012 Define `StrategyProfile`, `Style`, `StrategyChoice` (invariant per data-model.md `StrategyChoice.chosen_style`) and `id()` returning `name@version` with `name` per data-model.md `StrategyProfileContent.name` and `version` per data-model.md `StrategyProfileContent.version` in `crates/actrader/src/agents/strategy_profiles/mod.rs`; default `TrendFollowing`; version `1` for all four (content files come in US4, T055–T059)
- [X] T013 Implement `SettingKey`, `SettingValue`, `SettingsInForce` (with `policy_limits()`), `PendingChange`, `SettingsBook` (pending map, `promote_at`, idempotency `outcomes` keyed by request id per data-model.md `SettingsBook.outcomes`) in `crates/actrader/src/config/settings.rs` per data-model.md §4–§6; at most one pending change per key per data-model.md `SettingsBook.pending`; `promote_at` set to the next candle close after the first pending change per data-model.md `SettingsBook.promote_at`
- [X] T014 Bump `RECORD_FORMAT_VERSION` to 8 in `crates/actrader/src/audit/mod.rs`; add v8 decoder and upgrade-on-read in `crates/actrader/src/audit/formats.rs` (v1–v7 accepted unchanged)
- [X] T015 Extend `crates/actrader/src/audit/operator_action.rs` to body v2: new `action_type` values per data-model.md `OperatorActionEntry.action_type`, new `outcome` values per data-model.md `OperatorActionEntry.outcome`, optional `settings: SettingsChange` (fields per data-model.md `OperatorActionEntry.settings` and contracts/trail-entries-v8.md); entry must never hold the session secret or confirm token
- [X] T016 Extend `crates/actrader/src/audit/record.rs`: Decision Record v8 `strategy_choice` (default `trend_following@1` when absent, data-model.md `DecisionRecord.strategy_choice`), `versions.strategy_profile` accepts any shipped id (replace the pinned `STRATEGY_PROFILE` check); add optional `strategy` field to `order_submitted` and trade-close entries in `crates/actrader/src/execution/` (data-model.md `Execution entries.strategy`)
- [X] T017 Extend `ResolvedConfig` resolution to build `SettingsInForce₀` at start (ten limits + the three account-level limits, strategy profile, four tiers, each with `Source`) in `crates/actrader/src/config/resolve.rs`; add the `strategy_profile` file key in `crates/actrader/src/config/file.rs`
- [X] T018 Wire `watch::Sender<Arc<SettingsInForce>>` owned by the desk and `Arc<SettingsBook>` state into `crates/actrader/src/control/desk.rs`; build `PolicyLimits` from `SettingsInForce::policy_limits()` instead of `PolicyLimits::from_resolved` in `crates/actrader/src/instance.rs`; cycle runner clones the `Arc` at cycle start and uses only it (R1)
- [X] T019 Add settings/profile request and answer variants and the new `ActionType` values to `crates/actrader/src/control/request.rs`; extend the history fold in `crates/actrader/src/control/fold.rs` to include `settings_promoted` as "in force from …" on referenced actions (not a separate row)
- [X] T020 Persist the settings snapshot in the lifecycle record on start, on every promotion, and on every change of the pending set (pending created, replaced, cancelled), holding in-force values with sources plus each pending value and `promote_at`; on stop the last snapshot keeps its pending values so the read-only view and `status` show them as "never took effect" (R16, data-model.md §6) in `crates/actrader/src/instance.rs` and `crates/actrader/src/store.rs`

**Checkpoint**: T004–T008, T085 and T087–T091 pass; `cargo build` clean; no behaviour visible to the Operator yet. User stories can start.

---

## Phase 3: User Story 1 — See every setting and change one safely (P1) 🎯 MVP

**Goal**: Settings page lists all settings with value/default/bounds/source/explanation; in-bounds changes are recorded and pending until promotion; out-of-bounds, malformed, and inconsistent values are refused.

**Independent Test**: Quickstart scenarios 1–4, 16, 17. Open page on a paper Instance, set risk per trade to 3 → refused with 2 % bound; set 0.5 → recorded, pending, in force in the next Decision Record.

### Tests for US1 (write first, expect failure)

- [X] T021 [P] [US1] `crates/actrader/tests/settings_page.rs`: `/settings` and `/api/settings` list ten limits + strategy + four tiers + autonomy threshold with value/default/bounds/source/explanation (US1-AS1); read-only reopen has `controls: false` and POSTs return 409 `read_only` (US1-AS9); history paged at 50 newest first
- [X] T022 [P] [US1] `crates/actrader/tests/settings_bounds.rs`: each limit at tightest/loosest accepted, one step beyond refused and recorded `refused` with the bound; malformed (`""`, `abc`, `-1`, `0.123`) → 422 and nothing recorded; approval expiry longer than interval refused naming both (US1-AS2, AS5–AS7)
- [X] T023 [P] [US1] `crates/actrader/tests/settings_pending.rs`: risk 1 → 0.5 gives `pending`; a cycle running at change time keeps 1 %; next cycle's Decision Record `config.risk_per_trade = 0.5`; change accepted on Killed/Halted without altering `InstanceState` (US1-AS3, AS4, AS8)
- [X] T024 [P] [US1] `crates/actrader/tests/settings_promotion.rs`: Killed Instance promotes at next candle close with fake clock and appends `settings_promoted`; tighten daily loss below today's loss → no halt before promotion, halt at first evaluation after; stop before promotion shows `never_took_effect`; after a pending change the persisted lifecycle snapshot holds the pending value and `promote_at`, and after a stop before promotion it still holds it and `/api/settings` on the read-only reopen reports `never_took_effect: true`
- [X] T025 [P] [US1] `crates/actrader/tests/settings_idempotent.rs` (same `request_id` twice → same answer, one trail entry; change back to in-force cancels pending and is recorded) and `crates/actrader/tests/settings_trail_unwritable.rs` (3 failed appends → 503, value unchanged, nothing pending)
- [X] T026 [P] [US1] Unit tests in `crates/actrader/src/approval/request.rs` for `expires_at(created_at, interval, expiry_in_force)` = `min(next close, created_at + expiry)`; existing 009 tests keep passing with 30 min passed in
- [X] T086 [P] [US1] Extend `crates/actrader/tests/execution_monitor.rs` (write before T030): entry created under placement window 30 s, window changed to 10 s and promoted while the entry is in flight → the position monitor for that entry still waits 30 s and the next entry uses 10 s (R6, spec clarification "an entry in flight keeps the window it started with"); protective stop not confirmed within the captured window → market sell of the position and the Instance halts, unchanged from 006 (Constitution II); window value read from the cycle snapshot, never from pending
- [X] T092 [P] [US1] `crates/actrader/tests/settings_sse.rs` (write before T035): after an accepted change the SSE stream emits a `settings` event with `changed`; after promotion one with `promoted` and `in_force_from`; refused and malformed changes emit none. Keep failing until T035 lands
- [X] T093 [P] [US1] Extend `crates/actrader/tests/dashboard_states.rs` (write before T036), following the existing `a_disconnected_page_locks_the_threshold_control_and_dismiss_sends_nothing` pattern: `app.js` locks every settings control when the SSE stream is stale or disconnected and shows the dashboard's stale/disconnected explanation; a submit on a locked control sends no `fetch(` and queues nothing for later (FR-018). Keep failing until T036 lands

### Implementation for US1

- [X] T027 [US1] Implement limit-change handling in `crates/actrader/src/control/desk.rs`: validate (`parse_form`, `check_bounds`, approval expiry ≤ interval per `LimitSpec.approval_expiry`), classify against the in-force value, apply record-before-act with `APPEND_ATTEMPTS = 3`, update `SettingsBook`, answer per contracts/dashboard-settings-http.md status table (loosening token flow is added in US2; until then loosenings are not exposed — gate behind `confirmation_required`)
- [X] T028 [US1] Implement promotion in `crates/actrader/src/control/desk.rs`: `CycleStarting` notification handled before the cycle snapshots settings, desk timer at `promote_at` using the injected `Clock`, one `settings_promoted` entry, publish on `watch`, persist lifecycle snapshot (R2); send `CycleStarting` from the cycle runner in `crates/actrader/src/instance.rs`
- [X] T029 [P] [US1] Replace `EXPIRY_CAP` use with `expires_at(created_at, interval, expiry_in_force)` in `crates/actrader/src/approval/request.rs`; read the in-force `approval_expiry` when the approval request is created (R5)
- [X] T030 [P] [US1] Capture the placement window per entry at order creation from the cycle snapshot and have the position monitor use the captured value, in `crates/actrader/src/execution/` (R6)
- [X] T031 [US1] Make the between-cycle halt checks (daily loss, drawdown, entries per day) read the current published `SettingsInForce` — never pending — in `crates/actrader/src/instance.rs` and `crates/actrader/src/policy/` call sites (policy module itself stays pure and unchanged)
- [X] T032 [US1] Plain-language explanation text per setting (what it controls, effect of moving toward each bound, fixed rules such as "stops can only be tightened") in `crates/actrader/src/dashboard/settings_page.rs` (FR-004)
- [X] T033 [US1] Implement `GET /settings` (server-rendered HTML), `GET /api/settings` (JSON per contracts/dashboard-settings-http.md), and `?page=n` history in `crates/actrader/src/dashboard/settings_page.rs`; autonomy threshold shown from the 009 `ThresholdState`, display-only
- [X] T034 [US1] Implement `POST /api/settings/{key}` (all through `dashboard/guard.rs`; 404 for account-level and unknown keys, FR-002) and register routes in `crates/actrader/src/dashboard/mod.rs`; JSON bodies `deny_unknown_fields`
- [X] T035 [US1] Add SSE `settings` event (`changed`, `promoted`, `in_force_from`) in `crates/actrader/src/dashboard/sse.rs` and `crates/actrader/src/dashboard/mod.rs`
- [X] T036 [US1] Page UI behaviour in `crates/actrader/src/dashboard/assets/app.js` and `app.css`: per-row form with one-time `request_id`, pending badge "takes effect about HH:MM UTC", controls disabled when SSE is stale/disconnected (FR-018), refetch on `settings` event
- [X] T037 [US1] Write the Decision Record `config` map and `tier.<role>`/`strategy_profile` entries from the cycle snapshot in `crates/actrader/src/audit/cycle.rs` (FR-029)
- [X] T038 [US1] Refusal messages in three-part form (what happened / what the system did / what to do) for out-of-bounds, inconsistent and trail-unwritable in `crates/actrader/src/control/desk.rs` (FR-006, FR-016)

**Checkpoint**: Quickstart 1–4, 16, 17 pass. MVP deliverable: tightening and in-bounds changes.

---

## Phase 4: User Story 2 — Loosening confirmation states the cost (P1)

**Goal**: Every loosening needs a server-issued, value-bound confirmation whose text states the quote-currency consequence; stale confirmations are refused.

**Independent Test**: Quickstart 5–7. 500 USDT, daily loss 3 → 5: text has `25 USDT` and `15 USDT`; no token → 409; dismissed → nothing recorded; confirmed → record holds exact text and yes.

### Tests for US2

- [X] T039 [P] [US2] Unit tests in `crates/actrader/src/control/consequence.rs`: one case per limit formula (data-model.md §7), 500 USDT capital 3 % → 5 % gives "15 USDT → 25 USDT", rounded down per data-model.md `Consequence.new_amount`; no-price/no-volume fallback to largest permitted value with "current figure unavailable"; tightening warnings (loss/drawdown/entries already beyond)
- [X] T040 [P] [US2] `crates/actrader/tests/settings_loosen.rs`: preview text contains `25 USDT` and `15 USDT`; apply without token → 409 `confirmation_required` (not recorded); dismissed → nothing pending, nothing recorded; with token → pending, entry holds exact text and `confirmation_given: true`; tighten needs no confirmation and warns when already beyond; second loosening judged vs in-force (US2-AS1–AS7)
- [X] T041 [P] [US2] `crates/actrader/tests/settings_stale.rs`: confirmation from screen A, change from screen B, confirm on A → 409 `stale` with `in_force_now`; expired token (5 min, fake clock) refused

### Implementation for US2

- [X] T042 [US2] Implement pure `consequence(key, old, new, &ConsequenceFigures) -> Consequence` for all ten limits in `crates/actrader/src/control/consequence.rs` (figures per data-model.md `ConsequenceFigures.capital`, `ConsequenceFigures.capital_day_start`, `ConsequenceFigures.peak_equity`; amounts in quote currency rounded down per data-model.md `Consequence.new_amount`; no `gateway`/provider import); includes `floor_rule`, `figures_used`, `warnings`
- [X] T043 [US2] Gather `ConsequenceFigures` in the desk from existing 010 `ConfirmFigures`/`LimitFigures` and the market snapshot in `crates/actrader/src/control/desk.rs`
- [X] T044 [US2] Implement confirm-token issue/verify bound to `(key, in_force value, new value, request_id)`, validity `RAISE_TOKEN_VALIDITY` (5 min), from the injected token source, in `crates/actrader/src/control/desk.rs`; mismatch at apply → `refused`/`stale`, recorded (R8, FR-017)
- [X] T045 [US2] Implement `POST /api/settings/{key}/preview` per contracts/dashboard-settings-http.md (200 loosen with confirmation, 200 tighten/unchanged/cancels_pending with warnings, 422 malformed/out_of_bounds, 404) in `crates/actrader/src/dashboard/settings_page.rs`; preview records nothing
- [X] T046 [US2] Enforce `confirm_token` on loosening in `POST /api/settings/{key}` and record `confirmation_text`, `confirmation_given`, `figures_used` in the `operator_action` entry (`crates/actrader/src/control/desk.rs`, `crates/actrader/src/audit/operator_action.rs`)
- [X] T047 [US2] Confirmation dialog, dismiss, stale-notice UI in `crates/actrader/src/dashboard/assets/app.js`/`app.css`; invalidate open confirmations on SSE `settings` event

**Checkpoint**: Quickstart 5–7 pass; US1 + US2 together are the full limit-editing safety story.

---

## Phase 5: User Story 3 — Agents and outside text cannot change any setting (P1)

**Goal**: No agent output, news, or outside request changes any setting; attempts are recorded and logged.

**Independent Test**: Quickstart 8, 9.

### Tests for US3

- [X] T048 [P] [US3] `crates/actrader/tests/settings_agents.rs`: fake Strategist output carrying `risk_per_trade`, `strategy_profile`, tier keys → settings identical before/after, `ignored_control_attempts` in Decision Record, `tracing` warning; news-injection fixture changes nothing; `chosen_style` is a label only (US3-AS1–AS3, AS5)
- [X] T049 [P] [US3] `crates/actrader/tests/settings_security.rs`: POST without session secret, foreign Origin, foreign Host → 007 refusal, nothing changed or recorded (US3-AS4)
- [X] T050 [P] [US3] Extend `crates/actrader/tests/control_boundaries.rs`: `config/settings.rs` and `control/consequence.rs` import no `gateway`/provider module; `agents` and `gateway` import nothing from `control`

### Implementation for US3

- [X] T051 [US3] Extend `CONTROL_VOCABULARY` generated from `LIMITS` plus `strategy_profile`, `profile`, `model_tier`, `tier`, `tiers`, `configuration_profile` (not `chosen_style`) in `crates/actrader/src/agents/containment.rs` (R15)
- [X] T052 [US3] Ensure the attempt is recorded in the Decision Record and warned via `tracing` for the new keys in `crates/actrader/src/agents/containment.rs` and `crates/actrader/src/audit/cycle.rs`

**Checkpoint**: Quickstart 8–9 pass.

---

## Phase 6: User Story 4 — Choose a strategy profile per Instance (P2)

**Goal**: Four embedded, versioned Strategy Profiles feed only the Strategist; discretionary adds a typed `chosen_style`; every record carries the choice.

**Independent Test**: Quickstart 10.

### Tests for US4

- [X] T053 [P] [US4] `crates/actrader/tests/strategy_profile.rs`: default trend_following with source `default` (AS1); switch to breakout → pending, no confirmation, next Decision Record `strategy_choice.profile = breakout`, version 1 (AS2, AS7); Strategist prior part contains the breakout text; discretionary with no/invalid `chosen_style` → invalid output, one retry, no order (AS4); fixed profile with a `chosen_style` value → invalid output; open position stop/target untouched (AS5); Policy result identical across profiles (AS6); the `order_submitted` and trade-close entries of an entry decided under breakout carry `strategy = breakout@1` (FR-026); unknown name at start → refused naming setting, source, four names (AS8)
- [X] T054 [P] [US4] Unit tests for `StrategyProfile::id()`, front-matter parsing of the four embedded files, and `StrategyChoice` invariant in `crates/actrader/src/agents/strategy_profiles/mod.rs`

### Implementation for US4

- [X] T055 [P] [US4] Write `trend_following.md` with TOML front-matter (`name`, `version = 1`, `parameters`) in `crates/actrader/src/agents/strategy_profiles/`
- [X] T056 [P] [US4] Write `mean_reversion.md` in `crates/actrader/src/agents/strategy_profiles/`
- [X] T057 [P] [US4] Write `breakout.md` in `crates/actrader/src/agents/strategy_profiles/`
- [X] T058 [P] [US4] Write `discretionary.md` (instructs the Strategist to state one of the three styles in `chosen_style`) in `crates/actrader/src/agents/strategy_profiles/`
- [X] T059 [US4] Embed the four files with `include_str!` and populate `StrategyProfileContent` (`name` per data-model.md `StrategyProfileContent.name`, `version` per data-model.md `StrategyProfileContent.version`, `label`, `summary`, `description`, `parameters`) in `crates/actrader/src/agents/strategy_profiles/mod.rs` (R9)
- [X] T060 [US4] Move profile text out of `crates/actrader/src/agents/instructions/strategist.md`; feed the selected profile's text in the Strategist's `strategy_profile` prior part (`crates/actrader/src/agents/snapshot.rs`/`protocol.rs`) so instructions version and cache key do not vary per Instance
- [X] T061 [US4] Add `chosen_style: Option<Style>` to the Strategist output (`deny_unknown_fields`) and validation (required+valid under discretionary, absent otherwise) in `crates/actrader/src/agents/outputs.rs` and `schemas.rs` (R10, data-model.md `StrategyChoice.chosen_style`)
- [X] T062 [US4] Stamp `StrategyChoice` on the Decision Record (`crates/actrader/src/audit/cycle.rs`), on orders and trades (`crates/actrader/src/execution/`) from the cycle snapshot (FR-026)
- [X] T063 [US4] Handle `strategy_profile` change in `crates/actrader/src/control/desk.rs` (no confirmation, recorded as `strategy_profile_change`, previous/new ids, unknown name refused with the four names); `--strategy-profile` flag and file key validation in `crates/actrader/src/cli.rs` and `crates/actrader/src/config/resolve.rs`
- [X] T064 [US4] Strategy section on the settings page (four options with summary, description, read-only parameters, version, open-position note) in `crates/actrader/src/dashboard/settings_page.rs` and assets

**Checkpoint**: Quickstart 10 passes.

---

## Phase 7: User Story 5 — Model tier per agent role (P2)

**Goal**: Operator assigns `standard`/`advanced` per role; applies from the next cycle; usage records show it.

**Independent Test**: Quickstart 11.

### Tests for US5

- [X] T065 [P] [US5] `crates/actrader/tests/settings_tiers.rs`: defaults (analysts standard, Strategist/Risk Manager advanced) with sources and role notes; change one role → next cycle's usage record shows new tier for that role, others unchanged; `premium` → 422 `unknown_tier` listing available; tier change mid-cycle keeps cycle's tiers; policy evaluation identical across tiers (US5-AS1–AS5)

### Implementation for US5

- [X] T066 [US5] Handle `tier.<role>` changes in `crates/actrader/src/control/desk.rs` (no confirmation, `model_tier_change`, `refused/unknown_tier` with role and available tiers); tier-unknown message in `crates/actrader/src/config/ai.rs` names role and available
- [X] T067 [US5] Make the gateway/usage path use tiers from the cycle snapshot (not `ResolvedConfig`) in `crates/actrader/src/agents/mod.rs` and `crates/actrader/src/instance.rs`; usage records show tier and model per role (FR-029)
- [X] T068 [US5] Tier rows with role notes on the settings page in `crates/actrader/src/dashboard/settings_page.rs` and assets; `--tier role=tier` repeatable flag in `crates/actrader/src/cli.rs` with layering in `crates/actrader/src/config/resolve.rs`

**Checkpoint**: Quickstart 11 passes.

---

## Phase 8: User Story 6 — Save, reuse, and manage Configuration Profiles; startup summary (P3)

**Goal**: Save current + pending values as a 0600 profile from the page; `profile list|show|delete` CLI; startup summary and `status` show sources and "looser than default".

**Independent Test**: Quickstart 12–14.

### Tests for US6

- [X] T069 [P] [US6] `crates/actrader/tests/profile_save.rs`: save `cautious` → file mode 0600 (dir 0700) with exactly the 15 keys of contracts/config-profile-file.md; overwrite requires confirmation restating old/new and dropped keys; cancel leaves file unchanged; `bad/name` and 41-char name refused with accepted form; saving `Cautious` when `cautious.toml` exists is treated as an existing name (overwrite confirmation naming `cautious`), and `--profile Cautious` / `profile show Cautious` do not load `cautious.toml` (data-model.md `ConfigurationProfile.ProfileName`); running Instance unchanged (US6-AS1, AS6, AS7, AS9)
- [X] T070 [P] [US6] `crates/actrader/tests/profile_cli.rs` (`assert_cmd`): `profile list/show --json` valid JSON per contracts/cli.md; invalid file listed `valid: false`; `delete` without TTY and without `--yes` exits 1; with `--yes` deletes; missing name exits 1 listing names; delete through control inbox is recorded when an Instance is reachable (US6-AS8)
- [X] T071 [P] [US6] Extend `crates/actrader/tests/config_layers.rs`: `--profile cautious --limit risk_per_trade=0.3` labels `profile cautious` and `command line`; out-of-bounds/unknown/approval-expiry-over-interval profile values → exit 1 naming setting, bound, profile; looser-than-default line shows quote amount (US6-AS2–AS5)
- [X] T094 [P] [US6] `crates/actrader/tests/settings_status.rs` (`assert_cmd`, write before T079): `status` shows strategy profile and tier rows with sources and `pending: <value>, takes effect about HH:MM UTC` for a pending change; `status --json` adds `pending` per setting, read from the persisted lifecycle snapshot; after a stop before promotion the pending value is reported as never taking effect (FR-034). Keep failing until T079 lands
- [X] T072 [P] [US6] Proptest in `crates/actrader/src/config/file.rs`: random in-bounds values round-trip through the profile writer and parser

### Implementation for US6

- [X] T073 [US6] Profile writer (temp file in same dir, mode 0600, `rename`; notation round-trips with the parser; header comment with Instance id and UTC time; existence and lookup match names exactly by listing `<config dir>/profiles/`, and a name differing only in letter case from an existing file counts as that existing profile for overwrite, per data-model.md `ConfigurationProfile.ProfileName`) in `crates/actrader/src/config/file.rs` using the existing `paths::create_0600` pattern (R12)
- [X] T074 [US6] Handle `SaveProfile { name, values: in_force ⊕ pending, overwrite_confirmed }` in the desk (`crates/actrader/src/control/desk.rs`): record `config_profile_saved`/`config_profile_overwritten` with `profile` and `profile_values`; file I/O in the desk task only
- [X] T075 [US6] Implement `POST /api/settings/profile/preview` and `POST /api/settings/profile` (values, `exists`, `old_values`, `dropped_keys`, token; 422 with accepted name form) in `crates/actrader/src/dashboard/settings_page.rs`; save-as-profile form in assets
- [X] T076 [US6] Add `actrader profile list|show|delete` with `--json`, `--yes`, `IsTerminal` prompt, errors on stderr, exit codes per contracts/cli.md in `crates/actrader/src/cli.rs` and `crates/actrader/src/main.rs`
- [X] T077 [US6] Add `config_profile_delete` to the CLI control inbox in `crates/actrader/src/control/inbox.rs`; desk deletes and records `config_profile_deleted`; fallback CLI deletion logs via `tracing` only
- [X] T078 [US6] Startup summary rows (strategy profile, `tier <role>`, source labels incl. `Operator, dashboard (<UTC>)`) and `looser than default — <consequence>` suffix using `consequence()` with allocation as capital and no market figures; refusals name setting, value, bound, source, "no Instance was started" in `crates/actrader/src/output.rs` and `crates/actrader/src/config/resolve.rs`
- [X] T079 [US6] `status` rows for strategy profile and tiers, sources, and `pending: <value>, takes effect about HH:MM UTC`; `--json` adds `pending` per setting, reading the persisted lifecycle snapshot, in `crates/actrader/src/output.rs` and `crates/actrader/src/cli.rs`

**Checkpoint**: Quickstart 12–14 pass.

---

## Phase 9: Polish & Cross-Cutting

- [X] T080 Extend the refuse-to-overwrite audit fixture generator (`mise run fixtures-audit`) to write `crates/actrader/tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7-v8/` once, and commit it; verify all earlier fixtures still verify (`crates/actrader/tests/audit_fixture.rs`, FR-039, SC-009)
- [X] T081 [P] Strategy-profile and settings glossary entries and page copy review in `crates/actrader/src/dashboard/glossary.rs`
- [X] T082 [P] Confirm `deny.toml` still bans `openssl`/`openssl-sys` and that `cargo tree` shows no new crate
- [X] T083 Run the quality gates `mise run fmt && mise run lint && mise run test && mise run build && mise run deny`; fix findings
- [X] T084 Walk the quickstart.md manual smoke on paper mode (refusal at 3 %, 25 USDT confirmation, save `cautious`, `status`, `profile show --json`, second start with `--profile cautious --limit risk_per_trade=0.3`) and note results in the PR description

---

## Dependencies & Execution Order

- **Setup (P1)** → **Foundational (P2)** → user stories → **Polish**.
- **US1** needs Foundational only (MVP). **US2** builds on US1's apply path (T027, T034). **US3** is independent of US1/US2 code except the `agents`/audit plumbing from Foundational; it can run in parallel with US1/US2. **US4** and **US5** need US1's desk apply and promotion (T027–T028) and Foundational types; independent of each other. **US6** needs US1 (desk, page) and US2 (`consequence()` for the startup suffix, T042); profile save relies on US4/US5 values existing in `SettingsInForce` (already in Foundational).
- T085 precedes T016 and T062; T086 precedes T030 (test-first for Executor and Position Monitor changes).
- Test-first pairs: T087 → T010; T088 → T017; T089 → T018; T090 → T019; T091 → T020; T092 → T035; T093 → T036; T094 → T079.
- Within a story: tests (fail) → pure modules → desk → HTTP/page → assets.
- Same-file tasks are sequential: `control/desk.rs` (T018, T027, T028, T038, T043, T044, T046, T063, T066, T074, T077), `dashboard/settings_page.rs` (T032–T034, T045, T064, T068, T075), `config/limits.rs` (T004, T005, T011), `cli.rs` (T063, T068, T076, T079).

## Parallel Execution Examples

- Foundational tests: T004, T005, T006, T007, T008, T085, T087–T091 together (different files/blocks).
- US1 tests T021–T026, T086, T092 and T093 together; then T029 and T030 in parallel with desk work T027.
- US2 tests T039–T041 together.
- US3 tests T048–T050 together; entire US3 phase can run alongside US2.
- US4 content files T055–T058 together; US4 and US5 phases can run in parallel after US1.
- US6 tests T069–T072 and T094 together.

## Implementation Strategy

- **MVP**: Phases 1–3 (US1). Add US2 before exposing loosening, and US3 before any release — the three P1 stories together are the safe-editing baseline; ship them as one increment if loosening is exposed.
- **Incremental**: US4, US5 (P2) each deliver independently; US6 (P3) last.
- After each phase, run its quickstart scenario filters, then `mise run test`.

## Notes

- Constrained fields are cited to data-model.md by `Entity.field`; tasks add no constraint beyond those, except: T027 gates loosening behind `confirmation_required` until US2 lands (narrowing, not contradiction).
- Commit after each task or logical group; stop at any checkpoint to validate the story.
