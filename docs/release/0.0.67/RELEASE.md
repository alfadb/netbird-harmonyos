# 0.0.67 发布记录（2026-12-20）

## 0. 版本一句话

日志削减：周期改汇总、逐次只留失败、证据行一行不少、行格式与前缀不变。起因：用户问「两台设备日志为什么这么大、是否采了不必要的日志」→ `artifacts/mem-analysis-20261220/LOG-VOLUME.md`。PL 前缀瘦身（改解析契约）本版不做。版本 0.0.67。

## 1. 内容（改动清单）

`5610a30`（0.0.66 发布记录）→ `babdc8f`（`chore(release): 0.0.67`）共 3 个提交（`e27ce25` core 日志削减、`9edc5c3` ArkTS 日志削减、`babdc8f` 版本），21 个已跟踪文件改动。

### 1.1 起因与依据（`artifacts/mem-analysis-20261220/LOG-VOLUME.md`）

| 项 | 说明 |
|---|---|
| 基数 | 活跃折算：PC 稳态 **55.3 MB/天**、手机稳态 **75.6 MB/天**、手机风暴 **118.1 MB/天**（`MB=10^6 B`） |
| 构成 | mem_sample **28%–33%**、逐次 ICE 诊断（N5c/N5d/N5e）约 **35%–47%**、PL 前缀 **38.4%–39.7%**；周期采样+心跳合计 **52.6%–61.3%** |
| 范围 | 本版削减周期/重复项；证据行（connected、network map applied、失败首块三行等）保留；PL 前缀瘦身需改解析契约，本版不做 |

### 1.2 Rust core（`e27ce25`）

| 项 | 说明 |
|---|---|
| 文件 | `connector.rs`、`hilog.rs`、`ice_session.rs`、`peer_conn.rs`、`protected_dns.rs`、`socket_supply.rs`、`dns_runtime.rs` |
| `N5c_ICE\|health` | 异常（状态/角色/direct↔relay/选中 pair 变化、非 nominal、零成功）才逐条；正常每 peer **300 s** 一行 `health-summary`（仅窗口内有变化或零成功时输出）。第一刀用 `checks_tx==checks_ok` 判 ok 几乎不成立（多候选只有一对通常态），第二刀改正为「无事实变化 + nominal + 非零成功」 |
| `N5d_ICE` | 成功 check 聚合为每 peer **60 s** `agg`（全零不出行；含 `check_timeout` / `rx_req_reject` 计数）；`check-timeout` 仅静默 ≥60 s 后首次或状态变化时逐条 |
| `N11_ICE\|failed` | 同 peer 同原因 **10 s** 窗口聚合计数；首次/原因变化逐条；跃迁行逐条 |
| signal 帧 | `connector: signal frame summary`、`N5c_ICE\|signal-rx-summary` **60 s**（全零不出行）；错误/拒绝/断流逐条 |
| protected-dns / socket-supply | 成功只出 **60 s** `summary`；失败/EPERM/reprotect/rebuild/escalate 逐条（失败仍带 `host=`） |
| `dns:group-*` | 同 `(name,qtype,verdict\|member_result)` **10 s** 窗口去重；首块三行逐条、结果变化逐条；窗口末 `dns:group-agg\|…\|count=<n>\|window_s=10`；`dns:group-summary` 尾部加 `dedup=<n>`；键表 ≤256 有界 |
| N5e / 其它 N5c | N5e pump/mux 10 s→**60 s**；其它重复成功明细仅变化 + **300 s** `detail-summary` |
| 测试支撑 | `hilog.rs` 加 `cfg(test)` 线程本地日志捕获（生产不带状态），用于单测断言逐行格式 |

### 1.3 ArkTS（`9edc5c3`）

