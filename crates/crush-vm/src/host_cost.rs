//! What a host capability call costs (CRUSH-800).
//!
//! `CAP_CALL` counts as one step, like any instruction, however much work the
//! host does behind it. A [`HostCap`](crate::HostCap) can declare more through
//! [`HostCap::cost`](crate::HostCap::cost): a fixed number of steps per call,
//! plus a rate for the size of what it returns. The VM charges both against
//! [`Quotas::max_steps`](crate::Quotas) and reports them in
//! [`VmResult::steps`](crate::VmResult), so a budget in steps can cover host
//! work too.
//!
//! Both engines that count steps (the scheduler and `PortableVm`) charge
//! through this file, at the same two points:
//!
//! 1. the fixed part *before* the handler runs, after the permission and
//!    arity checks, so a call the budget can't cover never happens;
//! 2. the size part once the handler has returned a result. A call that fails
//!    pays only the fixed part.
//!
//! Running out is `VmError::StepQuota`, exactly as for instructions: fatal,
//! never catchable. Only `CAP_CALL` charges; the `AI_*` and `DOM_*` opcodes
//! reach their handlers directly and don't.

use std::collections::HashSet;
use std::rc::Rc;

use crate::vm::{Quotas, Value, VmError};

/// The declared cost of one call to a host capability, in steps, on top of
/// the one step `CAP_CALL` itself takes.
///
/// ```
/// use crush_vm::HostCapCost;
///
/// // 500 steps a call, plus 2 steps for each KiB returned.
/// let cost = HostCapCost::fixed(500).with_per_kib(2);
/// assert_eq!(cost.for_result_bytes(3 * 1024), 6);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostCapCost {
    /// Steps charged for every call, before it runs.
    pub fixed: u32,
    /// Steps charged per 1024 bytes of result, rounded up over the whole
    /// result. A rate per KiB, not per byte, so a large read can cost less
    /// than a step a byte; `1024` is one step per byte.
    pub per_kib: u32,
}

impl HostCapCost {
    /// No cost beyond `CAP_CALL`'s own step. The default for every capability.
    pub const FREE: Self = Self {
        fixed: 0,
        per_kib: 0,
    };

    /// `steps` for every call, whatever it returns.
    pub const fn fixed(steps: u32) -> Self {
        Self {
            fixed: steps,
            per_kib: 0,
        }
    }

    /// The same cost, plus `steps` per 1024 bytes of result.
    pub const fn with_per_kib(self, steps: u32) -> Self {
        Self {
            per_kib: steps,
            ..self
        }
    }

    /// The size part of the cost for a result of `bytes` bytes.
    pub fn for_result_bytes(&self, bytes: u64) -> u64 {
        let steps = (u128::from(bytes) * u128::from(self.per_kib)).div_ceil(1024);
        u64::try_from(steps).unwrap_or(u64::MAX)
    }

    /// The size part of the cost for `result`. Doesn't look at `result` when
    /// the capability charges nothing for size.
    pub(crate) fn for_result(&self, result: &Value) -> u64 {
        if self.per_kib == 0 {
            return 0;
        }
        self.for_result_bytes(result_bytes(result))
    }
}

/// Add `cost` steps of host work to `counter`, then check it, together with
/// the `other` steps the caller counts elsewhere, against the step quota.
pub(crate) fn charge(
    counter: &mut usize,
    other: usize,
    cost: u64,
    quotas: &Quotas,
) -> Result<(), VmError> {
    *counter = counter.saturating_add(usize::try_from(cost).unwrap_or(usize::MAX));
    if counter.saturating_add(other) > quotas.max_steps {
        return Err(VmError::StepQuota(quotas.max_steps));
    }
    Ok(())
}

/// The size of a capability's result in bytes, as [`HostCapCost::per_kib`]
/// counts it: the data the host handed over, the same on every platform.
///
/// - text, an error's message and binary data: their length in bytes
/// - a number, a handle, or a function or Kind value: 8
/// - a bool, or a null inside a collection: 1
/// - a collection: the sum of its elements, plus its keys for a map or a
///   record; one reached twice counts once
/// - no result (null): 0
pub fn result_bytes(result: &Value) -> u64 {
    if matches!(result, Value::Null) {
        return 0;
    }
    let mut total = 0u64;
    let mut seen: HashSet<*const ()> = HashSet::new();
    // Shared collections still to look into. A worklist, not recursion: a
    // result can be nested to any depth, and can contain itself.
    let mut pending: Vec<Value> = Vec::new();
    add_flat(result, &mut total, &mut seen, &mut pending);
    while let Some(collection) = pending.pop() {
        let mut add = |v: &Value| add_flat(v, &mut total, &mut seen, &mut pending);
        match &collection {
            Value::Array(items) | Value::Vector(items) | Value::Set(items) => {
                items.borrow().iter().for_each(&mut add);
            }
            Value::List(items) => items.borrow().iter().for_each(&mut add),
            Value::Map(map) => {
                let map = map.borrow();
                map.values().for_each(&mut add);
                total += map.keys().map(|k| k.len() as u64).sum::<u64>();
            }
            Value::Record(record) => {
                let fields = record.fields();
                fields.iter().for_each(|(_, v)| add(v));
                total += fields.iter().map(|(k, _)| k.len() as u64).sum::<u64>();
            }
            _ => {}
        }
    }
    total
}

