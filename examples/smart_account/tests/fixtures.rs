use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Bytes, BytesN, Vec};
use soroban_testkit_example_smart_account::{
    Error, Session, Signature, SmartAccount, SmartAccountClient,
};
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

fn owner_signature(
    _ctx: &TestContext,
    client: &SmartAccountClient<'_>,
    owner: &BytesN<32>,
    payload: &BytesN<32>,
) -> Signature {
    Signature::Owner(owner.clone(), client.auth_digest(owner, payload))
}

fn session_signature(
    _ctx: &TestContext,
    client: &SmartAccountClient<'_>,
    session: &BytesN<32>,
    payload: &BytesN<32>,
) -> Signature {
    Signature::Session(session.clone(), client.auth_digest(session, payload))
}

fn open_session(
    ctx: &TestContext,
    client: &SmartAccountClient<'_>,
    owner: &BytesN<32>,
    session_key: &BytesN<32>,
    limit: i128,
    expires_at: u64,
) {
    let p = payload(ctx, b"open-session");
    let sig = owner_signature(ctx, client, owner, &p);
    client.create_session(owner, &p, &sig, session_key, &limit, &expires_at);
}

#[test]
fn init_stores_owner_guardians_threshold_and_delay() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    assert_eq!(client.owner(), owner);
    assert_eq!(client.token(), token_id);
    assert_eq!(client.guardians().len(), 3);
    assert_eq!(client.threshold(), 2);
    assert_eq!(client.recovery_delay(), DELAY);
}

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn init_twice_is_rejected() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let guardians = SmartAccountClient::new(&ctx.env, &contract_id).guardians();

    SmartAccountClient::new(&ctx.env, &contract_id).init(&owner, &guardians, &token_id, &DELAY);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn init_rejects_an_empty_guardian_set() {
    let ctx = context();
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let contract_id = ctx.env.register(SmartAccount, ());

    SmartAccountClient::new(&ctx.env, &contract_id).init(
        &key(&ctx, 1),
        &Vec::new(&ctx.env),
        &sac.address(),
        &DELAY,
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn init_rejects_zero_recovery_delay() {
    let ctx = context();
    let sac = ctx
        .env
        .register_stellar_asset_contract_v2(ctx.admin.clone());
    let contract_id = ctx.env.register(SmartAccount, ());
    let mut guardians = Vec::new(&ctx.env);
    guardians.push_back(ctx.user(0).clone());

    SmartAccountClient::new(&ctx.env, &contract_id).init(
        &key(&ctx, 1),
        &guardians,
        &sac.address(),
        &0,
    );
}

#[test]
fn verify_auth_accepts_a_valid_owner_signature() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"message");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    assert!(matches!(client.try_verify_auth(&p, &sig), Ok(Ok(()))));
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn verify_auth_rejects_a_wrong_digest() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"message");
    let wrong = Signature::Owner(owner, BytesN::from_array(&ctx.env, &[9u8; 32]));

    client.verify_auth(&p, &wrong);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn verify_auth_rejects_an_unknown_owner_key() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"message");
    let stranger = key(&ctx, 7);
    let sig = owner_signature(&ctx, &client, &stranger, &p);

    client.verify_auth(&p, &sig);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn verify_auth_rejects_an_unknown_session() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"message");
    let unknown_session = key(&ctx, 42);
    let sig = session_signature(&ctx, &client, &unknown_session, &p);

    client.verify_auth(&p, &sig);
}

