//! US1 (012): the spend figures (cycle, trade, day, role, since start, rolling 30 days) are
//! reproducible from the records and equal hand-computed sums (QS3, SC-001). Hermetic.

mod common;

use actrader::agents::roles::AgentRole;
use actrader::spend::ledger::{SpendEntry, SpendLedger};
use common::spend::{SpendTrail, usage_entry};
use rust_decimal::Decimal;
use time::macros::datetime;
use uuid::Uuid;

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

#[test]
fn figures_replayed_from_the_trail_equal_the_hand_sums() {
    let dir = tempfile::tempdir().unwrap();
    let mut trail = SpendTrail::new(dir.path());
    // Day 1: 0.01 + 0.02 + 0.03 = 0.06. Day 2: 0.10 + 0.04 + 0.05 = 0.19 (one cost unknown).
    trail.append_cycle(datetime!(2026-12-20 09:00:00 UTC), ["0.01", "0.02", "0.03"]);
    trail.append_cycle(
        datetime!(2026-12-21 09:00:00 UTC),
        ["0.10", "0.04", "unknown"],
    );
    trail.append_cycle(datetime!(2026-12-21 10:00:00 UTC), ["0.05", "0", "0"]);

    let ledger = SpendLedger::from_trail(&trail.trail).unwrap();
    assert_eq!(ledger.len(), 9);
    let now = datetime!(2026-12-21 12:00:00 UTC);

    let day = ledger.day(now);
    assert_eq!(
        (day.known_sum, day.requests, day.unknown),
        (dec("0.19"), 6, 1)
    );
    let since = ledger.since_start(now);
    assert_eq!(since.known_sum, dec("0.25"));
    assert_eq!(since.unknown, 1);
    assert_eq!(ledger.rolling_30d(now).known_sum, dec("0.25"));

    // Per-role figures add up to the total.
    let by_role = ledger.per_role(now);
    let total: Decimal = by_role.values().map(|f| f.known_sum).sum();
    assert_eq!(total, since.known_sum);
    assert_eq!(by_role[&AgentRole::MarketAnalyst].known_sum, dec("0.16"));

    // The day before is its own day.
    assert_eq!(
        ledger.day(datetime!(2026-12-20 23:00:00 UTC)).known_sum,
        dec("0.06")
    );
}

#[test]
fn cycles_with_no_position_are_not_attributed_to_a_trade() {
    let dir = tempfile::tempdir().unwrap();
    let mut trail = SpendTrail::new(dir.path());
    trail.append_cycle(datetime!(2026-12-20 09:00:00 UTC), ["0.01", "0.02", "0.03"]);
    let attribution = actrader::audit::trades::attribute_cycles(&trail.trail).unwrap();
    assert!(
        attribution.is_empty(),
        "no position, no trade: {attribution:?}"
    );
    let ledger = SpendLedger::from_trail(&trail.trail).unwrap();
    assert!(ledger.entries().iter().all(|e| e.trade_id.is_none()));
}

#[test]
fn a_missing_trail_is_an_empty_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = SpendLedger::from_trail(&dir.path().join("trail.jsonl")).unwrap();
    assert!(ledger.is_empty());
}

#[test]
fn a_trade_sums_the_cycles_attributed_to_it() {
    // QS3: 0.10 + 0.04 + 0.05 = 0.19 for the trade; the cycle outside it is not counted.
    let trade = Uuid::from_u128(7);
    let at = datetime!(2026-12-21 09:00:00 UTC);
    let entry = |cost: &str, cycle: u128, trade: Option<Uuid>| {
        SpendEntry::from_usage(
            &usage_entry(AgentRole::Strategist, cost, at),
            Uuid::from_u128(cycle),
            trade,
        )
    };
    let ledger = SpendLedger::replay([
        entry("0.10", 1, Some(trade)),
        entry("0.04", 2, Some(trade)),
        entry("0.05", 3, Some(trade)),
        entry("0.07", 4, None),
    ]);
    let now = datetime!(2026-12-21 12:00:00 UTC);
    assert_eq!(ledger.trade(trade, now).known_sum, dec("0.19"));
    assert_eq!(ledger.since_start(now).known_sum, dec("0.26"));
}

// ---- performance (012 NFR, T054) -------------------------------------------------------------

/// A 30-day trail at one cycle every 2.5 minutes: 17,280 cycles of three requests, 51,840 entries.
const CYCLES_IN_30_DAYS: i64 = 17_280;

