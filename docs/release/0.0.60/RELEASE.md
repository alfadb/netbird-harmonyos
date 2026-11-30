# 0.0.60 发布记录（2026-11-30）

## 0. 版本一句话

上游 pin 从 `v0.81.4` 抬到 `v0.84.0`（`22eac80d`，2026-11-27）并全量跟进：P1–P6 结构性修复、HA 承载选路①②③、exit 路由接线、证书姿态 S1–S4（默认关）、peer-auth L1–L5（开关默认关）与 T0 评审修复；壳层把 `peer_auth` 四叶子并入既有的 60 s 资源采样（第三条 `native_resource_sample`），core 给 DNS 组查询加一组脱敏观测行（慢/失败组详细行 + 10 s 窗口汇总）。

## 1. 内容（改动清单）

`95615e2`（0.0.59）→ `822e3fa`（候选）共 48 个提交；同日再补 2 个提交修掉真机暴露的 peer_auth 脱敏缺陷（HEAD `f87aed6`）。按域归并如下（括号内为代表性提交）。

### 1.1 上游 pin 与协议副本
| 项 | 说明 | 提交 |
|---|---|---|
| pin 抬升 | `refs/netbird` `7e791d3e…` → `22eac80d…`（tag `v0.84.0`）；`management.proto` 换成 v0.84.0 逐字副本 | `2fbf66c` |
| 文档校正 | `lib.rs` 过期的「NaCl 信封未实现」陈述按现状改写；`management.proto` 行号按 v0.84.0 校正 | `f193c53` |
| 差距分析入库 | `docs/upstream/2026-11-30-v0.84.0/` 15 份（事实底账 / 六份分域分析 / 三席盲审 / 四份实现规格），`docs/upstream/README.md` 末尾追加一节 | `1e50d9f` |

### 1.2 P1–P6（上游同构缺陷修复）
| 项 | 说明 | 提交 |
|---|---|---|
| P1 | Signal 注册期探针：等确认头期间每 3 s 自寻址 HEARTBEAT（对齐 #8380），避免特定扣头代理下注册卡死 | `7803484` |
| P2 | Sync 阶段 7 按认证模式判 needs-login；P5：foreign relay Dead 表项驱逐带实例身份 | `799bd4e` |
| P3 | relay 写路径 10 s 超时与 reader 任务回收（对齐 #8675） | `c948129` |
| P4 | management gRPC 解码上限对齐上游 16 MiB（`defaultMaxRecvMsgSize`） | `9ad5761` |
| P6 | DNS 组错峰启动 + 5 s 组预算（对齐 #8643） | `9d3c5d0` |

### 1.3 HA 承载选路①②③（对齐 #7689）
| 项 | 说明 | 提交 |
|---|---|---|
| ① | 直连 > 中继分层与 30 s 中继宽限 | `56ffa07` |
| ②③ | 延迟 tie-break（20 ms / 20% / 4σ 显著性）与 30 s dwell | `cda169b` |

### 1.4 exit 路由接线
| 侧 | 说明 | 提交 |
|---|---|---|
| core | autoSkip / exit 互斥 / `skipAutoApply` 消费（对齐上游 routemanager 语义） | `0121954` |
| 壳层 | 采纳 reconcile 状态、全部启用走 reconciled、目录透出 `auto_apply` | `bcbef05` |
| 壳层 | 出口单行开关互斥——开一个出口同时取消其它出口（镜像 `select_routes_exclusive`） | `1f70842` |

### 1.5 证书姿态 S1–S4（**默认关**）
| 项 | 说明 | 提交 |
|---|---|---|
| S1 | 收集并保存 certificate challenge（当前 / 前一窗） | `effcb05` |
| S2 | `certproof.rs`：证书存储、ring 签名与组链 | `deeed0f` |
| S3 | proof 生成，挂 Sync 首帧 meta 与 `SyncMeta` rpc，按 generation 去重刷新 | `e9d31d4` |
| S4 | 壳层把 `cert_store_dir=<filesDir>/netbird-cert-store` 投递给 core | `819a6b8` |

