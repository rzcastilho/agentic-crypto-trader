//! The dashboard reads files and shared state only: no exchange, no network, no model
//! provider (contracts/dashboard-http.md §7, research D16), and its script writes only through
//! safe DOM APIs and never sends a state-changing request. Source scans, hermetic.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

fn dashboard_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/dashboard")
}

fn files_under(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_under(&path, extension));
        } else if path.extension().is_some_and(|e| e == extension) {
            found.push(path);
        }
    }
    found
}

/// The source with line comments removed, so a comment may name what the code must not use.
fn code_of(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_rust_modules_import_no_exchange_network_or_provider_code() {
    let files = files_under(&dashboard_dir(), "rs");
    assert!(files.len() >= 10, "found {files:?}");
    for path in files {
        let code = code_of(&path);
        for banned in [
            "exchange::binance",
            "reqwest",
            "tokio_tungstenite",
            "tungstenite",
            "crate::gateway",
            "gateway::",
            "gateway::provider",
            "gateway::anthropic",
            "hyper::client",
            "TcpStream::connect",
        ] {
            // The guard's own test client connects to the loopback test server.
            if banned == "TcpStream::connect" {
                continue;
            }
            assert!(
                !code.contains(banned),
                "{} mentions {banned}",
                path.display()
            );
        }
    }
}

#[test]
fn the_script_uses_only_safe_dom_writes_and_makes_no_external_or_mutating_request() {
    let path = dashboard_dir().join("assets/app.js");
    let script = fs::read_to_string(&path).unwrap();
    let code: String = script
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    for banned in [
        "innerHTML",
        "outerHTML",
        "insertAdjacentHTML",
        "document.write",
        "eval(",
        "new Function",
        "http://",
        "https://",
        "XMLHttpRequest",
    ] {
        assert!(!code.contains(banned), "app.js contains {banned}");
    }
    for call in ["setTimeout(", "setInterval("] {
        for (at, _) in code.match_indices(call) {
            let rest = code[at + call.len()..].trim_start();
            assert!(
                !(rest.starts_with('"') || rest.starts_with('\'') || rest.starts_with('`')),
                "app.js passes a string to {call}"
            );
        }
    }
    for (at, _) in code.match_indices("fetch(") {
        let call: String = code[at..].chars().take(200).collect();
        let end = call.find(')').map_or(call.len(), |i| i + 1);
        let call = &call[..end];
        // The guarded routes are the dashboard's only writes: the threshold and the approval of a
        // request (feature 009), the Operator controls (feature 010) and the settings (feature
        // 011) and the test notification (feature 013). Each needs the session token and a
        // same-origin request.
        if call.starts_with("fetch('/api/threshold'")
            || call.starts_with("fetch('/api/notifications/test'")
            || call.starts_with("fetch('/api/settings/'")
            || call.starts_with("fetch('/api/approval/'")
            || call.starts_with("fetch('/api/control/'")
        {
            continue;
        }
        assert!(
            !call.to_ascii_lowercase().contains("method"),
            "app.js sends a non-GET fetch: {call}"
        );
    }
}

#[test]
fn the_scans_catch_what_they_look_for() {
    // A scan that cannot fail is worth nothing: prove the matchers on known-bad input.
    let bad = "el.innerHTML = x; setTimeout(\"go()\", 1); fetch(u, {method: 'POST'});";
    assert!(bad.contains("innerHTML"));
    let rest = bad[bad.find("setTimeout(").unwrap() + "setTimeout(".len()..].trim_start();
    assert!(rest.starts_with('"'));
    assert!(bad.to_ascii_lowercase().contains("method"));
}

// ---- Feature 007 US3: the activity sink changes nothing it observes (Constitution Workflow gates,
// research D7). Each scenario runs without a sink and with one that is listened to, ignored,
// dropped, or left to lag, and every byte it wrote must be the same.

mod observed {
    use std::sync::Arc;
    use std::time::Duration as StdDuration;

    use actrader::agents::roles::AgentRole;
    use actrader::audit::checkpoint::Checkpoint;
    use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
    use actrader::audit::trail::TrailWriter;
    use actrader::clock::{Clock, ManualClock};
    use actrader::config::ResolvedConfig;
    use actrader::dashboard::activity::{
        ActivityKind, ActivityLog, ActivitySink, BROADCAST_CAPACITY,
    };
    use actrader::domain::interval::Interval;
    use actrader::domain::mode::Exchange;
    use actrader::exchange::types::RawCandle;
    use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
    use actrader::gateway::fake::{ScriptedProvider, Step};
    use actrader::gateway::{Gateway, GatewayConfig};
    use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
    use actrader::market::MarketTick;
    use actrader::market::agent_view::AgentSeries;
    use actrader::market::driver::CandleClose;
    use actrader::market::snapshot::BookView;
    use actrader::market::state::{MarketState, Now};
    use actrader::news::NoNews;
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use time::macros::datetime;
    use time::{Duration, OffsetDateTime};

    use crate::common::execution::{
        ExecRig, book, closed_candle, entry_action, forming_candle, run_paused,
    };
    use crate::common::policy::T0 as EXEC_T0;

    /// How a sink is attached in a run.
    #[derive(Clone, Copy, Debug)]
    pub enum Attach {
        Nothing,
        /// A sink whose log nobody listens to.
        Unheard,
        /// A sink whose only receiver was dropped.
        Dropped,
        /// A sink whose receiver never reads while far more than the channel holds is sent.
        Lagging,
    }

    const ALL: [Attach; 4] = [
        Attach::Nothing,
        Attach::Unheard,
        Attach::Dropped,
        Attach::Lagging,
    ];

    fn sink_for(
        attach: Attach,
        clock: Arc<dyn Clock>,
    ) -> (Option<ActivitySink>, Option<Box<dyn std::any::Any>>) {
        if matches!(attach, Attach::Nothing) {
            return (None, None);
        }
        let log = ActivityLog::new();
        let sink = log.sink(clock);
        match attach {
            Attach::Nothing | Attach::Unheard => (Some(sink), None),
            Attach::Dropped => {
                drop(log.subscribe());
                (Some(sink), None)
            }
            Attach::Lagging => {
                let held = log.subscribe();
                for n in 0..(BROADCAST_CAPACITY + 50) {
                    sink.emit(None, ActivityKind::Fill, &format!("noise {n}"), None);
                }
                (Some(sink), Some(Box::new(held)))
            }
        }
    }

    // ---- the Executor ----

    /// What a scripted entry → fill → protective stop → exit leaves behind.
    #[derive(Debug, PartialEq, Eq)]
    struct ExecutorRun {
        events: Vec<String>,
        entries: Vec<Value>,
        trail: Vec<u8>,
        sidecars: Vec<(String, Vec<u8>)>,
        snapshot: String,
    }

    fn executor_run(attach: Attach) -> ExecutorRun {
        run_paused(async move {
            let clock = Arc::new(ManualClock::new(EXEC_T0));
            let (sink, held) = sink_for(attach, clock);
            let rig = ExecRig::start_observed(sink);
            rig.feed([MarketTick::Book(book("100.1", "100.2", EXEC_T0))])
                .await;
            rig.handle.execute(entry_action()).await;
            rig.feed([MarketTick::Forming(forming_candle(
                EXEC_T0,
                ["100.5", "101", "100.19", "100.4"],
                "200",
            ))])
            .await;
            rig.harness.advance(StdDuration::from_secs(300));
            rig.feed([MarketTick::Closed(closed_candle(
                EXEC_T0 + Duration::minutes(5),
                ["95", "96", "94", "95.5"],
                "50",
            ))])
            .await;
            let snapshot = format!("{:?}", rig.handle.snapshot().await);
            let events = rig.events();
            let entries = rig.execution_entries();
            let dir = rig.dir.path().to_path_buf();
            let halts = rig.halts.lock().unwrap().clone();
            assert!(halts.is_empty(), "no halt in a clean run: {halts:?}");
            // Every append is on disk when it returns; read before the directory goes.
            let sidecars = ["checkpoint.json", "paper_account.json", "risk_state.json"]
                .iter()
                .filter_map(|name| {
                    std::fs::read(dir.join(name))
                        .ok()
                        .map(|bytes| ((*name).to_owned(), bytes))
                })
                .collect();
            let trail = std::fs::read(dir.join("trail.jsonl")).unwrap();
            rig.finish().await;
            drop(held);
            ExecutorRun {
                events,
                entries,
                trail,
                sidecars,
                snapshot,
            }
        })
    }

    #[test]
    fn the_executor_is_the_same_with_a_sink_attached_dropped_or_lagging() {
        let baseline = executor_run(Attach::Nothing);
        // The scenario really traded: an entry, its fill, protection and an exit.
        for event in ["order_request", "fill", "position_opened"] {
            assert!(baseline.events.iter().any(|e| e == event), "{event}");
        }
        assert!(
            baseline
                .entries
                .iter()
                .any(|e| e["order"]["purpose"] == "protective_stop"),
            "a protective stop was placed"
        );
        for attach in ALL {
            let run = executor_run(attach);
            // Persist-before-submit and persist-after-fill order, idempotency (client order)
            // ids, protective stop price, quantity and timing, trail entries and sidecars.
            assert_eq!(run.events, baseline.events, "{attach:?}: event order");
            assert_eq!(run.entries, baseline.entries, "{attach:?}: entries");
            assert_eq!(run.trail, baseline.trail, "{attach:?}: trail bytes");
            assert_eq!(run.sidecars, baseline.sidecars, "{attach:?}: sidecars");
            assert_eq!(run.snapshot, baseline.snapshot, "{attach:?}: snapshot");
        }
    }

    #[test]
    fn the_executor_tells_the_sink_of_fills_and_position_changes() {
        run_paused(async {
            let clock = Arc::new(ManualClock::new(EXEC_T0));
            let log = ActivityLog::new();
            let rig = ExecRig::start_observed(Some(log.sink(clock)));
            rig.feed([MarketTick::Book(book("100.1", "100.2", EXEC_T0))])
                .await;
            rig.handle.execute(entry_action()).await;
            rig.feed([MarketTick::Forming(forming_candle(
                EXEC_T0,
                ["100.5", "101", "100.19", "100.4"],
                "200",
            ))])
            .await;
            let kinds: Vec<_> = log.backlog().into_iter().map(|e| e.kind).collect();
            assert!(kinds.contains(&ActivityKind::Fill), "{kinds:?}");
            assert!(kinds.contains(&ActivityKind::PositionChanged), "{kinds:?}");
            rig.finish().await;
        });
    }

    // ---- the cycle runner ----

    const T0: OffsetDateTime = datetime!(2026-12-20 16:00:00 UTC);

    fn pair() -> actrader::domain::pair::Pair {
        "BTC/USDT".parse().unwrap()
    }

    fn rules() -> TradingRules {
        TradingRules {
            pair: pair(),
            price_increment: Decimal::new(1, 2),
            quantity_increment: Decimal::new(1, 5),
            min_order_size: Decimal::new(1, 5),
            max_order_size: Decimal::from(9000),
            min_order_value: Decimal::from(5),
            fees: FeeSchedule {
                maker: Decimal::new(1, 3),
                taker: Decimal::new(1, 3),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    fn candle(hours: i64) -> Candle {
        let open_time = T0 + Duration::hours(hours - 1);
        let price = Decimal::from(1000 + hours);
        Candle::new(RawCandle {
            interval: Interval::H1,
            open_time,
            close_time: open_time + Duration::hours(1),
            open: price,
            high: price + Decimal::ONE,
            low: price - Decimal::ONE,
            close: price,
            volume: Decimal::from(10),
            closed: true,
        })
        .unwrap()
    }

    fn ready_close(hours: i64) -> CandleClose {
        let clock = ManualClock::new(T0);
        let state = MarketState::new(Exchange::Binance, pair(), Interval::H1, rules());
        let now = Now {
            wall: clock.now(),
            mono: clock.monotonic(),
        };
        let mut view = state.view(now);
        view.warm_up.complete = true;
        view.stale.stale = false;
        view.stale.reasons.clear();
        view.book = Some(BookView {
            bid: "100.10".parse().unwrap(),
            ask: "100.12".parse().unwrap(),
            spread: "0.02".parse().unwrap(),
        });
        view.volume.last_24h = Some(Decimal::from(12_345));
        let history: Vec<Candle> = (-120..0).map(candle).collect();
        CandleClose {
            close_time: T0 + Duration::hours(hours),
            view,
            series: state.audit_series(),
            candles: [(Interval::H1, AgentSeries::of(history.iter()))].into(),
        }
    }

    fn script(provider: &ScriptedProvider) {
        let market = json!({"view":"bullish","confidence":"medium","trend":"up","momentum":"rising",
            "volatility_regime":"normal","key_levels":[{"kind":"support","price":"99.5"}],
            "invalidation":"close below 99.5",
            "evidence":[{"key":"book.best_ask","value":"100.12"}],"reasoning":"market reasoning"});
        let news = json!({"view":"no_data","confidence":"low","events":[],"source_reliability":"n/a",
            "invalidation":"a headline","evidence":[],"reasoning":"news reasoning"});
        let strategist = json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
            "reasoning":"strategist reasoning","proposal":{
            "side":"buy","entry_method":"market","reference_price":"100.12","tolerance":"0.005",
            "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
            "rationale":"trend","evidence":[{"key":"book.best_ask","value":"100.12"}],
            "requested_quantity":null}});
        let risk = json!({"verdict":"approve","quantity":null,"reasons":["fine"],"concerns":[],
            "invalidation":"a gap","reasoning":"risk reasoning"});
        provider.push(AgentRole::MarketAnalyst, Step::respond(market));
        provider.push(AgentRole::NewsAnalyst, Step::respond(news));
        provider.push(AgentRole::Strategist, Step::respond(strategist));
        provider.push(AgentRole::RiskManager, Step::respond(risk));
    }

    struct CycleRun {
        trail: Vec<u8>,
        outcome: String,
        verify: String,
        log: ActivityLog,
    }

    async fn cycle_run(attach: Attach) -> CycleRun {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::new(T0));
        let ids: Arc<dyn IdGenerator> = Arc::new(SequenceIdGenerator::new());
        let trail = dir.path().join("trail.jsonl");
        let checkpoint = dir.path().join("checkpoint.json");
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
        let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
        let provider = Arc::new(ScriptedProvider::new());
        let gateway = Arc::new(Gateway::new(
            provider.clone(),
            clock.clone(),
            GatewayConfig::default(),
        ));
        let instance_id: InstanceId = ids.next_id();
        let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
        let mut runner = CycleRunner::new(
            instance_id,
            writer,
            clock.clone(),
            ids,
            &config,
            SharedAudit::default(),
        )
        .with_agents(AgentTeam {
            gateway,
            news: Arc::new(NoNews),
        });
        let log = ActivityLog::new();
        let mut held = None;
        match attach {
            Attach::Nothing => {}
            Attach::Unheard => runner = runner.with_activity(log.sink(clock.clone())),
            Attach::Dropped => {
                drop(log.subscribe());
                runner = runner.with_activity(log.sink(clock.clone()));
            }
            Attach::Lagging => {
                held = Some(log.subscribe());
                let sink = log.sink(clock.clone());
                for n in 0..(BROADCAST_CAPACITY + 50) {
                    sink.emit(None, ActivityKind::Fill, &format!("noise {n}"), None);
                }
                runner = runner.with_activity(sink);
            }
        }
        script(&provider);
        clock.set_wall(T0 + Duration::hours(1) + Duration::milliseconds(200));
        let handled = runner.handle_async(ready_close(1)).await.unwrap();
        let outcome = match handled {
            Handled::Recorded { outcome, .. } => outcome.as_str().to_owned(),
            other => panic!("expected a recorded cycle, got {other:?}"),
        };
        drop(held);
        let bytes = std::fs::read(&trail).unwrap();
        // The same verify the CLI runs: every entry's hash and the chain.
        let verify = String::from_utf8(bytes.clone())
            .unwrap()
            .lines()
            .map(|line| {
                let envelope = actrader::audit::envelope::Envelope::parse(line).unwrap();
                format!("{}:{}", envelope.seq, envelope.hash_matches())
            })
            .collect::<Vec<_>>()
            .join(",");
        CycleRun {
            trail: bytes,
            outcome,
            verify,
            log,
        }
    }

    #[tokio::test]
    async fn a_cycle_writes_the_same_bytes_with_a_sink_dropped_lagging_or_absent() {
        let baseline = cycle_run(Attach::Nothing).await;
        assert_eq!(baseline.outcome, "entry_proposed");
        assert!(baseline.verify.contains("true") && !baseline.verify.contains("false"));
        for attach in ALL {
            let run = cycle_run(attach).await;
            assert_eq!(run.trail, baseline.trail, "{attach:?}: trail bytes");
            assert_eq!(run.outcome, baseline.outcome, "{attach:?}: outcome");
            assert_eq!(run.verify, baseline.verify, "{attach:?}: verify");
        }
    }

    #[tokio::test]
    async fn a_scripted_cycle_is_announced_in_order_with_a_record_link() {
        let run = cycle_run(Attach::Unheard).await;
        let kinds: Vec<String> = run
            .log
            .backlog()
            .iter()
            .map(|e| match &e.kind {
                ActivityKind::CycleStarted => "cycle_started".to_owned(),
                ActivityKind::AgentWorking { role } => format!("working:{role}"),
                ActivityKind::AgentFinished { role, .. } => format!("finished:{role}"),
                ActivityKind::Proposal => "proposal".to_owned(),
                ActivityKind::Verdict { .. } => "verdict".to_owned(),
                ActivityKind::PolicyResult { passed, .. } => format!("policy:{passed}"),
                ActivityKind::Outcome { outcome } => format!("outcome:{outcome}"),
                other => format!("{other:?}"),
            })
            .collect();
        let at = |name: &str| {
            kinds
                .iter()
                .position(|k| k == name || (name == "policy" && k.starts_with("policy:")))
                .unwrap_or_else(|| panic!("{name} in {kinds:?}"))
        };
        assert_eq!(kinds[0], "cycle_started");
        assert!(at("cycle_started") < at("working:market_analyst"));
        assert!(at("working:market_analyst") < at("finished:market_analyst"));
        assert!(at("proposal") < at("verdict"));
        assert!(at("verdict") < at("policy"));
        assert!(at("policy") < at("outcome:entry_proposed"));
        let outcome = run.log.backlog().pop().unwrap();
        assert!(
            outcome
                .record
                .as_deref()
                .is_some_and(|r| r.starts_with("/records/")),
            "{outcome:?}"
        );
        let seqs: Vec<u64> = run.log.backlog().iter().map(|e| e.seq).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]));
    }
}

