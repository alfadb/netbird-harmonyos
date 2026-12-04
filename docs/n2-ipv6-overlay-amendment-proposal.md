OPTIONAL / DRAFT v3.1 —— 仅在用户批准 IPv6 与 N2 同轮取证时适用；默认分测、N2 维持 v4.3（用户 2026-12-03 已决定分测）

# N2 冻结口径 × IPv6 Overlay 修订提案（供人审阅）

## 0. 适用前提（T0 Q5：默认不适用）

- **默认状态：本文件不生效。** 产品双栈与 N2 **分测**；N2 证据窗口 **维持 v4.3 判据与冻结配置**（设计稿 §6、§7 D9）。默认状态下本文件不改变任何规则文本、不授权任何窗口启用 v6、也不得被引用为依据。
- **只有**用户另行批准「IPv6 与 N2 同轮取证」时，本文件的条款才适用；此时仍须先完成 §6 的离线同步与独立审查，并在预注册里绑定**有效设备代际**与**可核的流量归属证据**。
- 状态：**OPTIONAL / DRAFT v3.1**，未批准、未冻结、非 AUTH、非门结论。首行即唯一状态声明（沿用 `docs/n2-tun-ipv6-decode-amendment-proposal.md:3` 的先例：被批准的提案快照不被改写一个字节）。
- 对象（仅在获批同轮时才成为修订对象）：
  1. 冻结件 `docs/n2-device-evidence-preregistration-draft-v2-20260928.md`（自述 **v4.3**）`:39`（本机 TUN 判据）、`:44`/`:127`/`:158`（负证据与停测口径）。当前 sha256 `1787075596ec5b328afe04cf4c60e0d4595ad1c9613c03b83c55421f6eb4ec94`、104048 B。
  2. 格式基线 `docs/n2-log-formats-20260928.md` §3。当前 sha256 `5b94f117f08294a9478e0bd404513a86343f5cb5c2a27286d8ef8ddcbfed2af8`、52684 B（已含 R1/R2 追加字段与实现偏差登记）。
  3. 治理 `docs/native-nx-governance.md` `:221-230`（v4.3 登记节，`R5` 口径注记在 `:226`）。
  4. 残余范围常量 `client/core/src/n2h.rs:77-86`（`RESIDUAL_SCOPE`，第 **85** 行为 IPv6 句）。
- 上游依据（本提案**依赖**的设计决策，不在本文件裁决）：[`ipv6-overlay-design.md`](ipv6-overlay-design.md)（**DRAFT v3**）及其三份盘点、[`ipv6-t0-review-20261203.md`](ipv6-t0-review-20261203.md)、[`ipv6-t0-review-v2-20261203.md`](ipv6-t0-review-v2-20261203.md)。
- 基线（只读核对，2026-12-03 现算）：仓库 HEAD `35e058f`（v0.0.61）；官方参照 v0.84.0 提交 `22eac80ddcb056b2c4738309240bda2711bafd98`。
- 写者边界：本轮只改本文件与设计稿（v2）；**未修改**任何既有冻结件、格式基线、治理文档、kit 判定器/执行器；未提交、未构建、未跑设备命令/抓包。

---

## 1. 冲突陈述（本提案要解决的问题是什么）

### 1.1 代码事实：v6 帧先过 tee，再被转发

`WgDevice::service_tun`（`client/core/src/wg_device.rs:2925`）的 from-OS 读循环顺序是固定的：

```text
read_frame                     wg_device.rs:2939
  └ n2_dest_tee.consume_control  :2942
  └ feed_tun_tee(FromOs)         :2946   ← tee 在这里已经看到该帧并计数
  └ dns.try_ingest               :2947
     └ else send_from_tun        :2950   ← v6 overlay 的转发发生在这一行之后
```

**结论（本提案的结构基础）**：v6 overlay 的转发发生在 tee **已经计数之后**。因此"开始转发 v6"**不会**让任何 v6 帧从 tee 的视野里消失，`frames`、`decode_fail`、`fail_v6`、`ipv6_out_of_scope`、`ipv6_other` 的**计数结构完全不变**。变的只有"这些数字该怎么判"。

### 1.2 三处口径冲突（现状文本 → 与 overlay 的冲突）

