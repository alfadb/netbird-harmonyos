# 本仓现状清单（0.0.64）— 对照 NetBird 上游的基线

> 用途：为对照 NetBird 上游 v0.84.0→v0.85.2 及官方 Android/iOS 新版本提供本仓基线：已跟进到哪、明确不做什么、壳层有哪些用户可见功能。
> 性质：只读盘点，不含行为改动建议。盘点对象 `/home/worker/work/base/netbird-harmonyos` @ HEAD `bd98899`，版本 `0.0.64`；行号按 HEAD 文件内容。时间 2026-12-20。
> 方法：`read` 读 `docs/`、proto、README、发布记录；`grep` 扫 `client/core/src`、`client/entry/src/main/ets`（限定目录与文件类型，未扫 `.git`/`build`/依赖目录）。未修改任何受版本控制文件，未触碰 `refs/netbird`。
> 简写（均指仓内文件）：`release 0.0.X:行` = `docs/release/0.0.X/RELEASE.md`；未带目录的 `analysis-leftovers.md`/`spec-*.md`/`our-client-inventory.md` = `docs/upstream/2026-11-30-v0.84.0/` 下同名文件；`Index.ets` = `client/entry/src/main/ets/pages/Index.ets`，其余 `NetBird*.ets` 在 `client/entry/src/main/ets/` 的 login/pages/routes/setup/tray/vpnextensionability/entryability 子目录；`grpc.rs`/`config.rs` 等 = `client/core/src/` 下对应文件。

## 1. 基线锚点

- **协议/控制面 pin**：NetBird tag `v0.84.0` / commit `22eac80ddcb056b2c4738309240bda2711bafd98`（2026-11-27）；两份 proto 逐字副本。出处：`client/core/proto/README.md:6-12`、`README.md:67`、`docs/upstream/README.md:32`、`THIRD-PARTY-NOTICES.md:19`。`signalexchange.proto` 自 v0.81.4 起逐字节未变（`client/core/proto/README.md:59-62`）。
- **行为对齐锚点**：NetBird `67c2041` 见 `client/core/src/network_map.rs:188`、`connector.rs:7019`、`dns_resolver.rs:2`、`config.rs:317`；Android client `147bb4f` 只出现在 `docs/native-dns.md:5-6`（core src 无命中）；路由选择 `f5707c3` 见 `route_selector.rs:34`、`connector.rs:2063`、`docs/route-selection.md:62`。
- **UPSTREAM_COMMIT 当前值**：`22eac80ddcb056b2c4738309240bda2711bafd98`，定义在 `client/core/src/grpc.rs:124`、`management.rs:74`；`connector.rs:163` 转引 grpc 常量。
- **旧锚点分布（client/core/src）**：`7914010` 仍出现在 14 个文件（`network_map.rs`、`grpc.rs`、`sync.rs`、`management.rs`、`mgmtsock.rs`、`signal.rs`、`envelope.rs`、`relay.rs`、`backoff.rs`、`connector.rs`、`ice.rs`、`ice_session.rs`、`peer_conn.rs`、`stun.rs`）；`7e791d3` 已无命中。
- **版本号 0.0.64**：`client/AppScope/app.json5:5-6`（versionCode 64 / versionName 0.0.64）、`client/build-profile.json5:13-14`；发布记录 `docs/release/0.0.64/RELEASE.md:30`。HEAD `bd98899` 是 0.0.64 发布记录提交。
- **上一轮清单与后续落地**：`docs/upstream/README.md:32-34` 记载该批文档写于 0.0.59、pin 已抬到 v0.84.0，随后 P1–P6、peer-auth、证书姿态、exit 接线与 HA 选路另行落地；同文件 `:68-74` 是当时的结论摘要。

## 2. 本仓消费的上游面

