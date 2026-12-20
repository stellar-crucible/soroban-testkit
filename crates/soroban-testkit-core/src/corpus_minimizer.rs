//! Deterministic minimization of a failing action sequence.
//!
//! A corpus entry or fuzz failure often arrives as dozens of steps, only a
//! few of which matter. [`SequenceMinimizer`] shrinks such a sequence with
//! the classic ddmin algorithm (Zeller & Hildebrandt): it tries removing
//! chunks of steps at a doubling granularity, then finishes with greedy
//! single-step removal passes. The result is a subsequence — original order
//! preserved — that still reproduces the failure and, budget permitting, is
//! *1-minimal*: removing any single remaining step makes the failure stop
//! reproducing. 1-minimal is not a promise of a globally smallest
//! reproducer, but every step left in it is load-bearing.
//!
//! The caller supplies the oracle as a predicate: it returns `true` exactly
//! when a candidate sequence still reproduces the failure. The predicate
//! should be deterministic — the same candidate should always get the same
//! answer — because the minimizer's own determinism (fixed left-to-right
//! chunk order, no randomness, no hashing) only carries through if the
//! oracle's answers do.
//!
//! Every predicate call counts as one attempt against a step-count budget
//! ([`SequenceMinimizer::with_max_attempts`]), so minimization always
//! terminates and can be bounded for CI. The predicate is never called once
//! the budget is spent; instead the best reproducing subsequence found so
//! far is returned with [`MinimizationStats::budget_exhausted`] set.
//!
//! ```rust
//! use soroban_testkit_core::corpus_minimizer::SequenceMinimizer;
//!
//! let actions: Vec<u32> = (0..50).collect();
//! let result = SequenceMinimizer::new().minimize(&actions, |candidate| {
//!     candidate.contains(&7) && candidate.contains(&13)
//! });
//!
//! assert_eq!(result.minimized, vec![7, 13]);
//! assert_eq!(result.original_indices, vec![7, 13]);
//! assert!(result.stats.reproduced);
//! println!("{}", result.to_json_string().unwrap());
//! ```

use serde::{Deserialize, Serialize};

/// Default predicate-call budget for [`SequenceMinimizer::new`].
///
/// Generous enough to shrink a 50-step sequence to its essentials many
/// times over, small enough that a pathological oracle still terminates
/// quickly in CI.
pub const DEFAULT_MAX_ATTEMPTS: usize = 10_000;

/// Counts and outcome of one minimization run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimizationStats {
    /// Length of the input sequence.
    pub original_len: usize,
    /// Length of the minimized sequence.
    pub minimized_len: usize,
    /// Predicate calls actually made. Never exceeds the configured budget.
    pub attempts: usize,
    /// `true` when minimization stopped because the attempt budget ran out
    /// before 1-minimality could be established. The returned sequence
    /// still reproduces (when `reproduced` is set); it just may contain
    /// steps that further attempts would have removed.
    pub budget_exhausted: bool,
    /// `true` when the input sequence reproduced the failure, and therefore
    /// the minimized sequence does too. `false` when the input did not
    /// reproduce — or could not be checked at all because the budget was
    /// zero — in which case the input is returned unchanged.
    pub reproduced: bool,
}

/// The outcome of [`SequenceMinimizer::minimize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimizationResult<A> {
    /// The minimized subsequence, in original order. When
    /// `stats.reproduced` is set this still reproduces the failure; when it
    /// is not, this is the input unchanged.
    pub minimized: Vec<A>,
    /// Index of each minimized step in the original sequence, parallel to
    /// `minimized` and strictly increasing.
    pub original_indices: Vec<usize>,
    /// Counts and outcome of the run.
    pub stats: MinimizationStats,
}

impl<A> MinimizationResult<A> {
    /// Number of steps in the minimized sequence.
    pub fn len(&self) -> usize {
        self.minimized.len()
    }

