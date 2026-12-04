只读盘点产出，2026-12-03，v0.0.61 工作区，未改代码未构建。

# 结论摘要

1. 出向路径只有**一处** v6 丢弃点：`WgDevice::send_from_tun`(wg_device.rs:2657) 调 `ipv4_dst`(3680)，v6 帧落进 `short_frame_drops`，**从不进入** `no_route_drops`。
2. peer 路由表类型是死的 `Vec<([u8; 4], u8)>`，出现在 6 个位置（WgPeerSpec/WgPeer/WgPeerStatus/allowed_ips 两套/apply_peers/mask+prefix_match）；LPM 是 `route()`(3342) 的线性扫描，v6 必须另建表或改类型。
3. 入向**已经通了**：`OP_TUN_V4 | OP_TUN_V6`(3239) 同一分支写 TUN、同一计数器、同一 tee。v6 明文今天就能进 TUN，无需改动（除按族分账，非必需）。
4. N2 冻结口径的核心风险不是「计数变少」，而是 **R2(ii) `decode_fail == ipv6_out_of_scope` 会退化成 0==0 的恒等式**——「区间完整」自动成立而无需任何证据，必须显式修订判据文字（不是改代码）。
5. 另一处被忽略的：N2 目的 tee 的目的地表是 `[u8;4]`（`targets`/`N2DestinationRow.dst`/`dest_line`），**v6 捕获目的无法表示**；v6 转发后这些帧会从 `decode_fail` 变成「解码成功但不在冻结集」→ 落进 `dropped`，语义悄悄改变。
6. 壳层配置的 v6 缺口集中在 3 个硬编码：`addresses: [address]` 单地址 family 1、`gateway.family = 1` 恒定、`10.99.0.1/32` 模板 + `10.99.0.0/24` 隧道子网路由。
7. `ShellNetworkConfig.address` 在 `from_map_gated`(6330) 用 `config::parse_ipv4` 判定，v6 直接返回 `(None, None)`——**上游根本没有 v6 字段**，要先加字段再加序列化。
8. 本地 DNS 是**纯 v4 userspace netstack**：`runtime_ip: Ipv4Addr` 绑 `(runtime_ip,53)`，`is_dns_packet` 用 `Ipv4Packet`。官方同样 v4-only（service_listener.go:262-264），结论：**我方也不需要监听 ::1**。
9. MTU 1280 本身对 v6 安全，但 `MTU_MIN = 576 < 1280`——管理面通告 576..1279 的 MTU 会开出一条 v6 不可用的隧道，这是真缺口。
10. 被 v6 钉死的测试共 **9 个**（wg_e2e、n2h×3、wg_device×3、n2h_device_tee、n2_log_samples 夹具），其中 **3 个属 N2 冻结判据**。
11. 文档 `n2-log-formats-20260928.md` 内引用的代码行号（`stats_line:525-530`、`on_tun_frame:621-658`）与实现（910、1173-1216）已漂移，改口径时应一并订正。
12. 管理面衔接点唯一且明确：`network_map.rs:308-335 parse_masked_prefix_v4`（含 peer allowed_ips 的 345-350）+ `config::Route`(66-76) + `set_managed_routes` 的 `>32` 拒绝(2006)。

---

# 出向/入向调用链

## 出向 TUN → WireGuard

```
WgDevice::service_tun            wg_device.rs:2925
  ├ sys::poll1(fd, POLLIN, 0)    :2932
  ├ TunFd::read_frame            tun.rs:255        （纯 read(2)，无版本假设）
  ├ n2_dest_tee.consume_control  wg_device.rs:2941  → n2_control::scan n2_control.rs:61（v4-only，v6 直接 None）
  ├ feed_tun_tee(FromOs)         :2946 → CollectorTee n2h_collector.rs:1684 / N2DestinationTee :1173
  ├ dns.try_ingest               :2947（仅 from-OS，v4-only）
  └ send_from_tun                :2657
      ├ ipv4_dst(frame)          :3680  ★ v6 在此返回 None
      │   └ short_frame_drops+=1 :2659  ★ v6 的唯一丢弃点/计数器
      ├ route(dst)               :3342  ← LPM：p.allowed_ips 线性扫描
      │   ├ prefix_match          :3673
      │   └ no_route_drops        :2663（v6 永远到不了这里）
      └ encap_and_send           :3360
          ├ tunnel.write(frame)   wg.rs Tunnel
          ├ dispatch              :3281  （ICE endpoint / relay carrier 二选一）
          ├ send_to               :3486  （sendto）
          └ stats.tx_packets/tx_bytes :3386-3387；per-peer 明文 = boringtun，纠偏 :3382
```

**路由选择判定**：数据面**没有**独立判定——`route()` 只看 LPM；「选中路由/exit」的判定在 `rebuild_route_overlay`(:2131) 的 pass 3(:2353-2361) 把 `managed_routes[].selected` 追加进 peer 的 `allowed_ips`。exit 节点就是 `0.0.0.0/0` 这条 managed route 被选中后进 allowed_ips（文档 :1995-1998）。v6 exit 需要 `::/0` 走同一路径。

## 入向 WireGuard → TUN

```
handle_udp            wg_device.rs:2727  / handle_carrier :2808
  └ decapsulate        :2826 （Tunnel::read → op）
      └ ingest         :2856
          └ process_outcome :3229
              └ OP_TUN_V4 | OP_TUN_V6   :3239  ★ v6 已接受
                  ├ tun.write_frame_budget :3241
                  ├ stats.rx_bytes_to_tun += len :3243   （不分族）
                  ├ peers[idx].rx_bytes += len  :3247
                  ├ feed_tun_tee(ToOs)          :3250
                  └ out.wrote_tun = len         :3251
              OP_NETWORK :3256 → dispatch/send_to；OP_ERROR :3270 → decrypt_errors
```

结论：**入向零改动**。`tun.write_frame_budget`(tun.rs:311) 只是 write(2) 循环，对 IP 版本无假设。route_audit 与入向无关（它只格式化管理路由行）。DNS 拦截**只在 from-OS 侧**，入向 v6 明文（含 v6 DNS 应答）会原样写回 TUN。

