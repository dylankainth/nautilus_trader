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

//! Order tracking state for the Trading 212 execution client.
//!
//! The venue assigns order IDs and has no client order ID. An order whose placement outcome is
//! unknown (the request may or may not have reached the venue) is matched back to a venue order
//! only on exact attributes, and only when the match is unambiguous.

use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::OrderSide,
    identifiers::{ClientOrderId, InstrumentId, StrategyId},
};
use rust_decimal::Decimal;

use crate::{
    common::enums::{Trading212OrderType, Trading212Side},
    http::{models::Order, parse::parse_timestamp},
};

/// Tolerated clock difference between this host and the venue when matching creation times.
const CLOCK_SKEW_NANOS: u64 = 60_000_000_000;

/// An order accepted by the venue that this client tracks to completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedOrder {
    /// Client order ID.
    pub client_order_id: ClientOrderId,
    /// Owning strategy.
    pub strategy_id: StrategyId,
    /// Instrument.
    pub instrument_id: InstrumentId,
}

/// An order submission whose outcome is unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnresolvedSubmission {
    /// Client order ID.
    pub client_order_id: ClientOrderId,
    /// Owning strategy.
    pub strategy_id: StrategyId,
    /// Instrument.
    pub instrument_id: InstrumentId,
    /// Venue ticker.
    pub ticker: String,
    /// Side.
    pub side: OrderSide,
    /// Venue order type.
    pub order_type: Trading212OrderType,
    /// Absolute quantity.
    pub quantity: Decimal,
    /// Limit price for limit and stop-limit orders.
    pub limit_price: Option<Decimal>,
    /// Stop price for stop and stop-limit orders.
    pub stop_price: Option<Decimal>,
    /// Time the request was sent.
    pub submitted_at: UnixNanos,
}

impl UnresolvedSubmission {
    /// Returns whether `order` has exactly the attributes of this submission.
    #[must_use]
    pub fn matches(&self, order: &Order) -> bool {
        let side = match order.side {
            Trading212Side::Buy => OrderSide::Buy,
            Trading212Side::Sell => OrderSide::Sell,
        };

        let Some(quantity) = order.quantity else {
            return false;
        };

        let Ok(created) = parse_timestamp(&order.created_at) else {
            return false;
        };

        order.ticker() == Some(self.ticker.as_str())
            && side == self.side
            && order.order_type == self.order_type
            && quantity.abs() == self.quantity
            && order.limit_price == self.limit_price
            && order.stop_price == self.stop_price
            && created.as_u64() + CLOCK_SKEW_NANOS >= self.submitted_at.as_u64()
    }
}

/// Outcome of matching unresolved submissions against venue orders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolution {
    /// `(index into the unresolved list, venue order ID)` for unambiguous matches.
    pub matched: Vec<(usize, i64)>,
    /// Indexes of submissions with more than one candidate, or whose candidate also matches
    /// another submission. These stay unresolved and need operator attention.
    pub ambiguous: Vec<usize>,
}

