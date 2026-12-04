# IPv6 overlay S3 真机探针手册（2026-12-03）

> 性质：**独立、非门的真机上机诊断**（[ipv6-overlay-design.md](ipv6-overlay-design.md) §3.7）。
> 它**不是**门证据、**不**签发 AUTH、**不**产生 verdict；结论只能用于"能不能做双栈"的工程判断。
> 本文件只写操作与判读；本文件本身不授权任何上机、安装、hdc 或改配置动作。
> 依据：§3.7 与 §4 S3、[ipv6-recon-platform-feasibility-20261203.md](ipv6-recon-platform-feasibility-20261203.md)
> 的「最小真机探针方案 / 判读表 / 风险清单」，以及 2026-12-03 对当前工作区的只读源码核对。

---

## 0. 本轮基线（2026-12-03 构建与验收事实）

| 项 | 结果 |
|---|---|
| `cargo test --offline --locked`（host，`CARGO_TARGET_DIR=/home/worker/n2h-kit/cargo-target-0034`，见 §0.1） | **63 个测试二进制、1404 passed / 0 failed / 5 ignored**，exit 0 |
| selfcheck（`client/entry/selfcheck/run-*.mts`，共 **57** 个文件） | **57/57 exit 0，0 failed**；其中 `run-v6-overlay.mts` 为 S3 新增（25 passed） |
| OHOS 构建 `bash client/build.sh` | **失败**：`default@CompileArkTS` 报 ArkTS 类型错误（`COMPILE RESULT:FAIL {ERROR:4 WARN:105}`），**未产出新 HAP** |
| core 交叉编译（`aarch64-unknown-linux-ohos`） | 成功：`libnetbird_core.so` 10,026,160 B，sha256 `c02f48483ca990efb67ceb1f900e1ec575ea9093c6e130bda749cc62b5b506c1`，`N2H_BUILD_SHA256=dfecbaa1375c04baa8ed2cb05265e57f08061df355b45c4977e794d8cd636b5a` |
| 产物 `.hap` | **不存在本轮产物**。`client/entry/build/default/outputs/default/entry-default-unsigned.hap` 仍是 2026-11-30 的 0.0.61 旧包（7,757,350 B，sha256 `f9a8f7f6…429490`）——该包**不含 S3 探针开关**，**不得**用于本探针 |

**结论：探针的构建前置尚未满足。** 上机前必须先让 `CompileArkTS` 转绿、重建并签名（见 §1.4）。
下方 §1–§6 是上机手册，可在构建转绿后直接执行；`run-*.mts` 与 Rust 侧证据本轮已全绿。

### 0.1 本轮实际执行的构建命令（供复现）

```bash
cd /home/worker/work/base/netbird-harmonyos
DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh
```

- `DEVECO_SDK_HOME` 必须是**不含 `/sdk`** 的 CLT 根（`client/build.sh` 自己拼 `<DEVECO_SDK_HOME>/bin/hvigorw`
  与 `<DEVECO_SDK_HOME>/sdk/default/...`；沿用 `~/harmonyos/env.sh` 的 `.../current/sdk` 会拼出 `.../sdk/sdk/`）。
  见 [development-environment.md](development-environment.md) 的同一条登记。
- **不要**在跑 `build.sh` 时带 `CARGO_TARGET_DIR`：`client/core/build.sh` 把产物钉在
  `client/core/target/aarch64-unknown-linux-ohos/release/`，外部 target dir 会让它找不到产物。
  host 测试用的 `CARGO_TARGET_DIR` 只用于测试，两件事分开跑。
- `current` 软链当前解析到 `26.0.0.821`（实测）；脚本与冻结判据按基线约定使用绝对版本路径。

### 0.2 本轮 `CompileArkTS` 的 3 条诊断（原样，未改源码）

```
1 ERROR: 10605999 ArkTS Compiler Error
Error Message: Type 'number | undefined' is not assignable to type 'number'.
  Type 'undefined' is not assignable to type 'number'. At File: /home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnConfig.ets:312:11

2 ERROR: 10605999 ArkTS Compiler Error
Error Message: 'net.routes' is possibly 'undefined'. At File: /home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets:6685:37

3 ERROR: 10605087 ArkTS Compiler Error
Error Message: "throw" statements cannot accept values of arbitrary types (arkts-limited-throw) At File: /home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets:6800:13
```

归因（对照工作区 diff，均为 S3 新改/新加的代码；不是 Rust 交叉编译、也不是环境或签名问题）：

1. `NetBirdVpnConfig.ets:312` 的 `const family: number = managed[i].family === 1 || …`：`CoreRouteEntry.family`
   是可选 `number`，三元表达式仍产出 `number | undefined`，赋给 `: number` 失败（S3 新增的 family 推断）。
2. `NetBirdVpnExtensionAbility.ets:6685` 的 `net.routes.map(...)`：该行本身是旧行，但 S3 在守卫之后新增了
   `net = withoutV6NetworkConfig(net);`（`let net` 被重新赋值），使 `net.routes` 的收窄失效（S3 引入）。
3. `NetBirdVpnExtensionAbility.ets:6800` 的 `throw createError;`：`catch (createError)` 的绑定不是 Error 类型，
   ArkTS `arkts-limited-throw` 拒绝任意类型抛出（S3 新增的 v6 回退重抛）。

> 计数器写 `ERROR:4`，日志里只打出 3 条编号诊断；此处按日志原样登记，不臆造第 4 条。

### 0.3 重建（2026-12-03 22:48，S3-b 修复后）：构建已成功

> **本节取代上方 §0 表格里"OHOS 构建失败 / 未产出新 HAP / 探针构建前置未满足"的结论**；
> 那一条保留为 22:34 首轮的事实记录。S3-b 修完 3 条 ArkTS 类型错误后，用**同一条命令**（不带
> `CARGO_TARGET_DIR`）重建，结果如下。

| 项 | 结果 |
|---|---|
| 时间 | 2026-12-03 22:47:54 → 22:48:21（Asia/Shanghai） |
| `CompileArkTS` | **18 s 294 ms，无 ArkTS 错误**；104 条 ArkTS WARN（既有 `getContext` 弃用类，与 0.0.61 同族） |
| hvigor | **BUILD SUCCESSFUL in 23 s 823 ms**（33 tasks：20 executed / 13 up-to-date），exit 0 |
| 签名任务 | `SignHap` 任务有跑（3 ms）但 `build-profile.json5` 无 `signingConfigs` ⇒ 产物仍是 `entry-default-unsigned.hap`；HAP 内 10 个成员、**无 `META-INF`/签名块** ⇒ **未签名**（见 §1.4） |
| core | 本轮**缓存命中**（`Finished release profile … in 0.26s`）：`libnetbird_core.so` 10,026,160 B，sha256 `c02f48483ca990efb67ceb1f900e1ec575ea9093c6e130bda749cc62b5b506c1`（Rust 未变，与 22:34 相同） |
| HAP | `client/entry/build/default/outputs/default/entry-default-unsigned.hap`，**8,068,414 B**，sha256 `6635090aa4fa938f820df546635a537f6d7ac68096a27ac840ef1a31ad978ef0`，mtime `2026-12-03 22:48:20.803 +08:00` |
| 体积变化 | 比 0.0.61 旧包（7,757,350 B）**+311,064 B**（S3 的 ArkTS/core 改动） |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so`，成员 sha256 `4bfe114bb7b0c17a48312e9b4e119833353c38175a5d051f9505251c8af2f444`（llvm-strip 后，7,097,248 B） |
| `pack.info` | apiVersion target=26 / compatible=26 / Release；version 61 / 0.0.61；deviceType `phone`+`2in1` |
| build.sh 校验 | 5 条 `VERIFY OK` 全过（成员存在、sha 与 strip 后一致、ELF64 ET_DYN AArch64、apiVersion 26、版本号一致），exit 0 |
| selfcheck 复跑 | 构建后重跑全部 **57** 个 `run-*.mts`：**57/57 rc=0、0 failed**，逐文件计数与首轮完全一致（`run-v6-overlay.mts` 25 passed；自报计数合计约 3962） |
| 仓库 | tracked 文件无变化（本次只写被忽略的构建产物）；`docs/ipv6-probe-runbook-20261203.md` 仍是唯一新增文档 |

两点操作者须知：

1. **产物目录里的 `pack.info` 是旧残留**（mtime 2026-11-30 21:52，603 B），不要拿它当本轮依据；
   build.sh 校验的是 **HAP zip 内**的 `pack.info` 成员（22:48，603 B），那才是权威值。
2. 探针前置的"构建"部分现已满足；"签名"部分仍需操作者按 §1.4 执行，本轮未签名、未安装、未 hdc。

---

## 1. 前置条件

### 1.1 设备与包

| 项 | 要求 |
|---|---|
| 设备 | HarmonyOS **API 26**（`compileSdkVersion/compatibleSdkVersion/targetSdkVersion = 26.0.0`），`phone` 或 `2in1`（`client/entry/build-profile.json5` 的 `deviceType`） |
| 应用 | 包名 `cn.alfadb.netbird`，版本/构建 sha 与 §0 登记值一致；**必须含 S3 探针开关**（§0.1 的新构建） |
| 网络 | 建议隔离设备 + 一个**可控**的物理 v6 环境；确认 `fdff::/64`、`fdff:ffff::/64` 未被设备现有网络使用 |
| 屏幕 | 已解锁（未解锁时 `aa start` 报 `10106102 The device screen is locked…`，属环境事实） |

### 1.2 hdc

```bash
CLT=/home/worker/harmonyos/command-line-tools/26.0.0.821
HDC=$CLT/sdk/default/openharmony/toolchains/hdc
"$HDC" list targets -v          # 设备在线；版本基线 3.2.0f
```

只读约束：本手册的观测命令全部是**读**（`ip`/`/proc`/`hilog`）；唯一的写动作是带诊断票据的
`aa start`（只写应用自己的 `netbird-n2h-arm` 票据）。不安装、不卸载、不 `bm`、不改系统设置。
探针轮**不得**与 N2 证据轮同包同轮（见 §1.5）。

### 1.3 基线采集（强制）

五个时间点缺一即**本轮作废**（§8 R10）。上机前先把 T0 与 T1 采完再开探针：

- T0＝**断开态**（VPN 未启动，无 `vpn-tun`）；
- T1＝**已连 IPv4、探针关**（对照组）；对照组允许出现固件固有的 `fe80::` 等链路本地状态，
  判据是比较 `ip -6 addr/route/rule` 的**新增**项，而不是要求"完全没有 v6"。

### 1.4 签名（探针包的硬前置；2026-12-03 只读核实）

`client/build.sh` 只产 **unsigned** HAP：`client/build-profile.json5` 没有 `signingConfigs`，
构建链固定输出 `entry-default-unsigned.hap`。安装前必须按既有发布流程签名。

**结论（a）：0.0.61 的发布包是"外置 launcher + SDK 自带 hap-sign-tool 的脚本化手工签名"，不是
DevEco Studio 签名，仓库里也没有签入签名脚本。** 证据：

- 仓库 `scripts/` 下只有 `check-toolchain.sh`，无任何签名脚本；`client/build.sh` 的链在
  `assembleHap` 处结束，产出 `entry-default-unsigned.hap`，不含签名步骤。
- 0.0.61 发布记录（`docs/release/0.0.61/RELEASE.md` §2）记载的是：先
  `sha256sum -c HapSignLauncher.java.sha256`，再 `javac -proc:none` 现编译 launcher，然后用
  `hap-sign-tool.jar` 的**类型化 API** 对 unsigned HAP 签名，`KEY_ALIAS=netbird-harmonyos`、
  `COMPATIBLE_VERSION=26`；随后 `verify-app` / `verify-profile`，再 `hdc install -r`。
  对应日志在 `artifacts/diag-20261130-pc/round4-061/sign-work/`（`pc-sign-r4.log` 中可见
  `Start to sign code` → `Sign Hap success!` → `signApp errCode=SUCCESS_CODE`，`PC_rc=0`）。
- 操作说明与可复制命令块在仓库外：`/home/worker/harmonyos-signing/README.md`（通用）与
  `/home/worker/harmonyos-signing/netbird-e3/README.md`（NetBird 材料），每次由操作者在终端执行。

**结论（b）：签出可安装 HAP 需要的输入**（全部只传路径/公开值，下表不含任何秘密值）：

| 输入 | 类型 | 当前来源 |
|---|---|---|
| unsigned HAP | 文件 | `client/entry/build/default/outputs/default/entry-default-unsigned.hap`（必须先构建成功） |
| PKCS12 密钥库 | 文件路径 `p12` | `/home/worker/harmonyos-signing/netbird-e3/private/netbird-harmonyos.p12` |
| 口令文件 | 0600 权限的**文本文件路径** | 同目录 `netbird-harmonyos.p12.pass`（keystore 口令与 key 口令用同一个值） |
| 应用证书 | 文件路径 `cer` | `netbird-e3/cert/NetBird E3 Debug.cer` |
| profile | 文件路径 `p7b` | 手机：`netbird-e3/profiles/NetBird HarmonyOS Debug ACL.p7b`；PC：`.../NetBird HarmonyOS Debug MatebookFold.p7b` |
| key alias | 公开字符串 | `netbird-harmonyos` |
| compatible version | 公开数字 | `26` |
| 签名工具 | jar 路径 | `<CLT>/sdk/default/openharmony/toolchains/lib/hap-sign-tool.jar`（`<CLT>` = `26.0.0.821`） |
| Java | host 工具 | `javac` / `java`（launcher 每次现编译，class 放 `/tmp`） |
| 输出 HAP | 绝对路径（**必须不存在**） | 操作者指定的持久目录 |

- 参数顺序固定（launcher 的 8 个参数）：`keystore pwd-file app-cert profile in-hap out-hap key-alias compatible-version`。
- Profile 绑定 bundle `cn.alfadb.netbird` **与设备 UDID**：手机/PC 各一份，**换设备须重新申请 profile**，
  不能拿别的设备或别的应用 profile 兜底。
- `private/` 下另有一个 `sign-credentials.txt`（凭据说明文件）。**本地 launcher 不读取它**：
  其参数表只有上列的 `pwd-file`；本手册不读、不引用其内容。

**结论（c）：存在一条"口令值不进命令行/环境变量/日志"的既有路径**，就是上面的 launcher：

- `HapSignLauncher.java`（非秘密的 launcher 源码，`/home/worker/harmonyos-signing/HapSignLauncher.java`）把口令
  **文件**读成 `byte[]` → 拷进 `char[]`（去掉行尾 CR/LF）→ 立即清零 `byte[]`，调用类型化 API
  `HapSignTool.signApp(SignAppParameters)`；调用结束在 `finally` 里清零 `char[]`。源码注释明确其目的：
  口令不经过 OS argv、进程环境、工具的 `processCmd`/Console 路径或任何日志。命令行上只出现
  `pwd-file` 的**路径**，不出现口令值。
- 相比之下 `hap-sign-tool.jar` 自己的 CLI 形态暴露 `-keyAlias/-keyPwd/-keystorePwd` 这类参数，
  走 CLI 会把口令值放进 argv——所以既有流程不用 CLI，而用 launcher 的类型化 API。
- `build-profile.json5` 的 `signingConfigs` 不是这条路：SDK 26 的
  `ohos-project-build-profile-schema.json` 里 `signingConfigs[].material` 只声明
  `storePassword / certpath / keyAlias / keyPassword / profile / signAlg / storeFile` 这些**字符串**
  字段，schema 里未见环境变量/占位符机制；而且**本仓库根本没有配置 `signingConfigs`**，所以
  `hvigor assembleHap` 这条链无法签名，只能走外置 launcher。

签名前后的既有校验（0.0.61 同口径，供探针轮复用）：①`sha256sum -c HapSignLauncher.java.sha256`；
②用 `java -jar hap-sign-tool.jar verify-profile -inFile <p7b>` 预检公开 profile（核对 bundle、
debug 类型与设备列表）；③签名后 `verify-app`（`Digest verify result: true`）；
④输出必须落在持久目录、签名前不得已存在同名文件。

签名**不是**本轮动作：本手册不代签、不代装、不读口令/私钥，也不改 `build-profile.json5`。

### 1.5 与 N2 证据轮互斥（硬性）

- 探针票据里**不得**出现 `n2_evidence` 键；探针与 N2 证据臂互斥——若 `n2Evidence` 已武装，
  `applyV6ProbeConfig` 会**跳过探针**并只打一条 `V6_PROBE|hint|n2-evidence-on`。
- 探针会在 `vpn-tun` 上引入 ULA v6 帧，N2 取证窗口会因此落 `ipv6_other` ⇒ `UNSAT`。
  探针轮**不得**与 N2 证据轮同包同轮。
- 其余诊断开关保持默认关：`diag_blocked_self`、`diag_capture_route`、`protect_probe` 等**不要**写进探针票据。

---

## 2. 探针开关与票据写法

### 2.1 开关语义（源码事实）

| 事实 | 位置/形态 |
|---|---|
| 票据键 | `v6_overlay_probe`（`N2H_V6_OVERLAY_PROBE_KEY`，`NetBirdVpnExtensionAbility.ets:445`） |
| 默认 | **false**；成员初值 `private v6OverlayProbe: boolean = false;`（`:1328`） |
| 读取 | `readDiagSwitches()`（`:4542`）在**每次 start flow 开头、构建任何 VpnConfig 之前**读一次；`readDiagSwitch`（`:5519`）只认**字面 JSON 布尔 `true`** |
| 缺席 | 关闭且**不打印**任何行（票据缺席是文档化默认，不是异常） |
| 类型错 | 关闭 + **一条** `N2H_DIAG_OPTION_IGNORED\|key=v6_overlay_probe\|reason=not-boolean\|diag=true\|is_evidence=false` |
| 一次性 | 一次性诊断：复位/重臂只在**新的 start flow**（新扩展实例）发生；VPN 已在跑时后补票据**不会生效** |
| 消费点 | `applyV6ProbeConfig`（`:5583`）在 initial 腿（`:3394`）与 recreate 腿（`:6652`）各合并一次 |

### 2.2 票据载体与路径

- 载体名：`netbird-n2h-arm`（`N2H_ARM_FILE_NAME`，`:364`）；路径＝**扩展所在进程自己的**
  `${context.filesDir}/netbird-n2h-arm`（`:4531`）。
- UIAbility 与 VpnExtensionAbility **共用同一个 filesDir**（`EntryAbility.ets` 注释与
  `n2h-arm-private-channel-fix-20260918.md` 已登记）；module 名为 `entry`，因此：
  - 沙箱路径：`/data/storage/el2/base/haps/entry/files/netbird-n2h-arm`
  - 物理路径：`/data/app/el2/<USERID>/base/cn.alfadb.netbird/haps/entry/files/netbird-n2h-arm`
    （`<USERID>` 常见为 `100`；以设备实际用户 id 为准，不要照抄）
- **写入方式（推荐，且是唯一不需要调试签名的通道）**：`aa start` 的 `--ps n2h_arm_options` 参数，
  EntryAbility 把该 JSON **原样**写进 `<filesDir>/netbird-n2h-arm`，日志只报文件名与字节数、不报正文。
- 备选：`hdc file send -b cn.alfadb.netbird …`（沙箱通道，要求**调试证书签名**且应用已启动；
  `hdc shell cat` 读不到沙箱）。两种方式写的是同一个 basename。
- 普通启动（不带 `n2h_arm_options`、也不带其它 N2 请求参数）会**删除**遗留票据并打
  `N2H_ARM_TICKET_REMOVED|file=netbird-n2h-arm|note=default-no-arm`——所以探针轮每次都必须带参数启动。

### 2.3 打开探针（复制即用）

```bash
HDC=/home/worker/harmonyos/command-line-tools/26.0.0.821/sdk/default/openharmony/toolchains/hdc

