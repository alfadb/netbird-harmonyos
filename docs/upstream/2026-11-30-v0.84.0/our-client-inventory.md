# 本仓 Rust 核心（client/core）上游接触面盘点

> 用途：为「NetBird 上游 v0.81.4 之后」的差距对照提供本仓侧的对照基线——我们实现了上游哪些面、怎么用协议、上次调研怎么判定。
> 性质：**只读盘点**。本文不含任何行为改动建议，也不改任何受版本控制文件。
> 盘点对象：`/home/worker/work/base/netbird-harmonyos` @ `95615e2`（0.0.59），工作树干净。
> 盘点时间：2026-11-30。方法：`read` 读 proto/报告/文档，`grep` 扫 `client/core/src`（排除 `target/`、`build/`）。
> 本目录下另有其他任务产出的原始抓取文件；**本文不依赖它们**，全部结论可由 `client/core/src` 与 `docs/` 独立复核。

## 0. 三行摘要

1. 上游协议面在本仓是**窄而实**的：两份 proto 逐字副本（`management.proto` 43757 B / `signalexchange.proto` 2634 B，与报告记录的 v0.81.4 上游字节数一致），实际被生产代码引用的只有 **6 个文件**（`grpc.rs`、`sync.rs`、`signal.rs`、`network_map.rs`、`account_auth.rs`、`connector.rs`）。
2. management 的 13 个 rpc **只调用 6 个**（Login / Sync / GetServerKey / GetPKCEAuthorizationFlow / Logout / ExtendAuthSession）；`SyncResponse` 只读 4 个顶层字段（1/5/7/9），`Checks`、firewall 规则、forwarding、SSH auth、components envelope 全部不读——其中 components envelope 是**显式报错**而非静默忽略。
3. 上次调研留下的「待跟进/缺口」共 **21 条**（报告一 13 条 + 报告二 8 条，逐条见 §1.5），其中 4 条已在 0.0.55 落地（`d9144fe`），其余仍开放；另有 **7 条「未核实/留白」** 是本次复查的盲区（§1.5 表 B）。

---

# 第一部分 「上次调研的判断框架」

来源（全部为仓库内 `docs/upstream/`）：
- `README.md`（28 行，索引与结论落地）
- `netbird-0.79.0-to-0.80.0.md`（598 行，覆盖 v0.78.1 → v0.79.0 → v0.80.0）
- `netbird-0.80.0-to-0.81.4.md`（670 行，覆盖 v0.80.0 → v0.81.4）

## 1.1 (a) 标签/分类体系与每类判据

报告实际用的是**两套并行的分类**，不是任务描述里假设的「协议/行为/服务端/安装器/无关」这一套。对照如下：

### 体系 A：五分类归属标签（用于逐条列出变更）

出处：`netbird-0.79.0-to-0.80.0.md` §3「标签分类统计」L408；`netbird-0.80.0-to-0.81.4.md` §1 头部 L50。

| 标签 | 判据（原文） |
| --- | --- |
| `客户端-移动端` | 改动主要落在 iOS/Android 客户端或移动 SDK |
| `客户端-桌面/守护进程` | 改动主要落在桌面客户端 / daemon（`client/` 下非移动部分） |
| `管理端/服务端` | 「含 proxy、signal、relay、management 等所有服务端组件」（L408） |
| `依赖/构建/CI/文档` | 打包、镜像、CI、依赖升级、文档 |
| `其他` | 不属以上者（两版合计 0 条） |

附加规则：
- 跨端条目计入**主归属**，另标 `[+…]`（L409）。
- 计数单位 = release note 里的**一个 bullet**，一个 bullet 可引用多个 PR（L409）。
- 报告一中无「安装器」类；对应内容是 `依赖/构建/CI/文档`（如 UBI 镜像、RPM、安装脚本）。

### 体系 B：结论分层「协议层 / 行为层 / 落地」（README）

出处：`README.md` L27–L28。这是两版报告最终**怎么用**的分类：

- **协议层**：「只有 `management.proto` 有纯增量字段（`certificateProofs` / `certificateChallenge`、`SessionExtend`）与 ingress 相关的 deprecated 标记；`signalexchange.proto`、`flow.proto`、relay 协议在整个区间**逐字节未变**。所以 pin 对齐只是让副本可核验，不改行为。」（L27）
- **行为层**：「从两份报告里挑出与本仓自研机制同域的上游修复，逐条对照后确认两个真实缺陷（Signal 注册等待无上界、relay 终态不卸承载）与一个能力缺口（per-peer ICE sessionId），已在 0.0.55 修复；其余判为「结构上不成立」或「无关」。」（L28）

### 体系 C：影响强度 ★（用于「对第三方客户端」筛选）

出处：`netbird-0.79.0-to-0.80.0.md` §4.1/§4.2 表头（L459、L474）。**报告没有给出 ★ 的显式定义**，只给出排序（「顺序按『对第三方客户端的影响强度』排」，L451）；从取值看是三级（★★★ / ★★☆ / ★☆☆）。这是该体系的一处**口径缺口**：复查时不能把星级当量化阈值，只能当相对排序。

## 1.2 (b) 「对第三方客户端有实际影响」的判据要点（原文摘录）

- **收录口径（报告一 §4，L451）**：
  > 「筛选口径：凡涉及 client 连接行为、ICE/relay 中继选路、DNS、路由/HA 选路、登录与注册、状态上报、协议字段，无论官方归在哪个类别都收录。**顺序按「对第三方客户端的影响强度」排，不按官方分组。**」
- **报告二的口径（§2，L366–L368）**：
  > 「**真正需要客户端或其他组件配合**的条目」——来源限定为「note 正文、PR 正文和 proto/代码二进制差异」，并明确「**不是官方汇总名单**」（L658 再次强调：netbird 仓库没有 CHANGELOG，五个 release 都无 Breaking/Upgrade 小节）。
- **排除口径（报告一 §4.3，L489–L495）**：协议字段无变更；纯 UI；纯服务端/多租户；纯打包/CI；proxy 内部——「客户端只通过 proxy 转发受间接影响」（L495）。
- **证据口径（README L18）**：「**不能只看 release note**」——0.81.1 note 1 条但 17 个提交，0.81.2 note 1 条但 6 个提交，0.81.4 note 有一条重复 bullet；两版报告一律以 git compare 区间为准，note 只作对照。且「这些版本的 note 里也没有 Breaking Changes 小节，**不能据此认为没有影响**」。
- **版本区间口径（报告一 §0.1，L33；§4 L453–L455）**：锚点 `7914010` 已在 v0.79.0 区间第 38/44 个提交，所以「真实缺口不是 0.78.1→0.81.4，而是 6 + 47 + 0.80.0→0.81.4」；另一坑是 cherry-pick：`#7561`/`#7589` 以 `#7577` 形式进了 v0.79.0 tag，但在 main 上落在 0.79→0.80 区间，「对跟着 main 走的第三方客户端**仍是缺口**」（L455）。

## 1.3 (c) 「需要客户端配合」的条目：当时结论 + 0.0.55 落地方式

