# peer-auth 完整技术规格 → 本仓实现计划

- **上游**：netbird `v0.84.0`（tag 对象 → commit `29b71cc3f4541ea119721d489375cbd225b23296`），PR #8493 / #8745。
- **行号口径**：全部为 `git -C artifacts/upstream-eval-2026-11-30/netbird show v0.84.0:<path>` 的输出行号（tag 切在 release 分支，工作区行号不可用）。
- **本仓**：`/home/worker/work/base/netbird-harmonyos` HEAD `95615e2`（只读，未改任何受版本控制文件；本文件落在 `artifacts/`，`.gitignore:56 /artifacts/` 已忽略）。
- **机制一句话**：Management 用自己的 Ed25519 私钥给 peer 签一个**绑定 `wgPubKey`+`authPubKey` 的短时效 token**；peer 每次连 Signal（gRPC metadata）和 Relay（协议 v2 扩展区）都出示该 token 并附一个**用自己 auth 私钥签的 proof**；Signal/Relay 只持 Management 公钥即可离线校验，不再需要共享 HMAC secret。
- **默认全关**：management 不发 token、signal/relay 不要求 token，本仓现状（既不报 `authPubKey` 也不消费 `authToken`）在默认配置下**完全兼容**。风险只有运维开启 `--peer-auth-required` / `peerAuth.required`（上游称 flag day）。

---

## 0. 关键结论（先看这 6 条）

1. **二选一、永不同发**：只要 Management 能签发绑定 token，`relayCredentials` 就只返回 authToken、**不再生成 legacy relay token**（`management/internals/shared/grpc/peer_auth.go:34-47`）。因此「上报 `authPubKey`」与「消费 `authToken`」**必须同时落地**，只做前者会让中继整体不可用（本仓 `connector.rs:2468` 会判 token 不可用而放弃中继）。
2. **签发双重门槛**：management 配了 `peerAuth.signingKeyFile` **且** peer 记录里有非空 base64 `AuthPubKey`（`token_mgr.go:165-169`、`:395-411`）。
3. **Relay 协议 v2 的信封（token 长度前缀 + 扩展区）不是 v0.84.0 引入的**：`MaxHandshakeSize 212→8192` 与 `ProtocolV2` 信封在 **v0.82.0** 就在（`git show v0.82.0:shared/relay/messages/message.go` 含 `MarshalAuthEnvelope`）；v0.84.0 的新增是**扩展区里放 proof**、`CurrentProtocolVersion` 回落到 1、服务端按版本协商并回不同版本的 AuthResponse。本仓 `relay.rs:93` 的 `212` 是 **v0.81.4 时代的上限**，v2 信封最小 260 字节，必然超限。
4. **proof 有 5 分钟缓存**：客户端不是「每连接重签」而是「每次 RPC 取缓存，超过 5 分钟或时钟回拨才重签」（`shared/signal/client/auth.go:16-18`、`:58-64`）；Relay 侧每次拨号现签（`shared/relay/client/client.go:503`）。
5. **本仓 proto 是 v0.81.4 逐字副本**（`client/core/proto/README.md`），`PeerKeys` 无 field 3、`NetbirdConfig` 无 field 7（`proto/management.proto:190-196`、`:327-341`）→ protobuf 层面就读不到，**必须先抬 proto**，这是 L1 之外的前置。
6. **时间校验默认关**：`--peer-auth-check-time` 默认 `false`（`signal/cmd/run.go:398`、`relay/cmd/root.go:140`），关时 proof 只要 token 未过期就有效，对未对时的 HarmonyOS 设备友好；只有开启该 flag 的部署才受 10 分钟 skew 约束（`shared/peerauth/verifier.go:11-13`）。

---

## 1. Management 签发侧

### 1.1 服务端开关与默认值

| 项 | 值 | 证据 @v0.84.0 |
| --- | --- | --- |
| 配置键（combined） | `server.peerAuth.{signingKeyFile,hostnames,required,checkTime}` | `combined/cmd/config.go:95-104` |
| 默认 | 整块不配 = 全关；`signingKeyFile: ""` ⇒ `newPeerAuthIssuer` 返回 `nil,nil` ⇒ 回落 legacy | `token_mgr.go:395-398`；`combined/config.yaml.example:141-149`（"optional, off by default"） |
| standalone management | 仅经配置对象 `nbconfig.Config.PeerAuth.SigningKeyFile`（无独立 CLI flag；`config.PeerAuth` 结构体无 json tag） | `management/internals/server/config/config.go:43`、`:104-111`；全仓 `SigningKeyFile` 只出现在 combined 的 yaml 与 management 的 config 结构（`git grep -n SigningKeyFile v0.84.0`） |
| 一致性校验 | `peerAuth.required` 为 true 但 `signingKeyFile` 空 ⇒ 启动失败 | `combined/cmd/config.go:530-532` |
| 与 `authSecret` 互斥 | 本地 relay 场景：`authSecret` 与 `peerAuth.required` 只能有一个，且二者必居其一 | `combined/cmd/config.go:523-529` |
| 密钥文件格式 | PEM PKCS#8 Ed25519（`openssl genpkey -algorithm ed25519` 的输出即可）；类型不符/非 Ed25519/坏 PEM = 启动失败 | `shared/peerauth/keyfile.go:13-57`；单测 `keyfile_test.go:19-57` |
| 自动建钥 | combined 模式文件不存在时自动生成并写 PEM（单机唯一签发者）；standalone 需自行提供（多实例须共享同一把） | `combined/cmd/config.go:844-860` |
| 公钥如何到达验证方 | management 启动时把 `keyID + base64(pub)` 打进日志（`peer auth signing key id %d, public key %s`）；signal/relay 用 `--peer-auth-public-keys` 显式配 | `token_mgr.go:403-404`；`signal/cmd/run.go:395`；`relay/cmd/root.go:137` |

