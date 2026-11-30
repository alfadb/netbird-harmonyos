# 0.0.61 发布记录（2026-11-30）

## 0. 版本一句话

0.0.60 遗留项收口：原子写在 `rename` 成功后不再 `unlink` 临时文件，消掉每 5 s 一条的 `file_api: Failed to unlink` 平台噪音（三处 store）；证书存储改按 challenge generation 重新枚举，换证/删目录无需重启会话；proof host 增加 IDN A-label（`idna` 1.1 转直接依赖）；新增对真实 Go v0.84.0 服务端 `--peer-auth-required` 的 peer-auth 互通夹具（5/5，未发现 wire 不兼容），并把注册失败路径改为读 trailers 取 gRPC 状态，使 required 场景报 `Auth{16}` 且可诊断。版本 0.0.61；本轮 core 有 Rust 改动，包内 `.so` 与 0.0.60 不同。

## 1. 内容（改动清单）

`21b8340`（0.0.60 发布后）→ `73cea73`（`chore(release): 0.0.61`）共 7 个提交（3 个改动提交 + 3 个 merge + 1 个版本提交）。按域归并如下（括号内为代表性提交）。

### 1.1 `file_api: Failed to unlink` 噪音修复

| 项 | 说明 | 提交 |
|---|---|---|
| 根因 | 5 s tick 的 `publishRouteCatalogForUi` → `writeRouteCatalog` → `writeAtomicText` 在 `rename` 成功后仍于 `finally` 清理临时路径（此时已不存在），平台 fs 层打 `prop_n_exporter.cpp:366 Failed to unlink with path ret -2`；0.0.59 起既有，双端实测每次 publish 后 4–13 ms 一条 | `cc2a11a` |
| 修法 | `NetBirdRouteStore` / `NetBirdRouteRequestStore` / `NetBirdKeepAliveStore` 三处同一 pattern：仅 `rename` 未成功时才 `unlink` 临时文件；失败路径仍照常清理 | `cc2a11a` |
| 自检 | `run-route-preferences` 116/0、`run-route-request` 62/0、`run-keep-alive` 202/0（红→绿，含「rename 失败仍清理」负控），相关 5 套回归全绿 | `cc2a11a` |
| 文档 | `docs/development-environment.md` 增一条：`build.sh` / `run-harmony-layout.mts` 要求 `DEVECO_SDK_HOME` 为**不含 `/sdk`** 的 `command-line-tools/current`（沿用 `env.sh` 的 `.../sdk` 会拼出 `.../sdk/sdk/`） | `cc2a11a` |

### 1.2 证书热轮换与 IDN host

| 项 | 说明 | 提交 |
|---|---|---|
| 证书存储 | `CertProofStore` 不再是「connector 启动时一次性打开、之后不碰磁盘」的快照：connector 的 S3 现在在**每次 challenge generation 变化**时重新 `open` 并枚举 `cert_store_dir`（目录内容不缓存；与上游 `store.go` 的 `fileStore.Candidates` 每次收集重新枚举一致，**不新增定时器**）。换证 / 删目录在下一次 generation 生效，**不再需要重启会话** | `770b780` |
| IDN A-label | `idna` 1.1 转为直接依赖（`Cargo.lock` 仅 +1 行）：非 ASCII host 先 `domain_to_ascii`（UTS46）再走共享规范形，对齐上游 `x/net/idna`；`HostNotAscii` 变体删除，IDNA 明确拒绝 → `HostInvalid` | `770b780` |
| 接线 | Signal 与 Relay 共用同一条 host 规范化；`docs/peer-auth.md` 限制段按新口径改写（服务端 `--peer-auth-hostnames` 须配成同一 A-label 或 IP 形式） | `770b780` |
| 测试 | 新增证书热轮换单测（A→B→空）；IDN 用例 `exämple` / `信号` / `сигнал` / `Bücher` 红→绿；定向 `peer_auth` 19、`signal` 42、`relay_client` 32、`connector` 144 全绿 | `770b780` |

