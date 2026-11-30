// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 NetBird HarmonyOS contributors

//! # connector — 连接生命周期编排（N3-5）
//!
//! 把 N3-2/N3-3/N3-4 的控制面协议链（gRPC 通道 + 信封加密 → `Login` →
//! `Sync` 会话）串成一个可启动/可查询/可停止的连接生命周期，并把网络图
//! 中"可应用"的部分推到数据面 seam 上。上游对照（pinned commit
//! `791401060d2b95e5f51e3439c0649729132f571e`，一律只引用文件:行号，不抄
//! 代码）：
//!
//! - 生命周期形状 ≈ 上游 engine 的 management 连接循环
//!   `shared/management/client/grpc.go:224-275`（`withMgmtStream`）+
//!   `handleSyncStream`（grpc.go:427-476）：连接 → 登录 → 持有 Sync 流，
//!   断流按 backoff 重连，`PermissionDenied`/`Unauthenticated` 是
//!   Permanent（grpc.go:436-438/L468-470，本仓 [`crate::sync`] 已按此二分）。
//! - **登录顺序（2026-10-12 账号修复）**：`Login` 只带**持久 WireGuard 公钥**
//!   （upstream `GrpcClient::Login` grpc.go:650-656，不带任何 token），
//!   没有 JWT、没有 setup key——这正是上游 connect 循环的形状
//!   （`client/internal/connect.go:774-796` `loginToManagement`）。登录/
//!   注册的**交互步骤**（一次性 JWT 或 setup key 走 `Register`）在上游是
//!   引擎启动**之前**的 login action（`client/android/client.go:205`
//!   `auth.login(...)` → `auth.go:208-236`）；账号模式下本仓由 UI 进程的
//!   [`crate::account_auth`] login-action NAPI 完成（一次性 JWT 不落盘），
//!   setup-key 模式仍由本序列的两步 `Login` → `Register(setup_key)` 完成
//!   （触发码 = upstream `isLoginNeeded`，`InvalidArgument`/
//!   `PermissionDenied`，auth.go:491-521）。`PermissionDenied` 的账号模式
//!   判定为 `needs-login` 类（upstream `StatusNeedsLogin`，connect.go:373-377
//!   / state.go:15），壳层据此显示官方文案（`Login required`/「需要登录」）
//!   而不是无限重试。见 [`login_sequence`]。
//! - 会话期限（2026-10-12，2026-10-13 补齐续期入口）：上游把 Login/Sync 上的 3 态
//!   `sessionExpiresAt` 锚定到 watcher（`client/internal/engine_authsession.go:17-62`
//!   `ApplySessionDeadline`；nil=保持、显式零=禁用、有效值=新期限），临期
//!   警告提前量在 `client/internal/auth/sessionwatch/watcher.go:34-43`
//!   （T-10min 交互警告 / T-2min 兜底）。**续期本身是官方 App 进程的交互
//!   流程**：`client/android/session.go:127-155` `ExtendAuthSession` 先跑一次
//!   SSO 拿新 JWT（`login.go:191-204`），再调引擎的
//!   `engine_authsession.go:83-107`（空 JWT 直接拒绝 L84-86；成功后把新期限
//!   写回 L102；隧道不动、不重同步 L71-73 注释）。本模块**没有** JWT，因此只
//!   把期限发布到状态文档（`session_expiry` / `session_expires_at_unix`）供壳层
//!   显示，绝不自行静默续期。交互入口在 UI 进程：SSO（ArkWeb PKCE）→
//!   [`crate::account_auth`] 的 extend job（`account_extend_*`，JWT 只活在那一次
//!   调用里）→ 该 job 把服务端答复经 [`session_deadline_apply_live`] 写回**本进程**
//!   的连接器（engine_authsession.go:102 的同一 sink）。
//! - 快照顺序：`client/internal/engine.go:1572-1576` — serial 严格小于
//!   已应用值的 NetworkMap 直接丢弃（相等仍应用）。
//!
//! ## N3-7 fail-closed 缺口修复
//!
//! 1. **管理连接自身 socket 过 protect 门**：`GrpcManagementFactory` 可携带
//!    受保护 socket 源（[`crate::mgmtsock::ManagementSocketProvider`]），
//!    每次 dial（首连 + tonic/hyper 每次重连 + 会话续期连接）都取一条**新鲜**
//!    已保护 socket，经 `Endpoint::connect_with_connector` 让 gRPC 通道走该
//!    socket；fd 只消费 dup 副本（`F_DUPFD_CLOEXEC`，绝不使用/关闭原始 fd，
//!    见 `crate::mgmtsock` fd 合同）。`connector_start_with_socket` 未提供
//!    有效 fd 时**拒绝启动**；无保护直连只能通过配置项
//!    `allow_unprotected_management=true` 显式 opt-in（非上游行为、危险，
//!    启动时打 hilog 警示）。上游语义出处见 `crate::mgmtsock` 模块文档。
//! 2. **默认路由安全闸**：`ShellNetworkConfig::from_map_gated` 只在
//!    「已登记 peer > 0 且 WG 数据面 `tunnel_ready()`」时才把 `0.0.0.0/0`
//!    导出给壳安装，否则剥离并携带 `default-route-held:*` 原因
//!    token（`force_default_route` 为显式开发期 opt-in，标注黑洞风险）。
//! 3. **connector 死亡语义**：`ConnectorStatus.terminal` = worker 自行终止
//!    （fatal/backoff 耗尽，`running:false` 且 `state:failed`）；壳侧
//!    watcher 据此拆除 VPN（见 notes N3-7 节）。
//!
//! ## ⚠️ 限制声明（调用方必读，不得误读为"已能连上 peer"）
//!
//! **N5c 已接入 per-peer ICE 编排**（`crate::peer_conn`，connector_status
//! 的 `ice` 字段）：网络图里有 allowed_ips 的 remote peer 各建一个 ICE
//! 会话（候选收集 + signal OFFER/ANSWER/候选交换 + selected pair → WG
//! endpoint 落配）。**N5d 起真实 signal 流已接入**：sync 带来的
//! `netbird_config.signal` 地址生效后由 [`SignalRuntime`] 启动
//! `crate::peer_conn::spawn_signal_link`（真实 `SignalSession`：注册、
//! 信封加密收发、断流重连重注册），ICE 发送 seam 换成
//! [`crate::peer_conn::RealSignalExchange`]（未注册显式失败、编排层
//! outbox 重试，不再打点丢弃），收帧按发送方公钥路由进编排。剩余硬边界：
//!
//! 1. signal socket 仍由壳侧补给：`connector_signal_socket_feed(fd, addr)`
//!    注入已 protect 的 signal socket 与 DNS 解析结果；壳不喂则拨号
//!    fail-closed 重试，`signal_ready` 保持 false（peer 不发起 ICE）。
//! 2. ICE 平面自 stage 3 起共用**一枚** socket：mux 建在 WG 外层 socket 上
//!    （`connector_ice_mux_arm()`），所以不再有「壳侧按接口喂 UDP socket」
//!    这一步；没有 mux 则候选收集 fail-closed，peer 停在 Idle 并记录
//!    Network 类错误。
//! 3. 网络图里的 remote peers 的 WG 侧配置走 [`WgPeerApplier`]：**N7 起生产
//!    默认是 [`crate::wg_device::WgDeviceFeed`]**（真实 [`WgDeviceApplier`]，
//!    fd 由壳侧 feed 补给后建成设备，feed 前缓冲 peer/endpoint、
//!    `tunnel_ready` 恒 false——fail-closed，默认路由 HOLD）；N6 的真实设备
//!    驱动 [`crate::wg_device::WgDeviceApplier`] 是其直连形态（测试/宿主
//!    注入用），N3-5 的 [`WgPeerRegistry`]（本地登记 + endpoint 记录、
//!    `tunnel_ready` 恒 false）保留为测试/对照 seam。「登记 ≠ 隧道」对
//!    registry 仍成立，设备驱动则给出真实会话状态。
//! 4. 路由/DNS 通过 [`ConfigApplier`] 交给壳侧（宿主）；壳侧不接时生产
//!    默认 [`LoggingConfigApplier`] 只打点，不落任何系统配置。
//! 5. "Connected" 仍指 **management 控制面连接已建立**（登录成功 + Sync
//!    流在），与 peer 连通无关；peer 级状态在 status 的 `ice` 字段，
//!    signal 通道状态在 `signal` 字段（registered/reconnects/last_error），
//!    WG 数据面在 `wg` 字段（N7：fed_socket/fed_tun/device_up/ready + 真实
//!    设备计数——`crate::wg_device::WgDataplaneStatus`）。
//!
//! ## 注入 seam（宿主测试与壳侧接线点）
//!
//! - management 连接：[`ManagementFactory`]（生产实现
//!   [`GrpcManagementFactory`]：tonic/rustls，TLS CA 由配置注入，无系统根
//!   存储——见 `crate::grpc` 模块文档）。宿主测试可注入桩工厂。
//! - sync 策略：[`SyncPolicy`]（backoff/时钟/随机源，透传给
//!   [`crate::sync::SyncSession::with_policy`]，测试零真实长睡眠）。
//! - 数据面 WG peer 登记：[`WgPeerApplier`]（**N7 生产默认
//!   [`crate::wg_device::WgDeviceFeed`]**——壳侧 feed 补给 fd 后建成的真实
//!   设备；[`WgPeerRegistry`] 保留为测试/对照，N6 直连形态
//!   [`crate::wg_device::WgDeviceApplier`] 供宿主测试注入）。
//! - 壳侧配置应用：[`ConfigApplier`]（路由/DNS/本机地址交给宿主）。
//! - N5c per-peer ICE：[`crate::peer_conn::PeerIceOrchestrator`]（接口枚举
//!   `crate::ice::InterfaceSource`、共享 mux（`connector_ice_mux_arm`，
//!   stage 3 起建在 WG 外层 socket 上）、signal 发送
//!   [`crate::peer_conn::SignalExchange`]、endpoint 落配置用同一个
//!   [`WgPeerApplier`]）。
//!
//! ## 凭据与日志纪律
//!
//! setup key、JWT、设备私钥**不得**出现在日志、错误消息、`Debug` 输出或
//! JSON 导出里：[`ConnectorSecrets`] 手写 `Debug` 全遮蔽；
//! [`ConnectorConfig`] 只持有 [`crate::envelope::EnvelopeKeyPair`]（其
//! `Debug` 仅暴露公钥，见 `crate::envelope`）；状态/错误只走
//! [`ErrorClass`]（分类 + 状态码，**无** server/transport message）；
//! hilog 行只含状态与计数；私钥在解析后不保留任何原始字节形式。

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use base64::Engine as _;

use crate::backoff::{Clock, ExponentialBackoff, MonotonicClock, OsRandom, Rng};
use crate::config::{self, ConfigError, Json};
use crate::envelope::EnvelopeKeyPair;
use crate::grpc::{
    is_login_needed, GrpcTransport, LoginOutcome, LoginParams, ManagementGrpcClient, PeerKeySet,
    PeerMeta,
};
use crate::hilog;
use crate::management::ManagementError;
use crate::mgmtsock::{ManagementSocketProvider, ProtectedSocketFdSource};
use crate::network_map::NetworkMap;
use crate::peer_conn::{
    ice_ready_for_default_route, spawn_signal_link_shared, IceCandidateEndpoint,
    IceOrchestratorSummary, LoggingSignalExchange, PeerIceDeps, PeerIceDetail, PeerIceOrchestrator,
    PeerSignalKind, PumpWaker, RealSignalExchange, RelayPlaneLink, SignalLinkConfig, SignalLinkEvent,
};
use crate::route_selector::RouteSelector;
use crate::signal::{SignalMessage, SignalOutgoing};
use crate::state::{ConnEvent, ConnState, StateMachine};
use crate::sync::{SyncLoopEvent, SyncSession, SyncUpdate};
use crate::util::{jbool, jinum, jnum, jstr};

/// Pinned upstream commit the lifecycle semantics are modeled on (same pin
/// as [`crate::grpc::UPSTREAM_COMMIT`]).
pub const UPSTREAM_COMMIT: &str = crate::grpc::UPSTREAM_COMMIT;

/// Outer bound for the EXPLICIT user logout RPC
/// ([`ConnectorHandle::logout_json`]). Each RPC already carries the
/// client-wide `request_timeout` (default 10 s; logout = GetServerKey +
/// Logout, so worst case two of them) — this fuse keeps the NAPI caller
/// (the shell's watcher tick) bounded instead of frozen for that whole
/// span; past it the honest outcome is `reason=timeout`.
pub const EXPLICIT_LOGOUT_WAIT_MS: u64 = 8_000;

// ---------------------------------------------------------------------------
// N8: controlled-recreate state (platform VpnConfig is fixed at create())
// ---------------------------------------------------------------------------

/// Recreate budget: at most this many completed recreates per connector
/// lifetime. Bounds a flapping data plane (each desired-set change consumes
/// one) so the shell can never be driven into a recreate storm.
pub const RECREATE_MAX: u64 = 3;

/// Recreate cooldown (monotonic ms): after a completed recreate, a NEW
/// desired-set change is not re-raised until this much time has passed. The
/// watcher's periodic `status()`/`network_config()` reads re-run the refresh,
/// so the requirement re-surfaces after the cooldown without any spinning.
pub const RECREATE_COOLDOWN_MS: u64 = 30_000;

/// N8 controlled-recreate state (exposed through `connector_status()`'s
/// `recreate` object — no key material). The platform VpnConfig is fixed at
/// `VpnConnection.create()` time, so when the DESIRED route set (the live
/// gate decision applied to the last network map's routes) diverges from the
/// route set the shell last reported as APPLIED, the default route can only
/// reach the tunnel through a controlled connection rebuild. This surface
/// tells the shell WHEN (`required`) and bounds the churn (`count` /
/// `exhausted` / `cooling_down`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecreateStatus {
    /// The shell should rebuild the connection NOW (desired route set !=
    /// applied route set, budget left, cooldown passed). Level-based: it
    /// stays true across refreshes until the shell ACKs a new applied set.
    pub required: bool,
    /// Completed recreates (ACKed with `is_recreate=true`).
    pub count: u64,
    /// The budget is spent — no further recreates will be requested this
    /// connector lifetime (logged loudly; the snapshot gate stays honest).
    pub exhausted: bool,
    /// A desired-set change exists but is parked inside the cooldown window.
    pub cooling_down: bool,
    /// Stable reason token: `none` / `route-set-changed` / `limit-reached`.
    pub reason: String,
}

impl Default for RecreateStatus {
    fn default() -> Self {
        RecreateStatus {
            required: false,
            count: 0,
            exhausted: false,
            cooling_down: false,
            reason: "none".to_string(),
        }
    }
}

impl RecreateStatus {
    /// The `connector_status()` `recreate` JSON object.
    pub fn to_json(&self) -> String {
        format!(
            "{{{},{},{},{},{}}}",
            jbool("required", self.required),
            jinum("count", self.count as i64),
            jbool("exhausted", self.exhausted),
            jbool("cooling_down", self.cooling_down),
            jstr("reason", &self.reason),
        )
    }
}

/// T0 e15ac: the KIND of shell ACK that reported the applied platform route set
/// — the `kind` argument of the NAPI
/// `connector_route_set_applied(routesJson, isRecreate, kind?)`. The automatic
/// controlled-recreate budget ([`RECREATE_MAX`] / [`RECREATE_COOLDOWN_MS`]) is
/// spent ONLY by [`RouteAckKind::Auto`]; `Initial` and `User` record the applied
/// set and clear the pending request without touching it, because a user's live
/// route toggle must never eat the automatic churn budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RouteAckKind {
    /// The initial `create()` (legacy `is_recreate=false`).
    Initial,
    /// A COMPLETED controlled recreate driven by the automatic
    /// desired-set-divergence signal (legacy `is_recreate=true`).
    Auto,
    /// A recreate the USER forced (live route toggle): records the applied set,
    /// spends no automatic budget, arms no cooldown.
    User,
}

impl RouteAckKind {
    /// Parse the NAPI `kind` argument: `initial` | `auto` | `user`. An ABSENT
    /// argument never reaches here — the legacy 2-arg entry maps its boolean
    /// instead (see [`connector_route_set_applied_json`]).
    fn parse(text: &str) -> Option<Self> {
        match text {
            "initial" => Some(RouteAckKind::Initial),
            "auto" => Some(RouteAckKind::Auto),
            "user" => Some(RouteAckKind::User),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// sanitized error surface (classification only — never a message)
// ---------------------------------------------------------------------------

/// Error classification exposed by the connector. Deliberately carries NO
/// server/transport message: `ManagementError`'s `Display` may embed server
/// text, and the connector's status/error surfaces must not leak it
/// (credential discipline: only class + numeric status cross the boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    Network,
    Timeout,
    Auth { status: u16 },
    /// 2026-10-12: this peer needs a fresh interactive login — upstream
    /// `StatusNeedsLogin` (`client/internal/state.go:15`), set when the
    /// JWT-less/setup-key-less `Login` is refused with a login-needed code
    /// (`client/internal/connect.go:373-377`). Token: `needs-login` — the SAME
    /// stable token the shell's connect-failure channel renders as the
    /// official UI label (`Login required` /「需要登录」). It is NOT the
    /// generic `Auth` class: no retry of the same credential can fix it.
    NeedsLogin { status: u16 },
    Request { status: u16 },
    Server { status: u16 },
    Parse,
    UnsupportedUrl,
}

impl ErrorClass {
    /// Reduce a [`ManagementError`] to its class + numeric status.
    pub fn from_management(err: &ManagementError) -> Self {
        match err {
            ManagementError::Network(_) => ErrorClass::Network,
            ManagementError::Timeout => ErrorClass::Timeout,
            ManagementError::Auth { status, .. } => ErrorClass::Auth { status: *status },
            ManagementError::NeedsLogin { status, .. } => {
                ErrorClass::NeedsLogin { status: *status }
            }
            ManagementError::Request { status, .. } => ErrorClass::Request { status: *status },
            ManagementError::Server { status } => ErrorClass::Server { status: *status },
            ManagementError::Parse(_) => ErrorClass::Parse,
            ManagementError::UnsupportedUrl(_) => ErrorClass::UnsupportedUrl,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorClass::Network => "network",
            ErrorClass::Timeout => "timeout",
            ErrorClass::Auth { .. } => "auth",
            ErrorClass::NeedsLogin { .. } => "needs-login",
            ErrorClass::Request { .. } => "request",
            ErrorClass::Server { .. } => "server",
            ErrorClass::Parse => "parse",
            ErrorClass::UnsupportedUrl => "unsupported_url",
        }
    }

    /// The preserved gRPC/HTTP numeric status (0 when the class has none).
    pub fn status_code(&self) -> u16 {
        match self {
            ErrorClass::Auth { status }
            | ErrorClass::NeedsLogin { status }
            | ErrorClass::Request { status }
            | ErrorClass::Server { status } => *status,
            _ => 0,
        }
    }

    /// JSON object: `{"class":"...","status":N}`.
    pub fn to_json(&self) -> String {
        format!("{{\"class\":\"{}\",\"status\":{}}}", self.as_str(), self.status_code())
    }
}

/// Redacted management error detail for the DEVICE LOG only (2026-10-06,
/// login-failure visibility): the numeric gRPC/HTTP status plus the
/// server-sent message with secret material scrubbed — any occurrence of
/// the setup key becomes `[redacted]`, control characters collapse
/// to spaces (single-line log discipline) and the text is capped so a
/// chatty server cannot flood the log. The STATUS/ERROR JSON surfaces stay
/// class-only (credential discipline is unchanged); this is the diagnostic
/// log channel, where the message is the thing the operator actually needs
/// ("invalid setup key" vs "peer login has expired" ...). Empty for classes
/// that carry no server message (network/timeout/parse/...).
fn redacted_login_detail(err: &ManagementError, secrets: &ConnectorSecrets) -> String {
    let (status, message) = match err {
        ManagementError::Auth { status, message }
        | ManagementError::NeedsLogin { status, message }
        | ManagementError::Request { status, message } => (*status, message.as_str()),
        ManagementError::Server { status } => (*status, ""),
        _ => return String::new(),
    };
    let mut text = message.to_string();
    if secrets.setup_key.len() >= 8 && text.contains(secrets.setup_key.as_str()) {
        text = text.replace(secrets.setup_key.as_str(), "[redacted]");
    }
    let flat = text.replace(['\n', '\r', '\t'], " ");
    const CAP: usize = 160;
    let mut capped: String = flat.chars().take(CAP).collect();
    if capped.chars().count() < flat.chars().count() {
        capped.push('…');
    }
    if capped.is_empty() {
        format!("status {status}")
    } else {
        format!("status {status}: {capped}")
    }
}

// ---------------------------------------------------------------------------
// session deadline (3-state, upstream ApplySessionDeadline semantics)
// ---------------------------------------------------------------------------

/// Anchored SSO session deadline, 3-state exactly like the wire field
/// (`LoginResponse.sessionExpiresAt` / `SyncResponse.sessionExpiresAt`,
/// management.proto L288-291; upstream application at
/// engine_authsession.go:17-62): `Unknown` = never anchored / snapshot
/// unset → KEEP the previous value; `Disabled` = explicit zero → expiry
/// disabled / not SSO; `At(t)` = absolute deadline in unix seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionDeadline {
    Unknown,
    Disabled,
    At(i64),
}

impl SessionDeadline {
    /// Apply one wire observation (3-state). `None` keeps the current value.
    pub fn apply_wire(&mut self, wire: Option<i64>) {
        *self = match wire {
            None => *self, // unset → keep (no-op)
            Some(0) => SessionDeadline::Disabled,
            Some(t) => SessionDeadline::At(t),
        };
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            SessionDeadline::Unknown => "unknown",
            SessionDeadline::Disabled => "disabled",
            SessionDeadline::At(_) => "set",
        }
    }
}

// ---------------------------------------------------------------------------
// data-plane seams
// ---------------------------------------------------------------------------

/// One WireGuard peer registration derived from a NetworkMap remote peer:
/// public key (base64, as sent) + allowed_ips (masked IPv4 prefixes).
/// NOTE: this is LOCAL configuration only — without signal/ICE there is no
/// endpoint and no tunnel (module limitation statement; N5c adds per-peer
/// endpoints through [`WgPeerApplier::apply_endpoint`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgPeerEntry {
    pub pub_key_b64: String,
    pub allowed_ips: Vec<config::Route>,
}

/// WG data-plane seam: register/replace the local WireGuard peer set.
/// **N7 production default: [`crate::wg_device::WgDeviceFeed`]** (the
/// shell-fed real device). [`WgPeerRegistry`] stays as the test/reference
/// seam; [`crate::wg_device::WgDeviceApplier`] is the direct (pre-fed)
/// device driver for host tests.
pub trait WgPeerApplier: Send + Sync + 'static {
    /// Replace the registered peer set with `peers` (full snapshot
    /// semantics: the legacy wire format this client consumes carries full
    /// NetworkMap snapshots).
    fn apply_peers(&self, peers: &[WgPeerEntry]) -> Result<(), String>;
    /// Tear down local registration (connector stop).
    fn clear(&self);
    /// N3-7 default-route gate input: can the WG data plane actually carry
    /// traffic RIGHT NOW (tunnel device up + workable handshake state)?
    /// The registry default is ALWAYS false — with no shell-fed WG socket
    /// there are no handshakes. N6: [`crate::wg_device::WgDeviceApplier`]
    /// replaces the approximation with the REAL session state (an
    /// established, non-expired WG session on at least one peer —
    /// `crate::wg_device` module docs); a registered peer alone must never
    /// flip the default route on.
    fn tunnel_ready(&self) -> bool {
        false
    }
    /// N5c: configure the endpoint of one registered peer from its ICE
    /// selected pair (upstream `ConfigureWGEndpoint`, `conn.go:444-478`,
    /// driven by `worker_ice.go:293`). Default: UNSUPPORTED and loud —
    /// a seam that cannot land endpoints must fail the peer's reachability,
    /// never pretend the pair landed (fail-closed).
    fn apply_endpoint(&self, _pub_key_b64: &str, _addr: [u8; 4], _port: u16) -> Result<(), String> {
        Err("wg-endpoint-unsupported".to_string())
    }
    /// N7: the real data-plane status behind `connector_status()`'s `wg`
    /// field (feed/device/ready + REAL device counters). `None` = the seam
    /// has no device capability at all (e.g. the test registry); the status
    /// renders the all-false default in that case, so the observation stays
    /// honest either way.
    fn dataplane_status(&self) -> Option<crate::wg_device::WgDataplaneStatus> {
        None
    }
    /// N11: attach the peer's egress socket — a dup of the ICE-selected
    /// pair's LOCAL socket — so WG data leaves via the selected transport
    /// (upstream: WG and ICE share the selected UDP path, demuxed by
    /// `client/iface/bind/ice_bind.go`; the remote address is read off that
    /// transport at `conn.go:453-460`). The raw number is BORROWED
    /// (dup-only; the original belongs to its provider/session). Default:
    /// UNSUPPORTED and loud — a seam that cannot ride the selected socket
    /// must fail the peer's reachability, never fake it (fail-closed).
    fn attach_egress_socket(&self, _pub_key_b64: &str, _raw_fd: i32) -> Result<(), String> {
        Err("wg-egress-unsupported".to_string())
    }
    /// N11: feed one demuxed (non-STUN) datagram into the WG data plane —
    /// the device's source-match rules apply unchanged (upstream: the
    /// shared receive loop hands non-STUN packets to WG,
    /// `ice_bind.go:279-303`). Returns datagrams produced in reply.
    fn handle_udp_inbound(&self, _datagram: &[u8], _src: ([u8; 4], u16), _now_ms: u64) -> usize {
        0
    }
    /// OFFICIAL-ALIGNMENT STAGE 3 (audit §2.7): the BORROWED fd of the WG outer
    /// socket this seam's device reads and writes — the socket the ONE shared
    /// ICE mux is built over (upstream `createOrUpdateMux` wraps the WG bind's
    /// own conn, `ice_bind.go:291-316`). `None` (the default) = a seam with no
    /// shared-socket device: the mux then comes from the ICE socket provider
    /// instead, and the shell's arm entry fails closed (`no-wg-socket`).
    fn wg_socket_fd(&self) -> Option<i32> {
        None
    }
    /// OFFICIAL-ALIGNMENT STAGE 3: hand this device's socket read half to the
    /// shared mux's reader thread — there is exactly ONE reader of the socket
    /// (`WgDevice::service_udp` goes quiet). No-op by default (a seam without a
    /// shared socket has nothing to hand over). Returns whether the state
    /// changed.
    fn set_shared_socket_reader(&self, _on: bool) -> bool {
        false
    }
    /// N11: recycle the peer's WG endpoint + egress after ICE teardown
    /// (upstream `RemoveEndpointAddress`, `conn.go:531`) — afterwards the
    /// device must not send anything for the peer (fail-closed; no silent
    /// riding of a dead path).
    fn recycle_endpoint(&self, _pub_key_b64: &str) {}
    /// N2 T5a (§4 B column, Wb/Ws row): drop EVERY peer's currently selected
    /// WG path — endpoint cleared, the selected egress duplicate closed, the
    /// handshake campaign reset — so the next ICE nomination re-attaches a
    /// fresh selected socket and re-handshakes over it. Returns how many peers
    /// were acted on; `0` = nothing to break (or a seam that cannot drop a
    /// path — a seam must never pretend it broke one).
    fn reset_peer_paths(&self) -> usize {
        0
    }

    /// ③a: hand the peer's smoothed ICE-path latency to the data-plane seam
    /// (upstream `Status.UpdateLatency`, `client/internal/peer/status.go:1137`
    /// @v0.84.0; the sample itself is folded in the ICE session, see
    /// `crate::ice_session::IceSession::latency_sample`). The seam stores it
    /// and re-runs HA selection on its next injected-clock tick — this call
    /// carries no clock. Default: no-op — a seam that does not rank HA
    /// routing peers has nothing to compare.
    fn update_peer_latency(
        &self,
        _pub_key_b64: &str,
        _sample: crate::ice_session::LatencySample,
    ) {
    }

    /// N13-D2: attach the peer's NON-UDP egress carrier — the relay bearer
    /// (upstream wgProxy equivalent). The carrier is a pure Rust handle
    /// (`crate::relay_client::RelayWgCarrier` → `send_to_peer`); no fd
    /// crosses this seam (fd contract: the relay WSS socket is native-owned
    /// by the relay client; the platform TUN raw fd stays exclusively the
    /// shell's, closed only by `VpnConnection.destroy()`). Default:
    /// UNSUPPORTED and loud — a seam that cannot host a lane must fail the
    /// relay carrier attach, never fake it (fail-closed, mirrors
    /// `attach_egress_socket`).
    fn attach_carrier(
        &self,
        _pub_key_b64: &str,
        _carrier: std::sync::Arc<dyn crate::wg_device::WgEgressCarrier>,
    ) -> Result<(), String> {
        Err("wg-carrier-unsupported".to_string())
    }
    /// N13-D2: detach the peer's relay carrier (relay revoked/unavailable,
    /// connector teardown). After this the peer's only remaining path is a
    /// nominated ICE endpoint — or none (fail-closed).
    fn detach_carrier(&self, _pub_key_b64: &str) {}
    /// N13-D2: detach EVERY relay carrier (relay removed from sync /
    /// connector worker end). No-op by default.
    fn detach_all_carriers(&self) {}
    /// N13-D2: can this seam host relay lanes at all? The connector's
    /// carrier pump only starts (and only opens relay lanes) for capable
    /// seams — a registry-style test seam must never cause relay
    /// subscriptions it cannot use.
    fn carrier_capable(&self) -> bool {
        false
    }
    /// ALIGN guard `PartiallyConnected` (upstream
    /// `client/internal/peer/guard/guard.go:131-138`; classification
    /// `conn.go:1050-1083`): is the peer's NON-UDP egress carrier
    /// (relay lane) attached to this seam RIGHT NOW? That is the guard's
    /// `relayConnected` input (`conn.go:851`) — one half of "relay is usable
    /// for this peer" — read by the ICE orchestrator on the guard's own due
    /// ticks (`crate::peer_conn::PeerIceOrchestrator::guard_tick`) and by the
    /// R1 availability view: the on-demand status reads take it live, while
    /// the per-pass edge detector refreshes its cache only when the relay
    /// bridge's carrier epoch moves (`RelayPlaneLink::carrier_epoch`).
    ///
    /// The OTHER half — "the peer uses relay at all", which still matters
    /// AFTER the lane is gone — is the sticky remote advertisement
    /// ([`RelayCarrier::note_remote_relay_support`] →
    /// [`crate::peer_conn::RelayPlaneLink::peer_uses_relay`]); the shared relay
    /// transport state is [`crate::peer_conn::RelayPlaneLink::transport_up`].
    ///
    /// Deliberately the ATTACH fact (`carrier_attached`), not `on_carrier`
    /// (the last egress happened to leave over the carrier): upstream
    /// classifies on the relay CONNECTION status (`conn.go:851`
    /// `conn.statusRelay.Get() == worker.StatusConnected`), which does not
    /// require traffic to have flowed. A traffic-dependent reading would leave
    /// exactly the unreachable peers — the ones with nothing to send — on the
    /// endless renegotiation treadmill this branch exists to stop.
    ///
    /// Default `false`: a seam that cannot host a lane always reads "no
    /// relay", so its peers keep upstream's plain `Disconnected` backoff.
    fn carrier_attached(&self, _pub_key_b64: &str) -> bool {
        false
    }
    /// N13-D2: feed one datagram that arrived over the relay carrier —
    /// the device's carrier-match rules apply (sender key authoritative;
    /// `crate::wg_device` module docs「入向匹配映射」). Returns datagrams
    /// produced in reply.
    fn handle_carrier_inbound(&self, _datagram: &[u8], _pub_key_b64: &str, _now_ms: u64) -> usize {
        0
    }
    /// N6: apply the management-issued network routes (map `routes`) to the
    /// WG routing table — the device groups them into HA sets and assigns
    /// each network to ONE routing peer's allowed_ips (see
    /// `crate::wg_device` module docs, managed route overlay). Without this,
    /// LAN destinations behind routing peers hit `no-route`. Default: an
    /// honest no-op for seams with no WG routing table (the registry/test
    /// seams — same discipline as `recycle_endpoint`).
    fn apply_managed_routes(
        &self,
        _routes: &[crate::network_map::ManagedRoute],
    ) -> Result<(), String> {
        Ok(())
    }
}

/// In-process WG peer registry — the N3-5..N6 production default, kept as
/// the TEST/REFERENCE [`WgPeerApplier`] since N7 (the production default is
/// now the shell-fed [`crate::wg_device::WgDeviceFeed`]). Honest scope:
/// local registration + (N5c) per-peer endpoint records + `tunnel_ready()`
/// always false (no handshakes can exist here — keep the gate fail-closed).
#[derive(Debug, Default)]
pub struct WgPeerRegistry {
    peers: Mutex<Vec<WgPeerEntry>>,
    /// N5c: per-peer endpoint landed from the ICE selected pair.
    endpoints: Mutex<Vec<(String, [u8; 4], u16)>>,
    /// N6: last apply_managed_routes payload (observability/test assert —
    /// the registry has no WG routing table to install it into).
    managed_routes: Mutex<Vec<crate::network_map::ManagedRoute>>,
}

impl WgPeerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current registered peer set (snapshot).
    pub fn snapshot(&self) -> Vec<WgPeerEntry> {
        self.peers.lock_poison().clone()
    }

    pub fn len(&self) -> usize {
        self.peers.lock_poison().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// N5c: the endpoint currently configured for `pub_key_b64`, if any.
    pub fn endpoint(&self, pub_key_b64: &str) -> Option<([u8; 4], u16)> {
        self.endpoints
            .lock_poison()
            .iter()
            .find(|(k, _, _)| k == pub_key_b64)
            .map(|(_, a, p)| (*a, *p))
    }

    /// N5c: all landed endpoints (snapshot; latest record per peer wins).
    pub fn endpoints(&self) -> Vec<(String, [u8; 4], u16)> {
        self.endpoints.lock_poison().clone()
    }

    /// N6: the last recorded apply_managed_routes payload (snapshot).
    pub fn managed_routes(&self) -> Vec<crate::network_map::ManagedRoute> {
        self.managed_routes.lock_poison().clone()
    }
}

impl WgPeerApplier for WgPeerRegistry {
    fn apply_peers(&self, peers: &[WgPeerEntry]) -> Result<(), String> {
        *self.peers.lock_poison() = peers.to_vec();
        Ok(())
    }

    /// N6: record-only (no WG routing table exists on this seam).
    fn apply_managed_routes(
        &self,
        routes: &[crate::network_map::ManagedRoute],
    ) -> Result<(), String> {
        *self.managed_routes.lock_poison() = routes.to_vec();
        Ok(())
    }

    fn clear(&self) {
        self.peers.lock_poison().clear();
        self.endpoints.lock_poison().clear();
        self.managed_routes.lock_poison().clear();
    }

    /// N5c: record/replace the endpoint for the peer. Unknown peers are
    /// REJECTED (a WG endpoint for an unregistered peer is a config bug,
    /// not something to silently store).
    fn apply_endpoint(&self, pub_key_b64: &str, addr: [u8; 4], port: u16) -> Result<(), String> {
        let registered = self.peers.lock_poison().iter().any(|p| p.pub_key_b64 == pub_key_b64);
        if !registered {
            return Err(format!("peer '{pub_key_b64}' is not registered"));
        }
        let mut eps = self.endpoints.lock_poison();
        if let Some(slot) = eps.iter_mut().find(|(k, _, _)| k == pub_key_b64) {
            *slot = (pub_key_b64.to_string(), addr, port);
        } else {
            eps.push((pub_key_b64.to_string(), addr, port));
        }
        Ok(())
    }

    /// N11: drop the peer's endpoint record (no egress/transport exists on
    /// the registry seam — the honest mirror of the device-side recycle).
    fn recycle_endpoint(&self, pub_key_b64: &str) {
        self.endpoints.lock_poison().retain(|(k, _, _)| k != pub_key_b64);
    }

    /// N2 T5a: the registry seam has no sockets to close; dropping every
    /// recorded endpoint is the honest whole of what it can do. Counts the
    /// peers that actually had one.
    fn reset_peer_paths(&self) -> usize {
        let mut endpoints = self.endpoints.lock_poison();
        let acted = endpoints.len();
        endpoints.clear();
        acted
    }
}

/// Shell-side (host) configuration seam: the parts of a NetworkMap this
/// crate cannot apply itself — managed routes, DNS config and our own
/// address — are handed to the host here. The host decides what to do with
/// them (system route table / DNS settings on HarmonyOS are shell-side).
pub trait ConfigApplier: Send + Sync + 'static {
    /// One applied NetworkMap snapshot (routes + DNS + own address
    /// included).
    fn apply(&self, map: &NetworkMap);
    /// Connector stop: the host may tear down what it applied.
    fn clear(&self);
}

/// Production-default [`ConfigApplier`]: emits count-only hilog markers.
/// The real HarmonyOS shell applier (ArkTS side) is a later increment; until
/// then routes/DNS are NOT applied anywhere — they are only visible in the
/// connector status counts.
#[derive(Debug, Default)]
pub struct LoggingConfigApplier;

impl ConfigApplier for LoggingConfigApplier {
    fn apply(&self, map: &NetworkMap) {
        hilog::emit(&format!(
            "connector: host-config routes={} dns_groups={} own_addr={}",
            map.routes.len(),
            map.dns.as_ref().map(|d| d.name_server_groups.len()).unwrap_or(0),
            map.peer.as_ref().and_then(|p| p.address.clone()).is_some(),
        ));
    }

    fn clear(&self) {
        hilog::emit("connector: host-config cleared");
    }
}

// ---------------------------------------------------------------------------
// management seam
// ---------------------------------------------------------------------------

/// Management connection seam. Production: [`GrpcManagementFactory`] (a
/// fresh tonic channel per attempt — upstream's retry loop also wraps the
/// dial, grpc.go:224-275). Tests may stub it.
pub trait ManagementFactory: Send + Sync + 'static {
    fn connect(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<ManagementGrpcClient, ManagementError>> + Send + '_>>;
    /// The address EVERY dial of this factory connects to, when the factory
    /// has one fixed address — the N3-7 protected-socket path, where the shell
    /// resolved the management host and core dials exactly that address.
    /// `None` = no fixed dial address (the unprotected opt-in dev dial, or a
    /// test stub): the N2-H collector then records a reasoned freeze gap
    /// instead of inventing an address. Diagnostics only — this never dials.
    /// Update the protected dial target after shell-side re-resolution.
    fn update_dial_address(&self, _addr: SocketAddr) {}
    fn dial_address(&self) -> Option<SocketAddr> {
        None
    }
    /// S3（证书姿态）: the peer's WireGuard public key BYTES (32), when the
    /// factory knows the identity keys. Certificate proofs are signed over this
    /// key; a factory that cannot name it (test stubs) yields `None`, which
    /// disables proof collection exactly like a missing certificate store.
    fn wg_pub_key_bytes(&self) -> Option<[u8; crate::certproof::WG_PUB_KEY_LEN]> {
        None
    }
}

/// Production factory: a fresh [`ManagementGrpcClient`] per call, TLS with
/// the caller-injected CA roots for `https://`, plaintext for `http://`
/// (mismatch rules enforced by
/// [`crate::grpc::ManagementGrpcClient::connect`]). N3-7: with a socket
/// source set, EVERY dial runs through a freshly-taken protected socket
/// (`crate::grpc::ManagementGrpcClient::connect_with_socket_source`) —
/// fail-closed when the source cannot hand out a socket.
#[derive(Clone)]
pub struct GrpcManagementFactory {
    endpoint: String,
    transport: GrpcTransport,
    connect_timeout: Duration,
    request_timeout: Duration,
    keys: EnvelopeKeyPair,
    /// `(protected socket source, shell-resolved connect address)`. `None`
    /// means the (DANGEROUS, opt-in) unprotected direct dial.
    socket: Option<(Arc<dyn ManagementSocketProvider>, Arc<Mutex<SocketAddr>>)>,
}

impl core::fmt::Debug for GrpcManagementFactory {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // secret-free shape: envelope keys Debug prints the public key only
        // (crate::envelope); the socket source is a count-free seam handle.
        f.debug_struct("GrpcManagementFactory")
            .field("endpoint", &self.endpoint)
            .field("connect_timeout", &self.connect_timeout)
            .field("request_timeout", &self.request_timeout)
            .field("protected_socket", &self.socket.is_some())
            .finish()
    }
}

impl GrpcManagementFactory {
    /// Build from a validated [`ConnectorConfig`] + identity keys.
    pub fn new(config: &ConnectorConfig, keys: EnvelopeKeyPair) -> Self {
        GrpcManagementFactory {
            endpoint: config.management_url.clone(),
            transport: config.transport.clone(),
            connect_timeout: config.connect_timeout,
            request_timeout: config.request_timeout,
            keys,
            socket: None,
        }
    }

    /// N3-7: protected-socket variant — every dial takes a fresh protected
    /// socket from `source` and connects it to `connect_addr` (DNS resolved
    /// shell-side; TLS still verifies the endpoint URL host).
    pub fn with_socket_source(
        config: &ConnectorConfig,
        keys: EnvelopeKeyPair,
        source: Arc<dyn ManagementSocketProvider>,
        connect_addr: SocketAddr,
    ) -> Self {
        GrpcManagementFactory {
            endpoint: config.management_url.clone(),
            transport: config.transport.clone(),
            connect_timeout: config.connect_timeout,
            request_timeout: config.request_timeout,
            keys,
            socket: Some((source, Arc::new(Mutex::new(connect_addr)))),
        }
    }
}

impl ManagementFactory for GrpcManagementFactory {
    /// N2-H (design §4.0 management row): the shell-resolved dial address —
    /// `socket.1` of the protected-socket variant, i.e. the address core
    /// actually connects to on every (re)dial. `None` on the unprotected
    /// dev dial, whose address core resolves itself.
    fn update_dial_address(&self, addr: SocketAddr) {
        if let Some((_, target)) = &self.socket { *target.lock_poison() = addr; }
    }

    fn dial_address(&self) -> Option<SocketAddr> {
        self.socket.as_ref().map(|(_source, addr)| *addr.lock_poison())
    }

    fn wg_pub_key_bytes(&self) -> Option<[u8; crate::certproof::WG_PUB_KEY_LEN]> {
        Some(self.keys.public_key_bytes())
    }

    fn connect(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<ManagementGrpcClient, ManagementError>> + Send + '_>>
    {
        let endpoint = self.endpoint.clone();
        let transport = self.transport.clone();
        let keys = self.keys.clone();
        let connect_timeout = self.connect_timeout;
        let request_timeout = self.request_timeout;
        let socket = self.socket.clone();
        Box::pin(async move {
            match socket {
                Some((source, connect_addr)) => {
                    let target = *connect_addr.lock_poison();
                    ManagementGrpcClient::connect_with_socket_source(
                        &endpoint,
                        transport,
                        connect_timeout,
                        request_timeout,
                        keys,
                        source,
                        target,
                    )
                    .await
                }
                None => {
                    ManagementGrpcClient::connect(
                        &endpoint,
                        transport,
                        connect_timeout,
                        request_timeout,
                        keys,
                    )
                    .await
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// configuration + credentials (parsed from the NAPI JSON args)
// ---------------------------------------------------------------------------

pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Connector configuration parsed from the `connector_start(configJson)`
/// argument. Holds NO secret material in raw form: the device private key
/// is reduced to an [`EnvelopeKeyPair`] at parse time (its `Debug` exposes
/// the public key only — `crate::envelope`).
#[derive(Debug, Clone)]
pub struct ConnectorConfig {
    pub management_url: String,
    pub transport: GrpcTransport,
    pub keys: EnvelopeKeyPair,
    pub meta: PeerMeta,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    /// N3-7: dev opt-in — export the managed default route even when the
    /// data plane cannot carry traffic (traffic-black-hole risk acknowledged
    /// by the caller). Default FALSE; honored state is logged loudly.
    pub force_default_route: bool,
    /// N3-7: dev opt-in — permit an UNPROTECTED direct management dial
    /// (`connector_start` without a protected socket). NOT upstream
    /// behavior; the production path is `connector_start_with_socket`.
    pub allow_unprotected_management: bool,
    /// **HOST-ONLY（N12a）**：主机联调 CLI 的固定 ICE 端口（`--ice-port` /
    /// 配置字段 `ice_fixed_port`）。`0` = 临时端口（默认；设备壳永不携带
    /// 该字段，设备路径行为逐字节不变）。不新建任何 socket——只改变
    /// seam 所供 UDP socket 的 bind() 端口。
    pub ice_fixed_port: u16,
    /// **HOST-ONLY（N12a）**：显式对外可达候选（`--advertise-candidate` /
    /// 配置字段 `advertised_candidates`），额外的 host 型候选经既有 signal
    /// 路径发给对端。默认为空 = 不通告（设备路径不变）。
    pub advertised_candidates: Vec<crate::ice::Candidate>,
    /// **N13-D1（默认 FALSE，硬要求）**：接入 relay 客户端（`rel://`/`rels://`
    /// 的 NetBird relay，`NetbirdConfig.relay`）。关闭时连接器行为与本增量
    /// 之前完全一致（不启动 relay 客户端、状态 `relay.enabled:false`、不拨
    /// 任何 relay 连接）。
    ///
    /// 理由（T0 Q3 / `docs/n13-relay-increment-plan-20260914.md` §5）：默认
    /// 路由下启用 WSS 前，必须先把 relay 的 **TCP** 端点纳入 N2-H 冻结并排
    /// 除——那属于增量 D2 与设备侧工作，本期不得在设备路径上默认启用。
    pub relay_enabled: bool,
    /// Startup route selection (`route_selection`, optional, **decision B**):
    /// the per-NetID selection state applied to every NetworkMap route list of
    /// THIS connector generation. Absent ⇒ [`RouteSelector::default`] = every
    /// non-exit network selected; the exit-node reconciliation then activates
    /// at most ONE auto-applicable exit (see the contract below).
    ///
    /// Parsed with the SAME reader/validator as the persisted state document
    /// ([`RouteSelector::from_value`]) — malformed values FAIL the whole config
    /// parse (start returns `invalid-config`) instead of silently falling back
    /// to "all selected". The state is stored on the connector for the
    /// generation and read at the ONE filtering point in
    /// [`ConnectorShared::apply_update`]; since T0 e15ac the LIVE setter
    /// (`connector_route_selection_set_json` →
    /// [`ConnectorShared::route_selection_set_at`]) may replace it at runtime,
    /// serialized with the map pipeline, so a toggle needs no restart. This
    /// field changes neither [`RECREATE_MAX`] nor the default-route gate.
    ///
    /// From this commit on, the connector filters through ONE effective entry,
    /// [`effective_routes`] = [`RouteSelector::reconcile_exit_nodes`] THEN
    /// [`RouteSelector::filter_selected_exit_nodes`]. That consumes
    /// `skip_auto_apply` and enforces exit-node exclusivity exactly like
    /// upstream v0.84.0 (`client/internal/routemanager/manager.go:724-846`,
    /// `client/internal/routeselector/routeselector.go:229-256`): without a user
    /// preference only the lexicographically first exit with at least one
    /// auto-applicable row (`skip_auto_apply == false`) is activated; when every
    /// exit is marked `skip_auto_apply` NONE is activated; an explicit user pick
    /// (select or deselect) outranks the flag; `deselect_all` is never undone.
    /// This INTENTIONALLY replaces the v1 "no exit semantics, all exits on"
    /// contract — see `artifacts/upstream-eval-2026-11-30/spec-exit-wiring.md`
    /// §7 step 1.
    pub route_selection: RouteSelector,
    /// L1 peer-auth 身份私钥（可选）：配置 JSON 的 `peer_auth_key`（PKCS#8
    /// Ed25519 PEM 或裸 DER 字符串），与 `private_key` 同一文档、由 ArkTS
    /// 持久化。`None` = 未配置。`PeerAuthKey` 的 `Debug` 只暴露公钥。
    pub peer_auth_key: Option<crate::peer_auth::PeerAuthKey>,
    /// L2 peer-auth 开关（JSON 键 `peer_auth_enabled`，默认 **false**）。
    ///
    /// 严格二态、**不可混用**：
    /// - **开（true）**：登录上报 `PeerKeys.authPubKey`（32 字节原始公钥），
    ///   并消费 Management 下发的 `NetbirdConfig.authToken`（绑定的
    ///   Signal/Relay 身份）。**前提**：Management 0.84.0+ 且已配
    ///   `peerAuth.signingKeyFile`；每个 Signal/Relay 都已用
    ///   `--peer-auth-public-keys` 配好该 Management 公钥。缺任何一项，
    ///   token 要么签不出来、要么验不过。
    /// - **关（false，默认）**：完全 legacy —— 不上报公钥、不读 `authToken`
    ///   （即使服务端意外下发），relay 只走 v1 的
    ///   `token_payload`/`token_signature` 两字段。
    ///
    /// 开 = true 时 `peer_auth_key` 必须存在（解析期强制拒绝缺失）；关时
    /// 即使配了密钥也不上报。服务端打开 `peerAuth.required` 后，关开关会
    /// 同时失去 signal 与 relay（flag day），只应作为回退手段。
    pub peer_auth_enabled: bool,
    /// 证书姿态 S2（可选）：证书存储目录 —— 配置 JSON 的 `cert_store_dir`。
    ///
    /// 目录布局照抄上游 `client/internal/certproof/store.go`（见
    /// [`crate::certproof`] 的模块文档：`<name>.pem` 放 leaf 先的 PEM 链，
    /// `<name>.key` 放 PKCS#8 私钥）。上游用环境变量 `NB_CERT_STORE_DIR`
    /// （`store.go:18-20`）；本仓由壳层把应用沙箱路径（如
    /// `filesDir/netbird-cert-store/`）写进启动 JSON（规格 §5 S4）。
    ///
    /// `None` / 空字符串 = 未配置 = 没有候选证书 = **不发 proof**（与官方
    /// iOS/Android 的零配置同档，不是错误）。存在时 connector 启动即打开只读
    /// 句柄；坏文件/缺私钥/公私钥不配的候选被单独丢弃，不影响连接（S2 只
    /// 打开，不签名不上送——那是 S3）。
    pub cert_store_dir: Option<String>,
}

impl ConnectorConfig {
    /// Parse + validate the `configJson` document.
    ///
    /// Shape (snake_case, matching `config.rs` conventions):
    ///
    /// ```json
    /// {
    ///   "management_url": "https://mgmt.example:443",
    ///   "ca_pem": "-----BEGIN CERTIFICATE-----\n...",
    ///   "server_name": "optional SNI override",
    ///   "private_key": "<base64 std, 32 bytes>",
    ///   "hostname": "ohos-device",
    ///   "os_name": "harmonyos", "os_version": "5.0.0",
    ///   "netbird_version": "0.1.0",
    ///   "connect_timeout_ms": 5000, "request_timeout_ms": 10000,
    ///   "force_default_route": false,
    ///   "allow_unprotected_management": false,
    ///   "relay_enabled": false,
    ///   "ice_fixed_port": 0,
    ///   "advertised_candidates": [],
    ///   "route_selection": {
    ///     "selected_routes": [], "deselected_routes": ["HostInternal"],
    ///     "deselect_all": false
    ///   },
    ///   "peer_auth_key": "-----BEGIN PRIVATE KEY-----\n... (optional)",
    ///   "peer_auth_enabled": false,
    ///   "cert_store_dir": "filesDir/netbird-cert-store (optional)"
    /// }
    /// ```
    ///
    /// `ca_pem` (string or array of strings) is REQUIRED for `https://`
    /// (no system store is used); it is ignored for `http://` (plaintext,
    /// test only). Unknown fields are ignored.
    ///
    /// `route_selection` (optional, decision B): startup route-selection state
    /// (the exact [persisted document](RouteSelector::to_json) shape).
    /// Absent = everything selected; malformed = the whole config is refused
    /// (`invalid-config`), never a silent default.
    ///
    /// `force_default_route` (N3-7, default FALSE): DEVELOPMENT opt-in to
    /// export the managed default route while the data plane is not ready —
    /// that combination is a traffic black hole, so the default is HOLD.
    ///
    /// `allow_unprotected_management` (N3-7, default FALSE): DEVELOPMENT
    /// opt-in for an UNPROTECTED direct management dial via
    /// `connector_start`. NOT upstream behavior; default is REFUSE.
    ///
    /// `relay_enabled` (N13-D1, default FALSE): opt-in to run the relay
    /// client against `NetbirdConfig.relay` from every Sync. The relay TLS
    /// trust root is the SAME `ca_pem` injected here (management
    /// consistency); a `rels://` URL with no usable root is refused typed
    /// (never plaintext-downgraded). With the key absent the device path is
    /// byte-identical to the pre-N13 connector.
    ///
    /// `ice_fixed_port` / `advertised_candidates` (N12a, defaults `0` /
    /// `[]`): **HOST-ONLY** interop tuning for the port-mapping scenario —
    /// the host CLI pins the peer's UDP port and advertises an externally
    /// reachable candidate. Never set by the device shell; absent keys
    /// leave the device path byte-identical (and no socket is created by
    /// either knob — see [`HostIceTuning`]).
    ///
    /// `route_selection` (optional, default = absent = all selected): the
    /// STARTUP selection state, validated BEFORE the first Sync, stored on the
    /// connector and applied to every NetworkMap route list at the single
    /// filtering point. A malformed object — wrong type, bad NetID array,
    /// duplicate key, or a non-object value — makes THIS parse fail, so
    /// `connector_start*` answers `invalid-config`; it never degrades to
    /// "all selected" (no silent fallback).
    ///
    /// T0 e15ac: this is the SEED only. The same state can be replaced live by
    /// `connector_route_selection_set_json`, serialized with the map pipeline,
    /// so a user toggle takes effect without a restart/reconnect.
    ///
    /// `peer_auth_key` (L1, optional): the peer-auth Ed25519 identity key as a
    /// PKCS#8 PEM (or bare DER) string, persisted by the shell like
    /// `private_key`. Absent = not configured. Shape is validated here
    /// (`crate::peer_auth::PeerAuthKey::from_pkcs8`); the peer-auth ENABLE
    /// switch and every login/Signal/Relay use are later increments (L2-L5),
    /// so this field alone changes no behavior.
    ///
    /// `cert_store_dir` (S2, optional): the certificate store directory (the
    /// PEM chain + PKCS#8 key layout of upstream
    /// `client/internal/certproof/store.go`). Absent/empty = no candidate
    /// certificates = no certificate proof, exactly the official mobile apps'
    /// zero-configuration behavior. Duplicate keys are refused; a non-string
    /// value fails the whole config. The directory is opened (read-only) when
    /// the connector starts; S2 never signs or sends anything from it (S3).
    pub fn from_json(text: &str) -> Result<ConnectorConfig, ConfigError> {
        let doc = config::parse_document(text)?;
        let entries = match doc {
            Json::Obj(entries) => entries,
            _ => {
                return Err(ConfigError::Field {
                    field: "(root)",
                    reason: "expected a JSON object".into(),
                })
            }
        };

        let mut management_url: Option<String> = None;
        let mut ca_pem: Vec<Vec<u8>> = Vec::new();
        let mut server_name: Option<String> = None;
        let mut private_key: Option<[u8; 32]> = None;
        let mut hostname = "netbird-ohos".to_string();
        let mut os_name = "harmonyos".to_string();
        let mut os_version = "unknown".to_string();
        let mut netbird_version = "0.1.0".to_string();
        let mut connect_timeout = DEFAULT_CONNECT_TIMEOUT;
        let mut request_timeout = DEFAULT_REQUEST_TIMEOUT;
        let mut force_default_route = false;
        let mut allow_unprotected_management = false;
        let mut ice_fixed_port: u16 = 0;
        let mut advertised_candidates: Vec<crate::ice::Candidate> = Vec::new();
        let mut relay_enabled = false;
        // decision B: the optional startup selection state (absent = default
        // all-selected). Validated here, before any Sync can run.
        let mut route_selection: Option<RouteSelector> = None;
        // L1: optional peer-auth identity key (absent = not configured; the
        // enable switch is `peer_auth_enabled` below).
        let mut peer_auth_key: Option<crate::peer_auth::PeerAuthKey> = None;
        // L2: peer-auth enable switch (absent = false, the legacy behavior).
        let mut peer_auth_enabled: Option<bool> = None;
        // S2: optional certificate store directory (absent = no proofs at all).
        let mut cert_store_dir: Option<String> = None;

        for (key, val) in &entries {
            match key.as_str() {
                "management_url" => management_url = Some(field_str(val, "management_url")?.to_string()),
                "ca_pem" => {
                    ca_pem = match val {
                        Json::Str(pem) => vec![pem.as_bytes().to_vec()],
                        Json::Arr(items) => {
                            let mut out = Vec::with_capacity(items.len());
                            for item in items {
                                out.push(field_str(item, "ca_pem")?.as_bytes().to_vec());
                            }
                            out
                        }
                        _ => {
                            return Err(ConfigError::Field {
                                field: "ca_pem",
                                reason: "expected a PEM string or array of strings".into(),
                            })
                        }
                    };
                }
                "server_name" => server_name = Some(field_str(val, "server_name")?.to_string()),
                "private_key" => {
                    let s = field_str(val, "private_key")?;
                    let raw = base64::engine::general_purpose::STANDARD
                        .decode(s.trim())
                        .map_err(|_| ConfigError::Field {
                            field: "private_key",
                            reason: "not valid base64".into(),
                        })?;
                    let bytes: [u8; 32] = raw.try_into().map_err(|v: Vec<u8>| {
                        ConfigError::Field {
                            field: "private_key",
                            reason: format!("expected 32 bytes, got {}", v.len()),
                        }
                    })?;
                    private_key = Some(bytes);
                }
                "hostname" => hostname = field_str(val, "hostname")?.to_string(),
                "os_name" => os_name = field_str(val, "os_name")?.to_string(),
                "os_version" => os_version = field_str(val, "os_version")?.to_string(),
                "netbird_version" => netbird_version = field_str(val, "netbird_version")?.to_string(),
                "connect_timeout_ms" => {
                    connect_timeout = Duration::from_millis(field_u64(val, "connect_timeout_ms")?)
                }
                "request_timeout_ms" => {
                    request_timeout = Duration::from_millis(field_u64(val, "request_timeout_ms")?)
                }
                "force_default_route" => {
                    force_default_route = field_bool(val, "force_default_route")?
                }
                "allow_unprotected_management" => {
                    allow_unprotected_management =
                        field_bool(val, "allow_unprotected_management")?
                }
                // N13-D1: relay client opt-in (DEFAULT FALSE — device path
                // unchanged; see the field doc for the T0 Q3 rationale).
                "relay_enabled" => relay_enabled = field_bool(val, "relay_enabled")?,
                // decision B: startup route selection. The SAME strict parser
                // utilities as the persisted document (`parse_document` already
                // ran over the whole start config; `from_value` validates this
                // parsed object). Malformed ⇒ this whole parse fails ⇒
                // `connector_start*` reports `invalid-config` (stable token).
                "route_selection" => {
                    if route_selection.is_some() {
                        return Err(ConfigError::Field {
                            field: "route_selection",
                            reason: "duplicate field".into(),
                        });
                    }
                    route_selection = Some(
                        RouteSelector::from_value(val).map_err(|e| ConfigError::Field {
                            field: "route_selection",
                            reason: e.to_string(),
                        })?,
                    );
                }
                // N12a HOST-ONLY tuning (never set by the device shell —
                // absent keys keep the device path byte-identical).
                "ice_fixed_port" => {
                    let p = field_u64(val, "ice_fixed_port")?;
                    if p == 0 || p > u16::MAX as u64 {
                        return Err(ConfigError::Field {
                            field: "ice_fixed_port",
                            reason: "must be a UDP port in 1..=65535".into(),
                        });
                    }
                    ice_fixed_port = p as u16;
                }
                "advertised_candidates" => {
                    let items = match val {
                        Json::Arr(items) => items,
                        _ => {
                            return Err(ConfigError::Field {
                                field: "advertised_candidates",
                                reason: "expected an array of \"ip:port\" strings".into(),
                            })
                        }
                    };
                    for item in items {
                        let s = field_str(item, "advertised_candidates")?;
                        match crate::ice::parse_advertised_candidate(s) {
                            Ok(c) => advertised_candidates.push(c),
                            Err(e) => {
                                return Err(ConfigError::Field {
                                    field: "advertised_candidates",
                                    reason: format!("{e}"),
                                })
                            }
                        }
                    }
                }
                // L1: optional peer-auth identity key — shape-checked at parse
                // time; absent = not configured.
                "peer_auth_key" => {
                    if peer_auth_key.is_some() {
                        return Err(ConfigError::Field {
                            field: "peer_auth_key",
                            reason: "duplicate field".into(),
                        });
                    }
                    let s = field_str(val, "peer_auth_key")?;
                    let key = crate::peer_auth::PeerAuthKey::from_pkcs8(s.as_bytes()).map_err(
                        |e| ConfigError::Field {
                            field: "peer_auth_key",
                            reason: e.to_string(),
                        },
                    )?;
                    peer_auth_key = Some(key);
                }
                // L2: peer-auth enable switch (default false; true requires
                // the identity key — checked right after the loop).
                "peer_auth_enabled" => {
                    if peer_auth_enabled.is_some() {
                        return Err(ConfigError::Field {
                            field: "peer_auth_enabled",
                            reason: "duplicate field".into(),
                        });
                    }
                    peer_auth_enabled = Some(field_bool(val, "peer_auth_enabled")?);
                }
                // S2: optional certificate store directory. Duplicate keys are
                // refused (config::parse_document keeps both); an empty value
                // means "not configured" (the shell may pass "" when unset).
                "cert_store_dir" => {
                    if cert_store_dir.is_some() {
                        return Err(ConfigError::Field {
                            field: "cert_store_dir",
                            reason: "duplicate field".into(),
                        });
                    }
                    let dir = field_str(val, "cert_store_dir")?.trim();
                    if !dir.is_empty() {
                        cert_store_dir = Some(dir.to_string());
                    }
                }
                _ => {} // unknown fields ignored
            }
        }

        let management_url = management_url.ok_or_else(|| ConfigError::Field {
            field: "management_url",
            reason: "missing field".into(),
        })?;
        let private_key = private_key.ok_or_else(|| ConfigError::Field {
            field: "private_key",
            reason: "missing field".into(),
        })?;
        // L2: 二态不可混 —— 开但缺身份密钥就无法上报 authPubKey；解析期拒绝。
        let peer_auth_enabled = peer_auth_enabled.unwrap_or(false);
        if peer_auth_enabled && peer_auth_key.is_none() {
            return Err(ConfigError::Field {
                field: "peer_auth_enabled",
                reason: "requires 'peer_auth_key' (PKCS#8 Ed25519 private key): enabling \
                         peer-auth reports authPubKey and consumes authToken, so the \
                         identity key must be configured in the same document"
                    .into(),
            });
        }

        // Transport pre-flight: https needs an injected trust root (no
        // system store — see crate::grpc module docs); http is plaintext.
        let transport = if management_url.starts_with("https://") {
            if ca_pem.is_empty() {
                return Err(ConfigError::Field {
                    field: "ca_pem",
                    reason: "https:// endpoint requires an injected CA PEM (no system store is used)"
                        .into(),
                });
            }
            let mut tls = crate::grpc::GrpcTlsConfig::new(ca_pem);
            if let Some(name) = server_name {
                tls = tls.with_server_name(name);
            }
            GrpcTransport::Tls(tls)
        } else {
            GrpcTransport::Plaintext
        };

        Ok(ConnectorConfig {
            management_url,
            transport,
            keys: EnvelopeKeyPair::from_secret_bytes(&private_key),
            meta: PeerMeta { hostname, os_name, os_version, netbird_version },
            connect_timeout,
            request_timeout,
            force_default_route,
            allow_unprotected_management,
            ice_fixed_port,
            advertised_candidates,
            relay_enabled,
            route_selection: route_selection.unwrap_or_default(),
            peer_auth_key,
            peer_auth_enabled,
            cert_store_dir,
        })
    }
}

/// 证书姿态 S2：按 `cert_store_dir` 打开只读证书存储（**目录内容快照**）。
///
/// `None`（未配置）⇒ 不打开；目录不存在 ⇒ 空 store（`Ok(empty)`，不是
/// 错误）；打不开 / 不是目录 ⇒ `None` 并只记一行**脱敏**状态。无论哪种分支
/// 都不影响连接——上游把「没有候选证书」同样当成「不发 proof」
/// （`collect.go:50-59`）。S3 在每次 challenge generation 变化时重新调用它
/// 枚举目录（证书轮换无需重启会话），启动路径与单测也共用这一个入口。
fn open_cert_proof_store(
    dir: Option<&str>,
) -> Option<Arc<crate::certproof::CertProofStore>> {
    let dir = dir?;
    match crate::certproof::CertProofStore::open(std::path::Path::new(dir)) {
        Ok(store) => {
            // 只有条数/算法名（`CertProofStore::summary_line`），没有 PEM。
            hilog::emit_evidence(&store.summary_line());
            Some(Arc::new(store))
        }
        Err(err) => {
            hilog::emit_evidence(&format!(
                "certproof: store unavailable ({}) — no proof will be sent",
                err.token()
            ));
            None
        }
    }
}

/// 证书姿态 S3：`SyncMeta` 上送的窄接缝。
///
/// 生产实现 [`GrpcCertProofSender`] 持一份**已登录**的 management 客户端克隆，
/// 在 connector 的 tokio 运行时上发起独立 rpc——**不阻塞** Sync 路径，失败只记
/// 一行分类日志（上游 `sendMetaWithProofs` 同样把失败留给 watcher，
/// `engine_certposture.go:375-390` @v0.84.0）。单测注入计数桩，不需要网络。
pub(crate) trait CertProofSender: Send + Sync {
    /// Upload `proofs` via `SyncMeta`. MUST NOT block or fail the caller.
    fn send(&self, proofs: Vec<crate::grpc::proto::CertificateProof>);
}

/// 生产 `SyncMeta` 上送（登录成功后安装，见
/// [`ConnectorShared::arm_cert_proof_sender`]）。日志只含**条数与算法名**：
/// proof 里的 nonce / 证书链 / 签名绝不进 hilog（仓内红线
/// `docs/evidence-schema.md:137`）。
struct GrpcCertProofSender {
    client: ManagementGrpcClient,
    meta: PeerMeta,
}

impl CertProofSender for GrpcCertProofSender {
    fn send(&self, proofs: Vec<crate::grpc::proto::CertificateProof>) {
        let wire = crate::grpc::build_peer_system_meta_with_proofs(&self.meta, proofs);
        let count = wire.certificate_proofs.len();
        let algs = cert_proof_algorithms(&wire.certificate_proofs);
        let mut client = self.client.clone();
        // Fire-and-forget on the connector runtime: the Sync stream (another
        // rpc on the same channel) is never held up by the upload.
        global_runtime().spawn(async move {
            match client.sync_meta(wire).await {
                Ok(()) => hilog::emit_evidence(&format!(
                    "connector: cert-posture SyncMeta sent proofs={count} algs=[{algs}]"
                )),
                Err(err) => hilog::emit_evidence(&format!(
                    "connector: cert-posture SyncMeta failed ({})",
                    ErrorClass::from_management(&err).as_str()
                )),
            }
        });
    }
}

/// 去重后的 `sigAlg` 名列表——只用于**脱敏**日志（proof 内容不进日志）。
fn cert_proof_algorithms(proofs: &[crate::grpc::proto::CertificateProof]) -> String {
    let mut algs: Vec<&str> = Vec::new();
    for proof in proofs {
        let alg = proof.sig_alg.as_str();
        if !algs.contains(&alg) {
            algs.push(alg);
        }
    }
    algs.join(",")
}

/// N12a HOST-ONLY interop tuning carried into the production orchestrator
/// (`ConnectorHandle::spawn`; built from [`ConnectorConfig`] at the start
/// seams). Every device config leaves both fields at their defaults
/// (`0` / empty), which keeps the device path byte-identical: no extra
/// socket is created anywhere — the fixed port only changes the `bind()`
/// of a seam-provided UDP socket, and advertised candidates are extra
/// SIGNAL entries, not sockets. See
/// `docs/self-hosted-interop-plan.md` §端口映射 / 对外候选.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostIceTuning {
    /// `0` = ephemeral (default).
    pub ice_fixed_port: u16,
    /// Extra host-type candidates signaled verbatim.
    pub advertised_candidates: Vec<crate::ice::Candidate>,
}

impl HostIceTuning {
    /// The defaults (`0` / empty): the exact pre-N12a behavior.
    pub fn is_default(&self) -> bool {
        self.ice_fixed_port == 0 && self.advertised_candidates.is_empty()
    }

    /// Extract the HOST-ONLY tuning from a parsed config (the start seams'
    /// single construction point).
    pub fn from_config(cfg: &ConnectorConfig) -> Self {
        HostIceTuning {
            ice_fixed_port: cfg.ice_fixed_port,
            advertised_candidates: cfg.advertised_candidates.clone(),
        }
    }
}

/// N13-D1: injected seams for the relay client a connector runs. The same
/// pattern as [`SignalMaterial`]: production builds one value at the start
/// seams ([`RelayMaterials::from_connector_transport`]); tests inject a
/// virtual clock / scripted dialer / no-op TLS connector.
#[derive(Clone)]
pub struct RelayMaterials {
    /// Time source for token expiry and every relay deadline (injected in
    /// tests; [`SystemClock`] in production).
    pub clock: Arc<dyn crate::relay_client::RelayClock>,
    /// Transport seam ([`crate::relay_client::ProtectedRelayDialer`] in
    /// production; host tests may explicitly inject a bare TCP dialer).
    pub dialer: Arc<dyn crate::relay_client::RelayDialer>,
    /// TLS connector for `rels://`. `None` = `rels://` is refused typed
    /// (`TlsRequired`) BEFORE any wire byte — never plaintext-downgraded.
    pub tls: Option<Arc<dyn crate::relay_client::RelayTlsConnector>>,
}

impl RelayMaterials {
    /// Production materials: system clock, per-dial protected TCP socket and
    /// — when the management transport carries an injected CA (`ca_pem`) —
    /// a rustls connector trusting exactly those roots. Without a socket
    /// supply, the relay dialer refuses to connect.
    pub fn from_connector_transport(
        transport: &GrpcTransport,
        supply: Option<Arc<crate::socket_supply::SocketSupply>>,
    ) -> Self {
        let tls = match transport {
            GrpcTransport::Tls(tls_cfg) => {
                // A root set the TLS connector cannot use (empty/unparseable
                // PEM) fails CLOSED here — `tls: None` means every `rels://`
                // dial is later refused typed (`TlsRequired`), never
                // plaintext-downgraded. No panic crosses the NAPI boundary.
                match crate::relay_client::RustlsRelayTlsConnector::new(
                    tls_cfg.root_certs_pem.clone(),
                ) {
                    Ok(connector) => {
                        Some(Arc::new(connector) as Arc<dyn crate::relay_client::RelayTlsConnector>)
                    }
                    Err(_) => None,
                }
            }
            GrpcTransport::Plaintext => None,
        };
        RelayMaterials {
            clock: Arc::new(crate::relay_client::SystemClock),
            dialer: Arc::new(crate::relay_client::ProtectedRelayDialer::new(supply)),
            tls,
        }
    }
}

impl core::fmt::Debug for RelayMaterials {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Shape only: seams are trait objects and carry no secret material.
        f.debug_struct("RelayMaterials")
            .field("clock", &"injected")
            .field("dialer", &"injected")
            .field("tls", &self.tls.is_some())
            .finish()
    }
}

/// N13-D1: everything a spawned connector needs to run the relay client —
/// the LOCAL peer's WireGuard public key (relay peerID source, relay spec
/// §3.2) and the injected seams. Built only when `relay_enabled` is set.
#[derive(Clone, Debug)]
pub struct RelayAttach {
    pub wg_pubkey_b64: String,
    /// L4: the peer-auth Ed25519 identity key the relay v2 proof is signed
    /// with. `Some` exactly when the start config has `peer_auth_enabled`
    /// and supplied `peer_auth_key` (config parsing rejects enabled-without-
    /// key); the v2 path refuses to dial when it is absent. Sensitive:
    /// `PeerAuthKey`'s own `Debug` prints the public key only.
    pub peer_auth_key: Option<crate::peer_auth::PeerAuthKey>,
    pub materials: Arc<RelayMaterials>,
}

/// 2026-10-12: what a connect may still carry is the SETUP KEY only. The
/// management JWT is deliberately NOT a connect credential any more: upstream
/// keeps no token on disk (`client/internal/profilemanager/config.go:62-135`
/// has no token field) and uses it only inside the interactive login action
/// that runs before the engine starts (`client/android/client.go:194-215`).
/// In this shell that action is the UI-process [`crate::account_auth`] NAPI,
/// so every connect is token-less — account mode sends `{}`.
/// L2 adds NO connect credential from the credentials document: the peer-auth
/// identity key is injected here by the START CONFIG (`peer_auth_key`, only
/// when `peer_auth_enabled`), never parsed from this JSON.
/// Manual `Debug`: the field is a secret and must never format through.
#[derive(Clone, Default)]
pub struct ConnectorSecrets {
    /// Pre-authorized setup key (empty when absent — account mode).
    pub setup_key: String,
    /// L2 peer-auth switch copied from [`ConnectorConfig::peer_auth_enabled`]
    /// at start. The relay diagnostics read it (bound-token vs legacy).
    pub peer_auth_enabled: bool,
    /// L2 peer-auth identity key, injected by the start seams ONLY when the
    /// switch is on (so `Some` below is exactly "enabled and configured").
    /// Sensitive: `PeerAuthKey`'s own `Debug` prints the public key only and
    /// this struct never formats the key either.
    pub peer_auth_key: Option<crate::peer_auth::PeerAuthKey>,
}

impl ConnectorSecrets {
    /// The `PeerKeys` of one login: L2 reports the peer-auth public key (32
    /// raw bytes, NOT base64) ONLY when the switch is on and the key exists;
    /// every other case is the legacy empty set.
    fn peer_key_set(&self) -> PeerKeySet {
        peer_login_keys(self.peer_auth_enabled, self.peer_auth_key.as_ref())
    }

    /// Parse `{"setup_key": "..."}`. 2026-10-12: the setup key may be absent
    /// (account mode) and the JWT key is GONE — a normal connect identifies the
    /// peer by its persistent WireGuard public key alone (upstream
    /// `GrpcClient::Login`, grpc.go:650-656). An unknown `jwt`/`jwt_token` key
    /// is ignored like every other unknown field.
    pub fn from_json(text: &str) -> Result<ConnectorSecrets, ConfigError> {
        let doc = config::parse_document(text)?;
        let entries = match doc {
            Json::Obj(entries) => entries,
            _ => {
                return Err(ConfigError::Field {
                    field: "(root)",
                    reason: "expected a JSON object".into(),
                })
            }
        };
        let mut secrets = ConnectorSecrets::default();
        for (key, val) in &entries {
            match key.as_str() {
                "setup_key" => secrets.setup_key = field_str(val, "setup_key")?.to_string(),
                _ => {}
            }
        }
        Ok(secrets)
    }
}

// Debug redaction: never print secret material (credential discipline).
impl core::fmt::Debug for ConnectorSecrets {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConnectorSecrets")
            .field("setup_key", &"REDACTED")
            .field("peer_auth_enabled", &self.peer_auth_enabled)
            .field("peer_auth_key", &self.peer_auth_key.as_ref().map(|_| "REDACTED"))
            .finish()
    }
}

/// L5: the ONE rule deciding whether a login carries `PeerKeys.authPubKey`.
///
/// Switch ON **and** an identity key present ⇒ the 32 raw Ed25519 public-key
/// bytes (management base64-encodes server-side, `peer_auth.go:25`); every
/// other combination ⇒ the legacy empty value (no field on the wire). Shared
/// by the connector's connect login (via [`ConnectorSecrets::peer_key_set`])
/// and the UI process's interactive login action (`crate::account_auth`), so
/// the two entry points can never disagree about the switch.
pub fn peer_login_keys(
    enabled: bool,
    key: Option<&crate::peer_auth::PeerAuthKey>,
) -> PeerKeySet {
    let auth_pub_key = if enabled {
        key.map(|key| key.public_key().to_vec()).unwrap_or_default()
    } else {
        Vec::new()
    };
    PeerKeySet { auth_pub_key, ..Default::default() }
}

/// L5 diagnostic text — switch ON but the server still issues legacy
/// credentials (no `authToken`). Not an error: the client keeps the legacy
/// relay path and says why (Management older than 0.84.0 / no
/// `peerAuth.signingKeyFile`, or this peer has not registered its
/// `authPubKey` yet).
pub const PEER_AUTH_LEGACY_SERVER_DIAG: &str = "connector: peer_auth enabled but server \
     issued legacy credentials (no authToken) — using the legacy relay token path; the \
     server has not enabled peer-auth or this client's authPubKey is not yet registered";

// ---------------------------------------------------------------------------
// shared state + status
// ---------------------------------------------------------------------------

/// decision B: the UNFILTERED route catalog of one applied NetworkMap.
///
/// The selection filter runs only on the EFFECTIVE map handed to the shell/WG
/// seams; this copy keeps every advertised candidate (including user-disabled
/// HA rows) so the future public catalog can list them with their `enabled`
/// flag. Pure data, no secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AdvertisedRoutes {
    /// `NetworkMap.serial` of the snapshot these rows came from.
    serial: u64,
    /// Every advertised managed route, in map order (unfiltered).
    routes: Vec<crate::network_map::ManagedRoute>,
}

/// T0 e15ac: outcome of one live route-selection update
/// ([`ConnectorShared::route_selection_set_at`]) — the data behind the
/// `connector_route_selection_set_json` document. Public routing material only
/// (NetIDs/prefixes are not even rendered here; just prefixes and counts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RouteSelectionOutcome {
    /// A NetworkMap was applied: the advertised catalog exists, so the
    /// selection was filtered against it and the seams were updated.
    available: bool,
    /// The stored selection actually changed (an identical re-send is still
    /// applied, idempotently, and reports `false`).
    changed: bool,
    /// The EFFECTIVE route set after the update (default-route gate applied), in
    /// map order — exactly what the platform config should hold.
    desired_routes: Vec<String>,
    /// The platform route set must be replaced for `desired_routes` to take
    /// effect (see [`recreate_needed_for`]).
    recreate_needed: bool,
    /// The WG seam refused the filtered routes: state updated, data plane not.
    wg_apply_failed: bool,
}

/// T0 e15ac: does the platform route set have to be replaced?
///
/// Compares the PREFIX SET, not the row list: the platform installs one route
/// per prefix, so an HA owner/metric swap on the same prefixes (management can
/// move which peer serves a network, and the WG device picks the actual owner
/// per session, without changing the advertised prefixes) must NOT ask for an OS
/// replace — the WG table is re-applied either way. An UNKNOWN applied set
/// (`None`: the shell never ACKed one, e.g. an older shell) always reports the
/// need, so the signal is never silently absent.
///
/// T0 native5f: the same rule now ALSO governs the automatic
/// `recreate.required` signal in [`ConnectorShared::refresh_net_gate_at`], so
/// the setter's `recreate_needed` and the watcher's auto signal can never
/// disagree about a row-shape-only change (an HA owner swap on unchanged
/// prefixes must not consume the [`RECREATE_MAX`] / [`RECREATE_COOLDOWN_MS`]
/// budget). The budget, the cooldown, the ACK kinds and the frozen
/// `connector_status` fields are unchanged.
fn recreate_needed_for(desired: &[String], applied: Option<&[String]>) -> bool {
    let Some(applied) = applied else {
        return true;
    };
    let mut desired: Vec<&str> = desired.iter().map(String::as_str).collect();
    let mut applied: Vec<&str> = applied.iter().map(String::as_str).collect();
    desired.sort_unstable();
    desired.dedup();
    applied.sort_unstable();
    applied.dedup();
    desired != applied
}

/// 证书姿态 S1/S2（certificate posture）：management 下发的 certificate-posture
/// challenge 的**存储**。
///
/// 上游把绑定 peer WG 公钥 + 12h 时间窗的 nonce 随 Login 响应、首个 Sync
/// 响应与每次推送的 update 下发（@v0.84.0 `server.go:795`、`:1035`、
/// `peer_update_handler.go:131`），客户端接受当前/前/后一窗
/// （`challenge.go:137-140`）——所以这里同时保留 current 与 previous 两个。
///
/// 本类型只保存：S1 收 nonce；S2 选链还需要 `ca_certificates`（上游挑战里的
/// CA PEM，`management.proto:777-782`），所以连同 nonce 一起留着；S3 才用它
/// 们在 `crate::certproof` 里签名并上送。
/// `received_at_ms` 由调用方注入（unix 毫秒），本类型自己绝不读时钟。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CertPostureState {
    /// 当前 challenge 的 nonce（`None` = 尚未收到）。
    pub challenge: Option<Vec<u8>>,
    /// 上一个收到过的 challenge（上游接受的「前一窗」）。
    pub previous_challenge: Option<Vec<u8>>,
    /// 当前 challenge 的 CA PEM 列表（原样保存；S2 用它挑能链到这些 CA 的
    /// 证书，`shared/management/certposture/chain.go:15-22`）。空 = 该
    /// challenge 没有 CA，按上游规则不发 proof。
    pub ca_certificates: Vec<String>,
    /// 上一个 challenge 的 CA PEM 列表（与 [`Self::previous_challenge`] 配对；
    /// 前一窗 nonce 仍被 management 接受，S3 要复用它签名时缺了这份 CA 就选
    /// 不出链）。
    pub previous_ca_certificates: Vec<String>,
    /// 最近一次 challenge 变化时的注入时钟（unix 毫秒）；0 = 尚未收到。
    pub received_at_ms: u64,
    /// challenge 变化次数：每收到一个**不同**的非空 nonce 才 +1，同一窗口内
    /// 的重复下发不变。
    pub generation: u64,
}

impl CertPostureState {
    /// 喂入一次观察到的 challenge（`None` / 空 nonce = 本次响应没带，保持
    /// 原状；重复的同一 nonce + 同一 CA 集合也不算变化）。
    ///
    /// 变化时：previous ← current、current ← new、generation + 1，并返回要写入
    /// hilog 的观测行。观测行只含 generation、nonce 长度与 CA 条数——challenge
    /// 内容（nonce 字节 / CA PEM 正文）绝不进日志（仓内红线，
    /// `docs/evidence-schema.md:137`）。
    fn observe(
        &mut self,
        challenge: Option<crate::grpc::proto::CertificateChallenge>,
        now_ms: u64,
    ) -> Option<String> {
        let challenge = challenge.filter(|challenge| !challenge.nonce.is_empty())?;
        let new_nonce = challenge.nonce;
        let new_ca_certificates = challenge.ca_certificates;
        if self.challenge.as_deref() == Some(new_nonce.as_slice())
            && self.ca_certificates == new_ca_certificates
        {
            return None;
        }
        self.previous_challenge = self.challenge.replace(new_nonce);
        self.previous_ca_certificates =
            core::mem::replace(&mut self.ca_certificates, new_ca_certificates);
        self.received_at_ms = now_ms;
        self.generation = self.generation.saturating_add(1);
        Some(format!(
            "connector: cert-posture challenge generation={} len={} cas={} (contents redacted)",
            self.generation,
            self.challenge.as_ref().map_or(0, Vec::len),
            self.ca_certificates.len(),
        ))
    }
}

/// 证书姿态 S3：为**当前 challenge generation** 算好的 proof 缓存。
///
/// 上游把「收集」（签名，可能卡在 token/keychain 上）与「同步路径挂载」分开：
/// 收集只由 posture watcher 做，sync 路径只挂缓存
/// （`engine_certposture.go:204-214`、`:261-285` @v0.84.0）。本仓的最小实现
/// **只在 generation 变化时收集一次**（不搬上游 1 分钟轮询 + 5 分钟重试）：
///
/// - `for_generation` = 这份 proof 回答的 generation；同一个 generation 不再
///   重算、也不再 `SyncMeta`（去重键 = `for_generation` + `chain_fingerprint`）。
/// - `chain_fingerprint` = 已证明的**链集合**指纹（与顺序无关，不含 nonce /
///   签名，`crate::certproof::proofs_fingerprint`，上游 `provenChainsKey`）。
///   nonce 变化（generation 变化）仍会重签重发：每次签名不同，且 management
///   只接受当前/邻窗 nonce。
///
/// `Debug` 只打印条数与 generation：proof 内的 nonce / 链 / 签名不进日志。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CertProofCache {
    /// 当前 generation 的 proof（空 = 没有可证明的链）。
    pub proofs: Vec<crate::grpc::proto::CertificateProof>,
    /// 这份 proof 回答的 challenge generation（0 = 尚未计算）。
    pub for_generation: u64,
    /// 已证明链集合的指纹（去重键的后半；空串 = 空集）。
    pub chain_fingerprint: String,
}

impl core::fmt::Debug for CertProofCache {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CertProofCache")
            .field("proofs", &self.proofs.len())
            .field("for_generation", &self.for_generation)
            .finish()
    }
}

/// S3: the Sync session reads the cache at every `connect()`; the sync path
/// itself never collects — the collection happens when a NEW challenge
/// generation is observed (upstream `attachCertificateProofs`,
/// `engine_certposture.go:204-214`).
impl crate::sync::CertificateProofSource for ConnectorShared {
    fn certificate_proofs(&self) -> Vec<crate::grpc::proto::CertificateProof> {
        self.cert_proof_cache.lock_poison().proofs.clone()
    }
}

/// The ONE effective-route entry for managed routes: reconcile the exit-node
/// selection against this map, THEN filter with the selector's exit rule.
///
/// Order is the contract (upstream `DefaultManager.UpdateRoutes`,
/// `client/internal/routemanager/manager.go:445-447` @v0.84.0): the reconcile
/// REWRITES the selection state (`SetExclusiveExitNode`,
/// `manager.go:838-846`), and only the rewritten state can express "at most one
/// exit is active". [`RouteSelector::filter_selected_exit_nodes`] alone keeps
/// EVERY non-deselected auto-applicable exit, so calling it without the
/// reconcile would wire nothing.
///
/// Both production call sites come through here — the map pipeline
/// ([`ConnectorShared::apply_update`]) and the LIVE setter
/// ([`ConnectorShared::route_selection_set_at`]) — while
/// [`AdvertisedRoutes`] keeps snapshotting the UNFILTERED map. Semantics
/// (upstream v0.84.0, pinned commit
/// `f5707c348532a4b15ea39fb53264339f6045932c`):
/// no user preference ⇒ activate only the lexicographically first exit with at
/// least one auto-applicable row (`skip_auto_apply == false`); every exit marked
/// `skip_auto_apply` ⇒ activate none; an explicit user pick (select or
/// deselect) overrides the flag; `deselect_all` is never undone by
/// management. This is the intended replacement of the v1 "all exits on"
/// contract — see `artifacts/upstream-eval-2026-11-30/spec-exit-wiring.md`
/// §3 and §7 step 1.
fn effective_routes(
    selection: &mut RouteSelector,
    routes: &[crate::network_map::ManagedRoute],
) -> Vec<crate::network_map::ManagedRoute> {
    selection.reconcile_exit_nodes(routes);
    selection.filter_selected_exit_nodes(routes)
}

#[derive(Debug)]
struct StateInner {
    machine: StateMachine,
    last_error: Option<ErrorClass>,
    last_update_unix: Option<i64>,
    last_serial: u64,
    peer_count: usize,
    route_count: usize,
    deadline: SessionDeadline,
    reconnects: u64,
    wg_apply_failed: bool,
    wg_apply_errors: u64,
    logout_ok: Option<bool>,
    started_at_unix: Option<i64>,
    /// Last applied shell network-config snapshot (N3-6); `None` until the
    /// first NetworkMap arrives, reset on stop.
    net_config: Option<ShellNetworkConfig>,
    /// N7: the UNGATED route list of the last applied map (same rendering as
    /// the snapshot's routes). `refresh_net_gate` rebuilds the snapshot's
    /// gated `routes` from here when live data-plane readiness moves the
    /// default-route decision between reads.
    ///
    /// The startup route selection (`route_selection`) is ALREADY applied: this
    /// list is built from the effective (filtered) map, so a user-disabled
    /// network can never be re-exported by a later gate refresh.
    net_routes_all: Vec<ShellRouteEntry>,
    /// decision B: the route selection of THIS connector. Seeded from the
    /// start config (`route_selection`) before the first Sync and read at the
    /// ONE effective entry in `apply_update`. T0 e15ac: the generation-fixed
    /// rule is GONE — the live selection setter
    /// ([`ConnectorShared::route_selection_set_at`], reached from
    /// `connector_route_selection_set_json`) mutates it under `route_apply`,
    /// so a map apply and a preference change can never interleave. It stays
    /// a single field read through the same [`effective_routes`] helper
    /// (exit reconcile ⇒ exit-aware filter), so there is exactly one selection
    /// semantics in the client. Reconcile MUTATES this state (it is the single
    /// exit's source of truth), which is why `routes_json` already reports the
    /// reconciled verdict the shell persists.
    route_selection: RouteSelector,
    /// decision B: the UNFILTERED advertised route catalog of the last applied
    /// NetworkMap (`None` before the first map / after stop). Kept separate
    /// from `net_routes_all` on purpose: the future public catalog must show
    /// user-disabled candidates (and their `enabled` flag) even though the
    /// effective map excludes them. Cleared on stop like the snapshot.
    advertised_routes: Option<AdvertisedRoutes>,
    /// N3-7: the (dev opt-in) force flag for the default-route gate.
    force_default_route: bool,
    /// N8: the route set the shell last reported as APPLIED to the platform
    /// VpnConfig at its (re)create() time (`None` = the shell never ACKed —
    /// e.g. an older shell; recreate signaling stays silent in that case).
    applied_route_set: Option<Vec<String>>,
    /// N8: monotonic anchor of the last COMPLETED recreate (cooldown).
    last_recreate_ms: Option<u64>,
    /// N8: the controlled-recreate state machine (required/count/exhausted).
    recreate: RecreateStatus,
}

/// State shared between the connector worker tasks and the status/stop
/// entry points. All mutation is mutex-guarded; the six-state machine is
/// `crate::state::StateMachine` driven through guarded (legal-only)
/// transitions.
struct ConnectorShared {
    inner: Mutex<StateInner>,
    /// 证书姿态 S1：management 下发的 certificate-posture challenge（Login 与
    /// Sync 两处写入；见 [`CertPostureState`]）。独立叶子锁：只在
    /// `apply_update` / Login 成功后短暂持有，emit 观测行在锁外完成，绝不与
    /// `inner` 或数据面锁嵌套。
    cert_posture: Mutex<CertPostureState>,
    /// 证书姿态 S2：本次会话的证书存储**目录**（`ConnectorConfig.cert_store_dir`
    /// 存在时在 [`ConnectorHandle::spawn_with_relay_selected`] 里写入一次；
    /// `None` = 没配置）。目录**内容不缓存**：S3 在每次 challenge generation
    /// 变化时重新枚举（见 [`Self::cert_proof_store`]），所以证书热轮换在下一次
    /// generation 生效，不再需要重启会话——与上游每次收集重新读目录一致
    /// （`client/internal/certproof/store.go:90-110` @v0.84.0）。
    cert_store_dir: OnceLock<String>,
    /// 证书姿态 S3：当前 challenge generation 的 proof 缓存（独立叶子锁；
    /// sync 路径只读，收集只在 generation 变化时发生一次）。见
    /// [`CertProofCache`]。
    cert_proof_cache: Mutex<CertProofCache>,
    /// 证书姿态 S3：proof 签在 peer 的 WG 公钥上（32B），spawn 时由
    /// [`ManagementFactory::wg_pub_key_bytes`] 注入一次。`None` = 工厂不知道
    /// 身份密钥（测试桩）⇒ 不签名，行为与「没有 store」相同。
    cert_wg_pub_key: OnceLock<[u8; crate::certproof::WG_PUB_KEY_LEN]>,
    /// 证书姿态 S3：`SyncMeta` 上送接缝，登录成功后安装一次（生产
    /// [`GrpcCertProofSender`]；单测计数桩）。见
    /// [`ConnectorShared::arm_cert_proof_sender`]。
    cert_proof_sender: OnceLock<Arc<dyn CertProofSender>>,
    running: AtomicBool,
    /// N5c: per-peer ICE orchestrator (set once at spawn; unit tests that
    /// build `ConnectorShared::new` directly simply run without ICE).
    ice: std::sync::OnceLock<Arc<Mutex<PeerIceOrchestrator>>>,
    /// N5c: the protected-UDP source behind the ICE orchestrator. It is the
    /// STUN hostname's protected-DNS resolver ([`crate::ice::ProtectedUdpFdSource::
    /// refresh_stun_dns`]) and, on the HOST, the supply the ONE shared mux is
    /// built from (`PeerIceOrchestrator::arm_mux`).
    ///
    /// STAGE 4 (official-alignment §2.7): the DEVICE shell no longer feeds it —
    /// the ICE plane takes no per-session socket any more, and the mux is built
    /// over the WG outer socket. The queue counters therefore stay at zero on
    /// device (the device NAPI feed entry is gone); the source itself stays for
    /// the two jobs above.
    ice_sockets: std::sync::OnceLock<Arc<crate::ice::ProtectedUdpFdSource>>,
    /// N5d: the real signal link runtime (set once at spawn when
    /// [`SignalMaterial`] was provided; unit tests that build
    /// `ConnectorShared::new` directly simply run without signal).
    signal: std::sync::OnceLock<Arc<SignalRuntime>>,
    /// N13-D1: relay opt-in — `false` keeps the device path relay-free
    /// (hard default; the T0 Q3/D2 rationale is on [`ConnectorConfig`]).
    relay_enabled: bool,
    /// L2 peer-auth switch — decides which relay credential form is consumed
    /// (`authToken` bound token vs the legacy two fields). `false` keeps the
    /// pre-L2 behavior byte for byte.
    peer_auth_enabled: bool,
    /// L5 diagnostics: the generation actually HAS a peer-auth identity key
    /// (config `peer_auth_key` present AND the switch on). A boolean fact
    /// only — never the key. Distinct from [`Self::peer_auth_enabled`]: the
    /// start config refuses enabled-without-key, but test constructions may
    /// reach this type directly.
    peer_auth_has_key: bool,
    /// N13-D1: LOCAL WG public key + injected seams (set at spawn; `None`
    /// = relay never attachable).
    relay_attach: Option<RelayAttach>,
    /// N13-D1: the live relay client slot. `client` is started by the first
    /// `NetbirdConfig.relay` sync and stays (after `stop_relay` it is kept
    /// only so status can render its terminal `Dead` state — the worker is
    /// gone by then, so it can never be reused). Lock order: `inner` BEFORE
    /// `relay` — never the reverse.
    relay: Mutex<RelaySlot>,
    /// N13-D2: the WG relay-carrier orchestrator (created at the first relay
    /// client start; only when the WG seam is carrier-capable). Held through
    /// an `Arc` slot (not a bare `OnceLock`) because the SIGNAL runtime shares
    /// it: a received OFFER/ANSWER must reach
    /// [`RelayCarrier::request_lane`] — the upstream `WorkerRelay.OnNewOffer`
    /// trigger, worker_relay.go:44-90 — and the signal runtime is built before
    /// the carrier exists.
    relay_carrier: Arc<std::sync::OnceLock<std::sync::Arc<RelayCarrier>>>,
    /// N13-D2: the WG seam the carrier lanes attach to (set at spawn, with
    /// the relay opt-in only).
    relay_wg: std::sync::OnceLock<std::sync::Arc<dyn WgPeerApplier>>,
    /// ALIGN guard（0.0.28）: the relay plane → ICE plane bridge, shared by
    /// the carrier (producer: per-peer lane-disconnect events, the shared
    /// relay transport state, the remote's relay support) and the ICE
    /// orchestrator (consumer: `guard_reset` per event, classification
    /// inputs). Created with the CONNECTOR — the orchestrator is built before
    /// the first relay sync that arms the carrier, and both must see the SAME
    /// bridge. Lock order: see [`RelayPlaneLink`] — the bridge holds pure leaf
    /// locks only, so it is taken LAST on either side and never leads back
    /// into the orchestrator, the carrier lifecycle or the WG device.
    relay_plane: Arc<RelayPlaneLink>,
    /// N13-D2: the runtime the carrier pump task spawns on (set at spawn,
    /// with the relay opt-in only).
    relay_runtime: std::sync::OnceLock<tokio::runtime::Handle>,
    /// N13-D3: per-peer relay URL ADVERTISED by the remote (signal
    /// OFFER/ANSWER `relayServerAddress`), recorded by the signal receive
    /// path ([`route_signal_message`]) and handed to the relay carrier as
    /// its per-peer relay-server choice input
    /// ([`RelayCarrier::new_with_ads`]). Created with the CONNECTOR, not with
    /// the carrier: the receive path records advertisements for a carrier
    /// that may not be armed (and a `relay_enabled:false` connector records
    /// nothing — no signal link, no relay dial). Peer keys are public WG
    /// material, URLs are public routing data.
    relay_ads: Arc<Mutex<HashMap<String, String>>>,
    /// T0 e15ac (LIVE route update): the ONE serialization door of the map
    /// route pipeline. [`ConnectorShared::apply_update`] holds it from the
    /// NetworkMap serial gate through `host.apply` (the relay/STUN/signal
    /// bookkeeping ABOVE the serial gate deliberately stays outside), and the
    /// live selection setter ([`ConnectorShared::route_selection_set_at`])
    /// holds it while it re-filters the advertised catalog, rebuilds the shell
    /// snapshot and re-applies the WG managed routes. Consequence: the route
    /// list a map apply installs and the list the setter installs can never
    /// interleave — the seams end up with whichever ran LAST, and both the
    /// state and the seams describe the SAME selection.
    ///
    /// Lock order: `route_apply` → `inner` (then the pre-existing `inner` →
    /// `ice`/`relay` order inside the pipeline). `route_apply` is NEVER
    /// acquired while `inner`, `ice`, `relay`, a carrier leaf lock or a WG
    /// device lock is held.
    route_apply: Mutex<()>,
    /// 2026-10-09 (ArkTS main-thread freeze fix): the LAST SUCCESSFULLY read
    /// ICE sub-snapshot — the `ice` summary and the per-peer `ice_peers`
    /// details, both from ONE orchestrator acquisition — with its monotonic read
    /// time. `connector_status()` and
    /// the network-config gate read the orchestrator with `try_lock` ONLY: the
    /// 10 ms ICE pump holds that mutex across a synchronous gather
    /// (`ensure_locals` → the STUN round, `DEFAULT_STUN_TIMEOUT_MS` per
    /// peer) and on the 2026-10-09 device run four offline peers re-negotiating
    /// held it 8.4–11 s, freezing the ArkTS main thread on its 5 s status poll.
    /// A busy lock now serves THIS sample (with its age) instead of queueing —
    /// never a fabricated empty state (0 peers / no ICE surface) that made the
    /// UI flicker. `stale`/`age_ms` are rendered by
    /// [`with_ice_sockets_section`] as `ice_snapshot_stale` /
    /// `ice_snapshot_age_ms`.
    ///
    /// 2026-10-12（阶段 1，官方对齐审计 §2.7）：那段「泵在一次同步收集里长持
    /// 锁」的历史已随本地候选收集移到 worker 上而结束——现在泵一拍只做状态机
    /// 推进与非阻塞取件。`try_lock` 行为**不变**（它防的是任何持锁方，不只是
    /// 收集），只是「持锁 8~11 s」不再是本快照新鲜度设计的动机。
    ///
    /// Lock order: `inner` → `ice` → this leaf. This leaf is taken with NO
    /// orchestrator guard and NO other leaf held (only `inner` may be held by
    /// [`ConnectorShared::refresh_net_gate_at`]), and a guard of this leaf is
    /// never held while acquiring `inner` or `ice`.
    ice_snapshot: Mutex<Option<IceStatusSample>>,
    // Serialized by route_apply; never join a worker under inner or a WG lock.
    dns: Mutex<ConnectorDns>,
    dns_supply: std::sync::OnceLock<Arc<crate::socket_supply::SocketSupply>>,
    dns_feed: std::sync::OnceLock<Arc<crate::wg_device::WgDeviceFeed>>,
}

#[derive(Default)]
struct ConnectorDns {
    runtime: Option<crate::dns_runtime::DnsRuntime>,
    local: ShellLocalDns,
    applied: Option<(String, Vec<String>)>,
    config: Option<crate::network_map::DnsConfig>,
    mtu: usize,
    // Stage/class only: resolver errors can contain private domains or RDATA.
    last_error: Option<String>,
}

impl ConnectorDns {
    fn status_json(&self) -> String {
        let stats = self.runtime.as_ref().map(|runtime| runtime.handle().stats()).unwrap_or_default();
        format!(
            "{{{},{},{},{},{},{},{},{},\"accepted\":{},\"queries\":{},\"failures\":{},\"dropped_input\":{},\"dropped_output\":{}}}",
            jbool("running", stats.running),
            jbool("service_enable", self.config.as_ref().is_some_and(|config| config.service_enable)),
            jstr("local_resolver_ip", &self.local.local_resolver_ip),
            jbool("local_resolver_ready", stats.running),
            jnum("search_domain_count", self.local.search_domains.len() as u64),
            jnum("custom_zone_count", self.local.custom_zone_count as u64),
            jnum("record_count", self.local.record_count as u64),
            format!("{},{}", jnum("nameserver_group_count", self.local.nameserver_group_count as u64),
                self.last_error.as_ref().map(|error| jstr("last_error", error)).unwrap_or_else(|| "\"last_error\":null".into())),
            stats.accepted, stats.queries, stats.failures, stats.dropped_input, stats.dropped_output,
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellLocalDns {
    pub local_resolver_ip: String,
    pub local_resolver_ready: bool,
    pub search_domains: Vec<String>,
    pub custom_zone_count: usize,
    pub record_count: usize,
    pub nameserver_group_count: usize,
}

impl ShellLocalDns {
    fn platform_key(&self) -> (String, Vec<String>) {
        let ip = self.local_resolver_ip.parse::<std::net::Ipv4Addr>().ok();
        if !self.local_resolver_ready || ip.is_none() {
            return (String::new(), Vec::new());
        }
        let mut domains = Vec::new();
        for value in &self.search_domains {
            // Same ASCII/punycode contract as shell normalizeSearchDomains.
            let domain = value.trim().trim_end_matches('.').to_ascii_lowercase();
            if domain.is_empty() || domain.len() > 253 || domains.contains(&domain) {
                continue;
            }
            if domain.split('.').all(|label| !label.is_empty() && label.len() <= 63
                && label.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && label.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
                domains.push(domain);
            }
        }
        (ip.unwrap().to_string(), domains)
    }

    fn to_json_fields(&self) -> String {
        format!("{},{},\"search_domains\":[{}],{},{},{}",
            jstr("local_resolver_ip", &self.local_resolver_ip),
            jbool("local_resolver_ready", self.local_resolver_ready),
            self.search_domains.iter().map(|s| format!("\"{}\"", crate::util::json_escape(s))).collect::<Vec<_>>().join(","),
            jnum("custom_zone_count", self.custom_zone_count as u64),
            jnum("record_count", self.record_count as u64),
            jnum("nameserver_group_count", self.nameserver_group_count as u64))
    }
}


/// 2026-10-09 (ArkTS main-thread freeze fix): ONE ICE status sub-snapshot —
/// everything `connector_status()` needs from the peer-ICE orchestrator, read
/// under a single acquisition (or served from the last one when the lock is
/// busy). Counts / state tokens / public keys only: no ufrag, no password, no
/// fd, no token.
#[derive(Debug, Clone, PartialEq)]
struct IceStatusSample {
    /// The orchestrator summary (`ice`): per-state counts, endpoint landings,
    /// reachability and the class-only last error.
    ice: IceOrchestratorSummary,
    /// The per-peer detail table (`ice_peers`): `Some(..)` for an armed
    /// orchestrator (`Some(vec![])` = armed with ZERO peers). `None` = no
    /// orchestrator at all (known absent) — or, when `stale` is set, an armed
    /// orchestrator that was never successfully read (the documented unknown
    /// shape, flagged by `ice_snapshot_stale`).
    ice_peers: Option<Vec<PeerIceDetail>>,
    /// 0.0.26 gap 1: the shared mux's counters, read in the SAME orchestrator
    /// acquisition as `ice`/`ice_peers` (non-blocking: a busy mux lock answers
    /// `None` = unknown). `None` also means "no mux at all".
    mux: Option<crate::ice_mux::MuxStats>,
    /// Monotonic ms of the successful read that produced `ice`/`ice_peers`.
    at_ms: u64,
    /// TRUE when this sample is served BECAUSE the orchestrator lock was busy
    /// — i.e. it is the last successful read, not a read taken now.
    stale: bool,
    /// Age of the served sample, ALWAYS non-negative: `Some(0)` = fresh read,
    /// `Some(n)` = the cached sample is n ms old, `None` = there is no
    /// successful ICE read to age (rendered `null`, this document's own
    /// "unknown"). A NEGATIVE sentinel is deliberately not used: the crate's
    /// strict config reader rejects negative numbers
    /// ([`crate::config::parse_document`] — the N2-H freeze-facts reader parses
    /// THIS document with it), and the frozen `queued` `-1` sentinel is the only
    /// negative anybody signed up for.
    age_ms: Option<u64>,
}

impl IceStatusSample {
    /// No orchestrator object at all: a KNOWN absent ICE surface (not an
    /// unread one), so it is never marked stale and carries no age.
    fn absent() -> Self {
        IceStatusSample {
            ice: IceOrchestratorSummary::default(),
            ice_peers: None,
            mux: None,
            at_ms: 0,
            stale: false,
            age_ms: None,
        }
    }

    /// An armed orchestrator that was NEVER successfully read (the lock has
    /// been busy since the first poll): the documented unknown shape — zeroed
    /// summary and `ice_peers:null` — plus an explicit `stale` mark and an
    /// UNKNOWN (`null`) age, so the shell reads it as unknown, never as a real
    /// zero-peered orchestrator read just now.
    fn unknown_busy() -> Self {
        IceStatusSample {
            ice: IceOrchestratorSummary::default(),
            ice_peers: None,
            mux: None,
            at_ms: 0,
            stale: true,
            age_ms: None,
        }
    }
}

/// N13-D1: relay slot contents (urls = the configured set, public routing
/// material — safe to render into the status document).
#[derive(Default)]
struct RelaySlot {
    client: Option<crate::relay_client::RelayClient>,
    urls: Vec<String>,
    /// Management-ADVERTISED relay URL set (`NetbirdConfig.relay.urls`) from
    /// the last sync carrying a netbird config. Recorded ALWAYS — also when
    /// `relay_enabled:false` — so the shell can learn the relay host and
    /// freeze its N2-H endpoint exclusions BEFORE it enables relay (with the
    /// old record-only-while-running rule the exclusion needed data that was
    /// exposed only after it had to be in place: a circular dependency).
    /// Pure bookkeeping: recording never dials; the client lifecycle stays
    /// gated by `relay_enabled` exactly as before. URLs only — the relay
    /// token never enters this slot (credential discipline).
    advertised_urls: Vec<String>,
    /// L5 diagnostics: the LAST `NetbirdConfig.relay` advertised a bound
    /// `authToken` (whether or not the switch consumed it). A boolean fact
    /// only — the token itself never enters this slot.
    bound_token_present: bool,
    /// L5 diagnostics: the protocol version the credential most recently
    /// installed into this slot advertises (v1 legacy / v2 bound). `None` =
    /// no client installed yet or torn down (cleared on stop/drop).
    credential_protocol: Option<crate::relay::ProtocolVersion>,
}

impl ConnectorShared {
    /// Build with the pre-existing default selection (everything on) — every
    /// non-start caller (host tests, injected seams) keeps its behavior.
    /// TEST-ONLY: production construction goes through
    /// [`ConnectorShared::new_selected`] with the start config's selection.
    #[cfg(test)]
    fn new(force_default_route: bool, relay_attach: Option<RelayAttach>) -> Self {
        Self::new_selected(force_default_route, relay_attach, RouteSelector::new())
    }

    /// TEST-ONLY: [`ConnectorShared::new`] with the L2 peer-auth switch.
    #[cfg(test)]
    fn new_with_peer_auth(
        force_default_route: bool,
        relay_attach: Option<RelayAttach>,
        peer_auth_enabled: bool,
    ) -> Self {
        Self::new_selected_with_peer_auth(
            force_default_route,
            relay_attach,
            RouteSelector::new(),
            peer_auth_enabled,
            // test-only constructor: an enabled generation always carries its
            // identity key in these tests (the real start config enforces it).
            peer_auth_enabled,
        )
    }

    /// [`ConnectorShared::new`] plus the generation's startup route selection
    /// (`ConnectorConfig::route_selection`). The selection is validated before
    /// this point (config parse) and stored ONCE for the generation.
    fn new_selected(
        force_default_route: bool,
        relay_attach: Option<RelayAttach>,
        route_selection: RouteSelector,
    ) -> Self {
        Self::new_selected_with_peer_auth(
            force_default_route,
            relay_attach,
            route_selection,
            false,
            false,
        )
    }

    /// [`ConnectorShared::new_selected`] plus the L2 peer-auth switch (the
    /// production spawn passes it from [`ConnectorSecrets`]; the test-only
    /// constructors keep it `false` unless they opt in).
    fn new_selected_with_peer_auth(
        force_default_route: bool,
        relay_attach: Option<RelayAttach>,
        route_selection: RouteSelector,
        peer_auth_enabled: bool,
        peer_auth_has_key: bool,
    ) -> Self {
        let relay_enabled = relay_attach.is_some();
        ConnectorShared {
            inner: Mutex::new(StateInner {
                machine: StateMachine::new(),
                last_error: None,
                last_update_unix: None,
                last_serial: 0,
                peer_count: 0,
                route_count: 0,
                deadline: SessionDeadline::Unknown,
                reconnects: 0,
                wg_apply_failed: false,
                wg_apply_errors: 0,
                logout_ok: None,
                started_at_unix: None,
                net_config: None,
                net_routes_all: Vec::new(),
                route_selection,
                advertised_routes: None,
                force_default_route,
                applied_route_set: None,
                last_recreate_ms: None,
                recreate: RecreateStatus::default(),
            }),
            cert_posture: Mutex::new(CertPostureState::default()),
            cert_store_dir: OnceLock::new(),
            cert_proof_cache: Mutex::new(CertProofCache::default()),
            cert_wg_pub_key: OnceLock::new(),
            cert_proof_sender: OnceLock::new(),
            running: AtomicBool::new(false),
            ice: std::sync::OnceLock::new(),
            ice_sockets: std::sync::OnceLock::new(),
            signal: std::sync::OnceLock::new(),
            relay_enabled,
            peer_auth_enabled,
            peer_auth_has_key,
            relay_attach,
            relay: Mutex::new(RelaySlot::default()),
            relay_carrier: Arc::new(std::sync::OnceLock::new()),
            relay_wg: std::sync::OnceLock::new(),
            relay_plane: RelayPlaneLink::new(),
            relay_runtime: std::sync::OnceLock::new(),
            relay_ads: Arc::new(Mutex::new(HashMap::new())),
            route_apply: Mutex::new(()),
            ice_snapshot: Mutex::new(None),
            dns: Mutex::new(ConnectorDns::default()),
            dns_supply: std::sync::OnceLock::new(),
            dns_feed: std::sync::OnceLock::new(),
        }
    }

    // Called only with route_apply held, before publishing the shell snapshot.
    fn apply_dns(&self, map: &NetworkMap) -> (ShellLocalDns, Option<crate::network_map::DnsConfig>) {
        if self.dns_supply.get().is_none() {
            return (ShellLocalDns::default(), map.dns.clone());
        }
        let mut slot = self.dns.lock_poison();
        let prepared = (|| -> Result<_, &'static str> {
            let ip = match map.peer.as_ref().and_then(|p| p.address.as_deref()) {
                Some(raw) => crate::dns_resolver::runtime_ip_from_cidr(raw).map_err(|_| "resolver-ip-invalid-cidr")?,
                // A later empty map still replaces DNS rules. Its missing peer
                // does not revoke the already announced permanent resolver IP.
                None => slot.local.local_resolver_ip.parse().map_err(|_| "peer-cidr-missing")?,
            };
            let snapshot = Arc::new(crate::dns_resolver::DnsResolverSnapshot::new(map.dns.as_ref(), ip).map_err(|_| "resolver-snapshot-invalid-config")?);
            // Resolver search_domains currently renders Unicode. The shell contract
            // requires the DNS wire spelling (ASCII/punycode).
            let search_domains = snapshot.search_domains().iter().map(|s| {
                hickory_proto::rr::Name::from_utf8(s).map(|n| n.to_ascii()).map_err(|_| "search-domain-ascii-conversion-failed")
            }).collect::<Result<Vec<_>, _>>()?;
            hilog::emit(&format!("connector: dns snapshot skipped records={} zones={} nameservers={} group_domains={}",
                snapshot.skipped_records(), snapshot.skipped_zones(), snapshot.skipped_nameservers(), snapshot.skipped_group_domains()));
            let configured = map.dns.as_ref();
            let local = ShellLocalDns {
                local_resolver_ip: ip.to_string(),
                local_resolver_ready: false,
                search_domains,
                custom_zone_count: configured.map_or(0, |d| d.custom_zones.iter().filter(|z| !z.records.is_empty() && !z.domain.is_empty() && hickory_proto::rr::Name::from_utf8(&z.domain).is_ok()).count()),
                record_count: configured.map_or(0, |d| d.custom_zones.iter().map(|z| z.records.len()).sum::<usize>()).saturating_sub(snapshot.skipped_records()),
                nameserver_group_count: configured.map_or(0, |d| d.name_server_groups.iter().filter(|g| !g.name_servers.is_empty()).count()),
            };
            let mtu = map.peer.as_ref().and_then(|p| p.mtu).filter(|m| (config::MTU_MIN as i32..=config::MTU_MAX as i32).contains(m)).map(|m| m as usize).unwrap_or(if slot.mtu == 0 { 1280 } else { slot.mtu });
            Ok((ip, snapshot, local, mtu))
        })();
        if let Ok((ip, snapshot, mut local, mtu)) = prepared {
            if let Some(supply) = self.dns_supply.get() {
                let reusable = slot.runtime.as_ref().is_some_and(|r| r.handle().stats().running)
                    && slot.local.local_resolver_ip == local.local_resolver_ip && slot.mtu == mtu;
                if reusable {
                    slot.runtime.as_ref().unwrap().update(snapshot);
                } else {
                    // Prepare the replacement before retiring the last usable service.
                    match crate::dns_runtime::DnsRuntime::start(ip, mtu, snapshot, supply.clone(), 0) {
                        Ok(runtime) => {
                            if let Some(feed) = self.dns_feed.get() {
                                feed.set_dns_handle(Some(runtime.handle()));
                            }
                            if let Some(mut previous) = slot.runtime.replace(runtime) {
                                previous.stop_and_join(); // no inner, feed or device lock is held
                            }
                        }
                        Err(error) => {
                            let summary = format!("runtime-start:{:?}:os={:?}", error.kind(), error.raw_os_error());
                            hilog::emit(&format!("connector: dns config rejected {summary}; retaining last usable config"));
                            slot.last_error = Some(summary);
                            let mut old = slot.local.clone();
                            old.local_resolver_ready = slot.runtime.as_ref().is_some_and(|r| r.handle().stats().running);
                            return (old, slot.config.clone());
                        }
                    }
                }
                local.local_resolver_ready = slot.runtime.as_ref().is_some_and(|r| r.handle().stats().running);
            }
            slot.local = local;
            slot.mtu = mtu;
            slot.config = map.dns.clone();
            slot.last_error = None;
        } else if let Err(summary) = prepared {
            // Never stop the service still named by the platform's virtual address.
            hilog::emit(&format!("connector: dns config rejected {summary}; retaining last usable config"));
            slot.last_error = Some(summary.to_string());
        }
        let mut local = slot.local.clone();
        local.local_resolver_ready = slot.runtime.as_ref().is_some_and(|r| r.handle().stats().running);
        hilog::emit(&format!("connector: dns config applied enabled={} ready={} localIP={} zones={} records={} groups={}",
            slot.config.as_ref().is_some_and(|d| d.service_enable), local.local_resolver_ready,
            local.local_resolver_ip, local.custom_zone_count, local.record_count, local.nameserver_group_count));
        (local, slot.config.clone())
    }

    fn stop_dns(&self) {
        let _apply = self.route_apply.lock_poison();
        if let Some(feed) = self.dns_feed.get() { feed.set_dns_handle(None); }
        let runtime = {
            let mut slot = self.dns.lock_poison();
            let runtime = slot.runtime.take();
            *slot = ConnectorDns::default();
            runtime
        };
        if let Some(mut runtime) = runtime {
            runtime.stop_and_join(); // outside inner and every WG/feed lock
        }
        if let Some(snapshot) = self.lock().net_config.as_mut() {
            snapshot.local_dns.local_resolver_ready = false;
        }
    }

    fn lock(&self) -> MutexGuard<'_, StateInner> {
        self.inner.lock_poison()
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    fn set_running(&self, v: bool) {
        // 0.0.34 (peer-status lag REPORT §5 F1): the running flag is part of
        // the rendered document (`running`, and `terminal` with the state) — a
        // real flip is an edge; a repeated store is not.
        if self.running.swap(v, Ordering::AcqRel) != v {
            crate::status_events::edge("connector-running");
        }
        if !v { self.stop_dns(); }
    }

    /// Drive the state machine, ignoring transitions that are illegal from
    /// the current state (e.g. a second `Lost` while already
    /// `Reconnecting`): the machine stays consistent by construction.
    fn transition(&self, event: ConnEvent) {
        let to = {
            let mut g = self.lock();
            g.machine.transition(event).ok()
        };
        if let Some(to) = to {
            // 0.0.34 (peer-status lag REPORT §5 F1): ONE choke point for the
            // `state`/`terminal` half of the document — upstream's
            // `UpdatePeerState` notification shape (`peer/status.go:368`).
            // Raised with NO shared lock held (the guard above is already
            // dropped): the edge only bumps an atomic and hands a
            // non-blocking wake to the shell.
            crate::status_events::edge("connector-state");
            // 2026-10-12（diag/0027 item 3）：管理状态机迁移是**证据行**
            // （每次迁移一行），走 phone log 的小额优先预算。
            hilog::emit_evidence(&format!("connector: state -> {}", to.as_str()));
        }
    }

    fn state(&self) -> ConnState {
        self.lock().machine.state()
    }

    /// The `connector_network_config()` payload: the last applied snapshot,
    /// or the explicit no-network-map answer (before the first map / after
    /// stop).
    fn network_config_json(&self) -> String {
        let g = self.lock();
        match g.net_config.as_ref() {
            Some(cfg) => cfg.to_json(),
            None => NO_NETWORK_MAP_JSON.to_string(),
        }
    }

    /// The `connector_routes_json()` payload (decision B, internal helper —
    /// NAPI registration comes later). Side-effect-free snapshot under ONE
    /// mutex acquisition: unlike [`ConnectorHandle::network_config_json`] it
    /// does NOT run `refresh_net_gate`, so reading it never advances the
    /// recreate state.
    fn routes_json(&self) -> String {
        let g = self.lock();
        routes_document(&g.route_selection, g.advertised_routes.as_ref())
    }

    // -----------------------------------------------------------------------
    // T0 e15ac: LIVE route-selection update (no restart)
    // -----------------------------------------------------------------------

    /// Apply a NEW selection to the running connector — the mutation
    /// counterpart of [`ConnectorShared::routes_json`]. `selection` is the
    /// already strictly parsed raw selector document (the public entry
    /// [`connector_route_selection_set_json`] owns the parsing, so an invalid
    /// document never reaches this function).
    ///
    /// This is the LIVE half of the ONE filtering point: the map route pipeline
    /// of [`ConnectorShared::apply_update`] and this rebuild share ONE critical
    /// section ([`ConnectorShared::route_apply`]), so a preference change can
    /// never interleave with a map apply — either the map ran with the old
    /// selection (and this call overwrites the WS/shell result) or it ran with
    /// the new one. The effective route list is built by the same
    /// [`effective_routes`] helper the map path uses (exit reconcile against the
    /// UNFILTERED catalog, then the exit-aware filter), so a live toggle can
    /// never resurrect a `skip_auto_apply` exit and there is no second exit
    /// semantics to drift.
    ///
    /// Order of operations (the contract):
    /// 1. take `route_apply`, then `inner`; store the selection, remember
    ///    whether it actually changed;
    /// 2. reconcile the exit-node selection against, then re-filter, the
    ///    UNFILTERED advertised catalog
    ///    ([`AdvertisedRoutes::routes`] — it is never rewritten, so the public
    ///    catalog keeps showing disabled candidates), rebuild
    ///    `net_routes_all`, `route_count` and the gated `net_config.routes`
    ///    (same default-route gate rule as [`ConnectorShared::refresh_net_gate`]
    ///    — the gate DECISION itself is readiness-driven and is reused, not
    ///    recomputed here);
    /// 3. release `inner`, THEN hand the filtered routes to the WG seam
    ///    (`apply_managed_routes`) — never a WG/device call under `inner`;
    /// 4. peers, their base `allowed_ips`, ICE/relay state and every landed
    ///    session are NOT touched: the selection governs managed routes only.
    ///
    /// With no applied NetworkMap there is nothing to filter: the selection is
    /// stored for the NEXT map and the outcome reports `available:false` —
    /// this function never claims an applied route set it cannot see.
    fn route_selection_set_at(
        &self,
        selection: RouteSelector,
        wg: &dyn WgPeerApplier,
    ) -> RouteSelectionOutcome {
        let mut g = self.lock();
        let changed = g.route_selection != selection;
        g.route_selection = selection;
        // The advertised catalog is never rewritten, but the reconcile mutates
        // the selection underneath it: take a local row copy (route lists are
        // small) so the two borrows cannot alias.
        let advertised = g.advertised_routes.as_ref().map(|adv| adv.routes.clone());
        let filtered =
            advertised.map(|routes| effective_routes(&mut g.route_selection, &routes));
        let mut outcome = RouteSelectionOutcome { available: false, changed, ..Default::default() };
        let mut wg_routes: Option<Vec<crate::network_map::ManagedRoute>> = None;
        if let Some(filtered) = filtered {
            outcome.available = true;
            // net_routes_all is the UNGATED record of the EFFECTIVE list (the
            // live gate re-exports from it); route_count follows it.
            g.net_routes_all = filtered
                .iter()
                .map(|r| ShellRouteEntry {
                    network: route_network_string(&r.network),
                    is_default: r.network.is_default(),
                })
                .collect();
            let count = g.net_routes_all.len();
            g.route_count = count;
            // The default-route gate is a readiness decision, NOT a selection
            // outcome: reuse the live snapshot's stored verdict and rebuild the
            // exported list from the new record, exactly like
            // `refresh_net_gate` does when the verdict moves.
            let default_allowed =
                g.net_config.as_ref().map_or(false, |snap| snap.default_route_allowed);
            let gated: Vec<ShellRouteEntry> = g
                .net_routes_all
                .iter()
                .filter(|r| !r.is_default || default_allowed)
                .cloned()
                .collect();
            outcome.desired_routes = gated.iter().map(|r| r.network.clone()).collect();
            if let Some(snap) = g.net_config.as_mut() {
                snap.routes = gated;
            }
            outcome.recreate_needed =
                recreate_needed_for(&outcome.desired_routes, g.applied_route_set.as_deref());
            wg_routes = Some(filtered);
        }
        drop(g);
        if let Some(routes) = wg_routes {
            if wg.apply_managed_routes(&routes).is_err() {
                // fail-closed: the state now names a route set the data plane
                // does not have; the shell must not treat the toggle as
                // installed (the VPE keeps/rejects its config in that case).
                let mut g = self.lock();
                g.wg_apply_failed = true;
                g.wg_apply_errors += 1;
                outcome.wg_apply_failed = true;
            }
        }
        outcome
    }

    /// 2026-10-09 (ArkTS main-thread freeze fix): THE non-blocking ICE status
    /// read — the `ice` summary and the per-peer `ice_peers` details from a
    /// SINGLE acquisition, taken with `try_lock`
    /// ONLY. Callers on the shell's synchronous status / network-config path
    /// (the ArkTS main thread) must go through this; the pre-fix assembly took
    /// the same orchestrator lock three times and each acquisition could queue
    /// behind the ICE pump's synchronous gather (device run 2026-10-09: 8.4 s
    /// of one tick held the lock, 4 offline peers re-negotiating).
    ///
    /// Busy lock = serve the LAST successful sample with its age (`stale`) —
    /// never a fabricated empty state. A never-read armed orchestrator renders
    /// the documented unknown shape marked stale with an UNKNOWN (`null`) age.
    /// A fresh read also refreshes the cache, so the next busy poll keeps
    /// reporting the most recent real state.
    fn ice_status_sample(&self) -> IceStatusSample {
        let Some(orch) = self.ice.get() else {
            // No orchestrator object at all (unit-test construction / before an
            // ICE-capable start): a KNOWN absent ICE surface, never stale.
            return IceStatusSample::absent();
        };
        // One acquisition, two pure reads; the guard is released inside the
        // `map` before the cache below is touched (lock order: `ice` → cache,
        // and never the reverse).
        let fresh = try_lock_poison(orch).map(|g| IceStatusSample {
            ice: g.summary(),
            ice_peers: Some(g.ice_details()),
            // 0.0.26 gap 1: same acquisition, non-blocking leaf read.
            mux: g.mux_stats_try(),
            at_ms: crate::sys::mono_ms(),
            stale: false,
            age_ms: Some(0),
        });
        if let Some(sample) = fresh {
            *self.ice_snapshot.lock_poison() = Some(sample.clone());
            return sample;
        }
        // Busy: the ICE pump is inside a gather. Serve the last successful
        // sample (age measured against the monotonic clock), or the explicit
        // unknown shape when there never was one.
        let now = crate::sys::mono_ms();
        match self.ice_snapshot.lock_poison().as_ref() {
            Some(last) => IceStatusSample {
                stale: true,
                age_ms: Some(now.saturating_sub(last.at_ms)),
                ..last.clone()
            },
            None => IceStatusSample::unknown_busy(),
        }
    }

    /// 2026-10-09 (ArkTS main-thread freeze fix): the default-route gate's ICE
    /// view. Read with the SAME non-blocking rule as the status surface but
    /// WITHOUT the per-peer details / socket demand (this path needs the
    /// summary alone, and it stays as cheap as the pre-fix
    /// `lock_poison().summary()`): a busy orchestrator serves the CACHED
    /// sample's summary, or the documented unknown default when there never was
    /// one — never a blocking acquisition, and never a gate decision invented
    /// from a fabricated empty state (the cache is only ever written by
    /// [`ConnectorShared::ice_status_sample`], so it is one coherent
    /// acquisition, never a summary stitched onto older details).
    fn ice_summary_for_gate(&self) -> IceOrchestratorSummary {
        let Some(orch) = self.ice.get() else {
            // No orchestrator (unit-test construction): the unchanged N3-7
            // "no peers" rule — `ice_ready_for_default_route` reads a zeroed
            // summary as ready, exactly like the pre-fix `None => true`.
            return IceOrchestratorSummary::default();
        };
        if let Some(summary) = try_lock_poison(orch).map(|g| g.summary()) {
            return summary;
        }
        self.ice_snapshot
            .lock_poison()
            .as_ref()
            .map(|cached| cached.ice.clone())
            .unwrap_or_default()
    }

    /// N7: re-decide the snapshot's default-route gate against LIVE
    /// data-plane readiness (`wg.tunnel_ready()` on the device-backed seam ×
    /// the ICE view). The snapshot built at sync time is gated with the
    /// readiness THEN; with feeds/handshakes completing between syncs the
    /// decision can move, and every status / network-config read must
    /// reflect reality (the shell gates the platform config on this). When
    /// the live decision differs, the gate fields AND the exported routes
    /// are rebuilt (the default route is re-exported / re-held from the
    /// ungated record).
    ///
    /// N8: the same read also advances the controlled-recreate state — the
    /// DESIRED route set (gate decision applied to the ungated record) is
    /// compared against the route set the shell last ACKed as applied; a
    /// divergence (either direction: a released default route must be
    /// INSTALLED, a re-held one should be REMOVED to keep the black-hole
    /// rule) raises `recreate.required` for the shell, bounded by
    /// [`RECREATE_MAX`] + [`RECREATE_COOLDOWN_MS`].
    ///
    /// T0 native5f: that divergence test is the PREFIX SET
    /// ([`recreate_needed_for`]), not the row list — identical to the live
    /// setter's `recreate_needed`, so a duplicate/permuted ACK of the same
    /// prefixes is silent on BOTH surfaces and spends no auto budget. An
    /// unknown applied set (`None`) still keeps the signal silent (initial
    /// create pending), never treated as an empty set.
    fn refresh_net_gate(&self, wg: &dyn WgPeerApplier) {
        self.refresh_net_gate_at(wg, crate::sys::mono_ms());
    }

    fn refresh_net_gate_at(&self, wg: &dyn WgPeerApplier, now_ms: u64) {
        let mut g = self.lock();
        // disjoint field borrows on the guard data: `net_config.as_mut()`
        // holds the mutable borrow of that field while the decision reads
        // `force_default_route` / `net_routes_all`
        let inner = &mut *g;
        let Some(snap) = inner.net_config.as_mut() else {
            return;
        };
        // 2026-10-09: the ICE leaf is read with the SAME non-blocking rule as
        // `connector_status()` ([`ConnectorShared::ice_summary_for_gate`]): a
        // busy orchestrator serves the last known summary (or the documented
        // unknown default) instead of queueing this read behind the ICE pump's
        // 8–11 s gather. The gate is re-decided on EVERY read, so a stale view
        // self-corrects on the next successful one — and it is never replaced
        // by a fabricated one.
        let ice_ready = ice_ready_for_default_route(&self.ice_summary_for_gate());
        let (allowed, reason) =
            self.decide_default_route(inner.force_default_route, wg, ice_ready, snap.peers.len());
        if allowed != snap.default_route_allowed || reason != snap.default_route_reason {
            hilog::emit(&format!(
                "connector: default-route gate refresh allowed={} reason={}",
                allowed, reason
            ));
            snap.default_route_allowed = allowed;
            snap.default_route_reason = reason.clone();
            snap.routes = inner
                .net_routes_all
                .iter()
                .filter(|r| !r.is_default || allowed)
                .cloned()
                .collect();
        }
        // N8: desired (live-gated) vs applied route set → recreate signal.
        let desired: Vec<String> = inner
            .net_routes_all
            .iter()
            .filter(|r| !r.is_default || allowed)
            .map(|r| r.network.clone())
            .collect();
        let dns_changed = {
            let slot = self.dns.lock_poison();
            snap.local_dns.local_resolver_ready = slot.runtime.as_ref().is_some_and(|runtime| runtime.handle().stats().running);
            slot.applied.as_ref().map_or(snap.local_dns.local_resolver_ready,
                |applied| applied != &snap.local_dns.platform_key())
        };
        inner.recreate.cooling_down = false;
        match inner.applied_route_set.as_ref() {
            // the shell never ACKed an applied set (older shell / initial
            // create still pending): the signal stays silent — N7 behavior
            None => {
                inner.recreate.required = false;
                inner.recreate.reason = "none".to_string();
            }
            // T0 native5f: the SAME PREFIX-SET rule the live setter uses
            // ([`recreate_needed_for`]). The platform installs one route per
            // prefix, so an HA owner/metric swap — or merely duplicate/permuted
            // rows — on the same prefixes is NOT a desired-set change and must
            // neither raise the signal nor spend automatic recreate budget.
            Some(applied) if !dns_changed && !recreate_needed_for(&desired, Some(applied)) => {
                inner.recreate.required = false;
                inner.recreate.reason = "none".to_string();
            }
            Some(_) => {
                if inner.recreate.exhausted {
                    // budget spent: never again this connector lifetime
                    inner.recreate.required = false;
                    inner.recreate.reason = "limit-reached".to_string();
                } else if inner
                    .last_recreate_ms
                    .map_or(false, |t| now_ms.saturating_sub(t) < RECREATE_COOLDOWN_MS)
                {
                    // parked inside the cooldown; the next periodic read
                    // re-raises it once the window has passed
                    inner.recreate.required = false;
                    inner.recreate.cooling_down = true;
                    inner.recreate.reason = "route-set-changed".to_string();
                } else {
                    if !inner.recreate.required {
                        hilog::emit(
                            "connector: recreate required (desired route set != applied route set)",
                        );
                    }
                    inner.recreate.required = true;
                    inner.recreate.reason = "route-set-changed".to_string();
                }
            }
        }
    }

    /// N8 / T0 e15ac: shell ACK — `routes` is now the route set APPLIED to the
    /// platform VpnConfig, reported with the KIND of recreate that produced it
    /// ([`RouteAckKind`]). The legacy boolean maps onto that kind: `false` =
    /// [`RouteAckKind::Initial`], `true` = [`RouteAckKind::Auto`].
    ///
    /// - `Initial`: the initial `create()`. Records the applied set and clears
    ///   the pending request; spends NO budget and arms NO cooldown. `routes`
    ///   may be EMPTY (T0 e15ac): an explicitly ACKed empty platform set is a
    ///   real state (e.g. every network deselected), and recording it arms the
    ///   desired-vs-applied comparison so a network management introduces later
    ///   — default-ENABLED — still raises the recreate signal.
    /// - `Auto`: a COMPLETED controlled recreate driven by the automatic
    ///   divergence signal. Counts against [`RECREATE_MAX`] and arms the
    ///   [`RECREATE_COOLDOWN_MS`] window (the auto budget stays 3 / 30s).
    /// - `User`: a recreate the USER forced (a live route toggle). Records the
    ///   applied set and clears the pending request, but touches NO automatic
    ///   count / cooldown / exhausted state — a user toggle must never consume
    ///   the automatic churn budget, which stays fully available afterwards.
    ///
    /// Every kind records the EXACT set the shell reported, even if the map
    /// moved on in the meantime: the ACK is evidence of what the platform
    /// holds, never a claim about the current desired state. A stale ACK
    /// therefore just keeps `desired != applied` and the next gate refresh
    /// re-raises `recreate.required`. Idempotent-safe: repeated ACKs of the
    /// same set without `is_recreate` only re-record it.
    pub fn ack_applied_route_set(&self, routes: Vec<String>, is_recreate: bool, now_ms: u64) {
        self.ack_applied_route_set_kind(
            routes,
            if is_recreate { RouteAckKind::Auto } else { RouteAckKind::Initial },
            now_ms,
        );
    }

    /// [`ConnectorShared::ack_applied_route_set`] with the ACK kind explicit
    /// (the NAPI entry carries `kind` as a string — see
    /// [`connector_route_set_applied_kind_json`]).
    fn ack_applied_route_set_kind(&self, routes: Vec<String>, kind: RouteAckKind, now_ms: u64) {
        self.ack_applied_platform_set(routes, None, kind, now_ms);
    }

    fn ack_applied_platform_set(&self, routes: Vec<String>, applied_dns: Option<(String, Vec<String>)>, kind: RouteAckKind, now_ms: u64) {
        let mut g = self.lock();
        g.applied_route_set = Some(routes.clone());
        // Only create's receipt is evidence. Missing legacy payload is unknown,
        // even if a newer desired config is already available here.
        self.dns.lock_poison().applied = applied_dns;
        match kind {
            RouteAckKind::Initial => {
                g.recreate.required = false;
                hilog::emit(&format!(
                    "connector: applied route set acked (initial, routes={})",
                    routes.len()
                ));
            }
            RouteAckKind::Auto => {
                g.recreate.count = g.recreate.count.saturating_add(1);
                g.last_recreate_ms = Some(now_ms);
                g.recreate.required = false;
                g.recreate.cooling_down = false;
                if g.recreate.count >= RECREATE_MAX {
                    g.recreate.exhausted = true;
                    hilog::emit(&format!(
                        "connector: recreate budget exhausted (count={})",
                        g.recreate.count
                    ));
                }
                hilog::emit(&format!(
                    "connector: recreate acked (count={}, routes={})",
                    g.recreate.count,
                    routes.len()
                ));
            }
            RouteAckKind::User => {
                // Deliberately NOT touching `count` / `last_recreate_ms` /
                // `exhausted` (and not re-rendering `cooling_down`): the
                // automatic churn budget and its cooldown window are a
                // platform-churn bound, and a USER-forced recreate is not part
                // of that churn. The derived `cooling_down` rendering is
                // re-derived by the next `refresh_net_gate` read.
                g.recreate.required = false;
                hilog::emit(&format!(
                    "connector: user route change acked (auto budget untouched, routes={})",
                    routes.len()
                ));
            }
        }
    }

    // -----------------------------------------------------------------------
    // N13-D1: two-path data-plane readiness (T0 Q3)
    // -----------------------------------------------------------------------

    /// The default-route decision under the two-path readiness rule: the
    /// data plane carries traffic only with a live WG session
    /// (`wg.tunnel_ready()`) AND a carrier — an ICE-nominated path (the
    /// pre-N13 rule) OR the relay client Ready with a valid token
    /// ([`ConnectorShared::relay_ready`]). Feeds the UNCHANGED
    /// [`ShellNetworkConfig::default_route_decision`]; when ONLY the relay
    /// path enables the route the reason token names it, so the shell and
    /// the diagnostics can always tell the paths apart:
    /// - (a) relay Ready only → allowed, `…-relay-ready`
    /// - (b) ICE nominated → allowed, `…-tunnel-ready` (unchanged tokens)
    /// - (c) ICE Failed and relay not ready → HELD (`data-plane-not-ready`)
    ///   — ICE Failed is NEVER silently treated as reachable.
    fn decide_default_route(
        &self,
        force: bool,
        wg: &dyn WgPeerApplier,
        ice_nominated: bool,
        peer_count: usize,
    ) -> (bool, String) {
        let relay_ready = self.relay_ready();
        let ready = two_path_readiness(wg.tunnel_ready(), ice_nominated, relay_ready);
        let (allowed, mut reason) =
            ShellNetworkConfig::default_route_decision(peer_count, ready, force);
        if allowed && !force && !ice_nominated && relay_ready {
            reason = DEFAULT_ROUTE_REASON_RELAY_READY.to_string();
        }
        (allowed, reason)
    }

    fn record_error(&self, err: &ManagementError) {
        // 0.0.34 (peer-status lag REPORT §5 F1): `last_error` is rendered
        // (class + status only), so a REAL class change is an edge. The
        // repeated identical failure of a retry loop is not — otherwise the
        // backoff would wake the shell once per attempt forever.
        let next = Some(ErrorClass::from_management(err));
        let changed = {
            let mut g = self.lock();
            let changed = g.last_error != next;
            g.last_error = next;
            changed
        };
        if changed {
            crate::status_events::edge("connector-error");
        }
    }

    // -----------------------------------------------------------------------
    // N13-D1: relay client lifecycle (opt-in via relay_enabled)
    // -----------------------------------------------------------------------

    /// 「relay 可用」for the data-plane readiness judgement: enabled, the
    /// client is at `Ready` (authenticated session live) AND the current
    /// token is still valid — fail-closed on expiry (the plan §3.6 stop
    /// condition 「令牌过期静默假通」: the session is killed by the client,
    /// and the connector must not report readiness across that window).
    /// T0 Q3: judged ONLY from relay state — the ICE counters/summary are
    /// never touched, so relay bytes can never count as ICE success.
    fn relay_ready(&self) -> bool {
        if !self.relay_enabled {
            return false;
        }
        let slot = self.relay.lock_poison();
        let Some(client) = slot.client.as_ref() else {
            return false;
        };
        client.state() == crate::relay_client::RelayState::Ready
            && matches!(
                client.token_validity(),
                crate::relay_client::TokenValidity::Valid { .. }
            )
    }

    /// Apply one Sync's `RelayServers` (relay spec §6.1/§6.2): the first
    /// advertisement starts the client; the SAME URL set only refreshes the
    /// credential (`update_credential` — a live session is NOT reconnected,
    /// the protocol has no in-band re-auth) UNLESS the credential FORM
    /// changes; a CHANGED URL set replaces the client (old one stopped — its
    /// teardown is the relay Close frame + socket close). Fail-closed: an
    /// unusable credential/URL set never starts a client and — blocker D —
    /// WITHDRAWS the previous credential instead of leaving it in place;
    /// every outcome is logged (counts and url values only — never token
    /// material).
    fn relay_apply(&self, relay: &crate::network_map::RelayServers) {
        let Some(attach) = self.relay_attach.as_ref() else {
            return;
        };
        // L5 diagnostics: a purely boolean fact about the LAST advertised
        // relay config — recorded whether or not the switch consumes it.
        self.relay.lock_poison().bound_token_present = !relay.auth_token.is_empty();
        if relay.urls.is_empty() {
            self.relay_drop("relay-urls-empty");
            return;
        }
        match self.relay_credential(attach, relay) {
            Ok(credential) => self.relay_apply_credential(attach, relay, credential),
            Err(reason) => self.relay_credential_withdrawn(reason),
        }
    }

    /// Withdraw the CURRENT relay credential after this sync's credential was
    /// refused (T0 review §5/§11, blocker D).
    ///
    /// The bug the review found: `relay_apply` used to `return` on an unusable
    /// bound token, so the PREVIOUS (legacy) credential stayed installed and
    /// the next home reconnect — or any newly created foreign client — could
    /// still dial v1 before the old token expired, violating "never dial v1
    /// when peer-auth is on". A refusal is now a REVOCATION on both paths:
    ///
    /// - home: [`ConnectorShared::relay_drop`] stops the live client (its
    ///   existing teardown = relay Close + socket close) with the refused
    ///   reason and forgets the url set, so nothing redials;
    /// - foreign: every live foreign client is closed and the spawn context is
    ///   cleared, so no lane can reuse the stale credential;
    /// - a rendered status event carries the stable reason token (no
    ///   material), and an evidence line records the outcome.
    ///
    /// Recovery is the EXISTING path: a later valid Sync resolves a credential,
    /// finds the dead handle and restarts the client.
    fn relay_credential_withdrawn(&self, reason: &'static str) {
        // Home first: `relay_drop` logs only when a client actually existed.
        self.relay_drop(reason);
        // Then the foreign clients + their spawn context (no stale credential
        // may be re-used by a later lane open on the same sync).
        if let Some(carrier) = self.relay_carrier.get() {
            carrier.stop_foreign_all(reason);
            carrier.clear_foreign_ctx();
        }
        hilog::emit_evidence(&format!(
            "relay:credential-withdrawn|reason={reason}|material=none"
        ));
        // The edge carries the REJECTION REASON itself (a stable token, no
        // material): `bound-token-invalid`, `bound-token-no-key`,
        // `legacy-token-invalid`, `no-bound-token`.
        crate::status_events::edge(reason);
    }

    /// Resolve the ONE credential form of this sync's `RelayServers`
    /// (spec §0 第 1 条: never mixed; L2's two-state switch):
    ///
    /// - ON + bound `authToken` → [`RelayCredential::Bound`]: the v2 envelope,
    ///   the legacy two-field token NOT consumed, v1 NEVER dialed. This is
    ///   where L4b replaced L2's "relay v2 待 L4" diagnostic-only branch.
    /// - ON + no bound token → the legacy pair with a diagnostic (server is
    ///   still legacy) or fail-closed when it sent neither form.
    /// - OFF → the pre-L2 behavior byte for byte; a stray `authToken` is not
    ///   read (one diagnostic line when it shows up).
    ///
    /// Every refusal is a logged, typed outcome — never a silent "unusable
    /// token". `Err(reason)` carries the stable reason token the caller uses to
    /// WITHDRAW the previous credential (blocker D); the reason is also the
    /// `relay_drop` label, so home/foreign and the status event all name the
    /// same cause.
    fn relay_credential(
        &self,
        attach: &RelayAttach,
        relay: &crate::network_map::RelayServers,
    ) -> Result<crate::relay_client::RelayCredential, &'static str> {
        use crate::relay_client::RelayCredential;
        let legacy_token_present =
            !relay.token_payload.is_empty() && !relay.token_signature.is_empty();
        let legacy = |relay: &crate::network_map::RelayServers| {
            match crate::relay::AuthToken::from_management(
                &relay.token_payload,
                &relay.token_signature,
            ) {
                Ok(token) => Ok(RelayCredential::Legacy(token)),
                Err(e) => {
                    hilog::emit(&format!(
                        "connector: relay token unusable (reason token: {e:?}) — credential \
                         withdrawn (fail-closed)"
                    ));
                    Err("legacy-token-invalid")
                }
            }
        };
        if self.peer_auth_enabled {
            if !relay.auth_token.is_empty() {
                let token = match crate::relay::BoundAuthToken::from_bytes(&relay.auth_token) {
                    Ok(token) => token,
                    Err(e) => {
                        hilog::emit(&format!(
                            "connector: bound auth token unusable (reason token: {e:?}) — \
                             credential withdrawn (fail-closed)"
                        ));
                        return Err("bound-token-invalid");
                    }
                };
                let Some(key) = attach.peer_auth_key.clone() else {
                    hilog::emit(
                        "connector: bound auth token present but no peer-auth identity key — \
                         credential withdrawn (fail-closed)",
                    );
                    return Err("bound-token-no-key");
                };
                // The stored host is the connector-observed one; every DIAL
                // re-signs the proof for the host it actually dials. The
                // normalization is the SAME shared rule the Signal proof uses
                // (blocker C) — a diagnostic/stored identity, never a second
                // spelling of the wire host.
                let host = relay
                    .urls
                    .first()
                    .and_then(|url| crate::relay_client::RelayUrl::parse(url).ok())
                    .and_then(|url| crate::peer_auth::normalize_proof_host(url.host()).ok())
                    .unwrap_or_default();
                hilog::emit(&format!(
                    "connector: bound auth token drives relay protocol v2 (len={}, host={host})",
                    token.wire_len()
                ));
                return Ok(RelayCredential::Bound(token, key, host));
            }
            if !legacy_token_present {
                hilog::emit(
                    "connector: peer_auth_enabled but server sent no bound token \
                     (legacy relay token also absent) — credential withdrawn (fail-closed)",
                );
                return Err("no-bound-token");
            }
            hilog::emit(PEER_AUTH_LEGACY_SERVER_DIAG);
        } else if !relay.auth_token.is_empty() {
            hilog::emit(
                "connector: authToken present but peer_auth_enabled=false — ignoring it, \
                 keeping the legacy relay token path",
            );
        }
        legacy(relay)
    }

    /// Install/refresh/replace the relay client for one already-resolved
    /// credential (see [`ConnectorShared::relay_apply`] for the lifecycle).
    fn relay_apply_credential(
        &self,
        attach: &RelayAttach,
        relay: &crate::network_map::RelayServers,
        credential: crate::relay_client::RelayCredential,
    ) {
        let mut slot = self.relay.lock_poison();
        // L5 diagnostics: the ADVERTISED protocol of the credential in use
        // (never the token itself). Recorded only when a client is actually
        // installed, and cleared on teardown — a failed start never claims a
        // protocol.
        let protocol = credential.protocol_version();
        match slot.client.as_ref() {
            Some(client) if slot.urls == relay.urls && client.state() == crate::relay_client::RelayState::Dead => {
                slot.client = None;
                slot.credential_protocol = None;
                slot.urls = relay.urls.clone();
                match Self::relay_start(attach, relay, credential) {
                    Ok(new) => {
                        slot.client = Some(new);
                        slot.credential_protocol = Some(protocol);
                        hilog::emit("connector: dead relay client restarted (same urls)");
                    }
                    Err(e) => hilog::emit(&format!(
                        "connector: dead relay restart failed ({e:?}) — relay unavailable (fail-closed)"
                    )),
                }
            }
            // Same URL set, same credential FORM: refresh ONLY (spec §6.1 — a
            // fresh token never reconnects a live session).
            Some(client)
                if slot.urls == relay.urls
                    && client.credential_is_bound() == Some(credential.is_bound()) =>
            {
                client.update_credential(credential);
                slot.credential_protocol = Some(protocol);
                hilog::emit(&format!(
                    "connector: relay token refreshed (urls={})",
                    slot.urls.len()
                ));
            }
            // Same URL set but the credential FORM changed (legacy ⇄ bound):
            // reconnect so the NEW form takes effect NOW (blocker D).
            //
            // Upstream reads the token store fresh on EVERY handshake
            // (`shared/relay/client/client.go:487-513` `authMsg` +
            // `shared/relay/auth/hmac/store.go` `UpdateAuthToken`/`Credentials`),
            // so an established session keeps its old form until the next
            // reconnect. That is exactly what the review flagged: a v1 session
            // would keep presenting the legacy token to our own relay while the
            // deployment moved to peer-auth. Forcing the reconnect here makes
            // the mode upgrade take effect at BOTH release-gate moments (next
            // dial AND the live session) while a same-form renewal stays
            // reconnect-free like upstream.
            Some(client) if slot.urls == relay.urls => {
                client.stop();
                hilog::emit(
                    "connector: relay credential form changed — restarting relay client",
                );
                slot.client = None;
                slot.credential_protocol = None;
                slot.urls = relay.urls.clone();
                match Self::relay_start(attach, relay, credential) {
                    Ok(new) => {
                        slot.client = Some(new);
                        slot.credential_protocol = Some(protocol);
                        hilog::emit(&format!(
                            "connector: relay client restarted on a credential form change (urls={})",
                            relay.urls.len()
                        ));
                    }
                    Err(e) => hilog::emit(&format!(
                        "connector: relay restart failed ({e:?}) — relay unavailable (fail-closed)"
                    )),
                }
            }
            Some(client) => {
                // URL set changed (spec §6.2 step 1): replace the client.
                client.stop();
                hilog::emit("connector: relay urls changed — restarting relay client");
                slot.client = None;
                slot.credential_protocol = None;
                slot.urls = relay.urls.clone();
                match Self::relay_start(attach, relay, credential) {
                    Ok(new) => {
                        slot.client = Some(new);
                        slot.credential_protocol = Some(protocol);
                        hilog::emit(&format!(
                            "connector: relay client restarted (urls={})",
                            relay.urls.len()
                        ));
                    }
                    Err(e) => hilog::emit(&format!(
                        "connector: relay restart failed ({e:?}) — relay unavailable (fail-closed)"
                    )),
                }
            }
            None => {
                slot.urls = relay.urls.clone();
                match Self::relay_start(attach, relay, credential) {
                    Ok(new) => {
                        slot.client = Some(new);
                        slot.credential_protocol = Some(protocol);
                        hilog::emit(&format!(
                            "connector: relay client started (urls={})",
                            relay.urls.len()
                        ));
                    }
                    Err(e) => hilog::emit(&format!(
                        "connector: relay start failed ({e:?}) — relay unavailable (fail-closed)"
                    )),
                }
            }
        }
    }

    /// Build + start one relay client from the injected seams. Requires a
    /// running tokio runtime (always true: called from the sync worker).
    fn relay_start(
        attach: &RelayAttach,
        relay: &crate::network_map::RelayServers,
        credential: crate::relay_client::RelayCredential,
    ) -> Result<crate::relay_client::RelayClient, crate::relay_client::RelayClientError> {
        let mut cfg = crate::relay_client::RelayClientConfig::new_with_credential(
            &relay.urls,
            &attach.wg_pubkey_b64,
            credential,
        )?
        .with_clock(attach.materials.clock.clone())
        .with_dialer(attach.materials.dialer.clone());
        if let Some(tls) = attach.materials.tls.as_ref() {
            cfg = cfg.with_tls(tls.clone());
        }
        crate::relay_client::RelayClient::start(cfg)
    }

    /// Management stopped advertising relay (or an empty url set arrived):
    /// stop the client — no orphan outbound relay connection. The handle is
    /// kept ONLY so status renders the terminal state; the urls record goes.
    fn relay_drop(&self, why: &'static str) {
        let mut slot = self.relay.lock_poison();
        if let Some(client) = slot.client.as_ref() {
            client.stop();
            hilog::emit(&format!("connector: relay client stopped ({why})"));
        }
        slot.urls.clear();
        slot.credential_protocol = None;
    }

    /// 撤销清理 (N13 plan §4: 「注销/destroy 后 WSS 必须消失，不得留出站连
    /// 接」): called from `ConnectorHandle::stop()` AND when the connector
    /// worker ends by itself — the relay client must never outlive the
    /// connector. The handle is kept so status can render `Dead`.
    /// N13-D2: the relay-carrier pump and every attached lane are torn down
    /// with it (no reachable bearer, no residual outbound connection).
    fn stop_relay(&self) {
        {
            let mut slot = self.relay.lock_poison();
            if let Some(client) = slot.client.as_ref() {
                client.stop();
                hilog::emit("connector: relay client stopped (connector teardown)");
            }
            slot.credential_protocol = None;
        }
        if let Some(carrier) = self.relay_carrier.get() {
            carrier.shutdown();
        }
    }

    /// N13-D2 — arm the WG relay-carrier pump after a relay client start
    /// (called from the sync path; idempotent). No-op unless the WG seam is
    /// carrier-capable: a seam that cannot host lanes must never cause
    /// relay subscriptions it cannot use (fail-closed honesty).
    /// N13-D3: the SAME call supplies the carrier's per-peer advertisement
    /// map (shared with the receive path) and the foreign-relay spawn
    /// context of this sync's relay set.
    fn relay_carrier_client_started(
        &self,
        client: crate::relay_client::RelayClient,
        relay: &crate::network_map::RelayServers,
    ) {
        let (Some(wg), Some(rt)) = (self.relay_wg.get(), self.relay_runtime.get()) else {
            return;
        };
        if !wg.carrier_capable() {
            return;
        }
        if self.relay_carrier.get().is_none() {
            // N13-D3: the carrier reads the SAME advertisement map the signal
            // receive path writes — created here, shared with the connector.
            // ALIGN guard (0.0.28): the carrier and the ICE orchestrator also
            // share the connector's relay plane → ICE plane bridge.
            let _ = self.relay_carrier.set(RelayCarrier::new_shared(
                wg.clone(),
                self.relay_ads.clone(),
                self.relay_plane.clone(),
            ));
        }
        let carrier = self.relay_carrier.get().expect("carrier slot just set");
        if !carrier.has_client(&client) {
            carrier.attach_client(client);
            carrier.ensure_pump(rt);
        }
        // N13-D3: the foreign-relay spawn context rides the SAME sync that
        // (re)armed the home client (official manager.go `openConnVia` reuses
        // one token store + peerID across home and foreign relay clients).
        // Runs on EVERY relay sync — including the same-URL token refresh,
        // where it rotates the token of every LIVE foreign client without
        // reconnecting them (`update_token`).
        self.relay_foreign_ctx(carrier, relay);
    }

    /// N13-D3: hand the carrier the foreign-relay spawn context derived from
    /// this sync's relay set. Same fail-closed gate as
    /// [`ConnectorShared::relay_apply`]: an empty URL set or an unusable
    /// token leaves the PREVIOUS context in place — never a half-built one.
    /// The URLs parse ALL-OR-NOTHING, mirroring
    /// [`crate::relay_client::RelayClientConfig::new`]: a set the home client
    /// would refuse can never become a foreign dial target.
    fn relay_foreign_ctx(
        &self,
        carrier: &std::sync::Arc<RelayCarrier>,
        relay: &crate::network_map::RelayServers,
    ) {
        let Some(attach) = self.relay_attach.as_ref() else {
            return;
        };
        if relay.urls.is_empty() {
            return;
        }
        // L4: the credential form is resolved by the SAME switch as
        // `relay_apply` — a bound token gives every foreign client a v2
        // credential (and its own per-host proof), a legacy server keeps the
        // legacy pair. [`ConnectorShared::relay_credential`] already logged
        // this sync's refusal (and blocker D's withdrawal ran there too), so an
        // `Err` here is silent.
        let Ok(credential) = self.relay_credential(attach, relay) else {
            return;
        };
        let mut urls = Vec::with_capacity(relay.urls.len());
        for url in &relay.urls {
            match crate::relay_client::RelayUrl::parse(url) {
                Ok(parsed) => urls.push(parsed),
                Err(_) => return,
            }
        }
        carrier.set_foreign_ctx(attach.clone(), urls, credential);
    }

    /// The running relay client handle, if any (slot reader shared by the
    /// status section and the handle accessor).
    fn relay_handle(&self) -> Option<crate::relay_client::RelayClient> {
        self.relay.lock_poison().client.clone()
    }

    /// The status document's `relay` section (counts/urls/class only —
    /// never token material; credential discipline as everywhere else).
    /// The ADVERTISED url set rides along in EVERY state (also
    /// `relay_enabled:false`); the runtime fields (enabled/state/counters)
    /// keep their exact pre-existing semantics.
    fn relay_status(&self) -> RelayStatus {
        let advertised_urls = self.relay.lock_poison().advertised_urls.clone();
        let advertised = !advertised_urls.is_empty();
        if !self.relay_enabled {
            return RelayStatus {
                advertised,
                advertised_urls,
                ..RelayStatus::disabled()
            };
        }
        let slot = self.relay.lock_poison();
        let urls = slot.urls.clone();
        let Some(client) = slot.client.as_ref() else {
            return RelayStatus {
                enabled: true,
                state: relay_state_token(crate::relay_client::RelayState::Disconnected).into(),
                urls,
                advertised,
                advertised_urls,
                ..RelayStatus::empty_counters()
            };
        };
        let stats = client.stats();
        RelayStatus {
            enabled: true,
            state: relay_state_token(stats.state).into(),
            urls,
            advertised,
            advertised_urls,
            reconnects: stats.reconnects,
            frames_tx: stats.frames_tx.iter().sum(),
            frames_rx: stats.frames_rx.iter().sum(),
            transport_bytes: stats.transport_tx_bytes + stats.transport_rx_bytes,
            token_valid: matches!(
                client.token_validity(),
                crate::relay_client::TokenValidity::Valid { .. }
            ),
            last_error_class: stats.last_error_class.map(|c| relay_error_class_token(c).to_string()),
            current_url: stats.current_url.clone(),
        }
    }

    /// L5: booleans + one enum token describing peer-auth state. Non-blocking
    /// (`try_lock`): a busy relay leaf leaves the two relay-derived fields
    /// unknown (`null`), never fabricated.
    fn peer_auth_snapshot(&self) -> PeerAuthSnapshot {
        let relay = try_lock_poison(&self.relay);
        PeerAuthSnapshot {
            enabled: self.peer_auth_enabled,
            has_key: self.peer_auth_has_key,
            bound_token_present: relay.as_ref().map(|slot| slot.bound_token_present),
            relay_protocol: relay.as_ref().and_then(|slot| {
                slot.credential_protocol.map(|version| match version {
                    crate::relay::ProtocolVersion::V1 => "v1",
                    crate::relay::ProtocolVersion::V2 => "v2",
                })
            }),
        }
    }

    fn count_retryable_failure(&self) {
        self.lock().reconnects += 1;
    }

    fn set_logout_ok(&self, ok: bool) {
        self.lock().logout_ok = Some(ok);
    }

    /// N2-H (design §4.0 stun row): `netbird_config.stuns[]` as the ICE
    /// orchestrator PARSED it (what `set_stuns` accepted — the exact set core
    /// gathers against). Read from the session's own state: neither public
    /// document carries it, and §5.2 forbids adding it there.
    fn stuns(&self) -> Vec<crate::ice::StunServer> {
        self.ice.get().map(|ice| ice.lock_poison().stuns().to_vec()).unwrap_or_default()
    }

    fn remember_login_signal(&self, response: &crate::grpc::proto::LoginResponse) {
        let Some(cfg) = response.netbird_config.as_ref() else {
            return;
        };
        // L2: login is the OTHER authToken delivery point (`prepareLoginResponse`,
        // server.go:887-906). Hand it to the signal configuration for L3 to
        // read (L2 injects no metadata); OFF never retains it.
        if self.peer_auth_enabled {
            if let Some(rt) = self.signal.get() {
                rt.set_auth_token(&cfg.auth_token);
            }
        }
        if let Some(uri) = cfg
            .signal
            .as_ref()
            .map(|signal| signal.uri.as_str())
            .filter(|uri| !uri.is_empty())
        {
            if let Some(rt) = self.signal.get() {
                rt.set_uri(uri);
                hilog::emit("connector: signal URI received from login");
            }
        }
    }

    /// 证书姿态 S1/S2：写入一次 management 下发的 certificate-posture challenge
    /// （nonce + CA PEM）。
    ///
    /// Login 与 Sync 两处共用（Sync 的推送 update 也走
    /// [`ConnectorShared::apply_update`]）。时钟注入：`now_ms` 由调用方给出
    /// （测试传固定值，生产传 [`unix_now_ms`]）。challenge 变化时回一条 hilog
    /// 观测行——只含 generation、nonce 长度与 CA 条数，绝不记内容
    /// （`docs/evidence-schema.md:137`）。
    fn observe_cert_posture(
        &self,
        challenge: Option<crate::grpc::proto::CertificateChallenge>,
        now_ms: u64,
    ) {
        let line = self.cert_posture.lock_poison().observe(challenge, now_ms);
        if let Some(line) = line {
            hilog::emit_evidence(&line);
            // S3：新的 challenge generation 是最小刷新路径**唯一**的收集触发点
            // —— 签一次、写缓存、上送一次 `SyncMeta`（不搬上游 1 分钟轮询）。
            self.refresh_cert_proofs();
        }
    }

    /// 证书姿态 S1/S2：把 Login 响应携带的 challenge 写入同一状态。
    ///
    /// challenge（nonce + CA PEM）由 `grpc.rs` 的
    /// [`crate::grpc::certificate_challenge`] 在 Login 解码时提取（上游 Login
    /// 下发点 `server.go:795` @v0.84.0）。
    fn observe_login_cert_posture(&self, outcome: &LoginOutcome, now_ms: u64) {
        self.observe_cert_posture(outcome.certificate_challenge.clone(), now_ms);
    }

    /// 证书姿态 S1 只读 getter：S3 从这里取当前/上一窗 nonce（连同 generation
    /// 与注入时钟）去挂 proof。克隆返回，调用方不持有锁。
    #[allow(dead_code)] // S3 接入点；S1 只有单测调用。
    fn cert_posture(&self) -> CertPostureState {
        self.cert_posture.lock_poison().clone()
    }

    /// 证书姿态 S2 只读句柄：S3 用它（配合 [`Self::cert_posture`] 的
    /// challenge）签名并组装 proof。
    ///
    /// **语义**：每次调用都从 `cert_store_dir` 重新枚举一次目录，返回**当前**
    /// 磁盘内容的快照。目录小、且只在 challenge generation 变化时由
    /// [`Self::refresh_cert_proofs`] 调用，所以不缓存目录 mtime、也不加定时器
    /// ——证书轮换（换文件/换链）在下一次 generation 直接生效，不需重启会话
    /// （上游 `fileStore.Candidates` 同样每次收集重新枚举目录，
    /// `client/internal/certproof/store.go:90-110` @v0.84.0）。
    ///
    /// `None` = 没配置 `cert_store_dir`（或目录打不开，只记一行脱敏状态），
    /// 即「没有可签的证书」——与上游零配置移动端同档，不是错误；目录不存在
    /// / 为空 ⇒ `Some(空 store)`，同样只表现为「不发 proof」。
    #[allow(dead_code)] // S3 接入点；S2 只有单测调用。
    fn cert_proof_store(&self) -> Option<Arc<crate::certproof::CertProofStore>> {
        open_cert_proof_store(self.cert_store_dir.get().map(String::as_str))
    }

    /// 证书姿态 S3：安装 `SyncMeta` 上送接缝（登录成功后调用一次；生产实现
    /// [`GrpcCertProofSender`]）。重复安装被忽略（`OnceLock`）。
    fn arm_cert_proof_sender(&self, client: ManagementGrpcClient, meta: PeerMeta) {
        let _ = self
            .cert_proof_sender
            .set(Arc::new(GrpcCertProofSender { client, meta }));
    }

    /// 证书姿态 S3：为当前 challenge generation 收集一次 proof，写进缓存，并
    /// 上送一次 `SyncMeta`。
    ///
    /// 只由 [`ConnectorShared::observe_cert_posture`] 在 generation **变化**时
    /// 调用：同一 generation 不重算、不重发（上游 `needsCollection` /
    /// `sameAsDelivered` 的最小等价，`engine_certposture.go:141-160`、`:105-113`
    /// @v0.84.0）。没有 store / 不知道 peer WG 公钥 ⇒ 什么都不做，行为与 S3 前
    /// 逐字节相同。
    fn refresh_cert_proofs(&self) {
        let Some(wg_pub_key) = self.cert_wg_pub_key.get() else { return; };
        let posture = self.cert_posture();
        if posture.generation == 0 {
            return;
        }
        // 证书轮换：generation 变了才重新枚举目录，拿磁盘上的最新候选。目录
        // 小、且这是**唯一**的收集触发点，所以不做 mtime 缓存、不加定时器。
        let Some(store) = self.cert_proof_store() else { return; };
        let mut cache = self.cert_proof_cache.lock_poison();
        if cache.for_generation == posture.generation {
            return; // same generation: neither recompute nor re-send
        }
        cache.proofs = self.collect_cert_proofs(&posture, store.as_ref(), wg_pub_key);
        cache.for_generation = posture.generation;
        cache.chain_fingerprint = crate::certproof::proofs_fingerprint(&cache.proofs);
        // 只记条数 / 算法名 / generation —— nonce、链、签名绝不进 hilog。
        hilog::emit_evidence(&format!(
            "connector: cert-posture proofs={} algs=[{}] gen={} (contents redacted)",
            cache.proofs.len(),
            cert_proof_algorithms(&cache.proofs),
            cache.for_generation,
        ));
        // 去重键 = generation + 链指纹：能到这里就说明 generation 变了（新
        // nonce / CA 集合），proof 会重签，必须重新上送。链指纹记录下来，供
        // 「链没变、nonce 也没变」的重复收集在更宽的触发条件下直接跳过。
        if let Some(sender) = self.cert_proof_sender.get() {
            sender.send(cache.proofs.clone());
        }
    }

    /// 证书姿态 S3：对 current challenge 算 proof；失败/为空时退回 previous
    /// （前一窗的 nonce 仍被 management 接受，`challenge.go:137-140` @v0.84.0）。
    fn collect_cert_proofs(
        &self,
        posture: &CertPostureState,
        store: &crate::certproof::CertProofStore,
        wg_pub_key: &[u8; crate::certproof::WG_PUB_KEY_LEN],
    ) -> Vec<crate::grpc::proto::CertificateProof> {
        let attempt = |nonce: &Option<Vec<u8>>, ca: &[String]| {
            let Some(nonce) = nonce.as_ref() else { return Vec::new(); };
            let challenge = crate::grpc::proto::CertificateChallenge {
                nonce: nonce.clone(),
                ca_certificates: ca.to_vec(),
            };
            match store.proofs(&challenge, wg_pub_key) {
                Ok(proofs) => proofs,
                Err(err) => {
                    // 拒绝原因只含长度 / CA 解析，绝不含 nonce 或证书字节。
                    hilog::emit(&format!("connector: cert-posture proof refused ({err})"));
                    Vec::new()
                }
            }
        };
        let current = attempt(&posture.challenge, &posture.ca_certificates);
        if !current.is_empty() {
            return current;
        }
        attempt(
            &posture.previous_challenge,
            &posture.previous_ca_certificates,
        )
    }

    /// R2: start the relay client from the LOGIN response's `netbird_config`
    /// instead of waiting for the first Sync. Upstream reads the SAME field
    /// (`parseRelayInfo(loginResp)`, connect.go:570-582) and serves the relay
    /// manager BEFORE `engine.Start` (connect.go:464-478) — but its
    /// `Serve()` may block engine startup for up to 30 s
    /// (picker.go:17,36-38). This does the opposite: it only starts the
    /// client's own worker (dialing happens there) and returns immediately,
    /// so NO connection phase ever waits on the relay.
    ///
    /// Reuses [`ConnectorShared::relay_apply`] verbatim so the Sync path
    /// stays the single owner of the lifecycle: a later same-URL sync only
    /// refreshes the token (`update_token`, no reconnect), a changed URL set
    /// replaces the client, and the carrier attach is skipped when the SAME
    /// client is already armed ([`RelayCarrier::has_client`]).
    ///
    /// A login response WITHOUT a relay block (or with an empty URL set) is
    /// NOT a revocation: only the Sync path may tear the client down
    /// (upstream `handleRelayUpdate(nil)` engine.go:1175-1214), so a
    /// config-less/reconnect login can never flap a live relay.
    fn remember_login_relay(&self, response: &crate::grpc::proto::LoginResponse) {
        if !self.relay_enabled {
            return;
        }
        let Some(cfg) = response.netbird_config.as_ref() else {
            hilog::emit("connector: relay login-start skipped (login carries no netbird-config)");
            return;
        };
        let Some(relay) = crate::network_map::NetbirdServers::from_proto(cfg).relay else {
            hilog::emit("connector: relay login-start skipped (login advertises no relay)");
            return;
        };
        if relay.urls.is_empty() {
            hilog::emit("connector: relay login-start skipped (empty relay url set)");
            return;
        }
        self.relay_apply(&relay);
        if let Some(client) = self.relay_handle() {
            let state = client.stats().state;
            self.relay_carrier_client_started(client, &relay);
            hilog::emit_evidence(&format!(
                "relay:login-start|urls={}|state={}",
                relay.urls.len(),
                relay_state_token(state)
            ));
        } else {
            hilog::emit("connector: relay login-start failed (no client; fail-closed)");
        }
    }

    /// Apply one decoded Sync update to the internal state and the data
    /// plane. Snapshot ordering follows upstream engine.go:1572-1576: a
    /// NetworkMap with a serial STRICTLY BELOW the last applied one is
    /// ignored (an equal serial still applies).
    fn apply_update(&self, wg: &dyn WgPeerApplier, host: &dyn ConfigApplier, update: &SyncUpdate) {
        // 证书姿态 S1: the certificate-posture challenge rides every
        // snapshot's `Checks` — the first Sync response (`sendInitialSync`,
        // server.go:1035 @v0.84.0) and every pushed update
        // (`peer_update_handler.go:131`). Collection only: S1 never signs it.
        // Applied BEFORE the map/deadline branches so a checks-only snapshot
        // still stores it.
        self.observe_cert_posture(update.certificate_challenge.clone(), unix_now_ms());
        if update.session_deadline_unix.is_some() {
            self.lock().deadline.apply_wire(update.session_deadline_unix);
        }
        // N5c: STUN server set rides every sync (netbird_config.stuns —
        // engine.go:1525-1541 updateSTUNs); applied even without a map.
        // N5d: the signal URI rides the same config (connectToSignal is fed
        // from netbirdConfig upstream, connect.go:715-731) and ARMS the real
        // signal link once both the URI and the shell-fed connect address
        // exist.
        let mut signal_uri: Option<String> = None;
        // N2-H I2 (design §13.13): the announced `stuns[]` URIs ride the same
        // netbird-config as the signal URI. `None` = this update carried no
        // config at all: the PREVIOUS announcement stays visible (mirrors both
        // the signal handling below and `ConnectorShared::stuns()`, whose
        // orchestrator set is only replaced when a config actually arrives).
        let mut stun_uris: Option<Vec<String>> = None;
        if let Some(cfg) = update.netbird_config.as_ref() {
            if let Some(ice) = self.ice.get() {
                ice.lock_poison().set_stuns(&cfg.stuns);
                if let Some(sockets) = self.ice_sockets.get() {
                    let stuns = ice.lock_poison().stuns().to_vec();
                    sockets.refresh_stun_dns(&stuns);
                }
            }
            stun_uris = Some(cfg.stuns.clone());
            if let Some(uri) = cfg.signal.as_ref() {
                signal_uri = Some(uri.clone());
            }
            // L2: hand the bound `authToken` to the signal configuration for
            // L3 (which injects the 4 metadata + proof; L2 injects NOTHING).
            // Switch OFF never retains it — the legacy path reads no token.
            if self.peer_auth_enabled {
                if let Some(rt) = self.signal.get() {
                    rt.set_auth_token(&cfg.auth_token);
                }
            }
            // Relay advertisement (NetbirdConfig.relay): the urls are public
            // routing material, the token is a management-issued credential —
            // log ONLY url count/values and whether a token rode along, never
            // the token itself. This is the read-only probe that confirms a
            // deployment actually advertises relays (relay implementation is
            // not in this increment).
            match cfg.relay.as_ref() {
                Some(r) => hilog::emit(&format!(
                    "connector: netbird-config relay urls={} token_present={} (uris={})",
                    r.urls.len(),
                    !r.token_payload.is_empty() && !r.token_signature.is_empty(),
                    r.urls.join(",")
                )),
                None => hilog::emit("connector: netbird-config relay none"),
            }
            // The ADVERTISEMENT is recorded on every sync REGARDLESS of the
            // `relay_enabled` opt-in (loop-dependency fix): the shell reads
            // `advertised_urls` from the status document to install its
            // N2-H relay exclusion BEFORE it may enable relay. `None` (no
            // relay in this sync's config) clears the record — the status
            // then honestly says "not advertised". Bookkeeping only: this
            // never dials; the client lifecycle below stays gated exactly
            // as before, so `relay_enabled:false` keeps ZERO outbound relay
            // behavior.
            {
                let mut slot = self.relay.lock_poison();
                slot.advertised_urls =
                    cfg.relay.as_ref().map(|r| r.urls.clone()).unwrap_or_default();
                // signal seam 镜像（WG over relay 修复）：OFFER/ANSWER 的
                // Body 必须携带本端广告的中继地址（signalexchange.proto
                // 字段 8；上游 handshaker.go:224-242 每个 offer/answer 都
                // 填），对端**只在**该字段非空时才为我方 OpenConn 建中继
                // lane（worker_relay.go:122-127 → :69）——缺失即"帧在发、
                // 对端不建 lane、wgSessions=0"。取广告集**第一个**
                // （management 广告序 = 上游 picker 的候选序；生产部署单
                // URL，与上游"本端连接的实例地址"一致，多 URL 见
                // `RealSignalExchange::set_relay_address` 注释）。未广告 →
                // `None` 清除，字段回到缺省（无 relay 部署行为不变）。
                // 广告记录本身无条件于 `relay_enabled`（上面的既有规则），
                // 镜像沿用同一规则：仅 bookkeeping，绝不 dial。
                let advertised_first = slot.advertised_urls.first().cloned();
                drop(slot);
                if let Some(rt) = self.signal.get() {
                    rt.exchange.set_relay_address(advertised_first);
                }
            }
            // N13-D1: run/update the relay client (opt-in only — with
            // `relay_enabled:false` (the hard default) NOTHING below runs
            // and the device path behaves exactly as before). Relay rides
            // netbird_config, so this happens BEFORE the map-serial gate
            // (every sync refreshes, upstream engine.go:1185-1214).
            // N13-D2: a started relay client arms the WG carrier pump (the
            // relay bearer over the WG seam); management dropping the relay
            // advertisement detaches every lane (fail-closed).
            if self.relay_enabled {
                match cfg.relay.as_ref() {
                    Some(r) => {
                        self.relay_apply(r);
                        if let Some(client) = self.relay_handle() {
                            self.relay_carrier_client_started(client, r);
                        }
                    }
                    None => {
                        self.relay_drop("relay-removed-from-sync");
                        if let Some(carrier) = self.relay_carrier.get() {
                            // N13-D3: management revoked the relay — the
                            // FOREIGN clients must go with the home one (no
                            // orphan outbound relay connection). Before
                            // `detach_all`: closing a foreign client takes
                            // the lifecycle lock itself, so it must not run
                            // under a holder (see [`RelayCarrier::shutdown`]).
                            carrier.stop_foreign_all("relay-removed-from-sync");
                            carrier.detach_all();
                        }
                    }
                }
            }
        } else {
            // config-less snapshot: keep the previously announced URI visible
            signal_uri = self.lock().net_config.as_ref().and_then(|c| c.signal.clone());
            // …and the previously announced stun set (see `stun_uris` above)
            stun_uris = self.lock().net_config.as_ref().map(|c| c.stuns.clone());
        }
        // LoginResponse can carry signal even when later Sync updates omit it.
        // Preserve it in the runtime so config-less NetworkMaps expose the URI.
        if signal_uri.is_none() {
            signal_uri = self.signal.get().and_then(|rt| rt.uri.lock_poison().clone());
        }
        if let Some(uri) = signal_uri.as_ref() {
            if let Some(rt) = self.signal.get() {
                rt.set_uri(uri);
                if self.is_running() {
                    rt.maybe_start();
                }
            }
        }
        let Some(map) = update.network_map.as_ref() else {
            // No NetworkMap in this snapshot; the receipt still refreshes
            // the "last update" marker (the session deadline above was
            // already applied).
            self.lock().last_update_unix = Some(unix_now());
            return;
        };
        // T0 e15ac: enter the SHARED route critical section. From here through
        // `host.apply` below, the map serial gate, the filter/rebuild of
        // `net_routes_all` + the shell snapshot, the WG managed-route apply and
        // `host.apply` form ONE section against the live selection setter
        // ([`ConnectorShared::route_selection_set_at`]). Everything ABOVE this
        // line (config/relay/STUN/signal bookkeeping) is deliberately NOT
        // serialized with it. Lock order: `route_apply` → `inner`.
        let _route_apply = self.route_apply.lock_poison();
        {
            let g = self.lock();
            if g.last_serial > map.serial {
                let last = g.last_serial;
                drop(g);
                hilog::emit(&format!(
                    "connector: outdated network map serial {last} > {}, ignored",
                    map.serial
                ));
                self.lock().last_update_unix = Some(unix_now());
                return;
            }
        }
        for (index, route) in map.routes.iter().enumerate() {
            hilog::emit(&crate::route_audit::managed_route_line(
                map.serial,
                index,
                map.routes.len(),
                route,
            ));
        }
        // decision B — the ONE filtering point. Order matters and is the
        // contract:
        //   1. the audit lines above ran on the UNFILTERED map (every
        //      advertised row is witnessed, including user-disabled ones);
        //   2. the UNFILTERED catalog is snapshotted for the future public
        //      catalog (`connector_routes_json`, disabled candidates visible);
        //   3. only then is the EFFECTIVE clone built and shadowed over `map`,
        //      so every consumer below — the shell snapshot
        //      (`ShellNetworkConfig::from_map_gated`), `net_routes_all`, the
        //      WG managed-route apply, and `host.apply` — sees the SAME
        //      filtered route list. Peer `allowed_ips` (the overlay /32s) are
        //      NOT filtered: the selection governs managed routes only.
        // Since this commit the filter is the ONE [`effective_routes`] entry:
        // exit-node reconciliation FIRST (it is what consumes `skip_auto_apply`
        // and writes the single-exit state), then the exit-aware filter.
        // Non-exit networks keep default-on minus explicit deselections; exits
        // follow upstream v0.84.0 (`manager.go:445-447`:
        // `updateRouteSelectorFromManagement` → `FilterSelectedExitNodes`).
        // This is a DELIBERATE behavior change from the v1 contract ("all exits
        // on", byte-identical to the pre-increment behavior) — see
        // `artifacts/upstream-eval-2026-11-30/spec-exit-wiring.md` §7 step 1.
        let effective = {
            let mut g = self.lock();
            let selected = effective_routes(&mut g.route_selection, &map.routes);
            g.advertised_routes =
                Some(AdvertisedRoutes { serial: map.serial, routes: map.routes.clone() });
            let mut effective = map.clone();
            effective.routes = selected;
            effective
        };
        let map = &effective;
        let peers = map.peers.len() + map.offline_peers.len();
        // N5c: default-route gate input now includes the ICE view — the data
        // plane is only "ICE-ready" when at least one peer has a LANDED
        // endpoint (Connected + apply_endpoint OK). All-Failed/never-connected
        // peers keep the default route HELD (N3-7 linkage).
        // N13-D1: the same gate now accepts a SECOND carrier — the relay
        // client at Ready (T0 Q3 two-path rule, see `two_path_readiness`).
        let ice_ready = {
            let summary = self.ice.get().map(|ice| ice.lock_poison().summary());
            match summary {
                Some(s) => ice_ready_for_default_route(&s),
                None => true, // no orchestrator (unit-test construction): N3-7 semantics unchanged
            }
        };
        let (local_dns, applied_dns) = self.apply_dns(map);
        {
            let mut g = self.lock();
            g.last_serial = map.serial;
            g.peer_count = peers;
            g.route_count = map.routes.len();
            // N3-6/N3-7: snapshot the shell-applicable subset, through the
            // default-route safety gate (force flag + live WG readiness).
            // N5d: the signal URI rides the snapshot so the shell can
            // resolve + protect + feed the signal socket.
            // N13-D1: relay readiness is the second carrier (independent of
            // the ICE view — never merged into ICE counters).
            let relay_ready = self.relay_ready();
            let data_plane_ready =
                two_path_readiness(wg.tunnel_ready(), ice_ready, relay_ready);
            let mut dns_map = map.clone();
            dns_map.dns = applied_dns;
            let mut snapshot =
                ShellNetworkConfig::from_map_gated(&dns_map, g.force_default_route, data_plane_ready);
            snapshot.local_dns = local_dns;
            if data_plane_ready && !g.force_default_route && !ice_ready && relay_ready {
                // the relay path enabled the route — name it in the token
                snapshot.default_route_reason = DEFAULT_ROUTE_REASON_RELAY_READY.to_string();
            }
            snapshot.signal = signal_uri;
            // N2-H I2: the announced stun URIs (verbatim; empty = honest gap)
            snapshot.stuns = stun_uris.unwrap_or_default();
            // N7: keep the UNGATED route record so `refresh_net_gate` can
            // re-export / re-hold the default route as live readiness moves
            g.net_routes_all = map
                .routes
                .iter()
                .map(|r| ShellRouteEntry {
                    network: route_network_string(&r.network),
                    is_default: r.network.is_default(),
                })
                .collect();
            g.net_config = Some(snapshot);
        }
        // N5c: reconcile the per-peer ICE orchestrator with the map's
        // connectable peers (allowed_ips only — that is the data plane this
        // client can route to).
        // N13-D2: the same key set is the relay-carrier lane universe (the
        // carrier pump opens lanes exactly for these peers).
        let connectable_keys: Vec<String> = map
            .peers
            .iter()
            .filter(|p| !p.allowed_ips.is_empty())
            .map(|p| p.wg_pub_key.clone())
            .collect();
        if let Some(ice) = self.ice.get() {
            ice.lock_poison().set_peers(&connectable_keys);
        }
        match self.relay_carrier.get() {
            Some(carrier) => carrier.set_peers(&connectable_keys),
            // N13-D3: no carrier (relay never armed / seam not carrier-capable)
            // — the advertisement map is still the same per-peer routing
            // record, so bound it to the connectable set exactly as
            // `set_peers` does. The sender key of a signal frame is only as
            // authenticated as its envelope (the server routes by RECIPIENT),
            // so entries for keys outside the network map must never
            // accumulate without bound.
            None => {
                self.relay_ads
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|k, _| connectable_keys.contains(k));
            }
        }
        // WG data plane: register remote + offline peers (identity +
        // allowed_ips only — module limitation statement).
        let mut entries = Vec::with_capacity(peers);
        for p in map.peers.iter().chain(map.offline_peers.iter()) {
            entries.push(WgPeerEntry {
                pub_key_b64: p.wg_pub_key.clone(),
                allowed_ips: p.allowed_ips.clone(),
            });
        }
        match wg.apply_peers(&entries) {
            Ok(()) => self.lock().wg_apply_failed = false,
            Err(_) => {
                let mut g = self.lock();
                g.wg_apply_failed = true;
                g.wg_apply_errors += 1;
            }
        }
        // N6: management-issued network routes → WG routing table. The map's
        // peer allowed_ips only carry the overlay /32s; the routed subnets
        // (e.g. 192.168.50.0/24 behind routing peers, HA = two entries with
        // the same network) would otherwise hit `no-route`. System-side
        // routing is untouched (the shell installs managed routes into the
        // platform VpnConfig).
        if wg.apply_managed_routes(&map.routes).is_err() {
            let mut g = self.lock();
            g.wg_apply_failed = true;
            g.wg_apply_errors += 1;
        }
        // Routes / DNS / own address go to the shell side.
        host.apply(map);
        self.lock().last_update_unix = Some(unix_now());
        hilog::emit(&format!(
            "connector: network map applied serial={} peers={} routes={}",
            map.serial,
            map.peers.len(),
            map.routes.len()
        ));
    }
}

// ---------------------------------------------------------------------------
// N13-D2: the WG relay-carrier orchestrator (lanes + inbound pump)
// ---------------------------------------------------------------------------

/// Observability of the relay-carrier orchestration (counters only — peer
/// keys are PUBLIC material but even they are not rendered here; the
/// per-carrier byte/packet counts live on the WG device stats).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayCarrierStats {
    /// `open_conn` calls that saw `PeersOnline` (§4.1).
    pub lanes_open_ok: u64,
    /// `open_conn` failures (typed; logged once — the NEXT received
    /// OFFER/ANSWER is what retries, upstream `worker_relay.go:71-74`).
    pub lanes_open_failed: u64,
    /// Lane handles actually attached to the WG seam.
    pub attach_ok: u64,
    /// WG seam carrier-attach refusals (e.g. unregistered peer — config bug).
    pub attach_err: u64,
    /// Lane detachments (revocation / relay-down fail-closed / stop /
    /// peer went offline — the presence reconcile in
    /// [`RelayCarrier::reconcile_presence`]).
    pub detach_ok: u64,
    /// Inbound relay datagrams fed to the WG device (matched senders).
    pub frames_in: u64,
    /// Reply datagrams the device produced while processing them.
    pub frames_in_replies: u64,
    /// Inbound relay datagrams whose sender matched NO registered peer
    /// (dropped + counted — never fed to the device).
    pub frames_in_unknown: u64,
    /// Last `open_conn` failure class (stable token, diagnostics only).
    pub last_open_error: Option<&'static str>,
    /// Foreign relay clients started (one per distinct advertised URL,
    /// official manager.go `relayClients` map entries).
    pub foreign_opened: u64,
    /// Foreign relay clients closed (idle sweep / revoked / teardown /
    /// server disconnect).
    pub foreign_closed: u64,
}

/// Foreign-relay idle policy — official `shared/relay/client/manager.go`:
/// `relayCleanupInterval = 60s` (sweep cadence) and
/// `keepUnusedServerTime = 5s` (grace before a foreign relay with NO live
/// lane may be closed). Effective idle window is therefore 5–65s, exactly
/// upstream's shape.
const FOREIGN_RELAY_SWEEP: Duration = Duration::from_secs(60);
const FOREIGN_RELAY_GRACE: Duration = Duration::from_secs(5);

/// Which relay server a lane to a peer must ride — the official
/// `WorkerRelay.OnNewOffer` → `Manager.OpenConn(serverAddress, peerKey)`
/// decision (worker_relay.go:48-69 `preferredRelayServer` +
/// manager.go:162-194). The CONTROLLER's home relay is the meet point:
/// the controller (higher WG public key, upstream `isController =
/// LocalKey > Key`) opens on its own home relay, the other side dials the
/// controller's ADVERTISED URL (`relayServerAddress` of the received
/// offer/answer) — as a foreign relay client when it differs from home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayChoice {
    /// The lane rides our home relay client (also the fallback when the
    /// remote advertises nothing — the pre-foreign behavior).
    Home,
    /// The lane rides a dedicated client to this remote-advertised URL.
    Foreign(crate::relay_client::RelayUrl),
}

/// Upstream `isController(config) = config.LocalKey > config.Key`
/// (conn.go:1040-1042, base64 WG public key STRING compare, lexicographic)
/// — so the REMOTE is the controller (and its advertised relay the meet
/// point) exactly when the peer's key sorts above ours. The same
/// asymmetric comparison our ICE layer already replicates
/// (`peer_conn::deterministic_controlling`); both sides compute it
/// independently and agree.
pub fn remote_is_controller(local_wg_pubkey: &str, peer_wg_pubkey: &str) -> bool {
    peer_wg_pubkey > local_wg_pubkey
}

/// Canonical relay-URL comparison: parse both sides so scheme case and
/// default ports normalize (`RELS://x` ≡ `rels://x:443`). An unparseable
/// home string never equals a canonical form (mirrors upstream's plain
/// string compare, which treats any mismatch as foreign).
fn same_relay_url(candidate: &str, canonical: &str) -> bool {
    match crate::relay_client::RelayUrl::parse(candidate) {
        Ok(url) => url.config_string() == canonical,
        Err(_) => candidate.trim() == canonical,
    }
}

/// Decide the relay server for one peer's lane (pure — no client is
/// created here; `RelayCarrier::lane_client` resolves the decision).
///
/// - We are the controller → [`RelayChoice::Home`] (upstream
///   `preferredRelayServer` returns the controller's own address).
/// - Remote is the controller: its advertised URL is the meet point —
///   [`RelayChoice::Foreign`] unless it is (canonically) our home relay.
///   No advertisement / an unparseable one falls back to Home (our
///   long-standing single-relay behavior; upstream would skip the relay
///   lane entirely for a non-advertising remote).
/// - While the home client has no live session yet, an advertised URL
///   that is INSIDE our configured set still counts as Home (the dial
///   round may land there); once connected, only the live session URL is
///   Home (upstream compares against the connected instance URL,
///   manager.go:430-436).
pub fn choose_relay_url(
    advertised: Option<&str>,
    remote_controller: bool,
    home_current_url: Option<&str>,
    configured: &[crate::relay_client::RelayUrl],
) -> RelayChoice {
    if !remote_controller {
        return RelayChoice::Home;
    }
    let Some(advertised) = advertised else {
        return RelayChoice::Home;
    };
    let Ok(url) = crate::relay_client::RelayUrl::parse(advertised) else {
        return RelayChoice::Home;
    };
    let canonical = url.config_string();
    match home_current_url {
        Some(current) => {
            if same_relay_url(current, &canonical) {
                RelayChoice::Home
            } else {
                RelayChoice::Foreign(url)
            }
        }
        None => {
            if configured.iter().any(|u| u.config_string() == canonical) {
                RelayChoice::Home
            } else {
                RelayChoice::Foreign(url)
            }
        }
    }
}

/// N13-D2: the relay↔WG bridge for one connector — upstream's wgProxy
/// orchestrator in minimal form. Duties:
///
/// - **lanes**: for every connectable peer (network-map keys) hold one
///   subscribed relay lane: `open_conn` (waits for `PeersOnline`, §4.1) →
///   attach a [`crate::relay_client::RelayWgCarrier`] to the WG seam. The
///   device's own dispatch keeps the bearer priority (`Relay < ICE`):
///   attaching a lane NEVER diverts traffic that has an ICE-selected path.
/// - **inbound pump**: `RelayClient::recv()` frames are reversed from the
///   sender peer id to the WG public key (the peer id IS derived from it,
///   relay spec §3.2 — the matching rule is documented in
///   `crate::wg_device`, N13-D2「入向匹配映射」) and fed to the device's
///   carrier ingress. Unknown senders are dropped + counted.
/// - **fail-closed lifecycle**: relay not Ready ⇒ lanes detached (a dead
///   relay must not look like a path); peer removed from the map ⇒ lane
///   detached; `shutdown()` (connector stop / worker end) ⇒ pump aborted +
///   all lanes detached — no reachable relay bearer survives the connector.
///
/// fd contract: this struct holds NO fd. The lane handles are pure Rust
/// objects over the relay client; the relay WSS/TCP socket is native-owned
/// by the relay client session and outlives nothing (D1 teardown); the
/// platform TUN raw fd is never touched here (closed only by the shell's
/// `VpnConnection.destroy()`).
pub struct RelayCarrier {
    /// The live HOME relay client (set at the first start / refreshed when
    /// the URL set changes — a swap aborts the old pump and detaches lanes:
    /// presence does not survive a relay reconnect, D1 semantics).
    client: Mutex<Option<crate::relay_client::RelayClient>>,
    wg: std::sync::Arc<dyn WgPeerApplier>,
    /// Connectable peer keys ↔ their relay peer ids (the reverse map for
    /// the inbound pump; rebuilt from every network-map sync).
    peers: Mutex<Vec<(String, crate::relay::PeerId)>>,
    /// Currently attached lanes: peer key → (the carrier handle the WG
    /// seam received, the relay URL the lane rides). The URL enables the
    /// stale-lane reconcile: when a peer's advertised relay changes (or
    /// the choice flips home/foreign), the old lane is detached and
    /// re-opened on the new choice. Identity for idempotent attach/detach
    /// bookkeeping remains the carrier handle.
    attached: Mutex<HashMap<String, (std::sync::Arc<crate::relay_client::RelayWgCarrier>, String)>>,
    /// Peers whose fresh OFFER/ANSWER arrived on the signal link — the ONLY
    /// trigger that opens a lane (upstream `WorkerRelay.OnNewOffer`,
    /// worker_relay.go:44-90, wired at conn.go:258 and fired by the
    /// handshaker on a received OFFER *or* ANSWER, handshaker.go:127-151).
    /// Written by [`RelayCarrier::request_lane`] (the signal receive path
    /// calls it for every OFFER/ANSWER it routes) and consumed by the pump's
    /// pass, which is why a peer that never sends anything costs ZERO relay
    /// subscriptions. A request that finds a live lane or an in-flight open
    /// is reused/coalesced, exactly like upstream's `ErrConnAlreadyExists`
    /// (worker_relay.go:60-64) and `AsyncOfferListener`'s `latest`
    /// (handshaker_listener.go:29-53).
    lane_requests: Mutex<std::collections::HashSet<String>>,
    /// Lifecycle guard (T0-0018 follow-up): the lane-open COMMIT — validity
    /// re-check + WG attach + attached-table insert, see
    /// [`RelayCarrier::commit_lane_open`] — and every invalidating transition
    /// ([`RelayCarrier::attach_client`] re-arm/swap, [`RelayCarrier::set_peers`]
    /// removal, [`RelayCarrier::shutdown`]) run under THIS mutex, so they are
    /// mutually exclusive: a late open either sees invalid state and drops,
    /// or commits before the invalidator, whose detach under the same lock
    /// then removes it — a removed/stopped carrier can never be resurrected
    /// by a late open. `true` = armed (between attach_client and shutdown).
    /// LOCK ORDER: `lifecycle` first, then one leaf lock at a time
    /// (client/peers/attached/pending_opens/lane_requests/ads/
    /// foreign_ctx/foreign); never held across an await; no leaf holder
    /// ever acquires `lifecycle` (no ABBA). The relay→ICE bridge
    /// ([`RelayPlaneLink`]) is one more PURE LEAF in that list: taken last,
    /// acquires nothing, and never leads into the orchestrator or the WG
    /// device — which is why the detach path may enqueue under this guard.
    lifecycle: Mutex<bool>,
    /// Per-peer in-flight lane-open task — at most ONE per peer (0018 fix:
    /// opens run as managed tasks so a peer that never comes online parks
    /// only its own task, never the inbound pump). The pump spawns and never
    /// awaits them; entries carry a generation (`AtomicU64` counter) so a
    /// task's finish removes ONLY its own registration — an aborted-but-
    /// never-yielded old task must not unregister a newer task's entry (that
    /// would orphan it from abort/shutdown bookkeeping and break
    /// single-flight). Aborted on peer removal / client swap / pump exit /
    /// teardown; reaped on the pump tick if a task died without bookkeeping.
    pending_opens: Mutex<HashMap<String, (u64, tokio::task::JoinHandle<()>)>>,
    /// Generation counter for [`RelayCarrier::pending_opens`] entries.
    next_open_gen: std::sync::atomic::AtomicU64,
    stats: Mutex<RelayCarrierStats>,
    /// The production pump task (spawned on the connector runtime).
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Per-peer relay URL ADVERTISED by the remote (signal OFFER/ANSWER
    /// `relayServerAddress`, recorded by the signal link). Shared with the
    /// connector (written by the signal route, read here) so entries exist
    /// even before the carrier is first armed. Peer keys are PUBLIC WG
    /// material; URLs are public routing data — no secret ever enters.
    ads: Arc<Mutex<HashMap<String, String>>>,
    /// Spawn context for foreign relay clients (official manager.go
    /// `openConnVia`: same token store + peerID + dial config for every
    /// foreign URL). `None` = foreign lanes unavailable (carrier built
    /// without a relay attach — host/test constructions; lanes then fall
    /// back to the home relay).
    foreign_ctx: Mutex<Option<ForeignRelayCtx>>,
    /// Live foreign relay clients, keyed by CANONICAL URL string
    /// (re-use per relay server, official `relayClients` map). Each entry
    /// owns its inbound pump task feeding [`RelayCarrier::ingest`].
    foreign: Mutex<HashMap<String, ForeignRelayEntry>>,
    /// Generation counter for [`RelayCarrier::foreign`] entries (#8605). Each
    /// dialed foreign client carries its own identity so a pump exit from a
    /// SUPERSEDED instance can never evict its replacement — same ABA shape
    /// and the same fix as [`RelayCarrier::next_open_gen`] for pending opens.
    next_foreign_gen: std::sync::atomic::AtomicU64,
    /// Idle policy for the foreign sweep (grace / sweep interval),
    /// overridable for tests; see [`FOREIGN_RELAY_GRACE`].
    foreign_timing: Mutex<(Duration, Duration)>,
    /// Monotonic anchor of the last foreign sweep (pump tick gate).
    last_foreign_sweep: Mutex<Option<std::time::Instant>>,
    /// ALIGN guard（0.0.28）: the relay plane → ICE plane bridge this carrier
    /// PRODUCES into — per-peer lane-disconnect events, the shared relay
    /// transport state ([`RelayPlaneLink::set_transport_up`], upstream
    /// `relayManager.Ready()`), the local relay service availability
    /// ([`RelayPlaneLink::set_relay_available`], upstream `HasRelayAddress()`)
    /// and the remote's relay support
    /// ([`RelayPlaneLink::set_remote_relay_support`], upstream
    /// `WorkerRelay.OnNewOffer`). The connector shares ONE bridge between the
    /// carrier and the ICE orchestrator.
    ///
    /// LOCK ORDER: the bridge holds pure leaf locks only, so a producer call
    /// is always the LAST acquisition on this side (`lifecycle` → bridge leaf,
    /// or one carrier leaf → bridge leaf) and never leads back into the
    /// carrier, the orchestrator or the WG device. Nothing here ever calls
    /// INTO the orchestrator: that is the whole point of the event queue.
    relay_plane: Arc<RelayPlaneLink>,
}

/// One foreign relay client + its inbound pump (official manager.go
/// `RelayTrack`: the dialed client plus the reuse/cleanup bookkeeping).
struct ForeignRelayEntry {
    client: crate::relay_client::RelayClient,
    pump: tokio::task::JoinHandle<()>,
    created: std::time::Instant,
    /// Instance identity ([`RelayCarrier::next_foreign_gen`]). The pump hands
    /// it back on exit so a LATE `foreign_ended` from an entry that was
    /// already replaced (dead-entry eviction, #8605) closes nothing: the
    /// table entry it finds at `url` is a DIFFERENT generation. Same ABA
    /// guard `pending_opens` uses ([`RelayCarrier::finish_open`]).
    id: u64,
}

/// Everything needed to start a relay client for a FOREIGN URL: the SAME
/// management-issued credential as the home client (one token store
/// upstream), the local WG public key (peerID derivation) and the injected
/// seams. The credential is SECRET: manual Debug redacts it.
pub struct ForeignRelayCtx {
    pub attach: RelayAttach,
    pub credential: crate::relay_client::RelayCredential,
    /// The HOME configured URL set (the home-match rule of
    /// [`choose_relay_url`] while the home client has no live session).
    pub urls: Vec<crate::relay_client::RelayUrl>,
}

impl Clone for ForeignRelayCtx {
    fn clone(&self) -> Self {
        ForeignRelayCtx {
            attach: self.attach.clone(),
            credential: self.credential.clone(),
            urls: self.urls.clone(),
        }
    }
}

impl core::fmt::Debug for ForeignRelayCtx {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ForeignRelayCtx")
            .field("urls", &self.urls.iter().map(|u| u.config_string()).collect::<Vec<_>>())
            .field("credential", &self.credential)
            .finish()
    }
}

impl RelayCarrier {
    /// An unarmed orchestrator over `wg` (host/test entry: arm it with
    /// [`RelayCarrier::attach_client`] once a relay client exists; the
    /// connector arms it automatically from the sync path). Carries its own
    /// (empty) peer → advertised-relay-URL map — the connector shares the
    /// signal link's map through [`RelayCarrier::new_with_ads`].
    pub fn new(wg: std::sync::Arc<dyn WgPeerApplier>) -> std::sync::Arc<Self> {
        Self::new_with_ads(wg, Arc::new(Mutex::new(HashMap::new())))
    }

    /// [`RelayCarrier::new`] with the connector's SHARED advertisement map:
    /// `ads` is the peer → advertised-relay-URL map the signal link records
    /// OFFER/ANSWER advertisements into (shared handle, may pre-date arming).
    pub fn new_with_ads(
        wg: std::sync::Arc<dyn WgPeerApplier>,
        ads: Arc<Mutex<HashMap<String, String>>>,
    ) -> std::sync::Arc<Self> {
        Self::new_shared(wg, ads, RelayPlaneLink::new())
    }

    /// [`RelayCarrier::new_with_ads`] over an EXPLICIT relay plane → ICE plane
    /// bridge (the connector's production construction: the SAME
    /// [`RelayPlaneLink`] the ICE orchestrator reads). Host/test drivers that
    /// want to observe the producer side build their own bridge and pass it
    /// here; the two-argument constructors mint a private one instead.
    pub fn new_shared(
        wg: std::sync::Arc<dyn WgPeerApplier>,
        ads: Arc<Mutex<HashMap<String, String>>>,
        relay_plane: Arc<RelayPlaneLink>,
    ) -> std::sync::Arc<Self> {
        std::sync::Arc::new(RelayCarrier {
            client: Mutex::new(None),
            wg,
            peers: Mutex::new(Vec::new()),
            attached: Mutex::new(HashMap::new()),
            lane_requests: Mutex::new(std::collections::HashSet::new()),
            lifecycle: Mutex::new(false),
            pending_opens: Mutex::new(HashMap::new()),
            next_open_gen: std::sync::atomic::AtomicU64::new(0),
            stats: Mutex::new(RelayCarrierStats::default()),
            task: Mutex::new(None),
            ads,
            foreign_ctx: Mutex::new(None),
            foreign: Mutex::new(HashMap::new()),
            next_foreign_gen: std::sync::atomic::AtomicU64::new(0),
            foreign_timing: Mutex::new((FOREIGN_RELAY_GRACE, FOREIGN_RELAY_SWEEP)),
            last_foreign_sweep: Mutex::new(None),
            relay_plane,
        })
    }

    /// Override the foreign idle policy (grace, sweep interval). Test seam
    /// only — production keeps the official manager.go values.
    pub fn set_foreign_idle_params(&self, grace: Duration, sweep_every: Duration) {
        *self.foreign_timing.lock().unwrap_or_else(PoisonError::into_inner) = (grace, sweep_every);
    }

    fn bump(&self, f: impl FnOnce(&mut RelayCarrierStats)) {
        f(&mut self.stats.lock().unwrap_or_else(PoisonError::into_inner));
    }

    /// Snapshot of the orchestration counters.
    pub fn stats(&self) -> RelayCarrierStats {
        *self.stats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Currently attached lane count (observability).
    pub fn lane_count(&self) -> usize {
        self.attached.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// 006 resource snapshot: attached lane count under a NON-BLOCKING probe
    /// of the `attached` leaf. `None` = the leaf is busy → unknown. ONE leaf
    /// is taken here and no other carrier lock is held, matching the field
    /// docs' lock order (the caller must not hold a carrier lock either).
    pub fn lane_count_try(&self) -> Option<usize> {
        Some(try_lock_poison(&self.attached)?.len())
    }

    /// 006 resource snapshot: in-flight lane-open tasks under a NON-BLOCKING
    /// probe of the `pending_opens` leaf. `None` = busy → unknown.
    pub fn pending_open_count_try(&self) -> Option<usize> {
        Some(try_lock_poison(&self.pending_opens)?.len())
    }

    /// 006 resource snapshot: live foreign relay client count under a
    /// NON-BLOCKING probe of the `foreign` leaf. `None` = busy → unknown.
    pub fn foreign_count_try(&self) -> Option<usize> {
        Some(try_lock_poison(&self.foreign)?.len())
    }

    /// THE ACTUAL per-peer relay lane map for the status document: one
    /// [`PeerRelayStatus`] per lane in [`RelayCarrier::attached`] — the peer
    /// key → relay URL pairs the WG seam really received, in a deterministic
    /// (public-key sorted) order. This is the ONLY honest per-peer relay
    /// source: the remote's ADVERTISED URL ([`RelayCarrier::ads`]) and the
    /// configured/home URL set say nothing about whether a path exists, and
    /// a peer with no lane here has no entry. Takes exactly one leaf lock
    /// (`attached`), holds it for the duration of the copy and takes no
    /// other lock — callers must not hold a carrier lock (see the field
    /// docs' lock order).
    pub fn peer_relays(&self) -> Vec<PeerRelayStatus> {
        let attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out: Vec<PeerRelayStatus> = attached
            .iter()
            .map(|(key, (_, via))| PeerRelayStatus {
                pub_key_b64: key.clone(),
                relay_url: via.clone(),
            })
            .collect();
        // Deterministic document order (the attached table is a HashMap).
        out.sort_by(|a, b| a.pub_key_b64.cmp(&b.pub_key_b64));
        out
    }

    /// Whether `client` is the client this orchestrator currently serves.
    fn has_client(&self, client: &crate::relay_client::RelayClient) -> bool {
        self.client
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|c| c.same_client(client))
            .unwrap_or(false)
    }

    /// Whether `client` is a client a lane may ride: the armed HOME client
    /// or a LIVE foreign relay client (official manager.go keys per-peer
    /// connections by relay instance). A lane open that resolves after its
    /// foreign client was closed ([`RelayCarrier::close_foreign`] — idle
    /// sweep / server disconnect / teardown) must NOT commit: the client is
    /// gone from the table and the lane would be an orphan no sweep could
    /// find. Lock order: caller holds `lifecycle`, this takes one leaf.
    fn client_is_live(&self, client: &crate::relay_client::RelayClient) -> bool {
        self.has_client(client)
            || self
                .foreign
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .values()
                .any(|e| e.client.same_client(client))
    }

    /// (Re)arm with a relay client: detaches all lanes (presence does not
    /// survive a relay reconnect), aborts any pump AND any pending lane open
    /// of a PREVIOUS client, and forgets every outstanding lane request — a
    /// re-armed client opens a conn only from a NEWLY received OFFER/ANSWER
    /// (upstream worker_relay.go:44-90 has no other trigger). Runs under the
    /// lifecycle lock: mutually exclusive with the lane-open commit — an old
    /// client's open that already passed its await either commits BEFORE
    /// this (and is detached right here) or sees the swapped client in its
    /// commit check and drops.
    pub fn attach_client(&self, client: crate::relay_client::RelayClient) {
        // Published from the NEW client's own state: a fresh client is usually
        // still dialing, and the classification must not read the previous
        // client's liveness. Upstream `relayManager.Ready()` follows the
        // manager's current client the same way.
        let transport_up = client.state() == crate::relay_client::RelayState::Ready;
        let mut lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        *lifecycle = true;
        self.detach_all_locked(&lifecycle);
        if let Some(h) = self.task.lock().unwrap_or_else(PoisonError::into_inner).take() {
            h.abort();
        }
        self.abort_pending_lanes();
        self.lane_requests.lock().unwrap_or_else(PoisonError::into_inner).clear();
        *self.client.lock().unwrap_or_else(PoisonError::into_inner) = Some(client);
        drop(lifecycle);
        self.relay_plane.set_transport_up(transport_up);
        // The local relay service exists again (`HasRelayAddress()`,
        // worker_relay.go:100-102) — independent of whether this client has
        // reached Ready yet.
        self.relay_plane.set_relay_available(true);
        hilog::emit("connector: relay carrier armed with the relay client");
    }

    /// Record the REMOTE's relay support for `key` — the bookkeeping half of
    /// the upstream `WorkerRelay.OnNewOffer` entry point (`worker_relay.go:
    /// 47-53`): `relaySupportedOnRemotePeer.Store(isRelaySupported(answer))`,
    /// whose REMOTE factor is the answer's non-empty `RelaySrvAddress`. Called
    /// for EVERY received OFFER/ANSWER, so a frame without a relay address
    /// CLEARS it — sticky across a lane disconnect, never across a new
    /// advertisement.
    ///
    /// This feeds the ICE guard's `peerUsesRelay` input (`conn.go:849`,
    /// `evalConnStatus:1052`) as the remote half of upstream's
    /// `IsRelayConnectionSupportedWithPeer()`; the local half
    /// (`RelayIsSupportedLocally()` = `HasRelayAddress()`) is published
    /// separately and re-evaluated live
    /// ([`RelayPlaneLink::set_relay_available`]) — upstream composes the two
    /// the same way, so a relay revoked by management flips the fact without
    /// waiting for the next OFFER.
    ///
    /// It matters exactly when the lane is GONE: with a lane attached the WG
    /// seam's `carrier_attached` already says "relay is usable for this peer",
    /// and only this sticky fact still tells a peer that uses relay apart from
    /// one that does not — which is what separates upstream's
    /// `PartiallyConnected` (shared transport down / budget) from the
    /// aggressive `Disconnected` re-offer.
    ///
    /// A key outside the lane universe is DROPPED: upstream's `WorkerRelay`
    /// belongs to the peer's `Conn`, which exists only for a map peer.
    pub fn note_remote_relay_support(&self, key: &str, advertised: bool) {
        let known = self
            .peers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(k, _)| k == key);
        if !known {
            return;
        }
        self.relay_plane.set_remote_relay_support(key, advertised);
    }

    /// A fresh OFFER/ANSWER for `key` was received on the signal link — the
    /// upstream `WorkerRelay.OnNewOffer` trigger (worker_relay.go:44-90;
    /// wired at conn.go:258, fired by the handshaker for a received OFFER
    /// *or* ANSWER, handshaker.go:127-151). Recording the request is ALL this
    /// does: the pump's next pass opens the lane (single-flight per peer, and
    /// a request that finds a live lane or an in-flight open is
    /// reused/coalesced like upstream's `ErrConnAlreadyExists` /
    /// `AsyncOfferListener`).
    ///
    /// A key outside the lane universe is DROPPED here: upstream's relay
    /// listener belongs to the peer's `Conn`, and a `Conn` exists only for a
    /// network-map peer (engine.go:1955-1990) — so an OFFER from a key the map
    /// does not carry can neither open a lane nor accumulate a request.
    pub fn request_lane(&self, key: &str) {
        let known = self
            .peers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(k, _)| k == key);
        if !known {
            return;
        }
        self.lane_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.to_string());
    }

    /// The connectable peer set from the last network map (lane universe).
    /// Lanes of peers that left the map are detached immediately. Public:
    /// host/test drivers of the orchestrator feed the same map-derived key
    /// set the sync path does.
    pub fn set_peers(&self, keys: &[String]) {
        // Under the lifecycle lock: the map replacement + removal handling is
        // mutually exclusive with the lane-open commit (a commit either sees
        // the peer gone and drops, or attached before this run — the stale
        // loop below then detaches it).
        let lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        let removed: Vec<String> = {
            let mut peers = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
            let removed: Vec<String> = peers
                .iter()
                .filter(|(k, _)| !keys.contains(k))
                .map(|(k, _)| k.clone())
                .collect();
            *peers = keys
                .iter()
                .map(|k| (k.clone(), crate::relay::PeerId::from_wg_pubkey_string(k)))
                .collect();
            removed
        };
        // A removed peer's pending open must never fire into a late attach:
        // abort the task (a task already past its last await is unaffected by
        // abort — its commit sees the peer gone and drops).
        for key in &removed {
            if let Some((_, h)) =
                self.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).remove(key)
            {
                h.abort();
            }
        }
        let mut attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
        let stale: Vec<String> = attached
            .keys()
            .filter(|k| !keys.contains(k))
            .cloned()
            .collect();
        for key in stale {
            attached.remove(&key);
            self.wg.detach_carrier(&key);
            self.bump(|s| s.detach_ok += 1);
            hilog::emit("connector: relay carrier lane detached (peer left the map)");
        }
        drop(attached);
        // A peer that left the map takes its per-peer relay state with it
        // (upstream: the state lives on the `Conn`, destroyed with the peer).
        // Deliberately NOT a guard-reset event: there is no per-peer guard left
        // to reset, and a stale event would reset a re-added peer's ticker.
        self.relay_plane.retain_peers(keys);
        // Advertisements of departed peers go with them (bounded memory; a
        // returning peer re-advertises on its next OFFER/ANSWER).
        self.ads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|k, _| keys.contains(k));
        // Same bound for the lane requests: a request is only meaningful for
        // a peer of the lane universe (upstream's relay listener belongs to
        // the peer's conn, which exists only for map peers).
        self.lane_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|k| keys.contains(k));
        drop(lifecycle);
    }

    /// Spawn the production pump task (idempotent) on `rt`.
    fn ensure_pump(self: &std::sync::Arc<Self>, rt: &tokio::runtime::Handle) {
        let mut task = self.task.lock().unwrap_or_else(PoisonError::into_inner);
        if task.is_some() {
            return;
        }
        *task = Some(rt.spawn(relay_carrier_pump(self.clone())));
        hilog::emit("connector: relay carrier pump started");
    }

    /// One `open_conn` + attach for `key` if no lane is attached yet.
    /// `true` = a lane is attached (maybe from an earlier pass).
    ///
    /// Which RELAY SERVER the lane rides is decided per attempt
    /// ([`RelayCarrier::lane_via`]: the controller's home relay — for a
    /// remote-controller peer its ADVERTISED URL, dialed as a foreign
    /// relay client when it differs from home, official
    /// `Manager.OpenConn(serverAddress, peerKey)`).
    ///
    /// Called ONLY for a peer with a fresh lane request — a received
    /// OFFER/ANSWER (upstream `WorkerRelay.OnNewOffer`, worker_relay.go:44-90;
    /// the pump pass in [`RelayCarrier::spawn_requested_lanes`]). Nothing here
    /// retries on a timer: a failed `open_conn` is logged once and stays
    /// failed until the NEXT received OFFER/ANSWER (`worker_relay.go:71-74`
    /// logs and returns; the peer guard's re-offer is what produces the next
    /// attempt, `guard.go:186-210` → `conn.go:686-692`).
    ///
    /// Stale-lane reconcile on the way in: a lane whose peer the server
    /// reported OFFLINE (`PeersWentOffline`) or whose advertised relay CHANGED
    /// is detached here so the fresh `open_conn` below re-subscribes on the
    /// CURRENT server (idempotent: the attached table is keyed, open_conn
    /// guards duplicate pending subscribes, and the WG seam attach is an
    /// upsert). Upstream closes the per-peer conn on the offline edge itself
    /// (`client.go:787-807` `closeConnsByPeerID`) and RE-OPENS it only when a
    /// new OFFER/ANSWER arrives (`worker_relay.go:44-90`) — the eager detach
    /// of an offline-announced lane lives in
    /// [`RelayCarrier::reconcile_presence`], this path only handles the
    /// request that arrived.
    pub async fn ensure_lane(self: &std::sync::Arc<Self>, key: &str) -> bool {
        let Some(home) = self.client.lock().unwrap_or_else(PoisonError::into_inner).clone()
        else {
            return false;
        };
        let pid = crate::relay::PeerId::from_wg_pubkey_string(key);
        // Resolve the lane's relay server (may START a foreign client —
        // official manager.go `openConnVia` get-or-create).
        let Some((client, via)) = self.lane_client(&home, key) else {
            return false;
        };
        {
            let attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((lane, lane_via)) = attached.get(key) {
                if lane_via == &via && !lane.client().is_offline(&pid) {
                    // Upstream `ErrConnAlreadyExists` (worker_relay.go:60-64):
                    // the existing relay conn is reused as-is.
                    return true;
                }
            }
        }
        // Stale lane (peer went offline on this client, or the choice moved
        // to another relay): detach so the re-open below re-subscribes on
        // the CURRENT server (idempotent: the attached table is keyed,
        // open_conn guards duplicate pending subscribes, and the WG seam
        // attach is an upsert).
        if self
            .attached
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key)
            .is_some()
        {
            self.wg.detach_carrier(key);
            self.bump(|s| s.detach_ok += 1);
            // The old conn really ended (upstream `onRelayDisconnected`,
            // `conn.go:661-667`) — the guard's reset, even though a fresh open
            // follows right below: upstream opens the new conn only after the
            // old one's teardown reached the guard.
            self.relay_plane.relay_lane_disconnected(key);
            hilog::emit(&format!(
                "connector: relay carrier lane detached (offline or relay changed)|peer={}|relay={}",
                pid, via
            ));
        }
        // The per-peer relay selection line (task requirement): which relay
        // URL this peer's lane uses, and whether it is our home relay.
        let is_home = client.same_client(&home);
        hilog::emit(&format!(
            "connector: relay lane opening|peer={}|relay={}|home={}",
            pid, via, is_home
        ));
        match client.open_conn(&pid).await {
            Ok(()) => self.commit_lane_open(key, pid, client, via),
            Err(e) => {
                self.bump(|s| {
                    s.lanes_open_failed += 1;
                    s.last_open_error = Some(relay_error_class_token(e.class()));
                });
                // Logged ONCE (worker_relay.go:71-74); no backoff entry, no
                // pump retry — the next received OFFER/ANSWER is the retry.
                hilog::emit(&format!(
                    "connector: relay lane open failed|peer={} relay={} class={}",
                    pid,
                    via,
                    relay_error_class_token(e.class())
                ));
                false
            }
        }
    }

    /// The relay URL a lane to `key` must ride, as a canonical string
    /// (decision only — NEVER starts a foreign client; safe under the
    /// lifecycle guard). `None` = no home client armed.
    fn lane_via(&self, home: &crate::relay_client::RelayClient, key: &str) -> Option<String> {
        let advertised = self
            .ads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned();
        let ctx = self.foreign_ctx.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(ctx) = ctx.as_ref() else {
            return home.stats().current_url;
        };
        let current = home.stats().current_url;
        match choose_relay_url(
            advertised.as_deref(),
            remote_is_controller(&ctx.attach.wg_pubkey_b64, key),
            current.as_deref(),
            &ctx.urls,
        ) {
            RelayChoice::Home => current,
            RelayChoice::Foreign(url) => Some(url.config_string()),
        }
    }

    /// Resolve the lane's relay server to a LIVE client (home or foreign —
    /// foreign is created here when missing, official manager.go
    /// `openConnVia`: publish-then-dial, re-use per URL). `None` = carrier
    /// unarmed or the foreign client could not be started.
    fn lane_client(
        self: &std::sync::Arc<Self>,
        home: &crate::relay_client::RelayClient,
        key: &str,
    ) -> Option<(crate::relay_client::RelayClient, String)> {
        let via = self.lane_via(home, key)?;
        // The decision landed on our OWN live relay session (a Home choice,
        // or an advertisement canonically equal to the connected URL): ride
        // the home client — never dial a SECOND client to our own relay
        // server (official manager.go reuses the connected instance,
        // manager.go:430-436).
        if home
            .stats()
            .current_url
            .as_deref()
            .is_some_and(|current| same_relay_url(&via, current))
        {
            return Some((home.clone(), via));
        }
        // No direct table peek here: [`RelayCarrier::foreign_client`] is the
        // ONE get-or-create path and the only one that can tell a live entry
        // from a terminal-`Dead` one (#8605) — a dead client handed to this
        // lane would make `open_conn` fail until the async `foreign_ended`
        // notice lands.
        let Ok(parsed) = crate::relay_client::RelayUrl::parse(&via) else {
            // Unparsable (no live home session either) — nothing to dial;
            // ride the home client, fail-closed at its `open_conn`.
            return Some((home.clone(), via));
        };
        match self.foreign_client(&parsed) {
            Some(client) => Some((client, via)),
            None => Some((home.clone(), via)),
        }
    }

    /// Build + start ONE relay client for an explicit URL list from the
    /// injected seams — the foreign twin of `ConnectorShared::relay_start`:
    /// the SAME management token store, the SAME peerID (our WG public key)
    /// and the SAME injected clock / dialer / TLS connector, so a foreign
    /// client is indistinguishable from home on the wire (official
    /// manager.go `openConnVia` reuses one config per relay instance).
    /// Requires a running tokio runtime (called from the lane-open path).
    fn start_relay_client(
        attach: &RelayAttach,
        urls: &[String],
        credential: crate::relay_client::RelayCredential,
    ) -> Result<crate::relay_client::RelayClient, crate::relay_client::RelayClientError> {
        let mut cfg = crate::relay_client::RelayClientConfig::new_with_credential(
            urls,
            &attach.wg_pubkey_b64,
            credential,
        )?
        .with_clock(attach.materials.clock.clone())
        .with_dialer(attach.materials.dialer.clone());
        if let Some(tls) = attach.materials.tls.as_ref() {
            cfg = cfg.with_tls(tls.clone());
        }
        crate::relay_client::RelayClient::start(cfg)
    }

    /// Get-or-create the foreign relay client for `url` (keyed by the
    /// CANONICAL URL string — re-use per relay server, official
    /// `relayClients` map). The client uses the SAME management token and
    /// injected seams as home (one token store) and gets its own inbound pump
    /// feeding [`RelayCarrier::ingest`].
    ///
    /// Check → dial → insert run in ONE critical section under the documented
    /// order (`lifecycle` first, then the `foreign` leaf): two peers whose
    /// advertisements resolve to the same relay URL must never both dial it —
    /// the loser's client would be untracked and no sweep could close it (an
    /// orphan outbound relay connection, N13 plan §4). The `lifecycle` read is
    /// what makes a DISARMED carrier refuse to create one at all:
    /// [`RelayCarrier::shutdown`] drains the table while holding that guard,
    /// so no client (and no pump task) can be born past teardown. Nothing here
    /// awaits (`RelayClient::start` spawns the worker and returns;
    /// `tokio::spawn` neither awaits nor polls), so the guards may be held.
    ///
    /// #8605: a table HIT is reusable only while its client is ALIVE. The
    /// entry of an instance that reached the terminal `RelayState::Dead` is
    /// evicted HERE through the one close path (the async `foreign_ended`
    /// notice may not have run yet), so a lane never opens on a stopped
    /// client; the replacement carries a new
    /// [`RelayCarrier::next_foreign_gen`] identity, which is what keeps the
    /// old pump's late exit from evicting it.
    fn foreign_client(
        self: &std::sync::Arc<Self>,
        url: &crate::relay_client::RelayUrl,
    ) -> Option<crate::relay_client::RelayClient> {
        let canonical = url.config_string();
        loop {
            let lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
            if !*lifecycle {
                hilog::emit(&format!(
                    "connector: foreign relay refused (carrier disarmed)|url={}",
                    canonical
                ));
                return None;
            }
            let mut foreign = self.foreign.lock().unwrap_or_else(PoisonError::into_inner);
            let dead = match foreign.get(&canonical) {
                // live instance: re-used as-is (official `relayClients` map)
                Some(entry)
                    if entry.client.state() != crate::relay_client::RelayState::Dead =>
                {
                    return Some(entry.client.clone());
                }
                // terminal instance still in the table: evict it, then dial
                Some(entry) => Some(entry.id),
                None => None,
            };
            if let Some(id) = dead {
                // `close_foreign` takes `lifecycle` itself — release both
                // guards first, then re-run the check/dial/insert pass.
                drop(foreign);
                drop(lifecycle);
                self.close_foreign(&canonical, Some(id), "dead-entry");
                continue;
            }
            let ctx = self.foreign_ctx.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let Some(ctx) = ctx else {
                hilog::emit(&format!(
                    "connector: foreign relay unavailable (no spawn context) — lane rides home|url={}",
                    canonical
                ));
                return None;
            };
            let client = Self::start_relay_client(
                &ctx.attach,
                &[canonical.clone()],
                ctx.credential.clone(),
            )
            .inspect_err(|e| {
                hilog::emit(&format!(
                    "connector: foreign relay start failed ({e:?}) — lane rides home|url={}",
                    canonical
                ));
            })
            .ok()?;
            let id = self.next_foreign_gen.fetch_add(1, Ordering::Relaxed);
            let pump = tokio::spawn(foreign_relay_pump(
                self.clone(),
                canonical.clone(),
                client.clone(),
                id,
            ));
            foreign.insert(
                canonical.clone(),
                ForeignRelayEntry {
                    client: client.clone(),
                    pump,
                    created: std::time::Instant::now(),
                    id,
                },
            );
            drop(foreign);
            drop(lifecycle);
            self.bump(|s| s.foreign_opened += 1);
            hilog::emit(&format!(
                "connector: foreign relay client started|url={}",
                canonical
            ));
            return Some(client);
        }
    }

    /// Idle sweep (official manager.go `cleanUpUnusedRelays`, driven from
    /// the pump tick): a foreign client older than the grace window with
    /// NO attached lane riding it is stopped and dropped — no orphan
    /// outbound relay connection (N13 plan §4).
    fn sweep_foreign_if_due(&self) {
        let now = std::time::Instant::now();
        let (grace, sweep_every) = *self.foreign_timing.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let mut last = self.last_foreign_sweep.lock().unwrap_or_else(PoisonError::into_inner);
            if last.is_some_and(|t| now.duration_since(t) < sweep_every) {
                return;
            }
            *last = Some(now);
        }
        let entries: Vec<(String, crate::relay_client::RelayClient)> = self
            .foreign
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(url, e)| (url.clone(), e.client.clone()))
            .collect();
        for (url, client) in entries {
            if now.duration_since(self.foreign_created(&url).unwrap_or(now)) < grace {
                continue;
            }
            let used = self
                .attached
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .values()
                .any(|(lane, _)| lane.client().same_client(&client));
            if !used {
                self.close_foreign(&url, None, "unused");
            }
        }
    }

    /// `created` anchor of a tracked foreign client (sweep grace input).
    fn foreign_created(&self, url: &str) -> Option<std::time::Instant> {
        self.foreign
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url)
            .map(|e| e.created)
    }

    /// Close + drop one foreign client: its lanes detach first (fail-closed
    /// — the bearer must not look like a path), then the client stops
    /// (graceful relay Close frame) and its pump task is reaped. Under the
    /// lifecycle lock (invalidating transition for late lane commits).
    ///
    /// `expect` is the instance identity allowed to close this entry
    /// ([`ForeignRelayEntry::id`]); `None` = whoever is at `url` (the sweep's
    /// "this URL is unused" verdict). A late exit notice from a SUPERSEDED
    /// pump carries the OLD identity and finds a newer generation at `url` —
    /// it must close NOTHING (#8605).
    fn close_foreign(&self, url: &str, expect: Option<u64>, why: &str) {
        let lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        let mut foreign = self.foreign.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(expect) = expect {
            if foreign.get(url).map(|entry| entry.id) != Some(expect) {
                return;
            }
        }
        let Some(entry) = foreign.remove(url) else {
            return;
        };
        drop(foreign);
        let stale: Vec<String> = self
            .attached
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, (lane, _))| lane.client().same_client(&entry.client))
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            self.attached.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
            self.wg.detach_carrier(&key);
            self.bump(|s| s.detach_ok += 1);
            // Closing a foreign client ends every conn riding it (upstream
            // `onServerDisconnected` → `evictForeignRelay` + each per-peer
            // conn's `onRelayDisconnected`, `conn.go:661-667`).
            self.relay_plane.relay_lane_disconnected(&key);
        }
        drop(lifecycle);
        self.retire_foreign(url, entry, why);
    }

    /// The stop half of [`RelayCarrier::close_foreign`]: graceful Close +
    /// pump reap + accounting, with NO carrier lock held (the entry is
    /// already out of the table and its lanes are already detached, so this
    /// section cannot race a lane commit). Never call it while holding
    /// `lifecycle` — [`RelayCarrier::shutdown`] drains the table under that
    /// guard and retires the drained entries HERE, after dropping it.
    fn retire_foreign(&self, url: &str, entry: ForeignRelayEntry, why: &str) {
        entry.client.stop();
        entry.pump.abort();
        self.bump(|s| s.foreign_closed += 1);
        hilog::emit(&format!(
            "connector: foreign relay client closed ({why})|url={}",
            url
        ));
    }

    /// The foreign client's own pump ended (`recv()` drained to `None` ⇒
    /// its worker exited: stopped or terminal `Dead`) — official
    /// `onServerDisconnected` → `evictForeignRelay`: drop the entry and its
    /// lanes so the next pass re-dials fresh instead of reusing a dead
    /// client.
    ///
    /// `id` is the identity of the instance whose pump exited: a LATE notice
    /// from an entry that [`RelayCarrier::foreign_client`] already evicted
    /// finds a newer generation at `url` and is ignored (#8605) — otherwise
    /// the replacement dialed by the very next lane open would be torn down
    /// and the lane would fail for another round trip.
    fn foreign_ended(&self, url: &str, id: u64) {
        self.close_foreign(url, Some(id), "server-disconnected");
    }

    /// Stop EVERY foreign client (management revoked relay) — no orphan
    /// outbound relay connection survives. Called from the sync path's
    /// relay-removed branch, NOT from [`RelayCarrier::shutdown`] (which drains
    /// the table under its own disarm guard; see the note there).
    pub fn stop_foreign_all(&self, why: &str) {
        let urls: Vec<String> =
            self.foreign.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
        for url in urls {
            self.close_foreign(&url, None, why);
        }
    }

    /// Live foreign relay client count (observability / reuse assertions).
    pub fn foreign_count(&self) -> usize {
        self.foreign.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Withdraw the foreign spawn context (blocker D): after a refused
    /// credential the live foreign clients were closed
    /// ([`RelayCarrier::stop_foreign_all`]); dropping the context ALSO stops
    /// the NEXT lane open from resurrecting the stale credential. A later
    /// valid Sync re-arms it through [`RelayCarrier::set_foreign_ctx`].
    pub fn clear_foreign_ctx(&self) {
        *self.foreign_ctx.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Canonical URLs of the live foreign relay clients (observability).
    pub fn foreign_urls(&self) -> Vec<String> {
        self.foreign
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    /// Arm/refresh the foreign-relay spawn context (called from the sync
    /// path on every relay advertisement): the same token the home client
    /// authenticates with, plus the home configured URL set. A token
    /// rotation propagates to every LIVE foreign client too (official
    /// shares one token store, manager.go `tokenStore`).
    pub fn set_foreign_ctx(
        &self,
        attach: RelayAttach,
        urls: Vec<crate::relay_client::RelayUrl>,
        credential: crate::relay_client::RelayCredential,
    ) {
        *self.foreign_ctx.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(ForeignRelayCtx { attach, urls, credential: credential.clone() });
        for entry in self.foreign.lock().unwrap_or_else(PoisonError::into_inner).values() {
            entry.client.update_credential(credential.clone());
        }
    }

    /// Atomic lane-open commit (T0-0018 follow-up). The open ran as a
    /// detached task, so between its resolution and the attach the carrier may
    /// have been disarmed (shutdown), swapped to another client
    /// ([`RelayCarrier::attach_client`]) or the peer removed from the map
    /// ([`RelayCarrier::set_peers`]). The validity re-check AND the WG attach
    /// + attached-table insert happen inside ONE lifecycle critical section,
    /// mutually exclusive with those transitions: a late open either (a) sees
    /// invalid state and drops, or (b) commits BEFORE the invalidator — whose
    /// detach, under the same lock, then removes the lane. Either way a
    /// removed/stopped/swapped carrier is never resurrected by a late open.
    /// The lane's OWN relay client reaching the terminal `Dead`
    /// (`client.stop()` — management revoking the relay / teardown) is the
    /// same kind of invalidation: the pump's terminal exit
    /// ([`RelayCarrier::finish_transport_unavailable`]) detaches every lane
    /// and returns, so a commit AFTER it would leave an orphan lane no sweep
    /// or watchdog could find (`carrier_attached` stuck true). Only `Dead`
    /// is rejected — `Disconnected`/`Dialing`/`Handshaking`/
    /// `Authenticating`/`Reconnecting` are transient, and a lane opened
    /// during a transient outage is legitimate.
    /// `via` (the canonical relay URL the lane rides) is stored WITH the
    /// lane: the attached table is the stale-lane reconcile input (a lane
    /// on the wrong server is detached and re-opened) and the foreign
    /// sweep's liveness input. Lock order: lifecycle → one leaf at a time;
    /// no await under any lock.
    fn commit_lane_open(
        &self,
        key: &str,
        pid: crate::relay::PeerId,
        client: crate::relay_client::RelayClient,
        via: String,
    ) -> bool {
        let lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        let still_wanted =
            *lifecycle
                && self.client_is_live(&client)
                // TERMINAL: the pump that owned this client may already have
                // run `detach_all()` and returned — a lane committed now
                // would never be swept.
                && client.state() != crate::relay_client::RelayState::Dead
                && self
                    .peers
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .any(|(k, _)| k == key);
        if !still_wanted {
            drop(lifecycle);
            hilog::emit(&format!(
                "connector: relay lane open resolved late, dropped|peer={}",
                pid
            ));
            return false;
        }
        let lane =
            std::sync::Arc::new(crate::relay_client::RelayWgCarrier::new(client, pid));
        match self.wg.attach_carrier(key, lane.clone()) {
            Ok(()) => {
                self.attached
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(key.to_string(), (lane, via));
                self.bump(|s| {
                    s.lanes_open_ok += 1;
                    s.attach_ok += 1;
                });
                drop(lifecycle);
                hilog::emit("connector: relay carrier lane attached (peers-online)");
                // R1: the lane attach is one half of the official
                // `statusRelay == Connected` fact; wake the ICE pump once so
                // `note_ice_edges` can publish `transport=relay-only` (status
                // edge + log) on its next pass instead of waiting for an
                // unrelated deadline. No event is queued and no classifier
                // input is mutated here.
                self.relay_plane.relay_lane_attached();
                true
            }
            Err(e) => {
                self.bump(|s| s.attach_err += 1);
                drop(lifecycle);
                hilog::emit(&format!(
                    "connector: relay carrier attach failed (seam: {e})"
                ));
                false
            }
        }
    }

    /// Detach every attached lane whose peer the relay server declared
    /// OFFLINE on that lane's OWN client — upstream `closeConnsByPeerID`
    /// (client.go:787-807, the offline callback of `PeersStateSubscription`,
    /// peer_subscription.go:61-76), i.e. the per-peer relay conn is freed the
    /// moment `PeersWentOffline` arrives, not when a new offer shows up. The
    /// WG seam must follow: a lane the relay no longer has would keep
    /// accepting egress that can never arrive. The lane is RE-OPENED only by
    /// the next received OFFER/ANSWER ([`RelayCarrier::ensure_lane`]), again
    /// as upstream does (the relay `Conn` is gone; only `OnNewOffer` opens a
    /// new one, worker_relay.go:44-90).
    ///
    /// The offline check runs on the lane's OWN client: foreign lanes report
    /// presence on the foreign relay client, so asking the home client would
    /// either freeze a lane the foreign relay already declared offline or
    /// detach one it still serves. Takes one leaf at a time (never nested).
    fn reconcile_presence(&self) {
        let attached: Vec<(String, crate::relay_client::RelayClient)> = self
            .attached
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(k, (lane, _))| (k.clone(), lane.client().clone()))
            .collect();
        for (key, lane_client) in attached {
            let pid = crate::relay::PeerId::from_wg_pubkey_string(&key);
            if !lane_client.is_offline(&pid) {
                continue;
            }
            // Re-check under the attached lock before detaching: the peer may
            // have been reported online again (or the lane moved) in between,
            // and the via in the log needs the entry's own value.
            let via = {
                let mut attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
                match attached.get(&key) {
                    Some((lane, via)) if lane.client().is_offline(&pid) => {
                        let via = via.clone();
                        attached.remove(&key);
                        Some(via)
                    }
                    _ => None,
                }
            };
            if let Some(via) = via {
                self.wg.detach_carrier(&key);
                self.bump(|s| s.detach_ok += 1);
                // Upstream frees the per-peer relay conn on the offline edge
                // itself (client.go:787-807) → `onRelayDisconnected` →
                // `guard.SetRelayedConnDisconnected` (`conn.go:661-667`).
                self.relay_plane.relay_lane_disconnected(&key);
                hilog::emit(&format!(
                    "connector: relay carrier lane detached (offline or relay changed)|peer={}|relay={}",
                    pid, via
                ));
            }
        }
    }

    /// Forget every outstanding lane request. Called when the relay is NOT
    /// Ready: upstream cannot open a conn without a live relay instance —
    /// `RelayInstanceAddress` errors and `OnNewOffer` logs and RETURNS
    /// (worker_relay.go:53-57); the offer is NOT remembered for the next
    /// Ready window. A request that outlived the outage would otherwise open
    /// a conn no live OFFER/ANSWER asked for.
    fn drop_lane_requests(&self) {
        self.lane_requests.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// Fan the peers with an outstanding lane REQUEST out into managed
    /// per-peer open tasks (the pump's per-pass pass; 0018 fix). The request
    /// set is written only by a received OFFER/ANSWER
    /// ([`route_signal_message`] → [`RelayCarrier::request_lane`], upstream
    /// `WorkerRelay.OnNewOffer`, worker_relay.go:44-90) — the network map
    /// alone NEVER opens a lane. NEVER awaits an open: the pre-fix version
    /// awaited every peer's `open_conn` sequentially here, so one peer that
    /// never came online parked the whole pump for the 30s §4.1 budget per
    /// pass — inbound frames of already-connected lanes starved behind it
    /// (0018: transport bytes flowing, wg.rx_packets 0, session never up).
    ///
    /// Registration is ATOMIC and lifecycle-gated (T0 residual): the whole
    /// await-free pass runs under the lifecycle guard (an unarmed carrier
    /// registers nothing — a pump pass that survives a concurrent teardown
    /// cannot register post-shutdown orphans), and per peer the vacant check →
    /// `tokio::spawn` → insert happen under ONE `pending_opens` critical
    /// section — two transient pumps can never check-miss each other into
    /// overwriting a registered handle. `spawn` neither awaits nor polls the
    /// child, so holding the std mutex across it is safe (a child that races
    /// ahead parks on the same lock until the insert is done).
    /// Discipline per peer, mirroring upstream: a request that finds a live
    /// lane on the CURRENT choice is consumed and reused (upstream
    /// `ErrConnAlreadyExists`, worker_relay.go:60-64); a request that finds an
    /// open already in flight is LEFT in the set and retried by a later pass
    /// once that open finishes (upstream `AsyncOfferListener` keeps the latest
    /// offer while the callback runs, handshaker_listener.go:29-53) — so opens
    /// are neither duplicated nor re-spammed per tick. Lock order: lifecycle
    /// first, then one leaf at a time, never nested leaves.
    fn spawn_requested_lanes(self: &std::sync::Arc<Self>) {
        let lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        if !*lifecycle {
            return;
        }
        let Some(client) = self.client.lock().unwrap_or_else(PoisonError::into_inner).clone()
        else {
            return;
        };
        let keys: Vec<String> = self
            .lane_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect();
        for key in keys {
            let pid = crate::relay::PeerId::from_wg_pubkey_string(&key);
            // A live lane consumes the request only while it is BOTH healthy on
            // ITS OWN relay client — a foreign lane reports presence on the
            // foreign client, so asking the home client would freeze a lane the
            // foreign relay already declared offline — AND still on the relay
            // server the CURRENT choice resolves to: a changed advertisement
            // (or a home/foreign flip) must move the lane, and `ensure_lane`
            // is what detaches and re-opens it. `lane_via` is decision-only
            // (it never dials), so this stays inside the lifecycle guard's
            // await-free discipline.
            let live_lane = self
                .attached
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&key)
                .map(|(lane, via)| (lane.client().clone(), via.clone()));
            if let Some((lane_client, lane_via)) = live_lane {
                if !lane_client.is_offline(&pid)
                    && self.lane_via(&client, &key).as_deref() == Some(lane_via.as_str())
                {
                    // Upstream reuse: consume the offer, keep the conn.
                    self.lane_requests
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&key);
                    continue;
                }
            }
            // Single short critical section: vacant check → spawn → insert
            // (generational entry — see `finish_open`; an aborted-but-never-
            // yielded old task finishing late removes only its OWN (key, gen)
            // entry, never a newer task's). An in-flight open LEAVES the
            // request in place (coalesced, see the doc above).
            let mut pending =
                self.pending_opens.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.contains_key(&key) {
                continue;
            }
            self.lane_requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key);
            // Bounded metadata (0018 diagnostics): distinguishes "pump never
            // ran" from "open never resolved". Rate-limited by the per-peer
            // single-flight guard; the peer id is the public `sha-` form — no
            // payload, no key material.
            hilog::emit(&format!("connector: relay lane open waiting|peer={}", pid));
            let gen = self.next_open_gen.fetch_add(1, Ordering::Relaxed);
            let this = self.clone();
            let task_key = key.clone();
            let handle = tokio::spawn(async move {
                let _ = this.ensure_lane(&task_key).await;
                this.finish_open(&task_key, gen);
            });
            pending.insert(key, (gen, handle));
        }
    }

    /// Unregister one pending open — but ONLY if `gen` still owns `key`.
    /// (T0-0018 follow-up: bare-key removal had an ABA — a drained-then-
    /// re-registered key made the old task's tail delete the NEW task's
    /// entry, leaving it unmanaged by abort/shutdown and breaking
    /// single-flight.)
    fn finish_open(&self, key: &str, gen: u64) {
        let mut pending = self.pending_opens.lock().unwrap_or_else(PoisonError::into_inner);
        if pending.get(key).is_some_and(|(g, _)| *g == gen) {
            pending.remove(key);
        }
    }

    /// Abort every pending lane open (client swap / pump exit / teardown).
    /// Aborting removes the entry AND the task, so nothing can attach later;
    /// a task already past its last await is unaffected by `abort` — its
    /// commit re-validates under the lifecycle lock and drops.
    fn abort_pending_lanes(&self) {
        let handles: Vec<_> =
            self.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).drain().collect();
        if handles.is_empty() {
            return;
        }
        for (_, (_, h)) in handles {
            h.abort();
        }
        hilog::emit("connector: relay pending lane opens aborted");
    }

    /// Reap open tasks that finished WITHOUT self-removing (a panic between
    /// `ensure_lane` and the map cleanup would otherwise block that peer's
    /// lane forever). Cheap (no join, just a finished flag) — run per tick.
    fn reap_finished_lanes(&self) {
        self.pending_opens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, (_, h)| !h.is_finished());
    }

    /// Detach every lane (relay revoked / down / teardown). The device then
    /// routes only via a nominated ICE path — or nothing (fail-closed).
    /// Takes the lifecycle lock itself (pump-path entry).
    fn detach_all(&self) {
        let lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        self.detach_all_locked(&lifecycle);
    }

    /// [`RelayCarrier::detach_all`] for callers already holding the lifecycle
    /// lock (attach_client / shutdown): the `_lifecycle` guard documents and
    /// enforces that the section is mutually exclusive with the lane-open
    /// commit.
    ///
    /// THE all-lanes detach choke point — relay down (the pump's fail-closed
    /// arm), relay-URL swap / client re-arm ([`RelayCarrier::attach_client`]),
    /// management revoking the relay and teardown all pass through here. Every
    /// lane really removed is reported to the ICE plane as a per-peer relay
    /// disconnect (upstream: each peer's relay conn ends → `onRelayDisconnected`
    /// → `guard.SetRelayedConnDisconnected()`, `conn.go:661-667`): a lane that
    /// vanishes without the guard's reset would leave a peer parked on the
    /// hourly budget (or, if ICE is up, keep offering on the timeout backoff)
    /// while the relay side already changed. The producer call is made AFTER
    /// the `attached` leaf is released and before the lifecycle guard is
    /// dropped — `lifecycle` → bridge leaf, the documented order.
    fn detach_all_locked(&self, _lifecycle: &MutexGuard<'_, bool>) {
        let keys: Vec<String> = {
            let mut attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
            if attached.is_empty() {
                return;
            }
            attached.drain().map(|(key, _)| key).collect()
        };
        for key in &keys {
            self.wg.detach_carrier(key);
            self.bump(|s| s.detach_ok += 1);
        }
        // 上游 `conn.go:663-667`（每个 per-peer conn 的 relay 断连）。
        self.relay_plane.relay_lanes_disconnected(&keys);
        hilog::emit("connector: relay carrier lanes detached");
    }

    /// Pump ONE inbound relay frame of the HOME relay client into the WG
    /// device. `false` = the relay client is gone/stopped (the pump exits on
    /// that).
    pub async fn pump_once(&self) -> bool {
        let Some(client) = self.client.lock().unwrap_or_else(PoisonError::into_inner).clone()
        else {
            return false;
        };
        self.pump_once_via(&client).await
    }

    /// [`RelayCarrier::pump_once`] for an EXPLICIT client (home or a foreign
    /// relay client — each foreign client has its own inbound pump feeding
    /// the same [`RelayCarrier::ingest`] reverse map). `false` = that
    /// client's inbound channel drained (worker stopped / terminal `Dead`).
    pub async fn pump_once_via(&self, client: &crate::relay_client::RelayClient) -> bool {
        let Some((sender, payload)) = client.recv().await else {
            return false;
        };
        self.ingest(&sender, &payload);
        true
    }

    /// Reverse-map the sender peer id to the registered WG public key and
    /// feed the device's carrier ingress. Unknown senders: dropped+counted.
    pub fn ingest(&self, sender: &crate::relay::PeerId, payload: &[u8]) {
        let key = {
            let peers = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
            peers
                .iter()
                .find(|(_, pid)| pid == sender)
                .map(|(k, _)| k.clone())
        };
        match key {
            Some(key) => {
                // One-shot metadata (0018 diagnostics): proves the pump IS
                // running and the sender mapping MATCHED — the counterpoint
                // to the lane-open markers when a device log is read offline.
                // Fires once per carrier, never per frame.
                if self.stats.lock().unwrap_or_else(PoisonError::into_inner).frames_in == 0 {
                    hilog::emit(&format!(
                        "connector: relay first inbound frame matched|peer={}",
                        sender
                    ));
                }
                let replies = self
                    .wg
                    .handle_carrier_inbound(payload, &key, crate::sys::mono_ms());
                self.bump(|s| {
                    s.frames_in += 1;
                    s.frames_in_replies += replies as u64;
                });
            }
            None => {
                // One-shot metadata (0018 diagnostics): distinguishes "frame
                // arrived from an unregistered sender" (mapping miss / rogue
                // sender) from "pump not running". Fires once, counted always.
                if self.stats.lock().unwrap_or_else(PoisonError::into_inner).frames_in_unknown == 0
                {
                    hilog::emit(&format!(
                        "connector: relay first unknown-sender frame dropped|sender={}",
                        sender
                    ));
                }
                self.bump(|s| s.frames_in_unknown += 1);
            }
        }
    }

    /// Teardown: pump aborted + every pending open aborted + every lane
    /// detached (connector stop / worker end / host-driven teardown) + every
    /// foreign relay client stopped. Idempotent. Under the lifecycle lock
    /// (disarm): mutually exclusive with the lane-open commit — a commit
    /// either finished before this (detached here) or sees the disarmed
    /// carrier and drops.
    ///
    /// DEADLOCK CONTRACT: [`RelayCarrier::close_foreign`] takes `lifecycle`
    /// itself, so it must NEVER run while this method holds it. The foreign
    /// table is therefore DRAINED inside the disarmed critical section and the
    /// clients are retired after the guard is released. Draining under the
    /// guard (instead of closing them before it) is also what makes the
    /// teardown airtight: `foreign_client` refuses a disarmed carrier under
    /// that same guard, so no lane open in flight can create a client — and
    /// with it a pump task and an outbound relay connection — past this point.
    pub fn shutdown(&self) {
        let mut lifecycle = self.lifecycle.lock().unwrap_or_else(PoisonError::into_inner);
        *lifecycle = false;
        if let Some(h) = self.task.lock().unwrap_or_else(PoisonError::into_inner).take() {
            h.abort();
        }
        self.abort_pending_lanes();
        self.detach_all_locked(&lifecycle);
        let foreign: Vec<(String, ForeignRelayEntry)> =
            self.foreign.lock().unwrap_or_else(PoisonError::into_inner).drain().collect();
        drop(lifecycle);
        // Disarmed: the shared relay transport is down for the ICE plane and
        // the local relay service is gone (nothing can open a lane past this
        // point either).
        self.relay_plane.set_transport_up(false);
        self.relay_plane.set_relay_available(false);
        for (url, entry) in foreign {
            self.retire_foreign(&url, entry, "teardown");
        }
    }

    /// ONE fail-closed finish for a pump exit that leaves NO usable relay
    /// transport (client slot cleared / terminal `Dead` / `recv` drained):
    /// publish the shared transport down, take every lane off the WG seam
    /// ([`RelayCarrier::detach_all`] — lane table, the device's per-key
    /// carrier and the per-peer ICE reset in one choke point) and abort every
    /// outstanding lane open so nothing attaches after this point.
    ///
    /// The lane table is the ONLY carrier lifetime the WG seam has (no TTL /
    /// lease in `wg_device.rs`, no watchdog reaps it): a lane that outlives
    /// its relay client keeps `carrier_attached(key)` true, so the ICE guard
    /// keeps treating relay as a usable path for that peer (`PartiallyConnected`
    /// instead of the aggressive `Disconnected` re-offer).
    ///
    /// Locking: the pump's exit paths hold no carrier lock, so
    /// [`RelayCarrier::detach_all`] taking `lifecycle` itself (and the WG
    /// seam's `detach_carrier` running outside it) cannot deadlock — the exact
    /// order of the transient-outage arm (`lifecycle` → bridge leaf).
    fn finish_transport_unavailable(&self) {
        self.relay_plane.set_transport_up(false);
        self.detach_all();
        self.abort_pending_lanes();
    }
}

/// The production pump loop: lane opens are FANNED OUT as managed per-peer
/// tasks (never awaited inline — a pending open must not park the pump, 0018)
/// while (and only while) the relay is Ready, and only for peers a received
/// OFFER/ANSWER asked for (upstream `WorkerRelay.OnNewOffer`,
/// worker_relay.go:44-90); inbound frames are pumped between passes. Exits
/// when the client stops (recv drained to `None`) or the state machine
/// reaches `Dead` — EVERY exit fails closed (transport down + every lane
/// detached + pending opens aborted), because a lane must never outlive the
/// client that pumps it; teardown additionally aborts this task.
async fn relay_carrier_pump(carrier: std::sync::Arc<RelayCarrier>) {
    loop {
        // Clone the handle in its own statement: the exit paths below call
        // `detach_all` (which takes `lifecycle`), so no `client` guard may be
        // alive there (`attach_client` takes `lifecycle` → `client`).
        let client = carrier
            .client
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(client) = client else {
            // No client at all — same fail-closed finish as `Dead`.
            carrier.finish_transport_unavailable();
            carrier.relay_plane.set_relay_available(false);
            return;
        };
        match client.state() {
            crate::relay_client::RelayState::Dead => {
                // Permanently stopped (management revoked the relay / teardown):
                // the lane dies with the client and the local relay service is
                // gone — unlike a transient outage, which leaves
                // `relay_available` true.
                carrier.finish_transport_unavailable();
                carrier.relay_plane.set_relay_available(false);
                return;
            }
            crate::relay_client::RelayState::Ready => {
                // The shared relay transport is up (upstream `relayManager.
                // Ready()`, worker_relay.go:104-106) — the guard's
                // `relayTransportConnected` input (conn.go:852).
                carrier.relay_plane.set_transport_up(true);
                // upstream client.go:787-807: the peer the server declared
                // offline loses its relay conn NOW (the presence callback),
                // not at the next offer.
                carrier.reconcile_presence();
                // spawns only — no open is awaited on the pump's path
                carrier.spawn_requested_lanes();
            }
            // relay down: no lane may look like a path (fail-closed) and no
            // offer can open one (upstream worker_relay.go:53-57 logs and
            // returns) — outstanding requests die with the outage.
            _ => {
                carrier.relay_plane.set_transport_up(false);
                carrier.detach_all();
                carrier.drop_lane_requests();
            }
        }
        tokio::select! {
            // pump inbound frames as they arrive; `false` = client gone
            kept = async {
                loop {
                    if !carrier.pump_once().await {
                        return false;
                    }
                }
            } => {
                if !kept {
                    // The inbound queue drained: the worker exited to the
                    // terminal `Dead` without the state check above observing
                    // it. Same fail-closed finish — the client that pumped
                    // these lanes is gone.
                    carrier.finish_transport_unavailable();
                    return;
                }
                carrier.abort_pending_lanes();
            }
            _ = tokio::time::sleep(core::time::Duration::from_millis(500)) => {
                // periodic re-check: requested lanes to open / presence edges /
                // relay state changes; also reaps open tasks that died without
                // bookkeeping
                carrier.reap_finished_lanes();
            }
        }
    }
}

/// Inbound pump for ONE foreign relay client (official manager.go
/// `RelayTrack`): every frame it receives is fed into the carrier's ingest
/// reverse map (the same WG carrier ingress the home pump uses), and its
/// tick drives the foreign idle sweep — the home pump only serves the home
/// client, so without this task a foreign client's frames would never
/// arrive and its cleanup would never run. Cadence matches the home pump
/// (500 ms); the sweep itself gates at [`FOREIGN_RELAY_SWEEP`].
///
/// Exits when `client.recv()` drains to `None` (the worker stopped — relay
/// Close / terminal `Dead`) or the state machine is already `Dead`: the
/// carrier then drops the entry and its lanes
/// ([`RelayCarrier::foreign_ended`] → official `onServerDisconnected` →
/// `evictForeignRelay`), so the next lane pass re-dials fresh instead of
/// reusing a dead client. A client closed by the sweep aborts this task —
/// the sweep already detached its lanes. `id` is the instance identity this
/// pump serves ([`ForeignRelayEntry::id`]) and travels with the exit notice,
/// so a superseded instance's late exit cannot evict its replacement (#8605).
async fn foreign_relay_pump(
    carrier: std::sync::Arc<RelayCarrier>,
    url: String,
    client: crate::relay_client::RelayClient,
    id: u64,
) {
    loop {
        if client.state() == crate::relay_client::RelayState::Dead {
            carrier.foreign_ended(&url, id);
            return;
        }
        tokio::select! {
            // pump this foreign client's inbound frames as they arrive;
            // `false` = its inbound channel drained (worker gone)
            kept = async {
                loop {
                    if !carrier.pump_once_via(&client).await {
                        return false;
                    }
                }
            } => {
                if !kept {
                    carrier.foreign_ended(&url, id);
                    return;
                }
            }
            _ = tokio::time::sleep(core::time::Duration::from_millis(500)) => {
                // idle sweep: close foreign relays with no live lane and no
                // fresh use (no orphan outbound relay connection)
                carrier.sweep_foreign_if_due();
            }
        }
    }
}

trait LockPoison<T> {
    fn lock_poison(&self) -> MutexGuard<'_, T>;
}

impl<T> LockPoison<T> for Mutex<T> {
    /// Poison-tolerant lock: panics must not cross the NAPI boundary
    /// (panic=abort in release), so a poisoned mutex unwraps into its data.
    fn lock_poison(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One ACTUAL relay lane in the status document's `peer_relays` tail: the
/// peer's PUBLIC WireGuard key and the relay URL its attached lane rides —
/// the ACTUAL per-peer relay, read from the live lane table
/// ([`RelayCarrier::peer_relays`]), never from a remote advertisement or a
/// global home URL. A peer with no attached lane of its own has NO entry
/// (the UI's "this peer is not relayed" signal). Both values are public
/// routing material — `relay_url` is the canonical configured form
/// (`rel://host:port` / `rels://host:port`) and carries NO token material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRelayStatus {
    pub pub_key_b64: String,
    pub relay_url: String,
}

/// The `peer_relays` tail: `null` (no relay carrier armed at all — the
/// array would be an invented statement) or the actual lanes, sorted by
/// public key so the document is deterministic.
fn peer_relays_json(v: Option<&[PeerRelayStatus]>) -> String {
    let Some(v) = v else {
        return "\"peer_relays\":null".to_string();
    };
    let entries: Vec<String> = v
        .iter()
        .map(|p| {
            format!(
                "{{{},{}}}",
                jstr("pub_key_b64", &p.pub_key_b64),
                jstr("relay_url", &p.relay_url),
            )
        })
        .collect();
    format!("\"peer_relays\":[{}]", entries.join(","))
}

/// One selected-pair endpoint as `"key":{"type":...,"address":...,"port":...}`
/// (`type` = [`crate::ice::CandidateType::as_str`]: host/srflx/prflx/relay).
/// `None` renders the honest `null`: a pair that was NOT selected has no
/// endpoint, and the first collected candidate is never substituted for it
/// (the detail's own contract — `crate::peer_conn::PeerIceDetail`).
fn ice_endpoint_json(key: &str, v: Option<&IceCandidateEndpoint>) -> String {
    match v {
        Some(e) => format!(
            "\"{key}\":{{{},{},{}}}",
            jstr("type", e.typ.as_str()),
            jstr("address", &e.address),
            jnum("port", e.port as u64),
        ),
        None => format!("\"{key}\":null"),
    }
}

/// One per-peer ICE detail as a JSON object (public material only: public
/// WireGuard key, state token, role, the selected pair's endpoint types +
/// ip:port, the landing/reachability facts and the class-only last error).
///
/// No latency and no state-change timestamp: neither is retained anywhere in
/// the session/orchestrator (see `crate::peer_conn::PeerIceDetail` docs), so
/// inventing one here is exactly what the surface must not do. `reachable` is
/// carried VERBATIM from the detail (derived as `Connected && endpoint_applied`
/// in `crate::peer_conn`): a Disconnected peer that retains its selected
/// endpoint still reads `reachable:false` — the serializer never upgrades a
/// retained pair into a live connection.
fn ice_detail_json(d: &PeerIceDetail) -> String {
    format!(
        "{{{},{},{},{},{},{},{},{},{},{}}}",
        jstr("pub_key", &d.pub_key),
        jstr("state", d.state.as_str()),
        match d.controlling {
            Some(c) => jbool("controlling", c),
            None => "\"controlling\":null".to_string(),
        },
        ice_endpoint_json("selected_local", d.selected_local.as_ref()),
        ice_endpoint_json("selected_remote", d.selected_remote.as_ref()),
        jbool("endpoint_applied", d.endpoint_applied),
        jbool("reachable", d.reachable),
        format!(
            "\"last_error\":{}",
            d.last_error
                .as_ref()
                .map(ErrorClass::to_json)
                .unwrap_or_else(|| "null".to_string())
        ),
        // Appended 0.0.27 (alignment guard `PartiallyConnected`): the peer's
        // guard retry档 — `fast` = the exponential backoff ticker, `hourly` =
        // the 3-retry budget exhausted → one attempt per hour (upstream
        // `guard.go:131-138` + `guard/ice_retry_state.go`). Every pre-existing
        // key keeps its position.
        jstr("ice_retry", d.ice_retry.as_str()),
        // Appended R1: the peer's available bearer — `ice-direct` /
        // `relay-only` / `offline` (official `evalStatus`, conn.go:819-825:
        // relay or ICE Connected ⇒ Connected). `reachable` keeps its
        // ICE-direct-only meaning; this is the ADDITIVE relay-inclusive view
        // and changes no forwarding path.
        jstr("transport", d.transport.as_str()),
    )
}

/// The `ice_peers` tail: `null` (no ICE orchestrator at all — an empty array
/// would claim one exists), `[]` (orchestrator armed with ZERO peers) or one
/// object per peer, already public-key sorted by
/// [`crate::peer_conn::PeerIceOrchestrator::ice_details`].
fn ice_peers_json(v: Option<&[PeerIceDetail]>) -> String {
    let Some(v) = v else {
        return "\"ice_peers\":null".to_string();
    };
    let entries: Vec<String> = v.iter().map(ice_detail_json).collect();
    format!("\"ice_peers\":[{}]", entries.join(","))
}

/// 0.0.26 gap 1: the `ice_mux` tail — the shared mux's counters
/// ([`crate::ice_mux::MuxStats`]). `null` = no mux at all, or the mux state
/// lock was busy when the sample was taken (this document's own "unknown",
/// never a fabricated zero). Counters only: no fd, no address, no payload.
fn ice_mux_json(v: Option<crate::ice_mux::MuxStats>) -> String {
    let Some(s) = v else {
        return "\"ice_mux\":null".to_string();
    };
    format!(
        "\"ice_mux\":{{{}}}",
        [
            jnum("reads", s.reads),
            jnum("xor_hits", s.xor_hits),
            jnum("xor_misses", s.xor_misses),
            jnum("xor_expired", s.xor_expired),
            jnum("xor_filled", s.xor_filled),
            jnum("overlay_dropped", s.overlay_dropped),
            jnum("stun_unknown", s.stun_unknown),
            jnum("data_unknown", s.data_unknown),
            jnum("queue_dropped", s.queue_dropped),
        ]
        .join(",")
    )
}

/// Immutable snapshot of the connector status (the `connector_status()`
/// payload).
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorStatus {
    pub running: bool,
    pub state: ConnState,
    pub started_at_unix: Option<i64>,
    pub last_update_unix: Option<i64>,
    pub peer_count: usize,
    pub route_count: usize,
    pub reconnects: u64,
    pub last_error: Option<ErrorClass>,
    pub deadline: SessionDeadline,
    pub wg_apply_failed: bool,
    pub wg_apply_errors: u64,
    pub logout_ok: Option<bool>,
    /// N3-7: the worker ENDED BY ITSELF — fatal (auth) or retry-budget
    /// exhaustion, i.e. `running:false` AND `state:failed`. This is the
    /// signal the shell watcher tears the VPN down on (a user stop is NOT
    /// terminal: state is `disconnected`; a reconnecting connector is
    /// `running:true`). Semantics pinned by Rust tests (gap 3).
    pub terminal: bool,
    /// N5c: per-peer ICE summary (counts + endpoint landings + error class;
    /// zero-peered default until a network map registers peers).
    pub ice: IceOrchestratorSummary,
    /// N5d: real signal link state (registered / reconnects / last error
    /// class). All-false default until the link registers.
    pub signal: SignalLinkStatus,
    /// N7: WG data-plane status (feeds / device / REAL readiness + device
    /// counters; `crate::wg_device::WgDataplaneStatus`). All-false default
    /// when the seam has no device capability (registry — test/reference).
    pub wg: crate::wg_device::WgDataplaneStatus,
    /// N8: controlled-recreate state (required/count/exhausted/cooling_down
    /// + reason token) — the shell's trigger to rebuild the connection when
    /// the desired route set diverges from the applied one.
    pub recreate: RecreateStatus,
    /// N13-D1: relay client section (enabled/state/urls/counters/token —
    /// [`RelayStatus`]; counts and shape tokens only, no token material).
    pub relay: RelayStatus,
    /// THE ACTUAL per-peer relay lane map (`null` = no carrier armed at all,
    /// `[]` = carrier armed with no lane attached): one
    /// [`PeerRelayStatus`] per attached lane, sorted by public key. Read
    /// from [`RelayCarrier::peer_relays`] — the live attached-lane table —
    /// NEVER from the remote advertisement map (`relay_ads`) or from a
    /// global home URL: an advertised or merely configured relay is not a
    /// path. A peer whose lane is attached but idle still has an entry
    /// (the lane exists); a peer with no entry has no relay lane of its own.
    pub peer_relays: Option<Vec<PeerRelayStatus>>,
    /// 2026-10-07 (per-peer ICE detail): the per-peer ICE DETAIL table
    /// (`null` = no ICE orchestrator at all, `[]` = orchestrator armed with
    /// ZERO peers, otherwise one entry per peer, public-key sorted) —
    /// [`crate::peer_conn::PeerIceDetail`]: state token, role, the selected
    /// pair's endpoint types + ip:port (`null` = not selected — never the
    /// first candidate), endpoint landing and reachability facts, class-only
    /// last error. Read from the SAME orchestrator lock as `ice` (one lock,
    /// one snapshot) and TAIL-appended after `peer_relays`; every pre-existing
    /// field keeps its position. Public material only: no ufrag/password, no
    /// fd, no token.
    pub ice_peers: Option<Vec<PeerIceDetail>>,
    /// 0.0.26 gap 1 (真机 0.0.25 §4.3): the shared ICE/WG mux's counters
    /// (`crate::ice_mux::MuxStats`), TAIL-appended after `ice_peers` — additive
    /// only, every pre-existing field keeps its position. `null` = no mux at
    /// all, or its state lock was busy at the sample instant (this document's
    /// own "unknown"; never a fabricated zero). The counters the device log
    /// could not carry before: `xor_hits`/`xor_misses` (srflx cache),
    /// `xor_filled`/`xor_expired`, `overlay_dropped`, `stun_unknown`,
    /// `data_unknown`, `queue_dropped`, `reads`. Read from the SAME
    /// orchestrator acquisition as `ice`/`ice_peers`, and deliberately NOT
    /// blocking: the shell's synchronous poll must never queue behind the mux
    /// reader. No peer key, fd or payload material.
    pub ice_mux: Option<crate::ice_mux::MuxStats>,
}

/// N3-7: single definition of "the connector died on its own".
pub fn is_terminal_state(running: bool, state: ConnState) -> bool {
    !running && state == ConnState::Failed
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Wall-clock unix milliseconds for the injected certificate-posture clock
/// (S1 `received_at_ms`). Kept next to [`unix_now`] so both time reads live in
/// one place; the state type itself never reads a clock.
fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn opt_unix_json(key: &str, v: Option<i64>) -> String {
    match v {
        Some(t) => jinum(key, t),
        None => format!("\"{key}\":null"),
    }
}

impl ConnectorStatus {
    /// THE connector-status assembly (production AND tests): refreshes the
    /// default-route gate against LIVE data-plane readiness, then reads the
    /// per-component summaries and the shared state under the documented
    /// lock order (`inner` first, then one leaf at a time — see the
    /// [`ConnectorShared`] field order). `peer_relays` is injected by the
    /// caller ([`ConnectorHandle::status`]) because it belongs to the relay
    /// carrier, which is read WITHOUT the shared lock held. `ice` is the ICE
    /// sub-snapshot the caller read with the NON-BLOCKING
    /// [`ConnectorShared::ice_status_sample`] — the summary and the per-peer
    /// details come from that ONE sample, so they always describe the same
    /// peer set (and a busy orchestrator never blocks this assembly; the
    /// sample carries its own `stale`/`age_ms`).
    fn snapshot(
        shared: &ConnectorShared,
        wg: &dyn WgPeerApplier,
        peer_relays: Option<Vec<PeerRelayStatus>>,
        ice: &IceStatusSample,
    ) -> ConnectorStatus {
        shared.refresh_net_gate(wg);
        let g = shared.lock();
        let running = shared.is_running();
        let state = g.machine.state();
        // The frozen `ice` summary and the per-peer `ice_peers` details come
        // from the SAME [`IceStatusSample`] the caller read under a single
        // orchestrator acquisition (see `ice_status_sample`): two separate
        // acquisitions could observe a different peer set / selected pair in
        // between, so the counts and the details would describe two different
        // snapshots. No orchestrator guard is taken here at all, so this read
        // can never queue behind the ICE pump's gather.
        ConnectorStatus {
            running,
            state,
            started_at_unix: g.started_at_unix,
            last_update_unix: g.last_update_unix,
            peer_count: g.peer_count,
            route_count: g.route_count,
            reconnects: g.reconnects,
            last_error: g.last_error,
            deadline: g.deadline,
            wg_apply_failed: g.wg_apply_failed,
            wg_apply_errors: g.wg_apply_errors,
            logout_ok: g.logout_ok,
            terminal: is_terminal_state(running, state),
            ice: ice.ice.clone(),
            signal: shared.signal.get().map(|rt| rt.status()).unwrap_or_default(),
            wg: wg.dataplane_status().unwrap_or_default(),
            recreate: g.recreate.clone(),
            relay: shared.relay_status(),
            peer_relays,
            ice_peers: ice.ice_peers.clone(),
            // 0.0.26 gap 1: the mux counters ride the SAME sample as `ice` /
            // `ice_peers` (one orchestrator acquisition; the mux leaf read is
            // non-blocking — `None` = no mux or a busy mux lock).
            ice_mux: ice.mux,
        }
    }

    /// The `connector_status()` JSON document. Count/class-only fields —
    /// no secret material, no server messages (module discipline).
    pub fn to_json(&self) -> String {
        format!(
            "{{{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}}}",
            jbool("running", self.running),
            jstr("state", self.state.as_str()),
            opt_unix_json("started_at_unix", self.started_at_unix),
            opt_unix_json("last_update_unix", self.last_update_unix),
            jnum("peer_count", self.peer_count as u64),
            jnum("route_count", self.route_count as u64),
            jnum("reconnects", self.reconnects),
            format!(
                "\"last_error\":{}",
                self.last_error
                    .as_ref()
                    .map(ErrorClass::to_json)
                    .unwrap_or_else(|| "null".to_string())
            ),
            jstr("session_expiry", self.deadline.as_str()),
            match self.deadline {
                SessionDeadline::At(t) => jinum("session_expires_at_unix", t),
                _ => "\"session_expires_at_unix\":null".to_string(),
            },
            jbool("wg_apply_failed", self.wg_apply_failed),
            jnum("wg_apply_errors", self.wg_apply_errors),
            format!(
                "\"logout_ok\":{}",
                self.logout_ok.map(|b| b.to_string()).unwrap_or_else(|| "null".to_string())
            ),
            jbool("terminal", self.terminal),
            format!("\"ice\":{}", self.ice.to_json()),
            format!("\"signal\":{}", self.signal.to_json()),
            format!("\"wg\":{}", self.wg.to_json()),
            format!("\"recreate\":{}", self.recreate.to_json()),
            // N13 loop-dependency fix: the management ADVERTISEMENT rides the
            // document ALWAYS (also `relay_enabled:false`), BEFORE the frozen
            // `relay` runtime object (whose byte shape the compatibility
            // tests pin, relay last in the document).
            format!("\"relay_advertised\":{}", self.relay.advertised_to_json()),
            format!("\"relay\":{}", self.relay.to_json()),
            // 2026-10-06 (netbird status -d): the ACTUAL per-peer relay lane
            // map, TAIL-appended after the frozen `relay` object — additive
            // only, every pre-existing field keeps its position. Sourced
            // from the live attached-lane table, never from advertisements.
            peer_relays_json(self.peer_relays.as_deref()),
            // 2026-10-07 (per-peer ICE detail): the per-peer ICE table,
            // TAIL-appended after `peer_relays` — additive only, every
            // pre-existing field keeps its position. Same three-state shape:
            // `null` = no orchestrator, `[]` = orchestrator with zero peers.
            ice_peers_json(self.ice_peers.as_deref()),
            // 0.0.26 gap 1: the shared-mux counters, TAIL-appended after
            // `ice_peers` — additive only. `null` = no mux / busy mux lock.
            ice_mux_json(self.ice_mux),
        )
    }
}

// ---------------------------------------------------------------------------
// shell network-config snapshot (N3-6)
// ---------------------------------------------------------------------------

/// `connector_network_config()` answer before the first NetworkMap is
/// applied (also after stop: the applied config is torn down with it).
const NO_NETWORK_MAP_JSON: &str = "{\"available\":false,\"reason\":\"no-network-map\"}";

/// One managed route of the shell snapshot: canonical masked network plus
/// the default-route mark (`0.0.0.0/0`, [`crate::config::Route::is_default`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellRouteEntry {
    pub network: String,
    pub is_default: bool,
}

/// One resolver of the shell snapshot (management order, deduplicated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellDnsServer {
    pub ip: String,
    pub port: u16,
}

/// Per-peer summary: public key (PUBLIC material — safe to export) and the
/// allowed-ips COUNT. No key material beyond the public key and no endpoint
/// data exists at this layer (no signal/ICE — module limitation statement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellPeerSummary {
    pub pub_key_b64: String,
    pub allowed_ips: usize,
    /// The peer's allowed IPs as dotted-quad/prefix strings (the peer's VPN
    /// address lives here). Public runtime material — the interop CLI reads
    /// this for probe targeting (`--probe-dst`); nothing secret.
    pub vpn_addresses: Vec<String>,
    /// Peer FQDN (`PeerInfo.fqdn`, e.g. "host-1.netbird.cloud") — the UI's
    /// peer NAME. `None` when management sent none. Public material.
    pub fqdn: Option<String>,
    /// UI phase 1 (2026-10-06, peer online semantics): TRUE when management
    /// listed the peer in `NetworkMap.remotePeers` (online per management —
    /// it has a recent signal/management presence), FALSE when it came from
    /// `offlinePeers`. This is the management-side online verdict, kept
    /// SEPARATE from the local WG session state (`connector_status().wg`):
    /// a management-online peer without a local session is 空闲/idle, NOT
    /// offline — official-client peer-list semantics.
    pub mgmt_online: bool,
}

/// Read-only snapshot of the shell-applicable subset of the LAST APPLIED
/// NetworkMap: own tunnel address, managed routes, DNS and the peer summary.
/// Built at apply time in [`ConnectorShared::apply_update`] and served by
/// `connector_network_config()`; runtime changes after the shell applied a
/// snapshot are the shell's to observe (HarmonyOS VpnConfig is fixed at
/// create() time — see docs/n3-shell-integration-notes.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellNetworkConfig {
    pub serial: u64,
    /// Own tunnel address as assigned by management (e.g. "10.64.0.7").
    pub address: Option<String>,
    /// 32 when `address` parses as IPv4 (NetBird assigns a host address);
    /// `None` when unparseable (e.g. IPv6 — not supported yet).
    pub address_prefix_len: Option<u8>,
    /// Management DNS resolver for the interface (`PeerConfig.dns`).
    pub interface_dns: Option<String>,
    pub routes: Vec<ShellRouteEntry>,
    pub dns_service_enable: bool,
    pub dns_servers: Vec<ShellDnsServer>,
    pub local_dns: ShellLocalDns,
    pub peers: Vec<ShellPeerSummary>,
    /// N3-7 default-route safety gate: TRUE only when the data plane can
    /// actually carry traffic (registered peers + WG `tunnel_ready()`), or
    /// when the dev opt-in `force_default_route` was honored.
    pub default_route_allowed: bool,
    /// Stable reason token: `default-route-allowed:*` /
    /// `default-route-held:*` / `default-route-forced:*`. The held tokens
    /// name the exact reason the `0.0.0.0/0` route was NOT exported.
    pub default_route_reason: String,
    /// N5d: the signal server URI from `netbird_config.signal`
    /// (`host:port`, possibly scheme-prefixed). The shell resolves it
    /// (DNS shell-side), opens + protects a socket and feeds it back via
    /// `connector_signal_socket_feed(fd, addr)`. `None` = no signal config
    /// seen yet (peers cannot connect without it).
    pub signal: Option<String>,
    /// N2-H (design §13.13, I2): `netbird_config.stuns[].uri` VERBATIM, as
    /// announced by the last sync that carried a netbird-config — the shell's
    /// channel for deriving the stun class of the endpoint exclusion set. The
    /// shell applies the SAME parse core applies to the same strings
    /// (`crate::ice::parse_stun_uri`: `stun:host[:port]`, default port 3478,
    /// `turn:` / other schemes refused), so what it freezes is exactly what
    /// core gathers against; `turn:` URIs are refused shell-side with a named
    /// reason (this build has no turn path). Empty = nothing announced: the
    /// honest gap, never an invented endpoint. Public routing material — no
    /// secret crosses this boundary.
    pub stuns: Vec<String>,
    /// Own peer FQDN (`PeerConfig.fqdn`, e.g. "me.netbird.cloud") — the Home
    /// screen's domain line. `None` when management sent none. Public material.
    pub fqdn: Option<String>,
    /// The tunnel MTU management ANNOUNCED (`PeerConfig.mtu`, field 7) —
    /// upstream's `selectMTU` second input (`client/internal/connect.go:740`
    /// @67c2041: local config MTU wins, else this, else `iface.DefaultMTU`).
    /// Exported only when it is USABLE on this platform
    /// (`config::MTU_MIN..=config::MTU_MAX`): the shell hands the value to
    /// `VpnConfig.mtu`, which the platform rejects outside [576,1500]
    /// (device-verified create-401, 2026-09-15) — an unusable announcement is
    /// therefore NOT the shell-applicable subset and stays out of the document.
    /// `None` = nothing usable announced (the official server never populates
    /// the field: `toPeerConfig` in
    /// management/internals/shared/grpc/conversion.go:121 leaves it 0), so the
    /// shell keeps the official default 1280.
    pub mtu: Option<u16>,
}

/// Canonical dotted-quad/prefix rendering of a parsed route network.
fn route_network_string(route: &config::Route) -> String {
    format!(
        "{}.{}.{}.{}/{}",
        route.addr[0], route.addr[1], route.addr[2], route.addr[3], route.prefix_len
    )
}

/// Render the `connector_routes_json()` document (decision B) from the
/// generation's selection + the UNFILTERED advertised catalog:
///
/// ```json
/// {
///   "available": true,
///   "serial": 42,
///   "selection": {"selected_routes":[],"deselected_routes":["HostInternal"],"deselect_all":false},
///   "networks": [
///     {"net_id":"HostInternal","networks":["192.168.50.0/24"],
///      "candidate_count":2,"enabled":false,"is_exit":false,"auto_apply":true}
///   ]
/// }
/// ```
///
/// `auto_apply` is the ADDITIVE per-network `!skip_auto_apply` aggregate (any
/// candidate row, exactly `reconcile_exit_nodes`' predicate): the shell's
/// reconciled select-all needs it to pick the same single auto-applicable exit
/// without reading the raw rows. A shell built before this field defaults it
/// to `true`; the existing keys and their order are untouched.
///
/// `available` means "a NetworkMap was APPLIED" (the map-seen state), NOT
/// "the applied map advertised routes": it is false only before the first map,
/// after stop and with no connector; an applied map that advertised NO routes
/// is a real connected-but-empty catalog — `available:true` with the map's own
/// `serial`, the generation's `selection` and `networks:[]`. It is about the
/// CATALOG, not the selection — with `deselect_all` (or every NetID
/// deselected) the catalog is still `available:true` and every row simply
/// carries `enabled:false`. Fixed key order, existing escaping helpers, no
/// secrets (NetIDs/prefixes are public routing material).
fn routes_document(selection: &RouteSelector, advertised: Option<&AdvertisedRoutes>) -> String {
    let routes: &[crate::network_map::ManagedRoute] =
        advertised.map(|a| a.routes.as_slice()).unwrap_or(&[]);
    // The map-seen `Option` IS the availability state: `Some` = the map was
    // applied (even with zero advertised routes — the UI must be able to tell
    // "connected, no routes" from "no snapshot"); `None` = no catalog yet.
    let available = advertised.is_some();
    // `available:false` renders `serial:0` (no map ⇒ no serial); an applied
    // empty map renders its OWN serial.
    let serial = advertised.map(|a| a.serial).unwrap_or(0);
    let networks = selection.logical_networks(routes);

    let mut out = String::from("{");
    out.push_str(&jbool("available", available));
    out.push(',');
    out.push_str(&jnum("serial", serial));
    out.push_str(",\"selection\":");
    out.push_str(&selection.to_json());
    out.push_str(",\"networks\":[");
    for (index, net) in networks.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"net_id\":");
        out.push_str(&format!("\"{}\"", crate::util::json_escape(net.net_id)));
        out.push_str(",\"networks\":[");
        for (prefix_index, prefix) in net.prefixes.iter().enumerate() {
            if prefix_index > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\"{}\"",
                crate::util::json_escape(&route_network_string(prefix))
            ));
        }
        out.push_str("],");
        out.push_str(&jnum("candidate_count", net.candidate_count as u64));
        out.push(',');
        out.push_str(&jbool("enabled", net.enabled));
        out.push(',');
        out.push_str(&jbool("is_exit", net.is_exit));
        out.push(',');
        out.push_str(&jbool("auto_apply", net.auto_apply));
        out.push('}');
    }
    out.push_str("]}");
    out
}

impl ShellNetworkConfig {
    /// The N3-7 default-route safety gate (pure function, unit-tested):
    ///
    /// - `0.0.0.0/0` is exported for shell install ONLY when at least one
    ///   peer is registered AND the WG data plane reports `tunnel_ready()`.
    ///   With the default registry seam that combination cannot happen
    ///   (registry readiness is always false — no shell-fed WG socket ⇒ no
    ///   handshake); N6's device-backed seam
    ///   ([`crate::wg_device::WgDeviceApplier`]) reports REAL session state,
    ///   so the gate now means "the data plane can actually carry traffic".
    ///   Without that, the default route stays HELD — installing it without
    ///   a working data plane is a traffic black hole.
    /// - `force=true` (explicit dev opt-in `force_default_route`) overrides
    ///   the hold and carries the black-hole warning token.
    pub fn default_route_decision(
        peer_count: usize,
        tunnel_ready: bool,
        force: bool,
    ) -> (bool, String) {
        if force {
            (true, "default-route-forced:debug-opt-in-black-hole-risk".to_string())
        } else if peer_count == 0 {
            (false, "default-route-held:no-usable-peer".to_string())
        } else if !tunnel_ready {
            (false, "default-route-held:data-plane-not-ready".to_string())
        } else {
            (true, "default-route-allowed:peers-registered-and-tunnel-ready".to_string())
        }
    }

    /// Reduce a converted NetworkMap to the shell-applicable subset. Peers
    /// include offline peers (the WG seam registers both). The default-route
    /// gate decides whether `0.0.0.0/0` stays in `routes`: when held, the
    /// entry is REMOVED (a mapping-only shell cannot install what is not
    /// exported) and the reason token records the hold.
    pub fn from_map_gated(
        map: &NetworkMap,
        force_default_route: bool,
        tunnel_ready: bool,
    ) -> ShellNetworkConfig {
        // NetBird delivers "ip/prefix" ("100.102.55.28/16"): the platform
        // VpnConfig LinkAddress takes a BARE IP plus a separate prefixLength.
        // Device-verified 2026-09-13: handing the raw "ip/prefix" string to
        // the shell made NETMANAGER_EXT reject the whole config
        // ("invalid ip address"/"ParseAddress failed", code 401), and the
        // previous hardcoded 32 produced a /32 host route for a /16 overlay.
        // So: strip the suffix AND use the value it carries.
        let raw_address = map.peer.as_ref().and_then(|p| p.address.clone());
        let (address, address_prefix_len) = match raw_address.as_deref() {
            Some(raw) => {
                let mut parts = raw.splitn(2, '/');
                let ip = parts.next().unwrap_or("").trim().to_string();
                let prefix = parts.next().and_then(|p| p.trim().parse::<u8>().ok());
                if config::parse_ipv4(&ip).is_some() {
                    (Some(ip), Some(prefix.unwrap_or(32)))
                } else {
                    // IPv6 or unparseable: do not hand a bad address to the shell.
                    (None, None)
                }
            }
            None => (None, None),
        };
        let peer_count = map.peers.len() + map.offline_peers.len();
        let (default_route_allowed, default_route_reason) =
            Self::default_route_decision(peer_count, tunnel_ready, force_default_route);
        let mut routes = Vec::with_capacity(map.routes.len());
        for r in &map.routes {
            let is_default = r.network.is_default();
            if is_default && !default_route_allowed {
                // held: not exported for install — the reason token is the
                // observable proof (see to_json)
                continue;
            }
            routes.push(ShellRouteEntry {
                network: route_network_string(&r.network),
                is_default,
            });
        }
        let mut dns_servers: Vec<ShellDnsServer> = Vec::new();
        if let Some(dns) = map.dns.as_ref() {
            for group in &dns.name_server_groups {
                for ns in &group.name_servers {
                    // dedup (one resolver may repeat across groups), keep
                    // management order — the shell consumes it as priority
                    if !dns_servers
                        .iter()
                        .any(|s| s.ip == ns.ip && s.port == ns.port)
                    {
                        dns_servers.push(ShellDnsServer { ip: ns.ip.clone(), port: ns.port });
                    }
                }
            }
        }
        let peers = map
            .peers
            .iter()
            .map(|p| (p, true))
            .chain(map.offline_peers.iter().map(|p| (p, false)))
            .map(|(p, mgmt_online)| ShellPeerSummary {
                pub_key_b64: p.wg_pub_key.clone(),
                allowed_ips: p.allowed_ips.len(),
                vpn_addresses: p
                    .allowed_ips
                    .iter()
                    .map(route_network_string)
                    .collect(),
                fqdn: p.fqdn.clone(),
                mgmt_online,
            })
            .collect();
        ShellNetworkConfig {
            serial: map.serial,
            address,
            address_prefix_len,
            interface_dns: map.peer.as_ref().and_then(|p| p.interface_dns.clone()),
            routes,
            dns_service_enable: map.dns.as_ref().map(|d| d.service_enable).unwrap_or(false),
            dns_servers,
            local_dns: ShellLocalDns::default(),
            peers,
            default_route_allowed,
            default_route_reason,
            // N5d: the caller (apply_update) stamps the signal URI on the
            // snapshot — from_map_gated sees only the map, the URI rides the
            // sync config.
            signal: None,
            // N2-H I2 (design §13.13): same stamping discipline for the
            // announced `stuns[]` URIs (they ride the sync config too).
            stuns: Vec::new(),
            fqdn: map.peer.as_ref().and_then(|p| p.fqdn.clone()),
            // Upstream's per-map MTU announcement (`PeerConfig.mtu`), gated to
            // the envelope this platform's `VpnConfig.mtu` accepts — see the
            // field doc. `map.peer.mtu` is already normalised to `None` for the
            // unset/0 wire value.
            mtu: map
                .peer
                .as_ref()
                .and_then(|p| p.mtu)
                .filter(|m| (config::MTU_MIN as i32..=config::MTU_MAX as i32).contains(m))
                .map(|m| m as u16),
        }
    }

    /// The `connector_network_config()` payload (with the `available` mark).
    /// Public keys are PUBLIC material; nothing secret crosses this boundary
    /// (module credential discipline).
    pub fn to_json(&self) -> String {
        let mut routes = String::new();
        for (i, r) in self.routes.iter().enumerate() {
            if i > 0 {
                routes.push(',');
            }
            routes.push_str(&format!(
                "{{{},{}}}",
                jstr("network", &r.network),
                jbool("is_default", r.is_default)
            ));
        }
        let mut dns_servers = String::new();
        for (i, s) in self.dns_servers.iter().enumerate() {
            if i > 0 {
                dns_servers.push(',');
            }
            dns_servers.push_str(&format!(
                "{{{},{}}}",
                jstr("ip", &s.ip),
                jnum("port", s.port as u64)
            ));
        }
        let mut peers = String::new();
        for (i, p) in self.peers.iter().enumerate() {
            if i > 0 {
                peers.push(',');
            }
            let vpn = p
                .vpn_addresses
                .iter()
                .map(|a| format!("\"{a}\""))
                .collect::<Vec<String>>()
                .join(",");
            // Tail-append discipline (UI phase 1): `fqdn` comes AFTER the
            // pre-existing fields — the entry head keeps its order/shape.
            let fqdn = match p.fqdn.as_ref() {
                Some(f) => jstr("fqdn", f),
                None => "\"fqdn\":null".to_string(),
            };
            // 2026-10-06 peer-online semantics: `mgmt_online` tail-appends
            // AFTER `fqdn` (same discipline) — the management-side online
            // verdict, read leniently by the shell (missing = remote).
            peers.push_str(&format!(
                "{{{},{},\"vpn_addresses\":[{}],{},\"mgmt_online\":{}}}",
                jstr("pub_key", &p.pub_key_b64),
                jnum("allowed_ips", p.allowed_ips as u64),
                vpn,
                fqdn,
                p.mgmt_online
            ));
        }
        let address = match self.address.as_ref() {
            Some(a) => jstr("address", a),
            None => "\"address\":null".to_string(),
        };
        let address_prefix_len = match self.address_prefix_len {
            Some(p) => jinum("address_prefix_len", p as i64),
            None => "\"address_prefix_len\":null".to_string(),
        };
        let interface_dns = match self.interface_dns.as_ref() {
            Some(d) => jstr("interface_dns", d),
            None => "\"interface_dns\":null".to_string(),
        };
        let signal = match self.signal.as_ref() {
            Some(u) => jstr("signal", u),
            None => "\"signal\":null".to_string(),
        };
        // N2-H I2 (design §13.13): the announced `stuns[]` URIs as
        // `[{"uri":"…"}]`, TAIL-appended after every pre-existing field (the
        // a1947b9 tail-append discipline: existing field order and shape are
        // untouched, consumers read fields by name). Empty when nothing was
        // announced — an honest empty array, never a fabricated endpoint.
        let mut stuns = String::new();
        for (i, uri) in self.stuns.iter().enumerate() {
            if i > 0 {
                stuns.push(',');
            }
            stuns.push_str(&format!("{{{}}}", jstr("uri", uri)));
        }
        // Own FQDN (UI phase 1): the Home screen's domain line. Tail-appended
        // AFTER `stuns` — every pre-existing field keeps its order and shape.
        let fqdn = match self.fqdn.as_ref() {
            Some(f) => jstr("fqdn", f),
            None => "\"fqdn\":null".to_string(),
        };
        // Upstream MTU alignment (2026-10-12): the announced `PeerConfig.mtu`,
        // TAIL-appended after every pre-existing field (same a1947b9 discipline
        // — `fqdn` stays directly before it). `null` = nothing usable was
        // announced, which is the official server's normal answer — the shell
        // then keeps the official default 1280.
        let mtu = match self.mtu {
            Some(m) => jnum("mtu", m as u64),
            None => "\"mtu\":null".to_string(),
        };
        format!(
            "{{{},{},{},{},{},{},\"routes\":[{}],\"dns\":{{{},{}}},{},\"peers\":[{}],\"default_route\":{{{},{}}},\"stuns\":[{}],{},{}}}",
            jbool("available", true),
            jnum("serial", self.serial),
            address,
            address_prefix_len,
            interface_dns,
            signal,
            routes,
            jbool("service_enable", self.dns_service_enable),
            format!("\"servers\":[{dns_servers}],{}", self.local_dns.to_json_fields()),
            jnum("peer_count", self.peers.len() as u64),
            peers,
            jbool("allowed", self.default_route_allowed),
            jstr("reason", &self.default_route_reason),
            stuns,
            fqdn,
            mtu,
        )
    }
}

/// N13-D1: the reason token when the default route is enabled by the RELAY
/// carrier (and NOT by an ICE nomination) — stable, JSON-safe, mirrors the
/// shape of the pre-N13 `…-tunnel-ready` token.
pub const DEFAULT_ROUTE_REASON_RELAY_READY: &str =
    "default-route-allowed:peers-registered-and-relay-ready";

/// N13-D1 two-path data-plane readiness (T0 Q3, pure — unit-pinned):
///
/// `tunnel_ready && (ice_nominated || relay_ready)`
///
/// - (b) ICE 已提名 → 就绪（既有语义，relay 无关）；
/// - (a) 仅 relay Ready（且 WG 会话在）→ 就绪，理由 token 用
///   [`DEFAULT_ROUTE_REASON_RELAY_READY`];
/// - (c) ICE Failed 且 relay 未就绪 → **不得**判就绪（默认路由继续 HOLD，
///   绝不静默当作可达）;
/// - 双路径并存时互不污染：relay 的字节/帧计数只存在于 relay 客户端统计，
///   [`crate::peer_conn::IceOrchestratorSummary`] 不接收任何 relay 输入，
///   反之亦然（各自独立计数与判定）。
fn two_path_readiness(tunnel_ready: bool, ice_nominated: bool, relay_ready: bool) -> bool {
    tunnel_ready && (ice_nominated || relay_ready)
}

/// `RelayState` → stable status token (state only — no URLs/peers here).
fn relay_state_token(state: crate::relay_client::RelayState) -> &'static str {
    use crate::relay_client::RelayState as S;
    match state {
        S::Disconnected => "disconnected",
        S::Dialing => "dialing",
        S::Handshaking => "handshaking",
        S::Authenticating => "authenticating",
        S::Ready => "ready",
        S::Reconnecting => "reconnecting",
        S::Dead => "dead",
    }
}

/// [`crate::relay_client::RelayErrorClass`] → stable lowercase token for the
/// status document (class only — never a server/error message).
fn relay_error_class_token(class: crate::relay_client::RelayErrorClass) -> &'static str {
    use crate::relay_client::RelayErrorClass as C;
    match class {
        C::Url => "url",
        C::TlsRequired => "tls-required",
        C::Tls => "tls",
        C::Dial => "dial",
        C::DialTimeout => "dial-timeout",
        C::WsHandshake => "ws-handshake",
        C::Ws => "ws",
        C::Codec => "codec",
        C::FrameTooLarge => "frame-too-large",
        C::AuthRejected => "auth-rejected",
        C::AuthTimeout => "auth-timeout",
        C::AuthProtocol => "auth-protocol",
        C::ServerClosed => "server-closed",
        C::Io => "io",
        C::KeepaliveTimeout => "keepalive-timeout",
        C::WriteTimeout => "write-timeout",
        C::TokenExpired => "token-expired",
        C::ConnectionLost => "connection-lost",
        C::OpenConnTimeout => "open-conn-timeout",
        C::SubscribeDuplicate => "subscribe-duplicate",
        C::PeerOffline => "peer-offline",
        C::Backpressured => "backpressured",
        C::NotReady => "not-ready",
        C::Stopped => "stopped",
    }
}

/// The `relay` section of the status document (N13-D1). Counters and shape
/// tokens ONLY: no token material, no peer ids, no server messages — the
/// credential discipline of the whole status boundary applies.
///
/// Two information classes live here, and they must never be read as each
/// other:
/// - ADVERTISEMENT (always present, also while the client is disabled):
///   [`RelayStatus::advertised`] + [`RelayStatus::advertised_urls`] — what
///   MANAGEMENT offers (`NetbirdConfig.relay`), not what this connector
///   uses. Rendered in the separate `relay_advertised` JSON section.
/// - RUNTIME (only meaningful while `enabled`): `enabled`, `state`, `urls`,
///   the counters and `token_valid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayStatus {
    /// The `relay_enabled` opt-in (hard default false — device path unchanged).
    pub enabled: bool,
    /// Client state token (`disabled` when not enabled).
    pub state: String,
    /// The configured relay URL set from the last `NetbirdConfig.relay`
    /// (public routing material).
    pub urls: Vec<String>,
    /// Management ADVERTISES relay in the latest sync (`advertised_urls`
    /// non-empty). Advertisement is NOT usage — the runtime fields above
    /// carry the running view.
    pub advertised: bool,
    /// The management-advertised relay URL set (`NetbirdConfig.relay.urls`)
    /// from the LAST sync carrying a netbird config — recorded ALWAYS, also
    /// while `enabled:false` (the shell freezes its N2-H relay endpoint
    /// exclusions from this BEFORE enabling relay). Public routing material
    /// only; never the relay token.
    pub advertised_urls: Vec<String>,
    /// Established sessions that ended and triggered a reconnect.
    pub reconnects: u64,
    /// TOTAL relay frames sent (all types — reconciliation surface).
    pub frames_tx: u64,
    /// TOTAL relay frames received (all types).
    pub frames_rx: u64,
    /// Transport payload bytes, outbound + inbound (§4.2).
    pub transport_bytes: u64,
    /// The current token parses and has NOT expired against the clock
    /// (fail-closed visibility: `false` ⇒ the relay is/becomes unusable).
    pub token_valid: bool,
    /// Last failure class token (never a message).
    pub last_error_class: Option<String>,
    /// UI phase 1 (2026-10-06, 详情页中继地址): the effective relay URL of
    /// the live (or last live) session, `rel://`/`rels://` form — the
    /// address every relayed peer's carrier traffic actually flows through
    /// (one live session serves all relayed peers). `None` while nothing
    /// was ever dialed. Public routing material, same class as `urls`.
    pub current_url: Option<String>,
}

impl RelayStatus {
    /// The disabled shape (the pre-N13 device path): zero counters, no urls,
    /// nothing ever dialed.
    pub fn disabled() -> Self {
        RelayStatus {
            enabled: false,
            state: "disabled".to_string(),
            urls: Vec::new(),
            advertised: false,
            advertised_urls: Vec::new(),
            ..RelayStatus::empty_counters()
        }
    }

    fn empty_counters() -> Self {
        RelayStatus {
            enabled: true,
            state: "disconnected".to_string(),
            urls: Vec::new(),
            advertised: false,
            advertised_urls: Vec::new(),
            reconnects: 0,
            frames_tx: 0,
            frames_rx: 0,
            transport_bytes: 0,
            token_valid: false,
            last_error_class: None,
            current_url: None,
        }
    }

    /// JSON object (embedded into the status document). FROZEN SHAPE: the
    /// `relay` object carries the RUNTIME view only — the advertised view
    /// renders separately via [`RelayStatus::advertised_to_json`] so an
    /// advertised url can never be misread as a relay session in use.
    /// (2026-10-06 additive exception, a1947b9 tail-append discipline:
    /// `current_url` rides AFTER `last_error_class` — the one field added
    /// since the freeze; every pre-existing field keeps order and shape.)
    pub fn to_json(&self) -> String {
        let urls = self
            .urls
            .iter()
            .map(|u| format!("\"{u}\""))
            .collect::<Vec<_>>()
            .join(",");
        let last_error = self
            .last_error_class
            .as_ref()
            .map(|c| format!("\"{c}\""))
            .unwrap_or_else(|| "null".to_string());
        // 2026-10-06: `current_url` tail-appends AFTER `last_error_class`
        // (a1947b9 tail-append discipline — every pre-existing field keeps
        // its order and shape; consumers read by name).
        let current_url = match self.current_url.as_ref() {
            Some(u) => jstr("current_url", u),
            None => "\"current_url\":null".to_string(),
        };
        format!(
            "{{{},{},{},{},{},{},{},{},{},{}}}",
            jbool("enabled", self.enabled),
            jstr("state", &self.state),
            format!("\"urls\":[{urls}]"),
            jnum("reconnects", self.reconnects),
            jnum("frames_tx", self.frames_tx),
            jnum("frames_rx", self.frames_rx),
            jnum("transport_bytes", self.transport_bytes),
            jbool("token_valid", self.token_valid),
            format!("\"last_error_class\":{last_error}"),
            current_url,
        )
    }

    /// The status document's `relay_advertised` section — the management
    /// ADVERTISEMENT (`advertised` + `advertised_urls`), deliberately OUT of
    /// the frozen `relay` runtime object: advertisement and usage must not
    /// be readable as each other. URLs only — never token material.
    pub fn advertised_to_json(&self) -> String {
        let urls = self
            .advertised_urls
            .iter()
            .map(|u| format!("\"{u}\""))
            .collect::<Vec<_>>()
            .join(",");
        format!("{{\"advertised\":{},\"advertised_urls\":[{urls}]}}", self.advertised)
    }
}

// ---------------------------------------------------------------------------
// sync policy (injected backoff / clock / rng)
// ---------------------------------------------------------------------------

/// Injectable sync policy handed to [`crate::sync::SyncSession::with_policy`].
/// Production: upstream stream backoff preset + OS randomness + monotonic
/// clock (`crate::backoff` module docs). Tests inject short deterministic
/// policies.
pub struct SyncPolicy {
    pub backoff: ExponentialBackoff,
    pub rng: Box<dyn Rng + Send>,
    pub clock: Box<dyn Clock + Send>,
}

impl SyncPolicy {
    /// Upstream-shaped production policy.
    pub fn production() -> Self {
        SyncPolicy {
            backoff: ExponentialBackoff::upstream_stream_default(),
            rng: Box::new(OsRandom),
            clock: Box::new(MonotonicClock),
        }
    }
}

// ---------------------------------------------------------------------------
// N5d: real signal link (netbird_config.signal → SignalSession worker)
// ---------------------------------------------------------------------------

/// Per-spawn static material for the signal link (N5d). Production start
/// paths build it from the parsed [`ConnectorConfig`]; host tests pass
/// `None` and simply run without a signal link.
#[derive(Clone)]
pub struct SignalMaterial {
    pub transport: GrpcTransport,
    pub keys: EnvelopeKeyPair,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
}

/// signal 通道状态快照（`connector_status()` 的 `signal` 字段）。只有
/// 注册态 / 重连计数 / 错误分类——无消息文本（凭据纪律）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalLinkStatus {
    /// `ConnectStream` 当前已注册（`Registered` 事件置真，`Broken`/
    /// worker 结束置假）。
    pub registered: bool,
    /// 流断开重连次数（初始注册不计；`crate::signal` 诊断口径）。
    pub reconnects: u64,
    pub last_error: Option<ErrorClass>,
}

impl Default for SignalLinkStatus {
    fn default() -> Self {
        SignalLinkStatus { registered: false, reconnects: 0, last_error: None }
    }
}

impl SignalLinkStatus {
    fn to_json(&self) -> String {
        format!(
            "{{{},{},{}}}",
            jbool("registered", self.registered),
            jnum("reconnects", self.reconnects),
            format!(
                "\"last_error\":{}",
                self.last_error
                    .as_ref()
                    .map(ErrorClass::to_json)
                    .unwrap_or_else(|| "null".to_string())
            ),
        )
    }
}

/// `netbird_config.signal` URI → gRPC endpoint + transport。
///
/// 上游 `connectToSignal`（`client/internal/connect.go:715-731`）按
/// `HostConfig.protocol == HTTPS` 决定 TLS（L717-721）；本仓网络图只保留
/// `uri`（`crate::network_map`，上游 engine.go:1185 注 "todo update
/// signal"，protocol 字段未进模型）。因此：显式 scheme 按 scheme；
/// 裸 `host:port`（线上形态，如 `signal.netbird.io:10000`）**继承
/// management 传输的安全等级**——两者共用同一注入 CA（无系统根存储）。
fn derive_signal_endpoint(
    uri: &str,
    mgmt: &GrpcTransport,
) -> Result<(String, GrpcTransport), ConfigError> {
    let bad = |reason: &'static str| {
        ConfigError::Field { field: "signal", reason: reason.into() }
    };
    if let Some(rest) = uri.strip_prefix("https://") {
        if rest.is_empty() {
            return Err(bad("empty https authority"));
        }
        match mgmt {
            GrpcTransport::Tls(_) => Ok((uri.to_string(), mgmt.clone())),
            GrpcTransport::Plaintext => Err(bad(
                "https:// signal uri requires TLS material (injected CA), but management is plaintext",
            )),
        }
    } else if let Some(rest) = uri.strip_prefix("http://") {
        if rest.is_empty() {
            return Err(bad("empty http authority"));
        }
        Ok((uri.to_string(), GrpcTransport::Plaintext))
    } else if uri.is_empty() {
        Err(bad("empty uri"))
    } else {
        // bare host:port → inherit the management transport's security level
        match mgmt {
            GrpcTransport::Tls(_) => Ok((format!("https://{uri}"), mgmt.clone())),
            GrpcTransport::Plaintext => Ok((format!("http://{uri}"), GrpcTransport::Plaintext)),
        }
    }
}

/// The HOST part of a [`derive_signal_endpoint`] result, with the scheme,
/// port and a single trailing dot stripped — upstream `signalHostname`
/// (`shared/signal/client/auth.go:68-79`, which parses the URI in the same
/// way). The value is then normalized (lower-case, IP canonical form) once by
/// [`crate::signal::SignalAuth::new`].
fn signal_host_from_endpoint(endpoint: &str) -> &str {
    let authority = endpoint
        .strip_prefix("https://")
        .or_else(|| endpoint.strip_prefix("http://"))
        .unwrap_or(endpoint);
    // a path/query never participates in the dialed hostname
    let authority = authority.split('/').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        // bracketed IPv6 literal: the address is INSIDE the brackets
        rest.split(']').next().unwrap_or(rest)
    } else {
        // host:port → host (an unbracketed value has at most one colon that
        // separates the port; a bare IPv6 must be bracketed in a URI)
        match authority.rsplit_once(':') {
            Some((host, _port)) => host,
            None => authority,
        }
    };
    host.strip_suffix('.').unwrap_or(host)
}

/// L3: build the Signal peer-auth handler for this link. `None` = the
/// peer-auth switch is off (no identity key in the start config), so legacy
/// RPCs are untouched. An EMPTY token still builds the handler: Management
/// pushes the token later, and the handler must exist first so that push can
/// re-register the stream (upstream `UpdateAuthToken`, grpc.go:195-211).
///
/// The token is run through [`classify_signal_auth_token`] FIRST (blocker B):
/// only the VALID form (141 bytes, `algo == 2`) is installed.
fn signal_auth_for_link(
    key: Option<&crate::peer_auth::PeerAuthKey>,
    token: &[u8],
    endpoint: &str,
) -> Result<Option<Arc<crate::signal::SignalAuth>>, crate::signal::SignalAuthError> {
    let Some(key) = key else {
        return Ok(None);
    };
    let token = match classify_signal_auth_token(token) {
        SignalTokenClass::Valid => token,
        SignalTokenClass::Missing => &[],
        SignalTokenClass::Invalid => {
            hilog::emit(&signal_auth_invalid_line(token.len()));
            &[]
        }
    };
    let auth =
        crate::signal::SignalAuth::new(token, key.clone(), signal_host_from_endpoint(endpoint))?;
    Ok(Some(Arc::new(auth)))
}

/// L3 credential classification (T0 review §2, blocker B). The Management
/// `authToken` has exactly three fates at the ONE shared entrance (login
/// `remember_login_signal` and Sync `apply_update` both call
/// [`SignalRuntime::set_auth_token`]):
///
/// - [`SignalTokenClass::Missing`] — empty ⇒ pure legacy: no auth metadata at
///   all, exactly the pre-peer-auth RPC shape.
/// - [`SignalTokenClass::Valid`] — parses as [`crate::relay::BoundAuthToken`]
///   (141 bytes, `algo == 2`, the one client-side check the L4 relay gate
///   performs) ⇒ installed and signed into the 4 metadata.
/// - [`SignalTokenClass::Invalid`] — anything else. It is NOT installed and a
///   RECOVERABLE error is logged with a fixed text (length only, never bytes):
///   the release build is `panic = "abort"`, so an over-long token must never
///   reach an assertion. The client does NOT silently fall back to legacy: it
///   simply presents no proof, the server decides, and a peer-auth-REQUIRED
///   Signal answers `Auth{16}` through the existing
///   [`note_peer_auth_rejection`] diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignalTokenClass {
    Missing,
    Valid,
    Invalid,
}

fn classify_signal_auth_token(token: &[u8]) -> SignalTokenClass {
    if token.is_empty() {
        return SignalTokenClass::Missing;
    }
    if crate::relay::BoundAuthToken::from_bytes(token).is_ok() {
        return SignalTokenClass::Valid;
    }
    SignalTokenClass::Invalid
}

/// The FIXED diagnostic for an unusable bound token: length only, never any
/// token byte. Matches the review's required text.
fn signal_auth_invalid_line(len: usize) -> String {
    format!("connector: signal auth token invalid (len={len}) — peer auth paused")
}

/// signal link 的静态启动材料（spawn 时一次性注入 [`SignalRuntime`]）。
struct SignalLinkMaterials {
    runtime: tokio::runtime::Handle,
    transport: GrpcTransport,
    connect_timeout: Duration,
    request_timeout: Duration,
    keys: EnvelopeKeyPair,
    /// 受保护 signal socket 源——壳侧经 `connector_signal_socket_feed`
    /// 补给；空源 → 每次拨号 fail-closed（绝无未保护回退）。
    sockets: Arc<ProtectedSocketFdSource>,
    /// L3: peer-auth identity key. `Some` exactly when the peer-auth switch is
    /// on (the start seams copy it from the config only then), so this field
    /// is also the "enabled" predicate for the Signal proof.
    auth_key: Option<crate::peer_auth::PeerAuthKey>,
}

/// 连接器持有的真实 signal 链路（N5d）：惰性启动（`netbird_config.signal`
/// URI 与壳侧 `connect_addr` 都到位后），收帧路由进 per-peer ICE 编排，
/// 事件落 [`SignalLinkStatus`]。适配器（exchange）与出帧队列在构造时
/// 一次性建立并交给编排 seam——同一实例贯穿 send 侧与 worker 侧。
struct SignalRuntime {
    materials: std::sync::OnceLock<SignalLinkMaterials>,
    orch: std::sync::OnceLock<Arc<Mutex<PeerIceOrchestrator>>>,
    /// 最近一次 sync 看到的 signal URI（首次非空生效；上游 engine.go:1185
    /// "todo update signal"——运行中变更不支持，如实记录）。
    uri: Mutex<Option<String>>,
    /// L2：最近一次 netbird-config 带来的绑定 `authToken`（空 = 无）。只
    /// 携带、不消费——L3 从这里读出 token 注入 Signal 的 4 个 metadata 并签
    /// proof。开关关闭时本字段恒为空（connector 不转发）。
    auth_token: Mutex<Vec<u8>>,
    /// L3: the Signal proof handler, built once URI + key are known (the token
    /// may still be empty and arrive later). Shared with the signal session so
    /// a token appearance/withdrawal can re-register the stream; `None` = the
    /// switch is off or the link was never started.
    auth: Mutex<Option<Arc<crate::signal::SignalAuth>>>,
    /// 壳侧首次 feed 的已解析地址（先到先得，与 management 的固定
    /// connect_addr 同约定；后续 feed 只补给 fd）。
    connect_addr: Mutex<Option<SocketAddr>>,
    /// 运行中的 worker 任务句柄（stop 时 abort）。
    link: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 编排 seam 持有的同一适配器（registered 闸的真源）。
    exchange: Arc<RealSignalExchange>,
    /// 出帧队列接收端（maybe_start 时交给 worker；已取走即已启动）。
    outbox: Arc<tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<SignalOutgoing>>>,
    state: Arc<Mutex<SignalLinkStatus>>,
    /// N13-D3: the connector's per-peer advertised-relay map
    /// ([`ConnectorShared::relay_ads`]) — the receive path records every
    /// OFFER/ANSWER `relayServerAddress` here, and the relay carrier reads
    /// the SAME map for its per-peer relay-server choice.
    ads: Arc<Mutex<HashMap<String, String>>>,
    /// N13-D4: the connector's relay-carrier slot — the receive path calls
    /// [`RelayCarrier::request_lane`] on it for every OFFER/ANSWER it routes
    /// (the upstream `WorkerRelay.OnNewOffer` trigger, worker_relay.go:44-90).
    /// The slot is shared with the connector because the signal runtime is
    /// built before the carrier exists; `None` (carrier never armed) makes the
    /// trigger a no-op — exactly upstream's "no relay conn listener".
    carrier: Arc<std::sync::OnceLock<std::sync::Arc<RelayCarrier>>>,
}

impl SignalRuntime {
    fn new(
        materials: SignalLinkMaterials,
        exchange: Arc<RealSignalExchange>,
        outbox: tokio::sync::mpsc::UnboundedReceiver<SignalOutgoing>,
        ads: Arc<Mutex<HashMap<String, String>>>,
        carrier: Arc<std::sync::OnceLock<std::sync::Arc<RelayCarrier>>>,
    ) -> Self {
        SignalRuntime {
            materials: {
                let m = std::sync::OnceLock::new();
                let _ = m.set(materials);
                m
            },
            orch: std::sync::OnceLock::new(),
            uri: Mutex::new(None),
            auth_token: Mutex::new(Vec::new()),
            auth: Mutex::new(None),
            connect_addr: Mutex::new(None),
            link: Mutex::new(None),
            exchange,
            outbox: Arc::new(tokio::sync::Mutex::new(outbox)),
            state: Arc::new(Mutex::new(SignalLinkStatus::default())),
            ads,
            carrier,
        }
    }

    fn record(&self, f: impl FnOnce(&mut SignalLinkStatus)) {
        let mut g = self.state.lock_poison();
        f(&mut g);
    }

    fn status(&self) -> SignalLinkStatus {
        let registered = self.exchange.is_registered();
        let g = self.state.lock_poison();
        SignalLinkStatus { registered, ..g.clone() }
    }

    /// sync 带来 signal URI：记录（首次非空生效）。
    fn set_uri(&self, uri: &str) {
        let mut g = self.uri.lock_poison();
        if g.is_none() {
            *g = Some(uri.to_string());
        }
    }

    /// L2: 记录/撤回绑定 token（空切片 = 撤回）。L3 读
    /// [`SignalRuntime::auth_token`] 使用。
    ///
    /// Blocker B: the value is classified HERE (the one entrance both the
    /// login and the Sync delivery paths use). An ill-shaped or over-long
    /// token is NOT installed — the installed credential becomes empty (a
    /// withdrawal, so an already-registered stream re-registers without a
    /// stale proof) and a recoverable fixed-text diagnostic is logged.
    fn set_auth_token(&self, token: &[u8]) {
        let token: &[u8] = match classify_signal_auth_token(token) {
            SignalTokenClass::Valid => token,
            SignalTokenClass::Missing => &[],
            SignalTokenClass::Invalid => {
                hilog::emit(&signal_auth_invalid_line(token.len()));
                &[]
            }
        };
        {
            let mut g = self.auth_token.lock_poison();
            if g.as_slice() == token {
                return;
            }
            g.clear();
            g.extend_from_slice(token);
        }
        // L3: an already-running link sees the token transition through the
        // shared handler, whose watch generation makes the session re-register
        // (appearance/withdrawal only — a same-shape refresh does not churn).
        if let Some(auth) = self.auth.lock_poison().as_ref() {
            let _ = auth.set_token(token);
        }
    }

    /// 壳侧 feed 的已解析地址（首次生效）。
    fn set_connect_addr(&self, addr: SocketAddr) {
        *self.connect_addr.lock_poison() = Some(addr);
    }

    /// URI 与 connect_addr 齐备且尚未启动 → 启动 worker（幂等）。返回
    /// 是否真的启动了。
    fn maybe_start(&self) -> bool {
        let (Some(materials), Some(orch)) = (self.materials.get(), self.orch.get()) else {
            return false;
        };
        let (Some(uri), Some(addr)) = (
            self.uri.lock_poison().clone(),
            self.connect_addr.lock_poison().as_ref().copied(),
        ) else {
            return false; // 前置未齐：URI 来自 sync，addr 来自壳侧 feed
        };
        let mut link = self.link.lock_poison();
        if link.is_some() {
            return false;
        }
        let rx = self.outbox.clone();
        // endpoint 派生失败（如 https URI 但无 TLS 材料）→ 显式失败，不启动
        let (endpoint, transport) = match derive_signal_endpoint(&uri, &materials.transport) {
            Ok(t) => t,
            Err(e) => {
                self.record(|s| {
                    s.last_error = Some(ErrorClass::Parse);
                });
                hilog::emit(&format!(
                    "connector: signal link NOT started (parse class: {})",
                    e
                ));
                return false;
            }
        };
        // L3: the Signal proof handler is built once the dialed HOST is known
        // (the token may still be empty — Management pushes it later, and the
        // handler must already exist so that push can re-register the stream).
        // An IDN host is converted to its punycode A-label by the shared rule
        // (upstream `NormalizeHostname`); a host IDNA itself rejects stays an
        // explicit parse-class failure — silently registering as legacy would
        // be fatal against a peer-auth-required Signal.
        let auth = {
            let token = self.auth_token.lock_poison();
            match signal_auth_for_link(materials.auth_key.as_ref(), &token, &endpoint) {
                Ok(auth) => {
                    *self.auth.lock_poison() = auth.clone();
                    auth
                }
                Err(e) => {
                    self.record(|s| {
                        s.last_error = Some(ErrorClass::Parse);
                    });
                    hilog::emit(&format!(
                        "connector: signal link NOT started (parse class: {e})"
                    ));
                    return false;
                }
            }
        };
        let state = self.state.clone();
        let orch_cb = orch.clone();
        let ads_cb = self.ads.clone();
        let carrier_cb = self.carrier.clone();
        let on_event: Arc<dyn Fn(SignalLinkEvent) + Send + Sync> = Arc::new(move |ev| match ev {
            SignalLinkEvent::DialFailed(_) => {
                // 初始受保护拨号失败：fail-closed，记录分类后由 worker 退避重试
                state.lock_poison().last_error = Some(ErrorClass::Network);
                hilog::emit("connector: signal protected dial failed (network), will retry");
            }
            SignalLinkEvent::Registered => {
                orch_cb.lock_poison().set_signal_ready(true);
                hilog::emit("connector: signal stream registered (ice initiation armed)");
            }
            SignalLinkEvent::Message(m) => {
                route_signal_message(&orch_cb, &ads_cb, carrier_cb.get(), &m)
            }
            SignalLinkEvent::Malformed => {
                // 帧级失败已上报、流保持（crate::signal；grpc.go:600-602）
                hilog::emit("connector: signal malformed frame (stream stays up)");
            }
            SignalLinkEvent::Broken(_) => {
                let mut g = state.lock_poison();
                g.reconnects += 1;
                g.last_error = Some(ErrorClass::Network);
                drop(g);
                orch_cb.lock_poison().set_signal_ready(false);
                hilog::emit("connector: signal stream broken (backoff, will re-register)");
            }
            SignalLinkEvent::Ended(result) => {
                if let Err(e) = result {
                    state.lock_poison().last_error = Some(ErrorClass::from_management(&e));
                }
                orch_cb.lock_poison().set_signal_ready(false);
                hilog::emit("connector: signal worker ended");
            }
        });
        let handle = spawn_signal_link_shared(
            materials.runtime.clone(),
            SignalLinkConfig {
                endpoint,
                transport,
                connect_timeout: materials.connect_timeout,
                request_timeout: materials.request_timeout,
                keys: materials.keys.clone(),
                sockets: materials.sockets.clone(),
                connect_addr: addr,
                auth,
            },
            self.exchange.clone(),
            rx,
            on_event,
        );
        *link = Some(handle);
        hilog::emit("connector: signal link started (real SignalSession worker)");
        true
    }

    /// connector stop：abort worker、放掉注册态。幂等。
    fn shutdown(&self) {
        if let Some(h) = self.link.lock_poison().take() {
            // abort 路径跳过 worker 的收尾（Ended 事件），这里补齐注册态
            self.exchange.mark_unregistered();
            h.abort();
        }
        self.record(|s| s.registered = false);
    }
}

/// 收帧路由（N5d 核心规则）：`from_key` = 发送方 WG 公钥（信封
/// `EncryptedMessage.key`，grpc.go:414-431），与网络图 peer 的
/// `wg_pub_key` 同一身份域——`PeerIceOrchestrator::handle_signal` 正是按
/// 该键匹配 peer（engine.go:2043-2045 按消息 key 找 peerConn 的同型；
/// 未知 key 由编排层丢弃并计数）。HEARTBEAT/MODE/GO_IDLE 与 ICE 无关
/// （engine.go:2036-2040 心跳短路；GO_IDLE 走 connMgr，非本增量）。
fn route_signal_message(
    orch: &Mutex<PeerIceOrchestrator>,
    ads: &Mutex<HashMap<String, String>>,
    carrier: Option<&std::sync::Arc<RelayCarrier>>,
    m: &SignalMessage,
) {
    use crate::signal::proto::body::Type;
    let kind = match m.kind {
        Type::Offer => PeerSignalKind::Offer,
        Type::Answer => PeerSignalKind::Answer,
        Type::Candidate => PeerSignalKind::Candidate,
        _ => return,
    };
    // N13-D3 ordering: the advertisement is recorded BEFORE the frame reaches
    // the ICE orchestrator. Upstream stamps `relayServerAddress` into every
    // OFFER and ANSWER (handshaker.go:211,218) and a receiver opens its relay
    // lane toward us on the strength of a non-empty value
    // (worker_relay.go:122-127 → :69); CANDIDATE/HEARTBEAT frames never carry
    // it. Recording first means the lane-decision input can never lag the
    // frame that announced it.
    //
    // N13-D4 (upstream alignment): the SAME frame is the lane-open trigger.
    // Upstream's `WorkerRelay.OnNewOffer` is wired as the handshaker's relay
    // listener (conn.go:258) and therefore fires on a received OFFER *or*
    // ANSWER (handshaker.go:127-151) — never on a map update, never on a
    // timer (worker_relay.go:44-90: on error it logs and returns). This call
    // is what makes a lane open; the carrier's pump consumes the request
    // (single-flight per peer, reuse when a lane is already up, coalesced
    // while an open is in flight — see `spawn_requested_lanes`). No request
    // is made for CANDIDATE frames: upstream's listener never sees them, and
    // a key outside the lane universe is refused by `request_lane` itself.
    if matches!(kind, PeerSignalKind::Offer | PeerSignalKind::Answer) {
        let advertised = m.relay_server_address.as_deref().map(str::trim).filter(|u| !u.is_empty());
        if let Some(url) = advertised {
            let previous = ads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(m.from_key.clone(), url.to_string());
            if previous.as_deref() != Some(url) {
                hilog::emit(&format!(
                    "connector: relay advertisement recorded|peer={}|url={}",
                    crate::relay::PeerId::from_wg_pubkey_string(&m.from_key),
                    url
                ));
            }
        }
        if let Some(carrier) = carrier {
            // Upstream `WorkerRelay.OnNewOffer` (worker_relay.go:47-53) records
            // the remote's relay support on EVERY received OFFER/ANSWER —
            // true with a relay address, false without — and the ICE guard
            // classifies on that fact (`conn.go:849`). Recorded BEFORE the
            // lane request, in the same upstream entry point.
            carrier.note_remote_relay_support(&m.from_key, advertised.is_some());
            carrier.request_lane(&m.from_key);
        }
    }
    let now = crate::sys::mono_ms();
    // Frame-level diagnostics: everything else about a stalled negotiation is
    // silent (device run 5: both sides looped on negotiation-start-timeout
    // with unknown_signal=0, so "were frames routed at all?" was unanswerable).
    hilog::emit(&format!(
        "connector: signal frame routed (kind={})",
        match kind {
            PeerSignalKind::Offer => "offer",
            PeerSignalKind::Answer => "answer",
            PeerSignalKind::Candidate => "candidate",
        }
    ));
    let mut guard = orch.lock_poison();
    if let Err(e) = guard.handle_signal_with_session_id(
        &m.from_key,
        kind,
        &m.payload,
        m.session_id.as_deref(),
        now,
    ) {
        if kind == PeerSignalKind::Candidate {
            let fields: Vec<&str> = m.payload.split_whitespace().take(9).collect();
            let candidate_type = match fields.get(7).copied() {
                Some("host") => "host", Some("srflx") => "srflx",
                Some("prflx") => "prflx", Some("relay") => "relay", _ => "unknown",
            };
            let transport = match fields.get(2).map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("udp") => "udp", Some("tcp") => "tcp", _ => "unknown",
            };
            let family = match fields.get(4).and_then(|s| s.parse::<std::net::IpAddr>().ok()) {
                Some(std::net::IpAddr::V4(_)) => "ipv4",
                Some(std::net::IpAddr::V6(_)) => "ipv6",
                None => "unknown",
            };
            let reason = match &e {
                ManagementError::Parse(text) => text.strip_prefix("candidate:")
                    .and_then(|s| s.split_once(' ')).map(|(token, _)| token)
                    .filter(|s| matches!(*s, "missing-prefix" | "empty" | "bad-field" |
                        "short" | "transport" | "address" | "port" | "no-typ" |
                        "no-type" | "type" | "raddr" | "rport" | "related-pair"))
                    .unwrap_or("unknown"),
                _ => "unknown",
            };
            hilog::emit(&format!(
                "connector: candidate rejected|reason={reason}|type={candidate_type}|transport={transport}|family={family}|peer={}",
                m.from_key.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect::<String>()
            ));
        } else {
            hilog::emit(&format!(
                "connector: signal frame rejected ({})|peer={}",
                ErrorClass::from_management(&e).as_str(), m.from_key.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect::<String>()
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// the connector handle
// ---------------------------------------------------------------------------

/// Everything the connection worker needs (owned `Arc`s and clones; no
/// borrowing of the handle).
struct WorkerDeps {
    shared: Arc<ConnectorShared>,
    factory: Arc<dyn ManagementFactory>,
    wg: Arc<dyn WgPeerApplier>,
    host: Arc<dyn ConfigApplier>,
    secrets: ConnectorSecrets,
    meta: PeerMeta,
    policy_backoff: ExponentialBackoff,
    sync_backoff: ExponentialBackoff,
    sync_rng: Box<dyn Rng + Send>,
    sync_clock: Box<dyn Clock + Send>,
}

/// `connector_stop()` outcome (also rendered into JSON).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopOutcome {
    pub already_stopped: bool,
    pub state: ConnState,
}

/// A started connector: owns the connection worker task and exposes
/// `status()` / `stop()`. `stop()` is idempotent; a stopped (or
/// fatal-failed) slot is replaced by the next `connector_start`.
pub struct ConnectorHandle {
    shared: Arc<ConnectorShared>,
    wg: Arc<dyn WgPeerApplier>,
    host: Arc<dyn ConfigApplier>,
    /// Network-change generation watched by the management worker.
    network_change: tokio::sync::watch::Sender<u64>,
    /// 006: this handle's START GENERATION — the value of the process-global
    /// successful-start counter taken at spawn, so two starts in one process
    /// never share it. It is an IDENTITY, not a resource measure: it is NOT a
    /// live task/thread count and `generation - 1` says nothing about what is
    /// still running (see [`connector_resource_status_json`]).
    generation: u64,
    management_factory: Arc<dyn ManagementFactory>,
    /// Latest logged-in management client. Held for the N2 A-trigger M
    /// column ([`ConnectorATrigger::management_round_trip`], frozen design
    /// §4 M: ONE `GetServerKey` on the SAME tonic channel the Sync stream
    /// runs over) and for the EXPLICIT user logout
    /// ([`ConnectorHandle::logout_json`]). NEVER consumed by `stop()` —
    /// stopping a connection is not deregistration.
    logout_slot: Arc<Mutex<Option<ManagementGrpcClient>>>,
    stop_flag: Arc<AtomicBool>,
    /// N3-7: the protected-socket source behind the management factory, when
    /// the connector was started through `connector_start_with_socket`.
    /// `connector_socket_feed` resupplies it across the NAPI boundary.
    socket_source: Option<Arc<ProtectedSocketFdSource>>,
    /// N5c: the protected-UDP source behind the ICE orchestrator. `None` =
    /// caller-supplied orchestrator (tests).
    ///
    /// STAGE 4 (official-alignment §2.7): the DEVICE shell no longer feeds it —
    /// the ICE plane takes no per-session socket, and the ONE shared mux is
    /// armed over the WG outer socket (`connector_ice_mux_arm`). The source stays
    /// as the protected-DNS resolver for STUN hostnames and as the HOST
    /// harness's mux supply (`host_sockets::feed_ice`).
    ice_sockets: Option<Arc<crate::ice::ProtectedUdpFdSource>>,
    /// STAGE 2/3: the ONE shared mux slot the orchestrator reads. The shell
    /// arms it OVER the WG device's own protected socket (`connector_ice_mux_arm`
    /// → `arm_mux_from_wg_socket`); host/test paths let the orchestrator build it
    /// from `ice_sockets` (or arm it explicitly). `None` = caller-supplied
    /// orchestrator without a mux slot (tests).
    ice_mux: Option<crate::peer_conn::IceMuxSlot>,
    /// N5d: the protected signal-socket source behind the signal link
    /// (resupply handle for `connector_signal_socket_feed`). `None` = no
    /// signal material provided (host-test construction).
    signal_sockets: Option<Arc<ProtectedSocketFdSource>>,
    /// N7: the production WG data-plane seam when the connector was started
    /// with one (feed handles + the pump owner). `None` = a host-injected
    /// seam (registry / direct device applier — tests).
    wg_feed: Option<Arc<crate::wg_device::WgDeviceFeed>>,
    /// N5c: per-peer ICE orchestrator (status/stop surface).
    ice: Arc<Mutex<PeerIceOrchestrator>>,
    /// N2-H (design §4.0 management row): the shell-resolved address every
    /// protected management dial connects to ([`ManagementFactory::dial_address`]),
    /// captured at spawn. `None` = no fixed dial address (unprotected dev
    /// dial). INTERNAL only — the device collector reads it through
    /// [`core_freeze_inputs`]; the public status/network documents keep their
    /// frozen shape (§5.2).
    management_dial: Option<SocketAddr>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    runtime: tokio::runtime::Handle,
}

impl core::fmt::Debug for ConnectorHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // stable, secret-free shape (the handle holds no secret material)
        f.debug_struct("ConnectorHandle")
            .field("state", &self.shared.state().as_str())
            .field("running", &self.shared.is_running())
            .finish()
    }
}

impl ConnectorHandle {
    /// Build deps + spawn the connection worker on
    /// `runtime`. Returns immediately; progress is observed via `status()`.
    /// N3-7: `force_default_route` arms the default-route gate override;
    /// `socket_source` (when set) is the resupply handle for
    /// `connector_socket_feed`. N5c: `ice = None` builds the production
    /// orchestrator (SystemInterfaces + a fresh protected-UDP source that
    /// resolves STUN hostnames through the protected DNS supply, and on the
    /// HOST supplies the ONE shared mux) plus the same WG seam, and starts the
    /// injected-clock pump thread; tests may inject a fully-stubbed
    /// orchestrator instead. N5d: `signal_material = Some(..)` attaches the
    /// real signal runtime — the ICE orchestrator's send seam becomes a
    /// [`crate::peer_conn::RealSignalExchange`] and the link starts once
    /// `netbird_config.signal` (sync) and the shell-fed connect address are
    /// both present; `None` keeps the link absent (tests). N7:
    /// `wg_feed = Some(feed)` marks the PRODUCTION device-backed seam: the
    /// handle stores the feed (resupply surface for the `connector_*_feed`
    /// NAPI entries) and spawns the data-plane pump thread on the stop
    /// flag. Tests injecting other seams pass `None`.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        runtime: tokio::runtime::Handle,
        factory: Arc<dyn ManagementFactory>,
        wg: Arc<dyn WgPeerApplier>,
        host: Arc<dyn ConfigApplier>,
        secrets: ConnectorSecrets,
        meta: PeerMeta,
        policy_backoff: ExponentialBackoff,
        sync_policy: SyncPolicy,
        force_default_route: bool,
        socket_source: Option<Arc<ProtectedSocketFdSource>>,
        ice: Option<Arc<Mutex<PeerIceOrchestrator>>>,
        signal_material: Option<SignalMaterial>,
        wg_feed: Option<Arc<crate::wg_device::WgDeviceFeed>>,
        ice_tuning: HostIceTuning,
    ) -> Arc<ConnectorHandle> {
        // N13-D1: the pre-existing signature keeps the hard default — NO
        // relay client (relay_enabled=false; the T0 Q3/D2 rationale is on
        // [`ConnectorConfig::relay_enabled`]). Opt-in via
        // [`ConnectorHandle::spawn_with_relay`].
        Self::spawn_with_relay(
            runtime,
            factory,
            wg,
            host,
            secrets,
            meta,
            policy_backoff,
            sync_policy,
            force_default_route,
            socket_source,
            ice,
            signal_material,
            wg_feed,
            ice_tuning,
            false,
            None,
        )
    }

    /// [`ConnectorHandle::spawn`] plus the N13-D1 relay opt-in:
    /// `relay_enabled=true` starts/updates a [`crate::relay_client::RelayClient`]
    /// from every Sync's `NetbirdConfig.relay` (lifecycle in
    /// [`ConnectorShared::relay_apply`]), tears it down on stop/worker end
    /// (no orphan outbound relay connection), and feeds the two-path
    /// readiness rule. `relay_attach.wg_pubkey_b64` is the LOCAL peer's
    /// WireGuard public key (base64) — the relay peerID source (relay spec
    /// §3.2).
    ///
    /// No startup route selection (default all-selected) — the start seams use
    /// [`ConnectorHandle::spawn_with_relay_selected`]; existing callers keep
    /// their exact behavior.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_relay(
        runtime: tokio::runtime::Handle,
        factory: Arc<dyn ManagementFactory>,
        wg: Arc<dyn WgPeerApplier>,
        host: Arc<dyn ConfigApplier>,
        secrets: ConnectorSecrets,
        meta: PeerMeta,
        policy_backoff: ExponentialBackoff,
        sync_policy: SyncPolicy,
        force_default_route: bool,
        socket_source: Option<Arc<ProtectedSocketFdSource>>,
        ice: Option<Arc<Mutex<PeerIceOrchestrator>>>,
        signal_material: Option<SignalMaterial>,
        wg_feed: Option<Arc<crate::wg_device::WgDeviceFeed>>,
        ice_tuning: HostIceTuning,
        relay_enabled: bool,
        relay_attach: Option<RelayAttach>,
    ) -> Arc<ConnectorHandle> {
        Self::spawn_with_relay_selected(
            runtime,
            factory,
            wg,
            host,
            secrets,
            meta,
            policy_backoff,
            sync_policy,
            force_default_route,
            socket_source,
            ice,
            signal_material,
            wg_feed,
            ice_tuning,
            relay_enabled,
            relay_attach,
            // 无证书存储（S2 的默认：没配置就是不签，等价上游零配置移动端）。
            None,
            RouteSelector::new(),
        )
    }

    /// [`ConnectorHandle::spawn_with_relay`] plus the generation's startup
    /// route selection (`ConnectorConfig::route_selection`). The
    /// selection was validated with the config and is stored on the connector
    /// BEFORE the worker can run its first Sync; since T0 e15ac it is the START
    /// seed of a state the live setter (`connector_route_selection_set_json`)
    /// may replace at runtime (serialized with the map route pipeline). Not
    /// part of the crate's public surface — only the start seams in this module
    /// call it.
    #[allow(clippy::too_many_arguments)]
    fn spawn_with_relay_selected(
        runtime: tokio::runtime::Handle,
        factory: Arc<dyn ManagementFactory>,
        wg: Arc<dyn WgPeerApplier>,
        host: Arc<dyn ConfigApplier>,
        secrets: ConnectorSecrets,
        meta: PeerMeta,
        policy_backoff: ExponentialBackoff,
        sync_policy: SyncPolicy,
        force_default_route: bool,
        socket_source: Option<Arc<ProtectedSocketFdSource>>,
        ice: Option<Arc<Mutex<PeerIceOrchestrator>>>,
        signal_material: Option<SignalMaterial>,
        wg_feed: Option<Arc<crate::wg_device::WgDeviceFeed>>,
        ice_tuning: HostIceTuning,
        relay_enabled: bool,
        relay_attach: Option<RelayAttach>,
        cert_store_dir: Option<String>,
        route_selection: RouteSelector,
    ) -> Arc<ConnectorHandle> {
        // The flag is authoritative: materials without the opt-in are
        // dropped (the device default keeps EVERY relay seam detached).
        let relay_attach = relay_enabled.then_some(relay_attach).flatten();
        // L2: the peer-auth switch is fixed for the generation (it rides the
        // start config; no live toggle).
        let peer_auth_enabled = secrets.peer_auth_enabled;
        // N2-H: the session's INTERNAL management dial address, read BEFORE
        // the factory is moved into the worker task.
        let management_dial = factory.dial_address();
        // 006: successful-start identity + cumulative start counter. Taken
        // BEFORE anything can fail so a spawn that reaches this line is one
        // start; the counter is process-global and outlives the handle.
        let generation = STARTS_TOTAL.fetch_add(1, Ordering::AcqRel) + 1;
        let shared = Arc::new(ConnectorShared::new_selected_with_peer_auth(
            force_default_route,
            relay_attach,
            route_selection,
            peer_auth_enabled,
            peer_auth_enabled && secrets.peer_auth_key.is_some(),
        ));
        // 证书姿态 S2：配置了 `cert_store_dir` 就只记下目录；目录内容由 S3
        // 在每次 challenge generation 变化时重新枚举（证书轮换无需重启会话）。
        // 这里**不读盘**，不调 `proofs`、不发任何东西（S3）。
        if let Some(dir) = cert_store_dir.as_deref() {
            let _ = shared.cert_store_dir.set(dir.to_string());
        }
        // 证书姿态 S3：proof 签在 peer 的 WG 公钥上（32B）。工厂知道身份密钥；
        // 测试桩不知道 ⇒ 不签名，行为与「没有 store」相同。
        if let Some(wg_pub_key) = factory.wg_pub_key_bytes() {
            let _ = shared.cert_wg_pub_key.set(wg_pub_key);
        }
        // N13-D2: with the opt-in, the carrier orchestrator needs the WG
        // seam + the runtime (used from the sync path when the first relay
        // client starts). Without the opt-in nothing is stored.
        if relay_enabled {
            let _ = shared.relay_wg.set(wg.clone());
            let _ = shared.relay_runtime.set(runtime.clone());
        }
        shared.set_running(true);
        shared.lock().started_at_unix = Some(unix_now());

        // N5c: per-peer ICE orchestrator + pump thread (injected clock:
        // the thread only supplies monotonic ms; the orchestrator itself
        // never reads a wall clock or sleeps). The pump exits on the same
        // stop flag as the worker. N5d: the production build swaps the
        // send seam to the real exchange and attaches the signal runtime
        // (the link itself starts lazily — see apply_update / signal feed).
        let stop_flag = Arc::new(AtomicBool::new(false));
        let mut signal_sockets: Option<Arc<ProtectedSocketFdSource>> = None;
        let socket_supply = socket_source.as_ref().map(|source| {
            let supply = source.socket_supply().unwrap_or_else(|| {
                let supply = Arc::new(crate::socket_supply::SocketSupply::new());
                source.attach_supply(supply.clone(), crate::socket_supply::Purpose::Management);
                supply
            });
            crate::socket_supply::install(supply.clone());
            supply
        });
        if let Some(supply) = socket_supply.as_ref() {
            let _ = shared.dns_supply.set(supply.clone());
        }
        if let Some(feed) = wg_feed.as_ref() {
            let _ = shared.dns_feed.set(feed.clone());
        }
        let ice_sockets: Option<Arc<crate::ice::ProtectedUdpFdSource>>;
        let ice_mux: Option<crate::peer_conn::IceMuxSlot>;
        let ice = match ice {
            Some(orch) => {
                ice_sockets = None;
                ice_mux = None;
                orch
            }
            None => {
                let socks = Arc::new(crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"));
                if let Some(supply) = socket_supply.as_ref() {
                    socks.attach_dns(supply.clone(), runtime.clone());
                }
                let seam: Arc<dyn crate::peer_conn::SignalExchange> =
                    match signal_material.as_ref() {
                        Some(mat) => {
                            // N5d: real link materials — ONE exchange is
                            // created here and shared by the orchestrator
                            // seam (send side) and the worker (queue side).
                            let src = Arc::new(ProtectedSocketFdSource::new_with_fd(-1).expect("empty tcp source"));
                            if let Some(supply) = socket_supply.as_ref() {
                                src.attach_supply(supply.clone(), crate::socket_supply::Purpose::Signal);
                            }
                            signal_sockets = Some(src.clone());
                            let (exchange, rx) = RealSignalExchange::new();
                            let rt = Arc::new(SignalRuntime::new(
                                SignalLinkMaterials {
                                    runtime: runtime.clone(),
                                    transport: mat.transport.clone(),
                                    connect_timeout: mat.connect_timeout,
                                    request_timeout: mat.request_timeout,
                                    keys: mat.keys.clone(),
                                    sockets: src,
                                    // L3: the switch-OFF generation has no key,
                                    // so the signal link stays legacy.
                                    auth_key: secrets.peer_auth_key.clone(),
                                },
                                exchange.clone(),
                                rx,
                                shared.relay_ads.clone(),
                                shared.relay_carrier.clone(),
                            ));
                            let _ = shared.signal.set(rt);
                            exchange
                        }
                        None => Arc::new(LoggingSignalExchange::default()),
                    };
                let orch = Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
                    ifaces: Arc::new(crate::ice::SystemInterfaces),
                    socks: socks.clone(),
                    signal: seam,
                    wg: wg.clone(),
                    tie_breaker: None,
                    // N12a HOST-ONLY tuning: defaults (0/empty) in every
                    // device config = the exact pre-N12a orchestrator.
                    fixed_local_port: (ice_tuning.ice_fixed_port != 0)
                        .then_some(ice_tuning.ice_fixed_port),
                    advertised_candidates: ice_tuning.advertised_candidates.clone(),
                })));
                let _ = shared.ice_sockets.set(socks.clone());
                ice_sockets = Some(socks);
                // STAGE 2: ONE shared ICE mux slot for the whole ICE plane.
                // The shell fills it (protect + feed) on device; host runs arm
                // it lazily from `socks` (see `PeerIceOrchestrator::arm_mux`).
                let mux_slot: crate::peer_conn::IceMuxSlot =
                    std::sync::Arc::new(std::sync::Mutex::new(None));
                orch.lock_poison().set_ice_mux(mux_slot.clone());
                ice_mux = Some(mux_slot);
                // ALIGN guard (0.0.28): the ICE plane's relay input — the SAME
                // bridge the relay carrier produces into (per-peer disconnect
                // events, shared transport state, the remote's relay support).
                orch.lock_poison().set_relay_plane(shared.relay_plane.clone());
                orch
            }
        };
        let _ = shared.ice.set(ice.clone());
        // R3: seed the orchestrator with the LAST availability the shell
        // reported. The shell registers its network observer BEFORE the start
        // leg (`watchPhysicalNetwork` → `startConnectorThenCreate`), so an
        // offline start must not begin from an implicit "network is up". With
        // no report (the default `true`) this is a no-op — it can never turn a
        // normal start offline.
        ice.lock_poison()
            .set_network_available(NETWORK_AVAILABLE.load(Ordering::SeqCst), crate::sys::mono_ms());
        // N5c glare fix: the ICE orchestrator decides controlling/controlled
        // by the official isController rule (public-key comparison). The
        // signal materials ARE the WG keypair (the same `config.keys` whose
        // `public_key_base64()` is the relay peerID), so inject it whenever
        // present — covers both the freshly built and the injected
        // orchestrator, before any session can form.
        if let Some(mat) = signal_material.as_ref() {
            ice.lock_poison().set_local_key(mat.keys.public_key_base64());
        }
        // N5d: the signal runtime routes received frames into the
        // orchestrator — same handle in both branches (injected-orchestrator
        // constructions simply have no signal runtime attached).
        if let Some(rt) = shared.signal.get() {
            let _ = rt.orch.set(ice.clone());
        }
        spawn_ice_pump(ice.clone(), stop_flag.clone());
        // N7: the production data-plane pump (device-backed seam only). The
        // pump exits on the same stop flag; with no device yet it no-ops
        // until the shell feeds both fds.
        if let Some(feed) = wg_feed.as_ref() {
            feed.spawn_data_plane_pump(stop_flag.clone());
        }

        let worker_deps = WorkerDeps {
            shared: shared.clone(),
            factory: factory.clone(),
            wg: wg.clone(),
            host: host.clone(),
            secrets: secrets.clone(),
            meta: meta.clone(),
            policy_backoff: policy_backoff.clone(),
            sync_backoff: sync_policy.backoff,
            sync_rng: sync_policy.rng,
            sync_clock: sync_policy.clock,
        };
        let logout_slot: Arc<Mutex<Option<ManagementGrpcClient>>> = Arc::new(Mutex::new(None));
        // the start transition happens synchronously so the very first
        // status poll already reports `connecting` (no spawn race)
        shared.transition(ConnEvent::Connect);
        let (network_change, network_rx) = tokio::sync::watch::channel(0u64);
        let worker = runtime.spawn(worker_supervisor(worker_deps, logout_slot.clone(), network_rx));

        let worker_factory = factory.clone();

        Arc::new(ConnectorHandle {
            management_factory: worker_factory,
            network_change,
            generation,
            shared,
            wg,
            host,
            logout_slot,
            stop_flag,
            socket_source,
            ice_sockets,
            ice_mux,
            signal_sockets,
            wg_feed,
            ice,
            management_dial,
            worker: Mutex::new(Some(worker)),
            runtime,
        })
    }

    /// The network-change event already ran; update only its resolved dial target.
    pub fn update_management_address(&self, addr: SocketAddr) -> Result<(), &'static str> {
        if !self.is_running() { return Err("connector-stopped"); }
        self.management_factory.update_dial_address(addr);
        if let Some(source) = &self.ice_sockets {
            let servers = self.ice.lock_poison().stuns().to_vec();
            source.refresh_stun_dns(&servers);
        }
        Ok(())
    }

    /// R3（REPORT §6.4；上游 `client/netevents/netevents.go:48-68` +
    /// `client/peer/guard/guard.go:123-125`）：把 OS 的网络可用性交给活的
    /// ICE 编排。**只**影响 guard 的发起时机与 `PartiallyConnected` 的 3 次
    /// 预算——转发路径、会话、DNS、relay 一概不动。返回是否发生了边沿。
    pub fn set_network_available(&self, available: bool) -> bool {
        self.ice
            .lock_poison()
            .set_network_available(available, crate::sys::mono_ms())
    }

    /// R3：显式 host resume 观测（壳层的墙钟 watcher tick-gap > 15 s）。
    /// 只记录（事件计数 + 最近 gap）；恢复动作仍归壳层既有的恢复路径。
    pub fn note_host_resumed(&self, gap_ms: u64) {
        self.ice.lock_poison().note_host_resumed(gap_ms);
    }

    /// Called only after the replacement WG socket has been protected and fed.
    /// Old queued sockets belong to the previous physical network and must not
    /// be used for any new management, signal or ICE dial.
    ///
    /// F3 (v0.0.27 outage REPORT.md §5): a network change NEVER empties the
    /// resolver lists. The pre-F3 shape cleared the shell-fed DNS server list
    /// and the STUN-DNS warming list whenever the caller carried no new
    /// management address (`management_addr.is_none()`), i.e. on EVERY switch
    /// the shell reported with `''` — and the shell could only refill them from
    /// inside a recovery that the same switch's first failed step then aborted,
    /// which left the core unable to resolve anything (the capture's six
    /// `dns:no-physical-server` lines sit exactly in that gap; REPORT.md §2.5,
    /// §3 R3). `ice::refresh_stun_dns` already treats an empty list as a no-op
    /// for the same reason (ice.rs:776); this makes the two halves consistent.
    /// Upstream has no such wipe at all — a network change goes through
    /// `netevents` and never touches the OS resolver (REPORT.md §4.2). The
    /// address parameter still updates the management dial target when the
    /// shell HAS resolved one.
    pub fn physical_network_changed(&self, management_addr: Option<SocketAddr>) -> Result<(), &'static str> {
        if !self.is_running() { return Err("connector-stopped"); }
        dns_lookups().lock_poison().clear();
        if let Some(addr) = management_addr {
            self.management_factory.update_dial_address(addr);
        }
        if let Some(source) = &self.socket_source {
            if let Some(supply) = source.socket_supply() {
                supply.cancel_pending_for_network_change();
            }
            source.clear_pending();
        }
        if let Some(source) = &self.signal_sockets { source.clear_pending(); }
        if let Some(source) = &self.ice_sockets { source.clear_pending(); }
        self.ice.lock_poison().restart_for_network_change(crate::sys::mono_ms());
        if let Some(source) = &self.ice_sockets {
            // The STUN host WARM cache only; the configured STUN URI list lives
            // in the ICE config and is untouched. The live list is always
            // passed: an empty one is a no-op inside `refresh_stun_dns` anyway,
            // and keeping the new network's names warm is the point.
            let servers = self.ice.lock_poison().stuns().to_vec();
            source.refresh_stun_dns(&servers);
        }
        if let Some(rt) = self.shared.signal.get() {
            rt.shutdown();
            *rt.connect_addr.lock_poison() = None;
        }
        // The relay worker owns its reconnect loop. Tear down its old-network
        // session without stopping the worker; its next dial goes through the
        // protected socket supply and its current DNS/network generation.
        if let Some(client) = self.shared.relay_handle() { client.network_changed(); }
        self.network_change.send_modify(|generation| *generation = generation.wrapping_add(1));
        Ok(())
    }

    /// Current status snapshot. N7: refreshes the default-route gate
    /// against LIVE data-plane readiness first, so the snapshot and the
    /// `wg` field always describe reality at read time. N8: the same read
    /// advances the controlled-recreate state (`recreate` field).
    ///
    /// 2026-10-06: `peer_relays` (the ACTUAL per-peer relay lane map) is read
    /// HERE, from the live lane table, and carried into the snapshot — the
    /// carrier's `attached` leaf lock is taken with NO other carrier or shared
    /// lock held (lock-order discipline), before [`ConnectorShared`] is
    /// locked. `None` = no carrier armed.
    pub fn status(&self) -> ConnectorStatus {
        let ice = self.shared.ice_status_sample();
        self.status_with_ice(&ice)
    }

    /// [`ConnectorHandle::status`] with the ICE sub-snapshot ALREADY read:
    /// [`ConnectorHandle::status_json`] needs the same sample for the
    /// `ice_sockets` tail (the freshness marks), and the
    /// frozen `ice`/`ice_peers` fields must describe that very sample.
    fn status_with_ice(&self, ice: &IceStatusSample) -> ConnectorStatus {
        let peer_relays =
            self.shared.relay_carrier.get().map(|carrier| carrier.peer_relays());
        ConnectorStatus::snapshot(&self.shared, self.wg.as_ref(), peer_relays, ice)
    }

    /// The `connector_status()` JSON document.
    pub fn status_json(&self) -> String {
        // 2026-10-09 (ArkTS main-thread freeze fix): ONE non-blocking ICE read
        // ([`ConnectorShared::ice_status_sample`]) supplies the frozen
        // `ice`/`ice_peers` fields. The pre-fix path took the orchestrator lock
        // repeatedly (summary, details, demand) and each acquisition could queue
        // behind the ICE pump's 8–11 s gather, freezing the shell's 5 s status
        // poll.
        let ice = self.shared.ice_status_sample();
        let mut base = self.status_with_ice(&ice).to_json();
        let dns = try_lock_poison(&self.shared.dns)
            .map(|slot| slot.status_json())
            .unwrap_or_else(|| "null".to_string());
        base.pop();
        base.push_str(&format!(",\"dns_runtime\":{dns}}}"));
        // N5c socket-depth observability (HOST-CLI FEED): expose the remaining
        // depth of the protected UDP source so a FEEDER can read the real value.
        // A feeder that only learns the depth from its own feed calls keeps a
        // stale "still queued" reading and stops resupplying exactly when the
        // queue is empty — device run 5 and the host CLI both sat in endless
        // "protected-udp: no-protected-socket" that way. -1 = no source attached.
        // The device shell no longer feeds this queue (stage 4: the ICE plane
        // rides the ONE shared mux over the WG socket), so on device it renders
        // zeros; the count stays because it is the frozen document's own field
        // and it is still the host harness's supply surface.
        let (queued, taken) = match self.shared.ice_sockets.get() {
            Some(s) => (s.pending() as i64, s.taken() as i64),
            None => (-1, -1),
        };
        // 0.0.34 (peer-status lag REPORT §5 F1): the monotonic rendered-state
        // revision is the NEW TAIL of the document — appended AFTER
        // `ice_sockets`, every pre-existing field keeps its position (the
        // a1947b9 tail-append discipline). It is the shell's cheap
        // change-detector: the reader tick and the publish debounce compare it
        // instead of diffing the document.
        with_status_revision(
            &with_ice_sockets_section(&base, queued, taken, ice.stale, ice.age_ms),
            crate::status_events::revision(),
        )
    }

    /// 006: fill the connector-owned half of the resource snapshot with
    /// NON-BLOCKING probes — one leaf at a time, each guard released before
    /// the next leaf is taken, no await anywhere. Deliberately does NOT touch
    /// the WG seam: `WgPeerApplier::dataplane_status()` takes the device's
    /// shared inner lock with a blocking lock (and copies per-peer rows), so
    /// it can contend with the data-plane pump — see the `wg` section note in
    /// [`connector_resource_status_json`].
    fn fill_resource_probe(&self, snap: &mut ResourceSnapshot) {
        // leaf 1: shared state — the state token ONLY (no gate refresh, no
        // side effect; `connector_status()` remains the gate-advancing read).
        snap.state = try_lock_poison(&self.shared.inner).map(|g| g.machine.state().as_str());
        // leaf 2: ICE orchestrator — scalar counts only.
        match self.shared.ice.get() {
            Some(orch) => {
                snap.ice_available = true;
                snap.ice = try_lock_poison(orch).map(|g| g.resource_counts());
            }
            // No orchestrator object at all (unit-test construction): the
            // counts are UNMEASURED, not zero.
            None => snap.ice_available = false,
        }
        // leaf 3: the protected-UDP source. `taken` is an atomic; `pending` is
        // read with the source's own NON-BLOCKING try_lock so a shell feed /
        // gather holding the queue can never stall this diagnostic: a busy
        // queue renders `queued:null` (unknown) while `taken` stays measured.
        match self.shared.ice_sockets.get() {
            Some(source) => {
                snap.ice_sockets_available = true;
                snap.ice_sockets = Some((source.pending_try(), source.taken()));
            }
            // No shell-fed source attached: the queue depth is UNMEASURED
            // (the frozen `ice_sockets` section renders -1 for the same fact).
            None => snap.ice_sockets_available = false,
        }
        // leaf 4..6: the relay carrier's three leaves, taken ONE AT A TIME
        // (each `*_try` releases its guard before returning).
        match self.shared.relay_carrier.get() {
            Some(carrier) => {
                snap.relay_available = true;
                snap.relay_lanes = carrier.lane_count_try();
                snap.relay_pending_opens = carrier.pending_open_count_try();
                snap.relay_foreign = carrier.foreign_count_try();
            }
            // No carrier armed: nothing can be attached, opened or dialed —
            // a KNOWN zero.
            None => {
                snap.relay_available = false;
                snap.relay_lanes = Some(0);
                snap.relay_pending_opens = Some(0);
                snap.relay_foreign = Some(0);
            }
        }
        // leaf 7: the relay slot — the credential FORM only (never the token).
        snap.peer_auth = Some(self.shared.peer_auth_snapshot());
    }

    /// The `connector_network_config()` JSON document (read-only snapshot of
    /// the last applied NetworkMap — the parts the shell applies platform
    /// side; `no-network-map` before the first map). N7: the default-route
    /// gate is re-decided against LIVE data-plane readiness at read time.
    pub fn network_config_json(&self) -> String {
        self.shared.refresh_net_gate(self.wg.as_ref());
        self.shared.network_config_json()
    }

    /// The `connector_routes_json()` document for THIS connector (decision B):
    /// the UNFILTERED advertised route catalog grouped per NetID + the startup
    /// selection. Side-effect-free (plain mutex snapshot) — no gate refresh,
    /// no recreate bookkeeping, no IO.
    fn routes_json(&self) -> String {
        self.shared.routes_json()
    }

    /// Stop the connector: close the Sync stream (worker abort), clear the
    /// data-plane seams. Idempotent: a second call reports `already_stopped`
    /// and does nothing.
    ///
    /// NO management `Logout` is sent on ANY stop path (user disconnect,
    /// automatic fail-closed, extension destroy, reconnect failure): the
    /// Logout RPC deregisters and DELETES the peer server-side (upstream
    /// client/server/server.go), so a stop-time Logout turned automatic
    /// disconnects into device deletion (device audit 2026-10-01: a
    /// fail-closed recreate at 01:34:08 ended with the management System
    /// deleting the peer). Upstream clients call Logout ONLY on the user's
    /// explicit logout — that lives in [`ConnectorHandle::logout_json`].
    pub fn stop(&self) -> StopOutcome {
        let worker = self.worker.lock_poison().take();
        let already = worker.is_none();
        if already {
            return StopOutcome { already_stopped: true, state: self.shared.state() };
        }
        // 006: a REAL stop transition is counted once (an idempotent repeat
        // above returns before this). Cumulative, not a live-resource count.
        STOPS_TOTAL.fetch_add(1, Ordering::AcqRel);
        self.stop_flag.store(true, Ordering::Release);
        self.shared.set_running(false);
        if let Some(h) = worker {
            h.abort();
        }
        self.shared.transition(ConnEvent::Disconnect);
        // cleanup: local registrations and host-applied config go away
        // (the shell snapshot goes with them — nothing applied remains)
        // N5c: ICE sessions too (their dup sockets close exactly once).
        // N5d: the signal worker aborts with the rest.
        if let Some(rt) = self.shared.signal.get() {
            rt.shutdown();
        }
        // N13-D1 撤销清理: the relay client is torn down with the connector —
        // no outbound relay connection may outlive `connector_stop()`
        // (N13 plan §4). Runs even when never started (no-op).
        self.shared.stop_relay();
        self.ice.lock_poison().stop_all();
        // STAGE 3: the ONE shared socket goes with the sessions it served — the
        // mux (and with it its reader thread and its own dup) is released here,
        // after EVERY session has unregistered, so a stopped connector leaves no
        // reader thread and no fd behind. The fd closes exactly once (the mux's
        // own owned dup); the WG device's and the shell's descriptors are theirs.
        self.ice.lock_poison().drop_mux();
        self.wg.clear();
        self.host.clear();
        {
            let mut g = self.shared.lock();
            g.net_config = None;
            g.net_routes_all.clear();
            // decision B: the advertised catalog goes with the applied config
            // — the stop document must not keep offering routes of a session
            // that no longer exists (the NEXT start carries its own selection).
            g.advertised_routes = None;
            // N8: the applied-set bookkeeping goes with the applied config —
            // a fresh start begins with no recreate history
            g.applied_route_set = None;
            g.last_recreate_ms = None;
            g.recreate = RecreateStatus::default();
        }
        // NO Logout here: stopping a connection is not deregistration (see
        // the method doc). The logged-in client stays in `logout_slot` for
        // the N2 A-trigger M column and the explicit `connector_logout()`.
        hilog::emit("connector: stopped");
        StopOutcome { already_stopped: false, state: self.shared.state() }
    }

    /// The `connector_stop()` JSON document (idempotent).
    pub fn stop_json(&self) -> String {
        let outcome = self.stop();
        format!(
            "{{{},{},{}}}",
            jbool("ok", true),
            jbool("already_stopped", outcome.already_stopped),
            jstr("state", outcome.state.as_str()),
        )
    }

    /// The `connector_logout()` JSON document: ONE explicit user logout —
    /// send the management `Logout` RPC on the CURRENT logged-in client
    /// (from `logout_slot`: the same tonic channel the Sync stream runs
    /// over, no new dial, no new stream) and report the sanitized outcome.
    /// This is the ONLY Logout call in the client — `stop()` never logs
    /// out (stopping a connection is not deregistration; see
    /// [`ConnectorHandle::stop`]).
    ///
    /// The client is TAKEN from the slot (one shot): a Logout deletes the
    /// peer server-side, so the channel is spent either way and a repeat
    /// call reports `no-live-management-connection` instead of firing a
    /// second RPC. Bounded by [`EXPLICIT_LOGOUT_WAIT_MS`] even though each
    /// RPC already carries the client-wide `request_timeout` — the caller
    /// (the shell, on its watcher tick) must not be frozen longer.
    ///
    /// `NotFound` counts as success ("peer already gone" — upstream
    /// logoutPeerGone, client/server/server.go:1602-1611). The outcome is
    /// recorded in the status field `logout_ok` (which `stop()` leaves
    /// untouched at `null`).
    pub fn logout_json(&self) -> String {
        let Some(mut client) = self.logout_slot.lock_poison().take() else {
            return format!(
                "{{{},{},{}}}",
                jbool("ok", false),
                jstr("error", "no-live-management-connection"),
                jstr("reason", "login-not-completed-or-already-logged-out"),
            );
        };
        let waited = self.runtime.block_on(async {
            tokio::time::timeout(
                core::time::Duration::from_millis(EXPLICIT_LOGOUT_WAIT_MS),
                client.logout(),
            )
            .await
        });
        let (ok, reason) = match waited {
            Ok(Ok(())) => (true, "ok"),
            // upstream logoutPeerGone: NotFound = the peer is already gone
            // (tonic Code::NotFound = 5 → ManagementError::Request)
            Ok(Err(e))
                if matches!(ErrorClass::from_management(&e), ErrorClass::Request { status: 5 }) =>
            {
                (true, "peer-already-gone")
            }
            Ok(Err(e)) => (false, ErrorClass::from_management(&e).as_str()),
            Err(_) => (false, "timeout"),
        };
        self.shared.set_logout_ok(ok);
        hilog::emit(&format!("connector: explicit logout ok={ok} reason={reason}"));
        format!("{{{},{}}}", jbool("ok", ok), jstr("reason", reason))
    }

    pub fn is_running(&self) -> bool {
        self.shared.is_running()
    }

    /// N13-D1: the relay client handle, when one is running (opt-in +
    /// first relay sync seen). This is the D2 WG-carrier attachment point:
    /// `open_conn`/`send_to_peer`/`recv` pump the WG bind through it once
    /// the relay stream becomes a WG outer carrier. `None` = relay disabled
    /// or no relay sync seen yet.
    pub fn relay_client(&self) -> Option<crate::relay_client::RelayClient> {
        if !self.shared.relay_enabled {
            return None;
        }
        self.shared.relay_handle()
    }

    /// N13-D2: the relay-carrier orchestration counters, when the carrier
    /// is armed (relay enabled + a carrier-capable WG seam + a relay client
    /// started). `None` = relay disabled / no capable seam / not started.
    pub fn relay_carrier_stats(&self) -> Option<RelayCarrierStats> {
        self.shared.relay_carrier.get().map(|c| c.stats())
    }

    /// N13-D2: currently attached relay-carrier lane count (`None` when the
    /// carrier is not armed).
    pub fn relay_carrier_lanes(&self) -> Option<usize> {
        self.shared.relay_carrier.get().map(|c| c.lane_count())
    }
}

// ---------------------------------------------------------------------------
// worker tasks
// ---------------------------------------------------------------------------

/// N5c ICE pump **short tick** (production; the orchestrator itself is fully
/// clock-injected and never sleeps — the loop only FEEDS it).
///
/// 0.0.28 (event-driven): the pump no longer wakes on a fixed tick. It blocks
/// until the earliest pending deadline (`PeerIceOrchestrator::next_deadline_ms`)
/// or a wake event (signal frame, gather completion, mux delivery, relay event,
/// config change, stop — `PumpWaker`). This constant survives for the two
/// places where a SHORT cadence is still the honest semantics, and nowhere else:
///
/// 1. **A mux with no reader thread** (`IceMux::reader_running() == false`): the
///    host CLI / injected-clock harness shape, where the pump's own
///    `run_once` drain IS the receive path (`MUX_READER_POLL_MS`'s sibling).
///    The production device always has the mux's reader thread
///    (`connector_ice_mux_arm` starts it in the same step), so its receive is
///    event-driven and this branch never binds there.
/// 2. **A frame stuck in the outbox while the signal is ready**: the existing
///    retry cadence (the pre-0.0.28 tick retried it once per tick).
///
/// The 100 ms → 10 ms raise of 0.0.5/`docs/direct-throughput-fix.md` was for a
/// per-tick receive BUDGET, not for a receive path: with a reader thread the
/// budget is consumed per readable pass of that thread, and with no reader the
/// value below is exactly that old cadence.
pub const ICE_PUMP_TICK_MS: u64 = 10;

/// Why one production ICE pump iteration stopped waiting (observability + the
/// production-loop tests' evidence). Pure data: no addresses, no fds, no keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IcePumpStep {
    /// The injected-clock instant this pass ran on (`run_once`'s `now_ms`).
    pub round_ms: u64,
    /// The earliest pending deadline computed AFTER this pass (`next_deadline_ms`
    /// on the post-pass state; `None` = no timer at all).
    pub deadline_ms: Option<u64>,
    /// The wait bound actually handed to the waker (ms) — the deadline (with
    /// the anti-spin floor for an already-due one), clamped by the pump's
    /// safety cap (`PUMP_IDLE_CAP_MS`, or `ICE_PUMP_TICK_MS` for a mux with no
    /// reader thread).
    pub wait_ms: u64,
    /// True when a wake event (not the timeout) ended the wait.
    pub woke_by_event: bool,
    /// Wall-clock milliseconds the wait really blocked (real time, for tests
    /// and for reasoning about the idle duty cycle).
    pub slept_ms: u64,
}

/// One iteration of the production ICE pump — run a pass, compute the next
/// deadline, block on the waker until a wake event or that deadline. Factored
/// out of the thread so the production loop itself is testable (the tests call
/// THIS function, not a re-implementation).
///
/// `budget` = the maximum number of iterations (`usize::MAX` in production; a
/// small number in tests, together with a `stop` predicate). `on_step` receives
/// one [`IcePumpStep`] per iteration.
///
/// `waker` is handed in (NOT read from the orchestrator here): taking the
/// orchestrator lock as this thread's first action would put a lock take inside
/// the spawn call's shadow, where `connector_resource_status()`'s non-blocking
/// ICE probe can observe it as a busy leaf. [`spawn_ice_pump`] takes it on the
/// spawning thread instead.
///
/// No lost wakeups: the waker generation is read BEFORE the pass, so any
/// `notify` that lands during (or before) the pass makes the following wait
/// return immediately and the next pass run.
pub fn ice_pump_run(
    ice: &Arc<Mutex<PeerIceOrchestrator>>,
    waker: &Arc<PumpWaker>,
    stop: &dyn Fn() -> bool,
    budget: usize,
    mut on_step: impl FnMut(IcePumpStep),
) {
    let mut observed = waker.generation();
    // Before the FIRST pass the loop must wait one short tick: there is no
    // computed deadline yet (no pass has run), and the pre-0.0.28 loop also
    // reached its first pass one tick after the spawn (`sleep(TICK)`). Any wake
    // event that lands in that window ends the wait at once, so this costs
    // nothing but the startup window — and it keeps the very first pass (which
    // holds the orchestrator lock, the leaf `connector_resource_status()` reads
    // with a non-blocking probe) from landing inside the spawn call's shadow.
    observed = waker.wait_for(observed, ICE_PUMP_TICK_MS);
    // A device-visible pump error is logged once per occurrence, never silently
    // swallowed (the class alone cannot tell a missing protected socket from a
    // gather/parse failure — device run 3 was blind without the message).
    let log_err = |e: &ManagementError| {
        hilog::emit(&format!(
            "peer-conn: pump error ({}): {}",
            ErrorClass::from_management(e).as_str(),
            e
        ));
    };
    for _ in 0..budget {
        if stop() {
            return;
        }
        let round_ms = crate::sys::mono_ms();
        let (deadline, cap) = {
            let mut orch = ice.lock_poison();
            if let Err(e) = orch.run_once(round_ms) {
                log_err(&e);
            }
            (orch.next_deadline_ms(round_ms), orch.pump_wait_cap_ms())
        };
        // Wait bound: the earliest deadline (an already-due one cannot be waited
        // on forever — a retry that cannot make progress, e.g. a keepalive
        // `sendto` failing on a dead socket, would otherwise spin at 100 % CPU;
        // the old fixed tick bounded that at ICE_PUMP_TICK_MS, so keep that
        // floor), clamped by the cap.
        let wait_ms = match deadline {
            Some(d) => {
                let remaining = d.saturating_sub(crate::sys::mono_ms());
                if remaining == 0 { ICE_PUMP_TICK_MS } else { remaining.min(cap) }
            }
            None => cap,
        };
        let before = observed;
        let t0 = crate::sys::mono_ms();
        observed = waker.wait_for(observed, wait_ms);
        let slept_ms = crate::sys::mono_ms().saturating_sub(t0);
        on_step(IcePumpStep {
            round_ms,
            deadline_ms: deadline,
            wait_ms,
            woke_by_event: observed != before,
            slept_ms,
        });
    }
}

/// The ICE pump thread (detached; never a tokio task, so a blocking candidate
/// gather with real STUN timeouts can never stall a runtime worker). Exits on
/// the connector stop flag; `stop_all()` notifies it so a 1 h guard deadline
/// does not have to be waited out.
fn spawn_ice_pump(ice: Arc<Mutex<PeerIceOrchestrator>>, stop_flag: Arc<AtomicBool>) {
    // The waker is taken HERE, on the spawning thread (one lock, inside the
    // start call): the pump thread's first action must not be an orchestrator
    // lock take, or `connector_resource_status()`'s non-blocking ICE probe
    // would observe a busy leaf in the start call's shadow.
    let waker = ice.lock_poison().waker();
    let _ = std::thread::Builder::new().name("ice-pump".into()).spawn(move || {
        ice_pump_run(
            &ice,
            &waker,
            &|| stop_flag.load(Ordering::Acquire),
            usize::MAX,
            |_| {},
        );
    });
}

async fn worker_supervisor(
    initial: WorkerDeps,
    logout_slot: Arc<Mutex<Option<ManagementGrpcClient>>>,
    mut changes: tokio::sync::watch::Receiver<u64>,
) {
    let shared = initial.shared.clone();
    let factory = initial.factory.clone();
    let wg = initial.wg.clone();
    let host = initial.host.clone();
    let secrets = initial.secrets.clone();
    let meta = initial.meta.clone();
    let policy_backoff = initial.policy_backoff.clone();
    let sync_backoff = initial.sync_backoff.clone();
    let mut first = Some(initial);
    loop {
        let deps = first.take().unwrap_or_else(|| WorkerDeps {
            shared: shared.clone(), factory: factory.clone(), wg: wg.clone(), host: host.clone(),
            secrets: secrets.clone(), meta: meta.clone(), policy_backoff: policy_backoff.clone(),
            sync_backoff: sync_backoff.clone(), sync_rng: Box::new(OsRandom),
            sync_clock: Box::new(MonotonicClock),
        });
        tokio::select! {
            _ = worker_main(deps, logout_slot.clone()) => return,
            changed = changes.changed() => {
                if changed.is_err() { return; }
                shared.transition(ConnEvent::Lost);
                *logout_slot.lock_poison() = None;
                hilog::emit("connector: physical network changed; management redialing");
            }
        }
    }
}

/// 2026-10-12 (account login sequencing): ONE management `Login` per call,
/// carrying the peer's persistent WireGuard public key and — in setup-key
/// mode — the setup key's `Register` second step.
///
/// The official model (upstream `client/internal/connect.go:774-796`
/// `loginToManagement`; `client/internal/auth/auth.go:208-236`, `:327-355`,
/// `:491-521`; `client/internal/state.go:15`; `client/android/client.go:205`):
///
/// * a connect sends `Login` with **no JWT and no setup key** — the peer is
///   identified by its persistent WireGuard public key
///   (`shared/management/client/grpc.go:650-656`), which the management server
///   accepts forever for a registered peer;
/// * a management JWT is a **one-shot identity proof** consumed at
///   (re)registration: it belongs to the interactive login action that runs
///   BEFORE the engine starts (`client/android/client.go:194-215`
///   `auth.login(urlOpener, …)` → `auth.go:184-236`), which in this shell is
///   the UI-process [`crate::account_auth`] login-action NAPI. A connect never
///   sees a token, so there is nothing to persist and nothing to replay
///   (the old shape persisted it and died on the second connect with
///   `status 16: JWT already used`);
/// * account mode (empty `setup_key`): a login-needed verdict
///   (`PermissionDenied`/`InvalidArgument` = upstream `isLoginNeeded`,
///   auth.go:491-521 — the codes the server uses for "peer login has expired"
///   and "no peer auth method provided") means the peer needs the interactive
///   login again: [`ManagementError::NeedsLogin`], upstream `StatusNeedsLogin`
///   (`connect.go:373-377`), never the generic permanent `Auth`;
/// * setup-key mode: the key-less `Login` runs FIRST and the setup key goes to
///   the second step only, exactly like upstream `Auth.Login` →
///   `doMgmLogin` → `registerPeer` on a login-needed verdict
///   (auth.go:208-236, :336-355; the wire call is
///   [`ManagementGrpcClient::register`], grpc.go:641-648). The old shape put
///   the key inside `Login` — the server tolerates it, but it is not the
///   official client's wire shape.
///
/// Returns the login verdict.
async fn login_sequence(
    client: &mut ManagementGrpcClient,
    secrets: &ConnectorSecrets,
    meta: &PeerMeta,
) -> Result<LoginOutcome, ManagementError> {
    let params = |setup_key: &str| LoginParams {
        setup_key: setup_key.to_string(),
        jwt_token: String::new(),
        // L2: switch ON → 32-byte Ed25519 authPubKey; OFF/legacy → empty.
        peer_keys: secrets.peer_key_set(),
        meta: meta.clone(),
        ..Default::default()
    };
    let setup_key: &str = &secrets.setup_key;
    // the device-log attempt token: a setup-key profile's FIRST step is the
    // key-less login, an account connect's only step is the token-less login
    let keyless_attempt: &str = if setup_key.is_empty() { "login" } else { "login-keyless" };
    match client.login(params("")).await {
        Ok(outcome) => {
            emit_login_attempt(keyless_attempt, Ok(&outcome), secrets);
            Ok(outcome)
        }
        Err(err) if is_login_needed(&err) => {
            if setup_key.is_empty() {
                // Account mode: the interactive login (with the JWT) is the
                // ONLY thing that can register this peer. Park on the
                // needs-login state, exactly like upstream's connect loop.
                let needed = needs_login(&err);
                emit_login_attempt("login", Err(&needed), secrets);
                Err(needed)
            } else {
                let verdict = client.register(params(setup_key)).await;
                emit_login_attempt("register-setup-key", verdict.as_ref(), secrets);
                verdict
            }
        }
        Err(err) => {
            emit_login_attempt(keyless_attempt, Err(&err), secrets);
            Err(err)
        }
    }
}

/// Re-class one management error as the needs-login state, keeping the numeric
/// status and the server message (the message never leaves the redacted
/// device-log channel — the status/error JSON surfaces stay class-only).
fn needs_login(err: &ManagementError) -> ManagementError {
    let message = match err {
        ManagementError::Auth { message, .. }
        | ManagementError::Request { message, .. }
        | ManagementError::NeedsLogin { message, .. } => message.clone(),
        _ => String::new(),
    };
    ManagementError::NeedsLogin { status: err.status_code(), message }
}

/// Classify a TERMINAL Sync-session error for the shell (task A, 2026-11-30).
///
/// Upstream parks the client on `StatusNeedsLogin` for a `PermissionDenied`
/// that ends the stream (`client/internal/connect.go:275-280`, `:405-409`,
/// `:580-583`), exactly like the login path. On the wire the two situations
/// share ONE numeric code: the management server normalizes
/// `PermissionDenied` / `Unauthorized` / `Unauthenticated` to
/// `codes.PermissionDenied` (`management/internals/shared/grpc/server.go:561-579`
/// `mapError`, used for `CheckPeerMaySync` at :349-353), and an invalid setup
/// key is `PermissionDenied` as well (`management/server/peer.go:756`, `:966`
/// → the same `mapError`); the expiry verdicts themselves are internal
/// `PermissionDenied`/`Unauthenticated` (`shared/management/status/error.go:155`,
/// `:54`) and the unregistered peer on Sync is `codes.PermissionDenied`
/// (`server.go:291`). So the code CANNOT separate "session expired / peer no
/// longer registered" from "setup key invalid" — the AUTH MODE decides,
/// exactly like [`login_sequence`] above:
///
/// * account/SSO mode (empty setup key, `NetBirdVpnExtensionAbility` sends
///   `{}`): only the interactive login can register this peer again →
///   [`ManagementError::NeedsLogin`] (`needs-login` token), so the shell paints
///   the official 「需要登录」 label and offers the account-login entry;
/// * setup-key mode: the key in the settings UI is the only fix, and that is
///   what the shell's `auth` label says (「设备未注册或 Setup Key 无效，请到设置
///   重新配置」, `NetBirdUiModel.ets` `lastErrorText`) → keep `Auth`.
fn sync_terminal_error(err: ManagementError, setup_key_mode: bool) -> ManagementError {
    if !setup_key_mode && is_login_needed(&err) {
        needs_login(&err)
    } else {
        err
    }
}

/// ONE device-log line per login attempt outcome (2026-10-11 A3). `attempt` is
/// a fixed token (`login` / `login-keyless` / `register-setup-key`) and `result`
/// the sanitized class token (`ok`, `needs-login`, `auth`, ...); the
/// parenthesized detail is the redacted server verdict — the setup key is never
/// printed (see [`redacted_login_detail`]), and neither is the peer's private
/// key. Logging must never change the login verdict, so this is observational
/// only.
fn emit_login_attempt(
    attempt: &str,
    result: Result<&LoginOutcome, &ManagementError>,
    secrets: &ConnectorSecrets,
) {
    match result {
        Ok(_) => hilog::emit_evidence(&format!("connector: login attempt={attempt} result=ok")),
        Err(e) => {
            let detail = redacted_login_detail(e, secrets);
            hilog::emit_evidence(&format!(
                "connector: login attempt={attempt} result={}{}",
                ErrorClass::from_management(e).as_str(),
                if detail.is_empty() { String::new() } else { format!(" ({detail})") }
            ));
        }
    }
}

/// The connection worker: connect → login → Sync session (internal
/// reconnect loop). Fatal (Auth / needs-login) and backoff
/// exhaustion both end the worker with the state machine parked in `Failed`;
/// `stop()` aborts the task for a clean `Disconnected`.
async fn worker_main(deps: WorkerDeps, logout_slot: Arc<Mutex<Option<ManagementGrpcClient>>>) {
    let WorkerDeps {
        shared,
        factory,
        wg,
        host,
        secrets,
        meta,
        policy_backoff,
        sync_backoff,
        sync_rng,
        sync_clock,
        ..
    } = deps;
    // (the Connect transition was applied synchronously by spawn())

    // ---- phase 1: dial + login (retry with backoff; Auth = Permanent) ----
    // Upstream shape: the retry loop wraps the dial AND the login; only
    // PermissionDenied is Permanent (grpc.go:322-324 for the login path,
    // L436-438/L468-470 for the stream). 2026-10-12: the login itself is the
    // sequence in [`login_sequence`] (key-less Login; setup-key mode adds the
    // upstream `Register` second step; the interactive JWT step lives in the
    // UI-process login action, [`crate::account_auth`]).
    let mut login_backoff = policy_backoff;
    let mut login_rng = OsRandom;
    let login_clock = MonotonicClock;
    let client = loop {
        let attempt = async {
            let mut client = factory.connect().await?;
            let outcome = login_sequence(&mut client, &secrets, &meta).await;
            outcome.map(|outcome| (client, outcome))
        };
        match attempt.await {
            Ok((client, outcome)) => {
                // anchor the 3-state deadline from LoginResponse
                // (engine_authsession.go:17-62 semantics)
                shared.lock().deadline.apply_wire(outcome.session_deadline_unix);
                shared.remember_login_signal(&outcome.response);
                // 证书姿态 S1: the login reply carries the same challenge as
                // the first Sync (server.go:795 @v0.84.0). Store it before the
                // Sync session starts, so a login challenge is never lost.
                // S3: arm the SyncMeta upload seam FIRST — a login-borne
                // challenge generation change must upload its proofs right away.
                shared.arm_cert_proof_sender(client.clone(), meta.clone());
                shared.observe_login_cert_posture(&outcome, unix_now_ms());
                // R2: the login reply carries the relay server set
                // (LoginResponse.netbird_config.relay) — start the relay
                // client NOW, so it is dialing while ICE/signal come up
                // instead of waiting for the first Sync's netbird_config.
                // Non-blocking and idempotent (see the method's contract).
                shared.remember_login_relay(&outcome.response);
                if outcome.peer_address.is_some() {
                    hilog::emit_evidence("connector: login ok (peer address assigned)");
                } else {
                    hilog::emit_evidence("connector: login ok");
                }
                *logout_slot.lock_poison() = Some(client.clone());
                break client;
            }
            Err(e) => {
                if matches!(e, ManagementError::NeedsLogin { .. }) {
                    // 2026-10-12: the peer needs a FRESH interactive login
                    // (upstream `StatusNeedsLogin`, connect.go:373-377).
                    // Permanent for THIS attempt — but its own class, so the
                    // shell shows the official label (`Login required` /
                    // 「需要登录」) instead of hammering a retry that cannot
                    // succeed.
                    shared.record_error(&e);
                    shared.transition(ConnEvent::FatalError);
                    shared.set_running(false);
                    hilog::emit_evidence(&format!(
                        "connector: login needs-login, giving up ({})",
                        redacted_login_detail(&e, &secrets)
                    ));
                    return;
                }
                if matches!(e, ManagementError::Auth { .. }) {
                    // Permanent: an invalid setup key / revoked peer will
                    // not heal by retrying.
                    shared.record_error(&e);
                    shared.transition(ConnEvent::FatalError);
                    shared.set_running(false);
                    // 2026-10-06: the device log carries the server's own
                    // verdict (status + redacted message) — the status/error
                    // surfaces stay class-only.
                    hilog::emit_evidence(&format!(
                        "connector: login fatal (auth), giving up ({})",
                        redacted_login_detail(&e, &secrets)
                    ));
                    return;
                }
                shared.record_error(&e);
                shared.count_retryable_failure();
                shared.transition(ConnEvent::Lost);
                let detail = redacted_login_detail(&e, &secrets);
                hilog::emit_evidence(&format!(
                    "connector: login attempt failed ({}), will retry{}",
                    ErrorClass::from_management(&e).as_str(),
                    if detail.is_empty() {
                        String::new()
                    } else {
                        format!(" ({detail})")
                    }
                ));
            }
        }
        match login_backoff.next_delay(&login_clock, &mut login_rng) {
            Some(delay) => tokio::time::sleep(delay).await,
            None => {
                // retry budget spent — upstream retry.go:34-39
                shared.transition(ConnEvent::RetryExhausted);
                shared.set_running(false);
                hilog::emit_evidence("connector: login retry budget exhausted");
                return;
            }
        }
    };

    // ---- phase 2: the Sync session (reconnects internally) ----
    // S3: every (re)connect reads the certificate-proof cache for its first
    // frame (upstream attachCertificateProofs; empty = byte-identical to S3-).
    let mut session = SyncSession::new(client, meta)
        .with_certificate_proofs(shared.clone())
        .with_policy(sync_backoff, sync_rng, sync_clock);
    let result = session
        .run_events(|event| match event {
            SyncLoopEvent::Opened => {
                shared.transition(ConnEvent::Established);
                hilog::emit("connector: management stream established");
            }
            SyncLoopEvent::Update(update) => shared.apply_update(wg.as_ref(), host.as_ref(), update),
            SyncLoopEvent::Broken(e) => {
                shared.record_error(e);
                shared.count_retryable_failure();
                shared.transition(ConnEvent::Lost);
            }
        })
        .await;
    // run_events never returns Ok(()) — its loop only exits through a fatal
    // error or backoff exhaustion (crate::sync).
    if let Err(e) = result {
        // task A: the terminal Sync error is re-classed by the AUTH MODE — the
        // server maps "session expired / peer not registered" AND "invalid
        // setup key" onto the same `PermissionDenied` (server.go:561-579), so
        // only the mode tells which recovery the user actually has.
        let e = sync_terminal_error(e, !secrets.setup_key.is_empty());
        shared.record_error(&e);
        if matches!(e, ManagementError::NeedsLogin { .. }) {
            shared.transition(ConnEvent::FatalError);
            hilog::emit_evidence(&format!(
                "connector: sync session needs-login, giving up ({})",
                redacted_login_detail(&e, &secrets)
            ));
        } else if matches!(e, ManagementError::Auth { .. }) {
            shared.transition(ConnEvent::FatalError);
            hilog::emit("connector: sync session fatal (auth)");
        } else {
            shared.transition(ConnEvent::RetryExhausted);
            hilog::emit("connector: sync session retry budget exhausted");
        }
    }
    // N13-D1: the worker ended by itself — the relay client must not
    // outlive it (撤销清理; the expired-token fail-closed rule also forbids
    // keeping an unattended relay session alive past its management owner).
    shared.stop_relay();
    shared.set_running(false);
}

// ---------------------------------------------------------------------------
// global runtime + NAPI entry points (JSON in / JSON out, synchronous)
// ---------------------------------------------------------------------------

static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();

/// The cdylib-wide tokio runtime (already a frozen-stack dependency;
/// multi-thread). Created lazily on first connector use.
pub fn global_runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("global tokio runtime")
    })
}

static CONNECTOR: Mutex<Option<Arc<ConnectorHandle>>> = Mutex::new(None);

/// R3（REPORT §6.4；上游 `client/netevents/netevents.go:48-68` 的 availability
/// 位）：**进程级**的「OS 报告有没有网」。放在这里而不是只放在 handle 上，
/// 是因为壳层在 start leg **之前**就注册了网络观察者：离线时启动的
/// connector 必须继承当时的可用性，否则它会在无网情况下照常消费 guard 预算。
/// 默认 `true`（未知/未报告 ≠ 离线）。活的 connector 由
/// [`ConnectorHandle::set_network_available`] 同步，NAPI 入口是
/// [`connector_network_available_json`]。
static NETWORK_AVAILABLE: AtomicBool = AtomicBool::new(true);

/// 006: cumulative SUCCESSFUL starts in this process — the source of each
/// handle's [`ConnectorHandle::generation`]. Monotonic, never reset, so a
/// deployment can compare two snapshots and see whether the process keeps
/// starting connectors (growth) instead of guessing from a single reading.
static STARTS_TOTAL: AtomicU64 = AtomicU64::new(0);

/// 006: cumulative COMPLETED stop transitions (`stop()` that was not already
/// stopped). Monotonic too. `starts_total - stops_total` is a net change and
/// is deliberately NOT a live thread/task count.
static STOPS_TOTAL: AtomicU64 = AtomicU64::new(0);

fn connector_slot() -> MutexGuard<'static, Option<Arc<ConnectorHandle>>> {
    CONNECTOR.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 006 resource snapshot: a NON-BLOCKING, poison-tolerant lock probe. `None`
/// = the lock is held by another thread right now (WouldBlock) → the caller
/// renders the value as `null` (unknown) instead of a false 0. A poisoned
/// mutex is recovered exactly like `lock_poison` (panic=abort in release, so
/// poison is a host/test artifact). This call can never block.
fn try_lock_poison<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// N2-H (design §7-I5 wiring): register the DEVICE COLLECTOR's process-side
/// host seam over `feed` — the one call that takes the collector out of its
/// inert `no-connector` state (`client/core/src/n2h_collector.rs`,
/// [`crate::n2h_collector::WgFeedHost`]).
///
/// Registration ONLY: no thread, no tee, no packet, no clock read. Until an
/// arm arrives the shipped process behaves exactly as before (§6.1), and an
/// arm stays refused until the shell feeds the device and a session is
/// established (`device-not-up` / `tunnel-not-ready`).
///
/// Idempotent by REPLACE (one process = one connector slot = one session):
/// every start entry may call it unconditionally, and a restart re-points the
/// seam at the NEW feed — keeping a stale feed would refuse every later arm
/// with `device-not-up`. The seam is removed by `connector_stop_json`, so its
/// lifetime is exactly the connector session's.
fn install_collector_host(feed: &Arc<crate::wg_device::WgDeviceFeed>) {
    crate::n2h_collector::install_host(Arc::new(crate::n2h_collector::WgFeedHost::new(feed.clone())));
}

/// The `connector_start(configJson, setupKeyJson?)` implementation.
///
/// N3-7 (fail-closed gap 1): starting WITHOUT a protected management socket
/// is REFUSED by default — `{"started":false,"error":"management-socket-required"}`.
/// The production path is [`connector_start_with_socket_json`]. The only way
/// past the gate is the explicit config opt-in
/// `"allow_unprotected_management": true`, which is a DEVELOPMENT/debug mode:
/// NOT upstream behavior (upstream protects every management dial,
/// protectsocket_android.go:22-46) and DANGEROUS once the tunnel owns the
/// default route (the management dial gets eaten by our own tunnel —
/// bootstrap loop). The opt-in is logged loudly.
///
/// Returns `{"started":true,"state":"connecting"}` on success, or
/// `{"started":false,"error":"<reason>"}` — reason is a stable token
/// (`management-socket-required` / `already-running` / `invalid-config` /
/// `invalid-credentials`), never secret material or server text.
pub fn connector_start_json(config_json: &str, credentials_json: &str) -> String {
    let mut slot = connector_slot();
    if let Some(existing) = slot.as_ref() {
        if existing.is_running() {
            return format!(
                "{{{},{}}}",
                jbool("started", false),
                jstr("error", "already-running")
            );
        }
    }
    let config = match ConnectorConfig::from_json(config_json) {
        Ok(c) => c,
        Err(_) => {
            return format!(
                "{{{},{}}}",
                jbool("started", false),
                jstr("error", "invalid-config")
            )
        }
    };
    if !config.allow_unprotected_management {
        // fail-closed: no protected socket, no opt-in → no start
        return format!(
            "{{{},{}}}",
            jbool("started", false),
            jstr("error", "management-socket-required")
        );
    }
    hilog::emit(
        "connector: UNPROTECTED management direct dial (allow_unprotected_management=true) \
         — NOT upstream behavior, DANGEROUS: unprotected traffic + bootstrap-loop risk \
         while the tunnel owns the default route",
    );
    let mut secrets = match ConnectorSecrets::from_json(credentials_json) {
        Ok(s) => s,
        Err(_) => {
            return format!(
                "{{{},{}}}",
                jbool("started", false),
                jstr("error", "invalid-credentials")
            )
        }
    };
    // L2: hand the peer-auth identity to the login path ONLY when the switch
    // is on. OFF keeps the exact legacy login request (`authPubKey` absent).
    if config.peer_auth_enabled {
        secrets.peer_auth_enabled = true;
        secrets.peer_auth_key = config.peer_auth_key.clone();
    }
    // N7: the PRODUCTION WG seam — the shell-fed device slot. Without feeds
    // the data plane never starts (tunnel_ready=false ⇒ default route held);
    // there is no unprotected/implicit socket fallback.
    let wg_feed = Arc::new(crate::wg_device::WgDeviceFeed::new(
        crate::wg_device::WgDeviceConfig::new(config.keys.secret_base64()),
    ));
    install_collector_host(&wg_feed);
    let handle = ConnectorHandle::spawn_with_relay_selected(
        global_runtime().handle().clone(),
        Arc::new(GrpcManagementFactory::new(&config, config.keys.clone())),
        wg_feed.clone(),
        Arc::new(LoggingConfigApplier),
        secrets,
        config.meta.clone(),
        ExponentialBackoff::upstream_stream_default(),
        SyncPolicy::production(),
        config.force_default_route,
        None, // N3-7: no protected management socket source
        None, // N5c: build the production ICE orchestrator
        Some(SignalMaterial {
            // N5d: the signal link rides the same injected trust root and
            // identity keys as management (connect.go:722-723 parity)
            transport: config.transport.clone(),
            keys: config.keys.clone(),
            connect_timeout: config.connect_timeout,
            request_timeout: config.request_timeout,
        }),
        Some(wg_feed.clone()), // N7: device-backed WG seam + data-plane pump
        HostIceTuning::from_config(&config), // N12a HOST-ONLY tuning
        // N13-D1: relay opt-in (DEFAULT FALSE — see ConnectorConfig).
        // No socket broker in this explicit unprotected-management path:
        // relay itself still fails closed.
        config.relay_enabled,
        config.relay_enabled.then(|| RelayAttach {
            wg_pubkey_b64: config.keys.public_key_base64(),
            peer_auth_key: config.peer_auth_key.clone(),
            materials: Arc::new(RelayMaterials::from_connector_transport(&config.transport, None)),
        }),
        // 证书姿态 S2：可选的应用沙箱证书目录（absent = 不签、不发 proof）。
        config.cert_store_dir.clone(),
        // decision B: the validated startup route selection (absent = default
        // all-selected) — stored on the connector before its first Sync.
        config.route_selection.clone(),
    );
    let state = handle.status().state;
    *slot = Some(handle);
    // N2 T5a: the session's stimulus sink (I/Wb/Ws endpoint break + D fresh
    // protected query). It resolves the live connector through the slot at
    // call time and is removed by `connector_stop_json`, so it can never
    // outlive the session it belongs to.
    crate::n2_stimulus::install_sink(Arc::new(ConnectorStimulusSink));
    // N2 P4: the session's A-column trigger seam (M on the EXISTING
    // management connection, D requery, R timeout arm). Same lifetime rule:
    // removed by `connector_stop_json`.
    crate::n2_a_event::install_trigger(Arc::new(ConnectorATrigger));
    format!("{{{}, {}}}", jbool("started", true), jstr("state", state.as_str()))
}

/// The `connector_start_with_socket(fd, configJson, setupKeyJson?, addrJson)`
/// implementation — the N3-7 PRODUCTION start path (fail-closed gap 1).
///
/// The shell (ArkTS) must, before calling this: resolve the management host
/// (DNS shell-side), open a TCP socket via `mgmt_socket_open`, and
/// successfully `VpnConnection.protect(fd)` it. The fd crosses as a NUMBER
/// only; native dups it (`F_DUPFD_CLOEXEC`) per dial and never uses or
/// closes the original (fd contract — `crate::mgmtsock`).
///
/// `addrJson` is `{"connect_addr":"ip:port"}` — the shell-resolved
/// management address the protected socket is connected to; TLS still
/// verifies the endpoint URL host.
///
/// Refusals (fail-closed, stable tokens): `already-running`,
/// `invalid-config`, `invalid-credentials`, `socket-fd-missing` (fd < 0),
/// `socket-fd-invalid` (not dup-able — e.g. protect path closed it or the
/// protect gate failed shell-side), `socket-addr-invalid`.
pub fn connector_start_with_socket_json(
    fd: i32,
    config_json: &str,
    credentials_json: &str,
    connect_addr_json: &str,
) -> String {
    let mut slot = connector_slot();
    if let Some(existing) = slot.as_ref() {
        if existing.is_running() {
            return format!(
                "{{{},{}}}",
                jbool("started", false),
                jstr("error", "already-running")
            );
        }
    }
    let config = match ConnectorConfig::from_json(config_json) {
        Ok(c) => c,
        Err(_) => {
            return format!(
                "{{{},{}}}",
                jbool("started", false),
                jstr("error", "invalid-config")
            )
        }
    };
    let mut secrets = match ConnectorSecrets::from_json(credentials_json) {
        Ok(s) => s,
        Err(_) => {
            return format!(
                "{{{},{}}}",
                jbool("started", false),
                jstr("error", "invalid-credentials")
            )
        }
    };
    // L2: peer-auth identity reaches the login path only when enabled (see the
    // unprotected start above; parse guarantees the key exists when on).
    if config.peer_auth_enabled {
        secrets.peer_auth_enabled = true;
        secrets.peer_auth_key = config.peer_auth_key.clone();
    }
    // fail-closed fd gate: a missing or dead fd refuses the start
    if fd < 0 {
        return format!(
            "{{{},{}}}",
            jbool("started", false),
            jstr("error", "socket-fd-missing")
        );
    }
    if let Err(e) = crate::mgmtsock::probe_fd_dupable(fd) {
        hilog::emit(&format!(
            "connector: start refused ({} errno={}) — protect gate failed or fd dead",
            e.token(),
            e.errno()
        ));
        return format!(
            "{{{},{}}}",
            jbool("started", false),
            jstr("error", e.token())
        );
    }
    let connect_addr = match parse_connect_addr(connect_addr_json) {
        Ok(a) => a,
        Err(_) => {
            return format!(
                "{{{},{}}}",
                jbool("started", false),
                jstr("error", "socket-addr-invalid")
            )
        }
    };
    let source = match ProtectedSocketFdSource::new_with_fd(fd) {
        Ok(source) => Arc::new(source),
        Err(error) => return format!("{{{},{}}}", jbool("started", false), jstr("error", error.token())),
    };
    let supply = Arc::new(crate::socket_supply::SocketSupply::new());
    if let Ok(crate::config::Json::Obj(fields)) = crate::config::parse_document(connect_addr_json) {
        if let Some((_, servers)) = fields.iter().find(|(key, _)| key == "dns_servers") {
            if let crate::config::Json::Arr(items) = servers {
                let addresses: Vec<_> = items.iter().filter_map(|item| match item {
                    crate::config::Json::Str(ip) => ip.parse::<std::net::Ipv4Addr>().ok(),
                    _ => None,
                }).collect();
                supply.set_dns_servers(addresses);
            }
        }
    }
    source.attach_supply(supply.clone(), crate::socket_supply::Purpose::Management);
    // N7: the PRODUCTION WG seam — the shell-fed device slot (same as
    // connector_start; the feeds arrive later, after create()+protect)
    let wg_feed = Arc::new(crate::wg_device::WgDeviceFeed::new(
        crate::wg_device::WgDeviceConfig::new(config.keys.secret_base64()),
    ));
    install_collector_host(&wg_feed);
    let handle = ConnectorHandle::spawn_with_relay_selected(
        global_runtime().handle().clone(),
        Arc::new(GrpcManagementFactory::with_socket_source(
            &config,
            config.keys.clone(),
            source.clone(),
            connect_addr,
        )),
        wg_feed.clone(),
        Arc::new(LoggingConfigApplier),
        secrets,
        config.meta.clone(),
        ExponentialBackoff::upstream_stream_default(),
        SyncPolicy::production(),
        config.force_default_route,
        Some(source),
        None, // N5c: build the production ICE orchestrator
        Some(SignalMaterial {
            // N5d: the signal link rides the same injected trust root and
            // identity keys as management (connect.go:722-723 parity)
            transport: config.transport.clone(),
            keys: config.keys.clone(),
            connect_timeout: config.connect_timeout,
            request_timeout: config.request_timeout,
        }),
        Some(wg_feed.clone()), // N7: device-backed WG seam + data-plane pump
        HostIceTuning::from_config(&config), // N12a HOST-ONLY tuning
        // N13-D1: relay opt-in (DEFAULT FALSE — see ConnectorConfig).
        // The relay TLS root is the SAME injected ca_pem as management.
        config.relay_enabled,
        config.relay_enabled.then(|| RelayAttach {
            wg_pubkey_b64: config.keys.public_key_base64(),
            peer_auth_key: config.peer_auth_key.clone(),
            materials: Arc::new(RelayMaterials::from_connector_transport(
                &config.transport, Some(supply),
            )),
        }),
        // 证书姿态 S2（同上）：可选的应用沙箱证书目录。
        config.cert_store_dir.clone(),
        // decision B: see `connector_start_json` — same validated state.
        config.route_selection.clone(),
    );
    let state = handle.status().state;
    *slot = Some(handle);
    hilog::emit("connector: started over protected management socket (fd dup-consumed per dial)");
    // N2 T5a: see `connector_start_json` — one sink per session.
    crate::n2_stimulus::install_sink(Arc::new(ConnectorStimulusSink));
    // N2 P4: the session's A-column trigger seam (M on the EXISTING
    // management connection, D requery, R timeout arm). Same lifetime rule:
    // removed by `connector_stop_json`.
    crate::n2_a_event::install_trigger(Arc::new(ConnectorATrigger));
    format!(
        "{{{},{},{}}}",
        jbool("started", true),
        jstr("state", state.as_str()),
        jbool("protected", true)
    )
}

type DnsResult = Result<std::net::Ipv4Addr, std::io::Error>;
static DNS_LOOKUPS: OnceLock<Mutex<HashMap<u64, tokio::sync::oneshot::Receiver<DnsResult>>>> = OnceLock::new();
static NEXT_DNS_LOOKUP: AtomicU64 = AtomicU64::new(0);

fn dns_lookups() -> &'static Mutex<HashMap<u64, tokio::sync::oneshot::Receiver<DnsResult>>> {
    DNS_LOOKUPS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn start_dns_lookup(runtime: &tokio::runtime::Handle, lookup: impl std::future::Future<Output = DnsResult> + Send + 'static) -> u64 {
    let id = NEXT_DNS_LOOKUP.fetch_add(1, Ordering::Relaxed) + 1;
    let (tx, rx) = tokio::sync::oneshot::channel();
    dns_lookups().lock_poison().insert(id, rx);
    runtime.spawn(async move { let _ = tx.send(lookup.await); });
    id
}

pub fn connector_protected_dns_start_json(host: &str) -> String {
    let Some(handle) = connector_slot().as_ref().cloned() else {
        return "{\"ok\":false}".into();
    };
    let Some(supply) = handle.socket_source.as_ref().and_then(|s| s.socket_supply()) else {
        return "{\"ok\":false}".into();
    };
    if supply.dns_servers().is_empty() || host.is_empty() || host.len() > 253 {
        return "{\"ok\":false}".into();
    }
    // N2 T5a: the D stimulus re-queries the class's OWN current hostname; this
    // is the only place a protected-resolution hostname is remembered. It is
    // the public routing material `protected-dns:` already logs — never key
    // material.
    *last_dns_host().lock_poison() = host.to_string();
    let name = host.to_string();
    let id = start_dns_lookup(&handle.runtime, async move {
        crate::protected_dns::resolve(&name, &supply).await
    });
    format!("{{\"ok\":true,\"id\":{id}}}")
}

pub fn connector_protected_dns_poll_json(id: u64) -> String {
    let mut requests = dns_lookups().lock_poison();
    let Some(rx) = requests.get_mut(&id) else { return "{\"ok\":false,\"error\":\"dns-lookup-not-found\"}".into() };
    match rx.try_recv() {
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => "{\"ok\":true,\"pending\":true}".into(),
        result => {
            requests.remove(&id);
            match result {
                Ok(Ok(ip)) => format!("{{\"ok\":true,{}}}", jstr("ip", &ip.to_string())),
                _ => "{\"ok\":false,\"error\":\"dns-resolution-failed\"}".into(),
            }
        }
    }
}

pub fn connector_management_address_update_json(addr_json: &str) -> String {
    let addr = match parse_connect_addr(addr_json) {
        Ok(addr) => addr,
        Err(_) => return format!("{{{},{}}}", jbool("ok", false), jstr("error", "socket-addr-invalid")),
    };
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    match handle.update_management_address(addr) {
        Ok(()) => format!("{{{}}}", jbool("ok", true)),
        Err(error) => format!("{{{},{}}}", jbool("ok", false), jstr("error", error)),
    }
}

pub fn connector_physical_network_changed_json(addr_json: &str) -> String {
    let addr = if addr_json == "\"\"" {
        None
    } else {
        match parse_connect_addr(addr_json) {
            Ok(addr) => Some(addr),
            Err(_) => return format!("{{{},{}}}", jbool("ok", false), jstr("error", "socket-addr-invalid")),
        }
    };
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    match handle.physical_network_changed(addr) {
        Ok(()) => format!("{{{}}}", jbool("ok", true)),
        Err(error) => format!("{{{},{}}}", jbool("ok", false), jstr("error", error)),
    }
}

/// R3（REPORT §6.4；上游 `client/netevents/netevents.go:48-68`）：OS 的
/// 「有没有网」——与「换网」([`connector_physical_network_changed_json`]) **分开**
/// 的第二个语义。壳层在 `watchPhysicalNetwork` 的 netLost /
/// netAvailable / netCapabilitiesChange 里调用。
///
/// 可用性先记进进程级的 [`NETWORK_AVAILABLE`]（壳层在 start leg 之前就可能
/// 报告；离线启动也必须被记住），再有 connector 时同步给活的 ICE 编排：
/// 离线期间 guard 跳只前进、不发起、不消费预算（`guard.go:123-125`）。
/// 没有 connector 时不是错误——`applied:false` 如实说明此刻只记录了状态。
///
/// 返回文档：`{"ok":true,"available":<bool>,"changed":<bool>,"applied":<bool>}`
/// （`changed` = 这是否是一次真实边沿，用于去重日志；`applied` = 是否有活的
/// 编排接收了它）。
pub fn connector_network_available_json(available: bool) -> String {
    let changed = NETWORK_AVAILABLE.swap(available, Ordering::SeqCst) != available;
    let slot = connector_slot();
    let applied = match slot.as_ref() {
        Some(handle) => handle.set_network_available(available),
        None => false,
    };
    if changed || applied {
        hilog::emit(&format!(
            "connector: network-available|available={}|changed={}|applied={}",
            u8::from(available),
            u8::from(changed),
            u8::from(applied)
        ));
    }
    format!(
        "{{{},\"available\":{},\"changed\":{},\"applied\":{}}}",
        jbool("ok", true),
        available,
        changed,
        applied
    )
}

/// R3（REPORT §6.4）：壳层的**显式 resume 观测**——`noteWatcherTick` 的墙钟
/// tick-gap（`NetBirdDataPlanePolicy.resumeGapDetected`：> 15 s）作为挂起/唤醒
/// 边沿传给核心。本入口只记录：`connector: host-resumed|gap_ms=…` 一行，并把
/// gap 交给活的 orchestrator 留存（[`PeerIceOrchestrator::note_host_resumed`]）。
/// **不改变**任何既有恢复路径——恢复动作仍由壳层的 `recoverPhysicalNetwork`
/// 与核心自己的事件驱动。
///
/// 返回文档：`{"ok":true,"gap_ms":<n>,"applied":<bool>}`。
pub fn connector_host_resumed_json(gap_ms: u64) -> String {
    let slot = connector_slot();
    let applied = match slot.as_ref() {
        Some(handle) => {
            handle.note_host_resumed(gap_ms);
            true
        }
        None => false,
    };
    hilog::emit(&format!(
        "connector: host-resumed|gap_ms={gap_ms}|applied={}",
        u8::from(applied)
    ));
    format!("{{{},\"gap_ms\":{},\"applied\":{}}}", jbool("ok", true), gap_ms, applied)
}

/// The `connector_socket_feed(fd)` implementation — shell-side resupply of
/// fresh protected sockets for reconnect dials. The shell opens a NEW
/// socket (`mgmt_socket_open`), protects it, and feeds it here; the queue is
/// consumed FIFO by the per-dial seam. Without resupply, reconnect dials
/// fail CLOSED (`no-protected-socket`), never unprotected.
pub fn connector_socket_feed_json(fd: i32) -> String {
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!(
            "{{{},{}}}",
            jbool("ok", false),
            jstr("error", "no-connector")
        );
    };
    let Some(source) = handle.socket_source.as_ref() else {
        return format!(
            "{{{},{}}}",
            jbool("ok", false),
            jstr("error", "no-socket-source")
        );
    };
    if fd < 0 {
        return format!(
            "{{{},{}}}",
            jbool("ok", false),
            jstr("error", "socket-fd-missing")
        );
    }
    if let Err(e) = source.feed(fd) {
        return format!(
            "{{{},{}}}",
            jbool("ok", false),
            jstr("error", e.token())
        );
    }
    format!(
        "{{{},{}}}",
        jbool("ok", true),
        jinum("queued", source.pending() as i64)
    )
}

/// The `connector_ice_socket_feed(fd)` implementation (N5c; **HOST-CLI ONLY**
/// since official-alignment stage 4) — resupply of protected UDP sockets into
/// the provider queue the host harness builds its ONE shared mux from
/// ([`crate::peer_conn::PeerIceOrchestrator::arm_mux`], `host_sockets::feed_ice`).
/// The DEVICE shell never calls this: the ICE plane rides the shared mux over
/// the WG outer socket (`connector_ice_mux_arm`), so the NAPI export and the
/// shell-side pool that used to drive it are gone. Same fail-closed contract as
/// [`connector_socket_feed_json`]: without a socket the host mux cannot be built
/// and peers stay Idle with a Network-class error, never unprotected.
pub fn connector_ice_socket_feed_json(fd: i32) -> String {
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    let Some(source) = handle.ice_sockets.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-socket-source"));
    };
    if fd < 0 {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "socket-fd-missing"));
    }
    if let Err(e) = source.feed(fd) {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", e.token()));
    }
    format!("{{{},{}}}", jbool("ok", true), jinum("queued", source.pending() as i64))
}

/// The `connector_ice_mux_arm()` implementation (official-alignment §2.7
/// **stage 3**) — build the ONE shared ICE mux OVER the WireGuard device's own
/// outer socket and start its reader thread.
///
/// This replaces stage 2's `ice_mux_open()` + `connector_ice_mux_feed(fd)` pair:
/// there is no second socket any more. Upstream does the same thing —
/// `ICEBind.createOrUpdateMux` wraps the WG bind's own connection
/// (`client/iface/bind/ice_bind.go:291-316`, *"the sockets are managed by
/// WireGuard's StdNetBind, not by us"*) and the kernel-device path builds the mux
/// over `sharedsock.Listen(wgPort)` (`client/iface/device/device_kernel_unix.go:97-113`).
/// The shell therefore keeps ONE open+bind (`wg_fwd_open`) and ONE
/// `VpnConnection.protect` for both planes; this entry only *arms* what is
/// already protected and fed.
///
/// Failure tokens (fail-closed): `no-connector`, `no-mux-slot` (caller-supplied
/// orchestrator / host-test construction), `no-wg-device` (no live WG device —
/// nothing to share a socket with), `no-wg-socket` (dead fd), `socket-fd-invalid`
/// (not dup-able), `mux-over-wg` (the socket was unbound / a bind mismatch).
/// Success: `{"ok":true,"port":<n>,"replaced":<bool>,"reader":<bool>}`.
pub fn connector_ice_mux_arm_json() -> String {
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    if handle.ice_mux.is_none() {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-mux-slot"));
    }
    let Some(feed) = handle.wg_feed.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-wg-device"));
    };
    if feed.socket_fd().is_none() {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-wg-socket"));
    }
    let (mux, replaced) = match handle.ice.lock_poison().arm_mux_from_wg_socket() {
        Ok(armed) => armed,
        Err(e) => {
            let token = match &e {
                crate::management::ManagementError::Network(msg) if msg.contains("no-wg-socket") => {
                    "no-wg-socket"
                }
                crate::management::ManagementError::Network(msg) if msg.contains("unbound") => {
                    "socket-unbound"
                }
                crate::management::ManagementError::Network(msg) if msg.contains("port-mismatch") => {
                    "port-mismatch"
                }
                _ => "socket-fd-invalid",
            };
            return format!("{{{},{}}}", jbool("ok", false), jstr("error", token));
        }
    };
    // The ONE reader: upstream `go mux.ReadFromConn(t.ctx)`
    // (`device_kernel_unix.go:109`). From here the mux demuxes every datagram on
    // the shared socket — STUN to the sessions, everything else straight into WG
    // (`handle_udp`) — and the ICE pump stops draining it.
    let reader = mux.start_reader();
    let port = mux.local_port();
    crate::hilog::emit(&format!(
        "N5e_ICE|mux-arm|port={port}|replaced={}|reader={}|source=wg-socket",
        u8::from(replaced),
        u8::from(reader)
    ));
    format!(
        "{{{},{},{},{}}}",
        jbool("ok", true),
        jinum("port", port as i64),
        jbool("replaced", replaced),
        jbool("reader", reader)
    )
}

/// The `connector_signal_socket_feed(fd, addrJson)` implementation (N5d) —
/// shell-side resupply of PROTECTED signal sockets plus the shell-resolved
/// signal address. The shell parses `netbird_config.signal` (from
/// `connector_network_config()`), resolves the host DNS-side, opens a TCP
/// socket, `VpnConnection.protect(fd)`s it and feeds it here; the real
/// signal link dials ONLY over such sockets (every dial takes a fresh one —
/// initial AND per reconnect; empty source fails the dial CLOSED).
///
/// `addrJson` is `{"connect_addr":"ip:port"}` — required: without it the
/// link cannot dial (nothing is queued, `{"ok":false,"error":
/// "socket-addr-invalid"}`). The FIRST fed address wins for the lifetime of
/// the link (same fixed-address contract as the management factory); later
/// feeds only refill the fd queue.
///
/// Failure tokens (fail-closed): `no-connector`, `no-socket-source` (host
/// started without signal material), `socket-fd-missing` (fd < 0),
/// `socket-fd-invalid` (not dup-able), `socket-addr-invalid`.
pub fn connector_signal_socket_feed_json(fd: i32, connect_addr_json: &str) -> String {
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    let Some(source) = handle.signal_sockets.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-socket-source"));
    };
    let Some(rt) = handle.shared.signal.get() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-socket-source"));
    };
    if fd < 0 {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "socket-fd-missing"));
    }
    let connect_addr = match parse_connect_addr(connect_addr_json) {
        Ok(a) => a,
        Err(_) => {
            return format!("{{{},{}}}", jbool("ok", false), jstr("error", "socket-addr-invalid"))
        }
    };
    if let Err(e) = source.feed(fd) {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", e.token()));
    }
    rt.set_connect_addr(connect_addr);
    // the link starts once BOTH the sync-delivered URI and this address
    // exist (whichever arrives last triggers the start); if the connector
    // was stopped in the meantime, do not leave a worker behind
    if handle.shared.is_running() {
        rt.maybe_start();
    } else {
        rt.shutdown();
    }
    format!("{{{},{}}}", jbool("ok", true), jinum("queued", source.pending() as i64))
}

/// The `connector_wg_socket_feed(fd)` implementation (N7) — shell-side feed
/// of the PROTECTED WG outer UDP socket (native-opened via `wg_fwd_open`,
/// then `VpnConnection.protect`ed by the shell BEFORE any datagram flows,
/// governance §二.4). First of the two feeds the real WireGuard data plane
/// needs; the number is validated by a dup probe and stored BORROWED (the
/// device dups it at adopt time, never uses/closes the original — fd
/// contract). Both feeds together bring the device up; until then the data
/// plane stays down (`tunnel_ready=false`, default route HELD) and there is
/// NO unprotected fallback.
///
/// Failure tokens (fail-closed): `no-connector`, `no-wg-device` (connector
/// started without the device seam — host-test construction),
/// `socket-fd-missing`, `socket-fd-invalid`. Success:
/// `{"ok":true,"device_up":<bool>}`.
pub fn connector_wg_socket_feed_json(fd: i32) -> String {
    wg_feed_json(fd, FeedFdKind::WgSocket)
}

/// The `connector_tun_fd_feed(fd)` implementation (N7) — shell-side feed of
/// the platform TUN fd from `VpnConnection.create()`. The shell KEEPS the
/// raw fd (its close belongs exclusively to `VpnConnection.destroy()`);
/// native consumes ONLY a dup copy via `TunFd::dup_from_raw` at device
/// construction (fd contract). Second of the two data-plane feeds; see
/// [`connector_wg_socket_feed_json`] for tokens and the fail-closed rules.
pub fn connector_tun_fd_feed_json(fd: i32) -> String {
    wg_feed_json(fd, FeedFdKind::Tun)
}

/// The `connector_tun_release()` implementation (roam-1005-0124) — the
/// shell's pre-destroy leg of a controlled recreate: while the device is up,
/// close its current TUN dup so the platform can actually remove the OLD
/// vpn-tun netdev (the kernel keeps a netdev alive until its last fd closes;
/// a dup held across destroy() is exactly what made the old teardown land
/// AFTER the new create and kill the same-named fresh interface). The TUN
/// half of the data plane pauses; peers, tunnels and WG sessions stay — the
/// subsequent `connector_tun_fd_feed(new_fd)` re-attaches via the N8 replace
/// path.
///
/// Failure tokens: `no-connector`, `no-wg-device` (same meaning as the feed
/// seams), `device-not-up` (no device — nothing to release; the shell logs
/// it and proceeds with the recreate). Success:
/// `{"ok":true,"released":<bool>,"fd":<closed dup or -1>,"device_up":<bool>}`.
pub fn connector_tun_release_json() -> String {
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    let Some(feed) = handle.wg_feed.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-wg-device"));
    };
    match feed.release_tun() {
        Ok(fd) => format!(
            "{{{},{},{},{}}}",
            jbool("ok", true),
            jbool("released", fd.is_some()),
            jinum("fd", fd.unwrap_or(-1) as i64),
            jbool("device_up", feed.device_up())
        ),
        Err(token) => format!("{{{},{}}}", jbool("ok", false), jstr("error", token)),
    }
}

#[derive(Clone, Copy)]
enum FeedFdKind {
    WgSocket,
    Tun,
}

fn wg_feed_json(fd: i32, kind: FeedFdKind) -> String {
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    let Some(feed) = handle.wg_feed.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-wg-device"));
    };
    let fed = match kind {
        FeedFdKind::WgSocket => feed.feed_wg_socket(fd),
        FeedFdKind::Tun => feed.feed_tun(fd),
    };
    match fed {
        Ok(()) => format!(
            "{{{},{},{}}}",
            jbool("ok", true),
            jbool("device_up", feed.device_up()),
            // N2 T7a (item 6): the core's monotonic instant of this feed — the
            // shell logs it as `mono_ms=` on `VPN_WG_DATAPLANE_FED`, so that
            // shell line is alignable with the core's own
            // `N7_WG_FEED|adopted|…|mono_ms=` from the same call.
            jinum("mono_ms", crate::sys::mono_ms() as i64)
        ),
        Err(e) => format!(
            "{{{},{}}}",
            jbool("ok", false),
            jstr("error", e.token())
        ),
    }
}

/// The `connector_route_set_applied(routesJson, isRecreate)` implementation
/// (N8) — shell ACK that `routes` is the route set now APPLIED to the
/// platform VpnConfig. `routesJson` = `{"routes":["0.0.0.0/0","a.b.c.d/p"]}`
/// (canonical `network` strings exactly as `connector_network_config()`
/// renders them). `isRecreate=false` records the INITIAL create()'s applied
/// set (arms the N8 comparison); `true` records a COMPLETED controlled
/// recreate (counts against `recreate.count`, arms the cooldown window).
/// After the ACK the live refresh re-compares desired-vs-applied, so the
/// `recreate.required` flag clears exactly when the shell's applied set
/// matches the desired one.
///
/// `applied_dns` optionally accompanies routes in the same JSON document:
/// `{"local_resolver_ip":"<bare IPv4 or empty>","search_domains":["example.com"]}`.
/// It is captured from the config submitted to create; empty IP means no native
/// DNS was submitted. A missing field keeps DNS unknown and cannot acknowledge
/// the live desired config. Production shell always sends it on both legs.
///
/// Failure tokens: `route-set-invalid` (malformed JSON / non-string entries /
/// missing `routes` field) or `no-connector`. The document is validated BEFORE
/// the connector lookup, so a malformed `routesJson` answers `route-set-invalid`
/// even with nothing running.
///
/// T0 e15ac: this legacy 2-arg signature is KEPT verbatim for API
/// compatibility (the NAPI `(routesJson, isRecreate)` binding keeps working);
/// it delegates to the kind-aware [`connector_route_set_applied_kind_json`] with
/// `initial` / `auto`. An explicitly EMPTY `routes` array is now a legal applied
/// set (see that entry point) — recording it is what lets a later,
/// default-ENABLED network raise the recreate signal.
pub fn connector_route_set_applied_json(routes_json: &str, is_recreate: bool) -> String {
    route_set_applied_entry(routes_json, move |handle, routes, dns| {
        handle.shared.ack_applied_platform_set(routes, dns,
            if is_recreate { RouteAckKind::Auto } else { RouteAckKind::Initial }, crate::sys::mono_ms());
    })
}

/// The kind-aware shell ACK — `connector_route_set_applied(routesJson,
/// isRecreate, kind?)` with the recreate KIND made explicit, for the shell that
/// performs USER-forced recreates on a live route toggle.
///
/// `kind` is one of:
/// - `initial` — the initial `create()` (legacy `isRecreate=false`);
/// - `auto` — a COMPLETED controlled recreate from the automatic
///   desired-set-divergence signal (legacy `isRecreate=true`): the ONLY kind that
///   spends the automatic budget ([`RECREATE_MAX`] = 3) and arms the
///   [`RECREATE_COOLDOWN_MS`] = 30s window;
/// - `user` — a recreate the USER forced (live route toggle). It records the
///   same applied set and clears the pending request but touches NO automatic
///   count / cooldown / exhausted state, so user toggles can never eat the
///   automatic churn budget (which stays fully available afterwards).
///
/// An ABSENT third NAPI argument is the legacy boolean, handled by
/// [`connector_route_set_applied_json`] — it does not reach this function. Any
/// other `kind` string is refused with `kind-invalid` (no silent fallback onto
/// the budget-spending kind).
///
/// `routes` is the EXACT set the shell captured as installed on the platform.
/// It is recorded verbatim, even when the current map/serial moved on in the
/// meantime: the ACK is evidence about the PLATFORM, not about the desired state,
/// so a stale ACK is accepted (never rejected) and simply keeps
/// `desired != applied`; the next gate refresh re-raises `recreate.required`.
/// `{"routes":[]}` is legal and meaningful: with an empty applied set recorded,
/// a later map that advertises a default-ENABLED network produces
/// `desired != applied` and therefore the recreate signal — without this ACK the
/// comparison would stay silent (`applied` = `None`).
///
/// Result: `{"ok":true,"recreate":{…}}` (same document as the legacy entry) or
/// `{"ok":false,"error":"kind-invalid"|"route-set-invalid"|"no-connector"}` —
/// checked in THAT order, so a request is fully validated before any state is
/// touched (a refused request mutates nothing and never even looks up the
/// running connector).
pub fn connector_route_set_applied_kind_json(routes_json: &str, kind: &str) -> String {
    let Some(kind) = RouteAckKind::parse(kind) else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "kind-invalid"));
    };
    route_set_applied_entry(routes_json, move |handle, routes, dns| {
        handle.shared.ack_applied_platform_set(routes, dns, kind, crate::sys::mono_ms());
    })
}

/// Shared body of the two ACK entries ([`connector_route_set_applied_json`] /
/// [`connector_route_set_applied_kind_json`]): validate the applied-set document,
/// resolve the running connector, record the ACK through `ack` and render the
/// frozen `{"ok":true,"recreate":{…}}` document. Validation happens BEFORE the
/// connector lookup, so a refused document answers `route-set-invalid` even with
/// nothing running and mutates nothing either way.
fn route_set_applied_entry(
    routes_json: &str,
    ack: impl FnOnce(&ConnectorHandle, Vec<String>, Option<(String, Vec<String>)>),
) -> String {
    let routes = match parse_route_set(routes_json) {
        Ok(r) => r,
        Err(_) => {
            return format!(
                "{{{},{}}}",
                jbool("ok", false),
                jstr("error", "route-set-invalid")
            )
        }
    };
    let dns = match parse_applied_dns(routes_json) {
        Ok(dns) => dns,
        Err(_) => return format!("{{{},{}}}", jbool("ok", false), jstr("error", "route-set-invalid")),
    };
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    ack(handle, routes, dns);
    let recreate = handle.shared.lock().recreate.clone();
    format!(
        "{{{},{}}}",
        jbool("ok", true),
        format!("\"recreate\":{}", recreate.to_json())
    )
}

/// `applied_dns` identifies native DNS in the VpnConfig submitted to create.
/// Empty IP explicitly means no native resolver was submitted; absent means
/// unknown (legacy route-only caller), never current desired DNS.
fn parse_applied_dns(json: &str) -> Result<Option<(String, Vec<String>)>, ConfigError> {
    let invalid = || ConfigError::Field { field: "applied_dns", reason: "expected IP and search-domain snapshot".into() };
    let Json::Obj(entries) = config::parse_document(json)? else { return Err(invalid()); };
    let Some((_, value)) = entries.iter().find(|(key, _)| key == "applied_dns") else { return Ok(None); };
    let Json::Obj(fields) = value else { return Err(invalid()); };
    let ip = fields.iter().find(|(key, _)| key == "local_resolver_ip")
        .map(|(_, value)| field_str(value, "applied_dns")).transpose()?.ok_or_else(invalid)?;
    if !ip.is_empty() && ip.parse::<std::net::Ipv4Addr>().is_err() { return Err(invalid()); }
    let Some((_, Json::Arr(values))) = fields.iter().find(|(key, _)| key == "search_domains") else { return Err(invalid()); };
    let domains = values.iter().map(|value| field_str(value, "applied_dns").map(str::to_string)).collect::<Result<Vec<_>, _>>()?;
    if ip.is_empty() && !domains.is_empty() { return Err(invalid()); }
    Ok(Some(ShellLocalDns { local_resolver_ip: ip.into(), local_resolver_ready: !ip.is_empty(),
        search_domains: domains, ..Default::default() }.platform_key()))
}

/// Parse the `{"routes":["a.b.c.d/p",...]}` argument of
/// [`connector_route_set_applied_json`]. The `routes` key must be present and
/// an array of strings (missing field / non-array / non-string entry ⇒ error).
/// An EMPTY array is VALID (T0 e15ac): an explicitly ACKed empty platform set is
/// a real state and is what arms the desired-vs-applied comparison for a later
/// default-enabled network. Duplicate entries are preserved verbatim — the set
/// is what the shell captured, not a normalized form.
fn parse_route_set(json: &str) -> Result<Vec<String>, ConfigError> {
    let doc = config::parse_document(json)?;
    let entries = match doc {
        Json::Obj(entries) => entries,
        _ => {
            return Err(ConfigError::Field {
                field: "(root)",
                reason: "expected a JSON object".into(),
            })
        }
    };
    for (key, val) in &entries {
        if key == "routes" {
            let items = match val {
                Json::Arr(items) => items,
                _ => {
                    return Err(ConfigError::Field {
                        field: "routes",
                        reason: "expected an array of network strings".into(),
                    })
                }
            };
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(field_str(item, "routes")?.to_string());
            }
            return Ok(out);
        }
    }
    Err(ConfigError::Field { field: "routes", reason: "missing field".into() })
}

/// Parse the `{"connect_addr":"ip:port"}` argument of
/// [`connector_start_with_socket_json`] and
/// [`connector_signal_socket_feed_json`].
fn parse_connect_addr(json: &str) -> Result<SocketAddr, ConfigError> {
    let doc = config::parse_document(json)?;
    let entries = match doc {
        Json::Obj(entries) => entries,
        _ => {
            return Err(ConfigError::Field {
                field: "(root)",
                reason: "expected a JSON object".into(),
            })
        }
    };
    for (key, val) in &entries {
        if key == "connect_addr" {
            let s = field_str(val, "connect_addr")?;
            return s.parse::<SocketAddr>().map_err(|_| ConfigError::Field {
                field: "connect_addr",
                reason: "expected ip:port".into(),
            });
        }
    }
    Err(ConfigError::Field { field: "connect_addr", reason: "missing field".into() })
}

/// The `connector_status()` implementation (always valid JSON, even with no
/// connector: a fresh disconnected snapshot).
pub fn connector_status_json() -> String {
    let slot = connector_slot();
    match slot.as_ref() {
        // The LIVE document already ends with the 0.0.34 `status_revision` tail
        // (see [`ConnectorHandle::status_json`]): it must not be appended twice.
        Some(handle) => handle.status_json(),
        None => with_status_revision(
            &ConnectorStatus {
                running: false,
                state: ConnState::Disconnected,
                started_at_unix: None,
                last_update_unix: None,
                peer_count: 0,
                route_count: 0,
                reconnects: 0,
                last_error: None,
                deadline: SessionDeadline::Unknown,
                wg_apply_failed: false,
                wg_apply_errors: 0,
                logout_ok: None,
                terminal: false,
                ice: IceOrchestratorSummary::default(),
                signal: SignalLinkStatus::default(),
                wg: crate::wg_device::WgDataplaneStatus::default(),
                recreate: RecreateStatus::default(),
                relay: RelayStatus::disabled(),
                // no connector at all ⇒ no relay carrier ⇒ no actual lane: the
                // honest `null` (an empty array would claim a carrier exists)
                peer_relays: None,
                // ... and no ICE orchestrator either: `null`, not `[]`
                ice_peers: None,
                // 0.0.26 gap 1: no mux either
                ice_mux: None,
            }
            .to_json(),
            // 0.0.34: the no-connector document carries the same tail field as
            // the live one (the shell reader's change detection must not have to
            // special case "no connector": the revision is process-monotonic
            // and stays valid across stop/start).
            crate::status_events::revision(),
        ),
    }
}

/// 0.0.34 (peer-status lag REPORT §5 F1's cheap read face): the status
/// revision ALONE — `{"revision":N}`.
///
/// Deliberately NOT a document: no connector slot is taken, no lock is
/// touched, no JSON document is assembled (the shell's wake/heartbeat policy
/// calls this several times per second and must never contend with a status
/// read). It answers "did any rendered status fact change since my last read?"
/// for the heartbeat tick path and for telemetry.
pub fn connector_status_revision_json() -> String {
    format!("{{\"revision\":{}}}", crate::status_events::revision())
}

// ---------------------------------------------------------------------------
// 006: additive native resource snapshot (read-only, non-blocking)
// ---------------------------------------------------------------------------

/// 006: the `wg` section of the resource document. DELIBERATELY not
/// collected — see the locking note on [`connector_resource_status_json`].
const WG_NOT_COLLECTED_JSON: &str = "{\"available\":false,\"reason\":\"not-collected\"}";

/// L5 peer-auth diagnostics: booleans and one enum token ONLY — never the
/// identity key, the bound token or any signature material.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PeerAuthSnapshot {
    /// The start config's `peer_auth_enabled` switch (fixed per generation).
    enabled: bool,
    /// The generation has an identity key (switch on + `peer_auth_key`).
    has_key: bool,
    /// `None` = the relay slot was busy at read time (unknown). `false` =
    /// the last advertised relay config carried no bound `authToken`.
    bound_token_present: Option<bool>,
    /// `Some("v1"|"v2")` = the protocol the installed credential advertises;
    /// `None` = no relay client, or the relay slot was busy.
    relay_protocol: Option<&'static str>,
}

/// 006: every scalar `connector_resource_status()` carries. An `Option` field
/// is "could not be read right now" and renders as JSON `null`; a present
/// value is measured OR known-disposed. NOTHING here is a key, URL, fd, id or
/// secret — counts only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ResourceSnapshot {
    /// `None` = the global connector slot was busy → even presence is unknown.
    present: Option<bool>,
    /// `None` = no connector handle exists (no generation to report).
    generation: Option<u64>,
    running: Option<bool>,
    /// `None` = the shared-state leaf was busy, or no handle exists.
    state: Option<&'static str>,
    starts_total: u64,
    stops_total: u64,
    /// An ICE orchestrator object exists (a real spawn built one). `false`
    /// with `present:false` ⇒ the counts are known zeros; `false` with a
    /// handle present (no orchestrator object — test construction) ⇒ they are
    /// `null` (unmeasured), never 0.
    ice_available: bool,
    /// `None` = the orchestrator leaf was busy → counts unknown.
    ice: Option<crate::peer_conn::IceResourceCounts>,
    ice_sockets_available: bool,
    /// `None` = no shell-fed protected-UDP source attached → both counts
    /// unmeasured. `Some((queued, taken))`: `queued` is `None` when the
    /// source's short queue lock was busy at read time (unknown, never a
    /// fabricated 0), while `taken` is the source's independent atomic and
    /// stays a measured number whenever the source object exists.
    ice_sockets: Option<(Option<usize>, u64)>,
    /// `None` = the global socket-supply slot itself was busy.
    supply: Option<crate::socket_supply::SupplyCounts>,
    relay_available: bool,
    relay_lanes: Option<usize>,
    relay_pending_opens: Option<usize>,
    relay_foreign: Option<usize>,
    /// `None` = the DNS lookup map was busy.
    dns_pending: Option<usize>,
    /// L5: `None` = the global connector slot was busy → even the switch is
    /// unknown. `Some(default)` with `present:false` = a known disposed state.
    peer_auth: Option<PeerAuthSnapshot>,
}

/// `"key":<n>` or `"key":null` (unknown).
fn jnum_opt(key: &str, v: Option<u64>) -> String {
    match v {
        Some(n) => jnum(key, n),
        None => format!("\"{key}\":null"),
    }
}

/// `"key":true|false` or `"key":null` (unknown).
fn jbool_opt(key: &str, v: Option<bool>) -> String {
    match v {
        Some(b) => jbool(key, b),
        None => format!("\"{key}\":null"),
    }
}

/// `"key":"..."` or `"key":null` (unknown / not applicable).
fn jstr_opt(key: &str, v: Option<&str>) -> String {
    match v {
        Some(s) => jstr(key, s),
        None => format!("\"{key}\":null"),
    }
}

impl ResourceSnapshot {
    fn to_json(&self) -> String {
        format!(
            "{{{},{},{},{},{},{},{},{},{}}}",
            jbool("ok", true),
            format!("\"connector\":{}", self.connector_json()),
            format!("\"ice\":{}", self.ice_json()),
            format!("\"ice_sockets\":{}", self.ice_sockets_json()),
            format!("\"socket_supply\":{}", self.supply_json()),
            format!("\"relay_carrier\":{}", self.relay_json()),
            format!("\"dns_lookups\":{}", self.dns_json()),
            format!("\"wg\":{}", WG_NOT_COLLECTED_JSON),
            format!("\"peer_auth\":{}", self.peer_auth_json()),
        )
    }

    fn connector_json(&self) -> String {
        format!(
            "{{{},{},{},{},{},{}}}",
            jbool_opt("present", self.present),
            jnum_opt("generation", self.generation),
            jbool_opt("running", self.running),
            jstr_opt("state", self.state),
            jnum("starts_total", self.starts_total),
            jnum("stops_total", self.stops_total),
        )
    }

    fn ice_json(&self) -> String {
        format!(
            "{{{},{},{},{},{}}}",
            jbool("available", self.ice_available),
            jnum_opt("sessions_present", self.ice.map(|c| c.sessions_present as u64)),
            jnum_opt("sessions_live", self.ice.map(|c| c.sessions_live as u64)),
            jnum_opt("sessions_stopped", self.ice.map(|c| c.sessions_stopped as u64)),
            jnum_opt("live_local_sockets", self.ice.map(|c| c.live_local_sockets as u64)),
        )
    }

    fn ice_sockets_json(&self) -> String {
        format!(
            "{{{},{},{}}}",
            jbool("available", self.ice_sockets_available),
            jnum_opt("queued", self.ice_sockets.and_then(|(queued, _)| queued).map(|n| n as u64)),
            jnum_opt("taken", self.ice_sockets.map(|(_, taken)| taken)),
        )
    }

    fn supply_json(&self) -> String {
        match self.supply {
            Some(s) => format!(
                "{{{},{},{}}}",
                jbool("installed", s.installed),
                jnum_opt("pending", s.pending.map(|n| n as u64)),
                jnum_opt("queued", s.queued.map(|n| n as u64)),
            ),
            None => "{\"installed\":null,\"pending\":null,\"queued\":null}".to_string(),
        }
    }

    fn relay_json(&self) -> String {
        format!(
            "{{{},{},{},{}}}",
            jbool("available", self.relay_available),
            jnum_opt("attached_lanes", self.relay_lanes.map(|n| n as u64)),
            jnum_opt("pending_opens", self.relay_pending_opens.map(|n| n as u64)),
            jnum_opt("foreign_clients", self.relay_foreign.map(|n| n as u64)),
        )
    }

    fn dns_json(&self) -> String {
        format!("{{{}}}", jnum_opt("pending_receivers", self.dns_pending.map(|n| n as u64)))
    }

    /// L5: the peer-auth diagnostics section. All four fields are `null` only
    /// while the global connector slot was busy (unknown); a disposed state is
    /// an honest switch-off with no relay credential.
    fn peer_auth_json(&self) -> String {
        match self.peer_auth {
            None => "{\"enabled\":null,\"has_key\":null,\"bound_token_present\":null,\
                     \"relay_protocol\":null}"
                .to_string(),
            Some(peer_auth) => format!(
                "{{{},{},{},{}}}",
                jbool("enabled", peer_auth.enabled),
                jbool("has_key", peer_auth.has_key),
                jbool_opt("bound_token_present", peer_auth.bound_token_present),
                jstr_opt("relay_protocol", peer_auth.relay_protocol),
            ),
        }
    }
}

/// 006: gather the resource snapshot with NON-BLOCKING probes only. The two
/// process-global surfaces (socket supply, DNS lookups) are read independently
/// of the connector slot, so they are still captured when the slot is busy or
/// empty; every connector-owned count then stays `null` (busy) or becomes a
/// known zero (no handle).
fn connector_resource_probe() -> ResourceSnapshot {
    let mut snap = ResourceSnapshot {
        starts_total: STARTS_TOTAL.load(Ordering::Acquire),
        stops_total: STOPS_TOTAL.load(Ordering::Acquire),
        supply: crate::socket_supply::installed_counts_try(),
        dns_pending: try_lock_poison(dns_lookups()).map(|g| g.len()),
        ..Default::default()
    };
    match try_lock_poison(&CONNECTOR) {
        // Global slot busy: presence itself is unknown → connector-owned
        // counts stay `null`, never a false 0.
        None => {}
        Some(slot) => {
            if let Some(handle) = slot.as_ref() {
                let handle = handle.clone();
                // release the global BEFORE taking any handle leaf
                drop(slot);
                snap.present = Some(true);
                snap.generation = Some(handle.generation);
                snap.running = Some(handle.shared.is_running());
                handle.fill_resource_probe(&mut snap);
            } else {
                // No connector installed: a KNOWN disposed state — every
                // connector-owned resource is an honest zero, not unknown.
                snap.present = Some(false);
                snap.running = Some(false);
                snap.ice_available = false;
                snap.ice = Some(crate::peer_conn::IceResourceCounts::default());
                snap.ice_sockets_available = false;
                snap.ice_sockets = Some((Some(0), 0));
                snap.relay_available = false;
                snap.relay_lanes = Some(0);
                snap.relay_pending_opens = Some(0);
                snap.relay_foreign = Some(0);
                // L5: no connector is an honest switch-off, not an unknown.
                snap.peer_auth = Some(PeerAuthSnapshot {
                    enabled: false,
                    has_key: false,
                    bound_token_present: Some(false),
                    relay_protocol: None,
                });
            }
        }
    }
    snap
}

/// 006: the ADDITIVE native resource snapshot — a read-only, non-blocking
/// document of the counts core still OWNS, for the shell's 60 s sample and the
/// 006 system-kill investigation.
///
/// Purely additive: `connector_status()` and its frozen field order are NOT
/// touched (separate function, separate NAPI export), and no cleanup
/// behaviour changes — the endpoint only observes.
///
/// ## Locking
/// Every acquisition is a NON-BLOCKING probe (`try_lock`), released before the
/// next one; no leaf is nested with another leaf, the relay leaves are never
/// read while the shared-state leaf is held, and there is no await anywhere.
/// A busy lock (or a poisoned one) is reported as JSON `null` = UNKNOWN —
/// never as a false `0`. `wg` is deliberately omitted: the only cheap WG read
/// (`WgPeerApplier::dataplane_status`) takes the device's shared inner lock
/// with a BLOCKING lock and copies per-peer rows, so it could contend with the
/// data-plane pump; `connector_status().wg` stays the WG read surface.
///
/// ## Schema (exact null semantics)
/// ```json
/// {"ok":true,
///  "connector":{"present":bool|null,"generation":n|null,"running":bool|null,
///               "state":"connecting"|...|null,"starts_total":n,"stops_total":n},
///  "ice":{"available":bool,"sessions_present":n|null,"sessions_live":n|null,
///         "sessions_stopped":n|null,"live_local_sockets":n|null},
///  "ice_sockets":{"available":bool,"queued":n|null,"taken":n|null},
///  "socket_supply":{"installed":bool|null,"pending":n|null,"queued":n|null},
///  "relay_carrier":{"available":bool,"attached_lanes":n|null,
///                   "pending_opens":n|null,"foreign_clients":n|null},
///  "dns_lookups":{"pending_receivers":n|null},
///  "peer_auth":{"enabled":bool|null,"has_key":bool|null,
///               "bound_token_present":bool|null,"relay_protocol":"v1"|"v2"|null},
///  "wg":{"available":false,"reason":"not-collected"}}
/// ```
/// - `connector.present` — `null` = the global connector slot was busy;
///   `false` = no connector is installed (a KNOWN disposed state, so EVERY
///   connector-owned count below is an honest zero); `true` = a handle exists.
/// - `connector.generation` — the handle's successful-start ordinal (unique
///   per start in this process); `null` when no handle exists. It is an
///   IDENTITY: `generation - 1` is NOT a live task/thread count.
/// - `connector.starts_total` / `stops_total` — process-cumulative successful
///   starts and completed stop transitions; always numbers (they outlive the
///   handle). Their DIFFERENCE is a net change, not a live resource count.
///   Growth between two samples = the process keeps starting connectors; a
///   single sample cannot prove a leak (normal stops set the flag and the
///   threads eventually exit).
/// - `ice.available` — an orchestrator object exists. With `present:false` the
///   four counts are known zeros; with `present:true` and `available:false` (a
///   handle built without an orchestrator object — test construction) they are
///   `null`: UNMEASURED, never a fabricated 0. `null` also when the leaf was
///   busy.
/// - `ice.sessions_*` — `sessions_present` counts retained `IceSession`
///   OBJECTS (including ones `stop_all` already stopped); `sessions_live`
///   counts started-and-not-stopped sessions; `sessions_stopped` counts
///   stopped-but-retained ones (a constructed-but-not-started session is in
///   `sessions_present` only).
/// - `ice.live_local_sockets` — fds (`fd >= 0`) the sessions still own, summed
///   over ALL retained sessions. After `stop_all` this is 0 while
///   `sessions_present` may stay > 0 (the objects are retained).
/// - `ice_sockets` — the protected-ICE queue depth (`queued`) and the
///   cumulative handed-out count (`taken`) of the shell-fed UDP source.
///   `present:false` ⇒ known zeros; `present:true` with `available:false` (no
///   shell-fed source attached) ⇒ both counts `null` (depth unmeasured — the
///   same fact the frozen `ice_sockets` section renders as `-1`). A `queued`
///   that is `null` while `available:true` means the source's queue lock was
///   held at read time (a feed/gather in flight): the depth is UNKNOWN while
///   `taken` (an independent atomic) stays a measured number.
/// - `socket_supply` — the GLOBAL per-dial request bridge: requests awaiting a
///   protect reply (`pending`) and requests not yet polled (`queued`).
///   `installed:false` is a known "no supply" (counts 0); all three fields are
///   `null` only while the global slot lock was busy. Read INDEPENDENTLY of
///   the connector slot, so it is captured with no connector at all.
/// - `relay_carrier` — attached WG relay lanes, in-flight lane opens and live
///   foreign relay clients. `available:false` (no carrier armed) ⇒ known
///   zeros; an individual `null` = that leaf was busy at read time.
/// - `dns_lookups.pending_receivers` — DNS requests whose oneshot receiver is
///   still registered (unpolled); read INDEPENDENTLY of the connector slot.
///   This is a depth, NOT evidence of a leak: an unpolled entry disappears on
///   the next poll or on `physical_network_changed`.
/// - `peer_auth` — L5 peer-auth diagnostics: the start switch (`enabled`),
///   whether this generation has an identity key (`has_key`), whether the last
///   advertised relay config carried a bound `authToken`
///   (`bound_token_present`), and the protocol version the installed relay
///   credential advertises (`relay_protocol`). Booleans and one enum token
///   only — **never** the key, the token or any signature bytes. `present:false`
///   is an honest switch-off with no credential; `null` means the global
///   connector slot (or the relay leaf) was busy at read time.
/// - No field carries a peer key, a relay URL, an fd number, a request id or
///   any secret — counts only.
pub fn connector_resource_status_json() -> String {
    connector_resource_probe().to_json()
}

/// The N5c socket-depth section appended to `connector_status()`.
///
/// `queued`/`taken` are the protected-UDP source's queue observables (see
/// [`ConnectorHandle::status_json`]); `-1` = no source attached. The retired
/// per-peer pool demand (`need_per_peer`) is gone with the shell pool (stage 4).
fn ice_sockets_section(queued: i64, taken: i64) -> String {
    format!(
        "\"ice_sockets\":{{\"queued\":{queued},\"taken\":{taken}}}"
    )
}

/// The full `connector_status()` text: `base` with the N5c socket-depth section
/// AND the 2026-10-09 ICE-snapshot freshness marks appended INSIDE its root
/// object (the base document's trailing `}` is replaced by
/// `,<ice_snapshot_stale>,<ice_snapshot_age_ms>,<ice_sockets>}`). Extracted so
/// the unit test exercises the SAME brace dance the status surface uses — a
/// hand-assembled fixture in the test would not have caught a missing closing
/// brace.
///
/// 2026-10-09 (`ice_snapshot_stale` / `ice_snapshot_age_ms`): the two marks are
/// added BEFORE the trailing `ice_sockets` section so that (a) every
/// pre-existing key keeps its bytes and its relative order (the base document
/// up to `ice_peers` is untouched) and (b) the document still ENDS with the
/// `ice_sockets` object — the trailing section the compatibility tests pin.
/// `ice_snapshot_stale` = `true` when the `ice`/`ice_peers`
/// values in this document are the LAST SUCCESSFUL sample rather than a fresh
/// read (the orchestrator lock was busy with a gather); `ice_snapshot_age_ms`
/// = `0` for a fresh read, the sample's age in ms when it is cached, and `null`
/// when there is no successful ICE read to age (this document's own "unknown")
/// — never a fabricated `0` age, never a negative sentinel (the crate's strict
/// config reader rejects negatives and the N2-H freeze-facts reader parses this
/// document with it) and never a silent empty ICE state.
fn with_ice_sockets_section(
    base: &str,
    queued: i64,
    taken: i64,
    ice_snapshot_stale: bool,
    ice_snapshot_age_ms: Option<u64>,
) -> String {
    let age = match ice_snapshot_age_ms {
        Some(ms) => ms.to_string(),
        None => "null".to_string(),
    };
    format!(
        "{},\"ice_snapshot_stale\":{},\"ice_snapshot_age_ms\":{},{}}}",
        &base[..base.len() - 1],
        ice_snapshot_stale,
        age,
        ice_sockets_section(queued, taken)
    )
}

/// 0.0.34 (peer-status lag REPORT §5 F1): the FULL `connector_status()` text
/// with the monotonic `status_revision` appended as the document's LAST field
/// (the same brace dance as [`with_ice_sockets_section`]: the trailing `}` is
/// replaced by `,"status_revision":N}`). Additive only — every pre-existing
/// field keeps its bytes and its position, and `ice_sockets` remains the last
/// section before the new tail.
///
/// The value is the process-monotonic [`crate::status_events::revision`]: it
/// bumps exactly when a RENDERED status fact changed (connector state/running/
/// error class, WG session established/expired, carrier attach/detach and the
/// carrier↔direct transitions, the per-peer ICE rendered facts, the relay
/// state/url, the peer set) and never on pure counters. It is the shell's
/// cheap change detector: a reader compares it instead of diffing the
/// document, and a publish can be skipped when it (and the rest of the
/// document's own inputs) did not move.
fn with_status_revision(base: &str, status_revision: u64) -> String {
    format!(
        "{},\"status_revision\":{}}}",
        &base[..base.len() - 1],
        status_revision
    )
}

/// The `connector_network_config()` implementation: read-only snapshot of
/// the shell-applicable subset of the last applied NetworkMap (tunnel
/// address/prefix, managed routes with the default-route mark, DNS servers,
/// peer summary — public keys + allowed-ips counts only). N2-H I2: the tail
/// carries the announced `stuns[].uri` list (the shell's exclusion-derivation
/// channel — see [`ShellNetworkConfig::stuns`]). 2026-10-12 upstream MTU
/// alignment: the final tail field is the announced `PeerConfig.mtu` when it
/// is usable on this platform (see [`ShellNetworkConfig::mtu`]). Always valid
/// JSON; with no connector or before the first map:
/// `{"available":false,"reason":"no-network-map"}`.
pub fn connector_network_config_json() -> String {
    let slot = connector_slot();
    match slot.as_ref() {
        Some(handle) => handle.network_config_json(),
        None => NO_NETWORK_MAP_JSON.to_string(),
    }
}

/// The `connector_routes_json()` document (decision B, internal helper — the
/// NAPI registration is a SEPARATE follow-up increment; nothing in `napi.rs`/ArkTS
/// changes here). Dedicated document, NOT an extension of the frozen
/// `connector_status()` / `connector_network_config()` shapes:
///
/// ```json
/// {
///   "available": true,
///   "serial": 42,
///   "selection": {"selected_routes":[],"deselected_routes":["HostInternal"],"deselect_all":false},
///   "networks": [
///     {"net_id":"HostInternal","networks":["192.168.50.0/24"],
///      "candidate_count":2,"enabled":false,"is_exit":false,"auto_apply":true}
///   ]
/// }
/// ```
///
/// The catalog is the UNFILTERED advertised route list of the last applied
/// NetworkMap, so a user-disabled network (and every one of its HA candidates)
/// stays visible with `enabled:false`; `selection` is the generation's startup
/// state verbatim.
///
/// `available` marks the MAP-SEEN state, not the route count: `available:true`
/// with the applied map's own `serial` — and `networks:[]` when that map
/// advertised no routes — is the honest "connected, no routes" catalog the UI
/// needs to distinguish from "no snapshot". `available:false` + `serial:0` +
/// `networks:[]` means "no route catalog": no connector, before the first map,
/// or after stop — never a fabricated empty-but-active state. No secrets:
/// NetIDs, prefixes and counts are public routing material.
///
/// Read-only and side-effect-free: plain mutex snapshot, no gate refresh, no
/// recreate bookkeeping, no network/IO.
pub fn connector_routes_json() -> String {
    let slot = connector_slot();
    match slot.as_ref() {
        Some(handle) => handle.routes_json(),
        None => routes_document(&RouteSelector::new(), None),
    }
}

/// The engine-side sink of the INTERACTIVE session extend — upstream
/// `Engine.ExtendAuthSession` (`client/internal/engine_authsession.go:83-107`)
/// ends by applying the server's own 3-state answer to the ONE deadline anchor
/// (`ApplySessionDeadline`, L102 → `sessionwatch`/status recorder).
///
/// This is that write, for the connector running in THIS process: the value
/// goes into exactly the same [`SessionDeadline`] the Login/Sync path folds
/// into (`apply_wire` semantics: `None` = no info → KEEP, `Some(0)` = expiry
/// disabled, `Some(t)` = new absolute deadline), so the published
/// `session_expiry` / `session_expires_at_unix` can never disagree with what
/// the server answered to the extend.
///
/// `true` = a connector was running here and holds the new anchor; `false` =
/// no connector in this process. The caller ([`crate::account_auth`]'s extend
/// job) still hands the server's answer back to whoever asked: in the shell
/// split the extend runs in the UI process (the only one with the SSO
/// surface), whose connector slot is empty by construction, so the `false`
/// branch is the production case and the UI displays the returned deadline.
pub fn session_deadline_apply_live(wire: Option<i64>) -> bool {
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return false;
    };
    handle.shared.lock().deadline.apply_wire(wire);
    true
}

/// The LIVE route-selection update (T0 e15ac): `selectionJson` is the RAW
/// selector document — the exact shape [`RouteSelector::to_json`] emits,
/// `{"selected_routes":[...],"deselected_routes":[...],"deselect_all":bool}`
/// (missing keys = empty/false; an empty or `null` document = the all-default
/// selector). It is consumed by the SAME strict parser as the persisted state
/// document and the start config ([`RouteSelector::from_json`]): duplicate known
/// keys, wrong value types and non-object documents are REJECTED, and a rejected
/// request mutates NOTHING (no partial selection, no WG/device call).
///
/// Unlike the start-config field this is a RUNTIME setter: the running connector
/// re-filters the routes it already advertised, rebuilds its shell snapshot and
/// re-applies the WG managed routes, serialized with the map pipeline — a toggle
/// therefore needs NO restart. The user-forced platform recreate a live route
/// change may still require (the HarmonyOS VPE fixes its route set at
/// `create()` time) is a SEPARATE, `user`-kind ACK
/// ([`connector_route_set_applied_kind_json`]) that never spends the automatic
/// recreate budget.
///
/// Result (fixed key order, always valid JSON):
///
/// ```json
/// {"ok":true,"available":true,"changed":true,
///  "desired_routes":["172.16.0.0/12"],"recreate_needed":true}
/// ```
///
/// - `ok:false` + `error` — one of `no-connector` (nothing running),
///   `selection-invalid` (parser refused; nothing mutated) or
///   `wg-apply-failed` (selection + snapshot were updated, the WG seam refused
///   the routes: the state now names a route set the data plane does not have,
///   `wg_apply_failed` stays latched — fail closed).
/// - `available` — a NetworkMap was applied, so the selection was filtered
///   against the advertised catalog and the seams were updated. With no map the
///   selection is stored for the NEXT map and `available:false` is returned: no
///   applied route set is claimed.
/// - `changed` — the stored selection actually differs from the previous one (an
///   identical re-send is still applied, idempotently, and reports `false`).
/// - `desired_routes` — the EFFECTIVE route set after the update, in map order
///   with the default-route gate applied: exactly the list the platform config
///   should hold (empty with no map).
/// - `recreate_needed` — the platform route set must be replaced for
///   `desired_routes` to take effect: no applied set was ever ACKed, or the
///   desired PREFIX SET differs from the ACKed one. An HA candidate/owner swap
///   that keeps the same prefixes needs NO OS replace. This is the raw need; the
///   automatic budget/cooldown governing the auto recreate path is unchanged and
///   reported separately by `connector_status().recreate`.
///
/// On a rejected request (`no-connector` / `selection-invalid`) the four
/// informational fields carry the no-claim values (`false`/`false`/`[]`/`false`);
/// only `wg-apply-failed` reports the real post-update facts, because there the
/// mutation DID happen. The frozen `connector_status()` /
/// `connector_network_config()` documents are NOT touched — this is a separate
/// document (the NAPI registration lands with the shell-side owner).
pub fn connector_route_selection_set_json(selection_json: &str) -> String {
    let selection = match RouteSelector::from_json(selection_json) {
        Ok(selection) => selection,
        Err(_) => {
            return route_selection_result_json(
                false,
                Some("selection-invalid"),
                &RouteSelectionOutcome::default(),
            )
        }
    };
    let slot = connector_slot();
    let Some(handle) = slot.as_ref() else {
        return route_selection_result_json(
            false,
            Some("no-connector"),
            &RouteSelectionOutcome::default(),
        );
    };
    let outcome = handle.shared.route_selection_set_at(selection, handle.wg.as_ref());
    let error = outcome.wg_apply_failed.then_some("wg-apply-failed");
    route_selection_result_json(error.is_none(), error, &outcome)
}

/// Render the `connector_route_selection_set_json` document: fixed key order
/// `ok` / `error` (only on failure) / `available` / `changed` /
/// `desired_routes` / `recreate_needed`. The informational fields are ALWAYS
/// present so the shell never has to guess; see the entry point for what they
/// claim on a rejected request.
fn route_selection_result_json(
    ok: bool,
    error: Option<&'static str>,
    outcome: &RouteSelectionOutcome,
) -> String {
    let mut out = String::from("{");
    out.push_str(&jbool("ok", ok));
    if let Some(error) = error {
        out.push(',');
        out.push_str(&jstr("error", error));
    }
    out.push(',');
    out.push_str(&jbool("available", outcome.available));
    out.push(',');
    out.push_str(&jbool("changed", outcome.changed));
    out.push_str(",\"desired_routes\":[");
    for (index, route) in outcome.desired_routes.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!("\"{}\"", crate::util::json_escape(route)));
    }
    out.push_str("],");
    out.push_str(&jbool("recreate_needed", outcome.recreate_needed));
    out.push('}');
    out
}

/// N2-H (design §4.0): the session knowledge the device collector freezes
/// from that the two PUBLIC connector documents deliberately do NOT carry —
/// `netbird_config.stuns[]` and the management dial address. The §5.2 frozen
/// contract of `connector_status()` / `connector_network_config()` is
/// untouched: this is an internal (non-JSON) accessor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoreFreezeInputs {
    /// The shell-resolved address every protected management dial connects
    /// to. `None` = the unprotected dev dial has no fixed address, or no
    /// connector is running — the collector records the reasoned gap.
    pub management_dial: Option<SocketAddr>,
    /// `netbird_config.stuns[]` as parsed by the ICE orchestrator
    /// (`crate::ice::parse_stun_uri`): the set core gathers against, with
    /// unusable URIs already dropped by that parser.
    pub stuns: Vec<crate::ice::StunServer>,
}

impl ConnectorHandle {
    /// This session's INTERNAL N2-H freeze inputs (see [`CoreFreezeInputs`]).
    fn core_freeze_inputs(&self) -> CoreFreezeInputs {
        CoreFreezeInputs {
            management_dial: self.management_dial,
            stuns: self.shared.stuns(),
        }
    }
}

/// The installed connector's INTERNAL N2-H freeze inputs — the ONE read the
/// device collector's production host ([`crate::n2h_collector::WgFeedHost`])
/// performs, at arm time (design §4.0: freeze instant = arm instant, so the
/// stun set of the LAST applied sync is what gets frozen). No connector ⇒
/// empty inputs, and the collector then records honest reasoned absences
/// (fail-closed; never an invented address).
pub fn core_freeze_inputs() -> CoreFreezeInputs {
    match connector_slot().as_ref() {
        Some(handle) => handle.core_freeze_inputs(),
        None => CoreFreezeInputs::default(),
    }
}

/// Enable diagnostic destination counts for this connector session. The same
/// bounded destination parser used by the collector validates the ticket.
pub fn n2_tun_dest_configure_json(options_json: &str) -> String {
    let options = match crate::n2h_collector::ArmOptions::parse_json(options_json) {
        Ok(options) if !options.n2_capture_32.is_empty() => options,
        _ => return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-targets")),
    };
    let outer = match config::parse_document(options_json) {
        Ok(Json::Obj(fields)) => {
            let Some((_, value)) = fields.iter().find(|(key, _)| key == "n2_outer_destinations") else {
                return format!("{{{},{}}}", jbool("ok", false), jstr("error", "outer-destinations-required"));
            };
            let Json::Arr(items) = value else {
                return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
            };
            if items.is_empty() || items.len() > 128 {
                return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
            }
            let mut outer = Vec::new();
            for item in items {
                let Json::Str(text) = item else {
                    return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
                };
                let Some((proto_text, destination)) = text.split_once('/') else {
                    return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
                };
                let proto = match proto_text { "tcp" => 6, "udp" => 17, _ => {
                    return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
                } };
                let Some((ip_text, port_text)) = destination.rsplit_once(':') else {
                    return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
                };
                let Ok(ip) = ip_text.parse::<std::net::Ipv4Addr>() else {
                    return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
                };
                let Ok(port) = port_text.parse::<u16>() else {
                    return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
                };
                let tuple = (ip.octets(), proto, port);
                if port == 0 || !options.n2_capture_32.contains(&tuple.0) || outer.contains(&tuple) {
                    return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations"));
                }
                outer.push(tuple);
            }
            outer
        }
        _ => return format!("{{{},{}}}", jbool("ok", false), jstr("error", "invalid-outer-destinations")),
    };
    let slot = connector_slot();
    let Some(feed) = slot.as_ref().and_then(|handle| handle.wg_feed.as_ref()) else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "no-connector"));
    };
    if !feed.set_n2_destination_targets(options.n2_capture_32) {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "tun-already-attached"));
    }
    if !feed.set_n2_outer_targets(outer) {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "tun-already-attached"));
    }
    format!("{{{}}}", jbool("ok", true))
}

/// A control is only possible while the N2 diagnostic destination tee and
/// data plane are live. The caller owns fd and must close it after this call.
pub fn n2_control_send_json(fd: i32, destination: &str, proto: &str, id: &str) -> String {
    let tee = {
        let slot = connector_slot();
        slot.as_ref().and_then(|handle| handle.wg_feed.as_ref())
            .and_then(|feed| feed.n2_control_tee())
    };
    let Some(tee) = tee else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "not-armed-or-no-tun"));
    };
    match crate::n2_control::send(&tee, fd, destination, proto, id) {
        Ok(line) => {
            crate::hilog::emit(&line);
            format!("{{{},{}}}", jbool("ok", true), jstr("status", tee.control_status(id)))
        }
        Err(error) => format!("{{{},{}}}", jbool("ok", false), jstr("error", error)),
    }
}

pub fn n2_control_status_json(id: &str) -> String {
    let tee = {
        let slot = connector_slot();
        slot.as_ref().and_then(|handle| handle.wg_feed.as_ref())
            .and_then(|feed| feed.n2_control_tee())
    };
    let Some(tee) = tee else {
        return format!("{{{},{}}}", jbool("ok", false), jstr("error", "not-armed-or-no-tun"));
    };
    format!("{{{},{},{}}}", jbool("ok", true), jstr("status", tee.control_status(id)),
        jnum("leaks", tee.leak_count()))
}

// ---------------------------------------------------------------------------
// N2 T5a「B 断流刺激」(preregistration v4 §4 B column / §7 T5a)
// ---------------------------------------------------------------------------

/// The hostname of the last protected DNS resolution the shell asked for.
/// The D stimulus re-queries exactly this host (the class's own current
/// query); with none there is nothing to re-query and D answers `no-target`
/// instead of inventing a name.
fn last_dns_host() -> &'static Mutex<String> {
    static LAST_DNS_HOST: OnceLock<Mutex<String>> = OnceLock::new();
    LAST_DNS_HOST.get_or_init(|| Mutex::new(String::new()))
}

/// The connector-side half of the stimulus: the classes no socket-level
/// syscall can break.
///
/// * `I` — drop every peer's current ICE session and rearm negotiation
///   (`PeerIceOrchestrator::break_ice`): the session's dup sockets are closed
///   and the next pump re-gathers/re-checks. That is the frozen
///   "endpoint-directed break → re-check" for the ICE class.
/// * `Wb` / `Ws` — drop every peer's currently selected WG path
///   (`WgPeerApplier::reset_peer_paths`): endpoint cleared, the selected
///   egress duplicate closed, the handshake campaign reset, so the next ICE
///   nomination re-attaches a fresh selected socket and re-handshakes over it.
///   LIMIT: this does NOT close the base device socket (`wg_fwd_open` dup) —
///   that fd has no core-side rebuild path (the shell re-feeds it via
///   `connector_wg_socket_feed`), so a Wb-only peer stays pathless until ICE
///   nominates again.
/// * `D` — force ONE fresh protected DNS query for the remembered host (new
///   protected fd, new `N2_SOCK` registration, own receipt line).
struct ConnectorStimulusSink;

impl crate::n2_stimulus::Sink for ConnectorStimulusSink {
    fn act(&self, kind: &str) -> usize {
        // Never hold the connector slot while locking the orchestrator/WG
        // seam (the stop path takes them in this order too).
        let handle = {
            let slot = connector_slot();
            slot.as_ref().cloned()
        };
        let Some(handle) = handle else { return 0 };
        match kind {
            "I" => handle.ice.lock_poison().break_ice(crate::sys::mono_ms()),
            "Wb" | "Ws" => handle.wg.reset_peer_paths(),
            "D" => force_protected_dns_requery(&handle),
            _ => 0,
        }
    }
}

/// D: one fresh protected query on the SAME hostname the session last
/// resolved. `0` = nothing to act on (no remembered host, no protected socket
/// supply, no resolver) — the caller records `no-target`, never a fake apply.
fn force_protected_dns_requery(handle: &Arc<ConnectorHandle>) -> usize {
    let host = last_dns_host().lock_poison().clone();
    if host.is_empty() {
        return 0;
    }
    let Some(supply) = handle.socket_source.as_ref().and_then(|source| source.socket_supply()) else {
        return 0;
    };
    if supply.dns_servers().is_empty() {
        return 0;
    }
    let runtime = handle.runtime.clone();
    // NOT `start_dns_lookup`: nothing polls that id, so the receipt is emitted
    // here instead and the lookup map stays free of orphan entries.
    runtime.spawn(async move {
        let started = std::time::Instant::now();
        let outcome = crate::protected_dns::resolve(&host, &supply).await;
        let (result, detail) = match outcome {
            Ok(ip) => ("ok", ip.to_string()),
            Err(error) => ("failed", error.to_string()),
        };
        hilog::emit(&format!(
            "N2_STIMULUS_DNS|host={host}|result={result}|detail={}|elapsed_ms={}|diag=true|is_evidence=false",
            detail.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_') {
                c
            } else {
                '_'
            }).collect::<String>(),
            started.elapsed().as_millis()));
    });
    1
}

/// N2 T5a: apply one outer-stream stimulus and answer the shell. See
/// [`crate::n2_stimulus`] for the frozen scope, the gating and the marker.
pub fn n2_stimulus_json(kind: &str, id: &str) -> String {
    let outcome = crate::n2_stimulus::apply(kind, id);
    format!(
        "{{{},{},{},{},{},{}}}",
        jbool("ok", outcome.result == "applied"),
        jstr("result", outcome.result),
        jstr("reason", &outcome.reason),
        jinum("target_fd", outcome.target_fd as i64),
        jstr("remote", &outcome.remote),
        jstr("line", &outcome.line)
    )
}

// ---------------------------------------------------------------------------
// N2 P4「A 列生产事件触发原语」(v4.1 §4 A 列操作性定义) + P5 夹心编排
// ---------------------------------------------------------------------------

/// The connector-side seam of the A-column trigger (P4). It resolves the live
/// connector through the slot at call time (never holds one), so it can never
/// outlive its session.
///
/// * `M` — ONE `GetServerKey` on the EXISTING logged-in management client
///   (`logout_slot` holds a clone whose tonic `Channel` is the same connection
///   the Sync stream runs over). NO new dial and NO new `Sync` stream: a fresh
///   stream is exactly the recreate-risk shape the frozen text forbids.
/// * `D` — the existing D requery primitive (`force_protected_dns_requery`),
///   one fresh protected query on a new protected fd; the `N2_DNS` receipt it
///   emits is the authoritative device record of the query.
/// * `R` — arms the [`crate::n2_a_event::R_WAIT_MS`] timeout on the session's
///   own runtime; the relay reader calls back when the server-driven
///   HealthCheck is answered.
/// * `S` — N2 T7a (item 5, frozen v4.1 §4 S row (i)): arms the
///   [`crate::n2_a_event::S_WAIT_MS`] timeout on the session's own runtime and
///   sends NOTHING. The registered signal receive watchdog calls back when it
///   sends its NEXT natural silence-triggered HEARTBEAT
///   ([`crate::n2_a_event::natural_heartbeat_about_to_send`] /
///   `natural_heartbeat_sent` from `signal.rs`), so only a production frame
///   the client would have sent anyway can complete the event.
struct ConnectorATrigger;

impl crate::n2_a_event::Trigger for ConnectorATrigger {
    fn management_round_trip(&self) -> Result<(), String> {
        // Never hold the connector slot across the RPC.
        let (handle, client) = {
            let slot = connector_slot();
            let Some(handle) = slot.as_ref().cloned() else { return Err("no-connector".into()) };
            let client = handle.logout_slot.lock_poison().clone();
            (handle, client)
        };
        let Some(mut client) = client else {
            return Err("no-live-management-connection".into());
        };
        let runtime = handle.runtime.clone();
        let waited = runtime.block_on(async {
            tokio::time::timeout(
                core::time::Duration::from_millis(crate::n2_a_event::M_RPC_WAIT_MS),
                client.get_server_key(),
            )
            .await
        });
        match waited {
            Ok(Ok(_key)) => Ok(()),
            // Sanitized class token only — never server text, never key bytes.
            Ok(Err(error)) => Err(format!("management-rpc-{}", ErrorClass::from_management(&error).as_str())),
            Err(_) => Err("management-rpc-timeout".into()),
        }
    }

    fn dns_requery(&self) -> Result<(), String> {
        let handle = { connector_slot().as_ref().cloned() };
        let Some(handle) = handle else { return Err("no-connector".into()) };
        if force_protected_dns_requery(&handle) == 0 {
            return Err("no-target".into());
        }
        Ok(())
    }

    fn arm_s_watch(&self, id: &str, wait_ms: u64, seq: u64) -> Result<(), String> {
        let handle = { connector_slot().as_ref().cloned() };
        let Some(handle) = handle else { return Err("no-connector".into()) };
        let id = id.to_string();
        handle.runtime.spawn(async move {
            tokio::time::sleep(core::time::Duration::from_millis(wait_ms)).await;
            // The (id, seq) pair makes a stale timer harmless: it can only
            // complete the watch it was armed for.
            let _ = crate::n2_a_event::s_watch_timeout(&id, seq);
        });
        Ok(())
    }

    fn arm_healthcheck_watch(&self, id: &str, wait_ms: u64, seq: u64) -> Result<(), String> {
        let handle = { connector_slot().as_ref().cloned() };
        let Some(handle) = handle else { return Err("no-connector".into()) };
        let id = id.to_string();
        handle.runtime.spawn(async move {
            tokio::time::sleep(core::time::Duration::from_millis(wait_ms)).await;
            // The (id, seq) pair makes a stale timer harmless: it can only
            // complete the watch it was armed for.
            let _ = crate::n2_a_event::r_watch_timeout(&id, seq);
        });
        Ok(())
    }
}

/// N2 P4: apply one A-column trigger and answer the shell. See
/// [`crate::n2_a_event`] for the frozen scope, the gating and the marker.
pub fn n2_a_event_json(kind: &str, id: &str) -> String {
    let outcome = crate::n2_a_event::apply(kind, id);
    let ok = matches!(outcome.result, "sent" | "armed" | "requery" | "observed");
    format!(
        "{{{},{},{},{},{},{},{}}}",
        jbool("ok", ok),
        jstr("result", outcome.result),
        jstr("reason", &outcome.reason),
        jstr("kind", &outcome.kind),
        jinum("fd", outcome.fd as i64),
        jinum("dup_fd", outcome.dup_fd as i64),
        jstr("line", &outcome.line)
    )
}

/// N2 P5: register one PRE sandwich leg (called by the shell BEFORE it sends
/// the pre control). `marker` is the pre control's id and `post_marker` the
/// POST control's own (different) id — N2 T7a item 1. The core keeps the
/// ordering verdict.
pub fn n2_sandwich_pre_json(kind: &str, marker: &str, post_marker: &str) -> String {
    let outcome = crate::n2_sandwich::pre(kind, marker, post_marker);
    format!(
        "{{{},{},{},{},{}}}",
        jbool("ok", outcome.result == "registered"),
        jstr("result", outcome.result),
        jstr("reason", &outcome.reason),
        jstr("kind", &outcome.kind),
        jstr("marker", &outcome.marker)
    )
}

/// N2 P5: close one leg with the shell's post outcome (`observed` = the post
/// control HIT, `unsat` = one of the named misses). `marker` is the POST
/// control's own marker (N2 T7a item 1), exactly the one `n2_sandwich_poll`
/// handed back.
pub fn n2_sandwich_post_json(kind: &str, marker: &str, result: &str, reason: &str) -> String {
    let outcome = crate::n2_sandwich::post(kind, marker, result, reason);
    format!(
        "{{{},{},{},{},{}}}",
        jbool("ok", outcome.result != "rejected"),
        jstr("result", outcome.result),
        jstr("reason", &outcome.reason),
        jstr("kind", &outcome.kind),
        jstr("marker", &outcome.marker)
    )
}

/// N2 P5: which legs are ready for their POST control right now. Called on
/// every shell watcher tick while armed; also closes legs whose first
/// production send never arrived within the documented bound.
pub fn n2_sandwich_poll_json() -> String {
    let posts = crate::n2_sandwich::poll(crate::sys::mono_ms());
    let items = posts
        .iter()
        .map(|post| format!("{{{},{}}}", jstr("kind", &post.kind), jstr("marker", &post.marker)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{},\"posts\":[{}]}}", jbool("ok", true), items)
}

// ---------------------------------------------------------------------------
// N2 第一批 C/D 列「App 侧切网夹心」(2026-09-29)
// ---------------------------------------------------------------------------
//
// The host issues the plan over the `n2_cd_plan` private channel while it still
// has a live link (Wi-Fi). Everything after that happens on the device, inside
// the armed session: the shell sends the pre control through the production
// opener, the network observer reports the switch, the core observes the kind's
// production receipt (a NEW live registration of that class) and the shell
// sends the post control. The core owns the ordering verdict; the shell owns
// the platform I/O.

/// Accept one C/D switching-sandwich plan. `start_verdict` is the SHELL's
/// start-network classification (empty = the column's expected starting bearer
/// was measured). Answers `{ok,result,reason,id,pre_marker,post_marker,line}`.
#[allow(clippy::too_many_arguments)]
pub fn n2_cd_plan_json(id: &str, column: &str, kind: &str, rep: i32, target: &str,
    net_before: &str, local_before: &str, start_verdict: &str) -> String {
    let rep = if rep < 0 { 0 } else { rep as u32 };
    let outcome = crate::n2_cd::plan(crate::sys::mono_ms(), id, column, kind, rep, target,
        net_before, local_before, start_verdict);
    format!(
        "{{{},{},{},{},{},{},{}}}",
        jbool("ok", outcome.result == "planned"),
        jstr("result", outcome.result),
        jstr("reason", &outcome.reason),
        jstr("id", &outcome.id),
        jstr("pre_marker", &format!("{id}-pre")),
        jstr("post_marker", &format!("{id}-post")),
        jstr("line", &outcome.line)
    )
}

/// The shell's verdict of the PRE control (`hit` only when its bounded wait saw
/// the core tee's HIT).
pub fn n2_cd_pre_json(id: &str, result: &str, reason: &str) -> String {
    let outcome = crate::n2_cd::pre(crate::sys::mono_ms(), id, result, reason);
    cd_outcome_json(&outcome)
}

/// D column: the Wi-Fi → cellular PREPARATION hop (`verdict` = the shell's
/// named refusal token, empty when the hop was measured). Recorded, never the D
/// measurement: no control is sent for it and it does not open the recovery
/// gate.
pub fn n2_cd_prepare_json(id: &str, verdict: &str, net_after: &str, local_after: &str) -> String {
    let outcome = crate::n2_cd::prepare(crate::sys::mono_ms(), id, verdict, net_after,
        local_after);
    cd_outcome_json(&outcome)
}

/// D column: the preparation's recovery on the cellular side (the shell's
/// `VPN_NETWORK_RECOVERED`). Only then is the plan in position for the FORMAL
/// switch back to Wi-Fi.
pub fn n2_cd_ready_json(id: &str) -> String {
    let outcome = crate::n2_cd::ready(crate::sys::mono_ms(), id);
    cd_outcome_json(&outcome)
}

/// The shell's switch report WITH the identity baseline the receipt verdict
/// needs: `verdict` is the pure module's direction verdict (empty = the
/// measured transition matches the column), `net_id_after` the NEW network's
/// platform net id, and `identity_at_switch` the OLD network's live
/// registration of this kind as the `N2_SOCK` receipt names it —
/// `(fd = shell original, dup_fd = core-owned descriptor, generation =
/// protect_generation)`. A missing/negative pair is `None`: the core then
/// closes the plan `unsat|switch-identity-required` (fail-closed) instead of
/// falling back to the process-global registration counter.
#[allow(clippy::too_many_arguments)]
pub fn n2_cd_switch_identified_json(id: &str, verdict: &str, net_after: &str, local_after: &str,
    net_id_after: i64, identity_fd: i32, identity_dup_fd: i32, identity_generation: i64) -> String {
    let net_id_after = if net_id_after < 0 { 0 } else { net_id_after as u64 };
    let generation = if identity_generation < 0 { 0 } else { identity_generation as u64 };
    let identity = if identity_fd >= 0 && identity_dup_fd >= 0 && identity_generation >= 0 {
        Some(crate::n2_cd::Identity::new(identity_fd, identity_dup_fd, generation))
    } else {
        None
    };
    let outcome = crate::n2_cd::switch_identified(crate::sys::mono_ms(), id, verdict, net_after,
        local_after, net_id_after, identity);
    cd_outcome_json(&outcome)
}

/// N2 C/D: the identity of the LIVE registration of one outer class, as the
/// `N2_SOCK` receipts name it — `{ok,fd,dup_fd,generation,net_id}` where `fd`
/// is the shell's original descriptor, `dup_fd` the core-owned copy and
/// `generation` the shell's `protect_generation`.
///
/// This is the read-only seam the switch report is fed from: the platform net
/// id is the shell's own measurement, but the `dup_fd`/generation of the
/// registration the receipt must differ from can only come from the armed
/// trace. Nothing is emitted and no state is created — an unarmed session (or a
/// class without a live registration) answers `{ok:false,error:"no-live-registration"}`,
/// and the shell then reports `-1`/`-1`/`-1` so the core fail-closes by name.
pub fn n2_cd_identity_json(kind: &str) -> String {
    match crate::n2_socket_trace::live_identity(kind) {
        Some((fd, dup_fd, generation, net_id)) => format!(
            "{{{},{},{},{},{}}}",
            jbool("ok", true),
            jinum("fd", fd as i64),
            jinum("dup_fd", dup_fd as i64),
            jnum("generation", generation),
            jnum("net_id", net_id)
        ),
        None => format!("{{{},{}}}", jbool("ok", false),
            jstr("error", "no-live-registration")),
    }
}

/// One watcher-tick step of the plan. `{ok,step,phase,id,kind,column,fd,dup_fd,remote,
/// marker,result,reason,line}`; `step=receipt` means "send the POST control with
/// `marker` now", `step=pre` "send the PRE control with `marker` now",
/// `step=recover` "the tee HIT the pre: recover the production connections".
pub fn n2_cd_poll_json() -> String {
    let step = crate::n2_cd::poll(crate::sys::mono_ms());
    format!(
        "{{{},{},{},{},{},{},{},{},{},{},{},{},{}}}",
        jbool("ok", true),
        jstr("step", step.step),
        jstr("phase", &step.phase),
        jstr("id", &step.id),
        jstr("kind", &step.kind),
        jstr("column", &step.column),
        jinum("fd", step.fd as i64),
        jinum("dup_fd", step.dup_fd as i64),
        jstr("remote", &step.remote),
        jstr("marker", &step.marker),
        jstr("result", &step.result),
        jstr("reason", &step.reason),
        jstr("line", &step.line)
    )
}

/// Close the plan with the shell's post-control verdict (`observed` requires the
/// core tee's HIT and it must follow the receipt).
pub fn n2_cd_post_json(id: &str, result: &str, reason: &str) -> String {
    let outcome = crate::n2_cd::post(crate::sys::mono_ms(), id, result, reason);
    cd_outcome_json(&outcome)
}

fn cd_outcome_json(outcome: &crate::n2_cd::Outcome) -> String {
    format!(
        "{{{},{},{},{},{}}}",
        jbool("ok", outcome.result != "rejected"),
        jstr("result", outcome.result),
        jstr("reason", &outcome.reason),
        jstr("id", &outcome.id),
        jstr("line", &outcome.line)
    )
}

/// N2 C/D: configure the armed-only app-internal evidence ring. Validation
/// only; `{ok}` / `{ok:false,error}`.
pub fn n2_ring_configure_json(path: &str, max_bytes: i64, segments: i64) -> String {
    let max_bytes = if max_bytes < 0 { 0 } else { max_bytes as u64 };
    let segments = if segments < 0 { 0 } else { segments as u32 };
    match crate::n2_ring::configure(path, max_bytes, segments) {
        Ok(()) => format!("{{{}}}", jbool("ok", true)),
        Err(error) => format!("{{{},{}}}", jbool("ok", false), jstr("error", error)),
    }
}

/// N2 C/D: append ONE shell-side line verbatim to the ring. Silent no-op while
/// the ring is unconfigured (the core's own lines ride `hilog::emit`).
pub fn n2_ring_append_json(line: &str) -> String {
    crate::n2_ring::append(line);
    format!("{{{},{}}}", jbool("ok", true), jbool("enabled", crate::n2_ring::enabled()))
}

/// N2 C/D: disable the ring (every arming change / teardown). The FILE stays —
/// the operator still has to fetch it.
pub fn n2_ring_disable_json() -> String {
    crate::n2_ring::disable();
    format!("{{{}}}", jbool("ok", true))
}

/// N2 C/D: the current ring counters as one `N2_RING_STATS` line (emitted here,
/// so the line is itself recorded in the ring) plus the machine-readable view.
pub fn n2_ring_status_json() -> String {
    let line = crate::n2_ring::status_line_now();
    crate::hilog::emit(&line);
    format!("{{{},{},{}}}", jbool("ok", true), jbool("enabled", crate::n2_ring::enabled()),
        jstr("line", &line))
}

/// N2 C/D: the ring's head/tail/failure/gap MANIFEST as one `N2_RING_MANIFEST`
/// line. Like the status line it is emitted through [`crate::hilog::emit`], so
/// the manifest request is itself recorded in the ring, and the same line comes
/// back in the reply: `{ok,enabled,line}`.
pub fn n2_ring_manifest_json() -> String {
    let line = crate::n2_ring::manifest_line_now();
    crate::hilog::emit(&line);
    format!("{{{},{},{}}}", jbool("ok", true), jbool("enabled", crate::n2_ring::enabled()),
        jstr("line", &line))
}

/// N2 C/D: one seq-paged dump. The request document is the core's own
/// (`{"from_seq":N,"to_seq":N,"count":N,"session":"…"}`; the legacy
/// `{"start":<line index>}` form is refused with
/// `legacy-start-index-unsupported`) and the reply is
/// `{ok,result,reason,from_seq,to_seq,count,emitted,frozen_tail_seq,first_seq,
/// last_seq,records,bytes,malformed,lost_records,overflow,acked_seq,
/// lines:[…],"summary":"…"}`.
///
/// `acked_seq` is the retrieved watermark AS IT STANDS (the shell mirrors it in
/// its receipt, which therefore never claims an advancement): a dump moves
/// nothing — only [`n2_ring_ack_json`] can.
///
/// `lines` are the `N2_RING_CHUNK` records ([`crate::n2_ring::chunk_line`], one
/// durable `seq` each, `line=` verbatim and LAST) and `summary` is the single
/// `N2_RING_DUMP` line ([`crate::n2_ring::dump_summary_line`]). NOTHING is
/// emitted on HiLog here: the caller decides where the chunk lines go, and the
/// SUMMARY MUST NOT be written back into the ring (it is not ring content).
pub fn n2_ring_dump_json(request_json: &str) -> String {
    let page = crate::n2_ring::dump_page(request_json);
    let lines: Vec<String> = page.lines.iter()
        .map(|(seq, line)| crate::n2_ring::chunk_line(*seq, page.count, line))
        .collect();
    let emitted = lines.len();
    let summary = crate::n2_ring::dump_summary_line(&page, emitted);
    let body = lines.iter()
        .map(|line| format!("\"{}\"", crate::util::json_escape(line)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},\"lines\":[{}],{}}}",
        jbool("ok", page.result != "rejected"),
        jstr("result", page.result),
        jstr("reason", page.reason),
        jnum("from_seq", page.from_seq),
        jnum("to_seq", page.to_seq),
        jnum("count", page.count as u64),
        jnum("emitted", emitted as u64),
        jnum("frozen_tail_seq", page.frozen_tail_seq),
        jnum("first_seq", page.first_seq),
        jnum("last_seq", page.last_seq),
        jnum("records", page.records),
        jnum("bytes", page.bytes),
        jnum("malformed", page.malformed),
        jnum("lost_records", page.lost_records),
        jbool("overflow", page.overflow),
        jnum("acked_seq", page.acked_seq),
        body,
        jstr("summary", &summary)
    )
}

/// N2 C/D: the EXPLICIT host ACK — confirm that every record with
/// `seq <= up_to_seq` of the arm named by `session` was retrieved and persisted
/// by the host. This is the ONLY call that moves the retrieved watermark, and
/// therefore the only thing that lets the next rotation drop the oldest
/// segment; the dump/manifest/status surfaces never move it.
///
/// The request document is the core's own
/// (`{"session":"<arm token>","up_to_seq":<durable seq>}`; BOTH keys required).
/// Answers `{ok,result,reason,session,up_to_seq,acked_seq,previous_acked_seq,
/// advanced}`; a refusal keeps `advanced=false` and the untouched watermark.
pub fn n2_ring_ack_json(request_json: &str) -> String {
    let request = match crate::n2_ring::parse_ack_request(request_json) {
        Ok(request) => request,
        Err(reason) => {
            return format!(
                "{{{},{},{},\"session\":\"\",\"up_to_seq\":0,\"acked_seq\":0,\
                 \"previous_acked_seq\":0,\"advanced\":false}}",
                jbool("ok", false), jstr("result", "rejected"), jstr("reason", reason)
            )
        }
    };
    match crate::n2_ring::ack_seq(request.up_to_seq, &request.session) {
        Ok(outcome) => format!(
            "{{{},{},{},{},{},{},{},{}}}",
            jbool("ok", true),
            jstr("result", "acked"),
            jstr("reason", "ok"),
            jstr("session", &outcome.session),
            jnum("up_to_seq", outcome.up_to_seq),
            jnum("acked_seq", outcome.acked_seq),
            jnum("previous_acked_seq", outcome.previous_acked_seq),
            jbool("advanced", outcome.advanced)
        ),
        Err(reason) => {
            let unchanged = crate::n2_ring::acked_seq();
            format!(
                "{{{},{},{},{},{},{},{},{}}}",
                jbool("ok", false),
                jstr("result", "rejected"),
                jstr("reason", reason),
                jstr("session", &request.session),
                jnum("up_to_seq", request.up_to_seq),
                jnum("acked_seq", unchanged),
                jnum("previous_acked_seq", unchanged),
                jbool("advanced", false)
            )
        }
    }
}

/// The `connector_stop()` implementation (idempotent; safe with no
/// connector at all).
pub fn connector_stop_json() -> String {
    let mut slot = connector_slot();
    // N2-H: the collector's host seam is installed by the start entries and
    // lives EXACTLY as long as the session (see `install_collector_host`) —
    // a stopped connector leaves no seam behind, so no connector state (WG
    // feed/config incl. key material) outlives `connector_stop()`. An already
    // ARMED window keeps its own host handle: its document stays cached for
    // the §2.4-R2 replay.
    crate::n2h_collector::uninstall_host();
    // N2 T5a: the stimulus sink is per-session too (it resolves the live
    // connector through the slot, which is cleared below). Dropping it here
    // means no stimulus can act on a stopped session.
    crate::n2_stimulus::clear_sink();
    crate::n2_a_event::clear_trigger();
    *last_dns_host().lock_poison() = String::new();
    crate::socket_supply::shutdown();
    match slot.as_ref() {
        Some(handle) => {
            let json = handle.stop_json();
            // after an explicit stop the slot is free for a fresh start
            *slot = None;
            json
        }
        None => format!(
            "{{{},{},{}}}",
            jbool("ok", true),
            jbool("already_stopped", true),
            jstr("state", ConnState::Disconnected.as_str()),
        ),
    }
}

/// The `connector_logout()` implementation: the EXPLICIT user logout —
/// ONE management `Logout` RPC on the live connector's logged-in client
/// (the server deregisters and DELETES the peer, upstream
/// client/server/server.go). This is the ONLY Logout entry in the client:
/// `connector_stop()` never logs out, on any stop path. Safe with no
/// connector at all (honest refusal — the shell then just drops the local
/// credentials and points the user at the management console).
pub fn connector_logout_json() -> String {
    let slot = connector_slot();
    match slot.as_ref() {
        Some(handle) => handle.logout_json(),
        None => format!(
            "{{{},{},{}}}",
            jbool("ok", false),
            jstr("error", "no-connector"),
            jstr("reason", "not-running"),
        ),
    }
}

// ---------------------------------------------------------------------------
// shared field parsers (JSON helpers on top of the crate's strict reader)
// ---------------------------------------------------------------------------

fn field_str<'a>(val: &'a Json, field: &'static str) -> Result<&'a str, ConfigError> {
    match val {
        Json::Str(s) => Ok(s),
        _ => Err(ConfigError::Field { field, reason: "expected a string".into() }),
    }
}

fn field_u64(val: &Json, field: &'static str) -> Result<u64, ConfigError> {
    match val {
        Json::Num(n) => Ok(*n),
        _ => Err(ConfigError::Field { field, reason: "expected a number".into() }),
    }
}

fn field_bool(val: &Json, field: &'static str) -> Result<bool, ConfigError> {
    match val {
        Json::Bool(b) => Ok(*b),
        _ => Err(ConfigError::Field { field, reason: "expected a boolean".into() }),
    }
}

// ---------------------------------------------------------------------------
// unit tests (no I/O: parsing, sanitization, deadline semantics, registry)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn protected_dns_start_poll_success_failure_timeout_and_invalidation() {
        // The task completion is controlled here; protected_dns has separate
        // fake-server tests for the actual protected UDP exchange.
        for (outcome, expected) in [
            (Ok(std::net::Ipv4Addr::new(192, 0, 2, 19)), "{\"ok\":true,\"ip\":\"192.0.2.19\"}"),
            (Err(std::io::Error::other("dns:invalid-response")), "{\"ok\":false,\"error\":\"dns-resolution-failed\"}"),
            (Err(std::io::Error::other("socket-supply-timeout")), "{\"ok\":false,\"error\":\"dns-resolution-failed\"}"),
        ] {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let id = start_dns_lookup(&tokio::runtime::Handle::current(), async move {
                rx.await.expect("test completion")
            });
            assert_eq!(connector_protected_dns_poll_json(id), "{\"ok\":true,\"pending\":true}");
            tx.send(outcome).expect("send DNS result");
            let final_state = tokio::time::timeout(std::time::Duration::from_secs(1), async {
                loop {
                    let state = connector_protected_dns_poll_json(id);
                    if !state.contains("\"pending\"") { break state; }
                    tokio::task::yield_now().await;
                }
            }).await.expect("DNS task completion");
            assert_eq!(final_state, expected);
            assert_eq!(connector_protected_dns_poll_json(id), "{\"ok\":false,\"error\":\"dns-lookup-not-found\"}");
        }

        let (tx, rx) = tokio::sync::oneshot::channel();
        let id = start_dns_lookup(&tokio::runtime::Handle::current(), async move {
            rx.await.expect("test completion")
        });
        assert_eq!(connector_protected_dns_poll_json(id), "{\"ok\":true,\"pending\":true}");
        // physical_network_changed clears this same map before cancelling supply.
        dns_lookups().lock_poison().remove(&id);
        assert_eq!(connector_protected_dns_poll_json(id), "{\"ok\":false,\"error\":\"dns-lookup-not-found\"}");
        drop(tx);
    }

    /// 006: a BUSY global slot and a BUSY ICE leaf must render `null`
    /// (unknown), never a false 0 — and the read must return promptly
    /// (non-blocking `try_lock` only). The independent socket-supply / DNS
    /// sections stay captured while the connector slot is busy.
    #[tokio::test(flavor = "multi_thread")]
    async fn resource_status_reports_busy_leaves_as_null_and_never_blocks() {
        // This test parks a LIVE handle in the process-global connector slot
        // (phase 2) and clears it at the end. The NAPI route tests assert the
        // documented `no-connector` answer against that same slot, so a
        // concurrent window here made them answer `ok:true` spuriously. Hold
        // the shared lib-test lock those tests hold, for the whole test.
        let _quiet = ring_quiet();
        struct BusyProbeFactory;
        impl ManagementFactory for BusyProbeFactory {
            fn connect(
                &self,
            ) -> Pin<
                Box<
                    dyn Future<Output = Result<ManagementGrpcClient, ManagementError>> + Send + '_,
                >,
            > {
                Box::pin(async { Err(ManagementError::Network("busy-probe".into())) })
            }
        }

        let cfg = ConnectorConfig::from_json(&format!(
            "{{\"management_url\":\"http://127.0.0.1:1\",\"private_key\":\"{}\",\
              \"hostname\":\"ohos-resource\",\"allow_unprotected_management\":true}}",
            test_private_key_b64(9)
        ))
        .expect("test config");
        let handle = ConnectorHandle::spawn(
            tokio::runtime::Handle::current(),
            Arc::new(BusyProbeFactory),
            Arc::new(WgPeerRegistry::default()),
            Arc::new(NoopHost),
            ConnectorSecrets::default(),
            cfg.meta.clone(),
            ExponentialBackoff::upstream_stream_default(),
            SyncPolicy::production(),
            false,
            None,
            None,
            None,
            None,
            HostIceTuning::default(),
        );

        // 1) BUSY GLOBAL SLOT: presence itself is unknown; every
        // connector-owned count is null; the independent global sections are
        // still read (a number or null, never an invented value).
        {
            let _held = connector_slot();
            let t0 = std::time::Instant::now();
            let doc = connector_resource_status_json();
            assert!(t0.elapsed() < Duration::from_secs(1), "busy global must not block: {doc}");
            assert!(doc.contains("\"present\":null"), "{doc}");
            assert!(doc.contains("\"generation\":null"), "{doc}");
            assert!(doc.contains("\"running\":null"), "{doc}");
            assert!(
                doc.contains("\"ice\":{\"available\":false,\"sessions_present\":null"),
                "{doc}"
            );
            assert!(
                doc.contains("\"ice_sockets\":{\"available\":false,\"queued\":null,\"taken\":null}"),
                "{doc}"
            );
            assert!(
                doc.contains("\"relay_carrier\":{\"available\":false,\"attached_lanes\":null"),
                "{doc}"
            );
            assert!(doc.contains("\"socket_supply\":{"), "{doc}");
            assert!(doc.contains("\"dns_lookups\":{\"pending_receivers\":"), "{doc}");
            assert!(doc.contains("\"wg\":{\"available\":false,\"reason\":\"not-collected\"}"), "{doc}");
        }

        // 2) A live handle in the slot: real, measured values.
        *connector_slot() = Some(handle.clone());
        let doc = connector_resource_status_json();
        assert!(doc.contains("\"present\":true"), "{doc}");
        assert!(doc.contains("\"running\":true"), "{doc}");
        assert!(doc.contains("\"available\":true,\"sessions_present\":0"), "{doc}");
        assert!(
            doc.contains("\"ice_sockets\":{\"available\":true,\"queued\":0,\"taken\":0}"),
            "{doc}"
        );
        assert!(doc.contains("\"wg\":{\"available\":false,\"reason\":\"not-collected\"}"), "{doc}");
        assert!(!doc.contains("pub_key"), "counts only — no key material: {doc}");

        // 3) BUSY ICE LEAF: `available` stays true, the counts are unknown,
        // and the OTHER leaves remain readable.
        {
            let _held_ice = handle.ice.lock_poison();
            let t0 = std::time::Instant::now();
            let doc = connector_resource_status_json();
            assert!(t0.elapsed() < Duration::from_secs(1), "busy ICE leaf must not block: {doc}");
            assert!(
                doc.contains("\"ice\":{\"available\":true,\"sessions_present\":null"),
                "{doc}"
            );
            assert!(
                doc.contains("\"ice_sockets\":{\"available\":true,\"queued\":0,\"taken\":0}"),
                "{doc}"
            );
        }

        // 4) Released: measured zeros again (no peers in this construction).
        let doc = connector_resource_status_json();
        assert!(
            doc.contains(
                "\"available\":true,\"sessions_present\":0,\"sessions_live\":0,\
                 \"sessions_stopped\":0,\"live_local_sockets\":0"
            ),
            "{doc}"
        );

        // cleanup: free the global slot and stop the handle (threads exit on
        // the stop flag).
        *connector_slot() = None;
        handle.stop();
    }

    /// 006: the protected-ICE queue read inside the resource probe is
    /// NON-BLOCKING too. While a feed/gather holds the source's queue lock,
    /// `ice_sockets.queued` is UNKNOWN (`null`) — never a false 0 — the
    /// independent `taken` atomic stays measured, `available` stays true, and
    /// the probe returns promptly. Driven through `fill_resource_probe`
    /// directly so the process-global connector slot is untouched (no race
    /// with the busy-leaf test above).
    #[tokio::test(flavor = "multi_thread")]
    async fn resource_probe_reports_a_busy_ice_socket_queue_as_unknown() {
        struct BusyQueueProbeFactory;
        impl ManagementFactory for BusyQueueProbeFactory {
            fn connect(
                &self,
            ) -> Pin<
                Box<
                    dyn Future<Output = Result<ManagementGrpcClient, ManagementError>> + Send + '_,
                >,
            > {
                Box::pin(async { Err(ManagementError::Network("busy-queue-probe".into())) })
            }
        }

        let cfg = ConnectorConfig::from_json(&format!(
            "{{\"management_url\":\"http://127.0.0.1:1\",\"private_key\":\"{}\",\
              \"hostname\":\"ohos-resource-queue\",\"allow_unprotected_management\":true}}",
            test_private_key_b64(11)
        ))
        .expect("test config");
        let handle = ConnectorHandle::spawn(
            tokio::runtime::Handle::current(),
            Arc::new(BusyQueueProbeFactory),
            Arc::new(WgPeerRegistry::default()),
            Arc::new(NoopHost),
            ConnectorSecrets::default(),
            cfg.meta.clone(),
            ExponentialBackoff::upstream_stream_default(),
            SyncPolicy::production(),
            false,
            None,
            None,
            None,
            None,
            HostIceTuning::default(),
        );
        let source = handle
            .ice_sockets
            .as_ref()
            .expect("the production spawn attaches the UDP source")
            .clone();

        // Released: the real depth (0 — no shell feed in this construction).
        let mut released = ResourceSnapshot::default();
        handle.fill_resource_probe(&mut released);
        assert_eq!(released.ice_sockets, Some((Some(0), 0)));
        assert!(released.ice_sockets_available);

        {
            let _held = source.hold_queue_for_test();
            let mut busy = ResourceSnapshot::default();
            let t0 = std::time::Instant::now();
            handle.fill_resource_probe(&mut busy);
            let elapsed = t0.elapsed();
            assert!(elapsed < Duration::from_secs(1), "a held queue must not block the probe");
            assert_eq!(busy.ice_sockets, Some((None, 0)), "a held queue is unknown, not 0");
            assert!(busy.ice_sockets_available, "the source object still exists");
            let doc = busy.to_json();
            assert!(
                doc.contains("\"ice_sockets\":{\"available\":true,\"queued\":null,\"taken\":0}"),
                "{doc}"
            );
        }

        // Released again: a measured zero, not a sticky unknown.
        let mut again = ResourceSnapshot::default();
        handle.fill_resource_probe(&mut again);
        assert_eq!(again.ice_sockets, Some((Some(0), 0)));
        assert!(
            again
                .to_json()
                .contains("\"ice_sockets\":{\"available\":true,\"queued\":0,\"taken\":0}"),
        );

        handle.stop();
    }

    const SENTINEL_KEY: &str = "SENTINEL-SETUP-KEY-n3-5-DO-NOT-LOG";

    /// 006: the renderer's EXACT null semantics — `None` (unknown/unmeasured)
    /// renders `null` and never a fabricated 0, and the field order is the
    /// documented one.
    #[test]
    fn resource_snapshot_renderer_renders_unknown_as_null() {
        let unmeasured = ResourceSnapshot {
            present: Some(true),
            generation: None,
            running: Some(true),
            state: None,
            starts_total: 4,
            stops_total: 1,
            ice_available: false,
            ice: None,
            ice_sockets_available: false,
            ice_sockets: None,
            supply: None,
            relay_available: true,
            relay_lanes: None,
            relay_pending_opens: Some(2),
            relay_foreign: Some(0),
            dns_pending: None,
            peer_auth: None,
        };
        assert_eq!(
            unmeasured.to_json(),
            "{\"ok\":true,\
             \"connector\":{\"present\":true,\"generation\":null,\"running\":true,\"state\":null,\
             \"starts_total\":4,\"stops_total\":1},\
             \"ice\":{\"available\":false,\"sessions_present\":null,\"sessions_live\":null,\
             \"sessions_stopped\":null,\"live_local_sockets\":null},\
             \"ice_sockets\":{\"available\":false,\"queued\":null,\"taken\":null},\
             \"socket_supply\":{\"installed\":null,\"pending\":null,\"queued\":null},\
             \"relay_carrier\":{\"available\":true,\"attached_lanes\":null,\"pending_opens\":2,\
             \"foreign_clients\":0},\
             \"dns_lookups\":{\"pending_receivers\":null},\
             \"wg\":{\"available\":false,\"reason\":\"not-collected\"},\
             \"peer_auth\":{\"enabled\":null,\"has_key\":null,\
             \"bound_token_present\":null,\"relay_protocol\":null}}"
        );
    }

    fn test_private_key_b64(seed: u8) -> String {
        base64::engine::general_purpose::STANDARD.encode([seed; 32])
    }

    fn test_config_json() -> String {
        format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\"}}",
            test_private_key_b64(1)
        )
    }

    #[test]
    fn config_parses_with_defaults_and_transport_rules() {
        let cfg = ConnectorConfig::from_json(&test_config_json()).expect("minimal config");
        assert_eq!(cfg.management_url, "http://127.0.0.1:8012");
        assert_eq!(cfg.transport, GrpcTransport::Plaintext);
        assert_eq!(cfg.connect_timeout, DEFAULT_CONNECT_TIMEOUT);
        assert_eq!(cfg.request_timeout, DEFAULT_REQUEST_TIMEOUT);
        assert_eq!(cfg.meta.os_name, "harmonyos");
        assert_eq!(cfg.meta.hostname, "netbird-ohos");

        // https requires an injected CA (no system store)
        let https_no_ca = format!(
            "{{\"management_url\":\"https://mgmt.example:443\",\"private_key\":\"{}\"}}",
            test_private_key_b64(7)
        );
        let err = ConnectorConfig::from_json(&https_no_ca).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "ca_pem", .. }), "{err}");

        // https with a CA selects the TLS transport
        let https = format!(
            "{{\"management_url\":\"https://mgmt.example:443\",\"ca_pem\":[\"-----BEGIN CERTIFICATE-----\"],\"private_key\":\"{}\"}}",
            test_private_key_b64(7)
        );
        let cfg = ConnectorConfig::from_json(&https).expect("https config");
        assert!(matches!(cfg.transport, GrpcTransport::Tls(_)));

        // missing url / bad key are rejected
        let err = ConnectorConfig::from_json("{}").unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "management_url", .. }), "{err}");
        let bad_key = format!(
            "{{\"management_url\":\"http://x:1\",\"private_key\":\"{}\"}}",
            base64::engine::general_purpose::STANDARD.encode([1u8; 8])
        );
        let err = ConnectorConfig::from_json(&bad_key).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "private_key", .. }), "{err}");

        // N3-7 flags default FALSE (fail-closed defaults) and parse as bools
        assert!(!cfg.force_default_route);
        assert!(!cfg.allow_unprotected_management);
        let opted = ConnectorConfig::from_json(&format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\
             \"force_default_route\":true,\"allow_unprotected_management\":true}}",
            test_private_key_b64(2)
        ))
        .expect("opt-in config");
        assert!(opted.force_default_route);
        assert!(opted.allow_unprotected_management);
        let bad_flag = format!(
            "{{\"management_url\":\"http://x:1\",\"private_key\":\"{}\",\"force_default_route\":\"yes\"}}",
            test_private_key_b64(2)
        );
        let err = ConnectorConfig::from_json(&bad_flag).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "force_default_route", .. }), "{err}");
    }

    // S2: 证书存储目录的配置接线（缺失/空串 = None；重复键/非字符串拒绝）。
    #[test]
    fn config_cert_store_dir_is_optional_and_strict() {
        let cfg = ConnectorConfig::from_json(&test_config_json()).expect("minimal config");
        assert!(cfg.cert_store_dir.is_none(), "缺失 cert_store_dir = 未配置");

        let with_dir = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\
             \"cert_store_dir\":\"files/netbird-cert-store\"}}",
            test_private_key_b64(3)
        );
        let cfg = ConnectorConfig::from_json(&with_dir).expect("cert_store_dir config");
        assert_eq!(cfg.cert_store_dir.as_deref(), Some("files/netbird-cert-store"));

        // 空串 = 未配置（壳层未启用时会传 ""）。
        let empty = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\
             \"cert_store_dir\":\"\"}}",
            test_private_key_b64(4)
        );
        assert!(ConnectorConfig::from_json(&empty)
            .expect("empty cert_store_dir")
            .cert_store_dir
            .is_none());

        // 重复键拒绝（`config::parse_document` 保留重复项，配置层自己拒）。
        let duplicate = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\
             \"cert_store_dir\":\"/a\",\"cert_store_dir\":\"/b\"}}",
            test_private_key_b64(5)
        );
        let err = ConnectorConfig::from_json(&duplicate).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "cert_store_dir", .. }), "{err}");

        // 非字符串拒绝。
        let not_string = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\
             \"cert_store_dir\":42}}",
            test_private_key_b64(6)
        );
        let err = ConnectorConfig::from_json(&not_string).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "cert_store_dir", .. }), "{err}");
    }

    // L1: peer-auth 身份密钥的配置接线（缺失 = 未配置；坏 PEM 拒绝；Debug 不泄漏私钥）
    #[test]
    fn config_peer_auth_key_is_optional_and_validated() {
        let cfg = ConnectorConfig::from_json(&test_config_json()).expect("minimal config");
        assert!(cfg.peer_auth_key.is_none(), "缺失 peer_auth_key = 未配置");

        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let pem = key.to_pkcs8_pem();
        let doc = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\
             \"peer_auth_key\":\"{}\"}}",
            test_private_key_b64(1),
            crate::util::json_escape(&pem)
        );
        let cfg = ConnectorConfig::from_json(&doc).expect("config with peer_auth_key");
        assert_eq!(
            cfg.peer_auth_key.as_ref().expect("key present").public_key(),
            key.public_key()
        );
        // Debug 只暴露公钥（PeerAuthKey 的格式化实现），私钥 PEM 不得出现
        let debug = format!("{cfg:?}");
        assert!(debug.contains("PeerAuthKey"), "{debug}");
        assert!(!debug.contains("PRIVATE KEY"), "Debug leaked the key: {debug}");
        let pem_body_line = pem.lines().nth(1).expect("PEM body line");
        assert!(!debug.contains(pem_body_line), "Debug leaked the PEM body: {debug}");
        // 阻断 A：同一入口的 WireGuard 私钥也不得经 Debug 泄漏
        assert!(
            !debug.contains(test_private_key_b64(1).as_str()),
            "Debug leaked the WireGuard private key: {debug}"
        );

        let bad_pem = "-----BEGIN PRIVATE KEY-----\nnope\n-----END PRIVATE KEY-----\n";
        let bad = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\
             \"peer_auth_key\":\"{}\"}}",
            test_private_key_b64(1),
            crate::util::json_escape(bad_pem)
        );
        let err = ConnectorConfig::from_json(&bad).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "peer_auth_key", .. }), "{err}");
    }

    /// L5: the resource snapshot's `peer_auth` section has exactly two
    /// renderable states — switch off (legacy) and switch on with a key and a
    /// bound credential — and neither carries key/token material.
    #[test]
    fn peer_auth_diagnostics_two_states_without_material() {
        let render = |snap: PeerAuthSnapshot| {
            ResourceSnapshot { peer_auth: Some(snap), ..Default::default() }.peer_auth_json()
        };

        // OFF: no switch, no key, no bound token, no relay credential.
        let off = ConnectorShared::new_with_peer_auth(false, None, false);
        let off_snap = off.peer_auth_snapshot();
        assert_eq!(
            off_snap,
            PeerAuthSnapshot {
                enabled: false,
                has_key: false,
                bound_token_present: Some(false),
                relay_protocol: None,
            }
        );
        assert_eq!(
            render(off_snap),
            "{\"enabled\":false,\"has_key\":false,\
             \"bound_token_present\":false,\"relay_protocol\":null}"
        );

        // ON + key + a v2 bound credential installed (slot state only: this
        // unit test does not dial a relay).
        let on = ConnectorShared::new_with_peer_auth(false, None, true);
        {
            let mut slot = on.relay.lock_poison();
            slot.bound_token_present = true;
            slot.credential_protocol = Some(crate::relay::ProtocolVersion::V2);
        }
        let on_snap = on.peer_auth_snapshot();
        assert!(on_snap.enabled);
        assert!(on_snap.has_key);
        assert_eq!(on_snap.bound_token_present, Some(true));
        assert_eq!(on_snap.relay_protocol, Some("v2"));
        let json = render(on_snap);
        // Booleans / the enum token only: no key, no token, no signature.
        for absent in ["PRIVATE KEY", "authToken", "signature", "bound_token\""] {
            assert!(!json.contains(absent), "diagnostics leaked `{absent}`: {json}");
        }
        assert!(json.contains("\"relay_protocol\":\"v2\""), "{json}");

        // Legacy credential form renders v1.
        let on = ConnectorShared::new_with_peer_auth(false, None, true);
        on.relay.lock_poison().credential_protocol = Some(crate::relay::ProtocolVersion::V1);
        assert_eq!(on.peer_auth_snapshot().relay_protocol, Some("v1"));

        // L5 diagnostic text: switch on + a server that still issues legacy
        // credentials must say so (not an error; the path stays legacy).
        assert!(PEER_AUTH_LEGACY_SERVER_DIAG
            .contains("peer_auth enabled but server issued legacy credentials"));
    }

    // L2: peer-auth 开关 —— 默认 false；true 必须与密钥同配；重复键拒绝。
    #[test]
    fn config_peer_auth_switch_requires_key_and_rejects_duplicates() {
        let cfg = ConnectorConfig::from_json(&test_config_json()).expect("minimal config");
        assert!(!cfg.peer_auth_enabled, "开关默认 false");

        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let pem = crate::util::json_escape(&key.to_pkcs8_pem());
        let mk = |enabled: &str| {
            format!(
                "{{\"management_url\":\"http://127.0.0.1:8012\",\
                 \"private_key\":\"{}\",\"peer_auth_enabled\":{enabled},\
                 \"peer_auth_key\":\"{pem}\"}}",
                test_private_key_b64(1),
            )
        };

        // true + key → 通过，并解析出同一把公钥
        let cfg = ConnectorConfig::from_json(&mk("true")).expect("enabled with key");
        assert!(cfg.peer_auth_enabled);
        assert_eq!(
            cfg.peer_auth_key.as_ref().expect("key present").public_key(),
            key.public_key()
        );
        // false + key → 合法，但开关保持关闭（纯 legacy）
        let cfg = ConnectorConfig::from_json(&mk("false")).expect("disabled with key");
        assert!(!cfg.peer_auth_enabled);
        assert!(cfg.peer_auth_key.is_some());

        // true + 缺 key → 解析期拒绝
        let missing_key = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\
             \"private_key\":\"{}\",\"peer_auth_enabled\":true}}",
            test_private_key_b64(1),
        );
        let err = ConnectorConfig::from_json(&missing_key).unwrap_err();
        assert!(
            matches!(err, ConfigError::Field { field: "peer_auth_enabled", .. }),
            "{err}"
        );
        assert!(err.to_string().contains("peer_auth_key"), "{err}");

        // 重复键拒绝（开关与密钥各自）
        let dup_switch = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\
             \"private_key\":\"{}\",\"peer_auth_enabled\":false,\
             \"peer_auth_enabled\":true,\"peer_auth_key\":\"{pem}\"}}",
            test_private_key_b64(1),
        );
        let err = ConnectorConfig::from_json(&dup_switch).unwrap_err();
        assert!(err.to_string().contains("duplicate field"), "{err}");
        let dup_key = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\
             \"private_key\":\"{}\",\"peer_auth_enabled\":true,\
             \"peer_auth_key\":\"{pem}\",\"peer_auth_key\":\"{pem}\"}}",
            test_private_key_b64(1),
        );
        let err = ConnectorConfig::from_json(&dup_key).unwrap_err();
        assert!(err.to_string().contains("duplicate field"), "{err}");
    }

    // L2: 登录上报只在开关打开时携带公钥；关闭 = legacy 空值。
    #[test]
    fn login_peer_keys_carry_auth_pub_key_only_when_enabled() {
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let enabled = ConnectorSecrets {
            peer_auth_enabled: true,
            peer_auth_key: Some(key.clone()),
            ..Default::default()
        };
        assert_eq!(
            enabled.peer_key_set().auth_pub_key,
            key.public_key().to_vec(),
            "enabled: 32-byte raw public key"
        );

        let disabled = ConnectorSecrets {
            peer_auth_enabled: false,
            peer_auth_key: Some(key),
            ..Default::default()
        };
        assert!(
            disabled.peer_key_set().auth_pub_key.is_empty(),
            "disabled: no authPubKey even when the key is configured"
        );
        assert!(ConnectorSecrets::default().peer_key_set().auth_pub_key.is_empty());
    }

    /// N3-7 gap 3: `terminal` = the worker ENDED BY ITSELF (fatal /
    /// budget exhaustion). A user stop (`disconnected`) is NOT terminal and
    /// neither is any running state.
    #[test]
    fn terminal_semantics_pinned() {
        assert!(is_terminal_state(false, ConnState::Failed), "fatal/exhausted");
        assert!(!is_terminal_state(true, ConnState::Failed), "cannot be running+failed");
        assert!(!is_terminal_state(true, ConnState::Connecting));
        assert!(!is_terminal_state(true, ConnState::Connected));
        assert!(!is_terminal_state(true, ConnState::Reconnecting));
        assert!(!is_terminal_state(false, ConnState::Disconnected), "user stop");
        assert!(!is_terminal_state(false, ConnState::Closed));
        // and the JSON field renders it
        let mut s = ConnectorStatus {
            running: false,
            state: ConnState::Failed,
            started_at_unix: None,
            last_update_unix: None,
            peer_count: 0,
            route_count: 0,
            reconnects: 0,
            last_error: Some(ErrorClass::Network),
            deadline: SessionDeadline::Unknown,
            wg_apply_failed: false,
            wg_apply_errors: 0,
            logout_ok: None,
            terminal: true,
            ice: IceOrchestratorSummary::default(),
            signal: SignalLinkStatus::default(),
            wg: crate::wg_device::WgDataplaneStatus::default(),
            recreate: RecreateStatus::default(),
            relay: RelayStatus::disabled(),
            peer_relays: None,
            ice_peers: None,
            ice_mux: None,
        };
        assert!(s.to_json().contains("\"terminal\":true"), "{}", s.to_json());
        s.terminal = false;
        assert!(s.to_json().contains("\"terminal\":false"), "{}", s.to_json());
        // N8: the recreate summary rides the document and renders its tokens
        s.recreate = RecreateStatus {
            required: true,
            count: 1,
            exhausted: false,
            cooling_down: false,
            reason: "route-set-changed".to_string(),
        };
        assert!(
            s.to_json().contains(
                "\"recreate\":{\"required\":true,\"count\":1,\"exhausted\":false,\
                 \"cooling_down\":false,\"reason\":\"route-set-changed\"}"
            ),
            "{}",
            s.to_json()
        );
        // N5d: the signal summary rides the document too (registered /
        // reconnects / class-only last error)
        s.signal = SignalLinkStatus {
            registered: true,
            reconnects: 3,
            last_error: Some(ErrorClass::Network),
        };
        let js = s.to_json();
        assert!(
            js.contains("\"signal\":{\"registered\":true,\"reconnects\":3,\
                         \"last_error\":{\"class\":\"network\",\"status\":0}}"),
            "{js}"
        );
        assert!(matches!(config::parse_document(&js), Ok(Json::Obj(_))));
    }

    /// Credential discipline: the parsed config must not retain raw private
    /// key bytes in any Debug-visible form, and the secrets struct redacts its
    /// field.
    #[test]
    fn debug_output_never_contains_secrets() {
        let secrets = ConnectorSecrets { setup_key: SENTINEL_KEY.into(), ..Default::default() };
        let debug = format!("{secrets:?}");
        assert!(!debug.contains(SENTINEL_KEY), "setup key leaked via Debug: {debug}");
        assert!(debug.contains("REDACTED"));

        // the config's private key flows through EnvelopeKeyPair whose
        // Debug prints the PUBLIC key only (crate::envelope)
        let cfg = ConnectorConfig::from_json(&test_config_json()).expect("config");
        let debug = format!("{cfg:?}");
        assert!(!debug.contains(&test_private_key_b64(1)), "private key leaked: {debug}");

        // and a handle's Debug stays secret-free too (built with a sentinel)
        let handle_debug =
            format!("{:?}", ConnectorSecrets { setup_key: SENTINEL_KEY.into(), ..Default::default() });
        assert!(!handle_debug.contains(SENTINEL_KEY));
    }

    /// 2026-10-12: a connect carries the SETUP KEY at most. The JWT is not a
    /// connect credential any more — an unknown `jwt`/`jwt_token` key is
    /// ignored like any other unknown field (so a stale shell cannot smuggle a
    /// token into the connect path), and every document without a setup key is
    /// the plain public-key-only reconnect (upstream grpc.go:650-656).
    #[test]
    fn secrets_parse_and_validate() {
        let ok = ConnectorSecrets::from_json(&format!("{{\"setup_key\":\"{SENTINEL_KEY}\"}}"))
            .expect("setup key only");
        assert_eq!(ok.setup_key, SENTINEL_KEY);

        let ok = ConnectorSecrets::from_json("{}").expect("no credentials is a valid mode");
        assert!(ok.setup_key.is_empty());
        let ok = ConnectorSecrets::from_json("{\"setup_key\":\"\"}").expect("empty setup key");
        assert!(ok.setup_key.is_empty());
        // a JWT is NOT a connector credential: the key is ignored, never parsed
        let ok = ConnectorSecrets::from_json("{\"jwt\":\"tok\",\"jwt_token\":\"tok2\"}")
            .expect("a token-shaped key is not a connector credential");
        assert!(ok.setup_key.is_empty());
        // a NON-empty malformed document is still rejected (type/shape errors)
        let err = ConnectorSecrets::from_json("{\"setup_key\":5}").unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "setup_key", .. }), "{err}");
        let err = ConnectorSecrets::from_json("not json").unwrap_err();
        assert!(matches!(err, ConfigError::Json { .. }), "{err}");
    }

    /// 2026-10-12: the needs-login class keeps its numeric status, carries no
    /// message across the boundary, and is NOT the generic auth class (that is
    /// the whole point — the shell shows the official `Login required` /
    ///「需要登录」 label, not a retry).
    #[test]
    fn needs_login_is_its_own_class() {
        let err = ManagementError::NeedsLogin {
            status: 7,
            message: "peer login has expired, please log in once more".into(),
        };
        let class = ErrorClass::from_management(&err);
        assert_eq!(class, ErrorClass::NeedsLogin { status: 7 });
        assert_eq!(class.as_str(), "needs-login");
        assert_eq!(class.status_code(), 7);
        assert_eq!(class.to_json(), "{\"class\":\"needs-login\",\"status\":7}");
        assert!(!class.to_json().contains("peer login has expired"));
        assert_ne!(class, ErrorClass::Auth { status: 7 });

        // the re-classing keeps the server's status as the class status
        let needed = needs_login(&ManagementError::Auth {
            status: 7,
            message: "peer login has expired, please log in once more".into(),
        });
        assert_eq!(
            needed,
            ManagementError::NeedsLogin {
                status: 7,
                message: "peer login has expired, please log in once more".into(),
            }
        );
        assert_eq!(needs_login(&ManagementError::NeedsLogin { status: 3, message: "x".into() }).status_code(), 3);
        assert_eq!(needs_login(&ManagementError::Timeout).status_code(), 0);
    }

    /// task A（2026-11-30）：Sync 阶段的终态 `PermissionDenied`(7) 必须按认证
    /// 模式分类 —— 账号/SSO 模式是 `needs-login`（upstream `StatusNeedsLogin`，
    /// connect.go:275-280/405-409/580-583；壳层据此显示「需要登录」并给出登录
    /// 入口），setup-key 模式保持 `auth`（「无效 Setup Key」的既有提示，服务端
    /// 给两种情形同一个 7，见 server.go:561-579 + peer.go:756）。
    #[test]
    fn sync_permission_denied_is_needs_login_only_in_account_mode() {
        // ① 账号/SSO 模式（空 setup key）：会话过期的 7 → needs-login token。
        let expired = ManagementError::Auth {
            status: 7,
            message: "peer login has expired, please log in once more".into(),
        };
        let class = ErrorClass::from_management(&sync_terminal_error(expired.clone(), false));
        assert_eq!(class, ErrorClass::NeedsLogin { status: 7 }, "account mode: 需要登录");
        assert_eq!(class.as_str(), "needs-login");
        // the server message survives for the redacted DEVICE-LOG channel only
        assert_eq!(
            sync_terminal_error(expired.clone(), false),
            ManagementError::NeedsLogin {
                status: 7,
                message: "peer login has expired, please log in once more".into(),
            }
        );

        // ② setup-key 模式：同一个 7 仍是 auth —— 坏 key 的修复在设置页。
        let kept = sync_terminal_error(expired, true);
        assert_eq!(ErrorClass::from_management(&kept), ErrorClass::Auth { status: 7 });
        assert_eq!(ErrorClass::from_management(&kept).as_str(), "auth");

        // ③ setup-key 模式下 Login 第二步的 invalid setup key 原样保留。
        let invalid_key = ManagementError::Auth {
            status: 7,
            message: "couldn't add peer: setup key is invalid".into(),
        };
        assert!(matches!(
            sync_terminal_error(invalid_key, true),
            ManagementError::Auth { status: 7, .. }
        ));

        // ④ 非 login-needed 的码不动：Unauthenticated(16) 是 token 判决，
        //    不是「这个 peer 要重新登录」，两种模式都保持 auth。
        let bad_token = ManagementError::Auth { status: 16, message: "bad jwt".into() };
        assert!(matches!(
            sync_terminal_error(bad_token.clone(), false),
            ManagementError::Auth { status: 16, .. }
        ));
        assert!(matches!(
            sync_terminal_error(bad_token, true),
            ManagementError::Auth { status: 16, .. }
        ));

        // ⑤ 非 auth 类完全不受影响（Sync 的其它失败仍走重试/预算路径）。
        assert_eq!(
            sync_terminal_error(ManagementError::Timeout, false),
            ManagementError::Timeout
        );
    }

    /// 2026-10-12: the login-needed predicate is upstream's
    /// `InvalidArgument || PermissionDenied` and nothing else — in particular
    /// NOT `Unauthenticated` (a verdict about a TOKEN, which a connect never
    /// carries).
    #[test]
    fn login_needed_is_upstreams_two_codes_only() {
        assert!(is_login_needed(&ManagementError::Auth { status: 7, message: String::new() }));
        assert!(is_login_needed(&ManagementError::Request { status: 3, message: String::new() }));
        assert!(!is_login_needed(&ManagementError::Auth { status: 16, message: String::new() }));
        assert!(!is_login_needed(&ManagementError::Timeout));
        assert!(!is_login_needed(&ManagementError::Network("x".into())));
        assert!(!is_login_needed(&ManagementError::Request { status: 5, message: String::new() }));
    }

    #[test]
    fn error_classes_carry_no_message_text() {
        let cases: Vec<(ManagementError, ErrorClass, u16)> = vec![
            (
                ManagementError::Auth { status: 7, message: "invalid setup key".into() },
                ErrorClass::Auth { status: 7 },
                7,
            ),
            (ManagementError::Timeout, ErrorClass::Timeout, 0),
            (ManagementError::Server { status: 13 }, ErrorClass::Server { status: 13 }, 13),
            (ManagementError::Network("refused".into()), ErrorClass::Network, 0),
            (ManagementError::Parse("boom".into()), ErrorClass::Parse, 0),
            (
                ManagementError::UnsupportedUrl("http://x".into()),
                ErrorClass::UnsupportedUrl,
                0,
            ),
            (
                ManagementError::Request { status: 5, message: "not found".into() },
                ErrorClass::Request { status: 5 },
                5,
            ),
        ];
        for (err, want, code) in cases {
            let class = ErrorClass::from_management(&err);
            assert_eq!(class, want);
            assert_eq!(class.status_code(), code);
            let json = class.to_json();
            assert!(!json.contains("invalid"), "message leaked: {json}");
            assert!(!json.contains("boom"), "message leaked: {json}");
            assert!(!json.contains("refused"), "message leaked: {json}");
            assert!(!json.contains("not found"), "message leaked: {json}");
        }
        assert_eq!(
            ErrorClass::Auth { status: 7 }.to_json(),
            "{\"class\":\"auth\",\"status\":7}"
        );
    }

    /// 2026-10-06 login-failure visibility: the redacted device-log detail
    /// carries the numeric status + the server message with secrets
    /// scrubbed, flattened and capped — and stays empty for classes
    /// without a server message. 2026-10-12: the setup key is the only
    /// secret a connect still carries (there is no JWT in this path).
    #[test]
    fn redacted_login_detail_scrubs_and_caps() {
        let secrets = ConnectorSecrets { setup_key: SENTINEL_KEY.into(), ..Default::default() };
        // plain server message: status + text verbatim
        let d = redacted_login_detail(
            &ManagementError::Auth { status: 401, message: "invalid setup key".into() },
            &secrets,
        );
        assert_eq!(d, "status 401: invalid setup key");
        // a server echoing the setup key: scrubbed, never logged
        let d = redacted_login_detail(
            &ManagementError::Request {
                status: 400,
                message: format!("bad key {SENTINEL_KEY} rejected"),
            },
            &secrets,
        );
        assert_eq!(d, "status 400: bad key [redacted] rejected");
        assert!(!d.contains(SENTINEL_KEY));
        // the needs-login class keeps its server verdict in the log detail
        let d = redacted_login_detail(
            &ManagementError::NeedsLogin {
                status: 7,
                message: "peer login has expired, please log in once more".into(),
            },
            &secrets,
        );
        assert_eq!(d, "status 7: peer login has expired, please log in once more");
        // newlines collapse (single-line log discipline)
        let d = redacted_login_detail(
            &ManagementError::Auth { status: 401, message: "line1\nline2".into() },
            &secrets,
        );
        assert_eq!(d, "status 401: line1 line2");
        // over-long message: capped with an ellipsis
        let d = redacted_login_detail(
            &ManagementError::Server { status: 500 },
            &ConnectorSecrets::default(),
        );
        assert_eq!(d, "status 500");
        let long = "x".repeat(300);
        let d = redacted_login_detail(
            &ManagementError::Auth { status: 401, message: long.clone() },
            &ConnectorSecrets::default(),
        );
        assert!(d.starts_with("status 401: "), "{d}");
        assert!(d.ends_with('…') && d.chars().count() < long.chars().count() + 16, "{d}");
        // classes without a server message stay empty (no invented text)
        assert!(redacted_login_detail(&ManagementError::Timeout, &secrets).is_empty());
        assert!(redacted_login_detail(&ManagementError::Network("refused".into()), &secrets).is_empty());
        // short secrets (under the scrub floor) are not loop-replaced, but
        // real setup keys are far longer than the floor
        let tiny = ConnectorSecrets { setup_key: "abc".into(), ..Default::default() };
        let d = redacted_login_detail(
            &ManagementError::Auth { status: 401, message: "abcd".into() },
            &tiny,
        );
        assert_eq!(d, "status 401: abcd");
    }

    /// 3-state deadline application (upstream ApplySessionDeadline,
    /// engine_authsession.go:17-62): unset keeps, zero disables, value sets.
    #[test]
    fn session_deadline_three_state_application() {
        let mut d = SessionDeadline::Unknown;
        d.apply_wire(None);
        assert_eq!(d, SessionDeadline::Unknown, "unset keeps");
        d.apply_wire(Some(1_700_000_000));
        assert_eq!(d, SessionDeadline::At(1_700_000_000));
        d.apply_wire(None);
        assert_eq!(d, SessionDeadline::At(1_700_000_000), "unset keeps the anchor");
        d.apply_wire(Some(0));
        assert_eq!(d, SessionDeadline::Disabled, "explicit zero disables");
        d.apply_wire(Some(42));
        assert_eq!(d, SessionDeadline::At(42));
        assert_eq!(d.as_str(), "set");
        assert_eq!(SessionDeadline::Unknown.as_str(), "unknown");
        assert_eq!(SessionDeadline::Disabled.as_str(), "disabled");
    }

    /// 0051 §7 item 3 → STAGE 4：`connector_status()` 的 `ice_sockets` 段只报
    /// 受保护 UDP 源的队列深度（`queued`/`taken`；-1 = 无源）。曾随段携带的
    /// 每 peer socket 需求（`need_per_peer`）已随壳层 socket 池一起删除
    /// （官方对齐审计 §2.7 stage 4）。逐字冻结：这一段仍是根对象的尾段。
    #[test]
    fn ice_sockets_section_carries_the_socket_queue_depth() {
        assert_eq!(
            ice_sockets_section(7, 12),
            "\"ice_sockets\":{\"queued\":7,\"taken\":12}"
        );
        assert_eq!(
            ice_sockets_section(-1, -1),
            "\"ice_sockets\":{\"queued\":-1,\"taken\":-1}",
            "-1 = no protected-UDP source attached"
        );
        // 接进一份状态文档后仍须被严格读取器接受（尾段追加，前文字段不动，
        // 且与生产路径同一段拼接代码——缺右花括号这类错误必须在这里就暴露）
        let doc = with_ice_sockets_section(
            "{\"running\":true,\"state\":\"disconnected\"}",
            3,
            4,
            false,
            Some(0),
        );
        assert_eq!(
            doc,
            "{\"running\":true,\"state\":\"disconnected\",\
             \"ice_snapshot_stale\":false,\"ice_snapshot_age_ms\":0,\
             \"ice_sockets\":{\"queued\":3,\"taken\":4}}"
        );
        assert!(
            matches!(config::parse_document(&doc), Ok(Json::Obj(_))),
            "the strict reader accepts the full appended document: {doc}"
        );
        assert!(
            doc.ends_with(",\"ice_sockets\":{\"queued\":3,\"taken\":4}}"),
            "the ice_sockets section stays the trailing section of the root object: {doc}"
        );
        // 2026-10-09: the freshness marks — a cached sample renders stale with
        // its real age; every pre-existing key keeps its position (the marks
        // ride between `ice_peers` and the trailing `ice_sockets` section).
        let stale_doc = with_ice_sockets_section(
            "{\"running\":true,\"state\":\"connected\",\"ice_peers\":[]}",
            3,
            4,
            true,
            Some(8421),
        );
        assert_eq!(
            stale_doc,
            "{\"running\":true,\"state\":\"connected\",\"ice_peers\":[],\
             \"ice_snapshot_stale\":true,\"ice_snapshot_age_ms\":8421,\
             \"ice_sockets\":{\"queued\":3,\"taken\":4}}"
        );
        assert!(matches!(config::parse_document(&stale_doc), Ok(Json::Obj(_))));
        // ... and "no successful ICE read to age" is the document's own
        // `null` — NOT a negative sentinel, which the strict reader rejects.
        let unread_doc = with_ice_sockets_section(
            "{\"running\":true,\"state\":\"connecting\"}",
            0,
            0,
            true,
            None,
        );
        assert!(
            unread_doc.contains(
                "\"ice_snapshot_stale\":true,\"ice_snapshot_age_ms\":null,\
                 \"ice_sockets\":{\"queued\":0,\"taken\":0}}"
            ),
            "{unread_doc}"
        );
        assert!(matches!(config::parse_document(&unread_doc), Ok(Json::Obj(_))), "{unread_doc}");
    }

    /// 0.0.34（peer-status lag REPORT §5 F1）：`status_revision` 是文档**新的
    /// 尾段**——既有字段逐字不动、位置不变（`ice_sockets` 仍是它前面的最后
    /// 一段），追加后严格读取器仍接受。逐字冻结，因为 shell 的变更检测与
    /// 心跳去抖都以"这一段在最后、且只有一个数字字段"为前提。
    #[test]
    fn status_revision_is_tail_appended_after_ice_sockets() {
        let base = with_ice_sockets_section(
            "{\"running\":true,\"state\":\"connected\"}",
            3,
            4,
            false,
            Some(0),
        );
        let doc = with_status_revision(&base, 41);
        assert_eq!(
            doc,
            "{\"running\":true,\"state\":\"connected\",\
             \"ice_snapshot_stale\":false,\"ice_snapshot_age_ms\":0,\
             \"ice_sockets\":{\"queued\":3,\"taken\":4},\"status_revision\":41}"
        );
        assert!(
            doc.ends_with(",\"status_revision\":41}"),
            "status_revision stays the trailing field of the root object: {doc}"
        );
        assert!(matches!(config::parse_document(&doc), Ok(Json::Obj(_))), "{doc}");
        // 0 is a real revision value, never omitted.
        assert!(with_status_revision("{\"running\":false}", 0)
            .ends_with(",\"status_revision\":0}"));
    }

    /// 0.0.34（peer-status lag REPORT §5 F1）：状态边沿的**逐事件 +1** 与
    /// "纯变化才抬"的判据（管理状态机迁移 / running 翻转 / 错误类真的变了），
    /// 以及**纯计数器不抬**（`reconnects`）。
    ///
    /// 断言用的是 `status_events` 的**线程本地点数**（见该模块的测试说明）：
    /// lib 测试二进制并行跑，只有本线程驱动的迁移才能被精确计数。
    #[test]
    fn state_running_and_error_edges_bump_but_pure_counters_do_not() {
        use crate::status_events;
        let shared = ConnectorShared::new(false, None);

        // ① 管理状态机迁移：Disconnected → Connecting，恰好一次边沿。
        let before = status_events::thread_edges();
        shared.transition(ConnEvent::Connect);
        assert_eq!(status_events::thread_edges(), before + 1, "one transition ⇒ one edge");
        assert_eq!(status_events::thread_last_reason(), "connector-state");

        // ② 非法迁移（状态本来就对不上）= 什么都没变 = 不抬。
        let before = status_events::thread_edges();
        shared.transition(ConnEvent::Established); // Connecting → Connected
        assert_eq!(status_events::thread_edges(), before + 1, "a legal transition is an edge");
        let before = status_events::thread_edges();
        shared.transition(ConnEvent::Connect); // illegal from Connected
        assert_eq!(status_events::thread_edges(), before, "an illegal transition changes nothing");

        // ③ running 翻转：只有真的变才抬。
        let before = status_events::thread_edges();
        assert!(!shared.is_running());
        shared.set_running(true);
        assert_eq!(status_events::thread_edges(), before + 1, "running false → true is an edge");
        let before = status_events::thread_edges();
        shared.set_running(true);
        assert_eq!(status_events::thread_edges(), before, "a repeated store is not an edge");

        // ④ last_error：类真的变了才抬（重试循环里的同一错误不是边沿）。
        let before = status_events::thread_edges();
        shared.record_error(&ManagementError::Network("probe".into()));
        assert_eq!(status_events::thread_edges(), before + 1, "a new error class is an edge");
        assert_eq!(status_events::thread_last_reason(), "connector-error");
        let before = status_events::thread_edges();
        shared.record_error(&ManagementError::Network("probe-again".into()));
        assert_eq!(status_events::thread_edges(), before, "the same class is not an edge");
        shared.record_error(&ManagementError::NeedsLogin {
            status: 7,
            message: "login required".into(),
        });
        assert_eq!(status_events::thread_edges(), before + 1, "a different class is an edge");

        // ⑤ 纯计数器：`reconnects` 前进不抬边沿（否则机制退化成定时器）。
        let before = status_events::thread_edges();
        shared.count_retryable_failure();
        shared.count_retryable_failure();
        assert_eq!(shared.lock().reconnects, 2);
        assert_eq!(status_events::thread_edges(), before, "counters are not edges");
    }

    /// 0.0.34（peer-status lag REPORT §5 F1）：尾字段的值就是进程单调的
    /// `status_events::revision`，且**无 connector 的文档也带它**——shell 的
    /// 变更检测不必特判"没有 connector"。
    #[test]
    fn status_documents_carry_the_live_revision_including_with_no_connector() {
        use crate::status_events;
        /// The tail field's value, read the way the shell reads it.
        fn revision_of(doc: &str) -> u64 {
            const MARKER: &str = ",\"status_revision\":";
            let at = doc.find(MARKER).expect("tail field") + MARKER.len();
            let rest = &doc[at..];
            let end = rest.find('}').expect("closing brace");
            rest[..end].parse().expect("a number")
        }
        // "Reading a status document is not an edge" is asserted on the
        // THREAD ledger: the process-wide revision legitimately moves when a
        // concurrent test raises an edge.
        let edges = status_events::thread_edges();
        let before = status_events::revision();
        let doc = connector_status_json();
        assert_eq!(status_events::thread_edges(), edges, "reading a document is not an edge");
        let value = revision_of(&doc);
        assert!(value >= before, "the document carries the live revision ({value} >= {before})");
        assert!(doc.ends_with(&format!(",\"status_revision\":{value}}}")), "{doc}");
        assert!(matches!(config::parse_document(&doc), Ok(Json::Obj(_))), "{doc}");

        // the cheap getter is the same live number, without any document
        let getter = connector_status_revision_json();
        let prefix = "{\"revision\":";
        assert!(getter.starts_with(prefix) && getter.ends_with('}'), "{getter}");
        let getter_value: u64 =
            getter[prefix.len()..getter.len() - 1].parse().expect("getter number");
        assert!(getter_value >= value, "the getter never lags a document read before it");
        status_events::edge("doc-contract-test");
        assert!(status_events::revision() > before);
    }

    /// 2026-10-09（ArkTS 主线程冻结修复）：orchestrator 锁被「另一线程长时间
    /// 持有」（真机形态：ICE pump 在 gather 里持锁 8.4–11 s）时，`status_json()`
    /// 必须于有界时间内返回：`try_lock` 读不到就回最近一次成功的 ICE 子快照
    /// （`ice`/`ice_peers` 两者同一份），以
    /// `ice_snapshot_stale:true` + 真实 `ice_snapshot_age_ms` 标明；从未成功
    /// 读过则输出既有的「未知」形态并 stale、age=null —— 绝不把在线 peer 读成 0
    /// 或把 ICE 面抹成空，也绝不阻塞。锁释放后下一次读取必须重新新鲜且拿到更新
    /// 后的值。
    #[tokio::test(flavor = "multi_thread")]
    async fn status_json_serves_the_last_ice_snapshot_while_the_orchestrator_is_busy() {
        // 读一个 JSON 数字字段（本测试的 stale/age/peers 断言用）。
        fn num_field(doc: &str, key: &str) -> i64 {
            let needle = format!("\"{key}\":");
            let at = doc.find(&needle).unwrap_or_else(|| panic!("missing {key}: {doc}"))
                + needle.len();
            let rest = &doc[at..];
            let end = rest
                .find(|c: char| !c.is_ascii_digit() && c != '-')
                .unwrap_or(rest.len());
            rest[..end].parse().unwrap_or_else(|e| panic!("{key} is not an integer: {e} in {doc}"))
        }

        // 直接搭一个「无 worker / 无 pump」的 handle：本测试自己持有
        // orchestrator 锁，任何后台线程都会把时序变成掷骰子。
        fn bare_status_handle(
            shared: Arc<ConnectorShared>,
            wg: Arc<dyn WgPeerApplier>,
            ice: Arc<Mutex<PeerIceOrchestrator>>,
        ) -> Arc<ConnectorHandle> {
            struct NeverConnects;
            impl ManagementFactory for NeverConnects {
                fn connect(
                    &self,
                ) -> Pin<
                    Box<
                        dyn Future<Output = Result<ManagementGrpcClient, ManagementError>>
                            + Send
                            + '_,
                    >,
                > {
                    Box::pin(async { Err(ManagementError::Network("status-busy-probe".into())) })
                }
            }
            struct NeverApplies;
            impl ConfigApplier for NeverApplies {
                fn apply(&self, _map: &NetworkMap) {}
                fn clear(&self) {}
            }
            let (network_change, _rx) = tokio::sync::watch::channel(0u64);
            // the production spawn always attaches the UDP source (an empty one
            // here, on BOTH the shared snapshot and the handle): without it the
            // frozen `ice_sockets` section renders the `-1` no-source sentinels,
            // which is a different (pre-existing) shape than the one this test
            // is about.
            let udp = Arc::new(
                crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"),
            );
            let _ = shared.ice_sockets.set(udp.clone());
            Arc::new(ConnectorHandle {
                shared,
                wg,
                host: Arc::new(NeverApplies),
                network_change,
                generation: 0,
                management_factory: Arc::new(NeverConnects),
                logout_slot: Arc::new(Mutex::new(None)),
                stop_flag: Arc::new(AtomicBool::new(false)),
                socket_source: None,
                ice_sockets: Some(udp),
                ice_mux: None,
                signal_sockets: None,
                wg_feed: None,
                ice,
                management_dial: None,
                worker: Mutex::new(None),
                runtime: tokio::runtime::Handle::current(),
            })
        }

        let wg: Arc<dyn WgPeerApplier> = Arc::new(WgPeerRegistry::new());
        let ice = Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(
                crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"),
            ),
            signal: Arc::new(LoggingSignalExchange::default()),
            wg: wg.clone(),
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        })));
        ice.lock_poison().set_peers(&["QUJD".to_string()]);

        // handle A 先成功读一次（缓存变热）；handle B 从未成功读过。
        let shared_a = Arc::new(ConnectorShared::new(false, None));
        let _ = shared_a.ice.set(ice.clone());
        let handle_a = bare_status_handle(shared_a.clone(), wg.clone(), ice.clone());
        let shared_b = Arc::new(ConnectorShared::new(false, None));
        let _ = shared_b.ice.set(ice.clone());
        let handle_b = bare_status_handle(shared_b, wg.clone(), ice.clone());

        // ① 新鲜读：stale=false / age=0 / 拿到真实的一 peer 快照。
        let fresh = handle_a.status_json();
        assert!(fresh.contains("\"ice_snapshot_stale\":false"), "{fresh}");
        assert_eq!(num_field(&fresh, "ice_snapshot_age_ms"), 0, "{fresh}");
        assert!(fresh.contains("\"ice\":{\"peers\":1,"), "{fresh}");
        assert!(
            fresh.contains("\"ice_peers\":[{\"pub_key\":\"QUJD\",\"state\":\"idle\""),
            "{fresh}"
        );
        assert!(matches!(config::parse_document(&fresh), Ok(Json::Obj(_))), "{fresh}");

        // ② 另一线程持锁（pump 在 gather 里的形态：锁被占用且不放手，由测试显式
        //    放行，不靠 sleep 猜时序）。
        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let ice_holder = ice.clone();
        let holder = std::thread::spawn(move || {
            let _guard = ice_holder.lock_poison();
            acquired_tx.send(()).expect("signal acquisition");
            release_rx.recv().expect("hold until the test releases");
        });
        acquired_rx.recv().expect("the holder took the orchestrator lock");

        let t0 = std::time::Instant::now();
        let busy_a = handle_a.status_json();
        let busy_a_elapsed = t0.elapsed();
        let t1 = std::time::Instant::now();
        let busy_b = handle_b.status_json();
        let busy_b_elapsed = t1.elapsed();
        assert!(
            busy_a_elapsed < Duration::from_millis(50),
            "a busy orchestrator must not block the status read: {busy_a_elapsed:?}"
        );
        assert!(
            busy_b_elapsed < Duration::from_millis(50),
            "a busy orchestrator must not block the never-read status read: {busy_b_elapsed:?}"
        );

        // A：缓存值原样返回（不是 0 peer、不是空 ICE 面），stale + 真实 age。
        assert!(busy_a.contains("\"ice_snapshot_stale\":true"), "{busy_a}");
        assert!(busy_a.contains("\"ice\":{\"peers\":1,"), "{busy_a}");
        assert!(
            busy_a.contains("\"ice_peers\":[{\"pub_key\":\"QUJD\",\"state\":\"idle\""),
            "{busy_a}"
        );
        let age = num_field(&busy_a, "ice_snapshot_age_ms");
        assert!((0..=60_000).contains(&age), "a cached sample carries its real age: {age}");
        assert!(matches!(config::parse_document(&busy_a), Ok(Json::Obj(_))), "{busy_a}");

        // B：从未成功读过 ⇒ 既有的「未知」形态（0 peer 摘要 + ice_peers:null），
        //    但 stale=true 且 age=null，不会被当成真实状态。
        //    （age 用文档自己的 null 而不是负数哨兵：负数会被 crate 自己的严格
        //    读取器拒收，N2-H freeze facts 就是用它读这份文档的。）
        assert!(busy_b.contains("\"ice_snapshot_stale\":true"), "{busy_b}");
        assert!(busy_b.contains("\"ice_snapshot_age_ms\":null"), "{busy_b}");
        assert!(busy_b.contains("\"ice\":{\"peers\":0,"), "{busy_b}");
        assert!(busy_b.contains("\"ice_peers\":null"), "{busy_b}");

        // ③ 放锁：下一次读取重新新鲜，且拿到更新后的值（B 也补上缓存）。
        release_tx.send(()).expect("release the orchestrator lock");
        holder.join().expect("the holder thread");

        let after = handle_a.status_json();
        assert!(after.contains("\"ice_snapshot_stale\":false"), "{after}");
        assert_eq!(num_field(&after, "ice_snapshot_age_ms"), 0, "{after}");
        let after_b = handle_b.status_json();
        assert!(after_b.contains("\"ice_snapshot_stale\":false"), "{after_b}");
        assert!(after_b.contains("\"ice\":{\"peers\":1,"), "{after_b}");

        ice.lock_poison().set_peers(&["QUJD".to_string(), "QkJC".to_string()]);
        let updated = handle_a.status_json();
        assert!(updated.contains("\"ice_snapshot_stale\":false"), "{updated}");
        assert_eq!(num_field(&updated, "ice_snapshot_age_ms"), 0, "{updated}");
        assert!(updated.contains("\"ice\":{\"peers\":2,"), "{updated}");
        assert!(updated.contains("\"pub_key\":\"QUJD\""), "{updated}");
        assert!(updated.contains("\"pub_key\":\"QkJC\""), "{updated}");
    }

    #[test]
    fn status_json_contract_and_strict_reader_roundtrip() {
        let status = ConnectorStatus {
            running: true,
            state: ConnState::Connected,
            started_at_unix: Some(1_000),
            last_update_unix: Some(2_000),
            peer_count: 3,
            route_count: 2,
            reconnects: 1,
            last_error: Some(ErrorClass::Auth { status: 7 }),
            deadline: SessionDeadline::At(1_700_000_000),
            wg_apply_failed: false,
            wg_apply_errors: 0,
            logout_ok: None,
            terminal: false,
            ice: IceOrchestratorSummary {
                peers: 2,
                connected: 1,
                failed: 1,
                endpoints_applied: 1,
                reachable: 1,
                last_error: Some(ErrorClass::Network),
                ..Default::default()
            },
            signal: SignalLinkStatus {
                registered: true,
                reconnects: 1,
                last_error: Some(ErrorClass::Timeout),
            },
            wg: crate::wg_device::WgDataplaneStatus {
                fed_socket: true,
                fed_tun: true,
                device_up: true,
                ready: true,
                peers_with_session: 1,
                handshakes: 3,
                tx_packets: 9,
                tx_bytes: 900,
                rx_packets: 8,
                rx_bytes_to_tun: 800,
                dropped_no_route: 1,
                decrypt_errors: 2,
                // 0.0.26 gap 3: a NON-zero value on purpose — the field must be
                // proven exported, not merely defaulted to 0.
                unknown_peer_drops: 4,
                // N13-D1: the per-peer attribution tail — one peer with a
                // live session riding the carrier, one registered peer with
                // no session (both entry shapes frozen here). N13-D4 appends
                // the per-peer transfer counters (plaintext bytes) at the END
                // of each entry.
                wg_peers: vec![
                    crate::wg_device::WgPeerStatus {
                        pub_key_b64: "bjEzLWQxLXBlZXItc2Vzc2lvbg==".to_string(),
                        endpoint: None,
                        allowed_ips: vec![([10, 30, 30, 2], 32)],
                        session_established: true,
                        expired: false,
                        last_handshake_s: 12,
                        egress_local: Some(([192, 168, 1, 5], 51820)),
                        carrier_attached: true,
                        on_carrier: true,
                        tx_bytes: 512,
                        rx_bytes: 1024,
                    },
                    crate::wg_device::WgPeerStatus {
                        pub_key_b64: "bjEzLWQxLXBlZXItaWRsZQ==".to_string(),
                        endpoint: Some(([203, 0, 113, 9], 51820)),
                        allowed_ips: vec![([10, 30, 30, 3], 32), ([10, 30, 30, 4], 32)],
                        session_established: false,
                        expired: false,
                        last_handshake_s: -1,
                        egress_local: None,
                        carrier_attached: false,
                        on_carrier: false,
                        tx_bytes: 0,
                        rx_bytes: 0,
                    },
                ],
                ..Default::default()
            },
            recreate: RecreateStatus {
                required: false,
                count: 2,
                exhausted: false,
                cooling_down: true,
                reason: "route-set-changed".to_string(),
            },
            relay: RelayStatus::disabled(),
            peer_relays: None,
            ice_peers: None,
            ice_mux: None,
        };
        let json = status.to_json();
        assert!(json.contains("\"running\":true"), "{json}");
        assert!(json.contains("\"state\":\"connected\""), "{json}");
        assert!(json.contains("\"peer_count\":3"), "{json}");
        assert!(json.contains("\"route_count\":2"), "{json}");
        assert!(json.contains("\"reconnects\":1"), "{json}");
        assert!(json.contains("\"last_error\":{\"class\":\"auth\",\"status\":7}"), "{json}");
        assert!(json.contains("\"session_expiry\":\"set\""), "{json}");
        assert!(json.contains("\"session_expires_at_unix\":1700000000"), "{json}");
        assert!(json.contains("\"logout_ok\":null"), "{json}");
        // N5c: the per-peer ICE summary rides the status document
        // (unknown_signal = signal frames dropped for an unmatched sender key;
        // device run 3 stalled the whole negotiation with this as the ONLY
        // symptom, so it is part of the frozen contract). 0.0.27 appends the
        // ICE pump pass counters (the CPU report's §1.1 unobservable pass
        // rate) at the TAIL of the frozen summary.
        assert!(
            json.contains(
                "\"ice\":{\"peers\":2,\"idle\":0,\"gathering\":0,\"checking\":0,\"connected\":1,\
                 \"disconnected\":0,\"failed\":1,\"endpoints_applied\":1,\"reachable\":1,\
                 \"unknown_signal\":0,\
                 \"last_error\":{\"class\":\"network\",\"status\":0},\
                 \"pump_passes_total\":0,\"pump_passes_per_10s\":0,\
                 \"peers_online\":0,\"peers_relay_only\":0}"
            ),
            "{json}"
        );
        // N7: the WG data-plane summary (feeds / device / REAL readiness +
        // device counters — no key material). N2-H: byte counters ride along
        // so counter reconciliation can read connector_status() directly.
        // N13-D2: the relay-carrier counters are APPENDED after the pre-D2
        // fields (positional contract; zero here — the fixture has no lane).
        // N13-D1: the per-peer session attribution is APPENDED after those,
        // so `wg_peers` is the LAST `wg` field (relay stays last in the
        // document — the `wg` object only moves its own tail). N13-D4: the
        // per-peer transfer counters (`tx_bytes`/`rx_bytes`, PLAINTEXT bytes)
        // are appended LAST inside each peer entry, so positional readers of
        // the N13-D1/D2 head are unaffected.
        assert!(
            json.contains(
                "\"wg\":{\"fed_socket\":true,\"fed_tun\":true,\"device_up\":true,\"ready\":true,\
                 \"peers_with_session\":1,\"handshakes\":3,\"tx_packets\":9,\"tx_bytes\":900,\
                 \"rx_packets\":8,\"rx_bytes_to_tun\":800,\
                 \"dropped_no_route\":1,\"decrypt_errors\":2,\"unknown_peer_drops\":4,\
                 \"carrier_tx_packets\":0,\
                 \"carrier_tx_bytes\":0,\"carrier_rejects\":0,\"carrier_takeovers\":0,\
                 \"direct_restores\":0,\"wg_peers\":[\
                 {\"pub_key_b64\":\"bjEzLWQxLXBlZXItc2Vzc2lvbg==\",\"endpoint\":null,\
                 \"allowed_ips\":[\"10.30.30.2/32\"],\"session_established\":true,\
                 \"expired\":false,\"last_handshake_s\":12,\
                 \"egress_local\":\"192.168.1.5:51820\",\"carrier_attached\":true,\
                 \"on_carrier\":true,\"tx_bytes\":512,\"rx_bytes\":1024},\
                 {\"pub_key_b64\":\"bjEzLWQxLXBlZXItaWRsZQ==\",\
                 \"endpoint\":\"203.0.113.9:51820\",\
                 \"allowed_ips\":[\"10.30.30.3/32\",\"10.30.30.4/32\"],\
                 \"session_established\":false,\"expired\":false,\"last_handshake_s\":null,\
                 \"egress_local\":null,\"carrier_attached\":false,\"on_carrier\":false,\
                 \"tx_bytes\":0,\"rx_bytes\":0}]}"
            ),
            "{json}"
        );
        // N8: the controlled-recreate summary rides the same document
        assert!(
            json.contains(
                "\"recreate\":{\"required\":false,\"count\":2,\"exhausted\":false,\
                 \"cooling_down\":true,\"reason\":\"route-set-changed\"}"
            ),
            "{json}"
        );
        // the relay segment stays the LAST pre-existing section of the
        // document (the ets consumer reads by field; N13-D1 must not move it);
        // the 2026-10-06 `peer_relays` tail follows it ADDITIVELY, the
        // 2026-10-07 `ice_peers` tail follows THAT and the 0.0.26 `ice_mux`
        // tail follows those.
        assert!(
            json.ends_with(&format!(
                "\"relay\":{},\"peer_relays\":null,\"ice_peers\":null,\"ice_mux\":null}}",
                status.relay.to_json()
            )),
            "relay keeps its position; peer_relays / ice_peers / ice_mux are the tails: {json}"
        );
        assert!(matches!(config::parse_document(&json), Ok(Json::Obj(_))));

        // 2026-10-06 (netbird status -d): `peer_relays` — the ACTUAL per-peer
        // relay lane map — is TAIL-appended AFTER the frozen `relay` object.
        // Shape contract: `null` = no carrier armed, `[]` = carrier armed with
        // no lane attached, entries = the attached lanes (public key + the
        // relay URL the lane rides), public-key sorted.
        assert_eq!(
            peer_relays_json(None),
            "\"peer_relays\":null",
            "no carrier armed is the honest null, never an empty array"
        );
        assert_eq!(peer_relays_json(Some(&[])), "\"peer_relays\":[]");
        let mut with_lanes = status.clone();
        with_lanes.peer_relays = Some(vec![
            PeerRelayStatus {
                pub_key_b64: "YWFhYQ==".to_string(),
                relay_url: "rels://ctrl.example:28443".to_string(),
            },
            PeerRelayStatus {
                pub_key_b64: "YmJiYg==".to_string(),
                relay_url: "rel://127.0.0.1:33000".to_string(),
            },
        ]);
        let lanes_json = with_lanes.to_json();
        assert!(
            lanes_json.contains(
                "\"peer_relays\":[{\"pub_key_b64\":\"YWFhYQ==\",\
                 \"relay_url\":\"rels://ctrl.example:28443\"},\
                 {\"pub_key_b64\":\"YmJiYg==\",\"relay_url\":\"rel://127.0.0.1:33000\"}]"
            ),
            "{lanes_json}"
        );
        assert!(
            lanes_json.contains(&format!(
                "\"relay\":{},\"peer_relays\":[",
                status.relay.to_json()
            )),
            "the frozen relay object keeps its exact shape before the tail: {lanes_json}"
        );
        assert!(
            lanes_json.ends_with("],\"ice_peers\":null,\"ice_mux\":null}"),
            "peer_relays keeps its shape and the ice_peers/ice_mux tails follow (additive only): {lanes_json}"
        );
        assert!(matches!(config::parse_document(&lanes_json), Ok(Json::Obj(_))));

        let empty = ConnectorStatus {
            running: false,
            state: ConnState::Disconnected,
            started_at_unix: None,
            last_update_unix: None,
            peer_count: 0,
            route_count: 0,
            reconnects: 0,
            last_error: None,
            deadline: SessionDeadline::Unknown,
            wg_apply_failed: false,
            wg_apply_errors: 0,
            logout_ok: None,
            terminal: false,
            ice: IceOrchestratorSummary::default(),
            signal: SignalLinkStatus::default(),
            wg: crate::wg_device::WgDataplaneStatus::default(),
            recreate: RecreateStatus::default(),
            relay: RelayStatus::disabled(),
            peer_relays: None,
            ice_peers: None,
            ice_mux: None,
        }
        .to_json();
        assert!(empty.contains("\"running\":false"), "{empty}");
        assert!(empty.contains("\"state\":\"disconnected\""), "{empty}");
        assert!(empty.contains("\"last_error\":null"), "{empty}");
        assert!(empty.contains("\"session_expiry\":\"unknown\""), "{empty}");
        assert!(empty.contains("\"session_expires_at_unix\":null"), "{empty}");
        assert!(
            empty.contains("\"ice\":{\"peers\":0,\"idle\":0"),
            "default ICE summary must render: {empty}"
        );
        assert!(
            empty.contains("\"signal\":{\"registered\":false,\"reconnects\":0,\"last_error\":null}"),
            "default signal summary must render: {empty}"
        );
        assert!(
            empty.contains(
                "\"wg\":{\"fed_socket\":false,\"fed_tun\":false,\"device_up\":false,\
                 \"ready\":false,\"peers_with_session\":0,\"handshakes\":0,\"tx_packets\":0,\
                 \"tx_bytes\":0,\"rx_packets\":0,\"rx_bytes_to_tun\":0,\
                 \"dropped_no_route\":0,\"decrypt_errors\":0,\"unknown_peer_drops\":0,\
                 \"carrier_tx_packets\":0,\
                 \"carrier_tx_bytes\":0,\"carrier_rejects\":0,\"carrier_takeovers\":0,\
                 \"direct_restores\":0,\"wg_peers\":[]}"
            ),
            "default wg summary must render: {empty}"
        );
        assert!(
            empty.contains(
                "\"recreate\":{\"required\":false,\"count\":0,\"exhausted\":false,\
                 \"cooling_down\":false,\"reason\":\"none\"}"
            ),
            "default recreate summary must render: {empty}"
        );
        assert!(
            empty.contains("\"relay\":")
                && empty.ends_with("\"peer_relays\":null,\"ice_peers\":null,\"ice_mux\":null}"),
            "the no-carrier default renders all three tails as null: {empty}"
        );
        assert!(matches!(config::parse_document(&empty), Ok(Json::Obj(_))));
    }

    /// 2026-10-07 (per-peer ICE detail): the `ice_peers` tail is the
    /// three-state contract (`null` = no orchestrator at all, `[]` =
    /// orchestrator armed with ZERO peers, array = one entry per peer,
    /// public-key sorted) with an EXACT byte shape per entry: state token,
    /// role, the selected pair's `{type,address,port}` endpoints (`null` when
    /// NOTHING was selected — the first collected candidate is never
    /// substituted), the landing/reachability facts and the class-only
    /// `last_error` (the same safe serialization as the frozen `ice` summary).
    /// No latency, no state-change timestamp: neither is retained anywhere, so
    /// neither is invented here.
    #[test]
    fn status_ice_peers_tail_exact_serialization_and_reader_contract() {
        // no orchestrator → the honest null (an `[]` would claim one exists)
        assert_eq!(ice_peers_json(None), "\"ice_peers\":null");
        // orchestrator armed, ZERO peers → the honest empty array
        assert_eq!(ice_peers_json(Some(&[])), "\"ice_peers\":[]");

        let idle = PeerIceDetail {
            pub_key: "QUJD".to_string(),
            state: crate::peer_conn::PeerIceState::Idle,
            controlling: None,
            selected_local: None,
            selected_remote: None,
            endpoint_applied: false,
            reachable: false,
            last_error: None,
            ice_retry: crate::peer_conn::IceRetryMode::Fast,
            transport: crate::peer_conn::PeerTransport::Offline,
        };
        let connected = PeerIceDetail {
            pub_key: "REVG".to_string(),
            state: crate::peer_conn::PeerIceState::Connected,
            controlling: Some(true),
            selected_local: Some(IceCandidateEndpoint {
                typ: crate::ice::CandidateType::Host,
                address: "192.168.1.5".to_string(),
                port: 51820,
            }),
            selected_remote: Some(IceCandidateEndpoint {
                typ: crate::ice::CandidateType::Srflx,
                address: "203.0.113.9".to_string(),
                port: 51821,
            }),
            endpoint_applied: true,
            reachable: true,
            last_error: None,
            ice_retry: crate::peer_conn::IceRetryMode::Fast,
            transport: crate::peer_conn::PeerTransport::IceDirect,
        };
        // Disconnected KEEPS its selected pair (the live session snapshot
        // still holds it) but `reachable` stays FALSE: a retained endpoint is
        // never upgraded into a connection, and the class-only error renders.
        let disconnected = PeerIceDetail {
            pub_key: "R0hJ".to_string(),
            state: crate::peer_conn::PeerIceState::Disconnected,
            controlling: Some(false),
            selected_local: Some(IceCandidateEndpoint {
                typ: crate::ice::CandidateType::Prflx,
                address: "10.0.0.7".to_string(),
                port: 41000,
            }),
            selected_remote: Some(IceCandidateEndpoint {
                typ: crate::ice::CandidateType::Relay,
                address: "198.51.100.5".to_string(),
                port: 28443,
            }),
            endpoint_applied: true,
            reachable: false,
            last_error: Some(ErrorClass::Auth { status: 7 }),
            // the hourly guard档 is observable per peer
            ice_retry: crate::peer_conn::IceRetryMode::Hourly,
            transport: crate::peer_conn::PeerTransport::Offline,
        };
        let details = ice_peers_json(Some(&[idle.clone(), connected.clone(), disconnected.clone()]));
        assert_eq!(
            details,
            "\"ice_peers\":[\
             {\"pub_key\":\"QUJD\",\"state\":\"idle\",\"controlling\":null,\
             \"selected_local\":null,\"selected_remote\":null,\
             \"endpoint_applied\":false,\"reachable\":false,\"last_error\":null,\
             \"ice_retry\":\"fast\",\"transport\":\"offline\"},\
             {\"pub_key\":\"REVG\",\"state\":\"connected\",\"controlling\":true,\
             \"selected_local\":{\"type\":\"host\",\"address\":\"192.168.1.5\",\"port\":51820},\
             \"selected_remote\":{\"type\":\"srflx\",\"address\":\"203.0.113.9\",\"port\":51821},\
             \"endpoint_applied\":true,\"reachable\":true,\"last_error\":null,\
             \"ice_retry\":\"fast\",\"transport\":\"ice-direct\"},\
             {\"pub_key\":\"R0hJ\",\"state\":\"disconnected\",\"controlling\":false,\
             \"selected_local\":{\"type\":\"prflx\",\"address\":\"10.0.0.7\",\"port\":41000},\
             \"selected_remote\":{\"type\":\"relay\",\"address\":\"198.51.100.5\",\"port\":28443},\
             \"endpoint_applied\":true,\"reachable\":false,\
             \"last_error\":{\"class\":\"auth\",\"status\":7},\"ice_retry\":\"hourly\",\
             \"transport\":\"offline\"}]"
        );
        // the guard retry档 token is projected per peer (the alignment
        // `PartiallyConnected` state surface): both values are reachable.
        assert!(details.contains("\"ice_retry\":\"fast\""), "{details}");
        assert!(details.contains("\"ice_retry\":\"hourly\""), "{details}");
        // every candidate type token is reachable through the projection
        for token in [
            "\"type\":\"host\"",
            "\"type\":\"srflx\"",
            "\"type\":\"prflx\"",
            "\"type\":\"relay\"",
        ] {
            assert!(details.contains(token), "missing {token}: {details}");
        }
        // the deliberately absent facts stay absent
        assert!(!details.contains("rtt"), "no latency is retained: {details}");
        assert!(
            !details.contains("timestamp") && !details.contains("_ms"),
            "no state-change timestamp is retained: {details}"
        );

        // document level: `peer_relays` keeps its exact bytes and `ice_peers`
        // rides immediately after it (the additive tail); 0.0.26 appends the
        // `ice_mux` tail after THAT, and the strict reader accepts the whole
        // document.
        let registry = WgPeerRegistry::new();
        let shared = ConnectorShared::new(false, None);
        let mut status = ConnectorStatus::snapshot(
            &shared,
            &registry,
            Some(vec![PeerRelayStatus {
                pub_key_b64: "QUJD".to_string(),
                relay_url: "rel://relay.example:33000".to_string(),
            }]),
            &shared.ice_status_sample(),
        );
        status.ice_peers = Some(vec![idle, connected, disconnected]);
        status.ice_mux = Some(crate::ice_mux::MuxStats {
            reads: 7,
            xor_hits: 3,
            xor_misses: 5,
            xor_filled: 2,
            ..Default::default()
        });
        let json = status.to_json();
        let lanes = "\"peer_relays\":[{\"pub_key_b64\":\"QUJD\",\
                     \"relay_url\":\"rel://relay.example:33000\"}]";
        let mux = "\"ice_mux\":{\"reads\":7,\"xor_hits\":3,\"xor_misses\":5,\
                   \"xor_expired\":0,\"xor_filled\":2,\"overlay_dropped\":0,\
                   \"stun_unknown\":0,\"data_unknown\":0,\"queue_dropped\":0}";
        assert!(
            json.contains(&format!("{lanes},{details},{mux}")),
            "ice_peers must ride immediately after peer_relays: {json}"
        );
        assert!(
            json.ends_with(&format!("{mux}}}")),
            "ice_mux is the ConnectorStatus document tail: {json}"
        );
        assert!(
            json.rfind("\"peer_relays\":").expect("peer_relays") < json.rfind("\"ice_peers\":").expect("ice_peers"),
            "the tail order is peer_relays then ice_peers: {json}"
        );
        assert!(
            json.rfind("\"ice_peers\":").expect("ice_peers") < json.rfind("\"ice_mux\":").expect("ice_mux"),
            "the tail order is ice_peers then ice_mux: {json}"
        );

        // the contract reader: by key, the array carries exactly the nine
        // documented keys in order; each endpoint object is exactly
        // {type,address,port} in order; the frozen last_error object is the
        // same safe class+status shape (never a message), and the appended
        // guard retry档 token is the last key.
        fn obj_keys(v: &Json) -> Vec<String> {
            match v {
                Json::Obj(entries) => entries.iter().map(|(k, _)| k.clone()).collect(),
                other => panic!("expected a JSON object, got {other:?}"),
            }
        }
        fn obj_get<'a>(v: &'a Json, key: &str) -> &'a Json {
            match v {
                Json::Obj(entries) => entries
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v)
                    .unwrap_or_else(|| panic!("missing key {key} in {v:?}")),
                other => panic!("expected a JSON object, got {other:?}"),
            }
        }
        let Json::Obj(root) = config::parse_document(&json).expect("strict reader") else {
            panic!("the status document must be an object");
        };
        let root = Json::Obj(root);
        let Json::Arr(items) = obj_get(&root, "ice_peers") else {
            panic!("ice_peers must be an array");
        };
        assert_eq!(items.len(), 3, "one entry per peer");
        let joined = |v: &Json| obj_keys(v).join(",");
        assert_eq!(
            joined(&items[0]),
            "pub_key,state,controlling,selected_local,selected_remote,\
             endpoint_applied,reachable,last_error,ice_retry,transport",
            "the per-peer key order is the frozen contract"
        );
        assert_eq!(
            obj_get(&items[1], "transport"),
            &Json::Str("ice-direct".to_string()),
            "R1: the additive three-state bearer rides the per-peer tail"
        );
        assert_eq!(
            obj_get(&items[2], "ice_retry"),
            &Json::Str("hourly".to_string()),
            "the guard retry档 is projected verbatim"
        );
        assert_eq!(joined(obj_get(&items[1], "selected_local")), "type,address,port");
        assert_eq!(joined(obj_get(&items[1], "selected_remote")), "type,address,port");
        assert_eq!(obj_get(obj_get(&items[1], "selected_local"), "port"), &Json::Num(51820));
        assert_eq!(
            obj_get(obj_get(&items[2], "selected_remote"), "type"),
            &Json::Str("relay".to_string())
        );
        assert_eq!(obj_get(&items[0], "controlling"), &Json::Null, "no session → role unknown");
        assert_eq!(obj_get(&items[0], "selected_local"), &Json::Null, "nothing selected → null");
        assert_eq!(obj_get(&items[1], "reachable"), &Json::Bool(true));
        assert_eq!(
            obj_get(&items[2], "reachable"),
            &Json::Bool(false),
            "a retained endpoint is not a connection"
        );
        assert_eq!(
            obj_get(&items[2], "last_error"),
            &Json::Obj(vec![
                ("class".to_string(), Json::Str("auth".to_string())),
                ("status".to_string(), Json::Num(7)),
            ]),
            "the class-only error shape is preserved"
        );
        let Json::Arr(peer_relays) = obj_get(&root, "peer_relays") else {
            panic!("peer_relays must be an array");
        };
        assert_eq!(peer_relays.len(), 1);
        assert_eq!(
            joined(&peer_relays[0]),
            "pub_key_b64,relay_url",
            "the pre-existing entry shape is unchanged"
        );
        // 0.0.26 gap 1: the `ice_mux` tail is the strict-reader-visible counter
        // object and carries exactly the documented keys in order.
        let mux = obj_get(&root, "ice_mux");
        let Json::Obj(mux_entries) = mux else {
            panic!("ice_mux must be an object here");
        };
        assert_eq!(
            mux_entries.iter().map(|(k, _)| k.clone()).collect::<Vec<String>>().join(","),
            "reads,xor_hits,xor_misses,xor_expired,xor_filled,overlay_dropped,\
             stun_unknown,data_unknown,queue_dropped",
            "the ice_mux key order is the frozen contract"
        );
        assert_eq!(obj_get(mux, "xor_misses"), &Json::Num(5));
    }

    /// 2026-10-07 (2026-10-09: caller-supplied sample): `ConnectorStatus::snapshot`
    /// fills BOTH `ice` (summary) and `ice_peers` (details) from ONE
    /// [`IceStatusSample`] — the sample the caller took with the SINGLE
    /// non-blocking [`ConnectorShared::ice_status_sample`] acquisition — so the
    /// two surfaces always describe the same peer set (a second read could
    /// straddle a `set_peers`/re-selection and publish counts and details of
    /// different snapshots). Three states: no orchestrator → `null`;
    /// orchestrator with ZERO peers → `[]`; armed with peers → one
    /// public-key-sorted detail per peer.
    #[test]
    fn status_snapshot_reads_the_orchestrator_once_for_summary_and_details() {
        let wg: Arc<dyn WgPeerApplier> = Arc::new(WgPeerRegistry::new());

        // (1) no orchestrator (unit-test construction): null, never []
        let bare = ConnectorShared::new(false, None);
        let status = ConnectorStatus::snapshot(&bare, wg.as_ref(), None, &bare.ice_status_sample());
        assert_eq!(status.ice_peers, None);
        assert_eq!(status.ice, IceOrchestratorSummary::default());
        assert!(
            status.to_json().ends_with("\"peer_relays\":null,\"ice_peers\":null,\"ice_mux\":null}"),
            "{}",
            status.to_json()
        );

        // (2) orchestrator armed with ZERO peers: [] (not null)
        let shared = ConnectorShared::new(false, None);
        let ice = Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(
                crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"),
            ),
            signal: Arc::new(LoggingSignalExchange::default()),
            wg: wg.clone(),
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        })));
        let _ = shared.ice.set(ice.clone());
        let empty_peers =
            ConnectorStatus::snapshot(&shared, wg.as_ref(), None, &shared.ice_status_sample());
        assert_eq!(empty_peers.ice_peers, Some(vec![]), "armed with zero peers is [], never null");
        assert_eq!(empty_peers.ice, IceOrchestratorSummary::default());
        assert!(
            empty_peers.to_json().ends_with(",\"ice_peers\":[],\"ice_mux\":null}"),
            "{}",
            empty_peers.to_json()
        );

        // (3) one peer with no session yet: Idle / unknown role / unknown
        // endpoints — and the summary and the detail table describe the SAME
        // peer set (the one-lock rule, observed on the production assembly).
        ice.lock_poison().set_peers(&["UEVFUjA=".to_string()]);
        let status = ConnectorStatus::snapshot(&shared, wg.as_ref(), None, &shared.ice_status_sample());
        let details = status.ice_peers.clone().expect("armed orchestrator → Some");
        assert_eq!(details.len(), status.ice.peers, "counts and details are one snapshot");
        assert_eq!(status.ice.idle, 1);
        assert_eq!(details[0].state, crate::peer_conn::PeerIceState::Idle);
        assert_eq!(details[0].controlling, None);
        assert_eq!(details[0].selected_local, None);
        assert_eq!(details[0].selected_remote, None);
        assert!(!details[0].reachable);
        assert_eq!(details, ice.lock_poison().ice_details(), "equal to the orchestrator's own read");
        let json = status.to_json();
        assert!(
            json.ends_with(
                ",\"ice_peers\":[{\"pub_key\":\"UEVFUjA=\",\"state\":\"idle\",\
                 \"controlling\":null,\"selected_local\":null,\"selected_remote\":null,\
                 \"endpoint_applied\":false,\"reachable\":false,\"last_error\":null,\
                 \"ice_retry\":\"fast\",\"transport\":\"offline\"}],\
                 \"ice_mux\":null}"
            ),
            "{json}"
        );
        assert!(matches!(config::parse_document(&json), Ok(Json::Obj(_))));
    }

    #[test]
    fn wg_registry_replaces_and_clears() {
        let registry = WgPeerRegistry::new();
        assert!(registry.is_empty());
        let peers = vec![
            WgPeerEntry {
                pub_key_b64: "QUJDREVGRw==".into(),
                allowed_ips: vec![config::Route { addr: [10, 30, 30, 1], prefix_len: 32 }],
            },
            WgPeerEntry { pub_key_b64: "T0ZGTElORQ==".into(), allowed_ips: vec![] },
        ];
        registry.apply_peers(&peers).expect("apply");
        assert_eq!(registry.snapshot(), peers);
        assert_eq!(registry.len(), 2);
        // full-snapshot semantics: a smaller map replaces, not appends
        registry.apply_peers(&peers[..1]).expect("apply");
        assert_eq!(registry.snapshot(), peers[..1]);
        registry.clear();
        assert!(registry.is_empty());
    }

    /// N5c: endpoint landing on the registry — registered peers only
    /// (fail-closed), latest record wins, clear() tears endpoints down.
    #[test]
    fn wg_registry_endpoints_apply_replace_and_clear() {
        let registry = WgPeerRegistry::new();
        let peers = vec![WgPeerEntry {
            pub_key_b64: "UDI=".into(),
            allowed_ips: vec![config::Route { addr: [10, 0, 0, 1], prefix_len: 32 }],
        }];
        registry.apply_peers(&peers).expect("apply");
        // unregistered peer is REJECTED, never silently stored
        assert!(registry.apply_endpoint("VU5LTk9XTg==", [127, 0, 0, 1], 51820).is_err());
        registry.apply_endpoint("UDI=", [127, 0, 0, 1], 51820).expect("land");
        assert_eq!(registry.endpoint("UDI="), Some(([127, 0, 0, 1], 51820)));
        // re-selection replaces the endpoint
        registry.apply_endpoint("UDI=", [127, 0, 0, 1], 51821).expect("replace");
        assert_eq!(registry.endpoint("UDI="), Some(([127, 0, 0, 1], 51821)));
        assert_eq!(registry.endpoints().len(), 1);
        registry.clear();
        assert_eq!(registry.endpoint("UDI="), None, "clear() must tear endpoints down");

        // the trait default is loud-unsupported (fail-closed for seams that
        // cannot land endpoints)
        struct NoEndpointWg;
        impl WgPeerApplier for NoEndpointWg {
            fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
                Ok(())
            }
            fn clear(&self) {}
        }
        assert_eq!(
            NoEndpointWg.apply_endpoint("X", [1, 2, 3, 4], 1),
            Err("wg-endpoint-unsupported".to_string())
        );
    }

    /// N5c × N3-7 linkage through the REAL apply_update path: with the ICE
    /// orchestrator holding peers but NONE reachable, the default route
    /// stays HELD even when the WG seam reports tunnel_ready().
    #[test]
    fn apply_update_gate_holds_default_route_while_no_ice_peer_is_reachable() {
        struct ReadyWg;
        impl WgPeerApplier for ReadyWg {
            fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
                Ok(())
            }
            fn clear(&self) {}
            fn tunnel_ready(&self) -> bool {
                true
            }
        }
        let shared = ConnectorShared::new(false, None);
        let ice = Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source")),
            signal: Arc::new(crate::peer_conn::LoggingSignalExchange::default()),
            wg: Arc::new(ReadyWg),
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        })));
        ice.lock_poison().set_peers(&["UEVFUjA=".to_string()]);
        let _ = shared.ice.set(ice.clone());

        shared.apply_update(
            &ReadyWg,
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: Some(crate::network_map::NetbirdServers {
                    stuns: vec!["stun:stun.netbird.io:3478".into()],
                    ..Default::default()
                }),
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let json = shared.network_config_json();
        assert!(
            json.contains("\"default_route\":{\"allowed\":false,\"reason\":\"default-route-held:data-plane-not-ready\"}"),
            "no reachable ICE peer must hold the default route: {json}"
        );
        assert!(!json.contains("{\"network\":\"0.0.0.0/0\""), "held route leaked: {json}");
        // the orchestrator got the map's connectable peers + the stuns
        let guard = ice.lock_poison();
        assert_eq!(guard.peer_keys(), vec!["UEVFUjA=".to_string()]);
        assert_eq!(guard.stuns().len(), 1);
        // no peers at all in the orchestrator view → N3-7 semantics unchanged
        drop(guard);
        ice.lock_poison().set_peers(&[]);
        shared.apply_update(
            &ReadyWg,
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let ready_json = shared.network_config_json();
        assert!(
            ready_json.contains("\"default_route\":{\"allowed\":true"),
            "peers==0 must not change N3-7 semantics (ReadyWg is ready): {ready_json}"
        );
    }

    /// N6 wiring: `apply_update` must hand the map's managed routes to the WG
    /// seam (the registry RECORDS them; the real device installs them into
    /// its routing table — `wg_device::route_overlay_tests` pins the data
    /// plane). Full-snapshot semantics: a later map without routes clears
    /// the seam's route set.
    #[test]
    fn apply_update_hands_managed_routes_to_the_wg_seam() {
        let shared = ConnectorShared::new(false, None);
        let registry = Arc::new(WgPeerRegistry::default());
        shared.apply_update(
            registry.as_ref(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let routes = registry.managed_routes();
        assert_eq!(routes.len(), 2, "both map routes must reach the WG seam");
        assert!(
            routes
                .iter()
                .any(|r| r.network.prefix_len == 0 && r.peer == "relay" && r.metric == 9999)
        );
        assert!(
            routes
                .iter()
                .any(|r| r.network.addr == [172, 16, 0, 0] && r.network.prefix_len == 12 && r.metric == 10)
        );
        assert_eq!(registry.len(), 3, "peers ride the same snapshot");
        // a later snapshot without routes clears the seam's route set
        shared.apply_update(
            registry.as_ref(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(NetworkMap { routes: vec![], ..shell_test_map() }),
                certificate_challenge: None,
            },
        );
        assert!(registry.managed_routes().is_empty(), "route set is full-snapshot");
    }

    // decision B: startup route selection ------------------------------------

    /// Recording host seam: captures the effective route list of every map
    /// `apply_update` hands to the shell side.
    #[derive(Default)]
    struct RecordingHost {
        routes: Mutex<Vec<String>>,
    }

    impl RecordingHost {
        fn routes(&self) -> Vec<String> {
            self.routes.lock_poison().clone()
        }
    }

    impl ConfigApplier for RecordingHost {
        fn apply(&self, map: &NetworkMap) {
            *self.routes.lock_poison() =
                map.routes.iter().map(|r| route_network_string(&r.network)).collect();
        }
        fn clear(&self) {
            self.routes.lock_poison().clear();
        }
    }

    /// The `docs/route-audit.md` HA shape: ONE logical network
    /// (`HostInternal`, 192.168.50.0/24) carried by TWO candidates (metric
    /// 200/100 on two peers) plus an unrelated subnet (`corp`, 172.16.0.0/12).
    fn route_selection_test_map(serial: u64) -> NetworkMap {
        use crate::network_map::ManagedRoute;
        let mut map = shell_test_map();
        map.serial = serial;
        map.routes = vec![
            ManagedRoute {
                id: "ha-200".into(),
                network: config::Route { addr: [192, 168, 50, 0], prefix_len: 24 },
                domains: vec![],
                net_id: "HostInternal".into(),
                network_type: 1,
                peer: "peer-a".into(),
                metric: 200,
                masquerade: true,
                keep_route: true,
                skip_auto_apply: false,
            },
            ManagedRoute {
                id: "ha-100".into(),
                network: config::Route { addr: [192, 168, 50, 0], prefix_len: 24 },
                domains: vec![],
                net_id: "HostInternal".into(),
                network_type: 1,
                peer: "peer-b".into(),
                metric: 100,
                masquerade: true,
                keep_route: true,
                skip_auto_apply: false,
            },
            ManagedRoute {
                id: "corp".into(),
                network: config::Route { addr: [172, 16, 0, 0], prefix_len: 12 },
                domains: vec![],
                net_id: "corp".into(),
                network_type: 1,
                peer: "peer-a".into(),
                metric: 10,
                masquerade: false,
                keep_route: true,
                skip_auto_apply: false,
            },
        ];
        map
    }

    /// The minimum multi-exit account shape: one `0.0.0.0/0` row per exit NetID,
    /// each carrying management's `skip_auto_apply` flag (upstream
    /// `route.Route.SkipAutoApply`; the audit field is `managed_route_line`).
    /// The single-exit shape is already covered by `shell_test_map`; TWO exits are
    /// what exercises the exit reconcile / filter pair.
    fn exit_selection_test_map(serial: u64, exits: &[(&str, bool)]) -> NetworkMap {
        use crate::network_map::ManagedRoute;
        let mut map = shell_test_map();
        map.serial = serial;
        map.routes = exits
            .iter()
            .enumerate()
            .map(|(index, (net_id, skip_auto_apply))| ManagedRoute {
                id: format!("exit-{index}"),
                network: config::Route { addr: [0, 0, 0, 0], prefix_len: 0 },
                domains: vec![],
                net_id: (*net_id).to_string(),
                network_type: 1,
                peer: format!("peer-exit-{index}"),
                metric: 100,
                masquerade: true,
                keep_route: true,
                skip_auto_apply: *skip_auto_apply,
            })
            .collect();
        map
    }

    /// NetIDs behind the last `apply_managed_routes` payload (map order).
    fn wg_route_net_ids(wg: &WgPeerRegistry) -> Vec<String> {
        wg.managed_routes().iter().map(|r| r.net_id.clone()).collect()
    }

    fn selector_from(json: &str) -> RouteSelector {
        RouteSelector::from_json(json).expect("test selector state")
    }

    /// One map through the REAL `apply_update` path.
    fn apply_selected_map(
        shared: &ConnectorShared,
        wg: &dyn WgPeerApplier,
        host: &dyn ConfigApplier,
        map: NetworkMap,
    ) {
        shared.apply_update(
            wg,
            host,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(map),
                certificate_challenge: None,
            },
        );
    }

    /// A start config WITHOUT `route_selection` is the default selector and the
    /// connector applies every advertised route — the pre-existing behavior,
    /// byte for byte (and the exact `connector_routes_json` document).
    #[test]
    fn absent_route_selection_keeps_the_preexisting_behavior_and_is_the_start_default() {
        let cfg = ConnectorConfig::from_json(&test_config_json()).expect("minimal config");
        assert_eq!(cfg.route_selection, RouteSelector::new());
        assert_eq!(
            cfg.route_selection.to_json(),
            "{\"selected_routes\":[],\"deselected_routes\":[],\"deselect_all\":false}"
        );

        let shared = ConnectorShared::new_selected(false, None, cfg.route_selection.clone());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));

        assert_eq!(registry.managed_routes().len(), 3, "all three rows (2 HA + corp) reach the WG seam");
        assert_eq!(
            host.routes(),
            vec!["192.168.50.0/24", "192.168.50.0/24", "172.16.0.0/12"],
            "the shell receives the same effective list"
        );
        let shell = shared.network_config_json();
        assert!(shell.contains("192.168.50.0/24") && shell.contains("172.16.0.0/12"), "{shell}");
        assert_eq!(
            shared.routes_json(),
            "{\"available\":true,\"serial\":7,\"selection\":{\"selected_routes\":[],\"deselected_routes\":[],\"deselect_all\":false},\"networks\":[{\"net_id\":\"HostInternal\",\"networks\":[\"192.168.50.0/24\"],\"candidate_count\":2,\"enabled\":true,\"is_exit\":false,\"auto_apply\":true},{\"net_id\":\"corp\",\"networks\":[\"172.16.0.0/12\"],\"candidate_count\":1,\"enabled\":true,\"is_exit\":false,\"auto_apply\":true}]}"
        );
    }

    /// The startup preference is applied BEFORE the first map reaches any
    /// consumer: no disabled route in the WG seam / shell snapshot /
    /// `net_routes_all` / host apply, while the catalog keeps BOTH HA rows.
    #[test]
    fn startup_route_selection_filters_every_consumer_but_keeps_the_unfiltered_catalog() {
        let shared = ConnectorShared::new_selected(
            false,
            None,
            selector_from(
                "{\"selected_routes\":[],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false}",
            ),
        );
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));

        // WG managed routes (N6): the whole HA group is gone, corp stays.
        let wg_routes = registry.managed_routes();
        assert_eq!(wg_routes.len(), 1, "no disabled route may reach the WG seam");
        assert_eq!(wg_routes[0].net_id, "corp");

        // Shell snapshot + host apply: the SAME effective list.
        let shell = shared.network_config_json();
        assert!(
            !shell.contains("192.168.50.0/24"),
            "disabled network leaked into the shell snapshot: {shell}"
        );
        assert!(shell.contains("172.16.0.0/12"), "{shell}");
        assert_eq!(host.routes(), vec!["172.16.0.0/12"]);

        // net_routes_all (the ungated record `refresh_net_gate` re-exports
        // from) is already filtered, so a later gate refresh cannot resurrect
        // the disabled network; the status count is the EFFECTIVE count.
        {
            let g = shared.lock();
            let nets: Vec<String> = g.net_routes_all.iter().map(|r| r.network.clone()).collect();
            assert_eq!(nets, vec!["172.16.0.0/12".to_string()]);
            assert_eq!(g.route_count, 1);
        }

        // Catalog: BOTH HA rows (and their candidate count) stay visible,
        // `enabled:false` for the disabled network only.
        assert_eq!(
            shared.routes_json(),
            "{\"available\":true,\"serial\":7,\"selection\":{\"selected_routes\":[],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false},\"networks\":[{\"net_id\":\"HostInternal\",\"networks\":[\"192.168.50.0/24\"],\"candidate_count\":2,\"enabled\":false,\"is_exit\":false,\"auto_apply\":true},{\"net_id\":\"corp\",\"networks\":[\"172.16.0.0/12\"],\"candidate_count\":1,\"enabled\":true,\"is_exit\":false,\"auto_apply\":true}]}"
        );
    }

    /// Preferences about NetIDs that do not exist are inert, and a network that
    /// management introduces later is default-ON (the state carries only
    /// explicit deselections).
    #[test]
    fn unknown_persisted_net_id_is_harmless_and_a_new_management_network_defaults_on() {
        let shared = ConnectorShared::new_selected(
            false,
            None,
            selector_from(
                "{\"selected_routes\":[\"ghost-net\"],\"deselected_routes\":[\"gone-net\"],\"deselect_all\":false}",
            ),
        );
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        assert_eq!(registry.managed_routes().len(), 3, "unknown NetIDs change nothing");
        assert!(shared.routes_json().contains("\"enabled\":true"), "{}", shared.routes_json());

        // A later map adds a network nobody mentioned: default-on.
        use crate::network_map::ManagedRoute;
        let mut next = route_selection_test_map(8);
        next.routes.push(ManagedRoute {
            id: "new".into(),
            network: config::Route { addr: [10, 20, 0, 0], prefix_len: 16 },
            domains: vec![],
            net_id: "new-net".into(),
            network_type: 1,
            peer: "peer-a".into(),
            metric: 5,
            masquerade: false,
            keep_route: true,
            skip_auto_apply: false,
        });
        apply_selected_map(&shared, registry.as_ref(), &host, next);
        let ids: Vec<String> = registry.managed_routes().iter().map(|r| r.net_id.clone()).collect();
        assert_eq!(ids, vec!["HostInternal", "HostInternal", "corp", "new-net"]);
        assert!(
            shared
                .routes_json()
                .contains("{\"net_id\":\"new-net\",\"networks\":[\"10.20.0.0/16\"],\"candidate_count\":1,\"enabled\":true,\"is_exit\":false,\"auto_apply\":true}"),
            "{}",
            shared.routes_json()
        );
    }

    /// `deselect_all` empties the effective route list in EVERY consumer but
    /// leaves the peer base allowed-ips (the overlay lanes) untouched.
    #[test]
    fn deselect_all_empties_the_effective_routes_but_keeps_peer_base_allowed_ips() {
        let shared = ConnectorShared::new_selected(false, None, selector_from("{\"deselect_all\":true}"));
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));

        assert!(registry.managed_routes().is_empty(), "deselect_all leaves no managed route");
        assert!(host.routes().is_empty());
        let shell = shared.network_config_json();
        assert!(!shell.contains("192.168.50.0/24") && !shell.contains("172.16.0.0/12"), "{shell}");

        // Peer base allowed-ips are NOT part of the selection: the WG seam and
        // the shell snapshot keep the overlay /32 (+ its accompanying prefix)
        // exactly as management advertised them.
        let peers = registry.snapshot();
        assert_eq!(peers.len(), 3, "peers ride the same snapshot");
        assert_eq!(
            peers[0].allowed_ips,
            vec![
                config::Route { addr: [10, 30, 30, 1], prefix_len: 32 },
                config::Route { addr: [192, 168, 7, 0], prefix_len: 24 },
            ]
        );
        assert_eq!(peers[1].allowed_ips, vec![]);
        assert_eq!(
            peers[2].allowed_ips,
            vec![config::Route { addr: [10, 9, 9, 9], prefix_len: 32 }]
        );
        assert!(
            shell.contains("\"vpn_addresses\":[\"10.30.30.1/32\",\"192.168.7.0/24\"]"),
            "the peer overlay addresses must survive an all-off selection: {shell}"
        );

        // The catalog is still available (it is about the CATALOG, not the
        // selection): every row visible, every row disabled.
        let doc = shared.routes_json();
        assert!(
            doc.starts_with(
                "{\"available\":true,\"serial\":7,\"selection\":{\"selected_routes\":[],\"deselected_routes\":[],\"deselect_all\":true}"
            ),
            "{doc}"
        );
        assert!(doc.contains("\"enabled\":false"), "{doc}");
        assert!(!doc.contains("\"enabled\":true"), "{doc}");
    }

    /// The effective filter is the PURE MODULE's semantics — no invented
    /// `is_selected`: `selected_routes` is not a whitelist, and a conflicting
    /// (hand-written) state resolves deselected-wins.
    #[test]
    fn selected_routes_is_not_a_whitelist_and_conflicts_resolve_deselected() {
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();

        let picked = ConnectorShared::new_selected(
            false,
            None,
            selector_from(
                "{\"selected_routes\":[\"corp\"],\"deselected_routes\":[],\"deselect_all\":false}",
            ),
        );
        apply_selected_map(&picked, registry.as_ref(), &host, route_selection_test_map(7));
        assert_eq!(
            registry.managed_routes().len(),
            3,
            "an explicit selection never excludes the networks it does not mention"
        );

        let conflicting = ConnectorShared::new_selected(
            false,
            None,
            selector_from(
                "{\"selected_routes\":[\"HostInternal\"],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false}",
            ),
        );
        apply_selected_map(&conflicting, registry.as_ref(), &host, route_selection_test_map(7));
        let ids: Vec<String> = registry.managed_routes().iter().map(|r| r.net_id.clone()).collect();
        assert_eq!(ids, vec!["corp"], "deselected wins");
        assert_eq!(
            conflicting.routes_json(),
            "{\"available\":true,\"serial\":7,\"selection\":{\"selected_routes\":[\"HostInternal\"],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false},\"networks\":[{\"net_id\":\"HostInternal\",\"networks\":[\"192.168.50.0/24\"],\"candidate_count\":2,\"enabled\":false,\"is_exit\":false,\"auto_apply\":true},{\"net_id\":\"corp\",\"networks\":[\"172.16.0.0/12\"],\"candidate_count\":1,\"enabled\":true,\"is_exit\":false,\"auto_apply\":true}]}"
        );
    }

    // -----------------------------------------------------------------------
    // exit-routing wiring (upstream v0.84.0 exit semantics; spec
    // artifacts/upstream-eval-2026-11-30/spec-exit-wiring.md §7 step 1)
    //
    // ONE effective entry: `effective_routes` = `reconcile_exit_nodes` then
    // `filter_selected_exit_nodes`. The single active exit comes from reconcile
    // WRITING the selection state, exactly like upstream
    // `updateRouteSelectorFromManagement`
    // (client/internal/routemanager/manager.go:724-846) before
    // `FilterSelectedExitNodes`
    // (client/internal/routeselector/routeselector.go:229-256). Filtering alone
    // would keep every non-deselected auto-applicable exit.
    // -----------------------------------------------------------------------

    /// ① management's `skip_auto_apply` is consumed on the MAP path: without a
    /// user preference exactly the auto-applicable exit is activated; the
    /// management-disabled exit stays advertised in the catalog but is installed
    /// nowhere (upstream `applyExitNodeFilter` / `collectSelected` parity).
    #[test]
    fn exit_auto_reconcile_activates_only_the_auto_applicable_exit() {
        let _quiet = ring_quiet();
        // force_default_route: the N3-7 gate is readiness-driven and would HOLD
        // the default route on this seam (no WG handshake can exist here); these
        // tests are about the SELECTION, so export it unconditionally.
        let shared = ConnectorShared::new_selected(true, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(
            &shared,
            registry.as_ref(),
            &host,
            exit_selection_test_map(9, &[("exit-auto", false), ("exit-manual", true)]),
        );

        assert_eq!(wg_route_net_ids(&registry), vec!["exit-auto".to_string()]);
        assert_eq!(
            wg_route_networks(&registry),
            vec!["0.0.0.0/0".to_string()],
            "at most one default route reaches the WG seam"
        );
        assert_eq!(host.routes(), vec!["0.0.0.0/0".to_string()]);
        assert_eq!(shell_route_networks(&shared), vec!["0.0.0.0/0".to_string()]);
        assert_eq!(shared.lock().route_count, 1);

        // Reconcile REWROTE the state. `routes_document.selection` (the document
        // the shell persists) reports the reconciled verdict while the advertised
        // catalog keeps BOTH rows — the effective/raw split is intact.
        assert_eq!(
            shared.routes_json(),
            "{\"available\":true,\"serial\":9,\"selection\":{\"selected_routes\":[\"exit-auto\"],\"deselected_routes\":[\"exit-manual\"],\"deselect_all\":false},\"networks\":[{\"net_id\":\"exit-auto\",\"networks\":[\"0.0.0.0/0\"],\"candidate_count\":1,\"enabled\":true,\"is_exit\":true,\"auto_apply\":true},{\"net_id\":\"exit-manual\",\"networks\":[\"0.0.0.0/0\"],\"candidate_count\":1,\"enabled\":false,\"is_exit\":true,\"auto_apply\":false}]}"
        );
    }

    /// ② every exit carries `skip_auto_apply=true`: management requests no
    /// automatic activation, so NO exit is selected (upstream
    /// `TestUpdateRouteSelectorFromManagement_NoAutoApplySelectsNone`).
    #[test]
    fn exit_auto_reconcile_activates_none_when_every_exit_is_skip_auto_apply() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(true, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(
            &shared,
            registry.as_ref(),
            &host,
            exit_selection_test_map(9, &[("exit-a", true), ("exit-b", true)]),
        );

        assert!(registry.managed_routes().is_empty(), "no exit may be auto-activated");
        assert!(host.routes().is_empty());
        assert!(shell_route_networks(&shared).is_empty());
        assert_eq!(shared.lock().route_count, 0);
        assert_eq!(
            shared.routes_json(),
            "{\"available\":true,\"serial\":9,\"selection\":{\"selected_routes\":[],\"deselected_routes\":[\"exit-a\",\"exit-b\"],\"deselect_all\":false},\"networks\":[{\"net_id\":\"exit-a\",\"networks\":[\"0.0.0.0/0\"],\"candidate_count\":1,\"enabled\":false,\"is_exit\":true,\"auto_apply\":false},{\"net_id\":\"exit-b\",\"networks\":[\"0.0.0.0/0\"],\"candidate_count\":1,\"enabled\":false,\"is_exit\":true,\"auto_apply\":false}]}"
        );
    }

    /// The catalog row carries management's `skip_auto_apply` as the additive
    /// `auto_apply` field the shell needs to mirror `select_all_reconciled`
    /// without a second opinion: an exit group is auto-applicable when ANY
    /// candidate row is (`reconcile_exit_nodes`' exact predicate, not the first
    /// row), and a group whose rows are all flagged reports `auto_apply:false`.
    #[test]
    fn routes_document_exposes_auto_apply_per_logical_network() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(true, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        let mut map = exit_selection_test_map(9, &[("exit-auto", false), ("exit-manual", true)]);
        use crate::network_map::ManagedRoute;
        // A third exit group with MIXED candidates: the group must report
        // `auto_apply:true` because the second row is auto-applicable.
        for (id, skip_auto_apply) in [("exit-mixed-ha", true), ("exit-mixed-ha-2", false)] {
            map.routes.push(ManagedRoute {
                id: id.into(),
                network: config::Route { addr: [0, 0, 0, 0], prefix_len: 0 },
                domains: vec![],
                net_id: "exit-mixed".into(),
                network_type: 1,
                peer: id.into(),
                metric: 100,
                masquerade: true,
                keep_route: true,
                skip_auto_apply,
            });
        }
        apply_selected_map(&shared, registry.as_ref(), &host, map);

        let catalog = shared.routes_json();
        assert!(
            catalog.contains(
                "{\"net_id\":\"exit-auto\",\"networks\":[\"0.0.0.0/0\"],\
                 \"candidate_count\":1,\"enabled\":true,\"is_exit\":true,\"auto_apply\":true}"
            ),
            "{catalog}"
        );
        assert!(
            catalog.contains(
                "{\"net_id\":\"exit-manual\",\"networks\":[\"0.0.0.0/0\"],\
                 \"candidate_count\":1,\"enabled\":false,\"is_exit\":true,\"auto_apply\":false}"
            ),
            "{catalog}"
        );
        assert!(
            catalog.contains(
                "{\"net_id\":\"exit-mixed\",\"networks\":[\"0.0.0.0/0\"],\
                 \"candidate_count\":2,\"enabled\":false,\"is_exit\":true,\"auto_apply\":true}"
            ),
            "{catalog}"
        );
    }

    /// ③ an explicit user pick overrides `skip_auto_apply` (upstream
    /// `applyExitNodeFilter`: "has user selection ⇒ ignore SkipAutoApply"), on
    /// the LIVE setter — the second `effective_routes` call site, which filters
    /// the UNFILTERED advertised catalog.
    #[test]
    fn explicit_user_pick_activates_the_skip_auto_apply_exit_on_the_live_path() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(true, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(
            &shared,
            registry.as_ref(),
            &host,
            exit_selection_test_map(9, &[("exit-auto", false), ("exit-manual", true)]),
        );
        assert_eq!(wg_route_net_ids(&registry), vec!["exit-auto".to_string()]);

        let out = shared.route_selection_set_at(
            selector_from("{\"selected_routes\":[\"exit-manual\"]}"),
            registry.as_ref(),
        );
        assert!(out.available && out.changed);
        assert_eq!(out.desired_routes, vec!["0.0.0.0/0".to_string()]);
        assert_eq!(
            wg_route_net_ids(&registry),
            vec!["exit-manual".to_string()],
            "the explicit pick wins over skip_auto_apply and turns the sibling off"
        );
        assert_eq!(shell_route_networks(&shared), vec!["0.0.0.0/0".to_string()]);
        assert_eq!(
            shared.lock().route_selection.to_json(),
            "{\"selected_routes\":[\"exit-manual\"],\"deselected_routes\":[\"exit-auto\"],\"deselect_all\":false}"
        );
    }

    /// ④ exit A→B is PREFIX-SET-neutral: the platform keeps exactly one
    /// `0.0.0.0/0`, so neither the setter nor the automatic gate may ask for a
    /// VPN recreate — only the WG overlay is re-applied. [`recreate_needed_for`]
    /// compares deduplicated, sorted prefix sets, so a switch that only moves
    /// which peer owns the same default prefix stays silent.
    #[test]
    fn switching_the_active_exit_keeps_the_prefix_set_and_needs_no_recreate() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(true, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(
            &shared,
            registry.as_ref(),
            &host,
            exit_selection_test_map(9, &[("exit-a", false), ("exit-b", false)]),
        );
        assert_eq!(wg_route_net_ids(&registry), vec!["exit-a".to_string()]);
        let t = crate::sys::mono_ms();
        shared.ack_applied_route_set(vec!["0.0.0.0/0".to_string()], false, t);

        let out = shared.route_selection_set_at(
            selector_from("{\"selected_routes\":[\"exit-b\"]}"),
            registry.as_ref(),
        );
        assert_eq!(wg_route_net_ids(&registry), vec!["exit-b".to_string()]);
        assert_eq!(out.desired_routes, vec!["0.0.0.0/0".to_string()]);
        assert!(
            !out.recreate_needed,
            "A→B only moves which peer owns the SAME default prefix"
        );
        shared.refresh_net_gate_at(registry.as_ref(), t + 1);
        assert!(!shared.lock().recreate.required, "the automatic gate agrees: no recreate");
    }

    /// ⑤ turning every exit off one by one (no `deselect_all`) stays off: the
    /// first user deselect does not block management's auto-apply pick of the
    /// sibling (upstream parity), but once EVERY exit carries an explicit user
    /// verdict `pickPreferredExitNode` returns "" and a later map cannot
    /// resurrect one.
    #[test]
    fn turning_every_exit_off_keeps_them_off_across_maps() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(true, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(
            &shared,
            registry.as_ref(),
            &host,
            exit_selection_test_map(9, &[("exit-a", false), ("exit-b", false)]),
        );
        assert_eq!(wg_route_net_ids(&registry), vec!["exit-a".to_string()]);

        // exit-a off: management still marks exit-b for auto-apply, so the
        // reconcile moves the single active exit to it.
        let out = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"exit-a\"]}"),
            registry.as_ref(),
        );
        assert_eq!(wg_route_net_ids(&registry), vec!["exit-b".to_string()]);
        assert_eq!(out.desired_routes, vec!["0.0.0.0/0".to_string()]);
        assert_eq!(
            shared.lock().route_selection.to_json(),
            "{\"selected_routes\":[\"exit-b\"],\"deselected_routes\":[\"exit-a\"],\"deselect_all\":false}",
            "reconcile recorded the management pick as the explicit state"
        );

        // exit-b off too: every exit now carries a user verdict, so nothing is
        // left for management to auto-apply.
        let out = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"exit-a\",\"exit-b\"]}"),
            registry.as_ref(),
        );
        assert!(out.desired_routes.is_empty());
        assert!(wg_route_networks(&registry).is_empty());
        assert_eq!(shared.lock().route_count, 0);

        // A LATER map (new serial) with both exits auto-applicable must keep them
        // off: an explicit deselection outranks management's flag in this state.
        apply_selected_map(
            &shared,
            registry.as_ref(),
            &host,
            exit_selection_test_map(10, &[("exit-a", false), ("exit-b", false)]),
        );
        assert!(wg_route_networks(&registry).is_empty(), "all-off stays off");
        assert_eq!(shared.lock().route_count, 0);
        assert_eq!(
            shared.lock().route_selection.to_json(),
            "{\"selected_routes\":[],\"deselected_routes\":[\"exit-a\",\"exit-b\"],\"deselect_all\":false}"
        );
    }

    // -----------------------------------------------------------------------
    // T0 e15ac: the LIVE route-selection update (toggle without a restart) and
    // the kind-aware recreate ACK
    // -----------------------------------------------------------------------

    /// The networks of the last shell snapshot's exported route list — exactly
    /// what the platform VpnConfig should hold after a live update.
    fn shell_route_networks(shared: &ConnectorShared) -> Vec<String> {
        shared
            .lock()
            .net_config
            .as_ref()
            .expect("an applied map owns a shell snapshot")
            .routes
            .iter()
            .map(|r| r.network.clone())
            .collect()
    }

    /// The networks currently held by the WG seam, in apply order.
    fn wg_route_networks(wg: &WgPeerRegistry) -> Vec<String> {
        wg.managed_routes().iter().map(|r| route_network_string(&r.network)).collect()
    }

    /// The exact refusal document of a malformed selector (the public entry
    /// validates BEFORE it looks up the connector, so this answer is
    /// deterministic even in a test process where another test owns the slot).
    const SELECTION_INVALID: &str = "{\"ok\":false,\"error\":\"selection-invalid\",\
                                     \"available\":false,\"changed\":false,\
                                     \"desired_routes\":[],\"recreate_needed\":false}";

    /// Host tests that drive the map pipeline emit `hilog` lines, and `hilog`
    /// TEES every line into whatever N2 ring is armed PROCESS-WIDE — while the N2
    /// ring's own lib tests assert on the exact seq numbers and rotations of THEIR
    /// appends. So every test in this group holds the same lock those tests hold
    /// for its whole run (the ring state is global, exactly as its doc says).
    /// Without it a route-test record can land inside an armed ring window and
    /// break the ring test's assertions — a pre-existing isolation limit of the
    /// ring tests, unrelated to the route pipeline.
    fn ring_quiet() -> std::sync::MutexGuard<'static, ()> {
        crate::n2_ring::test_guard()
    }

    /// A live toggle needs NO restart: the running connector re-filters the map
    /// it already advertised, and the WG seam and the shell snapshot end up with
    /// the SAME effective list — the property the shell depends on.
    #[test]
    fn runtime_route_selection_setter_filters_wg_and_shell_together_and_restores() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        let all_on = vec![
            "192.168.50.0/24".to_string(),
            "192.168.50.0/24".to_string(),
            "172.16.0.0/12".to_string(),
        ];
        assert_eq!(wg_route_networks(&registry), all_on);

        // OFF (one NetID): every HA candidate of that network goes together.
        let out = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"HostInternal\"]}"),
            registry.as_ref(),
        );
        assert!(out.available, "a map was applied, so the catalog exists");
        assert!(out.changed);
        assert!(!out.wg_apply_failed);
        assert!(out.recreate_needed, "no applied set was ever ACKed");
        assert_eq!(out.desired_routes, vec!["172.16.0.0/12".to_string()]);
        assert_eq!(
            route_selection_result_json(true, None, &out),
            "{\"ok\":true,\"available\":true,\"changed\":true,\
             \"desired_routes\":[\"172.16.0.0/12\"],\"recreate_needed\":true}",
            "the exact document the shell reads"
        );
        assert_eq!(wg_route_networks(&registry), out.desired_routes, "WG holds the effective set");
        assert_eq!(
            shell_route_networks(&shared),
            out.desired_routes,
            "and the shell snapshot holds the SAME list"
        );
        assert_eq!(shared.lock().route_count, 1);
        assert_eq!(
            host.routes(),
            all_on,
            "the setter rebuilds the shell SNAPSHOT (read via connector_network_config); \
             the host seam is not re-driven — same as the existing gate refresh"
        );

        // The catalog keeps the UNFILTERED advertised rows, now disabled.
        assert_eq!(shared.lock().advertised_routes.as_ref().expect("catalog").routes.len(), 3);
        let catalog = shared.routes_json();
        assert!(catalog.contains("\"serial\":7"), "{catalog}");
        assert!(
            catalog.contains(
                "{\"net_id\":\"HostInternal\",\"networks\":[\"192.168.50.0/24\"],\
                 \"candidate_count\":2,\"enabled\":false,\"is_exit\":false,\"auto_apply\":true}"
            ),
            "{catalog}"
        );
        assert!(
            catalog.contains(
                "{\"net_id\":\"corp\",\"networks\":[\"172.16.0.0/12\"],\
                 \"candidate_count\":1,\"enabled\":true,\"is_exit\":false,\"auto_apply\":true}"
            ),
            "{catalog}"
        );

        // An identical re-send is applied idempotently and reports changed:false.
        let again = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"HostInternal\"]}"),
            registry.as_ref(),
        );
        assert!(!again.changed);
        assert_eq!(again.desired_routes, vec!["172.16.0.0/12".to_string()]);
        assert_eq!(wg_route_networks(&registry), vec!["172.16.0.0/12".to_string()]);

        // ON again: everything is back, in map order, in both seams.
        let out = shared.route_selection_set_at(RouteSelector::new(), registry.as_ref());
        assert!(out.changed);
        assert_eq!(out.desired_routes, all_on);
        assert_eq!(wg_route_networks(&registry), all_on);
        assert_eq!(shell_route_networks(&shared), all_on);
        assert_eq!(shared.lock().route_count, 3);
    }

    /// The selection governs managed routes ONLY: peer base `allowed_ips` and a
    /// landed (ICE-selected) session survive a live toggle untouched.
    #[test]
    fn runtime_route_selection_setter_leaves_peer_base_ips_and_landed_sessions_untouched() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        // the session material a toggle must not disturb: the ICE-selected pair
        // of a registered peer
        registry
            .apply_endpoint("UEVFUjA=", [10, 30, 30, 9], 51820)
            .expect("the peer is registered");
        let peers_before = registry.snapshot();
        let endpoints_before = registry.endpoints();

        let out = shared.route_selection_set_at(
            selector_from("{\"deselect_all\":true}"),
            registry.as_ref(),
        );
        assert!(out.available && out.changed);
        assert!(out.desired_routes.is_empty(), "all off: nothing is exported");
        assert!(out.recreate_needed, "an empty desired set differs from the unknown applied one");
        assert!(registry.managed_routes().is_empty());
        assert!(shell_route_networks(&shared).is_empty());
        assert_eq!(registry.snapshot(), peers_before, "peer base allowed_ips are NOT the selection");
        assert_eq!(registry.endpoints(), endpoints_before, "a landed session survives a toggle");
        assert_eq!(shared.lock().peer_count, 3);
        assert!(
            shared
                .network_config_json()
                .contains("\"vpn_addresses\":[\"10.30.30.1/32\",\"192.168.7.0/24\"]"),
            "{}",
            shared.network_config_json()
        );
    }

    /// Before the first map there is nothing to filter: the selection is STORED
    /// for the next map, and the outcome claims neither availability nor an
    /// applied route set.
    #[test]
    fn runtime_route_selection_setter_without_a_map_stores_the_selection_and_claims_nothing() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let out = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"HostInternal\"]}"),
            registry.as_ref(),
        );
        assert!(out.changed);
        assert!(!out.available, "no map was applied: nothing to filter, nothing to claim");
        assert!(out.desired_routes.is_empty());
        assert!(!out.recreate_needed, "no map: no applied claim, nothing to reconcile");
        assert_eq!(
            route_selection_result_json(true, None, &out),
            "{\"ok\":true,\"available\":false,\"changed\":true,\
             \"desired_routes\":[],\"recreate_needed\":false}",
            "the exact document for a stored-but-not-applied selection"
        );
        assert!(registry.managed_routes().is_empty(), "no map -> the WG seam is never called");
        {
            let g = shared.lock();
            assert!(g.applied_route_set.is_none());
            assert!(g.net_config.is_none());
            assert_eq!(g.route_count, 0);
            assert_eq!(
                g.route_selection.to_json(),
                "{\"selected_routes\":[],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false}"
            );
        }
        assert_eq!(
            shared.routes_json(),
            "{\"available\":false,\"serial\":0,\"selection\":\
             {\"selected_routes\":[],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false},\
             \"networks\":[]}"
        );

        // The stored selection is the one the NEXT map is filtered with.
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        assert_eq!(wg_route_networks(&registry), vec!["172.16.0.0/12".to_string()]);
        assert_eq!(shell_route_networks(&shared), vec!["172.16.0.0/12".to_string()]);
    }

    /// A WG apply refusal is reported honestly (`ok:false`,
    /// `wg-apply-failed`) with the REAL post-update facts: the selection and the
    /// shell snapshot DID move, the data plane did not, so the shell still sees
    /// the desired set it has to install — fail closed, nothing is claimed as
    /// installed.
    #[test]
    fn runtime_route_selection_setter_reports_a_wg_apply_failure_and_fails_closed() {
        let _quiet = ring_quiet();
        struct FailingWg(WgPeerRegistry);
        impl WgPeerApplier for FailingWg {
            fn apply_peers(&self, peers: &[WgPeerEntry]) -> Result<(), String> {
                self.0.apply_peers(peers)
            }
            fn clear(&self) {
                self.0.clear();
            }
            fn apply_managed_routes(
                &self,
                _routes: &[crate::network_map::ManagedRoute],
            ) -> Result<(), String> {
                Err("wg-managed-routes-unsupported".to_string())
            }
        }
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let wg = Arc::new(FailingWg(WgPeerRegistry::default()));
        let host = RecordingHost::default();
        apply_selected_map(&shared, wg.as_ref(), &host, route_selection_test_map(7));
        assert!(shared.lock().wg_apply_failed, "the map apply already latched the refusal");

        let out = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"HostInternal\"]}"),
            wg.as_ref(),
        );
        assert!(out.available && out.changed && out.wg_apply_failed);
        assert_eq!(
            route_selection_result_json(false, Some("wg-apply-failed"), &out),
            "{\"ok\":false,\"error\":\"wg-apply-failed\",\"available\":true,\"changed\":true,\
             \"desired_routes\":[\"172.16.0.0/12\"],\"recreate_needed\":true}"
        );
        assert_eq!(shell_route_networks(&shared), vec!["172.16.0.0/12".to_string()]);
        assert!(wg.0.managed_routes().is_empty(), "the seam refused: it holds no route");
        let g = shared.lock();
        assert!(g.wg_apply_failed, "the flag stays latched until a seam accepts");
        assert!(g.wg_apply_errors >= 2, "the refused map apply plus this one");
    }

    /// A malformed selector document mutates NOTHING: the public entry answers
    /// the no-claim refusal document, and the SAME strict parser the start config
    /// and the persisted state use is what refuses it (the mutation layer is only
    /// reachable through a parsed selector).
    #[test]
    fn runtime_route_selection_setter_refuses_malformed_documents_without_mutating() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        let catalog_before = shared.routes_json();
        let wg_before = wg_route_networks(&registry);

        for bad in [
            "{",
            "[]",
            "\"all\"",
            "{\"deselected_routes\":\"HostInternal\"}",
            "{\"deselected_routes\":[1]}",
            "{\"deselect_all\":1}",
            "{\"selected_routes\":{}}",
            "{\"deselect_all\":true,\"deselect_all\":false}",
        ] {
            assert_eq!(connector_route_selection_set_json(bad), SELECTION_INVALID, "{bad}");
            assert!(RouteSelector::from_json(bad).is_err(), "{bad} must not parse");
        }

        // Nothing moved, and a valid document still applies cleanly afterwards
        // (no half-updated state left behind by the refusals).
        assert_eq!(shared.routes_json(), catalog_before);
        assert_eq!(wg_route_networks(&registry), wg_before);
        assert_eq!(shared.lock().route_count, 3);
        let out = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"corp\"]}"),
            registry.as_ref(),
        );
        assert!(out.available && out.changed);
        assert_eq!(
            wg_route_networks(&registry),
            vec!["192.168.50.0/24".to_string(), "192.168.50.0/24".to_string()]
        );
        assert_eq!(shell_route_networks(&shared), out.desired_routes);
    }

    /// The stored selection is a state, not a one-shot patch: the CURRENT map was
    /// filtered with it (live), and every FUTURE map — a new HA candidate of a
    /// disabled NetID, or a network nobody mentioned yet — goes through the very
    /// same helper.
    #[test]
    fn runtime_route_selection_filters_the_current_and_every_future_map_identically() {
        let _quiet = ring_quiet();
        use crate::network_map::ManagedRoute;
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"HostInternal\"]}"),
            registry.as_ref(),
        );
        assert_eq!(wg_route_networks(&registry), vec!["172.16.0.0/12".to_string()]);

        // The NEXT map: one more HA candidate for the disabled NetID plus a
        // brand-new network (default-ON, nobody mentioned it).
        let mut next = route_selection_test_map(8);
        next.routes.insert(
            1,
            ManagedRoute {
                id: "ha-050".into(),
                network: config::Route { addr: [192, 168, 50, 0], prefix_len: 24 },
                domains: vec![],
                net_id: "HostInternal".into(),
                network_type: 1,
                peer: "peer-c".into(),
                metric: 50,
                masquerade: true,
                keep_route: true,
                skip_auto_apply: false,
            },
        );
        next.routes.push(ManagedRoute {
            id: "new".into(),
            network: config::Route { addr: [10, 20, 0, 0], prefix_len: 16 },
            domains: vec![],
            net_id: "new-net".into(),
            network_type: 1,
            peer: "peer-a".into(),
            metric: 5,
            masquerade: false,
            keep_route: true,
            skip_auto_apply: false,
        });
        apply_selected_map(&shared, registry.as_ref(), &host, next);

        let expected = vec!["172.16.0.0/12".to_string(), "10.20.0.0/16".to_string()];
        assert_eq!(wg_route_networks(&registry), expected);
        assert_eq!(shell_route_networks(&shared), expected);
        assert_eq!(shared.lock().route_count, 2);
        let catalog = shared.routes_json();
        assert!(catalog.contains("\"serial\":8"), "{catalog}");
        assert!(
            catalog.contains(
                "{\"net_id\":\"HostInternal\",\"networks\":[\"192.168.50.0/24\"],\
                 \"candidate_count\":3,\"enabled\":false,\"is_exit\":false,\"auto_apply\":true}"
            ),
            "{catalog}"
        );
        assert!(
            catalog.contains(
                "{\"net_id\":\"new-net\",\"networks\":[\"10.20.0.0/16\"],\
                 \"candidate_count\":1,\"enabled\":true,\"is_exit\":false,\"auto_apply\":true}"
            ),
            "{catalog}"
        );
    }

    /// WG seam wrapper that records every `apply_managed_routes` payload in apply
    /// order (the observation the serialization test needs).
    struct LoggingWg {
        inner: WgPeerRegistry,
        log: Mutex<Vec<Vec<String>>>,
    }

    impl WgPeerApplier for LoggingWg {
        fn apply_peers(&self, peers: &[WgPeerEntry]) -> Result<(), String> {
            self.inner.apply_peers(peers)
        }
        fn clear(&self) {
            self.inner.clear();
        }
        fn apply_managed_routes(
            &self,
            routes: &[crate::network_map::ManagedRoute],
        ) -> Result<(), String> {
            self.log
                .lock_poison()
                .push(routes.iter().map(|r| route_network_string(&r.network)).collect());
            self.inner.apply_managed_routes(routes)
        }
    }

    /// Host seam that PARKs the map pipeline inside `host.apply` (the LAST call
    /// of the route section) until the test releases it — a deterministic
    /// barrier, no sleeping and no timing assumption.
    struct ParkingHost {
        entered: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl ConfigApplier for ParkingHost {
        fn apply(&self, _map: &NetworkMap) {
            let _ = self.entered.send(());
            let _ = self.release.lock_poison().recv();
        }
        fn clear(&self) {}
    }

    /// The map pipeline and the live setter share ONE critical section: while a
    /// map apply sits in `host.apply`, `route_apply` is HELD (so the setter must
    /// wait) and `inner` is NOT (so WG/device calls never happen under it). The
    /// pinned interleaving has the setter's WG application as the LAST one, which
    /// is what the mutex guarantees: the seam ends up holding the toggled set.
    #[test]
    fn runtime_route_selection_setter_and_map_apply_serialize_on_the_route_gate() {
        let _quiet = ring_quiet();
        let shared = Arc::new(ConnectorShared::new_selected(false, None, RouteSelector::new()));
        let wg = Arc::new(LoggingWg { inner: WgPeerRegistry::default(), log: Mutex::new(Vec::new()) });
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let host = Arc::new(ParkingHost { entered: entered_tx, release: Mutex::new(release_rx) });

        let apply_shared = shared.clone();
        let apply_wg = wg.clone();
        let apply_host = host.clone();
        let map = route_selection_test_map(7);
        let map_apply = std::thread::spawn(move || {
            apply_shared.apply_update(
                apply_wg.as_ref(),
                apply_host.as_ref(),
                &SyncUpdate {
                    session_deadline_unix: None,
                    netbird_config: None,
                    network_map: Some(map),
                    certificate_challenge: None,
                },
            );
        });
        // deterministic barrier: the map pipeline is now inside `host.apply`
        entered_rx.recv().expect("the map pipeline reached host.apply");

        assert!(
            shared.route_apply.try_lock().is_err(),
            "the map route section must hold route_apply through host.apply"
        );
        assert!(
            shared.inner.try_lock().is_ok(),
            "lock order route_apply -> inner: `inner` must be FREE while calling out"
        );

        // A live setter issued now must WAIT for that whole section.
        let set_shared = shared.clone();
        let set_wg = wg.clone();
        let setter = std::thread::spawn(move || {
            set_shared.route_selection_set_at(
                selector_from("{\"deselected_routes\":[\"HostInternal\"]}"),
                set_wg.as_ref(),
            )
        });
        release_tx.send(()).expect("release host.apply");
        map_apply.join().expect("the map apply thread");
        let outcome = setter.join().expect("the setter thread");

        assert!(outcome.available && outcome.changed);
        assert_eq!(outcome.desired_routes, vec!["172.16.0.0/12".to_string()]);
        assert_eq!(
            *wg.log.lock_poison(),
            vec![
                vec![
                    "192.168.50.0/24".to_string(),
                    "192.168.50.0/24".to_string(),
                    "172.16.0.0/12".to_string()
                ],
                vec!["172.16.0.0/12".to_string()],
            ],
            "the setter's application must be LAST: the seam holds the toggled set"
        );
        assert_eq!(wg_route_networks(&wg.inner), vec!["172.16.0.0/12".to_string()]);
        assert_eq!(shell_route_networks(&shared), vec!["172.16.0.0/12".to_string()]);
    }

    /// A USER-forced recreate ACK records the captured platform set but spends NO
    /// automatic budget and arms NO cooldown — after four of them the automatic
    /// path can still spend its FULL [`RECREATE_MAX`] budget at the unchanged
    /// [`RECREATE_COOLDOWN_MS`] spacing.
    #[test]
    fn user_kind_ack_records_the_platform_snapshot_without_spending_the_automatic_budget() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        let t = crate::sys::mono_ms();
        let all_on = wg_route_networks(&registry);
        shared.ack_applied_route_set(all_on.clone(), false, t);
        assert_eq!(shared.lock().recreate.count, 0, "the initial create spends nothing");

        // FOUR user-forced cycles: toggle -> the automatic gate sees the
        // divergence IMMEDIATELY (nothing armed a cooldown) -> the shell recreates
        // and ACKs with kind `user`.
        for cycle in 0..4u64 {
            let selection = if cycle % 2 == 0 {
                selector_from("{\"deselected_routes\":[\"HostInternal\"]}")
            } else {
                RouteSelector::new()
            };
            let out = shared.route_selection_set_at(selection, registry.as_ref());
            assert!(out.available && out.changed);
            assert!(out.recreate_needed, "cycle {cycle}: the desired set diverged");
            let now = t + cycle;
            shared.refresh_net_gate_at(registry.as_ref(), now);
            assert!(
                shared.lock().recreate.required,
                "cycle {cycle}: the gate must ask for the recreate"
            );
            let applied = shell_route_networks(&shared);
            assert_eq!(applied, out.desired_routes);
            shared.ack_applied_route_set_kind(applied, RouteAckKind::User, now);
            let rec = shared.lock().recreate.clone();
            assert!(!rec.required, "cycle {cycle}: the ACK cleared the request");
            assert_eq!(rec.count, 0, "cycle {cycle}: a user ACK must not spend the auto budget");
            assert!(!rec.exhausted, "cycle {cycle}");
            assert_eq!(
                shared.lock().last_recreate_ms,
                None,
                "cycle {cycle}: a user ACK must not arm the cooldown"
            );
        }

        // The automatic path is untouched and still exhaustive: three auto
        // recreates (legacy `isRecreate=true`), one cooldown window apart.
        for cycle in 0..RECREATE_MAX {
            let selection = if cycle % 2 == 0 {
                selector_from("{\"deselected_routes\":[\"HostInternal\"]}")
            } else {
                RouteSelector::new()
            };
            shared.route_selection_set_at(selection, registry.as_ref());
            let now = t + 1_000 + (cycle + 1) * (RECREATE_COOLDOWN_MS + 1);
            shared.refresh_net_gate_at(registry.as_ref(), now);
            assert!(
                shared.lock().recreate.required,
                "auto recreate {cycle} must still be raised"
            );
            shared.ack_applied_route_set(shell_route_networks(&shared), true, now);
            assert_eq!(shared.lock().recreate.count, cycle + 1);
        }
        let rec = shared.lock().recreate.clone();
        assert_eq!(rec.count, RECREATE_MAX, "no automatic unit was consumed by the user ACKs");
        assert!(rec.exhausted, "the automatic budget still latches at RECREATE_MAX");
    }

    /// An EXPLICITLY empty applied set is legal (T0 e15ac) and it is what makes a
    /// later, default-ENABLED network raise the recreate signal — without it the
    /// comparison stays silent because `applied` is unknown.
    #[test]
    fn an_explicitly_empty_applied_set_is_accepted_and_arms_the_next_recreate() {
        let _quiet = ring_quiet();
        // The frozen 2-arg Rust signatures stay available verbatim (fn-pointer
        // proof), plus the new kind-aware entry and the new live setter.
        let _legacy: fn(&str, bool) -> String = connector_route_set_applied_json;
        let _kind: fn(&str, &str) -> String = connector_route_set_applied_kind_json;
        let _setter: fn(&str) -> String = connector_route_selection_set_json;
        assert_eq!(connector_route_set_applied_kind_json("{}", "nope"),
                   "{\"ok\":false,\"error\":\"kind-invalid\"}");
        assert_eq!(connector_route_set_applied_kind_json("{", "user"),
                   "{\"ok\":false,\"error\":\"route-set-invalid\"}");
        assert_eq!(RouteAckKind::parse("initial"), Some(RouteAckKind::Initial));
        assert_eq!(RouteAckKind::parse("auto"), Some(RouteAckKind::Auto));
        assert_eq!(RouteAckKind::parse("user"), Some(RouteAckKind::User));
        assert_eq!(RouteAckKind::parse(""), None);

        // The parser: explicit empty OK, duplicates verbatim, malformed refused.
        assert_eq!(
            parse_route_set("{\"routes\":[]}").expect("an explicit empty applied set"),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_route_set("{\"routes\":[\"a.b.c.d/32\",\"a.b.c.d/32\"]}").expect("verbatim"),
            vec!["a.b.c.d/32".to_string(), "a.b.c.d/32".to_string()]
        );
        assert!(parse_route_set("{}").is_err(), "missing field still refused");
        assert!(parse_route_set("{\"routes\":[1]}").is_err(), "non-string still refused");
        assert!(parse_route_set("{\"routes\":{}}").is_err(), "non-array still refused");
        assert!(parse_route_set("[]").is_err(), "non-object still refused");

        // Behaviour: "all off" through the LIVE setter, then the empty ACK.
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        let t = crate::sys::mono_ms();
        let all_on = wg_route_networks(&registry);
        let out = shared.route_selection_set_at(
            selector_from("{\"deselect_all\":true}"),
            registry.as_ref(),
        );
        assert!(out.desired_routes.is_empty());
        assert!(wg_route_networks(&registry).is_empty());
        assert!(shell_route_networks(&shared).is_empty());
        // Without any ACK the comparison is silent (the initial create is pending).
        shared.refresh_net_gate_at(registry.as_ref(), t);
        assert!(!shared.lock().recreate.required);

        // The shell's initial create applied NOTHING and says so explicitly.
        shared.ack_applied_route_set(Vec::new(), false, t + 1);
        assert_eq!(shared.lock().applied_route_set, Some(Vec::<String>::new()));
        shared.refresh_net_gate_at(registry.as_ref(), t + 2);
        assert!(!shared.lock().recreate.required, "empty desired == empty applied");

        // Everything back ON: NOW the recorded empty set makes the divergence
        // visible, so the newly enabled routes can reach the platform.
        let out = shared.route_selection_set_at(RouteSelector::new(), registry.as_ref());
        assert!(out.changed && out.recreate_needed);
        assert_eq!(out.desired_routes, all_on);
        shared.refresh_net_gate_at(registry.as_ref(), t + 3);
        let rec = shared.lock().recreate.clone();
        assert!(rec.required, "{rec:?}");
        assert_eq!(rec.reason, "route-set-changed");
        assert_eq!(rec.count, 0, "still no automatic recreate was completed");

        // The user-forced recreate is ACKed with kind `user`: recorded, nothing spent.
        shared.ack_applied_route_set_kind(all_on.clone(), RouteAckKind::User, t + 4);
        let rec = shared.lock().recreate.clone();
        assert!(!rec.required);
        assert_eq!(rec.count, 0);
        assert!(!rec.exhausted);
        assert_eq!(shared.lock().last_recreate_ms, None);
        shared.refresh_net_gate_at(registry.as_ref(), t + 5);
        assert!(!shared.lock().recreate.required, "converged");
        assert_eq!(wg_route_networks(&registry), all_on);
    }

    /// The gated snapshot is rebuilt too: with the dev force flag the exit route
    /// is exported, and turning its NetID off removes it from BOTH the WG table
    /// and the shell snapshot (the gate verdict itself is reused, not re-decided).
    #[test]
    fn runtime_route_selection_setter_rebuilds_the_default_route_gated_snapshot() {
        let _quiet = ring_quiet();
        use crate::network_map::ManagedRoute;
        let shared = ConnectorShared::new_selected(true, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        let mut map = route_selection_test_map(7);
        map.routes.push(ManagedRoute {
            id: "exit".into(),
            network: config::Route { addr: [0, 0, 0, 0], prefix_len: 0 },
            domains: vec![],
            net_id: "net-d".into(),
            network_type: 1,
            peer: "relay".into(),
            metric: 9999,
            masquerade: false,
            keep_route: false,
            skip_auto_apply: false,
        });
        apply_selected_map(&shared, registry.as_ref(), &host, map);
        let with_exit = vec![
            "192.168.50.0/24".to_string(),
            "192.168.50.0/24".to_string(),
            "172.16.0.0/12".to_string(),
            "0.0.0.0/0".to_string(),
        ];
        assert_eq!(wg_route_networks(&registry), with_exit);
        assert_eq!(shell_route_networks(&shared), with_exit, "the forced gate exports the exit route");
        assert_eq!(shared.lock().route_count, 4);

        let out = shared.route_selection_set_at(
            selector_from("{\"deselected_routes\":[\"net-d\"]}"),
            registry.as_ref(),
        );
        let without_exit = vec![
            "192.168.50.0/24".to_string(),
            "192.168.50.0/24".to_string(),
            "172.16.0.0/12".to_string(),
        ];
        assert_eq!(out.desired_routes, without_exit);
        assert_eq!(wg_route_networks(&registry), without_exit);
        assert_eq!(shell_route_networks(&shared), without_exit);
        assert_eq!(shared.lock().route_count, 3);
        assert!(out.recreate_needed);
    }

    /// An HA OWNER/metric change on the same prefixes needs NO OS route replace
    /// (the platform installs one route per prefix), while a stale ACK is still
    /// recorded verbatim — the mismatch simply stays visible.
    #[test]
    fn ha_owner_change_needs_no_os_replace_and_a_stale_ack_is_recorded_verbatim() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        let t = crate::sys::mono_ms();
        let all_on = wg_route_networks(&registry);
        shared.ack_applied_route_set(all_on.clone(), false, t);

        // The HA owner moves: the two candidates swap peer/metric on the SAME
        // prefixes, and the WG table is re-applied with the new rows.
        let mut moved = route_selection_test_map(8);
        moved.routes[0].peer = "peer-b".into();
        moved.routes[0].metric = 100;
        moved.routes[1].peer = "peer-a".into();
        moved.routes[1].metric = 200;
        apply_selected_map(&shared, registry.as_ref(), &host, moved);
        assert_eq!(wg_route_networks(&registry), all_on);

        let out = shared.route_selection_set_at(RouteSelector::new(), registry.as_ref());
        assert!(!out.changed);
        assert_eq!(out.desired_routes, all_on);
        assert!(!out.recreate_needed, "same prefixes -> no OS route replace is needed");
        shared.refresh_net_gate_at(registry.as_ref(), t + 1);
        assert!(!shared.lock().recreate.required, "the legacy comparison agrees here");

        // The OS set is a SET: a captured set with one HA row fewer still needs no
        // replace, because the prefix set is identical.
        shared.ack_applied_route_set(
            vec!["172.16.0.0/12".to_string(), "192.168.50.0/24".to_string()],
            false,
            t + 2,
        );
        let out = shared.route_selection_set_at(RouteSelector::new(), registry.as_ref());
        assert!(!out.recreate_needed, "an owner change keeps the same prefix set");

        // A STALE ACK is never rejected: it is evidence about the platform, and
        // the mismatch keeps `desired != applied`.
        shared.ack_applied_route_set(vec!["10.20.0.0/16".to_string()], false, t + 3);
        assert_eq!(
            shared.lock().applied_route_set,
            Some(vec!["10.20.0.0/16".to_string()])
        );
        shared.refresh_net_gate_at(registry.as_ref(), t + 4);
        let rec = shared.lock().recreate.clone();
        assert!(rec.required, "a stale ACK re-raises the divergence: {rec:?}");
        assert_eq!(rec.reason, "route-set-changed");
        assert_eq!(rec.count, 0);
    }

    /// T0 native5f: the automatic divergence signal (`recreate.required`) uses the
    /// SAME prefix-set rule as the live setter. An ACKed platform set that differs
    /// from the desired rows only by DUPLICATES or ORDER is not a desired-set
    /// change: the setter reports `recreate_needed=false`, the gate refresh keeps
    /// `required=false` and spends NOTHING (count / cooldown / exhausted
    /// untouched). A REAL prefix difference still raises the signal through the
    /// unchanged budget / cooldown path.
    #[test]
    fn prefix_set_equality_governs_the_auto_recreate_signal_too() {
        let _quiet = ring_quiet();
        let shared = ConnectorShared::new_selected(false, None, RouteSelector::new());
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(&shared, registry.as_ref(), &host, route_selection_test_map(7));
        let t = crate::sys::mono_ms();
        let all_on = wg_route_networks(&registry);
        assert_eq!(
            all_on,
            vec![
                "192.168.50.0/24".to_string(),
                "192.168.50.0/24".to_string(),
                "172.16.0.0/12".to_string()
            ],
            "the HA shape: two rows for one prefix plus the corp subnet"
        );

        // The ACKed platform set holds the SAME prefix set with a different ROW
        // shape (reversed order, and the HA prefix duplicated once more). The OS
        // installs one route per prefix, so neither surface may see a divergence.
        shared.ack_applied_route_set(
            vec![
                "172.16.0.0/12".to_string(),
                "192.168.50.0/24".to_string(),
                "192.168.50.0/24".to_string(),
            ],
            false,
            t,
        );
        let out = shared.route_selection_set_at(RouteSelector::new(), registry.as_ref());
        assert!(!out.changed);
        assert_eq!(out.desired_routes, all_on);
        assert!(!out.recreate_needed, "same prefix set -> no OS route replace");
        shared.refresh_net_gate_at(registry.as_ref(), t + 1);
        let rec = shared.lock().recreate.clone();
        assert!(!rec.required, "the auto signal must agree with the setter: {rec:?}");
        assert_eq!(rec.reason, "none");
        assert!(!rec.cooling_down);
        assert_eq!(rec.count, 0, "a row-shape-only change must consume no auto unit");
        assert!(!rec.exhausted);
        assert_eq!(shared.lock().last_recreate_ms, None, "and must not arm the cooldown");

        // A REAL prefix difference (the HA subnet is gone) still raises through the
        // unchanged path: required / `route-set-changed`, nothing counted until the
        // shell ACKs a completed AUTO recreate.
        shared.ack_applied_route_set(vec!["172.16.0.0/12".to_string()], false, t + 2);
        let out = shared.route_selection_set_at(RouteSelector::new(), registry.as_ref());
        assert!(out.recreate_needed, "a missing prefix is a real divergence");
        shared.refresh_net_gate_at(registry.as_ref(), t + 3);
        let rec = shared.lock().recreate.clone();
        assert!(rec.required, "{rec:?}");
        assert_eq!(rec.reason, "route-set-changed");
        assert_eq!(rec.count, 0, "raised, not yet completed");
        assert_eq!(shared.lock().last_recreate_ms, None);
        shared.ack_applied_route_set_kind(all_on.clone(), RouteAckKind::Auto, t + 4);
        let rec = shared.lock().recreate.clone();
        assert!(!rec.required);
        assert_eq!(rec.count, 1, "the unchanged auto budget counts the completion");
        assert_eq!(shared.lock().last_recreate_ms, Some(t + 4), "and arms the cooldown");
    }

    /// The start field is validated with the strict parser: a malformed
    /// `route_selection` fails the whole config (stable `invalid-config` at the
    /// start seam) instead of silently defaulting to all-selected.
    #[test]
    fn route_selection_start_field_parses_strictly_and_malformed_state_fails_the_config() {
        let valid = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\"route_selection\":{{\"selected_routes\":[\"a\"],\"deselected_routes\":[\"b\"],\"deselect_all\":false}}}}",
            test_private_key_b64(1)
        );
        let cfg = ConnectorConfig::from_json(&valid).expect("valid route_selection");
        assert_eq!(
            cfg.route_selection.to_json(),
            "{\"selected_routes\":[\"a\"],\"deselected_routes\":[\"b\"],\"deselect_all\":false}"
        );

        let cases = [
            "\"route_selection\":[]",
            "\"route_selection\":\"all\"",
            "\"route_selection\":{\"selected_routes\":{}}",
            "\"route_selection\":{\"deselected_routes\":[1]}",
            "\"route_selection\":{\"deselect_all\":1}",
            "\"route_selection\":{\"deselect_all\":true,\"deselect_all\":false}",
            "\"route_selection\":{\"deselect_all\":true},\"route_selection\":{}",
        ];
        for case in cases {
            let json = format!(
                "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",{case}}}",
                test_private_key_b64(1)
            );
            let err = ConnectorConfig::from_json(&json).unwrap_err();
            assert!(
                matches!(&err, ConfigError::Field { field, .. } if *field == "route_selection"),
                "{case} must fail as field 'route_selection', got {err}"
            );
        }

        // The start seam renders that config error as its frozen token.
        let bad = format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\"route_selection\":[]}}",
            test_private_key_b64(1)
        );
        assert_eq!(
            connector_start_json(&bad, "{\"setup_key\":\"k\"}"),
            "{\"started\":false,\"error\":\"invalid-config\"}"
        );
    }

    /// `connector_routes_json` is a side-effect-free snapshot: no catalog
    /// before the first map, the applied map's OWN serial + an empty `networks`
    /// list for a map that advertised no routes (connected, no routes — not
    /// "no snapshot"), no gate refresh, no recreate bookkeeping moved by a
    /// read.
    #[test]
    fn routes_json_is_a_side_effect_free_snapshot_and_keeps_the_empty_catalog_of_an_applied_map() {
        let shared = ConnectorShared::new_selected(
            false,
            None,
            selector_from("{\"deselected_routes\":[\"HostInternal\"]}"),
        );
        // Only "no NetworkMap applied yet" is unavailable.
        assert_eq!(
            shared.routes_json(),
            "{\"available\":false,\"serial\":0,\"selection\":{\"selected_routes\":[],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false},\"networks\":[]}"
        );

        // An applied map that advertised no routes is AVAILABLE with the map's
        // own serial, the generation's selection and zero networks — the
        // honest "connected, no routes" catalog (distinct from "no snapshot").
        let registry = Arc::new(WgPeerRegistry::default());
        let host = RecordingHost::default();
        apply_selected_map(
            &shared,
            registry.as_ref(),
            &host,
            NetworkMap { routes: vec![], ..route_selection_test_map(9) },
        );
        assert_eq!(
            shared.routes_json(),
            "{\"available\":true,\"serial\":9,\"selection\":{\"selected_routes\":[],\"deselected_routes\":[\"HostInternal\"],\"deselect_all\":false},\"networks\":[]}"
        );

        // Reading the document never advances the N8 recreate state (unlike
        // `network_config_json`, which re-decides the gate).
        shared.lock().applied_route_set = Some(vec!["172.16.0.0/12".to_string()]);
        let _ = shared.routes_json();
        {
            let g = shared.lock();
            assert_eq!(g.applied_route_set.as_deref(), Some(&["172.16.0.0/12".to_string()][..]));
            assert_eq!(g.recreate, RecreateStatus::default(), "no recreate state moved");
            assert!(
                g.net_config.as_ref().is_some_and(|c| c.routes.is_empty()),
                "the read synthesized nothing — the snapshot is the empty applied map"
            );
        }

        // With no connector installed the free helper answers the same shape.
        assert_eq!(
            connector_routes_json(),
            "{\"available\":false,\"serial\":0,\"selection\":{\"selected_routes\":[],\"deselected_routes\":[],\"deselect_all\":false},\"networks\":[]}"
        );
    }

    /// N2-H (design §4.0 stun + management rows): the collector's freeze
    /// sources come from the session's INTERNAL state — the stun set the ICE
    /// orchestrator parsed out of `netbird_config.stuns` and the address the
    /// management factory dials. Neither is in the public documents (§5.2).
    #[test]
    fn core_freeze_inputs_read_the_sessions_internal_stuns_and_dial_address() {
        struct NoIceWg;
        impl WgPeerApplier for NoIceWg {
            fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
                Ok(())
            }
            fn clear(&self) {}
        }
        let shared = ConnectorShared::new(false, None);
        // no orchestrator (unit-test construction): no stuns, nothing invented
        assert!(shared.stuns().is_empty());
        let ice = Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source")),
            signal: Arc::new(crate::peer_conn::LoggingSignalExchange::default()),
            wg: Arc::new(NoIceWg),
            tie_breaker: None,
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        })));
        let _ = shared.ice.set(ice);
        shared.apply_update(
            &NoIceWg,
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: Some(crate::network_map::NetbirdServers {
                    stuns: vec![
                        "stun:stun.netbird.io:3478".into(),
                        "stun:203.0.113.9".into(),
                        "turn:turn.netbird.io:3478".into(),
                        "not-a-uri".into(),
                    ],
                    ..Default::default()
                }),
                network_map: None,
                certificate_challenge: None,
            },
        );
        // exactly what the orchestrator gathers against: stun: URIs only
        // (`turn:` is rejected by `set_stuns`, `not-a-uri` by the parser)
        let stuns = shared.stuns();
        assert_eq!(stuns.len(), 2, "internal stun set: {stuns:?}");
        assert_eq!(stuns[0], crate::ice::StunServer { host: "stun.netbird.io".into(), port: 3478 });
        assert_eq!(stuns[1].host, "203.0.113.9");
        assert_eq!(stuns[1].port, 3478, "the stun: URI default port");

        // management: the protected factory carries the shell-resolved dial
        // address; the unprotected dev dial has none (→ reasoned gap)
        let cfg = ConnectorConfig::from_json(&test_config_json()).expect("config");
        let protected = GrpcManagementFactory::with_socket_source(
            &cfg,
            cfg.keys.clone(),
            Arc::new(ProtectedSocketFdSource::new_with_fd(-1).expect("empty tcp source")),
            "198.51.100.7:443".parse().expect("dial address"),
        );
        let expected: Option<SocketAddr> = Some("198.51.100.7:443".parse().expect("addr"));
        assert_eq!(protected.dial_address(), expected);
        assert_eq!(GrpcManagementFactory::new(&cfg, cfg.keys.clone()).dial_address(), None);
        struct StubFactory;
        impl ManagementFactory for StubFactory {
            fn connect(
                &self,
            ) -> Pin<
                Box<
                    dyn Future<Output = Result<ManagementGrpcClient, ManagementError>> + Send + '_,
                >,
            > {
                Box::pin(async { Err(ManagementError::Network("stub".into())) })
            }
        }
        assert_eq!(StubFactory.dial_address(), None, "a stub never invents an address");
        println!("[I5-wire] connector internal stuns={stuns:?} dial={expected:?}");
    }

    // N3-6: shell network-config snapshot -----------------------------------

    /// Recording-free host seam for the snapshot tests.
    struct NoopHost;
    impl ConfigApplier for NoopHost {
        fn apply(&self, _map: &NetworkMap) {}
        fn clear(&self) {}
    }

    fn native_dns_map() -> NetworkMap {
        use crate::network_map::{CustomZone, SimpleRecord};
        let mut map = shell_test_map();
        map.peer.as_mut().unwrap().address = Some("100.100.1.2/16".into());
        let dns = map.dns.as_mut().unwrap();
        dns.name_server_groups.truncate(1);
        dns.custom_zones = vec![CustomZone {
            domain: "bücher.example".into(), search_domain_disabled: false, non_authoritative: false,
            records: vec![SimpleRecord { name: "host.bücher.example".into(), r#type: 1, class: "IN".into(), ttl: 60, r_data: "192.0.2.1".into() }],
        }];
        map
    }

    fn native_dns_apply(shared: &ConnectorShared, map: NetworkMap) {
        shared.apply_update(&WgPeerRegistry::new(), &NoopHost,
            &SyncUpdate { session_deadline_unix: None, netbird_config: None, network_map: Some(map),
                certificate_challenge: None });
    }

    // -----------------------------------------------------------------------
    // 证书姿态 S1（certificate posture）：收集并保存 management 下发的
    // challenge —— 不签名、不发 proof（那是 S2/S3）。上游把 nonce 挂在
    // `SyncResponse.Checks.certificateChallenge`（management.proto L149-150；
    // 下发点 Login / 首个 Sync / 每次推送 update，@v0.84.0 server.go:795、
    // :1035、peer_update_handler.go:131），上游接受当前/前/后一窗
    // （challenge.go:137-140），所以这里保留 current 与 previous 两个。
    // -----------------------------------------------------------------------

    /// WG seam for the cert-posture snapshots (empty snapshots ⇒ nothing lands).
    struct NoopCertWg;
    impl WgPeerApplier for NoopCertWg {
        fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
            Ok(())
        }
        fn clear(&self) {}
    }

    fn cert_challenge_checks(nonce: &[u8]) -> Vec<crate::grpc::proto::Checks> {
        vec![crate::grpc::proto::Checks {
            files: Vec::new(),
            certificate_challenge: Some(crate::grpc::proto::CertificateChallenge {
                nonce: nonce.to_vec(),
                ca_certificates: vec![
                    "-----BEGIN CERTIFICATE-----\nCA\n-----END CERTIFICATE-----\n".into(),
                ],
            }),
        }]
    }

    fn apply_cert_checks(shared: &ConnectorShared, checks: Vec<crate::grpc::proto::Checks>) {
        let response = crate::grpc::proto::SyncResponse { checks, ..Default::default() };
        let update = SyncUpdate::from_response(response).expect("checks-only SyncResponse");
        shared.apply_update(&NoopCertWg, &NoopHost, &update);
    }

    /// S1 ①: a SyncResponse carrying `Checks.certificateChallenge` puts the
    /// raw nonce into the stored state — generation 1, nothing previous.
    #[test]
    fn cert_posture_sync_challenge_reaches_state() {
        let shared = ConnectorShared::new(false, None);
        let nonce = vec![0x11u8; 40];
        apply_cert_checks(&shared, cert_challenge_checks(&nonce));
        let state = shared.cert_posture();
        assert_eq!(state.challenge.as_deref(), Some(nonce.as_slice()));
        assert_eq!(
            state.ca_certificates,
            vec!["-----BEGIN CERTIFICATE-----\nCA\n-----END CERTIFICATE-----\n".to_string()],
            "S2 needs the challenge's CA PEM to pick a chain"
        );
        assert_eq!(state.previous_challenge, None);
        assert_eq!(state.generation, 1);
    }

    /// S1 ②: re-seeing the SAME nonce (every push in a window) is not a
    /// change; a DIFFERENT nonce rotates current → previous and bumps the
    /// generation exactly once.
    #[test]
    fn cert_posture_new_challenge_rotates_previous() {
        let shared = ConnectorShared::new(false, None);
        let first = vec![0x22u8; 40];
        let second = vec![0x33u8; 40];
        apply_cert_checks(&shared, cert_challenge_checks(&first));
        apply_cert_checks(&shared, cert_challenge_checks(&first));
        assert_eq!(shared.cert_posture().generation, 1, "same nonce is not a new challenge");
        apply_cert_checks(&shared, cert_challenge_checks(&second));
        let state = shared.cert_posture();
        assert_eq!(state.challenge.as_deref(), Some(second.as_slice()));
        assert_eq!(state.previous_challenge.as_deref(), Some(first.as_slice()));
        assert_eq!(state.generation, 2);
    }

    /// S1 ③: a snapshot WITHOUT a challenge (empty `Checks`) leaves the stored
    /// state untouched — absence is "no info", not a revocation.
    #[test]
    fn cert_posture_absent_challenge_keeps_state() {
        let shared = ConnectorShared::new(false, None);
        let nonce = vec![0x44u8; 40];
        apply_cert_checks(&shared, cert_challenge_checks(&nonce));
        let before = shared.cert_posture();
        apply_cert_checks(&shared, Vec::new());
        assert_eq!(shared.cert_posture(), before);
    }

    /// S1 ④: the Login response carries the same challenge
    /// (`server.go:795` @v0.84.0). The connector consumes the
    /// `LoginOutcome.certificate_challenge` that `grpc.rs` extracted, through
    /// the SAME state and the injected clock.
    #[test]
    fn cert_posture_login_challenge_reaches_state() {
        let shared = ConnectorShared::new(false, None);
        let nonce = vec![0x55u8; 40];
        let outcome = LoginOutcome {
            response: crate::grpc::proto::LoginResponse {
                checks: cert_challenge_checks(&nonce),
                ..Default::default()
            },
            session_deadline_unix: None,
            peer_address: None,
            certificate_challenge: Some(crate::grpc::proto::CertificateChallenge {
                nonce: nonce.clone(),
                ca_certificates: vec![
                    "-----BEGIN CERTIFICATE-----\nCA\n-----END CERTIFICATE-----\n".into(),
                ],
            }),
        };
        shared.observe_login_cert_posture(&outcome, 1_234);
        let state = shared.cert_posture();
        assert_eq!(state.challenge.as_deref(), Some(nonce.as_slice()));
        assert_eq!(state.ca_certificates.len(), 1);
        assert_eq!(state.previous_challenge, None);
        assert_eq!(state.generation, 1);
        assert_eq!(state.received_at_ms, 1_234);
    }

    /// S1 ⑤: the observation line names ONLY `generation` and the nonce
    /// length — never the challenge bytes（仓内红线：凭据/密钥不进日志，
    /// docs/evidence-schema.md:137）. `observe` returns exactly the line the
    /// connector emits to hilog.
    #[test]
    fn cert_posture_observation_line_never_carries_the_nonce() {
        let mut state = CertPostureState::default();
        let nonce = vec![0xde, 0xad, 0xbe, 0xef];
        let challenge = crate::grpc::proto::CertificateChallenge {
            nonce: nonce.clone(),
            ca_certificates: Vec::new(),
        };
        let line = state.observe(Some(challenge), 5_000).expect("a new challenge is observed");
        assert_eq!(state.challenge.as_deref(), Some(nonce.as_slice()));
        assert_eq!(state.received_at_ms, 5_000, "the clock is injected, not read");
        assert!(line.contains("generation=1"), "{line}");
        assert!(line.contains("len=4"), "{line}");
        assert!(line.contains("cas=0"), "{line}");
        let lower = line.to_ascii_lowercase();
        assert!(
            !lower.contains("deadbeef") && !lower.contains("de ad be ef"),
            "nonce bytes leaked into the observation line: {line}"
        );
        assert!(
            state
                .observe(
                    Some(crate::grpc::proto::CertificateChallenge {
                        nonce: nonce.clone(),
                        ca_certificates: Vec::new(),
                    }),
                    5_001,
                )
                .is_none(),
            "the same nonce re-announced must not produce another observation line"
        );
    }

    /// S2: `cert_store_dir` 挂在 shared 上，S3 的 getter 每次重新枚举。
    /// 未配置 ⇒ `None`；空/缺失目录 ⇒ 打开成功但 0 候选；**普通文件** ⇒
    /// None（只记脱敏状态，不影响连接）。
    #[test]
    fn cert_posture_store_handle_is_wired_read_only() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

        let shared = ConnectorShared::new(false, None);
        assert!(
            shared.cert_proof_store().is_none(),
            "no cert_store_dir means no store handle"
        );
        assert!(open_cert_proof_store(None).is_none());

        let dir = std::env::temp_dir().join(format!(
            "nb-cert-store-wiring-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&dir).expect("temp store dir");
        let dir_text = dir.to_str().expect("utf8 temp path").to_string();

        let _ = shared.cert_store_dir.set(dir_text.clone());
        let handle = shared
            .cert_proof_store()
            .expect("S3 reads the store through this getter");
        assert_eq!(handle.candidates(), 0);

        // 存在但不是目录 ⇒ None（S2 只记一行脱敏状态）。
        let file = dir.join("not-a-directory");
        std::fs::write(&file, b"x").expect("write file");
        assert!(open_cert_proof_store(Some(file.to_str().expect("utf8 path"))).is_none());

        // 目录消失 ⇒ 仍是一份空 store（不是错误，下次 generation 照常刷新）。
        std::fs::remove_dir_all(&dir).ok();
        let empty = shared
            .cert_proof_store()
            .expect("a missing store directory is an empty store, not an error");
        assert_eq!(empty.candidates(), 0);
    }

    // -----------------------------------------------------------------------
    // 证书姿态 S3: a challenge generation change → compute proofs into the
    // cache → ONE `SyncMeta` upload; the same generation never recomputes or
    // re-sends; a new nonce recomputes and re-sends; no store → nothing at all.
    // Upstream reference: `attachCertificateProofs` / `sendMetaWithProofs` /
    // `cachedProofs` (`engine_certposture.go:135-160,204-214,261-285,309-347`
    // @v0.84.0). Collection runs only on a generation change here — the
    // minimal refresh path, NOT upstream's 1-minute watcher.
    // -----------------------------------------------------------------------

    /// S3 upload seam stub: records every `SyncMeta` proof vector (no network,
    /// no logging) so a unit test can count sends.
    struct RecordingCertSender {
        sends: Mutex<Vec<Vec<crate::grpc::proto::CertificateProof>>>,
    }

    impl RecordingCertSender {
        fn new() -> Arc<Self> {
            Arc::new(RecordingCertSender { sends: Mutex::new(Vec::new()) })
        }

        fn sends(&self) -> Vec<Vec<crate::grpc::proto::CertificateProof>> {
            self.sends.lock().expect("recording sender lock").clone()
        }
    }

    impl CertProofSender for RecordingCertSender {
        fn send(&self, proofs: Vec<crate::grpc::proto::CertificateProof>) {
            self.sends.lock().expect("recording sender lock").push(proofs);
        }
    }

    /// An Ed25519 `root → intermediate → leaf` chain written in the upstream
    /// store layout. Returns the LIVE temp dir (S3 re-enumerates it on every
    /// generation change, rotation tests overwrite it), the ROOT PEM a
    /// challenge must carry to select that chain, and the leaf DER in
    /// `device.pem`.
    fn cert_proof_fixture(tag: &str) -> (crate::certproof::test_support::TempDir, String, Vec<u8>) {
        let dir = crate::certproof::test_support::TempDir::new(tag);
        let (leaf, intermediate, root, key) =
            crate::certproof::test_support::make_chain(&rcgen::PKCS_ED25519);
        crate::certproof::test_support::write_chain(
            dir.path(),
            "device.pem",
            &[&leaf, &intermediate, &root],
            &key,
        );
        (dir, crate::certproof::test_support::cert_pem(&root), leaf)
    }

    fn proof_challenge(nonce: &[u8], ca_pem: &str) -> crate::grpc::proto::CertificateChallenge {
        crate::grpc::proto::CertificateChallenge {
            nonce: nonce.to_vec(),
            ca_certificates: vec![ca_pem.to_string()],
        }
    }

    fn apply_cert_challenge(
        shared: &ConnectorShared,
        challenge: crate::grpc::proto::CertificateChallenge,
    ) {
        let update = SyncUpdate {
            session_deadline_unix: None,
            netbird_config: None,
            network_map: None,
            certificate_challenge: Some(challenge),
        };
        shared.apply_update(&NoopCertWg, &NoopHost, &update);
    }

    /// A shared wired the S3 way: the certificate store DIR, a peer WG public
    /// key and a recording upload seam.
    fn cert_proof_shared_wired(
        dir: &crate::certproof::test_support::TempDir,
    ) -> (ConnectorShared, Arc<RecordingCertSender>) {
        let shared = ConnectorShared::new(false, None);
        let _ = shared
            .cert_store_dir
            .set(dir.path().to_str().expect("utf8 temp path").to_string());
        let _ = shared
            .cert_wg_pub_key
            .set([0x42u8; crate::certproof::WG_PUB_KEY_LEN]);
        let sender = RecordingCertSender::new();
        let _ = shared.cert_proof_sender.set(sender.clone());
        (shared, sender)
    }

    /// [`cert_proof_shared_wired`] with the fixture chain plus its ROOT PEM.
    fn cert_proof_shared() -> (
        ConnectorShared,
        Arc<RecordingCertSender>,
        String,
        crate::certproof::test_support::TempDir,
    ) {
        let (dir, ca_pem, _leaf) = cert_proof_fixture("s3-proofs");
        let (shared, sender) = cert_proof_shared_wired(&dir);
        (shared, sender, ca_pem, dir)
    }

    #[test]
    fn cert_posture_proofs_refresh_per_generation_and_resend_on_new_nonce() {
        let (shared, sender, ca_pem, _dir) = cert_proof_shared();
        let first_nonce = vec![0x11u8; 40];
        apply_cert_challenge(&shared, proof_challenge(&first_nonce, &ca_pem));

        let cache = shared.cert_proof_cache.lock_poison().clone();
        assert_eq!(cache.for_generation, 1, "the cache answers the current generation");
        assert_eq!(cache.proofs.len(), 1, "the fixture chain matches the challenge CA");
        assert_eq!(cache.proofs[0].nonce, first_nonce);
        assert_eq!(cache.proofs[0].sig_alg, crate::certproof::SIG_ALG_ED25519);
        assert!(!cache.proofs[0].chain.is_empty(), "leaf-first DER chain is kept");
        let first_fingerprint = cache.chain_fingerprint.clone();
        assert!(!first_fingerprint.is_empty());

        let first_sends = sender.sends();
        assert_eq!(first_sends.len(), 1, "one SyncMeta for the new generation");
        assert_eq!(first_sends[0].len(), 1);
        assert_eq!(first_sends[0][0].nonce, first_nonce);

        // Same generation (the same nonce re-announced): no recompute, no send.
        apply_cert_challenge(&shared, proof_challenge(&first_nonce, &ca_pem));
        assert_eq!(shared.cert_posture().generation, 1);
        assert_eq!(sender.sends().len(), 1, "same generation must not re-send");

        // New nonce: recompute (the proof signs the nonce ⇒ a new signature)
        // and re-send, while the proven CHAIN SET is unchanged.
        let second_nonce = vec![0x22u8; 40];
        apply_cert_challenge(&shared, proof_challenge(&second_nonce, &ca_pem));
        let cache = shared.cert_proof_cache.lock_poison().clone();
        assert_eq!(cache.for_generation, 2);
        assert_eq!(cache.proofs[0].nonce, second_nonce);
        assert_ne!(
            cache.proofs[0].signature, first_sends[0][0].signature,
            "a new nonce means a new signature"
        );
        assert_eq!(
            cache.chain_fingerprint, first_fingerprint,
            "the proven chain set did not change (dedupe key = generation + fingerprint)"
        );
        let sends = sender.sends();
        assert_eq!(sends.len(), 2, "a new generation re-sends");
        assert_eq!(sends[1][0].nonce, second_nonce);
    }

    /// 证书轮换不再需要重启会话：S3 在每次 challenge generation 变化时重新
    /// 枚举 `cert_store_dir`。链 A → gen1 的 proof 是 A；把目录内容换成链 B
    /// （同一个 shared）→ gen2 的 proof 就是 B；目录被删 → gen3 的 proofs
    /// 为空且不报错。上游同样每次收集重新枚举目录
    /// （`client/internal/certproof/store.go:90-110` @v0.84.0）。
    #[test]
    fn cert_posture_store_reopens_on_every_generation_change() {
        let (dir, ca_a, leaf_a) = cert_proof_fixture("s3-rotate");
        let (shared, sender) = cert_proof_shared_wired(&dir);
        let first_nonce = vec![0x66u8; 40];
        apply_cert_challenge(&shared, proof_challenge(&first_nonce, &ca_a));

        let cache = shared.cert_proof_cache.lock_poison().clone();
        assert_eq!(cache.for_generation, 1);
        assert_eq!(cache.proofs.len(), 1, "gen1 proves the fixture chain A");
        assert_eq!(cache.proofs[0].chain[0], leaf_a, "gen1 signs chain A's leaf");
        assert_eq!(sender.sends().len(), 1);

        // Certificate rotation: the SAME directory now holds chain B.
        let (leaf_b, intermediate_b, root_b, key_b) =
            crate::certproof::test_support::make_chain(&rcgen::PKCS_ED25519);
        crate::certproof::test_support::write_chain(
            dir.path(),
            "device.pem",
            &[&leaf_b, &intermediate_b, &root_b],
            &key_b,
        );
        let ca_b = crate::certproof::test_support::cert_pem(&root_b);
        apply_cert_challenge(&shared, proof_challenge(&[0x77u8; 40], &ca_b));

        let cache = shared.cert_proof_cache.lock_poison().clone();
        assert_eq!(cache.for_generation, 2);
        assert_eq!(cache.proofs.len(), 1, "gen2 picks up the rotated chain B");
        assert_eq!(
            cache.proofs[0].chain[0], leaf_b,
            "gen2 proves chain B without restarting the session"
        );
        assert_eq!(sender.sends().len(), 2, "the rotated generation re-sends");

        // The store directory disappears: no candidates ⇒ an empty proof set,
        // NOT an error (upstream treats os.ErrNotExist as "no candidates").
        std::fs::remove_dir_all(dir.path()).expect("remove store dir");
        apply_cert_challenge(&shared, proof_challenge(&[0x88u8; 40], &ca_b));
        let cache = shared.cert_proof_cache.lock_poison().clone();
        assert_eq!(cache.for_generation, 3);
        assert!(
            cache.proofs.is_empty(),
            "a missing store yields no proof, not an error"
        );
        assert_eq!(sender.sends().len(), 3, "the empty generation still refreshes once");
    }

    #[test]
    fn cert_posture_without_store_computes_and_sends_nothing() {
        let shared = ConnectorShared::new(false, None);
        let sender = RecordingCertSender::new();
        let _ = shared.cert_proof_sender.set(sender.clone());
        apply_cert_challenge(&shared, proof_challenge(&[0x33u8; 40], "CA"));

        assert_eq!(shared.cert_posture().generation, 1, "S1 still stores the challenge");
        let cache = shared.cert_proof_cache.lock_poison().clone();
        assert!(cache.proofs.is_empty());
        assert_eq!(cache.for_generation, 0, "no store → nothing was computed");
        assert!(sender.sends().is_empty(), "no store → no SyncMeta");
    }

    #[test]
    fn cert_posture_falls_back_to_the_previous_challenge() {
        let (shared, sender, ca_pem, _dir) = cert_proof_shared();
        let first_nonce = vec![0x44u8; 40];
        apply_cert_challenge(&shared, proof_challenge(&first_nonce, &ca_pem));

        // A new window whose CA the store cannot chain to: the current
        // challenge proves nothing, so the PREVIOUS window's nonce is used
        // (management still accepts it — challenge.go:137-140 @v0.84.0).
        let (_foreign_dir, foreign_ca, _foreign_leaf) = cert_proof_fixture("s3-foreign");
        apply_cert_challenge(&shared, proof_challenge(&[0x55u8; 40], &foreign_ca));

        let cache = shared.cert_proof_cache.lock_poison().clone();
        assert_eq!(cache.for_generation, 2);
        assert_eq!(cache.proofs.len(), 1, "the previous challenge still proves the chain");
        assert_eq!(cache.proofs[0].nonce, first_nonce, "signed for the previous window");
        let sends = sender.sends();
        assert_eq!(sends.len(), 2);
        assert_eq!(sends[1][0].nonce, first_nonce);
    }

    fn native_dns_frame(ip: &str, id: u16, name: &str) -> Vec<u8> {
        use hickory_proto::{op::{Message, Query}, rr::{Name, RecordType}};
        let mut query = Message::new();
        query.set_id(id).set_recursion_desired(true)
            .add_query(Query::query(Name::from_utf8(name).unwrap(), RecordType::A));
        let wire = query.to_vec().unwrap();
        let mut frame = vec![0; 28 + wire.len()];
        let length = frame.len() as u16;
        frame[0] = 0x45;
        frame[2..4].copy_from_slice(&length.to_be_bytes());
        frame[8] = 64;
        frame[9] = 17;
        frame[12..16].copy_from_slice(&[100, 100, 1, 2]);
        frame[16..20].copy_from_slice(&ip.parse::<std::net::Ipv4Addr>().unwrap().octets());
        frame[20..22].copy_from_slice(&41000u16.to_be_bytes());
        frame[22..24].copy_from_slice(&53u16.to_be_bytes());
        frame[24..26].copy_from_slice(&((wire.len() + 8) as u16).to_be_bytes());
        frame[28..].copy_from_slice(&wire);
        smoltcp::wire::Ipv4Packet::new_unchecked(&mut frame[..]).fill_checksum();
        frame
    }

    fn native_dns_query(handle: &crate::dns_runtime::DnsHandle, ip: &str, id: u16, name: &str) -> hickory_proto::op::Message {
        native_dns_supplied_query(handle, ip, id, name, None)
    }

    fn native_dns_supplied_query(handle: &crate::dns_runtime::DnsHandle, ip: &str, id: u16, name: &str, supply: Option<&crate::socket_supply::SocketSupply>) -> hickory_proto::op::Message {
        let frame = native_dns_frame(ip, id, name);
        let before = handle.stats().accepted;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        // try_ingest is deliberately nonblocking, so retry only if contention
        // dropped this test's sole frame before acceptance.
        loop {
            assert!(handle.try_ingest(&frame, 0));
            if handle.stats().accepted > before { break; }
            assert!(std::time::Instant::now() < until, "DNS input deadline");
            std::thread::yield_now();
        }
        loop {
            if let Some((id, purpose)) = supply.and_then(|supply| supply.poll_request()) {
                use std::os::fd::AsRawFd;
                assert_eq!(purpose, crate::socket_supply::Purpose::Dns);
                let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                socket.set_nonblocking(true).unwrap();
                assert_eq!(supply.unwrap().reply(id, socket.as_raw_fd(), "protected"), "{\"ok\":true}");
            }
            for output in handle.take_packets(128) {
                assert_eq!(output.generation, 0);
                let ip = smoltcp::wire::Ipv4Packet::new_checked(&output.frame[..]).unwrap();
                let udp = smoltcp::wire::UdpPacket::new_checked(ip.payload()).unwrap();
                let reply = hickory_proto::op::Message::from_vec(udp.payload()).unwrap();
                if reply.id() == id { return reply; }
            }
            assert!(std::time::Instant::now() < until, "DNS response deadline");
            let mut fd = crate::sys::pollfd { fd: handle.wake_fd(), events: crate::sys::POLLIN, revents: 0 };
            unsafe { crate::sys::poll(&mut fd, 1, 10); }
            handle.drain_wake();
        }
    }

    #[test]
    fn native_dns_late_initial_route_ack_must_not_ack_live_dns() {
        let shared = ConnectorShared::new(false, None);
        let _ = shared.dns_supply.set(Arc::new(crate::socket_supply::SocketSupply::new()));
        let map = native_dns_map();
        // Initial create captured A before the runtime was ready. B arrives
        // while platform create / TUN feed are awaiting completion.
        let a = ShellNetworkConfig::from_map_gated(&map, false, false);
        assert!(!a.local_dns.local_resolver_ready);
        let routes = a.routes.iter().map(|r| r.network.clone()).collect();
        native_dns_apply(&shared, map);
        shared.ack_applied_platform_set(routes, Some(a.local_dns.platform_key()), RouteAckKind::Initial, 0);
        assert_eq!(shared.dns.lock_poison().applied, Some((String::new(), Vec::new())));
        shared.refresh_net_gate_at(&WgPeerRegistry::new(), 1);
        assert!(shared.lock().recreate.required, "late A ACK must leave B unapplied");
        let b = shared.lock().net_config.as_ref().unwrap().clone();
        shared.ack_applied_platform_set(b.routes.iter().map(|r| r.network.clone()).collect(),
            Some(b.local_dns.platform_key()), RouteAckKind::Auto, 2);
        shared.refresh_net_gate_at(&WgPeerRegistry::new(), RECREATE_COOLDOWN_MS + 3);
        assert!(!shared.lock().recreate.required);
        assert_eq!(shared.lock().recreate.count, 1);
        shared.stop_dns();
    }

    #[test]
    fn native_dns_late_ready_ack_keeps_ip_or_search_change_pending() {
        for change_ip in [false, true] {
            let shared = ConnectorShared::new(false, None);
            let _ = shared.dns_supply.set(Arc::new(crate::socket_supply::SocketSupply::new()));
            let mut map = native_dns_map();
            native_dns_apply(&shared, map.clone());
            let a = shared.lock().net_config.as_ref().unwrap().clone();
            map.serial += 1;
            if change_ip {
                map.peer.as_mut().unwrap().address = Some("100.101.1.2/16".into());
            } else {
                map.dns.as_mut().unwrap().custom_zones[0].search_domain_disabled = true;
            }
            native_dns_apply(&shared, map.clone());
            shared.ack_applied_platform_set(a.routes.iter().map(|r| r.network.clone()).collect(),
                Some(a.local_dns.platform_key()), RouteAckKind::Initial, 0);
            shared.refresh_net_gate_at(&WgPeerRegistry::new(), 1);
            assert!(shared.lock().recreate.required, "late A ACK: change_ip={change_ip}");
            let b = shared.lock().net_config.as_ref().unwrap().clone();
            shared.ack_applied_platform_set(b.routes.iter().map(|r| r.network.clone()).collect(),
                Some(b.local_dns.platform_key()), RouteAckKind::Auto, 2);
            // Rules change during the B ACK interval does not change platform DNS.
            map.serial += 1;
            map.dns.as_mut().unwrap().custom_zones[0].records[0].r_data = "192.0.2.9".into();
            native_dns_apply(&shared, map);
            shared.refresh_net_gate_at(&WgPeerRegistry::new(), RECREATE_COOLDOWN_MS + 3);
            assert!(!shared.lock().recreate.required);
            assert_eq!(shared.lock().recreate.count, 1);
            // A route-only legacy call does not infer DNS from live state.
            shared.ack_applied_route_set(b.routes.iter().map(|r| r.network.clone()).collect(), false, 4);
            assert!(shared.dns.lock_poison().applied.is_none());
            shared.refresh_net_gate_at(&WgPeerRegistry::new(), RECREATE_COOLDOWN_MS + 4);
            assert!(shared.lock().recreate.required);
            shared.stop_dns();
        }
    }

    #[test]
    fn native_dns_route_ack_payload_normalizes_platform_shape() {
        let receipt = r#"{"routes":[],"applied_dns":{"local_resolver_ip":"100.108.255.254","search_domains":[" XN--BCHER-KVA.Example. ","xn--bcher-kva.example","*.bad","-bad.test",""]}}"#;
        assert_eq!(parse_applied_dns(receipt).unwrap(), Some(("100.108.255.254".into(), vec!["xn--bcher-kva.example".into()])));
        assert_eq!(parse_applied_dns(r#"{"routes":[]}"#).unwrap(), None);
        assert_eq!(parse_applied_dns(r#"{"routes":[],"applied_dns":{"local_resolver_ip":"","search_domains":[]}}"#).unwrap(), Some((String::new(), vec![])));
        for bad in [r#"{"routes":[],"applied_dns":{}}"#,
            r#"{"routes":[],"applied_dns":{"local_resolver_ip":"100.108.255.254:53","search_domains":[]}}"#,
            r#"{"routes":[],"applied_dns":{"local_resolver_ip":"","search_domains":["example.com"]}}"#] {
            assert!(parse_applied_dns(bad).is_err());
            assert!(connector_route_set_applied_kind_json(bad, "initial").contains("route-set-invalid"));
        }
    }

    #[test]
    fn native_dns_apply_lifecycle_and_platform_changes() {
        let shared = ConnectorShared::new(false, None);
        let _ = shared.dns_supply.set(Arc::new(crate::socket_supply::SocketSupply::new()));
        let mut map = native_dns_map();
        assert!(!ShellNetworkConfig::from_map_gated(&map, false, false).local_dns.local_resolver_ready);
        native_dns_apply(&shared, map.clone());
        let local = shared.lock().net_config.as_ref().unwrap().local_dns.clone();
        assert!(local.local_resolver_ready, "worker is ready even before any TUN/feed");
        assert_eq!(local.local_resolver_ip, "100.100.255.254");
        assert_eq!(local.search_domains, vec!["xn--bcher-kva.example."]);
        assert_eq!((local.custom_zone_count, local.record_count, local.nameserver_group_count), (1, 1, 1));
        let exported = shared.network_config_json();
        crate::config::parse_document(&exported).unwrap();
        for field in ["\"port\":853", "\"local_resolver_ip\":\"100.100.255.254\"", "\"local_resolver_ready\":true", "\"search_domains\":[\"xn--bcher-kva.example.\"]", "\"custom_zone_count\":1", "\"record_count\":1", "\"nameserver_group_count\":1"] {
            assert!(exported.contains(field), "missing DNS field {field}: {exported}");
        }
        let handle = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        assert_eq!(native_dns_query(&handle, &local.local_resolver_ip, 1, "host.bücher.example").answers()[0].data().to_string(), "192.0.2.1");
        let routes = shared.lock().net_config.as_ref().unwrap().routes.iter().map(|r| r.network.clone()).collect();
        shared.ack_applied_platform_set(routes, Some(local.platform_key()), RouteAckKind::Initial, 0);
        map.serial += 1;
        map.dns.as_mut().unwrap().custom_zones[0].records[0].r_data = "192.0.2.2".into();
        map.dns.as_mut().unwrap().name_server_groups[0].name_servers[1].port = 5353;
        native_dns_apply(&shared, map.clone());
        assert!(Arc::ptr_eq(&handle, &shared.dns.lock_poison().runtime.as_ref().unwrap().handle()));
        assert_eq!(native_dns_query(&handle, &local.local_resolver_ip, 2, "host.bücher.example").answers()[0].data().to_string(), "192.0.2.2");
        shared.refresh_net_gate_at(&WgPeerRegistry::new(), 1);
        assert!(!shared.lock().recreate.required);
        map.serial += 1;
        map.dns.as_mut().unwrap().custom_zones[0].search_domain_disabled = true;
        native_dns_apply(&shared, map.clone());
        shared.refresh_net_gate_at(&WgPeerRegistry::new(), 2);
        assert!(shared.lock().recreate.required);
        let recreated_dns = shared.lock().net_config.as_ref().unwrap().local_dns.platform_key();
        shared.ack_applied_platform_set(vec!["172.16.0.0/12".into()], Some(recreated_dns), RouteAckKind::Auto, 2);
        shared.refresh_net_gate_at(&WgPeerRegistry::new(), 3);
        assert!(!shared.lock().recreate.required);
        assert_eq!(shared.lock().recreate.count, 1);
        map.serial += 1;
        map.peer.as_mut().unwrap().address = Some("100.101.1.2/16".into());
        native_dns_apply(&shared, map.clone());
        assert!(!handle.stats().running, "replaced worker has joined");
        shared.refresh_net_gate_at(&WgPeerRegistry::new(), RECREATE_COOLDOWN_MS + 3);
        assert!(shared.lock().recreate.required);
        let active = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        shared.stop_dns();
        assert!(!active.stats().running);
        assert!(shared.dns.lock_poison().runtime.is_none());
        native_dns_apply(&shared, map);
        assert!(shared.dns.lock_poison().runtime.as_ref().unwrap().handle().stats().running);
        shared.stop_dns();
    }

    #[test]
    fn native_dns_map_before_tun_and_restart_attach_the_owned_worker() {
        use std::os::{fd::AsRawFd, unix::net::UnixDatagram};
        use crate::wg_device::{WgDeviceConfig, WgDeviceFeed};
        fn tun_query(feed: &WgDeviceFeed, os: &UnixDatagram, id: u16) {
            os.send(&native_dns_frame("100.100.255.254", id, "host.bücher.example")).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                feed.with_device(|device| {
                    device.service_tun(crate::sys::mono_ms());
                    device.service_dns_tx();
                }).unwrap();
                let mut frame = [0; 2048];
                match os.recv(&mut frame) {
                    Ok(n) => {
                        let ip = smoltcp::wire::Ipv4Packet::new_checked(&frame[..n]).unwrap();
                        let udp = smoltcp::wire::UdpPacket::new_checked(ip.payload()).unwrap();
                        let reply = hickory_proto::op::Message::from_vec(udp.payload()).unwrap();
                        assert_eq!(reply.id(), id);
                        assert_eq!(reply.answers()[0].data().to_string(), "192.0.2.1");
                        return;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("TUN query: {error}"),
                }
                assert!(std::time::Instant::now() < until, "TUN DNS response deadline");
                WgDeviceFeed::pump_wait(&feed.pump_wait_plan(crate::sys::mono_ms(), false));
            }
        }
        let shared = ConnectorShared::new(false, None);
        let _ = shared.dns_supply.set(Arc::new(crate::socket_supply::SocketSupply::new()));
        let feed = Arc::new(WgDeviceFeed::new(WgDeviceConfig::new(base64::engine::general_purpose::STANDARD.encode([7; 32]))));
        let _ = shared.dns_feed.set(feed.clone());
        let map = native_dns_map();
        native_dns_apply(&shared, map.clone());
        let handle = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        let pending = feed.pump_wait_plan(0, false);
        assert!(pending.tun_fd.is_none());
        let wg = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        wg.set_nonblocking(true).unwrap();
        let (tun, os) = UnixDatagram::pair().unwrap();
        tun.set_nonblocking(true).unwrap();
        os.set_nonblocking(true).unwrap();
        feed.feed_wg_socket(wg.as_raw_fd()).unwrap();
        feed.feed_tun(tun.as_raw_fd()).unwrap();
        assert!(Arc::ptr_eq(feed.pump_wait_plan(0, false).dns_handle.as_ref().unwrap(), &handle));
        tun_query(&feed, &os, 30);
        let socket = feed.socket_fd();
        feed.release_tun().unwrap();
        let (next_tun, next_os) = UnixDatagram::pair().unwrap();
        next_tun.set_nonblocking(true).unwrap();
        next_os.set_nonblocking(true).unwrap();
        feed.feed_tun(next_tun.as_raw_fd()).unwrap();
        assert_eq!(feed.socket_fd(), socket);
        tun_query(&feed, &next_os, 31);
        shared.set_running(false);
        assert!(!handle.stats().running);
        assert!(feed.pump_wait_plan(0, false).dns_handle.is_none());
        feed.clear();
        native_dns_apply(&shared, map);
        let restarted = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        assert!(!Arc::ptr_eq(&handle, &restarted));
        feed.feed_wg_socket(wg.as_raw_fd()).unwrap();
        feed.feed_tun(next_tun.as_raw_fd()).unwrap();
        assert!(Arc::ptr_eq(feed.pump_wait_plan(0, false).dns_handle.as_ref().unwrap(), &restarted));
        tun_query(&feed, &next_os, 32);
        shared.set_running(false);
        assert!(!restarted.stats().running);
        feed.clear();
    }

    #[test]
    fn native_dns_upstream_only_update_changes_real_queries_without_recreate() {
        let shared = ConnectorShared::new(false, None);
        let _ = shared.dns_supply.set(Arc::new(crate::socket_supply::SocketSupply::new()));
        let mut map = native_dns_map();
        let mut mocks = Vec::new();
        let mut ports = Vec::new();
        for code in [0u8, 3] {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            ports.push(socket.local_addr().unwrap().port());
            mocks.push(std::thread::spawn(move || {
                socket.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
                let mut wire = [0; 2048];
                let (n, peer) = socket.recv_from(&mut wire).unwrap();
                wire[2] = 0x81;
                wire[3] = 0x80 | code;
                socket.send_to(&wire[..n], peer).unwrap();
            }));
        }
        let group = &mut map.dns.as_mut().unwrap().name_server_groups[0];
        group.primary = true;
        group.domains.clear();
        group.search_domains_enabled = false;
        group.name_servers = vec![crate::network_map::NameServer { ip: "127.0.0.1".into(), ns_type: 1, port: ports[0] }];
        native_dns_apply(&shared, map.clone());
        let handle = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        let routes = shared.lock().net_config.as_ref().unwrap().routes.iter().map(|r| r.network.clone()).collect();
        let applied_dns = shared.lock().net_config.as_ref().unwrap().local_dns.platform_key();
        shared.ack_applied_platform_set(routes, Some(applied_dns), RouteAckKind::Initial, 0);
        assert_eq!(native_dns_query(&handle, "100.100.255.254", 10, "remote.example").response_code(), hickory_proto::op::ResponseCode::NoError);
        map.serial += 1;
        map.dns.as_mut().unwrap().name_server_groups[0].name_servers[0].port = ports[1];
        native_dns_apply(&shared, map);
        shared.refresh_net_gate_at(&WgPeerRegistry::new(), 1);
        assert!(!shared.lock().recreate.required);
        assert_eq!(shared.lock().recreate.count, 0);
        assert!(Arc::ptr_eq(&handle, &shared.dns.lock_poison().runtime.as_ref().unwrap().handle()));
        assert_eq!(native_dns_query(&handle, "100.100.255.254", 11, "remote.example").response_code(), hickory_proto::op::ResponseCode::NXDomain);
        for mock in mocks { mock.join().unwrap(); }
        shared.stop_dns();
        assert!(!handle.stats().running);
    }

    #[test]
    fn native_dns_disabled_uses_current_physical_servers_from_same_supply() {
        let shared = ConnectorShared::new(false, None);
        let supply = Arc::new(crate::socket_supply::SocketSupply::new());
        let _ = shared.dns_supply.set(supply.clone());
        let mut map = native_dns_map();
        native_dns_apply(&shared, map.clone());
        let handle = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        map.serial += 1;
        map.dns.as_mut().unwrap().service_enable = false;
        map.dns.as_mut().unwrap().name_server_groups.clear();
        native_dns_apply(&shared, map);
        // Distinct loopback servers prove fallback reads the current physical
        // list while the permanent service still answers configured local RRs.
        assert_eq!(native_dns_query(&handle, "100.100.255.254", 55, "host.bücher.example").answers().len(), 1);
        for (last, code) in [(56u8, 0u8), (57, 3)] {
            let physical = std::net::Ipv4Addr::new(127, 89, 53, last);
            let server = std::net::UdpSocket::bind((physical, 53)).unwrap();
            let mock = std::thread::spawn(move || {
                server.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
                let mut wire = [0; 2048];
                let (n, peer) = server.recv_from(&mut wire).unwrap();
                wire[2] = 0x81;
                wire[3] = 0x80 | code;
                server.send_to(&wire[..n], peer).unwrap();
            });
            supply.set_dns_servers(vec![physical]);
            let reply = native_dns_supplied_query(&handle, "100.100.255.254", last as u16, "remote.example", Some(&supply));
            assert!(reply.answers().is_empty());
            assert_eq!(u16::from(reply.response_code()), code as u16);
            mock.join().unwrap();
        }
        assert!(handle.stats().running);
        assert_eq!(handle.stats().queries, 3);
        shared.stop_dns();
        assert!(!handle.stats().running);
    }

    #[test]
    fn native_dns_failed_start_preserves_ready_only_for_a_live_previous_worker() {
        let shared = ConnectorShared::new(false, None);
        let _ = shared.dns_supply.set(Arc::new(crate::socket_supply::SocketSupply::new()));
        let mut map = native_dns_map();
        // CIDR arithmetic succeeds, but the real transport rejects multicast.
        map.peer.as_mut().unwrap().address = Some("224.0.0.1/24".into());
        native_dns_apply(&shared, map.clone());
        assert!(!shared.lock().net_config.as_ref().unwrap().local_dns.local_resolver_ready);
        assert!(shared.dns.lock_poison().runtime.is_none());
        assert!(shared.dns.lock_poison().last_error.as_ref().unwrap().contains("runtime-start:InvalidInput"));
        map.serial += 1;
        map.peer.as_mut().unwrap().address = Some("100.100.1.2/16".into());
        native_dns_apply(&shared, map.clone());
        let handle = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        let ready = shared.lock().net_config.as_ref().unwrap().local_dns.clone();
        map.serial += 1;
        map.peer.as_mut().unwrap().address = Some("invalid-cidr".into());
        native_dns_apply(&shared, map.clone());
        assert_eq!(shared.lock().net_config.as_ref().unwrap().local_dns, ready);
        assert!(shared.dns.lock_poison().last_error.as_ref().unwrap().contains("resolver-ip-invalid-cidr"));
        assert_eq!(native_dns_query(&handle, &ready.local_resolver_ip, 39, "host.bücher.example").answers().len(), 1);
        map.serial += 1;
        map.peer.as_mut().unwrap().address = Some("224.0.0.1/24".into());
        native_dns_apply(&shared, map);
        assert_eq!(shared.lock().net_config.as_ref().unwrap().local_dns, ready);
        assert_eq!(native_dns_query(&handle, &ready.local_resolver_ip, 40, "host.bücher.example").answers().len(), 1);
        assert!(shared.dns.lock_poison().last_error.as_ref().unwrap().contains("runtime-start:InvalidInput"));
        shared.set_running(false);
        assert!(!handle.stats().running);
        assert!(!shared.lock().net_config.as_ref().unwrap().local_dns.local_resolver_ready);
    }

    #[test]
    fn native_dns_invalid_old_empty_disabled_and_absent_updates() {
        let shared = ConnectorShared::new(false, None);
        let _ = shared.dns_supply.set(Arc::new(crate::socket_supply::SocketSupply::new()));
        let mut map = native_dns_map();
        native_dns_apply(&shared, map.clone());
        let handle = shared.dns.lock_poison().runtime.as_ref().unwrap().handle();
        let original = shared.lock().net_config.as_ref().unwrap().local_dns.clone();
        map.serial += 1;
        let mut bad = map.dns.as_ref().unwrap().custom_zones[0].records[0].clone();
        bad.r_data = "invalid".into();
        map.dns.as_mut().unwrap().custom_zones[0].records.push(bad);
        map.dns.as_mut().unwrap().custom_zones[0].records[0].r_data = "192.0.2.2".into();
        native_dns_apply(&shared, map.clone());
        assert_eq!(shared.lock().net_config.as_ref().unwrap().local_dns, original);
        assert!(handle.stats().running);
        let status = shared.dns.lock_poison().status_json();
        assert!(status.contains("\"last_error\":null"));
        assert!(!status.contains("bücher") && !status.contains("192.0.2.1") && !status.contains("invalid"));
        crate::config::parse_document(&status).unwrap();
        assert_eq!(native_dns_query(&handle, &original.local_resolver_ip, 20, "host.bücher.example").answers()[0].data().to_string(), "192.0.2.2");
        shared.apply_update(&WgPeerRegistry::new(), &NoopHost,
            &SyncUpdate { session_deadline_unix: None, netbird_config: None, network_map: None,
                certificate_challenge: None });
        assert_eq!(shared.lock().net_config.as_ref().unwrap().local_dns, original);
        let mut old = native_dns_map();
        old.serial = 1;
        old.dns = None;
        native_dns_apply(&shared, old);
        assert_eq!(shared.lock().net_config.as_ref().unwrap().local_dns, original);
        map.serial += 1;
        map.dns.as_mut().unwrap().service_enable = false;
        native_dns_apply(&shared, map.clone());
        let disabled = shared.lock().net_config.as_ref().unwrap().local_dns.clone();
        assert!(disabled.local_resolver_ready);
        assert_eq!((disabled.record_count, disabled.custom_zone_count, disabled.nameserver_group_count), (1, 1, 1));
        assert_eq!(disabled.search_domains, original.search_domains);
        assert!(!shared.lock().net_config.as_ref().unwrap().dns_service_enable);
        assert!(shared.dns.lock_poison().last_error.is_none());
        assert_eq!(native_dns_query(&handle, &original.local_resolver_ip, 21, "host.bücher.example").answers()[0].data().to_string(), "192.0.2.2");
        assert!(Arc::ptr_eq(&handle, &shared.dns.lock_poison().runtime.as_ref().unwrap().handle()));
        map.serial += 1;
        let mut restored = native_dns_map();
        restored.serial = map.serial;
        native_dns_apply(&shared, restored);
        assert_eq!(native_dns_query(&handle, &original.local_resolver_ip, 22, "host.bücher.example").answers().len(), 1);
        map.serial += 1;
        map.dns = Some(crate::network_map::DnsConfig {
            service_enable: false, custom_zones: vec![], name_server_groups: vec![],
        });
        native_dns_apply(&shared, map.clone());
        let empty = shared.lock().net_config.as_ref().unwrap().local_dns.clone();
        assert!(empty.local_resolver_ready);
        assert_eq!((empty.record_count, empty.custom_zone_count, empty.nameserver_group_count), (0, 0, 0));
        assert!(empty.search_domains.is_empty());
        assert!(native_dns_query(&handle, &original.local_resolver_ip, 24, "host.bücher.example").answers().is_empty());
        map.serial += 1;
        map.dns = native_dns_map().dns;
        native_dns_apply(&shared, map.clone());
        assert_eq!(native_dns_query(&handle, &original.local_resolver_ip, 25, "host.bücher.example").answers().len(), 1);
        map.serial += 1;
        map.peer = None;
        map.dns = None;
        native_dns_apply(&shared, map);
        assert_eq!(shared.lock().net_config.as_ref().unwrap().local_dns.record_count, 0);
        assert!(native_dns_query(&handle, &original.local_resolver_ip, 23, "host.bücher.example").answers().is_empty());
        assert!(handle.stats().running);
        shared.stop_dns();
        assert!(!handle.stats().running);
    }

    fn shell_test_map() -> NetworkMap {
        use crate::network_map::{DnsConfig, ManagedRoute, NameServer, NameServerGroup, PeerInfo, PeerSelfConfig};
        NetworkMap {
            serial: 42,
            peer: Some(PeerSelfConfig {
                address: Some("10.64.0.7".into()),
                interface_dns: Some("100.100.0.1".into()),
                fqdn: Some("me.netbird.cloud".into()),
                mtu: Some(1380),
                routing_peer_dns_resolution_enabled: true,
                lazy_connection_enabled: false,
            }),
            peers: vec![
                PeerInfo {
                    wg_pub_key: "UEVFUjA=".into(),
                    allowed_ips: vec![
                        config::Route { addr: [10, 30, 30, 1], prefix_len: 32 },
                        config::Route { addr: [192, 168, 7, 0], prefix_len: 24 },
                    ],
                    fqdn: Some("peer-a.netbird.cloud".into()),
                },
                PeerInfo {
                    wg_pub_key: "UEVFUjE=".into(),
                    allowed_ips: vec![],
                    fqdn: None,
                },
            ],
            peers_is_empty: false,
            offline_peers: vec![PeerInfo {
                wg_pub_key: "T0ZGTElORQ==".into(),
                allowed_ips: vec![config::Route { addr: [10, 9, 9, 9], prefix_len: 32 }],
                fqdn: None,
            }],
            routes: vec![
                ManagedRoute {
                    id: "r-default".into(),
                    network: config::Route { addr: [0, 0, 0, 0], prefix_len: 0 },
                    domains: vec![],
                    net_id: "net-d".into(),
                    network_type: 1,
                    peer: "relay".into(),
                    metric: 9999,
                    masquerade: false,
                    keep_route: false,
                    skip_auto_apply: false,
                },
                ManagedRoute {
                    id: "r-1".into(),
                    network: config::Route { addr: [172, 16, 0, 0], prefix_len: 12 },
                    domains: vec![],
                    net_id: "net-1".into(),
                    network_type: 1,
                    peer: "relay".into(),
                    metric: 10,
                    masquerade: false,
                    keep_route: false,
                    skip_auto_apply: false,
                },
            ],
            skipped_routes: vec![],
            dns: Some(DnsConfig {
                service_enable: true,
                custom_zones: vec![],
                name_server_groups: vec![
                    NameServerGroup {
                        name_servers: vec![
                            NameServer { ip: "1.1.1.1".into(), ns_type: 0, port: 53 },
                            NameServer { ip: "8.8.8.8".into(), ns_type: 1, port: 853 },
                        ],
                        primary: true,
                        domains: vec![],
                        search_domains_enabled: false,
                    },
                    // same resolver again: deduplicated in the snapshot
                    NameServerGroup {
                        name_servers: vec![NameServer { ip: "1.1.1.1".into(), ns_type: 0, port: 53 }],
                        primary: false,
                        domains: vec![],
                        search_domains_enabled: false,
                    },
                ],
            }),
        }
    }

    #[test]
    fn shell_address_strips_the_cidr_suffix_and_uses_its_prefix() {
        // Device-verified 2026-09-13 (device run 1): management delivers the
        // peer's own address as "ip/prefix" ("100.106.188.170/16"). Handing
        // that raw string to the shell made the platform reject the WHOLE
        // VpnConfig (NETMANAGER_EXT "invalid ip address" / "ParseAddress
        // failed", code 401 "Parameter error"), and the previous hardcoded
        // prefix produced a /32 host route for a /16 overlay. Both halves are
        // pinned here.
        let mut map = shell_test_map();
        if let Some(peer) = map.peer.as_mut() {
            peer.address = Some("100.106.188.170/16".into());
        }
        let snap = ShellNetworkConfig::from_map_gated(&map, false, false);
        assert_eq!(snap.address.as_deref(), Some("100.106.188.170"));
        assert_eq!(snap.address_prefix_len, Some(16));

        // A bare address (no suffix) keeps the host /32 default.
        if let Some(peer) = map.peer.as_mut() {
            peer.address = Some("100.106.188.170".into());
        }
        let bare = ShellNetworkConfig::from_map_gated(&map, false, false);
        assert_eq!(bare.address.as_deref(), Some("100.106.188.170"));
        assert_eq!(bare.address_prefix_len, Some(32));

        // IPv6 / unparseable: not handed to the shell at all.
        if let Some(peer) = map.peer.as_mut() {
            peer.address = Some("fd00::1/128".into());
        }
        let v6 = ShellNetworkConfig::from_map_gated(&map, false, false);
        assert_eq!(v6.address, None);
        assert_eq!(v6.address_prefix_len, None);
    }

    // 2026-10-12 upstream MTU alignment: the announced `PeerConfig.mtu`
    // (`client/internal/connect.go:740` selectMTU's second input) reaches the
    // shell ONLY inside this platform's `VpnConfig.mtu` envelope — an
    // out-of-envelope announcement is not the shell-applicable subset and must
    // not travel (the platform rejects the whole VpnConfig outside [576,1500],
    // device-verified create-401 on 2026-09-15).
    #[test]
    fn announced_mtu_is_exported_only_inside_the_platform_envelope() {
        let with_mtu = |mtu: i32| {
            let mut map = shell_test_map();
            if let Some(peer) = map.peer.as_mut() {
                peer.mtu = Some(mtu);
            }
            ShellNetworkConfig::from_map_gated(&map, false, false)
        };

        // usable announcements travel verbatim
        assert_eq!(with_mtu(1380).mtu, Some(1380));
        assert_eq!(with_mtu(576).mtu, Some(576));
        assert_eq!(with_mtu(1500).mtu, Some(1500));

        // outside the envelope: not exported (the shell keeps the default)
        assert_eq!(with_mtu(575).mtu, None);
        assert_eq!(with_mtu(1501).mtu, None);
        assert_eq!(with_mtu(8192).mtu, None);
        assert_eq!(with_mtu(-1).mtu, None);
        assert_eq!(with_mtu(0).mtu, None);

        // unset: the official server's normal answer (`toPeerConfig` leaves the
        // field 0) — nothing announced, nothing exported
        let mut unset = shell_test_map();
        if let Some(peer) = unset.peer.as_mut() {
            peer.mtu = None;
        }
        let snap = ShellNetworkConfig::from_map_gated(&unset, false, false);
        assert_eq!(snap.mtu, None);
        assert!(snap.to_json().ends_with(",\"mtu\":null}"), "{}", snap.to_json());
    }

    // N2-H I2: this contract test had LOST its `#[test]` attribute in
    // d9346c3 (dead since then — the shape assertions below never ran);
    // restored here because this increment extends exactly this contract.
    #[test]
    fn shell_network_config_snapshot_and_json_contract() {
        // N3-7 default: the WG data plane is NOT ready (registry), so the
        // managed default route is HELD — not exported for install.
        let snap = ShellNetworkConfig::from_map_gated(&shell_test_map(), false, false);
        assert_eq!(snap.serial, 42);
        assert_eq!(snap.address.as_deref(), Some("10.64.0.7"));
        assert_eq!(snap.address_prefix_len, Some(32));
        assert_eq!(snap.interface_dns.as_deref(), Some("100.100.0.1"));
        // default route HELD: absent from the exported routes, with reason
        assert!(!snap.default_route_allowed);
        assert_eq!(snap.default_route_reason, "default-route-held:data-plane-not-ready");
        assert_eq!(
            snap.routes,
            vec![
                ShellRouteEntry { network: "172.16.0.0/12".into(), is_default: false },
            ]
        );
        // resolvers deduplicated across groups, management order kept
        assert_eq!(
            snap.dns_servers,
            vec![
                ShellDnsServer { ip: "1.1.1.1".into(), port: 53 },
                ShellDnsServer { ip: "8.8.8.8".into(), port: 853 },
            ]
        );
        assert!(snap.dns_service_enable);
        // peers = remote + offline, public key + allowed-ips count + fqdn
        assert_eq!(snap.peers.len(), 3);
        assert_eq!(snap.peers[0].pub_key_b64, "UEVFUjA=");
        assert_eq!(snap.peers[0].allowed_ips, 2);
        assert_eq!(
            snap.peers[0].vpn_addresses,
            vec!["10.30.30.1/32".to_string(), "192.168.7.0/24".to_string()]
        );
        assert_eq!(snap.peers[0].fqdn.as_deref(), Some("peer-a.netbird.cloud"));
        assert_eq!(snap.peers[1].fqdn, None);
        assert_eq!(snap.peers[2].pub_key_b64, "T0ZGTElORQ==");
        assert_eq!(snap.peers[2].allowed_ips, 1);
        // 2026-10-06 peer-online semantics: remote peers carry the
        // management-online verdict, offlinePeers do not
        assert!(snap.peers[0].mgmt_online && snap.peers[1].mgmt_online);
        assert!(!snap.peers[2].mgmt_online);
        // own fqdn (UI phase 1): the Home screen's domain line
        assert_eq!(snap.fqdn.as_deref(), Some("me.netbird.cloud"));

        let json = snap.to_json();
        for fragment in [
            "\"available\":true",
            "\"serial\":42",
            "\"address\":\"10.64.0.7\"",
            "\"address_prefix_len\":32",
            "\"interface_dns\":\"100.100.0.1\"",
            "{\"network\":\"172.16.0.0/12\",\"is_default\":false}",
            "\"service_enable\":true",
            "{\"ip\":\"1.1.1.1\",\"port\":53}",
            "{\"ip\":\"8.8.8.8\",\"port\":853}",
            "\"peer_count\":3",
            "{\"pub_key\":\"UEVFUjA=\",\"allowed_ips\":2,\
              \"vpn_addresses\":[\"10.30.30.1/32\",\"192.168.7.0/24\"],\"fqdn\":\"peer-a.netbird.cloud\",\
              \"mgmt_online\":true}",
            // a peer without fqdn renders an explicit null (never invented)
            "\"fqdn\":null",
            // the offline peer carries its management verdict verbatim
            "{\"pub_key\":\"T0ZGTElORQ==\",\"allowed_ips\":1,\
              \"vpn_addresses\":[\"10.9.9.9/32\"],\"fqdn\":null,\"mgmt_online\":false}",
            // N3-7 gate markers
            "\"default_route\":{\"allowed\":false,\"reason\":\"default-route-held:data-plane-not-ready\"}",
            // N2-H I2: the tail-appended stun section (nothing announced on a
            // from_map_gated snapshot = an honest empty array, never invented)
            "\"stuns\":[]",
            // 2026-10-12 upstream MTU alignment: the announced PeerConfig.mtu
            // (shell_test_map carries 1380) rides the tail verbatim
            "\"mtu\":1380",
        ] {
            assert!(json.contains(fragment), "missing {fragment} in {json}");
        }
        // N2-H I2 tail-append discipline + UI phase 1 + upstream MTU alignment:
        // the announced-MTU section is the NEW last field — every pre-existing
        // field keeps its order and shape (fqdn stays directly before it)
        assert!(
            json.ends_with(",\"stuns\":[],\"fqdn\":\"me.netbird.cloud\",\"mtu\":1380}"),
            "{json}"
        );
        // the held default route must NOT appear as an installable route
        assert!(
            !json.contains("{\"network\":\"0.0.0.0/0\""),
            "held default route leaked into routes: {json}"
        );
        // the strict crate reader must accept the document (JSON contract)
        assert!(matches!(config::parse_document(&json), Ok(Json::Obj(_))));
        // credential discipline: no private-key field of any kind
        assert!(!json.contains("private"), "{json}");
        assert!(!json.contains("setup"), "{json}");
    }

    // N3-7: default-route safety gate --------------------------------------

    #[test]
    fn default_route_gate_zero_peers_holds_even_with_ready_tunnel() {
        let (allowed, reason) =
            ShellNetworkConfig::default_route_decision(0, true, false);
        assert!(!allowed);
        assert_eq!(reason, "default-route-held:no-usable-peer");
    }

    #[test]
    fn default_route_gate_peers_without_tunnel_holds() {
        let (allowed, reason) =
            ShellNetworkConfig::default_route_decision(3, false, false);
        assert!(!allowed);
        assert_eq!(reason, "default-route-held:data-plane-not-ready");
    }

    #[test]
    fn default_route_gate_install_requires_peers_and_ready_tunnel() {
        let (allowed, reason) =
            ShellNetworkConfig::default_route_decision(2, true, false);
        assert!(allowed);
        assert_eq!(reason, "default-route-allowed:peers-registered-and-tunnel-ready");
    }

    #[test]
    fn default_route_gate_force_opt_in_overrides_and_warns() {
        // explicit dev opt-in installs even while the data plane is dead,
        // and the reason token names the black-hole risk
        let (allowed, reason) =
            ShellNetworkConfig::default_route_decision(0, false, true);
        assert!(allowed);
        assert_eq!(reason, "default-route-forced:debug-opt-in-black-hole-risk");
    }

    #[test]
    fn default_route_exported_only_when_gate_allows() {
        // ready tunnel + peers: the default route is exported for install
        let snap = ShellNetworkConfig::from_map_gated(&shell_test_map(), false, true);
        assert!(snap.default_route_allowed);
        assert!(snap.routes.contains(&ShellRouteEntry {
            network: "0.0.0.0/0".into(),
            is_default: true,
        }));
        let json = snap.to_json();
        assert!(
            json.contains("{\"network\":\"0.0.0.0/0\",\"is_default\":true}"),
            "{json}"
        );
        assert!(
            json.contains("\"default_route\":{\"allowed\":true,\"reason\":\"default-route-allowed:peers-registered-and-tunnel-ready\"}"),
            "{json}"
        );

        // forced opt-in installs the route with the warning token
        let forced = ShellNetworkConfig::from_map_gated(&shell_test_map(), true, false);
        assert!(forced.default_route_allowed);
        assert!(forced.routes.contains(&ShellRouteEntry {
            network: "0.0.0.0/0".into(),
            is_default: true,
        }));
        assert_eq!(
            forced.default_route_reason,
            "default-route-forced:debug-opt-in-black-hole-risk"
        );

        // no peers at all (empty map): held even with a ready tunnel
        let mut empty_map = shell_test_map();
        empty_map.peers.clear();
        empty_map.offline_peers.clear();
        let held = ShellNetworkConfig::from_map_gated(&empty_map, false, true);
        assert!(!held.default_route_allowed);
        assert_eq!(held.default_route_reason, "default-route-held:no-usable-peer");
        assert!(!held
            .routes
            .iter()
            .any(|r| r.network == "0.0.0.0/0"));
    }

    #[tokio::test]
    async fn login_signal_survives_configless_sync_into_first_shell_snapshot() {
        let shared = ConnectorShared::new(false, None);
        let (exchange, rx) = RealSignalExchange::new();
        let rt = Arc::new(SignalRuntime::new(
            SignalLinkMaterials {
                runtime: tokio::runtime::Handle::current(),
                transport: GrpcTransport::Plaintext,
                connect_timeout: Duration::from_secs(1),
                request_timeout: Duration::from_secs(1),
                keys: EnvelopeKeyPair::from_secret_bytes(&[7u8; 32]),
                sockets: Arc::new(ProtectedSocketFdSource::new_with_fd(-1).expect("empty source")),
                auth_key: None,
            },
            exchange,
            rx,
            shared.relay_ads.clone(),
            shared.relay_carrier.clone(),
        ));
        let _ = shared.signal.set(rt);
        let login = crate::grpc::proto::LoginResponse {
            netbird_config: Some(crate::grpc::proto::NetbirdConfig {
                signal: Some(crate::grpc::proto::HostConfig {
                    uri: "https://signal.example:443".into(),
                    protocol: 1,
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        shared.remember_login_signal(&login);
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let json = shared.network_config_json();
        assert!(json.contains("\"signal\":\"https://signal.example:443\""), "{json}");
    }

    #[test]
    fn network_config_unavailable_until_first_map_then_cleared_on_stop_shape() {
        let shared = ConnectorShared::new(false, None);
        assert_eq!(
            shared.network_config_json(),
            "{\"available\":false,\"reason\":\"no-network-map\"}"
        );
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let json = shared.network_config_json();
        assert!(json.contains("\"available\":true"), "{json}");
        assert!(json.contains("\"serial\":42"), "{json}");
        // an update WITHOUT a network map keeps the last snapshot (only the
        // receipt is recorded) — same as the deadline/counts handling
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate { session_deadline_unix: None, netbird_config: None, network_map: None,
                certificate_challenge: None },
        );
        assert!(shared.network_config_json().contains("\"serial\":42"));
        // the global export path answers no-network-map with no connector
        // (CONNECTOR slot untouched by the unit tests)
    }

    /// N2-H I2 (design §13.13): the announced `netbird_config.stuns[].uri`
    /// list reaches the shell in the document's TAIL, VERBATIM — the shell
    /// applies core's own parse to the same strings, so a `turn:` URI must
    /// arrive as-is (it is refused shell-side by name), never pre-filtered
    /// into a silent omission.
    #[test]
    fn network_config_tail_carries_the_announced_stun_uris_verbatim() {
        let shared = ConnectorShared::new(false, None);
        let announced = vec![
            "stun:stun.netbird.io:3478".to_string(),
            "stun:203.0.113.9".to_string(),
            "turn:turn.netbird.io:3478".to_string(),
            "not-a-uri".to_string(),
        ];
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: Some(crate::network_map::NetbirdServers {
                    stuns: announced.clone(),
                    ..Default::default()
                }),
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let json = shared.network_config_json();
        for uri in &announced {
            assert!(json.contains(&format!("{{\"uri\":\"{uri}\"}}")), "{uri} in {json}");
        }
        assert!(json.contains(&format!(
            "\"stuns\":[{{\"uri\":\"{}\"}},{{\"uri\":\"{}\"}},{{\"uri\":\"{}\"}},{{\"uri\":\"{}\"}}],\"fqdn\":\"me.netbird.cloud\",\"mtu\":1380}}",
            announced[0], announced[1], announced[2], announced[3]
        )), "announced order + tail position: {json}");
        assert!(matches!(config::parse_document(&json), Ok(Json::Obj(_))), "{json}");
        // every pre-existing field keeps its exact previous shape
        for fragment in [
            "\"available\":true",
            "\"serial\":42",
            "\"interface_dns\":\"100.100.0.1\"",
            "\"peer_count\":3",
            "\"default_route\":{\"allowed\":false,\"reason\":\"default-route-held:data-plane-not-ready\"}",
        ] {
            assert!(json.contains(fragment), "missing {fragment} in {json}");
        }

        // a config-less update keeps the last announcement visible (the same
        // rule `ConnectorShared::stuns()` follows: the orchestrator set is
        // only replaced by a config, so the shell must keep seeing it too)
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        assert!(shared.network_config_json().contains(&format!(
            "{{\"uri\":\"{}\"}}", announced[0]
        )));

        // an explicit empty announcement clears the list: the honest gap,
        // never a stale endpoint
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: Some(crate::network_map::NetbirdServers {
                    stuns: vec![],
                    ..Default::default()
                }),
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let cleared = shared.network_config_json();
        assert!(
            cleared.ends_with(",\"stuns\":[],\"fqdn\":\"me.netbird.cloud\",\"mtu\":1380}"),
            "{cleared}"
        );
        assert!(!cleared.contains("stun.netbird.io"), "{cleared}");
    }

    // N8: controlled recreate ------------------------------------------------

    /// Test seam with an injectable `tunnel_ready` (the data-plane readiness
    /// the gate + recreate state react to).
    struct FlipWg(std::sync::atomic::AtomicBool);
    impl FlipWg {
        fn new(ready: bool) -> FlipWg {
            FlipWg(std::sync::atomic::AtomicBool::new(ready))
        }
        fn set(&self, ready: bool) {
            self.0.store(ready, Ordering::Release);
        }
    }
    impl WgPeerApplier for FlipWg {
        fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
            Ok(())
        }
        fn clear(&self) {}
        fn tunnel_ready(&self) -> bool {
            self.0.load(Ordering::Acquire)
        }
    }

    /// Shared N8 fixture: a connector shared state with the shell_test_map
    /// applied (default route + 172.16.0.0/12) and the shell's INITIAL
    /// create() ACKed with the HELD route set (no 0.0.0.0/0).
    fn recreate_fixture(wg: &FlipWg, initial_ack_ms: u64) -> ConnectorShared {
        let shared = ConnectorShared::new(false, None);
        wg.set(false);
        shared.apply_update(
            wg,
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        // the shell applied the HELD set at create() (no default route) and
        // ACKed it (initial create, not a recreate)
        shared.ack_applied_route_set(vec!["172.16.0.0/12".to_string()], false, initial_ack_ms);
        shared
    }

    /// 闸翻转触发重建一次：HOLD→ALLOWED（真实握手完成由 tunnel_ready 模拟）
    /// 恰好产生一个 `required` 请求（级别信号，不重复计数），recreate ACK
    /// 后清除，且期望集合不变时不再触发第二次。
    #[test]
    fn recreate_required_raises_once_on_gate_open_and_clears_on_recreate_ack() {
        let wg = FlipWg::new(false);
        let shared = recreate_fixture(&wg, 10_000);
        let mut now = 10_100u64;

        // still HELD and applied==desired: nothing requested
        shared.refresh_net_gate_at(&wg, now);
        let rec = shared.lock().recreate.clone();
        assert!(!rec.required && rec.count == 0 && rec.reason == "none", "{rec:?}");

        // the data plane becomes REALLY ready (handshake done): the desired
        // set now contains 0.0.0.0/0 → ONE required request, count untouched
        wg.set(true);
        shared.refresh_net_gate_at(&wg, now + 100);
        let rec = shared.lock().recreate.clone();
        assert!(rec.required, "gate open must demand a recreate: {rec:?}");
        assert_eq!(rec.reason, "route-set-changed");
        assert_eq!(rec.count, 0, "requesting must not consume the budget");
        assert!(!rec.exhausted && !rec.cooling_down);

        // repeated reads keep the LEVEL (idempotent) — the shell acts once
        for i in 1..5 {
            shared.refresh_net_gate_at(&wg, now + 100 + i * 1000);
            let rec = shared.lock().recreate.clone();
            assert!(rec.required && rec.count == 0, "level must persist: {rec:?}");
        }

        // the shell rebuilds and ACKs the NEW applied set (with the default)
        shared.ack_applied_route_set(
            vec!["0.0.0.0/0".to_string(), "172.16.0.0/12".to_string()],
            true,
            now + 6_000,
        );
        let rec = shared.lock().recreate.clone();
        assert_eq!(rec.count, 1, "exactly one completed recreate");
        assert!(!rec.required);
        // desired == applied now: further refreshes never re-request
        for i in 1..5 {
            shared.refresh_net_gate_at(&wg, now + 6_000 + i * 1_000);
            let rec = shared.lock().recreate.clone();
            assert!(!rec.required && rec.reason == "none", "{rec:?}");
        }
        // ...and the snapshot's exported routes really contain the default
        let json = shared.network_config_json();
        assert!(json.contains("{\"network\":\"0.0.0.0/0\",\"is_default\":true}"), "{json}");
    }

    /// 不重复重建 + 有界：连续翻转受冷却窗与次数上限约束；预算耗尽后
    /// `required` 永不再置位（`limit-reached`），快照闸保持诚实。
    #[test]
    fn recreate_flap_is_bounded_by_cooldown_and_limit() {
        let wg = FlipWg::new(true);
        let shared = ConnectorShared::new(false, None);
        shared.apply_update(
            &wg,
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        // initial create applied the FULL (allowed) set
        shared.ack_applied_route_set(
            vec!["0.0.0.0/0".to_string(), "172.16.0.0/12".to_string()],
            false,
            1_000,
        );

        let full = vec!["0.0.0.0/0".to_string(), "172.16.0.0/12".to_string()];
        let held = vec!["172.16.0.0/12".to_string()];
        let mut t = 2_000u64;

        // flap 1: data plane dies → desired=held ≠ applied=full. No recreate
        // has completed yet → no cooldown anchor → requested immediately.
        wg.set(false);
        shared.refresh_net_gate_at(&wg, t);
        assert!(shared.lock().recreate.required);
        shared.ack_applied_route_set(held.clone(), true, t + 500);
        assert_eq!(shared.lock().recreate.count, 1);

        // flap 2 requested INSIDE the cooldown window: parked (cooling_down),
        // not required — the shell cannot be stormed
        wg.set(true);
        shared.refresh_net_gate_at(&wg, t + 500 + 1_000);
        let rec = shared.lock().recreate.clone();
        assert!(!rec.required && rec.cooling_down, "{rec:?}");
        // once the window has passed, the SAME divergence resurfaces
        shared.refresh_net_gate_at(&wg, t + 500 + RECREATE_COOLDOWN_MS + 1);
        let rec = shared.lock().recreate.clone();
        assert!(rec.required && !rec.cooling_down, "{rec:?}");
        shared.ack_applied_route_set(full.clone(), true, t + 500 + RECREATE_COOLDOWN_MS + 2);
        assert_eq!(shared.lock().recreate.count, 2);

        // flap 3: same cooldown shape, then the LAST budget unit is spent
        wg.set(false);
        shared.refresh_net_gate_at(&wg, t + 500 + RECREATE_COOLDOWN_MS + 3);
        assert!(!shared.lock().recreate.required, "inside cooldown");
        shared.refresh_net_gate_at(&wg, t + 1_000 + 2 * RECREATE_COOLDOWN_MS);
        assert!(shared.lock().recreate.required);
        shared.ack_applied_route_set(held.clone(), true, t + 1_000 + 2 * RECREATE_COOLDOWN_MS + 1);
        let rec = shared.lock().recreate.clone();
        assert_eq!(rec.count, RECREATE_MAX, "budget spent");
        assert!(rec.exhausted, "hitting the limit latches exhausted");

        // flap 4 (past exhaustion): the divergence exists but is NEVER
        // requested again — the churn is bounded by construction
        wg.set(true);
        shared.refresh_net_gate_at(&wg, t + 2_000 + 3 * RECREATE_COOLDOWN_MS);
        let rec = shared.lock().recreate.clone();
        assert!(!rec.required, "exhausted must never re-request: {rec:?}");
        assert_eq!(rec.reason, "limit-reached");
        assert_eq!(shared.lock().recreate.count, RECREATE_MAX);
    }

    /// 失败语义（Rust 半边）：重建途中喂入死 TUN fd 在 seam 边界被拒收，
    /// 设备保持旧 TUN 原样（无半状态）；ACK 校验拒绝空集合/坏形状。
    #[test]
    fn route_set_ack_rejects_bad_shapes_and_no_connector() {
        // no connector in the global slot (unit tests never start one)
        let json = connector_route_set_applied_json("{\"routes\":[\"0.0.0.0/0\"]}", true);
        assert_eq!(json, "{\"ok\":false,\"error\":\"no-connector\"}");

        // shape validation (pure parser). T0 e15ac: an EXPLICIT empty array is a
        // legal applied set now (see the dedicated test) — the missing key, bad
        // entry types and a non-object root stay loud errors, and the document is
        // validated BEFORE the connector lookup.
        assert!(parse_route_set("{\"routes\":[\"0.0.0.0/0\",\"10.0.0.0/8\"]}").is_ok());
        assert_eq!(parse_route_set("{\"routes\":[]}").expect("explicit empty"), Vec::<String>::new());
        assert!(parse_route_set("{\"routes\":[1,2]}").is_err(), "non-string rejected");
        assert!(parse_route_set("{}").is_err(), "missing field rejected");
        assert!(parse_route_set("[]").is_err(), "non-object rejected");
        assert_eq!(
            connector_route_set_applied_json("{\"routes\":[1,2]}", true),
            "{\"ok\":false,\"error\":\"route-set-invalid\"}",
            "a malformed document is refused even with no connector running"
        );
        assert_eq!(
            connector_route_set_applied_kind_json("{\"routes\":[\"0.0.0.0/0\"]}", "userish"),
            "{\"ok\":false,\"error\":\"kind-invalid\"}",
            "an unknown kind never falls back onto a budget-spending kind"
        );
        // the legacy 2-arg NAPI surface is preserved verbatim
        let _legacy: fn(&str, bool) -> String = connector_route_set_applied_json;
        let _kind: fn(&str, &str) -> String = connector_route_set_applied_kind_json;
    }

    // N5d: real signal link --------------------------------------------------

    #[test]
    fn signal_endpoint_derivation_rules() {
        // bare host:port (the wire shape, engine.go:1185) inherits the
        // management transport's security level
        let (ep, t) = derive_signal_endpoint(
            "signal.netbird.io:10000",
            &GrpcTransport::Tls(crate::grpc::GrpcTlsConfig::new(vec![b"CA".to_vec()])),
        )
        .expect("bare uri over tls mgmt");
        assert_eq!(ep, "https://signal.netbird.io:10000");
        assert!(matches!(t, GrpcTransport::Tls(_)));
        let (ep, t) =
            derive_signal_endpoint("sig.example:10000", &GrpcTransport::Plaintext).expect("bare");
        assert_eq!(ep, "http://sig.example:10000");
        assert_eq!(t, GrpcTransport::Plaintext);
        // explicit schemes are honored
        let (ep, t) = derive_signal_endpoint(
            "https://sig.example:10000",
            &GrpcTransport::Tls(crate::grpc::GrpcTlsConfig::new(vec![])),
        )
        .expect("explicit https");
        assert!(matches!(t, GrpcTransport::Tls(_)));
        assert_eq!(ep, "https://sig.example:10000");
        let (_ep, t) =
            derive_signal_endpoint("http://sig.example:10000", &GrpcTransport::Plaintext)
                .expect("explicit http");
        assert_eq!(t, GrpcTransport::Plaintext);
        // https uri over a plaintext management config → refused (no CA)
        assert!(derive_signal_endpoint("https://sig.example:10000", &GrpcTransport::Plaintext)
            .is_err());
        // empty variants refused
        assert!(derive_signal_endpoint("", &GrpcTransport::Plaintext).is_err());
        assert!(
            derive_signal_endpoint(
                "https://",
                &GrpcTransport::Tls(crate::grpc::GrpcTlsConfig::new(vec![]))
            )
            .is_err()
        );
    }

    /// 阻断 C（T0 评审 §3）：同一个中继地址在 Relay 与 Signal 两条 proof 线上
    /// 必须规范化成**逐字节相同**的 host —— 上游 `VerifyProof` 在查白名单之前
    /// 就要求 wire host 已规范化（`proof.go:62-69`），两条线签出不同的拼写会
    /// 让其中一条被真实服务器拒绝。
    #[test]
    fn relay_and_signal_sign_the_same_normalized_proof_host() {
        // 同一个地址：relay 侧从 `rels://` URL 取 host，signal 侧从 endpoint 取。
        let relay_url = crate::relay_client::RelayUrl::parse("rels://[2001:0db8:0:0:0:0:0:1]:443")
            .expect("relay url");
        let signal_endpoint = "https://[2001:0db8:0:0:0:0:0:1]:443";

        // The Relay side goes through the PRODUCTION entry point: the same
        // shared rule `build_auth_frame` signs with.
        let relay_host = crate::peer_auth::normalize_proof_host(relay_url.host())
            .expect("relay host normalizes");
        let signal_host =
            crate::signal::normalize_signal_hostname(signal_host_from_endpoint(signal_endpoint))
                .expect("signal host normalizes");
        assert_eq!(
            relay_host, signal_host,
            "the relay and signal proofs must sign the SAME host bytes"
        );
        assert_eq!(relay_host, "2001:db8::1", "expanded IPv6 takes its canonical form");

        // IPv4-mapped IPv6：两条线都必须落到纯 IPv4。
        assert_eq!(
            crate::peer_auth::normalize_proof_host("::ffff:10.0.0.1").expect("mapped"),
            "10.0.0.1"
        );
        assert_eq!(
            crate::signal::normalize_signal_hostname("::ffff:10.0.0.1").expect("mapped"),
            "10.0.0.1"
        );

        // 普通 DNS 名 + 尾点：两条线逐字节一致。
        let dns_relay = crate::relay_client::RelayUrl::parse("rels://Relay.Example.COM.:443")
            .expect("dns url");
        assert_eq!(
            crate::peer_auth::normalize_proof_host(dns_relay.host()).expect("dns"),
            crate::signal::normalize_signal_hostname("Relay.Example.COM.").expect("dns")
        );
    }

    /// L3: the proof hostname is the endpoint HOST (scheme/port/trailing dot
    /// stripped), exactly like upstream `signalHostname`
    /// (`shared/signal/client/auth.go:68-79`). Normalization (case, IP form)
    /// then happens once in [`crate::signal::SignalAuth::new`].
    #[test]
    fn signal_endpoint_host_strips_scheme_port_and_trailing_dot() {
        for (endpoint, host) in [
            ("https://signal.example.com:10000", "signal.example.com"),
            ("http://signal.example.com:10000", "signal.example.com"),
            ("https://Signal.Example.COM.:443", "Signal.Example.COM"),
            ("http://127.0.0.1:10000", "127.0.0.1"),
            ("http://[::1]:10000", "::1"),
            ("http://[2001:db8::1]:10000", "2001:db8::1"),
            ("signal.example.com:10000", "signal.example.com"),
            ("signal.example.com", "signal.example.com"),
        ] {
            assert_eq!(signal_host_from_endpoint(endpoint), host, "{endpoint}");
        }
        assert_eq!(
            signal_host_from_endpoint("https://signal.example.com"),
            "signal.example.com",
            "no explicit port"
        );
    }

    /// L3: the Signal auth material is built from the START-CONFIG identity
    /// key plus the runtime's latest token; the switch-OFF generation carries
    /// no key, hence no auth (legacy RPCs byte-for-byte unchanged). The token
    /// is still empty on most starts — Management pushes it later — so the
    /// handler must exist before the first token so the later appearance can
    /// re-register (upstream `UpdateAuthToken`, grpc.go:195-211).
    #[test]
    fn signal_auth_is_built_when_the_identity_key_exists() {
        const PEM: &str = "-----BEGIN PRIVATE KEY-----\n\
MC4CAQAwBQYDK2VwBCIEIJSWDxoTZOTorAHbdOWhC+l+61mlvXlESWKToBdA4Df1\n\
-----END PRIVATE KEY-----\n";
        let key = crate::peer_auth::PeerAuthKey::from_pkcs8(PEM.as_bytes()).expect("key");
        let token = vec![7u8; 141];
        let auth = signal_auth_for_link(Some(&key), &token, "https://Signal.Example.COM.:10000")
            .expect("valid host")
            .expect("auth material");
        assert_eq!(auth.hostname(), "signal.example.com");

        // Empty token still builds the handler (no metadata is emitted until
        // a token arrives; `SignalAuth::apply_metadata` is a no-op).
        let empty = signal_auth_for_link(Some(&key), &[], "https://signal.example.com:10000")
            .expect("valid host")
            .expect("auth material exists before the first token");
        assert_eq!(empty.hostname(), "signal.example.com");

        // switch OFF (no key) ⇒ no auth at all.
        assert!(
            signal_auth_for_link(None, &token, "https://signal.example.com:10000")
                .expect("no key is not an error")
                .is_none()
        );

        // IDN host: converted to its punycode A-label (upstream
        // `NormalizeHostname`, proof.go:86-107) — same rule as Relay.
        let idn = signal_auth_for_link(Some(&key), &token, "https://bücher.example:10000")
            .expect("IDN host is valid")
            .expect("auth material");
        assert_eq!(idn.hostname(), "xn--bcher-kva.example");
    }

    #[test]
    fn signal_feed_requires_connector_source_and_addr() {
        // no connector at all (the CONNECTOR slot is untouched by unit tests)
        let json = connector_signal_socket_feed_json(3, "{\"connect_addr\":\"127.0.0.1:1\"}");
        assert_eq!(json, "{\"ok\":false,\"error\":\"no-connector\"}");
        let json = connector_signal_socket_feed_json(-1, "{\"connect_addr\":\"127.0.0.1:1\"}");
        assert_eq!(json, "{\"ok\":false,\"error\":\"no-connector\"}");
    }

    /// L2: the bound `authToken` is handed to the signal configuration for L3
    /// to read (L2 does NOT inject any metadata). Gated by the switch: OFF
    /// never retains it.
    #[tokio::test]
    async fn sync_auth_token_reaches_signal_runtime_only_when_enabled() {
        fn runtime(shared: &Arc<ConnectorShared>) -> Arc<SignalRuntime> {
            let (exchange, rx) = RealSignalExchange::new();
            let rt = Arc::new(SignalRuntime::new(
                SignalLinkMaterials {
                    runtime: tokio::runtime::Handle::current(),
                    transport: GrpcTransport::Plaintext,
                    connect_timeout: Duration::from_secs(1),
                    request_timeout: Duration::from_secs(1),
                    keys: EnvelopeKeyPair::from_secret_bytes(&[9u8; 32]),
                    sockets: Arc::new(
                        ProtectedSocketFdSource::new_with_fd(-1).expect("empty tcp source"),
                    ),
                    auth_key: None,
                },
                exchange,
                rx,
                shared.relay_ads.clone(),
                shared.relay_carrier.clone(),
            ));
            let _ = shared.signal.set(rt.clone());
            rt
        }
        // A VALID shape is required since blocker B: 141 bytes with the bound
        // algorithm byte (algo=2). An ill-shaped blob is classified Invalid at
        // the shared entrance and is never retained
        // (`invalid_signal_auth_token_is_not_installed`).
        let mut token = vec![0x5Au8; crate::peer_auth::AUTH_TOKEN_SIZE];
        token[0] = crate::peer_auth::ALGO_ED25519;
        let update = || SyncUpdate {
            session_deadline_unix: None,
            netbird_config: Some(crate::network_map::NetbirdServers {
                auth_token: token.clone(),
                ..Default::default()
            }),
            network_map: None,
            certificate_challenge: None,
        };

        // switch ON: the token reaches the signal configuration verbatim
        let enabled = Arc::new(ConnectorShared::new_with_peer_auth(false, None, true));
        let rt_on = runtime(&enabled);
        enabled.apply_update(&WgPeerRegistry::new(), &NoopHost, &update());
        assert_eq!(*rt_on.auth_token.lock_poison(), token);
        // L2 injects nothing: no signal URI → the link is not registered
        assert!(!rt_on.exchange.is_registered());

        // switch OFF: the token is not retained (legacy path reads nothing)
        let disabled = Arc::new(ConnectorShared::new_with_peer_auth(false, None, false));
        let rt_off = runtime(&disabled);
        disabled.apply_update(&WgPeerRegistry::new(), &NoopHost, &update());
        assert!(
            rt_off.auth_token.lock_poison().is_empty(),
            "switch off must not retain the bound token"
        );
    }

    /// 阻断 B（T0 评审 §2）：凭据的三态分类与固定文案（只含长度，绝不含
    /// token 字节）。有效 = 能解析为 141B / algo=2 的 `BoundAuthToken`。
    #[test]
    fn signal_auth_token_classification_and_fixed_diagnostic() {
        let mut valid = vec![0u8; crate::peer_auth::AUTH_TOKEN_SIZE];
        valid[0] = crate::peer_auth::ALGO_ED25519;
        assert_eq!(classify_signal_auth_token(&valid), SignalTokenClass::Valid);

        // 空 = 缺失（纯 legacy：不发任何 auth metadata）
        assert_eq!(classify_signal_auth_token(&[]), SignalTokenClass::Missing);

        // 超长（旧实现在签名处 assert!/abort）、短、错算法 = 非法
        assert_eq!(
            classify_signal_auth_token(&vec![crate::peer_auth::ALGO_ED25519; 65_536]),
            SignalTokenClass::Invalid,
            "a token that cannot fit the u16 proof length field is invalid"
        );
        assert_eq!(
            classify_signal_auth_token(&valid[..140]),
            SignalTokenClass::Invalid,
            "a short blob is not a bound token"
        );
        let mut legacy_algo = valid.clone();
        legacy_algo[0] = 1; // the legacy HMAC algorithm byte, never a bound token
        assert_eq!(classify_signal_auth_token(&legacy_algo), SignalTokenClass::Invalid);

        // 固定文案：可恢复错误，只带长度。
        assert_eq!(
            signal_auth_invalid_line(65_536),
            "connector: signal auth token invalid (len=65536) — peer auth paused"
        );
        assert_eq!(
            signal_auth_invalid_line(140),
            "connector: signal auth token invalid (len=140) — peer auth paused"
        );
    }

    /// 阻断 B（T0 评审 §2）：非法形状的 `authToken` 在共同入口（login 与 sync
    /// 都走 `SignalRuntime::set_auth_token`）被分类为「非法」——不装 auth、
    /// 记固定文案的可恢复错误，且**不**悄悄当作 legacy 去拨：服务端 required
    /// 时会回 Auth{16}，走既有日志。合法形状的 token 正常安装。
    #[tokio::test]
    async fn invalid_signal_auth_token_is_not_installed() {
        let (exchange, rx) = RealSignalExchange::new();
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let rt = Arc::new(SignalRuntime::new(
            SignalLinkMaterials {
                runtime: tokio::runtime::Handle::current(),
                transport: GrpcTransport::Plaintext,
                connect_timeout: Duration::from_secs(1),
                request_timeout: Duration::from_secs(1),
                keys: EnvelopeKeyPair::from_secret_bytes(&[9u8; 32]),
                sockets: Arc::new(
                    ProtectedSocketFdSource::new_with_fd(-1).expect("empty tcp source"),
                ),
                auth_key: Some(key.clone()),
            },
            exchange,
            rx,
            Arc::new(Mutex::new(HashMap::new())),
            Arc::new(std::sync::OnceLock::new()),
        ));
        // The production wiring (`maybe_start` → `signal_auth_for_link`) creates
        // the handler BEFORE the first token so a later push can re-register.
        let auth = signal_auth_for_link(Some(&key), &[], "https://signal.example.com:10000")
            .expect("valid host")
            .expect("handler");
        *rt.auth.lock_poison() = Some(auth.clone());

        // 错算法（141B 但 algo≠2）：非法 ⇒ 不装、无 metadata。
        rt.set_auth_token(&vec![0xA5u8; crate::peer_auth::AUTH_TOKEN_SIZE]);
        assert!(
            rt.auth_token.lock_poison().is_empty(),
            "an ill-shaped token must not be retained as the signal credential"
        );
        let mut map = tonic::metadata::MetadataMap::new();
        auth.apply_metadata(&mut map, 1_700_000_000).expect("no token is not an error");
        assert!(map.is_empty(), "peer auth paused: no metadata is attached");

        // 超长 token 同样非法（阻断 B 的反例：旧实现在这里断言/abort）。
        rt.set_auth_token(&vec![0u8; 65_536]);
        assert!(rt.auth_token.lock_poison().is_empty(), "over-long token refused");

        // 合法形状（141B, algo=2）：安装并签发 4 个 metadata。
        let mut valid = vec![0x5Au8; crate::peer_auth::AUTH_TOKEN_SIZE];
        valid[0] = crate::peer_auth::ALGO_ED25519;
        rt.set_auth_token(&valid);
        assert_eq!(*rt.auth_token.lock_poison(), valid);
        let mut map = tonic::metadata::MetadataMap::new();
        auth.apply_metadata(&mut map, 1_700_000_000).expect("proof");
        assert_eq!(map.len(), 4, "exactly the 4 upstream auth metadata keys");

        // 合法 → 非法：撤销已装的凭据（不继续出示旧字节）。
        rt.set_auth_token(&vec![0u8; 140]);
        assert!(rt.auth_token.lock_poison().is_empty(), "short token refused");
        let mut map = tonic::metadata::MetadataMap::new();
        auth.apply_metadata(&mut map, 1_700_000_000).expect("no token is not an error");
        assert!(map.is_empty(), "the withdrawn token emits nothing");
    }

    /// N5d wiring through the REAL apply_update path: the sync-delivered
    /// `netbird_config.signal` URI + the shell-fed connect address arm the
    /// signal link; with an EMPTY protected source the initial dial fails
    /// CLOSED (Network class, `registered` stays false, ICE never armed),
    /// and the shell snapshot carries the URI for the shell to feed.
    #[tokio::test]
    async fn apply_update_arms_signal_link_and_dials_fail_closed_without_fds() {
        let shared = Arc::new(ConnectorShared::new(false, None));
        let orch = Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source")),
            signal: Arc::new(LoggingSignalExchange::default()),
            wg: Arc::new(WgPeerRegistry::new()),
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        })));
        let _ = shared.ice.set(orch.clone());

        // signal runtime with an EMPTY protected fd source: nothing dials,
        // nothing unprotected — fail-closed by construction
        let (exchange, rx) = RealSignalExchange::new();
        let rt = Arc::new(SignalRuntime::new(
            SignalLinkMaterials {
                runtime: tokio::runtime::Handle::current(),
                transport: GrpcTransport::Plaintext,
                connect_timeout: Duration::from_secs(1),
                request_timeout: Duration::from_secs(1),
                keys: EnvelopeKeyPair::from_secret_bytes(&[9u8; 32]),
                sockets: Arc::new(ProtectedSocketFdSource::new_with_fd(-1).expect("empty tcp source")),
                auth_key: None,
            },
            exchange.clone(),
            rx,
            shared.relay_ads.clone(),
            shared.relay_carrier.clone(),
        ));
        let _ = rt.orch.set(orch.clone());
        let _ = shared.signal.set(rt.clone());
        shared.set_running(true);

        // BEFORE the uri: no link, signal_ready false
        assert!(!orch.lock_poison().signal_ready());

        // sync WITHOUT signal uri → nothing starts
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: Some(crate::network_map::NetbirdServers {
                    stuns: vec![],
                    ..Default::default()
                }),
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        assert!(
            shared.network_config_json().contains("\"signal\":null"),
            "no uri announced yet: {}",
            shared.network_config_json()
        );
        assert!(!orch.lock_poison().signal_ready());

        // sync WITH the uri + a pre-set connect addr → the link starts and
        // the initial protected dial fails closed (no fds)
        rt.set_connect_addr(std::net::SocketAddr::from(([127, 0, 0, 1], 1)));
        shared.apply_update(
            &WgPeerRegistry::new(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: Some(crate::network_map::NetbirdServers {
                    stuns: vec![],
                    signal: Some("127.0.0.1:1".into()),
                    ..Default::default()
                }),
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let json = shared.network_config_json();
        assert!(
            json.contains("\"signal\":\"127.0.0.1:1\""),
            "uri must ride the shell snapshot: {json}"
        );
        assert!(json.contains("\"available\":true"), "{json}");
        // the link is running (worker spawned) and its dial fails CLOSED
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while rt.status().last_error != Some(ErrorClass::Network) {
            assert!(
                std::time::Instant::now() < deadline,
                "expected a fail-closed dial error (Network class), got {:?}",
                rt.status()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let st = rt.status();
        assert!(!st.registered, "no fds → never registered");
        assert_eq!(st.reconnects, 0, "initial dial failures are not reconnects");
        assert!(
            !orch.lock_poison().signal_ready(),
            "ICE must stay unarmed while signal is down"
        );
        // status surface: registered=false, class-only error
        let status_json = ConnectorStatus {
            running: true,
            state: ConnState::Connected,
            started_at_unix: None,
            last_update_unix: None,
            peer_count: 0,
            route_count: 0,
            reconnects: 0,
            last_error: None,
            deadline: SessionDeadline::Unknown,
            wg_apply_failed: false,
            wg_apply_errors: 0,
            logout_ok: None,
            terminal: false,
            ice: orch.lock_poison().summary(),
            signal: rt.status(),
            wg: crate::wg_device::WgDataplaneStatus::default(),
            recreate: RecreateStatus::default(),
            relay: RelayStatus::disabled(),
            peer_relays: None,
            ice_peers: None,
            ice_mux: None,
        }
        .to_json();
        assert!(
            status_json.contains("\"signal\":{\"registered\":false,\"reconnects\":0,\
                                  \"last_error\":{\"class\":\"network\",\"status\":0}}"),
            "{status_json}"
        );
        assert!(matches!(config::parse_document(&status_json), Ok(Json::Obj(_))));

        // stop tears the worker down and clears the registered flag
        rt.shutdown();
    }

    /// N7: the network-config default-route gate reflects LIVE data-plane
    /// readiness (the device-backed seam's `tunnel_ready`), not only the
    /// readiness captured at sync time. Readiness flipping between reads
    /// re-gates the snapshot: held ⇄ allowed, and the `0.0.0.0/0` route is
    /// exported / re-held accordingly (rebuilt from the ungated record).
    #[test]
    fn network_config_gate_refreshes_with_live_tunnel_ready() {
        struct FlipWg(AtomicBool);
        impl WgPeerApplier for FlipWg {
            fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
                Ok(())
            }
            fn clear(&self) {}
            fn tunnel_ready(&self) -> bool {
                self.0.load(Ordering::Acquire)
            }
        }
        let wg = Arc::new(FlipWg(AtomicBool::new(false)));
        let shared = ConnectorShared::new(false, None);

        // sync arrives while the data plane is down (the N7 production
        // shape: feeds/handshakes complete after create()): HELD
        shared.apply_update(
            wg.as_ref(),
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let held = shared.network_config_json();
        assert!(
            held.contains("\"default_route\":{\"allowed\":false,\"reason\":\
                           \"default-route-held:data-plane-not-ready\"}"),
            "{held}"
        );
        assert!(!held.contains("{\"network\":\"0.0.0.0/0\""), "{held}");

        // the WG session comes up between syncs: the next read re-gates
        wg.0.store(true, Ordering::Release);
        shared.refresh_net_gate(wg.as_ref());
        let allowed = shared.network_config_json();
        assert!(
            allowed.contains(
                "\"default_route\":{\"allowed\":true,\"reason\":\
                 \"default-route-allowed:peers-registered-and-tunnel-ready\"}"
            ),
            "{allowed}"
        );
        assert!(
            allowed.contains("{\"network\":\"0.0.0.0/0\",\"is_default\":true}"),
            "allowed default route must be exported: {allowed}"
        );
        // non-default routes survive the rebuild unchanged
        assert!(
            allowed.contains("{\"network\":\"172.16.0.0/12\",\"is_default\":false}"),
            "{allowed}"
        );

        // and it flips back when readiness is lost (session expiry shape)
        wg.0.store(false, Ordering::Release);
        shared.refresh_net_gate(wg.as_ref());
        let held_again = shared.network_config_json();
        assert!(
            held_again.contains("\"default_route\":{\"allowed\":false"),
            "{held_again}"
        );
        assert!(!held_again.contains("{\"network\":\"0.0.0.0/0\""), "{held_again}");
    }

    // -----------------------------------------------------------------------
    // N13-D1: relay connector integration
    // -----------------------------------------------------------------------

    /// The T0 Q3 two-path readiness matrix (pure, exact):
    /// (a) relay Ready only → ready; (b) ICE nominated → ready (unchanged);
    /// (c) ICE Failed AND relay not ready → NOT ready (never silently
    /// reachable); the WG session itself stays mandatory in every branch.
    #[test]
    fn relay_two_path_readiness_matrix() {
        assert!(two_path_readiness(true, false, true), "(a) relay Ready only");
        assert!(two_path_readiness(true, true, false), "(b) ICE nominated only");
        assert!(
            !two_path_readiness(true, false, false),
            "(c) ICE Failed + no relay must NOT be ready"
        );
        assert!(two_path_readiness(true, true, true), "both carriers");
        // no live WG session → never ready, whatever the carriers say
        assert!(!two_path_readiness(false, true, true));
        assert!(!two_path_readiness(false, false, true));
    }

    /// `relay_enabled` defaults FALSE (hard requirement) and parses as a
    /// bool; the relay TLS material comes from the SAME injected ca_pem as
    /// management (Tls transport → rustls connector), while a plaintext
    /// transport carries no root at all (rels:// then fails closed).
    #[test]
    fn relay_config_defaults_and_tls_material_mapping() {
        let base = format!(
            "{{\"management_url\":\"https://mgmt.example:443\",\"ca_pem\":[\"-----BEGIN CERTIFICATE-----\\nX\\n-----END CERTIFICATE-----\"],\"private_key\":\"{}\"}}",
            test_private_key_b64(3)
        );
        let cfg = ConnectorConfig::from_json(&base).expect("https config");
        assert!(!cfg.relay_enabled, "relay_enabled must DEFAULT false");
        assert!(matches!(cfg.transport, GrpcTransport::Tls(_)));

        let opted = ConnectorConfig::from_json(&format!(
            "{{\"management_url\":\"http://127.0.0.1:8012\",\"private_key\":\"{}\",\"relay_enabled\":true}}",
            test_private_key_b64(3)
        ))
        .expect("opted config");
        assert!(opted.relay_enabled);

        let bad = format!(
            "{{\"management_url\":\"http://x:1\",\"private_key\":\"{}\",\"relay_enabled\":\"yes\"}}",
            test_private_key_b64(3)
        );
        let err = ConnectorConfig::from_json(&bad).unwrap_err();
        assert!(matches!(err, ConfigError::Field { field: "relay_enabled", .. }), "{err}");

        // TLS material mapping: a usable root set → the rustls connector;
        // garbage PEM / plaintext transport → None (rels:// then refused
        // typed, never downgraded). A VALID certificate is exercised by the
        // tests/relay_connector_e2e.rs TLS round-trip.
        let ca = vec![b"-----BEGIN CERTIFICATE-----\nMII garbage\n-----END CERTIFICATE-----".to_vec()];
        let tls_transport = GrpcTransport::Tls(crate::grpc::GrpcTlsConfig::new(ca.clone()));
        let mats = RelayMaterials::from_connector_transport(&tls_transport, None);
        assert!(mats.tls.is_none(), "unparseable roots fail closed (no TLS connector)");
        let plain = RelayMaterials::from_connector_transport(&GrpcTransport::Plaintext, None);
        assert!(plain.tls.is_none(), "no root material → no TLS connector (fail-closed)");

        // and an EMPTY root set is refused at the connector itself
        let err = crate::relay_client::RustlsRelayTlsConnector::new(Vec::new()).unwrap_err();
        assert_eq!(err, crate::relay_client::RelayClientError::TlsRequired);
        let err = crate::relay_client::RustlsRelayTlsConnector::new(ca.clone()).unwrap_err();
        assert_eq!(err, crate::relay_client::RelayClientError::TlsRequired);
    }

    /// Fabricated (NOT secret) 32-byte signature, base64 — same fixture
    /// shape as tests/relay_client_e2e.rs.
    const RELAY_TEST_SIG_B64: &str = "paWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaWlpaU=";
    /// Fabricated virtual epoch for relay lifecycle tests.
    const RELAY_TEST_EPOCH: u64 = 1_770_000_000;

    fn relay_test_attach(clock: Arc<crate::relay_client::VirtualClock>) -> RelayAttach {
        RelayAttach {
            wg_pubkey_b64: "ZW1yZWxheS1jb25uZWN0b3ItbG9jYWwtd2drZXk=".to_string(),
            peer_auth_key: None,
            materials: Arc::new(RelayMaterials {
                clock,
                dialer: Arc::new(crate::relay_client::TcpDialer),
                tls: None, // rel:// loopback topology only (spec §1.1)
            }),
        }
    }

    fn relay_servers(urls: Vec<String>, expires_at_unix: u64) -> crate::network_map::RelayServers {
        crate::network_map::RelayServers {
            urls,
            token_payload: expires_at_unix.to_string(),
            token_signature: RELAY_TEST_SIG_B64.to_string(),
            auth_token: Vec::new(),
        }
    }

    /// Bounded real-time fuse for events that MUST happen (the relay client
    /// itself runs on the injected virtual clock — nothing here sleeps).
    async fn relay_wait(fuse: Duration, mut pred: impl FnMut() -> bool, what: &str) {
        let deadline = std::time::Instant::now() + fuse;
        loop {
            if pred() {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "condition not met within fuse: {what}");
            tokio::task::yield_now().await;
        }
    }

    /// Full relay lifecycle through the REAL apply path: first sync starts
    /// the client (Ready over the fake loopback server), a second sync with
    /// the SAME urls only refreshes the token, expiry goes fail-closed and
    /// VISIBLE (token_valid:false + not ready), a fresh relay sync recovers
    /// it with ZERO real waiting (injected clock), and `stop_relay` leaves
    /// the terminal Dead state with the server observing the close.
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_lifecycle_ready_refresh_expire_and_revoke() {
        use crate::relay_client::{RelayState, TokenValidity};
        use crate::relay_testserver::{RelayTestServer, TestServerConfig};

        let server = RelayTestServer::start(TestServerConfig::default()).await.expect("fake relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let shared =
            Arc::new(ConnectorShared::new(false, Some(relay_test_attach(clock.clone()))));

        // before the first relay sync: enabled, idle, nothing dialed
        let st = shared.relay_status();
        assert!(st.enabled);
        assert_eq!(st.state, "disconnected");
        assert!(st.urls.is_empty());
        assert!(!st.token_valid);

        // first sync: near-expiry token (60 virtual seconds)
        let urls = vec![format!("rel://127.0.0.1:{}", server.addr().port())];
        shared.relay_apply(&relay_servers(urls.clone(), RELAY_TEST_EPOCH + 60));
        relay_wait(Duration::from_secs(5), || {
            shared.relay_status().state == "ready"
        }, "ready after first relay sync")
        .await;
        let st = shared.relay_status();
        assert!(st.token_valid, "token starts valid");
        assert_eq!(st.urls, urls);
        assert_eq!(st.last_error_class, None);
        assert_eq!(st.frames_tx, 1, "exactly the Auth frame so far");
        assert_eq!(st.frames_rx, 1, "exactly the AuthResponse so far");
        assert_eq!(st.transport_bytes, 0);
        assert_eq!(server.stats().connections_accepted, 1);

        // same-urls sync → token refresh ONLY (spec §6.1: no reconnect)
        shared.relay_apply(&relay_servers(urls.clone(), RELAY_TEST_EPOCH + 600));
        let st = shared.relay_status();
        assert!(st.token_valid);
        assert_eq!(server.stats().connections_accepted, 1, "no reconnect on token refresh");

        // expiry: the session is killed fail-closed; status makes it VISIBLE
        clock.advance(Duration::from_secs(700));
        relay_wait(Duration::from_secs(5), || {
            !shared.relay_status().token_valid
        }, "token_valid flips false at expiry")
        .await;
        relay_wait(Duration::from_secs(5), || {
            shared.relay_status().state == "reconnecting"
        }, "relay unusable while the token stays expired")
        .await;
        assert!(!shared.relay_ready(), "expired token ⇒ relay NOT ready (fail-closed)");
        assert_eq!(
            shared.relay_handle().expect("client present").token_validity(),
            TokenValidity::Expired { expired_for: Duration::from_secs(100) }
        );

        // new sync carries a fresh RelayServers → recovery, zero real wait
        shared.relay_apply(&relay_servers(urls.clone(), RELAY_TEST_EPOCH + 700 + 3_600));
        relay_wait(Duration::from_secs(5), || {
            shared.relay_status().state == "ready" && shared.relay_status().token_valid
        }, "relay recovered after the token refresh")
        .await;
        assert!(shared.relay_ready());
        assert_eq!(server.stats().frames_rx(crate::relay::MSG_CLOSE), 0);

        // revoke: stop_relay → terminal Dead + the server observed the close
        shared.stop_relay();
        relay_wait(Duration::from_secs(5), || {
            shared.relay_status().state == "dead"
        }, "relay state reaches Dead after teardown")
        .await;
        relay_wait(Duration::from_secs(5), || {
            server.stats().frames_rx(crate::relay::MSG_CLOSE) == 1
        }, "the server observed exactly one relay Close frame")
        .await;
        let accepted = server.stats().connections_accepted;
        assert_eq!(accepted, 2, "initial + post-refresh session, never more");
        assert!(!shared.relay_ready(), "Dead relay is not ready");
        assert_eq!(shared.relay_handle().unwrap().state(), RelayState::Dead);
        let dead = shared.relay_handle().expect("dead handle");
        shared.relay_apply(&relay_servers(urls, RELAY_TEST_EPOCH + 700 + 7_200));
        relay_wait(Duration::from_secs(5), || shared.relay_ready(),
            "same-URL sync replaces dead relay handle").await;
        assert!(!dead.same_client(&shared.relay_handle().expect("replacement")));
        assert_eq!(server.stats().connections_accepted, 3);
        shared.stop_relay();
        server.shutdown().await;
    }

    // ---- L4b: bound token ⇒ relay protocol v2 -----------------------------

    /// Management signing seed for the L4b fixtures (fabricated test key).
    const PEER_AUTH_MGMT_SEED: [u8; 32] = [3u8; 32];
    /// WireGuard key bound into the test token (and the relay attach's
    /// `wg_pubkey_b64`, so `HashID(wgPub) == peerID` holds).
    const PEER_AUTH_WG_PUB: [u8; 32] = [9u8; 32];

    fn peer_auth_management_pub(seed: &[u8; 32]) -> [u8; 32] {
        use ring::signature::KeyPair as _;
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(seed)
            .expect("32-byte seed");
        key.public_key().as_ref().try_into().expect("32-byte public key")
    }

    /// Relay attach carrying the peer-auth identity key and a WG public key
    /// that the test token binds.
    fn relay_test_attach_with_key(
        clock: Arc<crate::relay_client::VirtualClock>,
        key: crate::peer_auth::PeerAuthKey,
    ) -> RelayAttach {
        let mut attach = relay_test_attach(clock);
        attach.wg_pubkey_b64 = crate::util::base64(&PEER_AUTH_WG_PUB);
        attach.peer_auth_key = Some(key);
        attach
    }

    /// Fake relay with the Rust replay of the upstream peer-auth verifier.
    fn peer_auth_verifier(mgmt_pub: [u8; 32]) -> crate::relay_testserver::PeerAuthVerifier {
        let mut management_keys = std::collections::HashMap::new();
        management_keys.insert(crate::relay_testserver::peer_auth_key_id(&mgmt_pub), mgmt_pub);
        crate::relay_testserver::PeerAuthVerifier {
            management_keys,
            hostnames: vec!["127.0.0.1".to_string()],
            required: true,
            check_time: true,
            now_unix: Some(RELAY_TEST_EPOCH),
        }
    }

    /// L4b: switch ON + a bound `authToken` ⇒ the connector dials protocol v2
    /// with the length-prefixed token and a freshly signed proof; the fake
    /// relay verifies token signature, expiry, proof signature, hostname and
    /// the peerID⇔wgPub binding before answering a v2 AuthResponse. The
    /// legacy pair is never consumed and v1 is never dialed (`required`
    /// would count it).
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_auth_bound_token_dials_v2_and_never_v1() {
        use crate::relay_testserver::{
            issue_bound_token, RelayTestServer, TestServerConfig,
        };

        let mgmt_pub = peer_auth_management_pub(&PEER_AUTH_MGMT_SEED);
        let server = RelayTestServer::start(TestServerConfig {
            peer_auth: Some(peer_auth_verifier(mgmt_pub)),
            ..TestServerConfig::default()
        })
        .await
        .expect("fake relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let shared = Arc::new(ConnectorShared::new_with_peer_auth(
            false,
            Some(relay_test_attach_with_key(clock.clone(), key.clone())),
            true,
        ));
        let token = issue_bound_token(
            &PEER_AUTH_MGMT_SEED,
            RELAY_TEST_EPOCH + 3_600,
            &PEER_AUTH_WG_PUB,
            &key.public_key(),
        );
        let mut relay = relay_servers(
            vec![format!("rel://127.0.0.1:{}", server.addr().port())],
            RELAY_TEST_EPOCH + 3_600,
        );
        relay.auth_token = token.clone();

        shared.relay_apply(&relay);
        relay_wait(
            Duration::from_secs(5),
            || shared.relay_status().state == "ready",
            "v2 bound-token handshake reaches Ready",
        )
        .await;
        let st = shared.relay_status();
        assert!(st.token_valid, "bound expiry parsed from the token payload");
        assert_eq!(st.urls, relay.urls);
        assert_eq!(st.frames_tx, 1, "exactly the v2 Auth frame");
        assert_eq!(st.frames_rx, 1, "exactly the v2 AuthResponse");
        assert_eq!(server.stats().connections_accepted, 1);
        assert_eq!(server.stats().v2_auth_rejected, 0, "verified: {:?}", server.stats().last_peer_auth_error);
        assert_eq!(
            server.stats().auth_rejected, 0,
            "the legacy path was never even attempted (`required` would refuse it)"
        );

        // Same URL, fresh bound token → credential refresh, NO reconnect.
        relay.auth_token = issue_bound_token(
            &PEER_AUTH_MGMT_SEED,
            RELAY_TEST_EPOCH + 7_200,
            &PEER_AUTH_WG_PUB,
            &key.public_key(),
        );
        shared.relay_apply(&relay);
        assert_eq!(server.stats().connections_accepted, 1, "token refresh never reconnects");
        assert!(shared.relay_status().token_valid);
        shared.stop_relay();
        server.shutdown().await;
    }

    /// 阻断 D（T0 评审 §5/§11）：开关开 + bound token 形状非法时**撤销**旧
    /// legacy 凭据（home 停客户端、foreign 关闭并清上下文、发出带原因的状态
    /// 事件、拒绝新拨），而不是「relay not updated」后继续用旧 v1 凭据；随后
    /// 有效 Sync 走现有路径恢复 v2。
    #[tokio::test(flavor = "multi_thread")]
    async fn invalid_bound_token_withdraws_legacy_credentials_and_recovers() {
        use crate::relay_client::RelayState;
        use crate::relay_testserver::{issue_bound_token, RelayTestServer, TestServerConfig};

        // `required: false` on purpose: the INITIAL legacy v1 handshake must be
        // accepted (the review's precondition "legacy 可用"), while a v2 frame
        // is still fully verified.
        let mut verifier = peer_auth_verifier(peer_auth_management_pub(&PEER_AUTH_MGMT_SEED));
        verifier.required = false;
        let home = RelayTestServer::start(TestServerConfig {
            peer_auth: Some(verifier),
            ..TestServerConfig::default()
        })
        .await
        .expect("home relay");
        let foreign = RelayTestServer::start(TestServerConfig::default())
            .await
            .expect("foreign relay");

        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let shared = Arc::new(ConnectorShared::new_with_peer_auth(
            false,
            Some(relay_test_attach_with_key(clock, key.clone())),
            true,
        ));
        // Carrier seams exactly as the production spawn fills them.
        let wg = Arc::new(CarrierProbeWg::default());
        let _ = shared.relay_wg.set(wg.clone() as Arc<dyn WgPeerApplier>);
        let _ = shared.relay_runtime.set(tokio::runtime::Handle::current());

        let home_url = format!("rel://127.0.0.1:{}", home.addr().port());
        let foreign_url = format!("rel://127.0.0.1:{}", foreign.addr().port());

        // 1) legacy credential: the home v1 session is READY.
        let legacy = relay_servers(vec![home_url.clone()], RELAY_TEST_EPOCH + 3_600);
        shared.relay_apply(&legacy);
        relay_wait(
            Duration::from_secs(5),
            || shared.relay_status().state == "ready",
            "legacy v1 session is up",
        )
        .await;
        assert_eq!(home.stats().connections_accepted, 1);
        assert_eq!(home.stats().v2_auth_accepted, 0, "the first dial is legacy");

        // 2) a FOREIGN client is live too (the credential the revocation has to
        //    kill on both paths).
        let home_client = shared.relay_handle().expect("home client");
        shared.relay_carrier_client_started(home_client, &legacy);
        let carrier = shared.relay_carrier.get().expect("carrier armed").clone();
        let foreign_parsed =
            crate::relay_client::RelayUrl::parse(&foreign_url).expect("foreign url");
        let foreign_client = carrier.foreign_client(&foreign_parsed).expect("foreign client");
        assert!(
            relay_wait_until(Duration::from_secs(5), || foreign_client.state() == RelayState::Ready)
                .await,
            "the foreign relay client reaches Ready"
        );
        assert_eq!(carrier.foreign_count(), 1);
        assert_eq!(foreign.stats().connections_accepted, 1);

        // 3) an ILL-SHAPED bound token arrives on the SAME url set: the old
        //    legacy credential must be REVOKED, not silently kept.
        let mut invalid = legacy.clone();
        invalid.auth_token = vec![0xA5u8; crate::peer_auth::AUTH_TOKEN_SIZE]; // 141B, algo≠2
        let home_before = home.stats().connections_accepted;
        let foreign_before = foreign.stats().connections_accepted;
        shared.relay_apply(&invalid);

        let st = shared.relay_status();
        assert!(st.urls.is_empty(), "the url record is withdrawn (no new dial): {:?}", st.urls);
        assert_eq!(carrier.foreign_count(), 0, "every foreign client is closed");
        assert!(
            carrier.stats().foreign_closed >= 1,
            "the foreign close is counted: {:?}",
            carrier.stats()
        );
        assert_eq!(
            crate::status_events::thread_last_reason(),
            "bound-token-invalid",
            "the refusal is a rendered status event carrying the rejection reason"
        );
        // `stop()` is a fuse the worker consumes, so the terminal state lands
        // asynchronously — the WITHDRAWAL itself is already synchronous (urls
        // cleared, foreign closed, event raised above).
        relay_wait(
            Duration::from_secs(5),
            || shared.relay_status().state == "dead",
            "the withdrawn legacy home client reaches Dead",
        )
        .await;

        // No stale-credential dial on either path, and no v1 fallback frame.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            home.stats().connections_accepted, home_before,
            "no home redial with the withdrawn credential"
        );
        assert_eq!(
            foreign.stats().connections_accepted, foreign_before,
            "no foreign redial with the withdrawn credential"
        );

        // 4) a VALID bound token recovers through the existing path: v2 dial.
        let mut bound = legacy.clone();
        bound.auth_token = issue_bound_token(
            &PEER_AUTH_MGMT_SEED,
            RELAY_TEST_EPOCH + 3_600,
            &PEER_AUTH_WG_PUB,
            &key.public_key(),
        );
        shared.relay_apply(&bound);
        relay_wait(
            Duration::from_secs(5),
            || shared.relay_status().state == "ready",
            "the valid bound token restores the relay over v2",
        )
        .await;
        assert_eq!(
            home.stats().connections_accepted,
            home_before + 1,
            "exactly one new dial"
        );
        assert_eq!(
            home.stats().v2_auth_accepted, 1,
            "the recovery dial is a verified v2 handshake: {:?}",
            home.stats().last_peer_auth_error
        );
        assert_eq!(home.stats().v2_auth_rejected, 0);
        shared.stop_relay();
        home.shutdown().await;
        foreign.shutdown().await;
    }

    /// 阻断 D（T0 评审 §5）：凭据**种类**变化（legacy → 有效 bound）且 URL
    /// 不变时必须重连——已建立的 v1 会话不得延续到下一次重连；同种类续期
    /// 仍然不重连（上游 §6.1）。
    #[tokio::test(flavor = "multi_thread")]
    async fn legacy_to_bound_on_the_same_url_reconnects_once() {
        use crate::relay_testserver::{issue_bound_token, RelayTestServer, TestServerConfig};

        let mut verifier = peer_auth_verifier(peer_auth_management_pub(&PEER_AUTH_MGMT_SEED));
        verifier.required = false; // the initial legacy v1 dial must be accepted
        let server = RelayTestServer::start(TestServerConfig {
            peer_auth: Some(verifier),
            ..TestServerConfig::default()
        })
        .await
        .expect("relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let shared = Arc::new(ConnectorShared::new_with_peer_auth(
            false,
            Some(relay_test_attach_with_key(clock, key.clone())),
            true,
        ));
        let relay = relay_servers(
            vec![format!("rel://127.0.0.1:{}", server.addr().port())],
            RELAY_TEST_EPOCH + 3_600,
        );

        // legacy session up
        shared.relay_apply(&relay);
        relay_wait(
            Duration::from_secs(5),
            || shared.relay_status().state == "ready",
            "legacy v1 session is up",
        )
        .await;
        assert_eq!(server.stats().connections_accepted, 1);
        assert_eq!(server.stats().v2_auth_accepted, 0);

        // SAME urls, credential FORM changes → reconnect ONCE, over v2.
        let mut bound = relay.clone();
        bound.auth_token = issue_bound_token(
            &PEER_AUTH_MGMT_SEED,
            RELAY_TEST_EPOCH + 3_600,
            &PEER_AUTH_WG_PUB,
            &key.public_key(),
        );
        shared.relay_apply(&bound);
        relay_wait(
            Duration::from_secs(5),
            || server.stats().v2_auth_accepted == 1 && shared.relay_status().state == "ready",
            "the credential upgrade reconnects over v2",
        )
        .await;
        assert_eq!(
            server.stats().connections_accepted, 2,
            "a credential FORM change forces exactly one reconnect"
        );
        assert_eq!(server.stats().v2_auth_rejected, 0);
        let st = shared.relay_status();
        assert_eq!(st.frames_tx, 1, "the new session sent exactly one (v2) Auth frame");

        // SAME form, fresh token → NO reconnect (upstream §6.1).
        let mut renewed = bound.clone();
        renewed.auth_token = issue_bound_token(
            &PEER_AUTH_MGMT_SEED,
            RELAY_TEST_EPOCH + 7_200,
            &PEER_AUTH_WG_PUB,
            &key.public_key(),
        );
        shared.relay_apply(&renewed);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            server.stats().connections_accepted, 2,
            "a same-form renewal never reconnects"
        );
        assert_eq!(server.stats().v2_auth_accepted, 1);
        shared.stop_relay();
        server.shutdown().await;
    }

    /// L4b negative: the relay's verifier holds a DIFFERENT Management public
    /// key ⇒ the token signature fails ⇒ silent close (no response). The
    /// client reports `auth-rejected` and never downgrades to v1.
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_auth_bad_bound_token_is_rejected_and_never_falls_back_to_v1() {
        use crate::relay_testserver::{
            issue_bound_token, RelayTestServer, TestServerConfig,
        };

        // The verifier trusts seed [4], the token is signed by seed [3].
        let wrong_pub = peer_auth_management_pub(&[4u8; 32]);
        let server = RelayTestServer::start(TestServerConfig {
            peer_auth: Some(peer_auth_verifier(wrong_pub)),
            ..TestServerConfig::default()
        })
        .await
        .expect("fake relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let shared = Arc::new(ConnectorShared::new_with_peer_auth(
            false,
            Some(relay_test_attach_with_key(clock, key.clone())),
            true,
        ));
        let mut relay = relay_servers(
            vec![format!("rel://127.0.0.1:{}", server.addr().port())],
            RELAY_TEST_EPOCH + 3_600,
        );
        relay.auth_token = issue_bound_token(
            &PEER_AUTH_MGMT_SEED,
            RELAY_TEST_EPOCH + 3_600,
            &PEER_AUTH_WG_PUB,
            &key.public_key(),
        );

        shared.relay_apply(&relay);
        relay_wait(
            Duration::from_secs(5),
            || server.stats().v2_auth_rejected > 0,
            "the fake relay refuses the wrongly-signed token",
        )
        .await;
        relay_wait(
            Duration::from_secs(5),
            || shared.relay_status().last_error_class.as_deref() == Some("auth-rejected"),
            "the client reports auth-rejected",
        )
        .await;
        // The keyID resolves to nothing the verifier trusts (a verifier that
        // DID hold the id under another key would fail at the signature step
        // instead — both are the same refusal).
        assert_eq!(server.stats().last_peer_auth_error, Some("unknown-key-id"));
        assert_eq!(
            server.stats().auth_rejected, 0,
            "no v1 fallback: a legacy Auth would have been refused here"
        );
        assert!(!shared.relay_ready(), "a rejected handshake is never ready");
        assert_eq!(server.stats().connections_accepted, 1, "no redial at this virtual time");
        shared.stop_relay();
        server.shutdown().await;
    }

    /// L4b fail-closed guard: a bound token with no identity key on the
    /// attach never reaches the wire (nothing started, no URL recorded).
    ///
    /// Negative-case split (review §12 / item F③): the token here is a
    /// WELL-SHAPED bound token (141 bytes, algo=2), so the refusal comes from
    /// the missing CLIENT key — not from a token-shape check firing first
    /// (the old fixture filled it with 0xA5 and exercised the algo branch).
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_auth_bound_token_without_key_stays_fail_closed() {
        use crate::relay_testserver::{issue_bound_token, RelayTestServer, TestServerConfig};

        let server = RelayTestServer::start(TestServerConfig::default()).await.expect("fake relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let shared = Arc::new(ConnectorShared::new_with_peer_auth(
            false,
            Some(relay_test_attach(clock)),
            true,
        ));
        // The token is valid in itself: its proof would be signed by the key
        // this attach does NOT carry.
        let signing_key = crate::peer_auth::PeerAuthKey::generate().expect("peer auth key");
        let mut relay = relay_servers(
            vec![format!("rel://127.0.0.1:{}", server.addr().port())],
            RELAY_TEST_EPOCH + 3_600,
        );
        relay.auth_token = issue_bound_token(
            &PEER_AUTH_MGMT_SEED,
            RELAY_TEST_EPOCH + 3_600,
            &PEER_AUTH_WG_PUB,
            &signing_key.public_key(),
        );

        shared.relay_apply(&relay);

        assert!(shared.relay_handle().is_none(), "no key ⇒ no v2 client");
        let st = shared.relay_status();
        assert!(st.urls.is_empty(), "relay slot not updated: {:?}", st.urls);
        assert_eq!(st.state, "disconnected");
        assert!(!st.token_valid);
        // Blocker D's withdrawal ran for THIS reason (the missing identity
        // key), i.e. the refusal came from the key check, not from a shape
        // check on the token.
        assert_eq!(
            crate::status_events::thread_last_reason(),
            "bound-token-no-key",
            "a well-shaped token without a key is still a credential refusal"
        );
        assert_eq!(server.stats().connections_accepted, 0, "no connection attempt");
        server.shutdown().await;
    }

    /// L2: switch ON but the management server sent NEITHER a bound token NOR
    /// the legacy pair → the specific "peer_auth_enabled but server sent no
    /// bound token" diagnostic, still fail-closed (no relay update/dial).
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_auth_enabled_without_any_token_stays_fail_closed() {
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let shared =
            Arc::new(ConnectorShared::new_with_peer_auth(false, Some(relay_test_attach(clock)), true));
        let relay = crate::network_map::RelayServers {
            urls: vec!["rel://127.0.0.1:1".into()],
            token_payload: String::new(),
            token_signature: String::new(),
            auth_token: Vec::new(),
        };

        shared.relay_apply(&relay);

        assert!(shared.relay_handle().is_none());
        assert!(shared.relay_status().urls.is_empty());
        assert_eq!(shared.relay_status().state, "disconnected");
    }

    /// L2 defensive rule: switch OFF keeps the EXACT legacy behavior even when
    /// a stray `authToken` rides the same config — it is not consumed, the
    /// legacy two-field token still starts/refreshes the relay.
    #[tokio::test(flavor = "multi_thread")]
    async fn peer_auth_disabled_ignores_auth_token_and_keeps_legacy_relay() {
        use crate::relay_testserver::{RelayTestServer, TestServerConfig};

        let server = RelayTestServer::start(TestServerConfig::default()).await.expect("fake relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let shared = Arc::new(ConnectorShared::new_with_peer_auth(
            false,
            Some(relay_test_attach(clock)),
            false,
        ));
        let mut relay = relay_servers(
            vec![format!("rel://127.0.0.1:{}", server.addr().port())],
            RELAY_TEST_EPOCH + 3_600,
        );
        relay.auth_token = vec![0xA5; crate::peer_auth::AUTH_TOKEN_SIZE];

        shared.relay_apply(&relay);
        relay_wait(Duration::from_secs(5), || shared.relay_status().state == "ready",
            "legacy token still starts the relay when the switch is off").await;
        let st = shared.relay_status();
        assert!(st.enabled);
        assert!(st.token_valid, "legacy token parsed/refreshed");
        assert_eq!(st.urls, relay.urls);
        assert_eq!(server.stats().connections_accepted, 1);
        shared.stop_relay();
        server.shutdown().await;
    }

    /// The default-route gate through the LIVE readiness path with relay:
    /// (a) relay Ready (+ WG session up, ICE not nominated) → allowed with
    /// the relay-ready reason token; (c) the same view WITHOUT a relay
    /// client stays HELD — ICE Failed is never silently reachable.
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_ready_opens_the_default_route_gate_only_via_the_relay_path() {
        use crate::relay_testserver::{RelayTestServer, TestServerConfig};

        struct ReadyWg;
        impl WgPeerApplier for ReadyWg {
            fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
                Ok(())
            }
            fn clear(&self) {}
            fn tunnel_ready(&self) -> bool {
                true
            }
        }

        let server = RelayTestServer::start(TestServerConfig::default()).await.expect("fake relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        let shared =
            Arc::new(ConnectorShared::new(false, Some(relay_test_attach(clock.clone()))));
        // an ICE orchestrator holding ONE peer that never connects:
        // peers=1, reachable=0 → the ICE view is NOT nominated.
        let ice = Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source")),
            signal: Arc::new(crate::peer_conn::LoggingSignalExchange::default()),
            wg: Arc::new(ReadyWg),
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        })));
        ice.lock_poison().set_peers(&["UEVFUjA=".to_string()]);
        let _ = shared.ice.set(ice.clone());

        // (c) WITHOUT relay: ICE not nominated + no relay → gate HELD
        let (allowed, reason) = shared.decide_default_route(false, &ReadyWg, false, 1);
        assert!(!allowed, "(c) ICE Failed without relay must hold the default route");
        assert_eq!(reason, "default-route-held:data-plane-not-ready", "{reason}");

        // bring the relay to Ready via the real apply path
        let urls = vec![format!("rel://127.0.0.1:{}", server.addr().port())];
        shared.relay_apply(&relay_servers(urls, RELAY_TEST_EPOCH + 3_600));
        relay_wait(Duration::from_secs(5), || {
            shared.relay_status().state == "ready"
        }, "relay Ready")
        .await;

        // (a) relay Ready + WG session up + ICE not nominated → allowed,
        // with the relay path NAMED in the reason token
        let (allowed, reason) = shared.decide_default_route(false, &ReadyWg, false, 1);
        assert!(allowed, "(a) relay Ready must enable the gate");
        assert_eq!(reason, DEFAULT_ROUTE_REASON_RELAY_READY, "{reason}");
        // ... and the force flag still wins over both (unchanged semantics)
        let (allowed, reason) = shared.decide_default_route(true, &ReadyWg, false, 1);
        assert!(allowed);
        assert_eq!(reason, "default-route-forced:debug-opt-in-black-hole-risk", "{reason}");
        // (b) ICE nominated (empty peers view) → the tunnel token,
        // relay-independent
        ice.lock_poison().set_peers(&[]);
        let (allowed, reason) = shared.decide_default_route(false, &ReadyWg, true, 1);
        assert!(allowed, "(b) ICE nominated must enable the gate");
        assert_eq!(reason, "default-route-allowed:peers-registered-and-tunnel-ready", "{reason}");

        // the disabled shape: status renders enabled:false and nothing else
        let plain = ConnectorShared::new(false, None);
        let st = plain.relay_status();
        assert!(!st.enabled);
        assert_eq!(st.state, "disabled");
        assert_eq!(st.to_json(), "{\"enabled\":false,\"state\":\"disabled\",\"urls\":[],\"reconnects\":0,\"frames_tx\":0,\"frames_rx\":0,\"transport_bytes\":0,\"token_valid\":false,\"last_error_class\":null,\"current_url\":null}");
        assert!(matches!(config::parse_document(&st.to_json()), Ok(Json::Obj(_))));
        server.shutdown().await;
    }

    /// `rels://` with no usable trust root is refused typed BEFORE any wire
    /// byte: the relay client starts, never dials, and the status document
    /// exposes `tls-required` — with the loopback server observing ZERO
    /// connections (no plaintext downgrade, T0 Q3).
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_rels_without_root_is_refused_and_never_downgrades() {
        use crate::relay_testserver::{RelayTestServer, TestServerConfig};

        let server = RelayTestServer::start(TestServerConfig::default()).await.expect("fake relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        // materials with tls: None == a plaintext management transport (no
        // ca_pem): exactly what the connector would build for rels:// here.
        let shared =
            Arc::new(ConnectorShared::new(false, Some(relay_test_attach(clock.clone()))));
        shared.relay_apply(&relay_servers(
            vec![format!("rels://127.0.0.1:{}", server.addr().port())],
            RELAY_TEST_EPOCH + 3_600,
        ));
        relay_wait(Duration::from_secs(5), || {
            let st = shared.relay_status();
            st.last_error_class == Some("tls-required".to_string()) && st.state == "reconnecting"
        }, "typed TlsRequired refusal surfaced in status, client held")
        .await;
        let st = shared.relay_status();
        assert_eq!(st.state, "reconnecting", "held, never downgraded");
        assert_eq!(st.urls, vec![format!("rels://127.0.0.1:{}", server.addr().port())]);
        relay_wait(Duration::from_secs(5), || {
            server.stats().connections_accepted == 0
        }, "the server must NEVER see a connection (no downgrade)")
        .await;
        // even long past any dial budget, nothing ever connects
        clock.advance(Duration::from_secs(600));
        relay_wait(Duration::from_secs(5), || {
            server.stats().connections_accepted == 0
        }, "still no connection after clock movement")
        .await;
        server.shutdown().await;
    }

    // -----------------------------------------------------------------------
    // loop-dependency fix: management-advertised relay urls ride the status
    // ALWAYS (also `relay_enabled:false`) — bookkeeping only, never a dial.
    // -----------------------------------------------------------------------

    /// Fabricated (NOT secret) relay sync carrying `RelayServers`; the token
    /// payload is a distinctive sentinel so the tests can pin that it NEVER
    /// reaches the status document.
    fn advertised_relay_config(urls: Vec<String>) -> crate::network_map::NetbirdServers {
        crate::network_map::NetbirdServers {
            relay: Some(crate::network_map::RelayServers {
                urls,
                token_payload: "4242424242".to_string(),
                token_signature: RELAY_TEST_SIG_B64.to_string(),
                auth_token: Vec::new(),
            }),
            ..Default::default()
        }
    }

    fn advertised_urls_update(
        relay: Option<crate::network_map::NetbirdServers>,
    ) -> SyncUpdate {
        SyncUpdate {
            session_deadline_unix: None,
            netbird_config: relay,
            network_map: None,
            certificate_challenge: None,
        }
    }

    /// `relay_enabled:false` (the hard default) + a sync advertising
    /// `relay.urls` → the status exposes the advertised set while the
    /// runtime section stays exactly "disabled/empty", and the token
    /// material never crosses the status boundary.
    #[test]
    fn relay_advertised_urls_exposed_while_relay_disabled() {
        let shared = ConnectorShared::new(false, None); // relay_enabled = false
        let wg = WgPeerRegistry::new();
        let urls = vec!["rels://a.example:28443".to_string()];
        shared.apply_update(
            &wg,
            &NoopHost,
            &advertised_urls_update(Some(advertised_relay_config(urls.clone()))),
        );

        let st = shared.relay_status();
        assert!(st.advertised, "management advertised relay");
        assert_eq!(st.advertised_urls, urls, "advertisement recorded while disabled");
        // runtime view UNCHANGED: not running, nothing configured, no counters
        assert!(!st.enabled, "relay stays disabled — advertisement is not usage");
        assert_eq!(st.state, "disabled");
        assert!(st.urls.is_empty(), "runtime url set stays empty while disabled");
        assert_eq!(st.frames_tx + st.frames_rx + st.transport_bytes, 0);
        assert!(!st.token_valid);
        assert!(st.last_error_class.is_none());
        assert!(shared.relay_handle().is_none(), "no relay client exists (nothing to dial with)");

        // the advertised view renders in its own section, the frozen runtime
        // object keeps its pre-change field order (current_url is the one
        // tail-appended addition), and NO token material appears anywhere
        let adv = st.advertised_to_json();
        assert_eq!(
            adv,
            "{\"advertised\":true,\"advertised_urls\":[\"rels://a.example:28443\"]}"
        );
        let runtime_json = st.to_json();
        assert_eq!(
            runtime_json,
            "{\"enabled\":false,\"state\":\"disabled\",\"urls\":[],\"reconnects\":0,\
             \"frames_tx\":0,\"frames_rx\":0,\"transport_bytes\":0,\"token_valid\":false,\
             \"last_error_class\":null,\"current_url\":null}"
        );
        assert!(!runtime_json.contains("4242424242"), "token payload leaked: {runtime_json}");
        assert!(!runtime_json.contains(RELAY_TEST_SIG_B64), "token signature leaked");
        assert!(!adv.contains("4242424242"), "token payload leaked: {adv}");
    }

    /// The advertisement follows the LATEST sync (second sync replaces the
    /// set; management dropping relay clears it) — still with zero runtime
    /// effect while disabled.
    #[test]
    fn relay_advertised_urls_follow_latest_sync_and_clear_when_management_stops() {
        let shared = ConnectorShared::new(false, None);
        let wg = WgPeerRegistry::new();

        shared.apply_update(
            &wg,
            &NoopHost,
            &advertised_urls_update(Some(advertised_relay_config(vec![
                "rels://a.example:28443".into(),
            ]))),
        );
        assert_eq!(
            shared.relay_status().advertised_urls,
            vec!["rels://a.example:28443".to_string()]
        );

        // second sync carries a NEW url set → the record updates
        shared.apply_update(
            &wg,
            &NoopHost,
            &advertised_urls_update(Some(advertised_relay_config(vec![
                "rels://b.example:28443".into(),
                "rel://c.example:28443".into(),
            ]))),
        );
        let st = shared.relay_status();
        assert!(st.advertised);
        assert_eq!(
            st.advertised_urls,
            vec!["rels://b.example:28443".to_string(), "rel://c.example:28443".to_string()]
        );
        assert!(!st.enabled, "updating the advertisement still never enables relay");
        assert_eq!(st.state, "disabled");
        assert!(shared.relay_handle().is_none());

        // management stops advertising (relay absent from the sync config)
        // → the record clears: the status honestly says "not advertised"
        shared.apply_update(&wg, &NoopHost, &advertised_urls_update(Some(Default::default())));
        let st = shared.relay_status();
        assert!(!st.advertised);
        assert!(st.advertised_urls.is_empty());
        assert_eq!(
            st.advertised_to_json(),
            "{\"advertised\":false,\"advertised_urls\":[]}"
        );
        assert_eq!(st.state, "disabled", "disabled semantics unchanged");
    }

    /// WG over relay 修复的注入点断言：sync 广告 relay 时，signal seam 的
    /// exchange 拿到**第一个**广告 URL；管理端撤下（sync 无 relay）→
    /// 清除。slot → OFFER body 的注入由 peer_conn 的 seam 测试钉住，
    /// 两侧合并即 sync → offer body 的完整链路。全程 `relay_enabled:
    /// false`：镜像只是 bookkeeping，绝不 dial。
    #[tokio::test]
    async fn sync_mirrors_first_advertised_relay_url_into_signal_seam() {
        let shared = Arc::new(ConnectorShared::new(false, None));
        let (exchange, rx) = RealSignalExchange::new();
        let rt = Arc::new(SignalRuntime::new(
            SignalLinkMaterials {
                runtime: tokio::runtime::Handle::current(),
                transport: GrpcTransport::Plaintext,
                connect_timeout: Duration::from_secs(1),
                request_timeout: Duration::from_secs(1),
                keys: EnvelopeKeyPair::from_secret_bytes(&[7u8; 32]),
                sockets: Arc::new(ProtectedSocketFdSource::new_with_fd(-1).expect("empty tcp source")),
                auth_key: None,
            },
            exchange.clone(),
            rx,
            shared.relay_ads.clone(),
            shared.relay_carrier.clone(),
        ));
        let _ = shared.signal.set(rt);
        let wg = WgPeerRegistry::new();

        shared.apply_update(
            &wg,
            &NoopHost,
            &advertised_urls_update(Some(advertised_relay_config(vec![
                "rels://a.example:28443".into(),
                "rel://b.example:28443".into(),
            ]))),
        );
        assert_eq!(
            exchange.relay_address().as_deref(),
            Some("rels://a.example:28443"),
            "multi-URL advertisement → the FIRST url rides the signal seam"
        );

        // management stops advertising (relay absent from the sync config)
        // → the seam clears: offers go back to the field-free shape
        shared.apply_update(&wg, &NoopHost, &advertised_urls_update(Some(Default::default())));
        assert_eq!(
            exchange.relay_address(),
            None,
            "no advertisement → field-free offer bodies (pre-fix behavior)"
        );
    }

    /// The enabled-but-idle default shape: no sync yet → nothing advertised,
    /// runtime idle (documents the field defaults next to the runtime ones).
    #[test]
    fn relay_advertised_urls_default_to_empty_before_any_sync() {
        let shared = ConnectorShared::new(false, None);
        let st = shared.relay_status();
        assert!(!st.advertised);
        assert!(st.advertised_urls.is_empty());
        assert!(!st.enabled);
        assert_eq!(st.state, "disabled");

        // and the document renders both sections in the fixed order:
        // relay_advertised BEFORE the frozen relay object
        let status = ConnectorStatus {
            running: false,
            state: ConnState::Disconnected,
            started_at_unix: None,
            last_update_unix: None,
            peer_count: 0,
            route_count: 0,
            reconnects: 0,
            last_error: None,
            deadline: SessionDeadline::Unknown,
            wg_apply_failed: false,
            wg_apply_errors: 0,
            logout_ok: None,
            terminal: false,
            ice: IceOrchestratorSummary::default(),
            signal: SignalLinkStatus::default(),
            wg: crate::wg_device::WgDataplaneStatus::default(),
            recreate: RecreateStatus::default(),
            relay: st,
            peer_relays: None,
            ice_peers: None,
            ice_mux: None,
        };
        let json = status.to_json();
        let adv_pos = json.find("\"relay_advertised\":").expect("advertised section");
        let relay_pos = json.find("\"relay\":{").expect("relay section");
        assert!(adv_pos < relay_pos, "advertised section must precede the runtime section");
        assert!(
            json.contains(
                "\"relay_advertised\":{\"advertised\":false,\"advertised_urls\":[]}"
            ),
            "{json}"
        );
        assert!(
            json.contains(
                "\"relay\":{\"enabled\":false,\"state\":\"disabled\",\"urls\":[],\
                 \"reconnects\":0,\"frames_tx\":0,\"frames_rx\":0,\"transport_bytes\":0,\
                 \"token_valid\":false,\"last_error_class\":null,\"current_url\":null}"
            ),
            "frozen relay object keeps its field order (current_url tail-appended): {json}"
        );
        assert!(matches!(config::parse_document(&json), Ok(Json::Obj(_))), "{json}");
    }

    // -------------------------------------------------------------------
    // 0018 — relay pump starvation behind pending lane opens
    // -------------------------------------------------------------------
    //
    // These tests drive the REAL production pump (`relay_carrier_pump` via
    // `ensure_pump`) over a REAL `RelayClient` against the in-process fake
    // relay server (`crate::relay_testserver`) — no re-implemented pump.
    // The injected `VirtualClock` freezes the §4.1 open budget so a pending
    // lane open is deterministic; all other time is real loopback IO.

    use crate::relay::PeerId;
    use crate::relay_client::{OPEN_CONN_TIMEOUT, RelayState};
    use crate::relay_testserver::{RelayTestServer, TestServerConfig};
    use std::time::Instant;

    /// Carrier-capable recording WG seam: attaches/detaches and carrier
    /// inbound are recorded for assertions.
    #[derive(Default)]
    struct CarrierProbeWg {
        attached: Mutex<Vec<String>>,
        detached: Mutex<Vec<String>>,
        inbound: Mutex<Vec<(String, Vec<u8>)>>,
    }

    impl WgPeerApplier for CarrierProbeWg {
        fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
            Ok(())
        }
        fn clear(&self) {}
        fn carrier_capable(&self) -> bool {
            true
        }
        fn attach_carrier(
            &self,
            pub_key_b64: &str,
            _carrier: std::sync::Arc<dyn crate::wg_device::WgEgressCarrier>,
        ) -> Result<(), String> {
            self.attached
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(pub_key_b64.to_string());
            Ok(())
        }
        fn detach_carrier(&self, pub_key_b64: &str) {
            self.detached
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(pub_key_b64.to_string());
        }
        fn handle_carrier_inbound(&self, datagram: &[u8], pub_key_b64: &str, _now_ms: u64) -> usize {
            self.inbound
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((pub_key_b64.to_string(), datagram.to_vec()));
            0
        }
    }

    /// A well-shaped WG public-key stand-in (the relay path only ever hashes
    /// the base64 STRING — no key validation exists below this seam).
    fn relay_lane_key(byte: u8) -> String {
        base64::engine::general_purpose::STANDARD.encode([byte; 32])
    }

    /// Fabricated but well-shaped relay token: payload = expiry unix second.
    fn relay_fabricated_token(expires_at_unix: u64) -> crate::relay::AuthToken {
        crate::relay::AuthToken::from_management(
            &expires_at_unix.to_string(),
            &base64::engine::general_purpose::STANDARD.encode([7u8; 32]),
        )
        .expect("fabricated token is well-shaped")
    }

    /// Bounded REAL-time wait (client/pump run on real loopback IO; only the
    /// §4.1 open budget rides the frozen virtual clock).
    async fn relay_wait_until(fuse: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + fuse;
        loop {
            // DEADLINE FIRST: the fuse is authoritative. A run that is
            // starved past the deadline must surface as an honest timeout
            // (the caller's assert message), never as a late "pred finally
            // true" pass that silently bypassed the fuse.
            if Instant::now() >= deadline {
                return false;
            }
            if pred() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Bounded real-time negative window: `true` = pred stayed false.
    /// PRED FIRST: at least one observation is guaranteed even when the
    /// task is starved past the whole window (a deadline-first loop would
    /// skip the check on wake and silently PASS without ever looking).
    async fn relay_stays_false_for(window: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + window;
        loop {
            if pred() {
                return false;
            }
            if Instant::now() >= deadline {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// A raw remote endpoint on the fake relay server (plays the remote
    /// node's relay session: auth, then Transport sender).
    async fn relay_remote(
        server: &RelayTestServer,
        id: &PeerId,
        token: &crate::relay::AuthToken,
    ) -> crate::ws::WsClient<tokio::net::TcpStream> {
        let tcp = tokio::net::TcpStream::connect(server.addr()).await.expect("remote dials");
        let key = crate::ws::random_sec_websocket_key().expect("random key");
        let mut ws = crate::ws::client_handshake(tcp, &server.addr().to_string(), "/relay", &key)
            .await
            .expect("remote ws handshake");
        ws.write_binary(
            &crate::relay::Frame::Auth { peer_id: id.clone(), token: token.clone() }
                .encode()
                .expect("auth frame"),
        )
        .await
        .expect("remote auth send");
        match ws.read_message().await.expect("remote auth response") {
            crate::ws::WsMessage::Binary(bytes) => match crate::relay::Frame::decode(&bytes) {
                Ok(crate::relay::Frame::AuthResponse { .. }) => ws,
                other => panic!("remote must be authenticated first, got {other:?}"),
            },
            other => panic!("expected auth response binary, got {other:?}"),
        }
    }

    async fn relay_starvation_fixture(
    ) -> (
        RelayTestServer,
        std::sync::Arc<crate::relay_client::VirtualClock>,
        std::sync::Arc<RelayCarrier>,
        std::sync::Arc<CarrierProbeWg>,
        crate::relay_client::RelayClient,
    ) {
        let server = RelayTestServer::start(TestServerConfig::default())
            .await
            .expect("fake relay server");
        let unix_base: u64 = 1_800_000_000;
        // A DAY-long fabricated token: the injected clock may be advanced by
        // an hour (the upstream "a silent peer costs zero subscribes" test),
        // and token expiry would otherwise end the relay session mid-test
        // (`relay_client.rs`: `unix_now >= expires_at_unix` ⇒ TokenExpired).
        let token = relay_fabricated_token(unix_base + 86_400);
        let clock = std::sync::Arc::new(crate::relay_client::VirtualClock::new(unix_base));
        let pub_self = relay_lane_key(0xC3);
        let client = crate::relay_client::RelayClient::start(
            crate::relay_client::RelayClientConfig::new(
                &[format!("rel://127.0.0.1:{}", server.addr().port())],
                &pub_self,
                token,
            )
            .expect("relay config")
            .with_clock(clock.clone())
            .with_dialer(Arc::new(crate::relay_client::TcpDialer)),
        )
        .expect("relay client starts");
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                client.state() == RelayState::Ready
            })
            .await,
            "relay client must become Ready against the fake server"
        );
        let wg = std::sync::Arc::new(CarrierProbeWg::default());
        let carrier = RelayCarrier::new(wg.clone() as std::sync::Arc<dyn WgPeerApplier>);
        // Production arming order (relay_carrier_client_started): arm the
        // carrier with the client, THEN spawn the pump.
        carrier.attach_client(client.clone());
        (server, clock, carrier, wg, client)
    }

    /// THE UPSTREAM TRIGGER (N13-D4): a lane is opened ONLY by a received
    /// OFFER/ANSWER (`WorkerRelay.OnNewOffer`, worker_relay.go:44-90) — the
    /// network map alone never subscribes, however long it stands — and a
    /// failed open is logged once and NOT retried by a timer
    /// (worker_relay.go:71-74 "log and return"; the retry is the peer guard's
    /// next OFFER, guard.go:118-139 → conn.go:686-692). Deterministic over the
    /// frozen §4.1 budget of the virtual-clock fixture.
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_lane_opens_only_on_a_received_offer_and_never_retries_on_a_timer() {
        let (server, clock, carrier, _wg, client) = relay_starvation_fixture().await;
        let pub_idle = relay_lane_key(0xE1);
        let pub_online = relay_lane_key(0xA1);
        let pub_self = relay_lane_key(0xC3);
        let pid_online = PeerId::from_wg_pubkey_string(&pub_online);
        let pid_self = PeerId::from_wg_pubkey_string(&pub_self);

        // The online peer is already authenticated on the relay server: its
        // open resolves as soon as it is requested.
        let mut online =
            relay_remote(&server, &pid_online, &relay_fabricated_token(1_800_003_600)).await;

        // The LANE UNIVERSE holds both peers (the network map), and the
        // production pump runs.
        carrier.set_peers(&[pub_idle.clone(), pub_online.clone()]);
        carrier.ensure_pump(&tokio::runtime::Handle::current());

        // (1) ONE INJECTED HOUR with the map as the only input → ZERO relay
        //     subscribes: the universe alone opens nothing (the old pump
        //     subscribed here within one 500ms pass).
        relay_advance_an_hour(&clock, &client, &mut online, &pid_self).await;
        assert_eq!(
            server.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE),
            0,
            "a mapped peer that never sends an OFFER/ANSWER must cost ZERO relay subscribes \
             (stats={:?})",
            carrier.stats(),
        );
        assert_eq!(carrier.stats().lanes_open_failed, 0);
        assert_eq!(carrier.lane_count(), 0);

        // (2) an incoming OFFER opens EXACTLY ONE lane. The idle peer is not
        //     on the relay, so the §4.1 wait times out (typed, logged once).
        carrier.request_lane(&pub_idle); // ≡ route_signal_message(offer)
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                server.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) == 1
            })
            .await,
            "the received OFFER must open exactly one lane (stats={:?})",
            carrier.stats(),
        );
        relay_liveness_ping(&client, &mut online, &pid_self).await;
        clock.advance(OPEN_CONN_TIMEOUT + Duration::from_secs(1));
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.stats().lanes_open_failed == 1)
                .await,
            "the idle peer's open must time out once virtual time crosses the budget \
             (stats={:?})",
            carrier.stats(),
        );
        assert_eq!(carrier.stats().last_open_error, Some("open-conn-timeout"));

        // (3) NO timer retry. The retired flat `LANE_OPEN_RETRY` was a REAL
        //     5s Instant: the old pump would have put a second
        //     SubscribePeerState on the wire within ~5s even with the §4.1
        //     budget frozen — 7s of real time must show silence.
        assert!(
            relay_stays_false_for(Duration::from_secs(7), || {
                server.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) > 1
            })
            .await,
            "a failed open must NOT be retried by a timer (stats={:?})",
            carrier.stats(),
        );

        // (4) the NEXT received OFFER is the retry — exactly one more lane.
        carrier.request_lane(&pub_idle);
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                server.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) == 2
            })
            .await,
            "the next received OFFER must retry the open (stats={:?})",
            carrier.stats(),
        );
        relay_liveness_ping(&client, &mut online, &pid_self).await;
        clock.advance(OPEN_CONN_TIMEOUT + Duration::from_secs(1));
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.stats().lanes_open_failed == 2)
                .await,
            "the retried open must time out too (stats={:?})",
            carrier.stats(),
        );
        assert_eq!(
            carrier.stats().last_open_error,
            Some("open-conn-timeout"),
            "the retry must fail on the SAME §4.1 budget, not on a dead relay session"
        );

        // (5) an ONLINE peer still attaches on its requested lane.
        carrier.request_lane(&pub_online);
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.stats().lanes_open_ok == 1).await,
            "an online peer must attach on the requested lane (stats={:?})",
            carrier.stats(),
        );
        assert_eq!(carrier.lane_count(), 1);
        assert_eq!(carrier.stats().attach_ok, 1);

        carrier.shutdown();
    }

    // -------------------------------------------------------------------
    // ALIGN guard (0.0.28) — relay 平面 → ICE 平面
    // -------------------------------------------------------------------
    //
    // 上游把 relay 断连复位与 relay 状态分类都做在 per-peer `Conn` 上
    // （`conn.go:661-667` / `:848-858`）；本仓两条所有权链之间走
    // [`RelayPlaneLink`]（事件队列 + 两个状态输入）。下面这些用例驱动的是
    // **真实**的 carrier / pump / relay client（同一个 fake relay server），
    // 不是重写的桩。

    /// 模拟 WG 设备的承载表：attach / detach / 读都在**同一把锁**下——正是
    /// ICE 平面在持自己的编排锁时经 `carrier_attached` 取的那把「WG 设备锁」。
    #[derive(Default)]
    struct GuardSeamWg {
        carriers: Mutex<Vec<String>>,
    }

    impl WgPeerApplier for GuardSeamWg {
        fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
            Ok(())
        }
        fn clear(&self) {}
        fn carrier_capable(&self) -> bool {
            true
        }
        fn attach_carrier(
            &self,
            pub_key_b64: &str,
            _carrier: std::sync::Arc<dyn crate::wg_device::WgEgressCarrier>,
        ) -> Result<(), String> {
            let mut carriers = self.carriers.lock().unwrap_or_else(PoisonError::into_inner);
            if !carriers.iter().any(|k| k == pub_key_b64) {
                carriers.push(pub_key_b64.to_string());
            }
            Ok(())
        }
        fn detach_carrier(&self, pub_key_b64: &str) {
            self.carriers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|k| k != pub_key_b64);
        }
        fn carrier_attached(&self, pub_key_b64: &str) -> bool {
            self.carriers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|k| k == pub_key_b64)
        }
    }

    /// ALIGN guard 现场：真实生产 relay 路径（fake relay server + 真 relay
    /// client + 真 carrier pump）跑在一条**显式**的 relay 平面 → ICE 平面桥上，
    /// WG seam 真的持有挂上的承载。
    async fn relay_guard_fixture() -> (
        RelayTestServer,
        std::sync::Arc<GuardSeamWg>,
        std::sync::Arc<RelayCarrier>,
        std::sync::Arc<RelayPlaneLink>,
        crate::relay_client::RelayClient,
    ) {
        let server = RelayTestServer::start(TestServerConfig::default())
            .await
            .expect("fake relay server");
        let unix_base: u64 = 1_800_000_000;
        let token = relay_fabricated_token(unix_base + 86_400);
        let clock = std::sync::Arc::new(crate::relay_client::VirtualClock::new(unix_base));
        let pub_self = relay_lane_key(0xC3);
        let client = crate::relay_client::RelayClient::start(
            crate::relay_client::RelayClientConfig::new(
                &[format!("rel://127.0.0.1:{}", server.addr().port())],
                &pub_self,
                token,
            )
            .expect("relay config")
            .with_clock(clock.clone())
            .with_dialer(std::sync::Arc::new(crate::relay_client::TcpDialer)),
        )
        .expect("relay client starts");
        assert!(
            relay_wait_until(Duration::from_secs(5), || client.state() == RelayState::Ready)
                .await,
            "relay client must become Ready against the fake server"
        );
        let wg = std::sync::Arc::new(GuardSeamWg::default());
        let link = RelayPlaneLink::new();
        let carrier = RelayCarrier::new_shared(
            wg.clone() as std::sync::Arc<dyn WgPeerApplier>,
            std::sync::Arc::new(Mutex::new(HashMap::new())),
            link.clone(),
        );
        // Production arming order (relay_carrier_client_started).
        carrier.attach_client(client.clone());
        (server, wg, carrier, link, client)
    }

    /// relay 平面的**每一个**生产 detach 点都向 ICE 平面报一条 per-peer 断连
    /// （上游：每个 per-peer conn 结束 → `guard.SetRelayedConnDisconnected()`，
    /// `conn.go:661-667`），并把共享传输状态（`relayManager.Ready()`）与远端的
    /// relay 支持（`WorkerRelay.OnNewOffer`，worker_relay.go:47-53）发布出去——
    /// 后两者正是 `evalConnStatus`（`conn.go:849-852`）的分类输入。
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_plane_notifies_the_ice_plane_on_every_lane_detach() {
        let (server, wg, carrier, link, client) = relay_guard_fixture().await;
        let pub_online = relay_lane_key(0xA1);
        let pid_online = PeerId::from_wg_pubkey_string(&pub_online);
        let _online =
            relay_remote(&server, &pid_online, &relay_fabricated_token(1_800_003_600)).await;

        assert!(
            link.transport_up(),
            "the armed Ready client publishes the shared transport state"
        );
        assert!(
            link.relay_available(),
            "an armed carrier publishes the local relay service (upstream HasRelayAddress)"
        );
        assert!(!link.peer_uses_relay(&pub_online), "no OFFER/ANSWER seen yet");

        carrier.set_peers(&[pub_online.clone()]);
        carrier.ensure_pump(&tokio::runtime::Handle::current());
        // The upstream `OnNewOffer` bookkeeping: an OFFER/ANSWER carrying a
        // relay address marks the peer as relay-using (sticky).
        carrier.note_remote_relay_support(&pub_online, true);
        assert!(link.peer_uses_relay(&pub_online));
        carrier.request_lane(&pub_online);
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.lane_count() == 1).await,
            "the requested lane attaches (stats={:?})",
            carrier.stats()
        );
        assert!(wg.carrier_attached(&pub_online), "the WG seam really holds the lane");

        // (1) relay down / management revoked: `detach_all` (the pump's
        //     fail-closed arm and the sync path's revoke arm) reports the peer.
        carrier.detach_all();
        assert_eq!(link.take_relay_disconnects(), vec![pub_online.clone()]);
        assert!(!wg.carrier_attached(&pub_online), "the seam lost the lane");

        // (2) the relay CLIENT is swapped / re-armed (upstream relay
        //     reconnect): every lane closes and every peer is reported.
        carrier.request_lane(&pub_online);
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.lane_count() == 1).await,
            "the lane re-opens (stats={:?})",
            carrier.stats()
        );
        carrier.attach_client(client.clone());
        assert_eq!(
            link.take_relay_disconnects(),
            vec![pub_online.clone()],
            "re-arming the relay client closes the lane and reports it"
        );
        carrier.ensure_pump(&tokio::runtime::Handle::current());

        // (3) the peer leaves the map: the lane is detached, but no per-peer
        //     guard is left to reset (upstream destroys the whole `Conn`) — no
        //     event, and the sticky relay support goes with the peer.
        carrier.request_lane(&pub_online);
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.lane_count() == 1).await,
            "the lane re-opens again (stats={:?})",
            carrier.stats()
        );
        carrier.set_peers(&[]);
        assert!(
            link.take_relay_disconnects().is_empty(),
            "a departed peer leaves no guard reset behind"
        );
        assert!(!wg.carrier_attached(&pub_online));
        assert!(
            !link.peer_uses_relay(&pub_online),
            "the departed peer's sticky relay support goes with it"
        );

        // (4) every OFFER/ANSWER re-evaluates the remote's support (a frame
        //     without a relay address clears it), and a key outside the lane
        //     universe is refused (upstream: no `Conn`, no `WorkerRelay`).
        carrier.set_peers(&[pub_online.clone()]);
        carrier.note_remote_relay_support(&pub_online, true);
        assert!(link.peer_uses_relay(&pub_online));
        carrier.note_remote_relay_support(&pub_online, false);
        assert!(
            !link.peer_uses_relay(&pub_online),
            "an OFFER without a relay address clears the support"
        );
        let unknown = relay_lane_key(0x5A);
        carrier.note_remote_relay_support(&unknown, true);
        assert!(!link.peer_uses_relay(&unknown));

        carrier.shutdown();
        assert!(!link.transport_up(), "teardown disarms the shared transport");
        assert!(
            !link.relay_available(),
            "teardown leaves no local relay service behind"
        );
    }

    /// 终态收尾（缺陷回归）：home relay 客户端进入终态（`stop()` ⇒
    /// `RelayState::Dead`，管理面撤销 relay 的同一状态）时，pump 的**每一条**
    /// 退出路径都必须把 WG seam 上的**每一条** lane 卸掉、把共享传输发布为
    /// down，并把每个 peer 的 relay 断连报给 ICE 平面。
    ///
    /// 漏掉其中之一就是本次缺陷：lane 在 `wg_device` 里没有 TTL/lease，只有
    /// 显式 detach 才消失，于是 `carrier_attached(key)` 仍为 true → guard 仍
    /// 把 relay 当可用路径 → ICE 未连上的 peer 判 `PartiallyConnected`（预算
    /// 耗尽转每小时）而不是 `Disconnected`（激进退避）；`peer_relays` 仍列出
    /// 不存在的 lane；`take_relay_disconnects()` 为空（没有任何 per-peer 复位）。
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_pump_terminal_exit_detaches_every_lane_and_reports_it() {
        let (server, wg, carrier, link, client) = relay_guard_fixture().await;
        let pub_a = relay_lane_key(0xA1);
        let pub_b = relay_lane_key(0xB2);
        let _remote_a = relay_remote(
            &server,
            &PeerId::from_wg_pubkey_string(&pub_a),
            &relay_fabricated_token(1_800_003_600),
        )
        .await;
        let _remote_b = relay_remote(
            &server,
            &PeerId::from_wg_pubkey_string(&pub_b),
            &relay_fabricated_token(1_800_003_600),
        )
        .await;
        carrier.set_peers(&[pub_a.clone(), pub_b.clone()]);
        carrier.ensure_pump(&tokio::runtime::Handle::current());
        carrier.note_remote_relay_support(&pub_a, true);
        carrier.note_remote_relay_support(&pub_b, true);
        carrier.request_lane(&pub_a);
        carrier.request_lane(&pub_b);
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.lane_count() == 2).await,
            "both requested lanes must attach (stats={:?})",
            carrier.stats()
        );
        assert!(wg.carrier_attached(&pub_a) && wg.carrier_attached(&pub_b));
        assert!(link.transport_up(), "a Ready client keeps the shared transport published up");

        // 终态：管理面撤销 / teardown 走同一条 `stop()` → worker 退出到 `Dead`。
        client.stop();
        assert!(
            relay_wait_until(Duration::from_secs(2), || client.state() == RelayState::Dead).await,
            "the stopped relay client must reach Dead"
        );

        // ≤2 s 内四条同时成立：lane 表空、两个 key 的 WG 承载都卸掉、共享
        // 传输发布为 down、两个 key 的 relay 断连都被报出。`take_relay_disconnects`
        // 是排空的，所以跨轮次累计（生产者在 seam detach 循环之后立刻批量
        // 发布，累计只是避免踩那一瞬间）。
        let mut reported: Vec<String> = Vec::new();
        assert!(
            relay_wait_until(Duration::from_secs(2), || {
                reported.extend(link.take_relay_disconnects());
                carrier.lane_count() == 0
                    && !wg.carrier_attached(&pub_a)
                    && !wg.carrier_attached(&pub_b)
                    && !link.transport_up()
                    && reported.len() >= 2
            })
            .await,
            "the terminal pump exit must fail closed (lanes={} a={} b={} transport_up={} \
             reported={reported:?} stats={:?})",
            carrier.lane_count(),
            wg.carrier_attached(&pub_a),
            wg.carrier_attached(&pub_b),
            link.transport_up(),
            carrier.stats()
        );
        let mut expected = vec![pub_a.clone(), pub_b.clone()];
        reported.sort();
        expected.sort();
        assert_eq!(reported, expected, "each attached peer gets its per-peer relay reset");
        carrier.shutdown();
    }

    /// 终态窗口（缺陷回归）：一条 lane 的 `open_conn().await` 已经飞出去，pump
    /// 在终态退出时 `detach_all()` 干净收尾，然后这条 open 才拿到 lifecycle
    /// 完成提交——提交点必须发现该 lane 所属的 client 已经 `Dead` 并丢弃。
    ///
    /// 漏掉这一条就是孤儿 lane：pump 已经 return、carrier 没有 TTL/看门狗，
    /// 这条 lane 会一直挂在 WG seam 上（`carrier_attached(key)` 持续 true →
    /// guard 仍把 relay 当可用路径），直到下次 `attach_client` 或 teardown。
    ///
    /// 这里直接调提交点（测试可见入口）：pump 在 fixture 里**没有**启动，所以
    /// 唯一可能清理/拒绝这次提交的就是 `commit_lane_open` 自己；`Dead` 之后
    /// client 槽仍持有该 handle、peer 仍在映射里——只有终态能拒绝它。
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_lane_open_resolving_after_the_client_went_dead_is_dropped() {
        let (_server, wg, carrier, _link, client) = relay_guard_fixture().await;
        let pub_key = relay_lane_key(0xA1);
        let pid = PeerId::from_wg_pubkey_string(&pub_key);
        carrier.set_peers(&[pub_key.clone()]);
        // The lane's `via`, captured while the client is still live — exactly
        // what `ensure_lane` resolved before its await.
        let via = client.stats().current_url.expect("a Ready client has a live relay URL");

        // Premise: nothing is attached, no open is in flight.
        assert_eq!(carrier.lane_count(), 0);
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "premise: no pending open before the late commit"
        );

        // Terminal: `stop()` drives the worker to `Dead` (management revoking
        // the relay and teardown take the same path).
        client.stop();
        assert!(
            relay_wait_until(Duration::from_secs(2), || client.state() == RelayState::Dead).await,
            "the stopped relay client must reach Dead"
        );
        assert!(carrier.has_client(&client), "premise: the dead handle is still armed");
        assert_eq!(
            carrier.peers.lock().unwrap_or_else(PoisonError::into_inner).len(),
            1,
            "premise: the peer is still mapped (only the TERMINAL state may reject)"
        );

        // The lane open resolves only NOW (after the terminal detach_all).
        let committed = carrier.commit_lane_open(&pub_key, pid, client.clone(), via);
        assert!(
            !committed && carrier.lane_count() == 0 && !wg.carrier_attached(&pub_key),
            "a lane commit resolving after the client reached Dead must be dropped \
             (committed={committed} lanes={} attached={} stats={:?})",
            carrier.lane_count(),
            wg.carrier_attached(&pub_key),
            carrier.stats()
        );
        assert_eq!(carrier.lane_count(), 0, "no lane may survive on a Dead client");
        assert!(
            !wg.carrier_attached(&pub_key),
            "the WG seam must not hold a lane for a Dead client"
        );
        assert!(
            carrier.attached.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "the attached table must not gain a half-open entry"
        );
        assert!(carrier.peer_relays().is_empty(), "no lane may be reported to the ICE plane");
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "the refused commit must not leave a pending open behind"
        );
        assert!(
            carrier.lane_requests.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "the refused commit must not leave a lane request behind"
        );
        assert_eq!(carrier.stats().lanes_open_ok, 0, "the refused commit is not a successful open");
        assert_eq!(carrier.stats().attach_ok, 0, "the refused commit must not attach");

        carrier.shutdown();
    }

    /// 非终态**不**拒绝（语义保守性）：client 停在瞬时掉线的 `Reconnecting`
    /// 时，迟到的 lane open 提交照常被接受——只有终态 `Dead` 才丢。这里用
    /// 冻结 VirtualClock 上的过期 token hold 得到**稳定**的 `Reconnecting`
    /// （worker 在 token gate 上 fail-closed 停住，且不会自行前进到 Ready）。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lane_commit_while_the_relay_client_reconnects_is_still_accepted() {
        let server = RelayTestServer::start(TestServerConfig::default())
            .await
            .expect("fake relay server");
        let unix_base: u64 = 1_800_000_000;
        let clock = std::sync::Arc::new(crate::relay_client::VirtualClock::new(unix_base));
        let client = crate::relay_client::RelayClient::start(
            crate::relay_client::RelayClientConfig::new(
                &[format!("rel://127.0.0.1:{}", server.addr().port())],
                &relay_lane_key(0xC3),
                relay_fabricated_token(unix_base - 1),
            )
            .expect("relay config")
            .with_clock(clock)
            .with_dialer(std::sync::Arc::new(crate::relay_client::TcpDialer)),
        )
        .expect("relay client starts");
        assert!(
            relay_wait_until(Duration::from_secs(5), || client.state() == RelayState::Reconnecting)
                .await,
            "an expired token parks the client in the Reconnecting hold (state={:?})",
            client.state()
        );
        let wg = std::sync::Arc::new(GuardSeamWg::default());
        let carrier =
            RelayCarrier::new(wg.clone() as std::sync::Arc<dyn WgPeerApplier>);
        carrier.attach_client(client.clone());
        let pub_key = relay_lane_key(0xA1);
        carrier.set_peers(&[pub_key.clone()]);
        let via = format!("rel://127.0.0.1:{}", server.addr().port());

        assert_eq!(client.state(), RelayState::Reconnecting, "premise: still non-terminal");
        assert!(
            carrier.commit_lane_open(
                &pub_key,
                PeerId::from_wg_pubkey_string(&pub_key),
                client.clone(),
                via
            ),
            "a transiently disconnected (Reconnecting) client must NOT reject the commit"
        );
        assert_eq!(carrier.lane_count(), 1, "the lane commits during a transient outage");
        assert!(wg.carrier_attached(&pub_key), "the WG seam holds the lane");

        carrier.shutdown();
        client.stop();
    }

    /// ALIGN guard（0.0.28）锁序压力：relay 平面的生命周期转换（客户端换端
    /// 关掉所有承载、`detach_all`、网络图替换、lane 请求）与**真实 ICE pump**
    /// （分类在自己的编排锁下读 `carrier_attached`）及状态读者并发跑。
    ///
    /// relay→ICE 的输入只走 [`RelayPlaneLink`] 的纯叶锁——生产者**绝不**回调
    /// 编排，所以 carrier 的 `lifecycle`/`attached`/WG 设备锁与编排锁之间不
    /// 存在回环。若将来有人把 detach 路径改成「持 WG 设备锁时进编排锁」，
    /// 这些 join 会挂住，下面的保险丝会让用例失败而不是静默通过。
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_plane_churn_and_the_ice_pump_share_no_lock_cycle() {
        let (server, wg, carrier, link, client) = relay_guard_fixture().await;
        let rt = tokio::runtime::Handle::current();
        let pub_a = relay_lane_key(0xA1);
        let pub_b = relay_lane_key(0xB2);
        let _remote_a = relay_remote(
            &server,
            &PeerId::from_wg_pubkey_string(&pub_a),
            &relay_fabricated_token(1_800_003_600),
        )
        .await;
        let _remote_b = relay_remote(
            &server,
            &PeerId::from_wg_pubkey_string(&pub_b),
            &relay_fabricated_token(1_800_003_600),
        )
        .await;
        carrier.set_peers(&[pub_a.clone(), pub_b.clone()]);
        carrier.ensure_pump(&rt);

        // The ICE plane over the SAME bridge and the SAME WG seam.
        let mut orch = PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: std::sync::Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: std::sync::Arc::new(
                crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"),
            ),
            signal: std::sync::Arc::new(LoggingSignalExchange::default()),
            wg: wg.clone() as std::sync::Arc<dyn WgPeerApplier>,
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        });
        // Deterministic gather: the stress targets the LOCK interactions, not
        // socket supply — no extra gather thread per due beat.
        orch.set_gather_exec(std::sync::Arc::new(crate::peer_conn::InlineGatherExec));
        orch.set_relay_plane(link.clone());
        orch.set_peers(&[pub_a.clone(), pub_b.clone()]);
        orch.set_signal_ready(true);
        let orch = std::sync::Arc::new(Mutex::new(orch));

        // Enough rounds for the four threads to overlap on every forbidden
        // lock pair, while keeping this test's real-IO / log footprint tiny
        // (the whole suite shares ONE test binary).
        const ROUNDS: usize = 12;
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut threads = Vec::new();

        // (1) the real ICE pump.
        {
            let (orch, stop, done) = (orch.clone(), stop.clone(), finished.clone());
            threads.push(std::thread::spawn(move || {
                let mut now = 0u64;
                for _ in 0..ROUNDS {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    now += 10;
                    let _ = orch.lock().unwrap_or_else(PoisonError::into_inner).run_once(now);
                }
                done.fetch_add(1, Ordering::SeqCst);
            }));
        }
        // (2) the relay plane's own churn (detach / map replacement / requests)
        //     + the bridge's producer side.
        {
            let (carrier, link, stop, done) =
                (carrier.clone(), link.clone(), stop.clone(), finished.clone());
            let (a, b) = (pub_a.clone(), pub_b.clone());
            threads.push(std::thread::spawn(move || {
                for round in 0..ROUNDS {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    carrier.detach_all();
                    carrier.set_peers(&[a.clone(), b.clone()]);
                    link.set_remote_relay_support(&a, true);
                    link.set_relay_available(true);
                    link.set_transport_up(round % 2 == 0);
                    carrier.request_lane(&a);
                    carrier.request_lane(&b);
                }
                done.fetch_add(1, Ordering::SeqCst);
            }));
        }
        // (3) relay client re-arm (relay reconnect closing all lanes).
        {
            let (carrier, client, rt, stop, done) =
                (carrier.clone(), client.clone(), rt.clone(), stop.clone(), finished.clone());
            threads.push(std::thread::spawn(move || {
                for _ in 0..ROUNDS {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    carrier.attach_client(client.clone());
                    carrier.ensure_pump(&rt);
                }
                done.fetch_add(1, Ordering::SeqCst);
            }));
        }
        // (4) status readers (the non-blocking carrier probes + the bridge).
        {
            let (carrier, link, orch, stop, done) =
                (carrier.clone(), link.clone(), orch.clone(), stop.clone(), finished.clone());
            threads.push(std::thread::spawn(move || {
                for _ in 0..ROUNDS {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = carrier.lane_count_try();
                    let _ = carrier.peer_relays();
                    let _ = carrier.stats();
                    let _ = link.transport_up();
                    let _ = link.take_relay_disconnects();
                    let _ = orch.lock().unwrap_or_else(PoisonError::into_inner).summary();
                    std::thread::yield_now();
                }
                done.fetch_add(1, Ordering::SeqCst);
            }));
        }

        // Bounded completion: a lock cycle fails on the fuse (and the stop flag
        // releases any survivor instead of hanging the harness forever).
        let deadline = Instant::now() + Duration::from_secs(20);
        while finished.load(Ordering::SeqCst) < 4 {
            if Instant::now() >= deadline {
                stop.store(true, Ordering::Relaxed);
                panic!(
                    "lock cycle suspected: relay-plane churn + ICE pump did not finish \
                     within the fuse (stats={:?})",
                    carrier.stats()
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for t in threads {
            let _ = t.join();
        }
        carrier.shutdown();
    }

    /// 定序熵源（与 peer_conn 的 guard 用例同法）：钉住每 peer 的 timeout 与
    /// 每跳的 ±10% 抖动，才能逐值断言 800 ms。
    struct FixedGuardRng(f64);
    impl crate::backoff::Rng for FixedGuardRng {
        fn next_uniform(&mut self) -> f64 {
            self.0
        }
    }

    /// **端到端**（真 carrier + 真 carrier pump + 真编排）：relay 平面卸下一条
    /// 承载 → 事件经**同一枚** [`RelayPlaneLink`]（生产构造里
    /// `ConnectorShared::relay_plane` 同时交给 carrier 与编排）到达 ICE 泵 →
    /// 该 peer 的 guard 复位到 800 ms 且预算归零——上游
    /// `conn.go:661-667` → `guard.go:141-146`。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_real_lane_detach_resets_the_orchestrator_guard_through_the_shared_bridge() {
        let (server, wg, carrier, link, _client) = relay_guard_fixture().await;
        let pub_online = relay_lane_key(0xA1);
        let pid_online = PeerId::from_wg_pubkey_string(&pub_online);
        let _online =
            relay_remote(&server, &pid_online, &relay_fabricated_token(1_800_003_600)).await;

        let mut deps_orch = PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: std::sync::Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: std::sync::Arc::new(
                crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"),
            ),
            signal: std::sync::Arc::new(LoggingSignalExchange::default()),
            wg: wg.clone() as std::sync::Arc<dyn WgPeerApplier>,
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        });
        deps_orch.set_gather_exec(std::sync::Arc::new(crate::peer_conn::InlineGatherExec));
        deps_orch.set_guard_rng(Box::new(FixedGuardRng(0.5)));
        deps_orch.set_relay_plane(link.clone());
        deps_orch.set_peers(&[pub_online.clone()]);
        deps_orch.set_signal_ready(true);
        let orch = std::sync::Arc::new(Mutex::new(deps_orch));

        // The production relay path brings the lane up for the SAME peer.
        carrier.set_peers(&[pub_online.clone()]);
        carrier.note_remote_relay_support(&pub_online, true);
        carrier.request_lane(&pub_online);
        carrier.ensure_pump(&tokio::runtime::Handle::current());
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.lane_count() == 1).await,
            "the lane attaches (stats={:?})",
            carrier.stats()
        );
        assert!(wg.carrier_attached(&pub_online));

        // Park the peer on the hourly budget: relay up + ICE down = partial.
        // The classification/budget/schedule arithmetic is pinned in
        // `crate::peer_conn`'s own guard tests (full field access); here the
        // point is that the REAL relay plane's detach reaches that guard
        // through the SHARED bridge — observed on the public retry token.
        let mut at = 0u64;
        for _ in 0..120 {
            at += 1_000;
            let _ = orch
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .run_once(at);
            let mode = orch
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .peer_ice_detail(&pub_online)
                .expect("peer")
                .ice_retry;
            if mode == crate::peer_conn::IceRetryMode::Hourly {
                break;
            }
        }
        assert_eq!(
            orch.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .peer_ice_detail(&pub_online)
                .expect("peer")
                .ice_retry,
            crate::peer_conn::IceRetryMode::Hourly,
            "the partial budget parks the peer on the hourly ticker"
        );

        // The RELAY plane really detaches the lane (relay down / revoked).
        carrier.detach_all();
        assert!(!wg.carrier_attached(&pub_online));
        let _ = orch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .run_once(at + 10);
        assert_eq!(
            orch.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .peer_ice_detail(&pub_online)
                .expect("peer")
                .ice_retry,
            crate::peer_conn::IceRetryMode::Fast,
            "the real lane detach resets the hourly mode through the shared bridge"
        );
        carrier.shutdown();
    }

    /// Refresh the relay session's liveness with ONE real inbound frame and
    /// wait until the client processed it (`relay_client.rs` §5: 35s without
    /// inbound ⇒ the session is declared dead). Used before every injected
    /// time jump that is not itself short enough.
    async fn relay_liveness_ping(
        client: &crate::relay_client::RelayClient,
        remote: &mut crate::ws::WsClient<tokio::net::TcpStream>,
        self_id: &PeerId,
    ) {
        let before = client.stats().transport_rx_bytes;
        remote
            .write_binary(
                &crate::relay::Frame::Transport {
                    peer_id: self_id.clone(),
                    payload: vec![0x5A],
                }
                .encode()
                .expect("liveness frame encodes"),
            )
            .await
            .expect("liveness frame send");
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                client.stats().transport_rx_bytes > before
            })
            .await,
            "the relay session must stay alive across the injected time jump"
        );
    }

    /// Advance the injected clock by one hour WITHOUT letting the §5 keepalive
    /// watchdog kill the relay session: `relay_client.rs` declares the session
    /// dead after 35s without inbound, so a single hour-long jump would end the
    /// session and make any "no retry" assertion vacuous. Each 30s slice is
    /// followed by a liveness frame; the wait on `transport_rx_bytes` proves
    /// the client PROCESSED it before the next slice (ordering matters — the
    /// watchdog re-reads `last_inbound` on every wake).
    async fn relay_advance_an_hour(
        clock: &crate::relay_client::VirtualClock,
        client: &crate::relay_client::RelayClient,
        remote: &mut crate::ws::WsClient<tokio::net::TcpStream>,
        self_id: &PeerId,
    ) {
        let step = Duration::from_secs(30);
        let mut advanced = Duration::ZERO;
        while advanced < Duration::from_secs(3_600) {
            clock.advance(step);
            advanced += step;
            relay_liveness_ping(client, remote, self_id).await;
        }
    }

    /// THE 0018 REGRESSION: an already-connected peer's inbound frame must be
    /// ingested in bounded real time (far below the 30s §4.1 window) even
    /// while ANOTHER peer's lane open is pending. The pre-fix pump ran
    /// `ensure_lanes` sequentially to completion BEFORE pumping, so the
    /// pending open parked the whole pump for the open budget per pass.
    /// Both lanes are requested the way production requests them — a received
    /// OFFER/ANSWER (`RelayCarrier::request_lane`, upstream
    /// `WorkerRelay.OnNewOffer`, worker_relay.go:44-90).
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_pump_ingests_inbound_while_another_lane_open_is_still_pending() {
        let (server, clock, carrier, wg, client) = relay_starvation_fixture().await;

        let pub_online = relay_lane_key(0xA1);
        let pub_silent = relay_lane_key(0xB2);
        let pub_self = relay_lane_key(0xC3);
        let pid_online = PeerId::from_wg_pubkey_string(&pub_online);
        let pid_self = PeerId::from_wg_pubkey_string(&pub_self);

        // The ONLINE peer authenticates BEFORE the client subscribes: its
        // open_conn resolves immediately. The SILENT peer never shows up: its
        // open_conn parks until the (frozen) injected clock crosses the §4.1
        // budget — a deterministic stand-in for 0018's never-online peers.
        let mut online =
            relay_remote(&server, &pid_online, &relay_fabricated_token(1_800_003_600)).await;

        // Lane universe ORDER mirrors 0018: a connected peer listed before a
        // dead one. Production wiring: the pump task via `ensure_pump`, and
        // the lane requests a received OFFER/ANSWER produces
        // (`RelayCarrier::request_lane` ≡ upstream `WorkerRelay.OnNewOffer`,
        // worker_relay.go:44-90) — the map alone opens nothing.
        carrier.set_peers(&[pub_online.clone(), pub_silent.clone()]);
        carrier.request_lane(&pub_online);
        carrier.request_lane(&pub_silent);
        carrier.ensure_pump(&tokio::runtime::Handle::current());

        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.stats().lanes_open_ok == 1).await,
            "the online peer's lane must attach (stats={:?})",
            carrier.stats(),
        );

        // Inbound from the online peer while the silent peer's open parks.
        online
            .write_binary(
                &crate::relay::Frame::Transport {
                    peer_id: pid_self.clone(),
                    payload: vec![1, 2, 3, 4],
                }
                .encode()
                .expect("frame encodes"),
            )
            .await
            .expect("online peer sends transport");

        // The frame REACHED the client (its reader is independent of the pump)
        // — the starvation under test is between the client queue and WG.
        assert!(
            relay_wait_until(Duration::from_secs(2), || client.stats().transport_rx_bytes >= 4)
                .await,
            "fixture broken: the frame never arrived at the relay client"
        );

        // THE ASSERTION: ingest in bounded real time, DURING the pending open.
        assert!(
            relay_wait_until(Duration::from_secs(2), || carrier.stats().frames_in == 1).await,
            "inbound frame starved behind a pending lane open (stats={:?})",
            carrier.stats(),
        );
        {
            let inbound = wg.inbound.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(inbound.len(), 1, "exactly one frame must reach the WG seam");
            assert_eq!(inbound[0].0, pub_online, "frame keyed by the sender's WG pubkey");
            assert_eq!(inbound[0].1, vec![1, 2, 3, 4]);
        }
        assert_eq!(
            carrier.stats().lanes_open_failed, 0,
            "the silent open must STILL be pending — this proved ingestion DURING the wait (stats={:?})",
            carrier.stats(),
        );

        // Unblock the parked open the deterministic way: virtual time crosses
        // the §4.1 budget → typed timeout → backoff; nothing else breaks.
        clock.advance(OPEN_CONN_TIMEOUT + Duration::from_secs(1));
        assert!(
            relay_wait_until(Duration::from_secs(5), || carrier.stats().lanes_open_failed == 1)
                .await,
            "the parked open must time out once virtual time crosses its budget (stats={:?})",
            carrier.stats(),
        );
        assert_eq!(carrier.stats().last_open_error, Some("open-conn-timeout"));

        // The pump survived the timeout: the next frame still flows bounded.
        online
            .write_binary(
                &crate::relay::Frame::Transport {
                    peer_id: pid_self.clone(),
                    payload: vec![9, 9],
                }
                .encode()
                .expect("frame encodes"),
            )
            .await
            .expect("online peer sends transport");
        assert!(
            relay_wait_until(Duration::from_secs(2), || carrier.stats().frames_in == 2).await,
            "pump must keep ingesting after a lane-open timeout (stats={:?})",
            carrier.stats(),
        );

        // Unknown sender end-to-end: counted, NEVER fed to the WG seam.
        let pid_stranger = PeerId::from_wg_pubkey_string(&relay_lane_key(0xDD));
        let mut stranger =
            relay_remote(&server, &pid_stranger, &relay_fabricated_token(1_800_003_600)).await;
        stranger
            .write_binary(
                &crate::relay::Frame::Transport {
                    peer_id: pid_self.clone(),
                    payload: vec![7u8; 16],
                }
                .encode()
                .expect("frame encodes"),
            )
            .await
            .expect("stranger sends transport");
        assert!(
            relay_wait_until(Duration::from_secs(2), || carrier.stats().frames_in_unknown == 1)
                .await,
            "unknown sender must be counted (stats={:?})",
            carrier.stats(),
        );
        assert_eq!(
            wg.inbound.lock().unwrap_or_else(PoisonError::into_inner).len(),
            2,
            "unknown sender must NOT reach the WG seam (only the two online-peer frames may)"
        );
        assert!(
            wg.inbound
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .all(|(k, _)| *k == pub_online),
            "every fed frame must be keyed by the online peer"
        );

        carrier.shutdown();
    }

    /// The pending lane open must END on peer removal and on connector stop:
    /// no late attach for a removed peer, no resurrected lane after teardown.
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_pump_pending_lane_open_ends_on_peer_removal_and_on_stop() {
        let (server, _clock, carrier, wg, _client) = relay_starvation_fixture().await;

        let pub_silent = relay_lane_key(0xB2);
        let pid_silent = PeerId::from_wg_pubkey_string(&pub_silent);

        carrier.set_peers(&[pub_silent.clone()]);
        // The lane request a received OFFER/ANSWER produces
        // (`RelayCarrier::request_lane`), not the bare map — upstream opens a
        // conn only from `WorkerRelay.OnNewOffer` (worker_relay.go:44-90).
        carrier.request_lane(&pub_silent);
        carrier.ensure_pump(&tokio::runtime::Handle::current());

        // The open actually went out (server saw the subscribe) and parks.
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                server.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            })
            .await,
            "the pending open must reach the server as a SubscribePeerState"
        );
        assert_eq!(carrier.stats().lanes_open_ok, 0);

        // Peer removal while the open is pending … then the peer comes
        // online: a surviving open would attach a lane for a REMOVED peer.
        carrier.set_peers(&[]);
        assert!(
            server.set_peer_online(&pid_silent, true),
            "came-online must fire to the registered subscriber"
        );
        assert!(
            relay_stays_false_for(Duration::from_millis(700), || {
                carrier.stats().lanes_open_ok > 0
                    || carrier.lane_count() > 0
                    || !wg.attached.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
            })
            .await,
            "a removed peer's pending open must not attach after removal"
        );
        assert_eq!(carrier.lane_count(), 0);

        // Connector-stop shape: went-offline first (the §4.1 came-online
        // interest is one-shot in faithful mode), a fresh open goes out for
        // the re-added peer because a NEW OFFER/ANSWER arrived for it, then
        // teardown aborts it — the peer coming online afterwards must never
        // produce a late attach.
        assert!(server.set_peer_online(&pid_silent, false), "went-offline must fire");
        carrier.set_peers(&[pub_silent.clone()]);
        carrier.request_lane(&pub_silent);
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                server.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 2
            })
            .await,
            "a fresh open must go out for the re-added peer"
        );
        carrier.shutdown();
        assert!(server.set_peer_online(&pid_silent, true), "came-online must fire again");
        assert!(
            relay_stays_false_for(Duration::from_millis(700), || {
                carrier.stats().lanes_open_ok > 0
                    || carrier.lane_count() > 0
                    || !wg.attached.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
            })
            .await,
            "a stopped connector's pending open must not attach after teardown"
        );
        assert_eq!(carrier.lane_count(), 0);
    }

    // -------------------------------------------------------------------
    // 0018 follow-up (T0 review) — lane-open COMMIT atomicity
    // -------------------------------------------------------------------
    //
    // The open task's COMMIT (validity re-check + WG attach + attached-table
    // insert) must be mutually exclusive with every invalidating transition
    // (shutdown / client swap / peer removal). These tests park the commit
    // INSIDE the probe seam's attach_carrier and interleave a concurrent
    // teardown from another thread — the exact "passed the await, mid-commit"
    // window an abort cannot cancel.

    /// Probe seam whose `attach_carrier` parks on a gate: models "open
    /// resolved, check passed, attach in flight". `active` is the
    /// attach−detach BALANCE — the attach history alone would mislead
    /// (attached-then-detached is not residue).
    #[derive(Default)]
    struct GatedCommitWg {
        /// Handshake: set (and signalled) BEFORE the commit parks, so the
        /// test waits for "parked at the gate" — a verified premise, not an
        /// inference from "attach entered".
        at_gate: AtomicBool,
        /// Set when the commit is about to RETURN from attach_carrier
        /// (gate released, or its own long fuse expired): past this point
        /// "the commit is still parked" is no longer a valid premise.
        commit_returned: AtomicBool,
        gate: std::sync::Mutex<bool>,
        gate_cv: std::sync::Condvar,
        active: std::sync::Mutex<std::collections::HashSet<String>>,
    }

    impl GatedCommitWg {
        fn release_gate(&self) {
            let mut held = self.gate.lock().unwrap();
            *held = true;
            self.gate_cv.notify_all();
        }

        /// Premise check for the negative windows: the teardown race is
        /// only under test while the commit is genuinely parked here.
        fn commit_still_parked(&self) -> bool {
            !self.commit_returned.load(Ordering::SeqCst)
        }
    }

    impl WgPeerApplier for GatedCommitWg {
        fn apply_peers(&self, _: &[WgPeerEntry]) -> Result<(), String> {
            Ok(())
        }
        fn clear(&self) {}
        fn carrier_capable(&self) -> bool {
            true
        }
        fn attach_carrier(
            &self,
            pub_key_b64: &str,
            _carrier: std::sync::Arc<dyn crate::wg_device::WgEgressCarrier>,
        ) -> Result<(), String> {
            // Signal BEFORE parking: the test may proceed as soon as the
            // commit is verifiably at the gate.
            self.at_gate.store(true, Ordering::SeqCst);
            self.gate_cv.notify_all();
            // Park until the test releases the gate (bounded so a broken
            // test cannot hang the suite). The fuse is ~100x the 300ms
            // negative windows so it must never be the event that ends a
            // healthy window; if it ever fires first, the tests report
            // premise-broken instead of a bogus mutex failure.
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut held = self.gate.lock().unwrap();
            while !*held && Instant::now() < deadline {
                let (guard, _) =
                    self.gate_cv.wait_timeout(held, Duration::from_millis(100)).unwrap();
                held = guard;
            }
            self.active.lock().unwrap().insert(pub_key_b64.to_string());
            // The commit is leaving the park: invalidate the "still parked"
            // premise from here on.
            self.commit_returned.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn detach_carrier(&self, pub_key_b64: &str) {
            self.active.lock().unwrap().remove(pub_key_b64);
        }
    }

    async fn relay_commit_race_fixture(
    ) -> (
        RelayTestServer,
        std::sync::Arc<GatedCommitWg>,
        std::sync::Arc<RelayCarrier>,
        crate::relay_client::RelayClient,
    ) {
        let server = RelayTestServer::start(TestServerConfig::default())
            .await
            .expect("fake relay server");
        let unix_base: u64 = 1_800_000_000;
        let token = relay_fabricated_token(unix_base + 3_600);
        let clock = std::sync::Arc::new(crate::relay_client::VirtualClock::new(unix_base));
        let pub_self = relay_lane_key(0xC3);
        let client = crate::relay_client::RelayClient::start(
            crate::relay_client::RelayClientConfig::new(
                &[format!("rel://127.0.0.1:{}", server.addr().port())],
                &pub_self,
                token,
            )
            .expect("relay config")
            .with_clock(clock.clone())
            .with_dialer(Arc::new(crate::relay_client::TcpDialer)),
        )
        .expect("relay client starts");
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                client.state() == RelayState::Ready
            })
            .await,
            "relay client must become Ready against the fake server"
        );
        let wg = std::sync::Arc::new(GatedCommitWg::default());
        let carrier = RelayCarrier::new(wg.clone() as std::sync::Arc<dyn WgPeerApplier>);
        (server, wg, carrier, client)
    }

    /// Drive one silent peer's lane open into the commit so it parks inside
    /// the probe seam's attach_carrier. Returns once came-online fired; the
    /// "commit is verifiably PARKED at the gate" premise is established by
    /// [`relay_parked_commit_interleave`]'s handshake, not inferred here.
    async fn relay_park_commit_mid_attach(
        server: &RelayTestServer,
        _wg: &GatedCommitWg,
        carrier: &std::sync::Arc<RelayCarrier>,
        client: &crate::relay_client::RelayClient,
    ) {
        let pub_silent = relay_lane_key(0xB2);
        let pid_silent = PeerId::from_wg_pubkey_string(&pub_silent);
        carrier.set_peers(&[pub_silent.clone()]);
        carrier.attach_client(client.clone());
        // The lane request a received OFFER/ANSWER produces (production
        // trigger: upstream `WorkerRelay.OnNewOffer`, worker_relay.go:44-90)
        // — recorded AFTER arming, as on the wire (arming forgets requests).
        carrier.request_lane(&pub_silent);
        carrier.ensure_pump(&tokio::runtime::Handle::current());

        // The open goes out; the peer comes online; open_conn resolves Ok;
        // the commit parks inside the probe seam's attach_carrier.
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                server.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            })
            .await,
            "the open must reach the server as a SubscribePeerState"
        );
        assert!(
            server.set_peer_online(&pid_silent, true),
            "came-online must fire to the registered subscriber"
        );
    }

    /// Drive the teardown-vs-parked-commit interleaving on a REAL OS thread,
    /// NOT the tokio runtime. Every wait below is an Instant-deadline poll:
    /// the parked commit's worker thread blocks in the gate condvar and can
    /// pin the runtime's timer driver, so a runtime-side wait here would
    /// stall with it (observed: a 20ms poll left unscheduled for the full
    /// 30s gate fuse) and turn the gate fuse into the release event. Kernel
    /// threads, mutexes and condvars are immune to that stall.
    ///
    /// Returns `Err` = premise-broken or honest timeout; `Ok` carries
    /// (pred stayed false through the negative window, teardown completed).
    fn relay_parked_commit_interleave(
        wg: std::sync::Arc<GatedCommitWg>,
        teardown: impl FnOnce() + Send + 'static,
        done: std::sync::Arc<AtomicBool>,
    ) -> Result<(bool, bool), String> {
        // 1. Handshake: wait until the commit signals it is AT the gate.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !wg.at_gate.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return Err(
                    "premise not established: the lane-open commit never reached the \
                     attach gate (honest timeout)"
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // 2. Premise: the commit must still be parked (not blown through).
        if !wg.commit_still_parked() {
            return Err(
                "premise broken: the commit already RETURNED from the attach gate \
                 before the test could interleave — mutual exclusion is not under \
                 test in this run"
                    .into(),
            );
        }
        // 3. Teardown contender: blocks on the lifecycle mutex the parked
        // commit holds.
        std::thread::spawn(teardown);
        // 4. Negative window (300ms ≪ 30s gate fuse, so the fuse can never
        // be the release event of a healthy window). Pred-first: a starved
        // poll still observes at least once.
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut stayed = true;
        loop {
            if done.load(Ordering::SeqCst) {
                stayed = false;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if !stayed && !wg.commit_still_parked() {
            return Err(
                "premise broken: the commit un-parked (gate fuse) during the \
                 negative window, releasing the lifecycle lock — the teardown \
                 completion is the documented fuse release, not a mutex failure"
                    .into(),
            );
        }
        // 5. Release the gate; the serialized teardown must now complete.
        wg.release_gate();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if done.load(Ordering::SeqCst) {
                return Ok((stayed, true));
            }
            if Instant::now() >= deadline {
                return Ok((stayed, false));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The commit is mid-attach when shutdown runs: teardown must serialize
    /// against the commit — no lane may survive, no unmanaged pending open.
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_lane_open_commit_is_atomic_against_shutdown() {
        let (server, wg, carrier, client) = relay_commit_race_fixture().await;
        relay_park_commit_mid_attach(&server, &wg, &carrier, &client).await;

        let stop_done = Arc::new(AtomicBool::new(false));
        let stop_flag = stop_done.clone();
        let carrier_for_stop = carrier.clone();
        let wg_for_interleave = wg.clone();
        // The whole interleaving (handshake → premise → negative window →
        // gate release → completion wait) runs on a real thread with
        // Instant-deadline polls; see relay_parked_commit_interleave.
        let (stayed, completed) = relay_parked_commit_interleave(
            wg_for_interleave,
            move || {
                carrier_for_stop.shutdown();
                stop_flag.store(true, Ordering::SeqCst);
            },
            stop_done,
        )
        .unwrap_or_else(|msg| panic!("{msg}"));
        assert!(
            stayed,
            "shutdown completed while a lane-open commit was mid-attach (no mutual exclusion)"
        );
        assert!(
            completed,
            "shutdown must complete once the commit gate is released (honest timeout)"
        );
        assert!(
            wg.active.lock().unwrap().is_empty(),
            "a late lane-open commit must not resurrect a lane past shutdown"
        );
        assert_eq!(carrier.lane_count(), 0, "no lane may survive shutdown");
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "no unmanaged pending open may survive shutdown"
        );
    }

    /// Same race against a client swap: the old client's mid-commit open
    /// must never land a lane on the swapped-in carrier.
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_lane_open_commit_is_atomic_against_client_swap() {
        let (server, wg, carrier, client) = relay_commit_race_fixture().await;
        relay_park_commit_mid_attach(&server, &wg, &carrier, &client).await;

        let pub_self2 = relay_lane_key(0xC4);
        let clock2 = Arc::new(crate::relay_client::VirtualClock::new(1_800_000_000));
        let client2 = crate::relay_client::RelayClient::start(
            crate::relay_client::RelayClientConfig::new(
                &[format!("rel://127.0.0.1:{}", server.addr().port())],
                &pub_self2,
                relay_fabricated_token(1_800_003_600),
            )
            .expect("relay config 2")
            .with_clock(clock2)
            .with_dialer(Arc::new(crate::relay_client::TcpDialer)),
        )
        .expect("second relay client starts");

        let swap_done = Arc::new(AtomicBool::new(false));
        let swap_flag = swap_done.clone();
        let carrier_for_swap = carrier.clone();
        let client2_for_swap = client2.clone();
        let wg_for_interleave = wg.clone();
        // Same real-thread interleaving contract as the shutdown twin above.
        let (stayed, completed) = relay_parked_commit_interleave(
            wg_for_interleave,
            move || {
                carrier_for_swap.attach_client(client2_for_swap);
                swap_flag.store(true, Ordering::SeqCst);
            },
            swap_done,
        )
        .unwrap_or_else(|msg| panic!("{msg}"));
        assert!(
            stayed,
            "client swap completed while a lane-open commit was mid-attach (no mutual exclusion)"
        );
        assert!(
            completed,
            "client swap must complete once the commit gate is released (honest timeout)"
        );
        assert!(
            wg.active.lock().unwrap().is_empty(),
            "the old client's late commit must not leave a lane behind"
        );
        assert_eq!(carrier.lane_count(), 0);
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "no unmanaged pending open may survive a client swap"
        );
        assert!(carrier.has_client(&client2), "the carrier must serve the new client");
        assert!(!carrier.has_client(&client), "the old client must be disarmed");
        carrier.shutdown();
    }

    /// Generational pending-open bookkeeping (T0-0018 follow-up): an old
    /// task's late unregister must never evict a NEWER registration of the
    /// same key — that would orphan the new task from abort/shutdown
    /// bookkeeping and break per-peer single-flight.
    #[tokio::test]
    async fn pending_open_unregister_is_generational() {
        let carrier = RelayCarrier::new(
            Arc::new(CarrierProbeWg::default()) as std::sync::Arc<dyn WgPeerApplier>
        );
        // Two registered "opens" for the same key: gen 1 (an old task that
        // got drained and is finishing late) and gen 2 (the current task).
        let h1 = tokio::spawn(std::future::pending::<()>());
        let h2 = tokio::spawn(std::future::pending::<()>());
        {
            let mut pending = carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner);
            pending.insert("k".to_string(), (1, h1));
            pending.insert("k".to_string(), (2, h2));
        }
        // The OLD task finishes late: its unregister must NOT evict gen 2.
        carrier.finish_open("k", 1);
        assert_eq!(
            carrier
                .pending_opens
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get("k")
                .map(|(g, _)| *g),
            Some(2),
            "a stale generation must not unregister the newer pending open"
        );
        // The newer entry is still managed: shutdown drains and aborts it.
        carrier.shutdown();
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "shutdown must drain the current pending open"
        );
        // And the matching generation still unregisters its own entry.
        let h3 = tokio::spawn(std::future::pending::<()>());
        {
            let mut pending = carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner);
            pending.insert("k".to_string(), (3, h3));
        }
        carrier.finish_open("k", 3);
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "a matching generation must unregister its own entry"
        );
    }

    /// Registration atomicity + lifecycle gate (T0 residual): a spawn pass
    /// registers exactly ONE pending open per requested peer, and a SECOND
    /// OFFER/ANSWER arriving while that open is in flight NEITHER duplicates
    /// NOR overwrites the registration (upstream `AsyncOfferListener` keeps
    /// the latest offer while the callback runs, handshaker_listener.go:29-53)
    /// — and a pass after shutdown registers nothing (unarmed gate).
    #[tokio::test(flavor = "multi_thread")]
    async fn pending_open_registration_is_atomic_and_gated() {
        let (_server, _clock, carrier, _wg, client) = relay_starvation_fixture().await;
        let pub_silent = relay_lane_key(0xB2);

        // The fixture arms the carrier; disarm it to exercise the gate.
        carrier.shutdown();

        // Unarmed: a requested lane open must register nothing.
        carrier.set_peers(&[pub_silent.clone()]);
        carrier.request_lane(&pub_silent);
        carrier.spawn_requested_lanes();
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "an unarmed carrier must not register lane opens"
        );

        // Armed: the requested open registers once; a second offer for the
        // same peer while it is in flight must not duplicate or overwrite it.
        carrier.attach_client(client.clone());
        carrier.request_lane(&pub_silent);
        carrier.spawn_requested_lanes();
        let gen_after_first = {
            let pending = carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(pending.len(), 1, "the first pass must register exactly one open");
            pending.values().next().map(|(g, _)| *g)
        };
        carrier.request_lane(&pub_silent);
        carrier.spawn_requested_lanes();
        {
            let pending = carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(
                pending.len(),
                1,
                "a second pass must not register a duplicate pending open"
            );
            assert_eq!(
                pending.values().next().map(|(g, _)| *g),
                gen_after_first,
                "a second pass must not overwrite the registered generation"
            );
        }
        assert!(
            carrier
                .lane_requests
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&pub_silent),
            "the offer that arrived during an in-flight open must stay queued for \
             the coalesced follow-up"
        );

        // Teardown drains the registration; a post-shutdown pass stays empty.
        carrier.shutdown();
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "shutdown must drain the pending open"
        );
        carrier.request_lane(&pub_silent);
        carrier.spawn_requested_lanes();
        assert!(
            carrier.pending_opens.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
            "a pass on a disarmed carrier must not register lane opens"
        );
    }

    // -------------------------------------------------------------------
    // N13-D3 — per-peer relay server (controller-based meeting point)
    // -------------------------------------------------------------------

    /// The official `isController` rule (conn.go:1040-1042): the REMOTE is
    /// the controller — and its advertised relay the meeting point — exactly
    /// when its WG public key sorts ABOVE ours. Same asymmetric string
    /// compare the ICE layer uses, so both sides agree without negotiation.
    #[test]
    fn remote_controller_is_the_higher_wg_public_key() {
        let low = relay_lane_key(0x10);
        let high = relay_lane_key(0x50);
        assert!(!remote_is_controller(&high, &low), "a lower remote key means WE control");
        assert!(remote_is_controller(&low, &high), "a higher remote key means the remote controls");
        assert!(!remote_is_controller(&low, &low), "equal keys are not 'the remote controls'");
    }

    /// The per-peer relay choice is CONTROLLER-based — never "always the
    /// remote's advertised URL" (which would break our own controller role)
    /// and never "always home" (which would ignore the controller's meet
    /// point):
    /// - we control → OUR relay, even when the peer advertises another one;
    /// - the remote controls → the URL it advertised, UNLESS that URL IS our
    ///   live home relay (canonical compare: scheme case and default ports
    ///   normalize) or, with no live session yet, it is one of our configured
    ///   URLs (the dial round may land there);
    /// - nothing / an unparseable advertisement → home (our long-standing
    ///   single-relay shape; upstream would skip the relay lane entirely).
    #[test]
    fn relay_choice_follows_the_controller_and_is_never_unconditional() {
        let configured = vec![
            crate::relay_client::RelayUrl::parse("rel://home.example").expect("configured home"),
        ];
        let other = crate::relay_client::RelayUrl::parse("rels://ctrl.example").expect("peer relay");
        let live = Some("rel://home.example:80"); // canonical form of the configured home

        // we control: the peer's advertisement is NOT the meeting point
        assert_eq!(
            choose_relay_url(Some("rels://ctrl.example"), false, live, &configured),
            RelayChoice::Home
        );
        // the remote controls and advertises a DIFFERENT relay
        assert_eq!(
            choose_relay_url(Some("rels://ctrl.example"), true, live, &configured),
            RelayChoice::Foreign(other.clone())
        );
        // the remote controls but advertises OUR live relay, spelled with a
        // different scheme case / default port → canonical compare says home
        assert_eq!(
            choose_relay_url(Some("RELS://home.example"), true, Some("rels://home.example:443"), &configured),
            RelayChoice::Home
        );
        assert_eq!(
            choose_relay_url(Some("rel://home.example"), true, live, &configured),
            RelayChoice::Home
        );
        // no live session yet: an advertisement inside our configured set is
        // still home
        assert_eq!(
            choose_relay_url(Some("rel://home.example:80"), true, None, &configured),
            RelayChoice::Home
        );
        // nothing advertised / unparseable → home, never a blind foreign dial
        assert_eq!(choose_relay_url(None, true, live, &configured), RelayChoice::Home);
        assert_eq!(choose_relay_url(Some("not-a-relay-url"), true, live, &configured), RelayChoice::Home);
    }

    /// An OFFER/ANSWER frame exactly as the signal worker hands it to the
    /// receive path (the `SignalLinkEvent::Message` body).
    fn relay_offer_from(peer_key: &str, advertised: Option<&str>) -> SignalMessage {
        SignalMessage {
            from_key: peer_key.to_string(),
            remote_key: relay_lane_key(0x40),
            kind: crate::signal::proto::body::Type::Offer,
            payload: "ufrag:pwd".to_string(),
            wg_listen_port: 51820,
            net_bird_version: String::new(),
            session_id: None,
            relay_server_address: advertised.map(str::to_string),
        }
    }

    /// Replay the peer guard's re-offers while waiting for a lane: upstream's
    /// guard re-sends OFFERs on its backoff ladder while the peer conn is not
    /// connected (`guard.go:118-139` → `guard.go:186-210` → `conn.go:686-692`)
    /// and THAT is what produces the next relay `OpenConn` after a failed one
    /// (`WorkerRelay.OnNewOffer`, worker_relay.go:44-90 — the relay path
    /// itself has no timer). Re-routing the same OFFER is exactly what the
    /// wire delivers; the request is consumed per attempt (and coalesced
    /// while one is in flight), so a re-offer never opens two lanes.
    async fn relay_reoffers_until(
        fx: &RelayWiringFixture,
        keys: &[String],
        advertised: Option<&str>,
        fuse: Duration,
        mut pred: impl FnMut() -> bool,
    ) -> bool {
        let ice = fx.shared.ice.get().expect("orchestrator").clone();
        let deadline = Instant::now() + fuse;
        loop {
            if pred() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            for key in keys {
                route_signal_message(
                    &ice,
                    &fx.shared.relay_ads,
                    fx.shared.relay_carrier.get(),
                    &relay_offer_from(key, advertised),
                );
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    fn relay_wiring_attach(
        clock: Arc<crate::relay_client::VirtualClock>,
        wg_pubkey_b64: &str,
    ) -> RelayAttach {
        RelayAttach {
            wg_pubkey_b64: wg_pubkey_b64.to_string(),
            peer_auth_key: None,
            materials: Arc::new(RelayMaterials {
                clock,
                dialer: Arc::new(crate::relay_client::TcpDialer),
                tls: None, // rel:// loopback topology only (spec §1.1)
            }),
        }
    }

    /// N13-D3 fixture: a REAL home relay client (Ready against `home`), the
    /// carrier armed through the production relay-sync path (shared
    /// advertisement map + foreign spawn context) and a carrier-capable
    /// recording WG seam. The two relay seams `ConnectorHandle::
    /// spawn_with_relay` fills are filled here the same way.
    struct RelayWiringFixture {
        home: RelayTestServer,
        foreign: RelayTestServer,
        shared: Arc<ConnectorShared>,
        wg: Arc<CarrierProbeWg>,
        carrier: Arc<RelayCarrier>,
        home_client: crate::relay_client::RelayClient,
        local_key: String,
        home_canonical: String,
        foreign_canonical: String,
    }

    async fn relay_wiring_fixture() -> RelayWiringFixture {
        let home = RelayTestServer::start(TestServerConfig::default()).await.expect("home relay");
        let foreign =
            RelayTestServer::start(TestServerConfig::default()).await.expect("foreign relay");
        let clock = Arc::new(crate::relay_client::VirtualClock::new(RELAY_TEST_EPOCH));
        // Local WG key chosen so the peer keys below sort predictably against
        // it (the premise asserts in the tests pin this).
        let local_key = relay_lane_key(0x40);
        let shared =
            Arc::new(ConnectorShared::new(false, Some(relay_wiring_attach(clock, &local_key))));
        let wg = Arc::new(CarrierProbeWg::default());
        let _ = shared.relay_wg.set(wg.clone() as Arc<dyn WgPeerApplier>);
        let _ = shared.relay_runtime.set(tokio::runtime::Handle::current());
        let _ = shared.ice.set(Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(
                crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"),
            ),
            signal: Arc::new(LoggingSignalExchange::default()),
            wg: wg.clone(),
            tie_breaker: Some(7),
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        }))));

        let home_url = format!("rel://127.0.0.1:{}", home.addr().port());
        let foreign_url = format!("rel://127.0.0.1:{}", foreign.addr().port());
        // THE production relay-sync path (the relay block of `apply_update`):
        // home client starts, carrier armed with the shared ads map, foreign
        // spawn context set.
        shared.apply_update(
            wg.as_ref(),
            &NoopHost,
            &advertised_urls_update(Some(advertised_relay_config(vec![home_url.clone()]))),
        );
        assert!(
            relay_wait_until(Duration::from_secs(5), || shared.relay_ready()).await,
            "the sync's relay client must reach Ready against the fake server"
        );
        let carrier = shared.relay_carrier.get().expect("the sync must arm the carrier").clone();
        let home_client = shared.relay_handle().expect("the sync must start the home client");
        RelayWiringFixture {
            home_canonical: crate::relay_client::RelayUrl::parse(&home_url)
                .expect("home url")
                .config_string(),
            foreign_canonical: crate::relay_client::RelayUrl::parse(&foreign_url)
                .expect("foreign url")
                .config_string(),
            home,
            foreign,
            shared,
            wg,
            carrier,
            home_client,
            local_key,
        }
    }

    /// The per-peer lane rides the relay server the CONTROLLER rule chose —
    /// proven end to end over real sockets: the sync path arms the carrier
    /// with the connector's shared advertisement map and the foreign spawn
    /// context, the signal receive path records each peer's advertised relay
    /// AND its lane request ([`route_signal_message`], the worker's message
    /// arm), and the lane then dials a REAL second relay client to a REAL
    /// second fake relay server for the remote-controller peers only. Two peers
    /// advertising the same URL share ONE client, and connector teardown closes
    /// it gracefully with no lane and no client left behind.
    ///
    /// ORDER FIXTURE (upstream-aligned): the map is applied FIRST (upstream
    /// creates the peer's `Conn` from the map, engine.go:1955-1990) and the
    /// OFFER — the only lane trigger (worker_relay.go:44-90) — arrives after,
    /// whereas this test used to route the offers before `set_peers` and rely
    /// on the map alone opening lanes.
    #[tokio::test(flavor = "multi_thread")]
    async fn relay_sync_advertisement_moves_the_lane_to_the_controller_relay() {
        let fx = relay_wiring_fixture().await;

        // the two peers whose key puts THEM in control advertise a second
        // relay; the peer WE control advertises it too — which must not win.
        let pub_ctrl_a = relay_lane_key(0x50);
        let pub_ctrl_b = relay_lane_key(0x51);
        let pub_ours = relay_lane_key(0x10);
        assert!(remote_is_controller(&fx.local_key, &pub_ctrl_a), "premise: peer sorts above us");
        assert!(remote_is_controller(&fx.local_key, &pub_ctrl_b), "premise: peer sorts above us");
        assert!(!remote_is_controller(&fx.local_key, &pub_ours), "premise: we control this peer");

        // the lane universe the sync path feeds from the network map …
        fx.carrier.set_peers(&[pub_ours.clone(), pub_ctrl_a.clone(), pub_ctrl_b.clone()]);
        // … and NOTHING is opened off it: the map alone must never subscribe.
        assert!(
            relay_stays_false_for(Duration::from_millis(600), || {
                fx.home.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) > 0
                    || fx.foreign.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) > 0
            })
            .await,
            "the network map alone must not open a relay lane (upstream worker_relay.go:44-90)"
        );

        // the two OFFERs arrive over the signal link (the lane trigger)
        let ice = fx.shared.ice.get().expect("orchestrator").clone();
        for key in [&pub_ctrl_a, &pub_ctrl_b, &pub_ours] {
            route_signal_message(
                &ice,
                &fx.shared.relay_ads,
                fx.shared.relay_carrier.get(),
                &relay_offer_from(key, Some(&fx.foreign_canonical)),
            );
        }
        {
            let ads = fx.shared.relay_ads.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(
                ads.get(&pub_ctrl_a).map(String::as_str),
                Some(fx.foreign_canonical.as_str()),
                "the receive path must record the advertisement into the carrier's map"
            );
            assert_eq!(ads.len(), 3);
        }

        // each peer comes online on the relay its lane dialed. The
        // remote-controller lanes need the SECOND client to have dialed and
        // subscribed first: the first attempt races the fresh client's dial
        // (typed `not-ready`, observed), and the retry comes from the peer
        // guard's next OFFER — replayed here by `relay_reoffers_until`.
        let ctrl_keys = vec![pub_ours.clone(), pub_ctrl_a.clone(), pub_ctrl_b.clone()];
        assert!(
            relay_reoffers_until(
                &fx,
                &ctrl_keys,
                Some(&fx.foreign_canonical),
                Duration::from_secs(20),
                || fx.foreign.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 2
            )
            .await,
            "both remote-controller peers must subscribe on the advertised relay"
        );
        let _ = fx.foreign.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ctrl_a), true);
        let _ = fx.foreign.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ctrl_b), true);
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                fx.home.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            })
            .await,
            "the peer we control must subscribe on OUR relay"
        );
        let _ = fx.home.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ours), true);
        assert!(
            relay_wait_until(Duration::from_secs(5), || fx.carrier.lane_count() == 3).await,
            "all three lanes must attach (stats={:?})",
            fx.carrier.stats()
        );

        // every lane is on the relay the controller rule chose
        {
            let attached = fx.carrier.attached.lock().unwrap_or_else(PoisonError::into_inner);
            let (lane_ours, via_ours) =
                attached.get(&pub_ours).expect("the controlled peer's lane");
            assert_eq!(
                via_ours, &fx.home_canonical,
                "we control this peer: the meeting point is OUR relay, not its advertisement"
            );
            assert!(
                lane_ours.client().same_client(&fx.home_client),
                "…and the lane rides the home client"
            );
            for key in [&pub_ctrl_a, &pub_ctrl_b] {
                let (lane, via) = attached.get(key).expect("the controller peer's lane");
                assert_eq!(
                    via, &fx.foreign_canonical,
                    "the remote controls: its advertised relay is the meeting point"
                );
                assert!(
                    !lane.client().same_client(&fx.home_client),
                    "…and the lane rides a SECOND relay client, not home"
                );
            }
        }
        assert_eq!(fx.carrier.foreign_count(), 1, "one client per relay URL (two peers share it)");
        assert_eq!(fx.carrier.foreign_urls(), vec![fx.foreign_canonical.clone()]);
        assert_eq!(
            fx.foreign.stats().connections_accepted,
            1,
            "the shared foreign client dialed the advertised relay exactly once"
        );
        assert_eq!(
            fx.home.stats().connections_accepted,
            1,
            "the home client never re-dialed the advertised relay"
        );

        // teardown: no lane, no foreign client, no orphan outbound connection
        fx.shared.stop_relay();
        assert_eq!(fx.carrier.foreign_count(), 0, "stop must tear the foreign clients down");
        assert_eq!(fx.carrier.lane_count(), 0, "no lane may survive stop");
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                fx.foreign.stats().frames_rx(crate::relay::MSG_CLOSE) == 1
            })
            .await,
            "the foreign client must close gracefully (relay Close frame)"
        );
        assert_eq!(fx.carrier.stats().foreign_opened, 1);
        assert_eq!(fx.carrier.stats().foreign_closed, 1);
        {
            let detached = fx.wg.detached.lock().unwrap_or_else(PoisonError::into_inner);
            for key in [&pub_ours, &pub_ctrl_a, &pub_ctrl_b] {
                assert!(detached.contains(key), "every lane must be detached from the WG seam");
            }
        }
        let RelayWiringFixture { home, foreign, .. } = fx;
        home.shutdown().await;
        foreign.shutdown().await;
    }

    /// The ordering case the lane wiring must tolerate: a lane can attach on
    /// OUR relay BEFORE the peer's advertisement has arrived (an OFFER that
    /// carries no `relayServerAddress` is still an OFFER — upstream stamps the
    /// field into every OFFER/ANSWER, handshaker.go:211,218, but a peer on the
    /// same relay advertises the URL we already use, and the controller rule
    /// then resolves to home). When a LATER OFFER carries the advertisement,
    /// that same frame's lane request must MOVE the lane to the controller's
    /// relay — detaching the home lane and re-opening it on a REAL second relay
    /// client; without that reconcile the lane would stay on a relay the
    /// controller is not on for the whole session.
    #[tokio::test(flavor = "multi_thread")]
    async fn advertisement_arriving_after_the_lane_moves_it_to_the_controller_relay() {
        let fx = relay_wiring_fixture().await;
        let pub_ctrl = relay_lane_key(0x50);
        assert!(remote_is_controller(&fx.local_key, &pub_ctrl), "premise: peer sorts above us");

        // 1. the map, then an OFFER with no advertisement: the lane opens on
        //    OUR relay (the controller rule has nothing else to meet on)
        fx.carrier.set_peers(&[pub_ctrl.clone()]);
        let ice = fx.shared.ice.get().expect("orchestrator").clone();
        route_signal_message(
            &ice,
            &fx.shared.relay_ads,
            fx.shared.relay_carrier.get(),
            &relay_offer_from(&pub_ctrl, None),
        );
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                fx.home.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            })
            .await,
            "the pre-advertisement lane must open on the home relay"
        );
        let _ = fx.home.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ctrl), true);
        assert!(
            relay_wait_until(Duration::from_secs(5), || fx.carrier.lane_count() == 1).await,
            "the lane must attach on the home relay (stats={:?})",
            fx.carrier.stats()
        );
        {
            let attached = fx.carrier.attached.lock().unwrap_or_else(PoisonError::into_inner);
            let (lane, via) = attached.get(&pub_ctrl).expect("home lane");
            assert_eq!(via, &fx.home_canonical, "no advertisement ⇒ our relay (fallback)");
            assert!(lane.client().same_client(&fx.home_client));
        }

        // 2. a LATER OFFER carries the advertisement over the signal link
        route_signal_message(
            &ice,
            &fx.shared.relay_ads,
            fx.shared.relay_carrier.get(),
            &relay_offer_from(&pub_ctrl, Some(&fx.foreign_canonical)),
        );

        // 3. the reconcile: the home lane is detached and re-opened on the
        //    controller's relay (the fresh client's first attempt races its
        //    dial, and the retry comes from the peer guard's next OFFER —
        //    replayed by `relay_reoffers_until`).
        let ctrl_keys = vec![pub_ctrl.clone()];
        assert!(
            relay_reoffers_until(
                &fx,
                &ctrl_keys,
                Some(&fx.foreign_canonical),
                Duration::from_secs(20),
                || fx.foreign.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            )
            .await,
            "the changed advertisement must move the lane to the controller's relay"
        );
        let _ = fx.foreign.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ctrl), true);
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                fx.carrier.lane_count() == 1
                    && fx
                        .carrier
                        .attached
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&pub_ctrl)
                        .is_some_and(|(_, via)| via == &fx.foreign_canonical)
            })
            .await,
            "the lane must end up on the controller's relay (stats={:?})",
            fx.carrier.stats()
        );
        {
            let attached = fx.carrier.attached.lock().unwrap_or_else(PoisonError::into_inner);
            let (lane, via) = attached.get(&pub_ctrl).expect("moved lane");
            assert_eq!(via, &fx.foreign_canonical);
            assert!(!lane.client().same_client(&fx.home_client), "…on a second relay client");
        }
        assert_eq!(fx.carrier.foreign_count(), 1);
        assert!(
            fx.wg
                .detached
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&pub_ctrl),
            "the superseded home lane must be detached from the WG seam"
        );
        assert_eq!(
            fx.home.stats().connections_accepted,
            1,
            "the home client is re-used as-is — the move never re-dials our own relay"
        );

        fx.shared.stop_relay();
        assert_eq!(fx.carrier.foreign_count(), 0);
        let RelayWiringFixture { home, foreign, .. } = fx;
        home.shutdown().await;
        foreign.shutdown().await;
    }

    /// N13-D3 cleanup: a foreign client with NO live lane is swept away by the
    /// idle policy (official `keepUnusedServerTime` / `relayCleanupInterval`)
    /// — the foreign pump's own tick closes it, so a peer that leaves the
    /// network map cannot leave an outbound relay connection behind.
    #[tokio::test(flavor = "multi_thread")]
    async fn foreign_relay_idle_sweep_closes_the_unused_client() {
        let fx = relay_wiring_fixture().await;
        let pub_ctrl = relay_lane_key(0x50);
        assert!(remote_is_controller(&fx.local_key, &pub_ctrl), "premise: peer sorts above us");

        // the map first (upstream creates the peer's conn from it), then the
        // OFFER that requests the lane (worker_relay.go:44-90)
        fx.carrier.set_peers(&[pub_ctrl.clone()]);
        let ice = fx.shared.ice.get().expect("orchestrator").clone();
        route_signal_message(
            &ice,
            &fx.shared.relay_ads,
            fx.shared.relay_carrier.get(),
            &relay_offer_from(&pub_ctrl, Some(&fx.foreign_canonical)),
        );

        let ctrl_keys = vec![pub_ctrl.clone()];
        assert!(
            relay_reoffers_until(
                &fx,
                &ctrl_keys,
                Some(&fx.foreign_canonical),
                Duration::from_secs(20),
                || fx.foreign.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            )
            .await,
            "the lane open must reach the advertised relay (a fresh OFFER retries it)"
        );
        let _ = fx.foreign.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ctrl), true);
        assert!(
            relay_wait_until(Duration::from_secs(5), || fx.carrier.lane_count() == 1).await,
            "the controller peer's lane must attach on the foreign relay (stats={:?})",
            fx.carrier.stats()
        );
        assert_eq!(fx.carrier.foreign_count(), 1);

        // the peer leaves the map → its lane detaches and the client has no
        // user left. Deterministic idle policy: no grace, sweep every tick.
        fx.carrier.set_foreign_idle_params(Duration::ZERO, Duration::ZERO);
        fx.carrier.set_peers(&[]);
        assert!(
            relay_wait_until(Duration::from_secs(5), || fx.carrier.lane_count() == 0).await,
            "the departed peer's lane must detach"
        );
        assert!(
            relay_wait_until(Duration::from_secs(5), || fx.carrier.foreign_count() == 0).await,
            "the unused foreign client must be swept away (stats={:?})",
            fx.carrier.stats()
        );
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                fx.foreign.stats().frames_rx(crate::relay::MSG_CLOSE) == 1
            })
            .await,
            "the swept client must close gracefully (relay Close frame)"
        );
        assert_eq!(fx.carrier.stats().foreign_opened, 1);
        assert_eq!(fx.carrier.stats().foreign_closed, 1);

        fx.shared.stop_relay();
        let RelayWiringFixture { home, foreign, .. } = fx;
        home.shutdown().await;
        foreign.shutdown().await;
    }

    /// #8605（v0.84.0 后半）：foreign relay 的复用判定必须看实例还活着没有。
    /// 表项命中但客户端已到终态 `Dead` 时，异步 `foreign_ended` 可能还没跑到
    /// —— 旧实现直接把死客户端交给车道，`open_conn` 只能失败一轮（上游
    /// `onServerDisconnected` → `evictForeignRelay` 是异步的，`conn.go:661-667`）。
    /// 现在命中死实例走 `close_foreign`（车道 fail-closed 摘除、client stop、
    /// pump 收割）并新建一个带新身份（`next_foreign_gen`）的实例。
    #[tokio::test(flavor = "multi_thread")]
    async fn dead_foreign_entry_is_replaced_instead_of_reused() {
        let fx = relay_wiring_fixture().await;
        let url = crate::relay_client::RelayUrl::parse(&fx.foreign_canonical).expect("foreign url");
        let canonical = url.config_string();
        let ctx = fx
            .carrier
            .foreign_ctx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .expect("the fixture arms the foreign spawn context");

        // the exact #8605 window: a TERMINAL client is still in the table
        // because its pump's `foreign_ended` notice has not landed yet.
        let old_id = fx.carrier.next_foreign_gen.fetch_add(1, Ordering::Relaxed);
        let dead = RelayCarrier::start_relay_client(
            &ctx.attach,
            &[canonical.clone()],
            ctx.credential.clone(),
        )
        .expect("the terminal instance starts");
        // let the worker really subscribe before stopping: a `stop()` that
        // lands on a worker which has not yet subscribed is a dropped watch
        // signal (not the state this test is about).
        assert!(
            relay_wait_until(Duration::from_secs(5), || dead.state() == RelayState::Ready).await,
            "premise: the terminal instance reached its session"
        );
        dead.stop();
        assert!(
            relay_wait_until(Duration::from_secs(5), || dead.state() == RelayState::Dead).await,
            "premise: the table entry is terminal"
        );
        fx.carrier
            .foreign
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                canonical.clone(),
                ForeignRelayEntry {
                    client: dead.clone(),
                    // no live pump for this instance: the identity is what
                    // the replacement guards on.
                    pump: tokio::spawn(async {}),
                    created: Instant::now(),
                    id: old_id,
                },
            );
        assert_eq!(fx.carrier.foreign_count(), 1);

        let fresh = fx.carrier.foreign_client(&url).expect("a Dead hit must be re-dialed");
        assert!(!fresh.same_client(&dead), "a Dead table entry must never be reused");
        assert_eq!(fx.carrier.foreign_count(), 1, "the dead entry is replaced, not accumulated");
        let (new_id, new_client) = {
            let foreign = fx.carrier.foreign.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = foreign.get(&canonical).expect("the replacement entry");
            (entry.id, entry.client.clone())
        };
        assert_ne!(new_id, old_id, "the replacement carries its own instance identity");
        assert!(new_client.same_client(&fresh));
        assert_eq!(fx.carrier.stats().foreign_opened, 1);
        assert_eq!(fx.carrier.stats().foreign_closed, 1, "the dead instance is closed, not leaked");
        assert_eq!(dead.state(), RelayState::Dead, "…and it stayed stopped");

        // the OLD generation's pump exit is late: it must close NOTHING.
        fx.carrier.foreign_ended(&canonical, old_id);
        {
            let foreign = fx.carrier.foreign.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = foreign.get(&canonical).expect("the late old notice kept the replacement");
            assert!(entry.client.same_client(&fresh), "the replacement survived the stale notice");
            assert_eq!(entry.id, new_id);
        }
        assert_ne!(fresh.state(), RelayState::Dead, "the replacement was never stopped");

        // the matching identity still closes (the real pump-exit path)
        fx.carrier.foreign_ended(&canonical, new_id);
        assert_eq!(fx.carrier.foreign_count(), 0);
        assert_eq!(fx.carrier.stats().foreign_closed, 2);

        fx.shared.stop_relay();
        let RelayWiringFixture { home, foreign, .. } = fx;
        home.shutdown().await;
        foreign.shutdown().await;
    }

    /// #8605：旧实例 pump 的退出通知一定可能**迟到**（它已不在表里，或表里
    /// 已经是新实例）。通知按实例身份匹配：旧身份落在新表项上什么也不做，
    /// 否则刚新建的连接会被立刻拆掉，下一轮车道又失败。匹配的身份仍然关闭
    /// （真实 pump 退出路径）。
    #[tokio::test(flavor = "multi_thread")]
    async fn stale_foreign_exit_notice_cannot_evict_the_replacement() {
        let fx = relay_wiring_fixture().await;
        let canonical = crate::relay_client::RelayUrl::parse(&fx.foreign_canonical)
            .expect("foreign url")
            .config_string();
        let ctx = fx
            .carrier
            .foreign_ctx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .expect("the fixture arms the foreign spawn context");
        // one tracked instance, dialed exactly like production (no pump: this
        // test drives the identity match directly).
        let id = fx.carrier.next_foreign_gen.fetch_add(1, Ordering::Relaxed);
        let client = RelayCarrier::start_relay_client(
            &ctx.attach,
            &[canonical.clone()],
            ctx.credential.clone(),
        )
        .expect("instance starts");
        fx.carrier
            .foreign
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                canonical.clone(),
                ForeignRelayEntry {
                    client: client.clone(),
                    pump: tokio::spawn(async {}),
                    created: Instant::now(),
                    id,
                },
            );

        // a superseded generation's notice: wrong identity → no-op
        fx.carrier.foreign_ended(&canonical, id.wrapping_sub(1));
        assert_eq!(fx.carrier.foreign_count(), 1, "a stale notice must not evict the entry");
        assert_eq!(fx.carrier.stats().foreign_closed, 0);
        assert_ne!(client.state(), RelayState::Dead, "…and must not stop the live client");

        // the owning generation's notice: closed (the real pump exit)
        fx.carrier.foreign_ended(&canonical, id);
        assert_eq!(fx.carrier.foreign_count(), 0);
        assert_eq!(fx.carrier.stats().foreign_closed, 1);

        fx.shared.stop_relay();
        let RelayWiringFixture { home, foreign, .. } = fx;
        home.shutdown().await;
        foreign.shutdown().await;
    }

    /// N13-D3 bound: an advertisement is only ever useful for a peer the
    /// carrier may open a lane to, so the shared map is pruned to the
    /// connectable set on every network map — also WITHOUT a carrier
    /// (`relay_enabled:false`), where nothing else would ever prune it. The
    /// sender key of a signal frame is only as authenticated as its envelope
    /// (the server routes by RECIPIENT), so a key outside the network map
    /// must not be able to grow the map without bound.
    #[tokio::test]
    async fn relay_ads_are_bounded_to_the_connectable_peer_set_without_a_carrier() {
        let shared = Arc::new(ConnectorShared::new(false, None));
        {
            let mut ads = shared.relay_ads.lock().unwrap_or_else(PoisonError::into_inner);
            // the connectable peer, the map's allowed_ips-less peer and a key
            // that is not in the map at all
            ads.insert("UEVFUjA=".to_string(), "rels://ctrl.example".to_string());
            ads.insert("UEVFUjE=".to_string(), "rels://ctrl.example".to_string());
            ads.insert(relay_lane_key(0x99), "rels://rogue.example".to_string());
        }
        assert!(shared.relay_carrier.get().is_none(), "no relay opt-in ⇒ no carrier");

        let wg = WgPeerRegistry::new();
        shared.apply_update(
            &wg,
            &NoopHost,
            &SyncUpdate {
                session_deadline_unix: None,
                netbird_config: None,
                network_map: Some(shell_test_map()),
                certificate_challenge: None,
            },
        );
        let ads = shared.relay_ads.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            ads.keys().cloned().collect::<Vec<_>>(),
            vec!["UEVFUjA=".to_string()],
            "only a peer with allowed_ips (the carrier's lane universe) keeps an advertisement"
        );
    }

    /// 2026-10-06 (`netbird status -d` per-peer relay): the status document's
    /// `peer_relays` tail must carry the ACTUAL relay of each attached lane —
    /// the relay URL the lane really rides, taken from the carrier's live
    /// attached table — and each entry must DISAPPEAR with its lane on
    /// detach. The remote's ADVERTISED URL (`relay_ads`) and the global home
    /// URL are NOT evidence of an actual per-peer relay: the peer we control
    /// advertises the FOREIGN relay here and still must be reported on OUR
    /// relay (the controller rule decides the meeting point, not the
    /// advertisement). Lanes run over the existing REAL fake-relay fixture —
    /// no new fixture.
    #[tokio::test(flavor = "multi_thread")]
    async fn status_peer_relays_exports_the_actual_attached_lane_and_clears_on_detach() {
        let fx = relay_wiring_fixture().await;
        let pub_ctrl = relay_lane_key(0x50);
        let pub_ours = relay_lane_key(0x10);
        assert!(remote_is_controller(&fx.local_key, &pub_ctrl), "premise: peer sorts above us");
        assert!(!remote_is_controller(&fx.local_key, &pub_ours), "premise: we control this peer");

        // the MAP first, then the OFFERs that request the two lanes (upstream
        // creates the peer conn from the map; only a received OFFER/ANSWER
        // opens a relay conn, worker_relay.go:44-90). BOTH peers advertise the
        // FOREIGN relay — only the controller's lane may actually ride it.
        fx.carrier.set_peers(&[pub_ours.clone(), pub_ctrl.clone()]);
        let ice = fx.shared.ice.get().expect("orchestrator").clone();
        for key in [&pub_ctrl, &pub_ours] {
            route_signal_message(
                &ice,
                &fx.shared.relay_ads,
                fx.shared.relay_carrier.get(),
                &relay_offer_from(key, Some(&fx.foreign_canonical)),
            );
        }

        // the controlled peer's lane lands on OUR relay
        assert!(
            relay_wait_until(Duration::from_secs(5), || {
                fx.home.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            })
            .await,
            "the controlled peer must subscribe on our relay"
        );
        let _ = fx.home.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ours), true);
        // the controller peer's lane lands on ITS advertised (foreign) relay —
        // the fresh client's first attempt races its dial, and the peer
        // guard's next OFFER (replayed here) is what retries it
        let ctrl_keys = vec![pub_ours.clone(), pub_ctrl.clone()];
        assert!(
            relay_reoffers_until(
                &fx,
                &ctrl_keys,
                Some(&fx.foreign_canonical),
                Duration::from_secs(20),
                || fx.foreign.stats().frames_rx(crate::relay::MSG_SUBSCRIBE_PEER_STATE) >= 1
            )
            .await,
            "the controller peer must subscribe on its advertised relay"
        );
        let _ = fx.foreign.set_peer_online(&PeerId::from_wg_pubkey_string(&pub_ctrl), true);
        assert!(
            relay_wait_until(Duration::from_secs(5), || fx.carrier.lane_count() == 2).await,
            "both lanes must attach (stats={:?})",
            fx.carrier.stats()
        );

        // THE EXPORT: the carrier's actual lane map — public-key sorted, one
        // ACTUAL URL per attached lane (never the advertisement as such).
        let lanes = fx.carrier.peer_relays();
        assert_eq!(
            lanes,
            vec![
                PeerRelayStatus {
                    pub_key_b64: pub_ours.clone(),
                    relay_url: fx.home_canonical.clone(),
                },
                PeerRelayStatus {
                    pub_key_b64: pub_ctrl.clone(),
                    relay_url: fx.foreign_canonical.clone(),
                },
            ],
            "peer_relays must report the relay each lane ACTUALLY rides"
        );
        assert!(
            !lanes.iter().any(|p| p.relay_url.contains("token") || p.relay_url.contains('@')),
            "only public URLs cross the status boundary: {lanes:?}"
        );

        // the status DOCUMENT carries it (production assembly + tail JSON).
        let status = ConnectorStatus::snapshot(
            &fx.shared,
            fx.wg.as_ref(),
            Some(lanes),
            &fx.shared.ice_status_sample(),
        );
        let json = status.to_json();
        assert!(
            json.contains(&format!(
                "\"peer_relays\":[{{\"pub_key_b64\":\"{pub_ours}\",\
                 \"relay_url\":\"{}\"}},{{\"pub_key_b64\":\"{pub_ctrl}\",\
                 \"relay_url\":\"{}\"}}]",
                fx.home_canonical, fx.foreign_canonical
            )),
            "the document must export the actual per-peer relay: {json}"
        );
        // ... and the 2026-10-07 `ice_peers` tail follows it (this fixture arms
        // a REAL orchestrator, so the tail is an ARRAY — `[]`/entries — never
        // the no-orchestrator `null`).
        assert!(
            json.contains(",\"ice_peers\":["),
            "the armed orchestrator renders an ice_peers array, not null: {json}"
        );
        assert!(
            json.rfind("\"peer_relays\":").expect("peer_relays section")
                < json.rfind("\"ice_peers\":").expect("ice_peers section"),
            "ice_peers is tail-appended AFTER peer_relays: {json}"
        );
        assert!(
            json.ends_with("],\"ice_mux\":null}"),
            "the ice_mux tail follows the ice_peers array: {json}"
        );
        assert!(matches!(config::parse_document(&json), Ok(Json::Obj(_))), "{json}");
        // the negative premise, pinned: the controlled peer's ADVERTISEMENT is
        // the foreign relay while its exported ACTUAL relay is ours.
        assert_eq!(
            fx.shared
                .relay_ads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&pub_ours)
                .map(String::as_str),
            Some(fx.foreign_canonical.as_str()),
            "an advertisement is NOT an actual relay (the controller rule won)"
        );

        // DETACH: the peer leaves the lane universe → no lane, no entry.
        fx.carrier.set_foreign_idle_params(Duration::ZERO, Duration::ZERO);
        fx.carrier.set_peers(&[]);
        assert!(
            relay_wait_until(Duration::from_secs(5), || fx.carrier.lane_count() == 0).await,
            "every lane must detach (stats={:?})",
            fx.carrier.stats()
        );
        assert!(
            fx.carrier.peer_relays().is_empty(),
            "a detached lane must leave NO peer_relays entry: {:?}",
            fx.carrier.peer_relays()
        );
        let empty_status = ConnectorStatus::snapshot(
            &fx.shared,
            fx.wg.as_ref(),
            Some(fx.carrier.peer_relays()),
            &fx.shared.ice_status_sample(),
        );
        let empty_json = empty_status.to_json();
        assert!(
            empty_json.contains("\"peer_relays\":[]"),
            "the armed-but-laneless carrier renders an empty array, not null: {empty_json}"
        );

        fx.shared.stop_relay();
        let RelayWiringFixture { home, foreign, .. } = fx;
        home.shutdown().await;
        foreign.shutdown().await;
    }

    // -------------------------------------------------------------------
    // 0.0.28 事件驱动 ICE 泵：生产循环（`ice_pump_run`）本身的行为
    // -------------------------------------------------------------------

    /// 生产泵的 host 构造：空受保护 socket 供给（不起真 IO）、无 mux 槽、
    /// 记录型 signal seam。零 peer 时 `next_deadline_ms` 只剩周期行。
    fn pump_test_orch() -> Arc<Mutex<PeerIceOrchestrator>> {
        struct PlainWg;
        impl WgPeerApplier for PlainWg {
            fn apply_peers(&self, _peers: &[WgPeerEntry]) -> Result<(), String> {
                Ok(())
            }
            fn clear(&self) {}
        }
        Arc::new(Mutex::new(PeerIceOrchestrator::new(PeerIceDeps {
            ifaces: Arc::new(crate::ice::StaticInterfaces(vec![])),
            socks: Arc::new(
                crate::ice::ProtectedUdpFdSource::new_with_fd(-1).expect("empty udp source"),
            ),
            signal: Arc::new(crate::peer_conn::LoggingSignalExchange::default()),
            wg: Arc::new(PlainWg),
            tie_breaker: None,
            fixed_local_port: None,
            advertised_candidates: Vec::new(),
        })))
    }

    fn pump_passes(ice: &Arc<Mutex<PeerIceOrchestrator>>) -> u64 {
        ice.lock_poison().summary().pump_passes_total
    }

    /// (a) 空闲不再 100 Hz：真循环跑 300 ms，拍数必须停在 1（旧 10 ms 拍会是
    /// ~30），且算出来的下一截止期在 1 s 之外——空闲睡的是秒级，不是 10 ms。
    #[test]
    fn idle_pump_sleeps_for_seconds_instead_of_the_old_ten_ms_tick() {
        let ice = pump_test_orch();
        {
            let mut o = ice.lock_poison();
            // 窗口未开 → 第一拍；开窗后只剩 10 s 的周期行。（用真实单调时钟，
            // 后面生产循环喂的就是它。）
            let now = crate::sys::mono_ms();
            assert_eq!(o.next_deadline_ms(now), Some(now));
            o.run_once(now).expect("first pass");
            let d = o.next_deadline_ms(now).expect("periodic deadline");
            assert!(d - now >= 1_000, "idle wait must be seconds, got {} ms", d - now);
            assert_eq!(o.pump_wait_cap_ms(), crate::peer_conn::PUMP_IDLE_CAP_MS);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let waker = ice.lock_poison().waker();
        let before = pump_passes(&ice);
        let steps: Arc<Mutex<Vec<IcePumpStep>>> = Arc::new(Mutex::new(Vec::new()));
        let handle = {
            let (ice, stop, steps, waker) =
                (ice.clone(), stop.clone(), steps.clone(), waker.clone());
            std::thread::spawn(move || {
                ice_pump_run(&ice, &waker, &|| stop.load(Ordering::Acquire), usize::MAX, |s| {
                    steps.lock_poison().push(s);
                })
            })
        };
        std::thread::sleep(Duration::from_millis(300));
        let pumped = pump_passes(&ice) - before;
        stop.store(true, Ordering::Release);
        waker.notify(crate::peer_conn::PumpWake::Stop);
        handle.join().expect("pump thread");
        assert_eq!(pumped, 1, "an idle pump must not tick ({pumped} passes in 300 ms)");
        let steps = steps.lock_poison().clone();
        assert!(
            steps[0].wait_ms >= 1_000,
            "the loop's own wait bound in the idle state: {} ms",
            steps[0].wait_ms
        );
    }

    /// (b) 事件延迟：往编排投一帧 signal（`handle_signal` → `notify(Signal)`），
    /// 泵必须在**几毫秒**内跑掉下一拍——旧实现最坏 10 ms，但绝不该等到下一个
    /// 粗截止期。
    #[test]
    fn a_signal_frame_wakes_the_pump_within_a_few_milliseconds() {
        let ice = pump_test_orch();
        ice.lock_poison().set_peers(&["QUJD".to_string()]);
        let stop = Arc::new(AtomicBool::new(false));
        let waker = ice.lock_poison().waker();
        let steps: Arc<Mutex<Vec<IcePumpStep>>> = Arc::new(Mutex::new(Vec::new()));
        let handle = {
            let (ice, stop, steps, waker) =
                (ice.clone(), stop.clone(), steps.clone(), waker.clone());
            std::thread::spawn(move || {
                ice_pump_run(&ice, &waker, &|| stop.load(Ordering::Acquire), usize::MAX, |s| {
                    steps.lock_poison().push(s);
                })
            })
        };
        // 等泵真的进入等待（第一拍跑完）。
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while pump_passes(&ice) < 1 {
            assert!(std::time::Instant::now() < deadline, "the pump must run its first pass");
            std::thread::sleep(Duration::from_millis(1));
        }
        let before = pump_passes(&ice);
        let cand = crate::ice::Candidate::host_candidate([127, 0, 0, 1], 51_999);
        let t0 = std::time::Instant::now();
        ice.lock_poison()
            .handle_signal("QUJD", crate::peer_conn::PeerSignalKind::Candidate, &cand.marshal(), crate::sys::mono_ms())
            .expect("trickle candidate");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while pump_passes(&ice) <= before {
            assert!(
                std::time::Instant::now() < deadline,
                "a signal frame must wake the pump, not wait for the next deadline"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let dt = t0.elapsed();
        stop.store(true, Ordering::Release);
        waker.notify(crate::peer_conn::PumpWake::Stop);
        handle.join().expect("pump thread");
        assert!(
            dt < Duration::from_millis(50),
            "the frame-to-pass latency must be milliseconds, measured {dt:?}"
        );
        let steps = steps.lock_poison().clone();
        assert!(
            steps.iter().any(|s| s.woke_by_event),
            "the wait that ended here must be attributed to the event, not to its bound: {steps:?}"
        );
        assert!(
            steps.iter().any(|s| s.wait_ms >= 1_000),
            "before the event the pump was waiting on a seconds-long bound: {steps:?}"
        );
    }

    /// (c) 到期定时器**按时**触发（±容差）且不空转：把每个 peer 的 guard 复位
    /// 到 800 ms（`restart_for_network_change` 的既有语义），真循环必须在
    /// 400 ms 时还停在 1 拍、在 ~800 ms 时跑掉第 2 拍，并且等待时长落在
    /// 抖动区间内。
    #[test]
    fn a_due_guard_hop_fires_on_time_and_the_pump_does_not_spin() {
        let ice = pump_test_orch();
        {
            let mut o = ice.lock_poison();
            o.set_peers(&["QUJD".to_string()]);
            o.restart_for_network_change(crate::sys::mono_ms());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let waker = ice.lock_poison().waker();
        let steps: Arc<Mutex<Vec<(u64, u64, u64)>>> = Arc::new(Mutex::new(Vec::new()));
        let handle = {
            let (ice, stop, steps, waker) =
                (ice.clone(), stop.clone(), steps.clone(), waker.clone());
            std::thread::spawn(move || {
                ice_pump_run(&ice, &waker, &|| stop.load(Ordering::Acquire), usize::MAX, |s| {
                    steps.lock_poison().push((s.round_ms, s.slept_ms, s.wait_ms));
                })
            })
        };
        std::thread::sleep(Duration::from_millis(400));
        let early = pump_passes(&ice);
        std::thread::sleep(Duration::from_millis(900));
        let late = pump_passes(&ice);
        stop.store(true, Ordering::Release);
        waker.notify(crate::peer_conn::PumpWake::Stop);
        handle.join().expect("pump thread");
        assert_eq!(early, 1, "the 800 ms hop must not fire early ({early} passes at 400 ms)");
        assert!(
            late >= 2,
            "the due guard hop must fire on time ({late} passes after 1.3 s)"
        );
        let steps = steps.lock_poison().clone();
        let (_, slept, wait) = steps[0];
        assert!(
            (550..=1_300).contains(&slept),
            "the wait must land on the due hop (±the 10 % jitter), slept {slept} ms (bound {wait} ms)"
        );
        assert!(!steps[0].0.eq(&0), "the step carries the injected-clock round");
    }

    /// (d) 并发事件不丢唤醒、也不卡住：8 个线程同时投事件，泵必须继续跑拍；
    /// 风暴停下之后又回到秒级等待（不是被事件改成了忙循环）。
    #[test]
    fn concurrent_wakes_keep_the_pump_moving_and_it_settles_back_to_idle() {
        let ice = pump_test_orch();
        ice.lock_poison().set_peers(&["QUJD".to_string()]);
        let stop = Arc::new(AtomicBool::new(false));
        let waker = ice.lock_poison().waker();
        let handle = {
            let (ice, stop, waker) = (ice.clone(), stop.clone(), waker.clone());
            std::thread::spawn(move || {
                ice_pump_run(&ice, &waker, &|| stop.load(Ordering::Acquire), usize::MAX, |_| {})
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while pump_passes(&ice) < 1 {
            assert!(std::time::Instant::now() < deadline, "first pass");
            std::thread::sleep(Duration::from_millis(1));
        }
        const THREADS: usize = 8;
        const EACH: usize = 200;
        let mut storms = Vec::new();
        for _ in 0..THREADS {
            let (w, ice) = (waker.clone(), ice.clone());
            storms.push(std::thread::spawn(move || {
                for _ in 0..EACH {
                    w.notify(crate::peer_conn::PumpWake::Relay);
                    ice.lock_poison().set_initiator("QUJD", true); // a real Peers event too
                }
            }));
        }
        for t in storms {
            t.join().expect("storm thread");
        }
        // 风暴结束后 300 ms 内泵必须仍然活着并且已经回到「不空转」：
        // 事件全部被计数（无丢失），拍数远小于事件数（每次等待都被唤醒，
        // 但一拍处理一批，不是一条事件一拍）。
        std::thread::sleep(Duration::from_millis(300));
        let after_storm = pump_passes(&ice);
        let counts = waker.counts();
        let relay = counts[crate::peer_conn::PumpWake::Relay.index()];
        let peers = counts[crate::peer_conn::PumpWake::Peers.index()];
        std::thread::sleep(Duration::from_millis(300));
        let settled = pump_passes(&ice);
        stop.store(true, Ordering::Release);
        waker.notify(crate::peer_conn::PumpWake::Stop);
        handle.join().expect("pump thread");
        assert_eq!(relay, (THREADS * EACH) as u64, "every concurrent notify is counted");
        assert!(peers >= (THREADS * EACH) as u64, "the config events are counted too");
        assert!(after_storm >= 1, "the pump ran during the storm");
        assert!(
            settled >= after_storm,
            "the pump is still alive after the storm ({settled} >= {after_storm})"
        );
        assert!(
            settled - after_storm <= 2,
            "after the storm the pump must settle back to the long wait, not spin: \
             {} passes in 300 ms",
            settled - after_storm
        );
    }
}
