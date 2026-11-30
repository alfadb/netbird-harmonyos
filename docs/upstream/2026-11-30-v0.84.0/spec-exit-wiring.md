# exit 路由接线规格（autoSkip / 互斥 / skipAutoApply）→ 本仓实现计划

- 仓：`/home/worker/work/base/netbird-harmonyos` @ `95615e2`（只读调研，未改任何受版本控制文件；`artifacts/` 被 `.gitignore:56` 忽略）
- 上游锚：`artifacts/upstream-eval-2026-11-30/netbird` @ `v0.84.0`（另引 `refs/netbird` 同源副本）
- 性质：**规格与实现计划，不是改动**。文中「待核」= 本仓无证据，不得当作事实。

---

## 0. 结论摘要（先看这四行）

1. **当初「刻意不接线」没有留下产品决定记录**：`route_selector.rs` / `connector.rs` 的相关历史被压缩进单个交付提交 `1efc653`（0.0.12），提交信息只写验收与未覆盖项，**一个字没提 exit**。仓内唯一同期口径是 `docs/route-selection.md:40` 的「v1 没有 autoSkip、没有 exit 互斥」，即**范围声明**，不是决策理由。「VPN 重建代价」「未验证」是否参与过权衡：**待核**。
2. **现状行为要分层说，不能一句「全部生效」**：选择层与下发层确实是「两个 exit NetID 都启用」（两行都进有效列表、都进 WG 申请、都进 shell 快照）；但 WG 设备按**掩码前缀**分组，`0.0.0.0/0` 只能挂到一个 peer 的 `allowed_ips` —— 今天的事实单出口是「前缀分组 + live/metric/公钥」选出来的，**与 autoSkip、用户选择、NetID 互斥都无关**。真正的行为差是：`skip_auto_apply=true` 的 exit 今天照样被自动启用。
3. **接线本身不难（core 约 60–120 行 + 测试），难的是两个产品口径**：无偏好时是否接受「跳过 autoSkip、只留一个 exit」，以及管理端驱动的 exit 出现/消失是否允许在连接中自动重建 VPN。
4. **重建风暴基本由现机制免疫**：exit A→B 切换、HA owner 交换、autoSkip 换 exit 都**不改变前缀集合**（`{0.0.0.0/0}` dedup 后相同），因此**不需要**重建平台 VPN；只有 exit 出现/消失（0↔1）才触发一次受控重建，且已有 3 次 / 30 s 预算与冷却。

---

## 1. 为什么刻意不接线（Q1）

### 1.1 历史证据

```
$ git log --oneline -S'NOT invoked'          -- client/core/src/connector.rs
1efc653 feat: deliver HarmonyOS client 0.0.12 with live route selection
$ git log --oneline -S'reconcile_exit_nodes' -- client/core/src/
1efc653  (同上)
$ git log --oneline -S'autoSkip' | -S'exit 互斥'
1efc653  (同上)
$ git log --oneline -- client/core/src/route_selector.rs
1efc653  (唯一一条)
```

`1efc653`（2026-10-07，作者 alfadb）是「把已验证的 0.0.12 产品树作为一个提交交付」，提交信息只列 917 项原语测试 / 2461 项入口测试 / HAP 61/61 / 未覆盖「真机安装」——**没有 exit-node 相关叙述**。也就是说：本仓的 `-S` 检索只能定位到「这句话哪次进来的」，拿不到「为什么这么定」——**理由没有进仓库**。

### 1.2 仓内可确认的两条真实约束（写在代码/文档里的，不是推测）

| 约束 | 证据 | 说明 |
|---|---|---|
| v1 契约要求「无 `route_selection` 时行为与增量前**逐字节相同**」 | `client/core/src/connector.rs:951-953`（"so a config without `route_selection` behaves exactly as before this increment"）、`:945`（"changes neither `RECREATE_MAX` nor the default-route gate"） | reconcile 会**改写状态**（把别的 exit 标记为 deselected），直接打破「默认全开、零副作用」这条契约。这是唯一一处能解释「刻意不调」的技术理由 |
| v1 交付面被限定为「显式 IPv4 路由按 NetID 开关」 | `docs/route-selection.md:40`（"**不是**官方 Windows v0.80 的完整 exit-node 语义：没有 exit 自动跳过（autoSkip）、没有 exit 互斥、没有 DNS、没有 IPv6 支持"）、`:38`（v1 只实现显式 IPv4 路由，`0.0.0.0/0` 也按 NetID 开关） | 这是**范围声明**：exit 被当成「一条可开关的网络」，完整 exit 语义明确留给后续增量 |

