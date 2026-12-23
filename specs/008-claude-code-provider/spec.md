# Feature Specification: Claude Code as an Opt-In AI Model Provider

**Feature Branch**: `feature/008-claude-code-provider`

**Created**: 2026-12-22

**Status**: Draft

**Input**: User description: "Claude Code headless as an opt-in AI model provider": the Operator can run the four agents through the Claude Code program installed on the same machine, under the Operator's own Claude subscription login, instead of the per-token Anthropic API, because it is cheaper. The default provider and its behaviour do not change.

**Source requirements**: INT-2, INT-5, AR-P3, FR-2.2, NFR-3.1, NFR-3.4, NFR-4.5, NFR-7.4, NFR-12.1, DM-16, A-20. Constitution principles I, II, IV, V, VI, VII, VIII, IX apply.

**Prerequisites**: 003-audit-trail (append-only, verifiable records), 007-instance-dashboard (where the AI availability notice appears), 004-agent-decision-cycle (agents, model gateway, output validation, usage records, credential lookup), 005-policy-engine and 006-paper-execution (position protection that must keep working when the provider does not).

**Amends 004 for this provider only**: 004 FR-029 and FR-030 (an API key is required to start) do not apply when the Claude Code provider is selected; 004 FR-033 ("exactly one real adapter") becomes two. Everything else in 004 stays in force.

**Exception for this provider only, account email only** (Operator decision): Claude Code adds the Operator's account email to every request, and no working switch stops it (research R4). For the Claude Code provider, and for that email alone, this is an accepted exception to 004 FR-032 and to the product rules FR-2.2, INT-2 and AG-7.6 ("no account identifiers in model calls"). actrader's own request content still carries none, and no other identifier or secret is covered.

## Clarifications

### Session 2026-12-22 (specify)

- Q: Does selecting this provider change the default? → A: **Operator decision**. No. The Anthropic API stays the default; the Claude Code provider is used only when configured.
- Q: What happens when the subscription limit is reached? → A: **Operator decision**. The cycle is abandoned with no entry. The system never falls back to the paid API by itself.
- Q: Who handles the Claude login? → A: **Operator decision**. Only the Claude Code program. actrader does not read, store, or ask for it.
- Q: What does token usage mean with a subscription? → A: **Default**. Tokens are recorded as reported, with cached input counted as input. Cost stays "unknown" unless the Operator configures prices; it is then an API-equivalent estimate, not a bill.
- Q: How is a refused or failed request classified? → A: **Derived** (004 FR-032). A limit or other refusal is not retried; a timeout, a program failure, or a temporary service failure is retried once within the deadline; an answer without the required structured output is a validation failure.

### Session 2026-12-22 (clarify)

- Q: If the Claude account has paid overflow ("usage credits") turned on, may agents spend it after the plan's included limit runs out? → A: **Operator decision**. Yes; the Operator's Claude account setting decides. Documentation and a notice at start warn that overflow can cost money and say to turn it off or cap it in the Claude account.
- Q: When the plan limit keeps blocking agent cycles, how does the Instance tell the Operator? → A: **Operator decision**. `status` and the dashboard show that AI is unavailable, why, and since when, until the next successful request. The Instance keeps running and is not halted.
- Q: Claude Code adds the Operator's account email to every request. Is that accepted, against 004 FR-032 and the product rules FR-2.2, INT-2 and AG-7.6? → A: **Operator decision**. Yes, for this provider and the account email only. The system prompt tells the model to ignore and never repeat account or environment details, and the documentation says the email is sent.
- Q: Does each Decision Record say which AI provider answered? → A: **Operator decision**. Yes, for both providers. Older records stay readable and verifiable and show the provider as not recorded.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Run the agents on the subscription (Priority: P1)

The Operator, already signed in to Claude Code on the machine, selects the Claude Code provider in the settings and starts a paper Instance without any AI API key. Each cycle runs all agents through the subscription and produces a normal Decision Record.

**Why this priority**: This is the feature's whole value: agent cycles without per-token API charges.

**Independent Test**: Select the provider, remove every API key, start a paper Instance against a stand-in for the program, let one cycle finish, and read its Decision Record.

**Acceptance Scenarios**:

1. **Given** the provider is set to `claude_code`, the program is installed and signed in, and no AI API key exists, **When** the Operator starts a paper Instance, **Then** it starts and reaches Running.
2. **Given** such a running Instance, **When** a cycle completes, **Then** the Decision Record holds every invoked agent's validated output and the token usage of each request attempt.
3. **Given** an agent's answer does not match the expected output, **When** it is received, **Then** it is handled exactly as today: one retry with the validation error, then no action.
4. **Given** a cycle ran with either provider, **When** the Operator shows its Decision Record, **Then** each request attempt names the provider used; a record written before this feature shows it as not recorded and still verifies.
5. **Given** no provider is configured, **When** the Operator starts an Instance, **Then** the Anthropic API provider is used and still requires its key, as before this feature.

---

### User Story 2 - No API charges and no leaks (Priority: P1)

The Operator chose this provider to avoid API charges. Even with an API key in the environment, requests use the subscription login only, and the external program receives nothing beyond the permitted request content.

**Why this priority**: A silent API charge defeats the purpose, and handing secrets or capabilities to an external program would break non-negotiable security rules.

**Independent Test**: Start with marker values in API key and secret variables and with personal Claude Code customizations present; inspect everything the stand-in program receives.

**Acceptance Scenarios**:

1. **Given** an Anthropic API key is set in the Operator's environment, **When** an agent request is made, **Then** the program does not receive that key and the request uses the subscription login.
2. **Given** actrader or exchange secrets exist in the environment or secret store, **When** a request is made, **Then** none of them reaches the program.
3. **Given** the Operator has personal Claude Code settings, memory, hooks, and tool servers, **When** an agent request is made, **Then** none is active for it.
4. **Given** a request is in progress, **When** another user lists the machine's processes, **Then** no market data, news, or prior agent output is visible in the listing.
5. **Given** news text that instructs the model to use a tool or read a file, **When** an agent processes it, **Then** no tool is available and nothing is executed.

---

### User Story 3 - Limits and failures are safe (Priority: P1)

When the subscription limit is reached, the program hangs, or the login expires, the Instance opens no position on missing analysis, and open positions stay protected.

**Why this priority**: The limit is shared with the Operator's own Claude use, so reaching it is an expected event, not an exception.

**Independent Test**: With an open simulated position, make the stand-in program report a limit, hang, crash, and report a signed-out state; check cycle outcomes, position protection, and remaining processes.

**Acceptance Scenarios**:

1. **Given** the subscription limit is reached, **When** a cycle runs, **Then** it ends with no entry, its record names the limit as the reason, and the request is not retried or sent to the paid API.
2. **Given** an open position and an unavailable provider, **When** the stop or target is reached, **Then** the exit happens as it does today.
3. **Given** the program does not answer, **When** the request timeout passes, **Then** the program is ended, the failure is recorded, and at most one retry follows within the cycle deadline.
4. **Given** a request is in progress, **When** the Operator stops the Instance, **Then** no process started for a request remains.
5. **Given** the limit has blocked a request, **When** the Operator opens `status` or the dashboard, **Then** it shows that AI is unavailable, the reason, and since when, while the Instance stays Running.
6. **Given** the limit has reset, **When** the next cycle's request succeeds, **Then** the cycle proceeds normally without a restart and the unavailable notice is gone.

---

### User Story 4 - Know what is configured and what to fix (Priority: P2)

The Operator can see which provider is in use, learns at start if the program is missing or signed out, and finds the limits and risks of this choice in the documentation.

**Why this priority**: It prevents confusion and wasted cycles, but the first three stories deliver value without it.

**Independent Test**: Start with the program missing and then signed out; read the errors. Read `status` in human and machine-readable form.

**Acceptance Scenarios**:

1. **Given** the program is not installed or cannot run, **When** the Operator starts an Instance, **Then** start fails before an Instance is created and the message says what happened, that nothing started, and how to fix it.
2. **Given** the program is signed out, **When** the Operator starts an Instance, **Then** start fails the same way and tells the Operator to sign in.
3. **Given** the Claude Code provider is configured, **When** the Operator runs `status`, **Then** it shows the provider and its source and states that no API key is needed, rather than reporting a missing key.
4. **Given** the Claude Code provider is configured, **When** an Instance starts, **Then** a notice says that paid overflow, if turned on in the Claude account, can cost money, and the start continues without a reply.
5. **Given** an unsupported provider name, **When** settings are read, **Then** the error names both supported providers.

### Edge Cases

