// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # relay — NetBird relay wire-format codec (N13 increment A)
//!
//! Byte-exact implementation of the relay client protocol frames
//! (`docs/relay-client-spec-20260914.md`, the sole implementation basis;
//! upstream anchor NetBird `791401060d2b`, `shared/relay/messages/message.go`).
//! Pure codec: no I/O, no clocks, no sockets — the WS transport lives in
//! [`crate::ws`], the connection state machine is a later increment.
//!
//! ## Wire shape (spec §2)
//!
//! Every frame = `[version 0x01][msg type 1B][body…]`. There are NO length
//! prefixes and NO multi-byte numeric fields (spec §2.1/§9.2): one relay
//! frame travels as exactly one binary WebSocket message (spec §2.6), so the
//! WS layer is what delimits frames — this codec only validates the sizes.
//!
//! | frame | type | body |
//! |---|---|---|
//! | Auth (C→S) | 6 | `[magic 4B][peerID 36B][token binary N B]` (§3.1) |
//! | AuthResponse (S→C) | 7 | `[instanceURL ASCII, ≥1B]` (§3.4) |
//! | Transport | 3 | `[peerID 36B][payload]` (§2.5; on the wire the 36B field is the SENDER id after the server rewrites it, §4.2) |
//! | Close | 4 | none (2B total) |
//! | HealthCheck | 5 | none (2B total) — oracle-confirmed live bytes `01 05` (`docs/n13-oracle-registration-20260914.md` §2) |
//! | Subscribe/Unsubscribe/PeersOnline/PeersWentOffline | 8/9/10/11 | `N × 36B peerID`, N ≥ 1, ≤ 244 ids/frame (§2.5) |
//!
//! Types 0/1/2 (Unknown/Hello/HelloResponse) are illegal wire values;
//! decoding one yields [`RelayError::UnknownType`] so the caller can decide
//! drop-and-continue (client behavior, `client.go:574-579`) vs abort.
//!
//! ## peerID (spec §3.2)
//!
//! `peerID = "sha-" (4 ASCII bytes) || SHA256(UTF8(wgPublicKey base64 STRING)) (32 raw bytes)`
//! — 36 RAW bytes on the wire, no base64 anywhere in the frame (spec §9.1).
//! The base64 form ("sha-" + base64 of the 32-byte hash) is the human-readable
//! form only ([`PeerId::readable`] / `Display`), mirroring upstream
//! `id.go:20-22` and the oracle log line `… for peer: sha-…`.
//!
//! SHA-256 comes from [`crate::util::sha256`] — the hand-written FIPS 180-4
//! implementation this crate already trusts for ledger digests. The N13 plan
//! named `ring::digest` ("依赖链已有"), but ring is only a TRANSITIVE
//! dependency here and the frozen manifest/lockfile may not change, so
//! `use ring::…` is impossible within this increment's file scope. Same
//! conclusion as the hand-written STUN codec (`stun.rs`): zero new crates,
//! correctness pinned by golden vectors (this module pins the peerID vector
//! cross-checked against the host `sha256sum`).
//!
//! ## Token (spec §3.3) — assembly only, no verification
//!
//! `[algo 0x01][raw HMAC-SHA256 signature 32B][ASCII payload]`. The client
//! base64-decodes management's `token_signature` (StdEncoding, padded) into
//! the raw 32 bytes and concatenates; it never computes or verifies the HMAC.
//!
//! ## Sensitive discipline
//!
//! The token signature and payload never appear in `Debug`/`Display`/logs —
//! [`AuthToken`]'s `Debug` prints shape/lengths only. Error payloads are
//! static shape tokens or lengths, never content. Tests use fabricated
//! values only.
//!
//! ## Protocol v2 (peer-auth L4; upstream `shared/relay/messages/message.go`
//! @v0.84.0)
//!
//! Version 1 is the legacy layout above and stays byte-for-byte unchanged.
//! A client that presents a Management-issued **bound token** advertises
//! [`PROTOCOL_V2`]; Auth then becomes an envelope
//! (`MarshalAuthEnvelope`, `message.go:341-366`):
//!
//! ```text
//! v2 Auth:  [ver=2][type=6][magic 4B][peerID 36B][tokenLen u16be][token][ext TLV…]
//! v2 AuthR: [ver][type=7][addrLen u16be][addr][ext TLV…]
//! ext entry: type u8 || length u16be || value[length]
//!   type 1 (proof) value = ts u64be || sig 64B || hostname
//! ```
//!
//! The version byte is **connection state**, not a constant: after the
//! handshake every frame carries the version the server selected
//! (`SelectVersion(advertised, supported) = min`, `message.go:231-237`), so
//! decode takes the selected [`ProtocolVersion`] and rejects anything else
//! (`ValidateConnectionVersion`, `message.go:264-274`). [`Frame::decode`]
//! remains the strict v1 entry point used by the pre-v2 callers; v2 callers
//! use [`Frame::decode_with_version`] / [`Frame::decode_auth_response`].
//!
//! ## Size ceilings (spec §2.4; upstream `message.go:13-17`) — encode AND decode
//!
//! Auth total ≤ [`MAX_HANDSHAKE_SIZE`] = 8192 (the v0.81.4-era 212 is gone:
//! the v2 envelope alone is ≥ 260 bytes), AuthResponse total ≤ 8192, every
//! other frame ≤ 8820. Version 1 keeps its own, still 8192-bounded, token
//! payload ceiling [`AUTH_TOKEN_MAX_LEN`]; v2 token lengths are governed by
//! the frame ceiling instead (the token is 141 fixed bytes), never by the
//! legacy 137-byte payload arithmetic.
//! All failures are typed [`RelayError`] values; nothing here panics or
//! truncates silently (fail-closed, per the N13 increment plan).

use std::fmt;

use crate::peer_auth::{ALGO_ED25519, AUTH_TOKEN_SIZE};

// ---------------------------------------------------------------------------
// constants (spec §2.2/§2.3/§2.4; upstream shared/relay/messages/message.go)
// ---------------------------------------------------------------------------

/// Protocol version byte of the legacy client without a bound token
/// (`CurrentProtocolVersion`, `message.go:19-21`).
pub const PROTOCOL_VERSION: u8 = 0x01;
/// Wire version 1 (`ProtocolV1`): legacy HMAC Auth, no envelope.
pub const PROTOCOL_V1: u8 = 0x01;
/// Wire version 2 (`ProtocolV2`): length-prefixed token + extension area.
/// Advertised ONLY by a client presenting a bound token (`message.go:21-24`).
pub const PROTOCOL_V2: u8 = 0x02;

/// Frame type bytes (spec §2.2 full table). 0/1/2 are illegal on the wire
/// (Unknown / deleted Hello / HelloResponse) and never constructed here.
pub const MSG_TRANSPORT: u8 = 3;
pub const MSG_CLOSE: u8 = 4;
pub const MSG_HEALTH_CHECK: u8 = 5;
pub const MSG_AUTH: u8 = 6;
pub const MSG_AUTH_RESPONSE: u8 = 7;
pub const MSG_SUBSCRIBE_PEER_STATE: u8 = 8;
pub const MSG_UNSUBSCRIBE_PEER_STATE: u8 = 9;
pub const MSG_PEERS_ONLINE: u8 = 10;
pub const MSG_PEERS_WENT_OFFLINE: u8 = 11;

/// Auth-frame magic (`magicHeader`, `message.go:56`); appears ONLY in Auth.
pub const MAGIC: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

/// Auth frame total-length ceiling (`MaxHandshakeSize`, `message.go:13-15`;
/// 8192 since v0.82.0 — v0.81.4's 212 cannot hold the 260-byte v2 envelope).
pub const MAX_HANDSHAKE_SIZE: usize = 8192;
/// AuthResponse total-length ceiling (`MaxHandshakeRespSize`).
pub const MAX_HANDSHAKE_RESP_SIZE: usize = 8192;
/// Runtime frame total-length ceiling (`MaxMessageSize`).
pub const MAX_MESSAGE_SIZE: usize = 8820;

/// peerID wire size = 4-byte `"sha-"` prefix + 32-byte SHA-256 (`id.go`).
pub const PEER_ID_SIZE: usize = 36;
/// peerID ASCII prefix (`prefixLength=4`, `id.go:9-18`).
pub const PEER_ID_PREFIX: &[u8; 4] = b"sha-";

/// 2-byte proto header shared by every frame.
pub const HEADER_LEN: usize = 2;

/// Peer-state frames carry `N × 36B` ids, chunked so a frame stays ≤ 8820
/// (`(8820-2)/36 = 244`, spec §2.5).
pub const MAX_PEERS_PER_FRAME: usize = (MAX_MESSAGE_SIZE - HEADER_LEN) / PEER_ID_SIZE;

/// Auth token PAYLOAD ceiling: `[algo 1B][sig 32B][payload M B]` inside
/// `2+4+36+len(token) ≤ MAX_HANDSHAKE_SIZE` ⇒ M ≤ 8117 (spec §2.6
/// arithmetic). V1 ONLY: the v2 token is a fixed 141-byte opaque blob and is
/// never trimmed to this ceiling (spec §3.2/§3.3).
pub const AUTH_TOKEN_MAX_LEN: usize =
    MAX_HANDSHAKE_SIZE - HEADER_LEN - MAGIC.len() - PEER_ID_SIZE - 1 - TOKEN_SIGNATURE_LEN;

/// Auth token algorithm byte: `AuthAlgoHMACSHA256 = 1` (`v2/algo.go:8-11`).
pub const TOKEN_ALGO_HMAC_SHA256: u8 = 0x01;

/// Raw HMAC-SHA256 signature size (`v2/algo.go:33-39`).
pub const TOKEN_SIGNATURE_LEN: usize = 32;

/// Extension-entry header: `type u8 || length u16be` (`wire.go:25-29`).
pub const EXT_HEADER_LEN: usize = 3;
/// Extension entry type carrying the peer-auth proof (`extTypeProof = 1`,
/// `wire.go:26`).
pub const EXT_TYPE_PROOF: u8 = 1;
/// Proof timestamp size (`u64be` Unix seconds, `wire.go:30`).
pub const PROOF_TS_LEN: usize = 8;
/// Ed25519 proof signature size (`wire.go:32`, `ed25519.SignatureSize`).
pub const PROOF_SIG_LEN: usize = 64;

/// v2 Auth fixed layout ends after `[ver][type][magic 4B][peerID 36B]`;
/// the `tokenLen u16be` field starts here (`offsetAuthTokenLen`,
/// `message.go:38-50`).
pub const AUTH_V2_OFFSET_TOKEN_LEN: usize = HEADER_LEN + MAGIC.len() + PEER_ID_SIZE;
/// First token byte of a v2 Auth envelope (`offsetAuthToken`).
pub const AUTH_V2_OFFSET_TOKEN: usize = AUTH_V2_OFFSET_TOKEN_LEN + 2;
/// First address byte of a v2 AuthResponse envelope (`offsetAuthRespAddr`).
pub const AUTH_RESP_V2_OFFSET_ADDR: usize = HEADER_LEN + 2;
/// Minimum legal v2 Auth frame (spec §3.2): 44 fixed + 141 token + one proof
/// TLV (3 header + 8 ts + 64 sig + empty host) = 260 bytes.
pub const AUTH_V2_MIN_FRAME_LEN: usize = AUTH_V2_OFFSET_TOKEN
    + AUTH_TOKEN_SIZE
    + EXT_HEADER_LEN
    + PROOF_TS_LEN
    + PROOF_SIG_LEN;

