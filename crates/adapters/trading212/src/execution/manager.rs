// -------------------------------------------------------------------------------------------------
//  Copyright (C) 2015-2026 Nautech Systems Pty Ltd. All rights reserved.
//  https://nautechsystems.io
//
//  Licensed under the GNU Lesser General Public License Version 3.0 (the "License");
//  You may not use this file except in compliance with the License.
//  You may obtain a copy of the License at https://www.gnu.org/licenses/lgpl-3.0.en.html
//
//  Unless required by applicable law or agreed to in writing, software
//  distributed under the License is distributed on an "AS IS" BASIS,
//  WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
//  See the License for the specific language governing permissions and
//  limitations under the License.
// -------------------------------------------------------------------------------------------------

//! Order placement, cancellation, and polling for Trading 212.
//!
//! The venue offers no streaming interface. Order and fill state is observed by polling pending
//! orders and recent order history. This manager owns that state and emits order events through
//! the shared emitter. It does not touch the Nautilus cache, so it can run on any task.

use std::collections::HashMap;

use nautilus_common::cache::fifo::FifoCache;
use nautilus_core::{UnixNanos, time::AtomicTime};
use nautilus_live::ExecutionEventEmitter;
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderType, TimeInForce},
    identifiers::{AccountId, InstrumentId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::{Order as _, OrderAny},
    types::Money,
};
use parking_lot::Mutex;
use rust_decimal::Decimal;

use super::tracker::{UnresolvedSubmission, resolve_submissions};
use crate::{
    common::enums::{Trading212OrderStatus, Trading212OrderType, Trading212TimeValidity},
    http::{
        client::Trading212HttpClient,
        error::Error,
        models::{
            HistoricalOrder, LimitRequest, MarketRequest, Order as VenueOrder, StopLimitRequest,
            StopRequest,
        },
        parse::{
            parse_account_balance, parse_fill_report, parse_timestamp, ticker_from_instrument_id,
        },
    },
};

/// Number of recent historical orders inspected on each poll.
const HISTORY_WINDOW: usize = 100;

/// Fill IDs remembered for deduplication across polls.
const SEEN_FILLS_CAPACITY: usize = 4096;

/// A validated order placement request.
#[derive(Clone, Debug, PartialEq)]
pub enum PlacementRequest {
    /// Market order.
    Market(MarketRequest),
    /// Limit order.
    Limit(LimitRequest),
    /// Stop order.
    Stop(StopRequest),
    /// Stop-limit order.
    StopLimit(StopLimitRequest),
}

/// Translates a Nautilus order into a venue request.
///
/// # Errors
///
/// Returns an error if the venue cannot express the order, with the denial reason as its message.
/// Orders are denied rather than approximated, because a silently altered order would trade
/// something the strategy did not ask for.
pub fn build_placement(
    order: &OrderAny,
    instrument: &InstrumentAny,
    extended_hours: bool,
) -> Result<(PlacementRequest, UnresolvedSubmission), String> {
    if order.is_post_only() {
        return Err("post-only orders are not supported".into());
    }

    if order.is_reduce_only() {
        return Err("reduce-only orders are not supported".into());
    }

    if order.is_quote_quantity() {
        return Err("quote-denominated quantities are not supported".into());
    }

    if order.display_qty().is_some() {
        return Err("iceberg orders are not supported".into());
    }

    if order.emulation_trigger().is_some() {
        return Err("emulated orders are not supported".into());
    }

    if order.contingency_type().is_some() {
        return Err("contingent orders are not supported".into());
    }

    let validity = match order.time_in_force() {
        TimeInForce::Day => Trading212TimeValidity::Day,
        TimeInForce::Gtc => Trading212TimeValidity::GoodTillCancel,
        other => return Err(format!("time in force {other:?} is not supported")),
    };

    let quantity = order.quantity().as_decimal();
    if quantity <= Decimal::ZERO {
        return Err("quantity must be positive".into());
    }

    let signed = match order.order_side() {
        OrderSide::Buy => quantity,
        OrderSide::Sell => -quantity,
    };

    let ticker = ticker_from_instrument_id(&instrument.id()).to_owned();
    let price = order.price().map(|p| p.as_decimal());
    let trigger = order.trigger_price().map(|p| p.as_decimal());

    let (request, venue_type, limit_price, stop_price) = match order.order_type() {
        OrderType::Market => (
            PlacementRequest::Market(MarketRequest {
                ticker: ticker.clone(),
                quantity: signed,
                extended_hours,
            }),
            Trading212OrderType::Market,
            None,
            None,
        ),
        OrderType::Limit => {
            let limit = price.ok_or("limit order has no price")?;
            (
                PlacementRequest::Limit(LimitRequest {
                    ticker: ticker.clone(),
                    quantity: signed,
                    limit_price: limit,
                    time_validity: validity,
                }),
                Trading212OrderType::Limit,
                Some(limit),
                None,
            )
        }
        OrderType::StopMarket => {
            let stop = trigger.ok_or("stop order has no trigger price")?;
            (
                PlacementRequest::Stop(StopRequest {
                    ticker: ticker.clone(),
                    quantity: signed,
                    stop_price: stop,
                    time_validity: validity,
                }),
                Trading212OrderType::Stop,
                None,
                Some(stop),
            )
        }
        OrderType::StopLimit => {
            let stop = trigger.ok_or("stop-limit order has no trigger price")?;
            let limit = price.ok_or("stop-limit order has no price")?;
            (
                PlacementRequest::StopLimit(StopLimitRequest {
                    ticker: ticker.clone(),
                    quantity: signed,
                    stop_price: stop,
                    limit_price: limit,
                    time_validity: validity,
                }),
                Trading212OrderType::StopLimit,
                Some(limit),
                Some(stop),
            )
        }
        other => return Err(format!("order type {other:?} is not supported")),
    };

    let submission = UnresolvedSubmission {
        client_order_id: order.client_order_id(),
        strategy_id: order.strategy_id(),
        instrument_id: instrument.id(),
        ticker,
        side: order.order_side(),
        order_type: venue_type,
        quantity,
        limit_price,
        stop_price,
        submitted_at: UnixNanos::default(),
    };

    Ok((request, submission))
}

