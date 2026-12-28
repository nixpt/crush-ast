//! Where the `--fs` sandbox's files live: the host's disk ([`DiskFs`]) or a
//! per-registry in-memory tree ([`MemFs`], for hosts with no disk to give,
//! such as a browser).
//!
//! Every `fs.*` / `text.*` file cap, and [`FsSandbox`](crate::host_caps::FsSandbox)'s
//! path resolution, goes through an [`FsBackend`], so there is one
//! implementation of each cap and of the sandbox rules (`..`, absolute paths,
//! symlinks, the working directory) whichever backend is underneath. A backend
//! only provides the storage primitives below. [`DiskFs`] is exactly the
//! `std::fs` calls the caps made before backends existed, including
//! [`open_for_write`](crate::host_caps::open_for_write)'s guards. [`MemFs`]
//! answers the same calls with the same results and the same errors, worded
//! as Linux words them (`No such file or directory (os error 2)`), so a
//! program prints the same thing on either. It has no symlinks, and it keeps
//! a per-node modification time, so `fs.stat` answers there too (CRUSH-240).

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Why a file is not copied onto itself, worded as `cp` words it.
pub(crate) const SAME_FILE: &str = "are the same file";

/// What a path names, as `symlink_metadata` / `metadata` report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// Anything else (a socket, a device, ...): not a regular file.
    Other,
}

/// One directory entry: its name, and its kind without following a symlink.
#[derive(Debug)]
pub struct Entry {
    pub name: OsString,
    pub kind: io::Result<Kind>,
}

/// What `fs.stat` reports for a path, as `stat(2)` reports it: the kind
/// (symlinks followed), the length in bytes and the last modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub kind: Kind,
    pub size: u64,
    pub modified: std::time::SystemTime,
}

/// Mode for [`FsBackend::open_handle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    Read,
    Write,
    Append,
    ReadWrite,
}

/// An open streaming/random-access handle owned by [`FileHandleTable`](crate::fs_handles::FileHandleTable).
pub trait FsHandle: Send {
    fn read_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write_chunk(&mut self, data: &[u8]) -> io::Result<usize>;
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64>;
}

