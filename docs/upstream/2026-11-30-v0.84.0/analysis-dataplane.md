# 数据面对照：NetBird v0.81.4 → v0.84.0（Peer 连接 / ICE / STUN / TURN / WG 设备 / iface / net / 网络监控）

- 基线 pin：v0.81.4 `7e791d3e`；对照终点：v0.84.0 `22eac80d`（11-27，latest）。
- 本仓：`/home/worker/work/base/netbird-harmonyos` HEAD `95615e2`（0.0.59），Rust 自研 client/core，**不用 wireguard-go**，WG 设备是 Rust 实现（`wg_device.rs`）。
- **只读分析**：未改任何受版本控制文件；未在 `refs/netbird` 内做会移动引用的操作。新增的外部克隆/缓存均在 `artifacts/upstream-eval-2026-11-30/`（`ice/`、`ice-compare.json`、`wg-compare.json`）。
- 结论口径（四选一，逐条带证据）：必跟进 / 建议跟进 / 可选 / 不适用。

## 0. 三行摘要

1. **两个 fork 的 pin 变化本身几乎不携带行为变更**：`netbirdio/ice` 6202be8→d0e5dfac 只有 1 个 commit，是**模块路径重命名**（pion/ice/v4 → netbirdio/ice/v4）+ CI 守卫；`netbirdio/wireguard-go` d2b1ce9→0de46b3 只有 2 个 commit = 同样的模块重命名 + **Go StdNetBind.Send 的 IPv6 地址池复用修复**（本仓 IPv4-only、WG 自研，两处都不触及）。两者都在 **v0.82.0** 进 go.mod。
2. **真正影响本仓的数据面行为变化只有 4 组**，全部落在「网络切换 / 断连后重连」这条线上：**#8288** desktop 网络切换不重启引擎（mux 跨 rebind 复用 + 忘掉 srflx 缓存 + 标记丢失的 P2P 路径提前转 relay）、**#7689** HA 路由对端选择改成延迟感知（EWMA + 噪声带，抑制抖动翻动）、**#8544** ICE 握手超时后重新武装 WG watcher、**#8178** 拆除时无条件回调 onDisconnected。
3. **本仓确认为同一结构缺陷的只有 1 条（必跟进）**：mux 槽被 `arm_mux_from_wg_socket` **整体替换**时，已注册会话仍持有旧 `Arc<IceMux>`（旧 dup fd），新 mux 里没有它们的 ufrag 注册；上游 #8288 的修法恰恰是把 mux 保留、只换底层 socket（`UpdateConn`）。其余为建议跟进 / 可选 / 不适用。

| 分类 | 条数 |
| --- | --- |
| 必跟进 | 1 |
| 建议跟进 | 3 |
| 可选 | 2 |
| 不适用（含「已核查无影响」） | 11 |
| 本域「无变化」（负证据） | 3 组 |

---

## 1. 总表

