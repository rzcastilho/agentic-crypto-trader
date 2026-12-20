# Feature Specification: Exchange-Neutral Market Data from Binance

**Feature Branch**: `feature/002-exchange-market-data`

**Created**: 2026-12-20

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/001-mvp/002-exchange-market-data.md (id 002, exchange-market-data)": a running Instance sees its market — it validates the pair and interval against the exchange, warms up on history, and keeps live candles, best bid and ask, and traded volume current, through an exchange-neutral adapter contract with Binance spot as the only adapter.

**Source requirements**: FR-1.3, FR-1.4 (exchange-offered intervals), FR-2.6 (public data only), FR-3.1, FR-3.2, FR-3.3, FR-3.8, FR-4.2 and FR-4.3 (candles, bid/ask, volume, deterministic indicators), FR-9.15 (last-data time and stale indicator), INT-1.1 (Identity-capabilities, Reference, Market data, Health groups), INT-1.2, INT-1.3 (data gap row), INT-1.4 (conformance), INT-6, RP-7.1, RP-7.3, EC-1.1, EC-1.2, EC-1.5, EC-5.1, EC-5.4, DM-3 (candle series, indicator values, best bid/ask/spread, recent volume, freshness timestamps). Constitution principles IV, V, VI, IX apply.

**Prerequisite**: 001-cli-walking-skeleton (Instance lifecycle, start/list/status/stop, placeholder dashboard).

## Clarifications

### Session 2026-12-20 (specify)

Assumed defaults (no source settles them; conventional choice taken):

- Q: Which technical indicators are computed? → A: A fixed default set, computed from closed candles only: simple moving average (20, 50, 200 periods), exponential moving average (12, 26), relative strength index (14), MACD (12, 26, 9), average true range (14), Bollinger bands (20 periods, 2 deviations), and average volume (20). The set is fixed in this feature; Operator-selectable indicators are out of scope.
- Q: How much history is "enough"? → A: The longest indicator look-back in the set (200 closed candles) at the Instance's interval, and the same count at the one longer interval. "Longer interval" is the next entry in the supported set (5m→15m, 15m→30m, 30m→1h, 1h→4h, 4h→1d). `1d` has no longer interval, so only its own series is loaded.
- Q: What is "one missed candle"? → A: *Superseded by the clarify session below* — a candle whose expected close time has passed by more than a 10-second grace without the closed candle having been received.
- Q: Clock-offset tolerance and check cadence? → A: Offset is the absolute difference between machine clock and exchange time, compensated for request round-trip. An offset strictly above 1 second is flagged (RP-7.3). Checked at start and every 5 minutes.
- Q: Polling fallback cadence? → A: While the live connection is down, bid/ask and the latest candle are polled every 5 seconds, so a healthy fallback stays inside the 10-second bid/ask tolerance. Live connection retries use increasing delays capped at 60 seconds.
- Q: Close-match rule for an unlisted pair? → A: Up to 5 listed spot pairs, ranked by closeness; pairs sharing the base asset or the quote asset are preferred over unrelated look-alikes. Only the canonical `BASE/QUOTE` form is shown to the Operator.
- Q: How are trading rules refreshed? → A: Fetched at start and refreshed every 60 minutes while the Instance runs; a failed refresh keeps the last good rules and is logged as a warning, and rules older than 24 hours are reported as stale in status.
- Q: How are volume and spread presented? → A: Recent traded volume is the base-asset volume over the last 24 hours and over the current candle, both as exact decimals. Spread is `(ask − bid) / mid`, computed by the system.
- Q: Where does the "data stale" and "clock" state show? → A: In the Instance's status output (human and machine-readable) and in the dashboard header. Entry blocking itself is enforced by later features (policy engine); this feature only computes and exposes the blocking conditions.
- Q: Is the real Binance service exercised by default tests? → A: No. Default tests use an in-process fake exchange implementing the same contract; tests against the real public Binance endpoints are opt-in only (Constitution VI).
- Q: What happens to the Instance if the pair is suspended/delisted while running? → A: Reported as a market-data condition (data stale with reason "pair not trading normally", RP-7.8); halting is a later feature. This feature only surfaces the condition.

### Session 2026-12-20 (clarify reviewer)

Derived from sources:

