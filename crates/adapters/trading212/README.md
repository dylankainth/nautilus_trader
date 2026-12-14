# nautilus-trading212

[![build](https://github.com/nautechsystems/nautilus_trader/actions/workflows/build.yml/badge.svg?branch=master)](https://github.com/nautechsystems/nautilus_trader/actions/workflows/build.yml)
![license](https://img.shields.io/github/license/nautechsystems/nautilus_trader?color=blue)

[NautilusTrader](https://nautilustrader.io) adapter for [Trading 212](https://www.trading212.com),
using the [Trading 212 public API](https://docs.trading212.com/api) (v0, beta).

The adapter provides instrument loading and order execution for stocks and ETFs. It is implemented
in Rust. It has no Python bindings yet.

## NautilusTrader

[NautilusTrader](https://nautilustrader.io) is an open-source, production-grade, Rust-native trading engine
with a deterministic, event-driven architecture for multi-asset, multi-venue systems.

The system spans research, simulation, and live execution, providing research-to-live semantic parity.

## Capabilities and limits

| Capability              | Support                                                                         |
| ----------------------- | ------------------------------------------------------------------------------- |
| Instruments             | Stocks and ETFs, loaded from the metadata endpoint                              |
| Order types             | Market, limit, stop, stop-limit                                                 |
| Time in force           | Day and good-till-cancel; other values are denied                               |
| Modify                  | Not supported by the venue; modification is rejected                            |
| Cancel                  | Supported; confirmed by polling                                                 |
| Account                 | Cash account in the primary account currency; Invest and Stocks ISA             |
| Reconciliation          | Order status, fill, and position reports                                        |
| Market data             | **Not available.** The venue has no quote, trade, or bar endpoints              |
| Streaming               | **Not available.** Order and fill state is polled                               |
| Short selling           | Not supported by the venue                                                      |

Use another adapter for market data, and this adapter to trade.

## Design decisions to review before use

**Fractional shares use a CFD instrument model.** Trading 212 sells fractional shares, but the
Nautilus `Equity` instrument always has a size precision of zero and would silently round 10.5 shares
to 10. Instruments are therefore modeled as `Cfd` with `AssetClass::Equity`. This is a
representation choice only; the venue trades the underlying shares. The ISIN is kept in `info`.

**Orders have no client order ID, and placement is not idempotent.** The venue documents that
repeating a placement request can create a duplicate order. The adapter therefore:

- sends each placement exactly once and never retries it;
- rejects an order only on a definite venue refusal (HTTP 400, 401, 403, 404, 422, or 429);
- leaves an order with an unknown outcome (timeout, server error, transport failure) unresolved,
  and adopts it only when exactly one venue order matches its ticker, side, type, quantity, prices,
  and creation time, and no other unresolved order matches the same venue order.

An order that cannot be matched stays unresolved and is logged for manual review. It is not closed
locally, because it may exist at the venue.

**Fills come only from order history.** Prices and fees are not available from the pending orders
endpoint, so fills are never inferred from status.

**Precision is configured, not discovered.** The venue publishes no tick size. `price_precision`
(default 4) and `size_precision` (default 8) bound what Nautilus accepts, and the venue remains the
final validator.

**The default environment is demo.** A default configuration never trades real funds. Select
`Live` explicitly.

## Rate limits

The client enforces the published per-endpoint limits locally, for example one pending-orders
request per five seconds, so `poll_interval_secs` cannot be below five. Events therefore lag the
venue by up to one polling interval.

## Configuration

Credentials resolve from `api_key` and `api_secret`, then from the environment:

| Environment | Key variable                | Secret variable                |
| ----------- | --------------------------- | ------------------------------ |
| Demo        | `TRADING212_DEMO_API_KEY`   | `TRADING212_DEMO_API_SECRET`   |
| Live        | `TRADING212_API_KEY`        | `TRADING212_API_SECRET`        |

The API key needs the `account`, `portfolio`, `metadata`, `orders:read`, `orders:execute`, and
`history:orders` scopes.

## Feature flags

Feature flags control code inclusion for Rust builds:

- `high-precision` (default): Enables
  [high-precision mode](https://nautilustrader.io/docs/nightly/getting_started/installation/#precision-mode)
  to use 128-bit value types.
