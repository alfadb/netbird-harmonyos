# 遗留 5 条「尚未裁决」评估 — 做不做的建议

> 对象：主仓 `/home/worker/work/base/netbird-harmonyos` @ HEAD `bd98899`（0.0.64）；上游 `netbird` 克隆含全历史/tag，移动端为 `ios-client`、`android-client` 克隆。
> 方法：只读 git（`git -C <clone> show/log/merge-base`）与 `git show HEAD:<路径>` 读本仓受版本控制版本；**未读工作区未提交版本**，未改任何受版本控制文件，未触碰 `refs/netbird`。
> 分级词沿用：无条件必跟进 / 条件必跟进 / 建议跟进 / 行为差距（可选） / 不适用 / 待核。
> 行号：本仓为 HEAD 行号；上游为 v0.84.0 / v0.85.2 或指定 commit 树的行号；移动端为对应仓库 HEAD/tag 行号。

**先纠正一条输入前提（影响第 1 条）**：`mobile-core-items-triage.md` 说 #7716 的 ICE 修复「同内容以 #7716 合入」——核对结果不成立。main 上的 `7d0f1596`（#7716）是单父提交，树差异**只有** `client/ios/NetBirdSDK/connection_listener.go(+test)`（50+/9-）。ICE 修复实际在 `fix/ios-network-reconnection` 分支提交上：`bb94f30cb`（网络登记清理）、`d729f6c89`（sweep 有界）、`3cb3be16b`（回调所有权）、`49895df89`（过期清理/关机死锁）、`f0973fc26`（endpoint 发布所有权）。用 `git merge-base --is-ancestor` 逐一对 `v0.84.0/v0.84.1/v0.85.0/v0.85.2`、当前 main `33f2be5`、Android pin `01185ba3/e1b317a4/1cbd780b`、iOS pin `cb7ca8ef/772d0b86/72d4da4a/6219d955/57695b25` 全部为**非祖先**；`33f2be5:client/internal/peer/conn.go:496` 仍是旧签名 `onICEConnectionIsReady(priority, iceConnInfo)`。即：**官方 v0.84.0/v0.85.2 与官方移动端 v0.4.2 最终发布都没有带这些 ICE 修复**；只有开发分支上有。

## 1. 汇总表

| 条目 | 上游改了什么（一句） | 本仓现状（一句） | 分级 | 建议动作 |
| --- | --- | --- | --- | --- |
| 1. `7d0f1596` #7716（ICE 过期/关闭、已退役 endpoint 发布） | 分支上修 ICE 代理替换后的旧回调、关机死锁、网络变更登记/sweep 泄漏，并在替换代理前退役旧 endpoint；**这些修复未合入 main，也不在任何 release/移动端 pin**（main 的 7d0f1596 只改 iOS listener） | 单线程 ICE 编排 + 每 peer 一个 `IceSession`，结构上没有旧代理回调/关机等锁；唯一差别是「跟随即远端重启」换会话时未回收旧 WG endpoint | 行为差距（可选） | 可不做；若做只补「远端重启时退役旧 endpoint + 单测」，其余 4 个子问题本仓无同类缺陷 |
| 2. `d56e6fc5` #7546（对端列表通知合并） | 每次 peer 变化都 `go listener.OnPeersListChanged` → 每 listener 一个交付 goroutine + capacity-1 合并为最新计数 | 已有等价实现：`status_events::edge` capacity-1 合并 + 非阻塞 NAPI 唤醒，壳只订阅一次并同步读当前状态 | 不适用（已等价） | 无动作 |
| 3. `5433e921` #8098（不可达 relay） | OpenConn 不再持 `relayClientMu` 跨 foreign relay 拨号；迟到的断连通知不误删已重连/仍在拨号的 track | foreign relay 表按实例代际管理，持锁段只做非阻塞 `RelayClient::start`，拨号在 worker；迟到通知带实例 id，只关同实例 | 不适用（已等价） | 无动作（保留现有代际测试即可） |
| 4. Rosenpass 弃用提示（iOS #254 / Android #295） | 在**已有** Rosenpass 开关旁加「已弃用，未来可能移除」文案，功能保留；v0.85.0 用 ML-KEM 取代 | 本仓根本没有 Rosenpass 设置/开关/能力，仅有 proto 字段与注释；没有可挂弃用提示的 UI | 不适用 | 无动作；将来做后量子直接做 ML-KEM，不引入 Rosenpass 开关 |
| 5. 关于页显示内嵌 core 版本（iOS #239/#241） | 从 core 子模块 tag 派生 `<tag>+<sha>` 并嵌入 SDK，iOS About 显示 `Version` 与 `Core` 两行 | About 只显示 App 版本；core 是 Rust（crate 0.1.0），`UPSTREAM_COMMIT` 是上游协议 pin、当前未暴露给壳层，壳也不调用 NAPI `version` | 行为差距（可选） | 不建议照搬 About 显示；若支持需要，仅在诊断/日志暴露「core 0.1.0 + 上游对齐 v0.84.0 短 hash」 |