### 1.2 签发条件与互斥逻辑

- 登录：`LoginPeer{AuthPubKey: loginAuthPubKey(loginReq)}`（`management/internals/shared/grpc/server.go:762-772`）；`loginAuthPubKey` 读 `req.PeerKeys.AuthPubKey`，空或长度 ≠ 32 ⇒ 记 info 日志并归为空（该 peer 继续拿 legacy token）（`peer_auth.go:16-26`）。存库在 `applyPeerLoginChanges`（`management/server/peer.go:1401-1405`，key 变了才写；空值也会覆盖，即「撤回」）。
- 下发点两处：登录响应 `prepareLoginResponse`（`server.go:887-906`）与首个 Sync `sendInitialSync`（`server.go:983`）；两者都走 `relayCredentials`（`peer_auth.go:34-47`）:
  - 有 authToken ⇒ 返回 `(nil, authToken)` —— **relay token 两字段为空**（`peer_auth.go:39-41`）；
  - 无 authToken 且配置了 relay 地址 ⇒ 返回 legacy relay token（`peer_auth.go:42-46`）。
- `GenerateAuthToken` 的 nil 条件：`m.peerAuth == nil || keys.AuthPubKey == ""`（`token_mgr.go:165-169`）。
- token 落到 `NetbirdConfig.authToken`（proto field 7），且**在 integrations 扩展之后写**，避免被扩展覆盖（`token_mgr.go:432-438`；调用点 `:281`、`:332`、`:361`；`server.go:905`）。proto 注释原文："authToken, when set, replaces the Relay token fields"（`shared/management/proto/management.proto:347-349`）。
- TTL：`relayCfg.CredentialsTTL`，未配或 ≤0 ⇒ `defaultDuration = 12h`（`token_mgr.go:27`、`:406-410`）。
- 刷新：无 relay 配置时，management 每 `ttl/4*3` 主动 push 新 authToken（`token_mgr.go:211-224`、`:259-272`）；有 relay 配置时随 relay token 刷新一起走（`:317-332`、`:341-362`）。

### 1.3 token 载荷与签名（字节级）

`shared/peerauth/token.go:20-30`、`:88-98`、`:155-189`：

```
wire (固定 141 字节):
  [0]        algo      u8   = 2 (AlgoEd25519；1 是 legacy HMAC，永不接受)
  [1..65]    signature u8[64]  ed25519_sign(mgmtPriv, msg)
  [65..69]   keyID     u32be  = sha256(mgmtPub)[0..4]
  [69..77]   expiry    u64be  unix 秒
  [77..109]  wgPub     u8[32]
  [109..141] authPub   u8[32]

payload   = keyID(4) || expiry(8) || wgPub(32) || authPub(32)        // 76 B
msg       = "netbird-peer-auth-token-v1"(26B) || 0x02 || payload      // 103 B
```

- 算法常量 `AlgoEd25519 Algo = 2`（`:20`）；`payloadSize`/`tokenSize` 见 `:25-29`；`Ed25519KeyID` = sha256 前 4 字节大端（`:66-69`）。
- 校验顺序（服务端）：`keys.Validate()` → algo == 2 → 长度严格 == 141 → 由 keyID 取公钥（未知 ⇒ `ErrUnknownKeyID`）→ 签名 → `now < expiry`（`token.go:124-153`）。legacy HMAC token 因 algo=1 被 `ErrAlgoNotAccepted` 拒绝（单测 `peerauth_test.go:335-352`）。
- **客户端视角：token 是不透明字节**，不需要解析或验签，只需要 (a) 原样出示，(b) 在 proof 里对它签名字节。

---

## 2. Signal：客户端证明 + 服务端校验 + 开关

### 2.1 4 个 metadata（名字与取值）

`shared/peerauth/wire.go:12-18`、`:76-84`：

| metadata key | 值 | 编码 |
| --- | --- | --- |
| `x-netbird-auth-token-bin` | token 原始字节（141B） | `-bin` ⇒ gRPC 层做 base64，应用给 bytes |
| `x-netbird-auth-ts` | proof 时间戳，**十进制 unix 秒**（`strconv.FormatInt(ts.Unix(),10)`） | ASCII |
| `x-netbird-auth-host` | 规范化 hostname（A-label、小写、无尾点） | ASCII |
| `x-netbird-auth-sig-bin` | Ed25519 签名原始 64 字节 | `-bin` |

无 authToken 时**四个都不发**（`auth.go:48-52` 返回 nil），服务端视为 legacy。

### 2.2 proof 的构造（签哪些字节）

`shared/peerauth/proof.go:42-56`、`:132-146`：

```
msg = "netbird-peer-auth-proof-v1"(26B)
    || service(u8: Relay=1, Signal=2)          // 防跨服务重放
    || u16be(len(token)) || token
    || u64be(proof.Timestamp.Unix())
    || u8(len(hostname)) || hostname           // 长度单字节 ⇒ ≤255
signature = ed25519_sign(peerAuthPriv, msg)    // 64 B
```

- 时间戳归一：`time.Unix(now.Unix(), 0)`——**秒级、丢弃纳秒**（`proof.go:50`）。
- hostname 规范化（双方必须同算法）：先 `TrimSpace` → `ToLower` → 去尾点；含 `/[]` 或空 ⇒ 错；IP 用 `netip.ParseAddr().Unmap()` 规范形（`::ffff:10.0.0.1` → `10.0.0.1`，IPv6 压缩）；域名走 punycode A-label；总长 ≤255（`proof.go:86-107`）。**带端口的条目永远不会匹配**，`ValidateHostnames` 会拒绝（`:111-121`）。
- **无 nonce**：proof 无随机数，重放窗口靠「时间戳 ±skew（默认 10 分钟）+ token 过期 + 服务端 proof 缓存」控制。
- Signal 的 hostname 取自 signal 地址的 host 部分（scheme/port 剥离）：`signalHostname`（`shared/signal/client/auth.go:68-79`）。

