// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # grpc — NetBird management gRPC channel + `Login` (N3-2)
//!
//! Real gRPC registration/login against the NetBird management service,
//! replacing the N3-1 mock-only `register()` assumption. The wire protocol,
//! message shapes and field names below come from the pinned upstream
//! reference commit; the `.proto` lives in-repo (verbatim copy, see
//! `proto/README.md`):
//!
//! ```text
//! upstream: netbirdio/netbird @ 791401060d2b95e5f51e3439c0649729132f571e
//! path:     shared/management/proto/management.proto  (BSD-3-Clause)
//! ```
//!
//! ## Login field mapping (from that commit)
//!
//! | this API | wire field | evidence @ pinned commit |
//! | --- | --- | --- |
//! | `LoginParams::setup_key` | `LoginRequest.setupKey` (1) | management.proto L175-186 |
//! | `LoginParams::meta` | `LoginRequest.meta: PeerSystemMeta` (2) | management.proto L261-284 @v0.84.0 |
//! | `LoginParams::jwt_token` | `LoginRequest.jwtToken` (3) | management.proto L181 |
//! | `LoginParams::peer_keys.wg_pub_key` | `PeerKeys.wgPubKey: bytes` (2) | management.proto L190-196 |
//! | `LoginParams::peer_keys.ssh_pub_key` | `PeerKeys.sshPubKey: bytes` (1) | management.proto L190-196 |
//! | `LoginParams::peer_keys.auth_pub_key` | `PeerKeys.authPubKey: bytes` (3) | management.proto L196-197 (v0.84.0); 32 raw bytes, base64 only server-side (`peer_auth.go:25`) |
//! | envelope `wgPubKey` | `EncryptedMessage.wgPubKey: string` (1) | `shared/management/client/grpc.go` `login()` (`c.key.PublicKey().String()`, i.e. base64) |
//!
//! Upstream quirk reproduced on purpose: `EncryptedMessage.wgPubKey` is the
//! base64 STRING of the peer WireGuard key, while `PeerKeys.wgPubKey` (bytes)
//! carries the BYTES OF THAT BASE64 STRING (`[]byte(c.key.PublicKey().String())`
//! in grpc.go `Register()`). We do not silently "fix" this.
//!
//! ## JWT reality (do not guess)
//!
//! `LoginResponse` = `{netbirdConfig, peerConfig, Checks, sessionExpiresAt}`
//! (management.proto L286-299 @v0.84.0). It carries **no JWT**. The `jwtToken` is an
//! INPUT (SSO token, management.proto L181); REST `/api/*` credentials come
//! from the IdP/SSO flow (out of scope) or a PAT. "Session information" the
//! response actually yields: `sessionExpiresAt` (3-state: unset → no info;
//! set-zero → expiry disabled; set → absolute deadline; comment L294-297 @v0.84.0)
//! and the peer's VPN config (`PeerConfig.address`, L414-436 @v0.84.0).
//!
//! ## Message-body encryption (N3-3): GetServerKey + NaCl crypto_box
//!
//! Upstream wraps each RPC payload in `EncryptedMessage.body` **NaCl-box
//! encrypted** after a `GetServerKey` key exchange. THIS INCREMENT implements
//! it: [`ManagementGrpcClient::login`] fetches the server key
//! ([`ManagementGrpcClient::get_server_key`]), seals the `LoginRequest` with
//! [`crate::envelope::seal`] and opens the reply with
//! [`crate::envelope::open`]. Wire details, key provenance (the WireGuard
//! private key is reused upstream) and nonce handling live in
//! `crate::envelope` module docs; the flow is: `GetServerKey` → seal →
//! `Login` → open (upstream `shared/management/client/grpc.go:585-637`).
//!
//! [`LoginBodyMode::Plaintext`] is an EXPLICIT opt-out that sends the raw
//! serialized `LoginRequest` as the envelope body — **NOT upstream
//! behavior**, kept only for tests/debugging against non-NetBird mock
//! servers. The default ([`LoginBodyMode::Encrypted`]) is the only
//! interop-capable path.
//!
//! ## TLS trust root — injected, never a system store
//!
//! rustls reads NO system certificate store (recorded as a risk in
//! docs/n3-stack-freeze-20260913.md). [`GrpcTlsConfig`] therefore carries the
//! PEM-encoded CA certificate(s) to trust, supplied by the caller; tonic is
//! configured ONLY with those roots (`ClientTlsConfig::ca_certificates` —
//! never `with_native_roots`/`with_webpki_roots`). No roots → plaintext
//! [`GrpcTransport::Plaintext`] is rejected for `https://` endpoints and
//! vice versa.
//!
//! ## Error classification
//!
//! The six N3-1 classes are reused ([`crate::management::ManagementError`]);
//! gRPC status codes map per [`map_grpc_status`] (unit-tested below).
//! Envelope crypto failures reuse the same classes — see `crate::envelope`
//! module docs ("Error classification").
//!
//! 2026-10-12: this mapping is the RAW status→class translation and is
//! unchanged. On top of it, [`is_login_needed`] is the two-code predicate the
//! login paths branch on (`InvalidArgument`/`PermissionDenied`, upstream
//! `isLoginNeeded`, `client/internal/auth/auth.go:491-521`): the CONNECT
//! sequence (`crate::connector`) parks account mode on
//! [`crate::management::ManagementError::NeedsLogin`] and sends the setup key
//! to [`ManagementGrpcClient::register`]; the interactive login ACTION
//! (`crate::account_auth`, the UI process) sends the fresh JWT there. No token
//! is ever a connect credential or persisted anywhere.
//!
//! ## N3-4 additions: Sync stream, Logout, ExtendAuthSession
//!
//! - [`ManagementGrpcClient::open_sync_stream`] opens the `Sync` RPC
//!   (`management.proto` L20: `rpc Sync(EncryptedMessage) returns (stream
//!   EncryptedMessage)` — **server-streaming, one request frame**, NOT
//!   bidi; the bidi RPC upstream is `Job`, L53). The first (and only)
//!   client frame is the sealed `SyncRequest{meta}`
//!   (upstream `shared/management/client/grpc.go:478-495
//!   connectToSyncStream`); frames come back as sealed `SyncResponse`s.
//!   Session state lives in [`crate::sync::SyncSession`].
//! - [`ManagementGrpcClient::logout`] mirrors upstream
//!   `GrpcClient.Logout` (grpc.go:848-872): seal `Empty{}` → `Logout` →
//!   the `Empty` reply is ignored (not an envelope).
//! - [`ManagementGrpcClient::extend_auth_session`] mirrors upstream
//!   `GrpcClient.ExtendAuthSession` (grpc.go:662-699): seal
//!   `ExtendAuthSessionRequest{jwtToken, meta}` → `ExtendAuthSession` →
//!   open `ExtendAuthSessionResponse` and surface `sessionExpiresAt`.
//!   Failure classification goes through the same [`map_grpc_status`]
//!   six classes as login.
//!
//! Per-RPC deadlines stay the client-wide `request_timeout` passed to
//! [`ManagementGrpcClient::connect`] (the established N3-2 contract).
//! Upstream uses per-call contexts instead: Logout 15s (grpc.go:854) and
//! ExtendAuthSession 10s = `ConnectTimeout` (grpc.go:33, L681) — keep those
//! numbers in mind when choosing `request_timeout`.

use crate::envelope::{EnvelopeKeyPair, EnvelopePublicKey};
use crate::management::ManagementError;
use prost::Message as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic::Status;

/// Pinned upstream reference commit this module's protocol facts come from.
pub const UPSTREAM_COMMIT: &str = "22eac80ddcb056b2c4738309240bda2711bafd98";

/// Generated protobuf + tonic stubs for `management.proto`
/// (`$OUT_DIR/management.rs` — messages and client/server code in one
/// file with tonic-prost-build 0.14 `compile_fds`).
pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/management.rs"));
}

