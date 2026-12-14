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

//! Order execution for Trading 212.
//!
//! The venue has no streaming interface, so order and fill state is polled. See [`manager`] for
//! the placement, cancellation, and reconciliation logic, and [`tracker`] for how orders with an
//! unknown placement outcome are matched back.

pub mod manager;
pub mod tracker;

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use async_trait::async_trait;
use nautilus_common::{
    clients::ExecutionClient,
    live::{
        dst::time::sleep,
        runner::{get_exec_event_sender, try_get_data_event_sender},
    },
    messages::{
        DataEvent,
        execution::{
            BatchCancelOrders, CancelAllOrders, CancelOrder, GenerateFillReports,
            GenerateOrderStatusReport, GenerateOrderStatusReports, GeneratePositionStatusReports,
            ModifyOrder, QueryAccount, QueryOrder, SubmitOrder, SubmitOrderList,
        },
    },
};
use nautilus_core::{
    Params, UnixNanos,
    time::{AtomicTime, get_atomic_clock_realtime},
};
use nautilus_live::{ExecutionClientCore, ExecutionEventEmitter, task::TaskGroup};
use nautilus_model::{
    accounts::AccountAny,
    enums::{AccountType, OmsType},
    identifiers::{AccountId, ClientId, Venue, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::{Order, OrderAny},
    reports::{FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, MarginBalance},
};
use nautilus_network::retry::RetryConfig;
use tokio_util::sync::CancellationToken;

use self::manager::OrderManager;
use crate::{
    common::{consts::TRADING212_VENUE, credential::Credential},
    config::Trading212ExecutionClientConfig,
    http::{
        client::Trading212HttpClient,
        parse::{
            instrument_id_from_ticker, parse_fill_report, parse_order_status_report,
            parse_position_status_report, parse_timestamp,
        },
    },
    providers::load_instruments,
};

/// Historical orders inspected when generating reports.
const REPORT_HISTORY_WINDOW: usize = 500;

const SHUTDOWN_GRACEFUL: Duration = Duration::from_secs(5);
const SHUTDOWN_ABORT: Duration = Duration::from_secs(2);

/// Live execution client for Trading 212.
///
/// Supports market, limit, stop, and stop-limit orders on a cash account. The venue cannot amend
/// orders and has no client order ID, so modification is rejected and an order whose placement
/// outcome is unknown is held unresolved until it can be matched unambiguously.
#[derive(Debug)]
pub struct Trading212ExecutionClient {
    core: ExecutionClientCore,
    clock: &'static AtomicTime,
    config: Trading212ExecutionClientConfig,
    emitter: ExecutionEventEmitter,
    manager: Arc<OrderManager>,
    tasks: TaskGroup,
    wake: Arc<tokio::sync::Notify>,
}

impl Trading212ExecutionClient {
    /// Creates a new [`Trading212ExecutionClient`].
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration or credentials are invalid.
    pub fn new(
        core: ExecutionClientCore,
        config: Trading212ExecutionClientConfig,
    ) -> anyhow::Result<Self> {
        config.validate()?;

        let credential = Credential::resolve(
            config.api_key.as_ref(),
            config.api_secret.as_ref(),
            config.environment,
        )
        .context("failed to resolve Trading 212 credentials")?;

        let retry_config = RetryConfig {
            max_retries: config.max_retries,
            initial_delay_ms: 500,
            max_delay_ms: 10_000,
            backoff_factor: 2.0,
            jitter_ms: 250,
            operation_timeout_ms: Some(config.http_timeout_secs * 1_000),
            immediate_first: false,
            max_elapsed_ms: Some(60_000),
        };

        let http = Trading212HttpClient::new(
            &credential,
            config.http_url(),
            config.http_timeout_secs,
            config
                .proxy_url
                .as_ref()
                .map(|u| u.expose_secret().to_owned()),
            retry_config,
        )
        .map_err(|e| anyhow::anyhow!("{e}"))
        .context("failed to create Trading 212 HTTP client")?;

        let clock = get_atomic_clock_realtime();
        let emitter = ExecutionEventEmitter::new(
            clock,
            core.trader_id,
            core.account_id,
            AccountType::Cash,
            None,
        );

        let manager = Arc::new(OrderManager::new(
            http,
            emitter.clone(),
            clock,
            core.account_id,
            config.extended_hours,
        ));

        Ok(Self {
            core,
            clock,
            config,
            emitter,
            manager,
            tasks: TaskGroup::new(),
            wake: Arc::new(tokio::sync::Notify::new()),
        })
    }

    fn spawn<F>(&self, future: F) -> anyhow::Result<()>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        self.tasks
            .spawn(future)
            .map_err(|e| anyhow::anyhow!("client is shutting down: {e}"))
    }

    fn require_connected(&self) -> anyhow::Result<()> {
        if self.core.is_connected() {
            Ok(())
        } else {
            anyhow::bail!("Trading 212 execution client is not connected")
        }
    }

    fn submit_one(&self, order: OrderAny) {
        if order.is_closed() {
            log::warn!("Cannot submit closed order {}", order.client_order_id());
            return;
        }

        if let Err(e) = self.require_connected() {
            self.emitter.emit_order_denied(&order, &e.to_string());
            return;
        }

        let Some(instrument) = self.manager.instrument(&order.instrument_id()) else {
            self.emitter.emit_order_denied(
                &order,
                &format!("instrument {} is not loaded", order.instrument_id()),
            );
            return;
        };

        let (request, submission) = match self.manager.prepare(&order, &instrument) {
            Ok(prepared) => prepared,
            Err(reason) => {
                self.emitter.emit_order_denied(&order, &reason);
                return;
            }
        };

        self.emitter.emit_order_submitted(&order);

        let manager = Arc::clone(&self.manager);
        let wake = Arc::clone(&self.wake);
        let fallback = order.clone();
        let spawned = self.spawn(async move {
            manager.place(order, request, submission).await;
            wake.notify_one();
        });

        if let Err(e) = spawned {
            // Announced as submitted but never sent, so the venue holds no order: reject it
            // rather than leave it in flight
            log::error!("Failed to spawn order placement: {e}");
            self.emitter.emit_order_rejected(
                &fallback,
                "client is shutting down; order was not sent",
                self.clock.get_time_ns(),
                false,
            );
        }
    }

    fn cancel_one(&self, order: OrderAny, venue_order_id: Option<VenueOrderId>) {
        let venue_id = venue_order_id
            .or_else(|| order.venue_order_id())
            .and_then(|v| v.as_str().parse::<i64>().ok());
        let manager = Arc::clone(&self.manager);
        let wake = Arc::clone(&self.wake);

        if let Err(e) = self.spawn(async move {
            manager.cancel(&order, venue_id).await;
            wake.notify_one();
        }) {
            log::error!("Failed to spawn order cancellation: {e}");
        }
    }

    async fn run_poll_loop(
        manager: Arc<OrderManager>,
        wake: Arc<tokio::sync::Notify>,
        interval: Duration,
        cancel: CancellationToken,
    ) {
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                () = sleep(interval) => {}
                () = wake.notified() => {}
            }

            let before = manager.tracked_count();

            if let Err(e) = manager.poll_once().await {
                log::warn!("Trading 212 poll failed: {e}");
                continue;
            }

            // Cash changes when orders complete, so refresh the balance then
            if manager.tracked_count() != before
                && let Err(e) = manager.refresh_account().await
            {
                log::warn!("Trading 212 account refresh failed: {e}");
            }
        }
    }

    fn publish_instruments(&self, instruments: &[InstrumentAny]) -> anyhow::Result<()> {
        let sender = try_get_data_event_sender().context("data event sender is not installed")?;

        for instrument in instruments {
            sender
                .send(DataEvent::Data(instrument.clone().into()))
                .map_err(|e| {
                    anyhow::anyhow!("failed to publish instrument {}: {e}", instrument.id())
                })?;
        }

        Ok(())
    }

    fn instrument_for_ticker(&self, ticker: &str) -> Option<InstrumentAny> {
        let id = instrument_id_from_ticker(ticker);
        let instrument = self.manager.instrument(&id);

        if instrument.is_none() {
            log::warn!("No instrument loaded for {ticker}; skipping");
        }

        instrument
    }
}

