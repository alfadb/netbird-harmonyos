# NetBird v0.84.0→v0.85.2 控制面变更评估（HarmonyOS 客户端）

> 性质：只读分析；未改任何受版本控制文件，未触碰 `refs/netbird`，未修改上游克隆配置。
> 本仓：`/home/worker/work/base/netbird-harmonyos` @ `HEAD bd98899`（0.0.64）。本仓证据均按 **HEAD + 文件:行**。
> 上游：`artifacts/upstream-eval-2026-12-20/netbird`，基线 `v0.84.0`（`22eac80d`），目标 `v0.85.2`（`4e4ed365`）；生产管理端实际运行 `v0.85.1`（`27ae3fa4` 之后的 tag）。
> 分级口径（严格沿用）：**无条件必跟进 / 条件必跟进 / 建议跟进 / 行为差距（可选） / 不适用 / 待核**。
> 本区间 `management.proto` 与 `signalexchange.proto` 的变化全部来自 `1cbd780b`（ML-KEM）：`management.proto +47`、`signalexchange.proto +18`，均为纯增量；`daemon.proto`、`proxy_service.proto` 本仓未引入。若将来把 pin 从 `v0.84.0` 抬到 `v0.85.2`，需要更新两份逐字 proto 副本及 `UPSTREAM_COMMIT`（本仓定义见 `HEAD client/core/src/grpc.rs:124`、`HEAD client/core/src/management.rs:74`）；表内只有 `1cbd780b` 对这两份副本有字节影响。

---

## 0. 结论摘要

1. **头号必答题：v0.85.2 对声明 `syncMessageVersion=0`（Base）的 peer 仍然下发 legacy 全量 `NetworkMap`**（初始 Sync 与流式增量两条路径都在）。区间内被删的是**服务端内部旧 account 计算路径、未使用的 nmap 方法和测试用 `legacynmap` 对照包**，不是 Base peer 的 legacy 编码/发送路径。`SyncResponse.NetworkMap`（field 5）仍在且**没有** `deprecated` 标记。
2. **无条件必跟进 0 条**。默认配置的 v0.85.2（及 0.85.1）服务端/对端下，本仓不会因本区间变更断链、报错或明显行为错误。
3. **新增条件必跟进 1 条：ML-KEM strict**（`1cbd780b`）。开关：`PQMLKEMMode=strict`（account setting）或对端的 `--pq-mlkem-strict`/`NB_PQ_MLKEM_STRICT`；后果：strict 对端会对本仓安装随机 sentinel PSK，双方 WG 握手永远不成功，**数据面被阻断**（管理/信令/中继连接本身不断），permissive 则回退经典 WireGuard 不受影响。
4. **与上轮的关系**：上轮的 peer-auth flag day 条件项仍在（本区间未改变其触发方式）；本轮没有新增无条件项。
5. **风险提示**：v0.85.2 中 `SupportsComponentNetworkMap` 只剩定义、management 生产代码已无调用（`v0.85.2 management/server/peer/peer.go:251-257`；v0.84.0 的 `account_components.go:35` capability 门已随 `e2d2ca47`/`f242c932` 删除）。因此本仓的 legacy 收流现在**只剩 `syncMessageVersion=0` 一道门**，不再是上一轮说的“两道独立保险”。

---

## 1. 头号必答题：legacy NetworkMap 在 v0.85.2 到底还在不在

### 1.1 (a) 服务端如何决定 legacy 还是 components

**初始 Sync（`sendInitialSync`）**：
- `v0.85.2 management/internals/shared/grpc/server.go:996-1005`：
  `commonSyncMessageVersion = HighestCommonSyncMessageVersion(perAccountOrGlobalSyncMessageVersions(peer.AccountID), SyncMessageVersionFromConfig(&peer.Meta.SyncMessageVersion))`。
- `v0.85.2 management/internals/shared/grpc/server.go:1007-1028`：
  `if commonSyncMessageVersion == grpc.ComponentNetworkMap { ... GetValidatedPeerWithComponents ... ToComponentSyncResponse ... } else { ToSyncResponse(..., networkMap, ...) }`。
  **Base 走 `:1026-1028` 的 `ToSyncResponse`**，`networkMap` 是 `SyncAndMarkPeer`/`SyncPeer`/`GetValidatedPeerWithMap` 提前算好的 `*types.NetworkMap`。
- `SyncMeta` 的版本来源与落库：`v0.85.2 management/internals/shared/grpc/server.go:646-655` 从 `PeerSystemMeta` 取 `meta.GetSyncMessageVersion()`；`v0.85.2 management/server/peer/peer.go:313-332` 的 `UpdateMetaIfNew` 在 meta 有变化时整份覆盖 `p.Meta = meta`。本仓反复上报 0，因此 peer 记录中的版本保持 0。

**流式增量（network_map controller）**：
- `v0.85.2 management/internals/controllers/network_map/controller/controller.go:243-252` 使用同一 min 协商；
- `:254-268` 仅在 `commonSyncMessageVersion == ComponentNetworkMap` 时走 components envelope；
- Base 走 `:271-276`：`NetworkMapFromData(...)` → `grpc.ToSyncResponse(...)`。

**协商常量**：
- `v0.85.2 shared/management/grpc/sync_message_versions.go:10-16`：`Base=0`、`ComponentNetworkMap=1`、`Default=Highest=1`。
- `:34-43`：`SyncMessageVersionFromConfig(&peer.Meta.SyncMessageVersion)`；值为 0（非 nil）时返回 Base（不是 nil，不走 Default）。
- `:62-67`：`HighestCommonSyncMessageVersion(a,b)` 取较小值。`min(server, 0) = 0`，服务端默认值/每账户配置都不会把本仓抬到 components。

**legacy 图的生成来源**：
- `v0.85.2 management/internals/controllers/network_map/controller/controller.go:662-688` `GetValidatedPeerWithMap` → `NetworkMapFromData`（`:685`）。
- `v0.85.2 management/internals/controllers/network_map/controller/controller.go:353-369` `NetworkMapFromData`：先取 `nmData.GetPeerNetworkMapComponents`（`:356`），再 `types.CalculateNetworkMapFromComponents`（`:360`）。
- `v0.85.2 shared/management/types/networkmap_components.go:141-217` 把 components 计算成 legacy `NetworkMap`（`Peers/OfflinePeers/Routes/DNSConfig/FirewallRules/...` 在 `:202-216`）。
- `v0.85.2 management/internals/shared/grpc/conversion.go:154-197` `ToSyncResponse` 把它编码为 proto：`Serial=networkMap.Network.CurrentSerial()`（`:166`）、`Routes`（`:167`）、`DNSConfig`（`:168`）、`RemotePeers`（`:185`）、`OfflinePeers`（`:189`）、`FirewallRules`（`:191-193`）、`RoutesFirewallRules`（`:195-197`）。

