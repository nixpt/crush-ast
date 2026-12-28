//! Which sockets a confined child may make: IP and route netlink, and
//! connected local pairs. A net grant is about the network, not about the
//! services listening on this host's local sockets.
//!
//! A second seccomp filter, on top of the backend's syscall allowlist, which
//! cannot look at arguments.

use std::io;

use libc::{BPF_ABS, BPF_JEQ, BPF_JGE, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, sock_filter};

#[cfg(target_arch = "x86_64")]
const ARCH: Option<u32> = Some(0xc000_003e);
#[cfg(target_arch = "aarch64")]
const ARCH: Option<u32> = Some(0xc000_00b7);
#[cfg(target_arch = "riscv64")]
const ARCH: Option<u32> = Some(0xc000_00f3);
#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
)))]
const ARCH: Option<u32> = None;

// Offsets in `struct seccomp_data`; the argument words are little-endian on
// every architecture above.
const NR: u32 = 0;
const AUDIT_ARCH: u32 = 4;
const ARG0: u32 = 16;
const ARG1: u32 = 24;
const ARG2: u32 = 32;

fn stmt(code: u32, k: u32) -> sock_filter {
    sock_filter {
        code: code as u16,
        jt: 0,
        jf: 0,
        k,
    }
}

fn jump(op: u32, k: u32, jt: u8, jf: u8) -> sock_filter {
    sock_filter {
        code: (BPF_JMP | op | BPF_K) as u16,
        jt,
        jf,
        k,
    }
}

fn load(offset: u32) -> sock_filter {
    stmt(BPF_LD | BPF_W | BPF_ABS, offset)
}

/// The filter program. Errors on an architecture it cannot describe, so the
/// caller refuses the run.
pub(super) fn filter() -> io::Result<Vec<sock_filter>> {
    let arch = ARCH.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot filter sockets on this architecture",
        )
    })?;
    let allow = stmt(BPF_RET | BPF_K, libc::SECCOMP_RET_ALLOW);
    let refuse = stmt(
        BPF_RET | BPF_K,
        libc::SECCOMP_RET_ERRNO | libc::EPERM as u32,
    );
    // Every block below ends in a return, so each jump stays short.
    let mut p = vec![
        load(AUDIT_ARCH),
        jump(BPF_JEQ, arch, 1, 0),
        refuse,
        load(NR),
    ];
    // The x32 numbers are a second way to the same calls.
    if cfg!(target_arch = "x86_64") {
        p.extend([jump(BPF_JGE, 0x4000_0000, 0, 1), refuse]);
    }
    // io_uring makes and connects sockets without those syscalls.
    for nr in [
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
    ] {
        p.extend([jump(BPF_JEQ, nr as u32, 0, 1), refuse]);
    }
    let socket = [
        load(ARG0),
        jump(BPF_JEQ, libc::AF_INET as u32, 5, 0),
        jump(BPF_JEQ, libc::AF_INET6 as u32, 4, 0),
        jump(BPF_JEQ, libc::AF_NETLINK as u32, 0, 2),
        load(ARG2),
        jump(BPF_JEQ, libc::NETLINK_ROUTE as u32, 1, 0),
        refuse,
        allow,
    ];
    p.push(jump(
        BPF_JEQ,
        libc::SYS_socket as u32,
        0,
        socket.len() as u8,
    ));
    p.extend(socket);
    // A connected pair cannot be pointed elsewhere; a datagram pair can.
    let pair = [
        load(ARG1),
        // Drop SOCK_NONBLOCK and SOCK_CLOEXEC.
        stmt(libc::BPF_ALU | libc::BPF_AND | BPF_K, 0xf),
        jump(BPF_JEQ, libc::SOCK_STREAM as u32, 2, 0),
        jump(BPF_JEQ, libc::SOCK_SEQPACKET as u32, 1, 0),
        refuse,
        allow,
    ];
    p.push(jump(
        BPF_JEQ,
        libc::SYS_socketpair as u32,
        0,
        pair.len() as u8,
    ));
    p.extend(pair);
    p.push(allow);
    Ok(p)
}

const CREATE_RULESET_VERSION: libc::c_uint = 1;
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1;
/// The first landlock ABI with scopes.
const SCOPE_ABI: libc::c_long = 6;

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// Confine the calling process, for use between `fork` and `exec`: the filter,
/// and where the kernel has it a landlock scope on abstract sockets. Only
/// makes syscalls.
pub(super) fn apply(filter: &[sock_filter]) -> io::Result<()> {
    let check = |ret: libc::c_long| {
        if ret < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(ret)
        }
    };
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: the pointers passed outlive their call, with the sizes the
    // kernel is told.
    unsafe {
        check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
        let abi = libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            CREATE_RULESET_VERSION,
        );
        if abi >= SCOPE_ABI {
            let attr = RulesetAttr {
                handled_access_fs: 0,
                handled_access_net: 0,
                scoped: SCOPE_ABSTRACT_UNIX_SOCKET,
            };
            let fd = check(libc::syscall(
                libc::SYS_landlock_create_ruleset,
                &attr as *const RulesetAttr,
                size_of::<RulesetAttr>(),
                0u32,
            ))?;
            let restricted = check(libc::syscall(libc::SYS_landlock_restrict_self, fd, 0u32));
            libc::close(fd as libc::c_int);
            restricted?;
        }
        check(
            libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &program as *const libc::sock_fprog,
            )
            .into(),
        )?;
    }
    Ok(())
}