- Q: Does the one longer interval have to be warmed up before entries are possible, and how is the countdown computed? → A: Yes. FR-4.2 requires the Market Snapshot to contain the longer interval and its indicators, EC-1.5 says "skip entries until enough candles exist", and Constitution II says missing data fails entries. Warm-up is complete only when **every required series** (Instance interval and, except for `1d`, the next longer interval) holds at least 200 closed candles. The countdown is reported **per series** (remaining closed candles at that interval) and the estimated time until entries are possible is the **largest** of `remaining × interval` across required series. Example: a new pair with 40 closed `1h` candles and 10 closed `4h` candles reports `1h: 160 remaining`, `4h: 190 remaining`, estimated 760 hours.
- Q: What exactly is "one missed candle" (RP-7.1)? → A: The stricter reading, because missing data fails entries (Constitution II): for the current series, if the injected clock is more than **10 seconds past the expected close time** of a candle and that closed candle has not been received, data is stale with reason "candle missed". This replaces the earlier "one further interval-plus-grace" wording.
- Q: Does a failed exchange validation leave an Instance record? → A: No. 001 FR-024: pair, interval, and exchange-reachability validation all run before the Instance record is created, so a rejected start leaves nothing in `list`. A failure **after** the record exists (e.g. warm-up history load exceeding its 60-second rate-limit bound) ends the record in Failed with the reason and a non-zero exit.
- Q: How does `status` in another terminal see live market data, given each Instance is its own foreground process (001 clarification)? → A: The running Instance persists a market-data health snapshot alongside its Instance record (atomic write, Operator-only file permissions per Constitution VII) on every state change and at least once per second; `status` reads it and shows the snapshot's write time. When the process is gone, 001's crash detection applies and the market section is shown as not current.
- Q: Where are pair suspensions/delistings detected while running (RP-7.8)? → A: The pair's trading status is re-read from the exchange together with the 5-minute clock check and on every 60-minute rules refresh, and immediately when any request for the pair returns an error the adapter classifies as "pair not trading". A not-trading pair sets stale with reason "pair not trading normally".

Assumed defaults (no source settles them; conventional choice taken):

- Q: Where does the fee schedule come from when only public data is allowed (FR-2.6 vs FR-3.3)? → A: Account-specific fees need a credential, which this feature must not use. The adapter therefore supplies the exchange's **published standard-tier spot fee schedule** (maker and taker rates as exact decimals; for Binance spot 0.1 % maker, 0.1 % taker) as an adapter-internal constant, labelled with source `exchange default tier` in status. Account-specific fees replace it in 004-live-trading. Conventional: EC-3.13 already treats "the exchange's default" fee as the fallback.
- Q: Indicator formulas and exact-decimal precision? → A: Standard textbook definitions, computed with exact decimals at full internal precision, with each **reported** value rounded half-to-even to **8 decimal places** (the finest price/quantity precision Binance spot uses):
  - SMA: arithmetic mean of the last n closes.
  - EMA: smoothing factor 2/(n+1), seeded with the SMA of the first n closes.
  - RSI 14: Wilder smoothing, seeded with the simple mean of the first 14 gains and losses; RSI = 100 when average loss is 0 and average gain > 0; RSI = 50 when both are 0.
  - MACD 12/26/9: MACD line = EMA12 − EMA26; signal = EMA9 of the MACD line (seeded with SMA of its first 9 values); histogram = MACD − signal.
  - ATR 14: true range = max(high − low, |high − previous close|, |low − previous close|) (first candle: high − low); Wilder smoothing seeded with the SMA of the first 14 true ranges.
  - Bollinger 20/2: middle = SMA20; bands = middle ± 2 × population standard deviation of the last 20 closes; square root by a deterministic decimal Newton iteration to full internal precision.
  - Average volume 20: arithmetic mean of the last 20 closed-candle base volumes.
  - An indicator without enough candles is reported as **unavailable** (never 0). Reference tables are produced by an independent high-precision computation of these definitions, committed as test fixtures, and must match exactly at 8 decimal places.
