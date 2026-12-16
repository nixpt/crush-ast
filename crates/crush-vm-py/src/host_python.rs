//! CRUSH-PYHOST prototype: a [`PolyglotExecutor`] that runs `@python` blocks in
//! the interpreter that imported the wheel (in-process), instead of spawning
//! `python3 -c`.
//!
//! **This is NOT a sandbox.** A block runs with the full authority of the host
//! process: `import os; os.system(...)` works, `os._exit()` kills the host, and
//! `max_steps` does not count anything inside a block. The only things that
//! stay Crush-enforced are the `polyglot.python` grant check (before this
//! executor is called) and the declared-output marshaling afterwards. See
//! `docs/research/CRUSH-PYHOST.md` for the full analysis.
//!
//! Protocol notes (all measured, see the doc):
//! * Inputs: the compiler's prologue reads `os.environ[name]`. In-process we
//!   must not mutate the process-global environment, so the executor binds the
//!   decoded inputs straight into the block's globals and replaces the
//!   prologue's first line (keeping line numbers). If the first line is not the
//!   prologue the executor falls back to setting/restoring `os.environ`.
//! * stdout/stderr are captured by swapping `sys.stdout`/`sys.stderr` for
//!   `io.StringIO` for the duration of the block (process-global; documented).
//! * Deadline: a watchdog thread raises `TimeoutError` in the running thread via
//!   `PyThreadState_SetAsyncExc`. It interrupts pure-Python loops only; a block
//!   stuck in C code (`time.sleep`, a numpy kernel, a blocking read) is not
//!   interrupted until it returns, and a block can catch the exception.
use std::os::raw::c_long;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use ::crush_vm::{PolyglotError, PolyglotExecutor, PolyglotRequest};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};

/// Which namespace a block gets.
pub enum Namespace {
    /// A new dict per block: nothing from the host is visible except what the
    /// block imports (and `sys.modules` is shared by the interpreter anyway).
    Fresh,
    /// A shallow copy of a host-supplied dict: the block can READ the host's
    /// names and MUTATE the objects they refer to; rebinding a name inside the
    /// block does not leak back (it lands in the copy).
    SharedCopy(Py<PyDict>),
}

const FILENAME: &str = "<crush @python block>";

pub struct HostPythonExecutor {
    pub namespace: Namespace,
}

fn is_python(lang: &str) -> bool {
    matches!(lang, "python" | "python3" | "py")
}

struct Watchdog {
    state: Arc<(Mutex<bool>, Condvar)>,
    fired: Arc<Mutex<bool>>,
    handle: Option<std::thread::JoinHandle<()>>,
    tid: c_long,
}

impl Watchdog {
    fn start(py: Python<'_>, deadline_ms: u64) -> Self {
        // `threading.get_ident()`: pyo3's abi3 ffi does not bind
        // PyThread_get_thread_ident.
        let tid: c_long = py
            .import("threading")
            .and_then(|t| t.call_method0("get_ident"))
            .and_then(|v| v.extract())
            .unwrap_or(0);
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let fired = Arc::new(Mutex::new(false));
        let (s2, f2) = (state.clone(), fired.clone());
        let handle = std::thread::spawn(move || {
            let (lock, cv) = &*s2;
            let guard = lock.lock().unwrap();
            let (guard, res) = cv
                .wait_timeout_while(guard, Duration::from_millis(deadline_ms), |done| !*done)
                .unwrap();
            if !*guard && res.timed_out() {
                drop(guard);
                Python::with_gil(|py| unsafe {
                    // Re-check under the GIL: the block may have just ended.
                    if !*s2.0.lock().unwrap() {
                        *f2.lock().unwrap() = true;
                        pyo3::ffi::PyThreadState_SetAsyncExc(tid, pyo3::ffi::PyExc_TimeoutError);
                    }
                    let _ = py;
                });
            }
        });
        Watchdog {
            state,
            fired,
            handle: Some(handle),
            tid,
        }
    }

    /// Stop the watchdog; returns true when it had fired. Must be called with
    /// the GIL held (it is: we are inside `with_gil`) but the join must not
    /// wait on the GIL, so release it while joining.
    fn finish(mut self, py: Python<'_>) -> bool {
        {
            let (lock, cv) = &*self.state;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let handle = self.handle.take();
        py.allow_threads(|| {
            if let Some(h) = handle {
                let _ = h.join();
            }
        });
        // Clear any exception that was posted but not yet delivered.
        unsafe {
            pyo3::ffi::PyThreadState_SetAsyncExc(self.tid, std::ptr::null_mut());
        }
        *self.fired.lock().unwrap()
    }
}

fn format_exc(py: Python<'_>, err: &PyErr) -> String {
    let fallback = || err.to_string();
    let Ok(tb) = py.import("traceback") else {
        return fallback();
    };
    let value = err.value(py);
    match tb.call_method1("format_exception", (value,)) {
        Ok(lines) => lines
            .extract::<Vec<String>>()
            .map(|v| v.concat())
            .unwrap_or_else(|_| fallback()),
        Err(_) => fallback(),
    }
}

impl PolyglotExecutor for HostPythonExecutor {
    fn execute(&self, req: &PolyglotRequest<'_>) -> Result<String, PolyglotError> {
        if !is_python(req.lang) {
            return Err(PolyglotError::Failed(format!(
                "the host-Python executor only runs python blocks, not {}",
                req.lang
            )));
        }
        Python::with_gil(|py| self.run(py, req))
    }
}

impl HostPythonExecutor {
    fn run(&self, py: Python<'_>, req: &PolyglotRequest<'_>) -> Result<String, PolyglotError> {
        let fail = |e: PyErr| PolyglotError::Failed(format!("host-python setup: {e}"));
        let builtins = py.import("builtins").map_err(fail)?;
        let json = py.import("json").map_err(fail)?;
        let sys = py.import("sys").map_err(fail)?;
        let io = py.import("io").map_err(fail)?;
        let os = py.import("os").map_err(fail)?;

        let globals: Bound<'_, PyDict> = match &self.namespace {
            Namespace::Fresh => PyDict::new(py),
            Namespace::SharedCopy(d) => d.bind(py).copy().map_err(fail)?,
        };
        globals.set_item("__builtins__", &builtins).map_err(fail)?;
        globals
            .set_item("__name__", "__crush_polyglot__")
            .map_err(fail)?;

