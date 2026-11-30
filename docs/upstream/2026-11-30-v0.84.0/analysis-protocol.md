# NetBird 上游 v0.81.4→v0.84.0：management 协议面与管理服务端行为对照

> 性质：**只读分析**。不改任何受版本控制文件；未在 `refs/netbird` 内 checkout/pull/fetch/reset。
> 上游：独立克隆 `artifacts/upstream-eval-2026-11-30/netbird`（含 v0.81.4 / v0.81.5 / v0.82.0 / v0.82.1 / v0.83.0 / v0.83.1 / v0.83.2 / v0.84.0 标签），HEAD `f9f6bc56`。
> 本仓：`/home/worker/work/base/netbird-harmonyos` @ `95615e2`（0.0.59）。本仓侧对照基线 = `our-client-inventory.md` 第二、三部分。
> 对照方法：`git diff <tagA> <tagB> -- path`、`git show <tag>:path`、`git grep <pat> <tag> -- <path>`；本仓侧 `grep`/`read`。
> 分类口径（四选一）：**必跟进** / **建议跟进** / **可选** / **不适用**，判据见任务书。

---

## 0. 结论摘要（先看这一段）

1. **必跟进 0 条**。逐条核过「wire 不兼容 / 服务端停发我们依赖的东西 / 服务端开始要求我们没发的东西」三种破法，在 **默认配置的 v0.84.0 服务端**下一条都不成立。唯一能让本仓不可用的是 v0.84.0 新增的 **peer auth「flag day」**（Relay/Signal 开 `--peer-auth-required`），而它**默认关闭、安装脚本不启用**（`release-v0.84.0.md:71`：`It is off by default, including on new installs`）→ 判 **建议跟进**。
2. **建议跟进 3 个机制 / 总表 5 行**（peer auth 占 3 行）：`PeerKeys.authPubKey` + `NetbirdConfig.authToken` + Relay/Signal 服务端校验（同一机制，含 Relay v2 协议）；Signal 注册期探测（上游 #8380，**已确认本仓结构同构**）；components 默认切换（上游 #8662，本仓安全但需锁定「恒发 syncMessageVersion=0」不变量）。
3. **本仓「显式拒绝 version=1」在 0.82–0.84 服务端下仍安全**：服务端按 `min(服务端能力, peer 声明)` 协商，本仓声明 0 → 服务端发 legacy `NetworkMap`；`#8662` 只改了**服务端 advertise 的默认上限**（Base→Components），没有改协商方向，也没有 legacy `NetworkMap` 的弃用/移除标记。
4. management.proto 在 0.82–0.83.2 **零变化**，全部 81 行增量集中在 **v0.84.0**（`proto-changes-by-version.txt:23-27`）。
5. 本域内 **无一条上游修复命中本仓已存缺陷**，唯一同构项是 #8380（Signal 注册），已按口径记为建议跟进并列入「必须人工决定」。

---

## 1. 总表

> 列说明：「影响面」= 对**客户端↔management/relay/signal 的 wire 或服务端可观测行为**的影响；「本仓对应」= 本仓是否读/写该父消息（文件:行）。