## 2. 逐条详述

### 2.1 `7d0f1596` #7716 — ICE 过期与关闭、已退役 ICE endpoint 的发布

**上游改了什么**
- 合入 main 的部分只有 iOS：`7d0f1596` 改 `client/ios/NetBirdSDK/connection_listener.go(+test)`，把连接状态变化转发给移动端 listener；ICE 修复留在分支（见上）。
- 分支修复的根因与前后：
  - **旧代理回调污染新会话**（`3cb3be16b`）：v0.84.0 的 `WorkerICE.OnNewOffer` 关旧 agent 时，旧 agent 的 Closed 回调会再进 `closeAgent`/`onICEStateDisconnected`（`v0.84.0:worker_ice.go:382,667-669`）；新代码在 `conn.mu -> muxAgent` 同一锁序下校验 `w.agent == agent`，只有 owning agent 能拆会话/发断开（分支 `f0973fc26:worker_ice.go:376-405`），且替换前先退役旧 endpoint（`:123-130`）。
  - **关机死锁**（`49895df89`）：`Conn.Close` 持 `conn.mu` 等 `conn.wg.Wait()`，握手回调需要 `conn.mu` 才能退出；新加 `lifecycleMu` 并在等待前释放 `mu`（分支 `f0973fc26:conn.go:104-105,299-306`），`OnNewOffer` 在 ctx 取消后直接返回（`:107`）。
  - **网络变更登记/sweep 泄漏**（`bb94f30cb`、`d729f6c89`）：「网络过期」指 netevents 登记清理；旧代码依赖 ICE 回调才关 agent，无回调就漏关，sweep 每次 mark 重置定时器可被连续切网饿死；新代码由 teardown 函数无条件释放，定时器不重置。
  - **退役 endpoint 的发布校验**（`f0973fc26`）：`onICEConnectionIsReady` 改为接收 source/agent，校验 `conn.workerICE==source && source.agent==agent`，否则关闭 stale conn 不落配（分支 `conn.go:424-448`）；`closeAgent` 若 wasConnected 也统一通知断开/退役（`worker_ice.go:394-404`）。

**本仓有没有同类缺陷/差距**
- **无旧代理回调缺陷**：本仓是单线程编排器，每 peer 只有一个 `IceSession`；`drain_events` 只从当前 `peer.session` 取事件（`HEAD client/core/src/peer_conn.rs:3822-3955`），换会话时 `peer.session=None` 直接 Drop 旧会话并关闭其 dup socket（`ice_session.rs:2334-2351,2366-2380`）；没有 Go 那种异步 agent 回调，旧会话不可能在新会话之后发布 endpoint。
- **无关机死锁**：`ConnectorHandle::stop` 只置 stop 标志、abort worker、`stop_all` 并同步收尾（`HEAD client/core/src/connector.rs:9025-9074`），`stop_all` 只是 `session.stop()`+清队列（`peer_conn.rs:4092-4108`），不等待需要同一把锁的回调线程；ICE 泵按 stop 标志退出（`connector.rs:9322-9386`）。
- **无登记/sweep 泄漏**：`physical_network_changed` 调 `restart_for_network_change` 同步拆掉所有会话并回收 endpoint（`connector.rs:8839-8871` → `peer_conn.rs:4061-4068`），每次切网立即生效，没有延迟 sweep 可被饿死。
- **唯一差距（远端重启换会话时不退役旧 endpoint）**：Offer/Answer 的远端 session id 变化分支仅 `peer.session=None`、丢 gather、清状态（`peer_conn.rs:2540-2552,2688-2698`），**没清** `endpoint_applied`/`selected_remote`，也**没调** `wg.recycle_endpoint`；而本地拆会话路径 `drop_session` 会做（`peer_conn.rs:3974-3993`，回收实现 `wg_device.rs:3078-3096`）。上游 release 行为是旧 agent 关时由 Closed 回调 `onICEStateDisconnected` 退役（`v0.84.0:worker_ice.go:667-669`），分支另有 `TestICEReplacementRetiresOldEndpointBeforeNewAgent` 断言「先退役旧 endpoint 再建新 agent」。

