//! Cooperative green-thread channels (`chan.*`) shared by the native
//! scheduler and `PortableVm`.
//!
//! Zero external dependencies, 100% deterministic, and WASM-compatible.
//! Supports both unbuffered rendezvous (`cap == 0`) and bounded FIFO buffers
//! (`cap > 0`).

use std::collections::{HashMap, VecDeque};

use crate::vm::{Value, VmError};

struct Channel {
    cap: usize,
    buf: VecDeque<Value>,
    closed: bool,
    recv_waiters: VecDeque<usize>,
    send_waiters: VecDeque<(usize, Value)>,
}

/// Action the scheduler must take after `ChannelTable::send`.
pub enum ChanSendAction {
    /// Value was buffered; sender continues with `Value::Bool(true)`.
    Buffered,
    /// Value was handed straight to a parked receiver; sender continues with
    /// `Value::Bool(true)` and `receiver_tid` wakes with `value`.
    DeliverTo { receiver_tid: usize, value: Value },
    /// Channel is full (or unbuffered with no waiting receiver); park sender.
    Park,
}

/// Action the scheduler must take after `ChannelTable::recv`.
pub enum ChanRecvAction {
    /// Received `value` immediately; optionally wake a parked sender with
    /// `Value::Bool(true)`.
    Received {
        value: Value,
        wake_sender: Option<usize>,
    },
    /// Channel is closed and empty; receiver continues with `Value::Null`.
    Closed,
    /// Channel is open and empty; park receiver.
    Park,
}

/// Waiters woken by `ChannelTable::close`.
pub struct ChanCloseAction {
    /// Parked receivers that wake with `Value::Null`.
    pub wake_receivers: Vec<usize>,
    /// Parked senders that fail with `chan.send: channel is closed`.
    pub fail_senders: Vec<usize>,
}

/// Per-VM table of green-thread channels.
#[derive(Default)]
pub struct ChannelTable {
    next_id: u64,
    channels: HashMap<u64, Channel>,
}