| 条目 | 报告结论（出处行号） | 本仓落地（代码证据） | 判定 |
| --- | --- | --- | --- |
| **certificateProofs / certificateChallenge**（证书姿态检查） | B1（L370–L417）：「Requires management and client **v0.81.0** or newer. **The iOS and Android apps do not support certificate proofs and always fail this check.**」→「不实现该能力的 peer 在该策略下恒为失败，与 note 对 iOS/Android 的描述一致。HarmonyOS 客户端若要与官方移动端对齐，此处的官方基线就是『不支持、会失败』；若要支持，需自行实现 chain+sign」（L417） | **完全未实现**：`grep -ri "certificateproof\|certificatechallenge\|certposture" client/core/src` → 无命中。`proto::Checks` 零引用；`build_peer_system_meta` 把 `certificate_proofs` 留给 `..Default::default()`（`grpc.rs:817-831`），并在注释里明说「we send the identity subset」（`grpc.rs:810-816`） | 与官方移动端同档（不实现） |
| **SessionExtend**（`PKCEAuthorizationFlowRequest.SessionExtend`） | B2（L419–L443）：「新增可选字段，protobuf 默认 false，旧客户端不发也不会被拒…属『建议跟进』，非硬性破坏」 | **已实现**：`grpc.rs:506-521` `get_pkce_authorization_flow(session_extend)` 构造 `PkceAuthorizationFlowRequest { session_extend }`；`account_auth.rs:51/55/200/209/327`（`session_extend` 输入字段 → 调用）；`client/core/proto/README.md`「本目录为该 tag 的逐字副本… 本仓 `client/core/src/grpc.rs` 的 `get_pkce_authorization_flow(session_extend)` 是唯一发送方」 | 落地（0.0.55 前，commit `9f6eb0b`「connect-tap login and interactive session extend」） |
| **ingress 下线**（`forwardingRules` deprecated / `ForwardingRules` rpc deprecated / `NumberOfForwardingRules` deprecated） | B3（L444–L474）：「字段号保留（wire 兼容），但服务端不再生成 forwarding 规则。HarmonyOS 客户端若实现了 ingress 端口转发，该功能在上游已不存在对应服务端支撑」 | **本仓从未实现**：`grep -rni "forwardingrule\|forwarding_rule\|ingress" client/core/src` → 仅 3 处与协议无关的注释命中（`lib.rs:238`、`napi.rs:2354/2417`、`connector.rs:3260/4507` 的 "ingress" 均指数据入口）。`proto::ForwardingRule` 零引用 | 无需删（从未有该功能） |
| **eMudhra 中间 CA distrust + Go 1.26.7→1.26.10**（CVE-2026-111943） | B4（L476–L489）：「如果 HarmonyOS 客户端用 Go 编译（gomobile/netbird core），**必须**把工具链升到 ≥ go1.26.10…这是本次区间内**唯一的安全级必跟项**」 | **结构上不适用**：本仓不是 Go 构建（`Cargo.toml`：tonic/prost/rustls，`grpc.rs:61-69`「rustls reads NO system certificate store…tonic is configured ONLY with those roots」）。风险面转移为**注入的 CA PEM**（壳传入），不经过 Go `crypto/x509` | 不适用（但注入 CA 的运维口径需自查） |
| **Signal 注册等待无上界**（上游 `#8175`） | README L28 列为 0.0.55 已修「两个真实缺陷」之一 | **已修**：`signal.rs:533-540`「The registration WAIT is bounded by the client-wide request timeout（… upstream PR #8175 `defaultRegistrationTimeout`）」 | 落地（`d9144fe`，0.0.55） |
| **relay 终态不卸承载**（上游 `#7490` 同域） | README L28 | **已修**：`d9144fe` 提交说明第 2 条「`relay_carrier_pump` 三条终态退出统一 `finish_transport_unavailable()`（transport down + detach_all + abort pending）」；代码面 `connector.rs:2903` `carrier.detach_all()` | 落地（`d9144fe`，0.0.55） |
| **per-peer ICE sessionId**（上游 `#7814`） | README L28 列为「能力缺口」 | **已补**：`signal.rs:608-613`（`Body.sessionId` field 10，5 原始随机字节）、`signal.rs:1340`「上游 PR #7814 / v0.81.0」、`peer_conn.rs:6763`（同） | 落地（`d9144fe`，0.0.55） |
| 上游 pin 对齐 v0.81.4 | README L7：pin 从 `7914010` 对齐到 `v0.81.4`（`7e791d3`） | **已落**：`4001d94`「chore(upstream): 上游 pin 从 7914010 对齐到 NetBird v0.81.4」，两份 proto 逐字副本；`grpc.rs:121` / `management.rs:74` `UPSTREAM_COMMIT = "7e791d3e…"` | 落地（0.0.55） |

> 版本确认：`git tag --contains` 显示 `4001d94`（proto 对齐）与 `9f6eb0b`（SessionExtend）、`d9144fe`（三项修复）都已在 `v0.0.55` 之内。

## 1.4 (d) 被判为「结构上不成立 / 无关」的条目

报告没有一处逐条写「结构上不成立」的理由表，该措辞只出现在 README L28 的总述里；**逐条理由分散在两张排除表中**。整理如下（条目名 + 一句理由 + 出处）：

**报告一 §4.3（L489–L495）**——「明确**不**影响第三方客户端的条目（供排除，避免误入范围）」：

| 条目 | 一句理由 | 行号 |
| --- | --- | --- |
| 协议字段（两版全部） | 「两版**均**无 protobuf/协议字段变更」，`#7411` 的 "breaking-change" 是 CI 检查被跳过 | L491 |
| 纯 UI：`#7344` 浅色主题、`#7449` 托盘死锁、`#7485` MDM UI 快照、`#7640` Wails | 桌面 UI 层，与协议/数据面无接触 | L492 |
| 纯服务端/多租户：`#7519 #7402 #7533 #7608 #7208 #7646 #7727 #7750 #7502 #7556 #7579` | 管理端账户/权限/store 内部 | L493 |
| 纯打包/CI：`#7469 #7440 #7562/#7573 #7525 #7614 #7651 #7663 #7641 #7644 #7536 #7542 #7619 #7518 #7464 #7731 #7647 #7544 #7084 #7483 #7338 #7503 #7516 #7511 #7411` | 打包/CI/文档 | L494 |
| proxy 内部：`#7806 #7568 #7569 #7515 #7410 #7240 #7341 #7497 #7400 #7501` | 「客户端只通过 proxy 转发受间接影响」 | L495 |

**报告二 B5–B8（L491–L556）**：

| 条目 | 一句理由 | 行号 |
| --- | --- | --- |
| B5 reverse proxy 按 target 的 access action | 「proxy↔management 内部协议，客户端不参与」，仅自托管升级顺序有约束 | L510 |
| B6 proxy 会话校验 `session_token` → 单次 `session_code` | 「proxy↔management 内部协议。若 HarmonyOS 客户端不实现 reverse-proxy SSO 会话校验，则无关」 | L532 |
| B7 MySQL store 弃用 | 「与客户端无关」 | L542 |
| B8 表 8 行：signal 协议逐字节相同 / relay 协议 blob sha 相同 / flow.proto 相同 / daemon.proto 只增 deprecated / management.proto 纯增量+弃用 / 未新增 PeerCapability / `syncMessageVersion` 门槛未变 / 客户端配置格式无变更证据 / OIDC 单次码属服务端内部 | 逐行核实结论见 L546–L556 | L544–L556 |

**报告二 §1.6（L362）**：RC/canary「**没有引入 final 之外的内容**，final 版本已覆盖；不必单独跟进」。

## 1.5 (e) 明确标为「未跟进 / 暂不跟进 / 留待后续 / 缺口」的事项清单（本次复查重点）

### 表 A：明确的缺口/待跟进（21 条）

| # | 事项（原文 PR/条目） | 报告的定性用语 | 行号 |
| --- | --- | --- | --- |
| A1 | `#7532` wireguard-go `8bf8fa968f1a`（keepalive buffer-pool stalls / timer 非阻塞 / netstack 关停幂等） | 表中「❌ **【缺口】**」 | 报告一 L465 |
| A2 | 缺口总量口径：「真正的缺口 = 0.79.0 的 1 条（`#7532`）+ 0.80.0 的 12 条」 | 「真正的缺口」 | 报告一 L453 |
| A3 | 0.80.0 全部 12 条，标题「**对跟 main 走的客户端全部为缺口**」 | 「全部为缺口」 | 报告一 L472（标题）；逐条 L476–L487 |
| A3.1 | `#7490` relay 断链不通知 peer → 状态陈旧 | ★★★ | L476 |
| A3.2 | `#7633` shared socket 源地址经 connected UDP probe 解析 | ★★★ | L477 |
| A3.3 | `#7632` 清单个 peer endpoint 误清全部 | ★★★ | L478 |
| A3.4 | `#7676` daemon IPC 接收上限 4MB→16MB | ★★☆ | L479 |
| A3.5 | `#7550` session deadline 在 status 读锁下读取 | ★★☆ | L480 |
| A3.6 | `#7624` 无防火墙时跳过路由防火墙规则计算 | ★★☆ | L481 |
| A3.7 | `#7889` Windows IPC 只按 SID 认 LocalSystem 为特权 | ★★☆ | L482 |
| A3.8 | `#7563` Windows 退出删空 GPO DNS 策略存储 | ★☆☆ | L483 |
| A3.9 | `#7584` Windows 校验已保存 service 参数 + 固定 netsh 查找 | ★☆☆ | L484 |
| A3.10 | `#7545`/`#7534` 安装脚本强制 HTTPS + 私有临时目录 | ★☆☆ | L485 |
| A3.11 | `#7561`/`#7589` 读 X-Real-IP + 处理空 trusted peer | ★☆☆ | L486 |
| A3.12 | `#7630`/`#7590` proxy 记录版本 + 私有 service 被拒即关连接 | ★☆☆ | L487 |
| A4 | 「这四条是本轮最该补的实现项，且**全部不在锚点里**」（`#7490` `#7633` `#7632` `#7676`） | 「最该补」 | 报告一 L598 |
| A5 | `#7561`/`#7589` 对「跟 main 走」的客户端**仍是缺口**（cherry-pick 口径） | 「仍是缺口」 | 报告一 L455 |
| A6 | `#7222` 幽灵条目「note 声明但未核实」「不做推测」 | 「未核实」 | 报告一 L529、L584 |
| A7 | 证书姿态检查：不实现即恒失败；「若要支持，需自行实现 chain+sign」 | 「需自行实现」 | 报告二 L417 |
| A8 | `SessionExtend`：「属『建议跟进』，非硬性破坏」 | 「建议跟进」 | 报告二 L442–L443 |
| A9 | eMudhra/Go 工具链：「唯一的安全级必跟项」（条件：若用 Go） | 「必跟」 | 报告二 L489 |
| A10 | 各 PR 的实际 diff：「**未读代码**」，§4 的机理说明只是 note 措辞 + PR 标题的推断 | 「未读代码」 | 报告一 L587 |
| A11 | 官方移动端落后（Android v0.6.2 落后 21 提交、iOS v0.4.1 落后 116）→ 「不能作为 HarmonyOS 的对齐基线」 | 基线否定 | 报告二 L605、L670 |