**不做的后果**：默认配置不会断连/报错。远端重启后的重新协商窗口（最长约 12 s Checking 预算）内，WG 仍把包发往旧 ICE 地址；若旧地址失效只是白发包，若仍可达可能继续走旧路径，待新 `SelectedPair` 落配或 `Failed`/`Disconnected` 后覆盖/回收。严重度低，无安全泄密（WireGuard 加密），只影响短暂路径干净度。

**分级**：行为差距（可选）。理由：上游这些修复本身未发布，唯一可落地的差距很小且不影响兼容；其余 4 个子问题本仓结构上已规避。

**若建议做**：目标 — 跟随即远端重启（Offer/Answer 的 session id 变化）时，在丢弃旧会话的同一下文里退役旧 direct endpoint，与 `drop_session` 一致。落点 — `client/core/src/peer_conn.rs`（`handle_signal_with_session_id` 两个 renegotiate 分支，建议抽一个「retire old endpoint」小 helper）。验收 — 单测：先选中 pair 并落配 → 收到带新 session id 的 Offer/Answer → 旧 endpoint 被回收、`endpoint_applied=false`、`selected_remote=None`、状态不再 Connected；同 id 重复 Offer 不触发回收；随后新 `SelectedPair` 能重新落配。现有 `remote_session_id_change_rebuilds_once_and_keeps_the_local_id`（`peer_conn.rs:6861`）保持通过。

### 2.2 `d56e6fc5` #7546 — 对端列表通知合并

**上游改了什么**
- 文件：`client/internal/peer/notifier.go`（+60/-8，含测试）。修复前 `peerListChanged` 每次变化 `go listener.OnPeersListChanged(numOfPeers)`；重连风暴时每次 peer 状态变化都起一个 goroutine 调平台 listener，在 JNI 里钉住上百 OS 线程并让 UI 从各线程回调引擎。
- 修复后：每个 listener 一个交付 goroutine（`notifier.go:187-193`），`peerListWake` 是 capacity-1 channel（`:205-213`），多次 pending 合并为「最新计数」（`:215-233`），listener 替换/移除时停旧交付器（`:64-84`）。

**本仓现状**
- 已有等价实现（甚至更统一）：`HEAD client/core/src/status_events.rs:100-121` 的 `edge()` 用 `WAKE_PENDING.swap(true)` 做 capacity-1 合并，只在拿到 token 时调一次壳的唤醒钩子；不创建线程/goroutine，唤醒是 NAPI threadsafe 的非阻塞调用，交付点再 `wake_consumed()`（`:87`）释放 token；`set_wake` 安装/摘除钩子（`:75`）。
- 壳侧只订阅一次（`HEAD client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets:7450-7466`），唤醒回调 `statusEdgeWake` 在 ArkTS 线程同步读当前状态并发布（`:7492-7504`），不按 peer 变化创建任务/线程；5 s 心跳仍作为兜底保留。
- 结论：不存在「每次 peer 变化起一个 goroutine → 线程爆炸」的同类缺陷；本仓合并粒度覆盖所有渲染状态边沿（`connector.rs:2793,2813,3361,3452`、`peer_conn.rs:2304,3020`、`relay_client.rs:1435,2500`、`wg_device.rs:3150,3180,3203,3548,3783,3956,3971`），同一窗口只投递一次。

**不做的后果**：无。本仓现在的行为已经是修复后的「合并 + 单次唤醒」，重连风暴不会因通知路径产生 thread-per-change。

**分级**：不适用（已等价）。理由：缺陷形态不存在，行为已对齐上游修复后语义。

**若建议做**：无立项；保留现有 `status_events` 测试与 `napi_connector_status_subscribe` 端到端测试（`napi.rs:1537-1594`）作为回归。

### 2.3 `5433e921` #8098 — 不可达 relay 不再扰动其他 relay