### 1.3 真实 Go 互通夹具与 required 可诊断

| 项 | 说明 | 提交 |
|---|---|---|
| 夹具 | 新增 `client/core/tests/interop_go_peer_auth.rs`（782 行，`#[ignore]` + `NB_GO_INTEROP` 门控）：从 `refs/netbird` 构建**真实 Go v0.84.0** signal / relay 并带 `--peer-auth-required` 与本仓 core 对拨 | `0295e55` |
| 用例 | relay v2 正例 / 错 key / 无 proof + signal 正例 / 负例（legacy 客户端在 required 服务端被拒）共 5 条，**5/5 通过**，未发现 wire 不兼容 | `0295e55` |
| 缺陷与修法 | 真实 gRPC-go 的 `Unauthenticated(16)` **不在 initial headers**（先回头，状态只在 trailers，`x-wiretrustee-peer-registered` 因此缺失）。`register()` 现在只在「注册确认头缺失」这条失败路径上以 2 s 上界读流一次，映射为 `Auth{16}` 并打印 `server requires peer authentication` 诊断；确认头存在时**不读流**；读不到状态或超时则保持原有 `Parse`（可重试）逐字节不变 | `0295e55` |
| 测试 | `signal_channel` 新增「超时 → `Parse`」用例；`docs/peer-auth.md` 补 trailers 口径说明 | `0295e55` |

### 1.4 版本

`73cea73` 抬版本到 `0.0.61`：`client/AppScope/app.json5`、`client/build-profile.json5`（versionCode 60→61、versionName 0.0.60→0.0.61）与两处 selfcheck 版本钉（`run-keep-alive.mts` / `run-tray.mts`）。

### 1.5 代码侧验证（main HEAD `73cea73`，权威日志 `artifacts/diag-20261130-pc/main-followups-verify.log`）

| 门槛 | 结果 |
|---|---|
| `cargo test`（全量，63 个测试二进制） | **1326 passed / 0 failed**；interop 夹具 5 条默认 `ignored`，由下方单独跑 |
| 真实 Go interop（`NB_GO_INTEROP`） | **5 passed / 0 failed**（0.30 s） |
| selfcheck 汇总 | **pass=56 fail=0 failed=[]** |
| hvigor | `CompileArkTS` 20 s 596 ms，**BUILD SUCCESSFUL in 26 s 664 ms** |

## 2. 构建 / 签名 / 装机

本轮只做一轮（第四轮），流程与 0.0.60 相同：

```bash
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- 开工前 `git status` 干净，HEAD `73cea73`；构建后仍 0 行改动、HEAD 不变（`build/git-after-build.txt`）。
- 主仓 `client/core/target` 直接可用（无需软链）；交叉编译 `cargo build --release --target aarch64-unknown-linux-ohos --offline --locked` exit 0，**真实重编** `Finished release profile … in 42.81s`（0.0.60 那轮是 0.27 s 缓存命中，本轮 core 有 Rust 改动）。
- 编译告警 `netbird_core (lib) generated 6 warnings`（`send_error` / `stun_uris` dead store、`drop(&mut)` no-op 等，与前三轮同类）。

| 项 | 值 |
|---|---|
| 自识别 | `N2H_BUILD_SHA256=b842ce495e455084c9ad7a22353716ac378558365efabf80b8eec7ce4cea62ef`（0.0.60 为 `60987a6a…`） |
| hvigor | `BUILD SUCCESSFUL in 16 s 17 ms`（33 tasks：27 executed / 6 up-to-date） |
| unsigned HAP | **7,757,350 B** `f9a8f7f62e7510d8c0481c2d245403bd53a7f0319d14228ac3958fe69e429490`（0.0.60 为 7,758,286 B，**−936 B**） |
| core 产物（未 strip） | `libnetbird_core.so` `8fde365e379a92fff5296fedd7466b38874c0fea04775efc1877256e9d254ee8` |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` **`748a4bce0d922e2a632472142fde5979525b38ee4179182b0ffbc725318cb311`**（hvigor `DoNativeStrip` 后成员；`build.sh` 内与 `llvm-strip` 产物一致 `VERIFY OK`）。**与 0.0.60 的 `35fbf82d…` 不同**，符合本轮 Rust 改动 |
| 包内 `.so` 形态 | `ELF 64-bit LSB shared object, ARM aarch64, dynamically linked, stripped` |
| pack.info | `version code=61 name=0.0.61`，bundleName `cn.alfadb.netbird`，apiVersion target=26 compatible=26，Release，deviceType `phone`+`2in1` |

