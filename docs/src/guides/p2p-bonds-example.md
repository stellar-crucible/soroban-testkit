# Worked Example: P2P Bonds

A collateralized peer-to-peer fixed-rate bond market. A borrower locks collateral and offers a discount bond; a lender underwrites it by paying the discounted price; at maturity the borrower repays face value and recovers collateral, or the lender seizes collateral after maturity.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/p2p_bonds</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-p2p-bonds</span></div>
</div>

## Lifecycle

```text
Created -> Active -> Repaid
                  \-> Liquidated (after maturity)
```

| Function | Auth | Effect |
| --- | --- | --- |
| `init(admin, token)` | none | Stores the settlement token |
| `issue_bond(borrower, face, collateral, discount_bps, maturity)` | borrower | Locks collateral and records a `Created` bond |
| `underwrite_bond(lender, id)` | lender | Lender pays the discounted price; borrower receives it |
| `repay_bond(borrower, id)` | borrower | Early or at maturity: pays face to lender and recovers collateral |
| `seize_collateral(lender, id)` | lender | Only after maturity: transfers collateral to the lender |

The fixed-rate price is `face * (10_000 - discount_bps) / 10_000`. Early repayment is allowed at any time up to and including maturity and costs the same face value, so the fixed rate does not depend on the repayment date. A repayment after maturity is rejected with `Matured`; a seizure before maturity is rejected with `NotMatured`.

## Storage layout

| Key | Tier | Purpose |
| --- | --- | --- |
| `initialized`, `admin`, `token`, `next_id` | Instance | Configuration and id counter |
| `total_funded`, `total_repaid`, `total_collateral_locked`, `total_collateral_seized` | Instance | Running totals |
| `bonds` | Persistent | `Map<u64, Bond>` state |

## Test suite

- `tests/fixtures.rs` — issuance, collateral locking, pricing, underwriting, early and on-time repayment, post-maturity seizure, maturity boundaries, status guards and every error path.
- `tests/assert.rs` — `EventMatcher` and `EventLog` over the bond lifecycle, authorization assertions for each action, and read-only silence.
- `tests/budget_storage.rs` — cost ceilings for issue, underwrite and repay, parseable ceiling failures, baseline drift checks, storage tier assertions, snapshot diffs and the committed `budget.json` tests.
- `tests/proptest.rs` — property tests with `token_amount()`: every bond settles to full lender repayment with zero stuck tokens, every bond settles to collateral transfer with zero stuck tokens, settlement choice conserves tokens, and the discounted price stays between one and face value.

After either settlement path the contract's token balance is exactly zero: collateral is returned or seized, and the lender's face payment is forwarded in the same transaction. The property tests assert that no bond leaves idle tokens behind.

### Budget baseline

`examples/p2p_bonds/budget.json` records the `repay_bond` hot path:

```bash
cargo test -p soroban-testkit-example-p2p-bonds --test budget_storage -- --ignored budget_baseline_records_current_costs
cargo test -p soroban-testkit-example-p2p-bonds --test budget_storage -- --ignored budget_baseline_rejects_drifted_costs
```

## Running it

```bash
cargo test -p soroban-testkit-example-p2p-bonds
cargo clippy -p soroban-testkit-example-p2p-bonds --all-targets -- -D warnings
```
