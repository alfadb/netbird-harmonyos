// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! N5b end-to-end tests: two `IceSession`s (A/B) in one process, each with
//! a REAL loopback UDP socket taken through the `ProtectedUdpFdSource`
//! seam, exchanging credentials and marshaled candidates exactly like the
//! signal channel would, pumping connectivity checks with an INJECTED clock
//! (no sleeps; loopback latency means each `run_once` sees the peer's
//! previous datagram).
//!
//! Proven here:
//! - both agents' pairs reach Succeeded and the SELECTED PAIR IS CONSISTENT
//!   (A's remote == B's local, and vice versa);
//! - a role conflict (both agents claim controlling) converges per
//!   RFC 8445 §7.3.1.1/§7.2.5.1 with the tie-breaker deciding;
//! - a wrong password is REJECTED (request direction: 401 → pair Failed;
//!   response direction: MI-mismatched success → ignored, retransmit,
//!   exhaust);
//! - a request with a broken FINGERPRINT is silently dropped (no response),
//!   while the same request with the fingerprint intact IS answered;
//! - a success response for an unknown transaction id is ignored.

mod host_link_stubs {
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

    #[no_mangle]
    pub extern "C" fn napi_module_register(_mod_: *mut c_void) {}

    #[no_mangle]
    pub extern "C" fn napi_create_function(
        _env: *mut c_void,
        _utf8name: *const u8,
        _length: usize,
        _cb: *const u8,
        _data: *mut c_void,
        _result: *mut *mut c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_set_named_property(
        _env: *mut c_void,
        _name: *const c_void,
        _value: *mut c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_create_string_utf8(
        _env: *mut c_void,
        _str_: *const u8,
        _len: usize,
        _result: *mut *mut c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_cb_info(
        _env: *mut c_void,
        _cbinfo: *mut c_void,
        _argc: *mut usize,
        _argv: *mut *mut c_void,
        _data: *mut *mut c_void,
        _result: *mut c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_value_string_utf8(
        _env: *mut c_void,
        _value: *mut c_void,
        _buf: *mut u8,
        _bufsize: usize,
        _result: *mut usize,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_value_int32(_env: *mut c_void, _value: *mut c_void, _result: *mut i32) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_value_bool(_env: *mut c_void, _value: *mut c_void, _result: *mut bool) -> i32 {
        0
    }
}

use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

use netbird_core::ice::{Candidate, ProtectedUdpFdSource};
use netbird_core::ice_session::{
    build_check_request, build_success_response, parse_stun, verify_fingerprint,
    verify_message_integrity, CheckRequest, IceCredentials, IceEvent, IceSession, PairState,
};
use netbird_core::stun::TransactionId;

extern "C" {
    fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn recvfrom(fd: i32, buf: *mut u8, len: usize, flags: i32, addr: *mut u8, addrlen: *mut u32) -> isize;
}

const A: (&str, &str) = ("AAAAAAAAAAAAAAAA", "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef");
const B: (&str, &str) = ("BBBBBBBBBBBBBBBB", "ABCDEFGHIJKLMNOPQRSTUVWXYZghijkl");

fn creds(c: (&str, &str)) -> IceCredentials {
    IceCredentials { ufrag: c.0.into(), pwd: c.1.into() }
}

/// One test peer: an IceSession plus its protected-fd provider holding the
/// ORIGINAL fds (the session only ever touches dups; the originals stay
/// observable for wire assertions).
struct TestPeer {
    session: IceSession,
    provider: ProtectedUdpFdSource,
    raw_fds: Vec<i32>,
    local: Option<Candidate>,
}

impl TestPeer {
    fn new(creds: IceCredentials, controlling: bool, tie_breaker: u64) -> Self {
        let session = IceSession::new(creds, controlling, Some(tie_breaker)).expect("session");
        TestPeer { session, provider: ProtectedUdpFdSource::new_with_fd(-1).unwrap(), raw_fds: Vec::new(), local: None }
    }

    fn add_local(&mut self) {
        let fd = unsafe { socket(2, 2, 0) };
        assert!(fd >= 0, "socket() failed");
        self.raw_fds.push(fd);
        self.provider.feed(fd);
        let cand = Candidate::host_candidate([127, 0, 0, 1], 0);
        let bound = self.session.add_local_candidate(cand, &self.provider).expect("bind protected dup");
        self.local = Some(bound);
    }

    fn addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.local.as_ref().expect("local candidate").port))
    }
}

impl Drop for TestPeer {
    fn drop(&mut self) {
        for fd in self.raw_fds.drain(..) {
            unsafe { close(fd) };
        }
    }
}

/// Signal-shaped exchange: each candidate crosses the marshaled wire form
/// (`Body.payload`) before the other side consumes it; remote credentials
/// arrive like the `"ufrag:pwd"` offer/answer payload.
fn connect_peers(a: &mut TestPeer, b: &mut TestPeer, a_creds: &IceCredentials, b_creds: &IceCredentials) {
    let ca = Candidate::unmarshal(&a.local.as_ref().expect("A local").marshal()).expect("A payload");
    let cb = Candidate::unmarshal(&b.local.as_ref().expect("B local").marshal()).expect("B payload");
    a.session.add_remote_candidate(cb);
    b.session.add_remote_candidate(ca);
    a.session.set_remote_credentials(b_creds.clone()).expect("remote creds");
    b.session.set_remote_credentials(a_creds.clone()).expect("remote creds");
    a.session.start().expect("A start");
    b.session.start().expect("B start");
}

/// Pump both sessions on an injected clock until `cond` holds or the sim
/// deadline passes.
fn pump_until(
    a: &mut IceSession,
    b: &mut IceSession,
    now: &mut u64,
    deadline_ms: u64,
    cond: impl Fn(&IceSession, &IceSession) -> bool,
) -> bool {
    while *now <= deadline_ms {
        a.run_once(*now).expect("A pump");
        b.run_once(*now).expect("B pump");
        *now += 10;
        if cond(a, b) {
            return true;
        }
    }
    false
}

fn recv_one(sock: &UdpSocket) -> Vec<u8> {
    let mut buf = [0u8; 1500];
    let (n, _) = sock.recv_from(&mut buf).expect("expected a datagram");
    buf[..n].to_vec()
}

/// The core N5b assertion: two agents, one loopback, checks conclude and
/// BOTH sides select THE SAME pair (consistent local/remote endpoints).
#[test]
fn dual_agent_selects_a_consistent_pair() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut a = TestPeer::new(a_creds.clone(), true, 0x1111);
    let mut b = TestPeer::new(b_creds.clone(), false, 0x2222);
    a.add_local();
    b.add_local();
    connect_peers(&mut a, &mut b, &a_creds, &b_creds);

    let mut now = 1000u64;
    let converged = pump_until(
        &mut a.session,
        &mut b.session,
        &mut now,
        10_000,
        |a, b| a.selected_pair().is_some() && b.selected_pair().is_some(),
    );
    assert!(converged, "both agents must reach a selected pair within the sim deadline");

    // Consistency: each side's selected pair endpoints mirror the other's.
    let (a_local, a_remote) = a.session.selected_pair().expect("A selected");
    let (b_local, b_remote) = b.session.selected_pair().expect("B selected");
    assert_eq!(a_local.address, "127.0.0.1");
    assert_eq!(a_local.port, a.local.as_ref().expect("A cand").port);
    assert_eq!(b_local.port, b.local.as_ref().expect("B cand").port);
    assert_eq!(a_remote.port, b_local.port, "A's remote endpoint is B's local endpoint");
    assert_eq!(b_remote.port, a_local.port, "B's remote endpoint is A's local endpoint");

    // Both agents observed check success AND selection.
    let a_events = a.session.take_events();
    assert!(a_events.iter().any(|e| matches!(e, IceEvent::CheckSucceeded { .. })), "{a_events:?}");
    assert!(a_events.iter().any(|e| matches!(e, IceEvent::SelectedPair { .. })), "{a_events:?}");
    let b_events = b.session.take_events();
    assert!(b_events.iter().any(|e| matches!(e, IceEvent::CheckSucceeded { .. })), "{b_events:?}");
    assert!(b_events.iter().any(|e| matches!(e, IceEvent::SelectedPair { .. })), "{b_events:?}");

    // Nominated + Succeeded pair on both sides.
    for (peer, name) in [(&a, "A"), (&b, "B")] {
        let snaps = peer.session.pair_snapshots();
        assert!(
            snaps.iter().any(|s| s.state == PairState::Succeeded && s.nominated),
            "{name} must have a nominated succeeded pair: {snaps:?}"
        );
    }
    a.session.stop();
    b.session.stop();
}

/// ③a latency pipeline (session side): after both agents select, the 4 s
/// keepalive Binding Request is answered on the selected pair and its RTT
/// feeds the smoothed sample — the same statistic upstream reads every
/// `latencySampleInterval` (`worker_ice.go:22-25`; sampler `:692-735`
/// @v0.84.0). The sample is what HA route selection later compares.
#[test]
fn keepalive_answers_feed_the_latency_sampler() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut a = TestPeer::new(a_creds.clone(), true, 0x1111);
    let mut b = TestPeer::new(b_creds.clone(), false, 0x2222);
    a.add_local();
    b.add_local();
    connect_peers(&mut a, &mut b, &a_creds, &b_creds);

