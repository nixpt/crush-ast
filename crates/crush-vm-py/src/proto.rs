//! CRUSH-696: the wire format between the wheel and a sandboxed VM worker.
//! Shared by the worker binary and the parent side; no pyo3 here.
//!
//! Request: `u32 blob_len | blob | u32 json_len | json`.
//! Reply:   `u32 json_len | json`.
//! Integers are little-endian. The JSON of a request carries the quotas.

use std::io::{self, Read, Write};

use ::crush_vm::bytecode::Program;
use ::crush_vm::host::HostCaps;
use ::crush_vm::vm::{Quotas, Value, run_with_caps};
use serde_json::{Value as J, json};

pub fn write_frame(w: &mut impl Write, parts: &[&[u8]]) -> io::Result<()> {
    let mut buf = Vec::new();
    for p in parts {
        buf.extend_from_slice(&(p.len() as u32).to_le_bytes());
        buf.extend_from_slice(p);
    }
    w.write_all(&buf)?;
    w.flush()
}

pub fn read_part(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 256 << 20 {
        return Err(io::Error::other("frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

pub fn value_json(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Float(f) => json!(f),
        Value::Str(s) => json!(s),
        Value::Bytes(b) => json!({ "bytes": b }),
        // The same fallback the in-process wheel uses (`{other:?}`): a cyclic
        // array recurses here, in the CHILD.
        other => json!(format!("{other:?}")),
    }
}

/// Run one request and build its reply JSON. Never panics on a VM error.
pub fn handle(blob: &[u8], req: &J) -> J {
    let program = match Program::from_blob(blob) {
        Ok(p) => p,
        Err(e) => {
            return json!({"ok": false, "kind": "value", "error": format!("CVM1 load error: {e:?}")});
        }
    };
    let mut q = Quotas::default();
    let get = |k: &str| req.get(k).and_then(J::as_u64);
    if let Some(n) = get("max_steps") {
        q.max_steps = n as usize;
    }
    if let Some(n) = get("max_output") {
        q.max_output = n as usize;
    }
    if let Some(n) = get("max_stack") {
        q.max_stack = n as usize;
    }
    if let Some(n) = get("max_call_depth") {
        q.max_call_depth = n as usize;
    }
    if let Some(n) = get("wall_ms") {
        q.max_wall_time_ms = n;
    }
    if let Some(a) = req.get("allowed_caps").and_then(J::as_array) {
        q.allowed_caps = Some(
            a.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect(),
        );
    }
    let hc = HostCaps::new();
    match run_with_caps(&program, &q, Some(&hc)) {
        Ok(res) => {
            let stack: Vec<J> = res.stack.iter().map(value_json).collect();
            json!({
                "ok": true,
                "output": res.output,
                "result": res.stack.last().map(value_json),
                "return_value": res.return_value.as_ref().map(value_json),
                "stack": stack,
                "steps": res.steps,
                "halted": res.halted,
            })
        }
        Err(e) => json!({"ok": false, "kind": "trap", "error": format!("CVM1 trap: {e:?}")}),
    }
}