---

# 改动点清单

## 1. 出向 TUN → WireGuard

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| v6 帧在此被丢弃并计 `short_frame_drops` | client/core/src/wg_device.rs:2657-2661 | `let Some(dst) = ipv4_dst(frame) else {`<br>`    self.stats.short_frame_drops += 1;`<br>`    return false;`<br>`};` | 按 version nibble 分派：v4 走原表，v6 解析目的地址后走 v6 LPM，不再计短帧 |
| 目的地址提取器 v4-only | client/core/src/wg_device.rs:3678-3685 | `fn ipv4_dst(frame: &[u8]) -> Option<[u8; 4]> {`<br>`    if frame.len() < 20 \|\| frame[0] >> 4 != 4 { return None; }`<br>`    Some([frame[16], frame[17], frame[18], frame[19]])`<br>`}` | 增加 v6 目的提取（40B 头，dst 在 24..40），返回统一的地址枚举 |
| LPM 只扫 v4 表 | client/core/src/wg_device.rs:3340-3354 | `fn route(&self, dst: [u8; 4]) -> Option<usize> {`<br>`    for (i, p) in self.peers.iter().enumerate() {`<br>`        for &(net, plen) in &p.allowed_ips {`<br>`            if prefix_match(dst, net, plen) && best.map_or(true, \|(_, bp)\| plen > bp)` | v6 目的按 v6 allowed_ips 做 LPM，与 v4 同表同规则（长前缀优先、同长保序） |
| allowed_ips 类型（peer 注册入口） | client/core/src/wg_device.rs:348 | `pub allowed_ips: Vec<([u8; 4], u8)>,`（`WgPeerSpec`，注释 342-344 明写「IPv4 allowed_ips」） | 类型需能承载 `/0..=128` 的 v6 前缀（或 v4/v6 双表） |
| allowed_ips 类型（peer 运行时态） | client/core/src/wg_device.rs:1251 / 1258 | `allowed_ips: Vec<([u8; 4], u8)>,` / `base_allowed_ips: Vec<([u8; 4], u8)>,`（注释 1250「Stored MASKED」、1252「WITHOUT the managed route overlay」） | 同上；`base`/`effective` 两套语义保留 |
| allowed_ips 类型（对外状态） | client/core/src/wg_device.rs:428 | `pub allowed_ips: Vec<([u8; 4], u8)>,`（`WgPeerStatus`） | 同上；JSON 渲染函数 `wg_peer_json`(3844-3852) 同步 |
| 掩码计算（32 位） | client/core/src/wg_device.rs:3659-3671 | `fn mask(addr: [u8; 4], prefix_len: u8) -> [u8; 4] {`<br>`    let v = u32::from_be_bytes(addr);`<br>`    let m = prefix_mask(prefix_len);`<br>`    (v & m).to_be_bytes()` | 增加 128 位掩码（`/0` 与 `/128` 两个边界都要覆盖） |
| 前缀匹配（32 位） | client/core/src/wg_device.rs:3673-3676 | `fn prefix_match(dst: [u8; 4], net_masked: [u8; 4], prefix_len: u8) -> bool {`<br>`    let (d, n) = (u32::from_be_bytes(dst), u32::from_be_bytes(net_masked));`<br>`    (d & prefix_mask(prefix_len)) == n` | 同上，按 128 位比较 |
| 注册期前缀校验 `>32` 拒绝 | client/core/src/wg_device.rs:1917-1923 | `for &(_, plen) in &s.allowed_ips {`<br>`    if plen > 32 {`<br>`        return Err(format!("wg-device-allowed-ip-prefix-invalid (/{plen})"));`<br>`    }`<br>`}` | v6 条目允许到 /128（族相关上限），v4 仍 ≤32 |
| 注册期掩码化 | client/core/src/wg_device.rs:1930-1931 | `let masked: Vec<([u8; 4], u8)> =`<br>`    s.allowed_ips.iter().map(\|&(a, pl)\| (mask(a, pl), pl)).collect();` | 按族分派掩码函数 |
| 管理路由前缀校验 `>32` 拒绝 | client/core/src/wg_device.rs:2006-2012 | `if r.network.prefix_len > 32 {`<br>`    return Err(format!("wg-device-managed-route-prefix-invalid (/{})", ...));`<br>`}`<br>`let net = (mask(r.network.addr, r.network.prefix_len), r.network.prefix_len);` | v6 管理路由（含 `::/0`）可入表；`::/0` 要能成为 exit 节点 |
| overlay 重建只推 v4 集合 | client/core/src/wg_device.rs:2353-2361 | `for peer in self.peers.iter_mut() {`<br>`    let mut ips = peer.base_allowed_ips.clone();`<br>`    for entry in &self.managed_routes {`<br>`        if entry.selected.as_deref() == Some(peer.key_b64.as_str()) { ips.push(entry.net); }` | 按族把选中的 v6 网段推入该 peer 的 v6 allowed_ips |
| no-route 日志只渲染 dotted-quad | client/core/src/wg_device.rs:2668-2691 | `format!("{}.{}.{}.{}/{}", net[0], net[1], net[2], net[3], plen)`<br>`"N6_WG_DEVICE\|no-route\|dst={}.{}.{}.{}\|peers={}\|routes=[{}]"` | v6 丢包/无路由行用 v6 文本，否则日志说谎 |
| `route_peer_line` / `route_selection_line` 只渲染 v4 | client/core/src/wg_device.rs:1142-1170 | `"N6_WG_DEVICE\|route-peer\|net={}.{}.{}.{}/{}…"` | v6 net 可打印（HA 选择行按族区分） |
| 出向字节计数 | client/core/src/wg_device.rs:3386-3387 | `self.stats.tx_packets += 1;`<br>`self.stats.tx_bytes += len as u64;` | 不动；v6 帧走同一 `encap_and_send` 即自动计入 |
| exit 节点 `0.0.0.0/0` 语义 | client/core/src/config.rs:66-76 | `pub struct Route { pub addr: [u8; 4], pub prefix_len: u8 }`<br>`fn is_default(&self) -> bool { self.addr == [0,0,0,0] && self.prefix_len == 0 }` | `::/0` 需要自己的默认路由表示（当前类型**无法**表达） |

