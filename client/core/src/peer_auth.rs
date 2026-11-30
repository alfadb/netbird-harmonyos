//! L1 peer-auth 身份密钥（Ed25519）：生成、加载、签名。
//!
//! 上游背景（netbird v0.84.0 / PR #8493）：客户端持有一把**独立于
//! WireGuard** 的 Ed25519 身份密钥。公钥 32 字节**原始**字节上报
//! `PeerKeys.authPubKey`（management 侧才做 base64，`peer_auth.go:25`），
//! 私钥用于给每次连接的 proof 签名（`shared/peerauth/proof.go:42-56`）；
//! Management 签发的绑定 token（`shared/peerauth/token.go:20-30`，algo=2）
//! 把 `wgPubKey + authPubKey` 绑在一起，Signal/Relay 只持 management 公钥
//! 即可离线校验。
//!
//! 本模块只覆盖 L1：密钥的生成 / 加载 / 签名 + proof 签名消息的纯字节组装。
//! **不做**登录上报（L2）、Signal metadata（L3）、Relay v2 信封（L4）、
//! 开关与编排（L5）——这里没有任何网络/connector 接线，也不决定开关。
//!
//! ## 敏感材料
//! `PeerAuthKey` 内部持 ring 的 `Ed25519KeyPair`。`Debug` 只打印公钥，绝不
//! 经格式化路径泄漏私钥。持久化由壳层（ArkTS）负责：`to_pkcs8_pem()` 给出
//! PKCS#8 PEM，经配置 JSON 的 `peer_auth_key` 字段（与 `private_key` 同一
//! 文档）回传。理由：本仓 `credential.rs` 只有 `InMemoryCredentialStore`
//! （模块头明写不提供安全保证），配置注入是与现有 `private_key` 一致的最小
//! 可用路径（规格 `spec-peer-auth.md` §L1 风险）。
//!
//! ## 与上游的字节级对应
//! - token 是**不透明字节**：客户端不需要解析或验签，只需原样出示并在 proof
//!   里对它签名（规格 §1.3）。
//! - proof 消息 = `"netbird-peer-auth-proof-v1"` ‖ service(u8) ‖
//!   u16be(len token) ‖ token ‖ u64be(ts) ‖ u8(len host) ‖ host
//!   （`shared/peerauth/proof.go:132-146`，本模块 [`build_proof_message`]）。
//! - service：Relay=1、Signal=2（`proof.go:17-20`），防跨服务重放。
//! - host 长度字段是 **u8**（0..=255）：上游在 `NormalizeHostname` 里先拒绝
//!   超过 255 字节的 host（`proof.go:86-96`），所以单字节长度永远不会被
//!   截断；host 长度 128..=255 完全合法。
//! - host 的**规范化**（TrimSpace、小写、去尾点、IP 规范形、punycode A-label）
//!   由本模块的 [`normalize_proof_host`] 提供，Relay 与 Signal 两条 proof
//!   路径**共用同一实现**（T0 评审 §3 阻断 C：上游 `VerifyProof` 要求 wire
//!   host 已规范化，`proof.go:62-69`）。非 ASCII（IDN）host 先用 [`idna`] 转
//!   punycode A-label（UTS46，与上游 `golang.org/x/net/idna` 对齐）再走同一条
//!   规则；IDNA 拒绝的码点返回明确错误。

use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _};

/// proof 消息的域分隔前缀（26 字节 ASCII），上游 `proof.go:22`
/// `proofContext = "netbird-peer-auth-proof-v1"`（字节数 = 26）。
pub const PROOF_CONTEXT: &[u8] = b"netbird-peer-auth-proof-v1";

/// proof 服务号：NetBird Relay（上游 `proof.go:18` `ServiceRelay Service = 1`）。
pub const SERVICE_RELAY: u8 = 1;
/// proof 服务号：NetBird Signal（上游 `proof.go:19` `ServiceSignal Service = 2`）。
pub const SERVICE_SIGNAL: u8 = 2;

/// 绑定 token 的唯一算法号（上游 `token.go:20` `AlgoEd25519 Algo = 2`）。
/// 1 是 legacy HMAC relay token，**永不接受**为绑定 token；算法字节给未来的
/// 后量子签名留了编号空间（`token.go:17-19`）。
pub const ALGO_ED25519: u8 = 2;