# 1) 先断开：若 VPN 正在跑，先让扩展实例退出（UI「断开」，或 force-stop 后重开）
# 2) 带诊断票据启动（建议同时关掉端点排除，见下）
"$HDC" shell aa start -b cn.alfadb.netbird -a EntryAbility \
  --ps n2h_arm_options '{"v6_overlay_probe":true,"endpoint_exclusions_enabled":false}'

# 3) 再在界面上点「连接」；扩展实例的 start flow 才读票据
```

预期日志（启动后、连接前）：

```
N2H_ARM_TICKET_WRITTEN|file=netbird-n2h-arm|bytes=<n>|note=diagnostic-only-non-secret
```

连接开始后、`create()` 之前，**恰好一条**探针配置行（initial 腿）：

```
V6_PROBE|config|addr=fdff::1/64|route=fdff:ffff::/64|v6default=0
```

`endpoint_exclusions_enabled` 的取舍（§8 R5）：探针第一阶段建议 `false`，把"v6 排除 `/128` 与
overlay `/64` 的优先级"这个未知变量去掉；但该开关默认 `true`，关掉后隧道自身的外层端点不再被 `/32`
冻结，**可能连不上**。若连接建立失败且日志显示端点解析/隧道异常，先用
`{"v6_overlay_probe":true}`（保持端点排除默认开）重跑一轮，并在报告里写明用的是哪种形态。

### 2.4 关闭探针

- 用**不带** `n2h_arm_options` 的普通启动（桌面图标冷启动，或 `aa start -b cn.alfadb.netbird -a EntryAbility`）：
  票据被删、新 start flow 复位 `v6_overlay_probe=false`。
- 只有新实例会复位；已在跑的扩展实例仍持有上一轮的开关值 ⇒ 关探针必须"停连接 → 重启应用 → 重连"。

### 2.5 一个必须知道的副作用

票据**存在即 arm 请求**（`maybeArmN2hCollector`，`:3971`）。因此探针票据也会让 N2 采集器按默认选项
arm 一次，日志会出现一条 `N2H_COLLECTOR_ARMED|…`（或 `ARM_SKIPPED` / `WAITING`）。
它是 `diag=true|is_evidence=false` 的诊断行，**不是**证据、也不改变 VpnConfig；报告里记录即可，
**不要**把它当探针结果，也不要因此加 `n2_evidence` 键。

---

## 3. 探针实际提交了什么（实现事实）

| 项 | 值 |
|---|---|
| v6 接口地址 | `fdff::1/64`（`V6_PROBE_ADDRESS` / `V6_PROBE_PREFIX_LENGTH`，`NetBirdVpnConfig.ets:1037-1038`） |
| 显式测试路由 | `fdff:ffff::/64`，gateway `fdff::1`，`hasGateway=true`，`isDefaultRoute=false`，`isExcludedRoute=false`，destination/gateway `family` 均 **2**（`:1039-1092`） |
| v6 默认路由 | **无**（首轮不加 `::/0`；`withV6ProbeConfig` 从不添加） |
| 地址数组 | `[v4 隧道地址/32, fdff::1/64]` 两条 |
| `isIPv6Accepted` | **仅在有 v6 接口地址时**置 `true`（尾插，`NetBirdVpnConfig.ets:1014`） |
| `isIPv4Accepted` | **永不写入**（沿用 SDK 默认 true 的省略形态，字节形态不变） |
| 合并范围 | initial 与 recreate **两条腿**都合入；探针地址会**替换**快照里可能带的 v6 地址，`v6Gen` 原样保留 |
| 合并顺序 | 在端点排除/隧道子网/捕获路由之后、`buildPlatformVpnConfig()` 之前 |
| 日志（每次探针会话一条配置行） | `V6_PROBE\|config\|addr=fdff::1/64\|route=fdff:ffff::/64\|v6default=0` |
| 提示行 | `V6_PROBE\|hint\|endpoint-exclusions-on`（排除开且 initial 腿）、`V6_PROBE\|hint\|n2-evidence-on`（证据臂优先，探针被跳过） |

**判读关键**：`fdff::1/64` 会让平台/内核**自动生成** `fdff::/64 dev vpn-tun` 的 connected 路由。
这条自动路由**不能**证明显式路由安装成功；显式安装只认 `fdff:ffff::/64`（它与探针地址的 `/64`
不同段，不会被自动生成掩盖）。

提交后的自报日志（`VPN_CONFIG_APPLIED` 的 v6 尾字段）：

```
VPN_CONFIG_APPLIED|requestId=…|address=<v4>/32|interface=vpn-tun|routes=<n>|defaultRoutes=<n>|excludedRoutes=<n>|dns=…|mtu=<n>|endpoint=…|v6=1|v6addr=fdff::1/64|v6gen=<g>|v6routes=<n>
```

- `v6routes` 只数**非排除**的 `family 2` 路由 ⇒ 探针轮应为 `1`（快照无 v6 overlay 时）。
- `mtu` 通常为 `1280`（`selectTunnelMtu` 的官方默认/地图值），按实际日志原文记录。
- 探针配置**没有自己的代际**：当前管理图不含 v6（H1）时 `v6gen=-1`，因此**不会**出现 `VPN_V6_RECEIPT|…` 行。
  该行缺席是**预期**，不是失败；若出现，记录 `gen=` 并核对（说明快照带了 v6 代际）。

---

## 4. 五个时间点（每点各采一次，缺一即作废）

通用只读采样（`ip` 可用时，按顺序跑；失败也要照抄退出码）：

```bash
"$HDC" shell "ip -6 addr show dev vpn-tun"
"$HDC" shell "ip -6 route show table all"
"$HDC" shell "ip -6 rule"
"$HDC" shell "ip -6 route show default"
"$HDC" shell "ip addr show dev vpn-tun"      # v4 侧同时留证
```

兜底（`ip` 不存在或报错时；`/proc` 只是**部分**证据，**不能替代**策略规则核验）：

```bash
"$HDC" shell "cat /proc/net/if_inet6"
"$HDC" shell "cat /proc/net/ipv6_route"
"$HDC" shell "cat /proc/net/ipv6_route | wc -l"
```

能力探测（整轮一次）：

```bash
"$HDC" shell "which ip ifconfig; ip -V 2>&1 | head -1"
```

hilog（每点采一次，落到单独文件）：

```bash
"$HDC" shell hilog -x > /tmp/hilog-T2.txt
grep -E 'A02900|NetBirdVpn|V6_PROBE|VPN_CONFIG_APPLIED|VPN_CREATE_|VPN_V6_RECEIPT|VPN_RECREATE_|connector: state ->' /tmp/hilog-T2.txt \
  | tail -200
```

> `hilog -x` 会先**回放持久化历史缓冲**（曾出现 11-15 的 init 日志）。统计/引用必须按**采集时间窗**
> 过滤，不能数整份文件——这是 0.0.61 发布记录里已登记的观测口径。

持久化日志备选（`hdc shell` 读不到沙箱；需调试签名且应用已启动）：

```bash
"$HDC" file recv -b cn.alfadb.netbird \
  ./data/storage/el2/base/haps/entry/files/netbird-vpn.log /tmp/vpn-T2.log
```

### T0 —— 断开态（VPN 未启动）

- 前置：应用已安装但**未连接**；若上一轮刚跑过，先按 §5 清理并等 ≥10 s。
- 采：通用采样 + 兜底（至少 `if_inet6`/`ipv6_route` 各一份）。
- 记录：设备是否有物理 v6 默认路由、`ip -6 rule` 的初始规则集、是否已有 `vpn-tun`（应为无）。

### T1 —— 已连 IPv4、探针关（对照组）

- 动作：无票据普通启动 → UI 连接 → 等 `connector: state -> connected`（或 UI「已连接」）。
- 采：通用采样 + hilog。
- 判：`vpn-tun` 上**不应**出现 `fdff::1/64` 或 `fdff:ffff::/64`；`ip -6 route show default`
  应仍指向物理接口（或不存在）。
- 记录：`VPN_CONFIG_APPLIED` 的**无 v6 尾字段**形态（`…|endpoint=…` 到此为止）、`VPN_CREATE_RESOLVED|…|accepted=true`、
  以及 v4 侧 `ip addr show dev vpn-tun` 的 `100.x/32` 与 MTU。

### T2 —— 探针态

- 动作：按 §2.3 带票据启动 → UI 连接。
- 采：`create` 成功后 **5 s 内**采一次；**另在 ~30 s、~2 min 各采一次**（连接建立后可能发生一次
  N8 受控重建，第二次采样才能覆盖重建后的表）。
- 采：通用采样 + hilog（必须包含 `V6_PROBE|config`、`VPN_CONFIG_APPLIED`、`VPN_CREATE_*`）。
- 同时验 IPv4 未被 v6 打坏：`ip addr show dev vpn-tun`（`100.x/32` 仍在）、UI 状态仍 `connected`。

### T3 —— 拆除后（destroy 且系统清理后）

- 动作：UI「断开」；等 `connector: state -> disconnected` 且扩展 teardown 完成；再等 ≥10 s。
- 采：通用采样 + `ip link show vpn-tun`（应报 no such device）+ hilog（找 `VPN_RECREATE_TUN_RELEASE` 等）。
- 判：`fdff::1/64`、`fdff:ffff::/64`、VPN 规则、v6 默认路由**全部**应消失。

### T4 —— 恢复 IPv4 原配置

- 动作：**无票据**普通启动 → 连接。
- 采：通用采样（含 v4 侧 `ip addr show dev vpn-tun`）+ hilog。
- 判：与 T1 逐项对比，**新增/消失项应为空**；IPv4 正常（`100.x/32`、连接态、可选 ping 一个 overlay peer）。
- 若 T4 ≠ T1 ⇒ 恢复未完成，按 §5 处理，不得宣称本轮通过。

---

## 5. 清理与恢复（失败或结束都照此顺序）

顺序来自 §3.7，**不可合并、不可跳步**：

1. **关探针**：无票据重启应用（票据删除，`N2H_ARM_TICKET_REMOVED|…|note=default-no-arm`）；
   新实例的 start flow 复位 `v6_overlay_probe=false`，其后的连接不再出现 `V6_PROBE|config`。
   （票据只在实例启动时读一次，所以必须先断开旧连接、让新实例接管。）
2. **停用该代 IPv6**：在 UI「断开」该连接（不保留任何 v6 字段/路由的半配置）。
3. **先释放 core TUN dup**：应用自身的重建路径会在 `destroy()` 之前调 `connector_tun_release()`
   （日志 `VPN_RECREATE_TUN_RELEASE|requestId=…|attempt=1|result=ok|released=true|dup=<fd>|deviceUp=…`）；
   正常停止路径走 `onDestroy → core.connector_stop`（核心设备销毁即释放它持有的 dup）。
   操作者不需要、也不应手工调 native。
4. **销毁该代连接**：`connection.destroy()` 由应用完成（raw TUN fd 的唯一 owner）。正常停止时
   `connector_stop` 丢弃核心侧的连接句柄，`WgDevice` 的 `Drop`（`client/core/src/wg_device.rs:3943`）
   关闭它持有的 TUN dup。确认
   `ip link show vpn-tun` 已无该接口。
5. **等系统清理**：≥10 s（旧 vpn-tun 的 netdev 移除、VPN 槽位释放有延迟）。
6. **复核无残留**：`fdff::1/64`、`fdff:ffff::/64`、VPN 策略规则、v6 默认路由均应为 0；
   与 T0 对比。
7. **原配置重建并验证 IPv4**：无票据启动 → 连接 → 与 T1 对比（差异应为空），IPv4 正常。

**无法核清或恢复失败 ⇒ 报告"明确失败"并停测**，不得猜、不得把半恢复状态当通过。

---

## 6. 判读表（三件事分开判；`create` 成功永远不算通过）

| # | 观测 | 判定 | 处置 |
|---|---|---|---|
| 1 | T1（探针关）就出现 `fdff::1/64` 或 `fdff:ffff::/64` | **对照组被污染** | 本轮作废；先查是否残留票据/残留配置 |
| 2 | 票据为 `true` 但日志无 `V6_PROBE\|config` | **开关未生效**（实例已跑/票据没读到） | 本轮作废；停连接→重启→重连后再来 |
| 3 | `N2H_DIAG_OPTION_IGNORED\|key=v6_overlay_probe\|reason=not-boolean` | 票据值不是布尔 | 本轮作废；改成 `true`（不带引号）重来 |
| 4 | `VPN_CREATE_REJECTED\|…\|phase=create\|summary=…`，summary 含 `401` / `invalid ip address` | **整包被拒**（平台按字段解析拒绝整个 VpnConfig） | 原样记录 summary；按第 5 行看是否已自动回退；**不得**原形态重试 |
| 5 | `VPN_CREATE_V6_REJECTED_FALLBACK\|…\|had_v6=1` 随后 `VPN_RECREATE_RESOLVED\|…\|had_v6=0` | **自动整体回退 v4-only 成立**（记录点） | 继续采 T3/T4；判"v6 形态不被接受 + v4 已恢复" |
| 6 | `VPN_CREATE_V4_FALLBACK_FAILED\|…\|reason=<stage>` | **v4 也建不起来** | 明确失败、立即停测（不得让设备停在半活状态） |
| 7 | `VPN_CREATE_RESOLVED\|…\|accepted=true`，但 `ip -6 addr show dev vpn-tun` **无** `fdff::1/64` | **地址未落地（静默忽略）** | 记录平台"接受但不落 v6"；判地址不支持 |
| 8 | 地址已落地，但 `ip -6 route show table all` **无** `fdff:ffff::/64 dev vpn-tun` | **路由被忽略**（最关键的坑） | 记录；判"地址通、路由不通"，`create` 成功不算数 |
| 9 | 只看到 `fdff::/64 dev vpn-tun`（connected） | **自动生成，不是显式安装** | 不计为成功；以 `fdff:ffff::/64` 为准 |
| 10 | `fdff:ffff::/64` 出现在任一表 | **显式路由安装成功** | 记录表名 / ifindex / metric / 网关；仍需看第 11 行 |
| 11 | `ip -6 route show default` 仍指向物理接口 | **默认路由未被接管（本轮预期）** | 属"v6 泄漏"预期（§8 R4），记为具名决定，不判失败 |
| 12 | `ip -6 route show default` 指向 `vpn-tun`，或 `ip -6 rule` 新增把 v6 默认流量导入 VPN 表的规则 | **默认路由被接管（危险）** | 立即停测并断开：S4 能力位未开、core 侧 v6 承载未启用，等于自造黑洞 |
| 13 | `ip -6 rule` 新增 VPN 规则但无对应 `::/0` 路由 | **未捕获**（规则存在 ≠ 流量被导） | 记录；不据此判"v6 已进隧道" |
| 14 | 出现 `VPN_V6_RECEIPT\|…\|gen=<g>\|ok=…\|accepted=…` | 快照带了 v6 代际（探针本身应为 `v6gen=-1`、无此行） | 记录 gen/ok/accepted；不当探针成功证据 |
| 15 | 地址落地 + `fdff:ffff::/64` 进表 + 默认未接管 + IPv4 正常 | **本轮探针三件事全部成立** | 按 §7 贴回；结论仅作工程判断，不签发 AUTH/verdict |
| 16 | T3/T4 仍有 `fdff` 地址/路由/规则，或 T4 ≠ T1 | **清理/恢复失败** | 明确失败并停测 |

补充判据（与上表并用）：

- **IPv4 必须同时成立**：探针轮要另验 v4 连通（`100.x/32` 在、连接态、可选 ping overlay peer），
  证明"加 v6 没打坏 v4"。
- `VPN_RECREATE_RESOLVED` 是 recreate 腿的接受锚点；`had_v6=0` 表示该腿是 v4-only（回退腿）。
- 应用侧自报（`create` 回执、`VPN_CONFIG_APPLIED` 计数、core 入向计数）**都不能**证明
  "该代必需的 v6 地址/路由/规则已装齐"；外部实读才是判据。

---

## 7. 输出贴回模板（把下面整块填好贴回）

```text
轮次: V6PROBE-<YYYYMMDD>-<序号>
设备: <型号> / UDID 前 8 位 / 系统版本
应用: <versionName> / HAP sha256=<…> / N2H_BUILD_SHA256=<…>
网络: <Wi-Fi/蜂窝/双栈> 物理 v6: <有/无/未知>
票据: {"v6_overlay_probe":true}  # 或加 "endpoint_exclusions_enabled":false
工具: ip=<可用/不可用>  兜底=/proc

