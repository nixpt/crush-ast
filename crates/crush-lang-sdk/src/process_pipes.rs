//! Interactive streaming subprocess pipes (`process.spawn`, `process.write`,
//! `process.read`, `process.wait`, `process.kill` — Tier 1).
//!
//! Background reader threads continuously drain stdout/stderr into bounded
//! queues so OS pipe buffers never deadlock and `process.read` / `process.wait`
//! can poll non-blockingly via `HostCap::start_async`.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crush_vm::host::{HostCapError, HostCapPoll, PendingCapOp, PendingPoll};
use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};

struct PipeBuf {
    data: VecDeque<u8>,
    eof: bool,
}

impl PipeBuf {
    fn new() -> Self {
        Self {
            data: VecDeque::new(),
            eof: false,
        }
    }
}

struct SpawnedProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Arc<Mutex<PipeBuf>>,
    stderr: Arc<Mutex<PipeBuf>>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl Drop for SpawnedProcess {
    fn drop(&mut self) {
        self.stdin.take();
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if let Some(t) = self.stdout_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.stderr_thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Default)]
pub struct ProcessTable {
    next_id: i64,
    procs: HashMap<i64, Arc<Mutex<SpawnedProcess>>>,
}

impl ProcessTable {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            procs: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

pub type SharedProcessTable = Arc<Mutex<ProcessTable>>;

pub fn new_table() -> SharedProcessTable {
    Arc::new(Mutex::new(ProcessTable::new()))
}

fn spawn_pipe_reader<R: Read + Send + 'static>(mut reader: R, buf: Arc<Mutex<PipeBuf>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => {
                    buf.lock().unwrap().eof = true;
                    break;
                }
                Ok(n) => {
                    buf.lock().unwrap().data.extend(&chunk[..n]);
                }
            }
        }
    })
}

fn id_arg(cap: &str, args: &[Value], i: usize) -> Result<i64, String> {
    match args.get(i) {
        Some(Value::Int(n)) if *n > 0 => Ok(*n),
        Some(other) => Err(format!("{cap}: expected positive int handle, got {other}")),
        None => Err(format!("{cap}: missing handle argument")),
    }
}

/// `process.spawn(cmd, args?) -> int`: spawn an interactive child with piped
/// stdin/stdout/stderr.
pub struct ProcessSpawnCap(pub SharedProcessTable);
impl HostCap for ProcessSpawnCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "process.spawn".into(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if args.is_empty() || args.len() > 2 {
            return Err(format!(
                "process.spawn: expected 1 or 2 arguments (cmd, args?), got {}",
                args.len()
            ));
        }
        let cmd = crate::caps::value_as_text(&args[0]);
        let exec_args: Vec<String> = match args.get(1) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a)) => a.borrow().iter().map(crate::caps::value_as_text).collect(),
            Some(other) => vec![crate::caps::value_as_text(other)],
        };
        let mut child = Command::new(&cmd)
            .args(&exec_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("process.spawn '{cmd}': {e}"))?;
        let stdin = child.stdin.take();
        let stdout_buf = Arc::new(Mutex::new(PipeBuf::new()));
        let stderr_buf = Arc::new(Mutex::new(PipeBuf::new()));
        let stdout_thread = child
            .stdout
            .take()
            .map(|r| spawn_pipe_reader(r, Arc::clone(&stdout_buf)));
        let stderr_thread = child
            .stderr
            .take()
            .map(|r| spawn_pipe_reader(r, Arc::clone(&stderr_buf)));
        let mut t = self.0.lock().unwrap();
        let id = t.alloc_id();
        t.procs.insert(
            id,
            Arc::new(Mutex::new(SpawnedProcess {
                child,
                stdin,
                stdout: stdout_buf,
                stderr: stderr_buf,
                stdout_thread,
                stderr_thread,
            })),
        );
        Ok(Some(Value::Int(id)))
    }
}

