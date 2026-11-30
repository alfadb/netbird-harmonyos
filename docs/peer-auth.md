# peer-auth（对端认证）部署与开关

本文说明本仓客户端（`client/core`，L1–L5）如何接入 NetBird v0.84.0 的
peer-auth（PR #8493 / #8745），以及服务端要满足什么前置、如何回退、有哪些
已知限制。规格原文见
`artifacts/upstream-eval-2026-11-30/spec-peer-auth.md`（§5 / §L5 / §7）。

peer-auth 的核心：客户端持有一把**独立于 WireGuard** 的 Ed25519 身份密钥，
把公钥随登录上报（`PeerKeys.authPubKey`，32 字节原始字节）；Management 用
`peerAuth.signingKeyFile` 签发绑定 token（`wgPubKey + authPubKey` 绑在一起），
Signal/Relay 只需持有 Management 公钥即可离线校验每次连接的 proof。

## 1. 客户端配置键

两个键和 `private_key` 在**同一份启动 JSON**里：

```json
{
  "management_url": "https://mgmt.example.com:443",
  "private_key": "…",
  "hostname": "ohos-phone",

  "peer_auth_enabled": false,
  "peer_auth_key": "-----BEGIN PRIVATE KEY-----\n…\n-----END PRIVATE KEY-----\n"
}
```

| 键 | 类型 | 默认 | 语义 |
| --- | --- | --- | --- |
| `peer_auth_enabled` | bool | `false` | 严格二态开关。**开**：登录上报 `authPubKey`，消费 `NetbirdConfig.authToken`，Signal 带 4 个 metadata + proof，Relay 走 v2 信封。**关**：完全 legacy——不上报公钥、不读 `authToken`，Relay 只走 v1。 |
| `peer_auth_key` | string（PKCS#8 PEM 或裸 DER） | 无 | 本节点的 Ed25519 身份私钥。`peer_auth_enabled=true` 时**必填**（解析期就拒绝缺失/坏 PEM）；关时即使配了也不会被上报。 |

> **密钥材料是敏感数据。** 私钥由壳层（ArkTS）持久化，经启动 JSON 回传，与
> `private_key` 同一条路径。core 的 `Debug`/诊断/资源快照只打印公钥和布尔，
> 绝不打印私钥或 token 字节。开启后**不要把私钥写进日志、工单或截图**。

首次开启：若壳层没有 `peer_auth_key`，用 openssl 生成一把并持久化：

```sh
openssl genpkey -algorithm ed25519 -out peer_auth_signing.pem
```

（这是**每个客户端自己的身份密钥**，不是服务端的 `signingKeyFile`。）

## 2. 服务端前置（缺一不可）

1. **Management ≥ v0.84.0，且配置了 `peerAuth.signingKeyFile`**
   （combined 发行版是 `peerAuth.signingKeyFile`；standalone management 是配置
   对象里的 PeerAuth 段）。没有签名私钥就签不出绑定 token，客户端开关开了也
   只能拿到 legacy relay token（客户端会记录
   `peer_auth enabled but server issued legacy credentials`，不报错、走 legacy）。
2. **每个 Signal 与 Relay 都配置 Management 公钥**：
   - Signal：`--peer-auth-public-keys <base64>`（可多把，逗号分隔）
   - Relay：`--peer-auth-public-keys <base64>`
   公钥从 Management 启动日志
   `peer auth signing key id %d, public key %s` 取得，或用同一私钥自行导出。
3. **hostname 白名单一致（可选但强烈建议核对）**：若服务端配置了
   `--peer-auth-hostnames`，客户端拨号用的 host 必须逐字命中（客户端按
   「去空白 → 小写 → 去单个尾点 → IP 取规范形」规范化）。
4. **`--auth-secret` 与 `--peer-auth-required` 不可同时用于 Relay**；两者必须
   至少有一个（`relay/cmd/root.go:69-73`）。过渡期保留 `--auth-secret` 才能
   让尚未开启的客户端继续走 legacy。
5. 若服务端开了 `--peer-auth-check-time`，设备时钟需在 ±10 分钟内。HarmonyOS
   设备建议**保持该选项关闭**（无保证的网络对时）。

## 3. Flag day 规则（必须遵守）

**不要单方面给 Signal/Relay 打开 `--peer-auth-required`。**

- `required` 打开后，服务端**拒绝一切没有绑定 token 的客户端**：Signal 返回
  `Unauthenticated(16)`，Relay 直接关连接（无状态码）。开关关着的客户端会
  **同时失去 Signal 与 Relay**。
- Relay/Signal 校验 proof 时依赖 Management 已经记录的 peer `AuthPubKey`，
  这个字段只有在客户端**开过开关并成功登录一次**之后才存在。因此正确顺序是：

  1. 服务端配好 `peerAuth.signingKeyFile` 和 Signal/Relay 的
     `--peer-auth-public-keys`，但 **`--peer-auth-required` 保持关闭**；
  2. 让**全部**客户端升级并开启 `peer_auth_enabled`，各自成功登录一次
     （可在服务端确认 peer 记录里已有 `authPubKey`）；
  3. 观察客户端日志/诊断，确认 Signal 4 metadata、Relay v2 握手都正常；
  4. 再逐个（或整体）打开 `--peer-auth-required`；
  5. 保留 `--auth-secret` 一段时间作为未升级客户端的退路，确认没有 legacy
     客户端后再移除。

