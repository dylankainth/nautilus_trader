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

//! Constants for the Trading 212 adapter.

use std::sync::LazyLock;

use nautilus_model::identifiers::Venue;

/// Adapter and venue name.
pub const TRADING212: &str = "TRADING212";

/// Venue identifier for all Trading 212 instruments.
pub static TRADING212_VENUE: LazyLock<Venue> = LazyLock::new(|| Venue::new(TRADING212));

/// Paper trading REST base URL, including the version prefix.
pub const DEMO_HTTP_URL: &str = "https://demo.trading212.com/api/v0";

/// Live trading REST base URL, including the version prefix.
pub const LIVE_HTTP_URL: &str = "https://live.trading212.com/api/v0";

/// Environment variable holding the API key for the live environment.
pub const API_KEY_ENV_LIVE: &str = "TRADING212_API_KEY";

/// Environment variable holding the API secret for the live environment.
pub const API_SECRET_ENV_LIVE: &str = "TRADING212_API_SECRET";

/// Environment variable holding the API key for the demo environment.
pub const API_KEY_ENV_DEMO: &str = "TRADING212_DEMO_API_KEY";

/// Environment variable holding the API secret for the demo environment.
pub const API_SECRET_ENV_DEMO: &str = "TRADING212_DEMO_API_SECRET";

/// Maximum page size accepted by paginated list endpoints.
pub const MAX_PAGE_LIMIT: u32 = 50;

/// Maximum number of pending orders per ticker, per account, enforced by the venue.
pub const MAX_PENDING_ORDERS_PER_TICKER: usize = 50;
