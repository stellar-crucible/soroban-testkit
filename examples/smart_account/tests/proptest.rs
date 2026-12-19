use proptest::prelude::*;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{Address, Bytes, BytesN, Vec};
use soroban_testkit_example_smart_account::{Error, Signature, SmartAccount, SmartAccountClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_generators::strategies::{contract_address, token_amount};

const DELAY: u64 = 3_600;

fn positive_amount() -> impl Strategy<Value = i128> {
    token_amount().prop_map(|value| value.max(1))
}

fn setup(ctx: &TestContextish) -> (Address, Address, BytesN<32>) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(SmartAccount, ());
    let owner = BytesN::from_array(&ctx.env, &[1u8; 32]);
    let mut guardians: Vec<Address> = Vec::new(&ctx.env);
    guardians.push_back(ctx.user(0).clone());
    guardians.push_back(ctx.user(1).clone());
    guardians.push_back(ctx.user(2).clone());
    SmartAccountClient::new(&ctx.env, &contract_id).init(&owner, &guardians, &token_id, &DELAY);
    (contract_id, token_id, owner)
}

use soroban_testkit_fixtures::TestContext as TestContextish;

fn payload(ctx: &TestContextish, label: &[u8]) -> BytesN<32> {
    ctx.env
        .crypto()
        .sha256(&Bytes::from_slice(&ctx.env, label))
        .to_bytes()
}

fn owner_signature(
    client: &SmartAccountClient<'_>,
    owner: &BytesN<32>,
    payload: &BytesN<32>,
) -> Signature {
    Signature::Owner(owner.clone(), client.auth_digest(owner, payload))
}

fn open_session(
    ctx: &TestContextish,
    client: &SmartAccountClient<'_>,
    owner: &BytesN<32>,
    session_key: &BytesN<32>,
    limit: i128,
    expires_at: u64,
) {
    let p = payload(ctx, b"open");
    let sig = owner_signature(client, owner, &p);
    client.create_session(owner, &p, &sig, session_key, &limit, &expires_at);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn expired_sessions_are_always_rejected(
        limit in positive_amount(),
        amount in positive_amount(),
        lifetime in 1u64..=86_400u64,
        lateness in 0x1000u64..=86_400u64,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(4).build();
        ctx.set_timestamp(1_000_000);
        let (contract_id, token_id, owner) = setup(&ctx);
        let client = SmartAccountClient::new(&ctx.env, &contract_id);
        let session_key = BytesN::from_array(&ctx.env, &[2u8; 32]);
        let expires_at = 1_000_000 + lifetime;
        open_session(&ctx, &client, &owner, &session_key, limit, expires_at);
        StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &limit);

        ctx.env
            .ledger()
            .set_timestamp(expires_at.saturating_add(lateness % 86_400));
        let result = client.try_spend(&session_key, &ctx.user(3).clone(), &amount);

        prop_assert!(matches!(result, Err(Ok(Error::SessionExpired))));
        prop_assert_eq!(client.session(&session_key).spent, 0);
    }

    #[test]
    fn revoked_sessions_are_always_rejected(
        limit in positive_amount(),
        amount in positive_amount(),
    ) {
        let mut ctx = TestContextBuilder::new().with_users(4).build();
        ctx.set_timestamp(1_000_000);
        let (contract_id, token_id, owner) = setup(&ctx);
        let client = SmartAccountClient::new(&ctx.env, &contract_id);
        let session_key = BytesN::from_array(&ctx.env, &[2u8; 32]);
        open_session(&ctx, &client, &owner, &session_key, limit, 1_086_400);
        StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &limit);
        let p = payload(&ctx, b"revoke");
        let sig = owner_signature(&client, &owner, &p);
        client.revoke_session(&owner, &p, &sig, &session_key);

        let result = client.try_spend(&session_key, &ctx.user(3).clone(), &amount);

        prop_assert!(matches!(result, Err(Ok(Error::SessionRevoked))));
        prop_assert_eq!(client.session(&session_key).spent, 0);
    }

    #[test]
    fn over_cap_spends_are_always_rejected(
        limit in 1i128..=1_000_000_000_000i128,
        excess in 1i128..=1_000_000_000_000i128,
    ) {
        let mut ctx = TestContextBuilder::new().with_users(4).build();
        ctx.set_timestamp(1_000_000);
        let (contract_id, token_id, owner) = setup(&ctx);
        let client = SmartAccountClient::new(&ctx.env, &contract_id);
        let session_key = BytesN::from_array(&ctx.env, &[2u8; 32]);
        open_session(&ctx, &client, &owner, &session_key, limit, 1_086_400);
        StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &(limit + excess));

        let result = client.try_spend(&session_key, &ctx.user(3).clone(), &(limit + excess));

        prop_assert!(matches!(result, Err(Ok(Error::SpendCapExceeded))));
        prop_assert_eq!(client.session(&session_key).spent, 0);
    }

    #[test]
    fn spend_counters_never_underflow_or_reset(
        amounts in prop::collection::vec(positive_amount(), 1..=5),
        limit in positive_amount(),
        recipient_bytes in contract_address(),
    ) {
        let mut ctx = TestContextBuilder::new().with_users(4).build();
        ctx.set_timestamp(1_000_000);
        let (contract_id, token_id, owner) = setup(&ctx);
        let client = SmartAccountClient::new(&ctx.env, &contract_id);
        let session_key = BytesN::from_array(&ctx.env, &[2u8; 32]);
        open_session(&ctx, &client, &owner, &session_key, limit, 1_086_400);
        StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &limit);

        let recipient = recipient_bytes.to_address(&ctx.env);
        let mut expected_spent = 0i128;
        for amount in amounts.iter() {
            let result = client.try_spend(&session_key, &recipient, amount);
            if expected_spent.checked_add(*amount).is_some_and(|next| next <= limit) {
                expected_spent += amount;
                prop_assert!(matches!(result, Ok(Ok(spent)) if spent == expected_spent));
            } else {
                prop_assert!(matches!(result, Err(Ok(Error::SpendCapExceeded))));
            }
            let actual = client.session(&session_key).spent;
            prop_assert_eq!(actual, expected_spent);
            prop_assert!(actual >= 0);
            prop_assert!(actual <= limit);
        }
    }

    #[test]
    fn rotation_accepts_only_the_new_owner_key(new_bytes in any::<[u8; 32]>()) {
        let mut ctx = TestContextBuilder::new().with_users(4).build();
        ctx.set_timestamp(1_000_000);
        let (contract_id, _token_id, owner) = setup(&ctx);
        let client = SmartAccountClient::new(&ctx.env, &contract_id);
        let mut bytes = new_bytes;
        if bytes == [1u8; 32] {
            bytes[0] = 2;
        }
        let new_key = BytesN::from_array(&ctx.env, &bytes);
        let p = payload(&ctx, b"rotate");
        let sig = owner_signature(&client, &owner, &p);

        client.rotate_signer(&owner, &p, &sig, &new_key);

        let old_sig = owner_signature(&client, &owner, &p);
        let new_sig = owner_signature(&client, &new_key, &p);
        prop_assert!(matches!(
            client.try_verify_auth(&p, &old_sig),
            Err(Ok(Error::InvalidSigner))
        ));
        prop_assert!(matches!(
            client.try_verify_auth(&p, &new_sig),
            Ok(Ok(()))
        ));
    }
}
