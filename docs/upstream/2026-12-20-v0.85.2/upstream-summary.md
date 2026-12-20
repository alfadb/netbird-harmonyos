# NetBird 上游正式版本变更原始数据（v0.84.0 → v0.85.2，2026-12-20）

> 纯检索/落盘任务：本文件只陈述「上游改了什么」，不做「是否跟进」的判断。
> 数据来源：GitHub `netbirdio/netbird` 独立克隆（`artifacts/upstream-eval-2026-12-20/netbird`，未触碰 submodule）+ GitHub Releases API + `netbirdio/android-client` / `netbirdio/ios-client` 克隆。
> 采集时间：2026-12-20（Asia/Shanghai）；克隆开始 2026-12-20T03:11:28Z，tag/branch fetch 完成 2026-12-20T03:19:25Z。

## 0. 速览

- 基线：tag `v0.84.0` = commit `22eac80ddcb056b2c4738309240bda2711bafd98`（committer date 2026-11-27T15:46:18+07:00）。
- 终点：tag `v0.85.2` = commit `4e4ed365f7691babb7a44d5d5be85a70784ea8a9`（committer date 2026-12-17T14:40:12+01:00）。
- 区间内**正式版 4 个**：`v0.84.1`、`v0.85.0`、`v0.85.1`、`v0.85.2`；`v0.85.0-rc.1` 不存在，`v0.84.0-rc.1` 是基线的预发布，排除。
- 区间提交：`git log v0.84.0..v0.85.2` = **52 个 commit**（GitHub compare `ahead_by=52` / `behind_by=2`）；按「相邻 tag 区间」求并集 = **54 个**（多出的 2 个是 release-0.84 的 cherry-pick 回移）。
- 代码规模：`git diff --stat v0.84.0 v0.85.2` = **428 files changed, 22396 insertions(+), 9895 deletions(-)**。
- 基础设施：`go 1.26.0` / `toolchain go1.26.10` **未变**；release 构建的 Go 版本由 `go.mod` 决定，未变。
- proto：**4 个文件有变化、合计 +126/-0**（`management.proto` +47、`signalexchange.proto` +18、`daemon.proto` +57、`proxy_service.proto` +4）；`flow/proto/flow.proto` 未变；**无新增/删除 proto 文件**（两个 tag 都是 6 个 `*.proto`）。

克隆方式（`netbird/README.md` 记录的命令）：`git clone --filter=blob:none --no-checkout https://github.com/netbirdio/netbird netbird`（完整 blobless 克隆、不 checkout），随后显式 fetch `v0.84.1`、`v0.85.*`、`release-0.84`、`release-0.85`、`main`。fetch 时分支头：`release-0.84`=`c3cbccca`、`release-0.85`=`4e4ed365`、`main`=`33f2be50`。

## 1. 正式 tag 列表

| tag | commit sha（前 8） | committer date | 所在 release 分支 | 相对前一正式 tag 是否祖先 |
| --- | --- | --- | --- | --- |
| v0.84.0（基线） | `22eac80d` | 2026-11-27T15:46:18+07:00 | release-0.84 | — |
| v0.84.1 | `c3cbccca` | 2026-12-01T11:36:45+01:00 | release-0.84 | YES |
| v0.85.0 | `1cbd780b` | 2026-12-07T16:49:07+01:00 | release-0.85, main | **NO**（跨 release 线） |
| v0.85.1 | `27ae3fa4` | 2026-12-11T17:55:28+01:00 | release-0.85 | YES |
| v0.85.2 | `4e4ed365` | 2026-12-17T14:40:12+01:00 | release-0.85 | YES |

同区间另有 2 个**轻量** tag（均不是正式版、也未被任何远端分支包含）：`v0.85.0-canary.pr-7098.1`（`0e3dcfd3`，2026-12-03T19:15:38+01:00）、`v0.85.0-canary.pr-7098.2`（`67fe5ca0`，2026-12-07T14:51:24+01:00）。

## 2. 提交数、拓扑与 cherry 判重

