# Rate-limited treasury with guardian override

The fixture starts with 1,000 internal units, a cap of 100 and a 60-second window. This example models outflow accounting independently of token transfers. The owner authorizes ordinary withdrawals. A rejected call does not consume capacity.

Withdraw 70, advance one second and withdraw 30. At second 60 the first 70 expires. The later 30 still counts. The contract groups debits at identical timestamps in the instance map and drops expired timestamps on the next withdrawal. Choose a short window to bound storage.

Both distinct guardians must authorize an emergency debit. It reduces the balance and increments the override total without clearing ordinary history. The property test compares every attempted withdrawal with an independent history of accepted debits.

## Reproduce the measurements

Run `cargo test -p rate-limited-treasury --locked` from the workspace. The fixture builds a fresh host with mocked authorizations. The auth assertions check requested identities or counts, not real signatures. The budget test measures the last invocation, with a 25% regression allowance and an independent CPU ceiling. Inspect the change before regenerating `budget.json` with `cargo test -p rate-limited-treasury --test budget_storage --locked -- --ignored record_budget_baseline`.