| 项 | 说明 |
|---|---|
| 文件 | `Index.ets`、`NetBirdStatusPolicy.ets`、`NetBirdDiagnostics.ets`、`NetBirdDiagnosticsCore.ets`、`NetBirdVpnExtensionAbility.ets` |
| `ui_status_read` | 关键字段变化才写 + **30 s** 汇总（`unchanged=<n>`）；UI `mem_sample` **60 s** / `mem_detail` **600 s** |
| vpn 采样 | VPN 侧 `mem_sample` **30 s** / `mem_detail` **300 s**；`native_resource_sample` **120 s** |
| `VPN_NETWORK_EVENT` | 去掉 unchanged 心跳行 |
| `vpn_recovery_stage` | ok 阶段折叠成一次汇总（`stage=summary`），fail 逐条 |
| watcher 状态行 | `VPN_CONNECTOR_STATUS` / `VPN_UI_STATUS` 仅变化输出（去掉 60 s 心跳） |
| `vpn_status_publish` | 变化才写 + **30 s** 汇总（`unchanged=<n>`）；**18 s 心跳不变** |

### 1.4 selfcheck 更新（`e27ce25` / `9edc5c3`）

`run-status-freshness.mts` **51/0**、`run-diagnostics.mts` **307/0**、`run-phone-log.mts` **121/0**、`run-network-recovery.mts` **106/0**、`run-n2-stimulus.mts`（签名同步，**63/0**）；全量 59/59。

### 1.5 版本（`babdc8f`）

抬版本到 `0.0.67`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 66→67、versionName 0.0.66→0.0.67）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.6 代码侧验证（工作区内容 = `babdc8f`，权威日志 `artifacts/release-0.0.67/evidence/`）

| 门槛 | 结果 |
|---|---|
| `cargo test --offline --locked` | **63 个 test result 块、1474 passed / 0 failed / 5 ignored**，`cargo-rc=0` |
| selfcheck（59 个 `run-*.mts`） | **59/59 exit 0、0 failed**（`total=59 pass=59 fail=0`） |
| 依赖核对 | 21 个变更文件中无 `Cargo.toml` / `Cargo.lock` / `oh-package.json5` |

## 2. 构建 / 签名 / 装机

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工时 HEAD `5610a30`，工作区含本版改动（提交后 = `babdc8f`）；构建与签名均基于该内容。
- core 交叉编译（`cargo build --release --target aarch64-unknown-linux-ohos --offline --locked`）exit 0，`Finished release profile in 1m 55s`（LTO）；`netbird_core (lib) generated 8 warnings`。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=f311ac66be3c024eab655c73f25d5e764cdece6df66596e665489a9b1791a3d3` |
| hvigor | `CompileArkTS` UP-TO-DATE，**BUILD SUCCESSFUL in 4 s 330 ms**（33 tasks：19 executed / 14 up-to-date） |
| unsigned HAP | **7,210,342 B** `97409f60105f19df13f992447625d88deb15563c2a85a87aac90f9606963cd59` |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` **6,179,704 B** `d26bcf0315dc173bef306102bb987b54d53fd783bbaec98e3e976be4f6863a8a`（0.0.66 为 6,123,248 B） |
| pack.info | `version code=67 name=0.0.67`，apiVersion target=26 compatible=26，Release |

签名（17:06:31–17:06:40）：launcher 侧车 `HapSignLauncher.java: OK`（rc=0）；`javac` rc=0；`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`；两份均 `Sign Hap success!` + `signApp errCode=SUCCESS_CODE`；verify-app `Digest verify result: true / SHA-256`、`verify-app success`；verify-profile rc=0；profile `cmp` 逐字节一致（phone / pc 均 `identical`）；`unzip -t` rc=0 无错误；11 份日志对 pwd-file 的匹配行数全为 0。

| 包 | profile | 大小 | sha256 |
|---|---|---|---|
| `netbird-0.0.67-phone-signed.hap` | ACL | **7,313,527 B** | `0e5a6f66a279e31ba3c11a70b174096f086d0b74b0bba6f2f4030f3755856d65` |
| `netbird-0.0.67-pc-signed.hap` | MatebookFold | **7,313,529 B** | `c14acbadf2c49c5116fa44f917a6b4f85a3b25da44efdc2c4e833f3ce27255c8` |

装机（17:06:55，**只 `install -r`**，未卸载/登出/改应用内设置；`aa start` 17:06:55）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **67 / 0.0.67**，installTime 1789309788737（保留），updateTime **1797757613795** |
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **67 / 0.0.67**，installTime 1791723572583（保留），updateTime **1797757615094** |

