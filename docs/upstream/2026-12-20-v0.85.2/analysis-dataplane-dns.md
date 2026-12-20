# NetBird v0.84.0 → v0.85.2 上游评审：数据面与 DNS（本仓 0.0.64）

- 本仓：`/home/worker/work/base/netbird-harmonyos`，HEAD `bd98899`（0.0.64）。
- 上游：`artifacts/upstream-eval-2026-12-20/netbird`（只读克隆，tag v0.84.0/v0.84.1/v0.85.0/v0.85.1/v0.85.2）。下文上游行号未注明时为 **v0.85.2**；提交专属证据用 sha8 + 文件:行。
- 本仓行号均为 **HEAD**（`git show HEAD:<路径>`）。工作区有并行会话未提交改动（含 `protected_dns.rs`、`socket_supply.rs`、`connector.rs`、`Index.ets`、`NetBirdVpnExtensionAbility.ets` 等）；本文不引用工作区行号，未提交改动**不计入结论**。
- 分级严格用：**无条件必跟进 / 条件必跟进 / 建议跟进 / 行为差距（可选）/ 不适用 / 待核**。沿用上一轮口径；analysis 与 review 冲突以 review 为准（本轮无三席盲审，结论仅本席）。
- 只读评审：未改任何受控文件，未操作 `refs/netbird`；仅新增本文件。

## 0. 结论摘要

| 分级 | 条数 | 条目 |
| --- | --- | --- |
| 无条件必跟进 | **0** | — |
| 条件必跟进 | **1** | `1cbd780b` ML-KEM 数据面：仅上联/账号开启 **strict** 时本仓无流量；默认 off/permissive 经典 WG 正常 |
| 建议跟进 | **2** | `a417181c` DNS 坏上游移队尾（本仓从不降级）；`0569cf14`（#8454）无 v6 overlay 地址时未丢入向 v6 |
| 行为差距（可选） | **1** | `88c1ab20` 本仓本地未按 v6 开关门控 v6 allowed-IP（默认管理端已过滤，现状不破） |
| 不适用 | 其余 | DNS 开关/EDE/fallback、TURN、STUN、缓冲区、iOS notifier、PSK 两条、fragments、Windows pipe、MDM、flaky tests |
| 待核 | 5 | 见 §5 |

**上一轮口径对比**：无条件仍为 0；条件项上一轮为 peer-auth flag day（不在本轮清单，沿用上轮结论），本轮新增 ML-KEM strict 数据面后果；上一轮 DNS 建议（5 s 组预算 + 错峰）已在 0.0.60 P6 落地（`docs/release/0.0.60/RELEASE.md:25`），本轮不重复。

## 1. 判定总表

