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

//! Typed request and response models for the Trading 212 public API.
//!
//! Numeric fields use exact decimal parsing. Timestamps stay as the venue's ISO 8601 strings and
//! are converted at the parsing boundary.

use nautilus_core::serialization::decimal;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::common::enums::{
    Trading212InstrumentType, Trading212OrderStatus, Trading212OrderStrategy, Trading212OrderType,
    Trading212Side, Trading212TimeValidity,
};

/// Instrument reference embedded in orders and positions.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstrumentRef {
    /// Unique ticker, for example `AAPL_US_EQ`.
    pub ticker: String,
    /// Instrument name.
    #[serde(default)]
    pub name: Option<String>,
    /// ISIN.
    #[serde(default)]
    pub isin: Option<String>,
    /// Instrument currency in ISO 4217 format.
    #[serde(default)]
    pub currency: Option<String>,
}

/// An order, pending or historical.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    /// System-generated order identifier.
    pub id: i64,
    /// Instrument ticker.
    #[serde(default)]
    pub ticker: Option<String>,
    /// Instrument details.
    #[serde(default)]
    pub instrument: Option<InstrumentRef>,
    /// Order type.
    #[serde(rename = "type")]
    pub order_type: Trading212OrderType,
    /// Order side.
    pub side: Trading212Side,
    /// Lifecycle status.
    pub status: Trading212OrderStatus,
    /// Sizing strategy.
    #[serde(default)]
    pub strategy: Option<Trading212OrderStrategy>,
    /// Total quantity requested (quantity orders).
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub quantity: Option<Decimal>,
    /// Quantity executed so far.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub filled_quantity: Option<Decimal>,
    /// Monetary value executed so far (value orders).
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub filled_value: Option<Decimal>,
    /// Order value (value orders).
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub value: Option<Decimal>,
    /// Limit price for `LIMIT` and `STOP_LIMIT` orders.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub limit_price: Option<Decimal>,
    /// Stop price for `STOP` and `STOP_LIMIT` orders.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub stop_price: Option<Decimal>,
    /// Time validity.
    #[serde(default)]
    pub time_in_force: Option<Trading212TimeValidity>,
    /// Whether the order may execute outside regular hours.
    #[serde(default)]
    pub extended_hours: Option<bool>,
    /// Order currency in ISO 4217 format.
    #[serde(default)]
    pub currency: Option<String>,
    /// Creation time, ISO 8601.
    pub created_at: String,
    /// Origin of the order, for example `API`.
    #[serde(default)]
    pub initiated_from: Option<String>,
}

impl Order {
    /// Returns the instrument ticker from whichever field the venue populated.
    #[must_use]
    pub fn ticker(&self) -> Option<&str> {
        self.ticker
            .as_deref()
            .or_else(|| self.instrument.as_ref().map(|i| i.ticker.as_str()))
    }
}

/// Tax or fee charged against a fill.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tax {
    /// Fee or tax name, for example `STAMP_DUTY`.
    pub name: String,
    /// Amount charged.
    #[serde(deserialize_with = "decimal::deserialize_json")]
    pub quantity: Decimal,
    /// Currency of the amount.
    pub currency: String,
    /// Time charged, ISO 8601.
    #[serde(default)]
    pub charged_at: Option<String>,
}

/// Account-currency impact of a fill.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FillWalletImpact {
    /// Wallet currency.
    pub currency: String,
    /// Net value after fees.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub net_value: Option<Decimal>,
    /// Realised profit and loss.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub realised_profit_loss: Option<Decimal>,
    /// Foreign exchange rate applied.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub fx_rate: Option<Decimal>,
    /// Taxes and fees charged.
    #[serde(default)]
    pub taxes: Vec<Tax>,
}

/// A single execution.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fill {
    /// Fill identifier.
    pub id: i64,
    /// Executed quantity.
    #[serde(deserialize_with = "decimal::deserialize_json")]
    pub quantity: Decimal,
    /// Execution price in instrument currency.
    #[serde(deserialize_with = "decimal::deserialize_json")]
    pub price: Decimal,
    /// Execution time, ISO 8601.
    pub filled_at: String,
    /// Fill type, for example `TRADE`.
    #[serde(rename = "type", default)]
    pub fill_type: Option<String>,
    /// Trading method, for example `TOTV` or `OTC`.
    #[serde(default)]
    pub trading_method: Option<String>,
    /// Account-currency impact.
    #[serde(default)]
    pub wallet_impact: Option<FillWalletImpact>,
}

/// A historical order with its executing fill.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoricalOrder {
    /// The order.
    pub order: Order,
    /// The fill, absent for orders that never executed.
    #[serde(default)]
    pub fill: Option<Fill>,
}

