/* SPDX-License-Identifier: AGPL-3.0-or-later */
// Copyright (C) 2026 NetBird HarmonyOS contributors
//
// S4 (IPv6 overlay, docs/ipv6-overlay-design.md §3.7.1 / §4 S4) — the shell-side
// **v6 self-check**: the ONE "this generation's v6 state is confirmed" source
// the application can obtain in-process. It answers two questions, in order:
//
//   1. is the generation's own v6 ADDRESS installed? Evidence: the kernel's
//      MLDv2 report / DAD NS for `own_v6`, parsed by the core from TUN frames
//      (`connectorV6NoRoute().addr_seen` = 'mld' | 'dad-ns'). The 2026-12-04
//      device round 3 proved this signal is real on the device
//      (`N6_WG_DEVICE|v6-addr-seen|src=mld|own=fd2a:…:55ad`).
//   2. IF — and only if — the submitted config carried an explicit v6 route
//      beyond the own connected /64: did the platform really install it? The
//      NetManager read-back (`getAllNets` -> `getConnectionProperties` per
//      handle -> the `vpn-tun` network) lists the interface addresses and the
//      routes the platform itself believes are installed; each explicit route
//      must appear there (destination + prefixLength, canonical comparison).
//
// WHY THE OLD "SEND A PROBE AND LOOK FOR A TUN CAPTURE" IS GONE (2026-12-04
// device round 3): the app's own traffic — both the ArkTS socket of the first
// implementation and the core's native unprotected socket
// (`connectorV6SelfCheck`) — never enters the app's own VPN on HarmonyOS. A
// destination that never reaches the TUN can never be "captured", so that
// method was structurally unable to pass on this platform and is retired; the
// shell no longer calls `connectorV6SelfCheck`. The core-side NAPI export is
// left untouched (no Rust change in this increment).
//
// VERDICT (fail-closed):
//   0. wait ≤3 s / 200 ms for the WG dataplane (`wg.device_up`) — reading a
//      half-adopted device produced the 2026-12-04 round-2 false alarm;
//   1. poll `connectorV6NoRoute()` ≤3 s / 200 ms for `addr_seen`; still empty
//      ⇒ `result=fail|reason=address-not-seen` (H4);
//   2. explicit route set = the submitted v6 overlay routes (non-excluded,
//      family 2) MINUS the own /64 subnet route (`destination == ownV6Cidr`
//      address AND prefix). Empty ⇒ `result=pass` (the address evidence is the
//      whole confirmation) — but the read-back below still runs for the record;
//   3. the NetManager read-back: address present in `linkAddresses` AND every
//      explicit route present in `routes`. With explicit routes: all present ⇒
//      pass; a missing route ⇒ `result=fail|reason=netmgr-route-missing|<dst>/<len>`
//      (H4); a missing address ⇒ `result=fail|reason=netmgr-addr-missing|<own>`
//      (H4); an API throw or no `vpn-tun` network ⇒
//      `result=unavailable|reason=netmgr-readback-failed|<cause>` (H4 too —
//      "该代族状态无法确认" is an integral v6 failure, design §3.5 item 4).
//      WITHOUT explicit routes (the 2026-12-04 device shape: only the own /64)
//      the same read-back is RECORD-ONLY: `V6_NETMGR_PROPS|…` plus the
//      `V6_NETMGR_V6|vpn=…|own_addr=…|v6routes=…|v4routes=…` conclusion, and a
//      failure (`error=<token>`) never changes the pass.
//
// PURE MODULE: zero imports, no @ohos / NAPI / ArkUI. The VPE injects the real
// status read, the NetManager read-back and the clock; the host selfcheck
// drives the SAME code with a fake clock and a scripted reader
// (client/entry/selfcheck/run-v6-selfcheck.mts).
// OFF STATE IS INERT BY CONSTRUCTION: the VPE only calls this for a plan built
// from a submitted v6 generation, and a plan carrying neither a route nor an
// own cidr touches no seam and returns zero counts.

