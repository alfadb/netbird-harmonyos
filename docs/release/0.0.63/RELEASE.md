# 0.0.63 发布记录（2026-12-04）

## 0. 版本一句话

0.0.62 的两处 shell 修复：IPv6 开关门铃改为**先 `access` 再 `open`**，文件不存在时不再触发平台 `file_api: Failed to open file for libuv error -2` 噪音；v6 自检通过行 `V6_ROUTE_SELFCHECK|…|result=pass` 由 **INFO 提为 WARN**，设备持久化日志（只留 W/E）从此能看到通过证据。无 Rust 改动，包内 `.so` 与 0.0.62 相同。版本 0.0.63。

## 1. 内容（改动清单）

`8675f26`（0.0.62 发布记录）→ `01282f4`（`chore(release): 0.0.63`）共 2 个提交。

### 1.1 门铃 access-before-open（`da0ca99`）

| 项 | 说明 |
|---|---|
| 根因 | VPE 每 500 ms 轮询 `netbird-ipv6-switch-request.json`；门铃文件不存在时 `readIpv6SwitchRequest` 直接 `fs.open`，平台 fs 层每次尝试都打一条 `Failed to open file for libuv error -2`（0.0.62 手机旧进程实测 18:42–19:42 持续有该行，19:42 换装后归零，见 V4） |
| 修法 | `readIpv6SwitchRequest` 在 `fs.open` 前先 `fs.accessSync(path)` 判存在（沿 `NetBirdConnector.readPublishedStatus` 既有写法）；不存在直接返回 `null`，不再产生平台 open 失败。共享的 `readTextBounded` 不动（其它调用方可能合法打开预期存在的路径） |
| 自检 | `run-v6-selfcheck.mts` 新增：门铃不存在时 `fs.open` 计数 **0**、存在时为 **1**；`run-exclusion-generation.mts` 同步钉住调用形态 |

### 1.2 自检通过行提为 WARN（`da0ca99`）

`V6_ROUTE_SELFCHECK|gen=…|routes=…|ready_wait_ms=…|addr_seen=…|result=pass` 由 `hilog.info` 改为 `hilog.warn`。设备持久化缓冲只留 W/E；修复前 pass 无任何可追溯记录（fail/unavailable 本来就是 W/E），修复后通过也可在 `hilog` 中取证。

### 1.3 版本（`01282f4`）

抬版本到 `0.0.63`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 62→63、versionName 0.0.62→0.0.63）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.4 代码侧验证（main HEAD `01282f4`，权威日志 `artifacts/release-0.0.63/evidence/`）

| 门槛 | 结果 |
|---|---|
| `cargo test --offline --locked`（`CARGO_TARGET_DIR=/home/worker/n2h-kit/cargo-target-0034`） | **63 个测试二进制、1420 passed / 0 failed / 5 ignored**，exit 0；三个既有竞态 flake 未出现 |
| selfcheck（58 个 `run-*.mts`） | **58/58 exit 0、0 failed** |
| 依赖核对 | 同五个文件 `git diff --stat` **为空** ⇒ `THIRD-PARTY-NOTICES.md` / `NOTICE` 无需刷新（核对无变化） |

## 2. 构建 / 签名 / 装机

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工前 `git status` 干净，HEAD `01282f4`；构建后 tracked 文件 0 行改动。
- core 交叉编译（`cargo build --release --target aarch64-unknown-linux-ohos --offline --locked`）exit 0，**缓存命中 0.28 s**（Rust 未变）；`netbird_core (lib) generated 6 warnings`（同族）。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=ef3f538acee18ff09b8673d17de873675b887721186fdd5284d60db30e87ae47`（与 0.0.62 相同） |
| hvigor | `CompileArkTS` 13 s 488 ms，**BUILD SUCCESSFUL in 19 s 360 ms**（33 tasks：27 executed / 6 up-to-date） |
| unsigned HAP | **8,160,102 B** `9e65a1fc9b036d9f6f5900a93c61fa6e1a3978b59e27825810c91716953ba393`（0.0.62 为 8,160,018 B，+84 B） |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` 7,145,872 B **`61e3f85325d45d002c824fb79d22aa76a2453e8447635f5a67a71ec7b4a1ae8c`**（**与 0.0.62 相同**，符合无 Rust 改动） |
| pack.info | `version code=63 name=0.0.63`，apiVersion target=26 compatible=26，Release，deviceType `phone`+`2in1` |

