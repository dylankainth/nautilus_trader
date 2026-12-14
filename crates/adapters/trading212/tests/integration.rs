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

//! Integration tests against a local mock of the Trading 212 API.

use std::{net::SocketAddr, sync::Arc};

use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use nautilus_common::messages::ExecutionEvent;
use nautilus_core::{UnixNanos, string::secret::SecretString, time::get_atomic_clock_realtime};
use nautilus_live::ExecutionEventEmitter;
use nautilus_model::{
    enums::{AccountType, OrderSide, OrderType, TimeInForce},
    events::OrderEventAny,
    identifiers::{AccountId, InstrumentId, TraderId},
    instruments::InstrumentAny,
    orders::{OrderAny, OrderTestBuilder},
    types::{Price, Quantity},
};
use nautilus_network::retry::RetryConfig;
use nautilus_trading212::{
    common::credential::Credential,
    execution::manager::{OrderManager, PlacementRequest, build_placement},
    http::{client::Trading212HttpClient, models::TradableInstrument, parse::parse_instrument},
};
use parking_lot::Mutex;
use rstest::rstest;
use rust_decimal_macros::dec;
use serde_json::{Value, json};

const INSTRUMENT: &str = "AAPL_US_EQ.TRADING212";

#[derive(Default)]
struct Mock {
    place_status: u16,
    place_body: String,
    pending: String,
    history: String,
    delete_status: u16,
    posts: Vec<(String, Value)>,
    deletes: Vec<String>,
}

type Shared = Arc<Mutex<Mock>>;

fn json_response(status: u16, body: String) -> impl IntoResponse {
    (
        StatusCode::from_u16(status).unwrap(),
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
}

async fn place(
    State(mock): State<Shared>,
    Path(kind): Path<String>,
    body: String,
) -> impl IntoResponse {
    let mut mock = mock.lock();
    mock.posts
        .push((kind, serde_json::from_str(&body).unwrap_or(Value::Null)));
    json_response(mock.place_status, mock.place_body.clone())
}

async fn pending(State(mock): State<Shared>) -> impl IntoResponse {
    json_response(200, mock.lock().pending.clone())
}

async fn history(State(mock): State<Shared>) -> impl IntoResponse {
    json_response(200, mock.lock().history.clone())
}

async fn cancel(State(mock): State<Shared>, Path(id): Path<String>) -> impl IntoResponse {
    let mut mock = mock.lock();
    mock.deletes.push(id);
    json_response(mock.delete_status, "{}".into())
}

async fn start_mock() -> (SocketAddr, Shared) {
    let mock: Shared = Arc::new(Mutex::new(Mock {
        place_status: 200,
        pending: "[]".into(),
        history: r#"{"items":[],"nextPagePath":null}"#.into(),
        delete_status: 200,
        ..Mock::default()
    }));

    let app = Router::new()
        // One path serves both: POST places by order kind, DELETE cancels by order ID
        .route(
            "/api/v0/equity/orders/{segment}",
            post(place).delete(cancel),
        )
        .route("/api/v0/equity/orders", get(pending))
        .route("/api/v0/equity/history/orders", get(history))
        .with_state(Arc::clone(&mock));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, mock)
}

fn instrument() -> InstrumentAny {
    let raw: TradableInstrument = serde_json::from_value(json!({
        "ticker": "AAPL_US_EQ", "type": "STOCK", "currencyCode": "USD", "isin": "US0378331005"
    }))
    .unwrap();
    parse_instrument(&raw, 4, 8, UnixNanos::from(1))
        .unwrap()
        .unwrap()
}

struct Harness {
    manager: OrderManager,
    events: tokio::sync::mpsc::UnboundedReceiver<ExecutionEvent>,
    mock: Shared,
}

async fn harness() -> Harness {
    let (addr, mock) = start_mock().await;
    let credential =
        Credential::new(SecretString::from("key"), SecretString::from("secret")).unwrap();
    let http = Trading212HttpClient::new(
        &credential,
        &format!("http://{addr}/api/v0"),
        30,
        None,
        RetryConfig {
            max_retries: 0,
            initial_delay_ms: 1,
            max_delay_ms: 1,
            backoff_factor: 1.0,
            jitter_ms: 0,
            // The operation timeout also covers waiting on the client's own rate limiter
            operation_timeout_ms: Some(30_000),
            immediate_first: false,
            max_elapsed_ms: Some(10_000),
        },
    )
    .unwrap();

    let clock = get_atomic_clock_realtime();
    let account_id = AccountId::from("TRADING212-001");
    let mut emitter = ExecutionEventEmitter::new(
        clock,
        TraderId::from("TESTER-001"),
        account_id,
        AccountType::Cash,
        None,
    );
    let (tx, events) = tokio::sync::mpsc::unbounded_channel();
    emitter.set_sender(tx);

    let manager = OrderManager::new(http, emitter, clock, account_id, false);
    manager.upsert_instruments([instrument()]);

    Harness {
        manager,
        events,
        mock,
    }
}