#[async_trait(?Send)]
impl ExecutionClient for Trading212ExecutionClient {
    fn is_connected(&self) -> bool {
        self.core.is_connected()
    }

    fn client_id(&self) -> ClientId {
        self.core.client_id
    }

    fn account_id(&self) -> AccountId {
        self.core.account_id
    }

    fn venue(&self) -> Venue {
        *TRADING212_VENUE
    }

    fn oms_type(&self) -> OmsType {
        OmsType::Netting
    }

    fn get_account(&self) -> Option<AccountAny> {
        self.core.cache().account_owned(&self.core.account_id)
    }

    // The venue has no client order ID, so an order with an unknown placement outcome must not be
    // closed locally on a timeout: it may exist at the venue
    fn retain_unresolved_submissions(&self) -> bool {
        true
    }

    // Prices and fees come only from order history, so fills must not be inferred from status
    fn requires_authoritative_fills(&self) -> bool {
        true
    }

    fn generate_account_state(
        &self,
        balances: Vec<AccountBalance>,
        margins: Vec<MarginBalance>,
        reported: bool,
        ts_event: UnixNanos,
        info: Option<Params>,
    ) -> anyhow::Result<()> {
        self.emitter
            .emit_account_state(balances, margins, reported, ts_event, info);
        Ok(())
    }

