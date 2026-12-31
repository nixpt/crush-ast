//! `term.*` host capabilities (issue #636): single-key input without a line,
//! raw mode and terminal size — what interactive programs (games, TUIs) need
//! that `io.read_line` cannot give.
//!
//! All three caps are granted together by `--term`. Key names are
//! browser-style — the same vocabulary crush-gui's `ui.*` key events use
//! (captain's ruling on #636): `Enter`, `Escape`, `Tab`, `Backspace`,
//! `ArrowUp`/`ArrowDown`/`ArrowLeft`/`ArrowRight`, `Home`, `End`, `PageUp`,
//! `PageDown`, `Delete`, `Insert`, `F1`…`F12`, single characters as
//! themselves (`a`, `A`, `?`, ` `), and modifiers as lowercase prefixes
//! (`ctrl+c`, `alt+Enter`, `shift+ArrowUp`). A resize arrives as `"resize"`.
//!
//! Input sources, in the order [`TermReadKeyCap`] consults them:
//!
//! 1. bytes queued by the host ([`HostCapsBuilder::term_input`]) — how tests
//!    and keyboard-owning hosts script keys;
//! 2. process stdin — the same bytes a TTY or a pipe delivers, decoded with
//!    the same key names by one decoder, so
//!    `printf 'a\x1b[A' | crush-run --term …` scripts keys exactly as a
//!    terminal types them.
//!
//! # One stdin, shared with `io.read`/`io.read_line`
//!
//! `term.read_key`, `io.read` and `io.read_line` all take their bytes from the
//! VM's one process-stdin queue (CRUSH-636). Whichever runs next gets what the
//! previous one did not consume: `io.read_line()` a name and then read the keys
//! that follow, or read keys and then read the rest of that same line. Two
//! independent readers would lose input in both directions.
//!
//! Timeout semantics: `0` polls (null when nothing is buffered), a positive
//! value waits up to that many milliseconds, a negative value blocks. Never
//! panics: errors are returned, EOF is null.
//!
//! The terminal state itself belongs to the runner: [`TermGuard`] restores
//! raw mode off and the cursor visible on normal exit, error and panic —
//! while raw mode is on, Ctrl-C is delivered as the key `"ctrl+c"` (ISIG is
//! off in raw mode), so the program decides what it means and the guard
//! still restores on the way out.

use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};

use crush_vm::host::HostCapError;
use crush_vm::vm::{MapStore, Value};
use crush_vm::{HostCap, HostCapSpec, HostCaps};

/// Byte source queued by the host for [`TermReadKeyCap`]; consumed before
/// stdin. Each call takes the next key's bytes; when it runs out the cap
/// reports end of input (null).
pub type TermInput = Arc<Mutex<Vec<u8>>>;

/// Set once `term.raw(true)` has run on a real terminal, so the restore
/// path knows the cursor may need showing.
static RAW_USED: AtomicBool = AtomicBool::new(false);

/// The termios `term.raw(true)` replaced, reachable from a signal handler
/// (null while the terminal is in its normal mode). Kept as an atomic pointer
/// rather than behind a lock because the handler must not block.
#[cfg(unix)]
static SAVED_TERMIOS: AtomicPtr<libc::termios> = AtomicPtr::new(std::ptr::null_mut());

/// One blocking policy for fetching the next input byte.
#[derive(Clone, Copy, PartialEq)]
enum Wait {
    /// Only what is already buffered.
    Now,
    /// Poll for up to this many milliseconds.
    Ms(i32),
    /// Block until a byte or end of input.
    Forever,
}

impl Wait {
    /// The wait as `take_stdin_byte` takes it.
    fn ms(self) -> i32 {
        match self {
            Wait::Now => 0,
            Wait::Ms(m) => m,
            Wait::Forever => -1,
        }
    }
}

type NextByte<'a> = dyn FnMut(Wait) -> Option<u8> + 'a;

/// Next byte of the process stdin under `wait`, or `None` (timeout / EOF).
///
/// Goes through the VM's one stdin queue (CRUSH-636), which `io.read` and
/// `io.read_line` read too: bytes either of them read ahead are still here
/// for the key decoder, and bytes the decoder stops at start their next line.
fn stdin_next(wait: Wait) -> Option<u8> {
    match crush_vm::io_read::take_stdin_byte(wait.ms()) {
        Ok(crush_vm::io_read::StdinByte::Byte(b)) => Some(b),
        Ok(crush_vm::io_read::StdinByte::Eof | crush_vm::io_read::StdinByte::TimedOut) | Err(_) => {
            None
        }
    }
}

