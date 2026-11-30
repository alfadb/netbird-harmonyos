# 上游 v0.81.4→v0.84.0 差异评估：DNS / 路由管理 / 出口节点 / 网络映射 / 与路由相关的防火墙

> 性质：**只读分析**。本文不改任何受版本控制文件（`artifacts/` 已被 `.gitignore:56` 忽略）。
> 本仓：`/home/worker/work/base/netbird-harmonyos` @ `95615e2`（0.0.59），工作树干净。
> 上游：`artifacts/upstream-eval-2026-11-30/netbird`（独立克隆，含 v0.81.4…v0.84.0 全部 tag），只做 `git diff`/`git show`/`git log`，**未 checkout/pull/fetch/reset**。
> 覆盖范围：`client/internal/dns`（13 文件全读）、`client/internal/routemanager`（17 文件）、`client/firewall`（只看路由/出口/映射相关）、`management/*` + `shared/management/*` 中 **构造本仓已读 NetworkMap 字段**的部分。
> 分类口径：必跟进 / 建议跟进 / 可选 / 不适用，见 §5。

---

## 0. 摘要（先看这五条）

1. **DNS 语义面在 0.82–0.84 实际只动了「组内上游怎么试」和「unix resolv.conf 修复」，没有动匹配域/primary/search domains/hosts/缓存/DNS proxy**：`client/internal/dns` 在区间内只有 3 个相关提交（#8207 / #8280 重构 / #8643），`server.go`、`host.go`、`local/local.go`、`resutil/`、`types/` 逐字节未变。→ 本仓 `dns_resolver.rs` 的语义对齐锚点 `67c2041` 仍然成立。
2. **唯一有实质语义变化的 DNS 改动是 #8643（v0.84.0）**：组内上游从「按组大小切分预算后顺序试」改成「错峰启动 + 慢查询保留 + 5s 组总预算」。本仓是「每台上游完整 4s、严格顺序、无组总预算」（`dns_runtime.rs:572-600`、`dns_upstream.rs:21`）。**上游 0.81.4 的那个缺陷在本仓结构上不成立**（我们从不切分预算），真实差异是**缺 5s 组总预算**（N 台全死最坏 N×4s）。→ **建议跟进 1 条**。
3. **路由选择的语义面（哪些路由被选、exit 互斥、NetID 语义）在区间内完全没动**：`client/internal/route/` 与 `client/internal/routeselector/` 的 `git diff --stat` 为空；**exit-node 语义没有再次改动**（全仓 diff 里 `exit` 只出现在注释/测试/systemops(darwin)）。变的是**「HA 候选里由哪个 peer 承载」**：v0.82.0 #7689 把打分制换成「连接状态 → metric → 直连>中继」分层 + 延迟 tie-break（20ms/20%/4σ、30s dwell、30s 周期复评）+ 中继宽限 `NB_HA_RELAYED_SWITCH_DELAY`（默认 30s）。本仓的同一决策点在 `wg_device.rs:1859-1925`，规则只有「活会话 → metric → 公钥序」，**无 direct>relayed 分层、无延迟源、无 dwell**。→ **建议跟进 1 条（含 3 个子缺口）**。
4. **NetworkMap 已读字段（1–7）的服务端构造语义在区间内没有破坏性变化**：`PeerConfig` 只是一次构造两处赋值（等价重构）；`Routes`/`DNSConfig`/`Serial` 转换函数未改；`offlinePeers` 的 login-expired 规则**旧路径未改**（新增的 `PeerCompact.login_expired` 只走 components 路径）。新增的都是纯增量字段（`NetbirdConfig.authToken=7`、`PeerKeys.authPubKey=3`、`NetworkMap.vncAuth=14`、`NetworkResourceRaw.skip_auto_apply=10`），本仓不读→忽略即可。→ **必跟进 0 条、不适用 10 条、可选 1 条**（明细见 §3）。
5. **跨域发现（非本域，建议转给 relay/signal 域）**：v0.84.0 #8493 引入「Management 签发的 peer 绑定 token」。服务端**只对送了 `authPubKey` 的 peer 签发**，本仓不送 → 继续拿 legacy relay token，官方明说「旧客户端继续可用」。但运维一旦在 Relay/Signal 上做完成迁移（`--peer-auth-required`），本仓会被**直接拒绝**。→ 记为 §6 必须人工决定第 5 条。

---

## 1. DNS（`client/internal/dns`，13 文件全读）

### 1.1 逐文件摘要（`git diff v0.81.4 v0.84.0 -- client/internal/dns`，共 13 文件 / +547 −130）

| 文件 | 行数 | 行为变化 | 归属 |
| --- | --- | --- | --- |
| `upstream.go` | 113 | **语义变化**：`tryRace` 在组内 >1 台时改调 `tryRaceStaggered`——按 `max(5s/组大小, 2s)`（`raceMinPerUpstreamTimeout`）**错峰启动下一台**，已启动的查询保留到 5s race deadline，先答者胜并取消其余；新增 `unansweredFailures`（被取消的慢上游在日志里留痕）。单台组的 `queryUpstream` 超时从「切分预算」改回 `u.upstreamTimeout`（= `UpstreamTimeout` 4s）。`ExchangeWithNetstack` 等只改类型名 | #8643 (v0.84.0, `72d4da4a`) |
| `upstream_general.go` | 4 | 类型改名 `netstack.Net`→`wgbackend.NetstackNet` | #8280 (v0.82.0) |
| `upstream_test.go` | +154 | 新 stagger 语义的测试（慢主上游 + 快备上游、错峰时序） | #8643 |
| `response_writer.go` | 5 | `tun.Device`→`wgbackend.TUN` | #8280 |
| `tcpstack.go` | 9 | 同上（`tcpDNSServer.tunDev`、`dnsEndpoint.tunDev`） | #8280 |
| `service_memory.go` | 4 | 同上（`dev.Device`→`dev.TUN`） | #8280 |
| `wgiface.go` / `wgiface_windows.go` | 5 / 5 | `GetNet() *netstack.Net`→`*wgbackend.NetstackNet` | #8280 |
| `file_parser_unix.go` | 96 | **语义变化**：`parseResolvConfFile` 拆出 `parseResolvConf([]byte)` + `parseResolvConfLine` + `newResolvConf()`，解析可对**内存内容**做，返回的 `*resolvConf` 永不为 nil | #8207 (v0.82.0, `7420c979`) |
| `file_repair_unix.go` | 103 | **语义变化**：`watchFileChanges` 改为「先补一次检查（防止 arm 前落地的改动没有事件）→ 循环里同时收 `Events` 与 `Errors`（队列溢出也触发复查）→ 修复期间**不再 Remove/Add watch**，靠 `bytes.Equal(content, lastWritten)` 跳过自己写入的回显」；`repairConfFn` 返回写入内容 | #8207 |
| `file_unix.go` | 10 | `updateConfig` 返回写入的字节，供 repair 比对 | #8207 |
| `server_test.go` / `file_repair_unix_test.go` | 4 / 165 | 配套测试 | #8207 |
| **未改** | — | `server.go`、`host.go`、`host_*`、`local/local.go`、`resutil/resolve.go`、`types/types.go`、`config/domains.go`、`mgmt/`、`hosts_dns_holder.go`、`upstream_android.go`、`upstream_ios.go`、`server_android.go`、`server_ios.go`、`notifier.go`、`service_listener.go`、`unclean_shutdown_*` | — |

