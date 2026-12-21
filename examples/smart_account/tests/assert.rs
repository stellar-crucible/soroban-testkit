use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{Address, Bytes, BytesN, Vec};
use soroban_testkit_assert::assert_auth_matches;
use soroban_testkit_assert::events::{EventLog, EventMatcher};
use soroban_testkit_example_smart_account::{Signature, SmartAccount, SmartAccountClient};
use soroban_testkit_fixtures::builder::TestContextBuilder;
use soroban_testkit_fixtures::TestContext;

const DELAY: u64 = 3_600;

fn context() -> TestContext {
    let mut ctx = TestContextBuilder::new().with_users(4).build();
    ctx.set_timestamp(1_000_000);
    ctx
}

fn key(ctx: &TestContext, seed: u8) -> BytesN<32> {
    BytesN::from_array(&ctx.env, &[seed; 32])
}

fn payload(ctx: &TestContext, label: &[u8]) -> BytesN<32> {
    ctx.env
        .crypto()
        .sha256(&Bytes::from_slice(&ctx.env, label))
        .to_bytes()
}

fn owner_signature(
    _ctx: &TestContext,
    client: &SmartAccountClient<'_>,
    owner: &BytesN<32>,
    payload: &BytesN<32>,
) -> Signature {
    Signature::Owner(owner.clone(), client.auth_digest(owner, payload))
}

fn setup(ctx: &TestContext) -> (Address, Address, BytesN<32>) {
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let token_id = sac.address();
    let contract_id = ctx.env.register(SmartAccount, ());
    let owner = key(ctx, 1);
    let mut guardians: Vec<Address> = Vec::new(&ctx.env);
    guardians.push_back(ctx.user(0).clone());
    guardians.push_back(ctx.user(1).clone());
    guardians.push_back(ctx.user(2).clone());
    SmartAccountClient::new(&ctx.env, &contract_id).init(&owner, &guardians, &token_id, &DELAY);
    (contract_id, token_id, owner)
}

#[test]
fn init_emits_initialized_event_with_threshold_and_delay() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("initialized")
        .assert_data_matches(|data| {
            data.field("threshold")
                .and_then(|value| value.deserialize::<u32>())
                == Some(2)
                && data
                    .field("delay")
                    .and_then(|value| value.deserialize::<u64>())
                    == Some(DELAY)
                && data
                    .field("owner")
                    .and_then(|value| value.deserialize::<BytesN<32>>())
                    == Some(owner.clone())
        });
}

#[test]
fn create_session_emits_session_created_event() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    let p = payload(&ctx, b"open");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    client.create_session(&owner, &p, &sig, &session_key, &2_500, &1_001_000);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("session_created")
        .assert_data_matches(|data| {
            data.field("limit")
                .and_then(|value| value.deserialize::<i128>())
                == Some(2_500)
                && data
                    .field("expires_at")
                    .and_then(|value| value.deserialize::<u64>())
                    == Some(1_001_000)
        });
}

#[test]
fn spend_emits_spent_event_with_running_counter() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    let recipient = ctx.user(3).clone();
    let p = payload(&ctx, b"open");
    let sig = owner_signature(&ctx, &client, &owner, &p);
    client.create_session(&owner, &p, &sig, &session_key, &5_000, &1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    client.spend(&session_key, &recipient, &1_000);

    client.spend(&session_key, &recipient, &500);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("spent")
        .assert_data_matches(|data| {
            data.field("spent")
                .and_then(|value| value.deserialize::<i128>())
                == Some(1_500)
                && data
                    .field("amount")
                    .and_then(|value| value.deserialize::<i128>())
                    == Some(500)
                && data
                    .field("recipient")
                    .and_then(|value| value.deserialize::<Address>())
                    == Some(recipient.clone())
        });
}

