# 0.0.68 发布记录（2026-12-20）

## 0. 版本一句话

本地 DNS 解析器补上 **RFC 2308 负缓存**与**同键在途合并**。起因：网关已把阻断应答改为 NOERROR/无应答+SOA（`retest-2106` 复测背景），客户端 core 却既无应答缓存也不合并重复查询，飞猪 UT SDK 约 1–2 s 成对重发的查询全部被转发到上游；本版把 NODATA/NXDOMAIN 在本地缓存并把 100 ms 内的同键重复请求合并，命中/合并只记汇总、不改明细与证据行。版本 0.0.68。

## 1. 内容（改动清单）

`681f4c8`（0.0.67 发布记录）→ `cea5ad9`（`chore(release): 0.0.68`）共 2 个提交（`5a1bdc0` 负缓存 + 在途合并、`cea5ad9` 版本），6 个已跟踪文件改动（功能改动仅 `client/core/src/dns_runtime.rs` 与 `client/core/tests/dns_runtime.rs`，其余为版本文件与 selfcheck 版本钉）。

### 1.1 起因与依据（`artifacts/diag-20261220-dns/`）

| 项 | 说明 |
|---|---|
| 起因 | 网关已回 NOERROR/无应答+SOA（`retest-2106/REPORT.md`）；客户端 core 无应答缓存、不合并重复查询（`dns_resolver.rs:1`「No sockets, threads or cache」），飞猪 UT SDK 约 1–2 s 成对重发（`STORM.md`），重复查询全部转发到上游 |
| 基线 | `retest-2106/REPORT.md`：h-adashx 81 分钟 **2790** 次 group-start（峰 **218/min**）、fourier 592 次（峰 96/min）；21:00–21:07 全域名 lookups/min **20.2–76.1** |
| 代码排查 | core 无缓存层；否定应答未被当失败但也未缓存；A/AAAA 无差异；#8813 只把失败上游降级到组尾（`dns_upstream.rs`），不阻止重复查询继续转发。组内历史地址为 223.5.5.5 / 114.114.114.114（`REPORT.md` 强旁证，0.0.67 运行时未直读） |

> 网关侧 21:00–21:10 抓包的细项（h-adashx A 71 次/10 min、峰 34/min、突发 74–245/min、103 次应答均 NOERROR/ANSWER=0/SOA TTL 3600）来自集群仓库 `docs/network/README.md`「2026-12-20」条目（cluster 主仓 55c11d4，pcap 与解析脚本在 host 的 `artifacts/dns-storm-20261220/`、`scripts/host/dns-query-stats/`），不在本仓证据目录内，本仓未另行核对。

### 1.2 负缓存（RFC 2308）

| 项 | 说明 |
|---|---|
| 入口 | 本地请求先查缓存；命中即本地应答（重写 ID/question，SOA TTL 按剩余时间递减） |
| 入缓存 | 仅配置组 first-win 的 NOERROR/空 ANSWER（NODATA）与 NXDOMAIN |
| TTL | `min(SOA RR TTL, SOA MINIMUM)`，再 `min` **120 s**；无 SOA / TTL=0 不缓存 |
| 不入缓存 | SERVFAIL / REFUSED / 超时 / 物理回退 / 本地合成 |
| 容量 | 条数上限 **256**、过期清理 |
| 清空 | `update(snapshot)`（config_epoch）、`reset_tun`、物理网络 generation 变化、物理 DNS 列表变化 |

### 1.3 在途合并

| 项 | 说明 |
|---|---|
| 键 | qname + qtype + class + DO；UDP / TCP 分开 |
| 窗口 | 同键 **100 ms** 内的重复本地请求挂到首个在途请求，首答改写 ID 分发 |
| grace | 完成后 **100 ms** grace 覆盖首答后到达的重发 |
| 失败 | 首个失败向等待者传播 |
| 上限 | inflight / grace 各 **64** |

### 1.4 日志与统计

- `dns:group-summary` 尾部追加 `neg_cache_hit=<n>|coalesced=<n>`。
- 命中/合并不产生 `dns:group-*` 明细、不计入 `lookups` / `dedup`、不改 10 s 窗口。
- 单测：`negative_cache_hit_skips_upstream_and_clears_on_update_reset`、`coalesces_duplicate_queries_with_distinct_ids_and_grace_hit`、`coalesced_first_failure_is_propagated_to_all_waiters`。

### 1.5 版本（`cea5ad9`）

抬版本到 `0.0.68`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 67→68、versionName 0.0.67→0.0.68）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.6 代码侧验证（工作区内容 = `cea5ad9`，权威日志 `artifacts/release-0.0.68/evidence/`）