> 关键否定证据：`git diff --stat v0.81.4 v0.84.0 -- client/internal/dns` 只列出上表 13 个文件。**匹配域选择、primary 边界、search domains 合并、hosts 记录、缓存/TTL、DNS proxy/监听、mobile 专有项在区间内零改动**。

### 1.2 判定表

| # | 上游变更 | 版本/PR | 影响面 | 本仓对应（file:line） | 分类 | 证据 | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| D1 | 组内上游改为**错峰并发**：下一台在「前一台失败」或「前一台份额用完（≥2s）」时启动；**已启动的慢查询保留到 5s 组 deadline，晚到的答复仍会被采用**；race 总时长由 `raceMaxTotalTimeout=5s` 封顶 | v0.84.0 / #8643 / `72d4da4a` | 同一匹配域有多台上游时（私域组、物理 DNS 组）的解析成功率与尾延迟 | `dns_runtime.rs:572-600`（`race_groups`：**组间并发、组内严格逐台**，每台完整 4s，失败/`SERVFAIL(2)`/`REFUSED(5)` 继续、`NXDOMAIN` 采信，见 `:587`）；`dns_upstream.rs:21`（`EXCHANGE_TIMEOUT=4s`，注释指明对齐上游 `upstream.go:92 UpstreamTimeout`，v0.84.0 该常量仍为 4s）；`dns_resolver.rs:32`（"Race groups; retain server order within each management group"）；`docs/native-dns.md:46-47` | **建议跟进** | 上游：`client/internal/dns/upstream.go`（`tryRace` → `tryRaceStaggered` + `unansweredFailures` + 常量注释改写，v0.84.0 L96-107/L383-474）；本仓：上述行号 | **不是照抄**：0.81.4 的缺陷是「per-upstream 被切成 5/N 且总时长 5s，高 RTT 链路上晚到答复被丢弃」——本仓从不切分预算（每台都是 4s、且不并发），该缺陷**结构上不成立**。真实差异是**缺 5s 组总预算**：3 台全死的私域组最坏 12s，OS/应用侧通常先超时。建议：给「一次 race」（含物理 fallback 组）加 5s 总预算；顺带采用 stagger（`max(5/N,2s)` 提前启动 + 保留慢答复），这样尾延迟与成功率都对齐上游 |
| D2 | unix file mode：resolv.conf 监视在修复期间保持 armed；同时收 fsnotify 的 `Errors`；用「自己写入的内容」识别回显，不再靠 Remove/Add watch 竞态 | v0.82.0 / #8207 / `7420c979` | 只影响「直接改写 /etc/resolv.conf」的 Linux/macOS host 配置模式 | 无对应面：本仓不发 resolv.conf，DNS 由壳在 `VpnConnection.create` 里声明（`docs/native-dns.md:89-90`：ready=true 且地址有效时声明虚拟 DNS、设置 search、加 `source=local-dns` 的 `/32` 路由） | **不适用** | 上游 `file_repair_unix.go`（`watchFileChanges` 改写 / 新增 `checkAndRepair`）、`file_parser_unix.go`（`parseResolvConf` 可从字节解析）、`file_unix.go`（`updateConfig` 返回写入内容） | 无 |
| D3 | `wgbackend` 类型迁移：`tun.Device`→`wgbackend.TUN`、`netstack.Net`→`wgbackend.NetstackNet`（`client/iface/wgbackend` 新包） | v0.82.0 / #8280 / `abf50e3a` | 纯 Go 类型改名，无行为变化 | 无对应面（本仓 Rust，不自建 wg 后端类型树） | **不适用** | 13 个文件里 9 个的 hunk 只改类型名；`response_writer.go`/`tcpstack.go`/`service_memory.go`/`wgiface*.go` 均无逻辑行变化 | 无 |
| D4 | 客户端**自身**解析 STUN/TURN 主机名时，IPv6-only 查询会带 search domain 逐个重试（Go resolver 行为）；改为一次 `LookupNetIP("ip")` 再按族挑第一个 | v0.84.0 / #8564 / `eb2aa284` | 客户端自己出网的 STUN/TURN 名字解析（不是代答用户查询） | `ice.rs:1244-1320`（libc `getaddrinfo` + `AF_INET`/`SOCK_DGRAM` 提示，**从不发 IPv6-only 查询**）；`ice.rs:128-130` IPv6 STUN URI 本就是硬拒绝；`docs/native-dns.md:56`（非 53 端口/IPv6 上游走普通 socket） | **不适用** | 上游 `client/internal/stdnet/stdnet.go`（`resolveAddr`：`lookupNet := ipNet; if ipNet=="ip6" {lookupNet="ip"}` + `firstOfFamily`） | 无。**若将来支持 IPv6 STUN**，按 #8564 的结论做（A+AAAA 一起查再按族挑），否则会重演 search-list 泄漏 |
| D5 | DNS 语义文件在区间内零改动（匹配域/primary/search/hosts/缓存/proxy/mobile 专有项） | v0.81.5…v0.84.0 全部 | 本仓 `67c2041` 语义锚点的有效性 | `dns_resolver.rs:1-3`（锚 `67c2041 engine.go`/`server.go`/`host.go`/`local/local.go`）、`dns_runtime.rs`、`protected_dns.rs`、`docs/native-dns.md:5` | **不适用（无变化）** | 见 §1.1「未改」清单；`git log --since=2026-10-20 v0.84.0 -- client/internal/dns` 仅 3 条（#8643/#8280/#8207） | 无需重估 `docs/native-dns.md` 的语义结论 |

