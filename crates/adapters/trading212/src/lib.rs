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

//! [NautilusTrader](https://nautilustrader.io) adapter for [Trading 212](https://www.trading212.com).
//!
//! The `nautilus-trading212` crate provides instrument loading and order execution for equities
//! through the **Trading 212 public API (v0, beta)**.
//!
//! # Scope
//!
//! The venue exposes a REST API only. It has no streaming interface and no market data
//! endpoints, so this adapter provides an instrument provider and an execution client, and no
//! data client. Supply market data from another source.
//!
//! The venue constrains execution as follows:
//!
//! - Accounts of type Invest and Stocks ISA, in the primary account currency only.
//! - Market, limit, stop, and stop-limit orders. Orders cannot be amended, only canceled.
//! - Orders carry no client order ID, and placement is documented as not idempotent.
//! - Order and fill state is observed by polling.
//!
//! The official API reference can be found at <https://docs.trading212.com/api>.
//!
//! # NautilusTrader
//!
//! [NautilusTrader](https://nautilustrader.io) is an open-source, production-grade, Rust-native trading engine
//! with a deterministic, event-driven architecture for multi-asset, multi-venue systems.
//!
//! # Feature Flags
//!
//! Feature flags control code inclusion for Rust builds:
//!
//! - `high-precision` (default): Enables
//!   [high-precision mode](https://nautilustrader.io/docs/nightly/getting_started/installation/#precision-mode)
//!   to use 128-bit value types.

#![warn(rustc::all)]
#![deny(unsafe_code)]
#![deny(nonstandard_style)]
#![deny(missing_debug_implementations)]
#![deny(clippy::missing_panics_doc)]
#![deny(rustdoc::broken_intra_doc_links)]

pub mod common;
pub mod config;
pub mod execution;
pub mod factories;
pub mod http;
pub mod providers;