/// 公钥原始字节长度（Ed25519 = 32；`token.go:28` 的 `ed25519.PublicKeySize`）。
pub const AUTH_PUB_KEY_LEN: usize = 32;
/// 绑定 token 的线上总长（上游 `token.go:25-29`：algo 1 + sig 64 + payload
/// 76 = 141），客户端只把它当不透明字节。
pub const AUTH_TOKEN_SIZE: usize = 141;

const PEM_BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
const PEM_END: &str = "-----END PRIVATE KEY-----";

/// 身份密钥的错误。错误文案里**不含**任何密钥字节。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerAuthError {
    /// 系统随机源或 ring 的密钥生成失败（ring 的 `Unspecified` 不可细分）。
    Rng,
    /// PEM 结构问题：没有 `PRIVATE KEY` 块、块类型不对、空内容、base64 坏。
    Pem(String),
    /// PKCS#8 DER 不是 Ed25519 私钥（坏长度 / 坏 DER / 非 Ed25519 算法）。
    Key(String),
    /// proof token 长度装不进 u16 长度字段（上游 `ErrMalformedToken`，
    /// `proof.go:133-135`）。**不可 panic**：发布构建 `panic = "abort"`
    /// （T0 评审 §2 阻断 B）。
    TokenTooLong(usize),
    /// host 超过 255 字节（上游 `NormalizeHostname` 先拒绝，`proof.go:92-94`）。
    HostTooLong(usize),
    /// host 为空 / 含 `/[] ` / 控制字符，或 IDNA 转换失败（不能作为 proof 或
    /// gRPC metadata 值）。
    HostInvalid(String),
}

impl core::fmt::Display for PeerAuthError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PeerAuthError::Rng => write!(f, "peer auth key generation failed: no secure random"),
            PeerAuthError::Pem(msg) => write!(f, "invalid peer auth key PEM: {msg}"),
            PeerAuthError::Key(msg) => write!(f, "invalid peer auth key: {msg}"),
            PeerAuthError::TokenTooLong(len) => write!(
                f,
                "proof token length {len} exceeds the u16 length field (upstream proof.go:133-135 \
                 rejects it)"
            ),
            PeerAuthError::HostTooLong(len) => write!(
                f,
                "proof host length {len} exceeds the u8 length field (upstream NormalizeHostname \
                 rejects >255 bytes, proof.go:92-94)"
            ),
            PeerAuthError::HostInvalid(host) => write!(f, "malformed proof host {host:?}"),
        }
    }
}

impl std::error::Error for PeerAuthError {}

/// 本节点的 Ed25519 peer-auth 身份密钥。
///
/// 持 ring 的 [`Ed25519KeyPair`] 与构造时已验证的 PKCS#8 DER（`to_pkcs8_pem`
/// 的原始字节——ring 不回吐 seed，故随值保存）。密钥材料敏感：`Debug` 只暴露
/// 公钥；`to_pkcs8_pem` 是方法而非格式化器，不可能被日志顺手打印出来。
pub struct PeerAuthKey {
    keypair: Ed25519KeyPair,
    /// 构造时已验证的 PKCS#8 DER（`to_pkcs8_pem` 回吐的原始字节）。ring 的
    /// `Ed25519KeyPair` 不回吐 seed，故随值保存，供 `Clone` 与导出使用。
    pkcs8: Vec<u8>,
}

// 密钥材料敏感：Debug 只打印公钥，绝不打印私钥（同 `EnvelopeKeyPair` 的约束）。
impl core::fmt::Debug for PeerAuthKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PeerAuthKey")
            .field(
                "public_key",
                &base64::engine::general_purpose::STANDARD.encode(self.public_key()),
            )
            .finish_non_exhaustive()
    }
}

impl Clone for PeerAuthKey {
    /// 重新解析已验收的 DER——ring 的 `Ed25519KeyPair` 不实现 `Clone`。
    fn clone(&self) -> Self {
        let keypair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&self.pkcs8)
            .expect("PeerAuthKey holds PKCS#8 accepted at construction");
        Self {
            keypair,
            pkcs8: self.pkcs8.clone(),
        }
    }
}