- Q: Close-match ranking? → A: Group 1: tradable spot pairs sharing the base or the quote asset; group 2: other tradable pairs whose canonical `BASE/QUOTE` text is within edit distance 2. Within a group, sort by edit distance on the canonical text, then alphabetically. Group 1 before group 2; at most 5 shown. If none qualify, the error says "no close matches found" and still exits non-zero.
- Q: How is bid/ask freshness kept on a quiet market where the live feed only pushes on change? → A: If no bid/ask update arrives for 5 seconds on a healthy live connection, the system requests the current best bid/ask once; a valid response counts as a received update. So a quiet but connected market never goes stale; a disconnected one does after 10 seconds.
- Q: Which time is used for freshness? → A: Age is measured on the injected clock's monotonic reading taken at receipt (immune to wall-clock jumps); the displayed "last received" time is the injected UTC wall-clock reading at receipt. Exchange event timestamps are kept on candles (open/close times) and used for candle boundaries and expected close times.
- Q: How is clock offset measured? → A: offset = exchange time − midpoint of local send and receive times (injected clock); reported in milliseconds with sign; flagged when |offset| > 1000 ms.
- Q: How are request limits shared between Instances (separate processes)? → A: The adapter honours the exchange-reported consumed request quota (which the exchange counts per client address, so it is naturally shared across processes) and pauses new requests when consumption reaches 80 % of the limit, resuming in the next limit window; any explicit "retry after" from the exchange is obeyed. No inter-process coordination file is introduced.
- Q: Does the dashboard update without manual refresh (FR-9.15)? → A: The placeholder page remains server-rendered; the header section adds an automatic page reload every 5 seconds. Real-time push is left to the full dashboard feature.
- Q: Machine-readable status shape? → A: The 001 status JSON gains one additive `market` object (pair rules, warm-up, last-received times per kind, bid/ask/spread, volume, feed state, stale flag and reasons, clock offset and flag, rules age); existing fields are unchanged so 001 consumers keep working. Times are UTC RFC 3339; decimals are strings.
- Q: Does start wait for warm-up? → A: Yes. Start reaches Running only after history is loaded (or found insufficient, in which case it runs with the countdown). Under rate limiting this may take up to 60 seconds; beyond that the Instance ends Failed with an actionable message.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Start only on a real, tradable pair and a supported interval (Priority: P1)

The Operator starts an Instance with a pair and interval. Before the Instance runs, it checks the pair against the exchange's list of tradable spot pairs and the interval against what the exchange offers. A pair that is unknown, or listed but not tradable on spot, makes the program exit, naming the nearest listed pairs. An interval the exchange does not offer makes it exit, listing the intervals that are available. A valid pair and interval start normally and the startup summary shows the canonical pair together with its trading rules (price and quantity increments, minimum and maximum order size, minimum order value, fees).

**Why this priority**: Every later feature trades on this pair. Starting on a mistyped or delisted pair would only fail later and more expensively. This is also the smallest slice that proves the exchange-neutral contract end to end (reference data in, canonical form out).

**Independent Test**: With the fake exchange listing `BTC/USDT` and `ETH/USDT`, start `BTC/USDX` and confirm the program exits non-zero with nearest matches; start `BTC/USDT` with `1h` and confirm it runs and prints trading rules; start with an interval the fake does not offer and confirm the exit lists the offered ones.

**Acceptance Scenarios**:

1. **Given** the exchange lists `BTC/USDT` and `BTC/USDC`, **When** the Operator starts `BTC/USDX`, **Then** the program exits non-zero, writes to the error stream that the pair is not listed, lists up to 5 nearest listed pairs (including `BTC/USDT`), and no Instance record is created (nothing new appears in `list`).
2. **Given** a pair that the exchange lists but marks as not tradable on spot, **When** the Operator starts it, **Then** the program exits non-zero stating the pair is listed but not tradable on spot and offers nearest tradable matches.
3. **Given** a supported-by-the-product interval that the exchange does not offer for spot, **When** the Operator starts with it, **Then** the program exits non-zero naming the interval and listing the intervals the exchange offers.
4. **Given** a listed, tradable pair and an offered interval, **When** the Operator starts the Instance, **Then** it reaches Running and the startup summary and status show the canonical pair, exchange, and trading rules (price increment, quantity increment, minimum and maximum order size, minimum order value, fee schedule).
5. **Given** the exchange cannot be reached at start, **When** the Operator starts an Instance, **Then** the program exits non-zero with an error that states what happened (exchange unreachable), that no Instance was started, and what to do (check the network and retry). It does not guess the pair is valid.
6. **Given** any start, **When** the Operator has not configured any exchange credential, **Then** start still succeeds, because only public data is used.

---

### User Story 2 - Warm up on history and compute indicators deterministically (Priority: P1)

After validation, the Instance loads enough closed historical candles for its own interval and one longer interval, then computes the fixed indicator set. The same candles always produce the same indicator values, to the same exact-decimal precision. Once warm-up is complete the Instance knows it has "enough history for indicators" and reports so in status. When a newly listed pair has fewer candles than needed, the Instance still runs, but status and the dashboard show a countdown of how many closed candles (and roughly how much time) remain before entries are possible.

**Why this priority**: Indicators are the factual basis for every later decision (FR-4.3). Without warm-up and a clear "not enough history yet" state, later features would reason on partial data.

