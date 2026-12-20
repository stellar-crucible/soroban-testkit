# Worked Example: StableSwap Pegged-Asset AMM

The `examples/stableswap_amm` crate implements a two-asset pool for assets
expected to trade near parity. Unlike a constant-product pool, its
amplification-coefficient invariant is flatter around a balanced reserve ratio,
so small trades near the peg have less price impact. The pool uses actual
Stellar asset contracts for deposits, swaps, and withdrawals.

## Pool lifecycle

Initialize the pool with its admin, two distinct token contracts, amplification
coefficient, and fee in basis points. The coefficient is constrained to
`10..=5_000`; swap fees must be below 100%. The initial deposit mints shares
equal to the Newton-Raphson invariant `D`; later deposits mint shares in
proportion to their increase in `D`.

```rust
let pool_id = env.register(StableSwapPool, ());
let pool = StableSwapPoolClient::new(&env, &pool_id);
pool.initialize(&admin, &usdc_id, &eurc_id, &100, &30);

let shares = pool.deposit(&liquidity_provider, &1_000_000, &1_000_000);
let quote = pool.quote(&true, &10_000);
let paid = pool.swap(&trader, &true, &10_000);
assert_eq!(paid, quote);
```

Deposits and swaps transfer tokens into the pool contract; withdrawals transfer
the proportional reserve amounts back to the share owner. Fees remain in the
reserves. The pure `compute_d` and `quote_amount_out` functions are public for
testing arithmetic independently of a host invocation.

## Amplification ramp

The admin can ramp the amplification coefficient linearly to a target. A ramp
must last at least one day and no more than one year; an interrupted ramp starts
from the current interpolated value. `current_amp()` exposes the value used by
quotes and invariant calculations at the current ledger timestamp.

## Testkit coverage

The example's four integration-test files exercise fixtures and token
transfers, event and authorization assertions, gas ceilings and a committed
`budget.json`, storage tiers and TTL inspection, and property tests for
Newton-Raphson convergence, low slippage near the peg, non-negative fees, and a
non-decreasing invariant after swaps.

```bash
cargo test -p soroban-testkit-example-stableswap-amm
cargo test -p soroban-testkit-example-stableswap-amm --test budget_storage -- --ignored record_budget_baseline
```
