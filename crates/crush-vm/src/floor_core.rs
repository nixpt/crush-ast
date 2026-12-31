//! Floor division and modulo on i64 and f64, as CPython computes them.
//! Std-only: the AOT Rust backend embeds this file verbatim, and the C
//! runtime's `_floor_mod` and `_floor_divmod_float` mirror it.

/// `a mod b` with the sign of `b`. The caller has ruled out `b == 0`.
/// `a - b * (a div b)` would overflow for `i64::MIN mod 3`.
pub fn mod_int(a: i64, b: i64) -> i64 {
    let r = a.wrapping_rem(b);
    if r != 0 && (r ^ b) < 0 { r + b } else { r }
}

/// `(a // b, a % b)`. The caller has ruled out `b == 0`.
///
/// `(a / b).floor()` is off by one when the quotient rounds up to a whole
/// number (`1.0 // 0.1` is 9.0), and `a - b * floor(a / b)` loses every digit
/// for a large quotient and is NaN for an infinite `b`. `fmod` is exact.
pub fn divmod_float(a: f64, b: f64) -> (f64, f64) {
    let mut m = a % b;
    let mut div = (a - m) / b;
    if m == 0.0 {
        m = 0.0_f64.copysign(b);
    } else if (b < 0.0) != (m < 0.0) {
        m += b;
        div -= 1.0;
    }
    let q = if div == 0.0 {
        0.0_f64.copysign(a / b)
    } else {
        let floor = div.floor();
        if div - floor > 0.5 { floor + 1.0 } else { floor }
    };
    (q, m)
}