### 表 B：报告的「未获取到 / 未核实 / 明确留白」（7 条）

| # | 事项 | 行号 |
| --- | --- | --- |
| B1 | `#7222` 到底对应什么改动（PR 404、git 无对应提交） | 报告一 L584 |
| B2 | v0.79.0/v0.80.0 的 dashboard 配套发布未抓取 | 报告一 L585 |
| B3 | android-client / ios-client 是否有同名版本独立 release（未抓取） | 报告一 L586 |
| B4 | 各 PR 实际 diff（未取 patch，未读代码） | 报告一 L587 |
| B5 | v0.78.1 确切发布日 | 报告一 L588 |
| B6 | management 是否按 `syncMessageVersion` 拒绝旧客户端（**未读 management 校验代码**） | 报告二 L659；另见 B8 表 L554 |
| B7 | `SessionExtend` 是否在服务端强制（只读了 proto 注释） | 报告二 L660 |
| B8 | v0.81.1 note 与区间不符的分支拓扑原因；dashboard v2.95.0 的 14 条 | 报告二 L661–L662 |

> 复查提示：表 B 的 B6/B7 是**唯一能直接改变「要不要跟」结论的未知量**（其余是数据完整性问题）。

---

# 第二部分 本仓协议接触面（`client/core/src`）

## 2.0 proto 清单与「谁在用」

| proto | 本仓文件 | 字节数 | 上游锚点（本仓自述） | 生成方式 | 生产代码引用者 |
| --- | --- | --- | --- | --- | --- |
| `management.proto` | `client/core/proto/management.proto` | 43757 | v0.81.4 / `7e791d3e2972ddb763bb0e5c3bff4f9e14f70033`（`proto/README.md`；sha256 `8916e125…`） | `build.rs` → protox → tonic-prost-build → `$OUT_DIR/management.rs`（`grpc.rs:126-128` 的 `pub mod proto`） | `grpc.rs`、`sync.rs`、`network_map.rs`、`connector.rs`、`account_auth.rs` |
| `signalexchange.proto` | `client/core/proto/signalexchange.proto` | 2634 | 同上（sha256 `9374413168551f7ded6c009dda2bfaa55e111bf138f2fe61780752a05c566ab9`） | 同一 pipeline → `$OUT_DIR/signalexchange.rs`（`signal.rs` 内独立 `mod proto`） | `signal.rs`、`peer_conn.rs`、`connector.rs` |

> 字节数与 `netbird-0.80.0-to-0.81.4.md` §4.1 记录的上游 raw 大小（43757 / 2634）**完全一致**，可作为「副本未被改动」的独立核对点。
> `management.proto` 只 import `timestamp`/`duration`，`signalexchange.proto` 只 import `descriptor`，均走 protox 内嵌 WKT 池，仓库内不带 WKT。

## 2.1 (a) Service rpc：13 个 rpc，本仓调用 6 个

`ManagementService`（`management.proto:10-71`）：

| rpc | proto 行 | 本仓是否调用 | 调用点 / 说明 |
| --- | --- | --- | --- |
| `Login(EncryptedMessage) → EncryptedMessage` | L14 | ✅ | `grpc.rs:590`（`login`）；`register()` 复用同一 rpc（`grpc.rs:633-641`）；`account_auth.rs:395`、`connector.rs:7232` 走封装 |
| `Sync(EncryptedMessage) → stream EncryptedMessage` | L20 | ✅ | `grpc.rs:685`（`open_sync_stream`），会话在 `sync.rs` |
| `GetServerKey(Empty) → ServerKeyResponse` | L24 | ✅ | `grpc.rs:477`；被 login/sync/logout/extend/PKCE 复用（`grpc.rs:507/574/705/748`） |
| `isHealthy(Empty) → Empty` | L27 | ❌ | 无命中 |
| `GetDeviceAuthorizationFlow(EncryptedMessage)` | L34 | ❌ | 无命中（本仓只做 PKCE，不做 device flow） |
| `GetPKCEAuthorizationFlow(EncryptedMessage)` | L41 | ✅ | `grpc.rs:521`（`get_pkce_authorization_flow`），调用方 `account_auth.rs:327` |
| `SyncMeta(EncryptedMessage) → Empty` | L47 | ❌ | `proto::SyncMetaRequest` 零引用；`grep -i "sync_meta\|syncmeta"` 无命中 |
| `Logout(EncryptedMessage) → Empty` | L50 | ✅ | `grpc.rs:718` |
| `Job(stream) → stream` | L53 | ❌ | `proto::JobRequest/JobResponse` 零引用（`sync.rs:19-20` 明确记为「the bidi RPC upstream is `Job` (L53), which this crate does not use」） |
| `ExtendAuthSession(EncryptedMessage)` | L61 | ✅ | `grpc.rs:762`（`extend_auth_session`），调用方 `account_auth.rs:567`、`connector.rs` 会话续期路径 |
| `CreateExpose(EncryptedMessage)` | L64 | ❌ | 无命中 |
| `RenewExpose(EncryptedMessage)` | L67 | ❌ | 无命中 |
| `StopExpose(EncryptedMessage)` | L70 | ❌ | 无命中 |

`SignalExchange`（`signalexchange.proto:9-14`）：

| rpc | proto 行 | 本仓是否调用 | 调用点 / 说明 |
| --- | --- | --- | --- |
| `Send(EncryptedMessage) → EncryptedMessage`（unary） | L11 | ✅ | `signal.rs:864`（`SignalClient::send`），业务出帧**全部**走这里（`signal.rs:855-866` `send_outgoing`）；心跳探测也走 unary（`signal.rs:678`） |
| `ConnectStream(stream) → stream`（bidi） | L13 | ✅（**只注册，不推帧**） | `signal.rs:545`；注册成功后请求体「held open and NEVER sent on」（`signal.rs:445-447`）；入向帧走 `Streaming`（`signal.rs:448`）。这是对**已部署服务器行为**的刻意对齐：`signal.rs` 模块文档「the `ConnectStream` handler … NEVER calls `stream.Recv()`」 |

## 2.2 (a) message / enum 引用聚合（`proto::<Name>` → 生产代码 file:line）

统计口径：`grep -rn "proto::<Name>" client/core/src`，按「生产代码」与「`#[cfg(test)]` 之后的测试代码」分开。**注意**：`dns_runtime.rs` / `connector.rs` 里的 `proto::op::…`、`proto::rr::…` 是 `hickory_proto` 的别名（`dns_runtime.rs:9` `use hickory_proto::op::ResponseCode;`），**不属于这两份 proto**，已剔除。

### management.proto

