# 0.0.66 发布记录（2026-12-20）

## 0. 版本一句话

「顺手项」降内存/降抖动：Rust thin LTO + 运行时/线程栈收窄；ArkTS status 心跳 18 s、边沿唤醒 250 ms 合并、路由目录按 serial 去重、VPN 侧诊断采样 5 s。本版工作区改动无功能变化。（HEAD 另含 `61d2931` 的上游 v0.85.2 跟进合并，见第 1 节。）

## 1. 内容（改动清单）

`4ae4df8`（0.0.65 发布记录）→ `61d2931`（merge：上游 NetBird v0.85.2 跟进）→ `25a6eb2`（`chore(release): 0.0.66`）共 3 个提交（`aa8d300` Rust 顺手项、`606b849` ArkTS 顺手项、`25a6eb2` 版本），26 个已跟踪文件改动；随本次一并推送上游合并的 4 个功能提交与 merge。

**前置合并 `61d2931`（已提交，2026-12-20 13:24）**：合并 `feat/upstream-0.85-followup`——pin v0.84.0→v0.85.2（`6d258f6`，两份 proto 换 v0.85.2 逐字副本）；关闭态拒收入向 IPv6 明文并分账（`7707f8b`，对齐上游 #8454）；失败 DNS 上游降到组尾（`3eb000f`，对齐上游 #8813）；入库 `docs/upstream/2026-12-20-v0.85.2/` 差距分析（`67a8df3`）。本版构建与验证均基于该合并之上。

### 1.1 依据与范围（`artifacts/mem-analysis-20261220/`）

| 项 | 说明 |
|---|---|
| 实测 | 真实 PSS **约 41 MB**（`mem_detail pss_kb=41035`）；Rust 堆 **1.1–1.6 MB**（峰值 2.8 MB）；被杀时的 `ev_pss_kb=186316`（约 186 MB）是平台口径（约等于 RSS+Swap），不是 hidumper PSS（`MEASURE.md` / `CODE-ANALYSIS.md`） |
| 查杀 | 54 次查杀中 **52 次（96%）** 发生在长时任务 effective 期间（`KILL-VS-SUSPEND.md`） |
| ArkTS | 无泄漏、无只增容器（`ARKTS-CHURN.md`） |
| 结论 | 不做专项降内存，只做 `CODE-ANALYSIS.md` B1–B4 的顺手项；主要收益是 CPU / 唤醒 / 写盘与包体 |

### 1.2 Rust（`aa8d300`）

| 项 | 说明 |
|---|---|
| 构建 | `client/core/Cargo.toml:91-92` 加 `lto = "thin"`、`codegen-units = 1`，保留 `opt-level = 2` |
| tokio | `connector.rs:9789-9800`：2 worker / 512 KiB 栈 / blocking 池 8 |
| 线程栈 | `ice-pump`（`connector.rs:9415`）、`wg-pump`（`wg_device.rs:5431`）、`ice-mux-reader`（`ice_mux.rs:511`）、`dns-runtime`（`dns_runtime.rs:239`）各 1 MiB；日志线程 `phone-log-writer`（`phone_log.rs:716`）512 KiB |
| 未改 | 日志队列/行长、DNS/ICE/relay 上界、boringtun |

### 1.3 ArkTS（`606b849`）

| 项 | 说明 |
|---|---|
| status 发布 | `NetBirdStatusPolicy.ets:6,12`：读取门限 25 s、边沿合并 250 ms；心跳阈值 18 s（25 s − 5 s watcher − 2 s slack）；`NetBirdConnector.ets:28,1256` 读门限统一引用；`Index.ets` 注释同步 |
| 边沿合并 | `NetBirdVpnExtensionAbility.ets:7625-7650` single-pending 合并（一次 burst 只写一次，连接/断开边沿最多迟到 250 ms）；`:8496-8499` 销毁时清理挂起定时器 |
| 路由目录 | `:553,1276,9903-9925` 按 serial 去重 + 60 s 兜底；`route_catalog skipped-rewrite` 按 60 s 限频（INFO） |
| 诊断采样 | `NetBirdDiagnosticsCore.ets:211` `SAMPLE_INTERVAL_MS` 1000→**5000**（UI 仍 10 s；`mem_detail` 每 10 次采样，VPN 侧 10 s→**50 s**） |