/// Maximum size of a DECODED incoming management gRPC message: 16 MiB.
///
/// Upstream raises the gRPC receive limit for the management client to
/// `1024 * 1024 * 16` via `grpc.WithDefaultCallOptions(grpc.MaxCallRecvMsgSize
/// (maxSize))` (`shared/management/client/grpc.go:38-45` — `EnvMaxRecvMsgSize`
/// / `defaultMaxRecvMsgSize`, applied at :148-152 @ v0.84.0; already so in
/// v0.81.4), overriding the gRPC library default of 4 MB. Only the RECV
/// direction is raised upstream: `MaxCallSendMsgSize` is never set.
///
/// Why it matters here: tonic's client default is 4 MiB. A large account's
/// legacy `NetworkMap` snapshot arrives as ONE `SyncResponse` frame; past
/// 4 MiB tonic fails the frame with `OutOfRange`, which the sync loop treats
/// as a stream break — it reconnects forever and never applies a snapshot.
///
/// tonic 0.14 exposes the limit on the GENERATED client
/// (`ManagementServiceClient::max_decoding_message_size`), not on
/// `Endpoint`; see [`management_stub`]. The signal client does NOT need it:
/// upstream's `shared/signal/client/grpc.go` sets no `MaxCallRecvMsgSize`
/// (v0.84.0), so its 4 MiB library default is intentional parity.
pub const MAX_DECODING_MESSAGE_SIZE: usize = 1024 * 1024 * 16;

/// Build the management stub with upstream's receive limit applied
/// ([`MAX_DECODING_MESSAGE_SIZE`]). Both dial paths
/// ([`ManagementGrpcClient::connect`],
/// [`ManagementGrpcClient::connect_with_socket_source`]) go through this so
/// the `Sync` stream — where the oversized frames actually show up — is
/// covered too.
fn management_stub(
    channel: Channel,
) -> proto::management_service_client::ManagementServiceClient<Channel> {
    proto::management_service_client::ManagementServiceClient::new(channel)
        .max_decoding_message_size(MAX_DECODING_MESSAGE_SIZE)
}

// ---------------------------------------------------------------------------
// TLS configuration (injectable trust root)
// ---------------------------------------------------------------------------

/// Which transport the channel uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrpcTransport {
    /// Plaintext h2 (no TLS). Dev/test only: credentials in clear.
    Plaintext,
    /// TLS with a caller-injected trust root (PEM CA certificates).
    /// There is no default system store: rustls reads none, and this module
    /// never calls tonic's `with_native_roots`/`with_webpki_roots`.
    Tls(GrpcTlsConfig),
}

/// Caller-injected TLS trust root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrpcTlsConfig {
    /// PEM-encoded CA certificate(s) to trust (at least one).
    pub root_certs_pem: Vec<Vec<u8>>,
    /// Optional SNI/verification name override; defaults to the endpoint host.
    pub server_name: Option<String>,
}

impl GrpcTlsConfig {
    /// TLS config trusting exactly `root_certs_pem`.
    pub fn new(root_certs_pem: Vec<Vec<u8>>) -> Self {
        GrpcTlsConfig { root_certs_pem, server_name: None }
    }

    /// Override the name used for certificate verification.
    pub fn with_server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = Some(name.into());
        self
    }

    fn tonic_config(&self) -> Result<ClientTlsConfig, ManagementError> {
        if self.root_certs_pem.is_empty() {
            return Err(ManagementError::Request {
                status: 0,
                message: "TLS requested but no CA certificates provided \
                          (trust root must be injected; no system store is used)"
                    .into(),
            });
        }
        let certs = self
            .root_certs_pem
            .iter()
            .map(|pem| Certificate::from_pem(pem.clone()));
        let mut cfg = ClientTlsConfig::new().ca_certificates(certs);
        if let Some(name) = &self.server_name {
            cfg = cfg.domain_name(name.clone());
        }
        Ok(cfg)
    }
}

// ---------------------------------------------------------------------------
// request/response models
// ---------------------------------------------------------------------------

/// Peer WireGuard/SSH public keys (`PeerKeys`, management.proto L190-196).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerKeySet {
    /// WireGuard public key. Wire format upstream quirk: the BYTES OF THE
    /// BASE64 STRING (see module docs). Empty = omit.
    pub wg_pub_key: Vec<u8>,
    /// SSH public key (optional). Empty = omit.
    pub ssh_pub_key: Vec<u8>,
    /// L2 peer-auth Ed25519 public key: **32 raw bytes**, NOT base64
    /// (`PeerKeys.authPubKey`, management.proto field 3; management does the
    /// base64 encoding server-side, `peer_auth.go:25`). Empty = omit (legacy
    /// login). Whether it is populated is the connector's
    /// `peer_auth_enabled` decision — this module only maps the field.
    pub auth_pub_key: Vec<u8>,
}

/// Minimal peer system metadata (`PeerSystemMeta` subset,
/// management.proto L261-284 @v0.84.0; unknown-to-us fields are simply not set).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerMeta {
    pub hostname: String,
    /// OS family (`goOS`, field 2) — e.g. "harmonyos".
    pub os_name: String,
    /// OS release string (`OSVersion`, field 10).
    pub os_version: String,
    /// Client version (`netbirdVersion`, field 7).
    pub netbird_version: String,
    /// S4 (design §3.6 / §7 D2): the IPv6 overlay capability switch,
    /// `true` = IPv6 overlay OFF = do NOT advertise
    /// `PeerCapabilityIPv6Overlay` (the omitted-config default).
    ///
    /// It is a SHARED live switch (every `PeerMeta` clone carries the same
    /// `Arc`), so a runtime toggle
    /// ([`crate::connector::ConnectorHandle::set_disable_ipv6`]) reaches the
    /// NEXT Login / Sync first frame / SyncMeta without rebuilding the
    /// session — H1's withdrawal discipline "撤宣告先于新 Sync" needs the
    /// capability read at frame-build time, not a meta snapshot frozen at
    /// connect time.
    pub disable_ipv6: Ipv6CapabilitySwitch,
}

/// S4: the LIVE `disable_ipv6` switch shared by every [`PeerMeta`] clone.
///
/// `true` = IPv6 overlay OFF (no capability declaration, no `address_v6`
/// request, no `-v6` exit rows). [`Default`] is `true`: an omitted config flag
/// is the product default (T0 D2), so a meta built before S4 — or by a test
/// that does not care — stays byte-identical on the wire.
#[derive(Debug, Clone)]
pub struct Ipv6CapabilitySwitch(Arc<AtomicBool>);

impl Default for Ipv6CapabilitySwitch {
    fn default() -> Self {
        // Omitted / never configured = OFF (T0 D2).
        Self(Arc::new(AtomicBool::new(true)))
    }
}

impl Ipv6CapabilitySwitch {
    /// A switch starting in state `disable` (`true` = OFF).
    pub fn new(disable: bool) -> Self {
        Self(Arc::new(AtomicBool::new(disable)))
    }

    /// `true` = advertise nothing (IPv6 overlay OFF).
    pub fn disabled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Flip the live value (the next Login / Sync first frame / SyncMeta reads it).
    pub fn set_disabled(&self, disable: bool) {
        self.0.store(disable, Ordering::Release);
    }
}

impl PartialEq for Ipv6CapabilitySwitch {
    /// Compares the VALUE at read time (the identity of the shared cell is
    /// deliberately not part of `PeerMeta` equality).
    fn eq(&self, other: &Self) -> bool {
        self.disabled() == other.disabled()
    }
}

impl Eq for Ipv6CapabilitySwitch {}