| message / enum | 生产引用 | 测试引用 | 用途一句话 |
| --- | --- | --- | --- |
| `EncryptedMessage` | `grpc.rs:514, 582, 673, 676, 711, 755`；`sync.rs:170` | 1 | 所有 management RPC 的外层信封（`wgPubKey` 为 base64 字符串） |
| `GetServerKey` 相关 `Empty` | `grpc.rs:477`、`grpc.rs:709`（Logout 的 `Empty`） | 0 | server key 请求 / logout 空体 |
| `ServerKeyResponse` | 类型名未显式出现；`.into_inner()` 后**只取 `.key`**（`grpc.rs:474-486`），`expiresAt`(2)/`version`(3) 不读 | 0 | 服务端 WG 公钥（供 NaCl 封装） |
| `SyncRequest` | `grpc.rs:674` | 0 | Sync 首帧唯一请求体 `{meta}` |
| `SyncResponse` | `sync.rs:139`（`from_response`）、`sync.rs:299`（decode） | 0 | Sync 推送帧 |
| `LoginRequest` | `grpc.rs:645`（`build_login_request`） | 0（另有 1 处 test decode） | 登录/注册请求 |
| `LoginResponse` | `grpc.rs:247`（`LoginOutcome.response`）、`:605/:607`（decode）、`connector.rs:2737`（`remember_login_signal`）、`connector.rs:2768`（`remember_login_relay`） | 1 | 登录响应 |
| `PeerKeys` | `grpc.rs:649` | 0 | `{sshPubKey, wgPubKey}` |
| `PeerSystemMeta` | `grpc.rs:817-818`（`build_peer_system_meta`） | 0 | 身份元数据（只填 5 个字段，见 §2.3） |
| `NetbirdConfig` | `network_map.rs:421`（`NetbirdServers::from_proto`） | 2 | STUN/TURN/signal/relay 服务器集合 |
| `EncryptedMessage`（signal 侧同名） | `signal.rs:447, 448, 565, 571, 577, 590, 693, 1200` | 2 | signal 信封（`key`/`remoteKey`/`body`） |
| `NetworkMap` | `network_map.rs:379`（文档）、`:385`（`from_proto` 入口） | 14 | 网络图（本仓最小模型） |
| `RemotePeerConfig` | `network_map.rs:281`（`PeerInfo::from_proto`） | 2 | 远端 peer |
| `Route` | `network_map.rs:300`（`ManagedRoute::from_proto`） | 2 | 管理路由 |
| `DnsConfig`（`DNSConfig`） | `network_map.rs:321`（`DnsConfig::from_proto`） | 2 | DNS 配置 |
| `PeerConfig` | `network_map.rs:366`（`PeerSelfConfig::from_proto`） | 1 | 本机 peer 配置 |
| `PkceAuthorizationFlow` / `…Request` | `grpc.rs:506`、`:508`（构造+返回）、`account_auth.rs:246` | 1 / 0 | PKCE 流程配置（含 `SessionExtend`） |
| `ExtendAuthSessionRequest` / `…Response` | `grpc.rs:749` / `grpc.rs:772`（decode） | 0 | 会话续期 |
| `Body` / `Message`（signal） | `signal.rs:370`、`:641`（构造）、`:570/:637/:638/:658`、`:594`（decode） | 15 | signal 明文体与本地形态 |
| `HostConfig` / `ProtectedHostConfig` / `RelayConfig` | 只在 `network_map.rs` 的**测试**里显式构造（`network_map.rs:719-729`）；生产代码通过 `cfg.stuns/turns/signal/relay` 字段访问 | 4/1/1 | 服务器配置子结构 |
| `SimpleRecord` / `CustomZone` / `NameServer` / `NameServerGroup` | 只在 `network_map.rs` **测试**里构造（`505-515`、`483-484`、`481`）；生产代码用字段访问 | 5/3/2/1 | DNS 记录/区域/服务器 |
| `Checks` / `CertificateChallenge` / `CertificateProof` | **0** | 0 | 姿态检查——完全不读、不回填 |
| `NetworkMapEnvelope` / `NetworkMapComponentsFull` / `PeerCompact` / `PolicyCompact` / `GroupCompact` / `RouteRaw` / `NetworkRouterList` / `NetworkResourceRaw` / `DNSSettingsCompact` / `AccountSettingsCompact` / `AccountNetwork` / `ResourceCompact` / `UserNameList` / `UserIDList` / `PeerIndexSet` / `PolicyIds` / `NetworkRouterEntry` / `ProxyPatch` | **0 类型引用**（仅 `sync.rs:145` 读字段 `network_map_envelope.is_some()` 判存在性） | 0 | components 线格式——**显式不支持** |
| `ForwardingRule` / `SSHAuth` / `SSHConfig` / `JWTConfig` / `AutoUpdateSettings` / `FlowConfig` / `MetricsConfig` / `MachineUserIndexes` / `RouteFirewallRule` / `FirewallRule` / `PortInfo` / `ProviderConfig`（生产） | **0 类型引用**（`ProviderConfig` 仅 `grpc.rs:953` 测试） | — | 未使用面 |
| `Job*` / `Expose*` / `DeviceAuthorizationFlow*` / `SyncMetaRequest` / `BundleParameters` / `BundleResult` / `Environment` / `File` / `Flags` / `NetworkAddress` / `PeerCapability` / `LazyState` / `RuleProtocol` / `RuleDirection` / `RuleAction`(作为独立类型) / `Protocol`(enum) / `JobStatus` | **0 类型引用** | — | 未使用面（`RuleAction`/`RuleProtocol` 只作为字段值出现，未被本仓按枚举显式 match） |

### signalexchange.proto

| message / enum | 生产引用 | 说明 |
| --- | --- | --- |
| `EncryptedMessage` | `signal.rs:447, 448, 565, 571, 577, 590, 693, 1200` | `{key, remoteKey, body}` |
| `Message` | `signal.rs:570, 637, 638, 658` | 本地明文形态（`key`/`remoteKey`/`body`） |
| `Body` | `signal.rs:370`（`from_parts`）、`signal.rs:641`（构造）、`signal.rs:594`（decode） | 见 §2.4 |
| `Body.Type`（`proto::body::Type`） | `signal.rs:374-375`（decode + 兜底 `Candidate`）、`signal.rs:678`（`Heartbeat`）、`connector.rs:6082-6087`（分发）、`peer_conn.rs:820-821` | 见 §2.4 |
| `Mode`（`proto::Mode`） | **0** | 不读不写 |
| `RosenpassConfig` | **0** | 不读不写 |

## 2.3 (a) `SyncRequest` / `SyncResponse` / `Login*` 实际读写的字段

### `SyncRequest`（`management.proto:126-129`）——只有 `meta`，本仓填 `meta`

`grpc.rs:673-676`：`proto::SyncRequest { meta: Some(build_peer_system_meta(&meta)) }`，sealed 后作为**唯一**请求帧。

### `SyncResponse`（`management.proto:132-168`）——读 4 个字段，其余不读

判定依据：`sync.rs:139-163`（`SyncUpdate::from_response`，唯一读取点）。

| 字段 | 号 | 本仓 | 证据 |
| --- | --- | --- | --- |
| `netbirdConfig` | 1 | ✅ 读 → `NetbirdServers` | `sync.rs:157` |
| `peerConfig`（deprecated） | 2 | ❌ 不读 | — |
| `remotePeers`（deprecated） | 3 | ❌ 不读 | — |
| `remotePeersIsEmpty`（deprecated） | 4 | ❌ 不读 | — |
| `NetworkMap` | 5 | ✅ 读 → `NetworkMap::from_proto` | `sync.rs:153-156` |
| `Checks` | 6 | ❌ 不读 | `grep proto::Checks` = 0 |
| `sessionExpiresAt` | 7 | ✅ 读（仅 `.seconds`，三态编码） | `sync.rs:159` |
| `NetworkMapEnvelope` | 8 | ⚠️ **只判存在性**，`version==1` 且存在 → `ManagementError::Parse`（显式失败） | `sync.rs:144-152` |
| `Version` | 9 | ✅ 读（仅与 `==1` 比较） | `sync.rs:144` |

### `NetworkMap`（`management.proto:439-480`）——读 7 个字段

判定依据：`network_map.rs:385-416`（`NetworkMap::from_proto`，唯一读取点）。