| # | 提交（sha8 + 简述） | 分级 | 一句话理由 | 本仓证据（HEAD） |
| --- | --- | --- | --- | --- |
| D1 | `70d9f24a` NB_DNS_KEEP_UPSTREAM_ORDER + loopback 例外 | **不适用** | 本仓无该环境变量，且当前行为本就等于 upstream 的 keep-order 模式（从不重排）；若跟 #8813 需采纳 loopback 例外 | `client/core/src/dns_resolver.rs:148-190,268-276`；`dns_runtime.rs:1088-1108` |
| D2 | `a417181c` bad upstream 移到组尾 | **建议跟进** | upstream 默认会降级（超时/网络错/EDE Prohibited 且有同组答复）；本仓从不降级，首台上游静默时每次查询仍等错峰 2–2.5 s，等价 upstream 旧行为/开关打开 | `dns_runtime.rs:1088-1125`；`dns_upstream.rs:259-311` |
| D3 | `c8fc8167` EDE Prohibited 故障转移 + 扩 iOS fallback | **不适用**（已覆盖） | 本仓对任何 rcode=SERVFAIL/REFUSED 一律故障转移、不解析 EDE，故 EDE 18 不会终止；iOS 硬编码 fallback 与本仓无关。附可选差距：本仓不区分 upstream 的 nonRetryable EDE | `dns_runtime.rs:1112-1125`；`dns_upstream.rs:77-87` |
| D4 | `0c0c7d47` 切网刷新 DNS fallback | **不适用**（结构不同/已覆盖） | 本仓物理 fallback 每次查询现读 `SocketSupply` 的 DNS 列表，壳切网恢复时重填；没有陈旧快照，不需要“刷新” | `dns_runtime.rs:572-586`；`NetBirdVpnExtensionAbility.ets:2655,2718,7672-7683`；`connector.rs:8839-8872` |
| P1 | `9e77c1e4` TURN probe 升 pion/turn v4 | **不适用** | TURN 明确不支持；relay 是 WebSocket 客户端，不经 TURN/STUN 探测；upstream 本身探测方式/超时未变，仅依赖升级（去 dtls v2） | `client/core/src/ice.rs:111-120`；`relay_client.rs:46,457` |
| P2 | `b5be2c0a` XOR-MAPPED-ADDRESS 长度校验 | **不适用**（无同类缺陷） | 本仓两套 STUN 解码均在读地址前校验属性长度与 family，畸形 0 长度属性返回 None/Parse，不 panic | `client/core/src/stun.rs:145-172,178-203,212-230`；`ice_session.rs:741-744,783` |
| P3 | `94490580` 过滤丢包时保留调用方缓冲 | **不适用**（无同类缺陷） | 本仓 TUN 每次读用循环内独立栈缓冲、同步处理，无调用方批量 slice 原地移动；不存在包被后续读覆盖后错封给别的 peer | `wg_device.rs:3575-3611`；`tun.rs:255-262` |
| P4 | `88c1ab20` 无 v6 overlay 地址时跳过 v6 allowed-IP | **行为差距（可选）** | 本仓本地不做该门控（收到 v6 allowed-IP 会装入 WG v6 表），但默认关闭态能力位为空、上游管理端已过滤 v6 allowed-IP/路由；出向 v6 在 NeverEnabled 丢弃、壳不装 v6 系统路由，现状不破 | `grpc.rs:1007-1011`；`wg_device.rs:2903-2925,3289-3292`；`connector.rs:4404-4411,4437-4446,4485-4524` |
| P5 | `479746ff` iOS 每日网图只 announce 一次路由前缀 | **不适用** | iOS notifier 专有（Android/其他是 no-op）；本仓壳层 VpnConfig 在 create 时固定，后续网图变化只记录 NOT applied，N8 受控 recreate 才重装路由 | `NetBirdVpnExtensionAbility.ets:6499-6505,9140-9150` |
| P6 | `88230613` kernel 后端清 endpoint 保留 PSK | **不适用** | 本仓无 kernel WG 后端，清 endpoint 是就地清字段不重建 peer；且生产从不配置静态/派生 PSK | `wg_device.rs:3089-3100,4828`；`config.rs:234-235` |
| P7 | `b638a443` 空闲 lazy peer 用配置的 PSK | **不适用** | 本仓无 lazy/idle peer 激活路径；`lazy_connection_enabled` 只解码不消费；无 PSK | `network_map.rs:105-107,516`；`wg_device.rs:4828` |
| P8 | `1cbd780b` ML-KEM（仅数据面） | **条件必跟进** | 本仓不发 mlkemPayload/mlkemPort：upstream 默认/off 与 permissive 会标本仓非 capable 后走经典 WG（正常）；**strict** 对端装随机 sentinel PSK 且不降级，本仓无 PSK → WG 握手失败、无流量。开关/控制面归另一席 | `signalexchange.proto:43-78`；upstream 见 §3.7 |
| E1 | `08b2ca2a` #8457 routed IP fragments 不再绕过 peer ACL | **不适用** | 本仓不消费 firewallRules、无 uspfilter/转发面，也不执行 peer ACL（既有已登记缺口）；无同构组件 | `network_map.rs:582-616` |
| E2 | `0569cf14` #8454 无 v6 overlay 地址时丢弃入向 IPv6 | **建议跟进** | 本仓无防火墙；入向 v6 在默认 NeverEnabled 状态仍写 TUN，且入向不查 allowed-ips；与 upstream 该安全修复属同一验收边界缺口 | `wg_device.rs:443-447,3889-3910` |
| E3 | 畸形 STUN 不再崩溃（#8793） | **不适用**（无同类缺陷） | 即 P2，不重复计数 | 同 P2 |
| E4 | `aebfdc41` #8871 Windows daemon named pipe 收紧 | **不适用** | Windows IPC/daemon 专有；本仓是进程内 NAPI core，无 daemon 命名管道面 | `client/core/src/napi.rs:224-239` |
| X1 | `07b02bc7` #8708 MDM 策略 + force relay/profile/CLI | **不适用** | MDM/配置/桌面 UI 面，不涉数据面协议；本仓无 daemon/MDM 策略层，也不消费 force_relay | `grep` 全 core 无 force_relay；`napi.rs:224-239` |
| X2 | `6219d955` #8809 修 flaky client tests | **不适用** | 仅测试文件（bind/dns repair/engine 测试），无行为变更 | 提交 diff 仅 *_test.go |

