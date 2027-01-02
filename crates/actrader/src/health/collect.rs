//! Gathers the inputs of [`assess`] from what the running Instance already measures (feature 013,
//! research R16): the market snapshot file, the neutral request-outcome recorders of the exchange
//! and the model gateway, the adapter's request budget, and the account fold. Read-only: nothing
//! here can place an order, change a stop, halt, or decide an approval (FR-004, FR-005, FR-030).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::assess::{
    AiInput, ExchangeInput, FreshnessInput, HealthInputs, NotificationInput, ReconciliationInput,
    assess,
};
use super::window::OutcomeWindow;
use super::{AccountMeasure, HealthReport};
use crate::alerts::AlertType;
use crate::alerts::fold::{AccountState, NotificationState};
use crate::alerts::store::AccountStore;
use crate::clock::Clock;
use crate::exchange::AdapterHealth;
use crate::market::snapshot::{self, FeedStateView, MarketView};
use crate::notify::channel::ChannelSource;
use crate::outcomes::OutcomeRecorder;

/// How the adapter's request budget is read.
pub type AdapterHealthSource = Arc<dyn Fn() -> AdapterHealth + Send + Sync>;

pub struct HealthCollector {
    clock: Arc<dyn Clock>,
    paper: bool,
    market_file: PathBuf,
    exchange: Option<Arc<OutcomeRecorder>>,
    ai: Option<Arc<OutcomeRecorder>>,
    adapter: Option<AdapterHealthSource>,
    store: Option<Arc<AccountStore>>,
    channel: Option<Arc<dyn ChannelSource>>,
    /// The monotonic reading at which the data was first seen stale, while it stays stale.
    stale_since: Mutex<Option<Duration>>,
}

impl HealthCollector {
    pub fn new(clock: Arc<dyn Clock>, market_file: PathBuf, paper: bool) -> Self {
        Self {
            clock,
            paper,
            market_file,
            exchange: None,
            ai: None,
            adapter: None,
            store: None,
            channel: None,
            stale_since: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn with_exchange(
        mut self,
        outcomes: Option<Arc<OutcomeRecorder>>,
        adapter: AdapterHealthSource,
    ) -> Self {
        self.exchange = outcomes;
        self.adapter = Some(adapter);
        self
    }

    #[must_use]
    pub fn with_ai(mut self, outcomes: Arc<OutcomeRecorder>) -> Self {
        self.ai = Some(outcomes);
        self
    }

    #[must_use]
    pub fn with_account(
        mut self,
        store: Arc<AccountStore>,
        channel: Option<Arc<dyn ChannelSource>>,
    ) -> Self {
        self.store = Some(store);
        self.channel = channel;
        self
    }

    fn market(&self) -> Option<MarketView> {
        snapshot::read(&self.market_file).ok().flatten()
    }

    fn window(recorder: Option<&Arc<OutcomeRecorder>>) -> OutcomeWindow {
        recorder.map_or_else(OutcomeWindow::default, |r| {
            OutcomeWindow::from_samples(&r.samples(), r.now_mono())
        })
    }

    /// This process's own measurement of the account-wide items; the sender publishes it.
    pub fn measure(&self) -> AccountMeasure {
        let now = self.clock.now();
        let market = self.market();
        let budget = self.adapter.as_ref().map(|a| a());
        AccountMeasure {
            at: market
                .as_ref()
                .and_then(|m| m.clock.checked_at)
                .unwrap_or(now),
            clock_offset_ms: market.as_ref().and_then(|m| m.clock.offset_ms),
            // Paper mode places no exchange orders: there is no request-limit figure to show.
            request_used: budget.filter(|_| !self.paper).map(|b| b.weight_used),
            request_limit: budget
                .filter(|b| !self.paper && b.weight_limit > 0)
                .map(|b| b.weight_limit),
        }
    }

    fn published(state: &AccountState) -> Option<AccountMeasure> {
        let body = state.health.as_ref()?;
        let at = body.get("at")?.as_str()?;
        Some(AccountMeasure {
            at: OffsetDateTime::parse(at, &Rfc3339).ok()?,
            clock_offset_ms: body.get("clock_offset_ms").and_then(|v| v.as_i64()),
            request_used: body
                .get("request_used")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok()),
            request_limit: body
                .get("request_limit")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok()),
        })
    }