| 字段 | 号 | 本仓 | 说明 |
| --- | --- | --- | --- |
| `Serial` | 1 | ✅ | 用于快照新旧判定 |
| `peerConfig` | 2 | ✅ | `PeerSelfConfig`（见下） |
| `remotePeers` | 3 | ✅ | `PeerInfo` 列表 |
| `remotePeersIsEmpty` | 4 | ✅ | 空数组旁路（proto3 无法区分 null/空） |
| `Routes` | 5 | ✅ | `ManagedRoute`；**不可解析（IPv6/非法）→ 跳过并记录**，不是错误 |
| `DNSConfig` | 6 | ✅ | `DnsConfig`（见下） |
| `offlinePeers` | 7 | ✅ | `PeerInfo`（与 online 同构） |
| `FirewallRules` | 8 | ❌ | 无命中 |
| `firewallRulesIsEmpty` | 9 | ❌ | — |
| `routesFirewallRules` | 10 | ❌ | — |
| `routesFirewallRulesIsEmpty` | 11 | ❌ | — |
| `forwardingRules`（deprecated） | 12 | ❌ | — |
| `sshAuth` | 13 | ❌ | — |

子结构实际读取的字段：

| 子结构 | 读到的字段 | 未读的字段 |
| --- | --- | --- |
| `RemotePeerConfig`（`network_map.rs:281-293`） | `wgPubKey`(1)、`allowedIps`(2)（逐个 `ParsePrefix`+mask，IPv6 直接 Parse 错）、`fqdn`(4) | `sshConfig`(3)、`agentVersion`(5)、`lazyState`(6) |
| `PeerConfig`（`network_map.rs:366-375`） | `address`(1)、`dns`(2)、`fqdn`(4)、`RoutingPeerDnsResolutionEnabled`(5)、`LazyConnectionEnabled`(6)、`mtu`(7) | `sshConfig`(3)、`autoUpdate`(8)、`address_v6`(9) |
| `Route`（`network_map.rs:300-317`） | `ID`(1)、`Network`(2)、`NetworkType`(3)、`Peer`(4)、`Metric`(5)、`Masquerade`(6)、`NetID`(7)、`Domains`(8)、`keepRoute`(9)、`skipAutoApply`(10) | —（全字段读） |
| `DNSConfig`（`network_map.rs:321-362`） | `ServiceEnable`(1)、`NameServerGroups`(2)、`CustomZones`(3) | `ForwarderPort`(4, deprecated) |
| `CustomZone` | `Domain`/`Records`/`SearchDomainDisabled`/`NonAuthoritative` | — |
| `SimpleRecord` | `Name`/`Type`/`Class`/`TTL`/`RData`（全字段） | — |
| `NameServerGroup` / `NameServer` | `NameServers`/`Primary`/`Domains`/`SearchDomainsEnabled`；`IP`/`NSType`/`Port`（Port 强校验 0..=65535） | — |
| `NetbirdConfig`（`network_map.rs:421-440`） | `stuns[].uri`(1)、`turns[]{hostConfig.uri,user,password}`(2)、`signal.uri`(3)、`relay{urls,tokenPayload,tokenSignature}`(4) | `flow`(5)、`metrics`(6)、`HostConfig.protocol`(2) |

> **能力面结论**：本仓的网络图**只消费「连接用」的那一半**——peer、路由、DNS、服务器四类；**防火墙/防火墙路由规则、SSH 授权、ingress 转发、姿态检查一概不消费**。这与 HarmonyOS 侧把 NAT/路由交给系统 VpnConnection 的架构一致，但也意味着「上游新增一条 firewall/SSH 语义」在本仓**天然落空**（不是丢弃，是从未解码）。

### `LoginRequest` / `LoginResponse`

`LoginRequest`（`management.proto:175-186`，`grpc.rs:645-655` 构造）：

| 字段 | 号 | 本仓 |
| --- | --- | --- |
| `setupKey` | 1 | ✅（`LoginParams.setup_key`；空串=不带） |
| `meta` | 2 | ✅ `build_peer_system_meta` |
| `jwtToken` | 3 | ✅（空串=不带；「既无 setupKey 也无 JWT」是合法的重连形态，`grpc.rs:552-559`） |
| `peerKeys` | 4 | ✅ `{ssh_pub_key, wg_pub_key}`，其中 `wg_pub_key` = **base64 字符串的字节**（刻意复刻上游 quirk，`grpc.rs:28-31`） |
| `dnsLabels` | 5 | ✅ 但**恒为空**（`dns_labels: Vec::new()`，`grpc.rs:654`） |

`PeerSystemMeta`（`management.proto:257-279`，`grpc.rs:817-831`）**只填 5 个字段**：`hostname`(1)、`goOS`(2)、`OS`(6)（`human_os_name()` 做 HarmonyOS 显示名映射）、`netbirdVersion`(7)、`OSVersion`(10)。其余留 `Default`：`kernel`、`core`、`platform`、`uiVersion`、`kernelVersion`、`networkAddresses`、`sysSerialNumber`、`sysProductName`、`sysManufacturer`、`environment`、`files`、`flags`、**`capabilities`（空）**、**`syncMessageVersion`（0 = Base）**、`certificateProofs`（空）。

`LoginResponse`（`management.proto:281-294`）：

| 字段 | 号 | 本仓 |
| --- | --- | --- |
| `netbirdConfig` | 1 | ✅ `NetbirdServers::from_proto`（`connector.rs:2768-2776` relay、`connector.rs:2737-2748` signal） |
| `peerConfig` | 2 | ⚠️ 只读 `address`（`grpc.rs:613-617` → `LoginOutcome.peer_address`） |
| `Checks` | 3 | ❌ 不读 |
| `sessionExpiresAt` | 4 | ✅（仅 `.seconds`，三态：`None`/`Some(0)`/`Some(t)`） |

## 2.4 (a) signalexchange `Connect`/`Send` 中 `Body` 的 type 处理

`Body.type`（`signalexchange.proto:45-52`）声明 6 个值：`OFFER=0 / ANSWER=1 / CANDIDATE=2 / MODE=4 / GO_IDLE=5 / HEARTBEAT=6`。

| type | 发送 | 接收分发 | 证据 |
| --- | --- | --- | --- |
| `OFFER` | ✅ | ✅ → `PeerSignalKind::Offer` | `connector.rs:6083`；`peer_conn.rs:2498-2534`（`handle_signal_with_session_id` 的 Offer 分支） |
| `ANSWER` | ✅ | ✅ → `Answer` | `connector.rs:6084` |
| `CANDIDATE` | ✅ | ✅ → `Candidate`（decode 兜底值也是 `Candidate`，`signal.rs:374-375`） | `connector.rs:6085`；`ice_session` trickle |
| `HEARTBEAT` | ✅（自寻址探测） | ❌ **不入业务分发**（`_ => return`，`connector.rs:6086`）——但会重置静默窗（任何入站帧都算，`signal.rs` 模块文档） | `signal.rs:678` |
| `MODE` | ❌ | ❌ | 无引用（`Body.mode` 字段亦不读） |
| `GO_IDLE` | ❌ | ❌ | `connector.rs:6074` 注释「GO_IDLE 走 connMgr，非本增量」 |

`Body` 其余字段：读/写 `payload`(2)、`wgListenPort`(3)、`netBirdVersion`(4)、`relayServerAddress`(8)、`sessionId`(10)；**不读不写** `mode`(5)、`featuresSupported`(6)、`rosenpassConfig`(7)、`relayServerIP`(11)（`signal.rs:1312` 断言其为 `None`：注释「relayServerIP needs the resolved instance IP we do not track」）。`Body.Message` 的 `key`/`remoteKey` 均按 base64 公钥处理。

## 2.5 (b) 「未实现 / 不支持 / 有意偏离上游」声明

统计（`grep -rniE "未实现|不支持|有意偏离|偏离|deviat|not supported|unsupported|not implemented|TODO|follow-up|待跟进" client/core/src`，排除 `target/`）：

- 命中 **138 行**（不含「上游」二字；若把 `上游` 一起算，是 374 行，其中绝大多数是 banner 的常规引用）。
- 去噪（`UnsupportedUrl` 等**错误变体名**、`unsupported-socket-kind` 之类 token、测试断言）后，**实质声明 30 条**。按域合并如下（保留代表性行号，括号内为同域其余行号）。

