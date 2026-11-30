//! 证书姿态 S2（certificate posture）：证书存储 + ring 签名 + 组链。
//!
//! 上游机制（@v0.84.0）：management 在 posture check 里下发
//! `Checks.certificateChallenge`（nonce 绑定 peer WG 公钥 + 时间窗，加上该
//! check 的 CA 池，`shared/management/proto/management.proto:771-791`）；
//! 客户端挑一张**能链到该 CA 池**的证书，用 `chain[0]` 的私钥对
//! `"netbird-posture-cert-v1" ‖ nonce ‖ wgPubKey` 签名，把
//! `{nonce, chain(DER, leaf 先), sigAlg, signature}` 作为 `CertificateProof`
//! 上送（S3 才发）。本模块只做 S2：**读存储 + 选链 + 签名**，不挂 meta、
//! 不发 `SyncMeta`，也不做任何信任判定——上游明写 *Chain trust is deliberately
//! not evaluated here*（`shared/management/certposture/proof.go:76`），信任判定
//! 在 management 的 posture check 里。
//!
//! ## 存储布局（照抄上游 `client/internal/certproof/store.go`）
//! - 目录由配置 `cert_store_dir` 指定（上游是 `NB_CERT_STORE_DIR`，缺省
//!   `/etc/netbird/certs`，`store.go:18-20`、`:83-89`；本仓由壳层在启动 JSON
//!   里给出应用沙箱路径，见规格 §5 S4）。
//! - 目录**内容**不缓存：connector 的 S3 在每次 challenge generation 变化时
//!   重新 [`CertProofStore::open`] 枚举一次目录（目录小、只在 generation
//!   变化时发生；上游 `fileStore.Candidates` 同样每次收集重新枚举，
//!   `store.go:90-110`）。证书热轮换因此在下一次 generation 生效，**不再
//!   需要重启会话**。
//! - 目录不存在 = **没有候选**，不是错误（`store.go:115-120`）。
//! - 只收 `.pem` / `.crt` / `.cer`（大小写不敏感，`store.go:243-249`），按文件名
//!   排序（上游 `os.ReadDir` 本身按名排序）。
//! - 一个文件里放**一条 leaf 先的证书链**（`CERTIFICATE` 块按出现顺序），
//!   私钥放在同一个文件里，或在同目录的 `<name>.key` 兄弟文件里
//!   （`store.go:139-190`）；上游还接受 `EC PRIVATE KEY` / `RSA PRIVATE KEY` /
//!   TSS2，本仓只支持 **PKCS#8**（`PRIVATE KEY`）——规格 §5 S2 的范围。
//! - 单个文件上限 1 MiB（`store.go:22-25`、`storefile_unix.go:38-47`）。
//! - 坏文件 / 缺私钥 / 公私钥不配 → **该候选被丢弃**（上游 `store.go:97-105`
//!   跳过并告警，避免送出必被 management 拒绝的 proof）；目录里其余候选照常
//!   可用。文件符号链接 / 非普通文件同样丢弃（上游 `storefile_unix.go:19-49`
//!   用 `O_NOFOLLOW` 拒绝）。
//!
//! ## 选择规则（照抄上游 `client/internal/certproof/collect.go`）
//! - 每个候选：找它到 challenge CA 池的一条路径，命中才签名
//!   （`collect.go:72-102`）。上游用 `x509.Verify` 做真实路径校验
//!   （`shared/management/certposture/chain.go:38-57`）。本仓**不做 X.509 签名
//!   校验**（不引入 x509 解析依赖，规格 §5 S2 风险 ② 明写「不预校验链 ⇒ 可能
//!   送出会被拒的 proof，只表现为该检查失败，不致命」），但**照抄 Go 挑父证书
//!   的规则**（Go `x509.Verify` 用 `RawIssuer` 与父证书 `RawSubject` **字节
//!   相等**来配父）：从 leaf 起逐级用 issuer Name → 父证书 subject Name 找到
//!   下一级（父证书取自同一候选文件里的其余证书），直到某一级的 issuer 就是
//!   challenge CA 池里某张 CA 的 subject。命中的 CA 不进送出的链。
//!   因此「文件里只有 leaf+intermediate、根只在 challenge 的 CA 池里」也能选中
//!   （上游 `VerifiedChain` 同样靠 roots 池补根，`chain.go:38-52`）。
//! - CA 池为空 ⇒ **不发任何 proof**：上游 `ParseCAs([])` 得到空池，
//!   `VerifiedChain` 必然失败（`chain.go:15-22`、`:38-52`）。
//! - 送出的链是「leaf 先、**不含根**」：上游 `VerifiedChain` 返回
//!   `chain[:len-1]`（`chain.go:52-56`），根由 management 的 CA 池补上。
//! - 同一叶子对不同 CA 会得到不同链 ⇒ 按**整条链**去重（上游
//!   `collect.go:85-100`，本模块按 chain 指纹去重）。
//! - 签名前先拒签：peer WG 公钥长度 ≠ 32、nonce 长度 ≠ 40 的 challenge 一律
//!   不签（上游 `collect.go:39-47`、`:126-137`；密钥绝不签调用方自选的数据）。
//!
//! ## 签名（照抄上游 `shared/management/certposture/proof.go:19-26,98-139`）
//! - 消息 = `"netbird-posture-cert-v1"`(24B) ‖ nonce ‖ wgPubKey，见
//!   [`build_proof_message`]。
//! - 算法按**叶子私钥类型**自动选（`proof.go:105-122`）：
//!   `ecdsa-sha256`(P-256)、`ecdsa-sha384`(P-384)、`rsa-pss-sha256`(≥2048)、
//!   `ed25519`；ECDSA 输出 **DER**（management 用 `ecdsa.VerifyASN1`，
//!   `proof.go:124-131`）；RSA 用 PSS + SHA-256（management 验签用
//!   `PSSSaltLengthAuto`，`proof.go:132`，ring 的 `RSA_PSS_SHA256` 产出的
//!   等长盐被 Auto 接受——上游有同类单测 `TestVerify_AcceptsMaximumPSSSalt`）。
//! - 公钥类型从 PKCS#8 DER 的 AlgorithmIdentifier OID 判断（不引 x509 解析）：
//!   `id-ecPublicKey 1.2.840.10045.2.1` + 命名曲线（prime256v1 / secp384r1）、
//!   `rsaEncryption 1.2.840.113549.1.1.1`、`Ed25519 1.3.101.112`。
//! - 证书公钥与私钥不配 ⇒ 拒绝该候选：用私钥对一条固定消息签名、再用**证书
//!   SPKI 里的公钥**验一次（ring `UnparsedPublicKey::verify`），验不过就是
//!   不配（上游 `store.go:163-166` 用 `PublicKey.Equal`，本仓没有证书解析，
//!   所以用一次真实签名/验签代替——密码学上等价）。
//! - leaf 是 CA（`basicConstraints` cA=true）⇒ 拒绝该候选：CA 证书不能充当
//!   被证明的叶子（上游靠 `x509.Verify` 的叶子语义；本仓显式判一次）。
//!
//! ## 日志红线
//! 私钥、证书内容、PEM 正文**绝不**进 hilog。本模块自身不打印任何材料，
//! 只通过 [`CertProofStore::summary_line`] / `Debug` 给出**条数 + 算法名**；
//! 调用方（connector）只记这一行（仓内红线 `docs/evidence-schema.md:137`）。

use std::path::{Path, PathBuf};

use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{
    EcdsaKeyPair, Ed25519KeyPair, RsaKeyPair, RsaEncoding,
    UnparsedPublicKey, VerificationAlgorithm, ECDSA_P256_SHA256_ASN1,
    ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_ASN1, ECDSA_P384_SHA384_ASN1_SIGNING,
    ED25519, RSA_PSS_2048_8192_SHA256, RSA_PSS_SHA256,
};

use crate::grpc::proto;

/// 签名消息的域分隔前缀，上游 `proof.go:24` `proofDomain`。长度 24 字节。
pub const PROOF_DOMAIN: &[u8] = b"netbird-posture-cert-v1";

/// 上游 `proof.go:19` `SigAlgECDSASHA256`（P-256 叶子）。
pub const SIG_ALG_ECDSA_SHA256: &str = "ecdsa-sha256";
/// 上游 `proof.go:20` `SigAlgECDSASHA384`（P-384 叶子）。
pub const SIG_ALG_ECDSA_SHA384: &str = "ecdsa-sha384";
/// 上游 `proof.go:21` `SigAlgRSAPSSSHA256`（≥2048 位 RSA 叶子）。
pub const SIG_ALG_RSA_PSS_SHA256: &str = "rsa-pss-sha256";
/// 上游 `proof.go:22` `SigAlgEd25519`。
pub const SIG_ALG_ED25519: &str = "ed25519";

/// peer WG 公钥的线上长度（32 字节；上游 `collect.go:40` `wgtypes.KeyLen`）。
pub const WG_PUB_KEY_LEN: usize = 32;
/// management 签发的 challenge nonce 长度（上游 `challenge.go:91-93` 的
/// `NonceSize` = 40；`collect.go:130` 只签这个长度）。
pub const NONCE_SIZE: usize = 40;
/// 单个证书/私钥文件的上限（上游 `store.go:22-25`）。
pub const MAX_STORE_FILE_SIZE: usize = 1 << 20;

