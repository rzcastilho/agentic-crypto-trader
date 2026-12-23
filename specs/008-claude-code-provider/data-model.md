# Data Model: Claude Code Provider (008)

## 1. Provider selection
`AiConfig.provider: Sourced<String>` (existing). Allowed values: `anthropic` (default),
`claude_code`. `instance::production_agents` takes the matching access value:

| `AiAccess` | Holds |
|---|---|
| `ApiKey(AiCredential)` | the existing credential |
| `ClaudeCode(ClaudeProgram)` | the checked program path and the allow-listed environment |

A `ClaudeProgram` can only be made by a successful start check.

## 2. Provider readiness (not stored)
`Ready(ClaudeProgram) | Missing | Unusable | TooOld { found } | SignedOut | NotSubscription`.
Messages: [contracts/cli.md](./contracts/cli.md).

## 3. Usage record (`ModelUsage`, extended)

| Field | Change |
|---|---|
| `provider: Option<String>` | new; required and non-empty in format 5, absent in formats 2–4 |
| `input_units` | for `claude_code`, includes cached input |
| all others | unchanged; cost is `"unknown"` without configured prices |

Format rules: [contracts/trail-entry-v5.md](./contracts/trail-entry-v5.md).

## 4. AI availability

| Field | Type | Rule |
|---|---|---|
| `format` | integer | 1 |
| `provider` | string | the provider in use |
| `available` | boolean | |
| `reason`, `detail`, `since` | string or null | all set when unavailable, all null when available; readers report an unreadable file as `unknown` (contract §3), which is never stored |

```text
(no file) --failure--> unavailable --failure--> unavailable (same since, new reason)
unavailable --successful request--> available --failure--> unavailable (new since)
```

Transitions: [contracts/ai-availability.md](./contracts/ai-availability.md). It never changes the
lifecycle state.

## 5. Request process (in memory)
`spawned → init checked → result read → exited`. A timeout, failed `init` check or drop at any
point ends the whole process group. One process per attempt, at most two at once per Instance (the
parallel analysts).
