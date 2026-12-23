//! Collection invariant assertions for Soroban `Vec` and `Map` state
//! (issue #320).
//!
//! Order books, priority queues and registry maps stored in Soroban `Vec` and
//! `Map` values must keep ordering, uniqueness, length and value invariants.
//! This module provides the checks and their macro forms:
//!
//! - [`assert_vec_sorted!`] (ascending, descending or custom comparator)
//! - [`assert_vec_unique!`]
//! - [`assert_vec_len_within!`]
//! - [`assert_map_keys_subset!`]
//! - [`assert_map_values!`] and [`assert_map_values_non_negative!`]
//! - [`assert_map_len_within!`]
//! - [`assert_map_invariants!`] for combining map checks
//!
//! Failures pinpoint the exact offending index, adjacent pair `(idx, a, b)` or
//! key-value entry.

use std::cmp::Ordering;
use std::fmt::Debug;
use std::ops::{Bound, Range, RangeFrom, RangeFull, RangeInclusive, RangeTo, RangeToInclusive};

use soroban_sdk::{Env, IntoVal, Map, TryFromVal, Val, Vec as SdkVec};

/// Expected ordering of a Soroban `Vec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortDirection {
    /// Non-decreasing: `a <= b` for every adjacent pair.
    Ascending,
    /// Non-increasing: `a >= b` for every adjacent pair.
    Descending,
}

impl SortDirection {
    pub fn as_str(&self) -> &'static str {
        match self {
            SortDirection::Ascending => "ascending",
            SortDirection::Descending => "descending",
        }
    }
}

fn vec_items<T>(vec: &SdkVec<T>) -> std::vec::Vec<T>
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
    <T as TryFromVal<Env, Val>>::Error: Debug,
{
    vec.iter().collect()
}

/// Check that a Soroban `Vec` is sorted in `direction`.
///
/// Returns an error naming the first out-of-order adjacent pair as
/// `(idx, a, b)`, where `idx` is the index of `a`.
pub fn check_vec_sorted<T>(vec: &SdkVec<T>, direction: SortDirection) -> Result<(), String>
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug + PartialOrd,
    <T as TryFromVal<Env, Val>>::Error: Debug,
{
    check_vec_sorted_by(vec, |a, b| match direction {
        SortDirection::Ascending => a.partial_cmp(b).unwrap_or(Ordering::Equal),
        SortDirection::Descending => b.partial_cmp(a).unwrap_or(Ordering::Equal),
    })
}

/// Check that a Soroban `Vec` is sorted by a custom comparator.
///
/// The comparator returns [`Ordering::Greater`] when the adjacent pair is out
/// of order for the intended ascending comparison; [`Ordering::Less`] or
/// [`Ordering::Equal`] passes.
pub fn check_vec_sorted_by<T, F>(vec: &SdkVec<T>, mut compare: F) -> Result<(), String>
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
    <T as TryFromVal<Env, Val>>::Error: Debug,
    F: FnMut(&T, &T) -> Ordering,
{
    let items = vec_items(vec);
    if items.len() < 2 {
        return Ok(());
    }
    for index in 0..items.len() - 1 {
        let a = &items[index];
        let b = &items[index + 1];
        if compare(a, b) == Ordering::Greater {
            return Err(format!(
                "vec is not sorted: out-of-order adjacent pair ({index}, {a:?}, {b:?}) — expected non-decreasing order"
            ));
        }
    }
    Ok(())
}

/// Check that a Soroban `Vec` has no duplicate elements.
///
/// Reports the duplicate element, its index and the first index it appeared at.
pub fn check_vec_unique<T>(vec: &SdkVec<T>) -> Result<(), String>
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug + PartialEq,
    <T as TryFromVal<Env, Val>>::Error: Debug,
{
    let items = vec_items(vec);
    for (index, item) in items.iter().enumerate() {
        if let Some(first) = items[..index].iter().position(|earlier| earlier == item) {
            return Err(format!(
                "vec contains duplicate element {item:?} at index {index} (first seen at index {first})"
            ));
        }
    }
    Ok(())
}