    let mut now = 1000u64;
    let converged = pump_until(&mut a.session, &mut b.session, &mut now, 10_000, |a, b| {
        a.selected_pair().is_some() && b.selected_pair().is_some()
    });
    assert!(converged, "fixture: both agents must select a pair first");

    // the keepalive fires one interval after selection; before its answer
    // there is no sample (never a fabricated zero)
    let deadline = now + 6_000;
    let sampled = pump_until(&mut a.session, &mut b.session, &mut now, deadline, |a, _| {
        a.latency_sample().is_some()
    });
    assert!(sampled, "the selected path's keepalive answer must produce a sample within 6 s");
    let sample = a.session.latency_sample().expect("sample");
    assert!(sample.latency_ms > 0.0, "injected-clock loopback RTT is positive: {sample:?}");
    assert!(sample.latency_ms <= 1_000.0, "loopback RTT must be small: {sample:?}");
    assert!(sample.noise > 0.0, "a fresh path seeds the deviation (conservative): {sample:?}");

    a.session.stop();
    b.session.stop();
}

/// Role-conflict repair (RFC 8445 §7.3.1.1 + §7.2.5.1): both agents claim
/// controlling; the smaller tie-breaker yields. The pair still converges to
/// a consistent selection, with exactly one controlling agent at the end.
/// Uses GENERATED credentials (upstream 16/32 runesAlpha rule on the wire).
#[test]
fn both_controlling_converges_via_tiebreaker() {
    let a_creds = IceCredentials::generate().expect("entropy");
    let b_creds = IceCredentials::generate().expect("entropy");
    let mut a = TestPeer::new(a_creds.clone(), true, 0xFFFF_FFFF_FFFF_0000); // big tb
    let mut b = TestPeer::new(b_creds.clone(), true, 1); // small tb — must yield
    a.add_local();
    b.add_local();
    connect_peers(&mut a, &mut b, &a_creds, &b_creds);

    let mut now = 2000u64;
    let converged = pump_until(
        &mut a.session,
        &mut b.session,
        &mut now,
        20_000,
        |a, b| a.selected_pair().is_some() && b.selected_pair().is_some(),
    );
    assert!(converged, "role conflict must converge, not livelock");
    assert!(a.session.is_controlling(), "the larger tie-breaker retains controlling");
    assert!(!b.session.is_controlling(), "the smaller tie-breaker switched to controlled");

    let (a_local, a_remote) = a.session.selected_pair().expect("A selected");
    let (b_local, b_remote) = b.session.selected_pair().expect("B selected");
    assert_eq!(a_remote.port, b_local.port);
    assert_eq!(b_remote.port, a_local.port);
    a.session.stop();
    b.session.stop();
}