impl PeerAuthKey {
    /// 生成一把全新的身份密钥（ring `Ed25519KeyPair::generate_pkcs8` +
    /// `SystemRandom`，输出 PKCS#8 v2，含公钥）。
    pub fn generate() -> Result<Self, PeerAuthError> {
        let doc =
            Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| PeerAuthError::Rng)?;
        Self::from_der(doc.as_ref().to_vec())
    }

    /// 从 PKCS#8 加载：同时接受 PEM（`-----BEGIN PRIVATE KEY-----`）与裸 DER。
    ///
    /// - PKCS#8 v1（`openssl genpkey -algorithm ed25519` 的形状）与 v2（ring
    ///   自身生成的形状）都接受；v2 会校验公私钥一致。
    /// - 坏长度 / 坏 PEM / 非 Ed25519（如 ECDSA/RSA PKCS#8）一律拒绝。
    pub fn from_pkcs8(pem_or_der: &[u8]) -> Result<Self, PeerAuthError> {
        Self::from_der(pkcs8_der_from_input(pem_or_der)?)
    }

    fn from_der(der: Vec<u8>) -> Result<Self, PeerAuthError> {
        if der.is_empty() {
            return Err(PeerAuthError::Key("empty key material".into()));
        }
        // v1（openssl genpkey，无公钥）与 v2（ring 生成，含公钥并校验一致）都
        // 接受：上游 management 的 keyfile.go:48-55 用 x509.ParsePKCS8PrivateKey，
        // 同样是两版都收。非 Ed25519 的 OID 由 ring 在这一步拒绝。
        let keypair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der)
            .map_err(|e| PeerAuthError::Key(e.to_string()))?;
        Ok(Self {
            keypair,
            pkcs8: der,
        })
    }

    /// 公钥的 **32 字节原始字节**（不是 base64——base64 是 management 侧的
    /// 编码，见 `peer_auth.go:25`）。
    pub fn public_key(&self) -> [u8; AUTH_PUB_KEY_LEN] {
        let mut out = [0u8; AUTH_PUB_KEY_LEN];
        out.copy_from_slice(self.keypair.public_key().as_ref());
        out
    }

    /// 对消息签名，返回 Ed25519 签名的原始 64 字节（proof 的
    /// `x-netbird-auth-sig-bin` 用这个字节串）。
    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        let sig = self.keypair.sign(msg);
        let mut out = [0u8; 64];
        out.copy_from_slice(sig.as_ref());
        out
    }

    /// 导出 PKCS#8 PEM（`-----BEGIN PRIVATE KEY-----`，64 列 base64），供壳层
    /// 持久化后经配置 `peer_auth_key` 回传。**敏感材料**：调用方不得写日志。
    pub fn to_pkcs8_pem(&self) -> String {
        let encoded = base64::engine::general_purpose::STANDARD.encode(&self.pkcs8);
        let mut pem = String::with_capacity(PEM_BEGIN.len() + encoded.len() + PEM_END.len() + 8);
        pem.push_str(PEM_BEGIN);
        pem.push('\n');
        for chunk in encoded.as_bytes().chunks(64) {
            pem.push_str(core::str::from_utf8(chunk).expect("base64 output is ASCII"));
            pem.push('\n');
        }
        pem.push_str(PEM_END);
        pem.push('\n');
        pem
    }
}

/// PEM 或裸 DER → PKCS#8 DER 字节。PEM 只认 `PRIVATE KEY` 块（与上游
/// keyfile.go:13 `pemTypePrivateKey = "PRIVATE KEY"` 一致）；不含 PEM 标记的
/// 输入按裸 DER 处理，PKCS#8 结构校验全部交给 ring。
fn pkcs8_der_from_input(input: &[u8]) -> Result<Vec<u8>, PeerAuthError> {
    const PEM_MARKER: &[u8] = b"-----BEGIN";
    if !input.windows(PEM_MARKER.len()).any(|w| w == PEM_MARKER) {
        return Ok(input.to_vec());
    }
    let text = core::str::from_utf8(input)
        .map_err(|_| PeerAuthError::Pem("PEM block is not valid UTF-8".into()))?;
    pem_to_der(text)
}

fn pem_to_der(text: &str) -> Result<Vec<u8>, PeerAuthError> {
    let begin = text
        .find(PEM_BEGIN)
        .ok_or_else(|| PeerAuthError::Pem(format!("no {PEM_BEGIN} block")))?;
    let after_begin = &text[begin + PEM_BEGIN.len()..];
    let end = after_begin
        .find(PEM_END)
        .ok_or_else(|| PeerAuthError::Pem(format!("missing {PEM_END}")))?;
    // PEM 正文的换行/空白不属于 base64 字母表（RFC 7468 允许任意折行）。
    let body: String = after_begin[..end]
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if body.is_empty() {
        return Err(PeerAuthError::Pem("empty PEM body".into()));
    }
    base64::engine::general_purpose::STANDARD
        .decode(body.as_bytes())
        .map_err(|e| PeerAuthError::Pem(format!("invalid base64: {e}")))
}

