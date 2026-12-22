//! End-to-end differential tests for AOT Rust and AOT C backends.
//!
//! Generated AOT code calls `std::process::exit(1)` on arithmetic errors, so each AOT
//! program is compiled to a shared library and executed in a subprocess via the
//! `crush-aot-runner` helper binary. The harness then compares the outcome class
//! (success vs rejection) and the returned scalar against the interpreter, portable
//! VM, and FastVM backends.

use crush_aot::AotCompiler;
use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome};
use crush_vm::fastvm::{FastYield, Hal};
use crush_vm::value::RuntimeValue;
use std::panic;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

/// Locate the helper binary that loads a `.so` and prints the result.
fn aot_runner_path() -> PathBuf {
    // When running under `cargo test` for the crush-aot package, Cargo sets this
    // environment variable to the built `crush-aot-runner` executable.
    PathBuf::from(env!("CARGO_BIN_EXE_crush-aot-runner"))
}

/// Run an AOT-compiled shared library in a subprocess and normalize the result.
fn run_aot_subprocess(so_path: &std::path::Path) -> FastOutcome {
    let output = match Command::new(aot_runner_path()).arg(so_path).output() {
        Ok(o) => o,
        Err(e) => {
            return FastOutcome::Err(format!("failed to spawn crush-aot-runner: {e}"));
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if !output.status.success() {
        return FastOutcome::Err(format!(
            "AOT subprocess exited with code {:?}: {stderr}",
            output.status.code()
        ));
    }

    match DiffReport::parse_aot_stdout(&stdout) {
        Some(v) => FastOutcome::Finished(Some(v)),
        None => FastOutcome::Err(format!("unparseable AOT runner stdout: {stdout:?}")),
    }
}

/// Compile `source` with the AOT Rust backend and return the normalized outcome.
fn aot_rust_outcome(source: &str) -> FastOutcome {
    let compiler = AotCompiler::new();
    let program = match crush_frontend::compile_crush_source(source) {
        Ok(p) => p,
        Err(e) => return FastOutcome::Err(format!("frontend: {e}")),
    };
    let so_path = match compiler.compile_casm(&program, "diff_rust") {
        Ok(p) => p,
        Err(e) => return FastOutcome::Err(format!("compile failed: {e}")),
    };
    run_aot_subprocess(&so_path)
}

/// Compile `source` with the AOT C backend and return the normalized outcome.
fn aot_c_outcome(source: &str, cc: &str) -> FastOutcome {
    let compiler = AotCompiler::new();
    let program = match crush_frontend::compile_crush_source(source) {
        Ok(p) => p,
        Err(e) => return FastOutcome::Err(format!("frontend: {e}")),
    };
    let so_path = match compiler.compile_c(&program, "diff_c", cc) {
        Ok(p) => p,
        Err(e) => return FastOutcome::Err(format!("compile failed: {e}")),
    };
    run_aot_subprocess(&so_path)
}

/// Compile `source` through the Crush frontend, lower to a LoweredProgram,
/// and execute via the JIT engine. Returns the normalized outcome.
fn jit_outcome(source: &str) -> FastOutcome {
    let casm = match crush_frontend::compile_crush_source(source) {
        Ok(p) => p,
        Err(e) => return FastOutcome::Err(format!("frontend: {e}")),
    };
    let lowered = match crush_vm::fastvm::lower_program(&casm) {
        Ok(lp) => lp,
        Err(e) => return FastOutcome::Err(format!("lower_program: {e}")),
    };
    // JitEngine::new() takes no program — it compiles on demand in run_with_ctx.
    let engine = match crush_jit::JitEngine::new() {
        Ok(e) => e,
        Err(e) => return FastOutcome::Err(format!("JitEngine::new: {e}")),
    };
    // Wrap JIT execution in catch_unwind. The JIT may panic (e.g. cranelift
    // assertion failures, null-pointer dereferences caught by Rust) for
    // unsupported operations. Note: catch_unwind does NOT catch SIGILL from
    // invalid JIT-generated machine code — those would still crash the
    // process. Treat panics as Err outcomes.
    let run_result = panic::catch_unwind(panic::AssertUnwindSafe(|| engine.run(&lowered)));
    match run_result {
        Ok(Ok(FastYield::Finished(v))) => FastOutcome::Finished(v.as_ref().map(Norm::from_rtv)),
        Ok(Ok(FastYield::Yielded)) => FastOutcome::Yielded,
        Ok(Ok(FastYield::BudgetExhausted)) => FastOutcome::BudgetExhausted,
        Ok(Ok(FastYield::Value(v))) => FastOutcome::Finished(Some(Norm::from_rtv(&v))),
        Ok(Ok(FastYield::Error(e))) => FastOutcome::Err(format!("{e:?}")),
        Ok(Ok(FastYield::Request(_))) => {
            FastOutcome::Err("host-request (unserviced by harness)".into())
        }
        Ok(Err(e)) => FastOutcome::Err(format!("JIT: {e}")),
        Err(panic_info) => {
            let msg = if let Some(s) = panic_info.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = panic_info.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown JIT panic".to_string()
            };
            FastOutcome::Err(format!("JIT panic: {msg}"))
        }
    }
}

/// Resolve the jit-runner binary path via Cargo's build-time env var.
/// The [[bin]] entry in crush-aot/Cargo.toml ensures the binary is built
/// alongside the test suite, making `CARGO_BIN_EXE_jit-runner` available.
fn jit_runner_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_jit-runner"))
}

/// The jit-runner binary is a [[bin]] of crush-aot, so Cargo builds it
/// automatically. This function exists as a thin validity check — if the
/// binary somehow doesn't exist at test time (e.g. stale build cache),
/// return None to gracefully skip JIT comparisons rather than panicking.
fn ensure_jit_runner() -> Option<PathBuf> {
    let path = jit_runner_path();
    if path.exists() {
        Some(path)
    } else {
        eprintln!(
            "warning: jit-runner binary not found at {} — skipping JIT comparisons",
            path.display()
        );
        None
    }
}

/// Compile `source` through the Crush frontend, lower to a LoweredProgram,
/// serialize to JSON, and execute via the `jit-runner` subprocess binary.
/// This is the safe variant of `jit_outcome` — it catches SIGILL (invalid
/// JIT code) as a subprocess crash, not a test-suite crash.
fn jit_outcome_via_subprocess(source: &str) -> FastOutcome {
    let casm = match crush_frontend::compile_crush_source(source) {
        Ok(p) => p,
        Err(e) => return FastOutcome::Err(format!("frontend: {e}")),
    };
    let lowered = match crush_vm::fastvm::lower_program(&casm) {
        Ok(lp) => lp,
        Err(e) => return FastOutcome::Err(format!("lower_program: {e}")),
    };
    // Serialize the LoweredProgram to JSON for the subprocess.
    let json = match serde_json::to_string(&lowered) {
        Ok(j) => j,
        Err(e) => return FastOutcome::Err(format!("serialize LoweredProgram: {e}")),
    };

    // Write to a temp file — unique per call, not just per process: the
    // tests run in parallel threads, and a shared `crush_jit_test_<pid>.json`
    // let one test's JIT run read another test's program (the "JIT
    // divergence" warnings on `return -5` / `1 == 1` were that, not the JIT).
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp = std::env::temp_dir();
    tmp.push(format!("crush_jit_test_{}_{n}.json", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, &json) {
        return FastOutcome::Err(format!("write temp file: {e}"));
    }

    // Locate (or build) the jit-runner binary.
    let runner_path = match ensure_jit_runner() {
        Some(p) => p,
        None => return FastOutcome::Err("jit-runner binary not found and build failed".into()),
    };

    // Run the jit-runner subprocess.
    let output = match Command::new(runner_path).arg(&tmp).output() {
        Ok(o) => o,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return FastOutcome::Err(format!("failed to spawn jit-runner: {e}"));
        }
    };

    // Clean up temp file.
    let _ = std::fs::remove_file(&tmp);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    if !output.status.success() {
        return FastOutcome::Err(format!(
            "JIT subprocess exited with code {:?}: {stderr}",
            output.status.code()
        ));
    }

    match DiffReport::parse_aot_stdout(&stdout) {
        Some(v) => FastOutcome::Finished(Some(v)),
        None => FastOutcome::Err(format!("unparseable jit-runner stdout: {stdout:?}")),
    }
}

/// Return true if the given C compiler is available on PATH.
fn cc_available(cc: &str) -> bool {
    Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Pick an available C compiler, preferring gcc then clang.
fn pick_c_compiler() -> Option<&'static str> {
    if cc_available("gcc") {
        Some("gcc")
    } else if cc_available("clang") {
        Some("clang")
    } else {
        None
    }
}

