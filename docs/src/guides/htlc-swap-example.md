# Worked Example: Atomic HTLC Cross-Chain Swap

This guide walks through `examples/htlc_swap`, a `#![no_std]` contract that
locks tokens behind a SHA-256 hashlock and a ledger deadline. The recipient
claims with the preimage before expiry; otherwise the sender refunds after
expiry. Each swap reaches exactly one terminal state: `Claimed` or `Refunded`.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/htlc_swap</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-htlc-swap</span></div>
</div>

## Contract model

- `create_swap(swap_id, sender, recipient, token, amount, hashlock, expiry)`
  moves tokens from the sender into escrow. It rejects zero amounts, self swaps,
  duplicate ids, and deadlines at or before the current time.
- `claim(swap_id, preimage)` checks the swap is `Active`, the ledger time is
  before expiry, and `sha256(preimage) == hashlock`. It pays the recipient.
- `refund(swap_id)` requires the sender's auth and the ledger time at or after
  expiry. It returns escrow to the sender.
- Both terminal actions reject any later action, so a swap cannot be claimed
  and refunded.

`hashlock(env, preimage)` is a free function that wraps `env.crypto().sha256`.

## Four-file test split

| File | Crate | Focus |
|------|-------|-------|
| `tests/fixtures.rs` | `soroban-testkit-fixtures` | Creation, claim, refund, multiple swaps, token balances |
| `tests/assert.rs` | `soroban-testkit-assert` | Wrong preimage, early refund, expired claim, double actions, auth |
| `tests/budget_storage.rs` | `soroban-testkit-core` | `BudgetGuard`, committed `budget.json`, persistent swap entries |
| `tests/proptest.rs` | `soroban-testkit-generators` + `proptest` | Termination in one state and strict token conservation |

## Property tests

The main property generates an amount and a claim-or-refund choice. It proves
that every HTLC ends in at most one of `Claimed` or `Refunded`, that the losing
action is rejected, and that sender, recipient, and contract balances always sum
to the locked amount. Other properties check that wrong preimages and early
refunds never move tokens.

## Budget baseline

`examples/htlc_swap/budget.json` records `create_swap`, `claim`, and `refund`.
Re-record deliberately with:

```sh
cargo test -p soroban-testkit-example-htlc-swap --test budget_storage -- --ignored
```

## Storage tiers

`Swap(id)` entries are persistent. `SwapCount` and contract metadata live in
instance storage. No temporary entries are written.

## Running it

```sh
cargo test -p soroban-testkit-example-htlc-swap
cargo clippy -p soroban-testkit-example-htlc-swap --all-targets -- -D warnings
```