/// Returns whether an error proves the venue did not create the order.
///
/// A definite answer from the venue (validation, authorization, rate limit) means no order exists.
/// A timeout, server error, transport failure, or an undecodable success body leaves the outcome
/// unknown: the order may exist.
#[must_use]
pub fn is_definite_rejection(error: &Error) -> bool {
    matches!(error.status(), Some(400 | 401 | 403 | 404 | 422 | 429))
}

#[derive(Debug)]
struct Tracked {
    order: OrderAny,
    filled: Decimal,
}

/// Places, cancels, and observes orders against the venue.
#[derive(Debug)]
pub struct OrderManager {
    http: Trading212HttpClient,
    emitter: ExecutionEventEmitter,
    clock: &'static AtomicTime,
    account_id: AccountId,
    extended_hours: bool,
    instruments: Mutex<HashMap<InstrumentId, InstrumentAny>>,
    tracked: Mutex<HashMap<i64, Tracked>>,
    unresolved: Mutex<Vec<(UnresolvedSubmission, OrderAny)>>,
    seen_fills: Mutex<FifoCache<i64, SEEN_FILLS_CAPACITY>>,
}

impl OrderManager {
    /// Creates a manager.
    #[must_use]
    pub fn new(
        http: Trading212HttpClient,
        emitter: ExecutionEventEmitter,
        clock: &'static AtomicTime,
        account_id: AccountId,
        extended_hours: bool,
    ) -> Self {
        Self {
            http,
            emitter,
            clock,
            account_id,
            extended_hours,
            instruments: Mutex::new(HashMap::new()),
            tracked: Mutex::new(HashMap::new()),
            unresolved: Mutex::new(Vec::new()),
            seen_fills: Mutex::new(FifoCache::new()),
        }
    }

    /// Returns the HTTP client.
    #[must_use]
    pub const fn http(&self) -> &Trading212HttpClient {
        &self.http
    }

    /// Returns the emitter.
    #[must_use]
    pub const fn emitter(&self) -> &ExecutionEventEmitter {
        &self.emitter
    }

    /// Replaces or inserts instruments used to resolve venue tickers.
    pub fn upsert_instruments(&self, instruments: impl IntoIterator<Item = InstrumentAny>) {
        let mut map = self.instruments.lock();
        for instrument in instruments {
            map.insert(instrument.id(), instrument);
        }
    }

    /// Returns a loaded instrument.
    #[must_use]
    pub fn instrument(&self, id: &InstrumentId) -> Option<InstrumentAny> {
        self.instruments.lock().get(id).cloned()
    }

    /// Returns the number of orders awaiting completion.
    #[must_use]
    pub fn tracked_count(&self) -> usize {
        self.tracked.lock().len()
    }

    /// Returns the number of submissions whose outcome is unknown.
    #[must_use]
    pub fn unresolved_count(&self) -> usize {
        self.unresolved.lock().len()
    }