/// 证书存储层的错误。错误文案**不含**任何路径以外的材料（也不含任何 PEM/
/// 私钥/证书字节）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertProofStoreError {
    /// `cert_store_dir` 存在但不是目录。
    NotADirectory,
    /// 目录无法读取（权限 / IO）。目录**不存在**不算错误（空 store）。
    Io,
}

impl core::fmt::Display for CertProofStoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CertProofStoreError::NotADirectory => {
                write!(f, "certificate store path is not a directory")
            }
            CertProofStoreError::Io => write!(f, "certificate store directory cannot be read"),
        }
    }
}

impl std::error::Error for CertProofStoreError {}

impl CertProofStoreError {
    /// 稳定 token（进 hilog/status 用；不含路径与材料）。
    pub fn token(&self) -> &'static str {
        match self {
            CertProofStoreError::NotADirectory => "not-a-directory",
            CertProofStoreError::Io => "io",
        }
    }
}

/// 生成一条 proof 时的拒绝原因。全部是「拒签」语义：S3 拿到 `Err` 就当作
/// 「本次没有 proof」记一行，不影响连接（上游同样只是 `log.Warnf` 后继续）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertProofError {
    /// peer WG 公钥长度不是 32（上游 `collect.go:40-43`）。
    PeerKey(usize),
    /// challenge nonce 长度不是 40（上游 `collect.go:126-137`）。
    Nonce(usize),
    /// challenge 里的某个 CA PEM 里没有证书（上游 `ParseCAs` 返回
    /// `ErrNoCertificateInPEM`，`chain.go:15-22`；`collect.go:65-69` 跳过该
    /// challenge）。
    CaPem,
    /// ring 签名失败（随机源 / 密钥状态异常；ring 的 `Unspecified` 不可细分）。
    Sign,
}

impl core::fmt::Display for CertProofError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CertProofError::PeerKey(n) => {
                write!(f, "refusing to sign for a {n} byte peer key")
            }
            CertProofError::Nonce(n) => {
                write!(f, "challenge nonce is {n} bytes, not {NONCE_SIZE}")
            }
            CertProofError::CaPem => write!(f, "challenge CA PEM holds no certificate"),
            CertProofError::Sign => write!(f, "certificate proof signing failed"),
        }
    }
}

impl std::error::Error for CertProofError {}

/// 组装 proof 的签名消息（**不含签名本身**），逐字节照抄上游
/// `shared/management/certposture/proof.go:98-103`：
///
/// ```text
/// msg = "netbird-posture-cert-v1"(24B) ‖ nonce ‖ wgPubKey(32B)
/// ```
///
/// 不夹任何长度字段——上游就是这么拼的，management 也按同一拼法验签。
pub fn build_proof_message(nonce: &[u8], wg_pub_key: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(PROOF_DOMAIN.len() + nonce.len() + wg_pub_key.len());
    msg.extend_from_slice(PROOF_DOMAIN);
    msg.extend_from_slice(nonce);
    msg.extend_from_slice(wg_pub_key);
    msg
}

/// 一条可签名的候选（存储里的一「链 + 私钥」对）。
///
/// `chain` 是 PEM 文件里的证书 DER，**leaf 先**（`store.go:194-218` 按块顺序
/// 收集）。私钥只以 ring 的密钥对象存在；本类型没有 `Debug`，也不会被格式化
/// 出任何材料。
struct Candidate {
    chain: Vec<Vec<u8>>,
    key: PrivateKey,
}

/// 叶子私钥 + 由 PKCS#8 OID 判定的算法。ring 的密钥类型互不兼容，所以用
/// 枚举分开持有。`Debug` 只写算法名（材料敏感）。
enum PrivateKey {
    /// P-256 + SHA-256，DER 签名（`ecdsa-sha256`）。
    P256(EcdsaKeyPair),
    /// P-384 + SHA-384，DER 签名（`ecdsa-sha384`）。
    P384(EcdsaKeyPair),
    /// RSA ≥2048，PSS + SHA-256，盐长 = 哈希长（`rsa-pss-sha256`）。
    Rsa(RsaKeyPair),
    /// Ed25519（`ed25519`）。
    Ed25519(Ed25519KeyPair),
}

impl core::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // 材料敏感：只给算法名，绝不打印密钥字节。
        f.write_str(match self {
            PrivateKey::P256(_) => "PrivateKey(P256)",
            PrivateKey::P384(_) => "PrivateKey(P384)",
            PrivateKey::Rsa(_) => "PrivateKey(Rsa)",
            PrivateKey::Ed25519(_) => "PrivateKey(Ed25519)",
        })
    }
}

impl PrivateKey {
    /// 本私钥对应的 proof `sigAlg`（上游 `sigAlgFor`，`proof.go:105-122`）。
    fn sig_alg(&self) -> &'static str {
        match self {
            PrivateKey::P256(_) => SIG_ALG_ECDSA_SHA256,
            PrivateKey::P384(_) => SIG_ALG_ECDSA_SHA384,
            PrivateKey::Rsa(_) => SIG_ALG_RSA_PSS_SHA256,
            PrivateKey::Ed25519(_) => SIG_ALG_ED25519,
        }
    }

    /// 与 [`Self::sig_alg`] 对应的验签算法（配对自检用；management 侧用 Go
    /// 的 `ecdsa.VerifyASN1` / `rsa.VerifyPSS(Auto)` / `ed25519.Verify`，
    /// `proof.go:124-139`）。
    fn verifier(&self) -> &'static dyn VerificationAlgorithm {
        match self {
            PrivateKey::P256(_) => &ECDSA_P256_SHA256_ASN1,
            PrivateKey::P384(_) => &ECDSA_P384_SHA384_ASN1,
            PrivateKey::Rsa(_) => &RSA_PSS_2048_8192_SHA256,
            PrivateKey::Ed25519(_) => &ED25519,
        }
    }

    /// 对 proof 消息签名（上游 `certposture.Sign`，`proof.go:46-71`）。
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, CertProofError> {
        let rng = SystemRandom::new();
        match self {
            // ECDSA 的 `*_ASN1_SIGNING` 输出就是 DER 编码的 r,s——正合
            // management 的 `ecdsa.VerifyASN1`（`proof.go:124-131`）。
            PrivateKey::P256(key) | PrivateKey::P384(key) => key
                .sign(&rng, msg)
                .map(|sig| sig.as_ref().to_vec())
                .map_err(|_| CertProofError::Sign),
            // PSS 盐长 = 哈希长（ring 的 `RSA_PSS_SHA256`），management 的
            // `PSSSaltLengthAuto` 接受（`proof.go:132`）。
            PrivateKey::Rsa(key) => {
                let mut sig = vec![0u8; key.public().modulus_len()];
                key.sign(&RSA_PSS_SHA256 as &'static dyn RsaEncoding, &rng, msg, &mut sig)
                    .map_err(|_| CertProofError::Sign)?;
                Ok(sig)
            }
            PrivateKey::Ed25519(key) => Ok(key.sign(msg).as_ref().to_vec()),
        }
    }

    /// 私钥 ↔ 证书公钥配对自检：签一条固定消息，再用证书 SPKI 里的公钥验。
    ///
    /// 上游用 `crypto.PublicKey.Equal`（`store.go:189-192`）；本仓没有证书
    /// 解析依赖，用一次真实签名/验签达到同一结论（且顺带验证了这把私钥在本
    /// 平台真的能签）。固定消息不进任何日志。
    fn matches_certificate(&self, cert_public_key: &[u8]) -> bool {
        const PAIRING_MESSAGE: &[u8] = b"netbird-posture-cert-key-pairing-v1";
        match self.sign(PAIRING_MESSAGE) {
            Ok(sig) => UnparsedPublicKey::new(self.verifier(), cert_public_key)
                .verify(PAIRING_MESSAGE, &sig)
                .is_ok(),
            Err(_) => false,
        }
    }
}

/// 证书存储：打开时刻的候选**快照**（只读；打开后不再碰磁盘）。
///
/// 与上游 `fileStore.Candidates` 的「每次收集重新枚举」在**调用节奏**上一致：
/// connector 的 S3 在每次 challenge generation 变化时重新 [`Self::open`] 一次
/// （目录小、只在 generation 变化时发生），因此证书热轮换在下一次 generation
/// 直接生效，不需要重启会话（见 S3/S4）。
///
/// `Debug` 只打印**条数 + 算法名**，绝不打印 PEM/私钥/证书内容。
pub struct CertProofStore {
    candidates: Vec<Candidate>,
    /// 被丢弃的候选文件数（坏文件 / 缺私钥 / 公私钥不配 / 叶子是 CA）。
    skipped: usize,
}

impl core::fmt::Debug for CertProofStore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CertProofStore")
            .field("candidates", &self.candidates.len())
            .field("skipped", &self.skipped)
            .field("algs", &self.algorithms())
            .finish_non_exhaustive()
    }
}