**proto 字段状态**：
- `v0.85.2 shared/management/proto/management.proto:147` 仍是 `NetworkMap NetworkMap = 5;`，**没有** `deprecated`。
- `:137-145` 只把老的外层 `peerConfig=2 / remotePeers=3 / remotePeersIsEmpty=4` 标为 Deprecated；`:465-510` 的 `NetworkMap` 消息本体没有整体 deprecated（仅 `:503` 的 `forwardingRules` 是 deprecated）。
- `:161-165` 的 `NetworkMapEnvelope` 注释明确限定“for peers that advertise PeerCapabilityComponentNetworkMap”；`:291` 的 `syncMessageVersion=19` 仍是 `int32`。
- 本仓只解 `SyncResponse.NetworkMap`（field 5）；components envelope 在 `HEAD client/core/src/sync.rs:156-164` 显式报 `ManagementError::Parse`。

### 1.2 (b) 被删的 legacynmap 是什么；逐版本变化

**`d8a304a5`（v0.85.0）删除的是测试/对照用的旧 account 转换副本，不是 Base wire 路径**：
- `d8a304a5` 删除 `management/server/types/legacynmap` 包与 `nmaptest/runner.go` 的 `ModeLegacy`（整个提交 18 个文件、4542 行删除）。被删文件的自述（`d8a304a5` runner 注释）：legacy mode 是 “main's frozen path … a copy of what main shipped … outside measurement”，用于把 fixture 反演成 Account 再跑旧实现，与新的 components 计算做等价性对比。
- v0.84.0 中 `legacynmap` 的引用只出现在 `management/internals/controllers/network_map/nmaptest/{legacyaccount.go,runner.go,testdata}` 与被删包自身的测试/benchmark 中，没有生产调用点（`git grep legacynmap v0.84.0 -- management` 的全部命中均为 `legacynmap/` 和 nmaptest 测试夹具）。
- 同提交只顺带改了 `management/server/peer.go` 一行注释（`d8a304a5` diff），不影响行为。

**`f242c932`（v0.85.0）删除 controller 的 account fallback 路径**：
- v0.84.0 的 `controller.go` 同时有 data 路径与 account fallback：`GetValidatedPeerWithMap` 在 `v0.84.0 .../controller.go:1086-1145` 先尝试 `getNetworkMapData`；数据缺失才 `GetAccountWithBackpressure`，两条分支最终都调用 `account.GetPeerNetworkMapFromComponents` 或 `NetworkMapFromData`，后者也都经 `CalculateNetworkMapFromComponents` 转成 legacy。
- v0.85.0 起只保留 `getNetworkMapData` 路径（`v0.85.2 .../controller.go:675-688`）。**改的是计算来源，不是 Base 的 wire 形状**；两条路径对 Base 都是 `ToSyncResponse`。

**`e6aa5a9d` / `e2d2ca47` / `7bcafef5` / `21ad5d67`（v0.85.0）**：
- `e6aa5a9d` 删掉 `Account.GetPeerConnectionResources`、`connResourcesGenerator` 等旧 account 计算函数；这些函数在 v0.84.0 已只被测试（`policy_test.go`）和 legacynmap 使用，生产建图由 controller/networkmap 完成。
- `e2d2ca47` 删 `Account.GetPeerNetworkMapResult`、`PeerNetworkMapResult`、旧的 route firewall helpers 等；v0.84.0 中 `GetPeerNetworkMapResult` 的 Go 调用点仅剩测试（上一轮 review 已核）。
- `7bcafef5` 删 `AccountManager.GetNetworkMap`、`Controller.GetNetworkMap` 与 account 路径的 `injectAllProxyPolicies`；REST `peers_handler` 同步改调用；新的 data 路径仍由 `shared/management/networkmap/proxypolicies.go` 合成 proxy policy，因此 Base 图的 proxy 策略仍存在，只是旧重复注入被删。
- `21ad5d67` 删 `types/account.go` 中未再使用的 `filterZoneRecordsForPeers`，并在 `networkmapcompute_test.go` 补了等价的 data 路径测试；不是 wire 变化。

**`6f273450` / `a055f4fb`（v0.84.1 与 v0.85.0）**：修的是 `management/server/types/account_networkmapdata.go` 中 account→nmdata twin 转换漏掉 `Group.Resources`（`6f273450` diff `:242-264`）；只影响 account fallback 建图内容，不改 proto/wire；`f242c932` 后该 fallback 在 v0.85.0 已不存在。

**`c9e671ec`（v0.85.1）**：见 §1.3 对图内容的说明。

**逐 tag 结论**：

| tag | 关键事件 | Base peer 的 legacy 响应由谁生成 | 结论 |
| --- | --- | --- | --- |
| v0.84.0 | 基线 | 初始：`GetValidatedPeerWithMap`（data 或 account fallback）→ `NetworkMapFromData`/`GetPeerNetworkMapFromComponents` → `Calculate` → `ToSyncResponse`；增量：同一组路径 | 仍发 legacy |
| v0.84.1 | 仅 `c3cbccca`（proxy policy ID 唯一化）与 `a055f4fb`（group 转换修复） | 同上；`legacynmap` 仍在 | 仍发 legacy |
| v0.85.0 | `d8a304a5`/`f242c932`/`e6aa5a9d`/`e2d2ca47`/`7bcafef5`/`21ad5d67` 删旧路径 | 只剩 data 路径：`GetValidatedPeerWithMap` → `NetworkMapFromData` → `Calculate` → `ToSyncResponse`；增量 `controller.go:271-276` 同一路线 | **仍发 legacy；删的是内部旧路径** |
| v0.85.1 | `c9e671ec` 改 shared 计算；ML-KEM 等 6 个提交 | 同上 | 仍发 legacy，仅图内容可随计算变化 |
| v0.85.2 | 仅 UBI 镜像与 DNS 环境变量 | 同上 | 仍发 legacy |

**变化点定位**：legacy 相关内部路径的删除发生在 **v0.84.1→v0.85.0** 这一步（`d8a304a5`/`f242c932`/`e6aa5a9d`/`e2d2ca47`/`7bcafef5`/`21ad5d67`）；v0.85.0→v0.85.1 只有 `c9e671ec` 改 shared 计算内容（外加 ML-KEM/桌面/客户端等 6 条，不碰 legacy 分支），v0.85.1→v0.85.2 不碰该路径。v0.84.0→v0.84.1 也没有删除或切换 legacy 分支（只有 proxy policy ID 与 group 转换修复）。

### 1.3 (c) 对本仓结论：仍拿到 legacy 全量图；语义核对