/// Compare all five backends (interpreter, portable, fastvm, AOT Rust, AOT C)
/// for a program that returns a scalar from `main`.
///
/// The JIT backend is wired into `DiffReport` (M2 Phase 7) but NOT compiled or
/// compared here. Running the JIT for every test would risk SIGILL crashes from
/// JIT-generated invalid machine code (which `catch_unwind` cannot intercept).
/// Dedicated JIT tests (e.g. `jit_rethrow_through_three_functions_agrees_fastvm`)
/// use `jit_outcome()` directly with programs known to compile safely.
fn assert_all_backends_agree(source: &str) {
    check_all_backends(source, true);
}

/// Every backend except the JIT must agree. Only for a JIT gap that has its
/// own ticket — name it in `why` so the exemption can be removed with it.
fn assert_all_backends_agree_except_jit(source: &str, why: &str) {
    assert!(
        why.contains("CRUSH-"),
        "name the ticket tracking the JIT gap"
    );
    check_all_backends(source, false);
}

fn check_all_backends(source: &str, compare_jit: bool) {
    let cc = pick_c_compiler().expect("no C compiler (gcc or clang) available on PATH");

    let mut report = crush_lang_sdk::differential::differential_run(source)
        .unwrap_or_else(|e| panic!("differential_run failed for {source:?}: {e}"));

    // The two AOT builds and the JIT run are independent subprocess work, so
    // they run at once.
    let (aot_rust, aot_c, jit) = std::thread::scope(|scope| {
        let join = |h: std::thread::ScopedJoinHandle<'_, FastOutcome>| {
            h.join()
                .unwrap_or_else(|payload| panic::resume_unwind(payload))
        };
        let aot_rust = scope.spawn(|| aot_rust_outcome(source));
        let aot_c = scope.spawn(|| aot_c_outcome(source, cc));
        // M2 Phase 7: JIT runs in a subprocess to isolate SIGILL from invalid
        // JIT-generated machine code. The jit-runner helper binary compiles,
        // executes, and prints the result — if it crashes, we get a non-zero
        // exit code instead of killing the test suite.
        let jit = jit_outcome_via_subprocess(source);
        (join(aot_rust), join(aot_c), jit)
    });
    report.aot_rust = Some(aot_rust);
    report.aot_c = Some(aot_c);
    report.jit = Some(jit);

    // All backends must agree on outcome class. AOT backends report errors by
    // subprocess exit; VM backends report via Result/Err.
    // JIT is optional — if the jit-runner binary isn't available, skip it.
    let vm_ok = matches!(report.fastvm, FastOutcome::Finished(_));
    let rust_ok = matches!(report.aot_rust, Some(FastOutcome::Finished(_)));
    let c_ok = matches!(report.aot_c, Some(FastOutcome::Finished(_)));
    let jit_ok = matches!(report.jit, Some(FastOutcome::Finished(_)));
    // The JIT is held to the same bar as every other backend (CRUSH-142:
    // once the harness noise and the JIT's 16-bit ints / array_push were
    // fixed, no divergence was left). Only a missing jit-runner binary skips it.
    let jit_unavailable = !compare_jit
        || matches!(
            &report.jit,
            Some(FastOutcome::Err(e)) if e.contains("jit-runner binary not found")
        );
    if vm_ok != rust_ok {
        panic!(
            "FastVM vs AOT Rust outcome divergence for {source:?}\n  fastvm={:?}\n  aot_rust={:?}",
            report.fastvm, report.aot_rust
        );
    }
    if vm_ok != c_ok {
        panic!(
            "FastVM vs AOT C outcome divergence for {source:?}\n  fastvm={:?}\n  aot_c={:?}",
            report.fastvm, report.aot_c
        );
    }
    if !jit_unavailable && vm_ok != jit_ok {
        panic!(
            "FastVM vs JIT outcome divergence for {source:?}\n  fastvm={:?}\n  jit={:?}",
            report.fastvm, report.jit
        );
    }

    // When all succeed, compare the returned scalar values across every backend.
    if vm_ok && rust_ok && c_ok {
        let vm_val = report.fastvm_return().cloned();
        let rust_val = match &report.aot_rust {
            Some(FastOutcome::Finished(Some(v))) => v.clone(),
            _ => unreachable!(),
        };
        let c_val = match &report.aot_c {
            Some(FastOutcome::Finished(Some(v))) => v.clone(),
            _ => unreachable!(),
        };
        let jit_val = match &report.jit {
            Some(FastOutcome::Finished(Some(v))) => Some(v.clone()),
            _ => None,
        };

        // Skip detailed value comparison when any backend returns Norm::Other,
        // which indicates an internal representation (e.g. FastVM's arena Ref
        // for strings, or array/object handles) that doesn't match the
        // normalized form used by AOT backends. The outcome-class comparison
        // above already confirms all backends accept the program.
        let any_other = matches!(&vm_val, Some(Norm::Other(_)))
            || matches!(rust_val, Norm::Other(_))
            || matches!(c_val, Norm::Other(_))
            || matches!(&jit_val, Some(Norm::Other(_)));

        if !any_other {
            assert_eq!(
                vm_val,
                Some(rust_val.clone()),
                "FastVM vs AOT Rust return value divergence for {source:?}"
            );
            assert_eq!(
                vm_val,
                Some(c_val.clone()),
                "FastVM vs AOT C return value divergence for {source:?}"
            );
            if !jit_unavailable {
                assert_eq!(
                    vm_val, jit_val,
                    "FastVM vs JIT return value divergence for {source:?}"
                );
            }
        }

        // Compare against interpreter and portable return values when available.
        // The interpreter/portable backends capture the residual stack after `main`
        // finishes. For programs that use `return`, the value is consumed by `ret`
        // and the residual stack may be empty, so `interpreter_return()` returns `None`.
        // In that case we skip the comparison — the FastVM vs AOT comparison above
        // already covers value agreement at the coarser outcome-class level.
        if !any_other {
            if let Some(ref interp_val) = report.interpreter_return().cloned() {
                assert_eq!(
                    interp_val, &rust_val,
                    "interpreter vs AOT Rust return value divergence for {source:?}"
                );
                assert_eq!(
                    interp_val, &c_val,
                    "interpreter vs AOT C return value divergence for {source:?}"
                );
            }
            if let Some(ref port_val) = report.portable_return().cloned() {
                assert_eq!(
                    port_val, &rust_val,
                    "portable vs AOT Rust return value divergence for {source:?}"
                );
                assert_eq!(
                    port_val, &c_val,
                    "portable vs AOT C return value divergence for {source:?}"
                );
            }
        }
    }
}

// ── CRUSH-13 arithmetic semantics across all five backends ─────────────────

#[test]
fn aot_arithmetic_mixed_int_float_promotes_to_float() {
    assert_all_backends_agree("fn main() { return 2 + 3.5; }");
    assert_all_backends_agree("fn main() { return 10 - 3.0; }");
    assert_all_backends_agree("fn main() { return 4 * 2.5; }");
}

#[test]
fn aot_arithmetic_div_by_zero_rejected_everywhere() {
    assert_all_backends_agree("fn main() { return 1 / 0; }");
}

#[test]
fn aot_arithmetic_modulo_agrees() {
    assert_all_backends_agree("fn main() { return 7 % 3; }");
    assert_all_backends_agree("fn main() { return -7 % 3; }");
}

#[test]
fn aot_arithmetic_string_concat_agrees() {
    assert_all_backends_agree("fn main() { return \"a\" + \"b\"; }");
    assert_all_backends_agree("fn main() { return \"x: \" + 5; }");
}

#[test]
fn aot_arithmetic_negation_agrees() {
    assert_all_backends_agree("fn main() { return -5; }");
    assert_all_backends_agree("fn main() { return -3.5; }");
}

#[test]
fn aot_arithmetic_comparisons_with_mixed_types_agree() {
    assert_all_backends_agree("fn main() { return 2 < 3.0; }");
    assert_all_backends_agree("fn main() { return 5 > 2; }");
    assert_all_backends_agree("fn main() { return 3 <= 3.0; }");
}

#[test]
fn aot_equality_remains_permissive_across_types() {
    assert_all_backends_agree("fn main() { return 1 == 1; }");
    assert_all_backends_agree("fn main() { return null == null; }");
    assert_all_backends_agree("fn main() { return true == true; }");
}

