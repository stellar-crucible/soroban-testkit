# Worked Example: European Options Vault

The `examples/options_vault` crate models a collateralized European call or put
with a single buyer claim per series. The writer locks collateral in a Stellar
asset contract when creating the series; the buyer's premium is transferred to
the writer when the claim is minted. An authorized oracle can publish one
settlement price after expiry.

## Create, purchase, settle

```rust
let vault_id = env.register(OptionsVault, ());
let vault = OptionsVaultClient::new(&env, &vault_id);
vault.initialize(&oracle);

// A covered call locks `amount` units of its collateral asset.
vault.create_series(
    &writer,
    &series_id,
    &SeriesTerms {
        collateral_token: underlying_token,
        kind: OptionKind::Call,
        strike,
        amount,
        expiry: expiry_timestamp,
    },
);
vault.mint_option(&buyer, &series_id, &premium);

// After the expiry timestamp, only the configured oracle may publish a price.
vault.set_oracle_price(&oracle, &series_id, &settlement_price);
let result = vault.settle(&series_id);
assert_eq!(result.buyer_payoff + result.writer_return, amount);
```

A put locks `strike * amount` units of the collateral token. Calls pay an
in-the-money amount denominated in the covered asset; puts pay
`max(strike - price, 0) * amount`. In both cases the buyer payoff and writer
return sum to the locked amount. An out-of-the-money series returns all locked
collateral to the writer. Settlement is permissionless after the configured
oracle has submitted the price and can occur only once.

## Testkit coverage

The four test files cover series lifecycle, ITM and OTM settlement,
collateral/premium/payoff transfers, authorization and emitted events, gas
ceilings and the committed `budget.json`, persistent storage placement, and
property tests for non-negative payouts and collateral conservation.

```bash
cargo test -p soroban-testkit-example-options-vault
cargo test -p soroban-testkit-example-options-vault --test budget_storage -- --ignored record_budget_baseline
```