## 2. DNS 四条：本仓解析器净结论

本仓 DNS 转发模型（HEAD）：
- 快照按管理配置顺序构造：组内 `servers` 按 `NameServer` 顺序 push（只过滤 `NSType!=1`、非法 IP、自身地址；`dns_resolver.rs:148-190`）；`forward()` 直接取该组顺序（`:268-276`）；`docs/native-dns.md:46` 自述“组间并发，组内按服务器顺序尝试”。
- 一次查询：组间并发（`race_groups`），组内 `race_staggered` 首台立即发、后续当“前一台失败”或 `max(deadline/len, 2s)` 到点启动，5 s 组预算，先答者胜（`dns_runtime.rs:1088-1108`；`dns_upstream.rs:26-39,259-311`）。
- 成员判定只看 rcode 低 4 位：2=SERVFAIL、5=REFUSED 视失败继续，NXDOMAIN 采信（`dns_runtime.rs:1112-1125`）；响应其余部分按不透明 wire 透传，不解 EDNS/EDE（`dns_upstream.rs:77-87`）。

### 2.1 `70d9f24a`（v0.85.2）— 默认与开关的准确语义
- **默认会重排**：未设置/非法 `NB_DNS_KEEP_UPSTREAM_ORDER` 时 `keepUpstreamOrderFromEnv()` 返回 false（v0.85.2 `client/internal/dns/upstream.go:1025-1038`；`server.go:188,307,857,965` 把 false 传入每个 resolver）。`tryRace` 对 >1 台的组用 `raceOrder(group)`（`upstream.go:401-403,498-510`）；`demoteFailed` 对 `failure.demote` 且**非 loopback** 的上游记录递增序号（`:512-526`，loopback 跳过见 `:521`），后续查询按序号把坏上游排到队尾（稳定排序）。
- **开关打开后**：`keepOrder=true` 时 `demoteFailed` 直接 return（`:513-515`），不移动任何上游，每条查询从配置第一台开始——即 #8813 之前的行为。
- **loopback 例外**（#8985 新增）：`127.0.0.0/8` 与 `::1` 永不降级（`:521`），因为本地 forwarder（如 dnsmasq）常持有后续公共上游不知道的名字。
- **本仓对照**：本仓没有“组顺序可变状态”。快照不可变，`servers` 每次查询按配置顺序使用（`dns_resolver.rs:148-190,268-276`；`dns_runtime.rs:1098-1108`），重配后重新按配置构造。因此本仓当前行为 = upstream **`NB_DNS_KEEP_UPSTREAM_ORDER=true` 模式**（不重排、每条从第一台开始），不实现 loopback 例外（因为根本不移动）。
- **结论**：该开关本身**不适用**（本仓无此环境变量，也不存在需要恢复的顺序）。若下面 D2 决定跟进降级，则应同时采纳 loopback 例外（并可选提供等价的显式开关）。

### 2.2 `a417181c`（v0.85.0）— 坏上游判定与恢复
- **“坏”的判定**（v0.85.2 `upstream.go`）：① 同组另一台上游**已答**而某台仍无答复（`unansweredFailures`，`:489-493`，`demote:true`）；② 无响应/`rm==nil`（`:566`）；③ 网络/传输错误（`:652`），以及超时（`:660`）；④ SERVFAIL/REFUSED 响应携带 **EDE Prohibited**（`:588-589`；`hasEDECode` `:1014-1024`）。纯 SERVFAIL/REFUSED **不降级**（`:588-589` 仅在 EDE Prohibited 时 `demote=true`）；整组无人答复不降级（`demoteFailed` 只在成功答复分支调用，`:466-470`）。
- **恢复条件**：commit message 明说“Stays there until the upstreams ahead of it are moved back the same way, or until the resolver is rebuilt”。代码中 `demoted` map 只在 resolver 重建时清零；没有主动恢复/过期逻辑（`upstream.go:498-526`）。
- **本仓**：没有跨查询的失败记忆或降级/恢复；每次查询都从配置顺序开始（`dns_runtime.rs:1088-1125`）。同组第二台仍会在错峰 2–2.5 s 后启动（`dns_upstream.rs:31,39`），所以首台静默时**每一次查询**都多付这段时间；首台 REFUSED/EDE18 时多付一次往返。5 s 组预算保证最坏不超 5 s。
- **结论 / 要不要改**：这是本仓 DNS 组内策略与 upstream v0.85.2 默认的唯一实质差异，**建议跟进**（延迟质量，不改协议、不破互通）：给每个 resolver/snapshot 加 per-upstream 失败序号，在成功答复时按上述四条件降级，loopback 例外；快照重建即清零。优先级低于“功能正确”，可与上一轮的 DNS 观测一起排期。