| # | 上游变更 | 版本 / PR | 影响面 | 本仓对应 | 分类 | 证据（上游 / 本仓） | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| D1 | **mux 跨 rebind 复用 + 换底层 socket 不丢注册**：`UniversalUDPMuxDefault.UpdateConn(conn)`、`UDPConn` 改成可换 `net.PacketConn` 的包装（`mu`+`conn`），`ICEBind.Close` 不再置 `udpMux=nil`，`createOrUpdateMux` 改走 `UpdateConn` 而不是新建 mux | v0.84.0 **#8288**（`b2990a68`，11-18） | ICE 会话 / mux 生命周期；WG 重开 socket 后 P2P 是否还能用 | **同结构缺陷**：`ice_mux.rs:385-406` 会话按 id+ufrag 注册在**某一个** mux 实例上；`ice_session.rs:1121` 会话持有 `mux: Arc<IceMux>`；`peer_conn.rs:2173-2203` 的 `arm_mux_from_wg_socket` 每次 `IceMux::adopt` **新建** mux 并 `replace` 槽位，旧 mux 因 Arc 仍活着、仍在旧 fd 上跑 reader，新 mux 无该 ufrag 注册 | **必跟跟进** | 上游 `client/iface/udpmux/universal.go:113-200`（`UpdateConn`/`ForgetMappings`/`forgetMappingsLocked`）、`client/iface/bind/ice_bind.go:132-140`（「The mux is kept…」）、`:306-316`（`s.udpMux.UpdateConn(muxConn)`）；本仓 `ice_mux.rs:385`、`ice_session.rs:1121`、`peer_conn.rs:2190-2195` | `arm_mux_from_wg_socket` 在 `replaced==true` 时**要么迁移注册、要么把所有会话拆掉**（后者在 1 行内即可安全实现，与本仓「网络变化就拆会话重协商」的既有策略一致）。触发窗口见 §4-U1 |
| D2 | 网络切换路径**忘掉 srflx 映射**：`udpMux.ForgetMappings()`，`forgetMappingsLocked` 关闭 waiter 并清空 `xorMappedMap` | v0.84.0 **#8288** | STUN srflx 候选正确性（旧 NAT 映射会过期） | `ice_mux.rs:284-285` 有同一张 `xor: HashMap<MappedAddr, XorEntry>` + 25 s TTL（banner `ice_mux.rs:18-19` 自述对齐 `universal.go:28-31/218-270`），**没有任何 forget/clear 入口**；`peer_conn.rs:4042` `restart_for_network_change` 只拆会话 + 复位 guard，不碰缓存 | **建议跟进** | 上游 `universal.go:184-200` + 唯一调用点 `client/internal/network_change.go:204`；本仓 `ice_mux.rs:284-285,359,612-676`、`peer_conn.rs:4042-4049` | 给 `IceMux` 加 `forget_xor_mappings()`（顺带关掉 waiter，语义同上游），在 `restart_for_network_change` 里调用。**注意**：若外壳在切换时换了 WG socket，则 mux 本就会重建、缓存随之消失（见 §4-U2），此时本条降级为「文档对齐」 |
| D3 | **HA 路由对端选择改成延迟感知**：`worker_ice.go` 新增 `latencySampler`（EWMA α=0.15、4 s 采样、MAD 偏差、`LatencySample{Latency,Noise}`、切 pair 时重置并按 rtt/2 播种噪声），`status.go` 新增 `RouterState.LatencyNoise`/`clearLatency()`/`routerLatencyNotifyThreshold=5 ms`；routemanager 侧用「差值 > 噪声带」判优、并抑制会重置连接的切换 | v0.82.0 **#7689**（`f6294960`，10-13） | 多 HA 路由对端场景下的选路质量与防抖（客户端本地决策，无线上影响） | 本仓**有** HA 选路但**不保留延迟**：`wg_device.rs:1840`「for every managed net pick ONE routing peer」；`connector.rs:4813`、`:11117` 明写「No latency and no state-change timestamp: neither is retained」；`ice_session.rs:1893,2034` 只把 `rtt_ms` 放进事件流，不落到 peer 状态 | **建议跟进** | 上游 `client/internal/peer/worker_ice.go:682-740`（`latencySampler.observe/sample`）、`client/internal/peer/status.go:52-60,120-127,1137-1165`；本仓 `wg_device.rs:1840`、`connector.rs:4813`、`ice_session.rs:1893,1914,2034-2040` | 若要 HA 行为对齐官方：会话层把选中的 pair RTT 汇成 EWMA+噪声带并落到 peer 状态，选路改「差值 > 噪声」。若短期不做，明确记为「HA 选路不感知延迟」的已知差距（当前选路只看可用性/顺序） |
| D4 | ICE 握手超时后**重新武装 WG watcher**：watcher goroutine 超时退出但 `conn.wgWatcher` 残留，转 relay 的 fallback 因「已有一个」不再启动新 watcher → relay 路径无监督；修法 = 超时即 `dropWgWatcher()`，ICE→relay 切换时 `enableWgWatcherIfNeeded(now)` | v0.84.0 **#8544**（`2148b849`，11-17） | WG 握手超时 → relay 回退后的活性监督 | 本仓**没有** wgWatcher 机制：`peer_conn.rs` 全库无 handshake-timeout watchdog（`grep handshake` 只命中注释里的上游 handshaker 引用），relay 切换由 carrier 接管（`wg_device.rs` 的 carrier attach/takeover） | **不适用** | 上游 `client/internal/peer/conn.go:516/711/882-900`；本仓 `peer_conn.rs`（无命中）、`wg_device.rs:1312-1350` | 无动作。**但**「relay 路径上的活性监督」本仓由 carrier 承担，建议在 relay 域评估一次（§5 未核实 U4） |
| D5 | 拆除时**无条件**回调 `onDisconnected`（原来只在 `evalStatus()==StatusConnected` 时） | v0.82.0 **#8178**（`10e34090`，10-13） | 状态/清理语义（对端状态、endpoint 清账） | 本仓 `peer_conn.rs` 的拆除路径自行发布状态事件（`status_events.rs`），无同名回调契约 | **可选** | 上游 `conn.go:344`→v0.84.0 `conn.go:355`；本仓 `status_events.rs`、`peer_conn.rs:4075-4083`（`drop_session(...,"physical-network-change")`） | 无动作；若日后出现「未连通的 peer 拆除后状态残留」，回看这条 |
| D6 | **网络切换不再重启引擎**（desktop）：`networkmonitor.Listen(ctx, baseline)→(Change, err)` 重写（NextHops 快照比对、ChangeUp/Down/Interface/Gateway/Wake/Unknown、离线态 `offlineCheckNextHops`）、新增 `client/internal/network_change.go`（`actionRestart/actionRedial/actionWait/actionNone`、控制面 redial ≤30 s、`NB_DISABLE_NETWORK_CHANGE_REDIAL` 回退） | v0.84.0 **#8288** | 断网/切网的整体恢复策略 | 本仓**不走这条**：变化检测在外壳（`connector_physical_network_changed`，`connector.rs:6664`），核心的反应是 `restart_for_network_change`（拆**所有**会话 + guard 复位到 800 ms）+ 管理/signal/relay 重拨；可用性另有 `connector_network_available`（`lib.rs:101`，对齐 `SetNetworkAvailable`） | **不适用**（检测层）/ **建议跟进** 见 D7 | 上游 `client/internal/networkmonitor/monitor.go:1-240`、`change.go`、`underlay_linux.go`、`client/internal/network_change.go`；本仓 `connector.rs:6664-6698`、`peer_conn.rs:4042-4049`、`lib.rs:101` | 检测层不动（HarmonyOS 由 App 报网络变化）；引擎侧反应见 D7 |
| D7 | 同 D6 的**引擎侧**：变化后只重建控制面 + 保留引擎/设备，P2P 会话不整体拆；只有「探明失效」的 P2P 路径才打标记、等 relay 回来再切 | v0.84.0 #8288 | 切网期间连通性中断时长、relay/P2P 收敛 | 本仓选择拆掉全部会话重协商（`peer_conn.rs:4042` 注释自己写明这是既有语义：候选端口已不存在）。功能上可用，但每次切网都消耗一整轮 OFFER/ANSWER+check | **建议跟进** | 上游 `conn.go:709-800`（`OnUnderlayChanged`/`underlayMark.verdict`/`p2pPathLost`，`p2pPathLost` 把非 host 候选与地址已消失的 host 候选判为死）、`network_change.go:196-240`；本仓 `peer_conn.rs:4042-4049` | 不建议照搬（本仓 socket 由外壳喂、生命周期不同）。**可选中间态**：切换时若旧选中 pair 的本地候选是 host 且该地址仍在本机，则可保留会话（对应 `p2pPathLost` 的另一半），否则才拆。是否值得做取决于真机切网实测的收敛时间（§5-U5） |
| D8 | 两个 fork 的 pin 变化（见 §2、§3） | v0.82.0（`go.mod`） | 依赖形态 | 本仓不用这两个 fork 的实现（ICE 自研 `ice.rs`/`ice_session.rs`/`ice_mux.rs`，WG 用 boringtun + 自研设备） | **不适用** | 上游 `git diff v0.81.4 v0.82.0 -- go.mod`：`+github.com/netbirdio/ice/v4 v4.0.0-20261021152109-d0e5dfacb548`、`+github.com/netbirdio/wireguard-go v0.0.0-20261021152105-0de46b309cdb`，删两条 `replace`；v0.82.0→v0.83.0、v0.83.0→v0.84.0 两段 go.mod 无相关变化 | 无动作 |
| D9 | fork 的**自定义 STUN 属性 0x8100（AttrCandidatePairID）+ 候选行 `cid` 扩展**（线上可见，但**两个 pin 都有**，不是 0.82–0.84 的增量） | 冻结于 6202be8（v0.81.4 pin） | STUN 报文 / 候选行解析的容错 | 本仓**已显式处理**：`ice_session.rs:592-604` 注释直接点名「a trailer past FP (the official ice v4 candidate-pair id 0x8100) … never parsed」，`parse_stun` 在 `:605` 起；`stun.rs:178-210` 未知属性跳过；`ice.rs:365-386` 候选行未知扩展 key+value 成对跳过（`cid` 被吃掉的正是这条路径，`_value =>` 分支在 `:380`） | **不适用（已核查无影响）** | 上游 fork `candidatepair.go:127-131`（`sendSTUN` 每条都 `msg.Add(AttrCandidatePairID,…)`）、`stun_addon.go:11`、`extension_candidate_pair_id.go:10`；消费端 `client/iface/udpmux/mux.go:401-424` 快路径 + `:455-468` ufrag 回退；本仓 `ice_session.rs:592-604,694`、`ice.rs:365-386` | 无动作。**不要**去掉 `_ => {}` 的容错，也**不要**去实现 0x8100（官方 mux 有 ufrag 回退，不实现不掉线） |
| D10 | 候选选择/优先级、role 争夺、ufrag/pwd、sessionId、relay/TURN 协商、MO-Agent、ufrag 重启：**两个 pin 之间无任何变化** | — | 协商语义 | — | **不适用（负证据）** | `git diff v0.81.4 v0.84.0 -- client/internal/peer/`：只有 import 行（`peer/ice/agent.go`、`peer/ice/config.go`、`peer/signaler.go`、`peer/guard/ice_monitor.go` 各 1 行）、`handshaker.go` 1 行注释（"Agent"→"client"） | 无动作 |
| D11 | 超时/keepalive/MTU 常量：**无变化**（`DefaultMTU`、guard 的 3 次预算/800 ms/小时档、ICE 超时全未动） | — | — | 本仓 `connector.rs:5198`（MTU 语义）、`peer_conn.rs` guard 常量 | **不适用（负证据）** | 在 6 个在范围路径的整段 diff 内 `grep -iE 'mtu|timeout|interval|keepalive'` → 仅测试文件的 `SetReadDeadline`、`wgbackend.CreateTUN` 改名、`UDPConn` 新增的 `SetDeadline` 透传；无业务常量改动 | 无动作 |
| D12 | `client/net/sockbuffer*.go`：relay 数据面 UDP socket 收发缓冲抬到 **7 MiB**（`NB_WGPROXY_SOCKET_BUFFER`，`SO_RCVBUFFORCE` 优先，Linux only，只增不减） | v0.84.0 **#6774**（`85a95009`，11-16） | 高码率 relayed WG 吞吐 | 本仓 relay 数据面不是「Linux 内核 WG 用户态代理的 UDP socket」，而是 relay 协议帧 + WebSocket（`relay_client.rs`、`relay.rs`）；全仓无 `SO_RCVBUF/SO_SNDBUF` 调用 | **不适用** | 上游 `client/net/sockbuffer.go:1-56`、`sockbuffer_linux.go:1-83`、`sockbuffer_others.go`；本仓 `relay_client.rs`、`relay.rs` | 无动作。若真机 relay 吞吐受限，先量（relay 帧路径的瓶颈不在内核 UDP 缓冲） |
| D13 | `client/internal/stdnet/stdnet.go`：IPv6 解析改用 `"ip"`（A+AAAA）以免空 AAAA 触发 search-domain 重试，并 `firstOfFamily` 过滤族别 | v0.84.0（同 #8288 批） | 主机名解析（relay/STUN/TURN 主机） | 本仓 IPv4-only（`config.rs:35`、`ice.rs:128-130`、`management.rs:638` 均声明不支持 IPv6），不做 AAAA 查询 | **不适用** | 上游 `stdnet.go:113-145`；本仓 `ice.rs:128-130,438`、`config.rs:35` | 无动作 |
| D14 | `client/iface/wgbackend/*` 新包（`Device`/`TUN`/`StdNetBind`/`ControlFns`…），`iface/device/*`、`iface/configurer/usp.go`、`iface/device.go` 全量改引用 | v0.82.0 **#8280**（`abf50e3a`，10-22，"Remove the replace directives"） | 无行为变化（纯包重组） | 本仓不用 Go 设备层 | **不适用** | `git diff` 命中全部是 `wgconn.X`/`device.X`→`wgbackend.X` 与 import 重排；`renewable_tun.go`、`device_kernel_unix.go`、`device_windows.go` 均无逻辑改动 | 无动作 |
| D15 | `client/system/*`：硬件 UUID（`hardware_uuid.go`，过滤 OEM 占位值，`Info.SystemHardwareUUID`）、`ServerVNCAllowed`、deviceName 空串回退主机名 | v0.84.0 **#8541**（`5edc2657`）等 | 身份元数据 / 设备名（`PeerSystemMeta`） | 属身份域（另行评估）；与数据面无交叉 | **不适用** | 上游 `client/system/hardware_uuid.go:1-26`、`info.go:60-75,173-180`、`static_info_update_windows.go` | 交给身份/元数据域 |
| D16 | `client/internal/peer/status.go` 其余改动：`routerSnapshot{seq}` + `StatusChangeSubscription.deliver(snapshot, block)` 丢弃过期快照、`PublishEvent` 返回 `delivered`、`HasEventSubscribers`（给 VNC 审批用） | v0.84.0（#7689 批 + VNC #6170 批） | 状态分发正确性 / UI 订阅 | 本仓 `status_events.rs`（边沿触发发布，合并唤醒）+ `connector_status` 有 `status_revision` 边沿号 | **可选** | 上游 `status.go:190-206,1335-1390,1393-1440`；本仓 `status_events.rs`、`lib.rs:97`（`status_revision`） | 无动作（本仓已有等价的「只发边沿」机制，但无 router 快照订阅面，因为无 HA 延迟字段） |
| D17 | `client/iface/iface.go`/`device/*` 的 iOS/Windows 专有改动（关闭 5 s 超时、`net_darwin.go` 15 行 socket 选项、`usp_windows.go`） | v0.84.0 | 平台专有 | 与 HarmonyOS 无关 | **不适用** | `iface_close_test.go`（`TestWGIface_CloseKeepsOSOwnedInterface`，iOS）、`client/net/net_darwin.go` | 无动作 |

