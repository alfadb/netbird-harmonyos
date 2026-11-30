// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! L5 peer-auth END-TO-END TRUTH TABLE (spec `spec-peer-auth.md` §L5 / §7).
//!
//! The REAL connector (the NAPI `connector_start_json` path, i.e. the exact
//! production wiring: management login → `Sync` → signal link → relay client)
//! is driven against three in-process fakes:
//!
//! * a minimal management gRPC server carrying `NetbirdConfig`
//!   (`signal`, `relay`, `authToken`), which CAPTURES every `LoginRequest`
//!   (so `PeerKeys.authPubKey` is assertable on the wire);
//! * the shared signal mock (`tests/signal_mock`) with its 4-metadata
//!   observer and `require_peer_auth` mode;
//! * the real relay test server (`relay_testserver`) with
//!   `PeerAuthVerifier` + `issue_bound_token`.
//!
//! One table, six rows — each row is one connector lifecycle (stop between
//! rows):
//!
//! | # | client switch | server posture | expectation |
//! |---|---|---|---|
//! | 1 | off | legacy | all legacy: Login without authPubKey, zero signal metadata, relay v1 |
//! | 2 | on | server not configured (legacy relay token, signal optional) | no error, legacy path, diagnostic says "peer_auth enabled but server issued legacy credentials" |
//! | 3 | on | optional (authToken issued, signal/relay verifiable) | Login authPubKey, 4 signal metadata, relay v2 handshake |
//! | 4 | off | required | diagnosable failure: signal Auth{16}, relay closed ("peer-auth rejected"), management login still succeeds |
//! | 5 | on | bound → same-URL refreshed token | legacy→bound FORM change reconnects the relay exactly once (T0 blocker D); a same-form refresh only `update_credential`s (no reconnect); signal proof refresh does NOT re-register (upstream `auth.go:update`, `grpc.go:195-211`) |
//! | 6 | on | bound → authToken withdrawn (legacy pair returns) | bound→legacy FORM change reconnects the relay exactly once (back to v1); signal re-registers once (withdrawal) |
//!
//! Row 5 deliberately deviates from a naive "signal re-registers on a token
//! refresh": upstream reconnects ONLY when a token APPEARS or is WITHDRAWN
//! (`shared/signal/client/auth.go:update` returns `had != now`, and
//! `grpc.go:UpdateAuthToken` returns early otherwise); a same-presence content
//! replacement only invalidates the cached proof. The table pins that.
//!
//! Determinism: bounded predicate waits (no sleep-as-positive-assertion);
//! negative assertions are bounded windows. All keys/tokens are fabricated
//! test material; no token or key bytes are ever printed.

mod signal_mock;

use core::time::Duration;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use std::os::fd::FromRawFd;

use base64::Engine as _;
use prost::Message as _;
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status};

use netbird_core::connector::{
    connector_resource_status_json, connector_signal_socket_feed_json,
    connector_start_with_socket_json, connector_status_json, connector_stop_json,
};
use netbird_core::envelope::{self, EnvelopeKeyPair, EnvelopePublicKey};
use netbird_core::grpc::proto::management_service_server::{
    ManagementService, ManagementServiceServer,
};
use netbird_core::grpc::proto::{
    Empty, EncryptedMessage, HostConfig, LoginRequest, LoginResponse, NetbirdConfig, PeerConfig,
    RelayConfig, ServerKeyResponse, SyncRequest, SyncResponse,
};
use netbird_core::mgmtsock::mgmt_socket_open;
use netbird_core::peer_auth::PeerAuthKey;
use netbird_core::relay::MSG_AUTH;
use netbird_core::relay_testserver::{
    issue_bound_token, peer_auth_key_id, PeerAuthVerifier, RelayTestServer, TestServerConfig,
};
use netbird_core::socket_supply;

use signal_mock::{spawn_signal_mock, SeenPeerAuth, SignalMock};

const FUSE: Duration = Duration::from_secs(30);
const NEGATIVE_WINDOW: Duration = Duration::from_millis(400);
/// Fabricated Management peer-auth signing seed (the fake relay/verifier and
/// `issue_bound_token` share it; nothing here is a real credential).
const MGMT_SEED: [u8; 32] = [42u8; 32];
/// Fabricated client WireGuard seed (the connector's `private_key`).
const CLIENT_SEED: u8 = 7;

// ---------------------------------------------------------------------------
// bounded waits (no sleep-as-positive-assertion)
// ---------------------------------------------------------------------------