- 相邻区间提交数：`v0.84.0..v0.84.1`=**2**、`v0.84.1..v0.85.0`=**44**、`v0.85.0..v0.85.1`=**6**、`v0.85.1..v0.85.2`=**2**；逐版之和 = **54**。
- 四区间并集（唯一 sha）= **54**；`v0.84.0..v0.85.2` = **52**；GitHub compare `ahead_by=52` / `behind_by=2`。
- 多出的 2 个 sha 是 release-0.84 的 cherry-pick 回移，位于 `v0.84.0..v0.84.1` 但不在 `v0.84.0..v0.85.2` 历史里：`a055f4fb`（main `6f273450` 的回移，#8792/#8802；patch-id 与 main 不同，因冲突调整）、`c3cbccca`（main `4471042d` 的回移，#8796/#8803；patch-id 与 main 相同）。
- `git cherry` 判重：`v0.84.0..v0.85.2` 的 52 个里有 **2 个**内容已在 v0.84.0（`-` 标记）：`65894cd4` ≡ `f9fed3a4`、`26daab47` ≡ `22eac80d`（均按 patch-id 匹配到 v0.84.0 的提交）。反向 `v0.85.2..v0.84.0` 的 2 个提交也都被判 `-`。
- 拓扑：`v0.84.0→v0.84.1` YES（同在 release-0.84）；`v0.84.1→v0.85.0` **NO**（release-0.84 与 release-0.85/main 分线）；`v0.85.0→v0.85.1` YES；`v0.85.1→v0.85.2` YES。`v0.85.0` 同时在 `release-0.85` 与 `main` 上。
- 逐版区间之和（54）> 全区间（52），原因同上一轮：release 分支 cherry-pick 产生新 SHA。按 diff 看代码状态比按提交数相加可靠。

## 3. 每版提交数 vs release note

| 版本 | 区间 | 提交数 | note bullet 数 | 发布时间（published_at） |
| --- | --- | --- | --- | --- |
| v0.84.1 | v0.84.0..v0.84.1 | 2 | 2 | 2026-12-01T18:32:22Z |
| v0.85.0 | v0.84.1..v0.85.0 | 44 | 46 | 2026-12-07T19:39:20Z |
| v0.85.1 | v0.85.0..v0.85.1 | 6 | 6 | 2026-12-11T20:20:37Z |
| v0.85.2 | v0.85.1..v0.85.2 | 2 | 2 | 2026-12-17T18:13:05Z |
| **合计** | — | **54** | **56** | — |

- note bullet 计数：正文行首 `-` / `*` 的行；4 版去重后与总数相同。
- v0.85.0 的 note 比提交多（46 vs 44），note 里含 Dashboard 发布条目（不是本仓库提交）；release note 与提交不是一一对应（见 §9）。

## 4. 代码规模与顶层目录

`git diff --stat=200 v0.84.0 v0.85.2` 末行：**428 files changed, 22396 insertions(+), 9895 deletions(-)**。`topdir-summary.tsv` 聚合（`numstat.tsv` 按路径首段；二进制文件 `docs/netbird-policy.reg` 计 1 个文件、0 行）：

| 顶层目录 | 变更文件 | +行 | −行 |
| --- | --- | --- | --- |
| client | 249 | 16560 | 1622 |
| management | 118 | 2039 | 6730 |
| shared | 26 | 2266 | 1359 |
| docs | 7 | 859 | 31 |
| proxy | 6 | 60 | 9 |
| signal | 6 | 305 | 11 |
| encryption | 3 | 134 | 17 |
| relay | 3 | 3 | 3 |
| integration_tests | 2 | 26 | 9 |
| util | 2 | 7 | 6 |
| (root) | 2 | 54 | 84 |
| combined | 1 | 1 | 1 |
| .github | 1 | 36 | 1 |
| release_files | 1 | 45 | 11 |
| sharedsock | 1 | 1 | 1 |
| **合计** | **428** | **22396** | **9895** |

## 5. proto 变化

`git diff --stat v0.84.0 v0.85.2 -- '*.proto'`：4 个文件、**+126/−0**，无删除行。

| 文件 | 变化 | 引入版本 |
| --- | --- | --- |
| `shared/management/proto/management.proto` | +47 | v0.85.0（`1cbd780b`） |
| `shared/signal/proto/signalexchange.proto` | +18 | v0.85.0（`1cbd780b`） |
| `client/proto/daemon.proto` | +57 | v0.85.0（`1cbd780b`） |
| `shared/management/proto/proxy_service.proto` | +4 | v0.84.1→v0.85.0（`18aa58f0`） |
| `flow/proto/flow.proto` | 未变 | — |

新增字段与行号（行号取 v0.85.2 的 blob；均无删除字段）：

