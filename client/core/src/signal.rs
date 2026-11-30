// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # signal — NetBird signal service channel (N4a)
//!
//! The peer discovery / candidate exchange transport: a gRPC client for the
//! `SignalExchange` service, riding the SAME protected-socket seam and the
//! SAME NaCl envelope primitives as the management channel (no second stack,
//! per governance `docs/native-nx-governance.md` §二 item 4 — "signal" is an
//! enumerated socket that must be protected per FIRST connect AND per
//! reconnect, fail-closed).
//!
//! ## Upstream recon: what signal really is (pinned commit
//! `791401060d2b95e5f51e3439c0649729132f571e` — [`crate::grpc::UPSTREAM_COMMIT`])
//!
//! **It is a gRPC (bidi streaming) service, not a WebSocket.** Evidence:
//!
//! - `shared/signal/proto/signalexchange.proto:9-14`:
//!   `service SignalExchange` with `rpc Send(EncryptedMessage) returns
//!   (EncryptedMessage)` (L11, unary) and `rpc ConnectStream(stream
//!   EncryptedMessage) returns (stream EncryptedMessage)` (L13, bidi).
//!   → NO new dependency: the existing tonic 0.14 stack generates both stubs
//!   (an offline `cargo build` was verified; tokio gained only the `sync`
//!   feature flag for the mpsc request stream — no new crate, lockfile
//!   unchanged).
//! - **Entry URL / TLS**: the URI + protocol come from the management
//!   LoginResponse `NetbirdConfig.signal` (`HostConfig`, management.proto
//!   L353-365 @v0.84.0: `uri` L355, `protocol` L356 with `HTTPS = 3` L362). Upstream:
//!   `client/internal/connect.go:715-731 connectToSignal` — TLS enabled iff
//!   `wtConfig.Signal.Protocol == HTTPS` (L717-721), then
//!   `signal.NewClient(ctx, wtConfig.Signal.Uri, ourPrivateKey, sigTLSEnabled)`
//!   (L722-723) dials the URI through `client/grpc/dialer.go:31-66
//!   CreateConnection` (system roots + embedded fallback, L35-43 — OUR trust
//!   root stays INJECTED, `GrpcTlsConfig`, never a system store).
//! - **Registration** is header-based on `ConnectStream` (there is no
//!   register request message): the client attaches metadata
//!   `x-wiretrustee-peer-id: <base64 WireGuard public key>`
//!   (`shared/signal/proto/constants.go:4`, `shared/signal/client/grpc.go:311-314`)
//!   and then BLOCKS on the response headers requiring
//!   `x-wiretrustee-peer-registered` (grpc.go:320-327). Server side:
//!   `signal/server/signal.go:134-152 RegisterPeer` reads the header (L136;
//!   missing → `FailedPrecondition` L137-140), registers the peer, and the
//!   stream handler confirms with `SendHeader(successHeader)` where
//!   `successHeader = x-wiretrustee-peer-registered: 1` (L87, L117-121).
//! - **The server is a pure forwarder** — and in the DEPLOYED generation
//!   (v0.78.1, still true on main) it forwards ONLY frames that arrive on
//!   the unary `Send` RPC (`signal.go:95-104`: lookup `msg.remote_key` in
//!   the registry, forward; unknown destination → dispatcher). The
//!   `ConnectStream` handler (`signal.go:106-132`) registers the peer,
//!   confirms with the success header, and then blocks on
//!   `stream.Context().Done()` — it NEVER calls `stream.Recv()`. Frames a
//!   client pushes onto the stream body are ACKed by the gRPC transport
//!   (HTTP/2 flow control) but never read by the application: no forward,
//!   no error, no log — a silent black hole. That is exactly how the
//!   upstream client drives it: `client/internal/peer/signaler.go:36-66`
//!   sends OFFER/ANSWER/CANDIDATE/GO_IDLE through `signal.Send` (the UNARY,
//!   `grpc.go:454-492`), the receive-watchdog probe is unary too
//!   (`grpc.go:555-566`), and `SendToStream` (`grpc.go:396-411`) has no
//!   callers in the engine. THIS crate originally pushed frames onto the
//!   stream body and passed every mock test — the mock implemented the OLD
//!   upstream shape (a Recv loop inside `ConnectStream`) and forwarded
//!   them. Against the real 0.78.1 server the frames never left the
//!   process observably (N10b root cause; see
//!   `docs/interop-run-1-20260913.md` §N10b). Delivery here is therefore
//!   UNARY-ONLY: [`SignalSession::send_outgoing`] routes through
//!   [`SignalClient::send`], and the stream body is held open without ever
//!   sending (see [`SignalClient::register`]).
//! - **Heartbeat / keepalive**: `Body.HEARTBEAT = 6`
//!   (signalexchange.proto L51) is used as a SELF-ADDRESSED probe the server
//!   routes back to the sender (`shared/signal/client/grpc.go:555-566
//!   sendReceiveProbe`, Key = RemoteKey = own public key). The receive
//!   watchdog fires it after 30s of stream silence and reconnects if the
//!   probe does not return within 10s (constants L29-41, watchdog
//!   L522-553). Transport keepalive: `dialer.go:53-56` (Time 30s / Timeout
//!   10s).
//! - **Registration-time probe (PR #8380, v0.83.0)**: an L7 proxy such as
//!   AWS ALB withholds gRPC response headers until the FIRST message on the
//!   stream, so the `x-wiretrustee-peer-registered` confirm header never
//!   reaches a passive [`SignalClient::register`] wait. While the header is
//!   awaited the client sends a self-addressed HEARTBEAT every
//!   [`REGISTRATION_PROBE_INTERVAL`] (3 s) through the unary `Send` — the
//!   same probe shape as the receive watchdog — and the server forwards it
//!   back onto the stream, which releases the header
//!   (`shared/signal/client/grpc.go:36-50` constants, `:394-437`
//!   probeUntilRegistered/awaitRegistration, `:682-689` sendReceiveProbe
//!   @v0.84.0). The probe is cancelled on EVERY exit (Ok / Err / Timeout),
//!   so a registered stream never carries probe traffic.
//! - **Receive watchdog (implemented, P8)**: the registered receive loop
//!   measures silence from the newest received frame and sends ONE
//!   self-addressed HEARTBEAT through [`SignalClient::send_heartbeat`] after
//!   [`RECEIVE_PROBE_AFTER`]; an echo (any frame, the probe included) resets
//!   the silence window, and total silence until [`RECEIVE_DEAD_AFTER`] takes
//!   the SAME break/backoff/re-register path every other receive failure
//!   takes. Parameters: 20 s probe / 30 s dead. Upstream probes at 30 s
//!   silence and reconnects when the probe has not returned within 10 s, so
//!   the probe-return window this implementation allows is exactly upstream's
//!   10 s (`RECEIVE_DEAD_AFTER - RECEIVE_PROBE_AFTER`); probing ten seconds
//!   earlier keeps the ALREADY documented 30 s silence→reconnect boundary as
//!   the outer edge instead of moving it to 40 s. The probe rides the SAME
//!   stream/connection (unary `SignalExchange/Send` on the pooled channel) —
//!   no new connection, no other message changed — and
//!   [`request_receive_probe`] lets a PRODUCT-internal caller move only the
//!   SEND TIME of that same production frame (the N2 A-column `S` event
//!   observes the natural silence probe instead; N2 T7a item 5).
//! - **Reconnect semantics**: upstream retries the whole stream-open+receive
//!   with `defaultBackoff` — 800ms initial / randomization 1 / multiplier
//!   1.7 / max 10s / 3-month budget (`shared/signal/client/grpc.go:173-183`)
//!   — the same numbers as [`crate::backoff::ExponentialBackoff::
//!   upstream_stream_default`]. Receive-loop error split (grpc.go:570-587):
//!   `Canceled` → shutdown, `Unavailable` → retry, EOF (server closed) →
//!   retry, everything else → retry. Only `connectivity.Shutdown` is
//!   `backoff.Permanent` (grpc.go:211-213). A registration without the
//!   confirm header is a plain retried error (grpc.go:324-327).
//! - **PermissionDenied → terminate**: the signal retry loop itself only
//!   marks Shutdown permanent, but the signal client lives INSIDE the engine
//!   connect loop, which treats management-login `PermissionDenied` as
//!   `backoff.Permanent` ("unrecoverable error") and cancels the run
//!   (`client/internal/connect.go:353-356`). This crate pins that policy at
//!   the session layer: `Auth`-class errors (PermissionDenied AND
//!   Unauthenticated, [`crate::grpc::map_grpc_status`]) are
//!   [`SignalStreamError::Fatal`] and end
//!   [`SignalSession::run_events`] with the cause — the same split as the
//!   management Sync session (`crate::sync`, grpc.go:436-438 parity).
//!
//! ## Encryption: the SAME NaCl envelope, sealed PER PEER
//!
//! `EncryptedMessage.body` carries `Body` **protobuf-serialized and then
//! crypto_box-sealed** ("encrypted with the Wireguard private key and the
//! remote Peer key", signalexchange.proto L16-17):
//!
//! - seal: `encryption/encryption.go:18-24` — `box.Seal(nonce[:], msg,
//!   nonce, remotePub, ourPriv)`, i.e. wire = `nonce(24B) || ciphertext`,
//!   fresh random 24-byte nonce per message (L44-51);
//! - open: `encryption/encryption.go:27-42` — nonce from the first 24
//!   bytes, open over the remainder;
//! - keys are the WireGuard identity keys, EXACTLY as management
//!   (`connect.go:243` → the same private key is handed to the signal
//!   client, `connect.go:722-723`): incoming frames open with
//!   `peer = msg.key` (the SENDER's public key,
//!   `shared/signal/client/grpc.go:414-431 decryptMessage`), outgoing
//!   frames seal with `peer = msg.remote_key` (the RECIPIENT's public key,
//!   grpc.go:434-451 encryptMessage).
//!
//! → [`crate::envelope::seal`]/[`crate::envelope::open`] are reused
//! unchanged (byte-compatible with Go `box.Seal/Open`), with the
//! [`crate::envelope::EnvelopeKeyPair`] injected at
//! [`SignalClient::connect_with_socket_source`]. Unlike management there is
//! NO `GetServerKey` exchange here and NO JWT: the only identity is the
//! WireGuard public key header (grpc.go:311 — "identifying ourselves with a
//! public WireGuard key"). [`SignalClient::send`] seals the body for the
//! named remote key and refuses keys that are not base64/32-byte
//! ([`crate::envelope::EnvelopePublicKey::from_base64`]).
//!
//! ## Message types and roles
//!
//! `Body.Type` = `OFFER=0 / ANSWER=1 / CANDIDATE=2 / MODE=4 / GO_IDLE=5 /
//! HEARTBEAT=6` (signalexchange.proto L45-52). Either peer may send any of
//! them (the server is direction-agnostic): upstream wraps OFFER/ANSWER
//! with ICE credentials `"ufrag:pwd"` in `payload` plus `wgListenPort`,
//! `netBirdVersion`, optional rosenpass/relay/sessionId fields
//! (`shared/signal/client/client.go:74-97 MarshalCredential`, driven by
//! `client/internal/peer/signaler.go:24-79`); `CANDIDATE.payload` is the
//! marshaled ICE candidate string (signaler.go:32-41). The engine consumes
//! the decoded stream in one handler (`client/internal/engine.go:2021-2088`)
//! — that consumption is the N5 (ICE) boundary: this module delivers the
//! decrypted [`SignalMessage`] and stays ICE-agnostic.
//!
//! ## Protected socket: reuse, not a second seam
//!
//! Every dial — the first connect and every tonic re-dial after a pooled
//! connection dies, i.e. EVERY reconnect — takes a fresh socket from the
//! injected [`crate::mgmtsock::ManagementSocketProvider`] through the
//! [`crate::mgmtsock::ProtectedSocketConnector`] (`mgmtsock.rs` N3-7
//! component used as-is: per-dial `take_fd` → dup → connect AFTER protect;
//! empty provider fails the dial — fail-closed, no unprotected fallback).
//! DNS is resolved shell-side (`connect_addr`), the endpoint URL host still
//! drives TLS SNI/verification — the management `connect_with_socket_source`
//! contract verbatim. There is deliberately NO unprotected constructor.
//!
//! ## Loop model (mirrors `crate::sync`)
//!
//! [`SignalSession::run_events`] emits [`SignalLoopEvent`]::
//! `Registered` (stream registered, incl. reconnects), `Message`
//! (decrypted [`SignalMessage`]), `Malformed` (a frame failed
//! envelope-open/decode — the stream STAYS UP, upstream parity: decryption
//! failures are logged in the worker and never disconnect, grpc.go:600-602
//! + 610-625), `Broken` (transport-class failure; reconnect after backoff).
//! Auth-class failures return `Err` and end the loop. Frame crypto failures
//! keep the stream; backoff exhaustion (injected [`crate::backoff`]) ends
//! the session with the pending error.
//!
//! N5d adds [`SignalSession::run_events_with_outbox`]: the same
//! register/receive/backoff policy with an outbound queue
//! ([`SignalOutgoing`]) multiplexed into every inner step — the seam the
//! per-peer ICE orchestrator pushes its offer/answer/candidate frames
//! through (queued sends never wait for inbound traffic; a queued frame
//! that was never sent survives a stream break only as far as the open
//! stream — re-signaling on reconnect is the orchestrator's outbox job).
//! N10b: queued frames are delivered through the UNARY
//! `SignalExchange/Send` (`SignalSession::send_outgoing` →
//! [`SignalClient::send`]) — the deployed server generation never reads
//! the `ConnectStream` request body, so frame delivery must not touch it
//! (module docs, "the server is a pure forwarder").

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_core::Stream;
use prost::Message as _;
use tonic::transport::Channel;
use tonic::Streaming;