| # | 现状文本（逐字 / 定位） | overlay 启用后为何冲突 |
|---|---|---|
| 1 | `short_frame_drops` = 「出向帧不可解析为 IPv4（过短 / 非 IPv4）」总数（`wg_device.rs:398-399`，自增 `:2659`）；`wg_e2e.rs:653-657` 把 20 B v6 帧与 10 B 短帧同等计短帧 | overlay 启用后 v6 帧**不再**是"短帧"，会被转发或按 v6 规则丢弃 ⇒ 该计数器的语义自动变成"v4 解析失败"，但文档与夹具仍写"非 IPv4 全部" |
| 2 | `ipv6_other`：**非控制类** v6 被拒帧 ⇒ 该区间 `invalid/UNSAT` + 具名风险 `tun_ipv6_other_nonzero` + 按冻结件 `:127` **全轮停测**（`n2-log-formats:131`、`n2-tun-ipv6-decode-approval-record.md:17` R4） | overlay 启用后 tun 内会出现**目的为 ULA（不是 `fe80::/10`/`ff02::/16`）的合法生产 v6 帧** ⇒ 它们必然落 `ipv6_other` ⇒ 每个承载 v6 overlay 的窗口都被判 `UNSAT` 并触发全轮停测。这不是泄漏，是分类口径与生产事实不符 |
| 3 | 完整性条件 **(ii)**：**`decode_fail == ipv6_out_of_scope`**（`n2-log-formats:105`；`approval-record:15` R2） | overlay 启用后 `ipv6_other` 必然 > 0 ⇒ (ii) 必然不成立 ⇒ 同一后果（`UNSAT`）。若为绕过它把 v6 记进 `ipv6_out_of_scope`，则同时触犯 F1（`approval-record:19`）——**本提案绝不这么做** |

### 1.3 另外四处必须一并登记的既有偏差

- **残余范围句已变假**：`n2h.rs:85` 逐字为 `"IPv6: TUN 帧解析与端点枚举均为 IPv4-only"`。overlay 启用后"TUN 帧解析"部分不再为真（端点枚举仍为 v4-only）。`n2h_isolation.rs:157` 只断言该字段存在，不钉内容，可安全改写。
- **N2 目的 tee 无法表达 v6 目的**：冻结捕获目的表是 `[u8;4]`（`wg_device.rs:580` `targets: Vec<[u8;4]>`、`:800` `N2DestinationRow.dst`、`:805` `sources`、`:981` `dest_line`）。v6 转发后"v6 内层零命中"**没有**可核表达式 ⇒ 只能登记为残余，不得声称"无 v6 泄漏"。
- **`N2_TUN_GAP` 字形保留、但会真的出现缺口**：overlay 启用后每次壳层 `recreate` 都会替换 TUN（`tun-replaced`：gap 在 `wg_device.rs:4380` 发出，行格式说明在 `:1006`），旧 tee 结束、新 tee 开始，**区间之间是真实的观测缺口**。`N2_TUN_GAP` 的行格式**逐字不改**，但**验收计划必须明确**：这些缺口不是"没流量"，而是"没观测"；它们使跨 recreate 的连续性主张失效，不得用两端计数拼成一段。
- **`N2_TUN_FRAMES.production/leaks` 不是 overlay 全量流量**：该行仍按**冻结目的集合**记账（`seen/control/production/leaks`，`wg_device.rs:998`；`n2_control.rs:61` 的扫描以 `parse_ipv4_frame` 为基础）。overlay 的 v6 生产流量**不会**进 `production`，也不应被解释为"overlay 没有流量"或"overlay 零泄漏"。

---

## 2. 最小改动路线：不动 tee、不动 `parse_ipv4_frame`

### 2.1 路线

**v6 帧仍然进入 tee 的拒绝分支、仍然计入 `decode_fail`；本提案只改判据文字，不改一行 tee / 解析器代码。**

- `n2h::parse_ipv4_frame`（`n2h.rs:683-694`）的拒绝条件（`len < 20`、`frame[0] >> 4 != 4`、`ihl < 20`、`len < ihl`）**零改动**，其单测（`n2h.rs:2144-2149`、`:2367`）零改动。
- `N2DestinationTee::on_tun_frame`（`wg_device.rs:1173-1216`）的计数顺序（`tee_frames += 1` → 拒绝即 `decode_fail += 1` 并 `return`）零改动；v6 分类（`n2h::parse_ipv6_frame:884` / `is_control_class:867`，在拒绝分支内调用，`wg_device.rs:707`）零改动。
- 不变式 `frames = decode_fail + dropped + Σ N2_TUN_DEST.frames`（`n2-log-formats:100`）**逐字保留**，且仍然**非平凡**。

### 2.2 对「0 == 0 恒等式」担忧的回应（T0 Q5 修订版）

盘点提出的担忧是：一旦 v6 帧不再被 tee 记为解码失败，判据 (ii) `decode_fail == ipv6_out_of_scope` 会退化为 `0 == 0`——"区间完整"自动成立而无需任何证据。

**（一）保留的论点（成立，T0 确认）**：对**同一批交给 tee 的帧**，现有顺序是"先计数、后转发"，`decode_fail` **不会因 `send_from_tun` 分支而减少**：

1. **时序**：转发在 `send_from_tun`（`wg_device.rs:2950`）发生，`feed_tun_tee(FromOs)` 在 `:2946` 已跑完 ⇒ 转发不减少 `frames`/`decode_fail`。
2. **判据**：tee 是否记 `decode_fail` 只取决于 `parse_ipv4_frame` 是否返回 `None`（`wg_device.rs:1181`）；版本 6 恒返回 `None`，且 H2 禁止改它。
3. **禁止项**：真正会让判据退化成恒等式的是**把 v6 记成"解码成功"**（让 v6 走 `dropped` 分支，`wg_device.rs:1192`）——本提案明确禁止。