### 1.6 peer-auth L1–L5（**开关默认关**，不可半做）
| 项 | 说明 | 提交 |
|---|---|---|
| L1 | Ed25519 身份密钥生成/加载/签名与 proof 消息组装（#8493 前置） | `f711aa6` |
| L2 | 开关、登录上报 `authPubKey`、解码与分发 `authToken`（可诊断、不拨 v1） | `f1d14a1` |
| L3 | Signal 四 metadata、proof 5 分钟缓存重签、token 出现/撤回重注册 | `7d190a4` |
| L4 | Relay 协议 v2 信封、版本协商与接线（对齐 #8493/#8745） | `bea90ae` |
| L5 | 端到端真值表、交互登录注入 `authPubKey`、诊断字段与部署文档 | `923c134` |
| T0 修复 | Debug 脱敏、token 可恢复错误、host 规范形统一、非法凭据撤销 | `c40badc` |
| L5 对齐 | 凭据种类变化重启 relay 时同步 `credential_protocol` 诊断字段；真值表断言对齐「种类变化重连一次」 | `33c3343` |

### 1.7 诊断 / DNS 观测
| 项 | 说明 | 提交 |
|---|---|---|
| peer_auth 投影 | 60 s 资源采样由 2 条扩到 3 条：新增 `stage=peer_auth seq=3`，含 `peer_auth_enabled / has_key / bound_token / relay_protocol` 四叶子；段缺失记 `na`、多键/少键/空段整份拒绝；无新定时器 | `348820b` |
| DNS 组观测 | 新增脱敏行 `dns:group-start / group-member / group-verdict`（仅慢组 ≥250 ms 或非 clean 组）与每 10 s 一行的 `dns:group-summary` 窗口汇总；不记域名/IP/应答内容 | `5410498` |
| 诊断契约文档 | 三条 `native_resource_sample` 的口径写入文档 | `624bf19` |

### 1.8 真机暴露的修复（同日，HEAD `2c6089b`）
| 项 | 说明 | 提交 |
|---|---|---|
| 缺陷 | 第一轮真机实测第三条记录四个叶子全部 `redacted`：`looksSecret()` 按 key 名含 `auth/key/token/…` 整值脱敏，而 `peer_auth_*` 四键全含 `auth`，导致叶子接上了但读不到值 | — |
| 修法 | 精确白名单只放行四个完整 key 名，且值必须是 `true/false/na/v1/v2/null` 之一；`peer_auth_key` / `authToken` 等仍走脱敏，白名单 key 给非安全值仍脱敏 | `58eb4bf` |
| 自检 | `run-diagnostics` 305/0、`run-phone-log` 120/0（新增整行精确断言） | `58eb4bf` |
| 缺陷 | V5 切网实测：`vpn_net_switch` 只有一条，但恢复链跑了两遍——5s watcher tick 上的 `retryPhysicalNetworkRecovery()` 在 connected 后 1.2 s 二次进入 `recoverPhysicalNetwork()`，重新 open/protect/feed WG socket 并重 arm mux，把第 1 遍刚建好的 19 个会话全部拆掉（`ice-mux-replaced` ×19，在线数 1→0→12） | — |
| 修法 | 恢复链在 `ice-mux ok`（破坏性半程）落章；同 netId+epoch 且 15 s 内的后续触发只做非破坏性检查（物理默认网 / 保护路径 / 状态读），通过则 `vpn_recovery_skip reason=recently-recovered`；任一 stage 失败清章；代际变化照常全跑 | `234ac91` |
| 自检 | `run-network-recovery` O 组 9 条红→绿（89/0，红跑精确复现 1.2 s 后再开/喂 socket + 重挂 mux）；27 套 stage 了 ability 的 selfcheck 全绿 | `234ac91` |
| 真机复测 | 见 §3 V5 第二轮：`ice-mux-replaced` 19→0，在线数不再 1→0 回跌；但本轮第 1 遍在 `signal-resolve` 失败后第 2 遍全跑，去重分支本身**未在现场触发**（按设计：失败清章） | `2c6089b` |

