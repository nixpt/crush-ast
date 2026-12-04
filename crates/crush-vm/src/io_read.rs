//! Shared `io.read` line-reading semantics used by the CVM1 backends.
//!
//! A read returns one line without its trailing LF/CRLF terminator. Two
//! capabilities share this module (CRUSH-239):
//!
//! - `io.read` reports EOF as an empty string. That keeps EOF usable in
//!   ordinary control flow (`while line != ""`), but it cannot tell EOF from a
//!   blank line; it is kept unchanged so existing scripts behave the same.
//! - `io.read_line` reports EOF as `null`, so a blank line (`""`) and the end
//!   of input are distinct.
//!
//! Both are built on [`read_io_line_opt_from`], which is the only place a
//! line is actually read from a *buffered source* (supplied text, an
//! interactive host's pending lines), and on [`take_stdin_byte`], which is the
//! only place the *process stdin* is read (#636).
//!
//! [`InputSource`] lets a host choose where those lines come from: process
//! stdin (the default, and the only source a native CLI needs), text supplied
//! up front, or lines fed one at a time by an interactive host such as a
//! browser page that has no stdin at all.
//!
//! # One buffer for the process stdin (#636)
//!
//! `io.read`, `io.read_line` and the SDK's `term.read_key` all take their
//! bytes from [`take_stdin_byte`], which reads the descriptor with
//! `poll(2)`/`read(2)` into one process-wide queue. Whichever capability runs
//! next gets the bytes the previous one did not consume, so a program can
//! `io.read_line()` a name and then `term.read_key()` the keys that follow —
//! and the other way round. Reading through `std::io::Stdin` (which keeps its
//! own hidden buffer) alongside a second reader would lose input in both
//! directions, which is the bug this module exists to prevent.

use std::collections::VecDeque;
use std::io::{self, BufRead, Cursor};
use std::sync::{Mutex, OnceLock};

/// One byte of the process stdin, as [`take_stdin_byte`] found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinByte {
    /// The next byte of input.
    Byte(u8),
    /// The input ended (a pipe closed, a file finished).
    Eof,
    /// The wait ran out with no byte: `take_stdin_byte(0)` on an idle
    /// terminal, or a positive timeout that expired.
    TimedOut,
}

/// Bytes already read from the process stdin and not yet consumed, plus
/// whether the descriptor reported end of input.
struct StdinBuf {
    bytes: VecDeque<u8>,
    eof: bool,
}

static STDIN: OnceLock<Mutex<StdinBuf>> = OnceLock::new();

fn stdin_buf() -> &'static Mutex<StdinBuf> {
    STDIN.get_or_init(|| {
        Mutex::new(StdinBuf {
            bytes: VecDeque::new(),
            eof: false,
        })
    })
}

/// Which way the last [`fill_stdin`] went.
enum Fill {
    /// Bytes were queued or a signal interrupted the wait; look again.
    More,
    /// End of input was recorded.
    Eof,
    /// The wait expired first.
    TimedOut,
}

/// Wait for the process stdin under `ms` milliseconds (`< 0` blocks, `0`
/// polls) and take the next byte. Bytes another capability read ahead stay in
/// the shared queue: `io.read_line` then `term.read_key`, or the other way
/// round, both see what the previous call left.
pub fn take_stdin_byte(ms: i32) -> io::Result<StdinByte> {
    loop {
        {
            let mut g = stdin_buf().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(b) = g.bytes.pop_front() {
                return Ok(StdinByte::Byte(b));
            }
            if g.eof {
                return Ok(StdinByte::Eof);
            }
        }
        match fill_stdin(ms)? {
            Fill::TimedOut => return Ok(StdinByte::TimedOut),
            Fill::More | Fill::Eof => {}
        }
    }
}