### A. 协议/能力面「明确不支持」（14 条）

| # | 声明 | 位置 | 原句要点 |
| --- | --- | --- | --- |
| A1 | components NetworkMap 线格式不支持，且**显式报错** | `sync.rs:140-152` | 「Components wire format is explicitly unsupported… applying nothing here must be loud」+ `ManagementError::Parse` |
| A2 | 不广告 `PeerCapabilityComponentNetworkMap`，`syncMessageVersion = 0`（Base） | `sync.rs:51-61`；`grpc.rs:810-816` | 「we do NOT advertise … so management keeps sending the legacy full `NetworkMap`」 |
| A3 | `PeerSystemMeta` 只发 identity 子集，capabilities 留空 | `grpc.rs:810-816` | 「we send the identity subset and leave capabilities EMPTY」 |
| A4 | IPv6 路由不支持 | `network_map.rs:271`（另 `connector.rs:5159`） | 「route network … is not an IPv4 prefix (**IPv6 routes not supported yet**)」 |
| A5 | IPv6 endpoint 不支持（配置面） | `config.rs:35`、`config.rs:489` | 「bracketed IPv6 endpoints not supported (**IPv4 only**)」 |
| A6 | IPv6 host 不支持（REST 面） | `management.rs:638` | 「IPv6 hosts not supported yet」 |
| A7 | TURN 硬拒绝（STUN-only 收集） | `ice.rs:107-121` | 「`turn:` is a hard `UnsupportedUrl` — TURN/relay is N5b scope」 |
| A8 | IPv6 STUN/stun URI 不支持（udp4-only） | `ice.rs:128-130`、`ice.rs:438` | 「ipv6 stun server … unsupported (udp4-only gathering)」 |
| A9 | ICE mux 无 TURN/relay 地址 | `ice_mux.rs:57` | 「Upstream's `GetRelayedAddr` is not implemented there either」 |
| A10 | relay URL 只接受 `rel://`/`rels://`，其余 typed fail-closed | `relay_client.rs:35-36`、`:411-475` | 「Everything else (`quic://`, `turn://`, …) is a typed `UnsupportedUrl` — no fallback, no downgrade」 |
| A11 | IPv4 fragment 不支持（DNS transport） | `dns_transport.rs:12` | 「IPv4 fragments are unsupported」 |
| A12 | 不支持的 DNS record class 跳过 | `dns_resolver.rs:115` | 「unsupported record class」 |
| A13 | IPv6 字面量在 host harness 不支持 | `host_sockets.rs:702`、`:728` | 「IPv6 literals are not supported」 |
| A14 | `ClientSecret` 不支持（仅内嵌 IdP 场景） | `account_auth.rs:250`、`:684` | `Err("unsupported-client-secret")` |

### B. 「有意偏离上游」（deliberate deviation，5 条）

| # | 声明 | 位置 | 原句要点 |
| --- | --- | --- | --- |
| B1 | relay token 过期即断会话，**比上游更严** | `relay_client.rs:48-51`、`:2345-2353` | 「This is STRICTER than upstream — NetBird keeps established sessions… Recorded here as a deliberate deviation」 |
| B2 | relay 退避**无 jitter**（上游随机化） | `relay_client.rs:80-81` | 「exactly `2s, 4s, 8s, 16s, 32s, 60s, 60s, …` with NO jitter (upstream randomizes)」 |
| B3 | 旧对端（无 `sessionId`）保留「凭证变化」重建判据 | `peer_conn.rs:2479-2514`、`peer_conn.rs:6942-6946` | 「这是**有意偏离**上游「已有 agent + 无 ID → 直接 return」的 skip 语义（`worker_ice.go:105-109`）」 |
| B4 | `LoginRequestBody::Plaintext` 明文体模式 | `grpc.rs:55-59` | 「**NOT upstream behavior**, kept only for tests/debugging」 |
| B5 | `EncryptedMessage.wgPubKey` 的 base64-as-bytes quirk **刻意复刻** | `grpc.rs:28-31` | 「We do not silently "fix" this」 |

### C. TODO / follow-up / 待办（6 条）

| # | 声明 | 位置 | 说明 |
| --- | --- | --- | --- |
| C1 | REST 侧 setup-key 注册是 mock-only | `management.rs:29-43`、`:84-87`、`lib.rs:47` | 「`TODO(未确认)`」「`/api/peers` is **GET-only**；没有 REST 注册端点…Do NOT ship it unmodified」；常量 `ENDPOINT_REGISTER_TODO_UNCONFIRMED` |
| C2 | 平台安全存储未实现 | `lib.rs:40`、`credential.rs:12` | 「a **future implementation point: NOT implemented, NOT verified**」 |
| C3 | relay TLS connector 待 increment D 注入 | `relay_client.rs:109-113`、`:1615-1617` | 「`TODO(increment D)`: real `RelayTlsConnector` (rustls + management-injected CA) is provided by the connector」；「relay host resolution still uses the platform resolver」 |
| C4 | signal URI 运行中变更不支持 | `connector.rs:5838-5842`、`:5895-5896`、`network_map.rs:214` | 上游 `engine.go:1185` 注 "todo update signal"；本仓「运行中变更不支持，如实记录」 |
| C5 | 明文 REST transport 拒绝 https | `management.rs:575-599`、`:802` | 「`https` → `UnsupportedUrl`（TLS 在 gRPC 路径；REST 侧仍是 mock 基线）」 |
| C6 | 未广告 relay 时对端判 "Relay is not supported"（行为说明，非缺口） | `signal.rs:1295-1298` | 「与修复前完全一致（对端照旧判定 "Relay is not supported"，行为不变）」 |

### D. 诊断/证据类偏离（非协议面，3 条，仅提示）

`sys.rs:5`、`sys.rs:11`、`sys.rs:70`（libc 闭表的已登记偏离）；`n2h_collector.rs:373`、`:3448`（design deviation）；`n2_ring.rs:80`、`:894`（`legacy-start-index-unsupported`）。这些与上游协议无关，不进入差距对照范围。

### E. ⚠️ 一条**自相矛盾**的声明（复查时先修文档口径）

- `lib.rs:56`：「the upstream `EncryptedMessage` NaCl body-encryption layer is **explicitly NOT implemented** (module docs)」。
- 但 `envelope.rs:1-20` 实现了 `GetServerKey` + `crypto_box`（X25519 + XSalsa20-Poly1305），`grpc.rs:583-604` 的加密登录路径就是用它，`grpc.rs:114-119` 也把「N3-3」记为已实现。
- 结论：**`lib.rs:56` 是过期陈述**（停留在 N3-2 阶段），不能作为「未实现」的证据。这是本仓文档口径的一处真实缺陷，建议在下一轮文档同步里改掉。

---

# 第三部分 模块 ↔ 上游域映射

口径：每个**非测试**模块一行；`bin/`、`*test*.rs`、`n2_*.rs`（探针/诊断）只一行归类。
「上游包/目录」= 该模块 banner 或注释里自述的对照对象（`?` = banner 未点名，无法确认）；「锚点」= banner 里给出的 commit 短 sha / PR 号，无则「无」。
锚点简写：`7914010` = `791401060d2b95e5f51e3439c0649729132f571e`（旧 pin）；`7e791d3` = `7e791d3e2972ddb763bb0e5c3bff4f9e14f70033`（v0.81.4，当前 pin）；`67c2041` = `67c2041fb5534c19d7b2320617cfc3aaab8e7d3d`。