/// True when stdin is a terminal (crossterm's TTY check).
fn stdin_is_tty() -> bool {
    use crossterm::tty::IsTty;
    std::io::stdin().is_tty()
}

/// Decode the key starting at `first`, pulling continuation bytes from
/// `next` with `cont` as their blocking policy. A lone ESC, a truncated
/// sequence or invalid UTF-8 still yields a name (or U+FFFD) — never a panic.
fn decode_key(first: u8, next: &mut NextByte, cont: Wait) -> Option<String> {
    Some(match first {
        0x1b => escape_sequence(next, cont),
        0x0d | 0x0a => "Enter".to_string(),
        0x09 => "Tab".to_string(),
        0x7f => "Backspace".to_string(),
        0x08 => "ctrl+h".to_string(),
        0x00 => "ctrl+Space".to_string(),
        0x01..=0x07 | 0x0b | 0x0c | 0x0e..=0x1a => ctrl_name(first),
        0x1c..=0x1f => ctrl_name(first),
        0x20..=0x7e => (first as char).to_string(),
        _ => utf8_char(first, next, cont),
    })
}

/// Control byte 0x01–0x1a is Ctrl plus the letter at byte − 0x60; the four
/// separator bytes keep their usual spellings.
fn ctrl_name(b: u8) -> String {
    match b {
        0x1c => "ctrl+\\".to_string(),
        0x1d => "ctrl+]".to_string(),
        0x1e => "ctrl+^".to_string(),
        0x1f => "ctrl+_".to_string(),
        other => format!("ctrl+{}", (other + 0x60) as char),
    }
}

fn escape_sequence(next: &mut NextByte, cont: Wait) -> String {
    match next(cont) {
        // Lone ESC (nothing followed) — or ESC at end of input.
        None => "Escape".to_string(),
        Some(b'[') => csi_sequence(next, cont),
        Some(b'O') => ss3_sequence(next, cont),
        // Alt plus a character (ESC a = alt+a), possibly multi-byte.
        Some(b) if b >= 0x80 => format!("alt+{}", utf8_char(b, next, cont)),
        Some(b) if b >= 0x20 => format!("alt+{}", b as char),
        Some(_) => "Escape".to_string(),
    }
}

/// CSI (`ESC [ … final`). Parameters are 0x20–0x3f, the final byte 0x40–0x7e.
fn csi_sequence(next: &mut NextByte, cont: Wait) -> String {
    let mut params = Vec::new();
    let final_byte = loop {
        match next(cont) {
            None => return "Escape".to_string(), // truncated sequence
            Some(b) if (0x40..=0x7e).contains(&b) => break b,
            Some(b) => params.push(b),
        }
    };
    let param_str = String::from_utf8_lossy(&params).into_owned();
    // `ESC [ Z` is shift-Tab; xterm sends no modifier parameter for it.
    if final_byte == b'Z' {
        return "shift+Tab".to_string();
    }
    // `~` finals put the key id in the first parameter, so a modifier can
    // only be read when one follows a `;` (`ESC [ 1 ; 5 A` = ctrl+ArrowUp).
    let modifier = csi_modifier(&param_str, final_byte == b'~');
    let prefix = modifier_prefix(modifier);
    let base = match final_byte {
        b'A' => "ArrowUp",
        b'B' => "ArrowDown",
        b'C' => "ArrowRight",
        b'D' => "ArrowLeft",
        b'H' => "Home",
        b'F' => "End",
        b'~' => tilde_name(&param_str),
        _ => "Unidentified",
    };
    format!("{prefix}{base}")
}

/// xterm modifier parameter (the part after the last `;`): 1 = none,
/// 2 = shift, 3 = alt, 4 = alt+shift, 5 = ctrl, … — the low three bits of
/// `n − 1` are shift/alt/ctrl.
fn csi_modifier(params: &str, tilde: bool) -> u8 {
    if tilde || !params.contains(';') {
        return 0;
    }
    match params.rsplit(';').next().unwrap_or("").parse::<u8>() {
        Ok(n) if (2..=16).contains(&n) => (n - 1) & 0b111,
        _ => 0,
    }
}

fn modifier_prefix(mods: u8) -> String {
    let mut s = String::new();
    if mods & 0b100 != 0 {
        s.push_str("ctrl+");
    }
    if mods & 0b010 != 0 {
        s.push_str("alt+");
    }
    if mods & 0b001 != 0 {
        s.push_str("shift+");
    }
    s
}