// CRUSHVM-EQ-1: `2 == 2.0` is numeric-`true` in every backend (interpreter,
// portable_vm, FastVM, AOT Rust, AOT C) -- matching chroma's Python VM,
// where `2 == 2.0` is `True`. Before this fix, the interpreter/portable_vm
// tier fell through `Value::PartialEq`'s catch-all `_ => false` arm for any
// (Int, Float) pairing (no explicit arm existed) while FastVM/AOT Rust/AOT C
// already coerced correctly -- this test pins all five backends together so
// that divergence can't silently reappear.
#[test]
fn aot_equality_int_float_cross_type_numeric() {
    assert_all_backends_agree("fn main() { return 2 == 2.0; }");
    assert_all_backends_agree("fn main() { return 2.0 == 2; }");
    assert_all_backends_agree("fn main() { return 2 != 2.1; }");
    assert_all_backends_agree("fn main() { return 2 == 3.0; }");
}

#[test]
fn aot_arithmetic_overflow_rejected_consistently() {
    assert_all_backends_agree(
        "fn add_any(a: any, b: any) { return a + b; }\nfn main() { return add_any(9223372036854775807, 1); }",
    );
}

// CRUSH-114 / CRUSH-467 (#632): `len()` on a string agrees across all five backends
// (interpreter, portable_vm, FastVM, AOT Rust, AOT C) -- character length via the
// shared crush_vm::str_len helper. Before CRUSH-114, interpreter/portable
// errored (`expected array, got str`) while FastVM/AOT returned a length.
#[test]
fn aot_len_on_string_agrees() {
    assert_all_backends_agree("fn main() { return len(\"abc\"); }");
    assert_all_backends_agree("fn main() { return len(\"\"); }");
    assert_all_backends_agree("fn main() { return len([1, 2, 3]); }");
}

// ── AOT Rust vs AOT C direct consistency checks ───────────────────────────

#[test]
fn aot_rust_and_c_agree_on_basic_arithmetic() {
    let cc = pick_c_compiler().expect("no C compiler available on PATH");
    let source = "fn main() { let x = 10; let y = 32; return x + y; }";
    let rust = aot_rust_outcome(source);
    let c = aot_c_outcome(source, cc);
    assert_eq!(rust, c, "AOT Rust and AOT C disagree on basic arithmetic");
}

#[test]
fn aot_rust_and_c_agree_on_division_by_zero() {
    let cc = pick_c_compiler().expect("no C compiler available on PATH");
    let source = "fn main() { return 1 / 0; }";
    let rust = aot_rust_outcome(source);
    let c = aot_c_outcome(source, cc);
    assert!(
        matches!(rust, FastOutcome::Err(_)),
        "AOT Rust should reject 1/0"
    );
    assert!(matches!(c, FastOutcome::Err(_)), "AOT C should reject 1/0");
}

#[test]
fn aot_cross_type_equality_returns_false() {
    let source =
        "fn eq_any(a: any, b: any) { return a == b; }\nfn main() { return eq_any(1, \"1\"); }";
    assert_all_backends_agree(source);
}

// ── CRUSH-11 recursive string concatenation (turtle_runner-style) ────────
// The original CRUSH-11 bug: `_add` in the C backend overwrites `_strbuf`
// before reading the second operand when recursive string building stores
// intermediate results in `_strbuf`. This test exercises that exact pattern.

/// Basic hash string handling across all backends.
#[test]
fn aot_hash_string_basics_agree() {
    // Level 1: literal "#" alone
    assert_all_backends_agree("fn main() { return \"#\"; }");
    // Level 2: "#" + "#"
    assert_all_backends_agree("fn main() { return \"#\" + \"#\"; }");
    // Level 3: "#" + "." + "#"
    assert_all_backends_agree("fn main() { return \"#\" + \".\" + \"#\"; }");
}

/// Single recursive function using "#" — verifies the CRUSH-11 strbuf fix works
/// for hash characters (not just dots).
#[test]
fn aot_hash_recursive_isolated() {
    // NOTE: r##"..."## is required because the source contains `"#` which would
    // close a r#"..."# delimiter early.
    assert_all_backends_agree(
        r##"
        fn build_row(n: Int) {
            if n >= 5 {
                return ""
            }
            return "#" + build_row(n + 1)
        }
        fn main() {
            return build_row(0)
        }
    "##,
    );
}

/// Single recursive function using "." — original CRUSH-11 verification.
#[test]
fn aot_recursive_string_concat_agrees() {
    let source = r#"
        fn build_row(n: Int) {
            if n >= 5 {
                return ""
            }
            return "." + build_row(n + 1)
        }
        fn main() {
            return build_row(0)
        }
    "#;
    assert_all_backends_agree(source);
}

/// Basic multi-function dispatch (non-recursive, different chars) — PASSES.
#[test]
fn aot_dual_nonrecursive_diff_char_agree() {
    assert_all_backends_agree(
        "fn dot() { return \".\"; }\nfn hash() { return \"#\"; }\nfn main() { return dot() + \"|\" + hash(); }",
    );
}

/// Helper: compare FastVM against interpreter and portable VM only (skips AOT
/// backends). Useful for testing fixes in the FastVM's own lowering/execution
/// path when AOT backends have pre-existing bugs.
fn assert_fastvm_agrees(source: &str) {
    let report = crush_lang_sdk::differential::differential_run(source)
        .unwrap_or_else(|e| panic!("differential_run failed for {source:?}: {e}"));

    let vm_ok = matches!(report.fastvm, FastOutcome::Finished(_));
    let interp_ok = matches!(report.interpreter, StackOutcome::Ok { .. });
    let port_ok = matches!(report.portable, StackOutcome::Ok { .. });

    assert_eq!(
        vm_ok, interp_ok,
        "FastVM vs interpreter outcome divergence for {source:?}\n  fastvm={:?}\n  interp={:?}",
        report.fastvm, report.interpreter
    );
    assert_eq!(
        vm_ok, port_ok,
        "FastVM vs portable outcome divergence for {source:?}\n  fastvm={:?}\n  portable={:?}",
        report.fastvm, report.portable
    );

    if !vm_ok {
        return;
    }

    let fv = report.fastvm_return();
    let iv = report.interpreter_return();
    let pv = report.portable_return();

    if let (Some(fv), Some(iv)) = (fv, iv) {
        assert_eq!(
            fv, iv,
            "FastVM vs interpreter return value divergence for {source:?}\n  fastvm={:?}\n  interp={:?}",
            fv, iv
        );
    }
    if let (Some(fv), Some(pv)) = (fv, pv) {
        assert_eq!(
            fv, pv,
            "FastVM vs portable return value divergence for {source:?}\n  fastvm={:?}\n  portable={:?}",
            fv, pv
        );
    }
}

/// Turtle-runner-style render — two recursive string-building functions
/// (build_air_row, build_ground_row) that build rows from cell helpers,
/// then render_frame concatenates them. All 5 backends now agree.
#[test]
fn aot_turtle_runner_render_agrees() {
    assert_all_backends_agree_except_jit(
        r##"
        fn cell_a(x: Int) {
            if x == 3 { return "T" }
            return "."
        }
        fn cell_b(x: Int) {
            if x == 3 { return "#" }
            return "_"
        }
        fn build_a(x: Int) {
            if x >= 8 { return "" }
            return cell_a(x) + build_a(x + 1)
        }
        fn build_b(x: Int) {
            if x >= 8 { return "" }
            return cell_b(x) + build_b(x + 1)
        }
        fn main() {
            let row_a = build_a(0)
            let row_b = build_b(0)
            return row_a + "|" + row_b
        }
    "##,
        "recursive JIT calls: Cranelift GVN/LICM issue, CRUSH-87",
    );
}

/// Multi-function recursive string concat — ALL five backends now agree.
/// Fixed: FastVM lower_jump used relative jump targets (instructions.rs),
/// AOT C _add reset _strbuf_idx to 0 overwriting stored strings (codegen_c.rs).
#[test]
fn aot_multi_recursive_all_backends_agree() {
    assert_all_backends_agree(
        r##"
        fn build_a(n: Int) {
            if n >= 3 { return "" }
            return "." + build_a(n + 1)
        }
        fn build_b(n: Int) {
            if n >= 3 { return "" }
            return "#" + build_b(n + 1)
        }
        fn main() {
            let a = build_a(0)
            let b = build_b(0)
            return a + "|" + b
        }
    "##,
    );
}

// ── CRUSH-13 ordered comparison edge cases ────────────────────────────────
// Ordered comparisons require numeric operands on every backend. The AOT
// backends terminate the process for non-numeric ordered comparisons, matching
// the rejection semantics of the VM backends.

#[test]
fn aot_ordered_comparison_with_null_rejected() {
    assert_all_backends_agree(
        "fn lt_any(a: any, b: any) { return a < b; }\nfn main() { return lt_any(null, 1); }",
    );
}

#[test]
fn aot_ordered_comparison_with_bool_rejected() {
    assert_all_backends_agree(
        "fn lt_any(a: any, b: any) { return a < b; }\nfn main() { return lt_any(true, false); }",
    );
}