/// 组装 proof 的签名消息（**不含签名本身**），逐字节照抄上游
/// `shared/peerauth/proof.go:132-146`：
///
/// ```text
/// msg = "netbird-peer-auth-proof-v1"(26B)
///     || service(u8: Relay=1, Signal=2)
///     || u16be(len token) || token
///     || u64be(ts_secs)
///     || u8(len host) || host
/// ```
///
/// 调用方保证 `host` 已按上游 [`NormalizeHostname`]（`proof.go:86-96`）规范化：
/// TrimSpace → 小写 → 去尾点、IP 取 `Unmap()` 规范形、域名取 punycode
/// A-label。长度约束与上游同源，且**都是返回的错误**（阻断 B：发布构建
/// `panic = "abort"`，任何断言失败都会带走整个扩展进程）：
/// - `token.len() > u16::MAX` ⇒ [`PeerAuthError::TokenTooLong`]
///   （上游 `proofSignedMessage` 返回 `ErrMalformedToken`，`proof.go:133-135`）；
/// - `host.len() > 255` ⇒ [`PeerAuthError::HostTooLong`]
///   （上游 `NormalizeHostname` 先拒绝，`proof.go:92-94`，因此 `proof.go:142`
///   的 `byte(len(host))` 永不截断；host 长度 128..=255 完全合法）。
///
/// [`NormalizeHostname`]: https://github.com/netbirdio/netbird/blob/v0.84.0/shared/peerauth/proof.go
pub fn build_proof_message(
    service: u8,
    token: &[u8],
    ts_secs: u64,
    host: &str,
) -> Result<Vec<u8>, PeerAuthError> {
    if token.len() > u16::MAX as usize {
        return Err(PeerAuthError::TokenTooLong(token.len()));
    }
    if host.len() > u8::MAX as usize {
        return Err(PeerAuthError::HostTooLong(host.len()));
    }
    let mut msg =
        Vec::with_capacity(PROOF_CONTEXT.len() + 1 + 2 + token.len() + 8 + 1 + host.len());
    msg.extend_from_slice(PROOF_CONTEXT);
    msg.push(service);
    msg.extend_from_slice(&(token.len() as u16).to_be_bytes());
    msg.extend_from_slice(token);
    msg.extend_from_slice(&ts_secs.to_be_bytes());
    msg.push(host.len() as u8);
    msg.extend_from_slice(host.as_bytes());
    Ok(msg)
}

