# Merkle Airdrop Distributor Worked Example

This guide walks through `examples/merkle_airdrop`, a distributor that commits every recipient and allocation into one 32-byte Merkle root. The admin funds the contract with the whole pool at initialization. A recipient claims by presenting a Merkle proof; a packed bitmap marks each leaf as claimed, so no recipient can claim twice while the ledger storage stays one word per 32 leaves. Claims stay open until a deadline. After it passes, the admin can claw back whatever was never claimed, leaving every claimed allocation with its recipient. Every storage write extends its entry's TTL to the configured target.

The suite has 49 tests across 4 files, plus two `#[ignore]`d budget-baseline tests, and uses all four workspace crates.

## The contract

One `#![no_std]` contract, `MerkleAirdrop`, stores its configuration and lifetime counters in instance storage and one bitmap word per 32 leaves in persistent storage:

| Item | Role |
|------|------|
| `MerkleAirdrop` | Verifies proofs, sets bitmap bits, pays claims, and claws back the remainder after the deadline |
| Airdrop token | A Stellar Asset Contract that holds the funded pool and pays claims |
| Instance keys | `Config`, `TotalClaimed`, `TotalClawedBack`, `ClawedBack` |
| `ClaimBitmap(word)` | One persistent `u32` per 32 leaf indices; bit `index % 32` marks leaf `index` claimed |

```rust
use soroban_testkit_example_merkle_airdrop::*;

let token = env.register_stellar_asset_contract_v2(admin.clone()).address();
let contract_id = env.register(MerkleAirdrop, ());
let airdrop = MerkleAirdropClient::new(&env, &contract_id);

airdrop.initialize(&AirdropConfig {
    admin: admin.clone(),
    token: token.clone(),
    root: root.clone(),
    total_allocation: 8_000 * ONE,
    claim_deadline: 1_700_000_000 + 30 * 86_400,
    ttl_threshold: 1_000,
    ttl_extend_to: 100_000,
});
```

## Protocol mechanics

### Merkle leaves, nodes, and proofs

The leaf hash commits to the index, the full recipient address, and the amount, with a domain-separation prefix:

```text
leaf(index, recipient, amount) = sha256(0x00 || index_be_u32 || recipient.to_xdr() || amount_be_i128)
node(left, right)              = sha256(0x01 || sorted(left, right))
```

Children are sorted before hashing and every node is prefixed with `0x01`, so a proof is just the ordered sibling list from the leaf level up to the root — no position bits are needed, and a leaf cannot be replayed as an inner node. A single-leaf tree has `root == leaf` and an empty proof. The public helpers `hash_leaf`, `hash_pair`, and `verify_proof` let tests and off-chain tooling build trees with exactly the contract's hashing.

`claim(recipient, index, amount, proof)` recomputes the leaf from the arguments, walks the proof to the root, and rejects any mismatch with `InvalidProof`. The proof only verifies for the exact `(index, recipient, amount)` triple committed at initialization.

### Packed claim bitmaps

Claim state is one `u32` per 32 leaves:

```text
word = index / 32
bit  = index % 32
```

Claiming checks `word & (1 << bit)` and sets it before moving tokens. A second claim of the same index is rejected with `AlreadyClaimed`, and `is_claimed(index)` and `bitmap_word(word)` expose the state. 32 leaves per word keeps the persistent footprint tiny even for thousands of recipients: a 1,000-recipient airdrop needs 32 words, not 1,000 entries.

### Deadline and admin clawback

Claims are accepted while `now <= claim_deadline`. After the deadline, claims fail with `ClaimPeriodEnded` and the admin can call `clawback(admin)` once to receive:

```text
refund = total_allocation - total_claimed
```

Clawback before or at the deadline is refused with `ClaimPeriodActive`, a non-admin is refused with `NotAdmin`, and a second clawback is refused with `AlreadyClawedBack`. When every allocation was claimed the call succeeds with `0` and moves no tokens.

**The pool is fully accounted for.** After any subset of claims and a clawback, `total_claimed + total_clawed_back == total_allocation`, every claiming recipient holds exactly their allocation, unclaimed recipients hold nothing, and the contract holds nothing. `tests/proptest.rs` proves this over random allocation lists and claim subsets.

### TTL extension

`AirdropConfig` carries `ttl_threshold` and `ttl_extend_to`. Initialization extends the instance entry, and every claim extends both the instance entry and the touched bitmap word with `extend_ttl(threshold, extend_to)`. A long claim window stays live without a separate keeper transaction: when a bitmap word drops below the threshold, the next claim in that word restores it to `ttl_extend_to`.

### Error conditions

| Error | Cause |
|-------|-------|
| `AlreadyInitialized` | Calling `initialize` twice |
| `NotInitialized` | Using the distributor before initialization |
| `InvalidParameter` | Non-positive allocation, deadline not in the future, zero TTL threshold, or `ttl_extend_to < ttl_threshold` |
| `InvalidAmount` | Zero or negative claim amount |
| `InvalidProof` | Proof does not verify the exact `(index, recipient, amount)` leaf against the root |
| `AlreadyClaimed` | Claiming a leaf index whose bitmap bit is already set |
| `ClaimPeriodEnded` | Claiming after the deadline |
| `ClaimPeriodActive` | Clawback before or at the deadline |
| `NotAdmin` | Clawback from an address other than the configured admin |
| `AlreadyClawedBack` | Clawing back a second time |
| `Overflow` | Checked arithmetic outside the supported range, or claims past the funded pool |