---

## 2. 路由管理（`client/internal/routemanager` + 路由选择语义）

### 2.1 区间内语义变化清单

| # | 上游变更 | 版本/PR | 影响面 | 本仓对应（file:line） | 分类 | 证据 | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| R1 | **HA 路由 peer 选择重写**：打分制（metric×10 + connected 10 万 + 非中继 +1 − 延迟秒）→ 分层比较 `connected → metric → 直连>中继`，同层再用**延迟**；切换需过闸：`latencySwitchMinGain=20ms`、`latencySwitchGainPercent=20%`、`4σ` 噪声（两路噪声正交相加）、`latencySwitchMinDwell=30s`（只约束延迟型切换）、未测延迟的当前 peer 有 `unmeasuredLatencyHold=30s` 兜底、`unknownLatency=10s` 排名 | v0.82.0 / #7689 / `f6294960` | 同网段多候选（含 exit 0/0 同域：`hasDefaultRoute` 走同一 Watcher）由谁承载；**每次切换都会重置经该 peer masquerade 的 TCP 流** | `wg_device.rs:1859-1925`（`rebuild_route_overlay`：候选过滤 + `min_by`＝**活会话优先 → metric 小者 → 公钥字典序**）；`wg_device.rs:24-30`（模块 banner 自述同一规则）；`connector.rs:4813`、`connector.rs:11117`（"No latency and no state-change timestamp: **neither is retained anywhere**"） | **建议跟进** | 上游 `client/internal/routemanager/client/client.go` 新增 `routeCandidate`/`tierCompare`/`winsOnlyOnRelay`/`switchMargin`/`shouldSwitchRoute`/`relayedSwitchDue`/`trackRelayed`/`trackUnmeasured`/`holdLevel`（v0.84.0 L28-215、L373-700）；release-v0.82.0.md L5-11 | 分三步、按性价比：(a) **先补「直连>中继」分层 + 宽限**——本仓已有 `carrier_attached`/`on_carrier`/`peer_relays` 事实（`connector.rs` status 文档、`wg_device.rs` `carrier`/`on_carrier` 字段），可直接在 `rebuild_route_overlay` 的 `min_by` 里插入一层；(b) **补 dwell/不自抖**：把「同层同 metric 的候选不要在会话抖动时来回切」写进选择规则（我们现在只按 `session_established` 判活，会话抖动就会切）；(c) **延迟 tie-break** 需要新增 per-peer RTT 源（本仓完全没有），属较大增量，可后置并单独评估 |
| R2 | 路由 peer 的**状态通知**不再携带快照：`peerStateUpdate` 从 `map[string]RouterState` 改为 `chan struct{}`（容量 1、`default` 丢弃），循环里**读当前状态** `getRouterPeerStatuses()`，避免「每个 peer 一个订阅、事件乱序到达导致拿到旧状态」 | v0.82.0 / #7689 | 路由 peer 状态收敛的正确性 | 无同构面：本仓 HA 选择在每次 map/endpoint 变化时**同步全量重算**（`wg_device.rs:1681-1750` `set_peers` → `rebuild_route_overlay("peers-updated")`；`set_managed_routes` 同样重算），不存在跨订阅快照 | **不适用（结构不同）** | 上游 `client.go`（`newPeerStateUpdate()`、`watchPeerStatusChanges`、`Start` 三个 `recalculateRoutes(.., w.getRouterPeerStatuses())` 分支） | 无 |
| R3 | `keepChosenRoute` + `ReconcileAllowedIPs`：路由 peer **连接（或重建）时**重放它的 routed allowed IPs；`WatcherConfig.ReconcileAllowedIPs` 由 `DefaultManager.ReconcilePeerAllowedIPs` 注入 | v0.82.0 / #7689（`Manager` 接口里的 `ReconcilePeerAllowedIPs` 在 0.81.4 已有，0.82 起由 Watcher 调用） | 「被 peer 更新重建的 peer 只剩 overlay /32，管理网段丢失」这类缺陷 | 无同构面：`wg_device.rs:1681-1750` 每次 `set_peers` 先全量重置 `base_allowed_ips` 再 `rebuild_route_overlay`；`wg_device.rs:1906-1919`（pass 3）对**每个** peer 重算 `allowed_ips = base + 选中网段`。被重建的 peer 天然拿回管理网段 | **不适用（结构不同）** | 上游 `client.go`（`keepChosenRoute`/`reconcileRoutedAllowedIPs`/`recalculateRoutes` 注释「a peer recreated by a peer update comes back with its overlay addresses only」）、`manager.go`（两处 `ReconcileAllowedIPs: m.ReconcilePeerAllowedIPs`） | 无。**但值得留一条回归用例**：`set_peers` 把某 peer 删掉再加回（模拟重建）后，`wg_peers[].allowed_ips` 必须仍含它承载的管理网段 |
| R4 | Watcher 生命周期：`lifecycleMu` + `started/stopped`/`done`，`Stop()` 等 `Start` 循环退出后再清理 allowed IPs；`Start` 前 `Stop` 也是安全的 | v0.82.0 / #7689 | 「Stop 与 recalculate 并发 → 留下无人认领的 allowed IPs」 | 无同构面：本仓 stop 语义是 `WgDevice::clear()` 整体丢弃 peer 集合与 overlay（`wg_device.rs` `clear()`），设备对象生命周期由 connector 独占 | **不适用（结构不同）** | 上游 `client.go`（`Start`/`Stop` 的 hunk） | 无 |
| R5 | 新增 30s 周期复评 ticker（`routeReevalInterval = latencySwitchMinDwell`）+ `relayedHold` 定时器：延迟漂移/被 dwell 推迟的切换不需要等外部事件 | v0.82.0 / #7689 | 切换时机（只在有延迟判据时才有意义） | 本仓为**纯事件驱动**：`set_peers`/`set_managed_routes`/`set_endpoint` 变化才重算 | **不适用**（随 R1(c) 一起才有意义） | 上游 `client.go` `Start()` 的 `reeval`/`relayedHoldC` 分支 | 与 R1(c) 合并评估 |
| R6 | 路由 peer 切换发布 **system event**（`Routing peer changed` / `No routing peer available`，带 previous_peer/peer/reason；默认路由沿用 exit 自己的 connect/disconnect 事件） | v0.82.0 / #7689 | 状态可见性（`netbird status -d`、debug bundle、通知） | 无 SystemEvent 通道：本仓状态经 `connector_status` JSON 导出（`lib.rs:97` 的冻结字段表），无事件流 | **不适用（UI/事件面）** | 上游 `client.go`（`routingPeerSwitchEvent`/`routingPeerLostEvent`） | 无（可选：给壳加一条「路由承载 peer 变更」的状态字段） |
| R7 | 桌面网络变化不再重启引擎（默认路由变化时就地恢复控制面/中继/直连；`RefreshUnderlay` 只在 darwin 有实现） | v0.84.0 / #8288 / `b2990a68` | 修复「重启引擎会短暂移除 exit 路由/DNS/接口，overlay 流量可能落到物理网卡」 | 无对应面：本仓没有网络监视器；壳在地址/search 变化时做**受控 VPN recreate**（`docs/route-selection.md:32`、`:42` 已如实登记「切换瞬间可能短暂中断，未测量」）。这是同一类风险的另一种形态，不是同一缺陷 | **不适用（桌面守护进程）** | 上游 `client/internal/engine.go`（`startNetworkMonitor`/`underlayLoop`/`redialOnUnderlayChange`）、`routemanager/systemops/systemops.go`（`RefreshUnderlay`）、`systemops_refresh_other.go`（`//go:build !darwin \|\| ios` → 空实现）、`manager.go`（`RefreshUnderlay` + `stopped` 守卫） | 无。**本仓同类风险仍在**（recreate 窗口），与上游此改动无关 |
| R8 | `#8216` Linux 默认路由变化检测、`systemops_darwin.go`(+182)/`systemops_windows.go`(+52) underlay 相关改造 | v0.82.0 / v0.84.0 | 平台专有 systemops | 无对应面 | **不适用（平台专有）** | `client/internal/routemanager/systemops/*_darwin.go`、`*_windows.go`、`client/internal/networkmonitor` | 无 |
| R9 | **路由选择语义文件零改动**：`client/internal/routeselector/routeselector.go`、`client/internal/route/`（`Route`/`NetID`/`HAMap`/`MaxMetric`/`MinRangeBits` 等）在区间内**完全没改**；`client/internal/routemanager/selection.go` 也没改 | v0.81.5…v0.84.0 全部 | 「哪些路由被安装」、exit 互斥/autoSkip、NetID 分组语义 | `route_selector.rs:34-36`（锚 `f5707c3`）→ **仍然成立**；`network_map.rs:300-317`（`Route` 全字段解码，含 `skip_auto_apply`）未受影响 | **不适用（无变化）** | `git diff --stat v0.81.4 v0.84.0 -- client/internal/route/ client/internal/routeselector/` = **空**；`git log --since=2026-10-20 v0.84.0 -- client/internal/routemanager` 只命中 `client/` 子目录（#7689/#8288/systemops） | 无需重估 `docs/route-selection.md` 的选择语义；**但该文档第四节口径已过期**，见 §2.2 缺口 7 |