use crate::backoff::{Clock, ExponentialBackoff, MonotonicClock, OsRandom, Rng};
use crate::envelope::{EnvelopeKeyPair, EnvelopePublicKey};
use crate::grpc::{map_grpc_status, GrpcTransport};
use crate::management::ManagementError;

/// Generated protobuf + tonic stubs for `signalexchange.proto`
/// (`$OUT_DIR/signalexchange.rs`; verbatim proto, see proto/README.md).
pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/signalexchange.rs"));
}

// ---------------------------------------------------------------------------
// protocol constants (upstream `shared/signal/proto/constants.go:4-5`)
// ---------------------------------------------------------------------------

/// gRPC metadata header carrying OUR base64 WireGuard public key on
/// `ConnectStream` (constants.go:4; set by the client at grpc.go:312, read
/// by the server at signal.go:136).
pub const HEADER_ID: &str = "x-wiretrustee-peer-id";
/// gRPC metadata header the server sets on the response (value "1") to
/// confirm registration (constants.go:5; signal.go:87, client check
/// grpc.go:320-327).
pub const HEADER_REGISTERED: &str = "x-wiretrustee-peer-registered";

/// `netBirdVersion` stamped into outgoing `Body`s (upstream
/// `version.NetbirdVersion()`, client.go:79).
pub const SIGNAL_CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------
// registration-time probe (upstream PR #8380, v0.83.0)
// ---------------------------------------------------------------------------

/// How often [`SignalClient::register`] sends a self-addressed HEARTBEAT while
/// it waits for the `x-wiretrustee-peer-registered` confirm header (upstream
/// `defaultRegistrationProbeInterval`, grpc.go:44-51).
///
/// L7 proxies such as AWS ALB withhold gRPC response headers until the first
/// message on the stream, so the confirm header alone never arrives; the
/// server forwards the heartbeat back onto our stream and the proxy treats it
/// as that first message. The probe is repeated because one that reaches the
/// server before the stream is registered is dropped there, and it is spaced
/// so the production 10 s registration wait
/// ([`crate::connector::DEFAULT_REQUEST_TIMEOUT`]) sends at most three.
pub const REGISTRATION_PROBE_INTERVAL: core::time::Duration = core::time::Duration::from_secs(3);

/// Bound on the ONE stream read [`SignalClient::register`] performs when the
/// registration response carries no `x-wiretrustee-peer-registered` header.
///
/// gRPC-go servers (the real upstream Signal) send INITIAL headers first and
/// put a refusal status only in the TRAILERS, so `connect_stream` resolves Ok
/// and the status is reachable solely by reading the stream once. That read
/// must not turn a merely header-less server into a hang: after this bound the
/// registration fails with the unchanged `Parse` error.
pub const REGISTRATION_STATUS_TIMEOUT: core::time::Duration = core::time::Duration::from_secs(2);

// ---------------------------------------------------------------------------
// receive watchdog (P8; preregistration v4.1 §4 A-column `S` row)
// ---------------------------------------------------------------------------

/// Silence (no received frame) after which the registered watchdog sends ONE
/// self-addressed HEARTBEAT — upstream's `sendReceiveProbe`.
///
/// Upstream (`shared/signal/client/grpc.go:29-41` constants, `:522-553`
/// watchdog) probes after 30 s of stream silence and reconnects when the probe
/// has not returned within 10 s. This implementation probes at 20 s so that the
/// 30 s silence→reconnect boundary the module already documented stays the
/// outer edge (10 s probe-return window, measured from the frame that started
/// the silence window, exactly like upstream's return window).
pub const RECEIVE_PROBE_AFTER: core::time::Duration = core::time::Duration::from_secs(20);

/// Total silence after which the watchdog gives the stream up and takes the
/// existing `Broken` → backoff → re-register path (upstream: reconnect when
/// `sendReceiveProbe` does not return within its 10 s window). The probe
/// return window is therefore `RECEIVE_DEAD_AFTER - RECEIVE_PROBE_AFTER`.
pub const RECEIVE_DEAD_AFTER: core::time::Duration = core::time::Duration::from_secs(30);

/// One pending outside probe request: the watchdog answers on this oneshot
/// with the heartbeat send's outcome (`Err` = a sanitized
/// `signal-heartbeat-<class>` token, never server text).
type ProbeRequest = tokio::sync::oneshot::Sender<Result<(), String>>;

/// The probe handle of the CURRENTLY registered stream (`None` = no registered
/// signal stream, so nothing could carry a production frame). Held with the
/// registration's monotonic sequence so a drop can only withdraw its own.
static PROBE_HANDLE: std::sync::Mutex<Option<(u64, tokio::sync::mpsc::UnboundedSender<ProbeRequest>)>> =
    std::sync::Mutex::new(None);

static PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Publishes a registered stream's probe handle; dropping it withdraws the
/// handle again (unless a NEWER registration replaced it in the meantime).
struct ProbeRegistration {
    seq: u64,
}

impl ProbeRegistration {
    fn install(tx: tokio::sync::mpsc::UnboundedSender<ProbeRequest>) -> Self {
        let seq = PROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        *PROBE_HANDLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((seq, tx));
        ProbeRegistration { seq }
    }
}

impl Drop for ProbeRegistration {
    fn drop(&mut self) {
        let mut slot = PROBE_HANDLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref().is_some_and(|(seq, _)| *seq == self.seq) {
            *slot = None;
        }
    }
}

/// Whether a watchdog is registered right now (a live signal stream exists).
pub fn receive_probe_registered() -> bool {
    PROBE_HANDLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
}

/// Ask the registered receive watchdog for ONE self-addressed HEARTBEAT right
/// now, on the SAME stream/connection, instead of waiting for
/// [`RECEIVE_PROBE_AFTER`]: this only moves the SEND TIME of the production
/// frame the watchdog sends anyway (preregistration v4.1 §4 通用原则).
///
/// N2 T7a (item 5): this is a **product-internal** seam — the N2 A-column `S`
/// event no longer calls it (the frozen v4.1 §4 `S` row (i) requires the
/// NATURAL, silence-triggered heartbeat, observed by
/// [`crate::n2_a_event::natural_heartbeat_sent`]). It is kept, unused by the
/// N2 path, so the watchdog's probe capability is not silently removed.
///
/// `Err` = no registered stream, or the watchdog disappeared before the send
/// completed. The reply arrives when the unary send call has returned, so a
/// successful reply IS the production send completion (the authoritative
/// `N2_SOCK|phase=subsequent_io|kind=S` receipt comes from the socket wrapper).
pub async fn request_receive_probe() -> Result<(), String> {
    let tx = PROBE_HANDLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|(_, tx)| tx.clone())
        .ok_or_else(|| "no-registered-signal-stream".to_string())?;
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    tx.send(reply_tx).map_err(|_| "no-registered-signal-stream".to_string())?;
    reply_rx.await.map_err(|_| "watchdog-gone".to_string())?
}

/// Sanitized failure class of a watchdog heartbeat send — the same token
/// discipline as the management seam's `management-rpc-<class>` (never server
/// text, never key bytes).
fn heartbeat_failure_token(error: &ManagementError) -> String {
    let class = match error {
        ManagementError::Network(_) => "network",
        ManagementError::Timeout => "timeout",
        ManagementError::Auth { .. } => "auth",
        // 2026-10-12: not produced by the signal RPCs (the connect sequence
        // owns this class), token kept aligned with `ErrorClass::as_str`.
        ManagementError::NeedsLogin { .. } => "needs-login",
        ManagementError::Request { .. } => "request",
        ManagementError::Server { .. } => "server",
        ManagementError::Parse(_) => "parse",
        ManagementError::UnsupportedUrl(_) => "unsupported-url",
    };
    format!("signal-heartbeat-{class}")
}

// ---------------------------------------------------------------------------
// models
// ---------------------------------------------------------------------------

/// A decrypted, decoded signal message (the `Message`/`Body` pair of
/// signalexchange.proto L31-39/L43-78, reduced to what a consumer needs;
/// ICE semantics stay with N5).
#[derive(Debug, Clone, PartialEq)]
pub struct SignalMessage {
    /// Base64 WireGuard public key of the SENDER (`EncryptedMessage.key`,
    /// the key the frame's envelope was sealed FOR us with).
    pub from_key: String,
    /// Base64 WireGuard public key the sender addressed (`remoteKey`) —
    /// normally our own public key.
    pub remote_key: String,
    /// `Body.type`.
    pub kind: proto::body::Type,
    /// `Body.payload` — ICE credentials `"ufrag:pwd"` for OFFER/ANSWER,
    /// the marshaled candidate for CANDIDATE (client.go:74-79,
    /// signaler.go:32-41).
    pub payload: String,
    /// `Body.wgListenPort`.
    pub wg_listen_port: u32,
    /// `Body.netBirdVersion` (sender's client version).
    pub net_bird_version: String,
    /// `Body.sessionId`.
    pub session_id: Option<Vec<u8>>,
    /// `Body.relayServerAddress`.
    pub relay_server_address: Option<String>,
}

impl SignalMessage {
    fn from_parts(key: String, remote_key: String, body: proto::Body) -> Self {
        SignalMessage {
            from_key: key,
            remote_key,
            kind: proto::body::Type::try_from(body.r#type)
                .unwrap_or(proto::body::Type::Candidate),
            payload: body.payload,
            wg_listen_port: body.wg_listen_port,
            net_bird_version: body.net_bird_version,
            session_id: body.session_id,
            relay_server_address: body.relay_server_address,
        }
    }
}

/// Failure of the active signal stream — the [`crate::sync::SyncStreamError`]
/// split: only the Auth class is unrecoverable (module docs,
/// "PermissionDenied → terminate").
#[derive(Debug, Clone, PartialEq)]
pub enum SignalStreamError {
    /// Stream ended; reconnecting is allowed (transport failure, server
    /// EOF, non-Auth gRPC status).
    Closed(ManagementError),
    /// Unrecoverable (PermissionDenied / Unauthenticated → the engine-level
    /// permanent policy, connect.go:353-356). The session loop MUST stop.
    Fatal(ManagementError),
}

impl SignalStreamError {
    fn from_management(err: ManagementError) -> Self {
        match err {
            e @ ManagementError::Auth { .. } => {
                note_peer_auth_rejection(&e);
                SignalStreamError::Fatal(e)
            }
            e => SignalStreamError::Closed(e),
        }
    }

