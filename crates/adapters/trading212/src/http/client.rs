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

//! Authenticated REST client for the Trading 212 public API.
//!
//! Reads retry on transient failures within a bounded budget. Order placement and cancellation
//! make exactly one attempt: the venue documents placement as not idempotent, so a repeated
//! request can create a duplicate order. Callers receive the raw outcome and decide how to
//! reconcile an unknown result.

use std::{collections::HashMap, num::NonZeroU32, time::Duration};

use nautilus_network::{
    http::{HttpClient, HttpRedirectPolicy, Method, RETRY_AFTER, Url, parse_retry_after},
    ratelimiter::quota::Quota,
    retry::{RetryConfig, RetryManager},
};
use serde::{Serialize, de::DeserializeOwned};

use super::{
    error::{Error, Result},
    models::{
        AccountSummary, HistoricalOrder, LimitRequest, MarketRequest, Order, Page, Position,
        StopLimitRequest, StopRequest, TradableInstrument,
    },
};
use crate::common::{consts::MAX_PAGE_LIMIT, credential::Credential};

const API_PREFIX: &str = "/api/v0";
const ERROR_BODY_LIMIT: usize = 512;

/// Per-endpoint quota keys, mirroring the limits published for each endpoint.
mod quota_key {
    pub(super) const ACCOUNT_SUMMARY: &str = "account_summary";
    pub(super) const POSITIONS: &str = "positions";
    pub(super) const PENDING_ORDERS: &str = "pending_orders";
    pub(super) const ORDER_BY_ID: &str = "order_by_id";
    pub(super) const MARKET_ORDER: &str = "market_order";
    pub(super) const SLOW_ORDER: &str = "slow_order";
    pub(super) const CANCEL_ORDER: &str = "cancel_order";
    pub(super) const INSTRUMENTS: &str = "instruments";
    pub(super) const HISTORY_ORDERS: &str = "history_orders";
}

fn quotas() -> Vec<(String, Quota)> {
    let every = |secs: u64| Quota::with_period(Duration::from_secs(secs)).expect("non-zero period");
    let per_minute = |n: u32| Quota::per_minute(NonZeroU32::new(n).expect("non-zero burst"));

    vec![
        (quota_key::ACCOUNT_SUMMARY.into(), every(5)),
        (quota_key::POSITIONS.into(), every(1)),
        (quota_key::PENDING_ORDERS.into(), every(5)),
        (quota_key::ORDER_BY_ID.into(), every(1)),
        (quota_key::MARKET_ORDER.into(), per_minute(50)),
        // Limit, stop, and stop-limit orders share a 1 request / 2s limit
        (quota_key::SLOW_ORDER.into(), every(2)),
        (quota_key::CANCEL_ORDER.into(), per_minute(50)),
        (quota_key::INSTRUMENTS.into(), every(50)),
        (quota_key::HISTORY_ORDERS.into(), per_minute(20)),
    ]
}

/// REST client for the Trading 212 public API.
#[derive(Debug, Clone)]
pub struct Trading212HttpClient {
    client: HttpClient,
    origin: String,
    timeout_secs: u64,
    retry_config: RetryConfig,
}

impl Trading212HttpClient {
    /// Creates a client for `base_url`, for example `https://demo.trading212.com/api/v0`.
    ///
    /// Plain HTTP is accepted only for loopback hosts, so test servers can stand in for the venue.
    ///
    /// # Errors
    ///
    /// Returns an error if the URL, proxy, timeout, or retry budget is invalid.
    pub fn new(
        credential: &Credential,
        base_url: &str,
        timeout_secs: u64,
        proxy_url: Option<String>,
        retry_config: RetryConfig,
    ) -> Result<Self> {
        let origin = validate_base_url(base_url)?;

        if timeout_secs == 0 {
            return Err(Error::Validation("timeout_secs must be positive".into()));
        }

        if retry_config.max_elapsed_ms.is_none_or(|ms| ms == 0) {
            return Err(Error::Validation(
                "retry max_elapsed_ms must be set and positive".into(),
            ));
        }

        let headers = HashMap::from([
            (
                "Authorization".to_string(),
                credential.authorization_header().expose_secret().to_owned(),
            ),
            ("Accept".to_string(), "application/json".to_string()),
        ]);

        let client = HttpClient::builder()
            .headers(headers)
            .header_keys(vec!["retry-after".into()])
            .keyed_quotas(quotas())
            .redirect_policy(HttpRedirectPolicy::Reject)
            .use_system_proxy(false)
            .maybe_proxy_url(proxy_url)
            .build()?;

        Ok(Self {
            client,
            origin,
            timeout_secs,
            retry_config,
        })
    }