| 门槛 | 结果 |
|---|---|
| `cargo test --offline --locked` | 首次运行在 lib 测试块出现 2 个偶发失败（`n2_socket_trace::tests::fd_send_lines_report_zero_count_base_and_per_fd_totals`、`n2h_collector::tests::posctl_probes_five_emit_five_unique_probes_spaced_by_the_interval`；该块 989 passed / 2 failed，日志留档）；重跑全量 **63 个 test result 块、1485 passed / 0 failed / 5 ignored**，`cargo-rc=0` |
| selfcheck（59 个 `run-*.mts`） | **59/59 exit 0、0 failed**（`total=59 pass=59 fail=0`） |
| 依赖核对 | 6 个变更文件中无 `Cargo.toml` / `Cargo.lock` / `oh-package.json5` |

## 2. 构建 / 签名 / 装机

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工时 HEAD `681f4c8`，工作区含本版改动（提交后 = `cea5ad9`）；构建与签名均基于该内容。
- core 交叉编译（`cargo build --release --target aarch64-unknown-linux-ohos --offline --locked`）exit 0，`Finished release profile in 1m 59s`（LTO）；`netbird_core (lib) generated 9 warnings`。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=646cdb544059cd3e3efe7c7e8f69e63049ed5dd91253cd551599269128c7d9a8` |
| hvigor | `CompileArkTS` 11 s 934 ms，**BUILD SUCCESSFUL in 18 s 21 ms**（33 tasks：27 executed / 6 up-to-date） |
| unsigned HAP | **7,261,470 B** `a24cb3492199b3b9d5764d3bb2ca3f6d4a81df27203afc48c72cfacb4d73e31d` |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` **6,230,832 B** `aa80b9aa9cc184faa2ea6d2fc29e8d512c7064801d5a60a04a22d20a9dccccb2`（0.0.67 为 6,179,704 B） |
| pack.info | `version code=68 name=0.0.68`，apiVersion target=26 compatible=26，Release |

签名（21:51:30–21:51:39）：launcher 侧车 `HapSignLauncher.java: OK`（rc=0）；`javac` rc=0；`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`；两份均 `Sign Hap success!` + `signApp errCode=SUCCESS_CODE`；verify-app `Digest verify result: true / SHA-256`、`verify-app success`；verify-profile rc=0；profile `cmp` 逐字节一致（phone / pc 均 `identical`）；`unzip -t` rc=0 无错误；11 份日志对 pwd-file 的匹配行数全为 0。

| 包 | profile | 大小 | sha256 |
|---|---|---|---|
| `netbird-0.0.68-phone-signed.hap` | ACL | **7,377,080 B** | `77887ab75c86b15c3a06f0ed352ee7d8099b5c6309ecbb750df554fc8c043314` |
| `netbird-0.0.68-pc-signed.hap` | MatebookFold | **7,377,085 B** | `f3e9981a01a7e8cd6cab96b885a0a99fa99845d66b3f8fc2395f4aa79944bd5c` |

装机（21:51:59，**只 `install -r`**，未卸载/登出/改应用内设置；PC `aa start` 21:51:59 成功）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **68 / 0.0.68**，installTime 1789309788737（保留），updateTime **1797774718106** |
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **68 / 0.0.68**，installTime 1791723572583（保留），updateTime **1797774719072** |

装前双端为 0.0.67（手机 app 10734 / :vpn 10994，PC app 39034 / :vpn 39291）。手机首次 `aa start` 因锁屏返回 **10106102**（`evidence/verify/aa-start.log`）；21:52:04 授权亮屏、21:52:10 Home 后重试成功（`evidence/verify/phone-start-rescue.log`）。

## 3. 真机验证

### V1 装后进程与连接

| 端 | 装后 UI pid | 装后 VPN pid | 终态 |
|---|---|---|---|
| 手机 | 58086 | 58132 | `connected` / `100.108.142.138` / peer_count 19 / route_count 2 |
| PC | 4296 | 4443 | `connected` / `100.108.114.25` / peer_count 19 / route_count 4 |

双端 `wg_ready=true`、`relay_state=ready`、`reconnects=0`、`signal_reconnects=0`、`last_error_class=none`；两端 `vpn-tun` MTU 1280；旧 `.1`–`.3` 日志保留。

### V2 负缓存与在途合并（装后 12 分钟，21:52–22:04，飞猪 pid 52673 运行中）

窗口：phone 21:52:14.436–22:04:14.436、PC 21:52:00.913–22:04:00.913（`evidence/post/neg-cache-verify.md`）。

| 端 | `group-summary` 行数 | `neg_cache_hit=` 非零条数 / 最大值 | `coalesced=` 非零条数 / 最大值 |
|---|---:|---:|---:|
| phone | 17 | 11 / **7** | 1 / **4** |
| PC | 20 | 2 / **4** | 1 / **2** |

样例（去 PL 前缀）：