#[test]
fn aot_ordered_comparison_of_strings_is_lexicographic() {
    // CRUSH-136 (#76): code-point order on every backend — uppercase before
    // lowercase, a prefix before its extensions, "" first.
    assert_all_backends_return(
        r#"
        fn lt(a: any, b: any) { return a < b }
        fn ge(a: any, b: any) { return a >= b }
        fn main() {
            let n = 0
            if lt("a", "b") == true { n = n + 1 }
            if lt("b", "a") == false { n = n + 10 }
            if lt("B", "a") == true { n = n + 100 }
            if lt("app", "apple") == true { n = n + 1000 }
            if lt("", "x") == true { n = n + 10000 }
            if ge("é", "z") == true { n = n + 100000 }
            return n
        }
    "#,
        111111,
    );
}

#[test]
fn aot_ordered_comparison_of_string_and_number_rejected() {
    assert_all_backends_agree(
        "fn lt_any(a: any, b: any) { return a < b; }\nfn main() { return lt_any(\"a\", 1); }",
    );
}

// ── Exception handling: multi-function rethrow ─────────────────────────────
// AOT Rust and C backends do NOT support exception opcodes (enter_try/throw),
// so these tests compare the VM backends only (FastVM vs interpreter vs
// portable VM).
//
// The scheduler (interpreter) and portable VM used to run a caught throw's
// handler in the callee's frame — they recorded only the handler IP, never
// the call depth to unwind to — so they only agreed with FastVM on
// single-function try/catch. CRUSH-126 (#66) fixed that; all three VMs must
// now agree on multi-function unwinding.

#[test]
fn aot_rethrow_through_three_functions_agrees_fastvm() {
    // Verifies Throw unwinding through main → a → b → c where c throws,
    // a's catch block catches and re-throws, and main's catch block catches
    // and returns the error value. Every VM backend must return Int(7).
    //
    // main: try { a() } catch e { return e }
    //   a:  try { b() } catch e { throw e }   ← rethrows
    //   b:  c()
    //   c:  throw 7
    //
    // Expected result: Int(7)
    let source = r##"
        fn a() {
            try {
                b()
            } catch e {
                throw e
            }
        }
        fn b() {
            c()
        }
        fn c() {
            throw 7
        }
        fn main() {
            try {
                a()
            } catch e {
                return e
            }
        }
    "##;

    let result = crush_lang_sdk::differential::differential_run(source)
        .unwrap_or_else(|e| panic!("differential_run failed: {e}"));
    let seven = Some(crush_lang_sdk::differential::Norm::Int(7));
    assert_eq!(
        result.fastvm_return().cloned(),
        seven,
        "FastVM: {:?}",
        result.fastvm
    );
    assert_eq!(
        result.portable_return().cloned(),
        seven,
        "portable: {:?}",
        result.portable
    );

    // The interpreter (scheduler) path doesn't surface main's return value
    // to this harness at all (CRUSH-137), so check it by output instead.
    let printed = source.replace("return e", "print(e)");
    let result = crush_lang_sdk::differential::differential_run(&printed)
        .unwrap_or_else(|e| panic!("differential_run failed: {e}"));
    for (name, outcome) in [
        ("interpreter", &result.interpreter),
        ("portable", &result.portable),
    ] {
        assert!(
            matches!(outcome, crush_lang_sdk::differential::StackOutcome::Ok { output, .. } if output == "7\n"),
            "{name}: {outcome:?}"
        );
    }
}

// ── CRUSH-17: JIT-variant frontend-source rethrow integration test ───────────
// The sibling test above (`aot_rethrow_through_three_functions_agrees_fastvm`)
// is FastVM-only and bypasses the JIT entirely. The crush-jit crate has
// bytecode-level exception tests (including a rethrow test at lib.rs:1482),
// but NONE exercise the full frontend → lowering → JIT pipeline. This test
// fills that gap: it compiles the same Crush source through the real
// frontend, lowers to a `LoweredProgram`, and runs it on BOTH FastVM and
// `JitEngine`, comparing `FastYield` equality. This is the integration
// coverage the bytecode tests don't provide, and the gate for the CRUSH-17
// correctness fixes (float Mod, serr checks, handler_pc contract, etc.).
//
// If any of the CRUSH-17 findings (e.g. missing serr check after helper
// calls, handler_pc encoding drift, Throw arm not returning true) break the
// throw/rethrow path at the integration level, this test will catch them
// where the bytecode tests would not.

// CRUSH-17 items #3, #6, and #8 are all fixed:
//   #8: JIT double-sealing — fixed with reverse-order block sealing
//   #6: OP_THROW handler_stack_top = i+1 to keep handler for ExitTry
//   #3: handler_pc encoding contract locked with comment + debug_assert!
#[test]
fn jit_rethrow_through_three_functions_agrees_fastvm() {
    // Same source as the FastVM-only sibling above. Verifies the full
    // pipeline (Crush source → frontend → casm → vm Program → lower_program
    // → LoweredProgram) produces identical `FastYield` on FastVM and JIT.
    //
    // main: try { a() } catch e { return e }
    //   a:  try { b() } catch e { throw e }   ← rethrows
    //   b:  c()
    //   c:  throw 7
    //
    // Expected result: FastYield::Finished(Some(RuntimeValue::Int(7)))
    let source = r##"
        fn a() {
            try {
                b()
            } catch e {
                throw e
            }
        }
        fn b() {
            c()
        }
        fn c() {
            throw 7
        }
        fn main() {
            try {
                a()
            } catch e {
                return e
            }
        }
    "##;

    // Compile through the real frontend (same path `crushc` / `crush-run` use),
    // then lower the `casm::Program` directly to a `LoweredProgram`.
    // `lower_program` takes a `casm::Program` (it does its own lowering from
    // CASM, the same path `crush_vm::run_fastvm` uses internally) — NOT the
    // `crush_vm::Program` that `casm_to_vm` produces.
    let casm = crush_frontend::compile_crush_source(source)
        .expect("frontend should compile the rethrow source");
    let lowered = crush_vm::fastvm::lower_program(&casm)
        .expect("lower_program should produce a LoweredProgram");

    // FastVM reference. `DummyHal` derives `Debug` because the `Hal` trait
    // requires it (mirrors the crush-jit tests' DummyHal pattern).
    #[derive(Debug)]
    struct DummyHal;
    impl Hal for DummyHal {}
    let mut fastvm = crush_vm::fastvm::FastVM::new(lowered.clone(), vec![], Arc::new(DummyHal));
    let fastvm_yield = fastvm.run(100_000);

    // JIT under test.
    let jit_engine = crush_jit::JitEngine::new().expect("JitEngine::new");
    let jit_yield = jit_engine
        .run(&lowered)
        .expect("JIT execution should not panic");

    assert_eq!(
        fastvm_yield, jit_yield,
        "FastVM and JIT must agree on the rethrow result. \
         FastVM={:?} JIT={:?}.
         If this fails, check the CRUSH-17 findings: (1) Throw arm must \
         return true after handler dispatch, (2) handler_pc encoding must \
         match between runtime (OP_THROW) and CLIF (handler_entries), \
         (3) serr must be checked after runtime helper calls.",
        fastvm_yield, jit_yield
    );

    // Both should specifically return Int(7), not just agree on an error.
    match (&fastvm_yield, &jit_yield) {
        (
            FastYield::Finished(Some(RuntimeValue::Int(n))),
            FastYield::Finished(Some(RuntimeValue::Int(m))),
        ) => {
            assert_eq!(*n, 7, "FastVM rethrow result should be Int(7)");
            assert_eq!(*m, 7, "JIT rethrow result should be Int(7)");
        }
        other => panic!(
            "rethrow should finish with Int(7) on both backends, got {:?}",
            other
        ),
    }
}

// ── CRUSH-17 #4: StoreLocal semantics audit ───────────────────────────────
// Both FastVM and JIT Backend use pop (consuming) for StoreLocal.  The
// frontend lowerer emits LoadLocal for subsequent uses, so the pop is
// always paired with a preceding Push/Dup and the value is reloaded from
// locals when needed again.  This test verifies that a stored local can be
// loaded multiple times without the pop causing silent consumption of the
// underlying value (the CRUSH-17 #4 concern).

#[test]
fn aot_store_local_dual_load_returns_correct_value() {
    // let x = 1; return x + x     → 2
    //   1. PushInt 1
    //   2. StoreLocal x (pops 1, still on stack? no – pop consumes)
    //   3. LoadLocal x (reloads 1)
    //   4. LoadLocal x (reloads 1 again)
    //   5. Add
    //   6. Halt
    assert_all_backends_agree("fn main() { let x = 1; return x + x; }");
}

