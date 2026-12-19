# 0.0.64 发布记录（2026-12-19）

## 0. 版本一句话

0.0.63 的两项诊断改进：日志保留预算拉长（VPN 原生日志 **64 MiB × 32 段 ≈ 2 GiB**、界面日志 **8 MiB × 16 段 = 128 MiB**，导出上限 65 MiB/文件、2180 MiB/次）；DNS 分组明细行新增 `name=<域名>|qtype=<类型>`，健康期 `all-failed` 簇从此能定位到域名，10 秒 `dns:group-summary` 汇总行保持无域名。版本 0.0.64。

## 1. 内容（改动清单）

`bca1b8f`（0.0.63 发布记录）→ `1113f3e`（`chore(release): 0.0.64`）共 3 个提交（`c9db63e` 日志预算、`bd24de3` DNS 域名、`1113f3e` 版本），共 16 个文件改动。

### 1.1 日志保留预算拉长（`c9db63e`）

| 项 | 说明 |
|---|---|
| 根因 | 0.0.63 的 VPN 日志 24 MiB × 4 = 96 MiB、界面日志 1 MiB × 4 = 4 MiB；双端复采时手机只留下约 13.4 h、PC 只留下约 49 h，7 天趋势被轮转截断（`artifacts/dual-diag-20261219/ANALYSIS.md` 第 6 节第 8 条） |
| Rust | `client/core/src/phone_log.rs`：`DEFAULT_MAX_BYTES` 24→**64 MiB**、`DEFAULT_SEGMENTS` 4→**32**（合计 2 GiB）、`MAX_MAX_BYTES` 64→128 MiB、`MAX_SEGMENTS` 8→64；`rotate()` 改为对任意段数成立的循环；PL 行格式、速率预算与 dropped 机制不变 |
| ArkTS | `NetBirdDiagnosticsCore.ets`：`UI_LOG_SEGMENTS=16`、`PER_FILE_MAX_BYTES=8 MiB`、`TOTAL_MAX_BYTES=128 MiB`，文件名列表由段数派生；`NetBirdLogExport.ets` 导出候选表按 UI 16 段 / VPN 32 段动态生成，导出上限 **65 MiB/文件、2180 MiB/次**；设置页文案同步（`pages/Index.ets`） |
| 依据 | 由 `artifacts/dual-diag-20261219/{pc,phone}/COVERAGE.md` 的文件字节与首末时间换算：PC vpn 4 份共 ≈82.4 MiB / 49.2 h ≈ **40 MiB/天**（单文件窗口峰值小时 ≈5.5 MiB/h，外推 ≈132 MiB/天）；手机 vpn ≈72.2 MiB / 13.4 h ≈ **129 MiB/天**（峰值小时 ≈6.6 MiB/h，外推 ≈159 MiB/天）。按平均速率 2 GiB 可留 PC ≈51 天、手机 ≈16 天；按峰值小时外推仍分别 ≈15.5 天 / ≈12.9 天，均 ≥7 天。设备剩余空间 2026-12-19 主会话 `df -h` 实测：手机 userdata 930G 已用 455G **可用 475G**、PC 1.8T 已用 632G **可用 1.2T**（命令输出在会话内，未单独落盘） |
| 测试 | `client/core/tests/phone_log.rs` 新增 8 段轮转用例并更新默认值断言（`max_bytes=64 MiB`、`segments=32`）；`client/entry/selfcheck/run-diagnostics.mts`、`run-log-export.mts` 同步 |

### 1.2 DNS 明细日志打印域名（`bd24de3`）

| 项 | 说明 |
|---|---|
| 根因 | PC 分析发现健康期反复出现 DNS `all-failed` 簇（每簇 24 次；12-19 15:50–22:39 共 360 次），0.0.63 的明细行不打印域名，无法定位（`artifacts/dual-diag-20261219/pc/REPORT.md` S3） |
| 修法 | `client/core/src/dns_runtime.rs` 的 `dns:group-start` / `dns:group-member` / `dns:group-verdict` 明细行新增 `name=<域名>\|qtype=<类型>`（取自 hickory 解析的查询问题段；malformed 时 `name=?\|qtype=?`）；10 秒 `dns:group-summary` 汇总行不变 |
| 覆盖 | 明细行仍只在慢 / 非 first-win / 非 ok 时输出；失败与慢查询组不受采样限制，`all-failed` / SERVFAIL / timeout 每个都能定位到域名 |
| 测试 | `group_detail_lines_carry_the_queried_name_and_the_summary_does_not`（汇总行不含 `name=`） |

### 1.3 版本（`1113f3e`）

抬版本到 `0.0.64`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 63→64、versionName 0.0.63→0.0.64）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.4 代码侧验证（工作区内容 = `1113f3e`，权威日志 `artifacts/release-0.0.64/evidence/`）

| 门槛 | 结果 |
|---|---|
| `cargo test --offline --locked` | **63 个 test result 块、1423 passed / 0 failed / 5 ignored**，`cargo-rc=0`；三个既有竞态 flake 未出现 |
| selfcheck（58 个 `run-*.mts`） | **58/58 exit 0、0 failed**（`total=58 pass=58 fail=0`） |
| 依赖核对 | 16 个变更文件中无 `Cargo.toml` / `Cargo.lock` / `oh-package.json5`，依赖清单无改动 |