/// Add `value` to `total`, looking through tuples (held by value) and leaving
/// each shared collection not in `seen` on `pending`.
fn add_flat(
    value: &Value,
    total: &mut u64,
    seen: &mut HashSet<*const ()>,
    pending: &mut Vec<Value>,
) {
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        let shared = match v {
            Value::Null | Value::Bool(_) => {
                *total += 1;
                continue;
            }
            Value::Int(_)
            | Value::Float(_)
            | Value::Handle(_)
            | Value::Foreign(_)
            | Value::Func(_)
            | Value::Cell(_)
            | Value::Kind(_) => {
                *total += 8;
                continue;
            }
            Value::Str(s) | Value::Error(s) => {
                *total += s.len() as u64;
                continue;
            }
            Value::Bytes(b) => {
                *total += b.len() as u64;
                continue;
            }
            Value::Tuple(items) => {
                stack.extend(items);
                continue;
            }
            Value::Array(rc) | Value::Vector(rc) | Value::Set(rc) => Rc::as_ptr(rc).cast::<()>(),
            Value::List(rc) => Rc::as_ptr(rc).cast(),
            Value::Map(rc) => Rc::as_ptr(rc).cast(),
            Value::Record(rc) => Rc::as_ptr(rc).cast(),
        };
        if seen.insert(shared) {
            pending.push(v.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Value {
        Value::Str(text.to_string())
    }

    #[test]
    fn size_cost_rounds_up_over_the_whole_result() {
        let cost = HostCapCost::FREE.with_per_kib(2);
        for (bytes, steps) in [(0, 0), (1, 1), (512, 1), (513, 2), (1024, 2), (1025, 3)] {
            assert_eq!(cost.for_result_bytes(bytes), steps, "{bytes} bytes");
        }
        // One step per byte.
        let per_byte = HostCapCost::FREE.with_per_kib(1024);
        assert_eq!(per_byte.for_result_bytes(77), 77);
        // Saturates instead of wrapping.
        let max = HostCapCost::FREE.with_per_kib(u32::MAX);
        assert_eq!(max.for_result_bytes(u64::MAX), u64::MAX);
        assert_eq!(HostCapCost::FREE.for_result(&s("anything")), 0);
    }

    #[test]
    fn a_charge_may_reach_the_quota_but_not_pass_it() {
        let quotas = Quotas {
            max_steps: 10,
            ..Quotas::default()
        };
        let mut counter = 2;
        assert!(charge(&mut counter, 3, 5, &quotas).is_ok());
        assert_eq!(counter, 7);
        assert!(matches!(
            charge(&mut counter, 3, 1, &quotas),
            Err(VmError::StepQuota(10))
        ));
        let unlimited = Quotas {
            max_steps: usize::MAX,
            ..Quotas::default()
        };
        assert!(charge(&mut counter, 3, u64::MAX, &unlimited).is_ok());
    }

    #[test]
    fn result_bytes_counts_the_data() {
        assert_eq!(result_bytes(&Value::Null), 0);
        assert_eq!(result_bytes(&Value::Bool(true)), 1);
        assert_eq!(result_bytes(&Value::Int(7)), 8);
        // Bytes, not characters.
        assert_eq!(result_bytes(&s("héllo")), 6);
        assert_eq!(result_bytes(&Value::Bytes(vec![0; 300])), 300);
        let row = Value::new_map([
            ("status".to_string(), Value::Int(200)),
            ("body".to_string(), s("hello")),
        ]);
        assert_eq!(result_bytes(&row), 6 + 8 + 4 + 5);
        let nested = Value::new_array(vec![
            row,
            Value::Tuple(vec![s("ab"), Value::Null, Value::new_array(vec![s("cde")])]),
        ]);
        assert_eq!(result_bytes(&nested), 23 + 2 + 1 + 3);
    }

    #[test]
    fn a_shared_or_cyclic_collection_counts_once() {
        let inner = Value::new_array(vec![s("1234")]);
        let twice = Value::new_array(vec![inner.clone(), inner]);
        assert_eq!(result_bytes(&twice), 4);

        let cyclic = Value::new_array(vec![s("ab")]);
        if let Value::Array(items) = &cyclic {
            items.borrow_mut().push(cyclic.clone());
        }
        assert_eq!(result_bytes(&cyclic), 2);
        if let Value::Array(items) = &cyclic {
            items.borrow_mut().clear();
        }
    }
}
