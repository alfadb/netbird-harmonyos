# 上次调研遗留事项复查 + 其余上游子域归类

> 目的：回答「v0.78.1→v0.81.4 那轮调研留下的待跟进/缺口/未核实，在 NetBird **v0.84.0** 与本仓 **0.0.59**（`95615e2`）下还成不成立」；并把当时没覆盖的上游子域各归一句话。
> 性质：**只读分析**。不改任何受版本控制文件，未在 `refs/netbird` 内做任何写操作；git 只用只读命令（`log`/`show`/`diff`/`grep`/`ls-tree`/`merge-base --is-ancestor`/`tag --list`），唯一的网络调用是 §3.5 那一次 GitHub compare。
> 证据源：本仓 `95615e2`；上游独立克隆 `artifacts/upstream-eval-2026-11-30/netbird`（tag `v0.84.0` = `22eac80d`，2026-11-27）；同目录 `commits-*.tsv` / `release-*.md` / `numstat.tsv`；上次报告 `docs/upstream/*.md`；盘点 `our-client-inventory.md`。
> 时间：2026-11-30。基线 pin 仍是 v0.81.4（`7e791d3e`），本次**没有**改 pin。

## 0. 三行摘要

1. **31 个可核查单元里只有 1 条仍是缺口**：证书姿态检查（`certificateProofs`/`certificateChallenge`）。其余：已处理 7、上游已变 1、不成立 20、待核 2。
2. **翻转结论的不是上游，是本仓自己的结构**：20 条「不成立」几乎全部因为「本仓没有那个部件」（无 Go 工具链、无 wireguard-go、无 daemon IPC、无客户端防火墙、无安装脚本、无 Windows 组件）。上游 0.82–0.84 对这批机制**没有一条做了推翻性改动**；唯一真正改了机制的是 components 默认化（`#8662`），但**没有**破掉本仓声明的 `syncMessageVersion=0`（见 B6）。
3. **真正的风险已不在遗留清单里**，而在 0.82–0.84 新增的四个接触面：Signal/Relay 的 peer 认证（opt-in，运维一开就改变兼容口径）、HA 延迟选路（本仓完全不保留 latency）、relay 写超时/早断链、PKCE 回调端口回退。清单外新增 4 条，逐条见 §4。

## 1. 口径说明（与盘点文件的两处不一致，先声明）

- 盘点文件 §1.5 说「21 条 + 7 条」。逐行核对：**表 A 实际列出 A1–A11 共 11 个编号**，其中 A3 是 12 个子条目的父行；**表 B 实际列出 B1–B8 共 8 行**（标题写 7）。本报告按 **31 个可核查单元**处理（A1–A11 = 11 + A3.1–A3.12 = 12 + B1–B8 = 8）。
- 报告行号一律指仓库内 `docs/upstream/*.md` 的当前行号（该文件未改动，行号稳定）。

## 2. 第一部分：遗留事项逐条复查表

结论口径：**仍缺口** = 本仓未处理且上游机制仍在；**已处理** = 本仓已有对应实现（给 文件:行 / commit）；**上游已变** = 该机制在 0.82–0.84 又被改或移除；**不成立** = 对本仓结构上不适用；**待核** = 本次未能取证。