impl CertProofStore {
    /// 按上游布局打开 `dir`。目录不存在 ⇒ `Ok(empty)`（无 proof，不是错误；
    /// 上游 `certFiles` 同样把 `os.ErrNotExist` 当「没有候选」，
    /// `store.go:115-122`）。
    ///
    /// 单个坏候选只被丢弃（计入 [`Self::skipped`]），不影响同目录其它候选。
    pub fn open(dir: &Path) -> Result<Self, CertProofStoreError> {
        let metadata = match std::fs::metadata(dir) {
            Ok(metadata) => metadata,
            // 目录不存在 = 没有候选（上游 store.go:115-122 同样把
            // os.ErrNotExist 当「空」，不是错误）。
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self { candidates: Vec::new(), skipped: 0 });
            }
            Err(_) => return Err(CertProofStoreError::Io),
        };
        if !metadata.is_dir() {
            return Err(CertProofStoreError::NotADirectory);
        }

        let entries = std::fs::read_dir(dir).map_err(|_| CertProofStoreError::Io)?;
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|_| CertProofStoreError::Io)?;
            let file_name = entry.file_name();
            // 非 UTF-8 文件名不可能是上游认的 .pem/.crt/.cer 后缀，跳过。
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            if is_cert_file(file_name) {
                paths.push(entry.path());
            }
        }
        // 上游 os.ReadDir 按文件名排序；固定顺序让 proof 输出可复现。
        paths.sort();

        let mut store = Self { candidates: Vec::new(), skipped: 0 };
        for path in paths {
            match load_candidate(&path) {
                Ok(candidate) => store.candidates.push(candidate),
                Err(()) => store.skipped += 1,
            }
        }
        Ok(store)
    }

    /// 针对一个 challenge 生成 proof：挑出能链到 challenge CA 池的候选，
    /// 用叶子私钥签 `"netbird-posture-cert-v1" ‖ nonce ‖ wgPubKey`。
    ///
    /// - `ca_certificates` 为空 ⇒ `Ok(空)`（上游空 CA 池必失败，不发明文）；
    /// - 链按 leaf 先、**不含根**送出（上游 `chain.go:52-56`）；
    /// - nonce / peer 公钥长度不对 ⇒ `Err`（绝不签调用方自选的数据）。
    pub fn proofs(
        &self,
        challenge: &proto::CertificateChallenge,
        wg_pub_key: &[u8],
    ) -> Result<Vec<proto::CertificateProof>, CertProofError> {
        // 密钥只签 management 可能签发过的数据：peerKey 必须是 32 字节 WG
        // 公钥、nonce 必须是 40 字节（上游 collect.go:39-47、:126-137）。
        if wg_pub_key.len() != WG_PUB_KEY_LEN {
            return Err(CertProofError::PeerKey(wg_pub_key.len()));
        }
        if challenge.nonce.len() != NONCE_SIZE {
            return Err(CertProofError::Nonce(challenge.nonce.len()));
        }
        let ca_ders = parse_ca_pems(&challenge.ca_certificates)?;
        // 空 CA 池：上游 ParseCAs([]) 得到空池，任何候选都链不上 ⇒ 不发 proof。
        if ca_ders.is_empty() {
            return Ok(Vec::new());
        }

        let msg = build_proof_message(&challenge.nonce, wg_pub_key);
        let mut proofs: Vec<proto::CertificateProof> = Vec::new();
        let mut proven: Vec<[u8; 32]> = Vec::new();
        for candidate in &self.candidates {
            // 上游对每个候选做 VerifiedChain(leaf, issuers, roots)（本仓按
            // issuer/subject 名字逐级找父，锚必须是 challenge 的 CA 之一）。
            let Some(chain) = chain_to_ca(&candidate.chain, &ca_ders) else {
                continue;
            };
            // 同一叶子对不同 CA 是不同的链，按整条链去重（collect.go:85-100）。
            let fingerprint = chain_fingerprint(&chain);
            if proven.contains(&fingerprint) {
                continue;
            }
            let signature = candidate.key.sign(&msg)?;
            proofs.push(proto::CertificateProof {
                nonce: challenge.nonce.clone(),
                chain: chain.iter().map(|der| der.to_vec()).collect(),
                sig_alg: candidate.key.sig_alg().to_string(),
                signature,
            });
            proven.push(fingerprint);
        }
        Ok(proofs)
    }

    /// 打开的候选数（测试 / 观测用；不含材料）。
    pub fn candidates(&self) -> usize {
        self.candidates.len()
    }

    /// 被丢弃的候选文件数。
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// 候选叶子私钥的算法名（去重、按首次出现顺序）。
    fn algorithms(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        for candidate in &self.candidates {
            let alg = candidate.key.sig_alg();
            if !out.contains(&alg) {
                out.push(alg);
            }
        }
        out
    }

    /// 一条**脱敏**的观测行：只有候选/丢弃条数与算法名（不含路径、PEM、
    /// 证书或私钥字节）。connector 打开 store 后只用它写 hilog。
    pub fn summary_line(&self) -> String {
        format!(
            "certproof: store candidates={} skipped={} algs=[{}]",
            self.candidates.len(),
            self.skipped,
            self.algorithms().join(","),
        )
    }
}

// ---------------------------------------------------------------------------
// 实现（私有）
// ---------------------------------------------------------------------------

/// 证书 DER 的 SubjectPublicKeyInfo 里的公钥字节（未压缩 EC 点 / DER
/// RSAPublicKey / 32 字节 Ed25519）。给配对自检和测试用。
fn leaf_public_key(cert: &[u8]) -> Option<&[u8]> {
    let elements = tbs_elements(cert)?;
    // tbsCertificate ::= SEQUENCE { [0] version OPTIONAL, serialNumber,
    // signature, issuer, validity, subject, subjectPublicKeyInfo, ... }。
    // 跳过可选的 [0] version 后第 6 个元素就是 SPKI。
    let offset = usize::from(elements.first().is_some_and(|element| element.tag == 0xa0));
    let spki = elements.get(offset + 5)?;
    if spki.tag != 0x30 {
        return None;
    }
    // SubjectPublicKeyInfo ::= SEQUENCE { algorithm AlgorithmIdentifier,
    // subjectPublicKey BIT STRING }。
    let (algorithm, after_algorithm) = read_tlv(spki.value, 0)?;
    if algorithm.tag != 0x30 {
        return None;
    }
    let (oid, _) = read_tlv(algorithm.value, 0)?;
    if oid.tag != 0x06 {
        return None;
    }
    let (key, _) = read_tlv(spki.value, after_algorithm)?;
    // BIT STRING 首字节是 unused bits；公钥必须字节对齐（0）。
    if key.tag != 0x03 || key.value.len() < 2 || key.value[0] != 0 {
        return None;
    }
    Some(&key.value[1..])
}

/// 手写 PEM 解析：按出现顺序解出 `(label, DER)`。只用于证书与 PKCS#8
/// 私钥（不引 `pem` crate）。
fn pem_blocks(pem: &[u8]) -> Result<Vec<(String, Vec<u8>)>, ()> {
    let text = core::str::from_utf8(pem).map_err(|_| ())?;
    let mut blocks = Vec::new();
    let mut rest = text;
    loop {
        // RFC 7468：-----BEGIN <label>----- 与 -----END <label>-----。
        let Some(begin) = rest.find("-----BEGIN ") else {
            break;
        };
        let after_begin = &rest[begin + "-----BEGIN ".len()..];
        let Some(label_end) = after_begin.find("-----") else {
            return Err(());
        };
        let label = &after_begin[..label_end];
        if label.is_empty() {
            return Err(());
        }
        let body_and_rest = &after_begin[label_end + "-----".len()..];
        let end_marker = format!("-----END {label}-----");
        let Some(end) = body_and_rest.find(&end_marker) else {
            return Err(());
        };
        // PEM 正文的换行/空白不属于 base64 字母表（RFC 7468 允许折行）。
        let body: String = body_and_rest[..end]
            .chars()
            .filter(|ch| !ch.is_ascii_whitespace())
            .collect();
        if body.is_empty() {
            return Err(());
        }
        let der = base64::engine::general_purpose::STANDARD
            .decode(body.as_bytes())
            .map_err(|_| ())?;
        blocks.push((label.to_string(), der));
        rest = &body_and_rest[end + end_marker.len()..];
    }
    Ok(blocks)
}

/// 一个 DER TLV：`tag` + 内容切片。
struct Der<'a> {
    tag: u8,
    value: &'a [u8],
}

/// 读 `data[pos..]` 处的一个 DER TLV，返回 `(TLV, 下一个 TLV 的起点)`。
///
/// 只支持本模块遇到的短 tag（单字节）与长度形式（<= 4 字节长形式），足够
/// X.509 / PKCS#8 用；不合法/越界一律 `None`（调用方当坏文件处理）。
fn read_tlv(data: &[u8], pos: usize) -> Option<(Der<'_>, usize)> {
    let tag = *data.get(pos)?;
    let first = *data.get(pos + 1)?;
    let (length, header_len) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let length_bytes = (first & 0x7f) as usize;
        if length_bytes == 0 || length_bytes > 4 {
            return None;
        }
        let mut length = 0usize;
        for index in 0..length_bytes {
            length = (length << 8) | *data.get(pos + 2 + index)? as usize;
        }
        (length, 2 + length_bytes)
    };
    let start = pos + header_len;
    let end = start.checked_add(length)?;
    if end > data.len() {
        return None;
    }
    Some((Der { tag, value: &data[start..end] }, end))
}

/// 解出证书 `tbsCertificate` 的子元素（按顺序）。证书外形不对 ⇒ `None`。
fn tbs_elements(cert: &[u8]) -> Option<Vec<Der<'_>>> {
    // Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm,
    // signatureValue }。
    let (certificate, end) = read_tlv(cert, 0)?;
    if certificate.tag != 0x30 || end != cert.len() {
        return None;
    }
    let (tbs, _) = read_tlv(certificate.value, 0)?;
    if tbs.tag != 0x30 {
        return None;
    }
    let mut elements = Vec::new();
    let mut pos = 0;
    while pos < tbs.value.len() {
        let (element, next) = read_tlv(tbs.value, pos)?;
        elements.push(element);
        pos = next;
    }
    Some(elements)
}