| # | 上游变更 | 版本 / PR | 影响面 | 本仓对应 | 分类 | 证据（上游 → 本仓） | 建议动作 |
|---|---|---|---|---|---|---|---|
| 1 | `PeerKeys.authPubKey=3`（新增） | v0.84.0 `#8493` `4575acb` | 登录/注册请求体新增可选字段；服务端据此为 peer 签发绑定 token | **不发送**。`grpc.rs:645-655` 只填 `ssh_pub_key`/`wg_pub_key` | **建议跟进** | `management.proto:190-198`（PeerKeys，新字段在 `:196-197`）;`management/internals/shared/grpc/peer_auth.go:18-30`（`loginAuthPubKey`，缺失→空→legacy token）→ `grpc.rs:649-652` | 与 #4 同一机制，一起决策（见 D1） |
| 2 | `Flags.serverVNCAllowed=18`（新增） | v0.84.0 `#6170` `5d1f942` | 客户端上报「允许内置 VNC」，服务端据此下发 VNC 授权 | **写父消息但不填**（`..Default::default()` → false = 不支持） | **可选** | `management.proto:245`;`server.go:640`（`meta.GetFlags().GetServerVNCAllowed()`）→ `grpc.rs:817-831` | 无。不要「顺手」填 true——本仓没有 VNC 服务端 |
| 3 | `PeerSystemMeta.sysHardwareUUID=21`（新增） | v0.84.0 `#8541` `5edc265` | 设备硬件 UUID，管理端存库供 Fleet/EDR 匹配；**不校验、不回传** | **不填**（留空）；服务端容忍空串 | **可选** | `server.go:630`（`cleanClientString(meta.GetSysHardwareUUID())`）;`management/server/peer/peer.go:192,426`;`sql_store_peer.go:205`→ `grpc.rs:817-831` | 无（若将来要对接 Fleet/EDR 才补，见 D4） |
| 4 | `NetbirdConfig.authToken=7`（新增） | v0.84.0 `#8493` `4575acb` | **替代** `relay.tokenPayload/tokenSignature`，peer 用它向 Signal/Relay 认证 | **不读字段 7**；只读 relay token 两字段 | **建议跟进** | `peer_auth.go:32-47`（二选一，永不同发）;`token_mgr.go:163-170`;`setAuthToken` `token_mgr.go:433`→ `network_map.rs:421-440` | 见 §2 与 D1。**不改也能跑**（默认路径） |
| 5 | `NetworkMap.vncAuth=14` + `VNCAuth` + `SessionPubKey`（新消息） | v0.84.0 `#6170` `5d1f942` | 内置 VNC 服务的授权数据（user hash / machine_users / 临时 session pubkey） | 读父消息 `NetworkMap` 但**只读 field 1-7**，新字段被 prost 当未知字段跳过 | **不适用**（本仓无 VNC 能力） | `management.proto:491`（vncAuth）、`:510-524`（VNCAuth）、`:529-543`（SessionPubKey）;`shared/management/networkmap/encode.go:299-336`→ `network_map.rs:385-416` | 无。**注意**：不要因为「多了 field 14」就改解码严格性；未知字段静默跳过是既有语义 |
| 6 | `RuleProtocol.NETBIRD_VNC=7`（新增枚举值） | v0.84.0 `#6170` `5d1f942` | 标记策略规则"授权内置 VNC"；只经 **components** 与 REST 下发 | 本仓不解码任何 policy/rule 集合；`FirewallRule.Protocol` 虽在 legacy 图里但**本仓不读 firewallRules** | **不适用** | `management.proto:731`;`networkmap/encode.go:137,149`（`GetProtoProtocol`）→ `network_map.rs:385-416`（无 firewallRules） | 无。即使将来读，proto3 枚举按 i32 解码，未知值 7 不报错 |
| 7 | `PeerCompact.login_expired=15`（新增） | v0.84.0 `#6170`/`#8382` | **仅 components 线格式**：`NetworkMapComponentsFull.peers[]` 的一列，客户端据此本地把 peer 归为 offline | 本仓**显式拒绝** components 格式，永不消费 | **不适用** | `management.proto:1126`;`NetworkMapEnvelope{oneof payload{NetworkMapComponentsFull full=1}}`;`components_encoder.go:755`→ `sync.rs:144-152` | 无 |
| 8 | `PolicyCompact.session_pub_key=14` / `session_display_name=15`（新增） | v0.84.0 `#6170` | **仅 components 线格式**：NETBIRD_VNC 规则上携带临时会话公钥 + 审批显示名 | 同 #7：不消费 components | **不适用** | `management.proto:1185-1186`;`components_encoder.go:269`→ `sync.rs:144-152` | 无 |
| 9 | `NetworkResourceRaw.skip_auto_apply=10`（新增） | v0.84.0 `#8703` `9ba41ec` | **仅 components 线格式**：exit-node 资源"选中前不应用" | 同 #7：不消费 components。（legacy `Route.skipAutoApply` 是**既有** field 10，本仓已读，非本次新增；`ResourceCompact.skip_auto_apply=16` 也是既有字段——`grep` 会命中两处，勿混） | **不适用** | `management.proto:1299`（`ResourceCompact` 的同名 field 在 `:1265`，v0.81.4 就有）;`components_encoder.go:577`→ `network_map.rs:300-317`（读 legacy `Route.skipAutoApply`） | 无 |
| 10 | 5 行纯注释：`agent`→`client`（`Environment` 3 行、`NetworkMapComponentsFull.agent_versions` 1 行、`PeerCompact` 1 行） | v0.84.0 `#8678` `80c7d6d` | 无（零 wire 变化） | 无关 | **不适用** | `shared_management_proto_management.proto.diff:13-22,122-123,131-132` | 无。本仓 proto 副本下一次对齐时会一并带入 |
| 11 | `DefaultSyncMessageVersion`：`Base` → `HighestSyncMessageVersion` | v0.84.0 `#8662` `ec572e8` | 服务端 advertise 的**能力上限**默认改为 components；协商仍是 `min(服务端, peer)` | 本仓恒发 `syncMessageVersion=0` + `capabilities=[]` → 仍取 Base → 仍收 legacy `NetworkMap` | **建议跟进** | `sync_message_versions.go:15`;`server.go:652`（从 meta 取 peer 版本）;`server.go:994-996`（`HighestCommonSyncMessageVersion`）→ `grpc.rs:810-829`、`sync.rs:81-83` | 加回归测试锁定不变量（见 D3） |
| 12 | peer auth：Management 签发绑定 token；Relay/Signal 可校验；Relay 协议 v2 | v0.84.0 `#8493`、`#8745` | 默认**全部关闭**；旧客户端照旧工作 | 本仓不发 `authPubKey`、不发 proof → 走 legacy | **建议跟进**（非必跟） | `release-v0.84.0.md:67-81`（"off by default…Older clients that do not authenticate keep working"）;`relay/cmd/root.go:69-73`;`signal/cmd/run.go:395-398` | 见 D1。运营侧「不要开 `--peer-auth-required`」写入部署说明 |
| 13 | Relay 协议版本协商 + 握手缓冲 212→8192 | **v0.82.0 `#8231`**（非 0.84） | 服务端改为 `min(advertised, supported)`，**v1 布局逐字节不变** | 本仓恒广告 v1（`PROTOCOL_VERSION=0x01`），并校验收到帧版本字节==1 | **可选**（已验证无动作） | `release-v0.82.0.md:108`;`relay/server/handshake.go:109`;`shared/relay/messages/message.go`（`TestUnmarshalAuthMsgV1LayoutUnchanged`/`TestAuthResponseV1LayoutUnchanged`）→ `relay.rs:75`、`relay.rs:462` | 无。勿把本仓 `MAX_HANDSHAKE_SIZE=212` 当障碍：那是**发送侧自限**，非服务端要求 |
| 14 | Relay 服务端：每目标 peer 有界发送队列（满则丢最旧） | v0.84.0 `#8679` `0a6dcea` | 拥塞时中继帧可能被静默丢弃（仿 wireguard-go 语义），不阻塞其他 peer | 数据面容忍丢包；本仓 relay 通道无需改造 | **可选**（行为变化，无互通影响） | `relay/server/peer.go:21`（`sendQueueSize=128`）、`:337-352`（`dropOldestQueued`） | 无 |
| 15 | Relay 服务端：peer-state 消息按传输上限切帧（QUIC 1188B） | v0.84.0 `#8573` `fce156c` | 同一在线列表可能拆成更多帧发来 | 本仓按帧循环解析任意长度列表（`MAX_PEERS_PER_FRAME` 只约束发送） | **可选** | `shared/relay/constants.go:12-17`;`peer_state.go:marshalPeerIDs`→ `relay.rs:116` | 无 |
| 16 | Relay 服务端：写超时 / 早断后连接卡死 / 健康检查不阻塞 | v0.84.0 `#8675` `#8605` `#8561` `#8556` | 服务端与**官方 Go 客户端**的健壮性修复 | 本仓 relay 客户端是自研状态机，域外 | **不适用**（一行带过） | `relay/server/*`、`shared/relay/client/session.go`（新增 468 行，纯官方客户端重构） | 无。同构性**未核**（见 U3） |
| 17 | Sync 建链后二次校验 `CheckPeerMaySync`（owner 被封 / 登录过期 → `PermissionDenied`） | v0.84.0 `#8493` `4575acb` | 建链后可能立刻被服务端以 `PermissionDenied` 断流 | 本仓 `PermissionDenied`→`Auth`→`SyncStreamError::Fatal`→会话停止并上报（触发重新登录），与上游 `backoff.Permanent` 同义 | **可选**（已兼容） | `server.go:349`;`management/server/peer.go:1161-1180`;`status/error.go:153-155`→ `grpc.rs:266-282`、`sync.rs:96-118` | 无。**不要**把它改成无限重试 |
| 18 | 网络图内容：登录过期 peer 从 online/offline 剔除、blocked user 传播、firewall 端口展开修复 | v0.84.0 `#8382` `#8521` | 只改**图内容**，wire 结构不变 | 本仓消费 `remotePeers`/`offlinePeers`，内容变多/变少都无协议风险 | **不适用** | `release-v0.84.0.md:25,38`;`shared/management/networkmap/networkmapcompute.go`;`types/firewall_helpers.go:26-50` | 无 |
| 19 | Posture checks（cert chain / nb version）计算缓存化 + 空链早退 | v0.84.0（`#8382` 附带） | 仅服务端 components 计算路径 | 本仓不实现姿态检查（与官方 iOS/Android 同档） | **不适用** | `shared/management/certposture/chain.go:68-79`;`nmdata/posture_certificate.go:14-29` | 无 |
| 20 | 服务端内部：peerliveness 控制器（387 行新增）、peer_connection 独立表、store 读写分离、update debouncer 硬上限、MySQL 引擎移除、MCP/OAuth 2.1、REST 分页与代理校验、EDR grace、事件日志 | v0.82–v0.84 多 PR | 与客户端 wire 无接触（REST/dashboard/store/HA 记账） | 无关 | **不适用** | `management/internals/controllers/peerliveness/*`;`management/internals/modules/mcpapi/*`;`management/server/store/sql_store_peer_connection.go`;`update_debouncer.go` | 无 |
| 21 | `proxy_service.proto` +`ValidateTunnelPeerResponse.has_private_access=8`（6 行） | v0.84.0 `#8576` `8d8f337` | 反向代理↔management 内部协议 | 本仓不实现 reverse-proxy | **不适用** | `shared_management_proto_proxy_service.proto.diff` | 无 |
| 22 | `client/proto/daemon.proto` +101 行（VNC 命令族）、`flow.proto`/`signalexchange.proto` 零变化 | v0.83.0 / v0.84.0 | 本地守护进程 IPC / 遥测 / signal 协议 | 本仓无 daemon 进程；signalexchange.proto 与 v0.81.4 逐字节相同 | **不适用** | `proto-changes-by-version.txt:16-27`;`shared_management_proto_signalexchange.proto.diff`（空） | 无 |
| 23 | Signal 注册期"自寻址心跳探测"（客户端行为，解的是**服务端/代理**的 header 时序） | v0.83.0 `#8380` `d23f631` | 服务端在 `RegisterPeer` 成功后才 `stream.SendHeader`（`signal.go:196`）；ALB 类代理会把 response header 压到首条消息。上游客户端改为注册等待期每 3s 发一条自寻址 unary 心跳 | 本仓 `signal.rs:501-556` **同构**：建流后只等 `x-wiretrustee-peer-registered` 头，等待期不发任何帧（body 是不产出的 `PendingStream`） | **建议跟进**（按口径 (d)「同域同构缺陷」可升必跟进，见 D2） | `shared/signal/client/grpc.go`（`defaultRegistrationProbeInterval=3s` + `probeUntilRegistered`）;`signal/server/signal.go:186-199`（`SendHeader` 时机）→ `signal.rs:532-556` | 见 D2 |