---

## 2. fork 差异摘要①：`netbirdio/ice`（6202be8 → d0e5dfacb548）

**查证方式**：`curl -s 'https://api.github.com/repos/netbirdio/ice/compare/6202be8...d0e5dfacb548'`（HTTP 200，完整未截断，已存 `artifacts/upstream-eval-2026-11-30/ice-compare.json`；`status=ahead, ahead_by=1, behind_by=0, total_commits=1`），并浅克隆 `--depth 400 --filter=blob:none --branch master` 到 `artifacts/upstream-eval-2026-11-30/ice` 做 `git show` 复核。

### 2.1 两个 pin 之间（v0.81.4 → v0.84.0）的**全部**差异：1 个 commit，9 个文件，**零行为变更**

| 文件 | ± | 内容 |
| --- | --- | --- |
| `go.mod` | +1/-1 | `module github.com/pion/ice/v4` → `module github.com/netbirdio/ice/v4` |
| `agent.go` `gather.go` `errors.go` `internal/taskloop/taskloop.go` `agent_test.go` `examples/ping-pong/main.go` | 各 1-2 行 | 仅 import 路径改名 |
| `README.md` | +2/-4 | 徽章链接 |
| `.github/workflows/module-path.yaml` | +34 | 新增 CI：go.mod 必须是 netbird 路径、禁止残留 `github.com/pion/ice/v4` import |

