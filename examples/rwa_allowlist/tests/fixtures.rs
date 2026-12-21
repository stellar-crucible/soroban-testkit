mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::String;

#[test]
fn fixture_initializes_sep41_metadata_and_zero_supply() {
    let fx = setup();
    assert_eq!(
        fx.client().name(),
        String::from_str(&fx.env, "Tokenized Treasury Bond")
    );
    assert_eq!(fx.client().symbol(), String::from_str(&fx.env, "TBOND"));
    assert_eq!(fx.client().decimals(), 7);
    assert_eq!(fx.client().total_supply(), 0);
}

#[test]
fn set_kyc_registers_investor_with_default_or_custom_cap() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 25_000);

    let alice_rec = fx.client().get_investor(&fx.alice).unwrap();
    assert!(alice_rec.verified);
    assert_eq!(alice_rec.jurisdiction, 840);
    assert_eq!(alice_rec.holding_cap, 10_000);

    let bob_rec = fx.client().get_investor(&fx.bob).unwrap();
    assert_eq!(bob_rec.holding_cap, 25_000);
}

#[test]
fn mint_and_transfer_succeed_between_verified_investors_within_cap() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &6_000);

    assert!(fx.client().can_transfer(&fx.alice, &fx.bob, &2_500));
    fx.client().transfer(&fx.alice, &fx.bob, &2_500);

    assert_eq!(fx.client().balance(&fx.alice), 3_500);
    assert_eq!(fx.client().balance(&fx.bob), 2_500);
    assert_eq!(fx.client().total_supply(), 6_000);
}

#[test]
fn approve_and_transfer_from_work_for_compliant_accounts() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &4_000);

    let exp = fx.env.ledger().sequence() + 100;
    fx.client().approve(&fx.alice, &fx.carol, &1_500, &exp);
    assert_eq!(fx.client().allowance(&fx.alice, &fx.carol), 1_500);

    fx.client()
        .transfer_from(&fx.carol, &fx.alice, &fx.bob, &1_200);
    assert_eq!(fx.client().allowance(&fx.alice, &fx.carol), 300);
    assert_eq!(fx.client().balance(&fx.bob), 1_200);
}

#[test]
fn freeze_and_unfreeze_control_transfer_eligibility() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &5_000);

    fx.client().freeze(&fx.officer, &fx.alice);
    assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &1_000));
    assert!(fx
        .client()
        .try_transfer(&fx.alice, &fx.bob, &1_000)
        .is_err());

    fx.client().unfreeze(&fx.officer, &fx.alice);
    assert!(fx.client().can_transfer(&fx.alice, &fx.bob, &1_000));
    fx.client().transfer(&fx.alice, &fx.bob, &1_000);
    assert_eq!(fx.client().balance(&fx.bob), 1_000);
}

#[test]
fn blocking_jurisdiction_prevents_transfers_until_unblocked() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &3_000);

    fx.client()
        .set_jurisdiction_blocked(&fx.officer, &826, &true);
    assert!(fx.client().is_jurisdiction_blocked(&826));
    assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &500));

    fx.client()
        .set_jurisdiction_blocked(&fx.officer, &826, &false);
    fx.client().transfer(&fx.alice, &fx.bob, &500);
    assert_eq!(fx.client().balance(&fx.bob), 500);
}

#[test]
fn forced_recovery_moves_tokens_from_frozen_or_revoked_account() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &4_000);

    fx.client().freeze(&fx.officer, &fx.alice);
    fx.client().revoke_kyc(&fx.officer, &fx.alice);
    fx.client()
        .forced_recovery(&fx.officer, &fx.alice, &fx.bob, &4_000);

    assert_eq!(fx.client().balance(&fx.alice), 0);
    assert_eq!(fx.client().balance(&fx.bob), 4_000);
}

#[test]
fn burn_and_burn_from_reduce_total_supply() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.client().mint(&fx.admin, &fx.alice, &5_000);
    fx.client().burn(&fx.alice, &1_500);
    assert_eq!(fx.client().balance(&fx.alice), 3_500);
    assert_eq!(fx.client().total_supply(), 3_500);

    let exp = fx.env.ledger().sequence() + 50;
    fx.client().approve(&fx.alice, &fx.carol, &1_000, &exp);
    fx.client().burn_from(&fx.carol, &fx.alice, &1_000);
    assert_eq!(fx.client().total_supply(), 2_500);
}

#[test]
fn can_transfer_returns_false_when_cap_would_be_exceeded() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 20_000);
    fx.verify(&fx.bob, 826, 5_000);
    fx.client().mint(&fx.admin, &fx.alice, &10_000);
    assert!(!fx.client().can_transfer(&fx.alice, &fx.bob, &5_001));
    assert!(fx.client().can_transfer(&fx.alice, &fx.bob, &5_000));
}

#[test]
fn expired_allowance_returns_zero_and_blocks_transfer_from() {
    let fx = setup();
    fx.verify(&fx.alice, 840, 0);
    fx.verify(&fx.bob, 826, 0);
    fx.client().mint(&fx.admin, &fx.alice, &2_000);

    let exp = fx.env.ledger().sequence() + 5;
    fx.client().approve(&fx.alice, &fx.carol, &1_000, &exp);
    fx.env.ledger().set_sequence_number(exp + 1);
    assert_eq!(fx.client().allowance(&fx.alice, &fx.carol), 0);
    assert!(fx
        .client()
        .try_transfer_from(&fx.carol, &fx.alice, &fx.bob, &500)
        .is_err());
}