    fn start(&mut self) -> anyhow::Result<()> {
        if self.core.is_started() {
            return Ok(());
        }

        self.emitter.set_sender(get_exec_event_sender());
        self.core.set_started();
        log::info!(
            "Started: client_id={}, account_id={}, environment={:?}",
            self.core.client_id,
            self.core.account_id,
            self.config.environment,
        );
        Ok(())
    }

    fn stop(&mut self) -> anyhow::Result<()> {
        if self.core.is_stopped() {
            return Ok(());
        }

        self.tasks.begin_shutdown();
        self.core.set_stopped();
        self.core.set_disconnected();
        log::info!("Trading 212 execution client stopped");
        Ok(())
    }

    async fn connect(&mut self) -> anyhow::Result<()> {
        if self.core.is_connected() {
            return Ok(());
        }

        if !self.tasks.is_open() {
            self.tasks
                .start_generation()
                .context("previous session has not finished shutting down")?;
        }

        // The account summary doubles as the credential and scope check
        self.manager
            .refresh_account()
            .await
            .context("failed to fetch Trading 212 account summary")?;

        let instruments =
            load_instruments(self.manager.http(), &self.config, self.clock.get_time_ns()).await?;
        self.manager.upsert_instruments(instruments.iter().cloned());
        self.publish_instruments(&instruments)?;
        self.core.set_instruments_initialized();

        let manager = Arc::clone(&self.manager);
        let wake = Arc::clone(&self.wake);
        let interval = Duration::from_secs(self.config.poll_interval_secs);
        let cancel = self.tasks.cancellation_token();
        self.spawn(Self::run_poll_loop(manager, wake, interval, cancel))?;

        self.core.set_connected();
        log::info!("Connected: client_id={}", self.core.client_id);
        Ok(())
    }

    async fn disconnect(&mut self) -> anyhow::Result<()> {
        self.tasks.begin_shutdown();

        let result = self
            .tasks
            .finish_shutdown(SHUTDOWN_GRACEFUL, SHUTDOWN_ABORT)
            .await;

        self.core.set_disconnected();

        if self.manager.unresolved_count() > 0 {
            log::warn!(
                "Disconnecting with {} order submission(s) of unknown outcome; reconcile on restart",
                self.manager.unresolved_count()
            );
        }

        result.map_err(|e| anyhow::anyhow!("shutdown did not complete cleanly: {e}"))
    }

    fn submit_order(&self, cmd: SubmitOrder) -> anyhow::Result<()> {
        let order = self.core.cache().try_order_owned(&cmd.client_order_id)?;
        self.submit_one(order);
        Ok(())
    }

    fn submit_order_list(&self, cmd: SubmitOrderList) -> anyhow::Result<()> {
        for init in &cmd.order_inits {
            let order = self.core.cache().try_order_owned(&init.client_order_id)?;
            self.submit_one(order);
        }

        Ok(())
    }

    fn modify_order(&self, cmd: ModifyOrder) -> anyhow::Result<()> {
        self.emitter.emit_order_modify_rejected_event(
            cmd.strategy_id,
            cmd.instrument_id,
            cmd.client_order_id,
            cmd.venue_order_id,
            "Trading 212 does not support order modification; cancel and resubmit",
            self.clock.get_time_ns(),
            Some(cmd.command_id),
        );
        Ok(())
    }

    fn cancel_order(&self, cmd: CancelOrder) -> anyhow::Result<()> {
        let order = self.core.cache().try_order_owned(&cmd.client_order_id)?;
        self.cancel_one(order, cmd.venue_order_id);
        Ok(())
    }

    fn cancel_all_orders(&self, cmd: CancelAllOrders) -> anyhow::Result<()> {
        let orders: Vec<OrderAny> = self
            .core
            .cache()
            .orders_open(
                Some(&self.core.venue),
                Some(&cmd.instrument_id),
                None,
                Some(&self.core.account_id),
                cmd.order_side,
            )
            .into_iter()
            .map(|o| o.clone())
            .collect();

        for order in orders {
            self.cancel_one(order, None);
        }

        Ok(())
    }

    fn batch_cancel_orders(&self, cmd: BatchCancelOrders) -> anyhow::Result<()> {
        for cancel in cmd.cancels {
            self.cancel_order(cancel)?;
        }

        Ok(())
    }

    fn query_account(&self, _cmd: QueryAccount) -> anyhow::Result<()> {
        let manager = Arc::clone(&self.manager);
        self.spawn(async move {
            if let Err(e) = manager.refresh_account().await {
                log::warn!("Trading 212 account query failed: {e}");
            }
        })
    }

    fn query_order(&self, _cmd: QueryOrder) -> anyhow::Result<()> {
        self.wake.notify_one();
        Ok(())
    }