> **同一版本号内三次构建装机**：attempt1（15:42 签名、15:43 装机）、attempt2（16:31 签名、16:31 装机）归档在 `artifacts/release-0.0.67/superseded-attempt1/`、`superseded-attempt2/`；以下所有数字取自最终轮。装前双端为 attempt2 的 0.0.67（手机 app 45555 / :vpn 45696，PC app 13488 / :vpn 13528）。手机在 attempt1 曾因锁屏导致 `aa start` 返回 **10106102** 启动失败，解锁/Home 后重试成功。

## 3. 真机验证

### V1 装后进程与连接

| 端 | 装后 UI pid | 装后 VPN pid | 终态 |
|---|---|---|---|
| 手机 | 10734 | 10994 | `connected` / `100.108.142.138` / peer_count 19 / route_count 2 |
| PC | 39034 | 39291 | `connected` / `100.108.114.25` / peer_count 19 / route_count 4 |

双端 `wg_ready=true`、`relay_state=ready`、`reconnects=0`、`signal_reconnects=0`、`last_error_class=none`；PC `vpn-tun` MTU 1280；旧 `.1`–`.3` 日志双双保留。

### V2 最终版日志速率（连接后前 8 分钟，`MB=10^6`）

窗口：phone 17:06:56.485–17:14:56.485、PC 17:06:56.642–17:14:56.642（`evidence/post/log-rate-final.md`）。

| 文件 | B/min | lines/min | MB/天 |
|---|---:|---:|---:|
| phone vpn | 24,898 | 115.1 | **35.9** |
| phone ui | 1,020 | 6.2 | **1.5** |
| pc vpn | 18,602 | 86.2 | **26.8** |
| pc ui | 832 | 4.5 | **1.2** |

- 去掉连接首分钟：**phone vpn 22.1、PC vpn 12.5 MB/天**。
- 剔除 `dns:group-*` 后：phone 28.6、PC 25.6 MB/天（窗口口径）。
- 与基线对照（LOG-VOLUME 口径）：PC 55 → 稳态 **≈12**、手机稳态 76 → **≈22**、手机风暴 118 → **≈36**（含 DNS 风暴）。
- 手机仍有外部应用 DNS 失败（`h-adashx.ut.taobao.com.` name= 124 次、`fourier.taobao.com.` 48 次；38 条 verdict 全为 `all-failed`），但重复失败已被 `dns:group-agg` / `dedup=` 聚合。

### V3 Top 类别、新行格式与证据行

| 端 | Top 8 类别（B/min） |
|---|---|
| phone | N5c_ICE 8137、dns:group-member 2062、N5d_ICE 1756、connector 1270、N2H_EVIDENCE 1069、N11_ICE 1065、dns:group-start 982、dns:group-verdict 925 |
| PC | N5c_ICE 7470、N5d_ICE 1669、connector 1609、event=vpn_status_publish 965、event=mem_sample 868、dns:group-summary 819、N11_ICE 746、N6_WG_DEVICE 636 |

新行格式抽查（均出现在 8 分钟窗口内）：

- `dns:group-agg|name=h-adashx.ut.taobao.com.|qtype=AAAA|verdict=all-failed|count=14|window_s=10`
- `dns:group-summary … all_failed=54|member_ok=2|member_timeout=0|member_servfail=108|member_cancelled=0|last_total_ms=12|stagger_ms=2500|deadline_ms=5000|dedup=200`
- `N5d_ICE|agg|peer=CJzDh5Br|window_ms=60000|check_tx=9|check_rx=4|check_rx_req=50|check_timeout=5|rx_req_reject=0`
- `N5c_ICE|health-summary|peer=ftUD3aGW|ok=29|window_s=300|…`
- `ui_status_read … unchanged=8 … window_s=30`

证据行保留性：新会话 `connector: state -> connected` phone=1 / PC=1；`network map applied` phone=1 / PC=1；手机失败首块三行（`dns:group-start` / `member` / `verdict`，带 `name=`）逐条；手机新会话 `dns:group-verdict`=42、带 `name=` 的 `dns:group-*` 行=190；PC 无失败组查询（0/0）。DNS `name=` 当前会话 phone 190 / PC 0（当前文件全量 phone 17351 / PC 3985）；钩子休眠（无 request 文件、新会话 `test-exit`=0）。

### V4 三轮迭代（如实）

