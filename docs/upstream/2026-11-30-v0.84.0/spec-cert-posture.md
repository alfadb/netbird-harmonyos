# 证书姿态（certificate posture）在 HarmonyOS 客户端上的可行性规格 → go/no-go + 计划

- **上游**：netbird `v0.84.0`。**行号口径**：`git -C artifacts/upstream-eval-2026-11-30/netbird show v0.84.0:<path>` 的输出行号（工作区不是该 tag，行号不可用）。
- **本仓**：`/home/worker/work/base/netbird-harmonyos` HEAD `95615e2`，只读；本文件落在 `artifacts/`（`.gitignore:56 /artifacts/`），未改任何受版本控制文件。
- **机制一句话**：management 在 posture check 里塞一个**绑定 peer WG 公钥 + 12h 时间窗的 HMAC nonce**；客户端挑一张**能链到该 check 的 CA 的证书**，用 `chain[0]` 的私钥对 `"netbird-posture-cert-v1" || nonce || wgPubKey` 签名，把 `{nonce, chain(DER, leaf 先), sigAlg, signature}` 塞进 `PeerSystemMeta.certificateProofs`；management 验签 + 验链，把 PEM 链存到 `peer.Meta.Certificates`，posture 检查只是拿它跟 CA 池比对。
- **结论**：**有条件可行**（PEM/私钥进应用沙箱 + Rust 侧 ring 签名，约 4–5 人日）；「私钥进系统凭据（HUKS）」是可选加项，另需 2–3 人日且只覆盖 RSA/ECC。

---

## 0. 关键结论（先看这 6 条）

1. **职责切得很干净**：客户端只做「选证书 + 签名 + 送链」，**不做信任判定**（`shared/management/certposture/proof.go:76` 明写 *Chain trust is deliberately not evaluated here*）；信任判定在 management 的 posture check（`management/server/posture/certificate.go:21`）。所以本仓不需要在设备上维护 CA 池逻辑，只需要一条能签名的私钥。
2. **challenge 不是专用 rpc**：nonce 随 **Login 响应**、**首个 Sync 响应**、**每次推送的 update** 的 `Checks` 下发（`server.go:795`、`:1035`、`peer_update_handler.go:131`）；客户端把 proof 塞进 **Sync 请求的 meta** 和 **`SyncMeta` rpc**（`engine.go:1577`、`engine_certposture.go:375`）。上游 Login **请求**其实不带 proof（`connect.go:826` 用 `system.GetInfo`，未 attach）。
3. **失败语义是隐式拒绝**：某 peer 在要求该检查的策略下失败 ⇒ 它被从该策略的**源集合**里剔除（`legacynmap/account_components.go:560-580`、`networkmap_components.go:114-127`）⇒ 相关规则不下发 ⇒ 那部分流量不通。**不踢连接、不断线、不报错**，peer 照常在线。CertificateCheck 本身没有「failure action」字段（只有 `CACertificates`）。
4. **官方移动端「恒失败」有代码依据**，不只是 release note：`client/ios` 与 `client/android` 全仓无 `CertStore` 引用（`git grep -n CertStore v0.84.0 -- client/ios client/android` → 0），于是走零值 Config → 默认目录 `/etc/netbird/certs`（`store.go:20`）→ App 沙箱不存在 → 无候选证书 → 无 proof。本仓现状与此同档。
5. **本仓无需抬 proto 就能做**（这是它比 peer-auth 便宜的地方）：两份 proto 的字段齐全（`client/core/proto/management.proto:278`、`:717-736`），prost 的 `proto::Checks.certificate_challenge` / `CertificateChallenge` / `CertificateProof` **已经生成**（`target/debug/build/netbird_core-dbbcac5e70b9f3aa/out/management.rs:834-862`），`SyncMeta` rpc 也在（`proto:47`）。**代码零引用**是真的（`grep -ri certificateproof client/core/src` → 0）。
6. **本仓要补的只有三件事**：读 `Checks`（现在整体丢弃，`sync.rs:139-167`）、用 ring 签名、把 proof 放进 meta + 发一次 `SyncMeta`（全仓当前零调用）。

---

## 1. 上游机制

### 1.1 `shared/management/certposture/`：检查什么

