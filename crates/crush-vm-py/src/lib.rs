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
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyTuple};
use std::sync::Arc;

mod host_python;
use host_python::{HostPythonExecutor, Namespace};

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
#[pyo3(signature = (blob, max_steps=None, max_output=None, max_stack=None, max_call_depth=None, host_caps=None, allowed_caps=None, polyglot_python=None, host_globals=None, max_wall_time_ms=None))]
fn run_blob<'py>(
    py: Python<'py>,
    blob: &[u8],
    max_steps: Option<usize>,
    max_output: Option<usize>,
    max_stack: Option<usize>,
    max_call_depth: Option<usize>,
    host_caps: Option<Bound<'py, PyDict>>,
    allowed_caps: Option<Vec<String>>,
    polyglot_python: Option<&str>,
    host_globals: Option<Bound<'py, PyDict>>,
    max_wall_time_ms: Option<u64>,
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
    if let Some(w) = max_wall_time_ms {
        q.max_wall_time_ms = w;
    }
    q.allowed_caps = allowed_caps;

    let mut hc = HostCaps::new();
    apply_polyglot_python(&mut hc, polyglot_python, host_globals.as_ref(), &q)?;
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


/// The polyglot knob shared by `run_blob` and `run_capsule` (CRUSH-PYHOST).
///
/// * `None`: no grant, `@python` is refused (the wheel's existing behaviour).
/// * `"subprocess"`: grant `polyglot.python`, run it in `python3 -c`.
/// * `"host"`: grant `polyglot.python`, run it IN-PROCESS in the interpreter
///   that imported the wheel, fresh namespace per block. NOT a sandbox.
/// * `"host-shared"`: as `"host"`, but each block starts from a shallow copy of
///   `host_globals`. Needs `host_globals` AND the exact entry
///   `polyglot.python.host` in `allowed_caps` (a second, explicit key; the
///   compiler never emits it, so a program cannot ask for it).
fn apply_polyglot_python(
    hc: &mut HostCaps,
    mode: Option<&str>,
    host_globals: Option<&Bound<'_, PyDict>>,
    q: &Quotas,
) -> PyResult<()> {
    let Some(mode) = mode else {
        if host_globals.is_some() {
            return Err(PyValueError::new_err("host_globals needs polyglot_python=\"host-shared\""));
        }
        return Ok(());
    };
    match mode {
        "subprocess" => {
            if host_globals.is_some() {
                return Err(PyValueError::new_err("host_globals needs polyglot_python=\"host-shared\""));
            }
            hc.grant_polyglot(&["python"]);
        }
        "host" => {
            if host_globals.is_some() {
                return Err(PyValueError::new_err("host_globals needs polyglot_python=\"host-shared\""));
            }
            hc.grant_polyglot(&["python"]);
            hc.set_polyglot_executor(Arc::new(HostPythonExecutor { namespace: Namespace::Fresh }));
        }
        "host-shared" => {
            let dict = host_globals.ok_or_else(|| {
                PyValueError::new_err("polyglot_python=\"host-shared\" needs host_globals")
            })?;
            let explicit = q
                .allowed_caps
                .as_ref()
                .is_some_and(|l| l.iter().any(|e| e == "polyglot.python.host"));
            if !explicit {
                return Err(PyValueError::new_err(
                    "host-shared needs the exact entry \"polyglot.python.host\" in allowed_caps",
                ));
            }
            hc.grant_polyglot(&["python"]);
            hc.set_polyglot_executor(Arc::new(HostPythonExecutor {
                namespace: Namespace::SharedCopy(dict.clone().unbind()),
            }));
        }
        other => {
            return Err(PyValueError::new_err(format!(
                "polyglot_python must be None, \"subprocess\", \"host\" or \"host-shared\", got {other:?}"
            )));
        }
    }
    Ok(())
}

fn result_dict<'py>(py: Python<'py>, res: &::crush_vm::vm::VmResult) -> PyResult<Bound<'py, PyDict>> {
    let stack: Vec<PyObject> = res.stack.iter().map(|v| value_to_py(py, v)).collect();
    let d = PyDict::new_bound(py);
    d.set_item("output", &res.output)?;
    d.set_item("result", res.stack.last().map(|v| value_to_py(py, v)))?;
    d.set_item("return_value", res.return_value.as_ref().map(|v| value_to_py(py, v)))?;
    d.set_item("stack", stack)?;
    d.set_item("steps", res.steps)?;
    d.set_item("halted", res.halted)?;
    d.set_item("exit_code", py.None())?;
    Ok(d)
}