// Addr-evidence poll: 200 ms cadence, 3 s cap (the contract's ≤3 s).
export const V6_SELFCHECK_POLL_MS: number = 200;
export const V6_SELFCHECK_TIMEOUT_MS: number = 3000;
// Dataplane-readiness budget that precedes the poll: the fd/tun feeds are
// adopted asynchronously after `create`.
export const V6_DATAPLANE_WAIT_MS: number = 3000;
// The platform VPN interface name every VpnConfig route uses
// (`NetBirdVpnConfig.interfaceName`); the read-back looks for THIS network.
export const V6_VPN_INTERFACE: string = 'vpn-tun';

// The three results, named once so the caller's log/UI branch cannot drift.
export const V6_RESULT_PASS: string = 'pass';
export const V6_RESULT_FAIL: string = 'fail';
export const V6_RESULT_UNAVAILABLE: string = 'unavailable';

// Stable reason tokens (the SELFCHECK line's `reason=` field and the UI's
// `v6SelfCheckReason`; the detail rides after it, never invents a new token).
export const V6_REASON_ADDRESS_NOT_SEEN: string = 'address-not-seen';
export const V6_REASON_NETMGR_ROUTE_MISSING: string = 'netmgr-route-missing';
export const V6_REASON_NETMGR_ADDR_MISSING: string = 'netmgr-addr-missing';
export const V6_REASON_NETMGR_READBACK_FAILED: string = 'netmgr-readback-failed';
export const V6_REASON_NETMGR_NO_VPN: string = 'vpn-tun-missing';
export const V6_REASON_STATUS_UNAVAILABLE: string = 'status-unavailable';
export const V6_REASON_DATAPLANE_NOT_READY: string = 'dataplane-not-ready';

// One declared v6 overlay route, as the shell submitted it to the platform
// (`network` canonical-ish text as submitted, `prefixLength` 0..128).
export interface V6RouteInput {
  network: string;
  prefixLength: number;
}

// What the shell stashes at submit time and hands to the session: THIS leg's
// submitted v6 overlay routes plus the account's own cidr (the connected route
// the explicit-route filter removes).
export interface V6SelfCheckPlan {
  routes: V6RouteInput[];
  ownV6Cidr: string;
}

// One route as the platform reports it back (`RouteInfo.destination`).
export interface V6NetmgrRoute {
  dst: string;
  prefixLength: number;
}

// The NetManager read-back, already reduced by the platform seam
// (`readVpnTunConnectionProps` in NetBirdConnector) to counts + the facts the
// verdict needs. `ok === false` = one of the two NetManager calls threw (an
// API failure is NOT evidence, so it answers unavailable); `vpnFound === false`
// = no network whose `interfaceName` is `V6_VPN_INTERFACE`.
export interface V6NetmgrReadback {
  ok: boolean;
  error: string;
  nets: number;
  vpnFound: boolean;
  iface: string;
  addrs: number;
  routes: number;
  v6Addrs: string[];
  v6Routes: V6NetmgrRoute[];
}

// The narrow slice of `connectorV6NoRoute()` this self-check uses — the ADDRESS
// evidence only. `null` (the reading) = the status export is missing.
export interface V6AddrReading {
  ownV6: string;
  addrSeen: string;
}

// Injected seams (the VPE supplies the real ones; the selfcheck supplies a
// scripted clock/reader and the REAL connector read-back over a mocked
// `@ohos.net.connection`).
export interface V6SelfCheckDeps {
  isDataplaneReady: () => boolean;
  readStatus: () => V6AddrReading | null;
  readProps: () => Promise<V6NetmgrReadback | null>;
  sleep: (ms: number) => Promise<void>;
  now: () => number;
}

// Result of one self-check session. `routes` = explicit v6 route count (own
// /64 excluded), `verified` = how many of them the read-back confirmed (0 when
// there was no explicit route, or the read-back failed). `readback` = the
// platform view read after the address evidence (null only when the status
// read or an earlier step ended the session) — logged for EVERY session, and
// verdict-bearing only when `routes > 0`.
export interface V6SelfCheckOutcome {
  routes: number;
  verified: number;
  addrSeen: string;
  ownV6: string;
  readyWaitMs: number;
  result: string;
  reason: string;
  detail: string;
  readback: V6NetmgrReadback | null;
}

