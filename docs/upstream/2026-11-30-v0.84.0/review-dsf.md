# 独立交叉复核（评审席 dsf）：NetBird v0.81.4 → v0.84.0

> 只读复核。未改动任何受版本控制文件；未在 `refs/netbird` 内 checkout/pull/fetch/reset。
> 上游证据一律为独立克隆 `/home/worker/work/base/netbird-harmonyos/artifacts/upstream-eval-2026-11-30/netbird`
> 中 `git show <tag>:<path>` 的行号；本仓证据为 HEAD `95615e2`（0.0.59）的行号。
> 六份分析和 inventory 只当材料；每条结论均回到代码读过。主会话的 12 条级别只是待复核输入。

## 0. 结论摘要

| # | 主张 | 主会话 | dsf 复核 | 我的级别 |
| --- | --- | --- | --- | --- |
| 1 | peer-auth 条件必跟进 | 🔴 | ✅ 实质成立（路径要改） | 🔴 条件必跟进（同意） |
| 2 | signal 注册期探针同构 | 🟠 | ✅ 成立 | 🟠 **必跟进（无条件）** |
| 3 | relay 写路径无超时同构 | 🟠 | ⚠️ 半成立：无超时真，因果链假 | 🟡 建议跟进 |
| 4 | sync PermissionDenied 归成 auth | 🟠 | ✅ 分类分歧真；两条归因要改 | 🟠 建议跟进 |
| 5 | HA 选路无延迟维度 | 🟡 | ✅ 成立 | 🟡 建议跟进 |
| 6 | DNS 组无总预算 | 🟡 | ✅ 成立 | 🟡 建议跟进 |
| 7 | srflx 缓存切网不清 | 🟡 | ⚠️ 事实真、风险被 mux 重建吸收 | ⚪ 文档对齐 |
| 8 | foreign relay 不判 Dead | 🟡 | ✅ 成立 | 🟡 可选/低危 |
| 9 | mux 替换后整体重协商 | ⚪ | ❌ 作为缺陷推翻（C1 的"效率差距"也偏重） | ⚪ 非缺口 |
| 10 | 两条不变量无测试 | ⚪ | ✅ 成立 | 🟡 建议跟进（pin 抬升前置） |
| 11 | 文档过期 | ⚪ | ⚠️ 模块已实现但从未接线，文档对产品行为仍准确 | ⚪ 文档 |
| 12 | 证书姿态/exit 接线/sysHardwareUUID | ⚪ | ✅ 成立（均为"不做也不破"） | ⚪ 可选 |

- **C1**：主会话对（dataplane 的"会话成孤儿/必跟进"是错的）。但主会话的"效率差距"仍偏高：生产切网路径里会话在 mux 替换之前就已被拆掉，`drop_stale_mux_sessions` 几乎不会对活会话开火 → 判"非缺口/未来优化"。
- **C2**：主会话对。而且理由比它给的更强：`min(server, peer)` 协商本身就是主门（`server.go:994-1005`、`controller.go:274-285/425-436`），capability 门（`account_components.go:35` → `peer.go:251-253`）是第二重独立保险；字段是 proto3 `int32`（非 optional），本仓恒发 0 ⇒ management 侧永远读成 Base。
- 抽查 4 条"不适用"：2 条错、2 条对（§3）。
- 漏网（相对 12 条）：U4 已核实为真实分歧（tonic 4MiB vs 上游 16MiB，大账号风险）；#8288 的 underlay→relay 标记（analysis-dataplane D7）没进 12 条；其余候选逐条归类见 §4。
- pin：**建议抬到 v0.84.0 作为参考基线**，但必须作为独立一步、且明确"抬 pin ≠ 支持 peer-auth"（§6）。

---

## 1. 逐条核实

### 1. peer-auth（#8493/#8745，v0.84.0）✅ 条件必跟进

上游（先纠正路径：v0.84.0 里是 `management/internals/shared/grpc/`，不是 `management/server/grpc/`）：

- `management/internals/shared/grpc/peer_auth.go:14-26` `loginAuthPubKey`：没有 key 或长度 ≠ 32 ⇒ 返回空；`:32-47` `relayCredentials`：`authToken != nil` ⇒ **只返回 authToken、relayToken=nil**，否则才发 legacy relay token。
- `management/internals/shared/grpc/token_mgr.go:163-170` `GenerateAuthToken`：`m.peerAuth == nil || keys.AuthPubKey == ""` ⇒ `(nil,nil)`（peerAuth 是 management 的签名密钥，不是 peer 的）。
- `management/internals/shared/grpc/server.go:889`（Login）、`:983`（initial Sync）两处都调 `relayCredentials`，`:905`、`:1028` 用 `setAuthToken` 注入 `NetbirdConfig.authToken(7)`；`:356` `SetupRefresh(peerAuthKeys(peer))` 把同一把 key 带进刷新。
- `relay/cmd/root.go:60` `PeerAuthRequired`、`:64-74` 校验（`--auth-secret` 与它互斥）、`:139` flag；**signal 也有同一个 flag**（`signal/cmd/run.go:397`），不只是 relay；signal 的 `--peer-auth-public-keys` 未配置时是"忽略凭据"，relay 未配置时是"拒绝出示者"（`root.go:137` 文案）。

本仓：

- `client/core/src/grpc.rs:646-655` `build_login_request`：`PeerKeys{ssh_pub_key, wg_pub_key}`，**无 auth_pub_key**（本仓 proto 副本是 v0.81.4，字段 3 根本不存在）。
- `client/core/src/network_map.rs:239-241,434-437` 只解码 `RelayConfig.token_payload/token_signature`；`NetbirdConfig.authToken(7)` 是未知字段，prost 丢弃。
- `client/core/src/connector.rs:2460-2479` `relay_apply`：`AuthToken::from_management(&relay.token_payload, &relay.token_signature)` 失败即 `return`（不更新、不重试）→ 中继放弃。

结论：默认配置下自洽且兼容（management 只对"报了 authPubKey 的 peer"发绑定 token；我们不报 ⇒ 继续发 legacy token）。但一旦运维在 signal/relay 上开 `--peer-auth-required`，本仓 **同时失去 signal 与 relay**。主会话"不可半做"的判断正确，原因已用 `relayCredentials`+`relay_apply` 两段代码独立确认。

### 2. Signal 注册期探针（#8380，v0.83.0）✅ 成立

上游：

