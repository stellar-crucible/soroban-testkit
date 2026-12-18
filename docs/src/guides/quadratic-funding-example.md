# Worked Example: Quadratic Funding Grant Pool

This guide walks through `examples/quadratic_funding`, a `#![no_std]` contract
that runs a public-goods matching round. Donors fund registered projects during
a fixed window, then a matching pool is split in proportion to the square of the
sum of square roots of individual donations.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/quadratic_funding</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-quadratic-funding</span></div>
</div>

## Contract model

- `initialize(admin, token, matching_pool, start, end)` opens a round.
- `register_project(owner, project_id)` registers a project before the deadline.
- `donate(donor, project_id, amount)` escrows tokens and adds
  `isqrt(amount)` to the project's square-root sum. Each donor is capped at
  `DONOR_CAP` per project to resist Sybil splitting of a single wallet.
- `finalize()` runs after `end`. Each project weight is
  `sqrt_sum * sqrt_sum`. Matching is
  `matching_pool * weight / total_weight`, rounded down. The floor dust stays
  in the contract, so total matching never exceeds the pool.
- `claim(project_id)` pays the owner direct donations plus matching once.

`isqrt` uses Newton's method on `u128`. `matching_for_weight` clamps weights at
the total so the helper cannot pay more than the pool.

## Four-file test split

| File | Crate | Focus |
|------|-------|-------|
| `tests/fixtures.rs` | `soroban-testkit-fixtures` | Round setup, registrations, donations, finalization, claims |
| `tests/assert.rs` | `soroban-testkit-assert` | Auth, duplicate ids, caps, round window, claim rules |
| `tests/budget_storage.rs` | `soroban-testkit-core` | `BudgetGuard` ceilings, committed `budget.json`, storage tiers |
| `tests/proptest.rs` | `soroban-testkit-generators` + `proptest` | Payout conservation, rounding dust, `isqrt` floor bounds |

## Property tests

The key invariant is that the sum of all project payouts never exceeds direct
donations plus the matching pool, and `finalize` never reverts on rounding dust.
A second property runs `finalize` with a tiny pool and four donations to prove
that the sum of matching amounts never exceeds the pool and the leftover stays
in escrow.

## Budget baseline

`examples/quadratic_funding/budget.json` records `register_project`, `donate`,
`finalize`, and `claim`. Tests assert each cost stays inside a ceiling and
within 10% of the committed baseline. Re-record deliberately with:

```sh
cargo test -p soroban-testkit-example-quadratic-funding --test budget_storage -- --ignored
```

## Storage tiers

`Project`, `ProjectIds`, and round configuration live in instance storage.
`Project(id)` and `Donation(project, donor)` entries live in persistent storage.
No temporary entries are written.

## Running it

```sh
cargo test -p soroban-testkit-example-quadratic-funding
cargo clippy -p soroban-testkit-example-quadratic-funding --all-targets -- -D warnings
```