**Independent Test**: Feed the fake exchange a fixed candle history and confirm the indicator values equal a published reference table for that history, identical on repeated runs. Feed it only 40 closed `1h` candles (10 closed `4h` candles) and confirm the Instance runs with a countdown of 160 `1h` and 190 `4h` candles and an estimate of 760 hours.

**Acceptance Scenarios**:

1. **Given** a pair with at least 200 closed candles at both the Instance interval and the one longer interval, **When** the Instance starts, **Then** both series are loaded, indicators are computed, and status shows warm-up complete.
2. **Given** a fixed candle history, **When** the indicators are computed twice (including in separate runs), **Then** every indicator value is identical, and each matches the reference value for that history.
3. **Given** a newly listed pair with only 40 closed `1h` candles (and therefore 10 closed `4h` candles) and Instance interval `1h`, **When** the Instance starts, **Then** it runs (does not exit), status reports "insufficient history", shows a per-series countdown (`1h`: 160 remaining, `4h`: 190 remaining), and an estimated time until entries are possible of 760 hours (the largest remaining time).
4. **Given** the countdown is active, **When** a new candle closes at a required interval, **Then** that series' countdown decreases by one and the estimate is recomputed; **When** every required series reaches zero, **Then** status reports warm-up complete and the countdown disappears.
5. **Given** the interval is `1d`, **When** the Instance warms up, **Then** only its own series is required, and status does not report a missing longer interval.
6. **Given** the historical response contains a duplicated, out-of-order, or still-open candle, **When** it is loaded, **Then** only closed candles in strict time order, without duplicates, are used for indicators.

---

### User Story 3 - Keep live candles, bid/ask, and volume current (Priority: P1)

While running, the Instance keeps the latest candle (forming and closed), best bid, best ask, spread, and recent traded volume up to date from the exchange's live feed, and records when each kind of data was last received. A closed candle is appended to the series and indicators are recomputed from closed candles only. The status output and the dashboard header show the time of the last received market data.

**Why this priority**: Live, trustworthy data is the point of the feature; the history in Story 2 is only the starting point.

**Independent Test**: Drive the fake exchange's live feed with a scripted sequence (ticks, a candle close) and confirm status shows the latest bid/ask, spread, volume, an appended candle, recomputed indicators, and the last-data time equal to the last tick.

**Acceptance Scenarios**:

1. **Given** a running Instance, **When** the live feed delivers a new best bid and ask, **Then** status shows them, the computed spread, and an updated last-received time within 1 second of the tick.
2. **Given** a forming candle, **When** the live feed reports its close, **Then** the candle is appended to the closed series exactly once and indicators are recomputed from closed candles only; the forming candle never affects indicator values.
3. **Given** traded volume updates, **When** they arrive, **Then** recent volume for the current candle and the last 24 hours is updated.
4. **Given** the Operator opens the dashboard, **When** the page renders, **Then** the header shows the time of the last received market data and whether data is fresh or stale.
5. **Given** the exchange offers no live feed for some data, **When** that data is needed, **Then** the adapter declares the lack of real-time capability and the Instance uses polling for it from the start.

---

### User Story 4 - Survive a dropped connection, flag staleness, backfill on recovery (Priority: P2)

When the live connection drops, the Instance reconnects on its own and falls back to polling in the meantime. If bid/ask is older than 10 seconds, or one candle that should have closed has not been received, data is marked stale (this will block entries once later features enforce it) and the reason is shown. When the connection recovers, any candles missed during the outage are fetched and inserted so the series has no gap, then staleness clears.

**Why this priority**: Real connections drop routinely (EC-5.1). Trading on silently stale or gapped data is the failure this feature exists to prevent, but the happy path (Stories 1–3) must exist first.

**Independent Test**: With the fake exchange, cut the live feed for three candle intervals while keeping or cutting polling; confirm the sequence reconnect → polling → stale (when tolerance exceeded) → backfill → fresh, and a gapless series afterwards.

**Acceptance Scenarios**:

1. **Given** a running Instance with a healthy feed, **When** the live connection drops, **Then** the Instance attempts reconnection with increasing delay capped at 60 seconds, switches to polling, and status reports the feed as "reconnecting, polling".
2. **Given** polling works, **When** bid/ask data keeps arriving at least every 10 seconds, **Then** data is not marked stale.
3. **Given** neither live feed nor polling delivers bid/ask, **When** the newest bid/ask is older than 10 seconds, **Then** data is marked stale with reason "bid/ask older than 10 seconds", the dashboard header and status show the stale indicator, and the time of the last received data remains visible and unchanged.
4. **Given** a candle should have closed but has not been received more than 10 seconds after its expected close, **When** that time passes, **Then** data is marked stale with reason "candle missed".
5. **Given** data is stale and the series has a gap of N candles, **When** the connection recovers, **Then** the missing N candles are fetched, inserted in order without duplicates, indicators are recomputed, and the stale marker clears once bid/ask is fresh and the series is gapless.
6. **Given** the backfill itself fails, **When** it is retried, **Then** data stays stale (never reported fresh with a gap) and retries continue with backoff.
7. **Given** the Instance was stopped by the user, **When** the Operator stops it, **Then** feeds and retries end cleanly and the port and connections are released.

