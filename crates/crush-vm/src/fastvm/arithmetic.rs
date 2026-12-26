//! Canonical arithmetic for the FastVM `RuntimeValue` type.
//!
//! This mirrors `crate::arithmetic` but operates on `RuntimeValue` and
//! returns `FastError` so the fast path does not need to convert back and
//! forth to `Value`.

use super::types::FastError;
use crate::memory::{Arena, Object};
use crate::value::RuntimeValue;
use crate::value::int_cmp_float;

#[inline]
fn is_float(v: &RuntimeValue) -> bool {
    matches!(v, RuntimeValue::Float(_))
}

fn is_string(v: &RuntimeValue, arena: &Arena) -> bool {
    matches!(v, RuntimeValue::String(_))
        || matches!(v, RuntimeValue::Ref(ptr) if matches!(arena.get(*ptr), Some(Object::Str(_))))
}

#[inline]
fn to_f64(v: &RuntimeValue) -> f64 {
    match v {
        RuntimeValue::Int(i) => *i as f64,
        RuntimeValue::Float(f) => *f,
        _ => 0.0,
    }
}

#[inline]
fn to_i64(v: &RuntimeValue) -> i64 {
    match v {
        RuntimeValue::Int(i) => *i,
        RuntimeValue::Float(f) => *f as i64,
        _ => 0,
    }
}

fn require_numeric(a: &RuntimeValue, b: &RuntimeValue) -> Result<(), FastError> {
    if !matches!(a, RuntimeValue::Int(_) | RuntimeValue::Float(_)) {
        return Err(FastError::TypeMismatch);
    }
    if !matches!(b, RuntimeValue::Int(_) | RuntimeValue::Float(_)) {
        return Err(FastError::TypeMismatch);
    }
    Ok(())
}

/// ADD with string concatenation when either side is a string.
/// `a + b` on two arrays: a new array, a's elements then b's; neither operand
/// changes (#75, CRUSH-135). `None` when either side isn't an array.
pub fn concat_arrays(
    a: &RuntimeValue,
    b: &RuntimeValue,
    arena: &mut Arena,
) -> Option<RuntimeValue> {
    let (RuntimeValue::Ref(pa), RuntimeValue::Ref(pb)) = (a, b) else {
        return None;
    };
    let joined = match (arena.get(*pa), arena.get(*pb)) {
        (Some(Object::Array(x)), Some(Object::Array(y))) => {
            let mut out = x.clone();
            out.extend(y.iter().cloned());
            out
        }
        _ => return None,
    };
    Some(RuntimeValue::Ref(arena.alloc(Object::Array(joined))))
}

pub fn add_rtv(
    a: &RuntimeValue,
    b: &RuntimeValue,
    arena: &Arena,
) -> Result<RuntimeValue, FastError> {
    if is_string(a, arena) || is_string(b, arena) {
        let s = format!("{}{}", rtv_as_text(a, arena), rtv_as_text(b, arena));
        return Ok(RuntimeValue::String(s));
    }
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        Ok(RuntimeValue::Float(to_f64(a) + to_f64(b)))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        let res = ai.checked_add(bi).ok_or(FastError::ArithmeticOverflow)?;
        Ok(RuntimeValue::Int(res))
    }
}

pub fn sub_rtv(a: &RuntimeValue, b: &RuntimeValue) -> Result<RuntimeValue, FastError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        Ok(RuntimeValue::Float(to_f64(a) - to_f64(b)))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        let res = ai.checked_sub(bi).ok_or(FastError::ArithmeticOverflow)?;
        Ok(RuntimeValue::Int(res))
    }
}

pub fn mul_rtv(a: &RuntimeValue, b: &RuntimeValue) -> Result<RuntimeValue, FastError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        Ok(RuntimeValue::Float(to_f64(a) * to_f64(b)))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        let res = ai.checked_mul(bi).ok_or(FastError::ArithmeticOverflow)?;
        Ok(RuntimeValue::Int(res))
    }
}

pub fn div_rtv(a: &RuntimeValue, b: &RuntimeValue) -> Result<RuntimeValue, FastError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        let bf = to_f64(b);
        if bf == 0.0 {
            return Err(FastError::DivisionByZero);
        }
        Ok(RuntimeValue::Float(to_f64(a) / bf))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        if bi == 0 {
            return Err(FastError::DivisionByZero);
        }
        // `i64::MIN / -1` overflows; report it like the interpreter (CRUSH-213).
        ai.checked_div(bi)
            .map(RuntimeValue::Int)
            .ok_or(FastError::ArithmeticOverflow)
    }
}

pub fn mod_rtv(a: &RuntimeValue, b: &RuntimeValue) -> Result<RuntimeValue, FastError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        let bf = to_f64(b);
        if bf == 0.0 {
            return Err(FastError::DivisionByZero);
        }
        Ok(RuntimeValue::Float(to_f64(a) % bf))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        if bi == 0 {
            return Err(FastError::DivisionByZero);
        }
        // `i64::MIN % -1` overflows, as on the AOT backends (CRUSH-213).
        ai.checked_rem(bi)
            .map(RuntimeValue::Int)
            .ok_or(FastError::ArithmeticOverflow)
    }
}