    /// Fetches the account summary.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the response cannot be decoded.
    pub async fn get_account_summary(&self) -> Result<AccountSummary> {
        self.get_json("/equity/account/summary", &[], quota_key::ACCOUNT_SUMMARY)
            .await
    }

    /// Fetches open positions, optionally restricted to one ticker.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the response cannot be decoded.
    pub async fn get_positions(&self, ticker: Option<&str>) -> Result<Vec<Position>> {
        let query: Vec<(&str, String)> = ticker
            .map(|t| ("ticker", t.to_owned()))
            .into_iter()
            .collect();
        self.get_json("/equity/positions", &query, quota_key::POSITIONS)
            .await
    }

    /// Fetches all pending orders.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the response cannot be decoded.
    pub async fn get_pending_orders(&self) -> Result<Vec<Order>> {
        self.get_json("/equity/orders", &[], quota_key::PENDING_ORDERS)
            .await
    }

    /// Fetches one pending order. Returns `None` when the venue reports it as not found, which
    /// includes orders that have already left the pending state.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the response cannot be decoded.
    pub async fn get_order(&self, id: i64) -> Result<Option<Order>> {
        match self
            .get_json(&format!("/equity/orders/{id}"), &[], quota_key::ORDER_BY_ID)
            .await
        {
            Ok(order) => Ok(Some(order)),
            Err(e) if e.status() == Some(404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Fetches tradable instruments.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the response cannot be decoded.
    pub async fn get_instruments(&self) -> Result<Vec<TradableInstrument>> {
        self.get_json("/equity/metadata/instruments", &[], quota_key::INSTRUMENTS)
            .await
    }

    /// Fetches historical orders, newest first, following `nextPagePath` until the venue reports
    /// the end or `max_items` have been collected.
    ///
    /// # Errors
    ///
    /// Returns an error if any page request fails or cannot be decoded, or if the venue returns a
    /// pagination path outside the API prefix.
    pub async fn get_historical_orders(
        &self,
        ticker: Option<&str>,
        max_items: usize,
    ) -> Result<Vec<HistoricalOrder>> {
        let mut items: Vec<HistoricalOrder> = Vec::new();
        let mut query = vec![("limit", MAX_PAGE_LIMIT.to_string())];

        if let Some(ticker) = ticker {
            query.push(("ticker", ticker.to_owned()));
        }

        let mut page: Page<HistoricalOrder> = self
            .get_json("/equity/history/orders", &query, quota_key::HISTORY_ORDERS)
            .await?;

        loop {
            items.extend(page.items);

            if items.len() >= max_items {
                items.truncate(max_items);
                break;
            }

            let Some(next) = page.next_page_path else {
                break;
            };

            if !next.starts_with(&format!("{API_PREFIX}/")) {
                return Err(Error::Decode(format!(
                    "unexpected pagination path outside {API_PREFIX}"
                )));
            }

            let url = format!("{}{}", self.origin, next);
            page = self
                .send_with_retry(Method::GET, url, None, quota_key::HISTORY_ORDERS)
                .await?;
        }

        Ok(items)
    }

    /// Places a market order. Makes exactly one attempt.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails. A transport error means the outcome is unknown.
    pub async fn place_market_order(&self, request: &MarketRequest) -> Result<Order> {
        self.post_order("/equity/orders/market", request, quota_key::MARKET_ORDER)
            .await
    }

    /// Places a limit order. Makes exactly one attempt.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails. A transport error means the outcome is unknown.
    pub async fn place_limit_order(&self, request: &LimitRequest) -> Result<Order> {
        self.post_order("/equity/orders/limit", request, quota_key::SLOW_ORDER)
            .await
    }

    /// Places a stop order. Makes exactly one attempt.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails. A transport error means the outcome is unknown.
    pub async fn place_stop_order(&self, request: &StopRequest) -> Result<Order> {
        self.post_order("/equity/orders/stop", request, quota_key::SLOW_ORDER)
            .await
    }

    /// Places a stop-limit order. Makes exactly one attempt.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails. A transport error means the outcome is unknown.
    pub async fn place_stop_limit_order(&self, request: &StopLimitRequest) -> Result<Order> {
        self.post_order("/equity/orders/stop_limit", request, quota_key::SLOW_ORDER)
            .await
    }

    /// Requests cancellation of a pending order. Makes exactly one attempt.
    ///
    /// A success only means the venue accepted the request; the order may still fill.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails.
    pub async fn cancel_order(&self, id: i64) -> Result<()> {
        let url = format!("{}{API_PREFIX}/equity/orders/{id}", self.origin);
        self.send(Method::DELETE, url, None, None, quota_key::CANCEL_ORDER)
            .await
            .map(|_| ())
    }

    async fn post_order<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        key: &'static str,
    ) -> Result<T> {
        let body = serde_json::to_vec(body)
            .map_err(|e| Error::Validation(format!("failed to encode order request: {e}")))?;
        let url = format!("{}{API_PREFIX}{path}", self.origin);
        let bytes = self.send(Method::POST, url, None, Some(body), key).await?;
        decode(&bytes)
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        key: &'static str,
    ) -> Result<T> {
        let params = (!query.is_empty()).then(|| {
            query
                .iter()
                .map(|(k, v)| ((*k).to_owned(), vec![v.clone()]))
                .collect::<HashMap<_, _>>()
        });
        let url = format!("{}{API_PREFIX}{path}", self.origin);
        self.send_with_retry(Method::GET, url, params, key).await
    }

    async fn send_with_retry<T: DeserializeOwned>(
        &self,
        method: Method,
        url: String,
        params: Option<HashMap<String, Vec<String>>>,
        key: &'static str,
    ) -> Result<T> {
        let manager = RetryManager::new(self.retry_config.clone());
        let retry_delay = |e: &Error| e.retry_after();

        let bytes = manager
            .invocation(
                key,
                || self.send(method.clone(), url.clone(), params.clone(), None, key),
                Error::is_retryable,
                Error::from,
            )
            .retry_delay(&retry_delay)
            .execute()
            .await?;

        decode(&bytes)
    }

    async fn send(
        &self,
        method: Method,
        url: String,
        params: Option<HashMap<String, Vec<String>>>,
        body: Option<Vec<u8>>,
        key: &'static str,
    ) -> Result<Vec<u8>> {
        let headers = body
            .as_ref()
            .map(|_| HashMap::from([("Content-Type".to_string(), "application/json".to_string())]));

        let response = self
            .client
            .request(
                method,
                url,
                params.as_ref(),
                headers,
                body,
                Some(self.timeout_secs),
                Some(vec![key.to_owned()]),
            )
            .await?;

        if response.status.is_success() {
            return Ok(response.body.to_vec());
        }

        let retry_after = response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(RETRY_AFTER.as_str()))
            .and_then(|(_, value)| parse_retry_after(value, jiff_now()));

        let mut message = String::from_utf8_lossy(&response.body).into_owned();
        message.truncate(message.floor_char_boundary(ERROR_BODY_LIMIT));

        Err(Error::Status {
            status: response.status.as_u16(),
            message,
            retry_after,
        })
    }
}

fn jiff_now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|e| Error::Decode(e.to_string()))
}