---

### User Story 5 - Detect machine clock drift against exchange time (Priority: P2)

At start and every 5 minutes, the Instance compares the machine clock with the exchange's time. An offset above 1 second is flagged in status and the dashboard, with the measured offset and the statement that entries will be blocked; an offset at or below 1 second is reported as OK. Offset is reported even when it is fine, so the Operator sees it.

**Why this priority**: Candle boundaries, order timestamps, and expiry depend on accurate time (INT-6). It is small but protects every later time-based rule.

**Independent Test**: Set the fake exchange time 1.5 seconds ahead of the injected clock and confirm status reports an offset of 1.5 seconds with the "entries blocked" condition; then 0.9 seconds and confirm OK.

**Acceptance Scenarios**:

1. **Given** the machine clock and exchange time differ by 1.5 seconds, **When** the clock check runs, **Then** status and dashboard report the measured offset and the condition that will block entries (clock offset beyond tolerance).
2. **Given** the offset is exactly 1.0 second, **When** the check runs, **Then** it is not flagged (tolerance is "above 1 second").
3. **Given** a flagged offset, **When** a later periodic check measures 0.4 seconds, **Then** the flag clears.
4. **Given** the exchange time cannot be fetched at start, **When** the check fails, **Then** the offset is reported as "unknown", the Instance treats the clock condition as blocking (missing data fails entries), and the check is retried at the next period.
5. **Given** the injected clock and fake exchange time, **When** tests run, **Then** no real time source or network is used.

---

### User Story 6 - Everything outside the adapter stays exchange-neutral and errors are normalized (Priority: P2)

All exchange access in this feature goes through one adapter contract that declares its capabilities and exposes pairs, trading rules, exchange time, candles, and live updates in neutral vocabulary only. Binance is the first and only adapter. Errors from the exchange are mapped to six common categories — rejected by rule, insufficient balance, rate limited, temporarily unavailable, authentication failure, unknown outcome — and everything outside the adapter sees only those. A conformance check, runnable against the fake exchange by default and the real public endpoints on request, defines what a conforming adapter does.

**Why this priority**: This is the architectural guarantee (Constitution IV) that lets later features and a second exchange be added without rework, but it has little Operator-visible effect on its own.

**Independent Test**: Run the conformance check against the fake adapter and the Binance adapter (the latter against recorded responses); confirm both pass. Search the product outside the adapter module for exchange-specific symbols, endpoints, and error codes and find none.

**Acceptance Scenarios**:

1. **Given** the adapter, **When** capabilities are requested, **Then** it declares: offered intervals, whether real-time data is available, whether it has a test environment, and — for the trading half arriving later — supported order types and stop semantics as "not yet provided in this version".
2. **Given** the exchange's own symbol for a pair (e.g. `BTCUSDT`), **When** pairs are listed, **Then** each is returned in canonical `BASE/QUOTE` form with a mapping held only inside the adapter; no component outside the adapter receives or logs the exchange symbol.
3. **Given** an exchange response indicating a rate limit, **When** it occurs, **Then** the adapter delays further requests itself, reports "rate limited" in health status, and surfaces category "rate limited" to the caller only if the request cannot be completed.
4. **Given** each of the six error categories, **When** a matching exchange error is simulated, **Then** it is surfaced in exactly that category with a message stating what happened; an unrecognised error is surfaced as "temporarily unavailable" for read-only market data.
5. **Given** the adapter's contract, **When** the conformance check is run, **Then** it covers capabilities, pair listing, trading rules, exchange time, historical candles, live updates, error classification, and request-limit behaviour, and reports pass or fail for each.
6. **Given** a second adapter is later added, **When** it passes the conformance check, **Then** no change is needed to indicators, staleness logic, or status/dashboard rendering.

---

### Edge Cases

