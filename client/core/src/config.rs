//! Client configuration model (R3 skeleton): peer config for one WireGuard
//! tunnel — local private key, peer public key, optional preshared key,
//! endpoint (host:port), allowed IPs / routes (with a default-route flag),
//! DNS servers, MTU, optional listen port.
//!
//! Scope guard: this module is CONFIG ONLY. No management/signal protocol
//! interaction lives here (the management REST client lives in `management`).
//!
//! ## JSON input
//! `serde`/`serde_json` are NOT used: serde_json is not in the frozen offline
//! cargo cache, and this crate deliberately keeps "no external crates beyond
//! boringtun" (util.rs header). Instead a small strict JSON reader below maps
//! the document into [`ClientConfig`]. Accepted shape (unknown fields are
//! rejected so typos fail loudly instead of being silently ignored):
//!
//! ```json
//! {
//!   "private_key":    "<44-char base64, 32 bytes> (required)",
//!   "peer_public_key":"<44-char base64, 32 bytes> (required)",
//!   "preshared_key":  "<44-char base64, 32 bytes> | null (optional)",
//!   "endpoint":       "host:port (required)",
//!   "allowed_ips":    ["10.0.0.0/24", "0.0.0.0/0"] (required, may be empty),
//!   "dns_servers":    ["1.1.1.1"] (optional, IPv4 literals),
//!   "mtu":            1280 (optional, 576..=1500, default 1280),
//!   "listen_port":    51820 | null (optional, 0 = ephemeral),
//!   "peer_auth_key":  "-----BEGIN PRIVATE KEY-----\n... (optional,
//!                      PKCS#8 Ed25519 PEM, L1 peer-auth identity key)",
//!   "peer_auth_enabled": false (optional, default false; true requires
//!                      peer_auth_key — see the field docs),
//!   "disable_ipv6":   true (optional, DEFAULT true; omitted = IPv6 overlay
//!                      OFF — the S3/S4 product switch, see the field docs)
//! }
//! ```
//!
//! Validation never panics: every failure — malformed JSON, bad key format/
//! length, bad CIDR, out-of-range MTU, bad endpoint — comes back as a
//! [`ConfigError`] with a field name and reason.
//!
//! IPv4 only for now (addresses, CIDR, endpoint hosts and DNS). IPv6 parsing
//! is deliberately not half-implemented; it is reported as an explicit
//! "not supported" error so callers see the boundary instead of a silent
//! misparse.

use crate::util::json_escape;

// ---------------------------------------------------------------------------
// public model
// ---------------------------------------------------------------------------

/// `host:port` of the peer. `host` is a hostname or an IPv4 literal; IPv6
/// literals are rejected with an explicit not-supported error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    /// true when `host` parsed as a strict dotted-quad IPv4 literal.
    pub host_is_ipv4: bool,
}

impl Endpoint {
    pub fn to_host_port(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Address family of a [`Route`]. Order matters: `V4 < V6` so the derived
/// [`Ord`] keeps every IPv4 prefix ahead of every IPv6 prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    V4,
    V6,
}

/// One allowed-IP / route entry, dual-family (IPv4 or IPv6).
///
/// Every field is private: only [`Route::new_v4`] / [`Route::new_v6`] can
/// create a value, so "family matches the populated address lane" and the
/// per-family prefix bound cannot be violated from outside this module. The
/// constructors are STRICT: an out-of-range prefix or ANY non-zero host bit
/// returns `None`. Call [`Route::masked`] explicitly when a host address has
/// to be reduced to its network prefix first (management map parsing).
///
/// Field/inherited order of the derived [`Ord`] is `(family, addr_v4,
/// addr_v6, prefix_len)`; because the unused lane is all zeros this is the
/// documented key order `(family, address bytes, prefix_len)` — every IPv4
/// prefix sorts before every IPv6 prefix, and within a family by address
/// then prefix length.
///
/// `Display` renders per family: IPv4 as `a.b.c.d/len` (byte-identical to the
/// pre-dual-family rendering) and IPv6 via [`std::net::Ipv6Addr`]'s textual
/// form plus `/len`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Route {
    family: Family,
    addr_v4: [u8; 4],
    addr_v6: [u8; 16],
    prefix_len: u8,
}

impl Route {
    /// IPv4 prefix. `None` when `prefix_len > 32` or when `addr` carries
    /// non-zero host bits (strict: mask first via [`Route::masked`]).
    pub fn new_v4(addr: [u8; 4], prefix_len: u8) -> Option<Self> {
        if prefix_len > 32 {
            return None;
        }
        if addr != mask_v4(addr, prefix_len) {
            return None;
        }
        Some(Route {
            family: Family::V4,
            addr_v4: addr,
            addr_v6: [0; 16],
            prefix_len,
        })
    }

    /// IPv6 prefix. `None` when `prefix_len > 128` or when `addr` carries
    /// non-zero host bits (strict: mask first via [`Route::masked`]).
    pub fn new_v6(addr: [u8; 16], prefix_len: u8) -> Option<Self> {
        if prefix_len > 128 {
            return None;
        }
        if addr != mask_v6(addr, prefix_len) {
            return None;
        }
        Some(Route {
            family: Family::V6,
            addr_v4: [0; 4],
            addr_v6: addr,
            prefix_len,
        })
    }

    pub fn family(&self) -> Family {
        self.family
    }

    /// Prefix length (≤32 for V4, ≤128 for V6).
    pub fn prefix_len(&self) -> u8 {
        self.prefix_len
    }

    /// The IPv4 network address when this is a V4 route.
    pub fn addr_v4(&self) -> Option<[u8; 4]> {
        match self.family {
            Family::V4 => Some(self.addr_v4),
            Family::V6 => None,
        }
    }

    /// The IPv6 network address when this is a V6 route.
    pub fn addr_v6(&self) -> Option<[u8; 16]> {
        match self.family {
            Family::V4 => None,
            Family::V6 => Some(self.addr_v6),
        }
    }

    /// `0.0.0.0/0`.
    pub fn is_default_v4(&self) -> bool {
        self.family == Family::V4 && self.addr_v4 == [0, 0, 0, 0] && self.prefix_len == 0
    }

    /// `::/0`.
    pub fn is_default_v6(&self) -> bool {
        self.family == Family::V6 && self.addr_v6 == [0; 16] && self.prefix_len == 0
    }

    /// Either family's default route.
    pub fn is_default(&self) -> bool {
        self.is_default_v4() || self.is_default_v6()
    }

    /// Host bits zeroed; idempotent (`r.masked().masked() == r.masked()`).
    pub fn masked(&self) -> Self {
        match self.family {
            Family::V4 => Route { addr_v4: mask_v4(self.addr_v4, self.prefix_len), ..*self },
            Family::V6 => Route { addr_v6: mask_v6(self.addr_v6, self.prefix_len), ..*self },
        }
    }
}

impl std::fmt::Display for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.family {
            Family::V4 => write!(
                f,
                "{}.{}.{}.{}/{}",
                self.addr_v4[0], self.addr_v4[1], self.addr_v4[2], self.addr_v4[3], self.prefix_len
            ),
            Family::V6 => {
                write!(f, "{}/{}", std::net::Ipv6Addr::from(self.addr_v6), self.prefix_len)
            }
        }
    }
}

/// Mask host bits off an IPv4 network address.
fn mask_v4(addr: [u8; 4], prefix_len: u8) -> [u8; 4] {
    let mask: u32 = if prefix_len == 0 {
        0
    } else {
        u32::MAX << (32 - prefix_len as u32)
    };
    (u32::from_be_bytes(addr) & mask).to_be_bytes()
}