### 1.3 反证：产品方向并没有否决 exit 能力

`docs/product-direction-decision-20261004.md:22` 在 0.0.12 之前（2026-10-04）已把「出口节点（exit node）」纳入产品范围（用户「同意」）。所以「不接线」不是「不做 exit」，而是**增量边界**：0.0.12 先交付「按 NetID 开关 + 即时生效 + 免重建」这条主线，autoSkip/互斥/IPv6/DNS 留给后续。

### 1.4 结论

- **可确认**：不接线的直接技术理由是「v1 只保留一个过滤点，且无偏好时必须与旧行为逐字节相同」；业务理由是「exit 语义按增量推进」。
- **不可确认（待核）**：是否有过「重建代价太高」「没有多 exit 账户可验证」的权衡记录。仓库内**没有**；`docs/route-selection.md` 只在 §四 记了「切换瞬间可能短暂中断、时长尚未测量」。要回答这一点只能问当时的主会话/用户，**不要从代码反推**。

---

## 2. `route_selector.rs` 已实现什么（Q2）

纯模块：无 IO、无锁、无持久化、不依赖 connector（`route_selector.rs:9-14`）。

### 2.1 API 清单与精确语义

| 锚 | 函数 | 语义 |
|---|---|---|
| `:191` | `is_exit_route` | 仅 IPv4 `0.0.0.0/0`（`config::Route::is_default`）；IPv6 `::/0` 无输入 |
| `:202` | `exit_net_ids` | 从路由表取 exit 的 NetID，排序去重（确定性来源） |
| `:475` / `:480` | `filter_selected` / `_refs` | **只**看 `deselected_routes` + `deselect_all`。不看 exit、不看 `skip_auto_apply`。这就是生产路径今天唯一调用的过滤 |
| `:494` / `:499` | `filter_selected_exit_nodes` / `_refs` | 在上者基础上加 exit 规则：显式用户选择 ⇒ 整组候选保留；无显式选择 ⇒ 该 exit 只保留 `skip_auto_apply == false` 的行。**注意：它本身不保证「至多一个 exit」**——它对每个非 deselected 的 exit NetID 都放行 |
| `:367` | `set_exclusive_exit_node(preferred, exit_net_ids)` | 一步完成：其它 exit 全部 deselect、`preferred` select；`None` = 全部关掉；`deselect_all` 时整体 no-op；**不动非 exit** |
| `:392` | `reconcile_exit_nodes(routes)` | 优先级：用户已选（字典序最小）> 管理端可自动应用（`skip_auto_apply==false`，字典序最小）> 无。`deselect_all` 时 no-op（用户的「全关」不许被管理端撤销）。`preferred` 为空时**不会**强行开一个 exit |
| `:466` | `select_all_reconciled(routes)` | 「全部启用」但收口到单 exit：清两个集合 + 清 flag 后再 reconcile。UI 的「全部启用」必须走这个，而不是裸 `select_all` |
| `:63-75` | 模块文档 | 把上游 `applyExitNodeFilter`、`SetExclusiveExitNode`、`updateRouteSelectorFromManagement` 的对应关系写成钉住的契约；`skip_auto_apply` 只在 exit 上被查询 |

**关键耦合（接线时必须一起调）**：`filter_selected_exit_nodes` 单独的语义是「所有没被 deselect 且非 autoSkip 的 exit 都留下」；「至多一个」是 `reconcile_exit_nodes` / `set_exclusive_exit_node` 通过**改写状态**（把落选 exit 写进 `deselected_routes`）实现的。只接 filter 等于没接。

### 2.2 单测覆盖

`route_selector.rs` 内 24 个 `#[test]`，其中 exit 相关 6 个 + 2 个相关：

