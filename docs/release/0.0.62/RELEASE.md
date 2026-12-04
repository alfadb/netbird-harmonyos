# 0.0.62 发布记录（2026-12-04）

## 0. 版本一句话

隧道内 IPv6 overlay 落地（S0–S4）：core 双族网图/路由、WG v6 数据面、代际状态机、`-v6` 出口配对与能力位；壳层双栈 `VpnConfig` 以 **in-prefix 伪网关**绕开 HarmonyOS「VPN 路由忽略 `hasGateway`、本机地址/`::` 作 v6 网关被内核静默拒绝」的平台语义；「IPv6（实验性）」开关与能力位**默认关**。同时修正既有 `OP_TUN_V6` 常量（5→6）bug；N2 冻结面（`n2h.rs` / tee / `parse_ipv4_frame`）零改动，关态快照 JSON 逐字节不变。版本 0.0.62；本轮 core 有 Rust 改动，包内 `.so` 与 0.0.61 不同。

## 1. 内容（改动清单）

`35e058f`（0.0.61 发布后）→ `148c0d5`（`chore(release): 0.0.62`）共 4 个提交（3 个改动提交 + 1 个版本提交），`git diff --stat 35e058f..148c0d5` 共 70 个文件、+18,315 / −611。按域归并如下。

### 1.1 core：隧道内 IPv6 overlay（S0–S4，`f883adb`）

| 项 | 说明 |
|---|---|
| 双族值类型 | `config::Route` 双族化（字段私有、严格构造、按族 `Display`）；v4 消费者显式投影，既有 v4 行为不变 |
| 双族网图 | `network_map` 解析 `PeerConfig.address_v6`（17 B compact 前缀：16 B 地址 + 1 B 前缀长度）、v6 allowed-ips 与 v6 路由；解析失败仍按「软忽略、不回显」登记 |
| 数据面 | `wg_device` v6 双表 + 128 位最长前缀；出向按**代际**门控分派，入向拒收退役代 v6；链路本地/组播/保留目的不转发 |
| 既有 bug | `OP_TUN_V6` 常量由 **5 修为 6**（boringtun `WRITE_TO_TUNNEL_IPV6`）；修正前 v6 入向判定落在错误 opcode 上，e2e 已钉死 |
| 代际状态机 | `v6_lifecycle` begin/confirm/retire：迟到回执不激活、退役代拒收；平台拒绝后本次连接内不自动重试双栈 |
| MTU | 应用期门 `MTU ≥ 1280`（D8）：低 MTU 只跑 IPv4，不因 v6 拉低整条隧道 |
| exit 配对 | `route_selector` 的 `-v6` 出口配对：同图配对、孤儿 `::/0` 剔除、同进同出、仲裁后双族一致 |
| 能力位 | `grpc` 仅在 `disable_ipv6=false` 时宣告 `PeerCapabilityIPv6Overlay`（=2）；默认 `disable_ipv6=true`（省略即关），撤宣告纪律见设计稿 §1.3 H1 |
| N2 冻结面 | `n2h.rs` / tee / `parse_ipv4_frame` 未触碰；关态 core 快照 JSON **完全省略**三个新增 v6 键、既有 v6 排除路由保持原网关形态、平台对象不出现 `isIPv6Accepted`（`run-route-validation` T1 原字节断言） |

### 1.2 壳层：双栈 `VpnConfig` 与 in-prefix 伪网关（`4093261`）

| 项 | 说明 |
|---|---|
| 双栈配置 | `VpnTunnelConfig` 增加 v6 字段；`buildPlatformVpnConfig` 写入第二条 `LinkAddress`（`family: 2`）与 `isIPv6Accepted: true`；v6 overlay 路由与 v6 排除路由分别映射；`::/0` 与 `0.0.0.0/0` 同闸 |
| 平台根因 | OpenHarmony netmanager 在 VPN 路径**忽略 `hasGateway`**、无条件把网关当下一跳；内核 `fib6_nh_init` 拒绝**本机地址**与 `::` 作 v6 网关；netd 不读 netlink ACK ⇒ `create` 仍成功、失败静默。真机 r1–r6 因此「地址装上、路由不进 VPN 表」 |
| 规避 | overlay 路由网关取**本机 `/64` 内一个非本机地址**（`<network>::1`；本机即 `::1` 时用 `::2`），并显式 `isIPv4Accepted: true`（平台按最后一个地址的族标志覆盖 v4 接受位）。r7 由此打通 v6 overlay（应用 v6 进 TUN、入向 v6 到内核、HTTP over v6 成功） |
| 回退 | 平台拒绝/自检失败**整体回 v4-only**（无部分回退），同腿重提一次，ACK `kind=v6-fallback`；回退不占自动重建预算 |
| 开关 | 设置页「**IPv6（实验性）**」默认关，持久化 `netbird-ipv6-overlay.json`；运行时切换经 500 ms mailbox 到 VPE，连接上切换返回 `reconnect_required`（不自作断线） |
| v6 自检 | 内核 MLDv2/DAD 地址证据 + NetManager 属性回读（显式路由参与判定）；UDP 捕获类探测在 HarmonyOS 上无效（应用自身流量被 VPN 豁免），已弃用 |
| 探针 | 独立非门诊断开关 `v6_overlay_probe`（票据键、默认 false、一次性），与 N2 证据臂互斥 |
| 自检 | 新增 `run-v6-overlay.mts` / `run-v6-selfcheck.mts` / `run-route-validation.mts` 等，selfcheck 总数 57→58 |