#[test]
fn create_session_stores_zero_spent_and_limit() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);

    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);

    assert_eq!(
        client.session(&session_key),
        Session {
            limit: 5_000,
            spent: 0,
            expires_at: 1_001_000,
            revoked: false,
        }
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn create_session_rejects_zero_limit() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    open_session(&ctx, &client, &owner, &key(&ctx, 2), 0, 1_001_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn create_session_rejects_expiry_not_in_the_future() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    open_session(&ctx, &client, &owner, &key(&ctx, 2), 500, 1_000_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn create_session_rejects_a_duplicate_key() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 500, 1_001_000);

    open_session(&ctx, &client, &owner, &session_key, 500, 1_001_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn create_session_rejects_a_non_owner_signature_variant() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"open-session");
    let session_key = key(&ctx, 2);
    let sig = session_signature(&ctx, &client, &session_key, &p);

    client.create_session(&owner, &p, &sig, &session_key, &500, &1_001_000);
}

#[test]
fn spend_increments_spent_and_transfers_tokens() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    let recipient = ctx.user(3).clone();
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);

    let spent = client.spend(&session_key, &recipient, &1_200);

    assert_eq!(spent, 1_200);
    assert_eq!(client.session(&session_key).spent, 1_200);
    let token = TokenClient::new(&ctx.env, &token_id);
    assert_eq!(token.balance(&recipient), 1_200);
    assert_eq!(token.balance(&contract_id), 8_800);
}

#[test]
fn spend_up_to_the_exact_cap_is_allowed() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    let recipient = ctx.user(3).clone();
    open_session(&ctx, &client, &owner, &session_key, 1_500, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);

    assert_eq!(client.spend(&session_key, &recipient, &900), 900);
    assert_eq!(client.spend(&session_key, &recipient, &600), 1_500);
    assert_eq!(client.session(&session_key).spent, 1_500);
}

#[test]
#[should_panic(expected = "Error(Contract, #12)")]
fn spend_past_the_cap_is_rejected() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 1_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    client.spend(&session_key, &ctx.user(3).clone(), &600);

    client.spend(&session_key, &ctx.user(3).clone(), &401);
}

#[test]
fn spend_rejection_leaves_the_counter_unchanged() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 1_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    client.spend(&session_key, &ctx.user(3).clone(), &600);

    let result = client.try_spend(&session_key, &ctx.user(3).clone(), &401);
    assert!(matches!(result, Err(Ok(Error::SpendCapExceeded))));
    assert_eq!(client.session(&session_key).spent, 600);
}

#[test]
#[should_panic(expected = "Error(Contract, #11)")]
fn spend_after_expiry_is_rejected() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    ctx.env.ledger().set_timestamp(1_001_000);

    client.spend(&session_key, &ctx.user(3).clone(), &100);
}

#[test]
#[should_panic(expected = "Error(Contract, #10)")]
fn spend_with_a_revoked_session_is_rejected() {
    let ctx = context();
    let (contract_id, token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);
    StellarAssetClient::new(&ctx.env, &token_id).mint(&contract_id, &10_000);
    let p = payload(&ctx, b"revoke");
    let sig = owner_signature(&ctx, &client, &owner, &p);
    client.revoke_session(&owner, &p, &sig, &session_key);

    client.spend(&session_key, &ctx.user(3).clone(), &100);
}

#[test]
fn revoke_session_marks_the_session_revoked() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let session_key = key(&ctx, 2);
    open_session(&ctx, &client, &owner, &session_key, 5_000, 1_001_000);

    let p = payload(&ctx, b"revoke");
    let sig = owner_signature(&ctx, &client, &owner, &p);
    client.revoke_session(&owner, &p, &sig, &session_key);

    assert!(client.session(&session_key).revoked);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn revoke_unknown_session_is_rejected() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"revoke");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    client.revoke_session(&owner, &p, &sig, &key(&ctx, 9));
}

#[test]
fn rotate_signer_changes_the_owner_key() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_key = key(&ctx, 3);
    let p = payload(&ctx, b"rotate");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    client.rotate_signer(&owner, &p, &sig, &new_key);

    assert_eq!(client.owner(), new_key);
    let old_sig = owner_signature(&ctx, &client, &owner, &p);
    let result = client.try_verify_auth(&p, &old_sig);
    assert!(matches!(result, Err(Ok(Error::InvalidSigner))));
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn rotate_to_the_same_key_is_rejected() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let p = payload(&ctx, b"rotate");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    client.rotate_signer(&owner, &p, &sig, &owner);
}