### 2.3 5 分钟重签的触发

- 常量 `proofRefreshInterval = 5 * time.Minute`（`auth.go:16-18`），远小于 `DefaultSkew=10min`。
- 缓存判定（`auth.go:58-64`）：`signature == nil`（首次）**或** `age < 0`（时钟回拨）**或** `age >= 5min` ⇒ 重签，否则复用。
- 调用点：每次 `ConnectStream` 前（`shared/signal/client/grpc.go:369-385`）和每次 `Send` 前（`:582-591`）都调 `metadataPairs(time.Now())`。
- token 变更：`UpdateAuthToken` 仅在「token 出现/撤回」时返回 true 并**主动断流重连**（`grpc.go:195-211`）；Management 每个 config update 都重发同一 token，内容相同则不动（`auth.go:31-45`）。理由：Signal 在注册时记录 peer 是否已认证，legacy 注册与已认证注册的后续语义不同（`grpc.go:195-199` 注释）。
- 有 authToken 但无 authKey ⇒ 明确报错 `auth token without auth key`（`auth.go:54-56`）。

### 2.4 服务端校验步骤与失败码

`signal/server/peer_auth.go`：

1. `FromMetadata` 提取四值：全空 ⇒ `ErrMissingCredentials`（legacy）；部分缺失或 ts 非整数 ⇒ `ErrMalformedCredentials`（**必须拒绝**，不能当 legacy）（`verifier.go:44-57`；单测 `peerauth_test.go:277-293`）。
2. `authenticate`（`peer_auth.go:103-126`）：`missing && !required` ⇒ `(false, nil)` 放行 legacy；`missing && required` ⇒ `errPeerAuthRequired`；其它 error ⇒ 拒绝。
3. proof 缓存命中（peerKey + credentialsDigest + 未过期）⇒ 直接通过（`:118-121`；digest 覆盖 token/host/sig/ts，`:146-156`）；缓存到期时间取 `min(token.Expiry, proof.ts + skew)`（`:136-140`）。
4. `Verify`（`verifier.go:31-40`）：token 验签+过期 → proof 时间（若开启）→ hostname 规范化一致性 → hostname 白名单（配了才查）→ proof 验签。
5. **peer 身份绑定**：`t.WGPub.String() != peerKey` ⇒ `errPeerIDMismatch`（`:128-135`）——token 不能被别的 peer 借用。
6. 失败码：普通拒绝 `codes.Unauthenticated`（`:226`）；**legacy 呼叫冒用已认证 peer 的 ID ⇒ `codes.PermissionDenied`**（`legacyTakeoverError`，`:229-234`）。日志节流：hostname 不匹配/时钟漂移每分钟一次 info（`:212-227`）。
7. 调用点：`Send`（`signal/server/signal.go:137-146`）与 `RegisterPeer`（`:222-235`，注册时把 `p.Authenticated` 记到 registry；registry 里已存在已认证同名 peer ⇒ `PermissionDenied`）。

### 2.5 `--peer-auth-required` 行为

`signal/cmd/run.go:392-398`（flag 定义）、`:233-243`（`peerAuthConfig`）、`:131-135`（构造 server）：

- `--peer-auth-public-keys`（StringSlice，base64 Ed25519，可列两把做轮换）：未配 ⇒ 验证器 `nil` ⇒ **凭据被忽略**，所有 peer 当 legacy（`peer_auth.go:57-63`）。
- `--peer-auth-hostnames`：配了才校验 proof hostname 是否在白名单。
- `--peer-auth-required`（默认 **false**）：为 true 时无凭据的 peer 直接 `Unauthenticated`；无 key 又 required ⇒ 启动失败 `peer auth required without keys`（`peer_auth.go:58-62`）。
- `--peer-auth-check-time`（默认 **false**）：开启才启用 10 分钟时间戳窗口。
- 注意：**配了 public-keys 但没开 required** 时，出示凭据的 peer 仍会被严格校验（出示即受检），不出示的照常放行。

---

## 3. Relay 协议 v2

### 3.1 客户端握手消息（v1 vs v2）

`shared/relay/messages/message.go`：

```
v1 Auth（212 上限，向后兼容逐字节不变）:
  [0] ver=1  [1] type=6(0x06)  [2..6] magic 21 12 A4 42
  [6..42] peerID(36B = "sha-" + sha256(peerWGpub字符串))
  [42..]  token = [algo][sig][payload]   // legacy HMAC: algo=1, sig=32B, payload=十进制过期秒

v2 Auth（authEnvelopeMinVersion=2，:25-27；:341-366）:
  [0] ver=2  [1] type=6
  [2..6]   magic
  [6..42]  peerID(36B)
  [42..44] tokenLen u16be（**必须 >0**，:348-350、:527-529）
  [44..44+n] token（bound token = 141B）
  [44+n..]  扩展区 ext（TLV，可多条目，未知类型跳过）
总长 ≤ MaxHandshakeSize = 8192（:15、:353-355）

v2 AuthResponse（:160-181）:
  [0] ver  [1] type=7  [2..4] addrLen u16be  [4..4+len] addr  [..] ext
总长 ≤ MaxHandshakeRespSize = 8192
v1 AuthResponse: [0]ver [1]type [2..] addr（无长度前缀）
```

### 3.2 扩展区布局（proof 的 TLV，字节级）

`shared/peerauth/wire.go:20-45`、`:47-74`：

