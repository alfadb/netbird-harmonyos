// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! REAL-UPSTREAM interop: this crate's peer-auth client (Relay v2 envelope +
//! Signal's four `x-netbird-auth-*` metadata) against the **actual Go
//! binaries** from upstream netbird v0.84.0, not the in-process Rust mocks.
//!
//! This is the missing "对拨" evidence for the peer-auth release line: the
//! mocks were verified against each other and a real device was verified with
//! the feature OFF, but no client byte had ever met a Go verifier.
//!
//! Ignored + gated by design, so `cargo test` stays green without the Go
//! toolchain:
//!
//! ```text
//! NB_GO_INTEROP=1 \
//! NB_GO_SIGNAL_BIN=/tmp/nb-go/signal \
//! NB_GO_RELAY_BIN=/tmp/nb-go/relay \
//! cargo test --test interop_go_peer_auth -- --ignored --nocapture
//! ```
//!
//! Building the two Go binaries (upstream checkout at v0.84.0, Go ≥ 1.26,
//! user-dir install — no sudo):
//!
//! ```text
//! mkdir -p ~/sdk && curl -sSL https://go.dev/dl/go1.26.11.linux-amd64.tar.gz \
//!   | tar -xz -C ~/sdk
//! export GOROOT=~/sdk/go PATH=$GOROOT/bin:$PATH GOPATH=~/sdk/gopath \
//!        GOMODCACHE=~/sdk/gopath/pkg/mod GOTOOLCHAIN=local GOFLAGS=-buildvcs=false
//! cd <netbird v0.84.0 checkout>
//! go build -o /tmp/nb-go/signal ./signal   # NOT ./signal/cmd (not a main package)
//! go build -o /tmp/nb-go/relay  ./relay
//! ```
//!
//! Each test re-checks the gate and returns with an `eprintln!` when it is
//! absent (an ignored test must never fail because the environment is bare).
//!
//! What the five cases pin:
//!
//! 1. **relay positive** — `RelayCredential::Bound` (v2 envelope + proof over
//!    `relay.1` service) authenticates against `relay --peer-auth-required`
//!    with a Management key it knows: `Ready`, `auth_successes == 1`, and the
//!    `AuthResponseV2` instance URL the Go server sent
//!    (`shared/relay/messages` v2 envelope) — proving BOTH directions of the
//!    v2 wire, not just acceptance.
//! 2. **relay wrong Management key** — a token signed by a key the Go server
//!    does not trust is refused by a silent close; this crate classifies
//!    `AuthRejected` (and emits its peer-auth diagnostic), and the Go log
//!    names the failure (`unknown token key id`).
//! 3. **relay v2 envelope with no proof entry** — the upstream "legacy
//!    client" branch (`ErrNoProof` → `validateLegacy` → required): the Go
//!    relay closes without an `AuthResponse`, and its log says a token bound
//!    to the peer keys is required.
//! 4. **signal positive** — the full four-metadata credential registers a
//!    `ConnectStream`; upstream v0.84.0 confirms with
//!    `x-wiretrustee-peer-registered` (the client's `register()` returns Ok
//!    ONLY when that header arrived) and logs `authenticated: true`, i.e. the
//!    Go verifier accepted the token + proof it parsed.
//! 5. **signal legacy refused** — no `SignalAuth` ⇒ the Go server refuses with
//!    `codes.Unauthenticated` (`peer auth credentials required`). gRPC-go puts
//!    that status in the TRAILERS after initial headers, so `ConnectStream`
//!    resolves Ok without `x-wiretrustee-peer-registered`; `register()`'s
//!    failure path then reads the stream ONCE (bounded 2 s) and maps the
//!    status back: the client reports `Auth{16}` and emits
//!    `signal: server requires peer authentication`.
//!
//! Every key, token and peer id below is generated per run and never printed
//! (public keys appear only in the Go command line the child receives; token
//! and private-key bytes are never formatted). Go servers are spawned on
//! loopback with free ports, in plaintext (no TLS: upstream runs h2c when no
//! cert flags are given), and killed by the `GoServer` guard on drop — also on
//! panic. A process-wide mutex serializes the cases because the Go Signal
//! binary ALWAYS opens its legacy compatibility listener on :10000
//! (`signal/cmd/run.go`, `signalPort != legacyGRPCPort`), which two concurrent
//! instances cannot share.