### 1.9 版本
`6d4bef3` 抬版本到 `0.0.60`（`AppScope/app.json5`、`build-profile.json5` 与两处 selfcheck 版本钉）。

## 2. 构建 / 签名 / 装机

三轮都按同一流程：`DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh`，`client/core/target` 软链复用主仓 cargo 缓存（构建后已删除）。三轮 `libnetbird_core.so` sha256 都是 `35fbf82d0e0849034b9192681783e7677bbe5aca60451ac733594e99a577d08a`——**Rust 核心二进制逐字节相同，第二、三轮只改了 ArkTS**。

| 轮次 | 代码 | unsigned HAP | 签名包（PC / 手机） | 装机 |
|---|---|---|---|---|
| 第一轮 | `822e3fa` | 7,755,974 B `0053010f…` | PC 7,861,459 B `e8590f1c…`；手机 7,861,460 B `42eccd32…` | 18:52 双端 `install -r` rc=0；PC 60、手机 59→60，均 0.0.60 |
| 第二轮 | `f87aed6` | 7,756,398 B `919743d5…` | PC 7,861,033 B `a62c9c74…`；手机 7,861,031 B `2d2a416f…` | 19:22:49 双端 `install -r` rc=0；双端 60 / 0.0.60 |
| **第三轮（发布包）** | `2c6089b` | 7,758,286 B `dcda3d47…` | PC `netbird-0.0.60-pc-signed-r3.hap` 7,867,336 B `957a757d…`；手机 `netbird-0.0.60-phone-signed-r3.hap` 7,867,335 B `403417bd…` | 20:53:06 双端 `install -r` rc=0；双端 60 / 0.0.60 |

- 签名材料与流程同 `artifacts/diag-20261112/signed/SIGN-REPORT.md`（PC MatebookFold / 手机 ACL 两个 p7b；启动器现编译，class sha256 `da9ba770…3b`）。
- 六个包均：`unzip -t` 通过、`verify-app success`（SHA-256 digest true）、`verify-profile` `verifiedPassed: true`、内嵌 profile 与源 p7b `cmp` 逐字节一致、UDID 分别命中 PC `88E252CC…611E` / 手机 `C863D22E…D833`。
- 登录态与账号材料未变（PC `netbird-account.enc` 仍是 2026-10-11 的文件；手机 `netbird-setup-key` 未变），未重登、未卸载。
- 升级后双端均**不自动连接**（`ui_auto_reconnect reason=kill-record-absent`），由「连接」按钮触发；与 0.0.60 首轮候选 PC 的事实一致。

## 3. 真机验证

### V1 连接 —— ✅ 通过（两轮双端）
| 端 | 结果 |
|---|---|
| PC（822e3fa） | 19:05:34 `state -> connected`；`signal stream registered` 19:05:34.586；`relay carrier lane attached` 19:05:38；peers=19 / 在线 11 / `signal_registered=true` / `relay=ready`（`rels://home.alfadb.cn:28443`，`urls=1`）/ `reconnects=0`；`vpn-tun 100.108.114.25/16 MTU:1280 UP` |
| 手机（822e3fa） | 19:07:16.831 `state -> connected`；signal 19:07:17.461；relay lane 19:07:18.078；peers=19 / 在线 11 / wg=11 / relay=ready / reconnects=0；UI「已连接 · 11/19 已连接」 |
| 手机（f87aed6） | 19:26:46 点「连接」→ 19:26:50.671 connected；signal 19:26:50.956；peers=19 / 在线 11 / wg=11 / relay=ready / reconnects=0 |
| PC（f87aed6） | 19:31:54.325 `state -> connected`；signal 19:31:54.495；relay lane 19:31:57.099；peers=19 / wg=12 / signal_registered=true / relay=ready / reconnects=0（`aa start` 起初不建窗口，人工叫出窗口点连接后测） |