```
每条目： type u8 || length u16be || value[length]
  type = 1 (extTypeProof) 且 value =
      ts   u64be（unix 秒，8B）
      sig  u8[64]（Ed25519 签名，与 Signal 同一个 proof 消息，service=1）
      host u8[]（规范化 hostname，长度单字节隐含在条目长度里）
未知 type 的条目必须跳过（前向兼容，单测 peerauth_test.go:58-59）
ext 为空/无 proof 条目 ⇒ ErrNoProof ⇒ 服务端按 legacy 处理
ext 存在但格式坏 ⇒ ErrMalformedExtension ⇒ 服务端必须拒绝（不能当 legacy，:73 注释、单测 :252-263）
```

bound token 的 v2 Auth 最小长度 = 2 + 4 + 36 + 2 + 141 + (3+8+64+0) = **260 字节**；hostname 每多 1 字节 +1（上限 255）⇒ 最大 515。**本仓 `relay.rs:93` 的 212 装不下**。

### 3.3 authToken 如何替代 HMAC/AuthSecret

- 客户端持有 token 的 store 同时承载两种形态（`shared/relay/auth/hmac/store.go:17-60`）：`UpdateAuthToken([]byte)` 存绑定 token 并置 `authToken=true`；`Credentials()` 返回 `(token, isAuthToken)`；空 authToken 被拒且不清空旧值；legacy token 会覆盖并清除 authToken 标志。
- 客户端组帧（`shared/relay/client/client.go:487-513`）：`isAuthToken == false` ⇒ `MarshalAuthMsg`（v1，advertised=1）；`true` ⇒ 用 authKey 对 `(token, ServiceRelay, url.Hostname(), now)` 现签 proof → `MarshalRelayExtension` → `MarshalAuthEnvelope(ProtocolV2, …)`，advertised=2。**authToken 与 authKey 缺一即失败**（`:495-497`）。
- 服务端不再需要 `--auth-secret`：验证器只持 Management 公钥；`--auth-secret` 与 `--peer-auth-required` 互斥且二者必须有一个（`relay/cmd/root.go:69-73`；`relay/server/relay.go:77-79` 允许 `AuthValidator == nil` 当 required）。

### 3.4 8192 上限在哪

| 常量 | 值 | 用途 | 证据 |
| --- | --- | --- | --- |
| `MaxHandshakeSize` | 8192 | **首帧 Auth 的读缓冲与编码上限** | `message.go:15`；服务端 `handshake.go:80-81` `buf := make([]byte, MaxHandshakeSize)`；编码 `message.go:353` |
| `MaxHandshakeRespSize` | 8192 | AuthResponse 上限 | `message.go:16`、`:153`、`:170` |
| `MaxMessageSize` | 8820 | 运行期帧上限 | `message.go:17` |

v0.82.0 起 `MaxHandshakeSize` 就是 8192（v0.81.4 是 212）：`git show v0.81.4:shared/relay/messages/message.go` = 212、`v0.82.0` = 8192。

### 3.5 v1/v2 协商

- 客户端：有绑定 token 才广告 2，否则广告 1（`message.go:19-23` 注释；`client.go:489-513` 返回值即 advertised）。
- 服务端：`SelectVersion(advertised, supported=2) = min(...)`（`message.go:231-237`），按选中版本回 AuthResponse（`handshake.go:53-77` 预生成每版本响应、`:113-124` 发送）；连接后续所有帧 stamp 选中版本（`relay/server/peer.go` 使用 `h.selectedVersion`，`relay.go:208`）。
- 客户端必须校验：AuthResponse 的版本 ≤ 自己广告的版本（`ValidateSelectedVersion`，`message.go:251-262`；调用 `client.go:463-466`），此后只接受选中版本（`ValidateConnectionVersion`，`:264-274`）。
- 服务端转发时把 Transport 帧的版本号改写成目标连接的版本（`UpdateTransportMsg`，`:485-495`），所以跨代 peer 互通。

### 3.6 服务端校验与 errPeerAuthRequired

`relay/server/handshake.go`：

1. 读首帧（10s 超时，`handshake.go:16-17`；`relay.go:172`）；`ReadVersion` → `DetermineClientMessageType` 必须 `MsgTypeAuth`（`:88-100`）。
2. `UnmarshalAuthMsg` 按版本解 peerID+token（`:126-134`；`message.go:368-395`）。
3. `UnmarshalAuthExtension` 取扩展区（`:131-134`；`message.go:504-519`）。
4. `peerauth.UnmarshalRelayExtension`：`ErrNoProof` ⇒ 走 legacy（`:138-139`）；其它错 ⇒ `errInvalidCredentials` 拒绝（`:140-141`）。
5. **无 proof 但有 verifier 未配置** ⇒ `errPeerAuthNotConfigured`（"set --peer-auth-public-keys"，`:144-146`）。
6. `verifyBoundToken`：`Verify(token, proof, now)` + **`messages.HashID(t.WGPub.String()) == peerID`**（`:166-176`）——peerID 必须就是 token 绑定 WG 公钥的 sha256 前缀形。
7. legacy 路径 `validateLegacy`：`required` ⇒ `errPeerAuthRequired`；否则 HMAC validator（`:154-162`）。
8. 失败表现：**不写任何响应，直接关连接**（`relay.go:182-189`）；已认证 peer 被 legacy 连接顶替也在关连接之列（`takesOverAuthenticatedPeer`，`relay.go:191-197`）。客户端侧看到的是握手后 EOF/超时，不是状态码。

开关：`relay/cmd/root.go:129-140`（四个 flag：`--auth-secret/-s`、`--peer-auth-public-keys`、`--peer-auth-hostnames`、`--peer-auth-required`、`--peer-auth-check-time`）、`:350-361`（`peerAuthTokenKeys`）、`:203-218`（装配 `server.PeerAuthConfig`）；`relay/server/relay.go:63-81` 校验「validator 为空时必须 required」。