---

## 2. 重点：`NetbirdConfig.authToken=7`（peer auth 机制）

### 2.1 机制一句话

Management 用**自己的 Ed25519 私钥**给每个 peer 签一个**短时效 token**，token 绑定 `wgPubKey` + 新引入的 `PeerKeys.authPubKey`；客户端拿它（连同自己签的 proof）去 Signal（gRPC metadata）与 Relay（v2 auth 扩展区）认证，Relay/Signal 只需 Management 的公钥即可离线校验。它**替代**原有的 `relay.tokenPayload/tokenSignature`（HMAC）。

### 2.2 服务端如何生成 / 下发

| 环节 | 证据 |
|---|---|
| 登录时读取 peer 的 auth 公钥（长度非 32 → 视为畸形、忽略、回落 legacy） | `management/internals/shared/grpc/peer_auth.go:18-30` |
| 存库：`LoginPeer` 的 `AuthPubKey` 进入 `applyPeerLoginChanges`（只在变化时写） | `server.go:765`;`management/server/peer.go`（`peerLoginChangesPeer`/`applyPeerLoginChanges`） |
| 签发条件（**双重门槛**）：管理端配置了 `PeerAuth.SigningKeyFile` **且** peer 存有非空 `AuthPubKey` | `token_mgr.go:163-170`（`if m.peerAuth == nil \|\| keys.AuthPubKey == "" { return nil, nil }`）;`token_mgr.go:newPeerAuthIssuer`（`SigningKeyFile == "" → nil`） |
| 下发点：Login 响应、Sync 首帧、控制配置推送 | `server.go:889` + `:905`（Login）;`server.go:983` + `:1028`（sendInitialSync）;`token_mgr.go:281/332/361`（refresh） |
| **二选一**，永不同发：有 authToken 就返回 `(nil, authToken)`，否则返回 `(relayToken, nil)` | `peer_auth.go:32-47` |
| `relayCfg.TokenPayload/TokenSignature` 仅在 `relayToken != nil` 时填 | `conversion.go:toNetbirdConfig` |

