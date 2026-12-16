"""CRUSH-PYHOST stage 2: walked Rust (compile_walked("rust", src)) runs in the VM."""
import pytest
import crush_vm


def run(src, **kw):
    return crush_vm.run_blob(crush_vm.compile_walked("rust", src), **kw)


def test_walked_rust_runs_and_prints():
    src = 'fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n-1) + fib(n-2) } }\nfn main() { println!("{}", fib(15)); }'
    assert run(src)["output"].strip() == "610"


def test_walked_rust_declares_only_io_print():
    blob = crush_vm.compile_walked("rust", 'fn main() { println!("a"); }')
    assert crush_vm.blob_caps(blob)[0] == ["io.print"]


def test_walked_rust_cap_denied_without_grant():
    with pytest.raises(RuntimeError, match="CapDenied"):
        run('fn main() { println!("x"); }', allowed_caps=[])


def test_walked_rust_step_quota():
    with pytest.raises(RuntimeError, match="StepQuota"):
        run("fn main() { let mut i = 0; loop { i += 1; } }", max_steps=100000)


def test_walked_rust_call_depth_quota():
    src = "fn f(n: i64) -> i64 { if n == 0 { 0 } else { 1 + f(n - 1) } }\nfn main() { println!(\"{}\", f(100000)); }"
    with pytest.raises(RuntimeError, match="CallDepthQuota"):
        run(src, max_steps=10**8)


@pytest.mark.parametrize("src", [
    'fn main() { let s = std::fs::read_to_string("/etc/hostname").unwrap(); println!("{}", s); }',
    'fn main() { println!("{:?}", std::env::var("HOME")); }',
    'fn main() { let o = std::process::Command::new("id").output(); println!("{:?}", o.is_ok()); }',
    'fn main() { let s = include_str!("/etc/hostname"); println!("{}", s); }',
    'fn main() { println!("{}", env!("HOME")); }',
    'extern "C" { fn getpid() -> i32; }\nfn main() { unsafe { println!("{}", getpid()); } }',
    'fn main() { unsafe { println!("x"); } }',
])
def test_host_reaching_rust_is_rejected_at_compile_time(src):
    with pytest.raises(ValueError, match="compile error"):
        crush_vm.compile_walked("rust", src)