/// Mask host bits off an IPv6 network address. `prefix_len` must be ≤128.
fn mask_v6(addr: [u8; 16], prefix_len: u8) -> [u8; 16] {
    let mut masked = [0u8; 16];
    let whole = (prefix_len / 8) as usize;
    let bits = prefix_len % 8;
    masked[..whole].copy_from_slice(&addr[..whole]);
    if bits != 0 {
        masked[whole] = addr[whole] & (0xffu8 << (8 - bits));
    }
    masked
}

/// Fully validated client configuration for one peer/tunnel.
///
/// `Debug` is **hand-written** (blocker A of the T0 peer-auth review §1): this
/// struct stores the WireGuard private key, the optional preshared key and the
/// whole peer-auth PKCS#8 PEM, so a derived `Debug` would print every secret
/// into any `{:?}`/`format!` path (logs, panics, test output). The manual impl
/// below prints field names plus "is it set" + length only.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// Local WireGuard private key (32 raw bytes).
    pub private_key: [u8; 32],
    /// Peer WireGuard public key (32 raw bytes).
    pub peer_public_key: [u8; 32],
    /// Optional WireGuard preshared key (32 raw bytes).
    pub preshared_key: Option<[u8; 32]>,
    pub endpoint: Endpoint,
    pub allowed_ips: Vec<Route>,
    /// DNS servers as IPv4 literals, in config order.
    pub dns_servers: Vec<[u8; 4]>,
    pub mtu: u16,
    /// None = do not bind a fixed port; Some(0) = ephemeral.
    pub listen_port: Option<u16>,
    /// L1 peer-auth 身份私钥（可选）：PKCS#8 Ed25519 PEM **原文**（与
    /// `private_key` 同一 JSON 文档，由 ArkTS 持久化）。`None` = 未配置。
    /// 解析期就用 [`crate::peer_auth::PeerAuthKey::from_pkcs8`] 校验形状。
    /// 是否真的启用由 [`ClientConfig::peer_auth_enabled`] 决定。
    pub peer_auth_key: Option<String>,
    /// L2 peer-auth 开关（JSON 键 `peer_auth_enabled`，默认 **false**）。
    ///
    /// 语义严格二态、**不可混用**：
    /// - **开（true）**：登录上报 `PeerKeys.authPubKey`（Ed25519 公钥的
    ///   32 字节**原始字节**，base64 由 management 侧做），并消费
    ///   Management 下发的 `NetbirdConfig.authToken` 作为绑定的 Signal/Relay
    ///   身份（L3/L4 接线）。**前提**：服务端是 NetBird **0.84.0+** 且已配
    ///   好 `peerAuth.signingKeyFile`（否则签不出 token），并且每个
    ///   Signal/Relay 都已用 `--peer-auth-public-keys` 配好该 Management
    ///   公钥（否则验签失败、被拒连）。
    /// - **关（false，默认）**：完全 legacy —— 不上报公钥、不消费
    ///   `authToken`（即使服务端意外下发也不读），relay 只走
    ///   `tokenPayload`/`tokenSignature` 两字段的 v1 通道。
    ///
    /// 开 = true 时 `peer_auth_key` **必须存在**（解析期强制拒绝缺失）；
    /// 关时即使配置了密钥也不会上报。服务端一旦打开
    /// `--peer-auth-required`，关开关会同时失去 signal 与 relay（flag
    /// day），只能作为回退手段。
    pub peer_auth_enabled: bool,
    /// IPv6 overlay 产品开关（JSON 键 `disable_ipv6`，**默认 `true` = 关闭**；
    /// 省略即关闭 —— 设计稿 §3.6 / §7 D2 的 T0 裁定）。
    ///
    /// 语义是"撤回/不启用"，不是"禁用系统 IPv6"：
    /// - **true（默认）**：不向管理端宣告 `PeerCapabilityIPv6Overlay`、
    ///   不接收 `PeerConfig.address_v6`、不下发 `-v6` exit / v6 路由、
    ///   壳层快照完全省略 v6 键（关态中性，H3）。
    /// - **false（显式开启）**：S3 起 `desired_cfg` 才允许含 v6；真正的
    ///   能力位宣告属 S4（本阶段该值只影响 core 侧 `desired_cfg` 与壳层
    ///   快照，`grpc.rs` 能力位保持逐字节不变，H1）。
    ///
    /// 非法值按既有风格报 `ConfigError::Field { field: "disable_ipv6" }`。
    pub disable_ipv6: bool,
}

/// Sensitive-material discipline (blocker A): field names + "set/unset" +
/// byte counts only. The WireGuard private key, the preshared key and the
/// peer-auth PEM body NEVER reach a formatter. `peer_public_key` is public
/// material and stays printable in base64 (it identifies the tunnel pair).
impl core::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("private_key", &format_args!("<redacted {} bytes>", self.private_key.len()))
            .field("peer_public_key", &crate::util::base64(&self.peer_public_key))
            .field(
                "preshared_key",
                &self
                    .preshared_key
                    .as_ref()
                    .map(|key| format!("<redacted {} bytes>", key.len())),
            )
            .field("endpoint", &self.endpoint)
            .field("allowed_ips", &self.allowed_ips)
            .field("dns_servers", &self.dns_servers)
            .field("mtu", &self.mtu)
            .field("listen_port", &self.listen_port)
            .field(
                "peer_auth_key",
                &self
                    .peer_auth_key
                    .as_ref()
                    .map(|pem| format!("<redacted {} bytes>", pem.len())),
            )
            .field("peer_auth_enabled", &self.peer_auth_enabled)
            .field("disable_ipv6", &self.disable_ipv6)
            .finish()
    }
}

