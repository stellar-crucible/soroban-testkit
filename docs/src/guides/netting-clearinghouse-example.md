# Worked Example: Multilateral Netting Clearinghouse

A clearinghouse that accepts bilateral obligations between participants and settles only the net positions. If A owes B 100 and B owes A 40, settlement moves 60 from A to B instead of executing both transfers. A ring of equal obligations settles with no token transfers at all. Everything here is real code in [`examples/netting_clearinghouse`](https://github.com/stellar-crucible/soroban-testkit/tree/main/examples/netting_clearinghouse), a workspace member you can run.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/netting_clearinghouse</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">42 passing (1 ignored recorder)</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-netting-clearinghouse</span></div>
</div>

## The contract

`NettingClearinghouse` is a `#![no_std]` Soroban contract with one instance per settlement batch.

| Function | Role |
|----------|------|
| `initialize(admin)` | Sets the admin that triggers settlement |
| `submit_obligation(debtor, creditor, token, amount)` | Records a debt; the debtor must authorize |
| `get_obligation(id)` | Reads one obligation |
| `obligation_count()` | Returns the number of submitted obligations |
| `net_position(participant, token)` | Computes the participant's net position in one token |
| `settle(token, participants)` | Validates zero-sum, transfers net amounts, marks settled |
| `is_settled()` | Reports whether the batch has settled |

A positive `net` means the participant receives tokens; a negative `net` means they pay. Obligations are stored in persistent storage keyed by id, while the admin, next id, and settled flag live in instance storage.

### Netting math

For a token, a participant's net is the sum of amounts where they are creditor minus the sum of amounts where they are debtor. Across all participants in the batch, every obligation adds once to one participant's net and subtracts once from another, so the sum of nets is always zero. `validate_zero_sum` checks this before any transfer runs. If the caller passes a participant set that is missing a counterparty, the nets do not sum to zero and `settle` returns `NetMismatch` before touching token balances.

### Atomic settlement and rollback

`settle` first computes every net and validates zero-sum. Then it pulls the net debit from each net debtor into the contract and pays each net creditor. A failure during any transfer traps the invocation; Soroban's default transaction rollback restores balances, obligation flags, and the settled flag, so partially executed settlement cannot persist.

## The test suite

The suite is split across four files, each exercising a Testkit crate.

| File | Focus |
|------|-------|
| `tests/fixtures.rs` | Lifecycle and net computation through a `TestContextBuilder` fixture from `soroban-testkit-fixtures`: submission, id sequencing, bilateral and multilateral nets, ring netting, token isolation, validation errors |
| `tests/assert.rs` | Authorization checks with `soroban-testkit-assert`: balance conservation via `assert_balance_conserved!`, transfer event counts via `assert_event_topic_count!`, and default rollback on failed settlement |
| `tests/budget_storage.rs` | Resource and storage checks through `soroban-testkit-core`: `BudgetGuard` ceilings, a committed `budget.json` baseline checked with `BudgetBaseline`, and `StorageSnapshot` tier placement |
| `tests/proptest.rs` | Randomized properties using `soroban-testkit-generators`: nets sum to zero, net credits equal net debits, settlement matches net positions, tokens are conserved, and the clearinghouse ends with a zero balance |

### Budget baseline

`budget.json` records the measured CPU and memory cost of the three hot paths:

| Case | What it measures |
|------|------------------|
| `submit_obligation` | Recording one obligation and appending its id |
| `settle` | Pulling from one net debtor and paying one net creditor |
| `net_position` | Scanning obligations for one participant and token |

The baseline test asserts each case stays under fixed ceilings and within 10% of the committed baseline. Regenerate the file when costs intentionally change:

```bash
cargo test -p soroban-testkit-example-netting-clearinghouse --test budget_storage \
  record_budget_baseline -- --ignored
```

### Storage tiers

`StorageSnapshot` confirms the design: `Obligation(id)` and `ObligationIds` are persistent entries, while `Admin` and `Settled` are instance entries. A view call (`net_position`, `get_obligation`) leaves storage unchanged, and settlement modifies the obligation entries and the settled flag.

### Property: exact token conservation

The property suite generates random obligation sets and asserts:

- the sum of all participant nets for the token is zero;
- the sum of net credits equals the sum of net debits;
- after settlement, every participant's balance changes by exactly their net;
- the contract holds no residual tokens;
- the total token supply across participants and the contract is unchanged.

A four-party, five-obligation property uses the `token_amount` strategy from `soroban-testkit-generators` to widen the randomized input space, and a separate property checks that a generated amount round-trips through net computation and settlement exactly.
