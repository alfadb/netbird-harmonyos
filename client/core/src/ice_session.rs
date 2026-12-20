// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # ice_session — ICE connectivity checks: credentials, trickle, pairs,
//! nomination, keepalive (N5b)
//!
//! The ICE SESSION half: short-term credentials (`IceCredentials`,
//! `ufrag:pwd`), remote candidate trickle (signal `CANDIDATE` payloads),
//! Binding Request/Response connectivity checks with REAL MESSAGE-INTEGRITY
//! (HMAC-SHA1) and FINGERPRINT (CRC32), the RFC 8445 pair state machine,
//! regular nomination → selected pair, and keepalive/disconnect timers with
//! an INJECTED clock (`run_once(now_ms)` — no internal wall clock anywhere,
//! tests never sleep).
//!
//! NOT in this increment (N5c boundary): WireGuard endpoint configuration
//! (`ConfigureWGEndpoint`, `conn.go:476-478`), the connector loop that turns
//! a selected pair into a tunnel, TURN/relay candidates, full prflx
//! handling (minimal subset only — see below), IPv6, mDNS.
//!
//! ## Upstream anchors (pinned commit `791401060d2b`)
//!
//! - **Credentials**: `client/internal/peer/ice/agent.go:114-123`
//!   `GenerateICECredentials` = `randutil.GenerateCryptoRandomString(16,
//!   runesAlpha)` for the ufrag and `(32, runesAlpha)` for the pwd
//!   (`agent.go:16-17` `lenUFrag=16`/`lenPwd=32`, `runesAlpha` = A-Za-z);
//!   the payload rides signal as `"ufrag:pwd"` (`shared/signal/client/
//!   client.go:74-101`, payload at L77; parse at L60-71 — exactly two
//!   `:`-separated fields). RFC 8445 §16 floor: ufrag ≥ 4, pwd ≥ 22
//!   characters (pion enforces the same in `NewAgent`); local ceiling 256
//!   (RFC 8839 §16 `ice-char` budget). [`IceCredentials::generate`] mirrors
//!   the 16/32 runesAlpha rule; [`IceCredentials::validate`] enforces the
//!   floor, the charset and the ceiling.
//! - **Check packet shape** (RFC 8445 §7.1.2, RFC 5389 §15.4/§15.5):
//!   Binding Request with USERNAME `"remote-ufrag:local-ufrag"` (§7.1.2.1),
//!   PRIORITY = local candidate's prflx-type priority (§7.1.2.2), one of
//!   ICE-CONTROLLING/ICE-CONTROLLED carrying the 64-bit tie-breaker
//!   (§7.1.2.3, random per §5.1.3.1), USE-CANDIDATE on nomination checks
//!   only (§7.1.2.4/§8.1.1), MESSAGE-INTEGRITY keyed with the REMOTE peer's
//!   password (§7.2.2: short-term credential — the key is "the password
//!   for the remote agent"; the receiver validates with its own password
//!   and answers with the same), FINGERPRINT last. MI input = message up
//!   to (not including) the MI attribute with the header length field
//!   pointing at the END of the MI attribute (RFC 5389 §15.4 — WITHOUT the
//!   FINGERPRINT length; RFC 5769 §2.1 transmits 0x58 but HMACs over
//!   0x50); FINGERPRINT input = message up to the FP attribute with the
//!   header length field equal to the FULL transmitted length INCLUDING
//!   the FP attribute (§15.5; §2.1 CRC-input = 0x58), CRC-32 XORed with
//!   0x5354554e ("STUN"). Both
//!   layouts are pinned byte-exact by the RFC 5769 §2.1/§2.2 vectors
//!   (tests/ice_session_codec.rs).
//! - **Timers**: keepalive 4s, disconnected 6s, failed 6s — upstream
//!   `agent.go:22-24` (`iceKeepAliveDefault`/`iceDisconnectedTimeoutDefault`/
//!   `iceFailedTimeoutDefault`), wired into the agent at `agent.go:61-63`.
//!   Two-stage semantics: >6s without valid inbound STUN → Disconnected;
//!   6s more → Failed. Keepalives are Binding Requests re-keyed like checks
//!   (pion agent keepalive shape).
//! - **Retransmit**: RTO 500ms (RFC 5389 §7.2.1 default), 7 attempts per
//!   transaction (RFC 5245 §16 `Rc` default), then the pair is Failed
//!   (RFC 8445 §7.2.5.2.3).
//! - **Latency sampling** (HA step ③a): the RTT of the selected pair's
//!   keepalive answers feeds an EWMA with a mean-absolute-deviation noise
//!   estimate — upstream `latencySampler` (`worker_ice.go:692-735` @v0.84.0,
//!   constants `:22-42`), exposed read-only via
//!   [`IceSession::latency_sample`]. Route selection ranks HA peers by it;
//!   the sampler never decides anything here.
//! - **Pair state machine** (RFC 8445 §6.1.2.6/§8.1.2): Frozen → Waiting →
//!   InProgress → Succeeded | Failed. Frozen here = pair formed while the
//!   check list is NOT Running, i.e. before `start()` (single component,
//!   single check list — the multi-list thaw of §6.1.1 never applies); a
//!   pair formed while Running (a candidate trickled after `start()`, a
//!   late prflx) is born Waiting and is checked like any other. Checks run
//!   in pair-priority order (the first round is a parallel burst over every
//!   Waiting pair; each pair then retransmits on its own RTO), pair
//!   priority = RFC 8445 §6.1.2.3 `2^32*MIN + 2*MAX + (G>D)`.
//! - **Nomination**: regular nomination (RFC 8445 §8.1.1) — the CONTROLLING
//!   agent re-runs the check of the best Succeeded pair with USE-CANDIDATE;
//!   the pair is SELECTED when that nomination check succeeds. The
//!   CONTROLLED agent selects a pair when a valid check carrying
//!   USE-CANDIDATE succeeds on it (§7.3.1.5/§8.2). First-success nomination
//!   (checks are serial by priority, so the first success is the best
//!   surviving pair) — the pion regular-nomination shape, grace-free for
//!   determinism.
//! - **Role conflict** (RFC 8445 §7.3.1.1): controlling + inbound
//!   ICE-CONTROLLING → our tie-breaker ≥ theirs: 487 and RETAIN role;
//!   smaller: switch to controlled. Controlled + inbound ICE-CONTROLLED →
//!   our tie-breaker ≥ theirs: switch to controlling; smaller: 487 and
//!   retain. On receiving 487, switch roles, re-trigger the pair, and
//!   change the tie-breaker (§7.2.5.1). Role change recomputes pair
//!   priorities (§6.1.2.3 is role-dependent).
//! - **prflx (minimal subset)**: an otherwise-valid check from an unknown
//!   source address creates a peer-reflexive REMOTE candidate with the
//!   request's PRIORITY (RFC 8445 §7.3.1.3) and pairs it (triggered check,
//!   §7.3.1.4). NOT done: prflx LOCAL candidates from XOR-MAPPED-ADDRESS
//!   asymmetry on responses (§7.2.5.3.1) — loopback/NB-socket topologies
//!   here always match a known candidate; left for N5c if a real topology
//!   needs it.
//!
//! ## Crypto dependency choice (probed, documented)
//!
//! MESSAGE-INTEGRITY needs HMAC-SHA1, FINGERPRINT needs CRC-32. The task's
//! preferred option ① (`sha1` crate + hand-rolled CRC32) is OFFLINE-DEAD in
//! this environment: `sha1` is not in the project's cargo registry cache
//! (`ls $CARGO_HOME/registry/cache/* | grep sha1` → empty, while
//! `hmac-0.12.1.crate` and `digest-0.10.7.crate` ARE present), so
//! `cargo build --offline --locked` cannot resolve it — the offline/locked
//! chain is a hard requirement. `hmac` 0.12 alone is useless without a
//! SHA-1 (and wiring a hand-rolled core into `digest` traits is more code
//! than SHA-1 itself). Chosen: option ② — fully self-written SHA-1
//! (RFC 3174, ~50 lines), HMAC-SHA1 (RFC 2104, ~20 lines), CRC-32 IEEE
//! (reflected 0xEDB88320, ~12 lines). Zero new dependencies, zero lockfile
//! changes, zero new FFI/link surface (pure `core` code — the cross-compile
//! surface is re-verified by `client/core/build.sh` step 4 itself; no
//! separate probe needed since no dependency was added). Correctness is
//! pinned by RFC 2202 HMAC-SHA1 vectors, the SHA-1("abc") vector, the
//! CRC-32 check value, and the RFC 5769 MI/FINGERPRINT bytes.
//!
//! ## Sockets (governance §二.4, fail-closed)
//!
//! Every socket is taken from [`crate::ice::UdpSocketSource`] (production:
//! [`crate::ice::ProtectedUdpFdSource`]) — take_fd → dup → O_NONBLOCK →
//! bind(candidate addr) → send/recv on the dup only → close exactly the
//! dup. Empty provider → [`ManagementError::Network`] fail-closed; there is
//! NO unprotected fallback and no `socket(2)` call anywhere in this module.
//! The provided fd number stays borrowed (never read/written/closed here),
//! the mgmtsock/ice borrow contract. The per-interface gather hand-over is
//! gone with the retired gather primitives (stage 4).
//!
//! ## N11 — WG rides the selected socket: packet demux (upstream shape)
//!
//! Upstream NetBird has ONE UDP socket serve both ICE and WireGuard: the WG
//! bind owns the socket and demuxes on receive — WireGuard-shaped or
//! non-STUN packets go to WG, STUN goes to the ICE mux
//! (`client/iface/bind/ice_bind.go:313-345`, WG-first classification
//! `isWireGuardMsg` at `ice_bind.go:403-421` so a WG receiver index that
//! happens to equal the STUN magic cookie can never misroute data into the
//! STUN handler). This module's classifier ([`is_wg_datagram`] first, then STUN
//! via [`is_stun_message`] + [`parse_stun`]) IS that demux and is shared by both
//! receive paths.
//!
//! **Stage 3 (official-alignment audit §2.7):** in production the socket belongs
//! to [`crate::ice_mux::IceMux`], whose reader thread applies that classifier and
//! hands every non-STUN datagram STRAIGHT to the WG device
//! (`WgDevice::handle_udp`, upstream `ice_bind.go:257-285`) — no session is
//! involved. A mux-backed candidate therefore owns NO fd
//! ([`IceSession::live_local_socket_count`] counts 0 for it). **Stage 4** deleted
//! the last per-session egress queue (`data_rx`/`take_data_rx`): a non-STUN
//! datagram read on a session's OWN socket (the host/test path) is dropped and
//! counted, never queued. Egress rides the ONE shared socket: the orchestrator
//! dups the selected local fd ([`IceSession::selected_local_fd`], the mux's fd
//! for a mux-backed pair) into the WG device as the peer's send socket (each
//! layer closes only its own dup — the fd contract is unchanged).
//!
//! ## Error taxonomy
//!
//! No new error class (the six [`ManagementError`] variants suffice):
//! socket/entropy failures are [`ManagementError::Network`]; malformed
//! candidate payloads / credentials are [`ManagementError::Parse`] /
//! [`ManagementError::Request`]; retransmit exhaustion surfaces as pair
//! state + `IceEvent::Failed`, not as a returned error. Inauthentic or
//! malformed CHECK TRAFFIC is not an "error" at all — it is per-datagram
//! silence (RFC 5389: drop on bad FINGERPRINT/integrity), observable only
//! through the pair state machine, which is what makes the poison-datagram
//! tests meaningful.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use crate::ice::{priority_for, seam_to_management, set_nonblock, Candidate, CandidateType, UdpSocketSource};
use crate::management::ManagementError;
use std::os::fd::IntoRawFd;
use crate::stun::{
    self, decode_address, TransactionId, BINDING_ERROR, BINDING_REQUEST, BINDING_SUCCESS,
    HEADER_LEN, MAGIC_COOKIE,
};
use crate::sys;

// ---------------------------------------------------------------------------
// timers (upstream agent.go:22-24; RFC 5245 §16 Rc)
// ---------------------------------------------------------------------------

/// Upstream `iceKeepAliveDefault` (`client/internal/peer/ice/agent.go:22`).
pub const KEEPALIVE_INTERVAL_MS: u64 = 4000;
/// Upstream `iceDisconnectedTimeoutDefault` (`agent.go:23`).
pub const DISCONNECTED_TIMEOUT_MS: u64 = 6000;
/// Upstream `iceFailedTimeoutDefault` (`agent.go:24`) — counted AFTER the
/// disconnected transition, so Failed lands at disconnected + failed.
pub const FAILED_TIMEOUT_MS: u64 = 6000;
/// Candidate-check cadence while the session is checking. Upstream does not
/// use a per-transaction retransmission timer at all: the pion agent's task
/// loop re-runs every `checkInterval` (`defaultCheckInterval = 200ms`, fork
/// `agent_config.go:17-18`, never overridden by netbird's `peer/ice/agent.go:22-28`;
/// consumed by `connectivityChecks` `agent.go:405-425` → `contact()`), and each
/// run pings every Waiting/InProgress pair once (`pingAllCandidates`,
/// `agent.go:477-494`). We keep the per-pair transaction shape (same
/// transaction id re-sent, RFC 5389 §7.2.1) but at upstream's cadence.
pub const CHECK_RTO_MS: u64 = 200;
/// Pings per pair before the pair is Failed — pion `maxBindingRequests = 7`
/// (`defaultMaxBindingRequests`, fork `agent_config.go:39-40`), consumed at
/// `agent.go:492-494`.
pub const MAX_CHECK_ATTEMPTS: u8 = 7;

/// Log-volume reduction: successful `N5d_ICE` check events (`check-tx`,
/// `check-rx`, `check-rx-req`) plus check timeouts and rejected inbound
/// requests are counted per peer and emitted as one aggregate line per window.
/// Only the first timeout after >=60 s of peer silence or a timeout during a
/// peer state change is kept per event.
pub const CHECK_AGG_WINDOW_MS: u64 = 60_000;
const TIMEOUT_SILENCE_MS: u64 = 60_000;

/// Checking → Failed budget. pion fails an agent that has been in `Checking`
/// for longer than `disconnectedTimeout + failedTimeout` (`agent.go:381-387`,
/// "We have been in checking longer then Disconnect+Failed timeout, set the
/// connection to Failed"); netbird overrides both timers to 6 s
/// (`client/internal/peer/ice/agent.go:23-24`, applied `:58-59`), so the whole
/// negotiation budget is 12 s measured from the moment the agent entered
/// Checking — i.e. from our `IceSession::start`. This is the ONLY
/// per-negotiation deadline upstream has; the 9 s negotiation teardown and the
/// all-pairs-failed teardown this core used to have had no upstream analogue.
pub const CHECKING_TIMEOUT_MS: u64 = DISCONNECTED_TIMEOUT_MS + FAILED_TIMEOUT_MS;

// ---------------------------------------------------------------------------
// latency sampling (upstream worker_ice.go `latencySampler`)
// ---------------------------------------------------------------------------

/// Weight of a new RTT sample in the latency EWMA — upstream
/// `latencyEWMAAlpha` (`client/internal/peer/worker_ice.go:30-36` @v0.84.0):
/// at the keepalive cadence that is a time constant of roughly 27 s, so a
/// sustained path change shows up within tens of seconds while the residual
/// movement on a jittery path stays below the HA switch margin. Raising it
/// widens that residual movement.
pub const LATENCY_EWMA_ALPHA: f64 = 0.15;

/// Converts the spread of the RAW samples into the spread of the smoothed
/// value: for an EWMA with weight `a` the output variance is `a / (2 - a)` of
/// the input variance — upstream `latencySmoothedNoiseFactor`
/// (`worker_ice.go:39-42` @v0.84.0), same formula.
pub fn latency_smoothed_noise_factor() -> f64 {
    (LATENCY_EWMA_ALPHA / (2.0 - LATENCY_EWMA_ALPHA)).sqrt()
}

/// One smoothed latency reading of a path — upstream `peer.LatencySample`
/// (`client/internal/peer/status.go`, consumed by
/// `routemanager/client/client.go:682-700` @v0.84.0). `noise` is the
/// uncertainty of `latency_ms` (one standard deviation of the smoothed
/// value), not of a single raw sample.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LatencySample {
    pub latency_ms: f64,
    pub noise: f64,
}

/// EWMA of the selected path's RTT plus the mean absolute deviation around
/// it — upstream `latencySampler` (`worker_ice.go:692-735` @v0.84.0),
/// algorithm copied 1:1 (alpha, noise factor, deviation seed and the
/// path-change reset). The samples come from the same place upstream reads
/// them: the RTT of the STUN binding responses (consent/keepalive) on the
/// SELECTED pair — here the keepalive answer in
/// [`IceSession::on_check_response`], measured on the injected clock.
#[derive(Debug, Default)]
struct LatencySampler {
    smoothed_ms: f64,
    /// Mean absolute deviation of the raw samples around the average — the
    /// same estimator TCP keeps next to its smoothed round trip time.
    deviation_ms: f64,
    /// The path the current average describes: `(local sock index, remote
    /// address, remote port)`. A different path starts over.
    pair: Option<(usize, [u8; 4], u16)>,
    last: Option<LatencySample>,
}