**（二）必须补上的三点（原稿说得过头，这里收回）**：

1. **"恒 > 0"不成立**：不同设备、不同窗口的流量样本可变；**没有 v6 帧的窗口可以合法出现 `0 == 0`**。这与"恒等式退化"是两件不同的事：前者是"该窗口确实没有 v6 帧"，后者是"判据自动成立而无需证据"。本路线只主张"转发不让 `decode_fail` 变少"，**不主张**"启用后必有 v6 帧"。
2. **`0 == 0` 不得当证据**：`0 == 0` 只说明"该窗口没有触发任何拒绝"，**不说明**"v6 被覆盖"或"v6 无泄漏"；任何"v6 干净"的表述都超出本修订（见 §3(b1) 的边界与 §3(d) 的残余）。
3. **`ipv6_other` 不等于 overlay 流量**：它同时包含**短帧（`< 40 B`）、非 overlay 目的、异常链头**等；tee 侧的见证只记**首帧**（`first_v6_other_dst`），**单看首帧不能证明整段 `ipv6_other` 的来源**。这就是 (b1) 只能把 `ipv6_other` 登记为"预期生产流量"、而**不能**声称"已验证无害"的原因。

**（三）不予放宽的既有保护（逐条保留，T0 Q5 要求写明）**：

| 保护 | 位置 | 本提案的处理 |
|---|---|---|
| bucket 总账 `decode_fail == fail_v4 + fail_v6 + fail_other` | `wg_device.rs:615-617`、`record:623-628` | **保留**；(ii-b) 只是把 `decode_fail` 与 `fail_v6` 对齐，不改该总账 |
| 坏字段闭锁（字段缺失/解析失败即回原判据） | `n2-log-formats:107` | **保留**；新增分支同样 fail-closed |
| 首帧见证 `first_fail_*` / `first_v6_*` / `first_v6_other_*` | `wg_device.rs:592-601`、`n2-log-formats:111-137` | **保留**；不新增字段、不改语义 |
| 已知外层命中**优先判 `fail`** | `approval-record:17`（R4）、冻结件 `:127` | **保留且优先**：(b1) 的"预期流量"**不得**覆盖任何已知外层命中 |
| R3 的 `:39` 例外（控制类 v6 不单独使区间不完整） | `approval-record:16`、冻结件 `:39` | **对象不变**：链路本地控制帧仍不转发，例外仍只覆盖它们 |
| R5 对 `:44` 与 `:158` 的解释（负扫描仍是 IPv4-only） | `approval-record:18`、`native-nx-governance.md:226` | **仍为真**，只加注（§3(g)） |
| `:127` 全轮停测的**优先级** | 冻结件 `:127` | **最高**：任何 `ipv6_other` 若可归属已知外层目的，或出现未登记形态，先按 `:127` 停测，再讨论分类 |

**因此**：本路线下 `decode_fail` 保持"`parse_ipv4_frame` 拒绝的全部帧"这一冻结语义，(ii) 的**文字**必须重述（原假设"被拒帧只有控制类 v6"，详见 §3(b2)），且**逐行计数只证明对账**，`ipv6_other` 单项**只证明"观察到冻结分类器的非控制类 IPv6"**——不证明来源、不证明无害。

---

## 3. 【需批准】精确拟改条款

> 每条按「现状原句（`file:line`）→ 修订后文字 → 生效条件」写。**生效条件四类**：
>
> - **第一层（全局，N2 判读文字）**：仅当用户**批准同轮取证**、且 §6.1 的离线同步与独立审查已完成并按 Q-d 重新 pin 之后，本节的 **N2 判读文字**才生效；默认（分测）状态下这些文字不生效、也不得被引用。
> - **第二层（overlay 门）**：**(b1)(b2)** 除该 campaign 声明 `v6_overlay_enabled=true` 外，还必须**逐窗口**满足 **P1（有效代际登记）∧ P2（可核归属）**（见 §3(b1)），否则一律回现行文本；**(c)(d)(g)** 是文档/常量/登记类，不依赖窗口。
> - **第三层（订正类）**：**(e)(f)** 是行号订正与 OB-08 触发登记，不受第二层约束，但仍受第一层约束；若要提前做，走独立小任务，不借本提案生效。
> - **产品侧（不属本提案批准范围）**：**(a) 的计数语义**由设计稿 **S1 实作并离线验收**、**S4 起在生效代上运行**；其批准范围来自**产品设计（用户 2026-12-03 批准的 D1–D9 与阶段范围）**，**与 N2 同轮批准无关**。本文件 (a) 里"在带 v6 的 N2 窗口如何判读 `short_frame_drops`"的那几句，才是受第一层约束的 N2 文字。

### (a) `short_frame_drops` 语义

