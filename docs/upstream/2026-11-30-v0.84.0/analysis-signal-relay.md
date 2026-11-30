# Signal 与 Relay 域：上游 v0.81.4 → v0.84.0 评估

> 只读分析。未修改任何受版本控制文件；未在 `refs/netbird` 子模块内执行 checkout/pull/fetch/reset。
> 上游对照来源：`artifacts/upstream-eval-2026-11-30/netbird`（含 v0.81.4…v0.84.0 tag 的独立克隆）。
> 本仓对照基线：HEAD `95615e2`（0.0.59）。
>
> **本文的判定只覆盖 signal / relay 两个域。** `client/internal/peer/conn.go`、`worker_ice.go`、`status.go` 的 0.84 改动（网络切换后 underlay→relay 标记、selected candidate pair 刷新）属 ICE/peer 域，本文不判定（见 §5 U4）。

## 0. 三行摘要

1. 上游在 **v0.84.0 引入了 Signal/Relay 的"Management 签发、绑定 peer 密钥的 Token + 每次连接 Ed25519 证明"鉴权体系**（#8493，含 relay 协议 v2）。该体系**默认关闭**，且 management 对"登录时未上报 `authPubKey` 的对端"继续下发旧 relay token，因此**本仓在默认配置下不受影响**；一旦运维开启 `--peer-auth-required`（上游称之为 flag day），本仓会同时失去 signal 与 relay。
2. 唯一按本仓自定口径构成的**必跟进**项是 **#8380（v0.83.0）**：上游为"注册期间流上零字节 → 扣留响应头的代理永不放行注册确认"补了注册期探针；本仓 `SignalClient::register` 是**完全相同的结构**（`signal.rs:519-561` 等待确认头 + `:1197-1204` 永不发帧的 `PendingStream`），已在代码层确认同构。
3. relay 服务端改为**版本协商**（#8231）：服务端接受 v1/v2 并按 `min(advertised, 2)` 选择；本仓广告 v1、服务端回 v1，**wire 仍然兼容**，无需改动。

| 分类 | 条数 | 编号 |
| --- | --- | --- |
| 必跟进 | 1 | S1 |
| 建议跟进 | 6 | S2、S3、R2、R5、R6、X1（前三个的条件升级见 D1） |
| 可选 | 3 | S7、R13、X5 |
| 不适用 | 14 | S4、S5、R1、R3、R4、R7、R8、R9、R10、R11、R12、X2、X3、X4 |

> 另有一条**基线外已跟进项** S6（#8175 注册等待上界），仅列出供核对，不计入本轮分类。

---

## 1. 总表

"上游证据"列均为 **v0.84.0 树内路径:行**（除注明 tag 的项）；"本仓证据"列为 `client/core/src/…`。

### 1.1 客户端 signal

