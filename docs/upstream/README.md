# 上游变更调研记录

本目录保存针对 NetBird 上游版本区间的调研报告。它们是一次性调研的产出，不是长期维护的文档：上游继续前进后，这些报告描述的就是历史区间。

## 为什么在这里

0.0.55 把上游 pin 从 commit `7914010`（2026-09-12）对齐到 tag `v0.81.4`（commit `7e791d3`，2026-10-24）。做这个决定前需要回答两个问题：区间内官方改了什么、哪些需要本客户端跟进。两份报告就是证据链，提交进仓库的理由是：pin 为什么停在这个 tag、为什么某些官方变更我们不做，答案都在里面。

## 文件

| 文件 | 覆盖区间 | 说明 |
| --- | --- | --- |
| [netbird-0.79.0-to-0.80.0.md](netbird-0.79.0-to-0.80.0.md) | v0.78.1 → v0.79.0 → v0.80.0 | 两个正式版的逐条变更（88 个 bullet，含标签分类）、note 与 git 区间差异、对第三方客户端有实际影响的条目 |
| [netbird-0.80.0-to-0.81.4.md](netbird-0.80.0-to-0.81.4.md) | v0.80.0 → v0.81.4 | 五个正式版（0.81.0–0.81.4）的逐条变更、协议 diff、需要客户端配合的条目（证书姿态、ingress 下线、SessionExtend、eMudhra CA） |

## 两点使用提醒

1. **不能只看 release note**。0.81.1 的 note 只有 1 条但实际有 17 个提交，0.81.2 的 note 只有 1 条但实际有 6 个；0.81.4 的 note 有一条重复 bullet。两份报告因此都以 git compare 区间为准，note 只作对照。这些版本的 note 里也**没有** Breaking Changes 小节，不能据此认为没有影响。
2. **行号时效**。报告里的 `file:line` 取自各自写作时的检出（`v0.81.4` 或 `v0.80.0`），上游继续前进后会漂移。

## 原始数据在哪

报告依赖的原始 JSON（releases、tags、compare 区间、git trees）、逐 tag 的 proto 原文、以及逐 PR 的 patch 都在 `artifacts/upstream-eval-2026-10-24/`。该目录**不入库**（见根 `.gitignore`），属于本机过程证据；如果换了机器需要重新抓取，报告里每条结论都附了来源 URL。

## 结论怎么落地的

- 协议层：只有 `management.proto` 有纯增量字段（`certificateProofs` / `certificateChallenge`、`SessionExtend`）与 ingress 相关的 deprecated 标记；`signalexchange.proto`、`flow.proto`、relay 协议在整个区间**逐字节未变**。所以 pin 对齐只是让副本可核验，不改行为。
- 行为层：从两份报告里挑出与本仓自研机制同域的上游修复，逐条对照后确认两个真实缺陷（Signal 注册等待无上界、relay 终态不卸承载）与一个能力缺口（per-peer ICE sessionId），已在 0.0.55 修复；其余判为「结构上不成立」或「无关」，理由记在发布记录里。

## 2026-11-30：v0.81.4 → v0.84.0

上面两份报告停在 pin `v0.81.4`。为了让 pin 再往前走一步，我们对 `v0.81.4..v0.84.0`（7 个正式版、169 个提交、1127 个文件、10.7 万行）做了一轮完整调研：六份分域分析、一份本仓接触面盘点、三席独立盲审、四份实现规格。这批文档与 pin 抬到 `v0.84.0`（commit `22eac80d`，2026-11-27）**一起入库**，理由同上：pin 为什么停在这里、哪些官方变更我们不做，证据链必须留在仓内。原始 JSON、逐 tag 的 proto 原文、逐 PR 的 patch 仍在 `artifacts/upstream-eval-2026-11-30/`，该目录按根 `.gitignore` 不入库。