impl LatencySampler {
    /// Fold one raw RTT into the average and return the smoothed reading with
    /// its noise. A zero/absent measurement is ignored (upstream returns an
    /// empty `LatencySample` and the caller drops it).
    fn observe(&mut self, pair: (usize, [u8; 4], u16), rtt_ms: u64) -> LatencySample {
        if rtt_ms == 0 {
            return self.last.unwrap_or_default();
        }
        let rtt = rtt_ms as f64;
        if self.smoothed_ms <= 0.0 || self.pair != Some(pair) {
            self.pair = Some(pair);
            self.smoothed_ms = rtt;
            // a fresh path is described by a single raw sample, exactly when
            // the estimate deserves the least trust: seed the deviation at
            // half the observed value so the reported noise stays
            // conservative; keep a LARGER deviation carried over from the
            // previous path (a link's jitter usually outlives a pair change)
            let seed = rtt / 2.0;
            if self.deviation_ms < seed {
                self.deviation_ms = seed;
            }
            return self.publish();
        }

        // mean absolute deviation around the average, then the average itself
        // (both against the PREVIOUS average, as upstream computes them)
        let delta = (rtt - self.smoothed_ms).abs();
        self.deviation_ms =
            LATENCY_EWMA_ALPHA * delta + (1.0 - LATENCY_EWMA_ALPHA) * self.deviation_ms;
        self.smoothed_ms =
            LATENCY_EWMA_ALPHA * rtt + (1.0 - LATENCY_EWMA_ALPHA) * self.smoothed_ms;

        self.publish()
    }

    fn publish(&mut self) -> LatencySample {
        let sample = LatencySample {
            latency_ms: self.smoothed_ms,
            noise: latency_smoothed_noise_factor() * self.deviation_ms,
        };
        self.last = Some(sample);
        sample
    }
}

// ---------------------------------------------------------------------------
// STUN attributes used by connectivity checks (RFC 5389 §18.2, RFC 8445 §16.3)
// ---------------------------------------------------------------------------

pub const ATTR_USERNAME: u16 = 0x0006;
pub const ATTR_MESSAGE_INTEGRITY: u16 = 0x0008;
pub const ATTR_ERROR_CODE: u16 = 0x0009;
pub const ATTR_PRIORITY: u16 = 0x0024;
pub const ATTR_USE_CANDIDATE: u16 = 0x0025;
pub const ATTR_FINGERPRINT: u16 = 0x8028;
pub const ATTR_ICE_CONTROLLED: u16 = 0x8029;
pub const ATTR_ICE_CONTROLLING: u16 = 0x802A;
/// RFC 5389 §15.5: CRC-32 XOR the ASCII "STUN".
const FINGERPRINT_XOR: u32 = 0x5354_554e;
/// Binding error responses we emit/honor: 401 (bad short-term credential,
/// RFC 5389 §10.1.2) and 487 (role conflict, RFC 8445 §7.2.5.1/§7.3.1.1).
const ERR_UNAUTHORIZED: u16 = 401;
pub const ERR_ROLE_CONFLICT: u16 = 487;

// ---------------------------------------------------------------------------
// N11 packet classification — WG vs STUN on a shared socket (upstream
// client/iface/bind/ice_bind.go demux, pinned commit 791401060d2b)
// ---------------------------------------------------------------------------

/// `wgMsgTypeHandshakeInitiation` — the lowest WireGuard message type
/// (ice_bind.go:25-27).
const WG_MSG_TYPE_MIN: u32 = 1;
/// `wgMsgTypeTransport` — the highest WireGuard message type
/// (ice_bind.go:28-30).
const WG_MSG_TYPE_MAX: u32 = 4;
/// `wgMinMsgSize` — the smallest WG message: an empty-payload transport
/// packet (keepalive), 32 bytes (ice_bind.go:31-33).
pub const WG_MIN_MSG_SIZE: usize = 32;

/// The WireGuard message TYPE of a datagram — `1` initiation / `2` response /
/// `3` cookie reply / `4` transport — or `None` when the datagram is not a
/// WireGuard message at all.
///
/// This is the pre-crypto gate shared by BOTH sides of the shared socket: the
/// bind's demux ([`is_wg_datagram`]) and the WG receive path
/// (`wg_device::handle_udp`, upstream `device/receive.go:130-208`, whose
/// `msgType` switch drops everything else before any peer lookup). The type is
/// a little-endian u32 in the first four bytes, and the datagram must be long
/// enough to hold the smallest WG message (an empty transport = keepalive,
/// [`WG_MIN_MSG_SIZE`]).
pub fn wg_message_type(pkt: &[u8]) -> Option<u32> {
    if pkt.len() < WG_MIN_MSG_SIZE {
        return None;
    }
    let msg_type = u32::from_le_bytes([pkt[0], pkt[1], pkt[2], pkt[3]]);
    (WG_MSG_TYPE_MIN..=WG_MSG_TYPE_MAX)
        .contains(&msg_type)
        .then_some(msg_type)
}

/// Upstream `isWireGuardMsg` (ice_bind.go:403-421): a little-endian u32
/// message type in 1..=4, in a packet long enough to hold any WG message.
/// Deliberately checked BEFORE the STUN classifier: a WG transport packet's
/// receiver index (bytes 4..8) can coincide with the STUN magic cookie, and
/// `stun.IsMessage` looks only at the cookie — the WG-first order is what
/// keeps such a session's data from being misrouted into the STUN handler
/// (ice_bind.go:408-420 comment).
pub fn is_wg_datagram(pkt: &[u8]) -> bool {
    wg_message_type(pkt).is_some()
}

/// pion `stun.IsMessage` shape (ice_bind.go:320 consumes it): at least a
/// STUN header, magic cookie at bytes 4..8, and the top two bits of the
/// first byte clear (RFC 5389 §5 — the method space). A WG packet's first
/// byte is also < 0xC0, which is exactly why [`is_wg_datagram`] must run
/// first.
pub(crate) fn is_stun_message(pkt: &[u8]) -> bool {
    pkt.len() >= HEADER_LEN
        && u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]) == MAGIC_COOKIE
        && (pkt[0] & 0xC0) == 0
}

/// The upstream demux predicate verbatim (`filterOutStunMessages`,
/// ice_bind.go:319: `isWireGuardMsg(pkt) || !stun.IsMessage(pkt)` → hand to
/// WireGuard): true = this datagram belongs to the WG data plane, false = it
/// is STUN and goes to the ICE machinery. The WG-shaped disjunct evaluated
/// FIRST is what keeps a WG receiver index coinciding with the magic cookie
/// from misrouting data into the STUN handler (ice_bind.go:408-420).
pub(crate) fn demux_routes_to_wg(pkt: &[u8]) -> bool {
    is_wg_datagram(pkt) || !is_stun_message(pkt)
}

// ---------------------------------------------------------------------------
// credentials
// ---------------------------------------------------------------------------

/// ICE short-term credentials (RFC 8445 §16): ufrag + pwd, both
/// `ice-char`-only strings carried in the signal payload as `"ufrag:pwd"`
/// (upstream `shared/signal/client/client.go:74-101`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceCredentials {
    pub ufrag: String,
    pub pwd: String,
}

/// `runesAlpha` from upstream (`agent.go:18`) — the alphabet
/// `randutil.GenerateCryptoRandomString` draws from.
const RUNES_ALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

impl IceCredentials {
    /// Upstream `GenerateICECredentials` (`agent.go:114-123`): ufrag 16 and
    /// pwd 32 characters, uniform over `runesAlpha`. Entropy comes from
    /// [`stun::random_transaction_id`] (`/dev/urandom`, fixed path,
    /// fail-closed on I/O errors — no PRNG fallback). Rejection sampling
    /// (accept bytes < 208 = 4×52) keeps the distribution uniform over the
    /// 52-character alphabet.
    pub fn generate() -> Result<Self, ManagementError> {
        let draw = |len: usize| -> Result<String, ManagementError> {
            let mut out = String::with_capacity(len);
            while out.len() < len {
                let txn = stun::random_transaction_id()?;
                for b in txn.0 {
                    if (b as usize) < 208 && out.len() < len {
                        out.push(RUNES_ALPHA[(b % 52) as usize] as char);
                    }
                }
            }
            Ok(out)
        };
        let ufrag = draw(16)?;
        let pwd = draw(32)?;
        Ok(IceCredentials { ufrag, pwd })
    }

