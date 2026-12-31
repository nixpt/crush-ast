//! Crush host-capability registration for the `tcp.*` API surface.
//!
//! The caps are registered in three independently grantable groups (CRUSH-318),
//! so a host can hand out client sockets without handing out a server:
//!
//! | group | caps | what it lets a program do |
//! |---|---|---|
//! | [`register_client`] | `tcp.connect`, `tcp.tls_wrap` | open outbound connections |
//! | [`register_listen`] | `tcp.listen`, `tcp.accept` | **be a server**: bind a port, take inbound connections |
//! | [`register_io`] | `tcp.send`, `tcp.recv`, `tcp.close`, `tcp.ping` | use a connection id the program already holds |
//!
//! `register_io` carries no authority of its own: an id only exists if a client
//! or listen cap produced it. `crush-run` registers it whenever either of the
//! other two groups is granted (`--tcp`, `--tcp-listen`).
//!
//! All caps share `Arc<Mutex<NetState>>` over the `TcpTransport`,
//! a `HashMap<ConnId, SharedConn>` of live connections, and a listener
//! registry. Caps are synchronous (blocking-accept on the listener
//! side); the async path is wired through `reactor::Source::try_accept`.

#[cfg(feature = "tls")]
use rustls::pki_types::ServerName;
#[cfg(feature = "tls")]
use std::sync::OnceLock;

/// The rustls crypto provider for every TLS config in this crate: *ring*, the
/// only provider the `tls` feature enables. rustls 0.23.48 deprecated it (it has
/// no post-quantum key exchange); `ClientConfig::builder()` picked this same
/// provider implicitly, so naming it keeps the handshake unchanged. Moving to a
/// provider with post-quantum groups is a separate decision.
#[cfg(feature = "tls")]
#[allow(deprecated)]
pub(crate) fn tls_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::ring::default_provider())
}
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// Cache of leaked SNI `&'static str`s, indexed by the originating `&str`.
/// Each distinct SNI is leaked at most once across the program lifetime
/// (vs. once per `TcpTlsWrapCap::call` invocation under the prior
/// `Box::leak`-per-call shape). The leak cost falls from `O(calls)` to
/// `O(distinct SNIs)`; re-parsing via `ServerName::try_from(&str)` is cheap
/// and runs on every call to produce a fresh `ServerName<'static>`.
///
/// Bad (unparseable) SNIs still leak one allocation per crash lifecycle;
/// accepted as a bounded misallocation to keep `call`'s API shape unchanged.
#[cfg(feature = "tls")]
static SNI_CACHE: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();

#[cfg(feature = "tls")]
fn cached_sni(sni: &str) -> &'static str {
    ServerName::try_from(sni).expect("invalid SNI before cache leak");
    let cache = SNI_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().expect("SNI_CACHE mutex poisoned");
    if let Some(&cached) = guard.get(sni) {
        return cached;
    }
    let leaked: &'static str = Box::leak(sni.to_owned().into_boxed_str());
    guard.insert(sni.to_owned(), leaked);
    leaked
}

use crush_vm::host::{HostCapError, HostCapPoll, PendingCapOp, PendingPoll};
use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};
use std::time::{Duration, Instant};

use crate::{
    reactor::Reactor,
    tcp::{TcpConnection, TcpListener, TcpTransport},
    transport::parse_uri,
};

pub type ConnId = i64;
pub type SharedConn = Arc<Mutex<TcpConnection>>;

pub struct NetState {
    pub transport: TcpTransport,
    pub conns: HashMap<ConnId, SharedConn>,
    pub listeners: HashMap<ConnId, Arc<Mutex<TcpListener>>>,
    pub next_id: ConnId,
    /// Bytes of an incomplete UTF-8 character left over from the last
    /// `tcp.recv` on a connection (#507), prepended to the next read.
    pub pending: HashMap<ConnId, Vec<u8>>,
    #[cfg(feature = "tls")]
    pub tls_client_conns: HashMap<
        ConnId,
        std::sync::Arc<
            std::sync::Mutex<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>>,
        >,
    >,
    #[cfg(feature = "tls")]
    pub tls_server_conns: HashMap<
        ConnId,
        std::sync::Arc<
            std::sync::Mutex<rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>>,
        >,
    >,
}

impl NetState {
    pub fn new(reactor: Arc<Reactor>) -> Self {
        Self {
            transport: TcpTransport::new(reactor),
            conns: HashMap::new(),
            listeners: HashMap::new(),
            next_id: 1,
            pending: HashMap::new(),
            #[cfg(feature = "tls")]
            tls_client_conns: HashMap::new(),
            #[cfg(feature = "tls")]
            tls_server_conns: HashMap::new(),
        }
    }
    /// Allocate the next connection id. (Named `alloc_conn`, not
    /// `Iterator::next` — this is an id allocator, not an iteration.)
    pub fn alloc_conn(&mut self) -> ConnId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

/// Construct a fresh `NetState` wrapped in `Arc<Mutex<>>` for sharing across caps.
pub fn build_state(reactor: Arc<Reactor>) -> Arc<Mutex<NetState>> {
    Arc::new(Mutex::new(NetState::new(reactor)))
}

fn str_arg(args: &[Value], i: usize) -> Result<String, String> {
    match args.get(i) {
        Some(Value::Str(s)) => Ok(s.clone()),
        Some(v) => Err(format!("expected str at {i}, got {v:?}")),
        None => Err(format!("missing arg at {i}")),
    }
}

/// `tcp.send`'s payload: text is sent as its UTF-8 bytes, a bytes value as is.
fn payload_arg(args: &[Value], i: usize) -> Result<Vec<u8>, String> {
    match args.get(i) {
        Some(Value::Str(s)) => Ok(s.clone().into_bytes()),
        Some(Value::Bytes(b)) => Ok(b.clone()),
        Some(v) => Err(format!("expected str or bytes at {i}, got {v:?}")),
        None => Err(format!("missing arg at {i}")),
    }
}

/// The optional trailing `opts` map of `tcp.accept` / `tcp.recv` (#507):
/// null/absent, or `{ timeout_ms: N }` with N a positive integer.
fn timeout_opt(cap: &str, args: &[Value], need: usize) -> Result<Option<u64>, String> {
    if args.len() != need && args.len() != need + 1 {
        return Err(format!(
            "{cap}: expected {need} or {} arguments (…, opts?), got {}",
            need + 1,
            args.len()
        ));
    }
    let map = match args.get(need) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Map(m)) => m.borrow(),
        Some(other) => return Err(format!("{cap}: opts must be a map or null, got {other}")),
    };
    let mut timeout = None;
    for (k, v) in map.iter() {
        match (k.as_str(), v) {
            ("timeout_ms", Value::Int(n)) if *n > 0 => timeout = Some(*n as u64),
            ("timeout_ms", Value::Null) => {}
            ("timeout_ms", other) => {
                return Err(format!(
                    "{cap}: opts.timeout_ms must be a positive integer, got {other}"
                ));
            }
            (key, _) => {
                return Err(format!(
                    "{cap}: unknown opts key '{key}' (known: timeout_ms)"
                ));
            }
        }
    }
    Ok(timeout)
}

/// One call's time bound: the tighter of its own `timeout_ms` and what is
/// left of the VM wall budget. A timeout is the call's own (catchable)
/// failure only when `timeout_ms` was the tighter one.
struct Bound {
    deadline: Option<Instant>,
    own_ms: Option<u64>,
}

impl Bound {
    fn new(timeout_ms: Option<u64>, wall_ms: Option<u64>) -> Self {
        let own = match (timeout_ms, wall_ms) {
            (Some(t), Some(w)) => t < w,
            (Some(_), None) => true,
            (None, _) => false,
        };
        let ms = match (timeout_ms, wall_ms) {
            (Some(t), Some(w)) => Some(t.min(w)),
            (t, w) => t.or(w),
        };
        // An unrepresentable instant (an unlimited wall budget) is no deadline.
        let deadline = ms.and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
        Bound {
            deadline,
            own_ms: if own { timeout_ms } else { None },
        }
    }

    fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    fn expired(&self, cap: &str) -> HostCapError {
        match self.own_ms {
            Some(t) => HostCapError::TimedOut {
                timeout_ms: t,
                message: format!("{cap}: timed out after {t} ms"),
            },
            None => HostCapError::Timeout,
        }
    }
}

