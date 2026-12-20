# IPv6 Overlay 设计稿（隧道内双栈）

- 状态：**DRAFT v3.2 / 实现同步版（2026-12-04）**。S0–S4 已全部实现并有真机探针结果；本文件已按实现事实同步（差异集中登记在 §8「实现偏差登记」）。不是冻结件、不是 AUTH、不是门结论；条件批准以 [`ipv6-t0-review-v2-20261203.md`](ipv6-t0-review-v2-20261203.md) 与 [`ipv6-t0-review-v3-20261203.md`](ipv6-t0-review-v3-20261203.md) 的 T0 最终确认为生效前提。
- 版本：`v0.0.61` 工作区（HEAD `35e058f`，实现期工作树在此基础上改动）。修订依据：首轮/v2/v3 三份 T0 复核、[`artifacts/ipv6-probe-20261203/probe/REPORT.md`](artifacts/ipv6-probe-20261203/probe/REPORT.md)（三轮探针）、[`ipv6-probe-runbook-20261203.md`](ipv6-probe-runbook-20261203.md) §0.3/§1.4/§10.7。写者边界：本轮只改本文件、配套提案与 `docs/route-selection.md` 一行指向；未改代码。
- 用户决定（2026-12-03）：**D1–D9 全部采纳推荐方案**（详见 §7，已据此落定，不再征询）。
- 行号基准：**实现已落地**——`file:line` 取**当前工作树**（与实现同步；T0 v3 亦按复核时工作树）。HEAD `35e058f` 仅作"实现前基线"对照（关态逐字节比对即对 HEAD）；**测试以名称为准**，行号仅供定位。

---

## §0 依据与基线

| 项 | 内容 |
|---|---|
| 工作区 | `/home/worker/work/base/netbird-harmonyos`，`v0.0.61`（HEAD `35e058f`，2026-12-03） |
| 官方基线 | `refs/netbird` = NetBird **v0.84.0**，提交 **`22eac80ddcb056b2c4738309240bda2711bafd98`**（只读参照；commit 可读，`git -C refs/netbird rev-parse HEAD` 现算一致） |
| 管理端 | 自托管，**v0.84.0**，账号 **IPv6 已启用**，账号 ULA 网段 **`fd2a:85e7:f05b:9218::/64`** |
| 证据属性 | **服务端行为为源码预期，账号实际下发与设备行为待观测**：`address_v6` 填充、`-v6` 合成、AAAA 过滤、`::/0` 语义均取自 v0.84.0 源码；本账号是否真的下发 v6、本机是否真的装成 v6 地址/路由，须由真机实读证明（§3.7、§4 S4），不得由源码推断冒充观测 |
| proto | `client/core/proto/management.proto` 与官方 md5 相同（`c1fc9eef6c6d3a083f336483aac618fe`），**本设计零 proto 改动** |
| 依据一 | [`ipv6-recon-mgmt-plane-20261203.md`](ipv6-recon-mgmt-plane-20261203.md) —— 管理面数据模型、路由选择、官方 v6 下发形态、会红的测试 |
| 依据二 | [`ipv6-recon-dataplane-shell-20261203.md`](ipv6-recon-dataplane-shell-20261203.md) —— 数据面/壳层/DNS/MTU、N2 冻结口径影响表 |
| 依据三 | [`ipv6-recon-platform-feasibility-20261203.md`](ipv6-recon-platform-feasibility-20261203.md) —— HarmonyOS `VpnConfig` 的 v6 API、可行性、探针方案、风险 |
| 格式参照 | [`n2-tun-ipv6-decode-amendment-proposal.md`](n2-tun-ipv6-decode-amendment-proposal.md)（章节骨架与措辞纪律）、[`n2-tun-ipv6-decode-approval-record.md`](n2-tun-ipv6-decode-approval-record.md)、[`native-nx-governance.md`](native-nx-governance.md)（v4.3 节）、[`open-obligations-ledger.md`](open-obligations-ledger.md)（OB-08/OB-09）、[`n2-log-formats-20260928.md`](n2-log-formats-20260928.md) §3 |
| 关联文件 | 冻结口径修订提案：[`n2-ipv6-overlay-amendment-proposal.md`](n2-ipv6-overlay-amendment-proposal.md) —— **默认不适用**（N2 维持 v4.3，产品双栈独立取证）；仅在用户另行批准「IPv6 与 N2 同轮取证」时启用（§6） |

**用户已定的三项决定**（本文档不再讨论其取舍，只展开）：

1. **先做隧道内 overlay**：只做 overlay（ULA 地址 + 对端 `/128` + v6 网段/`::/0` 路由），不做隧道外 underlay 双栈。
2. **按既有流程**：复用既有门/阶段纪律（`cargo test` → OHOS 构建 → selfcheck → 真机），不新开取证框架。
3. **管理端 v0.84.0 已开 IPv6**：不要求管理端改动，不要求换组件化 `NetworkMap`。

---

## §1 目标与非目标

### 1.1 目标（对齐官方 v0.71+ 的 IPv6 overlay，行为参照 v0.84.0）

| # | 目标 | 官方依据 |
|---|---|---|
| G1 | 本机拿到 ULA overlay 地址（`PeerConfig.address_v6`，17B compact 前缀；账号 `/64` ⇒ 末字节 `0x40`） | `conversion.go:142-148`、`netiputil/compact.go:9-26` |
| G2 | 对端 v6 `/128` 进 allowed_ips —— **编码器的直接前提只有两条**：接收侧 `includeIPv6`（`peer.SupportsIPv6() && peer.IPv6.IsValid()`）与**对端自身有有效 IPv6 地址**；`/128` 来源是**对端自身地址**而非路由。**分组归属与远端能力是管理端在"分配地址"那一层的前提**，不是 `/128` 编码的直接前提（T0 v3 校正） | `networkmap/encode.go:281-296`（legacy 孪生 `legacynmap/proto_legacy.go:43-61`）、`conversion.go:157`、`conversion.go:142-148` |
| G3 | v6 网段路由（`fd2a:…::/64` 等）进设备路由与壳层路由表 | 管理端 `Route{Network=…, NetworkType=2}`（`proto:656-668`） |
| G4 | exit 节点：`::/0` 与 `0.0.0.0/0` **成对**（NetID 后缀 `-v6`），选择/取消成对镜像 | `route/route.go:24-25,232-272`；`routemanager/manager.go:750-770`；`routeselector.go:176-201` |
| G5 | AAAA：**需同时满足**①对端有有效 IPv6 且宣告能力；②对端在账号 `IPv6EnabledGroups`；③**本机**有能力+有效 IPv6；④该记录属于**相关 peer 集**；⑤DNS 配置启用本地 zone。我方模型纯透传（无需改），落地验证在 S4 | `peers_custom_zone.go:57-95`、`networkmapcompute.go:126,781-803`、`account.go:654-674` |
| G6 | 宣告 `PeerCapabilityIPv6Overlay`（proto 枚举值 **2**，prost 变体 `IPv6Overlay`） | `proto:250-258`、`grpc.rs:946` |
| G7 | 壳层把 v6 地址写成第二条 `LinkAddress`（`family: 2`）并声明 `isIPv6Accepted: true` | 平台盘点 §SDK 类型定义 |

### 1.2 非目标（v1 明确不做，逐条登记以免被"顺手"扩大）

| # | 不做 | 理由（含证据） |
|---|---|---|
| N1 | 隧道外 underlay 双栈：`AF_INET6` 端点、v6 ICE 候选、v6 STUN/TURN/relay、管理端点走 v6 | `config.rs` 端点只接受 v4（`rejects_bad_endpoint` 把 `[::1]:51820` 列为必须拒绝，`config.rs:1087/:1103`）；`ice.rs`/`management.rs` 侧同 |
| N2 | 本地 DNS 监听 `::1` | 官方本地代理亦 v4-only（`service_listener.go:262-267`）；我方 `dns_transport.rs:126-127/:158-186` 绑 `(runtime_ip,53)`；AAAA 查询仍走 v4 通道 |
| N3 | 防火墙 / ACL（`NetworkMap.FirewallRules`(8)、`RouteFirewallRule`(10)） | 我方 `grep FirewallRule client/core/src` **0 命中**，属既有缺口、另行立项（D6） |
| N4 | routing peer 角色（本机为他人转发 v6 子网） | 与 v1 的 v4 现状一致，不因 v6 扩 |
| N5 | v6 上游 DNS（`dnsAddresses` 里的 v6 resolver） | `socket_supply.rs:380/:427-431` 是 `Vec<Ipv4Addr>`；壳层 `dnsServers: string[]` 无族字段 |

### 1.3 硬约束（全文遵守）

- **H1 能力位最后开**：S4 之前 `build_peer_system_meta`（`grpc.rs:946-959`）**逐字节不变**，`capabilities` 留空（`..Default::default()`）。S0–S3 的**发布构建**保持能力位关闭；因此这几阶段管理端**不会**下发 `address_v6`，也不会合成 `-v6` exit 行（§7 C1/C2）。另获授权时可用隔离账号/专用 peer 取真实 Sync 夹具（§7 D7 = 已决定「可选取样」），登记后亦不得直接充当门证据。**撤宣告纪律**：关闭 v6 时**必须在发起新 Sync 之前**把能力位撤掉（不能"先 Sync 再撤"），否则服务端会按旧能力继续下发；平台拒绝 v6 配置后**本次连接内不再自动重试双栈**（重试须重新走用户显式开关）。
- **H2 `n2h::parse_ipv4_frame` 与 tee 零改动**：`parse_ipv4_frame` 判据与单测（`n2h.rs:683-694`、`:2144-2149`、`:2367`）、R1 的 v6 解析与控制类分类（`parse_ipv6_frame:884` / `is_control_class:867`）、三个 tee 连续性/见证测试（`wg_device.rs:5122/:5282/:5329`）与 `n2_log_samples` 字节夹具一律不动。v6 帧仍进拒绝分支、仍计入 `decode_fail`。
- **H3 关态中性必须从输出证明**（不是"能力位没开所以应该没变"）：关态下 ① core 快照 JSON **完全省略**三个新增 v6 键（不写 `null`、不写空数组）；② **不得给 v4 路由加 `family` 字段**；③ 既有 IPv6 **排除**路由**保持原网关形态**（沿用原 gateway，不随目的族改写）；④ 平台对象不出现 `isIPv6Accepted` 键。证明方式 = 关态快照与 HEAD 逐字节相等：`connector.rs:15885`（`,\"mtu\":null}`）、`:15971`（`stuns/fqdn/mtu` 尾）、`:16226`（STUN 清空）三处尾断言 + `run-route-validation.mts` 的 T1 原字节断言 + `run-exclusion-addr-shape.mts` 的 A1/A5。任何需要改这些断言的改动都属**规则变更**，须登记并说明，不得写成"修绿"。**"关态"= 从未启用**（见 §3.3 第 0 条）：除入向 v6 现按上游 NetBird #8454 / 提交 0569cf14 拒收并计 `v6_never_enabled_drops` 外，关态其余行为沿用今日全部行为，包括 `short_frame_drops` 的**旧规则同输入同增量**（不是"零增量"）。
- **H4 v6 失败 ⇒ 整体回 v4-only，无部分回退**：任何 v6 平台失败（`create` 拒绝 v6 形态／地址未落到接口／v6 路由未进表／该代族状态无法确认）一律**整体**回 v4-only 重建——不保留 v6 地址、不留部分 v6 路由、不做"地址留下路由撤掉"的半套。**该回退独立于例行重建预算**（`RECREATE_MAX`/冷却不得因"必须回退"而拒绝执行）；同时**承认 v4 重建也可能失败**：`VPN_CREATE_V6_REJECTED_FALLBACK` 后紧跟 `VPN_CREATE_V4_FALLBACK_FAILED` 即**停测**。两种边界状态必须写明：①**首次 `create` 就被拒**（无任何已生效代）⇒ 不进入 v6 状态机，直接 v4-only 首建；②**`destroy` 未确认**（平台未回执或回执超时）⇒ 视为"系统状态未知"，禁止再次 `create`（不叠 VPN），上报并停测。
- **H5 三类证据分开**：①**产品验证**（自用版本可用性：构建 + 用户真机日常使用；治理已登记产品实现与 N2/N6 通过脱钩，`native-nx-governance.md:239-245`）；②**E4 核验**（OB-08：由**冻结配置实际声明 IPv6 的那个门**承担，预注册显式列三项实读）；③**N6 观察**（OB-09：非门控观察项，归 N6 判据落盘）。本设计不宣称 GA IPv6，任何一类证据都不得外推为另一类。

---

## §2 现状与问题（三份盘点的关键事实摘要）

### 2.1 管理面

- **proto 与官方逐字节相同**（md5 见 §0）⇒ 零 proto 改动。所有 v6 字段（`address_v6`、`net_v6_cidr`、`PeerCompact.ipv6`、`supports_ipv6`、`PeerCapabilityIPv6Overlay`、`Flags.disableIPv6`）都已具备（`proto:238,250-258,280,434-435,1037-1039,1065-1067,1100-1104`）。
- **`net_v6_cidr` 走 legacy 网图拿不到**：它只挂 `AccountNetwork`（`proto:920`，属 `NetworkMapComponentsFull`），只有宣告 `PeerCapabilityComponentNetworkMap` 才下发；而我方明确拒绝组件化（`sync.rs:52-58/:88-90`）。⇒ **own 前缀只能从 `PeerConfig.address_v6`（proto:434-435）的 17 字节 compact 前缀还原**：16B 地址 + 1B 前缀长度，账号 `/64` ⇒ 末字节 `0x40`。裸 16B `/128` 只出现在组件化 `PeerCompact.ipv6`（`proto:1065-1067`，不可达）。
- **对端 allowed_ips 只来自对端自身地址**：官方 `AppendRemotePeerConfig` 恒有 `<IPv4>/32`，`includeIPv6` 时追加 `<IPv6>/128`（`encode.go:281-296`）；`includeIPv6 := peer.SupportsIPv6() && peer.IPv6.IsValid()`（`conversion.go:157`）。**完整前提**：目标 peer 自身须有有效 IPv6、已宣告能力、并被账号 `IPv6EnabledGroups` 纳入；我方接收侧也须有有效地址——否则即使本机宣告能力，也拿不到任何 `/128`（G2）。**所以 `network_map.rs:345` 是确切引信**：今天任何 `<v6>/128` 都会让 `PeerInfo::from_proto` 硬错误（`?` 传播），整张图解析失败——不是在数据面丢一条，而是管理面整批拒绝。
- **同一条 v6 字符串两条路径两种结局**：peer allowed-ips 走 `?`（硬错误，`network_map.rs:345`），路由网段走 `Err(_) => Ok(None)`（静默进 `skipped_routes`，`network_map.rs:357`、`:450-457`）。
- **`::/0` 是管理端合成的**：`filterAndExpandRoutes` 只对 `0.0.0.0/0` 复制一条 `ID+"-v6-default"` / `NetID+"-v6"` / `Network="::/0"` / `NetworkType=2`（`networkmap_components.go:541-561`）；非能力 peer 的 v6 路由在服务端整条滤掉。
- **`-v6` 配对毫无输入侧**：`route_selector.rs:80-87` 模块文档明写「No IPv6 and no `-v6` exit pairing」，`:403-404`（现 `:405` 函数体内注释）同。`is_exit_route` 只认 v4 默认（`:203-206`）。
- **`config::Route` 是 v4-only 值类型**：`Route { addr: [u8;4], prefix_len }` + `is_default()`（`config.rs:66-76`）；`ManagedRoute.network`、peer `allowed_ips`、`route_selector`、`route_audit`、`ShellRouteEntry`、`WgPeerEntry` 全部建在它上面 ⇒ 数据模型改造是最大的结构性改动。
- **`disable_ipv6` 尚未存在**：`grep disable_ipv6 client/core/src` 0 命中；proto 字段在（`proto:238`），上游语义 `SupportsIPv6() = !Flags.DisableIPv6 && capability`（`nmdata/peer.go:94-96`）。

