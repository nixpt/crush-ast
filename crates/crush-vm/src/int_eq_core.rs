/// Exact `int == float`, as in Python: true only when `f` is a whole number in
/// `i64` range with the value `i`. The int is never rounded to `f64`, so
/// equality stays transitive above 2^53. NaN and the infinities equal no int.
pub fn int_eq_float(i: i64, f: f64) -> bool {
    // -2^63 and 2^63. NaN and the infinities fail the range test; inside it,
    // the cast is exact for a whole number.
    (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&f)
        && f.fract() == 0.0
        && f as i64 == i
}

/// Exact ordering of an int against a float, as in Python: the int is never
/// rounded to `f64`, so `<`, `<=`, `>` and `>=` agree with [`int_eq_float`].
/// `None` for NaN, which is unordered: all four operators are then false.
pub fn int_cmp_float(i: i64, f: f64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if f.is_nan() {
        return None;
    }
    // 2^63 and -2^63: every i64 is below the first and none below the second.
    if f >= 9_223_372_036_854_775_808.0 {
        return Some(Ordering::Less);
    }
    if f < -9_223_372_036_854_775_808.0 {
        return Some(Ordering::Greater);
    }
    // In range, so the whole part converts exactly; on a tie the fraction
    // (which has the sign of `f`) decides.
    Some(i.cmp(&(f.trunc() as i64)).then(if f.fract() > 0.0 {
        Ordering::Less
    } else if f.fract() < 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }))
}