- v0.83.0 `shared/signal/client/grpc.go:41-49`（`defaultRegistrationTimeout=10s`、`defaultRegistrationProbeInterval=3s`、注释点名 AWS ALB 扣留响应头）、`:328-346` `connect`（`stopProbes := c.probeUntilRegistered(ctx)` 后再 `awaitRegistration`）、`:348-374` `probeUntilRegistered`（3s ticker → `sendReceiveProbe`）、`:376-391` `awaitRegistration`（`stream.Header()` + 10s timer，**timer 只包等待不包流**）。
- v0.84.0 同样机制在 `:44-50`、`:394-420`、`:422-437`（主会话引的 398-421 是 v0.84.0 行号，PR 归属 v0.83.0，`git tag --contains d23f6315` → v0.83.0 起）。

本仓：

- `client/core/src/signal.rs:519-561` `register()`：`tokio::time::timeout(self.request_timeout, self.stub.connect_stream(request))`，然后只查 `x-wiretrustee-peer-registered` 头；**注册等待期间零出帧**。
- `client/core/src/signal.rs:1197-1204` `PendingStream`：`poll_next` 恒 `Poll::Pending`（设计上不发流内帧，服务端也不读）。
- 已有的 `client/core/src/signal.rs:675-688` `send_heartbeat()` 是可复用的原语；注册成功后的接收看门狗（`:1074`、`:1120`，30s 静默触发）已在用，缺的只是**注册窗口**这段。

同构判定（我实读，不是转述）：两边都是"等 header + 请求体不出帧"；上游补的最小动作就是注册窗口里每 3s 一个自寻址 HEARTBEAT（unary Send，走同一条 HTTP/2 连接，服务端原路转发）。本仓的 `send_heartbeat` 语义与 `shared/signal/client/grpc.go:682-689` 的探针帧一致。**级别我要抬到"必跟进"**：它不是条件性的，任何"按 host 缓冲 gRPC 响应头"的 L7 代理都会让本仓永久注册不上（全部 signal 用例的前置），而且改动小、可测试。

### 3. Relay 写路径无超时（#8675，v0.84.0）⚠️ 半成立（因果链错）

上游：`65da2b40`。客户端 dialer 与 relay 服务端 listener 都给写加**一个可复用定时器**，默认 `10s`；超时的动作是**关连接**（`closeOnWriteTimeout`），不是直接取消写——写被释放靠连接关闭（`shared/relay/client/dialer/{ws,quic}/conn.go`、`relay/server/listener/{ws,quic}/conn.go`）。

本仓（实读后纠正）：

- `client/core/src/relay_client.rs:2398-2440` `reader_loop` 里 `write_owned(&mut ws,...).await`，底层 `ws.rs:794-806` `send_frame` → `write_all`（`ws.rs:848`），**无任何写超时**。这点成立。
- 但 `send_io`（`:2466-2475`）是 **`try_send`**：队列满只 `outbound_dropped += 1` 然后返回 `Ok`，**不阻塞**。所以"run_session 阻塞在 send_io → IO_CAP(256) 满 → 35s 判死分支走不到"**被代码推翻**：会话循环照常跑，35s（`:166` `KEEPALIVE_TIMEOUT`）仍会在 `clock.sleep_until(deadline)` 分支触发。
- 真实缺陷是另一个（也值得修）：写卡住 ⇒ `reader_loop` 任务永久停在 `write_owned`；会话 35s 判死后只 `drop(io_tx)`（`:2382`），**没有任何人 abort/回收 reader 任务**；`stop` 路径的 2s fuse（`:1933-1939`）只包 `run_session` 的 join。结果：静默断网正好卡在一次写时，泄漏 1 个 task + 1 枚 socket（peer 侧连接也永远不关）。`GracefulClose` 分支 `:2313-2315` 的 `ack_rx.await` 同样只能靠外层 2s fuse 兜底。

结论：缺陷类别对（写无界），后果与触发路径要按上面改；主会话的"35s 判死走不到"是错的。

### 4. Sync 路径 PermissionDenied 归成 auth（#8382 说法要改）✅ 分类分歧真

上游：`client/internal/connect.go`（不是 `client/internal/engine/connect.go`）：

- `:402-411` 登录 `PermissionDenied` ⇒ `state.Set(StatusNeedsLogin)` + `backoff.Permanent` + `runCancel`；
- `:568-585` 整个 connect operation 的 `PermissionDenied` 也 ⇒ `StatusNeedsLogin`；`:276-281` 的 defer 保证只有 NeedsLogin 不被重置成 Idle。

本仓：

- `client/core/src/grpc.rs:271-300` `map_grpc_status`：`Unauthenticated|PermissionDenied → Auth`。
- `client/core/src/sync.rs:100-109` `SyncStreamError::from_management`：`Auth → Fatal`；`:394-395` `run_events` 遇 `Auth` 直接 `return Err`。
- `client/core/src/connector.rs:7432-7440`：`Auth` ⇒ `record_error` + `ConnEvent::FatalError`（`ErrorClass::Auth`，`connector.rs:300-320`），**不转 needs-login**。
- 壳层：`NetBirdUiModel.ets:1423-1425` 对 `auth` 文案是"设备未注册或 Setup Key 无效…"；`Index.ets:3564-3566` `loginRequired()` 只认 `NEEDS_LOGIN_CLASS`。
- 登录路径本来是对的：`connector.rs:7261-7275` `needs_login()` + `is_login_needed`（3/7），并有测试 `:10296-10319`。**缺的只是 sync 路径同样的转换**。

两条归因纠正（重要）：

1. **不是本区间引入的分歧**。v0.81.4 的 `management/server/peer.go:1084-1085` 在 `SyncPeer` 里就对过期 peer 返回 `NewPeerLoginExpiredError` → `mapError` → `PermissionDenied`（`management/internals/shared/grpc/server.go:561-582`，基线即此）。v0.84.0 新增的是 `CheckPeerMaySync`（`server.go:349-354`，`:1165-1216`），把检查挪到"流已建立、首帧已发之后"，因此过期可以在**已建好的流上**以 RST 形式出现（analysis-auth D5 把它判"不适用/分类未变"，错）。
2. **`#8382` 与本条的归类无关**。`cb5b630b` 是服务端建图内容加固（过期 peer / blocked user / resource-policy-only router 的裁剪 + `PeerCompact.login_expired=15`）。它改了生产 legacy 图的构造（`shared/management/types/networkmap_components.go:141-217`：`OfflinePeers` 从 `expiredPeers` 改成 `addNetworksRoutingPeers` 的返回值，`:1029-1057` 仍把过期 peer 收集进 offline），**wire 结构不变**；本仓读 legacy 图只会看到"内容更安全"，不会因此收到 7。主会话把 #8382 挂在本条后面是错的。

### 5. HA 选路无延迟维度（#7689/#8192，v0.82.0）✅ 成立