- 现状（`docs/n2-log-formats-20260928.md` 未单列该字段；语义出自实现）：`wg_device.rs:398-399` 逐字 `/// Frames dropped because they could not be parsed as IPv4 (too short / not IPv4).`；自增 `:2659`。
- 拟改（追加一段，不改既有行）：**`short_frame_drops` 只统计「v4 解析失败」，即非 v4 版本半字节或 v4 头不完整。v6 overlay 启用且该窗口属于有效代时，被数据面转发的 ≥40B v6 帧、以及被 `ipv6_link_local_drops`/`no_route_drops` 分账的 ≥40B v6 帧，不再计入本计数器。`v6_overlay_enabled=false` 时 v6 帧仍全部计入本计数器，口径与今日逐字相同。**
- **短 v6 仍是短帧（T0 v2 Q8）**：`< 40 B` 的版本 6 帧**即使在有效代也仍计 `short_frame_drops`**——长度不足就无法解析目的，谈不上转发；不得把它"挪进" `ipv6_link_local_drops` 或任何 v6 专账。
- **实施与批准时间线（T0 v3 校正）**：本条是**产品计数语义变更**——由设计稿 **S1 实作并离线测试/验收**，**S4 起在生效代上运行**（不是 S4 才实作）；其批准范围来自**产品设计**（用户 2026-12-03），**与 N2 同轮批准无关**。只有本文件里"在带 v6 的 N2 窗口如何判读"的文字，才受 N2 同轮批准的独立范围约束。
- **"无 v6 帧"的正确表述**：默认分测的 N2 窗口是**没有产品 overlay 流量**（不是"没有 v6 帧"）——**原有控制类 v6（`fe80::/10`、`ff02::/16` 等内核帧）仍可能被观察到**，按**现行判据**处理（控制类进 `ipv6_out_of_scope`，其余按 R4），计数与今日逐字相同 ⇒ 产品侧改这一计数**不改变 v4.3 判读**。
- 关联测试：`client/core/tests/wg_e2e.rs:613`（断言 `:653-657`）须改为"20B v6 仍计短帧；≥40B v6 帧进分账"。

### (b1) `ipv6_other` 在 overlay 启用时的判级（**改为可执行前置条件，不凭 campaign 布尔**）

- 现状（`n2-log-formats:131` 逐字）：`ipv6_other`：版本 6 但**不满足**上述控制类定义的被拒帧数（…）；恒有 **`fail_v6 == ipv6_out_of_scope + ipv6_other`**。判级见 `approval-record:17`（R4）：`ipv6_other > 0` ⇒ 该区间 `invalid/UNSAT` + 具名风险 `tun_ipv6_other_nonzero` + 按 `:127` 全轮停测。
- **适用条件（两条必须同时成立，且逐窗口核验）**：
  - **P1 有效代际登记**：该窗口绑定一个**具体的 v6 生效代**——代际号、接口地址/前缀、v6 网段，以及该代"平台已装成"的确认证据（`create` 回执 + 壳层实读回传，见设计稿 §3.7）；缺任一项 ⇒ 不适用。
  - **P2 可核归属**：窗口内**全部** `ipv6_other` 帧的目的必须**可逐帧核验**地落在 P1 登记的 overlay 目的域内。现有 tee 只记**首帧**（`first_v6_other_dst`），**单帧见证不足以满足 P2**；因此必须另有同窗口证据（外部抓包逐帧对账，或等价的逐帧目的记录）——**本提案不新增 tee 字段**，所以没有同窗口外部证据时 P2 不成立。
- 拟改（**P1 ∧ P2 成立时**才适用；否则逐字沿用 R4）：
  > 在 P1 ∧ P2 成立的窗口里，`ipv6_other` 判为**「有效代的生产 v6 流量」**：**不再单独**使该区间 `UNSAT`、**不**触发 `tun_ipv6_other_nonzero` 与全轮停测；同时该窗口被标记为 **`v6-overlay-observed`**，**不得**用于任何 v6 负扫描结论、**不得**用于支持「无 v6 泄漏」或「v6 已被覆盖」（残余见 (d)）。
- **不成立时的处置**：P1 或 P2 任一缺失/无法证明 ⇒ **R4 原文逐字生效**（该区间 `UNSAT` + 具名风险 + 按 `:127` 全轮停测），**不是**降级为 warning、也**不是**"先记着以后再判"。
- **实时停止条件（T0 v3）**：P2 的逐帧证据必须能在窗口内**实时**判读——一旦出现**非登记域**目的，**立即停测**并按 R4/`:127` 处置，不得等窗口结束再对账。若只能事后对账（无实时通道），则按"无法满足实时停止"处理：须在预注册里显式声明该残余，并由独立审查接受后才可实施；**已知外层命中优先**这一条在任何情况下都不放宽。
- 边界（必须逐条写明，防止过度解释）：
  1. "有效代的生产 v6 流量"**不是**"已验证无害"：它只表示"这些帧属于已登记代际的业务"。
  2. 该判级**不**对 `fail_v4` / `fail_other` / `dropped` / `N2_TUN_DEST` 产生任何影响；v4 判据逐字不变。
  3. 若该窗口同时出现 `fail_v4 > 0` 或 `fail_other > 0` ⇒ 仍按原判据 `UNSAT`（见 (b2)）。
  4. **不可机械核验的部分**：见 P2——它正是本节的**闸门**，不是"已知残余可忽略"。