| 上游面 | 本仓实现文件（行） | 对应上游路径 | 当前状态 |
| --- | --- | --- | --- |
| management gRPC（Login/Register/Sync/Logout/ExtendAuthSession/PKCE/设备授权） | `client/core/src/grpc.rs:648,717,767,837,871,904,948`；`account_auth.rs:327,408,600`；`sync.rs:314` | `shared/management/client/grpc.go`、`client/internal/auth/auth.go`、`shared/management/proto/management.proto` | Login/Register（带 JWT 的 Login 第二步）/Sync/Logout/ExtendAuthSession/GetPKCEAuthorizationFlow/GetServerKey/SyncMeta 均已调用；`GetDeviceAuthorizationFlow` 未调用（设备授权未实现）；解码上限 16 MiB（`grpc.rs:152,164`）。 |
| signal 流 | `client/core/src/signal.rs:950,1077`；`peer_conn.rs`（`Body`/signal 分发） | `shared/signal/client/grpc.go`、`shared/signal/proto/signalexchange.proto`、`client/internal/peer/signaler.go` | `ConnectStream` 只注册、不推帧；业务帧走 unary `Send`；#8380 注册等待期每 3 s 自寻址 HEARTBEAT（`signal.rs:243-246,881-930`）；sessionId #7814；peer-auth 4 metadata 仅开关开时发送。 |
| relay 客户端（协议版本） | `client/core/src/relay.rs:106,109`；`relay_client.rs:212,2868`；`connector.rs:3494` | `shared/relay/messages/message.go`、`shared/relay/client/`、`relay/server/` | 默认 v1（`PROTOCOL_VERSION = 0x01`，`relay.rs:106`）；仅 `peer_auth_enabled=true` 且收到绑定 token 时走 v2（`connector.rs:3494`）；写路径 10 s 超时（#8675，`relay_client.rs:212,2868`）；终态卸承载。 |
| ICE / STUN / TURN | `client/core/src/ice.rs:106-120,480-565`；`stun.rs`；`ice_mux.rs` | `client/internal/peer/ice`、`client/internal/stdnet`、`client/iface/bind` | host + srflx 候选收集、STUN 子集、受保护/共享 UDP socket；TURN 硬拒绝为 `UnsupportedUrl`（`ice.rs:106-120`）；underlay 仅 IPv4。 |
| WG 设备 | `client/core/src/wg_device.rs:1632,2639,2942`；`wg.rs` | `client/iface/device`、`client/iface/bind`、`client/internal/peer` | BoringTun；多 peer；v4/v6 overlay 双表；HA 分层比较含延迟 tie-break 与 30 s dwell（#7689）；endpoint 按公钥回收。 |
| DNS（原生解析、上游组、DoT/DoH） | `dns_resolver.rs:2`；`dns_runtime.rs:1085`；`dns_transport.rs`；`dns_upstream.rs`；`protected_dns.rs` | `client/internal/dns/{server,host,local}.go`、`engine.go`、`client/dnsfwd` | 原生 resolver（虚拟 IPv4 DNS，官方 WG prefix 算法）、CustomZones、NameServerGroups、物理 DNS fallback；组间并发/组内顺序、组错峰与 5 s 组预算（#8643，`dns_runtime.rs:1085`）；仅接受 `NSType=1`；DoT/DoH 未实现（`docs/native-dns.md:29`）。 |
| 路由/出口节点选择 | `route_selector.rs:34-101`；`connector.rs:2047-2085` | `client/internal/routeselector/routeselector.go`、`routemanager/{selection,manager}.go` | NetID 开关、exit `autoSkip`/互斥、`skip_auto_apply`、v4/v6 exit pair、孤儿 `::/0` 剔除（`route_selector.rs:62-86`）；HA 延迟选路已落地（release 0.0.60:27-30）。 |
| 网络图解码（legacy/components） | `network_map.rs:582`；`sync.rs:51-66,152-163`；`grpc.rs:997-1014` | `shared/management/proto/management.proto`、`shared/management/grpc/sync_message_versions.go` | 只解 legacy `NetworkMap`；`syncMessageVersion=0`；components envelope 到达即 `ManagementError::Parse`；capabilities 仅在 IPv6 overlay 开启时宣告 `PeerCapabilityIPv6Overlay`。 |
| peer-auth（Ed25519 proof） | `peer_auth.rs:1`；`config.rs:248-266,552`；`connector.rs:1077,1399,3494`；`grpc.rs:240-241`；`network_map.rs:242-248` | `shared/peerauth/`、`signal/server/peer_auth.go`、`relay/server/handshake.go`、`client/internal/auth/auth.go` | L1–L5 已实现：Ed25519 身份、Login 上报 `authPubKey`、消费 `NetbirdConfig.authToken`、Signal metadata/proof、Relay v2；开关 `peer_auth_enabled` 默认 `false`；真实 Go v0.84.0 `--peer-auth-required` 互通 5/5（release 0.0.61:29-35）。 |
| 证书姿态 | `certproof.rs:1-30`；`connector.rs:1078-1090,3918`；`grpc.rs:810-824,1040-1045`；`sync.rs:196-200`；壳 `NetBirdVpnExtensionAbility.ets:3256`、`NetBirdConnector.ets:778-779` | `client/internal/certproof`、`shared/management/certposture` | S1–S4 已实现：读 `Checks.certificateChallenge`、证书存储/签名/组链、Sync 首帧 meta + `SyncMeta`、壳投递 `cert_store_dir`；目录/证书缺失即无 proof；无独立开关，默认无证书即关；真实证书闭环未验证（release 0.0.60:114-115）。 |
| sysHardwareUUID | `grpc.rs:1010-1027`；proto 字段 `client/core/proto/management.proto:283` | `shared/management/proto/management.proto`（`PeerSystemMeta` field 21） | 未上报，field 21 留空；默认口径与官方移动端一致（`docs/upstream/2026-11-30-v0.84.0/spec-hw-uuid.md:29,127`）。 |
| management 解码上限 | `grpc.rs:152,164` | `shared/management/client/grpc.go`（`defaultMaxRecvMsgSize`） | 16 MiB（0.0.60 P4 由 4 MiB 对齐到上游，release 0.0.60:24）。 |
| IPv6 overlay | `config.rs:267-279,555`；`network_map.rs:80-86,324-336`；`v6_lifecycle.rs:131-163`；`route_selector.rs:62-86`；`grpc.rs:998-1014` | `management.proto` 的 `PeerCapabilityIPv6Overlay`/v6 字段、`client/internal/routemanager`、`client/iface` | S0–S4 已实现；默认关闭（`disable_ipv6=true`）；开启才宣告能力位、解析 `address_v6`/v6 路由、配对 `-v6` exit；underlay 双栈非目标。 |
| SSH | `grpc.rs:25,235`；`network_map.rs:582-620` | `client/ssh`、`shared/sessionauth`、`management.proto` 的 `sshAuth` | 仅 Login 填 `PeerKeys.sshPubKey`；`NetworkMap` 不读 `sshAuth`；无 SSH 客户端/服务端实现。 |

