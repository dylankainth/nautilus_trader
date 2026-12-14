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

//! Instrument loading for Trading 212.

use std::collections::HashSet;

use nautilus_core::UnixNanos;
use nautilus_model::{
    identifiers::InstrumentId,
    instruments::{Instrument, InstrumentAny},
};

use crate::{
    config::Trading212ExecutionClientConfig,
    http::{client::Trading212HttpClient, parse::parse_instrument},
};

/// Loads tradable instruments from the venue.
///
/// Stocks and ETFs load. Other instrument types are skipped. A single malformed instrument is
/// logged and skipped so it cannot block the rest of the catalog. When the configuration lists
/// instrument IDs, only those load and any the venue does not offer is an error, because trading
/// with a missing instrument would fail later and less clearly.
///
/// # Errors
///
/// Returns an error if the request fails or a requested instrument is unavailable.
pub async fn load_instruments(
    http: &Trading212HttpClient,
    config: &Trading212ExecutionClientConfig,
    ts_init: UnixNanos,
) -> anyhow::Result<Vec<InstrumentAny>> {
    let raw = http.get_instruments().await?;
    let wanted: HashSet<InstrumentId> = config.instrument_ids.iter().copied().collect();
    let mut instruments = Vec::new();
    let mut skipped = 0_usize;

    for item in &raw {
        if !wanted.is_empty()
            && !wanted.contains(&crate::http::parse::instrument_id_from_ticker(&item.ticker))
        {
            continue;
        }

        match parse_instrument(item, config.price_precision, config.size_precision, ts_init) {
            Ok(Some(instrument)) => instruments.push(instrument),
            Ok(None) => skipped += 1,
            Err(e) => {
                skipped += 1;
                log::warn!("Skipping Trading 212 instrument {}: {e}", item.ticker);
            }
        }
    }

    if !wanted.is_empty() {
        let loaded: HashSet<InstrumentId> = instruments.iter().map(Instrument::id).collect();
        let mut missing: Vec<String> = wanted
            .difference(&loaded)
            .map(ToString::to_string)
            .collect();

        if !missing.is_empty() {
            missing.sort();
            anyhow::bail!(
                "requested instruments are unavailable or unsupported: {}",
                missing.join(", ")
            );
        }
    }

    log::info!(
        "Loaded {} Trading 212 instruments ({skipped} skipped)",
        instruments.len()
    );

    Ok(instruments)
}