### 1.4 selfcheck 更新（`aa8d300` / `606b849` / `25a6eb2`）

`run-status-freshness.mts` **40/0**（18 s 心跳/25 s 过期）、`run-diagnostics.mts` **306/0**、`run-route-vpe.mts` **62/0**（新增 C6 / E1–E6）、`run-reconnect-policy.mts`（18 s 读/25 s 过期）；其余 selfcheck 随版本/行为同步。

### 1.5 版本（`25a6eb2`）

抬版本到 `0.0.66`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 65→66、versionName 0.0.65→0.0.66）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.6 代码侧验证（工作区内容 = `25a6eb2`，权威日志 `artifacts/release-0.0.66/evidence/`）

| 门槛 | 结果 |
|---|---|
| `cargo test --offline --locked` | **63 个 test result 块、1454 passed / 0 failed / 5 ignored**，`cargo-rc=0` |
| selfcheck（59 个 `run-*.mts`） | **59/59 exit 0、0 failed**（`total=59 pass=59 fail=0`） |
| 依赖核对 | `Cargo.lock` / `oh-package.json5` 无改动；`Cargo.toml` 仅改构建配置（`lto` / `codegen-units`），无依赖改动 |

## 2. 构建 / 签名 / 装机

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工时 HEAD `61d2931`，工作区含本版改动（提交后 = `25a6eb2`）；构建与签名均基于该内容。
- core 交叉编译（`cargo build --release --target aarch64-unknown-linux-ohos --offline --locked`）exit 0，`Finished release profile in 2m 25s`（首次 LTO）；`netbird_core (lib) generated 7 warnings`。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=aa3f2f51883d553c4e27044c76482b5ca89e628467446fc70a72ef802ad2c236` |
| hvigor | `CompileArkTS` 22 s 972 ms，**BUILD SUCCESSFUL in 28 s 797 ms**（33 tasks：27 executed / 6 up-to-date） |
| unsigned HAP | **7,150,118 B** `91857dd0dabfa983427fad15b0d952c974de85b8f766ba3d4d7f1380440a05a3`（0.0.65 为 8,149,278 B） |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` **6,123,248 B** `d1d802896c7303055d5e32c2d869799983b70195712557ef70360f6bdd8548ae`（0.0.65 为 7,123,480 B，**−1,000,232 B / −14.0%**） |
| pack.info | `version code=66 name=0.0.66`，apiVersion target=26 compatible=26，Release |

签名（14:48:15–14:48:24）：launcher 侧车 `HapSignLauncher.java: OK`（rc=0）；`javac` rc=0；`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`；两份均 `Sign Hap success!` + `signApp errCode=SUCCESS_CODE`；verify-app `Digest verify result: true / SHA-256`、`verify-app success`；verify-profile rc=0；profile `cmp` 逐字节一致（phone / pc 均 `identical`）；`unzip -t` rc=0 无错误；11 份日志对 pwd-file 的匹配行数全为 0。

| 包 | profile | 大小 | sha256 |
|---|---|---|---|
| `netbird-0.0.66-phone-signed.hap` | ACL | **7,250,883 B** | `68a2c5edd9bcb3d5a957f226dea394826ae3a5e39a959b79f428cf1cedd1d959` |
| `netbird-0.0.66-pc-signed.hap` | MatebookFold | **7,250,880 B** | `5def571f3cf3f8bfbb012481d672d4fbd8bacdd074d30a1ec60d4fc62907408e` |

装机（14:49:36，**只 `install -r`**，未卸载/登出/改应用内设置；`aa start` 14:49:37）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **66 / 0.0.66**，installTime 1789309788737（保留），updateTime **1797749375357** |
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **66 / 0.0.66**，installTime 1791723572583（保留），updateTime **1797749376303** |