上游：`client/internal/routemanager/client/client.go:32-72`（`latencySwitchMinGain=20ms`、`latencySwitchGainPercent=20`、`latencyNoiseSigmas=4`、`latencySwitchMinDwell=30s`、`routeReevalInterval=30s`、`unmeasuredLatencyHold=30s`、`unknownLatency=10s`）、`:113-220` 候选比较（connected→metric→relayed→latency）、`:609-640` relayed 宽限；`env.go:27` `defaultRelayedSwitchDelay=30s`。`git tag --contains` 两 commit 都含 v0.82.0。

本仓：`client/core/src/wg_device.rs:1841-1925` `rebuild_route_overlay`：过滤过期 → 活会话优先 → metric → 公钥，**无延迟项**（注释 `:1682-1689` 自述"minimal form"）；`connector.rs:4813-4820`、`:11117-11125` 明写"不保留延迟，不发明"；`ice_session.rs:1893-1896` 算出的 rtt 只放进 `IceEvent::SelectedPair`（`:2034-2038`），没有任何地方留存。成立。

### 6. DNS 组无总预算（#8643，v0.84.0）✅ 成立

上游：`client/internal/dns/upstream.go:92-107`（`UpstreamTimeout=4s`、`raceMaxTotalTimeout=5s`、`raceMinPerUpstreamTimeout=2s`）、`:405-460` `tryRaceStaggered`：`stagger = max(5s/len(group), 2s)`，按 stagger 起下一个，**先起的查询继续等到 5s race deadline**，首个有效答案赢（NXDOMAIN 有效）。

本仓：`client/core/src/dns_runtime.rs:565-600` `race_groups`：组内 `for server in group { upstream.exchange(...).await }` 严格串行，单次 `EXCHANGE_TIMEOUT=4s`（`dns_upstream.rs:21`），**无组级 deadline**；3 台上游可达 12s（组之间才并行）。成立，且上游修的正是"高 RTT 链路下组永远答不出"。

### 7. srflx 缓存切网不清 ⚠️ 事实真、不是缺口（U2=是）

上游：`client/iface/udpmux/universal.go:172-202`：`UpdateConn` 保留已注册的 ICE 连接、只换底层 socket，并 `forgetMappingsLocked()` 清 `xorMappedMap`。

本仓：`client/core/src/ice_mux.rs:231-246` `Inner.xor`（每实例）、`:600-640` TTL 25s 缓存、**无 forget 入口**；`peer_conn.rs:4042-4051` `restart_for_network_change` 只拆会话 + guard 复位。这些都成立。

但 U2 核实为"是"：`NetBirdVpnExtensionAbility.ets:2386-2413` 切网时 `core.wg_fwd_open()` 新开 + protect + `connectorWgSocketFeed()` 喂给设备，随后 `:2431-2444` `armIceMux()` → `connector.rs:8048` → `peer_conn.rs:2173-2203` `arm_mux_from_wg_socket` **新建一枚 IceMux**（新对象 = 空 xor 缓存）替换槽位。也就是说正常切网路径里缓存随 mux 一起换掉；`restart_for_network_change` 又先把会话全拆了。残留风险只剩"arm 失败 → recovery abort，旧 mux（旧 socket/cache）继续挂着"的 fail-closed 窗口，而 recovery 有重试。**结论：不需要 `ForgetMappings()`，只需在 ice_mux 文档里写明"缓存生命周期 = mux 实例，换网靠换 mux"**。

### 8. foreign relay 表项不判 Dead（#8605，v0.84.0）✅ 成立（低危）

上游：`68bbe8d8` 的客户端半场——`OpenConn` 命中已结束的 foreign track 时由调用方自己驱逐并重拨一次；表项 watcher 异步删。

本仓：`client/core/src/connector.rs:3954-3957` `if let Some(entry) = foreign.get(&canonical) { return Some(entry.client.clone()); }`，**不看 `state()`**；清理靠 `foreign_relay_pump` 排空后 `foreign_ended`（`:4091-4099`）→ `close_foreign`。窗口期内一次车道打开失败（`relay_client.rs` `open_conn` 返 `ConnectionLost`），下一次 OFFER 才重试。成立，低危。

### 9. mux 替换后整体重协商 ❌ 作为缺陷推翻

- `peer_conn.rs:2224-2240` `drop_stale_mux_sessions`：每拍把 `session.mux_ptr() != current` 的会话 `drop_session(Failed, "ice-mux-replaced")`；调用点在 `run_once`（泵的每拍）：`:2879`。**不存在"孤儿会话"**——dataplane 的"必跟进"错。
- 而且生产路径里它几乎不会开火：切网时 `connector.rs:6678` `restart_for_network_change` **先拆掉全部会话**，之后 shell 才 `armIceMux` 换 mux（`NetBirdVpnExtensionAbility.ets:2431-2444`）。mux 替换与"会话已在重协商"是同一事件的两个步骤。
- 上游 `UpdateConn`（`client/iface/udpmux/universal.go:172-185`）确实保留连接，但上游在"已处理的网络变化"里也会**主动关掉 relay-ready 的 P2P peer 的 ICE agent**（`client/internal/peer/conn.go` 的 `OnUnderlayChanged`/`moveMarkedToRelayLocked`，即 analysis-dataplane D7）。所以"保留 mux"省下的是"会话本来就要重协商"之外的一小段，不是主会话说的"整体重协商造成的效率差距"。
- 判定：**非缺口**。若将来要做"切网保留可复用会话"（D7 方向），再按上游"只拆探明失效的路径"来设计，与本条不是一事。

### 10. 两条不变量无测试 ✅ 成立

- `grpc.rs:817-836` `build_peer_system_meta` 用 `..Default::default()` 留空 `capabilities`、`sync_message_version=0`；`:645-655` 只填 ssh/wg 两把 key。全仓 `grep capabilities|sync_message_version` 只命中常量/文档（`dns_transport.rs:101` 是同名无关 trait 方法），测试模块（`grpc.rs:860+`）只断言登录字段映射，**无这两条断言**。
- `sync.rs:144-152` 的 components 显式 `Parse` 错误：测试里没有任何构造 `version=1 + network_map_envelope` 的用例（grep `network_map_envelope` 仅命中 `sync.rs:144-145`）。
- `#8662`（`ec572e85`）确实把 `DefaultSyncMessageVersion` 改为 `HighestSyncMessageVersion`（`shared/management/grpc/sync_message_versions.go:15`），但见 C2——对本仓无效。

### 11. 文档过期 ⚠️ 半对