## 3. 0.0.60–0.0.64 各版本跟进了什么

- **0.0.60（2026-11-30）**：pin v0.81.4→v0.84.0（`management.proto` 逐字副本）；P1–P6（Signal 注册探针 #8380、Sync 阶段 7 needs-login / P5 foreign relay、relay 写超时 #8675、management 解码 16 MiB、DNS 组错峰+5 s 预算 #8643）；HA 承载选路①②③（#7689）；exit 路由接线（autoSkip/互斥/`skipAutoApply`）；证书姿态 S1–S4（默认关）；peer-auth L1–L5（默认关）；诊断/DNS 观测；真机修复。`docs/release/0.0.60/RELEASE.md:3,11-25,27-37,40-55,59-75`。
- **0.0.61（2026-11-30）**：`file_api: Failed to unlink` 噪音修复；证书按 generation 热枚举 + IDN A-label；真实 Go v0.84.0 peer-auth `--peer-auth-required` 互通 5/5 与 `Auth{16}` 可诊断；两个开关仍默认关。`docs/release/0.0.61/RELEASE.md:3,11-17,20-26,29-35`。
- **0.0.62（2026-12-04）**：IPv6 overlay S0–S4（双族网图/路由、WG v6 数据面、代际状态机、`-v6` exit 配对、能力位）；壳层双栈 `VpnConfig` 与 in-prefix 伪网关；IPv6 开关默认关；修正 `OP_TUN_V6` 常量。`docs/release/0.0.62/RELEASE.md:3,11-35`。
- **0.0.63（2026-12-04）**：IPv6 开关门铃先 `access` 再 `open`（消 `file_api` 噪音）；`V6_ROUTE_SELFCHECK` 通过行由 INFO 提为 WARN；无 Rust 改动。`docs/release/0.0.63/RELEASE.md:3-5,11-21`。
- **0.0.64（2026-12-19）**：日志保留预算拉长（VPN 64 MiB×32、UI 8 MiB×16；导出上限 65 MiB/文件、2180 MiB/次）；DNS 组明细行新增 `name=`/`qtype=`，10 s 汇总行不变；版本提交。`docs/release/0.0.64/RELEASE.md:3-5,11-28,30`。