### 1.3 文档与工单素材（`37cb64f`）

`ipv6-overlay-design.md` v3.2（范围/非目标、H1–H5、S0–S4 验收、§3.7.2 七轮试开与根因、§3.7.3 平台机制）；三份 `ipv6-recon-*` 盘点；四轮 `ipv6-t0-review-*`；探针手册 `ipv6-probe-runbook-20261203.md` §0–§15；华为工单素材 `ipv6-harmonyos-vpn-ipv6-routing-issue-20261204.md`（netmanager 网关语义问题与规避）；N2 冻结口径修订提案（OPTIONAL，默认分测不生效）；`native-nx-governance` / `open-obligations-ledger` / `n3-management-protocol-notes` / `route-selection` 只追加。

### 1.4 版本（`148c0d5`）

抬版本到 `0.0.62`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 61→62、versionName 0.0.61→0.0.62）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.5 代码侧验证（main HEAD `148c0d5`，权威日志 `artifacts/release-0.0.62/evidence/`）

| 门槛 | 结果 |
|---|---|
| `cargo test --offline --locked`（`CARGO_TARGET_DIR=/home/worker/n2h-kit/cargo-target-0034`） | **63 个测试二进制、1420 passed / 0 failed / 5 ignored**，exit 0；三个既有竞态 flake 本轮**均未出现** |
| selfcheck（`client/entry/selfcheck/run-*.mts`，58 个） | **58/58 exit 0、0 failed** |
| 依赖核对 | `git diff --stat 73cea73..HEAD -- client/core/Cargo.lock client/core/Cargo.toml client/entry/oh-package.json5 client/oh-package.json5 client/entry/src/main/module.json5` **为空** ⇒ `THIRD-PARTY-NOTICES.md` / `NOTICE` 无需刷新（核对无变化） |

## 2. 构建 / 签名 / 装机

构建命令（不带 `CARGO_TARGET_DIR`，`DEVECO_SDK_HOME` 为不含 `/sdk` 的 CLT 根）：

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工前 `git status` 干净，HEAD `148c0d5`；构建后 tracked 文件仍 0 行改动（只写被忽略的 `client/entry/build`、`client/entry/libs`）。
- core 交叉编译 `cargo build --release --target aarch64-unknown-linux-ohos --offline --locked` exit 0，**缓存命中** `Finished release profile … in 0.28s`（`client/core/target` 已是 HEAD 源码产物）；`netbird_core (lib) generated 6 warnings`（与 0.0.61 同族）。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=ef3f538acee18ff09b8673d17de873675b887721186fdd5284d60db30e87ae47`（0.0.61 为 `b842ce49…`） |
| hvigor | `CompileArkTS` 10 s 87 ms，**BUILD SUCCESSFUL in 17 s 213 ms**（33 tasks：27 executed / 6 up-to-date） |
| unsigned HAP | **8,160,018 B** `0709ca04ed13294a346357797ab1c5fa3bb2c2c73b45bdcd364b907d1e3453d1`（0.0.61 为 7,757,350 B，**+402,668 B**） |
| core 产物（未 strip） | `libnetbird_core.so` 10,079,424 B `2eaf74a6412c504e622fc531ac6b761cf458b5a70f5fc70cade1e2ee2bbd5021` |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` 7,145,872 B **`61e3f85325d45d002c824fb79d22aa76a2453e8447635f5a67a71ec7b4a1ae8c`**（hvigor `DoNativeStrip` 后成员；`build.sh` 5 条 `VERIFY OK` 全过）。**与 0.0.61 的 `748a4bce…` 不同**，符合本轮 Rust 改动 |
| 包内 `.so` 形态 | `ELF 64-bit LSB shared object, ARM aarch64, dynamically linked, stripped` |
| pack.info | `version code=62 name=0.0.62`，bundleName `cn.alfadb.netbird`，apiVersion target=26 compatible=26，Release，deviceType `phone`+`2in1` |