// ── M2 Phase 7: JIT smoke test ────────────────────────────────────────────
// Proves the jit_outcome() helper works for a trivial program. The full
// assert_all_backends_agree() does NOT compile JIT (SIGILL risk from invalid
// JIT-generated code), so this dedicated test is the canary for JIT wiring.

#[test]
fn jit_smoke_return_int_agrees_fastvm() {
    let jit = jit_outcome("fn main() { return 42; }");
    assert_eq!(
        jit,
        FastOutcome::Finished(Some(Norm::Int(42))),
        "JIT should return Int(42) for a trivial program"
    );
}

#[test]
fn jit_smoke_return_bool_agrees_fastvm() {
    let jit = jit_outcome("fn main() { return true; }");
    assert_eq!(
        jit,
        FastOutcome::Finished(Some(Norm::Bool(true))),
        "JIT should return Bool(true)"
    );
}

#[test]
fn jit_smoke_return_float_agrees_fastvm() {
    let jit = jit_outcome("fn main() { return 3.14; }");
    assert_eq!(
        jit,
        FastOutcome::Finished(Some(Norm::Float("3.14".to_string()))),
        "JIT should return Float(3.14)"
    );
}

// ── CRUSH-17 #8: Comprehensive frontend integration test ──────────────────
// All existing tests exercise single language features (arithmetic,
// comparisons, string concat, etc.) or use hand-crafted bytecode. This
// test is the first that compiles a non-trivial Crush program through the
// real frontend and compares ALL five backends (interpreter, portable,
// fastvm, AOT Rust, AOT C) + JIT (via subprocess).
//
// The program exercises multiple language features in combination:
//   - Multi-arg function calls (scale(x, factor))
//   - Control flow (if/else in abs, classify)
//   - Local variables (let bindings in main)
//   - Arithmetic (multiply, add, negate)
//   - Boolean logic (>= comparison, && chaining)
//   - String operations (classify returns strings as intermediate values)
//   - Function chaining (scale(abs(x), factor))
//
// This is the integration coverage that hand-crafted bytecode tests don't
// provide — the gate for ensuring the frontend → lower_program → execution
// pipeline works identically on all backends.

#[test]
fn aot_comprehensive_frontend_integration_agrees() {
    // Sub-test 1: multi-function with control flow, multi-arg functions,
    // local variables, and arithmetic.
    // abs(-7) → 7, scale(7, 3) → 7*3+1 = 22
    assert_all_backends_agree(
        r#"
        fn abs(x: Int) {
            if x >= 0 { return x }
            return -x
        }
        fn scale(x: Int, factor: Int) {
            let a = x * factor
            return a + 1
        }
        fn main() {
            let n = -7
            let a = abs(n)
            let b = scale(a, 3)
            return b
        }
    "#,
    );

    // Sub-test 2: boolean logic with &&, function calling another function.
    // Verifies the logic flows correctly: is_positive(5) && is_small(5) == true.
    assert_all_backends_agree(
        r#"
        fn is_positive(x: Int) {
            return x > 0
        }
        fn is_small(x: Int) {
            return x < 10
        }
        fn main() {
            let r = is_positive(5) && is_small(5)
            if r { return 1 }
            return 0
        }
    "#,
    );

    // Sub-test 3: function chaining with two helper functions.
    // add_one(5)=6, mul_two(6)=12. Exercises multi-function pipeline
    // with int-only arithmetic (avoiding AOT Rust Float-in-function
    // codegen bug with bin_arith div_zero return type).
    assert_all_backends_agree(
        r#"
        fn add_one(x: Int) {
            return x + 1
        }
        fn mul_two(x: Int) {
            let r = x * 2
            return r
        }
        fn main() {
            let a = add_one(5)
            let b = mul_two(a)
            return b
        }
    "#,
    );
}

// ── CRUSH-17 #8: VM-backend exception pipeline integration test ───────────
// Exception handling (try/catch/throw) is NOT supported by AOT backends
// (Rust/C), so this test uses assert_fastvm_agrees to compare VM backends
// only (FastVM vs interpreter vs portable VM). The test exercises:
//   - try/catch in a callee (safe_double catches exception from maybe_throw)
//   - throw with a value (throw 7)
//   - conditional throw (only throws for specific input)
//   - multiple calls to the same exception-handling function
//   - local variables accumulating results
//
// This closes the CRUSH-17 #8 gap for the exception path: it verifies that
// the frontend compiles try/catch/throw correctly into CASM bytecode, and
// that the lowerer produces correct exception-handling instructions.

#[test]
fn vm_comprehensive_exception_pipeline_agrees() {
    // Sub-test 1: try/catch with conditional throw.
    // maybe_throw(5) → 50, no throw → safe_double returns 50
    // maybe_throw(3) → throw 7 → caught → returns 7
    // main: 50 + 7 = 57
    assert_fastvm_agrees(
        r#"
        fn maybe_throw(x: Int) {
            if x == 3 { throw 7 }
            return x * 10
        }
        fn safe_double(x: Int) {
            try {
                return maybe_throw(x)
            } catch e {
                return e
            }
        }
        fn main() {
            let a = safe_double(5)
            let b = safe_double(3)
            return a + b
        }
    "#,
    );

    // Sub-test 2: throw with string message, catch returns int.
    // validate(1) → 100, validate(0) → throw "invalid" → caught → -1
    // main: 100 + (-1) = 99
    assert_fastvm_agrees(
        r#"
        fn validate(x: Int) {
            if x == 0 { throw "invalid" }
            return 100
        }
        fn try_validate(x: Int) {
            try {
                return validate(x)
            } catch e {
                return -1
            }
        }
        fn main() {
            let a = try_validate(1)
            let b = try_validate(0)
            return a + b
        }
    "#,
    );

    // Sub-test 3: single-function throw/catch.
    assert_fastvm_agrees(
        r#"
        fn main() {
            try {
                throw 99
            } catch e {
                return e
            }
        }
    "#,
    );

    // Sub-test 4 (CRUSH-126): a throw caught one frame up must not resume
    // the callee, and a handler left behind by `return` inside a try must not
    // catch a later throw in the caller.
    assert_fastvm_agrees(
        r#"
        fn boom() { throw 5 }
        fn early() { try { return 1 } catch e { return 100 } }
        fn main() {
            let n = 0
            try { boom() } catch e { n = n + e }
            n = n + early()
            try { throw 30 } catch e { n = n + e }
            return n
        }
    "#,
    );
}

// ── CRUSH-125 (#65): `&&` / `||` short-circuit on every backend ─────────────
// They used to compile to eager `and`/`or` opcodes, so the right operand always
// ran: the bounds-check idiom below indexed out of range. They now lower to
// `jmp_if_not`/`jmp`, leaving a bool on the stack at the join point, so these
// also check that every backend handles a branch taken mid-expression (in the
// last test `7` is already on the stack when the `&&` jumps).
//
// Agreement alone isn't enough here — with eager evaluation every backend
// fails the bounds check *identically* — so each test also pins the value.

fn assert_all_backends_return(source: &str, expected: i64) {
    assert_all_backends_agree(source);
    let report = crush_lang_sdk::differential::differential_run(source)
        .unwrap_or_else(|e| panic!("differential_run failed for {source:?}: {e}"));
    assert_eq!(
        report.fastvm_return().cloned(),
        Some(Norm::Int(expected)),
        "FastVM: {source:?}"
    );
    // The CVM1 VMs are the ones whose bounds checks trap (FastVM's index
    // returns null), so pin them too. The interpreter's return value isn't
    // visible to the harness (CRUSH-137); it must at least finish.
    assert_eq!(
        report.portable_return().cloned(),
        Some(Norm::Int(expected)),
        "portable: {:?}",
        report.portable
    );
    assert!(
        matches!(report.interpreter, StackOutcome::Ok { .. }),
        "interpreter: {:?}",
        report.interpreter
    );
}

#[test]
fn and_skips_its_right_operand_when_the_left_is_false() {
    assert_all_backends_return(
        r#"
        fn main() {
            let s = [1, 2, 3]
            let i = 3
            if i < len(s) && s[i] == 1 { return 1 }
            if i >= len(s) || s[i] == 1 { return 2 }
            return 3
        }
    "#,
        2,
    );
}

#[test]
fn short_circuit_results_are_bools_usable_as_values() {
    assert_all_backends_return(
        r#"
        fn main() {
            let x = 4
            let inside = x > 0 && x < 5
            let outside = x < 0 || x > 9
            if inside == true && outside == false { return 10 }
            return 20
        }
    "#,
        10,
    );
}

#[test]
fn short_circuit_in_the_middle_of_an_expression() {
    assert_all_backends_return(
        r#"
        fn choose(c) {
            if c == true { return 1 }
            return 0
        }
        fn main() {
            let x = 4
            let p = 7 + choose(x > 0 && x < 5)
            let q = 70 + choose(x > 9 || x < 0)
            return p * 100 + q
        }
    "#,
        870,
    );
}

