# 认证 / 登录 / 会话 / PKCE / 设备授权 / 多 Profile / 桌面 IPC / daemon.proto —— 上游 v0.81.4→v0.84.0 对照评估

> 只读分析。范围：`client/internal/auth`、`client/internal/profilemanager`、`client/internal/ipcauth`、`client/server`、`client/cmd`（auth/login/profile/session 部分）、`client/proto/daemon.proto`，以及 `management/` 对 Login/ExtendAuthSession/Logout/PKCE/DeviceAuthorizationFlow 的处理。
> 基线：本仓 HEAD `95615e2`（0.0.59），协议 pin `7e791d3e`（v0.81.4）。上游证据目录：`artifacts/upstream-eval-2026-11-30/netbird`（独立克隆，未触碰 submodule）。
> 分类口径见任务书；每条结论都有「上游 file:line/hunk」+「本仓 file:line」。
>
> **证据口径提醒**：本区间所有 tag 都在 `release-X.Y` 分支上，`git log A..B` 可能为空；本文一律用 `git diff <tagA> <tagB> -- path` / `git show <tag>:path` 取代码状态，用 `commits-v*.tsv` 归属版本。

## 0. 三行结论

1. **登录/会话/PKCE/注销的 wire 形态在本区间没有破坏性变化**：6 个在用 rpc（Login/Sync/GetServerKey/GetPKCEAuthorizationFlow/Logout/ExtendAuthSession）的请求与响应字段、错误码集合都保持兼容；`management.proto` 只新增可选字段（无删除、无必填）。
2. **唯一「必跟进」是 0.84.0 的 peer auth（Signal/Relay 用 Management 签发的 Ed25519 token + proof 认证，#8493）**：默认关闭，但一旦运维按官方升级文档打开 `--peer-auth-required`，本仓客户端会被 Signal/Relay 直接拒绝（Management 登录仍成功），隧道整体不可用；本仓既不发 `authPubKey` 也不做 proof。
3. 多 Profile（owners/ClaimProfile/migration）、桌面 IPC 鉴权（ipcauth）、daemon.proto 的 ClaimProfile/RespondApproval/VNC 全部是 **桌面守护进程专属**，本仓（Rust core + ArkTS 壳、无 daemon、单身份）不适用；另有 1 条「建议跟进」是会话过期后的重登语义（本仓把 Sync 阶段的 PermissionDenied 归成 `auth` 而不是 `needs-login`）。

分类计数（按 §1 总表逐行）：**必跟进 1**（条件性：仅在启用 peer auth 的部署上致命）· **建议跟进 1** · **可选 2** · **不适用 23** · 待核项 8（见 §6）。

---

## 1. 总表

### A. 认证 / 登录 / 会话 / PKCE（本仓会走的线）

