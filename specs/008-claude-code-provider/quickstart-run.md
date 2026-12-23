# Quickstart run: 2026-12-23

macOS 12.7.6, Claude Code 2.1.357, release build of `feature/008-claude-code-provider`
(uncommitted), temporary `ACTRADER_HOME` with `ai.provider = "claude_code"`.

## §1 Hermetic suite (no `claude` on `PATH`, no API key)

`fmt`, `lint`, `build` and `deny` pass. `cargo nextest --no-fail-fast`: 1495 run, 1491 passed,
4 failed, 11 skipped, so `mise run check` is **not** green on this machine.

| Failing test | Checked against `main` |
|---|---|
| `market_start::full_history_is_warmed_up_within_fifteen_seconds` | fails there too |
| `audit_halt::a_halted_process_that_dies_is_found_failed_with_the_halt_reason_kept` | fails there too |
| `execution_monitor::a_stop_reacts_within_a_hundred_milliseconds_in_process` | fails there too |
| `audit_halt::a_trail_write_failure_halts_within_the_cycle_and_nothing_more_is_written` | under full load only; alone 20/20 on both |

SC-006: changed expectations in existing tests are the record format (4 to 5, unknown format 5
to 6) and the added `ai_availability` key of `status --json`, all covered by FR-002.

## §2 Start errors: pass

| Case | Exit | Error | Instance created |
|---|---|---|---|
| `ACTRADER_CLAUDE_CODE_PATH=/nonexistent` | 1, under 1 s | the Claude Code program was not found | no |
| empty `CLAUDE_CONFIG_DIR` | 1, under 1 s | Claude Code is not signed in | no |

## §3 Real program: pass

| Role | Model | Time | Input / output units |
|---|---|---|---|
| market_analyst | claude-sonnet-5-5 | 6.0 s | 2301 / 878 |
| news_analyst | claude-sonnet-5-5 | 3.7 s | 2193 / 447 |
| strategist | claude-opus-5-5 | 11.0 s | 2630 / 1106 |
| risk_manager | claude-opus-5-5 | 11.9 s | 1759 / 1253 |

## §4 One real paper cycle (SC-007): pass

`ANTHROPIC_API_KEY=marker-not-a-key actrader start BTC/USDT 5m`

- The plan notice appeared and the Instance reached Running.
- One Decision Record, format v5, outcome "no action" (`strategist_declined`), 19.8 s of the 75 s
  deadline. `news_analyst`, `market_analyst` and `strategist` each show `provider claude_code`.
  Units: 25123 / 292, 25231 / 1053, 26597 / 1211.
- `status`: `ai credential: not needed`; `--json` gives `required: false`,
  `ai_availability: null`.
- After `stop`: no `claude -p` process left; the marker is in no file of `ACTRADER_HOME` and not
  in the output; `verify` reports the trail intact.

The Risk Manager was not invoked in the live cycle (no entry proposed); §3 covers its real call.

## §5 A real limit: not verified

No plan limit was reached.