## 4. 明确决定「不跟进 / 不做 / 默认关」的项

| 项 | 决定 | 理由 | 出处 |
| --- | --- | --- | --- |
| components 网络图 | 不跟：只解码 legacy，收到 envelope 显式报错 | `syncMessageVersion=0`、不广告 `PeerCapabilityComponentNetworkMap`；上游默认化不破兼容 | `sync.rs:51-66,152-163`；`grpc.rs:997-1014`；`analysis-leftovers.md:53` |
| `proxy_service.proto` | 未引入、不消费 | 纯 proxy↔management 内部协议 | `analysis-leftovers.md:39,157`；上轮清单 `our-client-inventory.md:518` |
| ingress 端口转发下线 | 本仓从未实现，无需删 | 上游已弃用 `forwardingRules`；本仓不读该字段 | `management.proto:485,839`；上轮清单 `our-client-inventory.md:72` |
| VNC 服务端能力 | 不做 | 上游只支持 Linux/FreeBSD/macOS/Windows；HarmonyOS 无对应捕获与输入注入面 | `analysis-leftovers.md:131` |
| SSH 服务端能力 | 不做 | 本仓无 SSH 服务端；`NetworkMap.sshAuth` 不读 | `analysis-leftovers.md:129`；`network_map.rs:582-620` |
| `daemon.proto` / daemon IPC | 不引入 | NAPI 进程内 core，没有 daemon 跳 | `analysis-leftovers.md:31` |
| Go 工具链 / wireguard-go / netstack | 不适用 | 本仓 Rust + BoringTun，无 Go 子进程，eMudhra/Go 构建项不成立 | `analysis-leftovers.md:25,45` |
| Windows 组件 / 安装脚本 / 自更新 / MDM | 不适用 | 无对应部件、分发路径或通道 | `analysis-leftovers.md:34-39,132-134` |
| 其余上游域（client/ui、updater、embed、wasm、metrics/getent、idp/combined、release_files/.github/e2e） | 不适用 | 无对应桌面 UI、服务端部署面或发布链路 | `analysis-leftovers.md:132-138,153-165` |
| 客户端防火墙 / ACL 本地规则 | 不消费、不执行 | NAT/路由/防火墙交系统 VpnConnection；`FirewallRule` 0 引用 | `analysis-leftovers.md:33,130`；release 0.0.62:174 |
| relay v2 / peer-auth 默认状态 | 已实现但默认关；默认走 relay v1 | 严格二态，flag day 风险；默认关与官方默认一致 | `config.rs:248-266,552`；`docs/peer-auth.md:28-31`；release 0.0.60:48 |
| 证书姿态默认状态 | 已实现 S1–S4，默认关（无证书即不发 proof） | `cert_store_dir` 可选，目录不存在/无候选不报错；真实证书闭环未验证 | release 0.0.60:40-46；`certproof.rs:23`；`connector.rs:1078-1090` |
| `sysHardwareUUID` | 默认不上报（field 21 空） | HarmonyOS 无 SMBIOS 等价物；与官方移动端口径一致 | `spec-hw-uuid.md:29,127`；`grpc.rs:1010-1027` |
| IPv6 overlay | 已实现但默认关（实验性） | `disable_ipv6=true`；开启需重连 | `config.rs:267-279,555`；release 0.0.62:3,22；`Index.ets:9097` |
| TURN | 不支持（STUN-only） | 当前候选收集不接 TURN | `ice.rs:106-120` |
| DNS DoT/DoH | 不支持 | resolver 仅接受 `NSType=1`；保留模型不代表可执行 | `docs/native-dns.md:29` |
| D7 切网引擎反应（#8288） | 明确不做 | 实测满会话 17.5 s 中客户端侧仅约 2.4 s，继续改收益不足 | release 0.0.61:169 |
| 上轮 A7/N1/N2/N3 | 已在 0.0.60 重新决定并落地（证书姿态/peer-auth/HA/relay 写超时） | 默认关项见上；不再是缺口 | release 0.0.60:27-30,40-55 |

