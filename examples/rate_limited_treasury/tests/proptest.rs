mod common;
use common::Fixture;
use proptest::prelude::*;
use soroban_testkit_generators::strategies;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn any_sliding_window(actions in prop::collection::vec((0u64..70, 1i128..120), 1..18)) {
        let f = Fixture::new();
        f.init();
        let c = f.client();
        let mut time = 0u64;
        let mut accepted: Vec<(u64, i128)> = Vec::new();
        let mut balance = 1000i128;
        for (delta, amount) in actions {
            time += delta;
            f.advance_time(delta);
            let used: i128 = accepted
                .iter()
                .filter(|(t, _)| time - *t < 60)
                .map(|(_, a)| *a)
                .sum();
            let ok = c.try_withdraw(&amount).is_ok();
            prop_assert_eq!(ok, used + amount <= 100 && amount <= balance);
            if ok {
                accepted.push((time, amount));
                balance -= amount;
                prop_assert!(used + amount <= 100);
            }
            prop_assert_eq!(c.state().balance, balance);
        }
    }

    #[test]
    fn guardian_conservation(raw in strategies::token_amount()) {
        let f = Fixture::new();
        f.init();
        let c = f.client();
        let value = 1 + raw % 1000;
        c.emergency(&value);
        let s = c.state();
        prop_assert_eq!(s.overrides + s.balance, 1000);
    }
}