| # | 上游变更 | 版本 / PR | 影响面 | 本仓对应 | 分类 | 证据（上游 / 本仓） | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A1 | Signal/Relay 改用 **Management 签发的 Ed25519 token + 客户端 proof**：`LoginRequest.PeerKeys.authPubKey(3)` 上行；`NetbirdConfig.authToken(7)` 下行；Signal/Relay 校验 token 绑定 WG 公钥 + auth 公钥 | **v0.84.0** #8493（`4575acbf`） | 登录线协议（新增可选字段）+ Signal/Relay 认证；**启用 `--peer-auth-required` 后本仓被拒** | 不发 authPubKey：`client/core/src/grpc.rs:645-655`；不读 authToken：`network_map.rs:421-440`；Signal 注册无 auth 元数据：`signal.rs:545`；Relay 用 legacy HMAC token：`relay_client.rs` + `network_map.rs` relay.tokenPayload | **必跟进（条件性）** | 上游 `management/internals/shared/grpc/peer_auth.go:16-47`（无 authPubKey → 发 legacy token）、`token_mgr.go:163-168`（`GenerateAuthToken` 无 key 时返回 nil）、`signal/server/peer_auth.go:100-118`（Required 且无凭据 → `errPeerAuthRequired`）、`release-v0.84.0.md:67-82`（默认关；第 3 步 `--peer-auth-required` 才是硬拒绝） | 二选一：①实现 `authKey` 生成/持久化 + Login 上报 + Signal/Relay proof（跨 signal/relay 两域，工作量大）；②明确「不支持 peer auth required」写进兼容性/部署文档，并在连接失败文案里给出可诊断理由。**默认部署（未开 peer auth）零影响** |
| A2 | iOS `IsLoginRequired`：**传输失败不再当作「需要登录」**，不生成/不覆盖本地凭据；shared mgmt client 断线时改为每次重拨（`login()` 无连接返回 `codes.Unavailable`） | **v0.83.0** #8202（`4e266e35`） | 登录判定 / 凭据保留 | 本仓判定只看 status 码：`is_login_needed` = 3 或 7（`grpc.rs:313-315`）；网络/超时进入可重试分支（`connector.rs:7369-7400`）；每次 attempt 重新 dial（`connector.rs:7316-7326`）；壳层只在「本地 device config 缺失/非法」才判 needs-login（`NetBirdVpnExtensionAbility.ets:2727-2752`） | **不适用（已等价）** | 上游 `client/ios/NetBirdSDK/client.go`（`isLoginRequired`/`isLoginTransportError`）、`shared/management/client/grpc.go:592-596`；本仓 `grpc.rs:313-315`、`connector.rs:7217-7260, 7369-7400` | 无。若要更严格，可把「本地凭据损坏」与「传输失败」在 UI 上再分一档（非本区间驱动） |
| A3 | PKCE 回调端口：`isRedirectURLPortUsed` 增加 **bind 探测**（端口被 outbound 连接占用时也要跳过），回调监听地址走 `callbackListenAddr` | **v0.84.0** #8712（`832070588`） | 桌面客户端自己起的 loopback HTTP 回调服务器 | 本仓 PKCE 不在 Rust 侧监听端口：壳层从 `redirect_urls` 里挑一个合法项（`NetBirdAccountLogin.ets:126-137`），由 ArkWeb `onLoadIntercept` 截获回调（`NetBirdAccountWebView.ets:53,170`） | **不适用** | 上游 `client/internal/auth/pkce_flow.go:218, 394-425`；本仓 `NetBirdAccountLogin.ets:132-137`、`NetBirdAccountWebView.ets:53,170`、`account_auth.rs:245-288`（只透传 ProviderConfig） | 无 |
| A4 | `sessionwatch.StatusRecorder.PublishEvent` 签名改为返回 bool（供 VNC 审批复用），告警阈值/语义不变 | **v0.84.0** #6170（`5d1f9421`） | 桌面会话到期告警 | 本仓无 watcher：会话期限只做 3-state 发布（`connector.rs:381-420, 5061-5065`），壳层自行展示/发起延长 | **不适用** | 上游 `client/internal/auth/sessionwatch/watcher.go:90-104`；本仓 `account_auth.rs:527-541`、`connector.rs:381-420` | 无 |
| A5 | 服务端 Login 处理：新增「先读 settings」、`PeerLogin.AuthPubKey`、`cleanClientString`（去 NUL/非法 UTF-8）、`prepareLoginResponse` 注入 authToken | **v0.84.0** #8493（`4575acbf`） | 登录处理（服务端） | 本仓 Login 请求形态不变、响应多出的未知字段被 prost 跳过；错误码映射 `mapError` **未改**（`Unauthenticated/Unauthorized/PermissionDenied → 7`） | **不适用（无破坏）** | 上游 `management/internals/shared/grpc/server.go:693-770`（settings+AuthPubKey）、`:887-910`（authToken）、`:586-660`（extractPeerMeta/cleanClientString）、`:561-589`（mapError）；本仓 `grpc.rs:313-315` | 无。**注意 `mapError` 未变是本区间登录流不破的关键**：`peer is not registered` / `no peer auth method provided` 这类 `Unauthenticated` 仍被转成 7，本仓 needs-login 判定因此继续有效 |
| A6 | ExtendAuthSession：handler 与 `ExtendPeerSession` **逐字节未变**（仅调度/注释微调） | — | 会话续期 | 本仓 `grpc.rs:737-790`、`account_auth.rs:553-585`；触发仍是「壳层交互式延长」，无自动续期 | **不适用（无变更）** | `git diff v0.81.4 v0.84.0 -- management/internals/shared/grpc/server.go`（无该 handler hunk）、`management/server/peer.go:1481-1540`（含 v0.81.4 同文） | 无 |
| A7 | Logout：handler 未变；`NotFound` 仍是「peer 已不在」 | — | 注销 | 本仓已按 NotFound=成功处理：`connector.rs:6934-6965`（status 5 → `peer-already-gone`），单次、无重试 | **不适用（已对齐）** | 上游 `management/internals/shared/grpc/server.go:1277-1312`；本仓 `connector.rs:6952-6961` | 无 |
| A8 | 注销/切 profile 时**清空 pending auth flow**（`clearPendingAuthFlows` + flow generation），避免旧 flow 的 token 落进新会话 | **v0.83.0** #7407（`2d3c816a`） | 注销后状态清理 | 本仓无 profile 切换；SSO 面是模态，导航/取消会 `cancelAccountLogin()`（`Index.ets:4108-4121`、`:7666-7670`），但 `performLogout()`（`Index.ets:4470-4500`）本身不 cancel 进行中的 login/extend | **可选（低风险，待核）** | 上游 `client/server/server.go:1517-1535`；本仓 `Index.ets:4460-4500, 4108-4121` | 若允许「登录中注销」或将来做后台登录：注销时显式 `accountLoginController.cancel()`；当前模态交互下不易触发 |
| A9 | `--extend` 不能与 `--setup-key` 同用；`login --config` 移除；`--setup-key` 等改为子命令 flag | **v0.84.0** #6170 系列 CLI 收敛 | CLI 参数 | 本仓无 CLI；`account_extend` NAPI 只收 `{config, jwt}`（`account_auth.rs:474-496, 590-600`） | **不适用** | `release-v0.84.0.md:9-19`、`client/cmd/login.go` diff | 无 |
| A10 | 会话过期判定的服务端调度修复（过期任务关闭/跳过重扫/账号消失时取消） | **v0.82.0** #8218/#8287、**v0.83.0** #8521 | 服务端过期任务 | 本仓只消费 `sessionExpiresAt` 3-state；服务端编码 `encodeSessionExpiresAt` 未变（`conversion.go` 无 diff） | **不适用** | `management/server/user.go:1227-1300`、`management/server/peer.go:1847-1900`；本仓 `grpc.rs:608-620`、`account_auth.rs:527-541` | 无 |
| A11 | 会话过期后的重登语义：**Login 与 Sync 两条路径上的 `PermissionDenied(7)` 都进 `StatusNeedsLogin`**（上游 0.81.4 起既有；本区间 #8382 把过期判定扩展到所有建图路径，命中面变大） | 既有行为（非本区间新增）；#8382 = **v0.84.0** | 会话过期 → 交互式重登 | Login 路径已对（`connector.rs:7237-7246` → `needs-login`）；**Sync 路径归成 `auth`**（`sync.rs:394-395` → `connector.rs:7430-7440`），壳层文案「设备未注册或 Setup Key 无效」（`NetBirdUiModel.ets:1423-1425`）、无登录入口（`Index.ets:3564-3566`） | **建议跟进** | 上游 `client/internal/connect.go:278,407,582`；本仓 `sync.rs:394-395`、`connector.rs:7430-7440`、`NetBirdUiModel.ets:1423-1425`、`Index.ets:3564-3566` | 见 §5：把 Sync 阶段 7 映射到 `needs-login`，但保留 setup-key 模式下「无效 key」仍为 `auth`（需人工决定） |