// Parse a textual IPv6 address into its eight 16-bit groups. Strict: 1..4 hex
// digits per group, at most one `::`, no embedded IPv4, no zone id. `null` for
// anything else (a route/address the shell cannot reason about is skipped,
// never guessed).
export function parseV6Groups(text: string): number[] | null {
  let value: string = text.trim().toLowerCase();
  if (value.length === 0 || value.indexOf('%') >= 0 || value.indexOf('.') >= 0) {
    return null;
  }
  // A bare '::' is the unspecified address.
  if (value === '::') {
    return [0, 0, 0, 0, 0, 0, 0, 0];
  }
  const halves: string[] = value.split('::');
  if (halves.length > 2) {
    return null;
  }
  const head: string[] = halves[0].length > 0 ? halves[0].split(':') : [];
  let tail: string[] = [];
  if (halves.length === 2) {
    tail = halves[1].length > 0 ? halves[1].split(':') : [];
  }
  if (halves.length === 1 && head.length !== 8) {
    return null;
  }
  const groups: number[] = [];
  const headGroups: number[] | null = parseGroups(head);
  if (headGroups === null) {
    return null;
  }
  for (let i = 0; i < headGroups.length; i++) {
    groups.push(headGroups[i]);
  }
  if (halves.length === 2) {
    const tailGroups: number[] | null = parseGroups(tail);
    if (tailGroups === null) {
      return null;
    }
    const zeros: number = 8 - headGroups.length - tailGroups.length;
    if (zeros < 1) {
      return null;
    }
    for (let i = 0; i < zeros; i++) {
      groups.push(0);
    }
    for (let i = 0; i < tailGroups.length; i++) {
      groups.push(tailGroups[i]);
    }
  }
  return groups.length === 8 ? groups : null;
}

function parseGroups(parts: string[]): number[] | null {
  const out: number[] = [];
  for (let i = 0; i < parts.length; i++) {
    const token: string = parts[i];
    if (token.length === 0 || token.length > 4) {
      return null;
    }
    for (let c = 0; c < token.length; c++) {
      const code: number = token.charCodeAt(c);
      const isDigit: boolean = code >= 0x30 && code <= 0x39;
      const isHexAlpha: boolean = code >= 0x61 && code <= 0x66;
      if (!isDigit && !isHexAlpha) {
        return null;
      }
    }
    // Manual hex accumulation (the strict ArkTS checker keeps `parseInt`
    // radixes to the decimal form the rest of the shell uses).
    let value: number = 0;
    for (let c = 0; c < token.length; c++) {
      const code: number = token.charCodeAt(c);
      const digit: number = code >= 0x30 && code <= 0x39 ? code - 0x30 : code - 0x61 + 10;
      value = (value << 4) | digit;
    }
    out.push(value & 0xffff);
  }
  return out;
}

// Canonical text form: lowercase, no leading zeros, the LONGEST run (>= 2) of
// zero groups compressed to `::` (the RFC 5952 shape). '' for an unparseable
// value.
export function canonicalV6(text: string): string {
  const groups: number[] | null = parseV6Groups(text);
  if (groups === null) {
    return '';
  }
  let bestStart: number = -1;
  let bestLen: number = 0;
  let i: number = 0;
  while (i < 8) {
    if (groups[i] !== 0) {
      i++;
      continue;
    }
    let j: number = i;
    while (j < 8 && groups[j] === 0) {
      j++;
    }
    if (j - i > bestLen) {
      bestStart = i;
      bestLen = j - i;
    }
    i = j;
  }
  const hex: string[] = [];
  for (let g = 0; g < 8; g++) {
    hex.push(groups[g].toString(16));
  }
  if (bestLen < 2) {
    return hex.join(':');
  }
  const left: string = hex.slice(0, bestStart).join(':');
  const right: string = hex.slice(bestStart + bestLen).join(':');
  return `${left}::${right}`;
}