装前双端为 0.0.65（手机 app 41729 / :vpn 263，PC app 31303 / :vpn 31573）；装后 `aa start` 双端 `start ability successfully`，未点 UI、未触发测试钩子。

## 3. 真机验证

### V1 装后进程与连接

| 端 | 装后 UI pid | 装后 VPN pid | 终态 |
|---|---|---|---|
| 手机 | 8321 | 8439 | `connected` / `100.108.142.138` / peer_count 19 / route_count 2 |
| PC | 11008 | 11034 | `connected` / `100.108.114.25` / peer_count 19 / route_count 4 |

双端 `wg_ready=true`、`relay_state=ready`、`reconnects=0`、`signal_reconnects=0`、`last_error_class=none`；PC `vpn-tun` MTU 1280；旧 `.1`–`.3` 日志保留。观测窗口：`install -r` + `aa start` 后等待 120 s，无 UI 点按、无测试钩子。

### V2 内存 / 线程 / 采样 / 写盘（装前 0.0.65 长跑进程 vs 装后 0.0.66 新进程约 2 min）

> 口径：pre 是 0.0.65 的长跑进程，post 是 0.0.66 的新进程（约 2 min）；两者 uptime/形态不同，只作量级对照（`evidence/post/hidumper-compare.txt`、`evidence/verify/log-analysis.txt`）。

| 指标 | phone pre→post | pc pre→post |
|---|---|---|
| Pss Total kB | 38553→34576 | 64156→41872 |
| native heap | 16820→18784 | 16341→20100 |
| .so Pss | 5430→5678 | 5998→5757 |
| stack | 792→588 | 644→544 |
| ark ts heap | 10860→6377 | 30241→13385 |
| threads（`mem_sample`） | 35–37→31–35 | 49–50→27–29 |
| `mem_sample` 间隔 | ~1 s→~5 s | ~1 s→~5 s |
| 路由目录写盘 | 5 s tick→~60 s 兜底 | 同 |
| status 写盘 | 中位 4.6 s→~10–20 s | 4.4 s→~20 s |

如实说明：`.so` 文件小 **1,000,232 B（−14.0%）**，但 hidumper 的 `.so` PSS 未降（手机 5430→5678，PC 5998→5757）。status 写盘为 `vpn_status_publish` 中位间隔（pre）与 `status.json` mtime 间隔（post，手机 10/12/19/20/20 s，PC 20/20/20/20 s）；轮询时 `updated_at_ms` 最大年龄手机 16.5 s、PC 18.8 s（18 s 心跳落在 5 s tick 上 ≈20 s）。

### V3 `route_catalog skipped-rewrite` 与路由写盘

`route_catalog skipped-rewrite` 是 `hilog.info`，本设备 hilog 只留 W/E；vpn/ui 日志、`hilog -x`、实时流 90 s 均 **0 行**，**不可观测**。行为证据是 `netbird-routes.json` 的 mtime：

| 端 | routes mtime（epoch ms） | 表现 |
|---|---|---|
| 手机 | 1797749569 → 1797749629（60 s）；后 1797749930 | ~60 s 一次兜底重写 |
| PC | 1797749624 → 1797749684（60 s）→ 1797749744（60 s）；后 1797749924 | ~60 s 一次兜底重写 |

0.0.65 对照：status 与 routes 的 mtime 在一个 42–45 s 窗口内多次推进（5 s tick 重写）。边沿合并 250 ms 由 selfcheck E1–E6 覆盖；真机只看到 status 写盘间隔变长。

### V4 DNS `name=` 明细行

| 端 | 0.0.66 新会话 `dns:group-` / `name=` | 当前 vpn 日志（含旧会话）`name=` |
|---|---|---|
| 手机 | 0 / 0 | 3151 |
| PC | 5 / 0 | 3306 |

PC 新会话 5 行均为 `dns:group-summary` 且 `first_win=lookups`、`all_failed=0`；手机新会话无 DNS group 行。明细行因快速 first-win 按设计不输出；`name=` 行均来自较早会话。

### V5 测试钩子休眠