### B. 多 Profile / 桌面 IPC 鉴权 / daemon.proto

| # | 上游变更 | 版本 / PR | 影响面 | 本仓对应 | 分类 | 证据（上游 / 本仓） | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| B1 | **Profile ownership + daemon IPC 鉴权**（正式 breaking change）：profile 带 owner、RPC 按内核验证的调用者身份授权、`Username` 字段改为忽略、旧 per-user 目录迁移 | **v0.83.0** #7407（`2d3c816a`） | 桌面多用户 / 守护进程访问控制 | 本仓无 daemon、无 profile：壳层只持有一个 device config（`NetBirdVpnExtensionAbility.ets:2719-2748`），`config.rs` 是纯 WG 配置模型 | **不适用** | 上游 `client/internal/ipcauth/{identity,authz_level,authz_gate,methods}.go`、`client/internal/profilemanager/{profilemanager,service,migration}.go`、`client/server/server.go:1364-1400`（`callerIdentity`）；**mobile 先例**：`ipcauth/identity.go:46-66` `ProfileOwnershipDisabled()` 对 android/ios 直接返回 true（"app 是唯一调用者，平台沙箱已隔离"）；本仓 `config.rs:76-105`、`Index.ets:2719-2748` | 无。**建议把 upstream 的 mobile 豁免当作本仓「不需要 ownership」的权威依据**写进后续评估 |
| B2 | daemon.proto：新增 `rpc ClaimProfile` + `Profile.owners(4)` | **v0.83.0** #7407 | 桌面 daemon API | 本仓不引入 daemon.proto（`client/core/proto/` 只有 management/signalexchange） | **不适用** | 上游 `client/proto/daemon.proto`（ClaimProfile/ClaimProfileRequest/ClaimProfileResponse/Profile.owners）、`client/server/server.go:2722-2780` | 无 |
| B3 | daemon.proto：`rpc RespondApproval` + `VNC*` 消息 + `FullStatus.vncServerState(12)` + `SystemEvent.Category.APPROVAL(5)` + `LoginRequest.serverVNCAllowed(44)/disableVNCApproval(45)` + `GetConfigResponse`/`SetConfigRequest` 对应字段 | **v0.84.0** #6170（`5d1f9421`） | VNC 审批（桌面 UI ↔ daemon） | 本仓无 VNC、无 daemon API | **不适用** | 上游 `client/proto/daemon.proto` diff（+65 行）、`client/server/vnc_gate.go` | 无。列表保留在此，供「VNC 相关一律不适用」的口径核对 |
| B4 | ClaimProfile 可在 profiles 被禁用时使用；ClaimProfile 仅 root/管理员（`AuthzLevelPrivileged`） | **v0.84.0** #8677（`e47d1ef2`） | 桌面 profile 认领 | 同上 | **不适用** | 上游 `client/internal/ipcauth/methods.go:130-140`、`client/server/server.go:2722-2780` | 无 |
| B5 | ipcauth 方法策略表（4 级：identified / profile owner / session holder / privileged），Login/Logout/SwitchProfile 需要 session holder 或 profile owner | **v0.83.0** #7407 | 桌面 RPC 授权 | 本仓不适用（且 android/ios 关闭 ownership） | **不适用** | 上游 `client/internal/ipcauth/authz_level.go:13-30`、`methods.go:68-160`、`authz_gate.go:36-90` | 无 |

