# NetBird v0.81.4 → v0.84.0 独立复核 · astra

本仓 HEAD `95615e2`。上游行号取独立克隆的 tag blob，下文未单注 tag 的上游行号均为 `v0.84.0`。本仓 Rust 文件默认在 `client/core/src/`，测试在 `client/core/tests/`，ArkTS 在 `client/entry/src/main/ets/`。本次实际运行 `cargo test --offline --locked --manifest-path client/core/Cargo.toml --test sync_stream`，12 passed、0 failed。其他验收是拟议用例。未做设备、真实服务或代理联调。

## 逐条裁决与实施建议

1. ✅ **peer-auth 是有部署条件的互通要求。** `management/internals/shared/grpc/peer_auth.go:16–46` 验 Ed25519 公钥长度，`token_mgr.go:163–170` 同时要求配置签发器及 peer 公钥，能签发时只给新 token。有地址且未签发才尝试 legacy token。`signal/cmd/run.go:397`、`relay/cmd/root.go:139` 的 required 各自默认 false。开哪项就会影响哪条服务。`grpc.rs:645–655` 只发 WG/SSH 公钥，`connector.rs:2460–2479` 只取旧 token 两字段，缺失会拒绝启动或更新，既有 relay 可继续到过期。**L**。有 required 部署计划时，把持久 Ed25519 身份、Login 公钥、Login/Sync token 消费/更新、Signal ConnectStream **和 Send** 的 proof、home/foreign relay v2 握手/逐帧版本一起交付。对照 `shared/signal/client/auth.go:43–74`、`shared/relay/client/client.go:487–512`。先做好全链路再允许声明公钥。验收旧管理端、新管理端 optional/required、刷新/撤回、时钟跳变、foreign relay 主机绑定与 v2 扩展响应。回退先恢复服务端接受 legacy 及 relay 旧密钥，再切旧客户端并重新 Login。上游 `management/server/peer.go:1401–1405` 会用 Login 值更新已存公钥。仅抬 pin 不获得互通能力。

2. ✅ **Signal 注册探针缺失，部署暴露程度待核。** `shared/signal/client/grpc.go:43–49,339–379,628ff @v0.83.0` 每 3s 发 unary 自寻址 HEARTBEAT，服务端回流的第一条消息促使代理释放响应头。`signal.rs:519–561,675–685,1197–1204` 有 10s 注册等待、永远 Pending 的请求体和可复用的 unary 探针，但等待期间没发探针。**M**。在 register 中用克隆的 stub 同 channel 并发探针，注册完成、错误或超时时取消，保留响应头校验与 10s 边界。验收在 `signal_session` mock 扣头到收到 unary 自发探针，断言注册成功、即时回头时零探针、注册后流持续存活。回退独立撤探针，保留既有超时。U1 壳层按 management 下发的 URI 解析并拨号（`NetBirdVpnExtensionAbility.ets:2446–2457`），不足以证明线上有或没有扣头代理。

3. ❌ **“IO_CAP 满使 session 无法进入 35s 分支”与源码矛盾，底层确有无界写。** `relay_client.rs:2255,2326–2336,2466–2474` 的 `send_io` 只有 `try_send`，Full 当场丢帧返回。真正挂点是独立 I/O 任务 `:2212,2425–2461` 的 `ws.write_binary().await`、关闭路径 `:2312–2316` 的入队/ACK。普通 session 可先走 `:2342–2347`，已挂的旧 I/O 任务仍可能持 socket。另有 `:2263` 入站队列满时的 await，机制独立。上游 `shared/relay/client/dialer/ws/conn.go:17,79–82` 限写 10s，QUIC 同目录族。**M**。对真实 WS 写/关闭交接限时并在失败后终止整个 socket owner，防止超时后续写半帧，维持数据队列满丢帧语义。用本地可控 AsyncWrite 和暂停时钟断言正常排满不阻塞、写超时任务及 fd 释放、close 无 ACK 也结束、重连成功。回退到现有 worker 并保留丢包统计。U5 是静态可达性分析，未做阻塞实测。

4. ✅ **Sync 权限拒绝的恢复入口有缺口。** `client/internal/connect.go:406–409,580–584` 均把 7 归 needs-login。`grpc.rs:271ff`、`sync.rs:101ff,287–289,379–396` 和 `connector.rs:7430–7438` 把 Sync 拒绝当永久 auth，`NetBirdUiModel.ets:1423–1431` 显示 Setup Key 提示，`Index.ets:3564–3566,5383` 的账户重登录入口只认 needs-login。#8382 的图内容过滤与“本人 Sync 一定返回 7”是两回事，后者无因果证据。**S**。在 connector 有登录方式上下文的 Sync 终态边界复用 needs_login，只映射账户模式的明确拒绝，沿用终态并保留数值 7。保留 Setup Key、不可达、其他状态各自语义。验收 `--test connector` 覆盖 Sync 建流和流中 7、账户按钮、Setup Key 和 14 不误出登录。回退单处映射。

