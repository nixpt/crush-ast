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
