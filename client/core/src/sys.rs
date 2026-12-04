//! Raw libc surface of the probe — implements the frozen syscall closed table
//! (gate-plan :353-360). Every extern declared below is a member of the allowed
//! list with the allowed usage shape; nothing else may be added here.
//!
//! Deviation registered in lib.rs DEVIATIONS: `gettid` is required by the frozen
//! protocol itself (`DW_SPAWN|tid=<n>` marker and the two `/proc/self/task/<tid>/…`
//! openat paths) but is not spelled out in the :353-360 table; the OHOS musl
//! sysroot declares `pid_t gettid(void)` in <unistd.h>, so it is called as a plain
//! libc function.
//!
//! Deviation registered 2026-09-20 (n2h posctl socket-context increment): the
//! READ-ONLY diagnostics section below adds `getuid`/`geteuid` (unistd) and
//! `getsockopt` (sys/socket.h) for the `SO_MARK`/`SO_BINDTODEVICE` reads of
//! the posctl probe socket only. Nothing here ever writes to a socket: no
//! `setsockopt`, no `connect`, no bind change goes through the added externs.
//!
//! Deviation registered 2026-12-04 (S4-d core-side v6 capture self-check): the
//! `AF_INET6` diagnostics section adds `sockaddr_in6`, `IPPROTO_UDP` and a
//! family-agnostic `sendto_raw` (the SAME `sendto` syscall the existing wrapper
//! calls, widened to a `*const c_void` destination). Used ONLY by the v6
//! self-check probe socket (`crate::wg_device::WgDevice::v6_probe_send`): it is
//! created, sendto'd and closed inside one call — never bound, never protected,
//! never part of the data plane, and never stored anywhere.

#![allow(non_camel_case_types)]

use core::ffi::c_void;

pub type c_int = i32;
pub type c_char = u8; // aarch64-linux-ohos: `char` is unsigned

// ---------------------------------------------------------------------------
// closed-table externs
// ---------------------------------------------------------------------------

extern "C" {
    // dlopen family (D1 only; handle is kept — dlclose is NOT in the table)
    pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    pub fn dlerror() -> *mut c_char;

    // fcntl: only F_GETFD / F_GETFL / F_SETFD / F_DUPFD_CLOEXEC, and F_SETFL on
    // the dup copy only (A2). dup(): fallback path only.
    pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    pub fn dup(fd: c_int) -> c_int;

    pub fn poll(fds: *mut pollfd, nfds: u64, timeout: c_int) -> c_int;
    pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    pub fn close(fd: c_int) -> c_int;

    // sockets: AF_INET with SOCK_DGRAM (WG outer probe; N5a ICE/STUN protected
    // UDP gathering) or SOCK_STREAM|SOCK_CLOEXEC (N3-7 management TCP socket
    // pre-opened for the shell protect gate).
    // No listen/accept/connect here — TCP connect happens through tokio on
    // the dup copy only (mgmtsock); UDP sendto/recvfrom ride the dup of a
    // shell-protected socket (ice.rs).
    pub fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
    pub fn bind(fd: c_int, addr: *const sockaddr_in, len: u32) -> c_int;
    // The ONE declaration of the `sendto` symbol, with a family-agnostic
    // destination pointer: the IPv4 callers go through the [`sendto`] wrapper
    // below (unchanged signature), the S4-d v6 self-check probe through
    // [`sendto_raw`].
    #[link_name = "sendto"]
    fn sendto_addr(
        fd: c_int,
        buf: *const c_void,
        len: usize,
        flags: c_int,
        addr: *const c_void,
        addrlen: u32,
    ) -> isize;
    pub fn recvfrom(
        fd: c_int,
        buf: *mut c_void,
        len: usize,
        flags: c_int,
        addr: *mut sockaddr_in,
        addrlen: *mut u32,
    ) -> isize;
    // N5a: local (addr, port) of a bound dup — host-candidate port source.
    pub fn getsockname(fd: c_int, addr: *mut sockaddr_in, addrlen: *mut u32) -> c_int;
    // N2 T5a (2026-09-28) deviation from this table's read-only posture:
    // `shutdown` on a socket THIS crate already holds a duplicate of (see
    // `n2_stimulus`). It writes no data and sets no socket option; it only
    // makes the shared open-file description unusable so the socket's OWNER
    // (hyper/tonic, the signal link, the relay client) sees the error and
    // takes its existing re-dial path. Reachable only through the default-off,
    // evidence-switch-gated `n2_stimulus` entry (no arm ⇒ refused before any
    // syscall), and the target fd always comes from this crate's own
    // outer-socket registry — never from the shell.
    pub fn shutdown(fd: c_int, how: c_int) -> c_int;

    // clock: CLOCK_MONOTONIC only; clock_nanosleep only 10 ms / 50 ms (A4)
    pub fn clock_gettime(clk_id: c_int, tp: *mut timespec) -> c_int;
    pub fn clock_nanosleep(
        clk_id: c_int,
        flags: c_int,
        req: *const timespec,
        rem: *mut timespec,
    ) -> c_int;

    // threads: pthread_create exactly once (D-W worker, A1); pthread_join only
    // after the worker-terminal atomic flag is set (only unbounded exemption).
    pub fn pthread_create(
        thread: *mut u64,
        attr: *const c_void,
        start_routine: extern "C" fn(*mut c_void) -> *mut c_void,
        arg: *mut c_void,
    ) -> c_int;
    pub fn pthread_join(thread: u64, retval: *mut *mut c_void) -> c_int;

    // openat: O_RDONLY only, whitelisted paths only (A6):
    //   /proc/self/task/<tid>/stat and /proc/self/task/<tid>/syscall
    pub fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;

    // N5a: getifaddrs/freeifaddrs (interface enumeration) and getaddrinfo/
    // freeaddrinfo (STUN hostname resolve) are resolved at RUNTIME via
    // dlopen("libc.so") + dlsym (the abi.rs/napi.rs idiom) — no link-time
    // symbol dependency; absence fails closed in ice.rs (no candidates, no
    // guess). Their lookups live in ice.rs; nothing new enters the LINK
    // surface here.

    // tid for DW_SPAWN and the /proc paths (see module doc deviation note)
    pub fn gettid() -> i32;

    // musl errno accessor
    fn __errno_location() -> *mut c_int;
}