/// The storage primitives the file caps use. Paths are absolute: the
/// sandbox has already resolved them under its root.
pub trait FsBackend: Send + Sync {
    /// `Path::canonicalize`.
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
    /// What `path` itself is (`symlink_metadata`).
    fn symlink_kind(&self, path: &Path) -> io::Result<Kind>;
    /// What `path` names, following symlinks (`metadata`).
    fn kind(&self, path: &Path) -> io::Result<Kind>;
    /// `stat(2)` for `path`, following symlinks (CRUSH-240): kind, size and
    /// last modification time.
    fn metadata(&self, path: &Path) -> io::Result<Metadata>;
    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;
    fn read_to_string(&self, path: &Path) -> io::Result<String>;
    /// Read raw bytes from `path` without UTF-8 decoding (binary I/O).
    fn read_bytes(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.read_to_string(path).map(String::into_bytes)
    }
    /// Create or truncate `path` and write `data` (`open_for_write(path, true)`).
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    /// Create `path` if it is missing, append `data` if not
    /// (`open_for_write(path, false)` positioned at the end).
    fn append(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    /// Create `path` if it is missing, keep it if not, and mark it modified.
    fn touch(&self, path: &Path) -> io::Result<()>;
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// The entries of a directory, in no particular order.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<io::Result<Entry>>>;
    /// Copy a file's contents (and, on disk, its permissions) to `to`,
    /// opened as [`FsBackend::write`] opens it.
    fn copy_file(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Open a streaming/random-access file handle without following symlinks.
    fn open_handle(&self, path: &Path, mode: OpenMode) -> io::Result<Box<dyn FsHandle>>;
    /// Set Unix permission bits (`mode & 0o777`) without following symlinks.
    fn set_permissions(&self, path: &Path, mode: u32) -> io::Result<()>;
    /// Create a symbolic link at `link` pointing to `target`.
    fn symlink(&self, target: &Path, link: &Path) -> io::Result<()>;
    /// Create a brand-new empty file (`O_CREAT | O_EXCL`); fails with
    /// `AlreadyExists` if `path` already exists.
    fn create_new_empty(&self, path: &Path) -> io::Result<()>;
}

// ── the host's disk ──────────────────────────────────────────────────────────

/// The host's filesystem, through `std::fs`.
#[derive(Debug, Default, Clone, Copy)]
pub struct DiskFs;

fn kind_of(t: std::fs::FileType) -> Kind {
    if t.is_symlink() {
        Kind::Symlink
    } else if t.is_dir() {
        Kind::Dir
    } else if t.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

impl FsBackend for DiskFs {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        path.canonicalize()
    }
    fn symlink_kind(&self, path: &Path) -> io::Result<Kind> {
        std::fs::symlink_metadata(path).map(|m| kind_of(m.file_type()))
    }
    fn kind(&self, path: &Path) -> io::Result<Kind> {
        std::fs::metadata(path).map(|m| kind_of(m.file_type()))
    }
    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        let m = std::fs::metadata(path)?;
        Ok(Metadata {
            kind: kind_of(m.file_type()),
            size: m.len(),
            modified: m.modified()?,
        })
    }
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::read_link(path)
    }
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }
    fn read_bytes(&self, path: &Path) -> io::Result<Vec<u8>> {
        use std::io::Read;
        let limit = crate::stdlib::MAX_STDLIB_ALLOC_BYTES;
        let file = crate::host_caps::open_for_read_nofollow(path)?;
        let mut out = Vec::new();
        file.take((limit as u64) + 1).read_to_end(&mut out)?;
        if out.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("file exceeds the {limit}-byte read limit"),
            ));
        }
        Ok(out)
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        crate::host_caps::open_for_write(path, true)
            .and_then(|mut file| io::Write::write_all(&mut file, data))
    }
    fn append(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = crate::host_caps::open_for_write(path, false)?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(data)
    }
    fn touch(&self, path: &Path) -> io::Result<()> {
        crate::host_caps::open_for_write(path, false)?.set_modified(std::time::SystemTime::now())
    }
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir(path)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<io::Result<Entry>>> {
        Ok(std::fs::read_dir(path)?
            .map(|e| {
                e.map(|e| Entry {
                    name: e.file_name(),
                    kind: e.file_type().map(kind_of),
                })
            })
            .collect())
    }
    /// Contents and permissions, as `std::fs::copy` copies them, but with the
    /// destination opened by `open_for_write`, so it is never a symlink.
    fn copy_file(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut src = std::fs::File::open(from)?;
        let src_meta = src.metadata()?;
        // Not truncated until it is known to be another file than `src`.
        let mut dst = crate::host_caps::open_for_write(to, false)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let dst_meta = dst.metadata()?;
            if (src_meta.dev(), src_meta.ino()) == (dst_meta.dev(), dst_meta.ino()) {
                return Err(io::Error::other(SAME_FILE));
            }
        }
        dst.set_len(0)?;
        io::copy(&mut src, &mut dst)?;
        dst.set_permissions(src_meta.permissions())
    }

    fn open_handle(&self, path: &Path, mode: OpenMode) -> io::Result<Box<dyn FsHandle>> {
        let (file, append) = match mode {
            OpenMode::Read => (crate::host_caps::open_for_read_nofollow(path)?, false),
            OpenMode::Write => (
                crate::host_caps::open_for_write_opts(path, false, true)?,
                false,
            ),
            OpenMode::Append => {
                use std::io::{Seek, SeekFrom};
                let mut f = crate::host_caps::open_for_write_opts(path, false, false)?;
                f.seek(SeekFrom::End(0))?;
                (f, true)
            }
            OpenMode::ReadWrite => (
                crate::host_caps::open_for_write_opts(path, true, false)?,
                false,
            ),
        };
        Ok(Box::new(DiskHandle { file, append }))
    }

    fn set_permissions(&self, path: &Path, mode: u32) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            // Open with O_NOFOLLOW so chmod never follows a symlink, then
            // apply permissions via fchmod on the open fd.
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)?;
            file.set_permissions(std::fs::Permissions::from_mode(mode))
        }
        #[cfg(not(unix))]
        {
            let _ = (path, mode);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "fs.chmod: not supported on this platform",
            ))
        }
    }

    fn symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)
        }
        #[cfg(not(unix))]
        {
            let _ = (target, link);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "fs.symlink: not supported on this platform",
            ))
        }
    }

    fn create_new_empty(&self, path: &Path) -> io::Result<()> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        Ok(())
    }
}

