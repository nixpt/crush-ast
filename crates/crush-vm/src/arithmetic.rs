//! Canonical arithmetic semantics shared by the Crush VM backends.
//!
//! This module is the single source of truth for ADD, SUB, MUL, DIV, MOD,
//! NEG and numeric comparisons (LT/GT/LE/GE) on `Value`.  All backends that
//! operate on `Value` (scheduler, portable_vm, and any future backend)
//! should route their arithmetic opcodes through these helpers so they
//! cannot drift again.
//!
//! Canonical rules:
//!   * ADD concatenates strings when either operand is a string.
//!   * Otherwise both operands must be numeric (Int or Float).
//!   * If any operand is Float, the operation is performed as Float.
//!   * Int ADD/SUB/MUL use checked arithmetic and raise ArithmeticOverflow.
//!   * Int/Float DIV/MOD check for a zero divisor and raise DivByZero.
//!   * Int DIV truncates toward zero; int MOD is the matching remainder.
//!   * NEG is numeric only and checks for i64::MIN overflow.
//!   * Comparisons promote mixed int/float to float.
//!   * Bitwise AND/OR/XOR/NOT and shifts take Int operands only (anything
//!     else is a TypeError); a shift count outside 0..=63 and a left shift
//!     that loses bits raise ArithmeticOverflow; right shift is arithmetic
//!     (#425, captain's ruling H1, 2026-11-13).

use crate::floor_core;
use crate::vm::{Value, VmError};

#[inline]
fn is_float(v: &Value) -> bool {
    matches!(v, Value::Float(_))
}

#[inline]
fn to_f64(v: &Value) -> f64 {
    match v {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        _ => 0.0,
    }
}

#[inline]
fn to_i64(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        Value::Float(f) => *f as i64,
        _ => 0,
    }
}

fn require_numeric(a: &Value, b: &Value) -> Result<(), VmError> {
    if !a.is_numeric() {
        return Err(VmError::TypeError {
            expected: "numeric",
            got: a.type_name(),
        });
    }
    if !b.is_numeric() {
        return Err(VmError::TypeError {
            expected: "numeric",
            got: b.type_name(),
        });
    }
    Ok(())
}

/// ADD with string concatenation when either side is a string, and array
/// concatenation (a new array; neither operand changes) when both are arrays.
/// `a + b` where either side is a string: `a`'s text then `b`'s, as
/// `format!("{}{}", a.as_text(), b.as_text())` gives, but built in one
/// buffer. An owned string `a` is extended in place, so `s = s + "x"` copies
/// `s` once instead of three times (perf audit).
pub fn concat_values(a: Value, b: &Value) -> String {
    use std::fmt::Write as _;
    let mut out = match a {
        Value::Str(s) => s,
        other => other.as_text(),
    };
    match b {
        Value::Str(t) => out.push_str(t),
        other => {
            let _ = write!(out, "{other}");
        }
    }
    out
}

pub fn add_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
        return Ok(Value::Str(concat_values(a.clone(), b)));
    }
    if let (Value::Array(x), Value::Array(y)) = (a, b) {
        let mut out = x.borrow().clone();
        out.extend(y.borrow().iter().cloned());
        return Ok(Value::Array(std::rc::Rc::new(std::cell::RefCell::new(out))));
    }
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        Ok(Value::Float(to_f64(a) + to_f64(b)))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        let res = ai.checked_add(bi).ok_or(VmError::ArithmeticOverflow)?;
        Ok(Value::Int(res))
    }
}

pub fn sub_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        Ok(Value::Float(to_f64(a) - to_f64(b)))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        let res = ai.checked_sub(bi).ok_or(VmError::ArithmeticOverflow)?;
        Ok(Value::Int(res))
    }
}

pub fn mul_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        Ok(Value::Float(to_f64(a) * to_f64(b)))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        let res = ai.checked_mul(bi).ok_or(VmError::ArithmeticOverflow)?;
        Ok(Value::Int(res))
    }
}

