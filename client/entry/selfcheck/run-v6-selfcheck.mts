// SPDX-License-Identifier: AGPL-3.0-or-later
// S4 (IPv6 overlay) shell-side self-check — switch, address evidence, NetManager
// read-back, UI.
// Design: docs/ipv6-overlay-design.md §3.6 / §3.6.1 (D2), §3.7.1 and §4 S4,
// plus the 2026-12-04 device evidence that REPLACED the probe-and-capture
// method: on HarmonyOS the app's own traffic (ArkTS socket AND the core's
// native unprotected socket) never enters the app's own VPN, so "send a probe
// and watch the TUN" cannot pass (`r3-pl-v6-lines.txt`: `v6-addr-seen|src=mld`
// succeeded, `v6-probe|sent` was never captured, self-check fail -> fallback).
//
// Same principle as run-v6-overlay.mts / run-route-validation.mts: the REAL
// production modules are copied BYTE-FOR-BYTE into one OS-temp directory (.ts)
// at run time — the code under test is the shipped code, never a hand-held
// mirror; only @ohos.* / libnetbird_core.so are stubbed (see
// v6-selfcheck-hooks.mjs):
//   NetBirdV6SelfCheck     (pure: explicit-route set, bounded session, wording)
//   NetBirdIpv6Store       (atomic preference + UI->VPE toggle request)
//   NetBirdConnector.ets   (the NAPI wrappers + the NetManager read-back)
//   NetBirdVpnConfig       (the declared v6 overlay route list)
//
// Coverage:
//   A the explicit-route set: `destination == ownV6Cidr` (address + prefix,
//     canonical comparison) is removed, every other v6 overlay route (incl.
//     `::/0`) is kept; without an own cidr nothing is removed.
//   B only the own /64 => PASS on the address evidence alone; the NetManager
//     read-back still runs ONCE for the record (getAllNets + one
//     getConnectionProperties) and prints `V6_NETMGR_PROPS|…` plus the
//     `V6_NETMGR_V6|…` conclusion — with vpn=none or an API throw the pass is
//     unchanged (error recorded, never a fallback).
//   C the address evidence: `addr_seen` ('mld' | 'dad-ns') polled ≤3 s / 200 ms;
//     still empty => fail `address-not-seen` with no NetManager read; a missing
//     status export => unavailable; an unadopted dataplane => unavailable
//     without a single status read.
//   D an explicit route the platform really installed (canonical comparison of
//     destination + prefixLength, gateway ignored) => PASS with the verified
//     count — driven through the REAL Connector wrapper over a mocked
//     `@ohos.net.connection` (getAllNets -> getConnectionProperties).
//   E a route missing from the platform's routes => fail
//     `netmgr-route-missing|<dst>/<len>`.
//   F no `vpn-tun` network => unavailable `netmgr-readback-failed|vpn-tun-missing`.
//   G an API throw (either call) => unavailable with the API error token.
//   H the own address absent from linkAddresses => fail `netmgr-addr-missing`.
//   I OFF STATE IS INERT: an empty input touches no seam at all.
//   J the `V6_NETMGR_PROPS|…` line format (counts + the family-2 route list,
//     never a full platform object) and the `V6_ROUTE_SELFCHECK|…` spellings.
//   K the VPE wiring: ONE session call site, warn-level props line, the
//     per-submission plan, and NO `connectorV6SelfCheck` call anywhere.
//   L the H4 fail sequence (receipt(false) -> fallback token -> latch -> v4-only
//     rebuild) shared by every fail AND every unavailable outcome.
//   M the UI state vocabulary (including the two PASS wordings and the three
//     fallback wordings).
//   N the product switch + the page assertions that are independent of the
//     self-check mechanism (kept from the S4 round).
//   O (fix: doorbell access-before-open; pass line WARN (0.0.63)) the runtime
//     doorbell read performs NO fs.open when the file is absent — the VPE polls
//     it every 500 ms and the platform logged a libuv error -2 on every attempt
//     — and the self-check PASS line is WARN, so the device's persisted log
//     keeps it.
//
// Run: node client/entry/selfcheck/run-v6-selfcheck.mts
// Exit 0 = all assertions pass; exit 1 = fixture unreadable or any failure.

import { readFileSync, mkdtempSync, writeFileSync, rmSync, mkdirSync, readdirSync,
  existsSync } from 'node:fs';
import { promises as nodeFs } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { register } from 'node:module';

register(new URL('./v6-selfcheck-hooks.mjs', import.meta.url).href);

const here: string = dirname(fileURLToPath(import.meta.url));
const ets: string = join(here, '..', 'src', 'main', 'ets', 'vpnextensionability');
const pagePath: string = join(here, '..', 'src', 'main', 'ets', 'pages', 'Index.ets');
const SELFCHECK_SRC: string = readFileSync(join(ets, 'NetBirdV6SelfCheck.ets'), 'utf8');
const STORE_SRC: string = readFileSync(join(ets, 'NetBirdIpv6Store.ets'), 'utf8');
const CONNECTOR_SRC: string = readFileSync(join(ets, 'NetBirdConnector.ets'), 'utf8');
const VPNCONFIG_SRC: string = readFileSync(join(ets, 'NetBirdVpnConfig.ets'), 'utf8');
const ABILITY_SRC: string = readFileSync(join(ets, 'NetBirdVpnExtensionAbility.ets'), 'utf8');
const PAGE_SRC: string = readFileSync(pagePath, 'utf8');
const EXGEN_HOOK_SRC: string =
  readFileSync(join(here, 'exclusion-generation-hooks.mjs'), 'utf8');
const RELAY_HOOK_SRC: string = readFileSync(join(here, 'relay-exclusion-hooks.mjs'), 'utf8');

const dir: string = mkdtempSync(join(tmpdir(), 'nb-v6-selfcheck-'));
const workDir: string = join(dir, 'work');
mkdirSync(workDir);
let count: number = 0;

function check(name: string, value: boolean, detail?: string): void {
  if (!value) {
    throw new Error(`FAIL ${name}${detail !== undefined ? ` — ${detail}` : ''}`);
  }
  count++;
  console.log(`ok   ${name}`);
}

function order(text: string, parts: string[]): boolean {
  let at: number = -1;
  for (let i = 0; i < parts.length; i++) {
    const next: number = text.indexOf(parts[i], at + 1);
    if (next < 0) {
      return false;
    }
    at = next;
  }
  return true;
}

interface NetmgrState {
  calls: string[];
  handles: Array<{ netId: number }>;
  props: Record<number, unknown>;
  getAllNetsThrows: boolean;
  propsThrows: boolean;
}