    /// The concrete error, for logging/reporting.
    pub fn into_inner(self) -> ManagementError {
        match self {
            SignalStreamError::Closed(e) | SignalStreamError::Fatal(e) => e,
        }
    }
}

/// L3 diagnostic: a Signal `Unauthenticated` (16) is exactly what the server
/// returns when peer-auth is REQUIRED and the proof was rejected (bad token
/// signature/hostname) or absent (client not enabled). The error CLASS is
/// unchanged (still Fatal/Auth); this only makes the operational cause
/// legible in the device log (upstream logs `errPeerAuthRequired`,
/// `signal/server/peer_auth.go:103-126`).
pub const PEER_AUTH_REQUIRED_DIAG: &str =
    "signal: server requires peer authentication (peer-auth-required): \
     this client's proof was rejected or not enabled";

fn note_peer_auth_rejection(err: &ManagementError) {
    if let ManagementError::Auth { status, .. } = err {
        if *status == crate::grpc::GRPC_UNAUTHENTICATED {
            crate::hilog::emit(PEER_AUTH_REQUIRED_DIAG);
        }
    }
}

/// One decoded receive-side outcome: a good message, or a frame that could
/// not be opened/decoded (the stream STAYS UP — upstream decrypt-worker
/// behavior, grpc.go:600-602; surfaced instead of silently dropped).
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingFrame {
    Message(SignalMessage),
    Malformed(ManagementError),
}

// ---------------------------------------------------------------------------
// L3 peer-auth: the 4 metadata + the Ed25519 proof (NetBird v0.84.0)
// ---------------------------------------------------------------------------

/// gRPC metadata keys carrying the bound token and the peer's proof to
/// Signal — upstream `shared/peerauth/wire.go:12-18`. The two `-bin` keys are
/// BINARY metadata: tonic requires `insert_bin` +
/// `MetadataValue::from_bytes` for them (an ASCII value under a `-bin` key
/// panics, and raw token/signature bytes are not header-safe text).
pub const METADATA_TOKEN: &str = "x-netbird-auth-token-bin";
/// Proof timestamp, decimal unix SECONDS (`strconv.FormatInt(ts.Unix(),10)`).
pub const METADATA_TIMESTAMP: &str = "x-netbird-auth-ts";
/// Normalized hostname (lower-case, no trailing dot, IP canonical form).
pub const METADATA_HOSTNAME: &str = "x-netbird-auth-host";
/// Ed25519 signature over the proof message, raw 64 bytes.
pub const METADATA_SIGNATURE: &str = "x-netbird-auth-sig-bin";

/// Upstream `proofRefreshInterval = 5 * time.Minute`
/// (`shared/signal/client/auth.go:16-18`), well below the verifier's default
/// 10-minute skew so a cached proof never approaches staleness.
pub const PROOF_REFRESH_SECS: u64 = 300;

/// Hostname normalization failure. The non-ASCII case is explicit: this
/// build declares no IDNA/punycode crate (Cargo.lock's `idna` is only a
/// transitive dependency of hickory-proto), so an A-label cannot be derived
/// locally. Refusing is the honest alternative to signing a host the server
/// can never match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignalAuthError {
    /// The dialed host is not ASCII (would need `domain.PunycodeString`).
    NonAsciiHost,
    /// Empty host, a forbidden character (`/[] `), or >255 bytes
    /// (`shared/peerauth/proof.go:86-96`).
    MalformedHost(String),
    /// The proof message cannot be assembled (token > u16 / host > u8). A
    /// RECOVERABLE error, never a panic: the release build is
    /// `panic = "abort"` (T0 review §2, blocker B).
    Proof(crate::peer_auth::PeerAuthError),
    /// The normalized host still cannot be a gRPC metadata value (it must be
    /// ASCII visible, no control bytes) — `x-netbird-auth-host` is an ASCII
    /// metadata key.
    HostNotHeaderSafe(String),
}

impl core::fmt::Display for SignalAuthError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SignalAuthError::NonAsciiHost => {
                write!(f, "non-ASCII signal host unsupported")
            }
            SignalAuthError::MalformedHost(host) => {
                write!(f, "malformed signal host {host:?}")
            }
            SignalAuthError::Proof(err) => write!(f, "signal peer-auth proof unavailable: {err}"),
            SignalAuthError::HostNotHeaderSafe(host) => {
                write!(f, "signal host {host:?} is not header-safe ASCII")
            }
        }
    }
}

impl std::error::Error for SignalAuthError {}

/// Reduce a dialed Signal host to the form both sides sign, mirroring
/// upstream `NormalizeHostname` (`shared/peerauth/proof.go:86-107`):
/// TrimSpace → lower-case → strip ONE trailing dot; reject empty,
/// `"/[]"` or space; an IP address takes `netip.Addr.Unmap()` canonical form
/// (v4-mapped IPv6 → IPv4, IPv6 compressed); ASCII domains are already their
/// own A-label. Total length ≤255 (the proof's u8 host-length field).
///
/// Blocker C: this is a THIN WRAPPER around
/// [`crate::peer_auth::normalize_proof_host`] — the Relay path calls the very
/// same function, so the same address can never be signed in two spellings
/// (upstream requires the wire host to be normalized, `proof.go:62-69`). The
/// result is additionally guaranteed to be an ASCII gRPC metadata value
/// (`x-netbird-auth-host`): control bytes are refused by the shared rule.
///
/// **Deliberate deviation**: upstream converts a non-ASCII (IDN) host to its
/// punycode A-label via `netbirdio/domain`. No IDNA crate is declared here
/// (and adding one is out of scope), so a non-ASCII host is REFUSED with
/// [`SignalAuthError::NonAsciiHost`] instead — only IDN deployments differ.
pub fn normalize_signal_hostname(host: &str) -> Result<String, SignalAuthError> {
    crate::peer_auth::normalize_proof_host(host).map_err(|err| match err {
        crate::peer_auth::PeerAuthError::HostNotAscii => SignalAuthError::NonAsciiHost,
        _ => SignalAuthError::MalformedHost(host.to_string()),
    })
}

/// Mutable proof state: the current token and the cached `(ts, signature)`.
struct AuthProofState {
    token: Vec<u8>,
    cached: Option<(u64, [u8; 64])>,
}

/// The Signal-side peer-auth credential: the bound Management token, the
/// peer's Ed25519 identity key and the normalized hostname the proof signs.
///
/// It is shared (`Arc`) by the connector runtime — which pushes token
/// updates from `netbird_config.authToken` — and by the signal session/client,
/// which reads it per RPC. A token appearance or withdrawal bumps a `watch`
/// generation so the session takes the EXISTING break → backoff →
/// re-register path (upstream `UpdateAuthToken`, grpc.go:195-211); a content
/// replacement alone only invalidates the cached proof.
pub struct SignalAuth {
    state: std::sync::Mutex<AuthProofState>,
    key: crate::peer_auth::PeerAuthKey,
    hostname: String,
    /// Token-appearance/withdrawal generation (`watch`, so a change that
    /// happens between registrations is never missed).
    generation: tokio::sync::watch::Sender<u64>,
}

// The key material is sensitive: never format the token or the private key.
impl core::fmt::Debug for SignalAuth {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SignalAuth")
            .field("hostname", &self.hostname)
            .field("auth_public_key", &self.key.public_key())
            .finish_non_exhaustive()
    }
}

impl SignalAuth {
    /// Build the credential once: the hostname is normalized and validated
    /// HERE (a failure is a configuration error, not a per-RPC error); the
    /// token may be empty (legacy), which emits no metadata until Management
    /// pushes one.
    pub fn new(
        token: &[u8],
        key: crate::peer_auth::PeerAuthKey,
        hostname: &str,
    ) -> Result<Self, SignalAuthError> {
        let hostname = normalize_signal_hostname(hostname)?;
        Ok(SignalAuth {
            state: std::sync::Mutex::new(AuthProofState {
                token: token.to_vec(),
                cached: None,
            }),
            key,
            hostname,
            generation: tokio::sync::watch::channel(0u64).0,
        })
    }

    /// The normalized hostname the proof signs.
    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    /// Replace the token. Returns `true` ONLY when a token appeared or was
    /// withdrawn (upstream `authCredentials.update`, auth.go:31-45): content
    /// replacements are common (Management re-sends on every config update,
    /// and refreshes the same token every 3/4 TTL) and must not churn the
    /// stream. Any change invalidates the cached proof — it signs the token.
    pub fn set_token(&self, token: &[u8]) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.token.as_slice() == token {
            return false;
        }
        let had = !state.token.is_empty();
        state.token.clear();
        state.token.extend_from_slice(token);
        state.cached = None;
        let now = !state.token.is_empty();
        drop(state);
        if had != now {
            self.generation.send_modify(|generation| *generation += 1);
            true
        } else {
            false
        }
    }

    /// Subscribe to token-appearance/withdrawal generations (the session
    /// watches this to re-register; `changed()` also reports a change that
    /// landed before the wait began).
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.generation.subscribe()
    }

    /// Attach the 4 metadata to one request. Without a token NOTHING is
    /// added (legacy RPCs stay byte-for-byte unchanged). Otherwise the proof
    /// is (re)signed when there is no cached one, the clock stepped back
    /// (`age < 0`), or the cached proof is 5 minutes old
    /// (`age >= PROOF_REFRESH_SECS`) — upstream auth.go:58-64.
    ///
    /// Returns a RECOVERABLE error instead of panicking (T0 review §2,
    /// blocker B): an over-long token/host or a host that is not header-safe
    /// ASCII leaves the request without auth material and the caller maps the
    /// error onto its existing error class. The release build is
    /// `panic = "abort"`, so a proof-assembly assertion would kill the whole
    /// extension process.
    pub fn apply_metadata(
        &self,
        metadata: &mut tonic::metadata::MetadataMap,
        now_unix: u64,
    ) -> Result<(), SignalAuthError> {
        use tonic::metadata::MetadataValue;

        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.token.is_empty() {
            return Ok(());
        }
        let refresh = match state.cached {
            None => true,
            Some((cached_ts, _)) => {
                // age < 0 (clock stepped back) or age >= 5 min
                now_unix < cached_ts || now_unix - cached_ts >= PROOF_REFRESH_SECS
            }
        };
        if refresh {
            let message = crate::peer_auth::build_proof_message(
                crate::peer_auth::SERVICE_SIGNAL,
                &state.token,
                now_unix,
                &self.hostname,
            )
            .map_err(SignalAuthError::Proof)?;
            state.cached = Some((now_unix, self.key.sign(&message)));
        }
        let (timestamp, signature) = state.cached.expect("cached proof set above");
        metadata.insert(METADATA_TIMESTAMP, MetadataValue::from(timestamp));
        let hostname = MetadataValue::try_from(self.hostname.as_str())
            .map_err(|_| SignalAuthError::HostNotHeaderSafe(self.hostname.clone()))?;
        metadata.insert(METADATA_HOSTNAME, hostname);
        metadata.insert_bin(METADATA_TOKEN, MetadataValue::from_bytes(&state.token));
        metadata.insert_bin(METADATA_SIGNATURE, MetadataValue::from_bytes(&signature));
        Ok(())
    }
}

/// Wall clock in unix SECONDS (the proof's time resolution). Tests inject
/// their own timestamp through [`SignalAuth::apply_metadata`].
fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Resolves when a token appeared/was withdrawn; pends forever when this
/// session has no [`SignalAuth`] (or the sender is gone — the `Arc` keeps it
/// alive for the client's lifetime).
async fn wait_auth_change(watch: &mut Option<tokio::sync::watch::Receiver<u64>>) {
    let Some(receiver) = watch.as_mut() else {
        std::future::pending::<()>().await;
        return;
    };
    if receiver.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

// ---------------------------------------------------------------------------
// the client
// ---------------------------------------------------------------------------

/// Signal exchange gRPC client over the protected-socket seam.
///
/// Construct ONLY through [`SignalClient::connect_with_socket_source`]
/// (fail-closed protected dial; there is no unprotected constructor).
#[derive(Debug, Clone)]
pub struct SignalClient {
    stub: proto::signal_exchange_client::SignalExchangeClient<Channel>,
    /// Our WireGuard/NaCl identity keys: header identity
    /// (`public_key_base64`), envelope seal/open keys.
    keys: EnvelopeKeyPair,
    /// Per-RPC deadline for the unary `Send` (tokio::time::timeout →
    /// [`ManagementError::Timeout`]), the established N3-2 contract.
    request_timeout: core::time::Duration,
    /// L3 peer-auth credential (token + Ed25519 proof). `None` = legacy: NOT
    /// ONE `x-netbird-auth-*` metadata is attached (the pre-L3 RPCs are
    /// byte-for-byte unchanged).
    auth: Option<Arc<SignalAuth>>,
}

/// A registered `ConnectStream`: the inbound frame source (upstream
/// `proto.SignalExchange_ConnectStreamClient`). The request body is held
/// open and NEVER sent on — current servers never read it (see
/// [`SignalClient::register`]); all outbound frames ride the unary `Send`.
pub struct RegisteredStream {
    /// Receive [`proto::EncryptedMessage`]s pushed by the server.
    pub inbound: Streaming<proto::EncryptedMessage>,
}

// No derived Debug: the stream handles are not inspectable and must never
// leak frame content through formatting.
impl core::fmt::Debug for RegisteredStream {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RegisteredStream").finish_non_exhaustive()
    }
}

