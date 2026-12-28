//! Helper operations for FastVM execution.

use super::instructions::MAP_CLASS;
use super::types::{FastError, FastFrame};
use crate::memory::{Arena, Object};
use crate::value::RuntimeValue;

/// Check if a value is truthy
#[inline(always)]
/// Canonical truthiness — the same rule as the CVM1 VMs (`Value::is_truthy`):
/// `null`, `false`, `0`, `0.0`, `""` and empty collections are falsy,
/// everything else truthy. This used to treat `0.0`, `""` and every
/// arena value (strings, arrays, maps) as truthy (CRUSH-134).
pub fn is_truthy(val: &RuntimeValue, arena: &Arena) -> bool {
    match val {
        RuntimeValue::Bool(b) => *b,
        RuntimeValue::Int(i) => *i != 0,
        RuntimeValue::Float(f) => *f != 0.0,
        RuntimeValue::Null => false,
        RuntimeValue::String(s) => !s.is_empty(),
        RuntimeValue::Ref(idx) => match arena.get(*idx) {
            Some(Object::Str(s)) => !s.is_empty(),
            Some(Object::Array(v) | Object::Tuple(v) | Object::Vector(v) | Object::Set(v)) => {
                !v.is_empty()
            }
            Some(Object::List(l)) => !l.is_empty(),
            Some(Object::Map(m)) => !m.is_empty(),
            // A `{}` literal and its `SetField`s; any other class is a struct.
            Some(Object::Object {
                class_name, fields, ..
            }) => class_name != MAP_CLASS || !fields.is_empty(),
            _ => true,
        },
    }
}

/// Execute a binary operation on two values
#[inline(always)]
pub fn binary_op<F, G>(
    stack: &mut Vec<RuntimeValue>,
    int_op: F,
    float_op: G,
) -> Result<(), FastError>
where
    F: Fn(i64, i64) -> i64,
    G: Fn(f64, f64) -> f64,
{
    let b = stack.pop().ok_or(FastError::StackUnderflow)?;
    let a = stack.pop().ok_or(FastError::StackUnderflow)?;

    match (&a, &b) {
        (RuntimeValue::Int(x), RuntimeValue::Int(y)) => {
            stack.push(RuntimeValue::Int(int_op(*x, *y)));
        }
        (RuntimeValue::Float(x), RuntimeValue::Float(y)) => {
            stack.push(RuntimeValue::Float(float_op(*x, *y)));
        }
        (RuntimeValue::Int(x), RuntimeValue::Float(y)) => {
            stack.push(RuntimeValue::Float(float_op(*x as f64, *y)));
        }
        (RuntimeValue::Float(x), RuntimeValue::Int(y)) => {
            stack.push(RuntimeValue::Float(float_op(*x, *y as f64)));
        }
        _ => return Err(FastError::TypeMismatch),
    }
    Ok(())
}

/// Helper to get current locals base
#[inline(always)]
pub fn current_locals_base(call_stack: &[FastFrame]) -> usize {
    call_stack.last().map(|f| f.locals_base).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// No Crush source removes a map key on FastVM (it refuses `DEL_MEMBER`),
    /// so the emptied map is built here.
    #[test]
    fn a_map_is_falsy_once_emptied_and_a_struct_is_not() {
        let mut arena = Arena::new();
        let fields = HashMap::from([("k".to_string(), RuntimeValue::Int(1))]);
        for class in [MAP_CLASS, "Object"] {
            let ptr = arena.alloc(Object::Object {
                lang: "crush".to_string(),
                class_name: class.to_string(),
                fields: fields.clone(),
            });
            let value = RuntimeValue::Ref(ptr);
            assert!(is_truthy(&value, &arena), "{class:?} with a key");
            let Ok(Object::Object { fields, .. }) = arena.get_mut(ptr) else {
                panic!("not an object");
            };
            fields.remove("k");
            assert_eq!(
                is_truthy(&value, &arena),
                class != MAP_CLASS,
                "{class:?} emptied"
            );
        }
    }
}
