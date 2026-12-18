//! Proptest strategies for limit order-book price levels, partial fills and
//! cancel/replace sequences.

use proptest::prelude::*;

/// Side of a limit order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Bid,
    Ask,
}

/// A tick-aligned limit order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitOrder {
    pub id: u32,
    pub side: Side,
    pub price: u128,
    pub quantity: u128,
}

/// A two-sided order book snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderBookSnapshot {
    pub bids: Vec<LimitOrder>,
    pub asks: Vec<LimitOrder>,
}

impl OrderBookSnapshot {
    pub fn best_bid(&self) -> Option<u128> {
        self.bids.iter().map(|order| order.price).max()
    }

    pub fn best_ask(&self) -> Option<u128> {
        self.asks.iter().map(|order| order.price).min()
    }

    pub fn is_crossed(&self) -> bool {
        match (self.best_bid(), self.best_ask()) {
            (Some(bid), Some(ask)) => bid >= ask,
            _ => false,
        }
    }
}

/// One event in an order-book event stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderBookEvent {
    PlaceBid {
        id: u32,
        price: u128,
        quantity: u128,
    },
    PlaceAsk {
        id: u32,
        price: u128,
        quantity: u128,
    },
    MarketBuy {
        quantity: u128,
    },
    MarketSell {
        quantity: u128,
    },
    Cancel {
        id: u32,
    },
    Modify {
        id: u32,
        price: u128,
        quantity: u128,
    },
}

/// Generates a single tick-aligned limit order.
pub fn limit_order(tick_size: u128) -> impl Strategy<Value = LimitOrder> {
    let tick = tick_size.max(1);
    (
        1u32..=1_000u32,
        any::<bool>(),
        1u128..=100u128,
        1u128..=1_000u128,
    )
        .prop_map(move |(id, is_bid, ticks, quantity)| LimitOrder {
            id,
            side: if is_bid { Side::Bid } else { Side::Ask },
            price: ticks * tick,
            quantity,
        })
}

/// Generates a crossing or non-crossing book with `1..=depth` levels per side.
pub fn crossing_order_book(depth: usize) -> impl Strategy<Value = OrderBookSnapshot> {
    crossing_order_book_with_spread(depth, 0u32)
}

/// Generates a book with configurable spread tightness in basis points.
///
/// A tightness of `0` produces crossing books; larger values widen the spread
/// between best bid and best ask.
pub fn crossing_order_book_with_spread(
    depth: usize,
    tightness_bps: u32,
) -> impl Strategy<Value = OrderBookSnapshot> {
    let max_depth = depth.max(1);
    (1usize..=max_depth, 1u128..=100u128, 1u128..=1_000u128).prop_map(
        move |(levels, base_ticks, base_qty)| {
            let crossing = tightness_bps == 0;
            let mut bids = Vec::new();
            let mut asks = Vec::new();
            let spread = if crossing {
                0
            } else {
                (base_ticks * u128::from(tightness_bps) / 10_000).max(1)
            };
            for level in 0..levels {
                let offset = level as u128;
                bids.push(LimitOrder {
                    id: (level as u32) * 2 + 1,
                    side: Side::Bid,
                    price: (base_ticks + offset) * 10,
                    quantity: base_qty + offset,
                });
                let ask_base = if crossing {
                    base_ticks
                } else {
                    base_ticks + levels as u128 + spread
                };
                asks.push(LimitOrder {
                    id: (level as u32) * 2 + 2,
                    side: Side::Ask,
                    price: (ask_base + offset) * 10,
                    quantity: base_qty + offset,
                });
            }
            OrderBookSnapshot { bids, asks }
        },
    )
}

fn raw_event() -> impl Strategy<Value = OrderBookEvent> {
    prop_oneof![
        3 => (1u32..=64u32, 1u128..=100u128, 1u128..=1_000u128).prop_map(
            |(id, price, quantity)| OrderBookEvent::PlaceBid {
                id,
                price: price * 10,
                quantity,
            }
        ),
        3 => (1u32..=64u32, 1u128..=100u128, 1u128..=1_000u128).prop_map(
            |(id, price, quantity)| OrderBookEvent::PlaceAsk {
                id,
                price: price * 10,
                quantity,
            }
        ),
        1 => (1u128..=1_000u128).prop_map(|quantity| OrderBookEvent::MarketBuy { quantity }),
        1 => (1u128..=1_000u128).prop_map(|quantity| OrderBookEvent::MarketSell { quantity }),
        1 => (1u32..=64u32).prop_map(|id| OrderBookEvent::Cancel { id }),
        1 => (1u32..=64u32, 1u128..=100u128, 1u128..=1_000u128).prop_map(
            |(id, price, quantity)| OrderBookEvent::Modify {
                id,
                price: price * 10,
                quantity,
            }
        ),
    ]
}