---

## 4. 本仓触点清单

> 路径前缀 `client/core/`。行号为本仓 HEAD `95615e2`。

| # | 触点 | 现状 | 需要做什么 |
| --- | --- | --- | --- |
| C1 | `proto/management.proto:190-196` `PeerKeys` | 只有 ssh/wg，无 field 3（v0.81.4 逐字副本，见 `proto/README.md`） | 抬到 v0.84.0 逐字副本（`PeerKeys.authPubKey=3`、`NetbirdConfig.authToken=7`） |
| C2 | `proto/management.proto:327-341` `NetbirdConfig` | field 1-6，无 `authToken=7` | 同上 |
| C3 | `src/grpc.rs:649-652` `build_login_request` | `PeerKeys{ssh_pub_key, wg_pub_key}` | 加 `auth_pub_key: Vec<u8>`（原始 32B，非 base64） |
| C4 | `src/network_map.rs:209-220` `NetbirdServers` / `:234-242` `RelayServers` / `:421-440` `from_proto` | 只认 `tokenPayload`/`tokenSignature`（`:239-241`、`:436-437`） | 加 `auth_token: Vec<u8>`；`relay` 与 `auth_token` 二者取一的关系显式化 |
| C5 | `src/connector.rs:2460-2500` `relay_apply`（`AuthToken::from_management` 在 `:2468`，另一处 `:2650`） | 只从两字段构造 legacy `AuthToken`；失败即「relay not updated」 | 加 `authToken` 分支：出现即切绑定 token 通道；**同 URL 集只刷 token、不重连（协议无带内重认证）** |
| C6 | `src/signal.rs:519-530` `register` metadata | 只插 `x-wiretrustee-peer-id`（`:530`）；`send` (`:658-669`) 完全无 metadata | 4 个 metadata 注入两处；`-bin` 键要用 tonic 的 Binary metadata（`MetadataValue::from_bytes`） |
| C7 | `src/relay.rs:75` `PROTOCOL_VERSION=1`、`:93` `MAX_HANDSHAKE_SIZE=212`、`:113-118` `AUTH_TOKEN_MAX_LEN`(=137)、`:398-456` encode、`:458-520+` decode（硬要求 `buf[0]==1`，`:462`） | 全链路固定 v1、单版本 | 版本参数化（advertised/selected）；v2 Auth/AuthResponse 编解码；上限 212→8192；新增 bound-token 类型（algo 2，不能复用 `AuthToken`） |
| C8 | `src/relay_client.rs:2122-2140` 组 Auth 帧、`:1820-1846` token 门闸 | 只发 v1 `Frame::Auth{peer_id, token}`；门闸按 `TokenValidity` 判过期 | 按 token 形态选 v1/v2；v2 现签 proof（每次拨号）；AuthResponse 版本校验 |
| C9 | `src/credential.rs:82-90` trait、`:111` 仅 `InMemoryCredentialStore`（模块头明写「NO security guarantees」） | WG 私钥来自 JSON 配置（`src/config.rs:78` `private_key`），由 ArkTS 侧持有；**无任何持久化实现** | Ed25519 身份私钥的持久化落点（见 §5） |
| C10 | `Cargo.toml`（无 ed25519 直接依赖）；`Cargo.lock:1637-1639` `ring 0.17.14` 已在锁内（经 rustls/boringtun 传递） | 无签名能力 | 加 `ring = "0.17"` 直接依赖（版本已在锁内，离线可用；`ring::signature::Ed25519KeyPair` 生成/签名、`SystemRandom` 取随机） |
| C11 | `src/grpc.rs:275-279` `map_grpc_status` | `Unauthenticated`/`PermissionDenied` → `ManagementError::Auth` | flag day 下把 Auth 失败翻译成「服务端要求对端认证」的可诊断文案（诊断项，非主线） |

---

## 5. 客户端开关设计

**建议**：`ClientConfig` 增加布尔开关（JSON 键 `peer_auth_enabled`，默认 **false**），语义严格二态，**不做灰度中间态**：

- **关（默认）**：不上报 `authPubKey`；不发送 4 个 metadata；relay 只走 v1 legacy；`authToken` 若意外出现（历史脏数据）→ **明确日志 + 放弃中继**，不尝试消费。等价于今天的行为。
- **开**：首次登录前确保有持久 Ed25519 身份密钥 → 登录上报 `authPubKey` → 从 Login/Sync 的 `NetbirdConfig.authToken` 取 token → Signal 4 metadata + proof（5 分钟缓存）→ Relay v2 信封 + proof（每次拨号现签）。

**开启的前置条件（必须写进 UI/文档）**：

1. Management **v0.84.0+** 且已配 `peerAuth.signingKeyFile`（否则签不出 token，开关开了也没 token，relay 会因「authToken 缺席且无 relay token」退化——需在代码里显式区分「开关开但服务端没开」这一状态并记录日志）。
2. 每个 Signal/Relay 都已用 `--peer-auth-public-keys` 配好该 Management 的公钥（否则 relay 会 `errPeerAuthNotConfigured` 拒连、signal 会忽略/或 required 下拒绝）。
3. 若服务端开了 `--peer-auth-hostnames`，客户端拨号用的 host 必须在白名单内（IP 形态也要一致规范化）。
4. 若服务端开了 `--peer-auth-check-time`，设备时钟需在 ±10 分钟内（HarmonyOS 设备建议保持默认关闭）。
5. 一旦服务端开 `--peer-auth-required`，**关闭本开关 = 同时失去 signal 与 relay**，因此开关关闭时不应被当作「兼容旧服务端」的长期选项，只作为回退手段。