- **Pair delisted or suspended while running** (EC-5.1 / RP-7.8): exchange reports the pair as not trading normally; data is marked stale with that reason; Instance does not crash.
- **Exchange maintenance or total outage at start**: start fails with an actionable message (User Story 1, scenario 5); at runtime it is the same as a dropped connection.
- **Machine sleeps or is offline for several candles**: on wake, backfill fetches every missed closed candle in order; missed cycles are not replayed (EC-5.3).
- **Backfill larger than the exchange's per-request limit**: fetched in pages; the series remains ordered and without duplicates.
- **Duplicate or late candle updates from the live feed**: the same closed candle is never appended twice; a late update for an already-closed candle is ignored unless it differs, in which case the exchange's final value replaces it and indicators are recomputed.
- **Candle with zero volume or no trades**: accepted as a valid candle; indicators handle it without division faults.
- **Crossed or zero book (bid ≥ ask, or a zero price)**: rejected as invalid data, not shown as current, and counts toward staleness.
- **Trading rules unavailable or changed mid-run**: last good rules kept; refresh failure logged; rules older than 24 hours reported stale.
- **Rate limited during warm-up**: warm-up is slowed by the adapter, not failed; start waits up to a bounded time (60 seconds) then exits with a clear message.
- **Clock jump on the machine while running**: next periodic check detects the offset; data age is measured on the monotonic clock, so freshness stays correct.
- **Pair names with unusual look-alikes** (e.g. `BTC/USDT` vs `BTC/USDC` vs `WBTC/BTC`): close matches are ranked by shared base/quote then similarity; the list is capped at 5.
- **Two Instances on the same pair**: each keeps its own state; each adapter honours the exchange-reported consumed request quota (shared per client address) and pauses at 80 % of the limit, so neither exceeds the shared limit.
- **Quiet market on a healthy connection**: no bid/ask push for 5 seconds triggers one bid/ask request; a valid answer refreshes freshness, so data is not marked stale.
- **No close match exists**: the rejection says "no close matches found" and still exits non-zero.

## Requirements *(mandatory)*

### Functional Requirements

**Adapter contract and neutrality**

- **FR-001**: The system MUST access the exchange only through one exchange-neutral adapter contract covering the identity, reference, and market-data groups of INT-1.1 (declared capabilities, tradable spot pairs, trading rules, exchange time, historical candles, live candle updates, best bid/ask, recent volume, connectivity and rate-limit status). (FR-3.1)
- **FR-002**: The system MUST NOT expose or accept an exchange-specific symbol, endpoint, or error code anywhere outside the Binance adapter; the rest of the product uses canonical pairs, neutral candles, and neutral error categories only. (FR-3.1, Constitution IV)
- **FR-003**: The adapter MUST declare its capabilities, including offered candle intervals, availability of real-time data, and presence of a test environment. (FR-3.2)
- **FR-004**: The Binance spot adapter MUST be the only adapter, MUST work with public data only, and MUST NOT require or read any exchange credential. (FR-2.6, C-1)
- **FR-005**: The adapter MUST map each tradable spot pair to the canonical `BASE/QUOTE` form and back, with the mapping private to the adapter. (INT-1.1)
- **FR-006**: The adapter MUST provide, per pair, price increment, quantity increment, minimum and maximum order size, minimum order value, and fee schedule (maker and taker rates) as exact decimals, fetched at start and refreshed every 60 minutes; the fee schedule in this feature is the exchange's published standard tier, labelled `exchange default tier`. A failed refresh keeps the last good rules; rules older than 24 hours are reported stale. (FR-3.3)
- **FR-007**: The adapter MUST throttle its own requests to the exchange's limits (pausing at 80 % of the exchange-reported consumed quota and obeying any retry-after), report when it is being limited, and MUST reconnect dropped live connections on its own and report gaps so the system can backfill. (INT-1.2.2, INT-1.2.4)
- **FR-008**: The adapter MUST classify every error into exactly one of: rejected by rule, insufficient balance, rate limited, temporarily unavailable, authentication failure, unknown outcome; unrecognised read-only errors are classified temporarily unavailable. (FR-3.8, INT-1.2.5)
- **FR-009**: A conformance check derived from the contract MUST exist, MUST pass for the Binance adapter and for the in-process fake exchange, and MUST be the acceptance gate for any future adapter. (INT-1.4, Constitution IV)

**Start-time validation**

- **FR-010**: On start, the system MUST verify that the pair is listed and tradable on spot on the selected exchange; otherwise it MUST exit non-zero, naming up to 5 nearest tradable pairs ranked as in Clarifications (shared base/quote first, then edit distance ≤ 2), and MUST create no Instance record. (FR-1.3, EC-1.1, 001 FR-024)
- **FR-011**: On start, the system MUST reject an interval that the exchange does not offer, exit non-zero, and list the offered intervals. (FR-1.4, EC-1.2)
- **FR-012**: If the exchange cannot be reached at start, the system MUST exit non-zero with a message stating what happened, that no Instance started, and what the Operator should do. (NFR-7.4)
- **FR-013**: Starting MUST NOT require any exchange credential. (FR-2.6)