    /// RFC 8445 §16 floors (ufrag ≥ 4, pwd ≥ 22; pion's `NewAgent` enforces
    /// the same), RFC 8839 §16 charset (ALPHA/DIGIT/"+"/"/"), local ceiling
    /// 256 (USERNAME/PASSWORD wire budget). A generated credential always
    /// passes; the check exists for REMOTE credentials arriving from the
    /// signal channel and for locally configured ones.
    pub fn validate(&self) -> Result<(), ManagementError> {
        let bad = |what: &str, why: String| {
            ManagementError::Request { status: 0, message: format!("ice-credentials: {what} {why}") }
        };
        for (what, value, min) in [("ufrag", &self.ufrag, 4usize), ("pwd", &self.pwd, 22)] {
            if value.len() < min {
                return Err(bad(what, format!("must be at least {min} characters")));
            }
            if value.len() > 256 {
                return Err(bad(what, "must be at most 256 characters".into()));
            }
            if !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/') {
                return Err(bad(what, "must contain only ice-chars (ALPHA/DIGIT/+//)".into()));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// crypto: SHA-1 (RFC 3174), HMAC-SHA1 (RFC 2104), CRC-32 (IEEE 802.3)
// ---------------------------------------------------------------------------

/// SHA-1 digest (RFC 3174). Self-written — see module docs for the
/// dependency probe outcome (`sha1` crate not in the offline cache).
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// HMAC-SHA1 (RFC 2104): H((K ⊕ opad) ∥ H((K ⊕ ipad) ∥ m)). Keys longer
/// than 64 bytes are hashed first; ICE passwords are ≤ 256 bytes so that
/// path exists but is rarely taken.
fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..20].copy_from_slice(&sha1(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    for b in k.iter() {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let mut outer = Vec::with_capacity(64 + 20);
    for b in k.iter() {
        outer.push(b ^ 0x5c);
    }
    outer.extend_from_slice(&sha1(&inner));
    sha1(&outer)
}

/// CRC-32 (IEEE 802.3, reflected, poly 0xEDB88320) — bitwise, no table
/// (~12 lines; called once per message, performance irrelevant).
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

// ---------------------------------------------------------------------------
// check message codec (build + parse + verify)
// ---------------------------------------------------------------------------

/// Parameters of one outbound connectivity-check Binding Request
/// (RFC 8445 §7.1.2). `username` = `"remote-ufrag:local-ufrag"` (§7.1.2.1),
/// `integrity_key` = the REMOTE peer's password (§7.2.2).
#[derive(Debug, Clone)]
pub struct CheckRequest {
    pub username: String,
    pub priority: u32,
    pub controlling: bool,
    pub tie_breaker: u64,
    pub use_candidate: bool,
    pub integrity_key: String,
}

/// Set the header message-length field (bytes 2..4).
fn set_msg_len(msg: &mut [u8], len: u16) {
    msg[2..4].copy_from_slice(&len.to_be_bytes());
}

fn push_attr(msg: &mut Vec<u8>, typ: u16, value: &[u8]) {
    msg.extend_from_slice(&typ.to_be_bytes());
    msg.extend_from_slice(&(value.len() as u16).to_be_bytes());
    msg.extend_from_slice(value);
    while msg.len() % 4 != 0 {
        msg.push(0); // RFC 5389 §15: 4-byte alignment, zero padding
    }
}

/// Seal a STUN message: header + attrs + MESSAGE-INTEGRITY + FINGERPRINT.
///
/// MI input = message up to (not incl.) the MI attribute, with the header
/// length field pointing at the END of the MESSAGE-INTEGRITY attribute
/// (RFC 5389 §15.4) — WITHOUT the FINGERPRINT length. FINGERPRINT input =
/// message up to (not incl.) FP with the header length field equal to the
/// FULL transmitted message length INCLUDING the FP attribute itself
/// (§15.5), CRC-32 ⊕ 0x5354554e. The TRANSMITTED header length (set last)
/// covers everything. All three "length" rules are pinned byte-exact by
/// the RFC 5769 §2.1/§2.2 vectors (§2.1: transmitted 0x58, HMAC-input
/// 0x50, CRC-input 0x58) — the interop semantics pion/stun implements.
/// `key = None` seals without MI (401 error responses to requests we could
/// not authenticate carry no integrity).
fn seal_message(mtype: u16, txn: TransactionId, attrs: Vec<u8>, key: Option<&str>) -> Vec<u8> {
    let mut msg = Vec::with_capacity(HEADER_LEN + attrs.len() + 32);
    msg.extend_from_slice(&mtype.to_be_bytes());
    msg.extend_from_slice(&0u16.to_be_bytes());
    msg.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    msg.extend_from_slice(&txn.0);
    msg.extend_from_slice(&attrs);

    if let Some(key) = key {
        let mi_off = msg.len();
        // HMAC-input length: up to the END of the MI attribute (no FP term)
        set_msg_len(&mut msg, (mi_off - HEADER_LEN + 24) as u16);
        let mac = hmac_sha1(key.as_bytes(), &msg);
        push_attr(&mut msg, ATTR_MESSAGE_INTEGRITY, &mac);
    }

    let fp_off = msg.len();
    // CRC-input length: the FULL message length (the FP attribute included)
    set_msg_len(&mut msg, (fp_off - HEADER_LEN + 8) as u16);
    let crc = crc32_ieee(&msg) ^ FINGERPRINT_XOR;
    push_attr(&mut msg, ATTR_FINGERPRINT, &crc.to_be_bytes());

    let total = (msg.len() - HEADER_LEN) as u16;
    set_msg_len(&mut msg, total);
    msg
}

/// Build one connectivity-check Binding Request (RFC 8445 §7.1.2).
pub fn build_check_request(req: &CheckRequest, txn: TransactionId) -> Vec<u8> {
    let mut attrs = Vec::with_capacity(64);
    push_attr(&mut attrs, ATTR_USERNAME, req.username.as_bytes());
    push_attr(&mut attrs, ATTR_PRIORITY, &req.priority.to_be_bytes());
    if req.controlling {
        push_attr(&mut attrs, ATTR_ICE_CONTROLLING, &req.tie_breaker.to_be_bytes());
    } else {
        push_attr(&mut attrs, ATTR_ICE_CONTROLLED, &req.tie_breaker.to_be_bytes());
    }
    if req.use_candidate {
        push_attr(&mut attrs, ATTR_USE_CANDIDATE, &[]);
    }
    seal_message(BINDING_REQUEST, txn, attrs, Some(&req.integrity_key))
}

/// Binding Success Response for a validated check: XOR-MAPPED-ADDRESS = the
/// request's source transport address (RFC 8445 §7.3.1.2), MESSAGE-INTEGRITY
/// keyed with the responder's OWN password (which is the requester's REMOTE
/// password), FINGERPRINT last.
pub fn build_success_response(txn: TransactionId, src: ([u8; 4], u16), integrity_key: &str) -> Vec<u8> {
    let (addr, port) = src;
    let mut val = Vec::with_capacity(8);
    val.push(0x00);
    val.push(0x01); // IPv4
    val.extend_from_slice(&(port ^ (MAGIC_COOKIE >> 16) as u16).to_be_bytes());
    for (i, b) in addr.iter().enumerate() {
        val.push(b ^ (MAGIC_COOKIE >> (24 - 8 * i)) as u8);
    }
    let mut attrs = Vec::with_capacity(16);
    push_attr(&mut attrs, stun::ATTR_XOR_MAPPED, &val);
    seal_message(BINDING_SUCCESS, txn, attrs, Some(integrity_key))
}

/// Binding Error Response. `key = Some(pwd)` for 487 (sent after the
/// USERNAME matched, so the peer can authenticate it); `None` for 401
/// (the request was never authenticated — no integrity on purpose).
pub fn build_error_response(txn: TransactionId, code: u16, key: Option<&str>) -> Vec<u8> {
    let class = (code / 100) as u8;
    let number = (code % 100) as u8;
    let mut attrs = Vec::with_capacity(8);
    push_attr(&mut attrs, ATTR_ERROR_CODE, &[0x00, 0x00, class & 0x07, number]);
    seal_message(BINDING_ERROR, txn, attrs, key)
}

/// One parsed STUN message relevant to connectivity checks. Offset fields
/// are private — verification goes through [`verify_message_integrity`] /
/// [`verify_fingerprint`], which re-derive the exact RFC 5389 §15.4/§15.5
/// input ranges from them.
#[derive(Debug, Clone)]
pub struct ParsedStun {
    pub msg_type: u16,
    pub txn: TransactionId,
    pub username: Option<String>,
    pub priority: Option<u32>,
    pub controlling: Option<u64>,
    pub controlled: Option<u64>,
    pub use_candidate: bool,
    pub error_code: Option<u16>,
    pub xor_mapped: Option<([u8; 4], u16)>,
    mi_off: Option<usize>,
    mi_value: Option<[u8; 20]>,
    fp_off: Option<usize>,
    fp_value: Option<u32>,
}

/// Parse one datagram (RFC 5389 §5/§15 walk). Header sanity (length ≥ 20,
/// magic cookie, declared length within the datagram) and bounds-checked
/// attribute walk; unknown attributes are skipped. Parse success does NOT
/// imply authenticity — that is what MI/FP verification decide.
///
/// RFC 5389 §15.4/§15.5 ordering is enforced: MESSAGE-INTEGRITY is the last
/// attribute before FINGERPRINT, and its HMAC input ends at MI while FP's
/// CRC input ends at FP. Attributes after the first MI are therefore NOT
/// authenticated, so honoring them would let an appended attribute override
/// an authenticated USERNAME / PRIORITY / role / USE-CANDIDATE (an earlier
/// last-wins walk did exactly that). After MI every attribute is skipped —
/// bounds still checked, length still padded — except the first well-formed
/// FINGERPRINT, at which the walk stops: a trailer past FP (the official ice
/// v4 candidate-pair id 0x8100) and duplicate attributes are never parsed.
pub fn parse_stun(msg: &[u8]) -> Result<ParsedStun, ManagementError> {
    let bad = |tok: &'static str| ManagementError::Parse(format!("stun-check:{tok}"));
    if msg.len() < HEADER_LEN {
        return Err(bad("short-header"));
    }
    let mtype = u16::from_be_bytes([msg[0], msg[1]]);
    let mlen = u16::from_be_bytes([msg[2], msg[3]]) as usize;
    if msg.len() < HEADER_LEN + mlen {
        return Err(bad("truncated"));
    }
    if u32::from_be_bytes([msg[4], msg[5], msg[6], msg[7]]) != MAGIC_COOKIE {
        return Err(bad("bad-magic"));
    }
    let mut txn = [0u8; 12];
    txn.copy_from_slice(&msg[8..20]);
    let txn = TransactionId(txn);

    let mut p = ParsedStun {
        msg_type: mtype,
        txn,
        username: None,
        priority: None,
        controlling: None,
        controlled: None,
        use_candidate: false,
        error_code: None,
        xor_mapped: None,
        mi_off: None,
        mi_value: None,
        fp_off: None,
        fp_value: None,
    };
    let body = &msg[HEADER_LEN..HEADER_LEN + mlen];
    let mut off = 0usize;
    // MESSAGE-INTEGRITY ends the authenticated range (§15.4): once it has
    // been seen, only the first well-formed FINGERPRINT is still accepted
    // (§15.5) and the walk stops there. Everything after MI is outside the
    // HMAC and everything after FP is outside the CRC, so parsing it would
    // only allow an appended attribute to override authenticated values.
    let mut after_mi = false;
    while off + 4 <= body.len() {
        let atype = u16::from_be_bytes([body[off], body[off + 1]]);
        let alen = u16::from_be_bytes([body[off + 2], body[off + 3]]) as usize;
        off += 4;
        if off + alen > body.len() {
            return Err(bad("attr-overrun"));
        }
        let val = &body[off..off + alen];
        if after_mi {
            if atype == ATTR_FINGERPRINT && alen == 4 {
                p.fp_off = Some(HEADER_LEN + off - 4);
                p.fp_value = Some(u32::from_be_bytes([val[0], val[1], val[2], val[3]]));
                break;
            }
        } else {
            match atype {
                ATTR_USERNAME => {
                    p.username = Some(String::from_utf8_lossy(val).trim_end_matches('\0').to_string());
                }
                ATTR_PRIORITY if alen == 4 => {
                    p.priority = Some(u32::from_be_bytes([val[0], val[1], val[2], val[3]]));
                }
                ATTR_ICE_CONTROLLING if alen == 8 => {
                    p.controlling = Some(u64::from_be_bytes([
                        val[0], val[1], val[2], val[3], val[4], val[5], val[6], val[7],
                    ]));
                }
                ATTR_ICE_CONTROLLED if alen == 8 => {
                    p.controlled = Some(u64::from_be_bytes([
                        val[0], val[1], val[2], val[3], val[4], val[5], val[6], val[7],
                    ]));
                }
                ATTR_USE_CANDIDATE => p.use_candidate = true,
                ATTR_ERROR_CODE if alen >= 4 => {
                    let class = (val[2] & 0x07) as u16;
                    p.error_code = Some(class * 100 + val[3] as u16);
                }
                stun::ATTR_XOR_MAPPED => p.xor_mapped = decode_address(val, true),
                ATTR_MESSAGE_INTEGRITY if alen == 20 => {
                    let mut mac = [0u8; 20];
                    mac.copy_from_slice(val);
                    p.mi_off = Some(HEADER_LEN + off - 4); // start of the MI attribute
                    p.mi_value = Some(mac);
                    after_mi = true;
                }
                ATTR_FINGERPRINT if alen == 4 => {
                    p.fp_off = Some(HEADER_LEN + off - 4);
                    p.fp_value = Some(u32::from_be_bytes([val[0], val[1], val[2], val[3]]));
                }
                _ => {} // SOFTWARE, unknown comprehension-optional, ...
            }
        }
        off += (alen + 3) & !3;
    }
    Ok(p)
}

/// MESSAGE-INTEGRITY verification (RFC 5389 §15.4): HMAC-SHA1 over the
/// message up to the MI attribute, header length field pointing at the END
/// of the MI attribute (NO FINGERPRINT term — the RFC 5769 §2.1 vector
/// transmits length 0x58 but HMACs over 0x50), key = `password`. False
/// when MI is absent, malformed, or wrong.
pub fn verify_message_integrity(msg: &[u8], parsed: &ParsedStun, password: &str) -> bool {
    let (Some(off), Some(want)) = (parsed.mi_off, parsed.mi_value) else {
        return false;
    };
    if off > msg.len() {
        return false;
    }
    let mut input = msg[..off].to_vec();
    let fake_len = (input.len() - HEADER_LEN + 24) as u16;
    set_msg_len(&mut input, fake_len);
    hmac_sha1(password.as_bytes(), &input) == want
}

/// FINGERPRINT verification (RFC 5389 §15.5): CRC-32 over the message up to
/// the FP attribute with the header length field pointing at the END of the
/// FINGERPRINT attribute — i.e. the STUN message length, EXCLUSIVE of any
/// bytes transmitted after FINGERPRINT (the official ice v4 candidate-pair id
/// trailer, `candidatepair.go`). Pinned by RFC 5769 §2.1/§2.2 (CRC-input
/// lengths 0x58/0x3c — the transmitted lengths, which end at FP when FP is
/// last), ⊕ "STUN". False when FP is absent or wrong.
pub fn verify_fingerprint(msg: &[u8], parsed: &ParsedStun) -> bool {
    let (Some(off), Some(want)) = (parsed.fp_off, parsed.fp_value) else {
        return false;
    };
    if off > msg.len() {
        return false;
    }
    let mut input = msg[..off].to_vec();
    let full_len = (off + 8 - HEADER_LEN) as u16;
    set_msg_len(&mut input, full_len);
    crc32_ieee(&input) ^ FINGERPRINT_XOR == want
}

// ---------------------------------------------------------------------------
// pair state machine (RFC 8445 §6.1.2.6/§8.1.2)
// ---------------------------------------------------------------------------

/// RFC 8445 §6.1.2.6 pair states. `Frozen` = formed while the check list is
/// not Running, i.e. before [`IceSession::start`] (single component / single
/// check list — the multi-list thaw of §6.1.1 never applies to this protocol
/// path); a pair formed after `start()` is born `Waiting`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairState {
    Frozen,
    Waiting,
    InProgress,
    Succeeded,
    Failed,
}

impl PairState {
    pub fn as_str(&self) -> &'static str {
        match self {
            PairState::Frozen => "frozen",
            PairState::Waiting => "waiting",
            PairState::InProgress => "in-progress",
            PairState::Succeeded => "succeeded",
            PairState::Failed => "failed",
        }
    }
}

/// Session events, drained by the owner via [`IceSession::take_events`].
#[derive(Debug, Clone, PartialEq)]
pub enum IceEvent {
    /// A local candidate got its protected socket bound and is ready to
    /// trickle out via the signal channel.
    LocalCandidateReady(Candidate),
    /// One of OUR connectivity checks got a valid, integrity-verified
    /// success response.
    CheckSucceeded { local: Candidate, remote: Candidate, rtt_ms: u64 },
    /// Regular nomination concluded: this pair is THE selected pair.
    SelectedPair { local: Candidate, remote: Candidate, rtt_ms: u64 },
    /// No valid inbound STUN for `DISCONNECTED_TIMEOUT_MS` (upstream
    /// Disconnected).
    Disconnected,
    /// All pairs failed, or the disconnected state persisted through
    /// `FAILED_TIMEOUT_MS` (upstream Failed).
    Failed(String),
    /// [`IceSession::stop`] ran; sockets closed.
    Closed,
}

/// Snapshot of one pair for tests/diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct PairSnapshot {
    pub local: Candidate,
    pub remote: Candidate,
    pub state: PairState,
    pub nominated: bool,
}

/// Where a local candidate's datagrams go. Official-alignment stage 2 (§2.7):
/// the ICE plane uses ONE protected socket for every peer
/// ([`crate::ice_mux::IceMux`]), so the normal case is [`LocalSockKind::Shared`]
/// and the session owns NO fd — dropping a session must never close the mux.
/// [`LocalSockKind::Owned`] is the session's own dup, still used by the unit
/// tests and the host harness (the per-interface gather hand-over that used to
/// adopt an already-bound socket is gone with stage 4).
#[derive(Debug)]
enum LocalSockKind {
    /// The session's OWN protected dup socket.
    Owned { fd: sys::c_int },
    /// The SHARED mux socket: borrowed, never closed here.
    Shared,
}

struct LocalSock {
    cand: Candidate,
    kind: LocalSockKind,
}

impl LocalSock {
    /// The fd this candidate sends/receives on, when the session owns one.
    /// `None` = shared (the mux owns it) — the fd comes from
    /// [`IceSession::mux`] instead.
    fn owned_fd(&self) -> Option<sys::c_int> {
        match self.kind {
            LocalSockKind::Owned { fd } => Some(fd),
            LocalSockKind::Shared => None,
        }
    }
}

/// Monotonic session ids (only ever used as mux registry keys).
static NEXT_SESSION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Aggregate receive budget of ONE [`IceSession::run_once`] — datagrams read
/// across ALL of this session's local sockets, not per socket. The previous
/// shape drained 8 per socket per pump, so a session with several candidate
/// sockets multiplied the read cap and a 100 ms pump capped the selected
/// direction at ~80 pps (≈0.8 Mbps at the default 1280 MTU). STUN checks/keepalives ride
/// the same budget and are never dropped by it; anything left unread stays in
/// the kernel socket buffer and is served by the next pump (bounded memory
/// either way). Stage 4 dropped the old clamp against the retired per-session
/// data queue — non-STUN read on an OWNED socket is dropped and counted now,
/// not queued.
const RECV_BUDGET_PER_RUN: usize = 64;

struct Pair {
    local: usize,
    remote: usize,
    state: PairState,
    priority: u64,
    nominated: bool,
    txn: Option<TransactionId>,
    attempts: u8,
    first_send_ms: u64,
    last_send_ms: u64,
}

impl Pair {
    fn key(&self, _locals: &[LocalSock], remotes: &[Candidate]) -> (usize, [u8; 4], u16) {
        let addr = parse_ipv4(&remotes[self.remote].address).unwrap_or([0, 0, 0, 0]);
        (self.local, addr, remotes[self.remote].port)
    }
}

/// ICE session: local candidates (each owning one protected dup socket),
/// remote candidates (trickled from the signal channel), the check list,
/// nomination and timers. Explicit pump design: every interaction goes
/// through [`IceSession::run_once(now_ms)`] with an INJECTED clock; the
/// module never reads the wall clock.
pub struct IceSession {
    /// Process-unique session id: the key this session is registered under in
    /// the shared [`crate::ice_mux::IceMux`] (upstream: the agent's ufrag-keyed
    /// `udpMuxedConn`).
    id: u64,
    /// The shared mux, once this session has a mux-backed local candidate.
    /// `None` = the session owns its sockets ([`LocalSockKind::Owned`]).
    mux: Option<Arc<crate::ice_mux::IceMux>>,
    local: IceCredentials,
    remote: Option<IceCredentials>,
    controlling: bool,
    tie_breaker: u64,
    /// N2 v4.1 P7: the peer this session belongs to, as its 8-char public-key
    /// short prefix (`unknown` until the orchestrator names it). It only labels
    /// outer-source receipt lines — never a protocol decision.
    peer_label: String,
    local_socks: Vec<LocalSock>,
    remote_cands: Vec<Candidate>,
    pairs: Vec<Pair>,
    events: VecDeque<IceEvent>,
    started: bool,
    stopped: bool,
    /// Selected pair identity: (local sock index, remote addr, port).
    selected: Option<(usize, [u8; 4], u16)>,
    last_inbound_ms: Option<u64>,
    last_keepalive_ms: u64,
    keepalives: Vec<(TransactionId, u64)>,
    /// ③a: smoothed RTT of the SELECTED path, folded from the keepalive
    /// answers (upstream `WorkerICE.sampleLatency`, `worker_ice.go:576-612`
    /// @v0.84.0). Read-only for consumers via
    /// [`IceSession::latency_sample`]; HA route selection ranks peers by it.
    latency: LatencySampler,
    emitted_disconnected: bool,
    emitted_failed: bool,
    /// Injected-clock instant this session entered Checking (the first pump
    /// after [`IceSession::start`]). pion starts its `Checking` budget the same
    /// way (`agent.go:378-387`: `checkingDuration = time.Now()` on the first
    /// task-loop pass that finds the agent in `Checking`).
    checking_since_ms: Option<u64>,
    /// Datagrams dropped on an OWNED socket because a non-STUN (WG) datagram has
    /// no per-session consumer any more (official-alignment stage 4: the WG data
    /// plane is fed by the mux's sink, never through this session). Counted,
    /// never silent.
    data_dropped: u64,
    /// Rotating start index of the per-run socket scan ([`IceSession::pump_recv`]):
    /// after a socket consumes the whole run budget the next run starts at the
    /// FOLLOWING socket, so one flooded socket cannot own the budget and the
    /// other local sockets still progress (fair multi-socket servicing without
    /// a thread or a scheduler).
    recv_cursor: usize,
    /// §5 observability counters (one line per 10 s via the orchestrator's
    /// health summary): outbound checks actually handed to sendto, checks
    /// that got a valid matched success response, inbound Binding Requests
    /// seen (any auth outcome), inbound requests that passed the MI gate.
    checks_sent: u64,
    checks_matched: u64,
    inbound_reqs: u64,
    inbound_ok: u64,
    /// Per-source rate limiting of the inbound-request log line (§5 item 2):
    /// first request from each source is logged, then every 32nd — a healthy
    /// peer's check stream must not flood the log.
    inbound_log: std::collections::HashMap<([u8; 4], u16), u32>,
    /// Log-volume reduction: success counters for the open 10 s `N5d_ICE|agg`
    /// window, plus timeout / rejected-inbound counters.
    check_agg: CheckAggWindow,
    /// First timeout after >=60 s of peer silence was already kept per event
    /// (reset when peer activity resumes).
    silent_timeout_logged: bool,
    /// Set by the orchestrator on a peer state change; timeouts in that pass
    /// are kept per event.
    peer_state_changed: bool,
}

/// Per-peer 10 s counter window for the successful `N5d_ICE` traffic
/// (LOG-VOLUME §5). The first counted event opens the window; `flush` emits
/// one aggregate line once `CHECK_AGG_WINDOW_MS` has elapsed and clears the
/// counters (the next event opens a fresh window).
#[derive(Debug, Default)]
struct CheckAggWindow {
    start_ms: Option<u64>,
    tx: u64,
    rx: u64,
    rx_req: u64,
    timeout: u64,
    rx_req_reject: u64,
}

impl CheckAggWindow {
    fn touch(&mut self, now_ms: u64) {
        if self.start_ms.is_none() {
            self.start_ms = Some(now_ms);
        }
    }

    fn record_tx(&mut self, now_ms: u64) {
        self.touch(now_ms);
        self.tx += 1;
    }

    fn record_rx(&mut self, now_ms: u64) {
        self.touch(now_ms);
        self.rx += 1;
    }

    fn record_rx_req(&mut self, now_ms: u64) {
        self.touch(now_ms);
        self.rx_req += 1;
    }

    fn record_timeout(&mut self, now_ms: u64) {
        self.touch(now_ms);
        self.timeout += 1;
    }

    fn record_rx_req_reject(&mut self, now_ms: u64) {
        self.touch(now_ms);
        self.rx_req_reject += 1;
    }

    fn flush(&mut self, now_ms: u64, peer: &str) -> Option<String> {
        let start = self.start_ms?;
        if now_ms.saturating_sub(start) < CHECK_AGG_WINDOW_MS {
            return None;
        }
        if self.tx + self.rx + self.rx_req + self.timeout + self.rx_req_reject == 0 {
            self.start_ms = None;
            return None;
        }
        let line = format!(
            "N5d_ICE|agg|peer={peer}|window_ms={}|check_tx={}|check_rx={}|check_rx_req={}|check_timeout={}|rx_req_reject={}",
            now_ms.saturating_sub(start),
            self.tx,
            self.rx,
            self.rx_req,
            self.timeout,
            self.rx_req_reject,
        );
        self.start_ms = None;
        self.tx = 0;
        self.rx = 0;
        self.rx_req = 0;
        self.timeout = 0;
        self.rx_req_reject = 0;
        Some(line)
    }
}

/// §5 observability counters snapshot ([`IceSession::health`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IceHealth {
    pub checks_sent: u64,
    pub checks_matched: u64,
    pub inbound_reqs: u64,
    pub inbound_ok: u64,
}

impl IceSession {
    /// New session. `tie_breaker = None` draws 64 bits of entropy (the
    /// first 8 bytes of a `/dev/urandom` transaction draw, fail-closed);
    /// tests pass a fixed value for determinism. Credentials are validated
    /// eagerly (RFC 8445 §16 floors) so a session object is always
    /// wire-legal.
    pub fn new(
        local: IceCredentials,
        controlling: bool,
        tie_breaker: Option<u64>,
    ) -> Result<Self, ManagementError> {
        local.validate()?;
        let tb = match tie_breaker {
            Some(tb) => tb,
            None => {
                let txn = stun::random_transaction_id()?;
                let mut b = [0u8; 8];
                b.copy_from_slice(&txn.0[..8]);
                u64::from_be_bytes(b)
            }
        };
        Ok(IceSession {
            id: NEXT_SESSION_ID.fetch_add(1, std::sync::atomic::Ordering::AcqRel),
            mux: None,
            local,
            remote: None,
            controlling,
            tie_breaker: tb,
            peer_label: "unknown".to_string(),
            local_socks: Vec::new(),
            remote_cands: Vec::new(),
            pairs: Vec::new(),
            events: VecDeque::new(),
            started: false,
            stopped: false,
            selected: None,
            last_inbound_ms: None,
            last_keepalive_ms: 0,
            keepalives: Vec::new(),
            latency: LatencySampler::default(),
            emitted_disconnected: false,
            emitted_failed: false,
            checking_since_ms: None,
            data_dropped: 0,
            recv_cursor: 0,
            checks_sent: 0,
            checks_matched: 0,
            inbound_reqs: 0,
            inbound_ok: 0,
            inbound_log: std::collections::HashMap::new(),
            check_agg: CheckAggWindow::default(),
            silent_timeout_logged: false,
            peer_state_changed: false,
        })
    }