| # | 上游变更 | 版本/PR | 影响面 | 本仓对应 | 分类 | 上游证据 | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| S1 | 注册等待期每 3s 发一次**自寻址 HEARTBEAT**（unary `Send`），直到确认头到达；理由是"ALB 之类代理在首条消息前扣留 gRPC 响应头" | v0.83.0 #8380（`d23f6315`） | 能否完成 stream 注册（全部 signal 用例的前置） | `signal.rs:519-561` `register()` 只等确认头，请求体是 `:1197-1204` 的 `PendingStream`（永不产出帧）→ 与上游修复前**同构** | **必跟进** | `shared/signal/client/grpc.go:41-50`（常量与理由）、`:398-421`（`probeUntilRegistered`）、`:682-689`（探针=自寻址 HEARTBEAT） | 注册等待期复用已有帧：每 3s 一次自寻址 HEARTBEAT（`signal.rs:675` 的 `send_heartbeat` 语义完全相同），注册成功/失败即停；不新增协议元素、不改服务端 |
| S2 | Signal 侧 peer-auth：`ConnectStream` 与 `Send` **每次调用**带 4 个 metadata（`x-netbird-auth-token-bin` / `-ts` / `-host` / `-sig-bin`），proof 每 5 分钟重签；token 出现或撤回时**主动断流重连**（服务端在注册时记录 peer 是否认证） | v0.84.0 #8493（`4575acbf`） | 与启用了 peer-auth 的 signal 服务端互认 | 无 metadata 注入：`register():519-561`、`send():658-669`；本仓只发 `x-wiretrustee-peer-id`（`signal.rs:530`） | 建议跟进（条件升级为必跟进，见 D1） | `shared/signal/client/auth.go:1-79`、`grpc.go:369-385`、`:582-590`、`:200-215`；`shared/peerauth/wire.go:14-20`；`shared/peerauth/token.go:18`（`AlgoEd25519=2`） | 不实现即保持 legacy（默认可用）；若实现，需要 Ed25519 身份密钥 + token 持久化 + 两处调用点注入 + 认证态变化时重建 stream |
| S3 | Signal 服务端 peer-auth：`--peer-auth-public-keys`（未配置=忽略凭据）、`--peer-auth-required`（无凭据即 `Unauthenticated`）、`--peer-auth-hostnames`、`--peer-auth-check-time`；已认证 peer 的 ID 拒绝 legacy 调用（`PermissionDenied`） | v0.84.0 #8493 | 服务端配置口径；开启 required 后本仓被拒 | `map_grpc_status` 把 `Unauthenticated`/`PermissionDenied` 映射为 `ManagementError::Auth`（`grpc.rs:276-278`）→ `run_events` 直接返回 Err（`signal.rs:1159-1162`），不无限重试 | 建议跟进 | `signal/server/peer_auth.go:103-126`（`authenticate`）、`:230-235`（`legacyTakeoverError`）；`signal/server/signal.go:131-152`（Send 前置鉴权）、`:213-245`（RegisterPeer 鉴权）；`signal/cmd/run.go:392-400`（四个 flag） | 现状安全：失败是**显式 Auth 失败**，不会静默。需在 D1 里决定是否实现，以及是否在 UI/日志里把该失败翻译成"服务端要求对端认证" |
| S4 | Signal 指标扩展（`Send`/转发的 route、result、probe 计数，注册延迟记录位置调整） | v0.84.0 #8680（`223779f1`） | 服务端可观测性；无线上语义 | — | 不适用 | `signal/metrics/app.go`、`signal/server/signal.go:131-176` | 无 |
| S5 | `RegisterPeer` 在 `ListenForMessages` 失败时补 `Deregister`（服务端泄漏修复）；`Registry.Register` 的覆盖逻辑加 auth 判定、指标加 `type=new/replaced` | v0.84.0 #8493 附带 | 服务端内部 | — | 不适用 | `signal/server/signal.go:239-249`；`signal/peer/peer.go:104-131` | 无 |
| S6 | 注册等待上界 10s（`defaultRegistrationTimeout`）——**基线外已跟进项**，列出供核对 | v0.81.x #8175 | 注册等待不得无界 | 已落地：`signal.rs:532-547`（`tokio::time::timeout` 只包等待，不给流加 deadline） | 已跟进（不计入本轮） | `shared/signal/client/grpc.go:42-43` | 无 |
| S7 | `Send` 的 4 次重试阶梯（前两次 `ConnectTimeout`，其后 5s/10s/15s） | 0.81.4 起未变（0.82–0.84 只加了 auth metadata） | 单帧投递的重试次数 | 单次尝试 + `request_timeout`（`signal.rs:658-669`，注释明确"their 4-attempt timeout ladder is deferred"）；失败走 Broken→backoff→重注册（`signal.rs:1052-1066`） | 可选 | `grpc.go:582-620` | 保持现状可接受（失败会整会话重注册）；若要降低对端抖动导致的整体重连，可补阶梯 |

### 1.2 服务端 signal

signal 的 proto 与注册握手的**结构性事实没有变化**，这是本仓多个既有假设仍然成立的关键：

| # | 核实点 | 结论 | 证据 |
| --- | --- | --- | --- |
| S8 | `signalexchange.proto` 是否变化 | **逐字节未变** | `artifacts/upstream-eval-2026-11-30/proto-diffs/shared_management_proto_signalexchange.proto.diff` = 0 字节（同目录 `proto-changes-by-version.txt` 亦只列 daemon/management/proxy_service） |
| S9 | `ConnectStream` 是否开始读客户端流内帧 | **仍然不读**：`SendHeader(successHeader)` 后直接阻塞在 `stream.Context().Done()` | `signal/server/signal.go:186-211` |
| S10 | 注册确认头 | 仍是 `x-wiretrustee-peer-registered: 1` | `signal/server/signal.go:112-118`、`:195-200` |
| S11 | `Send` 的返回体 | 仍是空 `EncryptedMessage`（本地转发路径 `/` dispatcher 路径） | `signal/server/signal.go:131-176` |
| S12 | `forwardingRules`（已 deprecated 概念） | v0.81.4 与 v0.84.0 的 `signal/`+`shared/signal/` 里**都已不存在**该概念 | `git grep -i forwardingrule v0.81.4 / v0.84.0 -- signal/ shared/signal/` 均为空 |
| S13 | legacy 端口 10000 兼容监听 | 保留（仅注释改词） | `signal/cmd/run.go:181-190` |

> 结论：**signal 服务端在默认配置下对本仓完全兼容**，唯一新增的拒绝路径都以 peer-auth 配置为前提。

### 1.3 客户端 relay

