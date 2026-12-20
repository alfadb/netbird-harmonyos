# 官方移动端功能与行为变化对照（Android v0.6.2→v0.6.5 / iOS v0.4.1→v0.4.6）

> 目的：把 NetBird 官方移动端在基线之后的新版本中出现的每一项功能/行为变化，逐条对照 HarmonyOS 客户端现状，作为「与官方 App 相同能力」的跟进依据。
> 对象：主仓 `/home/worker/work/base/netbird-harmonyos` @ HEAD `bd98899`（0.0.64）；行号按 HEAD。基线：Android v0.6.2、iOS v0.4.1。
> 输入：`artifacts/upstream-eval-2026-12-20/{android-client,ios-client}/` 的 release note、commits-*.tsv、diffstat、topdir-summary、keywords、内嵌 core 定位，以及 `our-client-inventory-0.0.64.md`。
> 方法：逐个提交看 subject + diffstat 目录；release note 漏写的以提交 subject 原文列入并标「note 未写」；「变化归属=内嵌 core」的条目只标「转 core 域判定」，不替 core 域下结论。
> 工作区说明：主仓另有并行未提交改动（`client/core/src/protected_dns.rs`、`socket_supply.rs`、`connector.rs`、`client/entry/src/main/ets/pages/Index.ets`、`vpnextensionability/NetBirdConnector.ets`、`NetBirdVpnExtensionAbility.ets`、`NetBirdReconnectPolicy.ets` 等）。本表结论一律按 HEAD；其中与网络切换、DNS、重连相关的行已在备注注明工作区改动的存在。

## 1. 内嵌 core 版本表

| 仓库/版本 | 发布情况 | 内嵌 core commit | 相对 v0.84.0 | 相对 v0.85.2 | 备注 |
| --- | --- | --- | --- | --- | --- |
| android v0.6.2 | 2026-10-23，正式 | `01185ba3536bcc037481578420d73cb7cee96094` | 少 185（落后 185） | 少 235 | 基线；core 0.80.0+01185ba3 |
| android v0.6.3 | 只有 git tag（2026-11-23），无 GitHub release 对象 | `e1b317a4c7d54fcb771733f4a9c153bbb11b19c1` | 少 12 | 少 62 | tag 与 v0.6.4 同 core commit；提交包含在 v0.6.2..v0.6.4 |
| android v0.6.4 | 2026-11-23，正式 | `e1b317a4c7d54fcb771733f4a9c153bbb11b19c1` | 少 12 | 少 62 | core 0.83.2+e1b317a4 |
| android v0.6.5 | 2026-12-07，正式 | `1cbd780bbed539a0e8bd2f62b201110f9f81ba8c` | 分叉，少 2 / 多 44 | 少 8 | 无 core 小节；gitlink 已变 |
| ios v0.4.1 | 2026-09-24，正式 | `cb7ca8ef3f02cf747d35412362598c57784eb79c` | 少 280 | 少 330 | 基线 |
| ios v0.4.2 | 2026-11-09，正式 | `772d0b86f8662f898c6d434b24c25bd7893dbddc` | 少 68 | 少 118 | core 0.81.1 一线 |
| ios v0.4.3 | 2026-11-18，prerelease | `72d4da4ae8b304291cb3201a4f7dde54380bb3e8` | 少 22 | 少 72 | 预发布 |
| ios v0.4.4 | 2026-11-20，正式 | `72d4da4ae8b304291cb3201a4f7dde54380bb3e8` | 少 22 | 少 72 | 与 v0.4.3 同 core |
| ios v0.4.5 | 2026-12-01，正式 | `6219d955fd11fdb065929cc61252f5f6f0b84ff0` | 分叉，少 2 / 多 24 | 少 28 | core 0.84.1+6219d955 |
| ios v0.4.6 | 2026-12-11，正式 | `57695b25e5363ec443ea901dff07a0722c299399` | 分叉，少 2 / 多 48 | 分叉，少 8 / 多 4 | 含 ML-KEM 及 iOS transport 修复 |

**结论：官方移动端最新版已不再「落后到不能当参照」**——Android v0.6.5 的 core 比 v0.85.2 只少 8 个提交，iOS v0.4.6 比 v0.85.2 少 8 多 4；但两者仍是各自的分叉 pin，判断 core 行为必须按实际 core commit 比对，不能用 App 版本号反推。

## 2. 逐条对照表