### C. 网络图里与「登录过期」相关的字段

| # | 上游变更 | 版本 / PR | 影响面 | 本仓对应 | 分类 | 证据（上游 / 本仓） | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| C1 | `PeerCompact.login_expired(15)`；登录过期 peer 在 components/envelope 建图路径上被识别/裁剪 | **v0.84.0** #8382（`cb5b630b`） | components 线格式 | 本仓不发 `PeerCapabilityComponentNetworkMap`、`syncMessageVersion=0`，管理端始终回 legacy `NetworkMap`（本仓读到 envelope 会显式报错）：`grpc.rs:817-831`、`sync.rs:51-61,140-152` | **不适用** | 上游 `shared/management/proto/management.proto`（PeerCompact.login_expired）、`management/internals/shared/grpc/server.go:994-1026`（按 min 版本分流）；本仓同上 | 无。**另一域（networkmap/sync）已覆盖 components；本条只确认 auth 语义不会经 legacy 路径泄漏到本仓** |
| C2 | 过期 peer 不再列进 offline peers（release note 措辞） | **v0.84.0** #8382 | legacy `NetworkMap.offlinePeers`（本仓**会**读，`network_map.rs:385-416`） | 静态核对：legacy 构建仍把过期 peer 放进 `OfflinePeers`（`management/server/types/legacynmap/networkmap_components.go:193`），与 0.81.4 相同；本仓无改动必要 | **不适用（本仓路径未变）** | 上游 `legacynmap/networkmap_components.go:143-193, 443-454`；本仓 `network_map.rs:385-416` | 无。实际 payload 未跑 0.84 服务端验证，见 §6 U2 |
| C3 | `NetworkMap.vncAuth(14)` + `RuleProtocol.NETBIRD_VNC(7)` | **v0.84.0** #6170 | 网络图（VNC 授权） | 本仓不读该字段（只读 7 个字段） | **不适用** | 上游 `management.proto` diff、`management/internals/shared/grpc/conversion.go:207-218`；本仓 `network_map.rs:385-416` | 无 |
| C4 | `PeerSystemMeta.sysHardwareUUID(21)`：客户端上报，管理端新增列 | **v0.84.0** #8541（`5edc2657`） | 身份元数据 | 本仓留空（`..Default::default()`） | **可选** | 上游 `shared/management/client/grpc.go:1062`、`management/internals/shared/grpc/server.go:586-660`；本仓 `grpc.rs:817-831` | 无互通影响；若将来要上报设备 UUID，加一个字段即可 |
| C5 | `Flags.serverVNCAllowed(18)`（客户端上报是否允许 VNC 服务端） | **v0.84.0** #6170 | meta flags | 本仓留 false | **不适用** | 上游 `management.proto` diff；本仓 `grpc.rs:817-831` | 无 |
| C6 | Sync/组件版本协商：`DefaultSyncMessageVersion` 由 Base 改为 Highest（components 默认），协商取 min(server, peer) | **v0.84.0** #8662（`ec572e85`） | Sync 线格式 | 本仓 `syncMessageVersion=0`（Base）→ min=Base → 仍收 legacy 全量 `NetworkMap`（legacy 分支仍在：`server.go:1026` else 分支） | **不适用（本仓仍走 legacy）** | 上游 `shared/management/grpc/sync_message_versions.go:15,58-63`、`management/internals/shared/grpc/server.go:994-1026`；本仓 `grpc.rs:817-831`、`sync.rs:51-61` | 无。若哪天要上 components，是独立增量（现有库已登记为显式不支持） |

### D. 其余认证面（服务端内部 / REST / 其他平台）

| # | 上游变更 | 版本 / PR | 影响面 | 本仓对应 | 分类 | 证据（上游 / 本仓） | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| D1 | peer 连接记录抽到独立表 + liveness 控制器（服务端连接记账；过期时释放连接记录） | **v0.83.0** #8426（`3c996c91`） | 服务端连接生命周期 | 本仓不感知；`ReleaseConnection` 只写连接记录（store），未发现「过期即关 sync 流」的新路径；过期仍以 Sync 时 PermissionDenied 体现 | **不适用** | 上游 `management/internals/controllers/peerliveness/controller/controller.go:136-167`、`management/server/peer.go:89-215`、`management/server/user.go:1282-1300` | 无。是否真的会关流见 §6 U1 |
| D2 | Dashboard 登录事件记录来源 IP/地理位置；PAT last-used 写入节流 | **v0.83.0** #8626（`0695595c`）、PAT 节流 | 管理 REST（dashboard） | 本仓 REST 只是骨架且 mock-only（`management.rs:29-43, 84-87`），生产登录走 gRPC | **不适用** | 上游 `management/server/http/middleware/auth_middleware.go` diff、`management/server/user.go:239-282`；本仓 `lib.rs:47`（REST register 仍是 TODO） | 无 |
| D3 | MCP 客户端 OAuth 2.1 broker（管理端自建授权服务器，仅 `/api/mcp`） | **v0.83.0** #8334/#8335 | Dashboard / MCP，不是 peer 认证 | 无关 | **不适用** | `release-v0.83.0.md:32-38` | 无 |
| D4 | 移除无实际功能的 Admin URL 配置字段 | **v0.82.0** #8267（`b866d158`） | 客户端配置 / CLI | 本仓无该字段（`config.rs` 无 admin url；grep 无命中） | **不适用** | 上游 `client/internal/profilemanager/config.go`、`client/cmd/*` diff；本仓 `config.rs:76-105` | 无 |
| D5 | Login 的 settings 预读 / `CheckPeerMaySync`（流建立后再验一次登录态） | **v0.84.0** #8493/#8426 | 登录/同步失败面 | 本仓只会看到更多可重试的 Internal / 更早的 PermissionDenied；分类未变 | **不适用** | 上游 `management/internals/shared/grpc/server.go:750-768, 342-360`、`management/server/peer.go:1165-1180` | 无 |