    /// The orchestrator reports a peer state transition so timeouts in this
    /// pass are kept per event (the flag is cleared at the end of `run_once`).
    pub(crate) fn note_peer_state_change(&mut self) {
        self.peer_state_changed = true;
    }

    /// Any valid inbound STUN packet proves the peer is not silent: record
    /// the instant and allow the next long-silence timeout to be kept.
    fn touch_inbound(&mut self, now: u64) {
        self.last_inbound_ms = Some(now);
        self.silent_timeout_logged = false;
    }

    /// Set the REMOTE credentials carried in the offer/answer
    /// (`"ufrag:pwd"`, `shared/signal/client/client.go:74-101`). Validated
    /// (RFC 8445 §16) — a bad remote credential fails here, not mid-check.
    pub fn set_remote_credentials(&mut self, remote: IceCredentials) -> Result<(), ManagementError> {
        remote.validate()?;
        self.remote = Some(remote);
        Ok(())
    }

    /// N2 v4.1 P7: name the peer that owns this session for the outer-source
    /// receipt (`peer=`). Purely a log label — no protocol decision reads it.
    /// With a mux attached the label lives on the mux side too (the mux, not the
    /// session, reads the socket), so the registration is refreshed.
    pub fn set_peer_label(&mut self, label: &str) {
        self.peer_label = label.to_string();
        if let Some(mux) = self.mux.as_ref() {
            mux.register_session(self.id, &self.local.ufrag, &self.peer_label);
        }
    }

    /// Add a local candidate and give it its long-lived check socket: a
    /// FRESH protected fd is taken from `socks`, dup'd, non-blocked and
    /// bound to the candidate's address (`port 0` → the ephemeral port from
    /// `getsockname` REWRITES the candidate, so shell-supplied candidates
    /// may leave the port to the kernel). Fail-closed at every step — no
    /// socket, no candidate, no event. Emits
    /// [`IceEvent::LocalCandidateReady`] with the FINAL candidate.
    pub fn add_local_candidate(
        &mut self,
        cand: Candidate,
        socks: &dyn UdpSocketSource,
    ) -> Result<Candidate, ManagementError> {
        self.add_local_candidate_on(cand, false, socks)
    }

    /// HOST-ONLY (N12a) fixed-port variant: the check socket binds
    /// `0.0.0.0:<cand.port>` (wildcard) while the candidate KEEPS its
    /// interface address for signaling. The port-mapped interop topology
    /// (docs/self-hosted-interop-plan.md §端口映射) forwards an external
    /// `ip:port` to the peer's mapped local address — which socket address
    /// the forwarded datagram carries is not knowable in advance, so the
    /// wildcard bind is what makes a fixed port reachable at all (upstream
    /// does the same: ONE `0.0.0.0:NET_PORT` shared ICE/WG socket,
    /// `client/iface/bind/ice_bind.go`). Everything else — protected fd
    /// source, dup-only consumption, fail-closed steps, getsockname port
    /// pinning — is identical to [`IceSession::add_local_candidate`].
    pub fn add_local_candidate_fixed_port(
        &mut self,
        cand: Candidate,
        socks: &dyn UdpSocketSource,
    ) -> Result<Candidate, ManagementError> {
        self.add_local_candidate_on(cand, true, socks)
    }

    /// Shared body: `wildcard_bind = false` binds the candidate's own
    /// address (default path, unchanged), `true` binds `0.0.0.0`.
    fn add_local_candidate_on(
        &mut self,
        mut cand: Candidate,
        wildcard_bind: bool,
        socks: &dyn UdpSocketSource,
    ) -> Result<Candidate, ManagementError> {
        if self.stopped {
            return Err(ManagementError::Request { status: 0, message: "ice:session-closed".into() });
        }
        let addr = parse_ipv4(&cand.address).ok_or_else(|| {
            ManagementError::Parse(format!("ice:local-candidate-not-ipv4 '{}'", cand.address))
        })?;
        let dup = socks.take_owned().map_err(seam_to_management)?.into_raw_fd();
        let cleanup = |fd: sys::c_int| unsafe { sys::close(fd) };
        if let Err(e) = set_nonblock(dup) {
            cleanup(dup);
            return Err(seam_to_management(e));
        }
        let bind_addr = if wildcard_bind { [0, 0, 0, 0] } else { addr };
        // Fixed-port mode (N12a host tuning) feeds an ALREADY-BOUND shared
        // socket: dup() shares the socket object, so the copy handed to us IS
        // the feeder's socket — binding it again fails with EADDRINUSE and
        // wedges the port for the rest of the process (device-validation run
        // 5: after one teardown every retry reported
        // "ice-bind-failed (errno=98)" while the feeder's original fd kept the
        // port bound). Upstream ships ONE `0.0.0.0:NET_PORT` shared socket
        // (client/iface/bind/ice_bind.go), so reuse is the intended shape.
        let already_bound = {
            let mut probe = sys::sockaddr_in::new([0, 0, 0, 0], 0);
            let mut probe_len = core::mem::size_of::<sys::sockaddr_in>() as u32;
            let rc = unsafe { sys::getsockname(dup, &mut probe, &mut probe_len) };
            rc == 0 && u16::from_be(probe.sin_port) != 0
        };
        if !already_bound {
            let local = sys::sockaddr_in::new(bind_addr, cand.port);
            if unsafe { sys::bind(dup, &local, core::mem::size_of::<sys::sockaddr_in>() as u32) }
                == -1
            {
                let e = sys::errno();
                cleanup(dup);
                return Err(ManagementError::Network(format!("ice-bind-failed (errno={e})")));
            }
        }
        let mut name_addr = sys::sockaddr_in::new([0, 0, 0, 0], 0);
        let mut name_len = core::mem::size_of::<sys::sockaddr_in>() as u32;
        if unsafe { sys::getsockname(dup, &mut name_addr, &mut name_len) } == -1 {
            cleanup(dup);
            return Err(ManagementError::Network("ice-getsockname-failed".into()));
        }
        let bound_port = u16::from_be(name_addr.sin_port);
        if cand.port == 0 {
            cand.port = bound_port;
        } else if cand.port != bound_port {
            cleanup(dup);
            return Err(ManagementError::Network("ice-bind-port-mismatch".into()));
        }
        self.local_socks.push(LocalSock { cand: cand.clone(), kind: LocalSockKind::Owned { fd: dup } });
        self.rebuild_pairs();
        self.events.push_back(IceEvent::LocalCandidateReady(cand.clone()));
        Ok(cand)
    }

    /// Adopt a local candidate that sends and receives on the SHARED mux socket
    /// (official-alignment audit §2.7 stage 2): the candidate is `interface
    /// address × mux port`, no socket is taken, and the session keeps no fd of
    /// its own — upstream `gatherCandidatesLocalUDPMux` + `GetConn(a.localUfrag,
    /// udpAddr, c.ID())` (pion fork `gather.go:331-405`). The mux is registered
    /// for this session's ufrag on the first mux candidate, so inbound Binding
    /// Requests route here by USERNAME (`udpmux/mux.go:455-468`).
    ///
    /// Fail-closed: a candidate whose port is not the mux port is refused
    /// ([`ManagementError::Network`]) instead of being advertised dead.
    pub fn add_local_candidate_mux(
        &mut self,
        mut cand: Candidate,
        mux: Arc<crate::ice_mux::IceMux>,
    ) -> Result<Candidate, ManagementError> {
        if self.stopped {
            return Err(ManagementError::Request { status: 0, message: "ice:session-closed".into() });
        }
        if parse_ipv4(&cand.address).is_none() {
            return Err(ManagementError::Parse(format!(
                "ice:local-candidate-not-ipv4 '{}'",
                cand.address
            )));
        }
        let port = mux.local_port();
        if cand.port == 0 {
            cand.port = port;
        } else if cand.port != port {
            return Err(ManagementError::Network("ice-mux-candidate-port-mismatch".into()));
        }
        if self.mux.is_none() {
            mux.register_session(self.id, &self.local.ufrag, &self.peer_label);
            self.mux = Some(mux);
        } else if let Some(existing) = self.mux.as_ref() {
            if !Arc::ptr_eq(existing, &mux) {
                return Err(ManagementError::Network("ice-mux-replaced".into()));
            }
        }
        self.local_socks.push(LocalSock { cand: cand.clone(), kind: LocalSockKind::Shared });
        self.rebuild_pairs();
        self.events.push_back(IceEvent::LocalCandidateReady(cand.clone()));
        Ok(cand)
    }

    /// The mux this session's shared candidates use (`None` = it owns its
    /// sockets). The orchestrator uses the identity to notice a replaced mux.
    pub fn mux_ptr(&self) -> Option<*const crate::ice_mux::IceMux> {
        self.mux.as_ref().map(Arc::as_ptr)
    }

    /// Add a remote candidate from a signal `CANDIDATE` payload
    /// (`Body.payload` = `candidate.Marshal()`; the caller unmarshals via
    /// [`Candidate::unmarshal`]). RELAY candidates are skipped (no TURN
    /// client this increment — an unpaired relay candidate would fake
    /// coverage). Duplicates by address:port are skipped (a host and its
    /// srflx share the mapping on loopback; RFC 8445 §6.1.2.4 dedups by
    /// address pair).
    pub fn add_remote_candidate(&mut self, cand: Candidate) {
        if self.stopped || cand.typ == CandidateType::Relay {
            return;
        }
        if cand.transport != "udp" || cand.component != 1 {
            return; // UDP4 component-1 checks only (upstream NetworkTypes, agent.go:53)
        }
        if parse_ipv4(&cand.address).is_none() {
            return; // IPv6 candidate — UDP4-only increment
        }
        let key = (cand.address.clone(), cand.port);
        if self.remote_cands.iter().any(|c| (c.address.clone(), c.port) == key) {
            return;
        }
        self.remote_cands.push(cand);
        self.rebuild_pairs();
    }

    /// Form/re-form the check list: cartesian local × remote (component 1,
    /// udp), dedup by remote address, pair priority per RFC 8445 §6.1.2.3,
    /// sorted descending. Existing pair state survives re-forms (role
    /// switches, late prflx candidates). The G/D operands swap with the
    /// role, which is exactly what re-sorting after a role conflict does.
    ///
    /// Initial state follows the check list's own state: a pair formed while
    /// the list is Running (`started`) is born `Waiting` — RFC 8445 §6.1.2.6
    /// freezes a pair only while the checklist is not Running, and the
    /// candidate trickled after `start()` must be probed exactly like the
    /// ones already in the list. `start()` is the single thaw for the pairs
    /// formed before it.
    fn rebuild_pairs(&mut self) {
        let formed_state = if self.started { PairState::Waiting } else { PairState::Frozen };
        let mut remotes: Vec<(usize, u32)> =
            self.remote_cands.iter().enumerate().map(|(i, c)| (i, c.priority)).collect();
        remotes.sort_by(|a, b| b.1.cmp(&a.1)); // high-priority remote first wins dedup

        let mut next: Vec<Pair> = Vec::new();
        for (li, _l) in self.local_socks.iter().enumerate() {
            let mut seen_addr: Vec<([u8; 4], u16)> = Vec::new();
            for (ri, prio) in remotes.iter() {
                let rc = &self.remote_cands[*ri];
                let Some(addr) = parse_ipv4(&rc.address) else { continue };
                if seen_addr.contains(&(addr, rc.port)) {
                    continue;
                }
                seen_addr.push((addr, rc.port));
                let lp = self.local_socks[li].cand.priority as u64;
                let rp = *prio as u64;
                let (g, d) = if self.controlling { (lp, rp) } else { (rp, lp) };
                let priority = (g.min(d) << 32) + 2 * g.max(d) + u64::from(g > d);
                next.push(Pair {
                    local: li,
                    remote: *ri,
                    state: formed_state,
                    priority,
                    nominated: false,
                    txn: None,
                    attempts: 0,
                    first_send_ms: 0,
                    last_send_ms: 0,
                });
            }
        }
        // carry over state from the previous list
        for old in self.pairs.drain(..) {
            let key = old.key(&self.local_socks, &self.remote_cands);
            if let Some(p) = next.iter_mut().find(|p| p.key(&self.local_socks, &self.remote_cands) == key) {
                p.state = old.state;
                p.nominated = old.nominated;
                p.txn = old.txn;
                p.attempts = old.attempts;
                p.first_send_ms = old.first_send_ms;
                p.last_send_ms = old.last_send_ms;
            }
        }
        next.sort_by(|a, b| b.priority.cmp(&a.priority));
        self.pairs = next;
    }

    /// Start connectivity checks. Requires remote credentials and at least one
    /// local candidate with a socket; a remote candidate and a pair are NOT
    /// required — upstream's agent enters `Checking` unconditionally as soon as
    /// `Dial`/`Accept` runs (`agent.go:328-351` `updateConnectionState(ConnectionStateChecking)`
    /// immediately after `SetRemoteCredentials`), even with an empty checklist
    /// ("Failed to ping without candidate pairs", `agent.go:480-483`); a
    /// candidate trickled afterwards forms a pair that is born Running and is
    /// probed (`rebuild_pairs`), all inside the same 12 s Checking budget. Thaws
    /// all pairs Frozen → Waiting (single check list).
    pub fn start(&mut self) -> Result<(), ManagementError> {
        if self.stopped {
            return Err(ManagementError::Request { status: 0, message: "ice:session-closed".into() });
        }
        if self.remote.is_none() {
            return Err(ManagementError::Request { status: 0, message: "ice:no-remote-credentials".into() });
        }
        if self.local_socks.is_empty() {
            return Err(ManagementError::Request { status: 0, message: "ice:no-local-candidates".into() });
        }
        for p in self.pairs.iter_mut() {
            if p.state == PairState::Frozen {
                p.state = PairState::Waiting;
            }
        }
        self.started = true;
        Ok(())
    }

    /// This session's EARLIEST pending timer, on the injected clock — the
    /// session half of the orchestrator's [`crate::peer_conn::
    /// PeerIceOrchestrator::next_deadline_ms`], i.e. the event-driven pump's
    /// wait bound (the pump no longer ticks at a fixed 10 ms).
    ///
    /// Every arm mirrors exactly one branch of [`IceSession::run_once`]; **no
    /// timer is added, none is changed**:
    ///
    /// - `pump_checks` retransmission: for every `InProgress` pair with a live
    ///   transaction, `last_send_ms + CHECK_RTO_MS` (pion's `contact()`
    ///   cadence, `agent.go:405-425`);
    /// - `pump_checks`'s Waiting sweep runs UNCONDITIONALLY every pass, so a
    ///   pair that is still `Waiting` (born after the sweep by a trickled
    ///   candidate / prflx in this same pass) means work is due NOW — the
    ///   returned instant is then `now_ms`;
    /// - the nomination branch (controlling, no selected pair, a `Succeeded`
    ///   pair not yet nominated and no nomination in flight) also runs every
    ///   pass: a nomination whose send FAILED leaves no RTO (the pair is not
    ///   `InProgress`), so the "due now" answer is what keeps its retry at the
    ///   old 10 ms cadence instead of pushing it to the next coarse deadline;
    /// - `pump_keepalive`: `last_keepalive_ms + KEEPALIVE_INTERVAL_MS` (4 s);
    /// - `pump_timeouts`: `checking_since_ms + CHECKING_TIMEOUT_MS` while
    ///   unselected and not yet Failed; `last_inbound_ms +
    ///   DISCONNECTED_TIMEOUT_MS` while not yet Disconnected; `last_inbound_ms
    ///   + DISCONNECTED_TIMEOUT_MS + FAILED_TIMEOUT_MS` while not yet Failed.
    ///
    /// `None` = this session has no pending timer at all (not started, stopped,
    /// or every armed timer has already fired its one-shot event). An instant
    /// already in the past is returned as-is: the caller owns the anti-spin
    /// floor (see the pump loop), not this pure computation.
    pub fn next_deadline_ms(&self, now_ms: u64) -> Option<u64> {
        if self.stopped || !self.started {
            return None;
        }
        let mut next: Option<u64> = None;
        let mut push = |t: u64| {
            next = Some(match next {
                Some(n) => n.min(t),
                None => t,
            });
        };
        for p in &self.pairs {
            match p.state {
                // The Waiting sweep is unconditional in `pump_checks`.
                PairState::Waiting => return Some(now_ms),
                PairState::InProgress if p.txn.is_some() => {
                    push(p.last_send_ms.saturating_add(CHECK_RTO_MS));
                }
                _ => {}
            }
        }
        if let Some(start) = self.check_agg.start_ms {
            push(start.saturating_add(CHECK_AGG_WINDOW_MS));
        }
        if self.controlling
            && self.selected.is_none()
            && self.pairs.iter().any(|p| p.state == PairState::Succeeded && !p.nominated)
            && !self
                .pairs
                .iter()
                .any(|p| p.nominated && p.state == PairState::InProgress)
        {
            return Some(now_ms);
        }
        if self.selected.is_none() && !self.emitted_failed {
            if let Some(t) = self.checking_since_ms {
                push(t.saturating_add(CHECKING_TIMEOUT_MS));
            }
        }
        if self.selected.is_some() {
            push(self.last_keepalive_ms.saturating_add(KEEPALIVE_INTERVAL_MS));
        }
        if let Some(last) = self.last_inbound_ms {
            if !self.emitted_disconnected {
                push(last.saturating_add(DISCONNECTED_TIMEOUT_MS));
            }
            if !self.emitted_failed {
                push(last.saturating_add(DISCONNECTED_TIMEOUT_MS + FAILED_TIMEOUT_MS));
            }
        }
        next
    }