与升级前对照：PC 19 总/11 在线（升级前 19 总、wg=12）；手机 19 总/11 在线（0.0.59 基线 19/12）。**相当**。

### V2 诊断叶子 —— 第一轮 ⚠️（值被脱敏）→ 第二轮双端 ✅
- 第一轮（双端）：`native_resource_sample` 每 60 s 恰好三条，第三条 `seq=3 stage=peer_auth` 存在，但四个叶子值为 `peer_auth_bound_token=redacted peer_auth_enabled=redacted peer_auth_has_key=redacted peer_auth_relay_protocol=redacted`；旧两条（`seq=1 stage=connector`、`seq=2 stage=transport`）字段与旧样本逐键一致。无任何密钥/token 材料（全日志 `PRIVATE KEY|BEGIN |Bearer |eyJ|nbp_|authToken|private_key` 命中 0）。
- 第二轮（手机，f87aed6）：同一 60 s 采样输出
  `peer_auth_bound_token=false peer_auth_enabled=false peer_auth_has_key=false peer_auth_relay_protocol=v1 seq=3 stage=peer_auth`，
  即 `false|false|false|v1`（开关关、legacy relay v1），符合设计口径。
- 第二轮（PC，f87aed6）：同样输出 `peer_auth_bound_token=false peer_auth_enabled=false peer_auth_has_key=false peer_auth_relay_protocol=v1 seq=3 stage=peer_auth`（两条独立 VPN 会话各一条，19:31:36 / 19:31:59）。

### V3 证书姿态 —— ✅ 双端通过
本会话 `cert-posture` / `SyncMeta` 命中 0；`files/netbird-cert-store` 目录不存在（双端）。

### V4 稳定性 ≥15 分钟 —— ✅ 双端通过（第一轮）
PC 19:06:00→19:22:12（16m12s）、手机 19:07:16→19:22:12（14m56s），每分钟采样：

```
pc    connected peers=19 wg=12→11 sig=True relay=ready reconn=0 relay_reconn=0
phone connected peers=19 wg=11    sig=True relay=ready reconn=0 relay_reconn=0
```

- 进程不变：PC ui 23549 / vpn 33069；手机 ui 24581 / vpn 41569（首尾一致）。
- `panicked=0`、`recovery_abort=0`、`peer-auth rejected=0`、`write_timeout=0`、`relay_dead=0`、`vpn_dataplane_stale=0`、`vpn_dataplane_restart=0`；`reconnects=0`。
- 手机后台保活：19:10:10 按 Home 转后台后，`ui_bg_task reason=vpn-active result=ok stage=refresh` 每 ~31 s 一条持续到窗口结束，两进程存活、VPN 仍 connected。
- 平台噪音 `file_api: Failed to unlink with path ret -2` 在 hilog 约 1 分钟窗口内 5 条，与状态落盘同节拍，0.0.59 既有。

### V5 切网收敛 —— ✅ 人工切网一次（PC，同一 Wi-Fi 断开→重连）
自动切网未做（hdc 与控制走同一条 Wi-Fi）；用户于 19:36 在 PC 上手动断开再重连同一 Wi-Fi（内网 IP 与公网 srflx 均未变，`net_id 310→553`、`epoch 0→2`，无 `host-resumed`）。时间线（`netbird-vpn.log`）：