| 模块 | 上游 Go 包/目录 | 一句话职责 | 锚点 |
| --- | --- | --- | --- |
| `abi.rs` | 无（本仓设备自检） | dlopen 自身 + 按名解析 14 个冻结符号（不调用） | 无 |
| `account_auth.rs` | `client/android/client.go:194-215`、`client/internal/auth/auth.go:184-236`、`client/internal/profilemanager` | UI 进程的交互式登录动作（PKCE + SessionExtend + 登录后 mgmt Login/Register） | 无 sha（仅文件:行） |
| `alloc_stats.rs` | 无 | Rust 堆分配计数（`CountingAllocator`） | 无 |
| `backoff.rs` | `shared/management/client/grpc.go:188-198`、`client/grpc/retry.go:21-55` | 管理连接重连退避（cenkalti/backoff v4 形状） | `7914010` |
| `btkeep.rs` | 无（BoringTun ffi） | 用 `#[used]` 保 14 个 ffi 符号不被链接器 GC | 无 |
| `chunk.rs` | 无 | CHUNK 诊断文本分片通道 | 无 |
| `config.rs` | `client/iface/iface.go:29` | 客户端配置模型 + 自研严格 JSON 读取（无 serde） | `67c2041`（`:93`） |
| `connector.rs` | `client/internal/connect.go`、`engine.go`、`client/server`、`client/netevents`、`client/android` | 连接生命周期编排：控制面协议链 → 数据面 seam | `7914010` + `67c2041`（`:5198`） |
| `credential.rs` | ? | 凭据存储 trait（仅内存实现，非安全） | 无 |
| `dns_resolver.rs` | `client/internal/dns/{server,host,local}.go`、`engine.go` | 纯 DNS 快照/记录解析/选路/UDP fitting（无 socket） | `67c2041`；Android `147bb4f`（见 `docs/native-dns.md`） |
| `dns_runtime.rs` | ?（上游 DNS forwarder 运行时） | DNS worker：transport + 队列 + 快照执行 | 无 |
| `dns_transport.rs` | ? | smoltcp 上的本机 DNS IPv4 UDP/TCP 栈 | 无 |
| `dns_upstream.rs` | ? | 单个上游的异步 wire 交换（物理 DNS 走受保护 socket） | 无 |
| `envelope.rs` | `shared/management/client/grpc.go:585-637` | management/signal 报文体的 NaCl crypto_box 封装 | `7914010` |
| `grpc.rs` | `shared/management/client/grpc.go`、`client/internal/auth/auth.go:491-521` | management gRPC 通道 + Login/Register/Sync/Logout/ExtendAuthSession/PKCE | `7914010` + **`7e791d3`（`UPSTREAM_COMMIT`，`:121`）** |
| `hilog.rs` | 无 | HiLog 输出通道（domain 0x2900） | 无 |
| `host_sockets.rs` | `client/net`（受保护 socket 语义） | **HOST-ONLY** 联调 harness（非设备路径） | 无 |
| `ice.rs` | `client/internal/peer/ice`、`client/internal/stdnet`、`signaler.go:32-41` | ICE 候选收集（host + srflx），agent-less | `7914010` |
| `ice_mux.rs` | `client/iface/{bind,udpmux,device}`、`universal.go:146-150` | ICE 与 WG **共用**一条已保护 UDP socket 的 mux | 无 sha |
| `ice_session.rs` | `client/internal/peer/ice/agent.go:114-123`、`handshaker.go`、`client/iface/bind/ice_bind.go` | ICE 连通性检查/提名/keepalive（真 MESSAGE-INTEGRITY + FINGERPRINT） | `7914010` |
| `ledger.rs` | 无 | fd 账本（转移标记 + 规范摘要） | 无 |
| `lib.rs` | 无 | crate 根 + 模块索引 + DEVIATIONS 登记 | 无 |
| `management.rs` | `shared/management/http/util/util.go`、`client/internal/auth`、（`openapi.yml` schemas） | management **REST API**（`/api/...`）客户端骨架（gRPC 不在此） | `7914010` + **`7e791d3`（`:74`）** |
| `mgmtsock.rs` | `client/net`、`shared/management/client` | management 自有 socket 的 protect 门（fail-closed） | `7914010` |
| `napi.rs` | `client/android/client.go`、`client/net/protectsocket_android.go` | 手写 NAPI 导出层（唯一 threadsafe function = socket-supply 唤醒） | 无 |
| `net.rs` | 无 | 裸 IPv4/UDP 包构造与解析 | 无 |
| `network_map.rs` | `client/internal/engine.go`（`updateNetworkMap`） | NetworkMap/NetbirdConfig → 最小模型（本仓协议解码核心） | `7914010` + `67c2041`（`:171`） |
| `peer_conn.rs` | `client/internal/peer/signaler.go`、`handshaker.go`、`worker_ice.go:100-157`、`peer/guard` | per-peer ICE 编排：offer/answer/candidate → selected pair → WG endpoint | `7914010` + **PR #7814**（`:6763`） |
| `phone_log.rs` | 无 | 手机侧持久诊断日志（HiLog 的 tee） | 无 |
| `protected_dns.rs` | `client/internal/dns`、`client/internal/stdnet` | 每 DNS 服务器一条受保护 UDP socket 的解析链（含降级链） | 无 |
| `relay.rs` | `shared/relay/messages/message.go` | relay 帧编解码（byte-exact，纯 codec） | `7914010` |
| `relay_client.rs` | ?（banner 未引上游包；依据 `docs/relay-client-spec-20260914.md`） | relay 连接状态机（WS + Auth + Subscribe + OpenConn + keepalive + token） | 无 |
| `relay_testserver.rs` | 无（test-only） | 进程内假 relay **服务端**（供 e2e） | 无 |
| `route_audit.rs` | 无 | 已接受管理的路由行的有界诊断格式化 | 无 |
| `route_selector.rs` | `client/internal/routeselector/routeselector.go`、`routemanager/{selection,manager}.go` | 纯路由选择状态（哪些管理路由真正安装） | **`f5707c3`**（`:34`） |
| `signal.rs` | `shared/signal/client/grpc.go`、`shared/signal/proto/{constants.go,signalexchange.proto}`、`client/internal/peer/signaler.go` | signal 通道（注册 + unary 收发 + 心跳探测 + 重连） | `7914010` + **PR #8175**（`:534`）+ **PR #7814**（`:1340`） |
| `socket_supply.rs` | `client/net/protectsocket_android.go`、`client/android/client.go` | 每次拨号的「申请—protect—交 fd」桥（推/拉两种模式） | 无 |
| `state.rs` | ? | 连接状态机（纯逻辑、无 I/O） | 无 |
| `status_events.rs` | `client/internal/peer/status.go:491/521/531/568/604/368/662`、`notifier.go:180-213` | peer 状态边沿触发发布（合并唤醒） | 无 sha |
| `stun.rs` | `client/internal/peer/ice/agent.go:64-68`（`DisableIPv6Discovery`） | RFC 5389 STUN 子集编解码 | `7914010` |
| `sync.rs` | `shared/management/client/grpc.go:478-521`、`shared/management/grpc/sync_message_versions.go:9-16` | management Sync 长连接会话（解码 + 退避重连） | `7914010` |
| `sys.rs` | 无 | libc 闭表（冻结的 syscall 集合） | 无 |
| `tun.rs` | `client/iface` | TUN 数据面（只持有 dup fd 的合同） | 无 |
| `util.rs` | 无 | 自研编码器（JSON 转义/hex/base64/SHA-256） | 无 |
| `wg.rs` | BoringTun（非 Go 包） | 单隧道握手 + 双向转发探针 | 无 |
| `wg_device.rs` | `client/iface/device`、`client/iface/bind`、`client/internal/peer` | 多 peer WG 设备（peer 增删改、出向路由、入向解封装） | 无 sha |
| `ws.rs` | 无（RFC 6455 + relay spec §1.2） | 手写 WebSocket 客户端子集 | 无 |

**只一行归类（不展开）**：

- `bin/nbinterop.rs` — 主机侧联调 CLI（驱动真实协议栈对自托管服务器；非设备路径）。
- `relay_testserver.rs` — test-only 假 relay 服务端（已在上表，不重复计入功能面）。
- 诊断/探针 11 个：`n2h_collector.rs`（设备侧证据采集器 I0/I1/I3/I4）、`n2h.rs`（路由排除隔离证据）、`n2_a_event.rs`（A 列事件触发原语）、`n2_cd.rs`（C/D 列 App 侧夹心）、`n2_control.rs`、`n2_ring.rs`（应用内证据环形文件）、`n2_sandwich.rs`（I/Ws 夹心编排）、`n2_socket_trace.rs`（外层 socket 收据）、`n2_stimulus.rs`（B 断流刺激）、`n2_outer_receipt.rs`（外层 UDP 源收据）。**全部默认关闭、不属于产品协议面**，与上游差距对照无关。

---

# 第四部分 已知的上游行为对齐点（锚点清单）

「锚点」= 本仓文件明写的上游 commit / PR。用途：下次对照时，先看这些文件是否被上游改动命中。