`docs/route-selection.md:40`："没有 exit 自动跳过（autoSkip）、没有 exit 互斥"。`route_selector.rs:63-75`（模块文档）、`:367-383`（`set_exclusive_exit_node`）、`:392-415`（`reconcile_exit_nodes`）、`:494-520`（`filter_selected_exit_nodes_refs`）确实已实现整套语义。**但全仓没有任何生产调用**（`grep reconcile_exit_nodes|set_exclusive_exit_node|filter_selected_exit_nodes` 在 `route_selector.rs` 之外 0 命中）；`connector.rs:947-949`、`:2975-2978` 明写"deliberately NOT invoked"，只调 `filter_selected`。

所以：文档描述的**产品行为**仍然准确（v1 确实没有 autoSkip/互斥生效）；过期的是它没有说明"模块已实现、只是未接线"。改法是在第 40 行补一句范围说明，而不是删掉限制。

### 12. 可选三项 ✅ 成立

- 证书姿态：`client/internal/certproof/` 在 v0.81.4 就存在（v0.84.0 只是 `#8174` 补 chain/sign 边界），本仓 `grep certproof|CertificateProof|certificate_proof` 全仓 0 命中（proto 副本里字段 20 都没有）。
- exit 接线：见 §1.11，模块有、生产不接。
- `sysHardwareUUID(21)`：`#8541` 新增，本仓 proto 无此字段、也不发；management 只把它当可空列（release note："migrated automatically"），不发给客户端也不要求客户端上报。三项都是"不做也不破"。

---

## 2. 主会话的两条纠正

### C1：#9 是"必跟进：会话成孤儿"还是"效率差距"？

**主会话对，dataplane 错；但"效率差距"仍偏高，我判"非缺口"。**

- dataplane 错在没找到 `drop_stale_mux_sessions`（`peer_conn.rs:2224`）在泵每拍 `run_once:2879` 的调用；会话不会成孤儿。
- 主会话对，但"整体重协商造成的效率损失"在**生产路径**上不成立：切网时 `restart_for_network_change`（`peer_conn.rs:4042`）已经先拆了全部会话（注释自述"本端接口/端口全变，旧会话的候选端口已经不存在"）。也就是说"重协商"是切网决策本身，不是 mux 替换造成的；mux 替换只是把新 socket 装进槽位。
- 上游保留会话的做法（`UpdateConn`）确实存在，但它与上游"网络变化时主动关掉 relay-ready P2P 的 ICE agent"（D7）是配套的，不能单拎出来说"本仓多花了一轮 OFFER/ANSWER"。

### C2：#8662 之后本仓还安全吗？

**安全。主会话结论对，理由可以更强。**

- 初始 Sync：`management/internals/shared/grpc/server.go:994-1005` `HighestCommonSyncMessageVersion(server, SyncMessageVersionFromConfig(&peer.Meta.SyncMessageVersion))`，我们的 `PeerSystemMeta.syncMessageVersion=0`（`grpc.rs:817-836`；proto 是 `int32` 非 optional，`management.proto:281`）⇒ `SyncMessageVersionFromConfig(0)=Base` ⇒ min=Base ⇒ `:1024-1026` legacy 分支。
- 流式更新：`controller.go:274-285` 与 `:425-436` 用的是**同一个 min 协商**；只有 `common == ComponentNetworkMap` 才发 envelope。所以即使 `DefaultSyncMessageVersion` 现在是 Highest，peer 声明 0 就够。
- 第二重保险：`management/server/types/account_components.go:35` `peer.SupportsComponentNetworkMap()` → `management/server/peer/peer.go:251-253` → `HasCapability`（`:233-235`，看 `Meta.Capabilities`）。本仓 capabilities 空 ⇒ false。该函数自 v0.81.4 未变（`git show v0.81.4:management/server/peer/peer.go:227-232` 同文）。
- 结论：**两道门都成立且互不依赖**；`#8662` 的默认值只影响"peer 没声明版本"的客户端，本仓不是。

---

## 3. 抽查"不适用"分类（4 条，实读）

| 来源 | 被抽查的"不适用" | 复核 |
| --- | --- | --- |
| analysis-auth D5 | "Login 的 settings 预读 / `CheckPeerMaySync`（流建立后再验一次）⇒ 不适用；本仓只会看到更多可重试 Internal / 更早的 PermissionDenied；分类未变" | ❌ **错**。`server.go:349-354` 在首帧之后调用 `CheckPeerMaySync`，`:1210-1213` 过期 ⇒ `NewPeerLoginExpiredError` ⇒ `mapError` ⇒ **PermissionDenied**。这是"已建立的 sync 流上收到 7"的新时机，正是 §1.4 的触发面；分类会从可重试变成 `Auth/Fatal`，不是"未变"。 |
| analysis-auth C2 | "过期 peer 不再列进 offline peers；legacy 构建仍把过期 peer 放进 `OfflinePeers`，与 0.81.4 相同 ⇒ 不适用" | ✅ **对**（结论）。补证：生产 legacy 图由 `shared/management/types/networkmap_components.go:141-217` 计算，`OfflinePeers = addNetworksRoutingPeers(...)`，其 `:1029-1057` 仍把 expired peer 收进 offline。release note 的"omitted from offline peers"不发生在 legacy 线上。 |
| analysis-protocol #16 | "Relay 服务端：写超时 / 早断后连接卡死 / 健康检查不阻塞 ⇒ 不适用（本仓 relay 客户端是自研状态机，域外）… 同构性未核" | ❌ **错**。#8675 有**客户端 dialer 半场**（`shared/relay/client/dialer/{ws,quic}/conn.go` 的 writeTimer），#8605 也有客户端半场（`OpenConn` 驱逐已结束 track）——两者都与本仓自研 relay 客户端同构。analysis-signal-relay 的 R5/R6 已纠正，主会话的 #3/#8 正来自那里。 |
| analysis-dataplane D9 | "fork 的自定义 STUN 属性 0x8100 + 候选行 cid：本仓已显式处理 ⇒ 不适用" | ✅ **对**。`ice_session.rs:585-605` 注释与 `parse_stun` 在 FP 之后停止属性遍历（明写"trailer past FP（官方 ice v4 的 0x8100）不会被解析"）；`ice.rs:365-386` 候选行未知 key/value 成对跳过。不要去掉这套容错。 |

---

## 4. 漏网（扫 169 条标题 + 目录 diffstat 后，六份分析都没当"缺口"、但对本仓有意义的）

