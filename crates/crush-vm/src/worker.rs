//! Share-nothing OS worker threads (`thread.spawn` / `thread.join`, Track B).
//!
//! Each worker runs a full green-thread scheduler on its own OS thread, shares
//! the parent's [`crate::xchan::XChanRegistry`], inherits the parent's
//! wall-clock deadline (`wall::current()`), and receives either pure built-ins
//! (default) or a strictly attenuated subset of the parent's [`HostCaps`].
//!
//! `thread.join(handle)` returns a [`PendingCapOp`] when the worker is still
//! running, so only the calling green thread parks (Track C M:N composition).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::bytecode::Program;
use crate::cosm_rt::KindTable;
use crate::host::{HostCapError, HostCaps, PendingCapOp, PendingPoll};
use crate::parallel::{Moved, Mover, Unmover, move_in_with_kinds, move_out};
use crate::vm::{Quotas, Value, VmError};
use crate::xchan::XChanRegistry;

/// Outcome produced by a finished OS worker thread.
pub type WorkerOutcome = Result<(String, Moved), VmError>;

struct WorkerSlot {
    outcome: Arc<Mutex<Option<WorkerOutcome>>>,
    handle: Option<JoinHandle<()>>,
}

/// Per-VM table of spawned OS worker threads.
///
/// Joining on `Drop` guarantees no detached worker threads leak past the end
/// of a VM run.
#[derive(Default)]
pub struct WorkerTable {
    next_id: u64,
    workers: HashMap<u64, WorkerSlot>,
}

impl Drop for WorkerTable {
    fn drop(&mut self) {
        for (_, mut slot) in self.workers.drain() {
            if let Some(h) = slot.handle.take() {
                let _ = h.join();
            }
        }
    }
}

pub enum JoinOutcome {
    Ready {
        output: String,
        value: Value,
    },
    Pending {
        op: Box<dyn PendingCapOp>,
        wake_at: Option<Instant>,
    },
}

impl WorkerTable {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            workers: HashMap::new(),
        }
    }

    /// `thread.spawn(fn, args?, opts?) -> int`
    pub fn spawn(
        &mut self,
        args: &[Value],
        program: &Program,
        quotas: &Quotas,
        host_caps: Option<&HostCaps>,
        xchans: &Arc<XChanRegistry>,
    ) -> Result<Value, VmError> {
        if args.is_empty() || args.len() > 3 {
            return Err(VmError::CapArity {
                cap: "thread.spawn".to_string(),
                expected: 1,
                got: args.len(),
            });
        }
        let fn_args: Vec<Value> = match args.get(1) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a) | Value::Vector(a)) => a.borrow().clone(),
            Some(Value::Tuple(t)) => t.clone(),
            Some(other) => {
                return Err(VmError::TypeError {
                    expected: "array",
                    got: other.type_name(),
                });
            }
        };
        let requested_caps = parse_spawn_caps(args.get(2))?;
        let func = crate::vm::callable(&args[0], fn_args.len())?;

        // Deep-copy captures + arguments into Send-safe `Moved`.
        let mut mover = Mover::default();
        let moved_captured = func
            .captured
            .iter()
            .map(|c| mover.out(c))
            .collect::<Result<Vec<_>, _>>()?;
        let moved_args = fn_args
            .iter()
            .map(|a| mover.out(a))
            .collect::<Result<Vec<_>, _>>()?;

        // Strict capability attenuation: worker only gets pure caps by default,
        // or the intersection of `opts.caps`, parent's `host_caps`, and `quotas`.
        let (worker_prog, worker_host_caps) =
            attenuate_worker(program, quotas, host_caps, &requested_caps);

        let fn_name = func.name.clone();
        let worker_quotas = quotas.clone();
        let worker_xchans = Arc::clone(xchans);
        let parent_deadline = crate::wall::current();
        let outcome = Arc::new(Mutex::new(None));
        let outcome_tx = Arc::clone(&outcome);

        let handle = std::thread::Builder::new()
            .name(format!("crush-worker-{}", self.next_id))
            .spawn(move || {
                let _wall_guard = parent_deadline.map(|(d, l)| crate::wall::enter(d, l));
                let res = run_worker_vm(
                    &worker_prog,
                    &worker_quotas,
                    worker_host_caps.as_ref(),
                    &worker_xchans,
                    &fn_name,
                    moved_captured,
                    moved_args,
                );
                *outcome_tx.lock().unwrap() = Some(res);
            })
            .map_err(|e| VmError::cap_failed("thread.spawn", format!("failed to spawn OS thread: {e}")))?;

        let id = self.next_id;
        self.next_id += 1;
        self.workers.insert(
            id,
            WorkerSlot {
                outcome,
                handle: Some(handle),
            },
        );
        Ok(Value::Int(id as i64))
    }

    /// `thread.join(handle) -> value` (parks only the calling green thread if
    /// the OS worker is still running).
    pub fn start_join(
        &mut self,
        args: &[Value],
        kinds: &Rc<KindTable>,
    ) -> Result<JoinOutcome, VmError> {
        let [id_val] = args else {
            return Err(VmError::CapArity {
                cap: "thread.join".to_string(),
                expected: 1,
                got: args.len(),
            });
        };
        let id = match id_val {
            Value::Int(n) if *n > 0 => *n as u64,
            other => {
                return Err(VmError::TypeError {
                    expected: "worker handle (positive int)",
                    got: other.type_name(),
                });
            }
        };
        let mut slot = self.workers.remove(&id).ok_or_else(|| {
            VmError::cap_failed("thread.join", format!("unknown or already-joined worker {id}"))
        })?;

        if let Some(res) = slot.outcome.lock().unwrap().take() {
            if let Some(h) = slot.handle.take() {
                let _ = h.join();
            }
            let (output, moved) = res?;
            let value = move_in_with_kinds(moved, kinds)?;
            return Ok(JoinOutcome::Ready { output, value });
        }

        let wake_at = Some(Instant::now() + Duration::from_millis(2));
        Ok(JoinOutcome::Pending {
            op: Box::new(PendingJoinOp {
                outcome: slot.outcome,
                handle: slot.handle,
                kinds: Rc::clone(kinds),
            }),
            wake_at,
        })
    }
}