签名（18:57:36–18:57:45）：先校验后现编译——`sha256sum -c HapSignLauncher.java.sha256` → `OK`；`javac -proc:none` rc=0（0 行输出）；`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`（与 0.0.59 / 0.0.61 一致）。工具 `hap-sign-tool.jar`，参数固定 `KEY_ALIAS=netbird-harmonyos`、`COMPATIBLE_VERSION=26`；口令只经 `pwd-file` 路径。两份包签名 rc=0（`Sign Hap success!` + `signApp errCode=SUCCESS_CODE`）。11 份签名/校验日志对 `pwd-file` 的匹配行数**全部为 0**。

| 包 | profile | 大小 | sha256 | rc |
|---|---|---|---|---|
| `netbird-0.0.62-phone-signed.hap` | ACL | **8,272,465 B** | `8ace8d97ebd0677443e60d1b750a46ee4856f6971a6d9048d4be6685f4198f27` | 0 |
| `netbird-0.0.62-pc-signed.hap` | MatebookFold | **8,272,468 B** | `eb3a7fcb20c3311d1aea280d8b112555ed9616aa2b44bd9f1130096e16d45152` | 0 |

两份签名包：`verify-app` rc=0、`Digest verify result: true / SHA-256`、`verify-app success`；`verify-profile` rc=0、`verifiedPassed: true` / `message: OK`；profile type/bundle/apl = `debug` / `cn.alfadb.netbird` / `normal`；UDID 手机 `C863D22E…D833`、PC `88E252CC…611E` 各自命中；内嵌 profile 与源 p7b `cmp` 逐字节一致；`unzip -t` rc=0 `No errors detected`；签名包内 `.so` 仍为 `61e3f853…`。

装机（18:58:01–18:58:06，**只 `install -r`**，未卸载、未登出、未改应用内设置）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **62 / 0.0.62**，installTime 1789309788737（保留），updateTime 1796381884004 |
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **62 / 0.0.62**，installTime 1791723572583（保留），updateTime 1796381887285 |

装后双端 `ps` 均无 `cn.alfadb.netbird` 进程（`install -r` 结束旧进程，符合预期）；双端 `installTime` 保留、全程未卸载未登出。

## 3. 真机验证

> 观测口径：本轮应用自身的状态行主要落在应用沙箱的 `netbird-vpn.log`（`PL|sess=…|line=…` 结构），`hilog -x` 承载平台/`file_api` 行与部分 W/E 级应用行（手机 `A02900`，PC 侧 `A02900` 未进入缓冲）；因此连接时间线以 `netbird-vpn.log` 的墙钟（`wall_ms` / `ts`，UTC+8 换算）为准，hilog 行另按采集时间窗统计。

### V1 连接

**PC（ui pid 63107 / vpn pid 63185，18:58:25 启动）：✅ `connected`，19 peers / 10 在线**

| 时刻（本地） | 事件（原文） |
|---|---|
| 18:58:25.035 | vpn 会话建立（`vpn_connection_created`） |
| 18:58:25.485 | `connector: state -> connected` |
| 18:58:25.530 | `connector: network map applied serial=1339 peers=19 routes=3` |
| 18:58:25.732 | `N7_WG_FEED|device-up|data-plane-started|mtu=1280|mtu_source=core-default` |
| 18:58:26.807 | 首条非零 `peers_online=1`（`VPN_STATUS_PUBLISH`） |
| 19:14:11 | 末次采样 `peers_online=10 peers_relay=5`，`state=connected` |

UI：**已连接**、`NetBird IP 100.108.114.25`、`10/19 已连接`、5 直连 / 5 中继。终态 `netbird-status.json`：`state=connected`、`peer_count=19`、`wg_sessions=10`、`fqdn=matebookfold.netcenter.local`、`address=100.108.114.25`、`mtu=1280`、`signal_registered=true`、`relay.state=ready`（`rels://home.alfadb.cn:28443`）、`reconnects=0`、`signal_reconnects=0`、`relay.reconnects=0`。

