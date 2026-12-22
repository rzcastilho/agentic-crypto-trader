# Quickstart: validating the Agent Team Decision Cycle (004)

Validation guide only. Contracts: [cli.md](./contracts/cli.md),
[model-provider.md](./contracts/model-provider.md),
[agent-outputs.md](./contracts/agent-outputs.md),
[trail-entry-v2.md](./contracts/trail-entry-v2.md). Entities: [data-model.md](./data-model.md).

## Prerequisites

- Toolchain via mise only: `mise install` (Rust 1.100.1, cargo-nextest, cargo-deny).
- No network needed for the default suite (SC-012). Live checks need network and an Anthropic
  API key.

## 1. Quality gates (every PR)

```bash
mise run check        # fmt, clippy -D warnings, nextest (hermetic), release build
mise run deny         # licences/advisories (secrecy, zeroize added)
```

Expected: all pass; `target/release/actrader` is the single binary.

## 2. Hermetic scenario tests (map to user stories)

```bash
mise exec -- cargo nextest run --locked -E 'test(/agent_cycle|sizing|gateway|news|record_show|secrets|agent_boundaries|trail_v2/)'
```

| Test file | Proves |
|---|---|
| `tests/agent_cycle.rs` | US1: one outcome per close; analysts parallel and blind to each other; no-action path; gated closes invoke no agent; replay of stored outputs gives identical figures |
| `tests/agent_sizing.rs` + `src/sizing.rs` proptests | US2: capital 1,000 / ref 100 / stop 95 / f=s=0 → q 2, value 200, loss 10; floor-only rounding; too-small → no RM call; reduce/veto/revise/veto twice |
| `tests/agent_containment.rs` | US5: invalid twice → no_action naming agent; discrepancy shown to RM; control attempt ignored + oplog warn + status count |
| `tests/agent_budget.rs` (`start_paused`) | US6: never a 7th invocation; deadline → abandoned keeping finished reports; overlap → skipped written after running record; provider failure → abandoned |
| `tests/news_flags.rs` | US4: ≥ 10 injection samples flagged, ≥ 5 benign not; unrelated assets excluded; source down → `news.status = unavailable`, news analyst `no_data/low` |
| `tests/gateway_secrets.rs` | US3: canary key absent from every captured request, trail, oplog, status, stderr; secret-in-content refused with no send; usage per request; cost sum = record total |
| `tests/secrets_start.rs` | US3: missing credential → exit 1, nothing created, secret named; 0644 store → refused, not read; `--api-key x` → exit 2, value not echoed |
| `tests/record_show.rs` | FR-037: human + `--json`; latest and `--id`; unknown Instance exit 3; unknown record exit 1; v1 record readable |
| `tests/trail_v2.rs` | FR-036/SC-011: committed v1 fixture still verifies; mixed v1→v2 fixture verifies |
| `tests/agent_e2e.rs` (ignored; `mise run test-e2e`) | §3 below, automated: spawned binary + both loopback stubs, one on-time close, `record show` (human and `--json`), `verify` passes, only the trail, checkpoint, oplog, warnings sidecar and market store changed |
| `tests/agent_boundaries.rs` | FR-027/Constitution I: `src/agents` has no exchange/secrets/fs/net imports; `sizing` has no gateway import; single `expose_secret` site |

## 3. Manual end-to-end with the loopback stubs (no real AI)

```bash
export ACTRADER_HOME=$(mktemp -d)
export ACTRADER_AI_API_KEY=test-dummy-key
export ACTRADER_ANTHROPIC_URL=http://127.0.0.1:<stub-port>   # tests/common/fake_anthropic.rs stub
mise exec -- cargo run --locked -- start BTC/USDT 5m --allocation 1000
# after the next 5m close:
mise exec -- cargo run --locked -- record show <ID>
mise exec -- cargo run --locked -- record show <ID> --json | jq .record.outcome
mise exec -- cargo run --locked -- verify <ID>
```

`mise run test-e2e` automates this with the loopback stubs; it waits for the next 5-minute boundary
(up to five minutes) because a close is "on time" only within 10 s of the machine clock.

Expected: one record per close; agents section lists four roles (or fewer on early exit);
outcome is one of `no_action | entry_proposed | abandoned | skipped`; `verify` passes; no file
other than the trail, oplog, warnings sidecar, and market store changes.

## 4. Missing-credential check

```bash
env -u ACTRADER_AI_API_KEY ACTRADER_HOME=$(mktemp -d) target/release/actrader start BTC/USDT 5m; echo "exit=$?"
```

Expected: exit 1, stderr names `ai_provider_api_key`, the secrets.toml path, and
`ACTRADER_AI_API_KEY`; `actrader list` shows no Instance.

## 5. Opt-in live checks (real services; never in CI default)

```bash
ACTRADER_LIVE_AI=1 ACTRADER_AI_API_KEY=sk-ant-… mise run test-live-ai   # one forced-tool call per role schema
mise run test-live                                                     # existing Binance + announcements endpoint reachability
```

Expected: each role's live response parses into its typed output or fails validation cleanly;
usage tokens > 0.