commit：`d0e5dfacb548 2026-10-21 "Rename module to github.com/netbirdio/ice/v4 (#2)"`。
**结论**：v0.82.0 把 `replace github.com/pion/ice/v4 => github.com/netbirdio/ice/v4 6202be846b51` 换成直接 require `netbirdio/ice/v4 v4.0.0-20261021152109-d0e5dfacb548`，**同一个 fork、同一份代码**，只是把「借壳 pion 模块名」改成「自己的模块名」。对本仓：**不适用**（D8）。

### 2.2 netbird 在 pion 之上自己改了什么（**两个 pin 都有**，是本域最有参考价值的「上游 ICE 行为偏离点」）

按 fork master 的 netbird 自有 commit（`git log`）：

| commit | 主题 | 行为含义 | 本仓是否同构 |
| --- | --- | --- | --- |
| `6202be8` **v4 stun routing (#5)** | 新增自定义属性 **0x8100 `AttrCandidatePairID`**：`Agent.sendSTUN` 对**每一条**发出的 STUN 都 `msg.Add(0x8100, "<localCandID>:<remoteCandID>")`（`candidatepair.go:127-131`）；收到 Binding Request 时若带该属性，用它给推导出的 prflx 候选**指定候选 ID**（`agent.go:1158-1170`）；候选行新增 `cid` 扩展（`extension_candidate_pair_id.go`）；`UnmarshalCandidate` 从扩展里恢复 candidateID（`candidate_base.go:792-860`）；`String()` 末尾多打印 id | ① 线上 STUN 报文**多一条 comprehension-required(0x8000 位) 属性**；② 候选行**多一个 `cid <id>` 扩展**；③ 该属性官方自己用于「prflx 与源候选对齐」，官方 mux 用它做**快速路由**，无该属性则回退 ufrag 路由（`client/iface/udpmux/mux.go:401-424` → `:455-468`） | **已对齐容错**：`ice_session.rs:592-604` 明确「FP 之后的 0x8100 trailer 永不解析」，`ice.rs:365-386` 未知候选扩展成对跳过。**不需**实现（ufrag 回退仍在） |
| `bc851c5` + `e72a50f` **add latency (#1)** | `CandidatePair` 增 `latency`/`lastBindingRequest`/`lastBindingTransactionID`；`sendBindingRequest` 打点、成功响应回填 RTT；新回调 `OnSuccessfulBindingResponse`；`GetSelectedCandidatePair` 带 latency；**`checkKeepalive` 增加第三个条件** `time.Since(selectedPair.lastBindingRequest) > keepaliveInterval` —— 即**即使有数据流量也照发 consent 绑定请求**（为了持续测 RTT）；`onSelectedCandidatePairChange` 只在**选中 pair 的**绑定响应上触发 | ① 官方对端在**已连通、有业务流量**时仍每 ~2 s 发一条 Binding Request（本仓必须能持续应答）；② 延迟数据来自 consent 检查，不额外打洞 | 本仓：`ice_session.rs:1860-1920` 有入向请求处理与 `rtt_ms` 统计，`selected_pair` 之后的行为见 §5-U3；**持续应答能力已有**（`inbound_reqs`/`inbound_ok` 计数器）。RTT **不落 peer 状态**（D3） |
| `3be7f17` | `TransactionID` 具名类型 | 重构 | — |
| `cb8a47a` | TCPMux 内存占用收敛 | 本仓无 TCP mux（`ice.rs` 只做 udp4） | 不适用 |
| `ab18a94` | mdns v0.0.12（修 racy resolution） | 本仓不做 mDNS 候选（`ice.rs` 只 host+srflx） | 不适用 |
| `426799a` **Update to the latest upstream version (#4)** | 把 pion/ice v4 全量同步进 fork（`candidate_base.go` +692、`agent.go` 842 行等，绝大多数是跟随 upstream） | 跟随 pion v4；不是 netbird 自定义语义 | — |

**明确「没有」改的**：role 冲突（controlling/controlled 仍然就是 pion 的 tie-breaker + `UseCandidate` 规则）、ufrag/pwd 生成与轮换、keepalive 间隔常量、断连/失败判定阈值、relay/TURN 协商、MO-Agent（fork 未启用）。→ 本仓这些方面与「官方 ICE 的语义」之间没有因 fork 产生的偏离。

## 3. fork 差异摘要②：`netbirdio/wireguard-go`（d2b1ce9 → 0de46b3）

**查证方式**：同一路径的 GitHub compare（HTTP 200，已存 `wg-compare.json`；`ahead_by=2, behind_by=0, total_commits=2`，36 个文件）。

| commit | 内容 | 语义 |
| --- | --- | --- |
| `0de46b309cdb` **2026-10-21** "Rename module to github.com/netbirdio/wireguard-go (#9)" | 32 个文件仅 import 路径 `golang.zx2c4.com/wireguard*` → `github.com/netbirdio/wireguard-go*`，`go.mod` 1 行，`device/uapi.go`、`tun/*`、`ipc/*` 无逻辑改动 | 模块改名（与 ice 同批，配合 netbird 删 `replace`） |
| `bd0cb75a3d` **2026-10-16** "conn: fix IPv6 address corruption in StdNetBind.Send() (#24)" | `conn/bind_std.go:383-393`：把 `copy(ua.IP, as16[:])` 改成**先** `ua.IP = ua.IP[:16]` **再** copy（IPv4 分支同理 `:4`） | 从 `udpAddrPool` 取出的 `net.UDPAddr` 若 `IP` 切片长度不足 16，先 copy 会**写越界/写不全**（`copy` 只写 min(len)），随后 `ua.IP[:16]` 再切片就会拿到被截断/污染的地址 → IPv6 目的地址错乱。修法是先扩张切片再 copy。**纯 Go `StdNetBind` 的池化复用问题** |

**对本仓**：本仓不用 wireguard-go，WG 设备是 Rust（`wg_device.rs`，boringtun 握手）；发送路径自己构造 `sockaddr_in`（`sys::sockaddr_in::new`，IPv4 固定 4 字节），且**全仓 IPv4-only**（`config.rs:35`、`ice.rs:128-130`）。IPv6 分支根本不存在 → **不适用**（D8）。唯一可迁移的教训：「复用池化地址缓冲时，先把切片长度定下来再 copy」，本仓对应结构（`host_sockets.rs`/`ice_mux.rs` 的 `MappedAddr` 值类型）是定长 `[u8;4]`，无同类风险。

---

## 4. 「必须人工决定」清单

- **M1（对应 D1，最高优先）**：`connector_ice_mux_arm` 在会话仍在时被外壳再次调用（`replaced==true`）会发生什么？现状是：旧 mux 因会话的 `Arc` 存活、继续在旧 dup fd 上收发；新 mux 无这些会话的 ufrag 注册，入向 STUN 落到新 mux 的 `stun_unknown` 计数里被丢弃。三个可选处置：
  1. **拆会话**（`arm_mux_from_wg_socket` 检测 `replaced` 后调用 `stop_all()`-等价物）——最小、最安全，与本仓「切网就重协商」哲学一致，代价是一次 OFFER/ANSWER；
  2. **迁移注册**（把旧 mux 的 `by_ufrag`/`sessions` 搬到新 mux）——贴近上游 `UpdateConn` 的意图，但要处理旧 fd 上在途 waiter 与 reader 线程；
  3. **保持 mux、只换 fd**（照抄上游 `UpdateConn`）——本仓 fd 由 `OwnedFd` 独占持有，需要把 `Inner.fd` 换成可替换字段并重跑 reader 的 poll，改动面最大。
  需要先回答的是：**外壳在什么时序上重新喂 WG socket 并重新 arm mux**（§5-U1）。若两者总在「已 stop_all」之后发生，本条可降级为文档说明。
- **M2（对应 D7）**：切网时是否要放弃「拆全部会话」策略？D7 的中间态（本地候选是 host 且地址仍存在则保留会话）能显著缩短切网收敛，但会引入「保留了一个其实已经死的 pair」的风险，需要真机切网实测数据支撑（§5-U5）。**默认建议：本轮不动**，只把它记成已知差距。
- **M3（对应 D3）**：是否现在补「HA 选路延迟感知」。上游 #7689 是完整闭环（采样 → EWMA+噪声 → 选路 → 抑制重置连接的切换），本仓缺的是第一环（不保留延迟，`connector.rs:4813` 明写）。若近期要支持「同一网络多个 HA 路由对端」的生产场景，这一环是质量门槛；否则记为已知差距。
- **M4（对应 D2）**：`ForgetMappings` 是否要补，取决于 **M1/U2 的答案**：若切网时 WG socket 总会被替换（mux 重建），缓存自然失效，本条只需在 `ice_mux.rs` banner 里注一句「本仓以重建 mux 代替上游的 ForgetMappings」；若 socket 保持（Linux 式 wildcard socket 存活），则必须补 `forget_xor_mappings()`。

---

## 5. 「未核实项」清单

- **U1（阻塞 M1）**：外壳（ArkTS 侧，不在本仓）在网络切换 / 受控重建（N8 `recreate`）后，是否以及何时调用 `connector_wg_socket_feed` → `connector_ice_mux_arm`；调用时是否有在跑的 ICE 会话。本仓内只有 `connector.rs:8048` 一个 `arm_mux_from_wg_socket` 调用点（NAPI 导出），核心自身不在切网路径上重新 arm（`physical_network_changed` 不含 re-arm）。**核法**：读外壳仓库 / 真机抓 `N5e_ICE|mux-arm|…|replaced=` 日志与 `physical network changed` 的先后顺序。
- **U2（阻塞 M4）**：切网时 WG 外层 socket 是否重建。本仓 `physical_network_changed`（`connector.rs:6664`）只清 pending socket 供给、不碰 `wg` 设备；`wg.rs:1778` 提到「candidate addresses after the physical network changes」。若沿用同一 fd，则以 D2 的缓存陈旧问题成立。
- **U3**：本仓 ICE 会话在**已选中 pair 之后**是否持续发 consent 检查（官方 fork 的 keepalive 现在总会发 Binding Request 以测 RTT，见 §2.2）。`ice_session.rs` 有 `rtt_ms` 与 pair 状态机，但本次未逐行确认选中后的定时行为；若要评估「官方对端在我们静默时会不会判我们死」，需专门读 `ice_session.rs` 的 keepalive/consent 段。
- **U4**：D4 的「relay 路径活性监督」在本仓由 carrier 承担（`wg_device.rs` 的 carrier attach/takeover/direct_restore）；本次未评估 carrier 是否覆盖上游 wgWatcher 的全部职责（握手超时 → 转 relay → relay 上继续看门狗）。属 relay 域，建议转交。
- **U5**：真机切网收敛时间（Wi-Fi↔蜂窝）当前是「拆全部会话 + 800 ms 首跳 + 一整轮 ICE」，没有实测数字。D7 的取舍需要它。
- **U6**：`#8288` 的 `underlay_linux.go`（netlink 读默认路由）与 `offline_nexthops_*`、`check_change_linux.go` 我只做了定性阅读（属于「本仓把检测放外壳」的对照结论），未逐行核对；若日后 HarmonyOS 侧要自建 underlay 监控，需要重读这三个文件。
- **U7**：`client/net/sockbuffer` 判为不适用是基于「本仓 relay 数据面不是内核 WG 用户态 UDP socket」。若后续 relay 走 UDP/QUIC（`relay_client.rs` 目前对 `quic://` 是 typed `UnsupportedUrl`），该结论要重审。

---

## 6. 口径与复现

```sh
# fork 差异（权威来源，含完整 files[].patch）
curl -s 'https://api.github.com/repos/netbirdio/ice/compare/6202be8...d0e5dfacb548'          # ahead_by=1
curl -s 'https://api.github.com/repos/netbirdio/wireguard-go/compare/d2b1ce9bfee9...0de46b309cdb'  # ahead_by=2
# 兜底/深查（已执行）
git clone --depth 400 --filter=blob:none --single-branch --branch master https://github.com/netbirdio/ice \
  artifacts/upstream-eval-2026-11-30/ice && git -C artifacts/upstream-eval-2026-11-30/ice log --oneline -20

# 上游本域文件（/artifacts/upstream-eval-2026-11-30/netbird 内）
git diff --numstat v0.81.4 v0.84.0 -- client/internal/peer client/iface client/net client/system \
    client/internal/networkmonitor client/internal/stdnet
git log --format='%h %cI %s' -S'UpdateConn'        v0.84.0 -- client/iface/udpmux/     # #8288
git log --format='%h %cI %s' -S'OnUnderlayChanged' v0.84.0 -- client/                 # #8288
git log --format='%h %cI %s' -S'LatencyNoise'      v0.84.0 -- client/ shared/         # #7689
git log --format='%h %cI %s' -S'dropWgWatcher'     v0.84.0 -- client/internal/peer/   # #8544
git diff v0.81.4 v0.82.0 -- go.mod | grep -E 'ice|wireguard-go'                       # 两个 pin 在 v0.82.0

# 本仓对照
grep -n 'register_session\|unregister_session\|get_xor_mapped_addr' client/core/src/ice_mux.rs
grep -n 'mux: Arc' client/core/src/ice_session.rs
grep -n 'arm_mux_from_wg_socket' -A 32 client/core/src/peer_conn.rs
grep -n 'restart_for_network_change' -A 8 client/core/src/peer_conn.rs
```

**已知局限**：① 本报告只覆盖任务划定的 6 个上游路径 + 两个 fork；`client/internal/routemanager`（#7689 的另一半：选路侧抑制会重置连接的切换）不在范围内，D3 只写了 peer/status 侧；② `client/netevents/sweep`（网络变化后清扫陈旧 socket）经 `git diff` 确认 **v0.81.4 与 v0.84.0 完全相同**，故未展开；③ 上游 release 分支与 main 非祖先关系，版本归属用「release-<tag>.md 的 PR 列表 + `git log -S` 的提交日期」双重定位（#7689/#8178/#8280 → v0.82.0；#8288/#8544/#6774/#8541 → v0.84.0）。
