# Contract: Calling the Claude Code program

Requirements: FR-003–FR-019, FR-021. Research R1–R8, R11. Module `crate::gateway::claude_code`.

## 1. Request

```text
<claude> -p --output-format stream-json --verbose
  --model <model of the tier>
  --system-prompt <role instructions + framing>
  --json-schema <role output schema>
  --tools "" --safe-mode --setting-sources "" --strict-mcp-config
  --disable-slash-commands --no-chrome --no-session-persistence
```

- stdin: the gateway's content JSON, then end of input. Nothing from it appears in an argument.
- Working directory: `/`. stderr is discarded. stdout is read up to 4 MiB; more is a failure.
- Framing appended to the instructions: the tool the role is told to call is named
  `StructuredOutput` here and is called exactly once; account and environment details are to be
  ignored and never repeated.
- `--fallback-model` is never passed.

## 2. Environment

The environment is cleared, then set to exactly:

| Kind | Names |
|---|---|
| Copied when present | `HOME`, `USER`, `LOGNAME`, `PATH`, `TMPDIR`, `LANG`, `CLAUDE_CONFIG_DIR` |
| Fixed | `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, `DISABLE_AUTOUPDATER=1`, `CLAUDE_CODE_MAX_RETRIES=0`, `MAX_STRUCTURED_OUTPUT_RETRIES=1` |

The start check uses the same environment. Any other name reaching the program is a defect.

## 3. Isolation check on the `init` event

End the process and return `Rejected { 403, "the Claude Code program was not isolated" }` unless
`tools` ⊆ {`StructuredOutput`}, `mcp_servers` is empty and `apiKeySource` is `"none"`. An answer
without a preceding valid `init` event is not accepted.

## 4. Mapping of the outcome (first match wins)

| Observed | Returned | Fixed message |
|---|---|---|
| Cannot be started | `Transport` | the Claude Code program could not be run |
| Time limit reached | `Transport` | the request timed out |
| `is_error`, limit (`rate_limit`, status 429, or rate-limit event `rejected`) | `Rejected 429` | Claude plan limit reached, plus the reset time when given |
| `is_error`, `authentication_failed`, `oauth_org_not_allowed`, `account_on_hold` or status 401/403 | `Rejected 401` | not signed in to Claude Code, or the account cannot be used |
| `is_error`, `billing_error` | `Rejected 402` | the Claude account refused the request for billing reasons |
| `is_error`, `model_not_found` or status 404 | `Rejected 404` | the configured model is not available on this Claude plan |
| `is_error`, `invalid_request` or another 4xx except 408 | `Rejected <status or 400>` | the request was refused |
| `subtype = error_max_structured_output_retries` (the program marks it `is_error`) | `SchemaMismatch` with units and the fields at fault | — |
| `is_error`, anything else | `Transport` | the Claude service failed temporarily |
| `subtype = success`, `structured_output` is an object | `ToolInput` with units | — |
| `subtype = success`, otherwise | `NoToolCall` with units | — |
| No readable `result`, other subtype, or output too large | `Transport` | the Claude Code program gave no readable answer |

The program's own text is never copied into a message, log or record. Of a schema error only the
field paths are kept, and only when made of indexes and names of the request's own schema; the usage
record's outcome stays `no_tool_call`. Nothing arriving after the
time limit is used. `Rejected` is not retried; `Transport` is retried once by the gateway.

The category is read from `error` on the `result` event or on an `assistant` event before it.

Units: input = `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`; output =
`output_tokens`.

## 5. Process lifetime

Each request runs in its own process group. For a gateway timeout `T`, the adapter sends SIGTERM at
`T − 1 s` (at `T / 2` when `T < 2 s`) and SIGKILL when the reserve ends. Dropping the request sends
SIGKILL to the group. After a `result`, the program has 1 s to exit.

## 6. Start check

| Step | Pass | Otherwise |
|---|---|---|
| Locate: `ACTRADER_CLAUDE_CODE_PATH` (absolute path), else `claude` on `PATH` | executable file | Missing |
| `--version`, 5 s | version ≥ 2.1.356 | Unusable, or TooOld |
| `auth status --json`, 8 s | `loggedIn`, `authMethod = "claude.ai"`, `apiProvider = "firstParty"` | SignedOut, NotSubscription, or Unusable |

Only those three fields are read from `auth status`; the rest, including the email, is dropped
unread and never logged.

## 7. Trait addition

`ModelProvider::name(&self) -> &'static str` returns `anthropic`, `claude_code`, or `scripted` for
the test fake. `holds_secret_in` stays `false` for this provider: it holds no secret, and
actrader loads none when this provider is selected. The gateway still calls the scan, but it has
nothing to match, so it is not a protection here. The content allow-list and the environment of §2
are (FR-013).