/// Wrong-password rejection, REQUEST direction: A was given a corrupted
/// remote password. B validates MI with its own pwd, fails, answers 401;
/// A treats the unrecoverable STUN error as pair failure (RFC 8445
/// §7.2.5.2.4). B never succeeds anything.
#[test]
fn wrong_password_requests_are_rejected() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    // Same shape/charset/length as B's real pwd — only the VALUE is wrong,
    // isolating the integrity check from format validation.
    let bad_b = IceCredentials { ufrag: B.0.into(), pwd: "XXCDEFGHIJKLMNOPQRSTUVWXYZghijkl".into() };
    bad_b.validate().expect("wrong pwd must still be well-formed");
    let mut a = TestPeer::new(a_creds.clone(), true, 0x1111);
    let mut b = TestPeer::new(b_creds.clone(), false, 0x2222);
    a.add_local();
    b.add_local();
    // A learns a CORRUPTED password for B; B learns A's correctly.
    let ca = Candidate::unmarshal(&a.local.as_ref().expect("A local").marshal()).expect("payload");
    let cb = Candidate::unmarshal(&b.local.as_ref().expect("B local").marshal()).expect("payload");
    a.session.add_remote_candidate(cb);
    b.session.add_remote_candidate(ca);
    a.session.set_remote_credentials(bad_b).expect("valid-format wrong pwd");
    b.session.set_remote_credentials(a_creds).expect("remote creds");
    a.session.start().expect("A start");
    b.session.start().expect("B start");

    let mut now = 1000u64;
    let failed = pump_until(&mut a.session, &mut b.session, &mut now, 4_000, |a, _| {
        a.pair_snapshots().iter().all(|s| s.state == PairState::Failed)
    });
    assert!(failed, "A's pairs must fail fast on the 401");

    // pion 形态：pair 失败**不**拆 agent（没有 all-pairs-failed 事件）；会话
    // 级 Failed 只来自 12 s 的 Checking 预算（start+12 s，agent.go:378-387）。
    let mut a_failed = false;
    while now <= 14_000 {
        a.session.run_once(now).expect("A pump");
        b.session.run_once(now).expect("B pump");
        now += 10;
        if a.session.take_events().iter().any(|e| matches!(e, IceEvent::Failed(_))) {
            a_failed = true;
            break;
        }
    }
    assert!(a_failed, "A's session must fail at the 12 s checking budget");
    assert!(a.session.selected_pair().is_none());

    // B's OWN checks (keyed with A's correct pwd) legitimately succeed in
    // the A←B direction; what must NEVER happen is a nomination/selection:
    // A's checks were all rejected, so no USE-CANDIDATE can arrive.
    let b_events = b.session.take_events();
    assert!(
        !b_events.iter().any(|e| matches!(e, IceEvent::SelectedPair { .. })),
        "B must never nominate/select with a peer that fails integrity: {b_events:?}"
    );
    assert!(b.session.selected_pair().is_none());
    assert!(
        b.session.pair_snapshots().iter().all(|s| !s.nominated),
        "no B pair may be nominated: {:?}",
        b.session.pair_snapshots()
    );
    a.session.stop();
    b.session.stop();
}