fn to_call_result(
    r: Result<Option<Value>, HostCapError>,
    cap: &str,
) -> Result<Option<Value>, String> {
    r.map_err(|e| match e {
        HostCapError::Message(m)
        | HostCapError::Network { message: m }
        | HostCapError::TimedOut { message: m, .. } => m,
        HostCapError::Timeout => format!("{cap}: timed out"),
        HostCapError::Exit(code) => format!("{cap}: unexpected exit({code})"),
    })
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// Whether an I/O error is the network itself failing (#808). An allowlist,
/// so anything else (a sandbox's `PermissionDenied`, a bad address, an unknown
/// connection id) stays fatal. `InvalidData` is rustls rejecting the peer's
/// TLS.
fn is_network_failure(e: &std::io::Error) -> bool {
    use std::io::ErrorKind as K;
    matches!(
        e.kind(),
        K::ConnectionRefused
            | K::ConnectionReset
            | K::ConnectionAborted
            | K::BrokenPipe
            | K::NotConnected
            | K::HostUnreachable
            | K::NetworkUnreachable
            | K::NetworkDown
            | K::UnexpectedEof
            | K::TimedOut
            | K::InvalidData
    )
}

/// The error for a failed socket operation: catchable
/// [`HostCapError::Network`] for the network's own failures, else fatal.
fn io_error(context: &str, e: &std::io::Error) -> HostCapError {
    let message = format!("{context}: {e}");
    if is_network_failure(e) {
        HostCapError::Network { message }
    } else {
        HostCapError::Message(message)
    }
}

fn id_arg(args: &[Value], i: usize) -> Result<ConnId, String> {
    match args.get(i) {
        Some(Value::Int(i)) => Ok(*i),
        Some(v) => Err(format!("expected i64 at {i}, got {v:?}")),
        None => Err(format!("missing arg at {i}")),
    }
}

pub struct TcpConnectCap(pub Arc<Mutex<NetState>>);
impl TcpConnectCap {
    fn run(&self, args: &[Value]) -> Result<Option<Value>, HostCapError> {
        let uri = str_arg(args, 0)?;
        let ep = parse_uri(&uri).map_err(|e| format!("tcp.connect: uri: {e}"))?;
        let mut s = self.0.lock().unwrap();
        let conn = s
            .transport
            .connect_endpoint(&ep)
            .map_err(|e| io_error("tcp.connect", &e))?;
        let id = s.alloc_conn();
        s.conns.insert(id, Arc::new(Mutex::new(conn)));
        Ok(Some(Value::Int(id)))
    }
}

impl HostCap for TcpConnectCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.connect".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.run(&args), "tcp.connect")
    }
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        _deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.run(&args)
    }
}

pub struct TcpListenCap(pub Arc<Mutex<NetState>>);
impl HostCap for TcpListenCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.listen".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let uri = str_arg(&args, 0)?;
        let ep = parse_uri(&uri).map_err(|e| format!("tcp.listen: uri: {e}"))?;
        let mut s = self.0.lock().unwrap();
        let listener = s
            .transport
            .listen_endpoint(&ep)
            .map_err(|e| format!("tcp.listen: {e}"))?;
        let id = s.alloc_conn();
        s.listeners.insert(id, Arc::new(Mutex::new(listener)));
        Ok(Some(Value::Int(id)))
    }
}

pub struct TcpAcceptCap(pub Arc<Mutex<NetState>>);
impl TcpAcceptCap {
    fn accept(&self, args: &[Value], wall_ms: Option<u64>) -> Result<Option<Value>, HostCapError> {
        let timeout_ms = timeout_opt("tcp.accept", args, 1)?;
        let listener_id = id_arg(args, 0)?;
        let listener = {
            let s = self.0.lock().unwrap();
            s.listeners
                .get(&listener_id)
                .ok_or_else(|| format!("tcp.accept: unknown listener {listener_id}"))?
                .clone()
        };
        let bound = Bound::new(timeout_ms, wall_ms);
        // The state lock is NOT held across the (polling) accept.
        let tcp_conn = listener
            .lock()
            .unwrap()
            .accept_until(bound.deadline)
            .map_err(|e| io_error("tcp.accept", &e))?
            .ok_or_else(|| bound.expired("tcp.accept"))?;
        let mut s = self.0.lock().unwrap();
        let id = s.alloc_conn();
        s.conns.insert(id, Arc::new(Mutex::new(tcp_conn)));
        Ok(Some(Value::Int(id)))
    }
}
struct PendingAcceptOp {
    state: Arc<Mutex<NetState>>,
    listener: Arc<Mutex<TcpListener>>,
    bound: Bound,
}

impl PendingCapOp for PendingAcceptOp {
    fn poll(&mut self) -> PendingPoll {
        let got = {
            let guard = self.listener.lock().unwrap();
            guard.try_accept_conn()
        };
        match got {
            Ok(Some(tcp_conn)) => {
                let mut s = self.state.lock().unwrap();
                let id = s.alloc_conn();
                s.conns.insert(id, Arc::new(Mutex::new(tcp_conn)));
                PendingPoll::Ready(Ok(Some(Value::Int(id))))
            }
            Ok(None) => {
                if self.bound.remaining().is_some_and(|d| d.is_zero()) {
                    PendingPoll::Ready(Err(self.bound.expired("tcp.accept")))
                } else {
                    let next_poll = Instant::now() + Duration::from_millis(2);
                    let wake_at = match self.bound.deadline {
                        Some(d) => Some(d.min(next_poll)),
                        None => Some(next_poll),
                    };
                    PendingPoll::Pending { wake_at }
                }
            }
            Err(e) => PendingPoll::Ready(Err(io_error("tcp.accept", &e))),
        }
    }
}

impl HostCap for TcpAcceptCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.accept".into(),
            // listener, opts? — checked by `timeout_opt`.
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.accept(&args, None), "tcp.accept")
    }
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.accept(&args, Some(deadline_ms))
    }
    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let timeout_ms = match timeout_opt("tcp.accept", &args, 1) {
            Ok(t) => t,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let listener_id = match id_arg(&args, 0) {
            Ok(id) => id,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let listener = {
            let s = self.0.lock().unwrap();
            match s.listeners.get(&listener_id) {
                Some(l) => l.clone(),
                None => {
                    return HostCapPoll::Ready(Err(format!(
                        "tcp.accept: unknown listener {listener_id}"
                    )
                    .into()));
                }
            }
        };
        let bound = Bound::new(timeout_ms, Some(deadline_ms));
        let mut op = PendingAcceptOp {
            state: Arc::clone(&self.0),
            listener,
            bound,
        };
        match op.poll() {
            PendingPoll::Ready(res) => HostCapPoll::Ready(res),
            PendingPoll::Pending { wake_at } => HostCapPoll::Pending {
                op: Box::new(op),
                wake_at,
            },
        }
    }
}

pub struct TcpSendCap(pub Arc<Mutex<NetState>>);
impl TcpSendCap {
    fn run(&self, args: &[Value]) -> Result<Option<Value>, HostCapError> {
        let id = id_arg(args, 0)?;
        let bytes = payload_arg(args, 1)?;
        #[cfg(feature = "tls")]
        {
            let tls = self.0.lock().unwrap().tls_client_conns.get(&id).cloned();
            if let Some(tls) = tls {
                use std::io::Write;
                let mut g = tls.lock().unwrap();
                g.write_all(&bytes)
                    .and_then(|_| g.flush())
                    .map_err(|e| io_error("tcp.send", &e))?;
                return Ok(Some(Value::Int(bytes.len() as i64)));
            }
            let tls_srv = self.0.lock().unwrap().tls_server_conns.get(&id).cloned();
            if let Some(tls) = tls_srv {
                use std::io::Write;
                let mut g = tls.lock().unwrap();
                g.write_all(&bytes)
                    .and_then(|_| g.flush())
                    .map_err(|e| io_error("tcp.send", &e))?;
                return Ok(Some(Value::Int(bytes.len() as i64)));
            }
        }
        let s = self.0.lock().unwrap();
        let conn = s
            .conns
            .get(&id)
            .ok_or_else(|| format!("tcp.send: unknown conn {id}"))?;
        let n = conn
            .lock()
            .unwrap()
            .blocking_write(&bytes)
            .map_err(|e| io_error("tcp.send", &e))?;
        Ok(Some(Value::Int(n as i64)))
    }
}

impl HostCap for TcpSendCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.send".into(),
            argc: Some(2),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.run(&args), "tcp.send")
    }
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        _deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.run(&args)
    }
}