/// 叶子证书的 `basicConstraints` 是否为 CA（`cA=TRUE`）。扩展缺失或不含
/// `pathLen`/`cA` ⇒ `Some(false)`；DER 坏 ⇒ `None`。
///
/// CA 证书不能充当被证明的叶子：它的私钥是签发用的，拿它签 posture proof
/// 不是「拥有一张终端证书」的证明（上游靠 x509 的叶子语义；本仓显式判一次）。
fn cert_is_ca(cert: &[u8]) -> Option<bool> {
    /// basicConstraints 的扩展 OID `2.5.29.19`。
    const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];

    let elements = tbs_elements(cert)?;
    let offset = usize::from(elements.first().is_some_and(|element| element.tag == 0xa0));
    // extensions 是 tbs 里 SPKI 之后的 [3] EXPLICIT（中间可能夹
    // issuerUniqueID [1] / subjectUniqueID [2]，都是可选的）。
    let Some(extensions) = elements
        .iter()
        .skip(offset + 6)
        .find(|element| element.tag == 0xa3)
    else {
        return Some(false);
    };
    let (extensions, _) = read_tlv(extensions.value, 0)?;
    if extensions.tag != 0x30 {
        return None;
    }
    let mut pos = 0;
    while pos < extensions.value.len() {
        let (extension, next) = read_tlv(extensions.value, pos)?;
        pos = next;
        if extension.tag != 0x30 {
            return None;
        }
        // Extension ::= SEQUENCE { extnID OID, critical BOOLEAN DEFAULT FALSE,
        // extnValue OCTET STRING }。
        let (oid, after_oid) = read_tlv(extension.value, 0)?;
        if oid.tag != 0x06 {
            return None;
        }
        if oid.value != OID_BASIC_CONSTRAINTS {
            continue;
        }
        let (first, after_first) = read_tlv(extension.value, after_oid)?;
        let (value, _) = if first.tag == 0x01 {
            // critical 标志；basicConstraints 的值在它后面的 OCTET STRING 里。
            read_tlv(extension.value, after_first)?
        } else {
            (first, after_first)
        };
        if value.tag != 0x04 {
            return None;
        }
        // BasicConstraints ::= SEQUENCE { cA BOOLEAN DEFAULT FALSE,
        // pathLenConstraint INTEGER OPTIONAL }。
        let (constraints, _) = read_tlv(value.value, 0)?;
        if constraints.tag != 0x30 {
            return None;
        }
        let Some((first_constraint, _)) = read_tlv(constraints.value, 0) else {
            // 空 SEQUENCE = cA 取默认值 FALSE。
            return Some(false);
        };
        return Some(
            first_constraint.tag == 0x01
                && first_constraint.value.first().is_some_and(|byte| *byte != 0),
        );
    }
    Some(false)
}

/// 证书文件后缀（上游 `isCertFile`，`store.go:243-249`；大小写不敏感）。
fn is_cert_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".pem") || lower.ends_with(".crt") || lower.ends_with(".cer")
}

/// 读一个 store 文件：拒绝符号链接/非普通文件、超过 1 MiB 的文件
/// （上游 `storefile_unix.go:19-49` 的 `O_NOFOLLOW` + 大小上限；本仓沙箱里的
/// store 目录属主校验不适用，见规格 §5 S4）。
fn read_store_file(path: &Path) -> Result<Vec<u8>, ()> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| ())?;
    // 符号链接的 symlink_metadata 不是普通文件，直接拒绝。
    if !metadata.file_type().is_file() {
        return Err(());
    }
    if metadata.len() > MAX_STORE_FILE_SIZE as u64 {
        return Err(());
    }
    let data = std::fs::read(path).map_err(|_| ())?;
    if data.len() > MAX_STORE_FILE_SIZE {
        return Err(());
    }
    Ok(data)
}

/// 从证书 PEM 里取全部 `CERTIFICATE` 块（按出现顺序）。
fn pem_certificates(pem: &[u8]) -> Result<Vec<Vec<u8>>, ()> {
    let blocks = pem_blocks(pem)?;
    Ok(blocks
        .into_iter()
        .filter(|(label, _)| label == "CERTIFICATE")
        .map(|(_, der)| der)
        .collect())
}

/// challenge 的 CA PEM 列表 → DER 列表。任一 PEM 里没有证书 ⇒ 拒绝整个
/// challenge（上游 `ParseCAs` 返回 `ErrNoCertificateInPEM`，`chain.go:15-22`）。
fn parse_ca_pems(pems: &[String]) -> Result<Vec<Vec<u8>>, CertProofError> {
    let mut certs = Vec::new();
    for pem in pems {
        let parsed = pem_certificates(pem.as_bytes()).map_err(|_| CertProofError::CaPem)?;
        if parsed.is_empty() {
            return Err(CertProofError::CaPem);
        }
        // 上游 `AppendCertsFromPEM` 对每个块都跑 `x509.ParseCertificate`，
        // 坏 DER 会让整个 PEM 追加失败（`chain.go:15-22`）——这里同样拒收。
        for der in &parsed {
            if tbs_elements(der).is_none() {
                return Err(CertProofError::CaPem);
            }
        }
        certs.extend(parsed);
    }
    Ok(certs)
}

/// 加载一条候选（上游 `loadPEM`，`store.go:139-167`）：证书链 + 叶子私钥，
/// 并做「私钥 ↔ 叶证书」配对与「叶不是 CA」校验。任何一项不满足 ⇒ 丢弃。
fn load_candidate(path: &Path) -> Result<Candidate, ()> {
    let data = read_store_file(path)?;
    let blocks = pem_blocks(&data)?;
    let chain: Vec<Vec<u8>> = blocks
        .iter()
        .filter(|(label, _)| label == "CERTIFICATE")
        .map(|(_, der)| der.clone())
        .collect();
    if chain.is_empty() {
        return Err(());
    }
    // 同文件里的 PKCS#8 私钥（多个时取最后一个，与上游 store.go:210-216 的
    // 覆盖语义一致）；没有则找同目录的 <name>.key 兄弟文件。
    let key_der = match blocks
        .iter()
        .rev()
        .find(|(label, _)| label == "PRIVATE KEY")
    {
        Some((_, der)) => der.clone(),
        None => {
            let mut sibling = path.to_path_buf();
            // 等价于上游 trim 掉扩展名再拼 ".key"（store.go:172）。
            sibling.set_extension("key");
            let data = read_store_file(&sibling)?;
            pem_blocks(&data)?
                .into_iter()
                .rev()
                .find(|(label, _)| label == "PRIVATE KEY")
                .map(|(_, der)| der)
                .ok_or(())?
        }
    };
    let key = parse_private_key(&key_der)?;

    // 私钥必须与 leaf 的公钥配对（上游 store.go:163-166 的 samePublicKey；
    // 本仓没有证书解析依赖，改用一次真实签名/验签）。
    let public_key = leaf_public_key(&chain[0]).ok_or(())?;
    if !key.matches_certificate(public_key) {
        return Err(());
    }
    // CA 证书不能当叶子。
    if cert_is_ca(&chain[0]) != Some(false) {
        return Err(());
    }
    // 链里其余证书至少要是结构合法的 DER CERTIFICATE（坏文件整体丢弃）。
    for der in &chain[1..] {
        tbs_elements(der).ok_or(())?;
    }
    Ok(Candidate { chain, key })
}

/// PKCS#8 DER → 叶子私钥。算法由 AlgorithmIdentifier 的 OID 判定（不引
/// x509 解析）：
///
/// - `id-ecPublicKey 1.2.840.10045.2.1` + `prime256v1` / `secp384r1`
///   （曲线由命名曲线 OID 给出；显式参数形式不支持，ring 也不收）；
/// - `rsaEncryption 1.2.840.113549.1.1.1`；
/// - `Ed25519 1.3.101.112`（PKCS#8 v1 与 v2 都收：上游
///   `x509.ParsePKCS8PrivateKey` 两版都收，`store.go:230-231`）。
fn parse_private_key(der: &[u8]) -> Result<PrivateKey, ()> {
    const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    const OID_PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    const OID_SECP384R1: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
    const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];

    // PrivateKeyInfo ::= SEQUENCE { version INTEGER, privateKeyAlgorithm
    // AlgorithmIdentifier, privateKey OCTET STRING, attributes OPTIONAL }。
    let (info, end) = read_tlv(der, 0).ok_or(())?;
    if info.tag != 0x30 || end != der.len() {
        return Err(());
    }
    let (version, after_version) = read_tlv(info.value, 0).ok_or(())?;
    if version.tag != 0x02 {
        return Err(());
    }
    let (algorithm, _) = read_tlv(info.value, after_version).ok_or(())?;
    if algorithm.tag != 0x30 {
        return Err(());
    }
    let (oid, after_oid) = read_tlv(algorithm.value, 0).ok_or(())?;
    if oid.tag != 0x06 {
        return Err(());
    }
    let rng = SystemRandom::new();
    match oid.value {
        OID_EC_PUBLIC_KEY => {
            let (curve, _) = read_tlv(algorithm.value, after_oid).ok_or(())?;
            if curve.tag != 0x06 {
                return Err(());
            }
            match curve.value {
                OID_PRIME256V1 => {
                    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, der, &rng)
                        .map(PrivateKey::P256)
                        .map_err(|_| ())
                }
                OID_SECP384R1 => {
                    EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, der, &rng)
                        .map(PrivateKey::P384)
                        .map_err(|_| ())
                }
                _ => Err(()),
            }
        }
        OID_RSA_ENCRYPTION => RsaKeyPair::from_pkcs8(der).map(PrivateKey::Rsa).map_err(|_| ()),
        OID_ED25519 => Ed25519KeyPair::from_pkcs8_maybe_unchecked(der)
            .map(PrivateKey::Ed25519)
            .map_err(|_| ()),
        _ => Err(()),
    }
}