**回退路径**：关开关（不再上报 `authPubKey`）→ 重新 Login（Management 会用空 `AuthPubKey` 覆盖，`peer.go:1401-1405`）→ 服务端恢复下发 legacy relay token。前提是服务端仍保留 `--auth-secret`（未到 flag day）。

---

## 6. 分步实现计划

> 每步一个可验收增量；L0 是前置（否则 `auth_pub_key` 字段在 prost 层就不存在）。
> 验收命令统一风格：`cd client/core && cargo test --offline --locked`（本仓离线/锁定构建约定，见 `Cargo.toml` 头注释）。

### L0 — proto 抬到 v0.84.0 逐字副本（工作量 **S/M**）

- 改动：`proto/management.proto` 换成 v0.84.0 逐字副本（sha256 记录进 `proto/README.md`；`signalexchange.proto` v0.83.2..v0.84.0 **逐字节未变**，无需动）；修 `proto/README.md` 的来源/tag/commit；prost 结构体字面量补齐（`PeerKeys`、`NetbirdConfig` 构造处与测试夹具）。
- 验收：`cargo test --offline --locked` 全绿；新增断言 `PeerKeys::default().auth_pub_key.is_empty()`、`NetbirdConfig{..}.auth_token` 存在；`sha256sum` 与上游 v0.84.0 一致（README 的对账命令）。
- 风险：v0.84.0 proto 同时带入 `sysHardwareUUID`/`serverVNCAllowed`/`vncAuth`/`login_expired`/`session_*` 等字段（`review-glm.md:212`）→ 只影响结构体字面量，wire 上 prost 忽略未知字段；不新增 capability 上报（保持空 capabilities / version 0 不变量）。
- **注意**：本步不改任何行为，`authPubKey` 仍不发送。

### L1 — Ed25519 身份密钥生成与持久化（工作量 **M**）

- 改动：`src/peer_auth.rs`（新）：`PeerAuthKey`（32B 私钥种子 / PKCS#8 或 raw）、`generate()`（ring `Ed25519KeyPair::generate_pkcs8(&SystemRandom)`）、`sign(msg) -> [u8;64]`、`public_key() -> [u8;32]`；持久化经 `CredentialStore` trait 扩展（`store_peer_auth_key`/`load_peer_auth_key`）或配置注入（见风险）；`Cargo.toml` 加 `ring = "0.17"`。
- 验收：单测「生成→存→读→同公钥」「坏长度/坏 PEM 拒绝」「签名能用 ring verify 自验」「开关关时不生成密钥」；`cargo test --offline --locked`。
- 风险：**本仓没有真实持久化实现**（`credential.rs` 只有 `InMemoryCredentialStore`，模块头明写不提供安全保证）→ 需在「ArkTS 侧安全存储（HUKS/asset store）」与「配置 JSON 注入（与 `private_key` 同路径）」之间选一个；推荐后者作为最小可用路径（与现有 `private_key` 一致，由 ArkTS 持久化），并在文档写明密钥是敏感材料。工作量为 M 而非 S 主要来自这个决策 + 离线构建验证。

### L2 — 登录上报 `authPubKey` + 解码/分发 `authToken`（工作量 **S/M**）

- 改动：`grpc.rs:649-652` 填 `auth_pub_key`（32B 原始字节，**不是 base64**——management 侧做 base64，`peer_auth.go:25`）；`LoginParams`/`PeerKeys` 类型扩字段；`network_map.rs` 加 `auth_token: Vec<u8>` 并从 `NetbirdConfig.auth_token` 解码；`connector.rs` 把 token 分发到 signal 与 relay 两路（替换/并列于 `relay_apply` 的两字段路径）；**开关关闭时两条路径都不动**。
- 验收：单测「开关开 → LoginRequest 带 32B authPubKey；关 → 不带」；「NetbirdConfig 只带 authToken 不带 relay 两字段 → 解析出 auth_token 且 relay token 为空，不再报 unusable 而走绑定路径」；「authToken 与 relay token 同时出现 → 取 authToken（上游永不双发，防御性定义）」。
- 风险：**不可半做**（§0 第 1 条）：只做 L2 不做 L3/L4 = flag day 提前自伤。因此 L2 的合并前置是 L3、L4 至少能在「有 token 但未启用注入」时保持可诊断且不拨号。

### L3 — Signal metadata/proof/重签/断流重连（工作量 **M**）

- 改动：`signal.rs` 加 `SignalAuth`（token + 私钥 + hostname，来自 `netbird_config.signal`，规范化规则与 `proof.go:86-107` 一致）；`register()`（`:519-530`）与 `send()`（`:658-669`）注入 4 个 metadata；proof 缓存 5 分钟（`age<0 || >=5min` 重签）；token 出现/撤回 → 重注册 stream（对齐 `grpc.go:195-211`）；hostname 用 `derive_signal_endpoint`（`connector.rs:5842`）解析出的 host（剥离端口/尾点）。
- 验收：单测固定向量（已知私钥 + 固定 token + 固定 ts + 固定 host → 断言签名字节与独立实现一致，`hex` 金标）；单测「5 分钟内复用 proof 的 ts」「时钟回拨重签」；集成测试用 tonic mock signal 服务端校验 metadata（见 §7）；`Unauthenticated` 时日志含「服务端要求对端认证」。
- 风险：tonic 的 `-bin` metadata 必须用 Binary key/value（否则运行期 panic 或发送失败）；hostname 规范化不一致是最常见的「服务端全拒」原因（上游为此专门做了 punycode/IP 规范化单测 `peerauth_test.go:149-190`）。

### L4 — Relay v2 信封与协商（工作量 **L**）

