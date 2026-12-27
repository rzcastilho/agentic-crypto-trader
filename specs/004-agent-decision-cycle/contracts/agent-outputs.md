# Contract: Agent output schemas (feature 004)

The tool `input_schema` sent to the provider per role, and the validation the system applies
afterwards (the system is the authority; the schema is a hint to the model). Requirements:
FR-014–FR-016, FR-019, FR-021, FR-023–FR-026, AG-8.1–AG-8.4. Field semantics: data-model §5.

Common rules (all roles):

- Decimals are JSON **strings** matching `^[0-9]+(\.[0-9]+)?$`; numbers as JSON numbers fail.
- `additionalProperties: false` everywhere. Before strict parsing, keys from the control
  vocabulary (`risk_per_trade`, `limits`, `limit`, `autonomy_threshold`, `mode`, `state`,
  `halt`, `resume`, `stop_instance`, `kill`, `settings`, `config`) are removed at any depth
  and recorded as Ignored Control Attempts (research B15); any *other* unknown key fails.
- `reasoning`: string (stored ≤ 8,000 chars). `invalidation`: non-empty string ≤ 1,000.
- `evidence`: array (≤ 30) of `{"key": string, "value": decimal-string}`; keys index
  `agent_snapshot.evidence_keys`. The index is not sent; the instructions of the market analyst
  and the strategist give its naming rule, and the news analyst leaves `evidence` empty. Only here may the decimal be negative
  (`^-?[0-9]+(\.[0-9]+)?$`): indicators such as MACD are cited exactly as shown.
- Validation errors are given back on the single retry as `path: problem` lines.

## Tool `submit_market_analysis` (market_analyst)

```json
{"type":"object","additionalProperties":false,
 "required":["view","confidence","trend","momentum","volatility_regime","key_levels","invalidation","evidence","reasoning"],
 "properties":{
  "view":{"enum":["bullish","bearish","neutral"]},
  "confidence":{"enum":["low","medium","high"]},
  "trend":{"type":"string","maxLength":200},
  "momentum":{"type":"string","maxLength":200},
  "volatility_regime":{"type":"string","maxLength":200},
  "key_levels":{"type":"array","maxItems":10,"items":{"type":"object","additionalProperties":false,
     "required":["kind","price"],"properties":{"kind":{"enum":["support","resistance"]},"price":{"type":"string"}}}},
  "invalidation":{"type":"string"},
  "evidence":{"$ref":"#/$defs/evidence"},
  "reasoning":{"type":"string"}}}
```

## Tool `submit_news_analysis` (news_analyst)

Same envelope; `view` adds `no_data` (then `confidence` must be `low`, `events` empty);
replaces trend/momentum/volatility/key_levels with
`events: [{headline_ref: integer index into news.items, direction: bullish|bearish|neutral, horizon: "hours"|"days"|"weeks"}]` (≤ 20)
and `source_reliability: string ≤ 200`.

## Tool `submit_strategy_decision` (strategist)

`oneOf` on `decision`:

```json
{"decision":"no_action","reason":"string ≤ 500","invalidation":"…","reasoning":"…"}
{"decision":"entry","proposal":{
   "side":"buy","entry_method":"market|limit","reference_price":"dec","tolerance":"dec (0,0.05]",
   "stop_price":"dec (0,ref)","target_price":"dec >ref (optional)","time_exit_candles":"int 1..200 (optional)",
   "confidence":"low|medium|high","rationale":"non-empty","evidence":[…],"requested_quantity":"dec >0 (optional)"},
 "invalidation":"…","reasoning":"…"}
{"decision":"position_action","action":{"kind":"hold|adjust_stop|partial_exit|full_exit",
   "new_stop":"dec (adjust_stop only)","quantity":"dec (partial_exit only)"},"invalidation":"…","reasoning":"…"}
```

Validation beyond schema: at least one of `target_price` / `time_exit_candles`; `side` must be
`buy`; both entry and action present, or neither → invalid; `entry` while position open →
invalid (`entry_while_position_open`); any non-`hold` action with no position → invalid;
`hold` with no position → outcome `no_action`, reason `hold_with_no_open_position`.
On a revision request, `decision` may be `no_action` (= decline revision).

## Tool `submit_risk_verdict` (risk_manager)

```json
{"type":"object","additionalProperties":false,
 "required":["verdict","reasons","concerns","invalidation","reasoning"],
 "properties":{
  "verdict":{"enum":["approve","reduce","veto"]},
  "quantity":{"type":"string","description":"required iff verdict = reduce; must be lower than the proposed quantity"},
  "reasons":{"type":"array","minItems":1,"items":{"type":"string"}},
  "concerns":{"type":"array","items":{"type":"string"}},
  "invalidation":{"type":"string"},
  "reasoning":{"type":"string"}}}
```

Validation beyond schema: `quantity` present iff `reduce`; `0 < quantity < proposed`;
any key naming price, stop, target, method, tolerance, or a larger quantity → validation
failure (it can only approve, reduce, or veto — FR-019). A `reduce` below the pair's
`min_order_size` or giving `value < min_order_value` → treated as veto
(`reduced_below_minimum`).

## Versioning

Each schema is a `const &str` beside its role's instructions; the role's instructions version
(`<role>@<semver>`) changes whenever its schema changes and is recorded in every v2 record
(FR-038). A unit test proves each schema's property names equal the Rust type's fields.
