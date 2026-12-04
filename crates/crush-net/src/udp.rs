//! Non-blocking UDP socket capabilities (`udp.bind`, `udp.send_to`,
//! `udp.recv_from`, `udp.local_addr`, `udp.close` — Tier 1).

use std::collections::HashMap;
use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crush_vm::host::{HostCapError, HostCapPoll, PendingCapOp, PendingPoll};
use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};

#[derive(Default)]
pub struct UdpState {
    next_id: i64,
    sockets: HashMap<i64, Arc<UdpSocket>>,
}

impl UdpState {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            sockets: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

pub type SharedUdpState = Arc<Mutex<UdpState>>;

pub fn new_udp_state() -> SharedUdpState {
    Arc::new(Mutex::new(UdpState::new()))
}

fn id_arg(cap: &str, args: &[Value], i: usize) -> Result<i64, String> {
    match args.get(i) {
        Some(Value::Int(n)) if *n > 0 => Ok(*n),
        Some(other) => Err(format!("{cap}: expected positive int handle, got {other}")),
        None => Err(format!("{cap}: missing handle argument")),
    }
}

fn parse_timeout_opt(cap: &str, args: &[Value], idx: usize) -> Result<Option<u64>, String> {
    if args.len() != idx && args.len() != idx + 1 {
        return Err(format!(
            "{cap}: expected {idx} or {} arguments, got {}",
            idx + 1,
            args.len()
        ));
    }
    let map = match args.get(idx) {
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
                    "{cap}: opts.timeout_ms must be a positive int, got {other}"
                ));
            }
            (key, _) => {
                return Err(format!("{cap}: unknown opts key '{key}' (known: timeout_ms)"));
            }
        }
    }
    Ok(timeout)
}

/// `udp.bind(addr) -> int`: bind a UDP socket to `"ip:port"` (supports `:0`).
pub struct UdpBindCap(pub SharedUdpState);
impl HostCap for UdpBindCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "udp.bind".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let Value::Str(addr) = &args[0] else {
            return Err(format!(
                "udp.bind: expected address string, got {}",
                args[0].type_name()
            ));
        };
        let addr = addr.strip_prefix("udp://").unwrap_or(addr);
        let sock = UdpSocket::bind(addr).map_err(|e| format!("udp.bind '{addr}': {e}"))?;
        sock.set_nonblocking(true)
            .map_err(|e| format!("udp.bind: set_nonblocking: {e}"))?;
        let mut s = self.0.lock().unwrap();
        let id = s.alloc_id();
        s.sockets.insert(id, Arc::new(sock));
        Ok(Some(Value::Int(id)))
    }
}

/// `udp.send_to(id, addr, data) -> int`: send `Str` or `Bytes` datagram.
pub struct UdpSendToCap(pub SharedUdpState);
impl HostCap for UdpSendToCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "udp.send_to".into(),
            argc: Some(3),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("udp.send_to", &args, 0)?;
        let Value::Str(addr) = &args[1] else {
            return Err(format!(
                "udp.send_to: expected target address string, got {}",
                args[1].type_name()
            ));
        };
        let addr = addr.strip_prefix("udp://").unwrap_or(addr);
        let payload: Vec<u8> = match &args[2] {
            Value::Bytes(b) => b.clone(),
            Value::Str(s) => s.as_bytes().to_vec(),
            other => {
                return Err(format!(
                    "udp.send_to: expected str or bytes, got {}",
                    other.type_name()
                ));
            }
        };
        let sock = self
            .0
            .lock()
            .unwrap()
            .sockets
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("udp.send_to: unknown socket {id}"))?;
        let n = sock
            .send_to(&payload, addr)
            .map_err(|e| format!("udp.send_to '{addr}': {e}"))?;
        Ok(Some(Value::Int(n as i64)))
    }
}

/// `udp.recv_from(id, opts?) -> { data: Bytes, addr: str }`: receive one
/// datagram (non-blocking via `start_async`).
pub struct UdpRecvFromCap(pub SharedUdpState);

struct PendingUdpRecv {
    sock: Arc<UdpSocket>,
    deadline: Option<Instant>,
    own_timeout_ms: Option<u64>,
}