[T0 断开态] <时间>
<ip -6 addr show dev vpn-tun 原文 + 退出码>
<ip -6 route show table all 原文>
<ip -6 rule 原文>
<ip -6 route show default 原文>
<if_inet6 / ipv6_route 兜底原文>

[T1 已连 IPv4（探针关）] <时间>
<同上五项>
<VPN_CONFIG_APPLIED 原文>
<VPN_CREATE_RESOLVED 原文>

[T2 探针态] <时间 + 距 create 秒数>
<同上五项>
<V6_PROBE|config 原文>
<VPN_CONFIG_APPLIED 原文（含 v6=1|v6addr|v6gen|v6routes）>
<VPN_CREATE_RESOLVED / VPN_CREATE_REJECTED 原文>
<VPN_CREATE_V6_REJECTED_FALLBACK / VPN_RECREATE_RESOLVED 原文（如有）>
<30 s / 2 min 复采：fdff:ffff::/64 是否仍在，表是否变化>

[T3 拆除后] <时间>
<同上五项 + ip link show vpn-tun 原文>
<VPN_RECREATE_TUN_RELEASE / connector: state -> disconnected 原文>

[T4 恢复 IPv4] <时间>
<同上五项>
<与 T1 的差异清单（应为空）>

判读: <按 §6 表逐行写：行号 → 结论 → 证据行>
清理确认: fdff 地址=<0/…> 显式路由=<0/…> 规则=<0/…> v6 默认路由=<未接管/…> IPv4=<正常/…>
异常与备注: <原样贴错误行；不要改写>
```

---

## 8. 已知风险

| # | 风险 | 概率/后果 | 本手册的应对 |
|---|---|---|---|
| R1 | **平台拒绝混合 family（v4+v6 同包）** | 未知 / VPN **整包建不起来** | 独立开关 + 失败即 `VPN_CREATE_V6_REJECTED_FALLBACK` 自动回退；判读第 4/5/6 行 |
| R2 | **v6 路由被静默忽略** | 中 / 高（会误判"v6 通了"） | 只认 `ip -6 route show table all` 实读；`create` 成功不算通过；显式路由只认 `fdff:ffff::/64` |
| R3 | **`isIPv6Accepted: true` 副作用不可知** | 未知 / 高 | 首轮不写 `::/0`；只观察 `ip -6 rule` 与 v6 默认路由是否被改；被接管立即停测 |
| R4 | **v6 泄漏（不声明 `::/0` 时几乎必然）** | 高 / 预期 | 写成**具名预期**：设备 v6 仍走物理网络；记录物理出口观测，不判失败 |
| R5 | **v6 排除 `/128` 与 overlay `/64` 优先级未知** | 中 / 中 | 第一阶段建议 `endpoint_exclusions_enabled=false` 去变量；连不上则回默认重跑并注明（§2.3） |
| R6 | `fdff::/64` 的 connected 路由自动生成 | 高 / 误判 | 判读第 9/10 行：显式安装只看 `fdff:ffff::/64` |
| R7 | **污染 N2 证据窗口** | 中 / 中 | 探针轮与 N2 证据轮**不同包不同轮**；票据不含 `n2_evidence` |
| R8 | **设备 toybox 可能没有 `ip`** | 中 / 低 | `/proc/net/if_inet6`、`/proc/net/ipv6_route` 兜底；但**规则核验无法用 `/proc` 替代** |
| R9 | `hilog -x` 回放历史缓冲 | 高 / 误统计 | 按采集时间窗过滤；每点单独落文件 |
| R10 | 缺基线/对照 | 高 / 判据失效 | T0、T1 强制前置；缺一即本轮作废 |
| R11 | 探针包为 unsigned、profile 绑定设备 | — | 先按 §1.4 签名；换设备须新申请 profile |
| R12 | 票据存在即 arm N2 采集器（副作用） | 确定 / 低 | 预期一条 `N2H_COLLECTOR_*`；`diag=true\|is_evidence=false`，不作证据 |
| R13 | 连接建立后可能发生一次 N8 受控重建 | 中 / 误判 | T2 在 5 s、30 s、2 min 各采一次，看路由是否被重建带掉 |
| R14 | `run-v6-overlay.mts` 让 selfcheck 从 56 个变 57 个 | 确定 / 低 | 逐文件计数；本轮 57/57 exit 0 |

---

## 9. 本手册不覆盖的边界

- 不加 `::/0`、不验证 v6 默认路由接管后的承载能力（那是第二轮单一增量变量，需另行授权）。
- 不做生产自动试开：在"壳层把系统实读回传 core"的通道落地并验收前，S4 自动启用保持禁用。
- 不改服务端、不改现有开关默认值、不新增日志锚点。
- 探针结果不能作为门证据、不能签发 AUTH、不能替代 N2/E4 判据。

---

## 10. AUTH 命令清单（待用户回读确认）

> **状态：候选 AUTH 清单，用户逐条回读确认前不构成授权，不得执行。**
> 本清单把 §4 的五个时间点与 §5 的清理顺序整理成逐条可核对的命令，每条标注**时间点**与**是否只读**。
> 依据 §3.7：`ip -6 …` 这类只读命令目前不在任何既有 AUTH 里，须另行纳入 AUTH 并回读确认。

约定：

- `HDC=<CLT>/sdk/default/openharmony/toolchains/hdc`，`<CLT>` = `/home/worker/harmonyos/command-line-tools/26.0.0.821`；
  `<T>` = 该时间点标签（`T0`…`T4`），落到 `/tmp/hilog-<T>.txt`。
- 标记含义：**[只读]** 不改设备/应用状态；**[写·票据]** 只写应用私有诊断票据；**[写·人工]** 需人工在界面点击；
  **[等待]** 无命令，按给定时长等待。
- `hdc shell "…"` 全部是**设备侧只读**；唯一的写命令是 §10.3 的带票据 `aa start`。
- 本清单**不含**签名、安装、卸载、`bm`、文件投递与任何 `hdc file send`。

### 10.0 公共只读块（F/H 两组，供各时间点复用）

**F 组：`ip` 不可用时的 `/proc` 兜底（部分证据，不能替代策略规则核验）**

| 编号 | 命令 | 属性 |
|---|---|---|
| F1 | `"$HDC" shell "cat /proc/net/if_inet6"` | [只读] |
| F2 | `"$HDC" shell "cat /proc/net/ipv6_route"` | [只读] |
| F3 | `"$HDC" shell "cat /proc/net/ipv6_route \| wc -l"` | [只读] |

**H 组：hilog 采集（每时间点一次）**

| 编号 | 命令 | 属性 |
|---|---|---|
| H1 | `"$HDC" shell hilog -x > /tmp/hilog-<T>.txt` | [只读] |
| H2 | `grep -E 'A02900\|NetBirdVpn\|V6_PROBE\|VPN_CONFIG_APPLIED\|VPN_CREATE_\|VPN_V6_RECEIPT\|VPN_RECREATE_\|connector: state ->' /tmp/hilog-<T>.txt \| tail -200` | [只读]（host 侧过滤；`hilog -x` 会回放历史缓冲，必须按采集时间窗统计） |

**可选：持久化应用日志（需调试签名且应用已启动；`hdc shell` 读不到沙箱）**

| 编号 | 命令 | 属性 |
|---|---|---|
| P1 | `"$HDC" file recv -b cn.alfadb.netbird ./data/storage/el2/base/haps/entry/files/netbird-vpn.log /tmp/vpn-<T>.log` | [只读·可选] |

### 10.1 T0 —— 断开态（VPN 未启动）

| 编号 | 时间点 | 命令 | 属性 |
|---|---|---|---|
| T0-0 | 整轮一次 | `"$HDC" list targets -v` | [只读] |
| T0-1 | T0 | `"$HDC" shell "ip -6 addr show dev vpn-tun"` | [只读] |
| T0-2 | T0 | `"$HDC" shell "ip -6 route show table all"` | [只读] |
| T0-3 | T0 | `"$HDC" shell "ip -6 rule"` | [只读] |
| T0-4 | T0 | `"$HDC" shell "ip -6 route show default"` | [只读] |
| T0-5 | T0 | `"$HDC" shell "ip addr show dev vpn-tun"` | [只读] |
| T0-6 | T0 | F1–F3（仅当 `ip` 不可用时） | [只读] |
| T0-7 | T0 | H1、H2 | [只读] |

### 10.2 T1 —— 已连 IPv4、探针关（对照组）

| 编号 | 时间点 | 命令 | 属性 |
|---|---|---|---|
| T1-0 | T1 前 | 无票据普通启动 → 界面点「连接」（或 `"$HDC" shell aa start -b cn.alfadb.netbird -a EntryAbility`） | [写·人工] |
| T1-1 | T1 | `"$HDC" shell "ip -6 addr show dev vpn-tun"` | [只读] |
| T1-2 | T1 | `"$HDC" shell "ip -6 route show table all"` | [只读] |
| T1-3 | T1 | `"$HDC" shell "ip -6 rule"` | [只读] |
| T1-4 | T1 | `"$HDC" shell "ip -6 route show default"` | [只读] |
| T1-5 | T1 | `"$HDC" shell "ip addr show dev vpn-tun"` | [只读] |
| T1-6 | T1 | F1–F3（仅当 `ip` 不可用时） | [只读] |
| T1-7 | T1 | H1、H2、P1 | [只读] |

### 10.3 T2 —— 探针态

| 编号 | 时间点 | 命令 | 属性 |
|---|---|---|---|
| T2-0 | T2 前 | `"$HDC" shell aa start -b cn.alfadb.netbird -a EntryAbility --ps n2h_arm_options '{"v6_overlay_probe":true}'`，随后界面点「连接」 | **[写·票据]**（只写应用私有 `netbird-n2h-arm`；可选加 `"endpoint_exclusions_enabled":false`，见 §2.3） |
| T2-1 | create 后 ≤5 s | `"$HDC" shell "ip -6 addr show dev vpn-tun"` | [只读] |
| T2-2 | 同上 | `"$HDC" shell "ip -6 route show table all"` | [只读] |
| T2-3 | 同上 | `"$HDC" shell "ip -6 rule"` | [只读] |
| T2-4 | 同上 | `"$HDC" shell "ip -6 route show default"` | [只读] |
| T2-5 | 同上 | `"$HDC" shell "ip addr show dev vpn-tun"` | [只读] |
| T2-6 | ~30 s | 重跑 T2-1 … T2-5 | [只读] |
| T2-7 | ~2 min | 重跑 T2-1 … T2-5（覆盖 N8 受控重建后的表） | [只读] |
| T2-8 | T2 | F1–F3（仅当 `ip` 不可用时） | [只读] |
| T2-9 | T2 | H1、H2、P1 | [只读] |

### 10.4 T3 —— 拆除后（destroy 且系统清理后）

| 编号 | 时间点 | 命令 | 属性 |
|---|---|---|---|
| T3-0 | T3 前 | 界面点「断开」，等 `connector: state -> disconnected` 且扩展 teardown 完成 | [写·人工] |
| T3-1 | 清理后 ≥10 s | `"$HDC" shell "ip link show vpn-tun"`（应报 no such device） | [只读] |
| T3-2 | T3 | `"$HDC" shell "ip -6 addr show dev vpn-tun"` | [只读] |
| T3-3 | T3 | `"$HDC" shell "ip -6 route show table all"` | [只读] |
| T3-4 | T3 | `"$HDC" shell "ip -6 rule"` | [只读] |
| T3-5 | T3 | `"$HDC" shell "ip -6 route show default"` | [只读] |
| T3-6 | T3 | `"$HDC" shell "ip addr show dev vpn-tun"` | [只读] |
| T3-7 | T3 | F1–F3（仅当 `ip` 不可用时） | [只读] |
| T3-8 | T3 | H1、H2、P1 | [只读] |

### 10.5 T4 —— 恢复 IPv4 原配置

| 编号 | 时间点 | 命令 | 属性 |
|---|---|---|---|
| T4-0 | T4 前 | 无票据普通启动 → 界面点「连接」 | [写·人工] |
| T4-1 | T4 | `"$HDC" shell "ip -6 addr show dev vpn-tun"` | [只读] |
| T4-2 | T4 | `"$HDC" shell "ip -6 route show table all"` | [只读] |
| T4-3 | T4 | `"$HDC" shell "ip -6 rule"` | [只读] |
| T4-4 | T4 | `"$HDC" shell "ip -6 route show default"` | [只读] |
| T4-5 | T4 | `"$HDC" shell "ip addr show dev vpn-tun"` | [只读] |
| T4-6 | T4 | 与 T1 输出逐项比对（host 侧 diff，无设备命令） | [只读] |
| T4-7 | T4 | F1–F3（仅当 `ip` 不可用时） | [只读] |
| T4-8 | T4 | H1、H2、P1 | [只读] |

### 10.6 §5 清理顺序（逐条）

| 编号 | 步骤 | 命令 / 动作 | 属性 |
|---|---|---|---|
| CL-1 | 关探针 | 无票据重启应用：`"$HDC" shell aa start -b cn.alfadb.netbird -a EntryAbility`（或桌面图标冷启动）；验证 `H2` 出现 `N2H_ARM_TICKET_REMOVED` | [写·人工] + [只读] |
| CL-2 | 停用该代 IPv6 | 界面点「断开」 | [写·人工] |
| CL-3 | 先释放 core TUN dup | 无手工命令；观测 `H2` 是否出现 `VPN_RECREATE_TUN_RELEASE`（`released=true`/`dup=<fd>`） | [只读] |
| CL-4 | 销毁该代连接 | `"$HDC" shell "ip link show vpn-tun"`（应报 no such device） | [只读] |
| CL-5 | 等系统清理 | 等待 ≥10 s | [等待] |
| CL-6 | 复核无残留 | 重跑 T3-2 … T3-6（`fdff` 地址/路由/规则/默认路由均应为 0） | [只读] |
| CL-7 | 原配置重建并验证 IPv4 | 无票据启动 → 连接 → 重跑 T4-1 … T4-6（与 T1 差异应为空） | [写·人工] + [只读] |

> 任何一步不可核清或恢复失败 ⇒ 按 §5 末条：报告明确失败并停测（不得猜、不得把半恢复当通过）。

### 10.7 本轮已签出的探针包（2026-12-03 23:05；对 §0.3 / §1.4 的补充记录）

> 本节是**追加记录**，不改变上面的命令清单；它**取代** §0.3 与 §1.4 中"仍未签名 / 签名不是本轮动作"的
> 状态描述。用户已明确授权代签，按 §1.4 的既有流程（外置 launcher + `hap-sign-tool.jar`、手机 ACL
> profile）执行；**未安装、未 hdc**。

| 项 | 值 |
|---|---|
| 输入 unsigned HAP | `client/entry/build/default/outputs/default/entry-default-unsigned.hap`，sha256 `6635090aa4fa938f820df546635a537f6d7ac68096a27ac840ef1a31ad978ef0`（签名前已核对一致） |
| 输出 signed HAP | `artifacts/ipv6-probe-20261203/sign-work/netbird-0.0.61-ipv6-probe-signed.hap`，**8,175,672 B**，sha256 `675dc962cf84205de1820ec91844e996c81067888e1412e509dabb26bb01a5d7`，mtime 2026-12-03 23:05 |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 | 内嵌 profile 与源 `NetBird HarmonyOS Debug ACL.p7b` 经 `cmp` **逐字节一致** |
| 包完整性 | `unzip -t` rc 0（`No errors detected`） |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` sha256 `4bfe114bb7b0c17a48312e9b4e119833353c38175a5d051f9505251c8af2f444`（与 unsigned 一致） |
| 成员差异 | 签名工具额外写入一个 `.pages.info` 成员（0.0.61 的两个签名包同样如此，属既有行为） |