### 2.1 Android 应用层/提交变化

| 编号 | 来源 | 条目 | 变化归属 | 本仓现状 | 判定 | 证据 | 备注 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A1 | android v0.6.4 | Take the version code from a single workflow run number (#307)（note 未写） | 应用层（CI/版本） | 未实现 | 平台不适用 | 主仓无 `.github/`；版本号固定在 `client/build-profile.json5:13-14` | GitHub Actions 运行号派生 Play Store versionCode；HarmonyOS 版本号走 build-profile，无同源机制。 |
| A2 | android v0.6.4 | Fix a launch crash on 32-bit devices running Android 8–10 (#305)（提交 subject：Build the Go bindings with the go.mod toolchain） | 应用层（构建/Go 绑定） | 未实现 | 平台不适用 | 本仓数据面为 Rust+BoringTun（`docs/upstream/2026-11-30-v0.84.0/analysis-leftovers.md:25`）；`client/entry/src/main/ets`、`client/core/src` grep `gomobile`/`GOTOOLCHAIN` 0 命中 | Android Go 绑定在 32 位 Android 8–10 的启动崩溃；本仓无 Go 绑定链。 |
| A3 | android v0.6.4 | Administrators can add interface name prefixes to the interface blacklist from their EMM console through the new `extraIFaceBlackList` managed configuration key (#303) | 应用层（MDM 键） | 未实现 | 平台不适用 | ets/core 源码 grep `mdm`/`app_restrictions`/`extraIFace` 0 命中；`docs/upstream/2026-11-30-v0.84.0/analysis-leftovers.md:134`（HarmonyOS 无 MDM 通道）；core 侧见 C8 | Android EMM `app_restrictions.xml` 声明键；HarmonyOS 无同一托管配置通道。 |
| A4 | android v0.6.4 | Advanced settings show a deprecation notice for Rosenpass. The toggles keep working (#295) | 应用层（设置 UI） | 未实现 | 待核 | 壳层 grep `rosenpass` 0；core 仅 `client/core/src/signal.rs:160,1024` 注释；`docs/upstream/2026-11-30-v0.84.0/our-client-inventory.md:235`（`RosenpassConfig` 0 引用） | 本仓没有 Rosenpass 设置项；该能力已在官方被弃用，是否补弃用提示/设置需产品定。 |
| A5 | android v0.6.4 | The application ID is configurable at build time for private builds (#291) | 应用层（打包标识） | 未实现 | 平台不适用 | `client/AppScope/app.json5:3`、`client/build-profile.json5:7` 固定 bundleName `cn.alfadb.netbird`；客户端源码与构建配置 grep `applicationId` 0 命中 | Android applicationId/Managed Google Play 私有分发；HarmonyOS 标识是 bundleName，本仓无私有分发变体。 |
| A6 | android v0.6.5 | Offer the ML-KEM managed configuration keys (#311) | 应用层（MDM 键） | 未实现 | 平台不适用 | ets/core 源码 grep `mdm`/`mlkem` 0 命中；`analysis-leftovers.md:134`；core 侧见 C10 | Android EMM 声明 `mlkemEnabled`/`mlkemStrict`；本仓无 MDM 通道。 |
| A7 | android v0.6.5 | Make the D-pad focus visible on Android TV (#309) | 应用层（Android TV UI） | 未实现 | 平台不适用 | `client/entry/src/main/module.json5:7-10` 只声明 `phone`/`2in1`；ets/core 源码 grep `D-pad` 0 命中 | HarmonyOS 目标不含 TV，无 Android TV 遥控焦点机制。 |
| A8 | android v0.6.5 | Offer the network override managed configuration keys (#310) | 应用层（MDM 键） | 未实现 | 平台不适用 | ets 源码 grep `mdm`/`forceRelay` 0 命中；`analysis-leftovers.md:134`；core 侧见 C9 | 声明/锁定 `disableDNS`、`disableFirewall`、`disableIPv6`、`blockLANAccess`、`mtu`、`disableIPv6Discovery`、`dnsRouteInterval`、`forceRelay`。 |
| A9 | android v0.6.5 | Show dialog fragments synchronously so a pause cannot flush the show (#283) | 应用层（Android Fragment 生命周期） | 未实现 | 平台不适用 | 壳层 grep `DialogFragment` 0 命中；登录/续期取消路径 `client/entry/src/main/ets/pages/Index.ets:4145-4157,4273-4286` | Android DialogFragment 异步提交在 pause 时 BadTokenException；提交里的附加行为「无认证界面就取消续期」在本仓由 generation/取消路径覆盖，但该修复本身无对应机制。 |
| A10 | android v0.6.5 | Support upside-down portrait rotation on phone-sized screens (#286) | 应用层（方向策略） | 未验证 | 平台不适用 | `client/entry/src/main/module.json5` 无 `orientation` 字段；壳层 grep `orientation` 0 命中 | Android 把手机端 `PORTRAIT` 锁改成 `SENSOR_PORTRAIT`；本仓无方向锁、跟随系统，无同源改动；HarmonyOS 是否允许 180° 取决于系统，本轮未实测。 |
| A11 | android v0.6.5 | Open picker sheets as side sheets in landscape (#308) | 应用层（Android Material 组件） | 未实现 | 平台不适用 | 壳层 grep `BottomSheet`/`SideSheet`/`bindSheet` 0 命中；选择器为整页而非 Material sheet | Android 横屏 BottomSheet 改 SideSheet；HarmonyOS 无 Material BottomSheet/SideSheet 机制。 |

### 2.2 iOS 应用层/提交变化

| 编号 | 来源 | 条目 | 变化归属 | 本仓现状 | 判定 | 证据 | 备注 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| I1 | ios v0.4.2 | The VPN now recovers on its own after switching between Wi-Fi and cellular or between SIMs, instead of staying disconnected (#235) | 两者（应用网络恢复 + core ICE/关闭修复） | 已实现 | 对等已有 | HEAD 的 VPE 注册 `netLost`/`netAvailable`/`netCapabilitiesChange` 并通知 core：`client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets:1898-1947,1973-2011,2035-2056,2079-2081`；`NetBirdPhysicalNetworkPolicy.ets:6-22` | 本仓已有物理网络切换恢复；core 部分见 C15-C22。工作区另有未提交的 VPE/Connector 网络切换/DNS 刷新改动，结论按 HEAD。 |
| I2 | ios v0.4.2 | Connecting from Control Center, the home screen widget or a Shortcut works again after another VPN app was used, and the Control Center toggle shows the real status (#243) | 应用层（iOS 扩展/WidgetKit/AppIntents） | 未实现 | 平台不适用 | `client/entry/src/main/module.json5:67-73` 只有 VPN extension；客户端源码 grep `FormExtensionAbility` 0、`Control Center` 0 命中 | 依赖 iOS Control Center/WidgetKit/Shortcut 与 VPNManager 状态；HarmonyOS 无对应 VPN 控制入口。PC 托盘不是同一能力面。 |
| I3 | ios v0.4.2 | A network outage no longer shows a login prompt when you are still logged in (#259) | 两者（壳层重放过滤 + core 登录判定修复） | 已实现 | 对等已有 | `client/core/src/connector.rs:13349-13356` 断言 `Timeout`/`Network` 不算需要登录；`client/entry/src/main/ets/pages/Index.ets:3717-3719` 只认 core 的 `needs-login` 类 | core #8202 部分见 C12；iOS 的 listener 重放形状在本仓无对应（core 进程内）。 |
| I4 | ios v0.4.2 | The login page closes itself after a successful login and the VPN starts right away (#260) | 应用层（登录 UI） | 已实现 | 对等已有 | `client/entry/src/main/ets/pages/Index.ets:4194` 收到回调即关闭 WebView；`client/entry/src/main/ets/login/NetBirdAccountLogin.ets:380-388` 管理登录成功后；`Index.ets:4241` 发起连接 | 本仓 WebView 在收到授权码时即关闭，管理注册成功后自动连接；与「成功页不再需要手动关闭」的用户结果一致。 |
| I5 | ios v0.4.2 | Rosenpass settings show a deprecation notice; the toggles keep working (#254) | 应用层（设置 UI） | 未实现 | 待核 | 壳层 grep `rosenpass` 0；core 仅注释；`our-client-inventory.md:235` | 同 A4；本仓无 Rosenpass 设置项。 |
| I6 | ios v0.4.2 | Tunnel logs include more detail about routes, DNS and the connection after a network change, which makes debug bundles more useful (#262) | 两者（壳层日志 + core `RefreshWireGuardStats`） | 部分 | 建议跟进 | 网络事件日志 `NetBirdVpnExtensionAbility.ets:1961-2005`（HEAD）、DNS 明细域名 `docs/release/0.0.64/RELEASE.md:21-28`、路由申请日志（`NetBirdVpnExtensionAbility.ets:8102`）；ets/core 源码 grep `trace log`/`traceLog`/`RefreshWireGuardStats` 0 命中 | 缺 trace 开关到运行中隧道、退出节点 WireGuard 统计、网络事件后路由计数/对端状态摘要；core API 见 C13。`n2h_collector.rs` 内部有 wg stats 读取，但默认关闭、非产品日志面。 |
| I7 | ios v0.4.2 | Release builds report the correct NetBird core version in the app (#239, #241) | 应用层/构建（核心版本派生） | 未实现 | 待核 | 关于页仅显示应用版本：`client/entry/src/main/ets/pages/Index.ets:3059-3064,7171-7182`；core 版本是静态常量 `client/core/src/grpc.rs:124`；无 build-go-lib | 上游修复 Go 子模块版本派生并嵌入 App；本仓 core 版本静态、About 未展示 core 版本。是否需要展示/如何展示由产品定。 |
| I8 | ios v0.4.2 | Bug reports and feature requests now point to netbird Discussions (#245) | 应用层（文档/入口） | 未实现 | 对等已有（无应用行为） | 客户端源码 grep `discussions`/`bug report`/`反馈` 0 命中；`README.md:73-74` 只列上游仓库/议题 | 提交仅改上游 README；不构成客户端功能差异。 |
| I9 | ios v0.4.3 | On some iOS 15 devices the VPN stayed offline although Wi-Fi and cellular worked. When iOS reports no network there, the app now checks the network interfaces itself and keeps re-checking until a network appears (#271, #272) | 应用层（iOS 15 NWPathMonitor 兜底） | 未实现 | 平台不适用 | 本仓用 HarmonyOS `createNetConnection()` 的 `netLost`/`netAvailable`/`netCapabilitiesChange`（`NetBirdVpnExtensionAbility.ets:1898-1922`），无 NWPathMonitor | 依赖 iOS 15 `NWPathMonitor` 错误报告 unsatisfied；HarmonyOS 网络事件机制不同，且本仓已有切换恢复（I1）。 |
| I10 | ios v0.4.3 | During a Management or Signal outage new connections are no longer held back while peers and routes still work (#270) | 应用层（iOS `reasserting` 语义） | 未实现 | 平台不适用 | 本仓无 reasserting 机制；网络可用性门控只按 `netLost`/`netAvailable`（`NetBirdPhysicalNetworkPolicy.ets:6-22`；VPE `1944-1947`） | iOS 的 `NEPacketTunnelProvider.reasserting` 会阻塞新流；HarmonyOS 无对应状态。管理/Signal 中断下本仓的实际行为本轮未单独验证。 |
| I11 | ios v0.4.4 | Show the login page as soon as the login URL is ready (#265) | 应用层（登录 UI 观察） | 已实现 | 对等已有 | `client/entry/src/main/ets/pages/Index.ets:4149-4157` 等 `begin` 返回 URL 后立即 `accountLoginOpen = true`；无状态轮询等待 | 与 iOS 修复「不转发 adapter 变更导致等下一次状态轮询」同类问题；本仓路径直接由 `begin` 完成触发。 |
| I12 | ios v0.4.4 | Ignore results of stopped login attempts (#274) | 应用层（登录并发） | 已实现 | 对等已有 | `client/entry/src/main/ets/login/NetBirdAccountLogin.ets:380-388,396-410,413-415` generation 校验和取消；`Index.ets:4273-4286` 取消清理 | 被替换/取消的登录结果不会清当前认证、关浏览器或启动 VPN；本仓用 generation + busy 闸门。 |
| I13 | ios v0.4.5 | Fix the connection staying at "Connecting…" until the device is restarted, which happened when the tunnel extension had been started by a status poll while disconnected and was then killed (#277) | 应用层（iOS NE 扩展生命周期） | 未实现 | 平台不适用 | 本仓只有 VPN extension（`module.json5:67-73`），无 iOS `fetchData` 状态轮询唤醒扩展的机制 | 触发条件是 iOS 10s 状态轮询启动已停止的扩展再被杀；HarmonyOS 扩展生命周期不同。 |
| I14 | ios v0.4.5 | Apply tunnel network settings once for a batch of route changes instead of once per route, and skip unchanged settings, so the tunnel is reconfigured far fewer times after connecting (#233) | 应用层（iOS `setTunnelNetworkSettings` 合并） | 未实现 | 平台不适用 | `docs/route-selection.md:32`：HarmonyOS VpnConnection 只有 `create`/`destroy`，不能就地更新；申请按最新 id 合并（`docs/route-selection.md:17,30`） | iOS 可在一连接内重复 `setTunnelNetworkSettings`；本仓路由变化需受控重建，无逐路由就地 apply 的对应问题。 |
| I15 | ios v0.4.5 | Build the Go core with the Go toolchain pinned in `go.mod` instead of the oldest matching release, so the app ships the runtime and standard library fixes of the later patch releases (#275) | 应用层（构建/Go 工具链） | 未实现 | 平台不适用 | 同 A2：无 Go 构建链（`analysis-leftovers.md:25`；grep `GOTOOLCHAIN`/`gomobile` 0） | iOS Go 工具链与 stdlib 修复；本仓 Rust core。 |
| I16 | ios v0.4.5 | Scope the build-upload concurrency group to the calling workflow (#240)（note 未写） | 应用层（CI） | 未实现 | 平台不适用 | 主仓无 `.github/` 工作流 | GitHub Actions 并发组；非客户端行为。 |
| I17 | ios v0.4.6 | Lock the Disable IPv6 and Force Relay switches under an MDM policy (#279) | 应用层（MDM/设置锁定） | 未实现 | 平台不适用 | ets/core 源码 grep `mdm` 0 命中；`analysis-leftovers.md:134`；本仓无 forceRelay 模式（`client/core/src/peer_conn.rs:3127` 注释） | 依赖 iOS MDM 托管配置；HarmonyOS 无 MDM 通道。 |

说明：iOS 的纯 submodule bump 提交 #258、#273、#278 的 core 行为已分别并入 v0.4.2、v0.4.3、v0.4.5 的「From the NetBird core」小节（见 C15-C30），不另设应用行；iOS #280 的 core 部分见 C10。

### 2.3 内嵌 core 变化（全部转 core 域判定）

| 编号 | 来源 | 条目 | 变化归属 | 本仓现状 | 判定 | 证据 | 备注 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| C1 | android v0.6.4 / ios v0.4.3 | DNS works on very slow links: a late answer from the first upstream server is no longer dropped when the next one is tried | 内嵌 core | 未验证 | 转 core 域判定 | core 域（未判定）；域线索 `client/core/src/dns_runtime.rs`、`dns_upstream.rs` | core 在慢链路下保留首个上游的迟到答案（#8643）。 |
| C2 | android v0.6.4 / ios v0.4.3 | A peer connection that falls back from direct to relay after a handshake timeout is monitored again, so it recovers if the relay connection drops too | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `client/core/src/peer_conn.rs`、`wg_device.rs` | core 在 ICE 握手超时转中继后重启 WireGuard watcher（#8544）。 |
| C3 | android v0.6.4 / ios v0.4.3 | Access policy changes are applied reliably, also when the same rule is sent more than once | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索：本仓不消费 firewall/ACL（`analysis-leftovers.md:130`） | core 修复防火墙配置哈希在同规则重复时忽略（#8450）；是否与本仓路由/ACL 策略相关交 core 域。 |
| C4 | android v0.6.4 | After an outage the Signal connection no longer waits without limit to register: the attempt is retried after 10 seconds, and registration also completes behind proxies that hold back the response headers until the first message | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `client/core/src/signal.rs` | core Signal 注册失败 10s 后重试；代理延迟响应头下注册可完成。 |
| C5 | android v0.6.4 | A relay dialed by IP address over WebSocket now receives its hostname in the Host header, so relays behind a load balancer that routes on Host connect without a fallback delay | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `relay_client.rs` | core relay WebSocket 按 IP 拨号时 Host 头填写主机名。 |
| C6 | android v0.6.4 | Highly available routes move between routing peers less often: a routing peer that drops from direct to relay keeps the route for a grace period, and a switch for latency needs a clear, measured gain | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `route_selector.rs`、`connector.rs` | core HA 选路增加中继切换 grace 与延迟切换门槛（#7689 后续）。 |
| C7 | android v0.6.4 | A peer that leaves the network is removed from the interface also while its lazy connection is idle | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `wg_device.rs`、`connector.rs` | core 懒连接空闲期间 peer 离网也从接口移除。 |
| C8 | android v0.6.3/v0.6.4（#303 提交） | Bump the netbird submodule to the extraIFaceBlackList merge（note 未写 core 侧） | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `client/mdm`/接口候选过滤（本仓不消费 MDM） | core 增加 `extraIFaceBlackList` MDM 键，按前缀过滤本地接口候选（#8603）。 |
| C9 | android v0.6.5（#310 提交） | Bump the netbird submodule to the MDM network overrides merge（note 未写 core 侧） | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `client/mdm`、`client/android/preferences.go` | core #8708 新增网络/SSH/forceRelay/桌面 MDM 策略键与 forceRelay profile/CLI；MDM 通道在本仓不适用（`analysis-leftovers.md:134`），仍交 core 域。 |
| C10 | android v0.6.5（#311 提交）/ ios v0.4.6（#280） | Bump netbird-core to main with ML-KEM (#280)（android note 未写 core 部分） | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `shared/signal`、WireGuard PSK 路径 | core 增加 ML-KEM post-quantum 交换（#7098）及 iOS transport 修复（#8891）。 |
| C11 | android v0.6.3/v0.6.4（#301 提交） | Bump the netbird submodule and fix the WireGuard socket directory flag (#301)（note 未写） | 内嵌 core | 未验证 | 转 core 域判定 | core 域；输入未能定位具体 core diff | 提交说明：core 把 WireGuard socket 目录标志指向 forked ipc 包；细节未核实。 |
| C12 | ios v0.4.2（#259 提交） | Pin netbird core to the login check fix（note 未写 core 侧） | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `management.rs`/`connector.rs` 的 `is_login_needed` | core #8202：`IsLoginRequired` 的网络失败不再被读成需要登录，凭据保留。 |
| C13 | ios v0.4.2（#262 提交） | Moves netbird-core to the commit with RefreshWireGuardStats（note 未写 core 侧） | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `wg_device.rs`/对端统计 | core 新增对端 WireGuard 统计刷新 API，供 trace 日志使用。 |
| C14 | ios v0.4.2（#235 提交） | Update core with ICE expiry and shutdown fixes; reject retired ICE endpoint publication（note 未写） | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `ice_session.rs`/`connector.rs` | #235 提交描述中的 core 侧修复；与 v0.4.2 core 小节部分条目相关，细节未核实。 |
| C15 | ios v0.4.2 | Peer connections recover faster and more reliably after a network change | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core 0.78.0→0.81.1。 |
| C16 | ios v0.4.2 | Disconnecting is faster: the tunnel no longer waits for a timeout on every stop | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core。 |
| C17 | ios v0.4.2 | Fewer background threads during reconnection storms, so the app stays responsive | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core。 |
| C18 | ios v0.4.2 | Routes with high availability stay up while a routing peer switches between relay and direct connection | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core。 |
| C19 | ios v0.4.2 | One unreachable relay no longer disrupts connections through the other relays | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core。 |
| C20 | ios v0.4.2 | Fixes for reconnecting to the signal server, including a shutdown deadlock | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core。 |
| C21 | ios v0.4.2 | Updated WireGuard and QUIC libraries | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core。 |
| C22 | ios v0.4.2 | Certificates from the compromised eMudhra CA are no longer trusted | 内嵌 core | 未验证 | 转 core 域判定 | core 域 | v0.4.2 core；本仓 TLS 是 rustls + 随包 CA，是否存在同等信任规则交 core 域。 |
| C23 | ios v0.4.5 | Fix DNS on iOS when the fallback resolver refuses the client: the client now fails over to the next upstream on an Extended DNS Error "Prohibited" answer, and the iOS DNS fallback includes Cloudflare and Google next to Quad9 | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `dns_runtime.rs`/`dns_upstream.rs` | core 在 EDE 18（Prohibited）时故障转移；iOS 物理 DNS fallback 列表扩展。 |
| C24 | ios v0.4.5 | Announce iOS route prefixes once per network map update instead of once per static route | 内嵌 core | 未验证 | 转 core 域判定 | core 域；仅为 iOS systemops 路径 | iOS 路由公告合并；HarmonyOS 壳以整份 VpnConfig 提交，转 core 域确认。 |
| C25 | ios v0.4.5 | Fix peers staying disconnected until a restart after a network outage longer than 30 minutes, when the client did not reconnect to Signal | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `signal.rs`/`connector.rs` | core 修复 30 分钟以上断网后 Signal 未重连导致 peer 一直断开。 |
| C26 | ios v0.4.5 | Fix relay connections stuck dead after an early disconnect | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `relay_client.rs`/`connector.rs` | core relay 早断链后连接假死。 |
| C27 | ios v0.4.5 | Add a timeout to relay writes, so a write on a silently dead network no longer hangs | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `relay_client.rs`（本仓已有写超时线索） | core relay 写超时；转 core 域复核。 |
| C28 | ios v0.4.5 | Skip routed IPv6 prefixes in a peer's allowed IPs when the interface has no IPv6 overlay address | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `network_map.rs`/`wg_device.rs` | 无 IPv6 overlay 时跳过 peer allowed IPs 中的 v6 路由前缀。 |
| C29 | ios v0.4.5 | Add MDM keys that override network settings, such as force relay, disable DNS, disable IPv6 and block LAN access | 内嵌 core | 未验证 | 转 core 域判定 | core 域；`analysis-leftovers.md:134`（本仓无 MDM 通道） | core MDM 网络覆盖键；本仓 MDM 通道不适用，仍交 core 域。 |
| C30 | ios v0.4.5 | Support authenticating to Signal and Relay with Management-signed peer tokens, used when the server has peer authentication enabled | 内嵌 core | 未验证 | 转 core 域判定 | core 域；域线索 `peer_auth.rs`（本仓已有 peer-auth 实现线索，默认关） | core Signal/Relay peer token 认证；转 core 域复核。 |

## 3. 按版本的小结

### Android
- **v0.6.3**：只有 git tag、无 release note，与 v0.6.4 同 core `e1b317a4`；含 #301（WireGuard socket 目录标志，core 域）、#303 extraIFaceBlackList、#295 Rosenpass 弃用提示、#291 私有构建 app ID，#305 Go 绑定工具链修复。用户可见变化全在 Android 平台/MDM/Go 构建；对本仓没有壳层必须跟进项，core 侧待 core 域判定。
- **v0.6.4**：正式 release，app 侧仍是 Android 平台项（32 位启动修复、EMM 黑名单键、Rosenpass 弃用提示、私有构建 app ID、版本号工作流）；core 从 0.80.0+01185ba3 到 0.83.2+e1b317a4，7 条 core 修复（DNS 慢链路、直连转中继监视、ACL 重复规则、Signal 注册重试、relay Host 头、HA 路由稳定、懒连接离网清理）。对本仓：壳层无新增缺口，core 转 core 域；#307 版本号工作流 note 未写但属 CI。
- **v0.6.5**：app 为横屏 sheet、手机 180° 竖屏、对话框同步、Android TV D-pad、MDM 网络覆盖键、ML-KEM MDM 键；core 经 07b02bc 到 1cbd780b，新增 MDM 网络覆盖/forceRelay/SSH/桌面键与 ML-KEM，release note 无 core 小节。对本仓：app 变化均属 Android/MDM/TV 平台；两项 core 变化转 core 域；最新 core 比 v0.85.2 少 8。

### iOS
- **v0.4.2**：最大用户变化是 Wi-Fi/蜂窝/SIM 切换自动恢复、Control Center/widget/Shortcut 修复、网络中断不再误报登录、登录成功自动关页并连接、Rosenpass 弃用提示和隧道日志增强；core 0.78.0→0.81.1 有 8 条。对本仓：网络恢复、登录成功关闭/自动连接、网络失败非登录失效均已具备；Control Center/widget 不适用；Rosenpass 无设置；诊断日志是唯一「建议跟进」（部分）。
- **v0.4.3**（prerelease）：iOS 15 NWPathMonitor 兜底（重新检查接口并 1s 起指数退避）以及 reasserting 只在无网络时抬高；core 0.82.0+772d0b86→0.83.1+72d4da4a 的 3 条（DNS 慢链路、直连转中继监视、ACL 重复规则）。对本仓：iOS 机制不适用，3 条 core 转 core 域；v0.4.4 同 core。
- **v0.4.4**：登录页在 URL 就绪时立即显示（不再等状态轮询）、忽略已停止/被替换登录尝试的结果。对本仓：两项均已实现（`begin` 后立即打开 WebView；generation + busy 取消），无新增缺口，无 core 变化。
- **v0.4.5**：修复状态轮询唤醒已停止扩展导致卡 Connected、路由设置按批合并（iOS 侧）、Go 工具链固定；core 0.83.1+72d4da4a→0.84.1+6219d955 的 8 条（EDE Prohibited DNS 故障转移、iOS 路由公告合并、30 分钟断网后 Signal 重连、relay 假死/写超时、无 v6 overlay 时跳过 v6 前缀、MDM 网络键、Signal/Relay peer token 认证）。对本仓：前两条是 iOS 机制；core 8 条全部转 core 域，其中 peer-auth/MDM 与本仓已有线索相关，但不在本表替 core 判定。
- **v0.4.6**：MDM 下锁定 Disable IPv6 / Force Relay 开关；core 升级到 ML-KEM（含 iOS transport 修复）。对本仓：MDM 不适用；core ML-KEM 转 core 域；core 与 v0.85.2 分叉（少 8 多 4），已接近最新。

## 4. 建议跟进清单（按价值排序）

1. **补强隧道诊断日志（对应 I6 / ios v0.4.2 #262）**
   - **要做什么**：在现有网络事件、路由申请、DNS 明细日志之上，补「网络事件后的路由数量/变化、DNS 配置、对端连接方式与退出节点状态」摘要，并评估提供运行中可切换的 trace 开关与退出节点 WireGuard 握手/流量统计。
   - **落在哪**：壳层 ArkTS 为主（`NetBirdVpnExtensionAbility.ets` 的日志写入、`Index.ets` 的诊断展示/导出）；若需要对端 WireGuard 统计，由 core 增加统计字段/API。
   - **验收怎么算**：Wi-Fi↔蜂窝切换或断网恢复后，导出的 VPN 日志能同时看到事件来源/action、路由计数与变化、DNS 列表、对端/退出节点状态；打开 trace 后无需重连即出现新增行（若实现）；日志不出现凭据、密钥或 token。

（本轮其余应用层变化没有达到「建议跟进」：已对等 6 项，平台不适用 18 项，待核 3 项，内嵌 core 转 core 域 30 项。）

## 5. 未核实项

- **工作区并行改动未纳入结论**：`protected_dns.rs`、`socket_supply.rs`、`connector.rs`、`NetBirdConnector.ets`、`NetBirdVpnExtensionAbility.ets`、`NetBirdReconnectPolicy.ets`、`Index.ets`、selfcheck 等有未提交改动；本表按 HEAD `bd98899`。其中 VPE/Connector 的网络切换 DNS 刷新、protected DNS 重建等可能增强 I1/I6 与 C1/C23 相关行为，未按工作区内容判定。
- **C11（#301 WireGuard socket 目录标志）**：输入只给出子模块 bump，未能在 core diff 中定位该 flag 的具体改动；仅按提交说明记录。
- **C14（#235 ICE expiry/shutdown、retired ICE endpoint publication）**：核心小节只给高层条目，未逐项核实具体提交与行为。
- **所有 core 行**：未在本仓 Rust core 中逐条核对（按任务约束只标转 core 域）。
- **I6**：本仓现有日志与 iOS 新增字段是否「完全等价」未逐场景验证；产品侧 trace 开关、退出节点 WireGuard 统计、调试包均未见实现（`our-client-inventory-0.0.64.md` 记录调试包未实现）；`n2h_collector.rs` 的内部 wg stats 读取默认关闭、不属于产品日志面。
- **I7**：上游修的是 Go 子模块版本派生并在 App 中报告 core 版本；HarmonyOS 是否需要在关于页展示 core 版本未定，当前只显示应用版本。
- **A10**：HarmonyOS 真机是否支持 180° 反向竖屏未实测；本仓仅确认没有 Android 式方向锁。
- **MDM 相关项**：按既有分析文档「HarmonyOS 无 MDM 通道」记为平台不适用，本轮未重新调查 HarmonyOS MDM Kit 是否存在等价托管配置能力。
- **I9/I10/I13/I14**：按平台机制差异记为平台不适用，未在 HarmonyOS 复现对应场景；I10 所述管理/Signal 中断下新连接行为也未单独验证。
- **I1**：网络切换恢复有代码和既有发布记录支持，本轮未做真机复测。
- **I3**：core 登录判定（`is_login_needed`）有测试证据；iOS 的「旧断开重放」具体形状未逐路径核对（本仓 core 进程内结构不同）。
- **A9**：附加行为「无认证界面时取消续期」由本仓 generation/取消路径覆盖，未动态构造无界面场景验证。
