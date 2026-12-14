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

//! Parsing of Trading 212 payloads into Nautilus types.
//!
//! The venue publishes neither tick sizes nor quantity increments, so instrument precision comes
//! from configuration. Orders carry no client order ID; reports leave it unset and the execution
//! client maps venue order IDs back to client order IDs.

use anyhow::Context;
use indexmap::IndexMap;
use nautilus_core::{Params, UUID4, UnixNanos};
use nautilus_model::{
    enums::{
        AssetClass, CurrencyType, LiquiditySide, OrderSide, OrderStatus, OrderType, PositionSide,
        TimeInForce,
    },
    identifiers::{AccountId, InstrumentId, Symbol, TradeId, VenueOrderId},
    instruments::{Cfd, Instrument, InstrumentAny},
    reports::{FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, Currency, Money, Price, Quantity},
};
use rust_decimal::Decimal;

use super::models::{AccountSummary, Fill, HistoricalOrder, Order, Position, TradableInstrument};
use crate::common::{
    consts::TRADING212_VENUE,
    enums::{
        Trading212InstrumentType, Trading212OrderStatus, Trading212OrderType, Trading212Side,
        Trading212TimeValidity,
    },
};

/// Builds the instrument ID for a venue ticker. The ticker is used verbatim as the symbol, so
/// distinct tickers never collapse.
#[must_use]
pub fn instrument_id_from_ticker(ticker: &str) -> InstrumentId {
    InstrumentId::new(Symbol::new(ticker), *TRADING212_VENUE)
}

/// Returns the venue ticker for an instrument ID.
#[must_use]
pub fn ticker_from_instrument_id(instrument_id: &InstrumentId) -> &str {
    instrument_id.symbol.as_str()
}

/// Parses a venue ISO 8601 timestamp.
///
/// # Errors
///
/// Returns an error if the value is not a valid timestamp.
pub fn parse_timestamp(value: &str) -> anyhow::Result<UnixNanos> {
    value
        .parse::<UnixNanos>()
        .map_err(|e| anyhow::anyhow!("invalid timestamp '{value}': {e}"))
}

/// Resolves an ISO 4217 code to a [`Currency`].
///
/// `GBX` (pence sterling), used for many London listings, is registered on first use.
///
/// # Errors
///
/// Returns an error if the code is unknown.
pub fn resolve_currency(code: &str) -> anyhow::Result<Currency> {
    if let Some(currency) = Currency::try_from_str(code) {
        return Ok(currency);
    }

    if code == "GBX" {
        let currency = Currency::new("GBX", 2, 0, "Pence sterling", CurrencyType::Fiat);
        Currency::register(currency, false)?;
        return Ok(currency);
    }

    anyhow::bail!("unknown currency '{code}'")
}

/// Parses a tradable instrument.
///
/// Returns `Ok(None)` for instrument types this adapter does not support. Stocks and ETFs are
/// supported.
///
/// # Instrument class
///
/// Trading 212 sells fractional shares, but `Equity` always has a size precision of zero, so it
/// would round a 10.5 share order or a 3.5 share position to a whole number. Instruments are
/// therefore modeled as [`Cfd`] with [`AssetClass::Equity`], which carries a configurable size
/// precision. The model is a representation choice only: the venue trades the underlying shares.
/// The ISIN, name, and venue instrument type are kept in `info`.
///
/// # Errors
///
/// Returns an error if a supported instrument has invalid fields.
pub fn parse_instrument(
    raw: &TradableInstrument,
    price_precision: u8,
    size_precision: u8,
    ts_init: UnixNanos,
) -> anyhow::Result<Option<InstrumentAny>> {
    if !matches!(
        raw.instrument_type,
        Trading212InstrumentType::Stock | Trading212InstrumentType::Etf
    ) {
        return Ok(None);
    }

    let instrument_id = instrument_id_from_ticker(&raw.ticker);
    let currency = resolve_currency(&raw.currency_code)
        .with_context(|| format!("instrument {}", raw.ticker))?;
    let price_increment =
        Price::from_decimal_dp(Decimal::new(1, u32::from(price_precision)), price_precision)?;
    let size_increment =
        Quantity::from_decimal_dp(Decimal::new(1, u32::from(size_precision)), size_precision)?;
    let max_quantity = raw
        .max_open_quantity
        .map(|q| Quantity::from_decimal_dp(q, size_precision))
        .transpose()?;
    let ts_event = raw
        .added_on
        .as_deref()
        .map(parse_timestamp)
        .transpose()?
        .unwrap_or(ts_init);

    let mut info = IndexMap::new();
    info.insert(
        "instrument_type".to_string(),
        serde_json::to_value(raw.instrument_type)?,
    );

    if let Some(isin) = raw.isin.as_deref().filter(|s| !s.is_empty()) {
        info.insert("isin".to_string(), serde_json::json!(isin));
    }

    if let Some(name) = raw.name.as_deref().filter(|s| !s.is_empty()) {
        info.insert("name".to_string(), serde_json::json!(name));
    }

    let cfd = Cfd::builder()
        .instrument_id(instrument_id)
        .raw_symbol(Symbol::new(&raw.ticker))
        .asset_class(AssetClass::Equity)
        .quote_currency(currency)
        .price_precision(price_precision)
        .size_precision(size_precision)
        .price_increment(price_increment)
        .size_increment(size_increment)
        .maybe_max_quantity(max_quantity)
        .info(Params::new(info))
        .ts_event(ts_event)
        .ts_init(ts_init)
        .build()?;

    Ok(Some(InstrumentAny::Cfd(cfd)))
}