> 接口衔接（另一位同事）：`network_map.rs:308-335 parse_masked_prefix_v4` 是 v6 前缀进入本层的唯一闸门（peer allowed_ips 走 345-350 同一函数）；`route_selector.rs` 与 `rebuild_route_overlay` 的候选/HA 判定属管理面盘点范围。

## 2. 入向 WireGuard → TUN

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| v6 明文已同分支写入 TUN | client/core/src/wg_device.rs:3239-3251 | `OP_TUN_V4 \| OP_TUN_V6 => {`<br>`    let frame = plain;`<br>`    match self.tun.write_frame_budget(frame, TUN_WRITE_BUDGET_MS) {`<br>`        Ok(_) => { self.stats.rx_bytes_to_tun += len as u64; ... self.feed_tun_tee(ToOs, frame); }` | 保持；无需按族拆分（除非产品要按族分账） |
| 字节计数不分族 | client/core/src/wg_device.rs:3243 / 3247 | `self.stats.rx_bytes_to_tun += len as u64;` / `self.peers[idx].rx_bytes += len as u64;` | 若要「v6 收了多少」，需新增 `rx_bytes_v6`；否则明确「按族不可分」 |
| 入向 tee 已覆盖 v6 | client/core/src/wg_device.rs:3250 | `self.feed_tun_tee(TunFrameDir::ToOs, frame);` | 不动 |
| TUN 写入无版本假设 | client/core/src/tun.rs:311-319 | `pub fn write_frame_budget(&self, frame: &[u8], max_wait_ms: u64)`（短写循环 + poll 预算） | 不动 |
| DNS 拦截只在 from-OS | client/core/src/wg_device.rs:2947-2951 | `if self.dns.as_ref().is_some_and(\|h\| h.try_ingest(&buf[..len], self.dns_generation)) {`<br>`    self.stats.dns_consumed += 1;`<br>`} else { self.send_from_tun(&buf[..len], now_ms); }` | 不动（入向 DNS 应答本就该落 TUN） |
| 入向 DNS 应答的 v6 形态 | client/core/src/wg_device.rs:2965-3001 | `service_dns_tx` 只 `write_frame_budget(&packet.frame)`（不解析） | 不动；v6 应答无需改 |
| route_audit 与入向无关 | client/core/src/route_audit.rs:10-20 | `format!("…network={}.{}.{}.{}/{}…", addr[0], addr[1], addr[2], addr[3], prefix)` | 仅在管理路由行；v6 路由行会打成 `0.0.0.0/xx`，需随管理面一起改 |

## 3. N2 证据计数与冻结口径（定义位置汇总，影响表见下节）

## 4. 壳层配置生成（Rust 侧）

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| `ShellNetworkConfig.address` 单地址 | client/core/src/connector.rs:6133-6139 | `pub struct ShellNetworkConfig { pub serial: u64,`<br>`    /// Own tunnel address as assigned by management (e.g. "10.64.0.7").`<br>`    pub address: Option<String>,`<br>`    /// 32 when `address` parses as IPv4 … `None` when unparseable (e.g. IPv6 — not supported yet).`<br>`    pub address_prefix_len: Option<u8>,` | 新增 v6 地址 + 前缀字段（尾追加），`address` 保持 v4 语义不变 |
| v6 地址被显式丢弃 | client/core/src/connector.rs:6324-6338 | `if config::parse_ipv4(&ip).is_some() {`<br>`    (Some(ip), Some(prefix.unwrap_or(32)))`<br>`} else {`<br>`    // IPv6 or unparseable: do not hand a bad address to the shell.`<br>`    (None, None)`<br>`}` | v6 地址解析进新字段，而不是返回 `None` |
| 路由列表只有 v4 文本 | client/core/src/connector.rs:6191-6196 | `fn route_network_string(route: &config::Route) -> String {`<br>`    format!("{}.{}.{}.{}/{}", route.addr[0], …, route.prefix_len)` | v6 路由可渲染（`::/0`、`fd2a:…::/64`）并带上族标记 |
| 路由条目结构无族字段 | client/core/src/connector.rs:6089-6093 | `pub struct ShellRouteEntry { pub network: String, pub is_default: bool }` | 新增 `family`（或独立 v6 数组），默认路由要区分 `0.0.0.0/0` 与 `::/0` |
| 默认路由 gate 只认 v4 默认 | client/core/src/connector.rs:6343-6354 | `let is_default = r.network.is_default();`<br>`if is_default && !default_route_allowed { continue; }`<br>`routes.push(ShellRouteEntry { network: route_network_string(&r.network), is_default });` | `::/0` 同样受 gate 管控（或明确独立 gate，需产品决策） |
| 序列化文档 | client/core/src/connector.rs:6423-6536 | `let address = match self.address.as_ref() { … }`<br>`format!("{{{},{},{},{},…,\"routes\":[{}],…,{},{}}}", …, address, address_prefix_len, …, mtu,)` | 尾追加 v6 地址/前缀与 v6 路由（遵守既有 a1947b9 尾追加纪律，不改既有键序） |
| napi 导出（唯一出口） | client/core/src/napi.rs:2085-2086（注册 :246） | `unsafe extern "C" fn napi_connector_network_config(...) -> NapiValue {`<br>`    ret_json(env, crate::connector::connector_network_config_json())` | 无需新增导出；文档内容扩展即可（abi.rs 不参与，仅 dlopen 探针） |
| 上游数据类型 | client/core/src/config.rs:66-70 | `pub struct Route { pub addr: [u8; 4], pub prefix_len: u8 }` | 接口衔接：`Route` 表达不了 v6，需要新增字段/新类型（管理面决策点） |

