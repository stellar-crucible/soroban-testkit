# Oracle-gated rebasing treasury

One staker holds the circulating supply. The oracle submits a time-weighted average price in basis points. The contract authenticates the reporter and accepts a new epoch after 60 seconds. This is an accounting model, with no external price feed or transferable asset.

At a price below 9,500, the staker may convert up to 5% of opening supply into bonds. Bonding 400 from 10,000 leaves 9,600 circulating and 400 outstanding. At the next price above 10,500 the expansion budget is 480. Reserve 440 for principal and premium and mint the other 40 to the staker. Redeeming all 400 produces 10,080 circulating.

The peg band includes both endpoints. Expired prices cannot trigger settlements. Both the mint and the premium respect the combined cap. Instance storage holds supply, outstanding bonds, the remaining allowance and the next epoch timestamp.

## Reproduce the measurements

Run `cargo test -p rebasing-treasury --locked` from the workspace. The fixture builds a fresh host with mocked authorizations. The auth assertions check requested identities or counts, not real signatures. The budget test measures the last invocation, with a 25% regression allowance and an independent CPU ceiling. Inspect the change before regenerating `budget.json` with `cargo test -p rebasing-treasury --test budget_storage --locked -- --ignored record_budget_baseline`.