**结论：是，仍发。** v0.85.2（以及生产 0.85.1）对 `syncMessageVersion=0` 的 peer，初始 Sync 走 `server.go:1026-1028`，增量走 `controller.go:271-276`，由 `NetworkMapFromData` 从新的 `NetworkMapData` store 构造 components 再 `CalculateNetworkMapFromComponents` 成 legacy `NetworkMap`，最后 `ToSyncResponse` 发 `SyncResponse.NetworkMap` field 5。

**没有移除计划的代码证据**：
- `management.proto:147` 无 deprecated；`NetworkMap` 消息本体无 deprecated。
- `server.go:1008` 的注释仍称 “legacy NetworkMap that SyncAndMarkPeer computed”，没有 TODO/注释说删除 Base 分支；`server.go:1015-1019` 的 TODO 只是重构初始 Sync 避免重复计算。
- 反向的 `Peer.SupportsComponentNetworkMap` 只剩定义（`v0.85.2 management/server/peer/peer.go:251-257`），management 生产代码无调用；说明服务端已完全按 `syncMessageVersion` 协商，而不是“capability 自动升级”。因此只要本仓继续恒发 0，不会因能力列表为空而被迫切 components；但也不再享受能力位这第二道保险。
- `release-v0.85.0.md` 的 “Removed the legacy network map code paths, now that network map components are always on” 措辞容易误读；按代码，删除的是服务端旧计算/测试路径，legacy wire 分支仍在（本报告 §1.1/§1.2）。

**legacy 图字段语义 vs v0.84.0**：
- 转换实现没有改：`shared/management/types/networkmap_components.go` 在 `git diff v0.84.0 v0.85.2 -- shared/management/types/` 中零 diff；`Calculate` 返回的各字段（`:202-216`）与 v0.84.0 相同。
- 编码实现只多了一行 ML-KEM：`v0.85.2 management/internals/shared/grpc/conversion.go:140` 在 `toPeerConfig` 增 `PqMlkemMode`（`PeerConfig` field 12），`ToSyncResponse` 的 `Serial/Routes/DNSConfig/RemotePeers/OfflinePeers/FirewallRules/RoutesFirewallRules` 逻辑（`:154-197`）与 v0.84.0 相同。`syncMessageVersion=0` 的 peer 不会收到 `PeerConfig.pqMlkemMode` 的非零值（见 §2，`ProtoPQMLKEMMode` 对无 capability 6 的 peer 返回 Unspecified）。
- `RemotePeerConfig.pqMlkemMode`（field 7）会随 `AppendRemotePeerConfig` 出现在 v0.85.2 的 legacy 图中（`v0.85.2 shared/management/networkmap/encode.go:294`），值来自 `SetRunningPQMLKEMModes`（`v0.85.2 management/server/types/settings.go:282-294`）；本仓 proto 不认识 field 7，prost 跳过，不影响已消费字段。
- **内容可能变化的提交**（字段语义不变，但上游算出的集合/标识变了）：
  - `c9e671ec`：`shared/management/networkmap/networkmapcompute.go:152-225` 的 network-resource 策略循环去掉了“后续策略继续累计 source peers”的 legacy 行为；测试明确改为 `LaterPoliciesDoNotContributeSourcePeers`（`c9e671ec shared/management/networkmap/networkmapcompute_test.go`）。这会影响 legacy 图里的 `Peers`/`Routes` 等相关集合，但只经同一 `Calculate` 转换，字段结构不变。
  - `4471042d`/`c3cbccca`：合成 proxy-access policy ID 改为带 target row id/target id/port/path（`v0.85.2 shared/management/networkmap/proxypolicies.go:110-160`），`ServiceTarget` 新增 `ID`（`nmdata/service.go`）；主要影响 components 的 policy/ServiceTarget 与由其派生的 `FirewallRules`/`RoutesFirewallRules`（以及 policy ID 文本）。
  - `6f273450`/`a055f4fb`：account fallback 的 group→resource 转换修复；v0.84.1 可能改变 fallback 图内容，v0.85.0 后 fallback 已删。
  - `c6e0765a`：peer location 元数据变化；可触发额外 meta 更新/Network Serial 增长与推送（`v0.85.2 management/server/peer.go:237-262`、`peer/peer.go:313-332`），但不在 NetworkMap 字段中，也不改变 Serial 语义。
  - `v0.85.2` 相对 `v0.84.0` 没有 `Routes`/`DNSConfig`/`RemotePeers`/`OfflinePeers`/`FirewallConfig` 的**编码语义**变化；`Serial` 仍由 `networkMap.Network.CurrentSerial()` 产生。`FirewallRules`/`RoutesFirewallRules` 内容可能随上游计算变化，但本仓不读取它们（`HEAD client/core/src/network_map.rs:582-615` 只读 serial、remote_peers、offline_peers、routes、dns_config、peer_config）。

### 1.4 (d) 每条被删路径对本仓的影响

| 被删路径（提交） | 删了什么 | 对本仓影响 |
| --- | --- | --- |
| `d8a304a5` `legacynmap` + nmaptest legacy mode | 测试/等价性对照的旧 account 转换副本与 ModeLegacy | **不适用**：只删测试 oracle；Base peer 的 legacy 图仍由 `CalculateNetworkMapFromComponents` + `ToSyncResponse` 生成（`v0.85.2 controller.go:271-276`、`conversion.go:154-197`）。 |
| `f242c932` controller legacy/account fallback | 旧 account 请求缓冲与旧建图分支 | **不适用**：v0.84.0 两条路径都转 components→legacy；v0.85.0 只保留 data 路径，Base wire 输出不变；只是内部计算统一。 |
| `e6aa5a9d` old account based nmap methods | `GetPeerConnectionResources` 等旧计算函数 | **不适用**：v0.84.0 已无生产调用（只剩测试/legacynmap）；不影响 controller 的 data 建图。 |
| `e2d2ca47` unused nmap code | `GetPeerNetworkMapResult`、`PeerNetworkMapResult`、旧 route firewall helpers 等 | **不适用**：v0.84.0 生产调用点仅测试；本仓消费的是 `SyncResponse.NetworkMap`，该字段和编码路径未被删。 |
| `7bcafef5` am `GetNetworkMap` + proxy policy injection | `AccountManager.GetNetworkMap`、`Controller.GetNetworkMap`、account 路径重复注入 | **不适用**：REST/管理端内部 API 清理；proxy policy 仍由 data 路径 `proxypolicies.go` 合成，Base 图的 proxy 行为不依赖被删 API。 |
| `c9e671ec` legacy resource policy handling | network-resource 策略循环中的旧 source-peer 累计语义 | **不适用（仅内容变化）**：改的是 shared 计算（`networkmapcompute.go:152-225`），legacy/components 都受影响；本仓字段消费不变，但需知上游图内容（网络资源 source peers）与 v0.84.0 不同。 |
| `6f273450` / `a055f4fb` group conversion fallback | account→nmdata 的 `Group.Resources` 转换修复 | **不适用**：只影响 account fallback 建图内容；v0.85.0 已删 fallback。 |
| `21ad5d67` old zones filter | 未使用的 `filterZoneRecordsForPeers` | **不适用**：死代码；等价过滤在 data 计算路径并有新测试覆盖，Base 图字段不变。 |