### 2.2 数据面

- **出向唯一丢弃点**：`send_from_tun`（`wg_device.rs:2657`）→ `ipv4_dst`（`:3680`，`frame[0]>>4 != 4` 即 `None`）→ `short_frame_drops += 1`（`:2659`）。v6 帧**从不进入** `no_route_drops`（`:2663`）。这是"v6 帧去哪了"唯一需要改的判定。
- **peer 路由表类型是死的**：`Vec<([u8;4],u8)>` 出现在 6 处（`WgPeerSpec:348`、`WgPeer:1251/:1258`、`WgPeerStatus:428`、`apply_peers` 映射 `:3911-3924`、`mask:3659`/`prefix_match:3673`），LPM 是 `route()`（`:3342`）的线性扫描。
- **入向现状**：`OP_TUN_V4 | OP_TUN_V6`（`:3239`）同一分支写 TUN、同一计数器、同一 tee（`:3250`）；`tun.write_frame_budget`（`tun.rs:311`）对 IP 版本无假设。**v4 路径启用后仍逐字不变**；v6 路径须按代际把关（§3.3 第 0 条），不能简单沿用"入向零改动"。
- **overlay 注入点唯一**：`rebuild_route_overlay`（`:2131`）pass 3（`:2353-2361`）把 `managed_routes[].selected` 命中的网段 push 进该 peer 的 `allowed_ips`；exit 就是 `0.0.0.0/0` 被选中后进 allowed_ips。v6 必须走同一路径。
- **注册期两处 `>32` 硬拒绝**：`set_peers`（`:1920` 的 `if plen > 32`，`wg-device-allowed-ip-prefix-invalid`）与 `set_managed_routes`（`:2006-2012`，`wg-device-managed-route-prefix-invalid`）。**注意 `set_peers` 是"全部校验通过才应用"**（首个 `retain` 在 `:1928`，校验全部在它之前），一条 v6 会让**整批** peer 应用失败并置 `wg_apply_failed`+`wg_apply_errors`（`connector.rs:3990-3991`；托管路由另一处 `:4002-4003`），而不是丢一条——且**失败后仍继续走托管路由与壳层路径**（T0 抽验），所以表现不是"整体不可用"而是"peer 全空 + 路由/壳层照旧"。
- **MTU 地板缺口**：`DEFAULT_MTU=1280`（`config.rs:166`）本身对 v6 安全，但 `MTU_MIN=576`（`:169`）允许开出一条 v6 不可用的隧道；壳层 `TUNNEL_MTU_MIN=576`（`NetBirdVpnConfig.ets:93`）是同一问题的第二副本。

### 2.3 壳层 / 平台

- **gateway family 硬编码**：`buildPlatformVpnConfig`（`NetBirdVpnConfig.ets:703-761`）只造**一个** `LinkAddress`、`family: 1`（`:709-712`），`gateway: {address, family: 1}`（`:726`）恒定，`addresses: [address]`（`:742-745`）。v6 路由若配 v6 网关会写出**destination family=2 / gateway family=1** 的混族条目（整包 401 高风险）。
- **`VpnTunnelConfig` 无 v6 字段**（`:50-58`），且被**5 处**整体重建为字面量：`applyNetworkConfig`（`:303-309`）、`withEndpointExclusions`（`:362`）、`gateDefaultRoutes`（`:386`）、`withTunnelSubnetRoute`（`:491`）、`withCaptureRoute`（`:645-689`）；另有 `NetBirdN2Evidence.ets:120-130`、`:160-168` **2 处**复制 ⇒ 共 **5+2 处**，漏一处就静默丢 v6。
- **SDK**：`isIPv6Accepted` @since 11、**默认 false**、全文零引用；`isIPv4Accepted` 默认 **true**，而现有平台对象**省略**该键（首轮探针必须保留这个省略形态）；`NetAddress.family`「1 for IPv4 and 2 for IPv6」；`RouteInfo.isDefaultRoute` 注释明写 IPv6 默认路由 = `::/0`；`addresses` 允许多条。**运行时零证据**：从未有真机 `create()` 提交过合法 v6 `LinkAddress` 或 v6 路由。
- **既有自检的现实约束**：`run-route-validation.mts:365`（`T1 platform VpnConfig byte-identical to baseline`，**逐字节钉整份平台 JSON**）、`run-exclusion-addr-shape.mts:326`（`A1 …NO family=2 route anywhere`，**只覆盖其 IPv4 夹具**）、`:358`（`A5` 检查**源码是否含旧族推断表达式**——是子串断言，旧推断保留即可继续成立）。按 §4 S3 的处置：**T1 原断言保留 + 另加双栈样例**；A1/A5 不必按"必须改成支持 v6"处理。
- **既有 v6 排除路由是活的**：`NetBirdEndpointExclusion.ets:250-280` 会给 v6 端点造 `/128`（family 由"含 `:`"推断，`NetBirdVpnConfig.ets:719`）⇒ v6 **排除**能力已在，缺的只是 v6 **隧道内部**路由。

### 2.4 测试清单（T0 Q8：分 保留 / 扩展 / 迁移 三类；以测试名称为准）

**（一）保留——断言逐字不变（冻结面，H2）**

| 测试 | 位置（名称准） | 为什么不动 |
|---|---|---|
| `ipv4_frame_parser_rejects_prefixed_ipv6_and_bad_header_shapes` | `n2h.rs:2367`（v6 断言 `:2381-2390`） | `parse_ipv4_frame` 判据冻结 |
| `ipv6_view_walks_the_chain_and_extracts_header_metadata` / `ipv6_control_class_needs_link_scope_icmpv6_type_and_hop_limit` | `n2h.rs:2456` / `:2484` | R1 的 v6 解析与控制类分类，不随 overlay 改 |
| `session_destination_reports_tee_continuity_counters_and_gap_fields` / `session_tee_stats_registers_link_scoped_ipv6_control_frames_out_of_scope` / `session_tee_stats_names_a_non_control_ipv6_frame_with_a_full_destination` | `wg_device.rs:5122` / `:5282` / `:5329` | tee 总账、逐字节夹具、见证 |
| `n2_log_samples` 的 `tee_stats_sample` | `n2_log_samples.rs:155` + `fixtures/n2-log-samples.txt:22` | 冻结字段拼写基线 |
| `rejects_bad_endpoint` | `config.rs:1087`（列表 `:1103`） | `[::1]:51820` 必须继续拒绝（N1） |
| `both_directions_enter_the_tee_and_match_device_stats` | `n2h_device_tee.rs:414` | **普通回归**（T0 Q8 更正：不在冻结组） |

**（二）扩展——旧断言保留、新增 v6 用例**

| 追加用例 | 落点 |
|---|---|
| 全图 v6 补测（`full_map_converts_with_fields_intact` 增 v6 期望：v6 路由、`<v6>/128`、`own_v6_cidr`） | `network_map.rs` |
| 两族掩码（`route_network_host_bits_are_masked` 增 v6：`fd2a:…::1/64 → fd2a:…::/64`，`/0` 与 `/128` 边界） | `network_map.rs` |
| 非法 allowed-IP 正反例（v6 合法接受、`oops` 仍硬错误、`fe80::/10` 作为**路由**接受但**不转发**） | `network_map.rs` |
| 双族渲染（`route_audit` 的 `network=` 片段、`no-route`/`route-peer` 日志行） | `route_audit.rs`、`wg_device.rs` |
| 双栈出口切换（保留 `switching_the_active_exit_keeps_the_prefix_set_and_needs_no_recreate` 的 IPv4 单缺省路由**精确断言**，另增双栈配对用例） | `connector.rs` |
| 合法 v6 帧分账（`<40B` v6 仍短帧；≥40B overlay 帧进 `no_route_drops` 或 `ipv6_link_local_drops`；链路本地/组播/`::`/`::1`/v4-mapped/`fec0::/10` 全丢） | `wg_device.rs`、`wg_e2e.rs` |
| 两组 connector 夹具（`exit_selection_test_map`、`shell_test_map`）加 v6 变体 | `connector.rs` |
| v6 DNS 绕过（v6 DNS 帧**不**被本地代理消费，落数据面分账而非 `dns_consumed`） | `dns_runtime.rs`/`wg_device.rs` |

**（三）迁移——旧断言必须改写（逐条登记为"规则变更"）**

| 测试 | 位置（名称准） | 改法 |
|---|---|---|
| `bad_route_networks_are_skipped_and_reported` | `network_map.rs:714` | `fd00::/8` 从"被跳过"改为"被接受"；`skipped_routes` 只留 `not-a-prefix` |
| `shell_address_strips_the_cidr_suffix_and_uses_its_prefix` | `connector.rs:15802` | v6 地址进 `address_v6` 字段（不再 `(None,None)`） |
| `rejects_bad_cidr` | `config.rs:1045` | `fe80::/10` 移出"必须拒绝"列表（v6 前缀合法；**不转发**由数据面负责） |
| exit 系列 6 例 + `known_and_exit_net_id_helpers_are_sorted_and_deduplicated` | `route_selector.rs` | **原 v4-only 断言保留**（扩展而非替换）；另加 `v6_exit()` 与配对用例；`::/0` 只能作为 `-v6` 伙伴出现 |
| `allowed_ips_longest_prefix_routes_and_unmatched_drops` | `wg_e2e.rs:613` | 20B v6 帧**继续计 `short_frame_drops`**（即使在启用态，太短就无法解析目的）；≥40B 分账 |
| `shell_network_config_snapshot_and_json_contract` 与另两处同形尾断言 | `connector.rs:15885`（`mtu:null`）、`:15971`（`stuns/fqdn/mtu`）、`:16226`（STUN 清空） | 只在**双栈开启**样例追加尾字段；关态样例逐字节不变 |

---

## §3 设计

> 本节只给**目标形态**（类型/函数签名级别），不写实现。所有 `file:line` 以三份盘点为准、已只读核对。

### 3.1 数据模型：`config::Route` 双族化

**决策：保留类型名 `Route`，改成带族标签的单一结构体**（enum 方案同样可行，见下方取舍）：

```rust
// client/core/src/config.rs（目标形态）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family { V4, V6 }   // V4 < V6：派生 Ord 时 v4 恒排在 v6 之前

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Route {
    family: Family,      // 全私有：族只能经构造函数设置
    addr_v4: [u8; 4],
    addr_v6: [u8; 16],
    prefix_len: u8,      // 私有；经 prefix_len() 读取
}

impl Route {
    pub fn new_v4(addr: [u8; 4], prefix_len: u8) -> Option<Self>;   // 拒绝 >32 与非零主机位
    pub fn new_v6(addr: [u8; 16], prefix_len: u8) -> Option<Self>;  // 拒绝 >128 与非零主机位
    pub fn family(&self) -> Family;
    pub fn prefix_len(&self) -> u8;
    pub fn addr_v4(&self) -> Option<[u8; 4]>;
    pub fn addr_v6(&self) -> Option<[u8; 16]>;
    pub fn is_default_v4(&self) -> bool;
    pub fn is_default_v6(&self) -> bool;
    pub fn is_default(&self) -> bool;   // 任一族的 /0
    pub fn masked(&self) -> Self;       // 幂等
}
```

- **构造字段均私有**（`prefix_len` 亦私有 + 访问器）——`pub prefix_len` 会让调用点绕过构造校验。
- `new_v4/new_v6` **拒绝越界前缀，并拒绝任何非零主机位**。
- **两条入口语义不同、错误串各自保留**：本地配置（`config.rs` 的 `allowed_ips`）**保持严格拒绝**且旧错误串逐字不变（`parse_ipv4` 路径、`rejects_bad_cidr` 的文本）；管理图（`network_map.rs`）**先按族掩码再构造**（主机位静默掩掉，与 `route_network_host_bits_are_masked` 同义）。
- **`masked()` 不是"清洗入口"**（T0 v2 Q3）：它是"对已规范化值幂等"的操作；**原始地址必须先掩码再交给严格构造器**，不得把 `masked()` 当成"允许带主机位构造"的后门——否则 `new_v4/new_v6` 的严格性就白费了。
- **稳定序不得改变**：`known_net_ids` 排的是 **NetID 字符串**（`route_selector.rs:208`），`logical_networks` 用**首见序 + `Eq` 去重**（`:539`），两者**原样保留**、不依赖 `Route::Ord`。若后续新增集合确需 `Route::Ord`，**键明确为 `(族, 地址字节, 前缀长度)`**（本结构字段声明序即派生序：`family → addr_v4 → addr_v6 → prefix_len`，同族时未用车道恒零，故等价），并补**序契约单测**。
- 取舍（struct+tag vs enum）：**两者都可行**。struct+tag 的读取点用访问器、类型不变；enum 天然互斥、同样可派生 `Ord` 并用访问器封装，代价是每个读取点 `match` 两臂。**"enum 改动面更大"的说法不成立**（T0 Q3 更正）；本稿选 struct+tag 的唯一理由是读取点更短、`Copy` 值类型不变。若评审要求"非法状态不可表示"，切 enum 的代价是 §3.2–§3.5 的全部读取点改写。

**连带改动**：`Route` 的 `Debug`/`Display` 必须按族渲染（见 §3.3 末尾），否则日志与 `route_audit` 会说谎。

### 3.2 解析（`network_map.rs`）