| # | 上游变更 | 版本/PR | 影响面 | 本仓对应 | 分类 | 上游证据 | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| R1 | relay 协议 **v2**：`Auth` 变 `[ver][msg][magic][peerID][tokenLen u16][token][扩展区]`、`AuthResponse` 变 `[ver][msg][addrLen u16][addr][扩展区]`；`UnmarshalAuthMsg` 按版本分派；`Send`/接收侧按连接协商版本编码 | v0.82.0 #8231（`1e63b68c`，服务端协商）+ v0.84.0 #8493、#8745/#8747（`f9fed3a4`，扩展区） | 只有**广告 v2** 的客户端才走新信封；v1 帧布局逐字节不变 | 本仓固定 v1：`relay.rs:75`（`PROTOCOL_VERSION=1`）、`:398-456`（编码）、`:458-470`（解码要求 `buf[0]==1`）；`AuthToken` 仍是 `[algo][sig][payload]`（`relay.rs:110-120`、`:263-330`） | 不适用（保持 v1 即兼容） | `shared/relay/messages/message.go:15-27`（常量与 `authEnvelopeMinVersion=2`）、`:344-360`（`MarshalAuthEnvelope`）、`:370-395`（按版本解 Auth）、`:265-275`（`ValidateConnectionVersion`） | 无需动作。**但 v2 是 relay 侧 peer-auth 的唯一载体**：若做 S2 的 relay 半场，必须同步把 `relay.rs:93` 的 212 上限提到 8192（v2 信封≈185B 固定 + ≥64B 证明 + hostname，必然超过 212），并把 `relay.rs` 的编解码全部参数化到"本连接协商版本" |
| R2 | 服务端**继续接受 legacy HMAC 鉴权**；`--auth-secret` 与 `--peer-auth-required` **互斥**（"flag day 时丢掉 secret"）；无 secret 且 required 时 `AuthValidator` 可为 nil | v0.84.0 #8493 | 鉴权口径 | 本仓只实现 HMAC legacy 路径（`relay.rs:251-330`）；token 门闸在 `relay_client.rs:1823-1846` | 建议跟进（条件升级为必跟进） | `relay/cmd/root.go:60-75`（校验与互斥）、`:129-140`（四个 flag）、`:342-350`（`legacyValidator`）；`relay/server/relay.go:63-79`（`validate`：validator 可空） | 现状安全。flag day 后本仓中继进入 `AuthRejected` 的**无限退避重试**（`relay_client.rs:1892-1896` + `:1855-1858`），不会静默也不会致命——需要在 D1 里决定"先支持 peer-auth"还是"接受中继不可用" |
| R3 | 服务端对**每一帧**校验其版本必须等于本连接协商版本（不符则 drop 该帧并继续，而不是断链）；转发时把版本改写成**目标连接**的版本 | v0.84.0 #8493 | 逐帧版本一致性 | 本仓所有出帧固定 v1（`relay.rs:398-456`），服务端协商结果为 v1（因为我们广告 1）→ 一致 | 不适用 | `relay/server/peer.go:118-136`（`ValidateConnectionVersion`）、`:246-265`（`UpdateTransportMsg(msg, dp.version, p.id)`） | 无 |
| R4 | 客户端 relay 重构：每个连接成为一个 `session`（新增 `session.go` 468 行，`client.go` −496/+126），修"**连接成功后、断链监听注册前**读循环退出 → 事件丢失 → `Ready()` 恒 false、重连 guard 从不启动" | v0.84.0 #8605（`68bbe8d8`） | 断链后能否必然重连 | **结构不同，已规避**：本仓 `worker_main` 在同一个循环里直接 `tokio::select!` 等 `run_session` 任务结束（`relay_client.rs:1916-1941`），不存在"连接返回后才登记监听"的窗口，任何退出（含 `network`/`stop`）都回到同一轮状态机（`:1942-1965`） | 不适用（非同构） | `shared/relay/client/guard.go`、`manager.go` 的 diff；本仓 `relay_client.rs:1811-1971` | 无。仅建议在回归里保留"认证成功后立刻断链仍必重连"的用例 |
| R5 | 同一 PR 的另一半：`OpenConn` 命中**已结束的 foreign relay track** 时仍拿到死 client，直接失败而不重拨；改为在 track 锁下检查 session 已结束并重拨 | v0.84.0 #8605 | 外部（foreign）relay 车道的重建 | **存在同构点**：`connector.rs:3951-3953` 命中表项即返回 `entry.client`，**不检查 `state()==Dead`**；表项清理靠另一个任务在 `recv()` 排空后调 `foreign_ended`（`:4091-4100`），是异步的 | 建议跟进（低危） | `shared/relay/client/manager.go`（`errForeignTrackGone` / `DetachSession` / `OpenConn` 重拨） | 复用前判 `state()==Dead`（或 `same_client` 后置校验）即丢弃并新建 client；影响面：窗口期内一次车道打开失败（`relay_client.rs:1617` 的 `open_conn` 会返回 `ConnectionLost`），ICE 侧下次 OFFER 才会再试 |
| R6 | relay **写操作加超时**：quic/ws 两端写都套 10s 定时器，超时即关连接（避免写阻塞把读路径/会话一起卡死） | v0.84.0 #8675（`65da2b40`） | 极端网络下会话能否自愈 | **同构程度中等**：本仓写路径 `reader_loop`/`write_owned`/`send_io`（`relay_client.rs:2398-2478`）**无独立写超时**，只有 35s 入站判死（`:166`、`:2342-2347`）；而 `run_session` 在 `send_io(...).await`（`:2326`、`:2335`、`:2255`）上是**阻塞在分支内**的——若读侧卡在某次写、`IO_CAP=256`（`:191`）队列填满，会话循环无法再走到计时器分支，35s 判死也就不会触发 | 建议跟进 | `relay/server/listener/ws/conn.go`、`listener/quic/conn.go`、`shared/relay/client/dialer/*/conn.go` 的 `writeTimer` | 给写请求加"整帧写入超时"（超时即结束会话交给退避重连），或在 `send_io` 上套 `timeout`；这是**防御性**改动，未实测触发频率（见 U5） |
| R7 | 服务端改为**每目标 peer 一条发送队列**（128，满则丢最旧）替代"发送者阻塞到写入完成"；写入失败按连接处理 | v0.84.0 #8679（`0a6dceac`） | 服务端行为：重载下**丢最旧数据报**而非阻塞发送者 | 本仓不实现服务端 | 不适用 | `relay/server/peer.go:337-355`（`enqueueTransport`/`dropOldestQueued`）、`:357-380`（`sendLoop`） | 无。仅需知晓：中继在目标侧拥塞时会**静默丢最旧帧**，WG 侧靠丢包重传消化 |
| R8 | 服务端 peer-state 通知按传输上限分片、发布不阻塞监听者、healthcheck 发送不阻塞、替换 peer 时在锁外关闭 | v0.84.0 #8573/#8556/#8561/#8560 | 服务端内部 | — | 不适用 | `shared/relay/messages/peer_state.go:40-75`；`relay/server/store/listener.go`（重写）；`relay/server/store/store.go:36-58` | 无 |
| R9 | 按 IP 连接 relay 时**仍用 FQDN 作 Host 头**（`requestHost`） | v0.83.0 #8359（`678aff07`） | 有"解析 IP + 保留 FQDN"两段式拨号的客户端 | 本仓按 URL 主机名直连，Host 头由 URL 派生：`relay_client.rs:501`（`host_header()`）→ `:2093-2095` | 不适用 | `shared/relay/client/dialer/ws/ws.go:86-101`（`requestHost`） | 无 |
| R10 | 客户端 relay 的 manager/picker/guard 全部改为 session 交接（picker 显式 hand-over、失败候选逐个关闭） | v0.84.0 #8605 | 上游实现内部 | 本仓是独立实现（`:1973-2045` `dial_first_win`，先到先用、其余丢弃） | 不适用 | `shared/relay/client/picker.go`、`guard.go` | 无 |
| R11 | `shared/relay/auth/hmac.TokenStore` 可同时承载 legacy token 与 auth token（`UpdateAuthToken`/`Credentials`） | v0.84.0 #8493 | 上游实现内部 | 本仓 `AuthToken` 只有 HMAC 形态（`relay.rs:251-330`） | 不适用 | `shared/relay/auth/hmac/store.go:1-65` | 若做 peer-auth，本仓需要一个并行的"绑定 token"类型，不能复用 `AuthToken`（算法字节 1 vs 2） |
| R12 | QUIC 单报文上限 `QUICMaxDatagramSize=1188`，服务端按传输上限分片 | v0.84.0 #8573 | 仅 quic 传输 | 本仓只有 ws 传输 | 不适用 | `shared/relay/constants.go:11-25` | 无 |
| R13 | 服务端 healthcheck 发送改为**非阻塞投递**（通道满则跳过本次） | v0.84.0 #8561 | 服务端内部 | — | 可选 | `shared/relay/healthcheck/sender.go:94-125` | 无 |