    /// `true` when the minimized sequence has no steps.
    pub fn is_empty(&self) -> bool {
        self.minimized.is_empty()
    }
}

impl<A: Clone> MinimizationResult<A> {
    /// The serializable reproducer form: each minimized step paired with
    /// its original index, plus the run statistics.
    pub fn reproducer(&self) -> MinimizedReproducer<A> {
        MinimizedReproducer {
            steps: self
                .original_indices
                .iter()
                .zip(&self.minimized)
                .map(|(&index, action)| MinimizedStep {
                    index,
                    action: action.clone(),
                })
                .collect(),
            stats: self.stats,
        }
    }

    /// Consuming form of [`MinimizationResult::reproducer`], without
    /// cloning the actions.
    pub fn into_reproducer(self) -> MinimizedReproducer<A> {
        MinimizedReproducer {
            steps: self
                .original_indices
                .into_iter()
                .zip(self.minimized)
                .map(|(index, action)| MinimizedStep { index, action })
                .collect(),
            stats: self.stats,
        }
    }
}

impl<A: Clone + Serialize> MinimizationResult<A> {
    /// The reproducer as a JSON value:
    /// `{"steps": [{"index": …, "action": …}, …], "stats": {…}}`.
    pub fn to_json(&self) -> Result<serde_json::Value, serde_json::Error> {
        self.reproducer().to_json()
    }

    /// The reproducer as a pretty-printed JSON string, ready to store as a
    /// corpus entry.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        self.reproducer().to_json_string()
    }
}

/// One step of a minimized reproducer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimizedStep<A> {
    /// Index of this step in the original sequence.
    pub index: usize,
    /// The step itself.
    pub action: A,
}

/// A minimized reproducer in serializable form: the surviving steps with
/// their original indices, plus the minimization statistics.
///
/// This is the shape written to a corpus: replaying `steps` in order
/// reproduces the failure, and `stats` records how much was shrunk away
/// and at what cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimizedReproducer<A> {
    /// Surviving steps, in original order.
    pub steps: Vec<MinimizedStep<A>>,
    /// Counts and outcome of the minimization run.
    pub stats: MinimizationStats,
}

impl<A: Serialize> MinimizedReproducer<A> {
    /// This reproducer as a JSON value.
    pub fn to_json(&self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::to_value(self)
    }

    /// This reproducer as a pretty-printed JSON string.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

impl<A: for<'de> Deserialize<'de>> MinimizedReproducer<A> {
    /// Parse a reproducer previously written with
    /// [`MinimizedReproducer::to_json_string`].
    pub fn from_json_str(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }
}

/// Shrinks a reproducing action sequence to a 1-minimal subsequence.
///
/// Configure the attempt budget with [`SequenceMinimizer::with_max_attempts`]
/// and run with [`SequenceMinimizer::minimize`]. One minimizer can be reused
/// for many sequences; it holds no per-run state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceMinimizer {
    max_attempts: usize,
}

impl Default for SequenceMinimizer {
    fn default() -> Self {
        Self::new()
    }
}

impl SequenceMinimizer {
    /// A minimizer with the [`DEFAULT_MAX_ATTEMPTS`] budget.
    pub fn new() -> Self {
        Self {
            max_attempts: DEFAULT_MAX_ATTEMPTS,
        }
    }

    /// Set the maximum number of predicate calls one `minimize` run may
    /// make, counting the initial check of the full input.
    ///
    /// A budget of zero means the predicate is never called: the input is
    /// returned unchanged with `reproduced: false` and
    /// `budget_exhausted: true`, since nothing could be verified.
    pub fn with_max_attempts(mut self, max_attempts: usize) -> Self {
        self.max_attempts = max_attempts;
        self
    }

    /// The configured predicate-call budget.
    pub fn max_attempts(&self) -> usize {
        self.max_attempts
    }