async fn wait_for(what: &str, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + FUSE;
    while !pred() {
        assert!(Instant::now() <= deadline, "deadline waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn assert_stays_false(what: &str, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + NEGATIVE_WINDOW;
    while Instant::now() <= deadline {
        assert!(!pred(), "{what} became true inside the negative window");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------------------
// minimal management gRPC mock (GetServerKey + Login + Sync + Logout)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MiniMgmt {
    keys: EnvelopeKeyPair,
    login_response: Arc<Mutex<Option<LoginResponse>>>,
    /// Scripted sync frames sent on the FIRST sync stream.
    sync_script: Arc<Mutex<Vec<SyncResponse>>>,
    live: Arc<Mutex<Option<(EnvelopePublicKey, tokio::sync::mpsc::Sender<Result<EncryptedMessage, Status>>)>>>,
    /// L5: `PeerKeys.authPubKey` of EVERY Login RPC seen (raw wire bytes).
    login_auth_pub_keys: Arc<Mutex<Vec<Vec<u8>>>>,
    login_attempts: Arc<Mutex<usize>>,
}

impl Default for MiniMgmt {
    fn default() -> Self {
        MiniMgmt {
            keys: EnvelopeKeyPair::generate().expect("server envelope keys"),
            login_response: Arc::new(Mutex::new(None)),
            sync_script: Arc::new(Mutex::new(Vec::new())),
            live: Arc::new(Mutex::new(None)),
            login_auth_pub_keys: Arc::new(Mutex::new(Vec::new())),
            login_attempts: Arc::new(Mutex::new(0)),
        }
    }
}

impl MiniMgmt {
    fn new() -> Self {
        MiniMgmt {
            keys: EnvelopeKeyPair::generate().expect("server envelope keys"),
            ..Default::default()
        }
    }

    fn set_login_response(&self, response: LoginResponse) {
        *self.login_response.lock().expect("login response") = Some(response);
    }

    fn script(&self, updates: Vec<SyncResponse>) {
        *self.sync_script.lock().expect("sync script") = updates;
    }

    fn push(&self, response: SyncResponse) {
        let guard = self.live.lock().expect("live sync");
        let Some((client_pk, tx)) = guard.as_ref() else {
            panic!("no live sync stream: the connector is not connected");
        };
        let sealed = envelope::seal(client_pk, &self.keys, &response.encode_to_vec())
            .expect("seal pushed sync frame");
        tx.try_send(Ok(EncryptedMessage {
            wg_pub_key: client_pk.to_base64(),
            body: sealed,
            version: 0,
        }))
        .expect("push into the live sync stream");
    }

    fn auth_pub_keys(&self) -> Vec<Vec<u8>> {
        self.login_auth_pub_keys.lock().expect("login auth pub keys").clone()
    }

    fn logins(&self) -> usize {
        *self.login_attempts.lock().expect("login attempts")
    }
}

fn decrypt_body(server: &EnvelopeKeyPair, env: &EncryptedMessage) -> Result<Vec<u8>, Status> {
    let client_pk = EnvelopePublicKey::from_base64(&env.wg_pub_key)
        .map_err(|_| Status::invalid_argument("envelope wgPubKey is not a NaCl key"))?;
    envelope::open(&client_pk, server, &env.body)
        .map_err(|_| Status::internal("cannot decrypt request body"))
}

#[tonic::async_trait]
impl ManagementService for MiniMgmt {
    async fn get_server_key(
        &self,
        _request: Request<Empty>,
    ) -> Result<Response<ServerKeyResponse>, Status> {
        Ok(Response::new(ServerKeyResponse {
            key: self.keys.public_key_base64(),
            expires_at: None,
            version: 0,
        }))
    }

    async fn login(
        &self,
        request: Request<EncryptedMessage>,
    ) -> Result<Response<EncryptedMessage>, Status> {
        let env = request.into_inner();
        let plaintext = decrypt_body(&self.keys, &env)?;
        let login = LoginRequest::decode(plaintext.as_slice())
            .map_err(|e| Status::invalid_argument(format!("body is not LoginRequest: {e}")))?;
        *self.login_attempts.lock().expect("login attempts") += 1;
        self.login_auth_pub_keys.lock().expect("login auth pub keys").push(
            login
                .peer_keys
                .as_ref()
                .map(|keys| keys.auth_pub_key.clone())
                .unwrap_or_default(),
        );
        let response = self
            .login_response
            .lock()
            .expect("login response")
            .clone()
            .expect("login response scripted");
        let client_pk = EnvelopePublicKey::from_base64(&env.wg_pub_key).expect("client pk");
        let sealed = envelope::seal(&client_pk, &self.keys, &response.encode_to_vec())
            .expect("seal login reply");
        Ok(Response::new(EncryptedMessage {
            wg_pub_key: env.wg_pub_key,
            body: sealed,
            version: 0,
        }))
    }

    async fn sync(
        &self,
        request: Request<EncryptedMessage>,
    ) -> Result<Response<tonic::codegen::BoxStream<EncryptedMessage>>, Status> {
        let env = request.into_inner();
        let plaintext = decrypt_body(&self.keys, &env)?;
        SyncRequest::decode(plaintext.as_slice())
            .map_err(|_| Status::invalid_argument("first frame is not SyncRequest"))?;
        let client_pk = EnvelopePublicKey::from_base64(&env.wg_pub_key).expect("client pk");
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<EncryptedMessage, Status>>(16);
        let scripted: Vec<SyncResponse> =
            std::mem::take(&mut *self.sync_script.lock().expect("sync script"));
        for update in scripted {
            let sealed = envelope::seal(&client_pk, &self.keys, &update.encode_to_vec())
                .expect("seal scripted sync frame");
            tx.send(Ok(EncryptedMessage {
                wg_pub_key: env.wg_pub_key.clone(),
                body: sealed,
                version: 0,
            }))
            .await
            .expect("receiver alive while scripting");
        }
        *self.live.lock().expect("live sync") = Some((client_pk, tx));
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx))))
    }

    async fn logout(&self, request: Request<EncryptedMessage>) -> Result<Response<Empty>, Status> {
        let env = request.into_inner();
        let _ = decrypt_body(&self.keys, &env)?;
        Ok(Response::new(Empty {}))
    }
}