### 1.4 跨域（配置/协议面）

| # | 上游变更 | 版本/PR | 影响面 | 本仓对应 | 分类 | 上游证据 | 建议动作 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| X1 | `management.proto` 新增 `NetbirdConfig.authToken = 7`（"设置后**替代** relay token 字段，并让 peer 用它认证 Signal/Relay"）与 `PeerKeys.authPubKey = 3`（peer 的 Ed25519 签名公钥） | v0.84.0 #8493 | 配置面：本仓未来能否拿到任何 relay token | **现状安全**：本仓 `LoginRequest.PeerKeys` 只填 `sshPubKey`/`wgPubKey`（`grpc.rs:648-652`），不带 `authPubKey` → management 判定为 legacy peer，**继续下发旧 relay token**。若哪天补上 `authPubKey` 却不实现 token 消费，会同时失去 legacy token → 中继彻底不可用 | 建议跟进（= D1 的技术前提） | `shared/management/proto/management.proto:193-197`（`authPubKey`）、`:343-348`（`authToken`，注释原文 "replaces the Relay token fields"）；`management/internals/shared/grpc/peer_auth.go:15-25`（缺 key ⇒ legacy）、`:31-47`（`relayCredentials`：有 authToken 就**不再发** relay token）；`token_mgr.go:163-170`（`GenerateAuthToken` 的 nil 条件） | 两件事必须一起做或都不做：上报 `authPubKey` ⟺ 消费 `authToken`。当前状态（都不做）是自洽的 |
| X2 | `combined/config.yaml.example` 新增 `peerAuth` 配置块（`signingKeyFile` / `hostnames` / `required: false` / `checkTime: false`），注释写明"**默认关闭**"、启用 required 时"remove authSecret" | v0.84.0 #8493 | 部署面 | — | 不适用 | `combined/config.yaml.example:141-149` | 无；但这是 D1 的时间窗判据（见 U2） |
| X3 | `client/proto/daemon.proto`：`ClaimProfile`、`RespondApproval`、VNC 状态/策略、`serverVNCAllowed`、`sysHardwareUUID` 等 | v0.84.0 | 桌面 daemon/UI/VNC | 本仓不实现 daemon、不实现 VNC | 不适用 | `client/proto/daemon.proto`（diff 全文） | 无 |
| X4 | eMudhra CA 弃信（`[client,proxy,management,signal,relay] Distrust compromised eMudhra CA keys`） | v0.84.0 #8326（`c051ca8f`） | 证书信任链 | 属信任域（本仓根证书是**注入**的 `GrpcTlsConfig`，不走系统库） | 不适用（本域） | 见信任线报告 | 交由信任/证书线判定 |
| X5 | h2c（明文 HTTP/2）监听广播 `SETTINGS_MAX_FRAME_SIZE = 16 KiB`（Go 默认 1 MiB） | **未发布**，main-only #8743（`217a7320`），不在 v0.84.0 | 仅"无 TLS 的 signal 部署"下的 HTTP/2 帧上限 | 本仓只在 `protocol != HTTPS` 时走明文；tonic/h2 按对端 SETTINGS 分帧，signal 帧远小于 16 KiB | 可选 | `signal/cmd/run.go`（`h2cMaxReadFrameSize`） | 无。留意下一版是否把同样的限制带到 TLS 路径 |