签名（21:53:14–21:53:16）：先校验后现编译，`HapSignLauncher.java.sha256` → `OK`，`javac -proc:none` rc=0，`HapSignLauncher.class` sha256 `da9ba7708dfd64a92e42381da6eff31c4dd888b0596d68ba149b29d3179b6c3b`（与 0.0.59 / 前三轮一致）。工具 `hap-sign-tool.jar`，参数固定 `KEY_ALIAS=netbird-harmonyos`、`COMPATIBLE_VERSION=26`。

| 包 | profile | 大小 | sha256 | rc |
|---|---|---|---|---|
| `netbird-0.0.61-pc-signed-r4.hap` | MatebookFold | **7,876,470 B** | `f127d36ae72a474d9eb0d20516f1e0ac3941b09ca1c4ca664514913d2306e7eb` | 0（`signApp errCode=SUCCESS_CODE` + `Sign Hap success!`） |
| `netbird-0.0.61-phone-signed-r4.hap` | ACL | **7,876,467 B** | `47a53d5fd0ad87905d8e1f79f7d69067074e42e2eb18e9f7310acb5ce0e943a6` | 0（同上） |

签名包内 `libs/arm64-v8a/libnetbird_core.so` 仍为 `748a4bce…`（与 unsigned 一致）。两个包校验：`unzip -t` rc=0 `No errors detected`；`verify-app`（带 `-outCertChain`/`-outProfile`）rc=0、`Digest verify result: true / SHA-256`、`verify-app success`；`verify-profile` rc=0、`verifiedPassed: true` / `message: OK`；type/bundle/apl = `debug` / `cn.alfadb.netbird` / `normal`；UDID PC `88E252CC…611E`、手机 `C863D22E…D833` 各自命中；内嵌 profile 与源 p7b `cmp` 逐字节一致。

装机（21:54:02 / 21:54:04，**只 `install -r`**，未卸载、未登出、未改服务端或应用内设置）：

| 设备 | 结果 | 装后 `bm dump` |
|---|---|---|
| PC `192.168.50.183:43833` | `install bundle successfully.` rc=0 | **61 / 0.0.61**，installTime 1791723572583（保留），updateTime 1796046844688 |
| 手机 `192.168.50.199:37193` | `install bundle successfully.` rc=0 | **61 / 0.0.61**，installTime 1789309788737（保留），updateTime 1796046847225 |

装后双端 `ps` 均无 `cn.alfadb.netbird` 进程（`install -r` 结束旧进程，符合预期）；连接未走重新登录（点「连接」按钮即 `connected`），双端 `installTime` 保留、全程未卸载未登出。

## 3. 真机验证

### V1 连接 —— ✅ 双端 `connected`，19 peers / 12 在线