- `management.proto`：`Flags.pqMlkemEnabled = 19`（L251）、`Flags.pqMlkemStrict = 20`（L252）；`PeerCapability.PeerCapabilityPQMLKEM = 6`（L267）；`PeerConfig.pqMlkemMode = 12`（L453）；`RemotePeerConfig.pqMlkemMode = 7`（L595）；`PeerCompact.pq_mlkem_mode = 17`（L1158）；新增 `enum PQMLKEMMode`（L1373，`Unspecified=0` / `Permissive=1` / `Strict=2`）。
- `signalexchange.proto`：`Body.mlkemPayload = 12`（L84）、`Body.mlkemPort = 13`（L89）、`Body.senderKey = 14`（L95），三个都是 `optional`。
- `daemon.proto`：`LoginRequest.force_relay = 46`（L271）、`pqMlkemEnabled = 47`（L277）、`pqMlkemStrict = 48`（L278）；`StatusResponse.clientRoutesDisabled = 5`（L328）、`runningConfig = 6`（L329）；新增 `message RunningConfig`（L332，字段 1–20）；`GetConfigResponse.force_relay = 32`（L437）、`pqMlkemEnabled = 33`（L442）、`pqMlkemStrict = 34`（L443）；`LocalPeerState.mlkemEnabled = 10`（L480）、`mlkemStrict = 11`（L481）；`SetConfigRequest.force_relay = 41`（L885）、`pqMlkemEnabled = 42`（L891）、`pqMlkemStrict = 43`（L892）。
- `proxy_service.proto`：`SendStatusUpdateRequest.certificate_issued_at = 6`（L324，`google.protobuf.Timestamp`）。

## 6. go.mod 变化

全文：`go.mod.diff`。

- `go 1.26.0` / `toolchain go1.26.10` **未变**。
- 主要版本提升：`google.golang.org/grpc` v1.80.0→**v1.85.0**、`google.golang.org/protobuf` v1.36.11→v1.36.12、`x/crypto` v0.55.0→v0.57.0、`x/sys` v0.47.0→v0.48.0、`x/net` v0.58.0→v0.60.0、`x/mod` v0.39.0→v0.41.0、`x/term` v0.45.0→v0.46.0、`otel` v1.43.0→v1.45.0、`coder/websocket` v1.8.14→v1.8.15、`x/text` v0.41.0→v0.42.0、`go-logr/logr` v1.4.3→v1.4.4，genproto rpc/api 日期更新。
- `github.com/pion/turn/v3 v3.0.1` 被 `github.com/pion/turn/v4 v4.1.1` 取代（v4 从 indirect 转为**直接依赖**）；同时移除 `pion/dtls/v2`、`pion/transport/v2`、`pion/stun/v2` 的 indirect 条目。
- 无新增/删除模块路径，只做版本与 direct/indirect 归属调整。

## 7. commit-touch 汇总

`commit-touch.tsv` 对并集 54 个提交逐行给出 17 个布尔列（列前缀定义见 `netbird/README.md`）。各列为 1 的提交数：

| 列 | 提交数 | 列 | 提交数 | 列 | 提交数 |
| --- | --- | --- | --- | --- | --- |
| P_PROTO | 2 | P_AUTH | 3 | P_IFACE | 5 |
| P_MGMT_CLIENT | 3 | P_CERTPROOF | 0 | P_NET | 0 |
| P_NMAP | 6 | P_DNS | 5 | P_RELAY | 2 |
| P_MGMT_SERVER | 15 | P_ROUTE | 2 | P_SIGNAL | 5 |
| P_ANDROID | 1 | P_IOS | 1 | P_DAEMON | 12 |
| P_VERSION | 0 | — | — | — | — |

「本客户端相关路径」这里定义为 17 列中排除服务端/协议四列（`P_PROTO`、`P_MGMT_CLIENT`、`P_NMAP`、`P_MGMT_SERVER`）后的 13 列；命中提交共 **28 个**：