---

## 2. 逐条说明（只展开非「不适用」项）

### A1（必跟进，条件性）：peer auth —— Signal/Relay 的 Management 签名 token

**上游做了什么**（v0.84.0，#8493，`4575acbf`）：

1. 客户端在 profile 里持久化一把 **Ed25519 auth key**（`AuthKey`，base64 seed），并在 **Login 的 `PeerKeys.authPubKey(3)`** 上报公钥：
   - `client/internal/profilemanager/config.go`：`AuthKey` 字段 + `EnsureIdentity()` 生成 + `ManagementAuthKeyOption()`；
   - `client/internal/auth/auth.go:69,396`：`mgm.NewClient(..., config.ManagementAuthKeyOption())`；
   - `shared/management/client/grpc.go:654-670`：`Register`/`Login` 都带 `AuthPubKey`。
2. Management 只在**收到公钥时**才签发绑定 token；否则回落到 legacy relay token：
   - `management/internals/shared/grpc/peer_auth.go:16-26` `loginAuthPubKey`（缺失/长度非 32 → 空，"peer then gets legacy Signal and Relay tokens"）；
   - `peer_auth.go:34-47` `relayCredentials`：有 authToken 就不发 relayToken，二者互斥；
   - `token_mgr.go:163-168` `GenerateAuthToken`：无 auth key → `nil`。
3. 客户端把 token 交给 Signal/Relay，并附上**每次调用现签的 proof**：
   - `client/internal/connect.go:439,478-486`（连接时）、`client/internal/engine.go:1148-1175`（每次 Sync 的 `NetbirdConfig.AuthToken` 刷新）；
   - `shared/relay/client/client.go:490+`、`shared/signal/client/auth.go`（proof 生成）。
4. 服务端**默认不校验**：`signal/server/peer_auth.go:37-52` `PeerAuthConfig{Keys, Hostnames, Required, CheckTime}`；`authenticate()`（`:100-118`）对「无凭据」的调用返回 legacy（`required=false`）或 `errPeerAuthRequired`（`required=true`）。Relay 侧用 `--peer-auth-required` 取代 `--auth-secret`。

**对 0.84 服务端的三种部署**：

| 部署 | 本仓今天的行为 | 结论 |
| --- | --- | --- |
| 默认（未配置 signing key） | Login/Sync 正常；拿 legacy relay token；Signal/Relay 不做 peer 校验 | **完全可用** |
| 配了 signing key，但 Signal/Relay 未开 `--peer-auth-required` | Management 因为本仓没发 authPubKey → 仍发 legacy token；Signal/Relay 视本仓为 legacy peer | **完全可用**（release note 明说"Older clients … keep working"） |
| 开了 `--peer-auth-required` | Management 登录成功，但 Signal 注册/Send、Relay 认证被拒（`errPeerAuthRequired`）；本仓没有 proof 能力，**隧道不可用且没有可诊断的原因** | **被拒**（官方升级文档第 3 步） |

**本仓的对应缺口**：
- `grpc.rs:645-655` `build_login_request` 的 `PeerKeys` 只有 `ssh_pub_key`/`wg_pub_key`，且 pin 的 proto 里根本没有字段 3（新增需同时更新 `client/core/proto/management.proto`）。
- `network_map.rs:421-440` `NetbirdConfig::from_proto` 不读 `authToken`；relay 只用 `relay.token_payload/token_signature`。
- `signal.rs:545` 的 `ConnectStream` 只带 peer id 头，无 auth 元数据；`relay_client.rs` 是 legacy HMAC 握手。
- 凭据存储没有 auth key 的位置：`credential.rs:12` 明确「平台安全存储未实现」，`AuthKey` 只能先落壳层的 device config。

**建议动作**：这是一个**产品决策**，不是纯技术缺口：
- 若目标用户只在默认部署上跑 → 写死「不支持 peer-auth-required」并给可诊断错误（现在会被当成 network 失败重试，见 §5）；
- 若有自建用户会开 → 必须做：auth key 生成/持久化 + Login 上报 + `peers_authenticate` 的 proof（`peers_authenticate` 由 `shared/peerauth` 定义：token + hostname + 时间戳 + Ed25519 签名）+ Signal 元数据 + Relay 握手 v2 —— 跨 auth/signal/relay 三个域。