### 2.3 `c8fc8167`（v0.85.0）— EDE 18 与 iOS fallback
- **EDE 18 完整逻辑**：`nonRetryableEDECodes` 原含 Prohibited，该提交把 `ExtendedErrorCodeProhibited` 从表里删掉（v0.85.2 `upstream.go:64-84` 表中已无 Prohibited；其余 DNSSEC/Blocked/Censored/Filtered 仍在）。`queryUpstream` 对 SERVFAIL/REFUSED：先查 `nonRetryableEDE(rm)`（调用 `:581-585`；函数 `:721-738`）；命中则把该响应作为最终结果直接返回；否则作为失败继续下一台，并令 `demote = hasEDECode(Prohibited)`（`:588-589`）——即 EDE 18 既触发故障转移，也触发（D2 的）降级。iOS fallback 列表扩为 Quad9/Cloudflare/Google（`host_ios.go:24-36`），与 HarmonyOS 无关（本仓无硬编码公共 DNS；物理 fallback 来自平台 DNS）。
- **本仓**：`query_member` 对任何 rcode 2/5 都返回失败继续下一台（`dns_runtime.rs:1112-1125`），不解析 EDE；因此 **EDE 18 响应在本仓本来就会故障转移**，不会被当最终答复。
- **残余差异（可选）**：本仓也不区分 upstream 的 nonRetryable EDE（例如 SERVFAIL+EDE Blocked/DNSSEC）；upstream 会停在第一台，本仓会继续试同组下一台。这是“多试一次”的行为差距，不破坏默认互通；若要与 upstream 精确对齐，可在 `DnsUpstream` 增加只读 EDNS0/EDE 解析并套用同一张 nonRetryable 表。**结论：本条不需要改**（主行为已覆盖；EDE 解析是可选对齐）。

### 2.4 `0c0c7d47`（v0.85.0）— fallback 刷新
- **upstream fallback 是什么**：`hostManager.getOriginalNameservers()`（桌面是接管前快照、Android 是 OS 推送列表、iOS 是硬编码公共 DNS；`host.go:19-29`）注册成 RootZone 的 `PriorityFallback` 上游（`server.go:830-868`）。`RefreshHostFallback`（`:571-597`）在 underlay 变化且不重启引擎时重新读取 OS resolver：失败/空/相同则保留旧值，否则 `setOriginalNameservers` 并重建 fallback；调用点在 `client/internal/network_change.go:210`。需要它是因为 upstream 只在构建时快照一次。
- **本仓**：物理 fallback 不是快照。`physical()` 每次查询现读 `SocketSupply::dns_servers()`（`dns_runtime.rs:572-586`；HEAD `socket_supply.rs:431`）；壳在切网恢复时把新网络的物理 DNS 经 `socket_supply_dns_servers` 重新喂入（`NetBirdVpnExtensionAbility.ets:2655,2718`），在 DNS 供给请求里也会先更新（`:7672-7683`）；核心 `physical_network_changed` 清查询缓存/重置 ICE/信令/relay，但不持有 DNS 快照（`connector.rs:8839-8872`）。
- **工作区提醒**：并行会话正在改 `protected_dns.rs`（B1 受保护链重建/失效）与 `socket_supply.rs`（protected epoch、read-only installed_dns_servers 等），未提交，**不计入本例结论**。
- **结论：不适用（已覆盖）**，无需为 #8771 改代码。

### DNS 四条一句话净结论
默认行为差在 **坏上游不降级**（本仓等价 upstream 的 keep-order 模式）；D3 主行为（EDE18 故障转移）与 D4（切网 fallback）已覆盖，D1 无需改（本仓没有该状态）；**只建议改 D2**（降级 + loopback 例外），D3 的 EDE 精细列表为可选对齐。

## 3. 数据面逐项

### 3.1 `9e77c1e4` TURN probe → pion/turn v4
- 行为：`probeTURN` 仍是 `turn.NewClient(...).Allocate()`（v0.85.2 `client/internal/relay/relay.go:262-330`），探测总超时仍 `probeTimeout=6s`（`:24,164,178`；父提交同样 6 s），UDP/TCP 分支不变；提交只把 import 从 `pion/turn/v3` 换成 `v4`（`:14`），并新增 allocate/拒绝凭据测试（`relay_test.go` +97），`go.mod` 去掉 `pion/dtls/v2`（GO-2026-4479）等。
- 本仓：`parse_stun_uri` 对 `turn:` 直接 `UnsupportedUrl`（`ice.rs:111-120`）；relay 是 WebSocket 协议客户端，`quic://`/`turn://` 等 scheme 直接 typed 拒绝（`relay_client.rs:46,457`）；STUN 路径只有自研 srflx Binding（`stun.rs`），不运行 upstream 的 StunTurnProbe。relay 协议不依赖 TURN 探测结果。
- **判定：不适用**，无动作。

