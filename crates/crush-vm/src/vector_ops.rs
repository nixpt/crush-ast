//! `VEC_ADD`, `VEC_DOT` and `MAT_MUL`, shared by the scheduler and
//! `PortableVm` so the two can't disagree (CRUSH-zorro-53).
//!
//! Exact or loud: an element that isn't a number, operands of different
//! lengths and a matrix whose rows differ in length are errors. They used to
//! read as `0.0` or be cut to the shorter operand. Results are always `Float`:
//! an `Int` element is widened to `f64`, as before.

use crate::vm::{Value, VmError};

fn invalid(op: &'static str, detail: String) -> VmError {
    VmError::VectorOp { op, detail }
}

/// The numbers of the vector `v`. `what` names the operand in errors.
fn numbers(op: &'static str, what: &str, v: &Value) -> Result<Vec<f64>, VmError> {
    let Value::Array(items) = v else {
        return Err(invalid(
            op,
            format!("{what} must be an array, got {}", v.type_name()),
        ));
    };
    items
        .borrow()
        .iter()
        .enumerate()
        .map(|(i, x)| match x {
            Value::Int(n) => Ok(*n as f64),
            Value::Float(f) => Ok(*f),
            other => Err(invalid(
                op,
                format!(
                    "{what}, element {i}: expected a number, got {}",
                    other.type_name()
                ),
            )),
        })
        .collect()
}

/// Two vectors of the same length.
fn pair(op: &'static str, a: &Value, b: &Value) -> Result<(Vec<f64>, Vec<f64>), VmError> {
    let a = numbers(op, "left operand", a)?;
    let b = numbers(op, "right operand", b)?;
    if a.len() != b.len() {
        return Err(invalid(
            op,
            format!("lengths differ: {} and {}", a.len(), b.len()),
        ));
    }
    Ok((a, b))
}

/// The rows of the matrix `v`, all of one length.
fn matrix(op: &'static str, what: &str, v: &Value) -> Result<Vec<Vec<f64>>, VmError> {
    let Value::Array(rows) = v else {
        return Err(invalid(
            op,
            format!("{what} must be an array of rows, got {}", v.type_name()),
        ));
    };
    let rows = rows
        .borrow()
        .iter()
        .enumerate()
        .map(|(i, row)| numbers(op, &format!("{what}, row {i}"), row))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some((i, row)) = rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.len() != rows[0].len())
    {
        return Err(invalid(
            op,
            format!(
                "{what}, row {i} has {} elements, row 0 has {}",
                row.len(),
                rows[0].len()
            ),
        ));
    }
    Ok(rows)
}

fn floats(xs: impl IntoIterator<Item = f64>) -> Value {
    Value::new_array(xs.into_iter().map(Value::Float).collect())
}

/// `VEC_ADD`: the element-wise sum.
pub(crate) fn vec_add(a: &Value, b: &Value) -> Result<Value, VmError> {
    let (a, b) = pair("VEC_ADD", a, b)?;
    Ok(floats(a.iter().zip(&b).map(|(x, y)| x + y)))
}

/// `VEC_DOT`: the dot product.
pub(crate) fn vec_dot(a: &Value, b: &Value) -> Result<Value, VmError> {
    let (a, b) = pair("VEC_DOT", a, b)?;
    Ok(Value::Float(
        a.iter().zip(&b).fold(0.0, |sum, (x, y)| sum + x * y),
    ))
}

/// `MAT_MUL`: the matrix product of two arrays of rows. A matrix with no rows
/// has no known width, so it multiplies only with another empty one.
pub(crate) fn mat_mul(a: &Value, b: &Value) -> Result<Value, VmError> {
    const OP: &str = "MAT_MUL";
    let a = matrix(OP, "left operand", a)?;
    let b = matrix(OP, "right operand", b)?;
    if a.is_empty() && b.is_empty() {
        return Ok(Value::new_array(Vec::new()));
    }
    let inner = a.first().map_or(0, Vec::len);
    if inner != b.len() || a.is_empty() {
        return Err(invalid(
            OP,
            format!(
                "inner dimensions differ: left has {inner} columns, right has {} rows",
                b.len()
            ),
        ));
    }
    let cols = b.first().map_or(0, Vec::len);
    Ok(Value::new_array(
        a.iter()
            .map(|row| {
                floats((0..cols).map(|j| {
                    row.iter()
                        .zip(&b)
                        .fold(0.0, |sum, (x, other)| sum + x * other[j])
                }))
            })
            .collect(),
    ))
}
