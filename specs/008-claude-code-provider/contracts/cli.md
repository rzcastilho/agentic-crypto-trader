# Contract: CLI and configuration

Requirements: FR-001–FR-006, FR-020, FR-022, FR-025. Exit codes and message shape are unchanged.

## Configuration

`ai.provider = "anthropic" | "claude_code"`, default `anthropic`, in every layer that accepts it
today. Any other value exits 2; the `fix:` line names both. `ai.model.*`, `ai.tier.*` and
`ai.price.*` apply to both providers.

`ACTRADER_CLAUDE_CODE_PATH`: absolute path of the program, overriding the `PATH` search. A relative
or empty path exits 2.

## `start` with `claude_code`

No API key is looked up. The start check runs first, before the exchange is contacted. Every
failure exits 1 with `done: nothing was started; no Instance was created`:

| Result | `error:` | `fix:` |
|---|---|---|
| Missing | the Claude Code program was not found | install Claude Code, or set ACTRADER_CLAUDE_CODE_PATH |
| Unusable | the Claude Code program could not be run | run `claude --version` and `claude doctor` |
| TooOld | Claude Code <found> is older than 2.1.356 | run `claude update` |
| SignedOut | Claude Code is not signed in | run `claude auth login` as this user |
| NotSubscription | Claude Code is not using a Claude subscription login | run `claude auth login` and choose the subscription |

After the start summary, on stdout, without waiting for a reply:

```text
AI: agent requests use your Claude plan through Claude Code and share its limits.
If usage credits are turned on in your Claude account, requests past the limit can cost money;
turn them off or cap them there.
```

## `status`

| Provider | Text | `ai_credential` in `--json` |
|---|---|---|
| `anthropic` | unchanged | unchanged, plus `"required": true` |
| `claude_code` | `ai credential: not needed (claude_code uses the Claude Code sign-in)` | `{ "found": false, "source": null, "required": false }` |

The provider and its source stay in the settings table (`ai.provider`). With `claude_code`,
`status` does not read the secret store for the key. Availability lines are in
[ai-availability.md](./ai-availability.md).