## 5. 待核 / 未完成 / 已知缺口

**自 `analysis-leftovers.md` 仍未完成：**

- 官方 Android/iOS 新 tag 未抓（A11/B3）：`analysis-leftovers.md:47,50,185`。
- `ice.rs` host 候选与共享 socket 实际源地址是否恒等（A3.2 残余）未实测：`analysis-leftovers.md:184`。
- #8178「每次 teardown 都调断开回调」的本仓等价性未逐路径核对：`analysis-leftovers.md:186`。
- #8544「ICE 握手超时后重启 WG watcher」的本仓对应未核对：`analysis-leftovers.md:187`。
- N4 PKCE 回调端口回退：壳按 metadata 首个合法 `redirect_url` 精确匹配（`docs/account-webview-login.md:14`；`NetBirdAccountLogin.ets:132-137`），未见端口回退实现；壳用应用内 WebView 截获回调、不自行绑端口（`docs/account-webview-login.md:9`）。
- 证书姿态真实证书闭环（S5）未做：`spec-cert-posture.md:166`；0.0.60 真机 V3 只有「无 cert-store 目录 → 0 条 proof」（release 0.0.60:114-115）。系统凭据形态（S6）未做：`spec-cert-posture.md:167`。
- 上轮 §6.1 sync 4 MiB 风险已由 0.0.60 P4 修到 16 MiB（release 0.0.60:24；`grpc.rs:152,164`），不再是缺口。

**release 0.0.60–0.0.64 仍标注的待核/未完成：**

- 0.0.60：V5 恢复链去重分支现场未触发、只有宿主 selfcheck 证据（release 0.0.60:167）；PC 窗口需人工叫出（0.0.61 未复现，列待观察，release 0.0.61:175）。
- 0.0.61：真实 doze/挂起后的 stale 恢复未覆盖（`:180`）；PC 22:06 单次网络抖动留档（`:182`）；IDN A-label 两端一致要求（`:183`）；互通夹具未覆盖真实 Go 客户端↔服务端+本仓同场（`:184`）；首次启动需已解锁（`:185`）；观测口径（`:186`）。
- 0.0.62：内核自发 ICMPv6 回包不走 VPN（`:172`）；underlay 双栈未做（`:173`）；ACL 未实现（`:174`）；三个既有测试 flake（`:175`）。
- 0.0.63：IPv6 仍实验性默认关（`:126`）；ICMPv6 与 underlay/ACL 限制沿用（`:127-128`）；三个既有测试 flake 沿用（`:129`）；PC hilog app 缓冲仅 512 KB（`:130`）；手机后台驻留/系统回收策略未专项验证（`:131`）。
- 0.0.64：仓外日志采集工具未同步 16/32 段（`:119`）；完整导出很大（`:120`）；段数需三处同步（`:121`）；速率预算未改、突发仍 dropped（`:122`）；DNS 明细含真实域名、隐私面扩大（`:123`）；0.0.63 待办沿用（`:124`）。
- 壳层未实现项（非 release 待办）见 §6：设备授权、分应用代理、SSH 客户端、始终开启/开机自启、多 profile、ACL 本地执行、DoT/DoH、MTU 用户设置、调试包、多语言。