| 端 | 结果 |
|---|---|
| PC（ui pid 18772 / vpn pid **19290**） | 22:03:17 `aa start` 成功，窗口 `netbird0` WinId 94、在 **display 0**、Focus（本轮**未复现** 0.0.60 的「需人工叫出窗口」）；22:04:23 `uitest uiInput click 448 365`；**22:04:24.749 `state -> connected`**；signal `22:04:24.977`；relay carrier lane attached `22:04:25.477`；`network map applied serial=1217 peers=19 routes=4` |
| 手机（ui pid 60788 / vpn pid **61585**） | 22:08:28 `aa start` 成功，窗口 WinId 2640 Focus；22:08:53 `uitest uiInput click 658 584`；`login ok` 22:08:58.104 → **22:08:58.418 `state -> connected`**；`network map applied serial=1218 peers=19 routes=2`；`dns config applied … zones=1 records=20 groups=1`；`N7_WG_FEED` 的 device-up / data-plane-started / mtu=1280；首条 `peers_online=12` 22:09:13.159 |

终态（`netbird-status.json`）：

| 项 | PC | 手机 |
|---|---|---|
| state / peer_count | **connected** / **19** | **connected** / **19** |
| online（status 快照）/ wg_sessions | **12** / 12 | **12** / 12 |
| signal_registered / relay_state | **true** / **ready**（`rels://home.alfadb.cn:28443`） | 同 |
| reconnects / signal_reconnects / relay.reconnects | 15 / 1 / 5（见 V4） | **0 / 0 / 0** |
| address / fqdn | `100.108.114.25` / `matebookfold.netcenter.local` | `100.108.142.138` / `alfadbphone.netcenter.local` |
| mtu / iface / status_revision / pid | 1280 / `iface_present=true` / 446 / 19290 | 1280 / 164 / 61585 |

UI：「已连接」、「断开」按钮；手机显示 `NetBird IP 100.108.142.138`、`alfadbphone.netcenter.local`、**12/19 已连接**。

### V2 `peer_auth` 诊断叶子 —— ✅ 未回退（双端 `false|false|false|v1`）

PC（pid 19290）本会话 4 条 `native_resource_sample`，间隔 60.035 / 60.126 / 60.093 s，值恒为：

```
peer_auth_bound_token=false peer_auth_enabled=false peer_auth_has_key=false peer_auth_relay_protocol=v1 seq=3 stage=peer_auth
```

手机（pid 61585）22:09:04 首条同口径 `false|false|false|v1`。即开关仍默认关、relay 仍 legacy v1，与 0.0.60 第二/三轮一致。

### V3 `file_api: Failed to unlink` 噪音 —— ✅ 实时窗口 **0 条**（本轮重点）

**口径要点**：`hdc shell hilog` 流式输出会先回放持久化历史缓冲（本机首行是 11-15 的 init 日志），必须按**采集时间窗**统计，不能数整份文件。

| 端 | 统计 |
|---|---|
| 手机（22:09:06–22:11:11 采集，267,269 行） | 实时窗口（ts ≥ 22:09:00，7,548 行）**0 条**；全文件 611 条**全是历史**——21:03–21:54 约 12 条/分钟（每 5 s 一条），其中 **597 条来自旧 0.0.60 进程 pid 2207**，其余 14 条来自非 netbird 进程；旧进程噪音在 21:54（install 时刻）后归零；新 vpn 进程 pid 61585 的 `file_api` 错误 0、`unlink` 0 |
| PC（22:04:38–22:06:43 采集，100,775 行） | 实时窗口（93,135 行）**0 条**；全文件 12 条 `Failed to unlink` **全部来自 `nearlink_service`**，与 netbird 无关 |

噪音消失**不是靠停止写文件换来的**：同一连接态窗口内 `netbird-routes.json` / `netbird-status.json` 持续正常重写（PC routes 22:04→22:07→22:11，status `updated_at_ms` 两次读取推进 15.089 s：1796047920534→1796047935623；手机 status 大小 13648→14593→14589）。

### V4 稳定性与 PC 单次网络抖动 —— ✅ 抖动自愈，之后约 13 分钟无复现