---

## 2. 必跟进的详细论证（S1 #8380）

### 2.1 上游改了什么

`v0.81.4` 的注册流程是：开 `ConnectStream` → **什么也不发** → 等响应头 `x-wiretrustee-peer-registered`（10s 超时，#8175 加的）。`v0.83.0`（#8380）加了一个 3s 周期的**自寻址 HEARTBEAT**（走 unary `Send`，`Key == RemoteKey == 自己的 WG 公钥`），直到确认头到达才停止：

- 常量与理由：`shared/signal/client/grpc.go:41-50` — "Proxies such as AWS ALB withhold gRPC response headers until the first message. The heartbeat is repeated because one that reaches the server before the stream is registered is dropped, and spaced so a stream that waits out defaultRegistrationTimeout sends at most three."
- 实现：`grpc.go:398-421`（`probeUntilRegistered`，`defer stopProbes()`）；探针帧就是 `grpc.go:682-689` 的 `sendReceiveProbe`。
- 机理：服务端在 `RegisterPeer` 里**先注册、后** `SendHeader`（`signal/server/signal.go:186-200`）。unary `Send` 到达后，服务端按 `RemoteKey` 在我们自己的 registry 里查到本 peer，把帧写回我们的 `ConnectStream`（`signal.go:145-150` 的本地转发分支）→ 服务端在流上写出第一条消息 → 被扣留的响应头随之放行。探针若早于注册到达则被丢弃（故需重复）。

### 2.2 为什么本仓同构

- `SignalClient::register`（`client/core/src/signal.rs:519-561`）：`tonic::Request::new(PendingStream)` + `tokio::time::timeout(self.request_timeout, …connect_stream…)`，然后要求响应 metadata 里有 `HEADER_REGISTERED`，否则 `ManagementError::Parse`。
- `PendingStream`（`:1197-1204`）：`poll_next` 恒 `Pending` —— **永不产出帧**。这正是本仓刻意为之（N10b：服务端不读流内帧，所以结构上禁掉流内发送）。
- 后果与上游修复前**逐字对应**：只要 signal 前面有一层"首条消息前不放行响应头"的 L7 代理/负载均衡，本仓每次注册都会 10s 超时 → `Broken` → 退避 → 再注册，**永远连不上**，且日志里只有 Parse/Timeout，看不出根因。