---

## 2. ML-KEM（`1cbd780b`，v0.85.0）

**开关、默认值与能力门**：
- 本地开关：`NB_ENABLE_PQ_MLKEM`（`v0.85.2 client/internal/pqkem/env.go:14-42`）、`NB_PQ_MLKEM_STRICT`（`:44-65`）；默认均为关。profile/MDM 解析见 `client/internal/profilemanager/config_mlkem.go`（MDM > env > profile）。`Mode` 为 off/permissive/strict（`client/internal/pqkem/mode.go:6-32`）。
- 管理端开关：Account `Settings.PQMLKEMMode`，默认 `off`（`v0.85.2 management/server/types/settings.go:91-93,227-234`）；经 `PeerConfig.pqMlkemMode`（field 12）下发，语义是**最低要求**，客户端跑 `max(local, floor)`（`v0.85.2 client/internal/pqkem/mode.go:28-32`、`client/internal/engine.go:698-702`）。
- 上报：客户端上报 `Flags.pqMlkemEnabled=19 / pqMlkemStrict=20`（`v0.85.2 shared/management/client/grpc.go:1090-1091`；`management/internals/shared/grpc/server.go:649-650` 提取；`client/system/info.go:88-91,145-150`）。
- **关键能力门**：客户端必须广告 `PeerCapabilityPQMLKEM=6`。官方 v0.85.2 客户端始终广告它（`v0.85.2 shared/management/client/grpc.go:1100-1109`）；管理端只对有此能力的 peer 下发非零 floor，并对无此能力的 peer 在 RemotePeerConfig 中报 Unspecified（`v0.85.2 management/server/types/settings.go:249-279`、`282-294`）。本仓未广告 6，所以 management **不会**给本仓下发 permissive/strict 指令；本仓继续经典 WireGuard。

**Strict 对不支持该能力 peer 的含义**：
- strict 的客户端对每个 peer 在没有派生 ML-KEM PSK 时程序化安装一个 per-conn 随机 sentinel PSK（`v0.85.2 client/internal/peer/conn.go:1337-1351`，sentinel 生成在 `:291-298`）；`config.PQStrict = e.pqMode.Strict() || remoteRunsPQ`（`v0.85.2 client/internal/engine.go:2228-2235`）。
- 因此：支持 strict 的对端与本仓（无 capability 6，`RemotePeerConfig.pqMlkemMode=Unspecified`）之间，PSK 永不 converged → 双方 WireGuard 握手失败，**数据面无流量**；管理/Sync、Signal 注册和信令交换仍正常，**不会**被 management 拒连，也**不会**被主动降级到 relay（relay 只是承载 WG 包，PSK 不匹配同样过不去）。release note 的矩阵“Strict：No traffic flows”与代码一致。
- permissive 时：对端看到本仓没有 `mlkemPort`/offer-answer 材料，`markNonCapable`（`v0.85.2 client/internal/pqkem_adapter.go:219-230,299-314`），停止尝试 KEM，回退经典 WireGuard；`remoteRunsMLKEM=false` 时不会进入 strict sentinel 分支。若 management 说某对端运行 ML-KEM 但信令没带 KEM 材料，客户端**不降级**、继续失败重试（`pqadapter.go:221-227`）。
- 本仓不实现时：默认 off 下无影响；account/peer 开启 permissive 时其他支持者对彼此跑 PQ、对本仓走经典；开启 strict 时支持者对彼此跑 PQ、对本仓数据面被阻断。**这是条件必跟进**（开关名：`PQMLKEMMode=strict` / `--pq-mlkem-strict` / `NB_PQ_MLKEM_STRICT`）。

**proto 线兼容性**：
- `signalexchange.proto` 新增 `optional bytes mlkemPayload=12`、`optional uint32 mlkemPort=13`、`optional bytes senderKey=14`（`v0.84.0→v0.85.2` diff；`1cbd780b`）。proto3 未知字段由解析器跳过：Go proto 保留未知字段，prost（本仓 tonic/prost 0.14）会 skip 并丢弃未知字段，不报错（`HEAD client/core/Cargo.toml:47-55`；本仓 `Body` 模型见 `HEAD client/core/proto/signalexchange.proto:43-78`，没有 12-14）。
- 新客户端接收旧客户端：`shared/signal/client/grpc.go:544-545` 只在 `senderKey` 非空时比对；旧客户端不发该字段（nil）时**接受**。新客户端发送的 `mlkemPayload/mlkemPort` 对本仓是未知字段，被跳过；本仓仍按旧 `Body` 解析并处理其它字段。故是**双向线兼容**，`mlkemPayload` 的 bytes 类型不带来解析失败风险。
- `management.proto` 的 `Flags 19/20`、`PeerCapabilityPQMLKEM=6`、`PeerConfig.pqMlkemMode=12`、`RemotePeerConfig.pqMlkemMode=7`、`PeerCompact.pq_mlkem_mode=17`、`PQMLKEMMode` enum 同样都是新增字段/枚举值；本仓旧 proto 不识别，prost 跳过。本仓发 `Flags` 时没有 19/20，服务端读成 false；本仓不广告 capability 6，服务端按无能力处理。
- `encryption/encryption.go` 的改动只是 `box.Precompute` + 拒绝低阶公钥（`precompute`，:50-74），不改变 NaCl box 的线上格式；本仓正常 32 字节 X25519 key 不受影响。

**移动端（Android/iOS）**：
- `1cbd780b` 未改 `client/android`、`client/ios`（`git show --name-only 1cbd780b` 无这两个路径）；v0.85.2 的 `git grep -i 'mlkem|pq' -- client/android client/ios` 无命中。也就是说 Android/iOS 没有**专门的壳层/UI 处理**：没有开关、没有状态展示；它们内嵌的 Go core 继承 engine 级 permissive/strict 行为，账号的 floor 仍由 `shared/management/client` 的 capability/Flags 路径决定（Android v0.6.5 内嵌 1cbd780b 时同样无客户端 UI 开关，release note 明确“Android/iOS only MDM and account setting apply”）。本仓与官方移动端在这一面同为“无本地 UI 开关，受 account setting/MDM 约束”。