1. **U4 已坐实：sync 单帧解码上限 4MiB vs 上游 16MiB**（真实分歧，非本区间引入）
   - 上游：`shared/management/client/grpc.go:148-152` 用 `MaxRecvMsgSize()`；`:99-104` 默认 `defaultMaxRecvMsgSize = 16MiB`（`:46`），v0.81.4 已是 16MiB（`git show v0.81.4:shared/management/client/grpc.go:45`）。
   - 本仓：`grpc.rs:419`、`:454` 两处构造全是 `ManagementServiceClient::new(channel)`，**全仓无 `max_decoding_message_size`**；tonic 默认 4MiB。
   - 后果（静态）：超限 → gRPC `ResourceExhausted(8)` → `map_grpc_status` 归 `Server`（`grpc.rs:290-293`）→ `SyncStreamError::Closed` → 永久退避重连，状态显示 `server/8`，永远不会恢复。大账号 legacy 图（数千 peer + 规则）越界是上游把默认值提到 16MiB 的原因（#6641）。
   - 分类：**建议跟进（S）**，且应作为"大账号真机验收"的一条。

2. **#8288 的 underlay→relay 标记（analysis-dataplane D7）没进 12 条**
   - 上游：`client/internal/peer/conn.go` 新增 `OnUnderlayChanged` / `underlayMark` / `p2pPathLost` / `MoveMarkedToRelay`（`git diff v0.81.4 v0.84.0 -- client/internal/peer/conn.go` 的 +145 行主体）；只在"探明 P2P 路径失效"时打标记，等 relay 回来再切，避免每次切网都把可用的 P2P 拆掉。
   - 本仓：`peer_conn.rs:4042` 一律拆全部会话。功能可用，但切网收敛慢。分类：**可选/建议（M）**，先真机测切网收敛时间再决定。

3. 候选但**判无影响**（列出以免被当漏网）：
   - `#8257` signal reconnect listener 死锁：本仓 signal 没有 listener 回调（状态机 + 事件），N/A。
   - `#8449` lazy conn 空闲 peer 未从接口移除：本仓无 lazy conn manager，`wg_device.set_peers` 全量重建，N/A（但值得一条回归用例：peer 离开图后必须从设备移除）。
   - `#8544` WG watcher 重启：本仓无 wgWatcher（handshake 由设备 campaign 处理），N/A。
   - `#8231`/`#8745` relay v2 协商/扩展区：本仓固定 v1，服务端 `SelectVersion(1,2)=1`（`relay/server/handshake.go:108-114`、`shared/relay/messages/message.go:231-234`），AuthResponse 也按 v1 编码 ⇒ 兼容。
   - `#8359` relay 按 IP 拨号时 Host 用 FQDN：本仓等价（`relay_client.rs:501-505` `host_header()` → `:2093-2095`）。
   - `#8703` `NetworkResourceRaw.skip_auto_apply=10`：components-only；legacy `Route.skipAutoApply=10` 是基线既有（v0.81.4 `management.proto:619`），本仓已读（`network_map.rs:143,315`）。
   - `#8326` eMudhra 根 distrust：本仓 TLS 用注入的 `ca_pem`/relay 注入 trust root，不吃系统库；若部署把 eMudhra 根钉进 `ca_pem` 需运维更换，非代码缺口。
   - `#8541` sysHardwareUUID：可选，不报也不破（management 只是多一列）。

---

## 5. 解决方案

> 约束：Rust core + ArkTS 壳；无 Go；peer-auth 不可半做；保留"恒发 syncMessageVersion=0 + capabilities 空"与"硬拒绝 components"两条不变量；抬 pin 固定 tag+commit、评审依赖、只重跑受影响门禁。

### S1（对应 #2）Signal 注册期探针 — 工作量 M ｜ 建议最高优先

- **目标**：注册等待期间每 3s 发一次自寻址 HEARTBEAT，直到确认头到达（或 10s 超时），不让"扣留响应头"的代理把注册卡死。
- **改动点**：`client/core/src/signal.rs`
  - 常量 `REGISTRATION_PROBE_INTERVAL: Duration = 3s`（上游 `grpc.go:44-50`）。
  - `register()`（`:519-561`）重构：
    1. borrow 冲突要先解：`send_heartbeat(&mut self)` 不能与 `self.stub.connect_stream(...)` 的 await 并存。做法是先 `let mut probe_client = self.stub.clone()`（tonic 生成 client 对 `Channel` 是 `Clone`，共享同一 HTTP/2 连接）；再 `let wire = self.encrypt_message(&heartbeat_msg)?` **一次封好**（HEARTBEAT 无时间戳/序号，重复发送同一密文与上游语义等价；如要更保守可在任务里每轮重封，但需要把 `EnvelopeKeyPair` clone 进任务）。
    2. `let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);` + `tokio::spawn(async move { loop { select! { _ = sleep(3s) => { let _ = probe_client.send(Request::new(wire.clone())).await; } _ = stop_rx.changed() => break } } })`。
    3. 原 10s 头等待保持不变；**所有出口**（Ok/Err）都 `stop_tx.send(true)` + `probe_task.await`（用一个小的 guard struct 保证 panic 路径也不泄漏）。
    4. 探针失败只 debug 记日志（上游 `grpc.go:410-411` 同款），不影响注册结果。
  - 有意偏离：上游用 `context` 取消；本仓用 `watch` + join，保持"等待超时只取消未确认流"的既有语义（`:532-547` 注释）。
- **验收**：`client/core/tests/` 加一个进程内 tonic signal server：`connect_stream` 在收到第一条 `Send`（自寻址 HEARTBEAT）之前不 `SendHeader`；断言 `register()` 在 <10s 内 Ok 且服务端计数 ≥1。负例：服务端永不发头 ⇒ 仍 10s `Timeout`，测试结束用 `tokio::time::pause` 与一个 Drop 计数器断言探针任务已退出。
- **风险/回退**：每注册最多 3 次 unary RPC（上游同量）；服务端收到自寻址 heartbeat 的行为与现有接收看门狗相同，无新协议元素。回退：常量置 0 即禁用。**注意**：`docs/n2-*.md` 里把"自寻址 HEARTBEAT 无调用者"写成了事实（`docs/n2-prereg-v4-revision-proposal-20260928.md:284`），落地后要同步那段。

### S2（对应 #1）peer-auth：先决策，后全做 — 决策 S ｜ 全实现 L

- **目标**：默认不破；一旦部署进入 flag day，要么明确不支持（有可读的失败原因），要么完整支持。
- **决策门（必须先做，S）**：
  - 写运维口径：**不要在服务 HarmonyOS 客户端的 signal/relay 上开 `--peer-auth-required`**（management 可以装 v0.84.0 并自动生成签名 key；只签发、不强制，对本仓无害——已由 `GenerateAuthToken`/`relayCredentials` 双条件确认）。
  - 代码侧只做"可观测"：signal `register()`/relay 握手返回 `PermissionDenied|Unauthenticated` 时，日志/状态里加一个**只含类别**的 token（例如 `peer-auth-required`），不重试、不改变现有 Auth 结论——这只是诊断，不是"半做 peer-auth"（不发送 authPubKey）。
