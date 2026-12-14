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

//! Error types for the Trading 212 HTTP client.

use std::time::Duration;

use nautilus_network::{http::HttpClientError, retry::RetryError};
use thiserror::Error;

/// Result alias for Trading 212 HTTP operations.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned by the Trading 212 HTTP client.
#[derive(Debug, Error)]
pub enum Error {
    /// The request was rejected before leaving the client.
    #[error("validation error: {0}")]
    Validation(String),
    /// The transport failed. For a write, the venue may or may not have processed the request.
    #[error("transport error: {0}")]
    Transport(String),
    /// The venue returned a non-success status code.
    #[error("HTTP {status}: {message}")]
    Status {
        /// HTTP status code.
        status: u16,
        /// Response body, truncated.
        message: String,
        /// Delay requested by the venue, when present.
        retry_after: Option<Duration>,
    },
    /// A response body could not be decoded.
    #[error("failed to decode response: {0}")]
    Decode(String),
    /// The retry budget ended the operation.
    #[error("retry budget exhausted: {0}")]
    Retry(String),
}

impl Error {
    /// Returns whether repeating an idempotent request could succeed.
    ///
    /// Callers must never apply this to order placement: the venue documents placement as not
    /// idempotent, so a repeated request may create a duplicate order.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) => true,
            Self::Status { status, .. } => matches!(*status, 408 | 429 | 500..=599),
            Self::Validation(_) | Self::Decode(_) | Self::Retry(_) => false,
        }
    }

    /// Returns the minimum delay the venue asked for before the next attempt.
    #[must_use]
    pub const fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Status { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// Returns the HTTP status code when the venue answered.
    #[must_use]
    pub const fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl From<HttpClientError> for Error {
    fn from(value: HttpClientError) -> Self {
        Self::Transport(value.to_string())
    }
}

impl From<RetryError> for Error {
    fn from(value: RetryError) -> Self {
        Self::Retry(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(408, true)]
    #[case(429, true)]
    #[case(500, true)]
    #[case(503, true)]
    #[case(400, false)]
    #[case(401, false)]
    #[case(403, false)]
    #[case(404, false)]
    fn test_status_retryability(#[case] status: u16, #[case] expected: bool) {
        let error = Error::Status {
            status,
            message: String::new(),
            retry_after: None,
        };
        assert_eq!(error.is_retryable(), expected);
    }

    #[rstest]
    fn test_transport_is_retryable_but_validation_is_not() {
        assert!(Error::Transport("reset".into()).is_retryable());
        assert!(!Error::Validation("bad".into()).is_retryable());
        assert!(!Error::Decode("bad".into()).is_retryable());
    }
}
