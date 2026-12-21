# Mocking Dependency Contracts

A contract that calls another contract — a token, an oracle, a registry —
normally needs a second, hand-written contract in its tests that implements
the dependency's whole interface. `soroban-testkit-mock` generates that stub
from a trait instead.

```toml
[dev-dependencies]
soroban-testkit-mock = "0.4"
```

## Quick start

```rust
use soroban_sdk::{testutils::Address as _, Address, Env};
use soroban_testkit_mock::mock_contract;

#[mock_contract]
pub trait TokenInterface {
    fn transfer(from: Address, to: Address, amount: i128);
    fn balance_of(account: Address) -> i128;
}

#[test]
fn pays_when_solvent() {
    let env = Env::default();
    let token = MockTokenInterface::new(&env);
    token.expect_balance_of().returning(|_| 1000);
    token.expect_transfer().once();

    // ...register the contract under test and give it `token.address()`...

    assert_eq!(token.transfer_calls().len(), 1);
    token.verify();
}
```

`MockTokenInterface::new` takes the `Env` to register the mock contract in.

## What the macro generates

For a trait `T`, `#[mock_contract]` keeps the trait as written and adds:

| Item | What it is |
|------|------------|
| `MockTContract` | A real `#[contract]` exporting every trait function under the same name and argument types, plus its generated `MockTContractClient` |
| `MockT` | The handle: `new(&env)`, `address()`, `expect_*()`, `calls()`, `*_calls()`, `call_count()`, `verify()`, `checkpoint()`, `reset()` |
| `MockTCall` | An enum with one variant per function, holding that call's named arguments; `function()` returns the function name |
| `MockT{Function}Expectation` | The builder returned by `expect_{function}()` |

Because the mock is an ordinary contract, the contract under test calls it
exactly as it would call the real dependency, through `env.invoke_contract`, a
`#[contractclient]` client or the generated `MockTContractClient`.

### The `#[contractclient]` shape

Interfaces that other contracts call usually take `env: Env` first, so the SDK
can generate a client from them. `#[mock_contract]` accepts that shape too, and
stacks with `#[contractclient]`:

```rust
#[mock_contract]
#[contractclient(name = "OracleClient")]
pub trait Oracle {
    fn price(env: Env, asset: Symbol) -> i128;
}
```

When **every** function takes `env: Env` first, the mock contract implements
the trait itself (`impl Oracle for MockOracleContract`), so the compiler checks
that the mock matches the interface. Otherwise it exports an inherent
`#[contractimpl]` with the same functions, injecting the `env` parameter.

## Programming return values

Each `expect_*()` call adds an expectation. Configure it with:

| Method | Effect |
|--------|--------|
| `returning(\|a, b, …\| value)` | Compute the return value from references to the arguments |
| `returns(value)` | Return a clone of `value` |
| `with(a, b, …)` | Only handle calls whose arguments equal these |
| `withf(\|a, b, …\| bool)` | Only handle calls the predicate accepts |
| `times(n)` / `once()` / `never()` | Expect exactly `n` matching calls; checked by `verify()` |
| `at_least(n)` / `at_most(n)` | Expect `n` or more / `n` or fewer matching calls; combine them for a range |
| `returning_once(\|a, b, …\| value)` | Answer the next matching call with this closure, once; chain calls to build a sequence |
| `returns_once(value)` | Return `value` from the next matching call, once |
| `panicking_with(message)` | Panic with `message` on matching calls, so the caller sees the dependency trap |

When a call arrives, expectations are tried in creation order. The first whose
matcher accepts the arguments and whose upper limit (`times`, `once`, `never`,
`at_most`) is not yet reached handles the call. If all matching expectations are saturated, the last matching
one handles it anyway and its count goes over, so `verify()` reports the extra
call.

```rust
oracle.expect_price().with(xlm.clone()).returns(12);
oracle.expect_price().with(usdc.clone()).returns(100);

oracle.expect_price().times(1).returns(1); // first call
oracle.expect_price().returns(2);          // every call after that
```

### Sequential return values

`returning_once` and `returns_once` queue one answer each. A call uses the
oldest unused one; when the queue is empty the call falls through to
`panicking_with`, then to `returning`/`returns`:

```rust
oracle
    .expect_price()
    .returns_once(10)
    .returns_once(20)
    .returning_once(|asset| if *asset == xlm { 30 } else { 31 })
    .returns(99); // every call after the third

// 10, 20, 30, 99, 99, ...
```