5. ✅ **HA 候选缺传输类型、延迟与保持机制。** `wg_device.rs:1859–1915` 按 live、metric、公钥排序并重建 allowed IPs。`connector.rs:11216` 断言详情无 RTT。`client/internal/routemanager/client/client.go:32–75,517–553,591ff @v0.82.0` 区分连接/metric/relay 类别与纯 RTT 改善，收益要越过 20ms/20%/4σ 门槛，有 30s 驻留与复评，并处理未测样本和 relay 转换。**L**。优先在有多 HA 路由的部署试点，把实际承载及带时间的候选延迟/抖动送给 rebuild_route_overlay，保留不可达即时切换、无样本的稳定次序与 allowed IP 唯一归属。验收注入时钟与多 peer，覆盖故障、恢复、同 metric 震荡、丢样本及 30s 重评。切换可能打断流，回退原排序。

6. ✅ **DNS 组内尾延迟。** `dns_runtime.rs:572–600` 组间并行、组内逐台等待，`dns_upstream.rs:21,102ff` 单台含 supply/UDP/TCP 共 4s。上游 `client/internal/dns/upstream.go:96–104,413–465` 在 5s 组预算内错峰，慢首选仍可获胜。**M**。在 race_groups 每组设绝对 deadline、错峰启动下一台，快失败立即补下一台，成功或超时撤未决任务。保留 SERVFAIL/REFUSED 重试、NXDOMAIN 可接受及 protect 路径。验收假时钟验证慢首选可赢、次选能先胜、全慢 ≤5s、取消归还 supply/fd。回退序列实现，监控查询数和尾延迟。

7. ❌ **成功切网后沿用旧 srflx 缓存的主张不成立。** `client/internal/network_change.go:204` 的 ForgetMappings 对长期存活的 mux 有意义。本仓壳层 `NetBirdVpnExtensionAbility.ets:1829,1862,1898–1899,2386–2415,2433–2443` 先通知，再新开/protect/feed WG socket 并重新 arm，`peer_conn.rs:2173–2195` 创建独立 IceMux，旧 `ice_mux.rs:681–685` 缓存随之隔离。U2 已核。通知到新 mux 就位之间、recovery 中止时旧 mux 暂存，尚无错误候选落地的实测。**S**。仅在切网门禁加“新 mux 第一次 lookup 没有旧映射”的断言，若以后做原地换 socket 再加清表及失效旧请求。回退测试以外无运行影响。

8. ✅ **foreign relay 有短暂复用终态对象的窗口。** `connector.rs:3937–3954,4086–4099` 按 URL 命中即返，稍后同 URL 清理，home `:2480ff` 有 Dead 检查。上游 #8605 用 session 生命周期管理（`shared/relay/client/manager.go:210ff`），这里是本仓相邻竞态。**M**。在 foreign_client 命中终态时剔除，以实例 ID/代际匹配 foreign_ended、lane 清理及替换。仅加 state 判断可能让迟到的旧 pump 误删同 URL 新对象。验收同 URL 死实例替换后注入旧结束事件，新实例和 lane 保留；正常断开仍释放。回退完整替换逻辑。

9. ✅ **mux 替换以重协商恢复，属于开销差距。C1 ✅。** `peer_conn.rs:2190–2202,2224–2237,2879` 对比 Arc 身份并拆旧会话，物理切网另走 `connector.rs:6678 → peer_conn.rs:4042ff`。上游 `client/iface/udpmux/universal.go:174ff` 换底层连接。U3 的 reader 捕获 `Arc<Shared>` 而非 `Arc<IceMux>`（`ice_mux.rs:502–532`），最后一份 mux 引用 drop 时 `:709–715 → :542–552` 停并 join；connector stop 的 `peer_conn.rs:2209–2218` 主动停当前 mux。替换动作自身没有保证立即停旧 reader。**S（量测）/ L（原地换代）**。先测切网到首个双向包、重协商数、旧 fd/线程回收。仅有显著退化才在 arm 里更新底层 fd，并对齐缓存、候选和切网通知的会话重启策略。用连切两次和失败恢复验证单读者、protect 后才用、旧代不交付。回退整枚替换。

10. ❌ **两条不变量均有真实 RPC 集成断言。** `grpc.rs:817–831` 与 `sync.rs:144–152` 的行为被 `tests/sync_stream.rs:558–573` 的服务端解密检查及 `:869–887` 的 `Closed(Parse(...components...))` 检查覆盖。本次运行均通过。不增工单。抬 pin 时复跑同一目标即可。

11. ❌ **作为 v1 对用户承诺的限制，文档正确；可注明内核已有备用能力。** `docs/route-selection.md:37–41` 说的是产品，`route_selector.rs:387ff,1033–1042` 提供单选与 skip 的实现和测试，但 `connector.rs:2975–2985` 实际仅调 filter_selected。**S**。如澄清，只加“选择器支持、产品未启用”，验收对照生产入口及已有 exit 互斥用例，回退文案即可。不能据此改产品路由默认值。