/// `process.write(handle, data) -> int`: write `Str` or `Bytes` to child stdin.
/// Pass `null` to close stdin (EOF).
pub struct ProcessWriteCap(pub SharedProcessTable);
impl HostCap for ProcessWriteCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "process.write".into(),
            argc: Some(2),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("process.write", &args, 0)?;
        let proc = self
            .0
            .lock()
            .unwrap()
            .procs
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("process.write: unknown handle {id}"))?;
        let mut guard = proc.lock().unwrap();
        if matches!(args[1], Value::Null) {
            guard.stdin.take();
            return Ok(Some(Value::Int(0)));
        }
        let bytes: Vec<u8> = match &args[1] {
            Value::Str(s) => s.as_bytes().to_vec(),
            Value::Bytes(b) => b.clone(),
            other => {
                return Err(format!(
                    "process.write: expected str, bytes, or null, got {}",
                    other.type_name()
                ));
            }
        };
        let stdin = guard
            .stdin
            .as_mut()
            .ok_or_else(|| "process.write: stdin already closed".to_string())?;
        stdin
            .write_all(&bytes)
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("process.write: {e}"))?;
        Ok(Some(Value::Int(bytes.len() as i64)))
    }
}

/// `process.read(handle) -> str`: read available stdout from a spawned child,
/// parking the green thread until bytes arrive or EOF (`""` on EOF).
pub struct ProcessReadCap(pub SharedProcessTable);

struct PendingProcessRead {
    buf: Arc<Mutex<PipeBuf>>,
    deadline: Option<Instant>,
}

impl PendingCapOp for PendingProcessRead {
    fn poll(&mut self) -> PendingPoll {
        let mut g = self.buf.lock().unwrap();
        if !g.data.is_empty() {
            let bytes: Vec<u8> = g.data.drain(..).collect();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            return PendingPoll::Ready(Ok(Some(Value::Str(text))));
        }
        if g.eof {
            return PendingPoll::Ready(Ok(Some(Value::Str(String::new()))));
        }
        drop(g);
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return PendingPoll::Ready(Err(HostCapError::Timeout));
        }
        PendingPoll::Pending {
            wake_at: Some(Instant::now() + Duration::from_millis(2)),
        }
    }
}

impl HostCap for ProcessReadCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "process.read".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("process.read", &args, 0)?;
        let buf = {
            let proc = self
                .0
                .lock()
                .unwrap()
                .procs
                .get(&id)
                .cloned()
                .ok_or_else(|| format!("process.read: unknown handle {id}"))?;
            let g = proc.lock().unwrap();
            Arc::clone(&g.stdout)
        };
        loop {
            let mut g = buf.lock().unwrap();
            if !g.data.is_empty() {
                let bytes: Vec<u8> = g.data.drain(..).collect();
                return Ok(Some(Value::Str(String::from_utf8_lossy(&bytes).into_owned())));
            }
            if g.eof {
                return Ok(Some(Value::Str(String::new())));
            }
            drop(g);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let id = match id_arg("process.read", &args, 0) {
            Ok(id) => id,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let buf = {
            let Some(proc) = self.0.lock().unwrap().procs.get(&id).cloned() else {
                return HostCapPoll::Ready(Err(format!("process.read: unknown handle {id}").into()));
            };
            let g = proc.lock().unwrap();
            Arc::clone(&g.stdout)
        };
        let deadline = Instant::now().checked_add(Duration::from_millis(deadline_ms));
        let mut op = PendingProcessRead { buf, deadline };
        match op.poll() {
            PendingPoll::Ready(res) => HostCapPoll::Ready(res),
            PendingPoll::Pending { wake_at } => HostCapPoll::Pending {
                op: Box::new(op),
                wake_at,
            },
        }
    }
}

/// `process.wait(handle) -> { exit_code, stdout, stderr }`: wait for child exit
/// and collect any remaining stdout/stderr.
pub struct ProcessWaitCap(pub SharedProcessTable);