// Canonical comparison used everywhere (the platform's spelling vs. the
// submitted one). An unparseable value falls back to the trimmed lowercase
// text so a malformed input can never compare equal to a different malformed
// input by accident.
export function sameV6(a: string, b: string): boolean {
  const ca: string = canonicalV6(a);
  const cb: string = canonicalV6(b);
  if (ca.length > 0 && cb.length > 0) {
    return ca === cb;
  }
  return a.trim().toLowerCase() === b.trim().toLowerCase();
}

// '<address>' for a route entry that may carry its prefix in the text
// ('fd2a::/64'); the returned struct keeps the prefix the caller submitted.
function routeAddress(network: string): string {
  const raw: string = network.trim();
  const slashAt: number = raw.indexOf('/');
  if (slashAt < 0) {
    return raw;
  }
  const prefix: number = parsePrefixText(raw.substring(slashAt + 1));
  if (!Number.isInteger(prefix)) {
    return raw;
  }
  return raw.substring(0, slashAt);
}

function routePrefix(network: string, fallback: number): number {
  const raw: string = network.trim();
  const slashAt: number = raw.indexOf('/');
  if (slashAt < 0) {
    return fallback;
  }
  const prefix: number = parsePrefixText(raw.substring(slashAt + 1));
  return Number.isInteger(prefix) ? prefix : fallback;
}

function parsePrefixText(text: string): number {
  if (text.length === 0 || text.length > 3) {
    return -1;
  }
  for (let c = 0; c < text.length; c++) {
    const code: number = text.charCodeAt(c);
    if (code < 0x30 || code > 0x39) {
      return -1;
    }
  }
  return Number(text);
}

// '<network>/<len>' for the own cidr ('' address / -1 prefix when unparseable).
function cidrNetwork(cidr: string): string {
  return routeAddress(cidr);
}

function cidrPrefix(cidr: string): number {
  return routePrefix(cidr, -1);
}

// Is this route THE own connected /64 (the same destination AND the same
// prefix as `ownV6Cidr`)? The platform creates that route from the interface
// address itself, so it proves nothing about an explicitly submitted route.
export function isOwnSubnetRoute(route: V6RouteInput, ownV6Cidr: string): boolean {
  const own: string = cidrNetwork(ownV6Cidr);
  const ownPrefix: number = cidrPrefix(ownV6Cidr);
  if (own.length === 0 || ownPrefix < 0) {
    return false;
  }
  const network: string = routeAddress(route.network);
  const prefix: number = routePrefix(route.network, route.prefixLength);
  return sameV6(network, own) && prefix === ownPrefix;
}

// The EXPLICIT v6 route set: the submitted v6 overlay routes without the own
// connected /64. Empty = "the user's config declares only the own subnet", the
// case the address evidence alone confirms (2026-12-04 device round 3: the
// account's config carries exactly that one route).
export function explicitV6Routes(routes: V6RouteInput[], ownV6Cidr: string): V6RouteInput[] {
  const out: V6RouteInput[] = [];
  for (let i = 0; i < routes.length; i++) {
    if (isOwnSubnetRoute(routes[i], ownV6Cidr)) {
      continue;
    }
    out.push(routes[i]);
  }
  return out;
}

// The own v6 ADDRESS the read-back must find: the core's current `own_v6`
// when it reported one, else the own cidr's network address (the connected
// prefix the generation was submitted with).
export function ownV6Of(reading: V6AddrReading, ownV6Cidr: string): string {
  if (reading.ownV6.length > 0) {
    return reading.ownV6;
  }
  return cidrNetwork(ownV6Cidr);
}

// One route's `destination + prefixLength` presence, canonical comparison of
// the address only (the gateway is never compared — the platform may rewrite
// it, and the contract explicitly excludes it).
export function readbackHasRoute(props: V6NetmgrReadback, route: V6RouteInput): boolean {
  const network: string = routeAddress(route.network);
  const prefix: number = routePrefix(route.network, route.prefixLength);
  for (let i = 0; i < props.v6Routes.length; i++) {
    if (props.v6Routes[i].prefixLength === prefix && sameV6(props.v6Routes[i].dst, network)) {
      return true;
    }
  }
  return false;
}

