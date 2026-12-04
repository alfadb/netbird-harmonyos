# 华为支持工单素材：HarmonyOS VPN（vpn-tun）IPv6 路由的网关语义问题与规避

- 性质：**工单素材**（供提交华为支持），不是门证据、不是 AUTH、不产生 verdict。结论来自 2026-12-04 真机只读采集 + OpenHarmony 源码研读。
- 一句话：**VPN 的 IPv6 路由在本机地址/`::` 作网关时静默不生效**（`create` 仍返回成功、地址与 netmanager 登记都在，但路由不进 VPN 表）；改用**隧道前缀内的非本机地址**作网关后，应用侧 v6 端到端打通。

## 1. 环境

| 项 | 值 |
|---|---|
| 设备 | 一台 HarmonyOS 手机（API 26），hdc 连接；型号未在证据中登记 |
| SDK / 工具 | OpenHarmony SDK 26.0.0.105 / API 26；hdc 3.2.0f（Command Line Tools 26.0.0.821） |
| 应用 | bundle `cn.alfadb.netbird`，版本 0.0.61（versionCode 61），`debug` 签名 profile（ACL p7b，绑定本机 UDID） |
| 应用形态 | 自研 `VpnExtensionAbility`（自建隧道，非系统内置 VPN） |
| 采集 | `hdc` 只读：`hilog -x`、应用日志、`/proc/net/ipv6_route`、`ifconfig vpn-tun`、应用内 `getConnectionProperties()` 回读 |

## 2. 现象

配置里包含 v6 地址与一条 v6 overlay 路由（`fd2a:85e7:f05b:9218::/64`，family 2）。平台行为：

1. `VpnConnection.create` **返回成功**（`VPN_CREATE_RESOLVED:state=accepted`），无 401、无参数错误。
2. v6 地址**装上**：`/proc/net/ipv6_route` 出现 `fd2a…/64`（connected）与本地 `/128`；netmanager 也**登记**该路由（`getConnectionProperties()` 里 `v6routes=[{"dst":"fd2a:85e7:f05b:9218::","prefix":64}]`）。
3. **但应用发出的 v6 报文不进入 `vpn-tun`**（`/proc/net/dev` 的 v6 计数不变；应用侧 v6 无路由计数不增长）——同一会话 v4 流量正常进入。
4. 换成 **on-link 形态**（`hasGateway:false` + `gateway:"::"`）同样无效。
5. **没有任何错误日志**；netd 写入失败是静默的。

**换成 in-prefix 伪网关后（同一设备、同一应用）**：
6. 应用 v6 报文**进入 TUN**（核心侧 `no-route|dst=fd2a:…::dead:beef` 计数 0→30）；
7. **入向 v6** 到达内核（对端 ping 使 `Icmp6InEchos` 增长、`rx_bytes_to_tun>0`）；
8. **HTTP over v6 成功**（手机浏览器打开对端 `python http.server` 的 v6 目录列表）。

## 3. 源码定位（OpenHarmony-7.0-Release）

| 位置 | 行为 |
|---|---|
| `communication_netmanager_base` / `services/netconnmanager/src/network.cpp::UpdateNewRoutes` | **VPN 路径忽略 `hasGateway`**，**无条件**把 `gateway.address` 当作下一跳下发到 VPN 路由表（table 98）。⇒ `hasGateway:false` + `::` 实际仍是"以 `::` 为下一跳"。 |
| netd `netlink_socket.cpp` | **不读 netlink ACK** ⇒ 内核拒绝时**静默失败**，`create` 仍返回成功、无错误日志。 |
| 内核 `fib6_nh_init` | **拒绝"本机地址"与 `::` 作为 IPv6 网关** ⇒ 我们先后用的"本机隧道地址"和"`::`"两种网关取值都被拒。 |
| `ParseAddrRouteParams` | `isAcceptIPv4_` 会被**最后一个地址的族标志覆盖** ⇒ 只设 `isIPv6Accepted` 时 IPv4 标志可能落到 false，必须**显式** `isIPv4Accepted: true`。 |

## 4. 复现

**形态 A（失败）**：v6 overlay 路由 `gateway = 本机 v6 隧道地址`（与该接口地址同值）、`family: 2`、`hasGateway: true`。
**形态 B（失败）**：`gateway = "::"`、`family: 2`、`hasGateway: false`（on-link 意图）。
**形态 C（成功）**：`gateway = 隧道 /64 内一个非本机地址`（取 `<network>::1`；本机即为 `::1` 时用 `::2`）、`family: 2`、`hasGateway: true`；同时显式 `isIPv4Accepted: true`、`isIPv6Accepted: true`。

