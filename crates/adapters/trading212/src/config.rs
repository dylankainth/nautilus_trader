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

//! Configuration for the Trading 212 adapter.

use nautilus_common::config::{ConfigError, ConfigResult, check_unique_values};
use nautilus_core::string::secret::SecretString;
use nautilus_model::identifiers::{AccountId, InstrumentId};
use serde::{Deserialize, Serialize};

use crate::common::{consts::TRADING212_VENUE, enums::Trading212Environment};

/// Smallest permitted polling interval. The pending orders endpoint allows one request per five
/// seconds, so a shorter interval only queues behind the client's own rate limiter.
pub const MIN_POLL_INTERVAL_SECS: u64 = 5;

/// Configuration for the Trading 212 execution client.
///
/// Credentials resolve from `api_key` and `api_secret` first, then from the environment
/// variables for the selected environment: `TRADING212_DEMO_API_KEY` and
/// `TRADING212_DEMO_API_SECRET` for [`Trading212Environment::Demo`], or `TRADING212_API_KEY` and
/// `TRADING212_API_SECRET` for [`Trading212Environment::Live`].
///
/// The environment defaults to demo, so a default configuration never trades real funds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
#[serde(default, deny_unknown_fields)]
pub struct Trading212ExecutionClientConfig {
    /// API key.
    pub api_key: Option<SecretString>,
    /// API secret.
    pub api_secret: Option<SecretString>,
    /// Target environment.
    #[builder(default)]
    pub environment: Trading212Environment,
    /// Account ID to report under, for example `TRADING212-001`.
    #[builder(default = AccountId::from("TRADING212-001"))]
    pub account_id: AccountId,
    /// Optional REST base URL override, including the `/api/v0` prefix.
    pub base_url_http: Option<String>,
    /// Optional HTTP/HTTPS proxy URL.
    pub proxy_url: Option<SecretString>,
    /// Positive HTTP request timeout in seconds.
    #[builder(default = 30)]
    pub http_timeout_secs: u64,
    /// Seconds between polls of pending orders and fills. At least
    /// [`MIN_POLL_INTERVAL_SECS`].
    #[builder(default = MIN_POLL_INTERVAL_SECS)]
    pub poll_interval_secs: u64,
    /// Maximum retry attempts for read requests. Order placement is never retried.
    #[builder(default = 3)]
    pub max_retries: u32,
    /// Decimal places for prices. The venue publishes no tick size, so this bounds the prices
    /// Nautilus will accept; the venue remains the final validator.
    #[builder(default = 4)]
    pub price_precision: u8,
    /// Decimal places for quantities. Fractional shares are supported.
    #[builder(default = 8)]
    pub size_precision: u8,
    /// Allow market orders to execute outside regular trading hours.
    #[builder(default)]
    pub extended_hours: bool,
    /// Load only these instruments. Empty loads every supported instrument.
    #[builder(default)]
    pub instrument_ids: Vec<InstrumentId>,
}

impl Default for Trading212ExecutionClientConfig {
    fn default() -> Self {
        Self::builder().build()
    }
}

impl Trading212ExecutionClientConfig {
    /// Returns the REST base URL, with an explicit override taking precedence.
    #[must_use]
    pub fn http_url(&self) -> &str {
        self.base_url_http
            .as_deref()
            .unwrap_or_else(|| self.environment.http_url())
    }

    /// Validates the configuration.
    ///
    /// # Errors
    ///
    /// Returns an error if a value is out of range, an instrument ID is not a Trading 212
    /// instrument, or instrument IDs repeat.
    pub fn validate(&self) -> ConfigResult<()> {
        if self.http_timeout_secs == 0 {
            return Err(ConfigError::invalid_value(
                "http_timeout_secs",
                "must be positive",
            ));
        }

        if self.poll_interval_secs < MIN_POLL_INTERVAL_SECS {
            return Err(ConfigError::invalid_value(
                "poll_interval_secs",
                "must be at least 5, the pending orders endpoint rate limit",
            ));
        }

        if self.price_precision > 8 {
            return Err(ConfigError::invalid_value(
                "price_precision",
                "must be at most 8",
            ));
        }

        if self.size_precision > 8 {
            return Err(ConfigError::invalid_value(
                "size_precision",
                "must be at most 8",
            ));
        }

        if self
            .instrument_ids
            .iter()
            .any(|id| id.venue != *TRADING212_VENUE)
        {
            return Err(ConfigError::invalid_value(
                "instrument_ids",
                "must all use the TRADING212 venue",
            ));
        }

        check_unique_values("instrument_ids", &self.instrument_ids)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    fn test_default_targets_demo() {
        let config = Trading212ExecutionClientConfig::default();

        assert_eq!(config.environment, Trading212Environment::Demo);
        assert_eq!(config.http_url(), "https://demo.trading212.com/api/v0");
        config.validate().unwrap();
    }

    #[rstest]
    fn test_live_environment_url() {
        let config = Trading212ExecutionClientConfig::builder()
            .environment(Trading212Environment::Live)
            .build();

        assert_eq!(config.http_url(), "https://live.trading212.com/api/v0");
    }

    #[rstest]
    fn test_url_override_wins() {
        let config = Trading212ExecutionClientConfig::builder()
            .base_url_http("http://127.0.0.1:9/api/v0".to_string())
            .build();

        assert_eq!(config.http_url(), "http://127.0.0.1:9/api/v0");
    }

    #[rstest]
    fn test_poll_interval_below_rate_limit_is_rejected() {
        let config = Trading212ExecutionClientConfig::builder()
            .poll_interval_secs(4)
            .build();

        assert!(config.validate().is_err());
    }

    #[rstest]
    fn test_wrong_venue_and_duplicates_are_rejected() {
        let wrong_venue = Trading212ExecutionClientConfig::builder()
            .instrument_ids(vec![InstrumentId::from("AAPL.NASDAQ")])
            .build();
        assert!(wrong_venue.validate().is_err());

        let duplicate = Trading212ExecutionClientConfig::builder()
            .instrument_ids(vec![
                InstrumentId::from("AAPL_US_EQ.TRADING212"),
                InstrumentId::from("AAPL_US_EQ.TRADING212"),
            ])
            .build();
        assert!(duplicate.validate().is_err());
    }

    #[rstest]
    #[case(0, 4, 8)]
    fn test_zero_timeout_is_rejected(#[case] timeout: u64, #[case] _p: u8, #[case] _s: u8) {
        let config = Trading212ExecutionClientConfig::builder()
            .http_timeout_secs(timeout)
            .build();

        assert!(config.validate().is_err());
    }

    #[rstest]
    fn test_unknown_fields_are_rejected() {
        let result: Result<Trading212ExecutionClientConfig, _> =
            serde_json::from_str(r#"{"enviroment":"live"}"#);

        assert!(result.is_err());
    }
}
