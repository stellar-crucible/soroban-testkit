# Worked Example: Decentralized Rent-to-Own NFT Rental

The `examples/nft_rental` crate is a `no_std` collateralized NFT leasing and
rent-to-own contract. A lessor lists an owned NFT with a fixed rental fee,
collateral deposit, ledger duration, and optional buyout price. A lessee
escrows `rent_fee + collateral` to activate usage rights for the lease window.

```rust
let rental_id = env.register(NftRental, ());
let rental = NftRentalClient::new(&env, &rental_id);
rental.initialize(&admin, &token_id);
rental.mint_nft(&admin, &lessor, &1);
rental.create_listing(&lessor, &1, &100, &500, &20, &1_000);

rental.lease_nft(&lessee, &1);
assert!(rental.has_usage_rights(&lessee, &1));
rental.return_nft(&lessee, &1);
assert!(rental.has_usage_rights(&lessor, &1));
```

If the lessee returns the NFT on or before `expires_at`, the rental fee is paid
to the lessor and the collateral is refunded to the lessee. If rent-to-own
buyout is enabled (`buyout_price > 0`), the lessee may pay the buyout price
before expiry to claim legal ownership and recover their collateral. If the
lease expires without return or buyout, the lessor may reclaim both the rent
and collateral from escrow, while lessee usage rights expire automatically.

## Testkit coverage

The four integration-test files exercise listing creation, rent and
collateral escrow, active-lease usage checks, timely return, rent-to-own
buyout, post-expiry collateral reclaim, event and auth assertions, gas ceilings
with a committed `budget.json`, persistent vs. instance storage tiers, TTL
inspection, and property tests proving that lessee rights never persist past
expiry and escrowed deposits settle strictly between lessor and lessee.

```bash
cargo test -p soroban-testkit-example-nft-rental
cargo test -p soroban-testkit-example-nft-rental --test budget_storage -- --ignored record_budget_baseline
```