| 行 | 测试 | 覆盖点 |
|---|---|---|
| `:1012` | `exit_reconcile_picks_single_lexicographically_first_eligible_exit` | 多 exit ⇒ 只留字典序最小；与 map 顺序无关（重排后 JSON 相同） |
| `:1033` | `explicit_exit_selection_is_exclusive_and_overrides_skip_auto_apply` | 显式选择覆盖 flag + 同请求关掉兄弟；跨 reload 与再次 reconcile 仍保持 |
| `:1062` | `select_all_reconciled_keeps_a_single_exit_node` | 「全部启用」不产生两个 exit |
| `:1078` | `disabled_exit_stays_off_while_subnet_keeps_default_selection` | `skip_auto_apply` **只**对 exit 生效，普通子网不受影响（不发明 bypass） |
| `:1104` | `deselect_all_keeps_exits_off_across_reconcile` | 全关不被管理端 auto-apply 撤销 |
| `:1117` | `set_exclusive_exit_node_ignores_deselect_all_and_leaves_non_exits_alone` | 全关优先；只动 exit |
| `:1164` | `base_managed_routes_are_not_mutated_by_selection_or_filtering` | 过滤不改输入 |
| `:1193` | `known_and_exit_net_id_helpers_are_sorted_and_deduplicated` | 确定性辅助 |

**缺口**：没有任何测试走 `connector` 的 `apply_update` / `route_selection_set_at` 生产路径（见 §5 步骤 1 的验收项）。

---

## 3. `skip_auto_apply` 的消费语义（Q3，上游 @v0.84.0）

### 3.1 同步顺序（`client/internal/routemanager/manager.go`）

```
UpdateRoutes(...)                                  :420-470
  ├─ m.updateRouteSelectorFromManagement(clientRoutes)   :445   ← 先改写选择状态
  ├─ filteredClientRoutes := FilterSelectedExitNodes(...) :447   ← 再按状态过滤
  ├─ m.updateSystemRoutes(filteredClientRoutes)          :449
  ├─ m.updateClientNetworks(updateSerial, filtered)      :455
  └─ m.notifier.OnNewRoutes(filteredClientRoutes)        :456
```

`updateRouteSelectorFromManagement`（`:724-748`）：

1. `mirrorV6ExitPairSelections`（`-v6` 伙伴跟随 v4；本仓无输入，parser 拒 IPv6）；
2. **`IsDeselectAll()` ⇒ 直接 return**（`:738-740`：auto-apply 会调 `SelectRoutes`，那会清掉 `deselect_all` 并重新打开用户关掉的一切）；
3. `collectExitNodeInfo`（`:780-800`）分类：`HasUserSelectionForRoute` ⇒ 按 `IsSelected` 分 userSelected / userDeselected；否则 `checkManagementSelection`（`:809-816`，**只要该 HA 组里有一行 `!route.SkipAutoApply`** 就把这个 NetID 记进 selectedByManagement）；
4. `pickPreferredExitNode`（`:819-836`）：userSelected 取 `minNetID` > selectedByManagement 取 `minNetID` > `""`（"we never force an arbitrary exit node on"）；
5. `enforceSingleExitNode`（`:838-846`）⇒ `SetExclusiveExitNode(preferred, allIDs)`（单锁内完成，防 deselect-all 交错）。

### 3.2 过滤（`client/internal/routeselector/routeselector.go`）

- `FilterSelectedExitNodes`（`:229-256`）：`deselectAll` ⇒ 空；对每个 HA 组，`isDeselectedLocked(netID)` ⇒ 丢弃；非 exit ⇒ 原样保留；exit ⇒ `applyExitNodeFilter`。
- `applyExitNodeFilter`（`:335-352`）：**有**用户选择（选中或取消都算）⇒ 只看 `isSelectedLocked`，**完全忽略** `SkipAutoApply`；**无**用户选择 ⇒ `out[id] = collectSelected(rt)`，即 `collectSelected`（`:357-365`）挑出 `!r.SkipAutoApply` 的候选行。

### 3.3 归纳（三条规则）