async fn spawn_mock(mgmt: MiniMgmt) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind management mock");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(ManagementServiceServer::new(mgmt))
            .serve_with_incoming(TcpListenerStream::new(listener))
            .await
            .expect("management mock serve");
    });
    addr
}

// ---------------------------------------------------------------------------
// fabricated wire material
// ---------------------------------------------------------------------------

fn private_key_b64() -> String {
    base64::engine::general_purpose::STANDARD.encode([CLIENT_SEED; 32])
}

fn wg_pub_bytes() -> [u8; 32] {
    EnvelopeKeyPair::from_secret_bytes(&[CLIENT_SEED; 32]).public_key_bytes()
}

fn management_pub(seed: &[u8; 32]) -> [u8; 32] {
    use ring::signature::KeyPair as _;
    let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(seed)
        .expect("32-byte seed is an Ed25519 key");
    pair.public_key().as_ref().try_into().expect("32-byte Ed25519 public key")
}

fn legacy_token() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    (now + 3_600).to_string()
}

const LEGACY_SIG_B64: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";

fn legacy_relay(url: &str) -> RelayConfig {
    RelayConfig {
        urls: vec![url.to_string()],
        token_payload: legacy_token(),
        token_signature: LEGACY_SIG_B64.to_string(),
    }
}

fn bound_relay(url: &str) -> RelayConfig {
    RelayConfig { urls: vec![url.to_string()], token_payload: String::new(), token_signature: String::new() }
}

fn relay_url(addr: std::net::SocketAddr) -> String {
    format!("rel://127.0.0.1:{}", addr.port())
}

fn signal_config(addr: std::net::SocketAddr) -> HostConfig {
    HostConfig { uri: format!("http://{addr}"), protocol: 0 }
}

fn netbird_config(
    signal: std::net::SocketAddr,
    relay: Option<RelayConfig>,
    auth_token: Vec<u8>,
) -> NetbirdConfig {
    NetbirdConfig {
        stuns: Vec::new(),
        turns: Vec::new(),
        signal: Some(signal_config(signal)),
        relay,
        flow: None,
        metrics: None,
        auth_token,
    }
}

fn login_response(netbird: NetbirdConfig) -> LoginResponse {
    LoginResponse {
        netbird_config: Some(netbird),
        peer_config: Some(PeerConfig { address: "10.64.0.9".into(), ..Default::default() }),
        checks: Vec::new(),
        session_expires_at: None,
    }
}