### (b2) 完整性条件 (ii) 的重述（同样受 P1 ∧ P2 约束）

- 现状（`n2-log-formats:105` 逐字）：**`（ii）完整性条件`**：**`decode_fail == ipv6_out_of_scope`**（等价于 `fail_v4 + fail_other + ipv6_other == 0`）。
- 拟改（仅追加 overlay 分支）：
  > **(ii-a) 默认（无 P1 ∧ P2）：现行口径逐字不变** — `decode_fail == ipv6_out_of_scope`。
  > **(ii-b) 仅当 P1 ∧ P2 成立**：**`decode_fail == fail_v6`**（等价于 **`fail_v4 == 0` 且 `fail_other == 0`**），**且** 结构恒等式 `fail_v6 == ipv6_out_of_scope + ipv6_other` 必须成立（该式由 `n2-log-formats:131` 冻结，不是新条件）。
  > 说明：(ii-b) 保留 (ii-a) 的**实质**——"区间内不得存在无法解释的被拒帧"——只是把"无法解释"从"非控制类 v6"收窄为"非 v6"，并把"可解释的 v6"精确到 `fail_v6` 这一逐行可核的机械等式。任一等号不成立 ⇒ 该区间 `invalid/UNSAT`（fail-closed，与 (ii-a) 同后果）。
- 逐行对账 (i) `Σipv6_scope == Σipv6_next == fail_v6 == ipv6_out_of_scope + ipv6_other`（`n2-log-formats:103`）**一字不改**。

### (c) `n2h.rs` 第 85 行残余范围句

- 现状（`client/core/src/n2h.rs:85` 逐字）：`"IPv6: TUN 帧解析与端点枚举均为 IPv4-only",`
- 拟改（**只改这一条字符串**，同数组其余 8 条一字不动）：
  > `"IPv6: 端点枚举仍为 IPv4-only; TUN 帧只在 IPv6 overlay 启用时按帧转发并计数, 不做 v6 端点枚举/不做 v6 负扫描",`
- 影响面：`n2h.rs:1234-1256` 把它渲染进证据文档；`tests/n2h_isolation.rs:157` 只断言字段存在（不钉内容）⇒ 不需改测试；`n2-log-formats:107` 的「负扫描覆盖仍是 IPv4-only（`n2h.rs:85`）」引用仍成立（新句更明确）。
- **不改**：`RESIDUAL_SCOPE` 的语义角色（它仍是"覆盖外"的具名清单），不改 `parse_ipv4_frame`，不改 `TUN_SCAN_METHOD`（`n2h.rs:88-90`）。

### (d) N2 目的 tee 的目的地表无法表达 v6 ⇒ 登记残余

- 现状：`wg_device.rs:580`（`targets: Vec<[u8;4]>`）、`:800`（`N2DestinationRow.dst`）、`:805`（`sources`）、`:981`（`dest_line`）——捕获目的只能是 v4。
- 拟改（**只登记，不改代码**）：在该 campaign 的证据文档与残余范围声明中追加一条具名残余：
  > **`v6-destination-unrepresentable`**：N2 目的 tee 的冻结捕获目的地表以 `[u8;4]` 表达，**v6 捕获目的无法表达**。因此本 campaign **不声称**任何「v6 内层零命中」结论，`N2_TUN_DEST` 的 `frames=0` 只对 v4 目的成立；v6 帧的"零命中"**不在覆盖内**。
- 若评审要求把它写进代码常量：则在同一批准内追加 `RESIDUAL_SCOPE` 的第 10 条字符串（属 (c) 的同一处改动，不新增代码路径）。默认按"文档登记"执行，以把代码改动面压到最小。

### (e) `n2-log-formats-20260928.md` 行号漂移订正

- 现状（逐字）：`:90` 的 `wg_device.rs::N2DestinationTee::stats_line:525-530`；`on_tun_frame:621-658` 的引用实际在 **`:97`**（`:95` 与 `:96` 是 `frames`/`decode_fail` 的叙述，**不含**该行号——原稿写成 `:95` 是笔误，T0 Q5 已指出）。
- 实际：`stats_line` 定义在 **`wg_device.rs:910`**；`on_tun_frame` 为 **`wg_device.rs:1173-1216`**。
- 拟改：把 `:90` 与 **`:97`** 两处行号订正为实际值。**只订正行号，不改任何字段名、顺序、语义。**

### (f) OB-08 触发：声明 v6 的门须在判据预注册显式列 E4 IPv6 核验

