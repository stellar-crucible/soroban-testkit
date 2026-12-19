//! Monotonic sequence assertions for accrual, share-price, and nonce tests.
//!
//! [`MonotonicWatcher`] records labelled values step by step and verifies that
//! the series never regresses (or strictly increases), optionally enforcing a
//! maximum allowed step jump to catch sudden manipulative spikes. The
//! [`assert_monotonic!`] and [`assert_strictly_increasing!`] macros apply the
//! same checks to a slice in one line.
//!
//! Failures print the exact step transition `step[i-1] -> step[i]` and the full
//! value series.

use std::fmt;

/// Numeric step-jump comparison used by optional maximum jump bounds.
pub trait StepJump: Sized {
    /// True when the jump from `previous` to `next` exceeds `max_jump`.
    fn exceeds_step_jump(previous: &Self, next: &Self, max_jump: &Self) -> bool;
}

macro_rules! impl_unsigned_step_jump {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl StepJump for $ty {
                fn exceeds_step_jump(previous: &Self, next: &Self, max_jump: &Self) -> bool {
                    match next.checked_sub(*previous) {
                        Some(delta) => delta > *max_jump,
                        None => true,
                    }
                }
            }
        )+
    };
}

macro_rules! impl_signed_step_jump {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl StepJump for $ty {
                fn exceeds_step_jump(previous: &Self, next: &Self, max_jump: &Self) -> bool {
                    match next.checked_sub(*previous) {
                        Some(delta) => delta > *max_jump,
                        None => true,
                    }
                }
            }
        )+
    };
}

impl_unsigned_step_jump!(u32, u64, u128, usize);
impl_signed_step_jump!(i32, i64, i128, isize);

/// Reason a monotonic check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MonotonicViolation {
    /// Current value is lower than the previous value.
    Regression,
    /// Current value equals the previous value in strict mode.
    FlatPlateau,
    /// Step jump is larger than the configured maximum.
    StepJumpExceeded {
        /// Rendered maximum allowed jump.
        max_jump: String,
    },
}

impl fmt::Display for MonotonicViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MonotonicViolation::Regression => f.write_str("regression"),
            MonotonicViolation::FlatPlateau => f.write_str("flat plateau in strict mode"),
            MonotonicViolation::StepJumpExceeded { max_jump } => {
                write!(f, "step jump exceeded max jump {max_jump}")
            }
        }
    }
}

/// Structured failure for a monotonic series or watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonotonicFailure {
    /// Index of the failing current step in the recorded series.
    pub step: usize,
    /// Label of the previous step.
    pub previous_label: String,
    /// Value of the previous step.
    pub previous_value: String,
    /// Label of the current step.
    pub current_label: String,
    /// Value of the current step.
    pub current_value: String,
    /// Kind of violation.
    pub violation: MonotonicViolation,
    /// Full series rendered as `label=value`.
    pub series: Vec<String>,
}

impl MonotonicFailure {
    /// Render the failure message with transition and full series.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "monotonic assertion failed: step[{}] -> step[{}]: {} ({}) -> {} ({}): {}\n",
            self.step - 1,
            self.step,
            self.previous_label,
            self.previous_value,
            self.current_label,
            self.current_value,
            self.violation
        ));
        out.push_str("series:\n");
        for (index, entry) in self.series.iter().enumerate() {
            out.push_str(&format!("  step[{index}]: {entry}\n"));
        }
        out
    }
}

impl fmt::Display for MonotonicFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_text())
    }
}

/// One recorded watcher step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonotonicStep<T> {
    /// Step label.
    pub label: String,
    /// Recorded value.
    pub value: T,
}

type StepJumpPredicate<T> = Box<dyn Fn(&T, &T) -> bool>;
type SliceJumpCheck<'a, T> = (&'a dyn Fn(&T, &T) -> bool, String);

/// Stateful step-by-step monotonic watcher over any `Ord + Display` type.
pub struct MonotonicWatcher<T: Ord + fmt::Display> {
    strict: bool,
    max_step_jump: Option<StepJumpPredicate<T>>,
    steps: Vec<MonotonicStep<T>>,
}