/// `… m ~` finals: the first parameter names the key.
fn tilde_name(params: &str) -> &'static str {
    let id: u32 = params.split(';').next().unwrap_or("").parse().unwrap_or(0);
    match id {
        1 | 7 => "Home",
        2 => "Insert",
        3 => "Delete",
        4 | 8 => "End",
        5 => "PageUp",
        6 => "PageDown",
        11 => "F1",
        12 => "F2",
        13 => "F3",
        14 => "F4",
        15 => "F5",
        17 => "F6",
        18 => "F7",
        19 => "F8",
        20 => "F9",
        21 => "F10",
        23 => "F11",
        24 => "F12",
        _ => "Unidentified",
    }
}

/// SS3 (`ESC O <byte>`): application-cursor-key mode arrows and F1–F4.
fn ss3_sequence(next: &mut NextByte, cont: Wait) -> String {
    match next(cont) {
        Some(b'A') => "ArrowUp".to_string(),
        Some(b'B') => "ArrowDown".to_string(),
        Some(b'C') => "ArrowRight".to_string(),
        Some(b'D') => "ArrowLeft".to_string(),
        Some(b'H') => "Home".to_string(),
        Some(b'F') => "End".to_string(),
        Some(b'P') => "F1".to_string(),
        Some(b'Q') => "F2".to_string(),
        Some(b'R') => "F3".to_string(),
        Some(b'S') => "F4".to_string(),
        Some(_) => "Unidentified".to_string(),
        None => "Escape".to_string(),
    }
}