| 阶段 | 时刻 | 相对切网检测 |
|---|---|---|
| 最后成功 DNS → 断流检测（`state -> reconnecting`） | 19:36:24.648 → 33.274 | 检测滞后 14.3 s（期间 5 次 `login attempt failed (network)`） |
| **切网检测**（`vpn_net_switch mode=redial trigger=netCapabilitiesChange`） | **19:36:47.568** | 0 |
| 恢复链第 1 遍（wg-open/protect/feed/mgmt-address/dns-feed/ice-mux，66 ms） | 47.670–47.736 | +0.1 s |
| login ok → `state -> connected` | 48.155 → **48.682** | **+1.114 s** |
| 恢复链第 2 遍（新 mux `replaced=1`）→ 19×`ice-mux-replaced` 全拆 → `vpn_net_recovered` | 49.910 → **50.022** | +2.454 s |
| 首个稳定 peer 会话（carrier）/ 首个 ICE direct | 50.241 / 51.149 | +2.673 s / +3.581 s |
| `peers_online` 回到 12 | **59.198** | **+11.630 s** |

全程 `panicked=0`、peer-auth rejected=0、write_timeout=0、relay_dead=0、recovery_abort=0；**19/19 旧会话全部重协商**（physical-network-change 拆 19 + ice-mux-replaced 再拆 19）。两个待核的观察：① 恢复链跑了两遍，第 2 遍把第 1 遍刚建好的会话全部拆掉（在线数 1→0→12），疑为 `netCapabilitiesChange` 两次事件各触发一次；② 断流检测到切网检测滞后 14.3 s。这两项是 D7「切网引擎反应」（上游 #8288：保留引擎、只标记有证据失效的 P2P）是否跟进的决策依据。证据：`artifacts/diag-20261130-pc/netswitch/`（`RESULT.md`、`key-lines.txt`、`netbird-vpn.log`）。

**第二轮（去重修复包 `2c6089b`，21:00 同一 Wi-Fi 断→连，`net 607`）**：

| 阶段 | 第一轮 | 第二轮 |
|---|---|---|
| 检测 → `state -> connected` | 1.114 s | **0.972 s** |
| → signal feed | 2.454 s | **0.932 s** |
| → 首个稳定 peer 会话 / 首个 ICE direct | 2.673 / 3.581 s | **2.437 / 3.255 s** |
| → `peers_online` 回到 12 | 11.630 s | 17.481 s（待核：取决于对端上线节奏） |
| 恢复链遍数 | 2（第 1 遍成功后被 retry 二次进入） | 2（第 1 遍 `signal-resolve` 失败 → 第 2 遍 11 步全 ok） |
| `ice-mux-replaced` | **19** | **0** |
| 在线数曲线 | 1→0→12 | 0→12 单调 |

第二轮 `recovery_abort=1`（第 1 遍 `signal-resolve`，网络刚回来时 DNS 未就绪，0.3 s 后 retry 成功）、`panicked/peer-auth rejected/write_timeout/relay_dead` 均 0，DATA_PLANE 看门狗未触发。去重分支（`recently-recovered`）本轮 0 次触发——第 1 遍失败清章、login 把 epoch 2→3，按设计不进去重分支；`ice-mux-replaced` 19→0 的直接原因是第 2 遍的 mux 重挂发生在会话建立之前（时序），**不是**去重拦住的。去重分支覆盖的「第 1 遍成功后 1–2 s 内 retry 再进入」形态只在宿主 selfcheck 里验证过，真机待核。证据：`artifacts/diag-20261130-pc/netswitch-2/`。

### V6 DNS 组观测 —— ✅ 双端有数据
- PC（822e3fa，窗口内 148 条 `dns:group-`，约 9 行/分钟，不刷屏）：`group-start` 26 条（`upstreams=2|stagger_ms=2500|deadline_ms=5000`）、`group-member` 50、`group-summary` 46（`first_win` 1–9、`deadline=0`、`stagger_ms=2500`、`deadline_ms=5000`）、`group-verdict` 26（24 条 `all-failed`，total 6–10 ms、成员全 servfail 的快速失败；2 条 `first-win` 慢组 ≥250 ms）。全部行无 IP/域名/长 token。
- 手机：2 条 `group-summary`（`first_win=3` / `first_win=2`，`stagger_ms=2500|deadline_ms=5000`），0 条 verdict/detail；两条都是惰性窗口晚收口（39.6 s / 666 s），该时段隧道 DNS 查询很少。
- 观测通道备注：`hilog -x` 里没有 core 行（`connector:` / `N1BDiscVpn` / 域 2900 均 0 命中），持久证据在 `netbird-vpn.log`（`PL|sess=…|line=` 包装）。