| 目标形态 | 现状 |
|---|---|
| `fn parse_masked_prefix(s: &str) -> Result<config::Route, ManagementError>` —— 双族：含 `:` 走 v6（`std::net::Ipv6Addr::from_str`，前缀 0..=128），否则走既有 v4 分支（前缀 0..=32），两族都按族掩掉主机位 | `parse_masked_prefix_v4`（`network_map.rs:309`，文档 `:304-308` 逐字「IPv4 only」） |
| 错误串：**v4 分支逐字保留**（含畸形 v4 分支现有的「IPv6 routes not supported yet」——**不删除、不改写**，S0 验收与既有实现都依赖它）；v6 分支新增自己的错误串（如 `route network {s:?} is not a valid IPv6 prefix`） | `:313-322` 的错误文本 |
| `ManagedRoute::from_proto`：v6 正常接受，`Ok(None)` 只留给真正不可解析的串 | `:352-373`（v6 → `Ok(None)`） |
| `PeerInfo::from_proto`：`allowed_ips: Vec<config::Route>` **保持单一双族 vec**（不再拆字段），`<v6>/128` 正常入表 | `:336-349`（`:345` 硬错误） |
| `skipped_routes` 语义收窄为「非法前缀」；v6 不再进这里 | `:69-71`、`:450-457`、`:469` |
| `PeerSelfConfig::from_proto` 读 field 9 `address_v6`：**空值 = 未下发**（`None`）；非空须**恰 17 字节**、**前缀长度 ≤128**、且地址 `Unmap()` 后**仍为 IPv6**；任一条件不满足 ⇒ **软忽略**：按原因分类记日志（`N6_MAP|address-v6-ignored|reason=<len|prefix|mapped-v4>`，**不回显原始地址字节**），**按未下发处理**且**不阻断同图的 IPv4 / DNS / peer 解析** | `:421-432`（无此字段）；官方解码 `compact.go:38`（取前 16B + 末字节前缀、`Unmap`、校验前缀） |
| **v6 裸地址必须带显式前缀**：管理图里的裸 v6（无 `/len`）**不接受**为路由/网段；`address_v6` 是唯一的"无斜杠 v6"入口（它是 compact 编码，不是文本）。理由：裸 v6 文本无法区分"主机地址"与"网段"，猜测会掩盖上游错误 | 今日 v4 裸地址在 `allowed_ips` 走 `/32` 兼容；**v6 不引入同类兼容** |
| `NetworkMap.own_v6: Option<(Ipv6Addr, u8)>` —— **保留接口地址的主机位**（`PeerConfig.address` 的 v6 孪生）；另派生 `own_v6_cidr: Option<config::Route>`（**掩码后**网段，账号 `/64` ⇒ `fd2a:85e7:f05b:9218::/64`） | `:50-74`、`:441-472` |
| **`own_v6` 的唯一来源**：只读 legacy `NetworkMap.peer_config.address_v6`；**不**从顶层回执、组件包或任何重复持久字段取值（避免同一事实两个来源） | `network_map.rs:424`、`sync.rs:166` |
| 坏 `own_v6` 的**爆炸半径**：只丢 v6 代，不丢同图的 IPv4 地址、DNS 服务、peer 列表与 IPv4 路由；`own_v6_cidr` 随之 `None` | — |
| `from_proto` 仍只读 legacy field 1–7（`NetworkMap` proto:448-492 无账号 v6 字段，此契约不变） | `:441-472` |

> 注：`own_v6` 是**派生字段**，不进 proto 解码路径，不改变"legacy 全量图"契约；`net_v6_cidr`（proto:1037-1039）明确**不读**（不可达，§2.1）。**接口地址与网段是两个值**：接口地址保留主机位（壳层 `LinkAddress` 要用主机地址 + 前缀，丢掉主机位会把接口配成网络号）；`own_v6_cidr` 是掩码后的网段（只用于路由与 `-v6` 配对校验），二者不得混用。

### 3.3 数据面（`wg_device.rs`）

**0) 配置与状态分离 + 三态 + 代际（T0 Q4 / v2 复核）**

"管理端下发地址" ≠ "设备已启用双栈"（平台可能只装地址、不装路由）。**必须把"要提交的候选配置"与"已确认生效的状态"分成两个对象**，否则"已有生效代才提交 LinkAddress"与"创建后才有生效代"构成死循环：

| 对象 | 含义 | 谁写 |
|---|---|---|
| `desired_cfg` | **要提交给平台/传给 `create` 的配置**：由 `candidate_v6`（管理图候选）与产品策略推导，**不需要**任何生效回执 | core → 壳层（快照）→ 平台 |
| `applied_cfg` | **已确认装成的配置**：以**规范化后的实际配置**表示（地址/前缀/网段/MTU/族集合），并带 `generation`/`serial`/确认状态**仅用于关联回执** | 壳层回执 + 系统实读 |
| `v6_forwarding(gen)` | **有效转发状态**：策略允许 ∧ 地址有效 ∧ 平台确认**该代** ∧ 数据面可承载 | 由 `applied_cfg` 求值 |

- **首次双栈创建不得依赖自身生效回执**：`desired_cfg` 直接从 `candidate_v6` + 策略算出，第一次 `create` 就用它；生效确认发生在之后，只用于"是否退役/回退"，不用于"是否允许提交"。
- **是否重建只比较 `desired_cfg` 与 `applied_cfg` 的规范化结果**（逐字段：v4 地址/前缀、v6 地址/前缀、v6 网段、MTU 原值/有效值/来源、族集合、路由集合含族）。**`generation`/`serial`/确认状态只用来关联回执**，绝不作为"需要重建"的判据——否则每来一个新 serial 就重建一次。
- 用例（必须落测）：①**相同配置的新 serial** ⇒ 不重建；②**重复回执**（同一 `generation` 收到两次确认）⇒ 幂等，不重建；③**迟到回执**（旧代的确认在新代已提交后到达）⇒ 丢弃，不影响现态、不重建。
- **入向按"已应用的 TUN 代"判断，而不是按 `candidate_v6`**：`OP_TUN_V4 | OP_TUN_V6`（`:3239`）当前共用一个写入分支。目标形态——**关态（从未启用，无 IPv6 overlay 地址）**的 v6 明文**不写 TUN** 并计 `v6_never_enabled_drops`（对齐上游 NetBird #8454 / 提交 0569cf14：接口没有 IPv6 overlay 地址时丢弃入向 IPv6）；**首次提交在途的 fresh Pending（`ever_active: false`）仍写通**（该代在途、未被作废）；**曾 Active 之后的 Pending 拒收**并计 `v6_stale_generation_drops`；**退役代（曾启用、已失效）**的 v6 明文**不写 TUN** 并计 `v6_stale_generation_drops`。`OP_TUN_V4` 路径在任何状态下都不变。
- **代际（代号）时点：以发起平台提交为界分配**——提交那一刻把代号绑定到 `desired_cfg`，随 `create` 一起走；**确认只接受与该代号匹配的回执**，不匹配（旧代/未知代号）一律丢弃，**迟到回执不能激活已退役代**。触发递增：`candidate_v6` 的地址/前缀/网段变化（含**同网段内换地址**）、每次平台提交（`create`/`recreate`）、回退到 v4-only；旧代立即失效（退役）。
- **空帧必须显式安全读取版本**：`frame.first()` 为 `None`（零长）时走 `short_frame_drops`，**不得**先索引 `frame[0]`（避免 panic，也避免把"空"误判成"非 v6"）。
- **未通过配对验证的 `::/0` 在这里就剔除**：孤儿/命名冲突产生的 `::/0` 在**进入选路、WG、平台提交之前**剔除（诊断保留原始行，见 §3.4），不得以普通 v6 路由身份落到数据面。

**1) allowed_ips 双表（v4 表不变 + 新 `allowed_ips_v6`）**

| 类型/函数 | 目标形态 |
|---|---|
| `WgPeerSpec`（`:346-350`） | `allowed_ips: Vec<([u8;4],u8)>` **不变** + 新增 `allowed_ips_v6: Vec<([u8;16],u8)>`（尾字段） |
| `WgPeer`（`:1251/:1258`） | `allowed_ips` / `base_allowed_ips` 不变 + `allowed_ips_v6` / `base_allowed_ips_v6` |
| `WgPeerStatus`（`:428`） | 同上 + `allowed_ips_v6`（`wg_peer_json:3844-3852` 同步渲染） |
| `WgDeviceApplier::apply_peers`（`:3911`）/ `apply_managed_routes`（`:3932`） | 按 `Route::family()` 分派到两张表；**S0 在进入 WG 前按族过滤 IPv6**，**只对过滤条目计数**，且必须保留有效的 IPv4 peer 与 IPv4 托管路由（§4 S0） |
| 独立壳层入口（`connector.rs:3981` 的 `WgPeerEntry` 构建、`:1864` 的 `effective_routes` 消费方） | 同样按族过滤；不得只在一个入口过滤（T0 Q4） |
| `mask`（`:3659`）/ `prefix_match`（`:3673`） | 原名改 `mask_v4`/`prefix_match_v4`（行为逐字节不变）+ 新增 `mask_v6`/`prefix_match_v6`（`/0` 与 `/128` 两端都要覆盖） |
| `route`（`:3342`） | 改名 `route_v4` + 新增 `route_v6(dst: [u8;16])`；两者**同规则**：长前缀优先、同长保序（先注册者胜） |
| 注册期校验（`:1920`） | 族相关上限：v4 `plen > 32` ⇒ Err（原串不变）；v6 `plen > 128` ⇒ Err（新串 `wg-device-allowed-ip-prefix-invalid-v6`） |
| `set_managed_routes`（`:2006-2012`） | 同上，族相关上限；`::/0` 可入表并能成为 exit 节点 |
| `rebuild_route_overlay` pass 3（`:2353-2361`） | `ManagedRouteEntry.net` 由 `([u8;4],u8)` 改为 `config::Route`；按族 push 到对应表 |
| `ManagedRouteEntry` | `net: config::Route`（分组去重键随之双族） |

**2) 目的地址提取与分派（安全读取）**

```rust
// wg_device.rs（目标形态）
fn ipv4_dst(frame: &[u8]) -> Option<[u8; 4]>;    // 现状逐字不动（:3680）
fn ipv6_dst(frame: &[u8]) -> Option<[u8; 16]>;   // 新增：先读版本半字节==6，再分别检查
                                                 //   len >= 40 与目的区段，返回 frame[24..40]
fn v6_forward_verdict(dst: &[u8; 16]) -> V6Verdict; // Forward / Drop(reason)
```

- **版本半字节、头长、目的三件事分别检查**（不得"读不到就直接当短帧"混为一谈）：<40B ⇒ `short_frame_drops`；目的命中排除集合 ⇒ 对应计数器。
- **排除集合（v1 永不转发）**：`fe80::/10`、`ff00::/8`、`::/128`、`::1/128`、**IPv4-mapped（`::ffff:0:0/96`）**，另加 **`fec0::/10` 明确拒绝**——它是已弃用的 site-local，**拒绝本身是产品范围决定**，不是协议判断，须在文档与日志里写明。
- **产品目的策略与 N2 控制类分类相互独立**：冻结的 `scope()`（`n2h.rs:838`）只把 `ff02::/16` 当组播（分类说明在 `:746-747`），**不能**代替产品转发分类；转发排除用本节的集合，N2 分类保持不动（H2）。

```text
match frame.first().map(|b| b >> 4) {
    None => { short_frame_drops += 1; return false }   // 空帧：显式安全读取
    Some(4) => 现状路径逐字不变（ipv4_dst → route_v4 → encap_and_send）
    Some(6) if self.v6_forwarding(applied_generation) => {
        let Some(dst) = ipv6_dst(frame) else { short_frame_drops += 1; return false };
        // 实现：排除集合统一计 ipv6_link_local_drops（无独立 scope 计数）
        if !v6_forwardable(&dst) { ipv6_link_local_drops += 1; return false }
        let Some(idx) = self.route_v6(dst) else {
            self.stats.v6_no_route_last_dst = Some(dst);   // 每代清零、仅 Active 可见
            self.stats.v6_no_route_count += 1;
            return false;
        };
        self.encap_and_send(idx, frame, now_ms)
    }
    _ => short_frame_drops += 1      // 含"该代未启用/已退役"与"20B v6 太短"：口径同今日
}
```

- `v6_forwarding(generation)` = §0 表的三态合取；未启用时 v6 帧仍落 `short_frame_drops`（H3）。
- **20 字节 v6 夹具即使启用态也仍计 `short_frame_drops`**（T0 Q8）：`len < 40` 无法解析目的，谈不上转发。
- **计数器（与实现对齐）**：`ipv6_link_local_drops`（**排除集合统一计这里**：`fe80::/10`、`ff00::/8`、`::`、`::1`、IPv4-mapped、`fec0::/10`；**实现中无 `ipv6_scope_drops`**）、`v6_stale_generation_drops`（退役代以及曾 Active 之后的 Pending 的入向明文）、`v6_never_enabled_drops`（从未启用的关态入向明文，上游 NetBird #8454 / 提交 0569cf14）、`v6_no_route_last_dst` / `v6_no_route_count`（v6 无路由目的与计数，**每代清零、仅 Active 可见**，供 §3.7.1 自检）、`v6_unroutable_drops`（**S0-only**：S1 起恒 0，字段保留）。**入向 Pending 区分**：fresh（`ever_active: false`）写通；曾 Active 之后的 Pending 拒收并计 `v6_stale_generation_drops`。全部**不进 TEE_STATS**（文件二 §4）。
- **`OP_TUN_V6` 常量修正**：由既有代码的 **5 改为 6**（boringtun `WRITE_TO_TUNNEL_IPV6`；`wg.rs:56` 现为 `6`）——这是**既有 bug** 的修正，`e2e` 已钉死（`wg_device.rs:7679/:7695`）。
- **该分账的落地与批准范围**：由 **S1 实作并离线验收**（单测/夹具）；**S4 起在生效代上按该口径运行**（不是 S4 才实作）；其**批准范围来自产品设计**（用户 2026-12-03 批准的 D1–D9 与 S1 阶段范围），**与 N2 同轮批准无关**——同轮只影响 N2 判读文字（文件二 §3(a)）。

**3) 文本渲染（v6 不得打成 `0.0.0.0/0`）**

| 位置 | 目标 |
|---|---|
| `no-route` 日志（`:2668-2691`） | 按族渲染：v6 用 `std::net::Ipv6Addr::from(dst).to_string()`；`routes=[...]` 里 v6 前缀同法 |
| `route_peer_line` / `route_selection_line`（`:1142-1170`） | `net=` 由 `([u8;4],u8)` 改 `config::Route`，按族渲染 |
| `wg_peer_json`（`:3844-3852`） | v4 输出**逐字节不变**；新增 `allowed_ips_v6` 数组（v6 文本） |
| `route_audit::managed_route_line`（`route_audit.rs:11-23`） | 双族渲染（v4 输出逐字节不变） |

**4) 族相关前缀上限**：解析、注册、managed route 三处统一 `Route::new_*` 校验（§3.1），不再散落 `> 32` 判断。

**5) MTU（T0 Q9）**：**IPv4 解析范围 `[576,1500]` 逐字不变**（`config.rs:169-170`、`:415` 的错误串）。**IPv6 生效代要求有效 MTU ≥1280**：

- **判定对象是"实际生效选择"**：**注意现有行为不是"本地优先"**——壳层 `selectTunnelMtu`（`NetBirdVpnConfig.ets:108`）当前是**合法通告优先于 base 值**，而 core 解析期的 `mtu` 又是本地配置。**实施本门之前必须先统一"实际选择算法与日志来源"**（core 与壳层同一口径、`VPN_TUNNEL_MTU` 记录 `source=`），并在**关态保持既有行为不变**；统一前不得按"本地优先"写实现或写验收。
- 有效值 **<1280** 时，**默认维持该 MTU 并只跑 IPv4**（不建立 v6 生效代）——不改变 v4 用户可用性，也不产生"v6 不可用的隧道"。日志 `MTU_V6_BELOW_FLOOR|mtu=<n>|source=<local|announced|default>|v6=off`。
- **钳制是已决定备选（D8 选"维持"，故默认不钳制）**：若日后启用钳制，必须记录**原值 / 有效值 / 来源**，把有效值纳入应用与重建确认（§3.5 第 3 条），并在回退 v4-only 时**恢复原值**。
- core 与壳层必须消费**同一代有效值**：`selectTunnelMtu`（`NetBirdVpnConfig.ets:108-119`）与 `TUNNEL_MTU_MIN:93` 接受同一 v6 地板参数；同步核对 `VPN_TUNNEL_MTU` 日志来源与自检。

### 3.4 路由选择（`route_selector.rs` / `route_audit.rs` / `connector.rs`）

