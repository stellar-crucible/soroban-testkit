//! Property-test strategies for NFT royalties, mint batches, metadata, and
//! marketplace flows.
//!
//! Royalty splits are built in basis points so they always respect the
//! protocol cap, and recipient addresses are distinct by construction. The
//! marketplace generator produces valid list, bid, accept, cancel, and
//! royalty-payout sequences that keep sale proceeds conserved.
//!
//! ```rust
//! use proptest::prelude::*;
//! use soroban_testkit_generators::nft::{marketplace_listing_sequence, royalty_recipients};
//!
//! let _ = royalty_recipients(10_000);
//! let _ = marketplace_listing_sequence();
//! ```

#[cfg(test)]
use std::collections::HashSet;

use proptest::prelude::*;

use crate::types::{AddressBytes, AddressType};

/// Protocol cap for royalties: 100% in basis points.
pub const MAX_ROYALTY_BPS: u32 = 10_000;

/// Largest number of royalty recipients a generated split has.
pub const MAX_ROYALTY_RECIPIENTS: usize = 16;

/// Largest number of metadata attributes a generated NFT has.
pub const MAX_METADATA_ATTRIBUTES: usize = 8;

/// A single recipient in an NFT royalty split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoyaltyRecipient {
    /// Recipient address.
    pub address: AddressBytes,
    /// Share of sale proceeds in basis points.
    pub bps: u32,
}

/// One payout made to a royalty recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoyaltyPayment {
    /// Recipient address.
    pub address: AddressBytes,
    /// Amount paid to the recipient.
    pub amount: i128,
}

/// Payout breakdown for a sale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoyaltyPayout {
    /// Payouts to royalty recipients, in the same order as the split.
    pub payments: Vec<RoyaltyPayment>,
    /// Remainder that goes to the seller.
    pub seller_proceeds: i128,
}

impl RoyaltyPayout {
    /// Total paid to royalty recipients.
    pub fn total_royalties(&self) -> i128 {
        self.payments.iter().map(|payment| payment.amount).sum()
    }

    /// Total distributed by this payout: royalties plus seller proceeds.
    pub fn total(&self) -> i128 {
        self.total_royalties() + self.seller_proceeds
    }
}

fn role_address(role: u64, index: u64) -> AddressBytes {
    let seed = role
        .wrapping_mul(1_000_000)
        .wrapping_add(index)
        .wrapping_add(1);
    let mut bytes = [0u8; 32];
    bytes[24..].copy_from_slice(&seed.to_be_bytes());
    AddressBytes::new(AddressType::Account, bytes)
}

/// Split `total` basis points across `raw` weights, giving every entry at
/// least 1 bps and preserving the exact total.
fn split_bps(raw: &[u32], total: u32) -> Vec<u32> {
    let n = raw.len() as u32;
    assert!(n > 0, "raw weights must not be empty");
    assert!(total >= n, "total must give at least 1 bps to each entry");
    let budget = total - n;
    let raw_sum: u64 = raw.iter().map(|value| u64::from(*value)).sum();

    let mut weights: Vec<u32> = raw
        .iter()
        .map(|value| {
            let extra = u64::from(budget) * u64::from(*value) / raw_sum;
            extra as u32 + 1
        })
        .collect();

    let mut leftover = total - weights.iter().sum::<u32>();
    for weight in &mut weights {
        if leftover == 0 {
            break;
        }
        *weight += 1;
        leftover -= 1;
    }
    weights
}