## 4. 已知限制与待办

- **PC 窗口需人工叫出（环境事实，非缺陷）**：PC 当前处于「只显示上半屏」状态（桌面画布 2472×3296、可见 2472×1608），`aa start` 只拉起 ability 不创建窗口；把 NetBird 窗口叫出来后连接与 V2 采样均正常。以后从 shell 免手工操作重连需要先让窗口处于可见状态。
- **V5 切网已测两轮**（见 §3 V5）：恢复链双跑已修（`234ac91`），第二轮 `ice-mux-replaced` 19→0、在线数不再回跌；但去重分支在现场未触发（第 1 遍先失败），「第 1 遍成功后被 retry 二次进入」的形态只有宿主 selfcheck 证据。第 1 遍 `signal-resolve` 在网络刚回来时失败一次是正常的 retry 形态。D7「切网引擎反应」（上游 #8288：保留引擎、只标记有证据失效的 P2P）按第二轮数据仍值得评估：满会话 17.5 s 中客户端侧只占 ~2.4 s，其余是对端上线节奏。
- **真 Go 互通待核**：peer-auth 的 relay v2 / signal metadata 目前对着本仓 core 与真机验证；与上游 Go 客户端/服务端的互通未做端到端对拨（开关默认关，legacy 图不受影响）。
- **证书轮换需重启会话**：证书姿态（默认关）换证后按 generation 去重刷新，但已建立的会话不热切换证书链，需重启会话生效。
- **手机未测休眠唤醒**：本轮窗口内未发生休眠唤醒；`host-resumed` 后 stale 恢复仍无手机样本。
- **`file_api: Failed to unlink with path ret -2` 噪音**：0.0.59 起既有，与状态文档落盘同节拍，属平台清理临时文件；只计数，不影响功能。
- **peer-auth / 证书姿态两个开关均默认关**：打开前需按 `docs/peer-auth.md` / `docs/upstream/2026-11-30-v0.84.0/spec-cert-posture.md` 评估服务端前置与回退。

## 5. 回滚

`artifacts/diag-20261112/signed/netbird-0.0.59-{phone,pc}-signed.hap`（`install -r` 覆盖即可；降级通常被拒，需卸载重装并会丢配置/登录态——与 0.0.58 发布记录同口径）。

## 6. 证据目录

`artifacts/diag-20261130-pc/round2/`（本轮双端；已被 `.gitignore` 忽略）：

| 路径 | 内容 |
|---|---|
| `EVIDENCE.md` | 两轮构建/签名/装机/验证的完整证据与时间线 |
| `build/{build.log,build-round2.log}` | 两轮完整构建输出（交叉编译 → hvigor → 包校验） |
| `signed/` | 两轮两份签名 HAP 与 sha256 |
| `sign-work/` | javac/sign 日志、verify-app/verify-profile/unzip -t、profile 比对、install 日志 |
| `verify/{pre,post}/` | 双端升级前后 `bm dump`、markers、状态快照 |
| `verify/pc/`、`verify/phone/` | V1 时间线、V2 采样、V3、V6 原始行 |
| `verify/v4/{pc,phone}-watch.log` | 15 分钟稳定性采样 |
| `verify/host-*.log` | 宿主证据（`run-phone-log` 118/0、`connector_resource_status` 1 passed） |
| `verify/uitest/` | 双端截图与布局 dump |
