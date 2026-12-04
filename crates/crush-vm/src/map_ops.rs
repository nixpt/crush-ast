//! Shared map-key helpers for Index / arr_get / arr_set (CRUSH-200 review).
//!
//! Crush maps are string-keyed. Non-string keys are rejected rather than
//! stringified (so `d[1]` and `d["1"]` cannot collide). Missing keys are an
//! error, matching Python's KeyError posture rather than silently returning
//! null.

use crate::vm::{Value, VmError};

pub fn map_key_string(v: &Value) -> Result<String, VmError> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        other => Err(VmError::TypeError {
            expected: "string key",
            got: other.type_name(),
        }),
    }
}

pub fn map_get(map: &crate::vm::MapStore, key: &str) -> Result<Value, VmError> {
    map.get(key).cloned().ok_or(VmError::TypeError {
        expected: "present map key",
        got: "absent key",
    })
}

/// The value at `key` when present — even when that value is `null` — else
/// `default` (CRUSH-347). The tolerant sibling of [`map_get`]: presence is
/// what is checked, never the value, so a stored `null` reads back as `null`
/// instead of falling through to the default. `has_key(m, k)` is the
/// presence probe this pairs with.
pub fn map_get_or(map: &crate::vm::MapStore, key: &str, default: Value) -> Value {
    map.get(key).cloned().unwrap_or(default)
}
