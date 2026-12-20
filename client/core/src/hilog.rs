//! HiLog output channel (frozen): domain 0x2900, tag "N1BDiscVpn".
//!
//! Raw `extern "C"` binding against libhilog_ndk.z.so (no heavyweight deps).
//! Every marker goes through `emit()`. The log format string is the constant
//! `"%{public}s"` and the marker text is passed as the single argument, so
//! marker payloads can never be interpreted as printf format directives.
//! OH_LOG_Print is thread-safe; the D-W worker thread calls it directly.

const LOG_APP: i32 = 0; // LogType
const LOG_INFO: i32 = 4; // LogLevel
pub const DOMAIN: u32 = 0x2900;
pub const TAG: &[u8] = b"N1BDiscVpn\0";
const FMT: &[u8] = b"%{public}s\0";

extern "C" {
    fn OH_LOG_Print(
        log_type: i32,
        level: i32,
        domain: u32,
        tag: *const u8,
        fmt: *const u8,
        ...
    ) -> i32;
    fn OH_LOG_IsLoggable(domain: u32, tag: *const u8, level: i32) -> bool;
}

/// Emit one marker line on the frozen HiLog channel.
/// Strips interior NUL bytes (cannot cross the C string boundary) and drops
/// the trailing NUL. Safe to call from any thread, including the D-W worker.
///
/// N2 C/D first batch (2026-09-29): this SAME call is the write point of the
/// armed-only app-internal evidence ring (`crate::n2_ring::append`), so every
/// core `N2_*` / `N7_WG_FEED` / `N2_TUN_*` line survives a cellular-phase HiLog
/// rotation or flow control. The ring is inert until the armed session
/// configured it, and the platform call's result is deliberately NOT wired
/// into it: a failed `OH_LOG_Print` (or a platform throttle) never changes what
/// the ring records.
pub fn emit(line: &str) {
    emit_inner(line, false);
}

/// Emit one LIFECYCLE/SELECTION EVIDENCE marker (`N5_ICE|selected-pair`,
/// `N6_WG_DEVICE|session-established`/`session-expired`, the `N13_WG` carrier
/// transitions, the connector state/login lines).
///
/// Identical to [`emit`] on HiLog and on the evidence ring; the ONLY difference
/// is the phone-log tee, which offers it the small priority budget
/// (`phone_log::append_evidence`) so the marker survives a startup burst that
/// spends the ordinary admission budget — the 0.0.27 fix for the 0.0.26 gap
/// where e.g. one peer's `N5_ICE|selected-pair` was refused at startup. The
/// caller knows it is evidence, so nothing is scanned on this path.
pub fn emit_evidence(line: &str) {
    emit_inner(line, true);
}

