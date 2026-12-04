只读调研产出，2026-12-03，SDK 26.0.0.105 / API 26，未改代码未构建未操作设备

## 结论摘要

1. **API 层有明确 IPv6 声明，但只是"文档声明"。** `VpnConfig` 有独立开关 `isIPv6Accepted?: boolean`（@since 11，**默认 false**，注释原文："If the IPv6 is supported, you need to configure IPv6 addresses in **addresses**"）；`addresses` 类型接受 `family: 2`；`RouteInfo.isDefaultRoute` 的注释逐字写明"IPv6 default route 指 destination 为 **::/0**"。官方文档与示例**没有任何 IPv6 例子**。
2. **运行时零证据。** 全仓库/全证据中没有一次真机 `create()` 提交过合法的 v6 `LinkAddress` 或 v6 路由；我方从未设置过 `isIPv6Accepted`（默认 false），因此"当前 v4-only 配置下平台是否仍向 vpn-tun 装 v6 路由"这个问题在现有证据下**不可判定**。
3. **唯一一次 family=2 条目上机被 401 拒，但归因是"地址字符串非法"，不是"family 2 不支持"。** 那次条目的 `address` 是 `IP:port` 形态，平台日志 `invalid ip address/ParseAddress failed`。仓库内两处措辞互相矛盾，本报告按"字符串解析失败"采信。
4. **5 个 v6 控制帧（MLDv2/RS 形态）证明 vpn-tun 的内核 v6 栈未关，但不证明 netmanager 会接受 v6 地址/装 v6 路由** —— 前者是内核行为，后者是 VPN 服务的配置落库行为，两层不同。
5. 建议：**先做最小真机探针**（`isIPv6Accepted: true` + 一个 ULA `/64` 地址 + 一条 v6 内网路由，**第一轮不加 `::/0`**），以 `ip -6 addr/route/rule` 实读为唯一判据，`create` 成功不算通过。
6. 探针前**不要**把 v6 overlay 纳入主线实现：混合 family 被拒会整包拒绝（VPN 直接建不起来），且会破坏三处钉死的自检。

---

## SDK 类型定义抄录