    /// One pump of the session at injected time `now_ms`: sends the next
    /// check / retransmits / keepalives, drains all sockets, applies
    /// timers. Poll timeout is 0 (pure non-blocking pump — the caller owns
    /// the loop and the clock).
    pub fn run_once(&mut self, now_ms: u64) -> Result<(), ManagementError> {
        if self.stopped || !self.started {
            self.peer_state_changed = false;
            return Ok(());
        }
        // Log-volume reduction: close the previous 10 s success-count window
        // BEFORE this pass's events, so a check at the boundary belongs to
        // the next window.
        if let Some(line) = self.check_agg.flush(now_ms, &self.peer_label) {
            crate::hilog::emit(&line);
        }
        // Entering Checking arms pion's one negotiation deadline
        // (`agent.go:378-387`); `start()` is our `updateConnectionState(Checking)`.
        self.checking_since_ms.get_or_insert(now_ms);
        if let Err(error) = self.pump_checks(now_ms) {
            self.peer_state_changed = false;
            return Err(error);
        }
        if let Err(error) = self.pump_keepalive(now_ms) {
            self.peer_state_changed = false;
            return Err(error);
        }
        if let Err(error) = self.pump_recv(now_ms) {
            self.peer_state_changed = false;
            return Err(error);
        }
        self.pump_timeouts(now_ms);
        self.peer_state_changed = false;
        Ok(())
    }