日志（只登记路径与状态，不含秘密）：`artifacts/ipv6-probe-20261203/sign-work/` 下的
`sign.log`、`javac.log`、`verify-app.log`、`verify-profile.log`、`unzip-t.log`。
`sign.log` 13 行、最长 141 字符、错误/失败词 0 条、**口令值匹配行数 0**（以口令文件作匹配模式文件统计，
全程未回显口令）。签名包只绑定当前手机 profile 的设备 UDID，**换设备须重新申请 profile**（§1.4）。

---

## 11. S4 试开包构建记录（2026-12-04）

> 性质：S4 的**构建/验收记录**与试开入口索引；不是 AUTH，不改变 §10 清单，也不构成生产启用。
> 本轮只做构建与验证：**未签名、未安装、未 hdc、未改源码**。

### 11.1 构建与验收结果（2026-12-04 03:11–03:18）

| 项 | 结果 |
|---|---|
| Rust 全量测试 | `cargo test --offline --locked`（host env：`CARGO_HOME`/`RUSTUP_HOME` 取 `~/rust`，`CARGO_TARGET_DIR=/home/worker/n2h-kit/cargo-target-0034`）：**63 个 test target、1409 passed / 0 failed / 5 ignored**，exit 0 |
| OHOS 构建 | `DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh`（**不带** `CARGO_TARGET_DIR`）：**exit 0** |
| `CompileArkTS` | **22 s 779 ms，0 条 ArkTS error**；113 条 ArkTS WARN（既有 `getContext` 弃用类等，与 S3 同族） |
| hvigor | **BUILD SUCCESSFUL in 28 s 27 ms**（33 tasks：20 executed / 13 up-to-date） |
| core 交叉编译 | 真实重编 `Finished release profile … in 29.25s`：`libnetbird_core.so` **9,776,560 B**，sha256 `4a74c9555b665cfac4c2ddb70fbc85fc87f1aa7195e7683ea2deb94200216ff1`；`N2H_BUILD_SHA256=f6e162033f4971c01b7ebf832827f1639af539edc33819399f4b6db41825a98b`；6 条既有 warning |
| unsigned HAP | `client/entry/build/default/outputs/default/entry-default-unsigned.hap`，**7,864,682 B**，sha256 `4f52be7231d4dabec31aa52dc32071497b0029673536359bc4e0f1ec01b609a6`，mtime `2026-12-04 03:14:24.053 +08:00` |
| 包内 `.so` | `libs/arm64-v8a/libnetbird_core.so` 成员 sha256 `8673c82fdb579097944bc468a0cb783e159f755a74b2debfe7b9be3e5599690f`（llvm-strip 后 7,863,406 B 包内合计 10 个成员） |
| `pack.info` | apiVersion target=26 / compatible=26 / Release；version 61 / 0.0.61；deviceType `phone`+`2in1` |
| build.sh 校验 | 5 条 `VERIFY OK` 全过：成员存在、sha 与 strip 后一致、`ELF64 ET_DYN AArch64`、apiVersion 26、版本号与两处 json5 一致 |
| 签名状态 | **未签名**：HAP 内 10 个成员、无 `META-INF`/签名块；试开前需按 §1.4 另签**这份新包**并另起文件名 |
| 旧探针包 | **未动**：`artifacts/ipv6-probe-20261203/sign-work/netbird-0.0.61-ipv6-probe-signed.hap` 仍为 8,175,672 B、sha256 `675dc962…`；本轮 unsigned 包 sha `4f52be72…` **与之不同**（也与上一轮 unsigned 的 `6635090a…` 不同，符合 S4 的 core/ArkTS 改动） |

### 11.2 selfcheck（58 个 `run-*.mts`）

- **第二轮全量复跑：58/58 rc=0、0 failed**，各文件自报计数合计 **4030**；`run-exclusion-generation.mts` 由 S3 的 498 增至 **499**，S4 新增 `run-v6-selfcheck.mts`（67 条 ok）为第 58 个文件。
- 第一轮全量扫描出现过 **1 个 flake**：`run-route-request.mts` rc=1（60 passed / 2 failed），失败的是同一对断言——「同尺寸原地重写 + 把记录的整秒 mtime 伪造回去后仍应暴露新 id」与「该次必须真实读两次（两次 open）」。
  - 复跑统计：该文件单独跑 **10 次，7 次通过、3 次失败**（同样的两行断言）；随后第二轮全量扫描通过。
  - 归因：`NetBirdRouteRequestStore.ets`（**本工作区未修改**，仍是 HEAD 版本）的身份探针是 `ino+size+mtime+ctime(+ns 戳)`；用例刻意把 mtime 伪造回同一整秒，只靠 ctime 区分，而 ctime 在同一秒内无法区分同尺寸的原地重写 ⇒ **秒级时钟边界的既有 flake**，与 S4 改动无关（store 与 `run-route-request.mts` 均不在本轮 diff 内）。
  - 建议（不在本轮范围）：该用例应按「跨秒后重跑」或显式推进 ctime 的方式消除边界依赖，或让探针在 ns 戳不可用时保守地真实读取。

### 11.3 S4 新增 native 导出（NAPI）

| 导出 | 语义 | 位置 |
|---|---|---|
| `connectorSetDisableIpv6(enabled: boolean)` | `enabled` 就是核心的 `disable_ipv6` 值（**true = 关闭**；缺参默认 `true`，即安全侧）。无活连接回 `{"ok":true}`；在活连接上开启 v6 回 `{"ok":true,"reconnect_required":true}`（核心**不会**在运行中的连接上直接起双栈，只有重连/新 start 才会）；关闭时核心撤能力、退役该代、把活快照压成 v4-only 并抬一次平台 `required`。 | 注册 `client/core/src/napi.rs:346`；实现 `:2236`；核心入口 `crate::connector::connector_set_disable_ipv6_json`；配置字段 `client/core/src/config.rs:279`（`disable_ipv6`，JSON 默认 true = 关） |
| `connectorV6NoRoute()` | 回 `{"dst": <IPv6 文本或 null>, "count": <n>}`，**只有** v6 代 Active 且该代发生过 v6 no-route 丢包时才有值，否则 `null/0`；是 S4「捕获自检」的读回面。 | 注册 `napi.rs:347`；实现 `:2244`；核心入口 `crate::connector::connector_v6_no_route_json` |

ArkTS 桥与消费链：

| 层 | 位置 | 要点 |
|---|---|---|
| 桥接封装 | `client/entry/src/main/ets/vpnextensionability/NetBirdConnector.ets:2100`（`connectorSetDisableIpv6`）、`:2121`（`connectorV6NoRoute`） | 防御式：缺导出/平台抛异常/文档不可解析一律返回 `null`（"没有这个导出"），不碰 v4 路径 |
| VPE 门铃轮询 | `NetBirdVpnExtensionAbility.ets:8717` `maybePollV6SwitchRequest()`，调用点 `:7590`，随既有 **500 ms** route-apply mailbox tick，不新增定时器 | 保留文档（不 unlink），busy latch 防重入；recreate 中或代未 settle 时**不消费**，下一 tick 重读 |
| 读取与调用 | `:8742` 读 `readIpv6SwitchRequest` → `:8770` `disableIpv6 = !enabled` → `:8778` 调 `connectorSetDisableIpv6` | 跨 server / 超过 30 s 的旧请求不重放；`.so` 缺导出时记 `VPN_V6_SWITCH\|…\|result=unavailable` |
| 捕获自检 | `NetBirdV6SelfCheck.ets`（`connectorV6NoRoute()` 每 200 ms 轮询，单路由上限 2 s） | 日志锚 `VPN_V6_SELFCHECK\|…`；`no-route-probe-unavailable` 表示 .so 缺该导出，不代表隧道行为 |

### 11.4 新 UI 开关入口（设置页）

| 项 | 位置 |
|---|---|
| 设置页渲染点 | `client/entry/src/main/ets/pages/Index.ets:7169` `this.ipv6SwitchCard()`（在「后台保活（实验）」卡片之后，前面是 `this.sectionTitle('IPv6（实验性）')`） |
| 卡片 builder | `Index.ets:9093`（标题「IPv6（实验性）」，含 D5 具名说明与 `状态：…` 行） |
| 开关控件 | `Index.ets:9107` `Toggle({ type: ToggleType.Switch, isOn: this.ipv6OverlayEnabled })`；`onChange` 仅真实变化时调 `onIpv6OverlayToggle`（`:9114`） |
| 页面状态与读写 | `@State ipv6OverlayEnabled`（`:1988`，默认 false）；`loadIpv6OverlaySwitch`（`:2954`）、`saveIpv6OverlayEnabled`（`:2967`） |
| 切换处理 | `onIpv6OverlayToggle`（`:2965`）：先持久化，再在有活会话时写门铃请求（`:2977` `writeIpv6SwitchRequest`） |
| 状态文案 | `ipv6StatusText()`（`:2999`）：如「已启用（连接后生效）」「关」；另有 `ipv6PendingNote()` 提示需重连 |
| 持久化文档 | `NetBirdIpv6Store.ets`：`netbird-ipv6-overlay.json`（`{"v":1,"enabled":false}`，**默认关**）与 `netbird-ipv6-switch-request.json`（UI→VPE 门铃，30 s 新鲜度，过期不重放） |

### 11.5 试开时的操作要点（不构成 AUTH）

1. 开关**默认关**；UI 路径：设置页 →「IPv6（实验性）」→ 打开。等价命令行不可用（该开关是应用私有状态，没有 `hdc` 写入通道）。
2. **运行时打开**（已连接）：核心回 `reconnect_required=true`，壳层不会自动断开；需手动「断开 → 重连」，新连接才双栈。
3. **运行时关闭**：核心撤能力并退役该代，壳层用既有受控重建把平台配置压回 v4-only；观测 `VPN_V6_SWITCH|…|phase=apply|enabled=false`。
4. **捕获自检**只在 v6 代 Active 时有值；自检 `no-route-probe-unavailable` 说明 `.so` 缺导出，不能当作隧道结论。
5. 本轮 unsigned 包（`4f52be72…`）需先按 §1.4 签名才可装；**不要覆盖** §10.7 的旧探针包（`675dc962…`），另起文件名。
6. 上机观测与判读仍按 §10 清单（待回读确认）与 §6 判读表；S4 的真机互通矩阵（同账号双 peer、真实子网、受控 `::/0`、关开关、服务端撤回）属 §3.6.1，需另行授权。

---

## 12. S4 试开包签名与安装（2026-12-04）

> 用户决定「现在试开：代签 + 安装 + 用户自己开开关」。本轮只做**签名与安装**；
> **未启动应用、未点任何 UI、未写任何票据**。口令/私钥全程只经路径，未打印、未回显。

### 12.1 代签结果

| 项 | 值 |
|---|---|
| 输入 unsigned HAP | `client/entry/build/default/outputs/default/entry-default-unsigned.hap`，**7,864,682 B**，sha256 `4f52be7231d4dabec31aa52dc32071497b0029673536359bc4e0f1ec01b609a6`（签名前核对一致） |
| launcher 校验 | `sha256sum -c HapSignLauncher.java.sha256` → `HapSignLauncher.java: OK`，rc 0 |
| launcher 现编译 | `javac -proc:none` rc 0，`javac.log` 0 行 |
| 签名 | rc 0；手机 ACL profile；`KEY_ALIAS=netbird-harmonyos`、`COMPATIBLE_VERSION=26` |
| 输出 HAP | `artifacts/ipv6-trial-20261204/sign-work/netbird-0.0.61-ipv6-s4-trial-signed.hap` |
| 大小 / sha256 | **7,973,929 B** / **`1a1e548aeb1d18da122eb337b7b34f50d493092e9b92546f4c703b7d22ba3ab4`** |
| 签名时间 | 2026-12-04 06:24:06.686 +08:00 |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 | 内嵌 profile 与源 `ACL.p7b` 经 `cmp` **逐字节一致**（rc 0） |
| 包完整性 | `unzip -t` rc 0 |
| 成员 | 11 个（10 个原始成员 + 签名工具写入的 `.pages.info`）；包内 `.so` 成员 sha256 `8673c82f…`（与 unsigned 一致） |
| 日志 | `artifacts/ipv6-trial-20261204/sign-work/` 下 `sign.log`（13 行）、`javac.log`（0）、`verify-app.log`（40）、`verify-profile.log`（40）、`unzip-t.log`（13）；**口令值匹配行数全为 0**，`sign.log` 错误/失败词 0 |

### 12.2 安装结果

| 步骤 | 结果 |
|---|---|
| `hdc list targets -v`（首查） | `192.168.50.199:37193  TCP  Offline` |
| `hdc tconn 192.168.50.199:37193` | `Connect OK`（rc 0）；复查 `list targets` 为 **Connected** |
| `hdc install -r <signed.hap>` | **rc 0**：`[Info]App install path:… msg:install bundle successfully.` + `AppMod finish` |
| `hdc shell bm dump -n cn.alfadb.netbird` | rc 0：`name=cn.alfadb.netbird`、**versionCode 61 / versionName 0.0.61**、`appProvisionType=debug`、`minCompatibleVersionCode=61`、`NetBirdVpnExtensionAbility` 存在 |
| 安装时间戳 | `installTime=1789309788737`（2026-09-13 22:29:47，**保留**）；`updateTime=1796336667385`（2026-12-04 06:24:27） |
| 应用启动 | **未启动**（授权要求）；未点 UI、未写票据 |

### 12.3 与旧探针包的区分