签名（19:42:03–19:42:12）：launcher 侧车 `OK`；`javac -proc:none` rc=0；`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`；`KEY_ALIAS=netbird-harmonyos`、`COMPATIBLE_VERSION=26`；两份均 `Sign Hap success!` + `signApp errCode=SUCCESS_CODE`；verify-app `Digest verify result: true / SHA-256`、`verify-app success`；verify-profile `verifiedPassed: true`；profile `cmp` 逐字节一致；`unzip -t` 无错误；UDID 各自命中；11 份日志对 pwd-file 的匹配行数全为 0。

| 包 | profile | 大小 | sha256 |
|---|---|---|---|
| `netbird-0.0.63-phone-signed.hap` | ACL | **8,272,383 B** | `d4d6b23f988011e52ec9d6245df28c0aaf8d3f20f762650ce134395448be5dce` |
| `netbird-0.0.63-pc-signed.hap` | MatebookFold | **8,272,389 B** | `793aef266df311ec9237ffcba722753dffe80e57c3339ab4b01fc73e1e622520` |

装机（19:42:17–19:42:21，**只 `install -r`**，未卸载/登出/改应用内设置）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **63 / 0.0.63**，installTime 1789309788737（保留），updateTime **1796384539828** |
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **63 / 0.0.63**，installTime 1791723572583（保留），updateTime **1796384542642** |

装后双端进程均被 `install -r` 结束；随后 `aa start` 双端均**自动重连**（app 数据保留，无需点按）。

## 3. 真机验证

### V1 双端连接

| 端 | 时刻（本地） | 事件（原文） |
|---|---|---|
| PC（ui pid 14184 / vpn pid 14628） | 19:42:34.700 | `connector: state -> connected`；`network map applied serial=1346 peers=19 routes=3`；`N7_WG_FEED|device-up|data-plane-started|mtu=1280`；首条非零 `peers_online=1` 19:42:35.916 |
| 手机（ui pid 20533 / vpn pid 21037） | 19:42:52.847 | `connector: state -> connected`；`network map applied serial=1347 peers=19 routes=2`；`N7_WG_FEED|device-up|data-plane-started|mtu=1280`；首条非零 `peers_online=1` 19:42:54.010 |

终态 status（19:45 快照）：PC `100.108.114.25` / `matebookfold.netcenter.local`，手机 `100.108.142.138` / `alfadbphone.netcenter.local`，双端 `state=connected`、`peer_count=19`、`wg_sessions=12`、`reconnects=0`、`signal_reconnects=0`、`relay.reconnects=0`、`mtu=1280`。

> 说明：为采集 PC 的 WARN 自检行（见 V3），19:45:09 对 PC 做了一次**受控断开→重连**（新 vpn pid 15473，19:45:21.496 `connected`），最终两端保持连接。

> 最终态（19:53:47）：PC pid 15473、手机 pid 33007（后台回收后自动重连的新会话）均 `connected`、v6 `active`、`12/19`。

### V2 双端 IPv6 均生效（两端开关此前已开，app 数据保留）

| 端 | status `v6` | `network.prefix_v6` | core 地址证据 | 内核 `/proc/net/ipv6_route` |
|---|---|---|---|---|
| 手机 | `{"enabled":true,"generation":1,"state":"active","reason":"mld"}` | `fd2a:85e7:f05b:9218:2856:51:6cad:55ad/64` | `N6_WG_DEVICE\|v6-addr-seen\|src=mld\|own=fd2a:…:55ad`（19:42:53.312） | 4 条 fd2a，overlay `/64` 下一跳 `fd2a85e7f05b9218::1` dev `vpn-tun` |
| PC | `{"enabled":true,"generation":1,"state":"active","reason":"mld"}` | `fd2a:85e7:f05b:9218:596d:d719:9bf0:41e7/64` | `N6_WG_DEVICE\|v6-addr-seen\|src=mld\|own=fd2a:…:41e7`（19:45:22.238） | 4 条 fd2a，overlay `/64` 下一跳 `fd2a85e7f05b9218::1` dev `vpn-tun` |