## 2. 构建 / 签名 / 装机

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工时 HEAD `bca1b8f`，工作区含本版改动（上节 16 个文件，提交后 = `1113f3e`）；构建与签名均基于该内容。
- core 交叉编译（`cargo build --release --target aarch64-unknown-linux-ohos --offline --locked`）exit 0，`Finished release profile in 1m 20s`；`netbird_core (lib) generated 6 warnings`。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=c99b4451c80026693d8b28f953292993d581c477d724482d77f3467251c20ff1` |
| hvigor | `CompileArkTS` 26 s 207 ms，**BUILD SUCCESSFUL in 33 s 861 ms**（33 tasks：27 executed / 6 up-to-date） |
| unsigned HAP | **8,164,718 B** `81c1e9e18944a78313dc90998c901bceac7645590d57737f9e1561d77846b833` |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` 7,149,768 B **`785684a15b0ba2153d6a2d95d46cff5e57851c45e33556663d5ff95269d93699`**（0.0.63 为 `61e3f85325d45d002c824fb79d22aa76a2453e8447635f5a67a71ec7b4a1ae8c`，符合 Rust 有改动） |
| pack.info | `version code=64 name=0.0.64`，apiVersion target=26 compatible=26，Release |

签名（23:34:02–23:34:11）：launcher 侧车 `HapSignLauncher.java: OK`（rc=0）；`javac` rc=0；`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`；两份均 `Sign Hap success!` + `signApp errCode=SUCCESS_CODE`；verify-app `Digest verify result: true / SHA-256`、`verify-app success`；verify-profile rc=0；profile `cmp` 逐字节一致（phone / pc 均 `identical`）；`unzip -t` rc=0 无错误；11 份日志对 pwd-file 的匹配行数全为 0。

| 包 | profile | 大小 | sha256 |
|---|---|---|---|
| `netbird-0.0.64-phone-signed.hap` | ACL | **8,275,960 B** | `d0695dd59548fd9df34adb122343ab06ec9091aa7aaffe2388edd9ae22699f9a` |
| `netbird-0.0.64-pc-signed.hap` | MatebookFold | **8,275,962 B** | `a6bee1a32153cdc01428424bbd38dab6ceb1ae03d532c1134a1ed268e4826190` |

装机（23:34:44，**只 `install -r`**，未卸载/登出/改应用内设置；`aa start` 23:34:47）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **64 / 0.0.64**，installTime 1789309788737（保留），updateTime **1797694482898** |
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **64 / 0.0.64**，installTime 1791723572583（保留），updateTime **1797694484416** |

装前手机应用与 VPN 均未运行（pidof 为空）；PC 应用 pid 61156 / vpn pid 54615（0.0.63 运行中）。装后 `aa start` 双端 `start ability successfully`；手机由 `aa start` 冷启动后自动连接，PC 由 `install -r` 结束旧进程后经 `aa start` 自动重连（app 数据保留，无需点按）。

## 3. 真机验证

### V1 双端装后进程与连接

| 端 | 装后 UI pid | 装后 VPN pid | status |
|---|---|---|---|
| 手机 | 65126 | 65416 | `connected`，新会话 `sess=1797694540229-65416-0` |
| PC | 10107 | 10261 | `connected`，新会话 `sess=1797694489299-10261-0` |

### V2 终态 status（23:35 快照）

| 端 | state | peer_count | route_count | wg_ready | reconnects | 地址 |
|---|---|---|---|---|---|---|
| 手机 | `connected` | 19 | 2 | true | 0 | `100.108.142.138` / `alfadbphone.netcenter.local` |
| PC | `connected` | 19 | 4 | true | 0 | `100.108.114.25` / `matebookfold.netcenter.local` |

双端 `signal_reconnects=0`、`relay_state=ready`、`last_error_class=none`。PC `ifconfig vpn-tun`：`inet addr:100.108.114.25`、`UP POINTOPOINT RUNNING`、MTU 1280。

### V3 日志保留预算在设备日志中不可观测

`evidence/verify/log-analysis.txt` 口径：两端日志中 `grep -i 'segment'` 均为 **0 行**；`phone_log` 状态摘要只打印 `dropped/pending/failed`，`segment_bytes/segments` 仅存在于 native status JSON，不写入 vpn 日志。生效证据为：

| 证据 | 结果 |
|---|---|
| 包内 `.so` sha256 | 0.0.64 `785684a1…` ≠ 0.0.63 `61e3f853…` |
| 单测 | `default_budget_carries_a_default_cap_record`、`configure_validation_is_fail_closed`、`flush_and_shutdown_are_bounded_when_idle` 均 ok；断言 `stats.max_bytes=64 MiB`、`stats.segments=32`、合计 2 GiB |

### V4 装后 DNS `name=` 明细行未出现（窗口内全部为快速 first-win）

