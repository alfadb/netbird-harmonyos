# 独立交叉复核：NetBird v0.81.4 → v0.84.0 差距结论（评审席 glm）

- 日期：2026-11-30。只读：未改任何受版本控制文件，未在 `refs/netbird` 内 checkout/pull/fetch/reset。
- 本仓 HEAD `95615e2`（0.0.59），pin v0.81.4 = `7e791d3e`。上游对照用独立克隆 `git show <tag>:<path>`，行号以 tag 树为准。
- 方法：12 条 + C1/C2 逐条**亲读两侧代码**（不信分析文件的转述）；抽查 3 条「不适用」；扫 169 条标题找漏网。
- 标记：✅ 确认 / ❌ 推翻 / ⚠️ 存疑或修正。

## 0. 结论速览

| # | 主张 | 结论 | 一句话 |
| --- | --- | --- | --- |
| 1 | peer-auth 条件必跟进 | ✅ | 默认兼容由 management `GenerateAuthToken` 的 nil 分支保证；不可半做属实 |
| 2 | Signal 注册期探针 | ✅ | `register()` 只等头 + `PendingStream` 永不发帧，与上游修复前同构 |
| 3 | Relay 写路径无超时 | ⚠️ | 缺口存在，但**机理写错**：`send_io` 是 `try_send` 不阻塞，35s 判死能走到；真正缺口在 `reader_loop` 的 `write_owned` |
| 4 | Sync PermissionDenied 归 auth | ✅（#8382 关联 ⚠️） | 核心与壳层证据齐全；#8382 实为「过期 peer 列入 offline」，不是本缺陷的触发面 |
| 5 | HA 选路无延迟维度 | ✅ | `rebuild_route_overlay` 只有 活会话→metric→公钥 |
| 6 | DNS 组无总预算 | ✅ | 组内严格逐台、每台 4s、无组 deadline |
| 7 | srflx 缓存切网不清 | ⚠️ 降级 | 外壳切网必 `wg_fwd_open` + 重 feed + 重 arm mux → mux 整体重建，缓存随旧 mux 消失；只剩文档对齐 |
| 8 | foreign relay 死表项复用 | ✅ | 命中即 `entry.client.clone()`，不看 `state()` |
| 9 | mux 替换后整体重协商 | ✅（⚪） | 效率差距成立，非正确性缺陷 |
| 10 | 两条不变量零断言 | ✅ | 全仓 grep 无任何测试触及 |
| 11 | 文档过期 | ✅（另有既有缺口） | 另发现：`reconcile_exit_nodes` 未接线是多 exit 同时生效的既有行为差距（非本区间引入） |
| 12 | 可选项 | ✅ | `certificateProofs` 在 proto（field 20）但 src 零引用 |
| C1 | #9 是效率非孤儿 | ✅ 主会话对 | `drop_stale_mux_sessions` 每拍清理 |
| C2 | #8662 对本仓安全 | ✅ | 双重门控：min 协商（主）+ capability（次） |

## 1. 逐条核实

### 1. ✅ peer-auth（#8493/#8745，v0.84.0）

上游（v0.84.0）：
- `management/internals/shared/grpc/peer_auth.go:16-26` `loginAuthPubKey`：缺 key 或长度≠32 → `""`，注释「the peer then gets legacy Signal and Relay tokens」。
- `peer_auth.go:34-47` `relayCredentials`：`authToken != nil` 时**只**返回 authToken，不再生成 relayToken。
- `management/internals/shared/grpc/token_mgr.go:163-170` `GenerateAuthToken`：`m.peerAuth == nil || keys.AuthPubKey == ""` → `nil, nil`。
- `signal/server/peer_auth.go:103-126` `authenticate`：`newPeerAuth` 无 key 返回 nil（:57-63）；`ErrMissingCredentials && required` → `errPeerAuthRequired`。
- `relay/cmd/root.go:63-75`：`AuthSecret=="" && !PeerAuthRequired` 报错；两者互斥。

本仓：
- `client/core/src/grpc.rs:645-655` `build_login_request`：`PeerKeys{ssh_pub_key, wg_pub_key}`，无 `auth_pub_key`（proto 副本仍是 v0.81.4，根本没有字段 3）。
- `client/core/src/connector.rs:2459-2479` `relay_apply`：`AuthToken::from_management(&relay.token_payload, &relay.token_signature)`，失败即「relay not updated」。
- `client/core/src/signal.rs:519-530`：请求 metadata 只插 `HEADER_ID`。