/// Parameters for [`ManagementGrpcClient::login`] — mirrors upstream
/// `GrpcClient::Register(...)` (`shared/management/client/grpc.go`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoginParams {
    /// Pre-authorized setup key (empty for SSO/account logins).
    pub setup_key: String,
    /// SSO JWT token (empty for setup-key registration AND for the plain
    /// reconnect of an already-registered peer, which carries neither field —
    /// upstream grpc.go:650-656).
    pub jwt_token: String,
    pub peer_keys: PeerKeySet,
    pub meta: PeerMeta,
}

/// S1/S2（证书姿态）：从下发的 `repeated Checks` 里取出 certificate-posture
/// 的 **challenge**（nonce + CA PEM）。
///
/// 上游把绑定 peer WG 公钥 + 12h 时间窗的 nonce 挂在
/// `Checks.certificateChallenge` 上（management.proto L771-791），下发点是
/// Login 响应（`server.go:795`）、首个 Sync 响应（`:1035`）与每次推送的
/// update（`peer_update_handler.go:131`），全部 @v0.84.0。S1 只存 nonce；
/// S2 需要 `caCertificates` 才能选链（`shared/management/certposture/chain.go:15-22`），
/// 所以这里连同 CA 一起交出去（S3 才签名/上送）。
///
/// 一次响应可带多个 `Checks`（proto 是 repeated）：取第一个带非空 nonce 的
/// challenge；空 nonce 视同未下发，不覆盖已有的有效 challenge。
pub(crate) fn certificate_challenge(
    checks: &[proto::Checks],
) -> Option<proto::CertificateChallenge> {
    checks
        .iter()
        .filter_map(|check| check.certificate_challenge.as_ref())
        .find(|challenge| !challenge.nonce.is_empty())
        .cloned()
}

/// How the `EncryptedMessage.body` is produced/consumed on `login`.
///
/// Upstream ALWAYS encrypts (`grpc.go:595` `EncryptMessage`); the plaintext
/// variant here is a LOCAL test/debug extension, not an upstream mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LoginBodyMode {
    /// `GetServerKey` → NaCl `crypto_box` seal → `Login`, reply opened with
    /// the same server key. The upstream wire behavior and the default.
    #[default]
    Encrypted,
    /// Raw serialized `LoginRequest` in `EncryptedMessage.body` (N3-2
    /// intermediate contract). **NOT upstream behavior** — debug/test only.
    Plaintext,
}

/// The session-relevant parts of a decoded `LoginResponse`.
#[derive(Debug, Clone, PartialEq)]
pub struct LoginOutcome {
    /// Full decoded response (netbirdConfig / peerConfig / checks included).
    pub response: proto::LoginResponse,
    /// `sessionExpiresAt`, 3-state per management.proto L294-297 @v0.84.0:
    /// `None` = field unset (no info — keep any deadline you had);
    /// `Some(0)` = explicit "expiry disabled"; `Some(t)` = absolute deadline
    /// in unix seconds.
    pub session_deadline_unix: Option<i64>,
    /// The peer's assigned VPN IP (`PeerConfig.address`, L414-416 @v0.84.0), if set.
    pub peer_address: Option<String>,
    /// S1/S2（证书姿态）: the management certificate-posture challenge
    /// (`LoginResponse.Checks.certificateChallenge`, management.proto
    /// L771-791; upstream stamps it on the login reply at `server.go:795`
    /// @v0.84.0). `None` = no challenge in this reply. S1 only stores it;
    /// S2 uses `ca_certificates` to pick chains and `nonce` to sign — the
    /// proof itself is sent by S3, nothing here signs.
    pub certificate_challenge: Option<proto::CertificateChallenge>,
}

// ---------------------------------------------------------------------------
// gRPC status → fixed error classes
// ---------------------------------------------------------------------------

/// Map a tonic/gRPC status onto the six N3-1 error classes. The numeric gRPC
/// code is preserved in `status` (u16), the server message in `message`.
///
/// | gRPC code | class | rationale |
/// | --- | --- | --- |
/// | Unauthenticated, PermissionDenied | `Auth` | credential/authorization rejected (upstream: invalid setup key → PermissionDenied, management.proto L12-14 @v0.84.0) |
/// | InvalidArgument, NotFound, AlreadyExists, FailedPrecondition, OutOfRange, Aborted, Cancelled, Unimplemented | `Request` | the call itself was rejected |
/// | Internal, Unknown, DataLoss, ResourceExhausted | `Server` | server-side failure |
/// | Unavailable | `Network` | transient connectivity (server unreachable) |
/// | DeadlineExceeded | `Timeout` | per-request budget exhausted |
pub fn map_grpc_status(status: Status) -> ManagementError {
    let code = status.code();
    let message = status.message().to_string();
    let num = code as u16;
    match code {
        tonic::Code::Unauthenticated | tonic::Code::PermissionDenied => {
            ManagementError::Auth { status: num, message }
        }
        tonic::Code::InvalidArgument
        | tonic::Code::NotFound
        | tonic::Code::AlreadyExists
        | tonic::Code::FailedPrecondition
        | tonic::Code::OutOfRange
        | tonic::Code::Aborted
        | tonic::Code::Cancelled
        | tonic::Code::Unimplemented => ManagementError::Request { status: num, message },
        tonic::Code::Internal
        | tonic::Code::Unknown
        | tonic::Code::DataLoss
        | tonic::Code::ResourceExhausted => ManagementError::Server { status: num },
        tonic::Code::Unavailable => ManagementError::Network(format!(
            "grpc UNAVAILABLE ({num}): {message}"
        )),
        tonic::Code::DeadlineExceeded => ManagementError::Timeout,
        _ => ManagementError::Server { status: num },
    }
}

/// Numeric gRPC codes the login sequencing branches on (the same numbers
/// [`map_grpc_status`] preserves).
pub const GRPC_INVALID_ARGUMENT: u16 = tonic::Code::InvalidArgument as u16;
pub const GRPC_PERMISSION_DENIED: u16 = tonic::Code::PermissionDenied as u16;
pub const GRPC_UNAUTHENTICATED: u16 = tonic::Code::Unauthenticated as u16;

/// 2026-10-11 A1: upstream `isLoginNeeded` / `isRegistrationNeeded`
/// (`client/internal/auth/auth.go:491-521`) — ONLY `InvalidArgument` and
/// `PermissionDenied` mean "this peer must (re)register / the user must log
/// in". Every other code (including `Unauthenticated`, which upstream keeps
/// retryable) is not that signal. `Unauthenticated` is deliberately NOT here:
/// it is what the server answers to a one-shot JWT that was already consumed
/// (`management/server/auth/session.go` `ErrTokenAlreadyUsed`) or expired, a
/// verdict about the TOKEN, not about the peer record.
pub fn is_login_needed(err: &ManagementError) -> bool {
    matches!(err.status_code(), GRPC_INVALID_ARGUMENT | GRPC_PERMISSION_DENIED)
}

/// 2026-10-12: the login action's SECOND step is upstream's `Register`
/// (`shared/management/client/grpc.go:641-648`) — not a separate RPC but the
/// same `Login` call with a body that carries the setup key and/or the JWT
/// (`GrpcClient.Register` → `c.login(&proto.LoginRequest{SetupKey: …,
/// JwtToken: …})`, grpc.go:641-648 → :585-637). It runs after the key-less
/// `Login` was refused with a login-needed code
/// (`client/internal/auth/auth.go:208-236`: `doMgmLogin` then
/// `if isRegistrationNeeded(err) { registerPeer(setupKey, jwtToken, …) }`).
/// Upstream's `registerPeer` also refuses to register with NEITHER a setup
/// key nor a JWT — locally, with `InvalidArgument`
/// (`auth.go:327-331`) — which [`ManagementGrpcClient::register`] mirrors.
pub const REGISTER_NEEDS_A_CREDENTIAL: &str =
    "invalid setup-key or no sso information provided";