### 2.3 客户端如何使用（只作机理对照，不属本仓改造项）

- Relay：`loginResp.GetNetbirdConfig().GetAuthToken()` → `relayManager.UpdateAuthToken()`（`client/internal/connect.go:484-487`）；Sync 路径同（`client/internal/engine.go:1152,1167,1206-1210`）。
- Signal：`signalClient.UpdateAuthToken(wtConfig.GetAuthToken())`（`client/internal/connect.go:819`），凭证走 gRPC metadata：`x-netbird-auth-token-bin` / `x-netbird-auth-ts` / `x-netbird-auth-host` / `x-netbird-auth-sig-bin`（`shared/peerauth/wire.go:14-17`）。
- Relay 侧走 auth 帧的**扩展区**（TLV，`extTypeProof=1`），只有 v2 布局才带；v1 布局 token 直接到帧尾（`shared/peerauth/wire.go:21,34-44`;`relay/server/handshake.go:126-152`）。

### 2.4 Relay / Signal 服务端在 v0.84.0 **是否仍接受旧鉴权方式** —— 是，且是默认路径

| 服务 | 结论 | 证据 |
|---|---|---|
| Relay | 默认仍用 `--auth-secret` 的 HMAC legacy 校验。`--auth-secret` 与 `--peer-auth-required` **互斥**，且**二者必须有一个**；只有显式 `--peer-auth-required` 才拒绝无凭证 peer | `relay/cmd/root.go:69-73`（互斥 + 必填校验）;`relay/server/handshake.go:154-160`（`validateLegacy`，`if h.required → errPeerAuthRequired`）;`infrastructure_files/docker-compose.yml.tmpl:69`（默认仍注入 `NB_AUTH_SECRET`） |
| Relay（半开状态） | 若 relay 配了 Management 公钥、而 peer 出示了绑定 token 但管理端**没**配签名密钥 → 该 peer 被拒（`errPeerAuthNotConfigured`）。**对我们是反方向**：我们不出示 token，走不到这条 | `relay/server/handshake.go:143-146` |
| Signal | 无凭证调用被当作 legacy，**除非** `--peer-auth-required`；未配任何公钥时校验器为 `nil`，全部放行 | `signal/server/peer_auth.go:103-115`（`ErrMissingCredentials && !required → (false, nil)`）;`signal/cmd/run.go:395-398`（默认 `Required=false`） |
| Signal（新拒绝面） | 「legacy 流不能顶掉同 key 的已认证流」（反向保护）；我们的流本身就是 legacy，不触发 | `signal/peer/peer.go`（`ErrAuthenticatedPeerExists`）;`release-v0.84.0.md:81` |

**因此按任务书口径「若服务端已不再接受旧方式 → 必跟进」判为不成立 → 不是必跟进。**

### 2.5 但这两条真实风险必须写清（→ D1）

