# Implementation Plan: Settings, Limits, and Strategy Profiles

**Branch**: `feature/011-settings-and-profiles` | **Date**: 2026-12-30 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/011-settings-and-profiles/spec.md` (breakdown id 003,
settings-and-profiles).

## Summary

The Operator gets a per-Instance dashboard settings page listing the ten per-Instance RP-9 limits,
the Strategy Profile, the model tier of each of the four agent roles, and (display-only) the
autonomy threshold, each with value, default, bounds, source, explanation, pending state, and a
paged change history. Changes go through the existing 010 **control desk** actor, which owns a new
`SettingsBook`: it validates (exact decimals, inclusive RP-9 bounds, approval expiry ≤ interval),
classifies loosen / tighten / unchanged against the value **in force**, demands a server-issued,
value-bound confirmation for every loosening whose text states the consequence in quote currency
(pure `control/consequence.rs`), records an append-only Operator Action **before** applying (trail
format v8), and keeps the new value **pending** until promotion at the earlier of the next cycle
start or the next candle close. Promotion publishes an immutable `Arc<SettingsInForce>` through a
`watch` channel; each cycle snapshots it at start, so no cycle mixes values and no evaluation ever
sees a pending value. Strategy Profiles become four embedded, versioned content files fed only to
the Strategist (discretionary adds a typed `chosen_style` output field); every Decision Record,
order, and trade carries the `StrategyChoice`. Configuration Profiles keep the 001 TOML format,
gain `strategy_profile` (tiers already exist as `[ai.tier]`), can be saved from the page (0600,
atomic), and are managed by a new `actrader profile list|show|delete` CLI. The startup summary and
`status` show every resolved value with its source, including "Operator, dashboard (UTC)", and
flag limits looser than default with their quote-currency consequence. The Policy Engine is not
changed: it reads the limits it is given.

**Recorded assumptions (headless; no Operator available)**:

1. **Profile name rule** — spec FR-036 (`[A-Za-z0-9_-]{1,40}`, case-sensitive) replaces 001's
   `[a-z0-9_-]{1,64}`. Rejected alternative: keep both rules (accept 41–64 at load, 1–40 at
   save) — two rules for one name is the kind of drift Constitution IX forbids; a 41–64 char name
   is refused at start with the accepted form. See Complexity Tracking.
2. **Rounding of consequence amounts** — rounded *down* to the quote asset's display precision,
   so a stated maximum never exceeds the real one. Rejected: banker's rounding (could overstate by
   a cent).
3. **Confirmation token validity** — 5 minutes, reusing 009's `RAISE_TOKEN_VALIDITY`. A plan
   default, not a setting. Rejected: no expiry (a forgotten tab could confirm hours later; still
   bound to the in-force value, but time-bounding is cheap).
4. **CLI delete recording** — via the 010 CLI control inbox when a Running Instance is reachable;
   otherwise logged only, as the spec allows.
5. **Placement window capture** — captured per entry at order creation (R6), matching "an entry
   in flight keeps the window it started with".

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing workspace crates only — `axum 0.8` (dashboard), `tokio 1`
(desk actor, `watch`), `serde`/`serde_json`/`toml 0.9` (records, profile files), `rust_decimal 1`
(values), `time 0.3`/`jiff` (UTC, candle closes), `clap 4` (CLI), `uuid 1` (request/action ids),
`sha2` (trail chain), `tracing`. TLS stays `rustls` via `reqwest`/`tokio-tungstenite`
(`rustls-tls-webpki-roots`); no OpenSSL. **No new crate** (TTY detection via
`std::io::IsTerminal`).

**Storage**: Append-only hash-chained audit trail per Instance (JSON lines, format v7 → v8 with
migration-on-read and a committed fixture); lifecycle record snapshot of settings in force;
Configuration Profile TOML files `<config dir>/profiles/<name>.toml`, mode 0600.

**Testing**: `cargo nextest run --workspace --all-features --locked` via `mise run test`;
unit tests in modules, integration tests `crates/actrader/tests/settings_*.rs`,
`profile_cli.rs`, extended `config_layers.rs`, `audit_fixture.rs`; `proptest` for value
round-trips; `assert_cmd` for CLI; in-process fakes from `tests/common/`. Hermetic.

**Target Platform**: Linux and macOS (x86_64/aarch64), single static binary, dashboard on
loopback.

**Project Type**: CLI + embedded local web dashboard in one binary (Cargo workspace, one crate
`crates/actrader`).

**Performance Goals**: Settings page renders < 200 ms locally; an apply is answered < 1 s
including the trail append (fsync) — Operator-scale, one request at a time. SC-006: find and
change any limit within one minute.

**Constraints**: No AI call on the settings path (FR-032); Policy Engine stays pure (no I/O, no
clock); pending values never used by any evaluation; record-before-act with ≤ 3 append attempts;
exact decimals only; UTC everywhere; files 0600.

**Scale/Scope**: One Operator, a handful of Instances per machine, 15 changeable settings per
Instance, history paged at 50; four shipped Strategy Profiles; two tiers (`standard`,
`advanced`).

No open clarification items remain; all design unknowns are resolved in [research.md](./research.md)
(R1–R17).

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.* Result: **PASS** before
Phase 0 and **PASS** after Phase 1 (re-checked against data-model and contracts; no new deviation).

### I. Reasoning Is Separated from Authority (NON-NEGOTIABLE)

- [x] No AI call between "allowed" and "order sent" — settings are held by the control desk and
  read by policy/execution as plain values; `config/settings.rs` and `control/consequence.rs`
  import no `gateway`/provider module (asserted by extending `tests/control_boundaries.rs`).
- [x] Agent output typed and validated; free text never executed — the only new agent field is
  `chosen_style: Option<Style>` (closed enum, `deny_unknown_fields`); news and agent text cannot
  reach the desk.
- [x] Executor accepts only bound Policy passes — unchanged; this feature issues no orders.
- [x] Only the Operator changes risk limits — runtime changes only through guarded dashboard POSTs
  to the desk; `CONTROL_VOCABULARY` extended with every limit name (generated from `LIMITS`),
  `strategy_profile`, tier keys (R15); attempts recorded and logged (US3).

### II. Safety Survives the Process (NON-NEGOTIABLE)

- [x] Protective stop for every position — Strategy Profile switches touch no open position,
  stop, or target (FR-027); placement window captured per entry so an in-flight entry's window
  never changes (R6).
- [x] State persisted around order requests / idempotency — no new order path; settings changes
  are recorded before applying and request ids make repeats idempotent (FR-013, FR-016).
- [x] Missing data fails entries, passes exits — consequence text falls back to the largest
  permitted value when price/volume is missing; it never gates exits; AI outage does not affect
  settings (edge case).
- [x] No withdrawal/transfer/account-settings path — N/A: feature touches only local settings and
  files; no exchange call is added.

### III. Operator-Owned Hard Limits, Proven by Tests

- [x] Every rule has passing and failing tests — no Policy Engine rule is added, removed, or
  edited; new validation has both-sides-of-each-bound tests for all ten limits (SC-001) and the
  approval-expiry-vs-interval consistency check.
- [x] Policy uses system-computed values — limit values come from the Operator's settings
  snapshot; consequence figures come from the Instance's own capital and market data, never from
  an agent.
- [x] Policy Engine performs no I/O and reads no clock — unchanged; it receives `PolicyLimits`
  built from `SettingsInForce` instead of `ResolvedConfig`. Proptest covers value round-trips.

### IV. Exact Money and Exchange Neutrality

- [x] Exact decimals — all values `rust_decimal::Decimal`; precision enforced by scale; no
  `f32/f64` (FR-007).
- [x] Exchange access through adapter trait — no new exchange access; average traded value comes
  from the existing market snapshot.
- [x] AI provider / news / notification behind traits — tier mapping stays in the provider
  adapter (004/008); unchanged.
- [x] UTC timestamps — promotion times, history, and records are UTC from the injected `Clock`.

### V. Single Static Rust Binary

- [x] One binary, embedded assets — settings page HTML/CSS/JS and the four profile texts are
  `include_str!`-embedded.
- [x] rustls only — no new dependency; `deny.toml` still bans `openssl`/`openssl-sys`.
- [x] `#![forbid(unsafe_code)]` — workspace `unsafe_code = "forbid"` unchanged; no exception.
- [x] CLI contract — `profile list|show --json`, errors on stderr, non-zero exits, no colour
  ([contracts/cli.md](./contracts/cli.md)).