即 in-prefix 伪网关在两端都装了 `/64` 路由；`ifconfig vpn-tun` 手机 `inet addr:100.108.142.138`、MTU 1280、UP RUNNING。

### V3 `V6_ROUTE_SELFCHECK|…|result=pass` 已在 hilog 中可见（WARN）

| 端 | 原文 |
|---|---|
| 手机 | `12-04 19:42:53.510 21037 21037 W A02900/cn.alfadb.netbird:vpn/NetBirdVpn: V6_ROUTE_SELFCHECK\|gen=1\|routes=0\|ready_wait_ms=207\|addr_seen=mld\|result=pass`（`hilog -x` 取到） |
| PC | `12-04 19:45:22.375 15473 15473 W A02900/cn.alfadb.netbird:vpn/NetBirdVpn: V6_ROUTE_SELFCHECK\|gen=1\|routes=0\|ready_wait_ms=205\|addr_seen=mld\|result=pass`（`hilog` 实时流取到） |

> 观测口径：PC 端 `hilog` 的 app 缓冲只有 512 KB（`hilog.buffersize.app=524288`，手机为 16 MB），`hilog -x` 事后抓取时该行可能已被轮转掉；本轮是在**受控重连的同时开 `hilog` 实时流**抓到的。同批还取到手机 `V6_NETMGR_PROPS|nets=2|vpn=found|if=vpn-tun|addrs=2|routes=10|v6routes=[{"dst":"fd2a:85e7:f05b:9218::","prefix":64}]`、`V6_NETMGR_V6|vpn=found|own_addr=present|v6routes=1|v4routes=9`，PC 同口径 `routes=11` / `v4routes=10`。

### V4 手机 `file_api: Failed to open file` 实时行数 = 0（修复验证）

采集窗口 **19:42:52（新 vpn 进程 pid 21037 启动）→ 19:50:50**（7 min 58 s，`hilog -x` 共 257,288 行）：

| 统计 | 结果 |
|---|---|
| 窗口内 `cn.alfadb.netbird:vpn/file_api` 行数 | **0** |
| 整份文件同 tag 行数 | 4,615，**全部是历史**：首行 18:42:31.512、末行 **19:42:19.391**（旧 0.0.62 vpn 进程 pid 5026 被 `install -r` 结束前的最后一条）；新进程启动后归零 |
| 窗口内应用 `A02900` 行 | 5 条（3 条 v6 自检/回读 + 2 条启动），说明应用日志本身在正常输出，不是"没日志"造成的假 0 |

口径：按采集时间窗过滤，不数历史缓冲（0.0.61 发布记录已登记该观测口径）。

### V5 稳定性（≥5 min，无 reconnect / fallback）

| 会话 | 观察窗 | 结果 |
|---|---|---|
| 手机 pid 21037 | 19:42:52.847 → 19:48:58.964（**6 min 06 s**） | 异常/`reconnect`/`fallback` **0**；`reconnects=0`、`signal_reconnects=0`、`relay.reconnects=0`；`peers_online` 1→**12**；status `updated_at_ms` 推进至 1796384938962 |
| PC pid 15473 | 19:45:21.496 → 19:53:50（**8 min 29 s**） | 异常/`reconnect`/`fallback` **0**；`reconnects=0`、`signal_reconnects=0`、`relay.reconnects=0`；`peers_online` 1→**12**；status → 1796385228208 |

异常行集合：`signal stream broken` / `vpn_net_switch` / `recovery_abort` / `vpn_dataplane_stale` / `vpn_dataplane_restart` / `panicked` / `peer-auth rejected` / `write_timeout` / `relay_dead` / `fallback`。PC 19:45:09 的断开是 V3 取证用的受控断开，不是异常。

**窗口后的一次扩展回收（如实登记，非网络 reconnect/fallback）**：手机 pid 21037 的最后一条日志是 19:48:58.964（6 min 06 s 连续会话内 0 异常）。19:52:08.416 UI 打出 `UI_AUTO_RECONNECT|trigger=background|reason=stale-unconfirmed|attempt=1|note=extension-reclaimed`，19:52:10 新 vpn 进程 pid 33007 建立并再次自检 pass（`addr_seen=mld`）；19:53:47 复核该新会话仍 `connected`、`peers_online=12`、0 异常（1 min 39 s）。原因是用户把手机切到其它 App（后台）后 VPN 扩展被系统回收，属**既有后台驻留/回收行为**，不是链路抖动或 fallback；UI 自动重连自愈。最终（19:53:47）双端仍 `connected`、v6 `active`。