| 条目 | 报告行号 | 上游机制 / PR | 上游 v0.84.0 现状 | 本仓 0.0.59 现状 | 结论 | 证据 |
| --- | --- | --- | --- | --- | --- | --- |
| A1 `#7532` wireguard-go `8bf8fa968f1a` | 报告一 L465 | fork 修复 keepalive buffer-pool 卡死、timer 路径非阻塞、netstack 关停幂等 | **仍是同一机制、且已前进 3 个提交**：`8bf8fa9` 是当前依赖 `0de46b3` 的祖先（compare `status=ahead, ahead_by=3, behind_by=0`），中间 `d2b1ce9`（fork #23）新增 `Peer.ClearEndpoint` | 本仓数据面是 **BoringTun（Rust FFI）**，无 wireguard-go、无 netstack；`btkeep.rs` 保 14 个 ffi 符号 | 不成立 | compare API（1 次）：`api.github.com/repos/netbirdio/wireguard-go/compare/8bf8fa968f1a...0de46b309cdb` → `"ahead_by":3`；`go.mod.diff`（replace 删除，改为直接依赖 `0de46b3`）；`client/core/src/btkeep.rs`、`wg_device.rs` |
| A2 「真正的缺口 = 0.79 的 1 条 + 0.80 的 12 条」 | 报告一 L453 | 口径陈述 | 口径已过期：那 13 条里 6 条是 Windows/桌面专属，1 条是 wireguard-go，2 条是服务端/proxy；且 cherry-pick 拓扑（25 个 release-only 提交）让「按 main 数」不再有意义 | — | 不成立（口径过期） | `topology.txt`；`our-client-inventory.md` §1.4 |
| A3 「0.80.0 的 12 条对跟 main 走的客户端全部为缺口」 | 报告一 L472 | 标题口径 | 同 A2 | — | 不成立（口径过期） | 同上 + 下表逐条 |
| A3.1 `#7490` relay 断链不通知 peer → 状态陈旧 | 报告一 L476 | relay 断开要触发 peer 状态更新 | 机制仍在，**且 0.84.0 又修两处同域缺陷**：`#8605` 早断链后连接「假死」（`68bbe8d8`）、`#8675` relay 写无上界（`65da2b40`） | **已修**：`connector.rs:4621-4682` `relay_carrier_pump` 三条终态统一 `finish_transport_unavailable()`；`connector.rs:4605` 定义（detach_all + transport down + abort pending） | 已处理 | `d9144fe`（0.0.55）；`connector.rs:4605/4633/4643/4682` |
| A3.2 `#7633` shared socket 源地址经 connected UDP probe 解析 | 报告一 L477 | 共享 socket 模式下用已连接 UDP 探针取本机源地址 | 机制在（`client/iface/bind` 侧） | 结构不同：本仓 host 候选**来自接口枚举**（`ice.rs:480-565` 的 interface source seam），不是「从共享 socket 反推源地址」；共享 socket 只用于 sendto（`ice_mux.rs:376/418`） | 不成立 | `ice.rs:480-565`、`ice_mux.rs:376/418` |
| A3.3 `#7632` 清单个 peer endpoint 误清全部 | 报告一 L478 | 清 endpoint 的作用域错误 | 机制在；上游的正解落在 fork 的 `ClearEndpoint`（`d2b1ce9`），netbird 侧不再「删了重加」 | **无此错误**：`wg_device.rs:2004-2013` `recycle_endpoint(pub_key_b64)` 按公钥定位单个 peer，只清该 peer 的 `endpoint`/`egress_fd`/`egress_local`；全量 `clear()`（`:1921-1930`）只用于 connector stop 语义 | 不成立 | `wg_device.rs:1921-1930`、`:2004-2013`、`:2015-2030` |
| A3.4 `#7676` daemon IPC 接收上限 4MB→16MB | 报告一 L479 | daemon↔CLI gRPC 单帧上限 | **已参数化**：`client/internal/daemonaddr/grpc.go:11-19`，默认 `16 MiB`，可用 `NB_DAEMON_GRPC_MAX_MSG_SIZE` 覆盖 | 本仓**没有 daemon IPC 这一跳**（NAPI 直连进程内 core），`daemon.proto` 也没引入 | 不成立 | 本仓库内无 `daemon.proto`/无 daemon client；§6 待核列了同类风险（sync 单帧 > tonic 默认 4MiB） |
| A3.5 `#7550` session deadline 在 status 读锁下读取 | 报告一 L480 | 到期时间与状态锁的竞争 | 机制在（`client/internal/engine_authsession.go` 侧） | **无此竞争形状**：本仓 deadline 是单锁单写者的 `SessionDeadline` 三态（`connector.rs:2803-2804` 与 `:7336` 都经同一把 `shared.lock()` 写入），状态文档从同一值派生 | 不成立 | `connector.rs:2803-2804`、`:5063-5064`、`:7336`、`:8909-8918` |
| A3.6 `#7624` 无防火墙时跳过路由防火墙规则计算 | 报告一 L481 | 无防火墙时省掉 route firewall 计算 | 机制在（`client/internal/engine.go:1079`） | 本仓**不消费也不计算**任何防火墙规则（`NetworkMap.FirewallRules`(8)/`routesFirewallRules`(10) 零引用） | 不成立 | `our-client-inventory.md` §2.3；`network_map.rs:385-416` 只读 7 个字段 |
| A3.7 `#7889` Windows IPC 只按 SID 认 LocalSystem | 报告一 L482 | Windows 本地提权判定 | 机制在（`client/cmd/service_pipe_windows.go`） | 无 Windows 组件 | 不成立 | 本仓平台 = HarmonyOS |
| A3.8 `#7563` Windows 退出删空 GPO DNS 策略 | 报告一 L483 | Windows GPO DNS 清理 | 机制在 | 同上 | 不成立 | — |
| A3.9 `#7584` Windows 校验已保存 service 参数 + 固定 netsh | 报告一 L484 | Windows 服务配置硬化 | 机制在 | 同上 | 不成立 | — |
| A3.10 `#7545`/`#7534` 安装脚本强制 HTTPS + 私有临时目录 | 报告一 L485 | 安装/升级下载链路 | 机制在（`infrastructure_files/*.sh`，本轮 +369 行） | 本仓**没有分发用安装脚本或自更新器**（只有开发构建脚本，`git ls-files` 无 install/update 路径） | 不成立 | `git ls-files \| grep -E '\.sh$'` 全为 `scripts/`、`spikes/`、`client/*/build.sh` |
| A3.11 `#7561`/`#7589` 读 X-Real-IP + 处理空 trusted peer | 报告一 L486 | 管理端取 peer 连接 IP | 机制在（management 侧） | 服务端取 IP 的行为，客户端不参与；本仓不发 `networkAddresses`（`PeerSystemMeta` 只填 5 字段） | 不成立 | `grpc.rs:817-831` |
| A3.12 `#7630`/`#7590` proxy 记版本 + 私有 service 被拒即关连接 | 报告一 L487 | proxy 侧连接生命周期 | 机制在，且 0.84.0 又改（`#8576` 403/404/401 语义） | proxy↔management 内部协议；本仓不实现 reverse-proxy 客户端 | 不成立 | `proxy_service.proto` 未引入 |
| A4 「这四条（`#7490 #7633 #7632 #7676`）是最该补的实现项」 | 报告一 L598 | 优先级判断 | — | 逐条落定：1 条已处理（A3.1）、3 条不成立（A3.2/A3.3/A3.4），**没有一条以原形态构成本仓待办** | 不成立（判断被结构推翻） | 见上 4 行 |
| A5 `#7561`/`#7589` 对跟 main 走的客户端「仍是缺口」（cherry-pick 口径） | 报告一 L455 | cherry-pick 造成的口径差 | 0.82 起全部 release 仍切在 `release-X.Y`，口径陷阱不变 | 同 A3.11，服务端行为 | 不成立 | `topology.txt` |
| A6 `#7222` 幽灵条目 | 报告一 L529、L584 | note 声明「cloud API spec 进 public OpenAPI + REST client」，PR 404 | **改动本身可验证**：`shared/management/http/api/openapi.yml` 在 v0.80.0 有 32 行 `x-cloud-only: true`、v0.81.4 与 v0.84.0 各 21 行 → note 的 PR 号是串号/幽灵，改动是真的（v0.79.0 不在本克隆的 tag 集里，无法做「引入前」对照） | 本仓 REST 面是 mock 骨架，不用该 spec | 不成立（已核实=与本仓无关） | `git grep -c 'x-cloud-only' <tag> -- shared/management/http/api/openapi.yml`；`git ls-tree -r --name-only v0.80.0 \| grep http/api/openapi` |
| A7 证书姿态检查（`certificateProofs`/`certificateChallenge`） | 报告二 L417 | 客户端须对 management 下发的 nonce 用证书私钥签名，经 `PeerSystemMeta.certificateProofs` 回传 | **机制原样存在且未改**：proto 字段未动（`Checks.certificateChallenge=2`、`PeerSystemMeta.certificateProofs=20`），`shared/management/client/grpc.go:1037-1071` 仍在拼 proofs；0.82–0.84 只改了 Windows 会话属主匹配（SID，`desktopuser_windows.go`） | **完全未实现**：`grep -ri 'certificateproof\|posture' client/core/src` → 0 命中；两份 proto 里字段在，但生产代码零引用，`build_peer_system_meta` 留 `Default` | **仍缺口** | `client/core/proto/management.proto:278,719-731`；`grpc.rs:817-831`；`git diff v0.81.4 v0.84.0 -- client/internal/certproof` = 仅 Windows SID + 注释（170/25 行含测试） |
| A8 `SessionExtend`「建议跟进」 | 报告二 L442-443 | `PKCEAuthorizationFlowRequest.SessionExtend` + 「登录流程 vs 会话续期」两件事 | proto 字段未动；服务端 `applySessionExtendFlowPolicy` 仍在（`management/internals/shared/grpc/server.go`） | **两件事都已实现且被显式区分**：①`grpc.rs:505-521` `get_pkce_authorization_flow(session_extend)` 构造 `PkceAuthorizationFlowRequest{session_extend}`，注释写明 `true` = 续期流、`false` = 登录/注册流；②`grpc.rs:745-785` `extend_auth_session()` 走 **`ExtendAuthSession` rpc**（会话续期，返回新 `session_expires_at`）。调用方：`account_auth.rs:200-209`（`session_extend` 输入字段）→`:327`；`:567` → `extend_auth_session` | 已处理 | `grpc.rs:490-521`、`:745-785`；`account_auth.rs:51/200-209/327/567` |
| A9 eMudhra 中间 CA distrust + Go 1.26.10 | 报告二 L489 | Go `crypto/x509` 内置 8 个失陷中间 CA 的拒绝名单 | `toolchain go1.26.10` **在 v0.81.4 就已存在**（`git show <tag>:go.mod` 实测三个 tag 全同）；main 上的 `c051ca8f`(#8326) 其实**不在 v0.81.4 的祖先链里**——它是 release-0.81 分支上 cherry-pick 的副本，属「同一改动两个 sha」。0.82–0.84 无后续 | **结构不适用**：本仓无 Go；TLS 走 rustls，且**只信任壳注入的 CA PEM**，永不读系统库也永不用 webpki 根（`grpc.rs:63-69/140-141/179`、`management.rs:289/333-340`） | 不成立 | `for t in v0.81.4 v0.82.0 v0.84.0; do git show $t:go.mod \| grep toolchain; done` → 三处均 `go1.26.10`；`git merge-base --is-ancestor c051ca8f v0.81.4` → NO；`grpc.rs:63-69`、`:140-141`、`:179`；`management.rs:289`、`:333-340` |
| A10 「各 PR 实际 diff 未读代码」 | 报告一 L587 | 证据强度自评 | — | 本轮已读关键条目代码：relay `handshake.go`/`peer.go`、signal `peer_auth.go`、certproof、acl、`sync_message_versions.go`、`token_mgr.go`、`daemonaddr/grpc.go`、management.proto 全文 diff | 已处理（对关键条目） | 本文件 §2/§3 各行证据列 |
| A11 「官方移动端落后 → 不能作为对齐基线」 | 报告二 L605、L670 | 方法论 | 本轮未抓 android-client/ios-client 新 tag；但上游 core 侧 `client/ios` 6 文件、`client/android` 2 文件仍在本区间被改 → 其 submodule pin 必然又动过 | 结论方向不变：**仍不能**用官方移动端版本反推 core 行为 | 待核 | `client-subdomain-aggregate.tsv`（ios 6 / android 2） |
| B1 `#7222` 到底对应什么 | 报告一 L584 | 同上 A6 | 同上 | 同上 | 不成立（已核实） | 同 A6 |
| B2 v0.79.0/v0.80.0 的 dashboard 配套发布未抓取 | 报告一 L585 | 数据完整性 | **已不需要单独抓**：0.82.0 note 自带「Dashboard (v2.96.0)」小节、0.83.0 自带 v2.97.0 小节、0.84.0 在 VNC 小节点明 Dashboard v2.100.0 | dashboard 与本仓无接触面 | 已处理 | `release-v0.82.0.md`（Dashboard v2.96.0）、`release-v0.83.0.md`（v2.97.0）、`release-v0.84.0.md`（v2.100.0） |
| B3 android-client/ios-client 是否有同名独立 release | 报告一 L586 | 数据完整性 | 未抓 | 未抓 | 待核 | — |
| B4 各 PR 实际 patch 未取 | 报告一 L587 | 证据强度 | 本轮用 `git show/diff` 代替 patch（更可靠） | 见 A10 | 已处理 | 同 A10 |
| B5 v0.78.1 确切发布日 | 报告一 L588 | 数据完整性 | 与本域判断无关；v0.78.1 早已不是对齐基线（现为 v0.81.4） | — | 不成立（无关） | `docs/upstream/README.md` |
| B6 management 是否按 `syncMessageVersion` 拒绝旧客户端 | 报告二 L659、L554 | 服务端按客户端声明的 syncMessageVersion 决定发 components 还是 legacy NetworkMap | **机制被改过（唯一一条）**：`#8662`（`ec572e85`）只改 4 行——`DefaultSyncMessageVersion` 由 `Base` 改成 `HighestSyncMessageVersion`（+一行注释），即「服务端未配置时按最高版本发」。**配置字段 `HighestSupportedSyncMessageVersion` 仍在**（`management/cmd/management.go:183` 仍校验它），逐 peer 决策仍是 `HighestCommonSyncMessageVersion(服务端版本, peer.Meta.SyncMessageVersion)`，只有 `== ComponentNetworkMap` 才发 components | 本仓声明 `syncMessageVersion=0`（Base，`sync.rs:51-61`、`grpc.rs:810-816`）→ common = Base → **management 继续发 legacy 全量 NetworkMap**；本仓对 envelope 的显式报错路径因此不会被触发 | 上游已变（结论：兼容未破） | `git diff ec572e85^ ec572e85 -- shared/management/grpc/sync_message_versions.go`；`management/internals/controllers/network_map/controller/controller.go:274-285/425-436/714`；本仓 `sync.rs:51-61/144-152` |
| B7 `SessionExtend` 是否在服务端强制 | 报告二 L660 | 服务端行为 | 服务端是**策略性使用**（续期时强制 `prompt=login`），不是准入门槛；不发该字段的老客户端照旧工作 | 本仓可发可发 false（默认），两条路径都有 | 已处理 | `applySessionExtendFlowPolicy` 仍在 v0.84.0 `management/internals/shared/grpc/server.go`；本仓 `grpc.rs:490-521` |
| B8 v0.81.1 note 与区间不符的拓扑原因 | 报告二 L661-662 | 数据完整性 | **已解释**：8 个 tag 全在 `release-X.Y` 分支，相邻 tag 跨分支不构成祖先关系；`git log A..B` 会给出空集，须用 `--since` 或 `git diff`。v0.81.1 的 17 提交里多数是 main 提交的 cherry-pick | 本次全程按此口径取证 | 已处理 | `topology.txt`；`upstream-summary.md` §2 |

### 2.1 计数

| 结论 | 条数 | 单元 |
| --- | --- | --- |
| **仍缺口** | **1** | A7 |
| **已处理** | **7** | A3.1、A8、A10、B2、B4、B7、B8 |
| **上游已变** | **1** | B6（机制改了但兼容未破） |
| **不成立** | **20** | A1、A2、A3、A3.2–A3.12（11）、A4、A5、A6、A9、B1、B5 |
| **待核** | **2** | A11、B3 |
| 合计 | 31 | — |

> 读法：**「不成立」不是「不重要」**，而是「上游这条改动的载体在本仓不存在，所以无法以原形态跟进」。若哪天本仓引入 Go 子进程、wireguard-go、客户端防火墙、daemon IPC 或安装器，这 20 条里至少 A1/A3.4/A3.5/A3.6/A3.10 需要重开。

## 3. 专项核实（任务点名的五项）

### 3.1 certificateProofs / certificateChallenge —— 本仓未落地，且官方实现比报告说的更「通用」

- **本仓**：两份 proto 里有字段（`management.proto:278` `certificateProofs=20`、`:719-731` `certificateChallenge`/`CertificateChallenge`/`CertificateProof`），但生产代码 **0 引用**；`build_peer_system_meta`（`grpc.rs:817-831`）把 `certificate_proofs` 留在 `..Default::default()`，注释明写「we send the identity subset」。
- **上游**：机制未变。`shared/management/client/grpc.go:1037-1071` 仍把 `info.CertificateProofs` 填进 `PeerSystemMeta`；`client/internal/certproof/` 是客户端侧实现（chain 到 `caCertificates` + 用 `chain[0]` 私钥签 nonce）。
- **对报告措辞的一处修正**：报告二 L417 说「官方只有 Windows/macOS/Linux 实现可参考」，v0.84.0 的实际分层是**按「是否有 per-user 证书库」而不是按操作系统**：
  - `collect_windows.go` / `collect_darwin.go`：需要会话属主（helper 进程读该用户的库）；
  - `collect_other.go`（构建标签 `(!darwin && !windows) || ios`）：**在 daemon 内直接读** `NB_CERT_STORE_DIR` 的 PEM 目录 + 可选 PKCS#11 token；
  - `collect_js.go`（wasm）：直接返回 nil（浏览器没有可签的东西）。
  也就是说：**除浏览器外，所有平台都有可工作的实现路径**，只是移动端 App 没有配置证书库所以「恒失败」。本仓若要支持，参照物是 `shared/management/certposture`（chain+sign 的纯逻辑），不是某个平台的 store 读取。
- **结论：仍缺口**。是否补齐属产品决策（见 §7 第 1 条）。

### 3.2 SessionExtend —— 两件事都已实现（这是本仓最容易误判的一条）

报告二 B2 把「`PKCEAuthorizationFlowRequest.SessionExtend`」与「会话续期」写在一起，容易被读成同一件事。本仓实际是**两件都做了，且分在两个地方**：

| 事项 | 上游语义 | 本仓实现 |
| --- | --- | --- |
| `PKCEAuthorizationFlowRequest.SessionExtend = 1`（proto 字段） | 告诉服务端「这次 PKCE 是给**已注册 peer 续 SSO 会话**用的」，服务端据此强制 `prompt=login`，避免多账号 IdP 用错会话 | `grpc.rs:505-521`（构造 `session_extend`）；输入侧 `account_auth.rs:200-209`（严格布尔，缺省=false）+ `:327` 调用 |
| `ExtendAuthSession` rpc（`management.proto:61`） | 用 JWT 续期已注册会话，返回新的 `session_expires_at` | `grpc.rs:745-785` `extend_auth_session(&meta, &jwt)`；调用方 `account_auth.rs:567`、connector 续期路径；三态解码与 `LoginResponse.sessionExpiresAt` 一致 |

结论：**已处理**，且报告「建议跟进」的定性已被本仓超出（不只是「跟进」，是两条都实现）。

### 3.3 eMudhra CA —— 本仓无 Go，风险面转移为「注入的 CA PEM」

- 上游：`toolchain go1.26.10` 在 v0.81.4 就已存在（`git show <tag>:go.mod` 实测 v0.81.4/v0.82.0/v0.84.0 三版相同），0.82–0.84 无新动作。注意 `c051ca8f`(#8326) 这个 main 侧提交**不是** v0.81.4 的祖先——它是 release-0.81 上 cherry-pick 的副本，属「同一改动两个 sha」。这是「按 Go 工具链修」的项，不是协议项。
- 本仓：`grep -rn -i 'emudhra|root_ca|ca_cert|webpki|rustls'` → 全部命中点在 TLS 配置：`grpc.rs:63-69`「rustls reads NO system certificate store… configured ONLY with those roots（`ca_certificates`，never `with_native_roots`/`with_webpki_roots`）」、`grpc.rs:140-141`、`:179`、`management.rs:289`、`:333-340`（`RootCertStore::empty()` 后只加调用方 CA）。
- 因此：①本仓不会走 Go 的 `crypto/x509`，Go 侧的 CVE 补丁对本仓无意义；②本仓也不会读系统根，所以「系统是否已移除 emSign 中间 CA」对本仓**同样**不自动生效——**信任集完全由壳传入**。
- 结论：**不成立（结构不适用）**，但留一条运维口径：注入 CA 包若来自系统根或企业根，需自行确认不含 8 个失陷中间 CA（本仓不做名单校验，rustls 也没有内置名单）。

### 3.4 `#7222` —— 已可定性为「note 串号，改动真实且与本仓无关」

- 本克隆只抓了 `v0.8*` 与 7 个正式 tag（共 42 个 tag，**没有 `v0.79.0`**），所以只能做 v0.80.0→v0.84.0 的对照：`shared/management/http/api/openapi.yml` 在 **v0.80.0 有 32 行 `x-cloud-only: true`**（例：`Ingress Ports` 条目下 `x-cloud-only: true`），v0.81.4 与 v0.84.0 各 **21 行**。
- 即「把 cloud-only 的 API 段落标进公共 OpenAPI」这件事确实存在于 v0.80.0，只是 PR 号 404、提交里没有 `#7222`。
- 结论：**不成立**（对客户端零接触；本仓 REST 面仍是 mock 骨架）。**残余不确定**：无法排除该改动其实落在 v0.79.0 之前（缺 tag），但这不影响「与本仓无关」的结论。

### 3.5 wireguard-go `8bf8fa968f1a` 是否在当前 fork 祖先链上 —— 是

一次 GitHub API 调用（`repos/netbirdio/wireguard-go/compare/8bf8fa968f1a...0de46b309cdb`，HTTP 200）：

```
"status": "ahead", "ahead_by": 3, "behind_by": 0, "total_commits": 3
base_commit  8bf8fa9 (2026-09-14, "Keep timer paths non-blocking and bound staged packets per peer")
commits: d2b1ce9 (#23 typed peer config API + ClearEndpoint) → … → 0de46b3 (module 改名为 github.com/netbirdio/wireguard-go)
```

两层含义：
1. 报告 A1 的「缺口」在上游侧**早已被包含**（`8bf8fa9` 是祖先，不是旁支）；
2. `0de46b3` 里的 `Peer.ClearEndpoint`（`#23`）正是 `#7632`（清单 endpoint 误清全部）的正解——上游是把能力加到数据面，再用它替掉「删了重加」。这与本仓 `wg_device.recycle_endpoint` 的设计**同向**（`wg_device.rs:2004`），不是需要照搬的缺陷修复。

## 4. 第二部分：其余子域一句话归类

口径：读 release note + `numstat.tsv` + 关键 diff 一两处，不逐文件。分类只有三档：**不适用**（载体不存在）/ **可选**（本仓可做但不是兼容必需）/ **需注意**（会影响本仓行为或运维口径）。

### 4.1 client 侧

| 子域 | 文件/±行 | 改了什么 | 对本仓 |
| --- | --- | --- | --- |
| `client/ssh`（28） | +2170/−329 | SSH 服务端硬化：会话队列有界、JWT 用户名换人即拒、Stop 时关握手中的连接、`UpdateSSHAuth` 撤销即时断开、SFTP 走 `su`、uid 0 全别名当特权、`LANGUAGE`/`LC_*`/`TERM`/`TZ` 带路径值拒绝；`client/ssh/auth/auth.go`（196 行）整体删除、逻辑搬去 `shared/sessionauth` | **不适用**：本仓不实现 SSH 服务端（`NetworkMap.SSHAuth`(13) 零引用） |
| `client/firewall`（34） | +2322/−215 | nftables/iptables/uspfilter：drop 规则在 prerouting 生效（早于 DNAT）、ipset 按地址族分批、peer 规则匹配 IPv6 扩展头、userspace filter 把 `0.0.0.0`/`::` 当本地 | **不适用**：路由/NAT/防火墙交系统 VpnConnection，本仓不解码 firewall 规则 |
| `client/vnc`（83，**全新增**） | +21000/−0 | 内嵌 VNC 服务端：Noise_IK 会话认证、桌面/终端捕获（X11/Xvfb/Windows 会话/macOS 屏幕录制）、`--allow-server-vnc`、每连接人工批准（60s 超时）、view-only；配 `client/internal/approval`（3 新文件 +890）做批准 broker | **不适用**：上游明确只支持 Linux/FreeBSD/macOS/Windows，且 HarmonyOS 无对应捕获与输入注入面 |
| `client/ui`（112） | +11016/−2412 | Wails 桌面 UI：Tailwind 4 迁移、VNC 设置页、语言包（波兰/韩/繁中）、Linux arm64 包、x86-64-v2 兼容修复 | **不适用**：本仓 UI 是 ArkTS/ETS |
| `client/updater`（4） | +105/−17 | 管理端强制更新时拉起更新管理器 | **不适用**（无自更新器）；若将来做 HAP 自更新，这是服务端契约参考 |
| `client/mdm`（4）+ `docs/`（7） | +113/−5；`docs/netbird.admx`/`.adml`/`io.netbird.client.plist`/`mobileconfig`/`policy.reg` | 新增 `extraIFaceBlackList`、`serverVNCAllowed`、`disableVNCApproval` 等托管键与 macOS/Windows 模板 | **不适用**（HarmonyOS 无 MDM 通道）；键名是「哪些策略会下发」的清单，可用于判断服务端是否会塞我们不解码的字段 |
| `client/ios`（6） | +335/−31 | 登录检查不可达时保留凭据、网络丢失走既有恢复回调、`RefreshWireGuardStats`、停止时不等 utun 移除 | **参考**：与 0.0.56–0.0.59 的 stale/恢复工作同域（`#8178` 断开回调、`#8202` 凭据保留），是「移动端同类问题官方怎么解」的对照，非兼容必需 |
| `client/android`（2） | +11/−16 | 偏好读写 | **不适用**（本仓不走 Go Android SDK） |
| `client/embed`（2） | +19/−9 | 嵌入式客户端 replace 指令清理 | **不适用**（无 Go 内嵌模块） |
| `client/internal/debug`（2） | +428/−17 | debug bundle 内容扩充 | **不适用**（本仓有自研证据采集器 `n2h_collector.rs`） |
| `client/dnsfwd`（2） | +6/−6 | DNS forwarder 小修（配合「慢上游不阻塞下一个查询」`#8643`） | **可选**：本仓 `dns_upstream.rs` 是串行上游交换；若实测出现「慢上游拖住整轮解析」可对齐，非兼容项 |
| `client/wasm`（4） | +905/−25 | WASM 客户端新增 VNC 代理（`internal/vnc/proxy.go` +707）、网络工具、SSH 客户端收缩；构建体积上限提到 70MB | **不适用**（本仓非 wasm 目标） |
| `client/internal/acl`（3） | +121/−13 | **只改一件事**：`firewallConfigHash` 从「把规则切片当集合哈希」（`SlicesAsSets`，XOR 会把出现偶数次的规则抵消）改成「排序后的确定性 wire 编码」（`#8450`），并补了重复规则/源顺序/域名顺序的测试；另有一处 `GetWGDevice` 类型从 `wgdevice.Device` 改 `wgbackend.Device` | **不适用，但要看清它是什么**：这是**客户端防火墙规则集的变更检测**（避免规则变了却跳过重算），不是姿态检查。本仓不消费 firewall 规则，因此无对应面 |
| `client/internal/approval`（3，新增） | +890/−0 | 连接批准 broker（VNC 用）：指纹、超时、view-only | **不适用**（VNC 专属） |
| `client/internal/certproof`（3） | +49/−12 | **只改了 Windows**：会话属主可用 SID 或账号名匹配（`ownsSession`/`isSID`），`store.go` 注释同步 | **需注意**：它证明官方客户端**确实有证书姿态的客户端实现**（`client/internal/certproof` 全家桶 + `shared/management/certposture`），不是「只发字段」。与本仓「未实现证书姿态」的声明直接对照 → 本仓 A7 是真缺口，不是「上游也没有」 |
| `client/internal/metrics`（6） | +104/−4 | influxdb/prometheus 新指标、推送 | **不适用**（本仓 `n2h_collector`） |
| `client/internal/getent`（4） | +290/−6 | Windows 用户查询回退（`#8591`/`#8594`） | **不适用** |
| `client/internal/daemonaddr`（4） | +176/−2 | 新增 `probe.go`（socket 探测）+ Windows 管道回退；gRPC 收帧上限参数化（16MiB 默认，`NB_DAEMON_GRPC_MAX_MSG_SIZE`） | **不适用**（无 daemon IPC）；上限那半条见 A3.4 与 §6 |
| `client/internal/sleep`（1）/ `statemanager`（1） | +1/−1 各 | 单行修正 | **不适用** |
| `client/internal/routemanager`（17）/`routeselector`（**清单外，但最该看**） | +2684/−167 | **HA 延迟选路**（`#7689`/`#8192`）：持续采样已连路由 peer 的延迟并平滑，只有收益超过「≥20ms 且 ≥20% 且 >两边噪声」才切；切后至少保持 30s；直连↔relay 切换有 grace（`NB_HA_RELAYED_SWITCH_DELAY`，默认 30s）；切换以 warning 记日志+系统事件 | **需注意（清单外的真缺口）**：本仓 `route_selector.rs` 明确「no IO / no locks / no timers」，且 `connector.rs:4813/11117` 注释「No latency and no state-change timestamp: neither is retained anywhere」——**本仓完全不保留延迟**，等 metric 的 HA 候选如何选路没有延迟维度。是否需要对齐属产品决策（见 §7 第 2 条 / §5 N2） |
| `client/internal/peer`（13） | +1054/−70 | 网络变更不重启引擎（`#8288`，桌面）、ICE 握手超时后重启 WG watcher（`#8544`）、peer 认证接入 | **需注意**：`#8544` 与本仓「ICE 超时后如何处理」同域，但机制（wgbackend watcher）本仓没有 → 不适用；`#8288` 与 0.0.58 的 connector 重启升级方向一致 |

### 4.2 服务端侧

| 子域 | 文件/±行 | 改了什么 | 对本仓 |
| --- | --- | --- | --- |
| `signal/`（9） | +1077/−31 | **①peer 认证**：新增 `signal/server/peer_auth.go`（246 行），校验 Management 签发的 Ed25519 token + 客户端 proof（缓存 + 限流 + 可选 hostname/时间窗）；`ConnectStream` 与 `Send` 都验。**②** metrics 扩充；**③** `peer.go` 通知路径调整（配合 relay 的 deadlock 修复） | **需注意（opt-in）**：不配 `--peer-auth-public-keys` 时「ignores the credentials and serves every peer as a legacy one」；配了但不开 `--peer-auth-required` 时老客户端仍工作。开了 `required` 则本仓被拒 |
| `relay/`（22） | +2597/−177 | ①**peer 认证 + 协议 v2**：`handshake.go` 支持 `ProtocolV2`（`supportedProtocolVersion`）、`SelectVersion(advertised, 2)`、绑定 token 校验；②协议版本协商（`#8231`，握手帧上限 212→8192）；③写路径加重用定时器（`#8675`）、QUIC/WS 连接修复；④每目标 peer 一条发送队列（`#8679`）、peer state 消息按传输上限分片（`#8573`）、健康检查不阻塞（`#8561`）；⑤store/notifier 死锁与关闭顺序修复（`#8556`/`#8560`） | **需注意（版本号）**：本仓 relay 客户端硬编码 `PROTOCOL_VERSION = 0x01`（`relay.rs:75`），服务端取 min(1,2)=1，**兼容**；但若本仓想用 v2 特性需自己抬版本。**需注意（peer 认证）**：relay 侧「runs with one of the two, never both」——运维把 relay 从 `--auth-secret` 切到 peer-auth 模式后，本仓的 legacy HMAC token 会被拒 |
| `proxy/`（30） | +1870/−232 | ①私有 service 拒绝码细分：`#8576` 让 `ValidateTunnelPeerResponse.has_private_access=8` 只在 `not_in_group` 拒绝时置位，私有域返回 403（有私有访问权）/404（无），Agent Network 网关一律 401；②ACME 证书续期与过期上报（`#8524`）；③LLM 用量/限流中间件；④访问日志数据库拆分；⑤proxy 内嵌客户端 `--external-ip-map`（`#8185`） | **不适用**：`proxy_service.proto` 本仓未引入。`has_private_access` 的语义是「告诉 proxy：这个 peer 在账号内是否还能访问别的私有服务，用来把 403/404 区分开，避免无权限 peer 探测私有服务是否存在」——**纯 proxy↔management 内部字段，客户端不消费** |
| `idp/`（8） | +16/−16 | 8 个文件各 1–4 行：Dex fork 的 API/配置跟随（`v2` 依赖从 replace 转直接依赖） | **不适用**（自托管 IdP；本仓只做 PKCE 客户端） |
| `combined/`（7） | +1807/−45 | 统一 server 配置改 Viper 加载器（`#8108`）、`NB_AUTH_SECRET`/`NB_STORE_ENCRYPTION_KEY` 从环境读（`#8405`/`#5258`）、`server.peerAuth.signingKeyFile`、MCP 相关开关 | **不适用**（部署面）；只有一条运维含义：peer 认证的开关在 combined 上「设 key 即生效」 |
| `infrastructure_files/`（10） | +874/−66 | 安装脚本：CrowdSec AppSec 选项（`#8341`）、Traefik v3.7.18、`configure.sh` 不再清空 `DataStoreEncryptionKey`、Enterprise 迁移脚本 | **不适用** |
| `release_files/`（8） | +395/−142 | macOS pkg 的 `AGENT`→`NETBIRD_BIN` 变量改名（`#8678`）、FreeBSD port 脚本重写、`skip-latest.sh` + bats 测试 | **不适用**（不发布 darwin/FreeBSD 包） |
| `.github/`（16） | +591/−90 | 新增 `discord-release.yml`/`mcp-catalog.yml`/`mcp-e2e.yml`/`release-scripts-test.yml`；`release.yml` +240/−14（从推送的 tag 构建，`#8427`）；`sync-tag.yml` | **不适用**（但 `release.yml` 的「按 tag 构建、不给 GoReleaser 猜」值得作为本仓发版口径参考） |
| `e2e/`（14） | +1133/−18 | 每个 e2e 包独立 buildx 缓存、VNC/peer-auth 用例、harness 网络 | **不适用** |
| `integration_tests/`（6） | +150/−28 | `network_map_db` 黄金文件与 SQL 夹具跟随 login-expired / skip-auto-apply 变化 | **不适用**（但印证 network map 内容在 0.84.0 有语义变化：过期 peer 不再出现在 map 里） |
| `docs/`（7） | +158/−4 | MDM 模板（admx/adml/plist/mobileconfig/reg/macos.sh）+ 一条 store 文档 | **不适用**（同 client/mdm） |

### 4.3 一句话总括

**本区间 1127 个文件、+106944/−13518 行里，与本仓有接触面的只有四类**：①signal/relay 的 peer 认证（opt-in，改了兼容口径）；②HA 延迟选路（真行为差）；③relay 写超时/早断链（同域加固）；④management.proto 的纯增量字段（`NetbirdConfig.authToken=7`、`PeerKeys.authPubKey=3`、`VNCAuth`、`sysHardwareUUID=21`）。其余 1000+ 文件全部落在「本仓没有那个部件」的域里：Go 工具链、桌面 UI、VNC、SSH 服务端、客户端防火墙、daemon IPC、安装器、MDM、proxy 内部。

## 5. 清单外新增：0.82–0.84 冒出来的接触面（4 条，需人工决定）

| # | 机制 | 上游证据 | 本仓现状 | 建议口径 |
| --- | --- | --- | --- | --- |
| **N1** | **Signal/Relay peer 认证**（`#8493`、`#8747`） | `PeerKeys.authPubKey=3`（Ed25519）、`NetbirdConfig.authToken=7`（"replaces the Relay token fields… opaque to the peer"）；`relay/server/handshake.go` 支持 v2 绑定 token；`signal/server/peer_auth.go`；management `token_mgr.go:163-170`「peer sent no auth key → keeps the legacy relay token」 | 本仓不发 `authPubKey`（proto 副本是 v0.81.4，连字段都没有），因此管理端**继续**下发 legacy relay token；relay 侧本仓报 v1 → 被当 legacy peer | **默认不动**。但要写进运维口径：对方开 `--peer-auth-required` 后本仓会被拒（不是 bug，是能力缺失）。若将来要跟，需要：Ed25519 auth key 持久化 + 为每个请求生成 proof + 改 relay 客户端到 v2 |
| **N2** | **HA 延迟选路**（`#7689`、`#8192`） | 持续采样 + 平滑 + 20ms/20%/噪声三重门槛 + 30s 保持 + 直连↔relay grace（`NB_HA_RELAYED_SWITCH_DELAY`） | 本仓完全不保留 latency（`connector.rs:4813/11117` 明写），`route_selector.rs` 是纯选择状态、无定时器 | **需人工决定**：这是「体验/稳定」项而非兼容项。若不做，等 metric 的 HA 组会一直停在首次选中的 peer，且不会因 relay 化而 grace 切换 |
| **N3** | **relay 写超时 + 早断链**（`#8675`、`#8605`） | 每连接一个复用定时器包住写，超时即关连接释放阻塞写；每条连接一个 session 结束信号，监听器不再晚注册 | 本仓 relay 写路径无 deadline（`relay_client.rs:1146` `poll_write_all_io` 只循环 poll_write）；有 phase 级超时（`DIAL 30s`/`AUTH 8s`/`KEEPALIVE 35s`/`OPEN_CONN 30s`，`:166-173`），但数据面单次写无上界 | **可选**：网络静默死亡时一次写可能挂到 OS 放弃 TCP。本仓 0.0.55 已让终态卸承载，但「写挂住→终态迟迟不到」这条路径没被覆盖。建议列入下一轮加固候选 |
| **N4** | **PKCE 回调端口回退**（`#8712`） | SSO 回调端口绑不上时回退 | 本仓 `account_auth.rs` 只做 PKCE 流程编排与 proto 构造，**回调监听不在本仓 Rust 代码里**（谁绑端口见 §6 第 2 条） | **不成立（暂）**：需壳侧确认一次；若壳绑固定端口则同域风险成立 |

## 6. 未核实项（本轮明确没做完的）

1. **sync 单帧 > tonic 默认 4MiB 解码上限时的行为**：本仓 `grpc.rs` 全仓无 `max_decoding_message_size`（grep 0 命中），tonic 默认 4MiB。大账号（数千 peer）的 legacy `NetworkMap` 单帧是否会越界、越界后 `sync.rs` 是当致命错误重连还是死循环，**未实测**。这是 A3.4（`#7676` daemon IPC 4→16MiB）在本仓唯一可能的同类风险。
2. **PKCE 回调端口由谁绑定**（N4）：`account_auth.rs` 只做 proto 与流程编排，实际监听在壳侧还是系统浏览器重定向，未读 ArkTS 侧代码确认。
3. **`ice.rs` host 候选与共享 socket 实际源地址是否恒等**（A3.2 的理论残余）：多地址接口/非默认路由下，枚举出的 host 候选可能不等于 `sendto` 实际选用的源地址；上游用 connected probe 解决，本仓未做此校验，也未实测。
4. **官方移动端新 tag**（A11/B3）：未抓 android-client/ios-client 的新 release 与 submodule pin，因此「官方移动端仍然落后」这句在 0.84.0 时点**未复核**（方向大概率不变）。
5. **`#8178`「每次连接拆除都调断开回调」在本仓的等价性**：本仓 `status_events.rs` 的边沿发布与 0.0.56–0.0.59 的 stale 恢复是否覆盖「每次 teardown 都发」，未逐路径核对。
6. **`#8544`（ICE 握手超时后重启 WG watcher）在本仓的对应**：本仓无 wgbackend watcher，但「ICE 握手超时后是否重启握手/清理 peer 状态」未核对到具体代码行。

## 7. 必须人工决定（不是我能定的）

1. **A7 证书姿态要不要做**：这是唯一仍缺口，且是「安全策略面」——不做则在启用该 posture check 的账号下**恒失败**（与官方移动 App 同档）。做的成本：X.509 链构建 + 用私钥签 nonce（参照 `shared/management/certposture`），外加 HarmonyOS 侧证书库/私钥的取用口径（系统 keychain 是否允许应用读私钥，**未核**）。三个选项：不做（记入文档「同官方移动端」）/ 只做 PEM 目录形态 / 全量跟。
2. **N2 HA 延迟选路要不要做**：影响「等 metric 多候选」网络的选路质量与 relay 化后的抖动。
3. **N1 peer 认证的运维口径**：本仓是否要在文档里明确「不支持 peer-auth-required 的 Signal/Relay」。
4. **N3 relay 写超时**：是否纳入下一轮加固（与 0.0.55 的终态卸承载互补）。
5. **pin 是否要从 v0.81.4 抬到 v0.84.0**：本次结论是**协议层不必抬**（`signalexchange.proto` 逐字节未变；`management.proto` 纯增量——+9 个字段、+2 个 message、+1 个 enum 值，无删除无 deprecated，且本仓对新增字段全部不消费；`syncMessageVersion=0` 仍得 legacy map），但副本与上游的「可核验对齐」会继续漂移。若抬，需要同时接受「副本里有 9 个字段/2 个 message 本仓不解码、`proxy_service.proto` 仍未引入」这一事实。

---

## 附录：本文件的可复现命令（全部只读）

```sh
# 上游侧（artifacts/upstream-eval-2026-11-30/netbird）
git log --format='%h %cI %s' --since=2026-10-20 v0.84.0 -- <path>
git diff v0.81.4 v0.84.0 -- shared/management/proto/management.proto
git diff v0.81.4 v0.84.0 -- client/internal/certproof client/internal/acl
git grep -n 'HighestCommonSyncMessageVersion' v0.84.0 -- 'management/**/*.go'
git show v0.80.0:shared/management/http/api/openapi.yml | grep -c 'x-cloud-only'
git ls-tree -r --name-only v0.84.0 -- client/internal/certproof

# wireguard-go 祖先链（唯一一次网络调用）
# https://api.github.com/repos/netbirdio/wireguard-go/compare/8bf8fa968f1a...0de46b309cdb  -> "ahead_by":3

# 本仓侧
grep -rn -i 'emudhra\|root_ca\|ca_cert\|webpki\|rustls' client/core/src --include=*.rs
grep -rn 'session_extend\|extend_auth_session' client/core/src --include=*.rs
grep -rn 'max_decoding_message_size' client/core/src --include=*.rs      # 0 命中
grep -n 'fn recycle_endpoint' -A 12 client/core/src/wg_device.rs
grep -n 'No latency' client/core/src/connector.rs
grep -n 'PROTOCOL_VERSION' client/core/src/relay.rs
sed -n '1146,1170p' client/core/src/relay_client.rs   # poll_write_all_io：无 deadline
```
