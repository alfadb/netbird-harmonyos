// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # relay_client — NetBird relay connection state machine (N13 increment C)
//!
//! The connection lifecycle on top of the N13-A pieces ([`crate::relay`]
//! codec, [`crate::ws`] client) and the management-derived configuration
//! (`network_map::RelayServers{urls, token_payload, token_signature}` — the
//! ONLY token source; the client never touches the relay shared secret).
//! Implementation basis: `docs/relay-client-spec-20260914.md` §1 (dial/URL),
//! §4 (OpenConn/Transport), §5 (keepalive), §6 (token refresh + reconnect
//! order), §7 (WG carrier shape) and `docs/n13-relay-increment-plan-20260914.md`
//! (no new crates, non `rel://`/`rels://` schemes fail-closed, no QUIC).
//!
//! ## Architecture (two layers, both deterministically testable)
//!
//! - **Worker** (`worker_main`): the connect POLICY. Token gate → dial round
//!   (fast reconnect to the last-good server first, then exponential backoff
//!   rounds of concurrent dials over the URL list, first success wins) →
//!   spawn a session → await its end → repeat. Only TCP/TLS dialing happens
//!   here, so the reported state machine reflects exactly the WINNING
//!   attempt.
//! - **Session** (`run_session`): one live connection attempt, sequentially:
//!   WS upgrade (`Handshaking`) → Auth frame + AuthResponse
//!   (`Authenticating`) → Ready loop that `select!`s inbound frames (a
//!   dedicated reader task owns `WsClient::read_message`, so a frame read is
//!   NEVER cancelled mid-parse — see `reader_loop`), commands (send /
//!   subscribe / graceful close) and clock deadlines (35s keepalive, token
//!   expiry, `OpenConn` 30s timeouts).
//!
//! ## Protocol v2 (peer-auth L4) — credential form is connection state
//!
//! A [`RelayCredential::Legacy`] HMAC token advertises protocol v1 and sends
//! the pre-v2 `Auth` frame byte for byte. A [`RelayCredential::Bound`]
//! Management token advertises v2 and sends the length-prefixed envelope with
//! a proof signed on EVERY dial over `(service=Relay, token, ts, dialed
//! host)`; it never dials v1 (spec §3.5, upstream `client.go:487-513`). The
//! server's AuthResponse version must not exceed the advertised one, and the
//! version it selects stamps every later frame of the session. A credential
//! refresh only replaces the stored value — the live session is NOT
//! reconnected (the protocol has no in-band re-auth).
//!
//! ## Fail-closed decisions (each is deliberate and documented)
//!
//! - **URL**: only `rel://`→ws and `rels://`→wss, path pinned `/relay`.
//!   Everything else (`quic://`, `turn://`, …) is a typed
//!   [`RelayClientError::UnsupportedUrl`] — no fallback, no downgrade.
//! - **TLS**: `rels://` WITHOUT a caller-supplied [`RelayTlsConnector`] is
//!   refused BEFORE dialing (`TlsRequired`) — a plaintext downgrade is
//!   impossible. This module does NOT decide certificate policy: the caller
//!   injects a connector built on their rustls config / trust root (same
//!   philosophy as the management-path `ca_pem` injection). The connector
//!   type-erases "TCP stream in → TLS stream out".
//! - **Token**: expiry is judged against the injected clock. An expired (or
//!   malformed) token NEVER reaches the wire: the worker holds in
//!   `Reconnecting` with class `TokenExpired` and dials nothing until
//!   [`RelayClient::update_credential`] supplies a fresh one (wakes instantly via
//!   a watch channel, otherwise re-checks on a bounded 60s cadence). While
//!   Ready, an expiring token CLOSES the session (fail-closed). This is
//!   STRICTER than upstream — NetBird keeps established sessions (the server
//!   verifies only at handshake, spec §6.1); the N13 plan §4 requires
//!   「凭据过期未刷新必须 fail-closed」 and this increment implements the
//!   strict reading. Recorded here as a deliberate deviation.
//! - **Liveness**: 35s without ANY inbound frame ⇒ session dead
//!   (`KeepaliveTimeout`) ⇒ reconnect. HealthChecks are answered with the
//!   exact `01 05` echo (§5); the client never initiates one (the server
//!   does, §5).
//! - **Stalled writes**: every relay write is bounded by [`WRITE_TIMEOUT`]
//!   (10s — upstream #8675 `dialer/ws/conn.go:17` and
//!   `dialer/quic/conn.go:22`): a peer that stops draining ends the
//!   session with `WriteTimeout`, the socket is dropped and the client
//!   redials instead of parking forever. The reader task's `JoinHandle` is
//!   owned by the session (`ReaderTask`), so no reader — and therefore no
//!   socket — outlives a session that is stopped/aborted.
//! - **Oversized frames**: a WS message > 8820 is a hard typed error ending
//!   the session (increment-A decision inherited from `ws.rs`, not silently
//!   dropped); outbound payloads exceeding the Transport ceiling are
//!   rejected at the handle BEFORE any wire byte.
//! - **Network switch**: [`RelayClient::network_changed`] synchronously bumps
//!   the network generation AND retires the live session's submission entry,
//!   under the SAME mutex that [`RelayClient::send_to_peer`] re-checks
//!   readiness and enqueues under — so once it returns, no new WG datagram
//!   can enter the old session, even while the reported state still says
//!   `Ready` (the worker's abort/redial runs later). Already-enqueued
//!   commands are NOT recalled: this is an entry-point fence, not a drain
//!   (bytes already in the old session's queue or on the kernel path are out
//!   of scope — no byte-level retraction). The next session accepts traffic
//!   only once it is really Ready, and it is published under the generation
//!   its dial round started in, so a stale (old-network or superseded)
//!   publisher can neither reopen an old sender nor clear a newer session.
//! - **Offline destinations**: `PeersWentOffline` marks the peer offline; a
//!   `send_to_peer` to a known-offline peer is refused LOCALLY
//!   (`PeerOffline`) so it is never misreported as delivered. The relay
//!   protocol has no delivery ack (§4.2: silent server-side drop) — `Ok`
//!   from `send_to_peer` therefore means "handed to the relay server",
//!   never "delivered"; server-side drops are only observable out-of-band
//!   (the test server counts them in `transports_dropped_offline`).
//! - **Backoff**: exactly `2s, 4s, 8s, 16s, 32s, 60s, 60s, …` with NO
//!   jitter (upstream randomizes) — deterministic so tests can pin the
//!   exact sequence; recorded as a deliberate deviation.
//! - **URL waves**: at most the first [`MAX_CONCURRENT_URLS`] entries of the
//!   list are dialed per round (upstream cap; the managed instance has 1).
//!
//! ## Time injection
//!
//! [`RelayClock`] is the single seam: `now()` (monotonic), `unix_now()`
//! (token expiry domain) and `sleep_until()` (the only sleep primitive in
//! this module). Production wires [`SystemClock`] (tokio sleep + system
//! time); tests wire [`VirtualClock`], whose time moves ONLY when the test
//! calls [`VirtualClock::advance`] — so "35s 判死", the 8s auth budget and
//! the exact backoff sequence are asserted with zero real waiting and no
//! sleep-masked races. Every session-level wait is bounded (a clock deadline)
//! and cancellable (drop / `stop()` / token-watch wake). The ONE deliberate
//! exception is [`WRITE_TIMEOUT`]: the socket write deadline models upstream's
//! wall-clock timer on a stream that may not be draining at all, so it uses
//! tokio's timer — the unit test drives it with `tokio::time::pause()`.
//!
//! ## Increment-D integration points (carrier for WG)
//!
//! D maps the relay stream onto WG the way upstream wgProxy maps it onto a
//! fake UDP endpoint (spec §7.1):
//! 1. on peer (re)config: `client.open_conn(&peer_id).await` — blocks until
//!    `PeersOnline` (30s typed timeout, §4.1);
//! 2. WG bind write path → `client.send_to_peer(&peer_id, packet)` (payload
//!    ceiling [`MAX_TRANSPORT_PAYLOAD`] = 8782, spec §7.2 MTU arithmetic);
//! 3. pump task: `while let Some((sender, packet)) = client.recv().await`
//!    → feed WG (the 36B field of a received Transport frame is the SENDER
//!    id, §4.2 receive-side semantics);
//! 4. `client.state()` / `client.stats()` for the connector snapshot;
//!    `client.update_token(...)` from every new Sync `RelayServers`.
//! TODO(increment D): real [`RelayTlsConnector`] (rustls + management-injected
//! CA) is provided by the connector. Presence/subscription state does NOT
//! survive a reconnect — D must re-`open_conn` after observing Ready again.
//! Relay TCP now uses a per-dial shell-protected fd. Relay host resolution
//! still uses the platform resolver; protected-socket DNS is a later task.
//!
//! ## Increment-D2: the WG bearer (shipped — `RelayWgCarrier`)
//!
//! The D2 write side is [`RelayWgCarrier`]: one lane = one remote peer, the
//! device's egress-carrier seam delivers encapsulated WG datagrams straight
//! into [`RelayClient::send_to_peer`]. MTU registration (spec §7.2): the
//! Transport frame adds 38B (2B header + 36B id), WS adds 2–4B + 4B mask,
//! then TLS/TCP/IP — typical ≈44–46B per packet; the per-packet ceiling is
//! [`MAX_TRANSPORT_PAYLOAD`] = 8782 (8820 − 38), refused typed as
//! `FrameTooLarge` BEFORE any wire byte. The default WG MTU 1280 (upstream
//! `iface.DefaultMTU`) encapsulates to ≈1326B, and even the largest MTU this
//! platform accepts (1500 → ≈1546B) stays far inside the ceiling. The read side stays
//! [`RelayClient::recv`] → `(sender PeerId, datagram)`; the connector's
//! relay-carrier pump reverses the sender id to the WG public key and
//! feeds the device through its carrier-ingress seam (the matching rule is
//! documented in `crate::wg_device`, N13-D2).
//!
//! ## Sensitive discipline
//!
//! Token signature/payload bytes never appear in `Debug`/logs/errors
//! (`AuthToken` is REDACTED at the codec layer; this module stores it
//! opaquely and its `Debug` output carries counters, URLs and shape tokens
//! only). Tests use fabricated values exclusively.

use std::collections::HashMap;
use std::fmt;
use std::future::{poll_fn, Future};
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(not(target_env = "ohos"))]
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};

use crate::hilog::emit;
use crate::peer_auth::{build_proof_message, PeerAuthKey, SERVICE_RELAY};
use crate::relay::{
    encode_proof_extension, AuthToken, BoundAuthToken, Frame, PeerId, ProtocolVersion, RelayError,
    RelayProof, HEADER_LEN, MAX_MESSAGE_SIZE, MSG_AUTH, MSG_AUTH_RESPONSE, PEER_ID_SIZE,
};
use crate::ws::{client_handshake, random_sec_websocket_key, WsClient, WsError, WsMessage};

// ---------------------------------------------------------------------------
// constants (spec-anchored)
// ---------------------------------------------------------------------------

/// The only WS path a NetBird relay serves (§1.1, `WebSocketURLPath`).
pub const RELAY_WS_PATH: &str = "/relay";

/// §5: client-side receive death — 35s without inbound ⇒ dead.
pub const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(35);
/// §1.5: `serverResponseTimeout` for the AuthResponse (8s).
pub const AUTH_RESPONSE_TIMEOUT: Duration = Duration::from_secs(8);
/// §1.5: `DefaultConnectionTimeout` dial budget (applied per dial phase).
pub const DIAL_TIMEOUT: Duration = Duration::from_secs(30);
/// §4.1: `OpenConnectionTimeout` — wait for `PeersOnline` (30s), then
/// unsubscribe and fail typed.
pub const OPEN_CONN_TIMEOUT: Duration = Duration::from_secs(30);
/// §6.2: reconnect backoff base (2s, ×2 per round).
pub const BACKOFF_INITIAL: Duration = Duration::from_secs(2);
/// §6.2: backoff cap (`defaultMaxBackoffInterval`).
pub const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// §6.2: `maxConcurrentServers` — concurrent dials per round, first win.
pub const MAX_CONCURRENT_URLS: usize = 7;

/// Per-write deadline on the relay socket (upstream #8675, v0.84.0):
/// `shared/relay/client/dialer/ws/conn.go:17` — `const writeTimeout = 10 *
/// time.Second` — with the SAME 10s deadline on the QUIC conn
/// (`dialer/quic/conn.go:22`). Upstream arms `AfterFunc(writeTimeout,
/// closeOnWriteTimeout)` (`ws/conn.go:46`, `quic/conn.go:52`) and CLOSES the
/// connection when a write stalls; here a write that cannot complete in 10s
/// ends the session typed ([`RelayErrorClass::WriteTimeout`]) and the client
/// redials instead of pinning the reader task and the socket forever.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Transport frame fixed overhead: 2B header + 36B dst/sender id (§2.5).
pub const TRANSPORT_FRAME_OVERHEAD: usize = HEADER_LEN + PEER_ID_SIZE;

/// Max payload bytes one `send_to_peer` may carry (8820 − 38).
pub const MAX_TRANSPORT_PAYLOAD: usize = MAX_MESSAGE_SIZE - TRANSPORT_FRAME_OVERHEAD;

const CMD_CAP: usize = 128;
const SESSION_MSG_CAP: usize = 128;
/// Session→reader I/O queue: strictly larger than [`CMD_CAP`], so a full
/// I/O queue is unreachable while the command queue exists.
const IO_CAP: usize = 256;
const INBOUND_CAP: usize = 256;
const STATE_HISTORY_CAP: usize = 64;
const BACKOFF_LOG_CAP: usize = 256;
/// Bounded re-check cadence while fail-closed on an expired token.
const TOKEN_RECHECK_INTERVAL: Duration = BACKOFF_MAX;

/// Exact reconnect backoff sequence: `2s, 4s, 8s, 16s, 32s, 60s, 60s, …`
/// (§6.2 shape; deterministic — NO jitter, so tests pin the exact sequence;
/// upstream randomizes, recorded as a deliberate deviation).
pub fn backoff_delay(round: u32) -> Duration {
    let secs = 2u64 << round.min(5); // 2,4,8,16,32,64…
    Duration::from_secs(secs.min(BACKOFF_MAX.as_secs()))
}

// ---------------------------------------------------------------------------
// clock seam — the single time primitive of this module
// ---------------------------------------------------------------------------

/// Injectable clock/sleep seam. EVERY wait in this module's connection logic
/// goes through `sleep_until`; `now()` and `unix_now()` back the
/// keepalive/backoff and token-expiry arithmetic respectively. The single
/// exception is [`WRITE_TIMEOUT`] (a wall-clock socket deadline — tokio's
/// timer), see the module docs.
pub trait RelayClock: Send + Sync + 'static {
    /// Monotonic logical time (keepalive deadlines, backoff, budgets).
    fn now(&self) -> Instant;
    /// Unix seconds (token payload domain, §3.3).
    fn unix_now(&self) -> u64;
    /// The ONLY sleep primitive. Cancellable by dropping the future.
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// Production clock: monotonic `Instant`, system Unix time, tokio sleep.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl RelayClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn unix_now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)))
    }
}

/// Manually advanced virtual clock for deterministic tests: time moves ONLY
/// in `advance()`, `sleep_until` parks until virtual time passes the
/// deadline — "35s 判死" and backoff sequences are driven with zero real
/// waiting. Not used by any production path.
#[derive(Clone)]
pub struct VirtualClock {
    inner: Arc<Mutex<VirtualInner>>,
}

impl Default for VirtualClock {
    fn default() -> Self {
        VirtualClock::new(0)
    }
}

struct VirtualInner {
    /// Virtual monotonic time; starts at the real `Instant::now()` base so
    /// it can never travel backwards relative to the process.
    now: Instant,
    start: Instant,
    unix_base: u64,
    next_id: u64,
    /// `(id, deadline, waker)` — woken once virtual time passes `deadline`.
    waiters: Vec<(u64, Instant, std::task::Waker)>,
}

impl VirtualClock {
    /// `unix_base` = fabricated "epoch second" at virtual time zero (tests
    /// align it with their fabricated token payloads).
    pub fn new(unix_base: u64) -> Self {
        let now = Instant::now();
        VirtualClock {
            inner: Arc::new(Mutex::new(VirtualInner {
                now,
                start: now,
                unix_base,
                next_id: 0,
                waiters: Vec::new(),
            })),
        }
    }

    /// Advance virtual time; wakes every sleeper whose deadline is reached.
    pub fn advance(&self, by: Duration) {
        let due: Vec<std::task::Waker> = {
            let mut inner = self.inner.lock().expect("virtual clock lock");
            inner.now += by;
            let now = inner.now;
            let mut due = Vec::new();
            inner.waiters.retain(|(_, deadline, waker)| {
                if *deadline <= now {
                    due.push(waker.clone());
                    false
                } else {
                    true
                }
            });
            due
        };
        for waker in due {
            waker.wake();
        }
    }
}

impl VirtualInner {
    fn unix_now(&self) -> u64 {
        self.unix_base + self.now.duration_since(self.start).as_secs()
    }
}

impl RelayClock for VirtualClock {
    fn now(&self) -> Instant {
        self.inner.lock().expect("virtual clock lock").now
    }
    fn unix_now(&self) -> u64 {
        self.inner.lock().expect("virtual clock lock").unix_now()
    }
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(VirtualSleep { clock: self.clone(), deadline, id: None })
    }
}

/// Parked virtual sleep: registers a waker keyed by a unique id, removes it
/// on drop — no stale entry ever wakes anything.
struct VirtualSleep {
    clock: VirtualClock,
    deadline: Instant,
    id: Option<u64>,
}

impl Future for VirtualSleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = &mut *self;
        let mut inner = this.clock.inner.lock().expect("virtual clock lock");
        if inner.now >= this.deadline {
            if let Some(id) = this.id.take() {
                inner.waiters.retain(|(wid, _, _)| *wid != id);
            }
            return Poll::Ready(());
        }
        match this.id {
            Some(id) => {
                if let Some(slot) = inner.waiters.iter_mut().find(|(wid, _, _)| *wid == id) {
                    slot.2 = cx.waker().clone();
                }
            }
            None => {
                let id = inner.next_id;
                inner.next_id += 1;
                inner.waiters.push((id, this.deadline, cx.waker().clone()));
                this.id = Some(id);
            }
        }
        Poll::Pending
    }
}

impl Drop for VirtualSleep {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let mut inner = self.clock.inner.lock().expect("virtual clock lock");
            inner.waiters.retain(|(wid, _, _)| *wid != id);
        }
    }
}

// ---------------------------------------------------------------------------
// URL parsing — rel/rels only, fail-closed on everything else
// ---------------------------------------------------------------------------

/// Parsed relay server URL. `rel://host[:port]` ⇒ ws (default port 80),
/// `rels://host[:port]` ⇒ wss (default port 443); path is always
/// [`RELAY_WS_PATH`] (§1.1). Any other scheme is a typed failure — never a
/// silent fallback or downgrade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayUrl {
    scheme: RelayScheme,
    /// Host without brackets (IPv6 literals keep their colons).
    host: String,
    port: u16,
}

/// URL scheme of the managed relay list (§1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayScheme {
    /// `rel://` → plain `ws://`.
    Rel,
    /// `rels://` → `wss://` (TLS via the injected connector).
    Rels,
}

impl RelayScheme {
    fn config_name(self) -> &'static str {
        match self {
            RelayScheme::Rel => "rel",
            RelayScheme::Rels => "rels",
        }
    }
    fn ws_name(self) -> &'static str {
        match self {
            RelayScheme::Rel => "ws",
            RelayScheme::Rels => "wss",
        }
    }
}

impl RelayUrl {
    /// Parse a managed `rel://`/`rels://` URL. Fail-closed: unsupported
    /// schemes and malformed hosts/ports are typed errors (`reason` is a
    /// stable shape token).
    pub fn parse(input: &str) -> Result<RelayUrl, RelayClientError> {
        let (scheme_str, rest) = input
            .split_once("://")
            .ok_or(RelayClientError::UnsupportedUrl { reason: "missing-scheme-separator" })?;
        let scheme = match scheme_str.to_ascii_lowercase().as_str() {
            // URL schemes are ASCII case-insensitive (Go url.Parse lowercases).
            "rel" => RelayScheme::Rel,
            "rels" => RelayScheme::Rels,
            _ => return Err(RelayClientError::UnsupportedUrl { reason: "scheme" }),
        };
        // Authority only. The relay path is pinned to /relay upstream, so a
        // URL carrying its own path/query/fragment/userinfo is rejected
        // instead of silently ignored.
        if rest.is_empty() {
            return Err(RelayClientError::UnsupportedUrl { reason: "host-empty" });
        }
        if !rest.is_ascii() {
            return Err(RelayClientError::UnsupportedUrl { reason: "not-ascii" });
        }
        if rest.contains(['/', '?', '#']) {
            return Err(RelayClientError::UnsupportedUrl { reason: "path-not-allowed" });
        }
        if rest.contains('@') {
            return Err(RelayClientError::UnsupportedUrl { reason: "userinfo-not-allowed" });
        }
        let (host, port_str) = if let Some(stripped) = rest.strip_prefix('[') {
            // Bracketed IPv6 literal: `[h:h:h][:port]`.
            let close =
                stripped.find(']').ok_or(RelayClientError::UnsupportedUrl { reason: "host" })?;
            let host = &stripped[..close];
            let after = &stripped[close + 1..];
            let port_str = match after.strip_prefix(':') {
                Some(p) => Some(p),
                None if after.is_empty() => None,
                None => return Err(RelayClientError::UnsupportedUrl { reason: "host" }),
            };
            (host.to_string(), port_str)
        } else {
            match rest.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p)),
                None => (rest.to_string(), None),
            }
        };
        if host.is_empty() || host.bytes().any(|b| b <= 0x20 || b == 0x7f) {
            return Err(RelayClientError::UnsupportedUrl { reason: "host" });
        }
        let port = match port_str {
            None => match scheme {
                // §1.1: no relay-specific default upstream — fall to the
                // ws/wss protocol defaults 80/443.
                RelayScheme::Rel => 80,
                RelayScheme::Rels => 443,
            },
            Some(p) => {
                if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(RelayClientError::UnsupportedUrl { reason: "port" });
                }
                let n: u32 = p
                    .parse()
                    .map_err(|_| RelayClientError::UnsupportedUrl { reason: "port-range" })?;
                if n == 0 || n > u16::MAX as u32 {
                    return Err(RelayClientError::UnsupportedUrl { reason: "port-range" });
                }
                n as u16
            }
        };
        Ok(RelayUrl { scheme, host, port })
    }

    pub fn scheme(&self) -> RelayScheme {
        self.scheme
    }

    /// True when the URL requires TLS (`rels://`).
    pub fn is_tls(&self) -> bool {
        self.scheme == RelayScheme::Rels
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// `Host:` header value and TCP dial target form.
    pub fn host_header(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The mapped WS URL (§1.1 mapping; display/diagnostics).
    pub fn ws_url(&self) -> String {
        format!("{}://{}", self.scheme.ws_name(), self.host_header())
    }

    /// Canonical managed form `rel://host:port` / `rels://host:port`
    /// (reported as the effective relay URL in stats).
    pub fn config_string(&self) -> String {
        format!("{}://{}", self.scheme.config_name(), self.host_header())
    }
}

impl fmt::Display for RelayUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.config_string())
    }
}

