#![allow(unsafe_op_in_unsafe_fn)]
//! PyO3 bindings (CRUSHVM-PYO3): expose the canonical CVM1 VM to Python so
//! chroma/tessera delegates execution to the SAME Rust VM that crush-ast +
//! crush-ptx use — CVM1 round-trip becomes correct-by-construction.
//! Built as a cdylib via maturin; see this crate's `pyproject.toml`.
//!
//! ## Why this is its own crate (CRUSH-WORKSPACE-TEST-1)
//!
//! This module used to live at `crush-vm/src/python.rs` behind a `python`
//! feature, which forced `crush-vm` to declare
//! `crate-type = ["lib", "cdylib"]`. A target with a non-rlib crate-type
//! loses cargo's `-C extra-filename=-<hash>` suffix, so `crush-vm`'s rlib
//! was written to one fixed path — `deps/libcrush_vm.rlib` — while the
//! workspace legitimately builds *two* `crush-vm` units (a target-graph one
//! and a host-graph one, the latter pulled in by `crush-macros`, a
//! proc-macro crate whose tests depend on `crush-vm`). Both units wrote
//! that same path; the last writer won, and every consumer linked whatever
//! happened to be there. When the host-graph unit won, `crush-lang-sdk`
//! linked a `crush_vm` built against the host `casm` while its
//! `crush_frontend` was built against the target `casm`, producing
//! `E0308: expected casm::Program, found a different casm::Program`.
//!
//! CRUSH-16 already diagnosed this and set `crush-vm` back to
//! `crate-type = ["lib"]`; the PyO3 wheel commit re-added the `cdylib` and
//! silently regressed it, because no CI job ran `cargo test --workspace`.
//! Splitting the bindings into this leaf cdylib restores the invariant that
//! `crush-vm-capi`'s own docs already assert, and the workspace test job
//! added alongside it keeps the regression from being silent a third time.
//!
//! **The Python API is unchanged**: the module is still imported as
//! `crush_vm` and still exposes `run_blob` with the same signature. Only
//! the build invocation moved — maturin now builds
//! `crates/crush-vm-py` with `--features extension-module` instead of
//! `crates/crush-vm` with `--features python`.
//!
//! CRUSHVM-CAPS-2 (Phase 2): `run_blob` additionally accepts `host_caps` (a
//! `{name: (callable, argc_or_None, returns)}` dict) and `allowed_caps` (a
//! restriction list forwarded straight onto `Quotas::allowed_caps`), so a
//! Python embedder can bridge its own host-provided capabilities (chroma's
//! `frame.emit`/`bus.send`/`bus.recv`) through to the wheel instead of
//! falling back to the pure-Python VM whenever those caps are declared. Both
//! kwargs default to `None` — existing callers are unaffected.
#[cfg(feature = "sandbox")]
mod proto;
#[cfg(feature = "sandbox")]
mod sandbox;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyTuple};

// `::crush_vm` is spelled absolutely: the `#[pymodule]` below must expose the
// Python module under the name `crush_vm`, which puts an item of that name in
// this crate root and makes a bare `crush_vm::` path ambiguous with the crate
// itself (E0659). In the old location this did not arise — the bindings were a
// submodule of crush-vm and reached the VM through `crate::`.
use ::crush_vm::bytecode::Program;
use ::crush_vm::host::{HostCap, HostCapSpec, HostCaps};
use ::crush_vm::vm::{run_with_caps, Quotas, Value};

fn value_to_py(py: Python<'_>, v: &Value) -> PyObject {
    match v {
        Value::Null => py.None(),
        Value::Bool(b) => b.into_py(py),
        Value::Int(i) => i.into_py(py),
        Value::Float(f) => f.into_py(py),
        Value::Str(s) => s.into_py(py),
        // Binary payloads (e.g. a `frame.emit` argument built from
        // `bytes(...)` on the chroma side) round-trip as a real Python
        // `bytes` object -- NOT `str` (a lossy/wrong mapping for arbitrary
        // binary data) and not the Rust `Debug` fallback below.
        Value::Bytes(b) => PyBytes::new_bound(py, b).into_py(py),
        other => format!("{other:?}").into_py(py),
    }
}