- 上一轮探针签名包 `artifacts/ipv6-probe-20261203/sign-work/netbird-0.0.61-ipv6-probe-signed.hap`（sha256 `675dc962…`，8,175,672 B）**未动**。
- 本轮 S4 试开包是 `1a1e548a…`（对应 unsigned `4f52be72…`）；旧探针包是 `675dc962…`（对应 unsigned `6635090a…`）。
- 两者 bundle/版本号同为 `cn.alfadb.netbird` / 61 / 0.0.61（build-profile 未改），**只能靠 sha256 与文件名区分**；设备上现装的是本轮 `1a1e548a…`。

### 12.4 用户接下来的操作（本手册不代做）

1. 手机上打开应用 → 设置页 →「IPv6（实验性）」→ 打开开关（默认关；见 §11.4 的入口位置）。
2. **断开并重连**：运行时开启会返回 `reconnect_required=true`，不会自动断开现有连接。
3. 观测与取证按 §10 清单（待用户回读确认）与 §6 判读表；S4 侧新增 `VPN_V6_SWITCH`、`VPN_V6_SELFCHECK` 日志锚与 `connectorV6NoRoute()` 捕获自检读回（见 §11.3）。

---

## 13. S4-d 试开包（第 2 轮）构建/签名/安装（2026-12-04）

> **状态：构建在 `CompileArkTS` 失败 ⇒ 本轮签名与安装未执行**（不拿旧 unsigned 包冒充 S4-d 包）。
> 设备当前仍是第 1 轮包 `1a1e548a…`（§12），未被替换；本轮未启动应用、未点 UI、未写票据。

### 13.1 Rust 全量测试

| 项 | 结果 |
|---|---|
| 命令 | `cd client/core && cargo test --offline --locked`（host env：`CARGO_HOME`/`RUSTUP_HOME` 取 `~/rust`，`CARGO_TARGET_DIR=/home/worker/n2h-kit/cargo-target-0034`） |
| 结果 | **63 个 test target（62 二进制 + 1 doc-tests）、1420 passed / 0 failed / 5 ignored**，exit 0（07:21:5x → 07:23:08） |

### 13.2 OHOS 构建（**exit 255，失败**）

命令与既定流程一致：`DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh`（不带 `CARGO_TARGET_DIR`）。

- core 交叉编译成功；失败点在 ArkTS：`BUILD FAILED in 21 s 934 ms`（25 tasks：13 executed / 12 up-to-date）。
- `COMPILE RESULT:FAIL {ERROR:2 WARN:113}`；日志只打出 **1 条**编号诊断（计数器写 2，此处按日志原样登记，不臆造第 2 条）。

诊断原文：

```
1 ERROR: 10505001 ArkTS Compiler Error
Error Message: Type 'V6SelfCheckFailure[]' is not assignable to type 'string[][]'.
  Type 'V6SelfCheckFailure' is missing the following properties from type 'string[]': length, pop, push, concat, and 28 more. At File: /home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdConnector.ets:2244:11
```

**归因：S4-d 新增桥接代码自身的类型不一致，不是既有行。** 依据：

- `NetBirdConnector.ets:2227` 起的 `connectorV6SelfCheck` 及其接口都在 S4-d 的 diff 里（`@@ -2003,0 +2042,228 @@`，纯新增）。
- `V6SelfCheckAnswer.failed` 被声明成**投影形** `V6SelfCheckFailure[]`，但同一函数又把原生 wire 文档（`failed: [["<addr>","<reason>"], …]`）按这个类型解析，然后在 `:2244` 写
  `const rawFailed: string[][] | undefined = doc.failed;` ⇒ 投影形赋给 pair 形，编译器拒绝。
- 既有行（`:2083` 的 `connectorV6NoRoute` 读回投影）不涉及该表达式。

**修复方向（由 S4-d 实现者处理，本轮未改源码）**：为原生文档单独声明 raw 接口（`failed: string[][]`）后再投影成 `V6SelfCheckFailure[]`，或把解析变量声明成 raw 形状。这是与 S3-b 同类的「selfcheck 覆盖不到 ArkTS 类型检查」缺口。

**副作用**：`CompileArkTS` 失败使 `PackageHap` 未运行，`client/entry/build/default/outputs/default/entry-default-unsigned.hap` **仍是 03:14:24 的 S4-r1 包**（7,864,682 B，sha256 `4f52be72…`），**不是** S4-d 产物。

### 13.3 selfcheck（58 个 `run-*.mts`）

- **58/58 rc=0、0 failed**，自报计数合计 **4044**，无 `^FAIL` 行。
- `run-v6-selfcheck.mts` 由 67 增至 **81** 条 ok（S4-d 的自检扩展）；`run-exclusion-generation.mts` 499、`run-route-request.mts` 62、`run-v6-overlay.mts` 25、`run-diagnostics.mts` 305、`run-keep-alive.mts` 202、`run-harmony-layout.mts` 199、`run-ui-model.mts` 188、`run-reconnect-policy.mts` 157、`run-route-preferences.mts` 116、`run-phone-log.mts` 120、`run-log-export.mts` 98（其余逐项计数见采集日志）。
- 与 13.2 合起来说明：**selfcheck 全绿不等于可编译**——这条缺口与 S3-b 完全相同，建议把 `hvigor assembleHap` 的 `CompileArkTS` 纳入 S4 的完成门。

### 13.4 签名与安装：**未执行**

- 原因：没有 S4-d 的 unsigned 包（13.2）。若强行签现有 `4f52be72…`，只会把第 1 轮包换个文件名装回去，属于**假验证**，因此本轮停止。
- 未创建 `artifacts/ipv6-trial-20261204/sign-work-r2/`；未做 `hdc install`；未启动应用、未点 UI、未写票据。
- 设备状态：仍是 §12 安装的 `1a1e548a…`（bundle `cn.alfadb.netbird` / 61 / 0.0.61，`appProvisionType=debug`）。

### 13.5 S4-d 新增日志锚点（按源码实际拼写登记）

| 锚点 | 含义 | 位置 |
|---|---|---|
| `N6_WG_DEVICE\|v6-addr-seen\|src=<dad-ns 或 mld>\|own=<IPv6>` | 内核地址证据：看到 `own_v6` 的 DAD Neighbor Solicitation（`src=dad-ns`）或 MLDv2 报告（`src=mld`）；每代最多一条 | `client/core/src/wg_device.rs:3284`；解析 `:4484`（dad-ns）/`:4500`（mld） |
| `N6_WG_DEVICE\|v6-probe\|sent\|dst=<IPv6>\|rc=<n>` | 核心自建 `AF_INET6/SOCK_DGRAM`（不 bind、不 protect）对每个目标发包的结果（固定载荷 `nbv6probe`、UDP 9） | `wg_device.rs:2318` |
| `N6_WG_DEVICE\|v6-probe\|unavailable\|reason=<token>` | 探测 socket 建不起来（整批失败） | `wg_device.rs:2297` |
| `N6_WG_DEVICE\|v6-probe\|captured\|dst=<IPv6>\|via=no-route` | 捕获证据一：目标流量真的到了 TUN 且无路由（no-route 丢弃） | `wg_device.rs:2361` |
| `N6_WG_DEVICE\|v6-probe\|captured\|dst=<IPv6>\|via=ndp` | 捕获证据二：TUN 上出现该目标的 NDP Neighbor Solicitation（目标被视为直连） | `wg_device.rs:2380` |
| `V6_ROUTE_SELFCHECK\|gen=<n>\|routes=<n>\|captured=<n>\|addr_seen=<dad-ns 或 mld>\|result=pass` | 壳层自检通过（地址证据 + 全部目标捕获） | `NetBirdV6SelfCheck.ets:590`；VPE 落盘 `NetBirdVpnExtensionAbility.ets:8543` |
| `V6_ROUTE_SELFCHECK\|…\|result=fail\|miss=<IPv6>` | 有目标未被捕获 | `NetBirdV6SelfCheck.ets:596`；VPE `:8564` |
| `V6_ROUTE_SELFCHECK\|…\|result=fail\|reason=address-not-seen` | 无内核地址证据 | `NetBirdV6SelfCheck.ets:602` |
| `V6_ROUTE_SELFCHECK\|…\|result=fail\|reason=probe-rejected\|<IPv6>` | 某目标被核心拒绝发送 | `NetBirdV6SelfCheck.ets:608` |
| `V6_ROUTE_SELFCHECK\|…\|result=unavailable\|reason=<token>` | 探测整体不可用（.so 缺导出/平台异常） | `NetBirdV6SelfCheck.ets:614` |

> 与任务口径的两处差异（以源码为准）：①`v6-addr-seen` 的 `src` 实际只有 `dad-ns`/`mld` 两个 token，拼在 `src=` 后；
> ②`v6-probe|captured` 没有 `via=no-route|ndp` 这种组合后缀，`no-route` 与 `ndp` 是**两条独立行**。

配套 API 链（S4-d）：`connectorV6SelfCheck(targetsJson)` 注册 `napi.rs:351`，回
`{"sent":[…],"failed":[["<addr>","<reason>"],…],"unavailable":<null 或 "reason">}`；ArkTS 桥 `NetBirdConnector.ets:2227`；
VPE 自检会话 `NetBirdVpnExtensionAbility.ets:8508`/调用 `:8518`；`connectorV6NoRoute()` 的读回已扩展为
`{dst,count,own_v6,addr_seen,targets:[{dst,captured,via}],probe_unavailable}`（桥注释 `NetBirdConnector.ets:2083`）。
自检失败/不可用都走 H4：`degradeV6Generation()` 用既有受控重建把该代整体压回 v4-only，不保留半配置。

### 13.6 下一步（等 S4-d 修完后的续做项）

1. 修 `NetBirdConnector.ets:2244` 的 raw/projected 类型（并建议补一次 `CompileArkTS` 门）。
2. 重建通过后，按 §13 原计划补做：签 `artifacts/ipv6-trial-20261204/sign-work-r2/netbird-0.0.61-ipv6-s4d-trial-signed.hap`、
   `verify-app`/`verify-profile`/`cmp`/`unzip -t`、口令泄漏计数、`hdc install -r`、`bm dump` 的 updateTime；结果追加为 §13.7。
3. 装机后由用户开开关并重连，再按 §10/§13.5 的锚点采集证据。

### 13.7 修复后重跑（2026-12-04 07:32–07:33）：**构建 / 签名 / 安装全部成功**

修复点：`NetBirdConnector.ets:2244` 的类型（新增 raw wire 接口 `RawV6SelfCheckDoc`，与投影 `V6SelfCheckAnswer` 分离；`failed` 在 wire 上是 `[dst, reason]` pair 数组）。

| 项 | 结果 |
|---|---|
| 构建 | **exit 0**；`CompileArkTS` **12 s 701 ms，0 条 error**（113 条既有 WARN）；`BUILD SUCCESSFUL in 18 s 45 ms`（33 tasks：20 executed / 13 up-to-date） |
| core | 缓存命中（`Finished release profile … in 0.27s`，S4-d 的 Rust 已在 07:23 那轮编过）：`libnetbird_core.so` **10,079,424 B**，sha256 `2eaf74a6412c504e622fc531ac6b761cf458b5a70f5fc70cade1e2ee2bbd5021`，`N2H_BUILD_SHA256=ef3f538acee18ff09b8673d17de873675b887721186fdd5284d60db30e87ae47` |
| unsigned HAP | **8,154,090 B**，sha256 `c33a4da0574b7520e351b434878b58e0b8e635008b6e5a88998af8b1914aa67b`，mtime `2026-12-04 07:32:44.440 +08:00`；包内 `.so` 成员 sha256 `61e3f85325d45d002c824fb79d22aa76a2453e8447635f5a67a71ec7b4a1ae8c`（llvm-strip 后）；5 条 `VERIFY OK` 全过（成员/成员 sha/ELF64 ET_DYN AArch64/apiVersion 26/版本号） |
| selfcheck | **58/58 rc=0、0 failed**，自报计数合计 **4044**；`run-v6-selfcheck.mts` **81** 条 ok、`run-exclusion-generation.mts` 499、`run-route-request.mts` 62 |
| 签名 | launcher `sha256sum -c` OK；`javac -proc:none` rc 0；`sign` rc 0 |
| signed HAP | `artifacts/ipv6-trial-20261204/sign-work-r2/netbird-0.0.61-ipv6-s4d-trial-signed.hap`，**8,262,012 B**，sha256 **`3eff158f463fac7c35ca40e8f5cf142d1dca65648c916d3362c171ef472c8bdb`**，mtime `2026-12-04 07:33:00.877 +08:00`；11 个成员（10 + `.pages.info`） |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 / 完整性 | 内嵌 profile 与源 `ACL.p7b` `cmp` rc 0；`unzip -t` rc 0 |
| 日志泄漏计数 | `sign.log` 13 行、`javac.log` 0、`verify-app.log` 40、`verify-profile.log` 40、`unzip-t.log` 13；**口令值匹配行数全为 0**，`sign.log` 错误词 0（目录：`artifacts/ipv6-trial-20261204/sign-work-r2/`） |
| 安装 | `hdc list targets -v` 直接 **Connected**（本轮无需 `tconn`）；`hdc install -r` **rc 0**：`[Info]App install path:… msg:install bundle successfully.` + `AppMod finish` |
| `bm dump` | rc 0：`name=cn.alfadb.netbird`、**versionCode 61 / versionName 0.0.61**、`appProvisionType=debug`、`minCompatibleVersionCode=61`、`NetBirdVpnExtensionAbility` 存在 |
| 时间戳 | `installTime=1789309788737`（2026-09-13 22:29:47，**保留**）；`updateTime=1796340795994`（**2026-12-04 07:33:15**，本轮更新） |
| 应用启动 | **未启动**；未点 UI、未写票据 |

包身份对照（同 bundle/版本号 61/0.0.61，只能靠 sha 区分）：

| 包 | sha256 | 大小 | 状态 |
|---|---|---|---|
| S3 探针包（§10.7） | `675dc962…` | 8,175,672 B | 未动 |
| S4-r1 试开包（§12） | `1a1e548a…` | 7,973,929 B | 已被本轮替换 |
| **S4-d-r2 试开包（本节）** | **`3eff158f…`** | **8,262,012 B** | **设备当前安装** |

下一步：用户开「IPv6（实验性）」并重连后，按 §13.5 的锚点采证（`N6_WG_DEVICE|v6-addr-seen|src=dad-ns|mld`、`…|v6-probe|sent|dst=|rc=`、`…|v6-probe|captured|dst=|via=no-route` 或 `via=ndp`、`V6_ROUTE_SELFCHECK|…|addr_seen=|result=`），并用 §10 的 `ip -6 addr/route/rule` 外部实读交叉验证。

---

### 13.8 壳层自检时序修复后第 3 轮（2026-12-04 07:49）：构建/签名/安装成功，**装后核对受阻于设备掉线**

修复内容（S4-e 壳层时序）：等待 `wg.device_up` 后再探测、`no-v6-dataplane` 在预算内瞬态重试。

| 项 | 结果 |
|---|---|
| 构建 | **exit 0**；`CompileArkTS` **20 s 559 ms，0 条 error**（113 条既有 WARN）；`BUILD SUCCESSFUL in 25 s 937 ms`（33 tasks：20 executed / 13 up-to-date） |
| core | 缓存命中（0.30 s；本轮只改 ArkTS）：`libnetbird_core.so` 10,079,424 B，sha256 `2eaf74a6…`，`N2H_BUILD_SHA256=ef3f538a…`（与 r2 相同） |
| unsigned HAP | **8,155,358 B**，sha256 **`2a8bdb6998bf5ff68c5fb24f0907e663f88eb358e7bd7b8a1a0787c6326926be`**，mtime `2026-12-04 07:49:28.347 +08:00`；包内 `.so` 成员 sha256 `61e3f853…`（与 r2 相同）；5 条 `VERIFY OK` 全过 |
| selfcheck | **58/58 rc=0、0 failed**，自报计数合计 **4051**；`run-v6-selfcheck.mts` 由 81 增至 **88** 条 ok；`run-route-request.mts` 62 |
| 签名 | launcher `sha256sum -c` OK；`javac -proc:none` rc 0；`sign` rc 0（`sign.log` 13 行） |
| signed HAP | `artifacts/ipv6-trial-20261204/sign-work-r3/netbird-0.0.61-ipv6-s4e-trial-signed.hap`，**8,268,936 B**，sha256 **`d025d95ac4cf1bc45ee8b4f6286f7f4496d08833cfb502deebfb6471ab62d1ff`**，mtime `2026-12-04 07:49:41.625 +08:00`；11 个成员（10 + `.pages.info`） |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 / 完整性 | 内嵌 profile 与源 `ACL.p7b` `cmp` rc 0；`unzip -t` rc 0 |
| 泄漏计数 | 五个日志（13/0/40/40/13 行）**口令值匹配行数全为 0**，`sign.log` 错误词 0 |
| 安装 | `hdc list targets -v` 直接 **Connected**（无需 `tconn`）；`hdc install -r` **rc 0**：`[Info]App install path:… msg:install bundle successfully.` + `AppMod finish` |
| **装后 `bm dump`** | **未取到 updateTime**：安装后 `hdc shell bm dump -n cn.alfadb.netbird` 挂起（>3 min 无输出，被 `timeout` 终止）；随后所有 `hdc shell`（`echo`/`date`）均 rc=124；重启 hdc 服务后 `tconn` 返回 `[Fail]Connect failed`、`ping 192.168.50.199` **100% 丢包**、`list targets` 为 **Offline**；等待 30 s 后重试仍 Offline |

