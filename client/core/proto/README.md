<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
# client/core/proto — 引入的上游 gRPC 协议文件（N3-2、N4a）

## management.proto

- **来源**：netbirdio/netbird tag `v0.84.0`，commit
  `22eac80ddcb056b2c4738309240bda2711bafd98`（2026-11-27；该 tag 为 annotated
  tag，tag 对象 `29b71cc3f4541ea119721d489375cbd225b23296`）。
- **上游路径**：`shared/management/proto/management.proto`
- **复制方式**：与上述 tag 逐字复制，未做任何修改（sha256
  `19839fd13bcceb647e9716ba503fd2451b74667541abd57efe03aa8a0d08c9ee`，
  与 `refs/netbird` 内同路径文件一致）。
- **SessionExtend**：`PKCEAuthorizationFlowRequest.SessionExtend = 1` 由 v0.81.4
  **原生提供**（v0.84.0 继续提供，该字段未变），本目录为该 tag 的逐字副本、sha256
  与上游一致。会话续期必须发送此标志，上游服务端据此强制 `prompt=login`
  （`applySessionExtendFlowPolicy`）；本仓 `client/core/src/grpc.rs` 的
  `get_pkce_authorization_flow(session_extend)` 是唯一发送方。
- **v0.84.0 相对 v0.81.4 的差异是纯增量**：与上一 pin（v0.81.4，sha256
  `8916e1256cc32c58…`）相比，本副本只有**新增字段**与若干注释措辞调整
  （"agent" → "client"），没有删除、改名或改号：
  - `PeerKeys.authPubKey = 3`（bytes）
  - `Flags.serverVNCAllowed = 18`
  - `PeerSystemMeta.sysHardwareUUID = 21`
  - `NetbirdConfig.authToken = 7`（bytes）
  - `NetworkMap.vncAuth = 14`，并新增消息 `VNCAuth` 与 `SessionPubKey`
  - `PeerCompact.login_expired = 15`
  - `PolicyCompact.session_pub_key = 14` / `session_display_name = 15`
  - `NetworkResourceRaw.skip_auto_apply = 10`
  - `enum RuleProtocol.NETBIRD_VNC = 7`

  这些字段本客户端**目前既不读取也不填充**：本仓只为对齐 pin 换取可核验的协议
  副本，不因字段存在就实现相应行为。
- **抬 pin ≠ 支持 peer-auth**：v0.84.0 的 peer-auth 依赖 `PeerKeys.authPubKey` /
  `NetbirdConfig.authToken` 等字段与新的 Signal/Relay 认证流程（上游 #8493），
  本客户端仍走 **legacy** 认证路径。字段出现在 proto 里只说明线上格式留了位置，
  不代表本客户端实现了 peer-auth；两者不得混为一谈。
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

- **来源**：同上 tag `v0.84.0` / commit
  `22eac80ddcb056b2c4738309240bda2711bafd98`。该文件自 v0.81.4 起
  **逐字节未变**：v0.84.0 与 v0.81.4 的 sha256 完全相同（见下方复制方式），
  因此本次抬 pin 未改动此文件。
- **上游路径**：`shared/signal/proto/signalexchange.proto`
- **复制方式**：逐字复制，未做任何修改（sha256 复制前后一致；
  `9374413168551f7ded6c009dda2bfaa55e111bf138f2fe61780752a05c566ab9`）。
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
两个文件均为 v0.84.0 逐字副本（`signalexchange.proto` 自 v0.81.4 起未变），上述四份
sha256 应两两一致；不一致即说明副本被改动。