### A2（不适用，已等价）：传输失败 ≠ 需要登录

上游 #8202 修的是 iOS SDK：`IsLoginRequired` 在「有合法 profile 但连不上 management」时返回 false（保留凭据、让 engine 重试），只有本地 key/配置错误或服务器明确判定才返回 true；并且 shared mgmt client 在没有连接时返回 `codes.Unavailable`、由外层每次重拨。

本仓结构上已经是这个语义：
- `grpc.rs:313-315`：needs-login 只看 `InvalidArgument(3)` / `PermissionDenied(7)`；
- `connector.rs:7217-7260`：key-less Login 的 3/7 → `NeedsLogin`；其它（network/timeout/server）→ 走 `:7369-7400` 的可重试分支与退避；
- `connector.rs:7316-7326`：每次 attempt 都 `factory.connect()`（从不复用死连接）；
- 只有本地 device config 缺失/非法才由壳层直接判 `needs-login`（`NetBirdVpnExtensionAbility.ets:2727-2752`），这是本地事实，不是传输失败。

即：上游这次修的「离线误判 + 每轮重拨」在本仓不存在同构缺陷。无需动作。

### A3（不适用）：PKCE 回调端口 bind 修复

上游修的是**桌面客户端自己的 loopback HTTP 回调服务器**：`isRedirectURLPortUsed` 先用 dial 再补 bind 探测，避免「端口被 outbound 连接占用、dial 被拒但 bind 报 EADDRINUSE」。

本仓没有这个结构：PKCE 的 redirect 由 ArkWeb 截获（`NetBirdAccountWebView.ets:53,170`），`NetBirdAccountLogin.ets:126-137` 只是从 `redirect_urls` 里挑第一个通过 `checkRedirectUri` 的（loopback http / 自定义 scheme，不监听）。Rust 侧 `account_auth.rs:245-288` 只把 ProviderConfig 透传给壳层。无需动作。

### A8（可选/待核）：注销时清空 pending auth flow

上游 0.83.0 起，`Logout`/`SwitchProfile` 会 `clearPendingAuthFlows()`（取消等待中的 OAuth 流与 extend 流、bump generation），理由是「flow 只对它开始时的 profile 有效，留着会把结果交给下一个会话的拥有者」（`client/server/server.go:1517-1535`）。

本仓：注销走「扩展进程 ticket → 管理端 Logout → 壳层删本地凭据」（`Index.ets:4460-4500`），`accountLoginController.cancel()` 只在导航/取消/表单关闭时调用（`Index.ets:4108-4121`、`7666-7670`、`6489`）。**没有**在注销路径显式取消「进行中的登录/延长」。

可达性：SSO 面是全屏模态（`Index.ets:8877-8891`），注销入口在设置页；正常交互下两者不重叠。因此标 **可选**，但若将来做后台登录/自动延长，应补上「注销 = cancel 所有 auth 流」。**待核**：是否存在「登录提交中（committing）→ 注销」的 UI 路径（`cancelAccountLogin` 在 `accountLoginCommitting` 时直接 return，`Index.ets:4109-4111`），这条路径如果可达就是真实竞态。

---

## 3. 本仓 vs 上游 0.84.0：逐段语义差异（任务要求的逐段对照）

| 环节 | 上游 0.84.0 | 本仓 | 差异判定 |
| --- | --- | --- | --- |
| 非交互登录 / 重连 | `Auth.Login`：key-less Login →（`isRegistrationNeeded`=7）→ `registerPeer`（setup key / JWT）；`IsLoginRequired` 单独存在 | `connector.rs:7217 login_sequence`：同构（key-less → 7 → register）；交互式登录合并进 `account_auth.rs:384 login_action` | **等价**（本仓少一个独立的 IsLoginRequired 探针，由壳层 setup 流程替代） |
| 登录判定信号 | 3/7 视为需要登录/注册（`auth.go:491-521`） | `grpc.rs:313-315` 同 | **等价** |
| 会话期限编码 | Login/Sync/Extend 均用 3-state `sessionExpiresAt`（unset/0/时间） | `connector.rs:381-420`、`account_auth.rs:527-541` 同 | **等价** |
| 期限来源与告警 | Login/Sync/Extend 更新 → `sessionwatch` 在 T-10min/T-2min 发 SystemEvent，并写 `Status` | 仅把 3-state 发布到状态文档，由壳层展示/发起延长（`NetBirdUiModel.ets:1678+`） | **行为等价、形态不同**（本仓无桌面通知/事件通道；Android 上同样是 UI 行 + 交互式延长） |
| 会话延长触发 | 交互式（UI `RequestExtendAuthSession`），无自动续期 | 交互式（`account_extend` NAPI），无自动续期 | **等价** |
| 登录过期后的重登 | Login 与 Sync 两条路径的 7 都进 `StatusNeedsLogin`（`connect.go:278,407,582`） | Login 路径 → `needs-login`（壳层「需要登录」+ 登录入口）；**Sync 路径 → `Auth`**（`sync.rs:394-395` → `connector.rs:7430-7440`），壳层文案「设备未注册或 Setup Key 无效」（`NetBirdUiModel.ets:1423-1425`），无登录入口 | **差异（建议跟进，见 §5）** |
| 注销 | management Logout；`NotFound`=已注销 | 同（`connector.rs:6934-6965`） | **等价** |
| 注销后清理 | profile 级：清 pending flow、按 owner 校验、删 profile 文件 | 本仓：删本地凭据/device config；无 profile | **不适用**（见 A8） |
| 凭据存储 | profile JSON 明文（WG key、SSH key、AuthKey、Owners） | 壳层 device config 文件 + Rust `credential.rs`（仅内存 trait，安全存储未实现） | **形态不同、风险已知**（inventory §2.5 C2） |
| 多 profile | profiles registry + owners + ClaimProfile + 迁移 | 单身份，无 profile | **不适用** |
| 桌面 IPC 鉴权 | ipcauth 4 级 + 方法策略表 + root/admin ClaimProfile | 无 daemon，无 IPC 面 | **不适用**（upstream 自己对 android/ios 也关闭 ownership） |
| daemon API | ClaimProfile / RespondApproval / VNC / serverVNCAllowed 等 | 不实现 daemon.proto | **不适用** |