/// 整条链的指纹：逐证书 SHA-256 后拼接再 SHA-256（上游
/// `chainDERFingerprint`，`collect.go:161-168`）。只用于去重，不进日志。
fn chain_fingerprint(chain: &[&[u8]]) -> [u8; 32] {
    let mut buffer = Vec::with_capacity(chain.len() * 32);
    for der in chain {
        buffer.extend_from_slice(ring::digest::digest(&ring::digest::SHA256, der).as_ref());
    }
    let mut fingerprint = [0u8; 32];
    fingerprint.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &buffer).as_ref());
    fingerprint
}

/// 一次上送里**已证明的链集合**的指纹：S3 的去重键（与 generation 一起用）。
///
/// 逐字节照抄上游 `provenChainsKey`（`engine_certposture.go:135-160`）：每条
/// proof 的整条链（leaf 先，长度前缀）算 SHA-256，hex 化后排序、逗号连接——
/// 与 proof 的顺序无关，也不含 nonce / 签名（它们每次签名都不同，而 management
/// 实际存下的是验过的链）。只输出摘要，不含任何证书字节。
pub fn proofs_fingerprint(proofs: &[proto::CertificateProof]) -> String {
    let mut keys: Vec<String> = proofs
        .iter()
        .map(|proof| {
            let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
            for cert in &proof.chain {
                ctx.update(&(cert.len() as u64).to_be_bytes());
                ctx.update(cert);
            }
            let digest = ctx.finish();
            let mut hex = String::with_capacity(digest.as_ref().len() * 2);
            for byte in digest.as_ref() {
                use core::fmt::Write as _;
                let _ = write!(hex, "{byte:02x}");
            }
            hex
        })
        .collect();
    keys.sort();
    keys.join(",")
}

/// 证书 tbs 里第 `index` 个元素（0 起，已跳过可选的 [0] version）的内容。
///
/// tbsCertificate 的顺序是 serialNumber(0)、signature(1)、issuer(2)、
/// validity(3)、subject(4)、subjectPublicKeyInfo(5)……
fn cert_name(cert: &[u8], index: usize) -> Option<&[u8]> {
    let elements = tbs_elements(cert)?;
    let offset = usize::from(elements.first().is_some_and(|element| element.tag == 0xa0));
    let element = elements.get(offset + index)?;
    // issuer / subject 都是 Name ::= SEQUENCE OF RDN；比较内容等价于比较
    // 整段 DER（两侧都是 SEQUENCE，tag/length 相同）。
    if element.tag != 0x30 {
        return None;
    }
    Some(element.value)
}

/// 证书的 issuer Name 字节（Go 的 `RawIssuer`）。
fn cert_issuer(cert: &[u8]) -> Option<&[u8]> {
    cert_name(cert, 2)
}

/// 证书的 subject Name 字节（Go 的 `RawSubject`）。
fn cert_subject(cert: &[u8]) -> Option<&[u8]> {
    cert_name(cert, 4)
}

/// 从候选链的 leaf 出发找一条到 challenge CA 池的路径，返回 **leaf 先、不含
/// 锚** 的路径（照抄上游 `VerifiedChain` 的返回值形状，`chain.go:52-56`）。
///
/// 父证书的选择规则与 Go `x509.Verify` 相同：`当前.issuer` 与
/// `候选父.subject` **字节相等**。候选父只来自同一个候选文件（上游
/// `Candidate.issuers()` = `Chain[1:]` + `Intermediates`，而文件存储不填
/// `Intermediates`，`store.go:44-47`、`:107`）。锚可以是 CA 池里的任意一张，
/// 不必出现在文件里。
///
/// 跳过签名/有效期/EKU 校验是有意的（规格 §5 S2 风险 ②）：management 侧
/// 会做真实校验，这里只保证「候选看起来链得上」，不保证一定通过。
fn chain_to_ca<'a>(chain: &'a [Vec<u8>], ca_ders: &[Vec<u8>]) -> Option<Vec<&'a [u8]>> {
    let mut path: Vec<&'a [u8]> = vec![chain.first()?.as_slice()];
    let mut pool: Vec<&'a [u8]> = chain[1..].iter().map(Vec::as_slice).collect();
    loop {
        let current = *path.last()?;
        let issuer = cert_issuer(current)?;
        // 当前证书直接由某张 challenge CA 签发 ⇒ 路径成立（锚不进链）。
        if ca_ders
            .iter()
            .any(|ca| cert_subject(ca).is_some_and(|subject| subject == issuer))
        {
            return Some(path);
        }
        // 否则在文件里的其余证书中找 issuer 的下一级；找不到 ⇒ 链不上。
        let next = pool
            .iter()
            .position(|der| cert_subject(der).is_some_and(|subject| subject == issuer))?;
        path.push(pool.remove(next));
    }
}

/// 测试夹具（仅 `cfg(test)` 编译，不进产物）：真实 `root → intermediate → leaf`
/// 证书链，按上游 store 布局落盘。S2 单测与 connector 的 S3 单测共用，避免两份
/// rcgen 代码。
#[cfg(test)]
pub(crate) mod test_support {
    use base64::Engine as _;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 临时 store 目录（Drop 时删除）。
    pub(crate) struct TempDir(pub(crate) std::path::PathBuf);