## 5. 壳层 VpnConfig 构造（ArkTS）

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| 配置结构单地址 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:50-58 | `export interface VpnTunnelConfig {`<br>`  tunnelAddress: string;`<br>`  tunnelPrefixLength: number;`<br>`  interfaceName: string;`<br>`  routes: VpnRouteConfig[];` | 增加 v6 地址/前缀（第二个 LinkAddress 的数据源） |
| 路由项无族字段 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:33-39 | `export interface VpnRouteConfig { destination: string; prefixLength: number; gateway: string; hasGateway: boolean; isDefaultRoute: boolean; isExcludedRoute: boolean; source?: string }` | 增加显式 `family`（避免继续靠 `:` 猜族），并允许 v6 gateway |
| 模板地址 10.99.0.1/32 + 10.99.0.0/24 + 0.0.0.0/0 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:171-196 | `tunnelAddress: '10.99.0.1',`<br>`tunnelPrefixLength: 32,`<br>`routes: [{ destination: '10.99.0.0', prefixLength: 24, … },`<br>`        { destination: '0.0.0.0', prefixLength: 0, …, isDefaultRoute: true }]` | 增加 v6 模板：ULA 主机地址/64、v6 隧道子网路由、可选 `::/0` |
| 只生成一个 LinkAddress，family 硬编码 1 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:709-712 / 742-745 | `const address: vpnExtension.LinkAddress = {`<br>`  address: { address: config.tunnelAddress, family: 1 },`<br>`  prefixLength: config.tunnelPrefixLength`<br>`};`<br>`const vpnConfig: vpnExtension.VpnConfig = { addresses: [address], routes: routes };` | 生成第二个 LinkAddress（`family: 2`）并 `addresses: [v4, v6]` |
| gateway 恒 family 1 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:720-729 | `gateway: { address: routeConfig.gateway, family: 1 },` | v6 路由的 gateway 用 v6 地址 + `family: 2`（否则整份 config 被平台 401 拒） |
| 目的族靠 `:` 猜 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:716-719 | `// N2-H: an IPv6 exclusion destination (a /128 freeze of a v6 endpoint)`<br>`// must carry family 2 …`<br>`const destinationFamily: number = routeConfig.destination.indexOf(':') >= 0 ? 2 : 1;` | 改为读显式 `family`，让 v6 普通路由与 v6 排除路由同源 |
| 快照 → 配置映射只处理 v4 文本 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:248-286 | `const address = net.address !== undefined … ? net.address : base.tunnelAddress;`<br>`routes.push({ destination: parts[0], prefixLength: Number(parts[1]), gateway: address, hasGateway: true, … });` | 消费新增的 v6 地址/路由字段；v6 路由的 gateway 用 v6 隧道地址 |
| 隧道子网路由推导（v4 专用） | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:491-542 | `if (address.indexOf(':') >= 0) { return skipped('', 'not-ipv4'); }`<br>`if (!Number.isInteger(prefix) \|\| prefix > 32 \|\| prefix < 1) { return skipped('', 'prefix-out-of-range'); }`<br>`const network: string = ipv4NetworkAddress(octets, prefix);` | 增加 v6 分支：`fd2a:…::/64` → v6 隧道子网路由（新的 skip token 需登记） |
| DNS 服务器只接受严格 v4 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:308-331 | `if (isStrictTargetIpv4(resolver)) { dnsServers.push(resolver); … routes.push({ destination: resolver, prefixLength: 32, gateway: address, … source: 'local-dns' }); }` | 若 DNS 仍 v4-only（见 §7 结论）保持不动，但需在注释里写明「v6 resolver 主动忽略」 |
| 默认路由 gate 按 `isDefaultRoute` 一刀切 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:386-406 | `if (!config.routes[i].isDefaultRoute) { held.push(config.routes[i]); }` | `::/0` 是否与 `0.0.0.0/0` 同 gate（同进同出）需明确并体现在 gate 判定里 |
| 排除集/证据集复制函数漏字段 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:362-377 / 386-406 / 491-542 / 645-689 | 每个函数都是「原样复制字段清单」：`{ tunnelAddress, tunnelPrefixLength, interfaceName, routes, dnsServers, searchDomains, mtu, peerEndpoint }` | 新增 v6 字段后必须逐个补齐（5 处复制点 + `NetBirdN2Evidence` 2 处），漏一处就静默丢 v6 |
| N2 证据配置复制 + 清空 dnsServers | client/entry/src/main/ets/vpnextensionability/NetBirdN2Evidence.ets:120-130 / 160-168 | `routes: config.routes.filter((route) => !route.isExcludedRoute),`<br>`return { tunnelAddress: …, tunnelPrefixLength: …, dnsServers: [], mtu: …, peerEndpoint: … };` | 同上：复制 v6 字段 |
| 路由行校验已接受 family 1\|2 | client/entry/src/main/ets/vpnextensionability/NetBirdRouteValidation.ets:145 / 187 / 288-300 | `collect(violations, i, source, 'family', optionalFamilyKind(entry.family));`<br>`const family = typeof entry.destination === 'string' ? (entry.destination.includes(':') ? '2' : '1') : '0';` | 自检/日志按显式 family 输出（v6 路由不再被算成 family=1） |
| 排除集已会造 v6 /128 family=2 | client/entry/src/main/ets/vpnextensionability/NetBirdEndpointExclusion.ets:250-280 | `prefix = 128;`（v6 端点冻结 /128） | 说明：v6 **排除**路由已是既有能力，缺的只是 v6 **隧道内部**路由 |
| selfcheck 用例（会挡改动） | client/entry/selfcheck/run-local-dns.mts:37 | `check('one exact IPv4 host route enters TUN', hosts.length === 1 && … hosts[0].destination.address.family === 1);` | 现断言「恰好 1 条 host 路由且 family=1」；加 v6 后需改写/增列 |
| selfcheck 用例（family 契约） | client/entry/selfcheck/run-route-validation.mts:95-99 / 167-169 | `const plain = { destination: '10.99.0.0', prefixLength: 24, gateway: '10.99.0.1', … };`<br>`const r5 = v.validateRouteEntries([{ ...plain, family: 3 }], iface);`<br>`check('T5 family=3 -> kind=range', …)` | 需补 v6 条目用例（family=2 通过、family=1 的 v6 文本应拒） |