1. `skip_auto_apply` **只**作用于 exit 路由（v4 `0.0.0.0/0`），从不影响普通子网——本模块 `route_selector.rs:74-76` 明写「does not invent such a bypass」。
2. 它不决定「装不装进路由表」，而决定两件事：(a) 无用户选择时该 exit 的**候选行**是否进入过滤后集合；(b) 由 reconcile 决定该 NetID 是否成为**唯一幸存 exit**。
3. 用户显式选择**优先并覆盖**该 flag（选中则整组保留，取消则整组不保留）。

---

## 4. 现状行为确认（Q4）

分四层看，结论与线索给的「全部生效」不完全一致——**这是本节最重要的修正**。

| 层 | 证据 | 事实 |
|---|---|---|
| ① 选择层 | `connector.rs:2982`（`filter_selected(&map.routes)`）、`:2042`（live setter 同一 helper） | 只看 `deselected_routes`/`deselect_all`。**两个 exit NetID 都 selected**；`skip_auto_apply` 在全仓无消费者（唯一消费者 `route_selector.rs` 未被生产路径调用；`grep skip_auto_apply` 只命中 `network_map.rs:143,:315` 解码/构造与测试夹具） |
| ② 快照层 | `connector.rs:2982-2986`（有效 clone）、`:3022-3038`、`ShellNetworkConfig::from_map_gated`(`:5329-5368`) | 每个 exit 行各生成一条 `ShellRouteEntry{network:"0.0.0.0/0", is_default:true}` ⇒ `net_routes_all` / `net_config.routes` 里出现**重复**的 `0.0.0.0/0`；`route_count` 计 2 |
| ③ 平台配置层 | `NetBirdVpnConfig.ets:252-280`（`applyNetworkConfig`：每行 push 一条 `VpnRouteConfig`，**无去重**） | 交给平台的 routes 里有两条 `0.0.0.0/0`（`gateway` 都是本机 overlay 地址，`hasGateway` 恒 true）。平台是否接受/去重**待核**（无设备证据） |
| ④ WG 数据面（关键） | `wg_device.rs:1763-1800` 按**掩码前缀**分组（`:1776` `find(|e| e.net == net)`）；`rebuild_route_overlay` `:1859-1912` 每个前缀**只选一个** peer（live > metric > 公钥，`:1884-1896`）；pass 3 `:1906-1916` 只把该前缀挂到选中 peer 的 `allowed_ips` | 两条 `0.0.0.0/0` 合成**一个** `ManagedRouteEntry`，candidates = 两个 peer —— `0.0.0.0/0` 只有**一个** peer 拥有。`set_managed_routes` 的文档（`:1755-1762`）也明说 exit 走同一路径、由被选中的 exit peer 承载 |

### 4.1 因此

- **「多个 exit 同时启用时全部生效」在选择/下发面成立**：两行都在 `effective.routes`、都进 `wg.apply_managed_routes`（`:3096`）、都进 `host.apply`（`:3102`）与 shell 快照。可引 `connector.rs:2982` + `:3096` + `:3102` + `from_map_gated:5352-5368`。
- **但在真正决定「谁承载流量」的 WG 表里只有一条**：`wg_device.rs:1776` 的前缀分组 + `:1884-1896` 的单 peer 选择。今天的「事实单出口」由 HA 规则（live/metric/公钥）决定，**不是** exit 互斥、不是 `skip_auto_apply`、也不是用户选择。
- **与官方的真实差距是 `skip_auto_apply` 无效**：管理端标记「只上架、不自动应用」的 exit，本仓照样自动启用并下发；官方在无用户选择时不会自动启用它。互斥的差距是「口径」而非「多出口同时转发」——用户看到两个 exit 都开着、平台配置里有两条默认路由，这本身就是错的。
- 附带收益：接线后有效集合里**至多一条** `0.0.0.0/0`，③ 的重复默认路由条目问题一并消失。

---

## 5. HarmonyOS 约束与重建设计（Q5）

### 5.1 约束

- SDK API 26 的 `VpnConnection` 只有 `create(config)` / `destroy()`，没有就地改路由的接口 ⇒ 平台路由集合变化只能**销毁重建 VPN**（`docs/route-selection.md:32`；本仓不重启 NetBird 本身，management/WG/ICE 会话不变）。
- 现有受控重建（N8）：

