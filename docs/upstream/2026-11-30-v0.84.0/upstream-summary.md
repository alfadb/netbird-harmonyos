# NetBird 上游正式版本变更原始数据（v0.81.4 → 2026-11-30）

> 纯检索/落盘任务：本文件只陈述「上游改了什么」，不做「是否跟进」的判断。
> 数据来源：GitHub `netbirdio/netbird` 独立浅克隆（artifacts 内，未触碰 submodule）+ GitHub Releases API。
> 采集时间：2026-11-30（Asia/Shanghai）。

## 0. 速览

- 基线：tag `v0.81.4` = commit `7e791d3e2972ddb763bb0e5c3bff4f9e14f70033`（committer date 2026-10-24T10:56:12+02:00）。
- 之后到今天的**正式版共 7 个**：`v0.81.5`、`v0.82.0`、`v0.82.1`、`v0.83.0`、`v0.83.1`、`v0.83.2`、`v0.84.0`。
- **latest = `v0.84.0`** = commit `22eac80ddcb056b2c4738309240bda2711bafd98`（committer date 2026-11-27T15:46:18+07:00；release 发布于 2026-11-27T14:26:23Z）。
- 区间提交：`git log v0.81.4..v0.84.0` = **169 个 commit**（0 个 merge commit）；按「相邻 tag 区间」求并集 = **194 个**（多出的 25 个是 release 分支上的 cherry-pick，不在 `v0.84.0` 的提交图里）。
- 用 `git cherry` 按 patch-id 判重：169 个里有 **10 个**的改动内容已经在 `v0.81.4` 里（0.81.x 补丁版 cherry-pick 过），**159 个**是相对基线内容新增。
- 基础设施：`go 1.26.0` / `toolchain go1.26.10` **未变**；release 构建的 Go 版本未变（仍由 `go.mod` 决定）。
- proto：**3 个文件有变化**（`client/proto/daemon.proto`、`shared/management/proto/management.proto`、`shared/management/proto/proxy_service.proto`）；`shared/management/proto/signalexchange.proto`、`flow/proto/flow.proto` **逐字节未变**，无其他 `*.proto` 变化。
- 代码规模：`git diff --stat v0.81.4 v0.84.0` = **1127 files changed, 106944 insertions(+), 13518 deletions(-)**（A 362 / M 756 / D 8 / R 1）。

## 1. 正式 tag 列表