/// True when the queue is empty *and* the input ended, i.e. the next
/// [`take_stdin_byte`] reports `Eof` rather than a timeout.
pub fn stdin_exhausted() -> bool {
    let g = stdin_buf().lock().unwrap_or_else(|e| e.into_inner());
    g.bytes.is_empty() && g.eof
}

/// Read one line from a buffered input source and remove its line terminator.
///
/// Read errors are returned to the caller. A source that is already at EOF
/// yields an empty string, the documented `io.read` EOF convention.
pub fn read_io_line_from<R: BufRead>(reader: &mut R) -> io::Result<String> {
    Ok(read_io_line_opt_from(reader)?.unwrap_or_default())
}

/// Read one line and remove its terminator, or `None` at end of input.
///
/// `Some("")` is a blank line; `None` is EOF. This is the `io.read_line`
/// semantics and the single implementation `io.read` is derived from.
pub fn read_io_line_opt_from<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    while matches!(line.as_bytes().last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    Ok(Some(line))
}

/// Read one line from the process stdin for `io.read_line` (`None` at EOF).
///
/// Goes through [`take_stdin_byte`], so it never hides bytes from
/// `term.read_key` (and never loses bytes `term.read_key` stopped at).
pub fn read_io_line_opt() -> io::Result<Option<String>> {
    line_from(|| take_stdin_byte(-1))
}

/// Read one line from the process stdin for the `io.read` capability.
pub fn read_io_line() -> io::Result<String> {
    Ok(read_io_line_opt()?.unwrap_or_default())
}

/// Poll the descriptor, then move whatever it has into the shared queue.
///
/// Reads fd 0 directly: going through `std::io::Stdin` would park bytes in its
/// private buffer where a key reader cannot reach them.
#[cfg(unix)]
fn fill_stdin(ms: i32) -> io::Result<Fill> {
    let mut fds = [libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    }];
    // SAFETY: one pollfd pointing at stdin, valid for the call.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, ms) };
    if n < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            // A signal cut the wait short. Report it as `TimedOut` so a key
            // reader can act on it (a window resize arrives that way); a
            // blocking line reader simply waits again.
            return Ok(Fill::TimedOut);
        }
        return Err(err);
    }
    if n == 0 {
        return Ok(Fill::TimedOut);
    }
    let mut chunk = [0u8; 256];
    // SAFETY: plain read(2) on stdin with a valid buffer of the given length.
    let read = unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
    if read < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(Fill::TimedOut);
        }
        return Err(err);
    }
    let mut g = stdin_buf().lock().unwrap_or_else(|e| e.into_inner());
    if read == 0 {
        g.eof = true;
        Ok(Fill::Eof)
    } else {
        g.bytes.extend(chunk[..read as usize].iter().copied());
        Ok(Fill::More)
    }
}

/// Non-unix hosts have no `poll(2)` here: `0` only sees already-queued bytes,
/// anything else blocks on a plain read. Documented limitation — the supported
/// hosts are unix-like.
#[cfg(not(unix))]
fn fill_stdin(ms: i32) -> io::Result<Fill> {
    if ms == 0 {
        return Ok(Fill::TimedOut);
    }
    use std::io::Read as _;
    let mut chunk = [0u8; 256];
    let read = std::io::stdin().read(&mut chunk)?;
    let mut g = stdin_buf().lock().unwrap_or_else(|e| e.into_inner());
    if read == 0 {
        g.eof = true;
        Ok(Fill::Eof)
    } else {
        g.bytes.extend(chunk[..read].iter().copied());
        Ok(Fill::More)
    }
}

/// Assemble one line from a byte source: stop at LF, strip a trailing CR,
/// and report `None` when the source ends before any byte. Shared by the
/// stdin path and its tests.
fn line_from(mut next: impl FnMut() -> io::Result<StdinByte>) -> io::Result<Option<String>> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        match next()? {
            StdinByte::Byte(b'\n') => break,
            StdinByte::Byte(b) => line.push(b),
            StdinByte::Eof => {
                if line.is_empty() {
                    return Ok(None);
                }
                break;
            }
            // The only caller waits for ever, so this is an interrupted wait
            // (a signal), not a real timeout: keep reading.
            StdinByte::TimedOut => {}
        }
    }
    while matches!(line.last(), Some(b'\r')) {
        line.pop();
    }
    String::from_utf8(line).map(Some).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8",
        )
    })
}