**状态判定（如实）**：

- 安装命令本身返回了成功回执；但**装后核对缺失**（`bm dump` 的版本/`updateTime` 没取到），因此不能声称"已核实安装生效"。
- 掉线发生在本轮 hdc 会话中（07:50 前后），现象是设备网络不可达（ping 失败），**不是构建/签名问题**；可能原因是手机休眠/断网/重启（未核实，属环境事实）。
- 设备恢复后只需补一条只读核对即可，**不需要重装**：`hdc shell bm dump -n cn.alfadb.netbird`（看 `versionCode 61 / versionName 0.0.61` 与 `updateTime`）。
- 本轮**未启动应用、未点 UI、未写票据**；设备恢复前不应开「IPv6（实验性）」试开，以免把"没装成功"误判成 S4-e 行为。

包身份（同 bundle/版本号 61/0.0.61）：

| 包 | sha256 | 大小 |
|---|---|---|
| S4-d-r2（上一轮安装） | `3eff158f…` | 8,262,012 B |
| **S4-e-r3（本轮已下发，装后待核）** | **`d025d95a…`** | **8,268,936 B** |

---

### 13.9 S4-f（地址证据 + netmanager 回读，UDP 探测已删）第 4 轮：**构建阻塞，签名/安装未执行**

> 本轮仅完成构建与 selfcheck 两项：`CompileArkTS` 失败 ⇒ 没有 S4-f 的 unsigned 包 ⇒ 按要求**不签名、不安装**，
> 也不拿 r3 包冒充。未启动应用、未点 UI、未写票据。

### 13.9.1 构建（**exit 255，失败**）

命令：`DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh`（不带 `CARGO_TARGET_DIR`）。
core 侧无改动、交叉编译缓存命中；失败点在 ArkTS：`BUILD FAILED in 22 s 286 ms`（25 tasks：13 executed / 12 up-to-date），`COMPILE RESULT:FAIL {ERROR:2 WARN:113}`。
日志只打出 **1 条**编号诊断（计数器写 2，按原样登记，不臆造第 2 条）：

```
1 ERROR: 10505001 ArkTS Compiler Error
Error Message: Cannot find name 'V6NetmgrReadback'. At File: /home/worker/work/base/netbird-harmonyos/client/entry/src/main/ets/vpnextensionability/NetBirdVpnExtensionAbility.ets:8533:32
```

**归因：S4-f 新增代码缺一个 type import，不是既有行。**

- `NetBirdVpnExtensionAbility.ets:8527` 的 `runV6RouteSelfCheck`（整段为 S4-f 新增）在 `:8533` 的注入签名里写了
  `readProps: (): Promise<V6NetmgrReadback | null> => …`。
- 同文件 `:168` 的 type import 只带了 `V6AddrReading, V6RouteInput, V6SelfCheckOutcome, V6SelfCheckPlan`，
  **没有 `V6NetmgrReadback`**（该接口 `export` 在 `NetBirdV6SelfCheck.ets:105`，`NetBirdConnector.ets:25` 也是从那里 import 的）。
- 既有行不涉及该标识符。

**修复方向（S4-f 实现者处理，本轮未改源码）**：把 `V6NetmgrReadback` 加进 `:168` 的 `import type { … } from './NetBirdV6SelfCheck'`
（或直接引用 `runV6SelfCheck` 的签名推断，去掉显式注解）。

**副作用**：`PackageHap` 未运行，`client/entry/build/default/outputs/default/entry-default-unsigned.hap` **仍是 07:49:28 的 r3 包**
（8,155,358 B，sha256 `2a8bdb69…`），**不是** S4-f 产物。`artifacts/ipv6-trial-20261204/sign-work-r4/` **未创建**。

### 13.9.2 selfcheck（58/58 仍全绿）

- **58/58 rc=0、0 failed**，自报计数合计 **4038**，无 `^FAIL` 行。
- `run-v6-selfcheck.mts` **75** 条 ok（S4-f 重写后由 r3 的 88 变为 75，对应 UDP 探测用例被删除、地址证据/netmgr 回读用例新增）；`run-v6-overlay.mts` 25、`run-exclusion-generation.mts` 499、`run-route-request.mts` 62。
- 这是**连续第三轮**出现「selfcheck 全绿但 `CompileArkTS` 失败」（S3-b、S4-d、本轮 S4-f），缺口稳定复现：
  TypeScript 语义检查只在 `CompileArkTS` 里做，`node run-*.mts` 走的是宽松转译路径。

### 13.9.3 签名与安装：**未执行**

| 项 | 状态 |
|---|---|
| `artifacts/ipv6-trial-20261204/sign-work-r4/` | 未创建 |
| `hdc` / `install -r` / `bm dump` | 未执行（无 S4-f 包可装） |
| 设备当前状态 | 仍是 §13.8 下发的 r3 包 `d025d95a…`（**且该轮装后核对因设备掉线未完成**，见 §13.8） |

### 13.9.4 S4-f 新增日志锚点（按源码实际拼写）

| 锚点 | 含义 | 位置 |
|---|---|---|
| `V6_ROUTE_SELFCHECK\|gen=<n>\|routes=<n>\|ready_wait_ms=<ms>\|addr_seen=<mld 或 dad-ns>\|result=pass` | 自检通过：等数据面就绪（≤3 s）后拿到地址证据；无显式 v6 路由时 `routes=0` | 格式 `NetBirdV6SelfCheck.ets:553-556`；VPE 落盘 `NetBirdVpnExtensionAbility.ets:8554` 起 |
| `V6_ROUTE_SELFCHECK\|…\|result=fail\|reason=<token>`（可选再追加 `<detail>`） | 失败：`reason=address-not-seen`、`reason=netmgr-route-missing` 等；`detail` 形如 `<dst>/<len>` | `NetBirdV6SelfCheck.ets:559-566` |
| `V6_ROUTE_SELFCHECK\|…\|result=unavailable\|reason=<token>`（可选再追加 `<detail>`） | 读取面不可用（NetManager/核心接口取不到）⇒ 同样走 H4 整体回退 | `NetBirdV6SelfCheck.ets:569-576` |
| `V6_NETMGR_PROPS\|nets=<n>\|vpn=<found 或 none>\|if=<name>\|addrs=<n>\|routes=<n>\|v6routes=[{"dst":"…","prefix":<n>}…]` | NetManager 回读的 `vpn-tun` 网络视图（warn 级，每次回读都打，成功与否都打，从不整对象 dump）；取不到时是 `nets=0\|vpn=none\|if=\|addrs=0\|routes=0\|v6routes=[]` | 格式 `NetBirdV6SelfCheck.ets:583-597`；读出 `NetBirdConnector.ets:2236` `readVpnTunConnectionProps`；VPE 落盘 `NetBirdVpnExtensionAbility.ets:8540-8542` |

> 与任务口径的两处差异（以源码为准）：①通过行是 `ready_wait_ms=`（不是 `readyWaitMs=`），且 `addr_seen` 在 `ready_wait_ms` **之后**；
> ②`v6routes=` 不是计数而是 JSON 数组（元素 `{"dst":"…","prefix":<n>}`），空集写作 `[]`。

配套：判定改为「地址证据（MLD/DAD）+ NetManager 属性回读」两条腿，UDP 探测路径已从壳层删除
（`runV6SelfCheck` 的注入面只剩 `isDataplaneReady` / `readStatus` / `readProps`，见 `NetBirdV6SelfCheck.ets:126-134`）。
地址证据来源仍是核心的 `addr_seen`（`dad-ns` / `mld`），路由证据来自平台回读的 `v6routes`，两者都不再依赖 `connectorV6SelfCheck`。

### 13.9.5 下一步

1. 修 `NetBirdVpnExtensionAbility.ets:168` 的 type import（加 `V6NetmgrReadback`）。
2. 重建成功后再补做本轮原计划：签 `artifacts/ipv6-trial-20261204/sign-work-r4/netbird-0.0.61-ipv6-s4f-trial-signed.hap`、
   `verify-app`/`verify-profile`/`cmp`/`unzip -t`、泄漏计数、`install -r`、`bm dump` 的 versionCode/updateTime（追加为 §13.10）。
3. 注意 §13.8 遗留项：设备恢复后仍需补一次 r3 的 `bm dump` 核对（或直接以 r4 覆盖，届时以 r4 的 updateTime 为准）。

### 13.9.6 补 import 后重跑（2026-12-04 15:35–15:37）：**构建 / 签名 / 安装全部成功**

修复点：`NetBirdVpnExtensionAbility.ets:168` 的 type import 补入 `V6NetmgrReadback`（现为
`import type { V6AddrReading, V6NetmgrReadback, V6RouteInput, V6SelfCheckOutcome, V6SelfCheckPlan }`）。

#### (1) 先补 §13.8 的遗留只读核对（r3 包）

设备已恢复在线：`hdc list targets -v` → **Connected**，`hdc shell date` rc=0（`Fri Dec 4 15:35:50 CST 2026`），本轮**无需 `tconn`**。

| 项 | 值 |
|---|---|
| `hdc shell bm dump -n cn.alfadb.netbird` | rc 0（552 行）：`name=cn.alfadb.netbird`、**versionCode 61 / versionName 0.0.61**、`appProvisionType=debug` |
| r3 的 `updateTime` | **1796341801212 → 2026-12-04 07:50:01**（与 §13.8 的安装时刻 07:49:41 相符，证实 r3 当时**确已安装成功**，只是装后核对被掉线打断） |
| `installTime` | 1789309788737（2026-09-13 22:29:48，一直保留） |

> 结论：§13.8 的"装后待核"已闭合——r3 确实装上了。

#### (2) 构建（exit 0，无残留诊断）

| 项 | 结果 |
|---|---|
| `CompileArkTS` | **14 s 478 ms，0 条 error**；113 条既有 WARN |
| hvigor | **BUILD SUCCESSFUL in 19 s 749 ms**（33 tasks：20 executed / 13 up-to-date） |
| core | 缓存命中 0.27 s（Rust 未变）：`libnetbird_core.so` 10,079,424 B，sha256 `2eaf74a6…`，`N2H_BUILD_SHA256=ef3f538a…` |
| **BUILD_EXIT** | **0** |
| 关于 `ERROR:2` | 本轮日志**既无 `ERROR:` 也无 `Error Message` 行**，上一轮"计数器写 2、只列 1 条"的情况本轮未出现（修掉那 1 条后计数归零） |

#### (3) 产物

| 项 | 值 |
|---|---|
| unsigned HAP | **8,155,810 B**，sha256 **`3761b41e529908db1ebbc0ab8e2b61072c371d03531d38d9d98bb4005df7e334`**，mtime `2026-12-04 15:36:24.780 +08:00`；包内 `.so` 成员 sha256 `61e3f853…`；5 条 `VERIFY OK` 全过 |
| signed HAP | `artifacts/ipv6-trial-20261204/sign-work-r4/netbird-0.0.61-ipv6-s4f-trial-signed.hap`，**8,268,488 B**，sha256 **`76baf72f177ef96cad470508b2af9da046fa2c23790cf119533fd87d4b4a5bfd`**，mtime `2026-12-04 15:36:37.394 +08:00`；11 个成员（10 + `.pages.info`） |

#### (4) selfcheck（58/58）

- **58/58 rc=0、0 failed**，自报计数合计 **4038**，无 `^FAIL` 行。
- `run-v6-selfcheck.mts` **75** 条 ok、`run-exclusion-generation.mts` 499、`run-route-request.mts` 62、`run-v6-overlay.mts` 25。

#### (5) 签名 verify 与泄漏计数

| 项 | 结果 |
|---|---|
| launcher 校验 / javac | `HapSignLauncher.java: OK` rc 0；`javac -proc:none` rc 0（0 行） |
| `sign` | rc 0（`sign.log` 13 行） |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 / 完整性 | 内嵌 profile 与源 `ACL.p7b` `cmp` rc 0；`unzip -t` rc 0 |
| 泄漏计数 | `sign.log` 13 / `javac.log` 0 / `verify-app.log` 40 / `verify-profile.log` 40 / `unzip-t.log` 13 行，**口令值匹配行数全为 0**，`sign.log` 错误词 0 |

#### (6) 安装与装后核对

| 步骤 | 结果 |
|---|---|
| `hdc list targets -v` | **Connected**（未用 `tconn`） |
| `hdc install -r <signed.hap>` | **rc 0**：`[Info]App install path:… msg:install bundle successfully.` + `AppMod finish` |
| `hdc shell bm dump` | rc 0（552 行，**未掉线**）：`name=cn.alfadb.netbird`、**versionCode 61 / versionName 0.0.61**、`appProvisionType=debug` |
| **r4 `updateTime`** | **1796369810293 → 2026-12-04 15:36:50** |
| `installTime` | 1789309788737（2026-09-13 22:29:48，保留） |

本轮**未启动应用、未点 UI、未写票据**。

#### (7) 四轮包身份对照

| 轮次 | signed sha256 | 大小 | 设备 updateTime |
|---|---|---|---|
| S4-r1（§12） | `1a1e548a…` | 7,973,929 B | 07:24:27 |
| S4-d-r2（§13.7） | `3eff158f…` | 8,262,012 B | 07:33:15 |
| S4-e-r3（§13.8） | `d025d95a…` | 8,268,936 B | 07:50:01（本节补核） |
| **S4-f-r4（本节）** | **`76baf72f…`** | **8,268,488 B** | **15:36:50（当前安装）** |

#### (8) 试开前的采证口径（不变）

开关默认关；用户在设置页开「IPv6（实验性）」后需**断开重连**。观测锚点见 §13.9.4：
`V6_ROUTE_SELFCHECK|gen=…|routes=…|ready_wait_ms=…|addr_seen=<mld|dad-ns>|result=pass` 与
`V6_NETMGR_PROPS|nets=…|vpn=…|if=…|addrs=…|routes=…|v6routes=[…]`，外部实读仍按 §10 的 `ip -6 addr/route/rule`。

---

## 13.10 S4-g（netmanager 无条件回读诊断）r5：构建 / 签名 / 安装（2026-12-04 16:07）

> 本轮为**纯诊断增强**：自检在"无显式 v6 路由"的形态下（当前真机形态）也会做一次 NetManager 回读并落日志，
> 但**不改变通过判定**。Rust 未变。未启动应用、未点 UI、未写票据。

### 13.10.1 构建（exit 0）

| 项 | 结果 |
|---|---|
| `CompileArkTS` | **18 s 56 ms，0 条 error**（113 条既有 WARN） |
| hvigor | **BUILD SUCCESSFUL in 23 s 414 ms**（33 tasks：20 executed / 13 up-to-date） |
| core | 缓存命中 0.27 s（Rust 未变）：`libnetbird_core.so` 10,079,424 B，sha256 `2eaf74a6…`，`N2H_BUILD_SHA256=ef3f538a…` |
| **BUILD_EXIT** | **0**（无任何 `ERROR:` / `Error Message` 行） |

### 13.10.2 产物

| 项 | 值 |
|---|---|
| unsigned HAP | **8,156,498 B**，sha256 **`5b68911455df7e8f146fee939c0b5517a9823d9654f570c5ee5495474f2fc253`**，mtime `2026-12-04 16:07:44.669 +08:00`；包内 `.so` 成员 sha256 `61e3f853…`（Rust 未变）；5 条 `VERIFY OK` 全过 |
| signed HAP | `artifacts/ipv6-trial-20261204/sign-work-r5/netbird-0.0.61-ipv6-s4g-trial-signed.hap`，**8,267,788 B**，sha256 **`3094c76b87f7de11e67cff308946514254352bbd20114764650e73efeb901c14`**，mtime `2026-12-04 16:07:57.694 +08:00`；11 个成员（10 + `.pages.info`） |