/// Default tunnel MTU when the document omits `mtu`: the OFFICIAL client's
/// `iface.DefaultMTU = 1280` (`client/iface/iface.go:29` @67c2041) — the same
/// value the Android app hands to `VpnService.Builder.setMtu`
/// (`android-client tool/.../IFace.java:73`). Upstream's own
/// `MTU_MIN`/`MTU_MAX` are 576/8192; this client keeps the PLATFORM envelope
/// below (HarmonyOS `VpnConfig.mtu` accepts 576..=1500 — a value outside it
/// makes `VpnConnection.create()` fail, device-verified 2026-09-15).
pub const DEFAULT_MTU: u16 = 1280;
/// Accepted MTU envelope: 576 = IPv4 minimum, 1500 = Ethernet / the upper
/// bound the HarmonyOS `VpnConfig.mtu` declaration accepts.
pub const MTU_MIN: u16 = 576;
pub const MTU_MAX: u16 = 1500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// Malformed JSON document (byte offset is where parsing stopped).
    Json { offset: usize, msg: String },
    /// A named field is missing, duplicated, malformed or out of range.
    Field { field: &'static str, reason: String },
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConfigError::Json { offset, msg } => {
                write!(f, "invalid JSON at byte {offset}: {msg}")
            }
            ConfigError::Field { field, reason } => {
                write!(f, "config field '{field}': {reason}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

// ---------------------------------------------------------------------------
// entry points
// ---------------------------------------------------------------------------

impl ClientConfig {
    /// Parse + validate a JSON document into a [`ClientConfig`].
    pub fn from_json(text: &str) -> Result<ClientConfig, ConfigError> {
        let doc = parse_document(text)?;
        match doc {
            Json::Obj(entries) => config_from_entries(&entries),
            _ => Err(ConfigError::Field {
                field: "(root)",
                reason: "expected a JSON object".into(),
            }),
        }
    }
}

/// Validate-only helper returning the JSON verdict used by the NAPI export
/// `config_validate(json)`. On success the summary NEVER contains key
/// material — only shapes and counts.
pub fn config_validate_json(text: &str) -> String {
    match ClientConfig::from_json(text) {
        Ok(cfg) => {
            let default_route = cfg.allowed_ips.iter().any(Route::is_default);
            let listen = match cfg.listen_port {
                Some(p) => p.to_string(),
                None => "null".to_string(),
            };
            format!(
                "{{\"valid\":true,\"endpoint\":\"{}\",\"mtu\":{},\"routes\":{},\
                 \"default_route\":{},\"dns_servers\":{},\"preshared_key\":{},\
                 \"listen_port\":{}}}",
                json_escape(&cfg.endpoint.to_host_port()),
                cfg.mtu,
                cfg.allowed_ips.len(),
                default_route,
                cfg.dns_servers.len(),
                cfg.preshared_key.is_some(),
                listen,
            )
        }
        Err(e) => format!(
            "{{\"valid\":false,\"error\":\"{}\"}}",
            json_escape(&e.to_string())
        ),
    }
}

// ---------------------------------------------------------------------------
// field mapping + validation
// ---------------------------------------------------------------------------

fn config_from_entries(entries: &[(String, Json)]) -> Result<ClientConfig, ConfigError> {
    let mut private_key: Option<[u8; 32]> = None;
    let mut peer_public_key: Option<[u8; 32]> = None;
    let mut preshared_key: Option<Option<[u8; 32]>> = None;
    let mut endpoint: Option<Endpoint> = None;
    let mut allowed_ips: Option<Vec<Route>> = None;
    let mut dns_servers: Option<Vec<[u8; 4]>> = None;
    let mut mtu: Option<u16> = None;
    let mut listen_port: Option<Option<u16>> = None;
    let mut peer_auth_key: Option<String> = None;
    let mut peer_auth_enabled: Option<bool> = None;
    // S3 product switch: IPv6 overlay OFF unless the document says otherwise
    // (omitted = `true`, design §3.6 / §7 D2).
    let mut disable_ipv6: Option<bool> = None;

    for (key, val) in entries {
        macro_rules! dup {
            ($f:literal) => {
                return Err(ConfigError::Field {
                    field: $f,
                    reason: "duplicate field".into(),
                })
            };
        }
        match key.as_str() {
            "private_key" => {
                if private_key.is_some() {
                    dup!("private_key")
                }
                private_key = Some(field_key(val, "private_key")?);
            }
            "peer_public_key" => {
                if peer_public_key.is_some() {
                    dup!("peer_public_key")
                }
                peer_public_key = Some(field_key(val, "peer_public_key")?);
            }
            "preshared_key" => {
                if preshared_key.is_some() {
                    dup!("preshared_key")
                }
                preshared_key = Some(match val {
                    Json::Null => None,
                    v => Some(field_key(v, "preshared_key")?),
                });
            }
            "endpoint" => {
                if endpoint.is_some() {
                    dup!("endpoint")
                }
                let s = field_str(val, "endpoint")?;
                endpoint = Some(parse_endpoint(&s)?);
            }
            "allowed_ips" => {
                if allowed_ips.is_some() {
                    dup!("allowed_ips")
                }
                let arr = field_arr(val, "allowed_ips")?;
                let mut routes = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item.as_str_ok("allowed_ips")?;
                    routes.push(parse_cidr_v4(&s)?);
                }
                allowed_ips = Some(routes);
            }
            "dns_servers" => {
                if dns_servers.is_some() {
                    dup!("dns_servers")
                }
                let arr = field_arr(val, "dns_servers")?;
                let mut dns = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item.as_str_ok("dns_servers")?;
                    dns.push(parse_ipv4(&s).ok_or_else(|| ConfigError::Field {
                        field: "dns_servers",
                        reason: format!("'{s}' is not an IPv4 dotted quad"),
                    })?);
                }
                dns_servers = Some(dns);
            }
            "mtu" => {
                if mtu.is_some() {
                    dup!("mtu")
                }
                let n = field_num(val, "mtu")?;
                let m = u16::try_from(n).map_err(|_| mtu_range_err(n))?;
                if !(MTU_MIN..=MTU_MAX).contains(&m) {
                    return Err(mtu_range_err(n));
                }
                mtu = Some(m);
            }
            "listen_port" => {
                if listen_port.is_some() {
                    dup!("listen_port")
                }
                match val {
                    Json::Null => listen_port = Some(None),
                    v => {
                        let n = field_num(v, "listen_port")?;
                        let p = u16::try_from(n).map_err(|_| ConfigError::Field {
                            field: "listen_port",
                            reason: format!("{n} is outside 0..=65535"),
                        })?;
                        listen_port = Some(Some(p));
                    }
                }
            }
            "peer_auth_key" => {
                if peer_auth_key.is_some() {
                    dup!("peer_auth_key")
                }
                let s = field_str(val, "peer_auth_key")?;
                // L1：只在解析期校验「能解析成 Ed25519 PKCS#8」；密钥原文原样
                // 保留（壳层回写用），开关与上报/消费属于 L5。
                crate::peer_auth::PeerAuthKey::from_pkcs8(s.as_bytes()).map_err(|e| {
                    ConfigError::Field {
                        field: "peer_auth_key",
                        reason: format!("not a PKCS#8 Ed25519 private key: {e}"),
                    }
                })?;
                peer_auth_key = Some(s.to_string());
            }
            "peer_auth_enabled" => {
                if peer_auth_enabled.is_some() {
                    dup!("peer_auth_enabled")
                }
                peer_auth_enabled = Some(field_bool(val, "peer_auth_enabled")?);
            }
            "disable_ipv6" => {
                if disable_ipv6.is_some() {
                    dup!("disable_ipv6")
                }
                disable_ipv6 = Some(field_bool(val, "disable_ipv6")?);
            }
            other => {
                return Err(ConfigError::Field {
                    field: "(root)",
                    reason: format!("unknown field '{other}'"),
                })
            }
        }
    }

    let missing = |f: &'static str| ConfigError::Field {
        field: f,
        reason: "missing required field".into(),
    };
    let peer_auth_enabled = peer_auth_enabled.unwrap_or(false);
    // T0 D2: omitted = OFF. The switch only gates the S3 `desired_cfg` / shell
    // projection; the management capability bit stays untouched until S4 (H1).
    let disable_ipv6 = disable_ipv6.unwrap_or(true);
    // L2: 二态不可混 —— 开但缺身份密钥就无法上报 authPubKey，而服务端一旦
    // 要求认证就会同时失去 signal 与 relay；在解析期就拒绝，别让连接期才炸。
    if peer_auth_enabled && peer_auth_key.is_none() {
        return Err(ConfigError::Field {
            field: "peer_auth_enabled",
            reason: "requires 'peer_auth_key' (PKCS#8 Ed25519 private key): enabling \
                     peer-auth reports authPubKey and consumes authToken, so the identity \
                     key must be configured in the same document"
                .into(),
        });
    }
    Ok(ClientConfig {
        private_key: private_key.ok_or_else(|| missing("private_key"))?,
        peer_public_key: peer_public_key.ok_or_else(|| missing("peer_public_key"))?,
        preshared_key: preshared_key.unwrap_or(None),
        endpoint: endpoint.ok_or_else(|| missing("endpoint"))?,
        allowed_ips: allowed_ips.unwrap_or_default(),
        dns_servers: dns_servers.unwrap_or_default(),
        mtu: mtu.unwrap_or(DEFAULT_MTU),
        listen_port: listen_port.unwrap_or(None),
        peer_auth_key,
        peer_auth_enabled,
        disable_ipv6,
    })
}

fn mtu_range_err(got: u64) -> ConfigError {
    ConfigError::Field {
        field: "mtu",
        reason: format!("{got} is outside {MTU_MIN}..={MTU_MAX}"),
    }
}

/// 44-char base64 -> 32 raw bytes (strict RFC 4648, single '=' pad).
fn field_key(val: &Json, field: &'static str) -> Result<[u8; 32], ConfigError> {
    let s = field_str(val, field)?;
    parse_wg_key(&s).ok_or_else(|| ConfigError::Field {
        field,
        reason: "expected 44-char base64 encoding of a 32-byte key".into(),
    })
}

fn field_str<'a>(val: &'a Json, field: &'static str) -> Result<&'a str, ConfigError> {
    val.as_str_ok(field)
}