fn finish_process(proc: &Arc<Mutex<SpawnedProcess>>, code: i64) -> Value {
    let mut g = proc.lock().unwrap();
    g.stdin.take();
    if let Some(t) = g.stdout_thread.take() {
        let _ = t.join();
    }
    if let Some(t) = g.stderr_thread.take() {
        let _ = t.join();
    }
    let out_bytes: Vec<u8> = g.stdout.lock().unwrap().data.drain(..).collect();
    let err_bytes: Vec<u8> = g.stderr.lock().unwrap().data.drain(..).collect();
    Value::new_map([
        ("exit_code".to_string(), Value::Int(code)),
        (
            "stdout".to_string(),
            Value::Str(String::from_utf8_lossy(&out_bytes).into_owned()),
        ),
        (
            "stderr".to_string(),
            Value::Str(String::from_utf8_lossy(&err_bytes).into_owned()),
        ),
    ])
}

struct PendingProcessWait {
    proc: Arc<Mutex<SpawnedProcess>>,
    deadline: Option<Instant>,
}

impl PendingCapOp for PendingProcessWait {
    fn poll(&mut self) -> PendingPoll {
        let status = {
            let mut g = self.proc.lock().unwrap();
            g.child.try_wait()
        };
        match status {
            Ok(Some(st)) => {
                let code = i64::from(st.code().unwrap_or(-1));
                PendingPoll::Ready(Ok(Some(finish_process(&self.proc, code))))
            }
            Ok(None) => {
                if self.deadline.is_some_and(|d| Instant::now() >= d) {
                    let _ = self.proc.lock().unwrap().child.kill();
                    return PendingPoll::Ready(Err(HostCapError::Timeout));
                }
                PendingPoll::Pending {
                    wake_at: Some(Instant::now() + Duration::from_millis(5)),
                }
            }
            Err(e) => PendingPoll::Ready(Err(format!("process.wait: {e}").into())),
        }
    }
}

impl HostCap for ProcessWaitCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "process.wait".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("process.wait", &args, 0)?;
        let proc = self
            .0
            .lock()
            .unwrap()
            .procs
            .remove(&id)
            .ok_or_else(|| format!("process.wait: unknown handle {id}"))?;
        let st = proc
            .lock()
            .unwrap()
            .child
            .wait()
            .map_err(|e| format!("process.wait: {e}"))?;
        let code = i64::from(st.code().unwrap_or(-1));
        Ok(Some(finish_process(&proc, code)))
    }
    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> HostCapPoll {
        let id = match id_arg("process.wait", &args, 0) {
            Ok(id) => id,
            Err(e) => return HostCapPoll::Ready(Err(e.into())),
        };
        let Some(proc) = self.0.lock().unwrap().procs.remove(&id) else {
            return HostCapPoll::Ready(Err(format!("process.wait: unknown handle {id}").into()));
        };
        let deadline = Instant::now().checked_add(Duration::from_millis(deadline_ms));
        let mut op = PendingProcessWait { proc, deadline };
        match op.poll() {
            PendingPoll::Ready(res) => HostCapPoll::Ready(res),
            PendingPoll::Pending { wake_at } => HostCapPoll::Pending {
                op: Box::new(op),
                wake_at,
            },
        }
    }
}

/// `process.kill(handle) -> bool`: terminate a spawned child process.
pub struct ProcessKillCap(pub SharedProcessTable);
impl HostCap for ProcessKillCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "process.kill".into(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("process.kill", &args, 0)?;
        let proc = self
            .0
            .lock()
            .unwrap()
            .procs
            .remove(&id)
            .ok_or_else(|| format!("process.kill: unknown handle {id}"))?;
        let mut g = proc.lock().unwrap();
        let _ = g.child.kill();
        let _ = g.child.wait();
        Ok(Some(Value::Bool(true)))
    }
}

pub fn register(caps: &mut HostCaps) {
    let table = new_table();
    caps.register(Box::new(ProcessSpawnCap(Arc::clone(&table))));
    caps.register(Box::new(ProcessWriteCap(Arc::clone(&table))));
    caps.register(Box::new(ProcessReadCap(Arc::clone(&table))));
    caps.register(Box::new(ProcessWaitCap(Arc::clone(&table))));
    caps.register(Box::new(ProcessKillCap(table)));
}