---

## 4. 必须人工决定

1. **是否支持 0.84 的 peer auth（`--peer-auth-required` 部署）**（A1）。这是本域唯一会让本仓「完全连不上」的变化。选项：
   - A. 不实现，明确写「仅支持未启用 peer auth 的部署」，并把 Signal/Relay 的拒绝变成可诊断错误（成本：文案/分类；风险：用户按官方文档打开开关后静默不可用）；
   - B. 只做 auth key 上报（Login 带 authPubKey）但 Signal/Relay 仍走 legacy —— **不行**：Management 一旦看到 authPubKey 就停发 legacy relay token（`peer_auth.go:34-47`），半实现会同时失去两条路。所以要么全做，要么不做。
2. **会话过期后的状态语义**（§5 建议跟进）：是否把 Sync 阶段的 `PermissionDenied` 归到 `needs-login`。这是 UX/状态机决策（会影响壳层文案、登录入口、重试预算），不只是代码改动。
3. **注销与进行中 auth 流的竞态**（A8）是否需要在产品上禁止（例如注销时置灰/取消登录面）。
4. （低）是否上报 `sysHardwareUUID`（C4）：纯展示/资产字段，无互通影响。

---

## 5. 建议跟进（1 条，与上游行为/语义相关）

### 会话过期后，本仓在 Sync 阶段把 PermissionDenied 归成 `auth` 而不是 `needs-login`

**上游事实**：`StatusNeedsLogin` 在登录失败与流失败两条路径上都会设置：
- `client/internal/connect.go:278`（`if err != nil || s != StatusNeedsLogin` 的清理逻辑）、`:407`（login 的 PermissionDenied → `state.Set(StatusNeedsLogin)` + `runCancel`）、`:582`（重试循环耗尽、`backoff.Permanent` 的 PermissionDenied → `StatusNeedsLogin`）；
- 语义：**7 无论来自 Login 还是 Sync，都表示「需要交互式登录」**。这是 0.81.4 起就有的行为，不是本区间新增。

**本仓事实**：
- `sync.rs:394-395`：Sync 流上的 `ManagementError::Auth`（所有 7 都映射成 Auth，见 `grpc.rs` 的 `map_grpc_status`）→ `return Err(e)`（Permanent）；
- `connector.rs:7430-7440`：`Err(Auth)` → `FatalError`，worker 结束；
- 壳层：`connectFailureClass === 'auth'` → `lastErrorText` 返回「设备未注册或 Setup Key 无效，请到设置重新配置」（`NetBirdUiModel.ets:1423-1425`），而 `loginRequired()` 只认 `needs-login`（`Index.ets:3564-3566`）→ **不显示「需要登录」、不给登录入口**。

**为什么现在值得修**：本区间的 #8382（v0.84.0）把「登录过期」判定扩展到所有建图路径，并把过期 peer 从远端列表中剔除；也就是说「会话过期」在 0.84 服务端更主动、更容易在 Sync 阶段被撞上。本仓的错分类会让用户在会话过期后看到错误指引（"Setup Key 无效"）而不是登录入口。

**改动面**（供决策参考）：`connector.rs` 的 sync 结果分支把 `Auth{status:7}` 映射为 `NeedsLogin`（或先判 `is_login_needed`），复用现成的 `needs-login` 通道；测试在 `connector.rs:10282` 一带已有 needs-login 分类用例，可扩展。**注意**：不要连带把 Login 阶段的 `Auth`（如 invalid setup key）改成 needs-login —— 上游也是靠 7 统一处理，但本仓 setup-key 模式下「无效 setup key」同样是 7，需要保留现在的 `auth` 文案，否则会把「key 错了」说成「要登录」。这是需要人工决定的部分。

