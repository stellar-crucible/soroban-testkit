# Worked Example: RWA Compliance Allowlist

The `examples/rwa_allowlist` crate is a `no_std` SEP-41 compatible tokenized
Real-World Asset (RWA) contract with an on-chain compliance allowlist and
transfer hook. A compliance officer manages investor KYC status, jurisdiction
restrictions, per-investor holding caps, and account freezes.

```rust
let rwa_id = env.register(RwaAllowlist, ());
let rwa = RwaAllowlistClient::new(&env, &rwa_id);
rwa.initialize(&admin, &officer, &name, &symbol, &7, &10_000);
rwa.set_kyc(&officer, &alice, &840, &0);
rwa.set_kyc(&officer, &bob, &826, &0);

rwa.mint(&admin, &alice, &5_000);
assert!(rwa.can_transfer(&alice, &bob, &1_000));
rwa.transfer(&alice, &bob, &1_000);
```

Both `mint` and `transfer` / `transfer_from` enforce that participants are
KYC-verified, not frozen, not in a blocked jurisdiction, and that the
recipient's resulting balance does not exceed their `holding_cap`. The
compliance officer can also execute `forced_recovery` to move tokens from a
frozen or revoked address to a compliant recovery address.

## Testkit coverage

The four integration-test files exercise KYC allowlist management, transfer
compliance hooks, per-investor holding caps, jurisdiction blocking,
freeze/unfreeze, forced legal recovery, SEP-41 allowances and burns, auth and
event assertions, gas ceilings with a committed `budget.json`, storage tier
placement, TTL inspection, and property tests proving unverified or frozen
addresses can never send or receive tokens and holding caps are never breached.

```bash
cargo test -p soroban-testkit-example-rwa-allowlist
cargo test -p soroban-testkit-example-rwa-allowlist --test budget_storage -- --ignored record_budget_baseline
```