### 3.2 `b5be2c0a` XOR-MAPPED-ADDRESS 长度校验（安全类）
- 根因：upstream `UniversalUDPMuxDefault.handleXORMappedResponse` 原先直接调 pion `stun.XORMappedAddress.GetFrom`，未先校验属性值长度；**零长度 XOR-MAPPED-ADDRESS** 会让解码读越过报文尾部（release v0.85.0 记为可令 daemon 崩溃）。修法：`client/internal/stunutil/xormapped.go:24-51` 先取属性值，`len<4` 拒、family=1 需 ≥8、family=2 需 ≥20（`:13,30-47`），再调 GetFrom；mux 与 relay probe 都改走它（`client/iface/udpmux/universal.go:276`；`relay.go:239`）。同提交还修了 probeSTUN 的错误传递（`relay.go:205-250`）。
- **本仓有无同类缺陷：无。**
  - `stun.rs::parse_success` 属性游标先检查 `off+alen > body.len()`（`stun.rs:181-188`），越界直接 None；`decode_address` 在读端口/地址前检查 `val.len() < 8 || val[0] != 0`，只接受 family=1（`:212-230`）。`parse_binding_response` 先校验头长度/声明长度/cookie/txn（`:145-172`）。
  - `ice_session.rs::parse_stun` 同样对每个属性做 `off+alen > body.len()` 检查（`:741-744`）；XOR-MAPPED 只在 `:783` 调同一个 `decode_address`，它自带长度/family 检查。`ice_mux.rs:822` 的 srflx 等待也走 `stun::parse_binding_response`。
  - 已有畸形输入测试覆盖 empty/19 字节/声明超长/属性超长/随机噪声均不 panic（`stun.rs:353-397`；`ice_session.rs:2603-2608`）。
- **判定：不适用（安全类：本仓无同类缺陷）**。

### 3.3 `94490580` 过滤丢包时保调用方读缓冲（安全类）
- 根因：upstream `FilteredDevice.Read(bufs [][]byte, sizes []int, offset int)` 过滤时用 `append(bufs[:i], bufs[i+1:]...)` / `sizes` 原地移动元素；wireguard-go 复用调用方同一组 slice，且每个槽位绑定自己的出向待加密元素，元素被挪位后下一批读会把数据写进别的槽位，已入队待加密的包被覆盖，结果被**封给错误 peer**（release v0.85.0）。修法：保持 entries 不移动，只把保留包的数据向前复制到 `bufs[kept]`（v0.85.2 `client/iface/device/device_filter.go:79-105`）。
- **本仓有无同类缺陷：无。**
  - `WgDevice::service_tun` 每次循环在栈上新建 `[u8; WG_BUF]`，`tun.read_frame(&mut buf)` 读**一帧**后立即同步处理（DNS `try_ingest` 或 `send_from_tun`），然后才进入下一轮（`wg_device.rs:3575-3611`）；没有调用方提供的 `bufs [][]byte` 批量数组，也没有 slice 元素移动。
  - `TunFd::read_frame` 只是对给定 buffer 做一次 `read(2)`（`tun.rs:255-262`）；`send_from_tun` → `encap_and_send` 把帧写入 BoringTun 的 `tunnel.write`（明文被复制进隧道/队列），不存在“下一帧覆盖上一帧待加密缓冲”的路径。
- **判定：不适用（安全类：本仓无同类缺陷）**。

### 3.4 `88c1ab20` + `0569cf14`（#8453/#8454）无 v6 overlay 地址时的 v6 allowed-IP / 入向 v6
- upstream：
  - #8453：`AllowedIPs` refcounter 回调里，若 `prefix.Addr().Is6() && !m.wgInterface.Address().HasIPv6()` 则返回 `ErrIgnore`（v0.85.2 `client/internal/routemanager/manager.go:191-199`），注释明确“防火墙没有 v6 规则，WireGuard 不得接受 v6 流量；routed prefix 可由 routing peer 选择（DNS route 解析出的 AAAA）”。
  - #8454：nftables/iptables 在 WG 接口没有 v6 overlay 地址时安装 v6 default deny（`client/firewall/nftables/manager_linux.go:87-101`；`iptables/manager_linux.go:65-81`；HostHasIPv6 探测 `firewall/manager/hostipv6.go:24-33`）。