/// Wrong-password rejection, RESPONSE direction: a fake peer answers A's
/// check with a success response whose MESSAGE-INTEGRITY is keyed with the
/// WRONG password but whose FINGERPRINT is VALID. A must ignore it,
/// retransmit the SAME transaction id, and eventually exhaust + fail. The
/// request itself is wire-parsed to pin the check shape (USERNAME order,
/// role attribute, MI keyed with the remote pwd, FINGERPRINT).
#[test]
fn wrong_password_responses_are_rejected() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut a = TestPeer::new(a_creds, true, 0x1111);
    a.add_local();
    let fake = UdpSocket::bind("127.0.0.1:0").expect("fake bind");
    fake.set_read_timeout(Some(Duration::from_millis(300))).expect("timeout");
    let fake_addr = fake.local_addr().expect("addr");
    let (fip, fport) = match fake_addr {
        SocketAddr::V4(v4) => (v4.ip().octets(), v4.port()),
        _ => panic!("ipv4 only"),
    };
    a.session
        .add_remote_candidate(Candidate::unmarshal(&Candidate::host_candidate(fip, fport).marshal()).expect("payload"));
    a.session.set_remote_credentials(creds(B)).expect("remote creds");
    a.session.start().expect("start");

    a.session.run_once(1000).expect("pump");
    let req = recv_one(&fake);
    let parsed = parse_stun(&req).expect("request parses");
    assert_eq!(parsed.msg_type, 0x0001);
    // USERNAME = "remote:local" (RFC 8445 §7.1.2.1) — B's ufrag FIRST.
    assert_eq!(parsed.username.as_deref(), Some("BBBBBBBBBBBBBBBB:AAAAAAAAAAAAAAAA"));
    assert!(parsed.controlling.is_some(), "A is controlling");
    assert!(!parsed.use_candidate, "the first check is not a nomination");
    assert!(verify_fingerprint(&req, &parsed), "FINGERPRINT present and correct");
    assert!(verify_message_integrity(&req, &parsed, &creds(B).pwd), "MI keyed with the remote pwd");
    let req_txn = parsed.txn;

    // Answer with a VALID FINGERPRINT but WRONG-KEY integrity.
    let forged = build_success_response(req_txn, (fip, fport), "XXCDEFGHIJKLMNOPQRSTUVWXYZghijkl");
    fake.send_to(&forged, a.addr()).expect("send forged response");

    // A must NOT accept: pump through the retransmit schedule AND past the
    // 12 s Checking budget — the forged response kills the PAIR (rto
    // exhaustion, maxBindingRequests), while the session-level Failed comes
    // only from the budget (agent.go:378-387; no all-pairs-failed event).
    let mut now = 1010u64;
    let mut events = Vec::new();
    let mut a_failed = false;
    while now <= 14_000 {
        a.session.run_once(now).expect("pump");
        now += 50;
        events.extend(a.session.take_events());
        if events.iter().any(|e| matches!(e, IceEvent::Failed(_))) {
            a_failed = true;
            break;
        }
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, IceEvent::CheckSucceeded { .. } | IceEvent::SelectedPair { .. })),
        "forged response must be rejected: {events:?}"
    );
    assert!(
        a_failed,
        "transaction exhaustion + the checking budget must fail the session: {events:?}"
    );
    assert!(a.session.pair_snapshots().iter().all(|s| s.state == PairState::Failed));
    a.session.stop();
}