/// The registration response carried no `x-wiretrustee-peer-registered`
/// header. A real gRPC-go Signal (`--peer-auth-required` with no credentials)
/// sends INITIAL headers first and the refusal status only in the TRAILERS,
/// so `connect_stream` already resolved Ok: the status is recoverable solely
/// by reading the stream once.
///
/// Failure path only, bounded by [`REGISTRATION_STATUS_TIMEOUT`]: a server
/// that merely omits the header (upstream contract says it never does) still
/// fails with the unchanged [`ManagementError::Parse`] shape. The single read
/// loses nothing extra — the stream is abandoned either way.
async fn missing_registered_header_error(
    response: tonic::Response<Streaming<proto::EncryptedMessage>>,
) -> ManagementError {
    let mut inbound = response.into_inner();
    match tokio::time::timeout(REGISTRATION_STATUS_TIMEOUT, inbound.message()).await {
        Ok(Err(status)) => {
            let err = map_grpc_status(status);
            // The same diagnostic the session's Auth paths emit: a rejected
            // credential must name peer auth even when it is learned here.
            note_peer_auth_rejection(&err);
            err
        }
        // A frame, a clean EOF, or the bound expiring: no status to recover.
        // Keep the pre-existing Parse text byte for byte.
        _ => ManagementError::Parse(
            "signal server did not confirm registration \
             (no x-wiretrustee-peer-registered response header)"
                .into(),
        ),
    }
}

impl SignalClient {
    /// Connect to `endpoint` (`https://host:port` or `http://host:port`)
    /// with the gRPC transport running over a PROTECTED signal socket —
    /// every dial (initial AND every tonic re-dial after the pooled
    /// connection dies) takes a fresh pre-protected socket from `sockets`
    /// (governance §二 item 4; `crate::mgmtsock` module docs). `connect_addr`
    /// is the shell-resolved `ip:port` the protected socket connects to;
    /// the endpoint URL host still drives TLS SNI/certificate verification.
    ///
    /// `keys` are the device WireGuard/NaCl identity keys (upstream passes
    /// the WireGuard private key, `connect.go:722-723`); they double as the
    /// registration identity (base64 public key) and the envelope keys.
    pub async fn connect_with_socket_source(
        endpoint: &str,
        transport: GrpcTransport,
        connect_timeout: core::time::Duration,
        request_timeout: core::time::Duration,
        keys: EnvelopeKeyPair,
        sockets: Arc<dyn crate::mgmtsock::ManagementSocketProvider>,
        connect_addr: std::net::SocketAddr,
    ) -> Result<Self, ManagementError> {
        let ep = crate::grpc::build_endpoint(endpoint, &transport, connect_timeout)?;
        let connector = crate::mgmtsock::ProtectedSocketConnector::new(sockets, connect_addr);
        let channel = ep.connect_with_connector(connector).await.map_err(|e| {
            // includes protected-dial failures: no socket / connect refused /
            // TLS verification failure — fail-closed, nothing dialed bare.
            ManagementError::Network(format!("connect(protected signal socket): {e}"))
        })?;
        Ok(SignalClient {
            stub: proto::signal_exchange_client::SignalExchangeClient::new(channel),
            keys,
            request_timeout,
            auth: None,
        })
    }

    /// Attach the L3 peer-auth credential: every `ConnectStream` and every
    /// unary `Send` then carries the 4 metadata (upstream `metadataPairs` is
    /// called before both RPCs, auth.go:58-64).
    pub fn with_signal_auth(mut self, auth: Arc<SignalAuth>) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Our base64 WireGuard public key — the `x-wiretrustee-peer-id`
    /// registration identity (grpc.go:312) and `EncryptedMessage.key`
    /// value (grpc.go:446-448).
    pub fn local_key(&self) -> String {
        self.keys.public_key_base64()
    }

    /// `ConnectStream` registration (upstream `connect`, grpc.go:308-330):
    /// opens the bidi stream with `x-wiretrustee-peer-id: <our public key>`
    /// and REQUIRES the `x-wiretrustee-peer-registered` confirm header in
    /// the response metadata. When it is missing the stream is read ONCE
    /// (bounded by [`REGISTRATION_STATUS_TIMEOUT`]) to recover a refusal
    /// status that gRPC-go delivers in the TRAILERS after the initial
    /// headers: a rejected credential surfaces as [`ManagementError::Auth`]
    /// with the existing peer-auth diagnostic, and only a header-less stream
    /// that carries no status keeps the retryable
    /// [`ManagementError::Parse`] (upstream `awaitRegistration` reports that
    /// same generic error, grpc.go:427-441). A server rejecting the identity
    /// with a status (e.g. `FailedPrecondition`), signal.go:137-140, maps
    /// through [`map_grpc_status`].
    ///
    /// The request body is a stream that NEVER yields and NEVER ends: the
    /// deployed server generation (v0.78.1, still main) does not read
    /// `ConnectStream` inbound frames at all (`signal.go:106-132` blocks on
    /// `stream.Context().Done()`), and the upstream Go client likewise
    /// holds the stream open without ever sending on it — every
    /// client-originated frame rides the unary `Send` (module docs, "the
    /// server is a pure forwarder"). A pending body keeps the stream open
    /// for the server→client half while making stream-side sends
    /// structurally impossible (the N10b silent-black-hole path is gone by
    /// construction, not by discipline).
    ///
    /// While the confirm header is awaited a self-addressed HEARTBEAT is sent
    /// every [`REGISTRATION_PROBE_INTERVAL`] (upstream
    /// `probeUntilRegistered`, grpc.go:394-437 @v0.84.0) so an L7 proxy that
    /// withholds gRPC response headers until the first message releases them
    /// (PR #8380). A probe that reaches the server before the stream is
    /// registered is dropped there — upstream's expected behavior, not an
    /// error.
    pub async fn register(&mut self) -> Result<RegisteredStream, ManagementError> {
        let mut request = tonic::Request::new(PendingStream);
        let id = self.keys.public_key_base64();
        let value: tonic::metadata::AsciiMetadataValue = id
            .parse()
            .map_err(|e| {
                ManagementError::Request {
                    status: 0,
                    message: format!("peer id is not header-safe: {e}"),
                }
            })?;
        request.metadata_mut().insert(HEADER_ID, value);
        if let Some(auth) = self.auth.as_ref() {
            // A proof that cannot be assembled is a RECOVERABLE request-level
            // failure (blocker B), never a process abort.
            auth.apply_metadata(request.metadata_mut(), unix_now_secs())
                .map_err(|e| ManagementError::Request {
                    status: 0,
                    message: e.to_string(),
                })?;
        }

        // The registration WAIT is bounded by the client-wide request
        // timeout (`DEFAULT_REQUEST_TIMEOUT` = 10 s in production; upstream
        // PR #8175 `defaultRegistrationTimeout`): a server (or middlebox)
        // that accepts the ConnectStream but never sends the confirm header
        // must not hang registration forever. This is a TIMER ON THE WAIT,
        // not a deadline on the stream: on expiry the pending response
        // future is dropped (which cancels that unconfirmed stream), while
        // a REGISTERED stream keeps living under no deadline at all — this
        // is why `Endpoint::timeout()` / a request-metadata deadline (both
        // of which would kill the long-lived stream) are NOT used here.
        // `Timeout` is deliberately non-Auth, so `run_events` sends the
        // session down Broken → backoff → re-register (see the error
        // classification in `run_events_with_outbox_ref`).
        //
        // While the header is awaited, probe the stream with a self-addressed
        // HEARTBEAT every `REGISTRATION_PROBE_INTERVAL` (upstream
        // `probeUntilRegistered`, grpc.go:394-437 @v0.84.0): an L7 proxy that
        // holds gRPC response headers until the first message (AWS ALB,
        // PR #8380) releases them as soon as the server forwards our probe
        // back onto the stream. The probe uses a CLONED client, so no `&mut
        // self` borrow is shared with the pending `connect_stream`; both
        // futures ride the same pooled channel. `select!` DROPS the probe
        // future on every exit (Ok / Err / Timeout) — nothing to abort, no
        // probe frame after registration, no task to leak.
        let mut probe_client = self.clone();
        let probe = async move {
            let mut ticker = tokio::time::interval(REGISTRATION_PROBE_INTERVAL);
            // the first tick is immediate: skip it so the first probe is one
            // full interval into the wait (upstream `time.NewTicker` spacing)
            ticker.tick().await;
            loop {
                ticker.tick().await;
                // A failed probe is expected before the stream is registered
                // (the server drops it) and must not abort the wait.
                let _ = probe_client.send_heartbeat().await;
            }
        };
        let response = tokio::select! {
            response = tokio::time::timeout(
                self.request_timeout,
                self.stub.connect_stream(request),
            ) => response,
            _ = probe => unreachable!("the registration probe never completes"),
        };
        let response = response
            .map_err(|_| ManagementError::Timeout)?
            .map_err(|status| {
                // Registration-time Auth is diagnosed HERE, once for both
                // paths that can produce it (a trailers-only response error,
                // or the trailer status recovered below); `run_events` only
                // classifies the returned Auth as permanent.
                let err = map_grpc_status(status);
                note_peer_auth_rejection(&err);
                err
            })?;
        let registered = response.metadata().get(HEADER_REGISTERED).cloned();
        let registered = match registered {
            Some(registered) => registered,
            // No confirm header: the call may still have been REJECTED with a
            // status that gRPC-go put in the trailers. Read the stream ONCE to
            // recover it (bounded, failure path only). A successful
            // registration never takes this branch, so the header path does
            // not read the stream and can never swallow a first frame.
            None => return Err(missing_registered_header_error(response).await),
        };
        if registered.is_empty() {
            return Err(ManagementError::Parse(
                "signal server sent an empty x-wiretrustee-peer-registered header".into(),
            ));
        }
        Ok(RegisteredStream { inbound: response.into_inner() })
    }

    /// Seal `msg.body` for `msg.remote_key` into the wire
    /// [`proto::EncryptedMessage`] (upstream `encryptMessage`,
    /// grpc.go:434-451): envelope peer = the RECIPIENT's public key, our
    /// private key; `key` = our base64 public key.
    pub fn encrypt_message(
        &self,
        msg: &proto::Message,
    ) -> Result<proto::EncryptedMessage, ManagementError> {
        let body = msg.body.as_ref().ok_or_else(|| {
            ManagementError::Request { status: 0, message: "signal message without body".into() }
        })?;
        let remote = EnvelopePublicKey::from_base64(&msg.remote_key)?;
        let sealed = crate::envelope::seal(&remote, &self.keys, &body.encode_to_vec())?;
        Ok(proto::EncryptedMessage {
            key: self.keys.public_key_base64(),
            remote_key: msg.remote_key.clone(),
            body: sealed,
        })
    }

    /// Open a received wire envelope and decode the `Body` (upstream
    /// `decryptMessage`, grpc.go:414-431): envelope peer = the SENDER's
    /// public key (`msg.key`), our private key. Wrong key / tampered data /
    /// bad protobuf → [`ManagementError::Parse`].
    pub fn decrypt_envelope(
        &self,
        envelope: &proto::EncryptedMessage,
    ) -> Result<SignalMessage, ManagementError> {
        let sender = EnvelopePublicKey::from_base64(&envelope.key)?;
        let plaintext = crate::envelope::open(&sender, &self.keys, &envelope.body)?;
        let body = proto::Body::decode(plaintext.as_slice())
            .map_err(|e| ManagementError::Parse(format!("signal Body decode failed: {e}")))?;
        Ok(SignalMessage::from_parts(
            envelope.key.clone(),
            envelope.remote_key.clone(),
            body,
        ))
    }