/// Map a tonic transport (connect/handshake/IO) failure onto the fixed
/// classes. TLS verification failures surface here (handshake error).
fn map_transport_error(stage: &'static str, e: tonic::transport::Error) -> ManagementError {
    ManagementError::Network(format!("{stage}: {e}"))
}

// ---------------------------------------------------------------------------
// client
// ---------------------------------------------------------------------------

/// Shared endpoint construction (URL validation + transport/TLS rules) for
/// the dial paths ([`ManagementGrpcClient::connect`],
/// [`ManagementGrpcClient::connect_with_socket_source`] and the signal
/// client, `crate::signal` — N4a reuses this exact crate-internal helper).
/// Mismatch rules are enforced BEFORE any I/O.
pub(crate) fn build_endpoint(
    endpoint: &str,
    transport: &GrpcTransport,
    connect_timeout: core::time::Duration,
) -> Result<Endpoint, ManagementError> {
    let endpoint_url = endpoint.to_string();
    let mut ep = Endpoint::from_shared(endpoint_url.clone())
        .map_err(|e| {
            ManagementError::UnsupportedUrl(format!("{endpoint:?}: bad endpoint uri ({e})"))
        })?
        .connect_timeout(connect_timeout);

    match (transport, endpoint_url.starts_with("https://")) {
        (GrpcTransport::Tls(tls), true) => {
            ep = ep.tls_config(tls.tonic_config()?)
                .map_err(|e| map_transport_error("tls config", e))?;
        }
        (GrpcTransport::Tls(_), false) => {
            return Err(ManagementError::UnsupportedUrl(format!(
                "{endpoint:?}: TLS configured but endpoint is not https://"
            )));
        }
        (GrpcTransport::Plaintext, true) => {
            return Err(ManagementError::UnsupportedUrl(format!(
                "{endpoint:?}: https endpoint requires an injected TLS trust root"
            )));
        }
        (GrpcTransport::Plaintext, false) => {}
    }
    Ok(ep)
}

/// Management gRPC client: a tonic `Channel` + the generated
/// `ManagementService` client stub. Async API: the future NAPI layer owns a
/// tokio runtime (frozen stack) and will wrap these calls.
#[derive(Debug, Clone)]
pub struct ManagementGrpcClient {
    stub: proto::management_service_client::ManagementServiceClient<Channel>,
    /// Device identity keys for the message-body envelope. Upstream injects
    /// the WireGuard private key here (`grpc.go:128 NewClient(...
    /// ourPrivateKey wgtypes.Key ...)` fed from `connect.go:243`).
    envelope_keys: EnvelopeKeyPair,
    /// Per-RPC deadline, enforced client-side (tokio::time::timeout).
    request_timeout: core::time::Duration,
}

impl ManagementGrpcClient {
    /// Connect to `endpoint` (`https://host:port` or `http://host:port`).
    ///
    /// - `envelope_keys` is the device NaCl/WireGuard identity key pair used
    ///   to seal/unseal RPC bodies (see [`crate::envelope`]).
    /// - `https://` requires [`GrpcTransport::Tls`] with an injected trust
    ///   root; `http://` requires [`GrpcTransport::Plaintext`]. Mismatches are
    ///   rejected before any I/O.
    /// - `connect_timeout` bounds connection establishment (incl. TLS
    ///   handshake); `request_timeout` bounds each RPC (enforced by this
    ///   client via `tokio::time::timeout`, mapped to
    ///   [`ManagementError::Timeout`] — NOT via tonic's endpoint timeout
    ///   layer, which surfaces expired deadlines as `Cancelled`).
    pub async fn connect(
        endpoint: &str,
        transport: GrpcTransport,
        connect_timeout: core::time::Duration,
        request_timeout: core::time::Duration,
        envelope_keys: EnvelopeKeyPair,
    ) -> Result<Self, ManagementError> {
        let ep = build_endpoint(endpoint, &transport, connect_timeout)?;
        let channel = ep.connect().await.map_err(|e| {
            // Connect failures include TLS verification failures (the
            // handshake happens during/around connect).
            map_transport_error("connect", e)
        })?;
        Ok(ManagementGrpcClient {
            stub: management_stub(channel),
            envelope_keys,
            request_timeout,
        })
    }

    /// N3-7: connect with the gRPC channel running over a PROTECTED
    /// management socket. The transport is NOT dialed by hyper: every dial
    /// (initial connect AND every re-dial after the pooled connection dies)
    /// takes a fresh pre-protected socket from `sockets` — the per-dial
    /// re-protect semantics of upstream `ControlProtectSocket`
    /// (dialer_init_android.go:4-6, protectsocket_android.go:22-46; the
    /// management retry loop re-dials per reconnect, grpc.go:224-275).
    ///
    /// `connect_addr` (`ip:port`, DNS RESOLVED SHELL-SIDE) is where the
    /// protected socket is connected; the endpoint URL host is still what
    /// TLS uses for SNI and certificate verification — the custom connector
    /// changes only the transport, never the identity check.
    pub async fn connect_with_socket_source(
        endpoint: &str,
        transport: GrpcTransport,
        connect_timeout: core::time::Duration,
        request_timeout: core::time::Duration,
        envelope_keys: EnvelopeKeyPair,
        sockets: std::sync::Arc<dyn crate::mgmtsock::ManagementSocketProvider>,
        connect_addr: std::net::SocketAddr,
    ) -> Result<Self, ManagementError> {
        let ep = build_endpoint(endpoint, &transport, connect_timeout)?;
        let connector =
            crate::mgmtsock::ProtectedSocketConnector::new(sockets, connect_addr);
        let channel = ep.connect_with_connector(connector).await.map_err(|e| {
            // includes the protected-dial failures (no socket / refused)
            map_transport_error("connect(protected mgmt socket)", e)
        })?;
        Ok(ManagementGrpcClient {
            stub: management_stub(channel),
            envelope_keys,
            request_timeout,
        })
    }

    /// Crate-internal clone of the client identity keys — the streaming
    /// session layer (`crate::sync`) opens pushed frames with the same key
    /// pair that sealed its requests.
    #[doc(hidden)]
    pub(crate) fn envelope_keys(&self) -> crate::envelope::EnvelopeKeyPair {
        self.envelope_keys.clone()
    }