/// FINGERPRINT gate: a check with valid MI but corrupted FINGERPRINT is
/// silently discarded (no response); the identical request with the
/// fingerprint intact IS answered — and the response is a full, verifiable
/// success response (XOR-MAPPED-ADDRESS + responder-keyed MI + FP).
#[test]
fn bad_fingerprint_request_is_dropped() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut b = TestPeer::new(b_creds.clone(), false, 0x2222);
    b.add_local();
    let fake = UdpSocket::bind("127.0.0.1:0").expect("fake bind");
    fake.set_read_timeout(Some(Duration::from_millis(300))).expect("timeout");
    let fake_addr = fake.local_addr().expect("addr");
    let (fip, fport) = match fake_addr {
        SocketAddr::V4(v4) => (v4.ip().octets(), v4.port()),
        _ => panic!("ipv4 only"),
    };
    b.session
        .add_remote_candidate(Candidate::unmarshal(&Candidate::host_candidate(fip, fport).marshal()).expect("payload"));
    b.session.set_remote_credentials(a_creds).expect("remote creds");
    b.session.start().expect("start");

    let base = build_check_request(
        &CheckRequest {
            username: format!("{}:{}", b_creds.ufrag, A.0),
            priority: 1,
            controlling: true,
            tie_breaker: 42,
            use_candidate: false,
            // RFC 8445 §7.2.2: the SENDER keys the check with the REMOTE
            // (B's) password — exactly what B validates with its own pwd.
            integrity_key: B.1.into(),
        },
        TransactionId([0x5a; 12]),
    );
    let mut bad = base.clone();
    let last = bad.len() - 1;
    bad[last] ^= 0x01; // corrupt the FINGERPRINT value only

    // First pump makes B send ITS OWN check too — read it off the wire so
    // the fake socket is empty before the fingerprint experiment.
    b.session.run_once(1000).expect("pump");
    let own = recv_one(&fake);
    let po = parse_stun(&own).expect("B's own check parses");
    assert_eq!(po.msg_type, 0x0001, "drained datagram is B's outbound check");

    fake.send_to(&bad, b.addr()).expect("send bad");
    b.session.run_once(1010).expect("pump");
    b.session.run_once(1020).expect("pump");
    let mut buf = [0u8; 1500];
    assert!(
        fake.recv_from(&mut buf).is_err(),
        "a bad-fingerprint check must be silently dropped"
    );

    fake.send_to(&base, b.addr()).expect("send good");
    b.session.run_once(1030).expect("pump");
    b.session.run_once(1040).expect("pump");
    let resp = recv_one(&fake);
    let pr = parse_stun(&resp).expect("response parses");
    assert_eq!(pr.msg_type, 0x0101);
    assert_eq!(pr.txn, TransactionId([0x5a; 12]));
    assert_eq!(pr.xor_mapped, Some((fip, fport)));
    assert!(verify_fingerprint(&resp, &pr));
    assert!(verify_message_integrity(&resp, &pr, &b_creds.pwd), "response MI keyed with responder pwd");
    b.session.stop();
}

