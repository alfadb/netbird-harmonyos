# 0.0.65 发布记录（2026-12-20）

## 0. 版本一句话

0.0.64 的两项核心修复：受保护 DNS 路径类失败（EPERM / ENETUNREACH / EHOSTUNREACH / ENODEV）改为链级重建、成功即清 latch，socket 供应路径新增 `protect_epoch` / `rebuild_failed` / `escalate`；UI 活着即可后台重连（去掉 not-foreground 硬门，统一按死亡证据 + 60 s 冷却 + 3 次预算），受控实验里测试钩子退出到新扩展 `connected` 为 **2.98 s**。另含查杀记录早于 marker 不再等 300 s、无状态文档时沉默时长回退、三个测试 flake 修复。版本 0.0.65。**测试钩子仅测试用，公开发布前须移除或加构建门。**

## 1. 内容（改动清单）

`bd98899`（0.0.64 发布记录）→ `0d88259`（`chore(release): 0.0.65`）共 5 个提交（`c4078f3` flake、`c31ff55` DNS、`bc8b6db` 后台重连、`a50d5aa` 测试钩子、`0d88259` 版本），33 个已跟踪文件改动 + 2 个新代码文件；2 份调研文档随发布记录提交。

### 1.1 受保护 DNS 路径类失败链级重建（`c31ff55`）

| 项 | 说明 |
|---|---|
| 动机 | 12-18 PC 出现约 **7h53m** 的受保护路径 EPERM 不可自愈；旧网 DNS `192.168.1.1` 残留（`artifacts/dual-diag-20261219/pc/REPORT.md`） |
| core | `protected_dns.rs`：`is_path_unrecoverable` 覆盖 errno 1/101/113/19；`resolve_chain_traced` 链级重建 **N=2**（150 ms / 400 ms）；成功清 latch，N 次仍失败才 `eperm-state` + `mark_unusable`。`socket_supply.rs`：新增 `protect_epoch`、`invalidate_protected_path` 全局 15 s 限流，`PathState` 尾部追加 `protect_epoch` / `rebuild_failed` / `escalate`。`connector.rs`：`physical_network_changed(addr, dns_servers)` 仅在列表非空时替换 |
| shell | `NetBirdVpnExtensionAbility.ets`：epoch 变化按实时物理网重保护（`socket-supply: shell-reprotect epoch= net=`）；`escalate>=3` 且未连接时，最多 10 分钟一次 `restartConnectorForDataPlane`；换网边沿刷新系统 DNS、非空才替换、空列表保留旧表 |

### 1.2 UI 活着即可后台重连（`bc8b6db`）

| 项 | 说明 |
|---|---|
| 修法 | `NetBirdReconnectPolicy.ets`：去掉 not-foreground 硬门，后台 tick 与前台用同一套死亡证据 + 60 s 冷却 + 3 次预算 |
| keep-alive | `NetBirdKeepAlivePolicy.ets` / `NetBirdKeepAliveService.ets`：修正 suspended 事实模型（`isTaskEffective`、suspend 时不重申请、`task-suspended` token）；`Index.ets` 接线；`NetBirdDiagnosticsCore.ets` 白名单加 `keep` |
| 调研依据 | [官方调研](../../harmony-vpn-background-research-20261220-official.md) / [社区调研](../../harmony-vpn-background-research-20261220-community.md)：平台无 VPN 扩展自动拉起；手机无合规 VPN 长时任务；后台启动规则未列 `VpnExtensionAbility`（需实测）；WorkScheduler 2 h 下限且无成功拉起 VPN 扩展案例 → **不做看门狗** |

### 1.3 查杀记录与沉默时长两处判定修正（`bc8b6db`）

| 项 | 说明 |
|---|---|
| 查杀记录早于 marker | 早于当前 marker 的查杀记录不可能属于本写者，视为本写者无记录（不再等 300 s，走 180 s 无记录分支）（`NetBirdReconnectPolicy.ets`） |
| 无状态文档 | `docStaleMs` 恒 0 → `stale-unconfirmed` 永不触发；改为沉默时长退回 marker 时间、再退回本进程首次观察到「marker open 且无文档」的时刻（`Index.ets`）。首轮装机后手机即复现此死角 |

### 1.4 三个既有测试 flake 修复（仅测试代码，`c4078f3`）

`tests/signal_channel.rs`、`tests/host_interop_n9.rs`、`run-route-request.mts` 三处；修前 19/20、20/20（中间版本 27/30）、18/20，修后各 **30/30**；只改测试代码，未改产品代码（`evidence/flake-fix.log`）。

### 1.5 测试钩子（测试专用，公开发布前须移除或加构建门）