    fn pump_checks(&mut self, now: u64) -> Result<(), ManagementError> {
        // retransmit / fail in-flight checks — the SAME transaction id every
        // time (RFC 5389 §7.2.1 retransmission = same request, new send)
        for i in 0..self.pairs.len() {
            let due = {
                let p = &self.pairs[i];
                p.state == PairState::InProgress
                    && p.txn.is_some()
                    && now.saturating_sub(p.last_send_ms) >= CHECK_RTO_MS
            };
            if !due {
                continue;
            }
            let (txn, nominated, attempts) = {
                let p = &self.pairs[i];
                (p.txn.expect("in-progress has txn"), p.nominated, p.attempts)
            };
            if attempts < MAX_CHECK_ATTEMPTS {
                let msg = self.build_check(txn, nominated)?;
                let local = self.pairs[i].local;
                let target = self.remote_target(&self.pairs[i]);
                if !self.send_on(local, &target, &msg) {
                    self.log_pair_failed(i, "send-error", now);
                    self.pairs[i].state = PairState::Failed;
                    self.pairs[i].txn = None;
                    continue;
                }
                self.pairs[i].last_send_ms = now;
                self.pairs[i].attempts += 1;
            } else {
                // RFC 8445 §7.2.5.2.3: transaction timed out → pair Failed
                self.log_pair_failed(i, "rto-exhausted", now);
                self.pairs[i].state = PairState::Failed;
                self.pairs[i].txn = None;
            }
        }

        // start checks for ALL Waiting pairs concurrently (§6.5: the pion
        // `pingAllCandidates` shape) — the pre-fix serial pacing (one
        // outstanding check globally) spent 1.4 s per dead pair
        // (7 × 200ms, upstream's cadence), so with 2 local interfaces ×
        // (host+srflx) remote candidates a dead pair ahead of the live one in
        // priority order could eat the whole complementary-credentials window
        // before the live pair was ever probed. Retransmission stays per-pair
        // (each pair re-sends its own transaction id after CHECK_RTO_MS), so
        // this changes only the FIRST round into a parallel burst; new pairs
        // formed by late trickle candidates are born Waiting (rebuild_pairs)
        // and get their probe on the next pump.
        for i in 0..self.pairs.len() {
            if self.pairs[i].state != PairState::Waiting {
                continue;
            }
            let txn = stun::random_transaction_id()?;
            let msg = self.build_check(txn, false)?;
            let local = self.pairs[i].local;
            let target = self.remote_target(&self.pairs[i]);
            if self.send_on(local, &target, &msg) {
                self.log_check_tx(now);
                let p = &mut self.pairs[i];
                p.state = PairState::InProgress;
                p.txn = Some(txn);
                p.attempts = 1;
                p.first_send_ms = now;
                p.last_send_ms = now;
            } else {
                self.log_pair_failed(i, "send-error", now);
                self.pairs[i].state = PairState::Failed;
            }
        }

        // regular nomination (RFC 8445 §8.1.1): the controlling agent
        // nominates the best Succeeded pair as soon as one exists (serial
        // priority-ordered checks ⇒ the first success IS the best pair);
        // selection happens when the nomination check's response returns.
        if self.controlling && self.selected.is_none() {
            let nominated_in_flight = self
                .pairs
                .iter()
                .any(|p| p.nominated && p.state == PairState::InProgress);
            if !nominated_in_flight {
                let best = self
                    .pairs
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.state == PairState::Succeeded && !p.nominated)
                    .max_by_key(|(_, p)| p.priority)
                    .map(|(i, _)| i);
                if let Some(i) = best {
                    let txn = stun::random_transaction_id()?;
                    let msg = self.build_check(txn, true)?;
                    let local = self.pairs[i].local;
                    let target = self.remote_target(&self.pairs[i]);
                    if self.send_on(local, &target, &msg) {
                        self.log_check_tx(now);
                        let p = &mut self.pairs[i];
                        p.nominated = true;
                        p.state = PairState::InProgress;
                        p.txn = Some(txn);
                        p.attempts = 1;
                        p.first_send_ms = now;
                        p.last_send_ms = now;
                    }
                }
            }
        }
        Ok(())
    }

    /// §5 item 1: one check-tx event per pair on its FIRST send (and on the
    /// nomination check). Log-volume reduction counts it into the per-peer
    /// 10 s `N5d_ICE|agg` line instead of a per-event line. Counts into
    /// [`IceSession::health`] `checks_sent`.
    fn log_check_tx(&mut self, now: u64) {
        self.checks_sent += 1;
        self.check_agg.record_tx(now);
    }

    /// §5 item 1: `check-timeout` when a pair dies (retransmission exhausted
    /// or the socket refused the send). Log-volume reduction counts every
    /// timeout into `N5d_ICE|agg|…|check_timeout=<n>`; the original per-event
    /// line is kept only for the first timeout after >=60 s of peer silence
    /// or during a peer state change.
    fn log_pair_failed(&mut self, pi: usize, reason: &str, now: u64) {
        self.check_agg.record_timeout(now);
        let silent = self
            .last_inbound_ms
            .or(self.checking_since_ms)
            .is_some_and(|last| now.saturating_sub(last) >= TIMEOUT_SILENCE_MS);
        let keep = self.peer_state_changed || (silent && !self.silent_timeout_logged);
        if !keep {
            return;
        }
        if silent {
            self.silent_timeout_logged = true;
        }
        let (l, r) = self.pair_candidates(pi);
        crate::hilog::emit(&format!(
            "N5d_ICE|check-timeout|peer={}|local={}:{}|remote={}:{}|attempts={}|reason={reason}",
            self.peer_label,
            l.address,
            l.port,
            r.address,
            r.port,
            self.pairs[pi].attempts,
        ));
    }

    fn pump_keepalive(&mut self, now: u64) -> Result<(), ManagementError> {
        let Some(sel) = self.selected else { return Ok(()) };
        if now.saturating_sub(self.last_keepalive_ms) < KEEPALIVE_INTERVAL_MS {
            return Ok(());
        }
        let Some(i) = self
            .pairs
            .iter()
            .position(|p| p.key(&self.local_socks, &self.remote_cands) == sel)
        else {
            return Ok(());
        };
        let txn = stun::random_transaction_id()?;
        // keepalive = a plain connectivity check (no USE-CANDIDATE) on the
        // selected pair — the pion keepalive shape (Binding Request, re-keyed).
        let msg = self.build_check(txn, false)?;
        let local = self.pairs[i].local;
        let target = self.remote_target(&self.pairs[i]);
        if self.send_on(local, &target, &msg) {
            self.keepalives.push((txn, now));
            self.last_keepalive_ms = now;
            if self.keepalives.len() > 8 {
                self.keepalives.remove(0); // bound the keepalive history
            }
        }
        Ok(())
    }

    fn pump_recv(&mut self, now: u64) -> Result<(), ManagementError> {
        if self.local_socks.is_empty() {
            return Ok(());
        }
        // Official-alignment stage 2: the shared mux is drained by the
        // orchestrator once per tick, so this session just takes ITS share of
        // what the mux classified. No poll, no syscall, no fd of our own.
        // STAGE 4: only the STUN half is taken — non-STUN is delivered by the
        // mux's own WG sink, never through this session.
        if let Some(mux) = self.mux.clone() {
            let stun = mux.take_stun(self.id, RECV_BUDGET_PER_RUN);
            for dg in stun {
                match parse_stun(&dg.bytes) {
                    Ok(parsed) => {
                        let idx = Self::inbound_local_idx(&self.pairs, &self.remote_cands, dg.src.0, dg.src.1);
                        self.handle_inbound(idx, &dg.bytes, &parsed, dg.src.0, dg.src.1, now);
                    }
                    // STUN-shaped but undecodable: dropped, as on the owned
                    // socket path (upstream clears the buffer on a parse error).
                    Err(_) => {}
                }
            }
            return Ok(());
        }
        let mut fds: Vec<sys::pollfd> = Vec::new();
        // Local sock indices that OWN their socket, in the same order as `fds`
        // (a mux-backed candidate has no fd of its own to poll).
        let mut owner_idx: Vec<usize> = Vec::new();
        for (i, s) in self.local_socks.iter().enumerate() {
            if let Some(fd) = s.owned_fd() {
                fds.push(sys::pollfd { fd, events: sys::POLLIN, revents: 0 });
                owner_idx.push(i);
            }
        }
        if fds.is_empty() {
            return Ok(());
        }
        let ret = unsafe { sys::poll(fds.as_mut_ptr(), fds.len() as u64, 0) };
        if ret <= 0 {
            return Ok(());
        }
        // ONE aggregate read budget for this run, shared by every local
        // socket (see [`RECV_BUDGET_PER_RUN`]).
        let mut budget = RECV_BUDGET_PER_RUN;
        let n = fds.len();
        let start = self.recv_cursor % n;
        for k in 0..n {
            if budget == 0 {
                break;
            }
            let i = (start + k) % n;
            if fds[i].revents & sys::POLLIN == 0 {
                continue;
            }
            if self.drain_socket(owner_idx[i], now, &mut budget) {
                // Saturated: this socket ate the whole run budget. The next
                // run starts at the FOLLOWING socket (rotating scan) so a
                // flood on one candidate cannot starve the others.
                self.recv_cursor = (i + 1) % n;
            }
        }
        Ok(())
    }

    /// Which of OUR local candidates an inbound mux datagram belongs to. On a
    /// SHARED socket `recvfrom` cannot say which of our addresses the peer
    /// addressed (they all resolve to the one fd), so the check is attributed to
    /// the first local candidate that already pairs with that remote address —
    /// else to the first local candidate. The response leaves from the same
    /// shared socket either way, so the peer sees the source it addressed (the
    /// routing table picks the interface), which is what upstream's muxed conn
    /// gives it too.
    fn inbound_local_idx(
        pairs: &[Pair],
        remotes: &[Candidate],
        src: [u8; 4],
        src_port: u16,
    ) -> usize {
        let remote = remotes
            .iter()
            .position(|c| parse_ipv4(&c.address) == Some(src) && c.port == src_port);
        match remote.and_then(|r| pairs.iter().find(|p| p.remote == r).map(|p| p.local)) {
            Some(local) => local,
            None => 0,
        }
    }

    /// Drain one socket until it reports EAGAIN or `budget` hits 0. Returns
    /// `true` when the run budget (not the socket) stopped the drain, i.e.
    /// datagrams are likely still queued.
    fn drain_socket(&mut self, idx: usize, now: u64, budget: &mut usize) -> bool {
        let Some(fd) = self.local_socks[idx].owned_fd() else { return false };
        let mut buf = [0u8; 1500];
        while *budget > 0 {
            // bounded drain per run: a flood cannot starve the timers
            let mut src = sys::sockaddr_in::new([0, 0, 0, 0], 0);
            let mut src_len = core::mem::size_of::<sys::sockaddr_in>() as u32;
            let n = unsafe {
                sys::recvfrom(
                    fd,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    buf.len(),
                    0,
                    &mut src,
                    &mut src_len,
                )
            };
            if n <= 0 {
                return false; // EAGAIN — drained
            }
            *budget -= 1;
            let addr = src.sin_addr;
            let port = u16::from_be(src.sin_port);
            // N2 v4.1 P7: the outer-source receipt of THIS ICE socket — the
            // one that carries the connectivity checks and, after nomination,
            // the Ws/Wb WG datagrams. Unarmed this is one atomic load.
            if crate::n2_outer_receipt::armed() {
                crate::n2_outer_receipt::note_udp(
                    crate::n2_socket_trace::local_addr(fd),
                    SocketAddr::from((Ipv4Addr::from(addr), port)),
                    &buf[..n as usize],
                    &self.peer_label,
                );
            }
            self.demux_inbound(idx, &buf[..n as usize], addr, port, now);
        }
        true
    }

    /// N11 demux — upstream `ICEBind` receive shape (ice_bind.go:279-345), on a
    /// session's OWN socket: the WG/non-STUN predicate (`demux_routes_to_wg`, the
    /// verbatim `filterOutStunMessages` condition) is evaluated FIRST so a
    /// cookie-overlap WG packet can never reach the STUN parser. STUN messages go
    /// to the check/keepalive machinery (malformed STUN is dropped at the ICE
    /// layer, ice_bind.go:332-338, not handed to WG).
    ///
    /// STAGE 4 (official-alignment audit §2.7): non-STUN no longer has a
    /// per-session consumer — in production the mux's reader hands every WG
    /// datagram straight to the device, so on this socket-owning (host/test) path
    /// it is dropped and counted, never queued.
    fn demux_inbound(&mut self, idx: usize, datagram: &[u8], _src: [u8; 4], _src_port: u16, now: u64) {
        if demux_routes_to_wg(datagram) {
            self.data_dropped += 1;
            return;
        }
        match parse_stun(datagram) {
            Ok(parsed) => self.handle_inbound(idx, datagram, &parsed, _src, _src_port, now),
            // STUN-shaped but undecodable: dropped (upstream clears the
            // buffer on a parse error, ice_bind.go:332-338).
            Err(_) => {}
        }
    }

    fn handle_inbound(&mut self, local_idx: usize, datagram: &[u8], parsed: &ParsedStun, src: [u8; 4], src_port: u16, now: u64) {
        match parsed.msg_type {
            BINDING_REQUEST => self.on_check_request(local_idx, datagram, &parsed, src, src_port, now),
            BINDING_SUCCESS => self.on_check_response(datagram, &parsed, now),
            BINDING_ERROR => self.on_error_response(datagram, &parsed, now),
            _ => {} // indications / other methods: not in this protocol path
        }
    }

    /// Inbound connectivity check (RFC 8445 §7.3): fingerprint gate,
    /// username gate, integrity gate, role-conflict repair, then a success
    /// response; the pair is (re)triggered and — controlled side + USE-
    /// CANDIDATE — selected.
    fn on_check_request(
        &mut self,
        local_idx: usize,
        datagram: &[u8],
        parsed: &ParsedStun,
        src: [u8; 4],
        src_port: u16,
        now: u64,
    ) {
        // FINGERPRINT is mandatory on ICE checks (RFC 8445 §7.1.2); wrong
        // FP = silently discarded (RFC 5389 §10.1.3? §15.5 semantics).
        if !verify_fingerprint(datagram, parsed) {
            return;
        }
        // USERNAME: "<our-ufrag>:<their-ufrag>" (§7.3.1.2); wrong → 401.
        let username_ok = parsed
            .username
            .as_deref()
            .and_then(|u| u.split_once(':'))
            .map(|(local_part, _)| local_part == self.local.ufrag)
            .unwrap_or(false);
        // MESSAGE-INTEGRITY: keyed with OUR password (RFC 8445 §7.2.2 —
        // the request was keyed with "the password for the remote agent",
        // which is us). Wrong → 401.
        let mi_ok = username_ok && verify_message_integrity(datagram, parsed, &self.local.pwd);
        // §5 item 2 — one rate-limited line per inbound request that names
        // src / auth outcome / role attribute / action. This is THE line that
        // answers "did the peer's checks arrive at all" (H1 vs H4) on the
        // next device run. Computed BEFORE any state mutation so the logged
        // role is the one that decided the outcome.
        self.inbound_reqs += 1;
        let reply_487 = (parsed.controlling.is_some() && self.controlling
            && self.tie_breaker >= parsed.controlling.unwrap_or(0))
            || (parsed.controlled.is_some()
                && !self.controlling
                && self.tie_breaker < parsed.controlled.unwrap_or(0));
        let action = if !username_ok || !mi_ok {
            "401"
        } else if reply_487 {
            "487"
        } else {
            "responded"
        };
        let role_attr = if parsed.controlling.is_some() {
            "controlling"
        } else if parsed.controlled.is_some() {
            "controlled"
        } else {
            "none"
        };
        if action == "responded" {
            self.inbound_ok += 1;
        }
        self.log_inbound_check(
            src,
            src_port,
            username_ok,
            mi_ok,
            role_attr,
            parsed.use_candidate,
            action,
            now,
        );
        if !username_ok {
            let resp = build_error_response(parsed.txn, ERR_UNAUTHORIZED, None);
            let target = sys::sockaddr_in::new(src, src_port);
            let _ = self.send_on(local_idx, &target, &resp);
            return;
        }
        if !mi_ok {
            let resp = build_error_response(parsed.txn, ERR_UNAUTHORIZED, None);
            let target = sys::sockaddr_in::new(src, src_port);
            let _ = self.send_on(local_idx, &target, &resp);
            return;
        }
        // Role-conflict detection & repair (RFC 8445 §7.3.1.1).
        if let Some(theirs) = parsed.controlling {
            if self.controlling {
                if self.tie_breaker >= theirs {
                    let resp = build_error_response(parsed.txn, ERR_ROLE_CONFLICT, Some(&self.local.pwd));
                    let target = sys::sockaddr_in::new(src, src_port);
                    let _ = self.send_on(local_idx, &target, &resp);
                    return; // retain role
                }
                self.switch_role(false, false);
            }
        }
        if let Some(theirs) = parsed.controlled {
            if !self.controlling {
                if self.tie_breaker >= theirs {
                    self.switch_role(true, false);
                } else {
                    let resp = build_error_response(parsed.txn, ERR_ROLE_CONFLICT, Some(&self.local.pwd));
                    let target = sys::sockaddr_in::new(src, src_port);
                    let _ = self.send_on(local_idx, &target, &resp);
                    return; // retain role
                }
            }
        }
        // Success response: XOR-MAPPED-ADDRESS = source, integrity keyed
        // with our own password (§7.3.1.5 shape).
        let resp = build_success_response(parsed.txn, (src, src_port), &self.local.pwd);
        let target = sys::sockaddr_in::new(src, src_port);
        let _ = self.send_on(local_idx, &target, &resp);
        self.touch_inbound(now);

        // Pair bookkeeping: match (this socket ← source); unknown source ⇒
        // prflx remote candidate from the request's PRIORITY (§7.3.1.3,
        // minimal subset).
        self.ensure_pair_for(local_idx, src, src_port, parsed.priority);
        let Some(remote_idx) = self.remote_index_for(src, src_port) else { return };
        let Some(pi) = self
            .pairs
            .iter()
            .position(|p| p.local == local_idx && p.remote == remote_idx)
        else {
            return;
        };
        // Triggered check (§7.3.1.4): a valid request validates the pair;
        // Frozen/Failed pairs go back to Waiting (Waiting/InProgress/
        // Succeeded are untouched).
        match self.pairs[pi].state {
            PairState::Frozen | PairState::Failed => self.pairs[pi].state = PairState::Waiting,
            _ => {}
        }
        // Controlled side: USE-CANDIDATE nominates the pair (§7.3.1.5/§8.2);
        // selection concludes as soon as the pair is Succeeded (now, or on
        // our own check's response later).
        if parsed.use_candidate && !self.controlling {
            self.pairs[pi].nominated = true;
            if self.pairs[pi].state == PairState::Succeeded && self.selected.is_none() {
                self.select_pair(pi, 0, now);
            }
        }
    }

    /// §5 item 2: successful inbound requests are COUNTED into the per-peer
    /// 10 s `N5d_ICE|agg` line; failed/role-conflict requests (401/487) stay
    /// per event with their source and auth outcome. Map bounded at 32
    /// sources (prflx explosions can't grow it without limit).
    fn log_inbound_check(
        &mut self,
        src: [u8; 4],
        src_port: u16,
        user_ok: bool,
        mi_ok: bool,
        role_attr: &str,
        use_candidate: bool,
        action: &str,
        now: u64,
    ) {
        if self.inbound_log.len() > 32 {
            self.inbound_log.clear();
        }
        let n = self.inbound_log.entry((src, src_port)).or_insert(0);
        *n += 1;
        let n = *n;
        match action {
            "responded" => {
                self.check_agg.record_rx_req(now);
                return;
            }
            "401" | "487" => {
                self.check_agg.record_rx_req_reject(now);
                return;
            }
            _ => {}
        }
        crate::hilog::emit(&format!(
            "N5d_ICE|check-rx-req|peer={}|src={}.{}.{}.{}:{}|user={}|mi={}|role={role_attr}|uc={}|action={action}|seen={n}",
            self.peer_label,
            src[0],
            src[1],
            src[2],
            src[3],
            src_port,
            if user_ok { "ok" } else { "bad" },
            if mi_ok { "ok" } else { "bad" },
            u8::from(use_candidate),
        ));
    }

    /// Success response to one of OUR checks (RFC 8445 §7.2.5.3): FINGERPRINT
    /// and MESSAGE-INTEGRITY (remote password) gates, then the pair
    /// succeeds; a succeeded NOMINATION check selects the pair.
    fn on_check_response(&mut self, datagram: &[u8], parsed: &ParsedStun, now: u64) {
        if !verify_fingerprint(datagram, parsed) {
            return;
        }
        if !verify_message_integrity(datagram, parsed, &self.remote.as_ref().map(|r| r.pwd.as_str()).unwrap_or("")) {
            return;
        }
        // keepalive answer? It is the 4 s RTT probe of the SELECTED pair —
        // the same statistic upstream samples every `latencySampleInterval`
        // (`worker_ice.go:22-25`, `sampleLatency` `:576-612`) — so it feeds
        // the latency EWMA. `now` is the injected clock, `sent_ms` the
        // instant this transaction left.
        if let Some(pos) = self.keepalives.iter().position(|(t, _)| t == &parsed.txn) {
            let (_, sent_ms) = self.keepalives.remove(pos);
            self.touch_inbound(now);
            if let Some(pair) = self.selected {
                let rtt_ms = now.saturating_sub(sent_ms);
                self.latency.observe(pair, rtt_ms);
            }
            return;
        }
        let Some(pi) = self
            .pairs
            .iter()
            .position(|p| p.state == PairState::InProgress && p.txn == Some(parsed.txn))
        else {
            return; // unknown/duplicate transaction — noise
        };
        let rtt = now.saturating_sub(self.pairs[pi].first_send_ms);
        let was_nominated = self.pairs[pi].nominated;
        let first_success = self.pairs[pi].state != PairState::Succeeded;
        self.pairs[pi].state = PairState::Succeeded;
        self.pairs[pi].txn = None;
        self.touch_inbound(now);
        self.checks_matched += 1;
        let (local, remote) = self.pair_candidates(pi);
        // §5 item 1: the first matched success per pair is counted into the
        // per-peer 10 s aggregate (re-matches / nomination confirmations are
        // silent as before).
        if first_success {
            self.check_agg.record_rx(now);
        }
        self.events.push_back(IceEvent::CheckSucceeded { local, remote, rtt_ms: rtt });
        // Controlling: the NOMINATION check concluded → selected
        // (§8.1.1). Controlled: a nominated pair that SUCCEEDED becomes
        // selected (§8.2) — whichever of nomination/response lands first.
        if was_nominated && self.selected.is_none() {
            self.select_pair(pi, rtt, now);
        }
    }

    /// Error response to one of OUR checks (RFC 8445 §7.2.5.1/§7.2.5.2.4).
    fn on_error_response(&mut self, datagram: &[u8], parsed: &ParsedStun, now: u64) {
        if !verify_fingerprint(datagram, parsed) {
            return;
        }
        let Some(pi) = self
            .pairs
            .iter()
            .position(|p| p.state == PairState::InProgress && p.txn == Some(parsed.txn))
        else {
            return;
        };
        self.pairs[pi].txn = None;
        if parsed.error_code == Some(ERR_ROLE_CONFLICT) {
            // §7.2.5.1: switch role, re-trigger the pair, CHANGE the
            // tie-breaker.
            self.switch_role(!self.controlling, true);
            if self.pairs[pi].state != PairState::Succeeded {
                self.pairs[pi].state = PairState::Waiting;
                self.pairs[pi].nominated = false;
            }
        } else {
            // 401/400/… — unrecoverable for this check (§7.2.5.2.4).
            self.pairs[pi].state = PairState::Failed;
        }
        self.touch_inbound(now);
    }

    /// Role switch (RFC 8445 §7.3.1.1/§7.2.5.1): swap the role, optionally
    /// re-draw the tie-breaker, clear nomination state (nomination is the
    /// CONTROLLING agent's job), recompute pair priorities (§6.1.2.3).
    fn switch_role(&mut self, to_controlling: bool, redraw_tie_breaker: bool) {
        if self.controlling == to_controlling {
            return;
        }
        self.controlling = to_controlling;
        if redraw_tie_breaker {
            if let Ok(txn) = stun::random_transaction_id() {
                let mut b = [0u8; 8];
                b.copy_from_slice(&txn.0[..8]);
                self.tie_breaker = u64::from_be_bytes(b);
            }
        }
        for p in self.pairs.iter_mut() {
            p.nominated = false;
            if p.state == PairState::InProgress {
                p.txn = None;
                p.state = PairState::Waiting;
            }
        }
        self.selected = None;
        self.rebuild_pairs();
    }

    /// Match/derive the remote candidate for a check source; unknown
    /// sources become prflx candidates (minimal subset, §7.3.1.3).
    fn ensure_pair_for(&mut self, _local_idx: usize, src: [u8; 4], src_port: u16, priority: Option<u32>) {
        if self.remote_index_for(src, src_port).is_some() {
            return;
        }
        let cand = Candidate {
            foundation: format!("prflx-{:02x}{:02x}{:02x}{:02x}", src[0], src[1], src[2], src[3]),
            component: 1,
            transport: "udp".into(),
            priority: priority.unwrap_or(priority_for(CandidateType::Prflx)),
            address: format!("{}.{}.{}.{}", src[0], src[1], src[2], src[3]),
            port: src_port,
            typ: CandidateType::Prflx,
            related_address: None,
            related_port: None,
        };
        self.remote_cands.push(cand);
        self.rebuild_pairs();
    }

    fn remote_index_for(&self, src: [u8; 4], src_port: u16) -> Option<usize> {
        self.remote_cands
            .iter()
            .position(|c| parse_ipv4(&c.address) == Some(src) && c.port == src_port)
    }

    fn remote_target(&self, p: &Pair) -> sys::sockaddr_in {
        let rc = &self.remote_cands[p.remote];
        sys::sockaddr_in::new(parse_ipv4(&rc.address).unwrap_or([0, 0, 0, 0]), rc.port)
    }

    /// Build the check Binding Request (RFC 8445 §7.1.2): USERNAME
    /// `remote:local`, PRIORITY = local candidate's prflx-type priority,
    /// role attribute + tie-breaker, integrity keyed with the REMOTE
    /// password. `txn` is caller-supplied so RETRANSMISSIONS re-send the
    /// SAME transaction id (RFC 5389 §7.2.1).
    fn build_check(&self, txn: TransactionId, use_candidate: bool) -> Result<Vec<u8>, ManagementError> {
        let remote = self.remote.as_ref().ok_or_else(|| {
            ManagementError::Request { status: 0, message: "ice:no-remote-credentials".into() }
        })?;
        let req = CheckRequest {
            username: format!("{}:{}", remote.ufrag, self.local.ufrag),
            priority: priority_for(CandidateType::Prflx),
            controlling: self.controlling,
            tie_breaker: self.tie_breaker,
            use_candidate,
            integrity_key: remote.pwd.clone(),
        };
        Ok(build_check_request(&req, txn))
    }

    fn pair_candidates(&self, pi: usize) -> (Candidate, Candidate) {
        let p = &self.pairs[pi];
        (self.local_socks[p.local].cand.clone(), self.remote_cands[p.remote].clone())
    }

    fn select_pair(&mut self, pi: usize, rtt_ms: u64, now: u64) {
        let key = self.pairs[pi].key(&self.local_socks, &self.remote_cands);
        self.selected = Some(key);
        // keepalive cadence counts from selection (4s later, not 4s after 0)
        self.last_keepalive_ms = now;
        let (local, remote) = self.pair_candidates(pi);
        self.events.push_back(IceEvent::SelectedPair { local, remote, rtt_ms });
    }

    fn pump_timeouts(&mut self, now: u64) {
        // The ONE negotiation deadline upstream has: an agent that has been
        // Checking for longer than disconnectedTimeout + failedTimeout is
        // Failed (fork `agent.go:378-387`). Deliberately NOT driven by the pair
        // state: pion marks a silent pair Failed after `maxBindingRequests`
        // pings and then keeps the agent Checking (`agent.go:477-494`) — a pair
        // that failed is never retried, and a candidate trickled later forms a
        // new pair that is probed in the remaining budget.
        if self.selected.is_none()
            && !self.emitted_failed
            && self
                .checking_since_ms
                .is_some_and(|t| now.saturating_sub(t) >= CHECKING_TIMEOUT_MS)
        {
            self.emitted_failed = true;
            self.events.push_back(IceEvent::Failed("checking-timeout".into()));
        }
        // keepalive/disconnect timers for an ESTABLISHED pair (upstream
        // agent.go:553-579 `validateSelectedPair`): 6s without valid inbound →
        // Disconnected; 6s more → Failed.
        if let Some(last) = self.last_inbound_ms {
            if now.saturating_sub(last) >= DISCONNECTED_TIMEOUT_MS && !self.emitted_disconnected {
                self.emitted_disconnected = true;
                self.events.push_back(IceEvent::Disconnected);
            }
            let failed_after = DISCONNECTED_TIMEOUT_MS + FAILED_TIMEOUT_MS;
            if now.saturating_sub(last) >= failed_after && !self.emitted_failed {
                self.emitted_failed = true;
                self.events.push_back(IceEvent::Failed("disconnected-too-long".into()));
            }
        }
    }

    /// Drain pending events.
    pub fn take_events(&mut self) -> Vec<IceEvent> {
        self.events.drain(..).collect()
    }

    /// The selected pair, if nomination concluded: (local, remote).
    pub fn selected_pair(&self) -> Option<(Candidate, Candidate)> {
        let key = self.selected?;
        let pi = self
            .pairs
            .iter()
            .position(|p| p.key(&self.local_socks, &self.remote_cands) == key)?;
        Some(self.pair_candidates(pi))
    }

    /// ③a: the smoothed latency of the SELECTED path plus its noise, or
    /// `None` until the first keepalive answer arrived (never a fabricated
    /// zero). This is the value HA route selection compares — upstream
    /// `Status.UpdateLatency` (`client/internal/peer/status.go:1137-1165`
    /// @v0.84.0) fed from `WorkerICE.updateLatency`
    /// (`worker_ice.go:594-612`, the selected candidate pair's RTT).
    pub fn latency_sample(&self) -> Option<LatencySample> {
        self.latency.last
    }

    /// 0.0.34 (peer-status lag REPORT §5 F1): the selected pair's CHEAP
    /// identity — `(local socket index, remote address, remote port)`, the
    /// same triple [`IceSession::selected_pair`] resolves and the same one the
    /// status document renders as `ice_peers[].selected_local`/`selected_remote`.
    /// `Copy`, no allocation, no pair scan: the peer-status edge detector runs
    /// once per ICE pump pass and must not clone two candidates per peer to
    /// answer "did the selection change?".
    pub fn selected_pair_identity(&self) -> Option<(usize, [u8; 4], u16)> {
        self.selected
    }

    /// The injected-clock instant the agent entered `Checking` (armed on the
    /// first pump after [`IceSession::start`]) — the anchor of pion's one
    /// negotiation budget (`agent.go:378-387`). Observability/tests only.
    pub fn checking_since_ms(&self) -> Option<u64> {
        self.checking_since_ms
    }

    /// N11: the selected pair's LOCAL socket fd (our dup) — the orchestrator
    /// dups it into the WG device as the peer's egress so WG data rides the
    /// selected transport. The number stays BORROWED: the consumer takes its
    /// own dup (`dup_socket_fd`) and never closes this one (fd contract, the
    /// `WgDeviceFeed::feed_wg_socket` borrow shape).
    pub fn selected_local_fd(&self) -> Option<sys::c_int> {
        let key = self.selected?;
        let pi = self
            .pairs
            .iter()
            .position(|p| p.key(&self.local_socks, &self.remote_cands) == key)?;
        let local = &self.local_socks[self.pairs[pi].local];
        match local.owned_fd() {
            Some(fd) => Some(fd),
            // Stage 2: a mux-backed selected pair rides the SHARED socket — the
            // egress dup is a dup of the mux fd (upstream: the peer's egress IS
            // the one shared socket, `ice_bind.go:291-316`).
            None => self.mux.as_ref().map(|m| m.raw_fd()),
        }
    }

    /// N11: non-STUN datagrams dropped on this session's OWN socket — the WG
    /// data plane is fed by the shared mux's sink, so a WG packet read here (the
    /// host/test path) has no consumer (observability; never silent loss).
    pub fn data_dropped(&self) -> u64 {
        self.data_dropped
    }

    /// 006 resource snapshot: how many local candidate sockets THIS session owns
    /// and still holds live. Counted on the fd, NOT on `local_socks.len()`:
    /// [`IceSession::stop`] drains the vec, so a stopped-but-retained session
    /// reports 0 here — and the `fd >= 0` rule keeps that true even if a
    /// future path ever retains a closed sentinel. Pure read: nothing is
    /// taken, dup'd or closed.
    ///
    /// Stage 2: mux-backed candidates are NOT counted — the session owns no fd
    /// for them (the one shared socket is [`crate::ice_mux::IceMux`]'s, counted
    /// once for the whole ICE plane, not once per peer).
    pub fn live_local_socket_count(&self) -> usize {
        self.local_socks.iter().filter(|s| s.owned_fd().is_some()).count()
    }

    /// 006 resource snapshot: the SHARED mux socket, when this session rides one
    /// (`None` = the session owns its candidates' sockets).
    pub fn shared_mux_fd(&self) -> Option<sys::c_int> {
        self.mux.as_ref().map(|m| m.raw_fd())
    }

    /// 006 resource snapshot: connectivity checks were started
    /// ([`IceSession::start`]) — distinct from "stopped" and from "session
    /// object merely constructed" (Gathering, not yet started).
    pub fn is_started(&self) -> bool {
        self.started
    }

    /// 006 resource snapshot: [`IceSession::stop`] already closed this
    /// session's dup sockets. The OBJECT may still be retained by its peer
    /// entry (`PeerIceOrchestrator::stop_all` keeps it), so "stopped" is not
    /// the same fact as "not present".
    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Current role (tests/inspection).
    pub fn is_controlling(&self) -> bool {
        self.controlling
    }

    /// Check-list snapshot (tests/inspection).
    pub fn pair_snapshots(&self) -> Vec<PairSnapshot> {
        self.pairs
            .iter()
            .enumerate()
            .map(|(pi, p)| {
                let (local, remote) = self.pair_candidates(pi);
                PairSnapshot { local, remote, state: p.state, nominated: p.nominated }
            })
            .collect()
    }

    /// §5 observability counters (health summary input).
    pub fn health(&self) -> IceHealth {
        IceHealth {
            checks_sent: self.checks_sent,
            checks_matched: self.checks_matched,
            inbound_reqs: self.inbound_reqs,
            inbound_ok: self.inbound_ok,
        }
    }

    /// The FINAL bound local candidates (address:port as signaled). Used by
    /// the orchestrator's glare branch to re-trickle our candidates when the
    /// peer restarts its agent (its candidate cache died with the agent;
    /// official re-gathers and re-signals on agent recreation).
    pub fn local_candidates(&self) -> Vec<Candidate> {
        self.local_socks.iter().map(|s| s.cand.clone()).collect()
    }

    /// Stop the session: close exactly our OWN dup sockets, unregister from the
    /// shared mux (which never closes the shared fd), emit `Closed`.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        if let Some(mux) = self.mux.take() {
            mux.unregister_session(self.id);
        }
        for s in self.local_socks.drain(..) {
            if let Some(fd) = s.owned_fd() {
                unsafe { sys::close(fd) };
            }
        }
        self.stopped = true;
        self.events.push_back(IceEvent::Closed);
    }

    /// Send on the pair's local candidate: this session's own dup socket, or the
    /// SHARED mux (stage 2, which also remembers the destination address so the
    /// reply routes back here — upstream `udpMuxedConn::WriteTo`). `false` = the
    /// datagram was refused.
    fn send_on(&self, local_idx: usize, target: &sys::sockaddr_in, msg: &[u8]) -> bool {
        match self.local_socks[local_idx].owned_fd() {
            Some(fd) => send_to(fd, target, msg),
            None => match self.mux.as_ref() {
                Some(mux) => mux.send_to(self.id, (target.sin_addr, u16::from_be(target.sin_port)), msg),
                None => false,
            },
        }
    }
}