### VI. Test-First, Hermetic, and Deterministic

- [x] Tests before implementation — tasks phase orders each story's failing tests first
  (quickstart scenario table maps every story to a test filter).
- [x] Hermetic suite — fakes from `tests/common/`; no network.
- [x] Injected time/randomness — promotion uses the injected `Clock`; confirm tokens and request
  ids from the injected token source / `IdGenerator`.
- [x] Coverage of adapters/rules/transitions — `SettingsBook` state transitions (pending,
  replace, cancel, promote, stale) each have tests.

### VII. Secrets and Least Privilege

- [x] Credentials never exposed — settings and profiles hold no secret; trail entries store only
  the opaque session id, never the session secret or confirm token.
- [x] Live-mode withdrawal check — N/A: paper-mode feature; no credential handling changes.
- [x] Loopback default; CSRF protection — all settings POSTs go through `dashboard/guard.rs`
  (secret, own Origin, own Host) unchanged (US3-AS4).
- [x] Files 0600 — profile files written 0600 via temp + rename; test asserts the mode (US6-AS9).
  No telemetry.

### VIII. Append-Only Audit and Observability

- [x] Append-only, hash-chained — every applied/refused change, profile save/overwrite/delete, and
  promotion is an appended `operator_action` entry; never edited ([trail-entries-v8](./contracts/trail-entries-v8.md)).