1. **flag day**：Relay/Signal 一旦按官方步骤 3 开 `--peer-auth-required`，本仓 relay+signal 会**全断**（连不上 relay、signal 注册被拒），客户端整体不可用。这不是"降级"，是硬失败。
2. **peer 记录已带 `AuthPubKey` 的情形**：若某 peer 记录曾被发过 `authPubKey` 的客户端登录过（同一个 WG 公钥），服务端会只发 `authToken`、**不发** relay token；本仓 `relay_apply` 会以 `relay token unusable` 放弃中继（`connector.rs:2460-2479`）。本仓每次登录都会写 `AuthPubKey=""`（`peerLoginChangesPeer` 会把空值覆盖回去），且用自己的新 WG key，所以正常流程不会命中——但这是**唯一**能让默认配置也坏掉的路径，属于"设计外的历史脏数据"。

---

## 3. 重点：`SyncMeta` rpc 与 components `NetworkMapEnvelope`

### 3.1 `SyncMeta` rpc

- 本仓**不调用**（`proto::SyncMetaRequest` 零引用，见 inventory §2.1）；服务端 handler 在 v0.81.4 与 v0.84.0 **完全相同**（`git diff v0.81.4 v0.84.0 -- management/internals/shared/grpc/server.go` 中无 `SyncMeta` hunk；两版均在 `server.go:1250` 附近）。
- 结论：**与本仓无关，无变化**。服务端不因我们不调 `SyncMeta` 而拒绝（`Sync` 首帧自带 `meta`）。

### 3.2 服务端在什么条件下发 components 版

三层条件，**全部**要满足：

1. **协商**：`common = min(perAccountOrGlobalSyncMessageVersions(account), SyncMessageVersionFromConfig(&peer.Meta.SyncMessageVersion))`，只有 `common == ComponentNetworkMap` 才走 envelope
   - `management/internals/shared/grpc/server.go:994-996`（首帧）
   - `management/internals/controllers/network_map/controller/controller.go:274-286`、`:425-437`、`:714`、`:841`（增量推送）
2. **peer 声明**：`peer.Meta.SyncMessageVersion` 来自登录/Sync 的 `PeerSystemMeta.syncMessageVersion`
   - 落库提取点：`management/internals/shared/grpc/server.go:652`
   - 每次 Login/Sync 都会**整份覆盖** meta（`management/server/peer/peer.go` `UpdateMetaIfNew` / `LoginPeer` 的 `peer.Meta = login.Meta`），所以客户端发 0 就会被重置回 0
3. **服务端上限**：`perAccountOrGlobalSyncMessageVersions()` → `HighestSupportedSyncMessageVersion`，配置非法/缺省 → `DefaultSyncMessageVersion`
   - `sync_message_versions.go:15`（v0.84.0：`Default = HighestSyncMessageVersion`；v0.81.4：`Default = Base`）
   - **这就是 `#8662` 的唯一实质改动**（2 行常量 + 1 行注释，见 §5）

### 3.3 对本仓（`syncMessageVersion=0`、`capabilities` 空）是否可能发

**不会**。`min(server, 0) = Base`，与服务端默认值无关。另外还有一条独立保险：`Account.GetPeerNetworkMapResult` 只在 `peer.SupportsComponentNetworkMap()`（即 `capabilities` 含 3）时才选 components（`management/server/types/account_components.go:35`），而本仓 `capabilities` 恒空。

即：**本仓有两处独立的不变量，任何一处保持就够**。

### 3.4 0.82–0.84 有无「legacy NetworkMap 弃用 / 默认切换」

| 项 | 结论 |
|---|---|
| 默认切换 | **有，且只有一处**：`#8662` 把**服务端 advertise 的上限默认**从 Base 改为 Components。**没有**改协商方向、没有改 peer 侧默认、没有改本仓会看到的分支 |
| 弃用标记 | **无**。`SyncResponse.NetworkMap`（field 5，`management.proto:147`）没有任何 `deprecated` 注解/注释；只有 field 2/3/4（`peerConfig`/`remotePeers`/`remotePeersIsEmpty`）标着 "Deprecated. Use NetworkMap…"（`management.proto:137,140,144`）。`NetworkMap` 消息本身也无弃用标记 |
| 移除计划 | `git grep -i 'legacy network *map\|deprecat.*networkmap\|remove.*legacy'` 在 `*.go/*.proto/*.md` 只命中 iptables/nftables 的 "legacy route rules"（客户端防火墙），**无一处**关于 legacy NetworkMap |
| 官方 note | `release-v0.84.0.md:37` 只说 "Network map components are always on. The option to turn them off is removed…"，主语是**服务端计算/配置**，不是「旧客户端收不到 legacy 图」 |

### 3.5 结论：本仓「显式拒绝 version=1」在 0.82–0.84 服务端下**仍安全**

- `sync.rs:144-152` 的拒绝逻辑本身是对的：它把「配置漂移」变成响亮失败，而不是静默空图。
- 但它现在是**唯一**的防线中较脆的一处：服务端默认上限变了，将来任一处让 peer 版本变成 1（比如服务端某天忽略 peer 声明、或本仓误改 meta），本仓就是**硬失败**而不是降级。
- 因此保留拒绝策略，但**必须把「恒发 0」变成可执行的不变量**（测试），并把「上游一旦移除 legacy 路径 = 本仓硬断」写进风险登记（→ D3 / D5）。

