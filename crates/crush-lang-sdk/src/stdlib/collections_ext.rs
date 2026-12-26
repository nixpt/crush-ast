//! The map / record half of `collections.*`.
//!
//! Ported from exosphere `core/base/stdlib/src/collections.rs`: `keys`,
//! `values`, `entries`, `merge`, `pluck`, `sort_by`, `find`, `any`, `all`
//! (the array half — `len`, `reverse`, ... — was ported earlier and lives in
//! `stdlib.rs`).
//!
//! `keys` / `values` / `entries` follow the map's insertion order — the same
//! order as `for k in m`, printing, Python `dict.keys()` and JS
//! `Object.keys()` (owner decision 2026-10-15). They used to be sorted by
//! key, because nanovm's `HashMap` order was different on every run; maps
//! are insertion-ordered now (`crush_vm::vm::MapStore`).

use super::get_str;
use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};
use std::cmp::Ordering;

pub(super) fn register(caps: &mut HostCaps) {
    caps.register(Box::new(CollKeysCap));
    caps.register(Box::new(CollValuesCap));
    caps.register(Box::new(CollEntriesCap));
    caps.register(Box::new(CollMergeCap));
    caps.register(Box::new(CollPluckCap));
    caps.register(Box::new(CollSortByCap));
    caps.register(Box::new(CollFindCap));
    caps.register(Box::new(CollAnyCap));
    caps.register(Box::new(CollAllCap));
}

fn map_arg(cap: &str, v: &Value) -> Result<crush_vm::vm::MapStore, String> {
    match v {
        Value::Map(m) => Ok(m.borrow().clone()),
        other => Err(format!("{cap}: expected map, got {}", other.type_name())),
    }
}

fn array_arg(cap: &str, v: &Value) -> Result<Vec<Value>, String> {
    match v {
        Value::Array(a) => Ok(a.borrow().clone()),
        other => Err(format!("{cap}: expected array, got {}", other.type_name())),
    }
}

/// Entries in insertion order.
fn entries_in_order(m: crush_vm::vm::MapStore) -> Vec<(String, Value)> {
    m.into_iter().collect()
}

/// `item[field]` if `item` is a map that has it.
fn field(item: &Value, name: &str) -> Option<Value> {
    match item {
        Value::Map(m) => m.borrow().get(name).cloned(),
        _ => None,
    }
}

std_cap!(
    CollKeysCap,
    "collections.keys",
    Some(1),
    |args: &[Value]| {
        let m = map_arg("collections.keys", &args[0])?;
        let keys = entries_in_order(m)
            .into_iter()
            .map(|(k, _)| Value::Str(k))
            .collect();
        Ok(Some(Value::new_array(keys)))
    }
);

std_cap!(
    CollValuesCap,
    "collections.values",
    Some(1),
    |args: &[Value]| {
        let m = map_arg("collections.values", &args[0])?;
        let values = entries_in_order(m).into_iter().map(|(_, v)| v).collect();
        Ok(Some(Value::new_array(values)))
    }
);

std_cap!(
    CollEntriesCap,
    "collections.entries",
    Some(1),
    |args: &[Value]| {
        let m = map_arg("collections.entries", &args[0])?;
        let entries = entries_in_order(m)
            .into_iter()
            .map(|(k, v)| Value::new_array(vec![Value::Str(k), v]))
            .collect();
        Ok(Some(Value::new_array(entries)))
    }
);

// A new map; on a shared key the second map wins. Neither input is modified.
std_cap!(
    CollMergeCap,
    "collections.merge",
    Some(2),
    |args: &[Value]| {
        let mut merged = map_arg("collections.merge", &args[0])?;
        merged.extend(map_arg("collections.merge", &args[1])?);
        Ok(Some(Value::new_map(merged)))
    }
);

// `[item[field] for item in array]`, null where an item lacks the field.
std_cap!(
    CollPluckCap,
    "collections.pluck",
    Some(2),
    |args: &[Value]| {
        let items = array_arg("collections.pluck", &args[0])?;
        let name = get_str(args, 1)?;
        let plucked = items
            .iter()
            .map(|item| field(item, &name).unwrap_or(Value::Null))
            .collect();
        Ok(Some(Value::new_array(plucked)))
    }
);

/// A total order over sort keys: numbers by value, then strings, then keys
/// that are missing or not comparable (all equal, so the stable sort keeps
/// them in input order). It has to be total: `slice::sort_by` may panic on an
/// inconsistent comparison, and "incomparable means equal" is one (`2 = "a"`
/// and `"a" = 1`, yet `2 > 1`).
fn compare(a: &Option<Value>, b: &Option<Value>) -> Ordering {
    match (a, b) {
        (Some(Value::Str(x)), Some(Value::Str(y))) => x.cmp(y),
        (Some(Value::Int(x)), Some(Value::Int(y))) => x.cmp(y),
        (Some(Value::Float(x)), Some(Value::Float(y))) => compare_floats(*x, *y),
        (Some(Value::Int(x)), Some(Value::Float(y))) => compare_int_float(*x, *y),
        (Some(Value::Float(x)), Some(Value::Int(y))) => compare_int_float(*y, *x).reverse(),
        _ => rank(a).cmp(&rank(b)),
    }
}

