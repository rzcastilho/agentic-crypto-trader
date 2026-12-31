---

description: "Task list for AI Spend Tracking and Caps (012)"
---

# Tasks: AI Spend Tracking and Caps

**Input**: Design documents from `/specs/012-ai-spend-controls/`

**Prerequisites**: plan.md, spec.md, research.md (R1–R13), data-model.md, contracts/ (`cli.md`, `dashboard-costs-http.md`, `trail-entries-v9.md`), quickstart.md

**Tests**: INCLUDED. Required by spec FR-029 and Constitution III/VI (test-first, hermetic, exact-boundary cases). Write each story's tests first and see them fail before implementing. All tests use the fake provider with scripted usage and the injected `Clock`; no network.

**Organization**: Grouped by user story (spec.md priorities). Quickstart scenario numbers are written `QS#`.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US7 (spec.md); Setup, Foundational and Polish tasks carry no label

## Path Conventions

Single Cargo workspace crate. All paths are relative to the repo root; `src/` means `crates/actrader/src/` and `tests/` means `crates/actrader/tests/`. Constrained-field citations name `data-model.md` and `Entity.field` (for example `data-model.md` `DailySpendCap.value`); the canonical constraint is not restated unless a task narrows it.

---

## Phase 1: Setup

**Purpose**: Module skeleton and shared test helpers.

- [X] T001 Create `crates/actrader/src/spend/mod.rs` with constants `WARN_PCT = 2`, `HALT_PCT = 5`, the worst-case allowances (`65_536` input units, `16_000` output units, `6` invocations), the `Enforcement` enum (`Full`, `Partial { unpriced }`, `NotEnforced`; `data-model.md` §7), and empty submodule declarations `ledger`, `estimate`, `guard`, `precheck`; add `pub mod spend;` to `crates/actrader/src/lib.rs`
- [X] T002 [P] Add scripted-usage helpers to `crates/actrader/tests/common/spend.rs` (and `pub mod spend;` in `tests/common/mod.rs`): fake provider reporting fixed input/output units per role, per-tier price fixtures (`standard` 1/4, `advanced` 5/25), injected clock set to a UTC instant, helper to append usage entries to a temp trail with a given cost and `at`

---

## Phase 2: Foundational (blocking prerequisites)

**Purpose**: Trail format v9, ledger, price plumbing, cap configuration key and the spend halt rules, all shared by several stories.

**⚠️ CRITICAL**: No user story work starts until this phase is complete.