/// Collect a (possibly multi-byte) UTF-8 character starting at `first`;
/// invalid or truncated input decodes to U+FFFD rather than panicking.
fn utf8_char(first: u8, next: &mut NextByte, cont: Wait) -> String {
    let len = match first {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    };
    let mut bytes = vec![first];
    for _ in 1..len {
        match next(cont) {
            Some(b) if (0x80..=0xbf).contains(&b) => bytes.push(b),
            _ => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

// ─────────────────────────────────────────────────────────────────────────────
// Terminal state (crossterm for the platform bits, our decoder for keys)
// ─────────────────────────────────────────────────────────────────────────────

/// Set by the SIGWINCH handler: a resize is reported as the key `"resize"` by
/// the next `term.read_key` (the terminal signals it out of band, not as input
/// bytes). Never set on hosts without SIGWINCH.
static RESIZED: AtomicBool = AtomicBool::new(false);

/// Take a pending resize notification, if there is one.
fn take_resize() -> bool {
    RESIZED.swap(false, Ordering::SeqCst)
}

// ─────────────────────────────────────────────────────────────────────────────
// The capabilities
// ─────────────────────────────────────────────────────────────────────────────

fn timeout_arg(cap: &str, args: &[Value]) -> Result<i64, String> {
    match args.first() {
        Some(Value::Int(ms)) => Ok(*ms),
        other => Err(format!(
            "{cap}: expected int timeout in milliseconds (0 polls, negative blocks), got {}",
            other.map_or("nothing".to_string(), |v| v.to_string())
        )),
    }
}

/// `term.read_key(timeout_ms)` → the key's browser-style name, or null on
/// timeout / end of input (`--term`). A resize arrives as `"resize"`.
pub struct TermReadKeyCap {
    input: Option<TermInput>,
}

/// What a single `read_key` attempt produced.
enum KeyWait {
    /// A decoded key name.
    Key(String),
    /// End of input: scripted source drained, or the pipe reached EOF.
    Eof,
    /// The wait expired without a key (poll returned nothing).
    TimedOut,
}

impl TermReadKeyCap {
    fn read_key_inner(&self, timeout_ms: i64) -> Result<KeyWait, String> {
        // 1. Host-queued keys (tests, keyboard-owning hosts). A script is
        // complete, so continuation bytes never wait and running out is EOF.
        if let Some(input) = &self.input {
            let mut g = input.lock().unwrap_or_else(|e| e.into_inner());
            let mut next = |_: Wait| {
                if g.is_empty() {
                    None
                } else {
                    Some(g.remove(0))
                }
            };
            return Ok(match next(Wait::Now) {
                None => KeyWait::Eof,
                Some(b) => decode_key(b, &mut next, Wait::Now).map_or(KeyWait::Eof, KeyWait::Key),
            });
        }
        // 2. A window resize that arrived while nothing was reading is the
        // next "key": the terminal reports it out of band.
        if stdin_is_tty() && take_resize() {
            return Ok(KeyWait::Key("resize".to_string()));
        }
        // 3. The process stdin, through the one queue `io.read` and
        // `io.read_line` use (so mixing them never loses input), with one
        // decoder for a terminal and a pipe alike. `0` polls — buffered keys
        // only; a positive timeout waits for the first byte and briefly for
        // the rest of an escape sequence; negative blocks.
        let cont = if timeout_ms == 0 {
            Wait::Now
        } else {
            Wait::Ms(10)
        };
        let first = match timeout_ms {
            t if t < 0 => Wait::Forever,
            0 => Wait::Now,
            t => Wait::Ms(t.min(i32::MAX as i64) as i32),
        };
        let mut next = stdin_next;
        Ok(match next(first) {
            None => {
                // A signal cut the wait short rather than the input ending:
                // a resize is the one such signal worth reporting.
                if stdin_is_tty() && take_resize() {
                    return Ok(KeyWait::Key("resize".to_string()));
                }
                if crush_vm::io_read::stdin_exhausted() {
                    KeyWait::Eof
                } else {
                    KeyWait::TimedOut
                }
            }
            Some(b) => decode_key(b, &mut next, cont).map_or(KeyWait::Eof, KeyWait::Key),
        })
    }
}

impl HostCap for TermReadKeyCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "term.read_key".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn effects(&self) -> Option<&'static [&'static str]> {
        Some(&["term/input"])
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let timeout = timeout_arg("term.read_key", &args)?;
        Ok(match self.read_key_inner(timeout)? {
            KeyWait::Key(name) => Some(Value::Str(name)),
            // The program's own timeout firing, and end of input, are both
            // null; only the wall budget speaks in errors.
            KeyWait::Eof | KeyWait::TimedOut => None,
        })
    }

    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        deadline_ms: u64,
    ) -> Result<Option<Value>, HostCapError> {
        let timeout = timeout_arg("term.read_key", &args).map_err(HostCapError::Message)?;
        // The program's own timeout governs while it is inside the VM's
        // remaining wall budget; past that the budget does, reported as a
        // timeout like `time.sleep` does. End of input is a null, never a
        // timeout, whichever wait ran out first.
        let deadline_governs = timeout < 0 || timeout as u64 > deadline_ms;
        let effective = if deadline_governs {
            deadline_ms as i64
        } else {
            timeout
        };
        match self.read_key_inner(effective) {
            Ok(KeyWait::TimedOut) if deadline_governs => Err(HostCapError::Timeout),
            other => other
                .map(|k| match k {
                    KeyWait::Key(name) => Some(Value::Str(name)),
                    KeyWait::Eof | KeyWait::TimedOut => None,
                })
                .map_err(HostCapError::Message),
        }
    }

    fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> crush_vm::HostCapPoll {
        // Scripted test input completes immediately without waiting.
        if self.input.is_some() {
            return crush_vm::HostCapPoll::Ready(self.call_with_deadline(args, deadline_ms));
        }
        let timeout = match timeout_arg("term.read_key", &args) {
            Ok(t) => t,
            Err(e) => return crush_vm::HostCapPoll::Ready(Err(HostCapError::Message(e))),
        };
        if timeout == 0 {
            return crush_vm::HostCapPoll::Ready(self.call_with_deadline(args, deadline_ms));
        }
        let deadline_governs = timeout < 0 || timeout as u64 > deadline_ms;
        let effective_ms = if deadline_governs {
            deadline_ms
        } else {
            timeout as u64
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(effective_ms);
        let mut op = PendingReadKeyOp {
            deadline,
            deadline_governs,
        };
        match crush_vm::PendingCapOp::poll(&mut op) {
            crush_vm::PendingPoll::Ready(res) => crush_vm::HostCapPoll::Ready(res),
            crush_vm::PendingPoll::Pending { wake_at } => crush_vm::HostCapPoll::Pending {
                op: Box::new(op),
                wake_at,
            },
        }
    }
}

struct PendingReadKeyOp {
    deadline: std::time::Instant,
    deadline_governs: bool,
}

impl crush_vm::PendingCapOp for PendingReadKeyOp {
    fn poll(&mut self) -> crush_vm::PendingPoll {
        if stdin_is_tty() && take_resize() {
            return crush_vm::PendingPoll::Ready(Ok(Some(Value::Str("resize".to_string()))));
        }
        let mut next = stdin_next;
        match next(Wait::Now) {
            Some(b) => {
                let key = decode_key(b, &mut next, Wait::Ms(10)).map(Value::Str);
                crush_vm::PendingPoll::Ready(Ok(key))
            }
            None => {
                if stdin_is_tty() && take_resize() {
                    return crush_vm::PendingPoll::Ready(Ok(Some(Value::Str(
                        "resize".to_string(),
                    ))));
                }
                if crush_vm::io_read::stdin_exhausted() {
                    return crush_vm::PendingPoll::Ready(Ok(None));
                }
                if std::time::Instant::now() >= self.deadline {
                    if self.deadline_governs {
                        crush_vm::PendingPoll::Ready(Err(HostCapError::Timeout))
                    } else {
                        crush_vm::PendingPoll::Ready(Ok(None))
                    }
                } else {
                    crush_vm::PendingPoll::Pending {
                        wake_at: Some(self.deadline),
                    }
                }
            }
        }
    }
}

/// `term.raw(on)` — enter or leave raw / no-echo mode (`--term`). A no-op on
/// non-TTY input (a pipe has no mode to change); errors are returned, never
/// panicked. While raw mode is on the host keeps the terminal restorable:
/// see [`TermGuard`].
pub struct TermRawCap;

impl HostCap for TermRawCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "term.raw".to_string(),
            argc: Some(1),
            returns: false,
        }
    }

    fn effects(&self) -> Option<&'static [&'static str]> {
        Some(&["term/output"])
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let on = match args.first() {
            Some(Value::Bool(on)) => *on,
            other => {
                return Err(format!(
                    "term.raw: expected bool, got {}",
                    other.map_or("nothing".to_string(), |v| v.to_string())
                ));
            }
        };
        if on {
            raw_on()?;
        } else {
            raw_off();
        }
        Ok(None)
    }
}

