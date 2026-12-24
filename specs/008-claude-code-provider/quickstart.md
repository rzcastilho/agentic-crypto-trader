# Quickstart: validating the Claude Code provider

Contracts: [program](./contracts/claude-code-program.md), [CLI](./contracts/cli.md),
[availability](./contracts/ai-availability.md), [trail v5](./contracts/trail-entry-v5.md).

## 1. Hermetic suite
```bash
mise run check
```
Expected: all gates pass with no network, no Claude Code installed and no API key.

| Scenario (stand-in program) | Proves |
|---|---|
| Full cycle without a key | SC-001 |
| Marker values in every known secret and API key variable | SC-002, SC-003 |
| Limit, hang, crash, signed out, with an open position | SC-004, SC-009 |
| Hang with a grandchild process; stop during a request | SC-005 |
| Unexpected tool, server or key source in `init` | FR-009, FR-010 |
| Old fixtures read and verify; new records name the provider | SC-010 |

## 2. Start errors
```bash
export ACTRADER_HOME="$(mktemp -d)"; mkdir -p "$ACTRADER_HOME/config"
```
Add `[ai]` / `provider = "claude_code"` to the account configuration file, then:
```bash
ACTRADER_CLAUDE_CODE_PATH=/nonexistent actrader start BTC/USDT 5m; echo $?
CLAUDE_CONFIG_DIR="$(mktemp -d)" actrader start BTC/USDT 5m; echo $?
actrader list
```
Expected: each start exits 1 within 15 s and names the remedy; the list is empty.

## 3. Real program (opt-in; uses plan allowance)
```bash
mise run test-live-claude-code
```
Expected: all four roles return output accepted by the Rust parsers, each within 90 s.

## 4. One real paper cycle (SC-007)
```bash
ANTHROPIC_API_KEY=marker-not-a-key actrader start BTC/USDT 5m
```
Expected: the plan notice appears and the Instance reaches Running. After the next candle close,
`actrader record show <id>` shows each invoked agent with `provider claude_code`, and
`actrader status <id>` says no credential is needed. After `actrader stop <id>`, no `claude -p`
process started by the Instance remains.

## 5. A real limit (when one next occurs)
A reached limit could not be provoked during planning. When it happens, confirm the record and
`status` name the limit, and that both recover after the reset. If the reason is wrong, correct the
mapping in the program contract §4.
