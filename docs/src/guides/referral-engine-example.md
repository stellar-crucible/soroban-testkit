# Referral commissions with immutable attribution

Initialize the operator, the aggregate basis-point ceiling and the tier count. Users authorize their own immutable parent link. The first reported fee locks even a user without a parent. Registration walks up to 64 ancestors and rejects deeper paths instead of assuming they are safe.

For 10,000 fee units and a 1,000 basis-point limit, the pool is 1,000. Three parents receive 500, 250 and 125. Missing tiers and rounding remainders stay with the protocol. Only the operator reports collected fees. Claiming consumes persistent credit once and returns the amount for settlement. This accounting example omits the external token transfer.

Configuration lives in instance storage. Parent links, participation and credits use persistent storage. The property tests compare total allocated credit with the pool and try to close cycles at multiple depths.

## Reproduce the measurements

Run `cargo test -p referral-engine --locked` from the workspace. The fixture builds a fresh host with mocked authorizations. The auth assertions check requested identities or counts, not real signatures. The budget test measures the last invocation, with a 25% regression allowance and an independent CPU ceiling. Inspect the change before regenerating `budget.json` with `cargo test -p referral-engine --test budget_storage --locked -- --ignored record_budget_baseline`.