| 改动点 | 目标形态 |
|---|---|
| `is_exit_route` / `is_paired_v6_exit`（实现：`route_selector.rs:372` / `:347`） | 签名改为**带整图切片**：`is_exit_route(route, routes)`、`is_paired_v6_exit(route, routes)`——配对判定必须看同图，不能只看单行 |
| `exit_net_ids`（`:214-223`） | 语义不变；结果会同时含 base 与 `-v6` |
| 配对成立条件（Q1 收紧） | **仅接受同一张图里的 `base = 0.0.0.0/0` 与 `base-v6 = ::/0`**：伙伴的 network 必须**恰为 `::/0`**，base 必须**恰为 `0.0.0.0/0`**；跨图、跨前缀（例如 `-v6` 行却是 `fd2a::/64`）一律不配对 |
| **孤儿与命名冲突（诊断 token 与实现对齐）** | 孤儿/命名冲突**都不得激活 v6 默认路由**，且**在进入选路、WG 与平台提交之前剔除该 `::/0` 行**；诊断用实现 token：`N6_ROUTE_MAP|pair-reject|net=<id>|network=<raw>|reason=no-base\|base-not-default\|ambiguous`（含原始 network 文本，仅诊断）；配对修复用 `N6_ROUTE_MAP|pair-fix|net=<base>|from=<旧选择>|to=<新选择>`。**本身以 `-v6` 结尾的合法原 NetID** 不得被误配 |
| 新增 `mirror_v6_exit_pairs(&mut self, routes: &[ManagedRoute])`（= `SyncPairedSelection`，`routeselector.go:176-201`） | base 的**显式**状态复制给 `-v6` 伙伴：base 显式 selected ⇒ 伙伴 selected；base 显式 deselected ⇒ 伙伴 deselected；`deselect_all` ⇒ no-op（上游同）。**且当 base 无显式状态时，必须清除伙伴的过期显式状态**；两边都显式且冲突 ⇒ 以 base 为准并记 `pair-fix` |
| `set_exclusive_exit_node`（`:380-395`） | 互斥单位改为**出口对**（base + `-v6` 一起写）；`::/0` 不作为独立可选项 |
| `reconcile_exit_nodes`（`:405`，文档 `:397-404`） | 只对 base NetID 做"唯一出口"裁决，`-v6` 通过镜像继承；**仲裁后必须验证两族选择一致**（不一致即重做镜像并记 `pair-fix`）；`:403-404` 的钉子句删除 |
| **HA 出口的伙伴组** | 每个 **v4 候选**各合成一条 `-v6`（HA 多候选 ⇒ 多个伙伴）；**连接器保留整个伙伴组**，不得只留第一个 |
| `select_routes_exclusive`（`:452-474`） | 请求含 base 时自动补 `-v6`（= `ExpandV6ExitPairs`）；请求含**孤儿 `-v6`** 时不激活 v6 默认路由 |
| `filter_selected_exit_nodes_refs`（`:512-536`） | 逻辑保留；只要镜像先跑且一致性校验通过，`::/0` 与 base 同进同出 |
| **v6 子网不依赖 exit** | v6 网段路由（`fd2a:…::/64` 等）是普通 managed route，**选中即进** allowed_ips 与平台路由，**不需要**选中任何 exit（`::/0`）；exit 只影响默认路由。这条是 Q9 的语义基础，也是"没有 exit 也能访问对端 v6 子网"的前提 |
| `effective_routes`（`connector.rs:1864-1871`） | 顺序改为 **mirror → reconcile → 一致性校验 → filter**（对齐 `manager.go:750-770` 在读取选择前镜像） |
| **默认路由 gate（D1）** | `::/0` 与 `0.0.0.0/0` **同一产品 gate**（`default_route_decision`，`connector.rs:6291`），**但 IPv6 另须满足**：该代平台已就绪（§3.3 三态）、选中的出口 peer 具备承载 v6 的下一跳；**`tunnel_ready()` 的全局条件与 `force_default_route` 都不得绕过 IPv6 就绪**——force 只放宽"数据面就绪"这一项，不放宽 v6 代际/平台确认 |
| `logical_networks`（`:539-561`）/ UI 分组（`:176-197`） | 出口对在 UI 上是**一个**网络（上游 `V6ExitMergeSet` 隐藏 `-v6`）；`prefixes: Vec<config::Route>` 双族；**前缀首见序与 `Eq` 去重语义不变** |
| 持久化 schema（`to_json:565` / `from_json:579`） | **schema 不变**（NetID 键、族无关）；`-v6` 显式状态随镜像写入/清除；`from_json` 对未知 NetID 的既有容忍覆盖陈旧 `-v6`；**无配对图时必须与今日 JSON 逐字节等价** |
| `route_audit.rs:11-23` | 双族渲染 |
| UI 文案改写清单 | `docs/route-selection.md:39`（「只实现显式 IPv4 路由」）、`:40`（前缀集合恒一条）、`:41`（「没有 IPv6 出口」）；`Index.ets:7160-7164`（「按网络（NetID）选择要走隧道的 IPv4 路由…当前版本不处理 DNS / IPv6」）、`:906`（「已下发（0.0.0.0/0 默认路由）」）、`:871-874`/`:3118-3121`（路由行）、`:833`（对端 NetBird IP 单行）、`:5436-5441`（侧栏状态卡）；`NetBirdUiModel.ets:301-309`/`:596-609`（`prefix` 单一）、`:402-425`（`/32` 判定）；`docs/n3-management-protocol-notes.md:299`、`docs/upstream/2026-11-30-v0.84.0/{spec-exit-wiring.md:61,106,180-182, analysis-dns-routes.md:79,91,96}` 的过期声明 |

### 3.5 壳层（Rust 快照 + ArkTS 平台配置）

**1) Rust 侧快照：关态省略、只在需要时输出**

- 三个新键的**输出条件 = `desired_cfg` 含 v6**（壳层据**候选**构造），**不以已有生效代为前提**：`address_v6`、`address_v6_prefix_len`、`own_v6_cidr`（`fd2a:85e7:f05b:9218::/64`，壳层 v6 隧道子网路由唯一来源）。关态（`desired_cfg` 无 v6）**完全省略**（不写 `null`、不写空数组）；**`applied_cfg` 的同代确认只控制"转发"**（§3.3），不参与"是否输出/是否提交"。
- `ShellRouteEntry`（`:6090-6093`）的 `family: u8`（1|2）**同样按 `desired_cfg` 是否含 v6 输出**；关态 v4 条目**不得**新增 `family`（H3②）。
- `to_json`（`:6423` 起）在既有末键 `mtu` 之后追加（tail-append 纪律）。**实现尾键顺序**：`address_v6 → address_v6_prefix_len → own_v6_cidr → v6_gen`（`v6_gen` 为**实现新增**，供壳层**原子关联回执**；`connector.rs:7417` 的注释即此序）。关态三处尾断言**逐字节不变**：`:15885`（`,"mtu":null}`）、`:15971`（`stuns/fqdn/mtu`）、`:16226`（STUN 清空）；双栈样例另加断言（§4 S3）。
- `route_network_string`（`:6191`）双族；`vpn_addresses`（`:6112`）允许 `fd2a:…/128`；`routes_document`（`:6236`）、`net_routes_all`（`:3937`）同步；默认路由闸（`:6291` 的 `default_route_decision`）见 §3.4 的 D1 附加条件。**实现事实**：`family` **仅 v6 模式输出**（见本节第 2 条表格的 `ShellRouteEntry` 行）。
- 地址解析（`:6317`）：v6 进新字段，不再 `(None,None)`；**接口地址保留主机位**（§3.2 注），网段另给。

**2) ArkTS 平台配置：v6 排除 与 v6 overlay 分别映射**

| 目标形态 | 现状 |
|---|---|
| `VpnTunnelConfig` 尾追加 `tunnelAddressV6?`、`tunnelPrefixLengthV6?`、`ownV6Cidr?`；**无 v6 输入时三者均不出现** | `:50-58`（无 v6 字段） |
| `VpnRouteConfig` 增加显式 `family?: number`（1|2）；**旧"含 `:` ⇒ 2"推断保留为兜底**（A5 钉的是该源码子串，不必删） | `:33-39`、`:716-719` |
| **两类 v6 路由分开映射**：①**排除路由**（`isExcludedRoute: true`）**一律沿用原 gateway 及其原族**（不随目的族改写）——否则关态下既有 v6 排除形态会变；②**overlay 路由**（非排除）用 `gateway = v6 隧道地址, family: 2` | `:726` 恒 `family: 1` |
| `buildPlatformVpnConfig`（`:703-761`）：`addresses = [v4]` 不动；**当 `desired_cfg` 含 v6（候选）时就 push 第二条 `LinkAddress`（`family: 2`）并设 `isIPv6Accepted = true`**——**首次双栈提交即如此，不以已生效代为前提**；`applied_cfg` 的同代确认只决定是否**转发** v6。保留既有 IPv4 字段与 `isIPv4Accepted` 的省略形态 | `:709-712`、`:726`、`:742-745` |
| `withTunnelSubnetRoute`（`:491-542`）新增 v6 分支（`ownV6Cidr` ⇒ v6 隧道子网路由，gateway 为 v6 隧道地址、`family: 2`；跳过 token 登记） | 只有 v4 分支（`not-ipv4`/`prefix-out-of-range`） |
| `gateDefaultRoutes`（`:386-406`）：`::/0` 与 `0.0.0.0/0` 同 gate，gate 不允许 ⇒ 两条一起 `held` | 只认 `isDefaultRoute` |
| 5+2 处整体重建点补齐 | `:303-309`、`:362-377`、`:386-406`、`:491-542`、`:645-689`；`NetBirdN2Evidence.ets:120-130`、`:160-168` |
| **桥接文件补齐** | `NetBirdConnector.ets`：`CoreRouteEntry`（`:442`）需带 `family`，`CoreNetworkConfig` 需带 v6 地址/前缀/网段字段（T0 抽验漏项） |
| 模板（`:171-196`）不加 v6 ⇒ 无 v6 输入时平台对象**字节不变**（H3 前提） | — |

**3) 重建确认（比较规范化配置，不比序号）**

- 现状：重建判定以**路由前缀集合**为基础（`connector.rs:1715`），**检测不到**同前缀换 v6 地址、MTU 变化、族状态变化。
- 目标：只比较 **`desired_cfg` 与 `applied_cfg` 的规范化结果**（§3.3 第 0 条）——v4 地址/前缀、**v6 接口地址/前缀**、**v6 网段**、**MTU（原值/有效值/来源）**、**族集合**、路由集合（含族）。任一项不同 ⇒ recreate；**同网段内地址变化也必须触发重配**。
- **`generation`/`serial`/确认状态不参与"是否重建"的判断**，只用于关联回执（否则新 serial、重复回执、迟到回执都会反复触发重建；三个用例见 §3.3 第 0 条，必须落测）。
- 保留 initial/recreate 的**共享映射与日志锚点**（`VPN_CONFIG_APPLIED`、`VPN_CREATE_RESOLVED|accepted=`，`NetBirdVpnExtensionAbility.ets:7937`/`:8005`），不得为回退新增第三种调用形态（否则 `run-local-dns.mts:68-69` 与 `run-exclusion-generation.mts:4501-4512` 的调用计数钉会红）。

**4) 降级、退役与回退（H4：整体回 v4-only，无部分回退）**

- `create` 被拒（`VPN_CREATE_REJECTED`，`:3444`）／地址未落地／v6 路由未进表／该代族状态不可确认 ⇒ **去掉全部 v6 字段整体重建 v4-only**，日志 `VPN_CREATE_V6_REJECTED_FALLBACK|reason=<code>|had_v6=1`；**不保留 v6 地址、不保留部分 v6 路由**。
- **该回退独立于例行重建预算**（`RECREATE_MAX`/冷却，`connector.rs:148/:154`）：预算只限制"例行重建"，不得让"必须回退"被拒。
- **边界状态**：①**首次 `create` 就被拒**（无任何已生效代）⇒ 不进 v6 状态机，直接 v4-only 首建；②**`destroy` 未确认** ⇒ 系统状态未知，**禁止再次 `create`**（不叠 VPN），上报并停测。
- **v4 重建也可能失败**：失败即打 `VPN_CREATE_V4_FALLBACK_FAILED|reason=<code>` 并**停测**（不进入"VPN 半活 + v6 被吞"状态）。
- **代号与回执纪律（全文唯一时序）**：**代号在发起平台提交时分配**；只有**与当前代号匹配**的成功回执才把该代置为 `applied`；重复回执幂等，**迟到/不匹配回执一律丢弃，不得把已退役代重新拉活**；回退到 v4-only 也分配新代号（使在途回执失效）。
- **平台拒绝后本次连接内不再自动重试双栈**：只有用户重新显式开开关（或新连接建立）才允许再试；不得在后台循环重试。
- **实现事实（v3.2 同步）**：①**recreate 腿**被拒 ⇒ **同腿剥 v6、以 v4-only 重提一次**，ACK kind 记 `v6-fallback`（Rust 侧：该回退**豁免重建预算**，`applied` 记 v4-only）；②**平台拒绝后 core 立即把 `desired` 压成 v4-only**（`v6_suppressed`，与 no-retry **同寿命**、新连接重置），以免 auto 循环反复重建（`connector.rs:4554/:4671/:4686`）；③**`applied_cfg` 的地址/MTU 半部在 ACK 时取自"当前 desired"**（ACK 文档只带路由）——登记为**残余**：ACK 与 desired 之间若恰有并发变更，`applied` 会短暂"看起来已生效"，由下一次比较纠正；④壳层 `withoutV6Config` / `withoutV6NetworkConfig`（`NetBirdVpnConfig.ets:1205` / `:1163`）是 **v4-only 视图**，回退与旧壳兼容都走它们。
- **自检处置（Q7）**：保留 T1 原字节断言并**新增双栈样例**；A1 只覆盖其 IPv4 夹具（不主张"任何地方都没有 family=2"）；A5 是源码子串，旧推断可继续成立。

### 3.6 能力位与 `disable_ipv6`（最后做）

