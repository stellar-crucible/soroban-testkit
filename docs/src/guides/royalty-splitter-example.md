# Worked Example: Royalty Splitter

A pull-payment revenue distributor that splits incoming token revenue across a basis-point shareholder schedule. Everything here is the real code in [`examples/royalty_splitter`](https://github.com/stellar-crucible/soroban-testkit/tree/main/examples/royalty_splitter), a workspace member you can run.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/royalty_splitter</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-royalty-splitter</span></div>
</div>

## The contract

The splitter stores the token, the schedule and the running totals. `deposit` pulls tokens into the contract and updates one global counter. `claim` computes a shareholder's lifetime entitlement from `total_deposits * share_bps / 10_000` and pays only the delta since their last claim. No loop over shareholders runs inside a deposit or claim, so a large schedule cannot block withdrawals with an out-of-gas loop.

```rust
pub fn init(
    env: Env,
    admin: Address,
    token: Address,
    shareholders: Vec<(Address, u32)>,
) -> Result<(), Error>
```

- Shares must be non-zero, unique and sum to exactly `10_000` basis points.
- `deposit(from, amount)` transfers `amount` from `from` to the contract and emits `Deposited`.
- `claim(holder)` pays the accrued delta, updates the per-holder map and emits `Claimed`.
- `dust()` returns `total_deposits - total_claimed`, the floor-division remainder that stays in the contract.
- Views: `claimable(holder)`, `share_of(holder)`, `total_deposits()`, `total_claimed()`, `shareholder_count()`.

### Pull-payment accounting

Each claim is computed from lifetime revenue, not from a running reward-per-share accumulator:

1. `entitlement = total_deposits * bps / 10_000`
2. `owed = entitlement - already_claimed`
3. Reject with `NothingToClaim` when `owed <= 0`.

Rounding down on each division leaves at most one unit of dust per shareholder. A test proves that with three shareholders the dust never exceeds two units, and a property test proves that cumulative claims never exceed total deposits.

## Storage layout

| Key | Tier | Purpose |
| --- | --- | --- |
| `initialized`, `admin`, `token` | Instance | Configuration |
| `total_deposits`, `total_claimed` | Instance | Global accounting |
| `shares` | Persistent | `Map<Address, u32>` schedule |
| `claimed` | Persistent | `Map<Address, i128>` lifetime claims |

`assert_storage_tier!` pins each key to its tier. `StorageSnapshot::diff` proves that a deposit rewrites only `total_deposits`, while a claim rewrites `claimed` and `total_claimed`.

## Test suite

The suite is split across four files:

- `tests/fixtures.rs` — schedule setup, validation errors, single and multi-deposit accrual, proportional claims, incremental claims and dust preservation.
- `tests/assert.rs` — event matcher assertions on `Configured`, `Deposited` and `Claimed`, event log over a deposit/claim sequence, authorization assertions and a real authorization failure.
- `tests/budget_storage.rs` — CPU and memory ceilings for `deposit`, `claim` and views, a parseable ceiling failure, a baseline drift check, storage tier assertions, snapshot diffs and the committed `budget.json` baseline tests.
- `tests/proptest.rs` — property tests with `soroban-testkit-generators`: cumulative claims never exceed deposits, each claim equals the floor of its basis-point share, repeated deposits and claims preserve conservation, and ledger time/sequence do not change accrual.

### Budget baseline

The contract ships `examples/royalty_splitter/budget.json`. Two `#[ignore]`d tests record and enforce it:

```bash
cargo test -p soroban-testkit-example-royalty-splitter --test budget_storage -- --ignored budget_baseline_records_current_costs
cargo test -p soroban-testkit-example-royalty-splitter --test budget_storage -- --ignored budget_baseline_rejects_drifted_costs
```

## Running it

```bash
cargo test -p soroban-testkit-example-royalty-splitter
cargo clippy -p soroban-testkit-example-royalty-splitter --all-targets -- -D warnings
```
