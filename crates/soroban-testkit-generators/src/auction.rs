//! Proptest strategies for Dutch, English and sealed-bid batch auctions.

use proptest::prelude::*;
use sha2::{Digest, Sha256};

/// Parameters of a Dutch auction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DutchAuctionParams {
    pub start_price: u128,
    pub reserve_price: u128,
    pub decay_per_sec: u128,
    pub duration_secs: u64,
}

/// One bid in a batch auction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bid {
    pub bidder: u32,
    pub price: u128,
    pub quantity: u128,
}

/// Market regime a generated bid book targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuctionRegime {
    Undersubscribed,
    ExactFill,
    Oversubscribed,
    AllBelowReserve,
}

/// A generated batch-auction bid book.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BidBook {
    pub reserve_price: u128,
    pub supply: u128,
    pub bids: Vec<Bid>,
    pub regime: AuctionRegime,
}

/// A commit-reveal pair for a sealed bid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedBidCommitReveal {
    pub salt: [u8; 32],
    pub bid: Bid,
    pub commitment: [u8; 32],
    pub revealed_salt: [u8; 32],
    pub revealed_bid: Bid,
    pub reveal_matches: bool,
}

/// Computes a sealed-bid commitment `sha256(salt || bidder || price || quantity)`.
pub fn bid_commitment(salt: &[u8; 32], bid: &Bid) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(bid.bidder.to_le_bytes());
    hasher.update(bid.price.to_le_bytes());
    hasher.update(bid.quantity.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Generates Dutch auction parameters with `reserve_price <= start_price`.
pub fn dutch_auction_params() -> impl Strategy<Value = DutchAuctionParams> {
    (
        1_000u128..=1_000_000u128,
        1u128..=1_000u128,
        1u64..=86_400u64,
    )
        .prop_map(|(start_price, decay_per_sec, duration_secs)| {
            let reserve_price = start_price / 2;
            DutchAuctionParams {
                start_price,
                reserve_price,
                decay_per_sec,
                duration_secs,
            }
        })
}

fn regime_strategy() -> impl Strategy<Value = AuctionRegime> {
    proptest::sample::select(vec![
        AuctionRegime::Undersubscribed,
        AuctionRegime::ExactFill,
        AuctionRegime::Oversubscribed,
        AuctionRegime::AllBelowReserve,
    ])
}

/// Generates a bid book covering undersubscribed, exact-fill, oversubscribed
/// and all-below-reserve regimes with at most `max_bids` bids.
pub fn batch_bid_book(max_bids: usize) -> impl Strategy<Value = BidBook> {
    let max = max_bids.max(2);
    (regime_strategy(), 2usize..=max, 1u128..=1_000u128).prop_map(|(regime, bid_count, unit)| {
        let supply = 1_000u128;
        let reserve_price = 100u128;
        let mut bids = Vec::new();
        match regime {
            AuctionRegime::Undersubscribed => {
                let each = (supply / (bid_count as u128 * 2)).max(1);
                for index in 0..bid_count {
                    bids.push(Bid {
                        bidder: index as u32,
                        price: reserve_price + unit + index as u128,
                        quantity: each,
                    });
                }
            }
            AuctionRegime::ExactFill => {
                let each = (supply / bid_count as u128).max(1);
                let mut remaining = supply;
                for index in 0..bid_count {
                    let quantity = if index + 1 == bid_count {
                        remaining
                    } else {
                        each.min(remaining)
                    };
                    remaining = remaining.saturating_sub(quantity);
                    bids.push(Bid {
                        bidder: index as u32,
                        price: reserve_price + unit + index as u128,
                        quantity,
                    });
                }
            }
            AuctionRegime::Oversubscribed => {
                let each = (supply / bid_count as u128).max(1) * 2;
                for index in 0..bid_count {
                    bids.push(Bid {
                        bidder: index as u32,
                        price: reserve_price + unit + index as u128,
                        quantity: each,
                    });
                }
            }
            AuctionRegime::AllBelowReserve => {
                for index in 0..bid_count {
                    bids.push(Bid {
                        bidder: index as u32,
                        price: reserve_price
                            .saturating_sub(1 + index as u128 % reserve_price.max(1)),
                        quantity: 1 + index as u128,
                    });
                }
            }
        }
        BidBook {
            reserve_price,
            supply,
            bids,
            regime,
        }
    })
}

/// Generates a bid book where every bid has the same marginal price.
pub fn tied_price_bid_book() -> impl Strategy<Value = BidBook> {
    (2usize..=8usize, 100u128..=1_000u128, 1u128..=500u128).prop_map(
        |(bid_count, price, quantity)| {
            let bids = (0..bid_count)
                .map(|index| Bid {
                    bidder: index as u32,
                    price,
                    quantity,
                })
                .collect();
            BidBook {
                reserve_price: price / 2,
                supply: quantity * bid_count as u128 / 2,
                bids,
                regime: AuctionRegime::Oversubscribed,
            }
        },
    )
}

/// Generates a sealed-bid commit-reveal pair, sometimes with a mismatching reveal.
pub fn sealed_bid_commit_reveal() -> impl Strategy<Value = SealedBidCommitReveal> {
    (
        any::<[u8; 32]>(),
        0u32..=100u32,
        1u128..=1_000u128,
        1u128..=1_000u128,
        any::<bool>(),
    )
        .prop_map(|(salt, bidder, price, quantity, reveal_matches)| {
            let bid = Bid {
                bidder,
                price,
                quantity,
            };
            let commitment = bid_commitment(&salt, &bid);
            let mut revealed_salt = salt;
            let revealed_bid = bid;
            if !reveal_matches {
                revealed_salt[0] ^= 0x01;
            }
            SealedBidCommitReveal {
                salt,
                bid,
                commitment,
                revealed_salt,
                revealed_bid,
                reveal_matches,
            }
        })
}

/// Uniform clearing price: the marginal bid price, or 0 when nothing clears.
pub fn clearing_price(book: &BidBook) -> u128 {
    if book.regime == AuctionRegime::AllBelowReserve {
        return 0;
    }
    let mut bids = book.bids.clone();
    bids.sort_by_key(|a| std::cmp::Reverse(a.price));
    let mut demand = 0u128;
    let mut marginal = 0u128;
    for bid in &bids {
        if bid.price < book.reserve_price {
            break;
        }
        demand += bid.quantity;
        marginal = bid.price;
        if demand >= book.supply {
            break;
        }
    }
    if demand == 0 {
        0
    } else if demand < book.supply {
        book.reserve_price
    } else {
        marginal
    }
}

/// Allocates supply at the clearing price, returning `(bidder, quantity)` pairs.
pub fn allocate(book: &BidBook) -> Vec<(u32, u128)> {
    let price = clearing_price(book);
    if price == 0 {
        return Vec::new();
    }
    let mut eligible: Vec<Bid> = book
        .bids
        .iter()
        .copied()
        .filter(|bid| bid.price >= price)
        .collect();
    eligible.sort_by(|a, b| b.price.cmp(&a.price).then(a.bidder.cmp(&b.bidder)));
    let total_demand: u128 = eligible.iter().map(|bid| bid.quantity).sum();
    if total_demand == 0 {
        return Vec::new();
    }
    if total_demand <= book.supply {
        return eligible
            .into_iter()
            .map(|bid| (bid.bidder, bid.quantity))
            .collect();
    }
    eligible
        .into_iter()
        .map(|bid| {
            let allocated = bid.quantity * book.supply / total_demand;
            (bid.bidder, allocated)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree as _;
    use proptest::test_runner::TestRunner;

    #[test]
    fn dutch_params_and_commit_reveal_are_consistent() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let params = dutch_auction_params()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(params.reserve_price <= params.start_price);
            let sealed = sealed_bid_commit_reveal()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let recomputed = bid_commitment(&sealed.revealed_salt, &sealed.revealed_bid);
            assert_eq!(recomputed == sealed.commitment, sealed.reveal_matches);
        }
    }

    #[test]
    fn tied_price_books_have_identical_prices() {
        let mut runner = TestRunner::deterministic();
        let book = tied_price_bid_book()
            .new_tree(&mut runner)
            .unwrap()
            .current();
        let first = book.bids[0].price;
        assert!(book.bids.iter().all(|bid| bid.price == first));
    }

    proptest! {
        #[test]
        fn clearing_and_allocation_conserve_supply(book in batch_bid_book(8)) {
            let price = clearing_price(&book);
            let allocation = allocate(&book);
            let total: u128 = allocation.iter().map(|(_, quantity)| *quantity).sum();
            prop_assert!(total <= book.supply);
            if price > 0 {
                prop_assert!(price >= book.reserve_price);
            } else {
                prop_assert!(allocation.is_empty());
            }
            if book.regime == AuctionRegime::ExactFill || book.regime == AuctionRegime::Oversubscribed {
                prop_assert!(total <= book.supply);
                prop_assert!(total + book.bids.len() as u128 >= book.supply);
            }
        }

        #[test]
        fn tied_books_clear_at_the_tied_price(book in tied_price_bid_book()) {
            let price = clearing_price(&book);
            prop_assert_eq!(price, book.bids[0].price);
            let allocation = allocate(&book);
            let total: u128 = allocation.iter().map(|(_, quantity)| *quantity).sum();
            prop_assert!(total <= book.supply);
        }
    }
}