struct PendingJoinOp {
    outcome: Arc<Mutex<Option<WorkerOutcome>>>,
    handle: Option<JoinHandle<()>>,
    kinds: Rc<KindTable>,
}

impl Drop for PendingJoinOp {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl PendingCapOp for PendingJoinOp {
    fn poll(&mut self) -> PendingPoll {
        let maybe = self.outcome.lock().unwrap().take();
        match maybe {
            Some(res) => {
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
                match res {
                    Ok((_output, moved)) => match move_in_with_kinds(moved, &self.kinds) {
                        Ok(v) => PendingPoll::Ready(Ok(Some(v))),
                        Err(e) => PendingPoll::Ready(Err(HostCapError::Message(e.to_string()))),
                    },
                    Err(VmError::WallTimeQuota(_)) | Err(VmError::CapTimeout { .. }) => {
                        PendingPoll::Ready(Err(HostCapError::Timeout))
                    }
                    Err(VmError::Exit(code)) => PendingPoll::Ready(Err(HostCapError::Exit(code))),
                    Err(e) => PendingPoll::Ready(Err(HostCapError::Message(e.to_string()))),
                }
            }
            None => {
                if self.handle.as_ref().is_some_and(|h| h.is_finished()) {
                    // Thread panicked without writing an outcome.
                    if let Some(h) = self.handle.take() {
                        let _ = h.join();
                    }
                    return PendingPoll::Ready(Err(HostCapError::Message(
                        "worker thread panicked".into(),
                    )));
                }
                PendingPoll::Pending {
                    wake_at: Some(Instant::now() + Duration::from_millis(2)),
                }
            }
        }
    }
}

fn run_worker_vm(
    program: &Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    xchans: &Arc<XChanRegistry>,
    fn_name: &str,
    moved_captured: Vec<Moved>,
    moved_args: Vec<Moved>,
) -> WorkerOutcome {
    let kinds = KindTable::load(program)?;
    let mut unmover = Unmover::default();
    // Bottom -> top: args in reverse (so arg 0 is popped first after captures),
    // then captured values in reverse (so capture 0 is on top).
    let mut stack = Vec::with_capacity(moved_args.len() + moved_captured.len());
    for a in moved_args.into_iter().rev() {
        stack.push(unmover.into_value_with_kinds(a, Some(&kinds))?);
    }
    for c in moved_captured.into_iter().rev() {
        stack.push(unmover.into_value_with_kinds(c, Some(&kinds))?);
    }
    let result = crate::scheduler::run_worker(program, quotas, host_caps, xchans, fn_name, stack)?;
    let ret = result.return_value.unwrap_or(Value::Null);
    Ok((result.output, move_out(&ret)?))
}

fn parse_spawn_caps(opt: Option<&Value>) -> Result<Vec<String>, VmError> {
    let map = match opt {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Map(m)) => m.borrow(),
        Some(other) => {
            return Err(VmError::TypeError {
                expected: "opts map or null",
                got: other.type_name(),
            });
        }
    };
    let mut caps = Vec::new();
    for (k, v) in map.iter() {
        match (k.as_str(), v) {
            ("caps", Value::Array(arr)) => {
                for elem in arr.borrow().iter() {
                    match elem {
                        Value::Str(s) => caps.push(s.clone()),
                        other => {
                            return Err(VmError::TypeError {
                                expected: "cap name string",
                                got: other.type_name(),
                            });
                        }
                    }
                }
            }
            ("caps", Value::Null) => {}
            ("caps", other) => {
                return Err(VmError::TypeError {
                    expected: "array of cap names",
                    got: other.type_name(),
                });
            }
            (unknown, _) => {
                return Err(VmError::cap_failed(
                    "thread.spawn",
                    format!("unknown opts key '{unknown}' (known: caps)"),
                ));
            }
        }
    }
    Ok(caps)
}

fn attenuate_worker(
    program: &Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    requested_caps: &[String],
) -> (Program, Option<HostCaps>) {
    let allowed: HashSet<&str> = requested_caps
        .iter()
        .map(String::as_str)
        .filter(|cap| quotas.cap_allowed(cap))
        .collect();
    let mut worker_prog = program.clone();
    worker_prog.manifest.permissions.retain(|cap| {
        !crate::caps::is_privileged(cap) || allowed.contains(cap.as_str())
    });
    let worker_host_caps = if allowed.is_empty() {
        None
    } else {
        host_caps.map(|hc| {
            let names: Vec<String> = allowed.iter().map(|s| (*s).to_string()).collect();
            hc.attenuate(&names)
        })
    };
    (worker_prog, worker_host_caps)
}

pub fn is_thread_cap(cap: &str) -> bool {
    matches!(cap, "thread.spawn" | "thread.join")
}