### 2.2 exit-node 缺口清单（更新后）

> 判定基准：上游 `routeselector.go` + `routemanager/selection.go`（本仓锚 `f5707c3`，**区间内未变**）+ 本仓 0.0.59 代码实际接线情况。
> **重要更正**：`docs/route-selection.md:40` 说「没有 exit 自动跳过（autoSkip）、没有 exit 互斥」——这两条**纯选择模块已实现**（`route_selector.rs:63-75`、`:367` `set_exclusive_exit_node`、`:392` `reconcile_exit_nodes`、`:494-520` `filter_selected_exit_nodes`），但**生产路径没有调用**。

| # | 缺口 | 上游依据 | 本仓证据 | 状态 / 变化 |
| --- | --- | --- | --- | --- |
| E1 | **autoSkip（`skip_auto_apply` 对 exit 的过滤）没有接进生产路径** | `routeselector.go applyExitNodeFilter`（区外未变） | 纯模块：`route_selector.rs:63-75`、`:494-520` 已实现；生产：`connector.rs:947-949` 与 `:2975-2978` **明确写「exit-node reconciliation / `skip_auto_apply` / exclusive auto-selection are deliberately NOT invoked」**，唯一过滤点是 `filter_selected`（`:2042`、`:2982`），它只看 `deselected_routes`/`deselect_all`（`route_selector.rs:480-485`） | **仍未接（缺口=接线）。本次区间无变化** |
| E2 | **exit 互斥没有接进生产路径**（同请求内取消其它 exit、map 变化后 reconcile；上游保证「至多一个 exit NetID 生效」） | `selection.go`/`manager.go`（`SetExclusiveExitNode`/`updateRouteSelectorFromManagement`；区外未变） | 纯模块：`route_selector.rs:367`/`:392-415`；生产：同 E1 的注释与调用点 | **仍未接。本次区间无变化** |
| E3 | **IPv6 exit（`::/0`、`-v6` 配对）** | `SyncPairedSelection`/`mirrorV6ExitPairSelections`（区外未变）；v0.84.0 API 文档串亦写「exit node 的 `::/0` 对应项按 peer 生成、不在列表里返回」 | `network_map.rs:300-306`（`ManagedRoute::from_proto`：非 IPv4 前缀 → `Ok(None)` **跳过并记录**）；`route_selector.rs:76-79` 明确记载「无 IPv6、无 -v6 exit 配对」 | **仍是缺口。本次区间无变化** |
| E4 | **HA 候选里由谁承载 exit（0/0 与普通网段同域）**：缺「直连>中继」分层、缺延迟判据、缺 dwell | **v0.82.0 #7689 新增**（见 R1） | `wg_device.rs:1859-1925`（活会话 → metric → 公钥序） | **本次区间新增的缺口（唯一新增项）** |
| E5 | exit 生效时 DNS 走向 | 上游 exit（0/1、128/1 抢系统表）下全部流量走隧道；客户端自身 DNS 出网另有 underlay 绑定 | 本仓：物理 fallback 直接查物理 DNS（`dns_runtime.rs:558-570` `physical()` ← `supply.dns_servers()`），管理组上游按 `dns_upstream.rs:82-90` 只在「恰好是当前物理 DNS 且 53 端口」时受保护。exit 生效后**用户查询**的去向差异未核实 | **待核（见 §7 第 5 条）**，不列为已证缺口 |
| E6 | exit 切换的即时性 | 上游可在原地改路由/peer | SDK API 26 无就地改路由（`docs/route-selection.md:32`、`:59`），只能销毁重建 VPN；`docs/route-selection.md:42` 已登记「切换瞬间可能短暂中断，未测量」 | **仍是缺口（平台限制，非上游问题）。本次区间无变化** |
| E7 | 文档口径过期 | — | `docs/route-selection.md`（v0.0.12 文档）§四 与实际代码（0.0.59）不一致：autoSkip/互斥已有纯实现、无偏好时全开、出口分区已存在 | **文档缺口（建议单独修文档，不在本次只读范围内改）** |