---

## 4. 登录 / 会话（Login、ExtendAuthSession、PKCE、session expiry、Logout）

先给筛选命令的结果（`git diff --stat v0.81.4 v0.84.0 -- management/server/ management/grpc/ shared/management/`）：`management/grpc/` 目录已不存在（并入 `management/internals/shared/grpc/`）；`management/server/` 与 `shared/management/` 的变更在 §5 归类。逐项：

| 环节 | 0.82–0.84 变化 | 是否新增必填字段/新校验 | 对本仓 |
|---|---|---|---|
| `Login(EncryptedMessage)` | 新增 `settings` 预取（失败→`Internal`）；`LoginPeer` 增加 `AuthPubKey`、`Settings` 两个入参；`SSHKey` 经 `cleanClientString` 清洗 | **无必填新字段**。`authPubKey` 缺失 → 空 → legacy token（`peer_auth.go:18-30`）；`settings` 由服务端自己取 | **无需改**。本仓 Login 请求体字段集（`grpc.rs:645-655`）仍然合法 |
| `LoginRequest` | proto **零变化**（0.84.0 的 `LoginRequest` 与 v0.81.4 逐字段相同） | 无 | 无需改 |
| `LoginResponse` | proto **零变化**；`NetbirdConfig` 内新增 `authToken`（我们忽略）；`PeerConfig.sshConfig.jwtConfig` 改为**总是**填充 | 无必填 | 无需改（本仓不读 `sshConfig`） |
| `ExtendAuthSession` | 校验 `jwtToken` 非空（`InvalidArgument`）；JWT 校验失败重试 3 次（200ms 间隔）；成功返回 `ExtendAuthSessionResponse.sessionExpiresAt`（3 态编码） | **有一处**：`jwt` 为空 → `InvalidArgument`。本仓 `grpc.rs:742-747` **本地就拒绝空 jwt**（`Request{0}`，注释对齐 `engine_authsession.go:76-78`），服务端这条校验走不到 | **已兼容**，无需改 |
| `GetPKCEAuthorizationFlow` | handler **无变化**（`git diff` 在该 hunk 无输出）；`PkceAuthorizationFlowRequest.sessionExtend` 早已存在（v0.81.x） | 无 | 无需改（本仓已实现 `session_extend`） |
| session expiry 编码 | `encodeSessionExpiresAt` 与 3 态语义**在 v0.81.4 就已存在**（`conversion.go:224-236`、`server.go:818/860` 在 v0.81.4 即有），本区间**未变** | 无 | 无需改（本仓 `sync.rs:159`、`grpc.rs:613-617` 的三态处理仍匹配） |
| `Logout` | handler **无变化**（`server.go:1277` 起，逻辑与 v0.81.4 一致）；peer 不存在时仍返回 not-found | 无 | 无需改 |
| Sync 建链后新增 `CheckPeerMaySync` | 建链成功后**再读一次** peer，owner 被 block / 登录过期 → `PermissionDenied("peer login has expired…")` 断流。目的是补"建链期间恰好过期"的竞态 | 新增**行为**（不是字段） | **已兼容**：`PermissionDenied` → `Auth` → `Fatal` → 停止会话并上报（`grpc.rs:276`、`sync.rs:96-118`），与上游 `backoff.Permanent` 同义 |
| 登录/会话错误码 | `shared/management/status/error.go` **零 diff**：`PeerNotRegistered=Unauthenticated`、`PeerLoginMismatch=Unauthenticated`、`PeerLoginExpired=PermissionDenied` 全部未变 | 无 | 无需改 |

**小结**：登录/会话在 0.82–0.84 **没有协议破坏**，唯一新增的服务端行为（`CheckPeerMaySync`）本仓已按正确语义处理。

---

## 5. `management/`（280 文件）+ `shared/management/`（91 文件）中影响 wire 的部分

> 口径：只列会改变"客户端能看到/收到/被要求发送什么"的；纯服务端内部（store/idp/groups/policies CRUD/account/events/MCP/REST/CLI）一句话归为不适用。

### 5.1 影响 wire 的（逐条，已在上表编号）