### 2.3 实现代价（为什么判"必跟进"而不是"建议"）

不需要新协议元素：本仓已有完全相同的帧（`signal.rs:675-685` `send_heartbeat`，`build_message` 的 `Key = RemoteKey = 自己`），只是目前只在接收看门狗里用（`:1102-1136`）。需要的是把这一帧接进注册等待窗（并发到 `connect_stream` 的 future 上，注册成功即停）。服务端零改动。

> 触发条件是部署相关（见 U1）。但"必跟进"的判据是**本仓结构缺陷已被上游以同域同构方式修复**，这一点已逐行确认，故不因触发概率而改判。

---

## 3. 建议跟进的详细论证

### 3.1 S2/S3/X1/R1/R2：peer-auth（#8493）与 relay v2

**上游完整链条**（都在 v0.84.0）：

1. **客户端上报签名公钥**：`LoginRequest.PeerKeys.authPubKey`（`management.proto:193-197`）。
2. **Management 签发绑定 token**（仅当 ① management 配了 `peerAuth.signingKeyFile` ② peer 上报了 `authPubKey`）：`peerauth.IssueEd25519Token`，内容 = `{algo=2, keyID, expiry, WGPub, AuthPub}` + Ed25519 签名（`shared/peerauth/token.go:89-122`；算法/尺寸常量 `:18-31`）。**并且此时不再下发 legacy relay token**（`management/.../peer_auth.go:31-47`）。
3. **客户端每次连接出示 token + 证明**（proof = 对 `"netbird-peer-auth-proof-v1" || service || len(token) || token || ts || len(host) || host` 的签名，`shared/peerauth/proof.go:132-146`；签发在 `:42-55`）：
   - Signal：4 个 metadata（`wire.go:14-20`），`ConnectStream` 与**每次** `Send` 都带（`grpc.go:369-385`、`:582-590`）；
   - Relay：**协议 v2 信封的扩展区**（`wire.go:44-70` + `MarshalAuthEnvelope`）。
4. **服务端校验**（verifier 只持有 management 公钥，无法自造 token）：token 签名 → 过期 → proof 签名/hostname/时间 → **peerID 必须等于 token 里的 WGPub**（relay：`handshake.go:166-176` `HashID(t.WGPub)`；signal：`peer_auth.go:128-146` `t.WGPub.String() != peerKey`）。
5. **迁移策略**：三处开关全部默认关闭；关闭时旧路径逐字节不变（见 S9-S11、R2）。

**本仓现状与本域判定**：

- 不实现 = 一直走 legacy。**默认兼容**，这点由三方证据共同保证：management 的 `GenerateAuthToken` 对无 `authPubKey` 的对端返回 nil（`token_mgr.go:163-170`）、signal 的 `newPeerAuth` 无 key 时返回 nil（`signal/server/peer_auth.go:57-84`）、relay 的 `validateLegacy` 在非 required 时走 HMAC validator（`handshake.go:154-163`）。
- 风险只有一个：**flag day**。运维按上游文档启用 `--peer-auth-required` / `peerAuth.required: true` 后：signal 立刻 `Unauthenticated`（本仓表现为**显式 Auth 失败并停止**，`grpc.rs:276-278` + `signal.rs:1159-1162`）；relay 立刻被关闭连接（本仓表现为 `AuthRejected` 的**无限退避重试**）。两者都不会静默降级，这符合本仓 fail-closed 取向。
- 因此判"建议跟进"而非"必跟进"：默认部署无影响，且本仓无法被"单方面"推进 flag day（management 以 `authPubKey` 缺席识别 legacy 对端）。

> **注意实现顺序陷阱（X1）**：`authPubKey` 上报与 `authToken` 消费必须同时落地。只做前者（例如为对齐 proto 而顺手填字段）会让 management 停发 legacy relay token，而本仓 `relay_apply` 读的仍是 `RelayServers.token_payload/token_signature`（`connector.rs:2467-2478`）→ token 非法 → **中继整体不可用**（`relay_client.rs:1823-1846` 门闸拒绝拨号）。

### 3.2 R5：foreign relay track 的死 client 复用

