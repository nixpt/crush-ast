//! Cross-thread share-nothing channels (`xchan.*`, Track B).
//!
//! Carries [`crate::parallel::Moved`] values across OS worker threads over
//! `std::sync::{Mutex, Condvar}` with zero external dependencies and zero data
//! races. Blocking sends/receives return [`crate::host::PendingCapOp`] so only
//! the calling green thread parks while other green threads on the same OS
//! thread keep running.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::cosm_rt::KindTable;
use crate::host::{HostCapError, PendingCapOp, PendingPoll};
use crate::parallel::{Moved, move_in_with_kinds, move_out};
use crate::vm::{Value, VmError};

const DEFAULT_XCHAN_CAP: usize = 16;

struct XChanInner {
    cap: usize,
    buf: VecDeque<Moved>,
    closed: bool,
}

pub struct XChannel {
    inner: Mutex<XChanInner>,
    notify: Condvar,
}

impl XChannel {
    fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(XChanInner {
                cap,
                buf: VecDeque::with_capacity(cap.min(64)),
                closed: false,
            }),
            notify: Condvar::new(),
        }
    }

    fn try_recv(&self) -> (Option<Moved>, bool) {
        let mut g = self.inner.lock().unwrap();
        if let Some(v) = g.buf.pop_front() {
            self.notify.notify_one();
            (Some(v), false)
        } else {
            (None, g.closed)
        }
    }

    fn close(&self) {
        let mut g = self.inner.lock().unwrap();
        g.closed = true;
        self.notify.notify_all();
    }
}

/// Shared registry of cross-thread channels (`Arc<XChanRegistry>` is inherited
/// by every OS worker spawned from a VM).
pub struct XChanRegistry {
    next_id: AtomicU64,
    channels: Mutex<HashMap<u64, Arc<XChannel>>>,
}

impl Default for XChanRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl XChanRegistry {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            channels: Mutex::new(HashMap::new()),
        }
    }

    /// `xchan.new(cap?) -> int`: create a bounded cross-thread channel
    /// (defaults to capacity 16; `cap` must be a positive integer).
    pub fn create(&self, args: &[Value]) -> Result<Value, VmError> {
        let cap = match args {
            [] => DEFAULT_XCHAN_CAP,
            [Value::Int(n)] if *n > 0 => *n as usize,
            [other] => {
                return Err(VmError::TypeError {
                    expected: "positive int",
                    got: other.type_name(),
                });
            }
            _ => {
                return Err(VmError::CapArity {
                    cap: "xchan.new".to_string(),
                    expected: 1,
                    got: args.len(),
                });
            }
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.channels
            .lock()
            .unwrap()
            .insert(id, Arc::new(XChannel::new(cap)));
        Ok(Value::Int(id as i64))
    }

    fn get(&self, cap: &str, ch_val: &Value) -> Result<Arc<XChannel>, VmError> {
        let id = match ch_val {
            Value::Int(id) if *id > 0 => *id as u64,
            other => {
                return Err(VmError::TypeError {
                    expected: "xchan id (positive int)",
                    got: other.type_name(),
                });
            }
        };
        self.channels
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| VmError::cap_failed(cap, format!("unknown xchan {id}")))
    }

    /// `xchan.send(ch, val) -> bool` (or parks the calling green thread if full).
    pub fn start_send(&self, args: &[Value]) -> Result<XChanOutcome, VmError> {
        let [ch_val, val] = args else {
            return Err(VmError::CapArity {
                cap: "xchan.send".to_string(),
                expected: 2,
                got: args.len(),
            });
        };
        let ch = self.get("xchan.send", ch_val)?;
        let moved = move_out(val)?;
        let mut g = ch.inner.lock().unwrap();
        if g.closed {
            return Err(VmError::cap_failed("xchan.send", "channel is closed"));
        }
        if g.buf.len() < g.cap {
            g.buf.push_back(moved);
            ch.notify.notify_one();
            return Ok(XChanOutcome::Ready(Value::Bool(true)));
        }
        drop(g);
        let wake_at = Some(Instant::now() + Duration::from_millis(2));
        Ok(XChanOutcome::Pending {
            op: Box::new(PendingXChanSend {
                ch,
                pending: Some(moved),
            }),
            wake_at,
        })
    }

    /// `xchan.recv(ch) -> value` (or parks the calling green thread if empty).
    pub fn start_recv(
        &self,
        args: &[Value],
        kinds: &Rc<KindTable>,
    ) -> Result<XChanOutcome, VmError> {
        let [ch_val] = args else {
            return Err(VmError::CapArity {
                cap: "xchan.recv".to_string(),
                expected: 1,
                got: args.len(),
            });
        };
        let ch = self.get("xchan.recv", ch_val)?;
        match ch.try_recv() {
            (Some(moved), _) => {
                let val = move_in_with_kinds(moved, kinds)?;
                Ok(XChanOutcome::Ready(val))
            }
            (None, true) => Ok(XChanOutcome::Ready(Value::Null)),
            (None, false) => {
                let wake_at = Some(Instant::now() + Duration::from_millis(2));
                Ok(XChanOutcome::Pending {
                    op: Box::new(PendingXChanRecv {
                        ch,
                        kinds: Rc::clone(kinds),
                    }),
                    wake_at,
                })
            }
        }
    }

    /// `xchan.try_recv(ch) -> { ok: bool, value: any, closed: bool }`
    pub fn try_recv(&self, args: &[Value], kinds: &Rc<KindTable>) -> Result<Value, VmError> {
        let [ch_val] = args else {
            return Err(VmError::CapArity {
                cap: "xchan.try_recv".to_string(),
                expected: 1,
                got: args.len(),
            });
        };
        let ch = self.get("xchan.try_recv", ch_val)?;
        match ch.try_recv() {
            (Some(moved), _) => {
                let val = move_in_with_kinds(moved, kinds)?;
                Ok(try_recv_map(true, val, false))
            }
            (None, closed) => Ok(try_recv_map(false, Value::Null, closed)),
        }
    }

    /// `xchan.close(ch) -> null`
    pub fn close(&self, args: &[Value]) -> Result<Value, VmError> {
        let [ch_val] = args else {
            return Err(VmError::CapArity {
                cap: "xchan.close".to_string(),
                expected: 1,
                got: args.len(),
            });
        };
        let ch = self.get("xchan.close", ch_val)?;
        ch.close();
        Ok(Value::Null)
    }
}

