//! #808: a failure of the network itself (refused, reset, DNS, TLS) is
//! catchable; a missing grant or a bad argument stays fatal. Loopback only
//! (the DNS case uses the reserved `.invalid` domain).
#![cfg(all(feature = "net", feature = "tcp", feature = "tcp-tls"))]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use crush_lang_sdk::HostCapsBuilder;
use crush_vm::fastvm::{Capability, FastError, FastVM, FastYield, Hal, lower_program};
use crush_vm::host::{HostCapError, HostCaps};
use crush_vm::memory::Arena;
use crush_vm::vm::VmError;
use crush_vm::{PortableVm, Quotas, RuntimeValue};

fn caps() -> HostCaps {
    HostCapsBuilder::new()
        .net(true)
        .net_max_response_bytes(4096)
        .tcp(true)
        .build()
}

type Run = fn(&str, HostCaps) -> Result<String, VmError>;

fn scheduler(source: &str, caps: HostCaps) -> Result<String, VmError> {
    let prog = crush_lang_sdk::compile::compile_crush_source(source).expect("compile");
    crush_vm::run_with_caps(&prog, &Quotas::default(), Some(&caps)).map(|r| r.output)
}

fn portable(source: &str, caps: HostCaps) -> Result<String, VmError> {
    let prog = crush_lang_sdk::compile::compile_crush_source(source).expect("compile");
    let mut vm = PortableVm::new(prog);
    vm.set_host_caps(caps);
    // PortableVm also gates `net.*` as privileged.
    vm.set_privileged_allowed(true);
    vm.run().map(|r| r.output)
}

const ENGINES: [(&str, Run); 2] = [("scheduler", scheduler), ("PortableVm", portable)];

fn in_try(body: &str) -> String {
    format!("fn main() {{\n try {{\n {body}\n print(\"ran\")\n }} catch e {{ print(e) }}\n}}\n")
}

/// Every engine catches `body`'s failure, and the caught text starts with the
/// call's name and contains `cause`.
fn assert_caught(body: &str, cap: &str, cause: &str) {
    for (engine, run) in ENGINES {
        let out = run(&in_try(body), caps())
            .unwrap_or_else(|e| panic!("{engine}: `{body}` was not caught: {e}"));
        // A caught fault prints as `error(<message>)`.
        assert!(
            out.starts_with(&format!("error({cap}: ")),
            "{engine}: {out}"
        );
        assert!(out.contains(cause), "{engine}: {out}");
    }
}

#[test]
fn a_refused_connection_is_caught() {
    assert_caught(
        r#"net.http_request("GET", "http://127.0.0.1:1/x", null, null)"#,
        "net.http_request",
        "Connection refused",
    );
    assert_caught(
        r#"net.http_get("http://127.0.0.1:1/x")"#,
        "net.http_get",
        "Connection refused",
    );
    assert_caught(
        r#"tcp.connect("tcp://127.0.0.1:1")"#,
        "tcp.connect",
        "Connection refused",
    );
}

#[test]
fn a_name_that_does_not_resolve_is_caught() {
    assert_caught(
        r#"net.http_get("http://no-such-host.invalid/")"#,
        "net.http_get",
        "Dns Failed",
    );
    assert_caught(
        r#"net.resolve("no-such-host.invalid")"#,
        "net.resolve",
        "no-such-host.invalid",
    );
}

/// A loopback server that runs `serve` on each connection.
fn server(serve: fn(TcpStream)) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            serve(stream.unwrap());
        }
    });
    addr
}

#[test]
fn a_reset_connection_is_caught() {
    // Closing with unread data in the receive buffer sends a RST.
    let addr = server(|stream| {
        let _ = stream.peek(&mut [0u8; 1]);
    });
    assert_caught(
        &format!("let c = tcp.connect(\"tcp://{addr}\")\n tcp.send(c, \"hello\")\n tcp.recv(c)"),
        "tcp.recv",
        "reset",
    );
}

#[test]
fn a_response_cut_short_is_caught() {
    let addr = server(|mut stream| {
        let _ = stream.read(&mut [0u8; 1024]);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nab");
    });
    assert_caught(
        &format!("net.http_get(\"http://{addr}/\")"),
        "net.http_get",
        "failed to read response",
    );
}