fn rank(key: &Option<Value>) -> u8 {
    match key {
        Some(Value::Int(_) | Value::Float(_)) => 0,
        Some(Value::Str(_)) => 1,
        _ => 2,
    }
}

/// By value (`-0.0` equals `0.0`), with NaN after every other number.
fn compare_floats(x: f64, y: f64) -> Ordering {
    x.partial_cmp(&y)
        .unwrap_or_else(|| x.is_nan().cmp(&y.is_nan()))
}

/// Exact: converting the int to `f64` would round it above 2^53, and two
/// different ints could then both equal the same float.
fn compare_int_float(i: i64, f: f64) -> Ordering {
    const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
    if f.is_nan() || f >= TWO_POW_63 {
        Ordering::Less
    } else if f < -TWO_POW_63 {
        Ordering::Greater
    } else {
        i.cmp(&(f.trunc() as i64))
            .then_with(|| compare_floats(0.0, f.fract()))
    }
}

// Stable sort of records by one field: numbers, then strings, then the items
// whose field is missing or not comparable, in input order.
std_cap!(
    CollSortByCap,
    "collections.sort_by",
    Some(2),
    |args: &[Value]| {
        let items = array_arg("collections.sort_by", &args[0])?;
        let name = get_str(args, 1)?;
        let mut keyed: Vec<(Option<Value>, Value)> = items
            .into_iter()
            .map(|item| (field(&item, &name), item))
            .collect();
        keyed.sort_by(|a, b| compare(&a.0, &b.0));
        Ok(Some(Value::new_array(
            keyed.into_iter().map(|(_, item)| item).collect(),
        )))
    }
);

/// Shared argument handling for `find` / `any` / `all`: (records, key, value).
fn record_query(cap: &str, args: &[Value]) -> Result<(Vec<Value>, String, Value), String> {
    Ok((
        array_arg(cap, &args[0])?,
        get_str(args, 1)?,
        args[2].clone(),
    ))
}

// First record whose `key` equals `value`, else null.
std_cap!(
    CollFindCap,
    "collections.find",
    Some(3),
    |args: &[Value]| {
        let (items, key, value) = record_query("collections.find", args)?;
        let found = items
            .into_iter()
            .find(|item| field(item, &key).as_ref() == Some(&value));
        Ok(Some(found.unwrap_or(Value::Null)))
    }
);

std_cap!(
    CollAnyCap,
    "collections.any",
    Some(3),
    |args: &[Value]| {
        let (items, key, value) = record_query("collections.any", args)?;
        let any = items
            .iter()
            .any(|item| field(item, &key).as_ref() == Some(&value));
        Ok(Some(Value::Bool(any)))
    }
);

