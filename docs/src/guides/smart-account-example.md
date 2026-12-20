# Worked Example: Smart Account

A Soroban custom account built around `__check_auth`. It supports an owner key, scoped session keys with spend caps and expiry, signer rotation, and guardian-driven social recovery with a time delay.

<div class="tk-spec">
  <div class="tk-spec__item"><span class="tk-spec__key">Source</span><span class="tk-spec__value">examples/smart_account</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Crates</span><span class="tk-spec__value">fixtures · assert · core · generators</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Tests</span><span class="tk-spec__value">35+ across 4 files</span></div>
  <div class="tk-spec__item"><span class="tk-spec__key">Run</span><span class="tk-spec__value">cargo test -p soroban-testkit-example-smart-account</span></div>
</div>

## Custom account validation

The contract implements `soroban_sdk::auth::CustomAccountInterface`. Its `__check_auth` delegates to the public `verify_auth` entry point so tests can exercise the same validation directly through the generated client.

The signing digest is `sha256(key || payload)` over the 32-byte key and the 32-byte auth payload, computed with `env.crypto().sha256`. This representation keeps the worked example self-contained while still testing the validation shape a passkey or ed25519 signer would use: an unknown key is rejected with `InvalidSigner`, a wrong digest with `InvalidSignature`, and a session signature additionally checks existence, revocation and expiry.

```rust
#[contractimpl]
impl CustomAccountInterface for SmartAccount {
    type Signature = Signature;
    type Error = Error;

    fn __check_auth(
        env: Env,
        signature_payload: Hash<32>,
        signatures: Self::Signature,
        _auth_contexts: Vec<Context>,
    ) -> Result<(), Error> {
        Self::verify_auth(env, signature_payload, signatures)
    }
}
```

## Session keys

- `create_session(owner_key, payload, signature, session_key, limit, expires_at)` — owner-signed; rejects non-positive limits, non-future expiry and duplicate keys.
- `spend(session_key, recipient, amount)` — checks revocation, expiry and `spent + amount <= limit`, updates the stored counter, then transfers tokens to the recipient.
- `revoke_session(owner_key, payload, signature, session_key)` — owner-signed; marks the session revoked without resetting its counter.
- `session(key)` — reads the `Session { limit, spent, expires_at, revoked }` record.

Spend counters are monotonically non-decreasing. A rejected spend leaves the stored counter untouched, an expiry boundary is exclusive (`timestamp >= expires_at` is expired), and a revoked session never becomes usable again.

## Signer rotation and recovery

- `rotate_signer(owner_key, payload, signature, new_key)` — replaces the owner key and emits `SignerRotated`.
- `approve_recovery(guardian, new_signer)` — a guardian approves replacing the owner key. When approvals reach `guardians.len() / 2 + 1`, the contract arms execution at `timestamp + delay`.
- `execute_recovery(new_signer)` — permissionless after the delay; replaces the owner and clears the proposal.
- `cancel_recovery(owner_key, payload, signature)` — the owner clears a pending proposal before execution.

A proposal for a different signer restarts the approval round and clears any armed execution time. One guardian on a three-guardian account is not enough to arm recovery; the second approval sets `execute_after`. Calling `execute_recovery` before that time fails with `RecoveryNotReady`.

## Storage layout

| Key | Tier | Purpose |
| --- | --- | --- |
| `initialized`, `owner`, `token`, `guardians`, `threshold`, `delay`, `recovery` | Instance | Account configuration and pending recovery |
| `sessions` | Persistent | `Map<BytesN<32>, Session>` |

## Test suite

- `tests/fixtures.rs` — initialization, signature validation (valid, wrong digest, unknown owner, unknown session), session creation and guards, spend accounting at and past the cap, expiry, revocation, rotation and the full guardian recovery flow.
- `tests/assert.rs` — `EventMatcher` and `EventLog` over account, session and recovery events, guardian authorization assertions and read-only silence.
- `tests/budget_storage.rs` — cost ceilings for session creation, spend and rotation, parseable ceiling failures, baseline drift checks, storage tier assertions, snapshot diffs and the committed `budget.json` tests.
- `tests/proptest.rs` — property tests with generators: expired and revoked session keys are always rejected, over-cap spends are always rejected, spend counters never underflow or reset across random spend sequences, and rotation accepts only the new owner key.

### Budget baseline

`examples/smart_account/budget.json` records the `spend` hot path:

```bash
cargo test -p soroban-testkit-example-smart-account --test budget_storage -- --ignored budget_baseline_records_current_costs
cargo test -p soroban-testkit-example-smart-account --test budget_storage -- --ignored budget_baseline_rejects_drifted_costs
```

## Running it

```bash
cargo test -p soroban-testkit-example-smart-account
cargo clippy -p soroban-testkit-example-smart-account --all-targets -- -D warnings
```