/// A cursor-paginated page.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    /// Items in this page.
    pub items: Vec<T>,
    /// Path of the next page, or `None` at the end.
    #[serde(default)]
    pub next_page_path: Option<String>,
}

/// Wallet-currency valuation of a position.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionWalletImpact {
    /// Wallet currency.
    pub currency: String,
    /// Current market value.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub current_value: Option<Decimal>,
    /// Total cost.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub total_cost: Option<Decimal>,
    /// Unrealised profit and loss.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub unrealized_profit_loss: Option<Decimal>,
}

/// An open position.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    /// Instrument details.
    pub instrument: InstrumentRef,
    /// Total quantity owned.
    #[serde(deserialize_with = "decimal::deserialize_json")]
    pub quantity: Decimal,
    /// Quantity available for trading.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub quantity_available_for_trading: Option<Decimal>,
    /// Quantity held in pies.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub quantity_in_pies: Option<Decimal>,
    /// Average price paid per share in instrument currency.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub average_price_paid: Option<Decimal>,
    /// Current price per share in instrument currency.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub current_price: Option<Decimal>,
    /// Position open time, ISO 8601.
    #[serde(default)]
    pub created_at: Option<String>,
    /// Wallet-currency valuation.
    #[serde(default)]
    pub wallet_impact: Option<PositionWalletImpact>,
}

/// Cash breakdown.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cash {
    /// Funds available for investing.
    #[serde(deserialize_with = "decimal::deserialize_json")]
    pub available_to_trade: Decimal,
    /// Cash reserved for pending orders.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub reserved_for_orders: Option<Decimal>,
    /// Cash inside pies that is not yet invested.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub in_pies: Option<Decimal>,
}

/// Account summary.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    /// Primary trading account number.
    pub id: i64,
    /// Primary account currency in ISO 4217 format.
    pub currency: String,
    /// Cash breakdown.
    pub cash: Cash,
    /// Total account value.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub total_value: Option<Decimal>,
}

/// A tradable instrument.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradableInstrument {
    /// Unique ticker.
    pub ticker: String,
    /// Instrument type.
    #[serde(rename = "type")]
    pub instrument_type: Trading212InstrumentType,
    /// Currency in ISO 4217 format.
    pub currency_code: String,
    /// ISIN.
    #[serde(default)]
    pub isin: Option<String>,
    /// Full name.
    #[serde(default)]
    pub name: Option<String>,
    /// Short name.
    #[serde(default)]
    pub short_name: Option<String>,
    /// Whether extended hours trading is available.
    #[serde(default)]
    pub extended_hours: Option<bool>,
    /// Maximum open quantity.
    #[serde(default, deserialize_with = "decimal::deserialize_optional_json")]
    pub max_open_quantity: Option<Decimal>,
    /// Date added to the platform, ISO 8601.
    #[serde(default)]
    pub added_on: Option<String>,
    /// Working schedule identifier, see the exchanges endpoint.
    #[serde(default)]
    pub working_schedule_id: Option<i64>,
}

/// Request body for a market order. A negative quantity sells.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketRequest {
    /// Instrument ticker.
    pub ticker: String,
    /// Signed quantity.
    #[serde(serialize_with = "decimal::serialize")]
    pub quantity: Decimal,
    /// Allow execution outside regular hours.
    pub extended_hours: bool,
}

/// Request body for a limit order. A negative quantity sells.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitRequest {
    /// Instrument ticker.
    pub ticker: String,
    /// Signed quantity.
    #[serde(serialize_with = "decimal::serialize")]
    pub quantity: Decimal,
    /// Limit price.
    #[serde(serialize_with = "decimal::serialize")]
    pub limit_price: Decimal,
    /// Time validity.
    pub time_validity: Trading212TimeValidity,
}

/// Request body for a stop order. A negative quantity sells.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopRequest {
    /// Instrument ticker.
    pub ticker: String,
    /// Signed quantity.
    #[serde(serialize_with = "decimal::serialize")]
    pub quantity: Decimal,
    /// Stop price.
    #[serde(serialize_with = "decimal::serialize")]
    pub stop_price: Decimal,
    /// Time validity.
    pub time_validity: Trading212TimeValidity,
}

/// Request body for a stop-limit order. A negative quantity sells.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopLimitRequest {
    /// Instrument ticker.
    pub ticker: String,
    /// Signed quantity.
    #[serde(serialize_with = "decimal::serialize")]
    pub quantity: Decimal,
    /// Stop price.
    #[serde(serialize_with = "decimal::serialize")]
    pub stop_price: Decimal,
    /// Limit price.
    #[serde(serialize_with = "decimal::serialize")]
    pub limit_price: Decimal,
    /// Time validity.
    pub time_validity: Trading212TimeValidity,
}