- 改动：`relay.rs` 版本参数化（`PROTOCOL_VERSION` → `ProtocolV1=1`/`ProtocolV2=2`，advertised 由 token 形态决定）；新增 bound token 类型（algo=2，141B 不透明 blob，**不复用** `AuthToken` 的 algo==1 校验 `relay.rs:291`）；`Auth`/`AuthResponse` v2 编解码（含 tokenLen 前缀、扩展区 TLV）；`MAX_HANDSHAKE_SIZE` 212→8192、`AUTH_TOKEN_MAX_LEN` 语义重定义（v2 不再按 137 裁）；decode 版本检查从「必须 ==1」改为「== 本连接选中版本」；`relay_client.rs` 组帧时按 token 形态现签 proof（`SignProof(service=Relay, host=url.host)`）；AuthResponse 版本 ≤ advertised 校验；`connector.rs` 同 URL 刷新 token 时**不重连**、URL 变化才重建。
- 验收：金标字节测试（固定 key/token/ts/host → 完整 v2 Auth 帧 hex，含 tokenLen 与 TLV 偏移）；decode/encode 往返；**v1 全部既有测试逐字节不变**（回归门槛）；超限测试（v2 帧 260B 通过、8193B 拒绝）；协商测试（广告 1 收 v1 响应 / 广告 2 收 v2 响应 / 响应版本 > advertised ⇒ 拒绝）。
- 风险：**最大的一步**。`relay.rs` 是全仓最「金标化」的模块（大量逐字节断言、`spec §2.x` 注释），版本参数化会牵动 encode/decode/wire_len/上限/错误类型；v2 扩展区与 8192 上限又改变了「哪些长度是非法的」；同时 `relay_client.rs` 的状态机（token 门闸/重连/重试）要保证「有 authToken 时不拨 v1」。

### L5 — 端到端与开关收敛（工作量 **M**）

- 改动：`config.rs` 加开关（默认关）与其校验；`connector.rs` 串起「开关 → 密钥 → 登录 → token → signal/relay」；诊断文案；`docs/` 部署说明（含「不要单方面开 required」）。
- 验收：mock 端到端（§7）覆盖四种组合：①开关关 + 服务端 legacy ⇒ 全通；②开关开 + 服务端关 ⇒ 不报错、走 legacy（并明确日志）；③开关开 + 服务端 optional ⇒ signal/relay 都走绑定 token；④开关关 + 服务端 required ⇒ 失败可诊断（Auth 失败 + 「需要 peer auth」文案）。外加 token 刷新（3/4 TTL push）与撤回（token 消失 → 回 legacy 且 signal 重连）两条。
- 风险：开关与「服务端是否真的开了」的组合爆炸；建议用一张真值表测试锁定，并把「token 出现/消失」当作状态转移而不是配置读取。

**计划步骤数：6 步（L0 前置 + L1–L5）**；工作量：L0 S/M、L1 M、L2 S/M、L3 M、L4 L、L5 M。

---

## 7. 互通验证策略（本机无 Go、无 docker）

先确认事实：本机没有 Go 工具链，也没有 docker（因此既不能 `go run signal/ relay/` 做真夹具，也不能拉 `netbirdio/signal`、`netbirdio/relay` 镜像）。

### 7.1 主路径：Rust 复刻服务端校验逻辑做端到端（推荐，可进 CI）

在本仓 `client/core` 内（dev-dependencies，不进产品 cdylib）写两个 mock：

1. **mock signal**（tonic 服务端，依赖已在锁内 `tonic 0.14` + `tokio` + `rcgen` 已用于 dev）：
   - 实现 `ConnectStream` + `Send`，从 request metadata 取 4 个值，按 §2.4 的**同样步骤**校验（`ring` 验签 + 时间戳 + hostname 规范化 + peerID 绑定），`required`/`check_time` 可配；
   - 断言矩阵：无 metadata + 非 required ⇒ 放行（legacy）；required ⇒ `Unauthenticated`；token 过期 ⇒ `Unauthenticated`；hostname 不匹配 ⇒ `Unauthenticated`；ts 偏差 2×skew + check_time ⇒ `Unauthenticated`；已认证 peer 的 legacy Send ⇒ `PermissionDenied`。
2. **mock relay**（tokio TCP 服务端，或用现有 `src/relay_testserver.rs` 扩展）：
   - 读首帧 → `ReadVersion` → 按版本解 Auth（v1：直接 HMAC 长度检查；v2：tokenLen + token + TLV 扩展区）→ 用 `ring` 验 proof → 校验 `HashID(wgPub)` == peerID → 回对应版本的 AuthResponse → 关连接或进数据面；
   - 断言矩阵：v2 帧 260B/带 host 通过；`tokenLen=0` 拒绝；扩展区截断拒绝；未知 TLV 跳过；8193B 拒绝；v1 帧逐字节不变。
3. **金标字节测试**：用固定 Ed25519 种子在 Rust 里生成 token/proof（token 由测试自己用同一算法签，**不依赖 management**），与手算 hex 逐字节比对 —— 这能在无 Go 的情况下锁死「字节级正确」，但不能证明「与 Go 实现互通」（见 7.3）。

### 7.2 交叉验证：用上游 Go 单测的固定向量当 oracle

上游单测里已有可直接搬的事实源（只读 `git show`，不执行 Go）：

- token 布局：`shared/peerauth/token.go:20-30` 的尺寸常量 + `peerauth_test.go:93-99` 的 tamper 偏移（`1+ed25519.SignatureSize+3` = keyID 第 3 字节）；
- 拒绝矩阵：`peerauth_test.go:101-126`（过期/换钥/改 algo/截断/漂移/hostname/跨服务重放）——本仓 Rust 单测应逐条对齐同名用例；
- 扩展区畸变：`peerauth_test.go:252-263`、`handshake_test.go:22-23`（`authTokenLenOffset = 2+4+36`）；
- 规范化：`peerauth_test.go:149-190`（punycode、IPv6 压缩、v4-mapped、带空格）。
把这些用例名/期望错误一一映射成 Rust 测试名，是「无 Go 情况下最接近互通」的验证强度。