// ---------------------------------------------------------------------------
// read-only socket-context diagnostics (n2h_collector send_posctl only)
// ---------------------------------------------------------------------------
// Option values per the OHOS SDK headers: asm-generic/socket.h carries
// SO_MARK=36 and SO_BINDTODEVICE=25 under SOL_SOCKET=1; <sys/socket.h> declares
// getsockopt with `socklen_t *optlen` (u32 on this target); <unistd.h> declares
// getuid/geteuid. All three are exported by the aarch64 OHOS libc (symbol
// presence verified against the SDK stubs — the actual reads are still to be
// confirmed on the device). READS ONLY: no setsockopt, no connect, no bind
// change is declared here.

extern "C" {
    pub fn getuid() -> u32;
    pub fn geteuid() -> u32;
    pub fn getsockopt(
        fd: c_int,
        level: c_int,
        optname: c_int,
        optval: *mut c_void,
        optlen: *mut u32,
    ) -> c_int;
}

// ---------------------------------------------------------------------------
// structs
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct pollfd {
    pub fd: c_int,
    pub events: i16,
    pub revents: i16,
}

/// sockaddr_in built bytewise so no endianness guessing is needed:
/// sin_port = u16::from_be(port), sin_addr = [a, b, c, d].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct sockaddr_in {
    pub sin_family: u16,
    pub sin_port: u16,
    pub sin_addr: [u8; 4],
    pub sin_zero: [u8; 8],
}

impl sockaddr_in {
    pub fn new(addr: [u8; 4], port: u16) -> Self {
        sockaddr_in {
            sin_family: AF_INET as u16,
            sin_port: port.to_be(),
            sin_addr: addr,
            sin_zero: [0u8; 8],
        }
    }
}

/// IPv6 socket address (`struct sockaddr_in6`, 28 bytes on the target sysroot
/// and on the host): `sin6_port` is big-endian like [`sockaddr_in`]'s,
/// `sin6_addr` is bytewise, `sin6_flowinfo`/`sin6_scope_id` stay zero for the
/// global diagnostic destinations the v6 self-check probe sends to.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct sockaddr_in6 {
    pub sin6_family: u16,
    pub sin6_port: u16,
    pub sin6_flowinfo: u32,
    pub sin6_addr: [u8; 16],
    pub sin6_scope_id: u32,
}