| 改动点 | 目标形态 |
|---|---|
| `PeerMeta`（`grpc.rs:266`） | 字段类型是**共享开关 `Ipv6CapabilitySwitch`**（`Arc<AtomicBool>`，`:276`；`Default` 为关闭，`:278`）——Login/Sync/Extend 三处 meta 看到同一状态，不是三份拷贝 |
| `build_peer_system_meta`（`grpc.rs` 同名函数） | 当开关为"允许"时才 `capabilities: vec![proto::PeerCapability::IPv6Overlay as i32]`（=2）；`syncMessageVersion` **继续留 0**（不宣告 `ComponentNetworkMap`，`sync.rs:52-58`）。**S4 之前本函数逐字节不变（H1）** |
| 调用点共用 | `grpc.rs:736`（Login）、`:765`（Sync 首帧，经 `build_peer_system_meta_with_proofs:970`）、`:880`（Extend）——三处生产调用点共用同一构造函数（`with_proofs` 在 `:974` 内部复用），**只需改一处** |
| `config.rs` flag | 照 `peer_auth_enabled` 三段式（声明 `:258` → match 分支 `:367-372` → 组装默认值 `:386`）；JSON 键 `disable_ipv6`；**默认值统一为 `true`（省略即关闭）**。补模块文档 shape（`:16-31`）与手写 `Debug` 白名单（`:140-160`） |
| 运行时切换（实现） | `connectorSetDisableIpv6(arg)`：**`arg` 就是 `disable_ipv6` 的值**（`true` = 关）。**关**：撤宣告 + `retire(user-disabled)` + 快照压 v4-only + `required` 抬一次；**开**：活连接上返回 `{ok:true, reconnect_required:true}`、**不在活连接上自动 begin**（壳层提示「重连后生效」，不替用户断线）；非活连接直接生效（`NetBirdConnector.ets:2100`） |
| UI 开关 | 设置页「**IPv6（实验性）**」开关，**默认关**、持久化到 `netbird-ipv6-overlay.json`（`NetBirdIpv6Store.ets:39`）；运行时切换经 **500 ms mailbox** 请求到 VPE，由它调 `connectorSetDisableIpv6` |
| DNS（T0 更正） | **修改点不是"让 IPv4 resolver 接受 v6 串"**：本地 resolver 从 `peer.address`（v4 字符串）推导（`connector.rs:2363`），`address_v6` 是**独立字段**，正常路径不会把 v6 串喂给 `runtime_ip_from_cidr`（`dns_resolver.rs:476`）。只需：①确认 v4 来源在 v6 存在时**仍然有效且优先**；②`is_dns_packet`（`dns_runtime.rs:95`）保持 v4-only，v6 DNS 包不消费、按 §3.3 分账；③验证 AAAA **端到端**应答 |
| AAAA | 本地 zone 已支持（`dns_resolver.rs:373`、`:432-433`；`network_map.rs:567` 有 type 28 夹具）；端到端验证放 §4 S4 |

### 3.6.1 S4 启用方式（小范围、显式、可回退）

1. **发布构建默认关**：`disable_ipv6` **省略即 `true`**（能力位不宣告），S0–S3 与正式包一致（与 §3.6 表统一）。
2. **指定设备 + 指定 peer 显式试开**：只在一台测试设备、用配置显式打开；管理端只对**该 peer** 生效（不批量改账号）。
3. **区分"从未试开"与"试开后退役"**：`never_enabled`（从未下发能力/从未建过 v6 代）与 `retired`（曾生效、现已失效/关闭）是**两个不同状态**——前者其余关态行为不变，但入向 v6 同样**拒收**并计 `v6_never_enabled_drops`（对齐上游 NetBird #8454 / 提交 0569cf14：无 IPv6 overlay 地址时不接收入向 IPv6）；后者必须走退役清理（**入向拒收** + `v6_stale_generation_drops`、壳层拆除、WG 清表）。**代号在退役时作废**；此后到达的该代回执一律丢弃，不得拉活。
4. **区分三态**（对应 §3.3 第 0 条）：`地址下发`（`candidate_v6` 出现，壳层据此构造并**首次提交**）／`双栈生效`（`applied_cfg` 经**同代**确认）／`peer 路由就绪`（选中出口/网段承载 v6）。
5. **完整回退步骤（按序）**：①**先撤宣告**（`disable_ipv6=true` 并在**发起新 Sync 之前**生效）→ ②撤系统 v6 地址、v6 路由、v6 规则（`destroy` 该代连接由平台清理，必要时逐项核对）→ ③清 WG 双族表里的 v6 状态（`allowed_ips_v6`/`base_allowed_ips_v6` 清空、**该代代号作废**）→ ④以**新 Sync** 验证本端无 v6 下发（`address_v6` 空、无 `-v6` 行）且相关远端视图收敛 → ⑤确认 IPv4 连通（`ping` + 业务路径）。**回退本身也分配新代号**，使在途回执失效。
6. **同网段内地址变化**（`fd2a:…::2 → ::3`）也必须触发重配（§3.5 第 3 条），不得因"前缀没变"而跳过。
7. **互通矩阵**：先做**同账号、IPv6 启用组内两个获准 peer 的双向业务**（`ping -6` 双向 + 一个真实业务端口）；再依次补：真实子网目标（非 overlay 地址的 v6 子网）、受控 `::/0`（接管默认路由）、关开关、服务端撤回。`ping -6` 只覆盖命中目标，**不构成"无泄漏"或跨账号互通证据**。

### 3.7 平台探针（S3 的**独立非门上机诊断**）

- **证据属性（Q10）**：这是**独立非门上机诊断**，不是门证据、不签发 AUTH、不产生 verdict；其结果只能用于"能不能做双栈"的工程判断。
- **前置**：隔离设备、无冲突地址、一次性开关（`v6_overlay_probe`，票据键，**默认 false**；照 `endpoint_exclusions_enabled` 三处范式：成员 `NetBirdVpnExtensionAbility.ets:1299`、键常量 `:423`、读票据+默认复位 `:4494`）。
- **五个时间点各采一次**（缺一即本轮作废）：①断开态（无 VPN）②已连 IPv4、探针关（**对照组**）③探针态（v6 配置生效）④拆除后（destroy 且系统清理后）⑤恢复 IPv4 原配置后。
- **对照比较"新增"项**：对照组允许出现**固件固有**的链路本地状态（`fe80::` 等），判据是比较 `ip -6 addr/route/rule` 的**新增**地址、路由、规则，而不是要求"完全没有 v6"。
- **首轮只加两样**：保留现有 IPv4 地址/路由与 **`isIPv4Accepted` 的省略形态**，只增加 `isIPv6Accepted: true` 与 v6 配置（一条内网路由，**不加 `::/0`**）；同时**另验 IPv4 连通**（证明加 v6 没打坏 v4）。
- **证明显式安装**：用**独立可辨认的测试路由**（非 `/64` connected 路由）或"地址/路由分步对照"（先只加地址、再加路由），因为**同 `/64` 的 connected 路由可能由接口地址自动生成**，不能凭同一行就认定显式路由装成功。
- **判读只认实读**：`ip -6 addr show dev vpn-tun`、`ip -6 route show table all`、`ip -6 rule`、`ip -6 route show default`；`/proc/net/if_inet6`、`/proc/net/ipv6_route` 只能作**部分**证据，**不能替代策略规则核验**；`create` 成功不算通过。
- **清理顺序（失败或结束都照此）**：关探针 → 停用该代 IPv6 → **先释放 core TUN dup** → 再销毁该代连接 → 等系统清理 → 复核探针地址/路由/规则**无残留** → 以原配置重建并验证 IPv4。**无法核清或恢复失败 ⇒ 报告明确失败并停测**。
- **生产自动回退的观测信号**必须**另列**（实现取用：`create` 回执码、`VPN_CONFIG_APPLIED` 计数、**§3.7.1 自检结果** `V6_ROUTE_SELFCHECK|…|result=`、core 侧 `v6_no_route_count` 与 v6 入向计数）；**设备外部实读用于独立验收**，不能当作自动回退的输入。
- **"当代配置已装齐"的可靠确认来源（v2 Q6 的决定性项）**：应用能可靠拿到的 ①`create` 回执（fd / `accepted`）②`VPN_CONFIG_APPLIED` 的地址/interface/MTU 计数 ③core 侧入向计数——**这三者都不能证明"该代必需的 v6 地址/路由/规则已装齐"**（平台可以接受配置却不落 v6）。**该缺口已由 §3.7.1 的「应用内 v6 捕获自检」补上**（取代本文原设想的"壳层把系统实读回传 core"通道；原文保留作历史方案）。

#### 探针结果（2026-12-03/04，三轮；来源 [`REPORT.md`](artifacts/ipv6-probe-20261203/probe/REPORT.md)）

| 项 | 结果 | 证据 |
|---|---|---|
| 混合 VpnConfig 被接受 | **PASS**：`VPN_CREATE_RESOLVED\|accepted`，**无拒绝、无回退** | 第二轮 T2b |
| `fdff::1/64` 落到 vpn-tun | **PASS**：`/proc/net/ipv6_route` 出现 connected `/64` 与本地 `/128`（设备无 `ip`，用 `/proc` + `ifconfig` 兜底） | A5 |
| v6 默认路由未接管 | **PASS（观察层面）**：`::/0` 恒 12 条、全指物理口 | A5 |
| IPv4 无损 | **PASS**：`100.108.142.138`、MTU 1280、peers 10 | A5 |
| 拆除零残留 / T4=T1 | **PASS**：T3=T0；T4 与 T1 配置层面一致（仅随机 fe80 与计数） | A5/C5 |
| **显式路由 `fdff:ffff::/64`** | **未证（无法判定）**：设备无 `ip`、`/proc` 只见主表；第三轮 `ping6` 判别器**在本机不成立**（shell 发出的流量根本不进 vpn-tun，连已知存在的 v4/v6 connected 路由都测不出 TX 增量；`ping6 -I` 被 `getifaddrs: Permission denied` 拒绝） | C3/C4 |
| 操作事实 1 | release 包的 `aa start --ps n2h_arm_options` **不落票据**：`EntryAbility` 的 DEBUG 门把写入与删除都关了；**有效通道是 `hdc file send -b`** | §1/§A1 |
| 操作事实 2 | `V6_PROBE\|config` 是 **info 级**、设备抓不到；判读用 **W 级 `VPN_ENDPOINT_EXCLUSIONS_DISABLED` + 内核实读**替代 | A1/A5 |

**结论边界**：本轮只证明"**平台接受混合 v6 配置并把 /64 地址装到接口**"与"v6 默认路由未被接管、IPv4 无损、可干净拆除"；**显式 v6 路由是否入表仍未闭合**（需带 `ip` 的镜像或应用 uid 产生流量，均未获授权）。

#### 3.7.1 应用内 v6 捕获自检 = 生产试开的"当代确认"来源（S4-b 实现）

- **目的**：取代"壳层把 `ip -6 …` 实读回传 core"这一不可得的通道，用**应用自己能做的流量**证明"该代 v6 路由已被数据面接管"。
- **机制**（`NetBirdV6SelfCheck.ets`）：`receipt(gen,true)` 后，壳层以**应用身份**（UDP，`bind ::`、**不带 netId**、**不 protect**）向**每条已声明 v6 overlay 路由**内一个**不可路由地址**发包——`::/0` ⇒ `2001:db8::dead:beef`；`/64`（及 ≤ /96）⇒ `<前缀>::dead:beef`（与 peer/本机地址冲突则递增）；其它前缀同法取 `<network>::dead:beef`。载荷固定 `nbv6probe`。
- **回读**：core 在 `send_v6_from_tun`（`wg_device.rs:3041`）的无路由分支记录 `v6_no_route_last_dst`/`v6_no_route_count`（**每代清零、仅 Active 可见**）；壳层轮询 **≤2 s / 200 ms**，经 `connectorV6NoRoute()` → `{dst,count}`（同时是 `connector_status().wg` 的尾键）比对目的地址。
- **结果三态**：全部捕获 ⇒ `V6_ROUTE_SELFCHECK|gen=…|routes=…|captured=…|result=pass`；任一 miss ⇒ `result=fail|miss=<prefix>`；socket/bind/导出不可用 ⇒ `result=unavailable|reason=<…>`。
- **与 H4 的关系（关键）**：**miss 与 unavailable 同为「该代族状态不可确认」⇒ 走同一条 H4 路径**：`reportV6Receipt(gen,false)` → `VPN_CREATE_V6_REJECTED_FALLBACK|reason=v6-route-not-captured|had_v6=1` → latch → `performControlledRecreate(reason,'v6-fallback')`。不因"自检工具不可用"就放行。
- **已知边界**：该自检证明"**core 侧看到 v6 目的帧并判无路由**"，**不证明**平台路由表里确有该前缀（shell 流量不经 tun 的路径限制仍成立）；它是"可用性闸门"，不是"路由表证据"。

#### 3.7.2 真机试开结论（2026-12-04，7 轮）与根因

> 证据：[`artifacts/ipv6-trial-20261204/evidence/`](artifacts/ipv6-trial-20261204/evidence/)（REPORT.md、r2–r7 的 hilog/PL/内核采样、r5–r7 的 netmgr 行、r7 的 e2e 与 HTTP 截图）。

| 轮 | signed sha256（前 8） | 本轮变化 | 结果 |
|---|---|---|---|
| r1 | `1a1e548a` | ArkTS UDP 自检（§3.7.1 原形） | **fail**：`V6_ROUTE_SELFCHECK|captured=0`；按 H4 立即回退 v4 |
| r2 | `3eff158f` | 自检等待 forwarding 就绪（修 `no-v6-dataplane` 时序 bug） | 仍 fail：UDP 探针未被 core 捕获 |
| r3 | `d025d95a` | 改**原生 UDP 探测** | 探测仍未捕获；但**MLD 地址证据**成功：`v6-addr-seen\|src=mld\|own=fd2a:…` |
| r4 | `76baf72f` | **判定改为「地址证据 + netmanager 回读」** | **pass**：`/proc` 见 `fd2a…/64` + 本地 `/128`；**代际保持** |
| r5 | `3094c76b` | netmanager 无条件回读诊断 | **登记确认**：`V6_NETMGR_PROPS\|v6routes=[{dst fd2a:…::/64}]`、`V6_NETMGR_V6\|own_addr=present\|v6routes=1` |
| r6 | `1a191690` | v6 overlay 路由改 **on-link**（`hasGateway:false` + `::`） | **无效**：地址与 netmgr 同上，应用 v6 流量仍不入 VPN |
| **r7** | **`60e13d14`** | **网关修法**：overlay v6 路由 gateway = `v6OverlayGatewayOf(config)`（本机 `/64` 内**非本机**地址，`::1`；本机即为 `::1` 时用 `::2`），v6 模式显式 `isIPv4Accepted:true` | **打通**：应用 v6 进 TUN、入向 v6 到内核、**HTTP over v6 成功** |

**根因（修正 r1–r6 的解读）**

r1–r6 不是"平台不支持 v6"，而是**我们提交的 v6 路由网关取值不被 netmanager/内核接受**：

- netmanager 的 VPN 路径**忽略 `hasGateway`**，把 `gateway.address` **无条件**当作下一跳写进 VPN 路由表（table 98）；
- 内核 `fib6_nh_init` **拒绝"本机地址"与 `::` 作为网关**（`hasGateway:false` 的 on-link 形态因此也失败——它实际仍是把 `::` 当下一跳）；
- netd 的 netlink 写入**不读 ACK**，失败是**静默**的（没有错误日志、`create` 仍然 `accepted`）。

因此 r1–r6 的"应用 v6 流量不入 VPN"是**网关无效 ⇒ 路由没进 VPN 表**的**表现**，不是平台缺能力。r7 把 gateway 改成**隧道 `/64` 内一个非本机地址**（in-prefix 伪网关）后，路由被内核接受，端到端打通。

**保留的三组对照（根因证据）**

- ①浏览器 → overlay v6：r1–r6 **零帧**（`r4-browser-v6-capture.txt` 为空），core `dropped_no_route`/`v6_no_route_count` **不增**（= 包根本没进 TUN）；**r7 后**：`no-route|dst=fd2a:…::dead:beef` ×30、`dropped_no_route` **0→30**（= 包已进 TUN）。
- ②浏览器 → **v4** overlay：一直正常进 TUN。
- ③浏览器 → **全局 v6**：一直走物理网（对端抓到 SYN），不经 VPN。
- **on-link（r6）同样无效**：`hasGateway:false` + `::` 仍被当下一跳，内核拒绝 ⇒ 证明"形态"不是解法，**网关取值**才是。

**平台发现（保留 + 修正）**