fn limit_order(client_id: &str, side: OrderSide, qty: &str, px: &str) -> OrderAny {
    OrderTestBuilder::new(OrderType::Limit)
        .instrument_id(InstrumentId::from(INSTRUMENT))
        .client_order_id(client_id.into())
        .side(side)
        .quantity(Quantity::from(qty))
        .price(Price::from(px))
        .time_in_force(TimeInForce::Gtc)
        .build()
}

fn venue_order(id: i64, status: &str, qty: f64) -> Value {
    json!({
        "id": id, "ticker": "AAPL_US_EQ", "type": "LIMIT", "side": "BUY", "status": status,
        "strategy": "QUANTITY", "quantity": qty, "limitPrice": 150.5, "timeInForce": "GOOD_TILL_CANCEL",
        "createdAt": "2099-01-01T00:00:00Z", "initiatedFrom": "API"
    })
}

fn drain(events: &mut tokio::sync::mpsc::UnboundedReceiver<ExecutionEvent>) -> Vec<OrderEventAny> {
    let mut out = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let ExecutionEvent::Order(order_event) = event {
            out.push(order_event);
        }
    }
    out
}

async fn place_order(h: &Harness, order: &OrderAny) {
    let (request, submission) = h.manager.prepare(order, &instrument()).unwrap();
    h.manager.place(order.clone(), request, submission).await;
}

#[rstest]
#[tokio::test]
async fn test_accepted_order_is_tracked_and_sent_once_with_signed_quantity() {
    let mut h = harness().await;
    h.mock.lock().place_body = venue_order(42, "NEW", 10.0).to_string();

    place_order(&h, &limit_order("O-1", OrderSide::Sell, "10", "150.5")).await;

    let events = drain(&mut h.events);
    assert_eq!(events.len(), 1);
    let OrderEventAny::Accepted(accepted) = &events[0] else {
        panic!("expected accepted, was {:?}", events[0]);
    };
    assert_eq!(accepted.venue_order_id.as_str(), "42");
    assert_eq!(h.manager.tracked_count(), 1);

    let mock = h.mock.lock();
    assert_eq!(
        mock.posts.len(),
        1,
        "placement must make exactly one request"
    );
    assert_eq!(mock.posts[0].0, "limit");
    assert_eq!(
        mock.posts[0].1["quantity"],
        json!(-10),
        "sells send a negative quantity"
    );
    assert_eq!(mock.posts[0].1["limitPrice"], json!(150.5));
    assert_eq!(mock.posts[0].1["timeValidity"], json!("GOOD_TILL_CANCEL"));
}

#[rstest]
#[tokio::test]
async fn test_definite_refusal_rejects_without_retry() {
    let mut h = harness().await;
    {
        let mut mock = h.mock.lock();
        mock.place_status = 400;
        mock.place_body = r#"{"code":"InsufficientFreeForStocksBuy"}"#.into();
    }

    place_order(&h, &limit_order("O-1", OrderSide::Buy, "10", "150.5")).await;

    let events = drain(&mut h.events);
    assert!(matches!(events.as_slice(), [OrderEventAny::Rejected(_)]));
    assert_eq!(h.manager.tracked_count(), 0);
    assert_eq!(h.manager.unresolved_count(), 0);
    assert_eq!(h.mock.lock().posts.len(), 1);
}

#[rstest]
#[tokio::test]
async fn test_server_error_leaves_outcome_unresolved_and_is_never_retried() {
    let mut h = harness().await;
    {
        let mut mock = h.mock.lock();
        mock.place_status = 500;
        mock.place_body = "boom".into();
    }

    place_order(&h, &limit_order("O-1", OrderSide::Buy, "10", "150.5")).await;

    // A 500 may follow a created order: rejecting could orphan a live order
    assert!(
        drain(&mut h.events).is_empty(),
        "no event until the venue shows evidence"
    );
    assert_eq!(h.manager.unresolved_count(), 1);
    assert_eq!(h.manager.tracked_count(), 0);
    assert_eq!(
        h.mock.lock().posts.len(),
        1,
        "a non-idempotent placement must never be retried"
    );
}