### 13.10.3 selfcheck（58/58）

- **58/58 rc=0、0 failed**，自报计数合计 **4043**，无 `^FAIL` 行。
- `run-exclusion-generation.mts` 由 499 增至 **500**（新增一条「无显式路由也回读」相关断言）；`run-v6-selfcheck.mts` **79** 条 ok（r4 为 75，新增 4 条回读诊断用例）；`run-diagnostics` 305、`run-route-request` 62、`run-v6-overlay` 25。

### 13.10.4 签名 verify 与泄漏计数

| 项 | 结果 |
|---|---|
| launcher / javac | `HapSignLauncher.java: OK` rc 0；`javac -proc:none` rc 0（0 行） |
| `sign` | rc 0（`sign.log` 13 行） |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 / 完整性 | `cmp` rc 0；`unzip -t` rc 0 |
| 泄漏计数 | `sign.log` 13 / `javac.log` 0 / `verify-app.log` 40 / `verify-profile.log` 40 / `unzip-t.log` 13 行，**口令值匹配行数全为 0**，`sign.log` 错误词 0 |

### 13.10.5 安装与装后核对

| 步骤 | 结果 |
|---|---|
| `hdc list targets -v` | **Connected**（未用 `tconn`） |
| `hdc install -r <signed.hap>` | **rc 0**：`[Info]App install path:… msg:install bundle successfully.` + `AppMod finish` |
| `hdc shell bm dump` | rc 0（552 行，**未掉线**）：`name=cn.alfadb.netbird`、**versionCode 61 / versionName 0.0.61**、`appProvisionType=debug` |
| **r5 `updateTime`** | **1796371691195 → 2026-12-04 16:08:11** |
| `installTime` | 1789309788737（2026-09-13 22:29:48，保留） |

### 13.10.6 新增的诊断日志锚点（本轮唯一行为变化）

自检现在在**任何**形态下都会做一次 NetManager 回读（`NetBirdV6SelfCheck.ets:542` 无条件 `deps.readProps()`），
并落两类行：原有 `V6_NETMGR_PROPS|…`，以及本轮新增的**无显式路由专用结论行**：

| 锚点 | 含义 | 位置 |
|---|---|---|
| `V6_NETMGR_V6\|vpn=<found 或 none>\|own_addr=<present 或 missing>\|v6routes=<n>\|v4routes=<n>` | 平台对 `vpn-tun` 的 v6 视图结论：本代自身地址是否仍在、平台还列着几条 v6/v4 路由。`v4routes = routes - v6routes` | 格式 `NetBirdV6SelfCheck.ets:623-637`；落盘 `NetBirdVpnExtensionAbility.ets:8548-8551`（仅当 `outcome.routes === 0`） |
| `V6_NETMGR_V6\|vpn=none\|own_addr=missing\|v6routes=0\|v4routes=0\|error=<readback-unavailable 或 api-error>` | 回读本身失败（取不到 NetManager 视图），**不影响通过判定** | 同上 `:624-631` |

关键语义（判读时别误读）：

- `V6_NETMGR_V6` **不是判定行**。当前真机形态（只有自身 `/64`、`routes=0`）的自检仍以**地址证据**（`addr_seen=dad-ns|mld`）为准，`V6_ROUTE_SELFCHECK|…|result=pass` 不受该行影响；回读失败也不会触发 H4 回退。
- 有显式 v6 路由时（`routes>0`）回读结果才参与判定：`reason=netmgr-route-missing` 等失败会照旧走整体回退。
- 因此试开时若看到 `own_addr=missing` 但 `V6_ROUTE_SELFCHECK` 是 pass，说明**内核侧已有地址证据、平台侧视图未反映**——这正是本轮诊断想暴露的差异，应作为证据记录，不要直接判失败。

### 13.10.7 轮次对照

| 轮次 | signed sha256 | 大小 | 设备 updateTime |
|---|---|---|---|
| S4-r1 | `1a1e548a…` | 7,973,929 B | 07:24:27 |
| S4-d-r2 | `3eff158f…` | 8,262,012 B | 07:33:15 |
| S4-e-r3 | `d025d95a…` | 8,268,936 B | 07:50:01 |
| S4-f-r4 | `76baf72f…` | 8,268,488 B | 15:36:50 |
| **S4-g-r5（当前安装）** | **`3094c76b…`** | **8,267,788 B** | **16:08:11** |

试开时采证口径不变（§13.9.4 + 本节新增的 `V6_NETMGR_V6`），外部实读仍按 §10 的 `ip -6 addr/route/rule`。

---

## 13.11 S4-h（v6 overlay 路由改 on-link）r6：构建/签名成功，**安装与装后核对受阻于设备掉线**（2026-12-04 16:33）

> 本轮唯一行为变化：**v6 overlay 路由改为 on-link 声明** —— 非排除的 `family 2` 路由提交
> `hasGateway: false`，`gateway` 仍必填、填**未指定地址 `::`**（family 2）；v4 路由与 v6 **排除**路由
> 保持原网关/原 family 不变。可用常量 `V6_OVERLAY_ROUTE_ON_LINK`（`NetBirdVpnConfig.ets:943`，当前 `true`）
> 一行回滚到上一版"带下一跳"映射。Rust 未变。未启动应用、未点 UI、未写票据。

### 13.11.1 构建（exit 0）

| 项 | 结果 |
|---|---|
| `CompileArkTS` | **14 s 40 ms，0 条 error**（113 条既有 WARN） |
| hvigor | **BUILD SUCCESSFUL in 19 s 493 ms**（33 tasks：20 executed / 13 up-to-date） |
| core | 缓存命中 0.28 s（Rust 未变）：`libnetbird_core.so` 10,079,424 B，sha256 `2eaf74a6…`，`N2H_BUILD_SHA256=ef3f538a…` |
| **BUILD_EXIT** | **0**（无 `ERROR:` / `Error Message` 行） |

### 13.11.2 产物

| 项 | 值 |
|---|---|
| unsigned HAP | **8,156,586 B**，sha256 **`75c90e9a3bd0b9308c810c2a4de0b62b81cd0f7c0387e9755f57a936582d1a38`**，mtime `2026-12-04 16:33:13.175 +08:00`；包内 `.so` 成员 sha256 `61e3f853…`；5 条 `VERIFY OK` 全过 |
| signed HAP | `artifacts/ipv6-trial-20261204/sign-work-r6/netbird-0.0.61-ipv6-s4h-onlink-signed.hap`，**8,267,708 B**，sha256 **`1a19169002a850fff87ade423bd76b7bb9b7432c1833b0655624026127d2f485`**，mtime `2026-12-04 16:33:26.305 +08:00`；11 个成员（10 + `.pages.info`） |

### 13.11.3 selfcheck（58/58）

- **58/58 rc=0、0 failed**，自报计数合计 **4045**，无 `^FAIL` 行。
- `run-v6-overlay.mts` 由 25 增至 **26**：新增 `V2 (rule-change: IPv6 overlay S4 on-link) overlay v6 route is ON-LINK: hasGateway false, gateway :: with family 2`，并同时断言 v6 **排除**路由仍保留原网关 + `hasGateway: true`（H3③ 边界）。
- 其余：`run-exclusion-generation` 500、`run-v6-selfcheck` 79、`run-route-request` 62。

### 13.11.4 签名 verify 与泄漏计数（全部通过）

| 项 | 结果 |
|---|---|
| launcher / javac | `HapSignLauncher.java: OK` rc 0；`javac -proc:none` rc 0（0 行） |
| `sign` | rc 0（`sign.log` 13 行） |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 / 完整性 | `cmp` rc 0；`unzip -t` rc 0 |
| 泄漏计数 | 五个日志（13/0/40/40/13 行）**口令值匹配行数全为 0**，`sign.log` 错误词 0 |

### 13.11.5 安装：**命令超时，结果未确认**

| 步骤 | 结果 |
|---|---|
| `hdc list targets -v`（安装前） | **Connected** |
| `hdc install -r <signed.hap>` | **rc=124（120 s 超时）**，未得到 `install bundle successfully.`，也**没有**明确的失败回执 |
| 随后 `hdc shell bm dump` | rc=124（0 行输出） |
| 设备是否可达 | `ping -c 2 192.168.50.199` **100% 丢包**；`hdc shell date` rc=124 |

排障链（按时间顺序）：

1. 安装超时后立即复查：`list targets` 仍显示 **Connected**，但 `hdc shell date` 已超时、`ping` 100% 丢包 ⇒ **transport 连接还在，设备网络已不可达**。
2. 每 20 s 轮询一次共 4 次（约 80 s）：`ping` 持续失败、`hdc shell` 全部超时。
3. `hdc kill` → `hdc start` → `tconn 192.168.50.199:37193`：**`[Fail]Connect failed`**，`list targets` 变 **Offline**。
4. 再等约 45 s 重试 `tconn`：仍失败、仍 Offline。

**状态判定（如实）**：

- **无法确认 r6 已安装**。既没有成功回执，也没有失败回执；`bm dump` 的 `versionCode`/`updateTime` 未取到。
- 设备最近的**已确认**安装仍是 §13.10 的 r5（`3094c76b…`，`updateTime` 16:08:11）。r6 可能已装上（安装流程通常先传输后写入，超时可能发生在写入后的收尾阶段），但**没有证据**，不能这样声称。
- 掉线是设备网络不可达（`ping` 失败），与构建/签名无关；现象与 §13.8 同型（安装后 hdc 通道失效）。可能原因是手机休眠/断网/重启，未核实。

设备恢复后需要的只读核对（**不需要重装**，除非 `bm dump` 显示版本/`updateTime` 仍是 r5）：

```bash
HDC=/home/worker/harmonyos/command-line-tools/26.0.0.821/sdk/default/openharmony/toolchains/hdc
"$HDC" tconn 192.168.50.199:37193
"$HDC" shell "bm dump -n cn.alfadb.netbird"   # 看 versionCode 61 / 0.0.61 / updateTime
```

- 若 `updateTime` ≈ 2026-12-04 16:33 ⇒ r6 实际已装，可继续试开。
- 若仍是 16:08 ⇒ r6 未装，需重跑 `install -r` 那份 `1a191690…`。

### 13.11.6 试开时的判读要点（on-link 形态特有）

- 提交形态变了，**判据不变**：地址落地看 `addr_seen=dad-ns|mld`，路由仍以 `ip -6 route show table all` 里
  `fd2a:…/64 dev vpn-tun`（或本代 overlay 前缀）实读为准；`create` 成功仍不算通过。
- on-link 声明下平台**不再有"下一跳"**，若平台仍不装路由，日志里更可能出现
  `V6_NETMGR_V6|…|own_addr=missing` / `V6_ROUTE_SELFCHECK|…|reason=netmgr-route-missing`；
  这类行现在要结合"网关已改 `::`"一起读，不能再用上一版"网关族/地址不对"去解释。
- `V6_NETMGR_V6` 仍**不是判定行**（§13.10.6）：`routes=0` 形态只看地址证据。

### 13.11.7 轮次对照

| 轮次 | signed sha256 | 大小 | 设备 updateTime |
|---|---|---|---|
| S4-r1 | `1a1e548a…` | 7,973,929 B | 07:24:27 |
| S4-d-r2 | `3eff158f…` | 8,262,012 B | 07:33:15 |
| S4-e-r3 | `d025d95a…` | 8,268,936 B | 07:50:01 |
| S4-f-r4 | `76baf72f…` | 8,268,488 B | 15:36:50 |
| S4-g-r5（最后确认安装） | `3094c76b…` | 8,267,788 B | 16:08:11 |
| **S4-h-r6（on-link，安装未确认）** | **`1a191690…`** | **8,267,708 B** | **未取到** |

---

### 13.12 S4-i（网关改 /64 内非本机地址 + 显式 `isIPv4Accepted`）r7：构建/签名/安装全部成功（2026-12-04 18:01）

> 本轮变化（壳层路由形态，Rust 未变）：
>
> 1. **v6 overlay 路由的下一跳改为隧道 `/64` 内的非本机地址** `<network>::1`（当隧道自身地址恰好是
>    `::1` 时用 `::2`），`hasGateway: true`、`gateway.family: 2`。原因：netmanager 写 netlink 时**无视
>    `hasGateway`**，始终把 `gateway.address` 当下一跳，而内核 `fib6_nh_init` 会**静默拒绝**本机地址
>    （"Gateway can not be a local address"）和 `::`（"Invalid gateway address"）——netd 不读 netlink ACK，
>    于是表 98 里干脆没有这条 v6 路由。上一轮的 on-link（`hasGateway:false` + `::`）因此无效。
> 2. **v6 模式下显式声明 `isIPv4Accepted: true`**。原因：netmanager 的 `ParseAddrRouteParams` 用**最后一个
>    地址**的 family 覆盖 `isAcceptIPv4_`，只写 `isIPv6Accepted` 会把 v4 标志留成 false（VPN 变成只收 v6）。
>    v4-only / 关态不写该键（字节形态不变）。
>
> 回滚：`V6_OVERLAY_ROUTE_ON_LINK`（`NetBirdVpnConfig.ets:1156`）现为 `false`；置 `true` 即回到上一轮 on-link 形态。

#### 13.12.1 构建（exit 0）

| 项 | 结果 |
|---|---|
| `CompileArkTS` | **13 s 513 ms，0 条 error**（113 条既有 WARN） |
| hvigor | **BUILD SUCCESSFUL in 18 s 807 ms**（33 tasks：20 executed / 13 up-to-date） |
| core | 缓存命中 0.26 s（Rust 未变）：`libnetbird_core.so` sha256 `2eaf74a6…`，`N2H_BUILD_SHA256=ef3f538a…` |
| **BUILD_EXIT** | **0**（无 `ERROR:` / `Error Message` 行） |

#### 13.12.2 产物

| 项 | 值 |
|---|---|
| unsigned HAP | **8,160,018 B**，sha256 **`300bb7160440798db6945be8aa2083089ee96e839b424963b2071cf13e4a048f`**，mtime `2026-12-04 18:01:35.423 +08:00`；包内 `.so` 成员 sha256 `61e3f853…`；5 条 `VERIFY OK` 全过 |
| signed HAP | `artifacts/ipv6-trial-20261204/sign-work-r7/netbird-0.0.61-ipv6-s4i-gateway-signed.hap`，**8,272,469 B**，sha256 **`60e13d1499438c72f79cd53c8db5dba58433dfbecbc3670eb4b0e21271a60871`**，mtime `2026-12-04 18:01:49.862 +08:00`；11 个成员（10 + `.pages.info`） |

#### 13.12.3 selfcheck（58/58）

- **58/58 rc=0、0 failed**，自报计数合计 **4046**，无 `^FAIL` 行。
- `run-v6-overlay.mts` 由 26 增至 **27**，两处断言直接覆盖本轮规则变更：
  - `V2 (fix: ... 2026-12-04) overlay v6 route next hop is the in-/64 non-local ::1`：overlay 路由 `hasGateway === true`、`gateway.address === 'fd2a:85e7:f05b:9218::1'`、`family === 2`；
  - `V5 (fix: ...) probe route next hop is fdff::2 (own is fdff::1)`：探针路由网关 `fdff::2`（探针自身是 `fdff::1`，故按 `::1`→`::2` 规则步进）。
  - 同套件另断言 v4 路由（原网关 `10.99.0.1`、family 1）与 v6 **排除**路由（原网关、family 1、`hasGateway: true`）**不变**（H3③ 边界）。
- `run-v6-selfcheck` 79、`run-exclusion-generation` 500、`run-route-request` 62。

#### 13.12.4 签名 verify 与泄漏计数（全部通过）

| 项 | 结果 |
|---|---|
| launcher / javac | `HapSignLauncher.java: OK` rc 0；`javac -proc:none` rc 0（0 行） |
| `sign` | rc 0（`sign.log` 13 行） |
| `verify-app` | rc 0：`Digest verify result: true`、`verify-app success` |
| `verify-profile` | rc 0：`verifiedPassed: true`、`message: OK`、bundle `cn.alfadb.netbird`、type `debug` |
| profile 一致性 / 完整性 | `cmp` rc 0；`unzip -t` rc 0 |
| 泄漏计数 | 五个日志（13/0/40/40/13 行）**口令值匹配行数全为 0**，`sign.log` 错误词 0 |