    /// Minimize `actions` while `predicate` keeps returning `true`
    /// ("the failure still reproduces").
    ///
    /// The input is checked first. If it does not reproduce — or the budget
    /// is zero, so it cannot be checked — it is returned unchanged with
    /// `stats.reproduced == false`; there is nothing sound to shrink.
    ///
    /// Otherwise ddmin chunk removal runs first (granularity doubling from
    /// halves down to single steps, chunks tried left to right), followed
    /// by greedy single-step removal passes repeated until a full pass
    /// removes nothing. That final pass tests every single-step removal
    /// against the final sequence, so when the budget allows it to finish,
    /// the result is guaranteed 1-minimal regardless of whether the
    /// predicate is monotone. Only reproducing candidates are ever
    /// accepted, so the returned sequence reproduces even when the budget
    /// runs out mid-run.
    ///
    /// Attempts never exceed the configured budget: the cap is checked
    /// before every predicate call, and once it is hit no further calls
    /// are made.
    pub fn minimize<A: Clone>(
        &self,
        actions: &[A],
        mut predicate: impl FnMut(&[A]) -> bool,
    ) -> MinimizationResult<A> {
        let original_len = actions.len();
        let mut budget = PredicateBudget {
            predicate: &mut predicate,
            attempts: 0,
            max_attempts: self.max_attempts,
            budget_exhausted: false,
        };

        // `None` means a zero budget: nothing was verified, so claim nothing.
        let reproduced = budget.test(actions).unwrap_or_default();
        if !reproduced {
            return MinimizationResult {
                minimized: actions.to_vec(),
                original_indices: (0..original_len).collect(),
                stats: MinimizationStats {
                    original_len,
                    minimized_len: original_len,
                    attempts: budget.attempts,
                    budget_exhausted: budget.budget_exhausted,
                    reproduced: false,
                },
            };
        }

        // Surviving steps, each carrying its original index.
        let mut current: Vec<(usize, A)> = actions.iter().cloned().enumerate().collect();

        ddmin(&mut current, &mut budget);
        if !budget.budget_exhausted {
            greedy_single_removal(&mut current, &mut budget);
        }

        let (original_indices, minimized): (Vec<usize>, Vec<A>) = current.into_iter().unzip();
        MinimizationResult {
            stats: MinimizationStats {
                original_len,
                minimized_len: minimized.len(),
                attempts: budget.attempts,
                budget_exhausted: budget.budget_exhausted,
                reproduced: true,
            },
            minimized,
            original_indices,
        }
    }
}

/// Predicate wrapper enforcing the attempt budget.
///
/// `test` returns `None` — without calling the predicate — once the budget
/// is spent, and records that the budget was exhausted.
struct PredicateBudget<'a, P> {
    predicate: &'a mut P,
    attempts: usize,
    max_attempts: usize,
    budget_exhausted: bool,
}

impl<P> PredicateBudget<'_, P> {
    fn test<A>(&mut self, candidate: &[A]) -> Option<bool>
    where
        P: FnMut(&[A]) -> bool,
    {
        if self.attempts >= self.max_attempts {
            self.budget_exhausted = true;
            return None;
        }
        self.attempts += 1;
        Some((self.predicate)(candidate))
    }
}

/// Actions of `current` with the `start..end` chunk removed.
fn candidate_without<A: Clone>(
    current: &[(usize, A)],
    start: usize,
    end: usize,
) -> Vec<(usize, A)> {
    current[..start]
        .iter()
        .chain(&current[end..])
        .cloned()
        .collect()
}

/// Just the actions of an indexed candidate, for the predicate.
fn actions_of<A: Clone>(indexed: &[(usize, A)]) -> Vec<A> {
    indexed.iter().map(|(_, action)| action.clone()).collect()
}