/// A length bound accepted by the collection length macros.
pub trait CollectionLenBound {
    /// Whether `len` satisfies this bound.
    fn contains_len(&self, len: usize) -> bool;
    /// Human-readable bound used in failure messages.
    fn describe(&self) -> String;
}

impl CollectionLenBound for usize {
    fn contains_len(&self, len: usize) -> bool {
        len <= *self
    }
    fn describe(&self) -> String {
        format!("at most {self}")
    }
}

impl CollectionLenBound for Range<usize> {
    fn contains_len(&self, len: usize) -> bool {
        self.start <= len && len < self.end
    }
    fn describe(&self) -> String {
        format!("{}..{}", self.start, self.end)
    }
}

impl CollectionLenBound for RangeInclusive<usize> {
    fn contains_len(&self, len: usize) -> bool {
        self.start() <= &len && &len <= self.end()
    }
    fn describe(&self) -> String {
        format!("{}..={}", self.start(), self.end())
    }
}

impl CollectionLenBound for RangeFrom<usize> {
    fn contains_len(&self, len: usize) -> bool {
        self.start <= len
    }
    fn describe(&self) -> String {
        format!("{}..", self.start)
    }
}

impl CollectionLenBound for RangeTo<usize> {
    fn contains_len(&self, len: usize) -> bool {
        len < self.end
    }
    fn describe(&self) -> String {
        format!("..{}", self.end)
    }
}

impl CollectionLenBound for RangeToInclusive<usize> {
    fn contains_len(&self, len: usize) -> bool {
        len <= self.end
    }
    fn describe(&self) -> String {
        format!("..={}", self.end)
    }
}

impl CollectionLenBound for RangeFull {
    fn contains_len(&self, _len: usize) -> bool {
        true
    }
    fn describe(&self) -> String {
        "..".to_string()
    }
}

/// Check a vector length against a bound.
pub fn check_vec_len_within<T>(
    vec: &SdkVec<T>,
    bound: impl CollectionLenBound,
) -> Result<(), String>
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
    <T as TryFromVal<Env, Val>>::Error: Debug,
{
    let len = vec.len() as usize;
    if bound.contains_len(len) {
        Ok(())
    } else {
        Err(format!(
            "vec length {len} is outside the allowed bound ({})",
            bound.describe()
        ))
    }
}

/// Something that can supply an allowed set of map keys.
pub trait MapKeySource<K> {
    fn collect_keys(&self) -> std::vec::Vec<K>;
}

impl<K: Clone, const N: usize> MapKeySource<K> for [K; N] {
    fn collect_keys(&self) -> std::vec::Vec<K> {
        self.to_vec()
    }
}

impl<K: Clone> MapKeySource<K> for [K] {
    fn collect_keys(&self) -> std::vec::Vec<K> {
        self.to_vec()
    }
}

impl<K: Clone> MapKeySource<K> for std::vec::Vec<K> {
    fn collect_keys(&self) -> std::vec::Vec<K> {
        self.clone()
    }
}

impl<K> MapKeySource<K> for SdkVec<K>
where
    K: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone,
    <K as TryFromVal<Env, Val>>::Error: Debug,
{
    fn collect_keys(&self) -> std::vec::Vec<K> {
        self.iter().collect()
    }
}

impl<K, T: MapKeySource<K> + ?Sized> MapKeySource<K> for &T {
    fn collect_keys(&self) -> std::vec::Vec<K> {
        (**self).collect_keys()
    }
}

fn map_entries<K, V>(map: &Map<K, V>) -> std::vec::Vec<(K, V)>
where
    K: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone,
{
    map.iter().collect()
}