    fn notification(&self, state: Option<&AccountState>, configured: bool) -> NotificationInput {
        let Some(state) = state else {
            return NotificationInput {
                configured,
                ..NotificationInput::default()
            };
        };
        let last_success = state
            .notifications
            .values()
            .filter_map(|n| match n.state {
                NotificationState::Delivered { at } => Some(at),
                _ => None,
            })
            .max();
        let pending_retries = state
            .notifications
            .values()
            .filter(|n| n.state.is_open() && !n.attempts.is_empty())
            .count();
        let failing = state
            .alerts
            .values()
            .any(|a| a.key.alert_type == AlertType::ChannelFailure && a.is_active());
        NotificationInput {
            configured,
            last_success,
            pending_retries,
            failing,
            sender: state.sender.as_ref().map(|s| s.instance_id.clone()),
        }
    }

    /// Everything [`assess`] reads, at this moment, from the Instance's own account store handle.
    pub fn inputs(&self) -> HealthInputs {
        let state = self.store.as_ref().and_then(|s| s.snapshot().ok());
        let configured = self
            .channel
            .as_ref()
            .is_some_and(|c| c.current().status.is_configured());
        self.inputs_from(state.as_deref(), configured)
    }

    /// The report a separate process (`status`) can give: the account fold and the market
    /// snapshot, with no live request outcomes. Exchange and AI items say what the stored
    /// records show and nothing more.
    pub fn report_offline(&self, state: &AccountState, channel_configured: bool) -> HealthReport {
        let mut inputs = self.inputs_from(Some(state), channel_configured);
        inputs.ai.separate_process = true;
        assess(&inputs, self.clock.now())
    }

    fn inputs_from(&self, state: Option<&AccountState>, channel_configured: bool) -> HealthInputs {
        let now = self.clock.now();
        let mono = self.clock.monotonic();
        let market = self.market();
        let stale = market.as_ref().is_some_and(|m| {
            m.stale.stale || now - m.written_at > crate::store::MARKET_CURRENT_WITHIN
        });
        let stale_for = {
            let mut since = self.stale_since.lock().unwrap_or_else(|e| e.into_inner());
            *since = stale.then(|| since.unwrap_or(mono));
            since.map_or(Duration::ZERO, |s| mono.saturating_sub(s))
        };
        let freshness = market
            .iter()
            .map(|m| FreshnessInput {
                kind: "market".to_owned(),
                stale_for,
                measured_at: m.written_at,
            })
            .collect();
        let last_contact = market.as_ref().and_then(|m| {
            [
                m.last_received.bid_ask,
                m.last_received.candles,
                m.last_received.volume,
            ]
            .into_iter()
            .flatten()
            .max()
        });
        let account = state
            .and_then(Self::published)
            .or_else(|| Some(self.measure()));
        HealthInputs {
            paper: self.paper,
            exchange: ExchangeInput {
                // Without the adapter (a separate process), fresh market data is the evidence.
                reachable: self
                    .adapter
                    .as_ref()
                    .map(|a| a().reachable)
                    .or_else(|| market.as_ref().map(|_| !stale)),
                window: Self::window(self.exchange.as_ref()),
                feed_down_polling: market
                    .as_ref()
                    .is_some_and(|m| m.feed.state == FeedStateView::ReconnectingPolling),
                last_contact,
            },
            freshness,
            reconciliation: None::<ReconciliationInput>,
            ai: AiInput {
                window: Self::window(self.ai.as_ref()),
                last_known: self.ai.as_ref().and_then(|r| r.last()),
                separate_process: false,
            },
            notification: self.notification(state, channel_configured),
            account,
        }
    }

    pub fn report(&self) -> HealthReport {
        assess(&self.inputs(), self.clock.now())
    }
}