export function readbackHasAddress(props: V6NetmgrReadback, ownV6: string): boolean {
  for (let i = 0; i < props.v6Addrs.length; i++) {
    if (sameV6(props.v6Addrs[i], ownV6)) {
      return true;
    }
  }
  return false;
}

// The read-back verdict (only meaningful when the explicit set is non-empty).
// Fail-closed order: no read-back at all / no vpn-tun = unavailable (the state
// cannot be confirmed); a missing address or route = fail with its own token.
export interface V6ReadbackVerdict {
  ok: boolean;
  result: string;
  reason: string;
  detail: string;
  verified: number;
}

export function checkV6NetmgrReadback(routes: V6RouteInput[], ownV6: string,
  props: V6NetmgrReadback): V6ReadbackVerdict {
  if (!props.ok) {
    return {
      ok: false,
      result: V6_RESULT_UNAVAILABLE,
      reason: V6_REASON_NETMGR_READBACK_FAILED,
      detail: props.error.length > 0 ? props.error : 'api-error',
      verified: 0
    };
  }
  if (!props.vpnFound) {
    return {
      ok: false,
      result: V6_RESULT_UNAVAILABLE,
      reason: V6_REASON_NETMGR_READBACK_FAILED,
      detail: V6_REASON_NETMGR_NO_VPN,
      verified: 0
    };
  }
  if (!readbackHasAddress(props, ownV6)) {
    return {
      ok: false,
      result: V6_RESULT_FAIL,
      reason: V6_REASON_NETMGR_ADDR_MISSING,
      detail: ownV6,
      verified: 0
    };
  }
  let verified: number = 0;
  for (let i = 0; i < routes.length; i++) {
    if (!readbackHasRoute(props, routes[i])) {
      const network: string = routeAddress(routes[i].network);
      const prefix: number = routePrefix(routes[i].network, routes[i].prefixLength);
      return {
        ok: false,
        result: V6_RESULT_FAIL,
        reason: V6_REASON_NETMGR_ROUTE_MISSING,
        detail: `${network}/${prefix}`,
        verified: verified
      };
    }
    verified++;
  }
  return {
    ok: true,
    result: V6_RESULT_PASS,
    reason: '',
    detail: '',
    verified: verified
  };
}

// Poll the core's ADDRESS evidence: `addr_seen` non-empty ('dad-ns' | 'mld')
// ends the poll. `null` = the status export is missing (self-check
// unavailable); a `null`-free reading whose `addrSeen` stays empty until the
// deadline is the caller's `address-not-seen` fail.
export async function pollV6AddressEvidence(deps: V6SelfCheckDeps,
  deadline: number): Promise<V6AddrReading | null> {
  for (;;) {
    const reading: V6AddrReading | null = deps.readStatus();
    if (reading === null) {
      return null;
    }
    if (reading.addrSeen.length > 0) {
      return reading;
    }
    if (deps.now() >= deadline) {
      return reading;
    }
    await deps.sleep(V6_SELFCHECK_POLL_MS);
  }
}

function v6SelfCheckOutcome(routes: number, verified: number, addrSeen: string,
  ownV6: string, readyWaitMs: number, result: string, reason: string,
  detail: string, readback: V6NetmgrReadback | null): V6SelfCheckOutcome {
  return {
    routes: routes,
    verified: verified,
    addrSeen: addrSeen,
    ownV6: ownV6,
    readyWaitMs: readyWaitMs,
    result: result,
    reason: reason,
    detail: detail,
    readback: readback
  };
}