#[rstest]
#[tokio::test]
async fn test_unknown_outcome_is_adopted_when_exactly_one_venue_order_matches() {
    let mut h = harness().await;
    {
        let mut mock = h.mock.lock();
        mock.place_status = 500;
        mock.place_body = "boom".into();
    }
    place_order(&h, &limit_order("O-1", OrderSide::Buy, "10", "150.5")).await;
    assert_eq!(h.manager.unresolved_count(), 1);

    h.mock.lock().pending = json!([venue_order(77, "NEW", 10.0)]).to_string();
    h.manager.poll_once().await.unwrap();

    let events = drain(&mut h.events);
    let [OrderEventAny::Accepted(accepted)] = events.as_slice() else {
        panic!("expected a single accepted event, was {events:?}");
    };
    assert_eq!(accepted.venue_order_id.as_str(), "77");
    assert_eq!(accepted.client_order_id.as_str(), "O-1");
    assert_eq!(h.manager.unresolved_count(), 0);
    assert_eq!(h.manager.tracked_count(), 1);
}

#[rstest]
#[tokio::test]
async fn test_ambiguous_venue_orders_are_not_adopted() {
    let mut h = harness().await;
    {
        let mut mock = h.mock.lock();
        mock.place_status = 500;
        mock.place_body = "boom".into();
    }
    place_order(&h, &limit_order("O-1", OrderSide::Buy, "10", "150.5")).await;

    h.mock.lock().pending =
        json!([venue_order(77, "NEW", 10.0), venue_order(78, "NEW", 10.0)]).to_string();
    h.manager.poll_once().await.unwrap();

    assert!(drain(&mut h.events).is_empty());
    assert_eq!(
        h.manager.unresolved_count(),
        1,
        "stays unresolved for review"
    );
    assert_eq!(h.manager.tracked_count(), 0);
}

#[rstest]
#[tokio::test]
async fn test_fill_is_emitted_once_with_commission_and_closes_the_order() {
    let mut h = harness().await;
    h.mock.lock().place_body = venue_order(42, "NEW", 2.0).to_string();
    place_order(&h, &limit_order("O-1", OrderSide::Buy, "2", "150.5")).await;
    drain(&mut h.events);

    h.mock.lock().history = json!({
        "items": [{
            "order": {"id": 42, "ticker": "AAPL_US_EQ", "type": "LIMIT", "side": "BUY",
                      "status": "FILLED", "quantity": 2, "filledQuantity": 2, "limitPrice": 150.5,
                      "createdAt": "2099-01-01T00:00:00Z"},
            "fill": {"id": 9001, "quantity": 2, "price": 150.25, "filledAt": "2099-01-01T00:00:05Z",
                     "type": "TRADE",
                     "walletImpact": {"currency": "USD",
                       "taxes": [{"name": "TRANSACTION_FEE", "quantity": 0.12, "currency": "USD"}]}}
        }],
        "nextPagePath": null
    })
    .to_string();

    h.manager.poll_once().await.unwrap();

    let events = drain(&mut h.events);
    let [OrderEventAny::Filled(fill)] = events.as_slice() else {
        panic!("expected a single fill, was {events:?}");
    };
    assert_eq!(fill.last_qty.as_decimal(), dec!(2));
    assert_eq!(fill.last_px.as_decimal(), dec!(150.25));
    assert_eq!(fill.trade_id.as_str(), "9001");
    assert_eq!(fill.commission.unwrap().as_decimal(), dec!(0.12));
    assert_eq!(
        h.manager.tracked_count(),
        0,
        "a fully filled order stops being tracked"
    );
}

#[rstest]
#[tokio::test]
async fn test_partial_fill_keeps_order_tracked_and_does_not_repeat() {
    let mut h = harness().await;
    h.mock.lock().place_body = venue_order(42, "NEW", 4.0).to_string();
    place_order(&h, &limit_order("O-1", OrderSide::Buy, "4", "150.5")).await;
    drain(&mut h.events);

    h.mock.lock().history = json!({
        "items": [{
            "order": {"id": 42, "ticker": "AAPL_US_EQ", "type": "LIMIT", "side": "BUY",
                      "status": "PARTIALLY_FILLED", "quantity": 4, "filledQuantity": 1,
                      "limitPrice": 150.5, "createdAt": "2099-01-01T00:00:00Z"},
            "fill": {"id": 9001, "quantity": 1, "price": 150.0, "filledAt": "2099-01-01T00:00:05Z",
                     "type": "TRADE"}
        }],
        "nextPagePath": null
    })
    .to_string();

    h.manager.poll_once().await.unwrap();
    h.manager.poll_once().await.unwrap();

    let fills = drain(&mut h.events)
        .into_iter()
        .filter(|e| matches!(e, OrderEventAny::Filled(_)))
        .count();
    assert_eq!(fills, 1, "the same venue fill must not be applied twice");
    assert_eq!(fills, 1, "the same venue fill must not be applied twice");
    assert_eq!(h.manager.tracked_count(), 1);
}