// True for an empty array (vacuous truth), as in nanovm.
std_cap!(
    CollAllCap,
    "collections.all",
    Some(3),
    |args: &[Value]| {
        let (items, key, value) = record_query("collections.all", args)?;
        let all = items
            .iter()
            .all(|item| field(item, &key).as_ref() == Some(&value));
        Ok(Some(Value::Bool(all)))
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Vec<Value>) -> Result<Option<Value>, String> {
        let mut caps = HostCaps::new();
        register(&mut caps);
        caps.get(name).expect(name).call(args)
    }

    fn map(pairs: &[(&str, Value)]) -> Value {
        Value::new_map(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect::<Vec<_>>(),
        )
    }

    fn s(v: &str) -> Value {
        Value::Str(v.to_string())
    }

    fn people() -> Value {
        Value::new_array(vec![
            map(&[("name", s("cy")), ("age", Value::Int(40))]),
            map(&[("name", s("al")), ("age", Value::Int(30))]),
            map(&[("name", s("bo")), ("age", Value::Int(30))]),
        ])
    }

    #[test]
    fn keys_values_entries_follow_insertion_order() {
        let m = map(&[("b", Value::Int(2)), ("a", Value::Int(1))]);
        assert_eq!(
            call("collections.keys", vec![m.clone()]),
            Ok(Some(Value::new_array(vec![s("b"), s("a")])))
        );
        assert_eq!(
            call("collections.values", vec![m.clone()]),
            Ok(Some(Value::new_array(vec![Value::Int(2), Value::Int(1)])))
        );
        assert_eq!(
            call("collections.entries", vec![m]),
            Ok(Some(Value::new_array(vec![
                Value::new_array(vec![s("b"), Value::Int(2)]),
                Value::new_array(vec![s("a"), Value::Int(1)]),
            ])))
        );
    }

    fn sort_by_k(keys: Vec<Option<Value>>) -> Vec<Value> {
        let records = keys
            .into_iter()
            .enumerate()
            .map(|(i, k)| {
                let mut pairs = vec![("i", Value::Int(i as i64))];
                pairs.extend(k.map(|k| ("k", k)));
                map(&pairs)
            })
            .collect();
        let sorted = call("collections.sort_by", vec![Value::new_array(records), s("k")])
            .unwrap()
            .unwrap();
        array_arg("test", &sorted).unwrap()
    }

    /// "Not comparable means equal" is not a total order: `slice::sort_by`
    /// panicked on it, taking the whole process down.
    #[test]
    fn sort_by_mixed_keys_does_not_panic() {
        let keys = (0..60i64)
            .map(|i| match i {
                _ if i % 7 == 0 => None,
                _ if i % 3 == 0 => Some(s(&format!("s{}", i * 7 % 11))),
                _ => Some(Value::Int(i * 37 % 50)),
            })
            .collect();
        let sorted = sort_by_k(keys);
        assert_eq!(sorted.len(), 60);
        let ranks: Vec<u8> = sorted.iter().map(|r| rank(&field(r, "k"))).collect();
        assert!(ranks.is_sorted(), "{ranks:?}");
    }

    #[test]
    fn sort_by_puts_missing_keys_last_in_input_order() {
        let sorted = sort_by_k(vec![
            None,
            Some(Value::Int(3)),
            Some(Value::Null),
            Some(s("a")),
            Some(Value::Float(1.5)),
        ]);
        let order: Vec<Value> = sorted.iter().map(|r| field(r, "i").unwrap()).collect();
        assert_eq!(order, [4, 1, 3, 0, 2].map(Value::Int));
    }

    #[test]
    fn sort_key_order_is_total() {
        let big = 1i64 << 53;
        let keys: Vec<Option<Value>> = vec![
            Some(Value::Int(i64::MIN)),
            Some(Value::Int(i64::MAX)),
            Some(Value::Int(big)),
            Some(Value::Int(big + 1)),
            Some(Value::Int(-1)),
            Some(Value::Int(0)),
            Some(Value::Float(big as f64)),
            Some(Value::Float(-0.5)),
            Some(Value::Float(-0.0)),
            Some(Value::Float(0.5)),
            Some(Value::Float(i64::MAX as f64)),
            Some(Value::Float(i64::MIN as f64)),
            Some(Value::Float(f64::INFINITY)),
            Some(Value::Float(f64::NEG_INFINITY)),
            Some(Value::Float(f64::NAN)),
            Some(s("a")),
            Some(s("b")),
            Some(Value::Null),
            None,
        ];
        for a in &keys {
            for b in &keys {
                assert_eq!(compare(a, b), compare(b, a).reverse(), "{a:?} {b:?}");
                for c in &keys {
                    if compare(a, b).is_le() && compare(b, c).is_le() {
                        assert!(compare(a, c).is_le(), "{a:?} {b:?} {c:?}");
                    }
                }
            }
        }
        let int_float = |i, f| compare(&Some(Value::Int(i)), &Some(Value::Float(f)));
        assert_eq!(int_float(big + 1, big as f64), Ordering::Greater);
        assert_eq!(int_float(0, -0.5), Ordering::Greater);
        assert_eq!(int_float(0, 0.5), Ordering::Less);
        assert_eq!(int_float(2, 2.0), Ordering::Equal);
    }

    #[test]
    fn merge_prefers_the_second_map_and_copies() {
        let a = map(&[("x", Value::Int(1)), ("y", Value::Int(1))]);
        let b = map(&[("y", Value::Int(2))]);
        let merged = call("collections.merge", vec![a.clone(), b])
            .unwrap()
            .unwrap();
        assert_eq!(merged, map(&[("x", Value::Int(1)), ("y", Value::Int(2))]));
        assert_eq!(a, map(&[("x", Value::Int(1)), ("y", Value::Int(1))]));
    }

    #[test]
    fn pluck_and_stable_sort_by() {
        assert_eq!(
            call("collections.pluck", vec![people(), s("name")]),
            Ok(Some(Value::new_array(vec![s("cy"), s("al"), s("bo")])))
        );
        let sorted = call("collections.sort_by", vec![people(), s("age")])
            .unwrap()
            .unwrap();
        assert_eq!(
            call("collections.pluck", vec![sorted, s("name")]),
            Ok(Some(Value::new_array(vec![s("al"), s("bo"), s("cy")])))
        );
    }

    #[test]
    fn find_any_all() {
        assert_eq!(
            call("collections.find", vec![people(), s("age"), Value::Int(30)]),
            Ok(Some(map(&[("name", s("al")), ("age", Value::Int(30))])))
        );
        assert_eq!(
            call("collections.find", vec![people(), s("age"), Value::Int(99)]),
            Ok(Some(Value::Null))
        );
        assert_eq!(
            call("collections.any", vec![people(), s("name"), s("bo")]),
            Ok(Some(Value::Bool(true)))
        );
        assert_eq!(
            call("collections.all", vec![people(), s("age"), Value::Int(30)]),
            Ok(Some(Value::Bool(false)))
        );
        assert_eq!(
            call(
                "collections.all",
                vec![Value::new_array(vec![]), s("age"), Value::Int(30)]
            ),
            Ok(Some(Value::Bool(true)))
        );
    }
}
