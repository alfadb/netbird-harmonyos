// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! N4a signal channel integration tests: `netbird_core::signal` against an
//! in-process mock `SignalExchange` server speaking the REAL upstream
//! protocol (header registration + pure forwarding). Covered:
//!
//! 1. registration: `ConnectStream` carries `x-wiretrustee-peer-id` == our
//!    base64 WireGuard public key; a server that does NOT confirm with
//!    `x-wiretrustee-peer-registered` fails the registration (Parse) —
//!    upstream always sends it (signal.go:87,117), absence = misbehaving
//!    server → fail closed. The missing-header path first reads the stream
//!    once (2 s bound) to recover a status gRPC-go put in the TRAILERS — a
//!    rejected credential becomes `Auth{16}` — and still ends in this
//!    `Parse` when the stream carries no status.
//! 2. Offer/Answer/Candidate round trip between TWO REAL clients through
//!    the mock forwarder — every frame rides the UNARY `Send` RPC, the
//!    only path the deployed server generation forwards (v0.78.1 never
//!    reads `ConnectStream` inbound frames) — with server-side REAL
//!    decryption of the sealed bodies (the sink peer opens with the
//!    sender's public key and asserts the plaintext fields —
//!    type/payload/wgListenPort/netBirdVersion). The registered streams
//!    carry NO client→server frames (N10b: stream-side sends are
//!    black-holed by the real server, `SignalClient::register` no longer
//!    exposes an outbound half).
//! 3. HEARTBEAT self-addressed round trip (Key = RemoteKey = own key,
//!    grpc.go:555-566): the server routes it straight back.
//! 4. REAL TLS handshake (rcgen CA + leaf): exchange over TLS through the
//!    protected socket; an untrusted CA fails the dial with `Network`.
//! 5. protected socket: the channel rides ONLY the injected sockets —
//!    taken == accepted at every step; every reconnect re-protects (a
//!    fresh fd per re-dial); an exhausted provider fails closed with NO
//!    unprotected connection reaching the server.
//! 6. registration probe (upstream PR #8380, v0.83.0): while the confirm
//!    header is awaited, a self-addressed HEARTBEAT is sent every 3 s; a
//!    mock that withholds the header until the first message (AWS-ALB shape)
//!    releases it, the probe stops on every exit (Ok / Err / Timeout), and a
//!    10 s wait sends at most three.

mod signal_mock;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tonic::Streaming;

use netbird_core::envelope::EnvelopeKeyPair;
use netbird_core::grpc::{GrpcTlsConfig, GrpcTransport};
use netbird_core::management::ManagementError;
use netbird_core::mgmtsock::ProtectedSocketFdSource;
use netbird_core::signal::proto::{body, EncryptedMessage};
use netbird_core::signal::{SignalClient, SIGNAL_CLIENT_VERSION};

use signal_mock::{
    connect_client, make_test_ca, socket_source, spawn_signal_mock, spawn_signal_mock_tls,
    SinkPeer, SignalMock, TestTransport,
};

fn keys() -> EnvelopeKeyPair {
    EnvelopeKeyPair::generate().expect("key pair")
}

/// Receive one frame from a registered stream (test helper). The read is
/// wrapped in the FUSE hang guard: a stream that never delivers anything
/// (lost wake-up, dead transport without EOF) must fail with context within
/// FUSE, not hang the suite (see `wait_dead` — this suite once hung 22min).
async fn recv(stream: &mut Streaming<EncryptedMessage>) -> EncryptedMessage {
    tokio::time::timeout(FUSE, stream.message())
        .await
        .unwrap_or_else(|_| {
            panic!(
                "recv: no frame within {FUSE:?} — silence where a frame was \
                 expected (silent hang guard)"
            )
        })
        .expect("frame from signal server")
        .expect("stream open")
}