// ---------------------------------------------------------------------------
// ProtocolVersion — connection state, not a constant (message.go:21-26)
// ---------------------------------------------------------------------------

/// Relay wire protocol version carried in the first byte of every frame.
///
/// `V1` is the legacy layout; `V2` is the auth-envelope layout. The
/// advertised version is chosen by the credential form (legacy token ⇒ 1,
/// bound token ⇒ 2) and the connection then uses the version the server
/// selects (`min(advertised, supported)`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProtocolVersion {
    /// Legacy: `[ver=1]` on every frame, HMAC token, no extension area.
    V1,
    /// Peer-auth envelope: length-prefixed token + extension TLV area.
    V2,
}

impl ProtocolVersion {
    /// The wire byte of this version.
    pub const fn byte(self) -> u8 {
        match self {
            ProtocolVersion::V1 => PROTOCOL_V1,
            ProtocolVersion::V2 => PROTOCOL_V2,
        }
    }

    /// Parse a wire version byte; unknown versions are `None` (fail-closed).
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            PROTOCOL_V1 => Some(ProtocolVersion::V1),
            PROTOCOL_V2 => Some(ProtocolVersion::V2),
            _ => None,
        }
    }
}

impl fmt::Debug for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "V{}", self.byte())
    }
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}", self.byte())
    }
}

/// The version both sides support (`SelectVersion`, `message.go:231-237`).
pub fn select_version(advertised: ProtocolVersion, supported: ProtocolVersion) -> ProtocolVersion {
    if advertised.byte() < supported.byte() {
        advertised
    } else {
        supported
    }
}

// ---------------------------------------------------------------------------
// errors — static shape tokens / lengths only, never token content
// ---------------------------------------------------------------------------

/// Typed failure for every encode/decode path. Fail-closed: no panic, no
/// silent truncation, and no variant carries token content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayError {
    /// Buffer ends inside a fixed-layout region (`what` names the region).
    Truncated(&'static str),
    /// Header version byte is not the version selected for this connection
    /// (carries the observed byte).
    BadVersion(u8),
    /// Type byte is 0/1/2 or beyond the §2.2 table (carries the byte).
    UnknownType(u8),
    /// Auth magic ≠ [`MAGIC`].
    BadMagic,
    /// 36-byte id field malformed (`reason`: length / prefix).
    BadPeerId(&'static str),
    /// Peer-id list invalid (spec requires N ≥ 1, ids multiple of 36B).
    BadPeerList(&'static str),
    /// Token assembly/parse failure; `reason` is a static shape token.
    BadToken(&'static str),
    /// v2 envelope `tokenLen u16be` is zero or points past the frame
    /// (`ErrInvalidTokenLength`, `message.go:527-529`).
    BadTokenLength(usize),
    /// Decoded token signature is not exactly [`TOKEN_SIGNATURE_LEN`] bytes.
    TokenSignatureLength(usize),
    /// Auth extension area malformed (`wire.go:47-74`); `reason` is a static
    /// shape token. A malformed area must be refused — never treated as the
    /// legacy "no proof" case.
    BadExtension(&'static str),
    /// AuthResponse instance URL invalid (spec: ≥1 ASCII byte).
    BadInstanceUrl(&'static str),
    /// Body-less frame (Close/HealthCheck) carried trailing bytes.
    UnexpectedBody,
    /// A decoded frame is not of the type the caller asked for (carries the
    /// observed type byte).
    UnexpectedType(u8),
    /// Frame exceeds its ceiling (`limit` = the exact spec ceiling).
    FrameTooLarge { limit: usize, got: usize },
}

impl fmt::Display for RelayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RelayError::Truncated(what) => write!(f, "relay frame truncated in {what}"),
            RelayError::BadVersion(v) => {
                write!(f, "relay frame version {v:#04x} is not the selected version")
            }
            RelayError::UnknownType(t) => write!(f, "relay frame type {t} not in §2.2 table"),
            RelayError::BadMagic => write!(f, "relay auth magic mismatch"),
            RelayError::BadPeerId(reason) => write!(f, "relay peer id invalid: {reason}"),
            RelayError::BadPeerList(reason) => write!(f, "relay peer list invalid: {reason}"),
            RelayError::BadToken(reason) => write!(f, "relay token invalid: {reason}"),
            RelayError::BadTokenLength(n) => {
                write!(f, "relay v2 token length {n} is zero or exceeds the frame")
            }
            RelayError::TokenSignatureLength(n) => {
                write!(f, "relay token signature is {n} bytes, want 32")
            }
            RelayError::BadExtension(reason) => {
                write!(f, "relay auth extension invalid: {reason}")
            }
            RelayError::BadInstanceUrl(reason) => write!(f, "relay instance url invalid: {reason}"),
            RelayError::UnexpectedBody => write!(f, "relay body-less frame carried extra bytes"),
            RelayError::UnexpectedType(t) => {
                write!(f, "relay frame type {t} is not the expected message type")
            }
            RelayError::FrameTooLarge { limit, got } => {
                write!(f, "relay frame is {got} bytes, ceiling {limit}")
            }
        }
    }
}

impl std::error::Error for RelayError {}

// ---------------------------------------------------------------------------
// PeerId
// ---------------------------------------------------------------------------

/// Raw 36-byte relay peer id: `"sha-"` + SHA-256 of the WireGuard public-key
/// base64 string (spec §3.2). Never base64 on the wire.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PeerId([u8; PEER_ID_SIZE]);

impl PeerId {
    /// Derive the peer id from the WireGuard public key in its base64 STRING
    /// form (upstream `connect.go:425` hashes `PublicKey().String()`, i.e.
    /// the ASCII bytes of the base64 text — not the decoded key bytes).
    pub fn from_wg_pubkey_string(pub_key_b64: &str) -> Self {
        let hash = crate::util::sha256(pub_key_b64.as_bytes());
        let mut id = [0u8; PEER_ID_SIZE];
        id[..PEER_ID_PREFIX.len()].copy_from_slice(PEER_ID_PREFIX);
        id[PEER_ID_PREFIX.len()..].copy_from_slice(&hash);
        PeerId(id)
    }

    /// Adopt 36 wire bytes, validating length and the `"sha-"` prefix.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, RelayError> {
        if bytes.len() != PEER_ID_SIZE {
            return Err(RelayError::BadPeerId("length"));
        }
        let mut id = [0u8; PEER_ID_SIZE];
        id.copy_from_slice(bytes);
        if &id[..PEER_ID_PREFIX.len()] != PEER_ID_PREFIX {
            return Err(RelayError::BadPeerId("prefix"));
        }
        Ok(PeerId(id))
    }

    /// Raw wire bytes.
    pub fn as_bytes(&self) -> &[u8; PEER_ID_SIZE] {
        &self.0
    }

    /// Human-readable form (`id.go:20-22`): `"sha-"` + base64(StdEncoding) of
    /// the 32-byte hash. FOR LOGS ONLY — never sent on the wire (spec §9.1).
    pub fn readable(&self) -> String {
        format!("sha-{}", crate::util::base64(&self.0[PEER_ID_PREFIX.len()..]))
    }
}

impl fmt::Display for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.readable())
    }
}

/// Log-shaped debug: `PeerId(sha-<base64>)` — the same form upstream logs
/// (`client.go:662`), not a raw 36-byte array dump.
impl fmt::Debug for PeerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PeerId({})", self.readable())
    }
}

// ---------------------------------------------------------------------------
// AuthToken — assembly only; content never printed
// ---------------------------------------------------------------------------

/// Relay auth token in its wire binary form (spec §3.3):
/// `[algo 0x01][raw HMAC-SHA256 signature 32B][ASCII payload]`.
///
/// Assembled from management's `token_payload` (ASCII Unix-seconds string)
/// and `token_signature` (base64 StdEncoding, padded) exactly like upstream
/// `auth/hmac/store.go:18-38`. This type ASSEMBLES and length-checks only —
/// it neither computes nor verifies the HMAC (spec-conformant: the server
/// verifies at handshake; the client never sees the key).
#[derive(Clone, PartialEq, Eq)]
pub struct AuthToken {
    signature: [u8; TOKEN_SIGNATURE_LEN],
    payload: Vec<u8>,
}

impl AuthToken {
    /// Assemble from the management-relayed strings (`RelayServers`
    /// `token_payload`/`token_signature`, `network_map.rs`).
    ///
    /// Checks (fail-closed, spec §2.6/§3.3): signature base64-decodes to
    /// exactly 32 raw bytes; payload is non-empty ASCII and fits the Auth
    /// frame ceiling (≤ [`AUTH_TOKEN_MAX_LEN`] bytes).
    pub fn from_management(token_payload: &str, token_signature_b64: &str) -> Result<Self, RelayError> {
        use base64::Engine as _;
        let payload = token_payload.as_bytes();
        if payload.is_empty() {
            return Err(RelayError::BadToken("payload-empty"));
        }
        if !token_payload.is_ascii() {
            return Err(RelayError::BadToken("payload-not-ascii"));
        }
        if payload.len() > AUTH_TOKEN_MAX_LEN {
            return Err(RelayError::BadToken("payload-too-long"));
        }
        let sig = base64::engine::general_purpose::STANDARD
            .decode(token_signature_b64)
            .map_err(|_| RelayError::BadToken("signature-not-base64"))?;
        let signature: [u8; TOKEN_SIGNATURE_LEN] = sig
            .as_slice()
            .try_into()
            .map_err(|_| RelayError::TokenSignatureLength(sig.len()))?;
        Ok(AuthToken { signature, payload: payload.to_vec() })
    }

    /// Parse the token body of a received Auth frame: `[algo][32B sig][payload]`.
    pub fn from_wire(token_bytes: &[u8]) -> Result<Self, RelayError> {
        let fixed = 1 + TOKEN_SIGNATURE_LEN;
        if token_bytes.len() < fixed {
            return Err(RelayError::Truncated("auth-token"));
        }
        if token_bytes[0] != TOKEN_ALGO_HMAC_SHA256 {
            return Err(RelayError::BadToken("unknown-algo"));
        }
        let payload = &token_bytes[fixed..];
        if payload.is_empty() {
            return Err(RelayError::BadToken("payload-empty"));
        }
        if !payload.is_ascii() {
            return Err(RelayError::BadToken("payload-not-ascii"));
        }
        if payload.len() > AUTH_TOKEN_MAX_LEN {
            return Err(RelayError::BadToken("payload-too-long"));
        }
        let mut signature = [0u8; TOKEN_SIGNATURE_LEN];
        signature.copy_from_slice(&token_bytes[1..fixed]);
        Ok(AuthToken { signature, payload: payload.to_vec() })
    }

    /// Full wire bytes: `[algo 0x01][signature 32B][payload]`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1 + TOKEN_SIGNATURE_LEN + self.payload.len());
        out.push(TOKEN_ALGO_HMAC_SHA256);
        out.extend_from_slice(&self.signature);
        out.extend_from_slice(&self.payload);
        out
    }

    /// Token wire length (`1 + 32 + payload`).
    pub fn wire_len(&self) -> usize {
        1 + TOKEN_SIGNATURE_LEN + self.payload.len()
    }
}