    /// Build a plaintext (not yet sealed) `Message` — the
    /// `MarshalCredential` shape (client.go:74-97) minus the fields this
    /// client does not produce yet (rosenpass, features, mode): set
    /// explicitly on the returned `body` if ever needed.
    ///
    /// `session_id` is OUR per-peer ICE session ID (5 raw random bytes,
    /// `Body.sessionId` field 10 of signalexchange.proto). Upstream stamps
    /// it into OFFER and ANSWER only (`signaler.go:50-68`; CANDIDATE bodies
    /// never carry it) — every other caller passes `None`.
    ///
    /// `relay_server_address` is OUR relay server URL (`Body` field 8,
    /// `relayServerAddress`, signalexchange.proto L66-67) — upstream stamps
    /// it into every OFFER and ANSWER (handshaker.go:211,218 both build
    /// through `buildOfferAnswer`; marshal at signaler.go:57-68), and
    /// the remote side refuses to open a relay lane toward us without it
    /// (`isRelaySupported`: `RelaySrvAddress != ""`, worker_relay.go:122-127
    /// → OpenConn at :69). `None` keeps the field absent (no-relay
    /// deployments; upstream sends empty relay fields for as long as its
    /// relay client has no instance address, handshaker.go:239-242).
    /// CANDIDATE/HEARTBEAT frames never carry it upstream (the CANDIDATE
    /// body at signaler.go:32-38 has no relay fields) — callers pass `None`
    /// there. `relayServerIP` (field 11) stays unset: upstream fills it with
    /// the RESOLVED IP of the connected relay instance
    /// (manager.go:248-263 → client.go:763-774), which this client does not
    /// track; receivers use it only as a DNS fallback, never as the
    /// lane-open trigger.
    pub fn build_message(
        &self,
        remote_key: &str,
        kind: proto::body::Type,
        payload: impl Into<String>,
        wg_listen_port: u32,
        relay_server_address: Option<&str>,
        session_id: Option<&[u8]>,
    ) -> proto::Message {
        proto::Message {
            key: self.keys.public_key_base64(),
            remote_key: remote_key.to_string(),
            body: Some(proto::Body {
                r#type: kind as i32,
                payload: payload.into(),
                wg_listen_port,
                net_bird_version: SIGNAL_CLIENT_VERSION.to_string(),
                relay_server_address: relay_server_address.map(str::to_string),
                session_id: session_id.map(<[u8]>::to_vec),
                ..Default::default()
            }),
        }
    }

    /// `SignalExchange/Send` (unary, signalexchange.proto L11): seals and
    /// delivers one message (upstream `GrpcClient::send`, grpc.go:454-492 —
    /// their 4-attempt timeout ladder is deferred; one attempt under the
    /// client-wide `request_timeout`, failing loudly). The reply is an
    /// empty `EncryptedMessage` (signal.go:100) and is discarded.
    pub async fn send(&mut self, msg: &proto::Message) -> Result<(), ManagementError> {
        let wire = self.encrypt_message(msg)?;
        let mut request = tonic::Request::new(wire);
        if let Some(auth) = self.auth.as_ref() {
            auth.apply_metadata(request.metadata_mut(), unix_now_secs())
                .map_err(|e| ManagementError::Request {
                    status: 0,
                    message: e.to_string(),
                })?;
        }
        let _reply = tokio::time::timeout(self.request_timeout, async {
            self.stub.send(request).await.map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)??;
        Ok(())
    }

    /// Self-addressed HEARTBEAT (`Key = RemoteKey = own public key`,
    /// upstream `sendReceiveProbe`, grpc.go:555-566): the server routes it
    /// straight back (signal.go:95-104), exercising the exact receive path
    /// the N5 receive watchdog will guard.
    pub async fn send_heartbeat(&mut self) -> Result<(), ManagementError> {
        let msg = self.build_message(
            &self.keys.public_key_base64(),
            proto::body::Type::Heartbeat,
            "",
            0,
            None,
            None,
        );
        self.send(&msg).await
    }
}

// ---------------------------------------------------------------------------
// session (run_events loop, mirrors crate::sync)
// ---------------------------------------------------------------------------

struct ActiveStream {
    frames: Streaming<proto::EncryptedMessage>,
}

/// One outbound frame queued by the exchange seam (N5d) and drained by the
/// session loop onto the ACTIVE stream. Identity stamping (`Message.key` =
/// our public key) happens inside [`SignalSession::send_outgoing`] — the
/// queue never carries a spoofable identity (grpc.go:446-448 parity).
#[derive(Debug, Clone, PartialEq)]
pub struct SignalOutgoing {
    /// Base64 WireGuard public key of the RECIPIENT (`remoteKey` — the
    /// envelope is sealed FOR this key, grpc.go:434-451).
    pub remote_key: String,
    /// `Body.type` (OFFER/ANSWER/CANDIDATE are the ICE-relevant subset;
    /// other values pass through untouched — the server is
    /// direction-agnostic).
    pub kind: proto::body::Type,
    /// `Body.payload` — `"ufrag:pwd"` for OFFER/ANSWER, the marshaled
    /// candidate for CANDIDATE (client.go:74-101, signaler.go:32-41).
    pub payload: String,
    /// `Body.wgListenPort`.
    pub wg_listen_port: u32,
    /// OUR advertised relay server URL (`Body.relayServerAddress`, field 8)
    /// for OFFER/ANSWER — the field that makes the remote peer open a relay
    /// lane toward us (worker_relay.go:122-127 → :69; handshaker.go:239-242).
    /// `None` = field absent (CANDIDATE/HEARTBEAT never carry it upstream;
    /// no-relay deployments stay field-free).
    pub relay_server_address: Option<String>,
    /// OUR per-peer ICE session ID (`Body.sessionId`, field 10) for
    /// OFFER/ANSWER; `None` for CANDIDATE/HEARTBEAT (upstream
    /// `signaler.go:50-68` only stamps offer/answer).
    pub session_id: Option<Vec<u8>>,
}

/// Long-lived signal session with upstream-shaped reconnect: register the
/// stream, receive/decrypt frames, back off and re-register on breaks.
///
/// Drive it with [`SignalSession::run_events`] (loop + callback), or step
/// manually with [`SignalSession::connect`] / [`SignalSession::next_frame`].
pub struct SignalSession {
    client: SignalClient,
    active: Option<ActiveStream>,
    backoff: ExponentialBackoff,
    rng: Box<dyn Rng + Send>,
    clock: Box<dyn Clock + Send>,
    reconnects: u64,
    observed_delays: std::sync::Mutex<Vec<core::time::Duration>>,
    last_stream_error: Option<ManagementError>,
    /// Receive-watchdog thresholds (P8): silence that triggers the
    /// self-addressed HEARTBEAT, and total silence that takes the existing
    /// break/reconnect path. Production uses [`RECEIVE_PROBE_AFTER`] /
    /// [`RECEIVE_DEAD_AFTER`]; tests override them.
    probe_after: core::time::Duration,
    dead_after: core::time::Duration,
}

/// Event emitted by [`SignalSession::run_events`] (the signal counterpart
/// of [`crate::sync::SyncLoopEvent`]).
#[derive(Debug, Clone, PartialEq)]
pub enum SignalLoopEvent<'a> {
    /// The stream is registered (initial connect or reconnect — upstream
    /// `notifyStreamConnected` after the registered header, grpc.go:236,
    /// 292-306).
    Registered,
    /// A decrypted message arrived.
    Message(&'a SignalMessage),
    /// A frame failed envelope-open/protobuf-decode. The stream STAYS UP
    /// (upstream decrypt worker logs and continues, grpc.go:600-602);
    /// surfaced so a broken peer/key is visible, not silently dropped.
    Malformed(&'a ManagementError),
    /// The stream broke or a register attempt failed with a retryable
    /// error; the session backs off and reconnects (upstream
    /// notifyDisconnected + "will retry silently", grpc.go:266-272).
    Broken(&'a ManagementError),
}

impl SignalSession {
    /// New session with the upstream signal backoff preset (800ms/×1.7/10s
    /// cap/f=1/3-months, `shared/signal/client/grpc.go:173-183` — identical
    /// numbers to [`ExponentialBackoff::upstream_stream_default`]), OS
    /// randomness and the monotonic clock.
    pub fn new(client: SignalClient) -> Self {
        SignalSession {
            client,
            active: None,
            backoff: ExponentialBackoff::upstream_stream_default(),
            rng: Box::new(OsRandom),
            clock: Box::new(MonotonicClock),
            reconnects: 0,
            observed_delays: std::sync::Mutex::new(Vec::new()),
            last_stream_error: None,
            probe_after: RECEIVE_PROBE_AFTER,
            dead_after: RECEIVE_DEAD_AFTER,
        }
    }

    /// Test/owner override of the P8 receive-watchdog thresholds (production
    /// callers keep [`RECEIVE_PROBE_AFTER`]/[`RECEIVE_DEAD_AFTER`]). Shrinking
    /// them keeps the watchdog assertions free of 20 s real-time sleeps without
    /// changing the algorithm under test; `probe_after < dead_after` is the
    /// only contract.
    pub fn with_receive_watchdog(
        mut self,
        probe_after: core::time::Duration,
        dead_after: core::time::Duration,
    ) -> Self {
        self.probe_after = probe_after;
        self.dead_after = dead_after;
        self
    }

    /// Test/owner overrides: exact backoff policy, deterministic RNG and
    /// injectable clock (no sleeping in parameter assertions) — the
    /// [`crate::sync::SyncSession::with_policy`] contract.
    pub fn with_policy(
        mut self,
        backoff: ExponentialBackoff,
        rng: Box<dyn Rng + Send>,
        clock: Box<dyn Clock + Send>,
    ) -> Self {
        self.backoff = backoff;
        self.rng = rng;
        self.clock = clock;
        self
    }

    /// Stream breaks that triggered (or will trigger) a reconnect attempt;
    /// the initial registration is not counted (diagnostics).
    pub fn reconnects(&self) -> u64 {
        self.reconnects
    }

    /// The backoff delays driven through reconnect sleeps, in order.
    pub fn observed_reconnect_delays(&self) -> Vec<core::time::Duration> {
        self.observed_delays.lock().expect("observed_delays lock").clone()
    }

    /// The stream error that broke the most recent connection.
    pub fn last_stream_error(&self) -> Option<&ManagementError> {
        self.last_stream_error.as_ref()
    }

    /// Open + register the stream (upstream `connect` inside the Receive
    /// operation, grpc.go:230). On success the backoff resets (grpc.go:268
    /// via the shared retry helper contract, retry.go:22).
    pub async fn connect(&mut self) -> Result<(), ManagementError> {
        let registered = self.client.register().await?;
        self.active = Some(ActiveStream { frames: registered.inbound });
        self.last_stream_error = None;
        self.backoff.reset(self.clock.as_ref());
        Ok(())
    }

    /// Seal + send one queued [`SignalOutgoing`] to the server — the N5d
    /// exchange-seam entry point. Delivery rides the UNARY
    /// `SignalExchange/Send` (upstream signaler.go:36-66 → `GrpcClient::
    /// send`, grpc.go:454-492 → signal.go:95-104): the deployed server
    /// generation never reads `ConnectStream` inbound frames, so a
    /// stream-side send is silently black-holed (the N10b root cause).
    /// Identity stamping (`Message.key` = our base64 public key,
    /// grpc.go:446-448) and the `MarshalCredential` field set
    /// (client.go:74-97: type/payload/wgListenPort/netBirdVersion) happen
    /// in [`SignalClient::build_message`].
    pub async fn send_outgoing(&mut self, out: &SignalOutgoing) -> Result<(), ManagementError> {
        let msg = self.client.build_message(
            &out.remote_key,
            out.kind,
            out.payload.as_str(),
            out.wg_listen_port,
            out.relay_server_address.as_deref(),
            out.session_id.as_deref(),
        );
        self.client.send(&msg).await
    }

    /// Receive the next frame from the ACTIVE stream: decrypt (sender key
    /// from the envelope) + decode into [`SignalMessage`].
    ///
    /// - envelope/protobuf failure → `Ok(Malformed)` — the stream stays up
    ///   (upstream decrypt worker, grpc.go:600-602);
    /// - transport/EOF → `Err(Closed)` — the reconnect trigger
    ///   (grpc.go:570-587: EOF means the server closed the stream and is
    ///   retried like any transport failure);
    /// - `PermissionDenied`/`Unauthenticated` → `Err(Fatal)` — terminate.
    pub async fn next_frame(&mut self) -> Result<IncomingFrame, SignalStreamError> {
        let active = self.active.as_mut().ok_or_else(|| {
            SignalStreamError::Closed(ManagementError::Network(
                "signal stream not registered (call connect() first)".into(),
            ))
        })?;
        let envelope = match active.frames.message().await {
            Ok(Some(envelope)) => envelope,
            // io.EOF — server closed the stream (grpc.go:581-583)
            Ok(None) => {
                return Err(SignalStreamError::Closed(ManagementError::Network(
                    "signal stream closed by server (EOF)".into(),
                )));
            }
            Err(status) => {
                return Err(SignalStreamError::from_management(map_grpc_status(status)));
            }
        };
        match self.client.decrypt_envelope(&envelope) {
            Ok(msg) => Ok(IncomingFrame::Message(msg)),
            Err(e) => Ok(IncomingFrame::Malformed(e)),
        }
    }

    /// The receive-break step the P8 watchdog paths share with the rest of the
    /// loop: store the error, count the stream break and let the owner see
    /// `Broken`; the caller then breaks, and the outer loop takes the existing
    /// backoff and re-registers.
    fn note_stream_broken<E>(&mut self, error: ManagementError, on_event: &mut E)
    where
        E: for<'a> FnMut(SignalLoopEvent<'a>),
    {
        self.last_stream_error = Some(error);
        self.reconnects += 1;
        on_event(SignalLoopEvent::Broken(
            self.last_stream_error.as_ref().expect("error just stored"),
        ));
    }

    /// Run the session until a FATAL error or backoff exhaustion — the
    /// [`crate::sync::SyncSession::run_events`] shape, with the signal
    /// event set ([`SignalLoopEvent`]):
    ///
    /// 1. register (Auth-class failure → `Err`, NO retry);
    /// 2. on success emit `Registered` and deliver frames;
    /// 3. frame-level crypto/decode failure → `Malformed`, stream stays up;
    /// 4. stream failure → `Broken`, take the next backoff delay (injected
    ///    clock/rng), sleep, re-register; `None` (budget spent) → `Err`
    ///    with the pending error.
    ///
    /// Shutdown: drop the future/task owning this session — the loop holds
    /// no catch-all that survives task cancellation.
    pub async fn run_events<E>(&mut self, on_event: E) -> Result<(), ManagementError>
    where
        E: for<'a> FnMut(SignalLoopEvent<'a>),
    {
        // idle outbox: sender kept alive for the whole call, so `recv()`
        // pends forever and the loop below behaves EXACTLY like the
        // receive-only loop it replaces (no early `None` exit).
        let (idle_tx, idle_rx) = tokio::sync::mpsc::unbounded_channel::<SignalOutgoing>();
        let result = self.run_events_with_outbox(idle_rx, on_event).await;
        drop(idle_tx);
        result
    }

    /// [`SignalSession::run_events`] with an outbound queue: the SAME
    /// register/receive/backoff policy, with each inner step multiplexing
    /// `next_frame()` against `outbox.recv()` (`tokio::select!`) so queued
    /// sends never wait for inbound traffic. The queue drains through
    /// [`SignalSession::send_outgoing`] — UNARY `SignalExchange/Send`
    /// delivery (see that method; stream-side sends are black-holed by the
    /// deployed server generation):
    ///
    /// - frame-shaping failures (bad remote key → `Parse`/`Request`) drop
    ///   the single frame and keep the stream (a bad frame is not a broken
    ///   transport, grpc.go:600-602 parity);
    /// - unary delivery failures (`Timeout`/`Network`/`Server`) follow the
    ///   receive-break path: `Broken` event, backoff, re-register
    ///   (grpc.go:396-411 era semantics kept: a dead channel must be
    ///   re-registered before anything else flows);
    /// - all senders dropped (`recv() == None`) → `Ok(())`: the owning
    ///   exchange is gone, the worker exits cleanly.
    pub async fn run_events_with_outbox<E>(
        &mut self,
        mut outbox: tokio::sync::mpsc::UnboundedReceiver<SignalOutgoing>,
        on_event: E,
    ) -> Result<(), ManagementError>
    where
        E: for<'a> FnMut(SignalLoopEvent<'a>),
    {
        self.run_events_with_outbox_ref(&mut outbox, on_event).await
    }