fn sync_response(serial: u64, netbird: NetbirdConfig) -> SyncResponse {
    SyncResponse {
        netbird_config: Some(netbird),
        network_map: Some(netbird_core::grpc::proto::NetworkMap {
            serial,
            peer_config: Some(PeerConfig { address: "10.64.0.9".into(), ..Default::default() }),
            remote_peers: Vec::new(),
            remote_peers_is_empty: true,
            routes: Vec::new(),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn connector_config(
    mgmt: std::net::SocketAddr,
    peer_auth_enabled: bool,
    key_pem: Option<&str>,
) -> String {
    let key_field = key_pem
        .map(|pem| {
            format!(
                ",\"peer_auth_key\":\"{}\"",
                netbird_core::util::json_escape(pem)
            )
        })
        .unwrap_or_default();
    format!(
        "{{\"management_url\":\"http://{mgmt}\",\"private_key\":\"{}\",\
          \"hostname\":\"peer-auth-l5\",\"allow_unprotected_management\":true,\
          \"relay_enabled\":true,\"peer_auth_enabled\":{peer_auth_enabled}{key_field}}}",
        private_key_b64()
    )
}

fn peer_auth_key() -> (PeerAuthKey, String) {
    let key = PeerAuthKey::generate().expect("peer auth key");
    let pem = key.to_pkcs8_pem();
    (key, pem)
}

/// The shell's protected-socket responder: answer every `SocketSupply`
/// request with a fresh bound-but-unconnected TCP socket (`mgmt_socket_open`),
/// exactly the shell contract (`socket_supply` reply). The relay's protected
/// dialer and every reconnect draw from here.
fn spawn_supply_responder(
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while !stop.load(Ordering::Acquire) {
            let poll = socket_supply::poll_json();
            if let Some(id) = poll_field(&poll, "id").filter(|id| !id.is_empty()) {
                let fd = parse_fd(&mgmt_socket_open());
                let reply = socket_supply::reply_json(&id, fd, "protected");
                assert!(reply.contains("\"ok\":true"), "supply reply failed: {reply}");
                // the shell closes its original after handing the dup over
                drop(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) });
            } else {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    })
}

fn poll_field(poll: &str, field: &str) -> Option<String> {
    let marker = format!("\"{field}\":\"");
    let start = poll.find(&marker)? + marker.len();
    let end = poll[start..].find('"')? + start;
    Some(poll[start..end].to_string())
}

/// Start the REAL production connector path over a protected management
/// socket (`connector_start_with_socket_json`) so the relay's protected
/// dialer and the signal link use the same supply a device shell feeds.
/// Returns the supply responder's stop flag.
fn start_connector(config: &str, mgmt: std::net::SocketAddr) -> Arc<std::sync::atomic::AtomicBool> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _responder = spawn_supply_responder(stop.clone());
    let fd = parse_fd(&mgmt_socket_open());
    let started = connector_start_with_socket_json(
        fd,
        config,
        "{\"setup_key\":\"SETUP-KEY-L5\"}",
        &format!("{{\"connect_addr\":\"{mgmt}\"}}"),
    );
    assert!(started.contains("\"started\":true"), "{started}");
    stop
}

// ---------------------------------------------------------------------------
// document readers (section-scoped, field-by-name)
// ---------------------------------------------------------------------------

/// The body of one top-level `"section":{...}` object (brace-matched, so a
/// nested object such as `signal.last_error` is not truncated).
fn section_body<'a>(doc: &'a str, section: &str) -> Option<&'a str> {
    let marker = format!("\"{section}\":{{");
    let start = doc.find(&marker)? + marker.len();
    let mut depth = 1usize;
    for (offset, byte) in doc[start..].bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&doc[start..start + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

fn section_field(doc: &str, section: &str, field: &str) -> Option<String> {
    let body = section_body(doc, section)?;
    let field_marker = format!("\"{field}\":");
    let field_start = body.find(&field_marker)? + field_marker.len();
    let rest = &body[field_start..];
    let value_end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(rest[..value_end].trim().trim_matches('"').to_string())
}

fn relay_state() -> String {
    section_field(&connector_status_json(), "relay", "state").expect("relay section")
}

fn signal_registered() -> bool {
    section_field(&connector_status_json(), "signal", "registered").as_deref() == Some("true")
}

fn signal_last_error() -> Option<String> {
    let doc = connector_status_json();
    let body = section_body(&doc, "signal")?;
    let marker = "\"class\":\"";
    let start = body.find(marker)? + marker.len();
    let end = body[start..].find('"')? + start;
    Some(body[start..end].to_string())
}

fn diagnostics(field: &str) -> Option<String> {
    section_field(&connector_resource_status_json(), "peer_auth", field)
}

fn metadata_count(seen: &SeenPeerAuth) -> usize {
    [
        seen.token.is_some(),
        seen.timestamp.is_some(),
        seen.hostname.is_some(),
        seen.signature.is_some(),
    ]
    .iter()
    .filter(|present| **present)
    .count()
}

/// Feed `count` bound-but-unconnected TCP sockets plus the signal address
/// (the shell's `connector_signal_socket_feed` contract).
fn feed_signal(addr: std::net::SocketAddr, count: usize) {
    let json = format!("{{\"connect_addr\":\"{addr}\"}}");
    for _ in 0..count {
        let open = mgmt_socket_open();
        let fd = parse_fd(&open);
        assert!(fd >= 0, "protected socket open failed: {open}");
        let reply = connector_signal_socket_feed_json(fd, &json);
        assert!(reply.contains("\"ok\":true"), "signal feed failed: {reply}");
    }
}

fn parse_fd(open: &str) -> i32 {
    let i = open.find("\"fd\":").expect("fd key") + "\"fd\":".len();
    let rest = &open[i..];
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].parse().expect("fd number")
}