/// Enter raw / no-echo mode, remembering the termios to restore.
///
/// Unix goes through `tcgetattr`/`cfmakeraw`/`tcsetattr` rather than
/// crossterm's `enable_raw_mode` so the exact previous state sits in a static
/// a signal handler can restore (see [`restore_on_signal`]). No-op when stdin
/// is not a terminal, and errors are returned, never panicked.
#[cfg(unix)]
fn raw_on() -> Result<(), String> {
    if !stdin_is_tty() {
        return Ok(());
    }
    let mut orig: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: fd 0 with a valid termios out-parameter.
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut orig) } != 0 {
        return Ok(()); // reported as a TTY but not one we can read: leave it
    }
    // Already raw with the original state saved (a second `term.raw(true)`,
    // or the REPL re-running its session): keep that original, so the restore
    // brings back the terminal from before raw mode, not a raw one (#738).
    // The line editor may have changed the mode in between, so set raw again.
    if !SAVED_TERMIOS.load(Ordering::SeqCst).is_null() {
        let mut raw = orig;
        // SAFETY: libc calls on a copy of the termios just read.
        unsafe {
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) != 0 {
                return Err(format!("term.raw: {}", std::io::Error::last_os_error()));
            }
        }
        RAW_USED.store(true, Ordering::SeqCst);
        return Ok(());
    }
    let new_ptr = Box::into_raw(Box::new(orig));
    let previous = SAVED_TERMIOS.swap(new_ptr, Ordering::SeqCst);
    let mut raw = orig;
    // SAFETY: libc calls on a copy of the termios just read; TCSANOW keeps
    // typed-ahead input, which the shared stdin queue may still be holding.
    unsafe {
        libc::cfmakeraw(&mut raw);
        if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) != 0 {
            let err = std::io::Error::last_os_error();
            // Only reclaim `new_ptr` if `restore_on_signal` did not consume it.
            // If the CAS fails, the signal handler already consumed `new_ptr`
            // and restored the terminal, so `previous` (if non-null) is now
            // orphaned and must be freed instead of restored.
            if SAVED_TERMIOS
                .compare_exchange(new_ptr, previous, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                drop(Box::from_raw(new_ptr));
            } else if !previous.is_null() {
                drop(Box::from_raw(previous));
            }
            return Err(format!("term.raw: {err}"));
        }
    }
    if !previous.is_null() {
        // SAFETY: previous came from Box::into_raw above (a repeat raw_on).
        unsafe { drop(Box::from_raw(previous)) };
    }
    RAW_USED.store(true, Ordering::SeqCst);
    Ok(())
}

/// Leave raw mode, restoring the termios [`raw_on`] saved.
#[cfg(unix)]
fn raw_off() {
    restore_termios();
    RAW_USED.store(false, Ordering::SeqCst);
}

#[cfg(not(unix))]
fn raw_on() -> Result<(), String> {
    if stdin_is_tty() {
        crossterm::terminal::enable_raw_mode().map_err(|e| format!("term.raw: {e}"))?;
        RAW_USED.store(true, Ordering::SeqCst);
    }
    Ok(())
}

#[cfg(not(unix))]
fn raw_off() {
    let _ = crossterm::terminal::disable_raw_mode();
    RAW_USED.store(false, Ordering::SeqCst);
}