## Test suite structure

```text
examples/merkle_airdrop/tests/
├── common/mod.rs      # the `Airdrop` fixture, Merkle tree builder, and proof generator
├── fixtures.rs        # soroban-testkit-fixtures — proofs, bitmaps, deadlines, clawback (23 tests)
├── assert.rs          # soroban-testkit-assert — events, auth, balance conservation (10 tests)
├── budget_storage.rs  # soroban-testkit-core — budgets, budget.json baseline, tiers, TTL (11 tests + 2 ignored)
└── proptest.rs        # soroban-testkit-generators + proptest — double-claim and conservation properties (5 properties)
```

### The `Airdrop` fixture (`tests/common/mod.rs`)

`Airdrop::new()` deploys the token and contract, builds a four-leaf tree with allocations of 1,000, 2,500, 500, and 4,000 units (8,000 units total), mints the admin `FUNDING + total_allocation`, and initializes the distributor. `Airdrop::with_amounts(&[...])` builds an airdrop of any size — the bitmap-word tests use 33 recipients and the single-recipient test uses one. `Airdrop::deployed(...)` leaves the contract uninitialized for parameter tests. `merkle_root_and_proofs` builds the tree with the contract's own `hash_pair`, duplicating an odd last node at each level, and returns one `Vec<BytesN<32>>` proof per leaf.

### 1. Fixtures (`tests/fixtures.rs`)

Pins the full lifecycle: initialization stores every config field and moves the pool; double initialization and invalid parameters are rejected; an uninitialized contract refuses claims. A valid claim sets the bitmap bit, pays the recipient, and updates `total_claimed` and `remaining`. Re-claiming the same index returns `AlreadyClaimed`. Two recipients in one word set bits `0b11` in a single persistent entry, while index 32 lands in a second word alongside index 0. Wrong amounts, wrong recipients, forged siblings, empty proofs on multi-leaf trees, and another leaf's proof all fail with `InvalidProof` and leave state untouched. Claims at the deadline succeed; claims one second later fail with `ClaimPeriodEnded`. Clawback after expiry refunds the unclaimed remainder, succeeds with zero when everything was claimed, is refused before or at the deadline, is refused for a non-admin, and is refused a second time.

### 2. Assertions (`tests/assert.rs`)

Initialization publishes a `fund` event and one token `transfer`; claims publish a `claim` event with `(index, amount)` and one transfer; clawback publishes a `clawback` event with `(clawed_back, claimed)` and one transfer unless the refund is zero. The tests pin payloads with `EventMatcher`, prove that failed claims and double claims emit nothing, and use `EventLog` across a claim → claim → clawback lifecycle. `assert_auth_matches!` proves `initialize`, `claim` and `clawback` each require their actor with the exact arguments, and `assert_balance_conserved!` shows claims and clawback only move tokens between the contract, recipients, and admin.

### 3. Budget, storage, and TTL (`tests/budget_storage.rs`)

`initialize`, `claim` and `clawback` each run under a `BudgetGuard` with CPU and memory ceilings. Storage is pinned with `StorageSnapshot` diffs and `assert_storage_tier_count!`:

* initialization writes exactly four instance entries and no persistent entries;
* the first claim adds one persistent bitmap word; another claim in the same word rewrites it in place;
* a claim at index 32 adds a second persistent word;
* clawback rewrites the instance counters in place and adds nothing;
* storage stays in the instance and persistent tiers only, and `StorageFragmentationAnalyzer` reports over it.

TTL is checked with `TtlInspector`: after a claim, the bitmap word's TTL is live and at least the configured threshold; moving the ledger below the threshold and claiming another leaf in the same word extends it to exactly `ttl_extend_to`. Initialization leaves the instance entry live and above the threshold.

`examples/merkle_airdrop/budget.json` records the costs of `initialize`, `claim`, and `clawback`. Two `#[ignore]`d tests record and enforce it:

```bash
cargo test -p soroban-testkit-example-merkle-airdrop --test budget_storage \
    budget_baseline_records_current_costs -- --ignored --exact
cargo test -p soroban-testkit-example-merkle-airdrop --test budget_storage \
    budget_baseline_rejects_drifted_costs -- --ignored --exact
```

### 4. Properties (`tests/proptest.rs`)

Allocation lists are generated from `soroban_testkit_generators::strategies::token_amount()` and forged sibling hashes from `byte_array_32()`.

| Property | Invariant |
|----------|-----------|
| `prop_no_recipient_can_claim_twice` | Repeated claims for a leaf return `AlreadyClaimed`, the bitmap bit stays set, and the lifetime total and balances count each allocation once |
| `prop_claimed_plus_clawed_back_equals_the_funded_pool` | Whatever subset claims, clawback returns exactly the unclaimed remainder and `total_claimed + total_clawed_back == total_allocation` |
| `prop_forged_proof_is_rejected` | A proof extended with a random sibling is rejected and changes no state |
| `prop_wrong_amount_is_rejected` | Any amount other than the committed one fails proof verification and changes no state |
| `prop_clawback_only_after_the_deadline` | Clawback is refused up to and including the deadline and succeeds for every later timestamp |

## Running it

```bash
cargo test -p soroban-testkit-example-merkle-airdrop
cargo clippy -p soroban-testkit-example-merkle-airdrop --all-targets -- -D warnings
```