impl Drop for IceSession {
    fn drop(&mut self) {
        if !self.stopped {
            if let Some(mux) = self.mux.take() {
                mux.unregister_session(self.id);
            }
            for s in self.local_socks.drain(..) {
                if let Some(fd) = s.owned_fd() {
                    unsafe { sys::close(fd) };
                }
            }
            self.stopped = true;
        }
    }
}

// ---------------------------------------------------------------------------
// small helpers
// ---------------------------------------------------------------------------

/// Strict dotted-quad IPv4 parse (the wire form carries literals; no DNS on
/// the check path).
fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let octets: Vec<&str> = s.trim().split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    let mut addr = [0u8; 4];
    for (i, o) in octets.iter().enumerate() {
        if o.is_empty() || o.len() > 3 || !o.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        addr[i] = o.parse().ok()?;
    }
    Some(addr)
}

/// sendto with the EINTR retry idiom (gather shape); bool = sent.
fn send_to(fd: sys::c_int, addr: &sys::sockaddr_in, buf: &[u8]) -> bool {
    for _ in 0..3 {
        let n = unsafe {
            sys::sendto(
                fd,
                buf.as_ptr() as *const core::ffi::c_void,
                buf.len(),
                0,
                addr,
                core::mem::size_of::<sys::sockaddr_in>() as u32,
            )
        };
        if n >= 0 {
            return true;
        }
        if sys::errno() != sys::EINTR {
            return false;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// unit tests: crypto vectors + codec round-trip (wire-level cases live in
// tests/ice_session_*.rs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 2202 test case 1: key = 20 × 0x0b, data = "Hi There".
    #[test]
    fn hmac_sha1_rfc2202_case1() {
        let key = [0x0bu8; 20];
        let mac = hmac_sha1(&key, b"Hi There");
        assert_eq!(mac, hex20("b617318655057264e28bc0b6fb378c8ef146be00"));
    }

    /// RFC 2202 test case 2: key = "Jefe", data = "what do ya want for
    /// nothing?".
    #[test]
    fn hmac_sha1_rfc2202_case2() {
        let mac = hmac_sha1(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(mac, hex20("effcdf6ae5eb2fa2d27416d5f184df9c259a7c79"));
    }

    /// SHA-1("abc") — RFC 3174 / FIPS 180 canonical vector.
    #[test]
    fn sha1_abc_vector() {
        assert_eq!(sha1(b"abc"), hex20("a9993e364706816aba3e25717850c26c9cd0d89d"));
    }

    /// SHA-1 of a 56..=63-byte tail (length field spans two words).
    #[test]
    fn sha1_long_tail_vector() {
        // SHA-1("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")
        let m = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(sha1(m), hex20("84983e441c3bd26ebaae4aa1f95129e5e54670f1"));
    }

    /// CRC-32 check value (IEEE 802.3 / RFC 1952: "123456789" → 0xCBF43926).
    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    }

    /// Credentials: generated ones validate, match upstream lengths, and
    /// two draws never collide.
    #[test]
    fn generated_credentials_are_valid_and_unique() {
        let a = IceCredentials::generate().expect("entropy");
        let b = IceCredentials::generate().expect("entropy");
        a.validate().expect("generated ufrag/pwd must validate");
        b.validate().expect("generated ufrag/pwd must validate");
        assert_eq!(a.ufrag.len(), 16);
        assert_eq!(a.pwd.len(), 32);
        assert_ne!(a, b, "two entropy draws must differ");
        assert!(a.ufrag.bytes().all(|c| RUNES_ALPHA.contains(&c)));
        assert!(a.pwd.bytes().all(|c| RUNES_ALPHA.contains(&c)));
    }

    /// Credentials validation: RFC 8445 §16 floors, charset, ceiling.
    #[test]
    fn credential_validation_rejects_bad_shapes() {
        let ok = IceCredentials { ufrag: "abcd".into(), pwd: "0123456789012345678901".into() };
        ok.validate().expect("minimal legal credentials");
        for (ufrag, pwd) in [
            ("abc", "0123456789012345678901"),     // ufrag < 4
            ("abcd", "too-short"),                  // pwd < 22
            ("abcd!", "0123456789012345678901"),    // bad char
            ("abcd", "0123456789012345678901#"),    // bad char in pwd
        ] {
            let e = IceCredentials { ufrag: ufrag.into(), pwd: pwd.into() };
            e.validate().expect_err("must reject");
        }
        let long = IceCredentials { ufrag: "a".repeat(257), pwd: "0123456789012345678901".into() };
        long.validate().expect_err("ceiling");
    }

    /// Codec round-trip: a built check parses back to its exact inputs and
    /// passes MI/FP verification with the right key; corrupting one MI or
    /// FP byte flips the verdict.
    #[test]
    fn check_request_roundtrip_and_tamper() {        let req = CheckRequest {
            username: "REMOTEufragXXXXXX:LOCALufragXXXXX".into(),
            priority: priority_for(CandidateType::Prflx),
            controlling: true,
            tie_breaker: 0x0102_0304_0506_0708,
            use_candidate: true,
            integrity_key: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef".into(),
        };
        let txn = stun::random_transaction_id().expect("entropy");
        let msg = build_check_request(&req, txn);
        let parsed = parse_stun(&msg).expect("parses");
        assert_eq!(parsed.username.as_deref(), Some(req.username.as_str()));
        assert_eq!(parsed.priority, Some(req.priority));
        assert_eq!(parsed.controlling, Some(req.tie_breaker));
        assert!(parsed.controlled.is_none());
        assert!(parsed.use_candidate);
        assert!(verify_fingerprint(&msg, &parsed));
        assert!(verify_message_integrity(&msg, &parsed, &req.integrity_key));
        assert!(!verify_message_integrity(&msg, &parsed, "wrong-password-wrong-passwordxx"));

        let mut corrupt_mi = msg.clone();
        let mi_val_start = corrupt_mi.len() - 28; // FP(8) + MI value(20) → MI value start
        corrupt_mi[mi_val_start] ^= 0x01;
        // FINGERPRINT covers every byte before it — including MI — so flip
        // the MI byte and RESEAL the fingerprint to isolate the MI verdict.
        reseal_fingerprint(&mut corrupt_mi);
        let p2 = parse_stun(&corrupt_mi).expect("still parses");
        assert!(verify_fingerprint(&corrupt_mi, &p2), "resealed FP must verify");
        assert!(!verify_message_integrity(&corrupt_mi, &p2, &req.integrity_key), "flipped MI byte must fail");

        let mut corrupt_fp = msg.clone();
        let last = corrupt_fp.len() - 1;
        corrupt_fp[last] ^= 0x80;
        let p3 = parse_stun(&corrupt_fp).expect("still parses");
        assert!(!verify_fingerprint(&corrupt_fp, &p3), "flipped FP byte must fail");
        assert!(verify_message_integrity(&corrupt_fp, &p3, &req.integrity_key), "MI unaffected by FP byte flip");
    }

    /// Recompute and patch the FINGERPRINT value in place (test helper —
    /// corrupt-then-reseal isolates MI failures from FP coverage).
    fn reseal_fingerprint(msg: &mut [u8]) {
        let fp_off = msg.len() - 8;
        let mut input = msg[..fp_off].to_vec();
        set_msg_len(&mut input, (msg.len() - HEADER_LEN) as u16);
        let crc = crc32_ieee(&input) ^ FINGERPRINT_XOR;
        msg[fp_off + 4..fp_off + 8].copy_from_slice(&crc.to_be_bytes());
    }

    /// N11 demux vectors (upstream ice_bind.go:403-421): all four WG message
    /// types classify as WG at their exact wire sizes, STUN checks do not,
    /// short WG-shaped noise does not, and the cookie-overlap transport
    /// packet (receiver index == magic cookie) stays WG — the misroute the
    /// upstream comment pins.
    #[test]
    fn wg_vs_stun_classification_matches_upstream_demux() {
        // WG handshake initiation / response / cookie / transport-keepalive.
        let mut init = vec![0u8; 148];
        init[0] = 1;
        let mut resp = vec![0u8; 92];
        resp[0] = 2;
        let mut cookie = vec![0u8; 64];
        cookie[0] = 3;
        let mut ka = vec![0u8; 32];
        ka[0] = 4;
        for (name, pkt) in [("init", &init[..]), ("resp", &resp[..]), ("cookie", &cookie[..]), ("ka", &ka[..])] {
            assert!(is_wg_datagram(pkt), "{name} must classify as WG");
        }
        // Receiver index coincides with the STUN magic cookie: the WG-shaped
        // disjunct runs FIRST, so the datagram routes to WG even though the
        // cookie now sits in STUN position (ice_bind.go:408-420).
        let mut overlap = ka.clone();
        overlap[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
        assert!(is_wg_datagram(&overlap), "cookie-overlap WG packet must stay WG");
        assert!(
            demux_routes_to_wg(&overlap),
            "cookie-overlap WG packet must route to WG, not the STUN handler"
        );
        // 31 bytes = one short of wgMinMsgSize → not provably WG.
        assert!(!is_wg_datagram(&init[..31]));
        // A real ICE check is STUN, never WG.
        let req = CheckRequest {
            username: "REMOTEufragXXXXXX:LOCALufragXXXXX".into(),
            priority: priority_for(CandidateType::Prflx),
            controlling: true,
            tie_breaker: 9,
            use_candidate: false,
            integrity_key: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef".into(),
        };
        let stun_req = build_check_request(&req, stun::random_transaction_id().expect("entropy"));
        assert!(!is_wg_datagram(&stun_req), "STUN check must not classify as WG");
        assert!(is_stun_message(&stun_req));
        // Non-STUN non-WG noise: neither classifier claims it, and the
        // upstream predicate routes it to WG (`!stun.IsMessage` branch).
        let noise = vec![0xABu8; 60];
        assert!(!is_wg_datagram(&noise) && !is_stun_message(&noise));
        assert!(demux_routes_to_wg(&noise));
        // Malformed STUN (cookie present, garbage attributes): STUN-shaped →
        // NOT to WG; the ICE layer drops it after a parse failure.
        let mut bad = stun_req.clone();
        bad.truncate(24); // header claims more attributes than exist
        assert!(!demux_routes_to_wg(&bad), "STUN-shaped stays out of WG");
        assert!(parse_stun(&bad).is_err());
    }

    /// STAGE 4: a non-STUN (WG) datagram read on this session's OWN socket has
    /// no per-session consumer any more — it is dropped and counted, never
    /// queued (the shared mux's sink feeds the device in production).
    #[test]
    fn a_non_stun_datagram_on_an_owned_socket_is_dropped_and_counted() {
        let mut session = IceSession::new(
            IceCredentials { ufrag: "abcd".into(), pwd: "0123456789012345678901".into() },
            true,
            Some(5),
        )
        .expect("session");
        // WG-shaped: little-endian type 4 in the low byte, >= WG_MIN_MSG_SIZE.
        let mut pkt = vec![0u8; WG_MIN_MSG_SIZE];
        pkt[0] = 4;
        assert!(demux_routes_to_wg(&pkt));
        session.demux_inbound(0, &pkt, [127, 0, 0, 1], 100, 1000);
        assert_eq!(session.data_dropped(), 1, "the sink-less drop is counted");
    }

    /// ③a latency sampler: EWMA + smoothed-noise, algorithm copied 1:1 from
    /// upstream `latencySampler` (`worker_ice.go:692-735` @v0.84.0).
    ///
    /// Hand-computed with alpha = 0.15 and noise factor
    /// sqrt(0.15 / 1.85) ≈ 0.2847473987:
    ///
    /// | raw | smoothed | deviation | noise |
    /// |-----|----------|-----------|-------|
    /// | 100 | 100      | 50        | 14.2373699 |
    /// | 120 | 103      | 45.5      | 12.9560066 |
    /// |  80 | 99.55    | 42.125    | 11.9949842 |
    ///
    /// A path change starts the average over (one raw sample) but keeps the
    /// LARGER carried deviation: link jitter outlives a candidate-pair change.
    #[test]
    fn latency_sampler_matches_the_hand_computed_ewma_and_noise() {
        let mut sampler = LatencySampler::default();
        let path = (0usize, [127, 0, 0, 1], 51_820);

        let first = sampler.observe(path, 100);
        assert!((first.latency_ms - 100.0).abs() < 1e-9, "one raw sample is the average");
        assert!(
            (first.noise - 14.237_369_936_287_484).abs() < 1e-9,
            "a fresh path seeds the deviation at rtt / 2, conservative on purpose"
        );

        let second = sampler.observe(path, 120);
        assert!((second.latency_ms - 103.0).abs() < 1e-9);
        assert!((second.noise - 12.956_006_642_021_61).abs() < 1e-9);

        let third = sampler.observe(path, 80);
        assert!((third.latency_ms - 99.55).abs() < 1e-9);
        assert!((third.noise - 11.994_984_171_322_205).abs() < 1e-9);

        // a different pair: average restarts at the new raw sample, the
        // carried deviation (42.125 < 100) is overridden by the new seed
        let moved = sampler.observe((1usize, [127, 0, 0, 2], 51_820), 200);
        assert!((moved.latency_ms - 200.0).abs() < 1e-9, "the old path's average is gone");
        assert!((moved.noise - 28.474_739_872_574_967).abs() < 1e-9);
    }

    /// ③a before the first selected-path sample there is nothing to rank:
    /// `latency_sample()` reports `None`, never a zero reading.
    #[test]
    fn latency_sample_is_none_before_the_first_measurement() {
        let session = IceSession::new(
            IceCredentials { ufrag: "abcd".into(), pwd: "0123456789012345678901".into() },
            true,
            Some(5),
        )
        .expect("session");
        assert_eq!(session.latency_sample(), None);
    }

    /// ICE late-candidate lifecycle: a remote candidate trickled AFTER
    /// `start()` must join the Running check list and actually be probed.
    ///
    /// Behavioral, not state equality: the late candidate is a real bound
    /// 127.0.0.1 UDP socket and the assertion is the Binding Request that
    /// physically arrives on it (destination = the late candidate, source =
    /// our bound check socket, keyed for this session). Device evidence of
    /// the pre-fix shape: `rebuild_pairs` formed every pair `Frozen`,
    /// `start()` is the only thaw and runs once, so a candidate arriving
    /// after the first one sat Frozen forever — health `pairs=0/0/0/2/2`
    /// ("2 Failed + 2 Frozen") and the session never got a probe out at all.
    ///
    /// Also pinned: a candidate added before `start()` stays Frozen and is
    /// never probed, and the already in-flight pair keeps its state /
    /// transaction / attempt count (only the late pair gains a check).
    #[test]
    fn late_remote_candidate_is_checked_after_start_without_resetting_in_flight_pair() {
        use crate::ice::ProtectedUdpFdSource;
        use std::net::UdpSocket;
        use std::os::fd::AsRawFd;

        let remote_pwd = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef";

        // Local check socket: a real bound socket fed to the provider (the
        // session consumes the dup; the original stays alive in the test).
        let local_sock = UdpSocket::bind("127.0.0.1:0").expect("bind local");
        let local_port = local_sock.local_addr().expect("local addr").port();
        let provider = ProtectedUdpFdSource::new_with_fd(-1).expect("fd provider");
        provider.feed(local_sock.as_raw_fd()).expect("feed");

        let mut session = IceSession::new(
            IceCredentials { ufrag: "LOCALufragXXXXXX".into(), pwd: "0123456789012345678901".into() },
            true,
            Some(0x0102_0304_0506_0708),
        )
        .expect("session");
        session
            .set_remote_credentials(IceCredentials {
                ufrag: "REMOTEufragXXXXX".into(),
                pwd: remote_pwd.into(),
            })
            .expect("remote credentials");
        let bound = session
            .add_local_candidate(Candidate::host_candidate([127, 0, 0, 1], 0), &provider)
            .expect("local candidate");
        assert_eq!(bound.port, local_port);

        let first_peer = UdpSocket::bind("127.0.0.1:0").expect("first peer");
        first_peer.set_nonblocking(true).expect("nonblocking");
        let late_peer = UdpSocket::bind("127.0.0.1:0").expect("late peer");
        late_peer.set_nonblocking(true).expect("nonblocking");
        let peer_cand = |s: &UdpSocket| match s.local_addr().expect("peer addr") {
            SocketAddr::V4(v4) => Candidate::host_candidate(v4.ip().octets(), v4.port()),
            _ => panic!("ipv4 only"),
        };
        let first_port = first_peer.local_addr().expect("first addr").port();
        let late_port = late_peer.local_addr().expect("late addr").port();
        session.add_remote_candidate(peer_cand(&first_peer));

        // Before start(): the pair is formed, Frozen, and NOTHING goes out.
        assert_eq!(session.pair_snapshots().len(), 1);
        assert_eq!(session.pair_snapshots()[0].state, PairState::Frozen, "pre-start pair is Frozen");
        session.run_once(1_000).expect("pre-start pump");
        assert!(recv_checks(&first_peer).is_empty(), "no check before start()");

        // start() thaws the check list; the first candidate is really probed.
        session.start().expect("start");
        assert_eq!(session.pair_snapshots()[0].state, PairState::Waiting, "start thaws");
        session.run_once(1_010).expect("pump");
        let first_checks = recv_checks(&first_peer);
        assert_eq!(first_checks.len(), 1, "the pre-start candidate is probed after start()");
        assert_eq!(
            first_checks[0].0,
            SocketAddr::from(([127, 0, 0, 1], local_port)),
            "the check came from our bound check socket"
        );
        let first_pi = pair_index_for_port(&session, first_port);
        let (txn0, attempts0, last_send0) = {
            let p = &session.pairs[first_pi];
            (p.txn, p.attempts, p.last_send_ms)
        };
        assert_eq!(attempts0, 1);
        assert_eq!(last_send0, 1_010);
        assert_eq!(session.pairs[first_pi].state, PairState::InProgress);

        // Trickle the SECOND remote candidate AFTER start().
        session.add_remote_candidate(peer_cand(&late_peer));
        let late_snap = session
            .pair_snapshots()
            .into_iter()
            .find(|p| p.remote.port == late_port)
            .expect("pair formed for the late candidate");
        assert_eq!(late_snap.state, PairState::Waiting, "the late pair must be checkable, not Frozen");

        // Next pump, still before any RTO: the LATE CANDIDATE itself must
        // receive the check — the datagram is the evidence, not the state.
        session.run_once(1_020).expect("pump");
        let late_checks = recv_checks(&late_peer);
        assert_eq!(late_checks.len(), 1, "the late candidate must actually be probed");
        assert_eq!(late_checks[0].0, SocketAddr::from(([127, 0, 0, 1], local_port)));
        let parsed = parse_stun(&late_checks[0].1).expect("late check parses");
        assert_eq!(parsed.msg_type, BINDING_REQUEST);
        assert_eq!(parsed.username.as_deref(), Some("REMOTEufragXXXXX:LOCALufragXXXXXX"));
        assert!(!parsed.use_candidate, "a first-round check carries no USE-CANDIDATE");
        assert!(verify_message_integrity(&late_checks[0].1, &parsed, remote_pwd));

        // The in-flight pair is untouched: no re-send, same transaction,
        // same attempt count, same send timestamp.
        assert!(recv_checks(&first_peer).is_empty(), "the in-flight pair must not be re-probed");
        let first_pi = pair_index_for_port(&session, first_port);
        let p = &session.pairs[first_pi];
        assert_eq!(p.state, PairState::InProgress, "existing pair state preserved");
        assert_eq!(p.txn, txn0, "existing transaction preserved");
        assert_eq!(p.attempts, attempts0, "existing attempt count preserved");
        assert_eq!(p.last_send_ms, last_send0, "existing send time preserved");
    }

    /// Index of the pair whose remote candidate uses `port` (the list is
    /// re-sorted by priority on every rebuild, so index 0 is not stable).
    fn pair_index_for_port(session: &IceSession, port: u16) -> usize {
        session
            .pairs
            .iter()
            .position(|p| session.remote_cands[p.remote].port == port)
            .expect("pair for port")
    }

    /// Drain every valid STUN Binding Request read on a test peer socket:
    /// `(source address, datagram)`.
    fn recv_checks(sock: &std::net::UdpSocket) -> Vec<(SocketAddr, Vec<u8>)> {
        let mut out = Vec::new();
        let mut buf = [0u8; 1500];
        loop {
            match sock.recv_from(&mut buf) {
                Ok((n, src)) => {
                    if let Ok(p) = parse_stun(&buf[..n]) {
                        if p.msg_type == BINDING_REQUEST {
                            out.push((src, buf[..n].to_vec()));
                        }
                    }
                }
                Err(_) => return out,
            }
        }
    }

    fn hex20(s: &str) -> [u8; 20] {
        let mut out = [0u8; 20];
        for i in 0..20 {
            out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).expect("hex");
        }
        out
    }

    /// [`IceSession::next_deadline_ms`] 是 `run_once` 三个定时分支的**纯镜像**
    /// （0.0.28 事件驱动泵的截止期来源）：本用例逐条钉住每个来源与它的优先级，
    /// 并确认**没有引入任何 run_once 里不存在的新定时器**。
    ///
    /// 用同一模块的私有字段手工构造状态（不取 socket、不发包）：被测的就是
    /// 「给定状态 → 最早到期时刻」这个纯函数。
    #[test]
    fn next_deadline_mirrors_the_pump_timers() {
        let mut s = IceSession::new(
            IceCredentials { ufrag: "abcd".into(), pwd: "0123456789012345678901".into() },
            true,
            Some(7),
        )
        .expect("session");
        // 未 start / 已 stop：没有任何定时器。
        assert_eq!(s.next_deadline_ms(1_000), None);
        s.started = true;
        // 刚进 Checking、还没有对：pion 的唯一预算 checking + 12 s。
        s.checking_since_ms = Some(1_000);
        assert_eq!(s.next_deadline_ms(1_000), Some(1_000 + CHECKING_TIMEOUT_MS));
        // 一个 Waiting 对 = 「当拍就要发」（`pump_checks` 的 Waiting 扫描无条件跑）。
        s.pairs.push(Pair {
            local: 0,
            remote: 0,
            state: PairState::Waiting,
            txn: None,
            attempts: 0,
            first_send_ms: 0,
            last_send_ms: 0,
            nominated: false,
            priority: 1,
        });
        assert_eq!(s.next_deadline_ms(5_000), Some(5_000));
        // InProgress 且有事务：RTO 200 ms 是唯一最早来源（比 12 s 预算早得多）。
        s.pairs[0].state = PairState::InProgress;
        s.pairs[0].txn = Some(TransactionId([1u8; 12]));
        s.pairs[0].last_send_ms = 9_900;
        assert_eq!(s.next_deadline_ms(9_900), Some(9_900 + CHECK_RTO_MS));
        assert_eq!(
            s.next_deadline_ms(9_900 + CHECK_RTO_MS - 1),
            Some(9_900 + CHECK_RTO_MS),
            "not yet due: the same absolute instant, never re-derived from `now`"
        );
        // 提名待发（controlling、无 selected、有 Succeeded 未提名、无提名在飞）
        // → 当拍（发送失败时该对没有 RTO，靠这一条保住 10 ms 级重试）。
        s.pairs[0].state = PairState::Succeeded;
        s.pairs[0].txn = None;
        assert_eq!(s.next_deadline_ms(20_000), Some(20_000));
        // 已有提名在飞 → 不再是「待发」；此时 checking 预算（13 s）比这个
        // 远期 RTO 更早 —— 取最小正是这个函数唯一的规则。
        s.pairs[0].nominated = true;
        s.pairs[0].state = PairState::InProgress;
        s.pairs[0].txn = Some(TransactionId([2u8; 12]));
        s.pairs[0].last_send_ms = 30_000;
        assert_eq!(s.next_deadline_ms(30_000), Some(1_000 + CHECKING_TIMEOUT_MS));
    }

    /// 选中之后的两级超时与 keepalive 的优先级（上游 `agent.go:553-579`）：
    /// keepalive 4 s < disconnected 6 s < failed 12 s；各自 one-shot 之后退出
    /// 候选集（否则事件驱动泵会一直对着一个已经发过事件的时刻空转）。
    #[test]
    fn next_deadline_selected_pair_keepalive_and_two_stage_timeouts() {
        let mut s = IceSession::new(
            IceCredentials { ufrag: "abcd".into(), pwd: "0123456789012345678901".into() },
            false,
            Some(7),
        )
        .expect("session");
        s.started = true;
        s.checking_since_ms = Some(1_000);
        s.selected = Some((0, [127, 0, 0, 1], 51_820));
        s.last_keepalive_ms = 10_000;
        s.last_inbound_ms = Some(10_000);
        assert_eq!(s.next_deadline_ms(10_000), Some(10_000 + KEEPALIVE_INTERVAL_MS));
        // keepalive 锚点推到 disconnected 之后：两级超时按 6 s / 12 s 出列。
        s.last_keepalive_ms = 20_000;
        assert_eq!(s.next_deadline_ms(10_000), Some(10_000 + DISCONNECTED_TIMEOUT_MS));
        // Disconnected 已发过一次 → 只剩 failed（disconnected + failed）。
        s.emitted_disconnected = true;
        assert_eq!(
            s.next_deadline_ms(10_000),
            Some(10_000 + DISCONNECTED_TIMEOUT_MS + FAILED_TIMEOUT_MS)
        );
        // Failed 也发过、并且不再有选中对 → 本会话没有任何待办定时器。
        s.emitted_failed = true;
        s.selected = None;
        assert_eq!(s.next_deadline_ms(10_000), None);
        // stop 之后一律 None（未 start 的会话同样是 None，见上一条用例）。
        s.emitted_disconnected = false;
        s.emitted_failed = false;
        s.selected = Some((0, [127, 0, 0, 1], 51_820));
        s.stop();
        assert_eq!(s.next_deadline_ms(10_000), None);
    }

    /// `N5d_ICE` 逐次/失败行改成每 peer 60 s 计数聚合：窗口内的 tx / rx /
    /// inbound-ok / timeout / reject 全部计数，窗口关闭一行的字段逐字钉住；
    /// 全零窗口不出行。
    #[test]
    fn check_aggregate_window_counts_tx_rx_and_inbound_successes() {
        let mut window = CheckAggWindow::default();
        window.record_tx(1_000);
        window.record_tx(1_500);
        window.record_rx(2_000);
        window.record_rx_req(3_000);
        window.record_timeout(3_500);
        window.record_rx_req_reject(4_000);
        assert_eq!(window.flush(60_999, "PPPPpeer"), None, "window still open");
        assert_eq!(
            window.flush(61_000, "PPPPpeer").as_deref(),
            Some("N5d_ICE|agg|peer=PPPPpeer|window_ms=60000|check_tx=2|check_rx=1|check_rx_req=1|check_timeout=1|rx_req_reject=1")
        );
        assert!(window.flush(61_001, "PPPPpeer").is_none(), "flushed window is empty");
        assert!(
            CheckAggWindow::default().flush(1_000_000, "PPPPpeer").is_none(),
            "an all-zero window emits nothing"
        );
    }

    /// 401/487 入站请求进 `rx_req_reject` 计数；成功请求进 `check_rx_req`；
    /// 只有非预期类型才逐条保留。
    #[test]
    fn bad_inbound_checks_stay_per_event_and_successes_only_count() {
        let mut s = IceSession::new(
            IceCredentials { ufrag: "abcd".into(), pwd: "0123456789012345678901".into() },
            true,
            Some(7),
        )
        .expect("session");
        s.set_peer_label("PPPPpeer");
        s.started = true;
        crate::hilog::test_capture_begin();
        s.log_inbound_check([127, 0, 0, 1], 1234, false, false, "none", false, "401", 1_000);
        s.log_inbound_check([127, 0, 0, 1], 1234, true, false, "none", false, "487", 1_100);
        s.log_inbound_check([127, 0, 0, 1], 1234, true, true, "controlling", false, "responded", 1_200);
        s.log_inbound_check([127, 0, 0, 1], 1234, true, true, "controlling", false, "unexpected", 1_300);
        let lines = crate::hilog::test_capture_take();
        let bad: Vec<&String> = lines
            .iter()
            .filter(|line| line.starts_with("N5d_ICE|check-rx-req|"))
            .collect();
        assert_eq!(bad.len(), 1, "only the unexpected inbound type is per event: {lines:?}");
        assert!(
            bad[0].starts_with("N5d_ICE|check-rx-req|peer=PPPPpeer|src=127.0.0.1:1234|user=ok|mi=ok|"),
            "{}",
            bad[0]
        );
        assert!(bad[0].contains("|action=unexpected|"), "{}", bad[0]);
        assert!(
            !lines.iter().any(|line| line.starts_with("N5d_ICE|agg|")),
            "no summary yet: {lines:?}"
        );
        assert_eq!(s.check_agg.rx_req, 1, "the successful request was counted");
        assert_eq!(s.check_agg.rx_req_reject, 2, "401/487 were counted as rejects");
    }

    /// timeout 只在「静默 ≥60 s 后的首次」或「状态变化的当拍」逐条；
    /// 其余全部进 10 s `check_timeout` 计数；有活动后静默计时重新开始。
    #[test]
    fn timeout_after_60s_silence_logs_first_then_counts_the_rest() {
        use crate::ice::ProtectedUdpFdSource;
        use std::net::UdpSocket;
        use std::os::fd::AsRawFd;

        let local_sock = UdpSocket::bind("127.0.0.1:0").expect("bind local");
        let provider = ProtectedUdpFdSource::new_with_fd(-1).expect("fd provider");
        provider.feed(local_sock.as_raw_fd()).expect("feed");
        let mut s = IceSession::new(
            IceCredentials { ufrag: "LOCALufragXXXXXX".into(), pwd: "0123456789012345678901".into() },
            true,
            Some(7),
        )
        .expect("session");
        s.set_peer_label("PPPPpeer");
        s.set_remote_credentials(IceCredentials {
            ufrag: "REMOTEufragXXXXX".into(),
            pwd: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef".into(),
        })
        .expect("remote");
        s.add_local_candidate(Candidate::host_candidate([127, 0, 0, 1], 0), &provider)
            .expect("local candidate");
        let peer = UdpSocket::bind("127.0.0.1:0").expect("peer");
        peer.set_nonblocking(true).expect("nonblocking");
        let port = peer.local_addr().expect("peer addr").port();
        s.add_remote_candidate(Candidate::host_candidate([127, 0, 0, 1], port));
        s.start().expect("start");
        s.last_inbound_ms = None;
        s.checking_since_ms = Some(0);

        crate::hilog::test_capture_begin();
        s.log_pair_failed(0, "rto-exhausted", 60_000);
        let lines = crate::hilog::test_capture_take();
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("N5d_ICE|check-timeout|")).count(),
            1,
            "first timeout after 60 s silence is per event: {lines:?}"
        );
        assert!(lines[0].contains("peer=PPPPpeer|local="), "{}", lines[0]);
        assert!(lines[0].contains("|remote="), "{}", lines[0]);
        assert!(lines[0].contains("reason=rto-exhausted"), "{}", lines[0]);

        crate::hilog::test_capture_begin();
        s.log_pair_failed(0, "rto-exhausted", 70_000);
        let lines = crate::hilog::test_capture_take();
        assert!(!lines.iter().any(|l| l.starts_with("N5d_ICE|check-timeout|")),
            "subsequent timeouts are counted, not per event: {lines:?}");
        assert_eq!(s.check_agg.timeout, 2);
        assert_eq!(s.check_agg.flush(119_999, "PPPPpeer"), None);
        assert_eq!(
            s.check_agg.flush(120_000, "PPPPpeer").as_deref(),
            Some("N5d_ICE|agg|peer=PPPPpeer|window_ms=60000|check_tx=0|check_rx=0|check_rx_req=0|check_timeout=2|rx_req_reject=0")
        );

        // Activity resets the silence clock; the next >=60 s silence logs once.
        s.touch_inbound(70_001);
        crate::hilog::test_capture_begin();
        s.log_pair_failed(0, "rto-exhausted", 130_001);
        let lines = crate::hilog::test_capture_take();
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("N5d_ICE|check-timeout|")).count(),
            1,
            "a new silence episode logs its first timeout: {lines:?}"
        );

        // A peer state change keeps the timeout per event even without silence.
        s.touch_inbound(130_002);
        s.note_peer_state_change();
        crate::hilog::test_capture_begin();
        s.log_pair_failed(0, "send-error", 130_003);
        let lines = crate::hilog::test_capture_take();
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("N5d_ICE|check-timeout|")).count(),
            1,
            "state-change timeout stays per event: {lines:?}"
        );
        assert!(lines[0].contains("reason=send-error"), "{}", lines[0]);
    }
}