// ---------------------------------------------------------------------------
// errors — typed, shape-only (never token content)
// ---------------------------------------------------------------------------

/// Compact error class for stats snapshots (`last_error_class`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayErrorClass {
    Url,
    TlsRequired,
    /// TLS handshake/record-layer failure AFTER a connector was supplied
    /// (N13-D1: bad certificate, alert, truncated handshake). Distinct from
    /// [`RelayErrorClass::TlsRequired`] which marks the fail-closed "no TLS
    /// connector / no trust root" refusal.
    Tls,
    Dial,
    DialTimeout,
    WsHandshake,
    Ws,
    Codec,
    FrameTooLarge,
    AuthRejected,
    AuthTimeout,
    AuthProtocol,
    ServerClosed,
    Io,
    KeepaliveTimeout,
    /// A socket write did not complete within [`WRITE_TIMEOUT`] (upstream
    /// #8675 write deadline): the session is dead and redials.
    WriteTimeout,
    TokenExpired,
    ConnectionLost,
    OpenConnTimeout,
    SubscribeDuplicate,
    PeerOffline,
    Backpressured,
    NotReady,
    Stopped,
}

/// Typed failure of every client path (§2: 「任何一步失败 → 类型化错误」).
/// `Debug`/`Display` carry shape tokens and public values only — never
/// token bytes (pinned by the sensitive-discipline test below).
#[derive(Debug)]
pub enum RelayClientError {
    /// Non-`rel`/`rels` scheme or malformed URL — fail-closed, no fallback.
    UnsupportedUrl { reason: &'static str },
    /// `rels://` dialed without a caller-supplied TLS connector — refused
    /// BEFORE any wire byte (no plaintext downgrade). Also the typed refusal
    /// when a connector could not be built (empty/unusable injected root
    /// set) or the SNI name is unusable.
    TlsRequired,
    /// The TLS layer failed while it was in use (N13-D1): handshake alert,
    /// unparseable records, truncated transport. The wire TLS bytes may
    /// already have flown — this is never a downgrade to plaintext.
    Tls(io::Error),
    /// TCP dial failure.
    Dial(io::Error),
    /// A dial/handshake/auth phase exceeded its injected-clock budget.
    Timeout(RelayErrorClass),
    /// WS upgrade failure.
    Ws(WsError),
    /// Relay frame codec failure.
    Codec(RelayError),
    /// Server closed without answering Auth (spec §3.4: silent close).
    AuthRejected,
    /// No AuthResponse within [`AUTH_RESPONSE_TIMEOUT`].
    AuthTimeout,
    /// Server's first frame was not an AuthResponse (protocol violation).
    AuthProtocol,
    /// Server ended the connection (relay Close / WS close).
    ServerClosed,
    /// 35s without any inbound frame (§5 keepalive death).
    KeepaliveTimeout,
    /// Token expired/malformed — fail-closed, nothing was sent or dialed.
    TokenExpired,
    /// The session ended while this operation was in flight.
    ConnectionLost,
    /// `open_conn` waited 30s without `PeersOnline` (§4.1; unsubscribed).
    OpenConnTimeout,
    /// A subscribe for this peer is already pending (upstream
    /// "already waiting", §4.1).
    SubscribeDuplicate,
    /// Destination is known-offline (`PeersWentOffline`) — refused locally,
    /// never misreported as delivered.
    PeerOffline(PeerId),
    /// Outbound queue full (upstream drops under backpressure, §4.2).
    Backpressured,
    /// Operation attempted while not `Ready` (e.g. unauthenticated).
    NotReady { state: RelayState },
    /// Client stopped.
    Stopped,
    /// Payload would exceed the Transport frame ceiling.
    FrameTooLarge { limit: usize, got: usize },
}

impl RelayClientError {
    /// Stats-facing class of this error.
    pub fn class(&self) -> RelayErrorClass {
        match self {
            RelayClientError::UnsupportedUrl { .. } => RelayErrorClass::Url,
            RelayClientError::TlsRequired => RelayErrorClass::TlsRequired,
            RelayClientError::Tls(_) => RelayErrorClass::Tls,
            RelayClientError::Dial(_) => RelayErrorClass::Dial,
            RelayClientError::Timeout(c) => *c,
            RelayClientError::Ws(_) => RelayErrorClass::Ws,
            RelayClientError::Codec(_) => RelayErrorClass::Codec,
            RelayClientError::AuthRejected => RelayErrorClass::AuthRejected,
            RelayClientError::AuthTimeout => RelayErrorClass::AuthTimeout,
            RelayClientError::AuthProtocol => RelayErrorClass::AuthProtocol,
            RelayClientError::ServerClosed => RelayErrorClass::ServerClosed,
            RelayClientError::KeepaliveTimeout => RelayErrorClass::KeepaliveTimeout,
            RelayClientError::TokenExpired => RelayErrorClass::TokenExpired,
            RelayClientError::ConnectionLost => RelayErrorClass::ConnectionLost,
            RelayClientError::OpenConnTimeout => RelayErrorClass::OpenConnTimeout,
            RelayClientError::SubscribeDuplicate => RelayErrorClass::SubscribeDuplicate,
            RelayClientError::PeerOffline(_) => RelayErrorClass::PeerOffline,
            RelayClientError::Backpressured => RelayErrorClass::Backpressured,
            RelayClientError::NotReady { .. } => RelayErrorClass::NotReady,
            RelayClientError::Stopped => RelayErrorClass::Stopped,
            RelayClientError::FrameTooLarge { .. } => RelayErrorClass::FrameTooLarge,
        }
    }
}

impl fmt::Display for RelayClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RelayClientError::UnsupportedUrl { reason } => {
                write!(f, "relay url unsupported (fail-closed): {reason}")
            }
            RelayClientError::TlsRequired => {
                write!(f, "rels:// without a usable TLS connector/root — refusing plaintext downgrade")
            }
            RelayClientError::Tls(e) => write!(f, "relay tls layer failed: {e}"),
            RelayClientError::Dial(e) => write!(f, "relay tcp dial failed: {e}"),
            RelayClientError::Timeout(c) => write!(f, "relay phase timed out: {c:?}"),
            RelayClientError::Ws(e) => write!(f, "relay ws error: {e}"),
            RelayClientError::Codec(e) => write!(f, "relay codec error: {e}"),
            RelayClientError::AuthRejected => write!(f, "relay auth rejected (silent close, §3.4)"),
            RelayClientError::AuthTimeout => write!(f, "relay auth response timeout"),
            RelayClientError::AuthProtocol => {
                write!(f, "relay auth answered with a non-AuthResponse frame")
            }
            RelayClientError::ServerClosed => write!(f, "relay server ended the connection"),
            RelayClientError::KeepaliveTimeout => {
                write!(f, "relay keepalive timeout (35s no inbound)")
            }
            RelayClientError::TokenExpired => write!(f, "relay token expired — fail-closed"),
            RelayClientError::ConnectionLost => write!(f, "relay session lost mid-operation"),
            RelayClientError::OpenConnTimeout => {
                write!(f, "relay open_conn timeout (30s no PeersOnline)")
            }
            RelayClientError::SubscribeDuplicate => {
                write!(f, "relay subscribe already pending for peer")
            }
            RelayClientError::PeerOffline(_) => {
                write!(f, "relay destination peer is offline (refused locally)")
            }
            RelayClientError::Backpressured => {
                write!(f, "relay outbound queue full (dropped, upstream semantics)")
            }
            RelayClientError::NotReady { state } => {
                write!(f, "relay client not ready: state {state:?}")
            }
            RelayClientError::Stopped => write!(f, "relay client stopped"),
            RelayClientError::FrameTooLarge { limit, got } => {
                write!(f, "relay transport payload makes a {got}-byte frame, ceiling {limit}")
            }
        }
    }
}

impl std::error::Error for RelayClientError {}

/// Equality by kind: exact for shape-data variants, kind-only for the
/// `io::Error`/`WsError` carriers (they expose no structural equality).
/// Exists for typed assertions in tests and diagnostics.
impl PartialEq for RelayClientError {
    fn eq(&self, other: &Self) -> bool {
        use RelayClientError as E;
        match (self, other) {
            (E::UnsupportedUrl { reason: a }, E::UnsupportedUrl { reason: b }) => a == b,
            (E::TlsRequired, E::TlsRequired) => true,
            (E::Tls(a), E::Tls(b)) => a.kind() == b.kind(),
            (E::Dial(a), E::Dial(b)) => a.kind() == b.kind(),
            (E::Timeout(a), E::Timeout(b)) => a == b,
            (E::Ws(_), E::Ws(_)) => true,
            (E::Codec(a), E::Codec(b)) => a == b,
            (E::AuthRejected, E::AuthRejected) => true,
            (E::AuthTimeout, E::AuthTimeout) => true,
            (E::AuthProtocol, E::AuthProtocol) => true,
            (E::ServerClosed, E::ServerClosed) => true,
            (E::KeepaliveTimeout, E::KeepaliveTimeout) => true,
            (E::TokenExpired, E::TokenExpired) => true,
            (E::ConnectionLost, E::ConnectionLost) => true,
            (E::OpenConnTimeout, E::OpenConnTimeout) => true,
            (E::SubscribeDuplicate, E::SubscribeDuplicate) => true,
            (E::PeerOffline(a), E::PeerOffline(b)) => a == b,
            (E::Backpressured, E::Backpressured) => true,
            (E::NotReady { state: a }, E::NotReady { state: b }) => a == b,
            (E::Stopped, E::Stopped) => true,
            (E::FrameTooLarge { limit: a, got: b }, E::FrameTooLarge { limit: c, got: d }) => {
                a == c && b == d
            }
            _ => false,
        }
    }
}

impl Eq for RelayClientError {}

fn ws_error_class(e: &WsError) -> RelayErrorClass {
    match e {
        WsError::Eof | WsError::AlreadyClosed => RelayErrorClass::ServerClosed,
        WsError::MessageTooLarge(_) => RelayErrorClass::FrameTooLarge,
        WsError::Io(_) => RelayErrorClass::Io,
        _ => RelayErrorClass::Ws,
    }
}

// ---------------------------------------------------------------------------
// token expiry judgement
// ---------------------------------------------------------------------------

/// Judgement of the current token against the clock (task §6: 「距过期多久」).
/// Boundary rule (fail-closed, documented): the payload IS the expiry
/// second, so `unix_now >= expires_at` is already Expired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenValidity {
    /// No token stored (cannot happen after `start`; completeness).
    Missing,
    /// Payload is not ASCII digits — unusable, fail-closed like expired.
    Malformed,
    Valid {
        /// Payload value (Unix seconds, §3.3).
        expires_at_unix: u64,
        /// `expires_at_unix − unix_now`.
        remaining: Duration,
    },
    Expired {
        /// `unix_now − expires_at_unix` (0 exactly at the boundary).
        expired_for: Duration,
    },
}

/// Parse the expiry second out of the token payload (ASCII Unix seconds,
/// §3.3). `None` = malformed/empty/non-numeric payload.
pub fn token_expiry_unix(token: &AuthToken) -> Option<u64> {
    let bytes = token.to_bytes();
    let payload = &bytes[1 + crate::relay::TOKEN_SIGNATURE_LEN..];
    let text = std::str::from_utf8(payload).ok()?;
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

pub fn token_validity(token: &AuthToken, unix_now: u64) -> TokenValidity {
    match token_expiry_unix(token) {
        None => TokenValidity::Malformed,
        Some(expires_at) => {
            if unix_now >= expires_at {
                TokenValidity::Expired { expired_for: Duration::from_secs(unix_now - expires_at) }
            } else {
                TokenValidity::Valid {
                    expires_at_unix: expires_at,
                    remaining: Duration::from_secs(expires_at - unix_now),
                }
            }
        }
    }
}

/// Token validity of EITHER credential form: the legacy ASCII payload parse
/// or the bound token's `expiry u64be` (`token.go:25-29`). The gate itself is
/// form-independent — an expired credential never reaches the wire.
pub fn credential_validity(credential: &RelayCredential, unix_now: u64) -> TokenValidity {
    match credential.expiry_unix() {
        None => TokenValidity::Malformed,
        Some(expires_at) => {
            if unix_now >= expires_at {
                TokenValidity::Expired { expired_for: Duration::from_secs(unix_now - expires_at) }
            } else {
                TokenValidity::Valid {
                    expires_at_unix: expires_at,
                    remaining: Duration::from_secs(expires_at - unix_now),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// stream / dial / TLS seams
// ---------------------------------------------------------------------------

/// Type-erased transport stream: what the dialer hands back and the WS layer
/// consumes (tokio `TcpStream` in production, in-memory duplex in tests).
pub trait RelayStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static> RelayStream for T {}

pub type BoxStream = Box<dyn RelayStream>;

/// Dial seam: open the raw transport stream for one parsed URL (TCP today;
/// TLS wrapping for `rels://` is applied by the caller-supplied
/// [`RelayTlsConnector`]). The returned future must own its inputs
/// (`'static`). Production: [`ProtectedRelayDialer`]; host tests may inject
/// scripted/in-memory dialers or [`TcpDialer`].
pub trait RelayDialer: Send + Sync + 'static {
    fn dial(
        &self,
        url: &RelayUrl,
    ) -> Pin<Box<dyn Future<Output = Result<BoxStream, RelayClientError>> + Send>>;
}

/// Production dialer. Every attempt requests a fresh TCP fd with
/// `purpose=relay`; a missing, rejected or timed-out supply fails closed.
#[derive(Clone, Default)]
pub struct ProtectedRelayDialer {
    supply: Option<Arc<crate::socket_supply::SocketSupply>>,
}

impl ProtectedRelayDialer {
    pub fn new(supply: Option<Arc<crate::socket_supply::SocketSupply>>) -> Self {
        Self { supply }
    }
}

impl RelayDialer for ProtectedRelayDialer {
    fn dial(
        &self,
        url: &RelayUrl,
    ) -> Pin<Box<dyn Future<Output = Result<BoxStream, RelayClientError>> + Send>> {
        let supply = self.supply.clone();
        let host = url.host.clone();
        let port = url.port;
        Box::pin(async move {
            let supply = supply.ok_or_else(|| RelayClientError::Dial(io::Error::other("no-protected-socket")))?;
            let ip = crate::protected_dns::resolve(&host, &supply)
                .await.map_err(RelayClientError::Dial)?;
            let addr = std::net::SocketAddr::V4(std::net::SocketAddrV4::new(ip, port));
            let source = crate::mgmtsock::ProtectedSocketFdSource::new_with_fd(-1)
                .expect("empty tcp source");
            source.attach_supply(supply, crate::socket_supply::Purpose::Relay);
            crate::mgmtsock::connect_protected(&source, addr)
                .await
                .map(|stream| Box::new(stream) as BoxStream)
                .map_err(|err| RelayClientError::Dial(io::Error::other(err)))
        })
    }
}

/// Bare TCP dialer for explicit host-test injection only. Never injected by
/// the production connector or by `RelayClientConfig::new`.
#[cfg(not(target_env = "ohos"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TcpDialer;

#[cfg(not(target_env = "ohos"))]
impl RelayDialer for TcpDialer {
    fn dial(
        &self,
        url: &RelayUrl,
    ) -> Pin<Box<dyn Future<Output = Result<BoxStream, RelayClientError>> + Send>> {
        let target = (url.host.clone(), url.port);
        Box::pin(async move {
            TcpStream::connect(target)
                .await
                .map(|s| Box::new(s) as BoxStream)
                .map_err(RelayClientError::Dial)
        })
    }
}

/// TLS seam: wrap an established TCP stream for `server_name` (SNI, §1.4).
/// The IMPLEMENTATION owns the rustls config and the trust root — this
/// module never decides certificate policy (management-path `ca_pem`
/// philosophy). The production connector is
/// [`RustlsRelayTlsConnector`] (N13-D1); tests inject in-memory
/// connectors.
pub trait RelayTlsConnector: Send + Sync + 'static {
    fn connect(
        &self,
        stream: BoxStream,
        server_name: String,
    ) -> Pin<Box<dyn Future<Output = Result<BoxStream, RelayClientError>> + Send>>;
}

// ---------------------------------------------------------------------------
// production TLS connector (N13-D1): rustls, injected trust root ONLY
// ---------------------------------------------------------------------------

/// TLS read/write scratch chunk. One TLS record is ≤ 16 KiB of plaintext
/// plus overhead; `read_tls` buffers partial input, so an undersized chunk
/// only means the remainder is fed on the next poll.
const TLS_CHUNK: usize = 16_384;

/// Production [`RelayTlsConnector`] for `rels://`: rustls (ring provider)
/// trusting EXACTLY the caller-injected PEM root set — the same 「注入信任
/// 根、不读系统库」philosophy as the management/gRPC path (`crate::grpc`,
/// `crate::management`). There is no fallback store of any kind: an empty
/// or unparseable root set fails construction CLOSED with
/// [`RelayClientError::TlsRequired`], so a `rels://` URL can never degrade
/// to plaintext (T0 Q3 / N13 plan §3.4 fail-closed rule).
pub struct RustlsRelayTlsConnector {
    /// Built once at construction; `None` = refused (no usable root set).
    config: Option<Arc<rustls::ClientConfig>>,
}

impl fmt::Debug for RustlsRelayTlsConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Public certificate material only — shape token, no PEM bytes.
        f.debug_struct("RustlsRelayTlsConnector")
            .field("built", &self.config.is_some())
            .finish()
    }
}

impl RustlsRelayTlsConnector {
    /// Build the client config from the connector's injected `ca_pem` (the
    /// SAME root material the management TLS path was built with). Any
    /// failure (empty set, unparseable PEM, no usable protocol versions) is
    /// the typed, fail-closed [`RelayClientError::TlsRequired`].
    pub fn new(root_certs_pem: Vec<Vec<u8>>) -> Result<Self, RelayClientError> {
        use rustls::pki_types::pem::PemObject as _;
        let refuse = || RelayClientError::TlsRequired;
        if root_certs_pem.is_empty() {
            return Err(refuse());
        }
        let mut roots = rustls::RootCertStore::empty();
        for pem in &root_certs_pem {
            for cert in rustls::pki_types::CertificateDer::pem_slice_iter(pem) {
                let cert = cert.map_err(|_| refuse())?;
                roots.add(cert).map_err(|_| refuse())?;
            }
        }
        if roots.is_empty() {
            return Err(refuse());
        }
        let config = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .map_err(|_| refuse())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(RustlsRelayTlsConnector { config: Some(Arc::new(config)) })
    }
}

impl RelayTlsConnector for RustlsRelayTlsConnector {
    fn connect(
        &self,
        stream: BoxStream,
        server_name: String,
    ) -> Pin<Box<dyn Future<Output = Result<BoxStream, RelayClientError>> + Send>> {
        let config = self.config.clone();
        Box::pin(async move {
            // A refused construction (no trust root) never touches the wire.
            let config = config.ok_or(RelayClientError::TlsRequired)?;
            // SNI/verification name: the URL host (spec §1.4). An
            // unparseable name (e.g. a bare non-ASCII host) is refused
            // typed — no IP-sanctifying fallback, no plaintext fallback.
            let name = rustls::pki_types::ServerName::try_from(server_name)
                .map_err(|_| RelayClientError::TlsRequired)?;
            let conn = rustls::ClientConnection::new(config, name)
                .map_err(|_| RelayClientError::TlsRequired)?;
            let stream = RustlsStream { conn, io: stream };
            let stream = stream.complete_handshake().await.map_err(RelayClientError::Tls)?;
            Ok(Box::new(stream) as BoxStream)
        })
    }
}

/// A rustls TLS session over an owned transport stream. Implements
/// `AsyncRead`/`AsyncWrite` by driving the rustls record layer by hand —
/// the frozen dependency set has no tokio-rustls, and the frozen tokio
/// feature set has no `io-util` (poll-method style throughout, mirroring
/// `ws.rs`). Plaintext flows through `ClientConnection`'s reader/writer;
/// TLS records flow through the transport.
struct RustlsStream {
    conn: rustls::ClientConnection,
    io: BoxStream,
}

impl RustlsStream {
    /// Drive the TLS handshake to completion. Deterministic (no timeouts
    /// here — the caller wraps this future in the dial budget, see
    /// [`dial_stream`]).
    async fn complete_handshake(mut self) -> io::Result<Self> {
        let mut buf = vec![0u8; TLS_CHUNK];
        loop {
            if !self.conn.is_handshaking() {
                return Ok(self);
            }
            // Push whatever flight the state machine wants to send.
            poll_fn(|cx| self.poll_flush_tls(cx)).await?;
            if !self.conn.is_handshaking() {
                return Ok(self);
            }
            // Pull the peer's next flight.
            let n = poll_fn(|cx| poll_read_some(&mut self.io, cx, &mut buf)).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "tls handshake: transport closed",
                ));
            }
            Self::feed_tls(&mut self.conn, &buf[..n])?;        }
    }

    /// Feed a raw transport chunk into the rustls deframer. `read_tls`
    /// consumes AT MOST one internal read step (~4 KiB) per call, so the
    /// chunk is looped through to the last byte — dropping the remainder
    /// would silently lose wire data.
    fn feed_tls(conn: &mut rustls::ClientConnection, mut chunk: &[u8]) -> io::Result<()> {
        while !chunk.is_empty() {
            let consumed = conn
                .read_tls(&mut chunk)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if consumed == 0 {
                // close_notify state: nothing more will ever be read.
                break;
            }
            conn.process_new_packets()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        Ok(())
    }

    /// Push every TLS byte the state machine currently holds out to the
    /// transport. `Ready(Ok)` = no pending TLS output.
    fn poll_flush_tls(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut out = [0u8; TLS_CHUNK];
        loop {
            if !self.conn.wants_write() {
                return Poll::Ready(Ok(()));
            }
            // `write_tls` drains into the `&mut [u8]` (advancing it) and
            // returns the number of TLS bytes it queued.
            let mut slice: &mut [u8] = &mut out;
            let n = self
                .conn
                .write_tls(&mut slice)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if n == 0 {
                return Poll::Ready(Ok(()));
            }
            ready!(poll_write_all_io(&mut self.io, cx, &out[..n]))?;
        }
    }
}