/// Put back the termios saved by `term.raw(true)`, if there is one. Safe to
/// call any time, any number of times, from normal code.
#[cfg(unix)]
fn restore_termios() {
    let saved = SAVED_TERMIOS.swap(std::ptr::null_mut(), Ordering::SeqCst);
    if !saved.is_null() {
        // SAFETY: the pointer came from Box::into_raw in raw_on; give the
        // terminal its state back, then reclaim the box.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved);
            drop(Box::from_raw(saved));
        }
    }
}

/// Is raw mode on because of `term.raw(true)`?
fn raw_is_on() -> bool {
    #[cfg(unix)]
    return !SAVED_TERMIOS.load(Ordering::SeqCst).is_null();
    #[cfg(not(unix))]
    return crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
}

/// Raw mode taken off by [`suspend_raw`]; dropping it puts raw mode back.
pub struct SuspendedRaw {
    was_on: bool,
}

/// Take raw mode off for as long as the returned guard lives, if the program
/// has it on, so a host that shares the terminal with a stopped program (the
/// debugger's prompt) can read a line with echo and a working Enter. Does
/// nothing when raw mode is off.
pub fn suspend_raw() -> SuspendedRaw {
    let was_on = raw_is_on();
    if was_on {
        #[cfg(unix)]
        restore_termios();
        #[cfg(not(unix))]
        let _ = crossterm::terminal::disable_raw_mode();
    }
    SuspendedRaw { was_on }
}

impl Drop for SuspendedRaw {
    fn drop(&mut self) {
        if self.was_on {
            let _ = raw_on();
        }
    }
}

/// `term.size()` → `{"cols", "rows"}` (`--term`). When the size cannot be
/// asked (non-TTY input, or the ioctl fails) the classic 80×24 default is
/// returned, so layout code still runs in tests.
pub struct TermSizeCap;

impl HostCap for TermSizeCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "term.size".to_string(),
            argc: Some(0),
            returns: true,
        }
    }

    fn effects(&self) -> Option<&'static [&'static str]> {
        Some(&["term/output"])
    }

    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
        let mut m = MapStore::new();
        m.insert("cols".to_string(), Value::Int(cols as i64));
        m.insert("rows".to_string(), Value::Int(rows as i64));
        Ok(Some(Value::map_from(m)))
    }
}

/// Register the `term.*` capabilities on a host registry.
pub fn register(caps: &mut HostCaps, input: Option<TermInput>) {
    caps.register(Box::new(TermReadKeyCap { input }));
    caps.register(Box::new(TermRawCap));
    caps.register(Box::new(TermSizeCap));
}

// ─────────────────────────────────────────────────────────────────────────────
// The restore guarantee (lives in the runner, not in a cap)
// ─────────────────────────────────────────────────────────────────────────────

/// Put the terminal back the way the host found it: raw mode off and, when
/// raw mode ran, the cursor visible. Safe to call any time, any number of
/// times, with or without a TTY — never panics, writes nothing unless raw
/// mode was used.
pub fn restore_terminal() {
    #[cfg(unix)]
    restore_termios();
    #[cfg(not(unix))]
    let _ = crossterm::terminal::disable_raw_mode();
    if RAW_USED.swap(false, Ordering::SeqCst) {
        let _ = crossterm::execute!(std::io::stdout(), crossterm::cursor::Show);
    }
}