// ── CRUSH-138: call arguments bind in order on every backend ────────────────
// The compiler pushes arguments last-to-first so the callee's `store <param1>`
// pops the first one. FastVM and the JIT reversed them again, so every
// multi-argument call bound its parameters backwards (`sub(10, 3)` was -7);
// the earlier differential tests only used symmetric calls (`scale(a, 3)`).

#[test]
fn asymmetric_multi_argument_calls_bind_in_order() {
    assert_all_backends_return(
        r#"
        fn sub(a, b) { return a - b }
        fn three(a, b, c) { return a * 100 + b * 10 + c }
        fn main() { return sub(10, 3) * 1000 + three(1, 2, 3) }
    "#,
        7123,
    );
    let jit = jit_outcome_via_subprocess(
        "fn sub(a, b) { return a - b }\nfn main() { return sub(10, 3) }",
    );
    assert!(
        matches!(jit, FastOutcome::Finished(Some(Norm::Int(7)))),
        "JIT: {jit:?}"
    );
}

#[derive(Debug)]
struct TestHal;
impl Hal for TestHal {}

/// A dotted call to a program function (walker-produced CAST, e.g. a method)
/// went through a second call site that pushed arguments first-to-last.
#[test]
fn dotted_call_to_a_program_function_binds_in_order() {
    let json = r#"{"cast_version":"1.0","entry":"main","functions":{
      "m.sub":{"meta":{},"params":[["a","Any"],["b","Any"]],"body":[{"type":"Return","meta":{},"value":{"type":"BinaryOp","meta":{},"operator":"-","left":{"type":"Var","meta":{},"name":"a"},"right":{"type":"Var","meta":{},"name":"b"}}}]},
      "main":{"meta":{},"params":[],"body":[{"type":"Return","meta":{},"value":{"type":"CapabilityCall","meta":{},"name":"m.sub","args":[{"type":"IntLiteral","meta":{},"value":10},{"type":"IntLiteral","meta":{},"value":3}]}}]}}}"#;
    let program: crush_cast::Program = serde_json::from_str(json).unwrap();
    let casm = crush_frontend::compile_cast(&program).unwrap();

    let vm = crush_lang_sdk::compile::casm_to_vm(&casm).unwrap();
    let portable = crush_vm::portable_vm::PortableVm::new(vm).run().unwrap();
    assert_eq!(portable.stack.last(), Some(&crush_vm::vm::Value::Int(7)));

    let lowered = crush_vm::fastvm::lower_program(&casm).unwrap();
    let fast =
        crush_vm::fastvm::FastVM::new(lowered, vec![], std::sync::Arc::new(TestHal)).run(100_000);
    assert!(
        matches!(fast, FastYield::Finished(Some(RuntimeValue::Int(7)))),
        "FastVM: {fast:?}"
    );
}

// ── CRUSH-139: the JIT's `JumpIfNot` / `!` used a bitwise NOT ──────────────
// `bnot` of a 0/1 truth value is 0xFE/0xFF — never zero — so every
// `jmp_if_not` the optimizer couldn't fold away jumped, and `!x` was always
// true. The harness only *warns* on JIT divergence, so these pin the JIT.

#[test]
fn jit_branches_on_comparisons_and_negation() {
    let cases = [
        (
            "fn main() { let y = false\n if y == false { return 10 }\n return 20 }",
            10,
        ),
        (
            "fn main() { let y = 1\n if y == 2 { return 10 }\n return 20 }",
            20,
        ),
        (
            "fn main() { let x = 4\n let inside = x > 0 && x < 5\n \
             let outside = x < 0 || x > 9\n if inside && !outside { return 10 }\n return 20 }",
            10,
        ),
        (
            "fn main() { let x = 3\n let n = 0\n \
             while x > 0 { n = n + x\n x = x - 1 }\n return n }",
            6,
        ),
    ];
    for (source, expected) in cases {
        let jit = jit_outcome_via_subprocess(source);
        assert!(
            matches!(jit, FastOutcome::Finished(Some(Norm::Int(v))) if v == expected),
            "JIT {source:?}: {jit:?}"
        );
    }
}

// ── CRUSH-142: JIT array literals and integer range ─────────────────────────
// The JIT's `array_push` dropped the array (so `len([1, 2, 3])` was null), and
// its ints were 16-bit: anything past ±32767 was truncated, so
// `i64::MAX + 1` "returned" 0. Ints are now 48-bit; the harness is strict on
// the JIT, so these run it like every other backend.

#[test]
fn array_literals_and_pop_agree_on_every_backend() {
    assert_all_backends_return(
        r#"
        fn main() {
            let a = [1, 2, 3]
            let v = array.pop(a)
            return v * 10 + len(a)
        }
    "#,
        32,
    );
}

#[test]
fn ints_past_16_bits_agree_on_every_backend() {
    assert_all_backends_return(
        r#"
        fn main() {
            let x = 1000
            let big = x * x
            let neg = 0 - 40000
            let i = 0
            let n = 0
            while i < 300 { n = n + i
                i = i + 1 }
            return big + neg + n
        }
    "#,
        1_000_000 - 40_000 + 44_850,
    );
}

/// Past the 48-bit payload the JIT must fail loudly, never wrap.
#[test]
fn jit_int_beyond_48_bits_is_an_error_not_a_wrong_value() {
    let source = "fn main() { let x = 3\n let i = 0\n \
                  while i < 30 { x = x * 3\n i = i + 1 }\n return x }";
    let jit = jit_outcome_via_subprocess(source);
    assert!(matches!(jit, FastOutcome::Err(_)), "JIT: {jit:?}");
}

#[test]
fn aot_truthiness_is_canonical() {
    // CRUSH-134: the one truthiness rule (CVM1's) on every backend — null,
    // false, 0, 0.0, "" and empty collections are falsy, everything else
    // truthy — through `if`, `while`, `!`, `&&` and `||`.
    assert_all_backends_return(
        r#"
        fn t(v: any) { if v { return 1 } return 0 }
        fn main() {
            let n = 0
            n = n * 2 + t(null)
            n = n * 2 + t(false)
            n = n * 2 + t(true)
            n = n * 2 + t(0)
            n = n * 2 + t(7)
            n = n * 2 + t(-1)
            n = n * 2 + t(0.0)
            n = n * 2 + t(1.5)
            n = n * 2 + t("")
            n = n * 2 + t("x")
            n = n * 2 + t([])
            n = n * 2 + t([0])
            return n
        }
    "#,
        0b001011010101,
    );
}

#[test]
fn aot_truthiness_through_logical_ops() {
    assert_all_backends_return(
        r#"
        fn nt(v: any) { if !v { return 1 } return 0 }
        fn both(a: any, b: any) { if a && b { return 1 } return 0 }
        fn either(a: any, b: any) { if a || b { return 1 } return 0 }
        fn count(v: any) { let i = 0 while v { i = i + 1 v = v - 1 } return i }
        fn main() {
            let n = 0
            n = n * 2 + nt(0)
            n = n * 2 + nt("")
            n = n * 2 + nt("a")
            n = n * 2 + both(1, "a")
            n = n * 2 + both(1, 0.0)
            n = n * 2 + either(0, "")
            n = n * 2 + either(null, [1])
            return n * 10 + count(3)
        }
    "#,
        0b1101001 * 10 + 3,
    );
}

#[test]
fn aot_field_access_on_any_is_dynamic() {
    // CRUSH-134 (#74/#77): `.field` on an `any` value (a param, a nested map)
    // is a map lookup; a missing key reads as null, which is falsy.
    assert_all_backends_return(
        r#"
        fn getpos(p) { return p.pos }
        fn has(p) { if p.nope { return 1 } return 0 }
        fn main() {
            let m = {"pos": 42, "flag": true, "outer": {"inner": 7}}
            let n = getpos(m)
            if m.flag { n = n + 100 }
            let o = m.outer
            n = n + o.inner * 1000 + m.outer.inner * 10000
            if getpos({"x": 1}) == null { n = n + 100000 }
            return n + has(m)
        }
    "#,
        177142,
    );
}

#[test]
fn aot_set_field_object_literals_and_statements() {
    // CRUSH-145: SET_FIELD pushes the map back on every backend (CVM1's
    // contract, which multi-key object literals rely on); `m.x = v` as a
    // statement pops it, so a loop of field writes leaks nothing.
    assert_all_backends_return(
        r#"
        fn main() {
            let m = {"a": 1, "b": 2, "c": {"d": 3}}
            m.count = 0
            let i = 0
            while i < 5000 {
                m.count = m.count + 1
                i = i + 1
            }
            return m.a + m.b * 10 + m.c.d * 100 + m.count * 1000
        }
    "#,
        5000321,
    );
}