/// A success response whose transaction id matches nothing in flight is
/// dropped even with PERFECT integrity — the pair's own check stays in
/// flight (transaction-id matching is part of response authenticity).
#[test]
fn unknown_txn_success_response_is_ignored() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut a = TestPeer::new(a_creds, true, 0x1111);
    a.add_local();
    let fake = UdpSocket::bind("127.0.0.1:0").expect("fake bind");
    fake.set_read_timeout(Some(Duration::from_millis(200))).expect("timeout");
    let fake_addr = fake.local_addr().expect("addr");
    let (fip, fport) = match fake_addr {
        SocketAddr::V4(v4) => (v4.ip().octets(), v4.port()),
        _ => panic!("ipv4 only"),
    };
    a.session
        .add_remote_candidate(Candidate::unmarshal(&Candidate::host_candidate(fip, fport).marshal()).expect("payload"));
    a.session.set_remote_credentials(creds(B)).expect("remote creds");
    a.session.start().expect("start");

    a.session.run_once(1000).expect("pump");
    let _req = recv_one(&fake);
    // Fully authentic success response — but for a fabricated transaction.
    let alien = build_success_response(TransactionId([0x77; 12]), (fip, fport), B.1);
    fake.send_to(&alien, a.addr()).expect("send alien response");
    a.session.run_once(1010).expect("pump");
    let events = a.session.take_events();
    assert!(
        !events.iter().any(|e| matches!(e, IceEvent::CheckSucceeded { .. })),
        "unknown txn must be ignored: {events:?}"
    );
    assert!(
        a.session.pair_snapshots().iter().any(|s| s.state == PairState::InProgress),
        "the real check stays in flight"
    );
    a.session.stop();
}

/// N2 v4.1 P7: the ICE socket's outer-source receipt (`--ice-port` mode feeds
/// exactly this socket). A REAL loopback convergence emits one
/// `n2h-outer-receipt|first` line per remote source on the socket that carried
/// the checks, tagged with the session's peer label — and the very same run
/// emits NOTHING while the switch is off.
#[test]
fn outer_receipt_reports_the_ice_socket_source_and_stays_silent_when_off() {
    // (1) switch OFF: a full real convergence produces zero receipt lines.
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut a = TestPeer::new(a_creds.clone(), true, 0x1111);
    let mut b = TestPeer::new(b_creds.clone(), false, 0x2222);
    a.add_local();
    b.add_local();
    connect_peers(&mut a, &mut b, &a_creds, &b_creds);
    let mut now = 1000u64;
    assert!(
        pump_until(&mut a.session, &mut b.session, &mut now, 10_000, |a, b| {
            a.selected_pair().is_some() && b.selected_pair().is_some()
        }),
        "convergence is this receipt test's precondition"
    );
    assert!(
        netbird_core::n2_outer_receipt::emitted_lines().is_empty(),
        "switch off ⇒ zero receipt output"
    );
    a.session.stop();
    b.session.stop();

    // (2) switch ON: the same real checks report the remote source + label.
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut a = TestPeer::new(a_creds.clone(), true, 0x1111);
    let mut b = TestPeer::new(b_creds.clone(), false, 0x2222);
    a.add_local();
    b.add_local();
    let a_addr = a.addr();
    let b_port = b.local.as_ref().expect("B local candidate").port;
    connect_peers(&mut a, &mut b, &a_creds, &b_creds);
    // the label peer_conn installs on a session (P7's peer= attribution)
    b.session.set_peer_label("cafebabe");
    netbird_core::n2_outer_receipt::arm(true);
    let mut now = 1000u64;
    assert!(pump_until(&mut a.session, &mut b.session, &mut now, 10_000, |a, b| {
        a.selected_pair().is_some() && b.selected_pair().is_some()
    }));
    let lines = netbird_core::n2_outer_receipt::emitted_lines();
    let from_a = format!("|src=127.0.0.1:{}|", a_addr.port());
    let hit = lines
        .iter()
        .find(|l| l.contains(&from_a))
        .unwrap_or_else(|| panic!("no receipt for {from_a}: {lines:?}"));
    assert!(hit.starts_with("n2h-outer-receipt|first|"), "{hit}");
    assert!(hit.contains("|type=stun|"), "{hit}");
    assert!(hit.contains("|peer=cafebabe|"), "{hit}");
    assert!(hit.contains(&format!("|local=127.0.0.1:{b_port}|")), "{hit}");
    // one first line per source, never one per packet
    assert_eq!(lines.iter().filter(|l| l.contains(&from_a)).count(), 1, "{lines:?}");
    netbird_core::n2_outer_receipt::arm(false);
    a.session.stop();
    b.session.stop();
}