```jsonc
// VpnConfig（节选；形态 C）
{
  "addresses": [
    { "address": { "address": "100.108.142.138", "family": 1 }, "prefixLength": 16 },
    { "address": { "address": "fd2a:85e7:f05b:9218:2856:51:6cad:55ad", "family": 2 },
      "prefixLength": 64 }
  ],
  "isIPv4Accepted": true,
  "isIPv6Accepted": true,
  "routes": [
    { "interface": "vpn-tun",
      "destination": { "address": { "address": "fd2a:85e7:f05b:9218::", "family": 2 }, "prefixLength": 64 },
      "gateway":     { "address": "fd2a:85e7:f05b:9218::1", "family": 2 },
      "hasGateway": true, "isDefaultRoute": false }
  ],
  "mtu": 1280
}
```

复现判据：`create` 成功后，用普通应用（如浏览器）访问该 `/64` 内一个地址，观察 `vpn-tun` 的收发计数与 `/proc/net/ipv6_route`。

## 5. 请协助确认的三个问题

1. **`hasGateway:false` 何时被尊重？** `UpdateNewRoutes` 的 VPN 路径是否**设计上**忽略 `hasGateway`？若"无网关/on-link v6 路由"是合法需求，`VpnConfig` 里应如何表达（当前 `RouteInfo` 强制要求 `gateway`/`hasGateway`）？
2. **是否支持 on-link v6 路由？** 若支持，正确的 `gateway`/`hasGateway` 组合与 `isDefaultRoute` 取值是什么？若只支持"下一跳"，下一跳是否必须**非本机、且在同一前缀内**（我们的经验是：本机地址与 `::` 被内核拒绝）？
3. **内核自发回包为何不走 VPN 表？** 对端 ping 手机时，内核 `OutEchoReplies` 增长但 `vpn-tun` 的 TX 不变 ⇒ 对端收不到 echo reply；应用层 TCP/UDP 正常。这是设计行为还是缺陷？若要支持"对端 ping 通 VPN 内地址"，需要什么条件？

## 6. 建议

- 在 `VpnConfig`/`RouteInfo` 文档中**显式写明**：`hasGateway` 在 VPN 路径是否生效、v6 网关的合法取值（禁止本机地址与 `::`）、以及"网关不合法时整条路由被静默丢弃"这一行为。
- 若 VPN 路由写入失败，建议在 `create` 或 `getConnectionProperties()` 层**暴露错误**（当前 netd 不读 ACK，应用无法感知）。
- 若短期无法支持 on-link，文档给出**推荐的 v6 网关写法**（本工单的形态 C）。

## 7. 证据文件清单（仓库内相对路径）

| 文件 | 内容 |
|---|---|
| `artifacts/ipv6-trial-20261204/evidence/r7-core-v6-lines.txt` | 形态 C：核心侧 `no-route|dst=fd2a…::dead:beef`（应用 v6 已进 TUN） |
| `artifacts/ipv6-trial-20261204/evidence/r7-e2e-before.txt`、`…/r7-e2e-after.txt`、`…/r7-e2e-tcp-nbedge.txt` | 形态 C：`dropped_no_route` 0→30、`rx_bytes_to_tun>0`、TCP 期间计数 |
| `artifacts/ipv6-trial-20261204/evidence/r7-http-over-v6.jpeg` | 形态 C：手机浏览器打开 v6 目录列表的截图 |
| `artifacts/ipv6-trial-20261204/evidence/r7-netmgr-lines.txt` | `getConnectionProperties()` 的 v6 路由登记 |
| `artifacts/ipv6-trial-20261204/evidence/r4-browser-v6-capture.txt`（0 行）、`…/r4-pl-v6-lines.txt`、`…/r4-kernel-now.txt` | 形态 A：浏览器 v6 零帧、内核无 VPN v6 路由 |
| `artifacts/ipv6-trial-20261204/evidence/r6-netmgr-lines.txt` | 形态 B（on-link）：登记存在但流量仍不入 VPN |
| `artifacts/ipv6-trial-20261204/evidence/raw-hilog-x-3.txt` | 平台日志原文（`No same IPv6 address found…`、`Request network for supplier…failed`） |
| `docs/ipv6-overlay-design.md` §3.7.2/§3.7.3 | 七轮结论、源码定位与修法 |
| `docs/ipv6-probe-runbook-20261203.md` §14/§14.1 | 轮次、包 sha256 与证据路径 |

## 8. 说明

- 平台日志 `No same IPv6 address found and route not removed, remove IPv6 route by family` 在**纯 v4 会话**也会出现，属常规噪声，**不是**本问题的证据；保留原文仅供对照。
- 我们已排除"配置非法"（整包被接受）、"IPv4 回归"（v4 全程正常）、"同应用被豁免"（浏览器等其它应用同样受影响）。