## 6. 壳层 UI / 状态

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| 本机网络卡的「叠加地址」 | client/entry/src/main/ets/pages/Index.ets:3099-3106 | `rows.push({ label: '叠加地址', value: this.networkPrefixText(network) });`<br>`rows.push({ label: '路由', value: routesText(network) });` | 显示第二个（v6）NetBird IP（官方 `netbird status` 同时给 NetBird IP / NetBird IPv6） |
| 叠加地址来自单一 prefix | client/entry/src/main/ets/vpnextensionability/NetBirdUiModel.ets:301-309 / 596-609 | `prefix: string \| null;`<br>`// null when the core sent no IPv4 address (IPv6 is not modelled yet).`<br>`export function networkPrefix(address, prefixLen)` | 增加 `prefix_v6`（并保留 v4 字段名不变） |
| 路由行渲染 | client/entry/src/main/ets/pages/Index.ets:871-874 / 3118-3121 | `return route.is_default === true ? \`${route.network}（默认路由）\` : route.network;`<br>`rows.push({ label: \`路由 ${i + 1}\`, value: routeLine(route) });` | v6 路由原样可读；`::/0` 与 `0.0.0.0/0` 不能都叫「默认路由」而不区分 |
| 默认路由文案写死 v4 | client/entry/src/main/ets/pages/Index.ets:906 | `return '已下发（0.0.0.0/0 默认路由）';` | 按族分别表述 |
| 路由选择页文案写死「IPv4 / 不处理 IPv6」 | client/entry/src/main/ets/pages/Index.ets:7160-7164 | `Text('按网络（NetID）选择要走隧道的 IPv4 路由；…' + '当前版本不处理 DNS / IPv6；出口节点…')` | v6 路由可被选择后此说明作废，必须重写（否则 UI 与行为互相矛盾） |
| 对端「NetBird IP」取第一个 /32 | client/entry/src/main/ets/vpnextensionability/NetBirdUiModel.ets:402-425 | `if (slashAt < 0 \|\| raw.substring(slashAt + 1) === '32') { return bare; }` | v6 对端地址是 /128，当前会退化成 fallback；需区分族后取各自地址 |
| 对端详情「对端网络」 | client/entry/src/main/ets/pages/Index.ets:833 | `lines.push(\`NetBird IP：${peer.ip.length > 0 ? peer.ip : '未知'}\`);` | 增加 v6 行（现状只有一条） |
| 侧栏状态卡 | client/entry/src/main/ets/pages/Index.ets:5436-5441 | `RailInfoRow({ label: 'NetBird IP', value: this.homeAddressText(), copyValue: this.homeAddressText(), … })` | 加第二行/合并显示 v6（官方 status 两条并列） |
| 核心侧 peer 前缀 JSON 只渲染 v4 | client/core/src/wg_device.rs:3844-3852 | `.map(\|&(ip, prefix_len)\| format!("\"{}.{}.{}.{}/{prefix_len}\"", ip[0], ip[1], ip[2], ip[3]))` | v6 allowed_ips 要能出现在 `wg_peers[].allowed_ips`，否则 UI 的「对端网络」永远没有 v6 |
| 核心侧 peer 摘要 vpn_addresses | client/core/src/connector.rs:6109-6112 / 6378-6382 | `vpn_addresses: p.allowed_ips.iter().map(route_network_string).collect(),` | 同上（依赖 `route_network_string` 支持 v6） |
| `status_events.rs` 不承载地址 | client/core/src/status_events.rs:100 (`fn edge`) / 全文件 285 行 | `pub fn edge(reason: &'static str) { … }`（只有 revision/唤醒） | **无需改动**：状态上报告不经过它；地址/路由走 `connector_status()`/`connector_network_config()` |
| 路由选择分区（VPE 侧） | client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets:2950-2952 / 6505-6510 | `'VPN_ROUTE_SELECTION_INVALID\|requestId=…\|stage=route-selection\|'`<br>`merged = gateDefaultRoutes(merged, …);` | v6 路由须走同一 apply/重建议路，否则 create 后无法追加（VpnConfig 在 create 时冻结） |