impl ChannelTable {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            channels: HashMap::new(),
        }
    }

    /// `chan.new(cap?) -> int`: create a channel (`cap = 0` by default).
    pub fn create(&mut self, args: &[Value]) -> Result<Value, VmError> {
        let cap = match args {
            [] => 0usize,
            [Value::Int(n)] if *n >= 0 => *n as usize,
            [other] => {
                return Err(VmError::TypeError {
                    expected: "non-negative int",
                    got: other.type_name(),
                });
            }
            _ => {
                return Err(VmError::CapArity {
                    cap: "chan.new".to_string(),
                    expected: 1,
                    got: args.len(),
                });
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        self.channels.insert(
            id,
            Channel {
                cap,
                buf: VecDeque::with_capacity(cap.min(64)),
                closed: false,
                recv_waiters: VecDeque::new(),
                send_waiters: VecDeque::new(),
            },
        );
        Ok(Value::Int(id as i64))
    }

    /// `chan.send(ch, val) -> bool`
    pub fn send(
        &mut self,
        args: &[Value],
        sender_tid: usize,
    ) -> Result<(u64, ChanSendAction), VmError> {
        let [ch_val, val] = args else {
            return Err(VmError::CapArity {
                cap: "chan.send".to_string(),
                expected: 2,
                got: args.len(),
            });
        };
        let ch_id = need_chan_id(ch_val)?;
        let ch = self.channels.get_mut(&ch_id).ok_or_else(|| {
            VmError::cap_failed("chan.send", format!("unknown channel {ch_id}"))
        })?;
        if ch.closed {
            return Err(VmError::cap_failed("chan.send", "channel is closed"));
        }
        if let Some(receiver_tid) = ch.recv_waiters.pop_front() {
            return Ok((
                ch_id,
                ChanSendAction::DeliverTo {
                    receiver_tid,
                    value: val.clone(),
                },
            ));
        }
        if ch.buf.len() < ch.cap {
            ch.buf.push_back(val.clone());
            return Ok((ch_id, ChanSendAction::Buffered));
        }
        ch.send_waiters.push_back((sender_tid, val.clone()));
        Ok((ch_id, ChanSendAction::Park))
    }

    /// `chan.recv(ch) -> value`
    pub fn recv(
        &mut self,
        args: &[Value],
        receiver_tid: usize,
    ) -> Result<(u64, ChanRecvAction), VmError> {
        let [ch_val] = args else {
            return Err(VmError::CapArity {
                cap: "chan.recv".to_string(),
                expected: 1,
                got: args.len(),
            });
        };
        let ch_id = need_chan_id(ch_val)?;
        let ch = self.channels.get_mut(&ch_id).ok_or_else(|| {
            VmError::cap_failed("chan.recv", format!("unknown channel {ch_id}"))
        })?;
        if let Some(value) = ch.buf.pop_front() {
            let wake_sender = ch.send_waiters.pop_front().map(|(tid, sval)| {
                ch.buf.push_back(sval);
                tid
            });
            return Ok((ch_id, ChanRecvAction::Received { value, wake_sender }));
        }
        if let Some((tid, value)) = ch.send_waiters.pop_front() {
            return Ok((
                ch_id,
                ChanRecvAction::Received {
                    value,
                    wake_sender: Some(tid),
                },
            ));
        }
        if ch.closed {
            return Ok((ch_id, ChanRecvAction::Closed));
        }
        ch.recv_waiters.push_back(receiver_tid);
        Ok((ch_id, ChanRecvAction::Park))
    }

    /// `chan.try_recv(ch) -> { ok: bool, value: any, closed: bool }`
    pub fn try_recv(&mut self, args: &[Value]) -> Result<(Value, Option<usize>), VmError> {
        let [ch_val] = args else {
            return Err(VmError::CapArity {
                cap: "chan.try_recv".to_string(),
                expected: 1,
                got: args.len(),
            });
        };
        let ch_id = need_chan_id(ch_val)?;
        let ch = self.channels.get_mut(&ch_id).ok_or_else(|| {
            VmError::cap_failed("chan.try_recv", format!("unknown channel {ch_id}"))
        })?;
        if let Some(value) = ch.buf.pop_front() {
            let wake_sender = ch.send_waiters.pop_front().map(|(tid, sval)| {
                ch.buf.push_back(sval);
                tid
            });
            return Ok((try_recv_map(true, value, false), wake_sender));
        }
        if let Some((tid, value)) = ch.send_waiters.pop_front() {
            return Ok((try_recv_map(true, value, false), Some(tid)));
        }
        Ok((try_recv_map(false, Value::Null, ch.closed), None))
    }

    /// `chan.close(ch) -> null`
    pub fn close(&mut self, args: &[Value]) -> Result<ChanCloseAction, VmError> {
        let [ch_val] = args else {
            return Err(VmError::CapArity {
                cap: "chan.close".to_string(),
                expected: 1,
                got: args.len(),
            });
        };
        let ch_id = need_chan_id(ch_val)?;
        let ch = self.channels.get_mut(&ch_id).ok_or_else(|| {
            VmError::cap_failed("chan.close", format!("unknown channel {ch_id}"))
        })?;
        ch.closed = true;
        let wake_receivers = ch.recv_waiters.drain(..).collect();
        let fail_senders = ch.send_waiters.drain(..).map(|(tid, _)| tid).collect();
        Ok(ChanCloseAction {
            wake_receivers,
            fail_senders,
        })
    }
}

pub fn is_chan_cap(cap: &str) -> bool {
    matches!(
        cap,
        "chan.new" | "chan.send" | "chan.recv" | "chan.try_recv" | "chan.close"
    )
}

fn need_chan_id(v: &Value) -> Result<u64, VmError> {
    match v {
        Value::Int(id) if *id > 0 => Ok(*id as u64),
        other => Err(VmError::TypeError {
            expected: "channel id (positive int)",
            got: other.type_name(),
        }),
    }
}

fn try_recv_map(ok: bool, value: Value, closed: bool) -> Value {
    Value::new_map([
        ("ok".to_string(), Value::Bool(ok)),
        ("value".to_string(), value),
        ("closed".to_string(), Value::Bool(closed)),
    ])
}