struct DiskHandle {
    file: std::fs::File,
    append: bool,
}

impl FsHandle for DiskHandle {
    fn read_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut self.file, buf)
    }

    fn write_chunk(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.append {
            io::Seek::seek(&mut self.file, io::SeekFrom::End(0))?;
        }
        io::Write::write(&mut self.file, data)
    }

    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        io::Seek::seek(&mut self.file, pos)
    }
}

// ── in memory ────────────────────────────────────────────────────────────────

/// Errors as Linux reports them, so a message reads the same as on disk.
fn os_error(kind: io::ErrorKind, code: i32) -> io::Error {
    let text = match code {
        2 => "No such file or directory",
        17 => "File exists",
        20 => "Not a directory",
        21 => "Is a directory",
        22 => "Invalid argument",
        39 => "Directory not empty",
        _ => "Unknown error",
    };
    io::Error::new(kind, format!("{text} (os error {code})"))
}
fn enoent() -> io::Error {
    os_error(io::ErrorKind::NotFound, 2)
}
fn eexist() -> io::Error {
    os_error(io::ErrorKind::AlreadyExists, 17)
}
fn enotdir() -> io::Error {
    os_error(io::ErrorKind::NotADirectory, 20)
}
fn eisdir() -> io::Error {
    os_error(io::ErrorKind::IsADirectory, 21)
}
fn einval() -> io::Error {
    os_error(io::ErrorKind::InvalidInput, 22)
}
fn enotempty() -> io::Error {
    os_error(io::ErrorKind::DirectoryNotEmpty, 39)
}

/// Where [`MemFs`] reads the current time for its modification times.
///
/// A plain function, so a host with no system clock can hand in its own: on
/// `wasm32-unknown-unknown` `SystemTime::now()` panics, and crush-web gives
/// [`MemFs::with_clock`] JavaScript's `Date.now()` instead (#534).
pub type Clock = fn() -> std::time::SystemTime;

/// [`MemFs::new`]'s clock: `SystemTime::now()`.
///
/// On `wasm32-unknown-unknown`, which has no system clock (`SystemTime::now()`
/// panics there), it is the Unix epoch, so a browser registry that was not
/// handed a clock still runs; such a host should pass its own clock to
/// [`MemFs::with_clock`] for real times, as crush-web does (#534).
pub fn system_clock() -> std::time::SystemTime {
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        std::time::UNIX_EPOCH
    }
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    {
        std::time::SystemTime::now()
    }
}

/// A file with its bytes, or a directory with its children, and the time the
/// node itself last changed. A directory's time moves when an entry is added,
/// removed or renamed in it, as on disk (CRUSH-240).
#[derive(Debug, Clone)]
enum Node {
    File {
        bytes: Vec<u8>,
        modified: std::time::SystemTime,
    },
    Dir {
        children: std::collections::BTreeMap<OsString, Node>,
        modified: std::time::SystemTime,
    },
}

impl Node {
    fn file(bytes: Vec<u8>, now: Clock) -> Self {
        Node::File {
            bytes,
            modified: now(),
        }
    }