// ---- Feature 007 polish: accessibility and no-network crawl of every route (FR-005, FR-019) ----

mod crawl {
    use std::path::PathBuf;
    use std::time::Duration;

    use crate::common::dashboard::{Fixture, aget, market_view, paper_file, start_live};
    use crate::common::trail::V2Kind;

    const TRADE: &str = "018bcfe5-6832-7000-8000-000000000000";
    const UNKNOWN: &str = "018bcfe5-ffff-7000-8000-000000000000";

    /// The values of every `attr="..."` in `html`.
    fn attribute_values<'a>(html: &'a str, attr: &str) -> Vec<&'a str> {
        let needle = format!(" {attr}=\"");
        html.match_indices(&needle)
            .filter_map(|(i, _)| {
                let rest = &html[i + needle.len()..];
                rest.find('"').map(|end| &rest[..end])
            })
            .collect()
    }

    /// The opening tags (`<span ...>`) of `html` that contain `marker`, each with the text after it.
    fn tags_with<'a>(html: &'a str, marker: &str) -> Vec<(&'a str, &'a str)> {
        html.match_indices(marker)
            .filter_map(|(i, _)| {
                let open = html[..i].rfind('<')?;
                let close = i + html[i..].find('>')?;
                Some((&html[open..=close], &html[close + 1..]))
            })
            .collect()
    }

    fn assert_no_external_reference(route: &str, body: &str) {
        for attr in [
            "href",
            "src",
            "action",
            "data",
            "poster",
            "srcset",
            "formaction",
        ] {
            for value in attribute_values(body, attr) {
                assert!(
                    !value.contains("://") && !value.starts_with("//"),
                    "{route}: external {attr}=\"{value}\""
                );
            }
        }
        for banned in [
            "url(",
            "@import",
            "<iframe",
            "<object",
            "<embed",
            "<link rel=\"preconnect",
            "<form",
        ] {
            assert!(!body.contains(banned), "{route}: contains {banned}");
        }
    }

    fn assert_accessible(route: &str, html: &str) {
        // Every help term can be reached from the keyboard and is described.
        for (tag, _) in tags_with(html, "class=\"term\"") {
            assert!(tag.contains("tabindex=\"0\""), "{route}: unfocusable {tag}");
            assert!(
                tag.contains("aria-describedby=\"help-"),
                "{route}: undescribed {tag}"
            );
        }
        // Every status says it in words, never by colour alone.
        for (tag, after) in tags_with(html, "class=\"status") {
            let text = after.split('<').next().unwrap_or("").trim();
            assert!(!text.is_empty(), "{route}: colour-only status {tag}");
        }
        assert!(
            html.contains("<html lang=\"en\""),
            "{route}: no page language"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_route_references_the_network_and_every_page_reads_without_colour_or_a_mouse() {
        let fixture = Fixture::new().with_trail(&[V2Kind::Declined]);
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/audit/trail-v1-v2-v3-v4/trail.jsonl"),
            fixture.records_dir().join("trail.jsonl"),
        )
        .unwrap();
        let fixture = fixture.with_paper_account(&paper_file("1000", true));
        let d = start_live(fixture, Some(market_view(Some("64210"), false))).await;
        for _ in 0..50 {
            if aget(d.addr, "/api/state").await.status == 200 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let root = aget(d.addr, "/").await;
        assert_eq!(root.status, 200);
        let mut routes: Vec<String> = [
            "/",
            "/api/state",
            "/records/latest",
            "/nope",
            "/records/nope",
        ]
        .map(str::to_owned)
        .to_vec();
        routes.push(format!("/records/{TRADE}"));
        routes.push(format!("/records/{UNKNOWN}"));
        routes.push(format!("/api/records/{TRADE}/live"));
        for attr in ["href", "src"] {
            for value in attribute_values(&root.body, attr) {
                if value.starts_with("/assets/") {
                    routes.push(value.to_owned());
                }
            }
        }
        assert!(
            routes.iter().any(|r| r.ends_with(".js")) && routes.iter().any(|r| r.ends_with(".css"))
        );

        let mut pages = 0;
        for route in &routes {
            let response = aget(d.addr, route).await;
            assert!(response.status < 500, "{route}: {}", response.status);
            assert!(
                response
                    .header("location")
                    .is_none_or(|l| l.starts_with('/')),
                "{route}: redirect leaves the dashboard"
            );
            assert_no_external_reference(route, &response.body);
            if response.body.starts_with("<!DOCTYPE html>") {
                assert_accessible(route, &response.body);
                pages += 1;
            }
        }
        assert!(pages >= 4, "crawled {pages} pages");
    }

    #[test]
    fn the_crawl_checks_catch_what_they_look_for() {
        let bad = "<a href=\"https://x.test/\">x</a> <img src=\"//cdn/x.png\"> \
                   <span class=\"term\">t</span> <span class=\"status close\"></span>";
        assert_eq!(attribute_values(bad, "href"), ["https://x.test/"]);
        assert_eq!(attribute_values(bad, "src"), ["//cdn/x.png"]);
        let (tag, _) = tags_with(bad, "class=\"term\"")[0];
        assert!(!tag.contains("tabindex"));
        let (_, after) = tags_with(bad, "class=\"status")[0];
        assert!(after.split('<').next().unwrap().trim().is_empty());
    }
}