- **(a) 链路各层都正常**：能力位宣告、地址下发、netmanager 登记（`getConnectionProperties` 的 `v6routes` 有 `/64`）、**r7 起**内核主表出现 VPN 的 v6 路由且应用流量进入 TUN。
- **(b) r1–r6 的静默失败**：`create` 返回 `accepted`、地址与 netmgr 登记都在，**但路由没进 VPN 表**；netd 不读 ACK ⇒ 无任何错误暴露。**r7 修法后该现象消失**。
- **(c) 平台日志**：`No same IPv6 address found and route not removed, remove IPv6 route by family`（`netmanager/NetConnManager`）。该句在纯 v4 会话同样出现，属噪声，**不是**根因证据；保留原文以便对照。
- **(d) r7 的端到端证据**：①应用 v6 进 TUN（上面的 0→30）；②**入向 v6 到内核**：blkserver 的 ping 使 `Icmp6InEchos` 持续增长、`rx_bytes_to_tun>0`；③**HTTP over v6 成功**：手机浏览器打开 nbedge `fd2a:85e7:f05b:9218:88d9:43d3:d9c2:d907:8080` 的 `python http.server` 目录列表（截图 [`r7-http-over-v6.jpeg`](artifacts/ipv6-trial-20261204/evidence/r7-http-over-v6.jpeg)）；④v4 全程正常。
- **(e) 平台残余（r7 未解决）**：**内核自发的 ICMPv6 echo reply 不进 TUN**——TUN 的 TX 计数不变，而内核 `OutEchoReplies` 增长 ⇒ **对端 ping 手机没有回应**；应用产生的 TCP/UDP 正常。这是"内核协议栈自己回包不走 VPN 表"的问题，与应用数据面无关，登记为**残余**并放入华为工单。
- **(f) 自检确认来源**：**内核 MLDv2/DAD 地址证据 + netmanager 回读**（仅显式路由时参与判定）仍有效；**UDP 捕获类方法不可用**（应用侧流量在 r1–r6 不进 TUN）——r7 起 UDP 捕获**会**成功，但自检仍以地址证据为主判据、UDP 捕获为附加佐证（避免把"路由没进表"误判成"平台不支持"）。

**结论（修正）**：**r7 起 v6 overlay 在本设备上可用**（overlay 内 TCP/UDP、HTTP、入向 v6 均验证）；r1–r6 的失败是**网关语义**问题，已由 in-prefix 伪网关修复。**已知残余**：内核自发 ICMPv6 回包（如 ping 应答）不走 VPN，故"对端 ping 手机"不可用，不代表数据面不可用。**产品侧**：能力位仍保持默认关，待用户显式开启；开关语义与回退纪律不变。

#### 3.7.3 官方做法对照与平台机制（r7 根因）

**官方客户端怎么加 v6 地址与路由**

| 平台 | 地址 | 路由 | 族开关 |
|---|---|---|---|
| Android（`netbirdio/android-client`，`tool/.../IFace.java`） | `addAddress(v6 /128)` | `addRoute` **on-link、无网关** | `allowFamily(AF_INET6)` |
| iOS（`ios-client`） | `NEIPv6Settings`（账号 `/64`） | `NEIPv6Route` **无网关** | 由 NEIPv6Settings 表达 |
| HarmonyOS（本仓） | `LinkAddress{family:2}` + `isIPv6Accepted` | `RouteInfo` 必填 `gateway`/`hasGateway`（**没有"无网关"形态**） | `isIPv6Accepted` + 显式 `isIPv4Accepted` |

**OpenHarmony 源码定位（OpenHarmony-7.0-Release）**

- `communication_netmanager_base` / `services/netconnmanager/src/network.cpp::UpdateNewRoutes`：**VPN 路径忽略 `hasGateway`**，**无条件**把 `gateway.address` 作为下一跳下发（因此"on-link + `::`"实际仍是"以 `::` 为下一跳"）。
- netd `netlink_socket.cpp`：**不读 netlink ACK** ⇒ 内核拒绝时**静默失败**，`create` 仍返回成功。
- 内核 `fib6_nh_init`：**拒绝"本机地址"与 `::` 作为 IPv6 网关** ⇒ 我们 r1–r6 用的"本机隧道地址"和"`::`"两种取值都会被拒。
- `ParseAddrRouteParams`：`isAcceptIPv4_` 会被**最后一个地址的族标志覆盖** ⇒ 只设 `isIPv6Accepted` 时 IPv4 标志可能落到 false，必须**显式** `isIPv4Accepted: true`。

**修法（r7，`NetBirdVpnConfig.ets`）**

- v6 overlay 路由的 `gateway` = `v6OverlayGatewayOf(config)`：**隧道 `/64` 内一个非本机地址**——取 `<network>::1`；若本机地址恰为 `::1` 则用 `::2`（`/127` 以上无法构造时返回空，走 v4-only）。`family: 2`、`hasGateway: true`。
- v6 模式**显式** `isIPv4Accepted: true`（`NetBirdVpnConfig.ets:1288`），避免被 `ParseAddrRouteParams` 覆盖成"仅 v6"。
- `V6_OVERLAY_ROUTE_ON_LINK` 现值 **`false`**（`NetBirdVpnConfig.ets:946`）：on-link 形态**不可用**，仅保留为记录性开关。

**残余（r7 仍未解决，登记为平台行为）**

1. **内核自发回包不走 VPN 表**：对端 ping 手机时，内核 `OutEchoReplies` 增长而 TUN TX 不变 ⇒ 对端收不到 echo reply；应用层 TCP/UDP 正常。
2. **`hasGateway:false` 无法表达真正的 on-link**：平台忽略该标志，`RouteInfo` 又强制要求网关字段 ⇒ HarmonyOS 上不存在"无网关 v6 路由"的表达方式，只能用 in-prefix 伪网关**近似**。
3. 上述两点已写入华为工单素材（[`ipv6-harmonyos-vpn-ipv6-routing-issue-20261204.md`](ipv6-harmonyos-vpn-ipv6-routing-issue-20261204.md)）。

---

## §4 分阶段与验收

> 每阶段以**既有 IPv4 输入 + 能力关态的反例**验证快照、路由选择、日志与平台提交；不能自证中性的阶段不得与前一阶段合并发布。**S0 独立验收**（D4：先核实双族模型与关态输出，再投入 S1）。

### S0 —— 数据模型双族（内部模型，独立验收）

- **范围（已收窄）**：`config::Route` 双族（§3.1）；`network_map.rs` 双族解析与 `own_v6`（§3.2）；`route_audit`/`route_network_string`/`route_peer_line` 双族渲染；**下游 wg_device 边界对 v6 条目容忍**。**不含壳层快照尾字段**（移到 S3）——S0 的输出契约一字不变。
- **边界容忍（关键）**：`WgDeviceApplier::apply_peers`（`wg_device.rs:3911`）与 `apply_managed_routes`（`:3932`）在 v6 条目进入 WG 前**按族过滤**，**只对过滤条目计数** `v6_unroutable_drops` 并打 `N6_WG_DEVICE|v6-unroutable|peer=<…>|count=<…>`；**不 Err、不 panic**，且必须**保留有效的 IPv4 peer 与 IPv4 托管路由**（否则一条 v6 会让 `set_peers` 整批失败，见 §2.2/C3）。**两个入口都要过滤**：WG applier 与独立壳层入口（`connector.rs:3981` 的 `WgPeerEntry` 构建、`effective_routes` 的消费方）。
- **改动文件**：`client/core/src/config.rs`、`network_map.rs`、`route_audit.rs`、`connector.rs`（仅渲染）、`wg_device.rs`（仅边界过滤+计数）、`tests/*`。
- **测试处置（只含 S0 面，已剔除 S1/S3 项）**：按 §2.4「迁移」类改 `bad_route_networks_are_skipped_and_reported` 与 `config.rs` 的 v6 CIDR 接受；**`rejects_bad_cidr` 与 `shell_address_strips…` 不在 S0 改**（本地配置仍走 v4 严格路径、壳层地址属 S3）；**`switching_the_active_exit…` 的 IPv4 单缺省路由精确断言保留**。按「扩展」类补全图 v6、两族掩码、allowed-IP 正反例、双族渲染（`route_audit`）。v6 DNS 分账（S1）、壳层地址/路由（S3）**不属 S0**。
- **验收（S0 独立验收 = 五项，不含任何平台/真机项）**：`cd client/core && cargo test --offline --locked -p netbird_core` 全绿，并逐项核对：
  1. **纯 v4 图逐字节比对**：快照 / `route_audit` v4 行 / 日志与 HEAD 逐字节相等；
  2. **混合图（同 serial）IPv4 投影一致**：双族图（含一对缺省路由、v6 子网、在线+离线 peer、`own_v6`）与纯 v4 图在 **IPv4 投影**上一致——IPv4 peer/路由仍注册、**初始化与重选后的公开 JSON 与 IPv4 选择一致**、无 apply 错误；
  3. **两个内部过滤点精确计数**：WG applier 与独立壳层入口各计一次、不重复计，`v6_unroutable_drops` 只进诊断；
  4. **三处 JSON 尾断言原样**（`:15885`/`:15971`/`:16226`）；
  5. **无新增 v6 键、v4 无 `family`**：公开 JSON 逐字节不变（双族**原图**审计行可如实含 v6，差异仅限登记过的原图审计与过滤诊断）。
  验收通过后按 **D4** 确认，再进入 S1。**真回退与平台网关映射验证属 S3 的平台用例，不在 S0**（§4 S3）。
- **验收边界（S0-b）**：管理图入口才双族化；**本地配置仍走 `parse_cidr_v4`**，不得改变 `rejects_bad_cidr`/`shell_address_strips…` 的既有断言；v4 裸地址仍按 `/32` 兼容、错误串逐字保留（含畸形 v4 分支现有「IPv6 routes not supported yet」）；垃圾 peer allowed-IP 仍报错、坏 managed route 仍进 `skipped_routes`（在线与离线 peer 都覆盖）。测试覆盖 `/0`、非字节对齐前缀、`/128`、`/129`、坏前缀、mapped 输入；文本 mapped 不得转入 IPv4 应用。**`own_v6` 的撤回**：新全量图撤回 v6 时 `own_v6`/`own_v6_cidr` 同批置 `None`，不留旧值（用例必测）。
- **行为中性性**：能力位未开 ⇒ 无 v6 输入 ⇒ v6 路径不可达；v4 解析、渲染、路由选择、持久化 JSON 逐字节不变。

### S1 —— 数据面 v6 转发

- **范围**：§3.3 全部（`desired_cfg`/`applied_cfg` 分离、三态与代际、双表、`ipv6_dst`/`v6_forward_verdict`、`route_v6`、`mask_v6`/`prefix_match_v6`、pass 3、族相关上限、入向按已应用 TUN 代把关、五个新计数器、v6 渲染、空帧安全读取）；`set_own_v6`/代际注入通路。
- **改动文件**：`wg_device.rs`、`connector.rs`（候选/代际 → device）、`tests/wg_e2e.rs`、`tests/n2h_device_tee.rs`。
- **关态核对项（必做，仅限"从未启用"）**：①丢包分账——**"从未启用"时按旧规则同输入同增量**（不是"零增量"：v6 出向帧与空帧仍按今日落在 `short_frame_drops`；除 ② 的 `v6_never_enabled_drops` 外其余新计数器不增）；②入向——**"从未启用"时 v6 明文不写 TUN** 并计 `v6_never_enabled_drops`（对齐上游 NetBird #8454 / 提交 0569cf14；关态没有 IPv6 overlay 地址，不会误伤合法入向 v6 流量）；③**退役代走拒收**：曾启用、现已失效的代，其 v6 明文**不写 TUN**并计 `v6_stale_generation_drops`（**不再有"未启用时照旧写入"的宽泛表述**）；④状态 JSON 与日志——`wg_stats`/`wg_peers` 的 v4 文本逐字节不变。
- **测试处置**：`allowed_ips_longest_prefix_routes_and_unmatched_drops` 改为 v6 帧分账（20B 仍短帧）；新增 v6 LPM（`/0`、`/64`、`/128`、同长保序）、排除集合（`fe80::/10`、`ff00::/8`、`::`、`::1`、v4-mapped、`fec0::/10`）、**空帧不 panic**、失效代际入向丢弃用例；**不动** N2 判据组。
- **验收**：`cargo test -p netbird_core` 全绿。
- **行为中性性**：**从未启用**时 `send_from_tun` 的 v6 分支不进入、入向 v6 拒收（计 `v6_never_enabled_drops`，上游 NetBird #8454 / 提交 0569cf14），v6 帧照旧落 `short_frame_drops`；**退役代**入向拒收（计 `v6_stale_generation_drops`）；`parse_ipv4_frame` 与 tee 零改动（H2）。
- **注意**：S1 的真实 v6 行为无法用真实管理数据触发（H1 ⇒ 无 `address_v6`），只能用合成 `NetworkMap` 夹具——见 §7 C1。

### S2 —— 路由选择 `-v6` 配对

- **范围**：§3.4 全部（`is_exit_route` 双族、配对成立条件、孤儿/命名冲突、`mirror_v6_exit_pairs`、互斥单位、仲裁后一致性校验、`select_routes_exclusive` 展开、`logical_networks` 合并、`route_audit`、UI 文案）。
- **改动文件**：`route_selector.rs`、`route_audit.rs`、`connector.rs`（`effective_routes` 顺序）、`docs/route-selection.md`。
- **关态核对项（必做）**：①**无配对图**时持久化 JSON 与今日**精确等价**（`to_json` 逐字节）；②**孤儿伙伴**不激活 v6 默认路由；③**默认未显式选择**时行为不变（不因镜像产生隐式选择）；④合法以 `-v6` 结尾的原 NetID 不被误配。
- **测试处置**：exit 夹具加 `v6_exit()` 与 6 个 v4-only 用例的迁移；新增：base 选中/取消 ⇒ 伙伴镜像、base 无显式状态 ⇒ **清除**伙伴过期状态、`deselect_all` ⇒ 两者皆关、`::/0` 与 `0.0.0.0/0` 同进同出、孤儿/命名冲突、仲裁后两族一致。
- **验收**：`cargo test -p netbird_core route_selector` 全绿。
- **注意**：S2 的配对逻辑**没有真实输入**（`::/0` 只在接收方宣告能力后由服务端合成）——夹具级验收，真实行为留 S4（§7 C2）。

### S3 —— 壳层双栈 + 平台探针（**独立非门上机诊断**）