/// Where a VM's `io.read` lines come from.
///
/// Every variant reads through [`read_io_line_from`], so terminator stripping
/// and the empty-string EOF convention are identical whichever source a host
/// picks.
#[derive(Debug, Clone, Default)]
pub enum InputSource {
    /// Process stdin (default). Native behaviour; unchanged by this type.
    #[default]
    Stdin,
    /// Text given up front. Each `io.read` takes the next line; once it runs
    /// out every read returns `""` (EOF).
    Supplied(Cursor<Vec<u8>>),
    /// Lines fed by the host while the program runs. When nothing is pending
    /// and the host hasn't closed the input, the VM pauses instead of reading
    /// (see [`InputSource::would_block`]); after [`InputSource::close`],
    /// reads with nothing pending return `""` (EOF).
    Interactive {
        pending: Cursor<Vec<u8>>,
        closed: bool,
    },
}

impl InputSource {
    /// A source that serves `text` line by line, then EOF.
    pub fn supplied(text: impl Into<String>) -> Self {
        Self::Supplied(Cursor::new(text.into().into_bytes()))
    }

    /// An interactive source with nothing pending yet.
    pub fn interactive() -> Self {
        Self::Interactive {
            pending: Cursor::new(Vec::new()),
            closed: false,
        }
    }

    /// True when an `io.read` would have to wait for the host: interactive,
    /// nothing pending, input not closed. A VM checks this *before* executing
    /// the read so it can pause with its state untouched.
    pub fn would_block(&self) -> bool {
        match self {
            Self::Interactive { pending, closed } => !*closed && is_drained(pending),
            _ => false,
        }
    }

    /// Queue one line for an interactive source. A line containing `\n`
    /// becomes several lines. Errors if the source isn't interactive or was
    /// closed.
    pub fn provide(&mut self, line: &str) -> Result<(), &'static str> {
        match self {
            Self::Interactive {
                pending,
                closed: false,
            } => {
                if is_drained(pending) {
                    *pending = Cursor::new(Vec::new());
                }
                let buf = pending.get_mut();
                buf.extend_from_slice(line.as_bytes());
                buf.push(b'\n');
                Ok(())
            }
            Self::Interactive { closed: true, .. } => Err("input is closed"),
            _ => Err("input source is not interactive"),
        }
    }

    /// Signal EOF to an interactive source: once pending lines are consumed,
    /// reads return `""` instead of pausing.
    pub fn close(&mut self) {
        if let Self::Interactive { closed, .. } = self {
            *closed = true;
        }
    }

    /// Read the next line for `io.read` (`""` at EOF).
    pub fn read_line(&mut self) -> io::Result<String> {
        Ok(self.read_line_opt()?.unwrap_or_default())
    }

    /// Read the next line for `io.read_line` (`None` at EOF).
    pub fn read_line_opt(&mut self) -> io::Result<Option<String>> {
        match self {
            Self::Stdin => read_io_line_opt(),
            Self::Supplied(input) | Self::Interactive { pending: input, .. } => {
                read_io_line_opt_from(input)
            }
        }
    }
}