/// REDACTED debug (sensitive discipline): shape and lengths only — never the
/// signature bytes, payload bytes, or any encoding of them.
impl fmt::Debug for AuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthToken")
            .field("algo", &TOKEN_ALGO_HMAC_SHA256)
            .field("signature", &"<32 bytes redacted>")
            .field("payload_len", &self.payload.len())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// BoundAuthToken — Management-issued peer-auth token, opaque bytes
// ---------------------------------------------------------------------------

/// Byte offset of the `expiry u64be` field inside a bound token:
/// `algo 1 + signature 64 + keyID 4` (`token.go:20-30`).
pub const BOUND_TOKEN_OFFSET_EXPIRY: usize = 1 + 64 + 4;

/// Management-issued, peer-auth **bound** token (`shared/peerauth/token.go`,
/// spec §1.3): exactly [`AUTH_TOKEN_SIZE`] (141) opaque bytes laid out as
/// `[algo=2][sig 64B][keyID u32be][expiry u64be][wgPub 32B][authPub 32B]`.
///
/// The relay client neither verifies nor interprets this token: it presents
/// the bytes verbatim in a v2 Auth envelope (`tokenLen` prefix, spec §3.1)
/// and signs them into its proof. Construction therefore validates ONLY the
/// length and `algo == 2` — deliberately NOT
/// [`AuthToken::from_wire`]'s `algo == 1` rule (`relay.rs:291` pre-L4),
/// because a bound token can never be a legacy HMAC token (`token.go:17-20`).
#[derive(Clone, PartialEq, Eq)]
pub struct BoundAuthToken {
    bytes: [u8; AUTH_TOKEN_SIZE],
}

impl BoundAuthToken {
    /// Adopt a Management-issued token blob. Fail-closed on any length other
    /// than 141 and on any algorithm byte other than 2 (legacy `algo=1` is
    /// never accepted here).
    pub fn from_bytes(raw: &[u8]) -> Result<Self, RelayError> {
        if raw.len() != AUTH_TOKEN_SIZE {
            return Err(RelayError::BadToken("length"));
        }
        if raw[0] != ALGO_ED25519 {
            return Err(RelayError::BadToken("algo"));
        }
        let mut bytes = [0u8; AUTH_TOKEN_SIZE];
        bytes.copy_from_slice(raw);
        Ok(BoundAuthToken { bytes })
    }

    /// Raw wire bytes (the same blob that went through
    /// [`crate::network_map::RelayServers::auth_token`]).
    pub fn as_bytes(&self) -> &[u8; AUTH_TOKEN_SIZE] {
        &self.bytes
    }

    /// Owned copy for frame assembly.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.bytes.to_vec()
    }

    /// Token wire length (always [`AUTH_TOKEN_SIZE`]).
    pub fn wire_len(&self) -> usize {
        AUTH_TOKEN_SIZE
    }

    /// Expiry second from the payload's `u64be` field (`token.go:25-29`).
    ///
    /// This is the client's own fail-closed "do not dial an expired token"
    /// gate, mirroring the legacy payload parse in
    /// [`crate::relay_client::token_expiry_unix`]. It reads the field WITHOUT
    /// verifying the token signature — verification is the server's job (it
    /// holds the Management public key; the peer holds none).
    pub fn expiry_unix(&self) -> u64 {
        let field: [u8; 8] = self.bytes[BOUND_TOKEN_OFFSET_EXPIRY..BOUND_TOKEN_OFFSET_EXPIRY + 8]
            .try_into()
            .expect("fixed 8-byte expiry field");
        u64::from_be_bytes(field)
    }
}

/// REDACTED debug (sensitive discipline): shape and expiry only — never the
/// token signature, key material or payload bytes.
impl fmt::Debug for BoundAuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundAuthToken")
            .field("algo", &ALGO_ED25519)
            .field("len", &AUTH_TOKEN_SIZE)
            .field("signature", &"<64 bytes redacted>")
            .field("expiry_unix", &self.expiry_unix())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Extension area — TLV entries, proof entry (upstream shared/peerauth/wire.go)
// ---------------------------------------------------------------------------

/// One peer-auth proof as carried in the Auth extension area (spec §3.2,
/// `wire.go:26-43`).
///
/// `host` is the CANONICAL hostname the peer dialed (`NormalizeHostname`,
/// `proof.go:86-107`): lower-case, no trailing dot, IP in canonical form.
/// The signature is over the proof message built by
/// [`crate::peer_auth::build_proof_message`] with `service = 1` (Relay).
#[derive(Clone, PartialEq, Eq)]
pub struct RelayProof {
    /// Unix seconds (`u64be`).
    pub timestamp_secs: u64,
    /// Ed25519 signature over the proof message (`[u8; 64]`).
    pub signature: [u8; PROOF_SIG_LEN],
    /// Canonical hostname the peer dialed.
    pub host: String,
}

/// Signature bytes are public, but keep `Debug` to shape only — one proof is
/// never useful to print, and the same discipline as tokens applies.
impl fmt::Debug for RelayProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayProof")
            .field("timestamp_secs", &self.timestamp_secs)
            .field("host", &self.host)
            .field("signature", &"<64 bytes>")
            .finish()
    }
}

/// Encode one proof as an extension TLV entry (`MarshalRelayExtension`,
/// `wire.go:31-43`): `type=1 || valueLen u16be || ts u64be || sig 64B || host`.
pub fn encode_proof_extension(proof: &RelayProof) -> Result<Vec<u8>, RelayError> {
    let value_len = PROOF_TS_LEN + PROOF_SIG_LEN + proof.host.len();
    if value_len > u16::MAX as usize {
        return Err(RelayError::BadExtension("value-too-long"));
    }
    let mut out = Vec::with_capacity(EXT_HEADER_LEN + value_len);
    out.push(EXT_TYPE_PROOF);
    out.extend_from_slice(&(value_len as u16).to_be_bytes());
    out.extend_from_slice(&proof.timestamp_secs.to_be_bytes());
    out.extend_from_slice(&proof.signature);
    out.extend_from_slice(proof.host.as_bytes());
    Ok(out)
}

/// Decode the proof from an extension area (`UnmarshalRelayExtension`,
/// `wire.go:47-74`).
///
/// `Ok(None)` means the area carries no proof entry: the upstream "legacy
/// client" signal (`ErrNoProof`). Entries of unknown type are skipped
/// (forward compatibility). Any structural damage is `Err`, because a
/// malformed area must be REFUSED — treating it as legacy would let a
/// truncated proof downgrade to the HMAC path (`wire.go:73` comment).
pub fn decode_proof_extension(ext: &[u8]) -> Result<Option<RelayProof>, RelayError> {
    let mut rest = ext;
    while !rest.is_empty() {
        if rest.len() < EXT_HEADER_LEN {
            return Err(RelayError::BadExtension("truncated-header"));
        }
        let entry_type = rest[0];
        let value_len = u16::from_be_bytes([rest[1], rest[2]]) as usize;
        if rest.len() - EXT_HEADER_LEN < value_len {
            return Err(RelayError::BadExtension("truncated-value"));
        }
        let value = &rest[EXT_HEADER_LEN..EXT_HEADER_LEN + value_len];
        rest = &rest[EXT_HEADER_LEN + value_len..];
        if entry_type != EXT_TYPE_PROOF {
            continue;
        }
        if value_len < PROOF_TS_LEN + PROOF_SIG_LEN {
            return Err(RelayError::BadExtension("proof-short"));
        }
        let timestamp_secs = u64::from_be_bytes(
            value[..PROOF_TS_LEN].try_into().expect("fixed 8-byte timestamp"),
        );
        let mut signature = [0u8; PROOF_SIG_LEN];
        signature.copy_from_slice(&value[PROOF_TS_LEN..PROOF_TS_LEN + PROOF_SIG_LEN]);
        let host = std::str::from_utf8(&value[PROOF_TS_LEN + PROOF_SIG_LEN..])
            .map_err(|_| RelayError::BadExtension("host-not-utf8"))?
            .to_string();
        return Ok(Some(RelayProof { timestamp_secs, signature, host }));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Frame
// ---------------------------------------------------------------------------

/// One complete relay protocol message (spec §2.5 layouts).
///
/// `Debug` is hand-written (T0 review §6, suggestion E): the v2 extension area
/// carries the proof SIGNATURE, so it is reduced to its LENGTH. `Auth`'s
/// [`AuthToken`] already has a redacted `Debug`; every other field is public
/// routing material (peer ids, instance URLs) or data-plane ciphertext.
#[derive(Clone, PartialEq, Eq)]
pub enum Frame {
    /// Client→server handshake frame (§3.1): first frame after WS connect.
    Auth { peer_id: PeerId, token: AuthToken },
    /// v2 client→server handshake (spec §3.1, `MarshalAuthEnvelope`): the
    /// bound token is length-prefixed and followed by the extension area
    /// carrying the proof TLV. Advertises [`PROTOCOL_V2`].
    AuthV2 { peer_id: PeerId, token: BoundAuthToken, ext: Vec<u8> },
    /// Server→server handshake success (§3.4): instance URL for cross-relay.
    AuthResponse { instance_url: String },
    /// v2 handshake success (spec §3.1, `AuthResponseEnvelope`):
    /// `addrLen u16be` + address + extension area.
    AuthResponseV2 { instance_url: String, ext: Vec<u8> },
    /// Data forwarding (§4.2). On RECEIVE the 36B field is the SENDER peer id
    /// (the server rewrites dstID in place); on SEND it is the destination.
    Transport { peer_id: PeerId, payload: Vec<u8> },
    /// Graceful close of the WHOLE relay connection (2B total).
    Close,
    /// Health-check keepalive (2B total; oracle live bytes `01 05`).
    HealthCheck,
    /// `N × 36B` ids, 1..=[`MAX_PEERS_PER_FRAME`] (spec §2.5).
    SubscribePeerState { peer_ids: Vec<PeerId> },
    /// Same body shape as subscribe.
    UnsubscribePeerState { peer_ids: Vec<PeerId> },
    /// Server→client online notification.
    PeersOnline { peer_ids: Vec<PeerId> },
    /// Server→client offline notification.
    PeersWentOffline { peer_ids: Vec<PeerId> },
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Frame::Auth { peer_id, token } => f
                .debug_struct("Auth")
                .field("peer_id", peer_id)
                .field("token", token)
                .finish(),
            Frame::AuthV2 { peer_id, token, ext } => f
                .debug_struct("AuthV2")
                .field("peer_id", peer_id)
                .field("token", token)
                .field("ext", &format_args!("<redacted {} bytes>", ext.len()))
                .finish(),
            Frame::AuthResponse { instance_url } => f
                .debug_struct("AuthResponse")
                .field("instance_url", instance_url)
                .finish(),
            Frame::AuthResponseV2 { instance_url, ext } => f
                .debug_struct("AuthResponseV2")
                .field("instance_url", instance_url)
                .field("ext", &format_args!("<redacted {} bytes>", ext.len()))
                .finish(),
            Frame::Transport { peer_id, payload } => f
                .debug_struct("Transport")
                .field("peer_id", peer_id)
                .field("payload", &format_args!("<{} bytes>", payload.len()))
                .finish(),
            Frame::Close => f.write_str("Close"),
            Frame::HealthCheck => f.write_str("HealthCheck"),
            Frame::SubscribePeerState { peer_ids } => {
                f.debug_struct("SubscribePeerState").field("peer_ids", peer_ids).finish()
            }
            Frame::UnsubscribePeerState { peer_ids } => f
                .debug_struct("UnsubscribePeerState")
                .field("peer_ids", peer_ids)
                .finish(),
            Frame::PeersOnline { peer_ids } => {
                f.debug_struct("PeersOnline").field("peer_ids", peer_ids).finish()
            }
            Frame::PeersWentOffline { peer_ids } => f
                .debug_struct("PeersWentOffline")
                .field("peer_ids", peer_ids)
                .finish(),
        }
    }
}