fn v2_verifier(hostnames: Vec<&str>) -> PeerAuthVerifier {
    let management = management_pub(&MGMT_SEED);
    let mut management_keys = std::collections::HashMap::new();
    management_keys.insert(peer_auth_key_id(&management), management);
    PeerAuthVerifier {
        management_keys,
        hostnames: hostnames.into_iter().map(str::to_string).collect(),
        required: false,
        check_time: false,
        now_unix: None,
    }
}

/// The fabricated bound token for THIS client's WG key + `auth_pub`.
fn bound_token(auth_pub: [u8; 32]) -> Vec<u8> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    issue_bound_token(&MGMT_SEED, now + 3_600, &wg_pub_bytes(), &auth_pub)
}

/// Run one connector lifecycle and stop it afterwards (cleanup even on panic
/// would need a guard; the rows stop explicitly at the end).
async fn stop_connector() {
    let stopped = connector_stop_json();
    assert!(stopped.contains("\"already_stopped\":false"), "{stopped}");
}

// ---------------------------------------------------------------------------
// row 1 — switch OFF + legacy server ⇒ everything legacy
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn peer_auth_truth_table_end_to_end() {
    row1_off_legacy().await;
    row2_on_server_not_configured().await;
    row3_on_optional_server().await;
    row4_off_required_server().await;
    row5_and_6_token_refresh_and_withdrawal().await;
}

async fn row1_off_legacy() {
    let signal = SignalMock::default();
    let (signal_addr, _) = spawn_signal_mock(signal.clone()).await;
    let relay = RelayTestServer::start(TestServerConfig::default())
        .await
        .expect("relay server");
    let netbird = netbird_config(signal_addr, Some(legacy_relay(&relay_url(relay.addr()))), Vec::new());

    let mgmt = MiniMgmt::new();
    mgmt.set_login_response(login_response(netbird.clone()));
    mgmt.script(vec![sync_response(1, netbird)]);
    let mgmt_addr = spawn_mock(mgmt.clone()).await;

    let responder = start_connector(&connector_config(mgmt_addr, false, None), mgmt_addr);
    feed_signal(signal_addr, 8);

    wait_for("signal registration (row 1)", || !signal.peer_auth_seen().is_empty()).await;
    wait_for("relay ready (row 1)", || relay_state() == "ready").await;
    wait_for("management login (row 1)", || mgmt.logins() >= 1).await;

    // ① legacy login: no authPubKey on ANY Login attempt.
    for key in mgmt.auth_pub_keys() {
        assert!(key.is_empty(), "switch off must not send authPubKey");
    }
    // ① signal: zero metadata.
    for seen in signal.peer_auth_seen() {
        assert_eq!(metadata_count(&seen), 0, "legacy signal has no metadata: {seen:?}");
        assert!(seen.token.is_none());
    }
    wait_for("signal registered (row 1)", signal_registered).await;
    // ① relay: v1 accepted, no v2 handshake.
    let stats = relay.stats();
    assert_eq!(stats.frames_rx(MSG_AUTH), 1, "exactly one v1 Auth frame");
    assert_eq!(stats.v2_auth_ok, 0, "no v2 handshake expected");
    assert_eq!(stats.v2_auth_rejected, 0);
    assert_eq!(stats.last_peer_auth_error, None);
    // ① diagnostics: switch off, no key, no bound token, legacy protocol.
    assert_eq!(diagnostics("enabled").as_deref(), Some("false"));
    assert_eq!(diagnostics("has_key").as_deref(), Some("false"));
    assert_eq!(diagnostics("bound_token_present").as_deref(), Some("false"));
    assert_eq!(diagnostics("relay_protocol").as_deref(), Some("v1"));
    responder.store(true, Ordering::Release);
    stop_connector().await;
}

