只读盘点产出，2026-12-03，v0.0.61 工作区，refs/netbird=v0.84.0，未改代码未构建

## 结论摘要

1. **proto 不落后**：`client/core/proto/management.proto` 与 `refs/netbird/shared/management/proto/management.proto` **md5 完全相同**（`c1fc9eef6c6d3a083f336483aac618fe`，1334 行，commit `2fbf66c` 逐字换 v0.84.0）。第 1 节所有 v6 字段都在，**本半区零 proto 改动**。
2. **缺口全在 Rust 侧**：`address_v6` / `net_v6_cidr` / `IPv6Overlay` / `supports_ipv6` 在 `client/core/src` 出现 **0 次**；`FirewallRule` 在 src 也是 **0 次**。
3. **`net_v6_cidr` 在 legacy 路径拿不到**：它只挂在 `AccountNetwork`（`NetworkMapComponentsFull.network=3`，proto:920），只有宣告 `PeerCapabilityComponentNetworkMap` 才下发；我们走 legacy 全量 NetworkMap（field 1–14 无账号 v6 网段字段）。own v6 前缀只能由 `address_v6` 的前缀字节还原。
4. **`address_v6` 带的是账号前缀而不是 /128**：`conversion.go:142-147` 用 `network.NetV6.Mask.Size()`（用户环境 = /64）编码 17 字节；裸 16B /128 是 `PeerCompact.ipv6`（components 路径）。
5. **能力位是单点**：Login / Sync 首帧 / Extend / SyncMeta 全经 `grpc.rs:946-959` `build_peer_system_meta`，改一处即可；`..Default::default()` 现在把 capabilities 留空。
6. **最大的结构性改动是 `config::Route`**（`[u8;4]` + `is_default()`）：`ManagedRoute.network`、peer `allowed_ips`、`route_selector`、`route_audit`、`ShellRouteEntry`、`WgPeerEntry` 全建在它上面。
7. **v6 路由现在是“静默丢弃”**：`ManagedRoute::from_proto` 非 v4 → `Ok(None)` → 进 `skipped_routes`，不会报错；而 peer allowed-ips 里的 v6 是**硬错误**（同一条 v6 字符串，两条路径两种结局）。
8. **`-v6` 配对完全没有输入侧**：`route_selector.rs:403-404` 明写「IPv4 only; upstream `-v6` pair mirroring has no input」；上游靠 `ExpandV6ExitPairs` + `SyncPairedSelection` + `mirrorV6ExitPairSelections` 三件套。
9. **`::/0` 是管理端合成的**：`filterAndExpandRoutes` 只对 `0.0.0.0/0` 复制一条 `ID+"-v6-default"` / `NetID+"-v6"` / `Network="::/0"` / `NetworkType=2`；非能力 peer 的 v6 路由在服务端就被整条滤掉（我们根本看不到）。
10. **DNS AAAA 的解析侧已经能用**：`SimpleRecord.type=28, r_data="fd00::1"` 已被现有测试覆盖（`network_map.rs:567`），模型是纯透传。
11. **FirewallRule/ACL：未实现**（不是“实现得不对”）；`NetworkMap` field 8/9/10/11 连解析都没写。
12. **`disable_ipv6` 应放在 `config.rs` 的 flag 风格位**（照抄 `peer_auth_enabled`），但**真正生效点是 `build_peer_system_meta`**（不发 capability），config 只是入口。

---

## 改动点清单

### 1. proto 字段（结论：**无需改动**，仅登记现状与“已具备”证据）

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| `PeerConfig.address_v6` | `client/core/proto/management.proto:434-435` | `// IPv6 overlay address as compact bytes: 16 bytes IP + 1 byte prefix length.`<br>`bytes address_v6 = 9;` | 字段已具备，**Rust 侧未读**（`network_map.rs:422-432` 无此字段）；目标：解码 17B compact 前缀。 |
| `AccountNetwork.net_v6_cidr` | `proto:1037-1039` | `// IPv6 ULA overlay subnet in CIDR form (e.g. "fd00:4e42::/64")…`<br>`string net_v6_cidr = 3;` | 仅 components 路径可达（`proto:920` `AccountNetwork network = 3` 属 `NetworkMapComponentsFull`）；legacy 路径**放弃**该字段，改由 `address_v6` 前缀还原。 |
| `PeerCompact.ipv6` | `proto:1065-1067` | `// Raw 16-byte IPv6 overlay address; always a /128 host route.`<br>`bytes ipv6 = 3;` | 仅 components 路径；我们宣告 Base、不读，登记为“不可达”。 |
| `PeerCompact.supports_ipv6` | `proto:1100-1104` | `// Mirror of types.Peer.SupportsIPv6() … bool supports_ipv6 = 11;` | 同上，不可达；legacy 路径的等价信息是“对方是否出现在 `allowedIps` 里带 /128”。 |
| `RemotePeerConfig.allowedIps` 类型 | `proto:552-553` | `// WireGuard allowed IPs of a remote peer e.g. [10.30.30.1/32]`<br>`repeated string allowedIps = 2;` | 类型无需改（字符串可带 v6）；**解析必须接受 v6 前缀**（见 §3）。 |
| `Route` 消息 | `proto:656-668` | `string Network = 2; int64 NetworkType = 3; … string NetID = 7;`<br>`bool skipAutoApply = 10;` | 字段够用：v6 路由 = `Network="fd2a:…::/64"`、`NetworkType=2`、exit = `NetID` 带 `-v6`。 |
| `FirewallRule` | `proto:745-764` | `string PeerIP = 1 [deprecated = true];`<br>`repeated bytes sourcePrefixes = 9;` | 字段够用（v6 走 PeerIP 字符串或 17B SourcePrefixes）；**但我们完全不消费**（§6）。 |
| `PeerCapability` 枚举 | `proto:250-258` | `PeerCapabilitySourcePrefixes = 1;`<br>`PeerCapabilityIPv6Overlay = 2;`<br>`PeerCapabilityComponentNetworkMap = 3;` | 已具备；prost 生成变体名为 `IPv6Overlay`（`target/release/build/.../management.rs:1493-1500`）。 |
| `PeerSystemMeta.capabilities` | `proto:280` | `repeated PeerCapability capabilities = 18;` | 已具备，**发送侧留空**（§7）。 |
| `Flags.disableIPv6` | `proto:238` | `bool disableIPv6 = 16;` | 已具备；上游 `SupportsIPv6() = !Flags.DisableIPv6 && capability`（`nmdata/peer.go:94-96`、`management/server/peer/peer.go:238-240`）。 |
| `NetworkMap.FirewallRules` | `proto:472-482` | `repeated FirewallRule FirewallRules = 8;`<br>`repeated RouteFirewallRule routesFirewallRules = 10;` | 字段已在；`network_map.rs:441-472` 不读，prost 丢弃。 |