- 手机：22:08:57.773–22:19:59 全窗口 `panicked` / `recovery_abort` / `vpn_dataplane_stale` / `vpn_dataplane_restart` / `peer-auth rejected` / `write_timeout` / `relay_dead` / `signal stream broken` **全 0**，`reconnects=0`、`signal_reconnects=0`。
- PC（pid 19290）22:06:22–22:06:59 一次本机网络抖动，随后自愈：

| 时刻 | 事件 |
|---|---|
| 22:06:22.151 | `connector: signal stream broken (backoff, will re-register)` |
| 22:06:33.306 | `vpn_net_switch mode=redial net=100 trigger=netCapabilitiesChange` |
| 22:06:40.358 | `vpn_network_recovery_abort detail=…stage=signal-resolve`（本会话唯一一次 abort） |
| 22:06:46.736 | `vpn_recovery_stage result=ok stage=mgmt-address`（该次恢复 14 条 stage 全 `ok`，0 失败） |
| 22:06:48.333 | 恢复 **`state -> connected`** |
| 22:06:56.818 / 22:06:59.164 | `vpn_net_switch mode=network-lost net=0 trigger=netLost` → `mode=redial net=100 trigger=netCapabilitiesChange` |
| 22:09:15.453 | `peers_online` 回到 **12**，此后至 22:19:59 恒 12（166 个样本，<12 的样本全部早于 22:09:15） |

- PC 计数：`panicked=0`、`peer-auth rejected=0`、`write_timeout=0`、`relay_dead=0`、`vpn_dataplane_restart=0`、`recovery_abort=1`、本 pid `signal stream broken` **1 条**（`counters.txt` 的 11 条里有 10 条属旧 pid 36631）；`vpn_dataplane_stale` 本 pid 0（`counters.txt` 的 3 条全属旧 pid 36631）。
- 计数器此后未再增长：`reconnects=15` / `signal_reconnects=1` / `relay.reconnects=5` 从 22:07 快照到 22:19:59 未变 ⇒ 抖动为**单次已收口事件**；同一时刻 PC 的 `hdc` 也短暂 `Offline` 一次，触发面是本机网络（`netLost net=0`）。**不据此判定回归**，如实留档。

### V5 手机熄屏 / 唤醒 —— ✅ 无异常，但真实挂起未覆盖

| 项 | 值 |
|---|---|
| 熄屏 → 亮屏 | 22:13:54.793（`SCREEN_OFF`）→ 22:19:15.570（`SCREEN_ON`）= **320.777 s（5 m 20.8 s）**；UI `onBackground` → `onForeground` 320.769 s |
| 进程是否冻结 | **未冻结**：pid 不变（ui 60788 / vpn 61585）；窗口内 869 行应用日志（`mem_sample` 318 条，**最大行间隔 1.223 s**）、`vpn_status_publish` 65 条（≈5 s 节拍）、`native_resource_sample` 6×3 条（60 s 准点）；11 分钟内 `wall_ms − mono_ms` 漂移仅 **171 ms**；UI 侧 `ui_status_read` 66 条、最大间隔 5.454 s，`ui_bg_task … result=ok stage=refresh` 每 ~31 s 连续 12 条 |
| 唤醒 → connected / 满会话 | **0 s / 0 s**：全程未断开，`peers_online` 恒 12、`wg_sessions=12`、`signal_registered=true`、`relay=ready`，`reconnects` / `signal_reconnects` 保持 0 |
| 恢复链路 | **不存在**：`host-resumed` 0、`gap_ms=` 0、`vpn_dataplane_stale` 0、`vpn_dataplane_restart` 0、`vpn_recovery_stage` 0、`vpn_net_switch` / `vpn_net_recovered` 0、`recovery_abort` 0、`N5c_ICE` 会话行 0 条、`state -> connected` 仅启动那条（22:08:58.418） |
| 僵尸态 | 无：`status_revision` 最后一次变化 22:12:31.120 → **164**，此后至 22:19:55 恒 164；状态四项（signal / peers / wg / relay）同时成立且节拍持续 |

