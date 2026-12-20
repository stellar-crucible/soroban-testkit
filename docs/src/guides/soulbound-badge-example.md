# Worked Example: Soulbound Reputation Badge

The `examples/soulbound_badge` crate is a `no_std` credential contract for
issuer-controlled KYC, reputation, or contributor badges. The configured
issuer mints unique badge IDs with a holder, metadata string, and expiry ledger;
only that issuer may revoke them.

```rust
let badge_id = env.register(SoulboundBadge, ());
let badge = SoulboundBadgeClient::new(&env, &badge_id);
badge.initialize(&issuer);
badge.mint(&issuer, &holder, &id, &expires_at, &metadata);

assert!(badge.is_active(&id));
badge.revoke(&issuer, &id);
assert!(!badge.is_active(&id));
```

A badge is active only if it exists, has not been revoked, and the current
ledger is no later than its expiry ledger. Transfer attempts are rejected
unconditionally, including attempts by the issuer. `badge(id)` returns the
holder and metadata record; `balance_of(holder)` counts issued badge IDs,
including those that have since expired or been revoked.

## Testkit coverage

The four integration-test files exercise issuer authorization, strict
non-transferability, expiry and revocation, holder metadata, event and error
assertions, gas ceilings and a committed `budget.json`, persistent badge
records versus instance issuer configuration, TTL inspection, and properties
that prove transfers never change ownership and inactive badges never validate.

```bash
cargo test -p soroban-testkit-example-soulbound-badge
cargo test -p soroban-testkit-example-soulbound-badge --test budget_storage -- --ignored record_budget_baseline
```