| 文件 / 提交 | wire 影响 | 分类 | 表内编号 |
|---|---|---|---|
| `shared/management/proto/management.proto`（+76/−5，全部在 0.84.0） | 9 组字段/消息增量 + 5 行注释改动 | 见 §1 | 1–10 |
| `shared/management/grpc/sync_message_versions.go`（2 行）`#8662` | 服务端默认上限 Base→Components | 建议跟进 | 11 |
| `management/internals/shared/grpc/peer_auth.go`（新增 47 行）+ `token_mgr.go`(+201) `#8493` | 新增 `authToken` 下发与 legacy 回落 | 建议跟进 | 4, 12 |
| `management/internals/shared/grpc/server.go` Login/sendInitialSync（`setAuthToken`、`relayCredentials`） | 同上 | 建议跟进 | 4, 12 |
| `management/internals/shared/grpc/server.go` Sync（`CheckPeerMaySync`、`settings`） | 建链后可能立刻 `PermissionDenied` | 可选 | 17 |
| `management/internals/shared/grpc/server.go` `extractPeerMeta`/`cleanClientString` `#8219` | 客户端上报字符串被清洗（NUL/非法 UTF-8），**更宽容**，不改格式 | 不适用（容错增强） | — |
| `management/internals/shared/grpc/conversion.go`（VNC 授权、jwtConfig 恒填） | legacy `NetworkMap` 新增 field 14；`sshConfig` 恒带 jwt | 不适用 | 5, 19 |
| `management/internals/shared/grpc/components_encoder.go`（+23） | 仅 components 路径字段 | 不适用 | 7, 8, 9 |
| `management/internals/controllers/network_map/controller/controller.go`（+41） | 协商调用点 + components 分发 | 建议跟进（同 11） | 11 |
| `shared/management/networkmap/{envelope,decode,encode,admission,networkmapcompute}.go` | 全部服务端/官方客户端 **components 计算与解码**（`encode.go:137,149` 只多一个 `netbird-vnc` 分支） | 不适用 | 7, 8, 9 |
| `shared/management/types/{network.go,networkmap_components.go,policy_authorized_users.go,policyrule.go,firewall_helpers.go}` | components/internal 模型；`netbird-vnc` 规则解析；firewall 端口展开修复 | 不适用 | 18, 19 |
| `shared/management/client/grpc.go`（+24） | **官方 Go 客户端**侧：发送 `authPubKey`/`sysHardwareUUID`/`serverVNCAllowed`；`NoMgmtConnection` 改为 `codes.Unavailable` | 不适用（不是服务端行为；且本仓无对应实现） | 1, 2, 3 |
| `shared/management/certposture/chain.go`、`nmdata/posture_*.go` | 姿态检查计算缓存化 | 不适用 | 19 |
| `relay/*`、`signal/*`、`shared/relay/*`、`shared/peerauth/*`（新增） | 见 §2.4/§1 #12–16 | 建议跟进 / 可选 | 12–16 |

### 5.2 不影响 wire 的（一句话归为不适用）

`management/internals/controllers/peerliveness/*`（HA 连接记账，387 行新控制器 + `StartDraining`）、`management/server/store/*`（peer_connection 拆表、读写分离、paginated 查询、索引）、`management/internals/modules/mcpapi/*`（REST 之上的 MCP/OAuth 2.1 broker）、`management/internals/modules/reverseproxy/*` + `proxy_service.proto`（代理↔management 内部协议）、`management/server/api/v1alpha1/*`（REST 分页/过滤/授权）、`management/server/{user,group,account,event}.go`（用户/组/账户/审计）、`management/internals/shared/grpc/{proxy.go,update_debouncer.go,peer_update_handler.go}`（代理映射、推送去抖、import 重排）、`shared/management/http/*`（OpenAPI/生成代码）、`client/proto/daemon.proto`（本地 IPC）、`client/vnc/*`、`client/system/{hardware_uuid,static_info}*.go`（官方客户端采集）。**以上对 client↔management wire 无可观测影响。**

---

## 6. 必须人工决定

| # | 事项 | 为什么必须人工定 | 选项 / 取舍 | 我的建议 |
|---|---|---|---|---|
| **D1** | **是否跟进 peer auth（`PeerKeys.authPubKey` + `NetbirdConfig.authToken` + Relay v2 协议 + Signal gRPC metadata）** | 默认路径完全不受影响（已核实 §2.4），所以**不是必跟**；但它是上游明确规划的 flag day，且实现量不小（Ed25519 keypair 生命周期 + relay 协议 v2 编码 + signal metadata + token 过期刷新） | (a) 现在不做，只在部署说明里禁止开 `--peer-auth-required`；(b) 只做防御性最小集：能识别 `authToken` 存在时给出明确诊断并在状态里报"relay 需 peer auth，本端不支持"；(c) 完整实现 | **(a) + (b)**：把"不支持"变成可诊断事实，比沉默失败好；完整实现等上游正式把 legacy 标 deprecated 再做 |
| **D2** | **Signal 注册期探测（上游 #8380）是否要跟进** | 已对照 `signal.rs:501-556` 确认**结构同构**：本仓也是"建流后只等 `x-wiretrustee-peer-registered` 响应头，等待期间不发任何帧"，上游的病灶（ALB 类代理把 response header 压到首条消息）在本仓同样存在。按口径 (d)「同域同构缺陷」**可以判必跟进**；我判建议跟进，因为触发条件是特定代理拓扑 | (a) 不做：仅当部署把 Signal 放在会缓冲 header 的 L7 代理后才失效（表现为 10s 超时→重连循环，不是崩溃）；(b) 照抄上游：注册等待期每 3s 发一条自寻址 unary HEARTBEAT | **(b)**，且成本低（本仓已有 `send_heartbeat`，需解决 `&mut self` 与注册 future 的借用冲突，例如单独 client 句柄或 `select!`）。**若自托管/云上 Signal 确实在 ALB 之后，应升为必跟进** |
| **D3** | **是否给"恒发 syncMessageVersion=0 / capabilities 空"加回归测试** | `#8662` 之后，服务端默认上限已是 Components，本仓的 legacy 收流**只靠这两个自我声明**维持；`grpc.rs:817-831` 只有注释、没有断言，`sync.rs:144-152` 的拒绝分支也没有测试 | (a) 不加；(b) 加两条单测：`build_peer_system_meta` 断言 `sync_message_version==0`、`capabilities.is_empty()`；`from_response` 断言 `version=1 + envelope` → `ManagementError::Parse` | **(b)**，极低成本、直接防回归 |
| **D4** | **是否上报 `sysHardwareUUID`（#8541）** | 纯产品能力（Fleet/EDR 用硬件 UUID 匹配设备），无互通影响 | (a) 不做；(b) 从 HarmonyOS 侧取设备 UUID 上报 | **(a) 先不做**，除非产品要接 EDR |
| **D5** | **长期策略：本仓"显式拒绝 version=1"要不要改成"能解 envelope"** | 本次区间安全，但上游把 components 设为默认说明方向明确。若某天 legacy `NetworkMap` 被移除，本仓是**硬失败**（Parse error → 会话永远停在错误） | (a) 维持硬失败 + 风险登记；(b) 现在就把 `shared/management/networkmap` 的 Calculate 逻辑移植过来 | **(a) 维持**，但在 CHANGELOG/风险表里登记"上游移除 legacy 即本仓 P0"；移植成本远超本次收益 |

