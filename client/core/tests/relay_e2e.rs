// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! N13-B relay end-to-end tests: the REAL client stack
//! ([`netbird_core::relay`] codec + [`netbird_core::ws`] handshake/framing)
//! driven over real loopback TCP against the in-process fake relay server
//! (`netbird_core::relay_testserver`, server-side semantics per
//! `docs/relay-client-spec-20260914.md` §1/§2/§3/§4/§5/§8).
//!
//! Determinism discipline: no sleeps as assertions — every wait is a
//! `tokio::time::timeout` fuse around an expected event; the single negative
//! assertion (no `PeersOnline` for an offline peer, spec §4.1 blocking-wait)
//! asserts absence over a bounded window. All token/peer values are
//! fabricated; no token content is ever printed.

use std::time::Duration;

// Host-process link stubs (repo convention, cf. tests/ice_session_codec.rs):
// libace_napi.z.so / libhilog_ndk.z.so do not exist on the host. No-ops for
// the linker only; never called by these tests.
mod host_link_stubs {
    #[no_mangle]
    pub extern "C" fn napi_module_register(_mod_: *mut core::ffi::c_void) {}

    #[no_mangle]
    pub extern "C" fn napi_create_function(
        _env: *mut core::ffi::c_void,
        _utf8name: *const u8,
        _length: usize,
        _cb: *const u8,
        _data: *mut core::ffi::c_void,
        _result: *mut *mut core::ffi::c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_set_named_property(
        _env: *mut core::ffi::c_void,
        _name: *const core::ffi::c_char,
        _value: *mut core::ffi::c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_create_string_utf8(
        _env: *mut core::ffi::c_void,
        _str_: *const u8,
        _len: usize,
        _result: *mut *mut core::ffi::c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_cb_info(
        _env: *mut core::ffi::c_void,
        _cbinfo: *mut core::ffi::c_void,
        _argc: *mut usize,
        _argv: *mut *mut core::ffi::c_void,
        _data: *mut *mut core::ffi::c_void,
        _result: *mut core::ffi::c_void,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_value_string_utf8(
        _env: *mut core::ffi::c_void,
        _value: *mut core::ffi::c_void,
        _buf: *mut u8,
        _bufsize: usize,
        _result: *mut usize,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_value_int32(
        _env: *mut core::ffi::c_void,
        _value: *mut core::ffi::c_void,
        _result: *mut i32,
    ) -> i32 {
        0
    }

    #[no_mangle]
    pub extern "C" fn napi_get_value_bool(
        _env: *mut core::ffi::c_void,
        _value: *mut core::ffi::c_void,
        _result: *mut bool,
    ) -> i32 {
        0
    }
}

use netbird_core::relay::{
    encode_proof_extension, AuthToken, BoundAuthToken, Frame, PeerId, ProtocolVersion, RelayProof,
    MAX_MESSAGE_SIZE, MSG_AUTH, MSG_CLOSE, MSG_HEALTH_CHECK, MSG_SUBSCRIBE_PEER_STATE, MSG_TRANSPORT,
};
use netbird_core::relay_testserver::{
    issue_bound_token, peer_auth_key_id, HandshakeBehavior, PeerAuthVerifier, RelayTestServer,
    TestServerConfig, DEFAULT_INSTANCE_URL,
};
use netbird_core::ws::{client_handshake, random_sec_websocket_key, WsClient, WsError, WsMessage};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Fuse for every wait on an event that MUST happen. HANG GUARD, not a
/// latency assertion: these events take microseconds over loopback and the
/// fuse only bounds a stuck scheduler/peer. Generous (60s) so a fully loaded
/// parallel `cargo test` run never trips it spuriously.
const FUSE: Duration = Duration::from_secs(60);

// Fabricated (NOT secret) token parts — same shape as the relay.rs fixtures:
// 32×0xA5 signature, ASCII Unix-seconds payload.
const SIG_B64: &str = "paWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaU=";

fn token() -> AuthToken {
    AuthToken::from_management("1770000000", SIG_B64).expect("fabricated token is valid")
}

/// Distinct fabricated peer id per tag (36 raw bytes `"sha-"||sha256`).
fn peer(tag: u8) -> PeerId {
    PeerId::from_wg_pubkey_string(&format!(
        "e2e-fake-wg-pubkey-{tag:02}-AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRo="
    ))
}

async fn start_default() -> RelayTestServer {
    RelayTestServer::start(TestServerConfig::default())
        .await
        .expect("bind 127.0.0.1:0")
}

async fn connect_client(addr: std::net::SocketAddr) -> WsClient<TcpStream> {
    let tcp = TcpStream::connect(addr).await.expect("tcp connect");
    let key = random_sec_websocket_key().expect("urandom key");
    client_handshake(tcp, &addr.to_string(), "/relay", &key)
        .await
        .expect("ws handshake must get 101")
}

async fn send_frame(client: &mut WsClient<TcpStream>, frame: Frame) {
    let bytes = frame.encode().expect("frame encodes");
    client.write_binary(&bytes).await.expect("write_binary");
}

/// Read the next message through the real client WS layer (timeout-fused).
async fn expect_ws_message(client: &mut WsClient<TcpStream>) -> WsMessage {
    match timeout(FUSE, client.read_message()).await {
        Err(_) => panic!("timed out waiting for a ws message"),
        Ok(Err(e)) => panic!("ws error while waiting for a message: {e:?}"),
        Ok(Ok(msg)) => msg,
    }
}

/// Typed-error variant of [`expect_ws_message`] for failure-path tests.
async fn expect_ws_error(client: &mut WsClient<TcpStream>) -> WsError {
    match timeout(FUSE, client.read_message()).await {
        Err(_) => panic!("timed out: connection neither errored nor answered"),
        Ok(Err(e)) => e,
        Ok(Ok(msg)) => panic!("expected a typed ws error, got message {msg:?}"),
    }
}

/// Read the next relay frame (one WS binary message == one frame, §2.6).
async fn expect_frame(client: &mut WsClient<TcpStream>) -> Frame {
    match expect_ws_message(client).await {
        WsMessage::Binary(bytes) => Frame::decode(&bytes).expect("valid relay frame"),
        other => panic!("expected a relay frame, got {other:?}"),
    }
}

/// Full OpenConn-equivalent: send Auth, expect the AuthResponse with the
/// configured instance URL.
async fn auth_ok(client: &mut WsClient<TcpStream>, id: &PeerId, want_url: &str) {
    send_frame(client, Frame::Auth { peer_id: id.clone(), token: token() }).await;
    match expect_frame(client).await {
        Frame::AuthResponse { instance_url } => assert_eq!(instance_url, want_url),
        other => panic!("expected AuthResponse, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 1. handshake success
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn handshake_success_records_key_and_authenticates() {
    let server = start_default().await;
    let key = random_sec_websocket_key().unwrap();
    let tcp = TcpStream::connect(server.addr()).await.unwrap();
    let mut client = client_handshake(tcp, &server.addr().to_string(), "/relay", &key)
        .await
        .expect("101 handshake");
    // The 101 only comes after the server captured and echoed our key, so
    // these stats are settled (no race).
    let stats = server.stats();
    assert_eq!(stats.handshake_keys, vec![key], "server must see the exact key");
    assert_eq!(stats.connections_accepted, 1);
    assert_eq!(stats.handshake_failures, 0);
    // And the connection is fully usable: real Auth → AuthResponse roundtrip.
    auth_ok(&mut client, &peer(1), DEFAULT_INSTANCE_URL).await;
}

// ---------------------------------------------------------------------------
// 2. handshake failures — typed, no fallback
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn handshake_failures_are_typed_without_fallback() {
    let cases = [
        (HandshakeBehavior::HttpStatus(404), "non-101 status"),
        (HandshakeBehavior::OmitUpgrade, "missing Upgrade header"),
        (HandshakeBehavior::NegotiateExtension, "extension negotiation"),
    ];
    for (mode, what) in cases {
        let config =
            TestServerConfig { handshake: mode.clone(), ..TestServerConfig::default() };
        let server = RelayTestServer::start(config).await.unwrap();
        let tcp = TcpStream::connect(server.addr()).await.unwrap();
        let key = random_sec_websocket_key().unwrap();
        let err = client_handshake(tcp, &server.addr().to_string(), "/relay", &key)
            .await
            .expect_err(&format!("{what}: handshake must fail typed"));
        match &mode {
            HandshakeBehavior::HttpStatus(code) => assert!(
                matches!(err, WsError::HandshakeStatus(c) if c == *code),
                "{what}: want HandshakeStatus({code}), got {err:?}"
            ),
            HandshakeBehavior::OmitUpgrade => assert!(
                matches!(err, WsError::HandshakeHeader("upgrade")),
                "{what}: want HandshakeHeader(upgrade), got {err:?}"
            ),
            HandshakeBehavior::NegotiateExtension => assert!(
                matches!(err, WsError::ExtensionNegotiated),
                "{what}: want ExtensionNegotiated, got {err:?}"
            ),
            HandshakeBehavior::Normal => unreachable!("not a failure case"),
        }
        assert_eq!(server.stats().handshake_failures, 1, "{what}");
        server.shutdown().await;
    }
}

// ---------------------------------------------------------------------------
// 3. Auth success
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn auth_success_returns_configured_instance_url() {
    let config = TestServerConfig {
        instance_url: "rels://e2e-fake.example:12345".to_string(),
        ..TestServerConfig::default()
    };
    let server = RelayTestServer::start(config).await.unwrap();
    let mut client = connect_client(server.addr()).await;
    auth_ok(&mut client, &peer(1), "rels://e2e-fake.example:12345").await;
    let stats = server.stats();
    assert_eq!(stats.frames_rx(MSG_AUTH), 1);
    assert_eq!(stats.auth_rejected, 0);
}

// ---------------------------------------------------------------------------
// 4. Auth rejection — silent close (spec §3.4), typed client error
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn auth_rejection_is_silent_close_with_typed_error() {
    let config = TestServerConfig { reject_auth: true, ..TestServerConfig::default() };
    let server = RelayTestServer::start(config).await.unwrap();
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, Frame::Auth { peer_id: peer(1), token: token() }).await;
    // No AuthResponse exists on this path — the server just closes, so the
    // client's read ends in a typed error (EOF from the graceful FIN).
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "want typed EOF, got {err:?}");
    let stats = server.stats();
    assert_eq!(stats.auth_rejected, 1);
    assert_eq!(stats.frames_rx(MSG_AUTH), 1);
}

// ---------------------------------------------------------------------------
// 5. offline peer: subscribe must NOT produce PeersOnline (§4.1)
// ---------------------------------------------------------------------------
//
// NOTE on the negative assertion: `WsClient::read_message` is not
// cancellation-safe (a cancelled `fill_buffer` leaves the internal buffer
// sized/padded), so this test never cancels a read mid-flight. Absence is
// instead proven by FIFO order on the single relay connection: the server
// has ONE reader and ONE FIFO writer channel, so any PeersOnline produced in
// response to the Subscribe would have to arrive BEFORE the HealthCheck echo
// that follows it, and before the close that terminates the stream.

#[tokio::test(flavor = "multi_thread")]
async fn subscribing_offline_peer_stays_silent() {
    let server = start_default().await;
    let mut client = connect_client(server.addr()).await;
    auth_ok(&mut client, &peer(1), DEFAULT_INSTANCE_URL).await;
    send_frame(&mut client, Frame::SubscribePeerState { peer_ids: vec![peer(2)] }).await;
    // Probe the FIFO: if the server had answered the Subscribe with
    // PeersOnline, that frame — not HealthCheck — would arrive here.
    send_frame(&mut client, Frame::HealthCheck).await;
    assert_eq!(
        expect_frame(&mut client).await,
        Frame::HealthCheck,
        "HealthCheck echo must be the FIRST frame after the subscribe (no PeersOnline)"
    );
    // Terminate the stream from the server side and confirm nothing else
    // (still no PeersOnline) was ever queued behind the echo.
    assert!(server.close_connection(&peer(1), 1000, "done"));
    assert_eq!(
        expect_ws_message(&mut client).await,
        WsMessage::Closed(Some((1000, "done".to_string()))),
        "stream must end with the close, never a late PeersOnline"
    );
    assert_eq!(server.stats().frames_rx(MSG_SUBSCRIBE_PEER_STATE), 1);
}

// ---------------------------------------------------------------------------
// 6. PeersOnline delivered when the subscribed peer comes online
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn peers_online_delivered_when_subscribed_peer_authenticates() {
    let server = start_default().await;
    let mut subscriber = connect_client(server.addr()).await;
    auth_ok(&mut subscriber, &peer(2), DEFAULT_INSTANCE_URL).await;
    // peer(1) is offline: subscribe must stay silent (§4.1). The HealthCheck
    // probe proves ordering — any wrongly-sent PeersOnline would precede it.
    send_frame(&mut subscriber, Frame::SubscribePeerState { peer_ids: vec![peer(1)] }).await;
    send_frame(&mut subscriber, Frame::HealthCheck).await;
    assert_eq!(expect_frame(&mut subscriber).await, Frame::HealthCheck);

    // peer(1) comes online → the blocked subscriber is answered.
    let mut target = connect_client(server.addr()).await;
    auth_ok(&mut target, &peer(1), DEFAULT_INSTANCE_URL).await;
    let frame = expect_frame(&mut subscriber).await;
    assert_eq!(frame, Frame::PeersOnline { peer_ids: vec![peer(1)] }, "exact peer list");
}

// ---------------------------------------------------------------------------
// 7. Transport bidirectional forwarding with sender-id rewrite (§4.2)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn transport_forwards_bidirectionally_and_rewrites_sender() {
    let server = start_default().await;
    let mut a = connect_client(server.addr()).await;
    let mut b = connect_client(server.addr()).await;
    auth_ok(&mut a, &peer(1), DEFAULT_INSTANCE_URL).await;
    auth_ok(&mut b, &peer(2), DEFAULT_INSTANCE_URL).await;
    server.wait_connections(2, FUSE).await.expect("both accepted");

    // OpenConn shape (§4.1): A subscribes to online B → immediate PeersOnline.
    send_frame(&mut a, Frame::SubscribePeerState { peer_ids: vec![peer(2)] }).await;
    assert_eq!(expect_frame(&mut a).await, Frame::PeersOnline { peer_ids: vec![peer(2)] });

    let a_to_b: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
    let b_to_a: Vec<u8> = (0..257u32).map(|i| (i % 253) as u8).collect();

    send_frame(&mut a, Frame::Transport { peer_id: peer(2), payload: a_to_b.clone() }).await;
    match expect_frame(&mut b).await {
        Frame::Transport { peer_id, payload } => {
            assert_eq!(peer_id, peer(1), "§4.2: receiver sees the SENDER id, not dst");
            assert_eq!(payload, a_to_b, "payload must arrive byte-exact");
        }
        other => panic!("expected Transport, got {other:?}"),
    }

    send_frame(&mut b, Frame::Transport { peer_id: peer(1), payload: b_to_a.clone() }).await;
    match expect_frame(&mut a).await {
        Frame::Transport { peer_id, payload } => {
            assert_eq!(peer_id, peer(2), "§4.2: reverse direction rewrites too");
            assert_eq!(payload, b_to_a, "payload must arrive byte-exact");
        }
        other => panic!("expected Transport, got {other:?}"),
    }

    let stats = server.stats();
    assert_eq!(stats.frames_rx(MSG_TRANSPORT), 2);
    assert_eq!(
        stats.transport_bytes_forwarded,
        (a_to_b.len() + b_to_a.len()) as u64,
        "forwarded bytes must equal both directions' payload totals"
    );
    assert_eq!(stats.transports_dropped_offline, 0);
}

// ---------------------------------------------------------------------------
// 8. Transport to an offline peer: silent drop + count, connection alive
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn transport_to_offline_peer_dropped_and_counted() {
    let server = start_default().await;
    let mut client = connect_client(server.addr()).await;
    auth_ok(&mut client, &peer(1), DEFAULT_INSTANCE_URL).await;
    send_frame(&mut client, Frame::Transport {
        peer_id: peer(9),
        payload: b"into the void".to_vec(),
    })
    .await;
    // No error frame exists in the protocol (§4.2): prove the connection is
    // still fully usable with a HealthCheck roundtrip.
    send_frame(&mut client, Frame::HealthCheck).await;
    assert_eq!(expect_frame(&mut client).await, Frame::HealthCheck);
    let stats = server.stats();
    assert_eq!(stats.transports_dropped_offline, 1, "drop must be counted");
    assert_eq!(stats.transport_bytes_forwarded, 0);
    assert_eq!(stats.frames_rx(MSG_TRANSPORT), 1);
}

// ---------------------------------------------------------------------------
// 9. HealthCheck: exact 01 05 bytes, echo + server-initiated
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn healthcheck_roundtrip_exact_bytes_and_server_initiated() {
    // (1) client-initiated: echo is exactly the 2 bytes [01 05] (§5).
    let server = start_default().await;
    let mut client = connect_client(server.addr()).await;
    auth_ok(&mut client, &peer(1), DEFAULT_INSTANCE_URL).await;
    send_frame(&mut client, Frame::HealthCheck).await;
    match expect_ws_message(&mut client).await {
        WsMessage::Binary(bytes) => {
            assert_eq!(bytes, vec![0x01, 0x05], "echo must be exactly 01 05");
        }
        other => panic!("expected binary healthcheck echo, got {other:?}"),
    }
    server.shutdown().await;

    // (2) server-initiated (configurable cadence, §5 sender side): the client
    // receives [01 05] unprompted and its reply echoes back.
    let config = TestServerConfig {
        server_healthcheck_interval: Some(Duration::from_millis(50)),
        ..TestServerConfig::default()
    };
    let server = RelayTestServer::start(config).await.unwrap();
    let mut client = connect_client(server.addr()).await;
    auth_ok(&mut client, &peer(2), DEFAULT_INSTANCE_URL).await;
    match expect_ws_message(&mut client).await {
        WsMessage::Binary(bytes) => assert_eq!(bytes, vec![0x01, 0x05], "server-initiated"),
        other => panic!("expected server-initiated healthcheck, got {other:?}"),
    }
    send_frame(&mut client, Frame::HealthCheck).await;
    match expect_ws_message(&mut client).await {
        WsMessage::Binary(bytes) => assert_eq!(bytes, vec![0x01, 0x05], "echo of our reply"),
        other => panic!("expected healthcheck echo, got {other:?}"),
    }
    let stats = server.stats();
    assert!(stats.server_healthchecks_sent >= 1, "server initiated at least one");
    assert_eq!(stats.frames_rx(MSG_HEALTH_CHECK), 1, "client reply was received");
}

// ---------------------------------------------------------------------------
// 10. oversized frame: typed hard rejection on both sides
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn oversized_frame_rejected_typed_on_both_sides() {
    let server = start_default().await;
    let mut client = connect_client(server.addr()).await;
    auth_ok(&mut client, &peer(1), DEFAULT_INSTANCE_URL).await;

    // Send side: hard rejection before anything reaches the wire (increment-A
    // decision: oversized = hard error, not silent truncation).
    let oversized = vec![0u8; MAX_MESSAGE_SIZE + 1];
    let err = client.write_binary(&oversized).await.unwrap_err();
    assert!(
        matches!(err, WsError::MessageTooLarge(MAX_MESSAGE_SIZE)),
        "send side: want MessageTooLarge(8820), got {err:?}"
    );
    // The connection was never touched: still fully usable.
    send_frame(&mut client, Frame::HealthCheck).await;
    assert_eq!(expect_frame(&mut client).await, Frame::HealthCheck);
    assert_eq!(
        server.stats().frames_rx(MSG_HEALTH_CHECK),
        1,
        "oversized frame never reached the wire"
    );

    // Receive side: the server pushes an oversized raw WS binary message.
    assert!(server.send_ws_binary_to(&peer(1), vec![0xAB; MAX_MESSAGE_SIZE + 1]));
    let err = expect_ws_error(&mut client).await;
    assert!(
        matches!(err, WsError::MessageTooLarge(MAX_MESSAGE_SIZE)),
        "receive side: want MessageTooLarge(8820), got {err:?}"
    );
}

// ---------------------------------------------------------------------------
// 11. mid-session server disconnect → typed error, no panic
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn server_disconnect_mid_session_is_typed_error() {
    let server = start_default().await;
    let mut client = connect_client(server.addr()).await;
    auth_ok(&mut client, &peer(3), DEFAULT_INSTANCE_URL).await;
    send_frame(&mut client, Frame::HealthCheck).await;
    assert_eq!(expect_frame(&mut client).await, Frame::HealthCheck);

    assert!(server.drop_connection(&peer(3)), "connection must be tracked");
    let err = expect_ws_error(&mut client).await;
    assert!(
        matches!(err, WsError::Eof | WsError::Io(_)),
        "want typed EOF/IO, got {err:?}"
    );
    assert_eq!(server.stats().connections_accepted, 1);
}

// ---------------------------------------------------------------------------
// 12. close semantics: WS close both directions + relay Close frame
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn close_semantics_ws_close_both_directions_and_relay_close() {
    let server = start_default().await;

    // (a) server-initiated WS close: the client surfaces Closed(code, reason)
    // and further writes are rejected.
    let mut closed_by_server = connect_client(server.addr()).await;
    auth_ok(&mut closed_by_server, &peer(1), DEFAULT_INSTANCE_URL).await;
    assert!(server.close_connection(&peer(1), 1000, "server closing"));
    assert_eq!(
        expect_ws_message(&mut closed_by_server).await,
        WsMessage::Closed(Some((1000, "server closing".to_string()))),
        "client must receive the close code and reason"
    );
    assert!(
        matches!(closed_by_server.write_binary(b"late").await, Err(WsError::AlreadyClosed)),
        "write after close must be rejected typed"
    );

    // (b) client-initiated WS close: the server echoes the close handshake.
    let mut closes_itself = connect_client(server.addr()).await;
    auth_ok(&mut closes_itself, &peer(2), DEFAULT_INSTANCE_URL).await;
    closes_itself.write_close(Some(1000), "bye").await.unwrap();
    assert_eq!(
        expect_ws_message(&mut closes_itself).await,
        WsMessage::Closed(Some((1000, String::new()))),
        "server must echo the close code (reason dropped per RFC 6455 §5.5.1)"
    );

    // (c) relay-level Close (01 04): echoed byte-exact, then the server ends
    // the TCP stream (§4.2).
    let mut relay_close = connect_client(server.addr()).await;
    auth_ok(&mut relay_close, &peer(3), DEFAULT_INSTANCE_URL).await;
    send_frame(&mut relay_close, Frame::Close).await;
    match expect_ws_message(&mut relay_close).await {
        WsMessage::Binary(bytes) => assert_eq!(bytes, vec![0x01, 0x04], "relay Close echo"),
        other => panic!("expected relay Close echo, got {other:?}"),
    }
    let err = expect_ws_error(&mut relay_close).await;
    assert!(matches!(err, WsError::Eof), "server must end the stream: {err:?}");
    assert_eq!(server.stats().frames_rx(MSG_CLOSE), 1);
}

// ---------------------------------------------------------------------------
// 12. protocol v2: bound token + proof envelope (peer-auth L4)
// ---------------------------------------------------------------------------

/// Management signing seed (fabricated) the v2 fixtures are issued with.
const V2_MGMT_SEED: [u8; 32] = [5u8; 32];
/// Fixed verifier/proof time: the token lifetime and the proof timestamp both
/// bracket it, so the handshake is deterministic without a wall clock.
const V2_NOW: u64 = 1_800_000_000;
const V2_EXPIRY: u64 = 1_800_000_000 + 3_600;
/// WireGuard public key bound into the v2 token; the peer id is derived from
/// its base64 string exactly as the server re-derives it.
const V2_WG_PUB: [u8; 32] = [9u8; 32];

fn v2_management_pub(seed: &[u8; 32]) -> [u8; 32] {
    use ring::signature::KeyPair as _;
    let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(seed).expect("seed");
    key.public_key().as_ref().try_into().expect("32-byte public key")
}

fn v2_verifier(hostnames: Vec<&str>) -> PeerAuthVerifier {
    let management_pub = v2_management_pub(&V2_MGMT_SEED);
    let mut management_keys = std::collections::HashMap::new();
    management_keys.insert(peer_auth_key_id(&management_pub), management_pub);
    PeerAuthVerifier {
        management_keys,
        hostnames: hostnames.into_iter().map(str::to_string).collect(),
        required: true,
        check_time: true,
        now_unix: Some(V2_NOW),
    }
}

/// Base64 (StdEncoding) without pulling the crate-private `util` into an
/// integration test.
fn b64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn v2_peer_id() -> PeerId {
    PeerId::from_wg_pubkey_string(&b64(&V2_WG_PUB))
}

/// Build one v2 Auth frame for the fixed fixture: the proof is signed by
/// `signer` over `(service=Relay, token, ts, host)`.
fn v2_auth_frame(
    token: &[u8],
    signer: &netbird_core::peer_auth::PeerAuthKey,
    ts: u64,
    host: &str,
) -> Frame {
    let msg = netbird_core::peer_auth::build_proof_message(
        netbird_core::peer_auth::SERVICE_RELAY,
        token,
        ts,
        host,
    )
    .expect("proof message fits");
    let ext = encode_proof_extension(&RelayProof {
        timestamp_secs: ts,
        signature: signer.sign(&msg),
        host: host.to_string(),
    })
    .expect("proof extension encodes");
    Frame::AuthV2 {
        peer_id: v2_peer_id(),
        token: BoundAuthToken::from_bytes(token).expect("141-byte bound token"),
        ext,
    }
}

async fn expect_frame_v2(client: &mut WsClient<TcpStream>) -> Frame {
    match expect_ws_message(client).await {
        WsMessage::Binary(bytes) => Frame::decode_with_version(&bytes, ProtocolVersion::V2)
            .expect("valid v2 relay frame"),
        other => panic!("expected a v2 relay frame, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_with_valid_proof_returns_v2_auth_response() {
    let server = RelayTestServer::start(TestServerConfig {
        instance_url: "rels://v2-fake.example:28443".to_string(),
        peer_auth: Some(v2_verifier(vec!["127.0.0.1"])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;

    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW, "127.0.0.1")).await;
    // The response is the v2 ENVELOPE (addrLen prefix), not the v1 layout.
    match expect_frame_v2(&mut client).await {
        Frame::AuthResponseV2 { instance_url, ext } => {
            assert_eq!(instance_url, "rels://v2-fake.example:28443");
            assert!(ext.is_empty());
        }
        other => panic!("expected v2 AuthResponse, got {other:?}"),
    }
    let stats = server.stats();
    assert_eq!(stats.v2_auth_rejected, 0, "{:?}", stats.last_peer_auth_error);
    assert_eq!(stats.frames_rx(MSG_AUTH), 1);

    // After the handshake every frame is stamped with the SELECTED version:
    // a v2 HealthCheck echoes as a v2 frame.
    let health = Frame::HealthCheck.encode_with_version(ProtocolVersion::V2).unwrap();
    client.write_binary(&health).await.unwrap();
    match expect_frame_v2(&mut client).await {
        Frame::HealthCheck => {}
        other => panic!("expected the v2 health-check echo, got {other:?}"),
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_without_proof_is_decided_by_the_required_policy() {
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["127.0.0.1"])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;

    // Bound token, no extension area at all. Upstream parses the extension
    // FIRST (`handshake.go:126-134`): `ErrNoProof` means "legacy client", so
    // the LEGACY validator decides — and `--peer-auth-required` refuses it
    // with `errPeerAuthRequired`, not with a proof-shaped reason.
    let frame = Frame::AuthV2 {
        peer_id: v2_peer_id(),
        token: BoundAuthToken::from_bytes(&token).unwrap(),
        ext: Vec::new(),
    };
    send_frame(&mut client, frame).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().v2_auth_rejected, 1);
    assert_eq!(
        server.stats().last_peer_auth_error,
        Some("peer-auth-required"),
        "no proof ⇒ legacy validation, refused BY THE REQUIRED POLICY"
    );
    server.shutdown().await;
}

/// The same "no proof" frame on a relay that does NOT require peer-auth: the
/// legacy validator runs on the BOUND token (algo=2 is not an HMAC token), so
/// the handshake is still refused — with the LEGACY reason, which is a
/// different branch from the required-policy one above.
#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_without_proof_on_a_non_required_relay_fails_the_legacy_validator() {
    let mut verifier = v2_verifier(vec!["127.0.0.1"]);
    verifier.required = false;
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(verifier),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    send_frame(
        &mut client,
        Frame::AuthV2 {
            peer_id: v2_peer_id(),
            token: BoundAuthToken::from_bytes(&token).unwrap(),
            ext: Vec::new(),
        },
    )
    .await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("legacy-token-invalid"));
    server.shutdown().await;
}

/// Fidelity: upstream `VerifyProof` refuses a proof whose wire host is not
/// ALREADY normalized (`proof.go:62-69`) — before the allow-list is even
/// consulted. An EMPTY allow-list therefore cannot accept
/// `RELAY.Example.COM.`.
#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_with_a_non_canonical_host_is_closed() {
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec![])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW, "RELAY.Example.COM.")).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("host-not-normalized"));
    assert_eq!(server.stats().v2_auth_accepted, 0);
    server.shutdown().await;
}

/// Fidelity: the allow-list entries are compared after the SAME normalization
/// (upstream `containsHost`, `proof.go:119-129`), so a configured
/// `Relay.Example.COM.` must accept the normalized wire host.
#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_normalizes_the_allow_list_entry_before_comparing() {
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["Relay.Example.COM."])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW, "relay.example.com")).await;
    match expect_frame_v2(&mut client).await {
        Frame::AuthResponseV2 { .. } => {}
        other => panic!("the normalized allow-list entry must match, got {other:?}"),
    }
    assert_eq!(server.stats().v2_auth_accepted, 1);
    assert_eq!(server.stats().v2_auth_rejected, 0);
    server.shutdown().await;
}