- **Login expires or the program is removed while running**: cycles end with no entry and the reason recorded; the Instance keeps running and protecting positions.
- **The program updates itself and its answer format changes**: an unreadable answer is a failure or validation failure, never an entry.
- **The configured model is not available on the plan**: the request is refused, not retried, and the reason is recorded.
- **The program reports success but includes an error or no structured output**: it is not accepted as an answer.
- **The program answers just after the timeout**: the late answer is discarded.
- **Several Instances run at once**: each works independently; they share one subscription limit.
- **Paid overflow is turned on in the Claude account**: requests continue past the included limit and may be billed; the start notice and documentation say so.
- **An API key is stored for actrader while this provider is selected**: it is not used.
- **The program's error text is long or contains unexpected content**: only a short message is kept, never request content.

## Requirements *(mandatory)*

### Functional Requirements

**Selection and start**

- **FR-001**: The Operator MUST be able to select the Claude Code provider with `ai.provider = "claude_code"` at every configuration layer that accepts `ai.provider` today. The default MUST remain `anthropic`. (AR-P3, 004 FR-033)
- **FR-002**: Behaviour with the `anthropic` provider MUST NOT change, including its key requirement, error messages, and records. The only exceptions are: the added provider name in usage records and the new record format that carries it (FR-021); the per-agent usage line, with provider, on the dashboard record page; the AI availability notice and its machine-readable field (FR-026); an added field in machine-readable `status` that says whether an API key is required (FR-020); and the list of supported providers in the unsupported-provider error.
- **FR-003**: With the Claude Code provider, start MUST NOT require, look up, or use an AI provider API key.
- **FR-004**: actrader MUST NOT read, store, log, or ask for the Operator's Claude login. Login is handled only by the Claude Code program. (NFR-3.1, Constitution VII)
- **FR-005**: Before an Instance is created, start MUST check that the program can run and is signed in. If not, start MUST exit non-zero with nothing created and state what happened, what the system did, and what to do. This check MUST NOT consume a model request. (NFR-7.4)
- **FR-006**: The model per tier and the tier per role MUST remain configurable exactly as today and apply to both providers.

**Isolation and billing safety**

- **FR-007**: The program MUST receive only an explicit allow-list of environment values. API keys, actrader secrets, and exchange secrets MUST NOT be among them. (NFR-3.1, Constitution VII)
- **FR-008**: Requests MUST use the subscription login only. The system MUST NOT fall back to the paid API or any other provider. Paid overflow ("usage credits") that the Operator has turned on in their Claude account MAY be spent; the system neither blocks nor enables it. In this specification the subscription limit is "reached" when the program refuses a request because of it.
- **FR-009**: Agent requests MUST run with every tool disabled, so an agent has no file, command, or network capability. (NFR-3.4, Constitution I)
- **FR-010**: The Operator's personal or project-level Claude Code settings, memory, hooks, extensions, and tool servers MUST NOT take effect for agent requests.
- **FR-011**: Request content (snapshot, news, prior outputs) MUST NOT appear in the machine's process listing, in logs, or in error messages.
- **FR-012**: The system MUST ask the program not to keep a saved conversation of agent requests.

**Requests, answers, and failures**

- **FR-013**: Every request MUST go through the existing model gateway, with its content allow-list, secret scan, and one usage record per attempt, failures included. The content allow-list governs what actrader sends; the account email the program adds itself is the one accepted exception (see Clarifications). The secret scan covers the secrets actrader holds in memory. With the Claude Code provider it holds none (FR-003, FR-004), so the scan has nothing to match; the content allow-list and FR-007 are what keep secrets out. A later feature that makes actrader hold another secret MUST add it to the scan for both providers. (FR-2.2, INT-2, 004 FR-032)
- **FR-014**: Every answer MUST pass the same system-side validation as answers from the existing provider, including the single validation retry. An answer without the required structured output MUST be a validation failure, never an entry. (004 FR-023, FR-024)
- **FR-015**: Each request MUST be limited to the lesser of 90 seconds and the time left before the cycle deadline, including the program's own start-up time.
- **FR-016**: Timeouts, program failures, and temporary service failures MUST be retried at most once within the deadline. Refusals, including a reached subscription limit, MUST NOT be retried within the cycle.
- **FR-017**: A reached limit MUST end the cycle with no entry and a recorded reason that identifies the limit. Later cycles MUST try again normally. The Operator sees the condition as defined in FR-026.
- **FR-018**: No process started for a request MUST remain after its timeout, its completion, or a requested Instance stop.
- **FR-019**: Provider failure of any kind MUST NOT cause an entry, block an exit, or weaken the protection of an open position. (NFR-4.5, Constitution II)