/// Check that every key in `map` appears in the allowed key source.
///
/// Reports the first offending key together with its value.
pub fn check_map_keys_subset<K, V>(
    map: &Map<K, V>,
    allowed: impl MapKeySource<K>,
) -> Result<(), String>
where
    K: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug + PartialEq,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
{
    let allowed_keys = allowed.collect_keys();
    for (key, value) in map_entries(map) {
        if !allowed_keys.contains(&key) {
            return Err(format!(
                "map contains key {key:?} (value {value:?}) that is not in the allowed key set"
            ));
        }
    }
    Ok(())
}

/// Check that every map value satisfies `predicate`.
///
/// Reports the first offending key-value pair.
pub fn check_map_values_match<K, V, F>(map: &Map<K, V>, mut predicate: F) -> Result<(), String>
where
    K: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
    F: FnMut(&K, &V) -> bool,
{
    for (key, value) in map_entries(map) {
        if !predicate(&key, &value) {
            return Err(format!(
                "map entry (key={key:?}, value={value:?}) violates the value predicate"
            ));
        }
    }
    Ok(())
}

/// A map value that can be checked for non-negativity.
pub trait NonNegativeValue {
    fn is_non_negative(&self) -> bool;
}

macro_rules! impl_non_negative_unsigned {
    ($($ty:ty),* $(,)?) => {$(
        impl NonNegativeValue for $ty {
            fn is_non_negative(&self) -> bool {
                true
            }
        }
    )*};
}

macro_rules! impl_non_negative_signed {
    ($($ty:ty),* $(,)?) => {$(
        impl NonNegativeValue for $ty {
            fn is_non_negative(&self) -> bool {
                *self >= 0
            }
        }
    )*};
}

impl_non_negative_unsigned!(u8, u16, u32, u64, u128, usize);
impl_non_negative_signed!(i8, i16, i32, i64, i128, isize);

/// Check that every value in a map is non-negative.
///
/// Reports the first negative key-value pair. Supported for the standard
/// signed and unsigned integer types.
pub fn check_map_values_non_negative<K, V>(map: &Map<K, V>) -> Result<(), String>
where
    K: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug + NonNegativeValue,
{
    for (key, value) in map_entries(map) {
        if !value.is_non_negative() {
            return Err(format!(
                "map entry (key={key:?}, value={value:?}) has a negative value"
            ));
        }
    }
    Ok(())
}

/// Check that every value in a map falls inside `range`.
pub fn check_map_values_in_range<K, V>(
    map: &Map<K, V>,
    range: impl std::ops::RangeBounds<V>,
) -> Result<(), String>
where
    K: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val> + Clone + Debug + PartialOrd,
{
    check_map_values_match(map, |_, value| match range.start_bound() {
        Bound::Included(start) if value < start => false,
        Bound::Excluded(start) if value <= start => false,
        _ => match range.end_bound() {
            Bound::Included(end) => value <= end,
            Bound::Excluded(end) => value < end,
            Bound::Unbounded => true,
        },
    })
}

/// Check a map length against a bound.
pub fn check_map_len_within<K, V>(
    map: &Map<K, V>,
    bound: impl CollectionLenBound,
) -> Result<(), String>
where
    K: IntoVal<Env, Val> + TryFromVal<Env, Val>,
    V: IntoVal<Env, Val> + TryFromVal<Env, Val>,
{
    let len = map.len() as usize;
    if bound.contains_len(len) {
        Ok(())
    } else {
        Err(format!(
            "map length {len} is outside the allowed bound ({})",
            bound.describe()
        ))
    }
}

fn panic_on_error(result: Result<(), String>) {
    if let Err(message) = result {
        panic!("{message}");
    }
}