    pub async fn run_events_with_outbox_ref<E>(
        &mut self,
        outbox: &mut tokio::sync::mpsc::UnboundedReceiver<SignalOutgoing>,
        mut on_event: E,
    ) -> Result<(), ManagementError>
    where
        E: for<'a> FnMut(SignalLoopEvent<'a>),
    {
        enum Step {
            Inbound(Result<IncomingFrame, SignalStreamError>),
            Outbound(Option<SignalOutgoing>),
            /// P8: an outside probe request (`request_receive_probe` — a
            /// PRODUCT-internal seam since N2 T7a item 5; the N2 `S` A-event
            /// observes the natural silence probe instead): send one
            /// self-addressed HEARTBEAT on the SAME registered stream, now.
            /// `None` only if the request channel ended, which cannot happen
            /// while this call owns a sender.
            Probe(Option<ProbeRequest>),
            /// P8: the receive watchdog's silence deadline expired.
            Silence,
            /// L3: the token appeared/was withdrawn; take the existing
            /// break → backoff → re-register path (upstream
            /// `UpdateAuthToken` cancels the stream, grpc.go:195-211).
            AuthChanged,
        }
        // P8: the receive watchdog's outside-probe channel. One channel per
        // session (it survives reconnects); the handle below publishes it only
        // while a stream is registered.
        let (probe_tx, mut probe_rx) = tokio::sync::mpsc::unbounded_channel::<ProbeRequest>();
        // L3: the token-appearance/withdrawal watch, resolved once per
        // session; `None` (legacy) pends forever inside the select.
        let mut auth_change = self.client.auth.as_ref().map(|auth| auth.subscribe());
        loop {
            match self.connect().await {
                Ok(()) => {
                    on_event(SignalLoopEvent::Registered);
                    // Published for exactly this registration.
                    let _probe_registration = ProbeRegistration::install(probe_tx.clone());
                    // P8 silence clock: registration counts as the newest
                    // receive; every received frame restarts it (a received
                    // frame, malformed or not, is liveness).
                    let mut last_inbound = tokio::time::Instant::now();
                    let mut probed = false;
                    loop {
                        // 20 s of silence → ONE heartbeat probe; still silent
                        // 10 s later → the existing break/reconnect path.
                        let deadline = last_inbound
                            + if probed { self.dead_after } else { self.probe_after };
                        let step = tokio::select! {
                            frame = self.next_frame() => Step::Inbound(frame),
                            out = outbox.recv() => Step::Outbound(out),
                            probe = probe_rx.recv() => Step::Probe(probe),
                            _ = wait_auth_change(&mut auth_change) => Step::AuthChanged,
                            _ = tokio::time::sleep_until(deadline) => Step::Silence,
                        };
                        match step {
                            Step::Inbound(Ok(IncomingFrame::Message(msg))) => {
                                last_inbound = tokio::time::Instant::now();
                                probed = false;
                                on_event(SignalLoopEvent::Message(&msg));
                            }
                            Step::Inbound(Ok(IncomingFrame::Malformed(e))) => {
                                last_inbound = tokio::time::Instant::now();
                                probed = false;
                                on_event(SignalLoopEvent::Malformed(&e));
                            }
                            Step::Inbound(Err(SignalStreamError::Fatal(e))) => return Err(e),
                            Step::Inbound(Err(SignalStreamError::Closed(e))) => {
                                self.last_stream_error = Some(e);
                                self.reconnects += 1;
                                on_event(SignalLoopEvent::Broken(
                                    self.last_stream_error.as_ref().expect("error just stored"),
                                ));
                                break;
                            }
                            Step::Outbound(None) => {
                                // every sender dropped: the exchange seam is
                                // gone — nothing will ever be queued again
                                return Ok(());
                            }
                            Step::Outbound(Some(out)) => match self.send_outgoing(&out).await {
                                Ok(()) => {}
                                Err(e @ (ManagementError::Parse(_) | ManagementError::Request { .. })) =>
                                {
                                    // undeliverable FRAME (bad remote key /
                                    // missing body): drop it, keep the stream
                                    let _ = e; // class-only logging: no message text (credential discipline)
                                    crate::hilog::emit(
                                        "signal: undeliverable frame dropped (parse/request class)",
                                    );
                                }
                                Err(e) => {
                                    // unary delivery failure (timeout /
                                    // transport / server class) → the same
                                    // reconnect path as a receive break:
                                    // fail loudly, re-register, never
                                    // silently swallow a frame
                                    self.last_stream_error = Some(e);
                                    self.reconnects += 1;
                                    on_event(SignalLoopEvent::Broken(
                                        self.last_stream_error
                                            .as_ref()
                                            .expect("error just stored"),
                                    ));
                                    break;
                                }
                            },
                            Step::Probe(reply) => {
                                // P8 / frozen v4.1 §4 `S` row: the only frame
                                // this path sends is the production
                                // self-addressed HEARTBEAT, on this same stream
                                // (unary Send on the pooled channel) — no new
                                // connection, no other message touched.
                                match self.client.send_heartbeat().await {
                                    Ok(()) => {
                                        probed = true;
                                        crate::hilog::emit(
                                            "signal: receive watchdog heartbeat sent (triggered)",
                                        );
                                        if let Some(reply) = reply {
                                            let _ = reply.send(Ok(()));
                                        }
                                    }
                                    Err(error) => {
                                        if let Some(reply) = reply {
                                            let _ = reply
                                                .send(Err(heartbeat_failure_token(&error)));
                                        }
                                        // A heartbeat is always well-formed and
                                        // self-addressed: any failure is
                                        // transport-level, so it takes the same
                                        // break/reconnect path as a failed
                                        // outbound frame.
                                        crate::hilog::emit(
                                            "signal: receive watchdog heartbeat failed (triggered)",
                                        );
                                        self.note_stream_broken(error, &mut on_event);
                                        break;
                                    }
                                }
                            }
                            Step::AuthChanged => {
                                // Upstream reconnects because Signal records at
                                // REGISTRATION whether the peer authenticated
                                // (grpc.go:195-199): a legacy registration and an
                                // authenticated one are not interchangeable.
                                crate::hilog::emit(
                                    "signal: auth token issued or withdrawn, re-registering the stream",
                                );
                                self.note_stream_broken(
                                    ManagementError::Network(
                                        "signal auth token issued or withdrawn; re-registering"
                                            .into(),
                                    ),
                                    &mut on_event,
                                );
                                break;
                            }
                            Step::Silence if !probed => {
                                // 20 s of silence: ONE self-addressed
                                // HEARTBEAT on this stream (upstream
                                // `sendReceiveProbe`).
                                //
                                // N2 T7a (item 5): this NATURAL production
                                // frame is what the frozen v4.1 §4 `S` A-event
                                // observes. Every hook is one atomic load while
                                // the N2 evidence switch is unarmed. The "about
                                // to send" hook OPENS the event's forced-receipt
                                // window on THIS registration's descriptor (the
                                // arm itself opens none, N2 T7a round 3/P1-6, so
                                // the window holds exactly this write), the
                                // "sent" hook closes it and completes the armed
                                // watch, and a failed write closes the window
                                // without completing anything. None of them
                                // touches the frame.
                                crate::n2_a_event::natural_heartbeat_about_to_send();
                                match self.client.send_heartbeat().await {
                                    Ok(()) => {
                                        probed = true;
                                        crate::hilog::emit(
                                            "signal: receive watchdog heartbeat sent (silence)",
                                        );
                                        let _ = crate::n2_a_event::natural_heartbeat_sent();
                                    }
                                    Err(error) => {
                                        crate::hilog::emit(
                                            "signal: receive watchdog heartbeat failed (silence)",
                                        );
                                        crate::n2_a_event::natural_heartbeat_not_sent();
                                        self.note_stream_broken(error, &mut on_event);
                                        break;
                                    }
                                }
                            }
                            Step::Silence => {
                                // The probe went out and the stream STILL
                                // delivered nothing: give it up through the
                                // EXISTING break/backoff/re-register path
                                // (upstream reconnects when the probe does not
                                // return within its 10 s window).
                                crate::hilog::emit(
                                    "signal: receive watchdog declared the stream dead after its probe",
                                );
                                self.note_stream_broken(
                                    ManagementError::Network(format!(
                                        "signal receive watchdog: no frame within {} ms of the liveness probe",
                                        self.dead_after.as_millis()
                                    )),
                                    &mut on_event,
                                );
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    if matches!(e, ManagementError::Auth { .. }) {
                        // `register()` already emitted the peer-auth diagnostic.
                        return Err(e); // permanent — engine policy, connect.go:353-356
                    }
                    self.last_stream_error = Some(e);
                    on_event(SignalLoopEvent::Broken(
                        self.last_stream_error.as_ref().expect("error just stored"),
                    ));
                }
            }
            let delay = match self.backoff.next_delay(self.clock.as_ref(), self.rng.as_mut()) {
                Some(d) => d,
                None => {
                    return Err(self.last_stream_error.take().unwrap_or_else(|| {
                        ManagementError::Network(
                            "signal reconnect backoff exhausted without a pending error".into(),
                        )
                    }));
                }
            };
            self.observed_delays
                .lock()
                .expect("observed_delays lock")
                .push(delay);
            tokio::time::sleep(delay).await;
        }
    }
}

// ---------------------------------------------------------------------------
// the `ConnectStream` request body: a stream that never yields and never
// ends (see `SignalClient::register`) — there is deliberately NO outbound
// stream half left to send on.
// ---------------------------------------------------------------------------

/// The never-yielding request body of `ConnectStream` (upstream keeps the
/// stream object's `Send` available but the engine never calls it against
/// current servers — and the servers never read the body at all).
struct PendingStream;

impl Stream for PendingStream {
    type Item = proto::EncryptedMessage;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Pending
    }
}

// ---------------------------------------------------------------------------
// unit tests: message building / envelope round trip (no I/O)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> SignalClient {
        // host unit test: never dials; only exercises the crypto/wire
        // builders (the constructor requires I/O, so assemble directly).
        SignalClient {
            stub: build_dead_stub(),
            keys: EnvelopeKeyPair::generate().unwrap(),
            request_timeout: core::time::Duration::from_secs(5),
            auth: None,
        }
    }

    fn build_dead_stub() -> proto::signal_exchange_client::SignalExchangeClient<Channel> {
        // a channel that can never carry traffic is fine: none of the
        // tested paths touch the stub.
        let ep = tonic::transport::Endpoint::from_static("http://127.0.0.1:1");
        proto::signal_exchange_client::SignalExchangeClient::new(ep.connect_lazy())
    }

    #[test]
    fn header_constants_match_upstream() {
        assert_eq!(HEADER_ID, "x-wiretrustee-peer-id");
        assert_eq!(HEADER_REGISTERED, "x-wiretrustee-peer-registered");
    }

    // The dead-stub construction needs a lazy channel, which wants a tokio
    // reactor context; the tests below are async purely for that stub.
    #[tokio::test]
    async fn build_message_sets_identity_type_payload_and_version() {
        let c = client();
        let msg = c.build_message(
            "REMOTEKEY",
            proto::body::Type::Offer,
            "ufrag:pwd",
            51_820,
            None,
            None,
        );
        assert_eq!(msg.key, c.keys.public_key_base64());
        assert_eq!(msg.remote_key, "REMOTEKEY");
        let body = msg.body.as_ref().expect("body");
        assert_eq!(body.r#type, proto::body::Type::Offer as i32);
        assert_eq!(body.payload, "ufrag:pwd");
        assert_eq!(body.wg_listen_port, 51_820);
        assert_eq!(body.net_bird_version, SIGNAL_CLIENT_VERSION);
    }

    /// WG over relay 修复的核心断言：广告了中继时，OFFER 与 ANSWER 的
    /// Body 携带 `relayServerAddress`（字段 8）且值正确、`relayServerIP`
    /// （字段 11，需解析 IP，本端不产出）保持缺省——对端只有在该字段
    /// 非空时才为我方 OpenConn（worker_relay.go:122-127 → :69）。
    #[tokio::test]
    async fn build_message_carries_relay_address_for_offer_and_answer() {
        let c = client();
        for kind in [proto::body::Type::Offer, proto::body::Type::Answer] {
            let msg = c.build_message(
                "REMOTEKEY",
                kind,
                "ufrag:pwd",
                51_820,
                Some("rels://relay.example:28443"),
                None,
            );
            assert_eq!(msg.key, c.keys.public_key_base64());
            assert_eq!(msg.remote_key, "REMOTEKEY");
            let body = msg.body.as_ref().expect("body");
            assert_eq!(body.r#type, kind as i32);
            assert_eq!(body.payload, "ufrag:pwd");
            assert_eq!(body.wg_listen_port, 51_820);
            assert_eq!(body.net_bird_version, SIGNAL_CLIENT_VERSION);
            // the fix: field 8 set, field 11 untouched
            assert_eq!(
                body.relay_server_address.as_deref(),
                Some("rels://relay.example:28443"),
                "{kind:?} must carry relayServerAddress"
            );
            assert!(
                body.relay_server_ip.is_none(),
                "relayServerIP needs the resolved instance IP we do not track"
            );
        }
    }

    /// 回归：未广告（`None`）时字段保持缺省——无 relay 部署的字节形态
    /// 与修复前完全一致（对端照旧判定 "Relay is not supported"，行为
    /// 不变）。
    #[tokio::test]
    async fn build_message_without_relay_keeps_field_absent() {
        let c = client();
        let msg = c.build_message(
            "REMOTEKEY",
            proto::body::Type::Offer,
            "ufrag:pwd",
            51_820,
            None,
            None,
        );
        let body = msg.body.as_ref().expect("body");
        assert_eq!(body.relay_server_address, None);
        assert_eq!(body.relay_server_ip, None);
    }

    /// 明文 Body 经真实信封（seal → open → protobuf decode）往返后，
    /// 读侧 [`SignalMessage`] 携带同一中继地址——对端解出的就是我们的
    /// 广告值（signal_channel.rs 另有经 mock 服务器的全链路版本）。
    #[tokio::test]
    async fn relay_address_survives_envelope_roundtrip() {
        let alice = client();
        let bob = client();
        let msg = alice.build_message(
            &bob.keys.public_key_base64(),
            proto::body::Type::Offer,
            "ufragA:pwdA",
            51_820,
            Some("rels://relay.example:28443"),
            None,
        );
        let wire = alice.encrypt_message(&msg).unwrap();
        let opened = bob.decrypt_envelope(&wire).unwrap();
        assert_eq!(opened.kind, proto::body::Type::Offer);
        assert_eq!(opened.payload, "ufragA:pwdA");
        assert_eq!(
            opened.relay_server_address.as_deref(),
            Some("rels://relay.example:28443")
        );
    }

    /// per-peer ICE 会话身份（上游 PR #7814 / v0.81.0）：`Body.sessionId`
    /// （字段 10）原样写进明文，经真实信封往返后读侧仍可见；CANDIDATE
    /// 不带（上游 `signaler.go:50-68`）。
    #[tokio::test]
    async fn build_message_carries_session_id_and_it_survives_the_envelope() {
        let alice = client();
        let bob = client();
        let sid: [u8; 5] = [9, 8, 7, 6, 5];
        let offer = alice.build_message(
            &bob.keys.public_key_base64(),
            proto::body::Type::Offer,
            "ufragA:pwdA",
            51_820,
            None,
            Some(&sid[..]),
        );
        assert_eq!(
            offer.body.as_ref().expect("body").session_id.as_deref(),
            Some(&sid[..]),
            "Body.sessionId is written verbatim"
        );
        let wire = alice.encrypt_message(&offer).unwrap();
        let opened = bob.decrypt_envelope(&wire).unwrap();
        assert_eq!(
            opened.session_id.as_deref(),
            Some(&sid[..]),
            "Body.sessionId survives the envelope round-trip"
        );

        let cand = alice.build_message(
            &bob.keys.public_key_base64(),
            proto::body::Type::Candidate,
            "candidate-1",
            0,
            None,
            None,
        );
        assert!(
            cand.body.as_ref().expect("body").session_id.is_none(),
            "CANDIDATE never carries a session id (upstream signaler.go:32-38)"
        );
    }

    #[tokio::test]
    async fn encrypt_decrypt_roundtrip_seals_for_remote_opens_with_sender() {
        let alice = client();
        let bob = client();
        let msg = alice.build_message(
            &bob.keys.public_key_base64(),
            proto::body::Type::Candidate,
            "candidate-1",
            0,
            None,
            None,
        );
        let wire = alice.encrypt_message(&msg).unwrap();
        // wire shape: key=alice pub b64, remote_key=bob pub b64
        assert_eq!(wire.key, alice.keys.public_key_base64());
        assert_eq!(wire.remote_key, bob.keys.public_key_base64());
        // nonce(24) || protobuf-Body || tag(16)
        let plain = msg.body.as_ref().unwrap().encode_to_vec();
        assert_eq!(wire.body.len(), crate::envelope::NONCE_SIZE + plain.len() + 16);

        // bob opens with alice's public key (the envelope sender)
        let opened = bob.decrypt_envelope(&wire).unwrap();
        assert_eq!(opened.from_key, alice.keys.public_key_base64());
        assert_eq!(opened.remote_key, bob.keys.public_key_base64());
        assert_eq!(opened.kind, proto::body::Type::Candidate);
        assert_eq!(opened.payload, "candidate-1");
    }

    #[tokio::test]
    async fn decrypt_rejects_wrong_sender_key_and_garbage() {
        let alice = client();
        let bob = client();
        let eve = client();
        let msg = alice.build_message(
            &bob.keys.public_key_base64(),
            proto::body::Type::Offer,
            "u:p",
            0,
            None,
            None,
        );
        let wire = alice.encrypt_message(&msg).unwrap();
        // eve is not the addressed peer: authentication fails
        assert!(matches!(
            eve.decrypt_envelope(&wire),
            Err(ManagementError::Parse(_))
        ));
        // truncated / garbage bodies fail before protobuf decoding
        let mut garbage = wire.clone();
        garbage.body.truncate(10);
        assert!(matches!(
            bob.decrypt_envelope(&garbage),
            Err(ManagementError::Parse(_))
        ));
        // not-a-protobuf plaintext after open → Parse
        let sealed = crate::envelope::seal(
            &EnvelopePublicKey::from_base64(&alice.keys.public_key_base64()).unwrap(),
            &bob.keys,
            b"not-a-proto",
        )
        .unwrap();
        let forged = proto::EncryptedMessage {
            key: alice.keys.public_key_base64(),
            remote_key: bob.keys.public_key_base64(),
            body: sealed,
        };
        assert!(matches!(
            bob.decrypt_envelope(&forged),
            Err(ManagementError::Parse(_))
        ));
    }

    #[tokio::test]
    async fn encrypt_message_requires_body_and_valid_remote_key() {
        let c = client();
        let empty = proto::Message { key: String::new(), remote_key: "x".into(), body: None };
        assert!(matches!(
            c.encrypt_message(&empty),
            Err(ManagementError::Request { status: 0, .. })
        ));
        let msg = c.build_message("not-base64!!!", proto::body::Type::Offer, "", 0, None, None);
        assert!(matches!(
            c.encrypt_message(&msg),
            Err(ManagementError::Parse(_))
        ));
    }

    #[test]
    fn signal_stream_error_splits_on_auth_class() {
        let auth = ManagementError::Auth { status: 7, message: "denied".into() };
        assert!(matches!(
            SignalStreamError::from_management(auth),
            SignalStreamError::Fatal(_)
        ));
        for e in [
            ManagementError::Network("x".into()),
            ManagementError::Parse("y".into()),
            ManagementError::Timeout,
            ManagementError::Server { status: 13 },
        ] {
            assert!(matches!(
                SignalStreamError::from_management(e),
                SignalStreamError::Closed(_)
            ));
        }
    }

    // -----------------------------------------------------------------
    // L3 peer-auth: SignalAuth fixed vector, proof cache, host normalize
    // -----------------------------------------------------------------

    /// L5: the Signal-side "server requires peer authentication" diagnostic
    /// is the stable text the truth table pins (an `Unauthenticated` alone is
    /// class-only and would not name the cause).
    #[test]
    fn peer_auth_required_diagnostic_names_the_cause() {
        assert!(PEER_AUTH_REQUIRED_DIAG.contains("server requires peer authentication"));
        assert!(PEER_AUTH_REQUIRED_DIAG.contains("peer-auth-required"));
    }

    /// Fixed PKCS#8 Ed25519 key (openssl `genpkey -algorithm ed25519`), used
    /// for the byte-exact proof vector. The golden signature below was
    /// produced by `openssl pkeyutl -sign -rawin` over the SAME proof message
    /// (an implementation independent of this crate) — not by ring.
    const FIXED_PEM: &str = "-----BEGIN PRIVATE KEY-----\n\
MC4CAQAwBQYDK2VwBCIEIJSWDxoTZOTorAHbdOWhC+l+61mlvXlESWKToBdA4Df1\n\
-----END PRIVATE KEY-----\n";
    /// `openssl pkey -pubout -outform DER | tail -c 32` for [`FIXED_PEM`].
    const FIXED_PUB_HEX: &str = "b1636f6e96c93073bbc172960724801bc994a0e73a7bfef864a582aed2b1d62e";
    /// `openssl pkeyutl -sign -rawin` over the proof message for
    /// token 0..141, ts 1_700_000_000, host `signal.example.com`,
    /// service Signal(2). 64 bytes.
    const FIXED_SIG_HEX: &str = "e31e2714c6bf5d5fd59757ff0ad6b9ae1499373e8e4928b69fcdbd07845ae66f\
5381751c6045f753aa309dbf553655cca457bff4132722f9c96748fed9a45b00";

    fn fixed_key() -> crate::peer_auth::PeerAuthKey {
        crate::peer_auth::PeerAuthKey::from_pkcs8(FIXED_PEM.as_bytes()).expect("fixed key PEM")
    }

    fn unhex(s: &str) -> Vec<u8> {
        assert_eq!(s.len() % 2, 0, "hex length");
        s.as_bytes()
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(core::str::from_utf8(pair).expect("ascii hex"), 16)
                    .expect("hex pair")
            })
            .collect()
    }

    fn fixed_token() -> Vec<u8> {
        (0u8..=140).collect()
    }

    fn map_for(auth: &SignalAuth, now: u64) -> tonic::metadata::MetadataMap {
        let mut map = tonic::metadata::MetadataMap::new();
        auth.apply_metadata(&mut map, now).expect("proof metadata");
        map
    }

    fn ascii(map: &tonic::metadata::MetadataMap, key: &'static str) -> String {
        map.get(key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .to_str()
            .expect("ascii metadata")
            .to_string()
    }

    fn bin(map: &tonic::metadata::MetadataMap, key: &'static str) -> Vec<u8> {
        map.get_bin(key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .to_bytes()
            .expect("binary metadata bytes")
            .to_vec()
    }

    /// L3 fixed vector: the exact upstream proof message → the exact
    /// openssl-produced signature, and the 4 gRPC metadata values. `-bin`
    /// keys are asserted through the Binary side of the map (the tonic
    /// representation the server actually receives).
    #[test]
    fn signal_auth_fixed_vector_matches_openssl_golden_and_metadata() {
        use ring::signature::{UnparsedPublicKey, ED25519};

        let token = fixed_token();
        let key = fixed_key();
        assert_eq!(
            key.public_key().as_slice(),
            unhex(FIXED_PUB_HEX).as_slice(),
            "fixed PEM must yield the documented public key"
        );
        // hostname normalization happens at construction (once).
        let auth = SignalAuth::new(&token, key.clone(), "Signal.Example.COM.").expect("fixed host");
        let map = map_for(&auth, 1_700_000_000);

        assert_eq!(bin(&map, METADATA_TOKEN), token, "raw token bytes");
        assert_eq!(ascii(&map, METADATA_TIMESTAMP), "1700000000");
        assert_eq!(ascii(&map, METADATA_HOSTNAME), "signal.example.com");
        let sig = bin(&map, METADATA_SIGNATURE);
        assert_eq!(sig.len(), 64, "Ed25519 signature is 64 bytes");
        assert_eq!(unhex(FIXED_SIG_HEX), sig, "openssl golden signature");

        // Independent ring verification over the upstream proof message.
        let msg = crate::peer_auth::build_proof_message(
            crate::peer_auth::SERVICE_SIGNAL,
            &token,
            1_700_000_000,
            "signal.example.com",
        )
        .expect("proof message");
        UnparsedPublicKey::new(&ED25519, key.public_key())
            .verify(&msg, &sig)
            .expect("ring must verify the signed proof message");

        // the constants are the upstream wire names (`wire.go:12-18`)
        assert_eq!(METADATA_TOKEN, "x-netbird-auth-token-bin");
        assert_eq!(METADATA_TIMESTAMP, "x-netbird-auth-ts");
        assert_eq!(METADATA_HOSTNAME, "x-netbird-auth-host");
        assert_eq!(METADATA_SIGNATURE, "x-netbird-auth-sig-bin");
    }

    /// Every metadata is attached on a `-bin` key through `insert_bin`; a
    /// non-binary insert of the token would panic (tonic contract). This
    /// pins the presence of exactly the 4 keys and nothing else.
    #[test]
    fn signal_auth_metadata_is_exactly_the_four_upstream_keys() {
        let auth =
            SignalAuth::new(&fixed_token(), fixed_key(), "signal.example.com").expect("host");
        let map = map_for(&auth, 1_700_000_000);
        assert_eq!(map.len(), 4, "exactly 4 metadata entries");
        assert_eq!(bin(&map, METADATA_TOKEN).len(), 141);
        assert!(map.get(METADATA_TIMESTAMP).is_some());
        assert!(map.get(METADATA_HOSTNAME).is_some());
        assert_eq!(bin(&map, METADATA_SIGNATURE).len(), 64);
    }

    /// No token = legacy: NOT a single `x-netbird-auth-*` entry (the old
    /// byte-for-byte RPC shape is untouched).
    #[test]
    fn signal_auth_empty_token_adds_no_metadata() {
        let auth = SignalAuth::new(&[], fixed_key(), "signal.example.com").expect("host");
        let map = map_for(&auth, 1_700_000_000);
        assert!(map.is_empty(), "legacy call must carry no auth metadata");
    }

    /// Proof cache (`auth.go:58-64`): reused below 5 minutes, re-signed at
    /// exactly 300 s, and re-signed on clock rollback (negative age).
    #[test]
    fn signal_auth_proof_reused_for_five_minutes_resigned_on_rollback_or_expiry() {
        let auth =
            SignalAuth::new(&fixed_token(), fixed_key(), "signal.example.com").expect("host");
        let base = map_for(&auth, 1_700_000_000);
        let ts = ascii(&base, METADATA_TIMESTAMP);
        let sig = bin(&base, METADATA_SIGNATURE);

        // 299 s later: same cached proof (same ts, same deterministic sig).
        let inside = map_for(&auth, 1_700_000_299);
        assert_eq!(ascii(&inside, METADATA_TIMESTAMP), ts);
        assert_eq!(bin(&inside, METADATA_SIGNATURE), sig);

        // exactly 300 s: age >= 5 min → fresh proof at the new timestamp.
        let expired = map_for(&auth, 1_700_000_300);
        assert_eq!(ascii(&expired, METADATA_TIMESTAMP), "1700000300");
        assert_ne!(
            bin(&expired, METADATA_SIGNATURE),
            sig,
            "a re-signed proof covers the new timestamp"
        );

        // clock stepped BACK (age < 0): the cached proof would look stale
        // to Signal, so it is re-signed at the earlier timestamp.
        let rolled_back = map_for(&auth, 1_700_000_100);
        assert_eq!(ascii(&rolled_back, METADATA_TIMESTAMP), "1700000100");
        assert_ne!(bin(&rolled_back, METADATA_SIGNATURE), sig);
    }

    /// A token CONTENT change invalidates the cached proof (it signs the
    /// token) but does NOT by itself mean a re-registration; only an
    /// appearance or withdrawal (`auth.go:31-45`) reports that.
    #[test]
    fn signal_auth_token_update_reports_only_appear_and_withdraw() {
        let auth = SignalAuth::new(&[], fixed_key(), "signal.example.com").expect("host");
        assert!(auth.set_token(&fixed_token()), "appearance");
        assert!(!auth.set_token(&fixed_token()), "same token: no change");
        let changed: Vec<u8> = fixed_token().iter().map(|b| b ^ 0xff).collect();
        assert!(
            !auth.set_token(&changed),
            "content replacement is not appear/withdraw"
        );
        assert!(auth.set_token(&[]), "withdrawal");
        assert!(!auth.set_token(&[]), "still absent: no change");
    }

    /// `proof.go:86-107` normalization, minus IDNA: lowercase, one trailing
    /// dot stripped, IP canonical form (v4-mapped v6 unmapped).
    #[test]
    fn signal_host_normalizes_case_trailing_dot_and_ip_canonical_form() {
        assert_eq!(
            normalize_signal_hostname("Example.COM.").unwrap(),
            "example.com"
        );
        assert_eq!(
            normalize_signal_hostname("  Signal.Example.COM.  ").unwrap(),
            "signal.example.com"
        );
        assert_eq!(normalize_signal_hostname("10.0.0.1").unwrap(), "10.0.0.1");
        assert_eq!(
            normalize_signal_hostname("::ffff:10.0.0.1").unwrap(),
            "10.0.0.1",
            "v4-mapped IPv6 takes the IPv4 canonical form (netip Unmap)"
        );
        assert_eq!(
            normalize_signal_hostname("2001:0DB8:0000:0000:0000:0000:0000:0001").unwrap(),
            "2001:db8::1",
            "IPv6 is lower-case and zero-compressed"
        );
        assert_eq!(normalize_signal_hostname("::1").unwrap(), "::1");
        assert_eq!(normalize_signal_hostname("localhost").unwrap(), "localhost");

        for bad in ["", ".", "  ", "a/b", "[::1]", "a b"] {
            assert!(
                normalize_signal_hostname(bad).is_err(),
                "{bad:?} must be rejected (proof.go:88-90)"
            );
        }
        assert!(
            normalize_signal_hostname(&"a".repeat(256)).is_err(),
            ">255 bytes"
        );
    }

    /// Non-ASCII (IDN) hosts: this build has NO usable IDNA/punycode crate
    /// (Cargo.lock's `idna` is a transitive dep of hickory, not declared),
    /// so A-label conversion is not available — refuse with the documented
    /// message instead of signing a host the server can never match.
    #[test]
    fn signal_host_non_ascii_is_refused_with_explicit_error() {
        let err = normalize_signal_hostname("bücher.example").expect_err("IDN refused");
        assert_eq!(err.to_string(), "non-ASCII signal host unsupported");
        let err = SignalAuth::new(&fixed_token(), fixed_key(), "сигнал.example")
            .expect_err("IDN refused at construction");
        assert_eq!(err.to_string(), "non-ASCII signal host unsupported");
    }

    /// Blocker C: a host that cannot be a gRPC ASCII metadata value (control
    /// bytes) is refused AT CONSTRUCTION, so `apply_metadata` never has to
    /// paper over an unrepresentable `x-netbird-auth-host`.
    #[test]
    fn signal_host_with_control_bytes_is_refused_at_construction() {
        for bad in ["relay\u{7}.example", "relay\u{1f}.example", "relay\u{7f}x"] {
            let err =
                SignalAuth::new(&fixed_token(), fixed_key(), bad).expect_err("control bytes refused");
            assert!(matches!(err, SignalAuthError::MalformedHost(_)), "{bad:?}: {err:?}");
        }
    }

    /// Blocker B: `apply_metadata` REPORTS a proof-assembly failure as an
    /// error instead of panicking (release builds are `panic = "abort"`).
    #[test]
    fn apply_metadata_propagates_proof_assembly_errors() {
        // A token that cannot be length-prefixed is never accepted by the
        // connector, but the auth handler must still fail softly if it ever
        // carries one.
        let auth = SignalAuth::new(&vec![0x5Au8; 65_536], fixed_key(), "signal.example.com")
            .expect("host is valid; the token is not checked at construction");
        let mut map = tonic::metadata::MetadataMap::new();
        let err = auth
            .apply_metadata(&mut map, 1_700_000_000)
            .expect_err("an unencodable token is an error, not a panic");
        assert!(matches!(err, SignalAuthError::Proof(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "signal peer-auth proof unavailable: proof token length 65536 exceeds the u16 length \
             field (upstream proof.go:133-135 rejects it)"
        );
        // No metadata was attached: the request carries no partial credential.
        assert!(map.is_empty(), "a failed proof attaches NOTHING");
    }
}