| 项 | 内容 | 证据 @v0.84.0 |
| --- | --- | --- |
| 时间窗 | `Window = 12h`，可被 `NB_CERT_CHALLENGE_WINDOW` 覆盖（30s…24h，必须整秒）；所有实例必须同值 | `challenge.go:19`、`:28-30`、`:48-83` |
| nonce 结构 | 8B big-endian 窗口号 ‖ HMAC-SHA256(secret, `"netbird-cert-challenge-v1"`‖peerKey‖窗口号) = **40 字节**，无服务端状态 | `challenge.go:91-93`、`:113-123`；`NonceSize` |
| 接受窗口 | 当前、上一个、下一个（容忍实例间时钟偏差与跨窗）；两个窗之外 ⇒ `ErrNonceExpired` | `challenge.go:137-140` |
| 秘密从哪来 | `SHA256("netbird-cert-challenge-key" ‖ DataStoreEncryptionKey)`；没配就退回**进程级** server WG key（重启即全部失效，日志明说） | `management/internals/shared/grpc/certposture.go:25-36` |
| 签名消息 | `"netbird-posture-cert-v1" ‖ nonce ‖ peerKey`（peerKey = 32B WG 公钥） | `proof.go:24`、`:98-103` |
| 算法（4 种） | `ecdsa-sha256`(P-256)、`ecdsa-sha384`(P-384)、`rsa-pss-sha256`(≥2048)、`ed25519`；按**叶子证书公钥类型**自动选，不匹配 ⇒ `ErrSigAlgMismatch` | `proof.go:19-22`、`:105-122` |
| ECDSA 格式 | `ecdsa.VerifyASN1` ⇒ 要求 **DER 编码的 r,s**（不是 r‖s 定长） | `proof.go:124-136` |
| PSS 盐长 | 验签用 `PSSSaltLengthAuto`（客户端可用等长盐或最大盐） | `proof.go:132`；单测 `certposture_test.go` `TestVerify_AcceptsMaximumPSSSalt` |
| 链校验 | `VerifiedChain`：`x509.Verify`，`ExtKeyUsageAny`，intermediates 用池子、**逐个候选 issuer** 尝试；返回不含根的链（leaf 先） | `chain.go:27-56` |
| 策略侧比对 | `AnyChainMatchesCAs(peer.Meta.Certificates, check.CACertificates, now)` —— 任意一条 PEM 链能链到任意一个 CA 即通过 | `chain.go:70-88` |

**校验顺序（`Challenger.Verify`，`proof.go:76-96`）**：nonce HMAC+窗口 → 解析 chain（DER，空即 `ErrEmptyChain`）→ 叶子公钥类型必须等于 proof 声明的 `sigAlg` → 验签。**不验链**，链交给 posture check。

### 1.2 `client/internal/certproof/`：各平台怎么拿到证书与私钥

分层依据不是操作系统，而是「**有没有 per-user 证书库**」（`doc.go:1-26`）：

| 平台 | 取证书/私钥方式 | 证据 |
| --- | --- | --- |
| Windows | 机器库：CNG/系统库（`systemstore_windows.go`）；用户库：**特权服务读不到**，于是以「该会话属主」的身份拉起**自身二进制**做 helper（`posture cert-proof`），只把签名与链从 stdout 拿回；0.82–0.84 唯一改动是属主匹配支持 SID 或账号名 | `collect_windows.go:25`、`:71`；`desktopuser_windows.go`；`client/cmd/posture.go:17` |
| macOS | 系统钥匙串（机器）+ 登录钥匙串（用户，用 `launchctl asuser` 进入会话 bootstrap namespace，因为 uid 不足以解锁 login keychain） | `collect_darwin.go:31`、`:74`；`consoleuser_darwin.go`；`keychain_darwin.go` |
| 其他（Linux/Android/iOS，`!darwin && !windows \|\| ios`） | **daemon 内直接读** PEM 目录 + 可选 PKCS#11 token（`pkcs11` build tag） | `collect_other.go:16`；`store_other.go:16`、`:22` |
| wasm（js） | 恒 nil —— 浏览器没有可签名的东西 | `collect_js.go:14` |

**`collect_other` 的具体流程（这是 HarmonyOS 最该照抄的形态）**：