    /// Returns the venue order ID tracked for a client order ID.
    #[must_use]
    pub fn venue_order_id_for(&self, order: &OrderAny) -> Option<i64> {
        let client_order_id = order.client_order_id();
        self.tracked
            .lock()
            .iter()
            .find(|(_, t)| t.order.client_order_id() == client_order_id)
            .map(|(id, _)| *id)
    }

    fn now(&self) -> UnixNanos {
        self.clock.get_time_ns()
    }

    /// Validates an order and builds its venue request using this manager's settings.
    ///
    /// # Errors
    ///
    /// Returns an error if the venue cannot express the order, with the denial reason as its
    /// message.
    pub fn prepare(
        &self,
        order: &OrderAny,
        instrument: &InstrumentAny,
    ) -> Result<(PlacementRequest, UnresolvedSubmission), String> {
        build_placement(order, instrument, self.extended_hours)
    }

    /// Places an order that has already been validated and announced as submitted.
    ///
    /// Makes exactly one placement attempt. The outcome is one of: accepted (tracked), rejected
    /// (definite venue refusal), or unresolved (outcome unknown, adopted later by exact match).
    pub async fn place(
        &self,
        order: OrderAny,
        request: PlacementRequest,
        mut submission: UnresolvedSubmission,
    ) {
        submission.submitted_at = self.now();

        let result = match &request {
            PlacementRequest::Market(r) => self.http.place_market_order(r).await,
            PlacementRequest::Limit(r) => self.http.place_limit_order(r).await,
            PlacementRequest::Stop(r) => self.http.place_stop_order(r).await,
            PlacementRequest::StopLimit(r) => self.http.place_stop_limit_order(r).await,
        };

        match result {
            Ok(venue_order) => self.on_placed(order, &venue_order),
            Err(e) if is_definite_rejection(&e) => {
                self.emitter
                    .emit_order_rejected(&order, &format!("{e}"), self.now(), false);
            }
            Err(e) => {
                log::error!(
                    "Outcome of {} is unknown ({e}); the order may exist at the venue and will be \
                     matched on exact attributes or needs manual review",
                    order.client_order_id()
                );
                self.unresolved.lock().push((submission, order));
            }
        }
    }

    fn on_placed(&self, order: OrderAny, venue_order: &VenueOrder) {
        if venue_order.status == Trading212OrderStatus::Rejected {
            self.emitter
                .emit_order_rejected(&order, "rejected by Trading 212", self.now(), false);
            return;
        }

        self.track_and_accept(order, venue_order);
    }

    fn track_and_accept(&self, order: OrderAny, venue_order: &VenueOrder) {
        let ts_event = parse_timestamp(&venue_order.created_at).unwrap_or_else(|_| self.now());
        self.emitter.emit_order_accepted(
            &order,
            VenueOrderId::new(venue_order.id.to_string()),
            ts_event,
        );
        self.tracked.lock().insert(
            venue_order.id,
            Tracked {
                order,
                filled: Decimal::ZERO,
            },
        );
    }

    /// Requests cancellation of a tracked order.
    ///
    /// A successful response only means the venue accepted the request. The cancel event is
    /// emitted when a later poll observes the order as canceled, because the order may still fill.
    pub async fn cancel(&self, order: &OrderAny, venue_order_id: Option<i64>) {
        let Some(id) = venue_order_id.or_else(|| self.venue_order_id_for(order)) else {
            self.emitter.emit_order_cancel_rejected(
                order,
                None,
                "order has no known Trading 212 order ID",
                self.now(),
                None,
            );
            return;
        };

        if let Err(e) = self.http.cancel_order(id).await {
            let reason = if e.status() == Some(404) {
                "order not found; it may already be filled or canceled".to_string()
            } else {
                e.to_string()
            };
            self.emitter.emit_order_cancel_rejected(
                order,
                Some(VenueOrderId::new(id.to_string())),
                &reason,
                self.now(),
                None,
            );
        }
    }

    /// Publishes the current account balance.
    ///
    /// # Errors
    ///
    /// Returns an error if the summary cannot be fetched or parsed.
    pub async fn refresh_account(&self) -> anyhow::Result<()> {
        let summary = self.http.get_account_summary().await?;
        let balance = parse_account_balance(&summary)?;
        let ts = self.now();
        self.emitter
            .emit_account_state(vec![balance], vec![], true, ts, None);
        Ok(())
    }