/// Maps a venue order type.
///
/// # Errors
///
/// Returns an error if the type is unrecognized.
pub fn parse_order_type(value: Trading212OrderType) -> anyhow::Result<OrderType> {
    match value {
        Trading212OrderType::Market => Ok(OrderType::Market),
        Trading212OrderType::Limit => Ok(OrderType::Limit),
        Trading212OrderType::Stop => Ok(OrderType::StopMarket),
        Trading212OrderType::StopLimit => Ok(OrderType::StopLimit),
        Trading212OrderType::Unknown => anyhow::bail!("unrecognized order type"),
    }
}

/// Maps a venue order status.
///
/// `REPLACED` and unrecognized statuses are errors: the API cannot amend orders, so a replaced
/// order has no defined mapping, and guessing could corrupt order state.
///
/// # Errors
///
/// Returns an error if the status has no defined mapping.
pub fn parse_order_status(value: Trading212OrderStatus) -> anyhow::Result<OrderStatus> {
    match value {
        Trading212OrderStatus::Local | Trading212OrderStatus::Unconfirmed => {
            Ok(OrderStatus::Submitted)
        }
        Trading212OrderStatus::Confirmed | Trading212OrderStatus::New => Ok(OrderStatus::Accepted),
        Trading212OrderStatus::Cancelling => Ok(OrderStatus::PendingCancel),
        Trading212OrderStatus::Cancelled => Ok(OrderStatus::Canceled),
        Trading212OrderStatus::PartiallyFilled => Ok(OrderStatus::PartiallyFilled),
        Trading212OrderStatus::Filled => Ok(OrderStatus::Filled),
        Trading212OrderStatus::Rejected => Ok(OrderStatus::Rejected),
        Trading212OrderStatus::Replacing => Ok(OrderStatus::PendingUpdate),
        Trading212OrderStatus::Replaced | Trading212OrderStatus::Unknown => {
            anyhow::bail!("order status {value:?} has no defined mapping")
        }
    }
}

/// Maps a venue order side.
#[must_use]
pub const fn parse_order_side(value: Trading212Side) -> OrderSide {
    match value {
        Trading212Side::Buy => OrderSide::Buy,
        Trading212Side::Sell => OrderSide::Sell,
    }
}

/// Maps a venue time validity to a time in force. Absent values default to `Day`, matching the
/// venue's behavior for market orders.
#[must_use]
pub const fn parse_time_in_force(value: Option<Trading212TimeValidity>) -> TimeInForce {
    match value {
        Some(Trading212TimeValidity::GoodTillCancel) => TimeInForce::Gtc,
        Some(Trading212TimeValidity::Day) | None => TimeInForce::Day,
    }
}

fn to_quantity(value: Decimal, instrument: &InstrumentAny) -> anyhow::Result<Quantity> {
    // The venue encodes direction in `side`, and may report either sign for the size
    Ok(Quantity::from_decimal_dp(
        value.abs(),
        instrument.size_precision(),
    )?)
}

fn to_price(value: Decimal, instrument: &InstrumentAny) -> anyhow::Result<Price> {
    Ok(Price::from_decimal_dp(value, instrument.price_precision())?)
}