// The whole session:
//   0. dataplane readiness (≤3 s, 200 ms), then
//   1. the bounded address-evidence poll (≤3 s, 200 ms), then
//   2. the explicit-route set, then
//   3. only when that set is non-empty: the NetManager read-back.
// The empty input is the OFF state: zero seam calls, zero counts.
export async function runV6SelfCheck(routes: V6RouteInput[], ownV6Cidr: string,
  deps: V6SelfCheckDeps): Promise<V6SelfCheckOutcome> {
  if (routes.length === 0 && ownV6Cidr.length === 0) {
    return v6SelfCheckOutcome(0, 0, '', '', 0, V6_RESULT_PASS, '', '', null);
  }
  const explicit: V6RouteInput[] = explicitV6Routes(routes, ownV6Cidr);
  // Phase 0: dataplane readiness. A device that never appears inside the box is
  // "the generation's family state cannot be confirmed" ⇒ unavailable ⇒ H4.
  const readyStart: number = deps.now();
  let ready: boolean = deps.isDataplaneReady();
  while (!ready && deps.now() - readyStart < V6_DATAPLANE_WAIT_MS) {
    await deps.sleep(V6_SELFCHECK_POLL_MS);
    ready = deps.isDataplaneReady();
  }
  const readyWaitMs: number = deps.now() - readyStart;
  if (!ready) {
    return v6SelfCheckOutcome(explicit.length, 0, '', '', readyWaitMs,
      V6_RESULT_UNAVAILABLE, V6_REASON_DATAPLANE_NOT_READY, '', null);
  }
  // Phase 1: address evidence.
  const deadline: number = deps.now() + V6_SELFCHECK_TIMEOUT_MS;
  const reading: V6AddrReading | null = await pollV6AddressEvidence(deps, deadline);
  if (reading === null) {
    return v6SelfCheckOutcome(explicit.length, 0, '', '', readyWaitMs,
      V6_RESULT_UNAVAILABLE, V6_REASON_STATUS_UNAVAILABLE, '', null);
  }
  if (reading.addrSeen.length === 0) {
    return v6SelfCheckOutcome(explicit.length, 0, '', '', readyWaitMs,
      V6_RESULT_FAIL, V6_REASON_ADDRESS_NOT_SEEN, '', null);
  }
  const ownV6: string = ownV6Of(reading, ownV6Cidr);
  // Phase 2 (2026-12-04 device diagnosis): the platform's own view of the
  // installed address + routes is read for EVERY generation that passed the
  // address evidence — including the "only the own /64" one, whose verdict does
  // NOT depend on it but whose read-back is the only authoritative record of
  // what the platform kept installed. A failure here is recorded (V6_NETMGR_*
  // lines) and never turns that pass into a fallback; it only matters when an
  // explicit route must be confirmed below.
  const props: V6NetmgrReadback | null = await deps.readProps();
  // Phase 3: no explicit route beyond the own /64 — the address evidence is the
  // whole confirmation; the read-back is carried for the log only.
  if (explicit.length === 0) {
    return v6SelfCheckOutcome(0, 0, reading.addrSeen, ownV6, readyWaitMs,
      V6_RESULT_PASS, '', '', props);
  }
  if (props === null) {
    return v6SelfCheckOutcome(explicit.length, 0, reading.addrSeen, ownV6, readyWaitMs,
      V6_RESULT_UNAVAILABLE, V6_REASON_NETMGR_READBACK_FAILED, 'no-readback-seam', null);
  }
  const verdict: V6ReadbackVerdict = checkV6NetmgrReadback(explicit, ownV6, props);
  if (!verdict.ok) {
    return v6SelfCheckOutcome(explicit.length, verdict.verified, reading.addrSeen,
      ownV6, readyWaitMs, verdict.result, verdict.reason, verdict.detail, props);
  }
  return v6SelfCheckOutcome(explicit.length, verdict.verified, reading.addrSeen,
    ownV6, readyWaitMs, V6_RESULT_PASS, '', '', props);
}

// ---- log lines (fixed spelling, one place) ---------------------------------

// `V6_ROUTE_SELFCHECK|gen=…|routes=…|ready_wait_ms=…|addr_seen=…|result=pass`
export function v6SelfCheckPassLine(gen: number, routes: number, addrSeen: string,
  readyWaitMs: number): string {
  return `V6_ROUTE_SELFCHECK|gen=${gen}|routes=${routes}` +
    `|ready_wait_ms=${readyWaitMs}|addr_seen=${addrSeen}|result=pass`;
}

