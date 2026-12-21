//! Streaming, random-access file handles (`fs.open`, `fs.read_chunk`,
//! `fs.write_chunk`, `fs.seek`, `fs.close` — Tier 1).
//!
//! All paths are resolved through [`FsSandbox`] so streaming handles obey the
//! exact same sandbox confinement rules as `fs.read` / `fs.write`.

use std::collections::HashMap;
use std::io::SeekFrom;
use std::sync::{Arc, Mutex};

use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};

use crate::fs_backend::{FsHandle, OpenMode};
use crate::host_caps::FsSandbox;

/// Maximum simultaneously open streaming file handles per VM registry.
pub const MAX_OPEN_FS_HANDLES: usize = 1024;

#[derive(Default)]
pub struct FileHandleTable {
    next_id: i64,
    files: HashMap<i64, Box<dyn FsHandle>>,
}

impl FileHandleTable {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            files: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

type SharedFiles = Arc<Mutex<FileHandleTable>>;

fn id_arg(cap: &str, args: &[Value], i: usize) -> Result<i64, String> {
    match args.get(i) {
        Some(Value::Int(n)) if *n > 0 => Ok(*n),
        Some(other) => Err(format!("{cap}: expected positive int handle, got {other}")),
        None => Err(format!("{cap}: missing handle argument")),
    }
}

/// `fs.open(path, mode?) -> int`: open a file inside the sandbox.
/// `mode` is `"r"` (default), `"w"` (create/truncate), `"a"` (append), or
/// `"rw"` (read+write, create if missing).
pub struct FsOpenCap {
    fs: FsSandbox,
    table: SharedFiles,
}

impl HostCap for FsOpenCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.open".into(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if args.is_empty() || args.len() > 2 {
            return Err(format!(
                "fs.open: expected 1 or 2 arguments (path, mode?), got {}",
                args.len()
            ));
        }
        let mode = match args.get(1) {
            None | Some(Value::Null) => "r",
            Some(Value::Str(s)) => s.as_str(),
            Some(other) => {
                return Err(format!(
                    "fs.open: mode must be string ('r'|'w'|'a'|'rw'), got {}",
                    other.type_name()
                ));
            }
        };
        let mode = match mode {
            "r" => OpenMode::Read,
            "w" => OpenMode::Write,
            "a" => OpenMode::Append,
            "rw" => OpenMode::ReadWrite,
            other => {
                return Err(format!(
                    "fs.open: unknown mode '{other}' (expected 'r', 'w', 'a', or 'rw')"
                ));
            }
        };
        {
            let t = self.table.lock().unwrap();
            if t.files.len() >= MAX_OPEN_FS_HANDLES {
                return Err(format!(
                    "fs.open: too many open file handles (limit {MAX_OPEN_FS_HANDLES})"
                ));
            }
        }
        let path = self.fs.resolve_nofollow(&args[0])?;
        let file = self
            .fs
            .backend()
            .open_handle(&path, mode)
            .map_err(|e| format!("fs.open {}: {e}", self.fs.display(&path)))?;
        let mut t = self.table.lock().unwrap();
        if t.files.len() >= MAX_OPEN_FS_HANDLES {
            return Err(format!(
                "fs.open: too many open file handles (limit {MAX_OPEN_FS_HANDLES})"
            ));
        }
        let id = t.alloc_id();
        t.files.insert(id, file);
        Ok(Some(Value::Int(id)))
    }
}

/// `fs.read_chunk(handle, max_bytes) -> Bytes`: read up to `max_bytes` from an
/// open handle (returns empty `Bytes` on EOF).
pub struct FsReadChunkCap(SharedFiles);

impl HostCap for FsReadChunkCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.read_chunk".into(),
            argc: Some(2),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("fs.read_chunk", &args, 0)?;
        let max_bytes = match &args[1] {
            Value::Int(n) if *n > 0 => (*n as usize).min(16 * 1024 * 1024),
            other => {
                return Err(format!(
                    "fs.read_chunk: max_bytes must be a positive int, got {other}"
                ));
            }
        };
        let mut t = self.0.lock().unwrap();
        let file = t
            .files
            .get_mut(&id)
            .ok_or_else(|| format!("fs.read_chunk: unknown handle {id}"))?;
        let mut buf = vec![0u8; max_bytes];
        let n = file
            .read_chunk(&mut buf)
            .map_err(|e| format!("fs.read_chunk: {e}"))?;
        buf.truncate(n);
        Ok(Some(Value::Bytes(buf)))
    }
}