impl tokio::io::AsyncRead for RustlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        use std::io::Read as _;
        let this = self.get_mut();
        let mut plain = [0u8; TLS_CHUNK];
        loop {
            // 1. Serve already-decrypted plaintext. `Ok(0)` = clean TLS EOF
            //    (close_notify processed) — surface as transport EOF. The
            //    read is CAPPED at the caller's remaining capacity: rustls
            //    may hold several decrypted records ready at once.
            let cap = buf.remaining().min(plain.len());
            match this.conn.reader().read(&mut plain[..cap]) {
                Ok(0) => return Poll::Ready(Ok(())),
                Ok(n) => {
                    buf.put_slice(&plain[..n]);
                    return Poll::Ready(Ok(()));
                }
                // WouldBlock = the receive buffer needs more TLS bytes.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
            // 2. Emit any pending TLS output (alerts, handshake tail).
            ready!(this.poll_flush_tls(cx))?;
            // 3. Pull more TLS bytes from the transport and feed them.
            let got = ready!(poll_read_some(&mut this.io, cx, &mut plain))?;
            if got == 0 {
                // Raw EOF without close_notify — the clean-EOF case above
                // never fired, so this is a truncation, never a success.
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "tls transport closed without close_notify",
                )));
            }
            Self::feed_tls(&mut this.conn, &plain[..got])?;
        }
    }
}

impl tokio::io::AsyncWrite for RustlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        use std::io::Write as _;
        let this = self.get_mut();
        // Space any earlier TLS output out first so a stalled transport
        // backpressures instead of buffering without bound.
        ready!(this.poll_flush_tls(cx))?;
        let n = this.conn.writer().write(data)?;
        ready!(this.poll_flush_tls(cx))?;
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_flush_tls(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.conn.send_close_notify();
        ready!(this.poll_flush_tls(cx))?;
        ready!(Pin::new(&mut this.io).poll_shutdown(cx))?;
        Poll::Ready(Ok(()))
    }
}

/// Read SOME bytes (poll style; the frozen tokio feature set has no
/// `io-util` — mirrors the `ws.rs` helpers).
fn poll_read_some(
    io: &mut BoxStream,
    cx: &mut Context<'_>,
    buf: &mut [u8],
) -> Poll<io::Result<usize>> {
    use tokio::io::AsyncRead as _;
    let mut rb = tokio::io::ReadBuf::new(buf);
    match Pin::new(&mut *io).poll_read(cx, &mut rb) {
        Poll::Ready(Ok(())) => Poll::Ready(Ok(rb.filled().len())),
        Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
        Poll::Pending => Poll::Pending,
    }
}

/// Write ALL bytes (poll style; mirrors the `ws.rs` helpers).
fn poll_write_all_io(
    io: &mut BoxStream,
    cx: &mut Context<'_>,
    mut data: &[u8],
) -> Poll<io::Result<()>> {
    use tokio::io::AsyncWrite as _;
    while !data.is_empty() {
        let n = ready!(Pin::new(&mut *io).poll_write(cx, data))?;
        if n == 0 {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "tls transport write made no progress",
            )));
        }
        data = &data[n..];
    }
    Poll::Ready(Ok(()))
}

// ---------------------------------------------------------------------------
// state / stats / observability
// ---------------------------------------------------------------------------

/// Client state machine (task: Disconnected→Dialing→Handshaking→
/// Authenticating→Ready→Dead/Reconnecting). The reported transitions belong
/// to the WINNING attempt only — losing concurrent dials never touch the
/// state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayState {
    /// Created, worker not yet (or no longer) dialing.
    Disconnected,
    /// Dial round in flight (TCP [+TLS] toward one or more URLs).
    Dialing,
    /// WS upgrade of the winning attempt in flight.
    Handshaking,
    /// Auth frame sent, waiting for AuthResponse.
    Authenticating,
    /// Authenticated session live (frames flow).
    Ready,
    /// Between sessions: fast-retry, backoff, or the fail-closed
    /// expired-token hold.
    Reconnecting,
    /// Terminal: stopped by the owner (`stop()`); no further reconnects.
    Dead,
}

/// Point-in-time client snapshot (cheap clone; `Debug`-safe — counters,
/// URLs and shape tokens only, never token bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayStats {
    pub state: RelayState,
    /// Effective relay URL of the live (or last live) session,
    /// `rel://host:port` / `rels://host:port` form.
    pub current_url: Option<String>,
    /// `instanceURL` from the server's AuthResponse (§3.4).
    pub instance_url: Option<String>,
    /// Received relay frames by type byte (§2.2 table, index = type).
    pub frames_rx: [u64; 12],
    /// Sent relay frames by type byte.
    pub frames_tx: [u64; 12],
    /// Inbound Transport payload bytes.
    pub transport_rx_bytes: u64,
    /// Outbound Transport payload bytes.
    pub transport_tx_bytes: u64,
    /// Inbound Transport frames dropped because the recv queue was full
    /// (upstream 满则丢, §4.2 — WG retransmits).
    pub inbound_dropped_full: u64,
    /// Outbound frames dropped before the wire (queue full / encode or
    /// write failure — bounded queues, upstream WG retransmits).
    pub outbound_dropped: u64,
    /// Outbound writes abandoned at the [`WRITE_TIMEOUT`] deadline
    /// (upstream #8675). The frame may be partially on the wire; the session
    /// redials rather than reusing an undefined socket.
    pub write_timeouts: u64,
    /// `send_to_peer` refused locally because the peer was offline.
    pub send_rejected_offline: u64,
    /// Inbound frames with an illegal type byte (dropped + kept,
    /// upstream client.go:574-579).
    pub unknown_frames_rx: u64,
    /// `PeersOnline` notifications received (one per inbound
    /// `PeersOnline` frame — the arrival granularity, symmetric with
    /// `peers_went_offline_rx`; the per-peer transition is logged).
    pub peers_online_rx: u64,
    /// `PeersWentOffline` notifications received.
    pub peers_went_offline_rx: u64,
    /// Dial attempts launched (each URL of each round counts once).
    pub dial_attempts: u64,
    /// Established (Ready) sessions that ended and triggered a reconnect.
    pub reconnects: u64,
    /// Successful Auth handshakes.
    pub auth_successes: u64,
    /// Backoff delays actually slept, in order (exact-sequence evidence).
    pub observed_backoff: Vec<Duration>,
    /// Token refusals (expired/malformed at the gate).
    pub token_expired_refusals: u64,
    pub last_error_class: Option<RelayErrorClass>,
    /// Transition history (newest last, capped — deterministic
    /// state-machine evidence for tests and diagnostics).
    pub state_history: Vec<RelayState>,
}

impl Default for RelayStats {
    fn default() -> Self {
        RelayStats {
            state: RelayState::Disconnected,
            current_url: None,
            instance_url: None,
            frames_rx: [0; 12],
            frames_tx: [0; 12],
            transport_rx_bytes: 0,
            transport_tx_bytes: 0,
            inbound_dropped_full: 0,
            outbound_dropped: 0,
            write_timeouts: 0,
            send_rejected_offline: 0,
            unknown_frames_rx: 0,
            peers_online_rx: 0,
            peers_went_offline_rx: 0,
            dial_attempts: 0,
            reconnects: 0,
            auth_successes: 0,
            observed_backoff: Vec::new(),
            token_expired_refusals: 0,
            last_error_class: None,
            state_history: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// shared state + handle
// ---------------------------------------------------------------------------

/// Per-session command (handle → session task).
enum SessionCmd {
    SendTransport { peer: PeerId, payload: Vec<u8> },
    Subscribe { peer: PeerId, reply: oneshot::Sender<Result<(), RelayClientError>> },
    GracefulClose,
}

/// Reader-task → session-loop message.
enum SessionMsg {
    Frame(Frame),
    /// Illegal type byte (dropped + keep the connection, client.go:574-579).
    UnknownFrame,
    /// Undecodable frame — session ends (fail-closed).
    DecodeError,
    /// Inbound WS-level liveness without a relay frame (unsolicited Pong).
    KeepAlive,
    Ended(RelayErrorClass),
}

/// Session → reader I/O request. The reader owns the [`WsClient`] and ALL
/// socket I/O (a `read_message` await must never hold the transport away
/// from writers — a lock would starve writes on a silent server). Writes are
/// FIFO: a Subscribe is on the wire before any answer can be processed.
enum IoReq {
    Write(Frame),
    /// Relay Close + ack: the session must not report a graceful stop until
    /// the frame is actually on the wire (§4.2).
    WriteCloseAndStop(Frame, oneshot::Sender<()>),
}

/// The live-session slot: the network generation AND the installed
/// session's command sender behind ONE mutex. Every path that may change
/// "which session accepts new submissions" shares this single synchronous
/// boundary — [`RelayClient::network_changed`] (bump + retire),
/// [`RelayClient::send_to_peer`] / [`RelayClient::open_conn`] (readiness
/// re-check + enqueue) and the worker's publish/retire. A send can therefore
/// never straddle a network switch: it either enqueues strictly before the
/// switch, or it is refused typed.
#[derive(Default)]
struct SessionSlot {
    /// Network generation, bumped in place by `network_changed`. The worker
    /// snapshots it BEFORE a dial round and only publishes under that same
    /// snapshot.
    generation: u64,
    /// Live session: `(generation it was published under, command sender)`.
    /// `None` between sessions and immediately after a network switch.
    live: Option<(u64, mpsc::Sender<SessionCmd>)>,
}

struct Shared {
    cfg: RelayClientConfig,
    stats: Mutex<RelayStats>,
    /// The current credential form. A refresh REPLACES it in place; a live
    /// session is not reconnected (the protocol has no in-band re-auth), and
    /// the next dial reads whatever is current.
    credential: Mutex<Option<RelayCredential>>,
    token_epoch_tx: watch::Sender<u64>,
    stop_tx: watch::Sender<bool>,
    network_tx: watch::Sender<u64>,
    /// Single boundary for "which session may accept new submissions"
    /// (see [`SessionSlot`]); also carries the network generation.
    session: Mutex<SessionSlot>,
    /// Peer presence cache from `PeersOnline`/`PeersWentOffline` (cleared on
    /// every session end — server state is unknown after a reconnect).
    presence: Mutex<HashMap<PeerId, bool>>,
    /// Receiver half of the inbound Transport queue (`recv()` consumer).
    inbound: tokio::sync::Mutex<mpsc::Receiver<(PeerId, Vec<u8>)>>,
    /// Test-only live reader-task count (drop-guard probe). The write-deadline
    /// test proves the reader TASK disappeared, not merely that the reported
    /// state moved away from `Ready`.
    #[cfg(test)]
    readers_alive: std::sync::atomic::AtomicUsize,
}

impl Shared {
    fn clock(&self) -> &Arc<dyn RelayClock> {
        &self.cfg.clock
    }

    fn bump(&self, f: impl FnOnce(&mut RelayStats)) {
        let mut stats = self.stats.lock().expect("relay stats lock");
        f(&mut stats);
    }

    fn set_state(&self, state: RelayState) {
        let mut stats = self.stats.lock().expect("relay stats lock");
        if stats.state == state {
            return;
        }
        stats.state = state;
        stats.state_history.push(state);
        if stats.state_history.len() > STATE_HISTORY_CAP {
            stats.state_history.remove(0);
        }
        drop(stats);
        // 0.0.34 (peer-status lag REPORT §5 F1): `relay.state` is rendered on
        // BOTH pages (the relay chip and the detail row). Raised AFTER the
        // stats guard is dropped — the edge hands a non-blocking wake to the
        // shell and must never run under this lock.
        crate::status_events::edge("relay-state");
    }

    fn observe_error(&self, class: RelayErrorClass) {
        self.bump(|s| s.last_error_class = Some(class));
    }

    fn is_offline(&self, peer: &PeerId) -> bool {
        self.presence.lock().expect("relay presence lock").get(peer) == Some(&false)
    }

    /// Network generation as of now. The worker snapshots this before a dial
    /// round: a session dialed under generation N must not be published if a
    /// switch moved the slot to N+1 meanwhile (its stream was dialed on the
    /// old network).
    fn network_generation(&self) -> u64 {
        self.session.lock().expect("relay session lock").generation
    }

    /// Publish `sender` as the live session, but ONLY if the network
    /// generation still equals the `seen` snapshot the dial round started
    /// under. `false` = a switch landed in between: the caller must drop the
    /// session (never reopen the old sender, never install a session whose
    /// socket predates the switch).
    fn publish_session(&self, seen: u64, sender: mpsc::Sender<SessionCmd>) -> bool {
        let mut slot = self.session.lock().expect("relay session lock");
        if slot.generation != seen {
            return false;
        }
        slot.live = Some((seen, sender));
        true
    }

    /// Retire the live session, but only if `generation` still owns it. A
    /// late worker whose session a switch already superseded can therefore
    /// never clear a NEWER session's entry (nor re-open an older sender).
    fn retire_session(&self, generation: u64) {
        let mut slot = self.session.lock().expect("relay session lock");
        if matches!(&slot.live, Some((g, _)) if *g == generation) {
            slot.live = None;
        }
    }
}

/// L5 diagnostic text — bound-token handshake refused by the relay.
pub const PEER_AUTH_REJECTED_BOUND_DIAG: &str = "relay: peer-auth rejected — server closed \
     on the v2 bound-token handshake (token signature, proof, hostname or peerID binding); \
     check the relay's --peer-auth-public-keys / --peer-auth-hostnames";
/// L5 diagnostic text — legacy v1 handshake refused (a relay with
/// `--peer-auth-required` refuses every proof-less client).
pub const PEER_AUTH_REJECTED_LEGACY_DIAG: &str = "relay: peer-auth rejected — server closed \
     the legacy v1 handshake with no proof; a relay started with --peer-auth-required \
     refuses every client that has no bound token (the peer-auth flag day is server-driven)";

/// The credential a relay client presents, in exactly ONE form (upstream
/// `auth/hmac/store.go:17-60`: one store holds either the legacy HMAC token
/// or the Management bound token, never both).
///
/// The form decides the ADVERTISED protocol version and the handshake shape:
/// a client holding a bound token advertises v2 and never dials v1
/// (spec §3.5; upstream `client.go:487-513`).
#[derive(Clone)]
pub enum RelayCredential {
    /// Legacy HMAC relay token (`[algo=1][sig 32B][ASCII expiry]`) → v1 Auth.
    Legacy(AuthToken),
    /// Management-issued bound token + our Ed25519 peer-auth key + the
    /// canonical relay host the credential was built for → v2 Auth envelope
    /// with a proof signed fresh on EVERY dial.
    ///
    /// The proof signs the host ACTUALLY dialed (`proof.go:42-56`), so a
    /// multi-URL relay list produces one proof per host; the stored host is
    /// the connector-observed one (config identity / diagnostics).
    Bound(BoundAuthToken, PeerAuthKey, String),
}

impl RelayCredential {
    /// Version this credential advertises on the wire: legacy ⇒ 1, bound ⇒ 2
    /// (`client.go:489-513` returns exactly this as the advertised version).
    pub fn protocol_version(&self) -> ProtocolVersion {
        match self {
            RelayCredential::Legacy(_) => ProtocolVersion::V1,
            RelayCredential::Bound(..) => ProtocolVersion::V2,
        }
    }

    /// Expiry second for the fail-closed "never dial an expired credential"
    /// gate. `None` = malformed legacy payload (fail-closed like expired).
    pub fn expiry_unix(&self) -> Option<u64> {
        match self {
            RelayCredential::Legacy(token) => token_expiry_unix(token),
            // The bound token carries `expiry u64be` (token.go:25-29); the
            // client reads it without verifying the signature.
            RelayCredential::Bound(token, _, _) => Some(token.expiry_unix()),
        }
    }

    /// True when this credential must be presented in a v2 envelope. The
    /// session path uses it to refuse a v1 dial outright.
    pub fn is_bound(&self) -> bool {
        matches!(self, RelayCredential::Bound(..))
    }
}

/// Sensitive discipline: shape only — never token or key bytes.
impl fmt::Debug for RelayCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RelayCredential::Legacy(_) => f.write_str("RelayCredential::Legacy(<redacted>)"),
            RelayCredential::Bound(_, _, host) => f
                .debug_struct("RelayCredential::Bound")
                .field("token", &"<redacted>")
                .field("key", &"<redacted>")
                .field("host", host)
                .finish(),
        }
    }
}

/// Configuration for [`RelayClient::start`]. Defaults: [`SystemClock`] +
/// [`ProtectedRelayDialer`] without a broker (fail closed until injected), no
/// TLS connector — so `rels://` fails closed until one is injected.
pub struct RelayClientConfig {
    pub urls: Vec<RelayUrl>,
    /// Local peer id, derived from OUR WireGuard public key (§3.2).
    pub peer_id: PeerId,
    /// The ONE credential form this client presents (legacy v1 token or the
    /// bound v2 token + proof key). Replaced on token refresh WITHOUT
    /// reconnecting (`RelayClient::update_credential`).
    pub credential: RelayCredential,
    pub clock: Arc<dyn RelayClock>,
    pub dialer: Arc<dyn RelayDialer>,
    pub tls: Option<Arc<dyn RelayTlsConnector>>,
}

impl RelayClientConfig {
    /// Build from the management-synced `RelayServers` shape: `urls` as
    /// delivered, the local WG public key (base64 string form) and the
    /// assembled LEGACY token (protocol v1). Bound-token clients use
    /// [`RelayClientConfig::new_with_credential`].
    pub fn new(
        urls: &[String],
        wg_pubkey_b64: &str,
        token: AuthToken,
    ) -> Result<Self, RelayClientError> {
        Self::new_with_credential(urls, wg_pubkey_b64, RelayCredential::Legacy(token))
    }

    /// [`RelayClientConfig::new`] with an explicit credential form: a
    /// [`RelayCredential::Bound`] client advertises protocol v2 and signs a
    /// proof per dial; a [`RelayCredential::Legacy`] client stays v1.
    pub fn new_with_credential(
        urls: &[String],
        wg_pubkey_b64: &str,
        credential: RelayCredential,
    ) -> Result<Self, RelayClientError> {
        let mut parsed = Vec::with_capacity(urls.len());
        for url in urls {
            parsed.push(RelayUrl::parse(url)?);
        }
        Ok(RelayClientConfig {
            urls: parsed,
            peer_id: PeerId::from_wg_pubkey_string(wg_pubkey_b64),
            credential,
            clock: Arc::new(SystemClock),
            dialer: Arc::new(ProtectedRelayDialer::default()),
            tls: None,
        })
    }

    pub fn with_clock(mut self, clock: Arc<dyn RelayClock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_dialer(mut self, dialer: Arc<dyn RelayDialer>) -> Self {
        self.dialer = dialer;
        self
    }

    pub fn with_tls(mut self, tls: Arc<dyn RelayTlsConnector>) -> Self {
        self.tls = Some(tls);
        self
    }
}

impl fmt::Debug for RelayClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Deliberately NOT the derived shape: only URL/host data and the
        // peer id (readable form) — never token material.
        f.debug_struct("RelayClientConfig")
            .field("urls", &self.urls.iter().map(|u| u.config_string()).collect::<Vec<_>>())
            .field("peer_id", &self.peer_id)
            .field("credential", &self.credential)
            .finish()
    }
}

/// Handle to a running relay client. Cheap to clone; all methods are
/// `&self`. The worker stops only via [`RelayClient::stop`] (or runtime
/// teardown) — dropping the handle does NOT stop it.
#[derive(Clone)]
pub struct RelayClient {
    shared: Arc<Shared>,
}

impl RelayClient {
    /// Validate the configuration and start the worker task. Requires a
    /// running tokio runtime. At least one URL is mandatory (fail-closed).
    pub fn start(cfg: RelayClientConfig) -> Result<RelayClient, RelayClientError> {
        if cfg.urls.is_empty() {
            return Err(RelayClientError::UnsupportedUrl { reason: "no-urls" });
        }
        let (inbound_tx, inbound_rx) = mpsc::channel(INBOUND_CAP);
        let (token_epoch_tx, _token_epoch_rx) = watch::channel(0u64);
        let (stop_tx, _stop_rx) = watch::channel(false);
        let (network_tx, _network_rx) = watch::channel(0u64);
        let shared = Arc::new(Shared {
            credential: Mutex::new(Some(cfg.credential.clone())),
            token_epoch_tx,
            stop_tx,
            network_tx,
            stats: Mutex::new(RelayStats {
                state_history: vec![RelayState::Disconnected],
                ..RelayStats::default()
            }),
            session: Mutex::new(SessionSlot::default()),
            presence: Mutex::new(HashMap::new()),
            inbound: tokio::sync::Mutex::new(inbound_rx),
            #[cfg(test)]
            readers_alive: std::sync::atomic::AtomicUsize::new(0),
            cfg,
        });
        tokio::spawn(worker_main(shared.clone(), inbound_tx));
        Ok(RelayClient { shared })
    }

    /// Discard an old-network session but keep the worker and current token.
    /// The next dial still requires a fresh protected socket from the supply.
    ///
    /// SYNCHRONOUS fence: under the very mutex `send_to_peer` re-checks
    /// readiness and enqueues under, the network generation is bumped and the
    /// live sender is retired. Once this returns, NO new submission can reach
    /// the old session — even while the reported state still says `Ready`
    /// (the worker only aborts/redials when it is next scheduled). Commands
    /// already in the old session's queue are NOT recalled and bytes already
    /// on the kernel path are not un-sent: this closes the entry point, it
    /// does not promise byte-level retraction.
    pub fn network_changed(&self) {
        let generation = {
            let mut slot = self.shared.session.lock().expect("relay session lock");
            slot.generation = slot.generation.wrapping_add(1);
            slot.live = None;
            slot.generation
        };
        // Wake the worker. The watch value mirrors the slot generation (the
        // worker subscribes only for the wake-up; the slot is authoritative).
        // `send_modify` notifies unconditionally, so repeated switches are
        // each observed.
        self.shared.network_tx.send_modify(|epoch| *epoch = generation);
    }

    /// Current state (single source of truth: the stats snapshot).
    pub fn state(&self) -> RelayState {
        self.shared.stats.lock().expect("relay stats lock").state
    }

