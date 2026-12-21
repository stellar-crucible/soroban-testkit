mod common;

use common::setup;
use soroban_sdk::testutils::Ledger as _;

#[test]
fn fixture_initializes_with_empty_state() {
    let fx = setup();
    assert_eq!(fx.client().owner_of(&1), None);
    assert_eq!(fx.client().get_listing(&1), None);
    assert_eq!(fx.client().get_lease(&1), None);
    assert!(!fx.client().is_lease_active(&1));
}

#[test]
fn mint_and_create_listing_sets_owner_and_active_listing() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 1_000);
    assert_eq!(fx.client().owner_of(&1), Some(fx.lessor.clone()));
    let listing = fx.client().get_listing(&1).unwrap();
    assert!(listing.active);
    assert_eq!(listing.rent_fee, 100);
    assert_eq!(listing.collateral, 500);
    assert_eq!(listing.duration, 20);
    assert_eq!(listing.buyout_price, 1_000);
}

#[test]
fn lessor_retains_usage_rights_before_leasing() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    assert!(fx.client().has_usage_rights(&fx.lessor, &1));
    assert!(!fx.client().has_usage_rights(&fx.lessee, &1));
}

#[test]
fn leasing_escrows_rent_plus_collateral_and_transfers_usage_rights() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    let before = fx.token().balance(&fx.lessee);
    fx.client().lease_nft(&fx.lessee, &1);

    assert_eq!(fx.token().balance(&fx.lessee), before - 600);
    assert_eq!(fx.token().balance(&fx.id), 600);
    assert!(fx.client().is_lease_active(&1));
    assert!(fx.client().has_usage_rights(&fx.lessee, &1));
    assert!(!fx.client().has_usage_rights(&fx.lessor, &1));
    assert!(!fx.client().get_listing(&1).unwrap().active);
}

#[test]
fn usage_rights_remain_active_through_expiry_ledger() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(10);
    fx.mint_and_list(1, 100, 500, 15, 0);
    fx.client().lease_nft(&fx.lessee, &1);

    fx.env.ledger().set_sequence_number(25);
    assert!(fx.client().is_lease_active(&1));
    assert!(fx.client().has_usage_rights(&fx.lessee, &1));
}

#[test]
fn usage_rights_automatically_revoke_after_expiry() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(10);
    fx.mint_and_list(1, 100, 500, 15, 0);
    fx.client().lease_nft(&fx.lessee, &1);

    fx.env.ledger().set_sequence_number(26);
    assert!(!fx.client().is_lease_active(&1));
    assert!(!fx.client().has_usage_rights(&fx.lessee, &1));
    assert!(fx.client().has_usage_rights(&fx.lessor, &1));
}

#[test]
fn timely_return_settles_rent_to_lessor_and_collateral_to_lessee() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    let lessee_start = fx.token().balance(&fx.lessee);
    let lessor_start = fx.token().balance(&fx.lessor);

    fx.client().lease_nft(&fx.lessee, &1);
    fx.client().return_nft(&fx.lessee, &1);

    assert_eq!(fx.token().balance(&fx.lessor), lessor_start + 100);
    assert_eq!(fx.token().balance(&fx.lessee), lessee_start - 100);
    assert_eq!(fx.token().balance(&fx.id), 0);
    assert!(!fx.client().is_lease_active(&1));
    assert!(fx.client().has_usage_rights(&fx.lessor, &1));
}

#[test]
fn buyout_transfers_ownership_and_settles_escrow() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 1_200);
    let lessee_start = fx.token().balance(&fx.lessee);
    let lessor_start = fx.token().balance(&fx.lessor);

    fx.client().lease_nft(&fx.lessee, &1);
    fx.client().exercise_buyout(&fx.lessee, &1);

    assert_eq!(fx.client().owner_of(&1), Some(fx.lessee.clone()));
    assert!(fx.client().has_usage_rights(&fx.lessee, &1));
    assert_eq!(fx.token().balance(&fx.lessor), lessor_start + 1_300);
    assert_eq!(fx.token().balance(&fx.lessee), lessee_start - 1_300);
    assert_eq!(fx.token().balance(&fx.id), 0);
}

#[test]
fn post_expiry_reclaim_transfers_rent_and_collateral_to_lessor() {
    let fx = setup();
    fx.env.ledger().set_sequence_number(10);
    fx.mint_and_list(1, 100, 500, 10, 0);
    let lessor_start = fx.token().balance(&fx.lessor);

    fx.client().lease_nft(&fx.lessee, &1);
    fx.env.ledger().set_sequence_number(21);
    fx.client().reclaim_expired(&fx.lessor, &1);

    assert_eq!(fx.token().balance(&fx.lessor), lessor_start + 600);
    assert_eq!(fx.token().balance(&fx.id), 0);
    assert_eq!(fx.client().owner_of(&1), Some(fx.lessor.clone()));
    assert!(fx.client().get_lease(&1).unwrap().settled);
}

#[test]
fn cancelled_listing_prevents_new_lease() {
    let fx = setup();
    fx.mint_and_list(1, 100, 500, 20, 0);
    fx.client().cancel_listing(&fx.lessor, &1);
    assert!(!fx.client().get_listing(&1).unwrap().active);
    assert!(fx.client().try_lease_nft(&fx.lessee, &1).is_err());
}