1. `StoreDir()` = `NB_CERT_STORE_DIR`，缺省 `/etc/netbird/certs`（`store.go:19-20`、`:83-89`）。**不读 profile 配置**（`connect.go:778-786` 明确忽略旧的 `CertStoreDir`/`CertPKCS11URI`，提示改用 daemon 环境变量）。
2. `certFiles()` 列目录（目录不存在 = 无候选，不是错误），只收 `.pem/.crt/.cer`；列之前先检查目录（Unix 上拒绝他人可写）| `store.go:115-139`、`storefile_unix.go`。
3. `loadPEM()`：一个文件里 leaf-先的证书链 + 私钥，或同目录 `<name>.key` 兄弟文件；私钥接受 `PRIVATE KEY`(PKCS#8)、`EC PRIVATE KEY`、`RSA PRIVATE KEY`、TSS2；单文件上限 1 MiB；**必须与 leaf 公钥匹配**，否则该候选丢弃（避免送出必被拒的 proof）| `store.go:22-24`、`:141-190`。
4. 有 PKCS#11（`NB_CERT_PKCS11_URI` + `NB_TPM_PIN`）且 build 带 tag 时：`Stores{files, token}`，token 给「目录里没有私钥的证书」配上自己的 key（`store_other.go:22-40`、`pkcs11store.go`）。
5. 匹配与签名（`collect.go:39-110`）：对每个 challenge 建 CA 池 → 对每个候选找链（`VerifiedChain`）→ 命中就用 `Sign` 签 → 按**整条链的 sha256 指纹**去重（同一叶子对不同 CA 链算不同 proof）→ 返回。
6. 防护：`len(peerKey) != wgtypes.KeyLen` 直接拒签（`collect.go:40`），nonce 长度 ≠ 40 的 challenge 丢弃（`wellFormed`，`collect.go:127`）；`Collector` 45s 超时、进程级单并发槽、卡死的 store 只被「放弃」不阻塞后续（`collector.go:59-160`）。

> **对移动端最关键的观察**：`collect_other.go:3` 的 build tag 里**包含 `ios`**，即 iOS 的 core 也有可用的文件存储路径——官方移动 App 恒失败**只因为是零配置**，不是平台不可能。

### 1.3 proto 字段（两处，字段号一致）

| 字段 | 本仓（v0.81.4 副本） | 上游 v0.84.0 |
| --- | --- | --- |
| `PeerSystemMeta.certificateProofs = 20`（repeated） | `client/core/proto/management.proto:278` | `shared/management/proto/management.proto:282` |
| `Checks.certificateChallenge = 2` | `:717`、`:720` | `:771`、`:774` |
| `CertificateChallenge{nonce=1, caCertificates=2}` | `:723-728` | `:777-783` |
| `CertificateProof{nonce=1, chain=2(DER,leaf 先), sigAlg=3, signature=4}` | `:731-737` | `:785-791` |
| `rpc SyncMeta(EncryptedMessage) returns (Empty)` | `:47` | 同名 rpc |

生成物（本仓）：`target/debug/build/netbird_core-dbbcac5e70b9f3aa/out/management.rs:834-862` —— `Checks.certificate_challenge: Option<CertificateChallenge>`、`CertificateProof{nonce, chain, sig_alg, signature}` 已在，**不需要动 proto/build.rs**。

### 1.4 challenge 流转（谁下发 / 何时回 / 在哪验）

**下发（3 个点 + 1 个刷新器）**

| 时机 | 行为 | 证据 |
| --- | --- | --- |
| Login 响应 | `stampCertificateChallenges(loginResp.Checks, challenger, peerKey)` —— 给该 peer 填当前窗口 nonce | `server.go:795` |
| 首个 Sync 响应 | 同上（`sendInitialSync`），并 `onChallengeStamped()` 把 peer 登记进刷新器 | `server.go:1035`、`:332` |
| 每次推送 update | `PeerUpdateHandler.SendUpdate` 再填一次（同一窗口内 nonce 不变） | `peer_update_handler.go:131` |
| 周期刷新 | `certChallengeRefresher`：周期 = `Window/3`（默认 4h），tick = 周期/10（夹在 1s…15m），只推「**是该策略源、且策略引用了 CertificateCheck**」的 peer；每个实例只续自己持有 sync 流的 peer | `certificate_challenge.go:31`、`:40`、`:237-255`、`:264-330` |

下发内容：`toProtocolCheck` 把 `CertificateCheck.CACertificates` 放进 `proto.Checks.CertificateChallenge`（**只有 CA，没有 nonce**），nonce 在加密给该 peer 前才填（`server.go:1346` + `grpc/certposture.go:44`）。所以「同一个 check 对不同 peer 的 nonce 不同」，且**无服务端状态**。

**上送（客户端）**

- 收集不在同步路径上：`watchCertificatePosture` 每 1min 或被 `certWake` 唤醒时才收集（`engine_certposture.go:261-285`、`:309-347`），同步路径只**挂缓存**（`attachCertificateProofs`，`:204-214`）。
- 挂载点：sync 流的 info 回调（`engine.go:1352-1375`、`:1577`）→ 首帧与**每次重连**的 meta；以及 `SyncMeta` rpc（`sendMetaWithProofs`，`:375-390`）。Login 请求**不带**（`connect.go:826` 用未 attach 的 `system.GetInfo`）。
- 缓存策略：只挂「nonce 当前窗或邻窗」的 proof（`cachedProofs`，`:141-160`）；链集合没变就不重发（`sameAsDelivered`，`:105-113`，注释给的理由是「每次 meta sync 都让 management 重算网络图并推给邻居」）。
- 事件：proven→unproven / 反之发 `SystemEvent`（`:229-246`）；store 卡死发另一条（`:248-259`）。

**服务端校验（3 条入口，都在写 peer meta 之前）**

| 入口 | 代码 |
| --- | --- |
| Login | `peerMeta.Certificates = s.verifiedCertificates(ctx, peerKey, loginReq.GetMeta().GetCertificateProofs())`（`server.go:705`） |
| Sync | 同上（`server.go:261`） |
| SyncMeta | 同上（`server.go:1268`） |

`verifiedCertificates`（`grpc/certposture.go:64-90`）：逐条 proof 验签，**单条失败只丢该条**（「用户库的坏 key 不该让设备丢掉机器证书」），成功则 `EncodeChainPEM` 存进 `peer.Meta.Certificates`。之后 posture 检查读这份 PEM（`posture/certificate.go:21`），components 路径另有 slim twin（`nmdata/posture_certificate.go:22-31`）。

---

## 2. 策略层

### 2.1 posture check 的类型与「失败动作」

6 种检查类型：`NBVersionCheck`、`OSVersionCheck`、`GeoLocationCheck`、`PeerNetworkRangeCheck`、`ProcessCheck`、`CertificateCheck`（`management/server/posture/checks.go:14-22`）。

- **只有 `ProcessCheck` 是客户端评估**（把它要看的文件路径放进 `Checks.Files` 下发）；**`CertificateCheck` 是服务端评估、客户端配合**（`server.go:1346`）。
- 检查挂在 **policy 的源侧**：`types.Policy.SourcePostureChecks`（`management/server/types/policy.go:53-54`）。
- **没有「失败动作」这个字段**。`CertificateCheck` 只有 `CACertificates`（+ `Validate` 拒绝空集/坏 PEM，`posture/certificate.go:24-33`）。`CheckActionAllow/Deny` 那两个常量属于 Geo/NetworkRange 的**匹配动作**，不是失败动作。

### 2.2 没有 proof 的 peer 会怎样

链路：evaluator 返回 false ⇒ 该 peer 被记进 `PostureFailedPeers[checkID]` / 从**源**集合剔除（`account_components.go:560-580`、`:199`、`:219`）⇒ `ValidatePostureChecksOnPeer` 后续一律 false（`networkmap_components.go:114-127`、`:388-390`）⇒ 它是源的规则不进它的 map；同时**别的 peer 的 map 也不会把它列为这些规则的合法源**（同一条过滤在对方的 map 里跑）。

结果：**以它为源的规则在双方 map 里都被剔除**（它主动访问这些资源不通；对端也不会把它当合法源），但登录、sync、其它不带该检查的 policy 全部照常，也不踢、不断线、不报错。官方对 iOS/Android 的表述（恒失败）与代码一致（见 §0.4）。

> 也就是说：**这不是「能不能连上」的问题，是「连上后能不能用被该策略保护的资源」的问题**——所以本仓不实现时不需要任何防御，只是能力缺失。

---

## 3. HarmonyOS 可行性

### 3.1 逐项结论

| # | 问题 | 结论 | 证据 |
| --- | --- | --- | --- |
| 1 | 壳层有无证书/密钥库能力 | **现在零**：`client/entry/src/main/ets` 里只有 `@ohos.security.cryptoFramework`（账号密钥派生 + AES-GCM + SHA256），无 `certManager`/`huks`/`asset`/`keystore` | `pages/Index.ets:4`、`login/NetBirdAccountCrypto.ets:6`；`docs/n3-shell-integration-notes.md:27`（「HarmonyOS asset/keystore 安全存储为后续增量」） |
| 2 | 沙箱里能否放 PEM 并读 | **能，且是已验证形态**：HAP 内 `rawfile/nb-public-roots.pem` 由 `resourceManager` 读出、作为 `device.ca_pem` 传给 core；VpnExtension 自己用 `fs.readTextSync` 读 filesDir 的多个文件；UIAbility 与 VpnExtension **共享 filesDir** | `vpnextensionability/NetBirdVpnExtensionAbility.ets:2786-2810`（`:2799` 是读 rawfile）、`:2718`/`:3813`（readTextSync）；`entryability/EntryAbility.ets:105` |
| 3 | `NB_CERT_STORE_DIR` 等价物 | 可行：`filesDir/netbird-cert-store/`（目录名由壳写进 device JSON、或 core 拼相对名）。**但**「native 侧直接按路径读」在本仓只有 host CLI 先例（`host_sockets.rs:1025`、`:1055-1062` 的 `ca_pem_file`），设备侧未实测 → **待核**；更稳的形态是壳读文件、把内容内联进 device JSON（照 `ca_pem` 的做法） | 同上；`docs/n3-shell-integration-notes.md:22-27`（凭据走 filesDir 明文，是本仓既有口径） |
| 4 | 能否用沙箱私钥做签名（Rust 侧依赖） | **能，零新依赖**：`ring 0.17.14` 已在 `Cargo.lock`（经 `rustls` 的 `ring` feature，`Cargo.toml:49`），且 ring 覆盖上游全部 4 种算法：`EcdsaKeyPair::from_pkcs8` + `ECDSA_P256_SHA256_ASN1_SIGNING`/`ECDSA_P384_SHA384_ASN1_SIGNING`（**输出就是 DER**，正合 management 的 `ecdsa.VerifyASN1`）、`RsaKeyPair::from_pkcs8`（`src/rsa/keypair.rs:98`）+ `RSA_PSS_SHA256`、`Ed25519KeyPair::from_pkcs8` | ring 源码核对：`src/ec/suite_b/ecdsa/signing.rs:106`、`:173`、`:488`、`:503`；`src/ec/curve25519/ed25519/signing.rs:81`；`src/rsa/padding.rs:22` |
| 5 | PEM 解析要不要新 crate | 不需要：`base64 0.22` 已是直接依赖（`Cargo.toml:45-46`），剥 armor + 取第一个 `CERTIFICATE` 块约 30 行。`pem 4.0.0`/`x509-parser 0.18.1` 只在 lock 里由 **dev-dependency** `rcgen` 引入（`Cargo.toml:84`），`--offline` 下源是否在位 **待核**（不引入也能做） | `Cargo.lock`（pem 4.0.0、x509-parser 0.18.1、rcgen 0.14.10、ring 0.17.14） |
| 6 | 设备「用户证书库」对三方应用是否可达 | **半开**：①CA 证书**可读**（`getAllUserTrustedCertificates`，需 `ohos.permission.ACCESS_CERT_MANAGER`，**normal/system_grant，安装即授予、不需要 ACL**）；②**私钥凭据不可枚举**——`getPrivateCertificates()` 只返回「**应用自己安装的**」凭据；用别人的凭据要 `isAuthorizedApp`/`init` 的「用户已授权」判定（错误码 17500005）并靠 `openAuthorizeDialog`（API 20+）拿 uri | [权限列表（ACCESS_CERT_MANAGER：normal/system_grant）](https://raw.githubusercontent.com/openharmony/docs/master/zh-cn/application-dev/security/AccessToken/permissions-for-all.md)、[certManager API](https://raw.githubusercontent.com/openharmony/docs/master/zh-cn/application-dev/reference/apis-device-certificate-kit/js-apis-certManager.md)（`getPrivateCertificates`、`getPublicCertificate`、`isAuthorizedApp`、`init`/17500005）、[对话框 API](https://raw.githubusercontent.com/openharmony/docs/master/zh-cn/application-dev/reference/apis-device-certificate-kit/js-apis-certManagerDialog.md)（`openAuthorizeDialog` 20+） |
| 7 | 「私钥进系统凭据」（可选路径） | 可行但有代价：`installPrivateCertificate(P12, 密码, alias)` → `init/update/finish` 签名，**密钥在 HUKS、不可导出**；但**只支持 RSA/ECC/SM2**（无 Ed25519），且签名发生在 **ArkTS** 侧，与同步的 Rust 核心之间要一个请求/应答桥 | [certManager 概述「约束与限制」](https://raw.githubusercontent.com/openharmony/docs/master/zh-cn/application-dev/security/DeviceCertificateKit/certManager-overview.md)、[应用证书凭据开发指导](https://raw.githubusercontent.com/openharmony/docs/master/zh-cn/application-dev/security/DeviceCertificateKit/certManager-private-credential-guidelines.md) |
| 8 | API 面够不够 | 够：`targetSdkVersion 26.0.0`（`client/build-profile.json5`），上面用到的 `18+/20+/22+` 接口都在；但**非 2in1 设备**上 `openInstallCertificateDialog` 对 `CA_CERT` 返回 29700004，手机侧「从存储导入凭据」的对话框能力 → **待核** | `client/build-profile.json5`；对话框 API 文档「设备行为差异」段 |

### 3.2 一句话

**沙箱 PEM + Rust/ring 签名这条路，在本仓是「照抄上游 `collect_other` 的文件存储形态」**，不碰任何平台权限、不需要 ArkTS 参与签名、不需要新 crate；**唯一真正受限的是「企业/用户系统证书库里的私钥」**——三方应用拿不到，只能（a）企业把带私钥的证书发到应用沙箱，或（b）应用自己把 P12 装进系统凭据并自己签，或（c）用户显式授权。

---

## 4. go/no-go

**结论：有条件可行（Conditional GO）**，条件见 §6。

- **可行**：机制本身是纯逻辑（HMAC nonce + 一次签名 + 送 DER 链），与平台无关；本仓 proto/prost 类型已在手；签名算法在 ring 里全覆盖；PEM 进沙箱是本仓已有形态（`ca_pem`/rawfile）。
- **代价**：私钥必须以某种形式到达设备（企业分发 / 用户导入 / MDM），而 HarmonyOS 对「三方应用使用系统凭据私钥」是限制的——这不是本仓能绕的，属产品决定。
- **不可行的部分（明确写死）**：让本仓像桌面 daemon 那样「自动发现设备上已有的用户证书私钥」——HarmonyOS 三方应用**做不到**（无枚举 API，且需用户授权）。
- **不做也完全成立**：不实现 = 与官方 iOS/Android 同档，只是启用该检查的账号下相关资源不可达；不需要任何代码防御。

---

## 5. 分步实现计划（路径 A：沙箱 PEM + Rust 签名）

| 步 | 改动点 | 验收 | 风险 | 工作量 |
| --- | --- | --- | --- | --- |
| **S1 收 challenge** | `sync.rs:139-167` 把 `resp.checks` 收进 `SyncUpdate`（现在整体丢弃）；`grpc.rs:245` 的 `LoginOutcome.response` 已含 `Checks`，只需提取；`connector.rs` 保存「当前 challenge（nonce + CAs）」 | 内嵌 tonic 测试服务器（`tests/management_grpc.rs` 现有形态）回一个带 `certificateChallenge` 的 Login/Sync，断言 challenge 被保存、nonce 长度 40、CA 原样 | 改动面小但要覆盖**推送 update** 路径（不只首帧） | 0.5–1d |
| **S2 证书存储 + 签名** | 新 `src/certproof.rs`：①store：列目录（≤1MiB、`.pem/.crt/.cer`）、取第一个 `CERTIFICATE` 为 leaf、私钥同文件或 `<name>.key`、校验 key↔leaf 匹配；②sign：`"netbird-posture-cert-v1"‖nonce‖wgPubKey`，按 key 类型选 alg，ring 签名；③chain：leaf 的 DER + 目录内其余证书 DER（management 用池子找路径，顺序无关，`chain.go:38-56`） | host 单测：`rcgen`（dev-dep 已在）造 CA/leaf + ring 造 key，签名后用 ring 反向验签；**Ed25519 做确定性 golden 向量**（同输入逐字节相等）；自写 PEM 解析对拍 `base64` | ①ring 的 PSS 默认盐长 = hash 长度，与 management `PSSSaltLengthAuto` 兼容（上游有同类单测）；②不预校验链 ⇒ 可能送出会被拒的 proof（只表现为该检查失败，不致命） | 1–1.5d |
| **S3 上送 proof** | `grpc.rs` 加 `sync_meta()` 包装（proto:47 已有 stub）；`PeerMeta` 保持身份 4 字段，改由 `SyncSession` 持 `proofs`（`Arc<RwLock<…>>`，`sync.rs:180/205/258-260` 每次 `connect()` 读最新）；触发点：拿到新 nonce / 证书目录变化；去重：链指纹不变且 nonce 仍在邻窗就不重发（对齐 `engine_certposture.go:105-113`、`:141-160`） | 单测：`SyncRequest.meta.certificate_proofs` 含 1 条且 `sigAlg` 正确；同 nonce 第二次不重复 `SyncMeta`；`SyncMeta` 失败**不改变** connector 状态（只记 status 事件） | 新增一条 management RPC（全仓当前零调用），失败路径必须不致命；nonce 4h 刷新，需要刷新循环否则 12h 后自动失效 | 1d |
| **S4 壳层投递** | `NetBirdVpnExtensionAbility.ets` 组 device JSON 时附 `cert_store_dir`（或内联 `cert_pem`/`key_pem`，仿 `:2796-2799`）；文件放 `filesDir/netbird-cert-store/`（EntryAbility 或 `hdc file send` 投递） | 设备 hilog 出现「候选证书数 / proof 条数 / sigAlg」的**脱敏**行（不打印证书或密钥） | 证书/密钥不得进日志（仓内既有红线：`docs/evidence-schema.md:137`） | 0.5d |
| **S5 设备闭环验收** | management 建一个 `CertificateCheck`（CA = 测试 CA）挂到某 policy 的源组；设备放入 leaf+key；观察该 peer 是否进入该 policy；移除文件后是否翻为失败 | dashboard/API 显示 posture 通过 → 资源可达；删文件 → 失败 | 需要**启用该检查的测试账号 + 一套 CA**，是本次唯一依赖外部环境的验收 | 1d |
| **S6（可选）系统凭据形态** | ArkTS 侧 `certManager` 签名桥（`installPrivateCertificate` 或 `openAuthorizeDialog` + `init/update/finish`）+ 挑战请求/应答通道（NAPI 同步，需仿仓内「answer 文件」形态）+ `ACCESS_CERT_MANAGER` 声明 + P12/授权 UX | 设备上密钥不可导出、签名可用；仅 RSA/ECC | ①无 Ed25519（若企业 CA 签的是 Ed25519 证书则此路不通）；②跨进程/异步桥是新架构面；③手机侧导入对话框能力待核 | +2–3d |

合计：**A 路径 ≈ 4–5 人日**（含 1 天设备验收）；**+S6 ≈ 6–8 人日**。

---

## 6. 需要用户拍板的点

1. **证书来源**（决定 S4/S6 走哪条，也决定安全等级）：
   - A：企业把「证书 PEM + 私钥」分发到应用沙箱（≈上游 Linux `NB_CERT_STORE_DIR`，最简单，**私钥明文落盘**）；
   - A'：企业分发 **P12 + 口令**，由应用 `installPrivateCertificate` 装进系统凭据，签名走 HUKS（密钥不可导出，**只支持 RSA/ECC**，需 S6）；
   - B：用户自己从系统证书库授权（`openAuthorizeDialog`，需用户交互 + API 20+，手机侧能力待核）；
   - C：不做（= 官方移动端同档，恒失败）。
   - **推荐 A 先行**（与上游形态 1:1，可验收、可回退），把 A'/B 记为增量。
2. **是否接受私钥明文落在 `filesDir`**：本仓 setup key/设备私钥当前就是明文本地（`docs/n3-shell-integration-notes.md:27`），若沿用该口径则 A 无需额外安全设计；若不接受，必须走 A'（S6）。
3. **发布口径**：是否要在文档/UI 里明确「启用证书姿态检查时，HarmonyOS 客户端（未做前）与该策略保护资源不通」。上游会发 `SystemEvent` 提示（`engine_certposture.go:229-246`），本仓要不要同样做事件。
4. **刷新与提示的完整度**：只做最小路径（登录/同步拿到 challenge → 签 → SyncMeta）还是连上游的「1min 轮询 + 5min 重试 + 卡死提示」一起搬（`engine_certposture.go:23-27`）。
5. **证书过期/轮换口径**：上游每次收集重新枚举、过期即失败（无本地过期逻辑）。本仓是否要额外做「快过期/已过期」的本地日志或 UI 提示。

---

## 7. 待核（本轮明确没核实）

1. **VpnExtension 进程里调用 `certManager` 的行为**（扩展能力能否用 DeviceCertificateKit）——未实测。
2. **手机（非 2in1）从存储导入私有凭据的对话框能力**（文档只说 PC/2in1 可正常调用，非 PC 上 `CA_CERT` 报 29700004；私有凭据是否同样受限未写清）。
2b. **`openAuthorizeDialog` 与 `init` 的授权关系**：文档只写「返回授权证书 uri」，未写清「一次对话框是否即授权该应用用该凭据签名」；B 路径的可用性取决于这一点。
3. **HUKS/certManager 的 ECDSA 签名输出格式**是 DER 还是定宽 r‖s（上游 Windows CNG 需要转换，见 `keystore.go:ecdsaSignatureASN1`；HarmonyOS 未核）。若是 r‖s，需要在壳侧转 DER，否则 management 验签必失败。
4. **native 侧直接读 filesDir 路径**在扩展进程里是否可读（本仓只有 host CLI 读任意路径的先例）。
5. **`pem`/`x509-parser` 的 offline 源是否在位**（若要走「预校验链 / 自动组装 issuer 链」才需要）。
6. **`NB_CERT_CHALLENGE_WINDOW` 的部署一致性**：若对方 management 改过该值（测试环境常见 30s～几分钟），本仓的去重/刷新节奏必须按「邻窗仍然有效」处理，不能假设 12h。
7. **上游 refresher 只续「它自己持有的 sync 流」**：本仓 sync 频繁重连时是否会导致 nonce 续期节奏错位（`certificate_challenge.go:50-58` 注释描述了「只续本实例的 peer」），未实测。

---

## 8. 复现命令（全部只读）

```sh
U=artifacts/upstream-eval-2026-11-30/netbird
# 机制
git -C $U show v0.84.0:shared/management/certposture/proof.go
git -C $U show v0.84.0:shared/management/certposture/challenge.go
git -C $U show v0.84.0:shared/management/certposture/chain.go
git -C $U ls-tree -r --name-only v0.84.0 -- shared/management/certposture client/internal/certproof
# 客户端各平台
for f in collect_other collect_js collect_windows collect_darwin store store_other collector; do
  git -C $U show v0.84.0:client/internal/certproof/$f.go | head -40; done
# 流转
git -C $U grep -n 'verifiedCertificates\|stampCertificateChallenges' v0.84.0 -- 'management/**/*.go'
git -C $U grep -n 'attachCertificateProofs\|sendMetaWithProofs' v0.84.0 -- client/internal
# 策略侧
git -C $U show v0.84.0:management/server/posture/certificate.go
git -C $U grep -n 'ValidatePostureChecksOnPeer\|PostureFailedPeers' v0.84.0 -- 'management/**/*.go'
# 移动端恒失败的代码依据（应输出 0 行）
git -C $U grep -n 'CertStore' v0.84.0 -- client/ios client/android
# 本仓
grep -rn -i 'certificateproof\|certposture\|posture' client/core/src
grep -n 'certificateProofs\|certificateChallenge\|message CertificateProof\|rpc  SyncMeta' client/core/proto/management.proto
grep -n 'CertificateProof' client/core/target/debug/build/*/out/management.rs
grep -n 'ring\|rcgen' client/core/Cargo.toml
grep -n 'readPackagedCaRootsPem\|ca_pem' client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets
git -C $U show v0.84.0:client/internal/engine_certposture.go
```