**pin 影响**：**有**——`management.proto +47` 与 `signalexchange.proto +18` 都需要进入两份逐字副本；抬 pin 还需改 `UPSTREAM_COMMIT`。`daemon.proto`（+57）与 `proxy_service.proto`（+4）本仓不引入，不在影响面。

---

## 3. Signal 相关提交

### 3.1 `e420d96f`：[signal] Validate peer keys before reaching the dispatcher (#8857)

- 规则：`validatePeerKey` 要求字符串长度恰为 44、`wgtypes.ParseKey` 成功、且 `k.String() == key`（规范形 standard base64，带 padding，拒绝 CR/LF、空白、非规范尾位；`v0.85.2 signal/server/peer_key.go:19-33`）。**不要求**非零、**不检查**低阶点/曲线有效性（`wgtypes.ParseKey` 只做 base64 解码 + 32 字节长度检查）。
- 校验点：`Send` 的 `msg.RemoteKey`（`v0.85.2 signal/server/signal.go:138-147`，另有 `"dummy"` 旧健康检查特例 `:140-144`）；`RegisterPeer` 的 `x-wiretrustee-peer-id` header（`signal.go:230-241`）。`msg.Key` 不在该 commit 的 `Send` 校验范围（仍由 peer-auth 语义处理）。
- 本仓：signal 身份就是 WireGuard 公钥，32 字节，`EnvelopeKeyPair::public_key_base64` 用 `base64::engine::general_purpose::STANDARD.encode(32 bytes)`（`HEAD client/core/src/envelope.rs:149-153`），注册 header 用同一串（`HEAD client/core/src/signal.rs:888-899`），`Message.key`/`remote_key` 用自身/management 下发的 peer key（`HEAD client/core/src/signal.rs:1048-1068`；远端 key 来自 `management` 的 `wg_pub_key`，正常为标准 44 字符 key）。本地 seal 前 `EnvelopePublicKey::from_base64` 会校验 32 字节（`HEAD client/core/src/envelope.rs:182-193`），但会 `.trim()`；生产 key 来源规范，不构成现实缺口。
- 结论：**不适用（已合规，无需改动）**。若要做防御性一致性，可把本地 `from_base64` 的 trim 收紧为规范形，但不是本 commit 的互通要求。
- pin 影响：无。

### 3.2 `ac0a6d56`：Bump grpc-go to v1.85.0 so Signal reconnects after a long outage (#8787)

- 上游故障形态（commit 自述 + `ac0a6d56 shared/signal/client/idle_outage_test.go:103-120`）：grpc-go v1.78–v1.83 对“以已取消 context 开始的 call”做两次 end，导致 channel active call 计数少 1；Signal 接收 watchdog 在流 context 取消时启动这样的 call；此后 pending `ConnectStream` 不再计入活跃调用，channel 在 30 分钟 idle timeout 后进入 IDLE 且无东西唤醒它，直到重启。grpc-go v1.84 修双重清理（grpc-go#9191），v1.85 还重做服务端 HTTP/2 控制帧节流。
- 本仓对照：Rust tonic 0.14/hyper 的 `Channel` 没有 gRPC-go 的“活动调用计数 → idle timeout”状态机；本仓 signal 重连由 `SignalSession::run_events_with_outbox_ref` 的显式循环驱动：`connect()` 失败/流断/心跳失败 → 记录 `Broken` → `backoff.next_delay` → `tokio::time::sleep` → 下一轮 `self.connect()`（`HEAD client/core/src/signal.rs:1416-1630`）；除 `Auth` 是永久错误外，其它错误都走同一重试路径。`ExponentialBackoff::upstream_stream_default` 为 800ms 起、×1.7、10s 上限、3 个月预算（`HEAD client/core/src/backoff.rs:113-124`），长时间断网不会因 channel idle 永久停住。
- 结论：**不适用**（Go 库 bug，不是本仓重连策略的同类缺陷）。残余：未做真机 >30 分钟断网实测（见待核）；建议不需要为这个 commit 改代码。
- pin 影响：无。

### 3.3 `217a7320`：Advertise the default HTTP/2 max frame size on h2c listeners (#8743)

- 修改的是**服务端监听侧**：management 的 h2c `http2.Server{MaxReadFrameSize: 16<<10}`（`v0.85.2 management/internals/server/server.go:41-43,531-540`）和 signal 的 h2c（`v0.85.2 signal/cmd/run.go:45-47,341-347`）。它降低服务端通告的 `SETTINGS_MAX_FRAME_SIZE`（Go 默认 1 MiB → 16 KiB），影响客户端**发送**帧的上限；TLS listener 分支未改（`server.go:531-532`）。
- 客户端侧无需配置：本仓 tonic `build_endpoint` 只设置 `connect_timeout` 和 TLS（`HEAD client/core/src/grpc.rs:477-511`），没有 `http2 max frame size` 覆盖；hyper/HTTP2 栈会遵循服务端 SETTINGS 自动分帧。本仓发出的 management 请求与 signal Body（含 ICE 候选）远小于 16 KiB，且即便超限也由 HTTP/2 库分帧。
- 结论：**不适用**（服务端 tuning，客户无线兼容性要求）。pin 影响：无。

---

## 4. Management 服务端其他提交

