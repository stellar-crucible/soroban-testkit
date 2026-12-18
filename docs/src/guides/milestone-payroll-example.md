# Milestone payroll with a dispute window

Use one contract per milestone. The client calls `fund` with distinct worker and arbiter addresses. This example models locked funds and credits in internal units. It does not custody real tokens.

The worker calls `submit` to attest delivery. The fixture advances ledger time by 59 seconds in a 60-second review period. A client can still dispute at that point. At exactly 60 seconds a keeper can call `release` without further approval. Contracts do not wake themselves up.

A dispute freezes the full balance until the arbiter calls `resolve`. Awarding 340 of 1,000 credits the worker 340 and returns 660 to the client. The instance keeps the immutable participants and final accounting together. A second settlement fails.

## Reproduce the measurements

Run `cargo test -p milestone-payroll --locked` from the workspace. The fixture builds a fresh host with mocked authorizations. The auth assertions check requested identities or counts, not real signatures. The budget test measures the last invocation, with a 25% regression allowance and an independent CPU ceiling. Inspect the change before regenerating `budget.json` with `cargo test -p milestone-payroll --test budget_storage --locked -- --ignored record_budget_baseline`.