// ---------------------------------------------------------------------------
// NetBird wire shape (live capture): MI + FP followed by a comprehension-
// optional 0x8100 attribute, value exactly 65 bytes + 3 padding bytes, with
// the transmitted header length covering the suffix (Binding Request body
// 164 = 92 through FP + 72; Binding Success body 116 = 44 + 72). The
// FINGERPRINT on that wire is the CRC-32 of the header THROUGH the FP
// attribute (RFC 5389 §15.5); bytes after FP are not in the CRC input. A
// verifier that hashes to `msg.len()` rejects these valid messages at the
// FINGERPRINT gate, so the check is silently dropped / the response ignored.
// ---------------------------------------------------------------------------

const NETBIRD_TRAILING_ATTR: u16 = 0x8100;
const NETBIRD_TRAILING_VALUE_LEN: usize = 65;
/// 4-byte attribute header + 65-byte value + 3 zero padding bytes.
const NETBIRD_TRAILING_BYTES: usize = 72;

/// Extend an already-sealed message with the captured trailing-attribute
/// shape: 0x8100, exactly 65 DETERMINISTIC THROWAWAY value bytes (never
/// captured payload), zero padding to 4-byte alignment, header length widened
/// to cover it. MI/FP values are untouched, exactly as on the captured wire.
fn append_netbird_trailing_attr(sealed: &[u8], filler: u8) -> Vec<u8> {
    let mut out = sealed.to_vec();
    out.extend_from_slice(&NETBIRD_TRAILING_ATTR.to_be_bytes());
    out.extend_from_slice(&(NETBIRD_TRAILING_VALUE_LEN as u16).to_be_bytes());
    for i in 0..NETBIRD_TRAILING_VALUE_LEN {
        out.push(filler.wrapping_add(i as u8));
    }
    while out.len() % 4 != 0 {
        out.push(0);
    }
    let body_len = (out.len() - 20) as u16;
    out[2..4].copy_from_slice(&body_len.to_be_bytes());
    out
}