- 本仓（默认 `disable_ipv6=true`，能力位不宣告）：`grpc.rs:1007-1011` 开关关闭时 capabilities 为空 → 上游管理端 `includeIPv6 = peer.SupportsIPv6() && IPv6 有效` 为 false（v0.85.2 `management/internals/shared/grpc/conversion.go:156-160`），发给本仓的 remote peer allowed-IPs 与 routes 已在源头按 v4 过滤（同文件注释 `:155-157`）。
  - **路由安装**：壳侧 `host_map` 只保留 v4 路由、去掉 own_v6 与 peer v6 allowed-ips（`connector.rs:4437-4446`）；`ShellNetworkConfig`/`net_routes_all` 的 `v6_enabled` 门控也只收 v4（`connector.rs:4485-4524`）。**没有“无 v6 地址却装 v6 系统路由”**。
  - **WG allowed-IP 表**：核心把 map.peers 的 allowed_ips 原样送进 WG（`connector.rs:4404-4411`），v6 路由选中后并入 v6 表（`wg_device.rs:2903-2925`），**本地没有 #8453 式门控**；只是正常关闭态管理端不会发来 v6 条目，若收到（旧/异常管理端、或未来做 routing-peer DNS 路由）会照装。
  - **出向**：`NeverEnabled` 下 `send_v6_from_tun` 直接计 `short_frame_drops` 丢弃（`wg_device.rs:3287-3292`），不会转发。
  - **入向（关键缺口）**：#8454 在本仓没有防火墙对应面；本仓入向 v6 仅在 `Retired` 或“曾 Active 后的 Pending”拒绝（`wg_device.rs:441-448`），默认 `NeverEnabled` 时 `refuses_inbound_v6()==false`，`process_outcome` 的 `OP_TUN_V4 | OP_TUN_V6` 分支直接写 TUN（`wg_device.rs:3889-3910`）。且本仓**入向根本不查 allowed-ips 源前缀**（只按报文定位 peer 后解密写 TUN），所以任何已认证 peer 发来的 v6 明文都会进 TUN，与是否宣告 v6 能力无关。
- **判定**：#8453（`88c1ab20`）本地门控缺口属**行为差距（可选）**（默认管理端已过滤，现状无可观测错误；建议顺手在 WG 设备/connector 加“无 v6 地址忽略 v6 allowed-IP”以对齐不变量）；#8454（`0569cf14`）入向 v6 不丢属**建议跟进**（同一安全验收边界；实现上可在 `process_outcome` 对 `OP_TUN_V6` 增加“无 v6 overlay 地址即 drop+计数”，并在 v6 关闭时拒绝/忽略 v6 allowed-IP）。实际可利用性取决于 OHOS TUN 在无 v6 地址时是否把注入的 v6 明文交给本机 v6 栈（见 §5 待核 1）。

### 3.5 `479746ff` iOS route prefix 批量 announce
- upstream：`updateSystemRoutes` 外层 `notifier.BeginBatch()/defer EndBatch()`（v0.85.2 `routemanager/manager.go:397-400`）；iOS notifier 在 batch 内 hold 前缀，结束时只 announce 最新集合（`notifier_ios.go:41-58`；`prefix_batch.go:22-45`）；Android/other 的 Begin/EndBatch 是 no-op（`notifier_android.go:66-72`；`notifier_other.go:34-40`）。iOS 受影响因为每个 Add/RemoveVPNRoute 都触发一次整链路 `setTunnelNetworkSettings`。
- 本仓：没有 per-prefix 系统路由 notifier。壳的 `VpnConfig` 在 `connection.create()` 时固定（`NetBirdVpnExtensionAbility.ets:1666-1669,9140-9150`）；后续网图 serial 变化只记录 `VPN_NETCFG_CHANGED_NOT_APPLIED ... reason=platform-vpnconfig-fixed-at-create`（`:6499-6505`），只有“desired route set 变化”才走 N8 受控 recreate（`:6455-6465`）整体重建一次。不存在“每次网图更新逐路由重复安装”。
- **判定：不适用**（平台机制不同，且本仓没有该重复安装问题）。