pub struct TcpRecvCap(pub Arc<Mutex<NetState>>);
impl TcpRecvCap {
    /// One read of up to 16 KiB, bounded by `timeout`.
    fn read_once(
        &self,
        id: ConnId,
        buf: &mut [u8],
        timeout: Option<Duration>,
    ) -> std::io::Result<usize> {
        #[cfg(feature = "tls")]
        {
            let tls = self.0.lock().unwrap().tls_client_conns.get(&id).cloned();
            if let Some(tls) = tls {
                use std::io::Read;
                let mut g = tls.lock().unwrap();
                g.sock
                    .set_read_timeout(timeout.map(|t| t.max(Duration::from_millis(1))))?;
                let n = g.read(buf);
                g.sock.set_read_timeout(None)?;
                return n;
            }
            let tls_srv = self.0.lock().unwrap().tls_server_conns.get(&id).cloned();
            if let Some(tls) = tls_srv {
                use std::io::Read;
                let mut g = tls.lock().unwrap();
                g.sock
                    .set_read_timeout(timeout.map(|t| t.max(Duration::from_millis(1))))?;
                let n = g.read(buf);
                g.sock.set_read_timeout(None)?;
                return n;
            }
        }
        let conn = {
            let s = self.0.lock().unwrap();
            s.conns
                .get(&id)
                .ok_or_else(|| std::io::Error::other(format!("unknown conn {id}")))?
                .clone()
        };
        let guard = conn.lock().unwrap();
        guard.read_timeout(buf, timeout)
    }

    /// Text from the connection (#507). An incomplete UTF-8 character at
    /// the end of a read is kept for the next call instead of failing, and
    /// a read that yields only part of a character reads again, so `""`
    /// still means end of stream. A timed-out read loses nothing.
    fn recv(&self, args: &[Value], wall_ms: Option<u64>) -> Result<Option<Value>, HostCapError> {
        let timeout_ms = timeout_opt("tcp.recv", args, 1)?;
        let id = id_arg(args, 0)?;
        let bound = Bound::new(timeout_ms, wall_ms);
        let mut data = self
            .0
            .lock()
            .unwrap()
            .pending
            .remove(&id)
            .unwrap_or_default();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let left = bound.remaining();
            if left.is_some_and(|d| d.is_zero()) {
                self.0.lock().unwrap().pending.insert(id, data);
                return Err(bound.expired("tcp.recv"));
            }
            let n = match self.read_once(id, &mut buf, left) {
                Ok(n) => n,
                Err(e) if is_timeout(&e) => {
                    self.0.lock().unwrap().pending.insert(id, data);
                    return Err(bound.expired("tcp.recv"));
                }
                Err(e) => return Err(io_error("tcp.recv", &e)),
            };
            if n == 0 {
                if !data.is_empty() {
                    return Err(format!(
                        "tcp.recv: connection closed inside a UTF-8 character ({} byte(s) left)",
                        data.len()
                    )
                    .into());
                }
                return Ok(Some(Value::Str(String::new())));
            }
            data.extend_from_slice(&buf[..n]);
            match std::str::from_utf8(&data) {
                Ok(_) => {
                    return Ok(Some(Value::Str(String::from_utf8(data).expect("checked"))));
                }
                Err(e) if e.error_len().is_some() => {
                    return Err(format!(
                        "tcp.recv: invalid UTF-8 at byte {} of the received text",
                        e.valid_up_to()
                    )
                    .into());
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid == 0 {
                        continue; // only part of one character so far: read more
                    }
                    let tail = data.split_off(valid);
                    self.0.lock().unwrap().pending.insert(id, tail);
                    return Ok(Some(Value::Str(String::from_utf8(data).expect("checked"))));
                }
            }
        }
    }
}
enum RecvSource {
    Plain(SharedConn),
    #[cfg(feature = "tls")]
    TlsClient(Arc<Mutex<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>>>),
    #[cfg(feature = "tls")]
    TlsServer(Arc<Mutex<rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>>>),
}

impl RecvSource {
    fn lookup(state: &NetState, id: ConnId) -> Option<Self> {
        #[cfg(feature = "tls")]
        {
            if let Some(tls) = state.tls_client_conns.get(&id).cloned() {
                return Some(Self::TlsClient(tls));
            }
            if let Some(tls) = state.tls_server_conns.get(&id).cloned() {
                return Some(Self::TlsServer(tls));
            }
        }
        state.conns.get(&id).cloned().map(Self::Plain)
    }

    fn try_read_nonblocking(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(conn) => conn.lock().unwrap().try_read_nonblocking(buf),
            #[cfg(feature = "tls")]
            Self::TlsClient(tls) => {
                use std::io::Read;
                let mut g = tls.lock().unwrap();
                g.sock.set_nonblocking(true)?;
                let res = g.read(buf);
                let _ = g.sock.set_nonblocking(false);
                res
            }
            #[cfg(feature = "tls")]
            Self::TlsServer(tls) => {
                use std::io::Read;
                let mut g = tls.lock().unwrap();
                g.sock.set_nonblocking(true)?;
                let res = g.read(buf);
                let _ = g.sock.set_nonblocking(false);
                res
            }
        }
    }
}

struct PendingRecvOp {
    state: Arc<Mutex<NetState>>,
    source: RecvSource,
    id: ConnId,
    bound: Bound,
    data: Vec<u8>,
}

impl PendingCapOp for PendingRecvOp {
    fn poll(&mut self) -> PendingPoll {
        let mut buf = [0u8; 16 * 1024];
        loop {
            if self.bound.remaining().is_some_and(|d| d.is_zero()) {
                let tail = std::mem::take(&mut self.data);
                if !tail.is_empty() {
                    self.state.lock().unwrap().pending.insert(self.id, tail);
                }
                return PendingPoll::Ready(Err(self.bound.expired("tcp.recv")));
            }
            let read_res = self.source.try_read_nonblocking(&mut buf);
            let n = match read_res {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    let next_poll = Instant::now() + Duration::from_millis(2);
                    let wake_at = match self.bound.deadline {
                        Some(d) => Some(d.min(next_poll)),
                        None => Some(next_poll),
                    };
                    return PendingPoll::Pending { wake_at };
                }
                Err(e) => {
                    let tail = std::mem::take(&mut self.data);
                    if !tail.is_empty() {
                        self.state.lock().unwrap().pending.insert(self.id, tail);
                    }
                    return PendingPoll::Ready(Err(io_error("tcp.recv", &e)));
                }
            };
            if n == 0 {
                if !self.data.is_empty() {
                    return PendingPoll::Ready(Err(format!(
                        "tcp.recv: connection closed inside a UTF-8 character ({} byte(s) left)",
                        self.data.len()
                    )
                    .into()));
                }
                return PendingPoll::Ready(Ok(Some(Value::Str(String::new()))));
            }
            self.data.extend_from_slice(&buf[..n]);
            match std::str::from_utf8(&self.data) {
                Ok(_) => {
                    let s = String::from_utf8(std::mem::take(&mut self.data)).expect("checked");
                    return PendingPoll::Ready(Ok(Some(Value::Str(s))));
                }
                Err(e) if e.error_len().is_some() => {
                    return PendingPoll::Ready(Err(format!(
                        "tcp.recv: invalid UTF-8 at byte {} of the received text",
                        e.valid_up_to()
                    )
                    .into()));
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    if valid == 0 {
                        continue; // only part of one UTF-8 character so far
                    }
                    let tail = self.data.split_off(valid);
                    self.state.lock().unwrap().pending.insert(self.id, tail);
                    let s = String::from_utf8(std::mem::take(&mut self.data)).expect("checked");
                    return PendingPoll::Ready(Ok(Some(Value::Str(s))));
                }
            }
        }
    }
}

impl HostCap for TcpRecvCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.recv".into(),
            // conn, opts? — checked by `timeout_opt`.
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.recv(&args, None), "tcp.recv")
    }
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.recv(&args, Some(deadline_ms))
    }
    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let timeout_ms = match timeout_opt("tcp.recv", &args, 1) {
            Ok(t) => t,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let id = match id_arg(&args, 0) {
            Ok(id) => id,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let (source, data) = {
            let mut s = self.0.lock().unwrap();
            let Some(source) = RecvSource::lookup(&s, id) else {
                return HostCapPoll::Ready(Err(format!("tcp.recv: unknown conn {id}").into()));
            };
            let data = s.pending.remove(&id).unwrap_or_default();
            (source, data)
        };
        let bound = Bound::new(timeout_ms, Some(deadline_ms));
        let mut op = PendingRecvOp {
            state: Arc::clone(&self.0),
            source,
            id,
            bound,
            data,
        };
        match op.poll() {
            PendingPoll::Ready(res) => HostCapPoll::Ready(res),
            PendingPoll::Pending { wake_at } => HostCapPoll::Pending {
                op: Box::new(op),
                wake_at,
            },
        }
    }
}

/// `tcp.recv_bytes(conn, opts?) -> Bytes`: read raw bytes without UTF-8
/// decoding. Returns empty `Bytes` on EOF.
pub struct TcpRecvBytesCap(pub Arc<Mutex<NetState>>);