/// Restore the terminal, then die the way the signal's default disposition
/// would, so a supervisor still sees the usual exit status.
///
/// Async-signal-safe by construction: atomic swaps, `tcsetattr`, `write(2)`,
/// `signal` and `raise` — no locks, no allocation, no Rust panics (`tcsetattr`
/// and `write` are on the POSIX async-signal-safe list). The saved termios box
/// is deliberately leaked: the process does not survive this call.
#[cfg(unix)]
extern "C" fn restore_on_signal(sig: libc::c_int) {
    // Swapped to null first, so a second signal during the restore does nothing.
    let saved = SAVED_TERMIOS.swap(std::ptr::null_mut(), Ordering::SeqCst);
    // SAFETY: see the function doc.
    unsafe {
        if !saved.is_null() {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved);
        }
        // Only a run that used raw mode gets the reset bytes; one that never
        // did (stdout piped to a file, say) gets nothing extra (#738 review).
        if !saved.is_null() || RAW_USED.swap(false, Ordering::SeqCst) {
            const RESET: &[u8] = b"\x1b[0m\x1b[?25h";
            libc::write(libc::STDOUT_FILENO, RESET.as_ptr().cast(), RESET.len());
        }
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

/// SIGWINCH: remember that the terminal was resized; the next `term.read_key`
/// reports it as the key `"resize"`.
#[cfg(unix)]
extern "C" fn note_resize(_sig: libc::c_int) {
    RESIZED.store(true, Ordering::SeqCst);
}

/// The signals a guard handles, each with its handler: those that end a process
/// from outside — `kill`, `timeout`, a supervisor, a closing terminal — restore
/// the terminal first. SIGKILL cannot be handled by anyone; a terminal killed
/// that way stays raw until the shell resets it (`stty sane`).
#[cfg(unix)]
fn handled_signals() -> [(libc::c_int, libc::sighandler_t); 5] {
    let restore: extern "C" fn(libc::c_int) = restore_on_signal;
    let resize: extern "C" fn(libc::c_int) = note_resize;
    let restore = restore as libc::sighandler_t;
    [
        (libc::SIGINT, restore),
        (libc::SIGTERM, restore),
        (libc::SIGHUP, restore),
        (libc::SIGQUIT, restore),
        (libc::SIGWINCH, resize as libc::sighandler_t),
    ]
}

/// What the live [`TermGuard`]s share: how many there are, and the signal
/// dispositions the first one replaced.
#[cfg(unix)]
struct Installed {
    guards: usize,
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

#[cfg(unix)]
static INSTALLED: Mutex<Installed> = Mutex::new(Installed {
    guards: 0,
    previous: Vec::new(),
});

/// The disposition `sig` has now.
#[cfg(unix)]
fn disposition(sig: libc::c_int) -> libc::sigaction {
    // SAFETY: a null new action only queries; the out-parameter is valid.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        libc::sigaction(sig, std::ptr::null(), &mut now);
        now
    }
}

/// Count a guard in; the first one installs the handlers.
#[cfg(unix)]
fn add_signal_handlers() {
    let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
    installed.guards += 1;
    if installed.guards > 1 {
        return;
    }
    for (sig, handler) in handled_signals() {
        installed.previous.push((sig, disposition(sig)));
        // SAFETY: plain extern "C" fns are valid signal handlers.
        unsafe { libc::signal(sig, handler) };
    }
}

/// Count a guard out; the last one puts the previous dispositions back, except
/// where something else has since replaced ours.
#[cfg(unix)]
fn remove_signal_handlers() {
    let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
    installed.guards -= 1;
    if installed.guards > 0 {
        return;
    }
    let previous = std::mem::take(&mut installed.previous);
    for ((sig, previous), (_, ours)) in previous.into_iter().zip(handled_signals()) {
        if disposition(sig).sa_sigaction == ours {
            // SAFETY: `previous` is a disposition `sigaction` gave us.
            unsafe { libc::sigaction(sig, &previous, std::ptr::null_mut()) };
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How often the panic hook restored the terminal, on the panicking thread.
    static HOOK_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Chain the restoring panic hook, once per process. It stays installed after
/// the last guard: a hook can't be taken out while the thread is panicking, or
/// from under one chained later, and without raw mode it does nothing.
fn install_panic_hook() {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            #[cfg(test)]
            HOOK_RUNS.with(|n| n.set(n.get() + 1));
            previous(info);
        }));
    });
}

/// Runner-side guard for `--term` runs (#636): dropping it restores the
/// terminal, the panic hook is chained so a panicking program leaves a usable
/// terminal behind, and SIGINT/SIGTERM/SIGHUP/SIGQUIT are handled so a signal
/// from outside does too.
///
/// Install one around each run; nested and repeated guards share one panic hook
/// and one set of signal handlers, and the last guard to go puts the previous
/// signal dispositions back (#731).
pub struct TermGuard {
    _private: (),
}