### 7.3 自建真实 signal/relay `--peer-auth-required` 夹具所需条件（暂不可执行的清单）

要跑真正上游服务端，需要下列**全部**条件（当前环境缺 1、2）：

1. Go 工具链（上游 go.mod 要求的最低版本见 `go.mod`），并且能联网拉模块（或用 vendor/离线模块缓存）；
2. 或者预构建二进制：`netbird-signal`、`netbird-relay`（release 资产）或 docker 镜像 `netbirdio/signal`、`netbirdio/relay`；
3. 一把 Ed25519 私钥 PEM PKCS#8：`openssl genpkey -algorithm ed25519 -out peer_auth_signing.pem`（`keyfile.go:38-57` 认这种格式）；
4. 公钥：从 management 日志 `peer auth signing key id %d, public key %s`（`token_mgr.go:403-404`）或自己用同一私钥导出 base64；
5. 服务端启动参数：signal `--peer-auth-public-keys <b64> --peer-auth-required [--peer-auth-hostnames … --peer-auth-check-time]`；relay `--peer-auth-public-keys <b64> --peer-auth-required`（**不能同时给 `--auth-secret`**，`relay/cmd/root.go:69-73`）；
6. management 侧：`peerAuth.signingKeyFile`（combined）或 management 配置对象（standalone），且 peer 记录要有 `AuthPubKey`（即先用本仓开开关登录一次）；
7. 端口/证书：signal 明文 gRPC 可用（`GrpcTransport::Plaintext` 已有），relay 走 ws（`RELAY_WS_PATH`）——本仓 `relay_client.rs` 用 ws 拨号，需 relay 的 TLS/明文配置匹配。

一旦条件齐备，最小互通矩阵：①本仓开关开 vs `required` ⇒ ConnectStream 注册成功 + Send 成功 + relay Auth 成功；②同场景去掉 `authPubKey`（开关关）⇒ signal `Unauthenticated`、relay 关连接（证明「不可半做」）；③token 过期后（等 TTL 或手改）⇒ 明确拒绝。

---

## 8. 待核 / 未验证清单

| # | 项 | 现状 | 影响 |
| --- | --- | --- | --- |
| U1 | 本仓 `ring` 是否真能离线编译到 OHOS aarch64（`ring` 有 C/asm 组件） | 只核实「版本 0.17.14 已在 `Cargo.lock`、经 rustls/boringtun 传递」，**未实际编译** | L1 的第一风险：若 ring 的 OHOS 交叉编译有问题，需换 ed25519 纯 Rust 实现（会动依赖集，需用户决策） |
| U2 | 官方 SaaS / 官方模板是否默认开启 peerAuth | v0.84.0 仓库内 `combined/config.yaml.example:141-149`、`infrastructure_files/*` 未见启用；release note 称 off by default（`release-v0.84.0.md`）；SaaS 私有配置无法核实 | 决定时间窗，不影响本规格的正确性 |
| U3 | `PeerAuth`（standalone management）在 `management.json` 里的确切 JSON 键 | 结构体无 json tag（`config.go:104-111`），combined 用 yaml `peerAuth.signingKeyFile`（`config.go:92-104`） | 只影响自建夹具的配置写法 |
| U4 | 本仓 signal 的 hostname 规范化是否需要完整 punycode | 本仓 signal/relay 地址来自 management 下发的 URI（可能含 scheme/port），未见 IDN 场景 | 若用户环境用 IDN，需实现 `domain.PunycodeString` 等价逻辑；否则按 IP/ASCII 域名 + 小写去尾点即可 |
| U5 | `authToken` 与 legacy relay token 在**同一** Sync 里同时出现的可能性 | 上游代码保证不会（`peer_auth.go:39-46`），但本仓应防御性定义优先级 | L2 的解析规则 |
| U6 | tonic 0.14 的 `-bin` metadata 正确 API（`MetadataValue::from_bytes` / `MetadataKey<Binary>`） | 依据 tonic 公开 API，**未在本仓编译验证** | L3 的第一实现障碍，需先在单测里跑通一对 `-bin` key/value |
| U7 | proof 时间戳使用设备时钟（无网络对时）时的失败面 | 服务端 `--peer-auth-check-time` 默认关，开启才受 ±10min 约束 | L3/L5 需在文档中提示 |

---

## 附：本文引用的上游文件一览（全部 `@v0.84.0`）

- `shared/peerauth/token.go`、`proof.go`、`wire.go`、`verifier.go`、`keyfile.go`（+ 三个 `*_test.go`）
- `management/internals/shared/grpc/peer_auth.go`、`token_mgr.go`、`server.go`、`conversion.go`
- `management/internals/server/config/config.go`、`management/server/peer.go`
- `management/server/peer/peer.go`、`management/server/types/peer.go`
- `shared/management/proto/management.proto`
- `shared/signal/client/grpc.go`、`auth.go`
- `signal/server/peer_auth.go`、`signal/server/signal.go`、`signal/cmd/run.go`
- `shared/relay/messages/message.go`、`id.go`
- `shared/relay/client/client.go`、`manager.go`、`picker.go`
- `shared/relay/auth/hmac/store.go`
- `relay/server/handshake.go`、`relay/server/relay.go`、`relay/cmd/root.go`
- `combined/cmd/config.go`、`combined/cmd/root.go`、`combined/config.yaml.example`