// ---------------------------------------------------------------------------
// row 2 — switch ON + server not configured ⇒ legacy path, explicit log
// ---------------------------------------------------------------------------

async fn row2_on_server_not_configured() {
    let signal = SignalMock::default();
    let (signal_addr, _) = spawn_signal_mock(signal.clone()).await;
    let relay = RelayTestServer::start(TestServerConfig::default())
        .await
        .expect("relay server");
    let netbird = netbird_config(signal_addr, Some(legacy_relay(&relay_url(relay.addr()))), Vec::new());

    let mgmt = MiniMgmt::new();
    mgmt.set_login_response(login_response(netbird.clone()));
    mgmt.script(vec![sync_response(1, netbird)]);
    let mgmt_addr = spawn_mock(mgmt.clone()).await;

    let (key, pem) = peer_auth_key();
    let responder = start_connector(&connector_config(mgmt_addr, true, Some(&pem)), mgmt_addr);
    feed_signal(signal_addr, 8);

    wait_for("relay ready (row 2)", || relay_state() == "ready").await;
    wait_for("management login (row 2)", || mgmt.logins() >= 1).await;

    // The client DID report its key (switch on) …
    let keys = mgmt.auth_pub_keys();
    assert_eq!(keys.len(), 1, "one Login attempt");
    assert_eq!(keys[0], key.public_key().to_vec());
    // … but the server issued legacy credentials: no metadata, v1 relay,
    // legacy token consumed, no error.
    for seen in signal.peer_auth_seen() {
        assert_eq!(metadata_count(&seen), 0, "no authToken ⇒ no signal metadata");
    }
    let stats = relay.stats();
    assert_eq!(stats.v2_auth_ok, 0);
    assert_eq!(stats.last_peer_auth_error, None);
    assert_eq!(diagnostics("enabled").as_deref(), Some("true"));
    assert_eq!(diagnostics("has_key").as_deref(), Some("true"));
    assert_eq!(diagnostics("bound_token_present").as_deref(), Some("false"));
    assert_eq!(diagnostics("relay_protocol").as_deref(), Some("v1"));
    // The diagnostic text is a pinned constant (`PEER_AUTH_LEGACY_SERVER_DIAG`,
    // asserted in the lib unit test) — the state above is its observable half.
    assert_eq!(relay_state(), "ready");
    responder.store(true, Ordering::Release);
    stop_connector().await;
}

// ---------------------------------------------------------------------------
// row 3 — switch ON + optional server ⇒ authPubKey + 4 metadata + relay v2
// ---------------------------------------------------------------------------

