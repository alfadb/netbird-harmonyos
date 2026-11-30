# `PeerSystemMeta.sysHardwareUUID`（上游 #8541 / v0.84.0）：语义、本仓来源、最小实现规格

> 只读调研。本仓 HEAD `95615e2`（Rust core + ArkTS 壳），未修改任何受版本控制文件。
> 上游：`artifacts/upstream-eval-2026-11-30/netbird`，`v0.84.0` = commit `22eac80ddcb056b2c4738309240bda2711bafd98`。
> 字段来源：`#8541` commit `5edc26576d5bea1200c3e92d7afc10c3bf39ac1e`（2026-11-11，"device hardware UUID in the peer system meta"）。

## 0. 结论摘要

1. **上游语义**：`sysHardwareUUID`（`management.proto:283`，field **21**）是客户端上报的
   **SMBIOS/固件 UUID**，用途单一——让 **Fleet/EDR** 把 peer 匹配到它的 Fleet 主机
   （osquery `system_info.uuid` 的同一字节值），因为很多机器序列号为空或 OEM 占位值。
   服务端只**存列**：不校验、不回传、不进 REST peers API、不进登录限流的 meta 指纹，
   **不参与 peer 身份/去重**。OSS 仓内**没有任何读取者**（Fleet 匹配在仓外，待核）。
2. **各平台取法**：Windows `Win32_ComputerSystemProduct.UUID`（WMI，与产品名同一行）；Linux
   `/sys/class/dmi/id/product_uuid`（root-only，无 DMI 则文件不存在）；macOS `ioreg -rd1
   -c IOPlatformExpertDevice` 的 `IOPlatformUUID`。**取不到或命中 5 个固件占位值 → 上报空串，
   绝不造随机值**。Android/iOS 被 build tag 排除（`hardware_uuid.go:1`），
   **官方移动端本来就不报该字段**。