装后双端 filesDir 均无 `netbird-diag-test-exit.request`；0.0.66 新会话日志中 `test-exit` 为 0 行。手机当前 vpn 日志有 **1 条历史 firing 行**（pid 41904、2026-12-20T04:44:21Z，来自 0.0.65 受控实验），不是本轮触发。

## 4. 已知限制与待办

- **内存不做专项**：依据 `artifacts/mem-analysis-20261220/` 四份报告（真实 PSS 约 41 MB、Rust 堆 1.1–1.6 MB，186 MB 为平台口径）；`SwapFull` 查杀仍会发生，防线是 0.0.65 的 ~3 s 自愈。手机「长时任务 suspend + 退后台 → UI 挂起」窗口平台无解。
- **测试钩子须移除/加构建门**：`NetBirdDiagTestExit.ets` 与 `netbirdTestExitVpn` 仅测试用，公开发布前必须处理。
- **LTO 构建变慢**：core 构建从缓存命中变为 **~2.5 min**（仅 Rust 变更时）。
- **2 worker 吞吐未专项压测**：`tokio` 收窄到 2 worker 后未做吞吐基准；本轮功能与连接正常。
- **既有项沿用 0.0.65**：IPv6 开关仍为实验性、默认关；PC hilog 缓冲已调大至 16 MB；仓外采集工具已动态枚举；三个测试 flake 已修；其余后台回收/underlay/ACL 等见 0.0.65 发布记录第 4 节。

## 5. 回滚

`artifacts/release-0.0.65/sign-work/` 的 0.0.65 签名包：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.65-pc-signed.hap` | 8,275,021 B | `3eb5cba350a1ef0b62ef3a2c331b95ee9403e8056cd654c7fb4fb204113fee6b` |
| `netbird-0.0.65-phone-signed.hap` | 8,275,015 B | `2bcd7f69446291425f9ccfe3a8e3ec9e86c1153a310111101d8f6f463c423dfc` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并丢配置/登录态。本轮未改服务端配置与协议默认值。

## 6. 证据目录

`artifacts/release-0.0.66/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `evidence/build.log` | core 交叉编译（2 m 25 s、7 warnings）、hvigor、VERIFY OK、unsigned 大小/sha256、`N2H_BUILD_SHA256` |
| `evidence/cargo-test.log` | 63 个 test result 块、1454 passed / 0 failed / 5 ignored、`cargo-rc=0` |
| `evidence/selfcheck.log` | 59 个 `run-*.mts` 的 EXIT/末行与汇总（59/59） |
| `sign-work/` | 签名脚本、launcher 校验、javac、class sha、两份签名 HAP、`signed-sha256.txt`、`verify-phone/`、`verify-pc/`（verify-app / verify-profile / profile.json / `unzip -t` / 包内 `.so` sha）、口令匹配计数 0（11 份日志） |
| `evidence/pre/` | 双端装前 `bm dump`（0.0.65）、pid、`files-ls`、`mem-*`、`mem-samples-*`、files-mtime |
| `evidence/install/install-r.log` | 双端 `install -r` 原文与 rc |
| `evidence/post/` | 双端装后 `bm dump`（66 / 0.0.66、installTime/updateTime）、pid、`files-ls`（旧 `.1`–`.3` 保留）、`ifconfig`、status 摘要、`hidumper-compare.txt`、mem 采样与 files-mtime 采样 |
| `evidence/verify/aa-start.log` | 双端 `aa start` 原文 |
| `evidence/verify/log-analysis.txt` | 装后状态、内存/线程/采样/写盘、routes 与 status mtime、DNS 计数、钩子休眠等统计口径 |
| `evidence/verify/phone/`、`evidence/verify/pc/` | 装后 `netbird-vpn.log` / `netbird-ui.log`（含旧会话） |

另引用：`artifacts/mem-analysis-20261220/`（`MEASURE.md`、`CODE-ANALYSIS.md`、`KILL-VS-SUSPEND.md`、`ARKTS-CHURN.md`）；上游跟进文档 `docs/upstream/2026-12-20-v0.85.2/`。