#[test]
fn revoke_session_emits_session_revoked_event() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    let open = payload(&ctx, b"open");
    let sig = owner_signature(&ctx, &client, &owner, &open);
    client.create_session(&owner, &open, &sig, &session_key, &5_000, &1_001_000);
    let close = payload(&ctx, b"close");
    let sig = owner_signature(&ctx, &client, &owner, &close);

    client.revoke_session(&owner, &close, &sig, &session_key);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("session_revoked")
        .assert_data_matches(|data| {
            data.field("key")
                .and_then(|value| value.deserialize::<BytesN<32>>())
                == Some(session_key.clone())
        });
}

#[test]
fn rotate_signer_emits_signer_rotated_event() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_key = key(&ctx, 3);
    let p = payload(&ctx, b"rotate");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    client.rotate_signer(&owner, &p, &sig, &new_key);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("signer_rotated")
        .assert_data_matches(|data| {
            data.field("new_key")
                .and_then(|value| value.deserialize::<BytesN<32>>())
                == Some(new_key.clone())
                && data
                    .field("old_key")
                    .and_then(|value| value.deserialize::<BytesN<32>>())
                    == Some(owner.clone())
        });
}

#[test]
fn recovery_approval_and_execution_emit_events() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_signer = key(&ctx, 5);
    client.approve_recovery(&ctx.user(0).clone(), &new_signer);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("recovery_approved")
        .assert_data_matches(|data| {
            data.field("approvals")
                .and_then(|value| value.deserialize::<u32>())
                == Some(1)
        });

    client.approve_recovery(&ctx.user(1).clone(), &new_signer);
    ctx.env.ledger().set_timestamp(1_003_600);
    client.execute_recovery(&new_signer);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("recovery_executed")
        .assert_data_matches(|data| {
            data.field("new_key")
                .and_then(|value| value.deserialize::<BytesN<32>>())
                == Some(new_signer.clone())
        });
}

#[test]
fn read_only_calls_emit_nothing() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    client.owner();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.threshold();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.guardians();
    EventMatcher::new(&ctx.env).assert_not_emitted();
    client.recovery();
    EventMatcher::new(&ctx.env).assert_not_emitted();
}

#[test]
fn event_log_collects_session_lifecycle() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    let recipient = ctx.user(3).clone();
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    let open = payload(&ctx, b"open");
    let sig = owner_signature(&ctx, &client, &owner, &open);

    let mut log = EventLog::new(&ctx.env);
    client.create_session(&owner, &open, &sig, &session_key, &5_000, &1_001_000);
    log.collect();
    client.spend(&session_key, &recipient, &500);
    log.collect();
    let close = payload(&ctx, b"close");
    let sig = owner_signature(&ctx, &client, &owner, &close);
    client.revoke_session(&owner, &close, &sig, &session_key);
    log.collect();

    for topic in ["session_created", "spent", "session_revoked"] {
        log.matcher()
            .from_contract(&contract_id)
            .with_topic(topic)
            .assert_count(1);
    }
    log.matcher().from_contract(&contract_id).assert_count(3);
}

#[test]
fn approve_recovery_records_guardian_authorization() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let guardian = ctx.user(0).clone();
    let new_signer = key(&ctx, 5);

    client.approve_recovery(&guardian, &new_signer);

    assert_auth_matches!(ctx.env, {
        invoker: guardian.clone(),
        function: "approve_recovery",
        args: [guardian.clone(), new_signer.clone()],
    });
}

#[test]
fn cancel_recovery_emits_cancelled_event() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_signer = key(&ctx, 5);
    client.approve_recovery(&ctx.user(0).clone(), &new_signer);
    let p = payload(&ctx, b"cancel");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    client.cancel_recovery(&owner, &p, &sig);

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("recovery_cancelled")
        .assert_emitted();
}

#[test]
fn a_topic_the_account_never_publishes_stays_silent() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    client.threshold();

    EventMatcher::new(&ctx.env)
        .from_contract(&contract_id)
        .with_topic("frozen")
        .assert_not_emitted();
}