/// Strategy for valid royalty splits with `sum(bps) <= max_bps`.
///
/// `max_bps` is clamped to [`MAX_ROYALTY_BPS`]. Generated splits include the
/// zero-royalty case, a single recipient at the cap, and multi-recipient
/// splits. Recipient addresses are distinct within each split.
pub fn royalty_recipients(max_bps: u32) -> BoxedStrategy<Vec<RoyaltyRecipient>> {
    let max_bps = max_bps.min(MAX_ROYALTY_BPS);
    let zero = Just(Vec::new()).boxed();
    if max_bps == 0 {
        return zero;
    }

    let cap_boundary = Just(vec![RoyaltyRecipient {
        address: role_address(1, 0),
        bps: max_bps,
    }])
    .boxed();

    let max_recipients = (max_bps as usize).min(MAX_ROYALTY_RECIPIENTS);
    let multiple = (1usize..=max_recipients).prop_flat_map(move |count| {
        let count = count as u32;
        let extra = 0u32..=(max_bps - count);
        (prop::collection::vec(1u32..=1_000, count as usize), extra).prop_map(
            move |(raw, extra)| {
                let total = count + extra;
                split_bps(&raw, total)
                    .into_iter()
                    .enumerate()
                    .map(|(index, bps)| RoyaltyRecipient {
                        address: role_address(1, index as u64),
                        bps,
                    })
                    .collect()
            },
        )
    });

    prop_oneof![
        1 => zero.clone(),
        1 => cap_boundary,
        4 => multiple.boxed(),
    ]
    .boxed()
}

/// Strategy for invalid royalty splits whose basis points sum above 10,000.
///
/// Used for negative testing of royalty validation. Every generated split has
/// at least one recipient and `sum(bps) > 10_000`.
pub fn invalid_royalty_recipients() -> BoxedStrategy<Vec<RoyaltyRecipient>> {
    (1usize..=MAX_ROYALTY_RECIPIENTS)
        .prop_flat_map(|count| {
            let count = count as u32;
            let extra = 0u32..=MAX_ROYALTY_BPS;
            (prop::collection::vec(1u32..=1_000, count as usize), extra).prop_map(
                move |(raw, extra)| {
                    let total = MAX_ROYALTY_BPS + 1 + extra;
                    split_bps(&raw, total)
                        .into_iter()
                        .enumerate()
                        .map(|(index, bps)| RoyaltyRecipient {
                            address: role_address(2, index as u64),
                            bps,
                        })
                        .collect()
                },
            )
        })
        .boxed()
}

/// Strategy for a batch of unique token IDs.
///
/// The batch length is between 0 and `max_len`, inclusive, and IDs are
/// strictly increasing so no token is minted twice.
pub fn token_id_batch(max_len: usize) -> impl Strategy<Value = Vec<u64>> {
    (0usize..=max_len, 1u64..=1_000_000u64).prop_flat_map(move |(len, start)| {
        prop::collection::vec(1u64..=64u64, len).prop_map(move |gaps| {
            let mut next = start;
            gaps.into_iter()
                .map(|gap| {
                    next += gap;
                    next
                })
                .collect()
        })
    })
}

/// One metadata attribute on an NFT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NftMetadataAttribute {
    /// Attribute key.
    pub trait_type: String,
    /// Attribute value.
    pub value: String,
}

/// NFT metadata generated for mint and metadata-update tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NftMetadataSpec {
    /// Token name.
    pub name: String,
    /// Token description.
    pub description: String,
    /// Metadata attributes.
    pub attributes: Vec<NftMetadataAttribute>,
}

fn metadata_text(min_len: usize, max_len: usize) -> BoxedStrategy<String> {
    let pattern = format!("[a-z0-9 ]{{{min_len},{max_len}}}");
    proptest::string::string_regex(&pattern)
        .expect("metadata regex is valid")
        .boxed()
}

/// Strategy for NFT metadata with a non-empty name and bounded attributes.
///
/// Attribute keys are unique and the number of attributes ranges from zero to
/// [`MAX_METADATA_ATTRIBUTES`].
pub fn nft_metadata_spec() -> BoxedStrategy<NftMetadataSpec> {
    let attributes = (0usize..=MAX_METADATA_ATTRIBUTES).prop_flat_map(|count| {
        prop::collection::vec(metadata_text(1, 16), count).prop_map(|values| {
            values
                .into_iter()
                .enumerate()
                .map(|(index, value)| NftMetadataAttribute {
                    trait_type: format!("trait_{index}"),
                    value,
                })
                .collect()
        })
    });

    (metadata_text(1, 32), metadata_text(0, 128), attributes)
        .prop_map(|(name, description, attributes)| NftMetadataSpec {
            name,
            description,
            attributes,
        })
        .boxed()
}