## 7. DNS

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| TUN 内 DNS 包识别 v4-only | client/core/src/dns_runtime.rs:95-105 | `pub fn is_dns_packet(&self, frame: &[u8]) -> bool {`<br>`    let Ok(ip) = Ipv4Packet::new_checked(frame) else { return false; };`<br>`    if ip.version() != 4 \|\| ip.dst_addr() != self.runtime_ip \|\| ip.frag_offset() != 0 \|\| ip.more_frags() {`<br>`        return false;` | 明确保持 v4-only（与官方一致）；v6 DNS 包按「不在本地代理语义内」处理而不是静默落 `short_frame_drops`（需一句显式判定 + 注释） |
| 本地服务地址类型 | client/core/src/dns_runtime.rs:65 / 198-214 | `runtime_ip: Ipv4Addr,`<br>`DnsTransport::new(runtime_ip, mtu, generation)` | 若坚持 v4-only，保持；若要 v6 DNS，必须整链改类型（见下） |
| userspace netstack 监听 v4:53 | client/core/src/dns_transport.rs:126-127 / 142-149 / 158-186 | `runtime_ip: Ipv4Addr,`<br>`a.push(IpCidr::new(IpAddress::Ipv4(runtime_ip), 32))`<br>`socket.bind((runtime_ip, 53)).unwrap();`<br>`s.listen((runtime_ip, 53)).unwrap();` | 官方同款（service_listener.go:262-267「IPv4-only: all peers have a v4 overlay address, and DNS config points to v4」）⇒ **不新增 ::1 监听** |
| 本地代理地址推导 v4-only | client/core/src/dns_resolver.rs:476-500 | `pub fn runtime_ip_from_cidr(cidr: &str) -> Result<Ipv4Addr> {`<br>`    let (ip, bits) = cidr.split_once('/')…`<br>`    let last = (u32::from(ip) \| host_mask)…checked_sub(1)…` | 保持 v4；v6 主机地址不参与 DNS 代理地址计算（ULA /64 不做 LastIP-1） |
| 由 map 地址推导 DNS IP | client/core/src/connector.rs:2362-2366 / 2396 | `let ip = match map.peer.as_ref().and_then(\|p\| p.address.as_deref()) {`<br>`    Some(raw) => crate::dns_resolver::runtime_ip_from_cidr(raw).map_err(\|_\| "resolver-ip-invalid-cidr")?,`<br>`    None => slot.local.local_resolver_ip.parse().map_err(\|_\| "peer-cidr-missing")?,` | v6 地址进来时不得让 DNS 启动失败（当前会 `resolver-ip-invalid-cidr`，需按族跳过） |
| upstream 服务器类型 | client/core/src/socket_supply.rs:380 / 427-431 / 431 | `dns_servers: Mutex<Vec<Ipv4Addr>>,`<br>`pub fn set_dns_servers(&self, servers: Vec<Ipv4Addr>)` | v6 上游 resolver 不支持（shell 侧 `socket_supply_dns_servers` 亦然），需显式登记残余 |
| AAAA 记录处理 | client/core/src/dns_resolver.rs:373 / 432-433 | `if kind != RecordType::A && kind != RecordType::AAAA {`<br>`return Err(err("external CNAME supports A/AAAA only"));` | **已支持 AAAA**（本地 mesh 区应答），v6 overlay 启用后无需改；测试已存在（dns_resolver.rs:635/650/674） |
| 本地 DNS 的 /32 路由（壳侧） | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:311-329 | `routes.push({ destination: resolver, prefixLength: 32, gateway: address, hasGateway: true, isDefaultRoute: false, isExcludedRoute: false, source: 'local-dns' });` | 保持 v4 /32；若哪天支持 v6 resolver，这里要族感知 |

## 8. MTU

| 改动点 | 文件:行 | 现状片段 | 目标 |
|---|---|---|---|
| 核心默认 MTU = 1280 | client/core/src/config.rs:166 | `pub const DEFAULT_MTU: u16 = 1280;` | 保持（1280 恰是 IPv6 最小 MTU，v6 帧不被影响） |
| MTU 下限 576 < v6 最小 | client/core/src/config.rs:167-170 | `/// Accepted MTU envelope: 576 = IPv4 minimum, 1500 = Ethernet …`<br>`pub const MTU_MIN: u16 = 576;`<br>`pub const MTU_MAX: u16 = 1500;` | 启用 v6 overlay 后下限须提到 1280（或按族拒绝 <1280 的通告），否则一条 576..1279 的隧道上 v6 直接不可用 |
| TUN 读缓冲 2048 | client/core/src/tun.rs:44-48 | `/// One TUN frame read buffer (>= the tunnel MTU 1280 — the official client's`<br>`/// `iface.DefaultMTU` …`<br>`pub const READ_BUF: usize = 2048;` | 不需要改（v6 头 40B 比 v4 20B 多 20B，1280+40 ≪ 2048） |
| WG 工作缓冲 2048 | client/core/src/wg_device.rs:232-234 | `/// One WG datagram / one TUN frame working buffer (… >= the`<br>`/// default MTU 1280 … + transport overhead).`<br>`pub const WG_BUF: usize = 2048;` | 不需要改 |
| relay 载体封装开销登记 | client/core/src/wg_device.rs:200-207 | `//! - **MTU / 封装开销**（登记，spec §7.2）：Transport 帧 = 2B 头 + 36B id`<br>`//!   ⇒ 38B 固定开销，再套 WS 客户端帧 …`<br>`//!   超限…8782B` | 注释里「1280 也安全」的算式对 v6 同样成立，但应补一句 v6 头多 20B 的核算 |
| 壳层 MTU 常量与选择 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:87 / 93-94 / 108-119 | `export const DEFAULT_TUNNEL_MTU: number = 1280;`<br>`export const TUNNEL_MTU_MIN: number = 576;`<br>`export function selectTunnelMtu(baseMtu, announced)` | 同 config.rs：v6 生效后下限须 1280（两处必须一致，否则 Rust 放进来的通告 MTU 会被壳层用另一套规则判） |
| 模板 mtu 字段 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:194 | `mtu: DEFAULT_TUNNEL_MTU,` | 不动 |
| 平台写入点 | client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:752 | `vpnConfig.mtu = config.mtu;` | 不动 |

---

# N2 冻结口径影响表