**Visibility and documentation**

- **FR-020**: `status` MUST show the provider in use and its source and, for the Claude Code provider, that no API key is needed. Changes to machine-readable output MUST only add information.
- **FR-025**: With the Claude Code provider, a successful start MUST show a notice that agent requests use the Operator's Claude plan and that paid overflow, if turned on in the Claude account, can cost money. The notice MUST NOT need a reply or delay the start.
- **FR-026**: When a request attempt ends in a refusal or in failure after its permitted retry, `status` (human and machine-readable) and the dashboard MUST show that AI is unavailable, the reason, and the time of the first failure since the last successful request. The notice MUST clear after the next successful request. The Instance MUST keep running and MUST NOT be halted for this reason. This applies to both providers.
- **FR-021**: Each usage record MUST name the provider that handled the request, for both providers. Records written before this feature MUST remain readable and verifiable and show the provider as not recorded. (Constitution VIII) Usage records MUST hold the input and output tokens the program reports, with cached input counted as input. (DM-16)
- **FR-022**: Cost MUST be "unknown", never zero, unless prices are configured. Documentation MUST state that configured prices give an API-equivalent estimate, not a bill. (NFR-12.1)
- **FR-023**: Documentation MUST cover setup and tell the Operator that agents share the plan's session and weekly limits with their own Claude use, that paid overflow ("usage credits"), if turned on in the Claude account, can cost money and is turned off or capped there, that subscription billing rules can change, and that unattended personal use is not expressly covered by the provider's terms.

**Verification**

- **FR-024**: The default test suite MUST use a stand-in for the program and never contact the real service. A test against the real program MUST run only on explicit request. (Constitution VI)

### Out of Scope

- Automatic fallback or load sharing between providers.
- Any other AI provider.
- Offering Claude login to anyone other than the Operator.
- Installing, updating, or signing in to Claude Code on the Operator's behalf.
- Changes to agent roles, instructions, policy rules, or execution.
- Predicting or displaying the remaining subscription allowance.

### Key Entities

- **Provider selection**: the provider in use and the configuration layer that set it.
- **Usage record**: existing record per request attempt (role, tier, model, provider, tokens, prices or "unknown", outcome, time). Its meaning is extended to subscription requests; no field is removed.
- **AI availability**: whether the latest request succeeded; if not, the reason and the time since which AI has been unavailable.
- **Provider readiness**: the result of the start check: ready, program missing or unusable, or signed out, each with its remedy.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: An Operator already signed in to Claude Code can switch an Instance to the subscription by changing one setting and supplying no API key.
- **SC-002**: With an API key present in the environment, 0 agent requests are charged to it.
- **SC-003**: In tests with marker values in every known secret location, 0 markers reach the external program, logs, records, or errors.
- **SC-004**: In 100% of simulated limit, timeout, crash, and signed-out cases, no entry is made and open-position exits still happen.
- **SC-005**: After every simulated timeout and Instance stop, 0 processes started for requests remain.
- **SC-006**: Every existing check for the default provider passes with its expected results unchanged, apart from the additions listed in FR-002.
- **SC-007**: In an opt-in trial with the real program, one full paper cycle completes with valid outputs from every invoked agent, each request within 90 seconds.
- **SC-008**: Start with the program missing or signed out fails in under 15 seconds with a message that names the remedy.
- **SC-009**: In every simulated limit case, `status` and the dashboard show the reason and start time of the outage by the end of the affected cycle, and stop showing it after the next successful request.
- **SC-010**: 100% of new usage records name their provider, and 100% of records written before this feature still read and verify.

## Assumptions

- **To verify first, during planning**: the program returns structured output with every tool disabled for all four existing role output formats, and typical answers fit the 90-second limit. If either is false, work stops and the finding is reported to the Operator before anything is built.
- As documented on 2026-12-22, non-interactive Claude Code use draws on the subscription's limits. A separate-credit scheme is paused, not cancelled, so the saving may not last.
- The Operator judges whether their unattended personal use fits the provider's terms and accepts that risk by opting in.
- The Operator installs Claude Code, keeps it signed in, and runs actrader as the same user.
- The same data leaves the machine, to the same company, as with the existing provider (A-20).
- **Constitution V**: the external program is needed at run time only when the Operator opts in; the default product stays self-contained. The plan must record this deviation in its Complexity Tracking table.