impl sockaddr_in6 {
    pub fn new(addr: [u8; 16], port: u16) -> Self {
        sockaddr_in6 {
            sin6_family: AF_INET6 as u16,
            sin6_port: port.to_be(),
            sin6_flowinfo: 0,
            sin6_addr: addr,
            sin6_scope_id: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// constants (values per target sysroot headers)
// ---------------------------------------------------------------------------

pub const CLOCK_MONOTONIC: c_int = 1;
pub const AF_INET: c_int = 2;
pub const AF_INET6: c_int = 10; // S4-d v6 self-check probe socket
pub const SOCK_DGRAM: c_int = 2;
pub const SOCK_STREAM: c_int = 1; // N3-7 mgmt TCP pre-open (values per target sysroot)
pub const SOCK_CLOEXEC: c_int = 0o2000000;
pub const IPPROTO_UDP: c_int = 17; // S4-d v6 self-check probe socket
pub const POLLIN: i16 = 0x001;
pub const POLLOUT: i16 = 0x004;
pub const POLLERR: i16 = 0x008;
pub const POLLHUP: i16 = 0x010;
pub const POLLNVAL: i16 = 0x020;
// send/recv flag (asm-generic/socket.h). One caller only: the protect-probe
// seam's bounded reply read (n2h_collector) — a single non-blocking `recvfrom`
// after `poll` readiness, so the fd's own flags are never touched.
pub const MSG_DONTWAIT: c_int = 0x40;
pub const F_GETFD: c_int = 1;
pub const F_SETFD: c_int = 2;
pub const F_GETFL: c_int = 3;
pub const F_SETFL: c_int = 4;
pub const F_DUPFD_CLOEXEC: c_int = 1030; // asm-generic fcntl.h
pub const FD_CLOEXEC: c_int = 1;
pub const O_NONBLOCK: c_int = 0o4000;
pub const O_RDONLY: c_int = 0;
pub const AT_FDCWD: c_int = -100;
pub const RTLD_NOW: c_int = 2;
pub const RTLD_LOCAL: c_int = 0;
// errno values (linux aarch64)
pub const EAGAIN: c_int = 11;
pub const EBADF: c_int = 9;
pub const EINTR: c_int = 4;
pub const EINVAL: c_int = 22; // the protect-probe seam's "query not encodable" send refusal
pub const EAFNOSUPPORT: c_int = 97; // S4-d: diagnosable v6-probe socket refusal
pub const EMSGSIZE: c_int = 90;
pub const ESRCH: c_int = 3;
pub const EISCONN: c_int = 106; // N3-7: adopt an already-connected provided socket
// shutdown(2) "how" values (asm-generic/socket.h). One caller only: the N2 T5a
// evidence-switch-gated `n2_stimulus` socket close.
pub const SHUT_RDWR: c_int = 2;
// socket option levels/names (asm-generic/socket.h per the OHOS SDK)
pub const SOL_SOCKET: c_int = 1;
pub const SO_MARK: c_int = 36;
pub const SO_BINDTODEVICE: c_int = 25;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Current errno (musl TLS).
pub fn errno() -> c_int {
    unsafe { *__errno_location() }
}

/// CLOCK_MONOTONIC reading in the millisecond domain (gate-plan "毫域").
/// Monotonic readings are non-negative; saturate defensively at 0.
pub fn mono_ms() -> u64 {
    let mut ts = timespec { tv_sec: 0, tv_nsec: 0 };
    let r = unsafe { clock_gettime(CLOCK_MONOTONIC, &mut ts) };
    debug_assert_eq!(r, 0);
    let ms = ts.tv_sec as i64 * 1000 + (ts.tv_nsec as i64) / 1_000_000;
    if ms < 0 {
        0
    } else {
        ms as u64
    }
}

/// clock_nanosleep(CLOCK_MONOTONIC) — the ONLY sleep primitive (A4).
/// Two frozen durations: 10 ms (bounded poll waits) and 50 ms (D7 outer-block
/// clock gating). This function takes whole milliseconds and is only called
/// with those two values.
pub fn sleep_ms(ms: u64) {
    let req = timespec {
        tv_sec: (ms / 1000) as i64,
        tv_nsec: ((ms % 1000) * 1_000_000) as i64,
    };
    unsafe {
        // EINTR is not expected for relative sleeps against absolute deadlines
        // (all waits re-check their own monotonic deadline each tick), ignore.
        clock_nanosleep(CLOCK_MONOTONIC, 0, &req, core::ptr::null_mut());
    }
}

/// poll() on a single fd; returns (ret, errno, revents).
pub fn poll1(fd: c_int, events: i16, timeout_ms: c_int) -> (c_int, c_int, i16) {
    let mut fds = pollfd {
        fd,
        events,
        revents: 0,
    };
    let ret = unsafe { poll(&mut fds as *mut pollfd, 1, timeout_ms) };
    let e = if ret == -1 { errno() } else { 0 };
    (ret, e, fds.revents)
}

/// poll() on a caller-built `pollfd` slice (same syscall as [`poll1`], N fds):
/// `revents` is written back into `fds`, so a caller can see which fd fired.
/// Returns (ret, errno). Used by the WG data-plane pump to wait on the TUN fd
/// (and, when the device still owns its own read half, the outer socket fd)
/// instead of spinning on a fixed tick — a packet makes the fd readable and
/// `poll` returns at once, so forwarding never waits for a timer.
pub fn poll_fds(fds: &mut [pollfd], timeout_ms: c_int) -> (c_int, c_int) {
    let ret = unsafe { poll(fds.as_mut_ptr(), fds.len() as u64, timeout_ms) };
    let e = if ret == -1 { errno() } else { 0 };
    (ret, e)
}

/// read() into buf; returns (n, errno).
pub fn read_fd(fd: c_int, buf: &mut [u8]) -> (isize, c_int) {
    let n = unsafe { read(fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
    let e = if n == -1 { errno() } else { 0 };
    (n, e)
}

/// write() from buf; returns (n, errno).
pub fn write_fd(fd: c_int, buf: &[u8]) -> (isize, c_int) {
    let n = unsafe { write(fd, buf.as_ptr() as *const c_void, buf.len()) };
    let e = if n == -1 { errno() } else { 0 };
    (n, e)
}

/// `sendto(2)` with a family-agnostic destination pointer (the same syscall as
/// [`sendto`], which only accepts `*const sockaddr_in`). One caller: the
/// core-side v6 self-check probe (`WgDevice::v6_probe_send`), which passes a
/// [`sockaddr_in6`]. Returns the raw syscall result (bytes sent or `-1`; read
/// [`errno`] after a negative return).
pub unsafe fn sendto_raw(
    fd: c_int,
    buf: *const c_void,
    len: usize,
    flags: c_int,
    addr: *const c_void,
    addrlen: u32,
) -> isize {
    sendto_addr(fd, buf, len, flags, addr, addrlen)
}

/// `sendto(2)` with an IPv4 destination — the pre-existing surface every IPv4
/// caller uses, kept byte-for-byte in shape over the ONE generic declaration
/// ([`sendto_raw`] is the same syscall with a v6 destination).
pub unsafe fn sendto(
    fd: c_int,
    buf: *const c_void,
    len: usize,
    flags: c_int,
    addr: *const sockaddr_in,
    addrlen: u32,
) -> isize {
    sendto_addr(fd, buf, len, flags, addr.cast(), addrlen)
}

/// Real and effective uid of this process (`getuid`/`geteuid` never fail).
pub fn uid_euid() -> (u32, u32) {
    unsafe { (getuid(), geteuid()) }
}

/// `getsockopt(fd, SOL_SOCKET, SO_MARK)` — the RAW 32-bit mark as stored on
/// the socket, or `Err(errno)` when the read itself fails. mark=0 is a VALID
/// unmarked reading, never "unsupported"; the value is opaque (the fwmark bit
/// layout is not decoded anywhere in this crate).
pub fn so_mark(fd: c_int) -> Result<u32, c_int> {
    let mut v: c_int = 0;
    let mut len: u32 = core::mem::size_of::<c_int>() as u32;
    let r = unsafe {
        getsockopt(fd, SOL_SOCKET, SO_MARK, (&mut v as *mut c_int).cast(), &mut len)
    };
    if r == 0 {
        Ok(v as u32)
    } else {
        Err(errno())
    }
}

/// `getsockopt(fd, SOL_SOCKET, SO_BINDTODEVICE)` — the bound device name, or
/// `Err(errno)` when the read itself fails. An EMPTY name is the kernel saying
/// "no explicit device binding" (it does NOT mean a physical interface was
/// chosen). The raw bytes are filtered to printable ASCII so the value stays
/// single-line on the diagnostic channel.
pub fn so_bindtodevice(fd: c_int) -> Result<String, c_int> {
    let mut buf = [0u8; 64];
    let mut len: u32 = buf.len() as u32;
    let r = unsafe {
        getsockopt(fd, SOL_SOCKET, SO_BINDTODEVICE, buf.as_mut_ptr().cast(), &mut len)
    };
    if r != 0 {
        return Err(errno());
    }
    let n = core::cmp::min(len as usize, buf.len());
    Ok(buf[..n]
        .iter()
        .copied()
        .take_while(|&b| b != 0)
        .filter(|&b| (0x20..0x7f).contains(&b))
        .map(|b| b as char)
        .collect())
}

/// Host-test only: serializes the tests whose assertions depend on EXCLUSIVE
/// ownership of a HIGH descriptor NUMBER.
///
/// Descriptor numbers are process-global, and `F_DUPFD_CLOEXEC` returns the
/// lowest free number at/above the requested floor. Two tests that both move a
/// socket to the same high tier can therefore hand the same NUMBER to each
/// other between one test's close and its post-close EBADF probe. This crate
/// has exactly two such tests — `host_sockets::tests::fd_bag_closes_every_kept_fd`
/// and
/// `ice_mux::tests::dropping_the_last_mux_closes_its_own_fd_exactly_once_and_leaves_the_socket`
/// — and both use the same tier list `[1<<20, 1<<18, 1<<16, 1<<14]`. Ordinary
/// `open`/`socket`/`dup` allocations take the lowest free number (far below
/// those tiers) and cannot collide, so serializing only these two windows
/// removes the race without touching any production fd path.
#[cfg(test)]
pub(crate) fn high_fd_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