### 3.6 `88230613` / `b638a443` PSK
- `88230613`（v0.85.1）：kernel 后端清 endpoint 必须 remove+add peer，传 nil psk 会丢掉静态 `--preshared-key`、Rosenpass 轮换或 ML-KEM permissive key，导致握手失败；修法是 mirror 每 peer PSK，re-add 用记录值（v0.85.2 `client/iface/configurer/presharedkeys.go:11-59`；`iface.go:153-160`；`conn.go:1300-1306`）。userspace 后端原本就地清 endpoint，保留 key。
- `b638a443`（v0.85.1）：空闲 lazy peer 每次都新建 WG peer，`IdlePresharedKey` 在非 strict 模式返回 nil（=零 key），丢掉静态 PSK/派生 key；修法是返回“活动连接会用到的 key”（PQ PSK → strict sentinel → 配置 PSK → 零 key 显式，`conn.go:1312-1332`）。
- 本仓：
  - `network_map.rs` 的 `PeerConfig`/`PeerSelfConfig` 没有 management 下发的 PSK 字段（upstream management proto 也没有）；生产 `WgDeviceApplier::apply_peers` 固定 `preshared_key_b64: None`（`wg_device.rs:4820-4831`）。
  - 本地 `config.rs` 只给单 peer 探针配置解析 `preshared_key`（`config.rs:234-235,442-448`），全 core 无生产消费者（grep `.preshared_key` 只命中 config.rs）。
  - 端点清除是 `recycle_endpoint_at` 就地把 `p.endpoint=None`、保留 `WgPeer`/tunnel（`wg_device.rs:3089-3100`），不存在 remove+add 丢 PSK；`lazy_connection_enabled` 只解码（`network_map.rs:105-107,516`），无 lazy/idle peer 激活逻辑。
- **判定：两条均不适用**（既无 kernel 后端/PSK 生产路径，也无 lazy peer 安装路径）。

### 3.7 `1cbd780b` ML-KEM 数据面：本仓不发 mlkemPayload 时对端行为
- 本仓：`signalexchange.proto` 的 `Body` 字段到 11 结束（`relayServerIP`），没有 `mlkemPayload=12`/`mlkemPort=13`（HEAD `client/core/proto/signalexchange.proto:43-78`）；全 core 无 `mlkem` 引用。BoringTun 侧也不会有 PQ PSK（`WgDeviceApplier` 固定 None）。等价于“非 ML-KEM 对端”。
- upstream 行为（v0.85.2）：
  - Management 的 `RemotePeerConfig.pqMlkemMode` 决定 `remoteRunsMLKEM`，任何非 Unspecified 值才算（`client/internal/engine.go:2189-2192`）；本仓不上报能力/模式，正常会被视为 Unspecified。
  - 能力判定：收到空 `mlkemPayload` 且 `mlkemPort=0` 时，responder 侧 `AnswerPayload` 对非 initiator 调用 `markNonCapable`（`client/internal/pqkem_adapter.go:275-293`）；initiator 侧 `OnAnswer` 对空 answer 且自己的 offer 在途也调用 `markNonCapable`（`:302-318`）。`MarkNonCapable` 清 PSK、置 capable=false 并抑制后续 offer（`client/internal/pqkem/manager.go:274-289,385-388`）。
  - **off 模式**：不创建 PQ manager（`engine.go:630`），`config.PQ==nil`，经典 WG。
  - **permissive 模式**：`PQStrict=false`；没有派生 PSK 时 `presharedKey` 返回配置的 `PreSharedKey` 或零 key（`client/internal/peer/conn.go:1337-1368`），本仓用零 PSK → 经典 WG 握手正常；对端把本仓标 non-capable 后不再发 KEM offer。
  - **strict 模式**：即使本仓不是 ML-KEM 对端，`config.PQStrict = e.pqMode.Strict() || remoteRunsPQ` 为 true（`engine.go:2234`）；`conn.pqStrictSentinelKey` 是每连接随机 sentinel（`conn.go:216-219,298`），`presharedKey` 在无 PQ PSK 时返回它（`:1345-1351`），且 strict 路径**永不降级**到经典 key。本仓用零 PSK，双方推导出的会话密钥/握手确认不一致 → WG 握手失败、无流量；不会自动恢复，直到对端关闭 strict、本仓支持 ML-KEM，或双方都用 permissive/off。
- **判定：条件必跟进（数据面后果）**——只有运维/账号开启 ML-KEM **strict**（`--pq-mlkem-strict` / `NB_PQ_MLKEM_STRICT` / MDM / 账号最低模式 strict）时，本仓与这类对端/账号**断流**；默认 off 与 permissive 下经典 WG 正常。Flags/能力位/Strict 的控制面完整判定由控制面子代理负责，不在此重复。