**exit-node 缺口变化小结**：本次区间（0.82–0.84）**没有改动 exit-node 语义本身**（`route/`、`routeselector/`、`selection.go` 全零改动；diff 里 `exit` 只出现在注释/测试/darwin systemops）。变化集中在**承载 peer 的选择质量**（E4 新增），以及上游把「路由 peer 切换」做成可观测事件。

---

## 3. NetworkMap 解码语义（服务端 0.82–0.84 构造侧）

> 判据：本仓只读 `NetworkMap` field **1–7**（`network_map.rs:385-416`）+ `NetbirdConfig` 1–4（`network_map.rs:421-440`），`syncMessageVersion=0`（`sync.rs:52-58`，`grpc.rs:817-831` 不填 `capabilities`），不广告 `PeerCapabilityComponentNetworkMap` → 服务端继续走 **legacy 全量 NetworkMap**。

| # | 上游变更 | 版本/PR | 影响面 | 本仓对应（file:line） | 分类 | 证据 | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| N1 | `NetworkMap.peerConfig` 改为**一次构造、两处赋值**（删掉 `response.NetworkMap.PeerConfig = response.PeerConfig` 这行冗余）；`toPeerConfig` 里 `JwtConfig` 改为无条件填 | 区间内重构 | 本仓 field 2 的语义 | `network_map.rs:366-375`（`PeerSelfConfig::from_proto` 读 address/dns/fqdn/RoutingPeerDnsResolutionEnabled/LazyConnectionEnabled/mtu），值来自同一个 `peerConfig` → **等价** | **不适用（语义等价）** | 上游 `management/internals/shared/grpc/conversion.go`（`peerConfig := toPeerConfig(...)` + `PeerConfig: peerConfig` 两处；被删的那行在其后） | 无 |
| N2 | `NetbirdConfig` 新增 `bytes authToken = 7`（"replaces the Relay token fields and makes the peer authenticate to Signal and Relay with it"） | v0.84.0 / #8493 / `4575acbf` | 登录/Sync 下发的服务器凭据结构 | `network_map.rs:421-440` 只读 `stuns[].uri`/`turns[]`/`signal.uri`/`relay{urls,tokenPayload,tokenSignature}`；field 7 未知字段被 prost 丢弃 | **不适用（纯增量）** | 上游 `shared/management/proto/management.proto`（`NetbirdConfig.authToken = 7`）、本仓 `client/core/proto/management.proto:327-341`（只到 6）、`token_mgr.go`（`setAuthToken`） | 无（本仓不送 `authPubKey`，服务端因此不签发此字段） |
| N3 | `PeerKeys` 新增 `bytes authPubKey = 3`（Ed25519，Signal/Relay token 绑定用） | v0.84.0 / #8493 | 登录请求的 key 集合；决定服务端发「绑定 token」还是「legacy token」 | `grpc.rs:649-652` 只填 `ssh_pub_key`/`wg_pub_key` | **可选**（可长期不做；见 §6 人工决定第 5 条） | 上游 `management/internals/shared/grpc/peer_auth.go`（`loginAuthPubKey`：空 → `""` → legacy token）、`token_mgr.go`（`GenerateAuthToken`：`keys.AuthPubKey == "" → nil`）、`release-v0.84.0.md:81`「**Older clients that do not authenticate keep working**」 | 无（记录为「将来若要支持需新增 Ed25519 身份 + proof 签名」） |
| N4 | login-expired 语义：components 路径新增 `PeerCompact.login_expired = 15`（**不看账户设置**），peer twin 新增 `StatusLoginExpired`，测试断言「flagged 即列入 OfflinePeers 且不发给其他 peer」；**legacy 路径未改**（仍 `AccountSettings.PeerLoginExpirationEnabled && expired`） | v0.84.0（`release-v0.84.0.md:25`） | 本仓 field 3/4/7（`remotePeers`/`remotePeersIsEmpty`/`offlinePeers`）的 online/offline 划分 | 本仓读旧路径 → 语义与 0.81.4 一致 | **不适用（旧路径未变）** + 一项待核 | 上游 `management/server/types/legacynmap/networkmap_components.go:443-454`（与 v0.81.4 逐字相同）、`account_networkmapdata.go`（只加 `StatusLoginExpired`）、`proto` 的 `PeerCompact.login_expired` | 无。**含义**：若账户关掉了 login expiration 而某 peer 被标记 expired，components 客户端视其 offline，legacy 客户端（含本仓）仍可能视其在线 |
| N5 | `NetworkResourceRaw` 新增 `bool skip_auto_apply = 10`（注释："Only takes effect on exit node resources… older clients ignore the field"） | v0.84.0 | 只影响 components 路径的 network-resource（= Networks 里的 exit node 资源） | 本仓不读 components；legacy 路径的 `Route.skipAutoApply`(10) 生产端 `ToProtocolRoute` **未改**，本仓 `network_map.rs:142-143`/`:315` 照旧解码、`route_selector.rs:63-75` 只对 exit 生效 | **不适用** | 上游 `management/internals/shared/grpc/components_encoder.go:577`（`SkipAutoApply: r.SkipAutoApply` 只在 components 编码器）、`legacynmap/proto_legacy.go`（`ToProtocolRoute` 未改）、`nmdata/network_resource.go`（twin 新增字段） | 无。**但见 §7 第 2 条**：该字段在 0.84.0 服务端疑似没有生产者 |
| N6 | `NetworkMap` 新增 `VNCAuth vncAuth = 14`、`SSHAuth` 语义扩展（`NETBIRD_VNC=7` 规则协议、`SessionPubKey`）、`forwardingRules`(12) 从 proto 移除、`PeerSystemMeta.sysHardwareUUID=21`、`Flags.serverVNCAllowed=18` | v0.84.0（#6170 等） | 本仓不读的面 | `network_map.rs:385-416` 只读 1–7（8/9/10/11/12/13 均不读）；`grpc.rs:817-831` 只发 5 个 meta 字段 | **不适用（本仓从未解码）** | `git show v0.84.0:shared/management/proto/management.proto` 的 `message NetworkMap {…14}`；本仓 `proto/management.proto` 副本（v0.81.4） | 无 |
| N7 | **`DNSConfig` 构造侧零改动**：`shared/management/networkmap/proto.go`（`ToProtocolDNSConfig`）、`management/server/dns.go`（只改 `ExpandAndUpdateAffected` 的签名参数）、`NetworkMap.DNSConfig`(6) 转换全部未变 | v0.81.5…v0.84.0 全部 | 本仓 field 6 的语义（`ServiceEnable`/`NameServerGroups`/`CustomZones`） | `network_map.rs:321-362` | **不适用（无变化，正面确认）** | `git diff --stat v0.81.4 v0.84.0 -- shared/management/networkmap/` 不含 `proto.go`；`management/server/dns.go` 的 hunk 只有 `types.UpdateReason` 实参 | 无需重估 DNS 下发结构 |
| N8 | `Routes`(5) 构造侧零改动：`ToProtocolRoutes`/`ToProtocolRoute`（含 `SkipAutoApply`/`KeepRoute`/`Domains`/`Metric`）未变；`management/server/route.go` 只改 `ExpandAndUpdateAffected` 实参 | 同上 | 本仓 field 5 的语义 | `network_map.rs:300-317` | **不适用（无变化）** | `legacynmap/proto_legacy.go` 的 `ToProtocolRoute` 与 v0.81.4 逐字相同（`git diff` 该文件只有 import 改动）；`management/server/route.go` 3 处 hunk 均为 `UpdateReason` | 无需重估路由下发语义 |
| N9 | `Serial`(1) 构造/自增逻辑未变 | 同上 | 快照新旧判定 | `network_map.rs`（`Serial` 用于快照新旧） | **不适用（无变化）** | `conversion.go` 的 `Serial: networkMap.Network.CurrentSerial()` 未变 | 无 |
| N10 | `syncMessageVersion` 协商的**客户端库默认值**从 `Base` 改为 `HighestSyncMessageVersion`（=`ComponentNetworkMap`）；`HighestCommonSyncMessageVersion` 回落语义不变（注释从 Default 改回 Base） | v0.84.0 | 官方 Go 客户端的默认行为；本仓显式送 0 | `sync.rs:52-58`（本仓固定 `Base`）、`grpc.rs:817-831`（`syncMessageVersion` 留 `Default`=0）；`sync.rs:139-163`（`NetworkMapEnvelope` 若出现 → 显式 `ManagementError::Parse`） | **不适用** | 上游 `shared/management/grpc/sync_message_versions.go`（`DefaultSyncMessageVersion = HighestSyncMessageVersion`）；本仓 `sync.rs` 的 components 显式非支持声明 | 无（我们的「拿不到 components 就大声失败」策略反而更安全） |
| N11 | `NetworkMap.PeerConfig` 之外，登录响应侧 `PeerConfig` 只被本仓读 `address` | — | 无变化 | `grpc.rs:613-617` | **不适用** | — | 无 |