        // Inputs. Direct binding when the first line is the known prologue.
        const PROLOGUE_HEAD: &str = "import json as __crush_json";
        let (first, rest) = req.code.split_once('\n').unwrap_or((req.code, ""));
        let direct = first.starts_with(PROLOGUE_HEAD);
        let mut env_restore: Vec<(String, Option<String>)> = Vec::new();
        let code: String = if direct {
            for (name, value) in req.vars {
                let decoded = json
                    .call_method1("loads", (value.as_str(),))
                    .map_err(fail)?;
                globals.set_item(name, decoded).map_err(fail)?;
            }
            format!("{PROLOGUE_HEAD}\n{rest}")
        } else {
            // Fallback: process-global env, restored afterwards.
            let environ = os.getattr("environ").map_err(fail)?;
            for (name, value) in req.vars {
                let old = environ
                    .call_method1("get", (name.as_str(),))
                    .ok()
                    .and_then(|o| o.extract::<String>().ok());
                env_restore.push((name.clone(), old));
                environ.set_item(name, value).map_err(fail)?;
            }
            req.code.to_string()
        };

        let compiled = builtins
            .call_method1("compile", (code.as_str(), FILENAME, "exec"))
            .map_err(|e| PolyglotError::Guest(format_exc(py, &e)))?;

        // So tracebacks show the source line like `python3 -c` does.
        let linecache = py.import("linecache").map_err(fail)?;
        if let Ok(cache) = linecache.getattr("cache") {
            let lines: Vec<String> = code.split_inclusive('\n').map(str::to_string).collect();
            let _ = cache.set_item(FILENAME, (code.len(), py.None(), lines, FILENAME));
        }

        // Capture stdout/stderr.
        let out = io.call_method0("StringIO").map_err(fail)?;
        let err_buf = io.call_method0("StringIO").map_err(fail)?;
        let (old_out, old_err) = (
            sys.getattr("stdout").map_err(fail)?,
            sys.getattr("stderr").map_err(fail)?,
        );
        sys.setattr("stdout", &out).map_err(fail)?;
        sys.setattr("stderr", &err_buf).map_err(fail)?;

        let dog = Watchdog::start(py, req.deadline_ms);
        let result = builtins.call_method1("exec", (compiled, &globals));
        let timed_out = dog.finish(py);

        // Format before the linecache entry goes away (the traceback needs it).
        let formatted = result.as_ref().err().map(|e| format_exc(py, e));
        if let Ok(cache) = linecache.getattr("cache") {
            let _ = cache.call_method1("pop", (FILENAME, py.None()));
        }
        let _ = sys.setattr("stdout", old_out);
        let _ = sys.setattr("stderr", old_err);
        if !env_restore.is_empty() {
            if let Ok(environ) = os.getattr("environ") {
                for (name, old) in env_restore {
                    match old {
                        Some(v) => {
                            let _ = environ.set_item(name, v);
                        }
                        None => {
                            let _ = environ.call_method1("pop", (name, py.None()));
                        }
                    }
                }
            }
        }

        let stdout: String = out
            .call_method0("getvalue")
            .and_then(|v| v.extract())
            .unwrap_or_default();
        let stderr: String = err_buf
            .call_method0("getvalue")
            .and_then(|v| v.extract())
            .unwrap_or_default();

        if timed_out {
            return Err(PolyglotError::Timeout);
        }
        match result {
            Ok(_) => Ok(stdout),
            Err(e) if e.is_instance_of::<pyo3::exceptions::PySystemExit>(py) => {
                // Mirror the subprocess semantics: exit 0/None is a normal end,
                // anything else is a guest failure whose message is stderr.
                let code = e.value(py).getattr("code").ok();
                let ok = match &code {
                    None => true,
                    Some(c) => c.is_none() || c.extract::<i64>().map(|n| n == 0).unwrap_or(false),
                };
                if ok {
                    Ok(stdout)
                } else {
                    let msg = if stderr.trim().is_empty() {
                        format!(
                            "exit status {}",
                            code.map(|c| c.to_string()).unwrap_or_default()
                        )
                    } else {
                        stderr
                    };
                    Err(PolyglotError::Guest(msg))
                }
            }
            Err(e) => {
                let mut msg = stderr;
                msg.push_str(&formatted.unwrap_or_else(|| e.to_string()));
                Err(PolyglotError::Guest(msg))
            }
        }
    }
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn f<T: Send + Sync>() {}
    f::<HostPythonExecutor>();
    let _ = PyString::new;
}