/// Validates `base_url` and returns its origin (scheme, host, and port).
fn validate_base_url(base_url: &str) -> Result<String> {
    let url =
        Url::parse(base_url).map_err(|e| Error::Validation(format!("invalid base URL: {e}")))?;

    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Validation(
            "base URL must not contain credentials, query, or fragment".into(),
        ));
    }

    if url.path().trim_end_matches('/') != API_PREFIX {
        return Err(Error::Validation(format!(
            "base URL path must be {API_PREFIX}"
        )));
    }

    let host = url
        .host_str()
        .ok_or_else(|| Error::Validation("base URL has no host".into()))?;

    match url.scheme() {
        "https" => {}
        "http" if matches!(host, "127.0.0.1" | "localhost" | "[::1]") => {}
        _ => {
            return Err(Error::Validation(
                "base URL must use HTTPS unless it targets a loopback host".into(),
            ));
        }
    }

    Ok(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("https://demo.trading212.com/api/v0", "https://demo.trading212.com")]
    #[case("https://live.trading212.com/api/v0/", "https://live.trading212.com")]
    #[case("http://127.0.0.1:8080/api/v0", "http://127.0.0.1:8080")]
    fn test_valid_base_urls(#[case] input: &str, #[case] origin: &str) {
        assert_eq!(validate_base_url(input).unwrap(), origin);
    }

    #[rstest]
    #[case("http://demo.trading212.com/api/v0")]
    #[case("https://demo.trading212.com/api/v1")]
    #[case("https://demo.trading212.com")]
    #[case("https://user:pw@demo.trading212.com/api/v0")]
    #[case("https://demo.trading212.com/api/v0?x=1")]
    #[case("not a url")]
    fn test_invalid_base_urls(#[case] input: &str) {
        assert!(validate_base_url(input).is_err());
    }
}
