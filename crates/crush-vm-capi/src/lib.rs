//! C API shared library for embedding the CrushVM in C/C++ programs.
//!
//! This crate is built as a `cdylib` (`libcrush_vm_capi.so`) so that the
//! main `crush-vm` crate can remain a plain `lib`, avoiding duplicate
//! compilation of `casm` in workspace builds.
//!
//! Follows the exosphere `crush-abi-c` pattern:
//! - Opaque handle types
//! - Integer error codes (0 = success)
//! - `extern "C"` + `#[no_mangle]` for all entry points
//!
//! Generate the C header via cbindgen or use the handwritten `crush_vm.h`.

use std::cell::RefCell;
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard};

/// Process-wide output of finished runs.
static OUTPUT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Lock `OUTPUT`, recovering from poisoning (a panic elsewhere must not make
/// every later call fail).
fn output() -> MutexGuard<'static, Vec<String>> {
    OUTPUT.lock().unwrap_or_else(|e| e.into_inner())
}

/// Per-thread error state: the last error and the NUL-terminated buffer
/// handed out by `crush_vm_last_error`.
struct ErrorState {
    last_error: Option<String>,
    buf: Vec<u8>,
}

thread_local! {
    static ERROR: RefCell<ErrorState> = const {
        RefCell::new(ErrorState { last_error: None, buf: Vec::new() })
    };
}

fn set_error(msg: impl Into<String>) {
    let msg = msg.into();
    // `try_with`: during thread teardown the slot may be gone; dropping the
    // message there is better than panicking at the C boundary.
    let _ = ERROR.try_with(|e| e.borrow_mut().last_error = Some(msg));
}

fn clear_error() {
    let _ = ERROR.try_with(|e| e.borrow_mut().last_error = None);
}

/// Run `body` so that a panic never unwinds into the C caller: it becomes
/// `on_panic` with "internal panic" in this thread's last error.
fn guard<T>(on_panic: T, body: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(v) => v,
        Err(_) => {
            set_error("internal panic");
            on_panic
        }
    }
}

// Test-only fault injection: when set on the calling thread, the run path panics.
#[cfg(test)]
thread_local! {
    static INJECT_PANIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Initialize the CrushVM runtime. Call once before any other function.
/// Returns 0 on success.
#[unsafe(no_mangle)]
pub extern "C" fn crush_vm_init() -> i32 {
    guard(-1, || {
        output().clear();
        clear_error();
        0
    })
}

/// Load and execute a CASM JSON program.
///
/// `casm_json` must be a valid null-terminated UTF-8 C string containing
/// a CASM JSON program.
///
/// Returns 0 on success, -1 on parse error, -2 on execution error.
///
/// # Safety
///
/// `casm_json` must point to a null-terminated C string that stays valid for
/// the duration of the call, or be null (which is rejected with `-1`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crush_vm_run_casm(casm_json: *const c_char) -> i32 {
    guard(-2, || {
        if casm_json.is_null() {
            set_error("null pointer passed to crush_vm_run_casm");
            return -1;
        }

        let c_str = unsafe { CStr::from_ptr(casm_json) };
        let json_str = match c_str.to_str() {
            Ok(s) => s,
            Err(e) => {
                set_error(format!("Invalid UTF-8: {}", e));
                return -1;
            }
        };

        let program: casm::Program = match serde_json::from_str(json_str) {
            Ok(p) => p,
            Err(e) => {
                set_error(format!("CASM parse error: {}", e));
                return -1;
            }
        };

        match run_casm_program(&program) {
            Ok(rendered) => {
                clear_error();
                output().push(rendered);
                0
            }
            Err(msg) => {
                set_error(msg);
                -2
            }
        }
    })
}

/// A stdout `io.print` capability for the C API (the bare FastVM has none), so
/// `cap_call io.print` in an embedded program actually prints.
#[derive(Debug)]
struct StdoutPrintCap;

impl crush_vm::fastvm::Capability for StdoutPrintCap {
    fn name(&self) -> &str {
        "io.print"
    }
    fn call(
        &self,
        arena: &mut crush_vm::memory::Arena,
        args: Vec<crush_vm::value::RuntimeValue>,
        _hal: std::sync::Arc<dyn crush_vm::fastvm::Hal>,
    ) -> anyhow::Result<crush_vm::value::RuntimeValue> {
        let parts: Vec<String> = args
            .iter()
            .map(|v| crush_vm::io_print::runtime_value_to_text(v, arena))
            .collect();
        print!("{}", crush_vm::io_print::format_io_print_line(&parts));
        Ok(crush_vm::value::RuntimeValue::Null)
    }
}

/// Run `program` on the FastVM with an `io.print` capability, returning the
/// finished value's text.
///
/// Only a run that *finished* is success. A runtime error, an exhausted budget,
/// or a host request the C API cannot service is an error (CRUSH-205) — before,
/// any `Ok(..)` was reported as success, so a program that raised a runtime
/// error returned 0 and `last_error` stayed null.
fn run_casm_program(program: &casm::Program) -> Result<String, String> {
    use crush_vm::fastvm::{Capability, FastYield};
    let caps: Vec<std::sync::Arc<dyn Capability>> = vec![std::sync::Arc::new(StdoutPrintCap)];
    match crush_vm::vm::run_fastvm_with_caps(program, caps) {
        Ok(FastYield::Finished(v)) => Ok(format!("{v:?}")),
        Ok(FastYield::Value(v)) => Ok(format!("{v:?}")),
        Ok(FastYield::Error(e)) => Err(format!("VM execution error: {e:?}")),
        Ok(other) => Err(format!("VM did not complete: {other:?}")),
        Err(e) => Err(format!("VM execution error: {e:?}")),
    }
}

