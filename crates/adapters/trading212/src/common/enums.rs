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

//! Enumerations mirroring the Trading 212 public API.

use serde::{Deserialize, Serialize};

/// Trading 212 API environment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trading212Environment {
    /// Paper trading (demo) environment.
    #[default]
    Demo,
    /// Live trading environment, executing with real funds.
    Live,
}

impl Trading212Environment {
    /// Returns the REST base URL for this environment.
    #[must_use]
    pub const fn http_url(self) -> &'static str {
        match self {
            Self::Demo => super::consts::DEMO_HTTP_URL,
            Self::Live => super::consts::LIVE_HTTP_URL,
        }
    }

    /// Returns the `(key, secret)` environment variable names for this environment.
    #[must_use]
    pub const fn credential_env_vars(self) -> (&'static str, &'static str) {
        match self {
            Self::Demo => (
                super::consts::API_KEY_ENV_DEMO,
                super::consts::API_SECRET_ENV_DEMO,
            ),
            Self::Live => (
                super::consts::API_KEY_ENV_LIVE,
                super::consts::API_SECRET_ENV_LIVE,
            ),
        }
    }
}

/// Order side as reported by the venue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Trading212Side {
    /// Buy.
    Buy,
    /// Sell.
    Sell,
}

/// Order type as reported by the venue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Trading212OrderType {
    /// Market order.
    Market,
    /// Limit order.
    Limit,
    /// Stop (market) order.
    Stop,
    /// Stop-limit order.
    StopLimit,
    /// A type this adapter does not recognize.
    #[serde(other)]
    Unknown,
}

/// Order lifecycle status as reported by the venue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Trading212OrderStatus {
    /// Created locally, not yet sent.
    Local,
    /// Sent, awaiting confirmation.
    Unconfirmed,
    /// Confirmed by the venue.
    Confirmed,
    /// Working at the venue.
    New,
    /// Cancellation requested.
    Cancelling,
    /// Canceled.
    Cancelled,
    /// Partially filled.
    PartiallyFilled,
    /// Fully filled.
    Filled,
    /// Rejected.
    Rejected,
    /// Replacement requested.
    Replacing,
    /// Replaced.
    Replaced,
    /// A status this adapter does not recognize.
    #[serde(other)]
    Unknown,
}

/// Time validity of an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Trading212TimeValidity {
    /// Valid until the end of the trading day.
    Day,
    /// Valid until canceled.
    GoodTillCancel,
}

/// Order sizing strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Trading212OrderStrategy {
    /// Sized by share quantity.
    Quantity,
    /// Sized by monetary value; not placeable through the API.
    Value,
    /// A strategy this adapter does not recognize.
    #[serde(other)]
    Unknown,
}

/// Instrument type as reported by the instrument metadata endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Trading212InstrumentType {
    /// Cryptocurrency.
    Cryptocurrency,
    /// Exchange-traded fund.
    Etf,
    /// Foreign exchange.
    Forex,
    /// Futures contract.
    Futures,
    /// Index.
    Index,
    /// Stock.
    Stock,
    /// Warrant.
    Warrant,
    /// Crypto.
    Crypto,
    /// Contingent value right.
    Cvr,
    /// Corporate action.
    Corpact,
    /// A type this adapter does not recognize.
    #[serde(other)]
    Unknown,
}