---

## 4. 与路由相关的防火墙（`client/firewall`，只看路由/出口/映射相关）

> 本仓**从不解码** `FirewallRules`(8)/`firewallRulesIsEmpty`(9)/`routesFirewallRules`(10)/`routesFirewallRulesIsEmpty`(11)/`forwardingRules`(12)/`sshAuth`(13)（`network_map.rs:385-416`），也不安装内核防火墙：NAT/转发/ACL 全部交给 HarmonyOS `VpnConnection`。

| # | 上游变更 | 版本/PR | 影响面 | 本仓对应 | 分类 | 证据 |
| --- | --- | --- | --- | --- | --- | --- |
| F1 | nftables 路由转发链与 ACL 的正确性修复：prerouting 先丢被 ACL 拒的对端流量再 DNAT（#8433）、丢弃「从哪进从哪出」的转发（#8440）、peer 规则协议在 IPv6 扩展头后仍匹配（#8451）、nftables 集批大小按地址族（#8578）、ipset 用专用连接修入向 ACL（#7447） | v0.82.0–v0.84.0 | Linux 内核态转发/路由防火墙 | 无对应面（不实现） | **不适用** | `client/firewall/nftables/{filter,routing,ipset,chains,family}_linux.go`、`client/firewall/iptables/*` |
| F2 | 用户态防火墙把 `0.0.0.0` / `::` 当本机（不得作为被转发的路由流量） | v0.82.0 / #8432 | `uspfilter` 的 local-IP 判定 | 无对应面 | **不适用** | `client/firewall/uspfilter/localip.go`（`ip.IsUnspecified() → true`） |
| F3 | `blockInvalidRouted` 注释改为「作为客户端访问的网络由 forwarder 按宿主路由决策阻断」（原为 `TODO: Block networks that we're a client of`） | v0.82.0 | `uspfilter` 的 routed 校验 | 无对应面 | **不适用** | `client/firewall/uspfilter/filter.go`（`blockInvalidRouted`） |
| F4 | `uspfilter/forwarder`（ingress/NAT 转发、icmp/udp/tcp）多项修复 | v0.82.0–v0.84.0 | ingress/reverse-proxy 的数据面 | 无对应面（本仓从未实现 ingress；`proto::ForwardingRule` 零引用） | **不适用** | `client/firewall/uspfilter/forwarder/*`、`client/internal/dnsfwd/*`（只改 `wgbackend` 类型名） |
| F5 | conntrack 容量上限与 UDP 清理测试确定性 | v0.84.0 / #8625 | 测试与容量 | 无对应面 | **不适用** | `client/firewall/uspfilter/conntrack/*_test.go` |