    /// `ManagementService/GetServerKey` (management.proto L24, L320-327 @v0.84.0):
    /// the server's base64 WireGuard public key, used as the envelope peer
    /// key. Upstream wraps this with a 5s context (grpc.go:537-549); the
    /// deadline here is the client-wide `request_timeout` (Timeout class),
    /// status failures map through [`map_grpc_status`], and a malformed
    /// `key` string is `ManagementError::Parse`.
    pub async fn get_server_key(&mut self) -> Result<EnvelopePublicKey, ManagementError> {
        let reply = tokio::time::timeout(self.request_timeout, async {
            self.stub
                .get_server_key(tonic::Request::new(proto::Empty {}))
                .await
                .map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)??
        .into_inner();
        EnvelopePublicKey::from_base64(&reply.key)
    }

    /// `ManagementService/GetPKCEAuthorizationFlow` — upstream
    /// `GrpcClient.GetPKCEAuthorizationFlow(sessionExtend bool)`
    /// (grpc.go:744-760): seal
    /// `PKCEAuthorizationFlowRequest{SessionExtend}` and open the sealed
    /// `PKCEAuthorizationFlow`. `session_extend = true` is the SESSION
    /// RENEWAL flow (`client/android/login.go:200-207`
    /// `foregroundGetTokenInfoFlow(…, sessionExtend=true)`): the server then
    /// forces a `prompt=login` config for SSO peers
    /// (`applySessionExtendFlowPolicy`, management/internals/shared/grpc/
    /// server.go:1174-1207) so the IdP cannot answer the extend from an
    /// unrelated signed-in account. `false` is the ordinary login/register
    /// flow (`client/internal/auth/auth.go` GetOAuthFlow).
    ///
    /// The `sessionExtend` parameter is provided natively by the pin
    /// (v0.84.0, [`UPSTREAM_COMMIT`]); `proto/README.md` records the
    /// byte-identical copy and its sha256.
    pub async fn get_pkce_authorization_flow(
        &mut self,
        session_extend: bool,
    ) -> Result<proto::PkceAuthorizationFlow, ManagementError> {
        let server_key = self.get_server_key().await?;
        let request = proto::PkceAuthorizationFlowRequest { session_extend };
        let body = crate::envelope::seal(
            &server_key,
            &self.envelope_keys,
            &request.encode_to_vec(),
        )?;
        let envelope = proto::EncryptedMessage {
            wg_pub_key: self.envelope_keys.public_key_base64(),
            body,
            version: 0,
        };
        let reply = tokio::time::timeout(self.request_timeout, async {
            self.stub
                .get_pkce_authorization_flow(tonic::Request::new(envelope))
                .await
                .map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)??
        .into_inner();
        let plaintext = crate::envelope::open(&server_key, &self.envelope_keys, &reply.body)?;
        proto::PkceAuthorizationFlow::decode(plaintext.as_slice()).map_err(|e| {
            ManagementError::Parse(format!("PKCEAuthorizationFlow decode failed: {e}"))
        })
    }

    /// `ManagementService/Login` with the DEFAULT body mode
    /// ([`LoginBodyMode::Encrypted`] — the upstream wire behavior).
    pub async fn login(&mut self, params: LoginParams) -> Result<LoginOutcome, ManagementError> {
        self.login_with_mode(params, LoginBodyMode::Encrypted).await
    }

    /// `ManagementService/Login` (management.proto L14, L175-186 @v0.84.0) with an
    /// explicit body mode. The encrypted path mirrors upstream
    /// `GrpcClient::login` (grpc.go:585-637): `GetServerKey` → seal body →
    /// send → open reply with the same server key. The peer identity on the
    /// envelope AND in `PeerKeys.wgPubKey` always comes from the injected
    /// key pair (upstream `c.key`; `PeerKeys.wgPubKey` = the BYTES OF THE
    /// base64 STRING, grpc.go:643-647), overriding any caller-set value.
    ///
    /// 2026-10-11 A1: a login with NEITHER a setup key NOR a JWT is legal —
    /// that is the upstream reconnect shape (`GrpcClient::Login`,
    /// grpc.go:650-656: system meta + `PeerKeys` with the WireGuard public
    /// key and NOTHING token-shaped), where a registered peer is identified
    /// by its persistent WireGuard key pair alone. The old both-empty
    /// pre-flight rejection is gone; who may send no credential at all is the
    /// caller's policy (see the account-mode sequence in [`crate::connector`]).
    pub async fn login_with_mode(
        &mut self,
        params: LoginParams,
        mode: LoginBodyMode,
    ) -> Result<LoginOutcome, ManagementError> {
        let mut request = Self::build_login_request(&params);
        // Upstream single source of identity: our own public key, base64
        // string for EncryptedMessage.wgPubKey (grpc.go:608) and the bytes
        // of that string for PeerKeys.wgPubKey (grpc.go:644).
        let wg_pub_key_b64 = self.envelope_keys.public_key_base64();
        if let Some(peer_keys) = request.peer_keys.as_mut() {
            peer_keys.wg_pub_key = wg_pub_key_b64.clone().into_bytes();
        }

        // Fetched ONCE per login and reused for the reply (upstream keeps
        // `serverKey` in scope across send + DecryptMessage, grpc.go:587-631).
        let mut server_key: Option<EnvelopePublicKey> = None;
        let body = match mode {
            LoginBodyMode::Encrypted => {
                let key = self.get_server_key().await?;
                let sealed =
                    crate::envelope::seal(&key, &self.envelope_keys, &request.encode_to_vec())?;
                server_key = Some(key);
                sealed
            }
            LoginBodyMode::Plaintext => request.encode_to_vec(),
        };
        let envelope = proto::EncryptedMessage {
            wg_pub_key: wg_pub_key_b64,
            body,
            version: 0, // upstream Go does not set it on Login either
        };

        let reply = tokio::time::timeout(self.request_timeout, async {
            self.stub
                .login(tonic::Request::new(envelope))
                .await
                .map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)?? // outer: our deadline; inner: mapped status
        .into_inner();

        let response = match mode {
            LoginBodyMode::Encrypted => {
                // open with the SAME server key the request was sealed for
                // (grpc.go:627-631 DecryptMessage(*serverKey, c.key, ...)).
                let key = server_key
                    .expect("encrypted mode fetches the server key before sending");
                let plaintext = crate::envelope::open(&key, &self.envelope_keys, &reply.body)?;
                proto::LoginResponse::decode(plaintext.as_slice())
            }
            LoginBodyMode::Plaintext => proto::LoginResponse::decode(reply.body.as_slice()),
        }
        .map_err(|e| ManagementError::Parse(format!("LoginResponse decode failed: {e}")))?;

        // 3-state sessionExpiresAt (management.proto L294-297 @v0.84.0).
        let session_deadline_unix = response.session_expires_at.as_ref().map(|ts| ts.seconds);
        let peer_address = response
            .peer_config
            .as_ref()
            .map(|cfg| cfg.address.clone())
            .filter(|addr| !addr.is_empty());
        // S1/S2（证书姿态）: the same challenge the Sync stream carries rides
        // the login reply's `Checks` (upstream `stampCertificateChallenges` on
        // the login response, server.go:795 @v0.84.0). The whole challenge
        // (nonce + CA PEM) is kept: S2 needs the CAs to pick a chain.
        let certificate_challenge = certificate_challenge(&response.checks);
        Ok(LoginOutcome {
            response,
            session_deadline_unix,
            peer_address,
            certificate_challenge,
        })
    }

    /// `ManagementService/Register` — upstream `GrpcClient.Register`
    /// (`shared/management/client/grpc.go:641-648`), the same `Login` RPC with
    /// a body carrying `SetupKey` and/or `JwtToken`. Called with the setup key
    /// once the key-less `Login` was refused (upstream `Auth.Login` →
    /// `registerPeer`, `client/internal/auth/auth.go:208-236`, `:336-355`).
    ///
    /// A register with NEITHER credential is refused locally with
    /// `InvalidArgument` before any I/O, exactly like upstream
    /// (`auth.go:327-331`). Everything else is the shared login path.
    pub async fn register(
        &mut self,
        params: LoginParams,
    ) -> Result<LoginOutcome, ManagementError> {
        if params.setup_key.is_empty() && params.jwt_token.is_empty() {
            return Err(ManagementError::Request {
                status: GRPC_INVALID_ARGUMENT,
                message: REGISTER_NEEDS_A_CREDENTIAL.to_string(),
            });
        }
        self.login(params).await
    }

    /// Assemble the wire `LoginRequest` (also used by tests to assert field
    /// mapping without a server).
    pub fn build_login_request(params: &LoginParams) -> proto::LoginRequest {
        proto::LoginRequest {
            setup_key: params.setup_key.clone(),
            jwt_token: params.jwt_token.clone(),
            peer_keys: Some(proto::PeerKeys {
                ssh_pub_key: params.peer_keys.ssh_pub_key.clone(),
                wg_pub_key: params.peer_keys.wg_pub_key.clone(),
                // L2: caller-decided (empty = legacy login; 32 raw bytes =
                // peer-auth enabled with an identity key). NOT base64 here.
                auth_pub_key: params.peer_keys.auth_pub_key.clone(),
            }),
            meta: Some(build_peer_system_meta(&params.meta)),
            dns_labels: Vec::new(),
        }
    }

    /// Open the `Sync` server-streaming RPC — the wire shape of upstream
    /// `connectToSyncStream` (grpc.go:478-495): exactly ONE request frame,
    /// the sealed `SyncRequest{meta}` (`SyncRequest` has only `meta`,
    /// management.proto L126-128 — there is no `msg` field), inside
    /// `EncryptedMessage{wgPubKey: our base64 public key, body}`. The
    /// server key must be fetched fresh (upstream fetches it per attempt,
    /// grpc.go:260) and is what the reply frames are sealed for.
    ///
    /// This only opens the stream (headers + first frame sent); frame
    /// consumption, decoding and reconnect policy live in
    /// [`crate::sync::SyncSession`].
    ///
    /// S3（证书姿态）: `certificate_proofs` is the proof cache of the current
    /// challenge generation (`crate::connector::CertProofCache`). It rides the
    /// first frame of EVERY (re)connect (upstream `attachCertificateProofs` in
    /// the sync info callback, `engine.go:1352-1375`, `:1577` @v0.84.0). An
    /// empty slice keeps the frame byte-identical to before S3.
    pub async fn open_sync_stream(
        &mut self,
        meta: &PeerMeta,
        certificate_proofs: &[proto::CertificateProof],
        server_key: &EnvelopePublicKey,
    ) -> Result<tonic::Streaming<proto::EncryptedMessage>, ManagementError> {
        let request = proto::SyncRequest {
            meta: Some(build_peer_system_meta_with_proofs(
                meta,
                certificate_proofs.to_vec(),
            )),
        };
        let body = crate::envelope::seal(server_key, &self.envelope_keys, &request.encode_to_vec())?;
        let envelope = proto::EncryptedMessage {
            wg_pub_key: self.envelope_keys.public_key_base64(),
            body,
            // upstream does not set version on the sync request either
            // (grpc.go:489 builds EncryptedMessage without Version)
            version: 0,
        };
        let response = tokio::time::timeout(self.request_timeout, async {
            self.stub
                .sync(tonic::Request::new(envelope))
                .await
                .map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)??;
        Ok(response.into_inner())
    }

    /// `ManagementService/SyncMeta` — upstream `GrpcClient.SyncMeta`
    /// (`shared/management/client/grpc.go:803-828` @v0.84.0): fetch the server
    /// key, seal `SyncMetaRequest{meta}` (management.proto L170-173), send it,
    /// and discard the PLAIN `Empty` reply (this RPC returns `Empty`, not an
    /// envelope — `server.go:1250-1276`).
    ///
    /// S3（证书姿态）: `meta.certificate_proofs` carries the cache; management
    /// verifies each proof and stores the PEM chains (`grpc/certposture.go:64-90`).
    /// A failure is the caller's to swallow — the connector only logs it, the
    /// Sync stream is a different RPC.
    pub async fn sync_meta(&mut self, meta: proto::PeerSystemMeta) -> Result<(), ManagementError> {
        let server_key = self.get_server_key().await?;
        let request = proto::SyncMetaRequest { meta: Some(meta) };
        let body = crate::envelope::seal(
            &server_key,
            &self.envelope_keys,
            &request.encode_to_vec(),
        )?;
        let envelope = proto::EncryptedMessage {
            wg_pub_key: self.envelope_keys.public_key_base64(),
            body,
            version: 0,
        };
        let _reply = tokio::time::timeout(self.request_timeout, async {
            self.stub
                .sync_meta(tonic::Request::new(envelope))
                .await
                .map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)??;
        Ok(())
    }

    /// `ManagementService/Logout` — upstream `GrpcClient.Logout`
    /// (grpc.go:848-872): seal `proto.Empty{}` and send it; the reply is a
    /// plain `Empty` (management.proto L50), NOT an `EncryptedMessage`, and
    /// is discarded without opening. One attempt, no retry (unlike login).
    ///
    /// Status failures map through [`map_grpc_status`]; note the daemon
    /// layer upstream additionally treats `NotFound` as success ("peer
    /// already gone", client/server/server.go:1602-1611 +
    /// logoutPeerGone L2754-2761) — this primitive reports it as
    /// [`ManagementError::Request`] and lets the caller decide.
    pub async fn logout(&mut self) -> Result<(), ManagementError> {
        let server_key = self.get_server_key().await?;
        let body = crate::envelope::seal(
            &server_key,
            &self.envelope_keys,
            &proto::Empty {}.encode_to_vec(),
        )?;
        let envelope = proto::EncryptedMessage {
            wg_pub_key: self.envelope_keys.public_key_base64(),
            body,
            version: 0,
        };
        let _reply = tokio::time::timeout(self.request_timeout, async {
            self.stub
                .logout(tonic::Request::new(envelope))
                .await
                .map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)??;
        Ok(())
    }

    /// `ManagementService/ExtendAuthSession` — upstream
    /// `GrpcClient.ExtendAuthSession` (grpc.go:662-699): seal
    /// `ExtendAuthSessionRequest{jwtToken, meta}` (fields 1/2,
    /// management.proto L304-309 @v0.84.0) and open the sealed
    /// `ExtendAuthSessionResponse{sessionExpiresAt}` (L312-318 @v0.84.0). Refreshes
    /// only the SSO session deadline; no network-map sync, no tunnel churn
    /// (grpc.go:658-661 comment, engine_authsession.go:72-107).
    ///
    /// An empty JWT is rejected locally (`Request{0}`) — upstream engine
    /// guards the same way (engine_authsession.go:76-78).
    pub async fn extend_auth_session(
        &mut self,
        meta: &PeerMeta,
        jwt_token: &str,
    ) -> Result<ExtendAuthSessionOutcome, ManagementError> {
        if jwt_token.is_empty() {
            return Err(ManagementError::Request {
                status: 0,
                message: "jwt token is required (empty token cannot refresh a session)".into(),
            });
        }
        let server_key = self.get_server_key().await?;
        let request = proto::ExtendAuthSessionRequest {
            jwt_token: jwt_token.to_string(),
            meta: Some(build_peer_system_meta(meta)),
        };
        let body =
            crate::envelope::seal(&server_key, &self.envelope_keys, &request.encode_to_vec())?;
        let envelope = proto::EncryptedMessage {
            wg_pub_key: self.envelope_keys.public_key_base64(),
            body,
            version: 0,
        };
        let reply = tokio::time::timeout(self.request_timeout, async {
            self.stub
                .extend_auth_session(tonic::Request::new(envelope))
                .await
                .map_err(map_grpc_status)
        })
        .await
        .map_err(|_| ManagementError::Timeout)?? // outer deadline; inner mapped status
        .into_inner();
        // open with the SAME server key the request was sealed for
        // (grpc.go:693-698 DecryptMessage(*serverKey, c.key, ...))
        let plaintext = crate::envelope::open(&server_key, &self.envelope_keys, &reply.body)?;
        let response = proto::ExtendAuthSessionResponse::decode(plaintext.as_slice())
            .map_err(|e| ManagementError::Parse(format!("ExtendAuthSessionResponse decode failed: {e}")))?;
        Ok(ExtendAuthSessionOutcome {
            // same 3-state encoding as LoginResponse.sessionExpiresAt
            session_deadline_unix: response.session_expires_at.map(|ts| ts.seconds),
        })
    }
}

/// New absolute SSO session deadline from
/// [`ManagementGrpcClient::extend_auth_session`].
///
/// `session_deadline_unix` mirrors [`LoginOutcome::session_deadline_unix`]
/// 3-state semantics: `None` = field unset (no info — keep the deadline
/// already anchored), `Some(0)` = explicit "expiry disabled / not SSO",
/// `Some(t)` = absolute deadline in unix seconds
/// (management.proto L312-318 @v0.84.0; decoding at engine_authsession.go:32-66).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtendAuthSessionOutcome {
    pub session_deadline_unix: Option<i64>,
}

/// Human-readable OS display name for `PeerSystemMeta.os` (field 6).
///
/// Upstream splits the two fields: `goOS` stays lowercase
/// (`android`, `windows`) while `OS` is the human-readable form
/// (`Android`, `Windows`). HarmonyOS follows the same convention; any other
/// platform passes through unchanged.
fn human_os_name(os_name: &str) -> String {
    if os_name.eq_ignore_ascii_case("harmonyos") {
        "HarmonyOS".to_string()
    } else {
        os_name.to_string()
    }
}

/// Wire `PeerSystemMeta` from the minimal [`PeerMeta`] — shared by Login,
/// Sync first frame and ExtendAuthSession (upstream `infoToMetaData`,
/// grpc.go:995-1057, fills the full posture-check surface; we send the
/// identity subset and leave `syncMessageVersion = 0` (`Base`,
/// shared/management/grpc/sync_message_versions.go:9-16): we do NOT advertise
/// `PeerCapabilityComponentNetworkMap`, so management keeps sending the legacy
/// full `NetworkMap` this crate consumes — and a components envelope arriving
/// anyway is an explicit error, see `crate::sync`).
///
/// S4 (design §3.6, H1): this is the ONE place the capability list is built,
/// shared by Login, the Sync first frame, ExtendAuthSession and SyncMeta
/// (`build_peer_system_meta_with_proofs` delegates here). With the product
/// switch ON (`disable_ipv6 = false`) it declares
/// `PeerCapabilityIPv6Overlay` (= 2); with the switch OFF (the default) the
/// list stays EMPTY, so the encoded meta is byte-identical to the pre-S4
/// builder (an empty repeated protobuf field writes no bytes).
pub fn build_peer_system_meta(meta: &PeerMeta) -> proto::PeerSystemMeta {
    let capabilities = if meta.disable_ipv6.disabled() {
        Vec::new()
    } else {
        vec![proto::PeerCapability::IPv6Overlay as i32]
    };
    proto::PeerSystemMeta {
        hostname: meta.hostname.clone(),
        go_os: meta.os_name.clone(),
        // `OS` (field 6) is what the management dashboard's Meta.OS shows.
        // Upstream keeps goOS lowercase but sends a human-readable OS name
        // (`android`/`windows` vs `Android`/`Windows`), so mirror goOS and
        // map it to the display form (Login, Sync and Extend all share this
        // conversion).
        os: human_os_name(&meta.os_name),
        os_version: meta.os_version.clone(),
        netbird_version: meta.netbird_version.clone(),
        capabilities,
        ..Default::default()
    }
}

/// [`build_peer_system_meta`] plus the certificate-posture proofs (S3).
///
/// Attached ONLY where upstream attaches them: the Sync first frame
/// (`engine.go:1352-1375`, `:1577` @v0.84.0) and the `SyncMeta` request
/// (`engine_certposture.go:375-390`). Login and ExtendAuthSession keep the
/// proof-free [`build_peer_system_meta`] (upstream Login uses the un-attached
/// `system.GetInfo`, `connect.go:826`). An empty `certificate_proofs` makes the
/// wire bytes identical to a pre-S3 meta.
pub fn build_peer_system_meta_with_proofs(
    meta: &PeerMeta,
    certificate_proofs: Vec<proto::CertificateProof>,
) -> proto::PeerSystemMeta {
    let mut wire = build_peer_system_meta(meta);
    wire.certificate_proofs = certificate_proofs;
    wire
}

// ---------------------------------------------------------------------------
// unit tests: status mapping + LoginRequest field mapping (no I/O)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: tonic::Code, msg: &str) -> Status {
        Status::new(code, msg)
    }

    #[test]
    fn grpc_permission_denied_and_unauthenticated_map_to_auth() {
        let e = map_grpc_status(status(tonic::Code::PermissionDenied, "invalid setup key"));
        assert_eq!(
            e,
            ManagementError::Auth { status: 7, message: "invalid setup key".into() }
        );
        let e = map_grpc_status(status(tonic::Code::Unauthenticated, "bad jwt"));
        assert_eq!(e, ManagementError::Auth { status: 16, message: "bad jwt".into() });
    }

    #[test]
    fn grpc_request_class_codes_map_to_request() {
        for code in [
            tonic::Code::InvalidArgument,
            tonic::Code::NotFound,
            tonic::Code::AlreadyExists,
            tonic::Code::FailedPrecondition,
            tonic::Code::OutOfRange,
            tonic::Code::Aborted,
            tonic::Code::Cancelled,
            tonic::Code::Unimplemented,
        ] {
            let e = map_grpc_status(status(code, "no"));
            assert!(
                matches!(e, ManagementError::Request { .. }),
                "{code:?} should map to Request, got {e:?}"
            );
        }
    }

    #[test]
    fn grpc_server_class_codes_map_to_server() {
        for code in [
            tonic::Code::Internal,
            tonic::Code::Unknown,
            tonic::Code::DataLoss,
            tonic::Code::ResourceExhausted,
        ] {
            let e = map_grpc_status(status(code, "boom"));
            assert!(
                matches!(e, ManagementError::Server { .. }),
                "{code:?} should map to Server, got {e:?}"
            );
        }
    }

    #[test]
    fn grpc_unavailable_is_network_and_deadline_is_timeout() {
        let e = map_grpc_status(status(tonic::Code::Unavailable, "connection refused"));
        assert!(matches!(e, ManagementError::Network(_)), "got {e:?}");
        assert!(matches!(
            map_grpc_status(status(tonic::Code::DeadlineExceeded, "late")),
            ManagementError::Timeout
        ));
    }

    #[test]
    fn login_request_field_mapping_matches_proto() {
        let params = LoginParams {
            setup_key: "SETUP-KEY-1".into(),
            jwt_token: String::new(),
            peer_keys: PeerKeySet {
                wg_pub_key: b"BASE64WGKEY".to_vec(),
                ssh_pub_key: b"SSHPUB".to_vec(),
                auth_pub_key: Vec::new(),
            },
            meta: PeerMeta {
                hostname: "ohos-dev".into(),
                os_name: "harmonyos".into(),
                os_version: "26.0.0".into(),
                netbird_version: "0.1.0".into(),
                disable_ipv6: Default::default(),
            },
        };
        let req = ManagementGrpcClient::build_login_request(&params);
        assert_eq!(req.setup_key, "SETUP-KEY-1");
        assert_eq!(req.jwt_token, "");
        let keys = req.peer_keys.as_ref().expect("peer keys set");
        assert_eq!(keys.wg_pub_key, b"BASE64WGKEY".to_vec());
        assert_eq!(keys.ssh_pub_key, b"SSHPUB".to_vec());
        assert!(keys.auth_pub_key.is_empty(), "authPubKey stays absent when not set");
        let meta = req.meta.as_ref().expect("meta set");
        assert_eq!(meta.hostname, "ohos-dev");
        assert_eq!(meta.go_os, "harmonyos");
        // Field 6 (`OS`) is what the management dashboard displays; goOS
        // stays lowercase while `OS` carries the human-readable name (see
        // build_peer_system_meta / human_os_name).
        assert_eq!(meta.os, "HarmonyOS");
        assert_eq!(meta.os_version, "26.0.0");
        assert_eq!(meta.netbird_version, "0.1.0");
        assert!(
            meta.certificate_proofs.is_empty(),
            "Login never attaches certificate proofs (upstream connect.go:826 uses the un-attached GetInfo)"
        );
        assert!(req.dns_labels.is_empty());

        // round-trip through the wire encoding used for EncryptedMessage.body
        let bytes = req.encode_to_vec();
        let decoded = proto::LoginRequest::decode(bytes.as_slice()).unwrap();
        assert_eq!(decoded.setup_key, "SETUP-KEY-1");
    }

    // L2: `PeerKeys.authPubKey` 是公钥的 **32 字节原始字节**（management 侧才
    // base64，peer_auth.go:25）；不设置时保持空（legacy）。
    #[test]
    fn login_request_carries_raw_auth_pub_key() {
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let pubkey = key.public_key();
        assert_eq!(pubkey.len(), crate::peer_auth::AUTH_PUB_KEY_LEN);
        let params = LoginParams {
            peer_keys: PeerKeySet {
                auth_pub_key: pubkey.to_vec(),
                ..Default::default()
            },
            ..Default::default()
        };
        let req = ManagementGrpcClient::build_login_request(&params);
        let keys = req.peer_keys.as_ref().expect("peer keys set");
        assert_eq!(keys.auth_pub_key.len(), 32, "32 raw bytes, not base64");
        assert_eq!(keys.auth_pub_key, pubkey.to_vec());
        assert_eq!(keys.auth_pub_key, key.public_key().to_vec());

        // switch OFF path: no key set on the request
        let off = ManagementGrpcClient::build_login_request(&LoginParams::default());
        assert!(off.peer_keys.expect("peer keys set").auth_pub_key.is_empty());
    }

    /// S3（证书姿态）: the Sync first frame and the `SyncMeta` request carry the
    /// cached proofs; the plain identity builder (Login / ExtendAuthSession)
    /// stays proof-free, so those requests are byte-identical to before S3.
    #[test]
    fn peer_system_meta_proof_variant_attaches_only_when_asked() {
        let meta = PeerMeta {
            hostname: "ohos-dev".into(),
            os_name: "harmonyos".into(),
            os_version: "26.0.0".into(),
            netbird_version: "0.1.0".into(),
            disable_ipv6: Default::default(),
        };
        let proofs = vec![proto::CertificateProof {
            nonce: vec![0x5a; 40],
            chain: vec![b"leaf-der".to_vec()],
            sig_alg: "ed25519".into(),
            signature: vec![1, 2, 3],
        }];

        let with = build_peer_system_meta_with_proofs(&meta, proofs.clone());
        assert_eq!(with.hostname, "ohos-dev");
        assert_eq!(with.certificate_proofs, proofs);

        let plain = build_peer_system_meta(&meta);
        assert!(
            plain.certificate_proofs.is_empty(),
            "the identity builder never attaches proofs"
        );
        // Protobuf encoding of an empty repeated field is byte-identical to a
        // meta built before S3 — the no-cache path stays unchanged on the wire.
        assert_eq!(plain.encode_to_vec(), build_peer_system_meta(&meta).encode_to_vec());
    }

    #[test]
    fn human_os_name_maps_only_harmonyos() {
        assert_eq!(human_os_name("harmonyos"), "HarmonyOS");
        assert_eq!(human_os_name("HarmonyOS"), "HarmonyOS");
        // every other platform keeps its reported value verbatim
        assert_eq!(human_os_name("android"), "android");
        assert_eq!(human_os_name("windows"), "windows");
    }

    /// S4 (design §3.6, H1): the ONE capability builder serves all four meta
    /// paths — Login (`build_login_request`), the Sync first frame
    /// (`open_sync_stream` → `build_peer_system_meta_with_proofs`),
    /// ExtendAuthSession (`build_peer_system_meta`) and SyncMeta (the proof
    /// variant, used by `GrpcCertProofSender`). OFF (the omitted-config
    /// default) leaves the capability list EMPTY and the wire bytes identical
    /// to HEAD; ON declares `PeerCapabilityIPv6Overlay` (= 2) and NOTHING else.
    #[test]
    fn ipv6_overlay_capability_is_advertised_only_when_the_switch_is_on() {
        let want = vec![proto::PeerCapability::IPv6Overlay as i32];
        assert_eq!(want, vec![2], "the proto enum value is pinned at 2");

        // OFF = omitted config = today's default: no capability at all.
        let closed = PeerMeta {
            hostname: "ohos-dev".into(),
            os_name: "harmonyos".into(),
            os_version: "26.0.0".into(),
            netbird_version: "0.1.0".into(),
            disable_ipv6: Default::default(),
        };
        let plain = build_peer_system_meta(&closed);
        assert!(plain.capabilities.is_empty(), "OFF ⇒ capabilities stay EMPTY");
        assert_eq!(plain.sync_message_version, 0, "H1: Base version never changes");
        // Byte-identical to the pre-S4 builder: an EMPTY repeated field writes
        // no bytes, so this literal (capabilities omitted) encodes identically.
        let head_shape = proto::PeerSystemMeta {
            hostname: "ohos-dev".into(),
            go_os: "harmonyos".into(),
            os: "HarmonyOS".into(),
            os_version: "26.0.0".into(),
            netbird_version: "0.1.0".into(),
            ..Default::default()
        };
        assert_eq!(plain.encode_to_vec(), head_shape.encode_to_vec());
        // Sync / SyncMeta (proof variant): same EMPTY list when OFF.
        assert!(build_peer_system_meta_with_proofs(&closed, Vec::new())
            .capabilities
            .is_empty());

        // ON = explicit `disable_ipv6=false`: exactly one capability, on EVERY
        // builder the four paths use.
        let opened = PeerMeta {
            disable_ipv6: Ipv6CapabilitySwitch::new(false),
            ..closed.clone()
        };
        assert_eq!(build_peer_system_meta(&opened).capabilities, want);
        assert_eq!(
            build_peer_system_meta_with_proofs(&opened, Vec::new()).capabilities,
            want,
            "Sync first frame / SyncMeta"
        );
        let login = ManagementGrpcClient::build_login_request(&LoginParams {
            meta: opened.clone(),
            ..Default::default()
        });
        assert_eq!(
            login.meta.expect("login meta").capabilities,
            want,
            "Login"
        );
        assert_eq!(build_peer_system_meta(&opened).sync_message_version, 0);

        // The switch is LIVE and shared by every clone (the runtime toggle's
        // next frame must read the new value without rebuilding the meta).
        opened.disable_ipv6.set_disabled(true);
        assert!(build_peer_system_meta(&opened).capabilities.is_empty());
        opened.disable_ipv6.set_disabled(false);
        assert_eq!(build_peer_system_meta(&opened).capabilities, want);
    }

    #[test]
    fn pkce_authorization_flow_decodes_public_provider_config() {
        let flow = proto::PkceAuthorizationFlow {
            provider_config: Some(proto::ProviderConfig {
                client_id: "netbird-cli".into(),
                device_auth_endpoint: "https://idp.example/device".into(),
                token_endpoint: "https://idp.example/token".into(),
                authorization_endpoint: "https://idp.example/authorize".into(),
                use_id_token: false,
                ..Default::default()
            }),
        };

        let decoded = proto::PkceAuthorizationFlow::decode(flow.encode_to_vec().as_slice())
            .expect("PKCE authorization flow decodes");
        let provider = decoded.provider_config.expect("provider config set");
        assert_eq!(provider.client_id, "netbird-cli");
        assert_eq!(provider.device_auth_endpoint, "https://idp.example/device");
        assert_eq!(provider.token_endpoint, "https://idp.example/token");
        assert_eq!(provider.authorization_endpoint, "https://idp.example/authorize");
        assert!(!provider.use_id_token);
    }

    #[test]
    fn tls_config_requires_injected_roots() {
        let err = GrpcTlsConfig::new(Vec::new()).tonic_config().unwrap_err();
        assert!(
            matches!(err, ManagementError::Request { status: 0, .. }),
            "got {err:?}"
        );
        let ok = GrpcTlsConfig::new(vec![b"-----BEGIN CERTIFICATE-----\n".to_vec()])
            .tonic_config();
        assert!(ok.is_ok(), "PEM root accepted: {ok:?}");
    }
}