判定：默认兼容成立（management 侧以 authPubKey 缺席识别 legacy）；「不可半做」成立——只上报 authPubKey 会让 `relayCredentials` 走 `return nil, authToken`，本仓拿不到 relayToken，`relay_apply` 拒绝更新。另外 signal 半场单独做（不做 relay）也不会坏：signal 可认证、relay 仍 legacy（因为 authToken 由 management 签发后 relay 也需要 v2 信封；不做 relay v2 只是保持 relay legacy，**但此时 management 已停发 relay token**——所以 signal-only 也不行，必须三件齐：上报公钥 + signal metadata + relay v2）。修正执行层 D1 的「选项②只做 Signal 半场」：**该选项不成立**，因为 token 发放是全局的。

### 2. ✅ Signal 注册期探针（#8380，v0.83.0）

上游：`shared/signal/client/grpc.go:44-50`（常量与理由：ALB 扣留响应头，3s 间隔、10s 内最多 3 次）、`:398-421` `probeUntilRegistered`、`:682-689` `sendReceiveProbe`（Key=RemoteKey=自己，HEARTBEAT，unary `Send`）。
本仓：`signal.rs:519-561` `register()`：`tonic::Request::new(PendingStream)` + `tokio::time::timeout(self.request_timeout, connect_stream)`，之后要求 `HEADER_REGISTERED`；`signal.rs:1195-1204` `PendingStream::poll_next` 恒 `Pending`。`signal.rs:675-685` `send_heartbeat()` 帧形状与上游探针相同。

判定：同构成立。U1（本仓 signal 前是否有扣留头的代理）**待核**：仓库内 `docs/`、`client/core/src`、壳层均无 ALB/nginx/ingress 线索（grep 无命中）。上游专门修此问题说明至少官方 SaaS 所在环境存在此类代理，不能按「不会发生」处理。

### 3. ⚠️ Relay 写路径无超时（#8675，v0.84.0）——缺口对，机理错，级别应降

上游：`shared/relay/client/dialer/ws/conn.go:17` `writeTimeout = 10s`，`:79-82` 写超时 → 关连接。提交说明：「A stuck write kept the session mutex or the teardown waiting with it」。

本仓实读：
- `relay_client.rs:2466-2477` `send_io` 用 `io_tx.try_send(...)`：满即计 `outbound_dropped` 并返回 `Ok(())`，**从不阻塞**。注释也写明「A full queue counts as an upstream-shaped drop, never blocks」。所以主张里「`run_session` 在 `send_io(...).await` 分支内阻塞、IO_CAP=256 满时 35s 判死走不到」**不成立**。
- 真正无超时的写是 `relay_client.rs:2398-2430` `reader_loop` 里的 `write_owned(&mut ws, …).await`（`:2441-2463`，内部 `ws.write_binary` 无 deadline）。它在 `select!` 的 `io_rx.recv()` 分支内被 await，**写挂住时 reader 不再读入站**，于是 `run_session` 的 `last_inbound` 不刷新 → `:2341-2347` 的 35s `KeepaliveTimeout` **会**触发，会话循环退出并 `drop(io_tx)`。
- 残余后果：(a) 自愈要等 35s（上游 10s）；(b) `run_session` 返回后 reader 任务是被 `tokio::spawn` 出去的独立任务（`:2212`），`worker_main` 的 `join.abort()`（`:1921-1923`）只中止 `run_session`，**卡在写里的 reader 任务与 socket 不会被中止**，要等 TCP 自己报错才释放——每次写挂住泄漏一个任务+一个 dup socket 直到内核超时；(c) `GracefulClose` 分支的 `ack_rx.await`（`:2317`）会被卡住的 reader 拖住，但有 `worker_main` 的 2s 保险丝（`:1933`）兜底。
- 另：`:191` 注释「full I/O queue is unreachable while the command queue exists」不严谨——`EchoHealthCheck` 应答（`:2253-2256`）不经命令队列也会入 io 队列；但因 `try_send` 语义，这只造成丢帧不造成阻塞。