    fn dir(now: Clock) -> Self {
        Node::Dir {
            children: Default::default(),
            modified: now(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Node::File { .. } => Kind::File,
            Node::Dir { .. } => Kind::Dir,
        }
    }

    fn mark_modified(&mut self, now: Clock) {
        match self {
            Node::File { modified, .. } | Node::Dir { modified, .. } => *modified = now(),
        }
    }

    fn modified(&self) -> std::time::SystemTime {
        match self {
            Node::File { modified, .. } | Node::Dir { modified, .. } => *modified,
        }
    }

    fn size(&self) -> u64 {
        match self {
            Node::File { bytes, .. } => bytes.len() as u64,
            Node::Dir { .. } => 0,
        }
    }
}

/// A directory tree in memory, rooted at `/`. Empty when made; it lives as
/// long as the capability registry that holds it (one per run in crush-web).
#[derive(Debug)]
pub struct MemFs {
    root: std::sync::Arc<std::sync::Mutex<Node>>,
    /// Read each time a node changes (where `SystemTime::now()` was read).
    clock: Clock,
}

impl Default for MemFs {
    fn default() -> Self {
        Self::new()
    }
}

/// The names along an absolute path (`.` dropped, `..` applied: there are no
/// symlinks, so that is where the kernel would end up).
fn names(path: &Path) -> io::Result<Vec<OsString>> {
    let mut out: Vec<OsString> = Vec::new();
    for c in path.components() {
        match c {
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(n) => out.push(n.to_os_string()),
        }
    }
    // has_root, not is_absolute: on wasm32-unknown-unknown (crush-web) std
    // calls `/x` relative, since that target is neither unix nor windows.
    if !path.has_root() {
        return Err(enoent());
    }
    Ok(out)
}

impl MemFs {
    /// An empty tree whose times come from [`system_clock`].
    pub fn new() -> Self {
        Self::with_clock(system_clock)
    }

    /// An empty tree whose modification times come from `clock` (#534).
    pub fn with_clock(clock: Clock) -> Self {
        Self {
            root: std::sync::Arc::new(std::sync::Mutex::new(Node::dir(clock))),
            clock,
        }
    }

    /// Run `f` on the locked tree, with the clock to stamp what it changes.
    fn with<T>(&self, f: impl FnOnce(&mut Node, Clock) -> io::Result<T>) -> io::Result<T> {
        let mut root = self.root.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut root, self.clock)
    }
}

/// The node at `names`: ENOENT for a missing one, ENOTDIR for a path that
/// goes through a file.
fn lookup<'a>(mut node: &'a Node, names: &[OsString]) -> io::Result<&'a Node> {
    for n in names {
        node = match node {
            Node::Dir { children, .. } => children.get(n).ok_or_else(enoent)?,
            Node::File { .. } => return Err(enotdir()),
        };
    }
    Ok(node)
}

fn lookup_mut<'a>(mut node: &'a mut Node, names: &[OsString]) -> io::Result<&'a mut Node> {
    for n in names {
        node = match node {
            Node::Dir { children, .. } => children.get_mut(n).ok_or_else(enoent)?,
            Node::File { .. } => return Err(enotdir()),
        };
    }
    Ok(node)
}

/// The node that holds the last name, and that name. The root itself has no
/// parent: it exists and is a directory.
fn parent_mut<'a>(
    root: &'a mut Node,
    names: &'a [OsString],
) -> io::Result<Option<(&'a mut Node, &'a OsString)>> {
    let Some((last, dirs)) = names.split_last() else {
        return Ok(None);
    };
    Ok(Some((lookup_mut(root, dirs)?, last)))
}

/// The children of the directory `parent` and its modification time, so a
/// caller that adds, removes or renames an entry can bump both.
fn dir_mut(
    parent: &mut Node,
) -> io::Result<(
    &mut std::collections::BTreeMap<OsString, Node>,
    &mut std::time::SystemTime,
)> {
    match parent {
        Node::Dir { children, modified } => Ok((children, modified)),
        Node::File { .. } => Err(enotdir()),
    }
}