| 环节 | 证据 |
|---|---|
| 重建判据 = **前缀集合**（去重排序），不是行列表 | `connector.rs:1426-1441` `recreate_needed_for`；`:2180-2195` 文档 |
| 自动信号：desired（gate 后）vs shell ACK 的 applied 不同 ⇒ `recreate.required` | `connector.rs:2198-2280`（`refresh_net_gate_at`） |
| 预算/冷却：`RECREATE_MAX=3` / `RECREATE_COOLDOWN_MS=30_000`，用尽后 `limit-reached` 终身不再 | `connector.rs:179-185`、`:2268-2280` |
| ACK 种类：`Initial` 不占预算；`Auto` 占；`User`（用户主动改选择 / 主动重建）不占 | `connector.rs:2324-2360`（`ack_applied_route_set_kind`） |
| shell 侧：`recreate_needed=false` ⇒ `no-os-change`（不 destroy/create/不 ACK）；`true` ⇒ 走同一条 `performControlledRecreate`，按 `user`/`auto` 上报 | `NetBirdVpnExtensionAbility.ets:7513-7580`；流程总述 `:951-961` |

### 5.2 接线后「何时触发重建」

设计要点：**选择集在 sync（`apply_update`）时算好，并只通过「前缀集合」影响重建**。

- 只要还有 ≥1 个 exit 生效，有效前缀集合恒为 `{0.0.0.0/0}` ⇒
  - exit A→B 切换、HA owner/metric 交换、`autoSkip` 把 A 换成 B：**前缀集合相同 ⇒ 不重建**，只重挂 WG overlay（`connector.rs:3096`，瞬时，无平台重建、无中断）；
  - 用户开关一个 exit 而另一个 exit 仍开：同样**不重建**；
  - 用户开关导致 exit 数量 0↔1 翻转：前缀集合变化 ⇒ **一次**受控重建（用户主动路径记 `User`，不占预算）。
- 管理端驱动的 0↔1 翻转（新增/删除 exit、改 `skip_auto_apply`）：走自动路径，受 3 次 / 30 s 约束，超出后 `limit-reached`（本次连接内不再重建，等下次连接自然应用）。
- **避免风暴的三条**：(a) 不新增第二个重建源，全部复用 N8 gate；(b) reconcile 是纯函数、状态写入幂等，同一 map serial 重复 apply 不产生新信号；(c) 判据是前缀集合（已 dedup/排序），行序/重复/HA 换主都不触发。

### 5.3 「autoSkip 导致的自动切换是否该触发重建」

- **exit↔exit 的自动切换不该、也不需要重建**（前缀集合不变，见上）——这是现机制的既有性质，接线不改变它。
- 需要拍板的是「exit **存在性**翻转（0↔1）由管理端在连接中引起时，是否允许立即消费自动预算重建」。两个选项：
  - **A（推荐，零新代码）**：沿用现状——立即重建，受 3 次 / 30 s 约束。理由：默认路由被撤掉/加上直接影响「黑洞」风险，延后会让状态与实网不一致；且 `recreate.required` 的 reason 已经是 `route-set-changed`，用户可见。
  - **B**：自动来源的 0↔1 翻转**不**触发重建，记 `reason=deferred-next-connect`，下次 `create()` 时自然应用。代价：新增语义、新增字段/测试，且期间「已生效路由集合」与实际不符，需要在 UI 如实标注。

---

## 6. E3 IPv6 exit 可行性（Q6，一句话）

**本轮不可行且不需要改选择模块**：`network_map.rs:300-306`（`ManagedRoute::from_proto`）用 `parse_masked_prefix_v4`（`:253-273`，显式拒绝含 `:` 的地址）把 IPv6 路由解析失败 ⇒ `Ok(None)` 直接跳过并只上报原始串，因此 `route_selector` 的 `-v6` 配对（上游 `SyncPairedSelection` / `mirrorV6ExitPairSelections`）**在本仓没有输入**；要做必须先在 E3 增量子项里补「IPv6 前缀解码 + Shell/VpnConfig 双栈 route family + 平台 `::/0` 默认路由证据」，与本次接线解耦。