判定：✅「写路径无超时」；❌「会话循环被阻塞、35s 判死走不到」；级别建议 🟡（自愈变慢 + 资源泄漏，非卡死）。U5 可静态复现：`ws.rs:973-1089` 已有内存 duplex 测试夹具（`duplex_pair`/`DuplexEnd`），服务端不读、写入超过 duplex 容量即可让 `write_owned` 挂住。

### 4. ✅ Sync 路径 PermissionDenied 归 auth（#8382 关联 ⚠️）

上游：`client/internal/connect.go:405-409`（登录路径）、`:580-583`（重试循环因 Permanent 退出）、`:275-280`（defer：非 NeedsLogin 才回 Idle）三处都把 `PermissionDenied` 落到 `StatusNeedsLogin`。Sync 流的 Permanent 来自 `shared/management/client/grpc.go:444`（开流）与 `:476`（收流）。服务端确实会对已删除的 peer 在 Sync 上回 `PermissionDenied("peer is not registered")`：`management/internals/shared/grpc/server.go:291`。

本仓：`sync.rs:101-107` `from_management` 与 `:393-396` `run_events` 都把 `Auth` 当 Fatal 原样上抛；`connector.rs:7428-7440` 收到 `Auth` → `FatalError`，类 token 是 `auth`。壳层 `NetBirdUiModel.ets:1422-1425` 把 `auth` 显示为「设备未注册或 Setup Key 无效，请到设置重新配置」；`Index.ets:3564-3566` `loginRequired()` 只认 `NEEDS_LOGIN_CLASS`。登录路径（`connector.rs:7237-7246`、`:7353-7366`）是对的，只有 Sync 路径漏了。

#8382 的真实内容（`git show cb5b630b`）：新增 `PeerCompact.login_expired=15`，把 login-expired peer 在 **components/envelope** 建图路径上列入 offline；legacy `NetworkMap` 路径未改（`management/server/types/legacynmap/networkmap_components.go` 区间 diff 仅 1 行，`:143/:193` 仍把过期 peer 放进 `OfflinePeers`）。它**不**扩大本仓收到 PermissionDenied 的面。主张里「#8382 扩大过期判定到所有建图路径」对本仓（legacy）不成立，但不影响 #4 本身成立——触发场景是「运行中 peer 被删除/会话被服务端撤销」。

### 5. ✅ HA 选路无延迟维度（#7689/#8192，v0.82.0）

本仓 `wg_device.rs:1850-1908` `rebuild_route_overlay`：过滤 `!(session_established && expired)`，`min_by(alive → metric → key)`，无任何延迟输入；`connector.rs:4813-4815`、`:11116-11118` 明写不保留 latency。属客户端本地决策质量差距，无线上影响。

### 6. ✅ DNS 组无总预算（#8643，v0.84.0）

本仓 `dns_runtime.rs:572-600` `race_groups`：组内 `for server in group { upstream.exchange(...).await }` 严格串行；`dns_upstream.rs:21` `EXCHANGE_TIMEOUT = 4s` 每台一份；无组级 deadline。n 台全部超时 = n×4s 才放弃该组。上游提交说明：错峰启动 + 5s race deadline，先到的有效应答胜出。

### 7. ⚠️ srflx 缓存切网不清 —— 降为文档对齐

代码事实成立：`ice_mux.rs:284-285` `xor: HashMap<…>`，`:612-676` 仅 TTL（25s）过期，无 forget 入口。
但 U2 已核：**外壳切网必重建 WG socket**。`NetBirdVpnExtensionAbility.ets:2386`（`core.wg_fwd_open()`）→ `:2403`（`connectorWgSocketFeed`）→ `:2439`（`armIceMux()` → `connector_ice_mux_arm`）。核心侧 `peer_conn.rs:2187-2195` 每次 `IceMux::adopt` 新建 mux 并替换槽位；xor 缓存是 mux 实例字段，随旧 mux 消失。且 `connector.rs:6664-6675` `physical_network_changed` 已先调 `restart_for_network_change` 拆会话。因此上游 `ForgetMappings` 要解决的问题（mux 存活、映射过期）在本仓的切网流程里被「重建 mux」覆盖。只需在 `ice_mux.rs` banner 注一句。

### 8. ✅ foreign relay 死表项复用（#8605，v0.84.0）