- 现状：`docs/open-obligations-ledger.md:36`（OB-08，`open`）逐字：「任何后续门的冻结配置一旦声明 IPv6 地址或路由，该门同时承担 E4 IPv6 核验并须在判据预注册显式列出（缺列即审查 blocker）」；`:37`（OB-09）「首轮 IPv6 能力与失败边界探测」，N6 观察项。
- 拟改（登记动作，不改台账）：**OB-08 只由「实际冻结配置声明 IPv6 的那个门」触发**。**任何探针（含设计稿 S3 的独立非门上机诊断）都不是触发事件**——探针不冻结配置、不产生 verdict。S4 之后若某个门的**冻结配置真的声明了 v6 地址或路由**，该门才必须在判据预注册显式列 E4 IPv6 核验三件事：①overlay 地址落地（`ip -6 addr dev vpn-tun` 实读）；②v6 路由入表（`ip -6 route show table all` 实读）；③v6 默认路由接管与否（`ip -6 rule` + `ip -6 route show default`）。**缺任一项即审查 blocker**。
- **OB-09 不在本提案落盘**：它由 **N6** 按非门控观察项登记（`open-obligations-ledger.md:37`）；本提案不代 N6 声明其结论。
- 台账行**不改写**；关闭仍按使用纪律 4（`open-obligations-ledger.md:14`）：改状态 `closed` + 登记证据 ID 与日期。

### (g) R3 下限例外 与 R5 覆盖口径的核对

- **R3（`approval-record:16`；冻结件 `:39`）**：例外对象是"被 `ipv6_out_of_scope` 逐区间登记的控制类 IPv6 帧"。本路线下**例外对象不变**——链路本地/组播控制帧仍**不转发**（设计稿 §3.3：`fe80::/10`、`ff00::/8` 永不转发，只计数 `ipv6_link_local_drops`）。**只需加注一句**：R3 的"不单独使区间不完整"在 **P1 ∧ P2** 成立时与 (ii-b) 并用；被转发的 ULA v6 帧**不适用** R3（它们不是例外对象，而是 (b1) 的登记对象）。
- **R5（`approval-record:18`；`native-nx-governance.md:226`）**：`负扫描覆盖仍是 IPv4-only` —— 本路线下**仍为真**：本提案只让 v6 帧被转发，**不**扩负扫描（不改 `n2h::parse_ipv4_frame`、不改 `TUN_SCAN_METHOD`、不给 `N2_TUN_DEST` 加 v6 目的）。只需在治理 v4.3 节**只追加**一句注记：overlay 启用后该口径继续成立，且 (d) 的残余同时登记。
- **R1/R2/R4 的其余文字**逐字不变（(b1)(b2) 的追加是 R2(ii)/R4 的**条件分支**，不是替换）。

### 不改变的清单（逐条，便于 diff 核对）

- `n2h::parse_ipv4_frame` 的四个拒绝条件与其全部单测（`n2h.rs:683-694`、`:2144-2149`、`:2367`）；
- `N2DestinationTee::on_tun_frame` / `stats_line` / `Ipv6FailWitness` / `N2_TUN_DEST` / `N2_TUN_FRAMES` / `N2_TUN_GAP` 的**代码**与**字段拼写**（`n2-log-formats:83-88`；字段拼写以实现与 `client/core/tests/fixtures/n2-log-samples.txt` 为准）；
- 不变式 `frames = decode_fail + dropped + Σ N2_TUN_DEST.frames` 与逐行对账 (i)；
- 冻结件 `:44`（生产外层 TUN 零命中 fail 条件）、`:127`（全轮停测）、`:158`（阶段标签）的**文字**；
- §3 阈值（3 次独立事件、三证齐全、正控 3/3、`±2000 ms`）、§2 配置冻结、适用集 24 格 + Wb×A–D 4 个豁免格、oracle、`:15`/`:68` 的 v6 候选无预审捕获方案 ⇒ `UNSAT`；
- `fail_v4` / `fail_other` / `first_fail_*` 的语义。

---

## 4. 新增计数的登记（不进 TEE_STATS）

> **D9 已由用户 2026-12-03 决定为「分测」** ⇒ 本提案**默认不生效**；下表只登记"这些计数器不碰冻结行"这一约束，不构成对 N2 判读的任何启用。