/// REQUEST direction, real UDP receive → response: a genuine check (MI keyed
/// with B's password) carrying the captured trailing 0x8100 attribute must be
/// answered with a verifiable Binding Success Response. The identical check
/// WITHOUT the suffix is the control that already verifies, so the suffix is
/// the only difference between answered and silently dropped.
#[test]
fn netbird_shaped_check_request_is_answered() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut b = TestPeer::new(b_creds.clone(), false, 0x2222);
    b.add_local();
    let fake = UdpSocket::bind("127.0.0.1:0").expect("fake bind");
    fake.set_read_timeout(Some(Duration::from_millis(300))).expect("timeout");
    let fake_addr = fake.local_addr().expect("addr");
    let (fip, fport) = match fake_addr {
        SocketAddr::V4(v4) => (v4.ip().octets(), v4.port()),
        _ => panic!("ipv4 only"),
    };
    b.session
        .add_remote_candidate(Candidate::unmarshal(&Candidate::host_candidate(fip, fport).marshal()).expect("payload"));
    b.session.set_remote_credentials(a_creds).expect("remote creds");
    b.session.start().expect("start");

    let clean = build_check_request(
        &CheckRequest {
            username: format!("{}:{}", b_creds.ufrag, A.0),
            priority: 1,
            controlling: true,
            tie_breaker: 42,
            use_candidate: false,
            // RFC 8445 §7.2.2: keyed with the REMOTE (B's) password.
            integrity_key: B.1.into(),
        },
        TransactionId([0x5b; 12]),
    );
    let cp = parse_stun(&clean).expect("clean check parses");
    assert!(verify_message_integrity(&clean, &cp, &b_creds.pwd), "control MI verifies");
    assert!(verify_fingerprint(&clean, &cp), "FP-last positive control must verify");

    // Drain B's own outbound check so the socket is empty before the probe.
    b.session.run_once(1000).expect("pump");
    let own = recv_one(&fake);
    assert_eq!(parse_stun(&own).expect("own check parses").msg_type, 0x0001);

    // The same sealed check, now carrying the captured trailing attribute.
    let shaped = append_netbird_trailing_attr(&clean, 0x30);
    assert_eq!(shaped.len(), clean.len() + NETBIRD_TRAILING_BYTES);
    fake.send_to(&shaped, b.addr()).expect("send shaped check");
    b.session.run_once(1010).expect("pump");
    b.session.run_once(1020).expect("pump");

    let mut buf = [0u8; 1500];
    let (n, _) = fake.recv_from(&mut buf).unwrap_or_else(|e| {
        panic!(
            "a valid NetBird-shaped check (MI ok, trailing 0x8100) must be ANSWERED, \
             not dropped at the FINGERPRINT gate: {e}"
        )
    });
    let resp = &buf[..n];
    let pr = parse_stun(resp).expect("response parses");
    assert_eq!(pr.msg_type, 0x0101);
    assert_eq!(pr.txn, TransactionId([0x5b; 12]));
    assert_eq!(pr.xor_mapped, Some((fip, fport)));
    assert!(verify_message_integrity(resp, &pr, &b_creds.pwd), "response MI keyed with responder pwd");
    assert!(verify_fingerprint(resp, &pr));
    b.session.stop();
}

/// RESPONSE direction, real UDP receive → pair success: a Binding Success
/// Response matching A's in-flight transaction, keyed with the remote
/// password and carrying the captured trailing 0x8100 attribute, must succeed
/// the pair. The same response without the suffix is the verifying control.
#[test]
fn netbird_shaped_success_response_succeeds_the_pair() {
    let (a_creds, b_creds) = (creds(A), creds(B));
    let mut a = TestPeer::new(a_creds, true, 0x1111);
    a.add_local();
    let fake = UdpSocket::bind("127.0.0.1:0").expect("fake bind");
    fake.set_read_timeout(Some(Duration::from_millis(300))).expect("timeout");
    let fake_addr = fake.local_addr().expect("addr");
    let (fip, fport) = match fake_addr {
        SocketAddr::V4(v4) => (v4.ip().octets(), v4.port()),
        _ => panic!("ipv4 only"),
    };
    a.session
        .add_remote_candidate(Candidate::unmarshal(&Candidate::host_candidate(fip, fport).marshal()).expect("payload"));
    a.session.set_remote_credentials(b_creds).expect("remote creds");
    a.session.start().expect("start");

    a.session.run_once(1000).expect("pump");
    let req = recv_one(&fake);
    let parsed = parse_stun(&req).expect("request parses");
    assert_eq!(parsed.msg_type, 0x0001);
    assert!(verify_fingerprint(&req, &parsed), "our own outbound check is FP-last");
    let txn = parsed.txn;

    let clean = build_success_response(txn, (fip, fport), B.1);
    let cp = parse_stun(&clean).expect("clean response parses");
    assert!(verify_message_integrity(&clean, &cp, B.1), "control MI verifies");
    assert!(verify_fingerprint(&clean, &cp), "FP-last positive control must verify");

    let shaped = append_netbird_trailing_attr(&clean, 0x60);
    assert_eq!(shaped.len(), clean.len() + NETBIRD_TRAILING_BYTES);
    fake.send_to(&shaped, a.addr()).expect("send shaped response");
    a.session.run_once(1010).expect("pump");

    let events = a.session.take_events();
    assert!(
        events.iter().any(|e| matches!(e, IceEvent::CheckSucceeded { .. })),
        "a valid NetBird-shaped success response (trailing 0x8100) must succeed the \
         in-flight pair, not be ignored at the FINGERPRINT gate: {events:?}"
    );
    a.session.stop();
}