/// Negative-case split (review §12 / item F③): "the verifier holds NO key at
/// all" is upstream `ErrKeyConfig` (`token.go:126-129 keys.Validate()`), NOT
/// the "this token's keyID is unknown" branch. A well-shaped token must reach
/// that distinct reason.
#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_on_a_verifier_without_any_key_is_refused_as_key_config() {
    let mut verifier = v2_verifier(vec!["127.0.0.1"]);
    verifier.management_keys.clear();
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(verifier),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW, "127.0.0.1")).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(
        server.stats().last_peer_auth_error,
        Some("keys-not-configured"),
        "an empty Management key set is ErrKeyConfig, not unknown-key-id"
    );
    server.shutdown().await;
}

/// Negative-case split: "the verifier is configured with a DIFFERENT key" is
/// the `unknown-key-id` branch (`token.go:144-147`) — the two reasons must not
/// mask each other.
#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_with_a_token_from_another_management_key_is_unknown_key_id() {
    // The verifier trusts a DIFFERENT Management key than the token's signer.
    let other = v2_management_pub(&[7u8; 32]);
    let mut verifier = v2_verifier(vec!["127.0.0.1"]);
    verifier.management_keys.clear();
    verifier.management_keys.insert(peer_auth_key_id(&other), other);
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(verifier),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW, "127.0.0.1")).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("unknown-key-id"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_with_bad_proof_signature_is_closed() {
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["127.0.0.1"])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let holder = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &holder.public_key());
    // A DIFFERENT key signs the proof: the token's authPub will not verify it.
    let impostor = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, v2_auth_frame(&token, &impostor, V2_NOW, "127.0.0.1")).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("bad-proof-signature"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_with_unlisted_hostname_is_closed() {
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["relay.example.com"])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    // Signed correctly, but for a host the verifier does not accept.
    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW, "evil.example")).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("host-mismatch"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_with_stale_proof_is_closed_when_check_time_is_on() {
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["127.0.0.1"])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    // 11 minutes behind the verifier clock ⇒ outside the 10-minute skew.
    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW - 660, "127.0.0.1")).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("stale-proof"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_on_a_server_without_keys_is_refused() {
    // No verifier configured: the upstream `errPeerAuthNotConfigured` path.
    let server = start_default().await;
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, v2_auth_frame(&token, &key, V2_NOW, "127.0.0.1")).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("verifier-not-configured"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn v2_handshake_with_peer_id_mismatch_is_closed() {
    let server = RelayTestServer::start(TestServerConfig {
        peer_auth: Some(v2_verifier(vec!["127.0.0.1"])),
        ..TestServerConfig::default()
    })
    .await
    .unwrap();
    let key = netbird_core::peer_auth::PeerAuthKey::generate().expect("key");
    // The token binds V2_WG_PUB, but this frame claims ANOTHER peer id.
    let token = issue_bound_token(&V2_MGMT_SEED, V2_EXPIRY, &V2_WG_PUB, &key.public_key());
    let msg = netbird_core::peer_auth::build_proof_message(
        netbird_core::peer_auth::SERVICE_RELAY,
        &token,
        V2_NOW,
        "127.0.0.1",
    )
    .expect("proof message fits");
    let ext = encode_proof_extension(&RelayProof {
        timestamp_secs: V2_NOW,
        signature: key.sign(&msg),
        host: "127.0.0.1".to_string(),
    })
    .unwrap();
    let frame = Frame::AuthV2 {
        peer_id: peer(9),
        token: BoundAuthToken::from_bytes(&token).unwrap(),
        ext,
    };
    let mut client = connect_client(server.addr()).await;
    send_frame(&mut client, frame).await;
    let err = expect_ws_error(&mut client).await;
    assert!(matches!(err, WsError::Eof), "silent close, got {err:?}");
    assert_eq!(server.stats().last_peer_auth_error, Some("peer-id-mismatch"));
    server.shutdown().await;
}
