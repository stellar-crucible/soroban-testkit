# Worked Example: Parimutuel Wagering Pool

The `examples/parimutuel_pool` crate is a `no_std` multi-outcome parimutuel
wagering contract with cutoff enforcement, configurable protocol fee rake, and a
zero-winner refund fallback. Bettors stake tokens on mutually exclusive
outcomes before `cutoff_ledger`.

```rust
let pool_id = env.register(ParimutuelPool, ());
let pool = ParimutuelPoolClient::new(&env, &pool_id);
pool.initialize(&admin, &oracle, &treasury, &token_id);
pool.create_pool(&admin, &1, &3, &50, &500);

pool.place_bet(&bettor_a, &1, &0, &2_000);
pool.place_bet(&bettor_b, &1, &1, &8_000);
```

After `cutoff_ledger`, the authorized oracle finalizes the winning outcome.
If at least one wager was placed on the winning outcome, the contract deducts
the configured rake (`rake_bps` up to 2000 bps) to the treasury and distributes
the remaining pool proportionally to winning bettors. If no wagers were placed
on the winning outcome, `zero_winner_refund` activates with zero rake so all
bettors can reclaim their exact original stakes.

## Testkit coverage

The four integration-test files exercise pool creation, multi-outcome wagering,
cutoff enforcement, oracle finalization, zero-winner refund fallback, winner
payouts, auth and event assertions, gas ceilings with a committed `budget.json`,
storage tier placement, TTL inspection, and property tests proving that total
winner payouts plus rake never exceed the total wagered pool.

```bash
cargo test -p soroban-testkit-example-parimutuel-pool
cargo test -p soroban-testkit-example-parimutuel-pool --test budget_storage -- --ignored record_budget_baseline
```