impl FsBackend for MemFs {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let names = names(path)?;
        self.with(|root, _| lookup(root, &names).map(|_| ()))?;
        let mut out = PathBuf::from("/");
        out.extend(&names);
        Ok(out)
    }
    fn symlink_kind(&self, path: &Path) -> io::Result<Kind> {
        self.kind(path)
    }
    fn kind(&self, path: &Path) -> io::Result<Kind> {
        let names = names(path)?;
        self.with(|root, _| lookup(root, &names).map(Node::kind))
    }
    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        let names = names(path)?;
        self.with(|root, _| {
            let node = lookup(root, &names)?;
            Ok(Metadata {
                kind: node.kind(),
                size: node.size(),
                modified: node.modified(),
            })
        })
    }
    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        // Nothing here is a link: as readlink(2) on a file or directory.
        self.kind(path)?;
        Err(einval())
    }
    fn read_bytes(&self, path: &Path) -> io::Result<Vec<u8>> {
        let names = names(path)?;
        let limit = crate::stdlib::MAX_STDLIB_ALLOC_BYTES;
        self.with(|root, _| match lookup(root, &names)? {
            Node::File { bytes, .. } => {
                if bytes.len() > limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("file exceeds the {limit}-byte read limit"),
                    ));
                }
                Ok(bytes.clone())
            }
            Node::Dir { .. } => Err(eisdir()),
        })
    }
    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let bytes = self.read_bytes(path)?;
        String::from_utf8(bytes).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "stream did not contain valid UTF-8",
            )
        })
    }
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| match parent_mut(root, &names)? {
            None => Err(eisdir()),
            Some((parent, name)) => {
                let (children, modified) = dir_mut(parent)?;
                match children.get_mut(name) {
                    Some(Node::Dir { .. }) => Err(eisdir()),
                    Some(node) => {
                        *node = Node::file(data.to_vec(), now);
                        *modified = now();
                        Ok(())
                    }
                    None => {
                        children.insert(name.clone(), Node::file(data.to_vec(), now));
                        *modified = now();
                        Ok(())
                    }
                }
            }
        })
    }
    fn append(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| match parent_mut(root, &names)? {
            None => Err(eisdir()),
            Some((parent, name)) => {
                let (children, modified) = dir_mut(parent)?;
                match children.get_mut(name) {
                    Some(Node::Dir { .. }) => Err(eisdir()),
                    Some(Node::File { bytes, .. }) => {
                        bytes.extend_from_slice(data);
                        *modified = now();
                        Ok(())
                    }
                    None => {
                        children.insert(name.clone(), Node::file(data.to_vec(), now));
                        *modified = now();
                        Ok(())
                    }
                }
            }
        })
    }
    fn touch(&self, path: &Path) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| match parent_mut(root, &names)? {
            None => Err(eisdir()),
            Some((parent, name)) => {
                let (children, modified) = dir_mut(parent)?;
                match children.get_mut(name) {
                    Some(Node::Dir { .. }) => Err(eisdir()),
                    Some(node) => {
                        node.mark_modified(now);
                        *modified = now();
                        Ok(())
                    }
                    None => {
                        children.insert(name.clone(), Node::file(Vec::new(), now));
                        *modified = now();
                        Ok(())
                    }
                }
            }
        })
    }
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| match parent_mut(root, &names)? {
            None => Err(eexist()),
            Some((parent, name)) => {
                let (children, modified) = dir_mut(parent)?;
                if children.contains_key(name) {
                    return Err(eexist());
                }
                children.insert(name.clone(), Node::dir(now));
                *modified = now();
                Ok(())
            }
        })
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| {
            let mut node = root;
            for (i, n) in names.iter().enumerate() {
                let Node::Dir { children, modified } = node else {
                    unreachable!("only directories are descended into")
                };
                let existed = children.contains_key(n);
                let child = children.entry(n.clone()).or_insert_with(|| Node::dir(now));
                if let Node::File { .. } = child {
                    // as std: the last name existing as a file is EEXIST;
                    // creating something under a file is ENOTDIR
                    return Err(if i + 1 == names.len() {
                        eexist()
                    } else {
                        enotdir()
                    });
                }
                if !existed {
                    *modified = now();
                }
                node = child;
            }
            Ok(())
        })
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| match parent_mut(root, &names)? {
            None => Err(eisdir()),
            Some((parent, name)) => {
                let (children, modified) = dir_mut(parent)?;
                match children.get(name) {
                    None => Err(enoent()),
                    Some(Node::Dir { .. }) => Err(eisdir()),
                    Some(Node::File { .. }) => {
                        children.remove(name);
                        *modified = now();
                        Ok(())
                    }
                }
            }
        })
    }
    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| match parent_mut(root, &names)? {
            None => Err(einval()),
            Some((parent, name)) => {
                let (children, modified) = dir_mut(parent)?;
                match children.get(name) {
                    None => Err(enoent()),
                    Some(Node::File { .. }) => Err(enotdir()),
                    Some(Node::Dir { .. }) => {
                        children.remove(name);
                        *modified = now();
                        Ok(())
                    }
                }
            }
        })
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let src = names(from)?;
        let dst = names(to)?;
        self.with(|root, now| {
            let src_kind = lookup(root, &src)?.kind();
            if src.is_empty() || dst.is_empty() {
                return Err(if src.is_empty() { einval() } else { eexist() });
            }
            // the destination's directory must exist
            match lookup(root, &dst[..dst.len() - 1])? {
                Node::Dir { .. } => {}
                Node::File { .. } => return Err(enotdir()),
            }
            if src == dst {
                return Ok(());
            }
            if src_kind == Kind::Dir && dst.starts_with(&src) {
                return Err(einval());
            }
            match lookup(root, &dst) {
                Ok(Node::Dir { children, .. }) => match src_kind {
                    Kind::Dir if !children.is_empty() => return Err(enotempty()),
                    Kind::Dir => {}
                    _ => return Err(eisdir()),
                },
                Ok(Node::File { .. }) if src_kind == Kind::Dir => return Err(enotdir()),
                _ => {}
            }
            let node = match parent_mut(root, &src)? {
                Some((parent, name)) => {
                    let (children, modified) = dir_mut(parent)?;
                    let node = children.remove(name).ok_or_else(enoent)?;
                    *modified = now();
                    node
                }
                None => return Err(einval()),
            };
            match parent_mut(root, &dst)? {
                Some((parent, name)) => {
                    let (children, modified) = dir_mut(parent)?;
                    children.insert(name.clone(), node);
                    *modified = now();
                    Ok(())
                }
                None => Err(eexist()),
            }
        })
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<io::Result<Entry>>> {
        let names = names(path)?;
        self.with(|root, _| match lookup(root, &names)? {
            Node::File { .. } => Err(enotdir()),
            Node::Dir { children, .. } => Ok(children
                .iter()
                .map(|(name, node)| {
                    Ok(Entry {
                        name: name.clone(),
                        kind: Ok(node.kind()),
                    })
                })
                .collect()),
        })
    }
    fn copy_file(&self, from: &Path, to: &Path) -> io::Result<()> {
        let src = names(from)?;
        let bytes = self.with(|root, _| match lookup(root, &src)? {
            Node::File { bytes, .. } => Ok(Some(bytes.clone())),
            // opening a directory works; reading it fails, after the
            // destination was opened (as std::fs::copy does)
            Node::Dir { .. } => Ok(None),
        })?;
        match bytes {
            Some(bytes) => self.write(to, &bytes),
            None => {
                self.write(to, &[])?;
                Err(eisdir())
            }
        }
    }

    fn open_handle(&self, path: &Path, mode: OpenMode) -> io::Result<Box<dyn FsHandle>> {
        let names = names(path)?;
        let initial_cursor = self.with(|root, now| match mode {
            OpenMode::Read => match lookup(root, &names)? {
                Node::File { .. } => Ok(0u64),
                Node::Dir { .. } => Err(eisdir()),
            },
            OpenMode::Write => {
                let Some((parent, name)) = parent_mut(root, &names)? else {
                    return Err(eisdir());
                };
                let (children, modified) = dir_mut(parent)?;
                match children.get_mut(name) {
                    Some(Node::Dir { .. }) => return Err(eisdir()),
                    Some(node) => *node = Node::file(Vec::new(), now),
                    None => {
                        children.insert(name.clone(), Node::file(Vec::new(), now));
                    }
                }
                *modified = now();
                Ok(0u64)
            }
            OpenMode::Append | OpenMode::ReadWrite => {
                let Some((parent, name)) = parent_mut(root, &names)? else {
                    return Err(eisdir());
                };
                let (children, modified) = dir_mut(parent)?;
                let len = match children.get_mut(name) {
                    Some(Node::Dir { .. }) => return Err(eisdir()),
                    Some(Node::File { bytes, .. }) => bytes.len() as u64,
                    None => {
                        children.insert(name.clone(), Node::file(Vec::new(), now));
                        *modified = now();
                        0u64
                    }
                };
                Ok(if mode == OpenMode::Append { len } else { 0 })
            }
        })?;
        Ok(Box::new(MemHandle {
            root: std::sync::Arc::clone(&self.root),
            names,
            mode,
            cursor: initial_cursor,
            clock: self.clock,
        }))
    }

    fn set_permissions(&self, path: &Path, _mode: u32) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, _| {
            let _ = lookup(root, &names)?;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "fs.chmod: not supported on in-memory filesystem",
            ))
        })
    }

    fn symlink(&self, _target: &Path, _link: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "fs.symlink: symlinks are not supported on in-memory filesystem",
        ))
    }

    fn create_new_empty(&self, path: &Path) -> io::Result<()> {
        let names = names(path)?;
        self.with(|root, now| match parent_mut(root, &names)? {
            None => Err(eexist()),
            Some((parent, name)) => {
                let (children, modified) = dir_mut(parent)?;
                if children.contains_key(name) {
                    return Err(eexist());
                }
                children.insert(name.clone(), Node::file(Vec::new(), now));
                *modified = now();
                Ok(())
            }
        })
    }
}