| sha8 | subject | 命中列 |
| --- | --- | --- |
| `4e4ed365` | [misc] Refresh UBI base images to ubi9-minimal 9.9 (#9002) (#9007) | P_RELAY, P_SIGNAL |
| `70d9f24a` | [client] Add NB_DNS_KEEP_UPSTREAM_ORDER to keep the DNS upstream order (#8985) (#8993) | P_DNS |
| `88230613` | [client] Keep the preshared key when the kernel backend clears a peer endpoint (#8893) (#8905) | P_PEER, P_IFACE |
| `b638a443` | [client] Install idle lazy peers with the configured preshared key (#8894) (#8906) | P_PEER |
| `8ddad71e` | [client] Add ML-KEM toggles to the desktop settings (#8924) (#8930) | P_DAEMON |
| `1cbd780b` | [management,client] Post Quantum ML-KEM rosenpass alternative (#7098) | P_AUTH, P_PEER, P_IFACE, P_SIGNAL, P_DAEMON |
| `aebfdc41` | [client] Restrict daemon named pipe on Windows (#8871) | P_DAEMON |
| `e420d96f` | [signal] Validate peer keys before reaching the dispatcher (#8857) | P_SIGNAL |
| `9e77c1e4` | [client,relay] Move the TURN probe to pion/turn v4 (#8807) | P_RELAY |
| `a417181c` | [client] Move a bad DNS upstream to the end of its group (#8813) | P_DNS |
| `34d7bff7` | [client] Show which settings apply only after a reconnect (#8761) | P_DAEMON |
| `e38bef83` | [client] Lock resources in the UI while client routes are disabled (#8760) | P_DAEMON |
| `0c0c7d47` | [client] Refresh the DNS fallback upstreams on a network change (#8771) | P_DNS |
| `b5be2c0a` | [client] Validate XOR-MAPPED-ADDRESS length before decoding (#8793) | P_IFACE |
| `23813bc3` | [client] Fix approval prompt layout and widen the window (#8815) | P_DAEMON |
| `ab4b418b` | [client] Handle profile name and prefix collision (#8811) | P_AUTH, P_DAEMON |
| `6219d955` | [client] fix flaky client tests (#8809) | P_DNS, P_IFACE |
| `c8fc8167` | [client] Fail over on EDE Prohibited and widen the iOS DNS fallback (#8805) | P_DNS |
| `07b02bc7` | [client] Add network, SSH, force relay and desktop app keys to the MDM policy (#8708) | P_AUTH, P_PEER, P_ANDROID, P_IOS, P_DAEMON |
| `f7c530ff` | [management] close nmap store in tests (#8806) | P_DAEMON |
| `c837c416` | [client] Clarify the unowned-profile refusal message (#8732) | P_DAEMON |
| `ac0a6d56` | [client,misc] Bump grpc-go to v1.85.0 so Signal reconnects after a long outage (#8787) | P_SIGNAL |
| `f242c932` | [management] remove legacy path from network_map controller (#8736) | P_DAEMON |
| `26daab47` | Mount the settings provider on the VNC settings tab (#8757) | P_DAEMON |
| `479746ff` | [client] Announce iOS route prefixes once per network map update (#7627) | P_ROUTE |
| `217a7320` | [management,signal] Advertise the default HTTP/2 max frame size on h2c listeners (#8743) | P_SIGNAL |
| `88c1ab20` | [client] Skip routed IPv6 allowed IPs when the interface has no IPv6 overlay address (#8453) | P_ROUTE |
| `94490580` | [client] Keep the caller's read buffers intact when the device filter drops a packet (#8441) | P_IFACE |

注：`4e4ed365` 只改 relay/signal 的构建镜像文件，路径命中不等于行为相关；`P_PROTO`=1 为 `1cbd780b`（本仓两份副本）与 `18aa58f0`（`proxy_service.proto`，本仓未引入）。

## 8. 官方移动端

### 8.1 Android（`netbirdio/android-client`，基线 v0.6.2）

release 清单：v0.6.2（2026-10-23，基线）、**v0.6.3（只有 git tag，无 GitHub release 对象；tag commit 2026-11-23T12:20:12+01:00，是 v0.6.4 的祖先）**、v0.6.4（2026-11-23）、v0.6.5（2026-12-07）。无更新的 tag/release。区间提交数（`commits-*.tsv` 去掉表头）：`v0.6.2..v0.6.4`=**8**、`v0.6.4..v0.6.5`=**8**。

| tag | 内嵌 core commit | 相对 v0.84.0（ahead/behind） | 相对 v0.85.2（ahead/behind） |
| --- | --- | --- | --- |
| v0.6.2 | `01185ba3536bcc037481578420d73cb7cee96094` | 185 / 0 | 235 / 0 |
| v0.6.3 | `e1b317a4c7d54fcb771733f4a9c153bbb11b19c1` | 12 / 0 | 62 / 0 |
| v0.6.4 | `e1b317a4c7d54fcb771733f4a9c153bbb11b19c1` | 12 / 0 | 62 / 0 |
| v0.6.5 | `1cbd780bbed539a0e8bd2f62b201110f9f81ba8c` | 2 / 44（diverged） | 8 / 0 |

### 8.2 iOS（`netbirdio/ios-client`，基线 v0.4.1）

release 清单：v0.4.1（2026-09-24，基线）、v0.4.2（2026-11-09）、**v0.4.3（2026-11-18，`prerelease=true`）**、v0.4.4（2026-11-20）、v0.4.5（2026-12-01）、v0.4.6（2026-12-11）。无更新的 tag/release。区间提交数：`v0.4.1..v0.4.2`=**12**、`v0.4.2..v0.4.3`=**6**、`v0.4.3..v0.4.4`=**4**、`v0.4.4..v0.4.5`=**7**、`v0.4.5..v0.4.6`=**4**。

| tag | 内嵌 core commit | 相对 v0.84.0（ahead/behind） | 相对 v0.85.2（ahead/behind） |
| --- | --- | --- | --- |
| v0.4.1 | `cb7ca8ef3f02cf747d35412362598c57784eb79c` | 280 / 0 | 330 / 0 |
| v0.4.2 | `772d0b86f8662f898c6d434b24c25bd7893dbddc` | 68 / 0 | 118 / 0 |
| v0.4.3 | `72d4da4ae8b304291cb3201a4f7dde54380bb3e8` | 22 / 0 | 72 / 0 |
| v0.4.4 | `72d4da4ae8b304291cb3201a4f7dde54380bb3e8` | 22 / 0 | 72 / 0 |
| v0.4.5 | `6219d955fd11fdb065929cc61252f5f6f0b84ff0` | 2 / 24（diverged） | 28 / 0 |
| v0.4.6 | `57695b25e5363ec443ea901dff07a0722c299399` | 2 / 48（diverged） | 8 / 4（diverged） |

方向含义（照 `embedded-core-position.tsv`）：查的是 GitHub `compare/<内嵌 core>...<tag>`；**`ahead_by` = `<tag>` 有而内嵌 core 没有的提交数，`behind_by` = 内嵌 core 有而 `<tag>` 没有的提交数**。`commits-*.tsv` 每个文件 1 行表头，表列出的提交数 = 文件行数 − 1。所以 Android v0.6.5 相对 v0.85.2 是「少 8、多 0」，iOS v0.4.6 相对 v0.85.2 是「少 8、多 4」。Android 的两个区间（`v0.6.2..v0.6.4`、`v0.6.4..v0.6.5`）与 iOS 的五个相邻区间均为线性祖先关系（YES）；`netbird`/`netbird-core` 子模块指针在区间内有变化（iOS `v0.4.3..v0.4.4` 除外，两版共用同一 core），`.gitmodules` 未变。v0.6.3 与 v0.6.4 共用 core `e1b317a4`，v0.4.3 与 v0.4.4 共用 core `72d4da4a`。

## 9. 数据缺口与注意事项

- GitHub compare API 的 `files` 列表上限是 **300**：本区间本地 `git diff` 看见 **428** 个文件，compare API 只返回 300 条。文件统计必须以本地 `git diff --numstat` 为准。
- 行号取自各 tag 的 blob（不是工作区），上游继续前进或换 tag 都会漂移；引用时写明 tag/commit。
- release note 会漏报也会多报：Android v0.6.5 的 note 没有 core 小节（gitlink 已从 `e1b317a4` 变到 `1cbd780b`）；Android v0.6.4 的「version code」提交（#307）、iOS v0.4.5 的并发组提交（#240）等 note 未写；v0.85.1 note 的 Enterprise private-destination 条目在本仓库历史与本 tag 树中都找不到对应提交；v0.85.0 note 含 Dashboard 条目。
- v0.6.3 没有 GitHub release 对象，因此没有 release note 文件；它的内容包含在 `v0.6.2..v0.6.4` 区间里。
- 本区间 **无** merge commit；所有 release 都切在 release 分支上（v0.85.0 同时在 main 上）。v0.84.0 不是 v0.85.2 的祖先（v0.85.2..v0.84.0 有 2 个提交，见 §2）。
- 上游 clone 中 `numstat.tsv` 的二进制文件行（`docs/netbird-policy.reg`）以 `-` 显示增删行，聚合按 0 行计。