- **全实现（仅当确知会 flag day，L）**：
  1. proto 重拷 `management.proto`（+`PeerKeys.authPubKey=3`、`NetbirdConfig.authToken=7`）。
  2. 身份密钥：新增独立 Ed25519 签名 key（**不能复用 WG key**，上游是"next to the WG key and replaced with it"），持久化 + 随 WG key 轮换。**依赖评审**：当前 `Cargo.toml` 没有 ed25519 直接依赖（只有 rustls/ring 间接），需引入 `ed25519-dalek` 或直接用 `ring::signature`（离线/locked 纪律要先过）。
  3. Login/Sync：`build_login_request` 带 authPubKey；解析 Login/Sync 的 `authToken`，token 出现/撤回时**主动断 signal 流 + relay 连接**（上游 `grpc.go:200-215`、`manager.go`）。
  4. Signal：`ConnectStream` 与**每次** `Send` 加 `x-netbird-auth-token-bin` / `-ts` / `-host` / `-sig-bin` 四个 metadata，proof 5 分钟重签（`shared/signal/client/auth.go`、`shared/peerauth/`）。
  5. Relay：协议 v2（`[ver][msg][magic][peerID][tokenLen u16][token][ext]` + AuthResponse 扩展区）、按连接协商版本；**只有持有绑定 token 时才广告 v2**（上游 `CurrentProtocolVersion=V1` 的语义），无 token 时仍 v1；`relay.rs:93` 的 `MAX_HANDSHAKE_SIZE=212` 必须提到 8192（v2 信封必超 212）。
  6. 测试：用上游 `shared/peerauth` 的 wire 格式做**固定向量**单测（签/验、token 结构、过期）；mock relay/signal 校验 metadata/信封；配置开关做失败回退到 v1。
- **风险/回退**：高（wire + 密码学 + 新依赖）。回退开关：配置 `peer_auth=off` 时既不报 key 也不消费 token（回到今天的自洽状态）。
- **明确禁止**：只加 authPubKey、不消费 authToken（会让 management 停发 legacy token，`relay_apply` 直接放弃中继）。

### S3（对应 #4）sync 的 PermissionDenied → needs-login — 工作量 S

- **目标**：登录过期/peer 未注册在**流上**出现时，UI 显示"需要登录"而不是"Setup Key 无效"，并给出登录入口。
- **改动点**：`client/core/src/connector.rs:7432-7440`（sync 会话 fatal 分支）：把 `Auth` 先过一遍已有的 `is_login_needed`（`grpc.rs:313-315`，3/7）→ `needs_login(&e)`（`connector.rs:7261-7275`）再 `record_error`/`transition`。也可以放在 `sync.rs:100-109`，但归类策略属于 connector 的错误面，放 connector 改动最小。
- **设计要点**：对齐上游 `client/internal/connect.go:402-411` + `:568-585`（两条都是 `PermissionDenied ⇒ StatusNeedsLogin`），且与登录路径完全同构，不新增协议。注意只转 3/7，不转 16（服务端 `mapError` 已把 Unauthenticated 归一成 7，见 `server.go:561-582`）。
- **验收**：单测：`ErrorClass::from_management(&NeedsLogin{status:7})` → `needs-login`；集成：mock sync stream 首帧后回 `Status::permission_denied`，断言 connector 状态 `FatalError` 且 `last_error=needs-login`（不是 `auth`）。壳侧：`Index.ets:3564` 的 `loginRequired()` 自然为 true。
- **风险/回退**：低。回退：分支还原即可。副作用：`auth` 文案不再掩盖过期场景（这正是目的）。

### S4（对应 #10）两条不变量的断言 — 工作量 S ｜ pin 抬升前置

- **目标**：把"恒发 0 + capabilities 空 + 硬拒 components + 不发 authPubKey"变成可回归的测试。
- **改动点**：`client/core/src/grpc.rs` 测试模块（`:860+`）、`client/core/src/sync.rs` 测试。
  - 断言 `build_peer_system_meta(&meta)`：`capabilities.is_empty()`、`sync_message_version == 0`、`certificate_proofs.is_empty()`、`sys_hardware_uuid` 缺省。
  - 断言 `build_login_request(...).peer_keys.unwrap().auth_pub_key.is_empty()`（proto 重拷后这条才有意义；proto 未更新前用编译期字段存在性判断）。
  - 断言 `SyncUpdate::from_response`：`version=1 + network_map_envelope=Some(...)` ⇒ `Err(Parse)`；`version=1 + 仅 legacy network_map` ⇒ Ok（避免过度严格）。
- **验收**：`cargo test -p netbird_core` 相关 4 个测试；故意把 `sync_message_version` 改成 1，测试必须红。
- **风险**：无。这是 pin 抬升的安全网。

### S5（U4）management 解码上限 4MiB → 16MiB — 工作量 S

- **目标**：大账号 legacy 图不因 tonic 默认 4MiB 永久重连。
- **改动点**：`client/core/src/grpc.rs` 所有 `ManagementServiceClient::new(channel)`（`:419`、`:454`）改成 `.max_decoding_message_size(MGMT_MAX_DECODING) .max_encoding_message_size(...)`，常量 16MiB（对齐上游 `defaultMaxRecvMsgSize`）；可选配置 `NB_MANAGEMENT_GRPC_MAX_MSG_SIZE` 的等价物（壳层 config）。
- **设计要点**：**有意对齐上游默认值**，不是发明。另加一次性日志/计数（`mgmt decode limit = N`），越界时 `ResourceExhausted` 的日志要带 "frame exceeds decode limit" 的可读 token——现在只会显示 `server/8`。
- **验收**：单测构造 >4MiB 的 `SyncResponse`（encrypted body 随机填充）在 mock server 上推送，断言客户端能解出（旧代码会 `ResourceExhausted`）；或至少断言 stub 的 limit 已设置（tonic 没暴露 getter 时用集成测试）。
- **风险**：内存上限提高 4 倍（仅接收单帧）；回退到 4MiB 即旧行为。**待核**：真机大账号是否真的越界（需要一个大账号，或本地构造）。

### S6（对应 #3）relay 写看门狗 + reader 回收 — 工作量 M