impl TcpRecvBytesCap {
    fn recv_bytes(
        &self,
        args: &[Value],
        wall_ms: Option<u64>,
    ) -> Result<Option<Value>, HostCapError> {
        let timeout_ms = timeout_opt("tcp.recv_bytes", args, 1)?;
        let id = id_arg(args, 0)?;
        let bound = Bound::new(timeout_ms, wall_ms);
        let mut buf = vec![0u8; 16 * 1024];
        let left = bound.remaining();
        if left.is_some_and(|d| d.is_zero()) {
            return Err(bound.expired("tcp.recv_bytes"));
        }
        let n = {
            #[cfg(feature = "tls")]
            let tls_c = self.0.lock().unwrap().tls_client_conns.get(&id).cloned();
            #[cfg(feature = "tls")]
            let tls_s = self.0.lock().unwrap().tls_server_conns.get(&id).cloned();
            #[cfg(feature = "tls")]
            if let Some(tls) = tls_c {
                use std::io::Read;
                let mut g = tls.lock().unwrap();
                g.sock
                    .set_read_timeout(left.map(|t| t.max(Duration::from_millis(1))))
                    .map_err(|e| format!("tcp.recv_bytes: {e}"))?;
                let res = g.read(&mut buf);
                let _ = g.sock.set_read_timeout(None);
                match res {
                    Ok(n) => n,
                    Err(e) if is_timeout(&e) => return Err(bound.expired("tcp.recv_bytes")),
                    Err(e) => return Err(io_error("tcp.recv_bytes", &e)),
                }
            } else if let Some(tls) = tls_s {
                use std::io::Read;
                let mut g = tls.lock().unwrap();
                g.sock
                    .set_read_timeout(left.map(|t| t.max(Duration::from_millis(1))))
                    .map_err(|e| format!("tcp.recv_bytes: {e}"))?;
                let res = g.read(&mut buf);
                let _ = g.sock.set_read_timeout(None);
                match res {
                    Ok(n) => n,
                    Err(e) if is_timeout(&e) => return Err(bound.expired("tcp.recv_bytes")),
                    Err(e) => return Err(io_error("tcp.recv_bytes", &e)),
                }
            } else {
                let conn = {
                    let s = self.0.lock().unwrap();
                    s.conns
                        .get(&id)
                        .ok_or_else(|| format!("tcp.recv_bytes: unknown conn {id}"))?
                        .clone()
                };
                match conn.lock().unwrap().read_timeout(&mut buf, left) {
                    Ok(n) => n,
                    Err(e) if is_timeout(&e) => return Err(bound.expired("tcp.recv_bytes")),
                    Err(e) => return Err(io_error("tcp.recv_bytes", &e)),
                }
            }
            #[cfg(not(feature = "tls"))]
            {
                let conn = {
                    let s = self.0.lock().unwrap();
                    s.conns
                        .get(&id)
                        .ok_or_else(|| format!("tcp.recv_bytes: unknown conn {id}"))?
                        .clone()
                };
                match conn.lock().unwrap().read_timeout(&mut buf, left) {
                    Ok(n) => n,
                    Err(e) if is_timeout(&e) => return Err(bound.expired("tcp.recv_bytes")),
                    Err(e) => return Err(io_error("tcp.recv_bytes", &e)),
                }
            }
        };
        buf.truncate(n);
        Ok(Some(Value::Bytes(buf)))
    }
}

struct PendingRecvBytesOp {
    source: RecvSource,
    bound: Bound,
}

impl PendingCapOp for PendingRecvBytesOp {
    fn poll(&mut self) -> PendingPoll {
        if self.bound.remaining().is_some_and(|d| d.is_zero()) {
            return PendingPoll::Ready(Err(self.bound.expired("tcp.recv_bytes")));
        }
        let mut buf = vec![0u8; 16 * 1024];
        match self.source.try_read_nonblocking(&mut buf) {
            Ok(n) => {
                buf.truncate(n);
                PendingPoll::Ready(Ok(Some(Value::Bytes(buf))))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let next_poll = Instant::now() + Duration::from_millis(2);
                let wake_at = match self.bound.deadline {
                    Some(d) => Some(d.min(next_poll)),
                    None => Some(next_poll),
                };
                PendingPoll::Pending { wake_at }
            }
            Err(e) => PendingPoll::Ready(Err(io_error("tcp.recv_bytes", &e))),
        }
    }
}

impl HostCap for TcpRecvBytesCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.recv_bytes".into(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.recv_bytes(&args, None), "tcp.recv_bytes")
    }
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.recv_bytes(&args, Some(deadline_ms))
    }
    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let timeout_ms = match timeout_opt("tcp.recv_bytes", &args, 1) {
            Ok(t) => t,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let id = match id_arg(&args, 0) {
            Ok(id) => id,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let source = {
            let s = self.0.lock().unwrap();
            match RecvSource::lookup(&s, id) {
                Some(src) => src,
                None => {
                    return HostCapPoll::Ready(Err(
                        format!("tcp.recv_bytes: unknown conn {id}").into()
                    ));
                }
            }
        };
        let bound = Bound::new(timeout_ms, Some(deadline_ms));
        let mut op = PendingRecvBytesOp { source, bound };
        match op.poll() {
            PendingPoll::Ready(res) => HostCapPoll::Ready(res),
            PendingPoll::Pending { wake_at } => HostCapPoll::Pending {
                op: Box::new(op),
                wake_at,
            },
        }
    }
}

/// `tcp.local_addr(id) -> "ip:port"` for either a listener or a connection.
pub struct TcpLocalAddrCap(pub Arc<Mutex<NetState>>);
impl HostCap for TcpLocalAddrCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.local_addr".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg(&args, 0)?;
        let s = self.0.lock().unwrap();
        if let Some(l) = s.listeners.get(&id) {
            let addr = l
                .lock()
                .unwrap()
                .local_addr()
                .map_err(|e| format!("tcp.local_addr: {e}"))?;
            return Ok(Some(Value::Str(addr.to_string())));
        }
        if let Some(c) = s.conns.get(&id) {
            let addr = c
                .lock()
                .unwrap()
                .local_addr()
                .map_err(|e| format!("tcp.local_addr: {e}"))?;
            return Ok(Some(Value::Str(addr.to_string())));
        }
        #[cfg(feature = "tls")]
        {
            if let Some(tc) = s.tls_client_conns.get(&id) {
                let addr = tc
                    .lock()
                    .unwrap()
                    .get_ref()
                    .local_addr()
                    .map_err(|e| format!("tcp.local_addr: {e}"))?;
                return Ok(Some(Value::Str(addr.to_string())));
            }
            if let Some(ts) = s.tls_server_conns.get(&id) {
                let addr = ts
                    .lock()
                    .unwrap()
                    .get_ref()
                    .local_addr()
                    .map_err(|e| format!("tcp.local_addr: {e}"))?;
                return Ok(Some(Value::Str(addr.to_string())));
            }
        }
        Err(format!("tcp.local_addr: unknown handle {id}"))
    }
}

/// `tcp.peer_addr(conn) -> "ip:port"` for an active TCP connection.
pub struct TcpPeerAddrCap(pub Arc<Mutex<NetState>>);
impl HostCap for TcpPeerAddrCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.peer_addr".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg(&args, 0)?;
        let s = self.0.lock().unwrap();
        if let Some(conn) = s.conns.get(&id) {
            let addr = conn
                .lock()
                .unwrap()
                .peer_addr()
                .map_err(|e| format!("tcp.peer_addr: {e}"))?;
            return Ok(Some(Value::Str(addr.to_string())));
        }
        #[cfg(feature = "tls")]
        {
            if let Some(tc) = s.tls_client_conns.get(&id) {
                let addr = tc
                    .lock()
                    .unwrap()
                    .get_ref()
                    .peer_addr()
                    .map_err(|e| format!("tcp.peer_addr: {e}"))?;
                return Ok(Some(Value::Str(addr.to_string())));
            }
            if let Some(ts) = s.tls_server_conns.get(&id) {
                let addr = ts
                    .lock()
                    .unwrap()
                    .get_ref()
                    .peer_addr()
                    .map_err(|e| format!("tcp.peer_addr: {e}"))?;
                return Ok(Some(Value::Str(addr.to_string())));
            }
        }
        Err(format!("tcp.peer_addr: unknown conn {id}"))
    }
}

/// `net.resolve(host) -> [ip_str, ...]`: DNS hostname resolution.
pub struct NetResolveCap;
impl NetResolveCap {
    fn run(&self, args: &[Value]) -> Result<Option<Value>, HostCapError> {
        use std::net::ToSocketAddrs;
        let host = str_arg(args, 0)?;
        let lookup = if host.contains(':') {
            host.clone()
        } else {
            format!("{host}:0")
        };
        let addrs = lookup.to_socket_addrs().map_err(|e| {
            let message = format!("net.resolve '{host}': {e}");
            if e.kind() == std::io::ErrorKind::InvalidInput {
                HostCapError::Message(message)
            } else {
                HostCapError::Network { message }
            }
        })?;
        let mut seen = Vec::new();
        for addr in addrs {
            let ip = addr.ip().to_string();
            if !seen.contains(&ip) {
                seen.push(ip);
            }
        }
        Ok(Some(Value::new_array(
            seen.into_iter().map(Value::Str).collect(),
        )))
    }
}