impl Frame {
    /// Frame type byte (§2.2).
    pub fn msg_type(&self) -> u8 {
        match self {
            Frame::Auth { .. } => MSG_AUTH,
            Frame::AuthV2 { .. } => MSG_AUTH,
            Frame::AuthResponse { .. } => MSG_AUTH_RESPONSE,
            Frame::AuthResponseV2 { .. } => MSG_AUTH_RESPONSE,
            Frame::Transport { .. } => MSG_TRANSPORT,
            Frame::Close => MSG_CLOSE,
            Frame::HealthCheck => MSG_HEALTH_CHECK,
            Frame::SubscribePeerState { .. } => MSG_SUBSCRIBE_PEER_STATE,
            Frame::UnsubscribePeerState { .. } => MSG_UNSUBSCRIBE_PEER_STATE,
            Frame::PeersOnline { .. } => MSG_PEERS_ONLINE,
            Frame::PeersWentOffline { .. } => MSG_PEERS_WENT_OFFLINE,
        }
    }

    /// Total wire length this frame will encode to (header included).
    pub fn wire_len(&self) -> Result<usize, RelayError> {
        match self {
            Frame::Auth { token, .. } => Ok(HEADER_LEN + MAGIC.len() + PEER_ID_SIZE + token.wire_len()),
            Frame::AuthV2 { token, ext, .. } => {
                Ok(AUTH_V2_OFFSET_TOKEN + token.wire_len() + ext.len())
            }
            Frame::AuthResponse { instance_url } => Ok(HEADER_LEN + instance_url.len()),
            Frame::AuthResponseV2 { instance_url, ext } => {
                Ok(AUTH_RESP_V2_OFFSET_ADDR + instance_url.len() + ext.len())
            }
            Frame::Transport { payload, .. } => Ok(HEADER_LEN + PEER_ID_SIZE + payload.len()),
            Frame::Close | Frame::HealthCheck => Ok(HEADER_LEN),
            Frame::SubscribePeerState { peer_ids }
            | Frame::UnsubscribePeerState { peer_ids }
            | Frame::PeersOnline { peer_ids }
            | Frame::PeersWentOffline { peer_ids } => {
                Ok(HEADER_LEN + PEER_ID_SIZE * peer_ids.len())
            }
        }
    }

    /// Protocol version this frame encodes under when the caller does not
    /// name one: the envelope variants are intrinsically v2, everything else
    /// (the legacy shapes) is v1. The session path always names the
    /// CONNECTION version explicitly ([`Frame::encode_with_version`]).
    pub fn version(&self) -> ProtocolVersion {
        match self {
            Frame::AuthV2 { .. } | Frame::AuthResponseV2 { .. } => ProtocolVersion::V2,
            _ => ProtocolVersion::V1,
        }
    }

    /// Encode to the exact wire bytes (§2.5). Size ceilings and shape rules
    /// are enforced here too — encoding is fail-closed, not a silent shim.
    pub fn encode(&self) -> Result<Vec<u8>, RelayError> {
        self.encode_with_version(self.version())
    }

    /// Encode stamped with an explicit connection version: after the
    /// handshake every frame carries the version the server selected
    /// (`UpdateTransportMsg` rewrites it per destination, `message.go:485-495`).
    ///
    /// The envelope variants only exist under v2 and the legacy ones only
    /// under v1 — a mismatched request is refused typed instead of silently
    /// producing a frame the other side cannot parse.
    pub fn encode_with_version(&self, version: ProtocolVersion) -> Result<Vec<u8>, RelayError> {
        match self {
            Frame::AuthV2 { .. } | Frame::AuthResponseV2 { .. }
                if version != ProtocolVersion::V2 =>
            {
                return Err(RelayError::BadVersion(version.byte()));
            }
            Frame::Auth { .. } | Frame::AuthResponse { .. }
                if version != ProtocolVersion::V1 =>
            {
                return Err(RelayError::BadVersion(version.byte()));
            }
            _ => {}
        }
        let mut out = Vec::new();
        out.push(version.byte());
        out.push(self.msg_type());
        match self {
            Frame::Auth { peer_id, token } => {
                let token_bytes = token.to_bytes();
                let total = out.len() + MAGIC.len() + PEER_ID_SIZE + token_bytes.len();
                if total > MAX_HANDSHAKE_SIZE {
                    return Err(RelayError::FrameTooLarge {
                        limit: MAX_HANDSHAKE_SIZE,
                        got: total,
                    });
                }
                out.extend_from_slice(&MAGIC);
                out.extend_from_slice(peer_id.as_bytes());
                out.extend_from_slice(&token_bytes);
            }
            Frame::AuthV2 { peer_id, token, ext } => {
                let token_bytes = token.to_bytes();
                let total = AUTH_V2_OFFSET_TOKEN + token_bytes.len() + ext.len();
                if total > MAX_HANDSHAKE_SIZE {
                    return Err(RelayError::FrameTooLarge {
                        limit: MAX_HANDSHAKE_SIZE,
                        got: total,
                    });
                }
                out.extend_from_slice(&MAGIC);
                out.extend_from_slice(peer_id.as_bytes());
                out.extend_from_slice(&(token_bytes.len() as u16).to_be_bytes());
                out.extend_from_slice(&token_bytes);
                out.extend_from_slice(ext);
            }
            Frame::AuthResponse { instance_url } => {
                if instance_url.is_empty() {
                    return Err(RelayError::BadInstanceUrl("empty"));
                }
                if !instance_url.is_ascii() {
                    return Err(RelayError::BadInstanceUrl("not-ascii"));
                }
                let total = out.len() + instance_url.len();
                if total > MAX_HANDSHAKE_RESP_SIZE {
                    return Err(RelayError::FrameTooLarge {
                        limit: MAX_HANDSHAKE_RESP_SIZE,
                        got: total,
                    });
                }
                out.extend_from_slice(instance_url.as_bytes());
            }
            Frame::AuthResponseV2 { instance_url, ext } => {
                if instance_url.is_empty() {
                    return Err(RelayError::BadInstanceUrl("empty"));
                }
                if !instance_url.is_ascii() {
                    return Err(RelayError::BadInstanceUrl("not-ascii"));
                }
                if instance_url.len() > u16::MAX as usize {
                    return Err(RelayError::BadInstanceUrl("length"));
                }
                let total = AUTH_RESP_V2_OFFSET_ADDR + instance_url.len() + ext.len();
                if total > MAX_HANDSHAKE_RESP_SIZE {
                    return Err(RelayError::FrameTooLarge {
                        limit: MAX_HANDSHAKE_RESP_SIZE,
                        got: total,
                    });
                }
                out.extend_from_slice(&(instance_url.len() as u16).to_be_bytes());
                out.extend_from_slice(instance_url.as_bytes());
                out.extend_from_slice(ext);
            }
            Frame::Transport { peer_id, payload } => {
                let total = out.len() + PEER_ID_SIZE + payload.len();
                if total > MAX_MESSAGE_SIZE {
                    return Err(RelayError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: total });
                }
                out.extend_from_slice(peer_id.as_bytes());
                out.extend_from_slice(payload);
            }
            Frame::Close | Frame::HealthCheck => {}
            Frame::SubscribePeerState { peer_ids }
            | Frame::UnsubscribePeerState { peer_ids }
            | Frame::PeersOnline { peer_ids }
            | Frame::PeersWentOffline { peer_ids } => {
                encode_peer_list(&mut out, peer_ids)?;
            }
        }
        Ok(out)
    }

    /// Decode one complete v1 frame from a full WS message body (§2.6: one
    /// relay frame == one binary WS message, so `buf` must hold exactly one
    /// frame — the caller passes the message bytes it read from the WS layer).
    ///
    /// Strict LEGACY entry point: the version byte must be [`PROTOCOL_V1`]
    /// and the layouts stay the pre-v2 ones byte for byte. v2-aware callers
    /// use [`Frame::decode_with_version`].
    ///
    /// Unknown/illegal type bytes come back as [`RelayError::UnknownType`]
    /// (spec §2.2: a relay CLIENT drops unknown frames and keeps the
    /// connection; deciding that drop is the caller's job, not ours).
    pub fn decode(buf: &[u8]) -> Result<Frame, RelayError> {
        Self::decode_with_version(buf, ProtocolVersion::V1)
    }

    /// Decode one frame belonging to a connection whose selected version is
    /// `selected` (`ValidateConnectionVersion`, `message.go:264-274`): the
    /// header byte must equal it, and the Auth/AuthResponse layouts follow it
    /// (v1 legacy, v2 envelope).
    pub fn decode_with_version(buf: &[u8], selected: ProtocolVersion) -> Result<Frame, RelayError> {
        if buf.len() < HEADER_LEN {
            return Err(RelayError::Truncated("header"));
        }
        if buf[0] != selected.byte() {
            return Err(RelayError::BadVersion(buf[0]));
        }
        match buf[1] {
            MSG_AUTH => match selected {
                ProtocolVersion::V1 => {
                    if buf.len() > MAX_HANDSHAKE_SIZE {
                        return Err(RelayError::FrameTooLarge {
                            limit: MAX_HANDSHAKE_SIZE,
                            got: buf.len(),
                        });
                    }
                    let fixed = HEADER_LEN + MAGIC.len() + PEER_ID_SIZE;
                    if buf.len() < fixed {
                        return Err(RelayError::Truncated("auth-fixed"));
                    }
                    if buf[HEADER_LEN..HEADER_LEN + MAGIC.len()] != MAGIC {
                        return Err(RelayError::BadMagic);
                    }
                    let peer_id = PeerId::from_bytes(&buf[HEADER_LEN + MAGIC.len()..fixed])?;
                    let token = AuthToken::from_wire(&buf[fixed..])?;
                    Ok(Frame::Auth { peer_id, token })
                }
                ProtocolVersion::V2 => {
                    if buf.len() > MAX_HANDSHAKE_SIZE {
                        return Err(RelayError::FrameTooLarge {
                            limit: MAX_HANDSHAKE_SIZE,
                            got: buf.len(),
                        });
                    }
                    if buf.len() < AUTH_V2_OFFSET_TOKEN {
                        return Err(RelayError::Truncated("auth-v2-fixed"));
                    }
                    if buf[HEADER_LEN..HEADER_LEN + MAGIC.len()] != MAGIC {
                        return Err(RelayError::BadMagic);
                    }
                    let peer_id = PeerId::from_bytes(
                        &buf[HEADER_LEN + MAGIC.len()..AUTH_V2_OFFSET_TOKEN_LEN],
                    )?;
                    let token_len = u16::from_be_bytes([
                        buf[AUTH_V2_OFFSET_TOKEN_LEN],
                        buf[AUTH_V2_OFFSET_TOKEN_LEN + 1],
                    ]) as usize;
                    if token_len == 0 {
                        return Err(RelayError::BadTokenLength(0));
                    }
                    let token_end = AUTH_V2_OFFSET_TOKEN + token_len;
                    if token_end > buf.len() {
                        return Err(RelayError::BadTokenLength(token_len));
                    }
                    let token =
                        BoundAuthToken::from_bytes(&buf[AUTH_V2_OFFSET_TOKEN..token_end])?;
                    Ok(Frame::AuthV2 { peer_id, token, ext: buf[token_end..].to_vec() })
                }
            },
            MSG_AUTH_RESPONSE => match selected {
                ProtocolVersion::V1 => {
                    if buf.len() > MAX_HANDSHAKE_RESP_SIZE {
                        return Err(RelayError::FrameTooLarge {
                            limit: MAX_HANDSHAKE_RESP_SIZE,
                            got: buf.len(),
                        });
                    }
                    if buf.len() <= HEADER_LEN {
                        return Err(RelayError::Truncated("auth-response"));
                    }
                    let url_bytes = &buf[HEADER_LEN..];
                    if !url_bytes.is_ascii() {
                        return Err(RelayError::BadInstanceUrl("not-ascii"));
                    }
                    // spec §3.4: ≥1 byte, taken verbatim as the instance URL; the
                    // upstream client does no URL validation (`client.go:537-542`).
                    Ok(Frame::AuthResponse {
                        instance_url: String::from_utf8(url_bytes.to_vec())
                            .map_err(|_| RelayError::BadInstanceUrl("not-utf8"))?,
                    })
                }
                ProtocolVersion::V2 => {
                    if buf.len() > MAX_HANDSHAKE_RESP_SIZE {
                        return Err(RelayError::FrameTooLarge {
                            limit: MAX_HANDSHAKE_RESP_SIZE,
                            got: buf.len(),
                        });
                    }
                    if buf.len() < AUTH_RESP_V2_OFFSET_ADDR {
                        return Err(RelayError::Truncated("auth-response-v2"));
                    }
                    let addr_len =
                        u16::from_be_bytes([buf[HEADER_LEN], buf[HEADER_LEN + 1]]) as usize;
                    if addr_len == 0 {
                        return Err(RelayError::BadInstanceUrl("empty"));
                    }
                    let addr_end = AUTH_RESP_V2_OFFSET_ADDR + addr_len;
                    if addr_end > buf.len() {
                        return Err(RelayError::BadInstanceUrl("length"));
                    }
                    let url_bytes = &buf[AUTH_RESP_V2_OFFSET_ADDR..addr_end];
                    if !url_bytes.is_ascii() {
                        return Err(RelayError::BadInstanceUrl("not-ascii"));
                    }
                    Ok(Frame::AuthResponseV2 {
                        instance_url: String::from_utf8(url_bytes.to_vec())
                            .map_err(|_| RelayError::BadInstanceUrl("not-utf8"))?,
                        ext: buf[addr_end..].to_vec(),
                    })
                }
            },
            MSG_TRANSPORT => {
                if buf.len() > MAX_MESSAGE_SIZE {
                    return Err(RelayError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: buf.len() });
                }
                let fixed = HEADER_LEN + PEER_ID_SIZE;
                if buf.len() < fixed {
                    return Err(RelayError::Truncated("transport-fixed"));
                }
                let peer_id = PeerId::from_bytes(&buf[HEADER_LEN..fixed])?;
                Ok(Frame::Transport { peer_id, payload: buf[fixed..].to_vec() })
            }
            MSG_CLOSE => {
                expect_empty(buf)?;
                Ok(Frame::Close)
            }
            MSG_HEALTH_CHECK => {
                expect_empty(buf)?;
                Ok(Frame::HealthCheck)
            }
            MSG_SUBSCRIBE_PEER_STATE => Ok(Frame::SubscribePeerState {
                peer_ids: decode_peer_list(buf)?,
            }),
            MSG_UNSUBSCRIBE_PEER_STATE => Ok(Frame::UnsubscribePeerState {
                peer_ids: decode_peer_list(buf)?,
            }),
            MSG_PEERS_ONLINE => Ok(Frame::PeersOnline { peer_ids: decode_peer_list(buf)? }),
            MSG_PEERS_WENT_OFFLINE => Ok(Frame::PeersWentOffline {
                peer_ids: decode_peer_list(buf)?,
            }),
            other => Err(RelayError::UnknownType(other)),
        }
    }

    /// Decode the server's first post-Auth frame, negotiating the version
    /// (`ValidateSelectedVersion`, `message.go:251-262`): the response may
    /// carry any version at or below the advertised one (`min()`), but NEVER
    /// above it. The response's own version picks the layout, and the
    /// returned [`ProtocolVersion`] is the version the session must use for
    /// every later frame.
    pub fn decode_auth_response(
        buf: &[u8],
        advertised: ProtocolVersion,
    ) -> Result<(Frame, ProtocolVersion), RelayError> {
        if buf.len() < HEADER_LEN {
            return Err(RelayError::Truncated("header"));
        }
        let selected = ProtocolVersion::from_byte(buf[0]).ok_or(RelayError::BadVersion(buf[0]))?;
        if selected.byte() > advertised.byte() {
            return Err(RelayError::BadVersion(buf[0]));
        }
        if buf[1] != MSG_AUTH_RESPONSE {
            return Err(RelayError::UnexpectedType(buf[1]));
        }
        let frame = Self::decode_with_version(buf, selected)?;
        Ok((frame, selected))
    }
}