/// `fs.write_chunk(handle, data) -> int`: write `Str` or `Bytes` to an open
/// handle and return bytes written.
pub struct FsWriteChunkCap(SharedFiles);

impl HostCap for FsWriteChunkCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.write_chunk".into(),
            argc: Some(2),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("fs.write_chunk", &args, 0)?;
        let bytes: Vec<u8> = match &args[1] {
            Value::Bytes(b) => b.clone(),
            Value::Str(s) => s.as_bytes().to_vec(),
            other => {
                return Err(format!(
                    "fs.write_chunk: expected str or bytes, got {}",
                    other.type_name()
                ));
            }
        };
        let mut t = self.0.lock().unwrap();
        let file = t
            .files
            .get_mut(&id)
            .ok_or_else(|| format!("fs.write_chunk: unknown handle {id}"))?;
        let mut written = 0usize;
        while written < bytes.len() {
            let n = file
                .write_chunk(&bytes[written..])
                .map_err(|e| format!("fs.write_chunk: {e}"))?;
            if n == 0 {
                return Err("fs.write_chunk: short write (0 bytes)".into());
            }
            written += n;
        }
        Ok(Some(Value::Int(written as i64)))
    }
}

/// `fs.seek(handle, offset, whence?) -> int`: seek within an open handle.
/// `whence` is `"start"` (default), `"current"`, or `"end"`. Returns new byte
/// position from start of file.
pub struct FsSeekCap(SharedFiles);

impl HostCap for FsSeekCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.seek".into(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if args.len() < 2 || args.len() > 3 {
            return Err(format!(
                "fs.seek: expected 2 or 3 arguments (handle, offset, whence?), got {}",
                args.len()
            ));
        }
        let id = id_arg("fs.seek", &args, 0)?;
        let offset = match &args[1] {
            Value::Int(n) => *n,
            other => return Err(format!("fs.seek: offset must be int, got {other}")),
        };
        let whence = match args.get(2) {
            None | Some(Value::Null) => "start",
            Some(Value::Str(s)) => s.as_str(),
            Some(other) => {
                return Err(format!(
                    "fs.seek: whence must be 'start'|'current'|'end', got {}",
                    other.type_name()
                ));
            }
        };
        let pos = match whence {
            "start" => {
                if offset < 0 {
                    return Err("fs.seek: negative offset for whence='start'".into());
                }
                SeekFrom::Start(offset as u64)
            }
            "current" => SeekFrom::Current(offset),
            "end" => SeekFrom::End(offset),
            other => {
                return Err(format!(
                    "fs.seek: unknown whence '{other}' (expected 'start', 'current', or 'end')"
                ));
            }
        };
        let mut t = self.0.lock().unwrap();
        let file = t
            .files
            .get_mut(&id)
            .ok_or_else(|| format!("fs.seek: unknown handle {id}"))?;
        let new_pos = file.seek(pos).map_err(|e| format!("fs.seek: {e}"))?;
        Ok(Some(Value::Int(new_pos as i64)))
    }
}

/// `fs.close(handle) -> null`: close an open file handle.
pub struct FsCloseCap(SharedFiles);

impl HostCap for FsCloseCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.close".into(),
            argc: Some(1),
            returns: false,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let id = id_arg("fs.close", &args, 0)?;
        self.0
            .lock()
            .unwrap()
            .files
            .remove(&id)
            .ok_or_else(|| format!("fs.close: unknown handle {id}"))?;
        Ok(None)
    }
}

pub(crate) fn register(caps: &mut HostCaps, fs: &FsSandbox) {
    let table = Arc::new(Mutex::new(FileHandleTable::new()));
    caps.register(Box::new(FsOpenCap {
        fs: fs.clone(),
        table: Arc::clone(&table),
    }));
    caps.register(Box::new(FsReadChunkCap(Arc::clone(&table))));
    caps.register(Box::new(FsWriteChunkCap(Arc::clone(&table))));
    caps.register(Box::new(FsSeekCap(Arc::clone(&table))));
    caps.register(Box::new(FsCloseCap(table)));
}