fn is_drained(cursor: &Cursor<Vec<u8>>) -> bool {
    cursor.position() as usize >= cursor.get_ref().len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn strips_lf_and_crlf_terminators() {
        let mut input = Cursor::new(b"first\nsecond\r\nthird");
        assert_eq!(read_io_line_from(&mut input).unwrap(), "first");
        assert_eq!(read_io_line_from(&mut input).unwrap(), "second");
        assert_eq!(read_io_line_from(&mut input).unwrap(), "third");
    }

    #[test]
    fn eof_returns_empty_string() {
        let mut input = Cursor::new(b"");
        assert_eq!(read_io_line_from(&mut input).unwrap(), "");
    }

    #[test]
    fn opt_read_distinguishes_blank_line_from_eof() {
        let mut input = Cursor::new(b"a\n\nb");
        assert_eq!(read_io_line_opt_from(&mut input).unwrap(), Some("a".into()));
        assert_eq!(read_io_line_opt_from(&mut input).unwrap(), Some("".into()));
        assert_eq!(read_io_line_opt_from(&mut input).unwrap(), Some("b".into()));
        assert_eq!(read_io_line_opt_from(&mut input).unwrap(), None);
        assert_eq!(read_io_line_opt_from(&mut input).unwrap(), None);
    }

    #[test]
    fn supplied_serves_lines_then_eof() {
        let mut source = InputSource::supplied("10\r\nh\ns");
        assert!(!source.would_block());
        assert_eq!(source.read_line().unwrap(), "10");
        assert_eq!(source.read_line().unwrap(), "h");
        assert_eq!(source.read_line().unwrap(), "s");
        assert_eq!(source.read_line().unwrap(), "");
        assert_eq!(source.read_line().unwrap(), "");
        assert!(source.provide("x").is_err());
    }

    #[test]
    fn interactive_blocks_until_provided_and_eofs_after_close() {
        let mut source = InputSource::interactive();
        assert!(source.would_block());
        source.provide("first").unwrap();
        source.provide("a\nb").unwrap();
        assert!(!source.would_block());
        assert_eq!(source.read_line().unwrap(), "first");
        assert_eq!(source.read_line().unwrap(), "a");
        assert_eq!(source.read_line().unwrap(), "b");
        assert!(source.would_block());
        source.provide("").unwrap();
        assert_eq!(source.read_line().unwrap(), "");
        assert!(source.would_block());
        source.close();
        assert!(!source.would_block());
        assert_eq!(source.read_line().unwrap(), "");
        assert!(source.provide("late").is_err());
    }

    /// A byte source over a fixed script, for the shared-buffer tests.
    fn script(bytes: &'static [u8]) -> impl FnMut() -> io::Result<StdinByte> {
        let mut i = 0;
        move || {
            if i < bytes.len() {
                i += 1;
                Ok(StdinByte::Byte(bytes[i - 1]))
            } else {
                Ok(StdinByte::Eof)
            }
        }
    }

    #[test]
    fn line_assembly_strips_cr_and_reports_eof_not_blank() {
        let mut next = script(b"first\r\n\r\nthird");
        assert_eq!(line_from(&mut next).unwrap(), Some("first".into()));
        assert_eq!(line_from(&mut next).unwrap(), Some("".into()));
        assert_eq!(line_from(&mut next).unwrap(), Some("third".into()));
        assert_eq!(line_from(&mut next).unwrap(), None);
        assert_eq!(line_from(&mut next).unwrap(), None);
    }

    /// #636: a key press taken by `term.read_key` is gone for the next line
    /// read, and the bytes it stopped at start that line — one shared queue,
    /// no lost input in either order.
    #[test]
    fn a_byte_a_key_reader_took_starts_or_ends_the_next_line() {
        let mut next = script(b"ab\ncd");
        // term.read_key takes the first key.
        assert_eq!(next().unwrap(), StdinByte::Byte(b'a'));
        // The rest of the line is still there for io.read_line.
        assert_eq!(line_from(&mut next).unwrap(), Some("b".into()));
        // And the next line, then EOF.
        assert_eq!(line_from(&mut next).unwrap(), Some("cd".into()));
        assert_eq!(line_from(&mut next).unwrap(), None);
    }

    #[test]
    fn invalid_utf8_is_an_error_like_a_buffered_line_read() {
        let mut next = script(b"\xff\n");
        let err = line_from(&mut next).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
