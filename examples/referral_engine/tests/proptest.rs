mod common;
use common::Fixture;
use proptest::prelude::*;
use soroban_testkit_generators::strategies;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn ceiling(raw in strategies::token_amount(), cap in 1u32..=10000, tiers in 1u32..=3) {
        let f = Fixture::new();
        let c = f.client();
        c.init(&f.owner, &cap, &tiers);
        c.register(&f.user, &f.third);
        c.register(&f.third, &f.other);
        c.register(&f.other, &f.owner);
        let paid = c.accrue(&f.user, &(raw + 1));
        prop_assert!(paid * 10000 <= (raw + 1) * i128::from(cap));
        prop_assert_eq!(
            paid,
            c.credit(&f.third) + c.credit(&f.other) + c.credit(&f.owner)
        );
    }

    #[test]
    fn cycles(depth in 1usize..4) {
        let f = Fixture::new();
        f.init();
        let c = f.client();
        let nodes = [&f.user, &f.third, &f.other, &f.owner];
        for i in 0..depth {
            prop_assert!(c.try_register(nodes[i], nodes[i]).is_err());
            c.register(nodes[i], nodes[i + 1]);
        }
        prop_assert!(c.try_register(nodes[depth], nodes[0]).is_err());
    }
}