/// Generates an event stream of `2..=len` events where every `Cancel` and
/// `Modify` references an order id placed earlier in the stream.
pub fn order_book_event_stream(len: usize) -> impl Strategy<Value = Vec<OrderBookEvent>> {
    let max_len = len.max(2);
    proptest::collection::vec(raw_event(), 2..=max_len).prop_map(|events| {
        let mut placed: Vec<u32> = Vec::new();
        let mut out = Vec::with_capacity(events.len());
        for (index, event) in events.into_iter().enumerate() {
            match event {
                OrderBookEvent::PlaceBid {
                    id,
                    price,
                    quantity,
                } => {
                    let id = if placed.contains(&id) {
                        index as u32 + 1_000
                    } else {
                        id
                    };
                    placed.push(id);
                    out.push(OrderBookEvent::PlaceBid {
                        id,
                        price,
                        quantity,
                    });
                }
                OrderBookEvent::PlaceAsk {
                    id,
                    price,
                    quantity,
                } => {
                    let id = if placed.contains(&id) {
                        index as u32 + 1_000
                    } else {
                        id
                    };
                    placed.push(id);
                    out.push(OrderBookEvent::PlaceAsk {
                        id,
                        price,
                        quantity,
                    });
                }
                OrderBookEvent::Cancel { id: _ } => {
                    if let Some(valid) = placed.last().copied() {
                        out.push(OrderBookEvent::Cancel { id: valid });
                    } else {
                        out.push(OrderBookEvent::PlaceBid {
                            id: index as u32 + 1_000,
                            price: 10,
                            quantity: 1,
                        });
                        placed.push(index as u32 + 1_000);
                    }
                }
                OrderBookEvent::Modify {
                    id,
                    price,
                    quantity,
                } => {
                    if let Some(valid) = placed.last().copied() {
                        let _ = id;
                        out.push(OrderBookEvent::Modify {
                            id: valid,
                            price,
                            quantity,
                        });
                    } else {
                        out.push(OrderBookEvent::PlaceAsk {
                            id: index as u32 + 1_000,
                            price,
                            quantity,
                        });
                        placed.push(index as u32 + 1_000);
                    }
                }
                market => out.push(market),
            }
        }
        out
    })
}

/// Matches a market order against a book, returning filled quantity and the
/// total notional value.
pub fn match_market_order(book: &OrderBookSnapshot, buy: bool, quantity: u128) -> (u128, u128) {
    let mut levels: Vec<LimitOrder> = if buy {
        book.asks.clone()
    } else {
        book.bids.clone()
    };
    if buy {
        levels.sort_by_key(|order| order.price);
    } else {
        levels.sort_by_key(|a| std::cmp::Reverse(a.price));
    }
    let mut remaining = quantity;
    let mut notional = 0u128;
    for level in levels {
        if remaining == 0 {
            break;
        }
        let fill = remaining.min(level.quantity);
        notional += fill * level.price;
        remaining -= fill;
    }
    (quantity - remaining, notional)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::{Strategy as _, ValueTree as _};
    use proptest::test_runner::TestRunner;

    #[test]
    fn crossing_and_non_crossing_books_have_expected_spreads() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let crossing = crossing_order_book(5)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(crossing.is_crossed());
            let non_crossing = crossing_order_book_with_spread(5, 500)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(!non_crossing.is_crossed());
            assert!(non_crossing.best_bid().unwrap() < non_crossing.best_ask().unwrap());
        }
    }

    #[test]
    fn event_streams_reference_prior_order_ids() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let stream = order_book_event_stream(8)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let mut placed = Vec::new();
            for event in &stream {
                match event {
                    OrderBookEvent::PlaceBid { id, .. } | OrderBookEvent::PlaceAsk { id, .. } => {
                        placed.push(*id);
                    }
                    OrderBookEvent::Cancel { id } | OrderBookEvent::Modify { id, .. } => {
                        assert!(placed.contains(id));
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn shrinking_reduces_streams_to_two_events() {
        let mut runner = TestRunner::deterministic();
        let mut tree = order_book_event_stream(10).new_tree(&mut runner).unwrap();
        while tree.simplify() {}
        assert_eq!(tree.current().len(), 2);
    }

    proptest! {
        #[test]
        fn matching_never_exceeds_order_or_level_quantity(
            book in crossing_order_book_with_spread(6, 200),
            quantity in 1u128..=5_000u128,
            buy in any::<bool>(),
        ) {
            let (filled, notional) = match_market_order(&book, buy, quantity);
            prop_assert!(filled <= quantity);
            let available: u128 = if buy {
                book.asks.iter().map(|order| order.quantity).sum()
            } else {
                book.bids.iter().map(|order| order.quantity).sum()
            };
            prop_assert!(filled <= available);
            prop_assert!(notional >= filled);
        }

        #[test]
        fn event_streams_keep_valid_references(stream in order_book_event_stream(10)) {
            prop_assert!(stream.len() >= 2);
            let mut placed = Vec::new();
            for event in &stream {
                match event {
                    OrderBookEvent::PlaceBid { id, .. } | OrderBookEvent::PlaceAsk { id, .. } => placed.push(*id),
                    OrderBookEvent::Cancel { id } | OrderBookEvent::Modify { id, .. } => prop_assert!(placed.contains(id)),
                    _ => {}
                }
            }
        }
    }
}