> 上表 5 条的**建议动作均为「无」**：本仓不安装内核/用户态防火墙，也不解码任何 firewall/routeFirewall 字段，上游这一整块的能力在本仓是「从未实现」而不是「丢弃」。唯一需要留意的语义是 F2（`0.0.0.0`/`::` 视为本机）——如果将来本仓自实现路由 ACL，这条必须照做。

---

## 5. 分类计数与口径

| 分类 | 条数 | 条目 |
| --- | --- | --- |
| **必跟进** | **0** | 本域内没有「对上 0.82–0.84 服务端/官方对端会坏」或「上游修了与本仓结构相同的缺陷」的条目（逐条已核） |
| **建议跟进** | **2** | **D1**（DNS 组总预算 5s + stagger 语义）、**R1**（HA peer 选择：直连>中继分层 + dwell + 延迟 tie-break） |
| **可选** | **1** | **N3**（`authPubKey` 与绑定 token；官方明说旧客户端继续可用） |
| **不适用** | **27** | D2、D3、D4、D5（4）；R2、R3、R4、R5、R6、R7、R8、R9（8）；N1、N2、N4、N5、N6、N7、N8、N9、N10、N11（10）；F1–F5（5） |
| **待核** | **1** | §7 未核实第 5 条（exit 生效时 DNS 走向） |

口径要点（沿用任务定义，逐条落到证据）：
- **必跟进**要求「会坏」或「同构缺陷已在本仓代码确认」。本域两个候选都被否证：DNS 的 stagger 缺陷在本仓结构上不成立（我们从不切分预算）；`ReconcileAllowedIPs` 缺陷在本仓结构上不成立（`set_peers` 每次全量重算 overlay）。因此 **0 条**。
- **建议跟进**：上游在我们自研域做了行为改动且本仓确有差异（D1 的总预算缺失、R1 的分层/延迟缺失），已读本仓代码确认，且不影响协议互通。
- **不适用**：UI/桌面守护进程/平台专有/本仓不实现的功能（防火墙执行、systemops、system event、Go 类型重构），或**上游未变**（R9、N7、N8、N9）。
- 「上游修了、本仓同构待核」的条目**没有**留下：R1/R3 都已下到 `wg_device.rs`/`connector.rs` 的具体行给出结论。

---

## 6. 必须人工决定（按影响排序）

1. **HA 承载 peer 的选择语义是否升级到 0.82（R1）**——影响所有多候选网段与 exit 的选路质量，且每次切换会重置 masquerade 流。
   - 推荐：先做 (a) 直连>中继分层 + 宽限、(b) 会话抖动不自切；**延迟判据（c）单独排期**（需要新增 per-peer RTT 采集，本仓当前「no latency is retained」）。
   - 取舍：(a)(b) 是纯本地选择规则，改动集中在 `wg_device.rs:1859-1925`，风险可控；(c) 要新增探测与平滑，属数据面增量。
2. **DNS 组总预算（D1）是否补 5s**——补了会**降低**最坏解析时长（3 台全死 12s → 5s），但会让「极慢但可用」的上游在 5s 后被放弃。
   - 推荐：补 5s 总预算 + 保留慢答复（= 采用上游 stagger 语义），这样两个方向都对。
3. **exit 的 autoSkip 与互斥是否接进生产路径（E1/E2）**——纯模块已实现、生产 `connector.rs:947-949`/`:2975-2978` 明确未调用。
   - 取舍：接线会**改变现有用户体验**（现在没有偏好时「所有 exit 都自动生效」，接线后「至多一个 exit 生效、`skip_auto_apply=true` 的不自动生效」）。这是产品决策，不是缺陷修复。
4. **exit 生效时 DNS 是否要跟随隧道（E5）**——需先核实（§7 未核实第 5 条），核实后再定是否算缺口。
5. **自建 Relay/Signal 的 `--peer-auth-required`（跨域，建议转 relay/signal 域负责人）**——v0.84.0 #8493 的迁移「flag day」一旦开启，本仓（不发 `authPubKey`、用 legacy relay token）会被 Relay/Signal **直接拒绝**（`relay/server/handshake.go`：`errPeerAuthRequired`）。
   - 证据：`release-v0.84.0.md:73-81`、`relay/cmd/root.go`（`--peer-auth-required` 与 `--auth-secret` 互斥 "on the flag day"）、`management/internals/shared/grpc/peer_auth.go`、`shared/management/proto/management.proto`（`PeerKeys.authPubKey=3`、`NetbirdConfig.authToken=7`）。
   - 取舍：短期不做也能用（运维不开 flag）；一旦运维完成迁移，本仓在自建部署下**断连**。是否支持需与 relay 域一起决策（要新增 Ed25519 身份 + 对 Relay/Signal 的 proof 签名）。