impl TermGuard {
    pub fn install() -> Self {
        #[cfg(unix)]
        add_signal_handlers();
        install_panic_hook();
        TermGuard { _private: () }
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        restore_terminal();
        #[cfg(unix)]
        remove_signal_handlers();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decode a whole script's keys from static bytes, then two reads past
    /// the end prove end of input is null, not an error or a hang.
    fn keys(bytes: &[u8]) -> Vec<Option<String>> {
        let input: TermInput = Arc::new(Mutex::new(bytes.to_vec()));
        let cap = TermReadKeyCap { input: Some(input) };
        let mut out = Vec::new();
        loop {
            match cap.read_key_inner(0).unwrap() {
                KeyWait::Key(k) => out.push(Some(k)),
                KeyWait::Eof | KeyWait::TimedOut => {
                    out.push(None);
                    out.push(None);
                    break;
                }
            }
        }
        out
    }

    #[test]
    fn single_characters_are_themselves() {
        assert_eq!(
            keys(b"a? A"),
            vec![
                Some("a".into()),
                Some("?".into()),
                Some(" ".into()),
                Some("A".into()),
                None,
                None,
            ]
        );
    }

    #[test]
    fn named_keys_from_bytes() {
        assert_eq!(
            keys(b"\r\n\t\x7f\x08"),
            vec![
                Some("Enter".into()),
                Some("Enter".into()),
                Some("Tab".into()),
                Some("Backspace".into()),
                Some("ctrl+h".into()),
                None,
                None,
            ]
        );
    }

    #[test]
    fn control_characters_spell_ctrl_plus_letter() {
        // 0x03 is the byte a raw terminal sends for Ctrl-C.
        assert_eq!(
            keys(b"\x03\x01\x1a"),
            vec![
                Some("ctrl+c".into()),
                Some("ctrl+a".into()),
                Some("ctrl+z".into()),
                None,
                None,
            ]
        );
    }

    #[test]
    fn escape_sequences_decode_arrows_and_editing_keys() {
        assert_eq!(
            keys(b"\x1b[A\x1b[B\x1b[C\x1b[D\x1bOA"),
            vec![
                Some("ArrowUp".into()),
                Some("ArrowDown".into()),
                Some("ArrowRight".into()),
                Some("ArrowLeft".into()),
                Some("ArrowUp".into()),
                None,
                None,
            ]
        );
        assert_eq!(
            keys(b"\x1b[H\x1b[F\x1b[3~\x1b[5~\x1b[6~\x1b[2~"),
            vec![
                Some("Home".into()),
                Some("End".into()),
                Some("Delete".into()),
                Some("PageUp".into()),
                Some("PageDown".into()),
                Some("Insert".into()),
                None,
                None,
            ]
        );
    }

    #[test]
    fn modifiers_decode_from_csi_params_and_esc_prefix() {
        assert_eq!(
            keys(b"\x1b[1;5A\x1b[1;2D\x1ba"),
            vec![
                Some("ctrl+ArrowUp".into()),
                Some("shift+ArrowLeft".into()),
                Some("alt+a".into()),
                None,
                None,
            ]
        );
    }

    #[test]
    fn lone_escape_is_escape_and_utf8_decodes() {
        // Delete, then a lone ESC with nothing after it (end of input).
        assert_eq!(
            keys(b"\x1b[3~\x1b"),
            vec![Some("Delete".into()), Some("Escape".into()), None, None]
        );
        let e = "é".as_bytes(); // 0xc3 0xa9
        assert_eq!(keys(e), vec![Some("é".into()), None, None]);
    }

    #[test]
    fn timeout_zero_with_no_input_is_null_and_eof_stays_null() {
        let input: TermInput = Arc::new(Mutex::new(Vec::new()));
        let cap = TermReadKeyCap { input: Some(input) };
        assert!(matches!(cap.read_key_inner(0).unwrap(), KeyWait::Eof));
        // Blocking at EOF is still end of input, never a hang or a timeout.
        assert!(matches!(cap.read_key_inner(-1).unwrap(), KeyWait::Eof));
        assert!(matches!(cap.read_key_inner(50).unwrap(), KeyWait::Eof));
    }

    #[test]
    fn size_falls_back_to_80x24_and_raw_is_a_noop_without_a_tty() {
        // In tests stdin is not a terminal: raw is a no-op and size is the
        // documented 80×24 default.
        assert_eq!(TermRawCap.call(vec![Value::Bool(true)]).unwrap(), None);
        let size = TermSizeCap.call(vec![]).unwrap().unwrap();
        match size {
            Value::Map(m) => {
                let m = m.borrow();
                assert_eq!(m.get("cols"), Some(&Value::Int(80)));
                assert_eq!(m.get("rows"), Some(&Value::Int(24)));
            }
            other => panic!("expected a map, got {other:?}"),
        }
        restore_terminal(); // safe to call repeatedly with no TTY
        restore_terminal();
    }

    /// #731: every install used to chain another copy of the hook.
    #[test]
    fn installing_twice_chains_the_panic_hook_once() {
        let first = TermGuard::install();
        let second = TermGuard::install();
        let before = HOOK_RUNS.with(|n| n.get());
        let _ = std::panic::catch_unwind(|| panic!("expected by this test"));
        assert_eq!(HOOK_RUNS.with(|n| n.get()) - before, 1);
        drop(second);
        drop(first);
    }

    #[test]
    fn bad_arguments_error_instead_of_panicking() {
        let cap = TermReadKeyCap { input: None };
        assert!(cap.call(vec![Value::Str("soon".into())]).is_err());
        assert!(cap.call(vec![]).is_err());
        assert!(TermRawCap.call(vec![Value::Int(1)]).is_err());
    }
}