#[rstest]
#[tokio::test]
async fn test_cancel_is_confirmed_by_polling_not_by_the_request() {
    let mut h = harness().await;
    h.mock.lock().place_body = venue_order(42, "NEW", 10.0).to_string();
    let order = limit_order("O-1", OrderSide::Buy, "10", "150.5");
    place_order(&h, &order).await;
    drain(&mut h.events);

    h.manager.cancel(&order, None).await;
    assert_eq!(h.mock.lock().deletes, vec!["42".to_string()]);
    assert!(
        drain(&mut h.events).is_empty(),
        "an accepted cancel request is not evidence the order is canceled"
    );

    h.mock.lock().history = json!({
        "items": [{"order": {"id": 42, "ticker": "AAPL_US_EQ", "type": "LIMIT", "side": "BUY",
                             "status": "CANCELLED", "quantity": 10, "limitPrice": 150.5,
                             "createdAt": "2099-01-01T00:00:00Z"}}],
        "nextPagePath": null
    })
    .to_string();
    h.manager.poll_once().await.unwrap();

    let events = drain(&mut h.events);
    assert!(matches!(events.as_slice(), [OrderEventAny::Canceled(_)]));
    assert_eq!(h.manager.tracked_count(), 0);
}

#[rstest]
#[tokio::test]
async fn test_cancel_of_unknown_order_is_rejected() {
    let mut h = harness().await;
    h.mock.lock().delete_status = 404;
    let order = limit_order("O-1", OrderSide::Buy, "10", "150.5");

    h.manager.cancel(&order, Some(5)).await;

    assert!(matches!(
        drain(&mut h.events).as_slice(),
        [OrderEventAny::CancelRejected(_)]
    ));
}

#[rstest]
fn test_placement_maps_each_order_type() {
    let instrument = instrument();
    let market = OrderTestBuilder::new(OrderType::Market)
        .instrument_id(InstrumentId::from(INSTRUMENT))
        .side(OrderSide::Buy)
        .quantity(Quantity::from("0.5"))
        .build();
    let (request, _) = build_placement(&market, &instrument, true).unwrap();
    let PlacementRequest::Market(m) = request else {
        panic!("expected a market request");
    };
    assert_eq!(m.quantity, dec!(0.5));
    assert!(m.extended_hours);

    let stop_limit = OrderTestBuilder::new(OrderType::StopLimit)
        .instrument_id(InstrumentId::from(INSTRUMENT))
        .side(OrderSide::Sell)
        .quantity(Quantity::from("3"))
        .price(Price::from("99.5"))
        .trigger_price(Price::from("100"))
        .time_in_force(TimeInForce::Day)
        .build();
    let (request, submission) = build_placement(&stop_limit, &instrument, false).unwrap();
    let PlacementRequest::StopLimit(s) = request else {
        panic!("expected a stop-limit request");
    };
    assert_eq!(s.quantity, dec!(-3));
    assert_eq!(s.limit_price, dec!(99.5));
    assert_eq!(s.stop_price, dec!(100));
    assert_eq!(
        submission.quantity,
        dec!(3),
        "matching uses the absolute quantity"
    );
}

#[rstest]
#[case(TimeInForce::Ioc)]
#[case(TimeInForce::Fok)]
fn test_unsupported_time_in_force_is_denied_not_approximated(#[case] tif: TimeInForce) {
    let order = OrderTestBuilder::new(OrderType::Limit)
        .instrument_id(InstrumentId::from(INSTRUMENT))
        .side(OrderSide::Buy)
        .quantity(Quantity::from("1"))
        .price(Price::from("10"))
        .time_in_force(tif)
        .build();

    assert!(build_placement(&order, &instrument(), false).is_err());
}

#[rstest]
fn test_post_only_and_reduce_only_are_denied() {
    for (post_only, reduce_only) in [(true, false), (false, true)] {
        let order = OrderTestBuilder::new(OrderType::Limit)
            .instrument_id(InstrumentId::from(INSTRUMENT))
            .side(OrderSide::Buy)
            .quantity(Quantity::from("1"))
            .price(Price::from("10"))
            .post_only(post_only)
            .reduce_only(reduce_only)
            .build();

        assert!(build_placement(&order, &instrument(), false).is_err());
    }
}