fn field_num(val: &Json, field: &'static str) -> Result<u64, ConfigError> {
    val.as_uint_ok(field)
}

fn field_bool(val: &Json, field: &'static str) -> Result<bool, ConfigError> {
    val.as_bool_ok(field)
}

fn field_arr<'a>(val: &'a Json, field: &'static str) -> Result<&'a [Json], ConfigError> {
    val.as_arr_ok(field)
}

impl Json {
    fn as_str_ok(&self, field: &'static str) -> Result<&str, ConfigError> {
        match self {
            Json::Str(s) => Ok(s),
            _ => Err(ConfigError::Field {
                field,
                reason: "expected a JSON string".into(),
            }),
        }
    }
    fn as_uint_ok(&self, field: &'static str) -> Result<u64, ConfigError> {
        match self {
            Json::Num(n) => Ok(*n),
            _ => Err(ConfigError::Field {
                field,
                reason: "expected a non-negative integer".into(),
            }),
        }
    }
    fn as_bool_ok(&self, field: &'static str) -> Result<bool, ConfigError> {
        match self {
            Json::Bool(b) => Ok(*b),
            _ => Err(ConfigError::Field {
                field,
                reason: "expected a JSON boolean".into(),
            }),
        }
    }
    fn as_arr_ok(&self, field: &'static str) -> Result<&[Json], ConfigError> {
        match self {
            Json::Arr(items) => Ok(items),
            _ => Err(ConfigError::Field {
                field,
                reason: "expected a JSON array of strings".into(),
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// scalar parsers (no panics; explicit errors)
// ---------------------------------------------------------------------------

const B64_REV: fn(u8) -> Option<u8> = |c| match c {
    b'A'..=b'Z' => Some(c - b'A'),
    b'a'..=b'z' => Some(c - b'a' + 26),
    b'0'..=b'9' => Some(c - b'0' + 52),
    b'+' => Some(62),
    b'/' => Some(63),
    _ => None,
};

/// Strict WireGuard key text: exactly 44 chars, base64 (RFC 4648 std
/// alphabet) with one trailing '=', decoding to exactly 32 bytes.
pub fn parse_wg_key(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 44 || b[43] != b'=' {
        return None;
    }
    let mut out = [0u8; 32];
    // 10 full quads: chars 0..40 -> bytes 0..30
    for (qi, quad) in b[..40].chunks_exact(4).enumerate() {
        let mut vals = [0u8; 4];
        for (i, &c) in quad.iter().enumerate() {
            vals[i] = B64_REV(c)?;
        }
        let n = ((vals[0] as u32) << 18)
            | ((vals[1] as u32) << 12)
            | ((vals[2] as u32) << 6)
            | (vals[3] as u32);
        out[qi * 3] = (n >> 16) as u8;
        out[qi * 3 + 1] = (n >> 8) as u8;
        out[qi * 3 + 2] = n as u8;
    }
    // final quad: 3 chars + '=' -> 2 bytes (30..32)
    let mut vals = [0u8; 3];
    for (i, &c) in b[40..43].iter().enumerate() {
        vals[i] = B64_REV(c)?;
    }
    let n = ((vals[0] as u32) << 18) | ((vals[1] as u32) << 12) | ((vals[2] as u32) << 6);
    out[30] = (n >> 16) as u8;
    out[31] = (n >> 8) as u8;
    Some(out)
}

/// Strict dotted-quad IPv4: 4 decimal octets 0..=255, no leading zeros
/// (except "0" itself), digits only.
pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || p.len() > 3 || (p.len() > 1 && p.starts_with('0')) {
            return None;
        }
        let mut v: u16 = 0;
        for c in p.bytes() {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as u16;
        }
        if v > 255 {
            return None;
        }
        out[i] = v as u8;
    }
    Some(out)
}

/// Strict IPv4 CIDR: `a.b.c.d` (implied /32) or `a.b.c.d/p`, p in 0..=32,
/// host bits must be zero.
pub fn parse_cidr_v4(s: &str) -> Result<Route, ConfigError> {
    let bad = |reason: String| -> ConfigError {
        ConfigError::Field {
            field: "allowed_ips",
            reason,
        }
    };
    let (addr_part, prefix) = match s.split_once('/') {
        None => (s, 32u8),
        Some((a, p)) => {
            let p: u8 = p.parse().map_err(|_| bad(format!("bad prefix length in '{s}'")))?;
            if p > 32 {
                return Err(bad(format!("prefix length {p} > 32 in '{s}'")));
            }
            (a, p)
        }
    };
    let addr = parse_ipv4(addr_part).ok_or_else(|| bad(format!("'{addr_part}' is not an IPv4 dotted quad")))?;
    // host bits must be zero (strict CIDR, RFC 4632)
    let prefix = prefix;
    let mask: u32 = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix as u32)
    };
    let net = u32::from_be_bytes(addr);
    if net & !mask != 0 {
        let host_zeroed = u32::to_be_bytes(net & mask);
        return Err(bad(format!(
            "host bits set in '{s}' (use {}.{}.{}.{}/{prefix})",
            host_zeroed[0], host_zeroed[1], host_zeroed[2], host_zeroed[3]
        )));
    }
    Ok(Route::new_v4(addr, prefix).expect("prefix and host bits were validated above"))
}

/// `host:port` endpoint. host = hostname (RFC-ish charset/length) or IPv4
/// literal (fully validated). Port required, 1..=65535 (0 would make the
/// endpoint unusable as a remote). IPv6 (bare or bracketed) -> explicit
/// not-supported error.
pub fn parse_endpoint(s: &str) -> Result<Endpoint, ConfigError> {
    let bad = |reason: String| -> ConfigError {
        ConfigError::Field {
            field: "endpoint",
            reason,
        }
    };
    if s.starts_with('[') {
        return Err(bad("bracketed IPv6 endpoints not supported (IPv4 only)".into()));
    }
    // host must not contain ':'; exactly one ':' separating host and port
    if s.matches(':').count() != 1 {
        return Err(bad("expected exactly 'host:port'".into()));
    }
    let (host, port_str) = s.split_once(':').ok_or_else(|| bad("expected 'host:port'".into()))?;
    if host.is_empty() {
        return Err(bad("empty host".into()));
    }
    if host.len() > 253 {
        return Err(bad(format!("host longer than 253 chars ({})", host.len())));
    }
    for label in host.split('.') {
        if label.is_empty() {
            return Err(bad(format!("empty label in host '{host}'")));
        }
        if label.len() > 63 {
            return Err(bad(format!("label longer than 63 chars in host '{host}'")));
        }
        for c in label.bytes() {
            let ok = c.is_ascii_alphanumeric() || c == b'-' || c == b'_';
            if !ok {
                return Err(bad(format!(
                    "invalid character '{}' in host (letters/digits/-/_ only)",
                    c as char
                )));
            }
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(bad(format!("label starts/ends with '-' in host '{host}'")));
        }
    }
    let port: u32 = port_str.parse().map_err(|_| bad(format!("bad port '{port_str}'")))?;
    let port = u16::try_from(port).map_err(|_| bad(format!("port {port} outside 0..=65535")))?;
    if port == 0 {
        return Err(bad("port 0 is not a valid remote endpoint".into()));
    }
    // if it looks numeric it must be a VALID ipv4 literal (catch 999.1.1.1)
    let host_is_ipv4 = host.bytes().all(|c| c.is_ascii_digit() || c == b'.');
    if host_is_ipv4 && parse_ipv4(host).is_none() {
        return Err(bad(format!("'{host}' looks like an IPv4 literal but is invalid")));
    }
    Ok(Endpoint {
        host: host.to_string(),
        port,
        host_is_ipv4,
    })
}

// ---------------------------------------------------------------------------
// minimal strict JSON reader (serde_json is not in the offline cache)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Num(u64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

const MAX_DEPTH: usize = 32;

/// Strict single-document parse. `pub(crate)`: shared with the management
/// client (`management.rs`), which maps the same JSON reader onto management
/// API responses. Unknown/extra fields are the CALLER's concern here.
pub(crate) fn parse_document(text: &str) -> Result<Json, ConfigError> {
    let mut p = Parser { s: text.as_bytes(), pos: 0, depth: 0 };
    let v = p.value()?;
    p.skip_ws();
    if p.pos != p.s.len() {
        return Err(p.err("trailing characters after JSON value"));
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn err(&self, msg: &str) -> ConfigError {
        ConfigError::Json {
            offset: self.pos,
            msg: msg.into(),
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }
    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }
    fn expect(&mut self, c: u8) -> Result<(), ConfigError> {
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err(&format!("expected '{}'", c as char)))
        }
    }