// Host-process link stubs (repo convention, cf. tests/relay_client_e2e.rs):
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
        _argv: *mut core::ffi::c_void,
        _data: *mut core::ffi::c_void,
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
        _result: *mut core::ffi::c_void,
    ) -> i32 {
        0
    }
}

use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::KeyPair as _;

use netbird_core::envelope::EnvelopeKeyPair;
use netbird_core::grpc::GrpcTransport;
use netbird_core::management::ManagementError;
use netbird_core::mgmtsock::{ManagementSocketProvider, SocketLease, SocketSeamError};
use netbird_core::peer_auth::PeerAuthKey;
use netbird_core::relay::{BoundAuthToken, Frame, PeerId, ProtocolVersion};
use netbird_core::relay_client::{
    RelayClient, RelayClientConfig, RelayCredential, RelayErrorClass, RelayState, TcpDialer,
    PEER_AUTH_REJECTED_BOUND_DIAG,
};
use netbird_core::relay_testserver::issue_bound_token;
use netbird_core::signal::{SignalAuth, SignalClient, SignalSession};
use netbird_core::ws::{client_handshake, random_sec_websocket_key, WsMessage};

use tokio::net::TcpStream;
use tokio::time::timeout;

/// Wall-clock fuse for events that MUST happen over loopback (hang guard, not
/// a latency assertion; generous against a loaded test machine).
const FUSE: Duration = Duration::from_secs(20);

/// Serializes the Go-server cases: Signal hard-codes its compatibility
/// listener on :10000, so two Go signal processes must never overlap.
static GO_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------------------
// environment gate
// ---------------------------------------------------------------------------

struct GoBins {
    signal: String,
    relay: String,
}

/// `Some` only when the operator opted in AND both binaries exist; otherwise
/// the test prints why it skipped and returns (never fails).
fn go_bins() -> Option<GoBins> {
    if std::env::var("NB_GO_INTEROP").as_deref() != Ok("1") {
        eprintln!("[go-interop] skip: NB_GO_INTEROP is not 1");
        return None;
    }
    let signal = std::env::var("NB_GO_SIGNAL_BIN").unwrap_or_default();
    let relay = std::env::var("NB_GO_RELAY_BIN").unwrap_or_default();
    if signal.is_empty() || relay.is_empty() {
        eprintln!("[go-interop] skip: NB_GO_SIGNAL_BIN / NB_GO_RELAY_BIN not set");
        return None;
    }
    if !Path::new(&signal).is_file() || !Path::new(&relay).is_file() {
        eprintln!("[go-interop] skip: binary missing (signal={signal}, relay={relay})");
        return None;
    }
    Some(GoBins { signal, relay })
}

// ---------------------------------------------------------------------------
// child process lifecycle
// ---------------------------------------------------------------------------

/// One spawned Go server: its log file plus the child process. `Drop` kills
/// and reaps it, so a panicking assertion cannot leave a server behind.
struct GoServer {
    child: Child,
    log_path: std::path::PathBuf,
}

impl GoServer {
    fn spawn(bin: &str, args: &[String], tag: &str) -> Self {
        eprintln!("[go-interop] spawn {bin} {}", args.join(" "));
        let log_path =
            std::env::temp_dir().join(format!("nb-go-interop-{}-{tag}.log", std::process::id()));
        let file = std::fs::File::create(&log_path)
            .unwrap_or_else(|e| panic!("create {}: {e}", log_path.display()));
        let child = Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                file.try_clone().expect("clone log handle for stdout"),
            ))
            .stderr(Stdio::from(file))
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {bin}: {e}"));
        GoServer { child, log_path }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log_path).unwrap_or_default()
    }

    fn exit_status(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().expect("try_wait")
    }
}

