# Continuous Salary and Payment Streaming Worked Example

This guide walks through `examples/payment_stream`, a Sablier-style payment streaming protocol. A sender deposits a token amount into a stream that accrues linearly per second to a recipient. The recipient can withdraw whatever has accrued so far in partial withdrawals and can hand the stream's remaining claim to another address. The sender can cancel an active stream at any time: accrual freezes at the cancellation timestamp, the recipient keeps everything accrued so far, and the sender is refunded the unvested remainder.

The suite has 55 tests across 4 files, plus two `#[ignore]`d budget-baseline tests, and uses all four workspace crates.

## The contract

One `#![no_std]` contract, `PaymentStream`, holds each stream as a persistent entry and tracks lifetime counters in instance storage:

| Item | Role |
|------|------|
| `PaymentStream` | Creates streams, records accrual and withdrawals, handles cancellation and recipient changes |
| Stream token | A Stellar Asset Contract standing in for the salary or payment asset |
| Instance counters | Stream count, total deposited, total withdrawn, total refunded |
| `Stream(id)` | One persistent entry per stream: parties, token, deposit, withdrawn, start and end time, cancellation state |

Amounts are in the stream token's smallest unit and timestamps are unix seconds read from the ledger.

```rust
use soroban_testkit_example_payment_stream::*;

let token = env.register_stellar_asset_contract_v2(admin.clone()).address();
let contract_id = env.register(PaymentStream, ());
let streams = PaymentStreamClient::new(&env, &contract_id);

let stream = streams.create_stream(&sender, &recipient, &token, &(10_000 * ONE), &3_600);
```

## Protocol mechanics

### Linear accrual

A stream starts at the ledger timestamp of `create_stream` and ends `duration` seconds later. The deposit moves into the contract at creation, so every stream is fully funded before it accrues a single unit.

```text
accrued(t) = deposit × clamp(t - start, 0, duration) / duration     (rounded down)
```

Nothing accrues at or before the start, the whole deposit has accrued at or after the end, and the result never leaves `0..=deposit`. The pure function `linear_accrual(deposit, start, end, timestamp)` mirrors this formula outside the contract so property tests can check both against each other.

```rust
streams.advance_time(&900);                  // a quarter of an hour-long stream
assert_eq!(streams.accrued(&stream.id), 2_500 * ONE);
assert_eq!(streams.withdrawable(&stream.id), 2_500 * ONE);
```

### Partial withdrawals

`withdraw(recipient, stream_id)` pays everything that has accrued since the previous withdrawal to the stream's current recipient. Only the current recipient may call, and a call with nothing new accrued is rejected with `NothingToWithdraw` instead of recording an empty transfer. Each withdrawal rewrites the stream entry in place and adds to the lifetime `total_withdrawn` counter.

### Cancellation

`cancel(sender, stream_id)` is callable by the stream's sender once. At the current timestamp:

```text
refund = deposit - accrued(now)
```

The sender receives `refund` immediately. The stream is marked cancelled and accrual stops at `canceled_at`, so the recipient can still withdraw `accrued(now) - withdrawn` later, but no further value accrues however far the ledger advances. Cancelling a stream that is already fully vested refunds nothing and transfers no tokens.

```rust
streams.advance_time(&900);
let refund = streams.cancel(&sender, &stream.id);   // deposit - 2_500
assert_eq!(refund, 7_500 * ONE);

streams.advance_time(&86_400);                      // a day later: still frozen
assert_eq!(streams.withdraw(&recipient, &stream.id), 2_500 * ONE);
```

**The deposit is conserved.** After the recipient withdraws everything accrued, `withdrawn + refunded == deposit` for any cancellation timestamp, and the contract holds nothing. `tests/proptest.rs` proves this over random deposits, durations, partial withdrawals, and cancellation times.

### Recipient transferability

`transfer_recipient(recipient, stream_id, new_recipient)` hands the stream's remaining claim to another address. Only the current recipient may call. Accrual is unchanged and every later withdrawal pays the new recipient; the old recipient is rejected with `NotRecipient`. A stream can be retargeted before or after cancellation.

### Error conditions

| Error | Cause |
|-------|-------|
| `InvalidAmount` | Zero or negative deposit |
| `InvalidDuration` | Zero-second duration |
| `Overflow` | End-time arithmetic or a checked accrual outside the supported range |
| `StreamNotFound` | Unknown stream id on any stream-scoped call |
| `NotSender` | Cancelling a stream the caller did not open |
| `NotRecipient` | Withdrawing or retargeting a stream the caller does not hold |
| `AlreadyCanceled` | Cancelling a stream a second time |
| `NothingToWithdraw` | Nothing new has accrued since the last withdrawal |

## Test suite structure