- [x] Every order traces to a Decision Record — orders and trades now also carry the
  `StrategyChoice` (FR-026).
- [x] Structured logs separate from trail; errors state what/did/do — refusals follow the spec's
  three-part message; agent attempts logged as `tracing` warnings.
- [x] Old records readable; migration shipped — format 7 → 8 with defaults that reflect history
  (`trend_following@1`), new committed fixture, all older fixtures verified (FR-039, SC-009).

### IX. Simplicity and Version-1 Scope

- [x] No out-of-scope feature — account-level limits, remote access, analytics per profile, and
  promotion criteria are excluded (spec scope).
- [x] Abstractions justified — reuses the 010 desk instead of a second actor; no new trait;
  `watch` snapshot is the minimal way to satisfy "a cycle never mixes values".
- [x] Deviations recorded — profile-name rule change recorded in Complexity Tracking.

## Project Structure

### Documentation (this feature)

```text
specs/011-settings-and-profiles/
├── plan.md              # This file
├── research.md          # Phase 0 (R1–R17)
├── data-model.md        # Phase 1
├── quickstart.md        # Phase 1 validation guide
├── contracts/
│   ├── dashboard-settings-http.md
│   ├── cli.md
│   ├── config-profile-file.md
│   └── trail-entries-v8.md
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 (/speckit-tasks; not created here)
```

### Source Code (repository root)