/// The ONE proof-host normalization both proof paths use (T0 review §3,
/// blocker C): `signal.rs` and `relay_client.rs` must produce the SAME host
/// bytes for the same address, because upstream `VerifyProof` requires the
/// WIRE host to already be normalized BEFORE it consults the allow-list
/// (`proof.go:62-69`). Two implementations that disagree on an IPv6 spelling
/// make one of the two services reject an otherwise valid proof.
///
/// Order mirrors upstream `NormalizeHostname` (`proof.go:86-107`):
/// `TrimSpace` → IDNA A-label for a non-ASCII host (`golang.org/x/net/idna`
/// upstream, [`idna::domain_to_ascii`] here) → lower-case → strip ONE trailing
/// dot → an IP address takes its canonical form
/// (`netip.Addr.Unmap().String()`: v4-mapped IPv6 → IPv4, IPv6 zero-compressed)
/// → reject empty, `/[] `, control bytes and >255 bytes (the proof's u8
/// host-length field).
///
/// **Deliberate deviation**: ASCII CONTROL bytes are refused with
/// [`PeerAuthError::HostInvalid`]: the result is also a gRPC ASCII metadata
/// value (`x-netbird-auth-host`), which admits visible ASCII only.
///
/// The caller still owns port/bracket stripping: `RelayUrl::host()` already
/// removed them, and the Signal side strips them from the endpoint. A host
/// that still carries `[...]` or `:` is therefore refused, not reinterpreted.
pub fn normalize_proof_host(host: &str) -> Result<String, PeerAuthError> {
    let trimmed = host.trim();
    // 非 ASCII（IDN）先转 punycode A-label；IP 与 ASCII 路径完全不变。IDNA
    // 拒绝的码点（例如 U+FFFD 替换字符）是明确错误，不 panic、不签任何 host。
    let ascii = if trimmed.is_ascii() {
        None
    } else {
        Some(
            idna::domain_to_ascii(trimmed)
                .map_err(|_| PeerAuthError::HostInvalid(host.to_string()))?,
        )
    };
    let trimmed = ascii.as_deref().unwrap_or(trimmed);
    let lowered = trimmed.to_ascii_lowercase();
    let bare = lowered.strip_suffix('.').unwrap_or(&lowered);
    if bare.is_empty()
        || bare.contains(['/', '[', ']', ' '])
        || bare.chars().any(|c| c.is_ascii_control())
    {
        return Err(PeerAuthError::HostInvalid(host.to_string()));
    }
    let canonical = match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.to_string(),
        Ok(std::net::IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
        Err(_) => bare.to_string(),
    };
    if canonical.len() > u8::MAX as usize {
        return Err(PeerAuthError::HostTooLong(canonical.len()));
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom as RingRandom;
    use ring::signature::{
        EcdsaKeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_ASN1_SIGNING, ED25519,
    };

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// PEM 正文（去掉 BEGIN/END 行）base64 解码，用来验证 PEM→DER 的一致性。
    fn pem_body(pem: &str) -> Vec<u8> {
        let body: String = pem
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .collect::<Vec<_>>()
            .join("");
        base64::engine::general_purpose::STANDARD
            .decode(body)
            .expect("PEM body must be base64")
    }

    // ① 生成 → to_pkcs8_pem → from_pkcs8 → 公钥相同（并验证私钥真的恢复）
    #[test]
    fn generate_pem_roundtrip_keeps_public_key_and_signature() {
        let key = PeerAuthKey::generate().expect("generate");
        let pem = key.to_pkcs8_pem();
        assert!(pem.starts_with("-----BEGIN PRIVATE KEY-----\n"), "{pem}");
        assert!(pem.ends_with("-----END PRIVATE KEY-----\n"), "{pem}");
        // 64 列换行（除最后一行外都不能超过 64 个字符）
        for line in pem.lines().filter(|l| !l.starts_with("-----")) {
            assert!(line.len() <= 64, "PEM line too long: {line}");
        }

        let restored = PeerAuthKey::from_pkcs8(pem.as_bytes()).expect("PEM reload");
        assert_eq!(key.public_key(), restored.public_key());
        // Ed25519 签名是确定性的：同一消息同一密钥签名必须逐字节一致，
        // 这证明恢复的是同一把私钥，而不只是同一段 DER 字节。
        assert_eq!(
            key.sign(b"peer-auth L1 roundtrip"),
            restored.sign(b"peer-auth L1 roundtrip")
        );

        // 裸 DER（PEM 正文解码）同样可读
        let der = pem_body(&pem);
        assert!(
            der.len() > 48,
            "ring 输出 PKCS#8 v2（48B v1 骨架 + 公钥字段），实际 {} 字节",
            der.len()
        );
        let from_der = PeerAuthKey::from_pkcs8(&der).expect("DER reload");
        assert_eq!(key.public_key(), from_der.public_key());

        // openssl 形状的 PKCS#8 v1（无公钥字段，48B）也必须接受：上游
        // management 的 keyfile.go:48-55 用 x509.ParsePKCS8PrivateKey，两版都收。
        let seed = [7u8; 32];
        let reference =
            ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).expect("seed key");
        let mut v1 = vec![
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22,
            0x04, 0x20,
        ];
        v1.extend_from_slice(&seed);
        assert_eq!(v1.len(), 48);
        let from_v1 = PeerAuthKey::from_pkcs8(&v1).expect("v1 DER reload");
        let expected: [u8; 32] = reference
            .public_key()
            .as_ref()
            .try_into()
            .expect("32-byte public key");
        assert_eq!(from_v1.public_key(), expected);
    }

    // ② 坏长度 / 坏 PEM / 非 Ed25519 全部拒绝
    #[test]
    fn malformed_and_non_ed25519_keys_are_rejected() {
        // 空输入 / 坏长度
        assert!(PeerAuthKey::from_pkcs8(b"").is_err());
        assert!(PeerAuthKey::from_pkcs8(&[0x30]).is_err());
        assert!(PeerAuthKey::from_pkcs8(&[0u8; 10]).is_err());

        // 合法 DER 截断一个字节 ⇒ 坏长度
        let key = PeerAuthKey::generate().expect("generate");
        let der = pem_body(&key.to_pkcs8_pem());
        assert!(PeerAuthKey::from_pkcs8(&der[..der.len() - 1]).is_err());

        // 坏 PEM：缺 END 块
        let missing_end = b"-----BEGIN PRIVATE KEY-----\nAAAA\n";
        assert!(matches!(
            PeerAuthKey::from_pkcs8(missing_end),
            Err(PeerAuthError::Pem(_))
        ));
        // 坏 PEM：空正文
        let empty_body = b"-----BEGIN PRIVATE KEY-----\n-----END PRIVATE KEY-----\n";
        assert!(matches!(
            PeerAuthKey::from_pkcs8(empty_body),
            Err(PeerAuthError::Pem(_))
        ));
        // 坏 PEM：正文不是 base64
        let bad_b64 = b"-----BEGIN PRIVATE KEY-----\nnot base64!!!\n-----END PRIVATE KEY-----\n";
        assert!(matches!(
            PeerAuthKey::from_pkcs8(bad_b64),
            Err(PeerAuthError::Pem(_))
        ));
        // 坏 PEM：块类型不是 PRIVATE KEY（EC PRIVATE KEY / CERTIFICATE 形状）
        let wrong_type = b"-----BEGIN EC PRIVATE KEY-----\nAAAA\n-----END EC PRIVATE KEY-----\n";
        assert!(matches!(
            PeerAuthKey::from_pkcs8(wrong_type),
            Err(PeerAuthError::Pem(_))
        ));
        assert!(matches!(
            PeerAuthKey::from_pkcs8(
                b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"
            ),
            Err(PeerAuthError::Pem(_))
        ));

        // 非 Ed25519：真的生成一把 P-256 PKCS#8，按 DER 与本模块的 PEM 两条路都拒
        let ec = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &RingRandom::new())
            .expect("ecdsa keygen");
        assert!(matches!(
            PeerAuthKey::from_pkcs8(ec.as_ref()),
            Err(PeerAuthError::Key(_))
        ));
        let ec_pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            b64(ec.as_ref())
        );
        assert!(matches!(
            PeerAuthKey::from_pkcs8(ec_pem.as_bytes()),
            Err(PeerAuthError::Key(_))
        ));
    }

    // ③ 签名用 ring `UnparsedPublicKey::verify` 自验通过；篡改消息验证失败
    #[test]
    fn signature_self_verifies_and_tamper_fails() {
        let key = PeerAuthKey::generate().expect("generate");
        let pubkey = key.public_key();
        assert_eq!(pubkey.len(), AUTH_PUB_KEY_LEN);

        let token = [0xA5u8; AUTH_TOKEN_SIZE];
        let msg = build_proof_message(SERVICE_SIGNAL, &token, 1_700_000_000, "signal.example.com")
            .expect("proof message fits");
        let sig = key.sign(&msg);
        assert_eq!(sig.len(), 64, "Ed25519 签名 64 字节");

        let verifier = UnparsedPublicKey::new(&ED25519, pubkey);
        verifier.verify(&msg, &sig).expect("signature must verify");

        // 篡改消息的任意 bit ⇒ 验证失败
        let mut tampered = msg.clone();
        tampered[0] ^= 0x01;
        assert!(verifier.verify(&tampered, &sig).is_err());
        // 篡改签名同理
        let mut bad_sig = sig;
        bad_sig[0] ^= 0x01;
        assert!(verifier.verify(&msg, &bad_sig).is_err());
        // 换一把密钥的签名不通过
        let other = PeerAuthKey::generate().expect("generate other");
        assert!(verifier.verify(&msg, &other.sign(&msg)).is_err());
    }

    // ④ proof 消息逐字节：手工算长度与偏移（proof.go:132-146）
    #[test]
    fn proof_message_bytes_are_the_upstream_layout() {
        // 141B 的绑定 token、固定时间戳、17 字节 host
        let token: Vec<u8> = (0..AUTH_TOKEN_SIZE as u8).collect();
        assert_eq!(token.len(), 141);
        let ts: u64 = 0x0102_0304_0506_0708;
        let host = "relay.example.com"; // 5 + 1 + 7 + 1 + 3 = 17 字节

        let msg = build_proof_message(SERVICE_RELAY, &token, ts, host).expect("proof message");

        // 长度：26 前缀 + 1 service + 2 tokenLen + 141 token + 8 ts + 1 hostLen + 17 host
        assert_eq!(msg.len(), 26 + 1 + 2 + 141 + 8 + 1 + 17);
        assert_eq!(msg.len(), 196);

        // 偏移（手工计算）：
        //   [0..26)   前缀
        //   [26]      service = 1
        //   [27..29)  u16be(141) = 0x00 0x8D
        //   [29..170) token
        //   [170..178) u64be(ts)
        //   [178]     u8(17)
        //   [179..196) host
        assert_eq!(&msg[0..26], PROOF_CONTEXT);
        assert_eq!(&msg[0..26], b"netbird-peer-auth-proof-v1");
        assert_eq!(msg[26], SERVICE_RELAY);
        assert_eq!(&msg[27..29], &[0x00, 0x8D]);
        assert_eq!(&msg[29..170], token.as_slice());
        assert_eq!(&msg[170..178], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(msg[178], 17);
        assert_eq!(&msg[179..196], host.as_bytes());

        // Signal=2：除 service 字节外与 Relay 消息逐字节相同（防跨服务重放）
        let signal = build_proof_message(SERVICE_SIGNAL, &token, ts, host).expect("proof message");
        assert_eq!(signal.len(), msg.len());
        assert_eq!(signal[26], SERVICE_SIGNAL);
        assert_eq!(&signal[..26], &msg[..26]);
        assert_eq!(&signal[27..], &msg[27..]);
        assert_eq!(ALGO_ED25519, 2, "token.go:20 AlgoEd25519 = 2");

        // 空 token / 0 时间戳 / 单字节 host 的边界形状
        let minimal = build_proof_message(SERVICE_RELAY, &[], 0, "a").expect("minimal proof");
        assert_eq!(minimal.len(), 26 + 1 + 2 + 0 + 8 + 1 + 1);
        assert_eq!(&minimal[27..29], &[0x00, 0x00]);
        assert_eq!(&minimal[29..37], &[0u8; 8]);
        assert_eq!(minimal[37], 1);
        assert_eq!(&minimal[38..39], b"a");
    }

    // ④（续）host 长度 >127：长度字段是 u8，128..=255 都合法、不截断；
    // >255 在上游 NormalizeHostname（proof.go:92-94）就被拒绝，这里 panic。
    #[test]
    fn proof_message_long_host_uses_the_u8_length_field() {
        let token = [0u8; 1];
        // token=1B 时 hostLen 的偏移 = 26 + 1 + 2 + 1 + 8 = 38
        for (host_len, expected) in [(128usize, 128u8), (200, 200), (255, 255)] {
            let host = "a".repeat(host_len);
            let msg = build_proof_message(SERVICE_RELAY, &token, 0, &host)
                .expect("255-byte host fits the u8 field");
            assert_eq!(
                msg[38], expected,
                "host of {host_len} bytes must encode as {expected}"
            );
            assert_eq!(msg[38] as usize, host_len, "长度字段不得回绕");
            assert_eq!(msg.len(), 39 + host_len);
            assert_eq!(&msg[39..], host.as_bytes());
        }
    }

    // 阻断 B（T0 评审 §2）：proof 组装遇到不可表示的长度必须返回错误，绝不
    // panic —— 发布构建 `panic = "abort"`，一次断言失败会带走整个扩展进程。
    #[test]
    fn proof_message_bounds_are_errors_not_panics() {
        // 65536 字节 token：u16 长度字段装不下（旧实现 assert! 直接 abort）。
        let long_token = vec![0xA5u8; u16::MAX as usize + 1];
        let outcome = std::panic::catch_unwind(|| {
            build_proof_message(SERVICE_SIGNAL, &long_token, 1_700_000_000, "signal.example.com")
        });
        let result = outcome.expect("build_proof_message must return Err, not panic");
        assert!(matches!(result, Err(PeerAuthError::TokenTooLong(_))), "超长 token 必须是 TokenTooLong");

        // 256 字节 host：u8 长度字段装不下（旧实现 assert! 直接 abort）。
        let long_host = "a".repeat(u8::MAX as usize + 1);
        let outcome = std::panic::catch_unwind(|| {
            build_proof_message(SERVICE_RELAY, &[], 0, &long_host)
        });
        let result = outcome.expect("build_proof_message must return Err, not panic");
        assert!(matches!(result, Err(PeerAuthError::HostTooLong(_))), "超长 host 必须是 HostTooLong");

        // 上限本身仍然合法：65535 字节 token / 255 字节 host 都能编码。
        let max_token = build_proof_message(SERVICE_RELAY, &vec![0u8; u16::MAX as usize], 0, "h")
            .expect("65535-byte token fits the u16 field");
        assert_eq!(&max_token[27..29], &[0xFF, 0xFF]);
        let max_host = "a".repeat(u8::MAX as usize);
        assert!(build_proof_message(SERVICE_RELAY, &[], 0, &max_host).is_ok());
    }

    // 阻断 C（T0 评审 §3）：Relay 与 Signal 必须用同一个 host 规范化实现，
    // 否则同一地址在两条线上签出不同的 host，真实服务器会在白名单之前就
    // 拒绝其中一条（`proof.go:62-69`）。
    #[test]
    fn normalize_proof_host_is_the_one_shared_rule() {
        // IPv6 展开形 → 压缩规范形（上游 netip 规范形）
        assert_eq!(normalize_proof_host("2001:0db8:0:0:0:0:0:1").unwrap(), "2001:db8::1");
        // IPv4-mapped IPv6 → 纯 IPv4（netip Addr.Unmap）
        assert_eq!(normalize_proof_host("::ffff:10.0.0.1").unwrap(), "10.0.0.1");
        assert_eq!(normalize_proof_host("::FFFF:10.0.0.1").unwrap(), "10.0.0.1");
        // 普通 DNS 名：trim → 小写 → 去单个尾点
        assert_eq!(normalize_proof_host("  Relay.Example.COM.  ").unwrap(), "relay.example.com");
        assert_eq!(normalize_proof_host("localhost").unwrap(), "localhost");
        // 方括号不属于 proof host（调用方先剥），出现即拒绝。端口同理——但
        // `:` 本身不是上游的拒绝集，故共享规则不额外拒绝它（调用方已剥端口）。
        assert!(normalize_proof_host("[::1]").is_err());
        for empty in ["", "   ", ".", " . "] {
            assert!(normalize_proof_host(empty).is_err(), "{empty:?} must be refused");
        }
        // 非 ASCII（IDN）→ punycode A-label，再走同一条规范化流水线（上游
        // `NormalizeHostname` 用 `golang.org/x/net/idna`，`proof.go:86-107`）。
        assert_eq!(normalize_proof_host("exämple.com").unwrap(), "xn--exmple-cua.com");
        // 中文/西里尔 IDN 的 A-label 由 idna 库算出后写死（与上游 UTS46 一致）。
        assert_eq!(normalize_proof_host("信号.example").unwrap(), "xn--vuq82h.example");
        assert_eq!(normalize_proof_host("сигнал.example").unwrap(), "xn--80afooiv.example");
        // 混合大小写 + 尾点 + 非 ASCII：转 A-label → 小写 → 去单个尾点。
        assert_eq!(
            normalize_proof_host("  Bücher.Example.COM.  ").unwrap(),
            "xn--bcher-kva.example.com"
        );
        // 非法 IDN（IDNA 拒绝的码点）⇒ 明确错误，不 panic、不签任何 host。
        assert!(matches!(
            normalize_proof_host("\u{FFFD}.example"),
            Err(PeerAuthError::HostInvalid(_))
        ));
        for control in ["relay\u{7}example.com", "relay\u{1f}example.com", "relay\u{7f}x"] {
            assert!(
                matches!(normalize_proof_host(control), Err(PeerAuthError::HostInvalid(_))),
                "{control:?} must be refused (not a gRPC metadata value)"
            );
        }
        // >255 字节（proof 的 u8 host 长度字段）
        assert!(matches!(
            normalize_proof_host(&"a".repeat(256)),
            Err(PeerAuthError::HostTooLong(256))
        ));
        // 255 字节仍合法（u8 长度字段的上限）
        assert_eq!(normalize_proof_host(&"a".repeat(255)).unwrap().len(), 255);
    }
}