#[cfg(test)]
thread_local! {
    /// Thread-local test capture of the emitted marker text. Tests that
    /// assert log emission call [`test_capture_begin`] / [`test_capture_take`];
    /// production builds carry no capture state at all.
    static TEST_CAPTURE: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Begin capturing every line this thread emits through [`emit`] /
/// [`emit_evidence`] (test only).
#[cfg(test)]
pub(crate) fn test_capture_begin() {
    TEST_CAPTURE.with(|capture| *capture.borrow_mut() = Some(Vec::new()));
}

/// Stop capturing and return the lines emitted since [`test_capture_begin`]
/// (test only).
#[cfg(test)]
pub(crate) fn test_capture_take() -> Vec<String> {
    TEST_CAPTURE.with(|capture| capture.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
fn test_capture_push(line: &str) {
    TEST_CAPTURE.with(|capture| {
        if let Some(lines) = capture.borrow_mut().as_mut() {
            lines.push(line.to_string());
        }
    });
}

fn emit_inner(line: &str, evidence: bool) {
    #[cfg(test)]
    test_capture_push(line);
    // Device (aarch64-unknown-linux-ohos): the frozen HiLog channel.
    // Everything else (host CLI, harness, tests): the SAME marker text on
    // stderr — without it the host side of a device investigation is blind:
    // every core marker was invisible in the CLI's log while the device side
    // showed the full story (device-validation runs 3-5).
    #[cfg(not(target_env = "ohos"))]
    {
        eprintln!("[n1b] {line}");
    }
    #[cfg(target_env = "ohos")]
    {
        let owned: Vec<u8> = line.bytes().filter(|b| *b != 0).collect();
        let mut buf = owned;
        buf.push(0u8);
        unsafe {
            OH_LOG_Print(
                LOG_APP,
                LOG_INFO,
                DOMAIN,
                TAG.as_ptr(),
                FMT.as_ptr(),
                buf.as_ptr(),
            );
        }
    }
    tee_append(line, evidence);
}

/// The file tees (see [`emit`]): the armed-only evidence ring and the
/// phone-side persistent log. Each is independently inert until configured;
/// neither can re-enter `emit` (both only queue/write), so `emit` cannot
/// recurse. Host tests wrap the ring tee in the re-entrant [`tee_lock`] so a
/// test that deliberately breaks the ring's destination sees ONLY its own
/// records; the device build appends directly.
///
/// `evidence` selects the phone-log entrance ([`crate::phone_log::append`] vs
/// [`crate::phone_log::append_evidence`]) and NOTHING else: the ring, the line
/// text and the HiLog output are the same for both.
#[cfg(test)]
fn tee_append(line: &str, evidence: bool) {
    let _held = tee_lock::lock();
    crate::n2_ring::append(line);
    tee_phone_log(line, evidence);
}

#[cfg(not(test))]
fn tee_append(line: &str, evidence: bool) {
    crate::n2_ring::append(line);
    tee_phone_log(line, evidence);
}

#[inline]
fn tee_phone_log(line: &str, evidence: bool) {
    if evidence {
        crate::phone_log::append_evidence(line);
    } else {
        crate::phone_log::append(line);
    }
}

/// Host-test mutual exclusion of the ring tee.
///
/// The ring is a PROCESS-GLOBAL file, so any other test thread that emits while
/// one test has configured it appends into THAT test's ring. A test which
/// deliberately breaks the destination (to observe write failures and their seq
/// span) must exclude concurrent emitters from its window instead of counting
/// their records as its own. Such a test holds [`lock`] for its whole body,
/// while [`tee_append`] takes the same **re-entrant** lock around every append:
/// the emitters only serialize for the length of one append, and the holding
/// test's own nested emits (an announcement during a failing write) do not
/// deadlock.
#[cfg(test)]
pub(crate) mod tee_lock {
    use std::cell::{Cell, RefCell};
    use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    thread_local! {
        /// The underlying guard of the outermost acquisition on this thread
        /// (dropped — and so unlocking — when the last nested guard goes away).
        static HELD: RefCell<Option<MutexGuard<'static, ()>>> = const { RefCell::new(None) };
        static DEPTH: Cell<usize> = const { Cell::new(0) };
    }

    /// A re-entrant guard: the outermost acquisition on a thread holds the
    /// mutex, a nested one only counts.
    pub(crate) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            let left = DEPTH.with(|depth| {
                let left = depth.get().saturating_sub(1);
                depth.set(left);
                left
            });
            if left == 0 {
                HELD.with(|held| {
                    let _ = held.borrow_mut().take();
                });
            }
        }
    }

    /// Take the tee lock, re-entrantly for the calling thread.
    pub(crate) fn lock() -> Guard {
        let first = DEPTH.with(|depth| {
            let before = depth.get();
            depth.set(before + 1);
            before == 0
        });
        if first {
            let guard = LOCK
                .get_or_init(|| Mutex::new(()))
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            HELD.with(|held| *held.borrow_mut() = Some(guard));
        }
        Guard
    }
}

/// Whether the frozen channel is loggable at INFO (diagnostic only).
pub fn loggable() -> bool {
    #[cfg(not(target_env = "ohos"))]
    {
        true
    }
    #[cfg(target_env = "ohos")]
    {
        unsafe { OH_LOG_IsLoggable(DOMAIN, TAG.as_ptr(), LOG_INFO) }
    }
}

// Host-test link surface (cfg(test) only, never part of the cdylib): the
// test binary links the whole crate on the host triple, where
// libhilog_ndk.z.so does not exist. These no-op definitions satisfy the
// linker; pure-function tests never assert on them.
#[cfg(test)]
pub mod host_stubs {
    use core::ffi::c_void;

    #[no_mangle]
    pub extern "C" fn OH_LOG_Print(
        _log_type: i32,
        _level: i32,
        _domain: u32,
        _tag: *const u8,
        _fmt: *const u8,
        _arg: *const c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn OH_LOG_IsLoggable(_domain: u32, _tag: *const u8, _level: i32) -> bool {
        false
    }
}