#[tokio::test(flavor = "multi_thread")]
async fn registration_carries_wg_identity_and_requires_confirm_header() {
    let mock = SignalMock::default();
    let (addr, counter) = spawn_signal_mock(mock.clone()).await;

    let keys = keys();
    let source = socket_source(2);
    let mut client =
        connect_client(TestTransport::Plain, addr, keys.clone(), source.clone()).await;
    // the dial itself consumed exactly one protected socket
    assert_eq!(source.taken(), 1);
    // The mock's accept counter advances on its listener poll, not on the
    // client's connect(2): wait (bounded) for the accept event before the
    // count assertion instead of racing it.
    wait_accept(&counter, 1).await;
    assert_eq!(counter.accepted(), 1);

    client.register().await.expect("register");
    assert_eq!(
        mock.registered_ids(),
        vec![keys.public_key_base64()],
        "x-wiretrustee-peer-id must be our base64 WG public key"
    );

    // a server that skips the registered confirm header → Parse, no stream
    mock.omit_registered_header.store(true, Ordering::SeqCst);
    let err = client.register().await.expect_err("must fail closed");
    assert!(
        matches!(err, ManagementError::Parse(_)),
        "unconfirmed registration must be Parse, got {err:?}"
    );
}

/// A server that accepts the stream but neither confirms registration nor
/// ever sends a status or a frame (the mock keeps the RPC open): the
/// trailer-status probe must not turn the missing-header failure into a hang.
/// After its bounded read it keeps the pre-existing `Parse` failure verbatim.
#[tokio::test(flavor = "multi_thread")]
async fn missing_header_without_stream_status_times_out_to_parse() {
    let mock = SignalMock::default();
    mock.omit_registered_header.store(true, Ordering::SeqCst);
    let (addr, _counter) = spawn_signal_mock(mock.clone()).await;
    let mut client =
        connect_client(TestTransport::Plain, addr, keys(), socket_source(1)).await;

    let started = Instant::now();
    let err = tokio::time::timeout(FUSE, client.register())
        .await
        .expect("register must return within the hang guard, never hang")
        .expect_err("must fail closed");
    assert!(
        matches!(err, ManagementError::Parse(_)),
        "a silent header-less stream keeps the Parse failure, got {err:?}"
    );
    assert!(
        started.elapsed() >= netbird_core::signal::REGISTRATION_STATUS_TIMEOUT,
        "the probe must wait its bound before giving up, elapsed {:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn offer_answer_candidate_roundtrip_with_real_envelope() {
    let keys_a = keys();
    let keys_b = keys();
    let mut mock = SignalMock::default();
    // the mock's decrypting sink plays peer B: everything addressed to B is
    // REALLY opened with B's private key and the plaintext recorded
    let sink = SinkPeer::for_keys(keys_b.clone());
    let sink_records = sink.records.clone();
    mock.sink = Arc::new(Mutex::new(Some(sink)));
    // install BEFORE the clone: the server copy shares the sink Arc
    let (addr, _counter) = spawn_signal_mock(mock.clone()).await;

    let source_a = socket_source(1);
    let source_b = socket_source(1);
    let mut client_a =
        connect_client(TestTransport::Plain, addr, keys_a.clone(), source_a).await;
    let mut client_b =
        connect_client(TestTransport::Plain, addr, keys_b.clone(), source_b).await;
    let mut reg_a = client_a.register().await.expect("A register");
    let mut reg_b = client_b.register().await.expect("B register");

    // --- OFFER: A → B through the UNARY Send RPC (the only forwarding
    // path of the deployed server generation; v0.78.1 never reads the
    // ConnectStream body — signal.go:106-132)
    let offer = client_a.build_message(
        &keys_b.public_key_base64(),
        body::Type::Offer,
        "ufragA:pwdA",
        51_820,
        // WG over relay: OUR advertised relay address rides the OFFER
        // (signalexchange.proto field 8; upstream handshaker.go:224-242)
        Some("rels://a.example:28443"),
        None,
    );
    let wire = client_a.encrypt_message(&offer).expect("seal");
    assert_eq!(wire.key, keys_a.public_key_base64());
    assert_eq!(wire.remote_key, keys_b.public_key_base64());
    client_a.send(&offer).await.expect("send offer (unary)");

    let env_b = recv(&mut reg_b.inbound).await;
    let got_b = client_b.decrypt_envelope(&env_b).expect("B opens");
    assert_eq!(got_b.from_key, keys_a.public_key_base64());
    assert_eq!(got_b.remote_key, keys_b.public_key_base64());
    assert_eq!(got_b.kind, body::Type::Offer);
    assert_eq!(got_b.payload, "ufragA:pwdA");
    assert_eq!(got_b.wg_listen_port, 51_820);
    assert_eq!(got_b.net_bird_version, SIGNAL_CLIENT_VERSION);
    // the decrypted plaintext carried A's relay advertisement through the
    // real unary RPC (the field the remote needs to OpenConn a lane to A)
    assert_eq!(got_b.relay_server_address.as_deref(), Some("rels://a.example:28443"));

    // --- ANSWER: B → A (unary as well)
    let answer = client_b.build_message(
        &keys_a.public_key_base64(),
        body::Type::Answer,
        "ufragB:pwdB",
        51_821,
        // each side advertises ITS OWN relay (B's is deliberately different)
        Some("rel://b.example:28443"),
        None,
    );
    client_b.send(&answer).await.expect("send answer (unary)");
    let env_a = recv(&mut reg_a.inbound).await;
    let got_a = client_a.decrypt_envelope(&env_a).expect("A opens");
    assert_eq!(got_a.kind, body::Type::Answer);
    assert_eq!(got_a.payload, "ufragB:pwdB");
    assert_eq!(got_a.wg_listen_port, 51_821);
    assert_eq!(got_a.relay_server_address.as_deref(), Some("rel://b.example:28443"));

    // --- CANDIDATE: A → B via the UNARY Send RPC
    client_a
        .send(&client_a.build_message(
            &keys_b.public_key_base64(),
            body::Type::Candidate,
            "candidate:udp:127.0.0.1:51820",
            0,
            None,
            None,
        ))
        .await
        .expect("unary send");
    let env_c = recv(&mut reg_b.inbound).await;
    let got_c = client_b.decrypt_envelope(&env_c).expect("B opens candidate");
    assert_eq!(got_c.kind, body::Type::Candidate);
    assert_eq!(got_c.payload, "candidate:udp:127.0.0.1:51820");
    // upstream candidate bodies carry no relay fields — must stay absent
    assert_eq!(got_c.relay_server_address, None);

    // --- server-side decrypt proof: the sink opened the sealed frames with
    // B's private key and saw exactly the plaintext fields; everything
    // arrived through the unary path and NOTHING rode the stream bodies
    // (the v0.78.1 server never reads them — and the mock counts any such
    // frame instead of forwarding)
    let records = sink_records.lock().expect("records");
    let offer_rec =
        format!("{}|ufragA:pwdA|51820|{SIGNAL_CLIENT_VERSION}", body::Type::Offer as i32);
    let cand_rec = format!(
        "{}|candidate:udp:127.0.0.1:51820|0|{SIGNAL_CLIENT_VERSION}",
        body::Type::Candidate as i32
    );
    assert!(
        records.iter().any(|r| r.ends_with(&offer_rec)),
        "sink must have decrypted the OFFER: {records:?}"
    );
    assert!(
        records.iter().any(|r| r.ends_with(&cand_rec)),
        "sink must have decrypted the CANDIDATE: {records:?}"
    );
    // the ANSWER was addressed to A, not the sink: never opens under B's key
    assert!(
        !records.iter().any(|r| r.contains("ufragB:pwdB")),
        "messages sealed for A must not be decryptable by B's key"
    );
    drop(records);
    assert_eq!(mock.stream_frames_seen(), 0, "no frame may ride the ConnectStream body");
    assert!(mock.unary_sends() >= 3, "all frames ride the unary Send");
}

#[tokio::test(flavor = "multi_thread")]
async fn heartbeat_self_addressed_is_routed_back() {
    let mock = SignalMock::default();
    let (addr, _counter) = spawn_signal_mock(mock).await;
    let keys = keys();
    let mut client =
        connect_client(TestTransport::Plain, addr, keys.clone(), socket_source(1)).await;
    let mut reg = client.register().await.expect("register");

    client.send_heartbeat().await.expect("heartbeat");
    let env = recv(&mut reg.inbound).await;
    let msg = client.decrypt_envelope(&env).expect("open own heartbeat");
    assert_eq!(msg.kind, body::Type::Heartbeat);
    assert_eq!(msg.from_key, keys.public_key_base64(), "self-addressed");
    assert_eq!(msg.remote_key, keys.public_key_base64());
}

/// Upstream PR #8380 (v0.83.0): an L7 proxy such as AWS ALB withholds gRPC
/// response headers until the first message, so a passive wait for
/// `x-wiretrustee-peer-registered` never completes. During the registration
/// wait the client sends a self-addressed HEARTBEAT every 3 s
/// (`REGISTRATION_PROBE_INTERVAL`, upstream `defaultRegistrationProbeInterval`,
/// grpc.go:44-51); the server forwards it onto the stream and the proxy takes
/// it as the first message. Before this probe the case could only end in the
/// 10 s registration timeout.
#[tokio::test(flavor = "multi_thread")]
async fn registration_probe_releases_a_header_held_by_an_l7_proxy() {
    let mock = SignalMock::default();
    mock.hold_headers_until_probe.store(true, Ordering::SeqCst);
    let (addr, _counter) = spawn_signal_mock(mock.clone()).await;
    let keys = keys();
    // The PRODUCTION registration bound (10 s, the connector's
    // `DEFAULT_REQUEST_TIMEOUT`): the 3 s probe spacing releases the held
    // header well inside it (`connect_client` pins a 5 s bound, so this case
    // calls the one real constructor directly).
    let mut client = SignalClient::connect_with_socket_source(
        &format!("http://{addr}"),
        GrpcTransport::Plaintext,
        Duration::from_secs(5),
        Duration::from_secs(10),
        keys,
        socket_source(1),
        addr,
    )
    .await
    .expect("protected signal connect");

    let started = std::time::Instant::now();
    client
        .register()
        .await
        .expect("the registration probe makes the proxy release the header");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(10),
        "registration must succeed inside the bounded wait, took {elapsed:?}"
    );
    // Only the probes sent while registration was pending: the first one
    // released the header, and the 3 s spacing bounds a 10 s window to three.
    let probes = mock.self_addressed_sends();
    assert!(probes >= 1, "the registration wait must actively probe, got {probes}");
    assert!(
        probes <= 3,
        "a 10 s wait at 3 s spacing sends at most three probes, got {probes}"
    );

    // Registration is done → the probe task is gone (upstream
    // `defer stopProbes()`, grpc.go:385-391): no probe frame may follow.
    tokio::time::sleep(Duration::from_secs(3) + Duration::from_millis(500)).await;
    assert_eq!(
        mock.self_addressed_sends(),
        probes,
        "no registration probe may be sent after registration completed"
    );
}