#[test]
fn aot_array_concat_and_mixed_literals() {
    // CRUSH-135 (#75): mixed literals are `array<any>`; `a + b` is a new
    // array, a's elements then b's, neither operand changed.
    assert_all_backends_return(
        r#"
        fn main() {
            let a = [1, 2]
            let b = a + [3]
            b[0] = 50
            let m = ["s", 4, true] + a
            let e = [] + []
            let s = 0
            let i = 0
            while i < len(b) { s = s + b[i] i = i + 1 }
            return len(a) + a[0] * 10 + s * 100 + len(m) * 100000 + m[1] * 1000000 + len(e)
        }
    "#,
        2 + 10 + 55 * 100 + 5 * 100000 + 4 * 1000000,
    );
}

#[test]
fn aot_array_plus_number_rejected() {
    assert_all_backends_agree(
        "fn add(a: any, b: any) { return a + b }\nfn main() { return add([1], 2) }",
    );
}

#[test]
fn aot_index_assignment_keeps_the_stack_balanced() {
    // CRUSH-146: `a[i] = v` compiles to `arr_set; pop`. The JIT's arr_set
    // didn't push the array back, so the POP ate a live value and the next
    // read came back null.
    assert_all_backends_return(
        r#"
        fn main() {
            let b = [0, 0, 0]
            let i = 0
            while i < 3 { b[i] = i * 10 + 1 i = i + 1 }
            return b[0] + b[1] * 100 + b[2] * 10000
        }
    "#,
        1 + 11 * 100 + 21 * 10000,
    );
}

// ── issue #161: green tasks run on the VMs, refuse by name elsewhere ────────
// The two VMs (scheduler, portable) run a spawned worker at `yield`/`await` and
// print `w` then `m`. Every backend without a green-task scheduler (FastVM, the
// JIT, AOT Rust, AOT C) must refuse the program *by name* — a message naming
// `spawn`, not the `make_closure` a `spawn` compiles through — at compile/lower
// time, never silently skipping the task.

/// The VMs print `expected_vm_output`; every other engine refuses `construct`.
fn assert_green_tasks_refused_by_name(source: &str, construct: &str, expected_vm_output: &str) {
    let report = crush_lang_sdk::differential::differential_run(source)
        .unwrap_or_else(|e| panic!("differential_run failed for {source:?}: {e}"));

    for (name, outcome) in [
        ("interpreter", &report.interpreter),
        ("portable", &report.portable),
    ] {
        assert!(
            matches!(outcome, StackOutcome::Ok { output, .. } if output == expected_vm_output),
            "{name} should print {expected_vm_output:?}, got {outcome:?}"
        );
    }

    let cc = pick_c_compiler().expect("no C compiler available on PATH");
    let refuse = |name: &str, outcome: &FastOutcome| {
        let FastOutcome::Err(msg) = outcome else {
            panic!("{name} should refuse `{construct}`, got {outcome:?}");
        };
        assert!(
            msg.contains(construct),
            "{name} should name `{construct}`, got: {msg}"
        );
        assert!(
            !msg.contains("make_closure"),
            "{name} should not blame `make_closure`, got: {msg}"
        );
    };
    refuse("FastVM", &report.fastvm);
    refuse("JIT", &jit_outcome_via_subprocess(source));
    refuse("AOT Rust", &aot_rust_outcome(source));
    refuse("AOT C", &aot_c_outcome(source, cc));
}

#[test]
fn spawn_and_yield_run_on_the_vms_and_are_refused_by_name_elsewhere() {
    assert_green_tasks_refused_by_name(
        "fn worker() {\n  print(\"w\")\n}\nfn main() {\n  spawn worker()\n  yield\n  print(\"m\")\n}\n",
        "spawn",
        "w\nm\n",
    );
}

#[test]
fn spawn_and_await_run_on_the_vms_and_are_refused_by_name_elsewhere() {
    assert_green_tasks_refused_by_name(
        "fn worker() {\n  print(\"w\")\n}\nfn main() {\n  let h = spawn worker()\n  await h\n  print(\"m\")\n}\n",
        "spawn",
        "w\nm\n",
    );
}

// ── issue #161 follow-up: lone `yield` is a no-op on every engine ──────────
// With no `spawn`, `yield` is a cooperative-yield no-op: the scheduler and the
// portable VM run it as a no-op (there is no other task to hand control to),
// and the AOT/FastVM/JIT backends must lower it to nothing rather than refuse
// a correct program. Every engine prints `a\nb`.

/// Program stdout, without the type-tagged result line the runner prints last.
fn aot_program_stdout(so: &std::path::Path) -> String {
    let out = Command::new(aot_runner_path())
        .arg(so)
        .output()
        .expect("spawn crush-aot-runner");
    assert!(
        out.status.success(),
        "crush-aot-runner failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf-8 stdout");
    let body = text.trim_end_matches('\n');
    match body.rfind('\n') {
        Some(i) => format!("{}\n", &body[..i]),
        None => String::new(),
    }
}

/// Run `source` on the FastVM with an `io.print` capability, returning what it prints.
fn fastvm_print(source: &str) -> String {
    let casm = crush_frontend::compile_crush_source(source).expect("frontend");
    let lowered = crush_vm::fastvm::lower_program(&casm).expect("lower_program");
    let print_cap = Arc::new(crush_vm::io_print::PrintCap::new());
    let caps: Vec<Arc<dyn crush_vm::fastvm::Capability>> = vec![print_cap.clone()];
    let mut vm = crush_vm::fastvm::FastVM::new(lowered, caps, Arc::new(TestHal));
    let r = vm.run(1_000_000);
    assert!(matches!(r, FastYield::Finished(_)), "FastVM: {r:?}");
    print_cap.output()
}

/// Run `source` on the JIT with an `io.print` capability, returning what it prints.
fn jit_print(source: &str) -> String {
    let casm = crush_frontend::compile_crush_source(source).expect("frontend");
    let lowered = crush_vm::fastvm::lower_program(&casm).expect("lower_program");
    let print_cap = Arc::new(crush_vm::io_print::PrintCap::new());
    let caps: Vec<Arc<dyn crush_vm::fastvm::Capability>> = vec![print_cap.clone()];
    let engine = crush_jit::JitEngine::new()
        .expect("JitEngine::new")
        .with_capabilities(caps);
    let r = engine.run(&lowered).expect("JIT run");
    assert!(matches!(r, FastYield::Finished(_)), "JIT: {r:?}");
    print_cap.output()
}

#[test]
fn lone_yield_is_a_noop_and_every_engine_prints_ab() {
    let source = "fn main() {\n  print(\"a\")\n  yield\n  print(\"b\")\n}\n";

    // The two green-task VMs print a\nb (reference behavior).
    let report = crush_lang_sdk::differential::differential_run(source)
        .unwrap_or_else(|e| panic!("differential_run failed: {e}"));
    for (name, outcome) in [
        ("interpreter", &report.interpreter),
        ("portable", &report.portable),
    ] {
        assert!(
            matches!(outcome, StackOutcome::Ok { output, .. } if output == "a\nb\n"),
            "{name}: {outcome:?}"
        );
    }

    // AOT Rust and AOT C print a\nb — `yield` lowers to nothing, not a refusal.
    let program = crush_frontend::compile_crush_source(source).expect("frontend");
    let compiler = AotCompiler::new();
    let so = compiler
        .compile_casm(&program, "lone_yield_rust")
        .expect("rust backend");
    assert_eq!(aot_program_stdout(&so), "a\nb\n", "rust backend");

    let cc = pick_c_compiler().expect("no C compiler available on PATH");
    let so = compiler
        .compile_c(&program, "lone_yield_c", cc)
        .expect("c backend");
    assert_eq!(aot_program_stdout(&so), "a\nb\n", "c backend");

    // FastVM and the JIT lower `yield` to a no-op and print a\nb too.
    assert_eq!(fastvm_print(source), "a\nb\n", "fastvm");
    assert_eq!(jit_print(source), "a\nb\n", "jit");
}

// ── issue #251: `await` on a non-handle returns the value ───────────────────
// JS semantics: `await 5` → `5`; an already-resolved value awaits to itself.
// `await h` on a real task handle keeps its existing behaviour (joins the task
// and yields its result) on the two green-task VMs, and is still refused by
// name elsewhere (covered by `spawn_and_await_run_on_the_vms_and_are_refused_-
// by_name_elsewhere` above).