| 计数器 / 不变式 / 文档 | 定义位置 | 当前语义 | 改为转发后必须修订什么 | 引用它的测试 / 文档 |
|---|---|---|---|---|
| `short_frame_drops` | wg_device.rs:399（doc :398）；自增 :2659 | 「出向帧不可解析为 IPv4（过短 / 非 IPv4）」总数——**v6 帧全部落这里** | 语义收紧为「v4 解析失败」；v6 不再计入。若保留该计数器统计 v6，则「帧去哪了」永远说不清 | `tests/wg_e2e.rs:653-657`（+2：一个 10B 短帧 + 一个 20B v6 帧） |
| `decode_fail`（tee） | wg_device.rs:590（doc :870-879）；自增 :1181 | 「`parse_ipv4_frame` 拒绝的全部帧」 | v6 转发后恒 0（v6 不再进拒绝分支）；必须重述口径并说明「0 不等于没有 v6 流量」 | `wg_device.rs:5122/5282/5329`；`n2_log_samples.rs:155`；`n2h_device_tee.rs:486` |
| `dropped`（tee） | wg_device.rs:591；自增 :1192 | 「解码成功但不在冻结捕获集」 | **风险点**：若 tee 开始解析 v6，v6 帧会从 `decode_fail` 掉进 `dropped`——同一个数字换了含义，必须显式决策（保留 v6 为 decode_fail？还是新计数器？） | 同上 |
| `tee_frames` / `frames=` | wg_device.rs:589 :1176 / 行字段 :919 | 交给 tee 的 from-OS 帧数 | 不变（但需保证 v6 帧仍逐帧进 tee，不能被 `send_from_tun` 提前吞掉） | `wg_device.rs:5169-5178` |
| 不变式 `frames = decode_fail + dropped + Σ N2_TUN_DEST.frames` | wg_device.rs:877-879；测试 :5175-5178；文档 n2-log-formats:100 | 区间连续性的机械对账 | 式子本身仍成立；但 `decode_fail→0` 使其失去「v6 去哪了」的解释力，必须在文档追加「v6 转发计数」或显式声明该项不可观测 | docs/n2-log-formats-20260928.md:100 |
| `fail_v4` / `fail_v6` / `fail_other` | wg_device.rs:615-617；record :623-628；行字段 :921 | 被拒帧按 byte0 高 4 位分桶 | `fail_v6` 转发后恒 0；字段保留（判据依赖其存在），但需在文档写明「恒 0 是设计而非证据」 | docs/n2-log-formats-20260928.md:115；wg_device.rs:5169 |
| `Ipv6FailWitness`（`ipv6_out_of_scope` / `ipv6_other` / `ipv6_scope` / `ipv6_next` / `first_v6_*`） | wg_device.rs:653-695（record :703-740）；行字段 :922-925 | 被拒 v6 帧的控制类/非控制类分类与头部见证 | **整套 witness 会恒空**（无 v6 帧进拒绝分支）。要么删（会破坏判据字段契约）、要么保留并声明恒 0——**冻结判据 (ii) `decode_fail == ipv6_out_of_scope` 退化为 0==0**，这是本次改动最实质的判据削弱点 | docs/n2-log-formats-20260928.md:103-107/123-134；docs/n2-tun-ipv6-decode-approval-record.md:14-18（R1/R2）；docs/native-nx-governance.md:227-229；`wg_device.rs:5282/5329`；`n2h.rs:2456/2484` |
| R1–R5 + F1 批准文本 | docs/n2-tun-ipv6-decode-approval-record.md:14-19；docs/n2-log-formats-20260928.md:100-141 | 「v6 帧只登记不转发」是整套修订的前提 | 转发 v6 与 R5「负扫描覆盖仍是 IPv4-only」直接冲突：要么新增一轮修订（v4.4）把「v6 转发帧」纳入覆盖口径，要么明确「v6 转发后 N2 负扫描对 v6 完全失效」并记残余 | docs/n2-tun-ipv6-decode-registration-20261001.md:5/26；docs/native-nx-governance.md:221-230 |
| 冻结件 R3 下限例外 | docs/n2-device-evidence-preregistration-draft-v2-20260928.md:39（经 approval-record:16 转述） | 「帧丢失/解码失败均 invalid/UNSAT」+ v6 控制类唯一例外 | 转发后 v6 帧既不丢也不失败——R3 例外失去对象，需重述（且不得事后追认旧证据，approval-record:28） | 同上 |
| `RESIDUAL_SCOPE` 中的「IPv6: TUN 帧解析与端点枚举均为 IPv4-only」 | n2h.rs:77-86（第 85 行） | 残余范围声明：v6 完全不在覆盖内 | v6 overlay 启用后该句变假，须改为「v6 帧按 vX 转发并计数」类表述；否则证据文档自相矛盾 | `tests/n2h_isolation.rs:157`（仅断言字段存在）；docs/n2-log-formats:107 |
| `N2_TUN_FRAMES`（seen/control/production/leaks） | wg_device.rs:998；n2_control.rs:23-28 / totals :113 / scan :61 | 控制/生产帧分类，基础是 `parse_ipv4_frame`（v6 直接 `?` 返回 None → 既不 control 也不 production） | v6 帧永远不计入 production/leaks；若要覆盖必须扩 scan。判据文档只把它列为行格式冻结 | docs/n2-log-formats-20260928.md:83-88 |
| N2 目的 tee 的目的地表 `[u8;4]` | wg_device.rs:580 (`targets: Vec<[u8;4]>`)、800 (`N2DestinationRow.dst`)、805 (`sources`)、981 (`dest_line`) | 冻结捕获目标是 v4 地址 | v6 目的无法表达 → 无法证明「v6 内层零命中」；需新增 v6 目的表或显式记残余 | docs/n2-log-formats-20260928.md:88；n2h RESIDUAL_SCOPE:83 |
| 采集器 tee 的 5 元组回填 | n2h_collector.rs:1744-1747 | `match crate::n2h::parse_ipv4_frame(frame) { Some(v) => …  None => ([0,0,0,0],[0,0,0,0],0,0) }` | v6 帧的 marker 扫描仍有效（子串匹配），但 5 元组恒 0——v6 转发后这条「诚实退化」要写清 | — |
| OB-08（声明范围内 IPv6 核验）/ OB-09（首轮 IPv6 能力与失败边界探测） | docs/open-obligations-ledger.md:36-37 | 两者均 `open`：OB-08 由「声明 IPv6 的那个门」承担，OB-09 归 N6 观察项 | **本次改动就是 OB-08 的触发条款**（冻结配置一旦声明 v6 地址或路由，该门须在判据预注册显式列 E4 IPv6 核验，缺列即审查 blocker）；OB-09 的「首轮 IPv6 能力与失败边界」须在同门落盘 | docs/open-obligations-ledger.md:36-37/93 |
| 文档代码行号引用 | docs/n2-log-formats-20260928.md:90（`stats_line:525-530`）、:95（`on_tun_frame:621-658`） | 指向实现位置 | 实际为 `stats_line`:910、`on_tun_frame`:1173-1216；本次修订时应一并订正（当前引用已失效） | 同上 |

---

# 需要改写的现有测试