/// Classic ddmin: try removing each of `granularity` chunks; on success
/// keep the smaller sequence and restart slightly coarser, on failure
/// double the granularity until chunks are single steps.
fn ddmin<A: Clone, P: FnMut(&[A]) -> bool>(
    current: &mut Vec<(usize, A)>,
    budget: &mut PredicateBudget<'_, P>,
) {
    let mut granularity = 2usize;
    while current.len() >= 2 {
        let chunk_size = current.len().div_ceil(granularity);
        let mut reduced = false;
        let mut start = 0;
        while start < current.len() {
            let end = (start + chunk_size).min(current.len());
            let candidate = candidate_without(current, start, end);
            match budget.test(&actions_of(&candidate)) {
                // Budget spent: keep the best reproducing sequence so far.
                None => return,
                Some(true) => {
                    *current = candidate;
                    granularity = granularity.saturating_sub(1).max(2);
                    reduced = true;
                    break;
                }
                Some(false) => start = end,
            }
        }
        if !reduced {
            if granularity >= current.len() {
                // Single-step chunks all failed: already 1-minimal as far
                // as ddmin can tell. The greedy pass confirms it.
                break;
            }
            granularity = granularity.saturating_mul(2).min(current.len());
        }
    }
}

/// Greedy single-step removal, repeated until a full pass removes nothing.
///
/// The final, removal-free pass has tested removing every remaining step
/// from the final sequence itself, which is exactly 1-minimality. Repeating
/// passes (rather than stopping after one) keeps that guarantee even for
/// non-monotone predicates, where removing a later step can make an
/// earlier-kept step removable.
fn greedy_single_removal<A: Clone, P: FnMut(&[A]) -> bool>(
    current: &mut Vec<(usize, A)>,
    budget: &mut PredicateBudget<'_, P>,
) {
    loop {
        let mut removed_any = false;
        let mut index = 0;
        while index < current.len() {
            let candidate = candidate_without(current, index, index + 1);
            match budget.test(&actions_of(&candidate)) {
                None => return,
                Some(true) => {
                    *current = candidate;
                    removed_any = true;
                    // Do not advance: a new step shifted into `index`.
                }
                Some(false) => index += 1,
            }
        }
        if !removed_any {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// Assert `minimized` reproduces and removing any single step breaks it.
    fn assert_one_minimal<A: Clone>(minimized: &[A], predicate: impl Fn(&[A]) -> bool) {
        assert!(predicate(minimized), "minimized sequence must reproduce");
        for index in 0..minimized.len() {
            let without: Vec<A> = minimized[..index]
                .iter()
                .chain(&minimized[index + 1..])
                .cloned()
                .collect();
            assert!(
                !predicate(&without),
                "removing step {index} must break reproduction"
            );
        }
    }

    #[test]
    fn shrinks_fifty_steps_to_two_essential() {
        let actions: Vec<u32> = (0..50).collect();
        let predicate = |candidate: &[u32]| candidate.contains(&7) && candidate.contains(&13);

        let result = SequenceMinimizer::new().minimize(&actions, predicate);

        assert_eq!(result.minimized, vec![7, 13]);
        assert_eq!(result.original_indices, vec![7, 13]);
        assert_eq!(result.stats.original_len, 50);
        assert_eq!(result.stats.minimized_len, 2);
        assert!(result.stats.reproduced);
        assert!(!result.stats.budget_exhausted);
        assert!(result.stats.attempts > 0);
        assert!(result.stats.attempts <= DEFAULT_MAX_ATTEMPTS);
        assert_one_minimal(&result.minimized, predicate);
    }

    #[test]
    fn shrinks_fifty_steps_to_three_order_sensitive_essential() {
        let mut actions = vec![0u32; 50];
        actions[5] = 101;
        actions[23] = 102;
        actions[41] = 103;
        // Reproduces only when 101, 102, 103 appear as a subsequence.
        let predicate = |candidate: &[u32]| {
            let mut wanted = [101, 102, 103].into_iter();
            let mut next = wanted.next();
            for action in candidate {
                if Some(*action) == next {
                    next = wanted.next();
                }
            }
            next.is_none()
        };

        let result = SequenceMinimizer::new().minimize(&actions, predicate);

        assert_eq!(result.minimized, vec![101, 102, 103]);
        assert_eq!(result.original_indices, vec![5, 23, 41]);
        assert_eq!(result.stats.original_len, 50);
        assert_eq!(result.stats.minimized_len, 3);
        assert!(result.stats.reproduced);
        assert!(!result.stats.budget_exhausted);
        assert_one_minimal(&result.minimized, predicate);
    }

    #[test]
    fn minimization_is_deterministic() {
        let actions: Vec<u32> = (0..50).collect();
        let predicate = |candidate: &[u32]| candidate.contains(&7) && candidate.contains(&13);

        let first = SequenceMinimizer::new().minimize(&actions, predicate);
        let second = SequenceMinimizer::new().minimize(&actions, predicate);

        assert_eq!(first.minimized, second.minimized);
        assert_eq!(first.original_indices, second.original_indices);
        assert_eq!(first.stats, second.stats);
    }

    #[test]
    fn already_minimal_input_is_returned_unchanged() {
        let actions = vec![7u32, 13];
        let predicate = |candidate: &[u32]| candidate.contains(&7) && candidate.contains(&13);

        let result = SequenceMinimizer::new().minimize(&actions, predicate);

        assert_eq!(result.minimized, actions);
        assert_eq!(result.original_indices, vec![0, 1]);
        assert_eq!(result.stats.minimized_len, 2);
        assert!(result.stats.reproduced);
        assert!(!result.stats.budget_exhausted);
        assert_one_minimal(&result.minimized, predicate);
    }

    #[test]
    fn small_cap_terminates_with_budget_exhausted_and_still_reproduces() {
        let actions: Vec<u32> = (0..50).collect();
        let calls = Cell::new(0usize);
        let predicate = |candidate: &[u32]| {
            calls.set(calls.get() + 1);
            candidate.contains(&7) && candidate.contains(&13)
        };

        let result = SequenceMinimizer::new()
            .with_max_attempts(5)
            .minimize(&actions, predicate);

        assert_eq!(result.stats.attempts, 5);
        assert_eq!(
            calls.get(),
            5,
            "predicate must never be called past the cap"
        );
        assert!(result.stats.budget_exhausted);
        assert!(result.stats.reproduced);
        assert!(result.stats.minimized_len <= 50);
        assert!(
            result.minimized.contains(&7) && result.minimized.contains(&13),
            "budget-limited result must still reproduce"
        );
    }

    #[test]
    fn cap_of_one_only_checks_the_input() {
        let actions: Vec<u32> = (0..50).collect();
        let result = SequenceMinimizer::new()
            .with_max_attempts(1)
            .minimize(&actions, |candidate: &[u32]| {
                candidate.contains(&7) && candidate.contains(&13)
            });

        assert_eq!(result.stats.attempts, 1);
        assert!(result.stats.budget_exhausted);
        assert!(result.stats.reproduced);
        assert_eq!(result.minimized, actions);
    }

    #[test]
    fn zero_cap_never_calls_the_predicate() {
        let actions = vec![7u32, 13];
        let calls = Cell::new(0usize);
        let result =
            SequenceMinimizer::new()
                .with_max_attempts(0)
                .minimize(&actions, |_: &[u32]| {
                    calls.set(calls.get() + 1);
                    true
                });

        assert_eq!(calls.get(), 0);
        assert_eq!(result.stats.attempts, 0);
        assert!(result.stats.budget_exhausted);
        assert!(!result.stats.reproduced);
        assert_eq!(result.minimized, actions);
        assert_eq!(result.original_indices, vec![0, 1]);
    }

    #[test]
    fn non_reproducing_input_is_returned_unchanged() {
        let actions: Vec<u32> = (0..50).collect();
        let result = SequenceMinimizer::new()
            .minimize(&actions, |candidate: &[u32]| candidate.contains(&999));

        assert_eq!(result.minimized, actions);
        assert_eq!(result.original_indices, (0..50).collect::<Vec<_>>());
        assert_eq!(result.stats.original_len, 50);
        assert_eq!(result.stats.minimized_len, 50);
        assert_eq!(result.stats.attempts, 1);
        assert!(!result.stats.reproduced);
        assert!(!result.stats.budget_exhausted);
    }

    #[test]
    fn empty_and_fully_removable_inputs_minimize_to_empty() {
        let empty: Vec<u32> = Vec::new();
        let result = SequenceMinimizer::new().minimize(&empty, |_| true);
        assert!(result.is_empty());
        assert!(result.original_indices.is_empty());
        assert!(result.stats.reproduced);
        assert_eq!(result.stats.minimized_len, 0);

        // Every step is removable when even the empty sequence reproduces.
        let result = SequenceMinimizer::new().minimize(&[1u32, 2, 3], |_| true);
        assert!(result.is_empty());
        assert!(result.original_indices.is_empty());
        assert!(result.stats.reproduced);
        assert!(!result.stats.budget_exhausted);
    }

    #[test]
    fn builder_sets_and_reports_the_budget() {
        assert_eq!(
            SequenceMinimizer::new().max_attempts(),
            DEFAULT_MAX_ATTEMPTS
        );
        assert_eq!(
            SequenceMinimizer::default().max_attempts(),
            DEFAULT_MAX_ATTEMPTS
        );
        assert_eq!(
            SequenceMinimizer::new()
                .with_max_attempts(42)
                .max_attempts(),
            42
        );
    }

    #[test]
    fn json_carries_step_indices_and_stats() {
        let actions: Vec<u32> = (0..50).collect();
        let result = SequenceMinimizer::new().minimize(&actions, |candidate: &[u32]| {
            candidate.contains(&7) && candidate.contains(&13)
        });

        let json = result.to_json().unwrap();
        assert_eq!(
            json["steps"],
            serde_json::json!([
                {"index": 7, "action": 7},
                {"index": 13, "action": 13},
            ])
        );
        assert_eq!(json["stats"]["original_len"], 50);
        assert_eq!(json["stats"]["minimized_len"], 2);
        assert_eq!(json["stats"]["attempts"], result.stats.attempts);
        assert_eq!(json["stats"]["budget_exhausted"], false);
        assert_eq!(json["stats"]["reproduced"], true);

        // The string form parses back to the same value and round-trips
        // through the reproducer struct.
        let text = result.to_json_string().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, json);
        let reproducer = MinimizedReproducer::<u32>::from_json_str(&text).unwrap();
        assert_eq!(reproducer, result.reproducer());
        assert_eq!(reproducer.steps[0].index, 7);
        assert_eq!(reproducer.steps[1].action, 13);
    }

    #[test]
    fn json_supports_struct_actions() {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        struct Action {
            kind: String,
            amount: u64,
        }

        let actions: Vec<Action> = (0..20)
            .map(|i| Action {
                kind: if i == 3 || i == 17 {
                    "essential".to_string()
                } else {
                    "filler".to_string()
                },
                amount: i,
            })
            .collect();
        let result = SequenceMinimizer::new().minimize(&actions, |candidate: &[Action]| {
            candidate.iter().filter(|a| a.kind == "essential").count() == 2
        });

        assert_eq!(result.original_indices, vec![3, 17]);
        let json = result.to_json().unwrap();
        assert_eq!(json["steps"][0]["index"], 3);
        assert_eq!(json["steps"][0]["action"]["kind"], "essential");
        assert_eq!(json["steps"][1]["action"]["amount"], 17);
        assert_eq!(json["stats"]["original_len"], 20);
        assert_eq!(json["stats"]["minimized_len"], 2);
    }
}