| 轮次 | 结果 |
|---|---|
| attempt1（15:42 / 15:43） | UI 降 **75%–76%**；VPN 未达标（手机 −32%、PC +12%）。原因：health ok 判据过严（`checks_tx==checks_ok` 几乎不成立）、`check-timeout` 仍逐条 |
| attempt2（16:31 / 16:31） | PC 达标 **17.9 MB/天**（稳态 10.6）；手机 **132.9 MB/天**（稳态 133.3），因外部应用 DNS 失败风暴（`h-adashx.ut.taobao.com.` name= 4063、`fourier.taobao.com.` 959；1328 条 verdict 中 1323 条 `all-failed`）；剔除 `dns:group-*` 后 23.7 / 16.3 |
| 最终版（17:06 / 17:06） | 加 DNS **10 s** 去重；结果见 V2 |

## 4. 已知限制与待办

- **手机外部应用 DNS 风暴**：`h-adashx.ut.taobao.com.`、`fourier.taobao.com.` 高频查询且全部 SERVFAIL（上游返回 servfail；样本 `elapsed_ms=10` / verdict `total_ms=15`）；功能侧值得排查（上游拒绝还是 nameserver group 配置）。
- **PL 前缀瘦身未做**：改解析契约需单独决策并随格式版本发布（LOG-VOLUME §6）。
- **7 天预算暂不调整**：2 GiB 按最终约 12–36 MB/天已有大量余量。
- **既有项沿用**：测试钩子公开发布前移除/加构建门；手机「长时任务 suspend + 退后台 → UI 挂起」窗口平台无解；LTO 构建时间（本版 1 m 55 s）；其余见 0.0.66 发布记录第 4 节。

## 5. 回滚

`artifacts/release-0.0.66/sign-work/` 的 0.0.66 签名包：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.66-pc-signed.hap` | 7,250,880 B | `5def571f3cf3f8bfbb012481d672d4fbd8bacdd074d30a1ec60d4fc62907408e` |
| `netbird-0.0.66-phone-signed.hap` | 7,250,883 B | `68a2c5edd9bcb3d5a957f226dea394826ae3a5e39a959b79f428cf1cedd1d959` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并丢配置/登录态。本轮未改服务端配置与协议默认值。

## 6. 证据目录

`artifacts/release-0.0.67/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `evidence/build.log` | core 交叉编译（1 m 55 s、8 warnings）、hvigor、VERIFY OK、unsigned 大小/sha256、`N2H_BUILD_SHA256` |
| `evidence/cargo-test.log` | 63 个 test result 块、1474 passed / 0 failed / 5 ignored、`cargo-rc=0` |
| `evidence/selfcheck.log` | 59 个 `run-*.mts` 的 EXIT/末行与汇总（59/59） |
| `sign-work/` | 签名脚本、launcher 校验、javac、class sha、两份签名 HAP、`signed-sha256.txt`、`verify-phone/`、`verify-pc/`（verify-app / verify-profile / profile.json / `unzip -t` / 包内 `.so` sha）、口令匹配计数 0（11 份日志） |
| `evidence/pre/` | 双端装前 `bm dump`（attempt2 的 0.0.67）、pid、`files-ls`、status 摘要 |
| `evidence/install/install-r.log` | 双端 `install -r` 原文与 rc |
| `evidence/post/` | 双端装后 `bm dump`（67 / 0.0.67、installTime/updateTime）、pid、`files-ls`（旧 `.1`–`.3` 保留）、`ifconfig`、status 摘要、`log-rate-final.md`、`logs/` |
| `evidence/verify/aa-start.log` | 双端 `aa start` 原文 |
| `evidence/analysis/` | 8 分钟窗口裁剪与统计（`window-meta.txt`、`window-{phone,pc}.json/txt`、`final-rate-tables.md`、脚本） |
| `superseded-attempt1/`、`superseded-attempt2/` | 前两轮的 `sign-work/`、`evidence/`（含 `post/log-rate-compare.md`、analysis 窗口与 `phone-start-rescue.log`） |

另引用：`artifacts/mem-analysis-20261220/LOG-VOLUME.md`（日志体积构成与削减依据）；`artifacts/mem-analysis-20261220/` 其余四份内存报告（本版背景）。