struct MemHandle {
    root: std::sync::Arc<std::sync::Mutex<Node>>,
    names: Vec<OsString>,
    mode: OpenMode,
    cursor: u64,
    clock: Clock,
}

impl FsHandle for MemHandle {
    fn read_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if matches!(self.mode, OpenMode::Write | OpenMode::Append) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "handle is not opened for reading",
            ));
        }
        let root = self.root.lock().unwrap_or_else(|e| e.into_inner());
        let Node::File { bytes, .. } = lookup(&root, &self.names)? else {
            return Err(eisdir());
        };
        let pos = self.cursor.min(bytes.len() as u64) as usize;
        let avail = &bytes[pos..];
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        self.cursor = (pos + n) as u64;
        Ok(n)
    }

    fn write_chunk(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.mode == OpenMode::Read {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "handle is not opened for writing",
            ));
        }
        let mut root = self.root.lock().unwrap_or_else(|e| e.into_inner());
        let Node::File { bytes, modified } = lookup_mut(&mut root, &self.names)? else {
            return Err(eisdir());
        };
        if self.mode == OpenMode::Append {
            self.cursor = bytes.len() as u64;
        }
        let pos = usize::try_from(self.cursor).unwrap_or(usize::MAX);
        let end = pos.saturating_add(data.len());
        if end > crate::stdlib::MAX_STDLIB_ALLOC_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "in-memory file exceeds the {}-byte limit",
                    crate::stdlib::MAX_STDLIB_ALLOC_BYTES
                ),
            ));
        }
        if end > bytes.len() {
            bytes.resize(end, 0);
        }
        bytes[pos..end].copy_from_slice(data);
        *modified = (self.clock)();
        self.cursor = end as u64;
        Ok(data.len())
    }

    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        let root = self.root.lock().unwrap_or_else(|e| e.into_inner());
        let Node::File { bytes, .. } = lookup(&root, &self.names)? else {
            return Err(eisdir());
        };
        let len = bytes.len() as i64;
        let target = match pos {
            io::SeekFrom::Start(n) => n as i64,
            io::SeekFrom::Current(d) => (self.cursor as i64).saturating_add(d),
            io::SeekFrom::End(d) => len.saturating_add(d),
        };
        if target < 0 {
            return Err(einval());
        }
        self.cursor = target as u64;
        Ok(self.cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// A clock that moves one second per read, from 1000 s after the epoch.
    static TICKS: AtomicU64 = AtomicU64::new(1000);
    fn ticking() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(TICKS.fetch_add(1, Ordering::SeqCst))
    }

    fn mtime(fs: &MemFs, path: &str) -> SystemTime {
        fs.metadata(Path::new(path)).unwrap().modified
    }

    /// Every time MemFs stamps comes from the clock it was given, never from
    /// `SystemTime::now()` directly: that panics on wasm32-unknown-unknown and
    /// took down every browser session granted `fs` (#534).
    #[test]
    fn mem_fs_times_come_from_its_clock() {
        let fs = MemFs::with_clock(ticking);
        let at = |t: SystemTime| t.duration_since(UNIX_EPOCH).unwrap().as_secs();
        let made = at(mtime(&fs, "/"));
        assert!((1000..2000).contains(&made), "root stamped {made}");

        fs.write(Path::new("/a.txt"), b"hi").unwrap();
        let file = at(mtime(&fs, "/a.txt"));
        let root = at(mtime(&fs, "/"));
        assert!(
            file > made && root > made,
            "file {file}, root {root}, made {made}"
        );

        fs.write(Path::new("/a.txt"), b"again").unwrap();
        assert!(at(mtime(&fs, "/a.txt")) > file);
        fs.touch(Path::new("/a.txt")).unwrap();
        fs.create_dir(Path::new("/d")).unwrap();
        let dir = at(mtime(&fs, "/d"));
        assert!(dir > file && dir < 2000, "dir {dir}");
    }

    /// `HostCapsBuilder::fs_memory_with_clock` hands its clock to the tree, and
    /// `fs.stat` reports that clock's time in seconds.
    #[test]
    fn fs_stat_reports_the_injected_clock() {
        fn fixed() -> SystemTime {
            UNIX_EPOCH + Duration::from_millis(1_700_000_000_123)
        }
        let caps = crate::host_caps::HostCapsBuilder::new()
            .fs_memory_with_clock(fixed)
            .build();
        let call = |cap: &str, args: Vec<crate::Value>| caps.get(cap).unwrap().call(args).unwrap();
        let s = |t: &str| crate::Value::Str(t.to_string());
        call("fs.write", vec![s("x.txt"), s("1")]);
        let stat = call("fs.stat", vec![s("x.txt")]).unwrap();
        assert!(
            stat.to_string().contains("1700000000"),
            "fs.stat gave {stat}"
        );
    }

    /// Native default: `MemFs::new` stamps with the system clock, as before.
    #[test]
    fn mem_fs_new_uses_the_system_clock() {
        let before = SystemTime::now();
        let fs = MemFs::new();
        fs.write(Path::new("/f"), b"").unwrap();
        let t = mtime(&fs, "/f");
        assert!(t >= before && t <= SystemTime::now());
    }
}
