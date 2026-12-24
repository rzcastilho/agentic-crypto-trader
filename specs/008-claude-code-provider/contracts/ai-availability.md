# Contract: AI availability

Requirements: FR-002, FR-026, SC-009. Research R10. Applies to both providers.

## 1. Transitions (decided in the gateway)

| Final result of `Gateway::invoke` | Effect |
|---|---|
| Usable structured answer (`ToolInput`) | becomes available |
| `Rejected`, or `Transport` after its permitted retry or with no time for one | becomes unavailable; `since` is kept if already unavailable, `reason` is updated |
| Request dropped in flight after the cycle deadline passed | as above, reason `timed_out` |
| Request dropped before the deadline (Instance stop) | no change |
| Answer without structured output, refused by the secret scan, or never sent | no change |

An answer that fails later validation still counts as available: the provider worked. `since` is
the time the first failed attempt since the last success ended, on the injected clock. The two
analysts run in parallel; transitions apply in completion order.

## 2. Sidecar `records/<id>/ai_availability.json`

Owner-only, replaced atomically, written on change by a task in `instance.rs`. No file means no
failure so far. A write failure is logged and never affects a cycle.

```json
{ "format": 1, "provider": "claude_code", "available": false,
  "reason": "limit_reached",
  "detail": "the model provider refused the request (429): Claude plan limit reached",
  "since": "2026-12-22T14:05:09Z" }
```

`reason`: `limit_reached` (429), `not_authorised` (401, 403), `refused` (other refusals),
`timed_out`, `unreachable` (other failures). `reason`, `detail` and `since` are `null` when
available. `detail` is the existing `ProviderError` text, at most 300 characters.

## 3. Where it shows

- `status`: `AI:        UNAVAILABLE since <time> — <detail>. No new entries; exits keep working.`
  Nothing is printed while AI is available or once the Instance is in a terminal state.
- `status --json`: additive top-level `ai_availability`, the object above without `format`, or
  `null` when there is no file or the Instance is terminal.
- Dashboard view state: additive `ai_unavailable: { reason, detail, since, exits_keep_working } |
  null`; `format` stays 1. Rendered as `<section id="ai-unavailable" role="status">` beside the
  halt banners, text only.
- An unreadable or unknown-format file is reported as "unknown", never as available, until a
  readable file replaces it. Terminal Instances still show nothing. The file's content and the
  read error are not shown.

  | Where | Output |
  |---|---|
  | `status` | `AI:        unknown — the availability file could not be read. Exits keep working.` |
  | `status --json` | `{ "provider": null, "available": null, "reason": "unknown", "detail": "the availability file could not be read", "since": null }` |
  | Dashboard | `ai_unavailable` with `reason: "unknown"`, the same `detail`, `since: null`, `exits_keep_working: true`; the section is headed "AI availability unknown", not "unavailable" |

  `unknown` is produced only by readers; it is never written to the file.