本批文档写作时的仓内 HEAD 是 `95615e2`（0.0.59），**那时 pin 还是 v0.81.4**，所以文中的「当前 / 本仓」指那一版；抬 pin 之后的部分跟进（例如 management 解码上限 4 MiB → 16 MiB）是在本分支另行落地的，读时以现码为准。本轮落地的提交见本分支 `2fbf66c` 起的提交链（至 HEAD `5809f7a`）：pin 抬到 `v0.84.0` 是 `2fbf66c`，其后是管理解码上限、P1–P6 修复、peer-auth L1–L4、证书姿态 S1–S4、exit 接线与 HA 选路①②③。

### 文件

| 文件 | 性质 | 用途 |
| --- | --- | --- |
| [upstream-summary.md](2026-11-30-v0.84.0/upstream-summary.md) | 原始数据 | 区间事实底账：8 个 tag 的 commit/分支拓扑、169 个提交 vs 152 条 release note、go.mod 与 proto 变化；只陈述「上游改了什么」，不做跟进判断 |
| [our-client-inventory.md](2026-11-30-v0.84.0/our-client-inventory.md) | 盘点 | 本仓 Rust core 的上游接触面：13 个 management rpc 只调 6 个、`SyncResponse` 只读 4 个顶层字段、components envelope 显式报错 |
| [analysis-protocol.md](2026-11-30-v0.84.0/analysis-protocol.md) | 分析（协议） | 协议/管理面 wire 层逐条核对（wire 不兼容、服务端停发、服务端开始要求），并给出 peer-auth 与 signal 注册探针两条决策（D1/D2） |
| [analysis-signal-relay.md](2026-11-30-v0.84.0/analysis-signal-relay.md) | 分析（signal/relay） | Signal 注册期探针（#8380）、peer-auth 的 signal metadata 与 relay 协议 v2，含互通判定与实现代价 |
| [analysis-dataplane.md](2026-11-30-v0.84.0/analysis-dataplane.md) | 分析（数据面） | Peer 连接 / ICE / STUN / TURN / WG 设备 / iface：网络切换、HA 选路、ICE 超时、拆除回调；并核对 ice 与 wireguard-go 两个 fork 的 pin 变化 |
| [analysis-dns-routes.md](2026-11-30-v0.84.0/analysis-dns-routes.md) | 分析（路由/DNS） | NetworkMap 已读字段是否被破坏性改动、新字段能否忽略；DNS 组内尾延迟与 `ReconcileAllowedIPs` 两条候选的否证 |
| [analysis-auth.md](2026-11-30-v0.84.0/analysis-auth.md) | 分析（认证） | peer-auth（条件必跟进）、JWT/会话、证书姿态；给出分类计数：必跟进 1（仅条件性）、建议 1、可选 2、不适用 23、待核 8 |
| [analysis-leftovers.md](2026-11-30-v0.84.0/analysis-leftovers.md) | 分析（遗留复查） | 上一轮 31 个核查单元在 v0.84.0 下的复查：只剩证书姿态 1 条仍是缺口，另在清单外发现 4 个新接触面 |
| [review-astra.md](2026-11-30-v0.84.0/review-astra.md) | 盲审（第一席） | 逐条裁决 + 实施顺序，实跑 `--test sync_stream`；明确「单独抬 pin 可先落」 |
| [review-glm.md](2026-11-30-v0.84.0/review-glm.md) | 盲审（第二席） | 亲读两侧代码复核 12 条 + C1/C2，纠正 relay 写缺口的机理（入队 `try_send` 不阻塞，缺口在 `reader_loop` 的 `write_owned`） |
| [review-dsf.md](2026-11-30-v0.84.0/review-dsf.md) | 盲审（第三席） | 结论摘要表 + S1–S12 解决方案（含工作量与优先级）+ pin 分两步落地的意见 + 待核清单 |
| [spec-peer-auth.md](2026-11-30-v0.84.0/spec-peer-auth.md) | 规格 | peer-auth 完整技术规格与本仓实现计划（Ed25519 身份 + Login 上报 + Signal metadata + Relay v2），以及「默认全关、不可半做」的论证 |
| [spec-exit-wiring.md](2026-11-30-v0.84.0/spec-exit-wiring.md) | 规格 | exit 路由接线（autoSkip / 互斥 / `skipAutoApply`）：现状要分层说，以及要改哪几处 |
| [spec-cert-posture.md](2026-11-30-v0.84.0/spec-cert-posture.md) | 规格 | 证书姿态在 HarmonyOS 上的 go/no-go 与实现计划：有条件可行，约 4–5 人日 |
| [spec-hw-uuid.md](2026-11-30-v0.84.0/spec-hw-uuid.md) | 规格 | `PeerSystemMeta.sysHardwareUUID` 的语义（Fleet/EDR 匹配）、本仓可行的来源与最小实现规格 |

