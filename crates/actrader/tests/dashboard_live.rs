//! `GET /events` (feature 007 US1, contracts/dashboard-http.md §6, research D3/D4): the first
//! `state`, the heartbeat, coalescing, `stopped`. Real time with generous margins instead of
//! paused time: the reader is a blocking socket on a worker thread. Hermetic: loopback only.

mod common;

use std::time::{Duration, Instant};

use actrader::audit::paper_account_file;
use actrader::clock::FixedClock;
use actrader::dashboard::activity::ActivityKind;
use actrader::domain::state::InstanceState;
use actrader::policy::risk_state::{Halt, HaltRule, InstanceRiskState, ResumeCondition};
use common::dashboard::{Fixture, SseEvent, SseReader, aget, market_view, paper_file, start_live};
use common::trail::V2Kind;
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;
use time::macros::datetime;

async fn dashboard() -> common::dashboard::LiveDashboard {
    dashboard_with(false).await
}

async fn dashboard_with(position: bool) -> common::dashboard::LiveDashboard {
    let fixture = Fixture::new().with_paper_account(&paper_file("1000", position));
    let d = start_live(fixture, Some(market_view(Some("64210"), false))).await;
    for _ in 0..50 {
        if aget(d.addr, "/api/state").await.status == 200 {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no state published");
}

async fn connect(d: &common::dashboard::LiveDashboard) -> SseReader {
    let addr = d.addr;
    tokio::task::spawn_blocking(move || SseReader::connect(addr, "/events", &[]))
        .await
        .unwrap()
}

/// The next event on a worker thread, with the reader handed back.
async fn next(mut reader: SseReader, within: Duration) -> (SseReader, Option<SseEvent>) {
    tokio::task::spawn_blocking(move || {
        let event = reader.next_event(within);
        (reader, event)
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_sends_state_first_then_heartbeats() {
    let d = dashboard().await;
    let reader = connect(&d).await;
    assert!(
        reader
            .head
            .to_ascii_lowercase()
            .contains("text/event-stream"),
        "{}",
        reader.head
    );
    let (reader, first) = next(reader, Duration::from_secs(3)).await;
    let first = first.expect("a first event");
    assert_eq!(first.event, "state");
    let state: Value = serde_json::from_str(&first.data).unwrap();
    assert_eq!(
        state["header"]["simulated_label"],
        "SIMULATED — paper trading"
    );
    assert_eq!(
        first.id.as_deref(),
        Some(state["version"].to_string().as_str())
    );
    let started = Instant::now();
    let (reader, beat) = next(reader, Duration::from_millis(2500)).await;
    let beat = beat.expect("a heartbeat");
    assert_eq!(beat.event, "heartbeat");
    assert!(
        started.elapsed() < Duration::from_millis(2000),
        "heartbeat is about 1 s"
    );
    let data: Value = serde_json::from_str(&beat.data).unwrap();
    assert!(data["now"].is_string() && data["version"].is_number());
    drop(reader);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fill_arrives_as_a_state_within_the_refresh_and_coalescing_bound() {
    let d = dashboard().await;
    let reader = connect(&d).await;
    let (mut reader, first) = next(reader, Duration::from_secs(3)).await;
    assert_eq!(first.unwrap().event, "state");
    paper_account_file::write(&d.fixture.records_dir(), &paper_file("357.90", true)).unwrap();
    let wrote = Instant::now();
    let state = loop {
        let (r, event) = next(reader, Duration::from_secs(2)).await;
        reader = r;
        let event = event.expect("a state after the fill");
        if event.event == "state" {
            break serde_json::from_str::<Value>(&event.data).unwrap();
        }
    };
    assert!(
        wrote.elapsed() < Duration::from_millis(1200),
        "within 2 s, here {:?}",
        wrote.elapsed()
    );
    assert_eq!(state["position"]["status"], "open");
    assert_eq!(state["capital"]["free_cash"], "357.90");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_changes_yields_at_most_one_state_per_250_ms() {
    // With a position open, every new best bid changes the valuation figures.
    let d = dashboard_with(true).await;
    let reader = connect(&d).await;
    let (reader, _) = next(reader, Duration::from_secs(3)).await;
    let market = std::sync::Arc::clone(&d.market);
    let writer = tokio::spawn(async move {
        for i in 0..20_u32 {
            *market.write().unwrap() = Some(market_view(Some(&format!("{}", 64000 + i)), false));
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });
    let started = Instant::now();
    let mut reader = reader;
    let mut states = 0;
    while started.elapsed() < Duration::from_millis(1500) {
        let (r, event) = next(reader, Duration::from_millis(300)).await;
        reader = r;
        if event.is_some_and(|e| e.event == "state") {
            states += 1;
        }
    }
    writer.await.unwrap();
    assert!((1..=7).contains(&states), "{states} state events in 1.5 s");
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_instance_sends_stopped_and_closes() {
    let d = dashboard().await;
    let reader = connect(&d).await;
    let (mut reader, _) = next(reader, Duration::from_secs(3)).await;
    d.record.write().unwrap().state = InstanceState::Stopped;
    let mut saw_stopped = false;
    for _ in 0..6 {
        let (r, event) = next(reader, Duration::from_secs(2)).await;
        reader = r;
        match event {
            Some(e) if e.event == "stopped" => {
                saw_stopped = true;
                break;
            }
            Some(_) => {}
            None => break,
        }
    }
    assert!(saw_stopped, "a stopped event");
    let (_, after) = next(reader, Duration::from_secs(2)).await;
    assert!(after.is_none(), "the stream ends after stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn viewing_reads_only_and_writes_nothing() {
    let d = dashboard().await;
    let before = d.fixture.hash();
    let reader = connect(&d).await;
    let (_reader, _) = next(reader, Duration::from_secs(2)).await;
    let _ = aget(d.addr, "/").await;
    assert_eq!(
        d.fixture.hash(),
        before,
        "the data directory is untouched while viewing"
    );
}

// ---- Feature 007 US3: the activity feed, the risk panel and the halt banners ----

const NOW: time::OffsetDateTime = datetime!(2026-12-21 10:00:00 UTC);

fn sink(d: &common::dashboard::LiveDashboard) -> actrader::dashboard::activity::ActivitySink {
    d.activity.sink(Arc::new(FixedClock::new(NOW)))
}

async fn live_with(fixture: Fixture) -> common::dashboard::LiveDashboard {
    let d = start_live(fixture, Some(market_view(Some("64210"), false))).await;
    for _ in 0..50 {
        if aget(d.addr, "/api/state").await.status == 200 {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no state published");
}

fn risk_state(realized_today: &str) -> InstanceRiskState {
    let mut state = InstanceRiskState::fresh(Some(Decimal::from(1000)), NOW);
    state.realized_today = realized_today.parse().unwrap();
    state
}

fn halted(mut state: InstanceRiskState) -> InstanceRiskState {
    state.active_halts.push(Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "3.12".to_owned(),
        limit: "3".to_owned(),
        since: datetime!(2026-12-21 09:45:00 UTC),
        resume: ResumeCondition::DailyReset,
    });
    state
}

fn row<'a>(state: &'a Value, key: &str) -> &'a Value {
    state["risk"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == key)
        .unwrap_or_else(|| panic!("no risk row {key}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_activity_backlog_follows_the_first_state_oldest_first_then_live_events() {
    let d = dashboard().await;
    let sink = sink(&d);
    for n in 0..3 {
        sink.emit(
            None,
            ActivityKind::CycleStarted,
            &format!("cycle {n}"),
            None,
        );
    }
    let reader = connect(&d).await;
    let (reader, first) = next(reader, Duration::from_secs(3)).await;
    assert_eq!(first.unwrap().event, "state");
    let mut reader = reader;
    let mut seen = Vec::new();
    while seen.len() < 3 {
        let (r, event) = next(reader, Duration::from_secs(2)).await;
        reader = r;
        let event = event.expect("a backlog event");
        if event.event == "activity" {
            let data: Value = serde_json::from_str(&event.data).unwrap();
            seen.push((
                data["seq"].as_u64().unwrap(),
                data["summary"].as_str().unwrap().to_owned(),
            ));
        }
    }
    assert_eq!(
        seen.iter().map(|s| s.1.as_str()).collect::<Vec<_>>(),
        ["cycle 0", "cycle 1", "cycle 2"]
    );
    assert!(seen.windows(2).all(|w| w[0].0 < w[1].0));
    // A new event arrives live, with its record link.
    sink.emit(
        None,
        ActivityKind::Outcome {
            outcome: "no_action".into(),
        },
        "cycle outcome: no_action",
        Some(uuid::Uuid::nil()),
    );
    let live = loop {
        let (r, event) = next(reader, Duration::from_secs(2)).await;
        reader = r;
        let event = event.expect("the live event");
        if event.event == "activity" {
            break serde_json::from_str::<Value>(&event.data).unwrap();
        }
    };
    assert_eq!(live["kind"], "outcome");
    assert_eq!(
        live["record"],
        "/records/00000000-0000-0000-0000-000000000000"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_page_gets_at_most_the_ring_capacity_of_backlog() {
    let d = dashboard().await;
    let sink = sink(&d);
    for n in 0..230 {
        sink.emit(None, ActivityKind::Fill, &format!("fill {n}"), None);
    }
    let reader = connect(&d).await;
    let (mut reader, _) = next(reader, Duration::from_secs(3)).await;
    let mut count = 0;
    loop {
        let (r, event) = next(reader, Duration::from_millis(400)).await;
        reader = r;
        match event {
            Some(e) if e.event == "activity" => count += 1,
            Some(_) => {}
            None => break,
        }
        if count > 200 {
            break;
        }
    }
    assert_eq!(count, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_risk_panel_lists_every_limit_with_closeness_in_words() {
    // 2.55 % lost today against the 3 % default: 85 % of the limit.
    let fixture = Fixture::new()
        .with_paper_account(&paper_file("1000", false))
        .with_risk_state(&risk_state("-25.5"));
    let d = live_with(fixture).await;
    let state: Value = serde_json::from_str(&aget(d.addr, "/api/state").await.body).unwrap();
    assert_eq!(
        state["risk"].as_array().unwrap().len(),
        14,
        "13 limits and the cooldown"
    );
    let loss = row(&state, "instance_daily_loss");
    assert_eq!(loss["status"], "close");
    assert_eq!(loss["status_text"], "close");
    assert_eq!(loss["fraction_pct"], 85);
    assert_eq!(loss["limit"], "≤ 3%");
    assert_eq!(loss["scope"], "instance_level");
    let unmeasured = row(&state, "risk_per_trade");
    assert_eq!(unmeasured["status"], "not_measured");
    assert!(
        unmeasured["status_text"]
            .as_str()
            .unwrap()
            .starts_with("not measured yet — measured when a trade is proposed")
    );
    let page = aget(d.addr, "/").await.body;
    assert!(page.contains("<section id=\"risk\">"));
    for key in [
        "risk_per_trade",
        "instance_daily_loss",
        "instance_drawdown",
        "entries_per_day",
    ] {
        assert!(page.contains(&format!("data-limit=\"{key}\"")), "{key}");
    }
    assert!(page.contains("class=\"bar\" data-pct=\"85\""));
    assert!(page.contains("<span class=\"status close\">close</span>"));
    assert!(page.contains("not measured yet — measured when a trade is proposed"));
    // Each limit name is a help term.
    assert!(page.contains("id=\"help-instance_daily_loss\""));
    assert!(
        !page.contains("id=\"halts\" role=\"alert\">"),
        "no halt, no banner shown"
    );
    assert!(page.contains("<section id=\"halts\" role=\"alert\" hidden>"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tripped_limit_says_tripped_and_a_halt_banner_shows_cause_and_resume() {
    let fixture = Fixture::new()
        .with_paper_account(&paper_file("1000", false))
        .with_risk_state(&halted(risk_state("-31.2")));
    let d = live_with(fixture).await;
    let state: Value = serde_json::from_str(&aget(d.addr, "/api/state").await.body).unwrap();
    assert_eq!(row(&state, "instance_daily_loss")["status"], "tripped");
    assert!(
        row(&state, "instance_daily_loss")["status_text"]
            .as_str()
            .unwrap()
            .contains("tripped")
    );
    let halt = &state["halts"][0];
    assert_eq!(halt["rule"], "instance_daily_loss");
    assert_eq!(halt["cause"], "daily loss limit reached");
    assert_eq!(halt["measured"], "3.12%");
    assert_eq!(halt["limit"], "≤ 3%");
    assert_eq!(halt["since"], "2026-12-21T09:45:00Z");
    assert_eq!(halt["exits_keep_working"], true);
    let page = aget(d.addr, "/").await.body;
    let banner = &page[page.find("<section id=\"halts\"").unwrap()..];
    let banner = &banner[..banner.find("</section>").unwrap()];
    assert!(!banner.contains(" hidden"), "{banner}");
    assert!(banner.contains("daily loss limit reached"));
    assert!(banner.contains("3.12%") && banner.contains("≤ 3%"));
    assert!(banner.contains("2026-12-21T09:45:00Z"));
    assert!(banner.contains("Resumes:"));
    assert!(banner.contains("Exits and protective stops keep working."));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_halt_banner_is_on_a_record_page_too() {
    const TRADE: &str = "018bcfe5-6832-7000-8000-000000000000";
    let fixture = Fixture::new().with_trail(&[V2Kind::Declined]);
    std::fs::copy(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audit/trail-v1-v2-v3-v4/trail.jsonl"),
        fixture.records_dir().join("trail.jsonl"),
    )
    .unwrap();
    let fixture = fixture
        .with_paper_account(&paper_file("1000", false))
        .with_risk_state(&halted(risk_state("-31.2")));
    let d = live_with(fixture).await;
    let page = aget(d.addr, &format!("/records/{TRADE}")).await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("data-rule=\"instance_daily_loss\""));
    assert!(
        page.body
            .contains("Exits and protective stops keep working.")
    );
    // The per-action limits now have a latest evaluation: its time and a link to its record.
    let state: Value = serde_json::from_str(&aget(d.addr, "/api/state").await.body).unwrap();
    let risk = row(&state, "risk_per_trade");
    assert_ne!(risk["status"], "not_measured", "{risk}");
    assert!(
        risk["scope"]["per_action"]["record"]
            .as_str()
            .unwrap()
            .starts_with("/records/")
    );
    assert!(risk["scope"]["per_action"]["at"].is_string());
}

// ---- Feature 007 polish: bounded memory (SC-010) ----

/// Eight hours of busy updates, one event every 100 ms: nothing a connection or the log holds
/// grows past its fixed capacity, whether or not anyone is reading.
#[tokio::test(start_paused = true)]
async fn eight_busy_hours_keep_every_buffer_at_its_fixed_capacity() {
    use actrader::dashboard::activity::{ActivityLog, BROADCAST_CAPACITY, RING_CAPACITY};

    let log = ActivityLog::new();
    let sink = log.sink(Arc::new(FixedClock::new(NOW)));
    let mut stalled = log.subscribe();
    let mut reading = log.subscribe();
    let mut read = 0_usize;
    let ticks = 8 * 60 * 60 * 10;
    for n in 0..ticks {
        sink.emit(None, ActivityKind::Fill, &format!("update {n}"), None);
        tokio::time::advance(Duration::from_millis(100)).await;
        if n % 50 == 49 {
            // A reader that keeps up sees every event; its buffer never holds more than a burst.
            for _ in 0..50 {
                let event = reading.next().await.expect("an event");
                assert!(!matches!(event.kind, ActivityKind::FeedSkipped { .. }));
                read += 1;
            }
        }
        if n % 10_000 == 0 {
            assert!(log.backlog().len() <= RING_CAPACITY);
        }
    }
    assert_eq!(read, ticks);
    assert_eq!(
        log.backlog().len(),
        RING_CAPACITY,
        "the ring stays full, not larger"
    );
    assert_eq!(
        log.backlog().last().unwrap().summary,
        format!("update {}", ticks - 1),
        "newest kept"
    );
    // A connection that never read holds at most one channel's worth, then one skip notice.
    let first = stalled.next().await.expect("a skip notice");
    let ActivityKind::FeedSkipped { n } = first.kind else {
        panic!("expected FeedSkipped, got {first:?}");
    };
    assert_eq!(n as usize, ticks - BROADCAST_CAPACITY);
    let mut held = 0;
    while tokio::time::timeout(Duration::from_millis(1), stalled.next())
        .await
        .is_ok()
    {
        held += 1;
    }
    assert_eq!(held, BROADCAST_CAPACITY);
    // A late page's backlog is capped the same way.
    let (backlog, _) = log.backlog_and_subscribe();
    assert_eq!(backlog.len(), RING_CAPACITY);
}

/// The page script trims its feed to the same capacity the server keeps.
#[test]
fn the_page_feed_is_trimmed_to_the_server_capacity() {
    use actrader::dashboard::activity::RING_CAPACITY;

    let js = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/dashboard/assets/app.js"),
    )
    .unwrap();
    assert!(
        js.contains(&format!("var FEED_MAX = {RING_CAPACITY};")),
        "FEED_MAX must equal RING_CAPACITY"
    );
    assert!(
        js.contains(
            "while (list.children.length > FEED_MAX) { list.removeChild(list.lastChild); }"
        ),
        "the DOM feed is trimmed"
    );
    assert!(
        js.contains("if (feedHeld.length > FEED_MAX) { feedHeld.shift(); }"),
        "the held feed is trimmed"
    );
}