- 上游在 #8605 里专门修了这一段（commit message："Redial when OpenConn finds an ended foreign relay track … The track now keeps its session, and OpenConn evicts an ended track itself and dials once more"）。
- 本仓对应：`connector.rs:3950-3953` 命中即返回，不判状态；`foreign_ended`（`:4091-4100`）由另一个任务的 `recv()` 排空触发，是异步清理。窗口 = 会话结束到最后一条 `recv()` 被消费之间。
- 后果有限：该窗口内的车道打开会拿到死 client → `open_conn` 返回 `ConnectionLost`（`relay_client.rs:1617-1650`），该 peer 的 relayed 车道延迟到下一次 OFFER 才重建（`spawn_requested_lanes` 只在 `lane_requests` 里有请求时动作，`:4329-4402`）。
- 建议的最小修复：`foreign_client` 返回前判 `state()==Dead` → 走"退役 + 新建"，与上游口径一致。

### 3.3 R6：relay 写路径无超时

- 上游 #8675 的动机是"bound relay writes with a timeout"，两个方向（服务端 listener、客户端 dialer）都加了 `writeTimer`（10s）。
- 本仓的结构是"读侧独占 socket、写请求经 `IoReq` 队列"（`relay_client.rs:2210-2212`、`:2398-2478`）。这条设计的收益是"读不会被写取消"，代价是：**写挂住时没有任何本地计时器**，只能等 TCP/WS 层自己报错。会话的 35s 判死（`:2342-2347`）在被 `send_io(...).await` 阻塞时无法触发（`send_io` 只在 `IO_CAP=256` 队列满时阻塞，见 `:191`、`:2466-2478`）。
- 触发条件较窄（读侧卡在写 + 队列积压到 256），所以我判"建议跟进"而不是"必跟进"，并把它列入未实测项（U5）。

---

## 4. 必须人工决定

| # | 决定 | 触发时点 | 选项与取舍 |
| --- | --- | --- | --- |
| D1 | **是否实现 Management 签发的 peer-auth（Signal metadata + Relay v2）** | 运维启用 `--peer-auth-required` / `peerAuth.required: true` 之前；或上游改成"对未上报 authPubKey 的对端也发 authToken"（U2）之前 | ① 不实现（现状）：成本 0，代价 = flag day 后本仓同时失去 signal+relay，且只能靠日志解释；② 只做 Signal 半场：成本低（Ed25519 key + 4 metadata + 两处注入），解决 signal；③ 全做：另需 relay 协议 v2 全链路（`relay.rs` 编解码按连接版本参数化 + `MAX_HANDSHAKE_SIZE` 212→8192 + `AuthToken` 之外的新 token 类型 + 帧长上限重构），工作量明显大于 Signal 半场。**建议：先记入路线图，按 U2 的观测结果决定是否提前；不要只做 X1 的字段上报** |
| D2 | **relay token 过期即断（有意偏离）是否保留** | 常规 | 现状：会话在 token 到期瞬间结束（`relay_client.rs:2349-2354`），即使期间刷新了新 token 也不延长在途会话（`expires_at_unix` 是会话开始时的快照，`:2120-2129`、`:2217-2218`；`update_token` 明确"不重连"，`connector.rs:2454-2456`、`:2496`）。上游从 0.81.4 到 0.84.0 **完全不检查**在途 token（`shared/relay/client/session.go` 里无 expiry 逻辑），因此本仓更严**不与新语义冲突**；代价是**默认 12h TTL（`token_mgr.go:27`）一次中继会话重建**——重建本身是立即重拨（`round=0` fast reconnect，无退避：`relay_client.rs:1849-1858`），但该 peer 的 relayed 车道要等下一次 OFFER 或 pump 轮询（500ms tick，`connector.rs:4687`）才恢复。保留 / 改为"刷新即延长"（成本：把 deadline 改为随 token 版本更新）。**建议保留，但在文档里写清 TTL 抖动的来源** |
| D3 | S1（#8380 注册探针）的排期 | 下一次版本 | 判为必跟进，但是否本轮落由人定；改动小、风险低、可与看门狗复用同一帧 |
| D4 | R5（foreign 死 client 复用）是否本轮修 | 下一次触碰 relay 车道代码时 | 修复面很小；不修的唯一后果是窗口内一次车道打开失败 |

---

## 5. 未核实项