/// Builds an order status report from a venue order.
///
/// # Errors
///
/// Returns an error if the order has no defined status or type mapping, or a field cannot be
/// represented at the instrument's precision.
pub fn parse_order_status_report(
    order: &Order,
    instrument: &InstrumentAny,
    account_id: AccountId,
    ts_init: UnixNanos,
) -> anyhow::Result<OrderStatusReport> {
    let quantity = order
        .quantity
        .context("order has no quantity; value-sized orders are unsupported")?;
    let order_type = parse_order_type(order.order_type)?;
    let status = parse_order_status(order.status)?;
    let ts_created = parse_timestamp(&order.created_at)?;
    let filled = order.filled_quantity.unwrap_or(Decimal::ZERO);

    let mut report = OrderStatusReport::new(
        account_id,
        instrument.id(),
        None,
        VenueOrderId::new(order.id.to_string()),
        Some(parse_order_side(order.side)),
        order_type,
        parse_time_in_force(order.time_in_force),
        status,
        to_quantity(quantity, instrument)?,
        to_quantity(filled, instrument)?,
        ts_created,
        ts_created,
        ts_init,
        Some(UUID4::new()),
    );

    if let Some(limit) = order.limit_price {
        report = report.with_price(to_price(limit, instrument)?);
    }

    if let Some(stop) = order.stop_price {
        report = report.with_trigger_price(to_price(stop, instrument)?);
    }

    Ok(report)
}

/// Builds a fill report from a historical order.
///
/// Returns `Ok(None)` for orders that never executed, and for non-trade fills such as stock
/// splits, which change holdings without being executions at a price.
///
/// # Errors
///
/// Returns an error if the order or fill cannot be represented.
pub fn parse_fill_report(
    historical: &HistoricalOrder,
    instrument: &InstrumentAny,
    account_id: AccountId,
    ts_init: UnixNanos,
) -> anyhow::Result<Option<FillReport>> {
    let Some(fill) = historical.fill.as_ref() else {
        return Ok(None);
    };

    if fill.fill_type.as_deref().is_some_and(|t| t != "TRADE") {
        return Ok(None);
    }

    let order = &historical.order;
    let commission = parse_commission(fill, instrument)?;

    Ok(Some(FillReport::new(
        account_id,
        instrument.id(),
        VenueOrderId::new(order.id.to_string()),
        TradeId::new(fill.id.to_string()),
        parse_order_side(order.side),
        to_quantity(fill.quantity, instrument)?,
        to_price(fill.price, instrument)?,
        commission,
        LiquiditySide::NoLiquiditySide,
        None,
        None,
        parse_timestamp(&fill.filled_at)?,
        ts_init,
        Some(UUID4::new()),
    )))
}

/// Sums the fees and taxes charged against a fill.
///
/// Charges are reported in the wallet currency. When none were charged the commission is zero in
/// the instrument's currency.
fn parse_commission(fill: &Fill, instrument: &InstrumentAny) -> anyhow::Result<Money> {
    let Some(impact) = fill.wallet_impact.as_ref() else {
        return Ok(Money::zero(instrument.quote_currency()));
    };

    let currency = resolve_currency(&impact.currency)?;
    let mut total = Decimal::ZERO;

    for tax in &impact.taxes {
        if tax.currency != impact.currency {
            anyhow::bail!(
                "fill {} charges {} in {}, expected wallet currency {}",
                fill.id,
                tax.name,
                tax.currency,
                impact.currency
            );
        }
        total += tax.quantity;
    }

    Ok(Money::from_decimal(
        total.round_dp(u32::from(currency.precision)),
        currency,
    )?)
}

/// Builds a position status report. Trading 212 supports long positions only.
///
/// # Errors
///
/// Returns an error if the quantity or price cannot be represented.
pub fn parse_position_status_report(
    position: &Position,
    instrument: &InstrumentAny,
    account_id: AccountId,
    ts_init: UnixNanos,
) -> anyhow::Result<PositionStatusReport> {
    let side = if position.quantity > Decimal::ZERO {
        PositionSide::Long
    } else {
        PositionSide::Flat
    };
    let ts_last = position
        .created_at
        .as_deref()
        .map(parse_timestamp)
        .transpose()?
        .unwrap_or(ts_init);

    Ok(PositionStatusReport::new(
        account_id,
        instrument.id(),
        side,
        to_quantity(position.quantity, instrument)?,
        ts_last,
        ts_init,
        Some(UUID4::new()),
        None,
        position.average_price_paid,
    ))
}