按设计：`NetBirdVpnExtensionAbility.ets:2280` 只在 5 s watcher tick 的墙钟间隔 **> 15000 ms**（`NetBirdDataPlanePolicy.ets:72 DATA_PLANE_RESUME_GAP_MS`）时才重启 stale 时钟并调 `connector_host_resumed`；本轮最大间隔 1.223 s，故 `host-resumed` 不出现属**正确行为**。

## 4. 已知限制与待办

### 4.1 0.0.60 待办收口情况

| 0.0.60 待办 | 0.0.61 状态 |
|---|---|
| `file_api: Failed to unlink` 噪音 | **已收口**：`cc2a11a`；0.0.61 真机实时窗口双端 0 条（V3） |
| 证书轮换需重启会话 | **已收口**：`770b780` 按 generation 重新枚举，换证/删目录下一 generation 生效 |
| 真 Go 互通待核 | **已收口**：`0295e55` 对真实 Go v0.84.0 `--peer-auth-required` 对拨 5/5，未发现 wire 不兼容；并修出 required 场景可诊断（`Auth{16}`） |
| 手机未测休眠唤醒 | **部分覆盖**：熄屏 320.8 s + 唤醒全链路已测（V5），但真实挂起/doze 未覆盖（见 4.2） |
| D7「切网引擎反应」（上游 #8288） | **决定不做**：0.0.60 第二轮数据显示满会话 17.5 s 中客户端侧只占 ~2.4 s，剩余是对端上线节奏；继续改客户端对总时延收益不足 |
| PC 需人工叫出窗口 | 本轮未复现（`aa start` 直接建出窗口，display 0）；属环境状态，保留为待观察 |
| peer-auth / 证书姿态开关默认关 | 仍默认关；打开前须按 `docs/peer-auth.md` / `docs/upstream/2026-11-30-v0.84.0/spec-cert-posture.md` 评估服务端前置与回退 |

### 4.2 剩余待办

- **真实 doze / 挂起后的 stale 恢复未覆盖（待核）**：本轮熄屏期间 VPN 扩展进程未被冻结（最大 tick 间隔 1.223 s，远小于 15 s 阈值），因此不能据此判定 0.0.61 在真实挂起（>15 s tick 缺口）后的 stale 判定与 `host-resumed` 恢复动作是否正常。要覆盖需制造进程挂起（更久/更深休眠）。
- **IPv6 exit 独立项目**：`::/0` 与 `-v6` 配对仍无输入——`network_map.rs` 的 `ManagedRoute::from_proto` 用 `parse_masked_prefix_v4` 显式拒绝含 `:` 的地址并跳过，`route_selector` 的 `-v6` 配对在本仓没有输入。要做须先在 E3 增量子项补「IPv6 前缀解码 + 双栈 route family + 平台 `::/0` 默认路由证据」（`docs/upstream/2026-11-30-v0.84.0/spec-exit-wiring.md:180` §6、`docs/route-selection.md:41`）。与本次接线解耦，不在本版范围。
- **PC 22:06 抖动如实留档**：单次本机网络事件（`netLost net=0` → redial），37 s 内走完（22:06:22 `signal stream broken` → 22:06:48 恢复 `connected` → 22:06:59 最后一条 redial），此后约 13 分钟（至 22:19:59）计数不再增长；触发面是宿主网络而非客户端逻辑，未定位到根因，留作后续观察项。
- **IDN 依赖两端一致**：proof host 现按 punycode A-label 处理，服务端 `--peer-auth-hostnames` 必须配成同一 A-label（如 `exämple.com` → `xn--exmple-cua.com`）或 IP 形式，否则逐字比较不通过；IDNA 明确拒绝的码点仍是 parse 类失败、链路不启动（不退化成 legacy 注册）。
- **互通夹具的覆盖面**：5/5 是对真实 Go **服务端**（signal / relay，`refs/netbird` 构建）的对拨，未覆盖「真实 Go 客户端 ↔ 真实服务端 + 本仓客户端同场」的多方场景；peer-auth 开关默认关，legacy 图不受影响。
- **首次启动被锁屏挡住（环境事实，非缺陷）**：21:54 装机后双端 `aa start` 报 `10106102 The device screen is locked…`（PC 21:51 刚重启、需输密码；手机息屏）。按红线未自行发 Power 键/按 Home，由人工于 22:03 / 22:07 解锁后正常。自动化装机后启动须先满足「已解锁」前提。
- **两处观测口径**：① `hdc shell hilog` 流式输出含历史缓冲，统计必须按时间窗过滤（否则会把旧 0.0.60 进程的噪音算到本轮）；② `counters.txt` 按整份日志 grep 会带入旧 pid（PC 的 `signal stream broken` 11 条中 10 条、`vpn_dataplane_stale` 3 条全部属旧 pid 36631），本记录已按 pid 复算。