pub fn div_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        let bf = to_f64(b);
        if bf == 0.0 {
            return Err(VmError::DivByZero);
        }
        Ok(Value::Float(to_f64(a) / bf))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        if bi == 0 {
            return Err(VmError::DivByZero);
        }
        // `i64::MIN / -1` overflows (it would panic in Rust); report it the
        // same way every other engine does (CRUSH-213).
        ai.checked_div(bi)
            .map(Value::Int)
            .ok_or(VmError::ArithmeticOverflow)
    }
}

pub fn mod_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        let bf = to_f64(b);
        if bf == 0.0 {
            return Err(VmError::DivByZero);
        }
        Ok(Value::Float(to_f64(a) % bf))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        if bi == 0 {
            return Err(VmError::DivByZero);
        }
        // Truncating remainder, matching Rust's `%` operator; `i64::MIN % -1`
        // overflows, as on the AOT backends (CRUSH-213).
        ai.checked_rem(bi)
            .map(Value::Int)
            .ok_or(VmError::ArithmeticOverflow)
    }
}

/// JavaScript `/`: an exact quotient of two ints stays an Int (JS has one
/// number type, so `4 / 2` is `2` — usable as an index, printed `2`);
/// anything else is the float quotient (`7 / 2` is 3.5). Division by zero is
/// a loud error rather than JS's Infinity.
pub fn js_div_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    if let (Value::Int(x), Value::Int(y)) = (a, b) {
        if *y == 0 {
            return Err(VmError::DivByZero);
        }
        if let (Some(q), Some(0)) = (x.checked_div(*y), x.checked_rem(*y)) {
            return Ok(Value::Int(q));
        }
    }
    true_div_values(a, b)
}

/// Python-style true division (`/`) — always yields a float.
///
/// Both operands are converted through `f64`, so integer results are only
/// exact below 2⁵³ (same trade-off as JS number semantics / CRUSH-260).
pub fn true_div_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    let bf = to_f64(b);
    if bf == 0.0 {
        return Err(VmError::DivByZero);
    }
    Ok(Value::Float(to_f64(a) / bf))
}

/// `a ** b`. Integer base and non-negative integer exponent stay an exact
/// integer (overflow is `ArithmeticOverflow`, never a wrap or a float);
/// anything else is a float. `0 ** -n` is division by zero, as in Python.
pub fn power_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    if let (Value::Int(base), Value::Int(exp)) = (a, b) {
        if *exp >= 0 {
            return match u32::try_from(*exp) {
                Ok(e) => base
                    .checked_pow(e)
                    .map(Value::Int)
                    .ok_or(VmError::ArithmeticOverflow),
                // Huge exponents only fit for bases 0, 1 and -1.
                Err(_) => match base {
                    0 | 1 => Ok(Value::Int(*base)),
                    -1 => Ok(Value::Int(if exp % 2 == 0 { 1 } else { -1 })),
                    _ => Err(VmError::ArithmeticOverflow),
                },
            };
        }
        if *base == 0 {
            return Err(VmError::DivByZero);
        }
    }
    Ok(Value::Float(to_f64(a).powf(to_f64(b))))
}

/// `floor_core.rs`, for the AOT Rust backend to embed.
pub const FLOOR_CORE_SRC: &str = include_str!("floor_core.rs");

/// Python-style floor division (`//`) — rounds toward −∞.
///
/// Integer operands stay integers; any float operand promotes the result to
/// float (matching CPython). `i64::MIN // -1` is `ArithmeticOverflow` (Rust
/// and x86 cannot represent the quotient in i64).
pub fn floor_div_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        let bf = to_f64(b);
        if bf == 0.0 {
            return Err(VmError::DivByZero);
        }
        Ok(Value::Float(floor_core::divmod_float(to_f64(a), bf).0))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        if bi == 0 {
            return Err(VmError::DivByZero);
        }
        // Floor div for integers: (a / b) toward −∞, not truncating toward 0.
        let q = ai.checked_div(bi).ok_or(VmError::ArithmeticOverflow)?;
        let r = ai.checked_rem(bi).ok_or(VmError::ArithmeticOverflow)?;
        if r != 0 && (ai ^ bi) < 0 {
            Ok(Value::Int(q - 1))
        } else {
            Ok(Value::Int(q))
        }
    }
}