interface TestState {
  nodeFs: typeof nodeFs;
  // fix (0.0.63): the store's access-before-open gate reads the REAL fs, and
  // every fs.open is counted (a missing doorbell file must cause ZERO opens).
  existsSync: typeof existsSync;
  fsOpenCalls: number;
  openPaths: string[];
  paths: string[];
  setDisableCalls: boolean[];
  noRouteCalls: number;
  receiptCalls: Array<{ gen: number; ok: boolean }>;
  setDisableAnswer: string;
  noRouteAnswer: string;
  receiptAnswer: string;
  setDisableThrows: boolean;
  noRouteThrows: boolean;
  receiptThrows: boolean;
  statusAnswer: string;
  hilog: Array<{ level: string; tag: string; format: string; args: unknown[] }>;
  netmgr: NetmgrState;
}

function freshState(): TestState {
  return {
    nodeFs: nodeFs,
    existsSync: existsSync,
    fsOpenCalls: 0,
    openPaths: [],
    paths: [],
    setDisableCalls: [],
    noRouteCalls: 0,
    receiptCalls: [],
    setDisableAnswer: '{"ok":true,"reconnect_required":false}',
    noRouteAnswer: '{"dst":null,"count":0,"own_v6":"","addr_seen":null}',
    receiptAnswer: '{"accepted":true}',
    setDisableThrows: false,
    noRouteThrows: false,
    receiptThrows: false,
    statusAnswer: '{}',
    hilog: [],
    netmgr: {
      calls: [],
      handles: [],
      props: {},
      getAllNetsThrows: false,
      propsThrows: false
    }
  };
}

// The own v6 facts of the 2026-12-04 device round 3 (the MLDv2 owner).
const OWN_ADDR: string = 'fd2a:85e7:f05b:9218:2856:51:6cad:55ad';
const OWN_CIDR: string = 'fd2a:85e7:f05b:9218::/64';
const OWN_ROUTE: { network: string; prefixLength: number } = {
  network: 'fd2a:85e7:f05b:9218::',
  prefixLength: 64
};
const EXTRA_ROUTE: { network: string; prefixLength: number } = {
  network: 'fd00:abcd::',
  prefixLength: 48
};

interface FakeRoute {
  dst: string;
  prefix: number;
}

// One platform ConnectionProperties document, shaped exactly like
// @ohos.net.connection.d.ts (`linkAddresses: Array<LinkAddress>`,
// `routes: Array<RouteInfo>`).
function propDoc(iface: string, addrs: string[], routes: FakeRoute[]): unknown {
  const linkAddresses: Array<Record<string, unknown>> = [];
  for (let i = 0; i < addrs.length; i++) {
    linkAddresses.push({
      address: { address: addrs[i], family: addrs[i].indexOf(':') >= 0 ? 2 : 1 },
      prefixLength: 64
    });
  }
  const routeDocs: Array<Record<string, unknown>> = [];
  for (let i = 0; i < routes.length; i++) {
    const isV6: boolean = routes[i].dst.indexOf(':') >= 0;
    routeDocs.push({
      interface: iface,
      destination: {
        address: { address: routes[i].dst, family: isV6 ? 2 : 1 },
        prefixLength: routes[i].prefix
      },
      gateway: { address: isV6 ? '::' : '0.0.0.0', family: isV6 ? 2 : 1 },
      hasGateway: false,
      isDefaultRoute: routes[i].prefix === 0
    });
  }
  return {
    interfaceName: iface,
    domains: '',
    linkAddresses: linkAddresses,
    dnses: [],
    routes: routeDocs,
    mtu: 1280
  };
}