`connector.rs:3937-3953` `foreign_client`：`foreign.get(&canonical)` 命中即 `return Some(entry.client.clone())`，不检查 `RelayState::Dead`（`relay_client.rs:1536` 有 `state()`）。清理在 `:4091-4099` `foreign_ended`（由另一任务 `recv()` 排空触发）。窗口小、后果是一次 lane 打开失败，🟡 合理。

### 9. ✅（⚪）mux 替换后整体重协商（#8288，v0.84.0）

`peer_conn.rs:2173-2203` 新建 mux；`:2224-2237` `drop_stale_mux_sessions` 把 `session.mux_ptr() != current` 的会话 `drop_session(Failed, "ice-mux-replaced")`；`:2879` 每拍调用；`:2199` arm 后 `notify(PumpWake::Mux)` 立即唤醒 pump。上游 `client/iface/udpmux/universal.go` 的 `UpdateConn` 保留注册只换 socket。本仓代价 = 每次切网全体 peer 一次 OFFER/ANSWER。

### 10. ✅ 两条不变量零断言

`grep -n "capabilities\|sync_message_version\|SYNC_MESSAGE_VERSION_COMPONENT\|network_map_envelope" client/core/src/*.rs`：只命中 `grpc.rs:811-812`（文档注释）、`sync.rs:81-83,144-145`（常量与判定），无任何 `#[test]` 断言 `build_peer_system_meta(...)` 的 `capabilities.is_empty()` / `sync_message_version == 0`，也无测试构造 `version=1 + network_map_envelope=Some` 验证 `Parse` 错误。

### 11. ✅ 文档过期（+ 既有行为缺口）

`docs/route-selection.md:40`「没有 exit 自动跳过（autoSkip）、没有 exit 互斥」；而 `route_selector.rs:62-70` 模块文档、`:392` `reconcile_exit_nodes`、`:494-520` 已实现；`connector.rs:947-949`、`:2975-2978` 明写只调 `filter_selected`。
补充（非本区间引入）：legacy `Route.skipAutoApply = 10` 在 v0.81.4 就有（引入于 2026-09-01 `e5c0cdf9` #7384），本仓 `network_map.rs:315` 已解码；上游 `client/internal/routemanager/manager.go:809-832` 每张图至多保留一个 exit（用户选择 > management 标记 auto-apply > 不选）。本仓不接线 → 账号有多个 exit node 时**全部默认生效**、`skip_auto_apply=true` 的 exit 也被自动应用。这是与官方的行为差距，建议单独立项决定，不混进上游对齐。

### 12. ✅ 可选项

`client/core/proto/management.proto:278` `certificateProofs = 20`（v0.81.4 已有），`client/core/src/*.rs` 对 `CertificateProof` 零引用。`sysHardwareUUID=21` 需先抬 proto。exit 接线见 #11。

### C1 ✅ 主会话对

见 #9：`drop_stale_mux_sessions` 是 pump 每拍的前置步骤，不是「孤儿」。U3（旧 mux 读线程由谁停）：旧 mux 的 `Arc` 只被槽位与会话持有；槽位在 `replace()` 时释放、会话在下一拍被拆；最后一个 `Arc` 落地触发 `IceMux::drop`（`ice_mux.rs:709-714`）→ `stop_reader()`。`connector.rs:8080` 拿到的返回值 `mux` 是新 mux，不延长旧 mux 寿命。无泄漏。

### C2 ✅ 主会话对，且证据比主会话给的更强

- #8662 整个提交只改 `shared/management/grpc/sync_message_versions.go`（+测试）：`DefaultSyncMessageVersion = HighestSyncMessageVersion`（:15）；`SyncMessageVersionFromConfig(nil)` 返回 Default（:34-36）。
- 服务端 `HighestSupportedSyncMessageVersion` 配置项仍在（`management/internals/server/config/config.go:69`），「移除配置项」并未删字段；nil → 服务端版本 = ComponentNetworkMap。
- **主门控是 min 协商**，不是 capability：`management/internals/shared/grpc/server.go:994-1005`（初始 Sync）与 `management/internals/controllers/network_map/controller/controller.go:274-285 / 425-436 / 714-725 / 841-852`（流式四条路径）都是 `HighestCommonSyncMessageVersion(server, SyncMessageVersionFromConfig(&peer.Meta.SyncMessageVersion)) == ComponentNetworkMap` 才发 components。本仓 `grpc.rs:816-831` `build_peer_system_meta` 恒发 0 → `SyncMessageVersion(0) = Base` → min = Base。`peer.Meta.SyncMessageVersion` 取自登录 meta（`server.go:652`）。
- **次门控** `account_components.go:35` `peer.SupportsComponentNetworkMap()` = `peer.go:251-253` → `HasCapability`（`peer.go:233-235`，`slices.Contains(p.Meta.Capabilities, …)`）；本仓 capabilities 空 → false。两层各自都足够。
- 副作用：#8662 之后 legacy peer 的 `GetPeerNetworkMapResult` 会多走一次 `GetPeerNetworkMapFromComponents → CalculateNetworkMapFromComponents`（服务端 CPU），与本仓无关。