/// Split a sale price between royalty recipients and the seller.
///
/// Each recipient receives `floor(sale_price * bps / 10_000)`. Rounding dust
/// stays with the seller, so the payouts and seller proceeds always sum to
/// `sale_price`.
///
/// # Panics
///
/// Panics if `sale_price` is negative or the royalty basis points exceed
/// [`MAX_ROYALTY_BPS`].
pub fn payout_royalties(sale_price: i128, recipients: &[RoyaltyRecipient]) -> RoyaltyPayout {
    assert!(sale_price >= 0, "sale price must not be negative");
    let total_bps: u32 = recipients.iter().map(|recipient| recipient.bps).sum();
    assert!(
        total_bps <= MAX_ROYALTY_BPS,
        "royalty basis points must not exceed {MAX_ROYALTY_BPS}"
    );

    let payments: Vec<RoyaltyPayment> = recipients
        .iter()
        .map(|recipient| RoyaltyPayment {
            address: recipient.address,
            amount: sale_price * i128::from(recipient.bps) / i128::from(MAX_ROYALTY_BPS),
        })
        .collect();
    let paid: i128 = payments.iter().map(|payment| payment.amount).sum();

    RoyaltyPayout {
        payments,
        seller_proceeds: sale_price - paid,
    }
}

/// One step in an NFT marketplace listing flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketplaceAction {
    /// Seller lists a token.
    List {
        /// Listing identifier.
        listing_id: u64,
        /// Token being sold.
        token_id: u64,
        /// Seller address.
        seller: AddressBytes,
        /// Asking price.
        price: i128,
        /// Royalty split attached to the listing.
        royalties: Vec<RoyaltyRecipient>,
    },
    /// A buyer places a bid.
    Bid {
        /// Bidder address.
        bidder: AddressBytes,
        /// Bid amount.
        amount: i128,
    },
    /// Seller accepts a bid.
    Accept {
        /// Winning bidder.
        buyer: AddressBytes,
        /// Accepted sale price.
        sale_price: i128,
    },
    /// Seller cancels the listing.
    Cancel,
    /// Royalties are paid out after a sale.
    RoyaltyPayout {
        /// Accepted sale price.
        sale_price: i128,
        /// Computed royalty and seller payout.
        payout: RoyaltyPayout,
    },
}

/// Strategy for realistic marketplace listing sequences.
///
/// Every sequence starts with a `List` and one or more `Bid` actions, then
/// either `Accept` followed by `RoyaltyPayout`, or `Cancel`. Bidders are
/// distinct, and an accepted sale pays out the winning bid.
pub fn marketplace_listing_sequence() -> BoxedStrategy<Vec<MarketplaceAction>> {
    (
        1u64..=1_000_000u64,
        1u64..=1_000_000u64,
        1i128..=1_000_000i128,
        royalty_recipients(2_500),
    )
        .prop_flat_map(|(listing_id, token_id, list_price, royalties)| {
            let seller = role_address(10, 0);
            let bids = (1usize..=3).prop_flat_map(move |count| {
                prop::collection::vec(0i128..=1_000_000i128, count).prop_map(move |increments| {
                    increments
                        .into_iter()
                        .enumerate()
                        .map(|(index, increment)| {
                            (role_address(100, index as u64), list_price + increment)
                        })
                        .collect::<Vec<_>>()
                })
            });

            (bids, any::<bool>()).prop_map(move |(bids, sold)| {
                let mut actions = Vec::with_capacity(bids.len() + 4);
                actions.push(MarketplaceAction::List {
                    listing_id,
                    token_id,
                    seller,
                    price: list_price,
                    royalties: royalties.clone(),
                });
                for (bidder, amount) in &bids {
                    actions.push(MarketplaceAction::Bid {
                        bidder: *bidder,
                        amount: *amount,
                    });
                }

                let (buyer, sale_price) = bids
                    .iter()
                    .copied()
                    .max_by_key(|(_, amount)| *amount)
                    .expect("at least one bid is generated");
                if sold {
                    actions.push(MarketplaceAction::Accept { buyer, sale_price });
                    actions.push(MarketplaceAction::RoyaltyPayout {
                        sale_price,
                        payout: payout_royalties(sale_price, &royalties),
                    });
                } else {
                    actions.push(MarketplaceAction::Cancel);
                }
                actions
            })
        })
        .boxed()
}