    fn value(&mut self) -> Result<Json, ConfigError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.err("JSON nesting too deep"));
        }
        self.skip_ws();
        let v = match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            Some(_) => Err(self.err("unexpected character")),
            None => Err(self.err("unexpected end of input")),
        };
        self.depth -= 1;
        v
    }

    fn literal(&mut self, word: &str, v: Json) -> Result<Json, ConfigError> {
        if self.s[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(v)
        } else {
            Err(self.err(&format!("invalid literal (expected '{word}')")))
        }
    }

    fn number(&mut self) -> Result<Json, ConfigError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            return Err(self.err("negative numbers not accepted in config"));
        }
        while self.peek().map_or(false, |c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(self.err("bad number"));
        }
        let digits = &self.s[start..self.pos];
        if digits.len() > 1 && digits[0] == b'0' {
            return Err(self.err("leading zero in number"));
        }
        match self.peek() {
            Some(b'.' | b'e' | b'E') => {
                return Err(self.err("non-integer numbers not accepted in config"))
            }
            _ => {}
        }
        let text = core::str::from_utf8(digits).map_err(|_| self.err("bad number"))?;
        text.parse::<u64>()
            .map(Json::Num)
            .map_err(|_| self.err("number out of range"))
    }

    fn string(&mut self) -> Result<String, ConfigError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let esc = self.peek().ok_or_else(|| self.err("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        _ => return Err(self.err("invalid escape")),
                    }
                }
                Some(c) if c < 0x20 => {
                    return Err(self.err("raw control character in string"))
                }
                Some(_) => {
                    // input is &str (valid UTF-8); copy one full char
                    let rest = core::str::from_utf8(&self.s[self.pos..])
                        .map_err(|_| self.err("invalid UTF-8"))?;
                    let ch = rest.chars().next().ok_or_else(|| self.err("bad string"))?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn unicode_escape(&mut self) -> Result<char, ConfigError> {
        let hi = self.hex4()?;
        match hi {
            0xD800..=0xDBFF => {
                // surrogate pair: \uXXXX\uYYYY
                if self.peek() != Some(b'\\') {
                    return Err(self.err("lone high surrogate"));
                }
                self.pos += 1;
                if self.peek() != Some(b'u') {
                    return Err(self.err("lone high surrogate"));
                }
                self.pos += 1;
                let lo = self.hex4()?;
                if !(0xDC00..=0xDFFF).contains(&lo) {
                    return Err(self.err("invalid low surrogate"));
                }
                let cp = 0x10000 + (((hi - 0xD800) as u32) << 10) + (lo - 0xDC00) as u32;
                char::from_u32(cp).ok_or_else(|| self.err("invalid code point"))
            }
            0xDC00..=0xDFFF => Err(self.err("lone low surrogate")),
            _ => char::from_u32(hi as u32).ok_or_else(|| self.err("invalid code point")),
        }
    }

    fn hex4(&mut self) -> Result<u16, ConfigError> {
        let mut v: u16 = 0;
        for _ in 0..4 {
            let c = self.peek().ok_or_else(|| self.err("truncated \\u escape"))?;
            let d = (c as char)
                .to_digit(16)
                .ok_or_else(|| self.err("invalid hex digit in \\u escape"))?;
            v = v * 16 + d as u16;
            self.pos += 1;
        }
        Ok(v)
    }

    fn array(&mut self) -> Result<Json, ConfigError> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(self.err("expected ',' or ']' in array")),
            }
        }
    }

    fn object(&mut self) -> Result<Json, ConfigError> {
        self.expect(b'{')?;
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(entries));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.skip_ws();
            self.expect(b':')?;
            let val = self.value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(entries));
                }
                _ => return Err(self.err("expected ',' or '}' in object")),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // 32 arbitrary bytes -> 44-char base64 helper (encoder from util.rs)
    fn key_text(seed: u8) -> String {
        let bytes: Vec<u8> = (0..32u8)
            .map(|i| i.wrapping_mul(seed).wrapping_add(seed))
            .collect();
        crate::util::base64(&bytes)
    }

    fn valid_doc() -> String {
        format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"vpn.example.com:51820\",\
              \"allowed_ips\":[\"10.0.0.0/24\",\"0.0.0.0/0\"],\
              \"dns_servers\":[\"1.1.1.1\"],\"mtu\":1360,\"listen_port\":33333}}",
            key_text(1),
            key_text(2)
        )
    }

    #[test]
    fn full_valid_config_parses() {
        let cfg = ClientConfig::from_json(&valid_doc()).expect("valid doc must parse");
        assert_eq!(cfg.endpoint.host, "vpn.example.com");
        assert_eq!(cfg.endpoint.port, 51820);
        assert!(!cfg.endpoint.host_is_ipv4);
        assert_eq!(cfg.mtu, 1360);
        assert_eq!(cfg.listen_port, Some(33333));
        assert_eq!(cfg.dns_servers, vec![[1, 1, 1, 1]]);
        assert_eq!(cfg.allowed_ips.len(), 2);
        assert!(cfg.allowed_ips[1].is_default());
        assert!(!cfg.allowed_ips[0].is_default());
        // key decodes back to the seeded bytes
        let expected: Vec<u8> = (0..32u8).map(|i| i.wrapping_add(1)).collect();
        assert_eq!(cfg.private_key, expected[..]);
    }

    #[test]
    fn minimal_config_gets_defaults() {
        let doc = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"10.0.0.1:443\",\"allowed_ips\":[]}}",
            key_text(3),
            key_text(4)
        );
        let cfg = ClientConfig::from_json(&doc).expect("minimal doc must parse");
        assert_eq!(cfg.mtu, DEFAULT_MTU);
        assert_eq!(cfg.preshared_key, None);
        assert_eq!(cfg.listen_port, None);
        assert!(cfg.dns_servers.is_empty());
        assert!(cfg.allowed_ips.is_empty());
        assert_eq!(cfg.endpoint.host, "10.0.0.1");
        assert!(cfg.endpoint.host_is_ipv4);
    }

    #[test]
    fn explicit_null_optionals_accepted() {
        let doc = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"preshared_key\":null,\"listen_port\":null,\
              \"endpoint\":\"peer:1\",\"allowed_ips\":[\"0.0.0.0/0\"]}}",
            key_text(5),
            key_text(6)
        );
        let cfg = ClientConfig::from_json(&doc).expect("null optionals accepted");
        assert_eq!(cfg.preshared_key, None);
        assert_eq!(cfg.listen_port, None);
        assert!(cfg.allowed_ips[0].is_default());
    }

    #[test]
    fn preshared_key_round_trips() {
        let doc = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"preshared_key\":\"{}\",\
              \"endpoint\":\"p:80\",\"allowed_ips\":[\"192.168.0.0/16\"]}}",
            key_text(7),
            key_text(8),
            key_text(9)
        );
        let cfg = ClientConfig::from_json(&doc).expect("psk doc must parse");
        let expected: Vec<u8> = (0..32u8).map(|i| i.wrapping_mul(9).wrapping_add(9)).collect();
        assert_eq!(cfg.preshared_key.unwrap(), expected[..]);
    }

    #[test]
    fn rejects_bad_key_base64() {
        let doc = format!(
            "{{\"private_key\":\"not!!!a==valid==key==value==here\",\"\
             peer_public_key\":\"{}\",\"endpoint\":\"h:1\",\"allowed_ips\":[]}}",
            key_text(2)
        );
        let err = ClientConfig::from_json(&doc).unwrap_err();
        assert_eq!(err.to_string(), "config field 'private_key': expected 44-char base64 encoding of a 32-byte key");
    }

    #[test]
    fn rejects_key_with_wrong_length() {
        for truncated in [43usize, 42] {
            let mut k = key_text(1);
            k.truncate(truncated);
            let doc = format!(
                "{{\"private_key\":\"{k}\",\"peer_public_key\":\"{}\",\
                  \"endpoint\":\"h:1\",\"allowed_ips\":[]}}",
                key_text(2)
            );
            let err = ClientConfig::from_json(&doc).unwrap_err();
            assert!(
                err.to_string().contains("private_key"),
                "truncated to {truncated}: {err}"
            );
        }
        // one char too many
        let mut k = key_text(1);
        k.push('A');
        let doc = format!(
            "{{\"private_key\":\"{k}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"h:1\",\"allowed_ips\":[]}}",
            key_text(2)
        );
        assert!(ClientConfig::from_json(&doc).is_err());
        // valid base64 of 16 bytes must not pass as a key
        let short = crate::util::base64(&[0u8; 16]);
        let doc = format!(
            "{{\"private_key\":\"{short}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"h:1\",\"allowed_ips\":[]}}",
            key_text(2)
        );
        assert!(ClientConfig::from_json(&doc).is_err());
    }

    #[test]
    fn rejects_bad_cidr() {
        let mk = |route: &str| {
            format!(
                "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
                  \"endpoint\":\"h:1\",\"allowed_ips\":[\"{route}\"]}}",
                key_text(1),
                key_text(2)
            )
        };
        for route in ["10.0.0.0/33", "10.0.0/24", "300.1.1.1/8", "10.0.0.1/8", "010.1.0.0/8", "fe80::/10"] {
            let err = ClientConfig::from_json(&mk(route)).unwrap_err();
            assert!(
                err.to_string().contains("allowed_ips"),
                "route '{route}' rejected with wrong field: {err}"
            );
        }
        // /0 default route and bare address (implied /32) are fine
        assert!(ClientConfig::from_json(&mk("0.0.0.0/0")).is_ok());
        assert!(ClientConfig::from_json(&mk("10.1.2.3")).is_ok());
    }

    #[test]
    fn rejects_bad_mtu() {
        let mk = |mtu: &str| {
            format!(
                "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
                  \"endpoint\":\"h:1\",\"allowed_ips\":[],\"mtu\":{mtu}}}",
                key_text(1),
                key_text(2)
            )
        };
        for mtu in ["0", "575", "1501", "65536", "-1", "1420.5", "\"1420\""] {
            assert!(
                ClientConfig::from_json(&mk(mtu)).is_err(),
                "mtu {mtu} must be rejected"
            );
        }
        assert!(ClientConfig::from_json(&mk("576")).is_ok());
        assert!(ClientConfig::from_json(&mk("1500")).is_ok());
    }

    #[test]
    fn rejects_bad_endpoint() {
        let mk = |ep: &str| {
            format!(
                "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
                  \"endpoint\":\"{ep}\",\"allowed_ips\":[]}}",
                key_text(1),
                key_text(2)
            )
        };
        for ep in [
            ":51820",
            "host:",
            "host:0",
            "host:70000",
            "host:x",
            "host :51820",
            "[::1]:51820",
            "host:51820:9",
            "999.1.1.1:80",
            "1.2.3.4:80", // valid, control below
        ] {
            let res = ClientConfig::from_json(&mk(ep));
            if ep == "1.2.3.4:80" {
                assert!(res.is_ok(), "valid ipv4 endpoint rejected: {err:?}", err = res.err());
            } else {
                assert!(res.is_err(), "endpoint '{ep}' must be rejected");
            }
        }
    }

    #[test]
    fn rejects_bad_dns_and_unknown_and_duplicate_fields() {
        let mk = |dns: &str| {
            format!(
                "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
                  \"endpoint\":\"h:1\",\"allowed_ips\":[],\"dns_servers\":{dns}}}",
                key_text(1),
                key_text(2)
            )
        };
        for dns in ["\"1.2.3\"", "\"1.2.3.4.5\"", "\"a.b.c.d\"", "\"010.1.1.1\"", "42"] {
            assert!(
                ClientConfig::from_json(&mk(dns)).is_err(),
                "dns {dns} must be rejected"
            );
        }
        let base = valid_doc();
        // unknown field
        let mut doc = base.trim_end_matches('}').to_string();
        doc.push_str(",\"typo_filed\":1}");
        let err = ClientConfig::from_json(&doc).unwrap_err();
        assert!(err.to_string().contains("unknown field 'typo_filed'"), "{err}");
        // duplicate required field
        let doc = format!(
            "{{\"private_key\":\"{}\",\"private_key\":\"{}\",\
              \"peer_public_key\":\"{}\",\"endpoint\":\"h:1\",\"allowed_ips\":[]}}",
            key_text(1),
            key_text(3),
            key_text(2)
        );
        let err = ClientConfig::from_json(&doc).unwrap_err();
        assert!(err.to_string().contains("duplicate field"), "{err}");
    }

    #[test]
    fn rejects_missing_required_fields() {
        let err = ClientConfig::from_json("{}").unwrap_err();
        assert!(err.to_string().contains("missing required field"), "{err}");
        let doc = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\"}}",
            key_text(1),
            key_text(2)
        );
        let err = ClientConfig::from_json(&doc).unwrap_err();
        assert!(err.to_string().contains("'endpoint'"), "{err}");
    }

    // L1: peer-auth 身份密钥的配置携带：缺失 = 未配置；给了就校验形状
    #[test]
    fn peer_auth_key_is_optional_and_shape_checked() {
        let cfg = ClientConfig::from_json(&valid_doc()).expect("valid doc");
        assert!(cfg.peer_auth_key.is_none(), "缺失 peer_auth_key = 未配置");

        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let pem = key.to_pkcs8_pem();
        let doc = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"vpn.example.com:51820\",\"allowed_ips\":[],\
              \"peer_auth_key\":\"{}\"}}",
            key_text(1),
            key_text(2),
            crate::util::json_escape(&pem)
        );
        let cfg = ClientConfig::from_json(&doc).expect("doc with peer_auth_key");
        assert_eq!(cfg.peer_auth_key.as_deref(), Some(pem.as_str()));

        // 坏 PEM（非 Ed25519）在解析期拒绝，不静默接受
        let bad_pem = "-----BEGIN PRIVATE KEY-----\nnope\n-----END PRIVATE KEY-----\n";
        let bad = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"vpn.example.com:51820\",\"allowed_ips\":[],\
              \"peer_auth_key\":\"{}\"}}",
            key_text(1),
            key_text(2),
            crate::util::json_escape(bad_pem)
        );
        let err = ClientConfig::from_json(&bad).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "peer_auth_key", .. }), "{err}");
    }

    // 阻断 A（T0 评审 §1）：`ClientConfig` 的 Debug 只输出字段名与「是否已
    // 设置」，绝不输出 peer-auth PEM 正文、WireGuard 私钥或预共享密钥。
    // 断言全部在内存里比较字符串，永不打印密钥本身。
    #[test]
    fn debug_output_never_leaks_secret_material() {
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let pem = key.to_pkcs8_pem();
        let psk = key_text(3);
        let doc = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"vpn.example.com:51820\",\"allowed_ips\":[],\
              \"preshared_key\":\"{}\",\
              \"peer_auth_key\":\"{}\",\"peer_auth_enabled\":true}}",
            key_text(1),
            key_text(2),
            psk,
            crate::util::json_escape(&pem)
        );
        let cfg = ClientConfig::from_json(&doc).expect("config carrying secrets");

        let debug = format!("{cfg:?}");
        assert!(
            !debug.contains("BEGIN PRIVATE KEY"),
            "Debug leaked the peer-auth PEM header: {debug}"
        );
        // PEM 正文（任一 base64 折行）都不得出现。
        let pem_body_line = pem.lines().nth(1).expect("PEM body line");
        assert!(
            !debug.contains(pem_body_line),
            "Debug leaked the peer-auth PEM body: {debug}"
        );
        assert!(
            !debug.contains(key_text(1).as_str()),
            "Debug leaked the WireGuard private key: {debug}"
        );
        assert!(!debug.contains(&psk), "Debug leaked the preshared key: {debug}");

        // 允许的信息仍在：字段名 + 是否已设置 + 长度。
        assert!(debug.contains("ClientConfig"), "{debug}");
        assert!(debug.contains("peer_auth_key"), "{debug}");
        assert!(debug.contains("preshared_key"), "{debug}");
        assert!(debug.contains("redacted"), "secret fields must say redacted: {debug}");
        assert!(debug.contains("peer_auth_enabled: true"), "{debug}");

        // 未配置的可选密钥如实显示 None（不是被吞掉的字段）。
        let bare = ClientConfig::from_json(&valid_doc()).expect("valid doc");
        let bare_debug = format!("{bare:?}");
        assert!(bare_debug.contains("peer_auth_key: None"), "{bare_debug}");
        assert!(bare_debug.contains("preshared_key: None"), "{bare_debug}");
        assert!(
            !bare_debug.contains(key_text(1).as_str()),
            "Debug leaked the WireGuard private key: {bare_debug}"
        );
    }

    // L2: peer-auth 开关（默认 false；true 必须同时给密钥；重复键拒绝）
    #[test]
    fn peer_auth_enabled_defaults_false_and_requires_key() {
        let cfg = ClientConfig::from_json(&valid_doc()).expect("valid doc");
        assert!(!cfg.peer_auth_enabled, "开关默认 false");

        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let pem = crate::util::json_escape(&key.to_pkcs8_pem());
        let mk = |enabled: &str, key_field: &str| {
            format!(
                "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
                  \"endpoint\":\"vpn.example.com:51820\",\"allowed_ips\":[],\
                  \"peer_auth_enabled\":{enabled}{key_field}}}",
                key_text(1),
                key_text(2),
            )
        };

        // true + 缺 key → 解析期拒绝，错误指向开关并要求密钥
        let err = ClientConfig::from_json(&mk("true", "")).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "peer_auth_enabled", .. }), "{err}");
        assert!(err.to_string().contains("peer_auth_key"), "{err}");

        let key_field = format!(",\"peer_auth_key\":\"{pem}\"");
        // true + 合法 key → 通过
        let cfg = ClientConfig::from_json(&mk("true", &key_field)).expect("enabled with key");
        assert!(cfg.peer_auth_enabled);
        assert!(cfg.peer_auth_key.is_some());

        // false + key 仍合法（密钥已配但开关关闭 = 纯 legacy）
        let cfg = ClientConfig::from_json(&mk("false", &key_field)).expect("disabled with key");
        assert!(!cfg.peer_auth_enabled);
        assert!(cfg.peer_auth_key.is_some());

        // 重复键拒绝
        let doc = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"vpn.example.com:51820\",\"allowed_ips\":[],\
              \"peer_auth_enabled\":true,\"peer_auth_enabled\":false{key_field}}}",
            key_text(1),
            key_text(2),
        );
        let err = ClientConfig::from_json(&doc).unwrap_err();
        assert!(err.to_string().contains("duplicate field"), "{err}");

        // 非布尔拒绝
        let err = ClientConfig::from_json(&mk("\"yes\"", &key_field)).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "peer_auth_enabled", .. }), "{err}");
    }

    // S3 / T0 D2：IPv6 overlay 开关 —— 省略即关闭（`true`），显式 false 才是
    // 开启；非法值与重复键按既有 peer_auth_enabled 风格拒绝。
    #[test]
    fn disable_ipv6_defaults_true_and_parses_strictly() {
        let cfg = ClientConfig::from_json(&valid_doc()).expect("valid doc");
        assert!(cfg.disable_ipv6, "省略 disable_ipv6 ⇒ 关闭（默认 true）");

        let mk = |value: &str| {
            format!(
                "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
                  \"endpoint\":\"vpn.example.com:51820\",\"allowed_ips\":[],\
                  \"disable_ipv6\":{value}}}",
                key_text(1),
                key_text(2),
            )
        };
        let cfg = ClientConfig::from_json(&mk("false")).expect("explicit enable");
        assert!(!cfg.disable_ipv6, "显式 false = 开启");
        let cfg = ClientConfig::from_json(&mk("true")).expect("explicit disable");
        assert!(cfg.disable_ipv6, "显式 true = 关闭");

        // 非布尔拒绝，错误字段指向 disable_ipv6
        let err = ClientConfig::from_json(&mk("\"no\"")).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "disable_ipv6", .. }), "{err}");

        // 重复键拒绝
        let dup = format!(
            "{{\"private_key\":\"{}\",\"peer_public_key\":\"{}\",\
              \"endpoint\":\"vpn.example.com:51820\",\"allowed_ips\":[],\
              \"disable_ipv6\":false,\"disable_ipv6\":true}}",
            key_text(1),
            key_text(2),
        );
        let err = ClientConfig::from_json(&dup).unwrap_err();
        assert!(err.to_string().contains("duplicate field"), "{err}");

        // Debug 白名单带上开关（布尔事实，不是密钥）
        let debug = format!("{:?}", ClientConfig::from_json(&mk("false")).expect("cfg"));
        assert!(debug.contains("disable_ipv6: false"), "{debug}");
    }

    #[test]
    fn rejects_malformed_json_without_panicking() {
        let base = valid_doc();
        let cases = [
            String::new(),
            "{".into(),
            "null".into(),
            "[]".into(),
            "\"str\"".into(),
            "{\"a\":".into(),
            "{\"a\" 1}".into(),
            "{\"a\":\"\\x\"}".into(),
            "{\"a\":01}".into(),
            "[1,2,]]".into(),
            format!("{base} garbage"),
            "{\"a\":\"unterminated".into(),
            "{\"a\":\"\\ud800 lone\"}".into(),
            "{'a':1}".into(),
        ];
        for case in cases {
            let err = ClientConfig::from_json(&case).unwrap_err();
            assert!(!err.to_string().is_empty(), "case {case:?} gave empty error");
        }
        // deep nesting must not blow the stack
        let deep = "[".repeat(200) + &"]".repeat(200);
        assert!(ClientConfig::from_json(&deep).is_err());
    }

    #[test]
    fn validate_json_report_never_contains_key_material() {
        let ok = config_validate_json(&valid_doc());
        assert!(ok.contains("\"valid\":true"), "{ok}");
        assert!(ok.contains("\"default_route\":true"), "{ok}");
        assert!(!ok.contains(key_text(1).as_str()), "summary leaked private key: {ok}");
        let bad = config_validate_json("{\"private_key\":\"oops\"}");
        assert!(bad.contains("\"valid\":false"), "{bad}");
        assert!(bad.contains("\"error\""), "{bad}");
    }

    #[test]
    fn scalar_parsers_direct() {
        assert!(parse_ipv4("1.2.3.4").is_some());
        assert!(parse_ipv4("0.0.0.0").is_some());
        assert!(parse_ipv4("1.2.3").is_none());
        assert!(parse_ipv4("1.2.3.4.5").is_none());
        assert!(parse_ipv4("256.1.1.1").is_none());
        assert!(parse_ipv4("01.2.3.4").is_none());
        let r = parse_cidr_v4("10.0.0.0/8").unwrap();
        assert_eq!(r.prefix_len(), 8);
        assert_eq!(r.addr_v4(), Some([10, 0, 0, 0]));
        assert!(parse_cidr_v4("10.1.2.3/8").is_err(), "host bits must be rejected");
        assert_eq!(parse_cidr_v4("10.1.2.3").unwrap().prefix_len(), 32);
        let k = key_text(11);
        let decoded = parse_wg_key(&k).unwrap();
        let expected: Vec<u8> = (0..32u8).map(|i| i.wrapping_mul(11).wrapping_add(11)).collect();
        assert_eq!(decoded, expected[..]);
        assert!(parse_wg_key("AAAA").is_none());
        assert!(parse_wg_key("AAAAAAA=").is_none());
    }

    fn v6_octets(text: &str) -> [u8; 16] {
        text.parse::<std::net::Ipv6Addr>().expect("valid v6 literal").octets()
    }

    #[test]
    fn route_dual_family_boundaries_and_masking() {
        // v4: /0 and /32 are valid, >32 is not representable.
        let v4_default = Route::new_v4([0, 0, 0, 0], 0).expect("0.0.0.0/0");
        assert_eq!(v4_default.family(), Family::V4);
        assert_eq!(v4_default.addr_v4(), Some([0, 0, 0, 0]));
        assert_eq!(v4_default.addr_v6(), None);
        assert_eq!(v4_default.prefix_len(), 0);
        let v4_host = Route::new_v4([10, 1, 2, 3], 32).expect("10.1.2.3/32");
        assert_eq!(v4_host.addr_v4(), Some([10, 1, 2, 3]));
        assert_eq!(v4_host.addr_v6(), None);
        assert!(Route::new_v4([10, 0, 0, 0], 33).is_none());
        assert!(Route::new_v4([10, 0, 0, 0], 255).is_none());

        // The constructor is STRICT: non-zero host bits are rejected.
        assert!(Route::new_v4([10, 0, 0, 1], 24).is_none());
        assert!(Route::new_v4([10, 1, 2, 3], 24).is_none());
        // A pre-masked address is accepted, and `masked()` is idempotent.
        let v4_lan = Route::new_v4([10, 1, 2, 0], 24).expect("/24");
        assert_eq!(v4_lan.addr_v4(), Some([10, 1, 2, 0]));
        assert_eq!(v4_lan.masked(), v4_lan);
        assert_eq!(v4_lan.masked().masked(), v4_lan);
        assert_eq!(v4_lan.masked().addr_v4(), Some([10, 1, 2, 0]));

        // v6: /0, /128 and >128.
        let v6_default = Route::new_v6([0; 16], 0).expect("::/0");
        assert_eq!(v6_default.family(), Family::V6);
        assert_eq!(v6_default.addr_v6(), Some([0; 16]));
        assert_eq!(v6_default.addr_v4(), None);
        let host6 = v6_octets("fd00:1234:5678:9abc::1");
        let v6_host = Route::new_v6(host6, 128).expect("/128");
        assert_eq!(v6_host.addr_v6(), Some(host6));
        assert_eq!(v6_host.addr_v4(), None);
        assert!(Route::new_v6([0; 16], 129).is_none());
        assert!(Route::new_v6([0; 16], 255).is_none());

        // v6 host bits are rejected at a byte boundary and at a partial byte.
        let net6 = v6_octets("fd00:1234:5678:9abc::");
        assert!(Route::new_v6(host6, 64).is_none());
        assert!(Route::new_v6([0xff; 16], 10).is_none());
        let v6_net = Route::new_v6(net6, 64).expect("/64");
        assert_eq!(v6_net.addr_v6(), Some(net6));
        assert_eq!(v6_net.masked(), v6_net);
        assert_eq!(v6_net.masked().masked(), v6_net);
        // /10 keeps the top 2 bits of the second byte, everything after is zero.
        let v6_ten = Route::new_v6([0xff, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 10)
            .expect("/10");
        assert_eq!(v6_ten.addr_v6(), Some([0xff, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));

        // Derived order keeps every v4 prefix ahead of every v6 prefix.
        assert!(Route::new_v4([255, 255, 255, 255], 32) < Route::new_v6([0; 16], 0));
    }

    /// Ord key contract: `(family, address bytes, prefix_len)` — IPv4 sorts
    /// before IPv6, and within a family by address first, then prefix length.
    #[test]
    fn route_ord_key_contract() {
        let v4 = |addr: [u8; 4], prefix_len: u8| {
            Route::new_v4(addr, prefix_len).expect("valid v4 test prefix")
        };
        let v6 = |addr: &str, prefix_len: u8| {
            Route::new_v6(v6_octets(addr), prefix_len).expect("valid v6 test prefix")
        };

        // family is the first key: the largest v4 sorts before the smallest v6.
        assert!(v4([255, 255, 255, 255], 32) < v6("::", 0));
        // address before prefix length inside a family.
        assert!(v4([10, 0, 0, 0], 32) < v4([11, 0, 0, 0], 8));
        assert!(v6("fd00::", 128) < v6("fd00::1", 128));
        // prefix length breaks ties for the same address.
        assert!(v4([10, 0, 0, 0], 8) < v4([10, 0, 0, 0], 24));
        assert!(v6("fd00::", 8) < v6("fd00::", 64));
    }

    #[test]
    fn route_default_predicates_are_per_family() {
        let v4_default = Route::new_v4([0, 0, 0, 0], 0).expect("0.0.0.0/0");
        let v6_default = Route::new_v6([0; 16], 0).expect("::/0");
        assert!(v4_default.is_default_v4());
        assert!(!v4_default.is_default_v6());
        assert!(v4_default.is_default());
        assert!(!v6_default.is_default_v4());
        assert!(v6_default.is_default_v6());
        assert!(v6_default.is_default());

        // Same address bytes at a non-zero prefix are NOT default routes.
        assert!(!Route::new_v4([0, 0, 0, 0], 8).expect("/8").is_default());
        assert!(!Route::new_v6([0; 16], 64).expect("/64").is_default());
        assert!(!Route::new_v4([10, 0, 0, 0], 8).expect("/8").is_default());
        assert!(!Route::new_v6(v6_octets("fd00::"), 64).expect("/64").is_default());
    }

    #[test]
    fn route_display_is_family_aware_and_v4_byte_identical() {
        // IPv4 text is byte-identical to the pre-dual-family rendering.
        assert_eq!(
            Route::new_v4([192, 168, 50, 0], 24).expect("/24").to_string(),
            "192.168.50.0/24"
        );
        assert_eq!(Route::new_v4([0, 0, 0, 0], 0).expect("/0").to_string(), "0.0.0.0/0");
        assert_eq!(Route::new_v4([10, 0, 0, 0], 8).expect("/8").to_string(), "10.0.0.0/8");
        assert_eq!(Route::new_v4([10, 99, 8, 0], 24).expect("/24").to_string(), "10.99.8.0/24");
        // Host addresses are not representable at all (strict constructor).
        assert!(Route::new_v4([192, 168, 50, 42], 24).is_none());

        // IPv6 uses Ipv6Addr's Display + /len.
        assert_eq!(
            Route::new_v6(v6_octets("fd00:1234:5678:9abc::"), 64).expect("/64").to_string(),
            "fd00:1234:5678:9abc::/64"
        );
        assert_eq!(Route::new_v6([0; 16], 0).expect("::/0").to_string(), "::/0");
        assert_eq!(
            Route::new_v6(v6_octets("fd2a:85e7:f05b:9218::2"), 128).expect("/128").to_string(),
            "fd2a:85e7:f05b:9218::2/128"
        );
    }
}