- 服务端与客户端能力不匹配时的客户端行为（规格 §L5 真值表）：
  - 开关关 + 服务端 legacy：全通（无 metadata、Relay v1、登录不带 authPubKey）。
  - 开关开 + 服务端未配置：不报错、走 legacy，日志点名
    `peer_auth enabled but server issued legacy credentials`。
  - 开关开 + 服务端 optional：Signal 4 metadata + Relay v2。
  - 开关关 + 服务端 required：**失败可诊断**——Signal `auth` 类（状态 16）并
    记录 `signal: server requires peer authentication (peer-auth-required)`；
    Relay 被关连接并记录 `relay: peer-auth rejected`；Management 登录本身仍成功。

  > 真实 Go Signal 的 `Unauthenticated(16)` 不在 initial headers 里：gRPC-go
  > 先回 initial headers，状态只在 **trailers**（`x-wiretrustee-peer-registered`
  > 因此缺失）。客户端在「确认头缺失」这条**失败路径**上会把流读一次
  > （上限 2 s）以收回该状态，再走既有 `map_grpc_status` 映射成 `Auth{16}`
  > 并打印上面的诊断；读不到状态或超时才保持原有的 `Parse`（可重试）行为。
  > 确认头存在时**不读流**，不吞首帧、不增加等待。

## 4. 回退

peer-auth 的客户端开关只影响「是否上报公钥 / 是否消费 token」，回退是
「关开关 + **重新登录**」：

1. 把 `peer_auth_enabled` 改回 `false`（`peer_auth_key` 可以留着）。
2. **重新走一次登录**（账号登录动作或 setup-key 连接）。
3. Management 会用**空 AuthPubKey 覆盖**该 peer 的记录
   （`management/server/peer.go:1401-1405` @v0.84.0：`peer.AuthPubKey =
   login.AuthPubKey`，空值即覆盖），随后按 legacy
   逻辑下发 relay token；Signal/Relay 端不再要求 proof。

前提：服务端仍保留 `--auth-secret`（未完成 flag day），且 Signal/Relay 尚未
打开 `--peer-auth-required`。**一旦 `required` 打开，关闭客户端开关等于同时
失去 Signal 与 Relay**——此时回退必须先回退服务端，或把客户端重新打开。

注意：只改配置不重新登录不会清掉服务端已存的 `authPubKey`；必须有一次成功
登录（上游在登录/注册时覆盖该字段）。

## 5. 已知限制

- **IDN host 按 punycode A-label 处理**：非 ASCII（IDN）host 先用 UTS46 转成
  A-label（`idna` 1.1，与上游 `NormalizeHostname` 的 `golang.org/x/net/idna`
  一致），再走小写 / 去单个尾点 / IP 规范形 / 长度规则；Signal 与 Relay 共用
  同一条规则。服务端 `--peer-auth-hostnames` 请配成同一 A-label 形式（例如
  `exämple.com` 配 `xn--exmple-cua.com`）或 IP 形式。IDNA 明确拒绝的码点仍是
  parse 类失败、链路**不启动**——不会退化成「悄悄以 legacy 注册」，因为那在
  required 服务端上是致命失败。
- **hostname 规范化必须两端一致**：客户端只做上述规范化；服务端 `--peer-auth-hostnames`
  逐字比较。大小写、尾点、IPv4 映射的 IPv6 等写法差异都会导致拒绝。
- **`--peer-auth-check-time` 依赖设备时钟**：偏移超过 ±10 分钟即被拒。
- **Relay 失败无状态码**：服务端校验失败只关连接，客户端只能从日志/状态类
  （`auth-rejected`）判断；请结合服务端日志与 `--peer-auth-public-keys` 核对。
- **密钥持久化依赖壳层**：core 没有安全存储实现，`peer_auth_key` 由 ArkTS
  持久化；换设备/清数据后是**新身份**，需要在服务端重新登记（重新登录即可）。
- 本节的 peer-auth 与 dwell、ICE/relay 性能调优等无关；不要把它们混在一次
  变更里。

## 6. 诊断字段

`connector_resource_status()`（NAPI `connector_resource_status`）新增
`peer_auth` 段，只有布尔与枚举，**不含任何密钥/token 材料**：

```json
"peer_auth": {
  "enabled": true,
  "has_key": true,
  "bound_token_present": true,
  "relay_protocol": "v2"
}
```

| 字段 | 含义 |
| --- | --- |
| `enabled` | 启动配置的 `peer_auth_enabled`（每代固定，不可热切）。 |
| `has_key` | 本代是否真的持有身份密钥（开关关或未配置 ⇒ `false`）。 |
| `bound_token_present` | 最近一次下发的 `NetbirdConfig.relay` 是否带绑定 `authToken`（`null` = 读取时 relay 叶子锁忙，未知）。 |
| `relay_protocol` | 当前已安装 relay 凭据宣称的协议：`"v1"`（legacy）或 `"v2"`（绑定 token）；无 relay 客户端/已停止 ⇒ `null`。 |

排障时同时看 `connector_status().signal` 与 `.relay`：

- `signal.last_error.class`：`auth`（状态 16）通常就是服务端 required 而本端
  没带 proof；
- `relay.state` 停在 `authenticating`/`reconnecting`、`relay.last_error_class`
  为 `auth-rejected`：Relay 关了连接，核对公钥/hostname/token。

## 7. 参考

- 规格：`artifacts/upstream-eval-2026-11-30/spec-peer-auth.md`
- 上游：netbird v0.84.0（commit `29b71cc3f4541ea119721d489375cbd225b23296`）
  - `shared/peerauth/{token,proof,wire,verifier,keyfile}.go`
  - `shared/signal/client/auth.go`、`grpc.go`
  - `shared/relay/messages/message.go`、`client/client.go`、`server/handshake.go`
  - `management/server/peer.go:1401-1405`（回退时清空 `AuthPubKey`）
- 端到端真值表测试：`client/core/tests/peer_auth_l5.rs`
