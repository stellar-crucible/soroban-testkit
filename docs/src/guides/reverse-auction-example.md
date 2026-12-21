# Worked Example: Commit-Reveal Reverse Auction

The `examples/reverse_auction` crate is a `no_std` sealed-bid procurement and
reverse auction contract. A procuring buyer escrows `max_budget` and sets
commit and reveal ledger deadlines along with milestone count. Vendors submit
salted SHA-256 commitments with a bid bond during the commit phase so competing
bidders cannot observe or undercut each other before reveal.

```rust
let auction_id = env.register(ReverseAuction, ());
let auction = ReverseAuctionClient::new(&env, &auction_id);
auction.initialize(&admin, &token_id);
auction.create_rfp(&buyer, &1, &10_000, &500, &20, &40, &2);

let commit = auction.compute_commitment(&vendor, &1, &6_500, &salt);
auction.commit_bid(&vendor, &1, &commit);
```

During the reveal window, bidders submit their `(bid_amount, salt)` preimage,
which is verified on-chain against the stored SHA-256 commitment. After
`reveal_deadline`, `finalize_auction` selects the lowest verified revealed bid,
refunds any unused budget surplus to the buyer, enables non-winning bidders to
reclaim their bid bonds, and releases the winning bid across delivery
milestones (returning the winner's bond on the final milestone).

## Testkit coverage

The four integration-test files exercise RFP creation, salted SHA-256
commitments, reveal verification, lowest-bid winner selection, milestone escrow
payouts, non-winner bond refunds, auth and event assertions, gas ceilings with a
committed `budget.json`, persistent vs. instance storage placement, TTL
inspection, and property tests proving that only valid revealed commits compete
and winner selection strictly minimizes verified bid price.

```bash
cargo test -p soroban-testkit-example-reverse-auction
cargo test -p soroban-testkit-example-reverse-auction --test budget_storage -- --ignored record_budget_baseline
```