/// Compile Crush SOURCE (a string, no imports) to a CVM1 blob. `polyglot_lower`
/// lowers `@python` blocks inline instead of leaving them as `exec_lang`.
#[pyfunction]
#[pyo3(signature = (source, polyglot_lower=false))]
fn compile_source<'py>(py: Python<'py>, source: &str, polyglot_lower: bool) -> PyResult<Bound<'py, PyBytes>> {
    let mut opts = ::crush_lang_sdk::compile::CompileOptions::default();
    if polyglot_lower {
        opts.polyglot = ::crush_lang_sdk::compile::PolyglotMode::Lower;
    }
    let program = ::crush_lang_sdk::compile::compile_crush_source_with(source, &opts)
        .map_err(|e| PyValueError::new_err(format!("compile error: {e:#}")))?;
    Ok(PyBytes::new_bound(py, &program.to_blob()))
}

/// CRUSH-PYHOST stage 2: compile source in a WALKED language (`"rust"`/`"rs"`,
/// `"python"`/`"py"`) to a CVM1 blob through the in-process walker adapters
/// (syn / rustpython-parser -> CAST -> CASM -> CVM1). No subprocess, no rustc,
/// no interpreter: the result runs inside the VM under its caps and quotas.
#[pyfunction]
fn compile_walked<'py>(py: Python<'py>, language: &str, source: &str) -> PyResult<Bound<'py, PyBytes>> {
    let program = ::crush_lang_sdk::compile::compile_source(language, source)
        .map_err(|e| PyValueError::new_err(format!("compile error: {e:#}")))?;
    Ok(PyBytes::new_bound(py, &program.to_blob()))
}

/// Compile a `.crush` FILE, resolving its imports against the file's own
/// directory and `lib_paths` (each `-L DIR`). `CRUSH_PATH` is deliberately NOT
/// consulted: import resolution comes from the caller, not the environment.
#[pyfunction]
#[pyo3(signature = (path, lib_paths=None))]
fn compile_file<'py>(py: Python<'py>, path: &str, lib_paths: Option<Vec<String>>) -> PyResult<Bound<'py, PyBytes>> {
    let imports = ::crush_frontend::import_system::ImportOptions::new(
        lib_paths.unwrap_or_default().into_iter().map(std::path::PathBuf::from),
    );
    let program = ::crush_lang_sdk::compile::compile_crush_file(
        std::path::Path::new(path),
        &imports,
        &::crush_lang_sdk::compile::CompileOptions::default(),
    )
    .map_err(|e| PyValueError::new_err(format!("compile error: {e:#}")))?;
    Ok(PyBytes::new_bound(py, &program.to_blob()))
}

/// `(declared, used)`: the manifest's declared permissions, and the caps the
/// bytecode can actually request (`capabilities_used`, entry-reachable).
#[pyfunction]
fn blob_caps(blob: &[u8]) -> PyResult<(Vec<String>, Vec<String>)> {
    let program = Program::from_blob(blob)
        .map_err(|e| PyValueError::new_err(format!("CVM1 load error: {e:?}")))?;
    let used = ::crush_vm::capabilities_used(&program)
        .map_err(|e| PyValueError::new_err(format!("capability inference: {e}")))?;
    Ok((program.manifest.permissions.clone(), used.into_iter().collect()))
}