#[test]
fn a_failed_tls_handshake_is_caught() {
    let addr = server(|mut stream| {
        let _ = stream.read(&mut [0u8; 1024]);
        let _ = stream.write_all(b"this is not TLS\r\n");
    });
    assert_caught(
        &format!("let c = tcp.connect(\"tcp://{addr}\")\n tcp.tls_wrap(c, \"localhost\")"),
        "tcp.tls_wrap",
        "handshake",
    );
}

#[test]
fn uncaught_it_ends_the_run_with_the_call_and_cause() {
    for (engine, run) in ENGINES {
        for (call, cap) in [
            (r#"net.http_get("http://127.0.0.1:1/x")"#, "net.http_get"),
            (r#"tcp.connect("tcp://127.0.0.1:1")"#, "tcp.connect"),
        ] {
            let err = run(&format!("fn main() {{\n {call}\n}}\n"), caps()).unwrap_err();
            assert!(
                matches!(err, VmError::CapNetwork { .. }),
                "{engine}: {err:?}"
            );
            let text = err.to_string();
            assert!(text.starts_with(&format!("{cap}: ")), "{engine}: {text}");
            assert!(text.contains("Connection refused"), "{engine}: {text}");
        }
    }
}

#[test]
fn without_the_grant_it_stays_fatal() {
    for (engine, run) in ENGINES {
        for call in [
            r#"net.http_get("http://127.0.0.1:1/x")"#,
            r#"tcp.connect("tcp://127.0.0.1:1")"#,
        ] {
            let err = run(&in_try(call), HostCapsBuilder::new().build()).unwrap_err();
            assert!(
                matches!(err, VmError::UnknownCap(_) | VmError::CapDenied(_)),
                "{engine}: {err:?}"
            );
        }
    }
}

#[test]
fn a_bad_argument_stays_fatal() {
    for (engine, run) in ENGINES {
        for call in [
            r#"net.http_get("nope://127.0.0.1:1/")"#,
            r#"net.http_get("not a url")"#,
            r#"tcp.connect("127.0.0.1:1")"#,
            r#"tcp.send(99, "x")"#,
            r#"tcp.recv(99)"#,
        ] {
            let err = run(&in_try(call), caps()).unwrap_err();
            assert!(
                matches!(err, VmError::CapFailed { .. }),
                "{engine}: `{call}`: {err:?}"
            );
        }
    }
}

/// FastVM has no host-cap table: an embedder's own `Capability` raises the
/// same `HostCapError::Network`.
#[derive(Debug)]
struct Unreachable;
impl Capability for Unreachable {
    fn name(&self) -> &str {
        "test.connect"
    }
    fn call(
        &self,
        _arena: &mut Arena,
        _args: Vec<RuntimeValue>,
        _hal: Arc<dyn Hal>,
    ) -> anyhow::Result<RuntimeValue> {
        Err(HostCapError::Network {
            message: "test.connect: Connection refused".to_string(),
        }
        .into())
    }
}

#[derive(Debug)]
struct NoHal;
impl Hal for NoHal {}

fn fastvm(source: &str) -> FastYield {
    let casm = crush_frontend::compile_crush_source(source).expect("frontend");
    let lowered = lower_program(&casm).expect("lower");
    let caps: Vec<Arc<dyn Capability>> = vec![Arc::new(Unreachable)];
    FastVM::new(lowered, caps, Arc::new(NoHal)).run(100_000)
}

#[test]
fn fastvm_catches_an_embedders_network_failure() {
    let caught = fastvm(
        "fn main() {\n try {\n test.connect()\n } catch e {\n return e\n }\n return \"ran\"\n}\n",
    );
    assert_eq!(
        caught,
        FastYield::Finished(Some(RuntimeValue::String(
            "test.connect: Connection refused".to_string()
        )))
    );
    let uncaught = fastvm("fn main() {\n test.connect()\n}\n");
    assert!(
        matches!(uncaught, FastYield::Error(FastError::CapNetwork { .. })),
        "{uncaught:?}"
    );
}