`NetBirdDiagTestExit.ets` + `EntryAbility.ets` + 扩展侧既有 500 ms tick：want 参数 `netbirdTestExitVpn=<秒>`（10..86400）→ 写 `netbird-diag-test-exit.request` → 到期且 `connected` 时 `process.exit(137)`，不写 stop、不清 marker；无参数时不写文件、每 tick 仅一次 `accessSync`。新 selfcheck `run-diag-test-exit.mts`（**37 项**）。

### 1.6 版本（`0d88259`）

抬版本到 `0.0.65`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 64→65、versionName 0.0.64→0.0.65）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.7 代码侧验证（工作区内容 = `0d88259`，权威日志 `artifacts/release-0.0.65/evidence/`）

| 门槛 | 结果 |
|---|---|
| `cargo test --offline --locked` | **63 个 test result 块、1431 passed / 0 failed / 5 ignored**，`cargo-rc=0` |
| selfcheck（59 个 `run-*.mts`） | **59/59 exit 0、0 failed**（`total=59 pass=59 fail=0`） |
| flake 复跑 | `signal_channel` / `host_interop_n9` / `run-route-request.mts` 各 **30/30** |
| 依赖核对 | 33 个变更文件中无 `Cargo.toml` / `Cargo.lock` / `oh-package.json5`，依赖清单无改动 |

## 2. 构建 / 签名 / 装机

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工时 HEAD `bd98899`，工作区含本版改动（提交后 = `0d88259`）；构建与签名均基于该内容。
- core 交叉编译（`cargo build --release --target aarch64-unknown-linux-ohos --offline --locked`）exit 0，`Finished release profile in 0.30 s`（重建未改 Rust，缓存命中）；`netbird_core (lib) generated 6 warnings`。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=e456336777c702eb1d91fc93dba277cfe569c0691aa12a4c1852d634b1876bd9` |
| hvigor | `CompileArkTS` 17 s 750 ms，**BUILD SUCCESSFUL in 23 s 178 ms**（33 tasks：20 executed / 13 up-to-date） |
| unsigned HAP | **8,149,278 B** `229ee899ad038f56a813a2d6ae0ed3c126633e26163c347027b88347bc2352f9` |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` 7,123,480 B **`e17e3217afa174a137fef51e9a0f907d2dbecdc75803a1a2fa06c59ef4a4ff6c`**（0.0.64 为 `785684a15b0ba2153d6a2d95d46cff5e57851c45e33556663d5ff95269d93699`） |
| pack.info | `version code=65 name=0.0.65`，apiVersion target=26 compatible=26，Release |

签名（12:38:14–12:38:23）：launcher 侧车 `HapSignLauncher.java: OK`（rc=0）；`javac` rc=0；`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`；两份均 `Sign Hap success!` + `signApp errCode=SUCCESS_CODE`；verify-app `Digest verify result: true / SHA-256`、`verify-app success`；verify-profile rc=0；profile `cmp` 逐字节一致（phone / pc 均 `identical`）；`unzip -t` rc=0 无错误；11 份日志对 pwd-file 的匹配行数全为 0。

| 包 | profile | 大小 | sha256 |
|---|---|---|---|
| `netbird-0.0.65-phone-signed.hap` | ACL | **8,275,015 B** | `2bcd7f69446291425f9ccfe3a8e3ec9e86c1153a310111101d8f6f463c423dfc` |
| `netbird-0.0.65-pc-signed.hap` | MatebookFold | **8,275,021 B** | `3eb5cba350a1ef0b62ef3a2c331b95ee9403e8056cd654c7fb4fb204113fee6b` |

装机（12:38:36，**只 `install -r`**，未卸载/登出/改应用内设置；`aa start` 12:38:37）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **65 / 0.0.65**，installTime 1789309788737（保留），updateTime **1797741515210** |
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **65 / 0.0.65**，installTime 1791723572583（保留），updateTime **1797741516428** |

> **首轮产物已归档**：首轮构建（12:21 签名、12:22 装机）后手机复现死角（无状态文档时 `docStaleMs` 恒 0，停在 `kill-record-absent/skipped` 未重连）；补上沉默时长回退后重建、重签、重装，以下所有数字均取自第二轮。首轮签名包、装机与验证证据在 `artifacts/release-0.0.65/superseded-attempt1/`。

## 3. 真机验证

### V1 装后后台重连

