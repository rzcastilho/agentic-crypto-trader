//! FR-024 (feature 014, quickstart): recovery is deterministic and model-free. With the model
//! provider and the news source unreachable, nothing about recovery is affected: no model call
//! and no news request is made before the Instance is Running, Halted or Killed, and the first
//! cycle after it follows the normal cycle rules (004, 012): one record for its close, not a
//! skipped one.
//!
//! Hermetic: paused tokio time, `ManualClock`, `FakeExchange`, the scripted provider.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use actrader::audit::cycle::AgentTeam;
use actrader::domain::state::InstanceState;
use actrader::exchange::MarketEvent;
use actrader::gateway::{Gateway, GatewayConfig};
use actrader::instance::{Deps, StopCause};
use actrader::news::{NewsError, NewsFuture, NewsSource};
use common::recovery::RecoveryHarness;
use serde_json::Value;
use time::OffsetDateTime;

/// A news source that is down and counts every request made to it.
#[derive(Default)]
struct DownNews {
    requests: AtomicUsize,
}

impl NewsSource for DownNews {
    fn recent(&self, _since: OffsetDateTime) -> NewsFuture<'_> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(NewsError("the announcements source is down".to_owned())) })
    }
}

fn deps(h: &RecoveryHarness, news: Arc<DownNews>) -> Deps {
    let gateway = Gateway::new(
        Arc::clone(&h.provider) as Arc<dyn actrader::gateway::provider::ModelProvider>,
        Arc::clone(&h.clock) as Arc<dyn actrader::clock::Clock>,
        GatewayConfig::default(),
    );
    Deps {
        agents: Some(AgentTeam {
            gateway: Arc::new(gateway),
            news,
        }),
        ..h.deps()
    }
}

#[tokio::test(start_paused = true)]
async fn recovery_makes_no_model_or_news_call_and_the_next_cycle_runs_normally() {
    let h = RecoveryHarness::new();
    let news = Arc::new(DownNews::default());
    let deps = deps(&h, Arc::clone(&news));
    h.serve_history(0);
    let first = actrader::instance::start(&deps, Arc::clone(&h.exchange), &h.config(), None)
        .await
        .expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;
    let calls_before = (
        h.provider.captured().len(),
        news.requests.load(Ordering::SeqCst),
    );

    h.serve_history(3);
    h.advance(Duration::from_secs(16 * 60));
    tokio::time::advance(Duration::from_secs(16 * 60)).await;
    let second = actrader::instance::start(&deps, Arc::clone(&h.exchange), &h.config(), None)
        .await
        .expect("recovery is unaffected by the provider and news being down");
    assert_eq!(second.snapshot().state, InstanceState::Running);
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.summary.skipped.total, 3);
    assert_eq!(
        (
            h.provider.captured().len(),
            news.requests.load(Ordering::SeqCst)
        ),
        calls_before,
        "no model call and no news request before Running"
    );

    // The next close is an ordinary cycle, and its record is that cycle's, not a skipped one.
    h.advance(Duration::from_secs(4 * 60) + Duration::from_millis(300));
    let candle = h.candles_after_start(4..=4).remove(0);
    assert!(h.exchange.inject_event(MarketEvent::Candle(candle)));
    let mut live: Option<Value> = None;
    for _ in 0..200 {
        live = h.read_trail(&id).into_iter().find(|e| {
            e["kind"] == "decision" && e["entry"]["candle_close_time"] == "2026-12-30T08:20:00Z"
        });
        if live.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let live = live.expect("the close after recovery ran a cycle");
    assert_ne!(live["entry"]["outcome"], "skipped", "{live}");
    // The cycle follows the normal gates (004): the harness serves no second timeframe, so its
    // warm-up never completes and the cycle records that, without asking the model.
    assert!(live["entry"]["skip_reason"].is_null(), "{live}");
    let closes_recorded = h
        .read_trail(&id)
        .iter()
        .filter(|e| {
            e["kind"] == "decision" && e["entry"]["candle_close_time"] == "2026-12-30T08:20:00Z"
        })
        .count();
    assert_eq!(
        closes_recorded, 1,
        "one record for the close, nothing replayed"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}