---

## 7. 分步实现计划（Q7）

工作量按「熟悉本仓的 1 人」估，不含等待真机/账户。

| # | 改动点 | 验收（可命令/diff 检查） | 风险 | 工作量 | 产品决定？ |
|---|---|---|---|---|---|
| 1 | **core 单一入口**：新增私有 helper `effective_routes(g, routes)` = `reconcile_exit_nodes(routes)` 后接 `filter_selected_exit_nodes(routes)`；两处调用点替换：`connector.rs:2982`（map apply）与 `:2042`（live setter，作用于 `advertised_routes`）。`advertised_routes` 快照仍在**未过滤**原始 map 上取（`:2983` 顺序不变） | 新增 `route_selector` 之外的 connector 单测：①两 exit + 一个 `skip_auto_apply` ⇒ 只剩 auto-applicable 或用户选的那个；②`deselect_all` ⇒ 全空且 reconcile 不改状态；③无 exit 的账户行为与今日完全一致（`cargo test -p netbird-core` 全绿，917 基线不减） | 默认全开语义被改写（决策 1）；live setter 若漏改会产生「切换后 autoSkip 的 exit 复活」的分裂语义 | 0.5 d | ✅ 决策 1 |
| 2 | **状态可见性/契约**：`routes_document`（`connector.rs:1988-1992`）里的 `selection` 必须反映 reconcile 后的状态；定义 `RouteSelectionOutcome.changed`（`:1396-1399`）在「只有 reconcile 改了状态」时是否算 changed（建议：`changed` 只看用户文档，reconcile 记为 `reconciled:true` 新字段或复用 catalog 对比） | catalog JSON 快照测试；`NetBirdConnector.ets` 解析测试同步；重复 apply 同一 map ⇒ `changed=false` 且不产生新重建信号 | shell 若按 `changed` 落盘，语义改动会影响 `netbird-route-selection.json` 写入时机 | 0.5 d | 决策 4 |
| 3 | **shell/UI**：①「全部启用」改调 `select_all_reconciled`（今天若走裸 `select_all`，会出现「两 exit 都开 → 下一次 map 才收口」的窗口）；②出口分区文案区分「自动应用 / 用户已选 / 被管理端标记不自动应用」；③按决策 4 决定是否把 reconcile 结果落盘 | `client/entry` 入口测试（2461 基线）扩展；`NetBirdRoutePreferences` 解析/写回单测 | UI 状态与 core 状态短暂不一致；文案涉及产品口径 | 0.5–1 d | 决策 1、4 |
| 4 | **重建策略**（仅在决策 2 选 B 时）：在 `refresh_net_gate_at`（`:2198-2280`）为「自动来源的 exit 存在性翻转」加 defer 分支与新 reason；不消耗 `RouteAckKind::Auto` 预算 | 单测：自动翻转 ⇒ `required=false` + 新 reason；用户翻转 ⇒ 仍 `User` 且立即生效；预算计数不变 | 触碰 N8 冻结面（`RECREATE_MAX` 语义、`connector_status` 字段），需要 T0 级审查 | 0.5 d + 审查 | ✅ 决策 2 |
| 5 | **文档**：`docs/route-selection.md:40` 口径改为「v1 只接线 `filter_selected`；autoSkip/互斥已在 `route_selector.rs` 实现但未接线（`connector.rs:947-949`、`:2975-2978`）」→ 接线后改为「已接线 + 语义说明」；§三 补一句重建判据是前缀集合 | diff 审阅；与 `analysis-dns-routes.md` §2.2 缺口 7 的整改建议对齐 | 无 | 0.25 d | — |
| 6 | **真机验证**（需多 exit 账户 + 设备）：两个 exit 的账户、含 `skip_auto_apply=true` 的账户 | 证据：`net_routes_all`/`route_count` 只有一条 `0.0.0.0/0`；`N6_WG_DEVICE|route-peer` 指向唯一 exit peer；平台 VpnConfig 只有一条默认路由；A→B 切换**无**重建（日志无 `VPN_ROUTE_APPLY_BEGIN`/recreate），0↔1 翻转**有**一次受控重建；切换中断时长实测记录 | 多 exit 账户是外部前置（`analysis-dns-routes.md` §7 提到 0.84.0 服务端 `skip_auto_apply` **疑似恒 false**，若属实则 autoSkip 分支在真机上造不出来，只能靠单测） | 0.5 d（不含等账户/设备） | — |