| 端 | 事件（本地 12-20） |
|---|---|
| 手机（新 UI pid 41729） | 12:38:37.347（`04:38:37.347Z`）`ui_auto_reconnect count=1 keep=none reason=stale-unconfirmed result=requested trigger=background`；12:38:38.373 `reason=marker-open result=reconnected`；`:vpn` pid **41904**，`vpn-tun 100.108.142.138`，status `connected` / peer_count 19 |
| PC（新 UI pid 31303） | 12:38:37.389 `keep=none reason=marker-open result=requested trigger=background`；12:38:38.405 `result=reconnected`；`:vpn` pid **31573**，`100.108.114.25`，status `connected` / peer_count 19 |

终态（12:40 快照）：双端 `state=connected`、`peer_count=19`、`wg_ready=true`、`relay_state=ready`、`reconnects=0`、`signal_reconnects=0`；手机 `route_count=2`，PC `route_count=4`。

### V2 受控实验：后台 UI 自动重连（`evidence/experiment-hook/REPORT.md`）

12:44:21 调度 60 s 钩子并 Home 切后台（T0）；12:45:21.534 `vpn_diag test-exit firing pid=41904`（无 `onDestroy`/teardown，marker 仍为 open），12:45:21.847 系统 `APP_KILLED`（`KillProcess signal 137` pid 41904）；12:45:23.529 UI 后台 `ui_auto_reconnect count=1 keep=effective reason=marker-open result=requested trigger=background`；12:45:23.935 新 `:vpn` pid **48153** 首行；12:45:24.518 `connector: state -> connected`，12:45:24.573 `result=reconnected`。

| 口径 | 结果 |
|---|---|
| 受控退出 → 新扩展 connected | **2.98 s**（12:45:21.534 → 12:45:24.518） |
| 死亡事件 → requested / requested → reconnected | 1.68 s / 1.04 s |
| 平台拒绝 | 无 `platform-start-failed`、无本应用 `16000xxx`（Q2：后台启动未被拒） |
| UI 挂起 | 窗口内未挂起：`ui_status_read` 164 条、`mem_sample` 42 条（12:44:24.267–12:51:23.436，最大间隔 8.213 s），13 条 `ui_bg_task stage=refresh result=ok`，无 `ui_bg_task stage=suspend` / `UI_BG_TASK_SUSPEND` |
| 尾段真实 SwapFull 杀 | 12:49:51 系统杀 48153 → 12:49:54.212 新 pid **56224** `connected`（2.7 s） |

### V3 `keep=` token 与 suspend 观测

装后新会话两端均见 `keep=none`（日志中两端各 4 行 `ui_auto_reconnect` 带 `keep=`，全部 `keep=none`，其中含装前旧会话）；受控实验见 `keep=effective`；`UI_BG_TASK_SUSPEND|…|effective=` 在本轮窗口 **0 行**（如实：窗口内 UI 未挂起）。

### V4 `socket_supply_path_state` 新字段与重建动作真机未触发

新会话双端日志 `protect_epoch=0`、`rebuild_failed=0`、`escalate=0`、`socket_supply_path_state=0`、`protected-invalidated=0`、`escalate restart=0`、`shell-reprotect=0`；hilog `-x` 同样 0 行。文档本身仅走 NAPI，不写日志；以单测为证：`path_state_json_appends_the_b1_fields_after_the_old_ones`、`the_idle_path_state_document_is_the_shells_not_unusable_answer` 均 ok。注意 `socket-supply: result ... epoch=N` 是 `SocketSupply::generation`，不是 `protect_epoch`。

### V5 DNS `name=` 明细行

| 端 | 全文件 `dns:group-` / 带 `name=` | 0.0.65 新会话 |
|---|---|---|
| 手机 | 1124 / 930 | 2 行 `dns:group-summary`，`name=` 0 |
| PC | 3727 / 2529 | 4 行 `dns:group-summary`，`name=` 0 |

`name=` 行全部来自较早会话（含 0.0.64，证明明细行带域名）；0.0.65 新会话都是快速 first-win，按采样门不输出明细。

### V6 测试钩子休眠

装后双端 filesDir 均无 `netbird-diag-test-exit.request`，日志与 hilog 均无 `test-exit` 行；实验中的 firing 为显式 want 参数触发。

### V7 0.0.64 保留预算实证（补记）

PC 0.0.64 运行期当前 `netbird-vpn.log` 已超过旧 24 MiB 单段上限（25,165,824 B）而未轮转：装前（12:38）`evidence/pre/files-ls-pc.txt` 为 **30,911,090 B**，`.1/.2/.3` 仍是旧 24 MiB 段；装后（12:40）为 31,231,834 B。（11:48 的 26,460,648 B 采样未在 evidence 中查到，未查证。）