    /// Full observability snapshot (task §8: frame counts, bytes,
    /// reconnects, last error class, effective URL, backoff history).
    pub fn stats(&self) -> RelayStats {
        self.shared.stats.lock().expect("relay stats lock").clone()
    }

    /// Accept a freshly-synced token (increment-D entry point: call from the
    /// Sync handler on every new `RelayServers`). Wakes the fail-closed
    /// expired-token hold instantly. Per spec §6.1 a fresh token does NOT
    /// force a reconnect of a live session.
    pub fn update_token(&self, token: AuthToken) {
        self.update_credential(RelayCredential::Legacy(token));
    }

    /// Accept a freshly-synced credential of EITHER form (protocol v2 entry
    /// point). Wakes the fail-closed expired-token hold instantly; per spec
    /// §6.1 a fresh token does NOT force a reconnect of a live session.
    pub fn update_credential(&self, credential: RelayCredential) {
        *self.shared.credential.lock().expect("relay token lock") = Some(credential);
        let _ = self.shared.token_epoch_tx.send(1); // any change wakes holders
    }

    /// Judgement of the current token against the injected clock.
    pub fn token_validity(&self) -> TokenValidity {
        let guard = self.shared.credential.lock().expect("relay token lock");
        match guard.as_ref() {
            None => TokenValidity::Missing,
            Some(credential) => {
                credential_validity(credential, self.shared.clock().unix_now())
            }
        }
    }

    /// Whether the CURRENT credential is the bound (v2) form. `None` = no
    /// credential is installed. The connector uses it to tell a same-form
    /// renewal (refresh only) from a credential FORM change, which must
    /// reconnect so the new form takes effect now (blocker D).
    pub fn credential_is_bound(&self) -> Option<bool> {
        self.shared
            .credential
            .lock()
            .expect("relay token lock")
            .as_ref()
            .map(|credential| credential.is_bound())
    }

    /// Queue one outbound WG packet for `peer` (increment-D WG bind write
    /// path). NON-BLOCKING and bounded (upstream semantics, §4.2: a full
    /// queue drops rather than stalls the reader).
    ///
    /// `Ok` = accepted onto the wire path — the protocol has no delivery
    /// ack, so this is never a delivery confirmation. Known-offline peers
    /// are refused typed (`PeerOffline`) instead of being silently
    /// black-holed; oversized payloads are rejected before any wire byte.
    ///
    /// The readiness check, the presence check and the actual enqueue all
    /// happen inside ONE critical section on the session slot — the same
    /// section [`RelayClient::network_changed`] takes. A switch therefore
    /// either lands strictly before the enqueue (sender already retired ⇒
    /// typed refusal) or strictly after it (the command was accepted before
    /// the fence); there is no window in which a stale state snapshot lets a
    /// datagram into a retired sender. `try_send` is synchronous, so no
    /// `.await` ever happens under the lock.
    pub fn send_to_peer(&self, peer: &PeerId, payload: &[u8]) -> Result<(), RelayClientError> {
        let total = TRANSPORT_FRAME_OVERHEAD + payload.len();
        if total > MAX_MESSAGE_SIZE {
            return Err(RelayClientError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: total });
        }
        let slot = self.shared.session.lock().expect("relay session lock");
        // Readiness is re-read INSIDE the switch's critical section: the
        // reported `Ready` may belong to a session the fence just retired.
        let state = self.shared.stats.lock().expect("relay stats lock").state;
        if state != RelayState::Ready {
            return Err(RelayClientError::NotReady { state });
        }
        let Some((_, sender)) = slot.live.as_ref() else {
            // No session may accept a submission: either between sessions or
            // a switch already retired the sender while the worker has not
            // yet moved the reported state off `Ready`.
            return Err(RelayClientError::NotReady { state });
        };
        if self.shared.is_offline(peer) {
            self.shared.bump(|s| s.send_rejected_offline += 1);
            return Err(RelayClientError::PeerOffline(peer.clone()));
        }
        match sender
            .try_send(SessionCmd::SendTransport { peer: peer.clone(), payload: payload.to_vec() })
        {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => Err(RelayClientError::Backpressured),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(RelayClientError::ConnectionLost),
        }
    }

    /// OpenConn (§4.1): subscribe `peer` and wait for `PeersOnline` (30s
    /// typed timeout; unsubscribes on timeout). Typed errors on duplicate
    /// pending subscribe, peer going offline while waiting, session loss or
    /// stop. TODO(increment D): call when a WG peer needs the relay
    /// carrier, then keep pumping via [`RelayClient::recv`]/`send_to_peer`.
    pub async fn open_conn(&self, peer: &PeerId) -> Result<(), RelayClientError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            // Same single boundary as `send_to_peer`: readiness re-check and
            // enqueue cannot straddle a network switch (a subscribe must not
            // enter a sender the switch retired).
            let slot = self.shared.session.lock().expect("relay session lock");
            let state = self.shared.stats.lock().expect("relay stats lock").state;
            if state != RelayState::Ready {
                return Err(RelayClientError::NotReady { state });
            }
            let Some((_, sender)) = slot.live.as_ref() else {
                return Err(RelayClientError::NotReady { state });
            };
            if sender
                .try_send(SessionCmd::Subscribe { peer: peer.clone(), reply: reply_tx })
                .is_err()
            {
                return Err(RelayClientError::Backpressured);
            }
        }
        match reply_rx.await {
            Ok(res) => res,
            // Session aborted without resolving (hard-stop path).
            Err(_) => Err(RelayClientError::Stopped),
        }
    }

    /// Next inbound Transport payload: `(sender_peer_id, payload)` — the
    /// 36B field of a received Transport frame is the SENDER id (§4.2, the
    /// server rewrites dstID in place). Returns `None` once the client has
    /// stopped and the queue drained. Queue-full drops are counted in stats
    /// (`inbound_dropped_full`) — never backpressured into the read loop
    /// (upstream semantics).
    pub async fn recv(&self) -> Option<(PeerId, Vec<u8>)> {
        self.shared.inbound.lock().await.recv().await
    }

    /// Stop the client: the live session sends the relay Close frame (§4.2
    /// graceful-exit shape, best effort) and the worker exits to `Dead`.
    /// Idempotent.
    pub fn stop(&self) {
        let _ = self.shared.stop_tx.send(true);
    }

    /// N13-D2: whether `other` is a handle to the SAME running client (the
    /// connector's carrier orchestrator uses this to swap clients only when
    /// a start/restart actually produced a new one).
    pub fn same_client(&self, other: &RelayClient) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// Whether the latest presence signal for `peer` says OFFLINE (a
    /// `PeersWentOffline` arrived and no `PeersOnline` since). A peer with
    /// no signal at all — never seen, or after a session end, which clears
    /// the cache — is NOT offline.
    ///
    /// Public for the lane orchestrator's per-pass reconcile: the relay
    /// server's came-online interest is ONE-SHOT (consumed by the first
    /// delivery), so an attached lane whose peer the server reported
    /// offline can never see presence restore on its own — recovery
    /// requires a fresh `open_conn` (a new `SubscribePeerState`), the
    /// upstream client's "went-offline → close per-peer connection →
    /// re-`OpenConn`" lifecycle.
    pub fn is_offline(&self, peer: &PeerId) -> bool {
        self.shared.is_offline(peer)
    }
}

// ---------------------------------------------------------------------------
// N13-D2: the WG egress carrier handle (the wgProxy write side)
// ---------------------------------------------------------------------------

/// One relay lane seen from the WG device: forwards encapsulated WG
/// datagrams for ONE peer through [`RelayClient::send_to_peer`] — the
/// write half of the upstream wgProxy mapping (spec §7.1), behind the
/// device's [`crate::wg_device::WgEgressCarrier`] seam. Pure Rust handle —
/// it holds NO fd (fd contract: the relay WSS/TCP socket is native-owned by
/// the relay client session; the platform TUN raw fd is never touched here
/// and stays exclusively the shell's, closed only by `VpnConnection.destroy()`).
///
/// Failure shape (never silently dropped): every refusal of `send_to_peer`
/// surfaces typed —
/// - [`RelayClientError::FrameTooLarge`]: payload > [`MAX_TRANSPORT_PAYLOAD`]
///   (8782B, spec §7.2 — the WG-over-relay MTU ceiling; encapsulation
///   overhead 38B frame + WS (2–4B + 4B mask) + TLS/TCP ⇒ ≈44–46B/packet
///   typical, so the default 1280 WG MTU — and every MTU up to the platform's
///   1500 ceiling — is safe);
/// - [`RelayClientError::NotReady`]: session not Ready (reconnecting /
///   stopped) — the device counts and moves on (WG retransmits);
/// - [`RelayClientError::PeerOffline`] / [`RelayClientError::Backpressured`]:
///   destination known-offline / bounded queue full (upstream semantics).
#[derive(Clone)]
pub struct RelayWgCarrier {
    client: RelayClient,
    peer: PeerId,
}

impl RelayWgCarrier {
    /// A lane to `peer` over `client`. The caller (connector's relay
    /// carrier pump) guarantees `open_conn` succeeded for this peer — the
    /// lane is subscribed (`PeersOnline` seen) before anything is sent.
    pub fn new(client: RelayClient, peer: PeerId) -> Self {
        RelayWgCarrier { client, peer }
    }

    /// The lane's relay client handle (observability: stats/state).
    pub fn client(&self) -> &RelayClient {
        &self.client
    }

    /// The destination peer id (= `PeerId::from_wg_pubkey_string` of the
    /// remote WG public key, relay spec §3.2).
    pub fn peer_id(&self) -> &PeerId {
        &self.peer
    }

    /// Deliver one encapsulated WG datagram. Typed refusals only — see the
    /// struct docs.
    pub fn send_datagram(&self, datagram: &[u8]) -> Result<(), RelayClientError> {
        self.client.send_to_peer(&self.peer, datagram)
    }
}

impl crate::wg_device::WgEgressCarrier for RelayWgCarrier {
    fn send_datagram(&self, datagram: &[u8]) -> Result<(), String> {
        // Shape-token mapping only: class + shapes, never payload bytes and
        // never token material.
        self.send_datagram(datagram)
            .map_err(|e| format!("relay-{}", relay_class_token(e.class())))
    }

    fn kind(&self) -> &'static str {
        "relay-wss"
    }
}

/// Stable lowercase token for a relay error class (carrier reason strings;
/// shape-only diagnostics).
fn relay_class_token(class: RelayErrorClass) -> &'static str {
    match class {
        RelayErrorClass::Url => "url",
        RelayErrorClass::TlsRequired => "tls-required",
        RelayErrorClass::Tls => "tls",
        RelayErrorClass::Dial => "dial",
        RelayErrorClass::DialTimeout => "dial-timeout",
        RelayErrorClass::WsHandshake => "ws-handshake",
        RelayErrorClass::Ws => "ws",
        RelayErrorClass::Codec => "codec",
        RelayErrorClass::FrameTooLarge => "frame-too-large",
        RelayErrorClass::AuthRejected => "auth-rejected",
        RelayErrorClass::AuthTimeout => "auth-timeout",
        RelayErrorClass::AuthProtocol => "auth-protocol",
        RelayErrorClass::ServerClosed => "server-closed",
        RelayErrorClass::Io => "io",
        RelayErrorClass::KeepaliveTimeout => "keepalive-timeout",
        RelayErrorClass::WriteTimeout => "write-timeout",
        RelayErrorClass::TokenExpired => "token-expired",
        RelayErrorClass::ConnectionLost => "connection-lost",
        RelayErrorClass::OpenConnTimeout => "open-conn-timeout",
        RelayErrorClass::SubscribeDuplicate => "subscribe-duplicate",
        RelayErrorClass::PeerOffline => "peer-offline",
        RelayErrorClass::Backpressured => "backpressured",
        RelayErrorClass::NotReady => "not-ready",
        RelayErrorClass::Stopped => "stopped",
    }
}

/// Debug output: state + stats only. Never any token material.
impl fmt::Debug for RelayClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayClient").field("stats", &self.stats()).finish()
    }
}

/// Clear the session's presence cache, one `relay: presence-cleared` marker
/// per ACTUAL transition: a clear of an already-empty cache is not a
/// transition (the normal session-end path clears in `run_session` and
/// again, no-op, in `worker_main`) and stays silent. `worker_main` also
/// clears for a hard-ABORTED session, where `run_session` never reached its
/// own clear — the entries still vanish there, so the marker must fire.
fn clear_presence(shared: &Shared) {
    let mut presence = shared.presence.lock().expect("relay presence lock");
    if presence.is_empty() {
        return;
    }
    presence.clear();
    drop(presence);
    emit("relay: presence-cleared");
}

// ---------------------------------------------------------------------------
// worker — connect policy
// ---------------------------------------------------------------------------

async fn worker_main(shared: Arc<Shared>, inbound_tx: mpsc::Sender<(PeerId, Vec<u8>)>) {
    let mut token_epoch = shared.token_epoch_tx.subscribe();
    let mut stop = shared.stop_tx.subscribe();
    let mut network = shared.network_tx.subscribe();
    let mut round: u32 = 0;
    // Last URL that COMPLETED auth — the fast-reconnect target (§6.2).
    let mut last_good: Option<RelayUrl> = None;
    'worker: loop {
        if *stop.borrow() {
            break;
        }
        // ---- token gate: fail-closed BEFORE any wire byte ----
        'gate: loop {
            let current = shared.credential.lock().expect("relay token lock").clone();
            let verdict =
                current.as_ref().map(|c| credential_validity(c, shared.clock().unix_now()));
            match verdict {
                Some(TokenValidity::Valid { .. }) => break 'gate,
                _ => {
                    shared.observe_error(RelayErrorClass::TokenExpired);
                    shared.bump(|s| s.token_expired_refusals += 1);
                    shared.set_state(RelayState::Reconnecting);
                    // Hold: wake on fresh token, stop, or the bounded
                    // re-check tick. NOTHING is dialed or sent here.
                    let deadline = shared.clock().now() + TOKEN_RECHECK_INTERVAL;
                    tokio::select! {
                        _ = shared.clock().sleep_until(deadline) => {}
                        _ = token_epoch.changed() => {}
                        _ = stop.changed() => {}
                    }
                    if *stop.borrow() {
                        break 'worker;
                    }
                }
            }
        };

        // ---- dial round ----
        let (set, delay) = if round == 0 {
            match &last_good {
                // §6.2: fast reconnect to the SAME server first (no delay).
                Some(url) => (vec![url.clone()], None),
                None => (first_wave(&shared.cfg.urls), None),
            }
        } else {
            // §6.2: exponential backoff, then a concurrent full-list round.
            (first_wave(&shared.cfg.urls), Some(backoff_delay(round - 1)))
        };
        if let Some(delay) = delay {
            shared.bump(|s| {
                s.observed_backoff.push(delay);
                if s.observed_backoff.len() > BACKOFF_LOG_CAP {
                    s.observed_backoff.remove(0);
                }
            });
            tokio::select! {
                biased;
                _ = network.changed() => { round = 0; last_good = None; continue 'worker; }
                _ = shared.clock().sleep_until(shared.clock().now() + delay) => {}
                _ = stop.changed() => {}
            }
            if *stop.borrow() {
                break;
            }
        }
        shared.set_state(RelayState::Dialing);
        // Network generation this round dials under: the session may only be
        // published while the slot is still on this generation. A switch that
        // lands mid-dial therefore cannot install a stream dialed on the old
        // network into the (already retired) slot.
        let generation = shared.network_generation();
        // Anchor the whole round's dial budgets at round start (§1.5: one
        // connection budget, not per-restart).
        let round_anchor = shared.clock().now();
        shared.bump(|s| s.dial_attempts += set.len() as u64);
        let dialed = tokio::select! {
            biased;
            _ = network.changed() => { round = 0; last_good = None; continue 'worker; }
            outcome = dial_first_win(&shared, &set, round_anchor) => outcome,
            _ = stop.changed() => break,
        };
        let Some((url, stream)) = dialed else {
            round += 1;
            shared.set_state(RelayState::Reconnecting);
            continue;
        };

        // ---- session lifecycle (handshake + auth + runtime) ----
        let ctx = SessionCtx {
            shared: shared.clone(),
            url: url.clone(),
            stream,
            peer_id: shared.cfg.peer_id.clone(),
            inbound_tx: inbound_tx.clone(),
        };
        let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CAP);
        if !shared.publish_session(generation, cmd_tx.clone()) {
            // A switch landed between the generation snapshot and this
            // publish: the dialed stream belongs to the old network. Drop it
            // and re-round — never reopen the retired sender.
            shared.set_state(RelayState::Reconnecting);
            round = 0;
            last_good = None;
            continue 'worker;
        }
        let mut join = tokio::spawn(run_session(ctx, cmd_rx));
        let mut network_reset = false;
        let (class, was_ready) = tokio::select! {
            biased;
            _ = network.changed() => {
                let was_ready = shared.stats.lock().expect("relay stats lock").state == RelayState::Ready;
                join.abort();
                let _ = join.await;
                network_reset = true;
                (RelayErrorClass::ConnectionLost, was_ready)
            }
            res = &mut join => res.unwrap_or((RelayErrorClass::ConnectionLost, false)),
            _ = stop.changed() => {
                // Graceful first (relay Close frame, §4.2), hard bound
                // behind it — stop is teardown, not on the deterministic
                // test path, so this one fuse is real time.
                let _ = cmd_tx.try_send(SessionCmd::GracefulClose);
                match tokio::time::timeout(Duration::from_secs(2), &mut join).await {
                    Ok(res) => res.unwrap_or((RelayErrorClass::Stopped, false)),
                    Err(_elapsed) => {
                        join.abort();
                        (RelayErrorClass::Stopped, false)
                    }
                }
            }
        };
        // Retire only OUR generation: if a switch already superseded this
        // session and the worker published a newer one, a late arrival here
        // must not clear that newer entry.
        shared.retire_session(generation);
        clear_presence(&shared);
        shared.bump(|s| {
            s.last_error_class = Some(class);
            if was_ready {
                s.reconnects += 1;
            }
        });
        if was_ready && !network_reset {
            last_good = Some(url);
        }
        // §6.2: after an ESTABLISHED session ends, the next attempt is the
        // fast one; failed attempts (dial or auth) advance the backoff.
        round = if was_ready || network_reset { 0 } else { round + 1 };
        if network_reset {
            last_good = None;
        }
        shared.set_state(RelayState::Reconnecting);
        if *stop.borrow() {
            break;
        }
    }
    // Terminal state; dropping inbound_tx below releases `recv()` waiters.
    let reason = if *stop.borrow() { "stopped" } else { "worker-ended" };
    shared.set_state(RelayState::Dead);
    emit(&format!("relay: dead (first-cause={reason})"));
}

fn first_wave(urls: &[RelayUrl]) -> Vec<RelayUrl> {
    urls.iter().take(MAX_CONCURRENT_URLS).cloned().collect()
}

/// Concurrent dials over the round's URL set (≤ [`MAX_CONCURRENT_URLS`]),
/// FIRST success wins, the rest are dropped (§6.2 `PickServer`). All dial
/// budgets share the round's anchored deadline.
async fn dial_first_win(
    shared: &Arc<Shared>,
    set: &[RelayUrl],
    round_anchor: Instant,
) -> Option<(RelayUrl, BoxStream)> {
    let mut tasks = tokio::task::JoinSet::new();
    for url in set {
        let shared = shared.clone();
        let url = url.clone();
        tasks.spawn(async move {
            let res = dial_stream(&shared, &url, round_anchor).await;
            (url, res)
        });
    }
    let mut winner = None;
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((url, Ok(stream))) => {
                winner = Some((url, stream));
                break;
            }
            Ok((_, Err(e))) => shared.observe_error(e.class()),
            Err(_join_panic) => shared.observe_error(RelayErrorClass::ConnectionLost),
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    winner
}

/// One URL: TCP (+TLS via the injected connector). Bounded by
/// `DIAL_TIMEOUT` on the injected clock. `rels://` without a TLS connector
/// fails closed BEFORE dialing. No shared-state writes here — the reported
/// state machine belongs to the winning attempt only.
async fn dial_stream(
    shared: &Shared,
    url: &RelayUrl,
    round_anchor: Instant,
) -> Result<BoxStream, RelayClientError> {
    let cfg = &shared.cfg;
    let clock = cfg.clock.as_ref();
    if url.is_tls() && cfg.tls.is_none() {
        return Err(RelayClientError::TlsRequired);
    }
    let stream = within_deadline(
        clock,
        round_anchor + DIAL_TIMEOUT,
        RelayErrorClass::DialTimeout,
        cfg.dialer.clone().dial(url),
    )
    .await??;
    if url.is_tls() {
        let tls = cfg.tls.clone().expect("checked above");
        let server_name = url.host.clone();
        let fut = tls.connect(stream, server_name);
        Ok(within_deadline(clock, round_anchor + DIAL_TIMEOUT, RelayErrorClass::DialTimeout, fut)
            .await??)
    } else {
        Ok(stream)
    }
}

/// Wrap a future in an injected-clock budget: `Ok(inner)` = the future's own
/// result, `Err(_)` = the budget fired. `biased` prefers the work when both
/// complete simultaneously. The deadline is ABSOLUTE (anchored by the
/// caller) so an owner advancing the clock mid-setup cannot silently extend
/// the window.
async fn within_deadline<T, F>(
    clock: &dyn RelayClock,
    deadline: Instant,
    timeout_class: RelayErrorClass,
    fut: F,
) -> Result<T, RelayClientError>
where
    F: Future<Output = T>,
{
    tokio::select! {
        biased;
        res = fut => Ok(res),
        _ = clock.sleep_until(deadline) => Err(RelayClientError::Timeout(timeout_class)),
    }
}

// ---------------------------------------------------------------------------
// session — one live connection
// ---------------------------------------------------------------------------

struct SessionCtx {
    shared: Arc<Shared>,
    url: RelayUrl,
    stream: BoxStream,
    peer_id: PeerId,
    inbound_tx: mpsc::Sender<(PeerId, Vec<u8>)>,
}

/// Canonical proof hostname from the host of the URL being dialed.
///
/// Blocker C: this is NOT a local implementation any more — it delegates to
/// [`crate::peer_auth::normalize_proof_host`], the ONE rule the Signal path
/// uses too. The port and IPv6 brackets are already gone by [`RelayUrl::host`];
/// the shared rule then trims, lower-cases, drops one trailing dot and takes
/// an address's canonical `netip` form, which is exactly what upstream
/// `VerifyProof` demands of the WIRE host before the allow-list check
/// (`proof.go:62-69`). An IDN host is refused (this crate has no punycode,
/// spec §8 U4) instead of being signed in a spelling the server never accepts.
pub(crate) fn normalize_proof_host(host: &str) -> Option<String> {
    crate::peer_auth::normalize_proof_host(host).ok()
}