impl Drop for GoServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A free loopback port, obtained by binding `:0` and releasing it. The Go
/// child binds immediately afterwards; the window is the usual test-fixture
/// race and is accepted for loopback fixtures.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind :0");
    listener.local_addr().expect("local_addr").port()
}

/// Wait until the child accepts a TCP connection on `port`. Fails fast with
/// the child's own log when it exited (bad flags, busy legacy port :10000…).
async fn wait_listening(server: &mut GoServer, port: u16, what: &str) {
    let deadline = Instant::now() + FUSE;
    loop {
        if let Some(status) = server.exit_status() {
            panic!("{what} exited early ({status}); log:\n{}", server.log());
        }
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what} never listened on 127.0.0.1:{port}; log:\n{}",
            server.log()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Bounded wait for a (case-insensitive) substring in the Go log — the
/// server-side evidence that the expected branch was taken.
async fn wait_log_contains(server: &GoServer, needle: &str, what: &str) {
    let needle_lower = needle.to_lowercase();
    let deadline = Instant::now() + FUSE;
    loop {
        let log = server.log();
        if log.to_lowercase().contains(&needle_lower) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what} in the Go log; log:\n{log}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

// ---------------------------------------------------------------------------
// peer-auth material (Management-signed token + peer identity key)
// ---------------------------------------------------------------------------

struct PeerFixture {
    /// base64 Ed25519 Management public key the Go server trusts.
    management_pub_b64: String,
    /// WireGuard/NaCl public key (base64 std) bound into the token.
    wg_pub_b64: String,
    /// The 141-byte `AlgoEd25519` bound token (`IssueEd25519Token`).
    token: Vec<u8>,
    /// The peer's peer-auth identity key (signs the per-connection proof).
    auth_key: PeerAuthKey,
}

fn random32() -> [u8; 32] {
    let mut out = [0u8; 32];
    SystemRandom::new()
        .fill(&mut out)
        .expect("system random for peer-auth fixture");
    out
}

/// The base64 public key Go's `--peer-auth-public-keys` expects — upstream
/// `peerauth.ParsePublicKeys` decodes base64 Ed25519 keys directly
/// (`shared/peerauth/keyfile.go`: the flag is a LIST OF BASE64 KEYS, not a
/// file).
fn management_pub_b64(seed: &[u8; 32]) -> String {
    let kp = ring::signature::Ed25519KeyPair::from_seed_unchecked(seed)
        .expect("a 32-byte seed is always an Ed25519 key");
    B64.encode(kp.public_key().as_ref())
}

/// Build the fixture the same bytes Management would: the token is signed by
/// `management_seed` and binds `wg_pub` to the generated auth key
/// (`relay_testserver::issue_bound_token` mirrors `IssueEd25519Token`).
fn peer_fixture(management_seed: &[u8; 32], wg_pub: [u8; 32]) -> PeerFixture {
    let auth_key = PeerAuthKey::generate().expect("peer auth key");
    let expiry_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after epoch")
        .as_secs()
        + 3_600;
    let token = issue_bound_token(
        management_seed,
        expiry_unix,
        &wg_pub,
        &auth_key.public_key(),
    );
    PeerFixture {
        management_pub_b64: management_pub_b64(management_seed),
        wg_pub_b64: B64.encode(wg_pub),
        token,
        auth_key,
    }
}

// ---------------------------------------------------------------------------
// Go relay command lines
// ---------------------------------------------------------------------------

/// Spawn `relay --peer-auth-required` on plaintext loopback. Flag names come
/// from `relay/cmd/root.go`: `--listen-address`, `--exposed-address`,
/// `--peer-auth-public-keys` (base64 list), `--peer-auth-hostnames`,
/// `--health-listen-address`, `--metrics-port`. `--auth-secret` is omitted
/// because it is mutually exclusive with `--peer-auth-required`
/// (`Config.Validate`).
fn spawn_relay(bin: &str, port: u16, management_pub_b64: &str, tag: &str) -> GoServer {
    let metrics = free_port();
    let health = free_port();
    let args = vec![
        "--listen-address".to_string(),
        format!("127.0.0.1:{port}"),
        "--exposed-address".to_string(),
        format!("127.0.0.1:{port}"),
        "--peer-auth-required".to_string(),
        "--peer-auth-public-keys".to_string(),
        management_pub_b64.to_string(),
        "--peer-auth-hostnames".to_string(),
        "127.0.0.1".to_string(),
        "--health-listen-address".to_string(),
        format!("127.0.0.1:{health}"),
        "--metrics-port".to_string(),
        metrics.to_string(),
        "--log-level".to_string(),
        "debug".to_string(),
        "--log-file".to_string(),
        "console".to_string(),
    ];
    GoServer::spawn(bin, &args, tag)
}

// ---------------------------------------------------------------------------
// Go signal command line
// ---------------------------------------------------------------------------

/// Spawn `signal run --peer-auth-required` on plaintext loopback. Upstream
/// has NO listen-address flag: `--port` binds `:port`, and without
/// `--cert-file`/`--cert-key`/`--letsencrypt-domain` it serves h2c plain
/// HTTP/2 (`signal/cmd/run.go`: "running without TLS" → `net.Listen` +
/// `h2c`). The binary additionally opens its legacy gRPC listener on :10000,
/// which is why the cases are serialized.
fn spawn_signal(bin: &str, port: u16, management_pub_b64: &str, tag: &str) -> GoServer {
    let metrics = free_port();
    let args = vec![
        "run".to_string(),
        "--port".to_string(),
        port.to_string(),
        "--metrics-port".to_string(),
        metrics.to_string(),
        "--peer-auth-required".to_string(),
        "--peer-auth-public-keys".to_string(),
        management_pub_b64.to_string(),
        "--peer-auth-hostnames".to_string(),
        "127.0.0.1".to_string(),
        "--log-level".to_string(),
        "debug".to_string(),
        "--log-file".to_string(),
        "console".to_string(),
    ];
    GoServer::spawn(bin, &args, tag)
}

// ---------------------------------------------------------------------------
// protected-socket provider for the signal client (real loopback TCP)
// ---------------------------------------------------------------------------

/// Hands the signal client a fresh, ALREADY-CONNECTED loopback socket per
/// dial. `connect_protected` adopts an already-connected descriptor through
/// its `EISCONN` branch (host-test contract), so the protected-dial path is
/// exercised unchanged — no test-only bypass of the socket seam.
struct LoopbackSockets {
    addr: SocketAddr,
}

impl ManagementSocketProvider for LoopbackSockets {
    fn take_fd(&self) -> Result<i32, SocketSeamError> {
        Err(SocketSeamError::NoSocket)
    }

    fn take_for_dial(
        &self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<SocketLease, SocketSeamError>> + Send + '_>>
    {
        let addr = self.addr;
        Box::pin(async move {
            let stream = TcpStream::connect(addr)
                .await
                .map_err(|_| SocketSeamError::NoSocket)?;
            let std_stream = stream.into_std().map_err(|_| SocketSeamError::NoSocket)?;
            Ok(SocketLease::Owned(std::os::fd::OwnedFd::from(std_stream)))
        })
    }
}

async fn connect_signal(addr: SocketAddr, keys: EnvelopeKeyPair) -> SignalClient {
    SignalClient::connect_with_socket_source(
        &format!("http://{addr}"),
        GrpcTransport::Plaintext,
        Duration::from_secs(5),
        Duration::from_secs(5),
        keys,
        Arc::new(LoopbackSockets { addr }),
        addr,
    )
    .await
    .expect("protected signal connect to Go signal")
}

// ---------------------------------------------------------------------------
// 1. Relay: bound token + proof accepted, v2 AuthResponse decoded
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires NB_GO_INTEROP=1 and upstream Go signal/relay binaries"]
async fn go_relay_accepts_bound_token_and_returns_v2_auth_response() {
    let Some(bins) = go_bins() else { return };
    let _serial = GO_SERIAL.lock().await;

    let management_seed = random32();
    let wg_pub = random32();
    let fixture = peer_fixture(&management_seed, wg_pub);
    let port = free_port();
    let mut relay = spawn_relay(&bins.relay, port, &fixture.management_pub_b64, "relay-ok");
    wait_listening(&mut relay, port, "go relay").await;

    let url = format!("rel://127.0.0.1:{port}");
    let credential = RelayCredential::Bound(
        BoundAuthToken::from_bytes(&fixture.token).expect("141-byte bound token"),
        fixture.auth_key.clone(),
        "127.0.0.1".to_string(),
    );
    let cfg =
        RelayClientConfig::new_with_credential(&[url.clone()], &fixture.wg_pub_b64, credential)
            .expect("relay url parses")
            .with_dialer(Arc::new(TcpDialer));
    let client = RelayClient::start(cfg).expect("relay client starts");

    let deadline = Instant::now() + FUSE;
    while client.state() != RelayState::Ready {
        assert!(
            Instant::now() < deadline,
            "go relay never reached Ready (state={:?}, error={:?}); log:\n{}",
            client.state(),
            client.stats().last_error_class,
            relay.log()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let stats = client.stats();
    assert_eq!(stats.auth_successes, 1, "exactly one accepted v2 handshake");
    assert_eq!(stats.current_url.as_deref(), Some(url.as_str()));
    // The v2 AuthResponse envelope (`AuthResponseEnvelope`) carries the
    // instance URL: decoding it proves the client parsed the Go server's v2
    // framing, not merely that the socket stayed open.
    assert_eq!(
        stats.instance_url.as_deref(),
        Some(url.as_str()),
        "v2 AuthResponse instance URL from the Go relay"
    );
    assert!(
        relay.log().contains("peer auth tokens verified"),
        "go relay startup log:\n{}",
        relay.log()
    );
    client.stop();
}

// ---------------------------------------------------------------------------
// 2. Relay: token signed by a key Go does not trust ⇒ silent close ⇒ AuthRejected
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires NB_GO_INTEROP=1 and upstream Go signal/relay binaries"]
async fn go_relay_refuses_token_signed_by_an_untrusted_management_key() {
    let Some(bins) = go_bins() else { return };
    let _serial = GO_SERIAL.lock().await;

    // Go trusts `trusted_seed`; the token is signed by `signing_seed` ⇒ the
    // token's keyID names a Management key the relay does not hold
    // (`ErrUnknownKeyID`), so the handshake dies before any response.
    let trusted_seed = random32();
    let signing_seed = random32();
    let wg_pub = random32();
    let fixture = peer_fixture(&signing_seed, wg_pub);
    let trusted_pub = management_pub_b64(&trusted_seed);
    let port = free_port();
    let mut relay = spawn_relay(&bins.relay, port, &trusted_pub, "relay-badkey");
    wait_listening(&mut relay, port, "go relay").await;

    let url = format!("rel://127.0.0.1:{port}");
    let credential = RelayCredential::Bound(
        BoundAuthToken::from_bytes(&fixture.token).expect("141-byte bound token"),
        fixture.auth_key.clone(),
        "127.0.0.1".to_string(),
    );
    let cfg = RelayClientConfig::new_with_credential(&[url], &fixture.wg_pub_b64, credential)
        .expect("relay url parses")
        .with_dialer(Arc::new(TcpDialer));
    let client = RelayClient::start(cfg).expect("relay client starts");

    let deadline = Instant::now() + FUSE;
    loop {
        let stats = client.stats();
        if stats.last_error_class == Some(RelayErrorClass::AuthRejected) {
            assert_eq!(stats.auth_successes, 0, "no handshake may be accepted");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "client never classified the silent close as AuthRejected (state={:?}, error={:?}); log:\n{}",
            stats.state,
            stats.last_error_class,
            relay.log()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // The diagnostic the client emits on that class names the mechanism (the
    // `[n1b] relay: peer-auth rejected …` stderr line is visible under
    // `--nocapture`); token/signature bytes are never in it.
    assert!(
        PEER_AUTH_REJECTED_BOUND_DIAG.contains("peer-auth"),
        "bound-token rejection diagnostic must name peer-auth: {PEER_AUTH_REJECTED_BOUND_DIAG}"
    );
    wait_log_contains(&relay, "unknown token key id", "Go relay refusal reason").await;
    wait_log_contains(
        &relay,
        "invalid peer auth credentials",
        "Go relay peer-auth refusal",
    )
    .await;
    client.stop();
}

// ---------------------------------------------------------------------------
// 3. Relay: v2 envelope with NO proof ⇒ upstream legacy branch ⇒ required refusal
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires NB_GO_INTEROP=1 and upstream Go signal/relay binaries"]
async fn go_relay_refuses_v2_envelope_without_a_proof_entry() {
    let Some(bins) = go_bins() else { return };
    let _serial = GO_SERIAL.lock().await;

    let management_seed = random32();
    let wg_pub = random32();
    let fixture = peer_fixture(&management_seed, wg_pub);
    let port = free_port();
    let mut relay = spawn_relay(
        &bins.relay,
        port,
        &fixture.management_pub_b64,
        "relay-noproof",
    );
    wait_listening(&mut relay, port, "go relay").await;

    // Raw v2 Auth envelope with an EMPTY extension area: upstream parses it as
    // `ErrNoProof` (the legacy branch) and `--peer-auth-required` closes the
    // connection (`handshake.go:126-146` + `validateLegacy`).
    let tcp = timeout(FUSE, TcpStream::connect(("127.0.0.1", port)))
        .await
        .expect("connect within fuse")
        .expect("relay tcp connect");
    let key = random_sec_websocket_key().expect("ws key");
    let mut ws = client_handshake(tcp, &format!("127.0.0.1:{port}"), "/relay", &key)
        .await
        .expect("ws handshake to Go relay");
    let peer_id = PeerId::from_wg_pubkey_string(&fixture.wg_pub_b64);
    let frame = Frame::AuthV2 {
        peer_id,
        token: BoundAuthToken::from_bytes(&fixture.token).expect("141-byte bound token"),
        ext: Vec::new(),
    };
    ws.write_binary(
        &frame
            .encode_with_version(ProtocolVersion::V2)
            .expect("v2 auth frame encodes"),
    )
    .await
    .expect("write v2 auth frame");

    // No proof ⇒ no AuthResponse: the connection closes (read error / close
    // frame). ANY decoded AuthResponse here would mean the Go relay accepted a
    // credential-less bound token.
    match timeout(FUSE, ws.read_message()).await {
        Err(_) => panic!(
            "Go relay did not close the proof-less v2 handshake in time; log:\n{}",
            relay.log()
        ),
        Ok(Ok(WsMessage::Binary(bytes))) => panic!(
            "Go relay answered a proof-less v2 handshake: {:?}",
            Frame::decode(&bytes)
        ),
        Ok(Ok(_)) => {}  // close/ping frame: the silent-close contract
        Ok(Err(_)) => {} // EOF / reset: the silent-close contract
    }

    wait_log_contains(
        &relay,
        "a token bound to the peer keys is required",
        "Go relay peer-auth-required refusal",
    )
    .await;
}

// ---------------------------------------------------------------------------
// 4. Signal: four metadata + proof registered, `authenticated: true`
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires NB_GO_INTEROP=1 and upstream Go signal/relay binaries"]
async fn go_signal_accepts_peer_auth_metadata_and_registers_the_stream() {
    let Some(bins) = go_bins() else { return };
    let _serial = GO_SERIAL.lock().await;

    let keys = EnvelopeKeyPair::generate().expect("signal envelope keys");
    let management_seed = random32();
    // The token must bind the WireGuard key the client registers as
    // `x-wiretrustee-peer-id` (upstream signal checks
    // `t.WGPub.String() == peerKey`, peer_auth.go).
    let fixture = peer_fixture(&management_seed, keys.public_key_bytes());
    assert_eq!(fixture.wg_pub_b64, keys.public_key_base64());

    let port = free_port();
    let mut signal = spawn_signal(&bins.signal, port, &fixture.management_pub_b64, "signal-ok");
    wait_listening(&mut signal, port, "go signal").await;

    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().expect("addr");
    let client = connect_signal(addr, keys).await;
    let auth = Arc::new(
        SignalAuth::new(&fixture.token, fixture.auth_key, "127.0.0.1").expect("proof host"),
    );
    let mut session = SignalSession::new(client.with_signal_auth(auth));

    // `connect()` succeeds only after the Go server sent the
    // `x-wiretrustee-peer-registered` confirm header (SignalClient::register
    // treats its absence as a parse failure): Ok IS the registration evidence.
    timeout(FUSE, session.connect())
        .await
        .expect("registration within fuse")
        .expect("Go signal must accept the four-metadata peer-auth credential");

    // Server-side proof that the verifier accepted the token + proof (not a
    // legacy connection): `[authenticated: true]` on the Go debug log.
    wait_log_contains(
        &signal,
        "authenticated: true",
        "Go signal authenticated registration",
    )
    .await;
    assert!(
        signal.log().contains("peer auth tokens verified"),
        "go signal startup log:\n{}",
        signal.log()
    );
}

// ---------------------------------------------------------------------------
// 5. Signal: legacy client (no metadata) refused by the Go verifier
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires NB_GO_INTEROP=1 and upstream Go signal/relay binaries"]
async fn go_signal_refuses_legacy_client_when_peer_auth_is_required() {
    let Some(bins) = go_bins() else { return };
    let _serial = GO_SERIAL.lock().await;

    let management_seed = random32();
    let keys = EnvelopeKeyPair::generate().expect("signal envelope keys");
    let fixture = peer_fixture(&management_seed, [0u8; 32]); // unused: no credential
    let port = free_port();
    let mut signal = spawn_signal(
        &bins.signal,
        port,
        &fixture.management_pub_b64,
        "signal-legacy",
    );
    wait_listening(&mut signal, port, "go signal").await;

    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().expect("addr");
    let client = connect_signal(addr, keys).await;
    let mut session = SignalSession::new(client); // NO SignalAuth: legacy

    let err = timeout(FUSE, session.connect())
        .await
        .expect("registration attempt within fuse")
        .expect_err("--peer-auth-required must refuse a legacy registration");
    // gRPC-go answers `ConnectStream` with INITIAL headers
    // (`content-type: application/grpc`, `trailer: Grpc-Status …`) and carries
    // `Unauthenticated` only in the trailers, so `connect_stream` resolves Ok
    // without `x-wiretrustee-peer-registered`. `register()`'s header-missing
    // failure path reads the stream once (bounded 2 s), maps the trailer
    // status through the ordinary `map_grpc_status`, and reports Auth{16} —
    // not the retryable Parse it produced before the probe.
    assert!(
        matches!(err, ManagementError::Auth { status: 16, .. }),
        "expected Unauthenticated(16) recovered from the trailer status, got {err:?}"
    );

    wait_log_contains(
        &signal,
        "peer auth credentials required",
        "Go signal peer-auth-required refusal",
    )
    .await;
}
