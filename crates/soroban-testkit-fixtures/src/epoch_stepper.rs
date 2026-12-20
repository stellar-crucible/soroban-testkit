//! Time-travel epoch stepper for discrete-epoch protocols.
//!
//! [`EpochStepper`] advances ledger timestamp and sequence together so they
//! stay strictly correlated, supports deterministic clock jitter, boundary
//! helpers (`boundary - 1s`, `boundary + 1s`), and per-epoch hook callbacks.

use soroban_sdk::testutils::Ledger as _;
use soroban_sdk::Env;

/// Default seconds per ledger close.
pub const DEFAULT_EPOCH_SECONDS_PER_LEDGER: u64 = 5;

/// Deterministic xorshift PRNG used for jitter.
struct JitterRng {
    state: u64,
}

impl JitterRng {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Returns a jitter in `[-bound, +bound]`.
    fn jitter(&mut self, bound: u64) -> i64 {
        if bound == 0 {
            return 0;
        }
        let span = bound.saturating_mul(2).saturating_add(1);
        let value = (self.next_u64() % span) as i64;
        value - bound as i64
    }
}

type EpochHook = Box<dyn Fn(u64, &Env)>;

/// Steps ledger time across discrete epochs with correlated sequence numbers.
pub struct EpochStepper {
    env: Env,
    epoch_duration_secs: u64,
    seconds_per_ledger: u64,
    jitter_bound_secs: u64,
    rng: JitterRng,
    start_timestamp: u64,
    start_sequence: u32,
    hooks: Vec<EpochHook>,
}

impl EpochStepper {
    /// Creates a stepper anchored at the env's current timestamp and sequence.
    pub fn new(env: &Env, epoch_duration_secs: u64) -> Self {
        assert!(epoch_duration_secs > 0, "epoch duration must be positive");
        Self {
            env: env.clone(),
            epoch_duration_secs,
            seconds_per_ledger: DEFAULT_EPOCH_SECONDS_PER_LEDGER,
            jitter_bound_secs: 0,
            rng: JitterRng::new(0x5eed),
            start_timestamp: env.ledger().timestamp(),
            start_sequence: env.ledger().sequence(),
            hooks: Vec::new(),
        }
    }

    pub fn with_seconds_per_ledger(mut self, seconds_per_ledger: u64) -> Self {
        assert!(
            seconds_per_ledger > 0,
            "seconds per ledger must be positive"
        );
        self.seconds_per_ledger = seconds_per_ledger;
        self
    }

    /// Enables deterministic jitter in `[-bound, +bound]` seconds per advance.
    pub fn with_jitter(mut self, bound_secs: u64, seed: u64) -> Self {
        self.jitter_bound_secs = bound_secs;
        self.rng = JitterRng::new(seed);
        self
    }

    /// Registers a hook called with the epoch number at each epoch boundary.
    pub fn on_epoch<F>(&mut self, hook: F) -> &mut Self
    where
        F: Fn(u64, &Env) + 'static,
    {
        self.hooks.push(Box::new(hook));
        self
    }

    pub fn epoch_duration_secs(&self) -> u64 {
        self.epoch_duration_secs
    }

    pub fn seconds_per_ledger(&self) -> u64 {
        self.seconds_per_ledger
    }

    /// Current epoch index relative to the stepper's start timestamp.
    pub fn current_epoch(&self, env: &Env) -> u64 {
        env.ledger()
            .timestamp()
            .saturating_sub(self.start_timestamp)
            / self.epoch_duration_secs
    }

    fn sync_sequence(&self, timestamp: u64) {
        let elapsed = timestamp.saturating_sub(self.start_timestamp);
        let sequence = self.start_sequence + (elapsed / self.seconds_per_ledger) as u32;
        self.env.ledger().set_sequence_number(sequence);
    }

    fn set_timestamp(&self, timestamp: u64) {
        self.env.ledger().set_timestamp(timestamp);
        self.sync_sequence(timestamp);
    }

    /// Advances by `seconds` plus deterministic jitter, keeping sequence correlated.
    pub fn advance_seconds(&mut self, seconds: u64) -> u64 {
        let jitter = self.rng.jitter(self.jitter_bound_secs);
        let delta = if jitter >= 0 {
            seconds.saturating_add(jitter as u64)
        } else {
            seconds.saturating_sub(jitter.unsigned_abs())
        };
        let next = self.env.ledger().timestamp().saturating_add(delta);
        self.set_timestamp(next);
        next
    }