---

## 7. 未核实项

| # | 事项 | 为什么没核实 / 影响 |
|---|---|---|
| **U1** | 上游是否有"移除 legacy NetworkMap 路径"的路线图（issue/RFC/分支） | 只查了 v0.84.0 代码与注释、release note，未查 GitHub issues/RFC。代码里无 deprecation 标记，但**注释缺席不等于计划缺席** |
| **U2** | 本仓实际部署的 Signal/Relay 是否在"缓冲 response header"的代理之后（决定 D2 是否真实触发） | 需要部署拓扑信息，不在仓库里 |
| **U3** | 本仓 `relay_client.rs` 与上游 #8605 所述"连接早断后卡死"是否同构 | 本次只读到 `relay_client.rs` 的状态机骨架（`Handshaking→Authenticating→Ready→Dead/Reconnecting`），未逐行对照上游 manager/picker/session 三方拆分。上游是**官方 Go 客户端**重构，按域属"范围外"，故未深挖 |
| **U4** | NetBird **托管云**的 management 是否已开 `peerAuth.signingKeyFile` | 代码默认 `nil`（`token_mgr.go:newPeerAuthIssuer`），release note 说"off by default, including new installs"；但托管云的实际配置无法从仓库核实。对本仓**影响为零**（我们不发 authPubKey，服务端就签发不出 token），但会让"云上官方客户端 vs 本仓"的 relay 路径出现两种凭证形态 |
| **U5** | `PeerCompact.login_expired` / `PolicyCompact.session_*` / `NetworkResourceRaw.skip_auto_apply` 是否会在将来进入 legacy 路径 | 当前只出现在 components `NetworkMapComponentsFull` 里（`NetworkMapEnvelope.oneof payload.full=1`）；上游没有说明是否会镜像回 legacy |
| **U6** | 0.82–0.84 是否有未被我扫到的 gRPC 层变更（interceptor/keepalive/消息大小上限） | 已 grep `MaxRecvMsgSize/MaxSendMsgSize/KeepaliveParams/UnaryInterceptor/StreamInterceptor/metadata` 在 `management/` 的 diff，均无实质变更（只有一行 context）。但 grep 是模式匹配，不是全量阅读 |
| **U7** | `management/internals/shared/grpc/peer_update_handler.go` 的 9 行 diff 是否纯 import 重排 | 目视为纯 import 重排（`git diff` 无逻辑行），未逐行确认 |

> 已核实并结案的（原列在此，现补证）：`ExtendAuthSession` 新增的"jwt 不得为空"**不会命中本仓**——本仓 `grpc.rs:742-747` 在发请求前就本地拒绝空 jwt（`Request{0}`），服务端的 `InvalidArgument` 走不到。

---

## 8. 附：本次用到的可复现命令

```bash
cd artifacts/upstream-eval-2026-11-30/netbird

# proto 面
git diff v0.81.4 v0.84.0 -- shared/management/proto/management.proto

# authToken 机制
git grep -n "authToken\|AuthToken\|auth_token" v0.84.0 -- '*.go' '*.proto'
git show v0.84.0:management/internals/shared/grpc/peer_auth.go
git show v0.84.0:management/internals/shared/grpc/token_mgr.go | sed -n '160,172p'
git show v0.84.0:relay/server/handshake.go | sed -n '126,165p'
git show v0.84.0:signal/server/peer_auth.go | sed -n '100,130p'
git show v0.84.0:relay/cmd/root.go | sed -n '66,76p'
git show v0.84.0:signal/cmd/run.go | sed -n '393,399p'

# components 协商
git show v0.84.0:shared/management/grpc/sync_message_versions.go
git show v0.84.0:management/internals/shared/grpc/server.go | sed -n '646,658p;990,1000p'
git show v0.84.0:management/server/types/account_components.go | sed -n '22,40p'
git grep -n -i "deprecat\|legacy" v0.84.0 -- management/internals/shared/grpc/ shared/management/grpc/ shared/management/networkmap/

# 登录/会话
git diff v0.81.4 v0.84.0 -- management/internals/shared/grpc/server.go
git diff v0.81.4 v0.84.0 -- shared/management/status/error.go   # 空
```