- **范围**：§3.5（快照尾字段**按 `desired_cfg` 输出**、ArkTS 5+2 处 + 桥接、v6 排除/overlay 分别映射、重建按规范化配置比较、整体回退）、§3.7（探针五时间点与清理顺序）。**探针是独立非门上机诊断**：不是门证据、不签发 AUTH、不产生 verdict。
- **从 S0 移入 S3 的平台用例**：①**真回退**（v6 失败后整体回 v4-only、含 v4 重建失败与 destroy 未确认的处置）；②**平台网关映射验证**（overlay 路由 gateway `family: 2`、排除路由沿用原网关）；③**旧 IPv6 排除共存**（既有 `isExcludedRoute` 在双栈图里保持原形态）；④**同代回退后同图仍可用**。这些都需要平台/壳层参与，S0 不验。
- **改动文件**：`connector.rs`、`NetBirdVpnConfig.ets`、**`NetBirdConnector.ets`（`CoreRouteEntry`/`CoreNetworkConfig` 桥接）**、`NetBirdN2Evidence.ets`、`NetBirdRouteValidation.ets`（显式 family 输出）、`NetBirdVpnExtensionAbility.ets`（探针开关与回退）、`client/entry/selfcheck/*`。
- **自检处置（Q7）**：**保留 T1 原字节断言并新增双栈样例**（不是把 T1 改成"包含 v6"）；A1 只覆盖其 IPv4 夹具（不主张"任何地方都没有 family=2"）；A5 是源码子串，旧推断可继续成立。另核 `run-local-dns.mts:68-69`（initial/recreate 共享 merger+mapper 的调用形态）与 `run-exclusion-generation.mts:4501-4512`（两处无条件调用点、`buildPlatformVpnConfig` 调用计数=3）——**回退路径不得新增第三种调用形态**，否则这两处必红，须同批登记为规则变更。`run-n2-evidence.mts:98` 不动（探针默认关）。
- **验收**：逐个 `node client/entry/selfcheck/run-*.mts` 全绿；`DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh` 通过（既有流程）；随后按 §3.7 上机（用户执行，见 D3）。
- **行为中性性**：探针默认 false、模板无 v6 ⇒ 生产 `VpnConfig` 字节不变、`addresses` 仍一条、无 `isIPv6Accepted` 键、core 快照无三个 v6 键。

### S4 —— 能力位（最后）+ 启用与回退 + E4 IPv6 核验登记

- **范围**：§3.6（`disable_ipv6` 省略即关、`build_peer_system_meta` 宣告能力、DNS 三件事）、§3.6.1 的启用/回退/互通矩阵。**N2 相关：默认不改**（§6）。
- **OB-08 / OB-09 的分工（Q10）**：**OB-08 只由"实际冻结配置声明 IPv6 的那个门"触发**——任何探针（含 S3）都**不是**触发事件；本设计的 S4 只有在**其冻结配置真的声明 v6** 时才承担 E4 三项核验。**OB-09 由 N6 登记**（非门控观察项），本设计不代为落盘。
- **改动文件**：`grpc.rs`、`config.rs`、`connector.rs`（可选壳层入口）、UI；文档 `native-nx-governance.md`（只追加）、`open-obligations-ledger.md`（只追加）。`n2-log-formats-20260928.md` **只在用户批准同轮取证时**才改（§6）。
- **验收**：`cargo test -p netbird_core` 全绿；构建通过；selfcheck 全绿；**按 §3.6.1 的矩阵**做真机互通（先同账号双 peer 双向业务，再补真实子网目标、受控 `::/0`、关开关、服务端撤回）。**生产自动试开在 §3.7 的"实读回传"通道落地前保持禁用。**
- **行为中性性**：不适用——本阶段就是行为变更点；但 H4 的无部分回退与 §3.6.1 的回退步骤必须全程可用。

### 4.1 阶段闸门（不合并的边界）

- S0/S1/S2 的验收**全部是离线**（`cargo test` + selfcheck），不碰设备；S3 起才需要真机探针；S4 才允许对外宣告能力。
- 任一阶段的 **v4 输出与关态基线不一致** ⇒ 该阶段失败。S3 的自检处置只允许两类：**保留原断言**、**新增双栈样例**；若确需改旧断言（如 `run-local-dns.mts:68-69` 的调用形态计数），必须先登记为「规则变更」并说明原因，不得写成"修绿"。

### 4.2 实现与验收记录（2026-12-03/04，实现同步）

| 阶段 | core 测试数 | 关键验收 | 结果 |
|---|---|---|---|
| S0 | **1339** | 纯 v4 逐字节、同 serial 混合图 IPv4 投影、两个过滤点精确计数、三处尾断言、无 v6 键/v4 family | 通过（D4 独立验收） |
| S1 | **1370** | 双表/LPM/排除集合/空帧/退役代拒收；`OP_TUN_V6=6` 修正 | 通过 |
| S2 | **1381** | 配对/孤儿/命名冲突/HA 伙伴组；无配对图 JSON 精确等价 | 通过 |
| S3 | **1404** | 壳层双栈（按 `desired_cfg` 输出、`v6_gen` 尾键、`withoutV6*` 视图）；selfcheck **58** 个全绿（新增 `run-v6-overlay.mts`、`run-v6-selfcheck.mts`）；`CompileArkTS` **3 条类型错误修复后 BUILD SUCCESSFUL**；签名走既有 launcher 流程 | 通过 |
| S4 | **1409** | `Ipv6CapabilitySwitch` 共享开关、`connectorSetDisableIpv6` 语义、UI 开关 + 持久化 + mailbox、§3.7.1 自检 | 通过（能力位仍默认关） |
| S4-r1 `1a1e548a` | — | ArkTS UDP 自检首次真机 | fail → 回退 v4（见 §3.7.2） |
| S4-r2 `3eff158f` | — | 修 `no-v6-dataplane` 时序 | fail（探针未捕获） |
| S4-r3 `d025d95a` | — | 原生 UDP 探测 | 探测未捕获；MLD 地址证据成功 |
| S4-r4 `76baf72f` | — | 判定改「地址证据 + netmgr 回读」 | **pass**、代际保持 |
| S4-r5 `3094c76b` | — | netmgr 无条件回读 | 登记确认（v6routes=1） |
| S4-r6 `1a191690` | — | overlay 路由改 on-link | 无效（网关仍被当下一跳） |
| **S4-r7 `60e13d14`** | — | **网关修法**（in-prefix 伪网关 + 显式 `isIPv4Accepted`） | **打通**：应用 v6 进 TUN、入向 v6 到内核、**HTTP over v6 成功** |
| 真机探针 | — | 见 §3.7：混合配置接受、地址落地、默认路由未接管、IPv4 无损、拆除零残留；**显式路由未证** | 部分通过（1 项未证） |

**验收边界**：以上是"实现与离线验收"记录 + 探针工程结论，**不是门证据、不产生 verdict**；`fdff:ffff::/64` 显式路由与"平台策略表"仍待带 `ip` 的镜像闭合。**2026-12-04 试开（§3.7.2/§3.7.3）修正了 r1–r6 的解读：失败根因是 v6 路由网关取值（本机地址 / `::`），r7 以 in-prefix 伪网关修复后 v6 overlay 在本设备上可用；残余是内核自发 ICMPv6 回包不走 VPN。产品开关保持默认关，待用户显式开启。**

---

## §5 风险与降级

| # | 风险 | 概率/后果 | 缓解（含依据） |
|---|---|---|---|
| R1 | **平台拒绝混合 family（v4+v6 同包）** | 未知 / **全断**（VPN 建不起来，不是"v6 无效"） | 已证"非法字段 → 401 整包拒"（`device-validation-run1-handoff-20260914.md:97-99`）；探针独立开关 + `create` 失败即去 v6 重建（H4，§3.5） |
| R2 | **v6 路由被静默忽略** | 中 / 高（假阳性"v6 通了"） | 判据只认 `ip -6 route show table all` 实读，`create` 成功不算通过（§3.7） |
| R3 | **`isIPv6Accepted: true` 副作用不可知** | 未知 / 高 | 第一轮不写 `::/0`；只观察 `ip -6 rule` 与默认路由是否被改；失败即 destroy（§3.7） |
| R4 | **v6 泄漏（未接管时）** | 高（不声明 `::/0` 时） | 华为已证"只看 routes 匹配"（`n2h-huawei-support-replies-20260923.md:48-60`）；D5 要求写成**具名决定**并按三类分别记录（接管状态 / 物理出口观测 / 残余），v1 不做 blackhole |
| R5 | **v6 排除 `/128` 与 overlay `/64` 的优先级未知** | 中 / 中 | 排除项沿用**原网关**、overlay 项用 v6 网关（§3.5.2 分开映射）；探针第一阶段**同时关掉端点排除**（`endpoint_exclusions_enabled=false`），把变量降到最少；正式启用前专门验证二者共存 |
| R6 | **自检被打红** | 确定，若不小心 | 探针默认 false + 模板无 v6 保原断言绿；新增只加双栈样例；确需改旧断言须标「规则变更」（H3、§4.1） |
| R7 | **N2 证据窗口污染** | 中 / 中 | overlay 启用后 tun 上出现 ULA v6 帧 ⇒ `ipv6_other`；探针轮**不得**与 N2 证据轮同包同轮；**默认分测**（N2 维持 v4.3）见 §6 |
| R8 | **能力位开启 ⇒ 现网 peer 立刻收到 v6 allowed_ips** | 中 / 高 | H1 保证只在 S1–S3 全绿后开；S4 前 `wg_device` 已有 v6 双表；回滚须核：①**旧 stream** 是否仍在用旧能力（需新 Sync 生效）②`disable_ipv6=true` 后管理端不再填 `address_v6` ⇒ 该代作废 ③**既有 WG v6 状态**（`allowed_ips_v6`/`base_allowed_ips_v6`）必须清空 ④滞留的系统 v6 路由仍可能吞业务（只落 `short_frame_drops` 不够）⑤**远端可见性**（其它 peer 的 `allowedIps` 是否收敛）⑥**旧包回退前服务端是否已撤 v6**（未撤时旧包会重新拿到 v6 下发） |
| R9 | **地址/网段变化时残留** | 中 / 高 | 纳入规范化配置比较（§3.5 第 3 条）：`own_v6` 出现/消失、**同前缀换地址**（`::2→::3`）、前缀变化、网段变化、MTU 变化、族集合变化都会触发重配；壳层据此撤/换 v6 地址与路由，并在快照里下发新值 |
| R10 | **`ip` 命令可能不在设备 toybox** | 中 / 低 | `/proc/net/if_inet6`、`/proc/net/ipv6_route` 作**部分**证据兜底；策略规则核验无法用 `/proc` 替代（§3.7） |
| R11 | **缺少基线/对照** | 高 / 判据失效 | §3.7 的五个时间点是**强制前置**，缺一即本轮作废 |

**降级（统一、无部分回退）**：任何 v6 平台失败（`create` 拒绝 v6 形态、地址未落地、v6 路由未进表、该代族状态不可确认）⇒ **整体**回 v4-only 重建（去全部 v6 字段，`VPN_CREATE_V6_REJECTED_FALLBACK`），**不保留 v6 地址、不保留部分 v6 路由**；v4 重建失败 ⇒ `VPN_CREATE_V4_FALLBACK_FAILED` + **停测**。任何情况下都不得让设备停在"VPN 半活 + v6 被吞"。

---

## §6 冻结口径影响与提案索引

**默认处置（T0 Q5/Q10 采纳，用户已决定 D9 = 分测）：N2 维持 v4.3，产品双栈独立取证。** 下面的修订**只在用户另行批准「IPv6 与 N2 同轮取证」时**才启用（文件二首行状态即 `OPTIONAL`）；默认状态下本设计**不触碰**任何冻结文本、不重跑 N2 判据窗口。

**默认分测的明示前提**：N2 证据窗口使用**冻结的 IPv4 配置**（`isIPv6Accepted` 缺省、无 v6 地址/路由、无 v6 出口），且**必须确认该代 v6 已停用**（`disable_ipv6=true`、`v6_forwarding=false`、WG 双族表 v6 为空）后再开窗口；任何"可能带 v6 的配置"不得进入 v4.3 判读。

| 对象 | 定义位置 | 默认（分测） | 若批准同轮（文件二） |
|---|---|---|---|
| `short_frame_drops` | `wg_device.rs:399`（自增 `:2659`） | 不改口径；N2 窗口不启用 v6 | 追加"仅 v4 解析失败、v6 分账"（文件二 §3(a)） |
| `decode_fail` / `fail_v6` / `Ipv6FailWitness` | `wg_device.rs:590/:615-617/:653-740`；`n2-log-formats:83` | **tee 零改动（H2）**，总账与见证原样 | 仅改判据文字，不改代码（文件二 §2/§3(b)） |
| `ipv6_other` 判级 | `n2-log-formats:131`；`n2-tun-ipv6-decode-approval-record.md:17`（R4） | R4 原文**逐字有效**（`UNSAT` + 全轮停测） | 加 overlay 生效条件分支（文件二 §3(b1)） |
| `RESIDUAL_SCOPE` 的「IPv6: TUN 帧解析与端点枚举均为 IPv4-only」 | `n2h.rs:85` | 不改 | 改写（文件二 §3(c)；`n2h_isolation.rs:157` 只断言字段存在） |
| N2 目的 tee 目的地表 `[u8;4]` | `wg_device.rs:580/800/805/981` | 不改；残余照旧登记 | 登记 `v6-destination-unrepresentable`（文件二 §3(d)） |
| R3 下限例外 / R5 覆盖口径 | `n2-tun-ipv6-decode-approval-record.md:16/:18`；`native-nx-governance.md:226` | 不改 | 只加注，R3 例外对象不变、R5「负扫描仍是 IPv4-only」仍为真（文件二 §3(g)） |
| 行号漂移 | `n2-log-formats-20260928.md:90`（`stats_line:525-530`）、**`:97`**（`on_tun_frame:621-658`；`:95` 处并无该行号） | — | 订正为 `stats_line:910`、`on_tun_frame:1173-1216`（文件二 §3(e)） |
| OB-08 / OB-09 | `open-obligations-ledger.md:36-37` | **OB-08 只由"实际冻结配置声明 IPv6 的那个门"触发**（E4 三项实读）——**任何探针（含 S3）都不是触发事件**；**OB-09 由 N6 登记**（非门控观察），本设计不代落盘 | 同左；同轮取证时另在预注册登记同轮残余 |
| 新增计数 `ipv6_link_local_drops`/`v6_stale_generation_drops`/`v6_never_enabled_drops`/`v6_no_route_last_dst`+`v6_no_route_count`/`v6_unroutable_drops` | §3.3、§4 S0 | 均**不进** `N2_TUN_TEE_STATS`、不改冻结字段拼写；`v6_no_route_*` 仅 Active 可见、供 §3.7.1 自检 | 同左（文件二 §4） |

**生效绑定**：仅在同轮取证获批时，文件二的全部修订才与本设计 **S4** 绑定；S0–S3 期间冻结口径**一字不改**（文件二 §7）。

---

## §7 已决定事项（用户 2026-12-03 决定）

> 用户**已有条件批准**（以 [`ipv6-t0-review-v2-20261203.md`](ipv6-t0-review-v2-20261203.md) 的 T0 确认为生效条件），并**全选 D1–D9 的推荐方案**。以下不再是"待决定"，各项落点见括号；C1–C4 的冲突出口也随此落定。

| # | 议题 | 已决定（落点） |
|---|---|---|
| D1 | `::/0` 与 `0.0.0.0/0` | **同 gate**（§3.4）：同一 `default_route_decision` + `isDefaultRoute`；IPv6 另须**该代平台就绪 + 选中出口承载**；`tunnel_ready()` 全局条件与 `force_default_route` 均**不得**绕过 v6 就绪 |
| D2 | `disable_ipv6` UI 开关 | **提供**，首批**默认关**（`disable_ipv6` 省略即 `true`）；"默认开"另作产品决定（§3.6） |
| D3 | 平台探针执行 | **首轮用户上机**（清单+判读表由我出）；HAP 安装、设备采集、恢复**各自按权限**（§3.7） |
| D4 | S0 是否独立验收 | **S0 独立验收**：先核实双族模型 + 关态逐字节输出，再投 S1（§4 S0） |
| D5 | v6 泄漏披露 | **具名披露、不加 blackhole**；按**接管状态 / 物理出口观测 / 残余**三项分别记录，删除"与官方移动端一致"（§5 R4、§3.7） |
| D6 | 防火墙/ACL | **另立项**；本客户端不消费管理端下发的防火墙规则（§1.2 N3） |
| D7 | 真实 Sync 夹具 | **可选**：隔离 peer、脱敏、可确认撤销、默认不阻塞（§1.3 H1） |
| D8 | 低 MTU 策略 | **维持原 MTU 并只跑 IPv4**，不钳制（§3.3 第 5 条） |
| D9 | N2 是否同测 | **分测**：N2 维持 v4.3，产品双栈独立取证（§6） |