3. **本仓现状**：`grpc.rs:817-833` 只填 5 个字段（hostname / goOS / OS / OSVersion /
   netbirdVersion），其余 `..Default::default()` → field 12/13/14/**21 全空**；
   `PeerMeta` 只有 4 个字段。壳层**今天没有任何设备标识读取**（只有
   `deviceInfo.deviceType/majorVersion/osFullName/sdkApiVersion`）。
4. **HarmonyOS 可得性**：`deviceInfo.udid` / `deviceInfo.serial` 需要
   `ohos.permission.sec.ACCESS_UDID`，SDK 原文 "**for system applications and enterprise
   applications only**" → 本仓（`type: debug`、`allowed-acls=[]`、consumer app）拿不到。
   无权限可得且设备级稳定的只有 **`deviceInfo.ODID`**（API 12+，37 字节，按 developerId
   分组）。`OAID`（`@ohos.identifier.oaid`）要 `ohos.permission.APP_TRACKING_CONSENT`
   且用户可重置、拒绝时返回全零 UUID → **不适合做设备标识**。
5. **建议**：**不默认上报**，与官方 Android/iOS 口径一致（桌面端默认上报是硬件 UUID，
   移动端官方留空）。若要上报，**值只能是 ODID**，且语义上更接近上游的
   `sysSerialNumber`(12)（官方 Android 正是用 `ANDROID_ID` 回退填 12），而不是 Fleet 的
   `system_info.uuid`(21)；填 21 不会误命中，但也永不命中。
6. **硬前置**：本仓 `client/core/proto/management.proto` 是 **v0.81.4 逐字副本**
   （sha256 `8916e125…`，`refs/netbird` gitlink `7e791d3`），field 21 在 prost 里不可见 →
   **必须先抬 proto pin 到 v0.84.0**。
7. **工作量**：抬 pin（含字面量修补）+ 字段通路 = **S**（半天）；加设置开关/UI = **M**。

## 1. 上游语义（Q1）

### 1.1 服务端拿它做什么

| 触碰点 | 行为 |
|---|---|
| `management/internals/shared/grpc/server.go:630` | `SystemHardwareUUID: cleanClientString(meta.GetSysHardwareUUID())` — 只做 `\x00` 清理 + UTF-8 修正（`server.go:657-659`），**不校验格式** |
| `management/server/peer/peer.go:192` | `PeerSystemMeta` 新增字段（gorm serializer 之外的普通列） |
| `peer.go:220` | 进 `isEmpty()` 判定（全字段都空才算空 meta） |
| `peer.go:426-427` | 进 `metaDiff()` → 变化时写 activity event `system_hardware_uuid` |
| `management/server/store/sql_store_peer.go:99,205-206` | 列 `meta_system_hardware_uuid`，读时 `NullString` → 空串（release note："migrated automatically"） |
| `management/internals/shared/grpc/peer_meta_test.go:18,30` | 唯一行为测试：`"4C4C…3332\x00"` → `"4C4C…3332"`（证明服务端只清洗、不改写） |

**没有读取者**：`git grep SystemHardwareUUID v0.84.0` 全部命中只有
ingest / 存储 / 事件 diff / 测试 / `shared/management/client/grpc.go:1065`（官方客户端发送侧）。
`management/server/http/handlers/peers/peers_handler.go:713,771` 与 `api/v1alpha1/.../peers_handler.go:440`
只暴露 `SerialNumber`；`peer.go:561` 的事件摘要也只有 `serial_number`。=> REST/事件面都不含它。

### 1.2 是否参与 peer 身份或去重

**不参与**：
- 登录限流指纹 `management/internals/shared/grpc/loginfilter.go:161-169` 的 `metaHash` 只写
  `WtVersion / OSVersion / KernelVersion / Hostname / SystemSerialNumber`——**没有** hardware UUID。
- peer 识别/去重走 WireGuard 公钥（`LoginRequest.peerKeys.wgPubKey`），与 meta 无关。
- 不进 `NetworkMap`，不回传任何客户端。

=> 上报它**无互通影响**，不上报**也不破**（服务端容忍空串，`cleanClientString("")=""`）。

### 1.3 官方各平台怎么取（`client/system/`）

| 平台 | 取值 | 失败/占位口径 |
|---|---|---|
| Windows | `info_windows` + `static_info_update_windows.go:105-112`：WMI `Win32_ComputerSystemProduct.UUID`（与 `Name` 同一次查询，省一次 WMI 往返） | 查询失败/`len(dst)<1` → `""`（产品名 `"unknown"`） |
| Linux | `info_linux.go:115-124`：`/sys/class/dmi/id/product_uuid`（osquery 同一文件，root-only，无 DMI 则不存在） | 读失败 → `log.Debugf` + `""` |
| macOS | `info_darwin.go:95-113`：`ioreg -rd1 -c IOPlatformExpertDevice` 行内含 `"IOPlatformUUID"`（`parseIoRegUUID`，测试覆盖伪行/相似行） | 命令失败 → `log.Warnf` + `""` |
| Android | **不实现**：`hardware_uuid.go:1` build tag `(linux && !android) \|\| windows \|\| (darwin && !ios)`；`info_android.go:37-48` 无该字段 → 发空串 | — |
| iOS | 同上（`info_ios.go:30-41` 连 serial/product/manufacturer 都不发） | — |

清洗规则 `client/system/hardware_uuid.go`：`TrimSpace`；命中 5 个固件占位 UUID
（`00000000-…`、`03000200-…`、`03020100-…`、`10000000-…`、`ffffffff-…`，
前四个对齐 osquery 的清单）→ `""`；**大小写原样保留**（要与 osquery 字节一致）。

注意官方 Android 的邻近事实：`serial()` 先试 `ril.serialnumber/ro.serialno/…`，全空则回退
`ANDROID_ID`（`info_android.go:65-80`）——即**移动端已经默认上报一个 app 作用域的稳定设备 id，
但填的是 field 12，不是 21**。

## 2. 本仓触点（Q2）

### 2.1 core（Rust）

| 位置 | 现状 |
|---|---|
| `client/core/src/grpc.rs:204-212` | `PeerMeta { hostname, os_name, os_version, netbird_version }` |
| `client/core/src/grpc.rs:817-833` | `build_peer_system_meta`：填 hostname/goOS/OS(`human_os_name`)/OSVersion/netbirdVersion + `..Default::default()`；**field 12/13/14/21 空**，capabilities 空、`syncMessageVersion=0` |
| `client/core/src/grpc.rs:653,674,751` | 三个发送点（Login / Sync 首帧 / ExtendAuthSession）都走同一函数 |
| `client/core/src/connector.rs:1039-1050,1092` | `from_json` 逐 key 解析（未知 key 静默忽略）；`meta` 在 `:1202` 组装 |
| `client/core/src/connector.rs:10111` / `grpc.rs:905-935` | 现有断言点：`cfg.meta.hostname == "netbird-ohos"`；LoginRequest 的 meta 字段逐项断言 |
| `client/core/proto/management.proto` | v0.81.4 副本（`PeerSystemMeta` 到 field 20 为止，`certificateProofs=20`） |
| `client/core/proto/README.md` | 记录 tag/commit/sha256；"两个文件与上游逐字一致，不一致即说明副本被改动" |
| `refs/netbird`（gitlink） | `7e791d3e…`（= v0.81.4 commit） |

### 2.2 壳层（ArkTS）

| 位置 | 现状 |
|---|---|
| `NetBirdConnector.ets:531-554` | `DeviceConfigFile`：`management_url/private_key/ca_pem?/server_name?/hostname?/netbird_version?/os_version?/relay_enabled?` |
| `NetBirdConnector.ets:679-714` | `buildConnectorConfigJson`：固定 key 顺序；`hostname` 默认 `'netbird-ohos'`，`os_name` 恒 `'harmonyos'`；`route_selection` 显式"追加在最后，保持既有 key 顺序不变" |
| `NetBirdVpnExtensionAbility.ets:2917-2926` | VPE 在 start 前把运行时值注入 `device`：`device.netbird_version = appVersionName(); device.os_version = osVersionName();` → `buildConnectorConfigJson(...)` → `connector_start_with_socket`（**这是加设备标识的天然缝**） |
| `pages/Index.ets:4044-4051`、`:4256-4263` | 账号登录/续期在**主 App** 里另建 `DeviceConfigFile` 并调 `finish(code, connectorConfig)` —— 注册时的 Login meta 走这里 |
| `client/entry/src/main/ets/**` grep | **无** `udid / serial / OAID / deviceId / hardwareUuid` 读取；`deviceInfo` 只用于 `deviceType/majorVersion/seniorVersion/featureVersion/buildVersion/displayVersion/osFullName/sdkApiVersion` |
| `selfcheck/` | `buildConnectorConfigJson` 被大量 selfcheck 直接加载 → **NetBirdConnector.ets 不得新增 `@ohos.*` import**；只有 3 个 selfcheck 已 stub `@ohos.deviceInfo`（`exclusion-generation-hooks.mjs:1009`、`keep-alive-hooks.mjs:127`、`relay-exclusion-hooks.mjs:249`） |

### 2.3 HarmonyOS 侧可用的硬件/设备标识与权限（本机 SDK：`~/harmonyos/command-line-tools/26.0.0.821/sdk/default`）

| 标识 | API | 权限 | 可用性（本仓） |
|---|---|---|---|
| `deviceInfo.udid`（65 字节） | `@ohos.deviceInfo`，since 7 | `ohos.permission.sec.ACCESS_UDID`，d.ts: "**for system applications and enterprise applications only**" | ❌ 拿不到（`module.json5` 只声明 normal/system_grant 权限；签名 profile `type: debug`、`allowed-acls=[]`；模拟器 dump 里该权限属 `com.huawei.hmos.settings`，uid 20020020） |
| `deviceInfo.serial` | 同上，since 6 | 同上 `ACCESS_UDID` | ❌ 同上 |
| **`deviceInfo.ODID`** | `@ohos.deviceInfo`，since 12，37 字节 | **无 `@permission` 标注** | ✅ 唯一"设备级、无权限、稳定"的 id；**但作用域是 developerId**（同一 developerId 的应用共享，跨设备不同，恢复出厂/卸载该开发者全部应用后重置） |
| `deviceInfo.diskSN` | since 15 | `ohos.permission.ACCESS_DISK_PHY_INFO` | ❌ 需 ACL；且仅 2-in-1 设备有值 |
| `OAID` | `@ohos.identifier.oaid`（`@kit.AdsKit` 的 `identifier`） | `@permission ohos.permission.APP_TRACKING_CONSENT`（需用户授权；未授权/拒绝 → 返回 `00000000-0000-0000-0000-000000000000`） | ⚠️ 可调，但**广告标识、用户可重置**，做设备识别是错的 |
| `AAID` | 本机 SDK **未见**（`ets/api`、`ets/kits`、`jsapi` 全无 `getAAID/AAID`） | — | 待核（HarmonyOS NEXT 侧由 HMS Ads Kit 提供？未核实） |
| `hardwareModel / productModel / brand / manufacture` | `@ohos.deviceInfo` 无权限字段 | — | 非唯一，只适合 `sysProductName/sysManufacturer` 一类字段 |

结论：**HarmonyOS 没有 SMBIOS/DMI 等价物**，也没有可得的硬件 UUID（`/sys/class/dmi` 在
HarmonyOS 不存在/不可读 —— 待核，不建议把 core 读 sysfs 当后路）。

## 3. 建议（Q3）

1. **默认口径：不上报（field 21 留空）**，与官方 Android/iOS 一致；桌面端的"默认上报"是
   硬件 UUID 语义，HarmonyOS 没有对应物，强行对齐会往 Fleet 列里塞一个永不命中的值。
2. **若产品要"设备可识别"**，按官方 Android 口径应该填 **`sysSerialNumber`(12) = ODID**，
   而不是 21。填 21 的副作用不是误命中（ODID 不会等于任何 `system_info.uuid`），而是
   **无效 + 语义污染**（运维看到非空 "hardware uuid" 却匹配不上任何 Fleet 主机）。
3. **隐私口径**：ODID 无权限、按 developerId 分组、比 SMBIOS UUID 弱得多，因此**若决定上报，
   默认开启也说得过去**（官方桌面端与 Android 都不设开关）。但它对 VPN 功能无收益、
   只服务仓外的资产关联，所以本规格仍把"默认开"作为**产品决策点**而不是默认实现。
4. **回退**：任何取不到/为空/全零（`00000000-…`）/读取抛异常 → **发空串，不发 key**；
   绝不生成随机值（与上游 `cleanHardwareUUID` 同款口径）。

## 4. 最小实现规格（"上报 ODID"分支；默认关闭时只做 P1+P2 的字段通路）

### P1（硬前置）：抬 proto pin `v0.81.4 → v0.84.0`

1. `client/core/proto/management.proto` ← `git show v0.84.0:shared/management/proto/management.proto`
   逐字副本，新 sha256 应为 **`19839fd13bcceb647e9716ba503fd2451b74667541abd57efe03aa8a0d08c9ee`**
   （v0.84.0 的 `signalexchange.proto` 未变，仍是 `9374413168551f…`，不必动）。
2. `client/core/proto/README.md`：更新来源 tag/commit（`v0.84.0` / `22eac80d…`）与 sha256；
   `refs/netbird` gitlink 同步 `7e791d3 → 22eac80d`（独立 pin 提交，见 `review-dsf.md:334`）。
3. **编译修补**（新字段导致结构体字面量不再完整）：已知至少
   `client/core/src/grpc.rs:649`（`proto::PeerKeys` 缺 `auth_pub_key`）、
   `client/core/src/network_map.rs:718`（`proto::NetbirdConfig` 缺 `auth_token`）；
   其余 `NetbirdConfig` 字面量（`connector.rs:13738`、`tests/{relay_advertised_urls,relay_connector_e2e×2,wg_over_relay_n13,sync_stream}.rs`）
   多数已带 `..Default::default()`，**以 `cargo check` 为准逐个补**。
4. 抬完 pin 后 field 21 才在 prost 里出现（`sys_hardware_uuid`），本仓无其它 wire 行为变化
   （prost 忽略未知字段的既有语义不变；capabilities 仍空、`syncMessageVersion` 仍 0）。

### P2：core 字段通路

| # | 文件:行 | 改动 |
|---|---|---|
| 1 | `grpc.rs:204-212` | `PeerMeta` 加 `pub hardware_uuid: String`（doc：HarmonyOS 侧来源是 `deviceInfo.ODID`，非 SMBIOS UUID；空 = 不上报） |
| 2 | `grpc.rs:817-833` | 加 `sys_hardware_uuid: meta.hardware_uuid.clone(),` |
| 3 | `connector.rs:1040-1050` | `let mut hardware_uuid = String::new();` |
| 4 | `connector.rs:1092` 附近 | 新 match arm `"hardware_uuid" => hardware_uuid = field_str(val, "hardware_uuid")?.to_string(),` |
| 5 | `connector.rs:1202` | meta 字面量补 `hardware_uuid` |
| 6 | `grpc.rs:911`、`tests/management_grpc.rs:467`（及任何 `PeerMeta {` 字面量） | 补 `hardware_uuid: ...`（机械） |

> 长度/清洗：core 不做格式校验，只需 `trim()`；服务端 `cleanClientString` 会去 `\x00`。
> 建议壳层已保证非空/非全零（见 P3），core 只在为空时发空串（proto3 下等于不写该字段）。

### P3：壳层取值 → config JSON

| # | 文件:行 | 改动 |
|---|---|---|
| 1 | `NetBirdConnector.ets:531-554` | `DeviceConfigFile` 加 `hardware_uuid?: string`（注释：**只由调用方注入**，本模块不读平台 API） |
| 2 | `NetBirdConnector.ets:679-714` | key **追加在最后且仅当非空**：`if (device.hardware_uuid !== undefined && device.hardware_uuid.length > 0) cfg['hardware_uuid'] = device.hardware_uuid;` → 既有调用方 JSON 逐字节不变（`run-relay-flag.mts` 的 byte-identical 断言继续成立） |
| 3 | 新文件 `vpnextensionability/NetBirdDeviceIdentity.ets` | `import deviceInfo from '@ohos.deviceInfo'`；`export function deviceHardwareUuid(): string`：`try { const v = deviceInfo.ODID; return typeof v === 'string' ? v.trim() : ''; } catch { return ''; }` + 全零/`'unknown'` 过滤 |
| 4 | `NetBirdVpnExtensionAbility.ets:2917-2920` | `device.hardware_uuid = deviceHardwareUuid();`（与 `netbird_version/os_version` 同一注入块） |
| 5 | `pages/Index.ets:4044-4051`、`:4256-4263` | 两处 `DeviceConfigFile` 字面量补 `hardware_uuid: deviceHardwareUuid()`（注册/续期时 Login 也带值） |
| 6 | 3 个已 stub `@ohos.deviceInfo` 的 selfcheck | stub 对象补 `ODID` 键，否则取到 `undefined` → 按空处理（fail-soft，但断言写不了"有值"分支） |

数据流：`deviceInfo.ODID`（VPE/Index）→ `DeviceConfigFile.hardware_uuid` →
`buildConnectorConfigJson`（key `hardware_uuid`）→ `ConnectorConfig::from_json` →
`PeerMeta.hardware_uuid` → `build_peer_system_meta().sys_hardware_uuid`（field 21）→
Login / Sync 首帧 / ExtendAuthSession 三处同发。

> 若产品选择"默认关闭"：只做 P1+P2（通路），P3 全部不做 → field 21 恒空，与今天可观测行为一致。

## 5. 验收

**Rust 单测（必做）**
1. `grpc.rs` 的 `login_request_field_mapping_matches_proto`（:905-935）扩展：
   - `PeerMeta{ hardware_uuid: "1234a567-…" }` → `meta.sys_hardware_uuid == "1234a567-…"`；
   - `hardware_uuid: ""` → 字段为空串（且 `encode_to_vec()` 后不出现 field 21 的 tag）。
2. `connector.rs` 新增解析用例：config JSON 带/不带 `hardware_uuid` → `cfg.meta.hardware_uuid`
   分别为该值/空串；并断言不带该 key 时其余字段与今天逐字段相同。
3. 抬 pin 后跑 `cargo test`（proto 重生成 + 所有 `PeerSystemMeta`/`NetbirdConfig` 相关用例）。

**壳层 selfcheck（必做）**
4. `run-relay-flag.mts` 既有 byte-identical 断言保持绿（证明不带值的调用方输出未变）。
5. 新增断言：`buildConnectorConfigJson(device({ hardware_uuid: 'ODID-X' }), false)` → JSON 末尾
   有 `"hardware_uuid":"ODID-X"`；`hardware_uuid: ''` / 缺省 → key 不存在且与两参调用逐字节相同。
6. 在已 stub `deviceInfo` 的 3 个 selfcheck 中补 `ODID` 后，`deviceHardwareUuid()` 返回该值；
   stub 抛异常时返回 `''`。

**协议/端到端（可选）**
7. `tests/management_grpc.rs` 的 `MockManagement`（:224 `meta_hostname` 旁）加
   `meta_hardware_uuid` 记录，断言 Login 请求收到该字段（wire 级证据）。

**前置门禁**
8. `sha256sum client/core/proto/management.proto` == `19839fd1…`；`cargo build` 后
   `target` 里 prost 生成的 `PeerSystemMeta` 含 `sys_hardware_uuid`。

## 6. 工作量与风险

| 项 | 量级 | 说明 |
|---|---|---|
| P1 抬 pin | **S**（2-4 h） | 拷贝 + README + gitlink + 字面量修补 + 重跑 proto 相关用例；与 peer-auth（`spec-peer-auth.md`）共用同一次抬 pin，边际成本更低 |
| P2 core 通路 | **S**（1-2 h） | 4 处 + 2 个测试字面量 |
| P3 壳层取值 | **S**（2-3 h） | 新 helper + 2 个注入点 + 1 个序列化分支 + selfcheck（含 3 个 stub 补键） |
| 设置开关 / UI | **M**（+1-2 d） | 若要"默认关、用户可开"，需设置页 + 持久化 + 文案 |
| 真机验证 | **S** | 需一次设备证据（ODID 非空、服务端列可见）——本调研**未**在设备上运行 |

风险：
- P1 与 peer-auth 改动同一批 proto；**分开成两个提交**（pin 一个、hwuuid 一个），避免评审纠缠。
- `NetBirdConnector.ets` 里若图省事直接 `import deviceInfo`，会打爆十余个 selfcheck 的
  `@ohos` stub —— 所以取值 helper 必须放独立模块，只被 VPE/Index 引入。
- ODID 随签名 developerId 变化：换签名证书（debug/正式/企业）后同一台设备的值会变，
  服务端会看到 `system_hardware_uuid` 变化事件（仅活动日志，无业务副作用）。

## 7. 待核（本次未验证，不得当成结论）

1. **HarmonyOS NEXT 真机上 `deviceInfo.ODID` 是否非空**：SDK d.ts 无权限要求，但商业版是否
   置空/需 AGC 侧配置未核实。需一次真机验证（现有设备验证流程内）。
2. **Fleet 侧消费者位置**：OSS 仓内无读者；"Fleet 集成"应在仓外（NetBird cloud / 独立
   connector），匹配字段是否就是 `system_info.uuid`、是否也接受非 UUID 值 —— 未核实。
3. **AAID 在 HarmonyOS NEXT 是否存在对应 API**：本机 OpenHarmony API 26 SDK 无
   `getAAID`；HMS Ads Kit 侧未核。
4. **HarmonyOS 是否存在可读的硬件 UUID 系统属性/设备树节点**（如 `/proc/device-tree/serial-number`）
   ——未核实；即使存在，也不建议走 core 直读（越权面 + 沙箱）。
5. 上游 `#8541` 之外是否另有 PR 让 management 把该列回传到 REST/dashboard —— v0.84.0 内**没有**，
   更晚版本未核。