- **目标**：写卡住时 10s 内结束该连接并回收 reader 任务，不泄漏 task/socket。
- **改动点**：`client/core/src/relay_client.rs`
  - `reader_loop`（`:2398-2440`）：`IoReq::Write` 分支包 `tokio::time::timeout(WRITE_TIMEOUT=10s, write_owned(...))`；`Elapsed` ⇒ `break`（drop `ws` 关闭 socket；写未来被丢弃是安全的，因为连接就是要死）。
  - 会话侧：`run_session` 结束时没有 reader JoinHandle（reader 是 `tokio::spawn`，`relay_client.rs:2212`）；改为把 JoinHandle 存进 session 并 `abort()`（reader 若已退出则无操作）。或者更简单：reader 在 write 超时后自行 break 并 drop ws，`msg_tx` 关闭 ⇒ `run_session` 的 `msg_rx.recv()` 得 None ⇒ `ConnectionLost`，两条路径都收敛。
  - `GracefulClose`（`:2306-2316`）的 `ack_rx.await` 也套同一个 timeout，避免只靠外层 2s fuse。
- **设计要点**：对齐上游"定时器 + 关连接"的语义（`conn.go` 的 `closeOnWriteTimeout`），但 Rust 里"关连接"= drop `WsClient`；**不要**用 `cancel` 写未来去重试（`ws.rs:792` 明写 not cancel-safe，半帧会污染写方向）。
- **验收**：需要可注入的写阻塞点——把 `reader_loop` 的 `WsClient<BoxStream>` 泛化或加一个 `WriteSeam` trait 太贵；**低成本方案**：在 `ws.rs` 测试里用 `tokio::io::duplex` 造一个永不读的对端，把 `WsClient` 包成 `BoxStream` 的测试替身（需要 `BoxStream` 换成泛型或新增测试用构造），断言 10s 后 reader 退出、fd 关闭。若改造成本高，退一步：给 `write_owned` 套 timeout 后先用代码审查 + 一个日志断言（`relay: write-timeout`）验收，标注"未做端到端注入"。
- **风险/回退**：写超时误杀慢链路（10s 已是上游值，且只对单帧）；可用常量回退。**U5 结论**：当前静态无法复现"写阻塞"，因为 `reader_loop` 的 `WsClient` 是具体 `BoxStream`、无注入点；要测试必须先加 seam——这也是工作量从 S 升到 M 的原因。

### S7（对应 #6）DNS 组内 5s 竞争预算 — 工作量 S

- **目标**：组内按 `max(5s/N, 2s)` 错峰起查询，先起的查询等到 5s 总 deadline，首个有效答案赢。
- **改动点**：`client/core/src/dns_runtime.rs:565-600` `race_groups` 的组内循环：
  - `let deadline = Instant::now() + 5s;`（单次 exchange 的 4s 上限仍保留）；
  - 用 `tokio::select!`/`JoinSet` 起 server i 的查询，`stagger = max(5s/len, 2s)` 到点起下一个，`deadline` 到点整体收敛；
  - 保留"NXDOMAIN/NOERROR 有效、SERVFAIL/REFUSED 继续"的既有判定（`:585-592`）。
- **设计要点**：对齐 `client/internal/dns/upstream.go:405-460`（含"earlier queries keep waiting"）；**有意偏离**上游的"unansweredFailures 警告"（本仓日志纪律只记类别，不记 peer/IP）。
- **验收**：注入一个 3s RTT 的假上游 ×2：旧代码在第 1 台 4s 超时后第 2 台再等 4s（>5s 得 NXDOMAIN/timeout），新代码 5s 内拿到第 2 台的答案；再断言第 1 台的迟到答复也能被采用（如果它在 5s 内到）。
- **风险**：并发查询数 = 组大小（上游同）；回退：`stagger=4s` 即回到近似串行。

### S8（对应 #5）HA 延迟维度 — 工作量 L

- **目标**：HA 选路在有延迟样本时按上游规则 tie-break，并保留 dwell/relayed 宽限。
- **改动点**：
  - `ice_session.rs:1893-1896`：把 rtt 留存在 `PeerIceDetail`（或 `IceSession` 的 `selected_rtt_ms` + 平滑/噪声），不要只进事件流。
  - `peer_conn.rs`：每个 peer 的 detail 带 `latency`/`noise`/`measured`；`wg_device.rs:1841-1925` 的 `rebuild_route_overlay` 增加"connected→metric→direct>relay→latency"；引入 dwell（30s）+ 纯延迟切换的双样本要求 + relayed 宽限 30s；事件驱动之外补 30s 复评（定时器，或壳层已有 5s poll 里 tick——但重算必须在 core 内，别让壳做决策）。
  - 状态：`connector_status` 的 `ice_peers` 目前明确"不发明延迟"（`connector.rs:4813-4820`）；一旦留存就要**有意**更新这个冻结文档字段（新增字段是兼容的尾追加，但要有文档/测试）。
- **设计要点**：对齐 `client/internal/routemanager/client/client.go:32-72,113-220,609-640`；`p2pPathLost`/underlay 标记不要一起做（那是 D7，需真机数据）。
- **验收**：纯函数测试：给定两个候选的 (connected, metric, relayed, latency, noise) 与当前选中项/上次延迟切换时间，断言 20ms/20%/4σ/dwell 的边界（照抄上游 `status_test.go` 的用例矩阵）；集成：注入两个 peer 的 rtt，断言选择切换与 30s dwell。
- **风险**：选路抖动（上游用 4σ+dwell 压住）；延迟样本只对 ICE 直连有意义，relay 路径的"延迟"上游用 `unknownLatency` 处理——要照抄，不要自己发明 relay rtt。
- **优先级理由**：质量项，但一旦做错会引入路由抖动，必须带完整测试矩阵。

### S9（对应 #8）foreign relay 复用前判 Dead — 工作量 S

- `connector.rs:3954-3957`：命中后加 `if entry.client.state() == RelayState::Dead { foreign.remove(); /* 落到新建分支 */ }`；对齐上游 `OpenConn` 的"驱逐 + 重拨一次"。
- 验收：单测构造一个已 Dead 的 entry（现有测试有 `foreign_opened/closed` 计数 seam），断言 `foreign_client()` 返回新 client 且 `foreign_count()==1`。
- 风险：几乎无；重拨一次仍失败就按现有 fail-closed 返回 None。

### S10（#11/#7/#9）文档与"不接线"说明 — 工作量 S

