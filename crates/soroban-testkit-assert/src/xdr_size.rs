//! XDR byte-size bounds for contract values and stored storage entries.
//!
//! Soroban limits ledger entries and transaction payloads to tight byte caps,
//! so storing an ever-growing `Vec` or `Map` can silently push a contract over
//! the limit. [`check_xdr_size`] and [`assert_xdr_size_under!`] measure the
//! exact XDR byte length of any value convertible to a ledger value, warn when
//! it crosses a percentage headroom threshold, and panic with the observed
//! size, limit, excess bytes and percentage over cap when a limit is breached.
//!
//! [`assert_entry_size_under!`] applies the same bound to a live storage entry
//! of a contract.

use std::fmt;

use soroban_sdk::xdr::{LedgerEntryData, LedgerKey, ScAddress, ScVal, WriteXdr};
use soroban_sdk::{Address, Env, IntoVal, TryFromVal, Val};

/// Percentage of the cap above which a non-failing size check warns.
pub const HEADROOM_WARNING_PERCENT: usize = 80;

/// Result of one XDR size measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdrSizeReport {
    /// Exact serialized XDR length of the value or entry.
    pub bytes: usize,
    /// Maximum allowed bytes.
    pub limit: usize,
    /// Bytes over the limit (`0` when within the limit).
    pub excess: usize,
    /// Whole-percent utilization of the limit (`bytes * 100 / limit`).
    pub percent_used: usize,
    /// Whole-percent amount over the limit, rounded up (`0` when within).
    pub percent_over: usize,
    /// Headroom warning when utilization is above [`HEADROOM_WARNING_PERCENT`].
    pub warning: Option<String>,
}

impl XdrSizeReport {
    /// Whether the measured size is within the limit.
    pub fn is_within_limit(&self) -> bool {
        self.excess == 0
    }
}

impl fmt::Display for XdrSizeReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_within_limit() {
            write!(
                f,
                "{} bytes / {} bytes ({}% of cap)",
                self.bytes, self.limit, self.percent_used
            )
        } else {
            write!(
                f,
                "observed {} bytes, limit {} bytes, excess {} bytes ({}% over cap; {}% of limit used)",
                self.bytes, self.limit, self.excess, self.percent_over, self.percent_used
            )
        }
    }
}

fn measure(bytes: usize, limit: usize, label: &str) -> XdrSizeReport {
    let excess = bytes.saturating_sub(limit);
    let (percent_used, percent_over) =
        if let Some(used) = bytes.saturating_mul(100).checked_div(limit) {
            let over = if excess == 0 {
                0
            } else {
                excess.saturating_mul(100).div_ceil(limit)
            };
            (used, over)
        } else if bytes == 0 {
            (0, 0)
        } else {
            (100, 100)
        };

    let warning = if excess == 0 && percent_used > HEADROOM_WARNING_PERCENT {
        let message = format!(
            "XDR size warning: {label} uses {bytes} bytes, {percent_used}% of the {limit}-byte cap (above {HEADROOM_WARNING_PERCENT}%)"
        );
        eprintln!("{message}");
        Some(message)
    } else {
        None
    };

    let report = XdrSizeReport {
        bytes,
        limit,
        excess,
        percent_used,
        percent_over,
        warning,
    };

    if !report.is_within_limit() {
        panic!(
            "XDR size limit exceeded for {label}: {report}\n{}",
            render_headroom(&report)
        );
    }

    report
}

fn render_headroom(report: &XdrSizeReport) -> String {
    let bar_width = 32usize;
    let used_cells = report
        .bytes
        .min(report.limit)
        .saturating_mul(bar_width)
        .checked_div(report.limit)
        .map_or(bar_width, |cells| cells.min(bar_width));
    let warn_cells = (bar_width * HEADROOM_WARNING_PERCENT) / 100;
    let mut bar = String::with_capacity(bar_width);
    for cell in 0..bar_width {
        if cell < used_cells {
            bar.push('#');
        } else if cell == warn_cells {
            bar.push('|');
        } else {
            bar.push('.');
        }
    }
    format!(
        "[{bar}] {} / {} bytes\nObserved: {} bytes | Limit: {} bytes | Excess: {} bytes | Over cap: {}%",
        report.bytes, report.limit, report.bytes, report.limit, report.excess, report.percent_over
    )
}

/// Serialize `value` to its exact ScVal XDR byte length.
pub fn xdr_len<T: IntoVal<Env, Val>>(env: &Env, value: T) -> usize {
    use soroban_sdk::xdr::ToXdr;
    value.to_xdr(env).len() as usize
}