impl HostCap for NetResolveCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "net.resolve".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.run(&args), "net.resolve")
    }
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        _deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.run(&args)
    }
}

pub struct TcpCloseCap(pub Arc<Mutex<NetState>>);
impl HostCap for TcpCloseCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.close".into(),
            argc: Some(1),
            returns: false,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg(&args, 0)?;
        let mut s = self.0.lock().unwrap();
        s.conns.remove(&id);
        s.pending.remove(&id);
        #[cfg(feature = "tls")]
        {
            s.tls_client_conns.remove(&id);
            s.tls_server_conns.remove(&id);
        }
        Ok(None)
    }
}

pub struct TcpPingCap;
impl HostCap for TcpPingCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.ping".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        Ok(Some(Value::Str("pong".to_string())))
    }
}

/// Outbound sockets: `tcp.connect` and (with the `tls` feature) `tcp.tls_wrap`.
/// Granted by `crush-run --tcp`.
pub fn register_client(caps: &mut HostCaps, state: Arc<Mutex<NetState>>) {
    caps.register(Box::new(TcpConnectCap(Arc::clone(&state))));
    caps.register(Box::new(NetResolveCap));
    #[cfg(feature = "tls")]
    caps.register(Box::new(TcpTlsWrapCap::new(state)));
    #[cfg(not(feature = "tls"))]
    let _ = state;
}

/// Server sockets: `tcp.listen`, `tcp.accept`, and (with `tls`) `tcp.tls_accept`.
pub fn register_listen(caps: &mut HostCaps, state: Arc<Mutex<NetState>>) {
    caps.register(Box::new(TcpListenCap(Arc::clone(&state))));
    caps.register(Box::new(TcpAcceptCap(Arc::clone(&state))));
    #[cfg(feature = "tls")]
    caps.register(Box::new(TcpTlsAcceptCap(state)));
    #[cfg(not(feature = "tls"))]
    let _ = state;
}

/// Operations on an existing connection id: `tcp.send`, `tcp.recv`,
/// `tcp.recv_bytes`, `tcp.local_addr`, `tcp.peer_addr`, `tcp.close`, `tcp.ping`.
pub fn register_io(caps: &mut HostCaps, state: Arc<Mutex<NetState>>) {
    caps.register(Box::new(TcpPingCap));
    caps.register(Box::new(TcpSendCap(Arc::clone(&state))));
    caps.register(Box::new(TcpRecvCap(Arc::clone(&state))));
    caps.register(Box::new(TcpRecvBytesCap(Arc::clone(&state))));
    caps.register(Box::new(TcpLocalAddrCap(Arc::clone(&state))));
    caps.register(Box::new(TcpPeerAddrCap(Arc::clone(&state))));
    caps.register(Box::new(TcpCloseCap(state)));
}

/// Register every `tcp.*` HostCap (client + listen + io), ungated. For hosts
/// that apply their own policy; `crush-run` uses the three group functions.
pub fn register(caps: &mut HostCaps, state: Arc<Mutex<NetState>>) {
    register_io(caps, Arc::clone(&state));
    register_client(caps, Arc::clone(&state));
    register_listen(caps, state);
}

#[cfg(feature = "tls")]
pub struct TcpTlsWrapCap {
    state: std::sync::Arc<std::sync::Mutex<NetState>>,
    /// Optional additional trust anchors.
    ///
    /// When non-empty, `handshake()` places them in the client `RootCertStore`
    /// ALONGSIDE `webpki_roots::TLS_SERVER_ROOTS`. Tests use this to inject the
    /// In-process self-signed cert so the smoke-test handshake validates
    /// locally. Production callers leave it empty. Crate-internal
    /// visibility (production); the integration test in `tests/tls_smoke.rs`
    /// routes through the public `TcpTlsWrapCap::with_extra_roots(...)`
    /// constructor rather than reading this field directly.
    pub(crate) extra_roots: Vec<rustls::pki_types::CertificateDer<'static>>,
}

#[cfg(feature = "tls")]
impl TcpTlsWrapCap {
    pub fn new(state: std::sync::Arc<std::sync::Mutex<NetState>>) -> Self {
        Self {
            state,
            extra_roots: Vec::new(),
        }
    }

    /// Construct with extra trust anchors (used by tests for self-signed certs;
    /// would also be used by production callers that want to bundle an
    /// enterprise CA at startup).
    pub fn with_extra_roots(
        state: std::sync::Arc<std::sync::Mutex<NetState>>,
        extra_roots: Vec<rustls::pki_types::CertificateDer<'static>>,
    ) -> Self {
        Self { state, extra_roots }
    }

    /// Drive a synchronous rustls client handshake on the connection referenced by
    /// `conn_id`. The original `TcpConnection` is REMOVED from `state.conns`; the
    /// upgraded `rustls::StreamOwned<ClientConnection, TcpStream>` is stored under
    /// a fresh `ConnId` in `state.tls_client_conns`. Does NOT perform any
    /// application-layer round-trip — that is the caller's responsibility.
    fn handshake(
        state: &std::sync::Arc<std::sync::Mutex<NetState>>,
        conn_id: ConnId,
        sni: &'static str,
        extra_roots: &[rustls::pki_types::CertificateDer<'static>],
    ) -> Result<ConnId, HostCapError> {
        use rustls::pki_types::ServerName;

        let mut roots = rustls::RootCertStore::empty();
        // Mozilla root store (production path).
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        // Test / enterprise extra anchors (none for production callers).
        for r in extra_roots {
            roots
                .add(r.clone())
                .map_err(|e| format!("extra trust anchor: {e}"))?;
        }
        let config = rustls::ClientConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("protocol versions: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let server_name =
            ServerName::try_from(sni).map_err(|e| format!("invalid SNI `{sni}`: {e}"))?;

        // Take the original conn out of state.conns; clone the TcpStream; drop
        // the lock; drive the handshake; re-take the lock to alloc + insert.
        let shared = {
            let mut g = state
                .lock()
                .map_err(|e| format!("state lock poisoned: {e}"))?;
            g.conns
                .remove(&conn_id)
                .ok_or_else(|| format!("conn-id {conn_id} not registered in state.conns"))?
        };

        let stream = shared
            .lock()
            .map_err(|e| format!("conn lock poisoned: {e}"))?
            .clone_stream()
            .map_err(|e| format!("clone_stream: {e}"))?;

        let conn = rustls::ClientConnection::new(std::sync::Arc::new(config), server_name)
            .map_err(|e| format!("client conn init: {e}"))?;
        let mut owned = rustls::StreamOwned::new(conn, stream);
        while owned.conn.is_handshaking() {
            // rustls 0.23: complete_io() lives on the connection, not on StreamOwned.
            // We pass `&mut owned.sock` (the in-crate TcpStream) for it to drive.
            owned
                .conn
                .complete_io(&mut owned.sock)
                .map_err(|e| io_error("handshake io", &e))?;
        }

        // Single critical section: alloc next_id + insert tls_client_conns.
        let new_id = {
            let mut g = state
                .lock()
                .map_err(|e| format!("state lock poisoned: {e}"))?;
            let id = g.alloc_conn();
            g.tls_client_conns
                .insert(id, std::sync::Arc::new(std::sync::Mutex::new(owned)));
            id
        };
        Ok(new_id)
    }
}

#[cfg(feature = "tls")]
impl TcpTlsWrapCap {
    fn run(&self, args: &[Value]) -> Result<Option<Value>, HostCapError> {
        let conn_id = match args.first() {
            Some(Value::Int(i)) => *i,
            _ => {
                return Err("tcp.tls_wrap: arg 0 must be Int (conn-id)"
                    .to_string()
                    .into());
            }
        };
        let sni = match args.get(1) {
            Some(Value::Str(s)) => s.clone(),
            _ => {
                return Err("tcp.tls_wrap: arg 1 must be Str (SNI hostname)"
                    .to_string()
                    .into());
            }
        };
        // rustls 0.23 requires `ServerName<'static>` for `ClientConnection::new`.
        // The cap receives an owned String from the bytecode argument; we leak the
        // `&str` into 'static storage so the borrow survives into the connection.
        // Phase-5 hardening: cache `ServerName<'static>` per distinct sni string
        // rather than calling `Box::leak` per cap call.
        let sni_static: &'static str = cached_sni(&sni);
        let new_id = Self::handshake(&self.state, conn_id, sni_static, &self.extra_roots)?;
        Ok(Some(Value::Int(new_id)))
    }
}

#[cfg(feature = "tls")]
impl HostCap for TcpTlsWrapCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.tls_wrap".into(),
            argc: Some(2),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.run(&args), "tcp.tls_wrap")
    }
    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        _deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.run(&args)
    }
}