/// Inverse of [`value_to_py`] — converts a Python object returned by a
/// bridged `HostCap` closure back into a `Value`. Supports the same set
/// `value_to_py` produces (`None`/`bool`/`int`/`float`/`str`/`bytes`); any
/// other Python type is a host-cap authoring error, not a VM fault, so it
/// comes back as a plain `Err(String)` (mapped to `VmError::CapFailed` by
/// the caller, same as any other host-cap failure message).
///
/// Ordering note: Python `bool` is a subtype of `int` at the C level, so
/// `PyLong_AsLongLong` happily converts `True`/`False` to `1`/`0` — the
/// `bool` check MUST run before the `i64` check, or every bridged `bool`
/// return value would silently become `Value::Int`.
fn py_to_value(obj: &Bound<'_, PyAny>) -> Result<Value, String> {
    if obj.is_none() {
        return Ok(Value::Null);
    }
    if let Ok(b) = obj.extract::<bool>() {
        return Ok(Value::Bool(b));
    }
    if let Ok(i) = obj.extract::<i64>() {
        return Ok(Value::Int(i));
    }
    if let Ok(f) = obj.extract::<f64>() {
        return Ok(Value::Float(f));
    }
    if let Ok(s) = obj.extract::<String>() {
        return Ok(Value::Str(s));
    }
    if let Ok(b) = obj.extract::<Vec<u8>>() {
        return Ok(Value::Bytes(b));
    }
    let type_name = obj
        .get_type()
        .name()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    Err(format!(
        "host cap returned unsupported Python type {type_name:?} (expected \
         None/bool/int/float/str/bytes)"
    ))
}

/// Bridges a Python callable into crush-vm's [`HostCap`] trait. `callable`
/// is a `Py<PyAny>` handle — `Send + Sync` (a refcounted pointer into the
/// interpreter, not the object itself) — so `PyHostCap` satisfies `HostCap:
/// Send + Sync` with no unsafe code. `call()`'s trait signature carries no
/// `Python<'_>` token (crush-vm is not pyo3-aware), so the GIL is
/// reacquired inside via `Python::with_gil`; this is safe REENTRANT
/// acquisition, not a deadlock risk — `run_blob` already holds the GIL on
/// the calling thread for the whole `run_with_caps` call, and
/// `Python::with_gil` is documented as safe to call on a thread that
/// already holds it.
struct PyHostCap {
    name: String,
    argc: Option<usize>,
    returns: bool,
    callable: Py<PyAny>,
}

impl HostCap for PyHostCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec { name: self.name.clone(), argc: self.argc, returns: self.returns }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        Python::with_gil(|py| {
            let py_args: Vec<PyObject> = args.iter().map(|v| value_to_py(py, v)).collect();
            let tuple = PyTuple::new_bound(py, &py_args);
            let result = self
                .callable
                .bind(py)
                .call1(tuple)
                .map_err(|e| format!("{}: {e}", self.name))?;
            if self.returns {
                py_to_value(&result).map(Some)
            } else {
                Ok(None)
            }
        })
    }
}