## 5. 回滚

`artifacts/diag-20261130-pc/round3/signed/` 的 0.0.60 第三轮包：

| 包 | 大小 | sha256 |
|---|---|---|
| `netbird-0.0.60-pc-signed-r3.hap` | 7,867,336 B | `957a757dd8402b81ac3b265ffa24008e942f567403e4c4a280fdeae1774a144c` |
| `netbird-0.0.60-phone-signed-r3.hap` | 7,867,335 B | `403417bdf52bc3131830c52fa68a182140959c790d980a72b8dc1b9ce90561cf` |

`install -r` 覆盖即可；降级通常被拒绝，需卸载重装并会丢配置/登录态（与 0.0.58 / 0.0.59 / 0.0.60 发布记录同口径）。回滚不需要改服务端：本轮未改任何服务端配置与协议默认值（peer-auth / 证书姿态开关仍默认关）。

## 6. 证据目录

`artifacts/diag-20261130-pc/`（`/artifacts/` 已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `main-followups-verify.log` | main HEAD `73cea73` 权威验证：cargo 63 个二进制 1326/0、Go interop 5/5、selfcheck 56/56、hvigor BUILD SUCCESSFUL |
| `round4-061/EVIDENCE.md` | 本轮构建/签名/装机/冒烟/噪音验证的完整证据与时间线 |
| `round4-061/build/` | `build-round4.log`、`git-after-build.txt`、`key-lines.txt`、`so-sha256.txt` |
| `round4-061/signed/` | PC / 手机两份签名 HAP |
| `round4-061/sign-work/` | javac / sign 日志、class sha256、`install-r4.log`、verify-app / verify-profile / `unzip -t`、profile 比对 |
| `round4-061/verify/pre/` | 双端装前 `bm dump`、`ps-pre`、设备身份 |
| `round4-061/verify/pc/`、`verify/phone/` | 连接时间线、`peer-auth-r4.txt`、`hilog-2min.txt`（噪音统计原始行）、`doc-mtime-*`、终态 status |
| `round4-061/verify/counters.txt`、`verify/pc/anomaly-lines.txt` | 异常计数与 PC 抖动原始行 |
| `round4-061/verify/uitest/` | `aa-start.log`、锁屏状态与布局 dump（`device-state.txt`、`lock-evidence.txt`） |
| `round4-061/sleepwake/RESULT.md` | 手机熄屏 320.8 s / 唤醒只读取证与量化（含 PC 22:04–22:19 复核） |
| `round4-061/sleepwake/{pc,phone}/` | 双端 `netbird-vpn.log` / `netbird-ui.log` / `netbird-status.json`、手机 `hilog-x-now.txt`、`hilog-screen-events.txt` |
| `round3/signed/` | 0.0.60 第三轮签名包（§5 回滚用） |