/// A trail of `cycles` cycles, 150 s apart, written as one real cycle line repeated with each cycle's own time. Appending
/// 17,280 records through the writer would measure the disk, not the replay; the replay reads
/// the lines and never checks their hashes (`verify` does).
fn trail_of_cycles(dir: &std::path::Path, cycles: i64) -> std::path::PathBuf {
    use time::format_description::well_known::Rfc3339;

    let mut seed = SpendTrail::new(dir);
    let template_time = datetime!(2026-12-20 09:00:00 UTC);
    seed.append_cycle(template_time, ["0.0001", "0.0002", "0.0003"]);
    let template = std::fs::read_to_string(&seed.trail).unwrap();
    let marker = template_time.format(&Rfc3339).unwrap();
    assert_eq!(template.matches(&marker).count(), 3, "one stamp per usage");

    let path = dir.join("thirty-days.jsonl");
    let start = datetime!(2026-11-20 00:00:00 UTC);
    let mut text = String::with_capacity(template.len() * cycles as usize);
    for n in 0..cycles {
        let at = (start + time::Duration::seconds(n * 150))
            .format(&Rfc3339)
            .unwrap();
        text.push_str(&template.replace(&marker, &at));
    }
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn replaying_a_thirty_day_trail_takes_under_a_second() {
    let dir = tempfile::tempdir().unwrap();
    let trail = trail_of_cycles(dir.path(), CYCLES_IN_30_DAYS);

    let started = std::time::Instant::now();
    let ledger = SpendLedger::from_trail(&trail).unwrap();
    let took = started.elapsed();

    assert_eq!(ledger.len(), 3 * CYCLES_IN_30_DAYS as usize);
    // 17,280 × 0.0006, exact.
    let now = datetime!(2026-12-20 00:00:00 UTC);
    assert_eq!(ledger.since_start(now).known_sum, dec("10.368"));
    // The one-second budget is for the optimised binary the Operator runs. A debug build, which
    // `mise run test` uses, is an order of magnitude slower at decoding JSON, so it only has to
    // stay in the same league.
    let budget = if cfg!(debug_assertions) {
        std::time::Duration::from_secs(20)
    } else {
        std::time::Duration::from_secs(1)
    };
    assert!(took < budget, "the replay took {took:?}, budget {budget:?}");
}

#[test]
fn the_guard_check_does_not_slow_down_with_the_history_before_its_day() {
    use actrader::spend::guard::SpendGuard;
    use actrader::spend::{CapInForce, Enforcement};

    // One entry a minute. `long` holds ten times the history of `short` before the same final
    // 36 days, so a day lookup that read the whole ledger would take about ten times as long.
    let start = datetime!(2026-01-01 00:00:00 UTC);
    let entries = |from: i64, to: i64| {
        (from..to).map(move |minute| {
            SpendEntry::from_usage(
                &usage_entry(
                    AgentRole::Strategist,
                    "0.0001",
                    start + time::Duration::minutes(minute),
                ),
                Uuid::from_u128(minute as u128),
                None,
            )
        })
    };
    let recent = 36 * 24 * 60; // 51,840 entries
    let short = SpendLedger::replay(entries(10 * recent, 11 * recent));
    let long = SpendLedger::replay(entries(0, 11 * recent));
    assert_eq!(long.len(), 11 * recent as usize);
    let now = start + time::Duration::minutes(11 * recent - 1);
    let cap = CapInForce {
        value: dec("3.60"),
        source: "config file".to_owned(),
    };

    let check = |ledger: &SpendLedger| {
        let started = std::time::Instant::now();
        for _ in 0..2_000 {
            let guard = SpendGuard::new(Some(&cap), &Enforcement::Full, ledger, now);
            std::hint::black_box(guard.cap_reached(Decimal::ZERO));
        }
        started.elapsed()
    };
    let _warm = (check(&short), check(&long));
    let (short_time, long_time) = (check(&short), check(&long));

    // The day is the same in both, and so is the answer.
    assert_eq!(long.day(now), short.day(now));
    assert!(
        long_time < short_time * 4 + std::time::Duration::from_millis(20),
        "a guard check over ten times the history took {long_time:?} against {short_time:?}"
    );
}

#[test]
fn the_costs_page_renders_a_days_trail_in_under_two_hundred_milliseconds() {
    use actrader::dashboard::costs_page;
    use actrader::spend::report::{CostsReport, ReportInputs, SpendSettings};

    // A day at one cycle every 2.5 minutes: 576 cycles, 1,728 usage entries. The page is built
    // from the trail on each request, so this is the cost of one load and of one refresh.
    let dir = tempfile::tempdir().unwrap();
    let trail = trail_of_cycles(dir.path(), 576);
    let settings = SpendSettings {
        cap: Some((dec("3.60"), "config file".to_owned())),
        enforcement: "full",
        unpriced: Vec::new(),
        prices: common::spend::price_table(),
        tiers: Vec::new(),
    };

    let started = std::time::Instant::now();
    let report = CostsReport::build(&ReportInputs {
        trail: &trail,
        now: datetime!(2026-11-20 23:59:59 UTC),
        mode: "paper".to_owned(),
        quote: "USDT".to_owned(),
        allocation: dec("1000"),
        settings: &settings,
        halts: Vec::new(),
        warning: false,
    });
    let html = costs_page::render(&report, None, false);
    let took = started.elapsed();

    assert!(html.contains("USDT"));
    assert_eq!(report.today.requests, 1_728);
    let budget = if cfg!(debug_assertions) {
        std::time::Duration::from_secs(4)
    } else {
        std::time::Duration::from_millis(200)
    };
    assert!(took < budget, "the page took {took:?}, budget {budget:?}");
}