/// `tcp.tls_accept(conn, cert_pem, key_pem) -> int`: upgrade an accepted TCP
/// connection to server-side TLS using PEM certificate chain + private key.
#[cfg(feature = "tls")]
pub struct TcpTlsAcceptCap(pub Arc<Mutex<NetState>>);

#[cfg(feature = "tls")]
impl TcpTlsAcceptCap {
    fn prepare_handshake(
        &self,
        args: &[Value],
    ) -> Result<(ConnId, rustls::ServerConnection, std::net::TcpStream), HostCapError> {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};

        let conn_id = id_arg(args, 0).map_err(HostCapError::Message)?;
        let cert_pem = str_arg(args, 1).map_err(HostCapError::Message)?;
        let key_pem = str_arg(args, 2).map_err(HostCapError::Message)?;

        let certs: Vec<CertificateDer<'static>> =
            CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| {
                    HostCapError::Message(format!("tcp.tls_accept: invalid cert PEM: {e}"))
                })?;
        if certs.is_empty() {
            return Err(HostCapError::Message(
                "tcp.tls_accept: no certificates found in cert_pem".into(),
            ));
        }
        let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
            .map_err(|e| HostCapError::Message(format!("tcp.tls_accept: invalid key PEM: {e}")))?;

        let config = rustls::ServerConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| HostCapError::Message(format!("tcp.tls_accept: protocol versions: {e}")))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| HostCapError::Message(format!("tcp.tls_accept: server cert/key: {e}")))?;

        let shared_conn = {
            let g = self.0.lock().unwrap();
            g.conns.get(&conn_id).cloned().ok_or_else(|| {
                HostCapError::Message(format!("tcp.tls_accept: unknown conn {conn_id}"))
            })?
        };
        let raw_stream = shared_conn
            .lock()
            .unwrap()
            .clone_stream()
            .map_err(|e| HostCapError::Message(format!("tcp.tls_accept: clone stream: {e}")))?;
        let srv_conn = rustls::ServerConnection::new(std::sync::Arc::new(config))
            .map_err(|e| HostCapError::Message(format!("tcp.tls_accept: ServerConnection: {e}")))?;
        Ok((conn_id, srv_conn, raw_stream))
    }

    fn finish_handshake(
        state: &Arc<Mutex<NetState>>,
        conn_id: ConnId,
        srv_conn: rustls::ServerConnection,
        raw_stream: std::net::TcpStream,
    ) -> Value {
        let owned = rustls::StreamOwned::new(srv_conn, raw_stream);
        let mut g = state.lock().unwrap();
        // Remove the raw connection (matching client handshake()) so writes to
        // the old id cannot corrupt the TLS stream and closing the TLS id
        // actually closes the underlying socket.
        g.conns.remove(&conn_id);
        let new_id = g.alloc_conn();
        g.tls_server_conns
            .insert(new_id, std::sync::Arc::new(std::sync::Mutex::new(owned)));
        Value::Int(new_id)
    }

    fn accept_inner(
        &self,
        args: &[Value],
        deadline_ms: Option<u64>,
    ) -> Result<Option<Value>, HostCapError> {
        let (conn_id, mut srv_conn, mut raw_stream) = self.prepare_handshake(args)?;
        raw_stream
            .set_nonblocking(false)
            .map_err(|e| HostCapError::Message(format!("tcp.tls_accept: set_nonblocking: {e}")))?;
        let deadline = deadline_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
        while srv_conn.is_handshaking() {
            if let Some(dl) = deadline {
                let rem = dl.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    let _ = raw_stream.set_read_timeout(None);
                    let _ = raw_stream.set_write_timeout(None);
                    return Err(HostCapError::Timeout);
                }
                let _ = raw_stream.set_read_timeout(Some(rem));
                let _ = raw_stream.set_write_timeout(Some(rem));
            }
            match srv_conn.complete_io(&mut raw_stream) {
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        let _ = raw_stream.set_read_timeout(None);
                        let _ = raw_stream.set_write_timeout(None);
                        return Err(HostCapError::Timeout);
                    }
                }
                Err(e) => {
                    let _ = raw_stream.set_read_timeout(None);
                    let _ = raw_stream.set_write_timeout(None);
                    return Err(io_error("tcp.tls_accept: handshake", &e));
                }
            }
        }
        let _ = raw_stream.set_read_timeout(None);
        let _ = raw_stream.set_write_timeout(None);
        Ok(Some(Self::finish_handshake(
            &self.0, conn_id, srv_conn, raw_stream,
        )))
    }
}

#[cfg(feature = "tls")]
struct PendingTlsAcceptOp {
    state: Arc<Mutex<NetState>>,
    conn_id: ConnId,
    srv_conn: Option<rustls::ServerConnection>,
    raw_stream: Option<std::net::TcpStream>,
    bound: Bound,
}

#[cfg(feature = "tls")]
impl PendingCapOp for PendingTlsAcceptOp {
    fn poll(&mut self) -> PendingPoll {
        let Some(srv_conn) = self.srv_conn.as_mut() else {
            return PendingPoll::Ready(Err(HostCapError::Message(
                "tcp.tls_accept: polled after completion".into(),
            )));
        };
        let Some(raw_stream) = self.raw_stream.as_mut() else {
            return PendingPoll::Ready(Err(HostCapError::Message(
                "tcp.tls_accept: polled after completion".into(),
            )));
        };
        while srv_conn.is_handshaking() {
            if self.bound.remaining().is_some_and(|d| d.is_zero()) {
                return PendingPoll::Ready(Err(self.bound.expired("tcp.tls_accept")));
            }
            match srv_conn.complete_io(raw_stream) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if self.bound.remaining().is_some_and(|d| d.is_zero()) {
                        return PendingPoll::Ready(Err(self.bound.expired("tcp.tls_accept")));
                    }
                    let next_poll = Instant::now() + Duration::from_millis(2);
                    let wake_at = match self.bound.deadline {
                        Some(d) => Some(d.min(next_poll)),
                        None => Some(next_poll),
                    };
                    return PendingPoll::Pending { wake_at };
                }
                Err(e) => {
                    return PendingPoll::Ready(Err(io_error("tcp.tls_accept: handshake", &e)));
                }
            }
        }
        let srv_conn = self.srv_conn.take().expect("checked");
        let raw_stream = self.raw_stream.take().expect("checked");
        if let Err(e) = raw_stream.set_nonblocking(false) {
            return PendingPoll::Ready(Err(HostCapError::Message(format!(
                "tcp.tls_accept: set_nonblocking: {e}"
            ))));
        }
        let val =
            TcpTlsAcceptCap::finish_handshake(&self.state, self.conn_id, srv_conn, raw_stream);
        PendingPoll::Ready(Ok(Some(val)))
    }
}

#[cfg(feature = "tls")]
impl HostCap for TcpTlsAcceptCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "tcp.tls_accept".into(),
            argc: Some(3),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        to_call_result(self.accept_inner(&args, None), "tcp.tls_accept")
    }

    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        self.accept_inner(&args, Some(deadline_ms))
    }

    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let (conn_id, srv_conn, raw_stream) = match self.prepare_handshake(&args) {
            Ok(parts) => parts,
            Err(e) => return HostCapPoll::Ready(Err(e)),
        };
        if let Err(e) = raw_stream.set_nonblocking(true) {
            return HostCapPoll::Ready(Err(HostCapError::Message(format!(
                "tcp.tls_accept: set_nonblocking: {e}"
            ))));
        }
        let bound = Bound::new(None, Some(deadline_ms));
        let mut op = PendingTlsAcceptOp {
            state: Arc::clone(&self.0),
            conn_id,
            srv_conn: Some(srv_conn),
            raw_stream: Some(raw_stream),
            bound,
        };
        match op.poll() {
            PendingPoll::Ready(res) => HostCapPoll::Ready(res),
            PendingPoll::Pending { wake_at } => HostCapPoll::Pending {
                op: Box::new(op),
                wake_at,
            },
        }
    }
}

#[cfg(test)]
mod host_essentials_net_tests {
    use super::*;