impl PendingCapOp for PendingUdpRecv {
    fn poll(&mut self) -> PendingPoll {
        let mut buf = vec![0u8; 65_535];
        match self.sock.recv_from(&mut buf) {
            Ok((n, peer)) => {
                buf.truncate(n);
                let map = Value::new_map([
                    ("data".to_string(), Value::Bytes(buf)),
                    ("addr".to_string(), Value::Str(peer.to_string())),
                ]);
                PendingPoll::Ready(Ok(Some(map)))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if self.deadline.is_some_and(|d| Instant::now() >= d) {
                    let err = match self.own_timeout_ms {
                        Some(ms) => HostCapError::TimedOut {
                            timeout_ms: ms,
                            message: format!("udp.recv_from: timed out after {ms} ms"),
                        },
                        None => HostCapError::Timeout,
                    };
                    return PendingPoll::Ready(Err(err));
                }
                let next_poll = Instant::now() + Duration::from_millis(2);
                let wake_at = match self.deadline {
                    Some(d) => Some(d.min(next_poll)),
                    None => Some(next_poll),
                };
                PendingPoll::Pending { wake_at }
            }
            Err(e) => PendingPoll::Ready(Err(format!("udp.recv_from: {e}").into())),
        }
    }
}

impl HostCap for UdpRecvFromCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "udp.recv_from".into(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let timeout_ms = parse_timeout_opt("udp.recv_from", &args, 1)?;
        let id = id_arg("udp.recv_from", &args, 0)?;
        let sock = self
            .0
            .lock()
            .unwrap()
            .sockets
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("udp.recv_from: unknown socket {id}"))?;
        let deadline = timeout_ms.and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
        let mut buf = vec![0u8; 65_535];
        loop {
            match sock.recv_from(&mut buf) {
                Ok((n, peer)) => {
                    buf.truncate(n);
                    return Ok(Some(Value::new_map([
                        ("data".to_string(), Value::Bytes(buf)),
                        ("addr".to_string(), Value::Str(peer.to_string())),
                    ])));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        return Err(format!(
                            "udp.recv_from: timed out after {} ms",
                            timeout_ms.unwrap_or(0)
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(format!("udp.recv_from: {e}")),
            }
        }
    }
    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let timeout_ms = match parse_timeout_opt("udp.recv_from", &args, 1) {
            Ok(t) => t,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let id = match id_arg("udp.recv_from", &args, 0) {
            Ok(id) => id,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let Some(sock) = self.0.lock().unwrap().sockets.get(&id).cloned() else {
            return HostCapPoll::Ready(Err(format!("udp.recv_from: unknown socket {id}").into()));
        };
        let own = timeout_ms.is_some_and(|t| t < deadline_ms);
        let effective_ms = timeout_ms.map_or(deadline_ms, |t| t.min(deadline_ms));
        let deadline = Instant::now().checked_add(Duration::from_millis(effective_ms));
        let mut op = PendingUdpRecv {
            sock,
            deadline,
            own_timeout_ms: if own { timeout_ms } else { None },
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

/// `udp.local_addr(id) -> "ip:port"`
pub struct UdpLocalAddrCap(pub SharedUdpState);
impl HostCap for UdpLocalAddrCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "udp.local_addr".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("udp.local_addr", &args, 0)?;
        let sock = self
            .0
            .lock()
            .unwrap()
            .sockets
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("udp.local_addr: unknown socket {id}"))?;
        let addr = sock
            .local_addr()
            .map_err(|e| format!("udp.local_addr: {e}"))?;
        Ok(Some(Value::Str(addr.to_string())))
    }
}

/// `udp.close(id) -> null`
pub struct UdpCloseCap(pub SharedUdpState);
impl HostCap for UdpCloseCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "udp.close".into(),
            argc: Some(1),
            returns: false,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("udp.close", &args, 0)?;
        self.0.lock().unwrap().sockets.remove(&id);
        Ok(None)
    }
}

pub fn register_udp(caps: &mut HostCaps) {
    let state = new_udp_state();
    caps.register(Box::new(UdpBindCap(Arc::clone(&state))));
    caps.register(Box::new(UdpSendToCap(Arc::clone(&state))));
    caps.register(Box::new(UdpRecvFromCap(Arc::clone(&state))));
    caps.register(Box::new(UdpLocalAddrCap(Arc::clone(&state))));
    caps.register(Box::new(UdpCloseCap(state)));
}