    impl TempDir {
        pub(crate) fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let mut path = std::env::temp_dir();
            path.push(format!(
                "nb-certproof-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            std::fs::create_dir_all(&path).expect("create temp store dir");
            Self(path)
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn cert_pem(der: &[u8]) -> String {
        format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            base64::engine::general_purpose::STANDARD.encode(der)
        )
    }

    /// 一条自签根 → 中间 CA → leaf 的链（rcgen，全部用 `alg`）。
    /// 返回 `(leaf DER, intermediate DER, root DER, leaf 私钥 PKCS#8 PEM)`。
    ///
    /// 每条链的 subject DN 带一个进程内唯一后缀：选择规则按 issuer/subject
    /// 名字找父证书，同名 DN 会让测试夹具互相「链上」（真实世界的同名重签发
    /// CA 也一样，属规格接受的「送出可能被拒的 proof」）。
    pub(crate) fn make_chain(
        alg: &'static rcgen::SignatureAlgorithm,
    ) -> (Vec<u8>, Vec<u8>, Vec<u8>, String) {
        use rcgen::{
            BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
        };
        static NEXT_CHAIN: AtomicU64 = AtomicU64::new(0);
        let tag = NEXT_CHAIN.fetch_add(1, Ordering::Relaxed);

        let named = |cn: &str, ca: IsCa| {
            let cn = format!("{cn}-{tag}");
            let mut params = CertificateParams::default();
            params.distinguished_name = DistinguishedName::new();
            params.distinguished_name.push(DnType::CommonName, cn.as_str());
            params.is_ca = ca;
            params
        };

        let root_key = KeyPair::generate_for(alg).expect("root key");
        let root_params = named("certproof-test-root", IsCa::Ca(BasicConstraints::Unconstrained));
        let root_cert = root_params.self_signed(&root_key).expect("root cert");
        let root_issuer = Issuer::new(root_params, &root_key);

        let inter_key = KeyPair::generate_for(alg).expect("intermediate key");
        let inter_params = named(
            "certproof-test-intermediate",
            IsCa::Ca(BasicConstraints::Unconstrained),
        );
        let inter_cert = inter_params
            .signed_by(&inter_key, &root_issuer)
            .expect("intermediate cert");
        let inter_issuer = Issuer::new(inter_params, &inter_key);

        let leaf_key = KeyPair::generate_for(alg).expect("leaf key");
        let leaf_params = named("certproof-test-leaf", IsCa::NoCa);
        let leaf_cert = leaf_params
            .signed_by(&leaf_key, &inter_issuer)
            .expect("leaf cert");

        (
            leaf_cert.der().to_vec(),
            inter_cert.der().to_vec(),
            root_cert.der().to_vec(),
            leaf_key.serialize_pem(),
        )
    }

    /// 按上游布局写一条候选：`<name>.pem` = leaf,intermediate,root 的 PEM
    /// 串，`<stem>.key` = 叶子私钥（PKCS#8 PEM）。
    pub(crate) fn write_chain(dir: &Path, name: &str, chain: &[&[u8]], key_pem: &str) {
        let pem: String = chain.iter().map(|der| cert_pem(der)).collect();
        std::fs::write(dir.join(name), pem).expect("write certificate file");
        let key_name = format!("{}.key", name.trim_end_matches(".pem"));
        std::fs::write(dir.join(key_name), key_pem).expect("write key file");
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{cert_pem, make_chain, write_chain, TempDir};
    use super::*;
    use ring::signature::{
        UnparsedPublicKey as RingPublicKey, ECDSA_P256_SHA256_ASN1 as P256_VERIFY,
        ECDSA_P384_SHA384_ASN1 as P384_VERIFY, ED25519 as ED25519_VERIFY,
        RSA_PSS_2048_8192_SHA256 as RSA_PSS_VERIFY,
    };
    use std::path::Path;

    const WG_KEY: [u8; WG_PUB_KEY_LEN] = [0x42; WG_PUB_KEY_LEN];

    /// 只写证书（无兄弟私钥），用于「缺私钥 → 拒绝」。
    fn write_cert_only(dir: &Path, name: &str, chain: &[&[u8]]) {
        let pem: String = chain.iter().map(|der| cert_pem(der)).collect();
        std::fs::write(dir.join(name), pem).expect("write certificate file");
    }

    fn challenge(nonce: &[u8], ca_pems: &[String]) -> proto::CertificateChallenge {
        proto::CertificateChallenge {
            nonce: nonce.to_vec(),
            ca_certificates: ca_pems.to_vec(),
        }
    }

    fn nonce_of(byte: u8) -> Vec<u8> {
        vec![byte; NONCE_SIZE]
    }

    fn proof_message(nonce: &[u8], wg: &[u8]) -> Vec<u8> {
        build_proof_message(nonce, wg)
    }

    fn verify(alg: &str, public_key: &[u8], msg: &[u8], signature: &[u8]) -> bool {
        let verifier: &dyn VerificationAlgorithm = match alg {
            SIG_ALG_ECDSA_SHA256 => &P256_VERIFY,
            SIG_ALG_ECDSA_SHA384 => &P384_VERIFY,
            SIG_ALG_RSA_PSS_SHA256 => &RSA_PSS_VERIFY,
            SIG_ALG_ED25519 => &ED25519_VERIFY,
            other => panic!("unexpected sigAlg {other}"),
        };
        RingPublicKey::new(verifier, public_key)
            .verify(msg, signature)
            .is_ok()
    }

    // -----------------------------------------------------------------------
    // ① 两种算法（Ed25519 / P-256）的完整链 → 两条可验签的 proof
    // -----------------------------------------------------------------------
    #[test]
    fn ed25519_and_p256_chains_produce_verifiable_proofs() {
        let dir = TempDir::new("two-chains");
        let (ed_leaf, ed_inter, ed_root, ed_key) = make_chain(&rcgen::PKCS_ED25519);
        let (ec_leaf, ec_inter, ec_root, ec_key) = make_chain(&rcgen::PKCS_ECDSA_P256_SHA256);
        write_chain(dir.path(), "ed.pem", &[&ed_leaf, &ed_inter, &ed_root], &ed_key);
        write_chain(dir.path(), "ec.pem", &[&ec_leaf, &ec_inter, &ec_root], &ec_key);

        let store = CertProofStore::open(dir.path()).expect("open store");
        assert_eq!(store.candidates(), 2, "{}", store.summary_line());
        assert_eq!(store.skipped(), 0);

        let cha = challenge(
            &nonce_of(0xa5),
            &[cert_pem(&ed_root), cert_pem(&ec_root)],
        );
        let proofs = store.proofs(&cha, &WG_KEY).expect("proofs");
        assert_eq!(proofs.len(), 2, "one proof per chain: {proofs:?}");

        let msg = proof_message(&cha.nonce, &WG_KEY);
        for proof in &proofs {
            assert_eq!(proof.nonce, cha.nonce, "proof carries the challenge nonce");
            let expected = if proof.chain[0] == ed_leaf {
                (&ed_leaf, &ed_inter, SIG_ALG_ED25519)
            } else {
                (&ec_leaf, &ec_inter, SIG_ALG_ECDSA_SHA256)
            };
            assert_eq!(&proof.chain[0], expected.0, "chain is leaf first");
            assert_eq!(&proof.chain[1], expected.1, "intermediate follows the leaf");
            assert_eq!(
                proof.chain.len(),
                2,
                "root is excluded (management anchors it via its CA pool)"
            );
            assert_eq!(proof.sig_alg, expected.2);
            let public_key = leaf_public_key(&proof.chain[0]).expect("leaf SPKI");
            assert!(
                verify(&proof.sig_alg, public_key, &msg, &proof.signature),
                "{} proof must verify",
                proof.sig_alg
            );
        }
    }

    // -----------------------------------------------------------------------
    // ② P-384 叶子选 ecdsa-sha384（DER 签名可验）
    // -----------------------------------------------------------------------
    #[test]
    fn p384_chain_selects_ecdsa_sha384() {
        let dir = TempDir::new("p384");
        let (leaf, inter, root, key) = make_chain(&rcgen::PKCS_ECDSA_P384_SHA384);
        write_chain(dir.path(), "p384.pem", &[&leaf, &inter, &root], &key);

        let store = CertProofStore::open(dir.path()).expect("open store");
        let cha = challenge(&nonce_of(0x11), &[cert_pem(&root)]);
        let proofs = store.proofs(&cha, &WG_KEY).expect("proofs");
        assert_eq!(proofs.len(), 1);
        assert_eq!(proofs[0].sig_alg, SIG_ALG_ECDSA_SHA384);
        let public_key = leaf_public_key(&proofs[0].chain[0]).expect("leaf SPKI");
        assert!(verify(
            &proofs[0].sig_alg,
            public_key,
            &proof_message(&cha.nonce, &WG_KEY),
            &proofs[0].signature,
        ));
    }

    // -----------------------------------------------------------------------
    // ③ 选择规则：只发能链到 challenge CA 的那条链；空 CA ⇒ 不发
    // -----------------------------------------------------------------------
    #[test]
    fn challenge_ca_selection_limits_proofs() {
        let dir = TempDir::new("selection");
        let (a_leaf, a_inter, a_root, a_key) = make_chain(&rcgen::PKCS_ED25519);
        let (b_leaf, b_inter, b_root, b_key) = make_chain(&rcgen::PKCS_ECDSA_P256_SHA256);
        write_chain(dir.path(), "a.pem", &[&a_leaf, &a_inter, &a_root], &a_key);
        write_chain(dir.path(), "b.pem", &[&b_leaf, &b_inter, &b_root], &b_key);
        let store = CertProofStore::open(dir.path()).expect("open store");

        // 只含根 A → 只返回 A 链的一条 proof。
        let only_a = store
            .proofs(&challenge(&nonce_of(0x22), &[cert_pem(&a_root)]), &WG_KEY)
            .expect("proofs");
        assert_eq!(only_a.len(), 1, "only chain A is anchored in the challenge CAs");
        assert_eq!(only_a[0].chain[0], a_leaf);

        // 只含根 B → 只返回 B 链。
        let only_b = store
            .proofs(&challenge(&nonce_of(0x23), &[cert_pem(&b_root)]), &WG_KEY)
            .expect("proofs");
        assert_eq!(only_b.len(), 1);
        assert_eq!(only_b[0].chain[0], b_leaf);

        // 空 CA 池 ⇒ 不发（上游 `ParseCAs([])` 是空池，`VerifiedChain` 必失败）。
        let none = store
            .proofs(&challenge(&nonce_of(0x24), &[]), &WG_KEY)
            .expect("empty CA list is not an error");
        assert!(none.is_empty(), "empty CA list produces no proof");

        // 一个目录里没有的 CA ⇒ 不发。
        let foreign = make_chain(&rcgen::PKCS_ED25519);
        let unmatched = store
            .proofs(&challenge(&nonce_of(0x25), &[cert_pem(&foreign.2)]), &WG_KEY)
            .expect("proofs");
        assert!(unmatched.is_empty(), "no candidate chains to a foreign CA");
    }

    /// ③b：根只出现在 challenge 的 CA 池里（store 文件只有 leaf+intermediate）。
    /// 上游 `VerifiedChain` 靠 roots 池补根（`chain.go:38-52`），本仓同样允许
    /// 锚不在文件里——只要逐级的 issuer/subject 名字接得上。
    #[test]
    fn store_file_without_the_root_still_chains_to_the_challenge_ca() {
        let dir = TempDir::new("no-root-in-file");
        let (leaf, inter, root, key) = make_chain(&rcgen::PKCS_ECDSA_P256_SHA256);
        write_chain(dir.path(), "chain.pem", &[&leaf, &inter], &key);
        let store = CertProofStore::open(dir.path()).expect("open store");

        let cha = challenge(&nonce_of(0x31), &[cert_pem(&root)]);
        let proofs = store.proofs(&cha, &WG_KEY).expect("proofs");
        assert_eq!(proofs.len(), 1, "{}", store.summary_line());
        assert_eq!(
            proofs[0].chain,
            vec![leaf, inter],
            "leaf + intermediate, the root stays in the CA pool"
        );
        let public_key = leaf_public_key(&proofs[0].chain[0]).expect("leaf SPKI");
        assert!(verify(
            &proofs[0].sig_alg,
            public_key,
            &proof_message(&cha.nonce, &WG_KEY),
            &proofs[0].signature,
        ));
    }

    // -----------------------------------------------------------------------
    // ④ 篡改 nonce / wgPubKey ⇒ 验签失败（签名只覆盖真实消息）
    // -----------------------------------------------------------------------
    #[test]
    fn tampered_nonce_or_peer_key_breaks_the_signature() {
        let dir = TempDir::new("tamper");
        let (leaf, inter, root, key) = make_chain(&rcgen::PKCS_ED25519);
        write_chain(dir.path(), "ed.pem", &[&leaf, &inter, &root], &key);
        let store = CertProofStore::open(dir.path()).expect("open store");
        let cha = challenge(&nonce_of(0x33), &[cert_pem(&root)]);
        let proofs = store.proofs(&cha, &WG_KEY).expect("proofs");
        assert_eq!(proofs.len(), 1);
        let proof = &proofs[0];
        let public_key = leaf_public_key(&proof.chain[0]).expect("leaf SPKI");
        assert!(verify(
            &proof.sig_alg,
            public_key,
            &proof_message(&cha.nonce, &WG_KEY),
            &proof.signature,
        ));

        let tampered_nonce = nonce_of(0x34);
        assert!(
            !verify(
                &proof.sig_alg,
                public_key,
                &proof_message(&tampered_nonce, &WG_KEY),
                &proof.signature,
            ),
            "a different nonce must not verify"
        );
        let other_wg_key = [0x43u8; WG_PUB_KEY_LEN];
        assert!(
            !verify(
                &proof.sig_alg,
                public_key,
                &proof_message(&cha.nonce, &other_wg_key),
                &proof.signature,
            ),
            "a different WG public key must not verify"
        );
    }

    // -----------------------------------------------------------------------
    // ⑤ RSA-PSS：2048 位 PKCS#8 夹具（openssl genpkey 生成一次，只作测试
    //    夹具）→ rsa-pss-sha256，签名可被 management 等价的 PSS 验签通过。
    // -----------------------------------------------------------------------
    const RSA_KEY_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCTyfigxR/+Zs5x
Gw7wz6PhI3r/oUdvMx+32y5fhF9MadUEIec7yVFfQfw1Xe8FPMjBlArSZvipwotO
bOt8hPMDprIyHTF+D1IWkJVbQG2b6+839px83yWfdsT8SBle0CJInRA30hPILsWJ
3KxZe7Be5c/mKJKn+Ox4QXIOEUkoDErnyaLWnhKu5o+TBhBdAdemdrHoIxpv+AzS
QWLvKWGwE+XfdR+O7kvOkvDZKn8r3sZJWkbrWw9qmS7GYgl3UcHPhmu05atLtP5h
UhXNoo0q8MxQ7gI2lU4bd6PKYVJE6PKoEa/w2wAKm+Yz40sbCNoLHJowCK/3c9Ko
OWoaujJNAgMBAAECggEAAIKQbJbxkCexAQaWYRyzqem87sKS5Aku9qv3d4CV8Ztl
5EtCUzGpKbp+Zn1p/0B2nZBnZH19ezHULZObpm+GWoC0mblXETfNUThI2P/vwOYq
ClfmsgRKdXKWpcY77C4CCEfJJWArYvlNA4zy5/t7dYBhMh/5YuytfZFq6tiCwklz
Olm/dOXH4trM1wYUlBrfLaByL2skkP00p9mAgzmDjDgF/BS3q3BmbFTi681INxYG
fxLnpqJKijaVB7SzQl7etltucu4ML/rYA93UcJWs3B+hZldO4x1f8jQCOtqG1xsA
qGCfRSyXDD54u2frV3JJLjxzwxOKiqwTh6EN7luLgQKBgQDPPnhFgvt++5p6sasb
qZwHu0a7H5NEj6JWRO11ls2mY+PNBEKO4w691VgpPHkeuySRZzNH5ilDELn5hLfd
JgG1sOJ7NH30IE6ros9D03YRFRSWqFff2aVsrOIx5wNBszKPm07KXyFcHRc+v/x0
w04EVFuGi5VF4w+iC7lAuW+0wQKBgQC2jr7P3LRdyAbQmWFxYNMZHfuLBzM5hgpG
/xhH1HYF7cgbwbB9QHOc/fkIGzyVCOKsYEiCp7BgD2e0dXjJMgn2u9AdXnOoC9wM
I51zXvjbZLo511NILjt2AEYZMGyPYcjD9r/mXaB8r/7tZHMaOHVEbWg5VyNK5joU
paYzemikjQKBgEDCdZTLFEme16vlXuGbA33LAJQyjrNK6uBoU4d+Iy8OYb3Lyfya
aR3az9y63+JBenDRPc4G1vf0/xhAZ6/8U2ZyKqNzSLSDb/HkQz4fkvJNkwxs+GCj
wzSNZXVQicz68R682kcUqPj+wifCmGHoMbXaomsNrQyUomrxnObjy0tBAoGBAIis
e+yQ9rQTcg6wFkTU0ZZHXTBr9ozFbmJSzzHPvYCY0az+KIzNOQE7HztTcNq/KT0W
ZJL0ylZQkjqHjCNNBCql15x1Py97mYW5EEL0wmk2kzmEnMQ4YKnqcJChMVVzRuR3
kpn8VI+lD71Y69eglyLgqhvrwe9sR+V3UuPNbBRtAoGAGbBjtigj3qQmoVgZhccY
1tzXfy2TyD5UMecxbcyTM+Wvh5MPjLvXZEo7dVI3GK0vGg04i/942ujO6rYErsBo
XCD6celjc03PBQiVBXKvUHaUbWosKX1FF+kjjQCz6JZognPXUq28F+kVxhzb1J5Y
4QZ2uS7TXQrR5VDGCNaQci8=
-----END PRIVATE KEY-----
";

    /// 上面这把 RSA 私钥的自签叶证书（CA:FALSE，keyUsage=digitalSignature）。
    /// 自签叶是它自己的信任锚，所以测试里 challenge CA 池就是这张证书。
    const RSA_CERT_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIDKDCCAhCgAwIBAgIUZgB9hiP3y8kWsGM2n4z6DpHHd20wDQYJKoZIhvcNAQEL
BQAwHTEbMBkGA1UEAwwSY2VydHByb29mLXJzYS10ZXN0MB4XDTI2MTEzMDA4MTcw
MloXDTQ2MTEyNTA4MTcwMlowHTEbMBkGA1UEAwwSY2VydHByb29mLXJzYS10ZXN0
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAk8n4oMUf/mbOcRsO8M+j
4SN6/6FHbzMft9suX4RfTGnVBCHnO8lRX0H8NV3vBTzIwZQK0mb4qcKLTmzrfITz
A6ayMh0xfg9SFpCVW0Btm+vvN/acfN8ln3bE/EgZXtAiSJ0QN9ITyC7FidysWXuw
XuXP5iiSp/jseEFyDhFJKAxK58mi1p4SruaPkwYQXQHXpnax6CMab/gM0kFi7ylh
sBPl33Ufju5LzpLw2Sp/K97GSVpG61sPapkuxmIJd1HBz4ZrtOWrS7T+YVIVzaKN
KvDMUO4CNpVOG3ejymFSROjyqBGv8NsACpvmM+NLGwjaCxyaMAiv93PSqDlqGroy
TQIDAQABo2AwXjAdBgNVHQ4EFgQUd2ye/110qoVIu3Ms8siBzVE25/AwHwYDVR0j
BBgwFoAUd2ye/110qoVIu3Ms8siBzVE25/AwDAYDVR0TAQH/BAIwADAOBgNVHQ8B
Af8EBAMCB4AwDQYJKoZIhvcNAQELBQADggEBACzV65eljjxFCReO7J3zJgpqJ4qC
o9k9lzmQRfQOAbbDys3uOY9SE3o/8b/vnaGxl0uHw7X392f1tgbEVSSS/JLKVyjV
lBVzV36FRrHhb5Kpxg/vrSh8RLY4nhNx0NJcyrNbZ2N+SDFgkDkUY7TRV2PwT6sL
CVZRIuXHEaHqyzPgVnJl4VJFFZoZve39q2qtviBn607nGyw9C0BETCS4C/CAoNef
fxQit6+o6ZXGR0C+FOJZ46ck5tWci6j2Gwg8UIMjOpW0er4ilOdGdkcswkFSrgdX
lEPw/R3zmt6zBNI1tKzsdRhkzyww+rw/sMSPgxwew1oGDgasEbhBeK8VYk8=
-----END CERTIFICATE-----
";

    #[test]
    fn rsa_pss_proof_signs_and_verifies() {
        let dir = TempDir::new("rsa");
        let rsa_der = pem_der(RSA_CERT_PEM.as_bytes()).expect("RSA cert PEM").0;
        write_chain(dir.path(), "rsa.pem", &[&rsa_der], RSA_KEY_PEM);
        let store = CertProofStore::open(dir.path()).expect("open store");
        assert_eq!(store.candidates(), 1, "{}", store.summary_line());

        let cha = challenge(&nonce_of(0x55), &[RSA_CERT_PEM.to_string()]);
        let proofs = store.proofs(&cha, &WG_KEY).expect("proofs");
        assert_eq!(proofs.len(), 1);
        assert_eq!(proofs[0].sig_alg, SIG_ALG_RSA_PSS_SHA256);
        assert_eq!(proofs[0].chain, vec![rsa_der]);
        let public_key = leaf_public_key(&proofs[0].chain[0]).expect("leaf SPKI");
        assert!(verify(
            SIG_ALG_RSA_PSS_SHA256,
            public_key,
            &proof_message(&cha.nonce, &WG_KEY),
            &proofs[0].signature,
        ));
    }

    // -----------------------------------------------------------------------
    // ⑥ 坏输入：缺私钥 / 公私钥不配 / CA 当叶子 / 坏 PEM / 缺目录
    // -----------------------------------------------------------------------
    #[test]
    fn bad_store_entries_are_skipped_not_used() {
        // 缺私钥：只有证书文件，没有 <stem>.key。
        let dir = TempDir::new("missing-key");
        let (leaf, inter, root, _key) = make_chain(&rcgen::PKCS_ED25519);
        write_cert_only(dir.path(), "orphan.pem", &[&leaf, &inter, &root]);
        let store = CertProofStore::open(dir.path()).expect("open store");
        assert_eq!(store.candidates(), 0);
        assert_eq!(store.skipped(), 1, "{}", store.summary_line());
        assert!(store
            .proofs(&challenge(&nonce_of(0x61), &[cert_pem(&root)]), &WG_KEY)
            .expect("proofs")
            .is_empty());

        // 公私钥不配：A 链的证书 + B 链的叶子私钥。
        let dir = TempDir::new("mismatch");
        let (a_leaf, a_inter, a_root, _a_key) = make_chain(&rcgen::PKCS_ED25519);
        let (_b_leaf, _b_inter, _b_root, b_key) = make_chain(&rcgen::PKCS_ECDSA_P256_SHA256);
        write_chain(dir.path(), "mismatch.pem", &[&a_leaf, &a_inter, &a_root], &b_key);
        let store = CertProofStore::open(dir.path()).expect("open store");
        assert_eq!(store.candidates(), 0, "a key that does not match the leaf is rejected");
        assert_eq!(store.skipped(), 1);

        // CA 证书当叶子（basicConstraints cA=true）→ 拒绝。
        let dir = TempDir::new("ca-leaf");
        let ca_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).expect("ca key");
        let mut ca_params = rcgen::CertificateParams::default();
        ca_params.distinguished_name = rcgen::DistinguishedName::new();
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "certproof-test-stray-ca");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca_cert = ca_params.self_signed(&ca_key).expect("ca cert");
        let ca_der = ca_cert.der().to_vec();
        write_chain(dir.path(), "stray-ca.pem", &[&ca_der], &ca_key.serialize_pem());
        let store = CertProofStore::open(dir.path()).expect("open store");
        assert_eq!(store.candidates(), 0, "a CA certificate must not be used as the leaf");
        assert_eq!(store.skipped(), 1);

        // 坏 PEM：一个没有 BEGIN/END 的文件（.pem 后缀）。
        let dir = TempDir::new("junk");
        std::fs::write(dir.path().join("junk.pem"), "not a pem at all\n").expect("write junk");
        let store = CertProofStore::open(dir.path()).expect("open store");
        assert_eq!(store.candidates(), 0);
        assert_eq!(store.skipped(), 1);

        // 好候选 + 坏候选共存：好的照常可用，坏的只被丢弃。
        let dir = TempDir::new("mixed");
        let (g_leaf, g_inter, g_root, g_key) = make_chain(&rcgen::PKCS_ED25519);
        write_chain(dir.path(), "good.pem", &[&g_leaf, &g_inter, &g_root], &g_key);
        write_cert_only(dir.path(), "orphan.pem", &[&g_leaf, &g_inter, &g_root]);
        let store = CertProofStore::open(dir.path()).expect("open store");
        assert_eq!(store.candidates(), 1);
        assert_eq!(store.skipped(), 1);
        let proofs = store
            .proofs(&challenge(&nonce_of(0x62), &[cert_pem(&g_root)]), &WG_KEY)
            .expect("proofs");
        assert_eq!(proofs.len(), 1);
    }