async fn row3_on_optional_server() {
    let signal = SignalMock::default();
    signal.require_peer_auth.store(true, Ordering::SeqCst);
    let (signal_addr, _) = spawn_signal_mock(signal.clone()).await;
    let relay = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["127.0.0.1"])),
        ..Default::default()
    })
    .await
    .expect("relay server");

    let (key, pem) = peer_auth_key();
    let token = bound_token(key.public_key());
    *signal.peer_auth_pubkey.lock().expect("peer auth pubkey") = Some(key.public_key());
    let netbird = netbird_config(
        signal_addr,
        Some(bound_relay(&relay_url(relay.addr()))),
        token.clone(),
    );

    let mgmt = MiniMgmt::new();
    mgmt.set_login_response(login_response(netbird.clone()));
    mgmt.script(vec![sync_response(1, netbird)]);
    let mgmt_addr = spawn_mock(mgmt.clone()).await;

    let responder = start_connector(&connector_config(mgmt_addr, true, Some(&pem)), mgmt_addr);
    feed_signal(signal_addr, 8);

    wait_for("signal registration (row 3)", || !signal.peer_auth_seen().is_empty()).await;
    wait_for("relay ready (row 3)", || relay_state() == "ready").await;
    wait_for("v2 relay handshake (row 3)", || relay.stats().v2_auth_ok == 1).await;

    let keys = mgmt.auth_pub_keys();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0], key.public_key().to_vec(), "32 raw authPubKey bytes");
    let seen = signal.peer_auth_seen();
    assert_eq!(metadata_count(&seen[0]), 4, "signal carries all four metadata");
    assert_eq!(seen[0].token.as_deref(), Some(token.as_slice()));
    let stats = relay.stats();
    assert_eq!(stats.v2_auth_ok, 1, "bound-token relay handshake verified");
    assert_eq!(stats.v2_auth_rejected, 0);
    assert_eq!(stats.last_peer_auth_error, None);
    wait_for("signal registered (row 3)", signal_registered).await;
    assert_eq!(diagnostics("enabled").as_deref(), Some("true"));
    assert_eq!(diagnostics("has_key").as_deref(), Some("true"));
    assert_eq!(diagnostics("bound_token_present").as_deref(), Some("true"));
    assert_eq!(diagnostics("relay_protocol").as_deref(), Some("v2"));
    responder.store(true, Ordering::Release);
    stop_connector().await;
}

// ---------------------------------------------------------------------------
// row 4 — switch OFF + REQUIRED server ⇒ diagnosable failure, login succeeds
// ---------------------------------------------------------------------------

async fn row4_off_required_server() {
    let signal = SignalMock::default();
    signal.require_peer_auth.store(true, Ordering::SeqCst);
    let (signal_addr, _) = spawn_signal_mock(signal.clone()).await;
    let relay = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(PeerAuthVerifier { required: true, ..Default::default() }),
        ..Default::default()
    })
    .await
    .expect("relay server");
    let netbird = netbird_config(signal_addr, Some(legacy_relay(&relay_url(relay.addr()))), Vec::new());

    let mgmt = MiniMgmt::new();
    mgmt.set_login_response(login_response(netbird.clone()));
    mgmt.script(vec![sync_response(1, netbird)]);
    let mgmt_addr = spawn_mock(mgmt.clone()).await;

    let responder = start_connector(&connector_config(mgmt_addr, false, None), mgmt_addr);
    feed_signal(signal_addr, 8);

    // Management login STILL succeeds (the flag day only costs signal/relay).
    wait_for("management login (row 4)", || mgmt.logins() >= 1).await;
    // Signal: legacy registration refused with Unauthenticated(16).
    wait_for("signal refusal (row 4)", || !signal.peer_auth_seen().is_empty()).await;
    for seen in signal.peer_auth_seen() {
        assert_eq!(metadata_count(&seen), 0);
    }
    wait_for("signal Auth class surfaced (row 4)", || {
        signal_last_error().as_deref() == Some("auth")
    })
    .await;
    // Relay: legacy Auth refused by `--peer-auth-required` (silent close).
    wait_for("relay peer-auth-required (row 4)", || {
        relay.stats().last_peer_auth_error == Some("peer-auth-required")
    })
    .await;
    let stats = relay.stats();
    assert!(stats.auth_rejected >= 1);
    assert_eq!(stats.v2_auth_ok, 0);
    assert_ne!(relay_state(), "ready", "a required relay never accepts a legacy client");
    // The diagnostic text ("relay: peer-auth rejected" / "signal: server
    // requires peer authentication") is pinned as constants in the lib unit
    // tests; the observable halves are the refusal class above.
    assert_eq!(diagnostics("enabled").as_deref(), Some("false"));
    assert_eq!(diagnostics("relay_protocol").as_deref(), Some("v1"));
    assert!(mgmt.logins() >= 1);
    responder.store(true, Ordering::Release);
    stop_connector().await;
}

// ---------------------------------------------------------------------------
// row 5 + 6 — credential FORM change reconnects once, same-form refresh does not
// ---------------------------------------------------------------------------