/// Body-less frames (Close/HealthCheck) must be exactly 2 bytes.
fn expect_empty(buf: &[u8]) -> Result<(), RelayError> {
    if buf.len() > HEADER_LEN {
        return Err(RelayError::UnexpectedBody);
    }
    Ok(())
}

fn encode_peer_list(out: &mut Vec<u8>, peer_ids: &[PeerId]) -> Result<(), RelayError> {
    if peer_ids.is_empty() {
        return Err(RelayError::BadPeerList("empty"));
    }
    let total = out.len() + PEER_ID_SIZE * peer_ids.len();
    if total > MAX_MESSAGE_SIZE {
        return Err(RelayError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: total });
    }
    for id in peer_ids {
        out.extend_from_slice(id.as_bytes());
    }
    Ok(())
}

fn decode_peer_list(buf: &[u8]) -> Result<Vec<PeerId>, RelayError> {
    if buf.len() > MAX_MESSAGE_SIZE {
        return Err(RelayError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: buf.len() });
    }
    let body = &buf[HEADER_LEN..];
    if body.len() % PEER_ID_SIZE != 0 {
        return Err(RelayError::Truncated("peer-list"));
    }
    if body.is_empty() {
        return Err(RelayError::BadPeerList("empty"));
    }
    let mut ids = Vec::with_capacity(body.len() / PEER_ID_SIZE);
    for chunk in body.chunks_exact(PEER_ID_SIZE) {
        ids.push(PeerId::from_bytes(chunk)?);
    }
    Ok(ids)
}