| tag | commit sha（前 8） | committer date | 所在分支 | 标题 |
| --- | --- | --- | --- | --- |
| v0.81.4（基线） | `7e791d3e` | 2026-10-24T10:56:12+02:00 | release-0.81 | [client] Drop SSH privileges through libc in PKCS#11 package builds (#8323) (#8331) |
| v0.81.5 | `396976b8` | 2026-10-26T17:02:31+01:00 | release-0.81 | [client] Bound the SSH session request queue and keep resizes from blocking the session loop (#8363) (#8369) |
| v0.82.0 | `3c00a978` | 2026-10-28T18:17:45+01:00 | release-0.82 | [management] Match account ids from the request and service config (#8386) (#8413) |
| v0.82.1 | `a4805000` | 2026-11-10T00:01:51+01:00 | release-0.82 | [client] Use a destination Windows refuses in the UDP dial error test (#8480) (#8494) |
| v0.83.0 | `43ce847a` | 2026-11-12T14:20:56+01:00 | release-0.83 | [proxy] Keep gateway refusals out of the agent network log and name NetBird in deny messages (#8575) (#8581) |
| v0.83.1 | `499a86f4` | 2026-11-13T09:46:27+01:00 | release-0.83 | [client] Fall back during user lookup on windows (#8591) |
| v0.83.2 | `6d4814d2` | 2026-11-20T18:32:30+01:00 | release-0.83 | [infrastructure] Bump installer Traefik image to v3.7.18 (#8606) (#8692) |
| v0.84.0（latest） | `22eac80d` | 2026-11-27T15:46:18+07:00 | release-0.84 | Mount the settings provider on the VNC settings tab (#8757) (#8758) |

同区间另有 3 个预发布 tag（已按要求排除）：`v0.82.0-rc.1`、`v0.83.0-rc.1`、`v0.84.0-rc.1`。
按 `git for-each-ref --sort=creatordate` 全量枚举 tag，未发现其他命名形式的正式版（如 v0.81.4.1 / v0.84.1）。

## 2. 拓扑：所有 release 都切在 release 分支，不在 main 上（重要）

这是本区间最需要说明的一点，直接影响「区间提交数」怎么读。

证据（全文见 `topology.txt`）：

- 8 个 tag **全部**位于 `release-X.Y` 分支：`v0.81.4/v0.81.5` → `release-0.81`，`v0.82.0/v0.82.1` → `release-0.82`，`v0.83.0/v0.83.1/v0.83.2` → `release-0.83`，`v0.84.0` → `release-0.84`。
- 基线 commit `7e791d3e` **不是 main HEAD 的祖先**。它本身是 main 上 `9dd51ca4`（#8323）的 cherry-pick，subject 里带 `(#8323) (#8331)` 双 PR 号即此特征。
- `git merge-base --is-ancestor <prev> <tag>`：`v0.81.4 → v0.81.5` 为 YES（同一 release 分支），其余相邻对全部为 **NO**（跨 release 分支）。逐版处理用 `git log <prev>..<tag>`。
- `git tag --contains v0.81.4 --list 'v0.8*'` 只返回 `v0.81.4`、`v0.81.5`。**这不是说后面的 tag 更旧**——它们只是不在 `v0.81.4` 的提交图里。用这条命令交叉核对会严重漏报，不要单独依赖它。
- `v0.81.4..v0.84.0` 与「逐版区间并集」的关系（`commits-v*.tsv` 对比得到）：
  - `v0.81.4..v0.84.0` = **169**（都在并集内）；
  - 并集 = **194**；
  - 只在并集、不在 `v0.84.0` 提交图里的 = **25**。逐个核对：其中 24 个能在 main 上找到同 PR 号的原始提交（release 分支 cherry-pick），1 个（`b739078c`，`[misc] Don't move latest for a patch on an older release line`）是 release 分支专属的发布工程提交。
- 区间内 **0 个 merge commit**（上游全部 squash/单亲提交）。
- `v0.84.0` 之后 main 上还有 **12 个未发布 commit**（`git rev-list --count v0.84.0..origin/main`，截至采集时 main HEAD `f9f6bc56`，2026-11-27T16:01:05+01:00），不在本次「正式版本」范围内。

对读数的两个直接影响：

1. **逐版区间之和（194）> 全区间（169）**，因为补丁版 cherry-pick 会产生新 SHA；`per-version-diffstat.tsv` 各行也不能直接相加等于总 diffstat。
2. **全区间 169 个 commit 里有 10 个是「基线已含内容」**：它们是被 cherry-pick 进 v0.81.1–v0.81.4 的 main 原始提交（例如 `9dd51ca4` #8323 的内容已在 v0.81.4 中）。所以**按 diff 看代码状态、按 release note 看用户可见变化**比按 commit 数更可靠。

## 3. 每版提交数 vs release note 条数 vs 代码规模

| 版本 | 区间 | 提交数 | note bullet 数 | 变更文件 | +行 | −行 |
| --- | --- | --- | --- | --- | --- | --- |
| v0.81.5 | v0.81.4..v0.81.5 | 2 | 2 | 8 | 957 | 10 |
| v0.82.0 | v0.81.5..v0.82.0 | 60 | 44 | 378 | 14373 | 5968 |
| v0.82.1 | v0.82.0..v0.82.1 | 14 | 14 | 52 | 2843 | 147 |
| v0.83.0 | v0.82.1..v0.83.0 | 54 | 38 | 394 | 32313 | 2699 |
| v0.83.1 | v0.83.0..v0.83.1 | 1 | 1 | 2 | 266 | 6 |
| v0.83.2 | v0.83.1..v0.83.2 | 2 | 2 | 8 | 23 | 10 |
| v0.84.0 | v0.83.2..v0.84.0 | 61 | 51 | 555 | 56832 | 5341 |
| **合计（逐版）** | — | **194** | **152** | 1397（含跨版重复） | 107607 | 14181 |
| **全区间去重** | v0.81.4..v0.84.0 | **169**（其中 10 个 patch-equivalent） | — | **1127** | **106944** | **13518** |

- note bullet 计数方法：正文中行首为 `- ` / `* ` 的行；本区间 8 个版本的 bullet 去重后条数相同（无重复 bullet）。
- 明显「note 少于提交」的版本：v0.82.0（60 提交 / 44 bullet）、v0.83.0（54 / 38）、v0.84.0（61 / 51）；v0.82.1、v0.83.1、v0.83.2、v0.81.5 基本 1:1。

## 4. go.mod 变化（v0.81.4 → v0.84.0）

全文：`go.mod.diff`。

- **`go` directive**：`go 1.26.0` → 无变化（8 个 tag 全部为 `go 1.26.0`）。
- **`toolchain`**：`go1.26.10` → 无变化（8 个 tag 全部）。
- **`netbirdio/wireguard-go` 的 replace 指向 commit**：**replace 已删除**。旧写法是 `replace golang.zx2c4.com/wireguard => github.com/netbirdio/wireguard-go v0.0.0-20261008122457-d2b1ce9bfee9`；现在改为直接依赖 `require github.com/netbirdio/wireguard-go v0.0.0-20261021152105-0de46b309cdb`，上游 `golang.zx2c4.com/wireguard v0.0.0-20231211153847-12269c276173` 降为 `// indirect`。即：fork 从 commit `d2b1ce9bfee9` 换到 `0de46b309cdb`，且导入路径由 `golang.zx2c4.com/wireguard` 改为 `github.com/netbirdio/wireguard-go`。
- **其他 replace 行**：
  - 删除：`kardianos/service`（改为直接依赖 `v1.3.0`）、`getlantern/systray`、`pion/ice/v4`（改为直接依赖 `github.com/netbirdio/ice/v4 v4.0.0-20261021152109-d0e5dfacb548`，旧 replace 目标 `v4.0.0-20250908184934-6202be846b51`）、`dexidp/dex` 与 `dexidp/dex/api/v2`（改为直接依赖 `github.com/netbirdio/dex v0.244.1-0.20261021152327-0319b501f1a6`、`github.com/netbirdio/dex/api/v2 v2.0.0-20261021115841-9f3e6d4c2ce3`）。
  - 保留：`cloudflare/circl => codeberg.org/cunicu/circl v0.0.0-20230801113412-fec58fc7b5f6`；`mailru/easyjson => netbirdio/easyjson v0.9.0`；`wailsapp/wails/v3 => netbirdio/wails/v3`（版本 `v3.0.0-beta.3.0.20261009120932-4e087a8bfd6d` → `v3.0.0-beta.3.0.20261028091752-cfa103160796`）。
- **client 相关依赖版本变化**：
  - `github.com/pion/ice/v4`（经 replace）→ `github.com/netbirdio/ice/v4 v4.0.0-20261021152109-d0e5dfacb548`：**有变化**（如上）。
  - `golang.zx2c4.com/wireguard/wgctrl v0.0.0-20241231184526-a9ab2273dd10`：无变化。
  - `golang.zx2c4.com/wireguard/windows v0.5.3`：无变化。
  - `gvisor.dev/gvisor v0.0.0-20260219192049-0f2374377e89`（netstack 所在）：无变化。
  - `golang.org/x/net v0.58.0`、`golang.org/x/sys v0.47.0`、`golang.org/x/crypto v0.55.0`：**均无变化**。
  - `google.golang.org/grpc v1.80.0`、`google.golang.org/protobuf v1.36.11`、`google.golang.org/genproto/googleapis/rpc v0.0.0-20260401024825-9d38bb4040a9`：**均无变化**。
  - `github.com/pion/logging v0.2.4`、`pion/randutil v0.1.0`、`pion/stun/v2 v2.0.0`、`pion/stun/v3 v3.1.0`、`pion/transport/v3 v3.1.1`、`pion/turn/v3 v3.0.1`：**均无变化**。
  - `github.com/quic-go/quic-go v0.64.0`：无变化。
- **新增直接依赖**：`github.com/flynn/noise v1.1.0`、`jezek/xgb v1.3.0`、`kirides/go-d3d v1.0.1`（VNC 相关）、`modelcontextprotocol/go-sdk v1.8.0`、`google/jsonschema-go v0.4.3`、`github.com/gliderlabs/ssh v0.3.9-0.20250127223818-909fa952d4e4`（原 `v0.3.8`）、`spf13/viper v1.21.0` 与 `go-viper/mapstructure/v2 v2.5.0`（由 indirect 转直接）。
- **删除的直接依赖**：`github.com/dexidp/dex`、`github.com/dexidp/dex/api/v2`、`github.com/testcontainers/testcontainers-go/modules/mysql`、`gorm.io/driver/mysql`、`golang.zx2c4.com/wireguard`（转为 indirect）。
- 逐版归属：
  - `v0.81.5`：仅 `gliderlabs/ssh` 0.3.8 → 0.3.9-0.2025…。
  - `v0.82.0`：上面整套 replace 清理（service/systray/wireguard/ice/dex）+ dexidp 直接依赖移除。
  - `v0.83.0`：viper/mapstructure 转直接，新增 jsonschema-go、modelcontextprotocol/go-sdk，新增 segmentio/asm、segmentio/encoding、yosida95/uritemplate 间接依赖。
  - `v0.84.0`：新增 flynn/noise、jezek/xgb、kirides/go-d3d（VNC 屏幕捕获/输入），并 bump wails fork。

## 5. version.go

`version/version.go`（`util/version/` 不存在）在 v0.81.4 与 v0.84.0 **逐字节相同**（blob `074305bd61b171c4ef0258bf64a9fe22188cf11e`），逐版 diff 全部为空。`client/cmd/version.go`、`client/ios/NetBirdSDK/version.go`、`client/ui/services/version.go` 也无 diff。

## 6. release 构建的 Go 版本（.github/workflows）

- **Go 版本无变化**：`release.yml` 等用 `actions/setup-go` + `go-version-file: "go.mod"`，实际版本由 `go.mod` 的 `go 1.26.0` / `toolchain go1.26.10` 决定，而这两行未变。
- 工作流文件变化：新增 `.github/workflows/discord-release.yml`、`mcp-catalog.yml`、`mcp-e2e.yml`、`release-scripts-test.yml`；修改 `check-license-dependencies.yml`、`forum.yml`、`golang-test-linux.yml`、`golang-test-windows.yml`、`golangci-lint.yml`、`release.yml`（+240/−14）、`sync-tag.yml`、`test-infrastructure-files.yml`、`wasm-build-validation.yml`。diff 中与 go-version 相关的只有新增工作流里的 `go-version-file: go.mod` 行。
- 发布配置另有变化（非 Go 版本）：`.goreleaser.yaml`（+18/−42）、新增 `.goreleaser_ui_linux_arm64.yaml`（136 行）。

## 7. proto 变化

`git diff --stat v0.81.4 v0.84.0 -- '*.proto'`：

| 文件 | 变化 | 引入版本 |
| --- | --- | --- |
| `client/proto/daemon.proto` | +83（v0.83.0 +18，v0.84.0 +65） | v0.83.0、v0.84.0 |
| `shared/management/proto/management.proto` | +76/−5 | **仅 v0.84.0** |
| `shared/management/proto/proxy_service.proto` | +6 | **仅 v0.84.0** |
| `shared/management/proto/signalexchange.proto` | **逐字节未变** | — |
| `flow/proto/flow.proto` | **逐字节未变** | — |

未发现其他 `*.proto` 变化。以上 3 个文件在 v0.81.5 / v0.82.0 / v0.82.1 / v0.83.1 / v0.83.2 均无变化。**没有任何新增 `deprecated` 标记，没有删除字段。**

### 7.1 `shared/management/proto/management.proto`（v0.84.0）

新增字段：

- `message PeerKeys`：`bytes authPubKey = 3`（Ed25519，用于 Signal/Relay 认证签名）
- `message Flags`：`bool serverVNCAllowed = 18`
- `message PeerSystemMeta`：`string sysHardwareUUID = 21`
- `message NetbirdConfig`：`bytes authToken = 7`（设置后取代 Relay token 字段，对 peer 不透明）
- `message NetworkMap`：`VNCAuth vncAuth = 14`
- `message PeerCompact`：`bool login_expired = 15`
- `message PolicyCompact`：`string session_pub_key = 14`、`string session_display_name = 15`
- `message NetworkResourceRaw`：`bool skip_auto_apply = 10`（仅对 exit node 资源生效）

新增 message：

- `VNCAuth`：`repeated bytes AuthorizedUsers = 2`、`map<string, MachineUserIndexes> machine_users = 3`、`repeated SessionPubKey session_pub_keys = 4`
- `SessionPubKey`：`bytes pub_key = 1`、`bytes user_id_hash = 2`、`string display_name = 3`

新增 enum 值：

- `enum RuleProtocol`：`NETBIRD_VNC = 7`（标记策略规则，对应 `types.PolicyRuleProtocolType "netbird-vnc"`）

仅注释措辞变化（无 wire 影响）：`Environment` 与 `NetworkMapComponentsFull.agent_versions`、`PeerCompact.server_ssh_allowed` 的注释把 "agent" 改成 "client"。

### 7.2 `shared/management/proto/proxy_service.proto`（v0.84.0）

- `message ValidateTunnelPeerResponse`：新增 `bool has_private_access = 8`（仅 `not_in_group` 拒绝时置位；私有域场景用于把 403/404 区分开，Agent Network 网关一律 401）。

### 7.3 `client/proto/daemon.proto`

**v0.83.0 引入（+18）**：

- 新增 rpc：`rpc ClaimProfile(ClaimProfileRequest) returns (ClaimProfileResponse)`
- 新增 message：`ClaimProfileRequest { string handle = 1; string owner = 2; }`、`ClaimProfileResponse { string id = 1; string owner = 2; }`
- `message Profile`：新增 `repeated string owners = 4`

**v0.84.0 引入（+65）**：

- 新增 rpc：`rpc RespondApproval(RespondApprovalRequest) returns (RespondApprovalResponse)`
- 新增 message：
  - `VNCSessionInfo { string remoteAddress = 1; string mode = 2; string username = 3; string userID = 4; string initiator = 5; }`
  - `VNCServerState { bool enabled = 1; repeated VNCSessionInfo sessions = 2; }`
  - `RespondApprovalRequest { string request_id = 1; bool accept = 2; bool view_only = 3; }`
  - `RespondApprovalResponse { bool matched = 1; }`
- 新增字段：
  - `LoginRequest`：`optional bool serverVNCAllowed = 44`、`optional bool disableVNCApproval = 45`
  - `GetConfigResponse`：`bool serverVNCAllowed = 30`、`bool disableVNCApproval = 31`
  - `SetConfigRequest`：`optional bool serverVNCAllowed = 39`、`optional bool disableVNCApproval = 40`
  - `FullStatus`：`VNCServerState vncServerState = 12`
- 新增 enum 值：`SystemEvent.Category` 增加 `APPROVAL = 5`

## 8. 顶层目录 diffstat（v0.81.4 → v0.84.0）

全文：`diffstat.txt`（`git diff --stat=200`）；精确逐文件数据：`numstat.tsv`。

| 顶层目录 | 变更文件 | +行 | −行 |
| --- | --- | --- | --- |
| client | 600 | 60958 | 5741 |
| management | 280 | 23512 | 2345 |
| shared | 91 | 10362 | 2798 |
| proxy | 30 | 1870 | 232 |
| relay | 22 | 2597 | 177 |
| .github | 16 | 591 | 90 |
| e2e | 14 | 1133 | 18 |
| infrastructure_files | 10 | 874 | 66 |
| (仓库根文件) | 9 | 420 | 297 |
| signal | 9 | 1077 | 31 |
| idp | 8 | 16 | 16 |
| release_files | 8 | 395 | 142 |
| combined | 7 | 1807 | 45 |
| docs | 7 | 158 | 4 |
| integration_tests | 6 | 150 | 28 |
| util | 5 | 1023 | 3 |
| tools | 4 | 0 | 1485 |
| formatter | 1 | 1 | 0 |
| **合计** | **1127** | **106944** | **13518** |

说明：任务列举的候选目录里，`flow/`、`encryption/`、`base62/`、`version/`、`dns/`、`route/` 在仓库顶层存在但**本区间零变化**；`ssh/`、`relay-auth/`、`iface/`、`server/`、`exporter/` 在顶层不存在（对应实现位于 `client/`、`shared/` 下）。因此按实际存在且实际变更的目录列出上表。

删除的 8 个文件：`client/ssh/auth/auth.go`、`client/ui/frontend/postcss.config.js`、`client/ui/frontend/tailwind.config.ts`、`management/internals/shared/db/open_test.go`、`tools/mysql-migrate/{LICENSE,copy.go,main.go,main_test.go}`（整个 `tools/mysql-migrate` 工具被移除；该 4 个文件合计正好贡献 `tools/` 的全部 1485 行删除）。改名 1 个：`client/ssh/auth/auth_test.go` → `shared/sessionauth/auth_test.go`。

## 9. client/ 子域变更文件数

明细：`client-changes.tsv`（600 行，含路径/增/删/状态）；聚合：`client-subdomain-aggregate.tsv`。

| 子域 | 文件 | +行 | −行 |
| --- | --- | --- | --- |
| client/ui | 112 | 11016 | 2412 |
| client/vnc | 83 | 21000 | 0 |
| client/cmd | 53 | 3409 | 500 |
| client/iface | 45 | 585 | 205 |
| client/firewall | 34 | 2322 | 215 |
| client/internal/ipcauth | 33 | 2507 | 115 |
| client/ssh | 28 | 2170 | 329 |
| client/server | 23 | 1732 | 296 |
| client/internal/(根文件) | 22 | 1864 | 59 |
| client/internal/networkmonitor | 17 | 918 | 40 |
| client/internal/routemanager | 17 | 2684 | 167 |
| client/internal/profilemanager | 16 | 2800 | 318 |
| client/internal/dns | 13 | 547 | 130 |
| client/internal/peer | 13 | 1054 | 70 |
| client/system | 12 | 162 | 16 |
| client/internal/metrics | 6 | 104 | 4 |
| client/ios | 6 | 335 | 31 |
| client/net | 6 | 441 | 0 |
| client/internal/auth | 5 | 64 | 8 |
| client/internal/daemonaddr | 4 | 176 | 2 |
| client/internal/getent | 4 | 290 | 6 |
| client/internal/updater | 4 | 105 | 17 |
| client/mdm | 4 | 113 | 5 |
| client/proto | 4 | 1299 | 524 |
| client/status | 4 | 526 | 149 |
| client/wasm | 4 | 905 | 25 |
| client/internal/acl | 3 | 121 | 13 |
| client/internal/approval | 3 | 890 | 0 |
| client/internal/certproof | 3 | 49 | 12 |
| client/internal/stdnet | 3 | 252 | 5 |
| client/android | 2 | 11 | 16 |
| client/embed | 2 | 19 | 9 |
| client/internal/debug | 2 | 428 | 17 |
| client/internal/dnsfwd | 2 | 6 | 6 |
| client/link | 2 | 3 | 3 |
| client/mobile | 2 | 24 | 10 |
| client/configs | 1 | 16 | 5 |
| client/installer.nsis | 1 | 9 | 0 |
| client/internal/sleep | 1 | 1 | 1 |
| client/internal/statemanager | 1 | 1 | 1 |
| **合计** | **600** | **60958** | **5741** |

纯新增子树（文件全部是 A，用于解释上面的大数字，不代表评价）：`client/vnc`（83 个新文件，VNC 服务端实现）、`management/internals/modules/mcpapi`（33 个新文件）、`shared/peerauth`（7 个新文件）、`management/internals/controllers/peerliveness`（5 个新文件）、`client/internal/approval`（3 个新文件）、`shared/sessionauth`（1 个新文件 + 1 个改名进入）。`client/internal/ipcauth` 为 19 新增 + 14 修改。

## 10. 产出文件清单（相对 `artifacts/upstream-eval-2026-11-30/`）

| 文件 | 内容 |
| --- | --- |
| `tags.tsv` | 8 个正式 tag：tag / sha / committer date / subject / 所在 release 分支 |
| `topology.txt` | 拓扑证据全文：分支归属、ancestry 判定、merge-base、区间计数、`git cherry`、25 个 release-only 提交 |
| `commits-v0.81.4..latest.tsv` | `git log v0.81.4..v0.84.0`，169 行（sha / committer date / subject） |
| `commits-v0.81.4..v0.81.5.tsv` | 2 行 |
| `commits-v0.81.5..v0.82.0.tsv` | 60 行 |
| `commits-v0.82.0..v0.82.1.tsv` | 14 行 |
| `commits-v0.82.1..v0.83.0.tsv` | 54 行 |
| `commits-v0.83.0..v0.83.1.tsv` | 1 行 |
| `commits-v0.83.1..v0.83.2.tsv` | 2 行 |
| `commits-v0.83.2..v0.84.0.tsv` | 61 行 |
| `releases.json` | GitHub Releases API 原始响应（`releases?per_page=50`，HTTP 200，50 条） |
| `release-v0.81.4.md` … `release-v0.84.0.md` | 8 个正式版的 release note 正文（原样） |
| `note-counts.tsv` | 每 tag 的 published_at / bullet 数 / 去重 bullet 数 |
| `per-version-diffstat.tsv` | 每版区间 files/insertions/deletions |
| `go.mod.diff` | `git diff v0.81.4 v0.84.0 -- go.mod` 全文 |
| `proto-diffs/*.diff` | 5 个指定 proto 的逐文件全文 diff（2 个为空文件 = 未变） |
| `proto-changes-by-version.txt` | `git diff --stat -- '*.proto'` 全区间 + 逐版定位（哪一版引入） |
| `diffstat.txt` | `git diff --stat=200 v0.81.4 v0.84.0` 全文（1128 行） |
| `numstat.tsv` | `git diff --numstat -M` 原样输出（1127 行；唯一 1 个 rename 显示为 `{old => new}` 形式，聚合表里已解析到新路径） |
| `name-status.tsv` | 逐文件 A/M/D/R 状态 |
| `dir-aggregate.tsv` | 顶层目录聚合 |
| `client-changes.tsv` | client/ 下 600 个文件的路径 + 增删行 + 状态 |
| `client-subdomain-aggregate.tsv` | client 子域聚合 |
| `netbird/` | 独立浅克隆（`--depth 1000` + `v0.8*` tags `--depth 1000` + 4 个 release 分支 `--depth 200`），已忽略、不属仓库文件 |
| `upstream-summary.md` | 本文件 |

## 11. 方法与限制

- 成功路径是 **git 而非 API**：`git clone --depth 1000 --branch main --no-tags` → `git fetch --depth 1000 origin '+refs/tags/v0.8*:refs/tags/v0.8*'` → 追加 `release-0.81/82/83/84` 分支（`--depth 200`）以核实 tag 归属。`v0.81.4` 在首次 fetch 后即存在，无需单独补拉。
- 浅克隆边界为 `abd152ee`（2025-08-05），远早于本区间，ancestry / merge-base 判断不受截断影响。
- 全程未改动 submodule `refs/netbird`，未安装任何软件包；JSON 解析只用 python3 标准库。
- GitHub API 只用了 1 次 `releases?per_page=50`（HTTP 200）；采集时未认证配额剩余 43/60，未触发限流。
- 计数口径：
  - 「提交数」= `git rev-list --count <prev>..<tag>`（含全部单亲提交，区间内无 merge commit）。
  - 「note bullet」= 正文行首 `- `/`* ` 的行数；本区间去重后与总数一致。
  - 「变更文件/行数」来自 `git diff --numstat`（rename 按新路径计入），全区间合计与 `git diff --stat` 末行一致（1127 / 106944 / 13518）。
- 已知口径陷阱（不是失败，是上游发布方式导致）：release 分支 cherry-pick 会让「逐版区间之和」大于「全区间」，也会让全区间 commit 列表里出现「基线已含内容」的 main 原始提交（10 个）。判断代码真实差异请用 `git diff`（本文第 8/9 节），不要用 commit 数相加。
- 未取得项：**无**。tag/commit/release note/go.mod/proto/目录统计/子域统计均已实际取得并落盘。
