import Want from '@ohos.app.ability.Want';
import fs from '@ohos.file.fs';
import hilog from '@ohos.hilog';
import cryptoFramework from '@ohos.security.cryptoFramework';
import util from '@ohos.util';
import bundleManager from '@ohos.bundle.bundleManager';
import deviceInfo from '@ohos.deviceInfo';
import vpnExtension from '@ohos.net.vpnExtension';
import common from '@ohos.app.ability.common';
import window from '@ohos.window';
// 0.0.37 (I2) keyboard affordance on the PC: the rail's navigation rows are
// focusable and activate on Enter / Numpad-Enter / Space, so the first-level
// destinations are reachable without a pointer. Public API, no permission.
import { KeyCode } from '@ohos.multimodalInput.keyCode';
import { ConnectFailureNotice, PublishedStatus, readConnectFailure, readPublishedStatus,
  removeConnectFailure, sleep } from '../vpnextensionability/NetBirdConnector';
import { currentPublishedStatus, decideQuietLog, quietLogInitialState,
  shouldReapplyPublishedStatus, statusDocumentStamp, statusReadContentKey,
  STATUS_READ_SUMMARY_MS }
  from '../vpnextensionability/NetBirdStatusPolicy';
import type { QuietLogDecision, QuietLogState }
  from '../vpnextensionability/NetBirdStatusPolicy';
// 2026-10-08 扩展被系统回收后的自动重连: the WHOLE decision (every gate + the
// anti-loop state machine) is a PURE module — the host check
// selfcheck/run-reconnect-policy.mts imports it byte-identical. This page only
// gathers the facts (the status document it just read, the extension's marker
// file, its own latches) and acts through requestStart(), the same single start
// path the button uses.
// 0.0.20: two facts were added to that list. (a) `keepAliveActive` — a borrowed
// keep-alive task is held, which is why the 2 s poll still runs in the background
// and therefore the ONE thing that opens the foreground gate there; the record
// then says trigger=background. (b) the kill event naming the marker's pid is
// treated as "the document is worthless" (criterion ② relaxed), so the reconnect
// does not have to wait 25 s for the document to age out.
import { ReconnectDecision, ReconnectInput, ReconnectPolicyState,
  RECONNECT_ACTION_LIMIT, RECONNECT_ACTION_RECONNECT, RECONNECT_ACTION_VERIFY_FAILED,
  RECONNECT_MARKER_OPEN, RECONNECT_MAX_ATTEMPTS, RECONNECT_REASON_MARKER_OPEN,
  RECONNECT_REASON_STALE_MISMATCH, RECONNECT_REASON_STALE_UNCONFIRMED,
  RECONNECT_RESULT_FAILED, RECONNECT_RESULT_LIMIT, RECONNECT_RESULT_RECONNECTED,
  RECONNECT_RESULT_REQUESTED, RECONNECT_RESULT_SKIPPED,
  RECONNECT_TRIGGER_BACKGROUND, RECONNECT_TRIGGER_FOREGROUND,
  decideReconnect, reconnectInitialState, reconnectKeepToken, reconnectOnActive,
  reconnectOnStartRejected, reconnectStatusMatchesAttempt,
  reconnectWithAttemptMarker } from '../vpnextensionability/NetBirdReconnectPolicy';
// 2026-10-08 自动重连判据⑦: the ONE proof that the extension process really is
// gone. The status document going stale cannot be it (the system suspends the
// background extension for minutes while it stays alive), so the UI process's
// own APP_KILLED for this app's `:vpn` process is read through a read-only getter
// — process memory only, never persisted, never re-derived here.
import { lastKilledVpnProcess } from '../vpnextensionability/NetBirdSystemEvents';
import type { ProcessExitRecord } from '../vpnextensionability/NetBirdSystemEventsCore';
// 0.0.43 (I8) §3: the ONE pasteboard write in the app (a public, ACL-free API —
// see the module's own d.ts citations), called only from copyToClipboard() below.
import { writeClipboardText } from '../vpnextensionability/NetBirdClipboard';
import { UiPeerEntry, UiPeerIceDetail, UiPeerIceEndpoint, NEEDS_LOGIN_CLASS,
  NEEDS_LOGIN_TEXT, connectFailureText,
  connectionLabel, filterPeers, homeStateText,
  lastErrorText, lastHandshakeText, onlinePeerCount, peerRowKey, peerStatusText,
  sortPeers, vpnActiveState,
  SESSION_EXTENDED_TEXT, sessionExtendFailureText, sessionRowDeadlineS,
  sessionRowView } from '../vpnextensionability/NetBirdUiModel';
// 2026-10-11 retry re-entry (fix/retry) / 2026-10-12 upstream tap handling: the
// pure connect-entry + pending-action model. This page only gathers the facts
// (the extension's own stop evidence, its own latches) and acts through
// requestStart()/requestStop(); every verdict is the pure module's, host-checked
// byte-identically by run-ui-model.mts and run-connect-retry.mts.
import { CONNECT_LEG_AFTER_STOP, EXTENSION_STOP_POLL_MS,
  EXTENSION_STOP_WAIT_MS, PENDING_ACTION_TIMEOUT_MS, PENDING_TARGET_CONNECTED,
  PENDING_TARGET_DISCONNECTED, PENDING_TARGET_NONE, connectStartLeg, decideTransition,
  engineReportState } from '../vpnextensionability/NetBirdUiModel';
import type { TransitionDecision, TransitionFacts }
  from '../vpnextensionability/NetBirdUiModel';
import { DEFAULT_MANAGEMENT_URL, SETUP_CONFIG_FILE, SETUP_KEY_FILE,
  buildDeviceConfigJson, buildSetupKeyFileText, checkManagementUrl, checkSetupKey,
  readStoredManagementUrl, readStoredPrivateKey, readStoredRelayEnabled,
  KeyCheck, UrlCheck } from '../setup/NetBirdSetupConfig';
import { NetBirdAccountWebView } from '../login/NetBirdAccountWebView';
import { AccountLoginController } from '../login/NetBirdAccountLogin';
import type { AccountLoginResult, PreparedAccountLogin,
  SessionExtendResult } from '../login/NetBirdAccountLogin';
import { ACCOUNT_MODE_ACCOUNT, ACCOUNT_MODE_FILE_NAME, ACCOUNT_MODE_SETUP_KEY,
  parseAuthMode } from '../login/NetBirdAccountMode';
import { buildConnectorConfigJson, readPackagedCaRootsPem } from '../vpnextensionability/NetBirdConnector';
import type { DeviceConfigFile } from '../vpnextensionability/NetBirdConnector';
// S4 (IPv6 overlay, D2): the experimental switch. The page persists the switch
// through its OWN store and rings the VPE's runtime-toggle doorbell with the
// SAME retained-document discipline as the route-apply request — the page never
// talks to the connector itself (the UI process holds none). The status line
// wording comes from the pure self-check module, which also owns the published
// state vocabulary.
import { loadIpv6OverlayEnabled, saveIpv6OverlayEnabled,
  writeIpv6SwitchRequest } from '../vpnextensionability/NetBirdIpv6Store';
import { v6StateText } from '../vpnextensionability/NetBirdV6SelfCheck';
// 诊断（2026-10-05 日志导出增量）：本页只发安全事件（事件名 + 计数），绝不带
// Setup Key / 服务器地址 / 配置内容；日志导出的文件系统与上限逻辑全在
// NetBirdLogExport 里，本页只取结果并如实渲染。
import { DiagFields, event } from '../vpnextensionability/NetBirdDiagnostics';
// The extension's lifecycle marker (shared filesDir, written by the VPN role):
// state=open means that process never reached its stop callback — the ONE fact
// that separates "the system reclaimed it" from "the user stopped it". Read
// through the diagnostics core's own allowlisted path/parser; never re-derived
// here.
import { MARKER_BASENAME_VPN, Marker, parseMarker,
  recordPath } from '../vpnextensionability/NetBirdDiagnosticsCore';
import { exportDiagnostics, LogExportFileReport, LogExportResult,
  LOG_EXPORT_OUTCOME_CANCELLED, LOG_EXPORT_OUTCOME_EXPORTED,
  LOG_EXPORT_OUTCOME_FAILED, LOG_EXPORT_OUTCOME_NO_LOGS } from '../vpnextensionability/NetBirdLogExport';
// 路由选择 (2026-10-09, 即时生效增量): per-NetID route selection. Every switch
// action (one NetID / 全部启用 / 全部停用) saves the management-URL-scoped
// preference IMMEDIATELY and then writes the VPE's doorbell (an atomic request
// document) — the page never stops, starts or re-logs-in a connection for a
// route change. The page reads the public route catalog OFFLINE (a plain
// document, never a native connector getter — the UI process has no connector)
// and polls the VPE's apply RESULT document on its existing 2 s tick. All four
// documents live in the shared filesDir and are read/written through the
// routes/ stores.
import { RouteCatalog, RouteCatalogReadResult, RouteNetworkEntry, RouteSelection,
  CATALOG_STATUS_MISSING, CATALOG_STATUS_OK, CATALOG_STATUS_SCOPE_MISMATCH,
  CATALOG_STATUS_UNAVAILABLE, CATALOG_STATUS_VERSION, REASON_UNKNOWN_ROUTE,
  RoutePreferencesError,
  routeSelectionClone, routeSelectionDefault, routeSelectionDeselectAll,
  routeSelectionIsEnabled, routeSelectionRows,
  routeSelectionSelectAll, routeSelectionSelectAllReconciled,
  routeSelectionToggleReconciled } from '../routes/NetBirdRoutePreferences';
import { loadRouteSelection, readRouteCatalog,
  saveRouteSelection } from '../routes/NetBirdRouteStore';
// The live-route IPC pair: the request is ONLY a notification (no selection copy
// and no session binding — the VPE loads the CURRENT saved preference itself),
// and `routeApplyResultIsApplied` is the ONE reading of "the OS side really is at
// the requested state". The page never grows a second opinion about it.
import { RouteApplyRequest, RouteApplyResult,
  routeApplyResultIsApplied } from '../routes/NetBirdRouteRequest';
import { readRouteApplyResult,
  writeRouteApplyRequest } from '../routes/NetBirdRouteRequestStore';
import { ROUTE_TONE_ERROR, RouteApplyView, routeApplyRequestId, routeApplyStatus,
  routeApplyStatusText, routeApplyStatusTone, routeCandidateText, routeNetName,
  routePrefixesText } from '../routes/NetBirdRouteApplyPolicy';
// 2026-10-10 后台保活（0.0.19 实验版，方案 A）：借用系统的 DATA_TRANSFER 长时任务让
// 整个应用的进程不被挂起（鸿蒙没有 VPN 类型的长时任务，另一款鸿蒙 VPN 客户端也是这么
// 借的）。整机制裁留在纯逻辑模块 NetBirdKeepAlivePolicy（宿主 selfcheck 逐字节导入），
// 平台调用留在唯一适配层 NetBirdKeepAliveService（唯一 import backgroundTaskManager
// 的地方），开关值留在 NetBirdKeepAliveStore。本页只在已有的 2 s 轮询里收集事实、执行
// 决定，绝不新增定时器、不新增状态文档读取，也绝不让这条支线影响 VPN 的连接/断开。
import { KeepAliveCancelEvent, KeepAliveDecision, KeepAliveFacts, KeepAlivePolicyState,
  KeepAliveStatus,
  KEEP_ALIVE_ACTION_START, KEEP_ALIVE_ACTION_STOP, KEEP_ALIVE_NOTIFICATION_RECONNECTING,
  KEEP_ALIVE_REASON_GRACE, KEEP_ALIVE_REASON_LOGOUT, KEEP_ALIVE_REASON_USER_STOP,
  KEEP_ALIVE_REASON_VPN_ACTIVE, KEEP_ALIVE_RESUME_GAP,
  decideKeepAlive, keepAliveInitialState, keepAliveOnCancelled, keepAliveOnLogout,
  keepAliveOnRefreshed, keepAliveOnRefreshFailed, keepAliveOnStartResolved,
  keepAliveOnUserConnect,
  keepAliveOnUserStop, keepAliveUserStopRecent, keepAliveWithTask, keepAlivePollGapMs,
  keepAliveResumedAfterGap,
  shouldRefresh } from '../vpnextensionability/NetBirdKeepAlivePolicy';
import { isTaskEffective, isTaskSuspended, keepAliveTaskPresent, refreshKeepAlive,
  refreshKeepAliveText, setKeepAliveResumeListener, startKeepAlive,
  stopKeepAlive, takeKeepAliveCancels } from '../vpnextensionability/NetBirdKeepAliveService';
import { KEEP_ALIVE_DEFAULT_ENABLED, loadKeepAliveEnabled,
  saveKeepAliveEnabled } from '../vpnextensionability/NetBirdKeepAliveStore';
// 2026-10-13 PC 托盘（0.0.29）；2026-10-13 统一退出（0.0.31）；2026-10-14 去掉重复的
// 退出行（0.0.33）: the status-bar icon's menu actions and the state it shows.
// 连接/断开 ride exactly the two methods the page's own toggle uses
// (requestStart / requestStop) — the tray is a second ENTRY POINT, never a second
// control path; 打开主窗口 is handled inside the tray service (startAbility).
// 0.0.33: there is no 退出 row of OURS any more — the official guide
// 《应用接入状态栏》 (开发步骤 6) makes the system generate that row itself and it
// 「不支持应用自定义」, so ours only produced a second 退出 beside it. The system row
// is therefore the only tray quit entry, and it runs the shared quit flow (which
// disconnects first, exactly like upstream's tray handleQuit()) because this page
// OWNS the one vpnExtension stop call site (requestStop) and registers it as the
// flow's disconnect step: the system row arrives at
// EntryAbility.onPrepareToTerminate and tears down the VPN the same way. On a
// phone none of the tray part is ever live: the service answers false once and
// its state push is a no-op.
import { TRAY_MENU_CONNECT, TRAY_MENU_DISCONNECT }
  from '../tray/NetBirdTrayModel';
import { setTrayActionListener, updateTrayState } from '../tray/NetBirdTrayService';
import { QUIT_REASON_SETTINGS, requestQuit, setQuitDisconnect }
  from '../tray/NetBirdQuitFlow';
// 0.0.36 响应式外壳 (DESIGN-HARMONY I1): the breakpoint classifier, the pane
// decision and the split branch's width budget are a PURE module — the host check
// selfcheck/run-harmony-layout.mts imports it byte-identical and pins every
// boundary. This page only feeds it the window's width (vp) and renders the branch
// it names; it never re-derives a threshold here.
//
// 0.0.37 (I2): the same module now also owns the rail's three-tier width table,
// the pane's state-driven DEFAULT destination, the xl indent limit and the visual
// scale (type sizes / rail paddings). The page still only asks it.
import {
  BUTTON_INLINE_WIDTH_VP, CONNECT_DISC_NARROW_FONT_FP, CONNECT_DISC_NARROW_SIZE_VP,
  CONNECT_DISC_WIDE_FONT_FP, CONNECT_DISC_WIDE_SIZE_VP, CONNECT_RING_WIDTH_VP,
  contentMaxWidthVp, COPY_ICON_GAP_VP,
  DETAIL_CONTENT_MAX_WIDTH_VP, DETAIL_ICON_BRANCH, DETAIL_ICON_CLOCK,
  DETAIL_ICON_COPY, DETAIL_ICON_DOWN, DETAIL_ICON_EXIT, DETAIL_ICON_GLOBE,
  DETAIL_ICON_KEY, DETAIL_ICON_LINK, DETAIL_ICON_NODE,
  DETAIL_ICON_PIN, DETAIL_ICON_SHIELD, DETAIL_ICON_STATUS, DETAIL_ICON_UP,
  DETAIL_ROW_CARD_PADDING_VP, DETAIL_ROW_GAP_VP, DETAIL_ROW_ICON_GAP_VP,
  DETAIL_ROW_ICON_SLOT_VP, DETAIL_ROW_LABEL_WIDTH_VP, DETAIL_ROW_MIN_HEIGHT_VP,
  DETAIL_ROW_PAGE_PADDING_VP, GUIDE_BLOCK_TOP_GAP_VP, GUIDE_BODY_LINE_HEIGHT_FP,
  GUIDE_EMPTY_MAX_WIDTH_VP, GUIDE_LOGIN,
  OV_HERO_ADDRESS, OV_HERO_FQDN, OV_ROW_ERROR, OV_ROW_NONE, OV_ROW_OFFLINE,
  OV_ROW_RELAY_IN_USE, OV_TILE_CONNECTED, OV_TILE_DIRECT, OV_TILE_RELAY,
  OVERVIEW_CONTENT_MAX_WIDTH_VP, OVERVIEW_OFFLINE_MAX_ROWS, OVERVIEW_TILE_HEIGHT_VP,
  OverviewFacts, overviewRowKeys, PANE_DEST_GUIDE,
  PANE_DEST_PEERS, PANE_DEST_SETTINGS, paneLayoutOf,
  PANE_TRANSITION_MS, PANE_TRANSITION_TRANSLATE_VP, FOCUS_RING_WIDTH_VP,
  PEER_DETAIL_CONNECTION, PEER_DETAIL_IDENTITY, PEER_DETAIL_ICE, PEER_DETAIL_PATH,
  peerDetailCopyValue, peerDetailIconKind, peerDetailSectionOf, peerFqdnDuplicatesTitle,
  PEER_LIST_CARD_RADIUS_VP, PEER_ROW_CONTENT_PADDING_VP, PEER_ROW_COPY_GLYPH_VP,
  PEER_ROW_COPY_SLOT_VP,
  PEER_ROW_COPY_TOUCH_VP, peerRowCopyVisible, PEER_ROW_DOT_VP,
  PEER_ROW_HIGHLIGHT_INSET_VP, PEER_ROW_HIGHLIGHT_RADIUS_VP, PEER_ROW_MIN_HEIGHT_VP,
  PEER_ROW_NAME_FP, PEER_ROW_SELECT_BAR_VP, peerContentMinWidthVp,
  peerListNavBarWidthFor, peerRowCondensed, peerRowIpWidthFor,
  peerRowNameWidthFor, RAIL_CARD_PADDING_VP,
  RAIL_DESTINATIONS_PAD_TOP_VP, RAIL_DESTINATIONS_PADDING_VP, RAIL_ENTRY_MIN_HEIGHT_VP,
  RAIL_INFO_COPY_SLOT_VP, RAIL_INFO_MIN_VALUE_VP,
  RAIL_NAV_BAR_WIDTH_VP, RAIL_NAV_BOTTOM_PADDING_VP, RAIL_NAV_LABEL_GAP_VP, RAIL_NAV_ROW_GAP_VP,
  RAIL_NAV_ROW_HEIGHT_VP, RAIL_NAV_ROW_PADDING_VP, RAIL_PAGE_PADDING_VP, RAIL_SEAM_WIDTH_VP,
  RAIL_WORDMARK_MARGIN_VP,
  PAGE_BACK_GLYPH_FP, PAGE_BACK_TARGET_VP, PAGE_TITLE_BAR_HEIGHT_VP, pagePaddingVp,
  PEER_SEARCH_HEIGHT_VP, PEER_SEARCH_RADIUS_VP,
  SETTINGS_DIVIDER_INSET_VP, SETTINGS_GROUP_RADIUS_VP, SETTINGS_GROUP_TITLE_BOTTOM_VP,
  SETTINGS_GROUP_TITLE_FP, SETTINGS_GROUP_TITLE_TOP_VP, SETTINGS_ROW_MIN_HEIGHT_VP,
  SETTINGS_ROW_PADDING_VP, TITLE_CHIP_PADDING_H_VP, TITLE_CHIP_PADDING_V_VP,
  TITLE_CHIP_RADIUS_VP,
  railConnectionMaxHeightVp, railInfoValueTextWidthFor, railTrafficVisible,
  railWidthFor, SECTION_CHEVRON_GLYPH_VP, SECTION_CHEVRON_PATH_COLLAPSED,
  SECTION_CHEVRON_PATH_EXPANDED, SECTION_CHEVRON_SLOT_VP, SECTION_CHEVRON_STROKE_VP,
  SECTION_HEADER_GAP_VP,
  settingsContentMaxWidthVp, splitPaneWidthVp,
  TYPE_APP_TITLE_FP, TYPE_BODY_FP, TYPE_CAPTION_FP, TYPE_CHEVRON_FP,
  TYPE_LARGE_TITLE_FP, TYPE_PAGE_TITLE_FP,
  TYPE_SCALE_MAX_DISC, TYPE_SCALE_MAX_ROW, TYPE_SECTION_TITLE_FP, TYPE_STAT_VALUE_FP,
  WidePaneFacts, wideGuideKind,
  widePaneDestination
} from './NetBirdHarmonyLayout';

// 0.0.36: the wide pane's two routes. The pane's BASE route is a real
// NavDestination (the "no peer selected" page), because split mode shows an EMPTY
// content area when the routing stack is empty ("分栏模式在默认情况下，栈中没有页面时
// 内容区展示空白", Navigation分栏开发) — the list must stay mounted AND the content
// area must say what to do.
const PEER_PANE_HOME_ROUTE: string = 'peerPaneHome';
const PEER_DETAIL_ROUTE: string = 'peerDetail';

// 0.0.53 — THE ONE SUBPAGE TRANSITION. Every block that appears/disappears as a
// CONDITION (the peer list ↔ the peer detail, 设置 ↔ 详细状态, 设置 ↔ 路由选择, the
// guide pane, both empty states) carries this effect, so a page change reads as one
// motion instead of a hard cut. It is `.transition()` on the CONDITIONAL node, i.e. it
// runs on mount/unmount only — never on the 1 s status tick, whose re-publish changes
// values inside nodes that stay mounted. 250 ms with the platform's friction curve:
// the spring/fling family's "settles, does not bounce" member; the 8 vp rise is the
// slight lift that says "a new layer came in" without moving the content far.
function paneTransition(): TransitionEffect {
  const param: AnimateParam = { duration: PANE_TRANSITION_MS, curve: Curve.Friction };
  return TransitionEffect.OPACITY.animation(param)
    .combine(TransitionEffect.translate({ y: PANE_TRANSITION_TRANSLATE_VP }).animation(param));
}

const DOMAIN: number = 0x2900;
const TAG: string = 'NetBirdVpn';
const BUNDLE_NAME: string = 'cn.alfadb.netbird';
const EXTENSION_ABILITY: string = 'NetBirdVpnExtensionAbility';
// 0.0.34 peer-status lag fix (device report `peer-status-lag/REPORT.md` §5 F3):
// the READER's tick. It is no longer a publication-rate copy of the extension's
// 5 s writer cadence (that was the 2 s value and the reason a peer-status edge
// could sit unrendered for up to 2 s after the document had already changed):
// the extension now publishes on the core's own state edges, so this tick is
// only how fast the page NOTICES a new document. The per-tick work stays bounded
// because the tick skips all re-derivation unless the document really moved
// (NetBirdStatusPolicy.statusDocumentStamp / shouldReapplyPublishedStatus) — an
// idle screen does LESS work than the old 2 s tick, not more.
const STATUS_POLL_MS: number = 1000;
// 2026-10-12 upstream tap handling: the recorded connect-failure verdict is shown
// as a Toast carrying the engine's own message (upstream Toast.LENGTH_LONG,
// MainActivity.java:1030-1036) exactly ONCE per verdict; the persistent channels
// stay the card's official state and the red error line.
const FAILURE_TOAST_MS: number = 4000;
// 0.0.59 (A2, 日志坑修复): 同一个自动重连 reason 的记录节流窗口。0.0.15 起是「每个进程
// 一条」，于是 0.0.58 真机上 19:28 那次 kill-record-absent 之后同一进程里的第二次、第三次
// 同类故障在日志里是**空白**的。现在改成「同一 reason 至少隔 600 s 才再记一条」：仍不会让
// 2 s 轮询刷屏，但同一故障的重复 episode 不再被吞掉。
const AUTO_RECONNECT_REPORT_INTERVAL_MS: number = 600000;
// Explicit logout channel (stop-time Logout defect, 2026-10-01): the UI
// process has NO connector (it lives in the VPN extension process), so the
// management Logout goes through the extension's one-shot ticket file and
// its answer file — the same shared-filesDir channel as the setup files.
// Budget: one extension watcher tick (5 s) + the native logout bound
// (8 s) + margin.
const LOGOUT_FILE_NAME: string = 'netbird-logout';
const LOGOUT_RESULT_FILE_NAME: string = 'netbird-logout-result';
const LOGOUT_WAIT_MS: number = 15000;
const LOGOUT_POLL_MS: number = 250;

export function navigationBackDecision(accountWebView: boolean, accountBusy: boolean,
  accountCommitting: boolean, configuredEditor: boolean, diagnostics: boolean,
  peerDetail: boolean, routeDetail: boolean): string {
  if (accountWebView) { return 'account-webview'; }
  if (accountBusy) { return accountCommitting ? 'consume' : 'cancel-account'; }
  if (configuredEditor) { return 'cancel-editor'; }
  if (diagnostics) { return 'close-diagnostics'; }
  if (peerDetail) { return 'close-peer'; }
  // 路由选择: an internal SETTINGS page — a back press closes it back to 设置
  // (the tab it was opened from), never to the desktop and never over the
  // editor/diagnostics/peer handlers above.
  if (routeDetail) { return 'close-route'; }
  return 'exit';
}

interface BusinessFailure extends Error {
  code?: number;
}

// The extension's `netbird-logout-result` answer body.
interface LogoutResultFile {
  ok: boolean;
  reason?: string;
  ticket_ms: number;
}

// ---------------------------------------------------------------------------
// 2026-10-07 详细状态页 (the client-side counterpart of `netbird status -d`):
// the published document carries the client-detail sections as loosely typed
// Objects (NetBirdConnector.PublishedStatus), so these local mirrors are read
// LENIENTLY: every field is type-checked at the read site, and an ABSENT
// section/field renders the honest 未知 — never a fabricated zero, 直连,
// 「已连接」 or 「未启用」. An older document (written before this increment)
// simply omits the sections and the same 未知 wording applies.
//
// Timestamp units follow the document contract exactly:
//   peers[].last_handshake_s  = AGE in seconds since the handshake (relative)
//   session_expires_at_s      = absolute Unix SECONDS (epoch)
//   updated_at_ms             = absolute Unix MILLISECONDS (epoch)
// ---------------------------------------------------------------------------

interface DetailManagementView {
  scheme: string;
  host: string;
  port: number;
}

interface DetailDnsView {
  ip: string;
  port: number;
}

interface DetailRouteView {
  network: string;
  is_default: boolean;
}

interface DetailDefaultRouteView {
  allowed: boolean;
  reason: string;
}

interface DetailNetworkView {
  available: boolean;
  prefix: string | null;
  // S3 (IPv6 overlay): the own v6 overlay address with its prefix, or null
  // when the core published none (the UI then renders NO v6 row at all).
  prefix_v6: string | null;
  interface_dns: string | null;
  dns_servers: DetailDnsView[];
  routes: DetailRouteView[];
  default_route: DetailDefaultRouteView | null;
  signal_uri: string | null;
}

// S4 (IPv6 overlay, D2/C): the published v6 section — the experimental switch,
// the core's v6 generation and the capture self-check verdict. Mirrors
// NetBirdUiModel.UiV6Status; read LENIENTLY (an older document omits the whole
// section and the page then renders no IPv6 status row at all).
interface DetailV6View {
  enabled: boolean;
  generation: number;
  state: string;
  reason: string;
  routes: number;
  captured: number;
}

interface DetailTrafficView {
  tx_packets: number;
  tx_bytes: number;
  rx_packets: number;
  rx_bytes_to_tun: number;
  dropped_no_route: number;
  decrypt_errors: number;
}

interface DetailRelayView {
  enabled: boolean;
  state: string;
  current_url: string | null;
  urls: string[];
  reconnects: number;
  transport_bytes: number;
  token_valid: boolean;
  last_error_class: string | null;
}

// One label/value line of the detail screen.
interface DetailField {
  label: string;
  value: string;
}

// Wording for an absent section/field: the document either predates the field
// or the core never delivered it — BOTH are 未知, never a default value.
const UNKNOWN_DOC: string = '未知（状态文档未提供）';
const UNKNOWN_CORE: string = '未知（核心未上报）';
// The route row lists at most this many routes inline; past it the detail page
// switches to one viewable row per route (nothing is silently hidden).
const ROUTE_SUMMARY_LIMIT: number = 8;
// Line cap for a DetailRow that carries a whole multi-line block (the per-peer
// status / ICE blocks). The SDK accepts [0, INT32_MAX]; 0 shows nothing and
// INT32_MAX risks layout arithmetic overflow, so this stays a large finite cap:
// far past anything a phone screen (inside the page's outer Scroll) can render,
// which is what "show the full block" means in practice.
const DETAIL_BLOCK_MAX_LINES: number = 1000;

// 2026-10-13: WHAT the one ArkWeb PKCE surface was opened FOR. The SSO run is
// the same in all three cases (upstream `runOAuthFlow`,
// client/android/login.go:216-232), so there is ONE webview/callback pair; the
// intent decides what the exchanged JWT is handed to afterwards:
//   setup   → the management Login/registration, then persist + connect
//             (`auth.login(...)` before `connectClient.Run`, client.go:194-215)
//   connect → the SAME management Login, then connect — the connect toggle's
//             login-required branch, upstream HomeFragment.java:193-200 where
//             `switchConnection(true)` makes the engine start run the
//             interactive SSO
//   extend  → the management ExtendAuthSession and nothing else
//             (`client/android/session.go:127-155`)
const ACCOUNT_INTENT_SETUP: string = 'setup';
const ACCOUNT_INTENT_CONNECT: string = 'connect';
const ACCOUNT_INTENT_EXTEND: string = 'extend';
// Upstream's extend toasts: LENGTH_SHORT on success and LENGTH_LONG on failure
// (MainActivity.java:1073-1086). Same 4 s as the connect-failure toast.
const SESSION_TOAST_MS: number = 4000;
// 0.0.43 (I8) §3: the copy confirmation. A SHORT toast (2 s): a copy is a done
// deal the user asked for, not a verdict that needs reading, and the string it
// confirms is on the clipboard rather than in the message.
const COPY_TOAST_MS: number = 2000;
const COPY_DONE_TEXT: string = '已复制';

// Lenient section readers: undefined/null (absent section or an explicit null)
// return null; anything else is asserted to the local mirror and every field
// read is guarded individually below. Never throws.
function readNetworkView(raw: Object | null | undefined): DetailNetworkView | null {
  if (raw === undefined || raw === null) {
    return null;
  }
  return raw as DetailNetworkView;
}

function readV6View(raw: Object | null | undefined): DetailV6View | null {
  if (raw === undefined || raw === null) {
    return null;
  }
  const view: DetailV6View = raw as DetailV6View;
  if (typeof view.state !== 'string' || view.state.length === 0) {
    return null; // a malformed section is "no status", never a fabricated 关
  }
  // Build a FRESH view with every field type-checked: an older/foreign writer
  // must never hand the wording helper an undefined reason or a NaN count.
  const fresh: DetailV6View = {
    enabled: view.enabled === true,
    generation: typeof view.generation === 'number' && Number.isInteger(view.generation)
      ? view.generation : -1,
    state: view.state,
    reason: typeof view.reason === 'string' ? view.reason : '',
    routes: typeof view.routes === 'number' && Number.isFinite(view.routes) ? view.routes : 0,
    captured: typeof view.captured === 'number' && Number.isFinite(view.captured)
      ? view.captured : 0
  };
  return fresh;
}

function readTrafficView(raw: Object | null | undefined): DetailTrafficView | null {
  if (raw === undefined || raw === null) {
    return null;
  }
  return raw as DetailTrafficView;
}

function readRelayView(raw: Object | null | undefined): DetailRelayView | null {
  if (raw === undefined || raw === null) {
    return null;
  }
  return raw as DetailRelayView;
}

// 2026-10-10 后台保活（实验）: the live-view body's four numbers, taken from the
// SAME status document the 2 s tick already read (never a second read). A
// missing or absurd counter stays -1 = 未知 and is rendered as such by the pure
// policy — a counter that could not be read is never shown as 0.
function keepAliveStatusOf(status: PublishedStatus): KeepAliveStatus {
  const peers: UiPeerEntry[] =
    status.peers !== undefined && status.peers !== null ? status.peers : [];
  const traffic: DetailTrafficView | null = readTrafficView(status.wg_traffic);
  const txBytes: number = traffic !== null && Number.isFinite(traffic.tx_bytes)
    ? traffic.tx_bytes : -1;
  const rxBytes: number = traffic !== null && Number.isFinite(traffic.rx_bytes_to_tun)
    ? traffic.rx_bytes_to_tun : -1;
  const keepAliveStatus: KeepAliveStatus = {
    onlinePeers: onlinePeerCount(peers),
    peerCount: peers.length,
    txBytes: txBytes,
    rxBytes: rxBytes
  };
  return keepAliveStatus;
}

// The management authority section: scheme + host + port only (the published
// document never carries the configured URL string). null when absent OR when
// the object carries no host — an endpoint without a host is not renderable
// and must not print "://".
function readManagementView(raw: Object | null | undefined): DetailManagementView | null {
  if (raw === undefined || raw === null) {
    return null;
  }
  const view: DetailManagementView = raw as DetailManagementView;
  if (typeof view.host !== 'string' || view.host.length === 0) {
    return null;
  }
  return view;
}

// Human-readable byte size for the aggregate counters (binary units). A
// non-finite/negative value is 未知, not "0 B".
function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return '未知';
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  const units: string[] = ['KB', 'MB', 'GB', 'TB', 'PB'];
  let value: number = bytes / 1024;
  let index: number = 0;
  while (value >= 1024 && index < units.length - 1) {
    value = value / 1024;
    index++;
  }
  return `${Math.round(value * 10) / 10} ${units[index]}`;
}

// Formatted size + the exact counter value (the diagnostics page is where the
// byte-reconciliation numbers must stay readable verbatim).
function byteText(bytes: number): string {
  return `${formatBytes(bytes)}（${bytes} 字节）`;
}

function pad2(value: number): string {
  return value < 10 ? `0${value}` : `${value}`;
}

// Absolute Unix SECONDS (epoch) rendered in the device's local zone. This is
// NOT the handshake field: session_expires_at_s is a deadline, whereas
// peers[].last_handshake_s is an age and is rendered by lastHandshakeText.
function formatEpochSeconds(epochS: number): string {
  const date: Date = new Date(epochS * 1000);
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ` +
    `${pad2(date.getHours())}:${pad2(date.getMinutes())}:${pad2(date.getSeconds())}`;
}

// Remaining time until an absolute Unix-SECONDS deadline ('已到期' once past).
function remainingText(epochS: number): string {
  const seconds: number = Math.floor(epochS - Date.now() / 1000);
  if (seconds <= 0) {
    return '已到期';
  }
  const days: number = Math.floor(seconds / 86400);
  const hours: number = Math.floor((seconds % 86400) / 3600);
  const minutes: number = Math.floor((seconds % 3600) / 60);
  if (days > 0) {
    return `剩余 ${days} 天 ${hours} 小时`;
  }
  if (hours > 0) {
    return `剩余 ${hours} 小时 ${minutes} 分`;
  }
  if (minutes > 0) {
    return `剩余 ${minutes} 分`;
  }
  return `剩余 ${seconds} 秒`;
}

// Relative age of a millisecond epoch stamp (the published document itself).
function secondsAgoText(epochMs: number): string {
  const seconds: number = Math.max(0, Math.floor((Date.now() - epochMs) / 1000));
  if (seconds < 60) {
    return `${seconds} 秒前`;
  }
  const minutes: number = Math.floor(seconds / 60);
  if (minutes < 60) {
    return `${minutes} 分钟前`;
  }
  return `${Math.floor(minutes / 60)} 小时前`;
}

// 运行时长 (2026-10-07): the CONNECTOR PROCESS's own age, computed from the
// core's `started_at_unix` (Unix SECONDS, passed through the published
// document, which carries it only for a positive integer stamp). It is a
// process clock — never a management connection verdict (that stays 状态 /
// 信号连接). An absent stamp is 未知, exactly like every other field the
// document did not carry.
function uptimeText(startedAtUnix: number | undefined): string {
  if (typeof startedAtUnix !== 'number' || !Number.isInteger(startedAtUnix) ||
    startedAtUnix <= 0) {
    return UNKNOWN_DOC;
  }
  const seconds: number = Math.floor(Date.now() / 1000) - startedAtUnix;
  return `已运行 ${durationText(seconds)}（核心启动于 ${formatEpochSeconds(startedAtUnix)}）`;
}

// Human duration for a second count. A sub-minute age — including a
// clock-skewed negative one — reads 不足 1 分钟, never a negative duration.
function durationText(seconds: number): string {
  if (seconds < 60) {
    return '不足 1 分钟';
  }
  const days: number = Math.floor(seconds / 86400);
  const hours: number = Math.floor((seconds % 86400) / 3600);
  const minutes: number = Math.floor((seconds % 3600) / 60);
  if (days > 0) {
    return `${days} 天 ${hours} 小时`;
  }
  if (hours > 0) {
    return `${hours} 小时 ${minutes} 分`;
  }
  return `${minutes} 分钟`;
}

// The relay client's runtime state token (core relay_state_token contract:
// disconnected | dialing | handshaking | authenticating | ready |
// reconnecting | dead) rendered in Chinese; an unknown token prints verbatim
// instead of being guessed into a plausible state.
function relayStateText(state: string): string {
  if (typeof state !== 'string' || state.length === 0) {
    return UNKNOWN_DOC;
  }
  if (state === 'ready') {
    return '已就绪（中继会话可用）';
  }
  if (state === 'dialing') {
    return '拨号中';
  }
  if (state === 'handshaking') {
    return '握手中';
  }
  if (state === 'authenticating') {
    return '认证中';
  }
  if (state === 'reconnecting') {
    return '重连中';
  }
  if (state === 'disconnected') {
    return '未连接';
  }
  if (state === 'dead') {
    return '已停止';
  }
  return state;
}

// One counter rendered as "N 包" — 未知 when the document did not carry a
// number (never "undefined 包").
function packetsText(packets: number): string {
  return typeof packets === 'number' ? `${packets} 包` : UNKNOWN_DOC;
}

// 对端 bearer line. carrier_known=false means the core's WG session view did
// not carry this peer (map-only peer): the two bearer booleans are then NOT
// observations, so the honest answer is 未知 — never 直连 and never "未使用
// 中继".
function peerCarrierText(peer: UiPeerEntry): string {
  if (!peer.carrier_known) {
    return '未知（核心未上报该对端的会话信息）';
  }
  if (peer.on_carrier) {
    return peer.carrier_attached ? '中继承载（已附着）' : '中继承载（未附着）';
  }
  return '未使用中继';
}

// 对端 status line: management-online is NOT the same fact as "this device
// has a tunnel to the peer" — the three-state distinction is spelled out.
function peerStatusDetailText(peer: UiPeerEntry): string {
  if (peer.status === 'connected') {
    return '已连接（本机隧道已建立）';
  }
  if (peer.status === 'idle') {
    return '空闲（管理端在线，本机暂无隧道会话）';
  }
  return '离线（管理端标记为离线）';
}

// 中继通道地址 (2026-10-07): the peer's OWN actual ATTACHED relay lane from
// the core's live attached-lane table (UiPeerEntry.actual_relay_url) — the
// address that lane really rides, never the LOCAL relay session
// (UiStatusDocument.relay_url) and never a merely configured relay. Three
// states, read apart:
//   actual_relay_known !== true (key absent / lane table not delivered) -> 未知;
//   known true, value null -> the table WAS delivered and NO lane is attached
//     to this peer: an observation about the lane table only. It does NOT say
//     the peer is 直连 and does NOT say no relay transport exists — the
//     selected bearer stays the connection/on_carrier verdict (承载 row);
//   known true, value string -> the attached lane URL verbatim. An attached
//     lane can coexist with a direct path as a standby, so an address here
//     never means "this peer is being relayed right now".
function peerRelayText(peer: UiPeerEntry): string {
  if (peer.actual_relay_known !== true) {
    return '未知（核心未上报该对端的中继通道）';
  }
  const url: string | null | undefined = peer.actual_relay_url;
  if (typeof url === 'string' && url.length > 0) {
    return url;
  }
  if (url === null || url === undefined) {
    return '无已附着的中继通道（不代表直连）';
  }
  return '未知（核心未上报该对端的中继通道）';
}

// One per-peer payload byte counter (core wg_peers[] tx_bytes / rx_bytes: the
// peer's PLAINTEXT inner-IP bytes, cumulative since THAT peer's tunnel was
// created). The published peer view carries the number when the core delivered
// one and OMITS the key for a map-only peer, so a missing key is 未知 while a
// delivered 0 stays a real 0 B. These are NOT the aggregate 流量统计 rows:
// 发送（加密后）there counts ENCAPSULATED wire bytes — the two must never share
// a label.
function peerPayloadBytesText(peer: UiPeerEntry, sent: boolean): string {
  const value: number | undefined = sent ? peer.tx_bytes : peer.rx_bytes;
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) {
    return UNKNOWN_CORE;
  }
  return byteText(value);
}

// ---- 2026-10-08 per-peer ICE 明细 (core `ice_peers`) -----------------------
// Display helpers for UiPeerEntry.ice. `ice` ABSENT means the core delivered no
// readable ICE detail for this peer: ICE 未知 (an observation, never a default
// state and never a placeholder endpoint). A PRESENT detail with null endpoints
// means no candidate pair was selected YET: 尚未选中 (never candidate #1).
//
// ICE is a CANDIDATE-PATH view only. It never overrides the WG-session verdict
// (状态 / 连接方式 / 承载 / 中继通道地址), and "ICE 已连接" never means the
// current traffic is direct — `reachable` is the core's own usability flag, and
// a `disconnected` peer keeps its retained pair with reachable=false, so those
// endpoints are labelled as the PREVIOUS selection instead of a live path.

function iceStateText(state: string): string {
  if (typeof state !== 'string' || state.length === 0) {
    return '未知（核心未给出状态）';
  }
  if (state === 'idle') {
    return '空闲（idle）';
  }
  if (state === 'gathering') {
    return '收集中（gathering）';
  }
  if (state === 'checking') {
    return '连通性检查中（checking）';
  }
  if (state === 'connected') {
    return '已连接（connected）';
  }
  if (state === 'disconnected') {
    return '已断开（disconnected）';
  }
  if (state === 'failed') {
    return '失败（failed）';
  }
  return state;
}

// 主导 = this device controls the session, 响应 = the peer does. Only the
// core's own boolean is a role; null (no session established, or not
// delivered) is 未知 — never a default role.
function iceRoleText(controlling: boolean | null): string {
  if (controlling === true) {
    return '主导（本机为控制方）';
  }
  if (controlling === false) {
    return '响应（对端为控制方）';
  }
  return '未知（核心未给出角色）';
}

// The selected-pair candidate type in Chinese, token kept in parentheses; an
// unexpected token prints verbatim instead of being guessed into a type.
function iceCandidateTypeText(type: string): string {
  if (typeof type !== 'string' || type.length === 0) {
    return '未知类型';
  }
  if (type === 'host') {
    return '主机（host）';
  }
  if (type === 'srflx') {
    return '服务器反射（srflx）';
  }
  if (type === 'prflx') {
    return '对端反射（prflx）';
  }
  if (type === 'relay') {
    return '中继（relay）';
  }
  return type;
}

// How to read a selected pair the detail carries: a reachable detail is the
// CURRENT selection; a disconnected/failed one may retain its last pair, which
// is then labelled as the previous selection (never a live path); anything
// else non-reachable is 已选中但当前不可用.
function iceSelectionPrefixText(ice: UiPeerIceDetail): string {
  if (ice.reachable === true) {
    return '当前选中';
  }
  if (ice.state === 'disconnected' || ice.state === 'failed') {
    return '上次选中（连接已断开，可能已失效）';
  }
  return '已选中（当前不可用）';
}

// One selected-pair endpoint: candidate type + address:port. null/absent is
// 尚未选中 — an observation about THIS detail (it was delivered), never 未知
// and never the first candidate standing in for a missing selection.
function iceEndpointText(endpoint: UiPeerIceEndpoint | null | undefined,
  ice: UiPeerIceDetail): string {
  if (endpoint === null || endpoint === undefined) {
    return '尚未选中';
  }
  const address: string = typeof endpoint.address === 'string' && endpoint.address.length > 0
    ? endpoint.address : '地址未知';
  const port: string = typeof endpoint.port === 'number' ? `${endpoint.port}` : '端口未知';
  return `${iceSelectionPrefixText(ice)}：${iceCandidateTypeText(endpoint.type)} ${address}:${port}`;
}

// The core's usability verdict for this peer's ICE path (Connected AND the WG
// endpoint was applied). It is NOT the WG connection verdict — that stays
// 状态 / 连接方式 / 承载 / 中继通道地址.
function iceReachText(ice: UiPeerIceDetail): string {
  if (ice.reachable === true) {
    return '可达（ICE 已连接且 WG 端点已应用）';
  }
  if (ice.endpoint_applied === true) {
    return '不可达（WG 端点曾应用，当前不可用）';
  }
  return '不可达（尚未应用 WG 端点）';
}

function iceErrorText(ice: UiPeerIceDetail): string {
  const errorClass: string | null = ice.last_error_class;
  return typeof errorClass === 'string' && errorClass.length > 0 ? errorClass : '无';
}

// The per-peer ICE block of the detailed-status screen (6 lines, one block per
// peer). An absent detail collapses to the single 未知 line.
function peerIceBlockText(peer: UiPeerEntry): string {
  const ice: UiPeerIceDetail | undefined = peer.ice;
  if (ice === undefined || ice === null) {
    return '未知（核心未上报该对端的 ICE 详情）';
  }
  const lines: string[] = [];
  lines.push(`ICE 状态：${iceStateText(ice.state)}`);
  lines.push(`ICE 角色：${iceRoleText(ice.controlling)}`);
  lines.push(`ICE 本端：${iceEndpointText(ice.selected_local, ice)}`);
  lines.push(`ICE 对端：${iceEndpointText(ice.selected_remote, ice)}`);
  lines.push(`ICE 可达性：${iceReachText(ice)}`);
  lines.push(`ICE 最近错误：${iceErrorText(ice)}`);
  return lines.join('\n');
}

// The per-peer block of the detail screen: endpoint / local egress / overlay
// networks, each with its honest unavailable wording. The 中继通道地址 line is
// the peer's OWN actual attached lane (peerRelayText), kept apart from the
// LOCAL relay session URL — the local relay URL is never presented as the
// peer's.
function peerBlockText(peer: UiPeerEntry): string {
  const lines: string[] = [];
  lines.push(`状态：${peerStatusDetailText(peer)}`);
  lines.push(`连接方式：${peer.online ? connectionLabel(peer.connection) : '未知（无本机会话）'}`);
  lines.push(`NetBird IP：${peer.ip.length > 0 ? peer.ip : '未知'}`);
  lines.push(`对端端点：${peer.endpoint.length > 0 ? peer.endpoint : UNKNOWN_CORE}`);
  lines.push(`本机出口：${peer.egress_local.length > 0 ? peer.egress_local : UNKNOWN_CORE}`);
  lines.push(`对端网络：${peer.allowed_ips.length > 0 ? peer.allowed_ips.join('、') : UNKNOWN_CORE}`);
  lines.push(`承载：${peerCarrierText(peer)}`);
  lines.push(`中继通道地址：${peerRelayText(peer)}`);
  lines.push(`最近握手：${lastHandshakeText(peer.last_handshake_s)}`);
  lines.push(`发送（明文）：${peerPayloadBytesText(peer, true)}`);
  lines.push(`接收（明文）：${peerPayloadBytesText(peer, false)}`);
  return lines.join('\n');
}

// The configured resolver set in management order (priority order, verbatim).
// Port 0 means the core reported no port — the bare IP is then printed rather
// than a fabricated :0.
function dnsServersText(network: DetailNetworkView): string {
  if (network.dns_servers === undefined || network.dns_servers === null ||
    network.dns_servers.length === 0) {
    return '未配置';
  }
  const parts: string[] = [];
  for (let i = 0; i < network.dns_servers.length; i++) {
    const server: DetailDnsView = network.dns_servers[i];
    if (server === undefined || server === null || typeof server.ip !== 'string' ||
      server.ip.length === 0) {
      continue;
    }
    parts.push(typeof server.port === 'number' && server.port > 0
      ? `${server.ip}:${server.port}` : server.ip);
  }
  return parts.length > 0 ? parts.join('、') : '未配置';
}

// The managed route set as exported (network.routes). A held 0.0.0.0/0 is
// ABSENT here BY CONTRACT — it is reported by the default-route gate below,
// never invented into this list. Up to ROUTE_SUMMARY_LIMIT routes are listed
// inline; past that the row carries only the count and networkFields() renders
// EVERY route as its own row — the detail page must not silently hide routes
// beyond the old 8-entry summary.
function routeLine(route: DetailRouteView): string {
  if (route.is_default !== true) {
    return route.network;
  }
  // 出口节点成对接管两族默认路由（同进同出）：0.0.0.0/0 标成 IPv4+IPv6，
  // 单列的 ::/0 明确标 IPv6，二者不再共用「默认路由」一个称呼。
  const isV6: boolean = typeof route.network === 'string' && route.network.indexOf(':') >= 0;
  return isV6
    ? `${route.network}（默认路由（IPv6））`
    : `${route.network}（默认路由（IPv4+IPv6））`;
}

function routesText(network: DetailNetworkView): string {
  if (network.routes === undefined || network.routes === null ||
    network.routes.length === 0) {
    return '未下发';
  }
  const total: number = network.routes.length;
  if (total > ROUTE_SUMMARY_LIMIT) {
    return `共 ${total} 条（下列逐条列出）`;
  }
  const listed: string[] = [];
  for (let i = 0; i < total; i++) {
    const route: DetailRouteView = network.routes[i];
    if (route === undefined || route === null || typeof route.network !== 'string' ||
      route.network.length === 0) {
      continue;
    }
    listed.push(routeLine(route));
  }
  return listed.length > 0 ? `${listed.join('、')}（共 ${total} 条）` : `${total} 条（核心未给出网络）`;
}

// The default-route gate verdict: allowed=true means 0.0.0.0/0 was really
// handed to the tunnel; allowed=false means it is HELD (the core's reason
// token says why). A missing verdict is 未知 — never "held" or "allowed".
function defaultRouteText(network: DetailNetworkView): string {
  const gate: DetailDefaultRouteView | null = network.default_route;
  if (gate === null || gate === undefined) {
    return UNKNOWN_CORE;
  }
  if (gate.allowed === true) {
    return '已下发（默认路由（IPv4+IPv6））';
  }
  const reason: string = typeof gate.reason === 'string' && gate.reason.length > 0
    ? gate.reason : '核心未给出原因';
  return `已保留未下发（原因：${reason}）`;
}

// 0.0.44 (I9) — ONE COMPONENT DRAWS EVERY GLYPH THE ROWS NEED.
//
// THE GLYPHS ARE DRAWN, NOT SYMBOL RESOURCES, and that decision is I8's, restated
// here because I9 multiplies it by thirteen. SymbolGlyph exists in this SDK
// (component/symbolglyph.d.ts:29) and takes `$r('sys.symbol.*')`, but the symbol
// NAMES are not enumerable from the SDK: they live in the device's system resource
// package, the only `sys.symbol` occurrences in the SDK's own d.ts files are doc
// EXAMPLES (symbolglyph.d.ts:34's ohos_wifi, symbol_span.d.ts:41's ohos_wifi), and
// nothing in build-tools resolves or lists them. A name a host selfcheck cannot
// verify is a runtime failure waiting for a typo, and this project has already
// answered the same question the same way twice (the search field's magnifier) — so
// every glyph is ArkUI primitives inside ONE 16 vp box, monochrome, tinted
// `nb_text_muted` (the row's own label colour), painting nothing outside the box:
//
//   pin      a ring with a filled centre over a 45°-rotated square (the point)
//   globe    a ring, a vertical ellipse through it (the meridian), a diameter bar
//   node     a rounded box with two slits (a bounded host / a network segment)
//   link     two overlapping rings (a chain) — the bearer / relay channel
//   key      a small ring on a 45° shaft, with a tooth
//   clock    a ring with two hands out of its centre
//   status   the app's own verdict dot: one filled disc
//   exit     a plug: two prongs above a rounded body (本机出口)
//   up/down  a shaft with a two-bar chevron head, mirrored (发送 / 接收)
//   shield   a rounded top block over a 45°-rotated square (a filled badge)
//   branch   a stem forking into two 35° diagonals (candidate paths)
//   copy     I8's two overlapping rounded sheets (the row's TRAILING mark)
//
// The shape APIs used are the documented ones: Circle/Ellipse with `{ width, height }`
// in vp (circle.d.ts:72-84 / ellipse.d.ts:30-56), `fill`/`fillOpacity`/`stroke`/
// `strokeWidth` from CommonShapeMethod (common.d.ts:23031-23443), and the plain
// `border`/`borderRadius`/`backgroundColor`/`rotate`/`offset` attributes for the bar
// and sheet primitives (the same ones I8's copy mark and the app's verdict dots use).
// `Path`/`Polygon` are deliberately NOT used: their coordinates are px, not vp
// (path.d.ts:135), so they could not be sized from this file's vp constants.
@Component
struct FieldIcon {
  // The glyph kind (NetBirdHarmonyLayout's DETAIL_ICON_*). An unknown kind draws an
  // empty 16 vp box rather than throwing inside the render pass.
  @Prop kind: string = '';

  build() {
    Stack() {
      if (this.kind === DETAIL_ICON_PIN) {
        // The ring …
        Circle({ width: 9, height: 9 })
          .fillOpacity(0)
          .stroke($r('app.color.nb_text_muted'))
          .strokeWidth(1.5)
          .offset({ x: 0, y: -3 })
        Circle({ width: 3, height: 3 })
          .fill($r('app.color.nb_text_muted'))
          .offset({ x: 0, y: -3 })
        // … and the point below it.
        Column()
          .width(6)
          .height(6)
          .border({ width: 1.5, color: $r('app.color.nb_text_muted') })
          .rotate({ angle: 45 })
          .offset({ x: 0, y: 4 })
      } else if (this.kind === DETAIL_ICON_GLOBE) {
        Circle({ width: 14, height: 14 })
          .fillOpacity(0)
          .stroke($r('app.color.nb_text_muted'))
          .strokeWidth(1.5)
        Ellipse({ width: 6, height: 14 })
          .fillOpacity(0)
          .stroke($r('app.color.nb_text_muted'))
          .strokeWidth(1.5)
        Column()
          .width(12)
          .height(1.5)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
      } else if (this.kind === DETAIL_ICON_NODE) {
        Column()
          .width(12)
          .height(14)
          .borderRadius(3)
          .border({ width: 1.5, color: $r('app.color.nb_text_muted') })
        Column()
          .width(7)
          .height(1.5)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 0, y: -3 })
        Column()
          .width(7)
          .height(1.5)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 0, y: 1 })
      } else if (this.kind === DETAIL_ICON_LINK) {
        // Two rings overlapping by 3 vp: a chain link, the bearer.
        Circle({ width: 9, height: 9 })
          .fillOpacity(0)
          .stroke($r('app.color.nb_text_muted'))
          .strokeWidth(1.5)
          .offset({ x: -3, y: 0 })
        Circle({ width: 9, height: 9 })
          .fillOpacity(0)
          .stroke($r('app.color.nb_text_muted'))
          .strokeWidth(1.5)
          .offset({ x: 3, y: 0 })
      } else if (this.kind === DETAIL_ICON_KEY) {
        Circle({ width: 7, height: 7 })
          .fillOpacity(0)
          .stroke($r('app.color.nb_text_muted'))
          .strokeWidth(1.5)
          .offset({ x: -4, y: -4 })
        // The shaft, 45°, from the ring's edge to the box's lower-right …
        Column()
          .width(10)
          .height(1.5)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: 45 })
          .offset({ x: 2, y: 2 })
        // … and its tooth, across the shaft.
        Column()
          .width(4)
          .height(1.5)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: -45 })
          .offset({ x: 3, y: 3 })
      } else if (this.kind === DETAIL_ICON_CLOCK) {
        Circle({ width: 14, height: 14 })
          .fillOpacity(0)
          .stroke($r('app.color.nb_text_muted'))
          .strokeWidth(1.5)
        Column()
          .width(1.5)
          .height(5)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 0, y: -2 })
        Column()
          .width(4.5)
          .height(1.5)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 1.75, y: 1 })
      } else if (this.kind === DETAIL_ICON_STATUS) {
        // The app's own verdict dot, at glyph scale: one disc, no ring.
        Circle({ width: 9, height: 9 })
          .fill($r('app.color.nb_text_muted'))
      } else if (this.kind === DETAIL_ICON_EXIT) {
        // A plug: the body …
        Column()
          .width(9)
          .height(9)
          .borderRadius(2.5)
          .border({ width: 1.5, color: $r('app.color.nb_text_muted') })
          .offset({ x: 0, y: 3 })
        // … and its two prongs.
        Column()
          .width(1.5)
          .height(4)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: -2.25, y: -5 })
        Column()
          .width(1.5)
          .height(4)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 2.25, y: -5 })
      } else if (this.kind === DETAIL_ICON_UP) {
        Column()
          .width(1.5)
          .height(12)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 0, y: 1 })
        // The two head bars meet at (0, -6), so the head points up.
        Column()
          .width(1.5)
          .height(6)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: -45 })
          .offset({ x: -2, y: -4 })
        Column()
          .width(1.5)
          .height(6)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: 45 })
          .offset({ x: 2, y: -4 })
      } else if (this.kind === DETAIL_ICON_DOWN) {
        Column()
          .width(1.5)
          .height(12)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 0, y: -1 })
        Column()
          .width(1.5)
          .height(6)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: 45 })
          .offset({ x: -2, y: 4 })
        Column()
          .width(1.5)
          .height(6)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: -45 })
          .offset({ x: 2, y: 4 })
      } else if (this.kind === DETAIL_ICON_SHIELD) {
        // A filled badge silhouette: the shoulders, then the point.
        Column()
          .width(12)
          .height(9)
          .borderRadius({ topLeft: 4, topRight: 4 })
          .backgroundColor($r('app.color.nb_text_muted'))
          .offset({ x: 0, y: -3 })
        Column()
          .width(8.5)
          .height(8.5)
          .borderRadius(1)
          .backgroundColor($r('app.color.nb_text_muted'))
          .rotate({ angle: 45 })
          .offset({ x: 0, y: 2.5 })
      } else if (this.kind === DETAIL_ICON_BRANCH) {
        // A stem forking into two candidate paths.
        Column()
          .width(1.5)
          .height(6)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .offset({ x: 0, y: 4 })
        Column()
          .width(1.5)
          .height(7)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: -35 })
          .offset({ x: -3.5, y: -3 })
        Column()
          .width(1.5)
          .height(7)
          .backgroundColor($r('app.color.nb_text_muted'))
          .borderRadius(1)
          .rotate({ angle: 35 })
          .offset({ x: 3.5, y: -3 })
      } else if (this.kind === DETAIL_ICON_COPY) {
        // I8's mark, kept verbatim: the sheet behind, up and to the left …
        Column()
          .width(8)
          .height(10)
          .borderRadius(2)
          .border({ width: 1.5, color: $r('app.color.nb_text_muted') })
          .offset({ x: -3, y: -3 })
        // … and the sheet in front, down and to the right: the two overlap by 5 x 7
        // vp inside the 16 vp box, which is what makes the pair read as "copy".
        Column()
          .width(8)
          .height(10)
          .borderRadius(2)
          .border({ width: 1.5, color: $r('app.color.nb_text_muted') })
          .offset({ x: 3, y: 3 })
      }
    }
    .width(DETAIL_ROW_ICON_SLOT_VP)
    .height(DETAIL_ROW_ICON_SLOT_VP)
  }
}

// 0.0.43 (I8) §3 — THE COPY AFFORDANCE, one component for every surface that has
// one (the peer list's name/IP, the peer detail's identifier/address rows, the rail's
// local NetBird IP / 域名). 0.0.44 (I9) widened the detail pane's copyable set to the
// owner's six identifier/address rows and moved the GLYPH itself into FieldIcon
// above, so the row layout has exactly one drawing of each mark; this component keeps
// what is specific to a copy control: the touch target and the write.
//
// THE TOUCH TARGET IS 40 x 40 vp THOUGH THE GLYPH IS 16. The node's layout slot is
// PEER_ROW_COPY_SLOT_VP (= the 16 vp glyph, because the slot is reserved on every
// row of the list tier and a taller node raised the rows — the 0.0.43 device frame)
// and `responseRegion` (component/common.d.ts:17311, public since API 8: "Sets one
// or more touch targets ... The default touch target is the entire component")
// widens the HIT area to PEER_ROW_COPY_TOUCH_VP (40) around the glyph. The region is
// the only thing larger than the glyph — nothing is painted outside the 16 vp mark,
// so no target overlaps the text or the chip on screen.
//
// VISIBILITY IS `Visibility.Hidden`, NEVER `Visibility.None`
// (component/enums.d.ts:1831-1861 — Hidden "is hidden, and a placeholder is used
// for it in the layout"): the slot keeps its place in the row, so a pointer
// arriving on a row cannot reflow the name being read. The state that drives it is
// the OBSERVED hover/selection of the row (this.hoveredPeerKey / selectedPeer), not
// a field of the row — see the row key note in peerRow.
@Component
struct CopyIconButton {
  @Prop value: string = '';
  @Prop visible: boolean = true;
  onCopy: (value: string) => void = (): void => {
  };

  build() {
    Stack() {
      FieldIcon({ kind: DETAIL_ICON_COPY })
    }
    .width(PEER_ROW_COPY_SLOT_VP)
    .height(PEER_ROW_COPY_SLOT_VP)
    .responseRegion({
      x: -(PEER_ROW_COPY_TOUCH_VP - PEER_ROW_COPY_SLOT_VP) / 2,
      y: -(PEER_ROW_COPY_TOUCH_VP - PEER_ROW_COPY_SLOT_VP) / 2,
      width: PEER_ROW_COPY_TOUCH_VP,
      height: PEER_ROW_COPY_TOUCH_VP
    })
    .visibility(this.visible ? Visibility.Visible : Visibility.Hidden)
    .onClick(() => {
      // The string is the caller's, never re-derived here: the name icon copies the
      // hostname and the IP icon copies the address because that is what the row
      // handed this component (I8's own acceptance test; I9's is the same rule over
      // the six identifier/address rows).
      this.onCopy(this.value);
    })
  }
}

// One label/value row of the detail screens. A child @Component with @Prop —
// NOT the old @Builder(fieldRow): a @Builder's by-value expression arguments
// are frozen at mount in ArkUI (the B.1 device defect), while @Prop re-syncs
// from the parent every time the observed published state re-renders.
//
// 0.0.44 (I9): the PEER DETAIL pane's rows carry the official client's leading
// semantic glyph (`iconKind`, from the pure peerDetailIconKind mapping) and put the
// value at the row's end (`valueEnd`), and they are a 48 vp band with their content
// centred vertically (DETAIL_ROW_MIN_HEIGHT_VP). A row WITHOUT an icon — the
// settings / 详细状态 / 关于 pages, whose calls are unchanged since I4 — keeps
// today's Top-aligned, content-sized row, so nothing outside the peer pane moves.
@Component
struct DetailRow {
  @Prop label: string = '';
  @Prop value: string = '';
  // 2026-10-08: parameterized line cap. 8 is right for the single-value rows
  // (a wrapped endpoint/error line), but the per-peer status rows carry a
  // WHOLE multi-line block (peerBlockText/peerIceBlockText: 11 / 6 logical
  // lines plus wrapping), which .maxLines(8) truncated mid-block — the tail
  // 最近握手 / 发送（明文）/ 接收（明文） lines never rendered. Block callers
  // raise this (DETAIL_BLOCK_MAX_LINES); the detail page's outer Scroll carries
  // the extra height, so nothing is clipped elsewhere.
  @Prop maxLines: number = 8;
  // 0.0.39 (I4) P1.7: the 关于 card's read-only rows put the VALUE at the row's
  // end (a version number floating at the label column's edge reads as a caption,
  // not as the value of the row). Label left, value right — the settings idiom.
  @Prop valueEnd: boolean = false;
  // 0.0.39 (I4) P1.7: a 64-character public key reads as ONE unit in the mono face
  // (the review's 标识 group); every other row keeps the UI face.
  @Prop mono: boolean = false;
  // 0.0.43 (I8) §3: non-empty ⇒ this row carries the copy icon, ALWAYS visible
  // (the detail pane has no hover rule). The caller decides the string through the
  // pure `peerDetailCopyValue` policy, so the rows that can carry it are exactly the
  // owner's identifier/address list (0.0.44 (I9): 域名, NetBird IP, 对端端点,
  // 中继通道地址, 对端网络, 公钥 — never a state/time/traffic row).
  @Prop copyValue: string = '';
  // 0.0.44 (I9): non-empty ⇒ this row renders the LEADING semantic glyph of that
  // kind (FieldIcon) and takes the 48 vp centred rhythm. A pure function of the
  // row's LABEL (peerDetailIconKind), so it joins no ForEach key of its own: the
  // keys already carry the label.
  @Prop iconKind: string = '';
  onCopy: (value: string) => void = (): void => {
  };

  build() {
    // The outer gap is today's 8 vp; the leading glyph and the label form an inner
    // pair 4 vp apart, because the glyph belongs to the label rather than to the
    // row's columns. `DETAIL_ROW_ICON_SLOT_VP + DETAIL_ROW_ICON_GAP_VP` is exactly
    // what the value column pays for the glyph (see detailRowValueWidthVp): at the
    // narrowest wide tier the value keeps 108 vp, which clears the one-line floor of
    // the IPv4 the pane leads with (105) — the icons can shorten no value into an
    // ellipsis.
    Row({ space: DETAIL_ROW_GAP_VP }) {
      Row({ space: DETAIL_ROW_ICON_GAP_VP }) {
        if (this.iconKind.length > 0) {
          FieldIcon({ kind: this.iconKind })
        }
        Text(this.label)
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontColor($r('app.color.nb_text_muted'))
          .width(DETAIL_ROW_LABEL_WIDTH_VP)
      }
      .alignItems(VerticalAlign.Center)
      // 0.0.45 (I10) — THE HUG. The value keeps its own stretched column (so the rows'
      // values stay one fixed, right-aligned axis whatever they contain) and its copy
      // mark is a child of THAT column's pair, COPY_ICON_GAP_VP from its right edge.
      // An End-aligned value's last glyph sits on that edge, so the mark is 5 vp from
      // the glyphs and every row's mark is on the same x. The column is 2 vp WIDER
      // than I9's (111 vs 108 at the 320 vp pane; the row's own 8 vp label gap is
      // untouched and the mark's gap moved 8 → 5) — see detailRowValueWidthVp.
      Row({ space: COPY_ICON_GAP_VP }) {
        // Truthiness (not .length): a value that slipped through as null or
        // undefined renders '—' instead of throwing inside the render pass.
        Text(this.value ? this.value : '—')
          .fontSize(TYPE_BODY_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontColor($r('app.color.nb_text_primary'))
          .fontFamily(this.mono ? 'Noto Sans Mono' : 'HarmonyOS Sans')
          .textAlign(this.valueEnd ? TextAlign.End : TextAlign.Start)
          .layoutWeight(1)
          .maxLines(this.maxLines)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        if (this.copyValue.length > 0) {
          CopyIconButton({
            value: this.copyValue,
            visible: true,
            onCopy: (value: string): void => {
              this.onCopy(value);
            }
          })
        }
      }
      .layoutWeight(1)
      .alignItems(VerticalAlign.Center)
    }
    .width('100%')
    .alignItems(this.iconKind.length > 0 ? VerticalAlign.Center : VerticalAlign.Top)
    .constraintSize({ minHeight: this.iconKind.length > 0 ? DETAIL_ROW_MIN_HEIGHT_VP : 0 })
    .padding({ top: 6, bottom: 6 })
  }
}

// One collapsible section header. `expanded` and `summary` are @Prop, so the
// arrow and the live summary follow the polled state; tapping calls back into
// the page's own @State toggle.
@Component
struct DetailSectionHeader {
  @Prop title: string = '';
  @Prop summary: string = '';
  @Prop expanded: boolean = false;
  onToggle: () => void = (): void => {
  };

  build() {
    // 0.0.40 (I5) §8 (review §8): the disclosure symbol gets its own fixed 24 vp
    // slot at the row's right edge and a 12 vp gap from the preview text, so the two
    // never read as one run of glyphs ("当前末端符号小，容易与预览标点混读"). The
    // preview text itself is unchanged — the review could not confirm it ends with a
    // stray separator and the shipped strings do not (see run-harmony-layout's §8
    // check, which pins that no summary ends with one) — and the whole row is still
    // the click target.
    Row({ space: SECTION_HEADER_GAP_VP }) {
      Text(this.title ? this.title : '')
        .fontSize(TYPE_SECTION_TITLE_FP)
        .fontWeight(FontWeight.Medium)
        .fontColor($r('app.color.nb_text_secondary'))
      Text(this.summary ? this.summary : '')
        .fontSize(TYPE_CAPTION_FP)
        .fontColor($r('app.color.nb_text_muted'))
        .layoutWeight(1)
        .maxLines(1)
        .textAlign(TextAlign.End)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
      // 0.0.47 (I12) §3 — THE MARK IS A DRAWN CHEVRON, 12 vp OF REAL INK.
      // The I5 slot fixed the ALIGNMENT but kept the Unicode pair ▾/▸ at the caption
      // size, and the re-review read the result as "仍像很小的针点" while explicitly
      // rejecting the shortcut ("不要只把容器或字符字号设大而仍显示微小三角"). The
      // glyph's own ink is a fraction of its em box, so the mark is now a native Path
      // STROKE: a 12 vp box with a 2 vp round-capped stroke, monochrome in the
      // secondary role, in the SAME 24 vp slot with the SAME 12 vp gap to the preview.
      // The expanded/collapsed directions are two command strings in the layout module
      // (SECTION_CHEVRON_PATH_*), so the geometry is pinned host-side.
      Row() {
        Path({
          width: SECTION_CHEVRON_GLYPH_VP,
          height: SECTION_CHEVRON_GLYPH_VP,
          commands: this.expanded ? SECTION_CHEVRON_PATH_EXPANDED
            : SECTION_CHEVRON_PATH_COLLAPSED
        })
          .fill(Color.Transparent)
          .stroke($r('app.color.nb_text_secondary'))
          .strokeWidth(SECTION_CHEVRON_STROKE_VP)
          .strokeLineCap(LineCapStyle.Round)
          .strokeLineJoin(LineJoinStyle.Round)
      }
      .width(SECTION_CHEVRON_SLOT_VP)
      .justifyContent(FlexAlign.Center)
    }
    .width('100%')
    .padding({ top: 12, bottom: 8 })
    .onClick(() => {
      this.onToggle();
    })
  }
}

// 0.0.37 (I2) — THE RAIL'S LABEL/VALUE ROW, STACKED so a value can never be
// broken mid-word. The I1 device screenshot showed the rail's 对端 row rendering
// "0/0 已连接" as "0/0 已连" + "接": the old shape was
// `Row { Text(label).width(96); Text(value).layoutWeight(1) }`, so the fixed
// 96 vp label column was carved out of a 240-ish vp rail and the CJK value broke
// between 已 and 连 (ArkUI's WordBreak.NORMAL breaks CJK between any two glyphs).
// The caption now sits ABOVE the value, so the value owns the row's full width —
// railInfoValueWidthVp() in NetBirdHarmonyLayout is exactly that width, and its
// selfcheck pins the floor at every rail tier. A @Component with @Prop (the
// DetailRow pattern), NOT a @Builder: by-value @Builder arguments freeze at mount
// in ArkUI and the peer count is live state.
@Component
struct RailInfoRow {
  @Prop label: string = '';
  @Prop value: string = '';
  // 0.0.43 (I8) §3: non-empty ⇒ the row's value carries the copy icon, ALWAYS
  // visible (the rail is an identity card, not a hover surface). The rail passes
  // this for its local NetBird IP and its local 域名 and for nothing else; the
  // value column pays for the slot (railInfoValueTextWidthFor).
  @Prop copyValue: string = '';
  // 0.0.45 (I10): the value text's own CAP (vp) — the caller's copy-aware budget
  // (railInfoValueTextWidthFor(this.widthVp)). The value is sized to its CONTENT
  // now (that is what makes the mark hug it), so this cap is the only thing keeping
  // a long 域名 inside the card. It defaults to the rail's own value floor, so a
  // caller that passes nothing still cannot let a value run out of the card.
  @Prop valueMaxWidth: number = RAIL_INFO_MIN_VALUE_VP;
  onCopy: (value: string) => void = (): void => {
  };

  build() {
    Column({ space: 2 }) {
      Text(this.label)
        .fontSize(TYPE_CAPTION_FP)
        .maxFontScale(TYPE_SCALE_MAX_ROW)
        .fontColor($r('app.color.nb_text_muted'))
        .width('100%')
        .maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
      // 0.0.45 (I10) — THE HUG. The value is content-sized (it used to be
      // `.layoutWeight(1)`, which stretched its box to the card's edge and left the
      // mark floating at that edge — the rail's own version of the list's defect)
      // and its mark is COPY_ICON_GAP_VP after the glyphs, on both the PC rail and
      // the narrow branch's home card.
      Row({ space: COPY_ICON_GAP_VP }) {
        Text(this.value ? this.value : '—')
          .fontSize(TYPE_BODY_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontColor($r('app.color.nb_text_primary'))
          .constraintSize({ maxWidth: this.valueMaxWidth })
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        if (this.copyValue.length > 0) {
          CopyIconButton({
            value: this.copyValue,
            visible: true,
            onCopy: (value: string): void => {
              this.onCopy(value);
            }
          })
        }
      }
      .width('100%')
      .alignItems(VerticalAlign.Center)
    }
    .width('100%')
    .alignItems(HorizontalAlign.Start)
    .padding({ top: 6, bottom: 6 })
  }
}

// 0.0.52 — ONE ROW OF A SETTINGS GROUP.
//
// The official settings grammar, which the settings page's old "one 16 vp card per
// item" shape did not read as (nine boxes floating on the page, each item its own
// section): a group TITLE outside the box, then ONE container whose rows are
//   48 vp minimum band  ·  16 vp side padding  ·  1 vp dividers between them,
// the label at the body size 16 fp primary on the left, the value at 14 fp in the
// secondary ink on the right, and '›' at 14 fp on the rows that navigate.
//
// A @Component with @Prop (the DetailRow / DetailSectionHeader pattern), NOT a
// @Builder: a @Builder's by-value expression arguments freeze at mount in ArkUI, and
// this page's rows carry LIVE values (the version, the route summary). The tap
// handler is a member (onTap), exactly like DetailSectionHeader's onToggle.
//
// `tappable` gates the pointer affordances and the click; `chevron` decides the mark.
// They are separate because 注销 is tappable and destructive with NO chevron (it is
// not a place), and 版本 is neither.
@Component
struct SettingsRow {
  @Prop label: string = '';
  @Prop value: string = '';
  @Prop valueLines: number = 1;
  @Prop tappable: boolean = false;
  @Prop chevron: boolean = false;
  @Prop danger: boolean = false;
  // 0.0.53 — KEYBOARD FOCUS IS PAINTED. `focusable` alone made the row reachable but
  // left nothing visible on it (the group card's `.clip(true)` swallows the framework's
  // default box, and the row's own fill is transparent), so a keyboard user tabbing
  // through 设置 had no cursor. @State (not @Prop): focus belongs to this row, nobody
  // else sets it. The ring is a CONSTANT-width border that is transparent until focus,
  // so gaining focus cannot shift the row's text by 2 vp.
  @State focused: boolean = false;
  onTap: () => void = (): void => {
  };

  build() {
    Row({ space: 8 }) {
      Text(this.label)
        .fontSize(TYPE_SECTION_TITLE_FP)
        .maxFontScale(TYPE_SCALE_MAX_ROW)
        .fontColor(this.danger
          ? $r('app.color.nb_status_error') : $r('app.color.nb_text_primary'))
        .layoutWeight(1)
        .maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
      if (this.value.length > 0) {
        Text(this.value)
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontColor($r('app.color.nb_text_muted'))
          .constraintSize({ maxWidth: '60%' })
          .maxLines(this.valueLines)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
          .textAlign(TextAlign.End)
      }
      if (this.chevron) {
        Text('›')
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontColor($r('app.color.nb_text_muted'))
      }
    }
    .width('100%')
    .constraintSize({ minHeight: SETTINGS_ROW_MIN_HEIGHT_VP })
    .padding({
      left: SETTINGS_ROW_PADDING_VP, right: SETTINGS_ROW_PADDING_VP, top: 8, bottom: 8
    })
    .alignItems(VerticalAlign.Center)
    .hoverEffect(this.tappable ? HoverEffect.Highlight : HoverEffect.None)
    .focusable(this.tappable)
    // 0.0.53 — the keyboard's answer to hoverEffect: the same visible state on a row
    // that the TAB key reached. The fill is the selected-row tint (the app's "you are
    // here" surface) and the ring is the primary role at FOCUS_RING_WIDTH_VP; both are
    // painted only while `focused`, so a mouse never sees them and blur restores the
    // row exactly (the border is reserved at all times, width-wise).
    .backgroundColor(this.focused
      ? $r('app.color.nb_row_selected_background') : Color.Transparent)
    .border({
      width: FOCUS_RING_WIDTH_VP,
      color: this.focused ? $r('app.color.nb_primary') : Color.Transparent
    })
    .onFocus((): void => {
      this.focused = true;
    })
    .onBlur((): void => {
      this.focused = false;
    })
    // NOT `.enabled(false)` for a read-only row: the platform's disabled treatment
    // would dim a 关于 row's value, and a read-only row is not a disabled control. The
    // click handler is gated on the same `tappable` flag instead.
    .onClick((): void => {
      if (this.tappable) {
        this.onTap();
      }
    })
  }
}

// 0.0.37 (I2) — THE PANE'S EMPTY / ERROR STATE, as real content.
// Before this, a pane with nothing to show rendered ONE bare centred muted line
// ("VPN 未连接，对端信息在连接后可用" / "暂无对端"), which reads as a missing list
// rather than as a state. This block is a card carrying the same verdict dot the
// status card uses, a title, an honest one-sentence body and — when there is
// something the user can do about it — exactly ONE action (去连接 / 清除搜索).
// @Prop strings + the callback member (the DetailSectionHeader pattern) keep it
// live: the page re-renders it from observed state on every publish tick.
@Component
struct PaneEmptyState {
  @Prop title: string = '';
  @Prop message: string = '';
  // The verdict role: 'muted' (nothing wrong), 'warning' (needs the user),
  // 'error' (a failure was recorded), 'success' (a healthy but empty result).
  @Prop tone: string = 'muted';
  @Prop actionLabel: string = '';
  onAction: () => void = (): void => {
  };

  private toneColor(): ResourceColor {
    if (this.tone === 'error') {
      return $r('app.color.nb_status_error');
    }
    if (this.tone === 'warning') {
      return $r('app.color.nb_status_warning');
    }
    if (this.tone === 'success') {
      return $r('app.color.nb_status_success');
    }
    return $r('app.color.nb_text_secondary');
  }

  build() {
    // 0.0.53 — THE P0 SCALE, applied to the empty/error block itself: 20 fp title
    // (TYPE_PAGE_TITLE_FP), the one-sentence body line at 16 fp (TYPE_BODY_FP — it is
    // the block's 正文, not a caption), the single action's label at 14 fp
    // (TYPE_CAPTION_FP), 24 vp of padding and one 8-multiple gap (16). Before this the
    // body was a 14 fp caption (a third size in a three-line block, so the sentence read
    // as a footnote to the title) and the action was the 16 fp section size.
    Column({ space: 16 }) {
      // The verdict dot at empty-state scale: a 48 vp disc holding the same 12 vp
      // dot the status cards use, so the block reads as STATE, not as an error.
      Row() {
        Circle({ width: 12, height: 12 })
          .fill(this.toneColor())
      }
      .width(48)
      .height(48)
      .justifyContent(FlexAlign.Center)
      .borderRadius(24)
      .backgroundColor($r('app.color.nb_page_background'))
      Text(this.title)
        .fontSize(TYPE_PAGE_TITLE_FP)
        .fontWeight(FontWeight.Medium)
        .fontColor(this.toneColor())
        .width('100%')
        .maxLines(2)
        .textAlign(TextAlign.Center)
      Text(this.message)
        .fontSize(TYPE_BODY_FP)
        .fontColor($r('app.color.nb_text_muted'))
        .width('100%')
        .maxLines(4)
        .textAlign(TextAlign.Center)
      if (this.actionLabel.length > 0) {
        Button(this.actionLabel)
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .height(40)
          .width('100%')
          .backgroundColor($r('app.color.nb_primary'))
          .fontColor($r('app.color.nb_on_primary'))
          .hoverEffect(HoverEffect.Highlight)
          .focusable(true)
          .onClick((): void => {
            this.onAction();
          })
      }
    }
    .width('100%')
    .constraintSize({ maxWidth: 400 })
    .padding(24)
    .borderRadius(16)
    .border({ width: 1, color: $r('app.color.nb_card_border') })
    .backgroundColor($r('app.color.nb_card_background'))
    .alignItems(HorizontalAlign.Center)
  }
}

// One in-flight start and stop request at a time; rejected requests and
// successful stops release the latch for an explicit user retry.
// Status: the platform DOES run the VpnExtensionAbility in a separate process,
// so this page reads the live document the extension publishes into the shared
// filesDir (device-verified 2026-09-14 — direct NAPI polling here rendered a
// dead "disconnected / wg sessions: 0" while the tunnel was up).
// UI scope (phase 1: 主页/对端/设置): the ONLY credential writes stay in the
// setup card (settings tab) — the SAME filesDir files as the development-only
// --ps channel, so the extension's reader is unchanged.
@Entry
@Component
struct Index {
  // ---- live status (published document, fresh within 25 s) ----
  @State published: PublishedStatus | null = null;
  // 0.0.34 peer-status lag fix (§5 F3): the identity
  // (NetBirdStatusPolicy.statusDocumentStamp) of the document `published` was
  // last derived from. The 1 s tick compares it before doing ANY re-derivation
  // or re-assignment, so a tick that finds the same document (the common case:
  // the extension publishes on edges + an 18 s heartbeat) costs one file read and
  // nothing else.
  private appliedStatusStamp: string = '';
  // 0.0.34 peer-status lag fix (REPORT §3.5, read-side埋点): the last document
  // this page really APPLIED (its write stamp and the core's edge revision) and
  // the latch that keeps the "no live document" read from logging once per 1 s
  // tick. Both feed the single `ui_status_read` record below.
  private lastAppliedUpdatedAtMs: number = -1;
  private lastAppliedStatusRevision: number = -1;
  private statusReadStaleLogged: boolean = false;
  // 0.0.67 log volume (LOG-VOLUME.md §5): ui_status_read is emitted only when
  // a key content field moves or once per 30 s summary window; the heartbeat
  // that merely restamps the same document writes no record.
  private statusReadLog: QuietLogState = quietLogInitialState();
  @State requestSent: boolean = false;
  @State stopSent: boolean = false;
  // 2026-10-13 PC 托盘（0.0.29）: one explicit quit at a time. Not @State — it
  // paints nothing; it only keeps a repeated 退出点击 from issuing a second
  // disconnect while the first quit flow is running.
  private quitInFlight: boolean = false;
  @State actionError: string = '';
  // roam-1005-0014 A.3: shown when the status document VANISHES while the
  // last live snapshot was in an active state and no user stop is in flight
  // — the extension fail-closed (interface lost) or died; either way the
  // tunnel is down and the user must reconnect explicitly. Cleared by a new
  // start request.
  @State disconnectNotice: string = '';
  // 2026-10-06 登录失败可见性: the error class of the persistent
  // connect-failure notice (extension aborted before the VPN existed /
  // connector ended terminally — e.g. login fatal auth, retry budget
  // exhausted). It is the engine's MESSAGE, not a state: the card keeps the
  // official label (未连接, or 需要登录 for the login class) and the reason rides
  // the error line + the one Toast; cleared by a fresh start.
  @State connectFailureClass: string = '';
  // ---- navigation ----
  @State activeTab: number = 0;
  @State detailStatusOriginTab: number = 2;
  @State selectedPeer: UiPeerEntry | null = null;
  @State peerQuery: string = '';
  @State showDiagnostics: boolean = false;
  // 0.0.36 响应式外壳: the window's width in vp is the ONLY input of the layout
  // decision (paneLayoutOf). Seeded from the main window in aboutToAppear so the
  // first frame is already classified, then kept current by the root container's
  // onAreaChange — a 2in1 freeform drag is one of the four documented breakpoint
  // triggers, so it needs no separate code path. The DEVICE type is never consulted
  // for layout (see NetBirdHarmonyLayout's header): a resized desktop window walks
  // through every tier.
  @State widthVp: number = 0;
  // 0.0.40 (I5) §2: the same observer's HEIGHT in vp. The rail's connection region
  // is capped against the rail's own height (railConnectionMaxHeightVp) instead of
  // a percentage of it, and the root container's Area is already in vp — so this is
  // the number the ceiling is measured against, and it is observed rather than
  // assumed exactly like the width.
  @State heightVp: number = 0;
  // 0.0.37 (I2) pointer affordance: which rail navigation row the pointer is over
  // (0 = none — the same value PANE_DEST_GUIDE carries, since the guide is what
  // "no destination" means). @State because it paints: hoverEffect gives the
  // framework's own highlight, and this drives the row's surface tint as well.
  @State hoveredDestination: number = 0;
  // 0.0.41 (I6) §2 — the HOVERED peer row, by public key ('' = none). The owner's
  // 0.0.40 frame showed a list row that "looked selected" while the pane said 连接
  // 概览, i.e. with NO peer selected; the finding behind it is that hover had no
  // treatment of its own — the row carried only the framework's generic
  // hoverEffect tint, which is not distinguishable in intent from a selection.
  // Hover gets its own, deliberately lighter role tint now (nb_row_hover_background)
  // and this @State is what paints it; the SELECTION's 3 vp marker and
  // nb_row_selected_background stay bound to peerRowSelected() alone.
  //
  // The key, not the object: the 1 s reader replaces peers[] wholesale, so a stored
  // UiPeerEntry would point at the previous document. This state is NOT part of
  // peerRowKey (a hover is not a rendered FIELD of the row — the background is an
  // attribute expression that reads this @State directly, exactly like the status
  // dots that read stateColor()).
  @State hoveredPeerKey: string = '';
  // 0.0.53 — THE KEYBOARD'S COUNTERPART to the two hover states above, and one state
  // per surface: the rail row the TAB key is on (-1 = none) and the peer row it is on
  // ('' = none, keyed by public key for the same reason hover is). @State because they
  // paint; neither joins peerRowKey (a focus is not a rendered FIELD of the row,
  // exactly like the hover state).
  @State focusedDestination: number = -1;
  @State focusedPeerKey: string = '';
  // The wide pane's route stacks: ONE per destination (k3 correction 4 / §E R6),
  // so the mode/hideNavBar of a live Navigation is never flipped and the back
  // authority can consult only the VISIBLE destination's stack. 设置 is empty in
  // this increment; its stack exists so I3 pushes the sub-views (详细状态 /
  // 路由选择) onto it instead of flipping page-level flags.
  private peersNavStack: NavPathStack = new NavPathStack();
  private settingsNavStack: NavPathStack = new NavPathStack();
  @State versionName: string = '';
  @State versionCode: number = -1;
  // 详细状态页 section toggles (all open by default: the detailed screen is
  // the place where status must NOT be hidden; collapsing is the user's
  // choice, and every header keeps carrying a live summary).
  @State detailOverviewOpen: boolean = true;
  @State detailNetworkOpen: boolean = true;
  @State detailTrafficOpen: boolean = true;
  @State detailRelayOpen: boolean = true;
  @State detailPeersOpen: boolean = true;
  // 0.0.39 (I4) P1.7: the peer detail's FOUR sections, one toggle each. The
  // 连接 section is OPEN (it is the session the user came for, and I3's B rule —
  // the user-facing rows are on screen unasked — survives); 路径 / ICE / 标识 are
  // collapsed, which is the layering, now with a named header per group instead of
  // one 高级信息 block. Per-page state that a row tap does NOT reset, so the
  // user's choice survives a walk down the list.
  @State peerConnectionOpen: boolean = true;
  @State peerPathOpen: boolean = false;
  @State peerIceOpen: boolean = false;
  @State peerIdentityOpen: boolean = false;
  // 0.0.38 (I3) D: the 诊断日志 card's explanation, behind an expandable 说明.
  @State diagnosticsNoteOpen: boolean = false;
  // ---- first-run setup / login card (settings tab). `configured` mirrors
  // persisted credentials; opening the editor never changes that fact.
  @State configured: boolean = false;
  @State configuredUrl: string = '';
  @State keyStored: boolean = false;
  @State showSetupForm: boolean = false;
  @State urlInput: string = DEFAULT_MANAGEMENT_URL;
  @State keyInput: string = '';
  @State formError: string = '';
  @State formHint: string = '';
  @State authMode: string = ACCOUNT_MODE_SETUP_KEY;
  @State accountLoginOpen: boolean = false;
  @State accountLoginBusy: boolean = false;
  @State accountLoginCommitting: boolean = false;
  @State accountLoginError: string = '';
  @State accountAuthorizeUrl: string = '';
  @State accountExpectedState: string = '';
  @State accountRedirectUri: string = '';
  // 2026-10-13 会话延长: the home session row's own facts. `sessionExtendAtS` is
  // the server's answer to the LAST successful extend in this page (0 = none);
  // `sessionExtendBusy` latches the row against a second tap while the SSO
  // surface is coming up. Both are @State: the row's visibility and label are
  // re-rendered from them.
  @State sessionExtendAtS: number = 0;
  @State sessionExtendBusy: boolean = false;
  private accountLoginController: AccountLoginController = new AccountLoginController();
  private accountLoginGeneration: number = 0;
  // WHAT the open SSO surface is for, and the management URL it was opened
  // against (captured at `begin` time: the form behind the webview must not be
  // able to move the target of an in-flight flow).
  private accountLoginIntent: string = ACCOUNT_INTENT_SETUP;
  private accountLoginTargetUrl: string = '';
  private requestId: string = `ui-${Date.now()}`;
  private observedPublishedStatus: boolean = false;
  // The state of the last LIVE document (drives the disappearance notice:
  // active → null without a user stop = the extension fail-closed / died).
  private lastLiveState: string = '';
  private lastUserStopAtMs: number = 0;
  // 0.0.28: the page's OWN stop-then-start re-entry leg
  // (stopVpnExtensionThenStart) arms THIS latch — never the user-stop one above.
  // Until 0.0.28 that leg wrote `lastUserStopAtMs`, and the keep-alive policy
  // reads that as "the user just asked for a disconnect": the tick 1-3 s after
  // every automatic reconnect withdrew the borrowed task as
  // `ui_bg_task stage=stop reason=user-stop`, so the NEXT extension kill had
  // nothing to recover it until the app came back to the foreground (v027b
  // device log: 90.5 min and 28.0 min with no tunnel). One use only: suppressing
  // the false "VPN 已断开" notice when the document that disappears is our own
  // stop, exactly what the old line was for.
  private lastRestartLegAtMs: number = 0;
  // When the current/last start request was sent — gates the persistent
  // failure notice to THIS attempt (a leftover from an earlier attempt is
  // never shown as the live verdict).
  private lastStartAtMs: number = 0;
  // 2026-10-12 upstream tap handling (ALIGNMENT-AUDIT §1.3 R5): upstream bounds
  // the TAP, not the attempt. `pendingActionTarget` is the requested engine state
  // of the last tap (upstream's pendingTarget: HomeFragment.java:198-200, :623-630) and the
  // card says 连接中…/正在断开… from it until the engine reports (or 7 s pass).
  // @State because it is what re-paints the toggle when the 7 s window closes.
  @State pendingActionTarget: string = PENDING_TARGET_NONE;
  // 0 = not armed. Armed at the tap with PENDING_ACTION_TIMEOUT_MS; never
  // extended (upstream posts one Runnable at beginPendingAction).
  private pendingActionDeadlineMs: number = 0;
  // The force-cancel window (upstream armForceCancel/openForceCancelWindow):
  // while a transition is painted the toggle is disabled, and 2 s into it the
  // toggle re-enables so a tap force-cancels (stop) the stuck transition.
  // @State: opening the window must repaint the toggle WITHOUT any other state
  // changing (a start with no report changes nothing else for seconds).
  @State forceCancelOpen: boolean = false;
  private forceCancelArmedAtMs: number = 0;
  // upstream isTransitioning(): a transition is being painted, so the toggle is
  // disabled until the force-cancel window opens. Written by the tick's pure
  // decideTransition() — the tap handler reads it, so the rule lives in ONE place.
  private transitionPainted: boolean = false;
  // The connect-failure notice already superseded by THIS attempt's own engine
  // report (the start evidence that replaced the deleted ack document). One read
  // per request, never one per tick.
  private noticeSuperseded: boolean = false;
  // at_ms of the recorded verdict already shown as a Toast (0 = none) — ONE toast
  // per verdict, never one per 2 s tick.
  private failureToastedAtMs: number = 0;
  // Explicit logout in flight (ticket written): masks the extension's
  // teardown-driven status-document disappearance so the logout the user
  // just asked for is not reported as an unexpected "VPN 已断开".
  private lastLogoutAtMs: number = 0;
  private logoutTicketMs: number = 0;
  private pollTimer: number = -1;
  // 2026-10-08 扩展被系统回收后的自动重连: the anti-loop state of the pure
  // NetBirdReconnectPolicy (attempts / last attempt / verification window), ONE
  // per UI process, disarmed again by an ACTIVE status document.
  private reconnectState: ReconnectPolicyState = reconnectInitialState();
  // Foreground latch for the SAME feature: the poll is a page timer, so it does
  // not run while the page is hidden — 0.0.20: unless the borrowed keep-alive task
  // keeps the whole app running, which the pure policy receives as
  // `keepAliveActive`. 0.0.64: a held task can be SUSPENDED by the platform (the
  // task exists but the app is frozen in the background), so the page now hands
  // over the EFFECTIVE fact (task present AND not suspended); a background tick
  // without an effective task is still decided by the death evidence and the
  // other gates, not refused up front.
  private pageVisible: boolean = false;
  // 0.0.20: the tunnel was seen ACTIVE at least once in this process, and the
  // moment it was last seen leaving the active states (0 = never). The keep-alive
  // grace is measured from that moment, so this page is the only clock it needs.
  private vpnActiveSeen: boolean = false;
  private vpnInactiveSinceMs: number = 0;
  // 0.0.28（保活跟随用户意图，而不是连接器的瞬时状态）：用户「VPN 开着」的意图锁存器。
  // 一旦本进程真的见过一次在跑的隧道就是 true，直到有事实结束这个意图才回落：真正的用户
  // 断开（requestStop）、登出（performLogout）、后台保活开关被关掉（onKeepAliveToggle）、
  // 引擎自己报出的死亡状态（failed/disconnected/closed/stopped 的活文档），或一条「这次
  // 连接根本没起来」的失败裁决（connect-failure 通知，needs-login 属于其中）。
  // 它故意跨过一切 TRANSIENT 状态：connecting / reconnecting / netLost / 扩展被挂起或被杀
  // ——那正是借来的长时任务必须活下来的窗口（见 0.0.28 真机数据：PC 在 11:32:08 进入
  // reconnecting，随后机器睡去、扩展不再发布文档，第一个越过 2 min 宽限的节拍就在 11:48:34
  // 把任务撤销成 vpn-inactive，而网络要到 8 h 10 m 后才回来）。上游 Android 的前台服务就是
  // 按这个界活的：只要引擎还在跑，服务就一直在前台（android-client@147bb4f VPNService）。
  // vpnActiveSeen 不能当这个事实用：它见过就永不回落，用户断开后也还是 true。
  private vpnIntentOn: boolean = false;
  // 0.0.21（挂起长窗口后的恢复复查）：上一拍的时刻（0 = 本进程还没拍过）。平台可以把整个
  // UI 进程挂起很久（0.0.20 真机上这次是 7362 s：2 s 轮询与 30 s 实况窗整段停摆，VPN 被
  // 相机清理后 1 h16 m 无人重连），因此"两拍相隔异常远"本身就是"进程刚回来"的证据。
  private lastPollAtMs: number = 0;
  // 单飞：同一时刻只允许一次轮询/复查在跑（0.0.21 起复查可以从平台回调里插进来）。已经在
  // 跑的那一拍本身就是它要的复查，直接跳过，绝不叠加第二次读。
  private pollRunning: boolean = false;
  // 平台回调 / onForeground 送来的恢复信号先落在这里，由紧接着的那一刻的那一拍记录成
  // `ui_resume_check`（空串 = 这一拍不是被恢复信号叫醒的）。
  private pendingResumeReason: string = '';
  // ONE `ui_auto_reconnect` record per REASON per AUTO_RECONNECT_REPORT_INTERVAL_MS:
  // the 2 s tick would otherwise repeat the same standing condition forever, while
  // a plain "once per process" latch (0.0.15-0.0.58) silently swallowed every
  // later episode of the SAME reason — exactly the 0.0.58 device report's shape.
  private reconnectReportedAt: Map<string, number> = new Map<string, number>();
  // 0.0.59（B1）: 最近一次看到活状态文档的时刻（0 = 本进程还没见过）。文档消失之后，
  // 它是 B1「到底多久没有活文档了」唯一还能用的时钟；每见到一份活文档就刷新成这一拍的
  // nowMs（同一份文档的重复拍也算：活文档就是活文档）。
  private lastLiveDocAtMs: number = 0;
  // 0.0.65: 本进程第一次观察到「marker 为 open 且没有活状态文档」的时刻（0 = 尚未观察到）。
  // 没有活文档且 marker 自身也读不出时间时，它是沉默时长的最后参考点。
  private firstSeenOpenWithoutDocAtMs: number = 0;
  // 0.0.59（A2）: 本次「状态文档丢失」episode 是否已经记过一条 ui_status_lost。
  // 活文档回来即复位，所以同一个 episode 只留一条记录，跨 episode 不会互相吞。
  private statusLostReported: boolean = false;
  // at_ms of the connect-failure notice that matches the current attempt (read
  // together with the rendered class in refreshConnectFailure). 0 = none. The
  // auto-reconnect never starts over a verdict NEWER than the extension marker.
  private connectFailureAtMs: number = 0;
  // 2026-10-10 后台保活（实验，方案 A）：ONE policy state per UI process, plus the
  // switch value the page renders. The state machine itself is the pure
  // NetBirdKeepAlivePolicy; the platform adapter owns "a task exists right now"
  // and this page mirrors that fact into the state before every decision.
  @State bgKeepAliveEnabled: boolean = KEEP_ALIVE_DEFAULT_ENABLED;
  private bgKeepAliveState: KeepAlivePolicyState = keepAliveInitialState();
  // ---- S4（IPv6 overlay，实验性，D2 默认关）----------------------------------
  // 开关值 = 持久化文件里的那一个布尔（两个进程共享 filesDir）；页面上任何时刻
  // 只渲染这个值，连接中的运行时更改通过 VPE 的请求文档生效（VPE 是唯一持有
  // connector 的进程）。状态文字来自发布文档的 v6 段，不在这里自行推断。
  @State ipv6OverlayEnabled: boolean = false;
  private ipv6RequestSeq: number = 0;
  // ---- 诊断日志导出（设置 → 诊断日志）--------------------------------------
  // ONE user action at a time: the busy latch disables the button AND is
  // re-checked at the handler, so a double tap cannot start two exports.
  // tone/headline/body are the honest result text — a cap cut, a skipped file
  // or a source read error renders 部分导出, never 导出成功. The picked URI is
  // shown to the user only: it is NEVER hilog-ed (user data).
  @State logExportBusy: boolean = false;
  @State logExportTone: string = '';
  @State logExportHeadline: string = '';
  @State logExportBody: string = '';
  @State logExportUri: string = '';
  // Accepted (not latch-rejected) user connect/retry/disconnect actions of THIS
  // session: the only number the page ever puts into a diagnostic record.
  private diagActionCount: number = 0;
  // ---- 路由选择（设置 → 路由选择）---------------------------------------------
  // 2026-10-07 即时生效增量: there is no draft and no 保存/放弃 button any more.
  // Every switch action writes the scoped preference ATOMICALLY and then rings
  // the VPE's doorbell (an atomic request document), online and offline alike;
  // the live VPE loads the CURRENT preference itself and applies it in place.
  // The page never stops/starts/re-logs-in a connection for a route change.
  @State routeSelectionOpen: boolean = false;
  @State routeDraft: RouteSelection = routeSelectionDefault();
  @State routeLoadError: boolean = false;
  @State routeLoadErrorText: string = '';
  @State routeCatalog: RouteCatalog | null = null;
  @State routeCatalogStatus: string = '';
  @State routeCatalogUrl: string = '';
  @State routeCatalogUpdatedAtMs: number = 0;
  // 最近一次请求的 id：只有结果文档里的 id 与它相同，页面才把那份答案当作「自己
  // 这次请求」的状态；上一代请求的答案一律忽略，目录里的 enabled 更不能冒充
  // 「已生效」。
  @State routeRequestId: string = '';
  @State routeResultId: string = '';
  @State routeResultState: string = '';
  @State routeResultApplied: boolean = false;
  @State routeResultError: string = '';
  @State routeSaving: boolean = false;
  @State routeSaveFailed: boolean = false;
  @State routeNotifyFailed: boolean = false;
  @State routeActionError: string = '';
  // 用户是否已经动过开关：任何更早发出的读取答案（含上一次进入时发出、这次才落地的
  // 读取）都不得覆盖他的期望。重新进入时只有在没有在途写入、也没有在途读取——磁盘
  // 一定不旧——才会把它归零。
  private routeUserEdited: boolean = false;
  private routeCatalogReading: boolean = false;
  private routeResultReading: boolean = false;
  private routeSelectionLoading: boolean = false;
  // 串行写入（latest-wins）：同一时刻只有一次在途写入 + 一个「最新期望」槽位。
  // 快速连点只会替换槽位，绝不会让两次写入同时用同一个 .tmp，也不会让旧写入
  // 覆盖当前意图。
  private routeWriteBusy: boolean = false;
  private routeWritePending: RouteSelection | null = null;
  private routeRequestSeq: number = 0;

  aboutToAppear(): void {
    this.refreshSetupState();
    // 0.0.36: seed the layout's only input before the first frame (fail-soft: the
    // first onAreaChange corrects a failed seed one frame later).
    this.seedWidthVp();
    // First open without credentials: guide straight to configuration
    // (设置 tab owns the first-run form since phase 1).
    if (!this.configured) {
      this.activeTab = 2;
    }
    this.readVersionInfo();
    this.loadKeepAliveSwitch();
    this.loadIpv6OverlaySwitch();
    // 0.0.21（挂起长窗口后的恢复复查）：本页是唯一读状态文档的人，所以"进程又跑起来了"
    // 的信号只有一个落点——这里。两条来源（平台说长时任务重新活跃 / UIAbility
    // onForeground）都经适配层转发过来；注册在第一次轮询之前，免得冷启动时漏掉一次。
    setKeepAliveResumeListener((reason: string): void => {
      this.onResumeSignal(reason);
    });
    // 2026-10-13 PC 托盘（0.0.29）: the tray menu's action rows land HERE, and only
    // here — the page owns the connect/stop path, so the tray's 连接/断开/退出
    // 并断开 become exactly the calls the page's own controls make. Registered
    // before the first poll; on a phone the registration is a harmless no-op
    // (there is no tray to deliver anything).
    setTrayActionListener((menuCode: string): void => {
      this.onTrayAction(menuCode);
    });
    // 2026-10-13 统一退出（0.0.31）: the quit flow's disconnect step IS this page's
    // requestStop() — the ONE vpnExtension-stop call site stays here, and the flow
    // never talks to the extension itself. Registered next to the tray listener
    // (same lifetime discipline), so the system-generated tray 退出, the tray menu
    // and 设置 → 退出应用 all end the VPN the same way.
    setQuitDisconnect((): void => {
      this.requestStop();
    });
    this.pollConnectorStatus();
    this.pollTimer = setInterval((): void => {
      this.pollConnectorStatus();
    }, STATUS_POLL_MS);
  }

  aboutToDisappear(): void {
    if (this.pollTimer >= 0) {
      clearInterval(this.pollTimer);
      this.pollTimer = -1;
    }
    // 本页没了，恢复信号就没有落点：摘掉监听者（适配层从此不再持有本页）。
    setKeepAliveResumeListener(undefined);
    // 2026-10-13 PC 托盘（0.0.29）: same rule for the tray's action listener — the
    // icon may outlive this page (it belongs to the process), but the
    // connect/stop/quit actions must not point at a page that is gone.
    setTrayActionListener(undefined);
    // 2026-10-13 统一退出（0.0.31）: and the same for the quit flow's disconnect
    // step (the flow reports a missing one honestly instead of inventing a second
    // extension-stop call site).
    setQuitDisconnect(undefined);
    if (!this.accountLoginCommitting) {
      this.cancelAccountLogin(false);
    }
  }

  // 2026-10-08 扩展被系统回收后的自动重连: the page IS the foreground signal —
  // onPageShow fires when the page becomes visible again (including the return
  // from the background) and onPageHide when it stops being visible, so the
  // auto-reconnect can never be fired by a tick that ran in the background.
  // Nothing else is triggered here: the 2 s poll below keeps doing its work.
  onPageShow(): void {
    this.pageVisible = true;
  }

  onPageHide(): void {
    this.pageVisible = false;
  }

  private readVersionInfo(): void {
    try {
      const info: bundleManager.BundleInfo = bundleManager.getBundleInfoForSelfSync(
        bundleManager.BundleFlag.GET_BUNDLE_INFO_DEFAULT);
      this.versionName = info.versionName !== undefined && info.versionName !== null
        ? info.versionName : '';
      this.versionCode = info.versionCode;
    } catch (error) {
      this.versionName = '';
      this.versionCode = -1;
    }
  }

  // Peer meta identity (2026-10-17 console version/OS fix): the REAL app
  // version and OS release the connector config carries — never a placeholder.
  // Fail-soft: an unavailable platform answer is the literal 'unknown' and must
  // never block the login/start path.
  private peerVersionName(): string {
    try {
      const info: bundleManager.BundleInfo = bundleManager.getBundleInfoForSelfSync(
        bundleManager.BundleFlag.GET_BUNDLE_INFO_DEFAULT);
      return info.versionName !== undefined && info.versionName !== null &&
        info.versionName.length > 0 ? info.versionName : 'unknown';
    } catch (error) {
      return 'unknown';
    }
  }

  private peerOsVersion(): string {
    try {
      // Numeric system release FIRST: major.senior.feature.build (e.g.
      // "7.0.0.107"). osFullName carries the SAME numbers behind the vendor
      // prefix ("OpenHarmony-7.0.0.107"), so the console's OS name + OS
      // version pair would repeat the release twice. Any missing or
      // non-numeric part skips this whole form and the readable fallbacks
      // below decide.
      const major: string = this.peerOsNumericPart(deviceInfo.majorVersion);
      const senior: string = this.peerOsNumericPart(deviceInfo.seniorVersion);
      const feature: string = this.peerOsNumericPart(deviceInfo.featureVersion);
      const build: string = this.peerOsNumericPart(deviceInfo.buildVersion);
      if (major.length > 0 && senior.length > 0 && feature.length > 0 && build.length > 0) {
        return `${major}.${senior}.${feature}.${build}`;
      }
      const display: string = deviceInfo.displayVersion;
      if (display !== undefined && display !== null && display.length > 0) {
        return display;
      }
      const full: string = deviceInfo.osFullName;
      if (full !== undefined && full !== null && full.length > 0) {
        return full;
      }
      const sdk: number = deviceInfo.sdkApiVersion;
      return sdk !== undefined && sdk !== null ? String(sdk) : 'unknown';
    } catch (error) {
      return 'unknown';
    }
  }

  // '' for a missing / non-numeric release component; otherwise its exact text.
  private peerOsNumericPart(value: number | string): string {
    if (value === undefined || value === null) {
      return '';
    }
    const text: string = String(value).trim();
    if (text.length === 0 || !Number.isFinite(Number(text))) {
      return '';
    }
    return text;
  }

  // 0.0.21（挂起长窗口后的恢复复查）：这是唯一入口，恢复信号和 2 s 定时器都走它。单飞保护：
  // 一次只允许一拍照常跑——正在跑的那一拍就是恢复信号要的那次复查，所以直接跳过，不排队、
  // 不叠加、不新增定时器。
  private pollConnectorStatus(): void {
    if (this.pollRunning) {
      return;
    }
    this.pollRunning = true;
    try {
      this.pollConnectorStatusPass();
      // 2026-10-13 PC 托盘（0.0.29）: the SAME tick pushes the home card's official
      // state label (stateText()) to the status-bar icon. No second timer, no
      // second status read: the adapter dedupes by surface and coalesces to one
      // 500 ms window, and on a phone it returns immediately.
      updateTrayState(this.stateText());
    } finally {
      // finally: 一拍里任何一处抛错都不能把单飞锁留在 true 上（那会让页面从此不再轮询）。
      this.pollRunning = false;
    }
  }

  // 0.0.21：恢复信号（平台说长时任务重新活跃 / UIAbility onForeground）只有一个作用——
  // 立刻把状态文档重读一次，而不是等下一拍（真机上被挂起的那一段可以长达 7362 s）。
  // 冷启动第一拍之前不处理：那时还没有"上一拍"可言，紧接着的首次轮询本身就是最新读数。
  private onResumeSignal(reason: string): void {
    if (this.pollRunning) {
      return;
    }
    if (this.lastPollAtMs <= 0) {
      return;
    }
    if (this.pendingResumeReason.length === 0) {
      this.pendingResumeReason = reason;
    }
    this.pollConnectorStatus();
  }

  // 0.0.21：一条 `ui_resume_check`——`reason` 是发现这次恢复的信号（闭集：active / gap /
  // foreground），`count` 是两次轮询之间的秒数。两个键都在既有公开键集内，事件名是小写
  // token（不是内部事件名），没有路径、没有文档内容、没有自由文本。
  private diagResumeCheck(reason: string, gapMs: number): void {
    const fields: DiagFields = {};
    fields['reason'] = reason;
    fields['count'] = Math.round(gapMs / 1000);
    event('ui_resume_check', fields);
  }

  // 0.0.34 peer-status lag fix (device report `peer-status-lag/REPORT.md` §3.5,
  // the READ side of the two埋点): the page is the only reader of the status
  // document, so the record is emitted from the read itself. It is deliberately
  // NOT one line per 1 s tick (that would be ~3600 records/hour of "nothing
  // changed" and would drown the log's bounded budget): a record goes out
  //   (a) whenever a tick really RE-DERIVES the page (`derived=true`, carrying
  //       the document's write stamp, the core's edge revision and the age the
  //       document already had at that instant) — this rate is the writer's own
  //       (core edges + the 18 s heartbeat), because an unchanged document is
  //       skipped above; and
  //   (b) once per episode in which the read yields NO live document
  //       (`derived=false`; the stamp/age then describe the last document the
  //       page did apply, −1 when there was none) — latched, so a multi-second
  //       stall or a suspended extension costs exactly one record.
  // Together with `vpn_status_publish` this answers "core edge → first
  // ui_status_read < 2 s" from the log instead of from two fixed timers.
  private diagStatusReadApplied(live: PublishedStatus, nowMs: number): void {
    this.statusReadStaleLogged = false;
    const updatedAtMs: number = live.updated_at_ms;
    const revision: number = typeof live.status_revision === 'number' &&
      Number.isFinite(live.status_revision) ? live.status_revision : -1;
    this.lastAppliedUpdatedAtMs = updatedAtMs;
    this.lastAppliedStatusRevision = revision;
    const decision: QuietLogDecision = decideQuietLog(this.statusReadLog,
      statusReadContentKey(live), nowMs, STATUS_READ_SUMMARY_MS);
    this.statusReadLog = decision.state;
    if (!decision.emit) {
      return;
    }
    this.diagStatusRead(updatedAtMs, revision,
      nowMs - updatedAtMs >= 0 ? nowMs - updatedAtMs : -1, true,
      decision.summary ? decision.unchanged : -1,
      decision.summary ? decision.windowS : 0);
  }

  private diagStatusReadNoDocument(nowMs: number): void {
    if (this.statusReadStaleLogged) {
      return;
    }
    this.statusReadStaleLogged = true;
    this.diagStatusRead(this.lastAppliedUpdatedAtMs, this.lastAppliedStatusRevision,
      this.lastAppliedUpdatedAtMs >= 0 && nowMs - this.lastAppliedUpdatedAtMs >= 0
        ? nowMs - this.lastAppliedUpdatedAtMs : -1, false);
  }

  // One reader record. `age_ms` is the document's age at the read instant
  // (−1 = unknown: no live document was ever applied); every value is a bounded
  // scalar from this page's own bookkeeping, never a document body.
  private diagStatusRead(updatedAtMs: number, revision: number, ageMs: number,
    derived: boolean, unchanged: number = -1, windowS: number = 0): void {
    const readFields: DiagFields = {
      'updated_at_ms': updatedAtMs,
      'status_revision': revision,
      'age_ms': ageMs,
      'derived': derived
    };
    if (unchanged >= 0) {
      readFields['unchanged'] = unchanged;
      readFields['window_s'] = windowS;
    }
    event('ui_status_read', readFields);
  }

  private pollConnectorStatusPass(): void {
    // 0.0.21（挂起长窗口后的恢复复查）：这一拍距上一拍多久？间隔异常大 = 这个进程有一段时间
    // 根本没在跑（平台挂起了整个 UI 进程），于是这一拍就是"恢复后的第一次复查"。记录一条
    // `ui_resume_check`（`reason` 是发现它的信号，`count` 是间隔秒数），随后照常走完这一拍
    // ——状态文档会在这同一拍里被重读，重连分支也随之重新判定。一次恢复只记一条：读完即把
    // 本拍时刻写回，下一拍（2 s 后）的间隔就恢复正常，不会重复触发。
    //
    // 恢复后的 10 s 内本来就要多复查几次（APP_KILLED 可能在恢复瞬间才投递，第一次复查时文档
    // 已过期却还没有终止事件，按既有策略会 skip 成 kill-record-absent——这是安全行为）。
    // 这里不为它新增定时器：页面自己的 2 s 轮询在 10 s 内就是 5 拍，每拍都重读文档、每拍都会
    // 重新判一次重连（节流与上限仍在纯策略里），所以"多做几次复查"就是既有节拍本身。
    const nowMs: number = Date.now();
    const gapMs: number = keepAlivePollGapMs(this.lastPollAtMs, nowMs);
    this.lastPollAtMs = nowMs;
    const resumeReason: string = this.pendingResumeReason;
    this.pendingResumeReason = '';
    if (keepAliveResumedAfterGap(gapMs)) {
      this.diagResumeCheck(resumeReason.length > 0 ? resumeReason : KEEP_ALIVE_RESUME_GAP, gapMs);
    }
    // 路由选择: the route detail page rides THIS existing 2 s tick — there is
    // no second always-on timer. Both reads are offline (plain public documents,
    // never a native connector getter): the catalog never touches the desired
    // selection, so a refresh can never discard an edit in progress, and the
    // result read only ever reports the answer whose id is the newest request
    // this page wrote.
    if (this.routeSelectionOpen) {
      this.refreshRouteCatalog();
      this.refreshRouteApplyResult();
    }
    // 2026-10-08 扩展被系统回收后的自动重连: latch the page's own start/stop
    // flags BEFORE the branch below releases them — a start or stop the user
    // has in flight must veto the automatic reconnect on this very tick.
    const requestInFlight: boolean = this.requestSent || this.stopSent;
    // The connector runs in the VpnExtension process: read the document that
    // process publishes into the shared filesDir (a NAPI call here would read
    // an empty slot and show a dead "disconnected" state). A document older
    // than the 25 s reader gate counts as NOT running (B.3) — the page then
    // shows 未连接 instead of passing off a stale snapshot as live state.
    // The gate takes this tick's own instant (`nowMs`, already read above for
    // the keep-alive gap), so the freshness verdict and the `ui_status_read`
    // age below measure the same clock.
    const status: PublishedStatus | null = currentPublishedStatus(
      readPublishedStatus(getContext(this).filesDir), nowMs);
    this.refreshReconnectAttemptMarker();
    // 0.0.20 判据②放宽: a kill event naming the pid that wrote the open marker
    // proves the extension is gone, so there is nothing left to wait for — the
    // document simply has not aged out of its freshness window yet (~25 s). When
    // that proof exists the document is treated as ABSENT for every consumer
    // below (the tunnel really is down, the keep-alive sees no live tunnel, the
    // reconnect branch is entered). The decision itself is untouched: criterion
    // ⑦ asks for exactly this proof, so asking earlier can never mean "start a
    // VPN on a possibly live extension".
    const extensionDead: boolean = this.extensionConfirmedDead();
    const live: PublishedStatus | null = extensionDead ? null : status;
    // 2026-10-12 upstream tap handling: the pending action's own bookkeeping on
    // THIS existing tick — no second timer, no second status read. It releases
    // the tap latch when the engine reports the requested state (or the connect
    // demonstrably failed) and 7 s after the tap at the latest, and it supersedes
    // the previous failure notice once the engine's own report proves the new
    // attempt started.
    this.updatePendingAction(live);
    // 2026-10-10 后台保活（实验，方案 A）: the borrowed continuous task rides THIS
    // tick — no second timer, no second document read. It runs on both branches
    // (a live document is the ONLY thing that may hold the task, so "no fresh
    // document" must reach the policy as the fact it is).
    this.syncKeepAlive(live);
    if (live === null) {
      // 0.0.34 peer-status lag fix (REPORT §3.5): this read produced NO live
      // document (stale beyond the two-publish-tick gate, or the extension was
      // proven dead) — one record per episode, never one per 1 s tick.
      this.diagStatusReadNoDocument(nowMs);
      // 0.0.59（A2）: 「活文档没了」这条路径此前只有 kill-record-absent 一个 skip 的
      // 一次性记录，同一进程里第二次、第三次同类故障就是日志空白。这里补一条
      // `ui_status_lost`：一个丢失 episode 一条，带「距最后一份活文档多久」与 derived=false
      // （和 ui_status_read 的读侧记录同一组公开键，见 diagStatusRead）；活文档回来才复位。
      // 0.0.59（B1）: 同一个 docStaleMs 也是「无 APP_KILLED 时把长期不更新的扩展按已死
      // 处理」的唯一输入，所以只在没有活文档的这一拍算一次。
      // 0.0.65: lastLiveDocAtMs=0 时这里为 0；runAutoReconnect 在没有活文档的
      // 情况下会用 marker 时间（或首次观察到 marker open 且无文档的时刻）补出真实沉默时长。
      const docStaleMs: number = this.lastLiveDocAtMs > 0 ? nowMs - this.lastLiveDocAtMs : 0;
      if (this.observedPublishedStatus && vpnActiveState(this.lastLiveState) &&
        !this.statusLostReported) {
        this.statusLostReported = true;
        const lostFields: DiagFields = { 'age_ms': docStaleMs, 'derived': false };
        event('ui_status_lost', lostFields);
      }
      if (this.observedPublishedStatus) {
        // the document disappeared = the extension is gone (stopped or
        // destroyed): release the request latches for an explicit retry
        // roam-1005-0014 A.3: if the last live state was ACTIVE and neither the
        // user nor the page's own restart leg just stopped the extension, the
        // tunnel ended without the user asking — surface the reconnect notice
        // (the extension's fail-closed path removed the document after its
        // VPN_RECREATE_VERIFY failure). 0.0.28: the restart-leg latch is checked
        // on its own; it is a different fact from a user stop and must never be
        // read as one (see lastRestartLegAtMs).
        if (vpnActiveState(this.lastLiveState) && !this.stopSent &&
          Date.now() - this.lastUserStopAtMs > 8000 &&
          Date.now() - this.lastRestartLegAtMs > 8000 &&
          Date.now() - this.lastLogoutAtMs > 25000) {
          this.disconnectNotice = 'VPN 已断开，请重新连接';
        }
        this.requestSent = false;
        this.stopSent = false;
        // 2026-10-12 upstream tap handling: the engine's end IS an observable
        // outcome (upstream onEngineStopped → onEngineState(DISCONNECTED) settles the
        // tap latch), so the latch is released here rather than at the 7 s lapse.
        this.clearPendingAction();
        this.requestId = `ui-${Date.now()}`;
        this.observedPublishedStatus = false;
        this.lastLiveState = '';
      }
      this.published = null;
      // this branch is entered with NO live document: the next live document
      // must be applied even if it were stamped like one applied earlier.
      this.appliedStatusStamp = '';
      // 2026-10-06 登录失败可见性: no live document AND a matching failure
      // notice = the attempt ended in a recorded failure (login fatal /
      // retry exhausted / startup abort) — the card shows the official
      // Disconnected label (需要登录 for the login class) and the reason goes to
      // the error line + its one Toast.
      this.refreshConnectFailure();
      // 2026-10-08 扩展被系统回收后的自动重连: this branch is criterion "the status
      // document is not fresh" — NOT "the VPN really is not there": the system
      // suspends the background extension for up to ~94 s with no status write and
      // no log line, and the document expires to null after ~25 s of that. The
      // decision, including the "the process really is gone" proof (criterion ⑦),
      // is the pure policy's. 0.0.59: the same call also carries how long no live
      // document has been seen — the ONLY death evidence left when no APP_KILLED
      // arrives at all (B1).
      this.runAutoReconnect(requestInFlight, docStaleMs);
      return;
    }
    this.observedPublishedStatus = true;
    // 0.0.59（B1）: 一份活文档就是「扩展刚刚还在」的证据——记下这一拍的时刻，文档消失
    // 之后 B1 用它算「多久没有活文档」；同时结束上一个丢失 episode（A2 的 ui_status_lost
    // 每个 episode 只记一条）。
    this.lastLiveDocAtMs = nowMs;
    this.firstSeenOpenWithoutDocAtMs = 0;
    this.statusLostReported = false;
    // Verification has its own clock and must run even for an unchanged document.
    // A fresh report from the reclaimed writer cannot settle the new attempt.
    if (vpnActiveState(live.state) &&
      reconnectStatusMatchesAttempt(this.reconnectState, live.pid, live.updated_at_ms)) {
      const verifiedAttempt: boolean = this.reconnectState.verifyingSinceMs > 0;
      this.reconnectState = reconnectOnActive(this.reconnectState, Date.now());
      if (verifiedAttempt) {
        this.diagAutoReconnect(this.pageVisible
          ? RECONNECT_TRIGGER_FOREGROUND : RECONNECT_TRIGGER_BACKGROUND,
          RECONNECT_RESULT_RECONNECTED, RECONNECT_REASON_MARKER_OPEN,
          this.reconnectState.attempts,
          reconnectKeepToken(isTaskEffective(), isTaskSuspended()));
      }
    } else if (this.reconnectState.verifyingSinceMs > 0) {
      // Keep the 30 s failure verdict reachable for old or non-active reports.
      // 0.0.59: a LIVE document exists on this tick, so the stale-document clock
      // is 0 here — only gate (1) is being settled, B1 has nothing to say.
      this.runAutoReconnect(requestInFlight, 0);
    }
    // 0.0.34 peer-status lag fix (device report §5 F3): the document's own
    // identity — its write stamp plus the core's edge revision. Nothing below
    // can differ while the extension has not republished THIS exact document,
    // so a tick that finds the one already applied re-derives nothing and,
    // above all, does not re-assign `published` (which is what makes ArkUI walk
    // the peer list). The per-tick POLICIES above (updatePendingAction,
    // syncKeepAlive) have their own clocks and ran already.
    const nextStamp: string = statusDocumentStamp(live);
    if (this.published !== null && !shouldReapplyPublishedStatus(this.appliedStatusStamp, nextStamp)) {
      return;
    }
    this.appliedStatusStamp = nextStamp;
    // 0.0.34 peer-status lag fix (REPORT §3.5 + §6.8): the page really
    // re-derived this document — one `ui_status_read` record carrying the stamp
    // it applied and how old that document already was at this instant. The
    // rate is the writer's own (edges + the 18 s heartbeat), because the skip
    // branch above returns for every unchanged tick.
    this.diagStatusReadApplied(live, nowMs);
    this.lastLiveState = live.state;
    if (vpnActiveState(live.state)) {
      this.requestSent = true;
      // 0.0.28: a tunnel is RUNNING in this process — the user's VPN-on intent
      // holds from here on, across every transient loss, until one of the
      // ending facts below fires (see vpnIntentOn).
      this.vpnIntentOn = true;
      // a live session means any recorded failure belongs to a PREVIOUS
      // attempt — never render it over a running connection
      this.connectFailureClass = '';
      this.connectFailureAtMs = 0;
      // …including the page's own request-level error line: a running tunnel
      // (the attempt DID start after all — the pending-start window is not
      // proof of anything) supersedes it, exactly like the verdict above.
      this.actionError = '';
      if (live.request_id !== undefined && live.request_id.length > 0) {
        this.requestId = live.request_id;
      }
    } else {
      // A live document in a dead state (failed/disconnected/closed/stopped):
      // the tunnel is not coming back on its own — re-arm the switch.
      this.requestSent = false;
      // 0.0.28: the ENGINE itself reported that it is not running any more
      // (needs-login / a terminal death leaves exactly this document before its
      // process goes). That is a terminal stop, not a transient loss: the
      // keep-alive must not outlive the business.
      this.vpnIntentOn = false;
      this.stopSent = false;
      this.requestId = `ui-${Date.now()}`;
    }
    this.published = live;
  }

  // Only an outstanding automatic attempt pays for this extra marker read.
  private refreshReconnectAttemptMarker(): void {
    if (this.reconnectState.verifyingSinceMs <= 0 ||
      this.reconnectState.attemptMarkerPid > 0) {
      return;
    }
    try {
      const markerPath: string = recordPath(getContext(this).filesDir, MARKER_BASENAME_VPN);
      if (markerPath.length > 0 && fs.accessSync(markerPath)) {
        const marker: Marker | null = parseMarker(fs.readTextSync(markerPath));
        if (marker !== null) {
          this.reconnectState = reconnectWithAttemptMarker(this.reconnectState,
            Date.parse(marker.ts), marker.pid);
        }
      }
    } catch (error) {
      // No identity proof yet; keep the existing verification deadline.
    }
  }

  // 0.0.20 判据②放宽: is the extension process proven gone while the status
  // document may still look live? The proof is the UI process's own APP_KILLED for
  // this app's `:vpn` process, and it only counts when it names the pid that wrote
  // the currently open marker — the same comparison criterion ⑦ makes inside the
  // pure policy (a marker rewritten by a newer process has a different pid, so a
  // fresh tunnel is never mistaken for the dead one). The marker is read ONLY when
  // such a kill record exists in this process: no kill record, no read, and the
  // live branch keeps its old cost. Any failure to read it means "cannot confirm",
  // which can only make this page more careful, never less.
  private extensionConfirmedDead(): boolean {
    const killed: ProcessExitRecord | null = lastKilledVpnProcess();
    if (killed === null) {
      return false;
    }
    try {
      const markerPath: string = recordPath(getContext(this).filesDir, MARKER_BASENAME_VPN);
      if (markerPath.length === 0 || !fs.accessSync(markerPath)) {
        return false;
      }
      const marker: Marker | null = parseMarker(fs.readTextSync(markerPath));
      return marker !== null && marker.state === RECONNECT_MARKER_OPEN &&
        marker.pid > 0 && marker.pid === killed.pid;
    } catch (error) {
      return false;
    }
  }

  // 2026-10-06 登录失败可见性: read the extension's persistent
  // connect-failure notice. Honored only when it belongs to the
  // current/last start attempt (at_ms not older than the request we sent,
  // 2 s clock margin) and is not stale (readConnectFailure age-bounds it).
  // A matching notice also releases the start latch — the attempt is over,
  // the user may retry or go fix the settings.
  private refreshConnectFailure(): void {
    const notice: ConnectFailureNotice | null =
      readConnectFailure(getContext(this).filesDir);
    if (notice !== null && notice.at_ms >= this.lastStartAtMs - 2000) {
      this.connectFailureClass = notice.error_class;
      // 2026-10-08 扩展被系统回收后的自动重连: the SAME read answers the policy's
      // "is there a verdict NEWER than the extension marker?" gate — one file
      // read, never a second one per tick.
      this.connectFailureAtMs = notice.at_ms;
      this.requestSent = false;
      // 0.0.28: a notice that belongs to THIS attempt is the extension's own
      // verdict that the VPN never reached a live tunnel (missing credentials,
      // a refused start, the network-map box expiring, a terminal core death —
      // needs-login among them). There is no business to keep a task for, and
      // the automatic reconnect refuses to start over it too
      // (NetBirdReconnectPolicy gate (5)), so the user's VPN-on intent ends
      // here as well: "the extension is gone and no reconnect is intended".
      this.vpnIntentOn = false;
      this.notifyFailureOnce(notice);
    } else {
      if (this.connectFailureClass.length > 0) {
        this.connectFailureClass = '';
      }
      this.connectFailureAtMs = 0;
    }
  }

  // 官方 Android 客户端把引擎自己的消息当成一次 Toast 显示
  // (MainActivity.java:1030-1036: `Toast.makeText(…, msg, LENGTH_LONG)`)：它是
  // TRANSIENT 的，持久通道是状态卡的官方状态（未连接 / 需要登录）加下面那行红字。
  // 这里用最接近的 HarmonyOS 等价物 promptAction.showToast（本页 UIContext）；被拒
  // 只 fail-soft —— 同样的文案已经在那行红字里，绝不因为一个提示失败而丢信息。
  // ONE toast per recorded verdict (at_ms is the notice's own identity).
  private notifyFailureOnce(notice: ConnectFailureNotice): void {
    if (notice.at_ms === this.failureToastedAtMs) {
      return;
    }
    this.failureToastedAtMs = notice.at_ms;
    try {
      this.getUIContext().getPromptAction().showToast({
        message: connectFailureText(notice.error_class), duration: FAILURE_TOAST_MS
      });
      hilog.info(DOMAIN, TAG, 'UI_FAILURE_TOAST|bundle=%{public}s|errorClass=%{public}s',
        BUNDLE_NAME, notice.error_class);
    } catch (error) {
      hilog.warn(DOMAIN, TAG, 'UI_FAILURE_TOAST_REJECTED|bundle=%{public}s|code=%{public}s',
        BUNDLE_NAME, String((error as BusinessFailure).code ?? 'none'));
    }
  }

  // ---------------------------------------------------------------------------
  // 2026-10-08 扩展被系统回收后的自动重连（增量）
  //
  // The system reclaims the VPN extension (memory pressure, an OOM kill) while
  // the app is in the background; the tunnel dies with it and the extension
  // never reaches its stop callback. Back in the foreground the page sees the
  // status document expire to null and, up to now, only told the user to
  // reconnect by hand. This is the ONE automatic retry — and it is made only once
  // the process that wrote the marker is CONFIRMED dead, because a suspended
  // extension looks identical from the status document alone.
  //
  // Called from exactly ONE place: the poll branch where the freshly read
  // document is null (expired or absent) — that is the "no fresh document" fact,
  // NOT "the process is gone": a suspended background extension writes nothing
  // for minutes while it is still alive. The gates (including criterion ⑦, the
  // UI process's own APP_KILLED for the pid that wrote the marker) and the
  // anti-loop live in the pure NetBirdReconnectPolicy module; this method only
  // reads the facts, acts, and records ONE safe event.
  // ---------------------------------------------------------------------------

  private runAutoReconnect(requestInFlight: boolean, docStaleMs: number): void {
    const markerPath: string = recordPath(getContext(this).filesDir, MARKER_BASENAME_VPN);
    let markerState: string = '';
    let markerAtMs: number = 0;
    let markerPid: number = 0;
    try {
      if (markerPath.length > 0 && fs.accessSync(markerPath)) {
        const marker: Marker | null = parseMarker(fs.readTextSync(markerPath));
        if (marker !== null) {
          markerState = marker.state;
          // The pid that wrote the marker: the process criterion ⑦ must find in
          // the UI process's kill record. parseMarker() only returns a marker
          // whose pid it could read, and an unusable value stays 0 = unreadable,
          // which can only make the policy MORE careful, never less.
          markerPid = marker.pid;
          // The marker's own ISO stamp, for the "no verdict NEWER than the
          // marker" gate. An unparseable stamp stays 0 = unknown, which can only
          // make the policy MORE careful, never less.
          const parsedTs: number = Date.parse(marker.ts);
          markerAtMs = Number.isNaN(parsedTs) ? 0 : parsedTs;
        }
      }
    } catch (error) {
      // Unreadable marker = "we cannot tell": the policy treats it as a clean
      // end. A reconnect is never guessed out of a file we did not understand.
      markerState = '';
      markerAtMs = 0;
      markerPid = 0;
    }
    // 0.0.65: a fresh UI process has no live document yet (lastLiveDocAtMs = 0), so
    // the poll's docStaleMs is 0 forever and stale-unconfirmed can never fire. With
    // no live document the silence clock falls back to the marker's own timestamp,
    // and only when that is unusable to the first tick this page saw "marker open,
    // no document". A non-open marker clears that first sighting.
    let effectiveDocStaleMs: number = docStaleMs;
    if (this.lastLiveDocAtMs <= 0) {
      if (markerState === RECONNECT_MARKER_OPEN) {
        if (this.firstSeenOpenWithoutDocAtMs <= 0) {
          this.firstSeenOpenWithoutDocAtMs = Date.now();
        }
      } else {
        this.firstSeenOpenWithoutDocAtMs = 0;
      }
      const staleRefMs: number = markerAtMs > 0
        ? markerAtMs : this.firstSeenOpenWithoutDocAtMs;
      effectiveDocStaleMs = staleRefMs > 0 ? Date.now() - staleRefMs : 0;
    }
    // Criterion ⑦: the platform's own verdict on this app's `:vpn` process, as
    // this UI process received it (APP_KILLED is delivered on the next launch).
    // null = no such event in this process = not confirmed dead.
    const killedVpn: ProcessExitRecord | null = lastKilledVpnProcess();
    // 0.0.64: the adapter owns the platform state. A task the platform marked
    // SUSPENDED still exists, but the app is frozen while backgrounded — it is
    // NOT evidence that this process can run. The policy gets both facts and the
    // record carries keep=effective|suspended|none.
    const keepAliveActive: boolean = isTaskEffective();
    const keepAliveSuspended: boolean = isTaskSuspended();
    const keepToken: string = reconnectKeepToken(keepAliveActive, keepAliveSuspended);
    const facts: ReconnectInput = {
      nowMs: Date.now(),
      foreground: this.pageVisible,
      // 0.0.20: a held keep-alive task is the fact that lets a BACKGROUND tick ask
      // at all. 0.0.64: only an EFFECTIVE task (present AND not suspended) counts;
      // a suspended task is not "the process can run". The policy no longer
      // refuses a background tick solely because this is false.
      keepAliveActive: keepAliveActive,
      keepAliveSuspended: keepAliveSuspended,
      markerState: markerState,
      markerAtMs: markerAtMs,
      markerPid: markerPid,
      startOrStopInFlight: requestInFlight,
      lastUserStopAtMs: this.lastUserStopAtMs,
      lastLogoutAtMs: this.lastLogoutAtMs,
      configured: this.configured,
      connectFailureAtMs: this.connectFailureAtMs,
      killedVpnPid: killedVpn === null ? null : killedVpn.pid,
      // 查杀记录自己的发生时间（ms）；没有记录或事件不带时间时为 0。
      killedVpnAtMs: killedVpn === null ? 0 : killedVpn.atMs,
      // 0.0.59（B1）: 本拍距最后一份活文档多久（0 = 本进程从未见过活文档）。它只在
      // 「本进程没有 APP_KILLED」时被策略使用：>= 180 s 即视为扩展已死、直接启动。
      // 0.0.65: 从未见过活文档时，effectiveDocStaleMs 已回退到 marker / 首次观察时刻。
      docStaleMs: effectiveDocStaleMs
    };
    const decision: ReconnectDecision = decideReconnect(this.reconnectState, facts);
    this.reconnectState = decision.state;
    if (decision.action === RECONNECT_ACTION_RECONNECT) {
      // Dispatch is a request, not proof of an active extension. The matching
      // status branch records reconnected once this attempt is verified.
      this.diagAutoReconnect(decision.trigger, RECONNECT_RESULT_REQUESTED,
        decision.reason, decision.attempt, keepToken);
      hilog.warn(DOMAIN, TAG,
        'UI_AUTO_RECONNECT|trigger=%{public}s|reason=%{public}s|attempt=%{public}d' +
        '|keep=%{public}s|note=extension-reclaimed',
        decision.trigger, decision.reason, decision.attempt, keepToken);
      // The SAME single start path the button uses: requestStart() owns the one
      // extension-start call site in this file and its own diagnostic action
      // record, so the automatic retry adds no second way to start the VPN. The
      // flag is what makes a REFUSED start a named auto-reconnect failure (the
      // platform's error code goes into the diagnostic and the attempt stops
      // waiting for its 30 s verification window).
      // 0.0.59（B1）: without a kill record naming the marker's writer the process
      // is only "presumed dead" from the stale document, so these reasons start the
      // extension WITHOUT the stop-first leg (forceDirectStart) — tearing down a
      // possibly live extension is the bigger mistake here. Both stale reasons share
      // ONE attempt budget in the policy, so they share this ONE dispatch too; every
      // other decision keeps the old confirmed-death path unchanged.
      if (decision.reason === RECONNECT_REASON_STALE_UNCONFIRMED ||
        decision.reason === RECONNECT_REASON_STALE_MISMATCH) {
        this.requestStart(true, true);
      } else {
        this.requestStart(true);
      }
      // requestStart() clears the notice (a fresh attempt starts from a clean
      // slate); this is the ONE case where the user must SEE that the retry is
      // already under way instead of being asked for it. 0.0.20: in the background
      // nobody can see it, and the spec of this background path is "diagnostics
      // only" — no notice is written into a page that is not on screen.
      if (this.pageVisible) {
        this.disconnectNotice = '正在自动重新连接…';
      }
      return;
    }
    if (decision.action === RECONNECT_ACTION_VERIFY_FAILED) {
      this.diagAutoReconnectOnce(decision.trigger, RECONNECT_RESULT_FAILED,
        decision.reason, decision.attempt, keepToken);
      hilog.warn(DOMAIN, TAG,
        'UI_AUTO_RECONNECT_FAILED|trigger=%{public}s|reason=%{public}s|attempt=%{public}d' +
        '|keep=%{public}s|note=no-active-document',
        decision.trigger, decision.reason, decision.attempt, keepToken);
      return;
    }
    if (decision.action === RECONNECT_ACTION_LIMIT) {
      this.diagAutoReconnectOnce(decision.trigger, RECONNECT_RESULT_LIMIT,
        decision.reason, decision.attempt, keepToken);
      return;
    }
    this.diagAutoReconnectOnce(decision.trigger, RECONNECT_RESULT_SKIPPED,
      decision.reason, decision.attempt, keepToken);
  }

  // The ONE diagnostic-record exit of the auto-reconnect: a closed-set trigger,
  // result and reason token plus the attempt count and — since 0.0.64 — the
  // keep-alive fact (effective | suspended | none) at the moment of the decision.
  // No marker text, no path, no URL, no credential, no free-form message. A
  // `reason` that is not one of the policy's tokens carries the platform's own
  // numeric error code of a refused start (or 'none' when it gave none) — a
  // number is not free text.
  private diagAutoReconnect(trigger: string, result: string, reason: string,
    count: number, keep: string): void {
    const fields: DiagFields = {};
    fields['trigger'] = trigger;
    fields['result'] = result;
    fields['reason'] = reason;
    fields['count'] = count;
    fields['keep'] = keep;
    event('ui_auto_reconnect', fields);
  }

  // A SKIP is a standing condition, not an event: on the 2 s tick it would be
  // repeated forever. 0.0.59 (A2): the latch is a TIME window per reason, not
  // "once per process" — the same reason may recur legitimately (a second death
  // of the same kind), and the 0.0.58 report showed that the process-wide latch
  // made those later episodes invisible. One record per reason per
  // AUTO_RECONNECT_REPORT_INTERVAL_MS (10 min) still keeps the log bounded.
  private diagAutoReconnectOnce(trigger: string, result: string, reason: string,
    count: number, keep: string): void {
    const nowMs: number = Date.now();
    const lastAtMs: number = this.reconnectReportedAt.get(reason) ?? 0;
    if (lastAtMs > 0 && nowMs - lastAtMs < AUTO_RECONNECT_REPORT_INTERVAL_MS) {
      return;
    }
    this.reconnectReportedAt.set(reason, nowMs);
    this.diagAutoReconnect(trigger, result, reason, count, keep);
  }

  // ---------------------------------------------------------------------------
  // 2026-10-10 后台保活（0.0.19 实验版，方案 A）
  //
  // The borrowed DATA_TRANSFER continuous task rides the EXISTING 2 s tick: no
  // second timer, no second status read. Every tick the page (a) folds the
  // platform's cancellation events into the ONE pure policy state, (b) mirrors
  // the adapter's "a task exists right now" fact, (c) asks the policy what to do
  // and (d) carries that out through the adapter — whose every call is fail-soft
  // and can never break the VPN's own start/stop path.
  //
  // The switch's value, this state and the page's own latches are the only page
  // inputs; everything else is a fact about a document the tick already read.
  // `syncKeepAlive` is called from exactly ONE place: pollConnectorStatus.
  // ---------------------------------------------------------------------------

  private syncKeepAlive(status: PublishedStatus | null): void {
    const nowMs: number = Date.now();
    // The platform's verdicts first: a user dismissal, an illegal-type verdict
    // and a backoff all change what the policy is allowed to do next.
    const cancels: KeepAliveCancelEvent[] = takeKeepAliveCancels();
    for (let i = 0; i < cancels.length; i++) {
      this.bgKeepAliveState = keepAliveOnCancelled(this.bgKeepAliveState,
        cancels[i].reason, cancels[i].detailedReason, nowMs);
    }
    this.bgKeepAliveState = keepAliveWithTask(this.bgKeepAliveState, keepAliveTaskPresent());
    const vpnActive: boolean = status !== null && vpnActiveState(status.state);
    // 0.0.20: the keep-alive grace is measured from the moment the tunnel was last
    // seen LEAVING the active states, not from whichever tick first noticed — the
    // page's own cadence must not stretch the window. The stamp only starts once
    // the tunnel was actually seen active in this process: an app that opens on a
    // dead tunnel has no "reconnect in progress" to protect, and its task (if a
    // previous session left one) still goes at once.
    if (vpnActive) {
      this.vpnActiveSeen = true;
      this.vpnInactiveSinceMs = 0;
    } else if (this.vpnActiveSeen && this.vpnInactiveSinceMs === 0) {
      this.vpnInactiveSinceMs = nowMs;
    }
    const facts: KeepAliveFacts = {
      nowMs: nowMs,
      enabled: this.bgKeepAliveEnabled,
      vpnActive: vpnActive,
      // 0.0.28: the user still wants this VPN — a tunnel ran in this process and
      // none of the ending facts has fired since (see vpnIntentOn). This is what
      // keeps the borrowed task alive across a transient loss, however long the
      // connector takes; the pure policy owns the decision.
      intentOn: this.vpnIntentOn,
      // The page's own user-stop guard (8 s), the same one the disconnect notice
      // uses: a stop the user just asked for must never be answered with a task.
      // 0.0.28: the derivation is the pure policy's, so "which latch counts as a
      // user stop" is host-checkable — the page's own restart leg is not one.
      userStopRecent: keepAliveUserStopRecent(this.stopSent, this.lastUserStopAtMs, nowMs),
      // An explicit logout in flight / just resolved (25 s), or no credentials at
      // all — there is nothing to keep alive for.
      loggedOut: this.lastLogoutAtMs > 0 && nowMs - this.lastLogoutAtMs <= 25000 ||
        !this.configured,
      // The page's VPN start is out and no live tunnel exists yet: the task is
      // asked for only once there is a tunnel to keep alive.
      startInFlight: this.requestSent && !vpnActive,
      // 0.0.64: the platform marked the held task SUSPENDED (it exists but is
      // not effective while backgrounded). The pure policy returns NONE with its
      // own `task-suspended` token — never a second request.
      taskSuspended: isTaskSuspended(),
      // 0.0.20: how long ago the tunnel went inactive (0 = never seen active), and
      // whether the automatic reconnect has already spent its attempt budget —
      // both are facts of OTHER state machines, handed over as-is.
      vpnInactiveSinceMs: this.vpnInactiveSinceMs,
      reconnectGaveUp: this.reconnectState.attempts >= RECONNECT_MAX_ATTEMPTS
    };
    const decision: KeepAliveDecision = decideKeepAlive(this.bgKeepAliveState, facts);
    this.bgKeepAliveState = decision.state;
    const revision: number = this.bgKeepAliveState.revision;
    if (decision.action === KEEP_ALIVE_ACTION_START) {
      // vpnActive is true here, so the document exists: the live view's first
      // body comes from THAT document, never from a second read.
      if (status === null) {
        return;
      }
      const host: common.Context | undefined = this.getUIContext().getHostContext();
      if (host === undefined || host === null) {
        return;
      }
      startKeepAlive(host as common.UIAbilityContext, revision, decision.reason,
        keepAliveStatusOf(status)).then((ok: boolean): void => {
        this.bgKeepAliveState = keepAliveOnStartResolved(this.bgKeepAliveState, revision, ok,
          Date.now());
      }).catch((error: Error): void => {
        this.logKeepAliveFailure(error);
        this.bgKeepAliveState = keepAliveOnStartResolved(this.bgKeepAliveState, revision, false,
          Date.now());
      });
      return;
    }
    if (decision.action === KEEP_ALIVE_ACTION_STOP) {
      // A no-op for the adapter when it holds nothing (the 2 s tick asks again and
      // again while the tunnel is down) — no record, no churn.
      this.stopKeepAliveNow(decision.reason);
      return;
    }
    // Held and 30 s have passed: republish the live view (the system cancels a
    // DATA_TRANSFER task whose progress is not updated). The throttle lives in
    // the pure policy; the adapter never decides on its own. 0.0.34: only a
    // dataTransfer task HAS a live view — on taskKeeping the adapter settles the
    // attempt without publishing, and a publish the platform refuses advances the
    // throttle with a bounded backoff instead of being retried every 2 s. 0.0.20:
    // inside the reconnect grace there may be NO document to report (the tunnel is
    // down), so the body is the policy's "正在重新连接…" instead of the frozen last
    // traffic snapshot — a live view that never changes for minutes would also
    // invite SYSTEM_CANCEL_DATA_TRANSFER_NOT_UPDATE.
    if (shouldRefresh(this.bgKeepAliveState, nowMs)) {
      const host: common.Context | undefined = this.getUIContext().getHostContext();
      if (host === undefined || host === null) {
        return;
      }
      // 0.0.34: ONE settle exit for both outcomes of a refresh attempt. A publish
      // the platform ACCEPTED restarts the 30 s throttle; one it REFUSED (or one
      // the adapter could not attempt at all) advances it with the policy's
      // bounded backoff — the 0.0.29 defect was that only the success branch
      // touched the state, so a refused publish was retried on every 2 s tick.
      const settle = (ok: boolean): void => {
        this.bgKeepAliveState = ok
          ? keepAliveOnRefreshed(this.bgKeepAliveState, Date.now())
          : keepAliveOnRefreshFailed(this.bgKeepAliveState, Date.now());
      };
      if (status !== null && vpnActiveState(status.state)) {
        refreshKeepAlive(host as common.UIAbilityContext, keepAliveStatusOf(status), revision,
          KEEP_ALIVE_REASON_VPN_ACTIVE).then(settle).catch((error: Error): void => {
          this.logKeepAliveFailure(error);
          settle(false);
        });
      } else if (decision.reason === KEEP_ALIVE_REASON_GRACE) {
        refreshKeepAliveText(host as common.UIAbilityContext,
          KEEP_ALIVE_NOTIFICATION_RECONNECTING, revision,
          KEEP_ALIVE_REASON_GRACE).then(settle).catch((error: Error): void => {
          this.logKeepAliveFailure(error);
          settle(false);
        });
      }
    }
  }

  // The ONE stop exit of the page: the adapter is silent when there is nothing to
  // release, so this is cheap enough to be asked on every 2 s tick.
  private stopKeepAliveNow(reason: string): void {
    const host: common.Context | undefined = this.getUIContext().getHostContext();
    if (host === undefined || host === null) {
      return;
    }
    stopKeepAlive(host as common.UIAbilityContext, this.bgKeepAliveState.revision, reason)
      .catch((error: Error): void => {
        this.logKeepAliveFailure(error);
      });
  }

  // The adapter is fail-soft by construction; this line exists so that a promise
  // it should never reject cannot become an unhandled rejection.
  private logKeepAliveFailure(error: Error): void {
    hilog.warn(DOMAIN, TAG, 'UI_KEEP_ALIVE_ADAPTER_FAILED|code=%{public}s',
      String((error as BusinessFailure).code ?? 'none'));
  }

  // The switch's stored value: read ONCE when the page opens. A missing or
  // corrupt document is the default (true), never an error.
  private loadKeepAliveSwitch(): void {
    loadKeepAliveEnabled(getContext(this).filesDir).then((enabled: boolean): void => {
      this.bgKeepAliveEnabled = enabled;
    }).catch((_error: Error): void => {
      this.bgKeepAliveEnabled = KEEP_ALIVE_DEFAULT_ENABLED;
    });
  }

  // The switch writes through IMMEDIATELY (like every other switch on this page)
  // and then asks the policy again on the spot: off means the task goes now, not
  // in two seconds. Turning it back on is an explicit user request, so it lifts a
  // previous dismissal exactly as a manual connect does.
  private onKeepAliveToggle(isOn: boolean): void {
    this.bgKeepAliveEnabled = isOn;
    if (isOn) {
      this.bgKeepAliveState = keepAliveOnUserConnect(this.bgKeepAliveState);
    } else {
      // 0.0.28: the switch is one of the user's own instruments — turning the
      // background keep-alive off ends the VPN-on intent too, so a task that is
      // somehow still held cannot be kept by it. (The `enabled` fact already
      // releases the task on this same call; this latch makes the intent honest.)
      this.vpnIntentOn = false;
    }
    saveKeepAliveEnabled(getContext(this).filesDir, isOn).then((ok: boolean): void => {
      if (!ok) {
        hilog.warn(DOMAIN, TAG, 'UI_KEEP_ALIVE_STORE_FAILED|enabled=%{public}s', String(isOn));
      }
    }).catch((_error: Error): void => {
      hilog.warn(DOMAIN, TAG, 'UI_KEEP_ALIVE_STORE_FAILED|enabled=%{public}s', String(isOn));
    });
    this.syncKeepAlive(this.published);
  }

  // ---- S4（IPv6 overlay，实验性，D2 默认关）----------------------------------
  // 开关的存储值：打开页面时读一次；缺文件/损坏/版本不符 ⇒ 默认关（绝不弹错）。
  private loadIpv6OverlaySwitch(): void {
    loadIpv6OverlayEnabled(getContext(this).filesDir).then((enabled: boolean): void => {
      this.ipv6OverlayEnabled = enabled;
    }).catch((_error: Error): void => {
      this.ipv6OverlayEnabled = false;
    });
  }

  // 用户拨动开关：先落盘（两个进程共享的同一个布尔），再给 VPE 敲门（保留式请求
  // 文档，VPE 在既有的 500 ms mailbox 节拍里读到后调用 connectorSetDisableIpv6；
  // 需要重建时走既有的 controlled recreate）。连接中拨动 => 页面提示「重连后生效」，
  // 直到发布文档的 v6 段与本页的值一致；未连接则下次连接生效。
  private onIpv6OverlayToggle(isOn: boolean): void {
    this.ipv6OverlayEnabled = isOn;
    saveIpv6OverlayEnabled(getContext(this).filesDir, isOn).then((ok: boolean): void => {
      if (!ok) {
        hilog.warn(DOMAIN, TAG, 'UI_IPV6_SWITCH_STORE_FAILED|enabled=%{public}s', String(isOn));
      }
    }).catch((_error: Error): void => {
      hilog.warn(DOMAIN, TAG, 'UI_IPV6_SWITCH_STORE_FAILED|enabled=%{public}s', String(isOn));
    });
    if (this.ipv6SessionLive()) {
      this.ipv6RequestSeq++;
      const requestId: string = `ui-ipv6-${Date.now()}-${this.ipv6RequestSeq}`;
      writeIpv6SwitchRequest(getContext(this).filesDir, requestId,
        this.configuredUrl, isOn, Date.now()).then((ok: boolean): void => {
        if (!ok) {
          hilog.warn(DOMAIN, TAG, 'UI_IPV6_SWITCH_NOTIFY_FAILED|enabled=%{public}s', String(isOn));
        }
      }).catch((_error: Error): void => {
        hilog.warn(DOMAIN, TAG, 'UI_IPV6_SWITCH_NOTIFY_FAILED|enabled=%{public}s', String(isOn));
      });
    }
  }

  private ipv6SessionLive(): boolean {
    return this.published !== null && vpnActiveState(this.published.state);
  }

  // The published v6 section, read leniently (an older document has none).
  private ipv6View(): DetailV6View | null {
    return this.published !== null ? readV6View(this.published.v6) : null;
  }

  // 状态文字（关 / 已下发地址 / 已生效（路由已验证）/ 已回退（原因）…）。没有发布
  // 文档时按持久化开关如实显示「关」或「已启用（连接后生效）」。
  private ipv6StatusText(): string {
    const view: DetailV6View | null = this.ipv6View();
    if (view === null) {
      return this.ipv6OverlayEnabled ? '已启用（连接后生效）' : '关';
    }
    return v6StateText(view.state, view.reason);
  }

  // 「重连后生效」提示：只有运行中的会话还没采纳本页的开关值时才出现。VPE 在
  // 采纳（并重建）之后把 v6.enabled 发布成同一个值，提示随之消失 —— 这也是
  // 关闭时「收敛」在界面上的可见证据。
  private ipv6PendingNote(): string {
    const view: DetailV6View | null = this.ipv6View();
    if (view !== null && view.enabled === this.ipv6OverlayEnabled) {
      return '';
    }
    if (this.ipv6SessionLive()) {
      return '已保存，重连后生效';
    }
    return '';
  }

  // ---- derived view state -------------------------------------------------

  private peersList(): UiPeerEntry[] {
    return this.published !== null && this.published.peers !== undefined &&
      this.published.peers !== null ? this.published.peers : [];
  }

  private visiblePeers(): UiPeerEntry[] {
    return sortPeers(filterPeers(this.peersList(), this.peerQuery));
  }

  // 详情页中继地址 (2026-10-06): the effective relay URL of the live (or
  // last live) LOCAL session from the published document — '' when not known.
  // A peer's own attached lane is a DIFFERENT fact (peerRelayText), never this.
  private relayUrlText(): string {
    return this.published !== null && this.published.relay_url !== undefined &&
      this.published.relay_url !== null ? this.published.relay_url : '';
  }

  // ---- 详细状态页 derivations (all evaluated at render time on the polled
  //      document — the same proven-fresh pattern as stateText/homeAddress) --

  private networkView(): DetailNetworkView | null {
    return this.published !== null ? readNetworkView(this.published.network) : null;
  }

  private trafficView(): DetailTrafficView | null {
    return this.published !== null ? readTrafficView(this.published.wg_traffic) : null;
  }

  private relayView(): DetailRelayView | null {
    return this.published !== null ? readRelayView(this.published.relay) : null;
  }

  private managementView(): DetailManagementView | null {
    return this.published !== null ? readManagementView(this.published.management) : null;
  }

  private versionText(): string {
    const name: string = this.versionName.length > 0 ? this.versionName : '未知';
    const code: string = this.versionCode >= 0 ? this.versionCode.toString() : '未知';
    return `${name}（版本号 ${code}）`;
  }

  // Management authority the connector was started against: scheme + host +
  // port from the published document. NO connectivity verdict is derived from
  // its presence — an endpoint is shown exactly as an endpoint.
  private managementText(): string {
    const endpoint: DetailManagementView | null = this.managementView();
    if (endpoint === null) {
      return UNKNOWN_DOC;
    }
    return `${endpoint.scheme}://${endpoint.host}:${endpoint.port}`;
  }

  // The signal dial target as configured (netbird_config.signal). It is NOT
  // the registration verdict — that is the 信号连接 row (signal_registered).
  private signalUriText(): string {
    const network: DetailNetworkView | null = this.networkView();
    if (network === null || network.signal_uri === null || network.signal_uri.length === 0) {
      return UNKNOWN_CORE;
    }
    return network.signal_uri;
  }

  // Session deadline: the core's own token ('unknown' | 'disabled' | 'set')
  // plus, only when it is 'set', the absolute Unix-SECONDS deadline.
  private sessionExpiryText(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null) {
      return UNKNOWN_DOC;
    }
    const token: string =
      typeof status.session_expiry === 'string' ? status.session_expiry : '';
    const atS: number = typeof status.session_expires_at_s === 'number' &&
      status.session_expires_at_s > 0 ? status.session_expires_at_s : 0;
    if (atS > 0) {
      return `已设置 ${formatEpochSeconds(atS)}（${remainingText(atS)}）`;
    }
    if (token === 'set') {
      return '已设置（核心未提供到期时间）';
    }
    if (token === 'disabled') {
      return '未启用（管理端未下发会话期限）';
    }
    if (token === 'unknown') {
      return '未知（尚未取得会话期限）';
    }
    return UNKNOWN_DOC;
  }

  // Age of the published document itself (updated_at_ms is epoch MILLISECONDS
  // — not the epoch-seconds deadline above).
  private statusAgeText(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null || typeof status.updated_at_ms !== 'number') {
      return UNKNOWN_DOC;
    }
    return secondsAgoText(status.updated_at_ms);
  }

  private lastErrorDetailText(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null) {
      return '未知（状态文档不可用）';
    }
    const errorClass: string = status.last_error_class !== undefined &&
      status.last_error_class !== null ? status.last_error_class : '';
    if (errorClass.length === 0 || errorClass === 'none') {
      return '无';
    }
    const hint: string = lastErrorText(errorClass);
    return hint.length > 0 ? `${errorClass}：${hint}` : errorClass;
  }

  // ---- 详细状态页 rows ------------------------------------------------------

  private overviewFields(): DetailField[] {
    const rows: DetailField[] = [];
    const status: PublishedStatus | null = this.published;
    rows.push({ label: '状态', value: this.stateText() });
    if (status === null) {
      rows.push({ label: '核心状态', value: '未知（VPN 未运行或状态文档已过期）' });
    } else {
      rows.push({ label: '核心状态', value: status.state });
    }
    rows.push({ label: '运行状态', value: this.overviewRunningText() });
    rows.push({
      label: '运行时长',
      value: uptimeText(status !== null ? status.started_at_unix : undefined)
    });
    rows.push({
      label: '隧道数据面',
      value: status === null ? UNKNOWN_DOC : (status.wg_ready ? '已就绪' : '未就绪')
    });
    rows.push({
      label: 'WG 会话',
      value: status === null ? UNKNOWN_DOC : `${status.wg_sessions}`
    });
    rows.push({
      label: '对端/路由',
      value: status === null ? UNKNOWN_DOC : `${status.peer_count} / ${status.route_count}`
    });
    rows.push({ label: '管理服务器', value: this.managementText() });
    rows.push({
      label: '管理重连',
      value: status !== null && typeof status.reconnects === 'number'
        ? `${status.reconnects}` : UNKNOWN_DOC
    });
    rows.push({ label: '信号连接', value: this.signalText() });
    rows.push({
      label: '信号重连',
      value: status !== null && typeof status.signal_reconnects === 'number'
        ? `${status.signal_reconnects}` : UNKNOWN_DOC
    });
    rows.push({ label: '信号地址', value: this.signalUriText() });
    rows.push({ label: '会话期限', value: this.sessionExpiryText() });
    rows.push({ label: '最近错误', value: this.lastErrorDetailText() });
    rows.push({ label: '客户端版本', value: this.versionText() });
    rows.push({ label: '状态更新', value: this.statusAgeText() });
    rows.push({
      label: '请求 ID',
      value: status !== null && typeof status.request_id === 'string' &&
        status.request_id.length > 0 ? status.request_id : UNKNOWN_DOC
    });
    return rows;
  }

  private overviewRunningText(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null) {
      return '未运行（无状态文档）';
    }
    const iface: string = status.iface_present === undefined
      ? '未知（接口探测无结果）'
      : (status.iface_present ? 'vpn-tun 存在' : 'vpn-tun 不存在');
    const errorText: string = this.lastErrorLine();
    if (errorText.length > 0) {
      return `vpn-tun：${iface}；${errorText}`;
    }
    return `vpn-tun：${iface}`;
  }

  // 信号连接: the registration verdict (signal_registered) — the dial target
  // lives in 信号地址.
  private signalText(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null) {
      return UNKNOWN_DOC;
    }
    return status.signal_registered ? '已连接（registered）' : '未连接';
  }

  private networkFields(): DetailField[] {
    const rows: DetailField[] = [];
    const status: PublishedStatus | null = this.published;
    if (status === null) {
      rows.push({ label: '网络地图', value: '未知（VPN 未运行）' });
      return rows;
    }
    const network: DetailNetworkView | null = this.networkView();
    if (network === null) {
      // Older document: the network map section is absent, but the legacy
      // address/fqdn fields may still carry the last known own identity.
      rows.push({ label: '网络地图', value: '未知（核心未上报网络配置）' });
      rows.push({ label: '叠加地址', value: this.legacyAddressText() });
      rows.push({ label: '本机域名', value: this.ownFqdnText() });
      return rows;
    }
    rows.push({ label: '网络地图', value: network.available ? '可用' : '不可用' });
    rows.push({ label: '叠加地址', value: this.networkPrefixText(network) });
    // S3 (IPv6 overlay): a second address line ONLY when the core published
    // one — the off-state detail rows stay exactly as before.
    const prefixV6: string = this.networkPrefixV6Text(network);
    if (prefixV6.length > 0) {
      rows.push({ label: 'NetBird IPv6', value: prefixV6 });
    }
    // S4 (D2/C): the IPv6 status line reuses the SAME S3 IPv6 identity slot.
    // Rendered only when the extension published the v6 section (a pre-S4
    // document has none — the detail rows then stay exactly as before).
    const v6View: DetailV6View | null = this.ipv6View();
    if (v6View !== null) {
      rows.push({ label: 'IPv6 状态', value: v6StateText(v6View.state, v6View.reason) });
    }
    rows.push({ label: '本机域名', value: this.ownFqdnText() });
    rows.push({
      label: '接口 DNS',
      value: typeof network.interface_dns === 'string' && network.interface_dns.length > 0
        ? network.interface_dns : '未配置'
    });
    rows.push({ label: 'DNS 服务器', value: dnsServersText(network) });
    rows.push({ label: '路由', value: routesText(network) });
    // 2026-10-07 follow-up: past the compact summary every managed route gets
    // its OWN row, so the full list stays viewable (the old form silently
    // dropped routes past 8). The ≤8 case keeps the previous rendering.
    const routes: DetailRouteView[] = network.routes;
    if (routes !== undefined && routes !== null && routes.length > ROUTE_SUMMARY_LIMIT) {
      for (let i = 0; i < routes.length; i++) {
        const route: DetailRouteView = routes[i];
        if (route === undefined || route === null || typeof route.network !== 'string' ||
          route.network.length === 0) {
          continue;
        }
        rows.push({ label: `路由 ${i + 1}`, value: routeLine(route) });
      }
    }
    rows.push({ label: '默认路由', value: defaultRouteText(network) });
    return rows;
  }

  // Own overlay address WITH the prefix the core assigned (network.prefix);
  // the legacy bare address is the fallback and is marked as prefix-less.
  private networkPrefixText(network: DetailNetworkView): string {
    if (typeof network.prefix === 'string' && network.prefix.length > 0) {
      return network.prefix;
    }
    const legacy: string = this.legacyAddressText();
    if (legacy.length > 0) {
      return `${legacy}（核心未提供前缀）`;
    }
    return UNKNOWN_CORE;
  }

  // S3 (IPv6 overlay): the own v6 overlay address with the prefix the core
  // assigned, or '' when it published none (the row is then not rendered).
  private networkPrefixV6Text(network: DetailNetworkView): string {
    return typeof network.prefix_v6 === 'string' ? network.prefix_v6 : '';
  }

  private legacyAddressText(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null || status.address === undefined || status.address === null ||
      status.address.length === 0) {
      return '';
    }
    return status.address;
  }

  private ownFqdnText(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null || status.fqdn === undefined || status.fqdn === null ||
      status.fqdn.length === 0) {
      return '未知';
    }
    return status.fqdn;
  }

  private trafficFields(): DetailField[] {
    const rows: DetailField[] = [];
    const traffic: DetailTrafficView | null = this.trafficView();
    if (traffic === null) {
      rows.push({ label: '流量统计', value: '未知（核心未上报 wg 计数）' });
      return rows;
    }
    rows.push({
      label: '发送（加密后）',
      value: `${byteText(traffic.tx_bytes)} · ${packetsText(traffic.tx_packets)}`
    });
    rows.push({
      label: '接收（交付 TUN）',
      value: `${byteText(traffic.rx_bytes_to_tun)} · ${packetsText(traffic.rx_packets)}`
    });
    rows.push({ label: '无路由丢弃', value: packetsText(traffic.dropped_no_route) });
    rows.push({ label: '解密失败', value: packetsText(traffic.decrypt_errors) });
    rows.push({
      label: '说明',
      value: '计数器为累计值（自设备启动以来）；发送为加密后的传输字节，接收为交付 TUN 的明文字节'
    });
    return rows;
  }

  private relayFields(): DetailField[] {
    const rows: DetailField[] = [];
    const status: PublishedStatus | null = this.published;
    if (status === null) {
      rows.push({ label: '中继', value: '未知（VPN 未运行）' });
      return rows;
    }
    const relay: DetailRelayView | null = this.relayView();
    if (relay === null) {
      rows.push({ label: '中继', value: '未知（状态文档无中继段）' });
      if (status.relay_state !== undefined && status.relay_state !== null) {
        rows.push({ label: '中继状态', value: relayStateText(status.relay_state) });
      }
      return rows;
    }
    rows.push({ label: '中继开关', value: relay.enabled === true ? '已启用' : '未启用' });
    rows.push({ label: '中继状态', value: relayStateText(relay.state) });
    rows.push({
      label: '当前中继地址',
      value: typeof relay.current_url === 'string' && relay.current_url.length > 0
        ? relay.current_url : '未知（尚未建立中继会话）'
    });
    rows.push({
      label: '已配置地址',
      value: relay.urls !== undefined && relay.urls !== null && relay.urls.length > 0
        ? relay.urls.join('、') : '无'
    });
    rows.push({
      label: '中继重连',
      value: typeof relay.reconnects === 'number' ? `${relay.reconnects}` : UNKNOWN_DOC
    });
    rows.push({
      label: '中继流量',
      value: typeof relay.transport_bytes === 'number'
        ? byteText(relay.transport_bytes) : UNKNOWN_DOC
    });
    rows.push({ label: '中继令牌', value: relay.token_valid === true ? '有效' : '无效或未知' });
    rows.push({
      label: '中继最近错误',
      value: typeof relay.last_error_class === 'string' && relay.last_error_class.length > 0
        ? relay.last_error_class : '无'
    });
    rows.push({
      label: '说明',
      value: '当前中继地址是本机中继会话的地址；各对端自己实际附着的中继通道地址，' +
        '见各对端的「中继通道地址」行'
    });
    return rows;
  }

  private peerFields(): DetailField[] {
    const rows: DetailField[] = [];
    if (this.published === null) {
      rows.push({ label: '对端', value: '未知（VPN 未运行）' });
      return rows;
    }
    const list: UiPeerEntry[] = this.peersList();
    if (list.length === 0) {
      rows.push({ label: '对端', value: '无（管理端未下发对端列表）' });
      return rows;
    }
    for (let i = 0; i < list.length; i++) {
      rows.push({ label: `${i + 1}. ${list[i].name}`, value: peerBlockText(list[i]) });
      // 2026-10-08: the ICE detail gets its OWN per-peer block row (the WG
      // block above keeps its exact content) — candidate paths only; the note
      // under this section states that the WG rows stay the actual bearer.
      rows.push({
        label: `${i + 1}. ${list[i].name} · ICE`,
        value: peerIceBlockText(list[i])
      });
    }
    return rows;
  }

  // ---- section summaries (the collapsed header still reports live state) ----

  private overviewSummary(): string {
    const status: PublishedStatus | null = this.published;
    if (status === null) {
      return this.stateText();
    }
    return `${this.stateText()} · 信号${status.signal_registered ? '已连接' : '未连接'}`;
  }

  private networkSummary(): string {
    const network: DetailNetworkView | null = this.networkView();
    if (network === null) {
      return this.legacyAddressText().length > 0 ? this.legacyAddressText() : '未知';
    }
    return this.networkPrefixText(network);
  }

  private trafficSummary(): string {
    const traffic: DetailTrafficView | null = this.trafficView();
    if (traffic === null) {
      return '未知';
    }
    return `发 ${formatBytes(traffic.tx_bytes)} / 收 ${formatBytes(traffic.rx_bytes_to_tun)}`;
  }

  private relaySummary(): string {
    const relay: DetailRelayView | null = this.relayView();
    if (relay === null) {
      const status: PublishedStatus | null = this.published;
      if (status !== null && status.relay_state !== undefined && status.relay_state !== null) {
        return relayStateText(status.relay_state);
      }
      return '未知';
    }
    if (relay.enabled !== true) {
      return '未启用';
    }
    return typeof relay.current_url === 'string' && relay.current_url.length > 0
      ? relay.current_url : relayStateText(relay.state);
  }

  private peersSummary(): string {
    return `${onlinePeerCount(this.peersList())}/${this.peersList().length} 已连接`;
  }

  // Live view of the drilled-down peer: re-read from the polled peers[] by
  // public key so the detail page keeps up with the status document; the
  // tapped snapshot is the fallback once the peer left the map.
  private selectedPeerLive(): UiPeerEntry | null {
    const selected: UiPeerEntry | null = this.selectedPeer;
    if (selected === null) {
      return null;
    }
    const list: UiPeerEntry[] = this.peersList();
    for (let i = 0; i < list.length; i++) {
      if (list[i].pub_key === selected.pub_key) {
        return list[i];
      }
    }
    return selected;
  }

  private selectedPeerName(): string {
    const peer: UiPeerEntry | null = this.selectedPeerLive();
    return peer !== null ? peer.name : '';
  }

  /**
   * 0.0.40 (I5) §3: is THIS list row the peer whose detail is open? Identity is the
   * public key (the same field selectedPeerLive uses to re-read the live row), and
   * the answer feeds both the row's selected treatment and its ForEach key — see
   * peerRow's own comment and NetBirdUiModel.peerRowKey's second parameter.
   */
  private peerRowSelected(peer: UiPeerEntry): boolean {
    const selected: UiPeerEntry | null = this.selectedPeer;
    return selected !== null && selected.pub_key === peer.pub_key;
  }

  /**
   * 0.0.41 (I6) §2: is the pointer over THIS row? Identity is again the public key,
   * and the answer feeds the row's hover tint ONLY — never the 3 vp marker and
   * never nb_row_selected_background, which peerRowSelected() owns exclusively. A
   * selected row is never re-tinted by hover: the row's background asks the
   * selection first (see peerRow's .backgroundColor).
   */
  private peerRowHovered(peer: UiPeerEntry): boolean {
    return this.hoveredPeerKey.length > 0 && this.hoveredPeerKey === peer.pub_key;
  }

  /**
   * 0.0.53 — is the KEYBOARD on THIS row? The focus counterpart of peerRowHovered,
   * same identity (public key). It paints the same "you are here" surface the
   * selected row uses, and NOTHING else: the 3 vp marker stays bound to the selection
   * alone (a focus is not a selection), so a focused row is told apart from the
   * selected one by the marker. Hover keeps its own, weaker tint.
   */
  private peerRowFocused(peer: UiPeerEntry): boolean {
    return this.focusedPeerKey.length > 0 && this.focusedPeerKey === peer.pub_key;
  }

  /**
   * 0.0.43 (I8) §3: does THIS list row render the copy SLOT at all? This is the
   * TIER question only (peerRowCopyVisible, a pure function of the window), and it
   * is the `if` the row uses — deliberately NOT the pointer state. The slot has to
   * exist for every row of the tier, because the framework only keeps the place of
   * a HIDDEN node (Visibility.Hidden); a node that is not created shortens the row,
   * and the 0.0.43 device frame measured exactly that: the hovered and the selected
   * row were 74 vp tall against their neighbours' 64 (96 px vs 83 px pitch), so a
   * pointer entering a row pushed every row below it down.
   */
  private peerRowCopySlotVisible(): boolean {
    return peerRowCopyVisible(this.widthVp);
  }

  /**
   * 0.0.43 (I8) §3: is THIS row's copy icon VISIBLE? The pointer's answer, and only
   * that: the row's observed hover OR its selection — never a field of the peer,
   * which is what keeps the copy icon OUT of peerRowKey (a key input that changed
   * with the pointer would rebuild both rows on every pointer move, the 0.0.35
   * defect's other direction). It goes into the component's `visible` @Prop, i.e.
   * Visibility.Hidden, so the reserved slot keeps its geometry either way.
   */
  private peerRowCopyIconVisible(peer: UiPeerEntry): boolean {
    return this.peerRowHovered(peer) || this.peerRowSelected(peer);
  }

  /**
   * 0.0.43 (I8) §3 — THE copy path. ONE writer for every surface (the list rows, the
   * peer detail and the rail's identity rows all call this), so the confirmation and
   * the fail-soft policy exist once:
   *
   *   * the write itself is NetBirdClipboard.writeClipboardText (public
   *     @ohos.pasteboard API, no ACL — see that module's d.ts citations);
   *   * the confirmation is a Toast (已复制), the same transient channel the page's
   *     other one-shot notices use. It carries NO value: the clipboard is the
   *     channel for the string, and a toast that echoed an address would be noise.
   *   * a refusal (an empty string, or a platform error like 27787278 "replication
   *     is prohibited") is WARN-logged and swallowed. A copy is an affordance on a
   *     row whose real job is to show a peer; an error dialog over it would be worse
   *     than the missing confirmation.
   */
  private copyToClipboard(value: string): void {
    if (value.length === 0) {
      return;
    }
    try {
      writeClipboardText(value);
      this.getUIContext().getPromptAction().showToast({
        message: COPY_DONE_TEXT, duration: COPY_TOAST_MS
      });
      // The VALUE never enters the log — only how long it was.
      hilog.info(DOMAIN, TAG, 'UI_COPY|bundle=%{public}s|length=%{public}d',
        BUNDLE_NAME, value.length);
    } catch (error) {
      hilog.warn(DOMAIN, TAG, 'UI_COPY_REJECTED|bundle=%{public}s|code=%{public}s',
        BUNDLE_NAME, String((error as BusinessFailure).code ?? 'none'));
    }
  }

  // 主题 (2026-10-09): the three-state peer status mapped to the SHARED
  // base/dark color resources. NetBirdUiModel stays a pure Node-loadable module
  // and keeps its own literal hex for the same three states (its host selfcheck
  // pins them); the page is where a $r resource can exist, so the status token
  // is translated to a resource HERE rather than teaching the model about ArkUI.
  private peerStatusResource(status: string): ResourceColor {
    if (status === 'connected') {
      return $r('app.color.nb_status_success');
    }
    if (status === 'idle') {
      return $r('app.color.nb_text_muted');
    }
    return $r('app.color.nb_border');
  }

  private selectedPeerColor(): ResourceColor {
    const peer: UiPeerEntry | null = this.selectedPeerLive();
    return peer !== null
      ? this.peerStatusResource(peer.status)
      : $r('app.color.nb_text_muted');
  }

  private selectedPeerFields(): DetailField[] {
    const rows: DetailField[] = [];
    const peer: UiPeerEntry | null = this.selectedPeerLive();
    if (peer === null) {
      return rows;
    }
    rows.push({
      label: '域名',
      value: peer.fqdn !== null && peer.fqdn.length > 0 ? peer.fqdn : '未知'
    });
    rows.push({ label: 'NetBird IP', value: peer.ip.length > 0 ? peer.ip : '未知' });
    rows.push({ label: '状态', value: peerStatusDetailText(peer) });
    // 0.0.38 (I3) B: 连接方式 is a DEFAULT row, so the no-session case reads as
    // plain Chinese (未连接) instead of the diagnostic phrasing; the full
    // three-way 承载 semantics stay in the collapsed section.
    rows.push({
      label: '连接方式',
      value: peer.online ? connectionLabel(peer.connection) : '未连接'
    });
    rows.push({ label: '最近握手', value: lastHandshakeText(peer.last_handshake_s) });
    // 0.0.38 (I3) B/jargon pass: 发送（明文）/ 接收（明文） are the DEFAULT rows, so
    // they carry plain labels; the accounting distinction they rest on (plaintext
    // inner-IP payload vs the encapsulated wire bytes of 流量统计) moved into the
    // collapsed 高级信息 section, where the same fact is stated in full.
    rows.push({ label: '发送', value: peerPayloadBytesText(peer, true) });
    rows.push({ label: '接收', value: peerPayloadBytesText(peer, false) });
    rows.push({
      label: '对端端点',
      value: peer.endpoint.length > 0 ? peer.endpoint : UNKNOWN_CORE
    });
    rows.push({
      label: '本机出口',
      value: peer.egress_local.length > 0 ? peer.egress_local : UNKNOWN_CORE
    });
    rows.push({
      label: '对端网络',
      value: peer.allowed_ips.length > 0 ? peer.allowed_ips.join('、') : UNKNOWN_CORE
    });
    rows.push({ label: '承载', value: peerCarrierText(peer) });
    rows.push({ label: '中继通道地址', value: peerRelayText(peer) });
    // 2026-10-08 per-peer ICE 明细: candidate path only — the actual bearer
    // stays the 连接方式 / 承载 / 中继通道地址 rows above.
    // 0.0.39 (I4) P1.7: the ICE 说明 row is gone as a ROW — its text renders as
    // the 14 vp caption under the ICE group (the review: "说明 demoted to a 14 vp
    // caption under the group, not a row"), which is the same treatment the two
    // accounting caveats get.
    const ice: UiPeerIceDetail | undefined = peer.ice;
    if (ice === undefined || ice === null) {
      rows.push({ label: 'ICE', value: '未知（核心未上报该对端的 ICE 详情）' });
    } else {
      rows.push({ label: 'ICE 状态', value: iceStateText(ice.state) });
      rows.push({ label: 'ICE 角色', value: iceRoleText(ice.controlling) });
      rows.push({ label: 'ICE 本端', value: iceEndpointText(ice.selected_local, ice) });
      rows.push({ label: 'ICE 对端', value: iceEndpointText(ice.selected_remote, ice) });
      rows.push({ label: 'ICE 可达性', value: iceReachText(ice) });
      rows.push({ label: 'ICE 最近错误', value: iceErrorText(ice) });
    }
    rows.push({
      label: '本机中继会话',
      value: this.relayUrlText().length > 0
        ? this.relayUrlText() : '无（本机未建立中继会话）'
    });
    rows.push({ label: '公钥', value: peer.pub_key });
    return rows;
  }

  // 0.0.39 (I4) P1.7: the detail pane's FOUR sections, from ONE row source. The
  // split itself is the pure classifier (peerDetailSectionOf), so "which rows are
  // on screen unasked" is asserted on the host rather than eyeballed, and the four
  // sections can never drift into four hand-kept lists.
  private peerDetailSectionFields(section: string): DetailField[] {
    const all: DetailField[] = this.selectedPeerFields();
    const title: string = this.selectedPeerName();
    const rows: DetailField[] = [];
    for (let i = 0; i < all.length; i++) {
      const field: DetailField = all[i];
      if (peerDetailSectionOf(field.label) !== section) {
        continue;
      }
      // The review's duplicate rule: the card's title IS the display name, so a
      // 域名 row carrying the same string only repeats it.
      if (field.label === '域名' && peerFqdnDuplicatesTitle(title, field.value)) {
        continue;
      }
      rows.push(field);
    }
    return rows;
  }

  private stateText(): string {
    const state: string = this.published !== null ? this.published.state : '';
    // 已连接 requires the core state connected AND the own overlay IP (the
    // network map arrived) AND the vpn-tun interface actually existing
    // (roam-1005-0014: the interface was removed while the core kept
    // self-reporting connected); every other report — including a recorded
    // connect failure — renders the OFFICIAL label for that state (see
    // NetBirdUiModel.homeStateText). The failure itself is the message, not a
    // state: it rides the error line and the toast (upstream: a Toast with the
    // engine's own text, MainActivity.java:1030-1036).
    const hasOverlayIp: boolean = this.published !== null &&
      this.published.address !== undefined && this.published.address !== null &&
      this.published.address.length > 0;
    const ifacePresent: boolean = this.published === null ||
      this.published.iface_present !== false;
    const text: string = homeStateText(state,
      this.pendingActionTarget === PENDING_TARGET_CONNECTED, this.stopSent,
      hasOverlayIp, ifacePresent, this.loginRequired());
    // 0.0.59 (PC 2026-11-12 capture): the core can hold `connected` for hours
    // while every peer is offline (signal never re-registered; the watchdog's
    // 5 min escalation may also be spent). The page must not claim a working
    // tunnel then: keep the official 已连接 label but mark the PEER side as
    // recovering. Only a KNOWN non-empty peer list can say this — absent or []
    // peers is "unknown", never a guess, and there is deliberately no debounce.
    const peers: UiPeerEntry[] | undefined = this.published !== null ? this.published.peers : undefined;
    if (text === '已连接' && peers !== undefined && peers !== null && peers.length > 0 &&
      peers.every((p: UiPeerEntry): boolean => !p.online)) {
      return '已连接（对端恢复中…）';
    }
    return text;
  }

  // upstream's sticky `loginRequired` flag (HomeFragment.java:114, :873-883):
  // "Login required" replaces the Disconnected label, because a plain 未连接 would
  // suggest that a reconnect is all that is needed. Our carrier for it is the SAME
  // class token the extension persists when the core reports the login verdict
  // (NetBirdVpnExtensionAbility credentialFailure = NEEDS_LOGIN_CLASS), so the
  // official state set speaks the core's own `needs-login` class — not the
  // pre-integration shell-side `account-login-required` string, which the core
  // never emits.
  private loginRequired(): boolean {
    return this.connectFailureClass === NEEDS_LOGIN_CLASS;
  }

  // The FULLY connected gate (B.2): core state connected + own overlay IP +
  // interface listed. While this holds, the core's last_error is HISTORY
  // (it never self-clears — the device log carried lastError=network through
  // a healthy connected phase), so the red error line is suppressed.
  private fullyConnected(): boolean {
    return this.published !== null && this.published.state === 'connected' &&
      this.published.address !== undefined && this.published.address !== null &&
      this.published.address.length > 0 && this.published.iface_present !== false;
  }

  // Home-card row values (roam-1005-0014 B.1): these MUST be method calls on
  // observed state evaluated at the Text node — the previous fieldRow(...)
  // @Builder calls passed BY-VALUE expression arguments, which ArkUI never
  // re-renders on state change, so the rows froze at their mount-time '—'/'0/0'
  // values while the status text kept updating (the device symptom:
  // 已连接 + NetBird IP — + 对端 0/0).
  private homeAddressText(): string {
    return this.published !== null && this.published.address !== undefined &&
      this.published.address !== null ? this.published.address : '';
  }

  // S3 (IPv6 overlay): the same identity anchor for the v6 side. '' = no v6
  // overlay address was published, so the rail renders no IPv6 row.
  private homeAddressV6Text(): string {
    const network: DetailNetworkView | null = this.networkView();
    return network !== null ? this.networkPrefixV6Text(network) : '';
  }

  private homeFqdnText(): string {
    return this.published !== null && this.published.fqdn !== undefined &&
      this.published.fqdn !== null ? this.published.fqdn : '';
  }

  private homePeersText(): string {
    return `${onlinePeerCount(this.peersList())}/${this.peersList().length} 已连接`;
  }

  // ---- 0.0.38 (I3) A: the 连接概览 pane's live values -------------------------
  // Every number below is read from the SAME polled document the rest of the page
  // renders (no new reader, no new core field), and the row SET is decided by the
  // pure overviewRowKeys policy — a fact the document did not carry produces NO
  // row rather than a row saying 未知.

  /** 直连: a live transport to this peer that runs directly (not via a relay). */
  private overviewDirectCount(): number {
    const list: UiPeerEntry[] = this.peersList();
    let count: number = 0;
    for (let i = 0; i < list.length; i++) {
      if (list[i].online && list[i].connection === 'direct') {
        count++;
      }
    }
    return count;
  }

  /** 中继: a live transport to this peer whose bearer is the relay. */
  private overviewRelayCount(): number {
    const list: UiPeerEntry[] = this.peersList();
    let count: number = 0;
    for (let i = 0; i < list.length; i++) {
      if (list[i].online && list[i].connection === 'relay') {
        count++;
      }
    }
    return count;
  }

  /**
   * 离线: management's own verdict (the peer's status token), NOT "everything that
   * is not connected" — 空闲 is a separate, honest state and is deliberately not
   * folded into 离线 (the same three-state reading the peer list renders).
   */
  private overviewOfflineCount(): number {
    const list: UiPeerEntry[] = this.peersList();
    let count: number = 0;
    for (let i = 0; i < list.length; i++) {
      if (list[i].status === 'offline') {
        count++;
      }
    }
    return count;
  }

  /**
   * 0.0.40 (I5) §1: the rail's traffic COUNTER text — `formatBytes` only, no
   * bracketed byte count. `byteText` (size + exact bytes) is still what the 详细状态
   * page and the peer detail render, where the reconciliation numbers belong; on the
   * rail the bracket was ~2/3 of the string's width and the reason the line
   * ellipsised. '' when the document carried no wg section.
   */
  private railTrafficText(sent: boolean): string {
    const traffic: DetailTrafficView | null = this.trafficView();
    if (traffic === null) {
      return '';
    }
    return formatBytes(sent ? traffic.tx_bytes : traffic.rx_bytes_to_tun);
  }

  /**
   * 0.0.40 (I5) §1: does the rail render the traffic row at all? The pure policy
   * over the two counters (railTrafficVisible) — the row does not exist unless one
   * of them is above zero, so a disconnected rail has no "0 B" line to explain and
   * a connected one never shows a zero-only pair.
   */
  private railTrafficRowVisible(): boolean {
    const traffic: DetailTrafficView | null = this.trafficView();
    if (traffic === null) {
      return false;
    }
    return railTrafficVisible(traffic.tx_bytes, traffic.rx_bytes_to_tun);
  }

  private overviewFacts(): OverviewFacts {
    const facts: OverviewFacts = {
      hasAddress: this.homeAddressText().length > 0,
      hasFqdn: this.homeFqdnText().length > 0,
      peerCount: this.peersList().length,
      offlineCount: this.overviewOfflineCount(),
      hasRelayInUse: this.relayUrlText().length > 0,
      hasError: this.lastErrorLine().length > 0
    };
    return facts;
  }

  /** The 连接概览 keys the CURRENT document supports, in the policy's order. */
  private overviewRowKeys(): string[] {
    return overviewRowKeys(this.overviewFacts());
  }

  /** Does the pane render this key at all? (the policy, asked at each block) */
  private overviewHas(key: string): boolean {
    return this.overviewRowKeys().indexOf(key) >= 0;
  }

  /**
   * The offline peers the pane lists: management's OWN verdict (`status`), in the
   * document's order, capped at OVERVIEW_OFFLINE_MAX_ROWS. 空闲 is deliberately
   * NOT folded in — it is a different, honest state (the same three-state reading
   * the peer list renders).
   */
  private overviewOfflinePeers(): UiPeerEntry[] {
    const list: UiPeerEntry[] = this.peersList();
    const rows: UiPeerEntry[] = [];
    for (let i = 0; i < list.length; i++) {
      if (list[i].status === 'offline') {
        rows.push(list[i]);
        if (rows.length >= OVERVIEW_OFFLINE_MAX_ROWS) {
          break;
        }
      }
    }
    return rows;
  }

  // 主题 (2026-10-09): the home status verdict's colour, from the shared
  // base/dark resources. The ResourceColor return type follows .fontColor /
  // Circle().fill (both ResourceColor) — a `string` return could not carry a
  // resource reference without a type error.
  private stateColor(): ResourceColor {
    const text: string = this.stateText();
    if (text === '已连接') {
      return $r('app.color.nb_status_success');
    }
    if (text === '连接中…' || text === '正在断开…') {
      return $r('app.color.nb_status_warning');
    }
    if (text === '需要登录') {
      return $r('app.color.nb_status_error');
    }
    return $r('app.color.nb_text_secondary');
  }

  private toggleOn(): boolean {
    return this.published !== null && vpnActiveState(this.published.state);
  }

  private toggleLabel(): string {
    if (this.stopSent) {
      return '正在断开…';
    }
    if (this.toggleOn()) {
      return '断开';
    }
    return this.transitionPainted ? '连接中…' : '连接';
  }

  // 0.0.39 (I4) P0.1: the disc's FILL is `nb_primary` at the call site (buttons
  // are buttons, review §4.3) and its STATE ring is `stateColor()` — so the old
  // toggleColor() (success / neutral / primary by state) retired with the lamp it
  // existed for. The busy state is still legible: 连接中… / 正在断开… are exactly
  // the states stateColor() paints warning, the label spells the transition out,
  // and the disc is disabled for its duration (toggleEnabled).

  // 2026-10-12 upstream tap handling (HomeFragment.java:403-436, :550-556): while a
  // transition is painted the toggle is DISABLED, and 2000 ms into it the toggle
  // re-enables (setToggle(..., canForceCancel, …)) so a stuck transition can still
  // be aborted by the user; once the engine settles, the toggle is always enabled.
  private toggleEnabled(): boolean {
    if (!this.configured) {
      return false;
    }
    if (this.transitionPainted) {
      return this.forceCancelOpen;
    }
    return true;
  }

  private lastErrorLine(): string {
    if (this.actionError.length > 0) {
      return this.actionError;
    }
    // 2026-10-06 登录失败可见性: a recorded terminal failure carries its own
    // Chinese reason — it beats the generic disconnect notice (and there is
    // no live document to read a class from).
    if (this.published === null) {
      // 2026-10-12: the core's needs-login class (upstream StatusNeedsLogin —
      // the management server refused this peer, its session expired or it is
      // not registered). The official label is the whole message.
      if (this.connectFailureClass === NEEDS_LOGIN_CLASS) {
        return NEEDS_LOGIN_TEXT;
      }
      if (this.connectFailureClass.length > 0) {
        return connectFailureText(this.connectFailureClass);
      }
      // A vanished document after an active state: the reconnect notice (the
      // extension fail-closed or died mid-connection).
      return this.disconnectNotice;
    }
    // B.2: while fully connected the core's last_error is a HISTORICAL
    // record (it does not self-clear) — showing it as a live red line was
    // the "已连接 + 网络不可用红字" device symptom. Only a NOT-fully-connected
    // card may surface it.
    if (this.fullyConnected()) {
      return '';
    }
    const errorClass: string = this.published.last_error_class !== undefined &&
      this.published.last_error_class !== null ? this.published.last_error_class : 'none';
    return lastErrorText(errorClass);
  }

  // ---- first-run setup / login card (settings tab) -------------------------
  // configured = device config parses with a management URL AND the
  // setup-key file exists (both under the shared filesDir); anything else
  // shows the first-run form. The --ps channel keeps working on the same
  // files — whichever wrote last wins, the reader never changes.
  private refreshSetupState(): void {
    const filesDir: string = getContext(this).filesDir;
    let url: string = '';
    try {
      const configPath: string = `${filesDir}/${SETUP_CONFIG_FILE}`;
      if (fs.accessSync(configPath)) {
        url = readStoredManagementUrl(fs.readTextSync(configPath));
      }
    } catch (error) {
      url = '';
    }
    let keyStored: boolean = false;
    try {
      keyStored = fs.accessSync(`${filesDir}/${SETUP_KEY_FILE}`);
    } catch (error) {
      keyStored = false;
    }
    let storedMode: string = ACCOUNT_MODE_SETUP_KEY;
    try {
      const modePath: string = `${filesDir}/${ACCOUNT_MODE_FILE_NAME}`;
      if (fs.accessSync(modePath)) {
        storedMode = parseAuthMode(fs.readTextSync(modePath));
      }
    } catch (error) {
      storedMode = ACCOUNT_MODE_SETUP_KEY;
    }
    // 2026-10-12: account mode has NO credential document any more — upstream
    // stores no token (client/internal/profilemanager/config.go:62-135). What
    // makes an account session "configured" is the device config (management
    // URL + WireGuard identity) plus the account marker; whether the peer still
    // has to log in is a SERVER verdict, reported as 需要登录.
    this.authMode = storedMode;
    this.configured = storedMode === ACCOUNT_MODE_ACCOUNT
      ? url.length > 0 : url.length > 0 && keyStored;
    this.configuredUrl = url;
    this.keyStored = keyStored;
  }

  // Save the form: validate (Chinese, human-readable errors), then write the
  // two credential files in the EntryAbility.writeFile shape. Only the file
  // name + UTF-8 byte count are ever logged — never the setup key nor the
  // private key.
  private saveSetup(): void {
    if (this.accountModeSwitchBlocked()) {
      this.formError = '断开 VPN 后可更改配置';
      return;
    }
    if (this.authMode !== ACCOUNT_MODE_SETUP_KEY) {
      return;
    }
    const urlCheck: UrlCheck = checkManagementUrl(this.urlInput);
    const keyCheck: KeyCheck = checkSetupKey(this.keyInput);
    this.formError = !urlCheck.ok ? urlCheck.error : (!keyCheck.ok ? keyCheck.error : '');
    this.formHint = urlCheck.ok && keyCheck.ok ? keyCheck.hint : '';
    if (!urlCheck.ok || !keyCheck.ok) {
      return;
    }
    const privateKey: string = this.devicePrivateKey();
    if (privateKey.length === 0) {
      this.formError = '生成设备私钥失败，请重试';
      return;
    }
    const configText: string = buildDeviceConfigJson(urlCheck.url, privateKey,
      this.deviceRelayEnabled());
    const keyText: string = buildSetupKeyFileText(this.keyInput);
    if (!this.writeSetupFile(SETUP_CONFIG_FILE, configText) ||
      !this.writeSetupFile(SETUP_KEY_FILE, keyText) ||
      !this.writeSetupFile(ACCOUNT_MODE_FILE_NAME, `${ACCOUNT_MODE_SETUP_KEY}\n`)) {
      this.formError = '保存失败，请重试';
      return;
    }
    // Drop the secret from UI state as soon as it is on disk.
    this.keyInput = '';
    this.showSetupForm = false;
    this.refreshSetupState();
    this.formHint = '配置已保存，正在连接 VPN。';
    this.requestStart();
  }

  private beginConfigurationEdit(): void {
    if (this.accountModeSwitchBlocked()) {
      return;
    }
    this.urlInput = this.configuredUrl;
    this.keyInput = '';
    this.formError = '';
    this.formHint = '';
    this.accountLoginError = '';
    this.showSetupForm = true;
  }

  private cancelConfigurationEdit(): void {
    if (!this.configured || this.accountLoginCommitting) {
      return;
    }
    this.cancelAccountLogin(false);
    this.refreshSetupState();
    this.urlInput = this.configuredUrl;
    this.keyInput = '';
    this.formError = '';
    this.formHint = '';
    this.accountLoginError = '';
    this.showSetupForm = false;
  }

  private selectAuthMode(mode: string): void {
    if (this.accountModeSwitchBlocked() || this.accountLoginBusy) {
      return;
    }
    this.authMode = mode;
    this.keyInput = '';
    this.formError = '';
    this.formHint = '';
    this.accountLoginError = '';
  }

  private accountModeSwitchBlocked(): boolean {
    return this.requestSent || (this.published !== null && vpnActiveState(this.published.state));
  }

  // 2026-10-12: the account store is gone, so the 0.0.22 secure-storage
  // diagnostics went with it. What remains are the stable reason tokens the
  // login action (NetBirdAccountLogin) reports: discovery / crypto /
  // management-login failures.
  private accountLoginErrorText(error: Error | string): string {
    const reason: string = typeof error === 'string' ? error : error.message;
    if (reason === 'cancelled') { return ''; }
    if (reason === 'discovery_unavailable' || reason === 'login_unavailable') {
      return '账户登录暂不可用，请更新应用后重试。';
    }
    if (reason === 'discovery_timeout' || reason === 'login_timeout') {
      return '连接管理服务器超时，请检查网络后重试。';
    }
    if (reason === 'network-error') { return '网络不可用或服务器无法访问，请检查网络后重试。'; }
    // the management server did not accept this account: the same
    // 「需要登录」 the connect path reports — the account is not logged in.
    if (reason === 'needs-login') { return NEEDS_LOGIN_TEXT; }
    return '账户登录失败，请重试。';
  }

  // 2026-10-13: the 账户登录 button's entry — the ordinary login/registration
  // flow (Setup-Key users never come here).
  private async beginAccountLogin(): Promise<void> {
    if (this.accountLoginBusy || this.accountModeSwitchBlocked()) {
      if (this.accountModeSwitchBlocked()) {
        this.accountLoginError = '断开 VPN 后可切换登录方式';
      }
      return;
    }
    const urlCheck: UrlCheck = checkManagementUrl(this.urlInput);
    if (!urlCheck.ok) {
      this.formError = urlCheck.error;
      return;
    }
    await this.openAccountLogin(ACCOUNT_INTENT_SETUP, urlCheck.url, false);
  }

  // The ONE ArkWeb PKCE surface opener, shared by all three intents (upstream
  // runs the same `runOAuthFlow` for the login, the engine's login-required
  // start and the extend: client/android/login.go:216-232). Only the discovery's
  // SessionExtend flag differs, and `targetUrl` is captured HERE so an in-flight
  // flow cannot be retargeted by the form behind it.
  private async openAccountLogin(intent: string, targetUrl: string,
    sessionExtend: boolean): Promise<void> {
    if (this.accountLoginBusy) {
      return;
    }
    const urlCheck: UrlCheck = checkManagementUrl(targetUrl);
    if (!urlCheck.ok) {
      this.reportAccountLoginFailure(intent, 'invalid_input');
      return;
    }
    this.accountLoginIntent = intent;
    this.accountLoginTargetUrl = urlCheck.url;
    this.accountLoginError = '';
    if (intent === ACCOUNT_INTENT_SETUP) {
      this.formError = '';
      this.formHint = '';
    }
    this.accountLoginBusy = true;
    const generation: number = ++this.accountLoginGeneration;
    try {
      const caPem: string = readPackagedCaRootsPem(getContext(this).resourceManager);
      const prepared: PreparedAccountLogin =
        await this.accountLoginController.begin(urlCheck.url, caPem, sessionExtend);
      if (generation !== this.accountLoginGeneration) {
        return;
      }
      this.accountAuthorizeUrl = prepared.authorizeUrl;
      this.accountExpectedState = prepared.expectedState;
      this.accountRedirectUri = prepared.redirectUri;
      this.accountLoginOpen = true;
    } catch (error) {
      if (generation === this.accountLoginGeneration) {
        this.reportAccountLoginFailure(intent, error instanceof Error ? error : 'login_failed');
      }
    } finally {
      if (generation === this.accountLoginGeneration) {
        this.accountLoginBusy = false;
      }
    }
  }

  // A failure BEFORE the SSO surface exists has no single home: the setup form
  // owns its own error line, the connect intent owns the home card's error line
  // and the extend owns upstream's toast (the row itself is the persistent
  // channel). All three render the SAME stable-token sentences.
  private reportAccountLoginFailure(intent: string, error: Error | string): void {
    const reason: string = typeof error === 'string' ? error : error.message;
    if (intent === ACCOUNT_INTENT_EXTEND) {
      this.toastSessionExtend(sessionExtendFailureText(reason));
      return;
    }
    const text: string = this.accountLoginErrorText(reason);
    if (intent === ACCOUNT_INTENT_CONNECT) {
      this.actionError = text;
      return;
    }
    this.accountLoginError = text;
  }

  private async finishAccountLogin(code: string): Promise<void> {
    if (this.accountLoginBusy || this.accountModeSwitchBlocked()) {
      this.cancelAccountLogin(true);
      return;
    }
    const generation: number = this.accountLoginGeneration;
    this.accountLoginBusy = true;
    this.accountLoginOpen = false;
    try {
      // The device identity and the management URL the extension will dial:
      // the login action registers EXACTLY this peer (and with the packaged
      // trust roots the extension uses for https).
      const privateKey: string = this.devicePrivateKey();
      if (privateKey.length === 0) {
        throw new Error('device_key_unavailable');
      }
      const caPem: string = readPackagedCaRootsPem(getContext(this).resourceManager);
      const device: DeviceConfigFile = {
        management_url: this.accountManagementUrl(),
        private_key: privateKey,
        ca_pem: caPem,
        relay_enabled: this.deviceRelayEnabled(),
        netbird_version: this.peerVersionName(),
        os_version: this.peerOsVersion(),
        // S4 certificate posture: the app-private directory the enterprise
        // delivers the posture PEM chain + PKCS#8 key to (shared filesDir, so
        // the VPE start leg names the SAME directory). The shell never creates
        // it; a missing/empty directory is the core's "no candidate" case.
        cert_store_dir: `${getContext(this).filesDir}/netbird-cert-store`
      };
      const connectorConfig: string = buildConnectorConfigJson(device, false, null);
      this.accountLoginCommitting = true;
      // The login action: exchange the code, register the peer with the JWT
      // through the core, and keep NOTHING token-shaped (upstream stores no
      // token). It also runs BEFORE the VPN starts, exactly like upstream's
      // `auth.login(...)` before `connectClient.Run`.
      const result: AccountLoginResult =
        await this.accountLoginController.finish(code, connectorConfig);
      if (generation !== this.accountLoginGeneration) {
        return;
      }
      const configText: string = buildDeviceConfigJson(result.managementUrl, privateKey,
        this.deviceRelayEnabled());
      if (!this.writeSetupFile(SETUP_CONFIG_FILE, configText)) {
        throw new Error('configuration_save_failed');
      }
      if (!this.writeSetupFile(ACCOUNT_MODE_FILE_NAME, `${ACCOUNT_MODE_ACCOUNT}\n`)) {
        throw new Error('mode_save_failed');
      }
      this.urlInput = result.managementUrl;
      this.showSetupForm = false;
      this.accountLoginError = '';
      this.formHint = '账户已登录，正在连接 VPN。';
      this.refreshSetupState();
      this.requestStart();
    } catch (error) {
      if (generation === this.accountLoginGeneration) {
        this.accountLoginError = this.accountLoginErrorText(error instanceof Error ? error : 'login_failed');
      }
    } finally {
      if (generation === this.accountLoginGeneration) {
        this.accountLoginBusy = false;
        this.accountLoginCommitting = false;
      }
    }
  }

  // The management URL this login targets: the checked form input when the
  // form is open, else the stored device config. '' when neither is readable
  // (the login then fails closed as invalid input).
  private accountManagementUrl(): string {
    const checked: UrlCheck = checkManagementUrl(this.urlInput);
    if (checked.ok) {
      return checked.url;
    }
    try {
      const configPath: string = `${getContext(this).filesDir}/${SETUP_CONFIG_FILE}`;
      if (fs.accessSync(configPath)) {
        return readStoredManagementUrl(fs.readTextSync(configPath));
      }
    } catch (error) {
      return '';
    }
    return '';
  }

  private cancelAccountLogin(showError: boolean): void {
    if (this.accountLoginCommitting) {
      return;
    }
    this.accountLoginGeneration++;
    this.accountLoginController.cancel();
    this.accountLoginBusy = false;
    this.accountLoginOpen = false;
    this.accountAuthorizeUrl = '';
    this.accountExpectedState = '';
    this.accountRedirectUri = '';
    if (!showError) {
      this.accountLoginError = '';
    }
  }

  // ---------------------------------------------------------------------------
  // 2026-10-13: the two NEW intents of the ONE SSO surface.
  //
  // (a) login-required connect. Upstream's connect toggle does not have a
  //     separate sign-in step: the tap requests CONNECTED and the engine start
  //     itself runs the interactive SSO, which is why the branch only clears the
  //     sticky flag (HomeFragment.java:193-200, and `onLoginRequired`
  //     :873-882 paints 需要登录). In this split the engine runs in the
  //     VPN-extension process, which has no UI surface to show an IdP page on,
  //     so the UI process runs the SAME interactive login action the 账户登录
  //     button runs and connects only once it succeeded — same JWT, same
  //     management Login/registration call, same order (login before the tunnel).
  //     Setup-Key users are untouched: their 需要登录 is answered by the core's
  //     own setup-key login inside the extension, and no account SSO applies.
  //
  // (b) session extend. Upstream `MainActivity.extendSession()`: interactive SSO
  //     with `sessionExtend=true`, then the engine's `ExtendAuthSession` — the
  //     tunnel untouched, no resync (:1068-1085, session.go:127-155). Here the
  //     management call runs in the UI process against the management endpoint
  //     the extension itself dials, with the same device identity.
  // ---------------------------------------------------------------------------

  // The ONE code callback of the ArkWeb surface: the SSO run is identical for
  // every intent, so only the commit differs.
  private async handleAccountLoginCode(code: string): Promise<void> {
    if (this.accountLoginIntent === ACCOUNT_INTENT_EXTEND) {
      await this.finishSessionExtend(code);
      return;
    }
    if (this.accountLoginIntent === ACCOUNT_INTENT_CONNECT) {
      await this.finishConnectLogin(code);
      return;
    }
    await this.finishAccountLogin(code);
  }

  // (a) The connect intent's commit: the same management login action, then the
  // connect the user asked for. NOTHING is persisted — the device config and the
  // account marker already exist (they are what makes this peer configured and
  // this branch reachable), exactly like upstream's engine start, which re-runs
  // `auth.login(...)` against the config it already has (client.go:194-215).
  private async finishConnectLogin(code: string): Promise<void> {
    if (this.accountLoginBusy) {
      this.cancelAccountLogin(true);
      return;
    }
    const generation: number = this.accountLoginGeneration;
    this.accountLoginBusy = true;
    this.accountLoginOpen = false;
    try {
      const connectorConfig: string = this.loginConnectorConfig(this.accountLoginTargetUrl);
      this.accountLoginCommitting = true;
      const result: AccountLoginResult =
        await this.accountLoginController.finish(code, connectorConfig);
      if (generation !== this.accountLoginGeneration) {
        return;
      }
      // The verdict that sent the user here is answered: the peer is registered
      // again, so this attempt starts from a clean card.
      this.actionError = '';
      this.connectFailureClass = '';
      this.connectFailureAtMs = 0;
      hilog.info(DOMAIN, TAG, 'UI_CONNECT_LOGIN_OK|bundle=%{public}s|url=%{public}s',
        BUNDLE_NAME, result.managementUrl);
      this.requestStart();
    } catch (error) {
      if (generation === this.accountLoginGeneration) {
        this.actionError = this.accountLoginErrorText(error instanceof Error ? error : 'login_failed');
      }
    } finally {
      if (generation === this.accountLoginGeneration) {
        this.accountLoginBusy = false;
        this.accountLoginCommitting = false;
      }
    }
  }

  // (b) The extend intent's commit: the fresh JWT goes to the management
  // ExtendAuthSession through the core's one-shot job and nowhere else; the
  // server's own 3-state answer is the only result. The tunnel is never touched
  // (no stop, no start, no re-login of the peer).
  private async finishSessionExtend(code: string): Promise<void> {
    if (this.accountLoginBusy) {
      this.cancelAccountLogin(true);
      return;
    }
    const generation: number = this.accountLoginGeneration;
    this.accountLoginBusy = true;
    this.accountLoginOpen = false;
    try {
      const connectorConfig: string = this.loginConnectorConfig(this.accountLoginTargetUrl);
      this.accountLoginCommitting = true;
      const result: SessionExtendResult =
        await this.accountLoginController.finishExtend(code, connectorConfig);
      if (generation !== this.accountLoginGeneration) {
        return;
      }
      // `unknown` (the reply carried no deadline) keeps the anchor the row was
      // already showing — upstream `ApplySessionDeadline`'s nil no-op.
      if (result.sessionExpiresAtS > 0) {
        this.sessionExtendAtS = result.sessionExpiresAtS;
      }
      hilog.info(DOMAIN, TAG, 'UI_SESSION_EXTEND_OK|bundle=%{public}s|expiry=%{public}s',
        BUNDLE_NAME, result.sessionExpiry);
      this.toastSessionExtend(SESSION_EXTENDED_TEXT);
    } catch (error) {
      if (generation === this.accountLoginGeneration) {
        const reason: string = error instanceof Error ? error.message : 'extend_failed';
        hilog.warn(DOMAIN, TAG, 'UI_SESSION_EXTEND_FAILED|bundle=%{public}s|reason=%{public}s',
          BUNDLE_NAME, reason);
        this.toastSessionExtend(sessionExtendFailureText(reason));
      }
    } finally {
      if (generation === this.accountLoginGeneration) {
        this.accountLoginBusy = false;
        this.accountLoginCommitting = false;
      }
    }
  }

  // The connector start config both new intents dial with: the SAME document
  // shape the extension hands to `connector_start_with_socket` and the setup
  // login action hands to `account_login_*` — management URL + this device's
  // WireGuard identity + the packaged trust roots + the relay switch. It is the
  // identity the peer is already registered under; nothing here is written to
  // disk or logged.
  private loginConnectorConfig(managementUrl: string): string {
    const privateKey: string = this.devicePrivateKey();
    if (privateKey.length === 0) {
      throw new Error('device_key_unavailable');
    }
    const caPem: string = readPackagedCaRootsPem(getContext(this).resourceManager);
    const device: DeviceConfigFile = {
      management_url: managementUrl,
      private_key: privateKey,
      ca_pem: caPem,
      relay_enabled: this.deviceRelayEnabled(),
      netbird_version: this.peerVersionName(),
      os_version: this.peerOsVersion(),
      // S4 certificate posture: the SAME app-private directory the extension's
      // start leg names (filesDir is shared by both processes).
      cert_store_dir: `${getContext(this).filesDir}/netbird-cert-store`
    };
    return buildConnectorConfigJson(device, false, null);
  }

  // The extend's two outcomes are upstream's two Toasts (MainActivity.java:
  // 1073-1086: LENGTH_SHORT "Session extended", LENGTH_LONG "Failed to extend
  // session: %s"), in the official zh-rCN wording. Fail-soft like the connect
  // toast: the state row itself is the persistent channel.
  private toastSessionExtend(message: string): void {
    if (message.length === 0) {
      return;
    }
    try {
      this.getUIContext().getPromptAction().showToast({
        message: message, duration: SESSION_TOAST_MS
      });
      hilog.info(DOMAIN, TAG, 'UI_SESSION_EXTEND_TOAST|bundle=%{public}s', BUNDLE_NAME);
    } catch (error) {
      hilog.warn(DOMAIN, TAG, 'UI_SESSION_EXTEND_TOAST_REJECTED|bundle=%{public}s|code=%{public}s',
        BUNDLE_NAME, String((error as BusinessFailure).code ?? 'none'));
    }
  }

  // 主页会话行: the deadline the row renders. Upstream has ONE writer (the
  // engine's status recorder) and one reader (the fragment field). Here the
  // connector lives in the extension process, so the published document is the
  // connector's own anchor and `sessionExtendAtS` is the server's answer to an
  // extend this page ran; the LATER of the two is shown, so a stale published
  // value can never drag the display back after a successful extend and the
  // published document takes over as soon as the connector re-anchors from the
  // server (its next SyncResponse carries sessionExpiresAt,
  // management/internals/shared/grpc/conversion.go:211-219).
  private sessionDeadlineS(): number {
    const status: PublishedStatus | null = this.published;
    const atS: number | undefined = status !== null &&
      typeof status.session_expires_at_s === 'number' ? status.session_expires_at_s : undefined;
    return sessionRowDeadlineS(atS, this.sessionExtendAtS);
  }

  // Upstream `updateSessionRow()` (:901-912): the row exists exactly while a
  // positive deadline is known, and is GONE otherwise — no lead threshold.
  // A stopped engine has no deadline to report at all (the fragment re-seeds
  // from `accessor.sessionExpiresAt()` on resume, :883-898, which answers 0
  // once the service is unbound), so no live connector document = no row.
  private sessionRowOffer(): boolean {
    if (this.published === null) {
      return false;
    }
    return sessionRowView(this.sessionDeadlineS(), Date.now()).offer;
  }

  // Upstream `formatSessionExpiry()` (:920-941), verbatim rules.
  private sessionRowText(): string {
    return sessionRowView(this.sessionDeadlineS(), Date.now()).text;
  }

  private sessionRowHint(): string {
    return sessionRowView(this.sessionDeadlineS(), Date.now()).hint;
  }

  // The row's tap (upstream `sessionExpiryRow.setOnClickListener` →
  // `serviceAccessor.extendSession()`, HomeFragment.java:219-223): the
  // interactive SSO with the extend flag, then the management ExtendAuthSession.
  // Allowed while the tunnel is UP — that is the point of an extend — so the
  // setup form's "断开 VPN 后可更改" gate deliberately does not apply here.
  private async beginSessionExtend(): Promise<void> {
    if (this.sessionExtendBusy || this.accountLoginBusy) {
      return;
    }
    this.sessionExtendBusy = true;
    try {
      await this.openAccountLogin(ACCOUNT_INTENT_EXTEND, this.configuredUrl, true);
    } finally {
      this.sessionExtendBusy = false;
    }
  }

  // (a) The login-required connect tap: the ordinary account login (the SAME
  // action the 账户登录 button runs — `sessionExtend=false`), against the stored
  // management URL. If that URL is unusable there is nothing to sign in
  // against, so the tap falls through to the plain connect and reports exactly
  // the failure it would have reported anyway (never a silent no-op).
  private async beginConnectLogin(): Promise<void> {
    if (this.accountLoginBusy) {
      return;
    }
    if (!checkManagementUrl(this.configuredUrl).ok) {
      this.requestStart();
      return;
    }
    await this.openAccountLogin(ACCOUNT_INTENT_CONNECT, this.configuredUrl, false);
  }

  // Device identity for the config file: REUSE the stored private key on
  // reconfigure (same peer identity), else generate a FRESH 32-byte
  // x25519/WireGuard key, base64 std — exactly what parseDeviceConfig /
  // EnvelopeKeyPair::from_secret_bytes accept. The value goes into the
  // config file only; it is never logged.
  private devicePrivateKey(): string {
    const filesDir: string = getContext(this).filesDir;
    try {
      const configPath: string = `${filesDir}/${SETUP_CONFIG_FILE}`;
      if (fs.accessSync(configPath)) {
        const stored: string = readStoredPrivateKey(fs.readTextSync(configPath));
        if (stored.length > 0) {
          return stored;
        }
      }
    } catch (error) {
      // unreadable/missing config = generate a fresh identity below
    }
    try {
      const rand: cryptoFramework.DataBlob =
        cryptoFramework.createRandom().generateRandomSync(32);
      return new util.Base64Helper().encodeToStringSync(rand.data);
    } catch (error) {
      hilog.error(DOMAIN, TAG, 'SETUP_KEYGEN_FAILED|code=%{public}s',
        String((error as BusinessFailure).code ?? 'none'));
      return '';
    }
  }

  // Relay switch carried across reconfigure: read the stored config's
  // relay_enabled BEFORE the file is overwritten — false only on the exact
  // explicit opt-out; a missing/unreadable value keeps the enabled default
  // (a fresh configure writes true via the parameter default).
  private deviceRelayEnabled(): boolean {
    try {
      const configPath: string = `${getContext(this).filesDir}/${SETUP_CONFIG_FILE}`;
      if (fs.accessSync(configPath)) {
        return readStoredRelayEnabled(fs.readTextSync(configPath));
      }
    } catch (error) {
      // unreadable/missing config = enabled default below
    }
    return true;
  }

  // Same write honesty as the N2 request writers in EntryAbility: the open's
  // TRUNC already wiped any previous file, so a short/failed write is
  // reported as a failure (the extension then fails closed on the partial
  // file — credentials-missing abort, never a half-configured VPN).
  private writeSetupFile(name: string, text: string): boolean {
    const path: string = `${getContext(this).filesDir}/${name}`;
    let file: fs.File | undefined = undefined;
    let expectedBytes: number = 0;
    try {
      file = fs.openSync(path, fs.OpenMode.READ_WRITE | fs.OpenMode.CREATE | fs.OpenMode.TRUNC);
      const written: number = fs.writeSync(file.fd, text);
      expectedBytes = new util.TextEncoder().encode(text).byteLength;
      if (written !== expectedBytes) {
        hilog.error(DOMAIN, TAG,
          'SETUP_FILE_SAVE_FAILED|file=%{public}s|code=short-write:%{public}d-of-%{public}d',
          name, written, expectedBytes);
        return false;
      }
      hilog.warn(DOMAIN, TAG,
        'SETUP_FILE_SAVED|file=%{public}s|bytes=%{public}d|note=ui-setup-channel',
        name, expectedBytes);
      return true;
    } catch (error) {
      hilog.error(DOMAIN, TAG, 'SETUP_FILE_SAVE_FAILED|file=%{public}s|code=%{public}s',
        name, String((error as BusinessFailure).code ?? 'none'));
      return false;
    } finally {
      if (file !== undefined) {
        try {
          fs.closeSync(file);
        } catch (closeError) {
          hilog.error(DOMAIN, TAG, 'SETUP_FILE_CLOSE_FAILED|file=%{public}s|code=%{public}s',
            name, String((closeError as BusinessFailure).code ?? 'none'));
        }
      }
    }
  }

  // 注销 (logout): delete the local credentials + device config — only after
  // an explicit second confirmation. When the VPN is LIVE, the management
  // Logout is attempted FIRST through the extension (the only process with
  // the connector + its logged-in management client): a one-shot
  // `netbird-logout` ticket answered by `netbird-logout-result` (bounded
  // wait — a Logout failure or timeout never blocks the local deletion).
  // When the VPN is not running there is no live management session to
  // logout with: only the local files go, and the hint points the user at
  // the management console.
  private requestLogout(): void {
    const vpnLive: boolean = this.logoutRemoteActive();
    AlertDialog.show({
      title: vpnLive ? '注销确认' : '清除配置确认',
      message: vpnLive
        ? '断开连接并从管理端移除本设备，同时清除本机配置（含设备私钥）。确定继续？'
        : '仅清除本机配置（含设备私钥），不会从管理端移除设备记录。确定继续？',
      primaryButton: {
        value: '取消',
        action: (): void => {
        }
      },
      secondaryButton: {
        value: vpnLive ? '移除并清除' : '清除本机配置',
        fontColor: $r('app.color.nb_status_error'),
        action: (): void => {
          this.performLogout();
        }
      }
    });
  }

  private performLogout(): void {
    const vpnLive: boolean = this.logoutRemoteActive();
    // 0.0.28: an explicit logout ends the user's VPN-on intent whether or not a
    // tunnel is still live (the keep-alive fact `loggedOut` only guards the
    // 25 s around it; this latch is what must not survive it).
    this.vpnIntentOn = false;
    if (!vpnLive) {
      hilog.info(DOMAIN, TAG, 'UI_LOGOUT_LOCAL_ONLY|reason=vpn-not-running');
      this.finishLogout(false);
      return;
    }
    this.lastLogoutAtMs = Date.now();
    this.writeLogoutTicket();
    this.waitForLogoutResult().then((ok: boolean) => {
      this.finishLogout(ok);
    });
  }

  private writeLogoutTicket(): void {
    // fresh answer channel: drop a stale result file from an earlier logout
    this.removeSetupFile(LOGOUT_RESULT_FILE_NAME);
    const issuedAtMs: number = Date.now();
    this.logoutTicketMs = issuedAtMs;
    const written: boolean =
      this.writeSetupFile(LOGOUT_FILE_NAME, `{"issued_at_ms":${issuedAtMs}}`);
    if (written) {
      hilog.info(DOMAIN, TAG, 'UI_LOGOUT_TICKET_WRITTEN|file=%{public}s|ticketMs=%{public}d',
        LOGOUT_FILE_NAME, issuedAtMs);
    } else {
      hilog.error(DOMAIN, TAG, 'UI_LOGOUT_TICKET_WRITE_FAILED|file=%{public}s', LOGOUT_FILE_NAME);
    }
  }

  private async waitForLogoutResult(): Promise<boolean> {
    const deadline: number = Date.now() + LOGOUT_WAIT_MS;
    while (Date.now() < deadline) {
      await sleep(LOGOUT_POLL_MS);
      const ok: boolean | null = this.readLogoutResult();
      if (ok !== null) {
        return ok;
      }
    }
    hilog.warn(DOMAIN, TAG, 'UI_LOGOUT_RESULT_TIMEOUT|waitMs=%{public}d', LOGOUT_WAIT_MS);
    return false;
  }

  // The extension's answer: `{"ok":bool,"reason":str,"ticket_ms":ms}`.
  // `null` while no MATCHING answer exists (still pending / a stale answer
  // from an earlier logout — matched on the ticket stamp).
  private readLogoutResult(): boolean | null {
    const path: string = `${getContext(this).filesDir}/${LOGOUT_RESULT_FILE_NAME}`;
    try {
      if (!fs.accessSync(path)) {
        return null;
      }
      const parsed: LogoutResultFile = JSON.parse(fs.readTextSync(path)) as LogoutResultFile;
      if (parsed.ticket_ms !== this.logoutTicketMs) {
        return null;
      }
      this.removeSetupFile(LOGOUT_RESULT_FILE_NAME);
      hilog.info(DOMAIN, TAG, 'UI_LOGOUT_RESULT|ok=%{public}s|reason=%{public}s',
        String(parsed.ok), parsed.reason !== undefined ? parsed.reason : 'none');
      return parsed.ok === true;
    } catch (error) {
      return null;
    }
  }

  private finishLogout(serverLogoutConfirmed: boolean): void {
    // 2026-10-10 后台保活（实验，方案 A）: a logout ends the app session — the
    // borrowed task goes with it, and every session-scoped platform verdict
    // (including an illegal-type stop) is forgotten with it.
    this.bgKeepAliveState = keepAliveOnLogout(this.bgKeepAliveState);
    this.stopKeepAliveNow(KEEP_ALIVE_REASON_LOGOUT);
    this.removeSetupFile(SETUP_CONFIG_FILE);
    this.removeSetupFile(SETUP_KEY_FILE);
    this.removeSetupFile(ACCOUNT_MODE_FILE_NAME);
    // a ticket that was never consumed (extension gone before its tick)
    this.removeSetupFile(LOGOUT_FILE_NAME);
    this.urlInput = DEFAULT_MANAGEMENT_URL;
    this.keyInput = '';
    this.formError = '';
    this.formHint = '';
    this.showSetupForm = false;
    // 2026-10-12: nothing token-shaped is stored locally any more (upstream
    // stores no token), so the local half of the logout is exactly these file
    // removals — there is no encrypted credential document to clear.
    this.refreshSetupState();
    this.formHint = serverLogoutConfirmed
      ? '已注销：本机凭据已删除，管理端已删除本设备。'
      : '已删除本机凭据。如需从管理端移除本设备，请在管理后台删除。';
  }

  private removeSetupFile(name: string): void {
    const path: string = `${getContext(this).filesDir}/${name}`;
    try {
      if (!fs.accessSync(path)) {
        return;
      }
      fs.unlinkSync(path);
      hilog.info(DOMAIN, TAG, 'SETUP_FILE_REMOVED|file=%{public}s|note=logout', name);
    } catch (error) {
      hilog.error(DOMAIN, TAG, 'SETUP_FILE_REMOVE_FAILED|file=%{public}s|code=%{public}s',
        name, String((error as BusinessFailure).code ?? 'none'));
    }
  }

  // ---- VPN start / stop (single toggle on the home tab) --------------------

  private buildWant(): Want {
    const params: Record<string, Object> = { 'requestId': this.requestId };
    const want: Want = {
      bundleName: BUNDLE_NAME,
      abilityName: EXTENSION_ABILITY,
      parameters: params
    };
    return want;
  }

  // `fromAutoReconnect`: 0.0.20 — this start was decided by the automatic
  // reconnect, so a REFUSAL is that attempt's own named failure and has to reach
  // the diagnostics and the reconnect policy (the user's own connect already has
  // its visible error text and its ui_connect record). Everything else about this
  // path is unchanged, and the extension-start call site below is still the ONLY
  // one in this file.
  // `forceDirectStart`: 0.0.59 — the caller could NOT prove the extension is dead
  // (no APP_KILLED; only a stale status document), so it must NOT run the
  // stop-first leg: that leg exists to tear down a possibly live instance, while
  // here the start itself is the least destructive way to find out. The start is
  // dispatched exactly like any other and a platform refusal is handled by the
  // same catch (which already folds it into the reconnect policy).
  private requestStart(fromAutoReconnect: boolean = false,
    forceDirectStart: boolean = false): void {
    if (this.requestSent) {
      // Request already sent this attempt: no repeat click, no re-issue.
      return;
    }
    // 诊断记录（用户「连接 / 重试」动作的集中处理点）：只记安全事件名 + 计数。
    // 重试 = 上一次尝试留下了可见失败（失败通知或动作错误）；否则是普通连接。
    this.diagActionCount = this.diagActionCount + 1;
    this.diagEvent(this.connectFailureClass.length > 0 || this.actionError.length > 0
      ? 'ui_connect_retry' : 'ui_connect', this.diagActionCount);
    this.requestSent = true;
    // 2026-10-10 后台保活（实验，方案 A）: the user asked for a connection (or the
    // automatic reconnect did) — this is the ONE thing that lifts a previous
    // dismissal of the borrowed task and starts its failure budget over. Taken
    // here, before the platform call: the request is what clears it, and a
    // request the platform then rejects is answered by the next tick's
    // "no live tunnel" stop anyway.
    this.bgKeepAliveState = keepAliveOnUserConnect(this.bgKeepAliveState);
    this.actionError = '';
    this.disconnectNotice = '';
    // 2026-10-06 登录失败可见性: the rendered verdict is cleared for a fresh
    // attempt, but the NOTICE FILE is deliberately left in place (2026-10-11,
    // fix/retry): it is the last recorded verdict, and deleting it in advance is
    // exactly what left the 0.0.24 card on 连接中… forever (pc-connecting-diag
    // REPORT §4.2). updatePendingAction() removes it — and only then — once this
    // attempt's own engine report proves the attempt really started.
    this.connectFailureClass = '';
    this.lastStartAtMs = Date.now();
    // 2026-10-12 upstream tap handling (beginPendingAction, HomeFragment.java:198-200, :623-630
    // + :620-628): the tap's requested state and its ONE 7 s Runnable. A tap that
    // requests connect and gets no answer falls back to the last reported real
    // state (NetBirdUiModel.decideTransition) — the attempt itself is never timed
    // out, because upstream never times out the connecting state or the engine.
    this.pendingActionTarget = PENDING_TARGET_CONNECTED;
    this.pendingActionDeadlineMs = this.lastStartAtMs + PENDING_ACTION_TIMEOUT_MS;
    // paintTransition(CONNECTING) arms the force-cancel window from zero.
    this.forceCancelArmedAtMs = 0;
    this.forceCancelOpen = false;
    this.noticeSuperseded = false;
    hilog.info(DOMAIN, TAG, 'UI_START_REQUEST|bundle=%{public}s|ability=%{public}s|requestId=%{public}s',
      BUNDLE_NAME, EXTENSION_ABILITY, this.requestId);
    // 0.0.59（B1）: 无 APP_KILLED 的 stale-unconfirmed 路径直接启动。跳过下面的
    // stop-first 分支是这条路径的定义：那个扩展可能只是被挂起、也可能已经死了，停一条
    // 还在跑的隧道比一次可能被平台拒绝的 start 代价大得多；成败由既有 30 s 验证窗判定。
    if (forceDirectStart) {
      hilog.info(DOMAIN, TAG, 'UI_START_DIRECT|reason=stale-unconfirmed|requestId=%{public}s',
        this.requestId);
      this.startVpnExtension(fromAutoReconnect);
      return;
    }
    // 2026-10-11 retry re-entry (fix/retry): a repeated startVpnExtensionAbility
    // against a LIVE extension instance is NOT a re-entry — the platform hands
    // `want.parameters` over "when the VPN is started for the FIRST time"
    // (@ohos.net.vpnExtension.d.ts:78-79) and VpnExtensionAbility declares no
    // onConnect — so when the extension's own stop evidence is missing the retry
    // drives ONE stop and waits (bounded) for the instance to be gone before it
    // starts. Without this the 0.0.24 retry produced no new onCreate at all.
    if (connectStartLeg(this.extensionGone()) === CONNECT_LEG_AFTER_STOP) {
      hilog.info(DOMAIN, TAG,
        'UI_START_RESTART|bundle=%{public}s|requestId=%{public}s|reason=extension-may-still-be-alive',
        BUNDLE_NAME, this.requestId);
      this.stopVpnExtensionThenStart(fromAutoReconnect);
      return;
    }
    this.startVpnExtension(fromAutoReconnect);
  }

  // The ONE extension-start call site of this page.
  private startVpnExtension(fromAutoReconnect: boolean): void {
    vpnExtension.startVpnExtensionAbility(this.buildWant()).then(() => {
      // The extension accepted the start; the published status document now
      // drives everything the home tab shows.
      hilog.info(DOMAIN, TAG, 'UI_START_RESOLVED|bundle=%{public}s|requestId=%{public}s',
        BUNDLE_NAME, this.requestId);
    }).catch((error: Error) => {
      const code: string = String((error as BusinessFailure).code ?? 'none');
      this.actionError = `连接请求未成功（错误码 ${code}），请重试`;
      this.requestSent = false;
      // 2026-10-12 upstream tap handling: the platform refused the start up front,
      // i.e. the engine will never report the requested state — the same outcome
      // shouldSuppressPaint clears the latch for (HomeFragment.java:501-522).
      // Without this the tap latch would keep the card on 连接中… for 7 s.
      this.clearPendingAction();
      hilog.error(DOMAIN, TAG, 'UI_START_REJECTED|bundle=%{public}s|code=%{public}s|requestId=%{public}s',
        BUNDLE_NAME, code, this.requestId);
      // 0.0.64: the platform's own refusal, in one grep-able line. The callback
      // already owns the error code; the existing cool-down / attempt budget
      // (reconnectOnStartRejected below) is what prevents a tight retry loop.
      hilog.warn(DOMAIN, TAG, 'platform-start-failed code=%{public}s', code);
      this.requestId = `ui-${Date.now()}`;
      // 0.0.20: the automatic reconnect's start was refused by the platform (this is
      // the background case the device has not yet answered: whether the system
      // allows a VPN start from a background UI process). Record it as this
      // attempt's failure — the platform's own numeric error code (a closed
      // token, 'none', when it gave none), on the public field set — and fold it
      // into the reconnect policy: the attempt was already counted, so nothing is
      // counted twice; its 30 s verification window simply ends now instead of
      // waiting for an answer that is already known to be "no". The 60 s interval
      // still gates the next attempt, and the page's own error text is untouched.
      if (fromAutoReconnect) {
        this.reconnectState = reconnectOnStartRejected(this.reconnectState);
        this.diagAutoReconnect(this.pageVisible
          ? RECONNECT_TRIGGER_FOREGROUND : RECONNECT_TRIGGER_BACKGROUND,
          RECONNECT_RESULT_FAILED, code, this.reconnectState.attempts,
          reconnectKeepToken(isTaskEffective(), isTaskSuspended()));
      }
    });
  }

  // 2026-10-11 retry re-entry (fix/retry): is the extension instance provably
  // gone? The extension writes its `stopping` marker SYNCHRONOUSLY as the FIRST
  // statement of onDestroy (NetBirdVpnExtensionAbility.writeStopMarkerSync), so
  // the marker is the extension's own stop acknowledgement — the one fact the
  // UI process can read about that process without a platform getter. No marker
  // at all (or an unusable one) = no diagnostics session ever opened = nothing
  // alive to stop. A marker still `open` is NOT proof of life either (a killed
  // process leaves it behind), which is why the start leg waits under a bounded
  // clock instead of trusting this answer on its own.
  private extensionGone(): boolean {
    try {
      const markerPath: string = recordPath(getContext(this).filesDir, MARKER_BASENAME_VPN);
      if (markerPath.length === 0 || !fs.accessSync(markerPath)) {
        return true;
      }
      const marker: Marker | null = parseMarker(fs.readTextSync(markerPath));
      if (marker === null) {
        return true;
      }
      return marker.state !== RECONNECT_MARKER_OPEN;
    } catch (error) {
      return true;
    }
  }

  // 2026-10-11 retry re-entry (platform adaptation, ALIGNMENT-AUDIT R4): ONE stop
  // leg, then the start. The platform's stop promise is best-effort (the extension
  // may already be gone) and is deliberately NOT what the start waits on: the wait
  // below polls the extension's own stop evidence, so a stop call that never answers
  // can never keep the user's retry from starting. Still needed exactly because a
  // repeated start against a LIVE instance is not a re-entry on this platform.
  private stopVpnExtensionThenStart(fromAutoReconnect: boolean): void {
    // 0.0.28: the status document disappearing a moment from now is THIS stop, not
    // a fail-closed disconnect — but it is NOT a user stop either. Until 0.0.28
    // this line wrote `lastUserStopAtMs` (the latch requestStop() sets), and the
    // keep-alive policy reads that latch as "the user just asked for a
    // disconnect": decideKeepAlive() answers STOP/user-stop BEFORE every other
    // fact, so the borrowed task was withdrawn on the next 2 s tick — 1-3 s after
    // every automatic reconnect, which is exactly when the following kill became
    // unrecoverable (v027b: ui_auto_reconnect at 10:46:58 / 14:46:39 / 16:39:30,
    // stage=stop reason=user-stop at 10:47:00 / 14:46:40 / 16:39:32). The page's
    // own restart-leg latch carries the suppression instead; only requestStop()'s
    // own leg writes the user-stop one.
    this.lastRestartLegAtMs = Date.now();
    vpnExtension.stopVpnExtensionAbility(this.buildWant()).catch((_error: Error) => {
      // nothing to stop (already gone / never started): the wait leg decides.
    });
    this.waitExtensionGoneThenStart(fromAutoReconnect);
  }

  private async waitExtensionGoneThenStart(fromAutoReconnect: boolean): Promise<void> {
    // The exit condition is the REAL signal: the extension's own stop evidence —
    // the `stopping` marker onDestroy writes synchronously as its first statement —
    // or the UI process's own proof that the pid which wrote the marker was killed
    // (extensionConfirmedDead). Upstream needs no wait at all because stop and start
    // are two methods on one binder inside one process, sequenced under a single lock
    // by restartPending (VPNService.java:311-320; EngineRunner.java:216-232, :397-404);
    // on HarmonyOS the instance must be GONE before a repeated
    // startVpnExtensionAbility can re-enter (want.parameters is a first-start channel
    // and VpnExtensionAbility has no onConnect), so the stop has to be observed. The
    // bounded clock is only the platform fuse: a KILLED extension leaves its marker
    // `open` and will never write the stop evidence, and the user's retry must not
    // hang on it.
    const deadline: number = Date.now() + EXTENSION_STOP_WAIT_MS;
    while (Date.now() < deadline) {
      if (this.extensionConfirmedDead() || this.extensionGone()) {
        break;
      }
      await sleep(EXTENSION_STOP_POLL_MS);
    }
    if (!this.requestSent || this.stopSent) {
      // the user asked to disconnect while the stop leg was in flight: that stop
      // is the last word and no start follows it. The same rule upstream keeps by
      // clearing restartPending inside stop() (EngineRunner.java:375-381), taken
      // here under the page's own request latches.
      return;
    }
    this.startVpnExtension(fromAutoReconnect);
  }

  // 2026-10-12 upstream tap handling: the ONE bookkeeping step of a pending
  // action, on the EXISTING 2 s tick (no second timer, no second status read). It
  // does three things and nothing else:
  //   * runs the pure decideTransition() (upstream shouldSuppressPaint +
  //     expirePendingAction + the force-cancel window) and stores its answer;
  //   * supersedes the PREVIOUS attempt's failure notice — and only then — once
  //     the engine's own report proves that this attempt really started (the
  //     published status document is the cross-process form of the official
  //     client's engine state callback); the notice is never deleted before that;
  //   * on the 7 s expiry releases the latch so the card falls back to the last
  //     reported real state and the user has a working control again.
  private updatePendingAction(live: PublishedStatus | null): void {
    const nowMs: number = Date.now();
    const report: string = engineReportState(live !== null ? live.state : '');
    const targetBefore: string = this.pendingActionTarget;
    const facts: TransitionFacts = {
      'target': this.pendingActionTarget,
      'report': report,
      'deadlineMs': this.pendingActionDeadlineMs,
      'forceCancelArmedAtMs': this.forceCancelArmedAtMs,
      'forceCancelOpen': this.forceCancelOpen,
      'nowMs': nowMs
    };
    const decision: TransitionDecision = decideTransition(facts);
    this.pendingActionTarget = decision.target;
    this.pendingActionDeadlineMs = decision.deadlineMs;
    this.forceCancelArmedAtMs = decision.forceCancelArmedAtMs;
    this.forceCancelOpen = decision.forceCancelOpen;
    this.transitionPainted = decision.transition;
    if (live !== null && !this.noticeSuperseded) {
      this.noticeSuperseded = true;
      this.supersedePreviousVerdict();
    }
    if (decision.settled) {
      hilog.info(DOMAIN, TAG,
        'UI_PENDING_SETTLED|bundle=%{public}s|requestId=%{public}s|state=%{public}s',
        BUNDLE_NAME, this.requestId, report);
      return;
    }
    if (decision.expired) {
      this.pendingActionExpired(targetBefore);
    }
  }

  // The PREVIOUS attempt's recorded verdict is superseded once this attempt's own
  // engine report proves it started. A notice belonging to THIS attempt (written at
  // or after the request, 2 s clock margin — the same rule refreshConnectFailure
  // reads it with) is its live verdict and stays.
  private supersedePreviousVerdict(): void {
    const notice: ConnectFailureNotice | null = readConnectFailure(getContext(this).filesDir);
    if (notice === null || notice.at_ms >= this.lastStartAtMs - 2000) {
      return;
    }
    removeConnectFailure(getContext(this).filesDir);
    hilog.info(DOMAIN, TAG,
      'UI_CONNECT_STARTED|bundle=%{public}s|requestId=%{public}s|note=previous-verdict-superseded',
      BUNDLE_NAME, this.requestId);
  }

  // 2026-10-12 upstream expirePendingAction (HomeFragment.java:640-647): the
  // engine never reached the requested state inside the 7 s window, so fall back
  // to painting whatever it last reported instead of staying latched forever.
  // Upstream renders NO failure text here and neither do we: the preserved notice
  // is read with its own freshness rule, so a verdict from a PREVIOUS attempt is
  // never passed off as this one's, and no verdict is invented. A start that
  // produced nothing releases its latch — the tap must really retry (upstream can
  // rely on the in-process `engineIsRunning` guard; our counterpart is the
  // extension's own entry gate, which stays). A stop that produced nothing keeps
  // its latch: that stop is still the last word the user asked for, and
  // requestStop() clears it when the platform answers.
  private pendingActionExpired(target: string): void {
    if (target === PENDING_TARGET_DISCONNECTED) {
      hilog.warn(DOMAIN, TAG,
        'UI_PENDING_EXPIRED|bundle=%{public}s|requestId=%{public}s|afterMs=%{public}d|' +
        'target=stop|note=fallback-to-last-reported-state',
        BUNDLE_NAME, this.requestId, PENDING_ACTION_TIMEOUT_MS);
      return;
    }
    this.requestSent = false;
    this.disconnectNotice = '';
    hilog.warn(DOMAIN, TAG,
      'UI_PENDING_EXPIRED|bundle=%{public}s|requestId=%{public}s|afterMs=%{public}d|' +
      'target=connect|note=fallback-to-last-reported-state',
      BUNDLE_NAME, this.requestId, PENDING_ACTION_TIMEOUT_MS);
    this.requestId = `ui-${Date.now()}`;
  }

  // 2026-10-12 upstream tap handling: the transition is over as far as this page can
  // know it (the platform refused the start, or the stop promise resolved), so the
  // tap latch is released at once — upstream's clearPendingAction() for a report that
  // settles the target — instead of leaving the toggle latched for the rest of the
  // window. Nothing else is touched: no verdict is written and no document read.
  private clearPendingAction(): void {
    this.pendingActionTarget = PENDING_TARGET_NONE;
    this.pendingActionDeadlineMs = 0;
    this.updatePendingAction(null);
  }

  // 2026-10-12 upstream forceDisconnect (HomeFragment.java:579-584): abort a
  // transition that outlived the force-cancel delay — stop the engine, whatever it
  // was doing. Stopping also cancels a connect that is parked on an interactive
  // login the user abandoned. The window restarts, so even a stuck disconnect
  // keeps offering the tap again after the delay.
  private forceCancelConnection(): void {
    if (this.stopSent) {
      // already stopping: nothing to issue twice, the window just restarts.
      this.forceCancelArmedAtMs = 0;
      this.forceCancelOpen = false;
      return;
    }
    hilog.info(DOMAIN, TAG,
      'UI_FORCE_CANCEL|bundle=%{public}s|requestId=%{public}s|note=transition-aborted',
      BUNDLE_NAME, this.requestId);
    this.requestStop();
  }

  private requestStop(): void {
    if (!this.requestSent || this.stopSent) {
      // Stop is only meaningful after a start request; one attempt, no retry.
      return;
    }
    // 诊断记录（用户「断开」动作，同一集中处理点）：只记安全事件名 + 计数。
    this.diagActionCount = this.diagActionCount + 1;
    this.diagEvent('ui_disconnect', this.diagActionCount);
    this.stopSent = true;
    // 2026-10-12 upstream tap handling: a stop request is the same pending action
    // as a connect tap — beginPendingAction(DISCONNECTED) + paintTransition(
    // DISCONNECTING) (HomeFragment.java:190-192, :579-584), so the requested state
    // is DISCONNECTED and the force-cancel window restarts from zero.
    this.pendingActionTarget = PENDING_TARGET_DISCONNECTED;
    this.pendingActionDeadlineMs = Date.now() + PENDING_ACTION_TIMEOUT_MS;
    this.forceCancelArmedAtMs = 0;
    this.forceCancelOpen = false;
    // 2026-10-10 后台保活（实验，方案 A）: the connection this borrowed task
    // belonged to is over — the task goes with it, and the next connection starts
    // with a fresh budget. The revision bump discards a creation the platform has
    // not answered yet (the adapter withdraws that task rather than adopting it).
    this.bgKeepAliveState = keepAliveOnUserStop(this.bgKeepAliveState);
    this.stopKeepAliveNow(KEEP_ALIVE_REASON_USER_STOP);
    // 0.0.28: the user themselves ended this connection — the VPN-on intent goes
    // with it (the 8 s user-stop guard answers the next ticks; this latch is what
    // keeps the task from being held again once that guard has lapsed).
    this.vpnIntentOn = false;
    hilog.info(DOMAIN, TAG, 'UI_STOP_REQUEST|bundle=%{public}s|requestId=%{public}s',
      BUNDLE_NAME, this.requestId);
    vpnExtension.stopVpnExtensionAbility(this.buildWant()).then(() => {
      this.requestSent = false;
      this.stopSent = false;
      // 2026-10-12 upstream tap handling: the request reached its target, so the tap
      // latch is released right here instead of on the next 2 s tick (upstream's
      // onEngineStopped → onEngineState(DISCONNECTED) closes the window).
      this.clearPendingAction();
      // the document disappears a moment AFTER this resolves — mark the stop
      // so the disappearance is not misread as a fail-closed disconnect
      this.lastUserStopAtMs = Date.now();
      this.disconnectNotice = '';
      hilog.info(DOMAIN, TAG, 'UI_STOP_RESOLVED|bundle=%{public}s|requestId=%{public}s',
        BUNDLE_NAME, this.requestId);
      this.requestId = `ui-${Date.now()}`;
    }).catch((error: Error) => {
      const code: string = String((error as BusinessFailure).code ?? 'none');
      this.actionError = `断开请求未成功（错误码 ${code}），请重试`;
      this.stopSent = false;
      hilog.error(DOMAIN, TAG, 'UI_STOP_REJECTED|bundle=%{public}s|code=%{public}s|requestId=%{public}s',
        BUNDLE_NAME, code, this.requestId);
    });
  }

  // ---- 2026-10-13 PC 托盘（0.0.29）------------------------------------------
  //
  // The tray menu's action rows, routed into the SAME calls the page's own
  // controls make. The menu codes are the pure module's closed set; anything else
  // is already refused by the tray service, so the page only has to act.
  //
  // 0.0.33: the menu has no 退出 row of ours any more. The official guide
  // 《应用接入状态栏》 (开发步骤 6) makes the system generate that row itself and it
  // 「不支持应用自定义」, so the only tray quit entry is the system row — which
  // never arrives here as a menuCode; it is a platform termination request
  // answered in EntryAbility.onPrepareToTerminate (→ requestQuit(
  // QUIT_REASON_SYSTEM)). The two rows below are therefore the complete set.
  private onTrayAction(menuCode: string): void {
    hilog.info(DOMAIN, TAG, 'UI_TRAY_ACTION|bundle=%{public}s|menuCode=%{public}s',
      BUNDLE_NAME, menuCode);
    if (menuCode === TRAY_MENU_CONNECT) {
      // Exactly the home card's connect path (a no-op when a request is already
      // in flight, which is the same behaviour the button has).
      this.requestStart();
      return;
    }
    if (menuCode === TRAY_MENU_DISCONNECT) {
      this.requestStop();
      return;
    }
    // 打开主窗口 never arrives here: the tray service opens the window itself.
  }

  // The EXPLICIT exit — 设置 → 应用 → 退出应用, and (through the ability) the
  // system-generated tray 退出. See ../tray/NetBirdQuitFlow.ets for the upstream
  // contract this mirrors (client/ui/tray.go handleQuit(): disconnect first by
  // default, then quit) and for the entry point that shares it (the system tray
  // 退出, via EntryAbility.onPrepareToTerminate →
  // requestQuit(QUIT_REASON_SYSTEM)).
  private beginExplicitQuit(reason: string): void {
    if (this.quitInFlight) {
      // One quit, no second: a repeated click must not issue a second disconnect.
      return;
    }
    this.quitInFlight = true;
    const host: common.UIAbilityContext = getContext(this) as common.UIAbilityContext;
    // The disconnect is the page's own requestStop(), registered with the flow in
    // aboutToAppear (setQuitDisconnect) — the ONE extension-stop call site stays in
    // this file. requestStop() is itself a no-op when nothing was requested (the
    // tunnel is already down), which is exactly the desired "disconnect on quit"
    // semantics. requestQuit() returns before the flow's first await, so the flow
    // is already armed and the stop already issued when this returns.
    requestQuit(host, reason);
  }

  // 设置 → 应用 → 退出应用 is irreversible (the tunnel goes down, the borrowed
  // keep-alive task is released and the process ends), so it gets the same one-step
  // confirmation as 注销 (requestLogout): 取消 is the primary button and the
  // dangerous action is the secondary one in the error role. The tray 退出 and the
  // window X keep their own behaviour: the tray row is a synchronous platform
  // callback that arrives with the page already hidden, so a dialog could never be
  // answered there. UIContext.showAlertDialog is the API-18+ replacement for the
  // global AlertDialog.show (deprecated).
  private confirmExplicitQuit(): void {
    this.getUIContext().showAlertDialog({
      title: '退出应用',
      message: '将断开 VPN、停止后台保活并结束应用。确定继续？',
      primaryButton: {
        value: '取消',
        action: (): void => {
        }
      },
      secondaryButton: {
        value: '退出并断开',
        fontColor: $r('app.color.nb_status_error'),
        action: (): void => {
          this.beginExplicitQuit(QUIT_REASON_SETTINGS);
        }
      }
    });
  }

  // ---- 诊断日志导出（设置 → 诊断日志）-------------------------------------
  //
  // ONE user action: the system file picker chooses a destination and
  // ../vpnextensionability/NetBirdLogExport copies this app's own logs there.
  // That module owns the fixed candidate allowlist, the caps and the per-file
  // report; the page only (a) hands over the host UIAbilityContext,
  // (b) latches ONE export at a time and (c) renders the returned result
  // WITHOUT inflation: a cap cut, a skipped file or a source read error is
  // 部分导出, never 导出成功. The picked URI is shown to the user and is NEVER
  // hilog-ed (only a boolean "has uri" flag goes to the log).

  // The ONE diagnostic-record exit of this page: a safe event name plus the
  // session's action count. No caller-supplied value, no config, no key.
  private diagEvent(name: string, count: number): void {
    const fields: DiagFields = { 'count': count };
    event(name, fields);
  }

  private startLogExport(): void {
    if (this.logExportBusy) {
      return; // busy: no second export (the button is disabled too)
    }
    const host: common.Context | undefined = this.getUIContext().getHostContext();
    if (host === undefined || host === null) {
      this.logExportTone = 'error';
      this.logExportHeadline = '导出失败：当前页面拿不到应用上下文';
      this.logExportBody = '';
      this.logExportUri = '';
      hilog.error(DOMAIN, TAG, 'UI_LOG_EXPORT_NO_CONTEXT');
      return;
    }
    this.logExportBusy = true;
    this.logExportTone = 'info';
    this.logExportHeadline = '正在导出…（请在系统窗口里选择保存位置）';
    this.logExportBody = '';
    this.logExportUri = '';
    hilog.info(DOMAIN, TAG, 'UI_LOG_EXPORT_STARTED');
    exportDiagnostics(host as common.UIAbilityContext).then((result: LogExportResult): void => {
      this.logExportBusy = false;
      this.renderLogExportResult(result);
    }).catch((error: Error): void => {
      // exportDiagnostics folds every failure into its result and never
      // throws; this net only keeps the busy latch from sticking forever.
      this.logExportBusy = false;
      this.logExportTone = 'error';
      this.logExportHeadline = '导出失败：日志导出内部错误';
      this.logExportBody = '';
      this.logExportUri = '';
      hilog.error(DOMAIN, TAG, 'UI_LOG_EXPORT_THREW|code=%{public}s',
        String((error as BusinessFailure).code ?? 'none'));
    });
  }

  // Honest rendering of the module's result: the outcome decides the headline,
  // the per-file reports decide whether that headline may say 完成 at all, and
  // every line carries the bytes that really came across.
  private renderLogExportResult(result: LogExportResult): void {
    let copiedFiles: number = 0;
    let problemFiles: number = 0;
    let skippedFiles: number = 0;
    const fileLines: string[] = [];
    for (let i = 0; i < result.files.length; i++) {
      const report: LogExportFileReport = result.files[i];
      if (report === undefined || report === null || !report.present) {
        continue;
      }
      if (report.errorCode !== undefined) {
        problemFiles++;
        // A source can fail AFTER some bytes moved: the copied count is then
        // real content in the document, so it is stated instead of "nothing".
        fileLines.push(report.bytes > 0
          ? `${report.name}：读取失败（错误码 ${report.errorCode}），已复制 ${byteText(report.bytes)} 后中断`
          : `${report.name}：读取失败（错误码 ${report.errorCode}），该文件未能导出`);
      } else if (report.skipped) {
        problemFiles++;
        skippedFiles++;
        fileLines.push(`${report.name}：达到总量上限，未导出`);
      } else if (report.truncated) {
        problemFiles++;
        copiedFiles++;
        fileLines.push(`${report.name}：${byteText(report.bytes)}（已截断：达到导出上限，该文件还有更多内容）`);
      } else {
        copiedFiles++;
        fileLines.push(`${report.name}：${byteText(report.bytes)}`);
      }
    }

    const lines: string[] = [];
    if (result.outcome === LOG_EXPORT_OUTCOME_EXPORTED) {
      if (problemFiles > 0) {
        this.logExportTone = 'warn';
        this.logExportHeadline = copiedFiles > 0
          ? `部分导出：${copiedFiles} 个日志文件已写入，共 ${byteText(result.bytes)}；有截断/跳过/读取失败`
          : `部分导出：没有日志文件写入内容（共复制 ${byteText(result.bytes)}）；有截断/跳过/读取失败`;
      } else {
        this.logExportTone = 'ok';
        this.logExportHeadline = `导出完成：${copiedFiles} 个日志文件，共 ${byteText(result.bytes)}`;
      }
      if (fileLines.length > 0) {
        lines.push('本次存在的日志文件（候选共 8 个）：');
        for (let i = 0; i < fileLines.length; i++) {
          lines.push(`· ${fileLines[i]}`);
        }
      } else {
        lines.push('没有任何候选日志文件可读。');
      }
      if (skippedFiles > 0) {
        lines.push('达到总量上限：未复制的排在后面（顺序为界面日志族在前，族内由旧到新）。');
      } else if (result.totalCapHit) {
        lines.push('总量上限刚好用尽，没有整段跳过的日志文件。');
      }
    } else if (result.outcome === LOG_EXPORT_OUTCOME_CANCELLED) {
      this.logExportTone = 'info';
      this.logExportHeadline = '已取消：没有选择保存位置，未写入任何文件';
      lines.push('日志仍完整留在本机。');
    } else if (result.outcome === LOG_EXPORT_OUTCOME_NO_LOGS) {
      this.logExportTone = 'info';
      this.logExportHeadline = '没有可导出的日志：本机暂无日志文件';
      lines.push('界面日志与 VPN 日志都还没有产生（连接并使用一段时间后就会有）。');
    } else if (result.outcome === LOG_EXPORT_OUTCOME_FAILED) {
      this.logExportTone = 'error';
      const code: string = result.code !== undefined ? String(result.code) : '未知';
      this.logExportHeadline = result.uri !== undefined && result.uri.length > 0
        ? `导出失败（错误码 ${code}）：目标文档可能只写入了一部分`
        : `导出失败（错误码 ${code}）：未写入文件`;
      for (let i = 0; i < fileLines.length; i++) {
        lines.push(`· ${fileLines[i]}`);
      }
    } else {
      this.logExportTone = 'warn';
      this.logExportHeadline = `导出结束：未识别的结果（${result.outcome}）`;
    }
    this.logExportBody = lines.join('\n');
    this.logExportUri = result.uri !== undefined && result.uri.length > 0 ? result.uri : '';
    // Numeric/boolean facts only — the URI itself never reaches hilog.
    hilog.info(DOMAIN, TAG,
      'UI_LOG_EXPORT_RESULT|outcome=%{public}s|bytes=%{public}d|files=%{public}d|problems=%{public}d|capHit=%{public}s|hasUri=%{public}s',
      result.outcome, result.bytes, copiedFiles, problemFiles,
      result.totalCapHit ? 'true' : 'false',
      this.logExportUri.length > 0 ? 'true' : 'false');
  }

  // 主题 (2026-10-09): the log-export tone colour from the shared base/dark
  // resources (ok/warn/error/info → success/warning/error/primary).
  private logExportToneColor(): ResourceColor {
    if (this.logExportTone === 'ok') {
      return $r('app.color.nb_status_success');
    }
    if (this.logExportTone === 'warn') {
      return $r('app.color.nb_status_warning');
    }
    if (this.logExportTone === 'error') {
      return $r('app.color.nb_status_error');
    }
    return $r('app.color.nb_primary');
  }

  // ---- shared small widgets -------------------------------------------------

  // 0.0.52 — THE SETTINGS GROUP TITLE. Official settings shape: the group's name is
  // a 14 fp caption in the MUTED ink, OUTSIDE the group container, 24 vp below the
  // previous group and 8 vp above its own box (8 vp grid). It used to be a 16 fp
  // secondary line, which read as a card heading rather than as a section label.
  @Builder
  sectionTitle(title: string) {
    Text(title)
      .fontSize(SETTINGS_GROUP_TITLE_FP)
      .fontWeight(FontWeight.Medium)
      .fontColor($r('app.color.nb_text_muted'))
      .width('100%')
      .margin({ top: SETTINGS_GROUP_TITLE_TOP_VP, bottom: SETTINGS_GROUP_TITLE_BOTTOM_VP })
  }

  // 0.0.52 — THE ONE SUBPAGE TITLE BAR. 56 vp tall: a 24 fp back glyph inside a
  // 40 vp hit target on the left, the 20 fp page title on the same centre line, and
  // an empty 40 vp action slot on the right so the title never floats.
  //
  // The glyph is the SYSTEM symbol `sys.symbol.chevron_left`, not the '‹' text glyph
  // it replaces: the symbol is a vector in the platform's own symbol set (present in
  // this SDK's sysResource table, so the host check pins it), it scales with
  // fontSize and it is what HarmonyOS's own title bars use.
  //
  // The title is the builder's ONLY by-value parameter and it is a static page name,
  // so the ArkUI "by-value @Builder arguments are frozen at mount" trap costs
  // nothing here; the tap target reads page state through `this`, never through an
  // argument. closeVisibleSubflow() is the ONE close path all three subpages use
  // (see run-navigation-back.mts).
  @Builder
  pageTitleBar(title: string) {
    Row({ space: 4 }) {
      Row() {
        SymbolGlyph($r('sys.symbol.chevron_left'))
          .fontSize(PAGE_BACK_GLYPH_FP)
          .fontColor([$r('app.color.nb_text_primary')])
      }
      .width(PAGE_BACK_TARGET_VP)
      .height(PAGE_BACK_TARGET_VP)
      .justifyContent(FlexAlign.Center)
      .borderRadius(PAGE_BACK_TARGET_VP / 2)
      .hoverEffect(HoverEffect.Highlight)
      .focusable(true)
      .onClick(() => {
        this.closeVisibleSubflow();
      })
      Text(title)
        .fontSize(TYPE_PAGE_TITLE_FP)
        .maxFontScale(TYPE_SCALE_MAX_ROW)
        .fontWeight(FontWeight.Medium)
        .fontColor($r('app.color.nb_text_primary'))
      // THE ACTION SLOT: reserved, empty, the same 40 vp the back target takes, so a
      // future page action sits opposite the back arrow and the title stays put.
      Row()
        .width(PAGE_BACK_TARGET_VP)
        .height(PAGE_BACK_TARGET_VP)
    }
    .width('100%')
    .height(PAGE_TITLE_BAR_HEIGHT_VP)
    .alignItems(VerticalAlign.Center)
  }

  // 0.0.52 — the 1 vp divider between two rows of ONE settings group. Inset by the
  // rows' own side padding, so the line never runs into the group's rounded corner
  // (the peer list's dividers are inset the same way).
  @Builder
  settingsDivider() {
    Row() {
      Row()
        .width('100%')
        .height(1)
        .backgroundColor($r('app.color.nb_card_border'))
    }
    .width('100%')
    .padding({ left: SETTINGS_DIVIDER_INSET_VP, right: SETTINGS_DIVIDER_INSET_VP })
  }

  // 主题 (2026-10-09): the dot takes a resolved colour (Resource or literal) —
  // ResourceColor is exactly what Circle().fill accepts, so a $r reference from
  // stateColor()/peerStatusResource() passes without a string/Resource mismatch.
  //
  // 0.0.35 状态点重绘 (device report 2026-10-14): the dots are INLINE now, not a
  // `statusDot(color, size)` @Builder. A @Builder with two or more by-value
  // parameters never refreshes ("@Builder传入的参数是两个或两个以上 ... 不会触发
  // 动态渲染UI"), so every dot kept the colour of its first build while the text
  // next to it followed the document. Written inline, each .fill() call sits in
  // the Circle's own creation closure and reads the SAME observed state as that
  // text (stateColor() / selectedPeerColor()) or the row's own peer object.

  // ---- 主页 -------------------------------------------------------------------

  @Builder
  homeTab() {
    Scroll() {
      Column({ space: 16 }) {
        // 0.0.39 (I4) P1.8 (review §5.1 + §2.2): the wordmark joins the rail's ONE
        // text axis — width 100% + start alignment + the card's own 16 vp in front
        // of it lands the text on 32, where every other rail line starts (it used to
        // be centred) — and it drops Bold → Medium: it is a LOGO, not a heading, and
        // two Bold full-size titles at the same scan depth (this and the pane's 对端)
        // fought each other. The connect disc below stays centred (the column keeps
        // its default centre alignment); only the text moves onto the axis.
        Text('NetBird')
          .fontSize(TYPE_APP_TITLE_FP)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.nb_text_primary'))
          .width('100%')
          .textAlign(TextAlign.Start)
          .padding({ left: RAIL_CARD_PADDING_VP })
          // 0.0.41 (I6) §1: the 8 is now the module's RAIL_WORDMARK_MARGIN_VP, so
          // the rail's top gap is the sum the selfcheck asserts (RAIL_TOP_GAP_VP =
          // page padding 16 + this 8 = 24 vp) and not a literal that can drift from
          // the number the acceptance measurement names.
          .margin({ top: RAIL_WORDMARK_MARGIN_VP })
        if (!this.configured) {
          Column({ space: 8 }) {
            Text('尚未配置服务器')
              .fontSize(TYPE_SECTION_TITLE_FP)
              .fontWeight(FontWeight.Medium)
              .fontColor($r('app.color.nb_status_warning'))
            Text('请先在「设置」中填写管理服务器地址与 Setup Key，完成后再连接。')
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_text_secondary'))
              .textAlign(TextAlign.Center)
            Button('去设置')
              .fontSize(TYPE_SECTION_TITLE_FP)
              .maxFontScale(TYPE_SCALE_MAX_ROW)
              .height(40)
              .backgroundColor($r('app.color.nb_primary'))
              .fontColor($r('app.color.nb_on_primary'))
              .onClick(() => {
                this.activeTab = 2;
              })
          }
          .width('100%')
          .padding(RAIL_CARD_PADDING_VP)
          .borderRadius(16)
          .border({ width: 1, color: $r('app.color.nb_card_border') })
          .backgroundColor($r('app.color.nb_card_background'))
          .alignItems(HorizontalAlign.Center)
        }
        // 大号连接开关：单一按钮切换连接/断开（含连接中状态）。
        // 主题 (2026-10-09): the label is the EXPLICIT on-primary role — the
        // button previously relied on the platform default font color, which
        // cannot follow the base/dark split (nb_on_primary flips to a dark ink
        // in dark mode because nb_primary flips to a light blue there).
        // 0.0.37 (I2): the ROUND BUTTON STAYS (the design review rejected a
        // 66×36 switch: connect is a multi-second command with a painted
        // transition and a 2 s force-cancel window, not a binary state), but on
        // the wide branch it is sized to the rail instead of to the phone:
        // connectButtonSize() is 132 vp on the narrow shell (byte-identical to
        // today) and 104 vp in the rail, still enough for 连接中… / 正在断开….
        // 0.0.39 (I4) P0.1 (review §4.3): the disc no longer paints the STATE as
        // its fill. A 104 vp filled disc carrying the state colour AND the inverse
        // action label read as a lamp, and it was the most saturated object on
        // every screen — so the fill is now `nb_primary` ALWAYS (buttons are
        // buttons) and the state moves to a CONNECT_RING_WIDTH_VP ring in
        // stateColor(): blue disc + green ring + 「断开」 reads "action here, state
        // there", and the whole connected screen's green budget drops to
        // {ring + status dot + peer chips}, which is what makes the list's own
        // dots readable again. Size and the multi-second label semantics are
        // untouched (连接中… / 正在断开… / the force-cancel window).
        Button(this.toggleLabel())
          .fontSize(this.connectButtonFontSize())
          .maxFontScale(TYPE_SCALE_MAX_DISC)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.nb_on_primary'))
          .width(this.connectButtonSize())
          .height(this.connectButtonSize())
          // The ring is written with the GRANULAR attributes, and the radius is set
          // LAST: a composite `.border({width, color})` makes the platform fall back
          // to the component's default corner radius, which turned this disc into a
          // rounded SQUARE in the 19:45 device capture (the design's circle is
          // settled — the review keeps the 104 vp size and the shape).
          .borderWidth(CONNECT_RING_WIDTH_VP)
          .borderColor(this.stateColor())
          .hoverEffect(HoverEffect.Highlight)
          .focusable(true)
          .borderRadius(this.connectButtonSize() / 2)
          .backgroundColor($r('app.color.nb_primary'))
          .enabled(this.toggleEnabled())
          .onClick(() => {
            // 2026-10-12 upstream tap handling (HomeFragment.java:164-201): a tap
            // during a painted transition does NOT start a new connect — it aborts
            // the stuck transition (force-cancel = stop) once the 2 s window opened.
            if (this.transitionPainted) {
              if (this.forceCancelOpen) {
                this.forceCancelConnection();
              }
              return;
            }
            if (this.toggleOn()) {
              hilog.info(DOMAIN, TAG, 'UI_STOP_BUTTON_CLICKED|bundle=%{public}s', BUNDLE_NAME);
              this.requestStop();
            } else if (this.loginRequired() && this.authMode === ACCOUNT_MODE_ACCOUNT) {
              // 2026-10-13 (upstream HomeFragment.java:193-200): the connect tap is
              // also the sign-in entry. Upstream hands the interactive SSO to the
              // engine start; here the engine has no UI surface, so the UI runs the
              // SAME interactive account login and connects once it succeeded (see
              // finishConnectLogin). Setup-Key peers keep the plain connect below.
              hilog.info(DOMAIN, TAG, 'UI_START_BUTTON_CLICKED|bundle=%{public}s|loginRequired=true',
                BUNDLE_NAME);
              this.beginConnectLogin();
            } else {
              hilog.info(DOMAIN, TAG, 'UI_START_BUTTON_CLICKED|bundle=%{public}s', BUNDLE_NAME);
              this.requestStart();
            }
          })
        // 状态卡片：已连接/连接中/未连接 + 本机 NetBird IP 与域名 + 在线对端数。
        // The rows are INLINE (not fieldRow calls): a @Builder by-value
        // expression argument never re-renders on state change in ArkUI, and
        // the frozen rows were the B.1 device defect — the Text values below
        // are method calls on observed state, the same proven-fresh pattern
        // as the status text above (主页与对端页同读 this.published 一份数据).
        Column({ space: 4 }) {
          Row({ space: 10 }) {
            Circle({ width: 12, height: 12 })
              .fill(this.stateColor())
            Text(this.stateText())
              .fontSize(TYPE_PAGE_TITLE_FP)
              .fontWeight(FontWeight.Medium)
              .fontColor(this.stateColor())
          }
          .margin({ bottom: 6 })
          // 0.0.37 (I2): the info rows are STACKED label-above-value
          // (RailInfoRow) — the I1 device screenshot broke "0/0 已连接" between
          // 已 and 连 because the label's fixed 96 vp column squeezed the value.
          //
          // 0.0.40 (I5) §6: the PC rail keeps 状态 + NetBird IP. The 域名 and 对端
          // rows are gone FROM THE RAIL ONLY (the phone's 主页 card keeps all of
          // them — its own IA, and it has no overview pane to defer to): on the PC
          // the 域名 lives in the overview pane's hero and on the peer detail, and
          // the 对端 count is the peer list's OWN header line, so the rail was
          // printing "11/20 已连接" a second time 200 px to the left of the same
          // sentence. The ASTRA review's §6 names exactly this pair, and the IP
          // stays because §6 says it must: while reading a REMOTE peer's detail the
          // rail's own address is the only local anchor on screen.
          RailInfoRow({
            label: 'NetBird IP',
            value: this.homeAddressText(),
            // 0.0.43 (I8) §3: the rail's local address is copyable ALWAYS (no hover
            // rule on the identity card — the owner's visibility split). The value
            // handed over is the SAME string the row renders, so what the user sees
            // is what reaches the clipboard.
            copyValue: this.homeAddressText(),
            // 0.0.45 (I10): the value's cap, so the mark hugs the address glyphs
            // (the row's `homeTab` is the rail here and the page on the phone — the
            // helper answers for the branch this call is running in).
            valueMaxWidth: railInfoValueTextWidthFor(this.widthVp),
            onCopy: (value: string): void => {
              this.copyToClipboard(value);
            }
          })
          // S3 (IPv6 overlay): the rail's second identity anchor, rendered
          // ONLY when the core published a v6 overlay address — the rail's
          // existing rows keep their exact text. Display-only: no copy mark
          // (copyValue stays empty), but the SAME value budget the copyable
          // rows use, so a long ULA address cannot run out of the card.
          if (this.homeAddressV6Text().length > 0) {
            RailInfoRow({
              label: 'NetBird IPv6',
              value: this.homeAddressV6Text(),
              valueMaxWidth: railInfoValueTextWidthFor(this.widthVp)
            })
          }
          if (!this.wideLayout()) {
            RailInfoRow({
              label: '域名',
              value: this.homeFqdnText(),
              copyValue: this.homeFqdnText(),
              valueMaxWidth: railInfoValueTextWidthFor(this.widthVp),
              onCopy: (value: string): void => {
                this.copyToClipboard(value);
              }
            })
            // The 对端 row keeps NO copy affordance: it is a count, not a value the
            // owner's scope names (I8 §3 covers the domain/hostname and the IP only).
            RailInfoRow({
              label: '对端',
              value: this.homePeersText(),
              valueMaxWidth: railInfoValueTextWidthFor(this.widthVp)
            })
          }
          // 0.0.38 (I3) E added the rail's own traffic summary here; its gate and its
          // shape are 0.0.40 (I5) §1. See the comments on railTrafficVisible /
          // railTrafficLineWidthVp in NetBirdHarmonyLayout: the row EXISTS only when
          // the document carries a counter above zero (a "发送 0 B · 接收 0 B" row is
          // a row the user reads to learn nothing, and on the disconnected rail it
          // was what pushed the card into its ceiling), and when it exists its two
          // counters are STACKED rather than run together with a " · " — each line
          // is "发/收 + the widest possible formatBytes() output", 86.5 vp against
          // the narrowest rail's 176 vp value column, so no counter can ever be
          // ellipsised. The exact byte counts stay in 详细状态 / the peer detail
          // (byteText), where there is room for them: the review's §1 asked for the
          // bracketed duplicate unit to leave the rail.
          if (this.wideLayout() && this.railTrafficRowVisible()) {
            Column({ space: 2 }) {
              Text('流量')
                .fontSize(TYPE_CAPTION_FP)
                .fontColor($r('app.color.nb_text_muted'))
                .width('100%')
                .maxLines(1)
              Text(`发 ${this.railTrafficText(true)}`)
                .fontSize(TYPE_BODY_FP)
                .fontColor($r('app.color.nb_text_primary'))
                .width('100%')
                .maxLines(1)
              Text(`收 ${this.railTrafficText(false)}`)
                .fontSize(TYPE_BODY_FP)
                .fontColor($r('app.color.nb_text_primary'))
                .width('100%')
                .maxLines(1)
            }
            .width('100%')
            .alignItems(HorizontalAlign.Start)
            .padding({ top: 6, bottom: 6 })
          }
          if (this.lastErrorLine().length > 0) {
            Text(this.lastErrorLine())
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_status_error'))
              .width('100%')
              .margin({ top: 6 })
              .maxLines(3)
          }
          // 2026-10-07: discoverable entry to the detailed status screen
          // (netbird status -d equivalent) straight from the main card — the
          // one-line rows above stay concise, the detail is one tap away.
          // 0.0.38 (I3) E: this is a PROPER ENTRY now, not a squeezed inline
          // column. The I1/I2 form was one long line ("端点 / 中继 / 流量 / DNS /
          // 路由 / 会话 ›") that a 240 vp rail could only render as
          // "端点 / 中继 / 流量 / DNS / 路…" — a trailing ellipsis inside a
          // sentence. A short subtitle that FITS the narrowest rail
          // (railInfoValueWidthVp(840) = 176 vp; 中继 · DNS · 路由 · 流量 measures
          // ≈130 vp at 14 vp) plus the › on the row's own right edge reads as the
          // navigation entry it is, and nothing needs truncating.
          Row({ space: 8 }) {
            Column({ space: 2 }) {
              Text('详细状态')
                .fontSize(TYPE_BODY_FP)
                .fontColor($r('app.color.nb_text_primary'))
                .width('100%')
              Text('中继 · DNS · 路由 · 流量')
                .fontSize(TYPE_CAPTION_FP)
                .fontColor($r('app.color.nb_text_muted'))
                .width('100%')
                .maxLines(1)
            }
            .layoutWeight(1)
            .alignItems(HorizontalAlign.Start)
            Text('›')
              .fontSize(TYPE_CHEVRON_FP)
              .fontColor($r('app.color.nb_text_muted'))
          }
          .width('100%')
          .alignItems(VerticalAlign.Center)
          .padding({ top: 10, bottom: 10 })
          // 0.0.40 (I5) §2 (review §2): "使入口整行至少 48 vp" — the same pointer
          // floor the rail's destination rows carry. The card's bottom 16 vp comes
          // from the card's own padding(RAIL_CARD_PADDING_VP) below, and the region's
          // ceiling (railConnectionMaxHeight) is what keeps the row whole instead of
          // the row being what gets cut.
          .constraintSize({ minHeight: RAIL_ENTRY_MIN_HEIGHT_VP })
          .hoverEffect(HoverEffect.Highlight)
          .focusable(true)
          .onClick(() => {
            hilog.info(DOMAIN, TAG, 'UI_DETAIL_STATUS_OPENED|from=home');
            this.detailStatusOriginTab = 0;
            this.showDiagnostics = true;
            this.activeTab = 2;
          })
          // 2026-10-13 会话延长: the session row — the Android `session_expiry_row`
          // (fragment_home.xml:377-427). It exists exactly while a positive
          // deadline is known (HomeFragment.updateSessionRow :901-912 — no lead
          // threshold), shows `formatSessionExpiry`'s label with the constant
          // `session_banner_hint`, and the whole row is the tap target that runs
          // the interactive extend (HomeFragment.java:219-223 →
          // MainActivity.extendSession :1068-1085).
          if (this.sessionRowOffer()) {
            Row({ space: 8 }) {
              Column({ space: 2 }) {
                Text(this.sessionRowText())
                  .fontSize(TYPE_SECTION_TITLE_FP)
                  .fontWeight(FontWeight.Medium)
                  .fontColor($r('app.color.nb_text_primary'))
                  .width('100%')
                  .maxLines(2)
                  .textOverflow({ overflow: TextOverflow.Ellipsis })
                Text(this.sessionRowHint())
                  .fontSize(TYPE_CAPTION_FP)
                  .fontColor($r('app.color.nb_text_muted'))
                  .width('100%')
                  .maxLines(2)
              }
              .layoutWeight(1)
              .alignItems(HorizontalAlign.Start)
              Text('›')
                .fontSize(TYPE_CHEVRON_FP)
                .fontColor($r('app.color.nb_text_muted'))
            }
            .width('100%')
            .padding({ top: 10, bottom: 10 })
            .enabled(!this.sessionExtendBusy && !this.accountLoginBusy)
            .hoverEffect(HoverEffect.Highlight)
            .focusable(true)
            .onClick((): void => {
              hilog.info(DOMAIN, TAG, 'UI_SESSION_ROW_CLICKED|bundle=%{public}s', BUNDLE_NAME);
              this.beginSessionExtend();
            })
          }
        }
        .width('100%')
        .padding(RAIL_CARD_PADDING_VP)
        .borderRadius(16)
        // 0.0.37 (I2): a 1 vp role stroke. The I1 dark-mode screenshot showed the
        // cards nearly vanishing into the page (#1B242C on #10171D); the stroke
        // is what makes a card a card without inventing a second surface colour.
        .border({ width: 1, color: $r('app.color.nb_card_border') })
        .backgroundColor($r('app.color.nb_card_background'))
        .alignItems(HorizontalAlign.Start)
      }
      .width('100%')
      .padding(RAIL_PAGE_PADDING_VP)
    }
    .width('100%')
    // 0.0.38 (I3) E: inside the rail this page must be CONTENT height, so the rail's
    // own spacer (0.0.42 (I7) §1) can take the slack between it and the bottom-pinned
    // navigation group (see connectionRail). On the narrow shell it is a whole tab
    // page and keeps its 100% — homeBodyHeight() is the one place that decision
    // lives.
    .height(this.homeBodyHeight())
    .backgroundColor($r('app.color.nb_page_background'))
    .align(Alignment.Top)
    // 0.0.40 (I5) §2: in a window short enough that the connection region really
    // has to scroll, the boundary must read as a scroll position and not as a
    // broken card — the same rule the pane's own Scrolls already follow. The phone
    // keeps BarState.Off (a finger does not need the cue).
    .scrollBar(this.wideLayout() ? BarState.Auto : BarState.Off)
  }

  // ---- 对端 -------------------------------------------------------------------

  @Builder
  peerRow(peer: UiPeerEntry) {
    // 0.0.38 (I3) C — THE TWO-LINE COMPACT ROW. The I2 screenshot showed the
    // name cut to "blkint…" and the IP broken across two lines ("100.108." /
    // "186.66"), both because line 1 and the IP shared ONE squeezed column.
    // Now line 1 is name + (chip) + (status text) + status dot, and line 2 is the
    // NetBird IP across the row's full width — so the address has room it cannot
    // run out of, and the name gets everything the chip / status / dot do not take
    // (peerRowNameWidthFor in NetBirdHarmonyLayout, whose floor the selfcheck
    // asserts at EVERY window of the shell). The row's total height is the compact
    // 64 vp.
    //
    // 0.0.39 (I4) P0.2, two changes here and both are the review's own §3.1:
    //   * the 已连接 TEXT no longer renders — a green dot AND a green chip already
    //     say it twice, which is why the list shimmered; the status text survives
    //     for the two states that need words (空闲 / 离线). The width BUDGET still
    //     keeps room for the longer of those, so a 离线 row cannot push the name
    //     below its floor.
    //   * at the split shell's COMPACT tier the row is CONDENSED (peerRowCondensed):
    //     the chip and the status text move down beside the IP, because at 840 vp
    //     the list column is 280 vp and line 1's name is what must fit a real fqdn.
    //     Line 2 has the room (its text width still clears the IP's own one-line
    //     floor plus PEER_ROW_L2_META_COMPACT_VP).
    //     0.0.53: the CONDENSED form is no longer the compact RAIL TIER's alone — the
    //     1:2 split leaves a 280…359 vp column from 840 to 1358 vp, where the wide
    //     98 vp meta column + 21 vp of copy marks cannot keep the name's 196 vp floor,
    //     so peerRowCondensed now asks the COLUMN. (360…373 vp of raw 1:2 column is
    //     snapped UP to 374 by peerListSnapToWideFormVp, so the form never flips for a
    //     few vp of window drag — the 1440 vp window is the one that exposed that.)
    //     This `if` is the only branch that
    //     moves (the dot on line 1, the chip + status on line 2).
    // The row renders the SAME fields on both shapes, so peerRowKey is unchanged
    // by the condensation.
    // 0.0.47 (I12) §1 — TWO CONTAINERS, ONE JOB EACH, AND THE FILL IS FULL-BLEED.
    // I8 had made the OUTER Column own the HIGHLIGHT INSET (its horizontal padding was
    // the list's 12 vp content padding, so the tint could never reach the card's
    // rounded edge). The owner has now read the 0.0.46 frame and wants the opposite:
    // the selected/hovered row's background must span the row edge to edge, with the
    // TEXT still inset by the same padding. So the two containers keep exactly the
    // same two numbers, swapped: the OUTER Column is the full-width hit area with NO
    // horizontal padding (the fill therefore spans the list's whole content area), and
    // the INNER Row — the highlight block, which carries the tint, the 3 vp marker and
    // the corner radius — pays PEER_ROW_CONTENT_PADDING_VP on the left and right, so
    // the name/IP keep the exact axis and budget they had. The fill's own radius is 0
    // (a square band); the LIST clips its ends to the card's 16 vp arc, which is what
    // keeps a full-bleed first/last row inside the rounded corner.
    // 0.0.45 (I10) — THE TEXT IS THE GLYPHS AGAIN. I8 gave line 1 and line 2 their
    // copy marks but left the name and the IP at `.layoutWeight(1)`: the text BOX ran
    // to the meta column, and the mark landed at the end of the BOX. The owner read
    // it as "the copy icons float in a middle column, detached from the text" and the
    // lead measured it (icon left edge x≈350 while the name's ink ends ≈215 — both
    // marks stacked in that column). Each line is now [text (content-sized, capped at
    // its own budget) + COPY_ICON_GAP_VP + its mark], with the tier's trailing pieces
    // (the condensed dot / chip / status) pushed to the row's right edge by
    // `justifyContent(FlexAlign.SpaceBetween)`. Nothing else about the row moves: the
    // same fields, the same key, the same 64 vp height, the same text inset.
    Column() {
      Row({ space: 8 }) {
        // ---- the two-line text block -------------------------------------------
        Column({ space: 2 }) {
          // 0.0.45 (I10) — THE HUG, LINE 1. The name and ITS copy icon are ONE pair,
          // the text sized to its content (capped at peerRowNameWidthFor, which pays
          // for both the gap and the slot) and the pair packed left; the trailing dot
          // is pushed to the row's right edge by SpaceBetween. Before this the name
          // was `.layoutWeight(1)`, so its box ran to the meta column and the icon
          // followed the BOX — the owner's "copy icons float in a middle column"
          // (icon at x≈350, name ink ending ≈215).
          Row() {
            Row({ space: COPY_ICON_GAP_VP }) {
              Text(peer.name)
                // 0.0.52: the dense list row's name keeps its own 15 fp — see
                // PEER_ROW_NAME_FP in NetBirdHarmonyLayout for the arithmetic (the
                // approved 600 vp split leaves the name column 203 vp, which holds a
                // 28-char fqdn at 15 fp and not at 16).
                .fontSize(PEER_ROW_NAME_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontColor($r('app.color.nb_text_primary'))
                // Content-sized and ellipsised AT ITS BUDGET: >= 196 vp at every
                // window of the shell (the 28-character fqdn floor), so no name is
                // cut shorter than it was, and no name can push the mark out.
                .constraintSize({ maxWidth: peerRowNameWidthFor(this.widthVp) })
                .maxLines(1)
                .textOverflow({ overflow: TextOverflow.Ellipsis })
              // 0.0.43 (I8) §3 — THE HOSTNAME'S COPY ICON. The node exists for the
              // WHOLE TIER (peerRowCopySlotVisible) and only its `visible` @Prop
              // follows the pointer: an `if` on the hover/selection would REMOVE the
              // slot when the pointer left, and the 0.0.43 device frame measured just
              // that (hovered/selected rows 74 vp against their neighbours' 64, i.e.
              // hovering a row pushed the list below it down). 0.0.45 (I10): the slot
              // is reserved INSIDE the text's budget (peerRowCopyTakeVp), so hovering
              // can neither move the mark nor re-ellipsise the name.
              if (this.peerRowCopySlotVisible()) {
                CopyIconButton({
                  value: peer.name,
                  visible: this.peerRowCopyIconVisible(peer) && peer.name.length > 0,
                  onCopy: (value: string): void => {
                    this.copyToClipboard(value);
                  }
                })
              }
            }
            .alignItems(VerticalAlign.Center)
            // THE DOT IN THE CONDENSED TIER ONLY. From the medium tier up it is a
            // child of the meta column (I8 §2); at the compact split tier the name's
            // 28-character floor leaves 25 vp for everything else, which is the dot
            // and nothing more — see the tier note on peerRowMetaWidthVp.
            if (this.peerRowCondensed()) {
              Circle({ width: PEER_ROW_DOT_VP, height: PEER_ROW_DOT_VP })
                .fill(this.peerStatusResource(peer.status))
            }
          }
          .width('100%')
          // The dot is the row's right edge even though the text block now ends at
          // the glyphs: one child (the wide tiers' pair) simply starts at the left.
          .justifyContent(FlexAlign.SpaceBetween)
          .alignItems(VerticalAlign.Center)
          // Line 2: the address owns the row's text width — and the condensed
          // tier's chip / status text ride here with it. maxLines(1) is the hard
          // floor (a wrapped address is unreadable); the widths are what make it
          // never need the ellipsis in the first place.
          // 0.0.45 (I10): the IP and ITS copy icon are a pair, exactly like line 1,
          // and the condensed tier's chip + status are the row's right-aligned group.
          Row() {
            Row({ space: COPY_ICON_GAP_VP }) {
              Text(peer.ip.length > 0 ? peer.ip : '无 IP')
                .fontSize(TYPE_CAPTION_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontColor($r('app.color.nb_text_muted'))
                .constraintSize({ maxWidth: peerRowIpWidthFor(this.widthVp) })
                .maxLines(1)
                .textOverflow({ overflow: TextOverflow.Ellipsis })
              // 0.0.43 (I8) §3 — THE IP'S COPY ICON, and it carries THE IP: not the
              // row's rendered fallback ('无 IP') and not the name. A peer whose
              // document carries no address simply hides it ('无 IP' must never be
              // written to the clipboard) while the SLOT stays reserved, so the row's
              // height is the same whatever the document says.
              if (this.peerRowCopySlotVisible()) {
                CopyIconButton({
                  value: peer.ip,
                  visible: this.peerRowCopyIconVisible(peer) && peer.ip.length > 0,
                  onCopy: (value: string): void => {
                    this.copyToClipboard(value);
                  }
                })
              }
            }
            .alignItems(VerticalAlign.Center)
            if (this.peerRowCondensed()) {
              Row({ space: 8 }) {
                if (peer.online) {
                  // 主题 (2026-10-09): the 直连/中继 chip takes its status role from
                  // the base/dark resources — same role for the ink and the tint.
                  // 0.0.39 (I4) P1.6 (review §4.2): 中继 is a NORMAL NetBird path, and
                  // painting half the mesh warning-orange trained the user to ignore
                  // the real warning colour. The chip keeps its tint shape and moves
                  // to the primary role's ink on a primary tint
                  // (nb_status_info_background), so orange means "something needs
                  // you" and nothing else.
                  Text(connectionLabel(peer.connection))
                    .fontSize(TYPE_CAPTION_FP)
                    .maxFontScale(TYPE_SCALE_MAX_ROW)
                    .fontColor(peer.connection === 'direct'
                      ? $r('app.color.nb_status_success')
                      : $r('app.color.nb_primary'))
                    .padding({ left: 8, right: 8, top: 3, bottom: 3 })
                    .borderRadius(10)
                    .backgroundColor(peer.connection === 'direct'
                      ? $r('app.color.nb_status_success_background')
                      : $r('app.color.nb_status_info_background'))
                }
                // 三态状态（2026-10-06）: 已连接=绿、空闲=灰（管理端在线但本机暂无 WG
                // 会话，不叫离线）、离线=浅灰（管理端 offlinePeers）。 The TEXT only
                // for the two states that need words (see the header comment).
                if (peer.status !== 'connected') {
                  Text(peerStatusText(peer.status))
                    .fontSize(TYPE_CAPTION_FP)
                    .maxFontScale(TYPE_SCALE_MAX_ROW)
                    .fontColor(this.peerStatusResource(peer.status))
                }
              }
              .alignItems(VerticalAlign.Center)
            }
          }
          .width('100%')
          .justifyContent(FlexAlign.SpaceBetween)
          .alignItems(VerticalAlign.Center)
        }
        .layoutWeight(1)
        .alignItems(HorizontalAlign.Start)
        // ---- the meta column (I8 §2) -------------------------------------------
        // THE 直连/中继 CHIP, THE 空闲/离线 TEXT AND THE STATUS DOT, as ONE trailing
        // column of the row body. The body's `VerticalAlign.Center` (below) centres
        // it against BOTH text lines, which is the owner's "center them vertically
        // within the row's full height" — they used to be children of line 1 and
        // therefore sat on the name's own baseline in a two-line row.
        //
        // The column carries NO width of its own: its natural width is the chip /
        // text / dot it renders, and the BUDGET the name and the IP are measured
        // against is PEER_ROW_META_WIDE_VP (the sum of those parts), so a row that
        // renders fewer of them hands the text MORE room, never less.
        if (!this.peerRowCondensed()) {
          Row({ space: 8 }) {
            if (peer.online) {
              Text(connectionLabel(peer.connection))
                .fontSize(TYPE_CAPTION_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontColor(peer.connection === 'direct'
                  ? $r('app.color.nb_status_success')
                  : $r('app.color.nb_primary'))
                .padding({ left: 8, right: 8, top: 3, bottom: 3 })
                .borderRadius(10)
                .backgroundColor(peer.connection === 'direct'
                  ? $r('app.color.nb_status_success_background')
                  : $r('app.color.nb_status_info_background'))
            }
            if (peer.status !== 'connected') {
              Text(peerStatusText(peer.status))
                .fontSize(TYPE_CAPTION_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontColor(this.peerStatusResource(peer.status))
            }
            Circle({ width: PEER_ROW_DOT_VP, height: PEER_ROW_DOT_VP })
              .fill(this.peerStatusResource(peer.status))
          }
        }
      }
      .width('100%')
      // I8 §2: THE LINE THAT CENTRES THE META. The 已连接 state, the selection and
      // the hover are colours and nothing else, so the chip and the dot sit at the
      // SAME place in all three states — and in every state of every document.
      .alignItems(VerticalAlign.Center)
      // 0.0.38 (I3) C: 12 + 12 vp of padding around a 40 vp two-line body is the
      // ≈64 vp compact row; the minHeight keeps that true even in a font whose
      // metrics are shorter, and the row still clears the ≥48 vp pointer/touch
      // target I2 introduced. 0.0.47 (I12) §1: the 12 vp horizontal padding lives
      // HERE now — inside the full-bleed fill, on the fill's own node, so the tint
      // reaches the row's edges while the text keeps its axis.
      .padding({
        left: PEER_ROW_CONTENT_PADDING_VP, right: PEER_ROW_CONTENT_PADDING_VP,
        top: 12, bottom: 12
      })
      .constraintSize({ minHeight: PEER_ROW_MIN_HEIGHT_VP })
    // 0.0.40 (I5) §3 — THE SELECTED ROW. The ASTRA review read the I4 detail frame
    // and could not tell the row whose detail was open from its neighbours: "该行
    // 底色、文字和边缘与相邻行没有可辨认的选中区别 … 用户来回看列表与详情时，需要
    // 再次比对完整域名才能知道正在查看谁" (§3). The treatment is the review's own
    // two-part one:
    //
    //   * a 3 vp left marker in the app's action blue — RAIL_NAV_BAR_WIDTH_VP, the
    //     SAME bar the rail's destination rows use, so "this is the current one"
    //     is one language in the app;
    //   * the row's own surface tint (nb_row_selected_background, the review's
    //     #263D4D in dark).
    //
    // Both are painted by the observed selection rather than by hover: the marker is
    // ALWAYS reserved (transparent when unselected), so selecting a peer cannot
    // shift the row's text by 3 vp — the width that marker takes is subtracted in
    // NetBirdHarmonyLayout.peerRowTextWidthVp, which is what keeps the name/IP
    // arithmetic honest now that the row has one more thing in it.
    //
    // The selection is part of the row's KEY (peerRowKey(peer, selected) in the
    // ForEach below), which is what makes it reactive at all: the 1 s reader
    // replaces the whole peers[] on every applied document and ArkUI reuses a row
    // whose key did not change, so a selection that is not in the key would keep
    // its node and never repaint.
    //
    // 0.0.41 (I6) §2 — HOVER IS NOW ITS OWN, WEAKER TREATMENT, WITH NO MARKER. The
    // owner read the 0.0.40 frame as "the first row looks selected while the pane
    // shows 连接概览"; the frame's row backgrounds are within JPEG noise of the card
    // fill and the row's only edges are the card's own stroke, so nothing was
    // actually painted — but the ambiguity is real as long as hover has no defined
    // treatment. So:
    //   * the 3 vp bar and nb_row_selected_background (the STRONGER tint) are
    //     produced by peerRowSelected(peer) and by nothing else;
    //   * hover is a neutral lift (nb_row_hover_background) with no bar at all, and
    //     it is the LOWER priority of the two — a selected row that the pointer
    //     happens to be over keeps the selection's surface.
    // The framework's own hoverEffect tint is dropped here on purpose: it is an
    // unspecified overlay and would stack on top of the role tint, so "the hover
    // colour" would be two colours in one attribute.
    .border({
      width: { left: PEER_ROW_SELECT_BAR_VP },
      color: this.peerRowSelected(peer) ? $r('app.color.nb_primary') : Color.Transparent
    })
    // 0.0.53 — THE THREE SURFACES, in their order of authority.
    .backgroundColor(this.peerRowSelected(peer)
      ? $r('app.color.nb_row_selected_background')
      : this.peerRowFocused(peer)
        ? $r('app.color.nb_row_selected_background')
        : this.peerRowHovered(peer) ? $r('app.color.nb_row_hover_background') : Color.Transparent)
    // …and WHAT THE ORDER MEANS. The SELECTION (this tint + the 3 vp bar above) is the
    // row whose detail is open. The KEYBOARD FOCUS gets the same tint WITHOUT the bar —
    // a focus is not a selection, and the tab order is the PC's primary navigation, so
    // the row it reached had `focusable(true)` and not one painted pixel before this.
    // The pointer's state stays the weakest of the three (I6's neutral lift).
    // 0.0.47 (I12) §1: the fill's own radius is 0 — a full-bleed band is square. What
    // keeps it inside the card's rounded corners is the LIST's own clip
    // (`.clip(true)` on the node that carries PEER_LIST_CARD_RADIUS_VP, see
    // peerListBody), not a radius here: a 12 vp radius on a 0 vp inset would draw a
    // rounded band that visibly misses the card's arc at the first and last row.
    .borderRadius(PEER_ROW_HIGHLIGHT_RADIUS_VP)
    }
    .width('100%')
    // 0.0.47 (I12) §1: NO horizontal padding on the hit area — that is what makes the
    // background full-bleed. The 12 vp the row's text is inset by is paid by the fill
    // itself (PEER_ROW_CONTENT_PADDING_VP, above), so the text axis and the
    // `peerRowTextWidthVp` budget are exactly what they were under I8.
    // 0.0.37 (I2): pointer affordances on the PC; focusable makes the row reachable
    // in the keyboard tab order. No custom cursor: `mouseStyle` is not in the public
    // API.
    .onHover((isHover: boolean): void => {
      // Only clears when THIS row is the one currently tinted: a leave event that
      // arrives after the next row's enter event must not clear that row (the same
      // rule the rail's destination rows follow).
      if (isHover) {
        this.hoveredPeerKey = peer.pub_key;
      } else if (this.hoveredPeerKey === peer.pub_key) {
        this.hoveredPeerKey = '';
      }
    })
    .focusable(true)
    // 0.0.53 — the keyboard's half of the pointer affordance above. The key, not the
    // object, and the clear is conditional on THIS row being the focused one (the same
    // rule the hover handler follows: a blur that arrives after the next row's focus
    // must not clear that row).
    .onFocus((): void => {
      this.focusedPeerKey = peer.pub_key;
    })
    .onBlur((): void => {
      if (this.focusedPeerKey === peer.pub_key) {
        this.focusedPeerKey = '';
      }
    })
    .onClick(() => {
      this.selectedPeer = peer;
      // 0.0.36 wide branch: the detail is a NavDestination in the pane's content
      // area, so the list keeps its node and its scroll position. On the narrow
      // branch this is a no-op and today's page swap (the selectedPeer branch of
      // peersTab) is byte-for-byte what it was. The row itself renders exactly the
      // same fields as before — I4's condensation only MOVES the chip and the
      // status text between the two lines, so the key still carries them (and the
      // one field I4 added to a peer row, the overview's last-seen stamp, joined
      // peerRowKey).
      //
      // 0.0.37 (I2): the gate is the RESOLVED destination, not `activeTab === 1`:
      // with no explicit choice the pane shows the peer list whenever the tunnel
      // is up, and a row tapped there must still open the in-pane detail.
      if (this.peerPaneVisible()) {
        this.openPeerDetailRoute();
      }
    })
    // 0.0.37 (I2): the same activation the rail's rows have — a focused peer row
    // opens on Enter / Space, so the PC pane is usable from the keyboard.
    .onKeyEvent((event: KeyEvent): void => {
      if (this.isActivationKey(event)) {
        this.selectedPeer = peer;
        if (this.peerPaneVisible()) {
          this.openPeerDetailRoute();
        }
      }
    })
  }

  @Builder
  peersTab() {
    if (this.selectedPeer !== null) {
      this.peerDetailBody()
    } else {
      this.peerListBody()
    }
  }

  // 0.0.36: TODAY'S 对端详情 body, relocated into its own builder. The narrow branch
  // reaches it through peersTab() above (same branch, same order, so the narrow
  // render is unchanged), and the wide branch reaches the SAME builder from the
  // pane's peerDetail NavDestination — one source of truth, no copy to drift.
  @Builder
  peerDetailBody() {
      // 对端详情：展示可得的全部字段。
      Column({ space: 8 }) {
        // 0.0.52: the ONE standard subpage title bar (56 vp, 24 fp back glyph in a
        // 40 vp target, 20 fp title, reserved action slot) — see pageTitleBar.
        this.pageTitleBar('对端详情')
        // 2026-10-08: the detail card now holds ~16 rows and no longer fits a
        // phone screen, so it lives in its own Scroll (the 返回/标题 row above
        // stays OUTSIDE the Scroll and therefore always reachable). layoutWeight
        // makes the Scroll take exactly the height left over inside the 100%
        // column, instead of growing past it and clipping the tail rows.
        Scroll() {
          Column({ space: 4 }) {
            Row({ space: 10 }) {
              Circle({ width: 12, height: 12 })
                .fill(this.selectedPeerColor())
              Text(this.selectedPeerName())
                .fontSize(TYPE_PAGE_TITLE_FP)
                .fontWeight(FontWeight.Medium)
                .fontColor($r('app.color.nb_text_primary'))
                .layoutWeight(1)
                .maxLines(2)
                .textOverflow({ overflow: TextOverflow.Ellipsis })
            }
            .margin({ bottom: 6 })
            // 0.0.39 (I4) P1.7 (review §3.2) — THE DETAIL IS GROUPED. I3's two
            // layers stay (the 连接 section is open, everything diagnostic is one
            // expansion away) but the flat row stream is now FOUR named sections
            // carried by the existing DetailSectionHeader: 连接 / 路径 / ICE / 标识.
            // One row source and one classifier (peerDetailSectionFields →
            // peerDetailSectionOf) feed all four, so a row cannot appear in two
            // sections or vanish from all of them. The row components are the SAME
            // DetailRow children (re-read from the polled peers[] by public key),
            // so the endpoint/egress/networks rows still follow the status document
            // instead of freezing at the tap-time snapshot.
            DetailSectionHeader({
              title: '连接',
              summary: '状态 · 握手 · 流量',
              expanded: this.peerConnectionOpen,
              onToggle: () => {
                this.peerConnectionOpen = !this.peerConnectionOpen;
              }
            })
            if (this.peerConnectionOpen) {
              Column({ space: 0 }) {
                ForEach(this.peerDetailSectionFields(PEER_DETAIL_CONNECTION),
                  (field: DetailField) => {
                    DetailRow({
                      label: field.label,
                      value: field.value,
                      iconKind: peerDetailIconKind(field.label),
                      valueEnd: true,
                      copyValue: peerDetailCopyValue(field.label, field.value),
                      onCopy: (value: string): void => {
                        this.copyToClipboard(value);
                      }
                    })
                  }, (field: DetailField) => `${field.label}=${field.value}`)
                // The accounting caveat, as the 14 vp caption the review asks for
                // under the group its rows belong to (it used to be a grey paragraph
                // under the card, then one advanced row).
                Text('发送/接收为本对端的明文 IP 载荷字节（自该对端隧道建立以来累计）；' +
                  '「流量统计」的发送计加密后的传输字节，口径不同。')
                  .fontSize(TYPE_CAPTION_FP)
                  .fontColor($r('app.color.nb_text_muted'))
                  .width('100%')
                  .padding({ top: 8 })
              }
              .width('100%')
              .padding({
                left: DETAIL_ROW_CARD_PADDING_VP, right: DETAIL_ROW_CARD_PADDING_VP,
                top: 4, bottom: 12
              })
              .borderRadius(16)
              // 0.0.37 (I2): every card gets the 1 vp role stroke, so a card is a card
              // in dark mode instead of a slightly-different dark rectangle (the I1
              // screenshot's complaint). One role, both themes, no second surface.
              .border({ width: 1, color: $r('app.color.nb_card_border') })
              .backgroundColor($r('app.color.nb_card_background'))
              .alignItems(HorizontalAlign.Start)
            }
            DetailSectionHeader({
              title: '路径',
              summary: '端点 · 出口 · 承载',
              expanded: this.peerPathOpen,
              onToggle: () => {
                this.peerPathOpen = !this.peerPathOpen;
              }
            })
            if (this.peerPathOpen) {
              Column({ space: 0 }) {
                ForEach(this.peerDetailSectionFields(PEER_DETAIL_PATH),
                  (field: DetailField) => {
                    DetailRow({
                      label: field.label,
                      value: field.value,
                      iconKind: peerDetailIconKind(field.label),
                      valueEnd: true,
                      copyValue: peerDetailCopyValue(field.label, field.value),
                      onCopy: (value: string): void => {
                        this.copyToClipboard(value);
                      }
                    })
                  }, (field: DetailField) => `pp|${field.label}=${field.value}`)
              }
              .width('100%')
              .padding({
                left: DETAIL_ROW_CARD_PADDING_VP, right: DETAIL_ROW_CARD_PADDING_VP,
                top: 4, bottom: 12
              })
              .borderRadius(16)
              .border({ width: 1, color: $r('app.color.nb_card_border') })
              .backgroundColor($r('app.color.nb_card_background'))
              .alignItems(HorizontalAlign.Start)
            }
            DetailSectionHeader({
              title: 'ICE',
              summary: '候选路径',
              expanded: this.peerIceOpen,
              onToggle: () => {
                this.peerIceOpen = !this.peerIceOpen;
              }
            })
            if (this.peerIceOpen) {
              Column({ space: 0 }) {
                ForEach(this.peerDetailSectionFields(PEER_DETAIL_ICE),
                  (field: DetailField) => {
                    DetailRow({
                      label: field.label,
                      value: field.value,
                      iconKind: peerDetailIconKind(field.label),
                      valueEnd: true,
                      copyValue: peerDetailCopyValue(field.label, field.value),
                      onCopy: (value: string): void => {
                        this.copyToClipboard(value);
                      }
                    })
                  }, (field: DetailField) => `pi|${field.label}=${field.value}`)
                Text('ICE 各行只描述候选路径与端点应用情况（断开后仍可能保留上次选中的地址），' +
                  '实际承载以「承载 / 中继通道地址」为准，ICE 已连接不代表流量直连。')
                  .fontSize(TYPE_CAPTION_FP)
                  .fontColor($r('app.color.nb_text_muted'))
                  .width('100%')
                  .padding({ top: 8 })
              }
              .width('100%')
              .padding({
                left: DETAIL_ROW_CARD_PADDING_VP, right: DETAIL_ROW_CARD_PADDING_VP,
                top: 4, bottom: 12
              })
              .borderRadius(16)
              .border({ width: 1, color: $r('app.color.nb_card_border') })
              .backgroundColor($r('app.color.nb_card_background'))
              .alignItems(HorizontalAlign.Start)
            }
            DetailSectionHeader({
              title: '标识',
              summary: '公钥',
              expanded: this.peerIdentityOpen,
              onToggle: () => {
                this.peerIdentityOpen = !this.peerIdentityOpen;
              }
            })
            if (this.peerIdentityOpen) {
              Column({ space: 0 }) {
                // The public key is the one row that renders in the mono face: a
                // 64-character key reads as ONE unit that way (review §3.2).
                ForEach(this.peerDetailSectionFields(PEER_DETAIL_IDENTITY),
                  (field: DetailField) => {
                    DetailRow({
                      label: field.label,
                      value: field.value,
                      iconKind: peerDetailIconKind(field.label),
                      valueEnd: true,
                      mono: true,
                      copyValue: peerDetailCopyValue(field.label, field.value),
                      onCopy: (value: string): void => {
                        this.copyToClipboard(value);
                      }
                    })
                  }, (field: DetailField) => `pid|${field.label}=${field.value}`)
              }
              .width('100%')
              .padding({
                left: DETAIL_ROW_CARD_PADDING_VP, right: DETAIL_ROW_CARD_PADDING_VP,
                top: 4, bottom: 12
              })
              .borderRadius(16)
              .border({ width: 1, color: $r('app.color.nb_card_border') })
              .backgroundColor($r('app.color.nb_card_background'))
              .alignItems(HorizontalAlign.Start)
            }
          }
          .width('100%')
          // 0.0.39 (I4) P1.7 (review §3.2.3): the detail card is capped at 720 vp.
          // The pane's own 1200 vp indent limit is for the PANE; the card sits
          // beside the list column, so on a 2560 vp window it would still be 1700 vp
          // of prose. Centred by the Scroll's own align(Alignment.Top).
          .constraintSize({ maxWidth: DETAIL_CONTENT_MAX_WIDTH_VP })
          // 0.0.44 (I9): the pane's own padding, named — the row budget
          // (detailRowValueWidthVp) subtracts this and the card's, so the width the
          // icons are paid from is the shipped padding rather than a copy of it.
          .padding(DETAIL_ROW_PAGE_PADDING_VP)
          .alignItems(HorizontalAlign.Start)
        }
        .width('100%')
        .layoutWeight(1)
        .align(Alignment.Top)
        // 0.0.37 (I2): a mouse needs the position cue; a finger does not.
        .scrollBar(this.wideLayout() ? BarState.Auto : BarState.Off)
      }
      .width('100%')
      .height('100%')
      .padding(RAIL_PAGE_PADDING_VP)
      .backgroundColor($r('app.color.nb_page_background'))
      // 0.0.53 — the detail ENTERS and LEAVES with the subpage transition: on the
      // narrow branch peersTab() swaps this block for the list, and on the wide branch
      // it is the NavDestination the pane pushes. Nothing here animates the 1 s document
      // tick — the node stays mounted while the values inside it change.
      .transition(paneTransition())
  }

  // 0.0.36: TODAY'S 对端列表 body (header + search + list), relocated verbatim. The
  // wide branch renders it as the pane Navigation's navBar — a Navigation's own
  // children ARE its navBar content ("新闻主页内容会放到左侧NavBar中",
  // Navigation分栏开发) — and the narrow branch renders it as peersTab()'s other
  // branch. The list, its ForEach key (peerRowKey) and the row are the same bytes
  // on both branches; 0.0.39 (I4) DELIBERATELY extended peerRowKey with the one
  // field a peer row gained (the 离线对端 last-seen stamp the overview pane renders),
  // which is the update run-peer-list-render.mts carries in place.
  @Builder
  peerListBody() {
      Column({ space: 16 }) {
        // 0.0.52 — THE OFFICIAL TAB-PAGE HEADER: ONE 32 fp Bold large title on the
        // left and the connected-count CHIP on the right, both on one line. The chip
        // is a 14 fp pill in the info tint (radius 999, 8/4 padding) that is centred
        // against the title and never grows the row; the count keeps maxLines(1) +
        // ellipsis, so "12/12 已连接" can never break between 已 and 连 (the I1 defect).
        Row({ space: 8 }) {
          Text('对端')
            .fontSize(TYPE_LARGE_TITLE_FP)
            .fontWeight(FontWeight.Bold)
            .fontColor($r('app.color.nb_text_primary'))
            .layoutWeight(1)
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
          Text(`${onlinePeerCount(this.peersList())}/${this.peersList().length} 已连接`)
            .fontSize(TYPE_CAPTION_FP)
            .maxFontScale(TYPE_SCALE_MAX_ROW)
            .fontColor($r('app.color.nb_primary'))
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
            .padding({
              left: TITLE_CHIP_PADDING_H_VP, right: TITLE_CHIP_PADDING_H_VP,
              top: TITLE_CHIP_PADDING_V_VP, bottom: TITLE_CHIP_PADDING_V_VP
            })
            .borderRadius(TITLE_CHIP_RADIUS_VP)
            .backgroundColor($r('app.color.nb_status_info_background'))
        }
        .width('100%')
        .alignItems(VerticalAlign.Center)
        .margin({ top: 8 })
        // 0.0.38 (I3) F: the search field exists only when there is something to
        // search. Over an empty list it took a whole row of the narrow column to
        // offer a filter for nothing; the empty blocks below already carry the ONE
        // action each state has. 0.0.41 (I6) §3: its width is the peer list CARD's
        // own box. 0.0.48 (I13): that box is this Column's content width — the field
        // and the List below it are both `width('100%')` children of the same
        // page-padded Column — NOT an absolute number the page derives from the
        // design's column table (see peerSearchWidth for the 0.0.47 frame that
        // measured the difference and the framework rule behind it).
        if (this.peersList().length > 0) {
          // 0.0.52 — THE SEARCH BAR IS ARKUI'S Search COMPONENT, not a TextInput.
          // The official search field: 40 vp tall, 20 vp pill radius, card fill, the
          // platform's own leading magnifier and clear button, 14 fp placeholder —
          // and it keeps the SAME width source (100% of this page-padded Column) as
          // the list card and the SAME onChange semantics: every edit writes
          // this.peerQuery, which is exactly what filterPeers reads.
          // Search exposes no fontSize attribute (its text is `textFont` /
          // `placeholderFont`), so the two font roles are set there instead — the
          // body size for the typed text, the caption size for the placeholder. The
          // row ceiling is the component's own `.maxFontScale` (SDK search.d.ts:998).
          Search({ value: this.peerQuery, placeholder: '搜索对端名称或 IP' })
            .maxFontScale(TYPE_SCALE_MAX_ROW)
            .placeholderFont({ size: TYPE_CAPTION_FP })
            .placeholderColor($r('app.color.nb_text_muted'))
            .textFont({ size: TYPE_BODY_FP })
            .height(PEER_SEARCH_HEIGHT_VP)
            .width(this.peerSearchWidth())
            .borderRadius(PEER_SEARCH_RADIUS_VP)
            .backgroundColor($r('app.color.nb_card_background'))
            .border({ width: 1, color: $r('app.color.nb_card_border') })
            .onChange((value: string): void => {
              this.peerQuery = value;
            })
        }
        if (this.published === null) {
          // A real empty block, not a bare centred line (the I1 shape): the
          // state, what it means, and the ONE relevant action. The connect
          // control itself stays where it is — in the rail on the wide branch,
          // on the 主页 tab on the phone — and 去连接 navigates to it.
          Column() {
            PaneEmptyState({
              title: 'VPN 未连接',
              message: '连接成功后可在此查看对端列表。连接开关在左栏；手机在「主页」。',
              tone: 'warning',
              actionLabel: '去连接',
              onAction: (): void => {
                this.activeTab = 0;
              }
            })
          }
          .width('100%')
          .layoutWeight(1)
          .justifyContent(FlexAlign.Center)
          .alignItems(HorizontalAlign.Center)
          // 0.0.53 — the empty state enters/leaves with the subpage transition, so
          // the list replacing it (the tunnel came up) is a settle, not a cut.
          .transition(paneTransition())
        } else if (this.visiblePeers().length === 0) {
          Column() {
            PaneEmptyState({
              title: this.peerQuery.length > 0 ? '没有匹配的对端' : '暂无对端',
              message: this.peerQuery.length > 0
                ? `没有名称或 IP 匹配「${this.peerQuery}」。`
                : '管理端尚未下发任何对端。',
              tone: 'muted',
              actionLabel: this.peerQuery.length > 0 ? '清除搜索' : '',
              onAction: (): void => {
                this.peerQuery = '';
              }
            })
          }
          .width('100%')
          .layoutWeight(1)
          .justifyContent(FlexAlign.Center)
          .alignItems(HorizontalAlign.Center)
          .transition(paneTransition())
        } else {
          List({ space: 0 }) {
            // 0.0.35 对端列表重绘 (device report 2026-10-14): the key carries what
            // peerRow renders (NetBirdUiModel.peerRowKey), NOT the identity. The
            // 1 s reader replaces the whole peers[] with freshly parsed objects
            // on every applied document, so a pub_key-only key made ArkUI reuse
            // every row and never re-run its builder: the label stayed the
            // tap-time snapshot until the detail branch was left and re-entered
            // (that rebuilds this list). A changed row now gets a new key and is
            // rebuilt from the new document; an unchanged row keeps its node.
            ForEach(this.visiblePeers(), (peer: UiPeerEntry) => {
              ListItem() {
                this.peerRow(peer)
              }
            }, (peer: UiPeerEntry) => peerRowKey(peer, this.peerRowSelected(peer)))
          }
          .width('100%')
          .layoutWeight(1)
          // 0.0.47 (I12) §4 — THE INTERNAL DIVIDER IS A HAIRLINE, NOT A GRID LINE.
          // The re-review's optional §3 ("减轻对端列表内部的横线重量 … 较强的网格感略削弱
          // 轻巧感") and the owner asked for it, so it is done with the review's own two
          // levers and NOT by removing the separation (the rows are 64 vp of two-line
          // text and still have to scan one by one):
          //   * the colour is a dedicated, WEAKER role — `nb_row_divider`, whose
          //     distance from the card fill is strictly below the card stroke's in BOTH
          //     modes (pinned in run-theme-resources.mts), instead of reusing the card
          //     outline's own `nb_card_border`;
          //   * it is INSET by the row text's content padding on both sides
          //     (startMargin/endMargin), so the lines no longer run edge to edge into the
          //     card's border — that full-width join is what read as a grid.
          // The card's own outline still separates the card from the page, so the
          // separation that aids scanning is kept and only its weight inside the card
          // drops.
          .divider({ strokeWidth: 1, color: $r('app.color.nb_row_divider'),
            startMargin: PEER_ROW_CONTENT_PADDING_VP, endMargin: PEER_ROW_CONTENT_PADDING_VP })
          // 0.0.43 (I8) §1: the card's radius is the NAMED constant, because the row
          // fill is full-bleed and this node's CLIP is what keeps it inside the arc
          // (0.0.47 I12 §1).
          .borderRadius(PEER_LIST_CARD_RADIUS_VP)
          // 0.0.47 (I12) §1 — THE CLIP THAT MAKES FULL-BLEED SAFE. The selected/hovered
          // row's fill now spans the card's whole content width, so the first and last
          // row's square corner would poke out of the card's 16 vp arc without this.
          // Clipping the LIST (not the row) rounds both ends at once and costs no
          // layout: the row keeps `width('100%')`, so nothing adds horizontal scroll.
          .clip(true)
          .border({ width: 1, color: $r('app.color.nb_card_border') })
          .backgroundColor($r('app.color.nb_card_background'))
          // 0.0.38 (I3) C / 0.0.43 (I8) §1 / 0.0.47 (I12) §1: WHERE THE 12 vp LIVES.
          // I3 put the list's horizontal padding HERE, on the List; I8 moved it to the
          // ROW (as the highlight block's inset) and I12 moved it INSIDE the fill, so
          // the highlight is full-bleed again and the TEXT keeps the same inset. In
          // every one of the three shapes the card's content geometry is identical —
          // the row's border box is the card minus 24 vp laterally plus the 3 vp marker
          // every row reserves, exactly what peerRowTextWidthVp and the I6 search-field
          // identity are measured from.
          // A mouse needs a scroll position cue; a finger does not, so the wide
          // branch shows the bar and the phone keeps today's BarState.Off.
          .scrollBar(this.wideLayout() ? BarState.Auto : BarState.Off)
        }
      }
      .width('100%')
      .height('100%')
      // 0.0.52: the 对端 page keeps the 16 vp margin on BOTH branches, deliberately
      // NOT the wide branch's 24. In the split shell this body IS the 280…400 vp list
      // column (0.0.53: the official 1:2 third, clamped at 280), and 24 vp per side
      // would take 16 vp out of the row's text budget at 840 vp — the approved
      // 28-character fqdn floor (203 vp) would fall to 187 and the pinned guarantee
      // would break. The wide 24 vp belongs to the pages that actually occupy the pane
      // (设置, the guide, the overview) — see pagePadding().
      .padding(RAIL_PAGE_PADDING_VP)
      .backgroundColor($r('app.color.nb_page_background'))
      // 0.0.53 — the list's own half of the subpage transition: peersTab() swaps it for
      // the detail on the narrow branch, and 返回 swaps it back.
      .transition(paneTransition())
  }

  // ---- 设置 -------------------------------------------------------------------

  @Builder
  setupFormCard() {
    Column({ space: 12 }) {
      // 0.0.52: on an UNCONFIGURED install the group title above already says
      // 服务器配置, so the form does not repeat it (one label, not two stacked). While
      // editing an existing configuration the heading still names the mode.
      if (this.configured) {
        Text('更改服务器配置')
          .fontSize(TYPE_SECTION_TITLE_FP)
          .fontWeight(FontWeight.Medium)
          .fontColor($r('app.color.nb_text_primary'))
          .width('100%')
      }
      TextInput({ text: this.urlInput, placeholder: '服务器地址（https://…）' })
        .fontSize(TYPE_BODY_FP)
        .maxFontScale(TYPE_SCALE_MAX_ROW)
        .height(44)
        .width('100%')
        .backgroundColor($r('app.color.nb_input_background'))
        .enabled(!this.accountModeSwitchBlocked())
        .onChange((value: string): void => {
          this.urlInput = value;
        })
      Row({ space: 12 }) {
        // 主题 (2026-10-09): mode buttons — selected carries the primary role
        // with the EXPLICIT on-primary ink, unselected the card role with the
        // primary ink; the outline is the primary role in both states.
        Button('账户登录')
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .height(40)
          .layoutWeight(1)
          .backgroundColor(this.authMode === ACCOUNT_MODE_ACCOUNT
            ? $r('app.color.nb_primary') : $r('app.color.nb_card_background'))
          .fontColor(this.authMode === ACCOUNT_MODE_ACCOUNT
            ? $r('app.color.nb_on_primary') : $r('app.color.nb_primary'))
          .border({ width: 1, color: $r('app.color.nb_primary') })
          .enabled(!this.accountModeSwitchBlocked() && !this.accountLoginBusy)
          .onClick(() => this.selectAuthMode(ACCOUNT_MODE_ACCOUNT))
        Button('Setup Key')
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .height(40)
          .layoutWeight(1)
          .backgroundColor(this.authMode === ACCOUNT_MODE_SETUP_KEY
            ? $r('app.color.nb_primary') : $r('app.color.nb_card_background'))
          .fontColor(this.authMode === ACCOUNT_MODE_SETUP_KEY
            ? $r('app.color.nb_on_primary') : $r('app.color.nb_primary'))
          .border({ width: 1, color: $r('app.color.nb_primary') })
          .enabled(!this.accountModeSwitchBlocked() && !this.accountLoginBusy)
          .onClick(() => this.selectAuthMode(ACCOUNT_MODE_SETUP_KEY))
      }
      .width('100%')
      if (this.authMode === ACCOUNT_MODE_SETUP_KEY) {
        TextInput({ text: this.keyInput, placeholder: 'Setup Key' })
          .fontSize(TYPE_BODY_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .height(44)
          .width('100%')
          .backgroundColor($r('app.color.nb_input_background'))
          .enabled(!this.accountModeSwitchBlocked())
          .type(InputType.Password)
          .onChange((value: string): void => {
            this.keyInput = value;
          })
      } else if (this.accountLoginBusy) {
        Text(this.accountLoginCommitting ? '正在保存账户凭据…' : '正在验证账户…')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_tertiary'))
          .width('100%')
        if (!this.accountLoginCommitting) {
          Button('取消登录')
            .fontSize(TYPE_CAPTION_FP)
            .maxFontScale(TYPE_SCALE_MAX_ROW)
            .height(36)
            .backgroundColor($r('app.color.nb_neutral_button_background'))
            .fontColor($r('app.color.nb_on_neutral_button'))
            .onClick((): void => this.cancelAccountLogin(false))
        }
      }
      if (this.accountModeSwitchBlocked()) {
        Text('断开 VPN 后可更改配置')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_status_warning'))
          .width('100%')
      }
      if (this.accountLoginError.length > 0) {
        Text(this.accountLoginError)
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_status_error'))
          .width('100%')
      }
      if (this.formError.length > 0) {
        Text(this.formError)
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_status_error'))
          .width('100%')
      }
      if (this.formHint.length > 0) {
        Text(this.formHint)
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_status_warning'))
          .width('100%')
          .maxLines(2)
      }
      Button(this.authMode === ACCOUNT_MODE_ACCOUNT
        ? (this.accountLoginBusy ? '正在登录…' : '登录并连接')
        : '保存并连接')
        .fontSize(TYPE_BODY_FP)
        .maxFontScale(TYPE_SCALE_MAX_ROW)
        .height(42)
        .width('100%')
        .backgroundColor($r('app.color.nb_primary'))
        .fontColor($r('app.color.nb_on_primary'))
        .enabled(!this.accountLoginBusy && !this.accountModeSwitchBlocked())
        .onClick(() => {
          hilog.info(DOMAIN, TAG, 'UI_SETUP_SAVE_CLICKED|configured=%{public}s',
            String(this.configured));
          if (this.authMode === ACCOUNT_MODE_ACCOUNT) {
            this.beginAccountLogin();
          } else {
            this.saveSetup();
          }
        })
      if (this.configured) {
        Button('取消')
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .height(36)
          .width('100%')
          .backgroundColor($r('app.color.nb_card_background'))
          .fontColor($r('app.color.nb_text_primary'))
          .border({ width: 1, color: $r('app.color.nb_border') })
          .enabled(!this.accountLoginCommitting)
          .onClick(() => this.cancelConfigurationEdit())
      }
    }
    .width('100%')
    .padding(16)
    // 0.0.37 (I2): radius 8 → 16 and the shared role stroke: one card look for
    // every card on every page (these two were the only 8 vp-radius outliers).
    .borderRadius(16)
    .border({ width: 1, color: $r('app.color.nb_card_border') })
    .backgroundColor($r('app.color.nb_card_background'))
    .alignItems(HorizontalAlign.Start)
  }

  @Builder
  serverConfigCard() {
    // 0.0.52 — the group container: the 服务器配置 group's own box. Rows are the
    // settings grammar (label 16 fp left, value 14 fp secondary right, 48 vp+ band,
    // 16 vp side padding, 1 vp inset dividers); the edit entry and the destructive
    // 注销 sit inside the same box, behind dividers, because they belong to THIS
    // group (the server configuration the device is registered against).
    Column({ space: 0 }) {
      SettingsRow({
        label: '服务器地址',
        value: this.configuredUrl,
        valueLines: 2
      })
      this.settingsDivider()
      SettingsRow({
        label: '登录方式',
        value: this.authMode === ACCOUNT_MODE_ACCOUNT ? '账户登录' : 'Setup Key'
      })
      if (this.authMode === ACCOUNT_MODE_ACCOUNT) {
        Text('账户凭据过期时，可重新登录。')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
          .width('100%')
          .padding({ left: SETTINGS_ROW_PADDING_VP, right: SETTINGS_ROW_PADDING_VP,
            bottom: 8 })
      }
      // 0.0.38 (I3) D / 0.0.39 (I4) P0.3: a 240 vp left-aligned edit entry, never a
      // card-wide bar (it is the secondary action of this block).
      Row() {
        Button('更改配置')
          .fontSize(TYPE_BODY_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .height(40)
          .width(BUTTON_INLINE_WIDTH_VP)
          .backgroundColor($r('app.color.nb_primary'))
          .fontColor($r('app.color.nb_on_primary'))
          .enabled(!this.accountModeSwitchBlocked())
          .onClick(() => this.beginConfigurationEdit())
      }
      .width('100%')
      .padding({ left: SETTINGS_ROW_PADDING_VP, right: SETTINGS_ROW_PADDING_VP, bottom: 12 })
      if (this.accountModeSwitchBlocked()) {
        Text('断开 VPN 后可更改配置')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_status_warning'))
          .width('100%')
          .padding({ left: SETTINGS_ROW_PADDING_VP, right: SETTINGS_ROW_PADDING_VP,
            bottom: 8 })
      }
      // 0.0.39 (I4) P0.3 (review §3.3 / §4.4): 注销并从管理端移除本设备 used to be an
      // ORPHAN red row between two cards — a destructive action with no container.
      // It lives INSIDE this group now, behind a 1 vp divider: the destructive act
      // is still the last, red thing in the block it belongs to.
      this.settingsDivider()
      this.logoutAction()
    }
    .width('100%')
    .borderRadius(SETTINGS_GROUP_RADIUS_VP)
    // 0.0.37 (I2): radius 8 → 16 and the shared role stroke: one card look for
    // every card on every page (these two were the only 8 vp-radius outliers).
    .border({ width: 1, color: $r('app.color.nb_card_border') })
    .backgroundColor($r('app.color.nb_card_background'))
    .clip(true)
    .alignItems(HorizontalAlign.Start)
  }

  @Builder
  logoutAction() {
    // 0.0.52: the destructive row is a full settings row (16 fp danger ink, 48 vp band,
    // 16 vp side padding) rather than a small padded red caption.
    Text(this.logoutRemoteActive() ? '注销并从管理端移除本设备' : '清除本机配置')
      .fontSize(TYPE_SECTION_TITLE_FP)
      .maxFontScale(TYPE_SCALE_MAX_ROW)
      .fontColor($r('app.color.nb_status_error'))
      .width('100%')
      .constraintSize({ minHeight: SETTINGS_ROW_MIN_HEIGHT_VP })
      .padding({
        left: SETTINGS_ROW_PADDING_VP, right: SETTINGS_ROW_PADDING_VP, top: 8, bottom: 8
      })
      .onClick(() => {
        hilog.info(DOMAIN, TAG, 'UI_SETUP_LOGOUT_CLICKED');
        this.requestLogout();
      })
  }

  private logoutRemoteActive(): boolean {
    return this.published !== null && vpnActiveState(this.published.state);
  }

  // 诊断日志 (settings tab, 2026-10-05): the local-only log families, their
  // rotation, and the ONE export action. The wording below must stay tied to
  // the real writers: the UI writer keeps 16 x 8 MiB = 128 MiB (the diagnostics
  // module's own cap), the native/VPN writer keeps 32 x 64 MiB = 2 GiB, so the
  // local total is 2176 MiB; the newest segment replaces the oldest. The
  // export only COPIES: each file is read up to 65 MiB and the whole export up
  // to 2180 MiB, and a cut is marked in the document (and in the result below).
  // A killed process can lose the records its writer had not flushed yet.
  @Builder
  diagnosticsLogCard() {
    Column({ space: 10 }) {
      Text('日志只写在本机应用目录，不会自动上传。')
        .fontSize(TYPE_CAPTION_FP)
        .fontColor($r('app.color.nb_text_secondary'))
        .width('100%')
      // 0.0.38 (I3) D: the two long grey paragraphs that used to be the first
      // thing in this card are behind ONE collapsed 说明 — the card leads with
      // its action (导出日志) and its one-line promise, and the rotation/export
      // limits are there in full for the user who asks for them. Same
      // DetailSectionHeader component the 详细状态 sections use, so an expandable
      // section looks the same everywhere.
      DetailSectionHeader({
        title: '说明',
        summary: '日志范围、滚动保留与导出限制',
        expanded: this.diagnosticsNoteOpen,
        onToggle: () => {
          this.diagnosticsNoteOpen = !this.diagnosticsNoteOpen;
        }
      })
      if (this.diagnosticsNoteOpen) {
        Text('滚动保留：界面日志 16 段 × 8 MiB = 128 MiB，VPN/原生日志 32 段 × 64 MiB = 2 GiB，' +
          '合计约 2.1 GiB；写满后最旧的段被覆盖，另外每 60 秒记录一次本进程内存采样。')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_secondary'))
          .width('100%')
        Text('导出只做复制（不改动本机日志）：导出期间日志仍在写，每个文件最多取 65 MiB、总量最多 2180 MiB，' +
          '超出部分在文件里标记为截断；系统强制结束进程时，还没落盘的日志尾部可能丢失。')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_secondary'))
          .width('100%')
      }
      // 0.0.40 (I5) §4: this is the one button that paints EITHER the primary or
      // the neutral surface (it is disabled while exporting), so its ink follows the
      // same condition — nb_on_primary is a dark ink in dark mode and would read as
      // "disabled" on the neutral fill, the defect the 返回 control had.
      Button(this.logExportBusy ? '正在导出…' : '导出日志')
        .fontSize(TYPE_BODY_FP)
        .maxFontScale(TYPE_SCALE_MAX_ROW)
        .height(38)
        .width('100%')
        .backgroundColor(this.logExportBusy
          ? $r('app.color.nb_neutral_button_background') : $r('app.color.nb_primary'))
        .fontColor(this.logExportBusy
          ? $r('app.color.nb_on_neutral_button') : $r('app.color.nb_on_primary'))
        .enabled(!this.logExportBusy)
        .onClick(() => {
          // The picked URI is user data: only this marker is logged.
          hilog.info(DOMAIN, TAG, 'UI_LOG_EXPORT_BUTTON_CLICKED');
          this.startLogExport();
        })
      if (this.logExportHeadline.length > 0) {
        Text(this.logExportHeadline)
          .fontSize(TYPE_CAPTION_FP)
          .fontWeight(FontWeight.Medium)
          .fontColor(this.logExportToneColor())
          .width('100%')
      }
      if (this.logExportBody.length > 0) {
        Text(this.logExportBody)
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_secondary'))
          .width('100%')
      }
      if (this.logExportUri.length > 0) {
        Text(`目标文档：${this.logExportUri}`)
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
          .width('100%')
      }
    }
    .width('100%')
    .padding(16)
    .borderRadius(16)
    // 0.0.37 (I2): the same role stroke as every other card (see the rail's
    // status card), so a card stays a card in dark mode.
    .border({ width: 1, color: $r('app.color.nb_card_border') })
    .backgroundColor($r('app.color.nb_card_background'))
    .alignItems(HorizontalAlign.Start)
  }

  // ---- 详细状态 (netbird status -d equivalent) ------------------------------
  //
  // Five collapsible sections, each one driven by a *method call* on the
  // polled published document (never a frozen @Builder value argument) and
  // rendered through DetailRow @Prop children. Content lives in the settings
  // scroll: the page grows, the outer Scroll scrolls (no fixed height).
  // Reachable from the home card (详细状态 ›) and from 设置 → 详细状态.

  @Builder
  detailStatusView() {
    Column({ space: 4 }) {
      // 0.0.52: the one standard subpage title bar (see pageTitleBar).
      this.pageTitleBar('详细状态')

      if (this.published === null) {
        Column({ space: 4 }) {
          Text('当前没有可用的状态文档（VPN 未运行，或状态已过期）。')
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_status_warning'))
            .width('100%')
          if (this.lastErrorLine().length > 0) {
            Text(this.lastErrorLine())
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_status_error'))
              .width('100%')
              .maxLines(3)
          }
        }
        .width('100%')
        .padding(12)
        .borderRadius(12)
        .backgroundColor($r('app.color.nb_status_warning_background'))
        .alignItems(HorizontalAlign.Start)
      }

      // ---- 连接概览 ----
      DetailSectionHeader({
        title: '连接概览',
        summary: this.overviewSummary(),
        expanded: this.detailOverviewOpen,
        onToggle: () => {
          this.detailOverviewOpen = !this.detailOverviewOpen;
        }
      })
      if (this.detailOverviewOpen) {
        Column({ space: 0 }) {
          ForEach(this.overviewFields(), (field: DetailField) => {
            DetailRow({ label: field.label, value: field.value })
          }, (field: DetailField) => `ov|${field.label}=${field.value}`)
        }
        .width('100%')
        .padding({ left: 16, right: 16, top: 4, bottom: 12 })
        .borderRadius(16)
        // 0.0.37 (I2): the same role stroke as every other card (see the rail's
        // status card), so a card stays a card in dark mode.
        .border({ width: 1, color: $r('app.color.nb_card_border') })
        .backgroundColor($r('app.color.nb_card_background'))
      }

      // ---- 本机网络 ----
      DetailSectionHeader({
        title: '本机网络（地址 / DNS / 路由）',
        summary: this.networkSummary(),
        expanded: this.detailNetworkOpen,
        onToggle: () => {
          this.detailNetworkOpen = !this.detailNetworkOpen;
        }
      })
      if (this.detailNetworkOpen) {
        Column({ space: 0 }) {
          ForEach(this.networkFields(), (field: DetailField) => {
            DetailRow({ label: field.label, value: field.value })
          }, (field: DetailField) => `nw|${field.label}=${field.value}`)
        }
        .width('100%')
        .padding({ left: 16, right: 16, top: 4, bottom: 12 })
        .borderRadius(16)
        // 0.0.37 (I2): the same role stroke as every other card (see the rail's
        // status card), so a card stays a card in dark mode.
        .border({ width: 1, color: $r('app.color.nb_card_border') })
        .backgroundColor($r('app.color.nb_card_background'))
      }

      // ---- 流量统计 ----
      DetailSectionHeader({
        title: '流量统计',
        summary: this.trafficSummary(),
        expanded: this.detailTrafficOpen,
        onToggle: () => {
          this.detailTrafficOpen = !this.detailTrafficOpen;
        }
      })
      if (this.detailTrafficOpen) {
        Column({ space: 0 }) {
          ForEach(this.trafficFields(), (field: DetailField) => {
            DetailRow({ label: field.label, value: field.value })
          }, (field: DetailField) => `tf|${field.label}=${field.value}`)
        }
        .width('100%')
        .padding({ left: 16, right: 16, top: 4, bottom: 12 })
        .borderRadius(16)
        // 0.0.37 (I2): the same role stroke as every other card (see the rail's
        // status card), so a card stays a card in dark mode.
        .border({ width: 1, color: $r('app.color.nb_card_border') })
        .backgroundColor($r('app.color.nb_card_background'))
      }

      // ---- 中继 ----
      DetailSectionHeader({
        title: '中继',
        summary: this.relaySummary(),
        expanded: this.detailRelayOpen,
        onToggle: () => {
          this.detailRelayOpen = !this.detailRelayOpen;
        }
      })
      if (this.detailRelayOpen) {
        Column({ space: 0 }) {
          ForEach(this.relayFields(), (field: DetailField) => {
            DetailRow({ label: field.label, value: field.value })
          }, (field: DetailField) => `rl|${field.label}=${field.value}`)
        }
        .width('100%')
        .padding({ left: 16, right: 16, top: 4, bottom: 12 })
        .borderRadius(16)
        // 0.0.37 (I2): the same role stroke as every other card (see the rail's
        // status card), so a card stays a card in dark mode.
        .border({ width: 1, color: $r('app.color.nb_card_border') })
        .backgroundColor($r('app.color.nb_card_background'))
      }

      // ---- 对端明细 ----
      DetailSectionHeader({
        title: '对端明细',
        summary: this.peersSummary(),
        expanded: this.detailPeersOpen,
        onToggle: () => {
          this.detailPeersOpen = !this.detailPeersOpen;
        }
      })
      if (this.detailPeersOpen) {
        Column({ space: 0 }) {
          // 2026-10-08: every row here carries a WHOLE per-peer multi-line block
          // (WG status block = 11 logical lines incl. 发送/接收（明文）, ICE block
          // = 6), so the default 8-line cap truncated the tail of the WG block.
          // The outer Scroll absorbs the extra height; other sections keep 8.
          ForEach(this.peerFields(), (field: DetailField) => {
            DetailRow({ label: field.label, value: field.value, maxLines: DETAIL_BLOCK_MAX_LINES })
          }, (field: DetailField) => `pe|${field.label}=${field.value}`)
          // 2026-10-07: the per-peer 发送/接收 lines above count the peer's
          // PLAINTEXT inner-IP payload bytes — the aggregate 流量统计 发送 row
          // counts ENCAPSULATED wire bytes, so the two must not be read as one.
          Text('对端发送/接收为明文 IP 载荷字节（自该对端隧道建立以来累计）；' +
            '「流量统计」的发送计加密后的传输字节，口径不同。')
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_text_muted'))
            .width('100%')
            .padding({ top: 8 })
          // 2026-10-08: the per-peer ICE blocks are candidate-path details —
          // the WG-session rows above (状态 / 连接方式 / 承载 / 中继通道地址)
          // stay the actual bearer, and ICE 已连接 never means 流量直连.
          Text('ICE 明细只描述候选路径与端点应用情况（断开后仍可能保留上次选中的地址）；' +
            '各对端实际承载以其「状态 / 连接方式 / 承载 / 中继通道地址」为准，' +
            'ICE 已连接不代表当前流量直连。')
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_text_muted'))
            .width('100%')
            .padding({ top: 8 })
          Row({ space: 8 }) {
            Text('点按「对端」标签页可查看并搜索单个对端')
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_text_muted'))
              .layoutWeight(1)
            Text('前往 ›')
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_text_primary'))
          }
          .width('100%')
          .padding({ top: 10, bottom: 2 })
          .onClick(() => {
            this.showDiagnostics = false;
            this.activeTab = 1;
          })
        }
        .width('100%')
        .padding({ left: 16, right: 16, top: 4, bottom: 12 })
        .borderRadius(16)
        // 0.0.37 (I2): the same role stroke as every other card (see the rail's
        // status card), so a card stays a card in dark mode.
        .border({ width: 1, color: $r('app.color.nb_card_border') })
        .backgroundColor($r('app.color.nb_card_background'))
      }
    }
    .width('100%')
    .padding({ bottom: 24 })
    .alignItems(HorizontalAlign.Start)
    // 0.0.53 — 设置 → 详细状态 is an internal subpage: it enters and leaves with the
    // same 250 ms settle as every other conditional block.
    .transition(paneTransition())
  }

  @Builder
  settingsTab() {
    Scroll() {
      Column({ space: 0 }) {
        // 0.0.51: a subpage (详细状态 / 路由选择) carries its own title bar, so the
        // parent 「设置」 title is not rendered above it — one title on screen.
        // 0.0.52: the LANDING page's title is the official 32 fp Bold large title,
        // so a tab page opens with ONE large title and nothing stacked over it.
        if (!this.showDiagnostics && !this.routeSelectionOpen) {
          Text('设置')
            .fontSize(TYPE_LARGE_TITLE_FP)
            .fontWeight(FontWeight.Bold)
            .fontColor($r('app.color.nb_text_primary'))
            .width('100%')
            .margin({ top: 8, bottom: 8 })
            // 0.0.53 — the title belongs to the landing block, so it leaves and returns
            // with it (the same 250 ms settle) instead of vanishing in one frame.
            .transition(paneTransition())
        }
        if (this.showDiagnostics) {
          this.detailStatusView()
        } else if (this.routeSelectionOpen) {
          // 路由选择: an internal SETTINGS page (back returns to 设置).
          this.routeSelectionView()
        } else {
          // 0.0.53 — THE LANDING PAGE IS ONE CONDITIONAL BLOCK, wrapped so it can carry
          // the subpage transition: entering 详细状态 / 路由选择 now fades the settings
          // page out and the subpage in (both directions), instead of the two swapping
          // in one frame. The wrapper is `width('100%')` + Start-aligned, which is what
          // the children already resolved against, so nothing about the layout moves.
          Column({ space: 0 }) {
          // ---- 服务器配置 ------------------------------------------------------
          // 0.0.52 — THE OFFICIAL GROUPED LIST. One muted 14 fp group title outside,
          // ONE 16 vp-radius container inside, rows 48…56 vp with 1 vp inset
          // dividers. The old shape was one 16 vp card PER ITEM (nine boxes), which
          // read as nine sections rather than one page's settings.
          this.sectionTitle('服务器配置')
          if (this.showSetupForm || !this.configured) {
            this.setupFormCard()
          } else {
            // 0.0.39 (I4) P0.3: 注销并从管理端移除本设备 lives inside
            // serverConfigCard, behind a divider.
            this.serverConfigCard()
          }
          // 2026-10-10 后台保活（实验，方案 A）: always visible — a user who wants
          // this off must be able to say so without credentials in place.
          this.sectionTitle('后台保活（实验）')
          this.keepAliveCard()
          // ---- S4：IPv6 overlay（实验性，D2 默认关）----------------------------
          this.sectionTitle('IPv6（实验性）')
          this.ipv6SwitchCard()
          // ---- 关于 -----------------------------------------------------------
          this.sectionTitle('关于')
          Column({ space: 0 }) {
            SettingsRow({
              label: '版本',
              value: this.versionName.length > 0 ? this.versionName : '未知'
            })
            this.settingsDivider()
            SettingsRow({
              label: '版本号',
              value: this.versionCode >= 0 ? this.versionCode.toString() : '未知'
            })
          }
          .width('100%')
          .borderRadius(SETTINGS_GROUP_RADIUS_VP)
          // 0.0.37 (I2): every group gets the 1 vp role stroke, so a box is a box
          // in dark mode instead of a slightly-different dark rectangle.
          .border({ width: 1, color: $r('app.color.nb_card_border') })
          .backgroundColor($r('app.color.nb_card_background'))
          .clip(true)
          .alignItems(HorizontalAlign.Start)
          // ---- 诊断日志 -------------------------------------------------------
          this.sectionTitle('诊断日志')
          this.diagnosticsLogCard()
          // ---- 状态与路由 -----------------------------------------------------
          // 0.0.52: the two navigation rows now share ONE group (they were two
          // full-width cards with their own section titles, one per row).
          this.sectionTitle('状态与路由')
          Column({ space: 0 }) {
            SettingsRow({
              label: '详细状态',
              tappable: true,
              chevron: true,
              onTap: (): void => {
                this.detailStatusOriginTab = 2;
                this.showDiagnostics = true;
              }
            })
            this.settingsDivider()
            SettingsRow({
              label: '路由选择',
              value: this.routeSummaryText(),
              tappable: true,
              chevron: true,
              onTap: (): void => {
                this.openRouteSelection();
              }
            })
          }
          .width('100%')
          .borderRadius(SETTINGS_GROUP_RADIUS_VP)
          .border({ width: 1, color: $r('app.color.nb_card_border') })
          .backgroundColor($r('app.color.nb_card_background'))
          .clip(true)
          .alignItems(HorizontalAlign.Start)
          // ---- 应用 -----------------------------------------------------------
          // 2026-10-13 PC 托盘（0.0.29）；2026-10-13 统一退出（0.0.31）: the explicit
          // exit, the same flow the tray's 退出 row and the system-generated tray
          // 退出 run. It is deliberately NOT "close the window" — this app's window
          // X hides to the background and keeps the tunnel up (see
          // EntryAbility.registerCloseToBackground), so the only way to really
          // leave AND disconnect must be visible in the app itself.
          this.sectionTitle('应用')
          Column({ space: 0 }) {
            SettingsRow({
              label: '退出应用（断开 VPN）',
              tappable: true,
              chevron: true,
              onTap: (): void => {
                this.confirmExplicitQuit();
              }
            })
          }
          .width('100%')
          .borderRadius(SETTINGS_GROUP_RADIUS_VP)
          .border({ width: 1, color: $r('app.color.nb_card_border') })
          .backgroundColor($r('app.color.nb_card_background'))
          .clip(true)
          .alignItems(HorizontalAlign.Start)
          Text('关闭窗口只是隐藏到后台，连接保持；「退出应用」和状态栏图标菜单里的「退出」都会先断开 VPN 并停止后台保活，再结束应用。')
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_text_muted'))
            .width('100%')
            .margin({ top: 8 })
          }
          .width('100%')
          .alignItems(HorizontalAlign.Start)
          .transition(paneTransition())
        }
      }
      .width('100%')
      // 0.0.52: 16 vp on the narrow branch, 24 vp on the wide one (the official
      // page margin is 16 / 24 — see pagePaddingVp).
      .padding(this.pagePadding())
      // 0.0.39 (I4) P0.3: the settings column is capped at 680 vp (I3 used 840; the
      // review's §3.3 measured the result and asked for a form column) instead of
      // letting every card stretch the full window width. The cap is CENTRED by this
      // Scroll's own align(Alignment.Top) — the same 缩进布局 alignment the xl pane
      // already uses for its content, so a 2560 vp desktop window gets one readable
      // column in the middle of the pane rather than a card glued to the rail with
      // a void beside it. Below the cap the constraint is '100%' (no limit).
      .constraintSize(this.settingsConstraint())
    }
    .width('100%')
    .height('100%')
    .backgroundColor($r('app.color.nb_page_background'))
    .align(Alignment.Top)
    .scrollBar(this.wideLayout() ? BarState.Auto : BarState.Off)
  }

  // ---- 路由选择 (设置 → 路由选择, internal page) ------------------------------
  //
  // The page is a SETTINGS page: 返回 and the system back both close it back to
  // 设置 (closeVisibleSubflow), never to the desktop. Every colour comes from
  // the shared base/dark palette; empty/error states are plain Chinese.
  //
  // 即时生效: every switch writes through at once, so there is no 保存 / 放弃更改
  // button and no draft to discard. The switch is bound to the LATEST DESIRED
  // selection, which a catalog refresh never touches.

  @Builder
  routeRow(entry: RouteNetworkEntry) {
    Row({ space: 12 }) {
      Column({ space: 2 }) {
        Text(routeNetName(entry.net_id))
          .fontSize(TYPE_BODY_FP)
          .fontColor($r('app.color.nb_text_primary'))
          .maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        Text(routePrefixesText(entry.networks))
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_secondary'))
          .maxLines(2)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        Text(routeCandidateText(entry.candidate_count))
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
      }
      .layoutWeight(1)
      .alignItems(HorizontalAlign.Start)
      Toggle({ type: ToggleType.Switch,
        isOn: routeSelectionIsEnabled(this.routeDraft, entry.net_id) })
        .selectedColor($r('app.color.nb_primary'))
        .enabled(!this.routeLoadError)
        .onChange((isOn: boolean): void => {
          // The callback carries the NEW switch value: apply the change only on
          // a REAL change. A re-emitted value the desired selection already has
          // (re-render, duplicate platform event, a programmatic callback) must
          // not blind-flip this network — the guard runs BEFORE any flip.
          if (isOn !== routeSelectionIsEnabled(this.routeDraft, entry.net_id)) {
            this.routeToggle(entry.net_id);
          }
        })
    }
    .width('100%')
    .padding({ top: 10, bottom: 10 })
  }

  @Builder
  routeSelectionView() {
    Column({ space: 10 }) {
      // 0.0.52: the one standard subpage title bar (see pageTitleBar).
      this.pageTitleBar('路由选择')

      Text('按网络（NetID）选择要走隧道的路由；同一网络的高可用候选始终一起开关。' +
        '改动立即保存并通知当前连接，离线时下次连接生效；切换瞬间可能短暂中断数据。' +
        '当前版本不处理 DNS；出口节点同时接管 IPv4 与 IPv6 默认路由（成对、同进同出），' +
        '由管理端按设置自动启用至多一个，手动选择优先，同一时刻只生效一个出口。')
        .fontSize(TYPE_CAPTION_FP)
        .fontColor($r('app.color.nb_text_secondary'))
        .width('100%')
      Text(`管理服务器：${this.configuredUrl}`)
        .fontSize(TYPE_CAPTION_FP)
        .fontColor($r('app.color.nb_text_muted'))
        .width('100%')
        .maxLines(2)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
      if (this.routeCatalogNote().length > 0) {
        Text(this.routeCatalogNote())
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
          .width('100%')
      }

      // 0.0.52 — THE BATCH ACTIONS ARE TEXT BUTTONS, NOT FULL-WIDTH BARS.
      // The official grouped list puts a group-level action at the RIGHT of the
      // section's own text line (14 fp, primary ink, no background block). The two
      // actions keep exactly the same handlers and the same disabled rule as the two
      // 38 vp buttons they replace; the caption that used to sit under them rides on
      // the left of the same line, so nothing is added or lost.
      Row({ space: 16 }) {
        Text('全部停用也适用于以后新增的路由')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
          .layoutWeight(1)
          .maxLines(2)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        Text('全部启用')
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontColor(this.routeLoadError
            ? $r('app.color.nb_text_muted') : $r('app.color.nb_primary'))
          .padding({ top: 8, bottom: 8, left: 8, right: 8 })
          .hoverEffect(HoverEffect.Highlight)
          .focusable(true)
          .enabled(!this.routeLoadError)
          .onClick(() => this.routeEnableAll())
        Text('全部停用')
          .fontSize(TYPE_CAPTION_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontColor(this.routeLoadError
            ? $r('app.color.nb_text_muted') : $r('app.color.nb_primary'))
          .padding({ top: 8, bottom: 8, left: 8, right: 8 })
          .hoverEffect(HoverEffect.Highlight)
          .focusable(true)
          .enabled(!this.routeLoadError)
          .onClick(() => this.routeDisableAll())
      }
      .width('100%')
      .alignItems(VerticalAlign.Center)
      // (the old caption row: 「全部停用也适用于以后新增的路由」 now lives on the line
      // above, so it is not repeated here)

      if (this.routeLoadError) {
        Text(this.routeLoadErrorText)
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_status_error'))
          .width('100%')
      }

      if (this.routeCatalog === null) {
        Text(this.routeEmptyText())
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
          .width('100%')
          .margin({ top: 20 })
      } else if (this.routeRows().length === 0) {
        Text(this.routeNoRowsText())
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
          .width('100%')
          .margin({ top: 20 })
      } else {
        this.sectionTitle('普通路由')
        Column({ space: 0 }) {
          ForEach(this.routeSectionRows(false), (entry: RouteNetworkEntry) => {
            this.routeRow(entry)
          }, (entry: RouteNetworkEntry) => `rt|${entry.net_id}`)
        }
        .width('100%')
        .padding({ left: 16, right: 16, top: 4, bottom: 4 })
        .borderRadius(16)
        // 0.0.37 (I2): the same role stroke as every other card (see the rail's
        // status card), so a card stays a card in dark mode.
        .border({ width: 1, color: $r('app.color.nb_card_border') })
        .backgroundColor($r('app.color.nb_card_background'))
        if (this.routeSectionRows(true).length > 0) {
          this.sectionTitle('出口节点')
          Column({ space: 0 }) {
            ForEach(this.routeSectionRows(true), (entry: RouteNetworkEntry) => {
              this.routeRow(entry)
            }, (entry: RouteNetworkEntry) => `rx|${entry.net_id}`)
          }
          .width('100%')
          .padding({ left: 16, right: 16, top: 4, bottom: 4 })
          .borderRadius(16)
          // 0.0.37 (I2): every card gets the 1 vp role stroke, so a card is a card
          // in dark mode instead of a slightly-different dark rectangle (the I1
          // screenshot's complaint). One role, both themes, no second surface.
          .border({ width: 1, color: $r('app.color.nb_card_border') })
          .backgroundColor($r('app.color.nb_card_background'))
        }
      }

      // 改动已经在开关动作里落盘并通知，因此这里只有一行如实的进度/结果，没有
      // 「保存」/「放弃更改」按钮，也没有任何停止/启动动作。
      if (this.routeStatusText().length > 0) {
        Text(this.routeStatusText())
          .fontSize(TYPE_CAPTION_FP)
          .fontColor(this.routeStatusColor())
          .width('100%')
      }
    }
    .width('100%')
    .padding({ bottom: 24 })
    .alignItems(HorizontalAlign.Start)
    // 0.0.53 — the second internal settings subpage, same transition as 详细状态.
    .transition(paneTransition())
  }

  // ---- 路由选择页的数据模型（页面方法）----------------------------------------
  //
  // One row per management NetID (the HA group), never per route id/peer: the
  // catalog already collapses the same-NetID candidates into one entry, and the
  // row shows that network's subnet(s) plus its 节点数 (candidate_count). The
  // list is whatever the extension last wrote — while no live document exists
  // it is explicitly labelled 上次连接获取 and never claimed as 已生效.

  private openRouteSelection(): void {
    hilog.info(DOMAIN, TAG, 'UI_ROUTE_SELECTION_OPENED');
    this.routeSelectionOpen = true;
    this.routeActionError = '';
    this.routeSaveFailed = false;
    this.routeLoadError = false;
    this.routeLoadErrorText = '';
    // 重新进入不等于「用户没动过」：只要还有在途写入或在途读取，这次打开的存储文档就
    // 一定比内存里的期望旧，绝不能把编辑保护归零——旧答案会盖掉用户刚移动的开关。
    if (!this.routeWriteBusy && !this.routeSelectionLoading) {
      this.routeUserEdited = false;
    }
    // routeNotifyFailed is deliberately NOT cleared here: it belongs to the request
    // this page already wrote (the doorbell failed), not to one visit of the page.
    // Clearing it on re-entry would show 正在应用… forever without a notification.
    this.loadRouteSelection();
    this.refreshRouteCatalog();
    // A result already on disk is only adopted if its id matches the newest
    // request this page knows about; the id is learned from the request the
    // page itself wrote, so an idle page claims nothing.
    this.refreshRouteApplyResult();
  }

  // The persisted selection for THIS management server — the SAVED URL
  // (`configuredUrl`), never the unsaved editor field. A missing file (or a
  // document scoped to another server) is the default all-on state; a malformed
  // or wrong-version document is a LOUD error state, never a silent default
  // that the next save would overwrite.
  private loadRouteSelection(): void {
    const managementUrl: string = this.configuredUrl;
    if (managementUrl.length === 0 || this.routeSelectionLoading || this.routeWriteBusy) {
      // An in-flight WRITE means the in-memory desired selection is both newer
      // than the disk and the thing the user is looking at: reading the file can
      // only produce an older answer, so re-entry must not even ask for one.
      return;
    }
    this.routeSelectionLoading = true;
    loadRouteSelection(getContext(this).filesDir, managementUrl)
      .then((stored: RouteSelection | null): void => {
        this.routeSelectionLoading = false;
        if (this.routeUserEdited || this.routeWriteBusy) {
          // a switch was already moved (or its write is in flight) while this
          // read ran: the stored document is older than the user's wish and
          // must not clobber it
          return;
        }
        // The catalog's `selection` is core's POST-RECONCILE state (at most one
        // active exit). It outranks the raw persisted document here: the
        // persisted document is pre-reconcile intent and would render two exits
        // as on (or the auto-enabled one as off) until the user touches a switch.
        const catalog: RouteCatalog | null = this.routeCatalog;
        this.routeDraft = catalog !== null
          ? routeSelectionClone(catalog.selection)
          : (stored === null ? routeSelectionDefault() : routeSelectionClone(stored));
        this.routeLoadError = false;
        this.routeLoadErrorText = '';
      })
      .catch((_error: Error): void => {
        this.routeSelectionLoading = false;
        this.routeLoadError = true;
        this.routeLoadErrorText =
          '路由选择记录无法读取，已按默认（全部启用）显示；为避免覆盖该记录，暂时不能修改。';
        this.routeDraft = routeSelectionDefault();
      });
  }

  // Offline catalog read (no native call), driven by the page's EXISTING 2 s
  // poll while the page is open plus one immediate read on open. It updates the
  // list/status/stamp, and — only while the user has not moved a switch and no
  // write is in flight — re-seats the shown selection on core's post-reconcile
  // `catalog.selection`. A refresh can therefore never discard a change the
  // user just made; it just stops the exit rows from showing a stale verdict.
  private refreshRouteCatalog(): void {
    const managementUrl: string = this.configuredUrl;
    if (managementUrl.length === 0 || this.routeCatalogReading) {
      return;
    }
    this.routeCatalogReading = true;
    readRouteCatalog(getContext(this).filesDir, managementUrl)
      .then((result: RouteCatalogReadResult): void => {
        this.routeCatalogReading = false;
        this.routeCatalogStatus = result.status;
        this.routeCatalogUrl = result.management_url;
        this.routeCatalogUpdatedAtMs = result.updated_at_ms;
        this.routeCatalog = result.catalog;
        if (result.catalog !== null && !this.routeUserEdited && !this.routeWriteBusy &&
          !this.routeLoadError) {
          this.routeDraft = routeSelectionClone(result.catalog.selection);
        }
      })
      .catch((_error: Error): void => {
        // readRouteCatalog answers a status token instead of throwing; this is
        // only the defensive net — nothing is ever claimed from a failed read.
        this.routeCatalogReading = false;
        this.routeCatalogStatus = CATALOG_STATUS_UNAVAILABLE;
        this.routeCatalogUrl = '';
        this.routeCatalogUpdatedAtMs = 0;
        this.routeCatalog = null;
      });
  }

  // The VPE's apply RESULT, read on the same existing 2 s tick. ONLY a document
  // whose opaque id equals the newest request id THIS page wrote is adopted: an
  // older generation's answer, an absent document and the catalog's own
  // `enabled` verdict are never turned into 已生效. A read problem is simply
  // "we do not know yet" and changes nothing.
  private refreshRouteApplyResult(): void {
    const managementUrl: string = this.configuredUrl;
    if (managementUrl.length === 0 || this.routeResultReading) {
      return;
    }
    this.routeResultReading = true;
    readRouteApplyResult(getContext(this).filesDir)
      .then((result: RouteApplyResult | null): void => {
        this.routeResultReading = false;
        if (result === null || this.routeRequestId.length === 0 ||
          result.id !== this.routeRequestId) {
          return;
        }
        this.routeResultId = result.id;
        this.routeResultState = result.state;
        // The ONE reading of "the OS side really is at the requested state": a
        // `stored-no-map` answer stores the preference without handing a map to
        // the OS, so it is NOT applied even though its state says `applied`.
        this.routeResultApplied = routeApplyResultIsApplied(result);
        this.routeResultError = result.error;
      })
      .catch((_error: Error): void => {
        this.routeResultReading = false;
      });
  }

  private routeRows(): RouteNetworkEntry[] {
    const catalog: RouteCatalog | null = this.routeCatalog;
    if (catalog === null) {
      return [];
    }
    return routeSelectionRows(this.routeDraft, catalog);
  }

  // Catalog order, split into the ordinary list and the exit-node list. A
  // section with no entry is simply not rendered (no empty header).
  private routeSectionRows(isExit: boolean): RouteNetworkEntry[] {
    const rows: RouteNetworkEntry[] = [];
    for (const row of this.routeRows()) {
      if (row.is_exit === isExit) {
        rows.push(row);
      }
    }
    return rows;
  }

  private routeEnabledCount(): number {
    let enabled: number = 0;
    for (const row of this.routeRows()) {
      if (row.enabled) {
        enabled++;
      }
    }
    return enabled;
  }

  private routeSummaryText(): string {
    if (this.routeCatalog === null) {
      return '连接后可用';
    }
    return `已启用 ${this.routeEnabledCount()}/${this.routeRows().length}`;
  }

  // The freshness wording. A live document means the catalog belongs to the
  // current session; without one the list is the LAST session's view and is
  // labelled exactly that. The stored preference alone is never called 已生效.
  private routeCatalogNote(): string {
    if (this.routeCatalogStatus !== CATALOG_STATUS_OK || this.routeCatalog === null) {
      return '';
    }
    if (this.published !== null) {
      return '以下为当前连接下发的路由目录。';
    }
    return `上次连接获取（${secondsAgoText(this.routeCatalogUpdatedAtMs)}）；` +
      '当前未连接，选择将在下次连接时应用。';
  }

  private routeEmptyText(): string {
    if (this.routeCatalogStatus.length === 0) {
      return '正在读取路由目录…';
    }
    if (this.routeCatalogStatus === CATALOG_STATUS_MISSING) {
      return '尚无路由目录：连接成功后本机才会写入。';
    }
    if (this.routeCatalogStatus === CATALOG_STATUS_SCOPE_MISMATCH) {
      return this.routeCatalogUrl.length > 0
        ? `本机的路由目录属于其他管理服务器（${this.routeCatalogUrl}），未显示。`
        : '本机的路由目录属于其他管理服务器，未显示。';
    }
    if (this.routeCatalogStatus === CATALOG_STATUS_VERSION ||
      this.routeCatalogStatus === CATALOG_STATUS_UNAVAILABLE) {
      return '路由目录暂时无法读取，请重新连接后再试。';
    }
    return '路由目录无法解析，请重新连接以刷新。';
  }

  private routeNoRowsText(): string {
    if (this.routeCatalog !== null && this.routeCatalog.available === false) {
      return '管理端未下发路由目录。';
    }
    return '当前连接没有下发任何路由。';
  }

  // The ONE entry point of every switch: 单行 NetID 开关 / 全部启用 / 全部停用.
  // The desired selection is shown IMMEDIATELY, then persisted atomically, and
  // only a settled write rings the VPE's doorbell. Nothing here stops, starts or
  // re-logs-in a connection — online or offline.
  private routeApplyAction(selection: RouteSelection): void {
    if (this.routeLoadError || this.configuredUrl.length === 0) {
      // The page never replaces a preference document it could not read, and it
      // cannot scope a write without a configured server: say so, change nothing.
      this.routeActionError = this.routeLoadError
        ? this.routeLoadErrorText : '尚未配置管理服务器，无法保存路由选择。';
      return;
    }
    this.routeActionError = '';
    this.routeSaveFailed = false;
    this.routeUserEdited = true;
    this.routeDraft = selection;
    this.routePersist(selection);
  }

  private routeToggle(netId: string): void {
    const catalog: RouteCatalog | null = this.routeCatalog;
    if (this.routeLoadError || catalog === null) {
      return;
    }
    try {
      // The switch target is the flip of the verdict currently shown. With the
      // catalog in hand the toggle also enforces core's exit exclusivity: turning
      // one exit ON deselects every other exit in the same write (upstream
      // `select_routes_exclusive`), so the page cannot show two exits on and the
      // persisted selection cannot make core's next reconcile pick the wrong one.
      // Without a catalog this method keeps its original path (the early return
      // above): it never guesses an exit verdict or a known-network set.
      const enabled: boolean = !routeSelectionIsEnabled(this.routeDraft, netId);
      this.routeApplyAction(
        routeSelectionToggleReconciled(this.routeDraft, catalog, netId, enabled));
    } catch (error) {
      if (!(error instanceof RoutePreferencesError) || error.reason !== REASON_UNKNOWN_ROUTE) {
        // Not the known-network check: never dress another failure up as
        // 「该网络已不在目录中」.
        throw error as Error;
      }
      // The row's network is no longer in the (just refreshed) catalog: no
      // write, no doorbell, and an honest explanation instead of a blind flip.
      this.routeActionError = '该网络已不在当前路由目录中，请重新连接后重试。';
    }
  }

  // 全部启用 / 全部停用 are GLOBAL verbs: they cover routes that do not exist
  // yet (the label under the stop button says exactly that). They are never a
  // batch over the currently visible NetIDs, and they write through just as
  // immediately as a single switch. 全部启用 mirrors core's immediate exit
  // reconciliation (upstream `selectAllRoutes`): wiping the state must not
  // re-activate two auto-applicable exits, so the auto-applicable one comes
  // back alone and every management-disabled exit stays off.
  private routeEnableAll(): void {
    const catalog: RouteCatalog | null = this.routeCatalog;
    this.routeApplyAction(catalog === null
      ? routeSelectionSelectAll() : routeSelectionSelectAllReconciled(catalog));
  }

  private routeDisableAll(): void {
    this.routeApplyAction(routeSelectionDeselectAll());
  }

  // 串行写入 (latest-wins). At most ONE write is in flight; a newer wish simply
  // replaces the pending slot, so two fast taps can never drive two atomic writes
  // through the same `.tmp` path, and an older write can never overwrite the
  // current intent. No new timer and no new framework: the recursion below is
  // driven only by the settled promises of the writes themselves.
  private routePersist(selection: RouteSelection): void {
    this.routeWritePending = routeSelectionClone(selection);
    if (this.routeWriteBusy) {
      return;
    }
    this.routeWriteBusy = true;
    this.routePumpWrites();
  }

  private routePumpWrites(): void {
    const desired: RouteSelection | null = this.routeWritePending;
    if (desired === null) {
      this.routeWriteBusy = false;
      this.routeSaving = false;
      return;
    }
    this.routeWritePending = null;
    this.routeSaving = true;
    saveRouteSelection(getContext(this).filesDir, this.configuredUrl, desired)
      .then((): void => {
        if (this.routeWritePending !== null) {
          // A newer wish arrived while this write was in flight: it is the one
          // that must reach the disk and the doorbell, so this settled write
          // does NOT ring for a state that is already superseded.
          this.routePumpWrites();
          return;
        }
        this.routeSendApplyRequest().then((): void => {
          this.routePumpWrites();
        });
      })
      .catch((_error: Error): void => {
        // The preference write FAILED: nothing was persisted, so nothing is
        // notified and the running connection is left exactly as it is.
        this.routeWritePending = null;
        this.routeWriteBusy = false;
        this.routeSaving = false;
        this.routeSaveFailed = true;
        hilog.error(DOMAIN, TAG, 'UI_ROUTE_SAVE_FAILED');
      });
  }

  // The doorbell. It carries ONLY an opaque id, the scope URL and the write
  // stamp: no selection copy and no session identity — the live VPE loads the
  // CURRENT saved preference itself. Every completed desired save gets its own
  // id, so a result can only ever be matched to the request it answers.
  private routeSendApplyRequest(): Promise<void> {
    this.routeRequestSeq = this.routeRequestSeq + 1;
    const id: string = routeApplyRequestId(this.routeRequestSeq, Date.now());
    this.routeRequestId = id;
    // A fresh request: any answer already on disk belongs to an older
    // generation and must not be rendered as this one's state.
    this.routeResultId = '';
    this.routeResultState = '';
    this.routeResultApplied = false;
    this.routeResultError = '';
    this.routeNotifyFailed = false;
    const request: RouteApplyRequest = {
      id: id,
      management_url: this.configuredUrl,
      created_at_ms: Date.now()
    };
    hilog.info(DOMAIN, TAG, 'UI_ROUTE_APPLY_REQUEST|id=%{public}s', id);
    return writeRouteApplyRequest(getContext(this).filesDir, request)
      .catch((_error: Error): void => {
        // The preference IS saved (the next connection applies it), but the live
        // session was NOT told: say so plainly instead of claiming 已生效.
        this.routeNotifyFailed = true;
        hilog.error(DOMAIN, TAG, 'UI_ROUTE_APPLY_NOTIFY_FAILED');
      });
  }

  private routeApplyView(): RouteApplyView {
    return {
      latest_request_id: this.routeRequestId,
      result_id: this.routeResultId,
      result_state: this.routeResultState,
      result_applied: this.routeResultApplied,
      has_live_document: this.published !== null,
      saving: this.routeSaving,
      save_failed: this.routeSaveFailed,
      notify_failed: this.routeNotifyFailed
    };
  }

  private routeStatusText(): string {
    if (this.routeActionError.length > 0) {
      return this.routeActionError;
    }
    return routeApplyStatusText(routeApplyStatus(this.routeApplyView()), this.routeResultError);
  }

  private routeStatusTone(): string {
    if (this.routeActionError.length > 0) {
      return ROUTE_TONE_ERROR;
    }
    return routeApplyStatusTone(routeApplyStatus(this.routeApplyView()));
  }

  private routeStatusColor(): ResourceColor {
    const tone: string = this.routeStatusTone();
    if (tone === 'ok') {
      return $r('app.color.nb_status_success');
    }
    if (tone === 'warn') {
      return $r('app.color.nb_status_warning');
    }
    if (tone === ROUTE_TONE_ERROR) {
      return $r('app.color.nb_status_error');
    }
    return $r('app.color.nb_text_secondary');
  }

  private closeVisibleSubflow(): boolean {
    // 0.0.37 (I2): the peer-detail fact is the RESOLVED pane, so a detail opened
    // from the state-driven default (activeTab still 0, tunnel up) consumes one
    // back exactly like an explicitly chosen one. On the narrow branch
    // peerPaneVisible() is false, so the first clause is the only one that can
    // hold and the phone's decision is byte-for-byte the old one.
    const peerDetailOpen: boolean = (this.activeTab === 1 && this.selectedPeer !== null) ||
      (this.peerPaneVisible() && this.selectedPeer !== null);
    const action: string = navigationBackDecision(
      this.accountLoginOpen,
      this.accountLoginBusy,
      this.accountLoginCommitting,
      this.activeTab === 2 && !this.showDiagnostics && this.configured && this.showSetupForm,
      this.activeTab === 2 && this.showDiagnostics,
      peerDetailOpen,
      this.activeTab === 2 && !this.showDiagnostics && this.routeSelectionOpen);
    if (action === 'account-webview') {
      this.cancelAccountLogin(false);
      return true;
    }
    if (action === 'cancel-account') {
      this.cancelAccountLogin(false);
      return true;
    }
    if (action === 'consume') {
      return true;
    }
    if (action === 'cancel-editor') {
      this.cancelConfigurationEdit();
      return true;
    }
    // 0.0.36 (k3 correction 4 / §E R6): on the wide branch the visible pane's
    // routing stack is the FIRST authority. It is consulted HERE — behind the
    // account/editor actions above (they own the whole window) and in front of the
    // page-level closes below — so the 返回 button inside the pane's detail body,
    // the system back key and the Esc key all take this one path, and the stack can
    // never be popped by one mechanism while another still thinks a page is open.
    // Nothing to close in the pane (e.g. the 对端 list with no peer selected) falls
    // through to the page's own rules unchanged.
    if (this.closeWidePaneRoute()) {
      return true;
    }
    if (action === 'close-diagnostics') {
      this.showDiagnostics = false;
      this.activeTab = this.detailStatusOriginTab;
      return true;
    }
    if (action === 'close-peer') {
      this.selectedPeer = null;
      return true;
    }
    if (action === 'close-route') {
      // 路由选择: an internal 设置 page. Back simply returns to 设置 — every change
      // was saved the moment the switch moved, so there is no draft to discard
      // and no connection operation to issue.
      this.routeSelectionOpen = false;
      return true;
    }
    return false;
  }

  onBackPress(): boolean {
    return this.closeVisibleSubflow();
  }

  // ---- lg+ 两栏外壳 (0.0.36 I1, 0.0.37 I2) -------------------------------------
  //
  // A RE-PARENTING, not a rewrite: connectionRail() renders TODAY'S homeTab() body,
  // the 对端 pane's navBar renders TODAY'S peerListBody() and its content area
  // renders TODAY'S peerDetailBody(), and the 设置 pane renders TODAY'S
  // settingsTab() body. The narrow branch (build()'s else, the Tabs with
  // barPosition End and the three bodies) keeps its information architecture:
  // bottom tabs, one column, no destination remapping.
  //
  // WIDTH BUDGET (NetBirdHarmonyLayout, 0.0.37 tier table): the rail is now
  // 240 / 280 / 320 vp by window tier and the pane's own Navigation splits at a
  // hard >= 600 vp (NavigationMode.Auto). The binding case is still the bottom of
  // the split shell — 240 + 600 = 840 — and the rail only grows where the pane has
  // 744 / 1120 vp to spare, so the split is live at EVERY width in the shell (the
  // k3 1.3 correction; with the design's original 320/320/360 the pane would need
  // 1000 vp and the bottom fifth of lg would run Stack-in-pane, blanking the list
  // on a row tap). For the same reason the pane carries NO outer horizontal
  // margin; from xl its content is indent-limited (maxWidth 1200, centred).
  //
  // The rail width, the pane's default destination and the visual scale are all
  // read from that pure module — nothing below re-derives a threshold.

  // ---- layout/state helpers the builders below read --------------------------

  /** True when the split shell (rail + pane) is mounted for the current width. */
  private wideLayout(): boolean {
    return paneLayoutOf(this.widthVp) === 'split';
  }

  /** The rail's tier width in vp (240 / 280 / 320) — the pure table's answer. */
  private railWidth(): number {
    return railWidthFor(this.widthVp);
  }

  /**
   * The pane's xl indent limit as a ConstraintSizeOptions: the pane's own 100%
   * below xl (no limit at all) and `maxWidth: 1200` from xl, so the pane centres
   * its content instead of stretching a card across a 2560 vp desktop window.
   */
  private paneConstraint(): ConstraintSizeOptions {
    const max: number = contentMaxWidthVp(this.widthVp);
    return { maxWidth: max > 0 ? max : '100%' };
  }

  /**
   * 0.0.38 (I3) C: the peer list column's width. I2 used Navigation's 240 vp
   * default, which is what truncated the names to "blkint…"; the pure table takes
   * everything the pane can give above the detail pane's minContentWidth (360) and
   * caps it at 420, so the detail keeps its 360 vp at the very bottom of the split
   * shell and the list is ~400 vp wide on a normal PC window.
   */
  private peerListNavBarWidth(): number {
    return peerListNavBarWidthFor(this.widthVp);
  }

  /**
   * 0.0.39 (I4) P0.2: at the split shell's compact rail tier the peer row is the
   * CONDENSED two-line form (chip + status text beside the IP). The narrow branch
   * is never condensed — its rows own the whole page width, so they keep I3's
   * shape. The decision is the pure peerRowCondensed(), not a width comparison
   * written here.
   */
  private peerRowCondensed(): boolean {
    return peerRowCondensed(this.widthVp);
  }

  /**
   * 0.0.39 (I4) P0.2: the detail pane's own minimum width, handed to Navigation's
   * minContentWidth. The framework clamps the real navBarWidth to
   * `pane - minContentWidth - divider`, so THIS number (320 at the compact tier,
   * the framework's 360 above it) is what decides how wide the list column really
   * becomes at the bottom of the shell.
   */
  private peerContentMinWidth(): number {
    return peerContentMinWidthVp(this.widthVp);
  }

  /**
   * 0.0.38 (I3) F: the search field's width. 0.0.48 (I13) — THE BOX, NOT A NUMBER.
   *
   * History: the wide branch was capped at 320 vp (PEER_SEARCH_MAX_WIDTH_VP) until
   * 0.0.41 (I6) §3 replaced the cap with the design's own column table minus the page
   * padding (peerListCardWidthVp of peerListNavBarWidth). That number is a MODEL of
   * the list column, and the framework does not have to render the model: navBarWidth
   * is only a REQUEST. Navigation's `maxNavBarWidth` defaults to **40% of the pane**
   * (SDK navigation.d.ts: "the maximum width defaults to 40% of the component width"),
   * and it wins whenever the requested column is above it.
   *
   * The owner's 0.0.47 PC frame is exactly that case. Its window is 1250 vp, so the
   * table asks for a 440 vp column, but the pane is 972 vp and 40% of it is 389 vp: the
   * RENDERED column is 389, the card (a `width('100%')` child of this page-padded
   * Column) is 357, and the field — still carrying the model's 408 vp — was 51 vp too
   * wide. This Column CENTRES an over-wide child, so the surplus split evenly: 25 vp of
   * overhang per side, of which the navBar's own clip showed the 16 vp page padding.
   * Measured in that frame: field border x 794/1387, card border x 819/1362,
   * placeholder glyph 804, peer-name glyph 843 (1.5214 px/vp) — the field one page
   * padding wide of the card on EACH side, its text (correctly padded by 15 vp from ITS
   * left border) 25 vp left of the row text axis.
   *
   * So the width is not derived, it is SHARED. On both branches the field is
   * `width('100%')` of this Column's content box — the SAME source as the List card
   * below it — so its outer left/right edge equals the card's at every window, whatever
   * the framework decides the column is. Its INNER text axis is the row's own constants
   * (see the `.padding` at the call site).
   *
   * 0.0.53 — THE 40% CEILING NO LONGER BITES, and that is a side effect worth stating:
   * the list column is the official 1:2 third of the content area now (323 vp at this
   * 1250 vp window), i.e. always under the framework's 40% ceiling (389 vp), so the
   * requested and the rendered column agree again at every window of the shell — except
   * the 840…939 vp ones, where the 280 vp floor is itself above 40% of a 600…700 vp
   * pane and the framework's own clamp may render less than requested. That is why this
   * field KEEPS sharing the box rather than returning to a derived number.
   */
  private peerSearchWidth(): Length {
    return '100%';
  }

  /**
   * 0.0.52 — the PAGE's horizontal padding (vp): 16 on the narrow branch, 24 on the
   * wide one. The pure module owns both numbers and the classifier (pagePaddingVp,
   * the same paneLayoutOf split), so a page margin cannot drift from the shell.
   */
  private pagePadding(): number {
    return pagePaddingVp(this.widthVp);
  }

  /**
   * 0.0.38 (I3) D: the settings column's width constraint — the pane's own 100%
   * below the cap, `maxWidth: 840` above it (the same 'no constraint' convention
   * paneConstraint() uses, so a cap that cannot bite is not written as one that
   * can). The capped column is CENTRED by the settings Scroll's own
   * align(Alignment.Top) — the same 缩进布局 alignment the xl pane uses.
   */
  private settingsConstraint(): ConstraintSizeOptions {
    const pane: number = this.wideLayout() ? splitPaneWidthVp(this.widthVp) : this.widthVp;
    const max: number = settingsContentMaxWidthVp(pane);
    return { maxWidth: max > 0 ? max : '100%' };
  }

  /**
   * 0.0.38 (I3) E: the RAIL's connection region — content height inside the
   * split shell, and 100% in the narrow shell, where homeTab() is a whole tab page
   * and must fill it. 0.0.42 (I7) §1: 'auto' is what lets the rail's ONE
   * layoutWeight(1) spacer (not the content) absorb the slack between the
   * top-anchored connection content and the bottom-pinned nav; a weighted filler
   * here would swallow that space instead and the spacer would never expand.
   */
  private homeBodyHeight(): Length {
    return this.wideLayout() ? 'auto' : '100%';
  }

  /**
   * 0.0.40 (I5) §2: the rail connection region's ceiling, in vp — the space the
   * rail really has above its bottom region (railConnectionMaxHeightVp), fed by the
   * height onRootAreaChange() measured. 0.0.39 (I4) used a flat 60 % of the rail,
   * which clipped the 详细状态 entry while slack sat under the card (the ASTRA
   * review's §2), so the percentage is gone.
   *
   * An unmeasured height (the first frame, before the root has reported its area)
   * answers '100%': no ceiling at all. The failure direction is deliberate — a card
   * that closes at its own bottom edge is right, a card cut in the middle of a row
   * is not.
   */
  private railConnectionMaxHeight(): Length {
    const railHeight: number = this.heightVp;
    if (!(railHeight > 0)) {
      return '100%';
    }
    return railConnectionMaxHeightVp(railHeight);
  }

  /**
   * The round connect control's diameter: 132 vp on the narrow shell (unchanged
   * from 0.0.36 — the phone keeps its size) and 104 vp inside the rail, where a
   * 132 vp circle would dominate a 240 vp column. One wide size rather than one
   * per rail tier, so the control does not jump while the window is dragged; 104
   * still holds 连接中… / 正在断开… at the label size below.
   */
  private connectButtonSize(): number {
    // 0.0.46 (I11): the two shells' geometry lives in NetBirdHarmonyLayout with the
    // label-ceiling arithmetic that reads it (connectLabelFitsDiscVp), so the disc's
    // size and its label cap cannot drift apart.
    return this.wideLayout() ? CONNECT_DISC_WIDE_SIZE_VP : CONNECT_DISC_NARROW_SIZE_VP;
  }

  private connectButtonFontSize(): number {
    // 0.0.46 (I11): fp, and its own cap — TYPE_SCALE_MAX_DISC (the disc's label is
    // part of a fixed circular control; see the scale note in the layout module).
    return this.wideLayout() ? CONNECT_DISC_WIDE_FONT_FP : CONNECT_DISC_NARROW_FONT_FP;
  }

  /**
   * 0.0.37 (I2) keyboard activation for the focusable custom rows: Enter,
   * Numpad-Enter and Space on the key-DOWN edge. `onClick` alone is not enough for
   * a plain Row (the framework synthesises a click for a Button, not for a
   * container), so the rail's navigation rows and the peer rows route the key here.
   */
  private isActivationKey(event: KeyEvent): boolean {
    if (event.type !== KeyType.Down) {
      return false;
    }
    return event.keyCode === KeyCode.KEYCODE_ENTER ||
      event.keyCode === KeyCode.KEYCODE_NUMPAD_ENTER ||
      event.keyCode === KeyCode.KEYCODE_SPACE;
  }

  /** The facts the pure default-pane rule needs, read from the live document. */
  private widePaneFacts(): WidePaneFacts {
    const facts: WidePaneFacts = {
      activeTab: this.activeTab,
      connected: this.fullyConnected(),
      needsLogin: this.loginRequired()
    };
    return facts;
  }

  /**
   * 0.0.37 state-driven default (see NetBirdHarmonyLayout.widePaneDestination):
   * the rail's selected item AND the pane's content are both decided by this one
   * number. An explicit choice (activeTab 1/2) wins for the session; with no
   * choice (activeTab 0) the pane follows the connection state.
   */
  private wideDestination(): number {
    return widePaneDestination(this.widePaneFacts());
  }

  /** `'login'` or `'connect'`: which guide the default pane renders. */
  private wideGuideKind(): string {
    return wideGuideKind(this.widePaneFacts());
  }

  /** True when the 对端 pane (list + in-pane detail) is the one on screen. */
  private peerPaneVisible(): boolean {
    return this.wideLayout() && this.wideDestination() === PANE_DEST_PEERS;
  }

  // The root container's width observer, shared by both branches: the mounted root
  // reports the page's area in vp, so a 2in1 freeform drag re-classifies the shell
  // frame by frame (a documented breakpoint trigger — no extra code path).
  // 0.0.40 (I5) §2: the same Area carries the height the rail's connection-region
  // ceiling is measured against (see railConnectionMaxHeight).
  private onRootAreaChange(newArea: Area): void {
    const width: number = newArea.width as number;
    const height: number = newArea.height as number;
    if (height > 0 && height !== this.heightVp) {
      this.heightVp = height;
    }
    if (width > 0 && width !== this.widthVp) {
      this.widthVp = width;
      // A window that just became wide enough shows the pane: make sure its route
      // stack is in a defined state before anything renders from it.
      this.syncWidePaneBaseRoutes();
    }
  }

  // The FIRST frame is already classified: the main window's current width in px,
  // converted with the display density. Fail-soft by construction — if the window
  // or the display API is unavailable, onAreaChange corrects the classification one
  // frame later (one mis-classified frame, never a crash and never a stuck layout).
  private seedWidthVp(): void {
    try {
      const host: common.Context | undefined = this.getUIContext().getHostContext();
      if (host === undefined) {
        return;
      }
      window.getLastWindow(host).then((mainWindow: window.Window): void => {
        const widthPx: number = mainWindow.getWindowProperties().windowRect.width;
        const widthVp: number = this.getUIContext().px2vp(widthPx);
        if (widthVp > 0) {
          this.widthVp = widthVp;
          this.syncWidePaneBaseRoutes();
        }
      }).catch((error: Error): void => {
        hilog.warn(DOMAIN, TAG, 'UI_WIDTH_SEED_FAILED|%{public}s', error.message);
      });
    } catch (error) {
      hilog.warn(DOMAIN, TAG, 'UI_WIDTH_SEED_SKIPPED|%{public}s', (error as Error).message);
    }
  }

  // 对端 pane: keep its route stack in step with what is on screen. Split mode shows
  // an EMPTY content area when the stack is empty, so the stack always carries the
  // pane's BASE route (the "no peer selected" page); a peer that was selected while
  // the narrow branch was showing keeps the same detail after the crossing, and a
  // detail closed on the narrow branch is dropped here rather than replayed.
  //
  // 0.0.37 (I2): the gate is the RESOLVED destination, not `activeTab === 1` — with
  // no explicit choice the pane shows the peer list whenever the tunnel is up, and
  // that list needs its base route exactly as the explicitly-chosen one does.
  private syncWidePaneBaseRoutes(): void {
    if (!this.peerPaneVisible()) {
      return;
    }
    this.ensurePeerPaneBaseRoute();
    const detailOpen: boolean = this.peersNavStack.size() > 1;
    if (this.selectedPeer !== null && !detailOpen) {
      this.peersNavStack.pushPath({ name: PEER_DETAIL_ROUTE });
    } else if (this.selectedPeer === null && detailOpen) {
      this.peersNavStack.pop();
    }
  }

  // The pane's base route, guaranteed whenever the 对端 pane is on screen — no
  // matter WHICH way it got there: an explicit rail tap (selectWideDestination), a
  // width change, or the state-driven default flipping to 对端 the moment the
  // tunnel comes up (activeTab is 0 then, and nothing else would have pushed a
  // route). peersPane() calls this from the Navigation's onAppear, which is the
  // one hook that fires exactly when that container is mounted, so the content
  // area can never be the blank "stack is empty" surface for the default pane.
  private ensurePeerPaneBaseRoute(): void {
    if (!this.peerPaneVisible()) {
      return;
    }
    if (this.peersNavStack.size() === 0) {
      this.peersNavStack.pushPath({ name: PEER_PANE_HOME_ROUTE });
    }
  }

  // The rail's two destination items. The state rule (k3 correction 2, extended by
  // I2): 主页 is the rail ITSELF — the connection block above is always visible —
  // so the rail has exactly two selectable items, and activeTab === 0 means "the
  // user has not chosen a destination": the pane then shows the state-driven
  // default (the peer list when connected, otherwise the guide). activeTab is never
  // mutated by a width crossing, so a window that narrows again puts 主页 back
  // exactly as the user left it.
  //
  // The destination semantics are the narrow bar's: leaving 对端 drops the
  // drill-down (`if (index !== 1) { this.selectedPeer = null; }` in the Tabs
  // onChange below), entering it starts at the list. That keeps activeTab's meaning
  // identical at every width — no state remap.
  private selectWideDestination(index: number): void {
    if (index === this.activeTab) {
      return;
    }
    this.activeTab = index;
    this.selectedPeer = null;
    this.peersNavStack.clear();
    this.syncWidePaneBaseRoutes();
  }

  // A row tap on the wide branch pushes the detail into the pane's content area —
  // the list keeps its node and its scroll position. On the narrow branch nothing
  // is pushed and today's page swap stays exactly as it was (see peerRow's onClick).
  private openPeerDetailRoute(): void {
    if (this.peersNavStack.size() === 0) {
      this.peersNavStack.pushPath({ name: PEER_PANE_HOME_ROUTE });
    }
    if (this.peersNavStack.size() === 1) {
      this.peersNavStack.pushPath({ name: PEER_DETAIL_ROUTE });
      return;
    }
    // A second row tap swaps the open detail in place: the stack stays one level
    // deep, so one back is always "back to the list view".
    this.peersNavStack.replacePath({ name: PEER_DETAIL_ROUTE });
  }

  // k3 correction 4 / §E R6 — the wide branch's ONE back authority, reached from
  // closeVisibleSubflow() and therefore from the detail's 返回 button, the system
  // back key and Esc alike. Only the VISIBLE destination's stack is consulted, and
  // only a real sub-view (an open peer detail) consumes the back: the pane's base
  // route is not a sub-view, so with no peer selected the decision falls through to
  // the page's own rules — exactly like back on the narrow 对端 list, which exits
  // normally. The settings stack is empty in this increment; the rule lives here so
  // that I3's 设置 sub-views are governed by the same single authority.
  //
  // 0.0.37 (I2): the 对端 gate is the RESOLVED pane, so a detail opened from the
  // state-driven default (activeTab 0) still consumes exactly one back.
  private closeWidePaneRoute(): boolean {
    if (!this.wideLayout()) {
      return false;
    }
    if (this.peerPaneVisible() && this.selectedPeer !== null && this.peersNavStack.size() > 0) {
      this.peersNavStack.pop();
      this.selectedPeer = null;
      return true;
    }
    if (this.wideDestination() === PANE_DEST_SETTINGS && this.settingsNavStack.size() > 0) {
      this.settingsNavStack.pop();
      return true;
    }
    return false;
  }

  @Builder
  wideShell() {
    Row() {
      this.connectionRail()
      this.contentPane()
    }
    .width('100%')
    .height('100%')
    .backgroundColor($r('app.color.nb_page_background'))
    .onAreaChange((_oldArea: Area, newArea: Area): void => {
      this.onRootAreaChange(newArea);
    })
  }

  @Builder
  connectionRail() {
    Column() {
      // TODAY'S 主页 body, re-parented unchanged. 0.0.38 (I3) E made it CONTENT
      // height here (homeBodyHeight() → 'auto'), not a weighted filler.
      //
      // 0.0.42 (I7) §1 — THE OWNER'S TWO DECISIONS IN ONE COLUMN: the connection
      // content stays TOP-ANCHORED (I6) and the 对端/设置 block is PINNED TO THE
      // BOTTOM with 24 vp under it (RAIL_NAV_BOTTOM_PADDING_VP).
      //   * top — unchanged from I6: the wordmark's top edge is RAIL_TOP_GAP_VP =
      //     24 vp below the rail's top (the page padding 16 + the wordmark's 8);
      //   * middle — ONE layoutWeight(1) spacer carries the whole slack, placed
      //     AFTER the connection block, so the empty space ends up between the
      //     connection content and the nav. That is the owner's explicit choice;
      //   * bottom — the 1 vp region seam, the destination block (8 vp pad + two
      //     48 vp rows + 4 vp) and the 24 vp bottom padding.
      // I6's "content then nav immediately below" arrangement is gone, and I4's
      // shape (two EQUAL spacers around the content, i.e. vertical centring) is NOT
      // re-introduced: there is exactly ONE spacer, below the content, none above.
      // The card→row distance is therefore RAIL_DESTINATION_GAP_VP (9 vp) at its
      // MINIMUM and 9 vp + the spacer in every window that has slack.
      //
      // A SHORT window does not regress: the ceiling below is measured against the
      // RAIL's height (railConnectionMaxHeight → railConnectionMaxHeightVp) and that
      // budget now includes the pinned nav's 24 vp bottom padding, so the connection
      // region's own Scroll gives way first and the nav is never pushed out or
      // clipped; the weighted spacer collapses to 0 before anything else moves.
      //
      // The identity block stays a DIRECT child of the rail: it was a percentage cap
      // in I4, and a percentage resolves against the PARENT's height — nested one
      // level deeper it resolved against the leftover space instead and the block's
      // own Scroll clipped the 详细状态 entry (19:45 device capture). It is now an
      // absolute ceiling measured against the rail, which is the same reason it must
      // stay here: the ceiling is expressed in the RAIL's height.
      Column() {
        this.homeTab()
      }
      .width('100%')
      .height('auto')
      .constraintSize({ maxHeight: this.railConnectionMaxHeight() })
      // 0.0.42 (I7) §1: the rail's ONE flexible spacer — all of the slack, between
      // the connection content above and the pinned nav below. Deliberately the only
      // weighted child: a second one above the content would centre it again (I4).
      Column()
        .width('100%')
        .layoutWeight(1)
      // Region boundary (0.0.37): the connection block above is the app's live
      // state and scrolls on its own; the navigation block below never moves. The
      // 1 vp role stroke is what makes the two regions read as two groups instead
      // of one column of text. 0.0.42 (I7) §1 keeps it directly above the nav — it
      // is the pinned block's own top edge, not a rule left floating under the card.
      Row() {
        Row()
          .width('100%')
          .height(1)
          .backgroundColor($r('app.color.nb_card_border'))
      }
      .width('100%')
      .padding({ left: RAIL_DESTINATIONS_PADDING_VP, right: RAIL_DESTINATIONS_PADDING_VP })
      this.railDestinations()
    }
    // 0.0.37 (I2) DYNAMIC RAIL: the width follows the window tier (240 / 280 /
    // 320 vp — NetBirdHarmonyLayout's table), and the pane's Navigation auto-split
    // stays valid at every one of them.
    .width(this.railWidth())
    .height('100%')
    // 0.0.39 (I4) P1.8 (review §1.3): the rail and the pane share ONE background
    // colour (nb_page_background), so the seam between them was invisible and the
    // list column appeared to start from nowhere. A 1 vp right edge in the same
    // role stroke every card already carries draws the boundary without inventing a
    // second surface — and the border is INSIDE the rail's width, so the pane's own
    // geometry is untouched.
    .border({ width: { right: RAIL_SEAM_WIDTH_VP }, color: $r('app.color.nb_card_border') })
    .backgroundColor($r('app.color.nb_page_background'))
  }

  @Builder
  railDestinations() {
    // The rail's NAVIGATION BLOCK, PINNED TO THE BOTTOM of the rail (0.0.42 (I7)
    // §1, the product owner's choice over I6's "nav directly under the content").
    // The deliberate relationship is unchanged in spirit: the connection surface
    // owns the TOP of the column — it is the app's identity and the one thing that
    // must never scroll away — while the first-level destinations keep a stable,
    // thumb-reachable position at the block's other end, 24 vp
    // (RAIL_NAV_BOTTOM_PADDING_VP) above the rail's bottom edge. The space that
    // separates the two groups is the rail's slack, carried by the ONE
    // layoutWeight(1) spacer in connectionRail, so the void sits BETWEEN them and
    // never above the wordmark (I4's centring) nor under the nav (I6).
    //
    // 0.0.40 (I5) §6 (review §6, agreed with the product owner before this run):
    // the 导航 CAPTION IS GONE. It named a group of exactly two rows and cost a
    // text line plus 4 vp in a 240 vp column; the 1 vp boundary above already says
    // "another region starts here" and the rows say what they are. What it leaves
    // behind is the row geometry, which now comes from the module's own numbers
    // (RAIL_NAV_ROW_HEIGHT_VP / RAIL_NAV_ROW_GAP_VP / the two paddings plus I7's
    // 24 vp bottom padding) — the same numbers RAIL_DESTINATIONS_HEIGHT_VP sums to
    // 133 vp, i.e. the space the connection region's ceiling is measured against,
    // which is what keeps this block on screen in a short window.
    //
    // 48 vp rows with a 3 vp selected accent bar (a clear selected state that does
    // not depend on colour alone), a hover tint from the framework's own
    // hoverEffect plus an explicit hover background, focus and a tab order. Both
    // rows are written INLINE, not as a @Builder(index, label): a @Builder with two
    // or more by-value parameters never refreshes in ArkUI (the 0.0.35 statusDot
    // defect), and every attribute below is a function of observed state.
    Column({ space: RAIL_NAV_ROW_GAP_VP }) {
      Row() {
        Row()
          .width(RAIL_NAV_BAR_WIDTH_VP)
          .height(20)
          .borderRadius(2)
          .backgroundColor(this.wideDestination() === PANE_DEST_PEERS
            ? $r('app.color.nb_primary') : Color.Transparent)
        Text('对端')
          .fontSize(TYPE_SECTION_TITLE_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontWeight(this.wideDestination() === PANE_DEST_PEERS
            ? FontWeight.Medium : FontWeight.Normal)
          .fontColor(this.wideDestination() === PANE_DEST_PEERS
            ? $r('app.color.nb_primary') : $r('app.color.nb_text_primary'))
          .layoutWeight(1)
          .margin({ left: RAIL_NAV_LABEL_GAP_VP })
      }
      .width('100%')
      .height(RAIL_NAV_ROW_HEIGHT_VP)
      .padding({ left: RAIL_NAV_ROW_PADDING_VP, right: 12 })
      .borderRadius(12)
      // 0.0.53 — the row has THREE states and the keyboard's is one of them: a
      // hover tints it to the card surface, a selection keeps that surface AND the 1 vp
      // card stroke, and FOCUS paints the stroke in the action role (the border is
      // always 1 vp wide, so focus cannot move the row by a pixel).
      .backgroundColor(this.wideDestination() === PANE_DEST_PEERS ||
        this.hoveredDestination === PANE_DEST_PEERS ||
        this.focusedDestination === PANE_DEST_PEERS
        ? $r('app.color.nb_card_background') : $r('app.color.nb_page_background'))
      .border({
        width: 1,
        color: this.focusedDestination === PANE_DEST_PEERS
          ? $r('app.color.nb_primary')
          : this.wideDestination() === PANE_DEST_PEERS
            ? $r('app.color.nb_card_border') : Color.Transparent
      })
      .hoverEffect(HoverEffect.Highlight)
      .focusable(true)
      .tabIndex(2)
      .onFocus((): void => {
        this.focusedDestination = PANE_DEST_PEERS;
      })
      .onBlur((): void => {
        if (this.focusedDestination === PANE_DEST_PEERS) {
          this.focusedDestination = -1;
        }
      })
      .onHover((isHover: boolean): void => {
        // Only clears when THIS row is the one currently tinted: a leave event that
        // arrives after the other row's enter event must not clear that row.
        if (isHover) {
          this.hoveredDestination = PANE_DEST_PEERS;
        } else if (this.hoveredDestination === PANE_DEST_PEERS) {
          this.hoveredDestination = PANE_DEST_GUIDE;
        }
      })
      .onKeyEvent((event: KeyEvent): void => {
        if (this.isActivationKey(event)) {
          this.selectWideDestination(PANE_DEST_PEERS);
        }
      })
      .onClick((): void => {
        this.selectWideDestination(PANE_DEST_PEERS);
      })
      Row() {
        Row()
          .width(RAIL_NAV_BAR_WIDTH_VP)
          .height(20)
          .borderRadius(2)
          .backgroundColor(this.wideDestination() === PANE_DEST_SETTINGS
            ? $r('app.color.nb_primary') : Color.Transparent)
        Text('设置')
          .fontSize(TYPE_SECTION_TITLE_FP)
          .maxFontScale(TYPE_SCALE_MAX_ROW)
          .fontWeight(this.wideDestination() === PANE_DEST_SETTINGS
            ? FontWeight.Medium : FontWeight.Normal)
          .fontColor(this.wideDestination() === PANE_DEST_SETTINGS
            ? $r('app.color.nb_primary') : $r('app.color.nb_text_primary'))
          .layoutWeight(1)
          .margin({ left: RAIL_NAV_LABEL_GAP_VP })
      }
      .width('100%')
      .height(RAIL_NAV_ROW_HEIGHT_VP)
      .padding({ left: RAIL_NAV_ROW_PADDING_VP, right: 12 })
      .borderRadius(12)
      // 0.0.53 — the same three states as 对端 above (hover / selected / FOCUS), one
      // language for both rows.
      .backgroundColor(this.wideDestination() === PANE_DEST_SETTINGS ||
        this.hoveredDestination === PANE_DEST_SETTINGS ||
        this.focusedDestination === PANE_DEST_SETTINGS
        ? $r('app.color.nb_card_background') : $r('app.color.nb_page_background'))
      .border({
        width: 1,
        color: this.focusedDestination === PANE_DEST_SETTINGS
          ? $r('app.color.nb_primary')
          : this.wideDestination() === PANE_DEST_SETTINGS
            ? $r('app.color.nb_card_border') : Color.Transparent
      })
      .hoverEffect(HoverEffect.Highlight)
      .focusable(true)
      .tabIndex(3)
      .onFocus((): void => {
        this.focusedDestination = PANE_DEST_SETTINGS;
      })
      .onBlur((): void => {
        if (this.focusedDestination === PANE_DEST_SETTINGS) {
          this.focusedDestination = -1;
        }
      })
      .onHover((isHover: boolean): void => {
        if (isHover) {
          this.hoveredDestination = PANE_DEST_SETTINGS;
        } else if (this.hoveredDestination === PANE_DEST_SETTINGS) {
          this.hoveredDestination = PANE_DEST_GUIDE;
        }
      })
      .onKeyEvent((event: KeyEvent): void => {
        if (this.isActivationKey(event)) {
          this.selectWideDestination(PANE_DEST_SETTINGS);
        }
      })
      .onClick((): void => {
        this.selectWideDestination(PANE_DEST_SETTINGS);
      })
    }
    .width('100%')
    // 0.0.39 (I4) P1.8 (review §5.1): the block's own padding is the axis minus the
    // card padding, so the accent bar is at the block edge and its label 13 vp later
    // lands on the same 32 vp the card's text does. I5 removed the caption that used
    // to add RAIL_CARD_PADDING_VP back on top of this; the label's axis is unchanged.
    // 0.0.42 (I7) §1: the bottom padding is the OWNER's 24 vp
    // (RAIL_NAV_BOTTOM_PADDING_VP) — the pinned block's distance to the rail's
    // bottom edge, and part of the ceiling's bottom-region budget.
    .padding({
      left: RAIL_DESTINATIONS_PADDING_VP, right: RAIL_DESTINATIONS_PADDING_VP,
      top: RAIL_DESTINATIONS_PAD_TOP_VP, bottom: RAIL_NAV_BOTTOM_PADDING_VP
    })
  }

  @Builder
  contentPane() {
    Row() {
      Column() {
        // k3 correction 4 / §E R6: one container PER destination, each with its own
        // NavPathStack — a live Navigation's mode/hideNavBar is never flipped between
        // destinations, and two destinations' routes never share one stack.
        //
        // 0.0.37 (I2) STATE-DRIVEN DEFAULT: the branch is this.wideDestination(),
        // not raw activeTab. With no explicit user choice that number follows the
        // connection state (对端 when the tunnel is fully up, otherwise the guide
        // for the state), and activeTab itself is NEVER mutated — so crossing back
        // to a narrow window still restores 主页 exactly (k3 correction 2).
        if (this.wideDestination() === PANE_DEST_PEERS) {
          this.peersPane()
        } else if (this.wideDestination() === PANE_DEST_SETTINGS) {
          this.settingsPane()
        } else {
          this.wideGuidePane()
        }
      }
      .width('100%')
      .height('100%')
      // From xl the pane is indent-limited (maxWidth 1200); below xl the
      // constraint is empty and the pane fills the row.
      .constraintSize(this.paneConstraint())
    }
    .layoutWeight(1)
    .height('100%')
    // 缩进布局: the limited pane is CENTRED in the space the rail left.
    .justifyContent(FlexAlign.Center)
    .backgroundColor($r('app.color.nb_page_background'))
  }

  @Builder
  peersPane() {
    // The Navigation's own children ARE its navBar content ("新闻主页内容会放到左侧
    // NavBar中", Navigation分栏开发), so TODAY'S list body becomes the fixed pane and
    // the pushed NavDestination is the detail: the list stays mounted with its
    // scroll position while the detail is open.
    //
    // mode(Auto), not Split: the framework's own >= 600 vp rule then governs the
    // pane, and NetBirdHarmonyLayout's tier table guarantees the pane is never
    // below it — 600 vp at the very bottom of lg, 744 vp from 1024, 1120 vp from
    // 1440. If our classifier and the framework ever disagree the pane degrades to
    // today's list-then-detail behaviour instead of showing a broken split.
    Navigation(this.peersNavStack) {
      this.peerListBody()
    }
    .navDestination(this.peerPaneDestination)
    .mode(NavigationMode.Auto)
    // 0.0.38 (I3) C: not the framework's 240 vp default any more — the list column
    // takes what the pane can spare above the detail's minContentWidth, capped
    // (peerListNavBarWidth → NetBirdHarmonyLayout.peerListNavBarWidthVp). The
    // 240 + 600 arithmetic below still holds at the bottom of the shell.
    .navBarWidth(this.peerListNavBarWidth())
    // 0.0.39 (I4) P0.2: the reservation is TIERED too. Navigation clamps the real
    // navBarWidth to `pane - minContentWidth - divider`, so this number is what
    // decides how wide the list column becomes at the bottom of the shell: 320 at
    // the compact tier (the pane's 600 vp then splits 280 list / 320 detail, which
    // is what lets a real fqdn fit) and the framework's own 360 above it.
    .minContentWidth(this.peerContentMinWidth())
    .hideTitleBar(true)
    .width('100%')
    .height('100%')
    // 0.0.37 (I2): the base route must exist whichever way this pane appeared —
    // including the state-driven default, where activeTab is still 0 and nothing
    // else would have pushed it. onAppear fires exactly when this container mounts,
    // so the content area can never be the blank "empty stack" surface.
    .onAppear((): void => {
      this.ensurePeerPaneBaseRoute();
    })
    // 0.0.53 — the rail's DESTINATION switch is this pane's own conditional mount
    // (contentPane), so it enters/leaves with the shared transition too.
    .transition(paneTransition())
  }

  // The pane's pushed pages. ONE parameter, not two: the official example's shape
  // (`@Builder PageMap(name: string)`, .navDestination(this.PageMap)), and a
  // @Builder whose parameters are all by-value does not refresh when they change.
  @Builder
  peerPaneDestination(name: string) {
    if (name === PEER_DETAIL_ROUTE) {
      NavDestination() {
        this.peerDetailBody()
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.nb_page_background'))
    } else if (name === PEER_PANE_HOME_ROUTE) {
      NavDestination() {
        this.connectionOverviewPane()
      }
      .hideTitleBar(true)
      .backgroundColor($r('app.color.nb_page_background'))
    }
  }

  @Builder
  settingsPane() {
    // 设置 is ONE column inside the pane. mode(Stack) is what makes it full width —
    // under mode(Auto) a 600 vp pane would split it into a 240 vp navBar plus an
    // empty content area.
    //
    // hideNavBar is deliberately FALSE here, against the design's original wording:
    // with hideNavBar(true) a Navigation hides this page and shows the top
    // NavDestination instead ("if the navigation destination page is in the routing
    // stack, it is moved to the top of the stack and displayed. Otherwise, a blank
    // page is displayed." — navigation.d.ts hideNavBar), and this increment pushes
    // nothing onto the settings stack, so the pane would be blank. mode(Stack)
    // already delivers the full-width single column I3 needs; writing it explicitly
    // makes the decision greppable.
    Navigation(this.settingsNavStack) {
      this.settingsTab()
    }
    .mode(NavigationMode.Stack)
    .hideNavBar(false)
    .hideTitleBar(true)
    .width('100%')
    .height('100%')
    .backgroundColor($r('app.color.nb_page_background'))
    // 0.0.53 — the same destination-switch transition as 对端's pane.
    .transition(paneTransition())
  }

  // 0.0.37 (I2) — THE STATE-DRIVEN DEFAULT PANE. Shown when the user has NOT
  // chosen a destination and the tunnel is not fully up, i.e. exactly when an
  // empty peer list would be the least useful thing to show. It is a real block,
  // not the I1 placeholder line ("选择左侧的「对端」或「设置」"):
  //
  //   needs-login            → 需要登录 + the reason + the ACCOUNT LOGIN entry
  //                            (beginConnectLogin — the SAME flow the rail's
  //                            connect tap and 设置's 登录并连接 run; no new
  //                            mechanism) + 去设置 to change credentials
  //   未连接 / 连接中… /      → the honest state text + 上一次失败原因 when one is
  //     正在断开…              recorded + how to connect. The connect CONTROL stays
  //                            in the rail (the phone has it on the 主页 tab), so
  //                            the guide points at it instead of duplicating it.
  //   尚未配置服务器           → 去设置, because there is nothing to connect with yet.
  //
  // 0.0.40 (I5) §5 (the ASTRA review's §5 / (c)): the pane was ONE small card
  // floating in the middle of the large empty area — "更像孤立通知 … 缺少页面归属"
  // — so it is now a real 对端 WORKSPACE, composed exactly like the connected one:
  //
  //   * the SAME header block the peer list opens with (对端 at TYPE_PAGE_TITLE_FP /
  //     Bold, then a 14 vp secondary caption line, the same 8 vp top margin, the same
  //     16 vp page padding). A header that moves when the tunnel comes up is what
  //     made the empty state read as a different page; this one does not move.
  //   * then — 72 vp below it — a BORDERLESS, width-capped block carrying the state
  //     text, the guidance and (when they exist) the login entry / 去设置. No card
  //     fill, no stroke, no centring: the review asked for exactly that ("去掉现在的
  //     小卡片底色和描边"), so the whitespace reads as the page's own.
  //
  // The state text stays state-driven (this.stateText()) and the connect CONTROL
  // stays in the rail — nothing about the pane's rule changed, only its composition.
  // The review's suggested 40 vp symbol is deliberately NOT added: `sys.symbol.*` is
  // not enumerated in this SDK (the same reason I4 skipped the search field's
  // magnifier), and the app's own verdict dot already carries the state colour.
  @Builder
  wideGuidePane() {
    Scroll() {
      Column() {
        // The SAME header as peerListBody's (title + one caption line), so the page
        // starts in the same place whether the tunnel is up or down.
        // 0.0.52: the title is the same 32 fp Bold large title the list page opens
        // with (the count chip has no business here — there is no list to count).
        Column({ space: 2 }) {
          Text('对端')
            .fontSize(TYPE_LARGE_TITLE_FP)
            .fontWeight(FontWeight.Bold)
            .fontColor($r('app.color.nb_text_primary'))
            .width('100%')
          Text('连接后可在此搜索对端并查看详情。')
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_text_secondary'))
            .width('100%')
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
        }
        .width('100%')
        .alignItems(HorizontalAlign.Start)
        .margin({ top: 8 })
        // The empty state: the state verdict, the guidance, the entries.
        Column({ space: 16 }) {
          Row({ space: 10 }) {
            Circle({ width: 12, height: 12 })
              .fill(this.stateColor())
            Text(this.configured ? this.stateText() : '尚未配置服务器')
              .fontSize(TYPE_PAGE_TITLE_FP)
              .fontWeight(FontWeight.Medium)
              .fontColor(this.stateColor())
              .layoutWeight(1)
              .maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
          }
          .width('100%')
          // 0.0.37: 上一次失败原因, when one is recorded — and only when it says
          // something the headline does not (for needs-login lastErrorLine() IS
          // 需要登录, the headline).
          if (this.lastErrorLine().length > 0 && this.lastErrorLine() !== this.stateText()) {
            Text(this.lastErrorLine())
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_status_error'))
              .width('100%')
              .maxLines(3)
          }
          if (this.wideGuideKind() === GUIDE_LOGIN) {
            Text('账户会话已过期或本设备未在管理端注册。重新登录后即可连接；连接成功后这里会显示对端列表。')
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_text_secondary'))
              .width('100%')
              .lineHeight(GUIDE_BODY_LINE_HEIGHT_FP)
              .maxLines(3)
            Button(this.accountLoginBusy ? '正在登录…' : '账户登录')
              .fontSize(TYPE_CAPTION_FP)
              .maxFontScale(TYPE_SCALE_MAX_ROW)
              .height(44)
              .width('100%')
              .backgroundColor($r('app.color.nb_primary'))
              .fontColor($r('app.color.nb_on_primary'))
              .enabled(!this.accountLoginBusy)
              .hoverEffect(HoverEffect.Highlight)
              .focusable(true)
              .onClick((): void => {
                this.beginConnectLogin();
              })
          } else {
            Text(this.configured
              ? '连接开关位于左栏，点按圆形按钮即可连接。连接成功后这里会显示对端列表。'
              : '请先在「设置」中填写管理服务器地址与 Setup Key，完成后再连接。')
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_text_secondary'))
              .width('100%')
              .lineHeight(GUIDE_BODY_LINE_HEIGHT_FP)
              .maxLines(3)
          }
          if (!this.configured || this.wideGuideKind() === GUIDE_LOGIN) {
            Button('去设置')
              .fontSize(TYPE_CAPTION_FP)
              .maxFontScale(TYPE_SCALE_MAX_ROW)
              .height(44)
              .width('100%')
              // The app's existing SECONDARY action role (the same pair 对端详情's
              // 返回 uses), not a hand-rolled outline: one neutral fill + its explicit
              // on-role ink, from the base/dark palette.
              .backgroundColor($r('app.color.nb_neutral_button_background'))
              .fontColor($r('app.color.nb_on_neutral_button'))
              .hoverEffect(HoverEffect.Highlight)
              .focusable(true)
              .onClick((): void => {
                this.activeTab = 2;
              })
          }
        }
        .width('100%')
        // The review's width rule (min(avail - 64, 480)): at the split shell's floor
        // the pane's content box is 568 vp, so the 480 cap IS the minimum here.
        .constraintSize({ maxWidth: GUIDE_EMPTY_MAX_WIDTH_VP })
        .margin({ top: GUIDE_BLOCK_TOP_GAP_VP })
        .alignItems(HorizontalAlign.Start)
      }
      .width('100%')
      // 0.0.52: the official page margin (16 narrow / 24 wide).
      .padding(this.pagePadding())
      .alignItems(HorizontalAlign.Start)
    }
    .width('100%')
    .height('100%')
    // A short window scrolls the guide rather than clipping it (the same rule as
    // the peer list and the overview pane beside it).
    .align(Alignment.Top)
    .scrollBar(this.wideLayout() ? BarState.Auto : BarState.Off)
    .backgroundColor($r('app.color.nb_page_background'))
    // 0.0.53 — the guide is a CONDITIONAL pane (contentPane's last branch), so the
    // connection coming up fades it out under the peer list instead of cutting.
    .transition(paneTransition())
  }

  // 0.0.38 (I3) A — THE PANE'S "NO PEER SELECTED" PAGE: a real 连接概览, not the
  // centred hint I2 shipped ("选择一个对端查看详情"). With the tunnel up it is the
  // pane's DEFAULT page (see widePaneDestination), so it is the first thing a
  // connected user sees.
  //
  // 0.0.39 (I4) P0.4 — the review's §1.4 content spec, implemented with its own
  // non-duplication guard:
  //
  //   hero    the own NetBird IP (20 vp) and 域名 (15 vp)
  //   tiles   已连接 / 直连 / 中继, equal width, 96 vp tall, number 24 vp Medium
  //   中继    the relay actually in use (the document's own session URL)
  //   离线    up to OVERVIEW_OFFLINE_MAX_ROWS offline peers (name + last seen)
  //   error   the recorded last error, only when there IS one
  //
  // THE GUARD: the rail owns the CONTROL and the VERDICT, so this pane renders NO
  // connect control at all and I3's verdict row (state dot + state colour + state
  // text) is GONE — the rail's status card already carries both, and a pane that
  // repeats them is the duplication the review warned about. What is left is the
  // numbers, the relay, the offline list and the error.
  //
  // Every item is still policy-gated by the pure overviewRowKeys, so the I3 rule
  // survives: a fact the document did not carry produces NO row rather than a row
  // saying 未知, and there is no invented zero. The one added key is OV_ROW_NONE,
  // for the case where the pane is reachable with nothing at all to show (an
  // explicit 对端 choice while the tunnel is down) — a pane that is only a title
  // would read as a broken page.
  @Builder
  connectionOverviewPane() {
    Scroll() {
      Column({ space: 12 }) {
        Text('连接概览')
          .fontSize(TYPE_PAGE_TITLE_FP)
          .fontWeight(FontWeight.Bold)
          .fontColor($r('app.color.nb_text_primary'))
          .width('100%')
          .margin({ top: 8 })
        // ---- the hero: the own overlay address, then the fqdn ----
        if (this.overviewHas(OV_HERO_ADDRESS)) {
          Text(this.homeAddressText())
            .fontSize(TYPE_PAGE_TITLE_FP)
            .fontWeight(FontWeight.Medium)
            .fontColor($r('app.color.nb_text_primary'))
            .width('100%')
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
        }
        if (this.overviewHas(OV_HERO_FQDN)) {
          Text(this.homeFqdnText())
            .fontSize(TYPE_BODY_FP)
            .fontColor($r('app.color.nb_text_secondary'))
            .width('100%')
            .maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
        }
        // ---- the three stat tiles, one row, equal width ----
        // Each tile is written INLINE and reads the live document through method
        // calls: a @Builder(label, value) with two by-value arguments is frozen at
        // mount in ArkUI (the 0.0.35 defect), and these three counts move on every
        // publication.
        if (this.overviewHas(OV_TILE_CONNECTED)) {
          Row({ space: 8 }) {
            Column({ space: 4 }) {
              Text(`${onlinePeerCount(this.peersList())}/${this.peersList().length}`)
                .fontSize(TYPE_STAT_VALUE_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontWeight(FontWeight.Medium)
                .fontColor($r('app.color.nb_text_primary'))
                .maxLines(1)
              Text('已连接')
                .fontSize(TYPE_CAPTION_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontColor($r('app.color.nb_text_muted'))
                .maxLines(1)
            }
            .layoutWeight(1)
            .height(OVERVIEW_TILE_HEIGHT_VP)
            .justifyContent(FlexAlign.Center)
            .borderRadius(16)
            .border({ width: 1, color: $r('app.color.nb_card_border') })
            .backgroundColor($r('app.color.nb_card_background'))
            Column({ space: 4 }) {
              Text(`${this.overviewDirectCount()}`)
                .fontSize(TYPE_STAT_VALUE_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontWeight(FontWeight.Medium)
                .fontColor($r('app.color.nb_text_primary'))
                .maxLines(1)
              Text('直连')
                .fontSize(TYPE_CAPTION_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontColor($r('app.color.nb_text_muted'))
                .maxLines(1)
            }
            .layoutWeight(1)
            .height(OVERVIEW_TILE_HEIGHT_VP)
            .justifyContent(FlexAlign.Center)
            .borderRadius(16)
            .border({ width: 1, color: $r('app.color.nb_card_border') })
            .backgroundColor($r('app.color.nb_card_background'))
            Column({ space: 4 }) {
              Text(`${this.overviewRelayCount()}`)
                .fontSize(TYPE_STAT_VALUE_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontWeight(FontWeight.Medium)
                .fontColor($r('app.color.nb_text_primary'))
                .maxLines(1)
              Text('中继')
                .fontSize(TYPE_CAPTION_FP)
                .maxFontScale(TYPE_SCALE_MAX_ROW)
                .fontColor($r('app.color.nb_text_muted'))
                .maxLines(1)
            }
            .layoutWeight(1)
            .height(OVERVIEW_TILE_HEIGHT_VP)
            .justifyContent(FlexAlign.Center)
            .borderRadius(16)
            .border({ width: 1, color: $r('app.color.nb_card_border') })
            .backgroundColor($r('app.color.nb_card_background'))
          }
          .width('100%')
        }
        // ---- the relay actually in use ----
        if (this.overviewHas(OV_ROW_RELAY_IN_USE)) {
          Column({ space: 2 }) {
            Text('中继')
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_text_muted'))
              .width('100%')
            Text(this.relayUrlText())
              .fontSize(TYPE_BODY_FP)
              .fontColor($r('app.color.nb_text_secondary'))
              .width('100%')
              .maxLines(2)
              .textOverflow({ overflow: TextOverflow.Ellipsis })
          }
          .width('100%')
          .alignItems(HorizontalAlign.Start)
        }
        // ---- the offline peers (management's own verdict, capped) ----
        if (this.overviewHas(OV_ROW_OFFLINE)) {
          Column({ space: 6 }) {
            Text(`离线对端（${this.overviewOfflineCount()}）`)
              .fontSize(TYPE_CAPTION_FP)
              .fontColor($r('app.color.nb_text_muted'))
              .width('100%')
            // The key is peerRowKey, which carries every field these rows render —
            // including the 最近握手 stamp the last-seen text is made of (see
            // NetBirdUiModel.peerRowKey), so a changed row is rebuilt and an
            // unchanged one keeps its node.
            ForEach(this.overviewOfflinePeers(), (peer: UiPeerEntry) => {
              Row({ space: 8 }) {
                Text(peer.name)
                  .fontSize(TYPE_BODY_FP)
                  .fontColor($r('app.color.nb_text_secondary'))
                  .layoutWeight(1)
                  .maxLines(1)
                  .textOverflow({ overflow: TextOverflow.Ellipsis })
                Text(lastHandshakeText(peer.last_handshake_s))
                  .fontSize(TYPE_CAPTION_FP)
                  .fontColor($r('app.color.nb_text_muted'))
                  .maxLines(1)
              }
              .width('100%')
              .alignItems(VerticalAlign.Center)
            }, (peer: UiPeerEntry) => peerRowKey(peer))
          }
          .width('100%')
          .alignItems(HorizontalAlign.Start)
        }
        // ---- the recorded last error, only when one exists ----
        if (this.overviewHas(OV_ROW_ERROR)) {
          Text(this.lastErrorLine())
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_status_error'))
            .width('100%')
            .maxLines(3)
        }
        // ---- nothing to show yet (an explicit 对端 choice with the tunnel down) ----
        if (this.overviewHas(OV_ROW_NONE)) {
          Text('连接后可在此查看本机 IP、对端与中继数据。')
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_text_muted'))
            .width('100%')
            .maxLines(2)
        }
      }
      .width('100%')
      .constraintSize({ maxWidth: OVERVIEW_CONTENT_MAX_WIDTH_VP })
      // 0.0.52: the official page margin (16 narrow / 24 wide).
      .padding(this.pagePadding())
      .alignItems(HorizontalAlign.Start)
    }
    .width('100%')
    .height('100%')
    .align(Alignment.Top)
    .scrollBar(this.wideLayout() ? BarState.Auto : BarState.Off)
    .backgroundColor($r('app.color.nb_page_background'))
    // 0.0.53 — the overview is the pane's BASE route, so it enters with the same
    // transition as the detail beside it.
    .transition(paneTransition())
  }

  // ---- 后台保活（实验，方案 A）-------------------------------------------------
  //
  // ONE switch, written through at once, with the page's own one-line explanation
  // of what it does and of the visible price (a permanent notification). The row
  // carries no diagnostic and no status: everything the switch changes is decided
  // by the pure policy and reported by the adapter.

  @Builder
  keepAliveCard() {
    Row({ space: 12 }) {
      Column({ space: 2 }) {
        Text('后台保活（实验）')
          .fontSize(TYPE_SECTION_TITLE_FP)
          .fontColor($r('app.color.nb_text_primary'))
        Text('通过系统长时任务保持 VPN 在后台运行，通知栏会常驻流量通知')
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_text_muted'))
      }
      .layoutWeight(1)
      .alignItems(HorizontalAlign.Start)
      Toggle({ type: ToggleType.Switch, isOn: this.bgKeepAliveEnabled })
        .selectedColor($r('app.color.nb_primary'))
        .onChange((isOn: boolean): void => {
          // The callback carries the NEW switch value: act only on a REAL change,
          // so a re-emitted value (re-render, duplicate platform event, a
          // programmatic callback) cannot flip the switch under the user.
          if (isOn !== this.bgKeepAliveEnabled) {
            this.onKeepAliveToggle(isOn);
          }
        })
    }
    .width('100%')
    .padding(16)
    .borderRadius(16)
    // 0.0.37 (I2): the same role stroke as every other card (see the rail's
    // status card), so a card stays a card in dark mode.
    .border({ width: 1, color: $r('app.color.nb_card_border') })
    .backgroundColor($r('app.color.nb_card_background'))
  }

  // ---- S4（IPv6 overlay，实验性，D2 默认关）------------------------------------
  // ONE switch, default OFF, written through at once. The wording states the
  // product's OWN consequences and the D5 named disclosure (no parity claim with
  // the official mobile apps anywhere): enabling asks management to assign this
  // device an IPv6 address and lets an exit node carry IPv4+IPv6; with no exit
  // node selected the device's global IPv6 still follows the system's original
  // route.
  @Builder
  ipv6SwitchCard() {
    Column({ space: 8 }) {
      Row({ space: 12 }) {
        Column({ space: 2 }) {
          Text('IPv6（实验性）')
            .fontSize(TYPE_SECTION_TITLE_FP)
            .fontColor($r('app.color.nb_text_primary'))
          Text('默认关闭。开启后管理端会为本机分配 IPv6 地址，出口节点同时接管 IPv4 与 IPv6；' +
            '未选择出口节点时，设备全局 IPv6 仍走系统原路由（不在隧道内接管）。')
            .fontSize(TYPE_CAPTION_FP)
            .fontColor($r('app.color.nb_text_muted'))
        }
        .layoutWeight(1)
        .alignItems(HorizontalAlign.Start)
        Toggle({ type: ToggleType.Switch, isOn: this.ipv6OverlayEnabled })
          .selectedColor($r('app.color.nb_primary'))
          .onChange((isOn: boolean): void => {
            // The callback carries the NEW switch value: act only on a REAL
            // change, so a re-emitted value cannot flip the switch under the
            // user.
            if (isOn !== this.ipv6OverlayEnabled) {
              this.onIpv6OverlayToggle(isOn);
            }
          })
      }
      .width('100%')
      Text(`状态：${this.ipv6StatusText()}`)
        .fontSize(TYPE_CAPTION_FP)
        .fontColor($r('app.color.nb_text_secondary'))
        .width('100%')
      if (this.ipv6PendingNote().length > 0) {
        Text(this.ipv6PendingNote())
          .fontSize(TYPE_CAPTION_FP)
          .fontColor($r('app.color.nb_status_warning'))
          .width('100%')
      }
    }
    .width('100%')
    .padding(16)
    .borderRadius(16)
    .border({ width: 1, color: $r('app.color.nb_card_border') })
    .backgroundColor($r('app.color.nb_card_background'))
    .alignItems(HorizontalAlign.Start)
  }

  build() {
    if (this.accountLoginOpen) {
      NetBirdAccountWebView({
        authorizeUrl: this.accountAuthorizeUrl,
        expectedState: this.accountExpectedState,
        redirectUri: this.accountRedirectUri,
        onCode: (code: string): void => {
          this.handleAccountLoginCode(code);
        },
        onCancel: (): void => {
          this.cancelAccountLogin(false);
        },
        onFailure: (reason: string): void => {
          this.cancelAccountLogin(false);
          this.accountLoginError = this.accountLoginErrorText(reason);
        }
      })
    } else {
      // 0.0.36 responsive shell: ONE width classifier decides which container
      // renders the destinations. lg/xl (>= 840 vp) get the rail + pane; everything
      // below, including a narrow 2in1 window, gets TODAY'S shell unchanged.
      if (paneLayoutOf(this.widthVp) === 'split') {
        this.wideShell()
      } else {
      Column() {
        Tabs({ barPosition: BarPosition.End, index: this.activeTab }) {
        TabContent() {
          this.homeTab()
        }
        .tabBar('主页')

        TabContent() {
          this.peersTab()
        }
        .tabBar('对端')

        TabContent() {
          this.settingsTab()
        }
        .tabBar('设置')
      }
      .scrollable(true)
      .barMode(BarMode.Fixed)
      .onChange((index: number) => {
        this.activeTab = index;
        if (index !== 1) {
          // leaving the peers tab drops the drill-down selection
          this.selectedPeer = null;
        }
      })
      .width('100%')
      .layoutWeight(1)
      }
      .width('100%')
      .height('100%')
      // The narrow branch reports the same page width as the wide Row, so the two
      // branches are symmetric: whichever one is mounted keeps the classifier fed.
      .onAreaChange((_oldArea: Area, newArea: Area): void => {
        this.onRootAreaChange(newArea);
      })
      }
    }
  }
}