### C1 —— 能力位最后 ⇔ `address_v6` 依赖能力位（**已定：(a) + (c)**）

- **代码事实**：官方只在 `peer.SupportsIPv6()` 时填 `address_v6`（`conversion.go:142-148`），而 `SupportsIPv6() = !Flags.DisableIPv6 && HasCapability(PeerCapabilityIPv6Overlay)`（`nmdata/peer.go:94-96`）。H1 要求 S4 之前 `build_peer_system_meta` 不变（不宣告能力）。
- **后果**：S0–S3 期间 `NetworkMap.own_v6` **恒为 `None`** ⇒ `v6_forwarding` 恒 false ⇒ 真实数据**无法**触发 S1 的任何 v6 路径；S3 的真机探针只能用**模板 ULA**（§3.7），真实 `fd2a:…` overlay 只能在 S4 之后出现。
- **出口（已定）**：(a) **接受**——S1/S2 以合成 `NetworkMap` 夹具验收，真实 v6 由 S4 的真机互通补验；**并** (c) 增加**仅 `#[cfg(test)]`** 的合成入口（在测试夹具里造 `-v6` 行与 `own_v6`，**不碰生产路径**、不发假能力位、不污染管理端认知）。(b) 提前开能力位已排除。

### C2 —— `-v6` 配对在 S2 没有真实输入（**已定：与 C1 同**）

- **代码事实**：`::/0` 行只在服务端 `includeIPv6` 为真时由 `0.0.0.0/0` 合成（`networkmap_components.go:541-561`），`includeIPv6` 依赖接收方能力（`conversion.go:157`）。
- **后果**：S2 的配对/镜像逻辑在 S4 之前**永远看不到 `-v6` 行**；S2 的"同进同出"只能由夹具证明。
- **出口（已定）**：**(a) 接受**（S2 验收写明"夹具级，真机留 S4"）+ **(c) `#[cfg(test)]` 合成入口**；不提前开能力位。

### C3 —— `set_peers` 整批校验让"一条 v6 全批失败"（**已定：(a)**）

- **代码事实**：`set_peers` 先对全部 spec 校验 `plen > 32`（`:1920`），任何一条违规即 `Err`，调用方置 `wg_apply_failed`+`wg_apply_errors`（`connector.rs:3990-3991`）——**整批 peer 都不会被应用**，而且**失败后仍继续走托管路由与壳层路径**（`connector.rs:4002-4003` 是另一条错误路径）。
- **后果**：S0 阶段若把 v6 allowed_ips 原样交给 wg_device（未过滤），一旦管理端下发 `<v6>/128`（S4 之后必然），会**静默丢掉全部 peer**，表现为"全部对端不可达"、而路由与壳层看起来仍正常。
- **出口（已定）**：(a) S0 在 WG 与独立壳层两个入口**按族过滤** + `v6_unroutable_drops` 计数 + 诊断日志（§4 S0）。**该计数只进内部诊断**：零值不打新行、**任意值都不进任何 JSON**（`wg_stats`/快照/`status` 一律不带它）；同一条目不得因重复投影被双计。(b)/(c) 已排除。

### C4 —— IPv6 的 1280 地板 vs MTU 两阶段（**已定：(a)，即 D8**）

- **代码事实**：`config.rs` 在**解析期**校验 `MTU_MIN..=MTU_MAX`（`:169-170`、`:415`），此时还没有 `own_v6`（网络图未解码）；壳层 `TUNNEL_MTU_MIN=576`（`NetBirdVpnConfig.ets:93`）同样在无 v6 上下文时判定；且**两侧当前的选择算法并不一致**（core 解析期用本地 `mtu`、壳层 `selectTunnelMtu:108` 是合法通告优先）。`DEFAULT_MTU=1280`（`config.rs:166`）本身对 v6 安全，**缺口只在"实际生效选择落在 576..1279"**；实施前须先统一选择算法与 `source=` 日志（§3.3 第 5 条）。
- **出口（已定）**：**(a) 维持原 MTU 并只跑 IPv4**（解析期范围 `[576,1500]` 不变；v6 生效代要求有效值 ≥1280，低于则 `MTU_V6_BELOW_FLOOR|source=<local|announced|default>|v6=off`）。**钳制不在本次范围**——只在日后另行批准时启用，且须带原值/有效值/来源、纳入应用与重建确认、回退恢复原值。**不存在"解析期直接改 `MTU_MIN`"**（会误拒合法 v4 配置，已排除）。

---

## §8 附：T0 逐字建议与落点（原文登记）

> 本节逐字登记 [`ipv6-t0-review-20261203.md`](ipv6-t0-review-20261203.md) 的 10 条「逐字建议」并给出落点，便于评审逐条核对。**本节只登记**；如与正文冲突，以本节的逐字文本为准，并须回改正文。

- **Q1**：「`address_v6` 空值表示未下发。非空值须为 17 字节、前缀长度 ≤128，且地址按上游归一化后仍为 IPv6，否则记录原因并按未下发处理。保留接口地址的主机位，另行生成掩码后的网段。配对仅接受同图中的 `base=0.0.0.0/0` 与 `base-v6=::/0`。孤儿或命名冲突不得激活 IPv6 默认路由。清除已配对伙伴的过期显式状态，并在唯一出口仲裁后验证两族选择一致。」→ §3.2、§3.4
- **Q2**：「S0–S3 的发布构建保持能力位关闭。另获授权时，可用隔离账号或专用 peer 向对应版本服务端获取能力开／关的脱敏 legacy Sync 夹具，登记注册、元数据变更和撤销。S4 先在指定设备、指定 peer 小范围显式开启。回退时撤系统 IPv6 地址、路由和规则，清除 WG 双族表中的 IPv6 状态，以新 Sync 验证本端无 IPv6 下发及相关远端视图收敛，再确认 IPv4 连通。相同网段内地址变化也须触发重新配置。」→ H1、§3.6.1、§7 D7
- **Q3**：「构造字段均私有。`new_v4/new_v6` 拒绝越界前缀及任何非零主机位。本地配置保持严格拒绝与旧错误串，管理图先按族掩码再构造。保留 NetID 的字符串序和逻辑网络前缀的首见序。若新增集合确需 `Route::Ord`，明确键为 `(族, 地址字节, 前缀长度)`，并补序契约用例。」→ §3.1
- **Q4**：「分别记录管理图候选地址、平台已应用代际及有效 IPv6 转发状态。只有策略允许、地址有效、平台确认该代配置且数据面可承载时，才启用该代 IPv6。出向安全读取版本半字节并分别检查头长和目的地址。产品目的策略与 N2 控制类分类独立。S0 在 peer 列表和托管路由进入 WG 前按族过滤 IPv6，只对过滤条目计数，关态不向壳层发布 overlay IPv6。」→ §3.3 第 0/2 条、§4 S0
- **Q5**：「N2 证据窗口默认保持 v4.3 判据与冻结配置。IPv6 产品验证独立运行。若另行批准 IPv6 同轮取证，预注册绑定有效设备代际与可核的流量归属证据，任何缺证、状态变化或对账错误均按失败闭锁处理。保留已知外层命中优先判 `fail` 及 F1。先同步预注册、日志基线、治理追加、kit 判定器与执行器，补齐同输入同判、坏字段、已知命中和关态回归，再独立审查并按 Q-d 重新 pin。逐行计数只证明对账，`ipv6_other` 单项只证明观察到冻结分类器的非控制类 IPv6。」→ §6、文件二 §2.2/§6.1/§7
- **Q6**：「探针使用隔离设备、无冲突地址和一次性开关。首轮保留现有 IPv4 配置及 `isIPv4Accepted` 的省略形态。用独立可辨认的测试路由或地址与路由分步对照验证显式安装。结束或失败时关闭探针，停用该代 IPv6，先释放 core TUN dup，再销毁该代连接，等待系统清理，复核探针地址、路由及规则无残留，最后以原配置重建并验证 IPv4。无法核清或恢复失败时报告明确失败并停测。生产自动回退须另列可由应用可靠取得的观测信号，设备外部实读用于独立验收。」→ §3.7
- **Q7**：「每阶段以既有 IPv4 输入及能力关态的反例验证快照、路由选择、日志和平台提交。保留原 T1/A1 基线，新增双栈、同代回退和旧 IPv6 排除共存用例。保留 initial/recreate 的共享映射与日志锚点。新增字段只在需要时输出，覆盖 `mtu:null`、已通告 MTU、STUN 清空、关态无新字段四类快照。」→ §3.5、§4
- **Q8**：「测试表分为保留、扩展、迁移三类。原 IPv4 路由、地址和计数断言保留。新增全图、两族掩码、非法 allowed-IP、双族渲染、DNS 绕过、双栈出口切换和合法 IPv6 帧分账。20 字节 IPv6 夹具继续计短帧。冻结解析器、控制类分类、tee 总账／见证及日志字节夹具保持原断言。」→ §2.4、§3.3 第 2 条
- **Q9**：「IPv4 输入范围保持 `[576,1500]`。IPv6 生效代的有效 MTU 须 ≥1280。低于 1280 时默认维持原 MTU 并仅运行 IPv4。若用户选择钳制，须记录原值、有效值与来源，将有效值纳入应用和重建确认，并在回退时恢复原值。配对出口共同受产品 gate 约束，IPv6 另须满足该代平台就绪及选中出口承载条件。」→ §3.3 第 5 条、§3.4 D1 行、§7 D8/C4
- **Q10**：「官方只读参照为 v0.84.0，提交 `22eac80ddcb056b2c4738309240bda2711bafd98`。服务端行为为源码预期，账号实际下发和设备行为待观测。S0–S2 离线验收。S3 平台探针独立运行并标为非门证据。冻结配置首次声明 IPv6 的门在预注册登记 E4。诊断记录可供 N6 审查 OB-09，由其持有门按规则落盘。产品实现与验证按各自批准范围推进。」→ §0、§1.3 H5、§4、§6

### 8.1 实现偏差登记（2026-12-04，与上文设计文本的差异，均以**实现**为准）

1. **计数器**：排除集合（`fe80::/10`、`ff00::/8`、`::`、`::1`、IPv4-mapped、`fec0::/10`）**统一计 `ipv6_link_local_drops`**；**无 `ipv6_scope_drops`**（§3.3/§6 已改）。`v6_unroutable_drops` **S0-only、字段保留、S1 起恒 0**。新增 `v6_no_route_last_dst`/`v6_no_route_count`（§3.7.1 用）。**`OP_TUN_V6` 由 5 修为 6**（boringtun `WRITE_TO_TUNNEL_IPV6`；`wg.rs:56`），属既有 bug 修正，e2e 钉死。
2. **配对诊断 token**：实现是 `N6_ROUTE_MAP|pair-reject|net=<id>|network=<raw>|reason=no-base|base-not-default|ambiguous` 与 `N6_ROUTE_MAP|pair-fix|net=<base>|from=…|to=…`（不是早期设计的 `N6_ROUTE_SEL|v6-orphan…`）。`is_exit_route(route, routes)` / `is_paired_v6_exit(route, routes)` **带整图切片**。HA 出口**每个 v4 候选各合成一条 `-v6`**，连接器保留**整个伙伴组**。
3. **快照与重建**：尾键实际顺序 `address_v6 → address_v6_prefix_len → own_v6_cidr → **v6_gen**`（`v6_gen` 为实现新增，供壳层原子关联回执）；路由 `family` **仅 v6 模式**输出。**recreate 腿**被拒 ⇒ **同腿剥 v6、以 v4-only 重提一次**，ACK kind `v6-fallback`（Rust：该回退**豁免重建预算**、`applied` 记 v4-only）；**平台拒绝后 core 立即把 `desired` 压成 v4-only**（`v6_suppressed`，与 no-retry 同寿命、新连接重置）。**残余**：ACK 文档只带路由，`applied_cfg` 的**地址/MTU 半部取自当前 `desired`**，并发变更时可能短暂"看起来已生效"，由下次比较纠正。壳层 `withoutV6Config`/`withoutV6NetworkConfig` 是 v4-only 视图。
4. **能力位与开关**：`PeerMeta.disable_ipv6` 是**共享开关 `Ipv6CapabilitySwitch`**（`Arc<AtomicBool>`），三处 meta 同源。`connectorSetDisableIpv6(arg)` 的 `arg` 即 `disable_ipv6` 值（`true`=关）：**关** = 撤宣告 + `retire(user-disabled)` + 快照压 v4-only + `required` 抬一次；**开** = 活连接上返回 `reconnect_required:true`、**不自动 begin**（UI 提示「重连后生效」，不替用户断线）。UI 开关「**IPv6（实验性）**」默认关、持久化 `netbird-ipv6-overlay.json`、运行时经 **500 ms mailbox** 请求到 VPE。
5. **探针操作事实**（不是设计缺陷，是设备事实）：release 包 `aa start --ps n2h_arm_options` **不落票据**（`EntryAbility` 的 DEBUG 门把写入与删除都关了）；有效通道 `hdc file send -b`。`V6_PROBE|config` 是 **info 级**、抓不到，判读改用 **W 级 `VPN_ENDPOINT_EXCLUSIONS_DISABLED` + 内核实读**。
6. **当代确认来源替换**：v3 文本设想"壳层实读回传 core"，实现改为 **§3.7.1 的应用内捕获自检**（`connectorV6NoRoute` + `V6_ROUTE_SELFCHECK`）；原文保留在 §3.7 作历史方案。
7. **判定流程的几版演进（2026-12-04）**：①r1 ArkTS UDP 捕获 → ②r2 修 `no-v6-dataplane` 时序（等 forwarding 就绪）→ ③r3 原生 UDP 探测仍不可捕获 → ④**r4 起改为「内核 MLDv2/DAD 地址证据 + netmanager 回读」**（现行为，`V6_NETMGR_PROPS`/`V6_NETMGR_V6`；`ready_wait_ms` 为等待窗口）。**UDP 捕获类判据已废弃**——应用自身流量被 VPN 豁免，探针永不进 tun。
8. **v6 overlay 网关形状固定为 `v6OverlayGatewayOf`（r7 结论）**：`V6_OVERLAY_ROUTE_ON_LINK` 现值 **`false`**（`NetBirdVpnConfig.ets:946`）——on-link 形态（`hasGateway:false`、gateway `::`）已证**无效**（平台忽略 `hasGateway`、内核拒绝 `::` 作网关），保留该常量仅作记录/一行实验。**带网关形状固定为**：`gateway = v6OverlayGatewayOf(config)`（隧道 `/64` 内**非本机**地址：`<network>::1`，本机即 `::1` 时用 `::2`）+ `family: 2` + `hasGateway: true`；v6 模式**显式** `isIPv4Accepted: true`（`ParseAddrRouteParams` 会用最后一个地址的族标志覆盖）。详见 §3.7.3。
