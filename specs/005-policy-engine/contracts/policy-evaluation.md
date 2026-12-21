# Contract: Policy Engine module API and evaluation document (005)

Internal Rust API of `crates/actrader/src/policy/` (consumed by `audit::cycle` today and by
006 execution later). Pure: no I/O, no clock, no randomness, no AI dependency.

```rust
pub fn evaluate(input: &EvaluationInput) -> PolicyEvaluation;          // every rule, fixed order
pub fn action_digest(action: &Action) -> String;                       // hex SHA-256, canonical form
impl Approval {
    pub(crate) fn issue(eval: &PolicyEvaluation, appended: AppendReceipt) -> Option<Approval>; // None unless approved
    pub fn accepts(&self, action: &Action, current_cycle: RecordId) -> Result<(), NotBound>;
}
pub mod risk_state {
    pub fn assess(s: &InstanceRiskState, mark: Option<Decimal>, now: OffsetDateTime,
                  limits: &PolicyLimits, fee: Decimal) -> (InstanceRiskState, Vec<RiskEvent>);
    pub fn apply_resume(s: &InstanceRiskState, peak: PeakChoice, now: OffsetDateTime)
        -> Result<(InstanceRiskState, RiskEvent), ResumeError>;
    pub fn after_cycle(s: &InstanceRiskState, outcome: Outcome, reason: Option<Reason>) -> InstanceRiskState;
}
```

`AppendReceipt` is constructible only by `audit::trail::TrailWriter::append` success, so an
approval cannot exist without a durable record (FR-009).

## Canonical action form (digest input)

```text
actrader-action\n
<type>\n<method|->\n<reference|->\n<stop|->\n<target|->\n<quantity|->\n
```

Decimals rendered with `normalize()`; `-` for absent. Changing this form is a breaking
change to approvals and requires a version bump of the prefix.

## Evaluation document (as stored in `policy_evaluations[]`)

```json
{
  "evaluation_id": "0193…:0",
  "cycle_id": "0193…",
  "phase": "initial",
  "action": {"type": "entry", "method": "limit", "reference_price": "100", "stop_price": "99.7",
             "target_price": "101.5", "tolerance": "0.003", "quantity": "3.3"},
  "action_digest": "9f2c…",
  "action_class": "entry",
  "verdict": "rejected",
  "results": [
    {"rule": "stop-distance", "result": "fail",
     "measured": {"stop_distance_atr": "0.3", "atr14": "1"},
     "limit": "0.5–4", "unavailable": null, "note": null,
     "explanation": "Stop distance is 0.3× the average candle range (ATR14); it must be between 0.5× and 4×."},
    {"rule": "liquidity", "result": "fail", "measured": {}, "limit": "≤ 1%",
     "unavailable": "input unavailable: fewer than 20 closed candles", "note": null,
     "explanation": "Liquidity could not be measured (input unavailable); entries fail when data is missing."}
  ],
  "limits": {"risk_per_trade": "1", "…": "…"},
  "note": null,
  "evaluated_at": "2026-12-21T14:00:00Z"
}
```

Guarantees: `results` lists every applicable rule (§7 data-model.md) in fixed order;
`verdict = approved` iff every `result = pass`; identical input ⇒ byte-identical
serialization; values are system-computed only.