合计：**core 1.0 d + shell 0.5–1 d + 文档 0.25 d**，决策 2 选 A 时合计 ≈ **1.75–2.25 d**；含真机轮 ≈ **2.5–3 d**。

### 需要用户拍板的点

1. **是否接受行为改写（必须拍板）**：接线后「无任何偏好」时不再是「所有 exit 全开」，而是——有用户选择取用户选择；否则只自动启用**一个** `skip_auto_apply=false` 的 exit（多者取 NetID 字典序最小，`route_selector.rs:392-415`）；全部 exit 都 `skip_auto_apply=true` 时**一个都不开**（用户要自己开）。这是与官方对齐的语义，但会改变现有用户可见行为。
2. **管理端驱动的 exit 存在性翻转**是否允许在连接中自动重建 VPN：A 沿用现状（受 3/30 s，推荐）／B 延后到下次连接（需新语义）。
3. **用户逐个关掉所有 exit（未触发 `deselect_all`）**是否保持全关：上游语义是「保持全关」，本模块已实现（`route_selector.rs:392-415` 的 `has_user_selection` 分支）；确认即可。
4. **reconcile 结果是否落盘**（`netbird-route-selection.json`）：落盘则 UI 一致性好、但多一次写；不落盘则每次启动靠首次 map 收敛（reconcile 是纯函数，结果确定），中间可能短暂显示两个 exit。

---

## 8. 待核清单（不要当事实用）

1. 「重建代价 / 未验证」是否参与过「不接线」的权衡——**仓库无记录**，`-S` 只能追到压缩提交 `1efc653`。
2. 平台（API 26）对**两条重复 `0.0.0.0/0`** VpnRouteConfig 的行为（接受？去重？拒绝整份配置？）——无设备证据；接线后会自然消失，但仍值得记一条。
3. v0.84.0 服务端 `skip_auto_apply` 是否真有生产者（`analysis-dns-routes.md` §7 第 2 条：`TwinNetworkResource` 未填 ⇒ 疑似恒 false）。若恒 false，「autoSkip 造不出来」只影响真机验证方案，不改变「要接线」的结论。
4. `docs/route-selection.md:40` 的过期口径由步骤 5 修；本文件不代改。

## 9. 证据索引

- 本仓：`client/core/src/connector.rs`（`:179-185`、`:908-953`、`:1396-1441`、`:2031-2095`、`:2198-2280`、`:2324-2360`、`:2966-2990`、`:3022-3038`、`:3096-3110`、`:5329-5368`）；`client/core/src/route_selector.rs`（`:9-80`、`:191`、`:202`、`:367-415`、`:466-520`、`:1012-1140`）；`client/core/src/network_map.rs`（`:143`、`:253-273`、`:300-306`、`:315`）；`client/core/src/wg_device.rs`（`:1763-1800`、`:1859-1916`）；`client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:248-300`；`NetBirdVpnExtensionAbility.ets:951-961`、`:7513-7580`；`client/entry/src/main/ets/routes/NetBirdRouteStore.ets:34,180,197`。
- 文档：`docs/route-selection.md:32,38,40`；`docs/product-direction-decision-20261004.md:22`；`docs/route-audit.md:14,22`（`skip_auto_apply=false` 的实测 map 行）。
- 上游 @v0.84.0：`client/internal/routemanager/manager.go:420-470,724-846`；`client/internal/routeselector/routeselector.go:229-256,335-365`；`client/internal/routemanager/selection.go:22-32`。
- 同类分析：`analysis-dns-routes.md` §2.2（E1/E2/E7、R9）、§7 第 2 条；`review-glm.md:99-100,133,197,227`；`review-dsf.md:140-142,310`。