/// Run a compiled capsule under an explicit grant list, with the SDK's real
/// host caps (`sys.args`, `sys.exit`, and a read-only filesystem rooted at
/// `fs_root` when `grants` ask for `fs.*` caps). `grants` becomes
/// `Quotas::allowed_caps`; the SDK's pre-flight refuses the run (ValueError)
/// when the program can request a cap that is not granted. `sys.exit(n)`
/// returns normally with `exit_code=n`.
#[pyfunction]
#[pyo3(signature = (blob, grants, args=None, fs_root=None, polyglot_python=None, host_globals=None, max_steps=None, max_output=None, max_stack=None, max_call_depth=None, max_wall_time_ms=None))]
fn run_capsule<'py>(
    py: Python<'py>,
    blob: &[u8],
    grants: Vec<String>,
    args: Option<Vec<String>>,
    fs_root: Option<String>,
    polyglot_python: Option<&str>,
    host_globals: Option<Bound<'py, PyDict>>,
    max_steps: Option<usize>,
    max_output: Option<usize>,
    max_stack: Option<usize>,
    max_call_depth: Option<usize>,
    max_wall_time_ms: Option<u64>,
) -> PyResult<Bound<'py, PyDict>> {
    let program = Program::from_blob(blob)
        .map_err(|e| PyValueError::new_err(format!("CVM1 load error: {e:?}")))?;
    let mut q = Quotas::default();
    if let Some(v) = max_steps { q.max_steps = v; }
    if let Some(v) = max_output { q.max_output = v; }
    if let Some(v) = max_stack { q.max_stack = v; }
    if let Some(v) = max_call_depth { q.max_call_depth = v; }
    if let Some(v) = max_wall_time_ms { q.max_wall_time_ms = v; }
    // allowed = the capsule's declared grants + the ambient caps (pure stdlib,
    // portable built-ins, `always`): a zero-cap capsule still needs str.* etc.
    let mut allowed = grants.clone();
    allowed.extend(
        ::crush_lang_sdk::effects::catalog()
            .into_iter()
            .filter(|c| c.is_ambient())
            .map(|c| c.name),
    );
    if polyglot_python == Some("host-shared") {
        // The explicit second key is the embedder's to give, via `grants`.
        allowed.retain(|a| a != "polyglot.python.host" || grants.iter().any(|g| g == a));
    }
    q.allowed_caps = Some(allowed);

    let fs_grants: Vec<String> = grants.iter().filter(|g| g.starts_with("fs")).cloned().collect();
    let mut builder = ::crush_lang_sdk::host_caps::HostCapsBuilder::new()
        .args(args.unwrap_or_default())
        .stdlib(true); // pure computation caps: no authority
    if !fs_grants.is_empty() {
        builder = builder.fs_caps(fs_grants).fs_root(fs_root.unwrap_or_else(|| ".".into()));
    }
    let mut hc = builder.build();
    apply_polyglot_python(&mut hc, polyglot_python, host_globals.as_ref(), &q)?;

    let rt = ::crush_lang_sdk::Runtime::with_quotas(q).with_host_caps(hc);
    let missing = rt
        .missing_grants(&program)
        .map_err(|e| PyValueError::new_err(format!("{e:#}")))?;
    if !missing.is_empty() {
        let names: Vec<String> = missing.iter().map(|m| m.capability.clone()).collect();
        return Err(PyValueError::new_err(format!(
            "not granted: the program can request {}",
            names.join(", ")
        )));
    }
    // Static check: everything the bytecode can request must be covered by a
    // declared grant or be ambient (what `crush-pkg check` does for capsule.toml).
    let used = ::crush_lang_sdk::effects::used_by(&program)
        .map_err(|e| PyValueError::new_err(format!("{e:#}")))?;
    let uncovered = ::crush_lang_sdk::effects::undeclared(&used, &grants);
    if !uncovered.is_empty() {
        return Err(PyValueError::new_err(format!(
            "not declared: the program can request {} but the grants are {:?}",
            uncovered.join(", "),
            grants
        )));
    }
    // Streaming, so what the program printed before a `sys.exit` or a trap is
    // not lost (the non-streaming `run` drops it).
    let (mut out, mut err) = (String::new(), String::new());
    let res = rt.run_streaming_split(
        &program,
        &mut |p: &str| out.push_str(p),
        &mut |p: &str| err.push_str(p),
    );
    match res {
        Ok(res) => {
            let d = result_dict(py, &res)?;
            d.set_item("output", out)?;
            d.set_item("stderr", err)?;
            Ok(d)
        }
        Err(::crush_lang_sdk::RuntimeError::Vm(::crush_vm::VmError::Exit(code))) => {
            let d = PyDict::new_bound(py);
            d.set_item("output", out)?;
            d.set_item("stderr", err)?;
            d.set_item("exit_code", code)?;
            d.set_item("halted", true)?;
            Ok(d)
        }
        Err(e) => Err(PyRuntimeError::new_err(format!("CVM1 trap: {e:?} (output so far: {out:?})"))),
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
    m.add_function(wrap_pyfunction!(compile_source, m)?)?;
    m.add_function(wrap_pyfunction!(compile_file, m)?)?;
    m.add_function(wrap_pyfunction!(compile_walked, m)?)?;
    m.add_function(wrap_pyfunction!(blob_caps, m)?)?;
    m.add_function(wrap_pyfunction!(run_capsule, m)?)?;
    Ok(())
}