12. ✅ **三项均为条件需求，不能共用一个开关。** (a) `client/internal/certproof/collect.go:20,140`、`shared/management/proto/management.proto:282,773–774` 支持 challenge 和签名，本仓 grpc 元数据缺此项。**L**。有强制证书姿态的部署再用 ArkTS/平台密钥服务给 Rust 生成链与绑定 challenge/peer 的签名。验收接受匹配受信证书、拒过期挑战及缺钥，回退取消该客户端准入试点。(b) exit 接线 **M**。要求改变产品行为时在 `connector.rs:2980ff` 让系统路由、WG、显示共享同一选择结果，验收多 exit、显选覆盖、自动跳过、重启持久化和路由切换中断，回退原 filter_selected。(c) UUID **S（有受支持来源时）**。`management.proto:283` 是可选元数据，本仓 `grpc.rs:817–829` 无采集。先确认平台权限和受管部署需要，再在元数据接线，验收无权限/空/占位值均省略，回退停报。这里仅核对功能现状，未证明“历次评估仅剩这一项”。

**C2 ✅ 结论安全，生产证据应改写。** `management/server/types/account_components.go:22–45` 的 capability gate 两 tag 相同，`management/server/peer/peer.go:247–253` 检查 capability。但 v0.84.0 全部 Go 中 `GetPeerNetworkMapResult(` 的调用命中仅有测试。实际初始响应 `management/internals/shared/grpc/server.go:994–1006` 及四处推送 `management/internals/controllers/network_map/controller/controller.go:274–285,425–436,714–725,841–852` 都按版本协商。`shared/management/grpc/sync_message_versions.go:34–42,62–67` 的 min(server,0)=0，传的是取址的 peer 数值，默认 Highest 不把 0 当 nil。两条声明仍照原口径保留。切勿单靠源码注释声称只声明空能力即可保证所有路径。

## 抽查、漏项与剩余问题

- ✅ #8359，按 IP 拨 relay 的 Host。上游 `shared/relay/client/dialer/ws/ws.go:34,86–88` 单独保留服务器名。本仓 `relay_client.rs:501,2093ff` 从原始 URL 生成 Host。已具同等语义。
- ✅ #8573，QUIC datagram 上限。上游 `shared/relay/constants.go:12–17` 的界限属于 QUIC。本仓 `relay_client.rs:34,2569` 明确拒绝 quic URL，无须套用到 WebSocket。
- ✅ #7407，桌面 ClaimProfile。上游 `client/proto/daemon.proto:106`、`client/server/server.go:2722` 是本地 daemon 方法。本仓只生成 management/signal 两份 proto，`napi.rs:226ff` 等向 ArkTS 暴露原生接口。不移植该 RPC。
- **漏项 #8449，撤销 peer 后清理空闲 WG 条目，已等价。** 通读 169 条标题并逐项对照六份报告中的编号和语义。上游 `client/internal/conn_mgr.go:242–263` 显式退出 idle lazy peer 的接口条目。本仓 `wg_device.rs:1693` 用新快照保留仍存在的 key，与会话是否曾激活无关。建议复用撤 peer 门禁，断言未握手 peer 同样消失。未见由此导致的新增必修。
- **U4 有条件可持续重连。** 当前 lock 对应 tonic 0.14.6 `src/codec/mod.rs:101` 默认 4 MiB，`src/codec/decode.rs:192–196` 超界返回 OutOfRange(11)。本仓未设 max_decoding_message_size，`grpc.rs:283ff` 映为 Request，`sync.rs:101ff,258–264,279–289,379–405` 按流断开重试。若每次成功开流后首帧均越界，每次开流会重置 backoff，不能承诺达到总重试上限。上游 `shared/management/client/grpc.go:46` 默认 16 MiB。**M**。有大账号时给 management 专用 stub 设经设备内存预算验证的有界上限，对“过大帧”给可诊断状态；用 mock 合成阈值上下两侧帧检查成功、失败、不会反复报告已连。未测真账号或实际大帧。回退管理端拆小地图或恢复原限额。

## 基线与优先级

**建议单独抬参考 pin 至 `v0.84.0`，commit `22eac80ddcb056b2c4738309240bda2711bafd98`。** 它给未来 peer-auth 对接提供稳定可追溯的契约，而原有 base 线可继续使用。实施时评审依赖差异，更新 gitlink、逐字 proto 副本、固定 commit 元数据和必要 Rust struct literal，保留空 capabilities / 版本 0 / components 明拒。只跑受影响的构建、proto 一致性、Login/Sync/Signal/Relay 门禁，逐字未变的 proto 仅校验。用单独提交回退参考 pin。本次仅出报告。

**实施顺序**：常规部署优先 ④（账户恢复入口）→③修正后的真实写/关闭界限（资源回收）→②（受代理影响时无法注册）→⑥（可界定的 DNS 长尾）→⑧（短竞态）→⑤（多 HA 部署）→⑨（量测后再决定）。① 在明确 required 切换日期时升为首要发布前置，完整上线后才开 required。U4 在遇见大账号时提升至前列。⑦和⑩复用门禁，⑪只补注，⑫按部署需求单列。