/// Build the ONE Auth frame of a dial (§3.5; upstream `client.go:487-513`).
///
/// - Legacy credential ⇒ v1 `Auth` with the assembled HMAC token.
/// - Bound credential ⇒ v2 `AuthV2`: the bound token is length-prefixed and
///   the extension area carries a proof signed NOW over
///   `(SERVICE_RELAY = 1, token, ts, canonical host)` — the same message the
///   Signal path signs, with `service = 1` separating the two so one cannot
///   be replayed as the other (`proof.go:17-20`).
///
/// The proof is re-signed on EVERY dial (upstream `client.go:503`); a cached
/// proof would carry a stale timestamp. The host signed is the host dialed,
/// not the config's first URL: a multi-relay advertisement yields one proof
/// per relay host.
fn build_auth_frame(
    peer_id: &PeerId,
    credential: &RelayCredential,
    url: &RelayUrl,
    now_unix: u64,
) -> Result<Frame, RelayError> {
    match credential {
        RelayCredential::Legacy(token) => {
            Ok(Frame::Auth { peer_id: peer_id.clone(), token: token.clone() })
        }
        RelayCredential::Bound(token, key, _) => {
            let host =
                normalize_proof_host(url.host()).ok_or(RelayError::BadExtension("host-empty"))?;
            // `build_proof_message` carries the host length in ONE byte
            // (upstream `NormalizeHostname` rejects >255 before signing).
            if host.len() > u8::MAX as usize {
                return Err(RelayError::BadExtension("host-too-long"));
            }
            // Blocker B: proof assembly reports impossible lengths as ERRORS
            // (the release build is `panic = "abort"`), never as assertions.
            let msg = build_proof_message(SERVICE_RELAY, token.as_bytes(), now_unix, &host)
                .map_err(|e| RelayError::BadExtension(match e {
                    crate::peer_auth::PeerAuthError::TokenTooLong(_) => "token-too-long",
                    crate::peer_auth::PeerAuthError::HostTooLong(_) => "host-too-long",
                    crate::peer_auth::PeerAuthError::HostNotAscii => "host-not-ascii",
                    _ => "proof-message",
                }))?;
            let signature = key.sign(&msg);
            let ext =
                encode_proof_extension(&RelayProof { timestamp_secs: now_unix, signature, host })?;
            Ok(Frame::AuthV2 { peer_id: peer_id.clone(), token: token.clone(), ext })
        }
    }
}

/// Owns the reader task for the lifetime of one session.
///
/// The reader is the ONLY task touching the socket after the handshake, so a
/// reader that outlives its session keeps the SOCKET alive with it — exactly
/// what happened when `tokio::spawn(reader_loop(..))` was fire-and-forget:
/// the worker's `join.abort()` cancelled only `run_session`, while a reader
/// parked in a stalled write (and its socket) lived on forever.
///
/// Dropping this guard aborts the task, and an abort DROPS the session
/// future, so the guard fires on EVERY exit path:
/// 1. every `break` of the Ready loop in [`run_session`] (server close,
///    keepalive death, token expiry, codec error, write timeout,
///    `GracefulClose`, closed command channel);
/// 2. the worker's network-switch `join.abort()` (`worker_main`);
/// 3. the worker's stop fuse `join.abort()` after the 2s grace;
/// 4. a panic/unwind inside the session task.
///
/// The reader normally exits FIRST by itself (dropping `io_tx`/`msg_tx`
/// closes both of its channels); aborting an already finished task is a
/// no-op. Deliberately NOT "wait the write deadline out" on teardown: the
/// session is already over, so its socket is reclaimed now.
struct ReaderTask(tokio::task::JoinHandle<()>);

impl Drop for ReaderTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Drive one connection to completion. Returns `(end_class, reached_ready)`
/// — the second flag separates true reconnects (an established session
/// broke) from failed attempts.
async fn run_session(
    ctx: SessionCtx,
    mut cmd_rx: mpsc::Receiver<SessionCmd>,
) -> (RelayErrorClass, bool) {
    let SessionCtx { shared, url, stream, peer_id, inbound_tx } = ctx;
    let clock = shared.clock().clone();

    // ---- Handshaking (§1) ----
    let handshake_anchor = clock.now();
    shared.set_state(RelayState::Handshaking);
    let ws = {
        let key = match random_sec_websocket_key() {
            Ok(key) => key,
            Err(e) => return (ws_error_class(&e), false),
        };
        let host_header = url.host_header();
        let fut = async {
            client_handshake(stream, &host_header, RELAY_WS_PATH, &key)
                .await
                .map_err(RelayClientError::Ws)
        };
        match within_deadline(
            clock.as_ref(),
            handshake_anchor + DIAL_TIMEOUT,
            RelayErrorClass::WsHandshake,
            fut,
        )
        .await
        {
            Ok(Ok(ws)) => ws,
            Ok(Err(e)) => return (e.class(), false),
            Err(timeout_err) => return (timeout_err.class(), false),
        }
    };

    // ---- Authenticating (§3) ----
    let auth_anchor = clock.now();
    shared.set_state(RelayState::Authenticating);
    let credential = match shared.credential.lock().expect("relay token lock").clone() {
        Some(c) => c,
        None => return (RelayErrorClass::TokenExpired, false),
    };
    let expires_at_unix = match credential_validity(&credential, clock.unix_now()) {
        TokenValidity::Valid { expires_at_unix, .. } => expires_at_unix,
        // Re-checked here so a credential that expired between the worker gate
        // and this point still never touches the wire.
        _ => {
            shared.observe_error(RelayErrorClass::TokenExpired);
            shared.bump(|s| s.token_expired_refusals += 1);
            return (RelayErrorClass::TokenExpired, false);
        }
    };
    // Spec §3.5: the advertised version is a property of the CREDENTIAL FORM.
    // A bound token advertises 2 and its Auth is the v2 envelope; it can
    // never be presented in a v1 frame.
    let advertised = credential.protocol_version();
    // §3.6: a failed handshake is a SILENT close. On the peer-auth path that
    // silence is unhelpful, so name the mechanism in the log (no token or
    // signature bytes — the class alone is the diagnostic).
    //
    // L5: the LEGACY form gets the same treatment. A relay started with
    // `--peer-auth-required` refuses every client that presents no proof — a
    // silent close that is indistinguishable from a bad HMAC on the wire, so
    // the two most likely operational causes are named in the log.
    let auth_rejected = || {
        if credential.is_bound() {
            emit(PEER_AUTH_REJECTED_BOUND_DIAG);
        } else {
            emit(PEER_AUTH_REJECTED_LEGACY_DIAG);
        }
        RelayErrorClass::AuthRejected
    };
    let (ws, selected) = {
        let mut ws = ws;
        let auth = match build_auth_frame(&peer_id, &credential, &url, clock.unix_now()) {
            Ok(frame) => frame,
            Err(_) => return (RelayErrorClass::Codec, false),
        };
        let bytes = match auth.encode_with_version(advertised) {
            Ok(bytes) => bytes,
            Err(_) => return (RelayErrorClass::Codec, false),
        };
        shared.bump(|s| s.frames_tx[MSG_AUTH as usize] += 1);
        if let Err(e) = ws.write_binary(&bytes).await {
            return (ws_error_class(&e), false);
        }
        let first = match within_deadline(
            clock.as_ref(),
            auth_anchor + AUTH_RESPONSE_TIMEOUT,
            RelayErrorClass::AuthTimeout,
            ws.read_message(),
        )
        .await
        {
            Err(timeout_err) => return (timeout_err.class(), false),
            Ok(Err(e)) => {
                // §3.4: auth failure = silent close. DURING the auth phase
                // an EOF/close IS the typed rejection (an EOF here is how
                // the server says no); other transports errors keep their
                // own classes.
                let class = match &e {
                    WsError::Eof => auth_rejected(),
                    other => ws_error_class(other),
                };
                return (class, false);
            }
            Ok(Ok(msg)) => msg,
        };
        match first {
            // NOTE: the pre-auth read IS cancelled by the 8s budget (the
            // only read cancellation in this module). A WS ping arriving in
            // that exact window would poison the session — fail-closed
            // redial, by construction.
            WsMessage::Binary(bytes) => {
                // Verify the server selected no version above the one we
                // advertised, then let the response's OWN version pick the
                // layout (`ValidateSelectedVersion`, message.go:251-262).
                let (frame, selected) = match Frame::decode_auth_response(&bytes, advertised) {
                    Ok(pair) => pair,
                    Err(RelayError::UnexpectedType(_)) | Err(RelayError::BadVersion(_)) => {
                        return (RelayErrorClass::AuthProtocol, false);
                    }
                    Err(_) => return (RelayErrorClass::Codec, false),
                };
                let instance_url = match frame {
                    Frame::AuthResponse { instance_url }
                    | Frame::AuthResponseV2 { instance_url, .. } => instance_url,
                    // Unreachable: decode_auth_response type-checks the frame.
                    _ => return (RelayErrorClass::AuthProtocol, false),
                };
                {
                    // 0.0.34 (peer-status lag REPORT §5 F1): `relay.current_url`
                    // is rendered (详情页中继地址) — a REAL change of the
                    // effective session URL is an edge. The flag is set inside
                    // the stats guard and the edge raised OUTSIDE it.
                    let effective_url = url.config_string();
                    let mut url_changed = false;
                    shared.bump(|s| {
                        s.frames_rx[MSG_AUTH_RESPONSE as usize] += 1;
                        s.instance_url = Some(instance_url);
                        if s.current_url.as_deref() != Some(effective_url.as_str()) {
                            url_changed = true;
                        }
                        s.current_url = Some(effective_url);
                        s.auth_successes += 1;
                    });
                    if url_changed {
                        crate::status_events::edge("relay-url");
                    }
                    (ws, selected)
                }
            }
            WsMessage::Closed(_) => return (auth_rejected(), false),
            WsMessage::Text(_) | WsMessage::Pong(_) => {
                return (RelayErrorClass::AuthProtocol, false)
            }
        }
    };

    // ---- Ready (§4/§5) ----
    // Liveness is anchored to the LAST INBOUND instant — captured BEFORE the
    // observable Ready transition — never to "loop entry time": an owner
    // that observes Ready and immediately advances the clock must not have
    // its signal lost to a deadline recomputed after the jump.
    let anchor = clock.now();
    let anchor_unix = clock.unix_now();
    shared.set_state(RelayState::Ready);
    let (msg_tx, mut msg_rx) = mpsc::channel(SESSION_MSG_CAP);
    let (io_tx, io_rx) = mpsc::channel::<IoReq>(IO_CAP);
    // The reader owns the WsClient and ALL socket I/O from here on; the
    // session (and through it every caller) only sends I/O requests.
    // `reader` OWNS the join handle: dropping it aborts the reader, so the
    // reader can never outlive this session (see [`ReaderTask`]).
    let reader =
        ReaderTask(tokio::spawn(reader_loop(ws, msg_tx, io_rx, shared.clone(), selected)));
    let mut last_inbound = anchor;
    // Token expiry mapped onto the monotonic domain for the wake trigger,
    // anchored to the same instant (the authoritative check re-reads the
    // unix clock when it fires).
    let token_deadline_mono =
        anchor + Duration::from_secs(expires_at_unix.saturating_sub(anchor_unix));
    let mut waiters: HashMap<
        PeerId,
        (Vec<oneshot::Sender<Result<(), RelayClientError>>>, Instant),
    > = HashMap::new();
    let class = loop {
        let mut deadline = last_inbound + KEEPALIVE_TIMEOUT;
        if token_deadline_mono < deadline {
            deadline = token_deadline_mono;
        }
        for (_, (_, waiter_deadline)) in waiters.iter() {
            if *waiter_deadline < deadline {
                deadline = *waiter_deadline;
            }
        }
        tokio::select! {
            msg = msg_rx.recv() => match msg {
                None => break RelayErrorClass::ConnectionLost,
                Some(SessionMsg::KeepAlive) => {
                    last_inbound = clock.now();
                }
                Some(SessionMsg::UnknownFrame) => {
                    // Drop + keep (upstream client behavior).
                    shared.bump(|s| s.unknown_frames_rx += 1);
                }
                Some(SessionMsg::DecodeError) => break RelayErrorClass::Codec,
                Some(SessionMsg::Ended(class)) => break class,
                Some(SessionMsg::Frame(frame)) => {
                    // ANY inbound frame proves liveness (§5; task: 35s 无
                    // 入站判死).
                    last_inbound = clock.now();
                    let frame_type = frame.msg_type();
                    shared.bump(|s| s.frames_rx[frame_type as usize] += 1);
                    match classify_inbound(frame) {
                        InboundAction::EchoHealthCheck => {
                            // Fire and forget: the echo is best effort; a
                            // dying reader ends the session anyway.
                            let _ = send_io(&io_tx, &shared, Frame::HealthCheck).await;
                            // N2 P4 (frozen §4 R row): the production answer
                            // to a SERVER-driven HealthCheck is the R A-event.
                            // Armed-only; no-op otherwise.
                            let _ = crate::n2_a_event::healthcheck_answered();
                        }
                        InboundAction::DeliverTransport { sender, payload } => {
                            shared.bump(|s| s.transport_rx_bytes += payload.len() as u64);
                            if inbound_tx.send((sender, payload)).await.is_err() {
                                shared.bump(|s| s.inbound_dropped_full += 1);
                            }
                        }
                        InboundAction::PeersOnline { peer_ids } => {
                            shared.bump(|s| s.peers_online_rx += 1);
                            let mut presence =
                                shared.presence.lock().expect("relay presence lock");
                            for peer in peer_ids {
                                emit(&format!("relay: peers-online|peer={}", peer.readable()));
                                presence.insert(peer.clone(), true);
                                if let Some((replies, _)) = waiters.remove(&peer) {
                                    for reply in replies {
                                        let _ = reply.send(Ok(()));
                                    }
                                }
                            }
                        }
                        InboundAction::PeersWentOffline { peer_ids } => {
                            shared.bump(|s| s.peers_went_offline_rx += 1);
                            let mut presence =
                                shared.presence.lock().expect("relay presence lock");
                            for peer in peer_ids {
                                emit(&format!(
                                    "relay: peers-went-offline|peer={}",
                                    peer.readable()
                                ));
                                presence.insert(peer.clone(), false);
                                if let Some((replies, _)) = waiters.remove(&peer) {
                                    for reply in replies {
                                        let _ = reply
                                            .send(Err(RelayClientError::ConnectionLost));
                                    }
                                }
                            }
                        }
                        InboundAction::EndSession => break RelayErrorClass::ServerClosed,
                        InboundAction::Ignore => {}
                    }
                }
            },
            cmd = cmd_rx.recv() => match cmd {
                None => break RelayErrorClass::ConnectionLost,
                Some(SessionCmd::GracefulClose) => {
                    // §4.2: relay Close = graceful exit of the WHOLE
                    // connection. Acked by the reader AFTER the frame is on
                    // the wire (the reader owns all frames_tx counting); if
                    // the reader died first, the teardown decision is
                    // unchanged.
                    //
                    // BOTH steps are bounded by [`WRITE_TIMEOUT`] (upstream
                    // #8675): the close frame rides the same socket as every
                    // other write, so a stalled wire must not keep this
                    // session (and its socket) alive past the write
                    // deadline. A timeout still exits with `Stopped` — the
                    // teardown happened, only the close frame did not.
                    let (ack_tx, ack_rx) = oneshot::channel();
                    let mut write_stalled = false;
                    match tokio::time::timeout(
                        WRITE_TIMEOUT,
                        io_tx.send(IoReq::WriteCloseAndStop(Frame::Close, ack_tx)),
                    )
                    .await
                    {
                        Ok(Ok(())) => match tokio::time::timeout(WRITE_TIMEOUT, ack_rx).await {
                            // Acked, or the reader died before acking: the
                            // teardown decision is unchanged either way.
                            Ok(_acked) => {}
                            Err(_elapsed) => write_stalled = true,
                        },
                        Ok(Err(_reader_gone)) => {}
                        Err(_elapsed) => write_stalled = true,
                    }
                    if write_stalled {
                        shared.bump(|s| s.write_timeouts += 1);
                    }
                    break RelayErrorClass::Stopped;
                }
                Some(SessionCmd::SendTransport { peer, payload }) => {
                    // Presence may have flipped since the handle check.
                    if shared.is_offline(&peer) {
                        shared.bump(|s| s.send_rejected_offline += 1);
                        continue;
                    }
                    // Fire and forget: delivery is the relay server's job
                    // now; a full queue was already counted as a drop.
                    let _ = send_io(&io_tx, &shared, Frame::Transport { peer_id: peer, payload })
                        .await;
                }
                Some(SessionCmd::Subscribe { peer, reply }) => {
                    if waiters.contains_key(&peer) {
                        let _ = reply.send(Err(RelayClientError::SubscribeDuplicate));
                        continue;
                    }
                    let frame = Frame::SubscribePeerState { peer_ids: vec![peer.clone()] };
                    if send_io(&io_tx, &shared, frame).await.is_err() {
                        let _ = reply.send(Err(RelayClientError::ConnectionLost));
                        break RelayErrorClass::ConnectionLost;
                    }
                    waiters.insert(peer, (vec![reply], clock.now() + OPEN_CONN_TIMEOUT));
                }
            },
            _ = clock.sleep_until(deadline) => {
                let now = clock.now();
                if now >= last_inbound + KEEPALIVE_TIMEOUT {
                    // §5: 35s without inbound ⇒ dead ⇒ reconnect. Never
                    // silently fake-alive.
                    break RelayErrorClass::KeepaliveTimeout;
                }
                if clock.unix_now() >= expires_at_unix {
                    // Fail-closed (task §6): an expired token kills the
                    // session; nothing further is sent with it. STRICTER
                    // than upstream — deliberate, documented deviation.
                    break RelayErrorClass::TokenExpired;
                }
                // OpenConn timeouts: resolve + unsubscribe (§4.1).
                let expired: Vec<PeerId> = waiters
                    .iter()
                    .filter(|(_, (_, waiter_deadline))| now >= *waiter_deadline)
                    .map(|(peer, _)| peer.clone())
                    .collect();
                for peer in expired {
                    if let Some((replies, _)) = waiters.remove(&peer) {
                        for reply in replies {
                            let _ = reply.send(Err(RelayClientError::OpenConnTimeout));
                        }
                        // §4.1: timeout unsubscribes the interest (fire and
                        // forget — the session may be ending anyway).
                        let _ = send_io(
                            &io_tx,
                            &shared,
                            Frame::UnsubscribePeerState { peer_ids: vec![peer] },
                        )
                        .await;
                    }
                }
            }
        }
    };
    // Reap the reader: it owns the socket, so its task must not outlive this
    // function (every exit path is listed on [`ReaderTask`]). Dropping
    // `io_tx` first is the ordinary stop signal; the guard is the backstop
    // for a reader parked in a stalled write. Frames still queued are dropped
    // — the session is already over.
    drop(io_tx);
    drop(reader);
    // Any op still parked on a waiter learns the session ended.
    for (_, (replies, _)) in waiters.drain() {
        for reply in replies {
            let _ = reply.send(Err(RelayClientError::ConnectionLost));
        }
    }
    clear_presence(&shared);
    (class, true)
}

/// The session's I/O owner: the ONLY task touching the socket after the
/// handshake. Reads are never cancelled mid-parse unless the session itself
/// is over (the select below re-polls both arms; a write request simply
/// interleaves between complete inbound messages — the wire is FIFO, so a
/// Subscribe is always out before any answer can be processed). Every WRITE
/// is bounded by [`WRITE_TIMEOUT`]; a stalled write breaks the loop and ends
/// the session (the socket is unusable after a cancelled write).
async fn reader_loop(
    mut ws: WsClient<BoxStream>,
    msg_tx: mpsc::Sender<SessionMsg>,
    mut io_rx: mpsc::Receiver<IoReq>,
    shared: Arc<Shared>,
    version: ProtocolVersion,
) {
    // Test-only drop-guard probe: the write-deadline test asserts this reader
    // TASK disappeared, not merely that the reported state moved.
    #[cfg(test)]
    let _probe = ReaderProbe::new(&shared);
    loop {
        tokio::select! {
            msg = ws.read_message() => {
                let out = match msg {
                    Ok(WsMessage::Binary(bytes)) => match Frame::decode_with_version(&bytes, version)
                    {
                        Ok(frame) => SessionMsg::Frame(frame),
                        Err(RelayError::UnknownType(_)) => SessionMsg::UnknownFrame,
                        // §2.6: one relay frame per binary WS message;
                        // anything else undecodable is a fail-closed break.
                        Err(_) => SessionMsg::DecodeError,
                    },
                    // Text is a relay-protocol violation on this socket (§2.6).
                    Ok(WsMessage::Text(_)) => SessionMsg::Ended(RelayErrorClass::Ws),
                    Ok(WsMessage::Pong(_)) => SessionMsg::KeepAlive,
                    Ok(WsMessage::Closed(_)) => SessionMsg::Ended(RelayErrorClass::ServerClosed),
                    Err(e) => SessionMsg::Ended(ws_error_class(&e)),
                };
                if msg_tx.send(out).await.is_err() {
                    break;
                }
            }
            req = io_rx.recv() => match req {
                None => break, // session over: stop owning the socket
                Some(IoReq::Write(frame)) => {
                    if matches!(
                        write_owned(&mut ws, &shared, frame, version).await,
                        WriteOutcome::TimedOut
                    ) {
                        // Upstream #8675: a write that cannot complete in 10s
                        // means the peer stopped draining. Count it, tell the
                        // session, and break so the socket is dropped.
                        shared.bump(|s| s.write_timeouts += 1);
                        let _ = msg_tx
                            .send(SessionMsg::Ended(RelayErrorClass::WriteTimeout))
                            .await;
                        break;
                    }
                }
                Some(IoReq::WriteCloseAndStop(frame, ack)) => {
                    // Graceful teardown stays BEST EFFORT and bounded: a
                    // close that never reaches the wire must not keep the
                    // session alive. No Ended message here — the session is
                    // already leaving with `Stopped`, and sending would
                    // deadlock against its ack await if the msg queue were
                    // full.
                    if matches!(
                        write_owned(&mut ws, &shared, frame, version).await,
                        WriteOutcome::TimedOut
                    ) {
                        shared.bump(|s| s.write_timeouts += 1);
                    }
                    let _ = ack.send(());
                    break;
                }
            },
        }
    }
}

