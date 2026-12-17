mod common;
use common::Fixture;
use proptest::prelude::*;
use soroban_testkit_generators::strategies;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn release_once(elapsed in 0u64..121) {
        let f = Fixture::new();
        f.init();
        let c = f.client();
        c.submit();
        f.advance_time(elapsed);
        prop_assert_eq!(c.try_release().is_ok(), elapsed >= 60);
        prop_assert!(c.try_release().is_err());
        prop_assert_eq!(c.state().paid, if elapsed >= 60 { 1000 } else { 0 });
    }

    #[test]
    fn conserves_split(raw in strategies::token_amount()) {
        let f = Fixture::new();
        f.init();
        let c = f.client();
        c.submit();
        c.dispute();
        c.resolve(&(raw % 1001));
        let s = c.state();
        prop_assert_eq!(s.paid + s.refund + s.locked, 1000);
        prop_assert!(c.try_release().is_err());
    }
}