**History and indicators**

- **FR-014**: On start, the system MUST load at least 200 closed candles at the Instance's interval and, when a longer interval exists in the supported set, at least 200 closed candles at the next longer interval. Start reaches Running only after this load completes or the history is found insufficient; a load delayed by rate limiting beyond 60 seconds ends the Instance Failed with an actionable message.
- **FR-015**: The system MUST compute the fixed indicator set (SMA 20/50/200, EMA 12/26, RSI 14, MACD 12/26/9, ATR 14, Bollinger 20/2, average volume 20) from closed candles only, deterministically, using exact decimals, for every loaded interval, using the formulas in Clarifications, with reported values rounded half-to-even to 8 decimal places and indicators lacking data reported as unavailable. (FR-4.3, Constitution IV)
- **FR-016**: Candle series MUST be kept in strict time order with no duplicates; a still-open candle MUST NOT enter the closed series or any indicator.
- **FR-017**: If any required series (Instance interval, and the next longer interval unless the interval is `1d`) has fewer than 200 closed candles, the Instance MUST still run, MUST report "insufficient history" with the remaining closed candles per series and an estimated time until entries are possible equal to the largest `remaining × interval`, and MUST update this each time a candle closes at a required interval. (EC-1.5, FR-4.2, Constitution II)

**Live data and freshness**

- **FR-018**: While running, the system MUST keep current: the forming candle, each newly closed candle, best bid, best ask, spread `(ask − bid) / mid`, and recent traded volume (current candle and last 24 hours), using the live feed where the adapter declares it and polling otherwise. (INT-1.1)
- **FR-019**: The system MUST record, per data kind (bid/ask, candles, volume), the time of the last received update as the injected clock's UTC reading at receipt, and MUST measure data age on the injected monotonic clock. On a healthy live connection with no bid/ask update for 5 seconds, the system MUST request bid/ask once; a valid response counts as received. (DM-3 freshness timestamps, NFR-5.4)
- **FR-020**: The system MUST mark data stale when bid/ask is older than 10 seconds, when the injected clock is more than 10 seconds past a candle's expected close time and that closed candle has not been received, or when the exchange reports the pair as not trading normally (checked every 5 minutes, at every rules refresh, and on any pair-not-trading error), and MUST record each active reason. (RP-7.1, RP-7.8)
- **FR-021**: Invalid book values (zero price, bid ≥ ask) MUST be rejected and MUST NOT refresh the last-received time.
- **FR-022**: On live-connection loss, the system MUST reconnect with increasing delays capped at 60 seconds, fall back to polling at 5-second intervals, and keep reporting feed state. (EC-5.1, INT-1.2.4)
- **FR-023**: On recovery, the system MUST fetch every candle missed during the outage, insert them in order without duplicates, recompute indicators, and clear stale only when bid/ask is fresh and the series is gapless; a failed backfill MUST leave data stale and be retried.
- **FR-024**: Staleness and the clock condition MUST be exposed as "entries will be blocked" conditions with reasons in the Instance's status; this feature MUST NOT place or cancel any order. (RP-7.1, RP-7.3, EC-5.4)

**Clock**

- **FR-025**: The system MUST compare the machine clock with exchange time at start and every 5 minutes, report the measured offset (exchange time − midpoint of local send and receive, in signed milliseconds), and flag an absolute offset strictly above 1000 ms as a condition that will block entries; an exchange time that cannot be fetched MUST be reported as "unknown" and treated as blocking. (INT-6, RP-7.3)
- **FR-026**: All time reads MUST go through an injected clock so that tests are deterministic. (Constitution VI)

**Presentation**

- **FR-027**: The Instance's status (human-readable and machine-readable) MUST show: canonical pair, trading rules, warm-up state or countdown, last received data time per kind, bid/ask, spread, recent volume, feed state (live / reconnecting-polling / polling-only), stale state with reason, clock offset with its blocking flag, and rules age. The running Instance MUST persist this market-data snapshot (Operator-only permissions) on every change and at least once per second so `status` from another terminal reads it; machine-readable output adds a single `market` object without changing 001 fields. (FR-9.15, DM-3)
- **FR-028**: The dashboard header MUST show the time of the last received market data and a clear indicator when data is stale or the Instance is disconnected, without exposing exchange-specific names; the page reloads itself every 5 seconds. (FR-9.15)
- **FR-029**: Errors shown to the Operator MUST state what happened, what the system did, and what the Operator should do. (NFR-7.4)