### 两点使用提醒

1. **行号时效**。本批文档里的 `file:line` 取自写作时的两个检出：上游是 tag `v0.84.0` 的 blob（不是工作区），本仓是 HEAD `95615e2`。两者都会漂移——本仓抬 pin 及后续跟进提交已改动 `grpc.rs` / `network_map.rs` / `sync_stream.rs`，上游也已前进。
2. **`review-*` 是三席盲审，与 `analysis-*` 冲突处以 review 的裁决为准**。`analysis-*` 是分域执行层的分析，`review-*` 是三席各自独立回读两侧代码后的复核。三处最需要按这条规则读：
   - **「两条不变量已有测试」**：`analysis-protocol` 判「零断言」，`review-astra` 实读 `tests/sync_stream.rs` 的两处服务端解密/错误帧断言并实跑该目标后推翻——**已有真实 RPC 集成断言**，不必新开工作项，只需抬 pin 时复跑同一目标。
   - **「srflx 缓存不是缺口」**：切网时壳层必新开/protect/feed WG socket 并重新 arm，旧 mux 连同它的 srflx 缓存一起隔离；**不构成缺陷**，最多加一条「新 mux 首次 lookup 无旧映射」的门禁断言。
   - **「route 文档口径准确」**：`docs/route-selection.md` 说的是**产品行为**（选择器已实现、产品未启用），不是实现缺失；**不需要改口径**，至多补一句说明。

   三席之间也有分歧（如 relay 写缺口的因果链、`mux` 是否成孤儿），一律按「以实读代码与实跑用例的裁决为准」处理，不按票数。

### 结论摘要

**本轮抬 pin 不需要任何代码跟进——无条件必跟进 0 条。** 默认配置的 v0.84.0 服务端不会让本仓变坏：legacy 图靠 `min(server, peer)` 版本门 + 空 capabilities 双重门，relay v1 逐字节兼容，登录错误码未变，`signalexchange.proto` / `flow.proto` 未变，`management.proto` 是纯增量。

**唯一「条件必跟进」是 peer-auth 的 flag day。** 上游 #8493 的 peer-auth 默认全关（新装也不开），一旦运维按官方升级文档打开 `--peer-auth-required`（signal 与 relay **各有一个开关**），本仓会同时失去 signal 与 relay。它**不可半做**：只上报 `authPubKey` 会让 management 停发 legacy relay token，而 relay 侧还需要协议 v2，因此必须「Ed25519 身份 + Login 上报 + Signal metadata + Relay v2」一并交付；只抬 pin 只换来可追溯的协议副本，**不等于支持 peer-auth**。

**三个结构同构缺陷**（本仓与上游修复前同构，按 analysis 口径属建议跟进，级别三席有分歧）：signal 注册等待期不发探针（#8380，特定扣头代理下注册卡死）；relay 写路径无超时（#8675，真正的缺口是 `reader_loop` 的 `write_owned`，不是入队阻塞，后果是自愈变慢 + 任务/socket 泄漏）；Sync 路径把 `PermissionDenied` 归成永久 auth 而非 needs-login（过期用户因此看到「Setup Key 无效」且没有登录入口）。

**行为差距**（不是缺陷）：HA 选路没有延迟维度、DNS 组内没有总预算、foreign relay 命中终态对象不判 Dead、`mux` 原地换代（「已注册会话成孤儿」的结论已被复核推翻）、management 解码上限 4 MiB vs 上游 16 MiB（本分支已另行修到 16 MiB），以及证书姿态 / exit 接线 / `sysHardwareUUID` 三项「不做也不破」的可选能力。逐条的实现顺序、验收与回退见 `review-dsf` 的 §7。
