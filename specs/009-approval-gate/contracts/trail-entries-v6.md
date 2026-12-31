# Contract: Audit trail — `approval` entries and Decision Record v6

Base: [008 trail-entry-v5.md](../../008-claude-code-provider/contracts/trail-entry-v5.md).
Requirements: FR-003, FR-007, FR-010, FR-012, FR-017, FR-018, FR-024, FR-027, NFR-5.1, NFR-10.5,
Constitution VIII. Research R7.

- The envelope (hash chain, `seq`, `kind`, `v`) is unchanged.
- **Decision Record v6** (`kind = "decision"`, `v = 6`, `versions.record_format = 6`). Only
  additions to v5:
  - outcome reason `awaiting_approval`, with `approval_request_id` (UUID) at the top level of the
    body; the outcome itself stays `entry_proposed`;
  - discard reasons `approval_request_pending` ("an Approval Request is already pending") and
    `approval_request_not_recorded` (record store could not be written).
- **`approval` entry** (`kind = "approval"`, body `v = 1`), one event per entry:

| `event` | Fields (besides `instance_id`, `at`) |
|---|---|
| `threshold_changed` | `previous`, `new` (`"unlimited"` or decimal string), `initiator: "Operator"`, `session`, `confirmed` |
| `created` | `request_id`, `cycle_id`, `decision_record_id`, `first_evaluation_id`, every frozen figure of data-model §2, `threshold_at_creation`, `expires_at` |
| `operator_action` | `request_id`, `action: approve\|approve_reduced\|reject`, `quantity?`, `note?`, `session` |
| `re_check` | `request_id`, `evaluation` (005 `PolicyEvaluation`, `phase = "re_check_on_approval"`, `evaluation_id = "<cycle_id>:<n>"`) |
| `status` | `request_id`, `status: approved\|approved_reduced\|rejected\|expired\|cancelled`, `reason?` (`halt`, `instance_stopped`, `re_check_failed` + `failed_rules`), `approved_quantity?` |
| `control_attempt` | `cycle_id`, `source: agent\|announcement`, `role?`, `excerpt` (≤ 200 chars, inert) |

- Ordering: `created` follows the Decision Record of its cycle. For one request, `status` with a
  terminal value appears at most once; on approve the order is `operator_action`, `re_check`,
  `status`, then 006 `execution` entries for the order. A request's status is its latest `status`
  event, `pending` if none.
- `Phase::ReCheckOnApproval` appears only inside `approval` entries.
- Readers accept decision formats 1–6 and `approval` `v = 1`; a higher version is
  `unsupported_format_version`. A trail may hold v1–v5 decisions followed by v6, never v6 followed
  by an older decision format.
- No stored byte is rewritten. Committed v1–v5 fixtures must verify unchanged; a new fixture
  `tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6/` (including `approval` entries) is written once by
  the refuse-to-overwrite generator (`mise run fixtures-audit`).
- `actrader verify` counts `approval` entries in its report; `record show` prints the approval
  section (see [cli.md](./cli.md)).