    /// Advances `n` whole epochs, firing hooks for every crossed boundary.
    pub fn advance_epochs(&mut self, n: u64) -> u64 {
        for _ in 0..n {
            let current = self.current_epoch(&self.env);
            let next_epoch = current + 1;
            let boundary = self.start_timestamp + next_epoch * self.epoch_duration_secs;
            let now = self.env.ledger().timestamp();
            let delta = boundary.saturating_sub(now);
            let jitter = self.rng.jitter(self.jitter_bound_secs);
            let adjusted = if jitter >= 0 {
                delta.saturating_add(jitter as u64)
            } else {
                delta.saturating_sub(jitter.unsigned_abs())
            };
            let next = now.saturating_add(adjusted);
            self.set_timestamp(next);
            for hook in &self.hooks {
                hook(next_epoch, &self.env);
            }
        }
        self.current_epoch(&self.env)
    }

    /// Advances until `current_epoch` reaches `target`.
    pub fn advance_to_epoch(&mut self, target: u64) -> u64 {
        let current = self.current_epoch(&self.env);
        if target > current {
            self.advance_epochs(target - current);
        }
        self.current_epoch(&self.env)
    }

    /// Moves to `secs` before the next epoch boundary.
    pub fn advance_to_epoch_boundary_minus(&mut self, secs: u64) -> u64 {
        let current = self.current_epoch(&self.env);
        let boundary = self.start_timestamp + (current + 1) * self.epoch_duration_secs;
        let target = boundary.saturating_sub(secs);
        self.set_timestamp(target);
        target
    }

    /// Moves to `secs` after the next epoch boundary.
    pub fn advance_to_epoch_boundary_plus(&mut self, secs: u64) -> u64 {
        let current = self.current_epoch(&self.env);
        let boundary = self.start_timestamp + (current + 1) * self.epoch_duration_secs;
        let target = boundary.saturating_add(secs);
        self.set_timestamp(target);
        target
    }

    /// Timestamp of the start of `epoch`.
    pub fn epoch_start(&self, epoch: u64) -> u64 {
        self.start_timestamp + epoch * self.epoch_duration_secs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn epoch_arithmetic_and_sequence_correlation() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);
        env.ledger().set_sequence_number(10);
        let mut stepper = EpochStepper::new(&env, 100).with_seconds_per_ledger(5);
        assert_eq!(stepper.current_epoch(&env), 0);

        stepper.advance_epochs(3);
        assert_eq!(env.ledger().timestamp(), 1_300);
        assert_eq!(env.ledger().sequence(), 10 + 300 / 5);
        assert_eq!(stepper.current_epoch(&env), 3);

        stepper.advance_to_epoch(5);
        assert_eq!(stepper.current_epoch(&env), 5);
        assert_eq!(env.ledger().timestamp(), 1_500);
        assert_eq!(env.ledger().sequence(), 10 + 500 / 5);
    }

    #[test]
    fn boundary_minus_and_plus_helpers() {
        let env = Env::default();
        env.ledger().set_timestamp(0);
        let mut stepper = EpochStepper::new(&env, 60);
        stepper.advance_to_epoch_boundary_minus(1);
        assert_eq!(env.ledger().timestamp(), 59);
        assert_eq!(stepper.current_epoch(&env), 0);
        stepper.advance_to_epoch_boundary_plus(1);
        assert_eq!(env.ledger().timestamp(), 61);
        assert_eq!(stepper.current_epoch(&env), 1);
    }

    #[test]
    fn jitter_is_deterministic_and_correlated() {
        let env_a = Env::default();
        env_a.ledger().set_timestamp(0);
        let env_b = Env::default();
        env_b.ledger().set_timestamp(0);
        let mut a = EpochStepper::new(&env_a, 100).with_jitter(10, 42);
        let mut b = EpochStepper::new(&env_b, 100).with_jitter(10, 42);
        for _ in 0..5 {
            let ta = a.advance_seconds(100);
            let tb = b.advance_seconds(100);
            assert_eq!(ta, tb);
            assert_eq!(env_a.ledger().sequence(), env_b.ledger().sequence());
            let elapsed = env_a.ledger().timestamp();
            assert_eq!(env_a.ledger().sequence(), (elapsed / 5) as u32);
        }
    }

    #[test]
    fn per_epoch_hooks_fire_for_every_crossed_boundary() {
        let env = Env::default();
        env.ledger().set_timestamp(0);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let recorder = Rc::clone(&seen);
        let mut stepper = EpochStepper::new(&env, 50);
        stepper.on_epoch(move |epoch, _env| {
            recorder.borrow_mut().push(epoch);
        });
        stepper.advance_epochs(4);
        assert_eq!(*seen.borrow(), vec![1, 2, 3, 4]);
    }
}