/// Assert that a `soroban_sdk::Vec` is sorted.
///
/// Forms:
///
/// ```ignore
/// assert_vec_sorted!(vec, ascending);
/// assert_vec_sorted!(vec, descending);
/// assert_vec_sorted!(vec, |a, b| a.cmp(b));
/// assert_vec_sorted!(vec, by = |a, b| a.cmp(b));
/// ```
#[macro_export]
macro_rules! assert_vec_sorted {
    ($vec:expr, ascending $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_vec_sorted(
            &$vec,
            $crate::collections::SortDirection::Ascending,
        ))
    }};
    ($vec:expr, descending $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_vec_sorted(
            &$vec,
            $crate::collections::SortDirection::Descending,
        ))
    }};
    ($vec:expr, by = |$a:ident, $b:ident| $compare:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_vec_sorted_by(
            &$vec,
            |$a, $b| $compare,
        ))
    }};
    ($vec:expr, |$a:ident, $b:ident| $compare:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_vec_sorted_by(
            &$vec,
            |$a, $b| $compare,
        ))
    }};
    ($vec:expr, $other:ident $(,)?) => {
        compile_error!(concat!(
            "assert_vec_sorted!: expected ascending, descending or a comparator closure, got `",
            stringify!($other),
            "`"
        ))
    };
}

#[doc(hidden)]
pub fn __assert_collection_ok(result: Result<(), String>) {
    panic_on_error(result)
}

/// Assert that a `soroban_sdk::Vec` contains no duplicate elements.
#[macro_export]
macro_rules! assert_vec_unique {
    ($vec:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_vec_unique(&$vec))
    }};
}

/// Assert that a `soroban_sdk::Vec` length satisfies a bound.
///
/// A plain integer is an inclusive maximum length; any standard range over
/// `usize` is accepted (`0..=10`, `2..`, `..=5`).
#[macro_export]
macro_rules! assert_vec_len_within {
    ($vec:expr, $bound:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_vec_len_within(
            &$vec, $bound,
        ))
    }};
}

/// Assert that every map key is in the allowed key set.
///
/// The allowed keys can be an array, a slice, a standard `Vec`, or a
/// `soroban_sdk::Vec`.
#[macro_export]
macro_rules! assert_map_keys_subset {
    ($map:expr, $allowed:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_map_keys_subset(
            &$map, $allowed,
        ))
    }};
}

/// Assert that every map value satisfies a predicate `|key, value| ...`.
#[macro_export]
macro_rules! assert_map_values {
    ($map:expr, $predicate:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_map_values_match(
            &$map, $predicate,
        ))
    }};
}

/// Assert that every map value is non-negative.
#[macro_export]
macro_rules! assert_map_values_non_negative {
    ($map:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok(
            $crate::collections::check_map_values_non_negative(&$map),
        )
    }};
}

/// Assert that every map value lies inside a range.
#[macro_export]
macro_rules! assert_map_values_in_range {
    ($map:expr, $range:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_map_values_in_range(
            &$map, $range,
        ))
    }};
}

/// Assert that a map length satisfies a bound.
#[macro_export]
macro_rules! assert_map_len_within {
    ($map:expr, $bound:expr $(,)?) => {{
        $crate::collections::__assert_collection_ok($crate::collections::check_map_len_within(
            &$map, $bound,
        ))
    }};
}