**定位依据**：[toolchain-baseline.md](/home/worker/work/base/netbird-harmonyos/docs/toolchain-baseline.md#L14-L28) 登记 `<CLT>` = `/home/worker/harmonyos/command-line-tools/26.0.0.821`，SDK API 根为 `<CLT>/sdk/default/openharmony/ets/api/`（实测存在）。本次实读版本：**Ohos_sdk_public 26.0.0.105 / API 26 Release**，读取时间 2026-12-03。

### 1. [`@ohos.net.vpnExtension.d.ts`](/home/worker/harmonyos/command-line-tools/26.0.0.821/sdk/default/openharmony/ets/api/@ohos.net.vpnExtension.d.ts)（391 行，全文实读）

文件头（`#L16-L18`、`#L49-L51`）：

```
 * @file Enhanced VPN Management
 * @kit NetworkKit
 * @syscap SystemCapability.Communication.NetManager.Vpn
 * @since 11
```

类型别名（`#L53-L66`，**`LinkAddress` / `RouteInfo` 直接复用 connection 模块**）：

```ts
    export type LinkAddress = connection.LinkAddress;
    export type RouteInfo = connection.RouteInfo;
```

`create()`（`#L198-L210`）：

```ts
         * @param { VpnConfig } config - VPN configuration.
         * @returns { Promise<number> } Promise used to return the result, which is the file descriptor of the virtual network
         *     interface card (vNIC).
         * @throws { BusinessError } 401 - Parameter error.
         * @throws { BusinessError } 2200001 - Invalid parameter value.
         ...
        create(config: VpnConfig): Promise<number>;
```

`generateVpnId()`（`#L211-L227`，**唯一一处成文的"仅 IPv4"限制**）：

```ts
         * > **NOTE**
         * >
         * > Currently, the multi-VPN capability of the system supports only IPv4.
         * @since 20
        generateVpnId(): Promise<string>;
```

`VpnConfig` 全文（`#L277-L389`，逐字）：

```ts
    export interface VpnConfig {
        /**
         * Unique VPN ID.
         * @since 20
         */
        vpnId?: string;
        /**
         * IP addresses of vNICs. Before API version 23, a maximum of 64 IP addresses are supported. Starting from API
         * version 23, a maximum of 2000 IP addresses are supported.
         * @since 11
         */
        addresses: Array<LinkAddress>;
        /**
         * Route information of the vNIC. Before API version 23, a maximum of 1024 routes can be configured. Starting from
         * API version 23, a maximum of 10,000 routes can be configured.
         * @since 11
         */
        routes?: Array<RouteInfo>;
        /**
         * IP address of the DNS server. After the IP address is configured, when the VPN is active and proxy-enabled
         * applications access the Internet, the configured DNS server will be used for DNS queries.
         * @since 11
         */
        dnsAddresses?: Array<string>;
        /**
         * List of DNS search domains.
         * @since 11
         */
        searchDomains?: Array<string>;
        /**
         * Maximum transmission unit (MTU), in bytes. The value range is [576,1500].
         * @since 11
         */
        mtu?: number;
        /**
         * Whether IPv4 is supported. The value **true** indicates that the IPv4 is supported, and the value **false**
         * indicates the opposite. The default value is **true**.
         *
         * Note: If the IPv4 is supported, you need to configure IPv4 addresses in **addresses**.
         * @since 11
         */
        isIPv4Accepted?: boolean;
        /**
         * Whether IPv6 is supported. The value **true** indicates that the IPV6 is supported, and the value **false**
         * indicates the opposite. The default value is **false**.
         *
         * Note: If the IPv6 is supported, you need to configure IPv6 addresses in **addresses**.
         * @since 11
         */
        isIPv6Accepted?: boolean;
        /**
         * Whether the built-in VPN is supported. ... The default value is **false**.
         * @since 11
         */
        isInternal?: boolean;
        /**
         * Whether the blocking mode is used. ... The default value is **false**.
         * @since 11
         */
        isBlocking?: boolean;
        /**
         * List of trusted applications ... Before API version 23, a maximum of 64 trusted application bundle names
         * can be configured. Since API version 23, a maximum of 256 ... configured.
         *
         * **Note**: Configure either **trustedApplications** or **blockedApplications** as they are mutually exclusive.
         * @since 11
         */
        trustedApplications?: Array<string>;
        /**
         * List of blocked applications ... same caps ...
         * **Note**: Configure either **trustedApplications** or **blockedApplications** as they are mutually exclusive.
         * @since 11
         */
        blockedApplications?: Array<string>;
    }
```

> 关键：`isIPv6Accepted` **@since 11 就有**（不是新加能力），且默认 **false**；`dnsAddresses` 是 `Array<string>`，**没有 family 字段**，v6 DNS 只能靠字面量形态表达；`dhcp`/`dns6`/`ra` 之类字段**不存在**。
> `js/api/` 下的同名副本与 `ets/api/` 版本经 `diff` 实测**逐字节相同**。

### 2. [`@ohos.net.connection.d.ts`](/home/worker/harmonyos/command-line-tools/26.0.0.821/sdk/default/openharmony/ets/api/@ohos.net.connection.d.ts)（相关段实读）

`RouteInfo`（`#L2163-L2218`）：

```ts
    export interface RouteInfo {
        /** NIC name.  @since 8 */
        interface: string;
        /** Destination address.  @since 8 */
        destination: LinkAddress;
        /** Gateway address.  @since 8 */
        gateway: NetAddress;
        /**
         * Whether a gateway is present. Whether a gateway is available. The value **true** indicates that a gateway is
         * available, and the value **false** indicates the opposite.
         * @since 8
         */
        hasGateway: boolean;
        /**
         * Whether the route is the default one. ... The value **true** indicates that
         * the route is the default route, and the value **false** indicates the opposite.
         *
         * Note: The IPv4 default route refers to the route whose destination address is **0.0.0.0/0**. The IPv6 default
         * route refers to the route whose destination address is **::/0**.
         * @since 8
         */
        isDefaultRoute: boolean;
        /**
         * Whether the route is excluded. ... @since 20
         */
        isExcludedRoute?: boolean;
    }
```

`LinkAddress`（`#L2219-L2240`）：

```ts
    export interface LinkAddress {
        /** Link address.  @since 8 */
        address: NetAddress;
        /** Length of the link address prefix.  @since 8 */
        prefixLength: number;
    }
```

`NetAddress`（`#L2241-L2277`，**family 取值含义的唯一成文出处**）：

```ts
    export interface NetAddress {
        /** Network address.  @since 8 */
        address: string;
        /**
         * Address family identifier. The value is **1** for IPv4 and **2** for IPv6. The default value is **1**.
         * @crossplatform [since 24]  @atomicservice [since 12]  @since 8
         */
        family?: number;
        /** Port number. The value range is [0, 65535]. The default value is **0**.  @since 8 */
        port?: number;
    }
```

`RouteInfo` **没有** `metric` 字段（任务清单里提到的 `metric` 在 API 26 的 `RouteInfo` 中**不存在**；同名概念只出现在 `ConnectionProperties` 等其他类型里）。`prefixLength` **未声明取值范围**。

### 3. 官方线上文档（补充，2026-12-03 抓取）

- [js-apis-net-vpnExtension.md](https://raw.githubusercontent.com/openharmony/docs/master/zh-cn/application-dev/reference/apis-network-kit/js-apis-net-vpnExtension.md)：`VpnConfig` 表逐字"`isIPv6Accepted`｜boolean｜否｜是｜是否支持IPv6。true表示支持，false表示不支持, 默认值为false。<br>**注意**：若支持IPv6功能，需要在addresses中配置IPv6类型的IP地址。"；`create` 示例的 config 只用 `family:1`。
- [net-vpnExtension.md（连接VPN 开发指南）](https://raw.githubusercontent.com/openharmony/docs/master/zh-cn/application-dev/network/net-vpnExtension.md)：`VPN Config参数说明` 同表；示例 `addresses: [{ address: { address:'192.x.x.5', family:1 }, prefixLength:24 }]`、`routes: [{ interface: 'vpn-tun', destination: {... family:1 }, ... }]`，并注释"VPN虚拟网卡接口名固定为**vpn-tun**"。
- **两份文档都没有任何 IPv6 示例、没有 v6 路由说明、没有"混合 family 是否允许"的表述。** 唯一的 IPv6 相关限制性文字是 `generateVpnId` 的"当前系统多VPN能力仅支持IPv4"。

---

## 字段对应表（HarmonyOS VpnConfig ↔ Android VpnService.Builder）

Android 侧列以仓库内 [device_android.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/iface/device/device_android.go) / [adapter.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/iface/device/adapter.go) 的 `TunAdapter` 参数 + AOSP 公共 API 语义给出（**本机未检视 android.jar**，标注 ※ 者需另核）。

| 能力 | HarmonyOS `VpnConfig` | Android `VpnService.Builder` | v6 相关性与备注 |
|---|---|---|---|
| 接口地址 | `addresses: LinkAddress[]`，每项 `{address:{address,family},prefixLength}` | `addAddress(String, int)`（族由地址字符串推断） | **OHOS 显式 `family`，是多条地址、可选混合族的唯一表达位**；Android 加 v6 地址即隐式允许 v6 族 |
| 族开关 | `isIPv6Accepted`（默认 **false**）/ `isIPv4Accepted`（默认 true） | `allowFamily(AF_INET6)`（※ 语义近似，非逐字同构） | **最关键的差异**：OHOS 必须显式置 true，否则文档语义是"不支持 IPv6"；Android 无独立布尔开关 |
| 路由目的 | `routes[].destination: LinkAddress` | `addRoute(String, int)` / `addRoute(IpPrefix)` | 两者都能写 `::/0` 或 ULA 前缀 |
| 默认路由 | `routes[].isDefaultRoute` + destination `::/0` | `addRoute("::", 0)`（无 boolean 位） | **OHOS 的 `isDefaultRoute` 注释逐字给出 `::/0`，这是平台侧唯一成文的 v6 默认路由契约** |
| 排除路由 | `routes[].isExcludedRoute?`（@since 20） | 无同名；API 33 起有 `excludeRoute`/`addDisallowedRoute`（※ 未核），NetBird 不用它 | 我方端点排除方案在 Android 侧其实是走 `protect(fd)`（`TunAdapter.ProtectSocket`，见 `adapter.go:7`） |
| 网关 | `gateway: NetAddress` + `hasGateway` | **无网关概念** | OHOS 独有字段；我方 `gateway` 的 `family` **硬编码 1**，这是 v6 化时最危险的一处 |
| 接口名 | `RouteInfo.interface` 必填（我方恒 `'vpn-tun'`） | 无（系统分配 tun0 类名字） | 文档明写"接口名固定为 vpn-tun" |
| DNS | `dnsAddresses: string[]`（无 family 字段） | `addDnsServer(String)` | 两者都只能靠**字符串字面量**表达 v6 DNS；无 `dns6`/`dhcp` 类字段 |
| 搜索域 | `searchDomains?` | `addSearchDomain(String)` | — |
| MTU | `mtu?`，`[576,1500]` | `setMtu(int)` | v6 最小 MTU 1280 已被我方现值 1280 满足，无需改 |
| 应用名单 | `trustedApplications` / `blockedApplications`（**互斥**） | `allowApplication` / `addDisallowedApplication` | 两族都无 v6 特化 |
| 阻塞模式 | `isBlocking?` | `setBlocking(boolean)`（※ 语义可能不同：Android 是 tun fd/connect 阻塞） | 未核对 |
| 多 VPN | `vpnId` + `generateVpnId()`，**注释：多 VPN 仅支持 IPv4** | 无（系统同一时刻单个 VPN） | 我方未用 `vpnId`；若未来启用，**v6 明确不在保证范围** |
| 内置 VPN | `isInternal?` | 无 | — |

---

## 官方 Android/macOS v6 做法摘录

### Android（Go 侧唯一入口：两个独立参数 + 分号路由串）

[device_android.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/iface/device/device_android.go#L52-L77)（逐字）：

```go
	routesString := routesToString(routes)
	searchDomainsToString := searchDomainsToString(searchDomains)

	// Skip DNS configuration when DisableDNS is enabled
	if t.disableDNS {
		log.Info("DNS is disabled, skipping DNS and search domain configuration")
		dns = ""
		searchDomainsToString = ""
	}

	ipv6Host := ""
	if t.address.HasIPv6() {
		ipv6Host = t.address.IPv6HostPrefix().String()
	}

	fd, err := t.tunAdapter.ConfigureInterface(t.address.HostPrefix().String(), ipv6Host, int(t.mtu), dns, searchDomainsToString, routesString)
```

[device_android.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/iface/device/device_android.go#L185-L191)：

```go
func routesToString(routes []string) string {
	return strings.Join(routes, ";")
}

func searchDomainsToString(searchDomains []string) string {
	return strings.Join(searchDomains, ";")
}
```

[adapter.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/iface/device/adapter.go#L3-L8)：

```go
// TunAdapter is an interface for create tun device from external service
type TunAdapter interface {
	ConfigureInterface(address string, addressV6 string, mtu int, dns string, searchDomains string, routes string) (int, error)
	UpdateAddr(address string) error
	ProtectSocket(fd int32) bool
}
```

要点：**Android 侧 v4 与 v6 是"两个独立地址参数"**（`address` / `addressV6`），v6 是 **single-host prefix**（`IPv6HostPrefix()`，见 [address.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/iface/wgaddr/address.go#L67-L72)），路由则是**同一个扁平 CIDR 字符串数组**（v4/v6 混在 `;` 串里）——即"Android 的 tun 配置天然允许混合族，且 v6 地址与 v6 路由分两个通道下发"。

[systemops_android.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/internal/routemanager/systemops/systemops_android.go#L36-L50)（逐字，任务里点名的句子）：

```go
func EnableV4IPForwarding() error {
	log.Infof("Enable IPv4 forwarding is not implemented on %s", runtime.GOOS)
	return nil
}

func EnableV6IPForwarding(string) (map[string]int, error) {
	log.Infof("Enable IPv6 forwarding is not implemented on %s", runtime.GOOS)
	return map[string]int{}, nil
}

func DisableV6IPForwarding(map[string]int) error {
	return nil
}
```

其上的 `SetupRouting`/`AddVPNRoute`/`RemoveVPNRoute`/`IsAddrRouted` **全部空实现** —— Android 上路由完全交给 VPN 平台层（VpnService.Builder），NetBird 自己不动内核表。这一点与我方壳层同构。

v6 路由的**门控**在 core（[engine.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/internal/engine.go#L1990-L1999)）：

```go
		if allowedNetIP.Addr().Is6() && !e.wgInterface.Address().HasIPv6() {
			continue
		}
		peerIPs = append(peerIPs, allowedNetIP)
```

即：**没有 v6 overlay 地址时，v6 allowedIP 被直接丢弃**。这解释了"先有 v6 地址、才有 v6 路由"的因果顺序，也说明我方若只加 v6 路由而不给 v6 地址，在协议栈语义上是不完整的配置。

### macOS（`fe80::/64` 占位，任务指定的 :136-144）

[device_darwin.go](/home/worker/work/base/netbird-harmonyos/refs/netbird/client/iface/device/device_darwin.go#L130-L156)（逐字）：

```go
	// Assign a dummy link-local so macOS enables IPv6 on the tun device.
	// When a real overlay v6 is present, use that instead.
	v6Addr := "fe80::/64"
	if t.address.HasIPv6() {
		v6Addr = t.address.IPv6String()
	}
	if out, err := exec.Command("ifconfig", t.name, "inet6", v6Addr).CombinedOutput(); err != nil {
		log.Warnf("failed to assign IPv6 address %s, continuing v4-only: %s: %v", v6Addr, string(out), err)
		t.address.ClearIPv6()
	}

	if out, err := exec.Command("route", "add", "-net", t.address.Network.String(), "-interface", t.name).CombinedOutput(); err != nil {
		return fmt.Errorf("add route %s via %s: %s: %w", t.address.Network, t.name, string(out), err)
	}

	if t.address.HasIPv6() {
		if out, err := exec.Command("route", "add", "-inet6", "-net", t.address.IPv6Net.String(), "-interface", t.name).CombinedOutput(); err != nil {
			log.Warnf("failed to add route %s via %s, continuing v4-only: %s: %v", t.address.IPv6Net, t.name, string(out), err)
			t.address.ClearIPv6()
		}
	}
```

可复用的**降级纪律**（比占位地址本身更有价值）：v6 地址或 v6 路由任一失败 → `ClearIPv6()` 回落到 v4-only **继续跑**，绝不整体失败。我方探针应当照抄这个"失败即降级并记录"的形态。

---

## 仓库内既有线索（含华为支持答复原句）

### 1. 华为支持关于"什么决定进不进 VPN"的原句（两轮工单，第二轮 3.1(a)）

来源 [n2h-huawei-support-replies-20260923.md](/home/worker/work/base/netbird-harmonyos/docs/n2h-huawei-support-replies-20260923.md#L48-L60)，逐字：

> 3.1 应用自身 socket 的报文不进入自身 VPN
> 判定一个包是否进 VPN 只看两件事：(a) 是否匹配 VpnConfig.routes（含最长前缀/优先级规则），(b) 发送方是否被 trustedApplications/blockedApplications 列表纳入。不存在"因为是 VPN 应用自身，所以默认被排除"的说法。隧道承载 socket 必须 protect()（开发步骤"建立隧道 → protect 隧道 socket → create"，isBlocking=true 时不做会自环）；VPN 管理/自诊断 socket 用 protectProcessNet() 做进程级排除；若希望整个应用都不走自己的 VPN，把自身包名填进 blockedApplications（注意：这会把该应用本该走隧道的流量一并排除，需按业务取舍，且不能再同时配 trustedApplications）。

同一工单另有一条对 v6 有间接含义的原句（第二轮 3.2，`#L62-L64`）：

> 文档只承诺 bindSocket 的语义——"将套接字绑定到特定网络"…… 没有定义 SO_MARK 的位布局，也没有定义 mark 与 netId 的换算关系，因此不能据 mark 值反推 netId 或判断"绑定到了哪个网络"。

要点：华为确认**路由匹配是唯一捕获依据，无隐式规则**——这对 v6 同样成立（`::/0` 不声明就不捕获），但没有一句涉及 IPv6 或 family 取值。该结论在真机双向验证（会话 0021、AUTH 0031，见 [n2h-huawei-round2-verification-20260925.md](/home/worker/work/base/netbird-harmonyos/docs/n2h-huawei-round2-verification-20260925.md#L39-L42) 与 `:95`），但验证对象全是 IPv4。

### 2. "IPv4-only 配置下平台是否装 v6 路由"——仓库自己已登记为未验证

[n2-tun-ipv6-decode-amendment-proposal.md](/home/worker/work/base/netbird-harmonyos/docs/n2-tun-ipv6-decode-amendment-proposal.md#L47-L49)（逐字）：

> - **平台是否在本 VPN（只声明 IPv4 地址/路由）起来后向 vpn-tun 安装 IPv6 路由**：**未验证**。这是「IPv6 帧能否成为真实泄漏载具」的关键前提，见 §2。

同文件 `#L65` 逐字记录了当前的 family 规则：

> `buildPlatformVpnConfig` 只构造**一个** LinkAddress，`family: 1`（IPv4）……路由目的的 `family` **只由目的字符串是否含 `:` 决定**——`const destinationFamily: number = routeConfig.destination.indexOf(':') >= 0 ? 2 : 1;`

同文件 `#L235-L236` 逐字给出了**探针命令清单，并明确它们不在任何 AUTH 内**：

> 在设备上只读记录 vpn-tun 的 `ip -6 addr`、`ip -6 route`，并覆盖**各路由表的 v6 默认路由**（`ip -6 rule` 与 `ip -6 route show table all`）；未做此项前，任何「v6 覆盖」表述都不成立。
> - **这些是后续授权中的设备只读命令，需另行纳入 AUTH，不在本提案授权内**：本提案不授权任何设备命令（见 §8）；上述 `ip -6 …` 只有在相应 AUTH 中明文列明、并经用户回读确认后才可执行。

### 3. 唯一一次 family=2 条目上机 → 401（归因陷阱）

[n13-device-relay-evidence-20260916.md](/home/worker/work/base/netbird-harmonyos/docs/n13-device-relay-evidence-20260916.md#L81) 逐字：

> create 401 根因修复为 `bdbfa69`（本文 `git show --stat bdbfa69`：management 排除路由 IP:port 畸形条目→create 401 消失）

平台侧的直接报错证据在 [device-validation-run1-handoff-20260914.md](/home/worker/work/base/netbird-harmonyos/docs/device-validation-run1-handoff-20260914.md#L97-L99) 逐字：

> 1. **CIDR 地址**（真机专属 bug）：`ip/prefix` 整串塞进 `LinkAddress.address` → 平台
>    `invalid ip address/ParseAddress failed` → 401 拒绝整个 VpnConfig；前缀还硬编码 32。
>    现剥离后缀并用其前缀；IPv6 不再交给壳侧；有回归测试。

**但仓库内部对同一事件的措辞互相矛盾**——[vpn-create-401-diagnosis-20260915.md](/home/worker/work/base/netbird-harmonyos/docs/vpn-create-401-diagnosis-20260915.md#L80-L86) 说：

> 5. `NetAddress.family` 缺省即 1（IPv4）；本例全部 IPv4，family 无嫌疑。

而 [NetBirdEndpointExclusion.ets](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdEndpointExclusion.ets#L265-L272) 的注释说：

```ts
    // 'IP:port' as resolveManagementIp returns it for the connector
    // dial). Exclusion entries freeze BARE address literals only: a port in the
    // address field is not an IPv6 literal, yet the pre-fix 'contains ":" ->
    // ipv6' rule rendered exactly that shape as a /128 family=2 entry the
    // platform rejects at VpnConnection.create (the create-401 of 2026-09-15).
```

同一说法也出现在 [n2h-device-collector-design-20260917.md](/home/worker/work/base/netbird-harmonyos/docs/n2h-device-collector-design-20260917.md#L647)："生成一条目的地非法的 /128 条目（2026-09-15 create-401 的同一失效类）"——注意这里它自己说的是**"目的地非法"**，不是"族不支持"。

**结论：没有任何证据能把那次 401 归到 `family: 2` 上；能归到的只有"地址字符串不是合法 IP 字面量 → 平台 ParseAddress 失败 → 整个 VpnConfig 被拒"。** 这条"整包拒绝"行为本身是已证事实，对风险清单很重要。

### 4. 5 个 IPv6 控制帧（内核侧 v6 未关）

[n2-tun-ipv6-decode-amendment-proposal.md](/home/worker/work/base/netbird-harmonyos/docs/n2-tun-ipv6-decode-amendment-proposal.md#L15-L27) 与 `#L60-L63` 逐字证据（三轮真机一致）：

```
N2_TUN_TEE_STATS|frames=5|decode_fail=5|dropped=0|...|first_fail_len=76|first_fail_byte0=0x60|first_fail_prefix=60000000|fail_v4=0|fail_v6=5|fail_other=0
```

> - 0049 `:172-177` 的字段判定……可逐条确证的观察（均有代码级原因）……5 帧的**首字节高半字节全为 6**……首帧 76 B、前 4 字节 `60 00 00 00` ⇒ **偏移 0 处就是 plain IPv6 头**
> - **帧型**：最可能是 IPv6 链路本地控制流量（内核在 vpn-tun 挂上后那一波 RS / DAD NS / MLD report，可能含 RA）……**但日志只记了首帧的前 4 字节与长度**

判读（本报告观点）：这 5 帧是**内核 → tun 方向**的帧，能证明 (a) vpn-tun 的内核 IPv6 协议栈处于启用状态、(b) 我方 tun 读路径能看到 v6 帧；**不能**证明 (c) netmanager 在 `create()` 时按 `VpnConfig` 装了 v6 地址/路由，也**不能**证明 (d) `isIPv6Accepted=false` 会关掉接口级 v6。它恰好提示：**接口级 v6 与配置级 v6 是两层，别把前者当后者**。

### 5. 我方壳层现状（逐字）

[NetBirdVpnConfig.ets](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L703-L761)：

```ts
export function buildPlatformVpnConfig(config: VpnTunnelConfig,
  blockedApplications?: string[], trustedApplications?: string[]): vpnExtension.VpnConfig {
  ...
  const address: vpnExtension.LinkAddress = {
    address: { address: config.tunnelAddress, family: 1 },
    prefixLength: config.tunnelPrefixLength
  };
  const routes: vpnExtension.RouteInfo[] = [];
  for (let i = 0; i < config.routes.length; i++) {
    const routeConfig: VpnRouteConfig = config.routes[i];
    // N2-H: an IPv6 exclusion destination (a /128 freeze of a v6 endpoint)
    // must carry family 2 (NetAddress family: 1 = IPv4 default, 2 = IPv6);
    // every existing route shape stays family 1.
    const destinationFamily: number = routeConfig.destination.indexOf(':') >= 0 ? 2 : 1;
    const route: vpnExtension.RouteInfo = {
      interface: config.interfaceName,
      destination: {
        address: { address: routeConfig.destination, family: destinationFamily },
        prefixLength: routeConfig.prefixLength
      },
      gateway: { address: routeConfig.gateway, family: 1 },
      hasGateway: routeConfig.hasGateway,
      isDefaultRoute: routeConfig.isDefaultRoute
    };
    if (routeConfig.isExcludedRoute) {
      route.isExcludedRoute = true;
    }
    routes.push(route);
  }
  ...
  const vpnConfig: vpnExtension.VpnConfig = {
    addresses: [address],
    routes: routes
  };
  if (config.dnsServers.length > 0) {
    vpnConfig.dnsAddresses = config.dnsServers;
  }
  ...
  vpnConfig.mtu = config.mtu;
  ...
  return vpnConfig;
}
```

`VpnTunnelConfig`（[同文件 :50-76](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L50-L76)）**没有任何 v6 字段**；`isIPv6Accepted` **全文零引用**（`grep isIPv6Accepted client/ docs/` 无命中）。

端点排除的 `/128` 生成（[NetBirdEndpointExclusion.ets](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdEndpointExclusion.ets#L254-L300)）：

```ts
export function buildExcludedRouteEntries(resolutions: EndpointResolution[],
  gateway: string): ExclusionBuildResult {
  ...
    const address: string = stripDialPort(resolution.address);
    const addressClass: AddressClass = classifyAddress(address);
    let prefix: number = -1;
    if (addressClass === 'ipv4') {
      prefix = 32;
    } else if (addressClass === 'ipv6') {
      prefix = 128;
    }
    ...
    routes.push({
      destination: address,
      prefixLength: prefix,
      gateway: gateway,
      hasGateway: true,
      isDefaultRoute: false,
      isExcludedRoute: true
    });
```

`stripDialPort` 的注释（[同文件 :120-126](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdEndpointExclusion.ets#L120-L126)）是这次教训的成文记录：

```ts
// Matches EXACTLY ONE ':' with a strict dotted-quad prefix and pure-digit
// suffix; genuine IPv6 literals (multiple ':') and bracket forms ('[v6]',
// '[v6]:port') are returned UNTOUCHED — never mis-stripped.
```

### 6. 若要新增 v6：需要改的函数 + 会被打红的自检

| 改动点 | 位置 | 说明 |
|---|---|---|
| 模型新增可选 v6 字段（如 `tunnelIPv6?: {address, prefixLength}` 或 `platformIPv6?: {...}`） | [NetBirdVpnConfig.ets:50-76](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L50-L76) | **陷阱**：`VpnTunnelConfig` 在多处被**整体重建**为字面量——[`applyNetworkConfig` :303-309](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L303-L310)、[`withEndpointExclusions` :362](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L362)、[`gateDefaultRoutes` :386](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L386)、[`withTunnelSubnetRoute` :491](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L491)、[`withCaptureRoute` :678-687](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L678-L688)。不改这些字面量，新字段会在管道中途被静默丢掉 |
| `addresses` 由 1 条变 1~2 条 + `isIPv6Accepted` | [NetBirdVpnConfig.ets:709-712](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L709-L712)、[:742-745](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L742-L745) | — |
| `gateway` 的 `family: 1` 硬编码 | [NetBirdVpnConfig.ets:726](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L726) | v6 路由若配 v6 网关，这里会写出 **destination family=2 / gateway family=1** 的混族条目 |
| 目的 family 推断（已支持 v6，无需改） | [NetBirdVpnConfig.ets:719](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L719) | — |
| 校验器（无需改，已允许 family 1\|2） | [NetBirdRouteValidation.ets:1-30](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdRouteValidation.ets#L1-L30) | family 只做 `1|2` 域检查，不做族一致性检查 |
| **会被打红的自检 ①** | [run-route-validation.mts:349-367](/home/worker/work/base/netbird-harmonyos/client/entry/selfcheck/run-route-validation.mts#L349-L368) `check('T1 platform VpnConfig byte-identical to baseline', ...)` | **逐字节字符串钉**：`addresses` 只有一条、字段里没有 `isIPv6Accepted`。加任何 v6 字段必红 |
| **会被打红的自检 ②** | [run-exclusion-addr-shape.mts:326-336](/home/worker/work/base/netbird-harmonyos/client/entry/selfcheck/run-exclusion-addr-shape.mts#L326-L336) `check('A1 platform VpnConfig: mgmt entry family=1 /32, NO family=2 route anywhere', ...)` | 断言 `mergedPlatform.routes.every(... addr['family'] === 1 ...)`——**"任何地方都不得有 family=2 路由"**，与 v6 overlay 直接冲突 |
| **会被打红的自检 ③** | [run-exclusion-addr-shape.mts:358](/home/worker/work/base/netbird-harmonyos/client/entry/selfcheck/run-exclusion-addr-shape.mts#L358) `check('A5 NetBirdVpnConfig family rule untouched (bare dest -> family 1)', ...)` | 把"family 规则未被改动"当不变量钉住 |
| 相关但不受影响 | [run-n2-evidence.mts:98](/home/worker/work/base/netbird-harmonyos/client/entry/selfcheck/run-n2-evidence.mts#L98)（`dnsAddresses` 缺席钉）、[run-local-dns.mts:68-69](/home/worker/work/base/netbird-harmonyos/client/entry/selfcheck/run-local-dns.mts#L68-L69)（调用点字符串钉） | 只要探针开关默认关、不改既有调用点，这两处不动 |

---

## 可行性判断

**结论：API/文档层面"支持"，实现与运行时层面"完全未证"。当前应把"HarmonyOS VPN 扩展是否支持 v6 overlay"当作开放问题，不能当作既有能力。**

| 判断档 | 内容 | 依据 |
|---|---|---|
| **已证（成文/类型）** | `family: 2` 是 SDK 声明的合法取值（`NetAddress.family` 注释"1 for IPv4 and 2 for IPv6"）；`isIPv6Accepted` 自 API 11 起存在，默认 false；`isDefaultRoute` 注释明写 IPv6 默认路由 = `::/0`；`addresses` 允许多条（API 23 起上限 2000） | SDK 逐字；线上文档同表 |
| **已证（真机行为，v4 域）** | 平台在 `create()` 处按 IP 字面量做 `ParseAddress`，非法即 **401 拒绝整个 VpnConfig**（不是"忽略那条"）；`mtu` 越界、必填字段类型错同样整包拒；`0.0.0.0/0` + `isDefaultRoute` 被接受；`isExcludedRoute` 可用 | run1 handoff `:97-99`；`vpn-create-401-diagnosis` §2.4；MR4 基线 |
| **类型支持但运行时未证** | ①平台接受第二条 `family: 2` 的 `LinkAddress` 并把它落到 vpn-tun；②平台接受 `family: 2` 的路由并装进内核表；③`::/0` + `isDefaultRoute: true` 被接受并接管设备 v6 默认路由；④混合 family（v4+v6 同包）不触发整包拒绝；⑤`isIPv6Accepted: true` 的实际作用（是否只是门控 netmanager 侧配置）；⑥v6 `dnsAddresses` 被接受并生效；⑦同一包里 v6 排除路由（`isExcludedRoute`）与 v6 overlay 路由的最长前缀优先级 | 全部**零真机观测**；仓库自己已把"v4-only 配置下是否装 v6 路由"登记为未验证 |
| **无证据（甚至反向线索）** | "平台不支持 v6"——无。唯一一次 family=2 上机失败已可归因到畸形地址串；"5 个 v6 控制帧"是反向线索（接口级 v6 是活的） | 见上 §3/§4 |

**对 lead 补充线索 3 的评估（5 个 v6 控制包的意义）**：这条证据的价值在于**排除了"v6 在 vpn-tun 上被整体关闭"这条最悲观的假设**——它说明内核为 vpn-tun 开了 IPv6、并会向外发 MLD/RS。但它对"v6 地址/路由能否落到 vpn-tun"**只有间接、非决定性的支持**，原因有三：
1. 那 5 帧是**内核自己生成**的（目的地址在 `fe80::/10`、`ff02::/16`），与 netmanager 是否执行过"装地址/装路由"完全无关；`isIPv6Accepted=false` 时它们照样出现。
2. 恰恰因为它证明"接口级 v6 默认是开的"，反而提示 `isIPv6Accepted` 很可能**不是**接口级开关，而是 netmanager 侧"这个 VPN 是否作为 v6 承载"的声明位——**它的副作用不可从这 5 帧推断**。
3. 我方 tun 上从未出现过携带 ULA/全局 v6 源地址的帧，也就没有"接口上有 v6 全局地址"的旁证。

**因此最小可判定路径只能是真机探针**（下一节），且必须把"地址落地""路由入表""默认路由接管"三件事分开判读。

---

## 最小真机探针方案（需用户批准后另行授权执行）

> 前置声明：本方案**不包含**任何已授权动作。探针需要一个新 HAP（新增开关 + 新配置形态）= 实现 + 构建 + 签名 + 安装；`ip -6 …` 只读命令**目前不在任何 AUTH 里**（[n2-tun-ipv6-decode-amendment-proposal.md:235-236](/home/worker/work/base/netbird-harmonyos/docs/n2-tun-ipv6-decode-amendment-proposal.md#L235-L236) 明写须另行纳入 AUTH 并回读确认）。

### A. 探针开关放哪（照 `endpointExclusionsEnabled` 的既有做法）

现成范式（三处，缺一不可）：

1. 成员声明：[NetBirdVpnExtensionAbility.ets:1299](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L1299)
   `private endpointExclusionsEnabled: boolean = true;`
2. 键常量：[同文件 :423](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L423)
   `const N2H_ENDPOINT_EXCLUSIONS_KEY: string = 'endpoint_exclusions_enabled';`
3. 读票据 + 默认重置：[readDiagSwitches :4494](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L4494)（先 `this.endpointExclusionsEnabled = true;` 复位，再从 `netbird-n2h-arm` 票据 JSON 里读键，非 boolean 时打 `N2H_DIAG_OPTION_IGNORED`）；消费点在 [:3276](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L3276) 与 [:2884](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L2884)。

**建议**：新增票据键 `v6_overlay_probe`（**默认 false**，只在 DEBUG 票据里出现 `true` 时生效），语义是"把 v6 探针配置并入 `VpnTunnelConfig` 后交给 `buildPlatformVpnConfig`"，不改 `create()` 流程、不改既有路由生成、不影响生产默认路径。默认 false ⇒ 上面三处自检与生产字节形态**完全不变**（这是能让 `T1 byte-identical` 保持绿的前提）。

### B. 最小配置（第一轮：不加 `::/0`）

```jsonc
{
  "addresses": [
    { "address": { "address": "10.99.0.1", "family": 1 }, "prefixLength": 32 },   // 既有，不动
    { "address": { "address": "fd2a:85e7:f05b:9218::2", "family": 2 }, "prefixLength": 64 } // 新增
  ],
  "isIPv6Accepted": true,                       // 新增，唯一的"声明位"
  "routes": [
    // ...既有 v4 路由逐条不动（含 0.0.0.0/0 / isDefaultRoute / 排除项）...
    { "interface": "vpn-tun",
      "destination": { "address": { "address": "fd2a:85e7:f05b:9218::", "family": 2 }, "prefixLength": 64 },
      "gateway":     { "address": "fd2a:85e7:f05b:9218::2", "family": 2 },  // 族必须=2，不能沿用 family:1
      "hasGateway": true, "isDefaultRoute": false }
  ],
  "mtu": 1280, "dnsAddresses": [ /* 既有 */ ]
}
```

- **一条 v6 路由就够判定"平台是否把 v6 路由装进表"**，选 overlay `/64`（不是 `::/0`）是为了**不让设备 v6 断网**。
- `::/0` **第一轮不要**：它会把设备全部 v6 流量吸入一个**还不能承载 v6** 的隧道（core 侧 TUN 解析与端点枚举是 IPv4-only，见 [config.rs:37](/home/worker/work/base/netbird-harmonyos/client/core/src/config.rs#L37)、[n2h-isolation-evidence-notes.md:88](/home/worker/work/base/netbird-harmonyos/docs/n2h-isolation-evidence-notes.md#L88)），一旦被接受就是**自己制造 v6 黑洞**。`::/0` 只在第一轮"地址+路由都落地"之后作为第二轮的单一增量变量加入，且必须带 `isDefaultRoute: true`。
- 网关族必须显式 `2`：现有 [`:726`](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L726) 是 `family: 1` 硬编码，探针要走"按网关文本推断族"或独立字段，否则会提交混族条目、把"族不支持"和"字段自相矛盾"两种失败混在一起（**失去判别力**）。

### C. 上机只读命令（分"探针前基线 / 探针后 / 拆 VPN 后"）

先确认设备上有 `ip`（HarmonyOS 的 toybox 是否带 `ip` 未核）；不可用时改用 `/proc` 兜底（我方 0046/0047 已证 hdc shell 可读 `/proc/net/*`，而 App 沙箱不可读）：

```sh
# 0) 能力存在性（1 次）
which ip ifconfig; ip -V 2>&1 | head -1

# 1) 基线：VPN 未连接、且"已连接但不带探针"两种状态各采一次
ip -6 addr show;                  ip -6 addr show dev vpn-tun
ip -6 route show table all;       ip -6 route show default
ip -6 rule
ip addr show dev vpn-tun

# 2) 探针 VPN 起来后立即采（create 成功后 5 s 内）
ip -6 addr show dev vpn-tun                     # 地址是否落到接口
ip -6 route show table all | grep -E 'vpn-tun|fd2a'   # 路由是否进表（含非 main 表）
ip -6 rule                                      # 是否新增 VPN 策略规则/表号
ip -6 route show default                        # 设备 v6 默认路由现在指谁
ip addr show dev vpn-tun                        # 是否同时出现 fe80::*（与 5 帧控制包呼应）

# 3) 兜底（无 ip 时）
cat /proc/net/if_inet6        # v6 地址表（含 vpn-tun 索引与前缀）
cat /proc/net/ipv6_route      # v6 路由表（含 metric/flags/ifindex）
cat /proc/net/ipv6_route | wc -l

# 4) 应用侧：提交了什么、结果是什么
hdc shell hilog -x | grep -E 'VPN_CREATE_RESOLVED|VPN_CREATE_REJECTED|VPN_CONFIG_APPLIED|VPN_ROUTE_TABLE|VPN_ROUTE_ENTRY'
```

应用侧锚点位置（判读时直接对行）：`VPN_CREATE_RESOLVED|...|accepted=` 在 [NetBirdVpnExtensionAbility.ets:8005](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L8005)；`VPN_CREATE_REJECTED` 在 [:3444](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L3444)；`VPN_CONFIG_APPLIED` 在 [:7937](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L7937)（**只打计数与 address/interface/mtu，没有逐条路由字段**——这是既有可观测性缺口）；逐条字段真值（含 `family=`）只在 `VPN_ROUTE_TABLE` / `VPN_ROUTE_ENTRY` 行里，见 [logRouteTable :7969-7977](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets#L7969-L7977)。

### D. 判读标准（三件事分开判，**任一条都不能由 `create` 成功代替**）

| 观测 | 判定 | 含义 |
|---|---|---|
| `VPN_CREATE_REJECTED` + `summary=code=401` | **探针失败（整包被拒）** | 平台不接受该 `VpnConfig` 形态；必须立刻回滚到 v4-only 重建，不得停在半配置。同时记录 `invalid ip address` 是否重现（区分"族不支持"vs"地址非法"） |
| `VPN_CREATE_RESOLVED|accepted=true` **但** `ip -6 addr show vpn-tun` 无 `fd2a:...::2` | **地址未落地（Silent ignore）** | 平台接受配置但丢弃 v6 地址 —— 与 iOS #6359 的"v6 地址没落到 utun"同型 |
| `create` 成功 + 地址已落地 + `ip -6 route show table all` **无** `fd2a:85e7:f05b:9218::/64 dev vpn-tun` | **路由被忽略** | 最关键的坑：地址通了、路由不通，`create` 成功会骗人 |
| 地址 + 路由都进表，且 `ip -6 route show default` 仍指向物理接口 | **符合预期（本轮无 ::/0）** | 说明 v6 默认路由未被接管，设备 v6 走物理网 → 这是"v6 泄漏"，是否可接受需产品决定 |
| 第二轮加 `::/0` 后 `ip -6 route show default` 指向 `vpn-tun`（或 `ip -6 rule` 出现 VPN 表优先级） | **默认路由被接管** | 此时必须验证隧道能承载 v6；否则立刻 destroy（**断网判据**） |
| `ip -6 rule` 新增了 VPN 规则但无对应 `::/0` 路由 | **未捕获** | 规则存在不等于流量被导 —— 与华为 3.1(a) 的"只看 routes 匹配"一致 |
| 探针关（对照组）跑同一组命令 | 应**无** `fd2a` 地址、**无**指向 vpn-tun 的 v6 路由 | 对照组不成立 ⇒ 本轮所有观测无效（先修对照） |

**执行纪律（照 macOS 的降级形态）**：任一步探针失败 → `destroy()` → 用**不带探针**的原配置重建 → 记录降级；绝不因为探针卡住而让设备停在"VPN 半活 + v6 被吞"的状态。

---

## 风险清单

| # | 风险 | 概率/后果 | 依据与缓解 |
|---|---|---|---|
| 1 | **平台拒绝混合 family（v4+v6 同包）** | 未知 / **全断**（VPN 建不起来，不是"v6 无效"） | 已证"非法字段 → 401 整包拒"（[device-validation-run1-handoff:97-99](/home/worker/work/base/netbird-harmonyos/docs/device-validation-run1-handoff-20260914.md#L97-L99)）。缓解：探针走独立开关 + 失败即 destroy 回滚 |
| 2 | **v6 路由被静默忽略** | 中 / 高（假阳性"v6 通了"） | 无任何文档承诺忽略行为。缓解：判据必须 `ip -6 route` 实读，不以 `create` 成功为准 |
| 3 | **`isIPv6Accepted: true` 的副作用不可知** | 未知 / 高 | 无源码级证据。可能让平台把该 VPN 作为 v6 承载候选；配合"core 不能转发 v6"会形成 v6 黑洞。缓解：第一轮不写 `::/0`，只观察 `ip -6 rule`/默认路由是否被改 |
| 4 | **设备 v6 泄漏到物理网络** | **高（几乎必然，若不声明 `::/0`）** | 华为已证"只看 routes 匹配"；不声明即不捕获。这是"预期泄漏"，但必须写成具名决定，不能默认接受（同 iOS/Android 现状） |
| 5 | **与端点排除 `/128` 的相互作用（混族 + 优先级）** | 中 / 中 | ①`gateway.family` 恒 1（[:726](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L726)）⇒ v6 路由会提交混族条目；②`destination.family` 靠"含 `:`"（[:719](/home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets#L719)）⇒ `[v6]:port` 这类形态会被误判（已有 `stripDialPort` 守卫，但只覆盖"裸 v6 无括号"）；③华为只说"含最长前缀/优先级规则"，**没给算法** ⇒ v6 `/128` 排除能否压过 v6 overlay `/64` 路由**未证**。缓解：探针第一阶段**同时关掉端点排除**（`endpoint_exclusions_enabled=false`，这是既有开关），把变量降到最少 |
| 6 | **自检被打红**（3 处） | 确定，若不小心 | 见上一节表格 ① ② ③。缓解：开关默认 false + 不改既有字段顺序，可让 `T1 byte-identical` 保持绿；但一旦把 v6 写进默认路径，必须同步改这三个用例（并说明是**规则变更**，不是修绿） |
| 7 | **污染 N2 证据窗口** | 中 / 中 | 新 v6 路由生效后，tun 上会出现 `fe80::/10`、`ff02::/16` 之外的 v6 帧 ⇒ 按 [n2-tun-ipv6-decode-amendment-proposal.md §2.6](/home/worker/work/base/netbird-harmonyos/docs/n2-tun-ipv6-decode-amendment-proposal.md#L69-L72) 会落 `ipv6_other` ⇒ `UNSAT`。缓解：探针轮**不得**与 N2 证据轮同包同轮 |
| 8 | **多 VPN 路径明确不支持 v6** | 低（当前不用） | SDK `generateVpnId` 注释"multi-VPN capability ... only IPv4"（`#L219`）。缓解：继续不用 `vpnId` |
| 9 | `ip` 命令可能不存在于设备 toybox | 中 / 低 | 缓解：`/proc/net/if_inet6`、`/proc/net/ipv6_route` 兜底（hdc shell 可读 `/proc/net/*` 已被 0046/0047 证明） |
| 10 | 缺少"未连接 VPN"的 v6 基线 | 高 / 判据失效 | 蜂窝网/家宽可能本就 v6-only 或双栈；不采基线就无法判断"是否被 VPN 接管"。缓解：基线是**强制前置**，缺则本轮作废 |

---

## 未找到 / 不确定项

1. **OpenHarmony netmanager 侧的 v6 安装实现源码未找到**：本机 SDK 只有 `.d.ts`（无实现）；我尝试 GitHub API 在 `openharmony/communication_netmanager_base`、`communication_netmanager_ext` 下定位 `frameworks/native/vpn/` 均 404，未在合理预算内定位到 VPN 实现目录。**因此"平台是否真的按 `isIPv6Accepted` 装 v6 地址/路由"没有任何源码级证据**——这是本次调研最大的空白，也是探针必要性的根据。
2. **官方文档/示例零 IPv6 例子**（已抓取两份，2026-12-03）：`isIPv6Accepted` 只有一句"若支持IPv6功能，需要在addresses中配置IPv6类型的IP地址"，**没有**说明 v6 路由如何声明、`::/0` 如何写、混合 family 是否允许、`isExcludedRoute` 对 v6 是否生效。
3. **`RouteInfo.metric` 在 API 26 不存在**：任务清单里列的 `metric` 字段在当前 SDK 的 `RouteInfo`（`#L2169-L2218`）中没有；如需 metric 语义，本平台无对应字段。
4. **`isBlocking` 与 Android `setBlocking` 是否同义未核**（两处都叫"阻塞模式"，但 Android 的语义偏 tun fd/connect 阻塞；未检视 android.jar 或实现源码）。
5. **Android `VpnService.Builder` 的逐方法签名未在本机核对**（无 android.jar 检视）；表中 Android 列按 AOSP 公共 API 语义 + 仓库 `TunAdapter` 参数给出，标 ※ 者（`allowFamily`、`excludeRoute`/`addDisallowedRoute`、`setBlocking`）**需另行核实**。
6. **iOS netbirdio/netbird discussion #6359 未核实**：仅作为任务背景，我没有抓取该讨论；且 iOS 的 `NEPacketTunnelProvider` 配置代码在 Swift 侧，`refs/netbird/client/ios/NetBirdSDK/*.go` 里**只有** peer/status/preferences 的 v6 字段（`GetIPv6`、`GetDisableIPv6`），**没有任何 tun 配置代码**，无法从本机 refs 复核该报告的机制。
7. **2026-09-15 create-401 的最终归因在仓库内仍有两说**（`vpn-create-401-diagnosis` §2.4-5 "family 无嫌疑" vs `NetBirdEndpointExclusion.ets` 注释 "family=2 被平台拒绝"）。本报告采信前者（有平台日志 `invalid ip address/ParseAddress failed` 直接支持），但**这不等于"已验证 family 2 可用"**——只是"该次失败不能作为 family 2 不支持的证据"。
8. **"设备是否本来就有 v6 物理默认路由"未知**：三轮冒烟既未证实也未证伪（[同文件 §2.4](/home/worker/work/base/netbird-harmonyos/docs/n2-tun-ipv6-decode-amendment-proposal.md#L68-L69)）。这正是探针必须先采基线的原因。
9. **本报告未运行任何设备命令、未构建、未改任何文件**（只读调研）。探针方案的构建/签名/安装/上机均需另行授权。