## 2. 抽查「不适用」分类（3 条）

| 来源 | 条目 | 结论 | 证据 |
| --- | --- | --- | --- |
| analysis-protocol #16 | 「Relay 服务端写超时 / 早断后连接卡死 / 健康检查不阻塞 → 不适用（本仓 relay 客户端自研，域外）」 | ❌ **分类错** | #8675 改了**客户端** `shared/relay/client/dialer/ws/conn.go`（`writeTimeout=10s`）与 `dialer/quic/conn.go`；#8605 改了 `shared/relay/client/manager.go`。与 analysis-signal-relay R4/R5/R6 的判定互相矛盾，应统一为「建议跟进」（即 #3、#8） |
| analysis-signal-relay R9 | 「按 IP 连 relay 仍用 FQDN 作 Host（#8359）→ 不适用：本仓按 URL 主机名直连」 | ✅ 结论对，理由不准 | 本仓其实是「按解析出的 IP 拨号（`relay_client.rs:843` `protected_dns::resolve(&host, …)` → `connect_protected`），Host 头用 URL 里的主机名（`:2093` `url.host_header()`）」——已等价于 #8359 的修后行为，所以不适用 |
| analysis-auth C2 / analysis-protocol #18 | 「过期 peer 从 online/offline 剔除」 | ⚠️ 两份说法冲突，auth 对 | `legacynmap/networkmap_components.go:143,193` v0.81.4→v0.84.0 未改，legacy 路径仍把过期 peer 放 `OfflinePeers`；剔除只发生在 components 路径（`nmaptest/cases/login-expired-flag/case.json` 描述「Legacy mode is excluded: main ignores the persisted flag」）。对本仓分类仍是不适用 |

另核 2 条：`client/internal/peer` #8544「不适用」✅（本仓无 wgWatcher，活性由 `wg_device.rs:2604-2620` 的 handshake campaign deadline + carrier 承担，结构不同）；#8449 lazy connection「不适用」✅（本仓只解码 `lazy_connection_enabled`，`connector.rs:13391` 自报 false，不实现 lazy 连接）。

## 3. 漏网扫描（169 条标题逐条过）

重点路径 `client/internal/peer|signal|dns|routemanager`、`shared/`、`relay/`、`signal/`、`client/internal/networkmonitor` 均已在六份分析覆盖。未发现「六份都没提到且影响本仓」的变更。需要纠正/补记的 3 处：

1. **#8675/#8605 在 analysis-protocol 被判不适用**（见 §2），与 signal-relay 分析矛盾——合并时应取后者。
2. **既有缺口（非本区间）：exit-node 互斥与 `skip_auto_apply` 未接线**（§11）。不是上游 0.81.4→0.84.0 带来的，但 docs 说「没有」而代码「有但没接」，用户可见行为与官方不同。
3. **#8553（空主机名被 management 拒）**：本仓 `connector.rs:1039` 默认 `netbird-ohos`，不触发；记为已核查。

## 4. 解决方案（对确认项）

工作量：S ≤ 1 天 / M 2–5 天 / L > 1 周。全部不改两条不变量。

### S-A. Signal 注册期探针（#2）— S