/// Builds the account balance in the account's primary currency.
///
/// Total is free cash plus cash reserved for pending orders; the reserved amount is locked.
///
/// # Errors
///
/// Returns an error if the currency is unknown or an amount cannot be represented.
pub fn parse_account_balance(summary: &AccountSummary) -> anyhow::Result<AccountBalance> {
    let currency = resolve_currency(&summary.currency)?;
    let reserved = summary.cash.reserved_for_orders.unwrap_or(Decimal::ZERO);
    let total = summary.cash.available_to_trade + reserved;

    Ok(AccountBalance::from_total_and_locked(
        total, reserved, currency,
    )?)
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};
    use rust_decimal_macros::dec;

    use super::*;
    use crate::http::models::{Page, Position};

    const INSTRUMENTS: &str = r#"[
      {"ticker":"AAPL_US_EQ","type":"STOCK","currencyCode":"USD","isin":"US0378331005",
       "name":"Apple","shortName":"AAPL","maxOpenQuantity":10000,"addedOn":"2018-07-12T10:00:00.000+00:00",
       "workingScheduleId":1,"extendedHours":true},
      {"ticker":"VUSAd_EQ","type":"ETF","currencyCode":"GBX","isin":"IE00B3XXRP09","maxOpenQuantity":50000.5},
      {"ticker":"BTC_EQ","type":"CRYPTOCURRENCY","currencyCode":"USD"}
    ]"#;

    const PENDING_ORDER: &str = r#"{
      "id": 987654321, "ticker": "AAPL_US_EQ", "type": "STOP_LIMIT", "side": "SELL",
      "status": "PARTIALLY_FILLED", "strategy": "QUANTITY", "quantity": -10.5,
      "filledQuantity": 4.25, "limitPrice": 149.5, "stopPrice": 150.25, "timeInForce": "GOOD_TILL_CANCEL",
      "createdAt": "2024-03-01T14:30:00.123+00:00", "initiatedFrom": "API", "currency": "USD"
    }"#;

    const HISTORY_PAGE: &str = r#"{
      "items": [{
        "order": {"id": 42, "ticker": "AAPL_US_EQ", "type": "MARKET", "side": "BUY",
                  "status": "FILLED", "strategy": "QUANTITY", "quantity": 2, "filledQuantity": 2,
                  "createdAt": "2024-03-01T14:30:00Z"},
        "fill": {"id": 777, "quantity": 2, "price": 151.3125, "filledAt": "2024-03-01T14:30:01Z",
                 "type": "TRADE", "tradingMethod": "TOTV",
                 "walletImpact": {"currency": "GBP", "netValue": 239.1, "fxRate": 1.2653,
                   "taxes": [{"name": "STAMP_DUTY", "quantity": 0.5, "currency": "GBP"},
                             {"name": "TRANSACTION_FEE", "quantity": 0.25, "currency": "GBP"}]}}
      }, {
        "order": {"id": 41, "ticker": "AAPL_US_EQ", "type": "LIMIT", "side": "BUY",
                  "status": "CANCELLED", "quantity": 1, "limitPrice": 100,
                  "createdAt": "2024-02-01T00:00:00Z"}
      }],
      "nextPagePath": "/api/v0/equity/history/orders?limit=50&cursor=1706745600000"
    }"#;

    #[fixture]
    fn instrument() -> InstrumentAny {
        let raw: Vec<TradableInstrument> = serde_json::from_str(INSTRUMENTS).unwrap();
        parse_instrument(&raw[0], 4, 8, UnixNanos::from(1))
            .unwrap()
            .unwrap()
    }

    fn account_id() -> AccountId {
        AccountId::from("TRADING212-001")
    }

    #[rstest]
    fn test_parse_instruments_filters_unsupported_types() {
        let raw: Vec<TradableInstrument> = serde_json::from_str(INSTRUMENTS).unwrap();
        let parsed: Vec<_> = raw
            .iter()
            .map(|r| parse_instrument(r, 4, 8, UnixNanos::from(1)).unwrap())
            .collect();

        assert!(parsed[0].is_some());
        assert!(parsed[1].is_some());
        assert!(parsed[2].is_none(), "crypto is not mapped to an equity");
    }

    #[rstest]
    fn test_parse_instrument_identity_and_precision(instrument: InstrumentAny) {
        assert_eq!(instrument.id().to_string(), "AAPL_US_EQ.TRADING212");
        assert_eq!(instrument.price_precision(), 4);
        assert_eq!(instrument.size_precision(), 8);
        assert_eq!(instrument.quote_currency().code.as_str(), "USD");
        assert_eq!(instrument.max_quantity().unwrap().as_decimal(), dec!(10000));
        assert_eq!(instrument.asset_class(), AssetClass::Equity);
    }

    #[rstest]
    fn test_fractional_quantities_survive_a_round_trip(instrument: InstrumentAny) {
        // Equity would round these to whole shares
        let quantity = to_quantity(dec!(0.00000001), &instrument).unwrap();
        assert_eq!(quantity.as_decimal(), dec!(0.00000001));
    }

    #[rstest]
    fn test_instrument_info_keeps_isin(instrument: InstrumentAny) {
        let InstrumentAny::Cfd(cfd) = instrument else {
            panic!("expected a CFD-modeled instrument");
        };
        let info = cfd.info.expect("info is populated");

        assert_eq!(info.get("isin"), Some(&serde_json::json!("US0378331005")));
        assert_eq!(
            info.get("instrument_type"),
            Some(&serde_json::json!("STOCK"))
        );
    }

    #[rstest]
    fn test_gbx_is_resolved() {
        let raw: Vec<TradableInstrument> = serde_json::from_str(INSTRUMENTS).unwrap();
        let etf = parse_instrument(&raw[1], 4, 8, UnixNanos::from(1))
            .unwrap()
            .unwrap();

        assert_eq!(etf.quote_currency().code.as_str(), "GBX");
        assert_eq!(etf.max_quantity().unwrap().as_decimal(), dec!(50000.5));
    }

    #[rstest]
    fn test_unknown_currency_is_an_error() {
        assert!(resolve_currency("ZZZ").is_err());
    }

    #[rstest]
    fn test_ticker_round_trip() {
        let id = instrument_id_from_ticker("VUSAd_EQ");
        assert_eq!(ticker_from_instrument_id(&id), "VUSAd_EQ");
        assert_eq!(id.venue.as_str(), "TRADING212");
    }

    #[rstest]
    fn test_order_status_report_maps_all_fields(instrument: InstrumentAny) {
        let order: Order = serde_json::from_str(PENDING_ORDER).unwrap();
        let report =
            parse_order_status_report(&order, &instrument, account_id(), UnixNanos::from(9))
                .unwrap();

        assert_eq!(report.venue_order_id.as_str(), "987654321");
        assert_eq!(report.client_order_id, None);
        assert_eq!(report.order_side, Some(OrderSide::Sell));
        assert_eq!(report.order_type, OrderType::StopLimit);
        assert_eq!(report.time_in_force, TimeInForce::Gtc);
        assert_eq!(report.order_status, OrderStatus::PartiallyFilled);
        assert_eq!(report.quantity.as_decimal(), dec!(10.5), "sign is dropped");
        assert_eq!(report.filled_qty.as_decimal(), dec!(4.25));
        assert_eq!(report.price.unwrap().as_decimal(), dec!(149.5));
        assert_eq!(report.trigger_price.unwrap().as_decimal(), dec!(150.25));
    }

    #[rstest]
    #[case(Trading212OrderStatus::Local, OrderStatus::Submitted)]
    #[case(Trading212OrderStatus::Unconfirmed, OrderStatus::Submitted)]
    #[case(Trading212OrderStatus::Confirmed, OrderStatus::Accepted)]
    #[case(Trading212OrderStatus::New, OrderStatus::Accepted)]
    #[case(Trading212OrderStatus::Cancelling, OrderStatus::PendingCancel)]
    #[case(Trading212OrderStatus::Cancelled, OrderStatus::Canceled)]
    #[case(Trading212OrderStatus::PartiallyFilled, OrderStatus::PartiallyFilled)]
    #[case(Trading212OrderStatus::Filled, OrderStatus::Filled)]
    #[case(Trading212OrderStatus::Rejected, OrderStatus::Rejected)]
    #[case(Trading212OrderStatus::Replacing, OrderStatus::PendingUpdate)]
    fn test_status_mapping(#[case] input: Trading212OrderStatus, #[case] expected: OrderStatus) {
        assert_eq!(parse_order_status(input).unwrap(), expected);
    }

    #[rstest]
    fn test_replaced_and_unknown_statuses_are_errors() {
        assert!(parse_order_status(Trading212OrderStatus::Replaced).is_err());
        assert!(parse_order_status(Trading212OrderStatus::Unknown).is_err());
    }

    #[rstest]
    fn test_unrecognized_status_string_deserializes_to_unknown() {
        let json = PENDING_ORDER.replace("PARTIALLY_FILLED", "SOMETHING_NEW");
        let order: Order = serde_json::from_str(&json).unwrap();

        assert_eq!(order.status, Trading212OrderStatus::Unknown);
    }

    #[rstest]
    fn test_value_sized_order_is_rejected(instrument: InstrumentAny) {
        let json = PENDING_ORDER.replace("\"quantity\": -10.5,", "\"value\": 100,");
        let order: Order = serde_json::from_str(&json).unwrap();

        assert!(
            parse_order_status_report(&order, &instrument, account_id(), UnixNanos::from(9))
                .is_err()
        );
    }

    #[rstest]
    fn test_fill_report_sums_charges_in_wallet_currency(instrument: InstrumentAny) {
        let page: Page<HistoricalOrder> = serde_json::from_str(HISTORY_PAGE).unwrap();
        let fill = parse_fill_report(
            &page.items[0],
            &instrument,
            account_id(),
            UnixNanos::from(9),
        )
        .unwrap()
        .unwrap();

        assert_eq!(fill.venue_order_id.as_str(), "42");
        assert_eq!(fill.trade_id.as_str(), "777");
        assert_eq!(fill.order_side, OrderSide::Buy);
        assert_eq!(fill.last_qty.as_decimal(), dec!(2));
        assert_eq!(fill.last_px.as_decimal(), dec!(151.3125));
        assert_eq!(fill.commission.as_decimal(), dec!(0.75));
        assert_eq!(fill.commission.currency.code.as_str(), "GBP");
    }

    #[rstest]
    fn test_unfilled_historical_order_has_no_fill_report(instrument: InstrumentAny) {
        let page: Page<HistoricalOrder> = serde_json::from_str(HISTORY_PAGE).unwrap();

        assert!(
            parse_fill_report(
                &page.items[1],
                &instrument,
                account_id(),
                UnixNanos::from(9)
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(
            page.next_page_path.as_deref(),
            Some("/api/v0/equity/history/orders?limit=50&cursor=1706745600000")
        );
    }

    #[rstest]
    fn test_non_trade_fill_is_skipped(instrument: InstrumentAny) {
        let json = HISTORY_PAGE.replace("\"type\": \"TRADE\"", "\"type\": \"STOCK_SPLIT\"");
        let page: Page<HistoricalOrder> = serde_json::from_str(&json).unwrap();

        assert!(
            parse_fill_report(
                &page.items[0],
                &instrument,
                account_id(),
                UnixNanos::from(9)
            )
            .unwrap()
            .is_none()
        );
    }

    #[rstest]
    fn test_mixed_currency_charges_are_an_error(instrument: InstrumentAny) {
        let json = HISTORY_PAGE.replacen("\"currency\": \"GBP\"}", "\"currency\": \"USD\"}", 1);
        let page: Page<HistoricalOrder> = serde_json::from_str(&json).unwrap();

        assert!(
            parse_fill_report(
                &page.items[0],
                &instrument,
                account_id(),
                UnixNanos::from(9)
            )
            .is_err()
        );
    }

    #[rstest]
    fn test_position_report(instrument: InstrumentAny) {
        let position: Position = serde_json::from_str(
            r#"{"instrument":{"ticker":"AAPL_US_EQ","currency":"USD"},"quantity":3.5,
                "averagePricePaid":148.1234,"currentPrice":151,"createdAt":"2024-01-01T00:00:00Z",
                "quantityAvailableForTrading":3.5,"quantityInPies":0}"#,
        )
        .unwrap();
        let report =
            parse_position_status_report(&position, &instrument, account_id(), UnixNanos::from(9))
                .unwrap();

        assert_eq!(report.position_side, PositionSide::Long);
        assert_eq!(report.quantity.as_decimal(), dec!(3.5));
        assert_eq!(report.avg_px_open, Some(dec!(148.1234)));
    }

    #[rstest]
    fn test_account_balance_locks_reserved_cash() {
        let summary: AccountSummary = serde_json::from_str(
            r#"{"id":1,"currency":"GBP","totalValue":1500.5,
                "cash":{"availableToTrade":900.25,"reservedForOrders":100.5,"inPies":0}}"#,
        )
        .unwrap();
        let balance = parse_account_balance(&summary).unwrap();

        assert_eq!(balance.total.as_decimal(), dec!(1000.75));
        assert_eq!(balance.locked.as_decimal(), dec!(100.5));
        assert_eq!(balance.free.as_decimal(), dec!(900.25));
    }
}