## 4. 与上一轮口径的对比

- 分级词与证据要求沿用（本轮无 review 裁决可覆盖，结论为本席单席）。
- 上一轮（v0.81.4→v0.84.0）：无条件必跟进 0；唯一条件必跟进是 peer-auth flag day；DNS 建议 5 s 组预算 + 错峰；数据面建议 HA 延迟与若干观测项。**这些建议已在 0.0.60 落地**（`docs/release/0.0.60/RELEASE.md:25,27-30`；当前 `dns_upstream.rs:26-39,259-311` 与 `wg_device.rs:2678-2900` 的延迟/驻留逻辑可证），本轮不重复。
- 本轮：无条件必跟进仍 **0**；条件必跟进 **1**（ML-KEM strict 数据面后果；peer-auth flag day 不在本轮清单，沿用上轮）；建议跟进 **2**（DNS 坏上游降级 `a417181c`；无 v6 地址时入向 v6 丢弃 `0569cf14`）。
- 与上一轮一致的是“默认配置下无断链项”；新增风险仍是开关型（strict），不是默认行为。

## 5. 待核

1. **OHOS TUN 无 v6 地址时的 v6 行为**（决定 #8454 同构缺口的实际严重度）：需真机确认本仓写入 TUN 的 v6 明文是否会被内核交付本机 v6 栈/本地 socket（尤其 VPN 接口是否自动有 link-local v6）。纯代码只能确认本仓未做 drop（`wg_device.rs:443-447,3889-3910`）。
2. **v0.85.2 服务端与上游 peer 的 ML-KEM 互通实测**：默认/off、permissive、strict 三态下本仓的握手/流量表现；strict 下确认仅是“无流量”，没有额外重连/告警风暴或状态异常。
3. **工作区未提交改动**：`protected_dns.rs`（受保护链 B1 重建/失效）、`socket_supply.rs`（protected epoch、installed_dns_servers）、`connector.rs`、`NetBirdVpnExtensionAbility.ets` 等正在并行修改，未提交、未评审、不计入本结论；若这些改动触及 DNS fallback/failover、v6/路由或数据面语义，需在合入后重看 D3/D4/P4/E2/P5。
4. **本仓入向不做 allowed-ips 源校验**（IPv4/IPv6 相同）是既有结构差异，不属于本轮提交新增；它放大了 #8453/#8454 的影响面，是否单独立项需产品/安全决定。
5. **DNS 降级方案取舍**：是否实现 D2（以及是否提供等价于 `NB_DNS_KEEP_UPSTREAM_ORDER` 的显式开关、loopback 例外对本仓私有上游是否必要）需要产品/运维口径；本席只给技术差异。

## 6. 复现命令（只读）

```sh
cd artifacts/upstream-eval-2026-12-20/netbird
git show 70d9f24a -- client/internal/dns/upstream.go
git show a417181c -- client/internal/dns/upstream.go
git show c8fc8167 -- client/internal/dns/upstream.go client/internal/dns/host_ios.go
git show 0c0c7d47 -- client/internal/dns/server.go client/internal/network_change.go
git show 9e77c1e4 -- client/internal/relay/relay.go go.mod
git show b5be2c0a -- client/internal/stunutil/xormapped.go client/iface/udpmux/universal.go
git show 94490580 -- client/iface/device/device_filter.go
git show 88c1ab20 -- client/internal/routemanager/manager.go
git show 0569cf14 -- client/firewall/nftables/manager_linux.go
git show 08b2ca2a -- client/firewall/uspfilter/filter.go
git show 479746ff -- client/internal/routemanager/manager.go client/internal/routemanager/notifier/
git show 88230613 -- client/iface/configurer/presharedkeys.go client/internal/peer/conn.go
git show b638a443 -- client/internal/peer/conn.go client/internal/lazyconn/peercfg.go
git show 1cbd780b -- client/internal/peer/conn.go client/internal/pqkem_adapter.go client/internal/pqkem/manager.go
# 本仓
cd /home/worker/work/base/netbird-harmonyos
grep -n "race_staggered\|query_member\|fn physical" client/core/src/dns_runtime.rs client/core/src/dns_upstream.rs
grep -n "decode_address\|fn parse_success" client/core/src/stun.rs
grep -n "OP_TUN_V4 | OP_TUN_V6\|refuses_inbound_v6\|NeverEnabled" client/core/src/wg_device.rs
grep -n "WgPeerEntry\|host_map.routes.retain\|allowed_ips.retain" client/core/src/connector.rs
```