#[cfg(test)]
fn distinct_addresses(recipients: &[RoyaltyRecipient]) -> bool {
    recipients
        .iter()
        .map(|recipient| recipient.address)
        .collect::<HashSet<_>>()
        .len()
        == recipients.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    #[test]
    fn zero_and_cap_boundary_royalties_conserve_sale_price() {
        let no_royalties = payout_royalties(1_000, &[]);
        assert_eq!(no_royalties.seller_proceeds, 1_000);
        assert_eq!(no_royalties.total_royalties(), 0);
        assert_eq!(no_royalties.total(), 1_000);

        let full_royalty = vec![RoyaltyRecipient {
            address: role_address(1, 0),
            bps: MAX_ROYALTY_BPS,
        }];
        let payout = payout_royalties(1_000, &full_royalty);
        assert_eq!(payout.seller_proceeds, 0);
        assert_eq!(payout.total_royalties(), 1_000);
        assert_eq!(payout.total(), 1_000);
    }

    #[test]
    fn invalid_royalty_split_can_be_built_without_rejection() {
        let raw = vec![1u32; 4];
        let weights = split_bps(&raw, MAX_ROYALTY_BPS + 1);
        assert_eq!(weights.iter().sum::<u32>(), MAX_ROYALTY_BPS + 1);
        assert!(weights.iter().all(|weight| *weight > 0));
    }

    #[test]
    fn royalty_strategy_covers_zero_cap_and_multi_recipient_cases() {
        let mut runner = TestRunner::deterministic();
        let strategy = royalty_recipients(MAX_ROYALTY_BPS);
        let mut saw_zero = false;
        let mut saw_cap = false;
        let mut saw_multiple = false;
        for _ in 0..128 {
            let value = strategy.new_tree(&mut runner).unwrap().current();
            if value.is_empty() {
                saw_zero = true;
            }
            if value.len() == 1 && value[0].bps == MAX_ROYALTY_BPS {
                saw_cap = true;
            }
            if value.len() > 1 {
                saw_multiple = true;
            }
        }
        assert!(saw_zero);
        assert!(saw_cap);
        assert!(saw_multiple);
    }

    #[test]
    fn marketplace_strategy_covers_sold_and_cancelled_flows() {
        let mut runner = TestRunner::deterministic();
        let strategy = marketplace_listing_sequence();
        let mut saw_sale = false;
        let mut saw_cancel = false;
        for _ in 0..128 {
            let actions = strategy.new_tree(&mut runner).unwrap().current();
            if actions
                .iter()
                .any(|action| matches!(action, MarketplaceAction::RoyaltyPayout { .. }))
            {
                saw_sale = true;
            }
            if actions
                .iter()
                .any(|action| matches!(action, MarketplaceAction::Cancel))
            {
                saw_cancel = true;
            }
        }
        assert!(saw_sale);
        assert!(saw_cancel);
    }

    proptest! {
        #[test]
        fn valid_royalty_splits_respect_cap_and_are_distinct(
            (max_bps, recipients) in prop_oneof![
                Just(0u32),
                Just(1u32),
                Just(100u32),
                Just(MAX_ROYALTY_BPS),
                0u32..=MAX_ROYALTY_BPS,
            ]
            .prop_flat_map(|max_bps| (Just(max_bps), royalty_recipients(max_bps))),
        ) {
            let total: u32 = recipients.iter().map(|recipient| recipient.bps).sum();
            prop_assert!(total <= max_bps);
            prop_assert!(recipients.iter().all(|recipient| recipient.bps > 0));
            prop_assert!(distinct_addresses(&recipients));
        }

        #[test]
        fn invalid_royalties_always_exceed_cap(
            recipients in invalid_royalty_recipients(),
        ) {
            let total: u32 = recipients.iter().map(|recipient| recipient.bps).sum();
            prop_assert!(total > MAX_ROYALTY_BPS);
            prop_assert!(distinct_addresses(&recipients));
        }

        #[test]
        fn token_batches_are_bounded_and_unique(
            (max_len, ids) in (0usize..=32)
                .prop_flat_map(|max_len| (Just(max_len), token_id_batch(max_len))),
        ) {
            let unique: HashSet<u64> = ids.iter().copied().collect();
            prop_assert_eq!(unique.len(), ids.len());
            prop_assert!(ids.len() <= max_len);
            prop_assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        }

        #[test]
        fn metadata_has_name_and_bounded_attributes(spec in nft_metadata_spec()) {
            prop_assert!(!spec.name.is_empty());
            prop_assert!(spec.attributes.len() <= MAX_METADATA_ATTRIBUTES);
            let keys: HashSet<&str> = spec
                .attributes
                .iter()
                .map(|attribute| attribute.trait_type.as_str())
                .collect();
            prop_assert_eq!(keys.len(), spec.attributes.len());
        }

        #[test]
        fn royalty_payout_conserves_sale_price(
            sale_price in 0i128..=1_000_000_000i128,
            recipients in royalty_recipients(MAX_ROYALTY_BPS),
        ) {
            let payout = payout_royalties(sale_price, &recipients);
            prop_assert_eq!(payout.payments.len(), recipients.len());
            prop_assert_eq!(payout.total(), sale_price);
            prop_assert!(payout.seller_proceeds >= 0);
            prop_assert!(payout.payments.iter().all(|payment| payment.amount >= 0));
        }

        #[test]
        fn marketplace_sequences_are_valid_and_conserve_proceeds(
            actions in marketplace_listing_sequence(),
        ) {
            let starts_with_list = matches!(actions.first(), Some(MarketplaceAction::List { .. }));
            let has_bid = actions
                .iter()
                .any(|action| matches!(action, MarketplaceAction::Bid { .. }));
            prop_assert!(starts_with_list);
            prop_assert!(has_bid);

            let royalties = match actions.first() {
                Some(MarketplaceAction::List { royalties, .. }) => royalties.clone(),
                _ => unreachable!("checked above"),
            };
            let last = actions.last().expect("sequence is not empty");
            match last {
                MarketplaceAction::Cancel => {
                    let has_payout = actions
                        .iter()
                        .any(|action| matches!(action, MarketplaceAction::RoyaltyPayout { .. }));
                    prop_assert!(!has_payout);
                }
                MarketplaceAction::RoyaltyPayout { sale_price, payout } => {
                    let previous_is_accept = matches!(
                        actions.get(actions.len() - 2),
                        Some(MarketplaceAction::Accept { .. })
                    );
                    let has_accept = actions
                        .iter()
                        .any(|action| matches!(action, MarketplaceAction::Accept { .. }));
                    prop_assert!(previous_is_accept);
                    prop_assert_eq!(*sale_price, payout.total());
                    prop_assert_eq!(*sale_price, payout_royalties(*sale_price, &royalties).total());
                    prop_assert!(has_accept);
                }
                other => prop_assert!(false, "unexpected final action: {other:?}"),
            }
        }
    }
}