    #[test]
    fn missing_directory_is_an_empty_store() {
        let dir = TempDir::new("missing-dir");
        let absent = dir.path().join("does-not-exist");
        let store = CertProofStore::open(&absent).expect("a missing directory is not an error");
        assert_eq!(store.candidates(), 0);
        assert_eq!(store.skipped(), 0);
        assert!(store
            .proofs(&challenge(&nonce_of(0x71), &[]), &WG_KEY)
            .expect("proofs")
            .is_empty());

        // 存在但不是目录 → Err(NotADirectory)。
        let file = dir.path().join("plain-file");
        std::fs::write(&file, "x").expect("write file");
        assert_eq!(
            CertProofStore::open(&file).expect_err("a regular file is not a store"),
            CertProofStoreError::NotADirectory
        );
    }

    // -----------------------------------------------------------------------
    // ⑦ 拒签条件：nonce / peer key 长度、坏 CA PEM
    // -----------------------------------------------------------------------
    #[test]
    fn malformed_challenges_are_refused() {
        let dir = TempDir::new("guards");
        let (leaf, inter, root, key) = make_chain(&rcgen::PKCS_ED25519);
        write_chain(dir.path(), "ed.pem", &[&leaf, &inter, &root], &key);
        let store = CertProofStore::open(dir.path()).expect("open store");

        assert_eq!(
            store.proofs(&challenge(&vec![0u8; NONCE_SIZE - 1], &[cert_pem(&root)]), &WG_KEY),
            Err(CertProofError::Nonce(NONCE_SIZE - 1)),
            "a nonce that management cannot have issued is never signed"
        );
        assert_eq!(
            store.proofs(&challenge(&nonce_of(0x81), &[cert_pem(&root)]), &[0u8; 31]),
            Err(CertProofError::PeerKey(31)),
            "refuse to sign for a peer key of the wrong size"
        );
        assert_eq!(
            store.proofs(
                &challenge(&nonce_of(0x82), &["-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n".into()]),
                &WG_KEY
            ),
            Err(CertProofError::CaPem),
            "a CA PEM string with no parseable certificate is refused"
        );
    }