## 6. 壳层用户可见功能清单

| 功能 | 状态 | 证据（文件:行） | 说明 |
| --- | --- | --- | --- |
| Setup Key 登录 | 已实现 | `Index.ets:6631,6646,6754`；`docs/account-webview-login.md:3,7` | 设置页可选 Setup Key，与账户登录二选一；切换需断开 VPN。 |
| SSO / 应用内 WebView 登录 | 已实现 | `Index.ets:6619,6698,8778`；`NetBirdAccountWebView.ets`；`docs/account-webview-login.md:7-9` | ArkWeb 应用内打开，不跳外部浏览器；不读密码、不提供 JS 桥；0.0.61 真机连接日志有 `login ok`（release 0.0.61:98）。 |
| PKCE | 已实现 | `NetBirdAccountAuthCore.ets:97,672,733`；`NetBirdAccountCrypto.ets:41,55`；`docs/account-webview-login.md:13` | OAuth 授权码 + PKCE S256；校验 state 与精确回调 URI，拒绝隐式令牌。 |
| 设备授权（device flow） | 未实现 | `grpc.rs:648,717,767,837,871,904,948`（未调用 `GetDeviceAuthorizationFlow`）；`docs/account-webview-login.md:13` | 只有 PKCE；`management.proto` 有该 rpc 但本仓不调用。 |
| 多 profile / 账号切换 | 未实现 | `NetBirdSetupConfig.ets:14`；`NetBirdAccountMode.ets:12-15`；`Index.ets:6754` | 单一 management URL + 单一登录方式；无 profile 存储/切换界面。 |
| 会话过期提示与手动续期 | 已实现 | `Index.ets:5735,4483,4496,8772`；`docs/account-webview-login.md:15,20` | 正数期限时主页显示会话行，点按走带 `SessionExtend` 的 SSO + `ExtendAuthSession`；失效提示「账户会话已过期…」；无 T-10/T-2 系统通知。 |
| 出口节点选择 | 已实现 | `Index.ets:7332,7427`；`docs/route-selection.md:15,40`；`route_selector.rs:62-86` | 路由选择页单列「出口节点」；同一时刻至多一个；v4/v6 成对；`skip_auto_apply` 语义已对齐。 |
| 分应用代理 / split tunneling / 应用白名单 | 未实现 | `docs/route-selection.md:39`；设置页章节无入口（`Index.ets:7155-7235`） | v1 只实现显式 IPv4 管理路由；无 per-app 规则或应用列表。 |
| SSH 客户端 | 未实现 | `grpc.rs:25,235`；`network_map.rs:582-620` | 仅 Login 上报 `sshPubKey`；无 SSH 会话/终端 UI；SSH 服务端也未做。 |
| 始终开启 VPN | 未实现 | `docs/product-direction-decision-20261004.md:33`（已纳入产品范围）；ets 无 always-on 入口 | 产品范围已批准，代码未见实现。 |
| 开机自启 | 未实现 | `client/entry/src/main/module.json5:51-54`（仅后台长时任务）；ets 无 boot/autoStart 入口 | 未见实现。 |
| 后台常驻 / 保活 | 部分（实验，默认开） | `Index.ets:7165,9056,9059`；`NetBirdKeepAliveStore.ets:14,31`；`NetBirdKeepAlivePolicy.ets:193-198`；`module.json5:51-54` | 设置页「后台保活（实验）」开关默认 `true`；手机借 DATA_TRANSFER、PC/2in1 用 taskKeeping；窗口关闭隐藏到后台连接保持（`Index.ets:7249`）；系统回收后可自动重连（release 0.0.63:131），真实挂起未覆盖。 |
| DNS 原生解析 | 已实现 | `docs/native-dns.md:42-60`；`network_map.rs:464`；`dns_runtime.rs:1085` | 本机 resolver、虚拟 IPv4 DNS、CustomZones/NameServerGroups、物理 DNS fallback；自动执行。 |
| DNS 上游组 / 自定义域 | 已实现 | `docs/native-dns.md:18-29,42-48`；`network_map.rs:464` | 完整保留组/记录；组间并发、组内按服务器顺序；组错峰与 5 s 预算。 |
| DNS DoT/DoH | 未实现 | `docs/native-dns.md:29` | 只接受 `NSType=1`（UDP/TCP）；模型保留不代表可执行。 |
| DNS 模式 UI | 未实现 | `Index.ets:3247,3251`（仅详细状态展示）；设置页无 DNS 模式入口（`Index.ets:7155-7235`） | 无用户可选 DNS 模式开关；仅展示接口 DNS/DNS 服务器列表。 |
| IPv6 | 已实现（实验，默认关） | `Index.ets:7168,9097,9100`；`config.rs:267-279,555`；release 0.0.62:3,22 | 设置页开关默认关；开启后管理端分配 v6、出口节点接管 v4+v6；切换需重连。 |
| MTU 设置 | 未实现用户设置 | `config.rs:316-323,574`；`connector.rs:7019`；`NetBirdConnector.ets:531-541`；`NetBirdUiModel.ets:200-205` | MTU 由本机配置/管理端 `PeerConfig.mtu`/默认 1280 决定；无设置页输入；状态文档记录 effective MTU。 |
| 通知与连接状态提示 | 部分 | `Index.ets:5565,2584`；`NetBirdKeepAlivePolicy.ets:179-184` | 主页/状态卡显示连接状态；连接失败 Toast；后台保活常驻通知；无独立连接/断开系统通知。 |
| 日志查看 / 导出 | 部分 | `Index.ets:6839,6858,6873`；`NetBirdLogExport.ets` | 设置页「诊断日志」提供导出；无应用内日志查看器；无调试包/一键 troubleshoot。 |
| 多语言 | 未实现 | `client/entry/src/main/resources/` 只有 base/dark；界面文案硬编码中文（如 `Index.ets:6631,6646`） | 无 zh/en 多语言资源或语言切换。 |
| 深色模式 | 已实现（跟随系统，无手动开关） | `EntryAbility.ets:241-244,280-304`；`resources/base` 与 `resources/dark` | 跟随系统深/浅色；无手动主题开关。 |
| 关于页 / 版本信息 | 已实现 | `Index.ets:7171-7179,3059,2118` | 设置页「关于」显示版本与版本号（bundle info）。 |
| 重新登录 / 登录失效处理 | 已实现 | `Index.ets:6768,6758,8772,8778`；`docs/account-webview-login.md:3` | 「更改配置」/账户登录可重新登录；「需要登录」时点连接跑同一 SSO。 |
| 登出（注销） | 已实现 | `Index.ets:4638,6809`；`docs/account-webview-login.md:16` | 注销删除本机凭据；VPN 活动时向管理端 `Logout`，并可移除管理端设备；JWT/凭据不落盘。 |
| 网络切换恢复 | 已实现（自动） | `NetBirdPhysicalNetworkPolicy.ets`；release 0.0.61:134-151；release 0.0.63:131 | 切网/断网自愈；恢复链去重分支仅宿主 selfcheck 证据（release 0.0.60:167）；后台回收自动重连已观测。 |
| 防火墙规则 / ACL 本地执行 | 未实现 | release 0.0.62:174；`analysis-leftovers.md:33,130`；`network_map.rs:582-620` | 不消费 firewall/ACL；交系统 VpnConnection。 |
| 路由细节 | 已实现 | `Index.ets:6979,3247-3251,920-962`；`docs/route-selection.md:29` | 详细状态页展示地址/DNS/路由；路由选择页按 NetID 显示网段、候选数与出口。 |
| 其他：对端列表与详情 | 已实现 | `Index.ets:6407,6176,5565`；`Index.ets:636-886,3540-3562` | 主页对端列表；详情含状态/连接方式/端点/流量/ICE/中继/复制值。 |
| 其他：PC 托盘 | 已实现（PC/2in1） | `NetBirdTrayService.ets`；`NetBirdTrayModel.ets:64-66,196-217` | 状态栏图标 + 连接/断开/打开窗口/退出。 |
| 其他：退出应用 | 已实现 | `Index.ets:7235,7249,5180` | 「退出应用（断开 VPN）」断 VPN、停保活、结束应用；关窗只隐藏到后台。 |
| 其他：2in1 分栏布局 | 已实现 | `NetBirdHarmonyLayout.ets:181-335` | 宽屏/窄屏断点、分栏与导轨布局。 |
| 其他：剪贴板复制 | 已实现 | `Index.ets:3540-3562`；`NetBirdClipboard.ets` | 详情值可复制并 Toast 确认。 |
| 其他：设备身份/版本上报 | 已实现 | `Index.ets:2118`；`grpc.rs:1010-1027` | 登录 meta 上报 hostname/goOS/OS/OSVersion/netbirdVersion；`sysHardwareUUID` 留空。 |

