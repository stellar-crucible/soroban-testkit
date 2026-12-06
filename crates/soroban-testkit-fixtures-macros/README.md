# soroban-testkit-fixtures-macros

Procedural macros backing `soroban-testkit-fixtures`' declarative mock contracts (`#[mock_contract]`).

Part of the [Stellar Crucible](https://github.com/stellar-crucible/soroban-testkit) testing toolkit for Soroban smart contracts.

## Usage

This crate is re-exported through `soroban-testkit-fixtures` and is not usually depended on directly. Enable declarative mock contracts via `soroban-testkit-fixtures`:

```rust
use soroban_testkit_fixtures::{mock_contract, MockContractBuilder};
```

See the [soroban-testkit documentation](https://stellar-crucible.github.io/soroban-testkit/) for worked examples and API reference.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](../../LICENSE) for details.