> 偏离记录：本轮 PC `aa start` 后**应用自动重连**（UI 直接显示「已连接」），未执行先例的「点连接」坐标点击；`state -> connected` 在扩展启动后 0.450 s 完成，连接路径与 0.0.61 点按后一致。

**手机（ui pid 4478 / vpn pid 5026，19:18:03 点击「连接」）：✅ `connected`，19 peers / 11 在线**

| 时刻（本地） | 事件（原文） |
|---|---|
| 19:18:03.900 | `uitest uiInput click 658 584`（「连接」按钮 bounds `[427,353][889,815]`，与先例坐标一致） |
| 19:18:07.450 | `connector: state -> connecting` |
| 19:18:08.156 | `connector: state -> connected` |
| 19:18:08.193 | `connector: network map applied serial=1341 peers=19 routes=2` |
| 19:18:08.715 | `N7_WG_FEED|device-up|data-plane-started|mtu=1280|mtu_source=core-default` |
| 19:18:09.807 | 首条非零 `peers_online=1`（`VPN_STATUS_PUBLISH`） |
| 19:22:49 | 末次采样 `peers_online=11`，`state=connected` |

UI：「已连接」、`NetBird IP 100.108.142.138`、**`NetBird IPv6 fd2a:85e7:f05b:9218:2856:51:6cad:55ad/64`**、`alfadbphone.netcenter.local`、`11/19 已连接`。终态 `netbird-status.json`：`state=connected`、`peer_count=19`、`wg_sessions=11`、`address=100.108.142.138`、`fqdn=alfadbphone.netcenter.local`、`mtu=1280`、`reconnects=0`、`signal_reconnects=0`。

### V2 手机 IPv6 overlay 生效（开关此前已开，app 数据保留）

| 证据 | 原文/值 |
|---|---|
| core 地址证据 | `N6_WG_DEVICE|v6-addr-seen|src=mld|own=fd2a:85e7:f05b:9218:2856:51:6cad:55ad`（19:18:08.795） |
| NetManager 回读 | `V6_NETMGR_PROPS|nets=2|vpn=found|if=vpn-tun|addrs=2|routes=10|v6routes=[{"dst":"fd2a:85e7:f05b:9218::","prefix":64}]`（19:18:08.916，hilog W） |
| NetManager v6 判定 | `V6_NETMGR_V6|vpn=found|own_addr=present|v6routes=1|v4routes=9`（19:18:08.917） |
| `netbird-status.json` | `v6 = {"enabled": true, "generation": 1, "state": "active", "reason": "mld", "routes": 0, "captured": 0}` |
| `network.prefix_v6` | `fd2a:85e7:f05b:9218:2856:51:6cad:55ad/64` |
| 内核 `/proc/net/ipv6_route` | 4 条 `fd2a85e7f05b9218…`，其中 overlay `/64` 的下一跳是 **`fd2a85e7f05b9218::1`（in-prefix 伪网关）dev `vpn-tun`**；另有本地 `/128` 与 connected `/64` |
| `ifconfig vpn-tun` | `inet addr:100.108.142.138`、`MTU:1280`、`UP RUNNING` |
| UI | 「NetBird IPv6 `fd2a:…:55ad/64`」（截图 `phone/phone-ui.png`） |

> 口径说明：`V6_ROUTE_SELFCHECK|…|addr_seen=mld|result=pass` 由 `hilog.info` 输出；本机 hilog 持久化缓冲只留 W/E（2026-12-04 试开轮同口径：pass 行从未在 `hilog -x` 中出现，fail/unavailable 的 W/E 行才有），因此该行未被留存。pass 的等价证据是上表四项：`V6_NETMGR_V6|own_addr=present`（W 级）+ `v6.state=active/reason=mld` + `N6_WG_DEVICE|v6-addr-seen|src=mld` + 内核 `/64 via ::1` 路由。

### V3 PC：默认关已验证，19:17:47 由用户外部开启后成为第二个 v6 生效节点

**默认关（发版包自身行为）**：19:06 与 19:14 两次 `netbird-status.json` 均为 `v6 = {"enabled": false, "generation": -1, "state": "off", ...}`、`network.prefix_v6 = null`；内核 `/proc/net/ipv6_route`（33 行）**无** `fd2a85e7f05b9218` 条目。即「IPv6（实验性）」默认关语义成立。