    /// Polls pending orders and recent history once, emitting events for what changed.
    ///
    /// # Errors
    ///
    /// Returns an error if a venue read fails. State is unchanged by a failed read, so the next
    /// poll repeats it.
    pub async fn poll_once(&self) -> anyhow::Result<()> {
        if self.tracked.lock().is_empty() && self.unresolved.lock().is_empty() {
            return Ok(());
        }

        let pending = self.http.get_pending_orders().await?;
        self.adopt_unresolved(&pending);

        let history = self
            .http
            .get_historical_orders(None, HISTORY_WINDOW)
            .await?;
        let history_orders: Vec<VenueOrder> = history.iter().map(|h| h.order.clone()).collect();
        self.adopt_unresolved(&history_orders);

        // Oldest first, so fills apply in execution order
        for entry in history.iter().rev() {
            self.apply_history(entry);
        }

        Ok(())
    }

    /// Adopts unresolved submissions that exactly one untracked venue order matches.
    fn adopt_unresolved(&self, venue_orders: &[VenueOrder]) {
        let mut unresolved = self.unresolved.lock();
        if unresolved.is_empty() {
            return;
        }

        let candidates: Vec<VenueOrder> = {
            let tracked = self.tracked.lock();
            venue_orders
                .iter()
                .filter(|o| !tracked.contains_key(&o.id))
                .cloned()
                .collect()
        };

        let submissions: Vec<UnresolvedSubmission> =
            unresolved.iter().map(|(s, _)| s.clone()).collect();
        let resolution = resolve_submissions(&submissions, &candidates);

        for index in &resolution.ambiguous {
            log::error!(
                "Cannot attribute a Trading 212 order to {}: more than one venue order or \
                 submission matches. Review it manually",
                submissions[*index].client_order_id
            );
        }

        let mut matched = resolution.matched;
        matched.sort_by_key(|m| std::cmp::Reverse(m.0));

        for (index, venue_id) in matched {
            let (_, order) = unresolved.remove(index);

            if let Some(venue_order) = candidates.iter().find(|o| o.id == venue_id) {
                log::warn!(
                    "Resolved unknown submission {} to Trading 212 order {venue_id}",
                    order.client_order_id()
                );
                self.track_and_accept(order, venue_order);
            }
        }
    }

    fn apply_history(&self, entry: &HistoricalOrder) {
        let id = entry.order.id;

        if !self.tracked.lock().contains_key(&id) {
            return;
        }

        if let Some(fill) = entry.fill.as_ref() {
            self.apply_fill(entry, fill.id);
        }

        let status = entry.order.status;
        let remove = match status {
            Trading212OrderStatus::Cancelled => {
                if let Some(t) = self.tracked.lock().get(&id) {
                    self.emitter.emit_order_canceled(
                        &t.order,
                        Some(VenueOrderId::new(id.to_string())),
                        self.now(),
                    );
                }
                true
            }
            Trading212OrderStatus::Rejected => {
                if let Some(t) = self.tracked.lock().get(&id) {
                    self.emitter.emit_order_rejected(
                        &t.order,
                        "rejected by Trading 212",
                        self.now(),
                        false,
                    );
                }
                true
            }
            Trading212OrderStatus::Filled => self
                .tracked
                .lock()
                .get(&id)
                .is_some_and(|t| t.filled >= t.order.quantity().as_decimal()),
            _ => false,
        };

        if remove {
            self.tracked.lock().remove(&id);
        }
    }

    fn apply_fill(&self, entry: &HistoricalOrder, fill_id: i64) {
        if self.seen_fills.lock().contains(&fill_id) {
            return;
        }

        let id = entry.order.id;
        let (order, instrument_id) = {
            let tracked = self.tracked.lock();
            let Some(t) = tracked.get(&id) else { return };
            (t.order.clone(), t.order.instrument_id())
        };

        let Some(instrument) = self.instrument(&instrument_id) else {
            log::error!("No instrument loaded for {instrument_id}; cannot apply fill {fill_id}");
            return;
        };

        let report = match parse_fill_report(entry, &instrument, self.account_id, self.now()) {
            Ok(Some(report)) => report,
            Ok(None) => return,
            Err(e) => {
                log::error!("Cannot parse fill {fill_id} for order {id}: {e}");
                return;
            }
        };

        let _newly_seen = self.seen_fills.lock().insert(fill_id);
        self.emitter.emit_order_filled(
            &order,
            report.venue_order_id,
            None,
            report.trade_id,
            report.last_qty,
            report.last_px,
            instrument.quote_currency(),
            Some::<Money>(report.commission),
            LiquiditySide::NoLiquiditySide,
            report.ts_event,
        );

        if let Some(t) = self.tracked.lock().get_mut(&id) {
            t.filled += report.last_qty.as_decimal();
        }
    }
}