    // -----------------------------------------------------------------------
    // ⑧ 日志红线：Debug / summary 不含任何 PEM/私钥正文
    // -----------------------------------------------------------------------
    #[test]
    fn store_debug_and_summary_never_carry_pem() {
        let dir = TempDir::new("redaction");
        let (leaf, inter, root, key) = make_chain(&rcgen::PKCS_ED25519);
        write_chain(dir.path(), "ed.pem", &[&leaf, &inter, &root], &key);
        let store = CertProofStore::open(dir.path()).expect("open store");

        for rendered in [format!("{store:?}"), store.summary_line()] {
            assert!(!rendered.contains("BEGIN"), "PEM leaked into log line: {rendered}");
            assert!(!rendered.contains("PRIVATE KEY"), "key leaked into log line: {rendered}");
            let leaf_b64 = base64::engine::general_purpose::STANDARD.encode(&leaf);
            assert!(
                !rendered.contains(&leaf_b64[..32]),
                "certificate bytes leaked into log line: {rendered}"
            );
            assert!(
                !rendered.contains("MII"),
                "certificate base64 leaked into log line: {rendered}"
            );
        }
        assert!(store.summary_line().contains("candidates=1"));
        assert!(store.summary_line().contains(SIG_ALG_ED25519));
    }

    // 测试辅助：从 PEM 里解出第一个证书 DER（生产代码的 `pem_der` 是私有的，
    // 测试模块可以直接用）。
    fn pem_der(pem: &[u8]) -> Result<(Vec<u8>, Vec<(String, Vec<u8>)>), ()> {
        let blocks = pem_blocks(pem)?;
        let cert = blocks
            .iter()
            .find(|(label, _)| label == "CERTIFICATE")
            .map(|(_, der)| der.clone())
            .ok_or(())?;
        Ok((cert, blocks))
    }

    // -----------------------------------------------------------------------
    // ⑨ S3 上送去重键：链集合指纹（上游 `provenChainsKey`）——只看链，与顺序、
    // nonce、签名无关；空集合是空串。
    // -----------------------------------------------------------------------
    #[test]
    fn proofs_fingerprint_ignores_order_and_tracks_the_chain_set() {
        let proof = |chain: &[&[u8]], nonce: u8| proto::CertificateProof {
            nonce: vec![nonce; NONCE_SIZE],
            chain: chain.iter().map(|der| der.to_vec()).collect(),
            sig_alg: SIG_ALG_ED25519.into(),
            signature: vec![0x02; 8],
        };
        let a = proof(&[b"leaf-a", b"inter-a"], 0x01);
        let b = proof(&[b"leaf-b"], 0x01);
        let other_nonce_and_signature = proof(&[b"leaf-a", b"inter-a"], 0x09);
        let other_chain = proof(&[b"leaf-b", b"inter-b"], 0x01);

        assert_eq!(
            proofs_fingerprint(&[a.clone(), b.clone()]),
            proofs_fingerprint(&[b.clone(), a.clone()]),
            "the fingerprint is order-independent"
        );
        assert_eq!(
            proofs_fingerprint(&[a.clone()]),
            proofs_fingerprint(&[other_nonce_and_signature]),
            "nonce and signature do not change the proven-chain key (upstream provenChainsKey)"
        );
        assert_ne!(
            proofs_fingerprint(&[a]),
            proofs_fingerprint(&[b.clone()]),
            "a different chain set is a different key"
        );
        assert_ne!(
            proofs_fingerprint(&[b.clone()]),
            proofs_fingerprint(&[other_chain]),
            "an extra certificate in the chain changes the key"
        );
        assert_eq!(proofs_fingerprint(&[]), "", "nothing proven → empty key");
    }
}