**外部开启（不属本次发版的脚本动作，用户手动操作）**：19:17:47 设备上出现开关门铃 `netbird-ipv6-switch-request.json` = `{"v":1,"id":"ui-ipv6-1796383067461-1","management_url":"https://api.netcenter.alfadb.cn","enabled":true,"ts":1796383067461}`，持久开关 `{"v":1,"enabled":true}`；19:18:06 旧 vpn 会话 pid 63185 `state -> disconnected` + `vpn_destroy_begin`，19:18:08.911 新会话 pid 5693 启动、19:18:09.469 `state -> connected`。

**PC 开启后的 v6 证据**：

| 证据 | 原文/值 |
|---|---|
| core 地址证据 | `N6_WG_DEVICE|v6-addr-seen|src=mld|own=fd2a:85e7:f05b:9218:596d:d719:9bf0:41e7`（19:18:10.210） |
| `netbird-status.json` | `v6 = {"enabled": true, "generation": 1, "state": "active", "reason": "mld", ...}`；`network.prefix_v6 = fd2a:85e7:f05b:9218:596d:d719:9bf0:41e7/64` |
| 内核 `/proc/net/ipv6_route` | `fd2a85e7f05b9218…/64` 下一跳 `fd2a85e7f05b9218::1` dev `vpn-tun`（同类 in-prefix 伪网关） |

> PC 的 hilog 缓冲不承载应用 `A02900` 行（本轮三次抓取均为 0），故 PC 侧 `V6_NETMGR_PROPS` / `V6_ROUTE_SELFCHECK` 不可得；以上 status + core 地址证据 + 内核路由三项已足以判定该节点 v6 生效。

### V4 稳定性（≥5 min，双端均保持连接）

| 会话 | 观察窗 | 结果 |
|---|---|---|
| PC pid 63185 | 18:58:25.485 → 19:18:06.244（19 min 41 s） | `signal stream broken` / `vpn_net_switch` / `recovery_abort` / `vpn_dataplane_stale` / `vpn_dataplane_restart` / `panicked` / `peer-auth rejected` / `write_timeout` / `relay_dead` / **fallback** 全 **0**；`reconnects=0`、`signal_reconnects=0`、`relay.reconnects=0`；`peers_online` 1→10；`updated_at_ms` 持续推进 1796382306443 → 1796382849162 |
| 手机 pid 5026 | 19:18:08.156 → 19:23:24（5 min 16 s） | 同类异常计数 **0**；`reconnects=0`、`signal_reconnects=0`；`peers_online` 1→11；`netbird-status.json` 的 `updated_at_ms` 持续推进（1796383369284 → 1796383404407） |
| PC pid 5693（v6 开） | 19:18:09.469 → 19:23:24（5 min 15 s） | 同类异常计数 **0**；`reconnects=0`、`signal_reconnects=0`；`peers_online` 11；status 持续推进（→ 1796383405753） |

> 19:18:06 PC 的 `state -> disconnected` 是用户开 v6 后的一次**主动重连**（旧会话被 destroy、新会话建立），不是链路自愈/fallback；已单独登记，不计入异常。

## 4. 已知限制与待办