- `docs/route-selection.md:40`：改成"v1 只接线 `filter_selected`；exit 的 autoSkip/互斥已在 `route_selector.rs` 实现但**刻意未接线**（`connector.rs:947-949, 2975-2978`），启用是独立增量"。
- `ice_mux.rs` 文档：写明"xor 缓存生命周期 = mux 实例；换网由壳重建 WG socket + 重新 arm mux 完成清空；`ForgetMappings` 不需要，除非将来出现'不换 mux 的换网'路径"。
- `peer_conn.rs:2224` 注释：写明 `drop_stale_mux_sessions` 是"壳层换 mux 且未拆会话"的兜底，当前生产路径（`restart_for_network_change` 先行）不会对活会话开火。

### S11（#12）可选/不做 — 工作量 L / 0

- certproof：需要姿态检查上报（`CertificateProof` 字段 20 + chain/sign），本仓没有 posture 面，且 management 不强制。**不做**，除非客户合规要求。
- sysHardwareUUID：可加（读 HarmonyOS 设备标识 + 上报 field 21），但 management 只存不校验，**不做**。
- exit 接线：等产品要 exit 自动跳过/互斥时再做（S10 的文档先写清楚）。

### S12（漏网 2）underlay→relay 标记 — 工作量 M ｜ 先测量

- 目标：切网时只拆"探明失效"的 P2P 路径，relay 回来再切（对齐 `OnUnderlayChanged`/`p2pPathLost`）。
- 前置：真机测一次切网到数据面恢复的时长与失败率；若当前收敛已 <2s，不值得做。
- 改动点：`peer_conn.rs:4042` 的 `restart_for_network_change` 从"全拆"改为"按选中 pair 的本地候选是否仍存在（host 候选地址在当前接口上）决定拆/保留"，并让 relay 客户端 `network_changed` 后由 carrier 在 relay Ready 时触发"标记→切 relay"。
- 风险：本仓 socket 由外壳喂、生命周期与上游不同（analysis-dataplane D7 已指出），照搬会引入"用了已关闭 fd"的风险；**建议不照搬**，只做"host 候选仍存在则保留会话"这一半，且必须有 fd 有效性检查。

---

## 6. pin 意见

**建议抬到 v0.84.0（tag `v0.84.0` = commit `22eac80ddcb056b2c4738309240bda2711bafd98`），作为参考基线，分两步：**

1. **先落 S1/S3/S4/S5（四个 S 级）**，让"signal 注册不卡死 + 过期能登录 + 两条不变量有断言 + 大帧可解"有回归网；
2. **再独立一个 pin 提交**：submodule 固定 tag+commit；重拷 `client/core/proto/management.proto`（+76/−5，纯增量：authPubKey=3 / authToken=7 / VNCAuth / login_expired / session_pub_key / skip_auto_apply=10 / sysHardwareUUID / serverVNCAllowed / NETBIRD_VNC=7 / message VNCAuth+SessionPubKey）；评审依赖变更（`go.mod` 的 ice/wireguard-go 只是模块重命名，本仓不用；Rust 依赖集合**不变**，因为不实现 peer-auth）；只重跑受影响门禁（proto 重生成的编译 + management/sync/signal/relay/N4 用例 + 跨端真机 smoke），不重跑全量。

**理由**：

- v0.84.0 对本仓**默认兼容**已由代码确认：legacy 图（min 版本门 + 空 capabilities 双重门）、signal 注册结构未变、relay v1 逐字节兼容、登录错误码未变（`mapError` 与基线同）、`SignalExchange` 与服务端 `ConnectStream` 行为未变。抬 pin 不引入行为变化。
- 停在 0.81.4 的代价在持续变大：本次区间已有 1127 文件/10.7 万行，再攒一版，评审面更大，而且会继续漏掉 peer-auth 这类"默认关、但 flag day 一次性致命"的变更。
- **不抬的替代**也成立（如果我们决定近期不碰协议面），但那时必须把"signal/relay 不得开 `--peer-auth-required`"写进运维口径，并且接受 proto 副本继续落后。
- **不要**抬到 v0.83.x：没有任何兼容性收益，只是把 peer-auth 挪到下一版。

**抬 pin 时明确不隐含的事**：抬 pin ≠ 支持 peer-auth；proto 里出现 `authToken` 字段 ≠ 要消费它。S4 的断言（authPubKey 为空）必须同批落地，防止有人"顺手填上"。

---

## 7. 优先级（我的顺序）

1. **S1 signal 注册探针** — 唯一"无条件、全连接前置"的停机类缺陷，改动小、可确定性测试。
2. **S2 peer-auth 决策门** — 条件性停机，但必须现在定口径（写运维禁令 + 可读失败原因）；全实现等 flag day 证据。
3. **S3 sync 过期→needs-login** — 用户可见死路（过期后显示"Setup Key 无效"且无登录入口），S 级修法、与登录路径同构。
4. **S4 两条不变量断言** — pin 抬升的安全前提，也防止未来有人"顺手"打开 components/peer-auth。
5. **S5 解码上限 4→16MiB** — 大账号静默永久重连；静态已坐实分歧，S 级。
6. **S6 relay 写看门狗 + reader 回收** — 静默断网卡写时泄漏 task/socket；注意别按主会话的错误因果去改。
7. **S7 DNS 组 5s 预算** — 高 RTT 链路上整组答不出，S 级。
8. **S8 HA 延迟选路** — 质量项，但改错会抖动，需要完整矩阵；等真机验证选路 churn 后再做。
9. **S9 foreign relay Dead** — 低危、S 级，可搭车。
10. **S10 文档/注释**（#11/#7/#9） — 便宜，顺手清口径。
11. **S12 underlay→relay** — 先测量，不照搬。
12. **S11 证书姿态/sysHardwareUUID/exit 接线** — 不做也不破，等真实需求。

---

## 8. 待核（我没有能力在本环境证实的）

- **U1**：本仓部署的 signal 前面是否有"扣留响应头"的 L7 代理。仓库里只有 `docs/self-hosted-interop-plan.md:204` 的"443（管理+signal，反代形态）"与 Traefik quickstart 线索，**没有 ALB 类证据**；无法从代码判定。⇒ S1 的价值取决于部署形态，但代价极低，建议照做。
- **U4 的实际触发**：大账号（数千 peer）legacy `NetworkMap` 单帧是否真的 >4MiB，需要一个大账号或本地构造；静态只证明"上限不同 + 越界行为"。
- **U5**：写阻塞的端到端复现需要先给 `reader_loop` 加注入 seam；当前只能静态论证（见 S6）。
- **#8382 的服务端真机行为**：`OfflinePeers` 内容变化（resource-policy-only router 也做过期检查）未在真机 0.84 服务端上跑过；只做了代码对比（legacy 结构未变）。
- **#6170 VNC / #7407 profile ownership / #8493 的完整 flag-day 行为矩阵**：本仓不实现，未逐项跑通；本轮只核了与"默认兼容"相关的门。