pub enum XChanOutcome {
    Ready(Value),
    Pending {
        op: Box<dyn PendingCapOp>,
        wake_at: Option<Instant>,
    },
}

struct PendingXChanSend {
    ch: Arc<XChannel>,
    pending: Option<Moved>,
}

impl PendingCapOp for PendingXChanSend {
    fn poll(&mut self) -> PendingPoll {
        let mut g = self.ch.inner.lock().unwrap();
        if g.closed {
            self.pending = None;
            return PendingPoll::Ready(Err(HostCapError::Message("channel is closed".into())));
        }
        if g.buf.len() < g.cap {
            if let Some(moved) = self.pending.take() {
                g.buf.push_back(moved);
                self.ch.notify.notify_one();
            }
            PendingPoll::Ready(Ok(Some(Value::Bool(true))))
        } else {
            PendingPoll::Pending {
                wake_at: Some(Instant::now() + Duration::from_millis(2)),
            }
        }
    }
}

struct PendingXChanRecv {
    ch: Arc<XChannel>,
    kinds: Rc<KindTable>,
}

impl PendingCapOp for PendingXChanRecv {
    fn poll(&mut self) -> PendingPoll {
        match self.ch.try_recv() {
            (Some(moved), _) => match move_in_with_kinds(moved, &self.kinds) {
                Ok(v) => PendingPoll::Ready(Ok(Some(v))),
                Err(e) => PendingPoll::Ready(Err(HostCapError::Message(e.to_string()))),
            },
            (None, true) => PendingPoll::Ready(Ok(Some(Value::Null))),
            (None, false) => PendingPoll::Pending {
                wake_at: Some(Instant::now() + Duration::from_millis(2)),
            },
        }
    }
}

pub fn is_xchan_cap(cap: &str) -> bool {
    matches!(
        cap,
        "xchan.new" | "xchan.send" | "xchan.recv" | "xchan.try_recv" | "xchan.close"
    )
}

fn try_recv_map(ok: bool, value: Value, closed: bool) -> Value {
    Value::new_map([
        ("ok".to_string(), Value::Bool(ok)),
        ("value".to_string(), value),
        ("closed".to_string(), Value::Bool(closed)),
    ])
}