/// Load + run a CVM1 blob (the shared `.cvm1` binary format). Returns a dict
/// {output, result, stack, steps, halted}. `result` = top of the value stack
/// (a function's return value is left there), so e.g. `fib(10)` → result 55.
/// This is the reference VM — a program from any crush toolchain runs identically.
///
/// Quotas: `max_steps`/`max_output`/`max_stack`/`max_call_depth` map 1:1 onto
/// `Quotas` (unset = `Quotas::default()` for that field). `max_frames` is a
/// python-VM-only visual-frames concept (chroma's `vm.py`) with no Rust
/// counterpart — it is NOT accepted here and stays enforced only by the
/// python fallback path.
///
/// `allowed_caps`, if given, further restricts the program's declared
/// permissions (maps 1:1 onto `Quotas::allowed_caps`) — matched like
/// crush-vm's native `dispatch_cap` (`Quotas::cap_allowed`): exact names or
/// `prefix.*` patterns; a bare `*` stays inert (no opt-in is exposed here). It does NOT understand topic-scoped permission
/// tokens (chroma's `"bus.send:chat"` convention, chromacapsule.md §4) —
/// a caller with scoped-only grants must not pass them here (see chroma's
/// `run()` routing guard, which keeps such programs on the Python VM).
///
/// `host_caps`, if given, is a `{name: (callable, argc_or_None, returns)}`
/// dict (CRUSHVM-CAPS-2): each entry registers a [`PyHostCap`] so a
/// `CAP_CALL` the program declares but which isn't in crush-vm's built-in
/// portable registry (chroma's `frame.emit`/`bus.send`/`bus.recv`) can be
/// served by a Python closure instead of trapping `UnknownCap`. `argc`
/// (`None` = variadic) and `returns` are enforced the same way as any other
/// capability's spec — arity mismatches raise `CapArity` before the
/// callable is ever invoked. A callable's own Python exception surfaces as
/// `VmError::CapFailed { cap, message }` (the existing host-cap failure
/// path — `HostCap::call`'s error channel is a flat `String`, so there is
/// no dedicated Rust trap variant for "the closure's own business-logic
/// check failed"; this is the same shape any other `HostCap`'s failure
/// takes, not something new introduced here).
#[pyfunction]
#[pyo3(signature = (blob, max_steps=None, max_output=None, max_stack=None, max_call_depth=None, host_caps=None, allowed_caps=None))]
fn run_blob<'py>(
    py: Python<'py>,
    blob: &[u8],
    max_steps: Option<usize>,
    max_output: Option<usize>,
    max_stack: Option<usize>,
    max_call_depth: Option<usize>,
    host_caps: Option<Bound<'py, PyDict>>,
    allowed_caps: Option<Vec<String>>,
) -> PyResult<Bound<'py, PyDict>> {
    let program = Program::from_blob(blob)
        .map_err(|e| PyValueError::new_err(format!("CVM1 load error: {e:?}")))?;
    let mut q = Quotas::default();
    if let Some(ms) = max_steps {
        q.max_steps = ms;
    }
    if let Some(mo) = max_output {
        q.max_output = mo;
    }
    if let Some(ms) = max_stack {
        q.max_stack = ms;
    }
    if let Some(mcd) = max_call_depth {
        q.max_call_depth = mcd;
    }
    q.allowed_caps = allowed_caps;

    let mut hc = HostCaps::new();
    if let Some(dict) = &host_caps {
        for (k, v) in dict.iter() {
            let name: String = k.extract().map_err(|_| {
                PyValueError::new_err("host_caps keys must be str")
            })?;
            let (callable, argc, returns): (Py<PyAny>, Option<usize>, bool) =
                v.extract().map_err(|e: PyErr| {
                    PyValueError::new_err(format!(
                        "host_caps[{name:?}] must be (callable, argc_or_None, returns): {e}"
                    ))
                })?;
            hc.register(Box::new(PyHostCap { name, argc, returns, callable }));
        }
    }

    // Always dispatch through `run_with_caps`, even when `hc` is empty: an
    // empty registry is behaviourally identical to `run()`'s `None` (the
    // builtin-registry match arms are checked first regardless, and an
    // empty `HashMap::get` misses exactly like `Option::None` does) — one
    // code path instead of branching on `host_caps.is_some()`.
    let res = run_with_caps(&program, &q, Some(&hc))
        .map_err(|e| PyRuntimeError::new_err(format!("CVM1 trap: {e:?}")))?;
    let stack: Vec<PyObject> = res.stack.iter().map(|v| value_to_py(py, v)).collect();
    let result = res.stack.last().map(|v| value_to_py(py, v));
    // `VmResult::return_value` is the entry function's explicit `return`
    // value. It is NOT the same thing as `result` (top of stack): a program
    // that returns leaves an EMPTY stack and puts the value here, so
    // surfacing only `stack.last()` reported `None` for exactly the
    // programs whose value matters. The Rust `VmResult` and the
    // `crush-lang-sdk` `VmResult` both carry it; surface it here too so the
    // wheel and the reference ports agree.
    let return_value = res.return_value.as_ref().map(|v| value_to_py(py, v));
    let d = PyDict::new_bound(py);
    d.set_item("output", res.output)?;
    d.set_item("result", result)?;
    d.set_item("return_value", return_value)?;
    d.set_item("stack", stack)?;
    d.set_item("steps", res.steps)?;
    d.set_item("halted", res.halted)?;
    Ok(d)
}

// ---------------------------------------------------------------------
// CRUSH-696 prototype: the guest VM in a zandbox-contained child process.
// ---------------------------------------------------------------------
#[cfg(feature = "sandbox")]
mod sandboxed {
    use super::*;
    use crate::sandbox::{Cfg, Fail, Worker};
    use serde_json::{Value as J, json};
    use std::path::PathBuf;
    use std::sync::Mutex;