    #[test]
    fn tcp_ephemeral_port_local_addr_recv_bytes_and_dns_resolve() {
        let mut caps = HostCaps::new();
        crate::register(&mut caps);
        let listen = caps.get("tcp.listen").unwrap();
        let local_addr = caps.get("tcp.local_addr").unwrap();
        let connect = caps.get("tcp.connect").unwrap();
        let accept = caps.get("tcp.accept").unwrap();
        let send = caps.get("tcp.send").unwrap();
        let recv_bytes = caps.get("tcp.recv_bytes").unwrap();
        let peer_addr = caps.get("tcp.peer_addr").unwrap();
        let resolve = caps.get("net.resolve").unwrap();

        let listener_id = listen
            .call(vec![Value::Str("tcp://127.0.0.1:0".into())])
            .unwrap()
            .unwrap();
        let Some(Value::Str(bound)) = local_addr.call(vec![listener_id.clone()]).unwrap() else {
            panic!("expected bound addr");
        };
        assert!(!bound.ends_with(":0"));
        let client_id = connect
            .call(vec![Value::Str(format!("tcp://{bound}"))])
            .unwrap()
            .unwrap();
        let server_id = accept.call(vec![listener_id]).unwrap().unwrap();
        let Some(Value::Str(peer)) = peer_addr.call(vec![server_id.clone()]).unwrap() else {
            panic!("expected peer addr");
        };
        assert!(peer.starts_with("127.0.0.1:"));

        let payload = vec![0xFFu8, 0x00, 0xDE, 0xAD, 0xBE, 0xEF];
        send.call(vec![client_id, Value::Bytes(payload.clone())])
            .unwrap();
        assert_eq!(
            recv_bytes.call(vec![server_id]).unwrap().unwrap(),
            Value::Bytes(payload)
        );
        let Value::Array(ips) = resolve
            .call(vec![Value::Str("127.0.0.1".into())])
            .unwrap()
            .unwrap()
        else {
            panic!("expected array");
        };
        assert_eq!(ips.borrow().as_slice(), &[Value::Str("127.0.0.1".into())]);
    }

    #[cfg(feature = "tls")]
    #[test]
    fn tcp_tls_accept_and_tls_wrap_roundtrip() {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let cert_pem = cert.cert.pem();
        let key_pem = cert.key_pair.serialize_pem();
        let cert_der = cert.cert.der().clone();

        let state = crate::new_state();
        let mut srv_caps = HostCaps::new();
        crate::register_listen(&mut srv_caps, Arc::clone(&state));
        crate::register_io(&mut srv_caps, Arc::clone(&state));

        let listener_id = srv_caps
            .get("tcp.listen")
            .unwrap()
            .call(vec![Value::Str("tcp://127.0.0.1:0".into())])
            .unwrap()
            .unwrap();
        let Some(Value::Str(bound)) = srv_caps
            .get("tcp.local_addr")
            .unwrap()
            .call(vec![listener_id.clone()])
            .unwrap()
        else {
            panic!("expected bound addr");
        };
        let Value::Int(lid) = listener_id else {
            panic!("expected int id");
        };
        let srv_state = Arc::clone(&state);
        let srv_thread = std::thread::spawn(move || {
            let accept = TcpAcceptCap(Arc::clone(&srv_state));
            let tls_accept = TcpTlsAcceptCap(Arc::clone(&srv_state));
            let recv = TcpRecvCap(Arc::clone(&srv_state));
            let send = TcpSendCap(Arc::clone(&srv_state));
            let conn_id = accept.call(vec![Value::Int(lid)]).unwrap().unwrap();
            let tls_id = tls_accept
                .call(vec![
                    conn_id.clone(),
                    Value::Str(cert_pem),
                    Value::Str(key_pem),
                ])
                .unwrap()
                .unwrap();
            // Raw conn must be removed after TLS upgrade, and local/peer_addr work on TLS id.
            assert!(
                send.call(vec![conn_id, Value::Str("corrupt".into())])
                    .is_err(),
                "raw conn id must be removed after tcp.tls_accept"
            );
            assert!(
                TcpLocalAddrCap(Arc::clone(&srv_state))
                    .call(vec![tls_id.clone()])
                    .is_ok()
            );
            assert!(
                TcpPeerAddrCap(Arc::clone(&srv_state))
                    .call(vec![tls_id.clone()])
                    .is_ok()
            );
            let msg = recv.call(vec![tls_id.clone()]).unwrap().unwrap();
            send.call(vec![tls_id, msg]).unwrap();
        });

        let client_state = crate::new_state();
        let connect = TcpConnectCap(Arc::clone(&client_state));
        let tls_wrap = TcpTlsWrapCap::with_extra_roots(Arc::clone(&client_state), vec![cert_der]);
        let send = TcpSendCap(Arc::clone(&client_state));
        let recv = TcpRecvCap(Arc::clone(&client_state));

        let raw_id = connect
            .call(vec![Value::Str(format!("tcp://{bound}"))])
            .unwrap()
            .unwrap();
        let tls_id = tls_wrap
            .call(vec![raw_id, Value::Str("localhost".into())])
            .unwrap()
            .unwrap();
        send.call(vec![tls_id.clone(), Value::Str("secret-tls".into())])
            .unwrap();
        assert_eq!(
            recv.call(vec![tls_id]).unwrap().unwrap(),
            Value::Str("secret-tls".into())
        );
        srv_thread.join().unwrap();
    }

    #[cfg(feature = "tls")]
    #[test]
    fn tcp_tls_accept_honors_wall_deadline() {
        let rcgen::CertifiedKey { cert, key_pair } =
            rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert_pem = cert.pem();
        let key_pem = key_pair.serialize_pem();

        let state = crate::new_state();
        let mut srv_caps = HostCaps::new();
        crate::register_listen(&mut srv_caps, Arc::clone(&state));
        crate::register_io(&mut srv_caps, Arc::clone(&state));

        let listener_id = srv_caps
            .get("tcp.listen")
            .unwrap()
            .call(vec![Value::Str("tcp://127.0.0.1:0".into())])
            .unwrap()
            .unwrap();
        let Some(Value::Str(bound)) = srv_caps
            .get("tcp.local_addr")
            .unwrap()
            .call(vec![listener_id.clone()])
            .unwrap()
        else {
            panic!("expected bound addr");
        };

        // Silent client: connects and sends nothing.
        let _silent = std::net::TcpStream::connect(&bound).unwrap();
        let accept = TcpAcceptCap(Arc::clone(&state));
        let tls_accept = TcpTlsAcceptCap(Arc::clone(&state));
        let conn_id = accept.call(vec![listener_id]).unwrap().unwrap();

        let start = Instant::now();
        let err = tls_accept
            .call_with_deadline(
                vec![conn_id, Value::Str(cert_pem), Value::Str(key_pem)],
                150,
            )
            .unwrap_err();
        assert!(
            matches!(err, HostCapError::Timeout),
            "expected Timeout, got {err:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "tcp.tls_accept should time out promptly, took {:?}",
            start.elapsed()
        );
    }
}

#[cfg(test)]
mod async_tcp_tests {
    use super::*;

    /// Track A proof: a single Crush VM runs a spawned TCP server (`tcp.accept`,
    /// `tcp.recv`, `tcp.send`) and a TCP client on the main green thread
    /// concurrently without deadlocking the OS thread.
    #[test]
    fn tcp_accept_and_recv_run_concurrently_across_green_threads() {
        // Reserve a free loopback port, then drop the std listener before binding via tcp.listen.
        let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
        let port = probe.local_addr().expect("addr").port();
        drop(probe);
        let uri = format!("tcp://127.0.0.1:{port}");

        let src = format!(
            "\
.func main
    PUSH_STR \"{uri}\"
    CAP_CALL \"tcp.listen\" 1
    STORE 0
    LOAD 0
    PUSH_STR \"server\"
    SPAWN 1
    STORE 1
    YIELD
    PUSH_STR \"{uri}\"
    CAP_CALL \"tcp.connect\" 1
    STORE 2
    LOAD 2
    PUSH_STR \"ping\"
    CAP_CALL \"tcp.send\" 2
    POP
    LOAD 2
    CAP_CALL \"tcp.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 2
    CAP_CALL \"tcp.close\" 1
    POP
    LOAD 1
    AWAIT
    POP
    HALT
.func server
    STORE 0
    LOAD 0
    CAP_CALL \"tcp.accept\" 1
    STORE 1
    LOAD 1
    CAP_CALL \"tcp.recv\" 1
    STORE 2
    LOAD 1
    LOAD 2
    CAP_CALL \"tcp.send\" 2
    POP
    LOAD 1
    CAP_CALL \"tcp.close\" 1
    POP
    RET"
        );
        let prog = crush_vm::assemble(
            &src,
            Some(&[
                "tcp.listen",
                "tcp.accept",
                "tcp.connect",
                "tcp.send",
                "tcp.recv",
                "tcp.close",
                "io.print",
            ]),
            None,
        )
        .expect("assemble");
        let mut caps = HostCaps::new();
        crate::register(&mut caps);
        let quotas = crush_vm::Quotas {
            max_wall_time_ms: 5_000,
            ..Default::default()
        };
        let res = crush_vm::run_with_caps(&prog, &quotas, Some(&caps)).expect("run");
        assert_eq!(res.output, "ping\n");
    }