- 目标：注册等待窗内每 3s 自发一枚自寻址 HEARTBEAT，使扣留响应头的代理放行；服务端零改动。
- 改动：`client/core/src/signal.rs` `SignalClient::register()`。`self.stub` 是 tonic 客户端，`Clone` 廉价——`let probe_stub = self.stub.clone();` 起 `tokio::spawn` 循环（`interval(3s)` → `build_message(self, Heartbeat)` → `encrypt_message` → `probe_stub.send(...)`），与 `timeout(request_timeout, connect_stream)` 用 `tokio::pin` + `select!` 并发，注册成功/失败/超时后 `abort()` 探针。帧构造复用 `send_heartbeat` 的 `build_message` 参数（把它抽成不借 `&mut self.stub` 的 `heartbeat_message(&self)`）。
- 对齐：`shared/signal/client/grpc.go:398-421`。有意偏离：探针 `Send` 失败只记日志不计入 session 的 Broken 统计（上游同样 `Debugf`）。
- 验收：`cargo test -p <core crate> signal`；新增单测：用一个只实现 `ConnectStream` 不回 header、但 `Send` 到达后才 `SendHeader` 的 mock service（`signal.rs:1228` 已有 `Endpoint::from_static` 测试骨架），断言 10s 内 `register()` 成功且收到 1–3 次 `Send`；对照用例（不回 header）仍在 `request_timeout` 后返回 `Timeout`。
- 风险/回退：探针在代理不扣留头的部署里是多余流量（每 3s 一帧，仅注册期）；回退 = 删掉探针任务。

### S-B. Sync 路径 PermissionDenied → needs-login（#4）— S

- 目标：运行中 peer 被删除/撤销后，壳层显示「需要登录」并给登录入口，而不是「Setup Key 无效」。
- 改动：`client/core/src/connector.rs` sync worker（`:7428-7440`）：`Err(e)` 若 `is_login_needed(&e)`（`grpc.rs:313-315`，7 或 3）→ `shared.record_error(&needs_login(&e))`（复用 `:7261-7269`）再 `transition(FatalError)`；其余 `Auth` 保持原状。不改 `sync.rs` 的 Fatal/Closed 划分（上游也是 Permanent）。
- 设计要点：账号模式（`setup_key` 为空）→ 停在 needs-login；setup-key 模式 → 上游也是 NeedsLogin，但本仓可在同一处**自动重跑一次 `login_sequence`**（无 key 登录 → 7 → 带-setup-key 注册），成功则继续 Sync，失败才落 needs-login。先做最小版（两模式都落 needs-login），自动重登作为可选增量，需人工决定。
- 验收：`connector.rs` 已有 `needs_login_is_its_own_class`（`:10282`）等单测旁新增：构造 `run_events` 返回 `Auth{status:7}`，断言 `last_error` 类 token 为 `needs-login`；壳层 `Index.ets` 无需改（`:3564` 已按类 token 判定）。
- 风险/回退：误把「服务端瞬时拒绝」当成 needs-login —— 服务端 Sync 上的 7 只有 `peer is not registered`（`server.go:291`）与 JWT 类，前者确实需要重登；回退 = 还原分支。

### S-C. Relay 写超时 + foreign 死表项（#3、#8）— S

- 目标：写挂住 10s 内结束会话交给重连；不留卡死的 reader 任务；foreign 表项为 Dead 时不复用。
- 改动：`relay_client.rs` `reader_loop`：`IoReq::Write`/`WriteCloseAndStop` 两分支把 `write_owned` 包进 `tokio::time::timeout(WRITE_TIMEOUT /*10s*/, …)`；超时 → `msg_tx.send(SessionMsg::Ended(RelayErrorClass::Ws)).await` 后 `break`（drop `ws` 关 socket）。新增常量 `pub const WRITE_TIMEOUT: Duration = Duration::from_secs(10);`，`RelayErrorClass` 可复用 `Ws` 或新增 `WriteTimeout`（新增需同步 `:596/:634/:668/:716/:1772` 的映射表）。`connector.rs:3950-3953` `foreign_client` 命中后 `if entry.client.state() == RelayState::Dead { self.close_foreign(&canonical, "dead-on-reuse"); }` 再走新建路径。
- 对齐：`shared/relay/client/dialer/ws/conn.go:17,79-82`；`shared/relay/client/manager.go` 的 `OpenConn` 重拨。
- 验收：用 `ws.rs:973-1089` 的 duplex 夹具写 `reader_loop` 测试：服务端不读，先灌满 duplex 容量再投递一帧 `IoReq::Write`，用 `tokio::time::pause` 推进 10s，断言 `msg_rx` 收到 `Ended`、reader 任务结束；foreign 用例：表项 state=Dead 时 `foreign_client` 返回的 client 不是旧实例。
- 风险/回退：10s 阈值在极慢链路误杀 —— 上游同值；回退 = 去掉 `timeout` 包装。