// ---------------------------------------------------------------------------
// tests — golden bytes, vectors cross-checked against host tools
// (sha256sum / openssl), fabricated non-secret values only
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hex_lower;

    // Fixed input for the peerID golden vector, produced independently of
    // this crate:
    //   key   = base64(bytes 01..20)         -> "AQID…HyA=" (44 chars)
    //   hash  = printf '%s' "$key" | sha256sum
    //         = b01198f80d7523505107539aebd55b08d1923bfd91f72483a644cfdf40c51142
    //   readable = "sha-" + base64(raw hash)  -> sha-sBGY+A11I1BRB1Oa69VbCNGSO/2R9ySDpkTP30DFEUI=
    const WG_PUBKEY_B64: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
    const GOLDEN_HASH_HEX: &str =
        "b01198f80d7523505107539aebd55b08d1923bfd91f72483a644cfdf40c51142";
    const GOLDEN_READABLE: &str = "sha-sBGY+A11I1BRB1Oa69VbCNGSO/2R9ySDpkTP30DFEUI=";

    // Fabricated (NOT secret) token parts: 32×0xA5 signature, padded base64
    // "paWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaU=", ASCII payload
    // "1770000000" (spec §3.3 shape: Unix seconds).
    const SIG_B64: &str = "paWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaU=";

    fn golden_peer_id() -> PeerId {
        PeerId::from_wg_pubkey_string(WG_PUBKEY_B64)
    }

    /// Valid (prefixed) id with a distinct hash byte, for list fixtures.
    fn fixture_peer_id(h: u8) -> PeerId {
        let mut b = [0u8; PEER_ID_SIZE];
        b[..PEER_ID_PREFIX.len()].copy_from_slice(PEER_ID_PREFIX);
        b[PEER_ID_PREFIX.len()] = h;
        PeerId::from_bytes(&b).unwrap()
    }

    fn golden_token() -> AuthToken {
        AuthToken::from_management("1770000000", SIG_B64).expect("fabricated token is valid")
    }

    // ---- peerID derivation (golden) --------------------------------------

    #[test]
    fn peer_id_golden_vector_matches_independent_sha256() {
        let id = golden_peer_id();
        assert_eq!(id.as_bytes().len(), PEER_ID_SIZE);
        assert_eq!(hex_lower(id.as_bytes()), format!("7368612d{GOLDEN_HASH_HEX}"));
        assert_eq!(id.readable(), GOLDEN_READABLE);
        // Readable form is "sha-" + base64 of the hash only (44 chars).
        assert_eq!(id.readable().len(), 4 + 44);
    }

    #[test]
    fn peer_id_display_and_debug_use_readable_form() {
        let id = golden_peer_id();
        assert_eq!(format!("{id}"), GOLDEN_READABLE);
        assert_eq!(format!("{id:?}"), format!("PeerId({GOLDEN_READABLE})"));
    }

    #[test]
    fn peer_id_from_bytes_rejects_wrong_length_and_prefix() {
        assert_eq!(PeerId::from_bytes(&[0u8; 35]), Err(RelayError::BadPeerId("length")));
        assert_eq!(PeerId::from_bytes(&[0u8; 37]), Err(RelayError::BadPeerId("length")));
        let mut bad = [0u8; 36];
        bad[4..].copy_from_slice(&[7u8; 32]); // no "sha-" prefix
        assert_eq!(PeerId::from_bytes(&bad), Err(RelayError::BadPeerId("prefix")));
        assert!(PeerId::from_bytes(golden_peer_id().as_bytes()).is_ok());
    }

    // ---- token assembly (golden + failure paths) -------------------------

    #[test]
    fn token_golden_bytes_and_length() {
        let tok = golden_token();
        let bytes = tok.to_bytes();
        // [0x01][32 × 0xA5]["1770000000"] — exact layout, 35 bytes.
        let mut want = Vec::new();
        want.push(0x01);
        want.extend_from_slice(&[0xA5; 32]);
        want.extend_from_slice(b"1770000000");
        assert_eq!(bytes, want);
        assert_eq!(bytes.len(), 43, "1 algo + 32 sig + 10 payload");
        assert_eq!(tok.wire_len(), 43);
    }

    #[test]
    fn token_rejects_signature_lengths_around_32() {
        let sig31 = crate::util::base64(&[0xA5; 31]);
        let sig33 = crate::util::base64(&[0xA5; 33]);
        assert_eq!(
            AuthToken::from_management("1770000000", &sig31),
            Err(RelayError::TokenSignatureLength(31))
        );
        assert_eq!(
            AuthToken::from_management("1770000000", &sig33),
            Err(RelayError::TokenSignatureLength(33))
        );
    }

    #[test]
    fn token_rejects_non_base64_and_bad_payloads() {
        assert_eq!(
            AuthToken::from_management("1770000000", "!!!not-base64!!!"),
            Err(RelayError::BadToken("signature-not-base64"))
        );
        assert_eq!(
            AuthToken::from_management("", SIG_B64),
            Err(RelayError::BadToken("payload-empty"))
        );
        assert_eq!(
            AuthToken::from_management("1770000000😀", SIG_B64),
            Err(RelayError::BadToken("payload-not-ascii"))
        );
        let long_payload = "9".repeat(AUTH_TOKEN_MAX_LEN + 1);
        assert_eq!(
            AuthToken::from_management(&long_payload, SIG_B64),
            Err(RelayError::BadToken("payload-too-long"))
        );
    }

    #[test]
    fn token_wire_roundtrip_and_algo_check() {
        let tok = golden_token();
        let parsed = AuthToken::from_wire(&tok.to_bytes()).expect("roundtrip");
        assert_eq!(parsed, tok);

        // Algo byte ≠ 0x01 → explicit error (spec §3.3 enumerates from 0).
        let mut wrong = tok.to_bytes();
        wrong[0] = 0x02;
        assert_eq!(AuthToken::from_wire(&wrong), Err(RelayError::BadToken("unknown-algo")));

        // Truncated below the fixed 33 bytes → Truncated.
        assert_eq!(AuthToken::from_wire(&[0x01, 0xA5]), Err(RelayError::Truncated("auth-token")));
        // Exactly 33 bytes = missing payload.
        assert_eq!(
            AuthToken::from_wire(&tok.to_bytes()[..33]),
            Err(RelayError::BadToken("payload-empty"))
        );
    }

    // ---- sensitive discipline --------------------------------------------

    #[test]
    fn debug_output_never_contains_token_signature_or_payload() {
        let tok = golden_token();
        let frame = Frame::Auth { peer_id: golden_peer_id(), token: tok.clone() };
        for text in [
            format!("{tok:?}"),
            format!("{frame:?}"),
            format!("{:?}", Frame::decode(&frame.encode().unwrap()).unwrap()),
        ] {
            assert!(!text.contains(SIG_B64), "signature base64 leaked: {text}");
            assert!(!text.contains("1770000000"), "payload leaked: {text}");
            assert!(!text.contains("a5a5"), "signature hex leaked: {text}");
            assert!(text.contains("redacted"), "redaction marker missing: {text}");
        }
    }

    // ---- golden frames -----------------------------------------------------

    #[test]
    fn healthcheck_golden_bytes_are_0105() {
        // Oracle-pinned live bytes (docs/n13-oracle-registration §2): `01 05`.
        assert_eq!(Frame::HealthCheck.encode().unwrap(), vec![0x01, 0x05]);
        assert_eq!(Frame::decode(&[0x01, 0x05]).unwrap(), Frame::HealthCheck);
    }

    #[test]
    fn close_golden_bytes_are_0104() {
        assert_eq!(Frame::Close.encode().unwrap(), vec![0x01, 0x04]);
        assert_eq!(Frame::decode(&[0x01, 0x04]).unwrap(), Frame::Close);
    }

    #[test]
    fn transport_golden_layout_matches_oracle_prefix() {
        let frame = Frame::Transport {
            peer_id: golden_peer_id(),
            payload: b"\x01\x02\x03wg".to_vec(),
        };
        let bytes = frame.encode().unwrap();
        // Oracle live sample starts `01 03 73 68 61 2d` =
        // [ver=1][type=3]["sha-"+peerID…] (docs/n13-oracle-registration §2).
        assert_eq!(hex_lower(&bytes[..6]), "01037368612d");
        assert_eq!(&bytes[0], &0x01);
        assert_eq!(&bytes[1], &MSG_TRANSPORT);
        assert_eq!(&bytes[2..6], PEER_ID_PREFIX);
        assert_eq!(&bytes[2..38], golden_peer_id().as_bytes());
        assert_eq!(&bytes[38..], b"\x01\x02\x03wg");
        assert_eq!(bytes.len(), 2 + 36 + 5);
        assert_eq!(Frame::decode(&bytes).unwrap(), frame);
    }

    #[test]
    fn auth_golden_layout() {
        let frame = Frame::Auth { peer_id: golden_peer_id(), token: golden_token() };
        let bytes = frame.encode().unwrap();
        // [01][06][21 12 A4 42]["sha-"…][01][A5×32]["1770000000"]
        assert_eq!(hex_lower(&bytes[..8]), "01062112a4427368");
        assert_eq!(&bytes[2..6], &MAGIC);
        assert_eq!(&bytes[6..42], golden_peer_id().as_bytes());
        assert_eq!(&bytes[42..], &golden_token().to_bytes()[..]);
        assert_eq!(bytes.len(), 2 + 4 + 36 + 43, "header+magic+peer + token(43B)");
        assert_eq!(Frame::decode(&bytes).unwrap(), frame);
    }

    #[test]
    fn auth_response_golden_layout() {
        let frame = Frame::AuthResponse { instance_url: "rels://home.alfadb.cn:28443".to_string() };
        let bytes = frame.encode().unwrap();
        assert_eq!(&bytes[..2], &[0x01, 0x07]);
        assert_eq!(&bytes[2..], b"rels://home.alfadb.cn:28443");
        assert_eq!(Frame::decode(&bytes).unwrap(), frame);
    }

    #[test]
    fn peer_state_golden_layout_and_roundtrip() {
        let ids = vec![golden_peer_id(), fixture_peer_id(7)];
        for frame in [
            Frame::SubscribePeerState { peer_ids: ids.clone() },
            Frame::UnsubscribePeerState { peer_ids: ids.clone() },
            Frame::PeersOnline { peer_ids: ids.clone() },
            Frame::PeersWentOffline { peer_ids: ids.clone() },
        ] {
            let bytes = frame.encode().unwrap();
            assert_eq!(&bytes[0], &0x01);
            assert_eq!(&bytes[1], &frame.msg_type());
            assert_eq!(bytes.len(), 2 + 72);
            assert_eq!(&bytes[2..6], PEER_ID_PREFIX);
            assert_eq!(Frame::decode(&bytes).unwrap(), frame);
        }
    }

    #[test]
    fn all_table_types_have_spec_type_bytes() {
        assert_eq!(Frame::Transport { peer_id: golden_peer_id(), payload: vec![] }.msg_type(), 3);
        assert_eq!(Frame::Close.msg_type(), 4);
        assert_eq!(Frame::HealthCheck.msg_type(), 5);
        assert_eq!(Frame::Auth { peer_id: golden_peer_id(), token: golden_token() }.msg_type(), 6);
        assert_eq!(Frame::AuthResponse { instance_url: "x".into() }.msg_type(), 7);
        assert_eq!(Frame::SubscribePeerState { peer_ids: vec![golden_peer_id()] }.msg_type(), 8);
        assert_eq!(Frame::UnsubscribePeerState { peer_ids: vec![golden_peer_id()] }.msg_type(), 9);
        assert_eq!(Frame::PeersOnline { peer_ids: vec![golden_peer_id()] }.msg_type(), 10);
        assert_eq!(Frame::PeersWentOffline { peer_ids: vec![golden_peer_id()] }.msg_type(), 11);
    }

    #[test]
    fn zero_length_transport_roundtrips() {
        // Spec T5 includes 0-byte payload transport frames.
        let frame = Frame::Transport { peer_id: golden_peer_id(), payload: Vec::new() };
        assert_eq!(frame.encode().unwrap().len(), 38);
        assert_eq!(Frame::decode(&frame.encode().unwrap()).unwrap(), frame);
    }

    // ---- size ceilings (spec §2.4) ----------------------------------------

    #[test]
    fn auth_frame_ceiling_is_8192_bytes() {
        // v1 uses the SAME 8192 ceiling since v0.82.0 (v0.81.4 was 212):
        // payload 8117 → total exactly 8192: allowed.
        let payload = "1".repeat(AUTH_TOKEN_MAX_LEN);
        let tok = AuthToken::from_management(&payload, SIG_B64).unwrap();
        let frame = Frame::Auth { peer_id: golden_peer_id(), token: tok };
        assert_eq!(frame.encode().unwrap().len(), MAX_HANDSHAKE_SIZE);

        // payload 8118 → total 8193: rejected with exact numbers.
        let payload = "1".repeat(AUTH_TOKEN_MAX_LEN + 1);
        assert_eq!(
            AuthToken::from_management(&payload, SIG_B64),
            Err(RelayError::BadToken("payload-too-long"))
        );
    }

    #[test]
    fn transport_frame_ceiling_is_8820_bytes() {
        let ok = Frame::Transport {
            peer_id: golden_peer_id(),
            payload: vec![0u8; MAX_MESSAGE_SIZE - 38],
        };
        assert_eq!(ok.encode().unwrap().len(), MAX_MESSAGE_SIZE);
        let over = Frame::Transport {
            peer_id: golden_peer_id(),
            payload: vec![0u8; MAX_MESSAGE_SIZE - 38 + 1],
        };
        assert_eq!(
            over.encode(),
            Err(RelayError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: MAX_MESSAGE_SIZE + 1 })
        );
    }

    #[test]
    fn auth_response_ceiling_is_8192_bytes() {
        let ok = Frame::AuthResponse { instance_url: "a".repeat(MAX_HANDSHAKE_RESP_SIZE - 2) };
        assert_eq!(ok.encode().unwrap().len(), MAX_HANDSHAKE_RESP_SIZE);
        let over = Frame::AuthResponse { instance_url: "a".repeat(MAX_HANDSHAKE_RESP_SIZE - 1) };
        assert_eq!(
            over.encode(),
            Err(RelayError::FrameTooLarge {
                limit: MAX_HANDSHAKE_RESP_SIZE,
                got: MAX_HANDSHAKE_RESP_SIZE + 1
            })
        );
    }

    #[test]
    fn peer_list_capacity_is_244_ids_per_frame() {
        let ids: Vec<PeerId> = (0..MAX_PEERS_PER_FRAME)
            .map(|i| fixture_peer_id(i as u8))
            .collect();
        assert_eq!(MAX_PEERS_PER_FRAME, 244);
        let bytes = Frame::SubscribePeerState { peer_ids: ids.clone() }.encode().unwrap();
        assert_eq!(bytes.len(), 2 + 244 * 36); // 8786 ≤ 8820
        assert_eq!(Frame::decode(&bytes).unwrap(), Frame::SubscribePeerState { peer_ids: ids.clone() });

        // 245 ids would exceed the 8820 ceiling (2 + 245*36 = 8822).
        let mut too_many = ids;
        too_many.push(golden_peer_id());
        assert_eq!(
            Frame::SubscribePeerState { peer_ids: too_many }.encode(),
            Err(RelayError::FrameTooLarge { limit: MAX_MESSAGE_SIZE, got: 2 + 245 * 36 })
        );
    }

    // ---- decode failure paths (fail-closed, no panics) ---------------------

    #[test]
    fn decode_rejects_bad_version_and_short_header() {
        assert_eq!(Frame::decode(&[]), Err(RelayError::Truncated("header")));
        assert_eq!(Frame::decode(&[0x01]), Err(RelayError::Truncated("header")));
        assert_eq!(Frame::decode(&[0x00, 0x05]), Err(RelayError::BadVersion(0)));
        assert_eq!(Frame::decode(&[0x02, 0x05]), Err(RelayError::BadVersion(2)));
    }

    #[test]
    fn decode_rejects_unknown_and_legacy_types() {
        for t in [0u8, 1, 2, 12, 200, 255] {
            assert_eq!(Frame::decode(&[0x01, t]), Err(RelayError::UnknownType(t)));
        }
    }

    #[test]
    fn decode_rejects_bad_magic_and_truncated_auth() {
        let mut bytes = Frame::Auth { peer_id: golden_peer_id(), token: golden_token() }
            .encode()
            .unwrap();
        bytes[2] ^= 0xFF;
        assert_eq!(Frame::decode(&bytes), Err(RelayError::BadMagic));

        let full = Frame::Auth { peer_id: golden_peer_id(), token: golden_token() }
            .encode()
            .unwrap();
        for cut in [2usize, 5, 41, 42] {
            let res = Frame::decode(&full[..cut]);
            assert!(matches!(res, Err(RelayError::Truncated(_))), "cut={cut} got {res:?}");
        }
        // 42 + 33 fixed token bytes, payload missing → explicit empty-payload.
        assert_eq!(
            Frame::decode(&full[..75]),
            Err(RelayError::BadToken("payload-empty"))
        );
    }

    #[test]
    fn decode_rejects_bad_peer_id_bytes() {
        // Transport whose id lacks the "sha-" prefix.
        let mut bytes = vec![0x01, 0x03];
        bytes.extend_from_slice(&[9u8; 36]);
        bytes.extend_from_slice(b"payload");
        assert_eq!(Frame::decode(&bytes), Err(RelayError::BadPeerId("prefix")));
        // Truncated 36B field.
        assert!(matches!(
            Frame::decode(&vec![0x01, 0x03].into_iter().chain(0..30).collect::<Vec<u8>>()),
            Err(RelayError::Truncated("transport-fixed"))
        ));
    }

    #[test]
    fn decode_rejects_malformed_auth_response() {
        assert_eq!(Frame::decode(&[0x01, 0x07]), Err(RelayError::Truncated("auth-response")));
        let mut long = vec![0x01, 0x07];
        long.extend_from_slice(&[b'a'; MAX_HANDSHAKE_RESP_SIZE]);
        assert_eq!(
            Frame::decode(&long),
            Err(RelayError::FrameTooLarge {
                limit: MAX_HANDSHAKE_RESP_SIZE,
                got: 2 + MAX_HANDSHAKE_RESP_SIZE
            })
        );
        // High bytes are not ASCII → explicit error.
        let mut non_ascii = vec![0x01, 0x07];
        non_ascii.extend_from_slice(&[0xE2, 0x98, 0x83]);
        assert_eq!(Frame::decode(&non_ascii), Err(RelayError::BadInstanceUrl("not-ascii")));
    }

    #[test]
    fn decode_rejects_bodyless_frames_with_extra_bytes() {
        assert_eq!(
            Frame::decode(&[0x01, 0x05, 0x00]),
            Err(RelayError::UnexpectedBody)
        );
        assert_eq!(
            Frame::decode(&[0x01, 0x04, 0xAA, 0xBB]),
            Err(RelayError::UnexpectedBody)
        );
    }

    #[test]
    fn decode_rejects_bad_peer_lists() {
        // Empty list (N=0) is illegal (spec §2.5: N≥1).
        assert_eq!(Frame::decode(&[0x01, 0x08]), Err(RelayError::BadPeerList("empty")));
        // Partial 36B id.
        let mut bytes = vec![0x01, 0x0A];
        bytes.extend_from_slice(&[0u8; 35]);
        assert_eq!(Frame::decode(&bytes), Err(RelayError::Truncated("peer-list")));
        // One bad id poisons the whole list.
        let mut bytes = vec![0x01, 0x0A];
        bytes.extend_from_slice(&[0u8; 36]);
        bytes.extend_from_slice(golden_peer_id().as_bytes());
        assert_eq!(Frame::decode(&bytes), Err(RelayError::BadPeerId("prefix")));
    }

    // ---- random-noise never panics (table style, cf. stun.rs) --------------

    #[test]
    fn decode_never_panics_on_arbitrary_noise() {
        // Deterministic pseudo-noise sweep over short buffers.
        let mut x: u32 = 0x1234_5678;
        for len in 0..=90usize {
            let mut buf = Vec::with_capacity(len);
            for _ in 0..len {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                buf.push((x >> 24) as u8);
            }
            // Either decodes or errors — never panics.
            let _ = Frame::decode(&buf);
        }
    }

    #[test]
    fn error_display_is_shape_only() {
        // Display strings never carry token content by construction; assert a
        // representative sample renders and stays short/static.
        assert!(RelayError::BadToken("payload-empty").to_string().contains("payload-empty"));
        assert!(RelayError::TokenSignatureLength(31).to_string().contains('3'));
        assert!(RelayError::FrameTooLarge { limit: 212, got: 213 }.to_string().contains("213"));
    }

    // ---- L4a: protocol v2 — auth envelope + bound token + negotiation -----

    /// Fabricated 141-byte bound token (spec §1.3 layout; NOT a secret):
    ///   [0]       02            algo = 2 (ALGO_ED25519, token.go:20)
    ///   [1..65]   5A × 64       token signature placeholder bytes
    ///   [65..69]  00 00 00 2A   keyID = 42
    ///   [69..77]  00 00 00 00 6A 18 A5 00   expiry = 1_780_000_000
    ///   [77..109] C1 × 32       wgPub
    ///   [109..141] D2 × 32      authPub
    fn golden_bound_token_bytes() -> Vec<u8> {
        let mut b = Vec::with_capacity(141);
        b.push(0x02);
        b.extend_from_slice(&[0x5A; 64]);
        b.extend_from_slice(&[0x00, 0x00, 0x00, 0x2A]);
        b.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x6A, 0x18, 0xA5, 0x00]);
        b.extend_from_slice(&[0xC1; 32]);
        b.extend_from_slice(&[0xD2; 32]);
        assert_eq!(b.len(), 141);
        b
    }

    fn golden_bound_token() -> BoundAuthToken {
        BoundAuthToken::from_bytes(&golden_bound_token_bytes()).expect("fabricated bound token")
    }

    fn golden_proof() -> RelayProof {
        RelayProof {
            timestamp_secs: 1_770_000_000,
            signature: [0x3C; 64],
            host: "relay.example.com".to_string(),
        }
    }

    /// Hand-computed `golden v2 Auth` (spec §3.1/§3.2; upstream
    /// `MarshalAuthEnvelope` message.go:341-366 + `MarshalRelayExtension`
    /// wire.go:31-43):
    ///
    /// ```text
    /// [0]        02                       ver = 2
    /// [1]        06                       type = 6 (Auth)
    /// [2..6]     21 12 A4 42              magic
    /// [6..42]    7368612d b011…1142       peerID 36B ("sha-" + sha256)
    /// [42..44]   00 8D                    tokenLen = 141 u16be
    /// [44..185]  02 5A×64 0000002A …      token (141B, algo=2)
    /// [185..188] 01 00 59                 ext TLV: type=1, len=89
    /// [188..196] 00…69 80 0E 80           ts = 1_770_000_000 u64be
    /// [196..260] 3C × 64                  proof signature
    /// [260..277] "relay.example.com"      host (17B)
    /// ```
    ///
    /// 89 = 8 (ts) + 64 (sig) + 17 (host); total = 44 + 141 + 3 + 89 = 277.
    const GOLDEN_V2_AUTH_HEX: &str = "\
02062112a4427368612db01198f80d7523505107539aebd55b08d1923bfd\
91f72483a644cfdf40c51142008d025a5a5a5a5a5a5a5a5a5a5a5a5a5a5a\
5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a\
5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a0000002a000000006a18a5\
00c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1\
c1c1c1d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2\
d2d2d2d2d20100590000000069800e803c3c3c3c3c3c3c3c3c3c3c3c3c3c\
3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c\
3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c72656c61792e6578616d\
706c652e636f6d";

    /// 建议 E（T0 评审 §6）：`Frame::AuthV2` 的 `ext` 携带 proof 签名，
    /// 派生 Debug 会把它整个展开成字节数组。手写 Debug 只输出长度/类型。
    #[test]
    fn v2_auth_frame_debug_redacts_the_proof_extension() {
        let ext = encode_proof_extension(&golden_proof()).expect("proof encodes");
        let frame =
            Frame::AuthV2 { peer_id: golden_peer_id(), token: golden_bound_token(), ext };
        let debug = format!("{frame:?}");
        // The proof signature is 64 bytes of 0x3C in the golden fixture; a
        // derived Debug prints `[60, 60, ...]`.
        assert!(!debug.contains("60, 60"), "Debug leaked the proof signature: {debug}");
        assert!(!debug.contains("3c3c3c"), "Debug leaked the proof signature: {debug}");
        // Allowed: the variant name and the extension LENGTH (no bytes).
        assert!(debug.contains("AuthV2"), "{debug}");
        assert!(
            debug.contains("ext: <redacted 92 bytes>"),
            "the extension reports its length: {debug}"
        );
        // The other variants keep their normal shape.
        assert!(format!("{:?}", Frame::Close).contains("Close"));
        assert!(format!("{:?}", Frame::HealthCheck).contains("HealthCheck"));
    }

    #[test]
    fn v2_auth_golden_bytes_with_token_len_and_tlv_offsets() {
        let ext = encode_proof_extension(&golden_proof()).expect("proof encodes");
        let frame =
            Frame::AuthV2 { peer_id: golden_peer_id(), token: golden_bound_token(), ext };
        let bytes = frame.encode().expect("v2 auth encodes");
        assert_eq!(bytes.len(), 277);
        assert_eq!(hex_lower(&bytes), GOLDEN_V2_AUTH_HEX);

        // The offsets the golden hex above was hand-computed from.
        assert_eq!(bytes[0], PROTOCOL_V2);
        assert_eq!(bytes[1], MSG_AUTH);
        assert_eq!(&bytes[2..6], &MAGIC);
        assert_eq!(&bytes[6..42], golden_peer_id().as_bytes());
        assert_eq!(&bytes[42..44], &[0x00, 0x8D]);
        assert_eq!(&bytes[44..185], golden_bound_token_bytes().as_slice());
        assert_eq!(&bytes[185..188], &[0x01, 0x00, 0x59]);
        assert_eq!(&bytes[188..196], &1_770_000_000u64.to_be_bytes());
        assert_eq!(&bytes[196..260], &[0x3C; 64]);
        assert_eq!(&bytes[260..], b"relay.example.com");
        assert_eq!(
            Frame::decode_with_version(&bytes, ProtocolVersion::V2).expect("v2 decode"),
            frame
        );
    }

    #[test]
    fn v2_auth_response_golden_and_roundtrip() {
        let frame = Frame::AuthResponseV2 {
            instance_url: "rels://home.alfadb.cn:28443".to_string(),
            ext: Vec::new(),
        };
        let bytes = frame.encode().expect("v2 auth response encodes");
        // [02][07][addrLen u16be = 27]["rels://home.alfadb.cn:28443"] — 31 B.
        assert_eq!(bytes.len(), 31);
        assert_eq!(&bytes[..4], &[0x02, 0x07, 0x00, 0x1B]);
        assert_eq!(&bytes[4..], b"rels://home.alfadb.cn:28443");
        assert_eq!(
            Frame::decode_with_version(&bytes, ProtocolVersion::V2).expect("v2 decode"),
            frame
        );

        // The zero address length is illegal in the envelope layout.
        assert_eq!(
            Frame::decode_with_version(&[0x02, 0x07, 0x00, 0x00], ProtocolVersion::V2),
            Err(RelayError::BadInstanceUrl("empty"))
        );
        // An address longer than the frame is illegal.
        assert_eq!(
            Frame::decode_with_version(&[0x02, 0x07, 0x00, 0x05, b'a'], ProtocolVersion::V2),
            Err(RelayError::BadInstanceUrl("length"))
        );
    }

    #[test]
    fn bound_token_validates_length_and_algo_only() {
        let ok = golden_bound_token_bytes();
        assert_eq!(BoundAuthToken::from_bytes(&ok).expect("valid").wire_len(), 141);

        // Length ±1 is rejected; the check is exactly 141.
        assert_eq!(
            BoundAuthToken::from_bytes(&ok[..140]),
            Err(RelayError::BadToken("length"))
        );
        let mut long = ok.clone();
        long.push(0);
        assert_eq!(BoundAuthToken::from_bytes(&long), Err(RelayError::BadToken("length")));

        // algo 1 is the legacy HMAC token and is NEVER accepted as bound.
        let mut legacy_algo = ok.clone();
        legacy_algo[0] = 0x01;
        assert_eq!(
            BoundAuthToken::from_bytes(&legacy_algo),
            Err(RelayError::BadToken("algo"))
        );
        // An unknown future algorithm is refused the same way.
        let mut unknown_algo = ok.clone();
        unknown_algo[0] = 0x03;
        assert_eq!(
            BoundAuthToken::from_bytes(&unknown_algo),
            Err(RelayError::BadToken("algo"))
        );

        // The blob is opaque: to_bytes is the input verbatim.
        assert_eq!(golden_bound_token().to_bytes(), ok);

        // Client-side expiry gate reads the payload u64be (token.go:155-189);
        // it does NOT verify the token signature (the server does).
        assert_eq!(golden_bound_token().expiry_unix(), 1_780_000_000);
    }

    #[test]
    fn v2_frame_min_260_passes_and_8193_is_rejected() {
        // Minimum v2 Auth == 260 B: 44 fixed + 141 token + 75 proof TLV with
        // an empty hostname (spec §3.2 arithmetic).
        let proof = RelayProof {
            timestamp_secs: 0,
            signature: [0x11; 64],
            host: String::new(),
        };
        let ext = encode_proof_extension(&proof).expect("empty-host proof encodes");
        let min = Frame::AuthV2 { peer_id: golden_peer_id(), token: golden_bound_token(), ext };
        let bytes = min.encode().expect("260-byte frame encodes");
        assert_eq!(AUTH_V2_MIN_FRAME_LEN, 260);
        assert_eq!(bytes.len(), AUTH_V2_MIN_FRAME_LEN);
        assert_eq!(
            Frame::decode_with_version(&bytes, ProtocolVersion::V2).expect("260-byte frame decodes"),
            min
        );

        // Exactly 8192 is the ceiling: 44 fixed + token 141 + ext 8007.
        let ext = vec![0u8; MAX_HANDSHAKE_SIZE - AUTH_V2_OFFSET_TOKEN - 141];
        let max = Frame::AuthV2 { peer_id: golden_peer_id(), token: golden_bound_token(), ext };
        assert_eq!(max.encode().expect("8192-byte frame encodes").len(), MAX_HANDSHAKE_SIZE);

        // One byte over: encode refuses typed, decode refuses typed.
        let ext = vec![0u8; MAX_HANDSHAKE_SIZE - AUTH_V2_OFFSET_TOKEN - 141 + 1];
        let over = Frame::AuthV2 { peer_id: golden_peer_id(), token: golden_bound_token(), ext };
        assert_eq!(
            over.encode(),
            Err(RelayError::FrameTooLarge {
                limit: MAX_HANDSHAKE_SIZE,
                got: MAX_HANDSHAKE_SIZE + 1
            })
        );
        let mut wire = vec![0u8; MAX_HANDSHAKE_SIZE + 1];
        wire[0] = PROTOCOL_V2;
        wire[1] = MSG_AUTH;
        assert_eq!(
            Frame::decode_with_version(&wire, ProtocolVersion::V2),
            Err(RelayError::FrameTooLarge {
                limit: MAX_HANDSHAKE_SIZE,
                got: MAX_HANDSHAKE_SIZE + 1
            })
        );
    }

    #[test]
    fn v2_version_is_selected_and_checked_not_fixed() {
        // A v1 Auth frame is NOT a valid v2 frame and vice versa.
        let v1 = Frame::Auth { peer_id: golden_peer_id(), token: golden_token() }
            .encode()
            .unwrap();
        assert_eq!(
            Frame::decode_with_version(&v1, ProtocolVersion::V2),
            Err(RelayError::BadVersion(PROTOCOL_V1))
        );
        let ext = encode_proof_extension(&golden_proof()).unwrap();
        let v2 = Frame::AuthV2 { peer_id: golden_peer_id(), token: golden_bound_token(), ext }
            .encode()
            .unwrap();
        assert_eq!(
            Frame::decode_with_version(&v2, ProtocolVersion::V1),
            Err(RelayError::BadVersion(PROTOCOL_V2))
        );
        // The strict v1 entry point keeps the pre-v2 contract byte for byte.
        assert_eq!(Frame::decode(&v2), Err(RelayError::BadVersion(PROTOCOL_V2)));

        // Data-plane frames are STAMPED with the connection version (upstream
        // `UpdateTransportMsg` rewrites the header per destination).
        let transport = Frame::Transport { peer_id: golden_peer_id(), payload: b"wg".to_vec() };
        let stamped = transport.encode_with_version(ProtocolVersion::V2).unwrap();
        assert_eq!(stamped[0], PROTOCOL_V2);
        assert_eq!(
            Frame::decode_with_version(&stamped, ProtocolVersion::V2).unwrap(),
            transport
        );
        assert_eq!(transport.encode().unwrap()[0], PROTOCOL_V1, "default stays v1");
    }

    #[test]
    fn auth_response_negotiation_never_accepts_above_advertised() {
        let v1 = Frame::AuthResponse { instance_url: "rels://v1.example:443".into() }
            .encode()
            .unwrap();
        let v2 = Frame::AuthResponseV2 {
            instance_url: "rels://v2.example:443".into(),
            ext: Vec::new(),
        }
        .encode()
        .unwrap();

        // Advertising 1 must get a v1 response; advertising 2 a v2 response.
        assert_eq!(
            Frame::decode_auth_response(&v1, ProtocolVersion::V1).unwrap().1,
            ProtocolVersion::V1
        );
        assert_eq!(
            Frame::decode_auth_response(&v2, ProtocolVersion::V2).unwrap().1,
            ProtocolVersion::V2
        );
        // A server that answers with a version ABOVE the advertised one is
        // refused (upstream `ValidateSelectedVersion`, message.go:251-262).
        assert_eq!(
            Frame::decode_auth_response(&v2, ProtocolVersion::V1),
            Err(RelayError::BadVersion(PROTOCOL_V2))
        );
        // v2 advertised may be answered v1 (the min() selection).
        assert_eq!(
            Frame::decode_auth_response(&v1, ProtocolVersion::V2).unwrap().1,
            ProtocolVersion::V1
        );
        assert_eq!(select_version(ProtocolVersion::V2, ProtocolVersion::V2), ProtocolVersion::V2);
        assert_eq!(select_version(ProtocolVersion::V1, ProtocolVersion::V2), ProtocolVersion::V1);
        assert_eq!(select_version(ProtocolVersion::V2, ProtocolVersion::V1), ProtocolVersion::V1);

        // A non-AuthResponse frame is not a successful handshake.
        assert_eq!(
            Frame::decode_auth_response(&[0x01, MSG_AUTH], ProtocolVersion::V1),
            Err(RelayError::UnexpectedType(MSG_AUTH))
        );
    }

    #[test]
    fn v2_extension_tlv_skips_unknown_and_rejects_malformed() {
        // A v2 header cut inside the fixed 44 bytes is Truncated, not a panic.
        assert_eq!(
            Frame::decode_with_version(&[0x02, 0x06, 0x21], ProtocolVersion::V2),
            Err(RelayError::Truncated("auth-v2-fixed"))
        );
        // No proof entry (empty extension) = legacy semantics, not an error.
        assert_eq!(decode_proof_extension(&[]), Ok(None));
        // Unknown TLV types are skipped (forward compatibility, wire.go:47-74).
        let mut ext = vec![0x7Fu8, 0x00, 0x02, 0xAA, 0xBB];
        ext.extend_from_slice(&encode_proof_extension(&golden_proof()).unwrap());
        assert_eq!(decode_proof_extension(&ext), Ok(Some(golden_proof())));
        // A type-1 entry whose value is shorter than ts+sig is malformed.
        let mut short_value = vec![0x01u8, 0x00, 0x10];
        short_value.extend_from_slice(&[0u8; 16]);
        assert_eq!(
            decode_proof_extension(&short_value),
            Err(RelayError::BadExtension("proof-short"))
        );
        // Truncated entry header / truncated value are malformed, never silent
        // fallbacks to legacy (wire.go:58-60).
        assert_eq!(
            decode_proof_extension(&[0x01, 0x00]),
            Err(RelayError::BadExtension("truncated-header"))
        );
        assert_eq!(
            decode_proof_extension(&[0x01, 0x00, 0x05, 0x00]),
            Err(RelayError::BadExtension("truncated-value"))
        );
        // The hostname part is not UTF-8 text.
        let mut bad_host = vec![0x01u8, 0x00, 0x49];
        bad_host.extend_from_slice(&[0u8; 8]);
        bad_host.extend_from_slice(&[0xC3; 64]);
        bad_host.push(0xFF);
        assert_eq!(
            decode_proof_extension(&bad_host),
            Err(RelayError::BadExtension("host-not-utf8"))
        );
    }

    #[test]
    fn v2_token_len_prefix_is_enforced() {
        let prefix = || {
            let mut wire = vec![PROTOCOL_V2, MSG_AUTH];
            wire.extend_from_slice(&MAGIC);
            wire.extend_from_slice(golden_peer_id().as_bytes());
            wire
        };
        // tokenLen = 0 is illegal in the envelope (`message.go:527-529`).
        let mut wire = prefix();
        wire.extend_from_slice(&[0x00, 0x00]);
        assert_eq!(
            Frame::decode_with_version(&wire, ProtocolVersion::V2),
            Err(RelayError::BadTokenLength(0))
        );
        // tokenLen 141 but the frame carries only 100 token bytes.
        let mut wire = prefix();
        wire.extend_from_slice(&[0x00, 0x8D]);
        wire.extend_from_slice(&golden_bound_token_bytes()[..100]);
        assert_eq!(
            Frame::decode_with_version(&wire, ProtocolVersion::V2),
            Err(RelayError::BadTokenLength(141))
        );
        // A 141-byte token with the legacy algo byte is refused as bound.
        let mut legacy = golden_bound_token_bytes();
        legacy[0] = TOKEN_ALGO_HMAC_SHA256;
        let mut wire = prefix();
        wire.extend_from_slice(&[0x00, 0x8D]);
        wire.extend_from_slice(&legacy);
        assert_eq!(
            Frame::decode_with_version(&wire, ProtocolVersion::V2),
            Err(RelayError::BadToken("algo"))
        );
    }
}