> **环境变更（PC 测试机，非本版代码）**：`hilog -G 16M -t app` 把 app 域 hilog 缓冲 512 KB→16 MB，跨重启持久（`persist.sys.hilog.buffersize.app=16777216`）；回退命令 `hilog -G 512K -t app`。证据 `artifacts/release-0.0.64/evidence/hilog-buffer-pc.txt`。

## 4. 已知限制与待办

- **手机 UI 挂起窗口平台无解**：长时任务进入 `suspend` 且退后台 → UI 被平台挂起，期间扩展被杀只能等用户打开应用（官方/社区调研结论）；本版不引入看门狗。
- **下一步降低 `:vpn` 进程内存**：`SwapFull` 是主要杀因（手机取证里 pid 65416 的 PSS `186316 kB`，约 186 MB；`artifacts/diag-20261220-phone/REPORT.md`）。
- **测试钩子须移除/加构建门**：`NetBirdDiagTestExit.ets` 与 `netbirdTestExitVpn` 仅测试用，公开发布前必须处理。
- **escalate 重连有前提**：仅当 connector 未连接时才重启数据面；已连接时只记 `rebuild_failed`，不打断隧道。
- **DNS 明细含真实域名**：按用户要求保留，hilog 隐私面扩大；`name=` 为 DNS 原样 presentation（带尾点），malformed 时为 `?`。
- **仓外采集工具已同步**：`/home/worker/n2h-kit/tools/collect-netbird-logs.sh` 已于 2026-12-20 改为按设备现有文件动态枚举（不再写死 `.1/.2/.3`）。
- **既有待办**：三个测试 flake 已修；PC 测试机 `hilog` app 缓冲已调大至 16 MB（见 V7 备注）；IPv6 开关仍为实验性、默认关；手机后台回收策略其余未验证项、underlay/ACL 等未做项沿用 0.0.64 发布记录第 4 节。

## 5. 回滚

`artifacts/release-0.0.64/sign-work/` 的 0.0.64 签名包：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.64-pc-signed.hap` | 8,275,962 B | `a6bee1a32153cdc01428424bbd38dab6ceb1ae03d532c1134a1ed268e4826190` |
| `netbird-0.0.64-phone-signed.hap` | 8,275,960 B | `d0695dd59548fd9df34adb122343ab06ec9091aa7aaffe2388edd9ae22699f9a` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并丢配置/登录态。本轮未改服务端配置与协议默认值。

## 6. 证据目录

`artifacts/release-0.0.65/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `evidence/build.log` | core 交叉编译（0.30 s 缓存命中、6 warnings）、hvigor、VERIFY OK、unsigned 大小/sha256、`N2H_BUILD_SHA256` |
| `evidence/cargo-test.log` | 63 个 test result 块、1431 passed / 0 failed / 5 ignored、`cargo-rc=0` |
| `evidence/selfcheck.log` | 59 个 `run-*.mts` 的 EXIT/末行与汇总（59/59） |
| `evidence/flake-fix.log` | 三个 flake 的修前基线、修法、修后 30/30 |
| `sign-work/` | 签名脚本、launcher 校验、javac、class sha、两份签名 HAP、`signed-sha256.txt`、`verify-phone/`、`verify-pc/`（verify-app / verify-profile / profile.json / `unzip -t` / 包内 `.so` sha）、口令匹配计数 0（11 份日志） |
| `evidence/pre/` | 双端装前 `bm dump`（0.0.64）、pid、`files-ls` |
| `evidence/install/install-r.log` | 双端 `install -r` 原文与 rc |
| `evidence/verify/aa-start.log` | 双端 `aa start` 原文 |
| `evidence/verify/log-analysis.txt` | 装后状态、重连事件、`keep=`、新字段、DNS 计数、钩子休眠等统计口径 |
| `evidence/verify/hilog-grep.txt` | 双端 hilog 对重连/路径状态/钩子关键字的 grep 结果 |
| `evidence/verify/phone/`、`evidence/verify/pc/` | 装后 `netbird-vpn.log` / `netbird-ui.log`（含旧会话） |
| `evidence/experiment-hook/` | 受控实验 `REPORT.md`、时间线、14 次采样、原始日志与命令记录 |
| `superseded-attempt1/` | 首轮（死角 4 复现）的签名包、装机与验证证据 |

另引用的证据（不在 `release-0.0.65/` 下）：`artifacts/diag-20261220-phone/REPORT.md`（手机 0.0.64 被杀与未自动恢复取证）；`artifacts/dual-diag-20261219/`（7h53m EPERM 与旧 DNS 残留）；`artifacts/release-0.0.64/evidence/hilog-buffer-pc.txt`（PC hilog 缓冲调整）。