/// Python-style modulo — sign follows the divisor.
pub fn floor_mod_values(a: &Value, b: &Value) -> Result<Value, VmError> {
    require_numeric(a, b)?;
    if is_float(a) || is_float(b) {
        let af = to_f64(a);
        let bf = to_f64(b);
        if bf == 0.0 {
            return Err(VmError::DivByZero);
        }
        Ok(Value::Float(floor_core::divmod_float(af, bf).1))
    } else {
        let ai = to_i64(a);
        let bi = to_i64(b);
        if bi == 0 {
            return Err(VmError::DivByZero);
        }
        // `MIN mod -1` overflows, as `MIN div -1` does.
        ai.checked_rem(bi).ok_or(VmError::ArithmeticOverflow)?;
        Ok(Value::Int(floor_core::mod_int(ai, bi)))
    }
}

pub fn neg_value(v: &Value) -> Result<Value, VmError> {
    match v {
        Value::Int(i) => {
            let res = i.checked_neg().ok_or(VmError::ArithmeticOverflow)?;
            Ok(Value::Int(res))
        }
        Value::Float(f) => Ok(Value::Float(-f)),
        other => Err(VmError::TypeError {
            expected: "numeric",
            got: other.type_name(),
        }),
    }
}

/// Compare two numeric values and return a boolean `Value`.
pub fn compare_values<F>(a: &Value, b: &Value, cmp: F) -> Result<Value, VmError>
where
    F: FnOnce(f64, f64) -> bool,
{
    // Two strings order lexicographically by code point (= UTF-8 byte
    // order), the same on every backend; the ordering is fed to the numeric
    // predicate as (-1|0|1, 0) so `<`/`<=`/`>`/`>=` need no second closure
    // (CRUSH-136).
    if let (Value::Str(x), Value::Str(y)) = (a, b) {
        return Ok(Value::Bool(cmp(x.cmp(y) as i8 as f64, 0.0)));
    }
    // Issue #620: compare two Ints in exact i64, never through lossy f64
    // (where i64::MIN and i64::MIN + 1 collapse to the same float).
    if let (Value::Int(x), Value::Int(y)) = (a, b) {
        return Ok(Value::Bool(cmp(x.cmp(y) as i8 as f64, 0.0)));
    }
    require_numeric(a, b)?;
    Ok(Value::Bool(cmp(to_f64(a), to_f64(b))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_add_checked() {
        assert_eq!(
            add_values(&Value::Int(2), &Value::Int(3)).unwrap(),
            Value::Int(5)
        );
    }

    #[test]
    fn int_add_overflow_errors() {
        let a = Value::Int(i64::MAX);
        let b = Value::Int(1);
        assert!(matches!(
            add_values(&a, &b),
            Err(VmError::ArithmeticOverflow)
        ));
    }

    #[test]
    fn mixed_add_promotes_to_float() {
        let r = add_values(&Value::Int(2), &Value::Float(3.5)).unwrap();
        assert_eq!(r, Value::Float(5.5));
    }

    #[test]
    fn string_concat() {
        let r = add_values(&Value::Str("a".into()), &Value::Int(5)).unwrap();
        assert_eq!(r, Value::Str("a5".into()));
    }

    #[test]
    fn div_by_zero_errors() {
        assert!(matches!(
            div_values(&Value::Int(1), &Value::Int(0)),
            Err(VmError::DivByZero)
        ));
        assert!(matches!(
            div_values(&Value::Float(1.0), &Value::Float(0.0)),
            Err(VmError::DivByZero)
        ));
    }

    #[test]
    fn int_mod_truncates_toward_zero() {
        assert_eq!(
            mod_values(&Value::Int(7), &Value::Int(3)).unwrap(),
            Value::Int(1)
        );
        assert_eq!(
            mod_values(&Value::Int(-7), &Value::Int(3)).unwrap(),
            Value::Int(-1)
        );
    }

    #[test]
    fn true_div_always_float() {
        assert_eq!(
            true_div_values(&Value::Int(7), &Value::Int(2)).unwrap(),
            Value::Float(3.5)
        );
        assert_eq!(
            true_div_values(&Value::Int(4), &Value::Int(2)).unwrap(),
            Value::Float(2.0)
        );
    }

    #[test]
    fn js_div_keeps_exact_int_quotients() {
        assert_eq!(
            js_div_values(&Value::Int(4), &Value::Int(2)).unwrap(),
            Value::Int(2)
        );
        assert_eq!(
            js_div_values(&Value::Int(-6), &Value::Int(3)).unwrap(),
            Value::Int(-2)
        );
        assert_eq!(
            js_div_values(&Value::Int(7), &Value::Int(2)).unwrap(),
            Value::Float(3.5)
        );
        assert_eq!(
            js_div_values(&Value::Int(-7), &Value::Int(2)).unwrap(),
            Value::Float(-3.5)
        );
        assert_eq!(
            js_div_values(&Value::Float(5.0), &Value::Int(2)).unwrap(),
            Value::Float(2.5)
        );
        assert!(matches!(
            js_div_values(&Value::Int(1), &Value::Int(0)),
            Err(VmError::DivByZero)
        ));
    }

    #[test]
    fn power_is_exact_for_ints_and_float_otherwise() {
        assert_eq!(
            power_values(&Value::Int(2), &Value::Int(10)).unwrap(),
            Value::Int(1024)
        );
        assert_eq!(
            power_values(&Value::Int(-3), &Value::Int(3)).unwrap(),
            Value::Int(-27)
        );
        assert_eq!(
            power_values(&Value::Int(2), &Value::Int(-1)).unwrap(),
            Value::Float(0.5)
        );
        assert_eq!(
            power_values(&Value::Float(2.0), &Value::Int(3)).unwrap(),
            Value::Float(8.0)
        );
        assert_eq!(
            power_values(&Value::Int(1), &Value::Int(1 << 40)).unwrap(),
            Value::Int(1)
        );
        assert!(matches!(
            power_values(&Value::Int(2), &Value::Int(64)),
            Err(VmError::ArithmeticOverflow)
        ));
        assert!(matches!(
            power_values(&Value::Int(0), &Value::Int(-1)),
            Err(VmError::DivByZero)
        ));
    }

    #[test]
    fn floor_div_rounds_toward_neg_inf() {
        assert_eq!(
            floor_div_values(&Value::Int(7), &Value::Int(2)).unwrap(),
            Value::Int(3)
        );
        assert_eq!(
            floor_div_values(&Value::Int(-7), &Value::Int(2)).unwrap(),
            Value::Int(-4)
        );
        assert_eq!(
            floor_div_values(&Value::Int(7), &Value::Int(-2)).unwrap(),
            Value::Int(-4)
        );
    }

    #[test]
    fn floor_mod_sign_follows_divisor() {
        assert_eq!(
            floor_mod_values(&Value::Int(7), &Value::Int(2)).unwrap(),
            Value::Int(1)
        );
        assert_eq!(
            floor_mod_values(&Value::Int(-7), &Value::Int(2)).unwrap(),
            Value::Int(1)
        );
        assert_eq!(
            floor_mod_values(&Value::Int(7), &Value::Int(-2)).unwrap(),
            Value::Int(-1)
        );
    }

    #[test]
    fn floor_mod_min_does_not_overflow() {
        // #785: `a - b * (a div b)` overflowed for these.
        for (b, want) in [(3, 1), (-3, -2), (i64::MAX, i64::MAX - 1), (1, 0)] {
            assert_eq!(
                floor_mod_values(&Value::Int(i64::MIN), &Value::Int(b)).unwrap(),
                Value::Int(want),
                "MIN mod {b}"
            );
        }
        assert_eq!(
            floor_mod_values(&Value::Int(-1), &Value::Int(i64::MAX)).unwrap(),
            Value::Int(i64::MAX - 1)
        );
    }

    #[test]
    fn floor_div_min_neg_one_overflows() {
        assert!(matches!(
            floor_div_values(&Value::Int(i64::MIN), &Value::Int(-1)),
            Err(VmError::ArithmeticOverflow)
        ));
        assert!(matches!(
            floor_mod_values(&Value::Int(i64::MIN), &Value::Int(-1)),
            Err(VmError::ArithmeticOverflow)
        ));
    }

    #[test]
    fn neg_min_int_overflows() {
        assert!(matches!(
            neg_value(&Value::Int(i64::MIN)),
            Err(VmError::ArithmeticOverflow)
        ));
    }

    #[test]
    fn compare_mixed_types() {
        assert_eq!(
            compare_values(&Value::Int(2), &Value::Float(3.0), |a, b| a < b).unwrap(),
            Value::Bool(true)
        );
    }

    #[test]
    fn int_ordering_is_exact_near_i64_extremes() {
        let cases = [
            (i64::MIN, i64::MIN + 1),
            (i64::MAX - 1, i64::MAX),
            ((1i64 << 53), (1i64 << 53) + 1),
            (-(1i64 << 53) - 1, -(1i64 << 53)),
        ];
        for (lo, hi) in cases {
            let vlo = Value::Int(lo);
            let vhi = Value::Int(hi);
            assert_eq!(compare_values(&vlo, &vhi, |a, b| a < b).unwrap(), Value::Bool(true));
            assert_eq!(compare_values(&vlo, &vhi, |a, b| a <= b).unwrap(), Value::Bool(true));
            assert_eq!(compare_values(&vlo, &vhi, |a, b| a > b).unwrap(), Value::Bool(false));
            assert_eq!(compare_values(&vlo, &vhi, |a, b| a >= b).unwrap(), Value::Bool(false));
            assert_eq!(compare_values(&vhi, &vlo, |a, b| a > b).unwrap(), Value::Bool(true));
            assert_eq!(compare_values(&vhi, &vlo, |a, b| a >= b).unwrap(), Value::Bool(true));
            assert_eq!(compare_values(&vhi, &vlo, |a, b| a < b).unwrap(), Value::Bool(false));
            assert_eq!(compare_values(&vhi, &vlo, |a, b| a <= b).unwrap(), Value::Bool(false));
            assert_eq!(compare_values(&vlo, &vlo, |a, b| a < b).unwrap(), Value::Bool(false));
            assert_eq!(compare_values(&vlo, &vlo, |a, b| a <= b).unwrap(), Value::Bool(true));
            assert_eq!(compare_values(&vlo, &vlo, |a, b| a >= b).unwrap(), Value::Bool(true));
        }
    }
}

/// A binary bitwise operator (#425).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitOp {
    And,
    Or,
    Xor,
    Shl,
    Shr,
}

/// The i64 core of every engine's bitwise ops (#425, ruling H1): `None` is
/// ArithmeticOverflow — a shift count outside `0..=63`, or a left shift whose
/// result does not fit in i64 (checked, like `+`/`*`). Right shift is
/// arithmetic (sign-extending), as in Python, Rust and C on i64.
pub fn int_bitwise(op: BitOp, a: i64, b: i64) -> Option<i64> {
    match op {
        BitOp::And => Some(a & b),
        BitOp::Or => Some(a | b),
        BitOp::Xor => Some(a ^ b),
        BitOp::Shl | BitOp::Shr => {
            let n = u32::try_from(b).ok().filter(|n| *n < 64)?;
            if op == BitOp::Shr {
                return Some(a >> n);
            }
            let r = a << n;
            (r >> n == a).then_some(r)
        }
    }
}

/// `a op b` on VM values: Int operands only (#425, ruling H1).
pub fn bitwise_values(op: BitOp, a: &Value, b: &Value) -> Result<Value, VmError> {
    let (Value::Int(x), Value::Int(y)) = (a, b) else {
        let bad = if matches!(a, Value::Int(_)) { b } else { a };
        return Err(VmError::TypeError {
            expected: "int",
            got: bad.type_name(),
        });
    };
    int_bitwise(op, *x, *y)
        .map(Value::Int)
        .ok_or(VmError::ArithmeticOverflow)
}

/// `~a` on a VM value: Int only (#425, ruling H1).
pub fn bitnot_value(a: &Value) -> Result<Value, VmError> {
    match a {
        Value::Int(x) => Ok(Value::Int(!x)),
        other => Err(VmError::TypeError {
            expected: "int",
            got: other.type_name(),
        }),
    }
}