**上游改了什么**
- 文件：`shared/relay/client/manager.go`（+26/-9，含两个回归测试）。
- 修复前：`OpenConn` 整个函数持 `relayClientMu`（含 foreign relay 拨号）；`onServerDisconnected` 需要同一把写锁，一个不可达 relay 的 dial 会让本节点所有 relay 操作排队到超时。routing peer 上会把无关 relay 的断连处理拖过一个完整 dial 超时，等驱逐跑时 track 已被重建，于是删掉仍在工作的客户端，下一次 OpenConn 又建重复连接；relay 对重复 peer ID 会关旧连接，连带拆掉所有经它的 relayed channel。
- 修复后：`OpenConn` 在 `relayClientMu` 下只取 home client 引用后立即释放，再拨号（`5433e921:manager.go:169-186`）；`evictForeignRelay` 不再只按地址删 track，而是跳过 `relayClient == nil`（拨号中）与 `client.Ready()`（已重连）的项（`:400-418`）；`isForeignServer` 改为显式传入 home client（`:444`）。

**本仓现状**
- **没有「持全局 relay 锁跨拨号」的形态**：本仓 `RelayCarrier::foreign_client`（`HEAD client/core/src/connector.rs:5696-5772`）在 `lifecycle` + `foreign` 锁内只做表查询、`RelayClient::start` 与 `tokio::spawn`；`RelayClient::start` 只校验配置、建 channel/Shared 并 `tokio::spawn(worker_main)` 后返回（`relay_client.rs:1643-1677`），**没有网络 I/O**，真实拨号在 worker 里。`ensure_lane` 的 `open_conn(&pid).await` 在锁外（`connector.rs:5510-5578`），不可达 relay 只会占住它自己的 worker，不阻塞其他 relay/lane。
- **迟到断连通知不误删**：`foreign_relay_pump` 在退出时带实例身份调 `carrier.foreign_ended(&url, id)`（`connector.rs:6518-6545`），`foreign_ended` → `close_foreign(url, Some(id))` 先比对 `entry.id`，不匹配就什么都不做（`:5833-5870,5893-5895`）。这覆盖上游「按地址删 track 删掉已重连/已替换实例」的根因（本仓 #8605 已落地，`docs/release/0.0.60/RELEASE.md:22`）。
- **拨号中/死实例**：本仓 track 只在 `start` 返回后插入，不存在 `relayClient == nil` 的窗口；命中非 `Dead`（Connecting/Ready）即复用（`:5711-5719`），命中 `Dead` 先走 `close_foreign` 再新建（`:5720-5727`），比上游的 `Ready()` 判定更严。相关回归在 `connector.rs:23654`（dead entry 替换）与 `:23744`（stale exit 不驱逐替换实例）。
- 残余注意（非缺陷）：`foreign_client` 仍持两把锁调用 `start_relay_client`；当前该函数全程非阻塞，但将来若在里面加入同步配置/解析 I/O，会重现上游「锁跨长操作」形态，属维护约束。

**不做的后果**：无。默认配置下本仓不会因一个不可达 relay 卡住其他 relay 操作；也没有会误删重连客户端的地址式驱逐。

**分级**：不适用（已等价）。理由：上游两个根因（锁跨 dial、无身份/就绪判定的驱逐）在本仓都不存在，且已有代际身份测试。

**若建议做**：无立项；保留 `dead_foreign_entry_is_replaced_instead_of_reused`、`stale_foreign_exit_notice_cannot_evict_the_replacement` 两个回归测试作为守护。

### 2.4 Rosenpass 弃用提示（iOS v0.4.2 #254 / Android v0.6.4 #295）

**上游改了什么**
- 只是 UI 文案：iOS `6fd9041b` 在 `AdvancedView.swift` 的 Rosenpass section footer 加 `Deprecated: Rosenpass support may be removed in a future release.`（`6fd9041b:NetBird/Source/App/Views/AdvancedView.swift:109-117`），TV 设置副标题同步改；Android `a868fa01` 在 `fragment_advanced.xml` 已有 Rosenpass 开关下加副标题字符串（各语言 strings）。功能（开关/宽松模式）保持可用。
- 背景：Rosenpass 将被弃用，上游 v0.85.0 用 ML-KEM 取代（本仓 C10 的 `1cbd780b`，已另案为条件必跟进）。

**本仓现状**
- **没有可挂提示的功能面**：壳层 `client/entry/src/main/ets` grep `rosenpass` 0 命中；设置页的 section 只有「服务器配置 / 后台保活 / IPv6 / 关于 / 诊断日志 / 状态与路由 / 应用」（`HEAD Index.ets:7155-7232`），没有 Rosenpass 开关或高级安全设置。core 侧只有两处注释（`signal.rs:160,1024`），`RosenpassConfig`/`rosenpassEnabled` 无消费（`docs/upstream/2026-11-30-v0.84.0/our-client-inventory.md:235`；wire 字段仅存在于 proto：`management.proto:219-220`、`signalexchange.proto:63-64,85-88`）。
- 本仓也没有任何后量子密钥交换/PSK 设置（core grep `mlkem/pqkem` 0 命中），所以不存在「用户已经在用 Rosenpass、需要提示迁移」的对象。