## 7. 本仓对 Android/iOS 官方客户端行为的引用点

- `docs/native-dns.md:5-6,64`：以 NetBird `67c2041` 与 Android `147bb4f` 为 DNS 语义对照；Android permanent resolver 在 `ServiceEnable=false` 时仍应用实际下发的 records/groups/search。
- `docs/account-webview-login.md:16,19-20`：Android `client.go:194-215` 的 Login/Register、`HomeFragment` 的「需要登录」与主页会话行、`MainActivity.extendSession`/`session.go` 的 `ExtendAuthSession`；令牌不落盘，会话续期只刷新期限。
- `docs/n3-management-protocol-notes.md:370,380,399,425-429`：`account_login_*` 对应 Android `client.go→auth.go`，`account_extend_*` 对应 `session.go→engine_authsession.go`；Android 引擎不设到期定时器。
- `docs/n3-shell-integration-notes.md:48-49`、`docs/protected-socket-supply-20260927.md:8`：Android `protectsocket_android.go` 把 protect 挂在 Dialer/Listener 的 `Control` 钩子上、失败即 dial 失败；本仓用 `socket_supply` 推/拉回调对应。
- `docs/ipv6-overlay-design.md:463`、`docs/ipv6-recon-platform-feasibility-20261203.md:214-222,237-303`：Android `VpnService.Builder` 的 `addAddress`/`addRoute`/`allowFamily`；Android 路由完全交平台，`systemops` 路由方法为空实现。
- `docs/tailscale-ohos-netbird-port-audit.md:33-41,258-307,333-340`：Android `TunAdapter.ConfigureInterface` 返回 fd、socket-protect 契约与 `client/android.NewClient` 流程，作为 HarmonyOS 对接的对照。
- `docs/product-direction-decision-20261004.md:22,33`：官方 Android/iOS 客户端作为功能基线（SSO、出口节点，以及后续纳入的始终开启 VPN/开机自动连接）。
- `docs/upstream/2026-11-30-v0.84.0/spec-cert-posture.md:15`：官方 Android/iOS 全仓无 `CertStore` 引用，证书姿态恒失败（本仓默认同档）。
- `docs/upstream/2026-11-30-v0.84.0/analysis-leftovers.md:47,135-136`：官方移动端 0.82–0.84 仍有改动（iOS 凭据保留、网络恢复、WireGuard 统计、停止流程；Android 偏好读写），submodule pin 未抓。
- `client/core/src/account_auth.rs:6-7,25,52`、`connector.rs:22-36,1656,9446-9454`：注释直接引用 Android `client.go`/`session.go`/`login.go`：SSO 在 App 进程发起、登录/注册在引擎启动前完成、会话续期由 UI 进程调用 `ExtendAuthSession`。
- `client/core/src/grpc.rs:557,619`、`config.rs:316-319`、`socket_supply.rs:11-12`、`napi.rs:8-9,288-294`、`mgmtsock.rs:16-20`：引用 Android `protectsocket_android.go`/`dialer_init_android.go` 的 fail-closed protect、Android `IFace.java` 默认 MTU 1280、Android `session.go` 续期流程。
- `client/core/src/wg_device.rs:42-44`：引用 iOS/Android 的 `DisableSomeRoamingForBrokenMobileSemantics` 移动网络语义。
