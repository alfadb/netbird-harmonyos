<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# client/core/proto — 引入的上游 gRPC 协议文件（N3-2、N4a）

## management.proto

- **来源**：netbirdio/netbird tag `v0.85.2`，commit
  `4e4ed365f7691babb7a44d5d5be85a70784ea8a9`（2026-12-17；该 tag 为 annotated
  tag，tag 对象 `8f4df80daa5ff8429159657e4cdfb32ffa6a7e82`）。
- **上游路径**：`shared/management/proto/management.proto`
- **复制方式**：与上述 tag 逐字复制，未做任何修改（sha256
  `907668b131ff7204cabb50759941496f6dc9de19ca23673c13dbe2e6b4899d63`，
  与 `refs/netbird` 内同路径文件一致）。
- **SessionExtend**：`PKCEAuthorizationFlowRequest.SessionExtend = 1` 由 v0.81.4
  **原生提供**（v0.85.2 继续提供，该字段未变），本目录为该 tag 的逐字副本、sha256
  与上游一致。会话续期必须发送此标志，上游服务端据此强制 `prompt=login`
  （`applySessionExtendFlowPolicy`）；本仓 `client/core/src/grpc.rs` 的
  `get_pkce_authorization_flow(session_extend)` 是唯一发送方。
- **v0.85.2 相对 v0.84.0 的差异是纯增量**：与上一 pin（v0.84.0，sha256
  `19839fd13bcceb647e9716ba503fd2451b74667541abd57efe03aa8a0d08c9ee`）相比，
  本副本只有**新增字段**与新增枚举（+47 行/-0 行），没有删除、改名或改号：
  - `Flags.pqMlkemEnabled = 19` / `Flags.pqMlkemStrict = 20`（bool）
  - `enum PeerCapability.PeerCapabilityPQMLKEM = 6`
  - `PeerConfig.pqMlkemMode = 12`（`PQMLKEMMode`）
  - `RemotePeerConfig.pqMlkemMode = 7`（`PQMLKEMMode`）
  - `PeerCompact.pq_mlkem_mode = 17`（`PQMLKEMMode`）
  - 新增 `enum PQMLKEMMode`（`PQMLKEMModeUnspecified = 0` /
    `PQMLKEMModePermissive = 1` / `PQMLKEMModeStrict = 2`）

  这些字段本客户端**目前既不读取也不填充**：本仓只为对齐 pin 换取可核验的协议
  副本，不因字段存在就实现相应行为。
- **抬 pin ≠ 支持 peer-auth**：v0.85.2 的 peer-auth 依赖 `PeerKeys.authPubKey` /
  `NetbirdConfig.authToken` 等字段与新的 Signal/Relay 认证流程（上游 #8493），
  本客户端仍走 **legacy** 认证路径。字段出现在 proto 里只说明线上格式留了位置，
  不代表本客户端实现了 peer-auth；两者不得混为一谈。
- **抬 pin ≠ 支持 ML-KEM 后量子**：v0.85.2 新增的 `PQMLKEMMode` / `pqMlkemMode` /
  `mlkemPayload` 等字段只是上游为 ML-KEM 交换预留的线上位置；本客户端未实现
  ML-KEM 后量子握手或密钥交换，字段出现在 proto 里不代表已支持。
- **许可**：**BSD-3-Clause**。上游根 LICENSE 声明仅顶层 `management/`、`signal/`、
  `relay/`、`combined/` 四个目录为 AGPLv3；本文件位于 `shared/` 目录下，不在该
  排除列表内，适用 BSD-3-Clause。原文件**没有**内嵌版权/许可头（文件以
  `syntax = "proto3";` 开头），因此本目录不添加、也不篡改任何头；归属与上游
  AUTHORS 版权声明按 BSD-3 条款在 [THIRD-PARTY-NOTICES.md](../../THIRD-PARTY-NOTICES.md)
  保留。
- **引入目的**：NetBird 真实注册/登录走 gRPC `ManagementService/Login`
  （`LoginRequest{setupKey, meta, jwtToken, peerKeys{wgPubKey,...}}`）；上游
  **不存在** REST setup-key 注册端点（N3-1 侦察结论）。此 proto 是
  `src/grpc.rs` 的 tonic/prost 代码生成输入与协议事实来源。

## import 闭包说明

`management.proto` 只 import 两个 well-known type（`google/protobuf/timestamp.proto`
与 `google/protobuf/duration.proto`）；`signalexchange.proto` 只 import
`google/protobuf/descriptor.proto`。这些文件**未复制进仓库**：构建期
codegen（`build.rs`）通过 `protox::Compiler` 内建的
`GoogleFileResolver`（protox 依赖内嵌的 WKT 描述符池）解析，构建不依赖网络、
不依赖 protoc，也不引入多余的仓库内文件。

## signalexchange.proto（N4a）

- **来源**：同上 tag `v0.85.2` / commit
  `4e4ed365f7691babb7a44d5d5be85a70784ea8a9`。该文件相对 v0.84.0 **+18 行/-0 行**，
  是纯增量：新增 `Body.mlkemPayload = 12`、`Body.mlkemPort = 13`、
  `Body.senderKey = 14`（均为 `optional`），没有删除、改名或改号。
- **上游路径**：`shared/signal/proto/signalexchange.proto`
- **复制方式**：逐字复制，未做任何修改（sha256 复制前后一致；
  `f8c6756a9a631dc2935ca3e8f7b4cd9d6b7207a8a0a9578a8b13c2024eb672cd`）。
- **许可**：**BSD-3-Clause**（同 management.proto 的目录映射：本文件位于
  `shared/` 下，非顶层 AGPLv3 四目录）。原文件**没有**内嵌版权/许可头
  （文件以 `syntax = "proto3";` 开头），本目录不添加、也不篡改任何头；
  归属在 [THIRD-PARTY-NOTICES.md](../../THIRD-PARTY-NOTICES.md) 保留。
- **引入目的**：NetBird signal 服务通道（peer 发现 / ICE 候选交换的传输层），
  `SignalExchange/Send`（unary）+ `SignalExchange/ConnectStream`（bidi 流），
  消息 `EncryptedMessage{key, remoteKey, body}` 与 `Body{type, payload,
  wgListenPort, ...}`。此 proto 是 `src/signal.rs` 的 tonic/prost 代码生成
  输入与协议事实来源；协议时序与逐行号侦察结论见 `docs/n3-signal-notes.md`。

## 重新生成/对账

```bash
# 从主仓任意子目录运行，定位主仓根目录后与 refs/netbird 对账：
repo_root="$(git rev-parse --show-toplevel)"
sha256sum "$repo_root/client/core/proto/management.proto" \
  "$repo_root/client/core/proto/signalexchange.proto" \
  "$repo_root/refs/netbird/shared/management/proto/management.proto" \
  "$repo_root/refs/netbird/shared/signal/proto/signalexchange.proto"
```

`refs/netbird` 按主仓 gitlink 固定版本，初始化命令见[根 README](../../../README.md#上游参考仓)。
两个文件均为 v0.85.2 逐字副本（相对 v0.84.0 均为纯增量），上述四份
sha256 应两两一致；不一致即说明副本被改动。
