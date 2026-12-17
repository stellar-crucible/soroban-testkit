mod common;
use common::Fixture;
use proptest::prelude::*;
use soroban_testkit_generators::strategies;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn epoch_limits(raw in strategies::token_amount(), price in 1u32..20000) {
        let f = Fixture::new();
        let c = f.client();
        f.init();
        c.evaluate(&price);
        if price < 9500 {
            c.bond(&(1 + raw % 500));
        }
        let s = c.state();
        prop_assert!((9500..=10500).contains(&s.supply));
        prop_assert!((10000..=10500).contains(&(s.supply + s.bonds)));
        prop_assert!(s.supply + s.bonds <= s.cap);
    }

    #[test]
    fn expansion_with_debt(principal in 1i128..=400) {
        let f = Fixture::new();
        f.init();
        let c = f.client();
        c.evaluate(&9000);
        c.bond(&principal);
        let before = c.state();
        f.advance_time(60);
        c.evaluate(&11000);
        c.redeem(&principal);
        let after = c.state();
        prop_assert!(after.supply <= before.supply + before.supply / 20);
        prop_assert_eq!(after.bonds, 0);
    }
}