6. **login-expired 旧/新路径差异是否对齐（N4）**——若账户关闭 login expiration 但 peer 被 flagged，官方新客户端视其 offline，本仓仍可能视其在线。是否要与官方移动端/新客户端行为一致，需决定。

---

## 7. 未核实项

| # | 未核实 | 为什么没核 | 影响 |
| --- | --- | --- | --- |
| 1 | 服务端在 `syncMessageVersion=0` 时**永远**走 legacy 全量 `NetworkMap`（未读 `GetValidatedPeerWithComponents`/`sendInitialSync` 的协商分支） | 超出本域（属 sync/proto 域）；间接证据：`HighestCommonSyncMessageVersion` 仍回落 Base、本仓现状可正常 sync | 若服务端将来对 Base 也发 components envelope，本仓会**显式失败**（`sync.rs:139-152`）而不是静默丢配置——失败是响亮的，可用 |
| 2 | `NetworkResourceRaw.skip_auto_apply` 在 0.84.0 的**生产者** | 追踪到 `nmdata.NetworkResource.SkipAutoApply` 后，`TwinNetworkResource`（`account_networkmapdata.go`）**没有填它**，`resources/types.NetworkResource` 也没有该字段 → 疑似恒 false（未接线） | 若确实恒 false，则「exit 资源只上架不自动应用」这一新能力在 0.84.0 实际不可用；对本仓无影响 |
| 3 | 上游 `LoginExpired` 的**写入/判定时机**是否在区间内变化（`markPeerConnected`/`writePeerStatus`/`status.NewPeerLoginExpiredError` 等重构，`management/server/peer.go` +436 行） | 属 peer/auth 域 | 可能影响 `offlinePeers` 的**内容**（不是结构）；建议由 peer/auth 域复核 |
| 4 | `relayedSwitch`/`latencySwitch` 对 **exit node（0/0）** 的实际作用路径 | 理论上 exit 一般无「等价直连候选」故不触发，但未读测试/未实测 | 只影响 R1 的建议优先级排序 |
| 5 | exit 生效时本仓 DNS 查询的实际走向（用户查询是否应按官方语义走隧道、物理 fallback 是否应改道） | 需要在真机/受控环境测「exit 生效 + 私域组 + 物理 fallback」的组合；纯读代码无法确定系统 DNS 与 socket 保护的最终路径 | 决定 E5 是否算缺口 |
| 6 | 本仓「组内 N 台上游全死 → N×4s」是否已在真机触发过 | 无设备侧观测证据（`docs/native-dns.md` 未记录 DNS 超时类故障） | 影响 D1 的紧急度（不影响结论方向） |
| 7 | `NB_HA_RELAYED_SWITCH_DELAY` 这类环境变量口径是否需要壳层暴露等价开关 | 属产品/壳层设计，未定 | 只影响 R1(a) 的落地形态 |

---

## 附录 A：可复现命令

```sh
cd artifacts/upstream-eval-2026-11-30/netbird
# DNS 域：文件清单 + 提交 + 全 diff（13 文件）
git ls-tree -r --name-only v0.84.0 -- client/internal/dns
git log --format='%h %cI %s' --since=2026-10-20 v0.84.0 -- client/internal/dns      # 仅 3 条
git diff --stat v0.81.4 v0.84.0 -- client/internal/dns
git diff v0.81.4 v0.84.0 -- client/internal/dns/upstream.go
# 路由选择语义是否变化（应为空）
git diff --stat v0.81.4 v0.84.0 -- client/internal/route/ client/internal/routeselector/
# HA 选择重写的引入提交与归属版本
git log --format='%h %cI %s' -S 'latencySwitchMinGain' v0.84.0 -- client/internal/routemanager
git diff v0.81.4 v0.84.0 -- client/internal/routemanager/client/client.go
git diff v0.81.4 v0.84.0 -- client/internal/routemanager/client/env.go client/internal/routemanager/manager.go
# routemanager diff 里的 exit 提及（只在注释/测试/systemops）
git diff v0.81.4 v0.84.0 -- client/internal/routemanager | grep -n -i exit
# NetworkMap 构造侧
git diff v0.81.4 v0.84.0 -- management/internals/shared/grpc/conversion.go
git show v0.84.0:shared/management/proto/management.proto | sed -n '/^message NetworkMap {/,/^}/p'
git show v0.84.0:management/server/types/legacynmap/proto_legacy.go | sed -n 25,45p
git show v0.84.0:management/server/types/account_networkmapdata.go | sed -n 330,352p
# 本仓侧（只读）
cd /home/worker/work/base/netbird-harmonyos/client/core/src
grep -n "async fn race_groups" dns_runtime.rs; grep -n "EXCHANGE_TIMEOUT" dns_upstream.rs
grep -n "fn rebuild_route_overlay" -A70 wg_device.rs | tail -40
sed -n 945,952p connector.rs; sed -n 2972,2985p connector.rs
grep -n "No latency and no state-change timestamp" connector.rs
```

## 附录 B：本文与既有材料的关系

- 本仓接触面基线：`our-client-inventory.md` §2/§3/§4（本次据以定位 `dns_*.rs`/`route_*.rs`/`network_map.rs` 与锚点）。
- 上游提交归属：`commits-v0.81.4..latest.tsv`、`release-v0.8x.md`、`proto-diffs/shared_management_proto_management.proto.diff`。
- 与同批其他分析的分工：**relay/signal token（#8493）只在本域记「跨域发现」**（§6 人工决定第 5 条），详细判定应由 relay/Signal 域给出；peer/login-expired 的写入侧属 peer/auth 域（§7 第 3 条）。