// `…|result=fail|reason=<token>` plus `|<detail>` when the verdict has one
// (`reason=netmgr-route-missing|<dst>/<len>`).
export function v6SelfCheckFailLine(gen: number, routes: number, addrSeen: string,
  reason: string, detail: string, readyWaitMs: number): string {
  let line: string = `V6_ROUTE_SELFCHECK|gen=${gen}|routes=${routes}` +
    `|ready_wait_ms=${readyWaitMs}|addr_seen=${addrSeen}|result=fail|reason=${reason}`;
  if (detail.length > 0) {
    line += `|${detail}`;
  }
  return line;
}

export function v6SelfCheckUnavailableLine(gen: number, routes: number,
  addrSeen: string, reason: string, detail: string, readyWaitMs: number): string {
  let line: string = `V6_ROUTE_SELFCHECK|gen=${gen}|routes=${routes}` +
    `|ready_wait_ms=${readyWaitMs}|addr_seen=${addrSeen}|result=unavailable|reason=${reason}`;
  if (detail.length > 0) {
    line += `|${detail}`;
  }
  return line;
}

// `V6_NETMGR_PROPS|nets=<n>|vpn=<found|none>|if=<name>|addrs=<n>|routes=<n>`
// `|v6routes=[{"dst":"…","prefix":<n>}]` — the read-back evidence, warn level,
// printed on EVERY read-back (success or not) and never as a full object dump.
export function v6NetmgrPropsLine(props: V6NetmgrReadback | null): string {
  if (props === null) {
    return 'V6_NETMGR_PROPS|nets=0|vpn=none|if=|addrs=0|routes=0|v6routes=[]';
  }
  const rows: string[] = [];
  for (let i = 0; i < props.v6Routes.length; i++) {
    rows.push(`{"dst":"${props.v6Routes[i].dst}","prefix":${props.v6Routes[i].prefixLength}}`);
  }
  return `V6_NETMGR_PROPS|nets=${props.nets}` +
    `|vpn=${props.vpnFound ? 'found' : 'none'}` +
    `|if=${props.vpnFound ? props.iface : ''}` +
    `|addrs=${props.addrs}|routes=${props.routes}` +
    `|v6routes=[${rows.join(',')}]`;
}

// The one-line CONCLUSION of a diagnostic-only read-back — printed only for a
// generation with NO explicit route (`routes=0`), i.e. the "only the own /64"
// shape the 2026-12-04 device round runs. It never changes that verdict; it
// answers "what does the platform believe is installed on vpn-tun?":
//   vpn=found|none          the network whose interfaceName is 'vpn-tun'
//   own_addr=present|missing linkAddresses contains the generation's own v6
//   v6routes=<n>            routes whose destination.family is 2 or whose
//                           address text contains ':' (family 2 by shape)
//   v4routes=<n>            the remaining routes (family 1 / no ':')
// A read-back that could not run at all (`props === null`) or threw
// (`ok === false`) is recorded as `vpn=none|own_addr=missing|…|error=<token>`
// and is likewise NOT a fallback for this shape.
export function v6NetmgrV6Line(props: V6NetmgrReadback | null, ownV6: string): string {
  if (props === null) {
    return 'V6_NETMGR_V6|vpn=none|own_addr=missing|v6routes=0|v4routes=0' +
      '|error=readback-unavailable';
  }
  if (!props.ok) {
    return 'V6_NETMGR_V6|vpn=none|own_addr=missing|v6routes=0|v4routes=0' +
      `|error=${props.error.length > 0 ? props.error : 'api-error'}`;
  }
  const v6routes: number = props.v6Routes.length;
  const v4routes: number = props.routes > v6routes ? props.routes - v6routes : 0;
  return `V6_NETMGR_V6|vpn=${props.vpnFound ? 'found' : 'none'}` +
    `|own_addr=${readbackHasAddress(props, ownV6) ? 'present' : 'missing'}` +
    `|v6routes=${v6routes}|v4routes=${v4routes}`;
}

// ---- UI state vocabulary (shared by the published document and the page) --