/// Check that `value` serializes to at most `max_bytes` XDR bytes.
///
/// Warns when the size is above [`HEADROOM_WARNING_PERCENT`] of the cap and
/// panics with observed bytes, limit, excess bytes and percentage over cap on a
/// breach. Equality (`bytes == max_bytes`) passes.
pub fn check_xdr_size<T: IntoVal<Env, Val>>(
    env: &Env,
    value: T,
    max_bytes: usize,
) -> XdrSizeReport {
    let bytes = xdr_len(env, value);
    measure(bytes, max_bytes, "value")
}

/// Check that a live storage entry of `contract` serializes to at most
/// `max_bytes` XDR bytes.
///
/// `key` is converted to its ledger key form, looking in instance, persistent
/// and temporary storage. Panics if the key is absent from storage.
pub fn check_entry_size_under<K: IntoVal<Env, Val>>(
    env: &Env,
    contract: &Address,
    key: K,
    max_bytes: usize,
) -> XdrSizeReport {
    let key_val = key.into_val(env);
    let key_scval = ScVal::try_from_val(env, &key_val)
        .unwrap_or_else(|error| panic!("cannot convert storage key to ScVal: {error:?}"));
    let label = format!(
        "storage entry {}",
        crate::events::data_label(env, &key_scval)
    );
    let bytes = entry_xdr_size(env, contract, &key_scval).unwrap_or_else(|| {
        panic!(
            "storage entry {} was not found for contract {contract:?}",
            crate::events::data_label(env, &key_scval)
        )
    });
    measure(bytes, max_bytes, &label)
}

/// Exact XDR byte length of the value stored at `key` in `contract`'s live
/// storage, or `None` when the key is absent.
pub fn entry_xdr_size(env: &Env, contract: &Address, key: &ScVal) -> Option<usize> {
    let sc_address = ScAddress::from(contract);
    for (ledger_key, (entry, _live_until)) in env.to_ledger_snapshot().ledger_entries.iter() {
        let LedgerKey::ContractData(lookup) = &**ledger_key else {
            continue;
        };
        if lookup.contract != sc_address {
            continue;
        }
        let LedgerEntryData::ContractData(stored) = &entry.data else {
            continue;
        };
        if stored.key == ScVal::LedgerKeyContractInstance {
            if let ScVal::ContractInstance(instance) = &stored.val {
                if let Some(storage) = &instance.storage {
                    for item in storage.0.iter() {
                        if &item.key == key {
                            return Some(xdr_scval_len(&item.val));
                        }
                    }
                }
            }
        } else if &stored.key == key {
            return Some(xdr_scval_len(&stored.val));
        }
    }
    None
}

fn xdr_scval_len(value: &ScVal) -> usize {
    value
        .to_xdr(soroban_sdk::xdr::Limits::none())
        .map_or(0, |bytes| bytes.len())
}

/// Assert that a value's serialized XDR size is at most `max_bytes`.
///
/// ```
/// use soroban_sdk::Env;
/// use soroban_testkit_assert::assert_xdr_size_under;
///
/// let env = Env::default();
/// assert_xdr_size_under!(&env, 42u32, 64);
/// ```
#[macro_export]
macro_rules! assert_xdr_size_under {
    ($env:expr, $value:expr, $max_bytes:expr $(,)?) => {
        $crate::xdr_size::check_xdr_size($env, $value, $max_bytes)
    };
}