**Quality and scope**

- **FR-030**: The default test suite MUST be hermetic, using an in-process fake exchange implementing the same contract; tests against real public endpoints MUST be opt-in only. (Constitution VI)
- **FR-031**: This feature MUST NOT read account data or balances, place, cancel, or query orders, or request withdrawals or transfers; those contract groups arrive in later features. (Constitution II, IX)

### Key Entities *(include if feature involves data)*

- **Exchange Adapter Contract**: The neutral set of operations the product uses for identity, reference, and market data, plus the capabilities an adapter declares and the six error categories it reports.
- **Adapter Capabilities**: What an adapter declares about itself: offered intervals, real-time data availability, test environment, and (placeholders for later) order and stop capabilities.
- **Canonical Pair**: A base asset and a quote asset, independent of any exchange's symbol form.
- **Trading Rules**: Per pair price increment, quantity increment, minimum and maximum order size, minimum order value, and fee schedule, all exact decimals, with the time they were fetched.
- **Candle**: Open, high, low, close, volume, and open/close times (UTC) for one interval; closed or forming.
- **Candle Series**: Ordered, gapless closed candles for one pair and interval, plus the forming candle.
- **Indicator Set**: The fixed deterministic values computed from a closed candle series, tied to the series' latest closed candle.
- **Order Book Top**: Best bid, best ask, and spread with the time received.
- **Recent Volume**: Base-asset volume for the current candle and the last 24 hours.
- **Market Data Health**: Per data kind last-received time, feed state, warm-up state (complete or countdown), stale flag and reason, and clock offset with its blocking flag.
- **Neutral Error Category**: One of rejected by rule, insufficient balance, rate limited, temporarily unavailable, authentication failure, unknown outcome.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: For an unlisted or untradable pair, 100% of start attempts exit non-zero without a running Instance and name at least one nearest match when any listed pair shares the base or quote asset.
- **SC-002**: With the exchange reachable, an Instance with a fully available history shows warm-up complete and current market data within 15 seconds of start.
- **SC-003**: Indicator values are identical across 100 repeated computations of the same history, and match the reference values for the fixed test histories exactly.
- **SC-004**: During normal operation, the shown best bid/ask is never more than 10 seconds old; when it is, the data is marked stale in 100% of cases within 1 second of crossing the tolerance.
- **SC-005**: After a simulated connection loss of up to 10 candle intervals, 100% of missed candles are backfilled and the series is gapless; no run reports fresh data while a gap exists.
- **SC-006**: A clock offset above 1 second is flagged in 100% of checks, and none at or below 1 second is flagged; flags clear at the next check after the offset falls back.
- **SC-007**: The time of the last received data is visible in the dashboard header and status in 100% of runs, and is never later than the real last tick.
- **SC-008**: No exchange-specific symbol, endpoint, or error code appears outside the adapter module, verified by an automated check; the conformance check passes for both the fake and Binance adapters.
- **SC-009**: The full default test suite passes with no network access, and a fresh Operator needs no exchange credential to run a paper Instance on live public data.

## Assumptions

- **Public data only**: no account, balance, order, or credential handling in this feature; the trading half of the adapter contract arrives in 004-live-trading (scope boundary).
- **Binance spot only**: version 1 supports one exchange (C-1); the neutral contract is built for a later second exchange but no second adapter is built here (Constitution IX).
- **Fixed indicator set and warm-up size**: see Clarifications; Operator-selectable indicators and per-indicator warm-up are out of scope.
- **Supported intervals** are those fixed by 001 (5m, 15m, 30m, 1h, 4h, 1d); this feature narrows them to what the exchange offers and rejects the rest at start.
- **Blocking is exposed, not enforced**: stale data and clock offset are published as entry-blocking conditions; the policy engine that acts on them is a later feature.
- **Dashboard** remains the placeholder page from 001 with a header added; the real dashboard is a later feature.
- **Persistence**: market data is held in memory for the Instance's lifetime and re-fetched on start; storing candles for backtests or audit is out of scope.
- **Network**: a working internet connection to the exchange's public endpoints is required to start; transient loss afterwards is handled as described.
- **Time**: all timestamps are stored and shown in UTC; the clock is injected for tests.
- **Later features** (agent cycle, policy engine, paper execution, live trading) depend on the market-data state and conditions defined here; they are not started here.