    fn on_instrument(&mut self, instrument: InstrumentAny) {
        self.manager.upsert_instruments([instrument]);
    }

    async fn generate_order_status_report(
        &self,
        cmd: &GenerateOrderStatusReport,
    ) -> anyhow::Result<Option<OrderStatusReport>> {
        let Some(venue_order_id) = cmd.venue_order_id else {
            anyhow::bail!("Trading 212 order status queries require a venue order ID");
        };
        let id: i64 = venue_order_id
            .as_str()
            .parse()
            .with_context(|| format!("invalid venue order ID '{venue_order_id}'"))?;
        let http = self.manager.http();

        let order = match http.get_order(id).await? {
            Some(order) => Some(order),
            None => http
                .get_historical_orders(None, REPORT_HISTORY_WINDOW)
                .await?
                .into_iter()
                .map(|h| h.order)
                .find(|o| o.id == id),
        };

        let Some(order) = order else {
            return Ok(None);
        };
        let Some(ticker) = order.ticker() else {
            anyhow::bail!("order {id} has no ticker");
        };
        let Some(instrument) = self.instrument_for_ticker(ticker) else {
            return Ok(None);
        };

        parse_order_status_report(&order, &instrument, self.core.account_id, cmd.ts_init).map(Some)
    }

    async fn generate_order_status_reports(
        &self,
        cmd: &GenerateOrderStatusReports,
    ) -> anyhow::Result<Vec<OrderStatusReport>> {
        let http = self.manager.http();
        let mut orders = http.get_pending_orders().await?;

        if !cmd.open_only {
            let seen: std::collections::HashSet<i64> = orders.iter().map(|o| o.id).collect();
            orders.extend(
                http.get_historical_orders(None, REPORT_HISTORY_WINDOW)
                    .await?
                    .into_iter()
                    .map(|h| h.order)
                    .filter(|o| !seen.contains(&o.id)),
            );
        }

        let mut reports = Vec::with_capacity(orders.len());

        for order in &orders {
            let Some(ticker) = order.ticker() else {
                continue;
            };

            if cmd
                .instrument_id
                .is_some_and(|id| id != instrument_id_from_ticker(ticker))
            {
                continue;
            }

            let created = parse_timestamp(&order.created_at)?;
            if cmd.start.is_some_and(|s| created < s) || cmd.end.is_some_and(|e| created > e) {
                continue;
            }

            let Some(instrument) = self.instrument_for_ticker(ticker) else {
                continue;
            };

            match parse_order_status_report(order, &instrument, self.core.account_id, cmd.ts_init) {
                Ok(report) => reports.push(report),
                Err(e) => log::warn!("Skipping order {}: {e}", order.id),
            }
        }

        Ok(reports)
    }

    async fn generate_fill_reports(
        &self,
        cmd: GenerateFillReports,
    ) -> anyhow::Result<Vec<FillReport>> {
        let history = self
            .manager
            .http()
            .get_historical_orders(None, REPORT_HISTORY_WINDOW)
            .await?;
        let mut reports = Vec::new();

        for entry in &history {
            let Some(ticker) = entry.order.ticker() else {
                continue;
            };

            if cmd
                .instrument_id
                .is_some_and(|id| id != instrument_id_from_ticker(ticker))
                || cmd
                    .venue_order_id
                    .is_some_and(|v| v.as_str() != entry.order.id.to_string())
            {
                continue;
            }

            let Some(instrument) = self.instrument_for_ticker(ticker) else {
                continue;
            };

            match parse_fill_report(entry, &instrument, self.core.account_id, cmd.ts_init) {
                Ok(Some(report)) => {
                    if cmd.start.is_some_and(|s| report.ts_event < s)
                        || cmd.end.is_some_and(|e| report.ts_event > e)
                    {
                        continue;
                    }
                    reports.push(report);
                }
                Ok(None) => {}
                Err(e) => log::warn!("Skipping fill for order {}: {e}", entry.order.id),
            }
        }

        reports.sort_by_key(|r| r.ts_event);
        Ok(reports)
    }

    async fn generate_position_status_reports(
        &self,
        cmd: &GeneratePositionStatusReports,
    ) -> anyhow::Result<Vec<PositionStatusReport>> {
        let ticker = cmd.instrument_id.map(|id| id.symbol.as_str().to_owned());
        let positions = self.manager.http().get_positions(ticker.as_deref()).await?;
        let mut reports = Vec::with_capacity(positions.len());

        for position in &positions {
            let Some(instrument) = self.instrument_for_ticker(&position.instrument.ticker) else {
                continue;
            };

            reports.push(parse_position_status_report(
                position,
                &instrument,
                self.core.account_id,
                cmd.ts_init,
            )?);
        }

        Ok(reports)
    }
}