### S-D. 两条不变量补测试（#10）— S

- 改动：`grpc.rs` 测试模块新增 `build_peer_system_meta_keeps_capabilities_empty_and_version_base`；`sync.rs` 测试模块新增 `components_envelope_is_rejected_loudly`（`SyncResponse{version:1, network_map_envelope: Some(..)}` → `Err(Parse)`）与 `version_base_with_plain_map_is_accepted`。
- 验收：`cargo test -p <core> grpc sync`。
- 与抬 pin 的关系：测试写在 proto 字段名上（`capabilities`、`sync_message_version`），抬 pin 后字段号不变，测试照跑——这正是抬 pin 时「只重跑受影响门禁」的那一组。

### M-A. DNS 组总预算（#6）— S/M

- 目标：一组 N 台上游整体 ≤5s 有答案，且不因逐台串行放大到 N×4s。
- 改动：`dns_runtime.rs` `race_groups` 的组内循环改成 `JoinSet`：第 i 台在 `i * (5s / N)` 后启动，每台包在 `timeout_at(group_deadline, exchange)` 里；首个非 SERVFAIL/REFUSED 应答胜出并 `abort_all`。
- 对齐：#8643 提交说明（错峰启动 + 5s race deadline）。有意偏离：保留本仓 `EXCHANGE_TIMEOUT=4s` 作为单台 I/O 上限，但受组 deadline 约束。
- 验收：`dns_runtime.rs` 现有测试模块加：两台上游都拖 >4s，断言 ≤5s 内返回第一台的有效应答；全部无响应时 ≤5s 返回 `None`。
- 风险/回退：并发两台查询比串行多一倍瞬时请求数；回退 = 还原循环。

### L-A. peer-auth（#1）— 条件必跟进 — L

- 触发条件：目标部署（自建或 SaaS）宣布启用 `peer-auth.required` / `--peer-auth-required`；或上游把 authToken 发放改为对 legacy peer 也发。
- 目标：本仓能以 Management 签发的 token + Ed25519 proof 通过 Signal 与 Relay 认证。
- 改动点（必须同一增量落地）：
  1. proto 副本抬到 v0.84.0（`PeerKeys.authPubKey=3`、`NetbirdConfig.authToken=7`）；
  2. 身份密钥：Ed25519 seed 生成与持久化（壳层 device config；`credential.rs` 目前无安全存储）；签名用 `ring::signature::ED255191999`（rustls/tonic 已带 ring，无新依赖）；
  3. `grpc.rs` `build_login_request` 填 `auth_pub_key`；`network_map.rs` `NetbirdServers::from_proto` 读 `auth_token`；`connector.rs` `relay_apply`：有 `auth_token` 走新 token 类型（算法字节 2，不复用 `relay.rs:251-330` 的 HMAC `AuthToken`）；
  4. `signal.rs`：`register()` 与 `send()` 的 metadata 注入 4 个键（`shared/peerauth/wire.go:14-20`），proof 每 5 分钟重签（`shared/signal/client/grpc.go:200-215`）；
  5. `relay.rs`/`relay_client.rs`：协议 v2 信封（`shared/relay/messages/message.go:344-395`）、`MAX_HANDSHAKE_SIZE` 212→8192、编解码按连接协商版本参数化、握手携带 proof（`wire.go:44-70`）。
- 验收：对上游 v0.84.0 的 signal/relay 以 `--peer-auth-required` 起本地服务（`relay/` + `signal/` 可直接 `go run`，属测试夹具不进产品）做互通：注册成功、`Send` 成功、relay Auth 成功；去掉 authPubKey 的对照用例必须拿不到 relay token（验证不可半做）。
- 风险/回退：功能开关放在 config（默认关 = 不上报 authPubKey，走 legacy），回退只需关开关。

### 条件项的小前置（可先做）— S

peer-auth 未实现前，至少让失败可诊断：`signal.rs:1159-1162` 收到 `Unauthenticated` 时日志/类 token 标出「服务端要求对端认证（peer-auth-required）」；relay `AuthRejected`（`relay_client.rs:1892-1896`）同理。不改重试语义。