| 项 | 结果 |
|---|---|
| 装后新会话 `dns:group-*` 行 | PC **7** 行、手机 **3** 行，全部是 `dns:group-summary`；带 `name=` 的 **0** 行（全文件同样 0） |
| 汇总口径 | 双端 `all_failed=0`、`first_win=lookups`（如手机 11/26/6、PC 4/12/10），无慢/非 first-win 查询 |
| 原因 | 明细行只在慢 / 非 first-win / 非 ok 时输出（`client/core/src/dns_runtime.rs`）；本轮日志窗口内全部查询都快速 first-win，故按设计不输出明细 |
| 单测 | `group_detail_lines_carry_the_queried_name_and_the_summary_does_not` ok |

> 观测窗口（`wall_ms`）：PC 新会话 23:34:49.301 → 23:38:19.421（约 3 min 30 s），手机 23:35:40.233 → 23:38:19.562（约 2 min 39 s）。

### V5 旧日志段保留

`evidence/post/files-ls-{phone,pc}.txt` 显示双端仍保留装前 0.0.63 的 `netbird-vpn.log.1/.2/.3`（PC 的 `.3` 为 25,165,584 B，即旧 24 MiB 段）与 `netbird-ui.log.1/.2/.3`（约 1 MiB 段），当前 `.log` 由新进程追加；0.0.64 的新段数（VPN 32 / UI 16）会随文件增长逐步产生，本轮未等到新段轮转。

## 4. 已知限制与待办

- **仓外采集工具未同步**：`/home/worker/n2h-kit/tools/collect-netbird-logs.sh` 仍按 `.1/.2/.3` 枚举白名单日志，本版已改为 16/32 段，该脚本需改成动态枚举（本轮未改）。
- **完整导出会很大**：导出上限 2180 MiB，完整导出会生成大文件、耗时较长。
- **段数需三处同步**：UI 段数（`NetBirdDiagnosticsCore.ets` 的 `UI_LOG_SEGMENTS`）、导出侧段数（`NetBirdLogExport.ets` 的 `EXPORT_UI_SEGMENTS` / `EXPORT_VPN_SEGMENTS`）与 Rust 默认值分处三个文件，再调需同步三处。
- **速率预算未改**：仍为 8192 B/s + 64 行/s，突发仍会 dropped；复采两日 PC 日志统计总丢弃约 3,125 行（约 1.0%）、手机约 5,752 行（约 1.9%）（`artifacts/dual-diag-20261219/ANALYSIS.md` 第 8 节第 10 条）。
- **DNS 明细含真实域名**：按用户要求新增，hilog 隐私面扩大；`name=` 为 DNS 原样 presentation（带尾点），malformed 时为 `?`。
- **0.0.63 既有待办沿用**：IPv6 开关仍为实验性、默认关；PC `hilog` app 缓冲仅 512 KB；手机后台驻留/系统回收策略未做专项验证；三个既有测试竞态 flake（`signal_channel` 计数、`host_interop_n9` fd、route-request mtime）本轮 1423 passed 未出现。其余见 0.0.63 发布记录第 4 节。

## 5. 回滚

`artifacts/release-0.0.63/sign-work/` 的 0.0.63 签名包：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.63-pc-signed.hap` | 8,272,389 B | `793aef266df311ec9237ffcba722753dffe80e57c3339ab4b01fc73e1e622520` |
| `netbird-0.0.63-phone-signed.hap` | 8,272,383 B | `d4d6b23f988011e52ec9d6245df28c0aaf8d3f20f762650ce134395448be5dce` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并丢配置/登录态。本轮未改服务端配置与协议默认值。

## 6. 证据目录

`artifacts/release-0.0.64/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `evidence/build.log` | core 交叉编译（1m 20s、6 warnings）、hvigor、VERIFY OK、unsigned 大小/sha256、`N2H_BUILD_SHA256` |
| `evidence/cargo-test.log` | 63 个 test result 块、1423 passed / 0 failed / 5 ignored、`cargo-rc=0` |
| `evidence/selfcheck.log` | 58 个 `run-*.mts` 的 EXIT/末行与汇总（58/58） |
| `sign-work/` | 签名脚本、launcher 校验、javac、class sha、两份签名 HAP、`signed-sha256.txt`、`verify-phone/`、`verify-pc/`（verify-app / verify-profile / profile.json / `unzip -t` / 包内 `.so` sha）、口令匹配计数 0（11 份日志） |
| `evidence/pre/` | 双端装前 `bm dump`（0.0.63）、pid、`files-ls` |
| `evidence/install/install-r.log` | 双端 `install -r` 原文与 rc |
| `evidence/verify/aa-start.log` | 双端 `aa start` 原文 |
| `evidence/verify/phone/netbird-vpn.log`、`evidence/verify/pc/netbird-vpn.log` | 装后 vpn 日志（含装前旧会话） |
| `evidence/verify/log-analysis.txt` | 日志预算不可观测的判定、DNS `name=` 计数、对应单测行 |
| `evidence/post/` | 双端装后 `bm dump`（64 / 0.0.64、installTime/updateTime）、pid、`files-ls`（旧 `.1/.2/.3` 保留）、PC `ifconfig`、双端 status 摘要 |