**不做的后果**：无用户影响。不会出现「隐藏弃用能力仍被推荐」的问题，因为我们根本没有暴露该能力；也不影响与对端互操作（不协商 Rosenpass）。

**分级**：不适用。理由：本仓无 Rosenpass 设置项/能力，加弃用提示等于先新增一个功能再把它标成弃用，是本末倒置。

**若建议做**：无立项。将来如做后量子，直接按 C10 方向做 ML-KEM（上游 `1cbd780b`），不要引入 Rosenpass 开关。

### 2.5 关于页显示内嵌 core 版本（iOS v0.4.2 #239/#241）

**上游改了什么**
- `fa7e01e`（#239）把 Android 的 `get_version()` 移植到 `build-go-lib.sh`：从 core 子模块稳定 release tag 派生 `tag`（HEAD 正好在 tag）、`<tag>+<short sha>`（tag 之后）或 `dev-<sha>`/`ci-<sha>`（本地/CI 无 tag），通过 `-ldflags -X .../version.version=$version` 编进 SDK（`fa7e01e:build-go-lib.sh:64-102,155,167`）；`38abcfb`（#241）修 release 分支 tag 的派生（不是 main 祖先的 tag 也要选对）。
- SDK 用 `GoClientVersion()` 返回该版本（`v0.84.0:client/ios/NetBirdSDK/version.go:10-12`）；iOS About 显示 `Version <appVersion>` 与 `Core <goVersion>` 两行（`ios-client HEAD:NetBird/Source/App/Views/AboutView.swift:25-29,100-107`）。

**本仓现状（core 版本怎么暴露给壳层）**
- **没有 NAPI/常量把 core 版本或 `UPSTREAM_COMMIT` 传到 ArkTS**：`UPSTREAM_COMMIT` 是 Rust 常量（`HEAD client/core/src/grpc.rs:124`、`management.rs:74`、`connector.rs:163`），当前只被文档/注释引用（`grpc.rs:628`、`signal.rs:14`、`envelope.rs:14`），没有进入任何 JSON/状态文档或 NAPI 导出。
- NAPI 有一个 `version`（`napi.rs:207`），返回**硬编码** `{"name":"netbird_core","version":"0.1.0","boringtun":"0.7.1","channel":"..."}`（`napi.rs:1627-1631`）；壳层从未调用它（`client/entry/src/main/ets` grep `core.version`/`.version(` 0 命中）。
- **关于页读什么**：读 HarmonyOS `bundleManager.getBundleInfoForSelfSync` 的 `versionName`/`versionCode`（`HEAD Index.ets:2118-2129`），显示「版本」「版本号」两行（`:7171-7183`），`versionText()` 也只用这两个值（`:3058-3064`）。上报给管理端的 `netbird_version` 也是 App 版本（`NetBirdVpnExtensionAbility.ets:3247`、`NetBirdConnector.ets:732-737`），不是 core 版本。
- core 自身 crate 版本是 `0.1.0`（`client/core/Cargo.toml:27`），与上游 pin 无关。

**显示 UPSTREAM_COMMIT 对用户有没有意义**
- **作为「Core 版本」没有意义，反而误导**：`UPSTREAM_COMMIT = 22eac80ddc…` 是上游 NetBird v0.84.0 的提交 hash，是本仓协议/行为对齐的参考锚点，不是本仓 core 的构建版本，也不是本仓 App 发布版本。用户看到 `Core 22eac80` 会误以为本仓内嵌官方 NetBird core 该版本；而这个 hash 对排障也没有「哪次构建」的区分度（0.0.60–0.0.64 间 pin 可能变也可能不变）。
- **有限价值在诊断面**：对支持/排障，`core 0.1.0 + 上游对齐 v0.84.0 (22eac80)` 能说明「这套 Rust 核心按哪个上游语义实现」，但更适合放诊断日志/导出的环境信息，不是关于页的用户可见主信息。

**不做的后果**：无兼容/功能影响；只是与官方 iOS About 少一行信息。支持排障目前仍可通过 App 版本反查 pin（`docs/upstream/README.md` / 版本发布记录），只是多一步。