async fn row5_and_6_token_refresh_and_withdrawal() {
    let signal = SignalMock::default();
    let (signal_addr, _) = spawn_signal_mock(signal.clone()).await;
    let relay = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["127.0.0.1"])),
        ..Default::default()
    })
    .await
    .expect("relay server");
    let url = relay_url(relay.addr());

    let (key, pem) = peer_auth_key();
    *signal.peer_auth_pubkey.lock().expect("peer auth pubkey") = Some(key.public_key());
    let token1 = bound_token(key.public_key());
    let token2 = {
        // Same URL, refreshed token: a NEW expiry makes the content differ
        // (Management pushes a fresh token every 3/4 TTL).
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0);
        issue_bound_token(&MGMT_SEED, now + 7_200, &wg_pub_bytes(), &key.public_key())
    };

    // Start LEGACY (no authToken) so the appearance/withdrawal transitions are
    // observable; the relay server's verifier is optional (required=false).
    let start_netbird = netbird_config(signal_addr, Some(legacy_relay(&url)), Vec::new());
    let mgmt = MiniMgmt::new();
    mgmt.set_login_response(login_response(start_netbird.clone()));
    mgmt.script(vec![sync_response(1, start_netbird)]);
    let mgmt_addr = spawn_mock(mgmt.clone()).await;

    let responder = start_connector(&connector_config(mgmt_addr, true, Some(&pem)), mgmt_addr);
    feed_signal(signal_addr, 16);

    wait_for("initial legacy signal registration", || !signal.peer_auth_seen().is_empty()).await;
    wait_for("initial legacy relay ready", || relay_state() == "ready").await;
    assert_eq!(metadata_count(&signal.peer_auth_seen()[0]), 0);
    let connections_before = relay.stats().connections_accepted;

    // A required signal server from now on: only the bound credential passes.
    signal.require_peer_auth.store(true, Ordering::SeqCst);

    // ---- ⑤ token APPEARS (first bound token) ⇒ one re-register -----------
    mgmt.push(sync_response(2, netbird_config(signal_addr, Some(bound_relay(&url)), token1.clone())));
    wait_for("bound credential applied (v2)", || diagnostics("relay_protocol").as_deref() == Some("v2")).await;
    wait_for("v2 relay handshake after the form change (row 5)", || {
        relay.stats().v2_auth_ok == 1
    })
    .await;
    wait_for("signal re-registered with the token", || {
        signal.peer_auth_seen().len() == 2
    })
    .await;
    assert_eq!(metadata_count(&signal.peer_auth_seen()[1]), 4);
    assert_eq!(
        signal.peer_auth_seen()[1].token.as_deref(),
        Some(token1.as_slice())
    );
    let connections_after_appearance = relay.stats().connections_accepted;
    assert_eq!(
        connections_after_appearance,
        connections_before + 1,
        "a same-URL credential FORM change (legacy→bound) reconnects the relay exactly once"
    );
    assert_eq!(relay_state(), "ready");

    // ---- ⑤ token REFRESH (same presence, new content) --------------------
    // Upstream `auth.go:update` returns `had != now` = false: the cached proof
    // is invalidated, the stream is NOT re-registered. The relay credential is
    // replaced in place (`update_credential`, no reconnect).
    mgmt.push(sync_response(3, netbird_config(signal_addr, Some(bound_relay(&url)), token2)));
    assert_stays_false("signal re-registration on a same-presence refresh", || {
        signal.peer_auth_seen().len() > 2
    })
    .await;
    assert_eq!(
        relay.stats().connections_accepted,
        connections_after_appearance,
        "a refreshed token must NOT reconnect the relay"
    );
    assert_eq!(relay_state(), "ready");
    assert_eq!(diagnostics("relay_protocol").as_deref(), Some("v2"));

    // ---- ⑥ token WITHDRAWN (legacy pair returns) ⇒ relay back to v1 ------
    mgmt.push(sync_response(4, netbird_config(signal_addr, Some(legacy_relay(&url)), Vec::new())));
    wait_for("relay back to legacy (v1)", || {
        diagnostics("relay_protocol").as_deref() == Some("v1")
            && diagnostics("bound_token_present").as_deref() == Some("false")
            && relay_state() == "ready"
    })
    .await;
    wait_for("signal re-registered on withdrawal", || signal.peer_auth_seen().len() == 3).await;
    assert_eq!(
        metadata_count(&signal.peer_auth_seen()[2]),
        0,
        "withdrawn token ⇒ legacy metadata"
    );
    assert_eq!(
        relay.stats().connections_accepted,
        connections_after_appearance + 1,
        "a withdrawn token (bound→legacy FORM change) reconnects the relay exactly once"
    );
    assert_eq!(relay_state(), "ready");
    responder.store(true, Ordering::Release);
    stop_connector().await;
}