#[test]
fn one_guardian_approval_does_not_arm_recovery() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    let count = client.approve_recovery(&ctx.user(0).clone(), &key(&ctx, 5));

    assert_eq!(count, 1);
    let recovery = client.recovery();
    assert_eq!(recovery.proposed_signer, Some(key(&ctx, 5)));
    assert_eq!(recovery.approvals.len(), 1);
    assert_eq!(recovery.execute_after, None);
}

#[test]
fn threshold_approvals_arm_recovery_after_delay() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_signer = key(&ctx, 5);

    client.approve_recovery(&ctx.user(0).clone(), &new_signer);
    let count = client.approve_recovery(&ctx.user(1).clone(), &new_signer);

    assert_eq!(count, 2);
    assert_eq!(client.recovery().execute_after, Some(1_003_600));
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn a_non_guardian_cannot_approve_recovery() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    client.approve_recovery(&ctx.user(3).clone(), &key(&ctx, 5));
}

#[test]
#[should_panic(expected = "Error(Contract, #14)")]
fn a_guardian_cannot_approve_twice() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_signer = key(&ctx, 5);
    client.approve_recovery(&ctx.user(0).clone(), &new_signer);

    client.approve_recovery(&ctx.user(0).clone(), &new_signer);
}

#[test]
fn recovery_executes_after_the_delay() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_signer = key(&ctx, 5);
    client.approve_recovery(&ctx.user(0).clone(), &new_signer);
    client.approve_recovery(&ctx.user(1).clone(), &new_signer);

    let result = client.try_execute_recovery(&new_signer);
    assert!(matches!(result, Err(Ok(Error::RecoveryNotReady))));
    ctx.env.ledger().set_timestamp(1_003_600);
    client.execute_recovery(&new_signer);

    assert_eq!(client.owner(), new_signer);
    assert_ne!(client.owner(), owner);
    assert_eq!(client.recovery().proposed_signer, None);
}

#[test]
#[should_panic(expected = "Error(Contract, #15)")]
fn execute_without_an_active_proposal_is_rejected() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);

    client.execute_recovery(&key(&ctx, 5));
}

#[test]
fn owner_can_cancel_a_pending_recovery() {
    let ctx = context();
    let (contract_id, _token_id, owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let new_signer = key(&ctx, 5);
    client.approve_recovery(&ctx.user(0).clone(), &new_signer);
    client.approve_recovery(&ctx.user(1).clone(), &new_signer);
    let p = payload(&ctx, b"cancel");
    let sig = owner_signature(&ctx, &client, &owner, &p);

    client.cancel_recovery(&owner, &p, &sig);

    assert_eq!(client.recovery().proposed_signer, None);
    assert_eq!(client.recovery().approvals.len(), 0);
    assert!(matches!(
        client.try_execute_recovery(&new_signer),
        Err(Ok(Error::RecoveryNotActive))
    ));
}

#[test]
fn a_different_proposal_starts_a_fresh_approval_round() {
    let ctx = context();
    let (contract_id, _token_id, _owner) = setup(&ctx);
    let client = SmartAccountClient::new(&ctx.env, &contract_id);
    let first = key(&ctx, 5);
    let second = key(&ctx, 6);
    client.approve_recovery(&ctx.user(0).clone(), &first);
    client.approve_recovery(&ctx.user(1).clone(), &first);

    let count = client.approve_recovery(&ctx.user(2).clone(), &second);

    assert_eq!(count, 1);
    assert_eq!(client.recovery().proposed_signer, Some(second));
    assert_eq!(client.recovery().approvals.len(), 1);
    assert_eq!(client.recovery().execute_after, None);
}