/// Run `source` (which only `print`s) on every engine and assert each prints
/// exactly `expected`. Covers the scheduler VM, the portable VM, AOT Rust, AOT
/// C, the FastVM and the JIT.
fn assert_every_engine_prints(source: &str, expected: &str) {
    // The two green-task VMs print `expected` (reference behaviour).
    let report = crush_lang_sdk::differential::differential_run(source)
        .unwrap_or_else(|e| panic!("differential_run failed for {source:?}: {e}"));
    for (name, outcome) in [
        ("interpreter", &report.interpreter),
        ("portable", &report.portable),
    ] {
        assert!(
            matches!(outcome, StackOutcome::Ok { output, .. } if output == expected),
            "{name} should print {expected:?}, got {outcome:?}"
        );
    }

    // AOT Rust and AOT C print `expected` — `await` lowers to a no-op.
    let program = crush_frontend::compile_crush_source(source).expect("frontend");
    let compiler = AotCompiler::new();
    let so = compiler
        .compile_casm(&program, "await_non_handle_rust")
        .expect("rust backend");
    assert_eq!(aot_program_stdout(&so), expected, "AOT Rust");

    let cc = pick_c_compiler().expect("no C compiler available on PATH");
    let so = compiler
        .compile_c(&program, "await_non_handle_c", cc)
        .expect("c backend");
    assert_eq!(aot_program_stdout(&so), expected, "AOT C");

    // FastVM and the JIT leave the awaited value in place and print `expected`.
    assert_eq!(fastvm_print(source), expected, "FastVM");
    assert_eq!(jit_print(source), expected, "JIT");
}

#[test]
fn await_on_a_non_handle_returns_the_value_on_every_engine() {
    // Scalars print the same on every engine, so `print(await v)` must be `v`.
    assert_every_engine_prints("fn main() { print(await 5) }\n", "5\n");
    assert_every_engine_prints("fn main() { print(await \"x\") }\n", "x\n");
    assert_every_engine_prints("fn main() { print(await null) }\n", "null\n");

    // Arrays: FastVM/JIT render an array as an arena ref (`@N`) rather than
    // `[1, 2]` — a pre-existing `io.print` divergence, unrelated to #251 — so
    // the array case is asserted through its length, a scalar every engine
    // agrees on. `len(await [1, 2])` is `2` only if the array (not null)
    // survives the `await`.
    assert_all_backends_agree("fn main() { return len(await [1, 2]) }");
}

// ── #447 / CRUSH-474: an out-of-range or non-Int array write raises on AOT ──
// After #448 the VMs, FastVM and the JIT raise for `a[9] = v` and
// `a["x"] = v`; both AOT backends used to skip the write and carry on. They
// now exit 1 with the VMs' message, on both the `arr_set` capability (what
// Crush source `a[i] = v` and `arr_set(a, i, v)` compile to) and the `arr_set`
// opcode.

/// `a = [1, 2, 3]`, one write, then `a[0]`.
fn write_then_read(write: &str) -> String {
    format!("fn main() {{\n  let a = [1, 2, 3];\n  {write}\n  return a[0];\n}}")
}

/// The AOT Rust and AOT C outcomes for an already-compiled program.
fn aot_outcomes(program: &casm::Program) -> (FastOutcome, FastOutcome) {
    let cc = pick_c_compiler().expect("no C compiler (gcc or clang) available on PATH");
    let compiler = AotCompiler::new();
    let rust = match compiler.compile_casm(program, "arr_set_rust") {
        Ok(so) => run_aot_subprocess(&so),
        Err(e) => FastOutcome::Err(format!("compile failed: {e}")),
    };
    let c = match compiler.compile_c(program, "arr_set_c", cc) {
        Ok(so) => run_aot_subprocess(&so),
        Err(e) => FastOutcome::Err(format!("compile failed: {e}")),
    };
    (rust, c)
}

/// The same program with its one `cap_call "arr_set"` turned into the
/// `arr_set` opcode (same operands: array, index, value).
fn via_arr_set_opcode(source: &str) -> casm::Program {
    let mut program = crush_frontend::compile_crush_source(source).expect("frontend");
    let mut rewritten = 0;
    for f in program.functions.values_mut() {
        for ins in &mut f.body {
            if ins.op == "cap_call"
                && ins.args.get("name").and_then(|n| n.as_str()) == Some("arr_set")
            {
                ins.op = "arr_set".into();
                ins.args = serde_json::json!({});
                rewritten += 1;
            }
        }
    }
    assert_eq!(rewritten, 1, "one arr_set cap_call in {source:?}");
    program
}

/// Both AOT backends exit 1 and print `crush(aot[c]): <want>`.
#[track_caller]
fn assert_aot_write_error(program: &casm::Program, what: &str, want: &str) {
    let (rust, c) = aot_outcomes(program);
    for (backend, prefix, got) in [
        ("AOT Rust", "crush(aot): ", rust),
        ("AOT C", "crush(aotc): ", c),
    ] {
        let FastOutcome::Err(msg) = &got else {
            panic!("{backend}: `{what}` must fail, got {got:?}");
        };
        assert!(
            msg.contains("exited with code Some(1)") && msg.contains(&format!("{prefix}{want}")),
            "{backend}: `{what}`: want exit 1 with {prefix}{want:?}, got {msg:?}"
        );
    }
}

const BAD_WRITES: [(&str, &str); 4] = [
    ("a[9] = 1;", "array index out of range: 9 (len 3)"),
    ("a[-4] = 1;", "array index out of range: -4 (len 3)"),
    ("a[\"x\"] = 1;", "array index must be int, got str"),
    ("a[1.5] = 1;", "array index must be int, got float"),
];

#[test]
fn aot_out_of_range_or_non_int_array_write_is_rejected_like_the_vms() {
    // The float index is checked on AOT only (below): the JIT's float-index
    // write is not pinned by any test yet.
    for (write, _) in BAD_WRITES.iter().filter(|(w, _)| !w.contains("1.5")) {
        assert_all_backends_agree(&write_then_read(write));
    }
    assert_all_backends_agree(&write_then_read("arr_set(a, 9, 1);"));
}

#[test]
fn aot_array_write_errors_carry_the_vm_message_on_the_capability_path() {
    for (write, want) in BAD_WRITES {
        let program =
            crush_frontend::compile_crush_source(&write_then_read(write)).expect("frontend");
        assert_aot_write_error(&program, write, want);
    }
    // An index past i32 used to be truncated to `int` by AOT C's
    // `_wrap_index((int)i, len)`: 2^32 became 0 and overwrote `a[0]`.
    let program = crush_frontend::compile_crush_source(&write_then_read("a[4294967296] = 7;"))
        .expect("frontend");
    assert_aot_write_error(
        &program,
        "a[4294967296] = 7;",
        "array index out of range: 4294967296 (len 3)",
    );
}

#[test]
fn aot_array_write_errors_carry_the_vm_message_on_the_opcode_path() {
    for (write, want) in BAD_WRITES {
        assert_aot_write_error(&via_arr_set_opcode(&write_then_read(write)), write, want);
    }
}

#[test]
fn aot_in_range_and_negative_array_writes_still_land() {
    assert_all_backends_return(&write_then_read("a[0] = 7;"), 7);
    assert_all_backends_return(&write_then_read("a[-3] = 8;"), 8);
    assert_all_backends_return(
        "fn main() {\n  let a = [1, 2, 3];\n  a[-1] = 9;\n  return a[2];\n}",
        9,
    );
}

/// `a.arr_set(i, v)` on a receiver only known at run time lowers to
/// `call_member`, its own AOT arm. It carries the VM's message too, and AOT C
/// no longer truncates the index to `int` there (2^32 overwrote `a[0]`).
#[test]
fn aot_array_write_errors_carry_the_vm_message_on_the_member_call_path() {
    let via_member = |method: &str| {
        format!(
            "fn w(a) {{\n  {method};\n  return 0;\n}}\nfn main() {{\n  let a = [1, 2, 3];\n  w(a);\n  return a[0];\n}}"
        )
    };
    for (call, want) in [
        ("a.arr_set(9, 1)", "array index out of range: 9 (len 3)"),
        ("a.arr_set(-4, 1)", "array index out of range: -4 (len 3)"),
        ("a.arr_set(\"x\", 1)", "array index must be int, got str"),
        ("a.arr_set(1.5, 1)", "array index must be int, got float"),
        (
            "a.arr_set(4294967296, 7)",
            "array index out of range: 4294967296 (len 3)",
        ),
        (
            "a.arr_get(4294967296)",
            "array index out of range: 4294967296 (len 3)",
        ),
    ] {
        let program = crush_frontend::compile_crush_source(&via_member(call)).expect("frontend");
        assert!(
            program
                .functions
                .values()
                .flat_map(|f| &f.body)
                .any(|i| i.op == "call_member"),
            "`{call}` must lower to call_member"
        );
        assert_aot_write_error(&program, call, want);
    }
    assert_all_backends_return(&via_member("a.arr_set(-3, 8)"), 8);
}