- [X] T003 Write the v8 → v9 fixture test first: add `tests/fixtures/audit/v8_to_v9/` (a committed v8 trail with usage entries, one with no computable cost) and extend `tests/audit_fixture.rs` to assert the trail verifies, reads as v9 with the new fields absent, and recomputed spend figures treat the uncomputable usage as unknown (QS24; `contracts/trail-entries-v9.md`)
- [X] T004 Bump `RECORD_FORMAT_VERSION` 8 → 9 in `crates/actrader/src/audit/mod.rs` and add to `crates/actrader/src/audit/record.rs`: the Decision Record `ai_spend` block (fields and `cycle_mode` values per `data-model.md` §11 and `CycleMode` §9), the `ai_spend_event` entry (`kind` values per `data-model.md` §13), and the `ai_spend_skip` entry (`contracts/trail-entries-v9.md`); every `figures` amount is a decimal string
- [X] T005 Implement v8 → v9 migration-on-read in `crates/actrader/src/audit/formats.rs` (readers accept v1–v9; v1–v8 entries get the new fields absent); make T003 pass
- [X] T006 [P] Write unit tests first (body round-trip, action body v2 → v3 records migration reads older actions unchanged; must fail), then add Operator Action types `AiPriceChange`, `AiDailyCapChange`, `ResumeAiSpend` (bodies per `data-model.md` §12; action body v3, records migration) in `crates/actrader/src/audit/operator_action.rs`
- [X] T007 [P] Write unit tests and `proptest` properties first, then implement `SpendFigure` and `SpendLedger` in `crates/actrader/src/spend/ledger.rs`: entries `{at, cost: Option<Decimal>, role, cycle_id, trade_id}`, replay from every usage entry of the Instance trail, append on usage write, pure queries taking `now` for cycle, trade, UTC day, since start, per role, and rolling 30 days (`now − 720 h < at ≤ now`, `data-model.md` `SpendFigure.known_sum`, `SpendFigure.requests`, `SpendFigure.unknown`); unknown cost is counted in `unknown` and never added to `known_sum`; the `entry_invocations_blocked` flag (`data-model.md` §4); invariants: window boundary, per-scope sums equal total, order independence
- [X] T008 Write unit tests first in `crates/actrader/src/config/resolve.rs` and `crates/actrader/src/cli.rs` (`#[cfg(test)]`: layer precedence and source labels, `0`, `-1`, `1.234`, above-allocation and malformed values each rejected with the three-part error, `ai.spend_warning_pct`/`ai.spend_halt_pct` rejected as unknown keys; must fail), then add the `ai.daily_spend_cap` key to `crates/actrader/src/config/ai.rs` and `crates/actrader/src/config/resolve.rs` (layers, validation per `data-model.md` `DailySpendCap.value`, source labels per `DailySpendCap.source`; the `≤ allocation` check uses the resolved allocation) and the `--ai-daily-cap <DECIMAL>` option in `crates/actrader/src/cli.rs` (source label `command line`); malformed/over-precision/non-positive/above-allocation values return a three-part error naming `ai.daily_spend_cap` / `--ai-daily-cap` and the accepted form; `ai.spend_warning_pct` and `ai.spend_halt_pct` stay unknown keys (FR-010, FR-030)
- [X] T009 Write unit tests first in `crates/actrader/src/config/settings.rs` (`#[cfg(test)]`: price and cap bounds, price change never a loosening, cap raise a loosening, cap lowering a tightening, unchanged value classified `unchanged`; must fail), then add `SettingKey::Price(tier, kind)` and `SettingKey::DailySpendCap` to `crates/actrader/src/config/settings.rs`: bounds per `data-model.md` `PriceSetting.input_per_mtok`, `PriceSetting.output_per_mtok` and `DailySpendCap.value`; task-specific rule: a price change is never a loosening (research R2), a cap raise is a loosening and a cap lowering a tightening; changes take effect at the 011 promotion point only
- [X] T010 Write unit tests first in `crates/actrader/src/gateway/usage.rs` (`#[cfg(test)]`: `PriceTable` built from a settings snapshot, a price changed after the snapshot does not affect that cycle's table and applies to the next; must fail), then update `crates/actrader/src/gateway/usage.rs`: build a per-cycle `PriceTable` from the settings snapshot taken at cycle start (so mid-run price changes apply from the next cycle), and change "USD" wording in comments and messages to "quote asset"
- [X] T011 Add `HaltRule::AiSpendDailyCap` (resume `DailyReset`) and `HaltRule::AiSpend30Day` (resume `Operator`, latched) to `crates/actrader/src/policy/risk_state.rs` (`data-model.md` §8), plus `InstanceRiskState.ai_spend_30d_armed` (initially `true`) and `ai_spend_warning` (initially `false`); sidecar format 2 → 3, v1/v2 read with the stated defaults then recomputed from the trail; halts are independent reasons (FR-018); unit tests for sidecar migration and independence from other halts first

**Checkpoint**: Foundation ready — user stories can begin.

---

## Phase 3: User Story 1 - The Operator sees what the agents cost (Priority: P1) 🎯 MVP

**Goal**: Every usage record carries an exact cost (or `unknown`); per-cycle, per-trade, per-day, per-role, 30-day and since-start figures are reproducible from records.

**Independent Test**: Scripted cycles on a fake provider with prices for two tiers; check each figure against hand-computed values; one unpriced request shows `unknown` and is excluded from totals.

### Tests for User Story 1 ⚠️ write first, must fail

- [X] T012 [P] [US1] `tests/spend_cost.rs`: QS1 (`standard` 1/4, 20,000 in / 1,000 out → cost `0.024`, record carries prices, cycle cost = sum), QS2 (unpriced tier → `unknown`, excluded, "1 request of unknown cost"), response-less request cost `0` when priced and `unknown` when not, failed and retried attempts counted (FR-003)
- [X] T013 [P] [US1] `tests/spend_figures.rs`: QS3 (trade AI spend 0.10 + 0.04 + 0.05 = 0.19; cycles with no position and no entry reported "not attributed to a trade"), per-day, per-role and since-start figures equal hand sums (SC-001)
- [X] T014 [P] [US1] `tests/spend_settings.rs`: QS4 (price change mid-run: old records unchanged, next cycle uses the new price, an `AiPriceChange` Operator Action with previous and new values is recorded before it applies, `unchanged`/refused values leave state untouched; the settings page price rows, and only those rows, show the text "prices in quote asset; convert if your provider bills in another currency" (for T018))

### Implementation for User Story 1

- [X] T015 [US1] Compute cost once at write in `crates/actrader/src/gateway/usage.rs` (`data-model.md` `ModelUsage.cost`, `ModelUsage.unit_prices`, `ModelUsage.input_units`, `ModelUsage.output_units`; exact decimal, no float) and store `ModelUsage.outcome`, `ModelUsage.at` and `ModelUsage.cycle_id` with it (`data-model.md`; attempts count toward spend regardless of `ModelUsage.outcome`) and store prices and cost with the record
- [X] T016 [US1] Own the `SpendLedger` in `CycleRunner` (`crates/actrader/src/audit/cycle.rs`): rebuild from the trail at start, append after each usage write, set the cycle's `PriceTable` at cycle start; fill the Decision Record `ai_spend` block fields `cycle_cost`, `cycle_unknown`, `invocations`, `day`, `rolling_30d`, `rolling_30d_pct`, `enforcement` (`cycle_mode` = `full` here)
- [X] T017 [US1] Trade attribution in `crates/actrader/src/audit/trades.rs`: cycles from the entry-producing cycle through the closing cycle inclusive carry `trade_id` (`data-model.md` §4); expose per-trade AI spend and the not-attributed total
- [X] T018 [US1] Record `AiPriceChange` (previous, new, origin) when a price setting changes via the 011 mechanism in `crates/actrader/src/control/validate.rs`, and show the Operator-facing "prices in quote asset; convert if your provider bills in another currency" text in `crates/actrader/src/dashboard/settings_page.rs` (price rows only)

**Checkpoint**: US1 complete — spend figures trustworthy and testable alone (MVP).

---

## Phase 4: User Story 2 - The Operator knows the expected spend before starting (Priority: P1)

**Goal**: Startup summary states expected daily spend with its basis and proposes a daily cap; invalid caps and unpriced API tiers refuse start.

**Independent Test**: Start 1 h and 4 h Instances with equal prices; expected spend and proposal scale with cycles/day; explicit cap overrides the proposal and shows its source.

### Tests for User Story 2 ⚠️ write first

- [X] T019 [P] [US2] `tests/spend_estimate.rs` (integration) and `#[cfg(test)]` unit cases in `crates/actrader/src/spend/estimate.rs`: QS5 (10,000 allocation, 1 h, full cycle 0.10 → 2.40/day, proposal 3.60; on 1,000 → 1.67 with the 30-day warning), QS6 (worst case with 1/4 and 5/25 = 4.36608), measured basis only with ≥ 5 eligible full cycles of the last 20 and no unknown-cost request (plan assumption 2), 4 h interval scales cycles/day, explicit cap `5` overrides but proposal still shown
- [X] T020 [P] [US2] `tests/spend_start.rs`: QS7 (cap `0`, `-1`, `1.234`, above allocation, unpriced tier on Anthropic provider → start refused, non-zero exit, three-part reason on stderr naming the tier or key) and QS8 (Claude Code unpriced → "not enforced" notice, no proposal, no cap required; partly priced → "partly enforced: tier advanced" notice), and on every successful start an `ai_spend_event{kind: settings_at_start}` records the resolved `ai.daily_spend_cap` (value or `None`, source including `command line` and `proposed from interval`) and each tier's prices (value or `unknown`, source) before the first cycle; a restart rebuilds the cap and prices in force from the trail (FR-025, FR-027, SC-009); QS26 (Claude Code Instance started `NotEnforced` with cap `None`, then `Partial` with cap `None`: a price setting promoted at the 011 promotion point that makes every tier in use priced switches enforcement to `Full`, the proposal is computed and put in force with source `proposed from interval`, and `ai_spend_event{kind: proposed_cap_in_force}` and `ai_spend_event{kind: enforcement_changed}` are appended at that promotion; the next cycle is guarded by that cap; when a cap is already set the promotion keeps it and appends only `enforcement_changed`) (FR-004)

### Implementation for User Story 2

- [X] T021 [US2] Implement `crates/actrader/src/spend/estimate.rs`: worst case `6 × (65,536 × max input price + 16,000 × max output price) / 1e6` over tiers in use, measured mean of the last 20 full cycles when ≥ 5 exist (earlier runs of the same Instance id only, plan assumption 5), cycles per day from the interval, `expected_daily`, proposal `min(ceil2(1.5 × daily), ceil2(5 % × allocation / 30))`, `halt_amount`, `exceeds_halt` (`data-model.md` §6 `SpendEstimate`); `None` when no tier in use is priced
- [X] T022 [US2] Derive `Enforcement` per cycle in `crates/actrader/src/spend/mod.rs` from the tiers in use and prices keyed by `data-model.md` `PriceSetting.tier` (`data-model.md` §7) and carry it as `data-model.md` `DailySpendCap.enforcement`; enforce "Anthropic provider: start refused unless `Full`" and Claude Code notices in `crates/actrader/src/instance.rs` and `crates/actrader/src/main.rs`; put the proposal in force with source `proposed from interval` when no cap is given and tiers are priced (`data-model.md` `DailySpendCap.source`, `DailySpendCap.proposal`); append `ai_spend_event{kind: settings_at_start}` with the resolved cap and per-tier prices and their sources (`data-model.md` §13, `PriceSetting.source`) before the first cycle
- [X] T023 [US2] Print the "AI spend" startup summary block and all variants (warning for expected 30-day spend above the halt amount, unknown/not-enforced, partly enforced) exactly per `contracts/cli.md` in `crates/actrader/src/output.rs`; mark the fixed 30-day thresholds as read-only (FR-010)
- [X] T024 [US2] Make the QS26 cases of T020 pass: handle `NotEnforced|Partial → Full` at a promotion in `crates/actrader/src/audit/cycle.rs`: if the cap is `None`, compute the proposal, put it in force with source `proposed from interval` and append `ai_spend_event{kind: proposed_cap_in_force}` plus `enforcement_changed` (`data-model.md` §7, §13)

**Checkpoint**: US1 + US2 work independently.

---

## Phase 5: User Story 3 - Spending stops at the daily cap, and the position is still looked after (Priority: P1)

**Goal**: At or above the daily cap no entry-path invocation is made; an open position gets one Strategist-only invocation; later cycles that UTC day run minimum-set or are skipped at zero cost; reset at 00:00 UTC.

**Independent Test**: Low cap; second invocation reaches it; remaining invocations not made, no entry results, open position managed by the Strategist alone, later cycles same, next UTC day normal.

### Tests for User Story 3 ⚠️ write first

- [X] T025 [P] [US3] `tests/spend_daily_cap.rs`: QS9 (cap reached 2.95 → 3.02 with position: Risk Manager not run, Strategist once, outcome `ended: daily AI spend cap reached`, proposal recorded as dropped, already decided Position Action carried out), QS10 (exactly at cap → next invocation not made, `>=`), QS11 (no position → `ai_spend_skip`, zero cost, status "Entries paused … 00:00 UTC"), QS12 (injected-clock rollover at 00:00 UTC → today 0, normal cycle, `daily_cap_reset` event), QS13 (requested/out-of-schedule cycle while capped follows the same rules), spend above the cap by entry-path cycles ≤ cost of in-flight parallel analysts (SC-002), cap raised while reached clears the halt only at the 011 promotion point (plan assumption 3), cap-raise confirmation text states old, new, max per day and % of allocation; while capped the rendered risk panel and Instance page show the spend pause with the 00:00 UTC reset time and what the Operator can do, and the pause is absent after the reset (for T032; FR-018)
- [X] T026 [P] [US3] `tests/spend_unwritable.rs`: QS23 (usage record unwritable → no entry invocations, position still managed with the minimum set, three-part Operator message, `usage_unwritable` event if writable)

### Implementation for User Story 3

- [X] T027 [US3] Implement `SpendGuard` in `crates/actrader/src/spend/guard.rs`: `may_invoke(Entry | MinimumSet)` evaluated with the injected clock and the ledger; `Entry` refused when `day.known_sum ≥ cap` (enforcement ≠ `NotEnforced`) or the `entry_invocations_blocked` flag is set; `MinimumSet` is never refused; cap-reached state exposes the reset instant
- [X] T028 [US3] Wire the guard in `crates/actrader/src/agents/protocol.rs`: check before every `run_agent` and after each usage write; on reach, stop further entry invocations, record any prior proposal as dropped (`dropped_proposal`), run one Strategist-only minimum-set invocation (one plus at most one validation retry) for an open position not yet decided in the cycle, end the cycle with `cycle_mode = ended_by_spend_cap` and outcome `ended: daily AI spend cap reached`; no dependency on Policy Engine, Approval Gate, Executor or Position Monitor from the guard (FR-026)
- [X] T029 [US3] In `crates/actrader/src/audit/cycle.rs`: when the cap is reached at cycle start run minimum-set only for an open position (`cycle_mode = minimum_set`) or write `ai_spend_skip` with zero cost and invoke no agent (`skipped_by_spend_cap`); append `daily_cap_reached` / `daily_cap_reset` events; mark the `entry_invocations_blocked` flag and append `usage_unwritable` when a usage write fails (FR-028)
- [X] T030 [US3] Assess the `ai-spend-daily-cap` halt in `crates/actrader/src/policy/risk_state.rs` (trips `day.known_sum ≥ cap`, clears at next UTC day or when the cap is raised above spend at promotion; `now` passed in as input); Policy Engine receives the halt as risk-state input only
- [X] T031 [P] [US3] Record `AiDailyCapChange` (`data-model.md` `AiDailyCapChange.previous`, `AiDailyCapChange.new`, `AiDailyCapChange.kind`, `AiDailyCapChange.confirmation_text`, `AiDailyCapChange.origin`) and add the raise confirmation (old, new, max per day, % of allocation) through `crates/actrader/src/control/validate.rs` and `crates/actrader/src/control/consequence.rs`; show the cap row (value, default, source, plain-language explanation) in `crates/actrader/src/dashboard/settings_page.rs`
- [X] T032 [US3] Show the active spend pause with its reset time and what the Operator can do in `crates/actrader/src/dashboard/risk_panel.rs` and `crates/actrader/src/dashboard/instance_page.rs`; add the "Entries paused: daily AI spend cap reached, resumes at 00:00 UTC" line to `status` in `crates/actrader/src/output.rs`

**Checkpoint**: US1–US3 work; spend can no longer run past the cap.

---

## Phase 6: User Story 4 - A warning, then a halt, when AI costs eat too much of the allocation (Priority: P1)

**Goal**: Rolling 30-day spend above 2 % of allocation warns; above 5 % latches a halt that only an acknowledged dashboard resume clears; edge-triggered re-arm.

**Independent Test**: 1,000 allocation; usage totalling 19.99, 20.00, 20.01, 50.00, 50.01 over 30 days; warning/halt only at strict crossings; halt latched; resume needs acknowledgement.

### Tests for User Story 4 ⚠️ write first

- [X] T033 [P] [US4] `tests/spend_30day.rs`: QS14 (warning only at > 20.00, halt only at > 50.00, exact boundaries 19.99/20.00/20.01/50.00/50.01, halt latched when spend falls, pending entries and Approval Requests cancelled, open position keeps stop and gets minimum set), QS16 (resume while above 5 % → no re-trip until `≤ 5 %` then `> 5 %`; `ai_spend_30d_armed` per `data-model.md` §8), warning cleared at `≤ 2 %`; the rendered risk panel and Instance page show the warning banner only while the warning is raised and the halt banner, naming the `ai-spend-30-day` halt reason and carrying the resume dialog trigger, only while the halt is active, listed alongside any other active halt reason (for T040; FR-018)
- [X] T034 [P] [US4] `tests/spend_resume.rs`: QS15 (resume with/without acknowledgement, stale page, bad CSRF, expired/bad token after 5 minutes, double resume answers "already cleared", `ResumeAiSpend` recorded **before** clearing with `data-model.md` `ResumeAiSpend.acknowledged`, `ResumeAiSpend.shown_text` (exact shown text), `ResumeAiSpend.rolling_30d`, `ResumeAiSpend.pct`, `ResumeAiSpend.threshold`, `ResumeAiSpend.allocation`, `ResumeAiSpend.above`), QS17 (kill-switch resume leaves the spend halt in force and the reverse), nothing inferred from agent text
- [X] T035 [P] [US4] `tests/spend_restart.rs`: QS22 first half (restart recomputes identical figures and the latched halt from the trail alone; `ai_spend_event` entries rebuild warning and armed state; sidecar absent or stale is ignored in favour of the trail) (SC-009)

### Implementation for User Story 4

- [X] T036 [US4] Add 30-day assessment to `crates/actrader/src/policy/risk_state.rs`: `pct = rolling_30d.known_sum / allocated_capital × 100` exact; warning raised only on `≤ 2 → > 2`, cleared on `→ ≤ 2`; halt `ai-spend-30-day` trips only when `armed && pct > 5`; `armed` set `false` by a resume while `pct > 5` and `true` when `pct ≤ 5`; evaluated after every usage record and at every candle close (FR-015, FR-016); thresholds read from `WARN_PCT`/`HALT_PCT` only
- [X] T037 [US4] Emit `warning_raised`, `warning_cleared`, `halt_tripped`, `halt_resumed` events (`data-model.md` §13) from `crates/actrader/src/audit/cycle.rs`, cancel pending entries and Approval Requests on halt via the existing 005/010 cancellation path, and keep the minimum set available for open positions
- [X] T038 [US4] Add the `ResumeAiSpend` control action in `crates/actrader/src/control/request.rs`, `desk.rs` and `validate.rs`: requires acknowledgement and an unexpired token (5 minutes, `RAISE_TOKEN_VALIDITY`, plan assumption 6), records the Operator Action (`data-model.md` `ResumeAiSpend.acknowledged`, `ResumeAiSpend.shown_text`, `ResumeAiSpend.rolling_30d`, `ResumeAiSpend.pct`, `ResumeAiSpend.threshold`, `ResumeAiSpend.allocation`, `ResumeAiSpend.above`) before clearing, clears only `ai-spend-30-day`, refuses when already cleared; preview text from `crates/actrader/src/control/consequence.rs` states 30-day spend, threshold, allocation, above/below, re-trip rule
- [X] T039 [US4] Add `POST /api/control/resume_ai_spend/preview` (409 when no `ai-spend-30-day` halt active) and `POST /api/control/resume_ai_spend` with the 007 CSRF, `Origin` and freshness guards to `crates/actrader/src/dashboard/mod.rs` per `contracts/dashboard-costs-http.md`
- [X] T040 [US4] Show warning and halt banners with the resume dialog trigger in `crates/actrader/src/dashboard/risk_panel.rs` and `crates/actrader/src/dashboard/instance_page.rs`, the read-only 30-day thresholds row in `crates/actrader/src/dashboard/settings_page.rs`, and the 30-day line plus `halts`/`warning` fields in `status` (`crates/actrader/src/output.rs`)

**Checkpoint**: US1–US4 work; all P1 stories done.

---

## Phase 7: User Story 5 - A costs page shows fees and AI spend against the caps (Priority: P2)

**Goal**: `/costs` and `/api/costs` show fees and spend against caps; `status` and `status --json` carry the same figures.

**Independent Test**: Scripted cycles over several simulated days with fills and fees; page figures match records; reopened stopped Instance read-only.

### Tests for User Story 5 ⚠️ write first

- [X] T041 [P] [US5] `tests/spend_costs_page.rs`: QS20 (section order per `contracts/dashboard-costs-http.md`, figures match stored records, per-day fees/AI spend/requests/unknown, per-role table, per-trade spend, above 100 % of cap labelled "position management", total cost % of allocation and of gross or the reason not shown, reopened stopped Instance has no controls, controls disabled with the 007 explanation when stale/disconnected, `/api/costs` JSON shape)
- [X] T042 [P] [US5] `tests/spend_status.rs`: QS21 (`status --json` `ai_spend` object per `contracts/cli.md`, decimals as strings, enforcement/unpriced_tiers, human lines, `[1 request of unknown cost]` suffix)

### Implementation for User Story 5

- [X] T043 [US5] Aggregate fees per UTC day and per trade for the costs page in `crates/actrader/src/audit/trades.rs` (fees from fills; gross result for total cost % or the stated reason when unavailable)
- [X] T044 [US5] Create `crates/actrader/src/dashboard/costs_page.rs` with `GET /costs` (server-rendered HTML, read-only on reopened Instance, 007 stale/disconnected handling) and `GET /api/costs` (JSON per contract); register routes in `crates/actrader/src/dashboard/mod.rs`; link from `crates/actrader/src/dashboard/instance_page.rs`; assets stay embedded in `crates/actrader/src/dashboard/assets` (no new crate)
- [X] T045 [US5] Extend `status` and `status --json` with `ai_spend` (`enforcement`, `unpriced_tiers`, `today`, `rolling_30d`, `since_start`, `halts`, `warning`, `estimate`) in `crates/actrader/src/output.rs`, `crates/actrader/src/instance.rs`, `crates/actrader/src/main.rs`

**Checkpoint**: US5 complete and independent of US6/US7.

---

## Phase 8: User Story 6 - Quiet markets cost less (Priority: P2)

**Goal**: Deterministic pre-check allows a Market-Analyst-only reduced cycle; `neutral` ends the cycle, otherwise it escalates in-cycle.

**Independent Test**: Two consecutive quiet candles with no position: second cycle runs the Market Analyst only, ends "no action", flagged reduced; a material move runs a full cycle.

### Tests for User Story 6 ⚠️ write first

- [X] T046 [P] [US6] `tests/spend_reduced.rs`: QS18 (quiet → 1 invocation, outcome no action, record flagged `reduced` with signals, compared cycle and cost; bullish/bearish/invalid output → `reduced_escalated` with the Market Analyst answer reused and counted once toward the 6-invocation bound, plan assumption 4; each non-quiet signal alone forces a full cycle: price move vs 0.5 × avg range, volume ratio outside 0.5–2, new news item, news fetch failed, open position, pending order, previous cycle not quiet; the 7th consecutive reduced cycle and the first cycle after start/resume/restart are full), no reduced cycle when the pre-check lacks 14 prior candles, 0 reduced cycles with any listed signal (SC-006); the rendered Instance page marks `reduced` and `reduced_escalated` cycles (with the escalation reason) and leaves `full` cycles unmarked (for T049)

### Implementation for User Story 6

- [X] T047 [US6] Implement `crates/actrader/src/spend/precheck.rs`: `PrecheckResult` fields and rules per `data-model.md` `PrecheckResult.price_move`, `PrecheckResult.volume_ratio`, `PrecheckResult.first_after_start`, `PrecheckResult.compared_cycle`, `PrecheckResult.avg_range_14` (`None` when fewer than 14 prior candles, which forces a full cycle), `PrecheckResult.price_quiet`, `PrecheckResult.volume_quiet`, `PrecheckResult.news`, `PrecheckResult.state_quiet`, `PrecheckResult.consecutive_reduced`, `PrecheckResult.verdict`; uses only computed values and the typed `View`, no AI call and no exchange type (FR-019)
- [X] T048 [US6] Add the reduced path in `crates/actrader/src/agents/protocol.rs`: Market Analyst only; `neutral` ends the cycle `no_action`; otherwise continue as a full cycle reusing the answer (`reduced_escalated` with reason); persist `precheck` and `cycle_mode` on the Decision Record
- [X] T049 [US6] Run the pre-check at the start of each scheduled cycle in `crates/actrader/src/audit/cycle.rs`, track `consecutive_reduced` and first-after-start/resume/restart state, and show reduced/escalated cycles in `crates/actrader/src/dashboard/instance_page.rs`

**Checkpoint**: US6 works without changing US1–US5 behaviour (daily cap still applies to reduced cycles).

---

## Phase 9: User Story 7 - Per-cycle spend is bounded and predictable (Priority: P3)

**Goal**: At most 6 invocations and 64 KiB snapshots per cycle; worst case statable before the first run.

**Independent Test**: Oversized snapshot is trimmed in the 004 order with the record stating what was dropped; the 7th invocation is never made.

### Tests for User Story 7 ⚠️ write first

- [X] T050 [P] [US7] `tests/spend_bounds.rs` plus extension of `tests/agent_budget.rs`: QS19 (snapshot ≤ 65,536 bytes, oldest candles then oldest announcements dropped, truncation recorded; script asking for a 7th invocation → not made, cycle `no_action` with `invocation_limit_reached`), worst-case cost reproducible from prices alone before the first run (SC-007), reduced-escalated cycle counts the Market Analyst once

### Implementation for User Story 7

- [X] T051 [US7] Make any failing T050 case pass in `crates/actrader/src/agents/protocol.rs` and `crates/actrader/src/agents/snapshot.rs` without changing the 004 bound or trimming order; show the stated worst-case cycle figure in the startup summary line in `crates/actrader/src/output.rs` when estimate basis is `worst_case`

**Checkpoint**: All stories independently functional.

---

## Phase 10: Polish & Cross-Cutting Concerns

- [X] T052 [P] `tests/spend_authority.rs` and extend `tests/policy_agent_authority.rs`/`tests/neutrality.rs`: QS25 (Policy Engine, Approval Gate, Executor, Position Monitor import no gateway or provider client), QS22 second half (agent text, news or announcements attempting to change cap, price, threshold, halt or resume is ignored and recorded per 004 FR-026)
- [X] T053 [P] Review three-part Operator messages (what happened, what the system did, what to do) for every new error path in `crates/actrader/src/config/ai.rs`, `crates/actrader/src/control/validate.rs`, `crates/actrader/src/audit/cycle.rs` (NFR-7.4)
- [X] T054 Performance checks in `tests/spend_figures.rs`: ledger replay of a 30-day trail (≈ 52 k entries) under 1 s and guard check O(log n); `/costs` renders locally under 200 ms
- [X] T055 [P] Documentation: update the CLI/config reference and dashboard docs for `ai.daily_spend_cap`, `--ai-daily-cap`, `/costs`, `resume_ai_spend` (README or `docs/` where existing config keys are documented)
- [X] T056 Run `mise run fmt && mise run lint && mise run test && mise run build && mise run deny`, then the manual paper-mode smoke from `quickstart.md`, and confirm QS1–QS26 each map to a passing test
  - Done 2026-12-30: fmt, clippy `-D warnings`, `cargo test --workspace --all-features --locked` (all pass, rerun after the fix below), release build and `cargo deny` pass; QS1–QS26 map to the passing test files in `quickstart.md`. Manual paper-mode smoke run against the live exchange with a temp `ACTRADER_HOME`, prices set and `--ai-daily-cap 1.50`: startup summary shows the AI spend block, `/costs` and `/api/costs` serve, `status <ID> --json` has `ai_spend`. It found a bug: `SpendSettings::read` looked up snapshot price keys as `price.<tier>.input_per_mtok` but they are stored as `price.<tier>.input`/`.output`, so a priced Instance showed `not_enforced` on `/costs` and `status`. Fixed in `spend/report.rs` with two unit tests; `quickstart.md` smoke now passes `<ID>` to `status`.

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (1)** → **Foundational (2)** → user stories → **Polish (10)**
- Within Foundational: T003 before T004/T005; T004 before T005 and T016; T007 before T016; T008 before T009; T010 before T015; T011 before T030 and T036

### User Story Dependencies

- **US1 (P1)**: after Foundational; no story dependency (MVP)
- **US2 (P1)**: after Foundational; uses US1 prices/ledger (measured basis reads usage history) but is testable with fixtures
- **US3 (P1)**: after Foundational and US1 (ledger append in T016); uses the cap key from T008; cap value default from US2 (T022) — with an explicit cap it is independent
- **US4 (P1)**: after Foundational and US1; independent of US3 except sharing `cycle.rs`, `risk_panel.rs`, `output.rs` (sequence edits)
- **US5 (P2)**: after US1; displays US3/US4 states when present
- **US6 (P2)**: after US1 and the US3 guard in `protocol.rs` (reduced cycles must still honour the cap)
- **US7 (P3)**: after US6 (invocation counting with escalation)

### Within Each Story

Tests first and failing → ledger/pure logic → orchestrator/runner wiring → control/dashboard/CLI surfaces.

### Shared-file ordering (tasks touching the same file are not [P])

- `audit/cycle.rs`: T016 → T024 → T029 → T037 → T049
- `agents/protocol.rs`: T028 → T048 → T051
- `output.rs`: T023 → T032 → T040 → T045 → T051
- `policy/risk_state.rs`: T011 → T030 → T036
- `dashboard/mod.rs`: T039 → T044; `dashboard/settings_page.rs`: T018 → T031 → T040; `dashboard/risk_panel.rs`/`instance_page.rs`: T032 → T040 → T044 → T049

## Parallel Opportunities

- Setup: T001 and T002 in parallel
- Foundational: T006, T007 in parallel after T004; T008–T011 touch different files (T009 after T008)
- US1 tests T012–T014 in parallel; US2 tests T019–T020; US3 tests T025–T026; US4 tests T033–T035; US5 tests T041–T042
- After Foundational, US1 and US2 can proceed in parallel by different developers; US4 and US5 can proceed in parallel after US1

### Parallel Example: User Story 1

```text
Task: "tests/spend_cost.rs — cost per request (QS1, QS2)"
Task: "tests/spend_figures.rs — trade attribution and scopes (QS3)"
Task: "tests/spend_settings.rs — price change mid-run (QS4)"
```

## Implementation Strategy

### MVP First (User Story 1)

1. Phase 1 → Phase 2 → Phase 3 (US1); validate figures against hand sums; stop.

### Incremental Delivery

1. Foundation + US1 → trustworthy numbers (MVP)
2. + US2 → sized cap before first run
3. + US3 + US4 → spend limits enforced (all P1: safe to run unattended)
4. + US5 → costs page; + US6 → cheaper quiet cycles; + US7 → bound verification
5. Polish: authority boundaries, messages, docs, full gate run

### Parallel Team Strategy

After Foundational: A takes US1 then US5; B takes US2 then US6/US7; C takes US3; D takes US4 (coordinate on shared files listed above).

## Notes

- [P] = different files, no dependencies on incomplete tasks
- Tests are hermetic: fake provider usage, injected `Clock`, no network
- Boundary rules: cap check `>=`, 2 %/5 % checks strict `>`, UTC day by injected clock; rounding for display only (4 dp per request/cycle, 2 dp totals, half-up)
- Minimum set is never blocked by any spend limit; protective stops untouched
- No new crate; `#![forbid(unsafe_code)]` retained