    /// Track A proof for #643's `tcp.recv_bytes`: a spawned TCP server calling
    /// `tcp.accept` + `tcp.recv_bytes` and a client on the main green thread
    /// run concurrently in one VM without deadlocking.
    #[test]
    fn tcp_recv_bytes_runs_concurrently_across_green_threads() {
        let src = "\
.func main
    PUSH_STR \"tcp://127.0.0.1:0\"
    CAP_CALL \"tcp.listen\" 1
    STORE 0
    LOAD 0
    CAP_CALL \"tcp.local_addr\" 1
    STORE 3
    LOAD 0
    PUSH_STR \"server\"
    SPAWN 1
    STORE 1
    YIELD
    PUSH_STR \"tcp://\"
    LOAD 3
    ADD
    CAP_CALL \"tcp.connect\" 1
    STORE 2
    LOAD 2
    PUSH_STR \"raw-bytes\"
    CAP_CALL \"tcp.send\" 2
    POP
    LOAD 2
    CAP_CALL \"tcp.recv_bytes\" 1
    DUP
    CAP_CALL \"io.print\" 1
    LOAD 2
    CAP_CALL \"tcp.close\" 1
    POP
    LOAD 1
    AWAIT
    POP
    HALT
.func server
    STORE 0
    LOAD 0
    CAP_CALL \"tcp.accept\" 1
    STORE 1
    LOAD 1
    CAP_CALL \"tcp.recv_bytes\" 1
    STORE 2
    LOAD 1
    LOAD 2
    CAP_CALL \"tcp.send\" 2
    POP
    LOAD 1
    CAP_CALL \"tcp.close\" 1
    POP
    RET";
        let prog = crush_vm::assemble(
            src,
            Some(&[
                "tcp.listen",
                "tcp.local_addr",
                "tcp.accept",
                "tcp.connect",
                "tcp.send",
                "tcp.recv_bytes",
                "tcp.close",
                "io.print",
            ]),
            None,
        )
        .expect("assemble");
        let mut caps = HostCaps::new();
        crate::register(&mut caps);
        let quotas = crush_vm::Quotas {
            max_wall_time_ms: 5_000,
            ..Default::default()
        };
        let res = crush_vm::run_with_caps(&prog, &quotas, Some(&caps)).expect("run");
        assert_eq!(res.output, "<9 bytes>\n");
        assert_eq!(res.stack, vec![Value::Bytes(b"raw-bytes".to_vec())]);
    }

    /// Track A proof for #643's `tcp.tls_accept`: while a spawned server green
    /// thread is parked in `tcp.tls_accept` waiting for a delayed TLS client,
    /// the main green thread continues making progress instead of stalling,
    /// and once the client completes the handshake the server echoes over TLS
    /// via non-blocking `tcp.recv` + `tcp.send`.
    #[cfg(feature = "tls")]
    #[test]
    fn tcp_tls_accept_does_not_block_sibling_green_thread() {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let cert_pem = cert.cert.pem();
        let key_pem = cert.key_pair.serialize_pem();
        let cert_der = cert.cert.der().clone();

        let state = crate::new_state();
        let mut caps = HostCaps::new();
        super::register(&mut caps, Arc::clone(&state));

        let listener_id = caps
            .get("tcp.listen")
            .unwrap()
            .call(vec![Value::Str("tcp://127.0.0.1:0".into())])
            .unwrap()
            .unwrap();
        let Some(Value::Str(bound)) = caps
            .get("tcp.local_addr")
            .unwrap()
            .call(vec![listener_id.clone()])
            .unwrap()
        else {
            panic!("expected bound addr");
        };
        let Value::Int(lid) = listener_id else {
            panic!("expected int id");
        };

        // Background OS-thread TLS client: connects immediately (so tcp.accept
        // finishes and server enters tcp.tls_accept), waits 60ms before sending
        // ClientHello so tcp.tls_accept MUST park in Pending, then sends "tls-ok".
        let client_handle = std::thread::spawn(move || {
            let client_state = crate::new_state();
            let connect = TcpConnectCap(Arc::clone(&client_state));
            let tls_wrap =
                TcpTlsWrapCap::with_extra_roots(Arc::clone(&client_state), vec![cert_der]);
            let send = TcpSendCap(Arc::clone(&client_state));
            let recv = TcpRecvCap(Arc::clone(&client_state));

            let raw_id = connect
                .call(vec![Value::Str(format!("tcp://{bound}"))])
                .unwrap()
                .unwrap();
            std::thread::sleep(Duration::from_millis(60));
            let tls_id = tls_wrap
                .call(vec![raw_id, Value::Str("localhost".into())])
                .unwrap()
                .unwrap();
            send.call(vec![tls_id.clone(), Value::Str("tls-ok".into())])
                .unwrap();
            let echoed = recv.call(vec![tls_id]).unwrap().unwrap();
            assert_eq!(echoed, Value::Str("tls-ok".into()));
        });

        let cert_lit = serde_json::to_string(&cert_pem).expect("escape cert");
        let key_lit = serde_json::to_string(&key_pem).expect("escape key");
        let src = format!(
            "\
.func main
    PUSH {lid}
    PUSH_STR \"server\"
    SPAWN 1
    STORE 0
    YIELD
    PUSH_STR \"sibling-ran\"
    CAP_CALL \"io.print\" 1
    LOAD 0
    AWAIT
    POP
    HALT
.func server
    STORE 0
    LOAD 0
    CAP_CALL \"tcp.accept\" 1
    STORE 1
    LOAD 1
    PUSH_STR {cert_lit}
    PUSH_STR {key_lit}
    CAP_CALL \"tcp.tls_accept\" 3
    STORE 2
    LOAD 2
    CAP_CALL \"tcp.recv\" 1
    STORE 3
    LOAD 2
    LOAD 3
    CAP_CALL \"tcp.send\" 2
    POP
    LOAD 2
    CAP_CALL \"tcp.close\" 1
    POP
    PUSH_STR \"server-done\"
    CAP_CALL \"io.print\" 1
    RET"
        );
        let prog = crush_vm::assemble(
            &src,
            Some(&[
                "tcp.accept",
                "tcp.tls_accept",
                "tcp.recv",
                "tcp.send",
                "tcp.close",
                "io.print",
            ]),
            None,
        )
        .expect("assemble");
        let quotas = crush_vm::Quotas {
            max_wall_time_ms: 5_000,
            ..Default::default()
        };
        let res = crush_vm::run_with_caps(&prog, &quotas, Some(&caps)).expect("run");
        client_handle.join().unwrap();
        // Sibling green thread MUST print BEFORE server finishes the delayed TLS handshake.
        assert_eq!(res.output, "sibling-ran\nserver-done\n");
    }

    /// `tcp.tls_accept` via `start_async` honors the wall-clock deadline when a
    /// client connects and never sends a ClientHello.
    #[cfg(feature = "tls")]
    #[test]
    fn tcp_tls_accept_start_async_honors_wall_deadline() {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert_pem = cert.cert.pem();
        let key_pem = cert.key_pair.serialize_pem();

        let state = crate::new_state();
        let mut caps = HostCaps::new();
        super::register(&mut caps, Arc::clone(&state));
        let listener_id = caps
            .get("tcp.listen")
            .unwrap()
            .call(vec![Value::Str("tcp://127.0.0.1:0".into())])
            .unwrap()
            .unwrap();
        let Some(Value::Str(bound)) = caps
            .get("tcp.local_addr")
            .unwrap()
            .call(vec![listener_id.clone()])
            .unwrap()
        else {
            panic!("expected bound addr");
        };
        let _silent = std::net::TcpStream::connect(&bound).unwrap();
        let accept = TcpAcceptCap(Arc::clone(&state));
        let tls_accept = TcpTlsAcceptCap(Arc::clone(&state));
        let conn_id = accept.call(vec![listener_id]).unwrap().unwrap();

        let start = Instant::now();
        let poll = tls_accept.start_async(
            vec![conn_id, Value::Str(cert_pem), Value::Str(key_pem)],
            120,
        );
        let mut op = match poll {
            HostCapPoll::Pending { op, .. } => op,
            HostCapPoll::Ready(other) => panic!("expected Pending, got {other:?}"),
        };
        let err = loop {
            match op.poll() {
                PendingPoll::Ready(Err(e)) => break e,
                PendingPoll::Ready(Ok(v)) => panic!("expected timeout error, got {v:?}"),
                PendingPoll::Pending { .. } => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        assert!(
            matches!(err, HostCapError::Timeout),
            "expected Timeout, got {err:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "start_async tls_accept should time out promptly, took {:?}",
            start.elapsed()
        );
    }
}