/// Result of one queued relay write.
enum WriteOutcome {
    /// Frame fully on the wire (frame/byte counters bumped).
    Sent,
    /// Dropped before it was fully on the wire (encode or I/O error).
    Dropped,
    /// The socket stalled past [`WRITE_TIMEOUT`]. The frame may be PARTIALLY
    /// on the wire and the WS state is undefined — the caller ends the
    /// session and never reuses the socket (upstream closes the conn).
    TimedOut,
}

/// Test-only live-reader probe (see `Shared::readers_alive`).
#[cfg(test)]
struct ReaderProbe {
    shared: Arc<Shared>,
}

#[cfg(test)]
impl ReaderProbe {
    fn new(shared: &Arc<Shared>) -> Self {
        shared.readers_alive.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        ReaderProbe { shared: shared.clone() }
    }
}

#[cfg(test)]
impl Drop for ReaderProbe {
    fn drop(&mut self) {
        self.shared.readers_alive.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Write one queued frame, counting it only when it is fully on the wire.
/// The write is bounded by [`WRITE_TIMEOUT`] (upstream #8675): a stalled
/// socket never pins the reader forever. A timed-out write leaves the frame
/// partially on the wire and the WS state undefined — the caller ends the
/// session instead of reusing the socket.
async fn write_owned(
    ws: &mut WsClient<BoxStream>,
    shared: &Shared,
    frame: Frame,
    version: ProtocolVersion,
) -> WriteOutcome {
    let frame_type = frame.msg_type();
    let payload_len = match &frame {
        Frame::Transport { payload, .. } => payload.len() as u64,
        _ => 0,
    };
    let bytes = match frame.encode_with_version(version) {
        Ok(bytes) => bytes,
        Err(_) => {
            shared.bump(|s| s.outbound_dropped += 1);
            return WriteOutcome::Dropped;
        }
    };
    match tokio::time::timeout(WRITE_TIMEOUT, ws.write_binary(&bytes)).await {
        Ok(Ok(())) => {
            shared.bump(move |s| {
                s.frames_tx[frame_type as usize] += 1;
                s.transport_tx_bytes += payload_len;
            });
            WriteOutcome::Sent
        }
        Ok(Err(_)) => {
            shared.bump(|s| s.outbound_dropped += 1);
            WriteOutcome::Dropped
        }
        // Counted by the caller (one write_timeout per timed-out write; the
        // frame is neither "sent" nor a pre-wire drop).
        Err(_elapsed) => WriteOutcome::TimedOut,
    }
}

/// Queue one frame to the reader. `Err(())` = the reader is gone (session
/// ending). A full queue counts as an upstream-shaped drop, never blocks.
async fn send_io(io_tx: &mpsc::Sender<IoReq>, shared: &Shared, frame: Frame) -> Result<(), ()> {
    match io_tx.try_send(IoReq::Write(frame)) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Full(_)) => {
            shared.bump(|s| s.outbound_dropped += 1);
            Ok(())
        }
        Err(mpsc::error::TrySendError::Closed(_)) => Err(()),
    }
}

/// Pure inbound-frame decision table (§2.2 receive set + §4/§5 semantics).
/// Unit-tested exhaustively; the session loop only executes it.
#[derive(Debug)]
enum InboundAction {
    /// §5: answer with the exact 2-byte `01 05` echo.
    EchoHealthCheck,
    /// §4.2 receive-side: the frame's id field is the SENDER.
    DeliverTransport { sender: PeerId, payload: Vec<u8> },
    PeersOnline { peer_ids: Vec<PeerId> },
    PeersWentOffline { peer_ids: Vec<PeerId> },
    /// §4.2: server ends the WHOLE relay connection.
    EndSession,
    /// Out-of-place types (AuthResponse after handshake, client→server
    /// types echoing back, Auth) — drop + keep (upstream client behavior).
    Ignore,
}

fn classify_inbound(frame: Frame) -> InboundAction {
    match frame {
        Frame::HealthCheck => InboundAction::EchoHealthCheck,
        Frame::Transport { peer_id, payload } => {
            InboundAction::DeliverTransport { sender: peer_id, payload }
        }
        Frame::PeersOnline { peer_ids } => InboundAction::PeersOnline { peer_ids },
        Frame::PeersWentOffline { peer_ids } => InboundAction::PeersWentOffline { peer_ids },
        Frame::Close => InboundAction::EndSession,
        Frame::Auth { .. }
        | Frame::AuthV2 { .. }
        | Frame::AuthResponse { .. }
        | Frame::AuthResponseV2 { .. }
        | Frame::SubscribePeerState { .. }
        | Frame::UnsubscribePeerState { .. } => InboundAction::Ignore,
    }
}