| 提交 | 判定 | 对 Base peer 的 NetworkMap 内容/本仓消费的影响 |
| --- | --- | --- |
| `f9f6bc56` Hide embedded proxy peers from accessible peers (#8753) | **不适用** | 只改 REST `toAccessiblePeers` 的过滤（`v0.85.2 management/server/http/handlers/peers/peers_handler.go:632-645`）；不构造/修改 `SyncResponse.NetworkMap`。本仓不调用 REST accessible-peers。 |
| `c6e0765a` Refresh peer location when country/city changes (#8828) | **不适用** | 只改 `resolvePeerLocation` 的比较（`v0.85.2 management/server/peer.go:237-262`）和 meta diff 日志字段；location 不在 management proto 的 NetworkMap 中。可能让 Network Serial 因 location-only meta 变化而增长（`peer/peer.go:313-332`、`SyncPeer` 的 `metaDiff.Updated` 分支），本仓按 serial 正常处理。 |
| `21ad5d67` remove old zones filter (#8822) | **不适用** | 删 `types/account.go` 中未再使用的 `filterZoneRecordsForPeers`；新的 data 路径已有等价过滤并新增测试；不改 wire，也不改本仓读取的 DNSConfig 字段。 |
| `18aa58f0` Write proxy status reports only when they change (#8525) | **不适用** | 只动 reverse-proxy 服务状态/证书时间写入逻辑与 `proxy_service.proto`（+4，本仓未引入）；与 peer/NetworkMap 无关。 |
| `4471042d` / `c3cbccca` Make synthesised proxy-access policy IDs unique per target (#8796) | **不适用** | 合成 `proxy-access-*` policy ID 加 target row id/target id/port/path，并给 `ServiceTarget` 加 `ID`（`v0.85.2 shared/management/networkmap/proxypolicies.go:110-160`、`nmdata/service.go`）；Base 图里可能变化的是 `FirewallRules`/`RoutesFirewallRules` 的 ID/内容，本仓不读防火墙规则（`HEAD client/core/src/network_map.rs:582-615`）；`RemotePeers/Routes/DNSConfig/PeerConfig/Serial` 的消费语义不变。 |

---

## 5. 客户端侧控制面提交

| 提交 | 判定 | 说明 |
| --- | --- | --- |
| `07b02bc7` Add network, SSH, force relay and desktop app keys to the MDM policy (#8708) | **不适用** | 本仓无 MDM 策略来源/桌面 app/CLI/profile 设置；`HEAD docs/upstream/2026-11-30-v0.84.0/analysis-leftovers.md:134` 已确认 HarmonyOS 无 MDM 通道；本仓没有 force relay 模式（`HEAD client/core/src/peer_conn.rs:3127` “本仓无此模式”），也没有 Android/iOS/desktop 的 preferences 桥。该提交的 `client/android/preferences.go`、`client/ios/.../preferences.go` 是给官方移动端 MDM getters，本仓无对应组件。 |
| `ab4b418b` Handle profile name and prefix collision (#8811) | **不适用** | 只看 `client/internal/profilemanager` 的 profile handle 匹配/错误文案；本仓单身份、无多 profile/daemon/profilemanager（`HEAD docs/upstream/2026-11-30-v0.84.0/analysis-auth.md:148`）。 |

---

## 6. 全量提交清扫表（54 个 sha，含上面已详述项）

> 说明：未列在任务书主清单中的提交，按“不适用 / 归数据面 / 待核”给出一行归类；分级列仍用统一分级词（“归数据面”的项一律是“不适用”下的归类，不是需要本仓立即改动的控制面项）。`pin` 列只回答“是否涉及本仓两份逐字副本 proto / 来源声明”；只有 `1cbd780b` 为“是”。

| # | sha8 + 简述 | 分级 | 理由（归类） | pin 影响 |
| --- | --- | --- | --- | --- |
| 1 | `4e4ed365` UBI 基础镜像 | 不适用 | 发布镜像基础设施，无客户端面 | 无 |
| 2 | `70d9f24a` DNS keep-upstream-order 环境变量 | 不适用 | 归数据面：客户端 DNS 上游顺序，本仓无该环境变量/控制面接口 | 无 |
| 3 | `27ae3fa4` ephemeral peer cleanup context | 不适用 | management 内部清理任务，无 wire | 无 |
| 4 | `88230613` kernel backend 清 endpoint 保留 PSK | 不适用 | 归数据面：Linux kernel WG backend，本仓 Rust/BoringTun 自研路径不同 | 无 |
| 5 | `b638a443` idle lazy peers 用配置 PSK | 不适用 | 归数据面：lazy peer 安装/PSK，平台机制不同 | 无 |
| 6 | `8ddad71e` ML-KEM desktop settings toggles | 不适用 | 桌面 Wails UI + MDM 设置；本仓无该 UI/通道 | 无 |
| 7 | `c9e671ec` remove legacy resource policy handling | 不适用 | 见 §1.3/§1.4：只改服务端 components 计算内容，不改 Base wire 字段 | 无 |
| 8 | `e4e2c910` pty-req window size 校验 | 不适用 | 归数据面/SSH server；本仓无 SSH server | 无 |
| 9 | `1cbd780b` Post Quantum ML-KEM | **条件必跟进** | 见 §2；strict 开关下数据面被阻断；默认 off/permissive 回退经典 | **是：两份 proto 副本 + UPSTREAM_COMMIT** |
| 10 | `aebfdc41` Windows daemon named pipe | 不适用 | Windows daemon IPC 安全，本仓无 daemon | 无 |
| 11 | `e420d96f` Signal validate peer keys | 不适用 | 见 §3.1：本仓 key 均为规范 32 字节 base64，满足新校验 | 无 |
| 12 | `50db4766` nftables set comment 长度 | 不适用 | 归数据面/客户端防火墙（Linux），本仓不实现客户端防火墙 | 无 |
| 13 | `946e9d44` SSH Windows SID 校验 | 不适用 | SSH server Windows；本仓无该面 | 无 |
| 14 | `c6e0765a` peer location 刷新 | 不适用 | 见 §4：管理端 location 元数据，无 NetworkMap 字段变化 | 无 |
| 15 | `9e77c1e4` TURN probe 迁 pion/turn v4 | 不适用 | 归数据面：TURN probe；本仓 STUN-only、无 TURN | 无 |
| 16 | `a417181c` 坏 DNS upstream 移到组尾 | 不适用 | 归数据面：客户端 DNS 故障转移；无控制面 wire | 无 |
| 17 | `34d7bff7` UI 标示需重连才生效的设置 | 不适用 | 桌面 UI；本仓无对应设置页/桌面壳 | 无 |
| 18 | `e38bef83` client routes 关闭时锁 UI | 不适用 | 桌面 UI/tray；本仓平台机制不同 | 无 |
| 19 | `d8a304a5` Remove legacynmap / nmaptest legacy | 不适用 | 见 §1.2/§1.4：测试 oracle 与旧转换副本；Base wire 仍由 data 路径生成 | 无 |
| 20 | `7bcafef5` remove am getNetworkMap / proxy injection | 不适用 | 见 §1.4：旧管理 API/重复注入清理；data 路径仍合成 proxy policy | 无 |
| 21 | `21ad5d67` remove old zones filter | 不适用 | 见 §4：死代码删除，data 路径有等价实现/测试 | 无 |
| 22 | `9ca4e184` Windows SSH config 短路径 | 不适用 | 官方 SSH 客户端 Windows；本仓无 SSH 客户端 | 无 |
| 23 | `e6aa5a9d` old account-based nmap methods | 不适用 | 见 §1.4：旧计算函数已无生产调用 | 无 |
| 24 | `0c0c7d47` 网络切换刷新 DNS fallback | 不适用 | 归数据面：客户端 DNS fallback；无控制面 wire | 无 |
| 25 | `e2d2ca47` remove unused nmap code | 不适用 | 见 §1.4：删测试/旧 helper，不影响 legacy 编码 | 无 |
| 26 | `b5be2c0a` STUN XOR-MAPPED-ADDRESS 长度校验 | 不适用 | 归数据面：客户端 STUN 解析；本仓可另行做同构安全核对但不在本控制面任务内 | 无 |
| 27 | `23813bc3` approval prompt 布局 | 不适用 | 桌面 UI 布局；本仓无该界面 | 无 |
| 28 | `ab4b418b` profile name/prefix collision | 不适用 | 见 §5：本仓无 profilemanager/多 profile | 无 |
| 29 | `6219d955` fix flaky client tests | 不适用 | 官方客户端测试稳定性 | 无 |
| 30 | `c8fc8167` DNS EDE Prohibited failover / iOS fallback | 不适用 | 归数据面：客户端 DNS；iOS fallback 为本仓无的 iOS 面 | 无 |
| 31 | `07b02bc7` MDM policy 多组 key + force relay profile | 不适用 | 见 §5：本仓无 MDM/多 profile/桌面 CLI，且 force relay 无此模式 | 无 |
| 32 | `f7c530ff` close nmap store in tests | 不适用 | 测试资源清理 | 无 |
| 33 | `c3cbccca` proxy-access policy IDs（v0.84.1 backport） | 不适用 | 同 `4471042d`；本仓不读 FirewallRules/RoutesFirewallRules | 无 |
| 34 | `a055f4fb` group conversion fallback（v0.84.1 backport） | 不适用 | 同 `6f273450`；仅 account fallback 内容，不改 wire | 无 |
| 35 | `a52d438c` Linux ARM64 install script | 不适用 | 发布安装脚本，无客户端面 | 无 |
| 36 | `4471042d` proxy-access policy IDs unique | 不适用 | 见 §4：Base 图 policy/FW 标识变化，本仓不消费防火墙规则 | 无 |
| 37 | `c837c416` unowned-profile 拒绝文案 | 不适用 | 官方 profile CLI/文案；本仓无 profile | 无 |
| 38 | `6f273450` group conversion account fallback | 不适用 | 见 §1.2/§1.4：仅 fallback 建图内容；不改 Base wire | 无 |
| 39 | `ac0a6d56` grpc-go v1.85.0 Signal reconnect | 不适用 | 见 §3.2：Go gRPC channel idle/调用计数缺陷，本仓 tonic 重连循环结构不同 | 无 |
| 40 | `f242c932` remove legacy path from controller | 不适用 | 见 §1.2/§1.4：移除 account fallback，Base 仍走 data 路径 legacy 输出 | 无 |
| 41 | `c2f1cb2c` export agent-network access-log flattening | 不适用 | management 内部日志导出 helper | 无 |
| 42 | `18aa58f0` proxy status reports only on change | 不适用 | 见 §4：reverse proxy 内部状态/证书时间写入；`proxy_service.proto` 本仓未引入 | 无 |
| 43 | `f9f6bc56` hide embedded proxy peers accessible peers | 不适用 | 见 §4：只改 REST accessible-peers 响应 | 无 |
| 44 | `26daab47` VNC settings tab provider | 不适用 | 桌面 UI VNC tab（且与 v0.84.0 补丁等价） | 无 |
| 45 | `640a5376` coder/websocket bump | 不适用 | relay WebSocket 传输性能；本仓 relay 客户端自研，且非控制面协议 | 无 |
| 46 | `479746ff` iOS route prefixes once per map update | 不适用 | 归数据面：iOS route 公告批处理；本仓 ArkTS 系统路由接口机制不同 | 无 |
| 47 | `65894cd4` relay v2 auth response extension area | 不适用 | relay 数据面认证协议扩展（且 patch-equivalent 到基线已含内容）；本仓仅 peer-auth 开时走 v2 | 无 |
| 48 | `217a7320` h2c max frame size advertise | 不适用 | 见 §3.3：服务端监听参数；本仓 tonic 遵循 SETTINGS，无需设置 | 无 |
| 49 | `0569cf14` no-v6-overlay 时丢弃接口 IPv6 | 不适用 | 归数据面：Linux nftables/iptables 客户端防火墙；本仓不实现客户端防火墙 | 无 |
| 50 | `88c1ab20` no-v6-overlay 时跳过 routed IPv6 allowed IPs | 不适用 | 归数据面：客户端 route 管理；本仓 IPv6 overlay 默认关且自行处理 | 无 |
| 51 | `983b8258` SSH config 禁用自身认证方式 | 不适用 | 官方 SSH 客户端配置；本仓无 SSH 客户端 | 无 |
| 52 | `08b2ca2a` userspace firewall 丢弃 routed IP fragments | 不适用 | 归数据面：Linux userspace firewall；本仓无该面 | 无 |
| 53 | `94490580` 设备 filter 丢包保留读缓冲 | 不适用 | 归数据面：官方客户端 TUN/firewall 缓冲区（CVE 级修复），本仓 Rust 读路径不同 | 无 |
| 54 | `831f92af` IdP backfill test codespell | 不适用 | 管理端测试 | 无 |

**release note 中未在提交清单里的条目**：
- `v0.85.1` release note 的 **Breaking (Enterprise)**: “Event streaming, EDR and IdP sync integrations now refuse private and internal addresses… `NB_EVENT_STREAMING_ALLOW_PRIVATE_DESTINATIONS`…” —— 在 `v0.84.0..v0.85.2` 的 54 个提交里**没有对应提交**（`v0.85.0..v0.85.1` 的 6 个提交是 `e4e2c910`、`c9e671ec`、`8ddad71e`、`b638a443`、`88230613`、`27ae3fa4`，均非该主题；`git grep` v0.85.2 也未找到该环境变量）。它更可能来自 `netbird-server`/企业版独立仓库或发布流水线，本仓/本控制面不消费这些集成端点；列为**待核**（见 §8）。
- `v0.85.0` release note 的 Dashboard v2.101.0 条目是 dashboard 仓库的发布内容，不是本仓库提交；对本仓无面。
- `v0.85.0` “Removed the legacy network map code paths…” 对应的六个 sha 已列在上表（`f242c932`、`e2d2ca47`、`e6aa5a9d`、`21ad5d67`、`7bcafef5`、`d8a304a5`），归类见 §1.4；**不代表 legacy wire 被删**。
- `v0.85.1` “Support configuring post-quantum with ML-KEM via GUI client” 对应 `8ddad71e`（桌面设置，不适用）；`v0.85.1` 其余五条分别对应上表 `e4e2c910`、`c9e671ec`、`b638a443`、`88230613`、`27ae3fa4`。
- `v0.85.0` 其余客户端条目均能对应到上表：`1cbd780b`、`94490580`、`08b2ca2a`、`0569cf14`、`88c1ab20`、`aebfdc41`、`946e9d44`、`b5be2c0a`、`e420d96f`、`9e77c1e4`、`07b02bc7`、`c8fc8167`、`983b8258`、`ac0a6d56`、`0c0c7d47`、`a417181c`、`50db4766`、`9ca4e184`、`34d7bff7`、`e38bef83`、`26daab47`、`23813bc3`、`c837c416`、`ab4b418b`、`a52d438c`、`479746ff`、`f9f6bc56`、`c6e0765a`、`217a7320`、`65894cd4`、`640a5376`、`18aa58f0`、`c2f1cb2c`、`6219d955`、`f7c530ff`、`831f92af`。

---

## 7. 与上一轮（v0.81.4→v0.84.0）口径对比

- **无条件必跟进**：上一轮 0 条；本轮仍 **0 条**。头号 legacy 题没有变成断链：v0.85.2 仍对 Base peer 发 legacy 全量图（§1）。
- **条件必跟进**：上一轮唯一条件项是 peer-auth flag day（`--peer-auth-required` 在 Signal/Relay 开启后全断）；该条件项仍在（本区间未改变其默认关闭/flag 语义）。本轮**新增 1 条**：ML-KEM strict（`PQMLKEMMode=strict` 或对端 strict 开关），后果是本仓数据面与 strict 支持者对端无流量；不是管理/Signal 断链。
- **建议跟进/行为差距**：本区间没有新增“结构同构缺陷”；`e420d96f` 本仓已合规，`ac0a6d56`/`217a7320` 是 Go/服务端面，不构成新缺口。`c9e671ec` 是上游图内容变化（网络资源策略），不是本仓缺陷；记录供产品知悉。
- **上一轮不变量变化**：上一轮把“恒发 `syncMessageVersion=0` + 空 capabilities”当作两道独立保险；本轮确认 v0.85.2 已删除 capability 门（`SupportsComponentNetworkMap` 只在 `peer/peer.go:251-257` 定义，无 management 调用），故该不变量现在只剩版本声明一道门。建议把“恒发 0”的回归测试保留/加强，但本轮不修改代码。
- **pin**：上轮把 pin 抬到 v0.84.0；本轮若继续抬到 v0.85.2，需要处理两份 proto 副本的新增字段（仅 `1cbd780b`）和 `UPSTREAM_COMMIT`。`daemon.proto`/`proxy_service.proto` 不引入。

---

## 8. 待核清单

1. **v0.85.1 release note 的 Enterprise private-destination breaking change**：本仓库 v0.84.0..v0.85.2 历史与 v0.85.2 树中均无对应提交/环境变量；需要 `netbird-server`/企业版仓库或发布流水线证据才能归档。对本仓客户端控制面按现有证据为不适用（服务端集成 URL 策略）。
2. **ML-KEM strict 的真实互通**：本报告依据 `conn.presharedKey` 的 sentinel 与 management 能力门代码推断“strict 阻断数据面、permissive 回退经典”；尚未用真实 v0.85.2 strict 对端与本仓做联测。缺少证据：真实跨端互操作日志（WG handshake / 无流量状态）。
3. **Android v0.6.5 壳层**：`1cbd780b` 没有 Android/iOS 源码改动，v0.85.2 的 `client/android`/`client/ios` 也无 ML-KEM 引用；但 Android 发布 tag/壳层是否另加开关或 MDM 转发不在本克隆中，无法核实。缺 Android 应用仓库对应 tag。
4. **真实 >30 分钟断网后的 signal 重连**：代码路径与 grpc-go 缺陷不同构，但没有本仓真机/长时断网集成测试证据；建议用现有 signal session 测试框架加一条长时断网/重连用例（非本轮必改）。
5. **Base legacy 图内容差异**：本报告只做了代码路径与转换函数 diff（`shared/management/types` 零 diff、`ToSyncResponse` 仅新增 ML-KEM 字段）；未在真实账号 fixture 上对比 v0.84.0 与 v0.85.2 的 legacy 图内容（尤其 `c9e671ec` 的 network-resource source peers、`4471042d` 的 FirewallRules policy ID）。缺少证据：真实/合成 fixture 的图级 diff。

---

## 9. 关键证据速查

**上游**
- legacy 初始 Sync 分支：`v0.85.2 management/internals/shared/grpc/server.go:996-1005,1007-1028`。
- legacy 增量分支：`v0.85.2 management/internals/controllers/network_map/controller/controller.go:243-276`；生成函数 `:353-369,662-688`。
- 版本协商：`v0.85.2 shared/management/grpc/sync_message_versions.go:10-16,34-43,62-67`；meta 提取/覆盖：`v0.85.2 management/internals/shared/grpc/server.go:646-655`、`v0.85.2 management/server/peer/peer.go:313-332`。
- proto：`v0.85.2 shared/management/proto/management.proto:137-147,161-165,465-510`。
- 转换：`v0.85.2 shared/management/types/networkmap_components.go:141-217`、`v0.85.2 management/internals/shared/grpc/conversion.go:154-197`。
- 删除路径：`d8a304a5`（legacynmap/nmaptest）、`f242c932`（controller fallback）、`e6aa5a9d`、`e2d2ca47`、`7bcafef5`、`21ad5d67`。
- ML-KEM：`1cbd780b`；`v0.85.2 management/server/types/settings.go:91-93,223-294`、`v0.85.2 client/internal/pqkem/mode.go:6-32`、`v0.85.2 client/internal/peer/conn.go:1337-1351`、`v0.85.2 client/internal/engine.go:682-702,2189-2193,2228-2235`、`v0.85.2 client/internal/pqkem_adapter.go:219-230,299-314`。
- Signal：`e420d96f` / `v0.85.2 signal/server/peer_key.go:19-33`、`signal/server/signal.go:138-147,230-241`；`ac0a6d56` / `shared/signal/client/idle_outage_test.go:103-120`；`217a7320` / `management/internals/server/server.go:41-43,531-540`、`signal/cmd/run.go:45-47,341-347`。

**本仓（HEAD）**
- `syncMessageVersion=0` / 能力列表：`HEAD client/core/src/grpc.rs:1010-1029`（`..Default::default()`，`sync_message_version` 省略即 0；测试断言 `HEAD client/core/src/grpc.rs:1253`）。
- components 显式拒绝：`HEAD client/core/src/sync.rs:156-164`。
- legacy 消费字段：`HEAD client/core/src/network_map.rs:582-615`。
- signal key / 注册：`HEAD client/core/src/envelope.rs:149-153,182-193`、`HEAD client/core/src/signal.rs:888-899,1048-1068`；重连循环/看门狗：`HEAD client/core/src/signal.rs:1416-1630`；backoff：`HEAD client/core/src/backoff.rs:113-124`。
- tonic 端点（无 HTTP/2 frame 设置）：`HEAD client/core/src/grpc.rs:477-511`。
- 无 MDM / 无多 profile / 无 force relay：`HEAD docs/upstream/2026-11-30-v0.84.0/analysis-leftovers.md:134`、`HEAD docs/upstream/2026-11-30-v0.84.0/analysis-auth.md:148`、`HEAD client/core/src/peer_conn.rs:3127`。