- `dns:group-summary|group=0|window_ms=11156|lookups=2|first_win=2|…|dedup=0|neg_cache_hit=7|coalesced=0`
- `dns:group-summary|group=0|window_ms=28137|lookups=17|first_win=17|…|dedup=0|neg_cache_hit=0|coalesced=4`

### V3 目标域名与证据行

| 域名 | phone group-start / verdict | PC group-start / verdict |
|---|---:|---:|
| `h-adashx.ut.taobao.com.` | 0 / 0 | 0 / 0 |
| `fourier.taobao.com.` | 0 / 0 | 0 / 0 |

- 全窗口 `dns:group-start`=0、`dns:group-verdict`=0、`dns:group-agg`=0；所有 summary 的 lookups 均为 `first_win`。
- 证据行：`connector: state -> connected` phone=1 / PC=1；`network map applied` phone=1 / PC=2；无失败块，故无 `name=` 三行可摘（并非被聚合吞掉）；12 分钟窗口及当前会话 `name=` 均 phone 0 / PC 0（当前文件全量 phone 17564 / PC 4068，均旧会话）。
- 钩子休眠：两端 files 目录无 `netbird-diag-test-exit.request`；当前会话 `test-exit`=0（vpn）。

## 4. 已知限制与待办

- **负缓存上限 120 s**：上游短暂无记录或权威新增记录最多被掩盖 2 分钟（设计取舍）。
- **两个新测试 flake**：`n2_socket_trace::tests::fd_send_lines_report_zero_count_base_and_per_fd_totals`、`n2h_collector::tests::posctl_probes_five_emit_five_unique_probes_spaced_by_the_interval`（首次全量各失败 1 次，重跑通过；列入待办）。
- **网关侧对照抓包待回填**：预期两域名 A ≤6 次/10 min，由集群项目执行，结果回填 `artifacts/diag-20261220-dns/STORM.md`（当前仍写待提供）。
- **既有项沿用**：测试钩子公开发布前移除/加构建门；PL 前缀未瘦身；手机「长时任务 suspend + 退后台 → UI 挂起」窗口平台无解；其余见 0.0.67 发布记录第 4 节。

## 5. 回滚

`artifacts/release-0.0.67/sign-work/` 的 0.0.67 签名包：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.67-pc-signed.hap` | 7,313,529 B | `c14acbadf2c49c5116fa44f917a6b4f85a3b25da44efdc2c4e833f3ce27255c8` |
| `netbird-0.0.67-phone-signed.hap` | 7,313,527 B | `0e5a6f66a279e31ba3c11a70b174096f086d0b74b0bba6f2f4030f3755856d65` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并丢配置/登录态。本轮未改服务端配置与协议默认值。

## 6. 证据目录

`artifacts/release-0.0.68/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `evidence/build.log` | core 交叉编译（1 m 59 s、9 warnings）、hvigor、VERIFY OK、unsigned 大小/sha256、`N2H_BUILD_SHA256` |
| `evidence/cargo-test.log` | 重跑：63 个 test result 块、1485 passed / 0 failed / 5 ignored、`cargo-rc=0` |
| `evidence/cargo-test-attempt1-failed.log` | 首次运行的 2 个偶发失败原文（两个测试名与 panic 位置；该块 989 passed / 2 failed） |
| `evidence/selfcheck.log` | 59 个 `run-*.mts` 的 EXIT/末行与汇总（59/59） |
| `sign-work/` | 签名脚本、launcher 校验、javac、class sha、两份签名 HAP、`signed-sha256.txt`、`verify-phone/`、`verify-pc/`（verify-app / verify-profile / profile.json / `unzip -t` / 包内 `.so` sha）、口令匹配计数 0（11 份日志） |
| `evidence/pre/` | 双端装前 `bm dump`（0.0.67）、pid、`files-ls`、status 摘要 |
| `evidence/install/install-r.log` | 双端 `install -r` 原文与 rc |
| `evidence/post/` | 双端装后 `bm dump`（68 / 0.0.68、installTime/updateTime）、pid、`files-ls`（旧 `.1`–`.3` 保留）、`ifconfig`、status 摘要、`neg-cache-verify.md`、`logs/` |
| `evidence/verify/aa-start.log`、`evidence/verify/phone-start-rescue.log` | 双端 `aa start` 原文；手机锁屏 10106102 与亮屏/Home 后重试成功 |
| `evidence/analysis/` | 12 分钟窗口裁剪与 `neg_cache_hit` / `coalesced` 统计（`window-meta.txt`、`windows/`、`negcache_stats.py`） |

另引用：`artifacts/diag-20261220-dns/REPORT.md`（SERVFAIL 调查与上游/网络侧根因）、`STORM.md`（飞猪 UT SDK 重试节奏与域名归因）、`retest-2106/REPORT.md`（网关改为 NOERROR/无应答+SOA 后复测与基线）、`retest-2000/SNAPSHOT.md`（旧 A→0.0.0.0 TTL=3600 缓存窗）。