| 测试名 | 文件:行 | 当前断言 | 是否冻结判据 |
|---|---|---|---|
| `allowed_ips_longest_prefix_routes_and_unmatched_drops` | client/core/tests/wg_e2e.rs:613（关键断言 :653-657） | `write_tun(&a, &[0x60, 0, …20B…]); assert_eq!(a.stats().short_frame_drops, short0 + 2);`——把 20B v6 帧与 10B 短帧同等计短帧 | 否（N2 文档未引用） |
| `ipv4_frame_parser_rejects_prefixed_ipv6_and_bad_header_shapes` | client/core/src/n2h.rs:2367（v6 断言 :2381-2390） | `assert!(parse_ipv4_frame(&nd).is_none());`（NS 帧必须被拒） | 是——docs/native-nx-governance.md:227 明写「`n2h::parse_ipv4_frame` 判据与其单测」不动 |
| `ipv6_view_walks_the_chain_and_extracts_header_metadata` | client/core/src/n2h.rs:2456 | v6 头/链尾/dport 解析结果（分类器基础） | 是（R1 落地件） |
| `ipv6_control_class_needs_link_scope_icmpv6_type_and_hop_limit` | client/core/src/n2h.rs:2484 | 控制类四条件 | 是（R1） |
| `session_destination_reports_tee_continuity_counters_and_gap_fields` | client/core/src/wg_device.rs:5122（逐字节断言 :5169-5170，不变式 :5175-5178） | `N2_TUN_TEE_STATS\|frames=5\|decode_fail=3\|…\|fail_v6=1\|ipv6_other=1\|…`——v6 帧必须计入 decode_fail | 是（R1/R2 字段契约的字节级夹具） |
| `session_tee_stats_registers_link_scoped_ipv6_control_frames_out_of_scope` | client/core/src/wg_device.rs:5282 | 5 个链路本地/链路组播控制帧 → `ipv6_out_of_scope=5`、`fail_v6=5`、`decode_fail=5` | 是（R1 核心用例） |
| `session_tee_stats_names_a_non_control_ipv6_frame_with_a_full_destination` | client/core/src/wg_device.rs:5329 | 全局单播 v6 UDP → `ipv6_other=1` + 完整 16B 目的见证（R4） | 是（R4 判据） |
| `both_directions_enter_the_tee_and_match_device_stats` | client/core/tests/n2h_device_tee.rs:414（断言 :486） | `assert_eq!(a1.short_frame_drops - a0.short_frame_drops, 0);`（场景里不应有短帧） | 否（但会因 v6 引入后场景扩充而受影响） |
| `n2_log_samples` 的 TEE 夹具（`tee_stats_sample`） | client/core/tests/n2_log_samples.rs:155-161（使用 :182）；夹具 client/core/tests/fixtures/n2-log-samples.txt:22 | 3 帧 → `frames=3\|decode_fail=1\|dropped=1\|fail_other=1`，行内容与夹具逐字节一致 | 是（docs/native-nx-governance.md:228「字段拼写以实现与 `client/core/tests/fixtures/n2-log-samples.txt` 为准」） |
| `full_and_closed_ingress_consume_and_count_drops` | client/core/src/dns_runtime.rs:1109 | 用 v4 UDP:53 帧灌 ingress，验证 full/closed 计数 | 否（但说明**没有** v6 DNS 拦截用例——见下节） |
| `ordinary_udp_preserves_records_edns_and_filters_unrelated_packets`（及 dns_transport_memory.rs:275） | client/core/tests/dns_transport_memory.rs:275 附近 | `assert!(server.is_dns_packet(&p)); p[16..20] = [1,2,3,4]; assert!(!server.ingest(&p, 0));` | 否 |

---

# 未找到 / 不确定项

1. **`docs/n2-protect-ordering-equivalence-20260927.md` 与这组计数器无关**：grep `TEE_STATS|decode_fail|ipv6|N2_TUN_DEST` 零命中。任务清单把它列为引用方，实际它不是引用者（它讲 protect 调用顺序）。
2. **`status_events.rs` 不承载地址/路由上报**：全文 285 行只有 `edge()` 去抖与唤醒（:100），无地址字段。§6 里该项判为「无需改动」，已如实标注。
3. **没有任何测试断言「v6 DNS 包被拒/被绕过」**：`is_dns_packet`(dns_runtime.rs:95) 对 v6 的行为（`Ipv4Packet::new_checked` 失败 → false → 落到 `send_from_tun` → `short_frame_drops`）**没有被任何测试覆盖**。
4. **官方 v6 exit 的具体实现未逐行核到 `iface`**：`refs/netbird/client/iface/iface.go` 里 grep `fd00|ULA|IPv6|ipv6` 无命中（ULA 下发在 management/route 层，不在本次允许的三个官方目录内）。可核到的是 `internal/routemanager/manager.go:753` 的「v4/v6 exit 成对」注释与 `internal/routemanager/systemops/systemops_generic.go:229-236` 的「v6 非激活时加 blackhole split-default；激活时管理面送 `::/0` 走专用 handler」。**fd2a:85e7:f05b:9218::/64 这个具体网段的分配路径未验证**（属管理面同事范围）。
5. **`refs/netbird` 不是 git 工作树**（`git log` exit 128），无法确认检出对应的官方 commit 号；`iface.DefaultMTU`/`iface.go:29` 这类行号引用沿用仓库内既有注释的说法，未二次核对。
6. **`10.99.0.1/32` 模板地址的来历**：注释只说是「MR4-verified base shape」(NetBirdVpnConfig.ets:51-52/141-143)，没有文档解释为何是 10.99.0.0/24 这个网段；v6 侧对应的「MR4 验证过的 ULA 模板」**不存在**，需要新定（不能从现有代码推出）。
7. **`::/0` 是否应与 `0.0.0.0/0` 共用同一个 gate**（`default_route_decision` + `isDefaultRoute`）：代码里没有先例，官方 routemanager 是「成对」语义（manager.go:753-753 的 `mirrorV6ExitPairSelections`），但我们的 gate 是「数据面就绪才放默认路由」。这是产品/治理决策，不是代码事实。
8. **`wg_peers[].allowed_ips` 目前不携带 fqdn 之外的族信息**，UI 的 `peerOverlayIp`(NetBirdUiModel.ets:402) 用「第一个 /32 或首个条目」选地址；v6 的 /128 会走进 fallback 分支——实际呈现效果未在设备上验证过（本次只读，未运行）。