// 'off'          switch off, no v6 generation any more (converged)
// 'retiring'     switch off while a v6 generation is still in the live snapshot
//                (withdrawal/rebuild in flight — "重连后生效")
// 'pending'      switch on while the connection is live: the core contract says
//                a running connection never begins dual stack, so a reconnect is
//                required ("重连后生效")
// 'waiting'      switch on, management has not delivered an address yet
// 'address'      v6 address/subnet delivered, self-check not finished
// 'checking'     self-check running
// 'active'       self-check PASS. Reason = the address evidence token
//                ('dad-ns' | 'mld'); with explicit routes it is
//                '<addr>|routes=<n>' and the wording names the verified count.
// 'fallback'     the H4 v4-only fallback ran — a missing address evidence, a
//                route the platform did not install, or an unavailable
//                read-back. §3.5 item 4 lists "该代族状态无法确认" WITH the
//                other v6 failures, so unavailable is NOT a benign third
//                outcome.
export const V6_STATE_OFF: string = 'off';
export const V6_STATE_RETIRING: string = 'retiring';
export const V6_STATE_PENDING: string = 'pending';
export const V6_STATE_WAITING: string = 'waiting';
export const V6_STATE_ADDRESS: string = 'address';
export const V6_STATE_CHECKING: string = 'checking';
export const V6_STATE_ACTIVE: string = 'active';
export const V6_STATE_FALLBACK: string = 'fallback';

// The ONE Chinese wording of a v6 state. `reason` is a stable token
// ('address-not-seen', 'netmgr-route-missing:<dst>/<len>',
// 'netmgr-addr-missing:<addr>', 'netmgr-readback-failed:<cause>' or
// 'status-unavailable' / 'dataplane-not-ready'; for 'active' it is the address
// evidence itself, optionally suffixed `|routes=<n>`) and is mapped to plain
// words here; an unknown token renders verbatim (never hidden).
export function v6StateText(state: string, reason: string): string {
  if (state === V6_STATE_OFF) {
    return '关';
  }
  if (state === V6_STATE_RETIRING) {
    return '关闭中（重连后生效）';
  }
  if (state === V6_STATE_PENDING) {
    return '已启用（重连后生效）';
  }
  if (state === V6_STATE_WAITING) {
    return '已启用，等待管理端下发 IPv6 地址';
  }
  if (state === V6_STATE_ADDRESS) {
    return '已下发地址（待验证路由）';
  }
  if (state === V6_STATE_CHECKING) {
    return '已下发地址（正在验证路由…）';
  }
  if (state === V6_STATE_ACTIVE) {
    const marker: string = '|routes=';
    const at: number = reason.indexOf(marker);
    if (at > 0) {
      const count: string = reason.substring(at + marker.length);
      return `已生效（地址与 ${count} 条 v6 路由已验证）`;
    }
    return `已生效（地址已验证：${reason.length > 0 ? reason : '未知'}）`;
  }
  if (state === V6_STATE_FALLBACK) {
    return `已回退（${v6ReasonText(reason)}）`;
  }
  return state;
}

function v6ReasonText(reason: string): string {
  if (reason === 'dataplane-not-ready') {
    return '数据面未就绪';
  }
  if (reason === 'address-not-seen') {
    return '地址证据缺失';
  }
  const routeMissing: string = 'netmgr-route-missing:';
  if (reason.indexOf(routeMissing) === 0) {
    return `v6 路由未装：${reason.substring(routeMissing.length)}`;
  }
  const addrMissing: string = 'netmgr-addr-missing:';
  if (reason.indexOf(addrMissing) === 0) {
    const detail: string = reason.substring(addrMissing.length);
    return detail.length > 0 ? `v6 地址未装：${detail}` : 'v6 地址未装';
  }
  const readback: string = 'netmgr-readback-failed:';
  if (reason.indexOf(readback) === 0) {
    return `netmanager 回读失败：${v6ReadbackCauseText(reason.substring(readback.length))}`;
  }
  if (reason === 'status-unavailable') {
    return '核心未提供 v6 探测状态';
  }
  return reason.length > 0 ? reason : '未知';
}

function v6ReadbackCauseText(cause: string): string {
  if (cause === V6_REASON_NETMGR_NO_VPN) {
    return '未找到 vpn-tun 网络';
  }
  return cause.length > 0 ? cause : '未知';
}