impl<T: Ord + fmt::Display> MonotonicWatcher<T> {
    /// Create a non-decreasing watcher (equal consecutive values are allowed).
    pub fn new() -> Self {
        Self {
            strict: false,
            max_step_jump: None,
            steps: Vec::new(),
        }
    }

    /// Create a strictly increasing watcher (flat plateaus fail).
    pub fn strictly_increasing() -> Self {
        Self {
            strict: true,
            max_step_jump: None,
            steps: Vec::new(),
        }
    }

    /// Record one labelled step.
    pub fn record(&mut self, label: impl Into<String>, value: T) -> &mut Self {
        self.steps.push(MonotonicStep {
            label: label.into(),
            value,
        });
        self
    }

    /// Number of recorded steps.
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// True when no steps are recorded.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Check the recorded series without panicking.
    #[allow(clippy::result_large_err)]
    pub fn check(&self) -> Result<(), MonotonicFailure> {
        self.check_series(&self.steps)
    }

    /// Panic with transition and full series when the check fails.
    #[track_caller]
    pub fn assert(&self) {
        if let Err(failure) = self.check() {
            panic!("{failure}");
        }
    }

    #[allow(clippy::result_large_err)]
    fn check_series(&self, steps: &[MonotonicStep<T>]) -> Result<(), MonotonicFailure> {
        let series = steps
            .iter()
            .map(|step| format!("{}={}", step.label, step.value))
            .collect::<Vec<_>>();

        for index in 1..steps.len() {
            let previous = &steps[index - 1];
            let current = &steps[index];
            let violation = if current.value < previous.value {
                Some(MonotonicViolation::Regression)
            } else if self.strict && current.value == previous.value {
                Some(MonotonicViolation::FlatPlateau)
            } else if let Some(exceeds) = &self.max_step_jump {
                if exceeds(&previous.value, &current.value) {
                    Some(MonotonicViolation::StepJumpExceeded {
                        max_jump: "<configured bound>".to_string(),
                    })
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(violation) = violation {
                return Err(MonotonicFailure {
                    step: index,
                    previous_label: previous.label.clone(),
                    previous_value: previous.value.to_string(),
                    current_label: current.label.clone(),
                    current_value: current.value.to_string(),
                    violation,
                    series,
                });
            }
        }
        Ok(())
    }
}

impl<T: Ord + fmt::Display> Default for MonotonicWatcher<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Ord + fmt::Display + StepJump + 'static> MonotonicWatcher<T> {
    /// Set a maximum allowed increase between consecutive steps.
    pub fn with_max_step_jump(mut self, max_jump: T) -> Self {
        self.max_step_jump = Some(Box::new(move |previous, next| {
            T::exceeds_step_jump(previous, next, &max_jump)
        }));
        self
    }
}

#[allow(clippy::result_large_err)]
fn check_slice<T: Ord + fmt::Display>(
    values: &[T],
    strict: bool,
    jump: Option<SliceJumpCheck<'_, T>>,
) -> Result<(), MonotonicFailure> {
    let series = values
        .iter()
        .enumerate()
        .map(|(index, value)| format!("step[{index}]={value}"))
        .collect::<Vec<_>>();

    for index in 1..values.len() {
        let previous = &values[index - 1];
        let current = &values[index];
        let violation = if current < previous {
            Some(MonotonicViolation::Regression)
        } else if strict && current == previous {
            Some(MonotonicViolation::FlatPlateau)
        } else if let Some((exceeds, rendered)) = &jump {
            if exceeds(previous, current) {
                Some(MonotonicViolation::StepJumpExceeded {
                    max_jump: rendered.clone(),
                })
            } else {
                None
            }
        } else {
            None
        };

        if let Some(violation) = violation {
            return Err(MonotonicFailure {
                step: index,
                previous_label: format!("step[{}]", index - 1),
                previous_value: previous.to_string(),
                current_label: format!("step[{index}]"),
                current_value: current.to_string(),
                violation,
                series,
            });
        }
    }
    Ok(())
}

/// Check that a slice never decreases.
#[track_caller]
pub fn assert_monotonic_slice<T: Ord + fmt::Display>(values: &[T]) {
    if let Err(failure) = check_slice::<T>(
        values,
        false,
        Option::<(&dyn Fn(&T, &T) -> bool, String)>::None,
    ) {
        panic!("{failure}");
    }
}

/// Check that a slice never decreases and obeys a maximum step jump.
#[track_caller]
pub fn assert_monotonic_slice_with_jump<T: Ord + fmt::Display + StepJump>(
    values: &[T],
    max_jump: T,
) {
    let rendered = max_jump.to_string();
    let exceeds = |previous: &T, next: &T| T::exceeds_step_jump(previous, next, &max_jump);
    if let Err(failure) = check_slice(values, false, Some((&exceeds, rendered))) {
        panic!("{failure}");
    }
}

/// Check that a slice strictly increases.
#[track_caller]
pub fn assert_strictly_increasing_slice<T: Ord + fmt::Display>(values: &[T]) {
    if let Err(failure) = check_slice::<T>(
        values,
        true,
        Option::<(&dyn Fn(&T, &T) -> bool, String)>::None,
    ) {
        panic!("{failure}");
    }
}

/// Check that a slice strictly increases and obeys a maximum step jump.
#[track_caller]
pub fn assert_strictly_increasing_slice_with_jump<T: Ord + fmt::Display + StepJump>(
    values: &[T],
    max_jump: T,
) {
    let rendered = max_jump.to_string();
    let exceeds = |previous: &T, next: &T| T::exceeds_step_jump(previous, next, &max_jump);
    if let Err(failure) = check_slice(values, true, Some((&exceeds, rendered))) {
        panic!("{failure}");
    }
}

/// Assert that a slice is non-decreasing, with an optional `max_jump = value`.
#[macro_export]
macro_rules! assert_monotonic {
    ($values:expr $(,)?) => {{
        $crate::monotonic::assert_monotonic_slice(&($values)[..]);
    }};
    ($values:expr, max_jump = $max:expr $(,)?) => {{
        $crate::monotonic::assert_monotonic_slice_with_jump(&($values)[..], $max);
    }};
}

/// Assert that a slice strictly increases, with an optional `max_jump = value`.
#[macro_export]
macro_rules! assert_strictly_increasing {
    ($values:expr $(,)?) => {{
        $crate::monotonic::assert_strictly_increasing_slice(&($values)[..]);
    }};
    ($values:expr, max_jump = $max:expr $(,)?) => {{
        $crate::monotonic::assert_strictly_increasing_slice_with_jump(&($values)[..], $max);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increasing_series_passes() {
        let values = [1i128, 2, 3, 10];
        assert_monotonic!(values);
        assert_strictly_increasing!(values);
    }

    #[test]
    fn non_decreasing_allows_flat_values() {
        let values = [5u128, 5, 7];
        assert_monotonic!(values);
        let mut watcher = MonotonicWatcher::new();
        watcher.record("epoch1", 5u128).record("epoch2", 5u128);
        watcher.assert();
    }

    #[test]
    #[should_panic(expected = "flat plateau")]
    fn strictly_increasing_rejects_flat_plateau() {
        let values = [5u64, 5, 6];
        assert_strictly_increasing!(values);
    }

    #[test]
    #[should_panic(expected = "regression")]
    fn regression_failure_prints_transition_and_series() {
        let mut watcher = MonotonicWatcher::new();
        watcher
            .record("price0", 100i128)
            .record("price1", 120i128)
            .record("price2", 110i128);
        let failure = watcher.check().expect_err("must fail");
        let text = failure.to_text();
        assert!(text.contains("step[1] -> step[2]"));
        assert!(text.contains("price1 (120) -> price2 (110)"));
        assert!(text.contains("step[0]: price0=100"));
        panic!("{failure}");
    }

    #[test]
    #[should_panic(expected = "step jump exceeded")]
    fn spike_breach_is_detected() {
        let values = [10u64, 12, 500];
        assert_monotonic!(values, max_jump = 50);
    }

    #[test]
    fn watcher_supports_max_jump_on_integer_and_strict_mode() {
        let mut watcher = MonotonicWatcher::strictly_increasing().with_max_step_jump(10i128);
        watcher
            .record("t0", 100i128)
            .record("t1", 105i128)
            .record("t2", 110i128);
        watcher.assert();

        watcher.record("t3", 150i128);
        let failure = watcher.check().expect_err("jump must fail");
        assert!(matches!(
            failure.violation,
            MonotonicViolation::StepJumpExceeded { .. }
        ));
    }
}