A function with a return value whose queue ran out, with no `returning` or
`returns` after it, fails the call with
`mock Oracle::price has no return value left`. The closures passed to
`returning_once` are `FnOnce`, so they may move values out.

### Simulating a failing dependency

`panicking_with` makes the mock trap, which is what a caller sees when a real
dependency hits an assertion, runs out of budget or rejects its input:

```rust
oracle.expect_price().with(usdc.clone()).panicking_with("usdc feed halted");
oracle.expect_price().returns(12);

assert!(vault.try_value(&oracle.address(), &usdc, &1).is_err()); // trapped
assert_eq!(vault.value(&oracle.address(), &xlm, &1), 12);        // unaffected
```

The call is recorded and counted before the panic, so `times`, `at_least` and
the call history still see it. Queued `returning_once` answers run before the
panic, which models a dependency that works a few times and then fails:

```rust
oracle.expect_price().returns_once(1).panicking_with("drained");
```

A contract calling through a `try_*` client gets `Err` back. A direct call
from the test fails with the panic, and the message appears in the host's
diagnostic log (`caught panic 'usdc feed halted' ...`).

Functions returning `Result<T, E>` can return contract errors:

```rust
oracle.expect_checked_price().returns(Err(OracleError::Stale));
```

A function with a return value and **no matching expectation** panics inside
the mock. The host turns that into a failed invocation, so a `try_*` call
returns `Err` and a plain call fails the test with a message naming the
function. Functions returning `()` need no expectation: calls are recorded and
return.

## Inspecting calls

Every call is recorded before the expectation runs:

```rust
// Typed, per function: a Vec of argument tuples, oldest first.
assert_eq!(token.transfer_calls(), vec![(from.clone(), to.clone(), 200)]);
assert_eq!(token.balance_of_calls(), vec![(from.clone(),)]);

// Every call, in order, as an enum you can match on.
let calls = token.calls();
assert_eq!(calls[0].function(), "balance_of");
assert_eq!(calls[1], MockTokenInterfaceCall::Transfer { from, to, amount: 200 });
assert_eq!(token.call_count(), 2);
```

Each expectation also keeps the arguments of the calls *it* handled, which
tells you which branch of a matcher fired:

```rust
let large = token.expect_transfer().withf(|_, _, amount| *amount > 1_000);
let small = token.expect_transfer();

// ...exercise the contract...

assert_eq!(large.call_count(), 1);
assert_eq!(large.calls(), vec![(from.clone(), to.clone(), 5_000)]);
```

## Verifying expectations

`verify()` panics with a line per expectation whose call count is outside its
bounds. Each line names the bound that failed and lists every recorded call
to that function, so a missing or extra call is visible without a debugger:

```text
mock Oracle expectations not met:
  Oracle::price expectation #0: expected 2 call(s), got 1; recorded price calls: [(Symbol(XLM),)]
  Oracle::report expectation #0: expected at least 1 call(s), got 0; recorded report calls: []
  Oracle::checked_price expectation #1: expected between 1 and 2 call(s), got 3; recorded checked_price calls: [...]
```

A call no expectation matches fails with the arguments it was made with:
`unexpected call to mock Oracle::price with arguments (Symbol(DOGE),)`.

`checkpoint()` verifies and then clears every expectation and recorded call,
for tests that run in phases; `reset()` clears without verifying.

## Requirements and limits

- Trait functions must not take `self`, be generic or be `async`; the trait may
  only contain functions.
- Argument types must be `Clone + Debug + PartialEq` (all Soroban contract
  types are) and return types `Clone`, because calls are stored and compared.
- The generated code uses `std` — thread-local state and boxed closures — so
  use it from integration tests or a `#[cfg(test)]` module. To use it from a
  `#![no_std]` contract's unit tests, add `extern crate std;` to the test module.
- Each mock handle owns its state; dropping the handle forgets it, and any
  later call to that mock contract fails. Several mocks of the same trait in one
  environment are independent.

## How it works

The handle registers `MockTContract` with a constructor argument holding a
unique id, stored in the contract's instance storage. Expectations and call
history live in a thread-local registry keyed by that id. Each exported
function reads its id, records the call, picks an expectation, releases the
registry and then runs your closure, so a `returning` closure can safely read
the mock's state.