| 本仓文件 | 上游文件/PR | 锚点 commit | 本仓位置 |
| --- | --- | --- | --- |
| `client/core/proto/management.proto`、`signalexchange.proto` | `shared/management/proto/management.proto`、`shared/signal/proto/signalexchange.proto` | **`7e791d3`**（v0.81.4，annotated tag 对象 `2cbeca2`） | `proto/README.md` |
| `src/grpc.rs` | `shared/management/client/grpc.go`、`client/internal/auth/auth.go` | `7914010` + **`7e791d3`**（`UPSTREAM_COMMIT`，`grpc.rs:121`） | `grpc.rs:13`、`:121` |
| `src/management.rs` | `shared/management/http/*`、`client/internal/auth` | `7914010` + **`7e791d3`**（`management.rs:74`） | `management.rs:16`、`:74` |
| `src/sync.rs` | `shared/management/client/grpc.go:478-521`、`shared/management/grpc/sync_message_versions.go:9-16` | `7914010` | `sync.rs:13` |
| `src/backoff.rs` | `shared/management/client/grpc.go:188-198`、`client/grpc/retry.go:21-55` | `7914010` | `backoff.rs:9` |
| `src/envelope.rs` | `shared/management/client/grpc.go:585-637`、`encryption/encryption.go:18-24` | `7914010` | `envelope.rs:13` |
| `src/network_map.rs` | `client/internal/engine.go`（`updateNetworkMap`）、DNS 语义 `67c2041` | `7914010` + **`67c2041`** | `network_map.rs:11`、`:171` |
| `src/connector.rs` | `client/internal/connect.go`、`engine.go`、`client/server`、`netevents` | `7914010` + **`67c2041`**（MTU 语义，`:5198`） | `connector.rs:9`、`:5198` |
| `src/signal.rs` | `shared/signal/client/grpc.go`、`shared/signal/proto/*`、`peer/signaler.go` | `7914010` + **PR #8175**（`:534`）+ **PR #7814**（`:1340`） | `signal.rs:14`、`:534`、`:1340` |
| `src/peer_conn.rs` | `client/internal/peer/{signaler,handshaker,worker_ice}.go`、`peer/guard` | `7914010` + **PR #7814**（`:6763`） | `peer_conn.rs:22`、`:6763` |
| `src/ice.rs` | `client/internal/peer/ice`、`client/internal/stdnet`、`signaler.go:32-41` | `7914010` | `ice.rs:9`、`:16` |
| `src/ice_session.rs` | `client/internal/peer/ice/agent.go:114-123`、`handshaker.go`、`client/iface/bind/ice_bind.go` | `7914010` | `ice_session.rs:20`、`:229` |
| `src/ice_mux.rs` | `client/iface/{bind,udpmux,device}`（`UniversalUDPMuxDefault`、`universal.go:146-150`） | 无 sha | banner |
| `src/stun.rs` | `client/internal/peer/ice/agent.go:64-68` | `7914010` | `stun.rs:27` |
| `src/mgmtsock.rs` | `client/net`、`shared/management/client` | `7914010` | `mgmtsock.rs:14` |
| `src/relay.rs` | `shared/relay/messages/message.go` | `7914010` | `relay.rs:8` |
| `src/relay_client.rs` | relay 客户端行为（`docs/relay-client-spec-20260914.md` §1/§4/§5/§6/§8） | 无 sha | banner |
| `src/dns_resolver.rs` | `engine.go`、`client/internal/dns/{server,host,local}.go`；Android 语义 | **`67c2041`** + Android **`147bb4f`** | `dns_resolver.rs:2`；`docs/native-dns.md:5` |
| `src/config.rs` | `client/iface/iface.go:29`（`DefaultMTU = 1280`） | **`67c2041`** | `config.rs:93` |
| `src/route_selector.rs` | `client/internal/routeselector/routeselector.go`、`routemanager/{selection,manager}.go` | **`f5707c3`** | `route_selector.rs:34-36`；`docs/route-selection.md:61` |
| `src/status_events.rs` | `client/internal/peer/status.go`、`notifier.go` | 无 sha | banner |
| `src/socket_supply.rs`、`src/napi.rs` | `client/net/protectsocket_android.go`、`client/android/client.go` | 无 sha | banner |
| `src/account_auth.rs` | `client/android/client.go:194-215`、`client/internal/auth/auth.go:184-236`、`profilemanager` | 无 sha | banner |
| `docs/native-dns.md` | NetBird `67c2041`、Android client `147bb4f` | **`67c2041`** / **`147bb4f`** | `native-dns.md:5` |
| `docs/route-selection.md` | `client/internal/routeselector/routeselector.go` | **`f5707c3`** | `route-selection.md:61` |

**锚点分布统计**：`7914010`（旧 pin）出现在 14 个文件；`7e791d3`（v0.81.4 当前 pin）只在 2 处常量（`grpc.rs:121`、`management.rs:74`）+ `proto/README.md`；`67c2041` 在 4 处（DNS 语义 + MTU）；PR 号只有 2 个（#8175、#7814，均来自 0.0.55 那次对齐）。`f5707c3`（路由选择，2026-10-06）比 proto pin 更新，属「行为锚点超前于协议锚点」的个例。

---

# 附录 A：本次盘点的可复现命令

```sh
# 1) proto 字节数与符号表
wc -c client/core/proto/*.proto
grep -oP '^\s*(message|enum)\s+\K\w+' client/core/proto/management.proto | sort -u   # 88 个
grep -oP '^\s*(message|enum)\s+\K\w+' client/core/proto/signalexchange.proto | sort -u # 6 个

# 2) rpc 调用点（tonic 生成方法为 snake_case）
grep -rn "\.login(\|\.sync(\|\.get_server_key(\|\.get_pkce_authorization_flow(\|\.logout(\|\.extend_auth_session(" client/core/src --include=*.rs
grep -rn "\.connect_stream(\|\.send(" client/core/src/signal.rs

# 3) proto 符号引用（区分生产/测试：先取 #[cfg(test)] 行号再比较）
grep -rn "proto::[A-Za-z_]" client/core/src --include=*.rs

# 4) 声明类
grep -rniE "未实现|不支持|有意偏离|偏离|deviat|not supported|unsupported|not implemented|TODO|follow-up|待跟进" client/core/src --include=*.rs | wc -l   # 138

# 5) 锚点
grep -rnE "\b(7914010|7e791d3|67c2041|147bb4f|f5707c3)[0-9a-f]*" client/core/src docs/native-dns.md docs/route-selection.md
grep -rn "PR #[0-9]" client/core/src
```

# 附录 B：口径与已知不确定

1. **测试代码单独计数**：§2.2 的「测试引用」按各文件 `#[cfg(test)]` 起始行判定；`tests/` 目录（集成测试）**未纳入**本次 grep（任务限定 `client/core/src`），所以「生产引用 = N」不等于「全仓引用 = N」。
2. **`proto::` 别名污染**：`dns_runtime.rs`/`connector.rs` 的 `proto::op::*`、`proto::rr::*` 来自 `hickory_proto`，已剔除；`proto::management_service_client::*` 与 `proto::signal_exchange_client::*` 是 tonic 生成的 client 类型，单列。
3. **未展开的「面」**：management **REST**（`management.rs`，`/api/peers`、`/api/*`）不属于两份 proto，本次只记它的存在与 mock 状态，未逐 endpoint 盘点；`flow.proto`、`daemon.proto`、`proxy_service.proto` 本仓**均未引入**（目录内只有两份 proto），与报告 B5/B6/B8 的「服务端内部」判定一致。
4. **报告行号时效**：§1 中的行号取自当前仓库内 `docs/upstream/*.md`（未改动）；报告内部的 `file:line` 指向上游各自检出（v0.80.0 / v0.81.4），上游前进后会漂移（README L19 已声明）。
5. **本仓 banner 里的 proto 行号也已漂移**：例如 `sync.rs:55` 引「management.proto L819-824」讲 components envelope，而 v0.81.4 副本里该说明在 L161-165 / L833-849；`grpc.rs:22/35` 引的 `PeerSystemMeta`/`LoginResponse` 行号亦偏差 1 行。这类引用**不要**当精确坐标用。
6. **一处文档矛盾**：`lib.rs:56` 称 NaCl body 加密「explicitly NOT implemented」，与 `envelope.rs`/`grpc.rs` 的实现相反（见 §2.5-E）。本次按代码为准记录，不改文件。