/// Assert that a live contract storage entry is at most `max_bytes` of XDR.
///
/// ```
/// # use soroban_sdk::{contract, contractimpl, Address, Env, Symbol};
/// # use soroban_testkit_assert::assert_entry_size_under;
/// # #[contract]
/// # pub struct Store;
/// # #[contractimpl]
/// # impl Store {
/// #     pub fn seed(env: Env) {
/// #         env.storage().instance().set(&Symbol::new(&env, "cfg"), &42u32);
/// #     }
/// # }
/// # fn main() {
/// # let env = Env::default();
/// # let contract = env.register(Store, ());
/// # StoreClient::new(&env, &contract).seed();
/// # let key = Symbol::new(&env, "cfg");
/// assert_entry_size_under!(&env, &contract, &key, 64);
/// # }
/// ```
#[macro_export]
macro_rules! assert_entry_size_under {
    ($env:expr, $contract:expr, $key:expr, $max_bytes:expr $(,)?) => {
        $crate::xdr_size::check_entry_size_under($env, $contract, $key, $max_bytes)
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, contracttype, symbol_short, Env, Map, Symbol, Vec};

    #[contracttype]
    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct Receipt {
        pub id: u64,
        pub note: Symbol,
        pub amount: i128,
    }

    #[contract]
    pub struct Holder;

    #[contractimpl]
    impl Holder {
        pub fn seed(env: Env) {
            env.storage().instance().set(&symbol_short!("cfg"), &42u32);
            env.storage().persistent().set(
                &symbol_short!("blob"),
                &Receipt {
                    id: 7,
                    note: symbol_short!("ok"),
                    amount: 1_000,
                },
            );
        }
    }

    #[test]
    fn measures_primitives_structs_vectors_and_maps() {
        let env = Env::default();
        let primitive = check_xdr_size(&env, 42u32, 64);
        assert!(primitive.bytes > 0);
        assert!(primitive.is_within_limit());

        let receipt = Receipt {
            id: 7,
            note: symbol_short!("ok"),
            amount: 1_000,
        };
        let struct_report = check_xdr_size(&env, receipt, 512);
        assert!(struct_report.bytes > primitive.bytes);

        let items: Vec<u32> = Vec::from_array(&env, [1, 2, 3, 4]);
        let vec_report = check_xdr_size(&env, &items, 512);
        assert!(vec_report.bytes > 0);

        let mut map: Map<Symbol, u32> = Map::new(&env);
        map.set(Symbol::new(&env, "a"), 1);
        map.set(Symbol::new(&env, "b"), 2);
        let map_report = check_xdr_size(&env, &map, 512);
        assert!(map_report.bytes > 0);

        let longer: Vec<u32> = Vec::from_array(&env, [1, 2, 3, 4, 5, 6, 7, 8]);
        let longer_report = check_xdr_size(&env, &longer, 512);
        assert!(longer_report.bytes > vec_report.bytes);

        let mut bigger_map = map.clone();
        bigger_map.set(Symbol::new(&env, "c"), 3);
        let bigger_map_report = check_xdr_size(&env, &bigger_map, 512);
        assert!(bigger_map_report.bytes > map_report.bytes);
    }

    #[test]
    fn boundary_equality_passes() {
        let env = Env::default();
        let exact = xdr_len(&env, 42u32);
        let report = assert_xdr_size_under!(&env, 42u32, exact);
        assert_eq!(report.bytes, exact);
        assert_eq!(report.excess, 0);
        assert!(report.is_within_limit());
    }

    #[test]
    #[should_panic(expected = "XDR size limit exceeded")]
    fn breach_panics_with_observed_limit_excess_and_percent() {
        let env = Env::default();
        let exact = xdr_len(&env, 42u32);
        let _ = assert_xdr_size_under!(&env, 42u32, exact - 1);
    }

    #[test]
    fn breach_message_contains_all_required_fields() {
        let env = Env::default();
        let exact = xdr_len(&env, 42u32);
        let message = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check_xdr_size(&env, 42u32, exact - 1);
        }))
        .expect_err("expected panic");
        let text = message
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_else(|| format!("{message:?}"));
        assert!(text.contains(&format!("observed {exact} bytes")));
        assert!(text.contains(&format!("limit {} bytes", exact - 1)));
        assert!(text.contains("excess 1 bytes"));
        assert!(text.contains("% over cap"));
    }

    #[test]
    fn warns_above_eighty_percent_of_cap() {
        let env = Env::default();
        let exact = xdr_len(&env, 42u32);
        let limit = (exact * 100 / 85).max(exact + 1);
        let report = check_xdr_size(&env, 42u32, limit);
        assert!(report.warning.is_some());
        assert!(report.is_within_limit());
    }

    #[test]
    fn does_not_warn_when_well_under_cap() {
        let env = Env::default();
        let exact = xdr_len(&env, 42u32);
        let report = check_xdr_size(&env, 42u32, exact * 10);
        assert!(report.warning.is_none());
    }

    #[test]
    fn entry_size_reads_instance_and_persistent_storage() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        HolderClient::new(&env, &contract).seed();

        let key = symbol_short!("cfg");
        let report = assert_entry_size_under!(&env, &contract, &key, 64);
        assert!(report.bytes > 0);

        let blob = symbol_short!("blob");
        let receipt_report = assert_entry_size_under!(&env, &contract, &blob, 512);
        assert!(receipt_report.bytes > report.bytes);
    }

    #[test]
    #[should_panic(expected = "was not found")]
    fn missing_entry_panics() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        assert_entry_size_under!(&env, &contract, &symbol_short!("nope"), 64);
    }

    #[test]
    #[should_panic(expected = "was not found")]
    fn missing_instance_entry_panics_before_seed() {
        let env = Env::default();
        let contract = env.register(Holder, ());
        assert_entry_size_under!(&env, &contract, &symbol_short!("cfg"), 64);
    }
}