/// Matches unresolved submissions to venue orders that are not already tracked.
///
/// A submission resolves only when exactly one candidate matches it and that candidate matches no
/// other submission. Anything else is reported as ambiguous and left unresolved, because adopting
/// the wrong order would attach fills to the wrong strategy.
#[must_use]
pub fn resolve_submissions(
    unresolved: &[UnresolvedSubmission],
    candidates: &[Order],
) -> Resolution {
    let mut resolution = Resolution::default();

    for (index, submission) in unresolved.iter().enumerate() {
        let candidate_ids: Vec<i64> = candidates
            .iter()
            .filter(|order| submission.matches(order))
            .map(|order| order.id)
            .collect();

        match candidate_ids.as_slice() {
            [] => {}
            [id] => {
                let shared = unresolved
                    .iter()
                    .enumerate()
                    .filter(|(other, s)| {
                        *other != index
                            && candidates
                                .iter()
                                .any(|order| order.id == *id && s.matches(order))
                    })
                    .count();

                if shared == 0 {
                    resolution.matched.push((index, *id));
                } else {
                    resolution.ambiguous.push(index);
                }
            }
            _ => resolution.ambiguous.push(index),
        }
    }

    resolution
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use rust_decimal_macros::dec;

    use super::*;
    use crate::common::enums::Trading212OrderStatus;

    fn submission(client_id: &str, quantity: Decimal) -> UnresolvedSubmission {
        UnresolvedSubmission {
            client_order_id: ClientOrderId::from(client_id),
            strategy_id: StrategyId::from("S-001"),
            instrument_id: InstrumentId::from("AAPL_US_EQ.TRADING212"),
            ticker: "AAPL_US_EQ".into(),
            side: OrderSide::Buy,
            order_type: Trading212OrderType::Limit,
            quantity,
            limit_price: Some(dec!(150.5)),
            stop_price: None,
            submitted_at: parse_timestamp("2024-03-01T14:30:00Z").unwrap(),
        }
    }

    fn venue_order(id: i64, quantity: Decimal) -> Order {
        Order {
            id,
            ticker: Some("AAPL_US_EQ".into()),
            instrument: None,
            order_type: Trading212OrderType::Limit,
            side: Trading212Side::Buy,
            status: Trading212OrderStatus::New,
            strategy: None,
            quantity: Some(quantity),
            filled_quantity: None,
            filled_value: None,
            value: None,
            limit_price: Some(dec!(150.5)),
            stop_price: None,
            time_in_force: None,
            extended_hours: None,
            currency: None,
            created_at: "2024-03-01T14:30:02Z".into(),
            initiated_from: Some("API".into()),
        }
    }

    #[rstest]
    fn test_unique_match_resolves() {
        let unresolved = vec![submission("O-1", dec!(10))];
        let result = resolve_submissions(&unresolved, &[venue_order(7, dec!(10))]);

        assert_eq!(result.matched, vec![(0, 7)]);
        assert!(result.ambiguous.is_empty());
    }

    #[rstest]
    fn test_sell_orders_match_on_absolute_quantity() {
        let mut sell = submission("O-1", dec!(10));
        sell.side = OrderSide::Sell;
        let mut order = venue_order(7, dec!(-10));
        order.side = Trading212Side::Sell;

        assert_eq!(resolve_submissions(&[sell], &[order]).matched, vec![(0, 7)]);
    }

    #[rstest]
    fn test_no_candidate_leaves_submission_unresolved() {
        let result =
            resolve_submissions(&[submission("O-1", dec!(10))], &[venue_order(7, dec!(11))]);

        assert!(result.matched.is_empty());
        assert!(result.ambiguous.is_empty());
    }

    #[rstest]
    fn test_two_candidates_for_one_submission_is_ambiguous() {
        let result = resolve_submissions(
            &[submission("O-1", dec!(10))],
            &[venue_order(7, dec!(10)), venue_order(8, dec!(10))],
        );

        assert!(result.matched.is_empty());
        assert_eq!(result.ambiguous, vec![0]);
    }

    #[rstest]
    fn test_identical_submissions_never_cross_attach() {
        // Two indistinguishable unresolved orders and one venue order: adopting it for either
        // would be a coin flip, so neither resolves
        let unresolved = vec![submission("O-1", dec!(10)), submission("O-2", dec!(10))];
        let result = resolve_submissions(&unresolved, &[venue_order(7, dec!(10))]);

        assert!(result.matched.is_empty());
        assert_eq!(result.ambiguous, vec![0, 1]);
    }

    #[rstest]
    fn test_distinct_submissions_resolve_independently() {
        let unresolved = vec![submission("O-1", dec!(10)), submission("O-2", dec!(5))];
        let result = resolve_submissions(
            &unresolved,
            &[venue_order(7, dec!(10)), venue_order(8, dec!(5))],
        );

        assert_eq!(result.matched, vec![(0, 7), (1, 8)]);
    }

    #[rstest]
    fn test_order_created_before_submission_does_not_match() {
        let mut old = venue_order(7, dec!(10));
        old.created_at = "2024-03-01T10:00:00Z".into();

        assert!(
            resolve_submissions(&[submission("O-1", dec!(10))], &[old])
                .matched
                .is_empty()
        );
    }

    #[rstest]
    fn test_price_mismatch_does_not_match() {
        let mut other = venue_order(7, dec!(10));
        other.limit_price = Some(dec!(150.6));

        assert!(
            resolve_submissions(&[submission("O-1", dec!(10))], &[other])
                .matched
                .is_empty()
        );
    }
}
