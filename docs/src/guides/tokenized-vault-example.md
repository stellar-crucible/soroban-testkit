# Worked Example: Tokenized Yield Vault

This guide walks through `examples/tokenized_vault`, an ERC-4626 style
`#![no_std]` vault that guards against first-depositor inflation attacks with
virtual share and asset offsets and conservative rounding.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/tokenized_vault</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-tokenized-vault</span></div>
</div>

## Contract model

The vault tracks `total_shares` and the asset balance held by the contract.
Conversions include virtual offsets: `VIRTUAL_SHARES = 1_000` and
`VIRTUAL_ASSETS = 1`.

- `convert_to_shares` rounds down on deposit:
  `assets * (total_shares + 1_000) / (total_assets + 1)`.
- `convert_to_shares_ceil` rounds up on withdraw.
- `convert_to_assets` rounds down on redeem.
- `convert_to_assets_ceil` rounds up on mint.

Entry points:

- `deposit(depositor, assets) -> shares`
- `mint(caller, shares) -> assets`
- `withdraw(owner, assets) -> shares`
- `redeem(owner, shares) -> assets`
- `harvest(caller, amount)` lets the admin transfer yield into the vault
- preview functions mirror each conversion for off-chain quotes

## Why the offsets stop the inflation attack

An attacker deposits 1 stroop and receives 1,000 shares, then donates a large
amount directly to the vault to inflate the share price. A later depositor
either receives zero shares (the deposit is rejected) or receives shares priced
at the inflated rate. Because the virtual offsets stay in the denominator, the
attacker's redeemable assets are always at most what the attacker put in.

## Four-file test split

| File | Crate | Focus |
|------|-------|-------|
| `tests/fixtures.rs` | `soroban-testkit-fixtures` | Deposit, mint, withdraw, redeem, harvest flows |
| `tests/assert.rs` | `soroban-testkit-assert` | Auth, invalid amounts, insufficient shares, rounding direction |
| `tests/budget_storage.rs` | `soroban-testkit-core` | `BudgetGuard`, committed `budget.json`, share entry lifecycle |
| `tests/proptest.rs` | `soroban-testkit-generators` + `proptest` | Donation attack resistance, rounding bounds, conservation |

## Property tests

The headline property runs a donation attack with random donation and victim
deposit sizes. It proves the attacker never extracts more than the deposit plus
donation. Other properties check that the deposit-to-redeem round trip never
creates assets and that ceil/floor conversions differ by at most one stroop.

## Budget baseline

`examples/tokenized_vault/budget.json` records `deposit`, `mint`, `withdraw`,
and `redeem`. Re-record deliberately with:

```sh
cargo test -p soroban-testkit-example-tokenized-vault --test budget_storage -- --ignored
```

## Storage tiers

`ShareBalance(owner)` entries are persistent and removed when the balance
reaches zero. Vault configuration and `total_shares` live in instance storage.
No temporary entries are written.

## Running it

```sh
cargo test -p soroban-testkit-example-tokenized-vault
cargo clippy -p soroban-testkit-example-tokenized-vault --all-targets -- -D warnings
```