// ---------------------------------------------------------------------------
// unit tests — deterministic, injected clock/dialer, zero real sleeping
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relay::{MSG_HEALTH_CHECK, MSG_TRANSPORT};
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Trait-scope imports for poll-method syntax on the duplex helpers.
    use tokio::io::{AsyncRead, AsyncWrite};

    /// L5: a refused handshake is silent on the wire; both credential forms
    /// must say "peer-auth rejected" in the device log so a server-side
    /// `--peer-auth-required` flag day is diagnosable from the client side.
    #[test]
    fn peer_auth_rejection_diagnostics_cover_both_credential_forms() {
        assert!(PEER_AUTH_REJECTED_BOUND_DIAG.contains("peer-auth rejected"));
        assert!(PEER_AUTH_REJECTED_BOUND_DIAG.contains("--peer-auth-public-keys"));
        assert!(PEER_AUTH_REJECTED_LEGACY_DIAG.contains("peer-auth rejected"));
        assert!(PEER_AUTH_REJECTED_LEGACY_DIAG.contains("--peer-auth-required"));
    }

    // ---- URL parsing ------------------------------------------------------

    #[test]
    fn url_parse_maps_rel_and_rels_with_default_ports() {
        let rel = RelayUrl::parse("rel://relay.example").unwrap();
        assert_eq!(rel.scheme(), RelayScheme::Rel);
        assert_eq!(rel.host(), "relay.example");
        assert_eq!(rel.port(), 80, "§1.1: no relay default upstream → ws default 80");
        assert!(!rel.is_tls());
        assert_eq!(rel.ws_url(), "ws://relay.example:80");
        assert_eq!(rel.config_string(), "rel://relay.example:80");
        assert_eq!(rel.host_header(), "relay.example:80");

        let rels = RelayUrl::parse("rels://home.alfadb.cn:28443").unwrap();
        assert_eq!(rels.scheme(), RelayScheme::Rels);
        assert_eq!(rels.port(), 28443, "explicit port kept verbatim");
        assert!(rels.is_tls());
        assert_eq!(rels.ws_url(), "wss://home.alfadb.cn:28443");
        assert_eq!(rels.config_string(), "rels://home.alfadb.cn:28443");

        let rels_default = RelayUrl::parse("rels://relay.example").unwrap();
        assert_eq!(rels_default.port(), 443, "wss default 443");
    }

    #[test]
    fn url_parse_is_case_insensitive_like_url_schemes() {
        let upper = RelayUrl::parse("RELS://relay.example:443").unwrap();
        assert_eq!(upper.scheme(), RelayScheme::Rels);
        let mixed = RelayUrl::parse("Rel://relay.example").unwrap();
        assert_eq!(mixed.scheme(), RelayScheme::Rel);
    }

    #[test]
    fn url_parse_accepts_ipv6_literals() {
        let v6 = RelayUrl::parse("rel://[::1]:8080").unwrap();
        assert_eq!(v6.host(), "::1");
        assert_eq!(v6.port(), 8080);
        assert_eq!(v6.host_header(), "[::1]:8080");
        let v6_default = RelayUrl::parse("rels://[2001:db8::1]").unwrap();
        assert_eq!(v6_default.port(), 443);
        assert_eq!(v6_default.host_header(), "[2001:db8::1]:443");
    }

    #[test]
    fn url_parse_fails_closed_on_every_other_scheme() {
        for bad in [
            "quic://relay.example:443", // N13 plan: no QUIC this increment
            "turn://relay.example:3478",
            "http://relay.example",
            "https://relay.example",
            "ws://relay.example",
            "wss://relay.example",
            "foo://relay.example",
        ] {
            let err = RelayUrl::parse(bad).unwrap_err();
            assert_eq!(err, RelayClientError::UnsupportedUrl { reason: "scheme" }, "{bad}");
            assert_eq!(err.class(), RelayErrorClass::Url);
        }
    }

    #[test]
    fn url_parse_fails_closed_on_malformed_authorities() {
        let cases = [
            ("", "missing-scheme-separator"),
            ("rel://", "host-empty"),
            ("://host", "scheme"), // empty scheme never matches rel/rels
            ("rels://host/extra/path", "path-not-allowed"),
            ("rels://host?x=1", "path-not-allowed"),
            ("rels://user@host:443", "userinfo-not-allowed"),
            ("rels://host :443", "host"),
            ("rel:// host", "host"),
            ("rels://host:0", "port-range"),
            ("rels://host:65536", "port-range"),
            ("rels://host:-1", "port"),
            ("rels://host:abc", "port"),
            ("rels://host:", "port"),
            ("rels://nöthost:443", "not-ascii"),
            ("rels://[::1:443", "host"),
        ];
        for (input, reason) in cases {
            let err = RelayUrl::parse(input).unwrap_err();
            assert_eq!(err, RelayClientError::UnsupportedUrl { reason }, "input {input:?}");
        }
    }

    #[test]
    fn start_refuses_an_empty_url_list_fail_closed() {
        let urls: Vec<String> = Vec::new();
        let cfg = RelayClientConfig::new(&urls, "k", token_with_payload("1770000000"))
            .expect("zero urls parse trivially");
        let err = RelayClient::start(cfg).unwrap_err();
        assert_eq!(err, RelayClientError::UnsupportedUrl { reason: "no-urls" });
    }

    // ---- token expiry judgement ------------------------------------------

    const SIG_B64: &str = "paWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaU=";

    fn token_with_payload(payload: &str) -> AuthToken {
        AuthToken::from_management(payload, SIG_B64).expect("fabricated token is valid")
    }

    #[test]
    fn token_validity_boundaries_exact_past_and_future() {
        let token = token_with_payload("1770000000");
        // Exactly at the expiry second: already Expired (fail-closed rule).
        assert_eq!(
            token_validity(&token, 1_770_000_000),
            TokenValidity::Expired { expired_for: Duration::ZERO }
        );
        // Past.
        assert_eq!(
            token_validity(&token, 1_770_000_042),
            TokenValidity::Expired { expired_for: Duration::from_secs(42) }
        );
        // Ample remaining.
        assert_eq!(
            token_validity(&token, 1_760_000_000),
            TokenValidity::Valid {
                expires_at_unix: 1_770_000_000,
                remaining: Duration::from_secs(10_000_000)
            }
        );
        // One second before the boundary is still valid.
        assert_eq!(
            token_validity(&token, 1_769_999_999),
            TokenValidity::Valid {
                expires_at_unix: 1_770_000_000,
                remaining: Duration::from_secs(1)
            }
        );
    }

    #[test]
    fn token_validity_malformed_payloads_are_fail_closed() {
        // Non-digit ASCII payloads assemble as valid AuthTokens (the codec
        // allows any ASCII) but are useless as expiries → Malformed.
        for payload in ["not-digits", "12x4", "1770-0000", "+123", " 5"] {
            let token = AuthToken::from_management(payload, SIG_B64)
                .unwrap_or_else(|e| panic!("{payload:?} must assemble: {e}"));
            assert_eq!(
                token_validity(&token, 0),
                TokenValidity::Malformed,
                "{payload:?}"
            );
        }
        // An empty payload cannot assemble an AuthToken at all (codec).
        assert!(AuthToken::from_management("", SIG_B64).is_err());
    }

    // ---- backoff sequence -------------------------------------------------

    #[test]
    fn backoff_sequence_is_exact_and_capped_at_60s() {
        let want: Vec<Duration> = [2u64, 4, 8, 16, 32, 60, 60, 60, 60, 60]
            .iter()
            .map(|s| Duration::from_secs(*s))
            .collect();
        let got: Vec<Duration> = (0..10u32).map(backoff_delay).collect();
        assert_eq!(got, want, "exact deterministic sequence 2s×2 capped 60s");
    }

    // ---- inbound classification -------------------------------------------

    fn fixture_peer(tag: u8) -> PeerId {
        PeerId::from_wg_pubkey_string(&format!("relay-client-unit-peer-{tag:02}"))
    }

    #[test]
    fn inbound_classification_covers_the_whole_receive_set() {
        // HealthCheck → exact echo (01 05 pinned at the codec layer).
        assert!(matches!(classify_inbound(Frame::HealthCheck), InboundAction::EchoHealthCheck));
        // Transport: id field is the SENDER on the receive side (§4.2).
        match classify_inbound(Frame::Transport {
            peer_id: fixture_peer(1),
            payload: b"wg".to_vec(),
        }) {
            InboundAction::DeliverTransport { sender, payload } => {
                assert_eq!(sender, fixture_peer(1));
                assert_eq!(payload, b"wg");
            }
            other => panic!("want DeliverTransport, got {other:?}"),
        }
        match classify_inbound(Frame::PeersOnline { peer_ids: vec![fixture_peer(2)] }) {
            InboundAction::PeersOnline { peer_ids } => assert_eq!(peer_ids, vec![fixture_peer(2)]),
            other => panic!("got {other:?}"),
        }
        match classify_inbound(Frame::PeersWentOffline { peer_ids: vec![fixture_peer(2)] }) {
            InboundAction::PeersWentOffline { peer_ids } => {
                assert_eq!(peer_ids, vec![fixture_peer(2)])
            }
            other => panic!("got {other:?}"),
        }
        // Server Close ends the session (§4.2).
        assert!(matches!(classify_inbound(Frame::Close), InboundAction::EndSession));
        // Client→server types echoing back and post-handshake AuthResponse:
        // ignored.
        let ignore_cases = [
            Frame::AuthResponse { instance_url: "rels://late.example:1".into() },
            Frame::SubscribePeerState { peer_ids: vec![fixture_peer(3)] },
            Frame::UnsubscribePeerState { peer_ids: vec![fixture_peer(3)] },
        ];
        for frame in ignore_cases {
            let what = format!("{frame:?}");
            assert!(matches!(classify_inbound(frame), InboundAction::Ignore), "{what}");
        }
    }

    // ---- in-memory duplex + scripted WS server (no sockets) ---------------

    #[derive(Default)]
    struct HalfState {
        incoming: Vec<u8>,
        eof: bool,
        closed_for_write: bool,
        waker: Option<std::task::Waker>,
        /// The peer stopped draining the socket: every write into this half
        /// parks (poll_write → Pending) until woken. Drives the 10s
        /// per-write deadline (upstream #8675).
        block_writes: bool,
        /// Waker of a writer parked on `block_writes`.
        write_waker: Option<std::task::Waker>,
    }

    #[derive(Clone)]
    struct DuplexEnd {
        my: Arc<Mutex<HalfState>>,
        peer: Arc<Mutex<HalfState>>,
    }

    fn duplex_pair() -> (DuplexEnd, DuplexEnd) {
        let a = Arc::new(Mutex::new(HalfState::default()));
        let b = Arc::new(Mutex::new(HalfState::default()));
        (DuplexEnd { my: a.clone(), peer: b.clone() }, DuplexEnd { my: b, peer: a })
    }

    impl tokio::io::AsyncRead for DuplexEnd {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            let mut me = this.my.lock().unwrap();
            if me.incoming.is_empty() {
                if me.eof {
                    return Poll::Ready(Ok(())); // EOF: zero filled
                }
                me.waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let n = me.incoming.len().min(buf.remaining());
            buf.initialize_unfilled()[..n].copy_from_slice(&me.incoming[..n]);
            buf.advance(n);
            me.incoming.drain(..n);
            Poll::Ready(Ok(()))
        }
    }

    impl tokio::io::AsyncWrite for DuplexEnd {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            if this.my.lock().unwrap().closed_for_write {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed")));
            }
            let mut peer = this.peer.lock().unwrap();
            // The peer stopped reading: the writer PARKS in the socket, like
            // a real TCP send buffer whose receiver never drains.
            if peer.block_writes {
                peer.write_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            peer.incoming.extend_from_slice(buf);
            if let Some(w) = peer.waker.take() {
                w.wake();
            }
            Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            this.my.lock().unwrap().closed_for_write = true;
            let mut peer = this.peer.lock().unwrap();
            peer.eof = true;
            if let Some(w) = peer.waker.take() {
                w.wake();
            }
            Poll::Ready(Ok(()))
        }
    }

    // Raw stream helpers (no io-util: frozen feature set).
    async fn read_some(io: &mut DuplexEnd, buf: &mut [u8]) -> io::Result<usize> {
        std::future::poll_fn(|cx| {
            let mut rb = tokio::io::ReadBuf::new(buf);
            match Pin::new(&mut *io).poll_read(cx, &mut rb) {
                Poll::Ready(Ok(())) => Poll::Ready(Ok(rb.filled().len())),
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
                Poll::Pending => Poll::Pending,
            }
        })
        .await
    }

    async fn write_all(io: &mut DuplexEnd, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let n = std::future::poll_fn(|cx| Pin::new(&mut *io).poll_write(cx, data)).await?;
            data = &data[n..];
        }
        Ok(())
    }

    async fn read_exact(io: &mut DuplexEnd, out: &mut [u8]) -> io::Result<()> {
        let mut filled = 0;
        while filled < out.len() {
            let n = read_some(io, &mut out[filled..]).await?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            filled += n;
        }
        Ok(())
    }

    /// Send one unmasked server frame (server frames are never masked).
    async fn server_send(io: &mut DuplexEnd, payload: &[u8]) -> io::Result<()> {
        let mut wire = vec![0x82u8];
        if payload.len() < 126 {
            wire.push(payload.len() as u8);
        } else {
            wire.push(126);
            wire.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        wire.extend_from_slice(payload);
        write_all(io, &wire).await
    }

    /// Scripted in-memory relay server behaviors.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ScriptMode {
        /// Complete upgrade+Auth, then NEVER send anything: drives the 35s
        /// liveness death deterministically.
        Silent,
        /// Complete upgrade, consume the Auth frame, then answer NOTHING:
        /// drives the 8s AuthResponse budget deterministically.
        StallAuth,
        /// Complete upgrade+Auth, then STOP draining the socket: every client
        /// write parks in poll_write. Drives the 10s write deadline
        /// (upstream #8675) deterministically on tokio's paused clock.
        StallWrites,
        /// Complete upgrade+Auth, then push a HealthCheck every 10ms REAL
        /// time (test scaffolding only — the CLIENT clock stays virtual):
        /// keeps liveness alive while virtual time advances, so token
        /// expiry can be isolated from keepalive death.
        Heartbeat,
    }

    /// Scripted dialer: per-host plan queues; records dial order.
    struct ScriptedDialer {
        peer_id: PeerId,
        plans: Mutex<HashMap<String, VecDeque<DialPlan>>>,
        calls: Mutex<Vec<String>>,
        /// Per `Serve` dial (in dial-attempt order) count of Transport frames
        /// the scripted server actually READ off the wire. Receiver-side
        /// evidence: it is independent of every client-side counter, so it
        /// proves what the peer really got, not what the client believes.
        transport_rx: Mutex<Vec<Arc<AtomicUsize>>>,
    }

    enum DialPlan {
        Fail(&'static str),
        /// A connect that never settles: the worker stays inside the dial
        /// phase (bounded by the injected-clock `DIAL_TIMEOUT`), so the
        /// PREVIOUS session's typed end class survives for the assertion.
        Stall,
        Serve(ScriptMode),
    }

    impl RelayDialer for ScriptedDialer {
        fn dial(
            &self,
            url: &RelayUrl,
        ) -> Pin<Box<dyn Future<Output = Result<BoxStream, RelayClientError>> + Send>> {
            self.calls.lock().unwrap().push(url.config_string());
            let plan = self
                .plans
                .lock()
                .unwrap()
                .get_mut(&url.host)
                .and_then(|q| q.pop_front())
                .unwrap_or_else(|| panic!("script exhausted for {}", url.config_string()));
            match plan {
                DialPlan::Fail(why) => Box::pin(async move {
                    Err(RelayClientError::Dial(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        why,
                    )))
                }),
                DialPlan::Stall => Box::pin(std::future::pending()),
                DialPlan::Serve(mode) => {
                    let (client_end, server_end) = duplex_pair();
                    let expect_peer = self.peer_id.clone();
                    let transport_rx = Arc::new(AtomicUsize::new(0));
                    self.transport_rx.lock().unwrap().push(transport_rx.clone());
                    tokio::spawn(scripted_server(server_end, expect_peer, mode, transport_rx));
                    Box::pin(async move { Ok(Box::new(client_end) as BoxStream) })
                }
            }
        }
    }

    impl ScriptedDialer {
        fn new(peer_id: PeerId) -> Self {
            ScriptedDialer {
                peer_id,
                plans: Mutex::new(HashMap::new()),
                calls: Mutex::new(Vec::new()),
                transport_rx: Mutex::new(Vec::new()),
            }
        }

        fn plan(&self, host: &str, plans: impl IntoIterator<Item = DialPlan>) -> &Self {
            self.plans
                .lock()
                .unwrap()
                .insert(host.to_string(), plans.into_iter().collect());
            self
        }

        fn called(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        /// Transport frames each served connection really read, in dial order.
        fn session_rx_counts(&self) -> Vec<usize> {
            self.transport_rx
                .lock()
                .unwrap()
                .iter()
                .map(|c| c.load(Ordering::SeqCst))
                .collect()
        }
    }

    /// The minimal WS server side over the duplex: upgrade + Auth check +
    /// AuthResponse, then behave per script. Hand-rolled framing is small
    /// because client frames are always masked and our tests are small.
    /// `transport_rx` counts the Transport frames this connection really
    /// read off the wire (receiver-side evidence).
    async fn scripted_server(
        mut io: DuplexEnd,
        expect_peer: PeerId,
        mode: ScriptMode,
        transport_rx: Arc<AtomicUsize>,
    ) {
        // -- read the HTTP head --
        let mut head: Vec<u8> = Vec::new();
        loop {
            if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                head.truncate(pos);
                break;
            }
            let mut tmp = [0u8; 512];
            match read_some(&mut io, &mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => head.extend_from_slice(&tmp[..n]),
            }
        }
        let head = String::from_utf8(head).expect("utf8 handshake");
        assert!(head.starts_with("GET /relay HTTP/1.1\r\n"), "path pinned /relay: {head:?}");
        let key_line = head
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("sec-websocket-key:"))
            .expect("ws key present");
        let key = key_line.split_once(':').unwrap().1.trim().to_string();
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\
             \r\n",
            crate::ws::accept_key(&key)
        );
        write_all(&mut io, response.as_bytes()).await.expect("upgrade reply");

        // -- relay frames --
        loop {
            let mut header = [0u8; 2];
            if read_exact(&mut io, &mut header).await.is_err() {
                return;
            }
            assert_eq!(header[0] & 0x0F, 0x02, "client frames are binary");
            assert_eq!(header[1] & 0x80, 0x80, "client frames must be masked");
            let len7 = (header[1] & 0x7F) as usize;
            let payload_len = if len7 < 126 {
                len7
            } else if len7 == 126 {
                let mut ext = [0u8; 2];
                if read_exact(&mut io, &mut ext).await.is_err() {
                    return;
                }
                u16::from_be_bytes(ext) as usize
            } else {
                panic!("scripted server only sees small test frames");
            };
            let mut mask = [0u8; 4];
            if read_exact(&mut io, &mut mask).await.is_err() {
                return;
            }
            let mut payload = vec![0u8; payload_len];
            if read_exact(&mut io, &mut payload).await.is_err() {
                return;
            }
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
            let relay = Frame::decode(&payload).expect("client sends valid relay frames");
            if matches!(relay, Frame::Transport { .. }) {
                transport_rx.fetch_add(1, Ordering::SeqCst);
            }
            if let Frame::Auth { peer_id, .. } = relay {
                assert_eq!(peer_id, expect_peer, "auth carries OUR derived peer id");
                if mode != ScriptMode::StallAuth {
                    let reply = Frame::AuthResponse {
                        instance_url: "rels://scripted.relay.test:443".to_string(),
                    }
                    .encode()
                    .expect("auth response encodes");
                    let _ = server_send(&mut io, &reply).await;
                    if mode == ScriptMode::StallWrites {
                        // Peer stops reading: the relay client's next write
                        // parks in poll_write with no wake-up.
                        io.my.lock().unwrap().block_writes = true;
                    }
                    if mode == ScriptMode::Heartbeat {
                        // §5 server-side sender, shrunk for the test; dies
                        // with the duplex when the session/runtime ends.
                        loop {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                            if server_send(&mut io, &[0x01, 0x05]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    // ---- harness pieces ----------------------------------------------------

    const WG_PUBKEY: &str = "unit-relay-client-wg-pubkey-AQIDBAUGBwgJCgsMDQ4PEBESExQ=";

    fn unit_token(expires_at_unix: u64) -> AuthToken {
        token_with_payload(&expires_at_unix.to_string())
    }

    async fn wait_for(fuse: Duration, mut pred: impl FnMut() -> bool, what: &str) {
        match tokio::time::timeout(fuse, async {
            while !pred() {
                tokio::task::yield_now().await;
            }
        })
        .await
        {
            Ok(()) => {}
            Err(_) => panic!("condition not met within fuse: {what}"),
        }
    }

    fn started(
        urls: &[&str],
        token: AuthToken,
        dialer: &Arc<ScriptedDialer>,
        clock: &VirtualClock,
    ) -> RelayClient {
        let urls: Vec<String> = urls.iter().map(|s| s.to_string()).collect();
        let cfg = RelayClientConfig::new(&urls, WG_PUBKEY, token)
            .expect("unit urls parse")
            .with_clock(Arc::new(clock.clone()))
            .with_dialer(dialer.clone());
        RelayClient::start(cfg).expect("client starts")
    }

    // ---- illegal transitions / unauthenticated sends ------------------------

    // All unit tests use the CURRENT-THREAD runtime: the client's tasks
    // (worker/session/reader/scripted server) are fully cooperative and
    // `wait_for` yields to them explicitly — no worker-thread explosion
    // under full-suite parallel load, no scheduling starvation flake.
    #[tokio::test]
    async fn transport_before_ready_is_typed_rejected() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        // Every dial fails: the client never reaches Authenticating, let
        // alone Ready.
        dialer.plan("never.up", [DialPlan::Fail("scripted-fail")]);
        let client = started(&["rel://never.up:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(
            Duration::from_secs(5),
            || client.state() == RelayState::Reconnecting,
            "reconnecting after failed round",
        )
        .await;
        let err = client.send_to_peer(&fixture_peer(9), b"too early").unwrap_err();
        assert!(
            matches!(err, RelayClientError::NotReady { .. }),
            "unauthenticated send must be typed-rejected, got {err:?}"
        );
        let err = client.open_conn(&fixture_peer(9)).await.unwrap_err();
        assert!(matches!(err, RelayClientError::NotReady { .. }), "got {err:?}");
        // Nothing was ever sent anywhere.
        let stats = client.stats();
        assert_eq!(stats.frames_tx[MSG_TRANSPORT as usize], 0);
        assert_eq!(stats.transport_tx_bytes, 0);
        assert_eq!(stats.dial_attempts, 1);
        assert_eq!(dialer.called(), ["rel://never.up:1"]);
        client.stop();
    }

    #[tokio::test]
    async fn oversized_payload_rejected_before_any_wire_byte() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        dialer.plan("h", [DialPlan::Serve(ScriptMode::Silent)]);
        let client = started(&["rel://h:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "ready").await;

        let oversized = vec![0u8; MAX_TRANSPORT_PAYLOAD + 1];
        let err = client.send_to_peer(&fixture_peer(2), &oversized).unwrap_err();
        assert_eq!(
            err,
            RelayClientError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: MAX_MESSAGE_SIZE + 1 }
        );
        // Exactly at the ceiling (8820 − 38) is accepted.
        assert!(
            client.send_to_peer(&fixture_peer(2), &[0u8; MAX_TRANSPORT_PAYLOAD]).is_ok(),
            "boundary payload must pass"
        );
        client.stop();
    }

    // ---- full state machine over the scripted server ------------------------

    #[tokio::test]
    async fn network_change_reconnects_without_stopping_client() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        dialer.plan("switch", [DialPlan::Serve(ScriptMode::Silent), DialPlan::Serve(ScriptMode::Silent)]);
        let client = started(&["rel://switch:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "first ready").await;
        client.network_changed();
        wait_for(
            Duration::from_secs(5),
            || client.stats().reconnects == 1 && client.stats().auth_successes == 2,
            "ready after network change",
        ).await;
        assert_eq!(client.state(), RelayState::Ready);
        assert_eq!(client.stats().dial_attempts, 2);
        client.stop();
    }

    // ---- network-switch submission fence ------------------------------------

    /// A direct `Shared` with a settable reported state: exercises the REAL
    /// [`RelayClient::send_to_peer`] entry point while the test holds the
    /// receiving half of the command channel, so every counted submission is
    /// the actual command a live session would have consumed.
    fn fenced_client(state: RelayState) -> (RelayClient, Arc<Shared>) {
        let cfg = RelayClientConfig::new(
            &["rel://fence.test:1".to_string()],
            WG_PUBKEY,
            unit_token(1_770_003_600),
        )
        .expect("unit urls parse");
        let (in_tx, in_rx) = mpsc::channel(1);
        let (epoch_tx, _epoch_rx) = watch::channel(0u64);
        let (network_tx, _network_rx) = watch::channel(0u64);
        let (stop_tx, _stop_rx) = watch::channel(false);
        let shared = Arc::new(Shared {
            cfg,
            stats: Mutex::new(RelayStats { state, ..RelayStats::default() }),
            credential: Mutex::new(None),
            token_epoch_tx: epoch_tx,
            network_tx,
            stop_tx,
            session: Mutex::new(SessionSlot::default()),
            presence: Mutex::new(HashMap::new()),
            inbound: tokio::sync::Mutex::new(in_rx),
            #[cfg(test)]
            readers_alive: std::sync::atomic::AtomicUsize::new(0),
        });
        drop(in_tx);
        (RelayClient { shared: shared.clone() }, shared)
    }

    fn set_reported_state(shared: &Shared, state: RelayState) {
        shared.stats.lock().expect("relay stats lock").state = state;
    }

    /// Drain the test-side session receiver: the payloads a session really
    /// would have consumed, in order.
    fn drained_transports(rx: &mut mpsc::Receiver<SessionCmd>, peer: &PeerId) -> Vec<Vec<u8>> {
        let mut got = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                SessionCmd::SendTransport { peer: p, payload } => {
                    assert_eq!(&p, peer, "fenced send must target the requested peer");
                    got.push(payload);
                }
                SessionCmd::Subscribe { .. } => panic!("a send must submit a Transport"),
                SessionCmd::GracefulClose => panic!("a send must submit a Transport"),
            }
        }
        got
    }

    /// 0.0.34（peer-status lag REPORT §5 F1）：`relay.state` 是两个页面都渲染
    /// 的事实（中继徽标 + 详情行）。**真的变了**才抬边沿；重复设置同一状态
    /// 一次都不抬。断言用 `status_events` 的线程本地点数。
    #[test]
    fn relay_state_change_raises_one_edge_and_a_repeat_none() {
        use crate::status_events;
        let (_client, shared) = fenced_client(RelayState::Disconnected);
        let before = status_events::thread_edges();
        shared.set_state(RelayState::Dialing);
        assert_eq!(status_events::thread_edges(), before + 1, "a state change is ONE edge");
        assert_eq!(status_events::thread_last_reason(), "relay-state");
        let before = status_events::thread_edges();
        shared.set_state(RelayState::Dialing);
        assert_eq!(status_events::thread_edges(), before, "the same state is not an edge");
        // ... and the counters a session bumps (frames, reconnects) are not
        // edges either: `set_state` is the ONLY relay-state edge source.
        shared.bump(|s| {
            s.frames_tx[0] += 1;
            s.reconnects += 1;
            s.transport_tx_bytes += 128;
        });
        assert_eq!(status_events::thread_edges(), before, "relay counters are not edges");
    }

    #[test]
    fn network_switch_fences_old_sender_entry_point_synchronously() {
        let peer = fixture_peer(21);
        let (client, shared) = fenced_client(RelayState::Ready);

        // No session published yet: typed refusal, nothing enqueued anywhere.
        assert!(matches!(
            client.send_to_peer(&peer, b"no-session").unwrap_err(),
            RelayClientError::NotReady { .. }
        ));

        // Session A, published under generation 0 (the initial generation).
        let (tx_a, mut rx_a) = mpsc::channel::<SessionCmd>(CMD_CAP);
        assert!(shared.publish_session(0, tx_a.clone()), "gen-0 publish");
        assert!(client.send_to_peer(&peer, b"before-1").is_ok());
        assert!(client.send_to_peer(&peer, b"before-2").is_ok());

        // THE FENCE: once this returns, nothing new may enter session A.
        client.network_changed();
        // The fence deliberately does NOT touch the reported state (the
        // worker moves it when it is next scheduled), so the refusals below
        // can only come from the retired sender — not from a state display.
        assert_eq!(client.state(), RelayState::Ready, "state display untouched by the fence");
        for i in 0..8u8 {
            let err = client.send_to_peer(&peer, &[i]).unwrap_err();
            assert!(
                matches!(err, RelayClientError::NotReady { state: RelayState::Ready }),
                "post-switch send must be refused by the retired slot, got {err:?}"
            );
        }
        // Pre-switch commands are NOT recalled: exactly the two accepted
        // before the fence, and zero new ones.
        assert_eq!(
            drained_transports(&mut rx_a, &peer),
            vec![b"before-1".to_vec(), b"before-2".to_vec()],
            "old session holds exactly its pre-switch commands"
        );

        // A stale (old-generation) publisher cannot re-open the old sender …
        assert!(!shared.publish_session(0, tx_a.clone()), "stale publish must be refused");
        assert!(shared.session.lock().expect("relay session lock").live.is_none());
        // … and a late retire of a superseded generation is a no-op.
        shared.retire_session(0);
        assert!(shared.session.lock().expect("relay session lock").live.is_none());
        assert!(client.send_to_peer(&peer, b"still-fenced").is_err());
        assert!(
            drained_transports(&mut rx_a, &peer).is_empty(),
            "zero new enqueues on the old sender"
        );

        // The NEXT session accepts only once it is really Ready.
        let (tx_b, mut rx_b) = mpsc::channel::<SessionCmd>(CMD_CAP);
        assert!(shared.publish_session(1, tx_b.clone()), "current-generation publish");
        set_reported_state(&shared, RelayState::Dialing);
        let err = client.send_to_peer(&peer, b"too-early").unwrap_err();
        assert!(
            matches!(err, RelayClientError::NotReady { state: RelayState::Dialing }),
            "{err:?}"
        );
        set_reported_state(&shared, RelayState::Ready);
        assert!(client.send_to_peer(&peer, b"after-ready").is_ok());
        assert_eq!(drained_transports(&mut rx_b, &peer), vec![b"after-ready".to_vec()]);

        // Repeated notifications: each one re-fences (generation 1 → 3 here),
        // and only the newest generation may publish.
        client.network_changed();
        client.network_changed();
        assert_eq!(shared.network_generation(), 3, "one bump per notification");
        assert_eq!(client.state(), RelayState::Ready, "still the same reported state");
        assert!(client.send_to_peer(&peer, b"after-repeat").is_err());
        assert!(
            drained_transports(&mut rx_b, &peer).is_empty(),
            "no new enqueue on the superseded sender"
        );
        assert!(!shared.publish_session(0, tx_a.clone()));
        assert!(!shared.publish_session(1, tx_b.clone()));
        assert!(!shared.publish_session(2, tx_b.clone()));
        let (tx_c, mut rx_c) = mpsc::channel::<SessionCmd>(CMD_CAP);
        assert!(shared.publish_session(3, tx_c.clone()), "gen-3 publish");

        // A late worker retiring generation 1 must not clear the NEW state.
        shared.retire_session(1);
        assert!(
            shared.session.lock().expect("relay session lock").live.is_some(),
            "late retire must not clear a newer session"
        );
        assert!(client.send_to_peer(&peer, b"newer").is_ok());
        assert_eq!(drained_transports(&mut rx_c, &peer), vec![b"newer".to_vec()]);

        // Disconnected: refused typed, nothing enqueued.
        set_reported_state(&shared, RelayState::Disconnected);
        let err = client.send_to_peer(&peer, b"gone").unwrap_err();
        assert!(
            matches!(err, RelayClientError::NotReady { state: RelayState::Disconnected }),
            "{err:?}"
        );
        // Reconnected: the same gen-3 session accepts again, exactly once.
        set_reported_state(&shared, RelayState::Ready);
        assert!(client.send_to_peer(&peer, b"reconnected").is_ok());
        assert_eq!(drained_transports(&mut rx_c, &peer), vec![b"reconnected".to_vec()]);
        assert!(drained_transports(&mut rx_a, &peer).is_empty(), "old sender frozen");
        assert!(drained_transports(&mut rx_b, &peer).is_empty(), "superseded sender frozen");
    }

    #[tokio::test]
    async fn network_switch_blocks_new_wire_traffic_until_the_next_session_is_ready() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        dialer.plan(
            "switch",
            [
                DialPlan::Serve(ScriptMode::Silent),
                DialPlan::Serve(ScriptMode::Silent),
                DialPlan::Serve(ScriptMode::Silent),
            ],
        );
        let client = started(&["rel://switch:1"], unit_token(1_770_003_600), &dialer, &clock);
        let peer = fixture_peer(31);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "session 1 ready")
            .await;

        // A datagram accepted before the switch is REAL wire traffic on
        // session 1 (receiver-side count, not a client-side boolean).
        client.send_to_peer(&peer, b"pre-switch").expect("session 1 accepts");
        wait_for(
            Duration::from_secs(5),
            || dialer.session_rx_counts() == vec![1],
            "session 1 really read the pre-switch datagram",
        )
        .await;

        // THE FENCE on the real client: this returns while the worker has not
        // been scheduled yet (current-thread runtime), so the reported state
        // still says Ready …
        client.network_changed();
        assert_eq!(client.state(), RelayState::Ready, "state display still Ready");
        // … and every new submission is refused anyway.
        for i in 0..8u8 {
            let err = client.send_to_peer(&peer, &[i]).expect_err("post-switch send");
            assert!(matches!(err, RelayClientError::NotReady { .. }), "{err:?}");
        }

        // The worker aborts session 1, dials, and session 2 reaches Ready.
        wait_for(
            Duration::from_secs(5),
            || client.stats().auth_successes == 2 && client.state() == RelayState::Ready,
            "session 2 ready",
        )
        .await;
        client.send_to_peer(&peer, b"post-switch").expect("session 2 accepts");
        wait_for(
            Duration::from_secs(5),
            || dialer.session_rx_counts() == vec![1, 1],
            "session 2 really read the post-switch datagram",
        )
        .await;

        // A repeated notification behaves identically; both old sessions stay
        // frozen at exactly the one byte each admitted before its fence.
        client.network_changed();
        for i in 0..4u8 {
            assert!(client.send_to_peer(&peer, &[i]).is_err(), "post-switch send");
        }
        wait_for(
            Duration::from_secs(5),
            || client.stats().auth_successes == 3 && client.state() == RelayState::Ready,
            "session 3 ready",
        )
        .await;
        client.send_to_peer(&peer, b"third").expect("session 3 accepts");
        wait_for(
            Duration::from_secs(5),
            || dialer.session_rx_counts() == vec![1, 1, 1],
            "session 3 really read its datagram",
        )
        .await;
        assert_eq!(
            dialer.session_rx_counts(),
            vec![1, 1, 1],
            "one datagram per session: none was admitted after that session's fence"
        );

        // Disconnect: the terminal client refuses typed and enqueues nothing.
        client.stop();
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Dead, "dead").await;
        let err = client.send_to_peer(&peer, b"after-stop").unwrap_err();
        assert!(matches!(err, RelayClientError::NotReady { .. }), "{err:?}");
        assert_eq!(dialer.session_rx_counts(), vec![1, 1, 1], "no wire traffic after stop");
    }

    #[tokio::test]
    async fn state_transitions_scripted_reach_ready_then_keepalive_death() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        // Two scripted servers: the initial session AND the fast reconnect
        // after the 35s liveness death (same URL → same plan key).
        dialer.plan(
            "h",
            [DialPlan::Serve(ScriptMode::Silent), DialPlan::Serve(ScriptMode::Silent)],
        );
        let client = started(&["rel://h:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "ready").await;

        let stats = client.stats();
        assert_eq!(
            stats.state_history,
            vec![
                RelayState::Disconnected,
                RelayState::Dialing,
                RelayState::Handshaking,
                RelayState::Authenticating,
                RelayState::Ready,
            ],
            "exact transition path with zero real network"
        );
        assert_eq!(stats.auth_successes, 1);
        assert_eq!(stats.current_url.as_deref(), Some("rel://h:1"));
        assert_eq!(stats.instance_url.as_deref(), Some("rels://scripted.relay.test:443"));
        assert_eq!(stats.frames_tx[MSG_AUTH as usize], 1);
        assert_eq!(stats.frames_rx[MSG_AUTH_RESPONSE as usize], 1);

        // 35s 判死: advance the INJECTED clock past the keepalive window —
        // the scripted server never sends anything, so this must kill the
        // session. No real second passes.
        clock.advance(Duration::from_secs(36));
        // The reconnect dial's counter bump trails the session-end record by
        // a scheduling step — wait for BOTH, never assert right after a wait.
        wait_for(
            Duration::from_secs(5),
            || client.stats().reconnects == 1 && client.stats().dial_attempts == 2,
            "reconnect with fast re-dial",
        )
        .await;
        let stats = client.stats();
        assert_eq!(stats.last_error_class, Some(RelayErrorClass::KeepaliveTimeout));
        // Fast reconnect to the same server engaged (no backoff, 2nd dial).
        assert!(stats.observed_backoff.is_empty(), "fast path has no backoff");
        assert_eq!(stats.dial_attempts, 2);
        wait_for(
            Duration::from_secs(5),
            || client.state() == RelayState::Ready,
            "ready again",
        )
        .await;
        let stats = client.stats();
        assert_eq!(
            stats.state_history,
            vec![
                RelayState::Disconnected,
                RelayState::Dialing,
                RelayState::Handshaking,
                RelayState::Authenticating,
                RelayState::Ready,
                RelayState::Reconnecting,
                RelayState::Dialing,
                RelayState::Handshaking,
                RelayState::Authenticating,
                RelayState::Ready,
            ],
        );
        client.stop();
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Dead, "dead").await;
    }

    #[tokio::test]
    async fn auth_timeout_is_typed_and_retry_stays_on_the_backoff() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        // StallAuth: upgrade completes, Auth is consumed, NO answer → the
        // 8s AuthResponse budget must fire, on the injected clock. Three
        // plans: attempt #1 and #2 stall; #3 stays unused (stop arrives).
        dialer.plan(
            "stall",
            [
                DialPlan::Serve(ScriptMode::StallAuth),
                DialPlan::Serve(ScriptMode::StallAuth),
                DialPlan::Serve(ScriptMode::StallAuth),
            ],
        );
        let client = started(&["rel://stall:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(
            Duration::from_secs(5),
            || client.state() == RelayState::Authenticating,
            "authenticating",
        )
        .await;
        clock.advance(Duration::from_secs(8));
        wait_for(Duration::from_secs(5), || {
            client.stats().last_error_class == Some(RelayErrorClass::AuthTimeout)
        }, "auth budget fired typed")
        .await;
        let stats = client.stats();
        assert_eq!(stats.reconnects, 0, "a session that never went Ready is not a reconnect");
        assert_eq!(stats.auth_successes, 0);
        // The 2s backoff for the retry is recorded at round-arm time —
        // wait for the record itself, never assert right after a wait.
        wait_for(
            Duration::from_secs(5),
            || client.stats().observed_backoff == vec![Duration::from_secs(2)],
            "first backoff recorded",
        )
        .await;
        assert_eq!(client.stats().last_error_class, Some(RelayErrorClass::AuthTimeout));
        clock.advance(Duration::from_secs(2));
        wait_for(
            Duration::from_secs(5),
            || client.stats().dial_attempts == 2 && client.state() == RelayState::Authenticating,
            "second attempt reached authenticating",
        )
        .await;
        clock.advance(Duration::from_secs(8));
        wait_for(
            Duration::from_secs(5),
            || client.stats().observed_backoff == vec![Duration::from_secs(2), Duration::from_secs(4)],
            "second backoff recorded",
        )
        .await;
        clock.advance(Duration::from_secs(4));
        wait_for(Duration::from_secs(5), || client.stats().dial_attempts == 3, "third attempt")
            .await;
        assert_eq!(
            client.stats().observed_backoff,
            vec![Duration::from_secs(2), Duration::from_secs(4)],
            "exact exponential backoff, no retry addiction"
        );
        client.stop();
    }

    #[tokio::test]
    async fn token_expired_at_start_never_dials_then_recovers_on_update() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        dialer.plan("h", [DialPlan::Serve(ScriptMode::Silent)]);
        // Payload already in the past at virtual time zero.
        let client = started(&["rel://h:1"], unit_token(1_000_000_000), &dialer, &clock);
        wait_for(
            Duration::from_secs(5),
            || client.stats().last_error_class == Some(RelayErrorClass::TokenExpired),
            "fail-closed on expired token",
        )
        .await;
        let stats = client.stats();
        assert_eq!(stats.dial_attempts, 0, "NOTHING dialed with an expired token");
        assert!(dialer.called().is_empty(), "dialer never invoked");
        assert_eq!(stats.state, RelayState::Reconnecting);
        assert_eq!(
            client.token_validity(),
            TokenValidity::Expired { expired_for: Duration::from_secs(770_000_000) }
        );
        assert!(stats.token_expired_refusals >= 1);

        // Fresh token ⇒ the hold wakes instantly (watch channel) and the
        // client connects.
        client.update_token(unit_token(1_770_003_600));
        wait_for(
            Duration::from_secs(5),
            || client.state() == RelayState::Ready,
            "ready after update",
        )
        .await;
        match client.token_validity() {
            TokenValidity::Valid { remaining, .. } => {
                assert_eq!(remaining, Duration::from_secs(3_600))
            }
            other => panic!("want Valid, got {other:?}"),
        }
        assert_eq!(dialer.called(), ["rel://h:1"]);
        client.stop();
    }

    #[tokio::test]
    async fn token_expiry_mid_session_fails_closed_until_refresh() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        // Heartbeat servers keep liveness alive so ONLY the token deadline
        // can end the session — isolating the token path from keepalive.
        dialer.plan(
            "h",
            [
                DialPlan::Serve(ScriptMode::Heartbeat),
                DialPlan::Serve(ScriptMode::Heartbeat),
            ],
        );
        // Token lives 600 virtual seconds.
        let client = started(&["rel://h:1"], unit_token(1_770_000_600), &dialer, &clock);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "ready").await;
        // HealthChecks really are flowing (server-initiated, §5).
        wait_for(
            Duration::from_secs(5),
            || client.stats().frames_rx[MSG_HEALTH_CHECK as usize] >= 2,
            "heartbeats arriving",
        )
        .await;

        // 700s: past the 600s token expiry, session must die fail-closed.
        clock.advance(Duration::from_secs(700));
        wait_for(
            Duration::from_secs(5),
            || client.stats().last_error_class == Some(RelayErrorClass::TokenExpired),
            "mid-session token expiry kills the session",
        )
        .await;
        assert_eq!(client.state(), RelayState::Reconnecting);
        let frozen_attempts = client.stats().dial_attempts;
        let frozen_calls = dialer.called().len();
        assert_eq!(frozen_attempts, 1, "only the initial dial happened");

        // Hold: no dial while the token stays expired, even far past the
        // re-check ticks (the gate re-refuses every time). Elapsed virtual
        // = 1300s, expiry at 600s ⇒ expired_for = 700s.
        clock.advance(Duration::from_secs(600));
        wait_for(
            Duration::from_secs(5),
            || {
                client.token_validity()
                    == TokenValidity::Expired { expired_for: Duration::from_secs(700) }
            },
            "virtual unix clock moved to 700s past expiry",
        )
        .await;
        assert_eq!(client.stats().dial_attempts, frozen_attempts, "no dials while expired");
        assert_eq!(dialer.called().len(), frozen_calls);

        // Fresh token → dial resumes → Ready on the 2nd scripted server.
        client.update_token(unit_token(1_770_100_000));
        wait_for(
            Duration::from_secs(5),
            || client.state() == RelayState::Ready,
            "ready after refresh",
        )
        .await;
        assert_eq!(dialer.called().len(), frozen_calls + 1);
        client.stop();
    }

    #[tokio::test]
    async fn multi_url_concurrent_first_win_is_bounded() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        dialer.plan("dead.relay", [DialPlan::Fail("unreachable-by-script")]);
        dialer.plan("alive.relay", [DialPlan::Serve(ScriptMode::Silent)]);
        let client = started(
            &["rel://dead.relay:1", "rel://alive.relay:2"],
            unit_token(1_770_003_600),
            &dialer,
            &clock,
        );
        wait_for(
            Duration::from_secs(5),
            || {
                client.state() == RelayState::Ready
                    && client.stats().dial_attempts == 2
                    && dialer.called().len() == 2
            },
            "winner ready with both dials recorded",
        )
        .await;
        let stats = client.stats();
        assert_eq!(
            stats.current_url.as_deref(),
            Some("rel://alive.relay:2"),
            "first WINNER (stats: {stats:?})"
        );
        assert_eq!(stats.dial_attempts, 2, "both URLs dialed exactly once (≤7 cap)");
        assert_eq!(dialer.called().len(), 2, "dial order log: {:?}", dialer.called());
        assert!(
            stats.observed_backoff.is_empty(),
            "initial round needs no backoff (stats: {stats:?})"
        );
        client.stop();
    }

    #[tokio::test]
    async fn keepalive_boundary_is_exactly_35s() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        // Second plan: the fast reconnect after the death dials the same
        // URL again.
        dialer.plan("h", [DialPlan::Serve(ScriptMode::Silent), DialPlan::Serve(ScriptMode::Silent)]);
        let client = started(&["rel://h:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "ready").await;
        clock.advance(Duration::from_secs(34));
        tokio::task::yield_now().await;
        assert_eq!(client.state(), RelayState::Ready, "34s < 35s: still alive");
        clock.advance(Duration::from_secs(1));
        wait_for(
            Duration::from_secs(5),
            || client.stats().last_error_class == Some(RelayErrorClass::KeepaliveTimeout),
            "died at the 35s boundary",
        )
        .await;
        client.stop();
    }

    // ---- upstream #8675: relay write deadline ------------------------------

    /// v0.84.0 (#8675) gives every relay ws/quic write a 10s deadline. A peer
    /// that stops draining must end the session typed and let the reader task
    /// (the socket owner) be reaped — not park it forever.
    #[tokio::test(start_paused = true)]
    async fn stalled_write_times_out_and_reaps_the_reader() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        // Session 1 stalls; the fast reconnect's dial never settles, so no new
        // reader is spawned and the previous session's class is not
        // overwritten by a failed dial.
        dialer.plan(
            "stall-write",
            [DialPlan::Serve(ScriptMode::StallWrites), DialPlan::Stall],
        );
        let client = started(&["rel://stall-write:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "ready").await;
        assert_eq!(
            client.shared.readers_alive.load(Ordering::SeqCst),
            1,
            "the live session owns exactly one reader task"
        );

        client.send_to_peer(&fixture_peer(41), b"never-drained").expect("send accepted");

        // The write parks in the socket; drive tokio's paused clock one full
        // deadline at a time (the first advance may land before the reader
        // picked the write out of the queue, so repeat — bounded).
        let mut ended = false;
        for _ in 0..8 {
            tokio::time::advance(WRITE_TIMEOUT).await;
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            if client.stats().last_error_class.is_some() {
                ended = true;
                break;
            }
        }
        assert!(
            ended,
            "a peer that stopped reading must end the session within WRITE_TIMEOUT \
             (stats: {:?})",
            client.stats()
        );

        // The worker records the typed class and re-dials; the stalled redial
        // parks the worker INSIDE the dial phase, so no second reader is
        // spawned and `last_error_class` is not overwritten.
        let mut settled = false;
        for _ in 0..1000 {
            if client.stats().dial_attempts == 2
                && client.state() == RelayState::Dialing
                && client.shared.readers_alive.load(Ordering::SeqCst) == 0
            {
                settled = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(settled, "write-timeout session not fully reaped (stats: {:?})", client.stats());

        let stats = client.stats();
        assert_eq!(stats.last_error_class, Some(RelayErrorClass::WriteTimeout));
        assert_eq!(stats.write_timeouts, 1, "exactly one write hit the deadline");
        assert_eq!(stats.reconnects, 1, "a Ready session ended ⇒ reconnect");
        assert_eq!(stats.dial_attempts, 2, "fast re-dial after the timeout");
        assert_eq!(
            stats.frames_tx[MSG_TRANSPORT as usize], 0,
            "the frame never fully reached the wire"
        );
        // Receiver-side evidence: the stalled peer never read the datagram.
        assert_eq!(dialer.session_rx_counts(), vec![0], "peer never drained the socket");
        // No reader task (and therefore no socket) outlived the session.
        assert_eq!(client.shared.readers_alive.load(Ordering::SeqCst), 0);

        client.stop();
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Dead, "terminal dead").await;
    }

    /// The other half of the orphan-reader bug: `stop()`'s 2s join fuse calls
    /// `join.abort()` on `run_session` while the reader is parked in a stalled
    /// write. The session-owned guard must abort the READER too (before its
    /// own write deadline would fire) — otherwise the reader and the socket
    /// survive the stop.
    #[tokio::test(start_paused = true)]
    async fn stop_while_a_write_is_stalled_reaps_the_reader() {
        let clock = VirtualClock::new(1_770_000_000);
        let dialer = Arc::new(ScriptedDialer::new(PeerId::from_wg_pubkey_string(WG_PUBKEY)));
        dialer.plan("stall-stop", [DialPlan::Serve(ScriptMode::StallWrites)]);
        let client = started(&["rel://stall-stop:1"], unit_token(1_770_003_600), &dialer, &clock);
        wait_for(Duration::from_secs(5), || client.state() == RelayState::Ready, "ready").await;

        client.send_to_peer(&fixture_peer(42), b"never-drained").expect("send accepted");
        // 1s < WRITE_TIMEOUT: the write is parked, not timed out.
        tokio::time::advance(Duration::from_secs(1)).await;
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            client.shared.readers_alive.load(Ordering::SeqCst),
            1,
            "the reader is parked in the stalled write, still alive"
        );

        client.stop();
        // Stop propagation + the worker's 2s join fuse + teardown all fit in
        // 8s virtual, i.e. BEFORE the parked write's own 10s deadline: the
        // reader can only disappear because the abort reaped it.
        let mut reaped = false;
        for _ in 0..8 {
            tokio::time::advance(Duration::from_secs(1)).await;
            for _ in 0..64 {
                tokio::task::yield_now().await;
            }
            if client.state() == RelayState::Dead
                && client.shared.readers_alive.load(Ordering::SeqCst) == 0
            {
                reaped = true;
                break;
            }
        }
        assert!(
            reaped,
            "stop must abort the reader parked in a write (stats: {:?})",
            client.stats()
        );
        let stats = client.stats();
        assert_eq!(stats.last_error_class, Some(RelayErrorClass::Stopped));
        assert_eq!(
            stats.write_timeouts, 0,
            "the reader was aborted BEFORE its own write deadline"
        );
    }

    // ---- sensitive discipline ----------------------------------------------

    #[test]
    fn debug_output_never_contains_token_material() {
        let token = unit_token(1_770_000_000);
        let urls = vec![RelayUrl::parse("rels://home.alfadb.cn:28443").unwrap()];
        let cfg = RelayClientConfig::new(
            &["rels://home.alfadb.cn:28443".to_string()],
            WG_PUBKEY,
            token.clone(),
        )
        .unwrap();
        assert_eq!(cfg.urls, urls);
        let (in_tx, in_rx) = mpsc::channel(1);
        let (epoch_tx, _epoch_rx) = watch::channel(0u64);
        let (network_tx, _network_rx) = watch::channel(0u64);
        let (stop_tx, _stop_rx) = watch::channel(false);
        let client = RelayClient {
            shared: Arc::new(Shared {
                cfg,
                stats: Mutex::new(RelayStats::default()),
                credential: Mutex::new(Some(RelayCredential::Legacy(token))),
                token_epoch_tx: epoch_tx,
                network_tx,
                stop_tx,
                session: Mutex::new(SessionSlot::default()),
                presence: Mutex::new(HashMap::new()),
                inbound: tokio::sync::Mutex::new(in_rx),
                #[cfg(test)]
                readers_alive: std::sync::atomic::AtomicUsize::new(0),
            }),
        };
        drop(in_tx);
        let err = RelayClientError::PeerOffline(fixture_peer(7));
        for text in [
            format!("{client:?}"),
            format!("{:?}", client.stats()),
            format!("{err:?}"),
            format!("{err}"),
            format!("{:?}", RelayErrorClass::TokenExpired),
        ] {
            assert!(!text.contains("paWl"), "signature b64 leaked: {text}");
            assert!(!text.contains("1770000000"), "payload leaked: {text}");
            assert!(!text.contains("a5a5"), "signature hex leaked: {text}");
        }
        // Config Debug redacts too.
        let cfg = RelayClientConfig::new(
            &["rels://home.alfadb.cn:28443".to_string()],
            WG_PUBKEY,
            unit_token(1_770_000_000),
        )
        .unwrap();
        let cfg_text = format!("{cfg:?}");
        assert!(!cfg_text.contains("paWl"), "{cfg_text}");
        assert!(!cfg_text.contains("1770000000"), "{cfg_text}");
    }

    // helper kept off the hot path: start() refuses empty URL lists via the
    // same typed error as a bad scheme (wired above with a tiny combinator).
    trait Pipe: Sized {
        fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
            f(self)
        }
    }
    impl<T> Pipe for T {}

    // ---- L4b: credential form → advertised version → proof per dial ------

    /// Fabricated 141-byte bound token binding `wg_pub` and `auth_pub`
    /// (algo 2, keyID 42, expiry 1_780_000_000). NOT signed — the codec never
    /// verifies it; the e2e tests mint a real Management-signed one.
    fn unit_bound_token(wg_pub: &[u8; 32], auth_pub: &[u8; 32]) -> BoundAuthToken {
        let mut bytes = vec![0u8; 141];
        bytes[0] = crate::peer_auth::ALGO_ED25519;
        bytes[1..65].copy_from_slice(&[0x5A; 64]);
        bytes[65..69].copy_from_slice(&42u32.to_be_bytes());
        bytes[69..77].copy_from_slice(&1_780_000_000u64.to_be_bytes());
        bytes[77..109].copy_from_slice(wg_pub);
        bytes[109..141].copy_from_slice(auth_pub);
        BoundAuthToken::from_bytes(&bytes).expect("fabricated bound token")
    }

    #[test]
    fn credential_form_decides_the_advertised_version() {
        let key = PeerAuthKey::generate().expect("key");
        let legacy = RelayCredential::Legacy(unit_token(1_770_003_600));
        let bound =
            RelayCredential::Bound(unit_bound_token(&[7u8; 32], &key.public_key()), key, "r".into());
        assert_eq!(legacy.protocol_version(), ProtocolVersion::V1);
        assert_eq!(bound.protocol_version(), ProtocolVersion::V2);
        assert!(!legacy.is_bound());
        assert!(bound.is_bound());

        // Bound expiry comes from the payload u64be, legacy from the ASCII
        // payload: both feed the SAME fail-closed gate.
        assert_eq!(bound.expiry_unix(), Some(1_780_000_000));
        assert_eq!(legacy.expiry_unix(), Some(1_770_003_600));
        assert!(matches!(
            credential_validity(&bound, 1_780_000_000),
            TokenValidity::Expired { .. }
        ));
        assert!(matches!(
            credential_validity(&bound, 1_779_999_999),
            TokenValidity::Valid { .. }
        ));
    }

    #[test]
    fn proof_host_is_lower_cased_and_stripped_of_the_trailing_dot() {
        assert_eq!(normalize_proof_host("Relay.Example.COM."), Some("relay.example.com".into()));
        assert_eq!(normalize_proof_host("  relay.example.com  "), Some("relay.example.com".into()));
        assert_eq!(normalize_proof_host("127.0.0.1"), Some("127.0.0.1".into()));
        // IPv6 literals keep their colons (brackets/port are gone upstream of
        // this helper: RelayUrl::host strips them) and take the canonical
        // compressed form — blocker C: the Signal path signs the same bytes.
        assert_eq!(normalize_proof_host("::1"), Some("::1".into()));
        assert_eq!(normalize_proof_host("2001:0DB8:0:0:0:0:0:1"), Some("2001:db8::1".into()));
        assert_eq!(normalize_proof_host("::ffff:10.0.0.1"), Some("10.0.0.1".into()));
        assert_eq!(normalize_proof_host(" . "), None);
        assert_eq!(normalize_proof_host(""), None);
        // A host that still carries brackets is not a proof host (the caller
        // strips them); the shared rule refuses it instead of reinterpreting.
        assert_eq!(normalize_proof_host("[::1]"), None);
    }

    /// Blocker C on the PRODUCTION relay path: the AuthV2 proof signs the same
    /// canonical host the Signal path signs for an expanded IPv6 literal.
    #[test]
    fn bound_credential_signs_the_canonical_ipv6_host() {
        use crate::relay::decode_proof_extension;

        let key = PeerAuthKey::generate().expect("key");
        let token = unit_bound_token(&[7u8; 32], &key.public_key());
        let credential = RelayCredential::Bound(token, key, String::new());
        let peer_id = PeerId::from_wg_pubkey_string(WG_PUBKEY);
        let url = RelayUrl::parse("rels://[2001:0db8:0:0:0:0:0:1]:443").expect("url");
        let frame = build_auth_frame(&peer_id, &credential, &url, 1_770_000_000).expect("frame");
        let Frame::AuthV2 { ext, .. } = frame else {
            panic!("a bound credential always builds AuthV2");
        };
        let proof = decode_proof_extension(&ext)
            .expect("extension parses")
            .expect("proof entry present");
        assert_eq!(
            proof.host, "2001:db8::1",
            "the relay proof must sign the canonical host, not the dialed spelling"
        );
        // And the same input spells identically through the shared rule the
        // Signal proof uses.
        assert_eq!(
            crate::signal::normalize_signal_hostname("2001:0db8:0:0:0:0:0:1").unwrap(),
            proof.host
        );
    }

    #[test]
    fn bound_credential_builds_the_v2_envelope_with_a_fresh_verifiable_proof() {
        use crate::peer_auth::build_proof_message;
        use crate::relay::decode_proof_extension;
        use ring::signature::{UnparsedPublicKey, ED25519};

        let key = PeerAuthKey::generate().expect("key");
        let auth_pub = key.public_key();
        let wg_pub = [7u8; 32];
        let token = unit_bound_token(&wg_pub, &auth_pub);
        let credential =
            RelayCredential::Bound(token.clone(), key, "first.example".to_string());
        let peer_id = PeerId::from_wg_pubkey_string(WG_PUBKEY);

        // Dialed host in UPPER CASE with a trailing dot and a non-default
        // port: the proof must carry the canonical host only.
        let url = RelayUrl::parse("rels://Relay.Example.COM.:28443").expect("url");
        let frame = build_auth_frame(&peer_id, &credential, &url, 1_770_000_000).expect("frame");
        assert_eq!(frame.version(), ProtocolVersion::V2, "bound ⇒ v2, never v1");
        let (ext, bytes) = match &frame {
            Frame::AuthV2 { peer_id: id, token: tok, ext } => {
                assert_eq!(id, &peer_id);
                assert_eq!(tok.as_bytes(), token.as_bytes());
                (ext.clone(), tok.to_bytes())
            }
            other => panic!("bound credential must build AuthV2, got {other:?}"),
        };
        let proof = decode_proof_extension(&ext)
            .expect("extension parses")
            .expect("proof entry present");
        assert_eq!(proof.host, "relay.example.com");
        assert_eq!(proof.timestamp_secs, 1_770_000_000);
        // The signature is over the SAME message the Signal path signs, with
        // service=Relay (1) — replaying it as a Signal proof fails.
        let msg = build_proof_message(
            crate::peer_auth::SERVICE_RELAY,
            &bytes,
            1_770_000_000,
            "relay.example.com",
        )
        .expect("proof message");
        UnparsedPublicKey::new(&ED25519, auth_pub)
            .verify(&msg, &proof.signature)
            .expect("proof verifies against the credential key");
        let signal_msg = build_proof_message(
            crate::peer_auth::SERVICE_SIGNAL,
            &bytes,
            1_770_000_000,
            "relay.example.com",
        )
        .expect("proof message");
        assert!(UnparsedPublicKey::new(&ED25519, auth_pub)
            .verify(&signal_msg, &proof.signature)
            .is_err());

        // A v2 envelope can never be stamped v1 and vice versa.
        assert_eq!(frame.encode_with_version(ProtocolVersion::V1), Err(RelayError::BadVersion(1)));
        let legacy_frame = build_auth_frame(
            &peer_id,
            &RelayCredential::Legacy(unit_token(1_770_003_600)),
            &url,
            1_770_000_000,
        )
        .expect("legacy frame");
        assert_eq!(legacy_frame.version(), ProtocolVersion::V1);
        assert_eq!(
            legacy_frame.encode_with_version(ProtocolVersion::V2),
            Err(RelayError::BadVersion(2))
        );
    }

    #[test]
    fn each_dial_signs_its_own_timestamp_and_dialed_host() {
        use crate::relay::decode_proof_extension;

        let key = PeerAuthKey::generate().expect("key");
        let token = unit_bound_token(&[7u8; 32], &key.public_key());
        let credential = RelayCredential::Bound(token, key, "first.example".into());
        let peer_id = PeerId::from_wg_pubkey_string(WG_PUBKEY);
        let one = RelayUrl::parse("rel://relay-one.example:80").unwrap();
        let two = RelayUrl::parse("rel://relay-two.example:80").unwrap();

        let first =
            build_auth_frame(&peer_id, &credential, &one, 1_770_000_000).expect("first dial");
        let second =
            build_auth_frame(&peer_id, &credential, &two, 1_770_000_005).expect("second dial");
        let (Frame::AuthV2 { ext: ext1, .. }, Frame::AuthV2 { ext: ext2, .. }) = (&first, &second)
        else {
            panic!("both dials must be v2 Auth frames");
        };
        let p1 = decode_proof_extension(ext1).unwrap().unwrap();
        let p2 = decode_proof_extension(ext2).unwrap().unwrap();
        assert_eq!(p1.host, "relay-one.example");
        assert_eq!(p2.host, "relay-two.example");
        assert_eq!(p1.timestamp_secs, 1_770_000_000);
        assert_eq!(p2.timestamp_secs, 1_770_000_005);
        assert_ne!(p1.signature, p2.signature, "a host/ts change must re-sign");
    }
}
