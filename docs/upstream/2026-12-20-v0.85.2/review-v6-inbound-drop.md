# 独立评审（评审席 gpt-6.3-astra）：入向 IPv6 拒收（#8454 / 7707f8b）

> 评审席：gpt-6.3-astra，干净上下文盲审。
> 被审对象：分支 `feat/upstream-0.85-followup` 上后来提交为 `7707f8b` 的未提交差异（`client/core/src/wg_device.rs`、`docs/ipv6-overlay-design.md`）。
> 记录由主会话据评审席回报整理；本仓行号取提交 `7707f8b` 的文件内容。

## 裁决

有条件通过。合入前仅对新增默认态日志做采样并补连续包断言，修正 H3 和 Pending 测试注释两处现行矛盾；数据面门控本身正确。

## 1. 正确性（wg_device.rs:451–456, 3936–3966）

唯一改变的放行结果是 NeverEnabled + OP_TUN_V6；v4 短路，Active、首次 Pending 写通，Retired、ever_active=true 的 Pending 仍计 stale 且日志文本相同。UDP/载体均经 :3465,3503,3537–3551；tee 仅成功写后运行，其他 op 不写（:3961–3985）。按 op 而非地址判断，IPv4-mapped 的 IPv6 包不例外。:3649–3666 是本地 DNS 队列，不是 WG 入向。独立诊断例外：wg.rs:1263,1424–1425,1601–1604 的 run_fwd 会直写两族，napi.rs:213–215,1658–1669 可单独调用；生产 ArkTS 仅用 wg_fwd_open 开 socket（NetBirdVpnExtensionAbility.ets:2677,9275），未见调用 probe/run，不是正常 WgDevice 的绕行。

## 2. 是否误伤合法流量（connector.rs:1433–1444,4564–4583；grpc.rs:1007–1015；v6_lifecycle.rs:185–193）

默认关闭、不宣告能力、无 desired_v6；host_map 剔除 v6 地址/路由/allowed IP（connector.rs:4436–4445），壳快照另经 :4499–4509,7220,7255–7266；NetBirdVpnConfig.ets:1181–1201,1281–1286 不加 overlay 地址/接受标志。但不能推断对端一定没有指向本机的 /128：上游 management 按组保留/分配地址，allowed IP 由接收方能力及远端地址有效性决定，不再要求远端宣告能力，故本机关闭时仍可能收到包——这不是本机支持该业务的凭据。S4 自检：初建/重建先报接受再调自检，无代号或计划即返（NetBirdVpnExtensionAbility.ets:8988–8996,7024–7030,8430–8434）；现行 NetBirdV6SelfCheck.ets:8–35 看内核 MLD/DAD 与 NetManager，不依赖 WG 回包。未发现合法关态入向 ICMPv6/NDP、组播、自检或误配业务依赖。

## 3. 拒绝路径副作用

wg_device.rs:3936–3951 每包生成 peer 短名、格式化、emit；hilog.rs:38–40,56–82 无前置限流；持续来包会洪泛。仅新分支计数后、格式化前按 :4040–4045 的「前 3 次及每 100 次」采样，其余早返；stale 分支不要顺改。

## 4. 计数与可观测性

:575,645–655,2164 独立设备累计，两个原因互斥；:1932–1940,5794–5831 销毁新建归零；:6054–6086,4700–4718 逐字段投影，无新增键；napi.rs:2226–2227 仅转 connector_status_json。日志有原因，无计数值导出。

## 5. 测试充分性

cargo test --offline --locked wg_device 71 通过；新增用例核对了零写、真实 TUN 空、rx 不增、独立 +1、完整行；最高价值补测为连续包计数与采样。

## 6. 文档一致性

ipv6-overlay-design.md:61 的 H3「沿用今日全部行为」须排除入向 v6；wg_device.rs:8828–8829 把 fresh Pending 等同 never-enabled 须改；带日期的评审记录属历史不改。

## 7. 范围

两文件 diff 仅含门控、分账、日志辅助/测试捕获、测试和相应设计更新，无无关重构。

## 8. 与上游差异

上游在无 overlay 地址时于防火墙装默认拒绝规则、不做逐包计数/日志；HarmonyOS 侧在写 TUN 前拒绝并分账是合理的，但 fresh Pending 未确认仍写，不应宣称覆盖所有无地址窗口。

## 落实情况

三类条件（日志采样、两处陈述同步、`///` 改 `//` 消除 unused_doc_comments）与「连续包采样」测试已在 7707f8b 中落实，由主会话逐条核对。