## 4. 已知限制与待办

- **IPv6 开关仍为实验性、默认关**：本版两端开关均为用户此前打开（app 数据保留）；发版包默认仍关，能力位仅在 `disable_ipv6=false` 时宣告。
- **内核自发 ICMPv6 回包不走 VPN 表**：对端 ping overlay v6 地址收不到 echo reply，应用层 TCP/UDP 正常（0.0.62 已登记）。
- **underlay 双栈与 ACL 仍未做**：端点仅 v4、v6 ICE/STUN/TURN/relay、`::1` 本地 DNS、firewall/ACL 均为非目标。
- **三个既有测试竞态 flake**：`signal_channel` 计数、`host_interop_n9` fd、route-request mtime；本轮 1420 passed 未出现。
- **PC hilog app 缓冲偏小（环境事实）**：512 KB，`hilog -x` 事后抓取容易丢行；需要逐行证据时应开实时流或先 `hilog -w refresh`。不影响功能。
- **后台驻留/系统回收策略（既有行为，历来未验证，列观察项）**：手机切到其它 App 后，VPN 扩展会被系统回收；本次从回收到 UI 自动重连约 **3 分钟**（19:48:58.964 最后一条日志 → 19:52:08.416 `UI_AUTO_RECONNECT`，19:52:10 自检 pass）。该行为与本版改动无关，但"回收到重连的时间窗/期间 overlay 是否短暂中断"未做专项验证。
- **门铃文件不存在时的噪音已修复**：0.0.62 的 `file_api: Failed to open file` 每 500 ms 一条由本版 `access-before-open` 消除（V4 实测）；手机因门铃文件不存在仍会每 500 ms 做一次 `accessSync`（只读 stat，不产生平台 E 行）。

## 5. 回滚

`artifacts/release-0.0.62/sign-work/` 的 0.0.62 签名包：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.62-pc-signed.hap` | 8,272,468 B | `eb3a7fcb20c3311d1aea280d8b112555ed9616aa2b44bd9f1130096e16d45152` |
| `netbird-0.0.62-phone-signed.hap` | 8,272,465 B | `8ace8d97ebd0677443e60d1b750a46ee4856f6971a6d9048d4be6685f4198f27` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并丢配置/登录态。本轮未改服务端配置与协议默认值。

## 6. 证据目录

`artifacts/release-0.0.63/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `evidence/build.log` | core 交叉编译、6 warnings、hvigor、5 条 `VERIFY OK`、unsigned 大小/sha256 |
| `evidence/cargo-test.log` | 63 个二进制、1420 passed / 0 failed / 5 ignored |
| `evidence/selfcheck.log` | 58 个 `run-*.mts` 的 EXIT/末行与汇总 |
| `sign-work/` | 签名脚本、launcher 校验、javac、class sha、两份签名 HAP、`verify-phone/`、`verify-pc/`（verify-app / verify-profile / profile.json / `unzip -t` / 包内 `.so` sha）、口令匹配计数 0 |
| `evidence/post/` | 双端装后 `bm dump`（63 / 0.0.63、installTime/updateTime） |
| `evidence/install/install-r.log` | 双端 `install -r` 原文与 rc |
| `evidence/verify/aa-start.log` | 双端 `aa start` 原文 |
| `evidence/verify/phone/` | `netbird-vpn*.log`、`hilog-1/2.txt`（含 pass WARN 行与 V4 时间窗统计原始行）、`netbird-status*.json` |
| `evidence/verify/pc/` | `netbird-vpn*.log`、`hilog-stream.txt`（实时流含 pass WARN 行）、`hilog-1.txt`、`netbird-status*.json`、`layout-*.json` |
| `evidence/verify/kernel-v6.txt` | 双端 `/proc/net/ipv6_route` fd2a 条目与手机 `ifconfig vpn-tun` |