#### 13.12.5 安装与装后核对（本轮设备全程在线）

按本轮要求做了**装前在线确认**与**装后立即核对**：

| 步骤 | 结果 |
|---|---|
| 装前 `hdc list targets -v` | **Connected** |
| 装前 `hdc shell echo ok` | **`ok`**，rc 0（预检通过，无需 `tconn`） |
| `hdc install -r <signed.hap>` | **rc 0**：`[Info]App install path:… msg:install bundle successfully.` + `AppMod finish` |
| 装后立即 `hdc shell echo ok` | **`ok`**，rc 0（设备未掉线） |
| 装后立即 `bm dump` | rc 0（552 行）：`name=cn.alfadb.netbird`、**versionCode 61 / versionName 0.0.61**、`appProvisionType=debug` |
| **r7 `updateTime`** | **1796378531078 → 2026-12-04 18:02:11** |
| `installTime` | 1789309788737（2026-09-13 22:29:48，保留） |

本轮**未启动应用、未点 UI、未写票据**。

#### 13.12.6 试开时的判读要点（本轮形态特有）

- 现在 overlay v6 路由有**真实下一跳**（`<network>::1`/`::2`）。若平台仍然不装路由，就不再能归因于"网关是本机地址/`::`"，而要看 netmanager 是否把该下一跳接受为 on-link（`V6_NETMGR_V6|…|v6routes=` 是否 ≥1）。
- `isIPv4Accepted: true` 现在与 `isIPv6Accepted` 同时出现：看到 v4 仍正常（`100.x/32` 在、连接态）说明这个显式声明没有破坏 v4；若 v4 消失，优先怀疑该字段与 netmanager 的交互。
- 探针（`v6_overlay_probe`）的测试路由网关也随本轮变成 `fdff::2`（自身 `fdff::1`），不再是 `::`。

#### 13.12.7 轮次对照

| 轮次 | signed sha256 | 大小 | 设备 updateTime |
|---|---|---|---|
| S4-r1 | `1a1e548a…` | 7,973,929 B | 07:24:27 |
| S4-d-r2 | `3eff158f…` | 8,262,012 B | 07:33:15 |
| S4-e-r3 | `d025d95a…` | 8,268,936 B | 07:50:01 |
| S4-f-r4 | `76baf72f…` | 8,268,488 B | 15:36:50 |
| S4-g-r5 | `3094c76b…` | 8,267,788 B | 16:08:11 |
| S4-h-r6（on-link） | `1a191690…` | 8,267,708 B | 未取到（§14 记载已装） |
| **S4-i-r7（网关 ::1 + isIPv4Accepted）** | **`60e13d14…`** | **8,272,469 B** | **18:02:11（当前安装）** |

## 14. 试开总结（r1–r7，2026-12-04）

> 本节是**追加记录**，不改变上文任何结论；每轮细节见 §11–§13.12（r7）与 `artifacts/ipv6-trial-20261204/evidence/`。

| 轮 | signed HAP（sha256 前 8） | 结果一句话 | 关键证据 |
|---|---|---|---|
| r1 | `1a1e548a` | ArkTS UDP 自检 fail（`captured=0`），按 H4 立即回退 v4 | `evidence/REPORT.md`、`13-window-W1-all.txt`、`13-window-W2-all.txt` |
| r2 | `3eff158f` | 修 `no-v6-dataplane` 时序后仍 fail（UDP 探针不进 tun） | `evidence/r2-hilog-anchors.txt`、`r2-pl-v6-lines.txt`、`r2-kernel-now.txt` |
| r3 | `d025d95a` | 原生 UDP 探测仍未捕获；**MLD 地址证据**成功 | `evidence/r3-hilog-anchors.txt`、`r3-pl-v6-lines.txt`、`r3-kernel-now.txt` |
| r4 | `76baf72f` | 判定改「地址证据 + netmgr 回读」后 **pass**、代际保持；浏览器 v6 捕获为**空** | `evidence/r4-kernel-now.txt`、`r4-pl-v6-lines.txt`、`r4-browser-v6-capture.txt`（0 行） |
| r5 | `3094c76b` | netmanager **登记确认**（`v6routes=1`、`own_addr=present`） | `evidence/r5-netmgr-lines.txt` |
| r6 | `1a191690` | on-link 形态**同样无效**（应用 v6 流量仍不入 VPN） | `evidence/r6-netmgr-lines.txt` + 设计稿 §3.7.2 |
| **r7** | **`60e13d14`** | **网关修法打通**：overlay v6 路由改用 in-prefix 非本机地址（`v6OverlayGatewayOf`）+ 显式 `isIPv4Accepted`；应用 v6 进 TUN（`no-route` ×30、`dropped_no_route` 0→30）、入向 v6 到内核、**HTTP over v6 成功** | `evidence/r7-netmgr-lines.txt`、`r7-core-v6-lines.txt`、`r7-e2e-*.txt`、`r7-http-over-v6.jpeg` |

- **手机当前装的是 r7**（`60e13d14` 系列，网关修法包；r6 为 `1a191690…`）。§13.11.5 的"r6 安装未确认"保留为历史状态，以本节为准更新。
- **开关建议（r7 后修正）**：v6 overlay **已打通**，是否保持开启由用户决定；若要关，设置页「IPv6（实验性）」关或把 `netbird-ipv6-overlay.json` 写成 `{"v":1,"enabled":false}`，**关后须重连**（`reconnect_required`）才收敛。
- **签名包位置（七个轮次，均在 `artifacts/ipv6-trial-20261204/` 下）**：

| 轮 | 路径 |
|---|---|
| r1 | `sign-work/netbird-0.0.61-ipv6-s4-trial-signed.hap` |
| r2 | `sign-work-r2/netbird-0.0.61-ipv6-s4d-trial-signed.hap` |
| r3 | `sign-work-r3/netbird-0.0.61-ipv6-s4e-trial-signed.hap` |
| r4 | `sign-work-r4/netbird-0.0.61-ipv6-s4f-trial-signed.hap` |
| r5 | `sign-work-r5/netbird-0.0.61-ipv6-s4g-trial-signed.hap` |
| r6 | `sign-work-r6/netbird-0.0.61-ipv6-s4h-onlink-signed.hap` |
| **r7** | **`sign-work-r7/netbird-0.0.61-ipv6-s4i-gateway-signed.hap`**（8,272,469 B，sha256 `60e13d1499438c72f79cd53c8db5dba58433dfbecbc3670eb4b0e21271a60871`） |

### 14.1 r7（网关修法）：端到端打通（2026-12-04 18:08）

- **修法**：`NetBirdVpnConfig.ets` 的 v6 overlay 路由 `gateway = v6OverlayGatewayOf(config)`——隧道 `/64` 内**非本机**地址（`<network>::1`；本机即 `::1` 时用 `::2`），`family: 2` + `hasGateway: true`；v6 模式**显式** `isIPv4Accepted: true`。原因见设计稿 §3.7.3（netmanager 忽略 `hasGateway`、内核拒绝本机地址/`::` 作网关、netd 不读 ACK 静默失败）。
- **三组证据**（均在 `evidence/`）：
  1. **应用 v6 进 TUN**：`r7-core-v6-lines.txt` 里 `N6_WG_DEVICE|no-route|dst=fd2a:85e7:f05b:9218::dead:beef` ×30；`r7-e2e-before.txt` 的 `dropped_no_route` **0→30**（探针进了 core，被判无路由）。
  2. **入向 v6 到内核**：blkserver 的 ping 使 `Icmp6InEchos` 持续增长、`rx_bytes_to_tun > 0`（`r7-e2e-*.txt`）。
  3. **HTTP over v6 成功**：手机浏览器打开 nbedge `fd2a:85e7:f05b:9218:88d9:43d3:d9c2:d907:8080` 的 `python http.server` 目录列表，截图 [`r7-http-over-v6.jpeg`](../../artifacts/ipv6-trial-20261204/evidence/r7-http-over-v6.jpeg)；TCP 期间 `rx_bytes_to_tun 50336`（`r7-e2e-tcp-nbedge.txt`）。
- **残余**：**内核自发 ICMPv6 echo reply 不进 TUN**（TUN TX 不变而 `OutEchoReplies` 增长）⇒ 对端 ping 手机无回应；应用层 TCP/UDP 正常。已写入工单素材。
- **判读修正**：r1–r6 的"应用 v6 不入 VPN"是**网关无效 ⇒ 路由没进表**的表现；自检仍以「地址证据 + netmgr 回读」为主，UDP 捕获在 r7 后**会**成功，但只作附加佐证。
- **下一步**：①平台侧残余（内核自发 ICMPv6 回包、`hasGateway:false` 不可表达）走华为支持工单（素材见 [`ipv6-harmonyos-vpn-ipv6-routing-issue-20261204.md`](ipv6-harmonyos-vpn-ipv6-routing-issue-20261204.md)）；②设备侧**不再重复试开**同类包，除非平台给出新条件；③产品侧开关仍默认关，是否默认开另作决定。

---

## 15. 最终工作区验证（2026-12-04 17:21）

> 收尾验证：**未改源码、未签名、未安装、未 hdc**。三步均为只读/构建动作。

### 15.1 总览

| 步骤 | 命令 | 结果 |
|---|---|---|
| ① Rust 全量测试 | `cd client/core && cargo test --offline --locked`（host env：`CARGO_HOME`/`RUSTUP_HOME` 取 `~/rust`，`CARGO_TARGET_DIR=/home/worker/n2h-kit/cargo-target-0034`，`PATH` 前置 cargo/bin） | **首轮 exit 101（1 个 flake）；复跑 exit 0，1420 passed / 0 failed / 5 ignored**（63 个 test target） |
| ② OHOS 构建 | `DEVECO_SDK_HOME=/home/worker/harmonyos/command-line-tools/current bash client/build.sh`（**不带** `CARGO_TARGET_DIR`） | **BUILD SUCCESSFUL，exit 0** |
| ③ selfcheck | `for f in client/entry/selfcheck/run-*.mts; do node "$f"; done` | **58/58 rc=0、0 failed**，自报计数合计 **4045** |

### 15.2 步骤 ①：Rust 测试（含一次 flake，已复跑确认）

首轮（17:21:2x → 17:22:50）**exit 101**，失败点：

```
test registration_carries_wg_identity_and_requires_confirm_header ... FAILED
thread 'registration_carries_wg_identity_and_requires_confirm_header' panicked at tests/signal_channel.rs:92:5:
assertion `left == right` failed
  left: 0
 right: 1
```

该断言是 `assert_eq!(counter.accepted(), 1);`（`client/core/tests/signal_channel.rs:92`，"the dial itself consumed exactly one protected socket"）。首轮统计到 49 个 test result 后测试二进制中止（`error: test failed, to rerun pass --test signal_channel`），故只跑到 **1309 passed / 1 failed**。

复跑（17:23:xx → 17:24:56）**exit 0**：**63 个 test target（62 二进制 + 1 doc-tests）、1420 passed / 0 failed / 5 ignored**，与期望一致。

flake 的机制（源码级）：

- `CountingListener::poll_next`（`client/core/tests/signal_mock/mod.rs:249-262`）在 `poll_accept` 返回 `Ready(Ok(...))` 时才 `accepts.fetch_add(1)`。
- 客户端侧 `connect_client` 在 TCP 三次握手完成后就可能返回，而 mock 的 accept 循环要等到下一次被 poll 才累加 ⇒ **"客户端已连上"与"服务端已计数"之间没有同步点**。机器负载高（首轮正值构建/其它任务并行）时这个窗口被拉开，断言读到 0。
- 隔离复跑该用例 **5/5 通过**（单独跑每次 `1 passed; 8 filtered out; finished in 2.02s`），说明不是逻辑错误而是时序。
- 归因：**测试自身竞态，非本工作区源码缺陷**。修法（未执行，属测试改动）：把断言改成有界轮询（等 `accepted()` 达到 1，超时报错），或让 mock 在 accept 成功后回一个握手信号再继续。

### 15.3 步骤 ②：构建（BUILD SUCCESSFUL）

| 项 | 结果 |
|---|---|
| `CompileArkTS` | **9 s 278 ms，0 条 error**（113 条既有 WARN） |
| hvigor | **BUILD SUCCESSFUL in 14 s 487 ms**（33 tasks：20 executed / 13 up-to-date） |
| core | 缓存命中 0.33 s（Rust 未变）：`libnetbird_core.so` sha256 `2eaf74a6…`，`N2H_BUILD_SHA256=ef3f538acee18ff09b8673d17de873675b887721186fdd5284d60db30e87ae47` |
| **BUILD_EXIT** | **0** |
| 5 条 `VERIFY OK` | 成员存在、成员 sha 与 llvm-strip 后一致、`ELF64 ET_DYN AArch64`、apiVersion 26、版本号 61/0.0.61 与两处 json5 一致 |

**最终工作区产物（权威值）**：

| 项 | 值 |
|---|---|
| 路径 | `client/entry/build/default/outputs/default/entry-default-unsigned.hap` |
| 大小 | **8,156,586 B** |
| sha256 | **`9fc49fe7c279acec5b1ae5dbae3d656e79e3eb03683f13e0f0bdd5b03ec0e9ea`** |
| mtime | **2026-12-04 17:21:48.700 +08:00** |
| 签名状态 | **未签名**（包内 10 个成员、无 `META-INF`/签名块） |
| 包内 `.so` 成员 sha256 | `61e3f85325d45d002c824fb79d22aa76a2453e8447635f5a67a71ec7b4a1ae8c` |
| `pack.info` | apiVersion target=26 / compatible=26 / Release；version 61 / 0.0.61；deviceType `phone`+`2in1` |

**重要观察（HAP 不是逐字节可复现的）**：本轮源码与 §13.11（r6）**完全相同**（`git status` 与之一致、Rust 产物 sha 同为 `2eaf74a6…`），但 unsigned HAP 的 sha 是
`9fc49fe7…`，而 r6 那轮是 `75c90e9a…`——**两者大小完全相同（8,156,586 B）**。原因：HAP 是 zip，成员条目带**打包时刻**（`unzip -l` 里 10 个成员的时间戳均为本轮构建时间 17:21），因此同一源码两次构建的包体哈希必然不同。

⇒ 结论：**判"同一份构建"应比对包内 `.so` 成员 sha（`61e3f853…`）+ `N2H_BUILD_SHA256`（`ef3f538a…`）+ 大小，不能比对 HAP 外层 sha256**。此前各轮把 HAP sha 当轮次标识是可行的（每轮文件名不同），但不能用它证明"两次构建逐字节一致"。

### 15.4 步骤 ③：selfcheck（58/58）

**58/58 rc=0、0 failed**，无 `^FAIL` 行，自报计数合计 **4045**。关键项：

| 套件 | 计数 |
|---|---|
| `run-diagnostics` | 305 |
| `run-exclusion-generation` | 500 |
| `run-harmony-layout` | 199 |
| `run-v6-selfcheck` | 79 条 ok |
| `run-route-request` | 62 |
| `run-v6-overlay` | 26 |
| `run-account-auth-core` | 111 |
| `run-keep-alive` | 202 |
| `run-ui-model` | 188 |
| `run-reconnect-policy` | 157 |

（其余套件逐个 rc 与计数见采集日志；全部 exit 0。）

### 15.5 工作区状态（`git status` / `git diff`）

| 指标 | 值 |
|---|---|
| `git status --porcelain \| wc -l` | **65** |
| 其中 tracked 修改（`^ M`） | **48** |
| 其中未跟踪（`^??`） | **17** |
| `git diff --stat \| tail -1` | **`48 files changed, 11202 insertions(+), 601 deletions(-)`** |
| 本轮是否改了源码 | **否**（`git status` 与本轮开始前逐行一致） |

说明：48 个 tracked 修改与 17 个未跟踪文件是 S0–S4h 累积的**既有**工作区状态（含 `docs/ipv6-*.md` 各设计/评审文档、`run-v6-overlay.mts`、`run-v6-selfcheck.mts`、`v6_lifecycle.rs` 等），本轮收尾验证**未新增任何改动**，仅本手册（`docs/ipv6-probe-runbook-20261203.md`，未跟踪）追加了 §15 这一节。