| 计数器（实现名） | 定义位置 | 语义 | 与冻结口径的关系 |
|---|---|---|---|
| `ipv6_link_local_drops` | `client/core/src/wg_device.rs::WgDeviceStats`（`wg_device.rs:553`） | overlay 启用时被数据面拒绝转发的 v6 帧——**排除集合统一计这里**：`fe80::/10`、`ff00::/8`、`::`、`::1`、IPv4-mapped、`fec0::/10`（**实现中无独立的 `ipv6_scope_drops`**） | **不进入** `N2_TUN_TEE_STATS` 行；**不改变**任何冻结字段拼写；不进 `decode_fail`（tee 侧照旧按 `ipv6_out_of_scope`/`ipv6_other` 计数，两套账互不影响） |
| `v6_stale_generation_drops` | 入向 `OP_TUN_V6` 分支（`wg_device.rs:559`） | **退役代**的 v6 明文被拒绝写入 TUN 的帧数（"从未启用"不走这里） | 同上 |
| `v6_unroutable_drops` | `WgDeviceApplier::apply_peers` / `apply_managed_routes`（S0 边界过滤） | 到达 wg_device 边界、被过滤掉的 v6 条目数（**S0-only；S1 起恒 0，字段保留**） | 同上；配套 `N6_WG_DEVICE` 的 `v6-unroutable` 行 |
| `v6_no_route_last_dst` / `v6_no_route_count` | `send_v6_from_tun` 无路由分支（`wg_device.rs:3041`） | v6 无路由的**最近目的**与累计计数；**每代清零、仅 Active 可见**，供 §3.7.1 应用内自检回读 | 同上；经 `connectorV6NoRoute()` 暴露，**只在 Active 状态追加到 `connector_status().wg` 尾键** |

- 这些是**实现期计数器**（口径由设计稿 §3.3/§4 S0 登记）；**只进内部计数与 `N6_WG_DEVICE` 诊断日志**：零值不打新行，**任意值都不进任何 JSON**（含 `wg_stats`、`core` 快照、`network_config`）。**不属于本提案的批准对象**。
- 冻结字段拼写仍以 `n2-log-formats:83` 与 `client/core/tests/fixtures/n2-log-samples.txt` 为准；本提案不新增任何 TEE_STATS 尾字段。

---

## 5. 三句声明（与提案正文同等效力）

1. **本提案不是 AUTH**：不授权任何设备操作（无 hdc/ssh/抓包/重启/安装），不授权管理端/服务器改动，不授权实施。且**默认状态下本提案整体不实施**（分测）；同轮获批后才按 §7 的顺序动工。
2. **本提案不追认旧证据**：批准前已有/在跑的 `N2_TUN_TEE_STATS` 行（含 0048–0051 与任何 `is_evidence=false` 诊断记录）**一律不得**被追认为符合新条款的证据；不得测后补写/回填字段，不得把旧件的 `decode_fail` 事后重算或重分类。
3. **本提案不表示实现已验收**：即使获批，仍须由**未参与本修订设计与实现**、跨厂商 family 的独立 T0（干净上下文）逐条核对条款与代码/判定器的一一对应，并须在**批准并登记之后**的新窗口取得观测。

---

## 6. 批准范围建议与未批准项

### 6.1 建议批准（**仅离线**，且仅在用户批准同轮取证之后）

- 本文件 §3 的 **(a)(b1)(b2)(c)(d)(e)(f)(g)** 与 §4 的"新增计数不进冻结行"约束；
- **离线实施**：代码（`n2h.rs:85` 一条字符串）、文档（`n2-log-formats` 行号订正与 (b1)(b2) 追加段、治理 v4.3 节的**只追加**注记）、单测与夹具（`wg_e2e.rs:613` 语义改写 + 新增 v6 分账用例）；
- **登记**：新冻结版本（建议 v4.4）与独立 sidecar sha256，沿用 `native-nx-governance.md:226-237` 的只追加先例；
- **仓外 kit 同步（T0 Q5：文档只引用 kit，实物在仓外，必须单列）**：
  - `/home/worker/n2h-kit/n2-campaign/judge.py` —— R4 停测路径在 `:1894`、`:1955`、`:5188`、`:5574`（诊断汇总 / 正式汇总 / 判定器三处），必须与新条款同步；
  - `/home/worker/n2h-kit/n2-campaign/run_campaign.py` —— R4 共用解析与 `LeakStop` 抛出在 `:5999` 附近（`:6012` 为调用点）；
  - kit 自检（`selftest_judge.py` / `selftest_e2e.py`）与 **Q-d 重 pin**（`sha256(git show <commit>:<path>)`，不接受工作区哈希）。
- **自检必须覆盖（T0 v2 Q5）**：①**坏字段闭锁**（字段缺失/格式错 ⇒ 回原判据）；②**已知外层命中优先判 `fail`**；③**执行器与判定器同输入同判**（同一行输入在 `run_campaign.py` 与 `judge.py` 产出相同 problem 码与格结论）；④**关态回归**（无 v6 窗口按 v4.3 判读，结果与今日逐字节一致）。
- **执行纪律（逐字，T0 Q5）**：**预注册绑定有效设备代际与可核的流量归属证据，任何缺证、状态变化或对账错误均按失败闭锁处理。先同步预注册、日志基线、治理追加、kit 判定器与执行器，再独立审查并按 Q-d 重新 pin。**

### 6.2 未批准（明确排除，不得据此实施或引用）