try {
  // Stage the REAL modules byte-for-byte. `ConnectorReal.ts` is the exact
  // NetBirdConnector.ets under a name that does not collide with the type-name
  // shim the sibling modules need (see v6-selfcheck-hooks.mjs).
  writeFileSync(join(dir, 'NetBirdV6SelfCheck.ts'), SELFCHECK_SRC);
  writeFileSync(join(dir, 'NetBirdIpv6Store.ts'), STORE_SRC);
  writeFileSync(join(dir, 'NetBirdVpnConfig.ts'), VPNCONFIG_SRC);
  writeFileSync(join(dir, 'ConnectorReal.ts'), CONNECTOR_SRC);
  // 0.0.65: the real connector value-imports the status policy for its reader gate.
  writeFileSync(join(dir, 'NetBirdStatusPolicy.ts'),
    readFileSync(join(ets, 'NetBirdStatusPolicy.ets')));

  (globalThis as unknown as { __NB_V6: TestState }).__NB_V6 = freshState();
  const state: TestState = (globalThis as unknown as { __NB_V6: TestState }).__NB_V6;
  const sc = await import(join(dir, 'NetBirdV6SelfCheck.ts'));
  const store = await import(join(dir, 'NetBirdIpv6Store.ts'));
  const vpnConfig = await import(join(dir, 'NetBirdVpnConfig.ts'));
  const connector = await import(join(dir, 'ConnectorReal.ts'));

  // ---- A the explicit-route set -------------------------------------------
  check('A1 canonical IPv6 comparison accepts expanded uppercase spellings',
    sc.sameV6('FD2A:85E7:F05B:9218:0:0:DEAD:BEEF', 'fd2a:85e7:f05b:9218::dead:beef'));
  check('A2 canonicalV6 compresses the longest zero run (RFC 5952)',
    sc.canonicalV6('fd2a:85e7:f05b:9218:0:0:0:1') === 'fd2a:85e7:f05b:9218::1');
  check('A3 the own /64 is recognised by address AND prefix, canonically',
    sc.isOwnSubnetRoute({ network: 'FD2A:85E7:F05B:9218:0:0:0:0', prefixLength: 64 },
      OWN_CIDR) === true);
  check('A4 a different v6 route is NOT the own subnet route',
    sc.isOwnSubnetRoute(EXTRA_ROUTE, OWN_CIDR) === false);
  const declared: Array<{ network: string; prefixLength: number }> =
    sc.explicitV6Routes([OWN_ROUTE, EXTRA_ROUTE, { network: '::', prefixLength: 0 }], OWN_CIDR);
  check('A5 explicit = every declared route except the own /64, order kept',
    declared.length === 2 && declared[0].network === 'fd00:abcd::' &&
      declared[0].prefixLength === 48 && declared[1].network === '::' &&
      declared[1].prefixLength === 0);
  check('A6 without an own cidr nothing is removed',
    sc.explicitV6Routes([OWN_ROUTE, EXTRA_ROUTE], '').length === 2);

  // ---- the session harness -------------------------------------------------
  const clock = { now: 0 };
  let sleeps: number = 0;
  let statusReads: number = 0;
  let propReads: number = 0;
  let readyFlag: boolean = true;
  let readyChecks: number = 0;
  const deps = (): object => ({
    isDataplaneReady: (): boolean => {
      readyChecks++;
      return readyFlag;
    },
    // The REAL wrapper over the stubbed NAPI: the core's honest `{dst:null,
    // count:0}` is a reading, a missing export is the wrapper's null.
    readStatus: (): object | null => {
      statusReads++;
      const snapshot = connector.connectorV6NoRoute();
      if (snapshot === null) {
        return null;
      }
      return { ownV6: snapshot.ownV6, addrSeen: snapshot.addrSeen };
    },
    // The REAL NetManager read-back over the mocked @ohos.net.connection.
    readProps: (): Promise<unknown> => {
      propReads++;
      return connector.readVpnTunConnectionProps('vpn-tun');
    },
    sleep: async (ms: number): Promise<void> => {
      sleeps++;
      clock.now += ms;
    },
    now: (): number => clock.now
  });
  const resetDeps = (): void => {
    clock.now = 0;
    sleeps = 0;
    statusReads = 0;
    propReads = 0;
    readyFlag = true;
    readyChecks = 0;
    state.netmgr.calls = [];
    state.netmgr.handles = [{ netId: 101 }];
    state.netmgr.props = {};
    state.netmgr.getAllNetsThrows = false;
    state.netmgr.propsThrows = false;
    state.noRouteThrows = false;
    state.noRouteAnswer = '{"dst":null,"count":0,"own_v6":"' + OWN_ADDR +
      '","addr_seen":"mld"}';
  };

  // ---- B only the own /64 => pass on the address evidence ------------------
  resetDeps();
  state.netmgr.props[101] = propDoc('vpn-tun', [OWN_ADDR],
    [{ dst: 'fd2a:85e7:f05b:9218::', prefix: 64 }, { dst: '100.64.0.0', prefix: 16 }]);
  const onlyOwn = await sc.runV6SelfCheck([OWN_ROUTE], OWN_CIDR, deps() as never);
  check('B1 only the own /64 => PASS on the address evidence alone',
    onlyOwn.result === 'pass' && onlyOwn.routes === 0 && onlyOwn.verified === 0 &&
      onlyOwn.addrSeen === 'mld' && onlyOwn.reason === '' &&
      onlyOwn.readback !== null && onlyOwn.readyWaitMs === 0,
    JSON.stringify(onlyOwn));
  check('B2 the read-back still runs ONCE for the record (getAllNets -> props)',
    propReads === 1 && JSON.stringify(state.netmgr.calls) ===
      '["getAllNets","getConnectionProperties:101"]' &&
      statusReads === 1 && sleeps === 0 && readyChecks === 1,
    JSON.stringify(state.netmgr.calls));
  check('B3 the two diagnostic lines are the only verdict-relevant output and the pass stands',
    sc.v6NetmgrPropsLine(onlyOwn.readback) ===
      'V6_NETMGR_PROPS|nets=1|vpn=found|if=vpn-tun|addrs=1|routes=2|' +
      'v6routes=[{"dst":"fd2a:85e7:f05b:9218::","prefix":64}]' &&
      sc.v6NetmgrV6Line(onlyOwn.readback, onlyOwn.ownV6) ===
      'V6_NETMGR_V6|vpn=found|own_addr=present|v6routes=1|v4routes=1',
    sc.v6NetmgrPropsLine(onlyOwn.readback) + ' / ' +
      sc.v6NetmgrV6Line(onlyOwn.readback, onlyOwn.ownV6));
  resetDeps();
  state.netmgr.props[101] = propDoc('wlan0', ['192.0.2.7'], []);
  const onlyOwnNoVpn = await sc.runV6SelfCheck([OWN_ROUTE], OWN_CIDR, deps() as never);
  check('B4 no vpn-tun network => still PASS, the conclusion says vpn=none',
    onlyOwnNoVpn.result === 'pass' && onlyOwnNoVpn.routes === 0 &&
      onlyOwnNoVpn.readback !== null && onlyOwnNoVpn.readback.vpnFound === false &&
      sc.v6NetmgrV6Line(onlyOwnNoVpn.readback, onlyOwnNoVpn.ownV6) ===
      'V6_NETMGR_V6|vpn=none|own_addr=missing|v6routes=0|v4routes=0' &&
      state.netmgr.calls.length === 2);
  resetDeps();
  state.netmgr.getAllNetsThrows = true;
  const onlyOwnThrows = await sc.runV6SelfCheck([OWN_ROUTE], OWN_CIDR, deps() as never);
  check('B5 a read-back API throw => still PASS, recorded with error=<token>',
    onlyOwnThrows.result === 'pass' && onlyOwnThrows.routes === 0 &&
      onlyOwnThrows.readback !== null && onlyOwnThrows.readback.ok === false &&
      sc.v6NetmgrV6Line(onlyOwnThrows.readback, onlyOwnThrows.ownV6) ===
      'V6_NETMGR_V6|vpn=none|own_addr=missing|v6routes=0|v4routes=0' +
      '|error=getAllNets:api-error-code-201' &&
      sc.v6NetmgrPropsLine(onlyOwnThrows.readback) ===
      'V6_NETMGR_PROPS|nets=0|vpn=none|if=|addrs=0|routes=0|v6routes=[]');

  // ---- C the address evidence ---------------------------------------------
  resetDeps();
  state.noRouteAnswer = '{"dst":null,"count":0,"own_v6":"","addr_seen":null}';
  const noAddress = await sc.runV6SelfCheck([OWN_ROUTE], OWN_CIDR, deps() as never);
  check('C1 no addr_seen inside the 3 s / 200 ms box => fail address-not-seen',
    noAddress.result === 'fail' && noAddress.reason === 'address-not-seen' &&
      noAddress.addrSeen === '' && noAddress.detail === '' &&
      statusReads === 16 && sleeps === 15 && clock.now === 3000,
    JSON.stringify(noAddress));
  check('C2 the address failure never reads the NetManager',
    propReads === 0 && state.netmgr.calls.length === 0);
  resetDeps();
  state.noRouteThrows = true;
  const noStatus = await sc.runV6SelfCheck([OWN_ROUTE], OWN_CIDR, deps() as never);
  check('C3 a missing status export => unavailable status-unavailable',
    noStatus.result === 'unavailable' && noStatus.reason === 'status-unavailable' &&
      propReads === 0);
  resetDeps();
  readyFlag = false;
  const notReady = await sc.runV6SelfCheck([OWN_ROUTE, EXTRA_ROUTE], OWN_CIDR,
    deps() as never);
  check('C4 an unadopted dataplane => unavailable dataplane-not-ready, no status read',
    notReady.result === 'unavailable' && notReady.reason === 'dataplane-not-ready' &&
      notReady.readyWaitMs === 3000 && readyChecks === 16 && sleeps === 15 &&
      statusReads === 0);
  resetDeps();
  readyFlag = false;
  let readyQueue: boolean[] = [false, false, true];
  const lateDeps = deps();
  (lateDeps as { isDataplaneReady: () => boolean }).isDataplaneReady = (): boolean => {
    readyChecks++;
    if (readyQueue.length > 0) {
      return readyQueue.shift() as boolean;
    }
    return true;
  };
  const lateReady = await sc.runV6SelfCheck([OWN_ROUTE], OWN_CIDR, lateDeps as never);
  check('C5 readiness after 400 ms is measured, then the poll runs',
    lateReady.result === 'pass' && lateReady.readyWaitMs === 400 && sleeps === 2);

  // ---- D an explicit route the platform installed => pass -----------------
  resetDeps();
  state.netmgr.props[101] = propDoc('vpn-tun', [OWN_ADDR, 'fe80::1'],
    [{ dst: 'fd2a:85e7:f05b:9218::', prefix: 64 },
      { dst: 'FD00:ABCD:0:0:0:0:0:0', prefix: 48 },
      { dst: '10.0.0.0', prefix: 8 }]);
  const verified = await sc.runV6SelfCheck([OWN_ROUTE, EXTRA_ROUTE], OWN_CIDR,
    deps() as never);
  check('D1 an explicit route present in the platform routes => PASS with its count',
    verified.result === 'pass' && verified.routes === 1 && verified.verified === 1 &&
      verified.readback !== null,
    JSON.stringify(verified));
  check('D2 the read-back went getAllNets -> getConnectionProperties(vpn-tun handle)',
    JSON.stringify(state.netmgr.calls) ===
      '["getAllNets","getConnectionProperties:101"]',
    JSON.stringify(state.netmgr.calls));
  const props = verified.readback as {
    nets: number; vpnFound: boolean; iface: string; addrs: number; routes: number;
    v6Addrs: string[]; v6Routes: Array<{ dst: string; prefixLength: number }>;
  };
  check('D3 the read-back keeps the platform view: 1 net, vpn-tun, 2 addrs, 3 routes, 2 v6',
    props.nets === 1 && props.vpnFound === true && props.iface === 'vpn-tun' &&
      props.addrs === 2 && props.routes === 3 && props.v6Addrs.length === 2 &&
      props.v6Routes.length === 2, JSON.stringify(props));
  check('D4 the canonical spelling difference is not a route mismatch',
    sc.readbackHasRoute(props as never, EXTRA_ROUTE) === true);

  // ---- E a route the platform did NOT install => fail ---------------------
  resetDeps();
  state.netmgr.props[101] = propDoc('vpn-tun', [OWN_ADDR],
    [{ dst: 'fd2a:85e7:f05b:9218::', prefix: 64 }]);
  const routeMissing = await sc.runV6SelfCheck([OWN_ROUTE, EXTRA_ROUTE], OWN_CIDR,
    deps() as never);
  check('E1 a missing explicit route => fail netmgr-route-missing|<dst>/<len>',
    routeMissing.result === 'fail' &&
      routeMissing.reason === 'netmgr-route-missing' &&
      routeMissing.detail === 'fd00:abcd::/48' && routeMissing.verified === 0 &&
      routeMissing.readback !== null,
    JSON.stringify(routeMissing));
  check('E2 the SELFCHECK line names the missing route',
    sc.v6SelfCheckFailLine(7, 1, 'mld', routeMissing.reason, routeMissing.detail, 0) ===
      'V6_ROUTE_SELFCHECK|gen=7|routes=1|ready_wait_ms=0|addr_seen=mld|' +
      'result=fail|reason=netmgr-route-missing|fd00:abcd::/48');

  // ---- F no vpn-tun network => unavailable --------------------------------
  resetDeps();
  state.netmgr.props[101] = propDoc('wlan0', ['192.0.2.7'], []);
  const noVpn = await sc.runV6SelfCheck([OWN_ROUTE, EXTRA_ROUTE], OWN_CIDR,
    deps() as never);
  check('F1 no vpn-tun network => unavailable netmgr-readback-failed|vpn-tun-missing',
    noVpn.result === 'unavailable' &&
      noVpn.reason === 'netmgr-readback-failed' && noVpn.detail === 'vpn-tun-missing' &&
      noVpn.readback !== null && noVpn.readback.vpnFound === false,
    JSON.stringify(noVpn));

  // ---- G an API throw => unavailable --------------------------------------
  resetDeps();
  state.netmgr.getAllNetsThrows = true;
  const getAllThrows = await sc.runV6SelfCheck([OWN_ROUTE, EXTRA_ROUTE], OWN_CIDR,
    deps() as never);
  check('G1 a getAllNets throw => unavailable netmgr-readback-failed|getAllNets:code',
    getAllThrows.result === 'unavailable' &&
      getAllThrows.reason === 'netmgr-readback-failed' &&
      getAllThrows.detail === 'getAllNets:api-error-code-201',
    JSON.stringify(getAllThrows));
  resetDeps();
  state.netmgr.propsThrows = true;
  const propsThrow = await sc.runV6SelfCheck([OWN_ROUTE, EXTRA_ROUTE], OWN_CIDR,
    deps() as never);
  check('G2 a getConnectionProperties throw => unavailable with that API token',
    propsThrow.result === 'unavailable' &&
      propsThrow.detail === 'getConnectionProperties:api-error-code-2100002',
    JSON.stringify(propsThrow));

  // ---- H the own address absent from the read-back => fail ---------------
  resetDeps();
  state.netmgr.props[101] = propDoc('vpn-tun', ['fd2a:85e7:f05b:9999::1'],
    [{ dst: 'fd2a:85e7:f05b:9218::', prefix: 64 },
      { dst: 'fd00:abcd::', prefix: 48 }]);
  const addrMissing = await sc.runV6SelfCheck([OWN_ROUTE, EXTRA_ROUTE], OWN_CIDR,
    deps() as never);
  check('H1 the own address missing from linkAddresses => fail netmgr-addr-missing',
    addrMissing.result === 'fail' && addrMissing.reason === 'netmgr-addr-missing' &&
      addrMissing.detail === OWN_ADDR,
    JSON.stringify(addrMissing));

  // ---- I OFF STATE IS INERT ----------------------------------------------
  resetDeps();
  const off = await sc.runV6SelfCheck([], '', deps() as never);
  check('I1 no v6 input => zero readiness reads, zero status reads, zero NetManager calls',
    off.routes === 0 && off.addrSeen === '' && off.readback === null &&
      off.result === 'pass' && readyChecks === 0 && statusReads === 0 &&
      propReads === 0 && sleeps === 0 && state.netmgr.calls.length === 0);

  // ---- J the fixed log-line spellings ------------------------------------
  check('J1 pass line (address-only) spelling',
    sc.v6SelfCheckPassLine(5, 0, 'mld', 206) ===
      'V6_ROUTE_SELFCHECK|gen=5|routes=0|ready_wait_ms=206|addr_seen=mld|result=pass');
  check('J2 pass line (explicit routes) spelling',
    sc.v6SelfCheckPassLine(5, 2, 'dad-ns', 0) ===
      'V6_ROUTE_SELFCHECK|gen=5|routes=2|ready_wait_ms=0|addr_seen=dad-ns|result=pass');
  check('J3 address-not-seen fail line spelling',
    sc.v6SelfCheckFailLine(5, 0, '', 'address-not-seen', '', 200) ===
      'V6_ROUTE_SELFCHECK|gen=5|routes=0|ready_wait_ms=200|addr_seen=|' +
      'result=fail|reason=address-not-seen');
  check('J4 unavailable line carries the reason and its cause',
    sc.v6SelfCheckUnavailableLine(5, 1, 'mld', 'netmgr-readback-failed',
      'vpn-tun-missing', 0) ===
      'V6_ROUTE_SELFCHECK|gen=5|routes=1|ready_wait_ms=0|addr_seen=mld|' +
      'result=unavailable|reason=netmgr-readback-failed|vpn-tun-missing');
  const propsLine = sc.v6NetmgrPropsLine({
    ok: true, error: '', nets: 2, vpnFound: true, iface: 'vpn-tun', addrs: 3,
    routes: 5, v6Addrs: [OWN_ADDR],
    v6Routes: [
      { dst: 'fd2a:85e7:f05b:9218::', prefixLength: 64 },
      { dst: 'fd00:abcd::', prefixLength: 48 }
    ]
  } as never);
  check('J5 V6_NETMGR_PROPS line format (counts + family-2 route list only)',
    propsLine === 'V6_NETMGR_PROPS|nets=2|vpn=found|if=vpn-tun|addrs=3|routes=5|' +
      'v6routes=[{"dst":"fd2a:85e7:f05b:9218::","prefix":64},' +
      '{"dst":"fd00:abcd::","prefix":48}]',
    propsLine);
  check('J6 V6_NETMGR_PROPS for "no vpn network" keeps every field',
    sc.v6NetmgrPropsLine({
      ok: true, error: '', nets: 1, vpnFound: false, iface: '', addrs: 0,
      routes: 0, v6Addrs: [], v6Routes: []
    } as never) ===
      'V6_NETMGR_PROPS|nets=1|vpn=none|if=|addrs=0|routes=0|v6routes=[]');
  check('J7 V6_NETMGR_V6 conclusion: found/present counts, none/missing, error token',
    sc.v6NetmgrV6Line({
      ok: true, error: '', nets: 1, vpnFound: true, iface: 'vpn-tun', addrs: 2,
      routes: 4, v6Addrs: [OWN_ADDR],
      v6Routes: [{ dst: 'fd2a:85e7:f05b:9218::', prefixLength: 64 },
        { dst: 'fd00:abcd::', prefixLength: 48 }]
    } as never, OWN_ADDR) ===
      'V6_NETMGR_V6|vpn=found|own_addr=present|v6routes=2|v4routes=2' &&
      sc.v6NetmgrV6Line({
        ok: true, error: '', nets: 1, vpnFound: false, iface: '', addrs: 0,
        routes: 0, v6Addrs: [], v6Routes: []
      } as never, OWN_ADDR) ===
      'V6_NETMGR_V6|vpn=none|own_addr=missing|v6routes=0|v4routes=0' &&
      sc.v6NetmgrV6Line({
        ok: false, error: 'getAllNets:api-error-code-201', nets: 0, vpnFound: false,
        iface: '', addrs: 0, routes: 0, v6Addrs: [], v6Routes: []
      } as never, OWN_ADDR) ===
      'V6_NETMGR_V6|vpn=none|own_addr=missing|v6routes=0|v4routes=0' +
      '|error=getAllNets:api-error-code-201' &&
      sc.v6NetmgrV6Line(null, OWN_ADDR) ===
      'V6_NETMGR_V6|vpn=none|own_addr=missing|v6routes=0|v4routes=0' +
      '|error=readback-unavailable');

  // ---- K the VPE wiring ---------------------------------------------------
  check('K1 the retired native probe has NO call site anywhere',
    !ABILITY_SRC.includes('connectorV6SelfCheck') &&
      !CONNECTOR_SRC.includes('connectorV6SelfCheck') &&
      !EXGEN_HOOK_SRC.includes('connectorV6SelfCheck') &&
      !RELAY_HOOK_SRC.includes('connectorV6SelfCheck') &&
      !SELFCHECK_SRC.includes('runV6RouteProbes'));
  check('K2 the ONE session call site injects the real seams',
    (ABILITY_SRC.match(/runV6SelfCheck\(plan\.routes,/g) ?? []).length === 1 &&
      order(ABILITY_SRC, [
        'const outcome: V6SelfCheckOutcome = await runV6SelfCheck(plan.routes,',
        'plan.ownV6Cidr, {',
        'isDataplaneReady: (): boolean => this.v6DataplaneReady(),',
        'readStatus: (): V6AddrReading | null => this.readV6AddrEvidence(),',
        'readProps: (): Promise<V6NetmgrReadback | null> =>',
        'readVpnTunConnectionProps(V6_VPN_INTERFACE),'
      ]));
  check('K3 both diagnostic lines are emitted at warn level BEFORE the verdict lines',
    order(ABILITY_SRC, [
      'if (outcome.readback !== null) {',
      "hilog.warn(DOMAIN, TAG, '%{public}s', v6NetmgrPropsLine(outcome.readback));",
      'if (outcome.routes === 0) {',
      'v6NetmgrV6Line(outcome.readback, outcome.ownV6));',
      'if (outcome.result === V6_RESULT_UNAVAILABLE) {'
    ]));
  const passLineAt: number = ABILITY_SRC.indexOf(
    'v6SelfCheckPassLine(gen, outcome.routes, outcome.addrSeen,');
  check('K3b (fix: doorbell access-before-open; pass line WARN (0.0.63)) the ' +
    'self-check pass line is logged at WARN (the device keeps only W/E)',
    passLineAt > 0 &&
      ABILITY_SRC.lastIndexOf('hilog.warn(', passLineAt) >
      ABILITY_SRC.lastIndexOf('hilog.info(', passLineAt),
    'pass line level');
  check('K4 the readiness gate reads the core\'s adopted WG device, fail-closed',
    ABILITY_SRC.includes('const wg: WgDataplaneStatus | undefined = status.wg;') &&
      ABILITY_SRC.includes('return wg !== undefined && wg.device_up === true;'));
  check('K5 the plan is stashed at BOTH submit points from the submitted routes + own cidr',
    (ABILITY_SRC.match(/this\.pendingV6Plan = hasV6Config\(merged\)/g) ?? []).length === 2 &&
      ABILITY_SRC.includes('const overlay = v6OverlayRoutes(config);') &&
      ABILITY_SRC.includes('ownV6Cidr: this.v6OwnCidrOf(config)') &&
      ABILITY_SRC.includes('return `${address}/${typeof prefix === \'number\' ? prefix : 128}`;'));
  check('K6 OFF: nothing is planned/scheduled without a v6 config',
    !ABILITY_SRC.includes('pendingV6Targets') &&
      order(ABILITY_SRC, [
        'const plan: V6SelfCheckPlan | null = this.pendingV6Plan;',
        'if (gen < 0 || plan === null) {',
        'return;'
      ]));
  check('K7 the read-back wrapper uses the two promise APIs the SDK declares',
    CONNECTOR_SRC.includes('handles = await connection.getAllNets();') &&
      CONNECTOR_SRC.includes('props = await connection.getConnectionProperties(handles[i]);') &&
      CONNECTOR_SRC.includes("props.interfaceName !== interfaceName"));

  // ---- L the H4 fail sequence (source order) ------------------------------
  const degradeStart: number = ABILITY_SRC.indexOf('private async degradeV6Generation');
  const degradeEnd: number = ABILITY_SRC.indexOf('private publishV6StatusNow', degradeStart);
  const degradeBody: string = degradeStart >= 0 && degradeEnd > degradeStart
    ? ABILITY_SRC.substring(degradeStart, degradeEnd) : '';
  check('L1 fail/unavailable => receipt(false) -> token -> latch -> v4-only rebuild (order)',
    degradeBody.length > 0 && order(degradeBody, [
      'this.reportV6Receipt(gen, false);',
      'reason=%{public}s|had_v6=1',
      'this.v6FallbackLatched = true;',
      'this.performControlledRecreate(\n        reason, V6_FALLBACK_ACK_KIND);'
    ]));
  check('L2 both self-check outcomes reach the SAME H4 fallback',
    ABILITY_SRC.includes("await this.degradeV6Generation(gen, 'v6-selfcheck-unavailable');") &&
      ABILITY_SRC.includes("await this.degradeV6Generation(gen, 'v6-route-not-captured');"));
  check('L3 the fallback ACK kind is the budget-exempt v6-fallback',
    ABILITY_SRC.includes("const V6_FALLBACK_ACK_KIND: string = 'v6-fallback';"));

  // ---- M UI state texts ---------------------------------------------------
  const texts: Array<[string, string, string]> = [
    ['off', '', '关'],
    ['retiring', '', '关闭中（重连后生效）'],
    ['pending', '', '已启用（重连后生效）'],
    ['waiting', '', '已启用，等待管理端下发 IPv6 地址'],
    ['address', '', '已下发地址（待验证路由）'],
    ['checking', '', '已下发地址（正在验证路由…）'],
    // The two PASS wordings: address-only, and address + verified route count.
    ['active', 'dad-ns', '已生效（地址已验证：dad-ns）'],
    ['active', 'mld', '已生效（地址已验证：mld）'],
    ['active', 'mld|routes=2', '已生效（地址与 2 条 v6 路由已验证）'],
    // The fail/unavailable wordings.
    ['fallback', 'address-not-seen', '已回退（地址证据缺失）'],
    ['fallback', 'netmgr-route-missing:fd00:abcd::/48',
      '已回退（v6 路由未装：fd00:abcd::/48）'],
    ['fallback', 'netmgr-addr-missing:' + OWN_ADDR,
      '已回退（v6 地址未装：' + OWN_ADDR + '）'],
    ['fallback', 'netmgr-readback-failed:vpn-tun-missing',
      '已回退（netmanager 回读失败：未找到 vpn-tun 网络）'],
    ['fallback', 'netmgr-readback-failed:getAllNets:api-error-code-201',
      '已回退（netmanager 回读失败：getAllNets:api-error-code-201）'],
    ['fallback', 'dataplane-not-ready', '已回退（数据面未就绪）'],
    ['fallback', 'status-unavailable', '已回退（核心未提供 v6 探测状态）']
  ];
  let textOk: boolean = true;
  for (let i = 0; i < texts.length; i++) {
    const got: string = sc.v6StateText(texts[i][0], texts[i][1]);
    if (got !== texts[i][2]) {
      textOk = false;
      console.log(`     state ${texts[i][0]}: expected ${texts[i][2]}, got ${got}`);
    }
  }
  check('M1 every v6 state has its documented Chinese wording', textOk);
  check('M2 the published active state carries the address evidence (and route count)',
    order(ABILITY_SRC, [
      'state = V6_STATE_ACTIVE;',
      'reason = this.v6SelfCheckReason;'
    ]) && ABILITY_SRC.includes('`${outcome.addrSeen}|routes=${outcome.routes}`'));
  check('M3 the page renders the status through the shared wording',
    PAGE_SRC.includes('v6StateText(view.state, view.reason)') &&
      PAGE_SRC.includes("rows.push({ label: 'IPv6 状态', value: v6StateText(v6View.state, v6View.reason) });"));
  check('M4 the switch card states the D5 named disclosure',
    PAGE_SRC.includes('出口节点同时接管 IPv4 与 IPv6') &&
      PAGE_SRC.includes('未选择出口节点时，设备全局 IPv6 仍走系统原路由'));
  check('M5 NO "与官方移动端一致" claim anywhere',
    !PAGE_SRC.includes('与官方移动端一致') && !ABILITY_SRC.includes('与官方移动端一致'));
  check('M6 the switch card is in the settings page, labelled 实验性 and default OFF',
    PAGE_SRC.includes("this.sectionTitle('IPv6（实验性）')") &&
      PAGE_SRC.includes('ipv6SwitchCard()') &&
      PAGE_SRC.includes('@State ipv6OverlayEnabled: boolean = false;'));
  check('M7 the published v6 section reaches the page (UiStatusDocument.v6)',
    ABILITY_SRC.includes('this.buildV6UiStatus()') &&
      CONNECTOR_SRC.includes('v6?: Object;') &&
      PAGE_SRC.includes('readV6View(this.published.v6)'));

  // ---- N the declared route list the shell submits ------------------------
  const routes = [
    { destination: 'fd2a:85e7:f05b:9218::', prefixLength: 64, gateway: 'fd2a:85e7:f05b:9218::2',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: false, family: 2 },
    { destination: '::', prefixLength: 0, gateway: 'fd2a:85e7:f05b:9218::2',
      hasGateway: true, isDefaultRoute: true, isExcludedRoute: false, family: 2 },
    { destination: '10.0.0.0', prefixLength: 8, gateway: '100.64.0.1',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: false },
    { destination: '198.51.100.1', prefixLength: 32, gateway: '100.64.0.1',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: true },
    { destination: '2001:db8:ff::', prefixLength: 48, gateway: '100.64.0.1',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: true, family: 2 }
  ];
  const overlay = vpnConfig.v6OverlayRoutes({
    tunnelAddress: '100.64.0.7', tunnelPrefixLength: 16, interfaceName: 'vpn-tun',
    routes: routes, dnsServers: [], mtu: 1280, peerEndpoint: '',
    tunnelAddressV6: OWN_ADDR, tunnelPrefixLengthV6: 64,
    ownV6Cidr: OWN_CIDR, v6Gen: 3
  });
  check('N1 declared v6 overlay routes = non-excluded family 2, ::/0 included',
    overlay.length === 2 && overlay[0].network === 'fd2a:85e7:f05b:9218::' &&
      overlay[1].network === '::');
  const explicitHere = sc.explicitV6Routes(overlay, OWN_CIDR);
  check('N2 only the own /64 is filtered out of that list; ::/0 stays explicit',
    explicitHere.length === 1 && explicitHere[0].network === '::' &&
      explicitHere[0].prefixLength === 0);

  // ---- V7 the product switch: default OFF + persistence + start channel ---
  check('V7 the store ships DEFAULT OFF',
    STORE_SRC.includes('export const IPV6_OVERLAY_DEFAULT_ENABLED: boolean = false;'));
  const root: string = join(workDir, 'files');
  mkdirSync(root);
  check('V7 a missing preference document is OFF',
    (await store.loadIpv6OverlayEnabled(root)) === false);
  await nodeFs.writeFile(join(root, 'netbird-ipv6-overlay.json'), '{"v":1,"enabled":true}');
  check('V7 a persisted ON value is read back',
    (await store.loadIpv6OverlayEnabled(root)) === true);
  await nodeFs.writeFile(join(root, 'netbird-ipv6-overlay.json'), '{"v":1,"enabled":"yes"}');
  check('V7 a non-boolean value is the default (OFF)',
    (await store.loadIpv6OverlayEnabled(root)) === false);
  await nodeFs.writeFile(join(root, 'netbird-ipv6-overlay.json'), '{"v":2,"enabled":true}');
  check('V7 an unknown document version is the default (OFF)',
    (await store.loadIpv6OverlayEnabled(root)) === false);
  await nodeFs.writeFile(join(root, 'netbird-ipv6-overlay.json'), '{not json');
  check('V7 corrupt JSON is the default (OFF)',
    (await store.loadIpv6OverlayEnabled(root)) === false);
  await nodeFs.unlink(join(root, 'netbird-ipv6-overlay.json'));
  check('V7 save + load round-trips ON then OFF',
    (await store.saveIpv6OverlayEnabled(root, true)) === true &&
      (await store.loadIpv6OverlayEnabled(root)) === true &&
      (await store.saveIpv6OverlayEnabled(root, false)) === true &&
      (await store.loadIpv6OverlayEnabled(root)) === false);
  const overlayPath: string = join(root, 'netbird-ipv6-overlay.json');
  check('V7 the store writes ONLY its own document (atomic rename, no temp left)',
    (await nodeFs.readFile(overlayPath, 'utf8')) === '{"v":1,"enabled":false}' &&
      readdirSync(root).length === 1 && state.paths.every((p: string): boolean =>
        p === overlayPath || p === `${overlayPath}.tmp`));
  check('V7 the switch has exactly ONE start-config key, disable_ipv6 = !switch',
    CONNECTOR_SRC.includes("cfg['disable_ipv6'] = device.disable_ipv6 === true;") &&
      ABILITY_SRC.includes('device.disable_ipv6 = false;'));
  check('V7 the start-document builder keeps the pre-S4 bytes when no switch is injected',
    CONNECTOR_SRC.includes('if (device.disable_ipv6 !== undefined) {'));
  const device = { management_url: 'https://mgmt.example', private_key: 'x' };
  const omitted: Record<string, unknown> = JSON.parse(
    connector.buildConnectorConfigJson(device as never, false));
  const omittedNull: Record<string, unknown> = JSON.parse(
    connector.buildConnectorConfigJson(device as never, false, null));
  check('V7 two-arg and three-arg(null) documents stay byte-identical (no v6 key)',
    JSON.stringify(omitted) === JSON.stringify(omittedNull) &&
      omitted['disable_ipv6'] === undefined);
  const switchedOff: Record<string, unknown> = JSON.parse(
    connector.buildConnectorConfigJson(
      { management_url: 'https://mgmt.example', private_key: 'x', disable_ipv6: true } as never,
      false));
  const switchedOn: Record<string, unknown> = JSON.parse(
    connector.buildConnectorConfigJson(
      { management_url: 'https://mgmt.example', private_key: 'x', disable_ipv6: false } as never,
      false));
  check('V7 the injected switch maps to disable_ipv6 = !switch',
    switchedOff['disable_ipv6'] === true && switchedOn['disable_ipv6'] === false);

  // ---- V7b (fix: doorbell access-before-open; pass line WARN (0.0.63)) ----
  // The VPE polls the doorbell every 500 ms. A MISSING file must NOT reach
  // fs.open: the platform logs `file_api: Failed to open file for libuv error
  // -2` on every attempt and the device log fills up. The store therefore
  // gates the open behind `fs.accessSync` (same discipline as
  // NetBirdConnector.readPublishedStatus), and the bounded reader is
  // untouched.
  state.fsOpenCalls = 0;
  state.openPaths.length = 0;
  const missingDoorbell = await store.readIpv6SwitchRequest(root);
  check('V7b (fix: doorbell access-before-open; pass line WARN (0.0.63)) a missing ' +
    'doorbell file answers null WITHOUT any fs.open',
    missingDoorbell === null && state.fsOpenCalls === 0 &&
      state.openPaths.indexOf(`${root}/netbird-ipv6-switch-request.json`) < 0,
    JSON.stringify({ opens: state.fsOpenCalls, paths: state.openPaths }));
  const wroteDoorbell = await store.writeIpv6SwitchRequest(
    root, 'req-doorbell', 'https://mgmt.example', true, 1790000000000);
  state.fsOpenCalls = 0;
  state.openPaths.length = 0;
  const presentDoorbell = await store.readIpv6SwitchRequest(root);
  check('V7b (fix: doorbell access-before-open; pass line WARN (0.0.63)) an existing ' +
    'doorbell file IS opened once and parsed',
    wroteDoorbell === true && presentDoorbell !== null &&
      presentDoorbell.id === 'req-doorbell' && presentDoorbell.enabled === true &&
      state.fsOpenCalls === 1 &&
      state.openPaths[0] === `${root}/netbird-ipv6-switch-request.json`,
    JSON.stringify({ read: presentDoorbell, opens: state.fsOpenCalls,
      paths: state.openPaths }));
  check('V7b (fix: doorbell access-before-open; pass line WARN (0.0.63)) the store ' +
    'gates the doorbell open behind fs.accessSync',
    STORE_SRC.indexOf('if (!fs.accessSync(path))') > 0 &&
      STORE_SRC.indexOf('if (!fs.accessSync(path))') <
      STORE_SRC.indexOf('text = await readTextBounded(path);'),
    'store source');

  // ---- V8 the NAPI seams ---------------------------------
  state.setDisableCalls = [];
  state.setDisableAnswer = '{"ok":true,"reconnect_required":true}';
  const setAnswer = connector.connectorSetDisableIpv6(true);
  check('V8 the runtime setter passes the disable flag and projects the answer',
    state.setDisableCalls.length === 1 && state.setDisableCalls[0] === true &&
      setAnswer !== null && setAnswer.ok === true &&
      setAnswer.reconnect_required === true);
  state.setDisableAnswer = '{"ok":false,"error":"no-connector"}';
  const refused = connector.connectorSetDisableIpv6(false);
  check('V8 a refused setter answers ok=false with the core error class',
    refused !== null && refused.ok === false && refused.error === 'no-connector');
  state.setDisableThrows = true;
  check('V8 a missing setter export answers null (never a throw)',
    connector.connectorSetDisableIpv6(true) === null);
  state.setDisableThrows = false;
  state.noRouteAnswer = '{"dst":"FD2A:85E7:F05B:9218:0:0:DEAD:BEEF","count":3,' +
    '"own_v6":"fd2a:85e7:f05b:9218::7","addr_seen":"dad-ns",' +
    '"targets":[{"dst":"FD2A:85E7:F05B:9218:0:0:DEAD:BEEF","captured":true,' +
    '"via":"no-route"}],"probe_unavailable":null}';
  const noRoute = connector.connectorV6NoRoute();
  check('V8 the extended status still projects addr_seen/own_v6 (and the legacy keys)',
    noRoute !== null && noRoute.addrSeen === 'dad-ns' &&
      noRoute.ownV6 === 'fd2a:85e7:f05b:9218::7' && noRoute.count === 3 &&
      noRoute.targets.length === 1 && noRoute.probeUnavailable === '');
  state.noRouteAnswer = '{"dst":null,"count":0}';
  const noRouteEmpty = connector.connectorV6NoRoute();
  check('V8 the core\'s honest null/0 is NOT the "no export" null; missing keys stay empty',
    noRouteEmpty !== null && noRouteEmpty.dst === null && noRouteEmpty.count === 0 &&
      noRouteEmpty.ownV6 === '' && noRouteEmpty.addrSeen === '' &&
      noRouteEmpty.targets.length === 0);
  state.noRouteThrows = true;
  check('V8 a missing status export answers null (self-check unavailable)',
    connector.connectorV6NoRoute() === null);
  state.noRouteThrows = false;
  check('V8 the VPE consumes the address evidence through the wrapper',
    ABILITY_SRC.includes('const snapshot: V6NoRouteSnapshot | null = connectorV6NoRoute();'));

  // ---- V9 the runtime switch + close-side reconnect flow -------------------
  check('V9 the page persists the switch and rings the VPE doorbell',
    PAGE_SRC.includes('saveIpv6OverlayEnabled(getContext(this).filesDir, isOn)') &&
      PAGE_SRC.includes('writeIpv6SwitchRequest(getContext(this).filesDir, requestId,'));
  check('V9 the page shows 重连后生效 for a live session until it converges',
    PAGE_SRC.includes("return '已保存，重连后生效';"));
  check('V9 the VPE applies the switch through connectorSetDisableIpv6',
    order(ABILITY_SRC, [
      'const disableIpv6: boolean = !enabled;',
      'this.ipv6OverlayEnabled = enabled;',
      'answer = connectorSetDisableIpv6(disableIpv6);'
    ]));
  check('V9 switch-off withdraws first, then the v4-only rebuild (order)',
    order(ABILITY_SRC, [
      'const hadV6: boolean = this.v6SnapshotCarriesV6();',
      'const converged: boolean = await this.waitV6SnapshotBounded(false);',
      "this.performControlledRecreate('v6-switch', 'user')"
    ]) && ABILITY_SRC.includes("target=%{public}s|result=%{public}s"));
  check('V9 switch-ON on a live connection prompts a reconnect (core contract: no auto dual-stack)',
    order(ABILITY_SRC, [
      'if (enabled) {',
      'this.v6SwitchReconnectNeeded = answer.reconnect_required === true;',
      "result=%{public}s', this.requestId,"
    ]) && ABILITY_SRC.includes("? 'reconnect-required' : 'applied'"));
  check('V9 a bounded convergence wait exists (no unbounded loop)',
    ABILITY_SRC.includes('const deadline: number = Date.now() + V6_SWITCH_CONVERGE_WAIT_MS;') &&
      ABILITY_SRC.includes('if (Date.now() >= deadline) {'));
  check('V9 the switch mailbox rides the EXISTING 500 ms tick (no new timer)',
    order(ABILITY_SRC, [
      'this.maybePollRouteApplyRequest();',
      'this.maybePollV6SwitchRequest();',
      '}, ROUTE_APPLY_MAILBOX_MS);'
    ]) && !ABILITY_SRC.includes('setInterval((): void => {\n      this.maybePollV6SwitchRequest'));

  console.log(`${count} v6 self-check assertions passed`);
} finally {
  rmSync(dir, { recursive: true, force: true });
}
