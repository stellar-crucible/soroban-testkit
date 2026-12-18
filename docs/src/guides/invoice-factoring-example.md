# Worked Example: Invoice Factoring

An on-chain receivable financing market. An issuer creates an invoice, the debtor confirms it, a liquidity provider buys it at a discount, and the debtor settles the face value at maturity. Late invoices can be marked as defaulted.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/invoice_factoring</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-invoice-factoring</span></div>
</div>

## Lifecycle

```text
Issued -> Confirmed -> Funded -> Settled
                            \-> Defaulted (after maturity)
```

| Function | Auth | Effect |
| --- | --- | --- |
| `init(admin, token, fee_bps)` | none | Stores config, rejects `fee_bps > 10_000` |
| `issue_invoice(issuer, debtor, amount, discount_bps, maturity)` | issuer | Creates an `Issued` invoice with a sequential id |
| `confirm_invoice(debtor, id)` | debtor | Only the named debtor can move it to `Confirmed` |
| `fund_invoice(lp, id)` | LP | LP pays the discounted price; issuer receives it immediately |
| `settle_invoice(debtor, id)` | debtor | Debtor pays face value; LP receives principal plus net yield; protocol takes `fee_bps` of the yield |
| `mark_default(caller, id)` | LP or admin | Only after maturity; marks a funded invoice `Defaulted` |

The discounted price is `amount * (10_000 - discount_bps) / 10_000`. At settlement, if `yield = amount - funded_amount`, then `protocol_fee = yield * fee_bps / 10_000` and `lp_payout = amount - protocol_fee`. Settlement is rejected with `InvoiceOverdue` after maturity; defaults are rejected with `NotOverdue` before it.

## Storage layout

| Key | Tier | Purpose |
| --- | --- | --- |
| `initialized`, `admin`, `token`, `fee_bps`, `next_id` | Instance | Configuration and id counter |
| `total_funded`, `total_repaid`, `total_lp_paid`, `total_fees` | Instance | Running totals |
| `invoices` | Persistent | `Map<u64, Invoice>` state |

## Test suite

- `tests/fixtures.rs` — config validation, issuance, debtor confirmation, discount pricing, funding, settlement, maturity boundaries, default handling and every error path.
- `tests/assert.rs` — `EventMatcher` and `EventLog` over the full invoice lifecycle, authorization assertions for each state transition, and read-only silence.
- `tests/budget_storage.rs` — cost ceilings for issue, fund and settle, parseable ceiling failures, baseline drift checks, storage tier assertions, snapshot diffs and the committed `budget.json` tests.
- `tests/proptest.rs` — property tests with `token_amount()`: repayments reconcile exactly to LP payouts plus fees, defaults leave zero stuck tokens, multiple settlements reconcile globally, and yield plus fee stay inside the funded-to-face range.

The key invariant is that `total_repaid == total_lp_paid + total_fees` and the contract's token balance returns to zero after every settlement. Because `fund_invoice` forwards the discounted price to the issuer, the contract holds no idle principal between funding and settlement.

### Budget baseline

`examples/invoice_factoring/budget.json` records the `settle_invoice` hot path. Record and enforce it deliberately:

```bash
cargo test -p soroban-testkit-example-invoice-factoring --test budget_storage -- --ignored budget_baseline_records_current_costs
cargo test -p soroban-testkit-example-invoice-factoring --test budget_storage -- --ignored budget_baseline_rejects_drifted_costs
```

## Running it

```bash
cargo test -p soroban-testkit-example-invoice-factoring
cargo clippy -p soroban-testkit-example-invoice-factoring --all-targets -- -D warnings
```