```text
crates/actrader/
├── src/
│   ├── config/
│   │   ├── limits.rs        # + INSTANCE_KEYS, bounds_for, parse_form, check_bounds, direction
│   │   ├── settings.rs      # NEW: SettingKey, SettingValue, SettingsInForce, SettingsBook
│   │   ├── mod.rs           # ProfileName rule → [A-Za-z0-9_-]{1,40}; Source::Operator; strategy row
│   │   ├── file.rs          # + strategy_profile key; profile writer (round-trip notation)
│   │   ├── resolve.rs       # + strategy_profile / --tier / --strategy-profile layers & validation
│   │   └── ai.rs            # tiers already layered; tier-unknown message names role + available
│   ├── control/
│   │   ├── desk.rs          # owns SettingsBook; settings requests; promotion timer; CycleStarting
│   │   ├── request.rs       # + settings / profile request & answer variants, ActionType values
│   │   ├── consequence.rs   # NEW: pure per-limit quote-currency consequence + warnings
│   │   ├── fold.rs          # history fold incl. settings_promoted
│   │   └── inbox.rs         # + config_profile_delete from CLI
│   ├── agents/
│   │   ├── strategy_profiles/  # NEW: mod.rs + trend_following.md, mean_reversion.md,
│   │   │                       #      breakout.md, discretionary.md (embedded)
│   │   ├── outputs.rs       # Strategist chosen_style validation
│   │   ├── containment.rs   # CONTROL_VOCABULARY extended from LIMITS + strategy/tier keys
│   │   └── instructions/strategist.md  # profile text moved out to strategy_profiles/
│   ├── approval/request.rs  # expires_at(created_at, interval, expiry_in_force)
│   ├── audit/
│   │   ├── mod.rs           # RECORD_FORMAT_VERSION = 8
│   │   ├── operator_action.rs  # body v2: settings field, new action types/outcomes
│   │   ├── formats.rs       # v8 decoder + upgrade-on-read
│   │   ├── record.rs        # Decision Record v8: strategy_choice; strategy_profile any shipped id
│   │   └── cycle.rs         # write config/strategy/tier from cycle snapshot
│   ├── execution/           # entry captures placement window + StrategyChoice; entries v8 field
│   ├── dashboard/
│   │   ├── settings_page.rs # NEW: /settings HTML + /api/settings JSON + preview/apply handlers
│   │   ├── mod.rs           # routes; SSE `settings` event
│   │   └── assets/          # app.js / app.css additions for the settings page (embedded)
│   ├── instance.rs          # build SettingsInForce at start; cycle snapshots watch; PolicyLimits from it
│   ├── output.rs            # startup summary / status rows, "looser than default" suffix
│   └── cli.rs               # `profile list|show|delete`, `--strategy-profile`, `--tier`
└── tests/
    ├── settings_page.rs, settings_bounds.rs, settings_pending.rs, settings_promotion.rs,
    ├── settings_loosen.rs, settings_stale.rs, settings_agents.rs, settings_security.rs,
    ├── settings_tiers.rs, settings_idempotent.rs, settings_trail_unwritable.rs,
    ├── strategy_profile.rs, profile_save.rs, profile_cli.rs   # NEW
    ├── config_layers.rs, audit_fixture.rs, control_boundaries.rs # extended
    └── fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7-v8/         # NEW (generated once)
```

**Structure Decision**: Keep the existing single-crate workspace (`crates/actrader`, one binary
target). New code lands in the existing module directories `crates/actrader/src/config/`,
`src/control/`, `src/agents/`, `src/dashboard/`, `src/audit/`, `src/execution/`, plus one new
content directory `src/agents/strategy_profiles/`; tests in `crates/actrader/tests/` with shared
fakes in `crates/actrader/tests/common/` and fixtures in `crates/actrader/tests/fixtures/audit/`.

## Phase 0 / Phase 1 outputs

- [research.md](./research.md) — R1 desk-owned `SettingsBook` + `watch` snapshot; R2 promotion
  rule; R3 notation/precision; R4 direction; R5 approval expiry; R6 placement window; R7
  consequences; R8 confirmation binding; R9–R10 Strategy Profiles and discretionary style; R11
  trail v8; R12 profile files/names; R13 CLI; R14 dashboard routes; R15 containment; R16 startup
  summary/status; R17 tests.
- [data-model.md](./data-model.md) — entities, state transitions, record shapes.
- [contracts/](./contracts/) — dashboard HTTP, CLI, profile file, trail v8.
- [quickstart.md](./quickstart.md) — gates and 17 scenario checks mapped to stories.

## Complexity Tracking

| Violation / deviation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| Profile-name rule changes from 001 `[a-z0-9_-]{1,64}` to `[A-Za-z0-9_-]{1,40}` (behaviour change for existing 41–64-char names) | Spec FR-036 fixes the new rule; one rule for save and load | Accepting both rules keeps two definitions of a name and lets the page refuse a name the CLI accepts |
| Trail format bump 7 → 8 (`operator_action` body v2, Decision Record v8) | FR-039: new action types and profile fields on records must ship with a migration | A separate `settings_action` envelope kind would split the DM-21 Operator Action history into two folds |
| `watch` channel of `Arc<SettingsInForce>` alongside the desk | A cycle must keep one consistent snapshot while the desk promotes (FR-011) | `RwLock<ResolvedConfig>` mutation lets a cycle read half-updated values and leaks pending values |