pub fn neg_rtv(v: &RuntimeValue) -> Result<RuntimeValue, FastError> {
    match v {
        RuntimeValue::Int(i) => {
            let res = i.checked_neg().ok_or(FastError::ArithmeticOverflow)?;
            Ok(RuntimeValue::Int(res))
        }
        RuntimeValue::Float(f) => Ok(RuntimeValue::Float(-*f)),
        _ => Err(FastError::TypeMismatch),
    }
}

pub fn compare_rtv<F>(a: &RuntimeValue, b: &RuntimeValue, cmp: F) -> Result<RuntimeValue, FastError>
where
    F: FnOnce(f64, f64) -> bool,
{
    // Issue #620: compare two Ints in exact i64, never through lossy f64.
    if let (RuntimeValue::Int(x), RuntimeValue::Int(y)) = (a, b) {
        return Ok(RuntimeValue::Bool(cmp(x.cmp(y) as i8 as f64, 0.0)));
    }
    // An int against a float is exact too: the ordering goes to the predicate
    // as above, and NaN (unordered) as a NaN, which makes all four false.
    let mixed = match (a, b) {
        (RuntimeValue::Int(x), RuntimeValue::Float(y)) => Some(int_cmp_float(*x, *y)),
        (RuntimeValue::Float(x), RuntimeValue::Int(y)) => {
            Some(int_cmp_float(*y, *x).map(std::cmp::Ordering::reverse))
        }
        _ => None,
    };
    if let Some(ordering) = mixed {
        let key = ordering.map_or(f64::NAN, |o| o as i8 as f64);
        return Ok(RuntimeValue::Bool(cmp(key, 0.0)));
    }
    require_numeric(a, b)?;
    Ok(RuntimeValue::Bool(cmp(to_f64(a), to_f64(b))))
}

/// The string a value holds, inline or in the arena.
fn rtv_str<'a>(v: &'a RuntimeValue, arena: &'a Arena) -> Option<&'a str> {
    match v {
        RuntimeValue::String(s) => Some(s),
        RuntimeValue::Ref(idx) => match arena.get(*idx) {
            Some(Object::Str(s)) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// `<` / `<=` / `>` / `>=`: numbers numerically, two strings
/// lexicographically by code point, anything else a type error — the same
/// rule as `crate::arithmetic::compare_values` (CRUSH-136).
pub fn compare_ordered<F>(
    arena: &Arena,
    a: &RuntimeValue,
    b: &RuntimeValue,
    cmp: F,
) -> Result<RuntimeValue, FastError>
where
    F: FnOnce(f64, f64) -> bool,
{
    if let (Some(x), Some(y)) = (rtv_str(a, arena), rtv_str(b, arena)) {
        return Ok(RuntimeValue::Bool(cmp(x.cmp(y) as i8 as f64, 0.0)));
    }
    compare_rtv(a, b, cmp)
}

fn rtv_as_text(v: &RuntimeValue, arena: &Arena) -> String {
    match v {
        RuntimeValue::String(s) => s.clone(),
        RuntimeValue::Int(i) => i.to_string(),
        RuntimeValue::Float(f) => f.to_string(),
        RuntimeValue::Bool(b) => b.to_string(),
        RuntimeValue::Null => "null".to_string(),
        RuntimeValue::Ref(idx) => match arena.get(*idx) {
            Some(Object::Str(s)) => s.clone(),
            _ => format!("@{idx}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fastvm_int_ordering_is_exact_near_i64_extremes() {
        let cases = [
            (i64::MIN, i64::MIN + 1),
            (i64::MAX - 1, i64::MAX),
            ((1i64 << 53), (1i64 << 53) + 1),
        ];
        for (lo, hi) in cases {
            let vlo = RuntimeValue::Int(lo);
            let vhi = RuntimeValue::Int(hi);
            assert_eq!(compare_rtv(&vlo, &vhi, |a, b| a < b).unwrap(), RuntimeValue::Bool(true));
            assert_eq!(compare_rtv(&vlo, &vhi, |a, b| a <= b).unwrap(), RuntimeValue::Bool(true));
            assert_eq!(compare_rtv(&vlo, &vhi, |a, b| a > b).unwrap(), RuntimeValue::Bool(false));
            assert_eq!(compare_rtv(&vlo, &vhi, |a, b| a >= b).unwrap(), RuntimeValue::Bool(false));
            assert_eq!(compare_rtv(&vhi, &vlo, |a, b| a > b).unwrap(), RuntimeValue::Bool(true));
            assert_eq!(compare_rtv(&vhi, &vlo, |a, b| a >= b).unwrap(), RuntimeValue::Bool(true));
            assert_eq!(compare_rtv(&vhi, &vlo, |a, b| a < b).unwrap(), RuntimeValue::Bool(false));
            assert_eq!(compare_rtv(&vhi, &vlo, |a, b| a <= b).unwrap(), RuntimeValue::Bool(false));
        }
    }
}