**分级**：行为差距（可选）。理由：官方有该行、本仓无，但「内嵌 core 版本」在本仓语义不成立；只具可选的诊断价值。

**若建议做**：目标 — 给支持排障一个诚实的版本标识，不伪装成官方 core 版本。落点 —（最小）`client/core/src/napi.rs` 的 `version` 改为返回 `env!("CARGO_PKG_VERSION")` 与上游 pin（短 hash），并/或在状态文档尾加字段；壳层如需展示，放在诊断/日志或关于页以「上游对齐 v0.84.0（22eac80）」措辞，不叫 Core 版本；**不建议**直接把 40 位 `UPSTREAM_COMMIT` 原样显示。验收 — NAPI/状态 JSON 出现 core=0.1.0 与 upstream=v0.84.0/短 hash；关于页若显示则文案明确是「上游对齐」；旧壳收到缺字段时降级不报错；单测钉住字段与降级。若产品不要求，可不做。

## 3. 建议立项清单（按价值排序）

**本轮无「无条件必跟进 / 条件必跟进 / 建议跟进」项。** 以下仅两个可选、低价值项：

1. **（可选，唯一有代码动作的）远端 ICE 重启时退役旧 direct endpoint**
   - 落点：`client/core/src/peer_conn.rs`（`handle_signal_with_session_id` 的 Offer/Answer 两个 session-id 变化分支，抽 helper 复用 `drop_session` 的退役语义）。
   - 目标：跟随即远端重启换会话时，旧 endpoint 与新会话的丢弃在同一拍原子退役，不再等新 `SelectedPair` 覆盖或 `Failed` 回收。
   - 验收：新增单测——先 `SelectedPair` 落配，再送带新 remote session id 的 Offer 与 Answer，断言 `endpoint_applied=false`、`selected_remote=None`、`wg` 收到一次 `recycle_endpoint`；同 id 重复 Offer 不回收；随后新 `SelectedPair` 能重新落配；既有 `remote_session_id_change_rebuilds_once_and_keeps_the_local_id`、`legacy_remote_without_session_id_keeps_the_credential_change_criterion` 通过。
   - 备注：上游该修复未发布（仅分支），不做的风险低。

2. **（可选，诊断增强）把 core 版本与上游对齐 pin 暴露为诊断信息，不照搬 About 的 Core 行**
   - 落点：`client/core/src/napi.rs`（`version` 改为编译期真实值 + 上游 pin 短 hash）；可选 `connector.rs` 状态文档尾增字段；壳层仅在诊断日志/关于页以「上游对齐」措辞展示。
   - 目标：排障时能区分「哪版 Rust core + 对齐哪个上游版本」，且不误导为官方 Go core 版本。
   - 验收：NAPI `version` 返回 `netbird_core` 版本 0.1.0 与 upstream 短 hash；壳层不解析/不调用时旧行为不变；若关于页展示，文案明确标注「上游对齐」；单测覆盖 JSON 形状与壳侧缺字段降级。

**明确不立项**：第 2、3、4 条（本仓已等价或无该功能面）；第 1 条其余 4 个子问题（无同类缺陷）。

## 4. 未核实项

1. **上游为何丢弃 #7716 的 ICE 分支修复**：只能证实它们不在 main/v0.84.0–v0.85.2/任何移动端 pin 中，未查上游 GitHub issue/PR 评论（本任务只读本地 git 克隆，未抓网页），无法判断是回炉、遗漏还是被后续方案替代。
2. **远端重启窗口保留旧 endpoint 的实际用户影响**：只从代码推导为「短暂白发包/可能沿用旧路径」，未做真机或双端联调验证（尤其是旧地址仍可达时是否会出现路径回退）。
3. **本仓 `foreign_client` 持两把锁调用 `start_relay_client` 的时序**：已确认当前 `RelayClient::start` 非阻塞（只 spawn），但未对「大量 foreign relay 同时拨号 + 管理端换 relay」做压力测试；若将来 `start_relay_client` 引入同步 I/O 需重新评审锁范围。
4. **壳层状态唤醒在重连风暴下的 ArkTS/N-API 实际投递次数**：核心侧已代码确认 capacity-1 合并且不创建线程，但未在真机上统计 NAPI 线程安全函数的实际回调次数（本任务不跑真机）。
5. **关于页是否要加「上游对齐」信息**属产品决策：技术证据已给出（`UPSTREAM_COMMIT` 未暴露、NAPI `version` 硬编码且壳不调用），但产品是否需要在用户可见处展示未定。