/// Assert several map invariants at once.
///
/// Supported keys: `keys_subset: [...]`, `values: |key, value| ...`,
/// `non_negative: true`, `values_in: a..=b`, `max_len: N`. Keys are checked in
/// the order written; the first failure pinpoints the offending key-value pair.
///
/// ```ignore
/// assert_map_invariants!(map, {
///     keys_subset: [1u32, 2u32],
///     non_negative: true,
///     max_len: 10,
/// });
/// ```
#[macro_export]
macro_rules! assert_map_invariants {
    ($map:expr, { $($key:ident : $value:expr),* $(,)? }) => {{
        let __map = &$map;
        $( $crate::__map_invariant_check!(__map, $key, $value); )*
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __map_invariant_check {
    ($map:expr, keys_subset, $value:expr) => {
        $crate::assert_map_keys_subset!($map, $value)
    };
    ($map:expr, values, $value:expr) => {
        $crate::assert_map_values!($map, $value)
    };
    ($map:expr, non_negative, $value:expr) => {{
        if $value {
            $crate::assert_map_values_non_negative!($map)
        }
    }};
    ($map:expr, values_in, $value:expr) => {
        $crate::assert_map_values_in_range!($map, $value)
    };
    ($map:expr, max_len, $value:expr) => {
        $crate::assert_map_len_within!($map, $value)
    };
    ($map:expr, $other:ident, $value:expr) => {
        compile_error!(concat!(
            "assert_map_invariants!: unknown key `",
            stringify!($other),
            "`; expected keys_subset, values, non_negative, values_in or max_len"
        ))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_vec(env: &Env, values: &[u32]) -> SdkVec<u32> {
        SdkVec::from_slice(env, values)
    }

    fn i128_map<const N: usize>(env: &Env, entries: [(u32, i128); N]) -> Map<u32, i128> {
        Map::from_array(env, entries)
    }

    fn failure(result: Result<(), String>) -> String {
        result.expect_err("the invariant should have failed")
    }

    #[test]
    fn empty_and_singleton_vecs_are_sorted_and_unique() {
        let env = Env::default();
        let empty = u32_vec(&env, &[]);
        let single = u32_vec(&env, &[7]);
        for vec in [&empty, &single] {
            assert!(check_vec_sorted(vec, SortDirection::Ascending).is_ok());
            assert!(check_vec_sorted(vec, SortDirection::Descending).is_ok());
            assert!(check_vec_unique(vec).is_ok());
            assert!(check_vec_len_within(vec, 1).is_ok());
        }
        assert!(check_vec_sorted_by(&single, |a, b| a.cmp(b)).is_ok());
    }

    #[test]
    fn sorted_vecs_pass_and_unsorted_vecs_pinpoint_the_pair() {
        let env = Env::default();
        let sorted = u32_vec(&env, &[1, 2, 2, 5]);
        assert!(check_vec_sorted(&sorted, SortDirection::Ascending).is_ok());
        assert!(check_vec_sorted(&sorted, SortDirection::Descending).is_err());

        let descending = u32_vec(&env, &[9, 7, 7, 1]);
        assert!(check_vec_sorted(&descending, SortDirection::Descending).is_ok());

        let unsorted = u32_vec(&env, &[1, 5, 3, 4]);
        let message = failure(check_vec_sorted(&unsorted, SortDirection::Ascending));
        assert!(
            message.contains("out-of-order adjacent pair (1, 5, 3)"),
            "{message}"
        );
    }

    #[test]
    fn custom_comparator_sorts_by_key() {
        let env = Env::default();
        let values = u32_vec(&env, &[10, 25, 20]);
        let message = failure(check_vec_sorted_by(&values, |a, b| (a % 10).cmp(&(b % 10))));
        assert!(message.contains("(1, 25, 20)"), "{message}");
        let ok = u32_vec(&env, &[10, 21, 32]);
        assert!(check_vec_sorted_by(&ok, |a, b| (a % 10).cmp(&(b % 10))).is_ok());
    }

    #[test]
    fn duplicates_are_pinpointed() {
        let env = Env::default();
        let unique = u32_vec(&env, &[1, 2, 3]);
        assert!(check_vec_unique(&unique).is_ok());
        let duplicate = u32_vec(&env, &[1, 2, 1]);
        let message = failure(check_vec_unique(&duplicate));
        assert!(
            message.contains("duplicate element 1 at index 2 (first seen at index 0)"),
            "{message}"
        );
    }

    #[test]
    fn length_bounds_accept_ints_and_ranges() {
        let env = Env::default();
        let vec = u32_vec(&env, &[1, 2, 3]);
        assert!(check_vec_len_within(&vec, 3).is_ok());
        assert!(check_vec_len_within(&vec, 2).is_err());
        assert!(check_vec_len_within(&vec, 0..=3).is_ok());
        assert!(check_vec_len_within(&vec, 3..).is_ok());
        assert!(check_vec_len_within(&vec, 0..3).is_err());
        let message = failure(check_vec_len_within(&vec, 0..=2));
        assert!(message.contains("length 3"), "{message}");
        assert!(message.contains("0..=2"), "{message}");
    }

    #[test]
    fn map_key_subset_checks_array_and_sdk_vec_sources() {
        let env = Env::default();
        let map = i128_map(&env, [(1, 10), (2, 20)]);
        assert!(check_map_keys_subset(&map, [1u32, 2, 3]).is_ok());
        let message = failure(check_map_keys_subset(&map, [1u32]));
        assert!(message.contains("key 2"), "{message}");
        assert!(message.contains("value 20"), "{message}");

        let allowed = u32_vec(&env, &[1, 2]);
        assert!(check_map_keys_subset(&map, &allowed).is_ok());
        assert!(check_map_keys_subset(&map, allowed).is_ok());
    }

    #[test]
    fn map_value_predicates_and_non_negative_invariants_pinpoint_entries() {
        let env = Env::default();
        let valid = i128_map(&env, [(1, 10), (2, 20)]);
        assert!(check_map_values_match(&valid, |_, value| *value >= 10).is_ok());
        assert!(check_map_values_non_negative(&valid).is_ok());
        assert!(check_map_values_in_range(&valid, 10..=20).is_ok());

        let invalid = i128_map(&env, [(1, 10), (2, -5)]);
        let message = failure(check_map_values_match(&invalid, |_, value| *value > 0));
        assert!(message.contains("key=2"), "{message}");
        assert!(message.contains("value=-5"), "{message}");
        let message = failure(check_map_values_non_negative(&invalid));
        assert!(message.contains("key=2"), "{message}");
        assert!(message.contains("negative"), "{message}");
        let message = failure(check_map_values_in_range(&invalid, 0..=15));
        assert!(message.contains("key=2"), "{message}");
    }

    #[test]
    fn map_length_bounds_work() {
        let env = Env::default();
        let map = i128_map(&env, [(1, 10), (2, 20)]);
        assert!(check_map_len_within(&map, 2).is_ok());
        assert!(check_map_len_within(&map, 0..=2).is_ok());
        let message = failure(check_map_len_within(&map, 1));
        assert!(message.contains("map length 2"), "{message}");
    }

    #[test]
    fn macros_pass_and_fail_with_exact_details() {
        let env = Env::default();
        let vec = u32_vec(&env, &[1, 2, 3]);
        assert_vec_sorted!(vec, ascending);
        assert_vec_sorted!(vec, by = |a, b| a.cmp(b));
        assert_vec_unique!(vec);
        assert_vec_len_within!(vec, 0..=3);

        let map = i128_map(&env, [(1, 10), (2, -3)]);
        assert_map_keys_subset!(map, [1u32, 2]);
        assert_map_values!(map, |_, value| *value != 0);
        assert_map_len_within!(map, 2);
        assert_map_invariants!(map, {
            keys_subset: [1u32, 2],
            values: |_, value| *value != 0,
            values_in: -10..=10,
            max_len: 2,
        });
    }

    #[test]
    #[should_panic(expected = "out-of-order adjacent pair (1, 3, 2)")]
    fn sorted_macro_reports_pair() {
        let env = Env::default();
        let vec = u32_vec(&env, &[1, 3, 2]);
        assert_vec_sorted!(vec, ascending);
    }

    #[test]
    #[should_panic(expected = "duplicate element 4 at index 1")]
    fn unique_macro_reports_duplicate() {
        let env = Env::default();
        let vec = u32_vec(&env, &[4, 4]);
        assert_vec_unique!(vec);
    }

    #[test]
    #[should_panic(expected = "key=2")]
    fn map_invariants_macro_reports_offending_entry() {
        let env = Env::default();
        let map = i128_map(&env, [(1, 10), (2, -5)]);
        assert_map_invariants!(map, {
            non_negative: true,
            max_len: 5,
        });
    }
}