### 文档 — S

- `docs/route-selection.md:40`：改为「exit 互斥与 autoSkip 已在 `route_selector.rs` 实现，v1 刻意不接线（`connector.rs:947-949`）」；是否接线另立决定（见 §3 第 2 点）。
- `ice_mux.rs` banner：注明「本仓以切网重建 mux 代替上游 `ForgetMappings`」（#7）。
- 记录已知差距：HA 选路不感知延迟（#5）、mux 替换触发全量重协商（#9）。

### 明确不做（本轮）

- #5 HA 延迟感知（L）：需 ICE RTT 落 peer 状态 + EWMA/噪声带 + dwell，收益依赖「同网络多 HA 路由对端」场景，先记差距。
- #9 mux `UpdateConn`（M/L）：需把 `Inner.fd` 改为可替换并重跑 reader poll；先用真机量一次切网后的 ICE 收敛时间再定。
- #12 证书姿态：与官方 iOS/Android 同档（不支持）。

## 5. pin 意见

**抬到 v0.84.0**：tag `v0.84.0`（annotated tag 对象 `29b71cc3f4541ea119721d489375cbd225b23296`）→ commit `22eac80ddcb056b2c4738309240bda2711bafd98`。

理由：
- `management.proto` 区间内只有 v0.84.0 一次变化，+76/−5 纯增量（亲读 diff：`authPubKey`、`serverVNCAllowed`、`sysHardwareUUID`、`authToken`、`vncAuth`、`login_expired`、`session_*`、`skip_auto_apply`、新 message/enum），`signalexchange.proto` 逐字节未变；prost 跳过未知字段，wire 行为不变。
- 不抬的代价：peer-auth（L-A）与 `sysHardwareUUID` 都要先抬 proto，晚抬不如与 S-D（不变量测试）一起抬，让测试在新 proto 上跑一次即完成「只重跑受影响门禁」。
- 不抬到 v0.83.2 的理由：它缺 peer-auth 字段，后面还得再抬一次。
- 依赖评审：go.mod 变化（ice/wireguard-go 模块重命名、quic-go 不变）对 Rust 核心无依赖影响；本仓不引入任何 Go 依赖。
- 受影响门禁：仅 `client/core` 的 build.rs codegen 构建 + `grpc`/`sync` 单测 + `client/core/proto/README.md` 的来源/sha 更新。submodule 抬 ref 需要 fetch（由执行者在其环境完成，本次未动）。

## 6. 优先级（我的顺序）

1. **S-B Sync PermissionDenied → needs-login**：用户可见的错误状态，改一处分支。
2. **S-A Signal 注册期探针**：上游同构修复、代价极小；一旦命中是「完全连不上」。
3. **S-C Relay 写超时 + foreign 死表项**：自愈 35s→10s，止住任务/socket 泄漏。
4. **抬 pin v0.84.0 + S-D 不变量测试**：零行为变化，为 peer-auth 铺路并把两条不变量钉死。
5. **M-A DNS 组总预算**：慢链路下 DNS 可用性。
6. **文档三处**（#7、#11、已知差距）。
7. **L-A peer-auth**：按部署触发条件排期；先做可诊断前置。
8. **exit 互斥/autoSkip 接线**：单独立项（既有差距，非本区间）。
9. **#5 HA 延迟 / #9 mux UpdateConn / #12 证书姿态**：记差距，等场景。

## 7. 未核实项状态

- U1：**待核**（仓库内无 signal 反代线索；需运维确认 SaaS/自建的 signal 前置）。
- U2：**已核** — 外壳切网重建 WG socket 并重 arm（§7）。
- U3：**已核** — 旧 mux 由最后一个 `Arc` 的 `Drop` 停读线程（§C1）。
- U4：**已核，与上游对等** — 本仓未设 `max_decoding_message_size`（tonic 默认 4MiB）；上游 management 客户端同样未设（`git grep MaxCallRecvMsgSize` 在 `shared/management/client`、`client/internal` 无命中；只有 daemon IPC 用 16MiB）。超大帧两侧都收到 `ResourceExhausted` → 本仓映射 `Server` → 退避重试（`grpc.rs:281`），与上游「silent retry」一致。不需要改。
- U5：**可静态复现**（duplex 夹具，见 S-C 验收）。