/// The registration probe is SPACED, not a flood: a stream whose header never
/// arrives is probed at most three times during the 10 s wait (upstream
/// `defaultRegistrationProbeInterval` comment, grpc.go:44-51), and the
/// Timeout exit stops the probe with every other exit.
#[tokio::test(flavor = "multi_thread")]
async fn registration_probes_are_bounded_by_the_wait_window() {
    let mock = SignalMock::default();
    mock.hang_first_registration.store(true, Ordering::SeqCst);
    let (addr, _counter) = spawn_signal_mock(mock.clone()).await;
    let keys = keys();
    let mut client = SignalClient::connect_with_socket_source(
        &format!("http://{addr}"),
        GrpcTransport::Plaintext,
        Duration::from_secs(5),
        Duration::from_secs(10),
        keys,
        socket_source(1),
        addr,
    )
    .await
    .expect("protected signal connect");

    let err = client.register().await.expect_err("a held registration must time out");
    assert!(
        matches!(err, ManagementError::Timeout),
        "the bounded wait surfaces as the non-Auth Timeout class, got {err:?}"
    );
    assert_eq!(mock.hung_registrations(), 1, "the stream was accepted and held exactly once");

    let probes = mock.self_addressed_sends();
    assert!(probes >= 1, "the registration wait must actively probe, got {probes}");
    assert!(
        probes <= 3,
        "a 10 s wait at 3 s spacing sends at most three probes, got {probes}"
    );

    // The Timeout exit drops the probe with the wait: no late probe frame.
    tokio::time::sleep(Duration::from_secs(3) + Duration::from_millis(500)).await;
    assert_eq!(
        mock.self_addressed_sends(),
        probes,
        "no registration probe may be sent after the registration wait ended"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_real_handshake_exchange_and_untrusted_ca_rejected() {
    let ca = make_test_ca("signal-test-ca");
    let mock = SignalMock::default();
    let (addr, counter) = spawn_signal_mock_tls(mock, &ca).await;

    let keys = keys();
    let source = socket_source(2);
    let mut client =
        connect_client(TestTransport::Tls(&ca.ca_pem), addr, keys.clone(), source.clone()).await;
    assert_eq!(source.taken(), 1);
    wait_accept(&counter, 1).await;
    assert_eq!(counter.accepted(), 1);

    let mut reg = client.register().await.expect("register over TLS");
    client.send_heartbeat().await.expect("heartbeat over TLS");
    let env = recv(&mut reg.inbound).await;
    let msg = client.decrypt_envelope(&env).expect("open over TLS");
    assert_eq!(msg.kind, body::Type::Heartbeat);

    // untrusted CA: the dial consumes a protected socket, then the TLS
    // handshake fails — a transport class, fail-closed (no plaintext
    // fallback). A fresh key pair avoids shadowing `keys`.
    let other = make_test_ca("unrelated-ca");
    let source2 = socket_source(1);
    let err = SignalClient::connect_with_socket_source(
        &format!("https://{addr}"),
        GrpcTransport::Tls(GrpcTlsConfig::new(vec![other.ca_pem.clone().into_bytes()])),
        Duration::from_secs(5),
        Duration::from_secs(5),
        EnvelopeKeyPair::generate().expect("keys"),
        source2.clone(),
        addr,
    )
    .await
    .expect_err("untrusted CA must fail");
    assert!(
        matches!(err, ManagementError::Network(_)),
        "TLS failure is Network class, got {err:?}"
    );
    assert_eq!(source2.taken(), 1, "the failed dial still re-protected");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_reconnect_takes_a_fresh_protected_socket_and_exhaustion_fails_closed() {
    let mock = SignalMock::default();
    let (addr, counter) = spawn_signal_mock(mock).await;
    let keys = keys();
    // exactly TWO pre-protected sockets: two dials, then fail-closed
    let source = socket_source(2);

    let mut client =
        connect_client(TestTransport::Plain, addr, keys.clone(), source.clone()).await;
    let mut reg1 = client.register().await.expect("first stream");
    assert_eq!(source.taken(), 1, "one fd per dial");
    wait_accept(&counter, 1).await;
    assert_eq!(counter.accepted(), 1, "one accept per provided socket");

    // the transport dies (server-side kill) → the frame source reports it
    counter.kill_all_connections();
    wait_dead(&mut reg1.inbound).await;

    // PROBE: hyper's pool may still hold the half-dead connection entry;
    // this tolerated attempt absorbs that stale-entry failure (or, if the
    // pool was already clean, re-dials). Either way the register below is
    // then deterministic — exactly what the session's retry loop does in
    // production.
    let _ = client.register().await;

    // reconnect: a FRESH protected socket, a FRESH server connection
    let mut reg2 = client.register().await.expect("reconnect re-registers");
    // exactly one NEW server connection for the reconnect (the accept event
    // is polled asynchronously, so wait rather than read-and-race); the
    // probe above may itself have re-dialed — accept count is what counts
    // real connections
    wait_accept(&counter, 2).await;
    assert!(
        source.taken() >= 2,
        "every reconnect re-protects (N3-7 parity): the re-dial took a fresh fd"
    );
    // the new stream really works: a self-addressed candidate through the
    // unary Send (the registered stream itself carries no client frames)
    let m = client.build_message(
        &keys.public_key_base64(),
        body::Type::Candidate,
        "post-reconnect",
        0,
        None,
        None,
    );
    client.send(&m).await.expect("send on re-registered channel");
    let env = recv(&mut reg2.inbound).await;
    assert_eq!(client.decrypt_envelope(&env).expect("open").payload, "post-reconnect");

    // provider exhausted → fail closed: the register fails and NO
    // unprotected connection reaches the server. The surfaced class for a
    // failed re-dial inside a live channel is Canceled/Request ("operation
    // was canceled") or Network — the fail-closed PROOF is the counters.
    counter.kill_all_connections();
    wait_dead(&mut reg2.inbound).await;
    let err = client.register().await.expect_err("no socket left");
    assert!(
        matches!(
            err,
            ManagementError::Request { .. }
                | ManagementError::Network(_)
                | ManagementError::Server { .. }
        ),
        "exhausted provider dials must fail closed (retryable class), got {err:?}"
    );
    assert_eq!(source.taken(), 2, "the seed was fully consumed, nothing more");
    assert_eq!(source.pending(), 0);
    assert_eq!(counter.accepted(), 2, "no unprotected dial reached the server");
}

/// The hang-guard fuse for reconnect/kill waits: generous so a fully loaded
/// parallel `cargo test` run never trips it spuriously, finite so a SILENT
/// stall still fails loudly instead of hanging the suite forever (this test
/// once hung 22 minutes on a blocked `stream.message().await`).
const FUSE: Duration = Duration::from_secs(60);

/// Bounded wait until the listener has accepted `n` connections (the accept
/// event is delivered asynchronously to the client's connect(2)). HANG
/// GUARD, not a latency assertion.
async fn wait_accept(counter: &signal_mock::CountingListener, n: usize) {
    let deadline = std::time::Instant::now() + FUSE;
    while counter.accepted() < n {
        assert!(
            std::time::Instant::now() <= deadline,
            "deadline waiting for accept #{n}"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// The frame source of a killed transport: EOF or a transport status —
/// bounded wait (the FIN/RST needs a moment to cross the loopback). HANG
/// GUARD, not a latency assertion.
///
/// The deadline check below can only fire while FRAMES KEEP ARRIVING; a
/// silently blocked `stream.message().await` (no frames, no EOF, no error)
/// would hang this loop forever. Each individual read is therefore wrapped
/// in `timeout(FUSE, ..)`: complete silence for FUSE fails with context
/// instead of hanging the suite. (If this ever fires it means the kill path
/// lost its wake-up — EOF/error never crossed — which would be a mock or
/// client defect, not a latency problem: a 60s stall on a loopback kill is
/// not a working transport.)
async fn wait_dead(stream: &mut Streaming<EncryptedMessage>) {
    let deadline = std::time::Instant::now() + FUSE;
    loop {
        match tokio::time::timeout(FUSE, stream.message()).await {
            Err(_elapsed) => panic!(
                "wait_dead: total silence for {FUSE:?} — the killed transport \
                 delivered neither EOF, an error, nor frames (silent hang guard)"
            ),
            Ok(Ok(None)) => return,     // clean EOF
            Ok(Err(_status)) => return, // transport error
            Ok(Ok(Some(_frame))) => {
                assert!(
                    std::time::Instant::now() <= deadline,
                    "stream kept delivering after the transport kill"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_provider_fails_closed_with_no_unprotected_dial() {
    let mock = SignalMock::default();
    let (addr, counter) = spawn_signal_mock(mock).await;
    let source = Arc::new(ProtectedSocketFdSource::new_with_fd(-1).unwrap());
    let err = SignalClient::connect_with_socket_source(
        &format!("http://{addr}"),
        GrpcTransport::Plaintext,
        Duration::from_secs(5),
        Duration::from_secs(5),
        keys(),
        source.clone(),
        addr,
    )
    .await
    .expect_err("empty provider must refuse to dial");
    assert!(matches!(err, ManagementError::Network(_)), "got {err:?}");
    assert_eq!(source.taken(), 0);
    assert_eq!(counter.accepted(), 0, "nothing may leave without protect");
}