    pyo3::create_exception!(crush_vm, SandboxError, PyRuntimeError);

    fn json_to_py(py: Python<'_>, v: &J) -> PyObject {
        match v {
            J::Null => py.None(),
            J::Bool(b) => b.into_py(py),
            J::Number(n) => match n.as_i64() {
                Some(i) => i.into_py(py),
                None => n.as_f64().unwrap_or(f64::NAN).into_py(py),
            },
            J::String(s) => s.into_py(py),
            J::Array(a) => {
                let items: Vec<PyObject> = a.iter().map(|x| json_to_py(py, x)).collect();
                items.into_py(py)
            }
            J::Object(o) => {
                if let Some(J::Array(b)) = o.get("bytes") {
                    let bytes: Vec<u8> = b
                        .iter()
                        .filter_map(|x| x.as_u64().map(|n| n as u8))
                        .collect();
                    return PyBytes::new_bound(py, &bytes).into_py(py);
                }
                let d = PyDict::new_bound(py);
                for (k, x) in o {
                    let _ = d.set_item(k, json_to_py(py, x));
                }
                d.into_py(py)
            }
        }
    }

    fn reply_to_py<'py>(py: Python<'py>, r: J) -> PyResult<Bound<'py, PyDict>> {
        if r.get("ok").and_then(J::as_bool) != Some(true) {
            let msg = r
                .get("error")
                .and_then(J::as_str)
                .unwrap_or("worker error")
                .to_string();
            return Err(match r.get("kind").and_then(J::as_str) {
                Some("value") => PyValueError::new_err(msg),
                Some("crash") => SandboxError::new_err(msg),
                _ => PyRuntimeError::new_err(msg),
            });
        }
        let d = PyDict::new_bound(py);
        for k in [
            "output",
            "result",
            "return_value",
            "stack",
            "steps",
            "halted",
        ] {
            d.set_item(k, json_to_py(py, r.get(k).unwrap_or(&J::Null)))?;
        }
        Ok(d)
    }

    fn worker_path(explicit: Option<String>) -> PyResult<PathBuf> {
        explicit
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("CRUSH_VM_WORKER").map(PathBuf::from))
            .ok_or_else(|| {
                PyValueError::new_err("worker_path (or $CRUSH_VM_WORKER) must name crush-vm-worker")
            })
    }

    fn cfg(
        worker: Option<String>,
        cgroup_parent: Option<String>,
        memory_max: u64,
        pids_max: u64,
        strict: bool,
    ) -> PyResult<Cfg> {
        Ok(Cfg {
            worker: worker_path(worker)?,
            // `Some("")` opts out of cgroup limits explicitly; `None` reads
            // $ZANDBOX_CGROUP_PARENT.
            cgroup_parent: match cgroup_parent {
                Some(p) if p.is_empty() => None,
                Some(p) => Some(PathBuf::from(p)),
                None => std::env::var_os("ZANDBOX_CGROUP_PARENT").map(PathBuf::from),
            },
            memory_max,
            pids_max,
            strict,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn request(
        max_steps: Option<usize>,
        max_output: Option<usize>,
        max_stack: Option<usize>,
        max_call_depth: Option<usize>,
        allowed_caps: Option<Vec<String>>,
        wall_ms: u64,
    ) -> J {
        json!({
            "max_steps": max_steps, "max_output": max_output, "max_stack": max_stack,
            "max_call_depth": max_call_depth, "allowed_caps": allowed_caps, "wall_ms": wall_ms,
        })
    }

    fn fail(e: Fail) -> PyErr {
        SandboxError::new_err(e.to_string())
    }

    /// Run `blob` in a fresh zandbox-contained worker (no host caps).
    #[pyfunction]
    #[pyo3(signature = (blob, max_steps=None, max_output=None, max_stack=None, max_call_depth=None, allowed_caps=None, wall_ms=30000, worker_path=None, cgroup_parent=None, memory_max=1073741824, pids_max=64, strict=true))]
    #[allow(clippy::too_many_arguments)]
    pub fn run_blob_sandboxed<'py>(
        py: Python<'py>,
        blob: &[u8],
        max_steps: Option<usize>,
        max_output: Option<usize>,
        max_stack: Option<usize>,
        max_call_depth: Option<usize>,
        allowed_caps: Option<Vec<String>>,
        wall_ms: u64,
        worker_path: Option<String>,
        cgroup_parent: Option<String>,
        memory_max: u64,
        pids_max: u64,
        strict: bool,
    ) -> PyResult<Bound<'py, PyDict>> {
        let cfg = cfg(worker_path, cgroup_parent, memory_max, pids_max, strict)?;
        let req = request(
            max_steps,
            max_output,
            max_stack,
            max_call_depth,
            allowed_caps,
            wall_ms,
        );
        let blob = blob.to_vec();
        // The GIL is released for the whole child run.
        let r = py
            .allow_threads(move || crate::sandbox::run_once(&cfg, &blob, &req, wall_ms))
            .map_err(fail)?;
        reply_to_py(py, r)
    }

    /// One long-lived sandboxed worker serving many `run` calls.
    #[pyclass]
    pub struct SandboxedWorker {
        inner: Mutex<Worker>,
        max_calls: u64,
    }

    #[pymethods]
    impl SandboxedWorker {
        #[new]
        #[pyo3(signature = (worker_path=None, cgroup_parent=None, memory_max=1073741824, pids_max=64, strict=true, max_calls=1000))]
        fn new(
            worker_path: Option<String>,
            cgroup_parent: Option<String>,
            memory_max: u64,
            pids_max: u64,
            strict: bool,
            max_calls: u64,
        ) -> PyResult<Self> {
            Ok(Self {
                inner: Mutex::new(Worker::new(cfg(
                    worker_path,
                    cgroup_parent,
                    memory_max,
                    pids_max,
                    strict,
                )?)),
                max_calls,
            })
        }

        #[pyo3(signature = (blob, max_steps=None, max_output=None, max_stack=None, max_call_depth=None, allowed_caps=None, wall_ms=30000))]
        #[allow(clippy::too_many_arguments)]
        fn run<'py>(
            &self,
            py: Python<'py>,
            blob: &[u8],
            max_steps: Option<usize>,
            max_output: Option<usize>,
            max_stack: Option<usize>,
            max_call_depth: Option<usize>,
            allowed_caps: Option<Vec<String>>,
            wall_ms: u64,
        ) -> PyResult<Bound<'py, PyDict>> {
            let req = request(
                max_steps,
                max_output,
                max_stack,
                max_call_depth,
                allowed_caps,
                wall_ms,
            );
            let blob = blob.to_vec();
            let max_calls = self.max_calls;
            let r = py
                .allow_threads(|| {
                    let mut w = self.inner.lock().unwrap();
                    let r = w.call(&blob, &req, wall_ms);
                    // Recycle a worker that served enough calls: the next run
                    // starts from a fresh process.
                    if w.calls >= max_calls {
                        w.kill();
                        w.calls = 0;
                    }
                    r
                })
                .map_err(fail)?;
            reply_to_py(py, r)
        }

        fn close(&self, py: Python<'_>) {
            py.allow_threads(|| {
                self.inner.lock().unwrap().kill();
            });
        }

        fn __enter__(slf: Py<Self>) -> Py<Self> {
            slf
        }

        fn __exit__(&self, py: Python<'_>, _a: PyObject, _b: PyObject, _c: PyObject) {
            self.close(py);
        }
    }
}

// The Python module name stays `crush_vm` so `import crush_vm` in
// chroma/tessera keeps working unchanged — the *crate* is `crush-vm-py`, the
// module is not. The Rust fn is deliberately named something else and the
// Python name pinned via `#[pyo3(name = ...)]`: naming the fn `crush_vm` would
// shadow the `crush_vm` crate in this root (E0659 on every `use crush_vm::`).
#[pymodule]
#[pyo3(name = "crush_vm")]
fn crush_vm_module(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(run_blob, m)?)?;
    #[cfg(feature = "sandbox")]
    {
        m.add_function(wrap_pyfunction!(sandboxed::run_blob_sandboxed, m)?)?;
        m.add_class::<sandboxed::SandboxedWorker>()?;
        m.add(
            "SandboxError",
            m.py().get_type_bound::<sandboxed::SandboxError>(),
        )?;
    }
    Ok(())
}
