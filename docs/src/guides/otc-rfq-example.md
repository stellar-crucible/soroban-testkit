# Worked Example: On-Chain OTC RFQ Desk

This guide walks through `examples/otc_rfq`, a `#![no_std]` escrow-backed OTC
desk. A maker signs quote terms with an Ed25519 key, escrows the sell token,
and a taker fills all or part of the quote before the deadline. Settlement moves
both tokens in one call and routes maker and taker fees to a fee vault.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/otc_rfq</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-otc-rfq</span></div>
</div>

## Contract model

- `initialize(admin, fee_vault, maker_fee_bps, taker_fee_bps)` configures fees.
- `submit_quote(quote_id, maker, maker_pubkey, nonce, sell_token, buy_token,
  sell_amount, buy_amount, deadline, signature)` checks the maker's auth, rejects
  used nonces, verifies the Ed25519 signature over
  `quote_digest(nonce, deadline, sell_amount, buy_amount)`, marks the nonce used,
  and escrows `sell_amount`.
- `fill_quote(taker, quote_id, fill_sell)` rejects expired quotes and overfills.
  A partial fill converts the sell amount to a buy amount rounded up toward the
  maker. The taker pays `fill_buy + taker_fee`; the maker receives
  `fill_buy - maker_fee`; the fee vault receives both fees.
- `refund(maker, quote_id)` returns unfilled escrow after the deadline.

Quote terms are signed with `soroban_testkit_fixtures::crypto::SignerKeypair` in
tests. A malformed signature traps the host verification call, so the whole
invocation and its state changes revert.

## Four-file test split

| File | Crate | Focus |
|------|-------|-------|
| `tests/fixtures.rs` | `soroban-testkit-fixtures` | Desk setup, signed quotes, full/partial fills, fees, refunds |
| `tests/assert.rs` | `soroban-testkit-assert` | Auth, duplicate ids, nonce replay, bad signatures, expiry, errors |
| `tests/budget_storage.rs` | `soroban-testkit-core` | `BudgetGuard`, committed `budget.json`, quote and nonce submissions |
| `tests/proptest.rs` | `soroban-testkit-generators` + `proptest` | Replay rejection, expiry, dual-token conservation, fee splits |

## Property tests

The main properties prove that replayed nonces and expired quotes always fail,
and that dual-token balances conserve strictly across maker, taker, fee vault,
and contract after random partial fills and a refund. Fee properties check that
`taker_paid = maker_received + maker_fee + taker_fee` and that each balance
delta matches the returned `Fill` record.

## Budget baseline

`examples/otc_rfq/budget.json` records `submit_quote`, `fill_quote`, and
`refund`. Re-record deliberately with:

```sh
cargo test -p soroban-testkit-example-otc-rfq --test budget_storage -- --ignored
```

## Storage tiers

`Quote(id)` and `Nonce(maker, nonce)` entries are persistent. Desk configuration
lives in instance storage. No temporary entries are written.

## Running it

```sh
cargo test -p soroban-testkit-example-otc-rfq
cargo clippy -p soroban-testkit-example-otc-rfq --all-targets -- -D warnings
```