- **IPv6 开关默认关、实验性**：能力位仅在 `disable_ipv6=false` 时宣告；打开后需重连生效，关开关会撤宣告并 `retire(user-disabled)`。打开前须按 `docs/ipv6-overlay-design.md` §3.6 评估。
- **内核自发 ICMPv6 回包不走 VPN 表**：对端 ping 手机 overlay 地址时，内核 `OutEchoReplies` 增长但 `vpn-tun` TX 不变 ⇒ echo reply 对端收不到；应用层 TCP/UDP 正常。属平台行为，已在工单素材 §5 记录。
- **underlay 双栈未做**：端点仍只接受 v4，v6 ICE/STUN/TURN/relay 与 v6 管理端点、`::1` 本地 DNS、ACL/firewall 均为非目标（设计稿 §1.2 N1–N5）。
- **ACL 未实现**：本仓 `FirewallRule` 0 命中，属既有缺口，另行立项。
- **三个既有测试竞态 flake**：`signal_channel` 计数、`host_interop_n9` fd、route-request mtime；本轮 63 套件 1420 passed 未出现，若复现单跑 3 次确认后如实登记。
- **`file_api: Failed to open file for libuv error -2` 周期性出现（本轮新观测）**：来源是 S4 的 IPv6 开关门铃——`maybePollV6SwitchRequest` 每 500 ms 调 `readTextBounded`，直接 `fs.open('netbird-ipv6-switch-request.json')`；文件不存在时平台 fs 层打一条 E 行。自然对照：PC 在 19:17:47 之前该文件不存在，19:02–19:18 持续约 1.4 条/s；用户开启 v6 写出该门铃文件后，PC 侧该噪音**消失**（19:20 抓取 0 条）。手机的门铃文件不存在（只有持久开关），18:08–19:19 仍在打。**不影响功能**（读取失败按「无请求」处理），属日志噪音；建议后续先 `access`/`stat` 或缓存「文件不存在」态。本轮按边界不改源码，如实留档。
- **pass 自检行的 hilog 可见性**：`V6_ROUTE_SELFCHECK|…|result=pass` 走 `hilog.info`，本机持久化缓冲只留 W/E，故 `hilog -x` 里只能看到 fail/unavailable 的 W/E 行（与 2026-12-04 试开轮一致）。v6 生效判定改用 `V6_NETMGR_V6`（W）+ status + core 地址证据 + 内核路由四项，见 V2/V3。
- **PC 的 v6 开关是用户外部开启的**：19:17:47 门铃 `ui-ipv6-1796383067461-1` + 19:18:06 主动重连，不属本次发版的构建/签名/装机脚本；发版包自身的默认仍是关（19:06 / 19:14 两次 status 为 `v6.state=off`）。
- **PC 启动即自动重连**：装后 `aa start` 未点「连接」即 `connected`（18:58:25.485），与 0.0.61「点按后连接」不同；属应用既有自动连接行为，非本版改动。
- **手机装机后被锁屏挡住（环境事实，非缺陷）**：`aa start` 报 `10106102 The device screen is locked…`，期间设备还触发「防误触模式」（顶部传感器被遮挡）；`power-shell wakeup` 与滑出防误触后 keyguard 仍在（密码输入层）。按边界未猜/绕过锁屏，由用户于 19:17 人工解锁后正常（见 V1/V2）。

## 5. 回滚

`artifacts/diag-20261130-pc/round4-061/signed/` 的 0.0.61 第四轮包（见 `docs/release/0.0.61/RELEASE.md` §5）：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.61-pc-signed-r4.hap` | 7,876,470 B | `f127d36ae72a474d9eb0d20516f1e0ac3941b09ca1c4ca664514913d2306e7eb` |
| `netbird-0.0.61-phone-signed-r4.hap` | 7,876,467 B | `47a53d5fd0ad87905d8e1f79f7d69067074e42e2eb18e9f7310acb5ce0e943a6` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并会丢配置/登录态（与 0.0.58–0.0.61 发布记录同口径）。回滚不需要改服务端：本轮未改服务端配置与协议默认值（能力位/证书姿态开关仍默认关）。

## 6. 证据目录

`artifacts/release-0.0.62/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `evidence/build.log` | 构建权威日志（core 交叉编译、6 warnings、hvigor、5 条 `VERIFY OK`、unsigned 大小/sha256） |
| `evidence/cargo-test.log` | `cargo test` 全量：63 个二进制、1420 passed / 0 failed / 5 ignored |
| `evidence/selfcheck.log` | 58 个 `run-*.mts` 的 EXIT/末行与汇总（58/58 exit 0） |
| `sign-work/` | 签名脚本、launcher 校验、javac、`class-sha256.txt`、两份签名 HAP、`verify-phone/`、`verify-pc/`（verify-app / verify-profile / profile.json / `unzip -t` / 包内 `.so` sha）、口令匹配计数 0 |
| `evidence/pre/`、`evidence/post/` | 双端装前/装后 `bm dump`（版本、installTime/updateTime）与 `ps` |
| `evidence/install/install-r.log` | 双端 `install -r` 原文与 rc |
| `evidence/verify/aa-start.log` | 双端 `aa start` 原文（含手机 10106102） |
| `evidence/verify/pc/` | PC `netbird-vpn*.log`（连接时间线原始行）、`hilog-1/2/3.txt`、`netbird-status*.json`（含 v6 开启前后快照）、`netbird-routes.json`、`pc-kernel-v6.txt`、`pc-ui.png`、`netbird-ipv6-overlay.json` / `netbird-ipv6-switch-request.json` |
| `evidence/verify/phone/` | 手机 `layout-before.json`、`netbird-vpn*.log`（连接/自检原始行）、`hilog-1.txt`（含 `V6_NETMGR_PROPS` / `V6_NETMGR_V6`）、`netbird-status*.json`、`netbird-ipv6-overlay.json`、`phone-kernel-v6.txt`（`/proc/net/ipv6_route` 四条 fd2a）、`ifconfig vpn-tun`、`phone-ui.png` |