/// Assemble a CASM text source (`.casm` text format) and execute it.
///
/// Returns 0 on success, -1 on assembly error, -2 on execution error.
///
/// # Safety
///
/// `asm_source` must point to a null-terminated C string that stays valid for
/// the duration of the call, or be null (which is rejected with `-1`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crush_vm_run_asm(asm_source: *const c_char) -> i32 {
    guard(-2, || {
        if asm_source.is_null() {
            set_error("null pointer passed to crush_vm_run_asm");
            return -1;
        }

        let c_str = unsafe { CStr::from_ptr(asm_source) };
        let source = match c_str.to_str() {
            Ok(s) => s,
            Err(e) => {
                set_error(format!("Invalid UTF-8: {}", e));
                return -1;
            }
        };

        let program = match crush_vm::assemble(source, None, None) {
            Ok(p) => p,
            Err(e) => {
                set_error(format!("Assembly error: {}", e));
                return -1;
            }
        };

        let quotas = crush_vm::vm::Quotas::default();

        #[cfg(test)]
        if INJECT_PANIC.with(|p| p.get()) {
            panic!("injected panic in the run path");
        }

        match crush_vm::vm::run(&program, &quotas) {
            Ok(result) => {
                clear_error();
                output().push(format!("{:?}", result));
                0
            }
            Err(e) => {
                set_error(format!("VM execution error: {}", e));
                -2
            }
        }
    })
}

/// Get the calling thread's last error message. Returns a pointer to a
/// null-terminated string, or null if no error occurred on this thread.
///
/// The error state is per-thread: a thread never sees another thread's
/// errors, and the pointer stays valid until the *same thread's* next call
/// into this API (other threads' calls do not invalidate it).
///
/// The caller must NOT free this pointer.
#[unsafe(no_mangle)]
pub extern "C" fn crush_vm_last_error() -> *const c_char {
    guard(std::ptr::null(), || {
        ERROR.with(|e| {
            let mut st = e.borrow_mut();
            match st.last_error.clone() {
                Some(err) => {
                    st.buf.clear();
                    st.buf.extend_from_slice(err.as_bytes());
                    st.buf.push(0); // null terminator
                    st.buf.as_ptr() as *const c_char
                }
                None => std::ptr::null(),
            }
        })
    })
}

/// Get the CrushVM library version string.
#[unsafe(no_mangle)]
pub extern "C" fn crush_vm_version() -> *const c_char {
    guard(std::ptr::null(), || {
        concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn err_text() -> Option<String> {
        let p = crush_vm_last_error();
        if p.is_null() {
            None
        } else {
            Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
        }
    }

    #[test]
    fn last_error_is_per_thread() {
        let (to_b, from_a) = std::sync::mpsc::channel::<()>();
        let (to_a, from_b) = std::sync::mpsc::channel::<()>();

        let a = std::thread::spawn(move || {
            let bad = CString::new("not valid casm json").unwrap();
            assert_eq!(unsafe { crush_vm_run_casm(bad.as_ptr()) }, -1);
            let p = crush_vm_last_error();
            let before = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
            assert!(before.starts_with("CASM parse error"), "{before}");
            // Let B fail with a much longer error and fetch it, then re-read
            // our own pointer: it must be intact and still our error.
            to_b.send(()).unwrap();
            from_b.recv().unwrap();
            let after = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
            assert_eq!(before, after);
            assert_eq!(err_text().as_deref(), Some(before.as_str()));
        });

        let b = std::thread::spawn(move || {
            from_a.recv().unwrap();
            // B has no error of its own yet, even though A has one.
            assert!(err_text().is_none(), "thread saw another thread's error");
            let long = CString::new(format!("{{\"x\": \"{}\"", "y".repeat(4000))).unwrap();
            assert_eq!(unsafe { crush_vm_run_casm(long.as_ptr()) }, -1);
            let e = err_text().unwrap();
            assert!(e.starts_with("CASM parse error"), "{e}");
            to_a.send(()).unwrap();
        });

        a.join().unwrap();
        b.join().unwrap();
    }

    #[test]
    fn panic_in_run_path_is_an_error_not_an_abort() {
        let src = CString::new("PUSH 42\nHALT").unwrap();
        assert_eq!(crush_vm_init(), 0);
        INJECT_PANIC.with(|p| p.set(true));
        let rc = unsafe { crush_vm_run_asm(src.as_ptr()) };
        INJECT_PANIC.with(|p| p.set(false));
        assert_eq!(rc, -2);
        assert_eq!(err_text().as_deref(), Some("internal panic"));
        // The API still works afterwards.
        assert_eq!(unsafe { crush_vm_run_asm(src.as_ptr()) }, 0);
        assert!(err_text().is_none());
    }
}