> 说明：这条属「既有差距」，不是 0.82–0.84 修过的缺陷；按任务口径归 **建议跟进**（本区间服务端行为变化放大了影响），而不是必跟进。

---

## 6. 未核实项

| # | 未核实 | 现状/为什么 | 影响 |
| --- | --- | --- | --- |
| U1 | 过期瞬间服务端是否**主动关闭** sync 流 | 静态阅读：`ReleaseConnection` 只写连接记录（`peerliveness/controller.go:136-167`），`notifyPeersExpired` 只推网络图（`user.go:1282-1300`），未发现 `cancelPeerRoutines` 被过期路径调用 | 若确实会关流，「会话过期→重登」路径会比现在频繁；建议跟进项优先级上升 |
| U2 | legacy `NetworkMap.offlinePeers` 在 0.84 是否真的不再包含过期 peer | release note 说「omitted from the offline peers list」，但本仓走的 legacy 构建仍把过期 peer 放进 OfflinePeers（`legacynmap/networkmap_components.go:193`）。未起 0.84 服务端抓 payload | 若 legacy 也剔除：本仓只是少一批「不可连」peer，WG 侧自然下线，无 wire 破坏（本仓 `network_map.rs:385-416` 已按 peer 名单 reconcile） |
| U3 | `SyncMessageVersionFromConfig(&peer.Meta.SyncMessageVersion)` 对「未设置(0)」与「显式 Base」是否完全等价 | 静态阅读：peer 发 0、枚举 Base=0，`HighestCommonSyncMessageVersion` 取 min → Base；未在 0.84 服务端实测日志（服务端有 debug 字段可查） | 若 0 被当作「未知」而上浮，本仓会收到 components envelope → `sync.rs:144-152` 显式 Parse 错误（响亮失败，不会静默） |
| U4 | 「登录提交中 → 注销/删配置」是否可达 | `cancelAccountLogin` 在 `accountLoginCommitting` 时直接 return（`Index.ets:4109-4111`）；注销入口在设置页、SSO 面是模态 | 若可达，A8 的竞态是真实问题（旧 device config 的新凭据会被写回/重注册） |
| U5 | peer auth 被拒时 Signal/Relay 回给本仓的具体状态码/文案 | 只确认 Signal 返回 `errPeerAuthRequired`（`signal/server/peer_auth.go:112-118`，未带 gRPC code → Unknown）；Relay 侧未读实现细节 | 决定「被拒时能否给出可诊断错误」 |
| U6 | Login 的 settings 预读失败（Internal）在真机上的表现 | 只在代码层确认走可重试分支 | 无阻塞风险，属可重试 |
| U7 | `ipcauth` 在 0.81.4 已有的 20 个文件的旧行为 | 本报告只读了 0.83/0.84 的增量（19 新增 + 14 修改），未逐文件对比旧实现 | 不影响结论（该域整体不适用） |
| U8 | `client/cmd` 中与 auth 无关的 CLI 行为（flag 作用域、daemon 连接错误） | 只看了 login/logout/profile 与 release note 的 breaking 列表 | 本仓无 CLI，不阻塞 |

---

## 7. 复现命令（只读）

```sh
cd artifacts/upstream-eval-2026-11-30/netbird

# 认证域文件清单与体量
git diff --stat v0.81.4 v0.84.0 -- client/internal/auth client/internal/profilemanager \
  client/internal/ipcauth client/server client/cmd client/proto/daemon.proto

# 本区间到底改了哪几行（auth / ipcauth / daemon.proto）
git diff v0.81.4 v0.84.0 -- client/internal/auth
git diff v0.81.4 v0.84.0 -- client/proto/daemon.proto

# 按版本归属（release 分支，tag 不是祖先后代关系）
grep -l '^<sha>' ../../commits-v*.tsv   # 例：4575acbf / 2d3c816a / 832070588

# 登录/会话 handler 的状态（确认未变）
git diff v0.81.4 v0.84.0 -- management/internals/shared/grpc/server.go
git show v0.81.4:management/server/peer.go | grep -n "ExtendPeerSession" -A25

# peer auth 的开关与拒绝路径
sed -n '16,47p' management/internals/shared/grpc/peer_auth.go
sed -n '36,120p' signal/server/peer_auth.go
grep -n 'authToken\|authPubKey' shared/management/proto/management.proto

# 网络图版本协商（components 默认）
git show ec572e85 -- shared/management/grpc/sync_message_versions.go
sed -n '994,1026p' management/internals/shared/grpc/server.go

# 本仓接触点
cd ../..
grep -n "is_login_needed\|build_login_request\|build_peer_system_meta" client/core/src/grpc.rs
grep -n "login_sequence\|logout_json\|SessionDeadline" client/core/src/connector.rs
grep -n "ProfileOwnershipDisabled" -A12 artifacts/upstream-eval-2026-11-30/netbird/client/internal/ipcauth/identity.go
```