- **任何上机 / 抓包 / AUTH 签发**（含设计稿 §3.7 平台探针的 `ip -6 …` 只读命令；须另行纳入 AUTH 并回读确认，同 `n2-tun-ipv6-decode-amendment-proposal.md:235-236`）；
- **阈值、配置冻结、适用集、oracle、`:15`/`:68` 的 v6 捕获方案**的任何改动；
- **v6 负扫描覆盖**（扩 `N2_TUN_DEST` 到 v6、改 `TUN_SCAN_METHOD`、改 `parse_ipv4_frame`）——若要做，是**另一个**更大的预注册修订；
- 把 (b1) 的"预期生产 v6 流量"当作"v6 无害/无泄漏"的证据；
- 任何"让 v6 帧不再出现/不再计入 `decode_fail`"的实现取向（含改 tee 分类、改 `feed_tun_tee` 调用时序、伪造干净区间——后者同时触犯 F1 与 `:127`）。

---

## 7. 生效绑定

- **默认：不绑定、不生效。** N2 证据窗口继续按 **v4.3** 判读，产品双栈独立取证（设计稿 §6、§7 D9）。本文件在默认状态下**不得**被引用为依据，也不得用于任何窗口的判读。
- **仅当用户批准同轮取证时**：本提案的全部修订与 [`ipv6-overlay-design.md`](ipv6-overlay-design.md) 的 **S4（能力位）**绑定。理由：S4 之前 `build_peer_system_meta`（`grpc.rs:946-959`）不宣告能力、管理端不下发 `address_v6`、也不合成 `-v6` 行 ⇒ 现行口径逐字适用，不需要例外。
- **S0–S3 期间冻结口径一字不改**（无论默认还是同轮）：这三阶段里 S0–S2 的验收是**离线**的（`cargo test` + selfcheck），**S3 的探针是独立非门上机诊断**（不是离线验收、也不是门证据，见设计稿 §3.7/§4 S3）；全程不得以"临时口径"跑 N2 证据窗口，探针轮与 N2 证据轮**不得同包同轮**（设计稿 §5 R7）。
- **同轮时的登记顺序**（照 `native-nx-governance.md:226-237`）：①用户批准同轮 → ②**离线同步**：预注册、日志基线、治理追加（只追加）、kit 判定器与执行器（含自检：坏字段闭锁、已知外层命中优先 `fail`、**执行器与判定器同输入同判**）→ ③**独立 T0 符合性审查**（未参与设计与实现、跨厂商 family、干净上下文）→ ④按 **Q-d 规则**重新 pin（`sha256(git show <commit>:<path>)`）→ ⑤S4 真机轮的**新窗口**观测。
- 本提案文件自身**不自称冻结**，状态行保持 `OPTIONAL / DRAFT v3`，一个字节不改。

## 8. 事项状态（D9 已决定 = 分测）

> 用户 2026-12-03 已全选推荐项，**D9 = 分测**；本文件**默认不生效**（首行 `OPTIONAL`）。以下只剩"若日后转向同轮"才需重新决定的事项。

1. **同轮取证（已决定：分测）**：本文件保持 OPTIONAL、不改任何规则。**若日后要同轮**，须另行取得用户批准，并先完成 §6.1 的离线同步、**P1/P2 证据方案**、独立审查与 Q-d 重 pin。理由：现行 kit 仍有 R4 停测路径（`judge.py:1894/:1955/:5188/:5574`、`run_campaign.py:5999`），`ipv6_other` 单看首帧无法区分来源（(b1) 的 P2 就是为此设的闸门）。
2. **P2 是否可达（同轮的前置问题）**：必须证明"能取得同窗口的逐帧目的证据"（外部抓包对账或等价记录）。**达不到 ⇒ P2 不成立 ⇒ 不得启用 (b1)/(b2)**，沿用 v4.3 停测；**不得**先放宽再补证。若要求 tee 自证，必须扩字段（本提案禁止），另立修订。
3. **(d) 的残余**：v6 目的无法进 `N2_TUN_DEST` ⇒ 不声称"v6 内层零命中"；且 **`N2_TUN_FRAMES.production/leaks` 不是 overlay 全量流量**（§1.3）。
4. **`N2_TUN_GAP` 的验收处置**：字形不改，但 overlay 的 recreate 会产生真实观测缺口（`tun-replaced`）——是否接受"跨 recreate 不得拼段"的写法（推荐接受），或要求另立 gap 语义修订。
5. **登记版本号与责任分工**：登记节用 v4.4 还是 v4.3.1；由谁落笔（代码/文档/单测）、谁做独立 T0 符合性审查、**谁同步仓外 kit**（`judge.py`/`run_campaign.py`/自检）并按 Q-d 重新 pin。
6. **与设计稿 §7 的关系（已决定，不重新裁决）**：用户已全选推荐项——D1 同 gate + IPv6 就绪条件、D2 UI 开关（默认关）、D3 探针用户上机、D4 S0 独立验收、D5 泄漏披露不加 blackhole、D6 ACL 另立项、D7 真实 Sync 夹具可选、D8 低 MTU 维持并回 IPv4、**D9 分测（本文件默认不生效）**。本提案只在"日后转向同轮"时被引用。