```text
examples/payment_stream/tests/
├── common/mod.rs      # the `PaymentStreams` fixture: deploys token and contract, funds actors
├── fixtures.rs        # soroban-testkit-fixtures — lifecycle, accrual, withdrawals, cancellation, retargeting (29 tests)
├── assert.rs          # soroban-testkit-assert — events, auth, balance conservation (12 tests)
├── budget_storage.rs  # soroban-testkit-core — budgets, budget.json baseline, storage tiers (9 tests + 2 ignored)
└── proptest.rs        # soroban-testkit-generators + proptest — conservation and accrual properties (5 properties)
```

### The `PaymentStreams` fixture (`tests/common/mod.rs`)

Built on `TestContextBuilder::new().with_users(5)`: two senders, two recipients, and an outsider. `PaymentStreams::new()` deploys the token and contract and funds every actor with 10,000,000 units. Helpers keep the tests readable:

```rust
let mut streams = PaymentStreams::new();
let stream = streams.start(DEPOSIT, DURATION);      // sender -> recipient
streams.advance_time(900);                          // a quarter of the stream
streams.withdraw(&streams.recipient, stream.id);    // 2,500 units
streams.retarget(&streams.recipient, stream.id, &streams.recipient2);
streams.cancel(&streams.sender, stream.id);         // refund = deposit - accrued
```

### 1. Fixtures (`tests/fixtures.rs`)

Drives the whole lifecycle and pins exact numbers: a 10,000-unit deposit over an hour accrues 2,500 units a quarter, 5,000 a half, and the full deposit at the end. A 10,000-stroop stream over 3 seconds floors to 3,333 and 6,666 per second. A stream created later accrues from its own start time. Partial withdrawals pay only new accrual; withdrawing twice without new accrual is rejected; withdrawing after the end pays the whole deposit. Cancellation at a quarter refunds three quarters, freezes accrual across a year of later time, and leaves the recipient able to withdraw the accrued quarter so `paid + refund == deposit`. Each error path is pinned: non-positive deposits, zero duration, overflowing end time, unknown ids, wrong sender or recipient, double cancellation, and withdrawing with nothing accrued.

### 2. Assertions (`tests/assert.rs`)

Every mutation publishes one stream event and, where tokens move, one `transfer` from the token contract. The tests pin event payloads with `EventMatcher` (`(id, deposit, end_time)` for creation, `(id, paid)` for a withdrawal, `(id, refund)` for cancellation, `(id, new_recipient)` for retargeting), check that failed calls emit nothing, and use `EventLog` across a create → withdraw → retarget → cancel → withdraw lifecycle. `assert_auth_matches!` proves that `create_stream`, `withdraw`, `transfer_recipient` and `cancel` each require their own actor with the exact arguments, and `assert_balance_conserved!` shows deposits, withdrawals and cancellations move tokens without minting or burning.

### 3. Budget & storage (`tests/budget_storage.rs`)

Every user-facing call runs under a `BudgetGuard` with a CPU and memory ceiling. Storage is pinned with `StorageSnapshot` diffs and `assert_storage_tier_count!`:

* `create_stream` writes two instance counters and one persistent stream entry;
* each further stream adds exactly one persistent entry;
* withdrawals, cancellations and retargets rewrite the stream entry in place;
* storage stays in the instance and persistent tiers only — no temporary entries;
* `StorageFragmentationAnalyzer` produces a report over the stream storage.

`examples/payment_stream/budget.json` records the costs of `create_stream`, `withdraw`, `retarget`, and `cancel`. Two `#[ignore]`d tests record and enforce it:

```bash
cargo test -p soroban-testkit-example-payment-stream --test budget_storage \
    budget_baseline_records_current_costs -- --ignored --exact
cargo test -p soroban-testkit-example-payment-stream --test budget_storage \
    budget_baseline_rejects_drifted_costs -- --ignored --exact
```

### 4. Properties (`tests/proptest.rs`)

Deposits come from `soroban_testkit_generators::strategies::token_amount()`, bounded to 50,000 units.

| Property | Invariant |
|----------|-----------|
| `prop_withdrawn_plus_refunded_equals_the_deposit` | For any deposit, duration, withdrawal point, and cancellation timestamp, total withdrawn plus refund equals the deposit, the contract ends empty, and each party gains exactly their share |
| `prop_accrual_is_linear_and_bounded` | Accrued value matches `linear_accrual`, stays inside `0..=deposit`, hits both endpoints, and never decreases as time advances |
| `prop_partial_withdrawals_never_exceed_accrued` | A sequence of withdrawals pays each step's new accrual and never exceeds accrued value or the deposit |
| `prop_cancel_freezes_accrual_and_splits_the_deposit` | Cancellation freezes accrual and splits the deposit into `accrued` for the recipient and `deposit - accrued` for the sender |
| `prop_retarget_routes_the_remaining_claim` | Retargeting routes every later withdrawal to the new recipient and locks the old one out |

## Running it

```bash
cargo test -p soroban-testkit-example-payment-stream
cargo clippy -p soroban-testkit-example-payment-stream --all-targets -- -D warnings
```