| # | 未核实的事 | 为什么没核实 | 影响 |
| --- | --- | --- | --- |
| U1 | 我们的 signal 前面是否真有"扣留响应头"的 L7 代理（ALB/nginx-ingress 等） | 需要部署拓扑，仓库内无证据 | 决定 S1 的**实际**触发概率（不影响其分类） |
| U2 | 官方 SaaS / 官方 docker-compose 模板是否在 0.84 之后默认启用 peer-auth | 只 grep 了 v0.84.0 仓库的 `combined/config.yaml.example` 与基础设施文件，未见默认启用；未核对 SaaS 私有配置 | 决定 D1 的时间窗 |
| U3 | #8743（h2c 广播 16 KiB frame）是否会在下一版扩展到 TLS 路径 | 该提交**未发布**（v0.84.0 之后 main），只读了这一条 | 若扩展到 TLS 且帧更大，需要复核 tonic 的写分片；当前无影响 |
| U4 | `client/internal/peer/conn.go`（+137/−8）、`worker_ice.go`（+143/−20）、`status.go`（+150/−37）的 0.84 语义 | 属 ICE/peer 域，按分工不在本文判定；只扫了与 relay 相关的 `MoveMarkedToRelay` / underlay 标记（#8288） | 若 ICE 线判定其中涉及"中继路径可用性判定"，需要与本文件 D2/R6 对齐 |
| U5 | R6 的写阻塞是否真会在现网出现 | 只做了代码路径推断，未做故障注入/压测 | 决定 R6 的优先级（现判建议跟进） |
| U6 | `--peer-auth-check-time` 与 HarmonyOS 设备时钟漂移的关系 | 默认关闭，且需要设备侧实测 | 只有启用 check-time 的部署才会遇到 |
| U7 | v0.84.0 之后（main 上 12 个未发布提交）是否还有本域改动 | 已 `git log v0.84.0..main -- relay/ signal/ shared/signal/ shared/relay/ shared/peerauth/`：只有 2 条，其中 #8745 已 cherry-pick 进 v0.84.0（`f9fed3a4`），#8743 未发布；**更远的 roadmap/PR 队列未读** | 影响 D1 的时间窗 |

---

## 附 A：`signal.rs` 状态机 vs v0.84.0 `shared/signal/client/grpc.go` 逐段语义差异

| 环节 | 上游 v0.84.0 | 本仓 0.0.59 | 差异性质 |
| --- | --- | --- | --- |
| 注册请求 | 带 `x-wiretrustee-peer-id` + 可选 auth metadata（`grpc.go:367-378`） | 只带 `x-wiretrustee-peer-id`（`signal.rs:519-530`） | S2（可选项） |
| 注册等待 | 10s 定时器取消流上下文（`grpc.go:391-396`，`awaitRegistration`）**+ 3s 探针**（`:398-421`） | 10s `tokio::time::timeout` 只包等待（`signal.rs:545-548`），**无探针** | **S1（必跟进）** |
| 确认头 | 缺 `x-wiretrustee-peer-registered` → 失败重试（`grpc.go:383-390`） | 同（`signal.rs:549-560`） | 一致 |
| 出帧 | unary `Send`，4 次重试阶梯（`grpc.go:582-620`） | unary `Send`，单次 + 超时（`signal.rs:658-669`） | S7（可选） |
| 流内发送 | 有 `SendToStream` 但引擎无调用者 | 结构上不可能（`PendingStream`，`:1197-1204`） | 本仓更严，且服务端确认不读（S9） |
| 接收 | `Recv` 循环 + 周期 watchdog（常量区 `grpc.go:29-50`） | `Streaming::message()` + 20s 探针 / 30s 判死（`signal.rs:1006-1015`、`:1102-1155`） | 阈值不同，语义同级（已在文档中说明） |
| 断链 | 循环内 backoff 后重注册（`grpc.go:230-300`） | `Broken` → backoff → 重注册（`signal.rs:1169-1183`） | 一致（参数独立） |
| Auth 类错误 | 不重试 | `ManagementError::Auth` 立即返回（`signal.rs:1159-1162`） | 一致 |
| HEARTBEAT 帧 | 两种用途：看门狗探针 + **注册期探针** | 只有看门狗（`:675`、`:1102-1136`） | 帧已具备，缺 S1 的第二种用途 |
| `sessionId` / candidate / `relayServerAddress` | 0.82–0.84 **未变**（`signalexchange.proto` 逐字节未变；`client.go`/`signaler.go` 的 marshal 未变） | `build_message`（`signal.rs:629-651`）字段集继续匹配 | 无影响 |

## 附 B：relay 版本协商的互通判定（为何"不适用"而不是"必跟进"）

```
本仓（v1 客户端）            v0.84.0 relay 服务端
   Auth 帧: ver=1  ──────►  ReadVersion(任意非 0) → UnmarshalAuthMsg(ver=1 分支 = 旧布局)
                            UnmarshalAuthExtension(ver=1) = nil
                            UnmarshalRelayExtension(nil) = ErrNoProof
                            → validateLegacy: required? 否 → HMAC validator（--auth-secret 仍配着）
                            selectedVersion = min(1, 2) = 1
   AuthResponse: ver=1 ◄──  preparedMsg.authResponse(1)（v1 旧布局，不带长度前缀）
   后续所有帧: ver=1   ──►  ValidateConnectionVersion(msg, 1) ✔
```

服务端**只有**在 `--peer-auth-required` 且没有 `--auth-secret` 时才会拒绝这条路径（`relay/cmd/root.go:69-75` + `handshake.go:154-157`）—— 也就是 flag day，归入 R2/D1。