> 落后性判定：**没有落后**。`diff -u` 空输出、md5 相同；`docs/upstream/2026-11-30-v0.84.0/analysis-dns-routes.md:96` 仍称「本仓 `proto/management.proto` 副本（v0.81.4）」——**该句已过期**（见 §9）。

---

### 2. 官方下发的 v6 内容形态（作为我方对齐依据；本节“文件:行”为官方只读依据）

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| (a) `address_v6` 编码 | `refs/netbird/management/internals/shared/grpc/conversion.go:142-148`<br>`refs/netbird/shared/netiputil/compact.go:9-26` | `if peer.SupportsIPv6() && peer.IPv6.IsValid() && network.NetV6.IP != nil {`<br>`  ones, _ := network.NetV6.Mask.Size()`<br>`  v6Prefix := netip.PrefixFrom(peer.IPv6.Unmap(), ones)`<br>`  if b, err := netiputil.EncodePrefix(v6Prefix); err == nil {` | 我方须按 compact 解码：`5B=v4(4+1,≤32)`、`17B=v6(16+1,≤128)`，**前缀来自账号网段**（用户环境 = /64），且空 bytes = 无 v6。 |
| (b) `allowedIps` 填充函数 | `refs/netbird/shared/management/networkmap/encode.go:281-296`（legacy 孪生 `management/server/types/legacynmap/proto_legacy.go:43-61`） | `allowedIPs := []string{rPeer.IP.String() + "/32"}`<br>`if includeIPv6 && rPeer.IPv6.IsValid() {`<br>`  allowedIPs = append(allowedIPs, rPeer.IPv6.String()+"/128")` | 来源是 **peer 自身地址**，不是路由；对 v6 能力 peer 会多一条 `<peer v6>/128`。我方 `PeerInfo.allowed_ips` 必须能装下它（现在是硬错误）。 |
| (c) 账号 v6 网段下发 | `refs/netbird/management/internals/shared/grpc/components_encoder.go:726-739` | `out := &proto.AccountNetwork{Identifier: n.Identifier, NetCidr: n.Net.String(), …}`<br>`if len(n.NetV6.IP) > 0 { out.NetV6Cidr = n.NetV6.String() }` | 只走 components 信封；**legacy 全量 NetworkMap 无此字段** ⇒ 我方 own v6 前缀只能取 `address_v6` 末字节。 |
| (d) `-v6` 合成规则 | `refs/netbird/shared/management/types/networkmap_components.go:541-561`（孪生 `legacynmap/networkmap_components.go:502-522`） | `if !includeIPv6 && r.Network.Addr().Is6() { continue }`<br>`if includeIPv6 && r.Network.Bits()==0 && r.Network.Addr().Is4() {`<br>`  v6 := r.Copy(); v6.ID = r.ID+"-v6-default"`<br>`  v6.NetID = r.NetID+"-v6"; v6.Network = netip.MustParsePrefix("::/0")`<br>`  v6.NetworkType = nmdata.NetworkTypeIPv6` | 我方解析侧必须把“base NetID / `-v6` NetID / `::/0` / NetworkType=2”当作**一条逻辑出口的两个物理行**处理（配对而非两个独立网络）。 |
| (d') 常量与谓词 | `refs/netbird/route/route.go:24-25,232-233,238-249,256-272` | `V6ExitSuffix = "-v6"`<br>`func IsV6DefaultRoute(p netip.Prefix) bool { return p == v6Default }`<br>`func ExpandV6ExitPairs(ids []NetID, routesMap …)` | 我方 `is_exit_route` 需同时认 `::/0`；选择/取消选择需做 `ExpandV6ExitPairs` 等价展开。 |
| (e) AAAA 记录形态与过滤 | `refs/netbird/shared/management/networkmap/peers_custom_zone.go:57-95`<br>`refs/netbird/shared/management/networkmap/networkmapcompute.go:126,781-803` | `_, peerAllowed := ipv6AllowedPeers[peer.ID]`<br>`hasIPv6 := peer.IPv6.IsValid() && peer.SupportsIPv6() && peerAllowed`<br>`Type: int(dns.TypeAAAA), TTL: 300, RData: peer.IPv6.String()` | 形态 = 与 A 记录同 Name、Type 28、Class IN、TTL 300、RData 裸地址；双闸：**对端**须 v6 能力+在 `IPv6EnabledGroups`（`management/server/types/account.go:654-674`），**接收方**须 `includeIPv6`。我方 DNS 模型已是纯透传，无需改（§3 末尾）。 |
| (f) FirewallRule v6 形态 | `refs/netbird/shared/management/types/networkmap_components.go:1074-1100`<br>`refs/netbird/shared/management/networkmap/encode.go:62-118` | `v6fr := FirewallRule{PolicyID: rule.ID, PeerIP: v6IP, …}`<br>`fwRule.SourcePrefixes = [][]byte{netiputil.EncodeAddr(addr.Unmap())}`<br>`v6Wildcard, _ := netiputil.EncodePrefix(netip.PrefixFrom(netip.IPv6Unspecified(), 0))` | v6 规则是**独立条目**（PeerIP=裸 v6，无前缀）；启用 SourcePrefixes 时 17B=16+0x80；`0.0.0.0` 通配会额外克隆一条 `PeerIP="::"` + 17B 全零前缀。我方不消费（§6）。 |

---

### 3. 我方 NetworkMap 解析（`network_map.rs`）

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| `ManagedRoute.network` 类型 | `network_map.rs:121-126` | `pub struct ManagedRoute {`<br>`  pub id: String,`<br>`  pub network: config::Route,` | 从「v4 前缀」变为**双族前缀**（v4/v6 同一值类型，含 `::/0`）。 |
| `parse_masked_prefix_v4` | `network_map.rs:304-334` | `/// IPv4 only — an IPv6 or garbage prefix is an explicit parse error`<br>`fn parse_masked_prefix_v4(s: &str) -> Result<config::Route, …>`<br>`let addr = config::parse_ipv4(addr_part).ok_or_else(|| …`<br>`  "route network {s:?} is not an IPv4 prefix (IPv6 routes not supported yet)"))?;` | 变为双族解析（v4 mask ≤32、v6 ≤128、按族 mask 主机位）；错误串去掉 “IPv6 routes not supported yet”。 |
| `ManagedRoute::from_proto` 跳过语义 | `network_map.rs:352-373` | `let network = match parse_masked_prefix_v4(&r.network) {`<br>`    Ok(net) => net,`<br>`    Err(_) => return Ok(None),`<br>`};` | v6 路由**正常接受**（不再 `Ok(None)`）；`skipped_routes` 只留真正不可解析的串。 |
| `skipped_routes` 语义边界 | `network_map.rs:69-71`、`:450-457` | `/// Raw strings of skipped route networks … the loss is visible`<br>`None => skipped_routes.push(r.network.clone()),` | 语义收窄为“非法前缀”；v6 不再进这里。 |
| `PeerInfo.allowed_ips` | `network_map.rs:111-113`、`:336-349` | `pub allowed_ips: Vec<config::Route>,`<br>`for ip in &p.allowed_ips { allowed_ips.push(parse_masked_prefix_v4(ip)?); }` | 拆出 `allowed_ips`（双族）或新增 `allowed_ips_v6`；`<peer v6>/128` 不再触发硬错误。 |
| `PeerSelfConfig` 缺 own v6 | `network_map.rs:79-95`、`:421-432` | `pub struct PeerSelfConfig { pub address: Option<String>, … }`<br>`PeerSelfConfig { address: (!p.address.is_empty()).then(|| p.address.clone()), … }` | 新增 `address_v6: Option<(v6 addr, prefix_len)>`，由 field 9 compact 解码（**前缀 = 账号网段**）。 |
| `NetworkMap` 缺 own v6 网段 | `network_map.rs:50-74`、`:441-472` | `pub serial: u64, pub peer: … pub peers: … pub routes: …` | 新增派生字段（own v6 地址 + 由前缀还原的网段）；`from_proto` 只读 field 1–7 的事实保持不变（legacy 无账号 v6 字段）。 |
| `NetworkMap.FirewallRules` 未解析 | `network_map.rs:441-472` | `let dns = match &map.dns_config { … }`<br>`Ok(NetworkMap { serial, peer, peers, … })` | 明确记录“field 8/9/10/11 不读”为当前契约；若做 ACL，v6 规则按 §2(f) 进。 |
| DNS AAAA 已可用（**无需改动**） | `network_map.rs:401-412`、`:567` | `records: zone.records.iter().map(|record| SimpleRecord {`<br>`  r#type: record.r#type, r_data: record.r_data.clone(), … })`<br>`proto::SimpleRecord { … r#type: 28, r_data: "fd00::1".into() }` | 保持透传；AAAA 的落地（resolver 应答）属 DNS 侧，不在本半区。 |

**`parse_masked_prefix_v4` 全部使用点（3 处）**

| 文件:行 | 用途 |
|---|---|
| `network_map.rs:309` | 定义处 |
| `network_map.rs:345` | `PeerInfo::from_proto` — peer allowed-ips（**硬错误**语义） |
| `network_map.rs:357` | `ManagedRoute::from_proto` — 路由网段（**跳过+记录**语义） |

**`skipped_routes` 全部使用点（4 处 src + 4 处测试/夹具）**

| 文件:行 | 用途 |
|---|---|
| `network_map.rs:71` | 字段定义 |
| `network_map.rs:451` | `from_proto` 局部累积 |
| `network_map.rs:455` | 跳过时 push 原始串 |
| `network_map.rs:469` | 写入模型 |
| `network_map.rs:671/691/707/722` | 单测断言（722 是“v6 被跳过”的钉子） |
| `connector.rs:15775`、`tests/peer_conn_e2e.rs:554`、`tests/wg_over_ice_n11.rs:543`、`tests/wg_e2e.rs:683` | 夹具构造 `skipped_routes: vec![]` |

---

### 4. 我方路由选择（`route_selector.rs` / `route_audit.rs` / 接线点）

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| 模块级“无 v6”声明 | `route_selector.rs:80-87` | `//! No IPv6 and no `-v6` exit pairing: the management parser rejects IPv6`<br>`//! prefixes today ([`crate::network_map`]), so upstream `SyncPairedSelection` /`<br>`//! `mirrorV6ExitPairSelections` has no input here.` | 删除该限制；改为“v4/v6 exit 是一对，`-v6` 跟随母路由”。 |
| `is_exit_route` | `route_selector.rs:203-206` | `/// True when the route is an IPv4 exit node (`0.0.0.0/0`).`<br>`pub fn is_exit_route(route: &ManagedRoute) -> bool {`<br>`    route.network.is_default()`<br>`}` | 同时认 `::/0`（双族 default：`0.0.0.0/0` 或 `::/0`）。 |
| `exit_net_ids` | `route_selector.rs:214-223` | `.filter(|r| is_exit_route(r)).map(|r| r.net_id.clone())` | 语义不变，但结果会同时含 base 与 `-v6` NetID ⇒ 需要与配对逻辑配合（见下）。 |
| `set_exclusive_exit_node` | `route_selector.rs:380-395` | `for id in exit_net_ids { if Some(id.as_str()) == preferred { continue; } self.deselected_routes.insert(id.clone()); }` | 互斥单位改为“出口对（base+`-v6`）”；写状态时成对写。 |
| `reconcile_exit_nodes` | `route_selector.rs:397-426`（文档 `:403-404` 是钉子句） | `/// `-v6` pair mirroring has no input because the parser rejects IPv6.`<br>`let exits = exit_net_ids(routes);`<br>`let preferred = min_net_id(&user_selected).or_else(|| min_net_id(&management_selected));` | 只对 base NetID 做“唯一出口”裁决，`-v6` 通过镜像继承；`::/0` 与 `0.0.0.0/0` 各自可独立选择还是强制配对——**按上游：配对**（`::/0` 只由合成产生）。 |
| 新增 `SyncPairedSelection` 等价物 | **缺失**（上游 `refs/netbird/client/internal/routeselector/routeselector.go:176-201`） | 上游：`delete(selectedRoutes, pairedID); delete(deselectedRoutes, pairedID);`<br>`case baseSelected: rs.selectedRoutes[pairedID] = struct{}{}` | 新增“把 base 的显式状态复制给 `-v6` 伙伴”的函数（`deselect_all` 时 no-op）。 |
| `select_routes_exclusive` 的展开 | `route_selector.rs:452-474` | `let exits = exit_net_ids(routes);`<br>`let activates = exits.iter().any(|id| request.contains(id.as_str()));` | 请求里出现 base 时自动补 `-v6`（上游 `ExpandV6ExitPairs`），否则 `::/0` 行仍被当成“另一个出口”。 |
| `filter_selected_exit_nodes_refs` | `route_selector.rs:507-536` | `let exit_nets: BTreeSet<&str> = routes.iter().filter(|r| is_exit_route(r))…;`<br>`self.has_user_selection(net_id) || !r.skip_auto_apply` | 逻辑可保留；只要 `-v6` 行的显式状态被镜像，`::/0` 行会与 base 同进同出。 |
| `logical_networks` / UI 分组 | `route_selector.rs:176-197`、`:539-561` | `pub is_exit: bool,`<br>`pub prefixes: Vec<config::Route>,` | 出口对在 UI 上应是**一个**网络（上游 `V6ExitMergeSet` 把 `-v6` 隐藏）；`prefixes` 双族。 |
| 状态持久化 | `route_selector.rs:563-653`（`to_json`:565、`from_json`:579） | `{"selected_routes":[…],"deselected_routes":[…],"deselect_all":bool}` | **schema 不变**（NetID 键、族无关）；`-v6` 显式状态随镜像写入，陈旧 `-v6` 已在 `from_json` 被保留（未知 NetID 容忍）。 |
| 路由审计行 | `route_audit.rs:10-20` | `let (addr, prefix) = (route.network.addr, route.network.prefix_len);`<br>`"…|network={}.{}.{}.{}/{}|peer={peer}|…"`、`addr[0], addr[1], addr[2], addr[3]` | 改为双族渲染（v6 不得打成 `0.0.0.0/0` 这类假地址）。 |
| 唯一过滤入口 | `connector.rs:1864-1871` `effective_routes` | `selection.reconcile_exit_nodes(routes);`<br>`selection.filter_selected_exit_nodes(routes)` | 顺序改为：**先 `mirror_v6_exit_pairs` / `SyncPairedSelection`**，再 reconcile，再 filter（对齐上游 `manager.go:750-770` 在读取选择前镜像）。 |

---

### 5. 我方 NetworkMap → 壳层配置（`connector.rs`）

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| `WgPeerEntry.allowed_ips` | `connector.rs:422-431` | `pub struct WgPeerEntry { pub pub_key_b64: String, pub allowed_ips: Vec<config::Route> }` | 允许装 `<peer v6>/128`（与 `wg_device::WgPeerSpec.allowed_ips: Vec<([u8;4],u8)>`（`wg_device.rs:346-350`）一起改，后者属数据面同事）。 |
| peer → WG 映射 | `connector.rs:3979-3984` | `entries.push(WgPeerEntry { pub_key_b64: p.wg_pub_key.clone(), allowed_ips: p.allowed_ips.clone() });` | 新增 v6 流向（v6 allowed-ips 必须送到 WG peer 的 allowed-ips 集合，否则 v6 overlay 不可达）。 |
| `ShellRouteEntry` | `connector.rs:6087-6093` | `pub struct ShellRouteEntry { pub network: String, pub is_default: bool }` | `is_default` 需同时认 `::/0`；`network` 已是字符串，v6 只要渲染正确即可。 |
| `ShellPeerSummary.vpn_addresses` | `connector.rs:6102-6112` | `pub vpn_addresses: Vec<String>,  // dotted-quad/prefix strings` | 允许 `fd2a:…/128` 形态（interop CLI 的 `--probe-dst` 也读它）。 |
| own 隧道地址 | `connector.rs:6133-6139`、`:6317-6338` | `pub address: Option<String>,`<br>`pub address_prefix_len: Option<u8>,`<br>`if config::parse_ipv4(&ip).is_some() { (Some(ip), Some(prefix.unwrap_or(32))) } else { /* IPv6 → (None,None) */ }` | 新增 `address_v6` / `address_v6_prefix_len` 两个字段（或双栈结构），v6 不再被丢成 `None`。 |
| 网段渲染 | `connector.rs:6190-6196` | `fn route_network_string(route: &config::Route) -> String {`<br>`  format!("{}.{}.{}.{}/{}", route.addr[0], … route.prefix_len)`<br>`}` | 双族渲染（这是 `net_routes_all` / `routes_document` / `ShellRouteEntry` / `vpn_addresses` 的共用出口）。 |
| 默认路由安全闸 | `connector.rs:6277-6305`、`:6340-6354` | `Self::default_route_decision(peer_count, tunnel_ready, force_default_route)`<br>`let is_default = r.network.is_default();`<br>`if is_default && !default_route_allowed { continue; }` | 网关需按族判定（`::/0` 不能靠 v4 的 `is_default` 被误判/漏判）。 |
| 快照 to_json | `connector.rs:6424-6490` | `"{},{},\"vpn_addresses\":[{}],…"`、`jstr("address", a)`、`jinum("address_prefix_len", p)` | tail-append 新增 v6 字段（保持既有字段顺序，壳层按名读取）。 |
| 未过滤目录 | `connector.rs:3937-3944` | `.map(|r| ShellRouteEntry { network: route_network_string(&r.network), is_default: r.network.is_default() })` | 与上同步（v6 route 进 `net_routes_all`，否则 `refresh_net_gate` 看不到 `::/0`）。 |
| 路由目录 JSON | `connector.rs:6236-6270` `routes_document` | `out.push_str(&format!("\"{}\"", json_escape(&route_network_string(prefix))));` | v6 前缀原样输出；`is_exit` 需认 `::/0`，且 `-v6` 行按上游合并（不单列网络）。 |

---

### 6. 我方是否消费 FirewallRule / 策略 / ACL

**结论：未实现。** 证据：

| 改动点 | 文件:行 | 现状 | 目标 |
|---|---|---|---|
| `FirewallRule` 消费 | `grep -rn "FirewallRule" client/core/src` → **0 命中**；`grep -rni "firewall" client/core/src` → **0 命中** | `network_map.rs:441-472` 只装配 serial/peer/peers/offline_peers/routes/skipped_routes/dns | 明确写“未实现”：v6 防火墙规则**不进**本半区。若将来做，入参是 `NetworkMap.FirewallRules`(8)，v6 规则来自独立条目（`PeerIP` 裸 v6 或 17B `SourcePrefixes`）。 |
| `RouteFirewallRule` | 同 0 命中（`proto:106-107`） | 未读 | 同上，未实现。 |
| 现有文档口径一致 | `docs/n3-management-protocol-notes.md:297-299` | 「`NetworkMap.FirewallRules`(8)/`firewallRulesIsEmpty`(9)（peer ACL）… **无入站 ACL 执行**」 | 该口径仍然成立，仅需补一句“v6 规则同样不消费”。 |

---

### 7. 能力位与 `disable_ipv6` 入口

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| Sync/Login meta 构造函数 | `grpc.rs:937-959` | `/// identity subset and leave capabilities EMPTY and `syncMessageVersion = 0``<br>`pub fn build_peer_system_meta(meta: &PeerMeta) -> proto::PeerSystemMeta {`<br>`  proto::PeerSystemMeta { hostname: …, go_os: …, os: …, os_version: …, netbird_version: …, ..Default::default() }` | 填 `capabilities: vec![proto::PeerCapability::IPv6Overlay as i32]`（=2）；`syncMessageVersion` 继续留 0（不宣告 ComponentNetworkMap）。 |
| 三处调用共用（**只需改一处**） | `grpc.rs:736`（Login）、`:762-768`（Sync 首帧 `open_sync_stream`）、`:880`（Extend）、`:974`（SyncMeta） | `meta: Some(build_peer_system_meta(&params.meta)),` / `build_peer_system_meta_with_proofs(...)` | 无需逐个改；改构造函数即全生效。 |
| `PeerMeta` 无禁用位 | `grpc.rs:243-252` | `pub struct PeerMeta { hostname, os_name, os_version, netbird_version }` | 新增 `disable_ipv6: bool`（默认 false），由 config 注入；capability 与 `Flags.disableIPv6` 二选一或同时设。 |
| 配置入口（flag 风格） | `config.rs:258,367-372,403-418`（`peer_auth_enabled` 的完整三段式：声明 → match 分支 `field_bool` → 组装默认值） | `let mut peer_auth_enabled: Option<bool> = None;`<br>`"peer_auth_enabled" => { … peer_auth_enabled = Some(field_bool(val, "peer_auth_enabled")?); }`<br>`let peer_auth_enabled = peer_auth_enabled.unwrap_or(false);` | 同形加 `disable_ipv6: bool`（JSON 键 `disable_ipv6`，默认 `false`），并补进模块文档 `:16-31` 的 shape 与 `Debug` 白名单 `:140-160`。 |
| 真实运行配置（可选第二入口） | `connector.rs:1030-1056`（configJson 文档）、`:1197-1204`（`force_default_route` 分支） | `"force_default_route": false,`<br>`"force_default_route" => { force_default_route = field_bool(val, "force_default_route")? }` | 若壳要暴露开关，同样在 `ConnectorConfig` 加 `disable_ipv6`（与 `config.rs` 同形），否则只在 `config.rs` 落地即可。 |
| components 仍拒绝 | `sync.rs:52-58`、`:88-90` | `A peer that advertises `PeerCapabilityComponentNetworkMap` receives …`<br>`const SYNC_MESSAGE_VERSION_COMPONENT_NETWORK_MAP: i32 = 1;` | 保持：只加 `IPv6Overlay`，**不加** `ComponentNetworkMap`，否则会切成 components 格式并被我们显式报错。 |

---

### 8. 把 IPv4-only 行为钉死的测试

见下一节「需要改写的现有测试」。

---

### 9. `docs/*.md` 中的 IPv4-only 声明（管理面/路由选择相关）

| 改动点 | 文件:行 | 现状原句 | 目标 |
|---|---|---|---|
| v1 范围声明 | `docs/route-selection.md:39` | 「v1 只实现**显式 IPv4 路由**，包含显式 `0.0.0.0/0` exit 路由（同样按 NetID 开关，界面单独分区）」 | 改为“IPv4 + IPv6 overlay，exit 按 v4/v6 成对开关”。 |
| exit 语义/前缀集合 | `docs/route-selection.md:40` | 「出口 A→B 切换不改变平台默认前缀集合（始终只有一条 `0.0.0.0/0`），因此不触发 VPN 重建」 | 补 v6：出口对生效时前缀集合 = `{0.0.0.0/0, ::/0}`；配对增删才触发重建。 |
| 明确“没有 IPv6 出口” | `docs/route-selection.md:41` | 「仍**没有** DNS 支持和 IPv6 出口（`::/0`）；普通子网路由仍是「默认全开」」 | 删除“没有 IPv6 出口”。 |
| E3 缺口（分析稿） | `docs/upstream/2026-11-30-v0.84.0/spec-exit-wiring.md:180-182` | 「`network_map.rs:300-306`（`ManagedRoute::from_proto`）用 `parse_masked_prefix_v4`（`:253-273`，显式拒绝含 `:` 的地址）…」 | 结论已过期（且行号漂移）；改为“本增量已补”。 |
| E3 上游依据 | 同文件 `:106` | 「`mirrorV6ExitPairSelections`（`-v6` 伙伴跟随 v4；本仓无输入，parser 拒 IPv6）」 | 改为“已接线/待接线”的准确状态。 |
| `is_exit_route` 只有 v4 | 同文件 `:61` | 「| `:191` | `is_exit_route` | 仅 IPv4 `0.0.0.0/0`（`config::Route::is_default`）；IPv6 `::/0` 无输入 |」 | 同上。 |
| E3 缺口（DNS/路由分析） | `docs/upstream/2026-11-30-v0.84.0/analysis-dns-routes.md:79` | 「`network_map.rs:300-306` … 非 IPv4 前缀 → `Ok(None)` **跳过并记录**；`route_selector.rs:76-79` 明确记载「无 IPv6、无 -v6 exit 配对」 | **仍是缺口。本次区间无变化**」 | 更新为本增量后的状态（含新行号）。 |
| 同一文档的 proto 版本断言 | 同文件 `:96` | 「本仓 `client/core/proto/management.proto` 副本（v0.81.4）」 | **已过期**：自 `2fbf66c` 起是 v0.84.0 逐字副本（md5 与官方相同）。 |
| 同一文档的 meta 行号 | 同文件 `:91` | 「`syncMessageVersion=0`（`sync.rs:52-58`，`grpc.rs:817-831` 不填 `capabilities`）」 | 行号漂移到 `grpc.rs:937-959`；结论“不填 capabilities”仍需保留（只改加 v6 后的措辞）。 |
| address_v6 未消费 | `docs/n3-management-protocol-notes.md:299` | 「`PeerConfig.autoUpdate`(8)/`address_v6`(9)/`sshConfig`(3) | … | 无自动更新、暂不支持 IPv6 overlay（与 config.rs IPv4-only 边界一致，显式报错不误解析）」 | 改为“address_v6 已解码为 own v6 地址”。 |
| 客户端清单 A4/A5 | `docs/upstream/2026-11-30-v0.84.0/our-client-inventory.md:346-347` | 「A4 | IPv6 路由不支持 | `network_map.rs:271` …」<br>「A5 | IPv6 endpoint 不支持（配置面） | `config.rs:35`、`config.rs:489`」 | A4 随本增量移除；A5（endpoint 面）不在本半区，保留。 |
| 解码表 | 同文件 `:269`、`:283-284` | 「`Routes` | 5 | ✅ | … **不可解析（IPv6/非法）→ 跳过并记录**」<br>「`PeerConfig` … 不含 `address_v6`(9)」 | 更新“v6 可解析”“address_v6 已消费”。 |
| 数据面分析中的“全仓 IPv4-only” | `docs/upstream/2026-11-30-v0.84.0/analysis-dataplane.md:40`、`:88` | 「本仓 IPv4-only（`config.rs:35`、`ice.rs:128-130`、`management.rs:638` 均声明不支持 IPv6）」<br>「**全仓 IPv4-only**（`config.rs:35`、`ice.rs:128-130`）」 | 加限定：overlay/管理面已双栈，**underlay（endpoint/STUN/DNS host）仍 IPv4-only**。 |
| roadmap | `docs/roadmap.md:348,478,505` | 只有 E4 义务句「IPv4 及声明范围内 IPv6 的配置与清理」——**没有**管理面 IPv4-only 声明 | 无需改；只需在覆盖该门的判据里把“声明范围”扩到 v6 overlay。 |

---

## 官方 v6 下发形态速查

**① `address_v6` 编码（compact prefix）**
- 位置：`management/internals/shared/grpc/conversion.go:142-148` → `shared/netiputil/compact.go:9-26`（`EncodePrefix`）、`:28-48`（`DecodePrefix`）、`:50-64`（`EncodeAddr`）。
- 格式：`[IP bytes][1 byte prefix_len]`；`5B = v4(4+1, 0..32)`、`17B = v6(16+1, 0..128)`；**按长度判族**；地址总是 `Unmap()`。
- 语义：`netip.PrefixFrom(peer.IPv6, network.NetV6.Mask.Size())` ⇒ **前缀 = 账号 v6 网段长度**（用户环境 /64 ⇒ 末字节 `0x40`），主机位是 peer 地址。空 bytes = 该 peer 没有 v6 overlay 地址。
- 触发条件：`peer.SupportsIPv6() && peer.IPv6.IsValid() && network.NetV6.IP != nil`；`SupportsIPv6() = !Meta.Flags.DisableIPv6 && HasCapability(PeerCapabilityIPv6Overlay)`（`nmdata/peer.go:94-96`）。

**② `RemotePeerConfig.allowedIps` 填充函数**
- `shared/management/networkmap/encode.go:281-296` `AppendRemotePeerConfig`（legacy 孪生实现 `management/server/types/legacynmap/proto_legacy.go:43-61`）。
- 来源：**peer 自己的 overlay 地址**，不是路由 —— 恒有 `<IPv4>/32`；`includeIPv6` 且对端有 v6 时追加 `<IPv6>/128`。
- `includeIPv6 := peer.SupportsIPv6() && peer.IPv6.IsValid()`（`conversion.go:157`）→ **接收方**能力决定是否出现 v6 条目；路由网段由客户端本地叠加到 allowed-ips（上游 `client/internal/routemanager`）。
- 对 v6 能力 peer：每个 remote peer 的 `allowedIps` = `["10.x.y.z/32", "fd2a:…:N/128"]`；非 v6 能力 peer 只有 `/32`。

**③ `-v6` 配对规则（`route.V6ExitSuffix`）**
- 常量/谓词：`route/route.go:24-25` `V6ExitSuffix = "-v6"`；`:232-233` `IsV6DefaultRoute`；`:235-249` `ExpandV6ExitPairs`；`:252-272` `V6ExitMergeSet`；`:275-278` `HasV6ExitPair`。
- 合成条件（管理端）：`shared/management/types/networkmap_components.go:541-561` `filterAndExpandRoutes` —— `includeIPv6` 且 `r.Network.Bits()==0 && r.Network.Addr().Is4()` 时复制一条：`ID+"-v6-default"`、`NetID+"-v6"`、`Network="::/0"`、`NetworkType=IPv6Network(2)`，其余字段（Peer/Metric/Masquerade/KeepRoute/Domains/SkipAutoApply）原样复制。**非能力 peer 的 v6 路由在服务端整条滤掉**（同函数第一行）。
- 客户端配对语义：`client/internal/routemanager/manager.go:750-770` `mirrorV6ExitPairSelections`（每次 map 更新、读选择之前）；`client/internal/routeselector/routeselector.go:176-201` `SyncPairedSelection`（base 的显式状态复制给 `-v6`，`deselect_all` no-op）；`client/internal/routemanager/selection.go:48,86,113`（选择/取消选择时 `ExpandV6ExitPairs`；exit 判定含 `::/0`）；`routemanager/manager.go:778-790`（`collectExitNodeInfo` 跳过 `-v6`，避免重复计数）。

**④ AAAA 记录与按能力过滤位置**
- 记录生成：`shared/management/networkmap/peers_custom_zone.go:57-75`（主记录）与 `:88-98`（每个 `ExtraDNSLabel` 同样加一条）——`Name=<fqdn>`、`Type=28`、`Class=nbdns.DefaultClass`、`TTL=300`、`RData=peer.IPv6.String()`。
- 三道闸：① 该 peer `IPv6.IsValid()`；② `peer.SupportsIPv6()`（能力位）；③ 该 peer 在账号的 `IPv6EnabledGroups`（`management/server/types/account.go:654-674` `peerIPv6AllowedSet`，embedded proxy 例外）。
- 第二层过滤（按接收方）：`shared/management/networkmap/networkmapcompute.go:126` `filterDNSRecordsByPeers(records, relevantPeers, peer.SupportsIPv6() && peer.IPv6.IsValid())` + `:781-803`（RData 不在 relevantPeers 的 v4∪v6 地址集合就丢）；legacy 路径同一调用在 `management/server/types/legacynmap/account_components.go:155`。
- 结论：**我们宣告能力 + 自己拿到 v6 地址后，才会看到任何 AAAA**；且 AAAA 只出现在“对方也宣告了能力”的 peer 上。

**⑤ FirewallRule 里的 v6 CIDR 形态**
- 规则生成：`shared/management/types/networkmap_components.go:1074-1100` `appendIPv6FirewallRule` —— 每条 v4 规则额外克隆一条 `PeerIP = "<peer v6>"`（**裸地址、无前缀**），`PolicyID` 相同。
- 线格式：`shared/management/networkmap/encode.go:62-118` —— `useSourcePrefixes` 时 `SourcePrefixes = [][]byte{EncodeAddr(addr.Unmap())}`（17B，末字节 `0x80`）；`0.0.0.0` 通配会再克隆一条 `PeerIP="::"` + `SourcePrefixes=[16×0x00 + 0x00]`（17B 全零前缀）。
- 注意：**不宣告 `SourcePrefixes` 能力也照样收得到 v6 规则**（走 legacy `PeerIP` 字符串），只是没有 compact 字段；v6 通配克隆只在 `useSourcePrefixes` 分支里生成。

---

## 需要改写的现有测试

| 测试名 | 文件:行 | 当前断言（会红） |
|---|---|---|
| `bad_route_networks_are_skipped_and_reported` | `network_map.rs:714`（数据 `:716`，断言 `:722`） | `routes: vec![route("not-a-prefix"), route("fd00::/8"), route("10.9.0.0/16")]` 且 `assert_eq!(model.skipped_routes, vec!["not-a-prefix", "fd00::/8"])`；`model.routes.len()==1` |
| `shell_address_strips_the_cidr_suffix_and_uses_its_prefix` | `connector.rs:15802`（v6 段 `:15826-15832`） | `peer.address = Some("fd00::1/128")` ⇒ `assert_eq!(v6.address, None); assert_eq!(v6.address_prefix_len, None);` |
| `rejects_bad_cidr` | `config.rs:1045`（列表 `:1054`） | `for route in ["10.0.0.0/33", …, "fe80::/10"] { … unwrap_err() … contains("allowed_ips") }` |
| `rejects_bad_endpoint` | `config.rs:1087`（列表 `:1103`） | `"[::1]:51820"` 在“必须拒绝”的列表里 |
| `peer_allowed_ip_garbage_is_an_error`（**间接钉死**） | `network_map.rs:736` | 只放 `"oops"`，未放 v6；但同一路径（`:345`）对 `<v6>/128` 现在也是硬错误 ⇒ 需新增“v6 allowed-ip 应接受”的正向用例 |
| `full_map_converts_with_fields_intact` | `network_map.rs:619` | 整图断言 `skipped_routes.is_empty()` + 精确字段值；新增 v6 后需补 v6 期望（当前无 v6 输入，属“需扩展”而非“会红”） |
| `route_network_host_bits_are_masked` | `network_map.rs:700` | 只覆盖 v4 mask（`10.1.2.3/24 → 10.1.2.0/24`）；需补 v6 mask 用例 |
| `known_and_exit_net_id_helpers_are_sorted_and_deduplicated` | `route_selector.rs:1230` | `exit()` helper 恒为 `[0,0,0,0]/0`（`:726-730`）；`is_exit_route` 只对 v4 为真 |
| `exit_reconcile_picks_single_lexicographically_first_eligible_exit` | `route_selector.rs:1027` | 3 条 v4 路由，断言“至多一个 exit NetID 生效”；无 `-v6` 伙伴 |
| `explicit_exit_selection_is_exclusive_and_overrides_skip_auto_apply` | `route_selector.rs:1048` | 同上，v4-only |
| `select_all_reconciled_keeps_a_single_exit_node` | `route_selector.rs:1077` | v4-only |
| `disabled_exit_stays_off_while_subnet_keeps_default_selection` | `route_selector.rs:1093` | v4-only |
| `deselect_all_keeps_exits_off_across_reconcile` | `route_selector.rs:1119` | v4-only |
| `set_exclusive_exit_node_ignores_deselect_all_and_leaves_non_exits_alone` | `route_selector.rs:1132` | v4-only |
| `switching_the_active_exit_keeps_the_prefix_set_and_needs_no_recreate` | `connector.rs:13732`（断言 `:13760-13762`） | `assert_eq!(out.desired_routes, vec!["0.0.0.0/0"])`；`!out.recreate_needed` —— 隐含“前缀集合恒为一条 v4 default” |
| `shell_network_config_snapshot_and_json_contract` | `connector.rs:15878`（JSON 片段 `:15924-15958`） | 精确断言 `{"network":"172.16.0.0/12","is_default":false}`、`"address_prefix_len":32`、`vpn_addresses:["10.30.30.1/32","192.168.7.0/24"]`，且 `json.ends_with("…,\"mtu\":1380}")` —— 新增 v6 字段会打破 tail 断言 |
| `exit_selection_test_map` / `shell_test_map` 夹具 | `connector.rs:13294-13315`、`:15716-15760` | `network: config::Route { addr: [0,0,0,0], prefix_len: 0 }`、`allowed_ips: vec![Route{ addr:[10,30,30,1], …}]` | 需加 v6 变体（否则新模型编译不过 / 新行为无覆盖） |
| `accepted_rows_distinguish_route_ids_and_router_keys` / `opaque_values_escape_delimiters_and_mark_bounded_truncation` | `route_audit.rs:74`、`:99` | 断言 `network=192.168.50.0/24` 文本形态 | 双族渲染后 `network=` 片段需扩展（v4 输出本身不变，属需补 v6 用例） |

---

## 未找到 / 不确定项

1. **legacy 路径没有“账号 v6 网段”字段**：`NetworkMap`（proto:448-492）field 1–14 中无任何 cidr；`AccountNetwork.net_v6_cidr` 只随 `NetworkMapComponentsFull`（proto:920）下发。**我们只能从 `address_v6` 前缀字节还原 own 网段** —— 若账号网段变更但下发地址前缀未同步（理论上不会），我方会滞后。未找到服务端把 net_v6_cidr 塞进 legacy 路径的任何代码。
2. **`docs/roadmap.md` 没有管理面 IPv4-only 声明**：只有三处 E4 义务句（`:348`/`:478`/`:505`）“IPv4 及声明范围内 IPv6”。所以第 9 节 roadmap 一行是“无需改”，不是漏查。
3. **`docs/upstream/2026-11-30-v0.84.0/analysis-dns-routes.md:96` 已过期**：仍称 proto 是 v0.81.4 副本；实际自 `2fbf66c` 起为 v0.84.0 逐字副本（md5 相同）。同文件 `:91` 与 `spec-exit-wiring.md:181-182` 的行号（`grpc.rs:817-831`、`network_map.rs:300-306`、`:253-273`）均已漂移。
4. **我方 DNS 服务是否真能应答 AAAA 未核**（`dns_runtime.rs` 内无 `AAAA`/type 28 字样）：模型层透传没问题，落地属 DNS 同事范围，本半区不下结论。
5. **`WgPeerSpec.allowed_ips: Vec<([u8;4],u8)>`（`wg_device.rs:346-350`）与 `config::Route` 的改造顺序**：本半区只能确定“connector 必须把 v6 allowed-ips 交出去”，设备/帧侧的类型改造由数据面同事定；两边若不同步会编译冲突。
6. **自托管端 `IPv6EnabledGroups` 的实际分组**未验证：`address_v6` 与 AAAA 都要求该 peer 在 IPv6 启用组内（`account.go:2725-2775`、`:654-674`）。用户说“IPv6 已启用”，但**该账号的 peer 是否都在 `IPv6EnabledGroups` 里**需要登录后从下发数据确认（若不在，宣告能力也只拿到 v4）。
7. **`::/0` 是否可以与 v4 exit 独立选择**：上游**不支持**（`::/0` 行永远由 v4 `0.0.0.0/0` 合成，`SyncPairedSelection` 强制跟随）。若产品上想“v6 exit 独立开关”，那是对上游语义的偏离，需要在设计稿里显式裁决——本清单按“配对”给出改动点。
8. **`LoginResponse.networkMap` 的 v6 字段**：我方目前不从 Login 响应建图（首个图来自 Sync），Login 的 `peerConfig.address_v6` 是否也带值未在本半区验证（`toPeerConfig` 同一函数用在两处，推断带值，未实测）。
