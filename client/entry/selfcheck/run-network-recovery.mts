// F1–F5 (v0.0.27 overnight-outage fix) — host-side checks, no device, no build.
//
// The directive is REPORT.md §5, whose evidence is §2–§4:
//   F1  the host-side socket-supply gate must be INSTANTANEOUS, not latched: a
//       supply is refused only while the platform CURRENTLY reports no usable
//       physical default network (REPORT.md §0.1/§2.4: the remembered
//       `networkDirty` latch stayed true for 5 h 29 m after ONE aborted
//       recovery and refused every management/signal/relay/DNS socket).
//   F2  the recovery must not depend on a new netId edge: it is re-invoked from
//       the EXISTING 5 s watcher tick while incomplete, and its 13 silent
//       `break`s now report a stage token (HiLog WARN + the diagnostics/tee
//       path, so the stage reaches netbird-vpn.log).
//   F3  a network switch must never empty the core's DNS list: the seam always
//       carries a resolved address (and the core no longer wipes on an empty
//       one — pinned in client/core/tests/network_change_keeps_dns_f3.rs).
//   F4  upstream's callback semantics (android-client NetworkChangeDetector
//       .java:211-230 / ConcreteNetworkAvailabilityListener.java:70-84): dedupe
//       on the network identity, ignore the first observation after subscribe,
//       treat a capability change on the default handle as a trigger.
//   F5  the extension owns network handling; the UI is not required.
//
// Same discipline as run-exclusion-generation.mts: the REAL production files
// are copied BYTE-IDENTICALLY into OS-temp fixtures and the REAL extension class
// is driven; @ohos.* / libnetbird_core.so are functional stubs injected by
// exclusion-generation-hooks.mjs. The fixture is never rewritten.
//
// Run: node client/entry/selfcheck/run-network-recovery.mts
// Exit 0 = all assertions pass; exit 1 = fixture unreadable or any failure.

import { readFileSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { register } from 'node:module';

register(new URL('./exclusion-generation-hooks.mjs', import.meta.url).href);

const HERE = dirname(fileURLToPath(import.meta.url));
const ETS = join(HERE, '..', 'src', 'main', 'ets');
const REAL_DIR = join(ETS, 'vpnextensionability');
const REAL_ROUTES_DIR = join(ETS, 'routes');
const STAGED_ROUTES = ['NetBirdRouteStore', 'NetBirdRoutePreferences'];
const REAL_ENTRY_DIR = join(ETS, 'entryability');
const FIXTURE_FILESDIR = '/tmp/n2h-net-recovery-fixture';
const REQUEST_ID = 'req-net-rec';
// Mirrors the shipped constant (asserted equal below).
const RETRY_MIN_MS = 15000;

// The modules staged byte-identically (the same list run-exclusion-generation.mts
// stages — the fixture link surface of the whole extension).
const STAGED = ['NetBirdVpnExtensionAbility', 'NetBirdConnector',
  'NetBirdVpnConfig', 'NetBirdRouteValidation', 'NetBirdEndpointExclusion',
  'NetBirdInterfaceStatsProbe', 'NetBirdPhysicalNetworkPolicy',
  // 0.0.34 peer-status lag fix (REPORT §5 F1/F4): the publish-debounce policy
  // the REAL extension now imports by value — zero imports, no erased type
  // crossing the value import, staged byte-identically, no shim.
  'NetBirdStatusPolicy',
  // 0.0.54 data-plane watchdog: the pure policy the REAL extension imports by
  // value; group L drives it through the real watcher tick.
  'NetBirdDataPlanePolicy',
  'NetBirdUiModel', 'NetBirdRecreatePolicy', 'NetBirdDiagnosticsCore', 'NetBirdDiagTestExit',
  'NetBirdN2Stimulus', 'NetBirdN2AEvent', 'NetBirdN2Sandwich',
  'NetBirdN2ControlRequest', 'NetBirdN2CdPlan', 'NetBirdN2Ring'];
const SHIM_TYPES: Record<string, string[]> = {
  NetBirdConnector: ['ConnectorStatusResult', 'CoreNetworkConfig', 'CoreRouteEntry',
    'ConnectorStartResult', 'ConnectorLogoutResult', 'DeviceConfigFile', 'ManagementEndpoint',
    'NativeTcpSocketOpen', 'RelayAdvertisedView', 'RouteSetAppliedResult',
    'SocketFeedResult', 'SocketSupplyRequest', 'TunReleaseResult', 'WgFeedResult',
    'IceMuxArmResult', 'PhysicalBearerFacts',
    'PhoneLogConfigureResult', 'PhoneLogSummary'],
  NetBirdUiModel: ['UiNetworkConfig', 'UiStatusDocument'],
  NetBirdEndpointExclusion: ['ExcludedRouteEntry', 'EndpointResolution',
    'ExclusionBuildResult', 'ExclusionEndpoint', 'RelayEndpoint',
    'DnsDerivationInput', 'DnsDerivationResult', 'DnsNetProbe',
    'DnsPlatformNetAddress',
    'StunDerivationResult', 'StunUriEntry', 'StunParseResult', 'StunEndpoint'],
  NetBirdVpnConfig: ['VpnRouteConfig', 'VpnTunnelConfig',
    'TunnelSubnetRouteOutcome', 'CaptureRouteOutcome'],
  NetBirdRouteValidation: ['RouteCheckResult', 'RouteViolation'],
  NetBirdN2Stimulus: ['N2StimulusDecision', 'N2StimulusReply'],
  NetBirdN2AEvent: ['N2AEventDecision', 'N2AEventRequest', 'N2AEventReply'],
  NetBirdN2Sandwich: ['N2SandwichPost'],
  NetBirdN2ControlRequest: ['N2ControlDecision', 'N2ControlRequest'],
  NetBirdN2CdPlan: ['N2CdPlanDecision', 'N2CdPlanRequest', 'N2BearerFacts'],
  NetBirdN2Ring: ['N2RingDumpDecision', 'N2RingDumpRequest',
    'N2RingAckDecision', 'N2RingAckRequest']
};

let passed: number = 0;
let failedCount: number = 0;
function check(name: string, condition: boolean, detail?: string): void {
  if (condition) {
    passed++;
    console.log('ok   ' + name);
  } else {
    failedCount++;
    console.log('FAIL ' + name + (detail !== undefined ? ' — ' + detail : ''));
  }
}

const G: Record<string, unknown> = globalThis as unknown as Record<string, unknown>;

function logs(): string[] {
  return (G['__NB_LOG'] as string[]) ?? [];
}
function resetLog(): void {
  G['__NB_LOG'] = [];
}
function linesWith(prefix: string): string[] {
  return logs().filter((l: string): boolean => l.indexOf(prefix) >= 0)
    .map((l: string): string => l.slice(l.indexOf(prefix)));
}
function lastLine(prefix: string): string {
  const hits = linesWith(prefix);
  return hits.length === 0 ? '' : hits[hits.length - 1];
}
function fieldOf(line: string, key: string): string {
  const hit = line.split('|').find((f: string): boolean => f.indexOf(key + '=') === 0);
  return hit === undefined ? '' : hit.slice(key.length + 1);
}
// 0.0.50 C: the diagnostics writer's `event` calls (recorded by the shim below),
// so a persistent `vpn_recovery_stage` record is assertable on the host.
function diagEvents(): Record<string, unknown>[] {
  return (G['__NB_DIAG_EVENTS'] as Record<string, unknown>[]) ?? [];
}
function resetDiagEvents(): void {
  G['__NB_DIAG_EVENTS'] = [];
}
function stageRecorded(stage: string, result: string): boolean {
  return diagEvents().some((e: Record<string, unknown>): boolean => {
    const fields: Record<string, string> = (e['fields'] as Record<string, string>) ?? {};
    return e['name'] === 'vpn_recovery_stage' && fields['stage'] === stage &&
      fields['result'] === result;
  });
}
// 0.0.60 V5 de-dupe: a later trigger inside RECOVERY_DEDUPE_WINDOW_MS on an
// already-recovered generation is recorded through the EXISTING
// `vpn_recovery_skip` milestone (reason=recently-recovered) — the reviewed
// milestone surface stays closed.
function recoverySkipRecorded(reason: string): boolean {
  return diagEvents().some((e: Record<string, unknown>): boolean => {
    const fields: Record<string, string> = (e['fields'] as Record<string, string>) ?? {};
    return e['name'] === 'vpn_recovery_skip' && fields['reason'] === reason;
  });
}
// 0.0.54 data-plane watchdog: the persistent `vpn_dataplane_stale` record —
// the reason token and how many SECONDS the stale run had lasted.
function dataPlaneStaleRecorded(reason: string, minAgeSeconds: number): boolean {
  return diagEvents().some((e: Record<string, unknown>): boolean => {
    const fields: Record<string, string> = (e['fields'] as Record<string, string>) ?? {};
    return e['name'] === 'vpn_dataplane_stale' && fields['reason'] === reason &&
      Number(fields['age']) >= minAgeSeconds;
  });
}
function dataPlaneStaleEvents(): number {
  return diagEvents().filter((e: Record<string, unknown>): boolean =>
    e['name'] === 'vpn_dataplane_stale').length;
}
// The level the recording hilog stub prefixes each line with ('[W] ' etc.).
function levelLoggedWarn(prefix: string): boolean {
  return logs().some((l: string): boolean => l.indexOf('[W] ' + prefix) === 0);
}

function supplyOf(key: string): number {
  return Number(G['__NB_SUPPLY_' + key] ?? 0);
}
function resetSupply(): void {
  for (const key of ['WG_OPEN', 'WG_FEED', 'MGMT_OPEN', 'MGMT_FEED', 'ICE_OPEN', 'ICE_MUX_ARM',
    'DNS', 'DNS_RESOLVE', 'MGMT_ADDR']) {
    G['__NB_SUPPLY_' + key] = 0;
  }
}

function sleepMs(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void): void => { setTimeout(resolve, ms); });
}
// One macrotask boundary drains the shell's own promise chain deterministically.
async function drainProbe(): Promise<void> {
  await new Promise<void>((resolve: () => void): void => { setTimeout(resolve, 0); });
}

// The network-context probe's connection tables (exclusion-generation-hooks.mjs).
function seedNetCtx(tables: Record<string, unknown>): void {
  for (const key of ['__NB_NET_DEFAULT_ID', '__NB_NET_APP_ID', '__NB_NET_ALL_IDS',
    '__NB_NET_CAPS_BY_ID', '__NB_NET_PROPS_BY_ID', '__NB_NET_THROW_CODES']) {
    G[key] = undefined;
  }
  for (const key of Object.keys(tables)) {
    G[key] = tables[key];
  }
}
function WiFiLink(address: string): Record<string, unknown> {
  return {
    dnses: [{ address: '119.29.29.29', family: 1 }],
    linkAddresses: [{ address: { address: address, family: 1 } }]
  };
}
function seedWifi(netId: number, address: string): void {
  seedNetCtx({ __NB_NET_DEFAULT_ID: netId, __NB_NET_ALL_IDS: [netId],
    __NB_NET_CAPS_BY_ID: { [netId]: { networkCap: [15], bearerTypes: [1] } },
    __NB_NET_PROPS_BY_ID: { [netId]: WiFiLink(address) } });
}
function seedCellular(netId: number, address: string): void {
  // bearerTypes [0] = cellular, networkCap [15] = the NOT_VPN bit the physical
  // evidence probe requires (the same caps run-exclusion-generation.mts seeds
  // for its cellular link).
  seedNetCtx({ __NB_NET_DEFAULT_ID: netId, __NB_NET_ALL_IDS: [netId],
    __NB_NET_CAPS_BY_ID: { [netId]: { networkCap: [15], bearerTypes: [0] } },
    __NB_NET_PROPS_BY_ID: { [netId]: WiFiLink(address) } });
}

function freshAbility(mod: Record<string, unknown>): Record<string, unknown> {
  const ability = new (mod['default'] as new () => Record<string, unknown>)();
  ability['requestId'] = REQUEST_ID;
  ability['context'] = { filesDir: FIXTURE_FILESDIR };
  return ability;
}

// The ability wired the way the create() flow leaves it: an accepted generation
// with a live connection, the frozen management endpoint, and the address the
// start leg resolved (F3's `managementDialAddr`).
function recoveryAbility(mod: Record<string, unknown>, netId: number,
  FakeConnection: new () => Record<string, unknown>,
  dialAddr: string = '203.0.113.9:33073'): Record<string, unknown> {
  const ability = freshAbility(mod);
  ability['networkRecoveryReady'] = true;
  ability['networkNetId'] = netId;
  ability['connection'] = new FakeConnection();
  ability['managementEndpoint'] = { host: 'mgmt.test', port: 33073, ip: '' };
  ability['managementDialAddr'] = dialAddr;
  ability['signalUri'] = '';
  ability['createSettled'] = true;
  ability['tunFd'] = 42;
  return ability;
}

// The REAL watcher tick body, replayed by hand: starts the REAL watcher with the
// interval CAPTURED (no real timer is left pending) and returns the tick closure.
function watcherTick(ability: Record<string, unknown>): () => void {
  const captured: Array<() => void> = [];
  const previous = G['setInterval'];
  G['setInterval'] = (handler: () => void): number => {
    captured.push(handler);
    return 7300 + captured.length;
  };
  (ability['startStatusAndNetcfgWatcher'] as () => void)();
  G['setInterval'] = previous;
  return captured[captured.length - 1];
}

const WATCHER_STATUS: Record<string, unknown> = {
  running: true, state: 'connected', peer_count: 1, route_count: 2,
  reconnects: 0, terminal: false, wg: { device_up: true, ready: true }
};

// N5 (0.0.34): park the n-th protect() of the fixture's FakeConnection (the
// helper run-route-apply-vpe.mts uses) so the window between "protect issued"
// and "protect settled" is steerable — the ONLY window in which the protected
// socket's generation can move under the await.
function parkProtectAt(n: number): void {
  G['__NB_PROTECT_PARK_AT'] = n;
  G['__NB_PROTECT_PARKED'] = undefined;
}
function parkedProtect(): Record<string, unknown> | null {
  const parked: unknown = G['__NB_PROTECT_PARKED'];
  return parked === undefined || parked === null ? null : parked as Record<string, unknown>;
}
async function waitProtectParked(): Promise<void> {
  for (let i = 0; i < 400; i++) {
    await sleepMs(10);
    if (parkedProtect() !== null) { return; }
  }
}
function releaseParkedProtect(): void {
  const parked: Record<string, unknown> | null = parkedProtect();
  G['__NB_PROTECT_PARK_AT'] = undefined; // every later protect resolves as always
  G['__NB_PROTECT_PARKED'] = undefined;
  if (parked !== null) { (parked['resolve'] as () => void)(); }
}

try {
  const dir = mkdtempSync(join(tmpdir(), 'nb-net-recovery-'));
  for (const name of STAGED) {
    writeFileSync(join(dir, name + '.ts'), readFileSync(join(REAL_DIR, name + '.ets')));
  }
  for (const name of STAGED_ROUTES) {
    writeFileSync(join(dir, name + '.ts'), readFileSync(join(REAL_ROUTES_DIR, name + '.ets')));
  }
  writeFileSync(join(dir, 'EntryAbility.ts'),
    readFileSync(join(REAL_ENTRY_DIR, 'EntryAbility.ets')));
  for (const name of Object.keys(SHIM_TYPES)) {
    writeFileSync(join(dir, name + '.shim.ts'),
      'export * from \'./' + name + '.ts\';\n' +
      SHIM_TYPES[name].map((t: string): string => 'export const ' + t + ' = undefined;')
        .join('\n') + '\n');
  }
  // The two platform-IO siblings the REAL extension imports by value are bridged
  // with no-op modules (host-checked by their own suites, never here). The
  // diagnostics `event` is NOT dropped: 0.0.50 C's persistent last-known-good
  // evidence is a `vpn_recovery_stage` event, so every call is recorded in
  // globalThis.__NB_DIAG_EVENTS for the assertions below (production code and
  // its real writer are untouched).
  writeFileSync(join(dir, 'NetBirdDiagnostics.shim.ts'),
    'export const start = () => undefined;\n' +
    'export const event = (name, fields) => {\n' +
    '  const g = globalThis;\n' +
    '  g.__NB_DIAG_EVENTS = g.__NB_DIAG_EVENTS || [];\n' +
    '  g.__NB_DIAG_EVENTS.push({ name: name, fields: fields });\n' +
    '  return false;\n' +
    '};\n' +
    'export const appendSystemEvent = () => false;\n' +
    'export const stop = () => undefined;\n');
  writeFileSync(join(dir, 'NetBirdSystemEvents.shim.ts'),
    'export const start = () => false;\n' +
    'export const stop = () => undefined;\n' +
    'export const isRunning = () => false;\n');

  const mod = await import(pathToFileURL(join(dir, 'NetBirdVpnExtensionAbility.ts')).href) as
    Record<string, unknown>;
  const policy = await import(pathToFileURL(join(dir, 'NetBirdPhysicalNetworkPolicy.ts')).href) as
    Record<string, unknown>;
  const fakeVpnNs = (await import('@ohos.net.vpnExtension') as Record<string, unknown>)['default'] as
    Record<string, unknown>;
  const FakeConnection = fakeVpnNs['VpnConnection'] as new () => Record<string, unknown>;

  const extText = readFileSync(join(REAL_DIR, 'NetBirdVpnExtensionAbility.ets'), 'utf8');
  const policyText = readFileSync(join(REAL_DIR, 'NetBirdPhysicalNetworkPolicy.ets'), 'utf8');
  // 0.0.54 data-plane watchdog: the pure policy module the extension imports
  // by value (group L drives it through the real watcher tick).
  const dataPlanePolicyText = readFileSync(
    join(REAL_DIR, 'NetBirdDataPlanePolicy.ets'), 'utf8');
  const coreText = readFileSync(join(HERE, '..', '..', 'core', 'src', 'connector.rs'), 'utf8');
  const uiText = readFileSync(join(ETS, 'pages', 'Index.ets'), 'utf8');

  // -------------------------------------------------------------------------
  // A. F1 pure policy: the gate has no memory (byte-identical shipped module).
  // -------------------------------------------------------------------------
  const gate = {
    networkUnusableNow: false, networkRecoveryReady: true,
    destroyRequested: false, destroyInFlight: false, recreateInFlight: false,
    hasConnection: true, connectionUnchanged: true,
    protectDeviation: false, productionGateBlocked: false
  };
  const reasonOf = policy['socketSupplyRejectionReason'] as (g: unknown) => string;
  check('A1 the outage shape (usable network, settled create, a switch happened earlier) is SERVED',
    reasonOf(gate) === '', reasonOf(gate));
  check('A2 an unusable network at THIS request is refused with a stage token',
    reasonOf({ ...gate, networkUnusableNow: true }) === 'network-unusable');
  check('A3 before the first create the network rule does not bite',
    reasonOf({ ...gate, networkUnusableNow: true, networkRecoveryReady: false }) === '');
  // R2 (design `analysis-20261026-dns-structural` §4.2) added ONE
  // purpose-specific input (`protectedPathUnusable` / `isDnsRequest`, the
  // conservative DNS-only fast fail); the F1 verdict below is about the OLD
  // latch, which stays gone.
  check('A4 no policy input can express "a switch happened earlier"',
    !policyText.includes('networkDirty: boolean') &&
    policyText.indexOf('gate.networkDirty') < 0 &&
    policyText.indexOf('gate.networkRecoveryActive') < 0);
  const capSig = policy['capabilitySignature'] as (c: number[]) => string;
  check('A5 the capability signature is order-insensitive and dedupes the empty set',
    capSig([15, 1]) === capSig([1, 15]) && capSig([15, 1]) === '1,15' &&
    capSig([]) === '');

  // -------------------------------------------------------------------------
  // B. F1/F3: the latch is gone end to end, through the REAL extension.
  // The device shape: Wi-Fi 101 -> cellular 314, and the recovery's first step
  // (the protected resolution of the management host) fails with the EPERM the
  // capture holds at 01:14:35.833/.848 -> an EMPTY ip.
  // -------------------------------------------------------------------------
  seedCellular(314, '10.41.63.59');
  G['__NB_STATUS'] = WATCHER_STATUS;
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '' };
  resetSupply();
  resetLog();
  // 0.0.50 C: NO last-known-good address for this group — it measures the
  // protected-DNS abort path itself (the fallback is group K's subject).
  const live = recoveryAbility(mod, 101, FakeConnection, '');
  (live['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 314, 314);
  await sleepMs(300);
  const abortLines = linesWith('VPN_NETWORK_RECOVERY_ABORT|');
  check('B1 the switch is measured and the recovery aborts on the protected-DNS resolve',
    live['networkDirty'] === true && live['networkNetId'] === 314 && abortLines.length === 1 &&
    abortLines[0].indexOf('|stage=protected-dns|') > 0 &&
    fieldOf(abortLines[0], 'netId') === '314',
    JSON.stringify({ dirty: live['networkDirty'], lines: abortLines }));
  check('B2 the abort is a hilog WARN line (this ROM keeps no I-level domain line)',
    levelLoggedWarn('VPN_NETWORK_RECOVERY_ABORT|'),
    JSON.stringify(logs().filter((l: string): boolean =>
      l.indexOf('VPN_NETWORK_RECOVERY_ABORT') >= 0)));
  // Pre-F1 this was `reason=network-dirty` for management AND dns — the exact
  // 5 h 29 m refusal. The network is usable NOW, so both must be SERVED.
  resetSupply();
  resetLog();
  await (live['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'outage-m', kind: 'tcp', purpose: 'management' });
  await (live['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'outage-d', kind: 'udp', purpose: 'dns' });
  await (live['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'outage-dtcp', kind: 'tcp', purpose: 'dns' });
  const outageSupply = linesWith('VPN_SOCKET_SUPPLY|');
  check('B3 with the latch still SET, a usable network serves management and DNS UDP/TCP',
    outageSupply.length === 3 &&
    outageSupply.every((l: string): boolean => fieldOf(l, 'protect') === 'protected') &&
    outageSupply.every((l: string): boolean => fieldOf(l, 'reason') === '') &&
    supplyOf('MGMT_OPEN') === 2 && supplyOf('ICE_OPEN') === 1,
    JSON.stringify({ lines: outageSupply, mgmt: supplyOf('MGMT_OPEN'), dns: supplyOf('ICE_OPEN') }));
  const protectedAtInfo = outageSupply.length === 3 && outageSupply.every((l: string): boolean =>
    logs().some((raw: string): boolean => raw.indexOf('[I] VPN_SOCKET_SUPPLY|') === 0));
  // A REFUSAL, on the other hand, must survive a W-level capture — on this ROM
  // the I-level A02900 lines never reach the buffer, which is exactly why
  // REPORT.md §2.4 had to DERIVE the reason instead of reading it.
  const refused = recoveryAbility(mod, 314, FakeConnection);
  refused['destroyRequested'] = true;
  resetLog();
  await (refused['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'refused-m', kind: 'tcp', purpose: 'management' });
  check('B4 a refusal is logged at WARN level; a protected supply stays at INFO',
    logs().some((raw: string): boolean => raw.indexOf('[W] VPN_SOCKET_SUPPLY|') === 0 &&
      raw.indexOf('|reason=destroy|') > 0) && protectedAtInfo,
    JSON.stringify(logs().filter((l: string): boolean => l.indexOf('VPN_SOCKET_SUPPLY') >= 0)));

  // -------------------------------------------------------------------------
  // C. F2: the recovery gets an owner — the EXISTING 5 s watcher tick retries it
  // with NO new network event, and stops once it succeeded.
  // -------------------------------------------------------------------------
  live['lanRoamArmed'] = false; // this group measures the recovery, not the roam leg
  const tick = watcherTick(live);
  resetSupply();
  resetLog();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  tick();
  await sleepMs(400);
  const recoveredC1 = lastLine('VPN_NETWORK_RECOVERED|');
  check('C1 one watcher tick re-invokes the aborted recovery and it SUCCEEDS (no new netId edge)',
    recoveredC1.indexOf('netId=314') > 0 &&
    live['networkDirty'] === false && supplyOf('WG_FEED') === 1 &&
    supplyOf('MGMT_ADDR') === 1,
    JSON.stringify({ recovered: recoveredC1,
      dirty: live['networkDirty'], wg: supplyOf('WG_FEED') }));
  resetSupply();
  resetLog();
  tick();
  await sleepMs(200);
  check('C2 the retry stops once the recovery completed (no work in the next tick)',
    supplyOf('WG_OPEN') === 0 && linesWith('VPN_NETWORK_RECOVERED|').length === 0);

  // C3: a PERSISTENTLY failing recovery is retried, but not once per 5 s tick —
  // the shipped window bounds it (and so bounds the abort log).
  seedCellular(314, '10.41.63.59');
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '' };
  resetSupply();
  resetLog();
  // 0.0.50 C: NO last-known-good — the recovery must keep failing so the
  // retry window stays measurable.
  const stuck = recoveryAbility(mod, 101, FakeConnection, '');
  stuck['lanRoamArmed'] = false;
  (stuck['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 314, 314);
  await sleepMs(300);
  const afterSwitch = linesWith('VPN_NETWORK_RECOVERY_ABORT|').length;
  const stuckTick = watcherTick(stuck);
  resetLog();
  stuckTick();
  await sleepMs(300);
  const firstRetry = linesWith('VPN_NETWORK_RECOVERY_ABORT|').length;
  stuckTick();
  await sleepMs(300);
  const immediateSecond = linesWith('VPN_NETWORK_RECOVERY_ABORT|').length;
  stuck['recoveryRetryAtMs'] = Date.now() - (RETRY_MIN_MS + 5000); // the window slid
  stuckTick();
  await sleepMs(300);
  const afterWindow = linesWith('VPN_NETWORK_RECOVERY_ABORT|').length;
  check('C3 the retry is bounded: attempted, then refused inside the window, then attempted again',
    afterSwitch === 1 && firstRetry === 1 && immediateSecond === 1 && afterWindow === 2,
    JSON.stringify({ afterSwitch, firstRetry, immediateSecond, afterWindow }));
  check('C4 the bounding window is the shipped constant and it is a timestamp, not a count',
    extText.includes('const PHYSICAL_RECOVERY_RETRY_MIN_MS: number = 15000;') &&
    extText.includes('now - this.recoveryRetryAtMs < PHYSICAL_RECOVERY_RETRY_MIN_MS'));

  // -------------------------------------------------------------------------
  // D. F2 visibility: every abort of the chase names its stage, and none of the
  // 13 silent `break`s can come back. The stage vocabulary is closed.
  // -------------------------------------------------------------------------
  const recoveryBody = extText.slice(
    extText.indexOf('private async recoverPhysicalNetwork(): Promise<void> {'),
    // 0.0.59: the in-process connector restart is its OWN method (with its own
    // connector-stop/connector-restart stages), so the 13-abort chase ends
    // where that method begins rather than at the create leg.
    extText.indexOf('private async restartConnectorForDataPlane('));
  const STAGES = ['no-connection', 'recreate-in-flight', 'network-lost', 'no-management-endpoint',
    'physical-dns', 'protected-dns', 'wg-socket-open', 'wg-protect', 'wg-feed',
    'management-address', 'dns-feed', 'ice-mux', 'signal-resolve', 'signal-socket-open',
    'signal-feed', 'spare-socket'];
  const missingStages = STAGES.filter((s: string): boolean =>
    !recoveryBody.includes("'" + s + "'"));
  check('D1 every recovery abort stage token is named in the chase (the closed vocabulary)',
    missingStages.length === 0, missingStages.join(','));
  // No `break` may leave the chase without naming its stage: the ONLY one that
  // may is the N2 production gate's own (deliberate) break.
  const bodyLines = recoveryBody.split('\n');
  const silent: string[] = [];
  let breakCount = 0;
  for (let i = 0; i < bodyLines.length; i++) {
    if (!/\bbreak;/.test(bodyLines[i])) { continue; }
    breakCount++;
    const gatedBreak = bodyLines[i].includes('if (this.n2CdProductionBlocked(attemptEpoch)) { break; }');
    const reported = (bodyLines[i - 1] ?? '').indexOf('this.recoveryAbort(') > 0 ||
      (bodyLines[i - 2] ?? '').indexOf('this.recoveryAbort(') > 0 ||
      (bodyLines[i - 3] ?? '').indexOf('this.recoveryAbort(') > 0;
    if (!gatedBreak && !reported) { silent.push(bodyLines[i].trim()); }
  }
  check('D2 no silent `break` survives: 13 instrumented aborts + the N2 gate break',
    breakCount === 14 && silent.length === 0 &&
    recoveryBody.includes('if (this.n2CdProductionBlocked(attemptEpoch)) { break; }') &&
    (recoveryBody.match(/this\.recoveryAbort\(/g) ?? []).length === 13,
    JSON.stringify({ breakCount, silent }));
  check('D3 the abort is persisted through the diagnostics/tee path, not only printed',
    extText.includes('private recoveryAbort(stage: string, netId: number, epoch: number): void {') &&
    extText.includes("this.diagLifecycleMarker('VPN_NETWORK_RECOVERY_ABORT', `stage=${stage}`)") &&
    extText.includes("`VPN_NETWORK_RECOVERY_ABORT|stage=${stage}|netId=${String(netId)}|`"));
  check('D4 `networkDirty` is still the recovery bookkeeping: released by a COMPLETE leg, or by the ' +
    '0.0.60 V5 de-dupe check that VERIFIES this generation was already rebuilt',
    (recoveryBody.match(/this\.networkDirty = false;/g) ?? []).length === 2 &&
    recoveryBody.indexOf('this.networkDirty = false;') >
      recoveryBody.indexOf('if (this.recoveryDedupeApplies(nowMs) && !flowingNow) {') &&
    recoveryBody.indexOf('this.networkDirty = false;') <
      recoveryBody.indexOf('this.networkRecoveryActive = true;') &&
    recoveryBody.lastIndexOf('this.networkDirty = false;') >
      recoveryBody.indexOf("this.recoveryAbort('spare-socket'"));
  check('D5 the watcher tick owns the retry, before the status read and every early return',
    extText.indexOf('this.retryPhysicalNetworkRecovery();') >
    extText.indexOf('this.maybeCloseInterfaceStatsWindow();') &&
    extText.indexOf('this.retryPhysicalNetworkRecovery();') <
    extText.indexOf('const status: ConnectorStatusResult | null = pollStatusOrNull();'));
  check('D6 the retry can never overlap, gate, or fire onto a gone network',
    extText.includes('this.recreateInFlight || !this.networkRecoveryReady) {') &&
    extText.includes('this.n2CdProductionBlocked() || physicalDefaultNetId() === 0') &&
    extText.includes('if (!this.recoveryRetryArmed && !unhealthy) {'));
  // 0.0.34 N1 (protected-DNS outage REPORT.md §5): the retry is HEALTH-gated —
  // the edge latch is a reason to try, never the only one — and the socket gate
  // stays the instantaneous platform probe (0.0.28 F1 is NOT regressed).
  check('D7 the retry gate is health-gated (N1) and the supply gate stays instantaneous',
    extText.includes('private connectorNeedsRecovery(): boolean {') &&
    extText.includes("return this.connectorStateNow === 'reconnecting' || this.connectorStateNow === 'failed';") &&
    extText.includes('this.noteConnectorHealth(status);') &&
    extText.includes('const unhealthy: boolean = this.connectorNeedsRecovery() && this.connectorDownSinceMs > 0 &&') &&
    extText.includes('networkUnusableNow: physicalDefaultNetId() === 0') &&
    !policyText.includes('recoveryRetryArmed') && !policyText.includes('gate.recoveryRetryArmed'));

  // -------------------------------------------------------------------------
  // E. F4: upstream's callback semantics, as far as the HarmonyOS API allows.
  // -------------------------------------------------------------------------
  // (i) the first observation after subscribe is not a real transition.
  seedCellular(314, '10.41.63.59');
  resetSupply();
  resetLog();
  const firstSeen = recoveryAbility(mod, 101, FakeConnection);
  firstSeen['networkFirstObservation'] = true;
  (firstSeen['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 314, 314);
  check('E1 the first observation after subscribe is not a switch and logs no unchanged heartbeat',
    firstSeen['networkDirty'] === false && firstSeen['networkEpoch'] === 1 &&
    lastLine('VPN_NETWORK_EVENT|') === '',
    lastLine('VPN_NETWORK_EVENT|'));
  check('E2 it consumed the latch: the NEXT observation is a switch',
    (() => {
      (firstSeen['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
        'netAvailable', 314, 314);
      return firstSeen['networkFirstObservation'] === false &&
        lastLine('VPN_NETWORK_EVENT|').indexOf('|switched=true|action=redial') > 0;
    })(), lastLine('VPN_NETWORK_EVENT|'));

  // (ii) a capability change on the DEFAULT handle is a trigger even when the
  // netId did not move, deduped on the capability set; it reports the change to
  // the core and touches NO epoch / latch / recovery.
  seedCellular(314, '10.41.63.59');
  const capAbility = recoveryAbility(mod, 314, FakeConnection);
  capAbility['networkCapSignature'] = '12';
  capAbility['pendingCapSignature'] = '12,15';
  G['__NB_PHYSICAL_CHANGED'] = 0;
  G['__NB_PHYSICAL_CHANGED_ARG'] = undefined;
  resetSupply();
  resetLog();
  (capAbility['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netCapabilitiesChange', 314, 314);
  const capLine = lastLine('VPN_NETWORK_EVENT|');
  check('E3 a capability change on the default handle IS a trigger (same netId, new capability set)',
    Number(G['__NB_PHYSICAL_CHANGED'] ?? 0) === 1 &&
    capLine.indexOf('|switched=false|action=capability') > 0 &&
    capAbility['networkDirty'] === false && capAbility['networkEpoch'] === 1,
    JSON.stringify({ changed: G['__NB_PHYSICAL_CHANGED'], line: capLine }));
  check('E4 the same capability set again is deduped (no repeat notification)',
    (() => {
      const before = linesWith('VPN_NETWORK_EVENT|').length;
      (capAbility['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
        'netCapabilitiesChange', 314, 314);
      return Number(G['__NB_PHYSICAL_CHANGED'] ?? 0) === 1 &&
        linesWith('VPN_NETWORK_EVENT|').length === before;
    })(), JSON.stringify(linesWith('VPN_NETWORK_EVENT|')));
  check('E5 the subscription carries the capability set and arms the first-observation latch',
    extText.includes("this.schedulePhysicalNetworkCheck('netCapabilitiesChange', info.netHandle.netId,") &&
    extText.includes('capabilitySignature(capabilityNumbers(info.netCap.networkCap))') &&
    extText.includes('this.networkFirstObservation = true;') &&
    extText.includes('isPhysicalNetworkSwitch(this.networkNetId, netId)'));
  check('E6 the difference from upstream is documented (no handle id beyond netId)',
    extText.includes('HarmonyOS exposes no handle id beyond the') ||
    extText.includes('HarmonyOS exposes no handle id beyond'));

  // -------------------------------------------------------------------------
  // F. F3: the core's DNS list is never emptied by a network change.
  // -------------------------------------------------------------------------
  const argRaw = String(G['__NB_PHYSICAL_CHANGED_ARG'] ?? '');
  check('F1 the core network-change seam carries a RESOLVED address (recorded from E3)',
    argRaw.indexOf('203.0.113.9:33073') > 0 && argRaw !== '""' &&
    argRaw !== 'undefined', argRaw);
  check('F2 the empty-address call is gone from the shell (one seam, always addressed)',
    !extText.includes("connectorPhysicalNetworkChanged('')") &&
    extText.includes('connectorPhysicalNetworkChanged(this.managementDialAddr, dnsServers)') &&
    (extText.match(/connectorPhysicalNetworkChanged\(/g) ?? []).length === 1);
  check('F3 the address is remembered at the start leg and refreshed by the recovery',
    extText.includes('this.managementDialAddr = connectAddr;') &&
    extText.includes('this.managementDialAddr = addr;'));
  check('F4 the core no longer wipes the resolver lists inside physical_network_changed',
    !coreText.includes('if management_addr.is_none() { supply.set_dns_servers(Vec::new()); }') &&
    !coreText.includes('} else { Vec::new() };'));

  // -------------------------------------------------------------------------
  // G. F5: the extension owns network handling; the UI is not required.
  // -------------------------------------------------------------------------
  check('G1 the observer, the decision and the recovery all live in the extension',
    extText.includes('private watchPhysicalNetwork(): void {') &&
    extText.includes('private physicalNetworkAvailable(event: string, eventNetId: number, netId: number): void {') &&
    extText.includes('private async recoverPhysicalNetwork(): Promise<void> {'));
  check('G2 the UI page owns NO part of the network path (no watch, no gate, no recovery)',
    !uiText.includes('createNetConnection') && !uiText.includes('physicalNetworkAvailable') &&
    !uiText.includes('recoverPhysicalNetwork') &&
    !uiText.includes('connectorPhysicalNetworkChanged') &&
    !uiText.includes('connectorWgSocketFeed'));
  check('G3 the switch/recovery milestones above were produced by the EXTENSION instance, with the ' +
    'UI page module never imported by this harness',
    recoveredC1.indexOf('netId=314') > 0 && !uiText.includes('recoverPhysicalNetwork') &&
    !uiText.includes('watchPhysicalNetwork'));

  // -------------------------------------------------------------------------
  // H. N1 (0.0.34, protected-DNS outage REPORT.md §5): ONE empty resolution
  // must not end the recovery. Window 1's 79 aborts each re-armed and retried;
  // window 3 (18 m 13 s) never even tried because the edge latch was clear.
  // -------------------------------------------------------------------------
  seedCellular(514, '10.41.63.59');
  resetSupply();
  // A recovery started by an earlier group can still be in flight (its
  // resolver await is a 100 ms poll), so let it land before the log is read.
  await sleepMs(300);
  resetLog();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '' };
  // 0.0.50 C: NO last-known-good — this group measures the empty-resolution
  // abort and the retry that follows it.
  const n1 = recoveryAbility(mod, 101, FakeConnection, '');
  n1['lanRoamArmed'] = false;
  (n1['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 514, 514);
  await sleepMs(300);
  const h1Aborts = linesWith('VPN_NETWORK_RECOVERY_ABORT|')
    .filter((l: string): boolean => fieldOf(l, 'netId') === '514');
  check('H1 an empty resolution aborts ONE attempt and names it (attempt=1, elapsedMs present)',
    h1Aborts.length === 1 && h1Aborts[0].indexOf('|stage=protected-dns|') > 0 &&
    fieldOf(h1Aborts[0], 'attempt') === '1' && Number(fieldOf(h1Aborts[0], 'elapsedMs')) >= 0,
    JSON.stringify(h1Aborts));
  check('H2 the failure RE-ARMS the retry: a failed recovery is not the last one',
    n1['recoveryRetryArmed'] === true && n1['networkDirty'] === true,
    JSON.stringify({ armed: n1['recoveryRetryArmed'], dirty: n1['networkDirty'] }));
  const hTick = watcherTick(n1);
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  resetSupply();
  resetLog();
  hTick();
  await sleepMs(400);
  const hRecovered = lastLine('VPN_NETWORK_RECOVERED|');
  check('H3 the NEXT tick retries and recovers: the empty resolution did not end the outage',
    hRecovered.indexOf('netId=514') > 0 && fieldOf(hRecovered, 'attempt') === '2' &&
    Number(fieldOf(hRecovered, 'elapsedMs')) >= 0 && n1['recoveryRetryArmed'] === false &&
    supplyOf('WG_FEED') === 1,
    JSON.stringify({ recovered: hRecovered, armed: n1['recoveryRetryArmed'],
      wg: supplyOf('WG_FEED') }));

  // The window-3 shape: the previous recovery COMPLETED (so the edge latch is
  // clear) and the connector sits in `reconnecting`. The health gate alone must
  // still retry — this is the 18 m 13 s that had ZERO attempts.
  seedCellular(514, '10.41.63.59');
  resetSupply();
  resetLog();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  const health = recoveryAbility(mod, 514, FakeConnection);
  health['lanRoamArmed'] = false;
  const healthTick = watcherTick(health);
  health['networkDirty'] = false;
  health['recoveryRetryArmed'] = false;
  health['connectorStateNow'] = 'reconnecting';
  health['connectorDownSinceMs'] = Date.now() - (RETRY_MIN_MS + 5000);
  healthTick();
  await sleepMs(400);
  check('H4 the health gate retries with NO edge latch (window 3: zero attempts -> one recovery)',
    lastLine('VPN_NETWORK_RECOVERED|').indexOf('netId=514') > 0 && supplyOf('WG_FEED') === 1,
    JSON.stringify({ recovered: lastLine('VPN_NETWORK_RECOVERED|'), wg: supplyOf('WG_FEED') }));

  // N1(ii): "connected and traffic flows" resolves the retry CHEAPLY — the
  // attempt opens no socket, resolves nothing and re-arms nothing.
  resetSupply();
  resetLog();
  health['networkDirty'] = false;
  health['recoveryRetryArmed'] = true;
  health['connectorStateNow'] = 'connected';
  health['connectorFlowingNow'] = true;
  health['connectorDownSinceMs'] = -1;
  health['recoveryRetryAtMs'] = 0;
  healthTick();
  await sleepMs(200);
  const flowingLine = lastLine('VPN_NETWORK_RECOVERY_ATTEMPT|');
  check('H5 a connected, flowing tunnel resolves the retry cheaply (no socket, no resolve, no rebuild)',
    flowingLine.indexOf('|result=already-flowing') > 0 && supplyOf('WG_OPEN') === 0 &&
    supplyOf('DNS_RESOLVE') === 0 && health['recoveryRetryArmed'] === false,
    JSON.stringify({ flowing: flowingLine, wg: supplyOf('WG_OPEN'), dns: supplyOf('DNS_RESOLVE') }));

  // -------------------------------------------------------------------------
  // I. N5 (0.0.34): the protect mark is OBSERVED at handoff. The SDK has no
  // read-back API (only protect()/protectProcessNet()/bindSocket() — all
  // write-side), so the observable half is: the generation the protect was
  // issued at, read back against the live one, and a re-protect when it moved.
  // -------------------------------------------------------------------------
  seedCellular(514, '10.41.63.59');
  resetSupply();
  resetLog();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  G['__NB_PROTECTED'] = 0;
  const marked = recoveryAbility(mod, 514, FakeConnection);
  marked['networkEpoch'] = 7;
  parkProtectAt(1);
  const markRequest = (marked['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'mark-d', kind: 'udp', purpose: 'dns' });
  await waitProtectParked();
  marked['networkEpoch'] = 8; // the platform moved the generation under the await
  releaseParkedProtect();
  await markRequest;
  const markLine = lastLine('VPN_PROTECT_MARK|');
  const replyLast = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('I1 a generation that moved under the await is RE-PROTECTED before handoff',
    markLine.indexOf('|mark=reprotect-ok') > 0 && markLine.indexOf('|protectGeneration=7') > 0 &&
    markLine.indexOf('|liveGeneration=8') > 0 && markLine.indexOf('|readback=none') > 0 &&
    Number(G['__NB_PROTECTED'] ?? 0) === 2 && replyLast['result'] === 'protected',
    JSON.stringify({ mark: markLine, protects: G['__NB_PROTECTED'], reply: replyLast }));

  seedCellular(514, '10.41.63.59');
  resetSupply();
  resetLog();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  G['__NB_PROTECTED'] = 0;
  const steady = recoveryAbility(mod, 514, FakeConnection);
  steady['networkEpoch'] = 5;
  await (steady['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'mark-e', kind: 'udp', purpose: 'dns' });
  const steadyLine = lastLine('VPN_PROTECT_MARK|');
  check('I2 an unmoved generation is handed over as-is: one protect, mark=generation-match',
    steadyLine.indexOf('|mark=generation-match') > 0 && Number(G['__NB_PROTECTED'] ?? 0) === 1,
    JSON.stringify({ mark: steadyLine, protects: G['__NB_PROTECTED'] }));
  check('I3 the write-only SDK surface is cited where the observable half lives',
    extText.includes('@ohos.net.vpnExtension.d.ts:244') &&
    extText.includes('@ohos.net.connection.d.ts:1710') && extText.includes('readback=none'));
  // I4–I6 (R0 ets half, design `analysis-20261026-dns-structural` AC-R0-1/2):
  // the shell must hand the CORE the protect-time platform identity and the
  // measured protect duration on the supply reply (the core joins that group to
  // the same request id's EPERM evidence), and VPN_PROTECT_MARK must reach the
  // PERSISTED diagnostics tee instead of dying in the HiLog ring.
  check('I4 the supply reply carries netId + protectGeneration + protectMs',
    replyLast['id'] === 'mark-d' && replyLast['netId'] === 514 &&
    replyLast['protectGeneration'] === 8 &&
    typeof replyLast['protectMs'] === 'number' && (replyLast['protectMs'] as number) >= 0,
    JSON.stringify(replyLast));
  const steadyReply = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('I5 a steady generation is reported as-is (netId 514 / generation 5 / measured ms)',
    steadyReply['netId'] === 514 && steadyReply['protectGeneration'] === 5 &&
    typeof steadyReply['protectMs'] === 'number' && (steadyReply['protectMs'] as number) >= 0,
    JSON.stringify(steadyReply));
  const persistedMarks = diagEvents().filter((e: Record<string, unknown>): boolean =>
    e['name'] === 'protect_mark');
  const lastMarkFields = ((persistedMarks.length === 0 ? {} : persistedMarks[persistedMarks.length - 1])
    ['fields'] ?? {}) as Record<string, unknown>;
  check('I6 VPN_PROTECT_MARK is PERSISTED through diagMilestone (event=protect_mark)',
    persistedMarks.length >= 2 && lastMarkFields['detail'] === 'VPN_PROTECT_MARK' &&
    lastMarkFields['net_id'] === 514 && lastMarkFields['protect_generation'] === 5 &&
    Number(lastMarkFields['protect_ms']) >= 0 &&
    lastMarkFields['result'] === 'generation-match',
    JSON.stringify({ count: persistedMarks.length, fields: lastMarkFields }));

  // -------------------------------------------------------------------------
  // I7–I11. R1 (design `analysis-20261026-dns-structural` §4.2): the shell's
  // half of reprotect-once. On the first EPERM of one resolution chain the core
  // hands back the VERY descriptor it will re-send on; the shell re-issues the
  // ONE write-side SDK call on that SAME fd and answers ok/fail + the platform
  // error code. The same core wake drains this queue exactly like the supply
  // queue, and the shell never closes a descriptor it does not own.
  // -------------------------------------------------------------------------
  seedCellular(514, '10.41.63.59');
  resetSupply();
  resetLog();
  G['__NB_PROTECTED'] = 0;
  G['__NB_PROBE_TRACE'] = [];
  G['__NB_REPROTECT_REPLY'] = 0;
  G['__NB_REPROTECT_REPLY_LAST'] = undefined;
  G['__NB_SUPPLY_CLOSE_FD_LAST'] = undefined;
  const reprotectAbility = recoveryAbility(mod, 514, FakeConnection);
  (reprotectAbility['startSocketSupply'] as () => void)();
  G['__NB_REPROTECT_QUEUE'] = [{ id: '77', fd: '88' }];
  (G['__NB_SUPPLY_WAKE'] as () => void)();
  {
    const deadline: number = Date.now() + 2000;
    while (Date.now() < deadline && Number(G['__NB_REPROTECT_REPLY'] ?? 0) < 1) {
      await sleepMs(5);
    }
  }
  const r1Reply = (G['__NB_REPROTECT_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('I7 ONE core wake protects the handed descriptor exactly once and answers ok + the measured ms',
    Number(G['__NB_PROTECTED'] ?? 0) === 1 &&
    (G['__NB_PROBE_TRACE'] as unknown[]).indexOf('protect:88') >= 0 &&
    r1Reply['id'] === '77' && r1Reply['result'] === 'ok' &&
    typeof r1Reply['protectMs'] === 'number' && (r1Reply['protectMs'] as number) >= 0,
    JSON.stringify({ protects: G['__NB_PROTECTED'], trace: G['__NB_PROBE_TRACE'], reply: r1Reply }));
  check('I8 the shell never closes the descriptor it does not own (the core keeps sending on it)',
    G['__NB_SUPPLY_CLOSE_FD_LAST'] === undefined,
    JSON.stringify({ close: G['__NB_SUPPLY_CLOSE_FD_LAST'] }));

  // The two non-ok shapes the core must be able to tell apart from "recoverable":
  // a platform refusal (with its code) and a protect that never settles (the
  // shell answers at ITS OWN bound, below the core's 250 ms wait).
  G['__NB_PROTECT_MODE'] = 'rejected';
  G['__NB_PROTECTED'] = 0;
  G['__NB_REPROTECT_REPLY'] = 0;
  G['__NB_REPROTECT_REPLY_LAST'] = undefined;
  G['__NB_REPROTECT_QUEUE'] = [{ id: '78', fd: '89' }];
  (G['__NB_SUPPLY_WAKE'] as () => void)();
  {
    const deadline: number = Date.now() + 2000;
    while (Date.now() < deadline && Number(G['__NB_REPROTECT_REPLY'] ?? 0) < 1) {
      await sleepMs(5);
    }
  }
  const r1Fail = (G['__NB_REPROTECT_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('I9 a rejected protect answers fail + errno (never a silent drop)',
    r1Fail['id'] === '78' && r1Fail['result'] === 'fail' &&
    typeof r1Fail['errno'] === 'number' && (r1Fail['errno'] as number) === -1,
    JSON.stringify(r1Fail));

  G['__NB_PROTECT_MODE'] = 'never';
  G['__NB_PROTECTED'] = 0;
  G['__NB_REPROTECT_REPLY'] = 0;
  G['__NB_REPROTECT_REPLY_LAST'] = undefined;
  G['__NB_REPROTECT_QUEUE'] = [{ id: '79', fd: '90' }];
  (G['__NB_SUPPLY_WAKE'] as () => void)();
  {
    const deadline: number = Date.now() + 2000;
    while (Date.now() < deadline && Number(G['__NB_REPROTECT_REPLY'] ?? 0) < 1) {
      await sleepMs(5);
    }
  }
  const r1Never = (G['__NB_REPROTECT_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('I10 a protect that never settles is bounded and answered as fail',
    r1Never['id'] === '79' && r1Never['result'] === 'fail' &&
    typeof r1Never['protectMs'] === 'number' && (r1Never['protectMs'] as number) >= 0 &&
    (r1Never['protectMs'] as number) < 1000,
    JSON.stringify(r1Never));
  G['__NB_PROTECT_MODE'] = undefined;
  (reprotectAbility['stopSocketSupply'] as () => void)();
  check('I11 the shipped extension wires the reprotect queue into the SAME wake/drain path',
    extText.includes('socketSupplyReprotectPoll') &&
    extText.includes('socketSupplyReprotectReply') &&
    extText.indexOf('this.drainReprotect();') >
      extText.indexOf('private drainSocketSupply(): void {'),
    JSON.stringify({ drainAt: extText.indexOf('this.drainReprotect();'),
      supplyAt: extText.indexOf('private drainSocketSupply(): void {') }));

  // -------------------------------------------------------------------------
  // J. N2/N3 (0.0.34): the core-side chain the shell now relies on. The
  // behavioural tests live in `client/core/src/protected_dns.rs`; here only the
  // invariants a shell fixture can read are pinned.
  // -------------------------------------------------------------------------
  const pdnsText = readFileSync(join(HERE, '..', '..', 'core', 'src', 'protected_dns.rs'), 'utf8');
  const iceText = readFileSync(join(HERE, '..', '..', 'core', 'src', 'ice.rs'), 'utf8');
  check('J1 the chain is ordered protected -> protected-retry -> os-resolver -> last-known-good',
    pdnsText.indexOf('source=protected-retry') > 0 && pdnsText.indexOf('source=os-resolver') > 0 &&
    pdnsText.indexOf('source=last-known-good') > 0 &&
    pdnsText.indexOf('source=protected-retry') < pdnsText.indexOf('source=os-resolver') &&
    pdnsText.indexOf('source=os-resolver') < pdnsText.indexOf('source=last-known-good') &&
    pdnsText.indexOf('source=none') > pdnsText.indexOf('source=last-known-good'));
  check('J2 a syscall-level failure names the call AND keeps the raw OS error (N3)',
    pdnsText.includes('fn syscall_error(call: &str, error: io::Error) -> io::Error {') &&
    pdnsText.includes('dns:{call}-failed errno={errno} ({error})'));
  check('J3 the OS resolver is no longer a hard OHOS error (N2b)',
    !iceText.includes('return Err(fail("stun:protected-dns-required".into()));'));

  // -------------------------------------------------------------------------
  // K. 0.0.50 C (10-19 02:52–03:13): the protected resolver can fail for a
  // whole window while this process already owns a dial address. A recovery
  // round must use that last-known-good address instead of aborting until the
  // system resolver returns.
  // -------------------------------------------------------------------------
  seedCellular(614, '10.41.63.59');
  await sleepMs(300); // let any earlier group's resolver await land
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '' };
  const lkg = recoveryAbility(mod, 101, FakeConnection); // 203.0.113.9:33073
  lkg['lanRoamArmed'] = false;
  (lkg['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 614, 614);
  await sleepMs(400);
  const k1Aborts = linesWith('VPN_NETWORK_RECOVERY_ABORT|')
    .filter((l: string): boolean => fieldOf(l, 'netId') === '614');
  const k1Recovered = lastLine('VPN_NETWORK_RECOVERED|');
  check('K1 an empty resolution falls back to the last-known-good address: NO protected-dns ' +
    'abort, the recovery COMPLETES',
    k1Aborts.length === 0 && k1Recovered.indexOf('netId=614') > 0 &&
    supplyOf('WG_FEED') === 1 && supplyOf('MGMT_ADDR') === 1,
    JSON.stringify({ aborts: k1Aborts, recovered: k1Recovered }));
  check('K2 the fallback is a PERSISTENT vpn_recovery_stage record ' +
    '(stage=mgmt-dns result=last-known-good)',
    stageRecorded('mgmt-dns', 'last-known-good') && !stageRecorded('mgmt-dns', 'ok'),
    JSON.stringify(diagEvents().filter((e: Record<string, unknown>): boolean =>
      e['name'] === 'vpn_recovery_stage')));
  check('K2b a completed recovery writes ONE per-recovery stage summary, not per-stage ok rows',
    stageRecorded('summary', 'ok') && !stageRecorded('wg-open', 'ok') &&
    !stageRecorded('ice-mux', 'ok') &&
    diagEvents().filter((e: Record<string, unknown>): boolean =>
      e['name'] === 'vpn_recovery_stage' &&
      ((e['fields'] as Record<string, string>) ?? {})['stage'] === 'summary').length === 1,
    JSON.stringify(diagEvents().filter((e: Record<string, unknown>): boolean =>
      e['name'] === 'vpn_recovery_stage')));
  check('K5b recovery-stage logging keeps non-ok stage records and folds ok stages',
    extText.includes('private recoveryStageRecord(stage: string, result: string): void {') &&
    extText.includes("if (result === 'ok') {") &&
    extText.includes('this.recoveryOkStageCount += 1;') &&
    extText.includes("'stage': 'summary'") &&
    extText.includes("this.flushRecoveryStageSummary('failed');") &&
    extText.includes("this.flushRecoveryStageSummary('ok');"));

  // A mismatched port is NOT the frozen management endpoint: still fail closed.
  seedCellular(714, '10.41.63.59');
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '' };
  const badPort = recoveryAbility(mod, 101, FakeConnection, '203.0.113.9:33074');
  badPort['lanRoamArmed'] = false;
  (badPort['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 714, 714);
  await sleepMs(300);
  const k3Aborts = linesWith('VPN_NETWORK_RECOVERY_ABORT|')
    .filter((l: string): boolean => fieldOf(l, 'netId') === '714');
  check('K3 a last-known-good address on ANOTHER port is refused: protected-dns still aborts',
    k3Aborts.length === 1 && k3Aborts[0].indexOf('|stage=protected-dns|') > 0 &&
    !stageRecorded('mgmt-dns', 'last-known-good'),
    JSON.stringify({ aborts: k3Aborts }));

  // No address at all (the very first session before any resolution) is the
  // same fail-closed path.
  seedCellular(814, '10.41.63.59');
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '' };
  const noAddr = recoveryAbility(mod, 101, FakeConnection, '');
  noAddr['lanRoamArmed'] = false;
  (noAddr['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 814, 814);
  await sleepMs(300);
  const k4Aborts = linesWith('VPN_NETWORK_RECOVERY_ABORT|')
    .filter((l: string): boolean => fieldOf(l, 'netId') === '814');
  check('K4 no last-known-good address at all still aborts protected-dns',
    k4Aborts.length === 1 && k4Aborts[0].indexOf('|stage=protected-dns|') > 0 &&
    !stageRecorded('mgmt-dns', 'last-known-good'),
    JSON.stringify({ aborts: k4Aborts }));

  check('K5 the chase falls back only via managementLastKnownIp (IPv4 literal + same port) and ' +
    'records it once',
    extText.includes('let managementIp: string = await this.recoveryAwait(') &&
    recoveryBody.includes('managementIp = this.managementLastKnownIp();') &&
    recoveryBody.includes("this.recoveryStageRecord('mgmt-dns', 'last-known-good');") &&
    extText.includes('private managementLastKnownIp(): string {') &&
    extText.includes("if (addr.slice(colon + 1) !== String(this.managementEndpoint.port)) " +
      "{ return ''; }") &&
    extText.includes("return isIPv4Literal(ip) ? ip : '';") &&
    extText.includes('function isIPv4Literal(host: string): boolean {'));

  // -------------------------------------------------------------------------
  // L. 0.0.54 data-plane watchdog (PC 2026-10-21 capture, peers 0 after a
  // lid-close wake). `connector: state -> connected` is only the management
  // Sync stream; W2/W4 kept 已连接 with signal unregistered / ICE not rebuilt,
  // W3 woke with NO network callback at all. The REAL watcher tick must keep
  // the clocks, restart them on a suspend/wake wall-clock gap, and start the
  // EXISTING recoverPhysicalNetwork once the stale run is 30 s old.
  // -------------------------------------------------------------------------
  seedCellular(914, '10.41.63.59');
  await sleepMs(300); // let any earlier group's recovery land
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  // The W4 status document: connected, 13 peers configured, signal NOT
  // registered, no peer has a WG session, device_up is true (which is exactly
  // why the old "already-flowing" shortcut could swallow a recovery call).
  const staleStatus: Record<string, unknown> = {
    running: true, state: 'connected', peer_count: 13, route_count: 2,
    reconnects: 0, terminal: false,
    signal: { registered: false, reconnects: 0, last_error: null },
    wg: { device_up: true, ready: true, peers_with_session: 0 }
  };
  G['__NB_STATUS'] = staleStatus;
  const l4 = recoveryAbility(mod, 914, FakeConnection);
  l4['lanRoamArmed'] = false;
  const l4Tick = watcherTick(l4);

  // L1 — the WAKE edge. A box suspend starves the 5 s interval and W3's wake
  // delivered no network callback at all. The tick must RESTART the stale clock
  // (a >15 s wall-clock gap) and must NOT recover from that alone; this tick's
  // status read is unreachable, so only the clock can have moved.
  G['__NB_STATUS'] = 'not-a-status-document'; // pollStatusOrNull -> null
  G['__NB_HOST_RESUMED_CALLS'] = 0;
  G['__NB_HOST_RESUMED_GAP'] = 0;
  l4['lastWatcherTickMs'] = Date.now() - 16000;
  l4['dataPlaneStaleSinceMs'] = 0;
  l4['lastDataPlaneRecoveryMs'] = 0;
  l4Tick();
  await sleepMs(50);
  const wokeSince = Number(l4['dataPlaneStaleSinceMs']);
  check('L1 a >15 s watcher gap (suspend/wake) restarts the stale clock, without recovering',
    wokeSince > 0 && wokeSince <= Date.now() && dataPlaneStaleEvents() === 0 &&
    l4['networkRecoveryActive'] !== true,
    JSON.stringify({ since: wokeSince, events: dataPlaneStaleEvents() }));
  // R3 (REPORT §6.4): the SAME wake edge is handed to the core as an explicit
  // resume observation (wall-clock semantics on the core side); the gap travels
  // verbatim. This is a NEW event, not a change of the recovery path above.
  check('L1b the >15 s wake edge reaches the core as ONE explicit resume observation',
    Number(G['__NB_HOST_RESUMED_CALLS'] ?? 0) === 1 &&
    Number(G['__NB_HOST_RESUMED_GAP'] ?? 0) > 15000 &&
    Number(G['__NB_HOST_RESUMED_GAP'] ?? 0) <= 16000 + 1000,
    JSON.stringify({ calls: G['__NB_HOST_RESUMED_CALLS'], gap: G['__NB_HOST_RESUMED_GAP'] }));
  const resumesAfterWake = Number(G['__NB_HOST_RESUMED_CALLS'] ?? 0);

  // L2 — the stale run reaches 30 s: persistent evidence + the EXISTING
  // recoverPhysicalNetwork, with both watchdog clocks reset.
  G['__NB_STATUS'] = staleStatus;
  resetSupply();
  resetLog();
  resetDiagEvents();
  l4['dataPlaneStaleSinceMs'] = Date.now() - 31000;
  l4['lastDataPlaneRecoveryMs'] = 0;
  l4['lastWatcherTickMs'] = Date.now(); // no new wake edge: the run AGE is the trigger
  l4Tick();
  await sleepMs(600);
  check('L2b a normal 5 s tick is NOT a resume edge (no second resume observation)',
    Number(G['__NB_HOST_RESUMED_CALLS'] ?? 0) === resumesAfterWake,
    JSON.stringify({ calls: G['__NB_HOST_RESUMED_CALLS'], expected: resumesAfterWake }));
  const l2Recovered = lastLine('VPN_NETWORK_RECOVERED|');
  check('L2 a 30 s stale data plane records vpn_dataplane_stale (reason=no-signal) and ' +
    'runs the existing recovery',
    dataPlaneStaleRecorded('no-signal', 30) && l2Recovered.indexOf('netId=914') > 0 &&
    l4['lastRecoveryOutcome'] === 'recovered' && l4['networkDirty'] === false &&
    supplyOf('WG_FEED') === 1,
    JSON.stringify({ events: diagEvents(), recovered: l2Recovered,
      dirty: l4['networkDirty'], wg: supplyOf('WG_FEED') }));
  check('L3 the watchdog clocks are reset after the attempt (60 s gap / fresh 30 s window)',
    Number(l4['lastDataPlaneRecoveryMs']) > 0 &&
    Number(l4['dataPlaneStaleSinceMs']) === Number(l4['lastDataPlaneRecoveryMs']));

  // L4 — the second stale shape: signal IS registered, 13 peers configured and
  // NO WG session. The reason token must be no-session, not no-signal.
  seedCellular(1014, '10.41.63.59');
  resetSupply();
  resetLog();
  resetDiagEvents();
  const noSessionStatus: Record<string, unknown> = {
    ...staleStatus, signal: { registered: true, reconnects: 0, last_error: null }
  };
  G['__NB_STATUS'] = noSessionStatus;
  const l5 = recoveryAbility(mod, 1014, FakeConnection);
  l5['lanRoamArmed'] = false;
  const l5Tick = watcherTick(l5);
  l5['dataPlaneStaleSinceMs'] = Date.now() - 31000;
  l5['lastWatcherTickMs'] = Date.now();
  l5Tick();
  await sleepMs(600);
  check('L4 registered signal + peers>0 + zero WG sessions records reason=no-session',
    dataPlaneStaleRecorded('no-session', 30) &&
    lastLine('VPN_NETWORK_RECOVERED|').indexOf('netId=1014') > 0 &&
    l5['networkDirty'] === false,
    JSON.stringify({ events: diagEvents(), recovered: lastLine('VPN_NETWORK_RECOVERED|') }));

  // L5 — the 60 s floor: a stale run that just triggered must not trigger again
  // on the next tick (the extension's own 15 s recovery retry owns retries).
  seedCellular(1114, '10.41.63.59');
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_STATUS'] = staleStatus;
  const l6 = recoveryAbility(mod, 1114, FakeConnection);
  l6['lanRoamArmed'] = false;
  const l6Tick = watcherTick(l6);
  l6['dataPlaneStaleSinceMs'] = Date.now() - 31000;
  l6['lastDataPlaneRecoveryMs'] = Date.now() - 30000; // inside the 60 s gap
  l6['lastWatcherTickMs'] = Date.now();
  l6Tick();
  await sleepMs(300);
  const cooldownAttempts = Number(l6['recoveryAttemptCount']);
  check('L5 inside the 60 s gap no second watchdog recovery is started',
    dataPlaneStaleEvents() === 0 && cooldownAttempts === 0 && l6['networkDirty'] === false,
    JSON.stringify({ events: dataPlaneStaleEvents(), attempts: cooldownAttempts }));

  // L6 — an in-flight recovery owns the next attempt: a second one must not
  // start (the pending mechanism inside recoverPhysicalNetwork handles races).
  l6['networkRecoveryActive'] = true;
  l6['lastDataPlaneRecoveryMs'] = 0;
  l6['dataPlaneStaleSinceMs'] = Date.now() - 31000;
  l6Tick();
  await sleepMs(200);
  check('L6 a recovery already in flight is never doubled by the watchdog',
    dataPlaneStaleEvents() === 0 && Number(l6['recoveryAttemptCount']) === 0,
    JSON.stringify({ events: dataPlaneStaleEvents(),
      attempts: l6['recoveryAttemptCount'] }));
  l6['networkRecoveryActive'] = false;

  // L7 — a healthy data plane (signal registered, peers with sessions) never
  // triggers and never even starts a stale run.
  seedCellular(1214, '10.41.63.59');
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_STATUS'] = {
    running: true, state: 'connected', peer_count: 13, route_count: 2,
    reconnects: 0, terminal: false,
    signal: { registered: true, reconnects: 0, last_error: null },
    wg: { device_up: true, ready: true, peers_with_session: 13 }
  };
  const l7 = recoveryAbility(mod, 1214, FakeConnection);
  l7['lanRoamArmed'] = false;
  const l7Tick = watcherTick(l7);
  l7['dataPlaneStaleSinceMs'] = 0;
  l7['lastWatcherTickMs'] = Date.now();
  l7Tick();
  await sleepMs(200);
  check('L7 a healthy data plane keeps the stale clock at 0 and recovers nothing',
    Number(l7['dataPlaneStaleSinceMs']) === 0 && dataPlaneStaleEvents() === 0 &&
    Number(l7['recoveryAttemptCount']) === 0);

  // L8 — the wiring the behaviour above depends on is the SHIPPED one: the real
  // extension imports and calls the policy, and the evidence name is the one the
  // reviewed milestone surface pins.
  check('L8 the extension imports and calls the pure policy on its existing watcher tick',
    extText.includes('from \'./NetBirdDataPlanePolicy\'') &&
    extText.includes('this.noteWatcherTick();') &&
    extText.includes('this.noteDataPlaneWatchdog(status);') &&
    extText.indexOf('this.noteWatcherTick();') <
      extText.indexOf('const status: ConnectorStatusResult | null = pollStatusOrNull();') &&
    extText.indexOf('this.noteConnectorHealth(status);') <
      extText.indexOf('this.noteDataPlaneWatchdog(status);'));
  check('L9 the stale evidence and the recovery call are the shipped ones',
    extText.includes("this.diagMilestone('vpn_dataplane_stale', milestoneFields);") &&
    extText.includes("const milestoneFields: DiagFields = { 'reason': reason, 'age': ageSeconds };") &&
    extText.includes('private noteDataPlaneWatchdog(status: ConnectorStatusResult): void {') &&
    extText.includes('private noteWatcherTick(): void {') &&
    dataPlanePolicyText.includes('export const DATA_PLANE_STALE_AFTER_MS: number = 30000;') &&
    dataPlanePolicyText.includes('export const DATA_PLANE_RECOVER_MIN_GAP_MS: number = 60000;') &&
    dataPlanePolicyText.includes('export const DATA_PLANE_RESUME_GAP_MS: number = 15000;'),
    JSON.stringify({ milestone: extText.indexOf('vpn_dataplane_stale') }));

  // -------------------------------------------------------------------------
  // M. R2 (design `analysis-20261026-dns-structural` §4.2): EPERM means "the
  // protected path is unusable". The core latches that verdict and exposes it
  // through `socket_supply_path_state`; the SHELL's gate reads it as a LIVENESS
  // input and refuses ONLY the protected-DNS supply, with its own reason token.
  // Management/signal/relay keep being served (the conservative scope the
  // design asks for), and the state clears through the pre-existing recovery
  // (a reported network change / a successful protect) — no new recovery path.
  // -------------------------------------------------------------------------
  seedCellular(614, '10.41.63.59');
  G['__NB_STATUS'] = WATCHER_STATUS;
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_PROTECTED'] = 0;
  G['__NB_PATH_STATE'] = { unusable: true, refuse_dns: true,
    reason: 'protected-path-unusable', generation: 3, age_ms: 12 };
  const r2 = recoveryAbility(mod, 614, FakeConnection);
  await (r2['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'r2-d', kind: 'udp', purpose: 'dns' });
  const r2Reply = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  const r2Line = lastLine('VPN_SOCKET_SUPPLY|');
  check('M1 a known-unusable protected path refuses the DNS supply BEFORE any socket is opened',
    r2Reply['result'] === 'protected-path-unusable' && supplyOf('ICE_OPEN') === 0 &&
    Number(G['__NB_PROTECTED'] ?? 0) === 0,
    JSON.stringify({ reply: r2Reply, ice: supplyOf('ICE_OPEN'), protects: G['__NB_PROTECTED'] }));
  check('M2 the refusal is readable in the persisted record (reason=protected-path-unusable)',
    fieldOf(r2Line, 'reason') === 'protected-path-unusable' &&
    fieldOf(r2Line, 'protect') === 'rejected' &&
    diagEvents().some((e: Record<string, unknown>): boolean => {
      const fields: Record<string, string> = (e['fields'] as Record<string, string>) ?? {};
      return e['name'] === 'socket_supply' && fields['reason'] === 'protected-path-unusable' &&
        fields['purpose'] === 'dns';
    }),
    JSON.stringify({ line: r2Line, events: diagEvents().length }));
  await (r2['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'r2-m', kind: 'tcp', purpose: 'management' });
  const r2Mgmt = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('M3 management is NOT refused by the DNS-only rule (conservative scope)',
    r2Mgmt['result'] === 'protected' && supplyOf('MGMT_OPEN') === 1 &&
    fieldOf(lastLine('VPN_SOCKET_SUPPLY|'), 'reason') === '',
    JSON.stringify({ reply: r2Mgmt, mgmt: supplyOf('MGMT_OPEN') }));
  G['__NB_PATH_STATE'] = { unusable: false, refuse_dns: false,
    reason: '', generation: 4, age_ms: 0 };
  resetSupply();
  await (r2['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'r2-d2', kind: 'udp', purpose: 'dns' });
  const r2Recovered = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('M4 the core clearing its state (recovery) lets the next DNS supply through again',
    r2Recovered['result'] === 'protected' && supplyOf('ICE_OPEN') === 1,
    JSON.stringify({ reply: r2Recovered, ice: supplyOf('ICE_OPEN') }));

  // The shell's OWN liveness evidence: one failed protect closes the DNS path
  // until the path is proven live again (a successful protect of any purpose).
  G['__NB_PATH_STATE'] = undefined;
  G['__NB_PROTECT_MODE'] = 'rejected';
  seedCellular(714, '10.41.63.59');
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_PROTECTED'] = 0;
  const r2b = recoveryAbility(mod, 714, FakeConnection);
  await (r2b['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'r2-fail', kind: 'udp', purpose: 'dns' });
  const failedReply = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  await (r2b['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'r2-after-fail', kind: 'udp', purpose: 'dns' });
  const afterFailReply = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('M5 a failed protect is liveness evidence: the NEXT DNS supply is refused without opening a socket',
    failedReply['result'] === 'protect-failed' &&
    afterFailReply['result'] === 'protected-path-unusable' &&
    supplyOf('ICE_OPEN') === 1 && Number(G['__NB_PROTECTED'] ?? 0) === 1,
    JSON.stringify({ failed: failedReply, after: afterFailReply,
      ice: supplyOf('ICE_OPEN'), protects: G['__NB_PROTECTED'] }));
  G['__NB_PROTECT_MODE'] = undefined;
  await (r2b['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'r2-m2', kind: 'tcp', purpose: 'management' });
  await (r2b['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'r2-d3', kind: 'udp', purpose: 'dns' });
  const clearedReply = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('M6 a successful protect proves the path live and re-opens the DNS supply',
    clearedReply['result'] === 'protected' &&
    fieldOf(lastLine('VPN_SOCKET_SUPPLY|'), 'reason') === '',
    JSON.stringify({ reply: clearedReply }));

  // The wiring and the tokens: the shell reads the core document, asks the PURE
  // policy, and hands its own refusal reason back to the core as the terminal
  // (never retried) token.
  check('M7 the shipped extension reads the core path state and the pure liveness verdict',
    extText.includes('socketSupplyPathState()') &&
    extText.includes('protectedPathLive(') &&
    extText.includes('isDnsRequest: isDns') &&
    extText.includes('protectedPathUnusable:'),
    JSON.stringify({ state: extText.indexOf('socketSupplyPathState()'),
      live: extText.indexOf('protectedPathLive(') }));
  check('M8 the shell\u2019s refusal reason is the token the core maps to its fast-fail error',
    extText.includes("reason === 'protected-path-unusable'") &&
    policyText.includes('protected-path-unusable') &&
    !policyText.includes('networkDirty: boolean'));

  // -------------------------------------------------------------------------
  // N. R3 (REPORT §6.4; upstream `client/netevents/netevents.go:48-68` +
  // `client/internal/peer/guard/guard.go:123-125`): OS AVAILABILITY is a second
  // signal, independent of the network-change edge. The REAL observer is driven
  // here: netLost => offline, netAvailable / netCapabilitiesChange => online.
  // The change seam (`connectorPhysicalNetworkChanged`) deliberately keeps its
  // own single call site — availability never replaces or re-orders it.
  // -------------------------------------------------------------------------
  seedCellular(814, '10.41.63.59');
  resetLog();
  resetSupply();
  G['__NB_NETWORK_AVAILABLE_CALLS'] = 0;
  G['__NB_NETWORK_AVAILABLE'] = undefined;
  G['__NB_NETWORK_AVAILABLE_SEQ'] = [];
  G['__NB_NET_OBSERVERS'] = undefined;
  G['__NB_PHYSICAL_CHANGED'] = 0;
  const r3ability = freshAbility(mod);
  r3ability['networkNetId'] = 814;
  // Teardown latch: the debounced DECISION that follows the raw callbacks must
  // not start a recovery leg in this group. The availability call itself is
  // synchronous inside the observer callback and is unaffected.
  r3ability['destroyRequested'] = true;
  (r3ability['watchPhysicalNetwork'] as () => void)();
  const observers = (G['__NB_NET_OBSERVERS'] ?? {}) as Record<string, (arg: unknown) => void>;
  check('N1 the real network observer registers all three platform callbacks',
    typeof observers['netLost'] === 'function' &&
    typeof observers['netAvailable'] === 'function' &&
    typeof observers['netCapabilitiesChange'] === 'function',
    JSON.stringify({ events: Object.keys(observers) }));
  observers['netLost']({ netId: 0 });
  check('N2 netLost reports OFFLINE to the core availability entry',
    G['__NB_NETWORK_AVAILABLE'] === false &&
    Number(G['__NB_NETWORK_AVAILABLE_CALLS'] ?? 0) === 1,
    JSON.stringify({ verdict: G['__NB_NETWORK_AVAILABLE'],
      calls: G['__NB_NETWORK_AVAILABLE_CALLS'] }));
  observers['netAvailable']({ netId: 814 });
  observers['netCapabilitiesChange']({
    netHandle: { netId: 814 }, netCap: { networkCap: [15] }
  });
  check('N3 netAvailable and netCapabilitiesChange both report ONLINE',
    G['__NB_NETWORK_AVAILABLE'] === true &&
    Number(G['__NB_NETWORK_AVAILABLE_CALLS'] ?? 0) === 3 &&
    JSON.stringify(G['__NB_NETWORK_AVAILABLE_SEQ']) === '[false,true,true]',
    JSON.stringify({ verdict: G['__NB_NETWORK_AVAILABLE'],
      seq: G['__NB_NETWORK_AVAILABLE_SEQ'] }));
  await sleepMs(300);
  check('N4 availability never substitutes for the physical-network CHANGE seam',
    Number(G['__NB_PHYSICAL_CHANGED'] ?? 0) === 0 &&
    extText.includes("this.noteNetworkAvailability('netLost');") &&
    extText.includes("this.noteNetworkAvailability('netAvailable');") &&
    extText.includes("this.noteNetworkAvailability('netCapabilitiesChange');"),
    JSON.stringify({ physicalChanged: G['__NB_PHYSICAL_CHANGED'],
      wired: extText.indexOf('this.noteNetworkAvailability(') }));

  // -------------------------------------------------------------------------
  // O. 0.0.60 V5 de-dupe (PC same-Wi-Fi switch 2026-11-30,
  // artifacts/diag-20261130-pc/netswitch/): ONE network generation ran the
  // recovery chain TWICE. Pass 1 rebuilt the data plane on the switch
  // (47.670-47.736: WG socket :53340 + mux re-armed, every stage `ok`, 15 ICE
  // sessions established) and pass 2 (49.910-49.915) re-opened/re-protected/
  // re-fed the WG socket and re-armed the mux over a NEW port (`replaced=1`),
  // which tore down the 19 ICE sessions pass 1 had just built
  // (`N11_ICE|failed|...|reason=ice-mux-replaced` x19, peers_online 1 -> 0).
  // Exactly ONE `vpn_net_switch` existed, so the second pass was a re-entry
  // (the 15 s retry reading a not-yet-caught-up status document), not a second
  // switch. A later trigger on the SAME generation (netId + epoch) inside
  // RECOVERY_DEDUPE_WINDOW_MS must only VERIFY the rebuilt generation; a
  // generation change and a FAILED first pass still run the full chain.
  // -------------------------------------------------------------------------
  seedWifi(1301, '192.168.30.9');
  await sleepMs(300);
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  G['__NB_PATH_STATE'] = undefined;
  G['__NB_STATUS'] = WATCHER_STATUS;
  const o1 = recoveryAbility(mod, 1300, FakeConnection); // the PREVIOUS generation
  o1['lanRoamArmed'] = false;
  (o1['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netCapabilitiesChange', 1301, 1301);
  await sleepMs(400);
  const o1Recovered = lastLine('VPN_NETWORK_RECOVERED|');
  check('O1 the netCapabilitiesChange switch runs the chain ONCE and COMPLETES on the new generation',
    supplyOf('WG_OPEN') === 1 && supplyOf('WG_FEED') === 1 && supplyOf('ICE_MUX_ARM') === 1 &&
    o1Recovered.indexOf('netId=1301') > 0 &&
    Number(o1['recoverySocketsReadyNetId']) === 1301 &&
    Number(o1['recoverySocketsReadyEpoch']) === Number(o1['networkEpoch']) &&
    Number(o1['recoverySocketsReadyAtMs']) > 0,
    JSON.stringify({ recovered: o1Recovered, open: supplyOf('WG_OPEN'),
      feed: supplyOf('WG_FEED'), mux: supplyOf('ICE_MUX_ARM'),
      completed: [o1['recoverySocketsReadyNetId'], o1['recoverySocketsReadyEpoch']] }));

  // The second trigger is the REAL 15 s retry (`retryPhysicalNetworkRecovery`),
  // the path that fired pass 2 in the capture: the connector state the last
  // status read saw is still `reconnecting` and it has been down > 15 s, so the
  // retry passes its gate and re-enters `recoverPhysicalNetwork`.
  resetSupply();
  resetLog();
  resetDiagEvents();
  o1['recoveryRetryAtMs'] = 0;
  o1['recoveryRetryArmed'] = true;
  o1['connectorStateNow'] = 'reconnecting';
  o1['connectorDownSinceMs'] = Date.now() - 16000;
  await sleepMs(1200); // 1.2 s after the completed chain (the capture's 2.2 s shape)
  (o1['retryPhysicalNetworkRecovery'] as () => void)();
  await sleepMs(300);
  check('O2 the 15 s retry 1.2 s after COMPLETION only verifies: no WG open/protect/feed, no mux re-arm',
    supplyOf('WG_OPEN') === 0 && supplyOf('WG_FEED') === 0 && supplyOf('ICE_MUX_ARM') === 0 &&
    supplyOf('MGMT_ADDR') === 0 && recoverySkipRecorded('recently-recovered') &&
    o1['lastRecoveryOutcome'] === 'recently-recovered' &&
    o1['networkDirty'] === false && o1['recoveryRetryArmed'] === false &&
    Number(o1['recoveryAttemptCount']) === 1 &&
    lastLine('VPN_NETWORK_RECOVERY_ATTEMPT|').indexOf('result=recently-recovered') > 0,
    JSON.stringify({ open: supplyOf('WG_OPEN'), feed: supplyOf('WG_FEED'),
      mux: supplyOf('ICE_MUX_ARM'), skip: recoverySkipRecorded('recently-recovered'),
      attempt: lastLine('VPN_NETWORK_RECOVERY_ATTEMPT|'),
      outcome: o1['lastRecoveryOutcome'], dirty: o1['networkDirty'],
      armed: o1['recoveryRetryArmed'], count: o1['recoveryAttemptCount'] }));

  // The other real second trigger: the stale data-plane watchdog on the REAL
  // watcher tick. The status document is still catching up (connected +
  // device_up, but signal/session not yet), which is exactly the shape that
  // fired the watchdog in the capture's window.
  seedWifi(1401, '192.168.40.9');
  await sleepMs(200);
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  G['__NB_STATUS'] = WATCHER_STATUS;
  const o2 = recoveryAbility(mod, 1400, FakeConnection);
  o2['lanRoamArmed'] = false;
  (o2['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netCapabilitiesChange', 1401, 1401);
  await sleepMs(400);
  const o2FirstPassMux = supplyOf('ICE_MUX_ARM');
  G['__NB_STATUS'] = {
    running: true, state: 'connected', peer_count: 19, route_count: 4,
    reconnects: 0, terminal: false,
    signal: { registered: false, reconnects: 0, last_error: null },
    wg: { device_up: true, ready: true, peers_with_session: 0 }
  };
  resetSupply();
  resetLog();
  resetDiagEvents();
  const o2Tick = watcherTick(o2);
  o2['lastWatcherTickMs'] = Date.now();
  o2['dataPlaneStaleSinceMs'] = Date.now() - 31000;
  o2['lastDataPlaneRecoveryMs'] = 0;
  o2['lanRoamArmed'] = false;
  await sleepMs(1100);
  o2Tick();
  await sleepMs(500);
  check('O3 a stale-watchdog trigger 1.1 s after completion is the CHECK path, not a rebuild',
    o2FirstPassMux === 1 && dataPlaneStaleEvents() >= 1 &&
    supplyOf('WG_OPEN') === 0 && supplyOf('WG_FEED') === 0 && supplyOf('ICE_MUX_ARM') === 0 &&
    recoverySkipRecorded('recently-recovered') && lastLine('VPN_NETWORK_RECOVERED|') === '' &&
    o2['networkDirty'] === false && o2['recoveryRetryArmed'] === false,
    JSON.stringify({ firstPassMux: o2FirstPassMux, stale: dataPlaneStaleEvents(),
      open: supplyOf('WG_OPEN'), feed: supplyOf('WG_FEED'), mux: supplyOf('ICE_MUX_ARM'),
      recovered: lastLine('VPN_NETWORK_RECOVERED|'), dirty: o2['networkDirty'] }));

  // A NEW generation (new netId, epoch bumped with it) leaves the window: the
  // chain must run again in FULL — that is the normal switch.
  resetSupply();
  resetLog();
  resetDiagEvents();
  seedWifi(1402, '192.168.41.9');
  G['__NB_STATUS'] = WATCHER_STATUS;
  (o2['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netCapabilitiesChange', 1402, 1402);
  await sleepMs(400);
  check('O4 a netId change inside the window still runs the chain in FULL',
    supplyOf('WG_OPEN') === 1 && supplyOf('WG_FEED') === 1 && supplyOf('ICE_MUX_ARM') === 1 &&
    lastLine('VPN_NETWORK_RECOVERED|').indexOf('netId=1402') > 0 &&
    !recoverySkipRecorded('recently-recovered') &&
    Number(o2['recoverySocketsReadyNetId']) === 1402 &&
    Number(o2['recoverySocketsReadyEpoch']) === Number(o2['networkEpoch']),
    JSON.stringify({ open: supplyOf('WG_OPEN'), feed: supplyOf('WG_FEED'),
      mux: supplyOf('ICE_MUX_ARM'), recovered: lastLine('VPN_NETWORK_RECOVERED|'),
      completed: [o2['recoverySocketsReadyNetId'], o2['recoverySocketsReadyEpoch']],
      skip: recoverySkipRecorded('recently-recovered') }));

  // A FAILED first pass stamps NOTHING (and would clear a stamp): the next
  // trigger must run the full chain — the window only exists for a pass whose
  // socket/mux half completed with no stage failure.
  seedWifi(1501, '192.168.50.9');
  await sleepMs(200);
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '' }; // no protected address
  G['__NB_STATUS'] = WATCHER_STATUS;
  const o3 = recoveryAbility(mod, 1500, FakeConnection, ''); // and no last-known-good
  o3['lanRoamArmed'] = false;
  (o3['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netCapabilitiesChange', 1501, 1501);
  await sleepMs(300);
  const o3Aborts = linesWith('VPN_NETWORK_RECOVERY_ABORT|');
  check('O5 a FAILED first pass (protected-dns) opens no window and stamps nothing',
    o3Aborts.length === 1 && o3Aborts[0].indexOf('|stage=protected-dns|') > 0 &&
    supplyOf('WG_OPEN') === 0 && supplyOf('ICE_MUX_ARM') === 0 &&
    Number(o3['recoverySocketsReadyAtMs']) === 0 &&
    o3['networkDirty'] === true,
    JSON.stringify({ aborts: o3Aborts, open: supplyOf('WG_OPEN'),
      completedAt: o3['recoverySocketsReadyAtMs'], dirty: o3['networkDirty'] }));
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  resetSupply();
  resetLog();
  resetDiagEvents();
  o3['recoveryRetryAtMs'] = 0;
  o3['recoveryRetryArmed'] = true;
  (o3['retryPhysicalNetworkRecovery'] as () => void)();
  await sleepMs(400);
  check('O6 after a FAILED first pass the next trigger runs the full chain (no check path)',
    supplyOf('WG_OPEN') === 1 && supplyOf('WG_FEED') === 1 && supplyOf('ICE_MUX_ARM') === 1 &&
    lastLine('VPN_NETWORK_RECOVERED|').indexOf('netId=1501') > 0 &&
    !recoverySkipRecorded('recently-recovered') &&
    Number(o3['recoverySocketsReadyAtMs']) > 0,
    JSON.stringify({ open: supplyOf('WG_OPEN'), feed: supplyOf('WG_FEED'),
      mux: supplyOf('ICE_MUX_ARM'), recovered: lastLine('VPN_NETWORK_RECOVERED|'),
      skip: recoverySkipRecorded('recently-recovered') }));

  // A stage failure AFTER the socket/mux half is the same rule (requirement 3):
  // `recoveryAbort` clears the stamp for EVERY stage token, so the next trigger
  // runs the full chain even though this generation's WG socket was rebuilt.
  seedWifi(1601, '192.168.60.9');
  await sleepMs(200);
  resetSupply();
  resetLog();
  resetDiagEvents();
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  G['__NB_STATUS'] = WATCHER_STATUS;
  G['__NB_MGMT_FD'] = -1; // the SPARE stage (after ice-mux) cannot open its socket
  const o4 = recoveryAbility(mod, 1600, FakeConnection);
  o4['lanRoamArmed'] = false;
  (o4['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netCapabilitiesChange', 1601, 1601);
  await sleepMs(400);
  const o4Aborts = linesWith('VPN_NETWORK_RECOVERY_ABORT|');
  check('O7 a stage failure AFTER the mux re-arm CLEARS the window (no stale "healthy" claim)',
    supplyOf('WG_OPEN') === 1 && supplyOf('ICE_MUX_ARM') === 1 &&
    o4Aborts.length === 1 && o4Aborts[0].indexOf('|stage=spare-socket|') > 0 &&
    Number(o4['recoverySocketsReadyAtMs']) === 0 &&
    lastLine('VPN_NETWORK_RECOVERED|') === '',
    JSON.stringify({ aborts: o4Aborts, open: supplyOf('WG_OPEN'),
      mux: supplyOf('ICE_MUX_ARM'), stamp: o4['recoverySocketsReadyAtMs'] }));
  G['__NB_MGMT_FD'] = undefined;
  resetSupply();
  resetLog();
  resetDiagEvents();
  o4['recoveryRetryAtMs'] = 0;
  o4['recoveryRetryArmed'] = true;
  (o4['retryPhysicalNetworkRecovery'] as () => void)();
  await sleepMs(400);
  check('O8 the trigger after that late failure runs the whole chain again',
    supplyOf('WG_OPEN') === 1 && supplyOf('WG_FEED') === 1 && supplyOf('ICE_MUX_ARM') === 1 &&
    lastLine('VPN_NETWORK_RECOVERED|').indexOf('netId=1601') > 0 &&
    !recoverySkipRecorded('recently-recovered'),
    JSON.stringify({ open: supplyOf('WG_OPEN'), feed: supplyOf('WG_FEED'),
      mux: supplyOf('ICE_MUX_ARM'), recovered: lastLine('VPN_NETWORK_RECOVERED|') }));

  // The wiring the behaviour above depends on is the SHIPPED one: the 15 s
  // window is a named constant, the stamp is written where the socket/mux half
  // completes (and refreshed at the chase end), the check runs on the real entry
  // (after the in-flight guard, before the attempt bookkeeping), and the check
  // reads the SAME status document.
  check('O9 the de-dupe window, the rebuild stamp and the check are the shipped ones',
    extText.includes('const RECOVERY_DEDUPE_WINDOW_MS: number = 15000;') &&
    extText.split('this.recoverySocketsReadyAtMs = Date.now();').length === 3 &&
    extText.includes('private recoveryDedupeApplies(nowMs: number): boolean {') &&
    extText.includes('private recoveryGenerationCheck(): string {') &&
    extText.includes("this.noteRecoverySkip('recently-recovered');") &&
    extText.includes("result=dedupe-check:${failure}") &&
    extText.includes("if (this.dnsPathUnusableNow()) { return 'protected-path'; }") &&
    extText.includes('const live: ConnectorStatusResult | null = pollStatusOrNull();') &&
    extText.indexOf('if (this.recoveryDedupeApplies(nowMs) && !flowingNow) {') >
      extText.indexOf('if (this.networkRecoveryActive) {') &&
    extText.indexOf('if (this.recoveryDedupeApplies(nowMs) && !flowingNow) {') <
      extText.indexOf('this.networkRecoveryActive = true;') &&
    extText.indexOf('this.recoverySocketsReadyAtMs = 0;') >
      extText.indexOf('private recoveryAbort(stage: string, netId: number, epoch: number): void {') &&
    extText.indexOf('this.recoverySocketsReadyAtMs = 0;') <
      extText.indexOf('private async recoveryAwait<T>'),
    JSON.stringify({ dedupe: extText.indexOf('if (this.recoveryDedupeApplies(nowMs) && !flowingNow) {'),
      active: extText.indexOf('this.networkRecoveryActive = true;') }));

  // -------------------------------------------------------------------------
  // P. B1/B2: protected-path epoch → shell re-protect; the escalate gate; and
  // the problem-B physical DNS refresh (switch edge / no-edge snapshot / cache
  // invalidation / empty list kept).
  // -------------------------------------------------------------------------
  const connectorMod = await import(
    pathToFileURL(join(dir, 'NetBirdConnector.shim.ts')).href) as Record<string, unknown>;
  const physicalDnsOf = connectorMod['physicalDefaultDnsServers'] as
    ((netId?: number) => string[]) | undefined;
  check('P0 the staged connector exposes the real physical DNS reader',
    typeof physicalDnsOf === 'function');
  const seedPhysicalDns = (dnsByNet: Record<number, string[]>, defaultId: number,
    allIds: number[], vpnId?: number): void => {
    const caps: Record<string, unknown> = {};
    const props: Record<string, unknown> = {};
    for (const id of allIds) {
      const vpn: boolean = id === vpnId;
      caps[id] = { networkCap: vpn ? [12] : [15], bearerTypes: vpn ? [4] : [1] };
      const list: string[] = dnsByNet[id] ?? [];
      props[id] = {
        dnses: list.map((address: string): Record<string, unknown> =>
          ({ address: address, family: 1 })),
        linkAddresses: [{ address: { address: '192.168.50.10', family: 1 } }]
      };
    }
    seedNetCtx({ __NB_NET_DEFAULT_ID: defaultId, __NB_NET_ALL_IDS: allIds,
      __NB_NET_CAPS_BY_ID: caps, __NB_NET_PROPS_BY_ID: props });
  };

  // P1/P2: a core protect_epoch change clears the shell's stale failed-protect
  // verdict and protects on the LIVE physical net (cached networkNetId=101,
  // live=202). Same epoch keeps the old gate semantics (P3).
  seedPhysicalDns({ 202: ['192.0.2.20'] }, 202, [202]);
  G['__NB_PATH_STATE'] = { unusable: false, refuse_dns: false, reason: '',
    generation: 0, age_ms: 0, protect_epoch: 1, rebuild_failed: 0, escalate: 0 };
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  G['__NB_PROTECTED'] = 0;
  resetSupply();
  resetLog();
  G['__NB_SUPPLY_DNS_LAST'] = undefined;
  const epochAb = recoveryAbility(mod, 101, FakeConnection);
  epochAb['lastProtectFailed'] = true;
  await (epochAb['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'b2-epoch', kind: 'udp', purpose: 'dns' });
  const epochLog = linesWith('socket-supply: shell-reprotect');
  const epochReply = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('P1 a protect_epoch change clears the stale verdict and protects on the LIVE net, not cached 101',
    epochLog.length === 1 && epochLog[0] === 'socket-supply: shell-reprotect epoch=1 net=202' &&
    epochReply['result'] === 'protected' && Number(epochReply['netId']) === 202 &&
    Number(G['__NB_PROTECTED'] ?? 0) === 1 && epochAb['lastProtectFailed'] === false,
    JSON.stringify({ log: epochLog, reply: epochReply, protects: G['__NB_PROTECTED'] }));
  check('P2 the shell feeds the core the live physical net\'s DNS list at that request',
    String(G['__NB_SUPPLY_DNS_LAST'] ?? '') === '["192.0.2.20"]' &&
    Number(G['__NB_SUPPLY_DNS'] ?? 0) === 1,
    JSON.stringify({ last: G['__NB_SUPPLY_DNS_LAST'], count: G['__NB_SUPPLY_DNS'] }));
  resetLog();
  resetSupply();
  G['__NB_PROTECTED'] = 0;
  epochAb['lastProtectFailed'] = true;
  await (epochAb['fulfillSocketRequest'] as (r: unknown) => Promise<void>)(
    { id: 'b2-same-epoch', kind: 'udp', purpose: 'dns' });
  const sameLog = linesWith('socket-supply: shell-reprotect');
  const sameReply = (G['__NB_SUPPLY_REPLY_LAST'] ?? {}) as Record<string, unknown>;
  check('P3 the SAME epoch does not clear lastProtectFailed (the existing DNS gate still refuses)',
    sameLog.length === 0 && sameReply['result'] === 'protected-path-unusable' &&
    Number(G['__NB_PROTECTED'] ?? 0) === 0,
    JSON.stringify({ log: sameLog, reply: sameReply }));

  // P4–P7: the switch edge refreshes + carries the NEW physical list, the
  // VPN_NETWORK_EVENT contract is unchanged, and the stale DNS cache is gone.
  seedPhysicalDns({ 101: ['192.0.2.10'] }, 101, [101]);
  if (physicalDnsOf !== undefined) {
    check('P4 the no-arg reader primes the OLD network cache (101)',
      JSON.stringify(physicalDnsOf()) === '["192.0.2.10"]', JSON.stringify(physicalDnsOf()));
  }
  seedPhysicalDns({ 101: ['192.0.2.10'], 202: ['192.0.2.20'] }, 202, [202]);
  resetSupply();
  resetLog();
  G['__NB_PHYSICAL_CHANGED'] = 0;
  G['__NB_PHYSICAL_CHANGED_ARG'] = undefined;
  G['__NB_SUPPLY_DNS_LAST'] = undefined;
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  const switched = recoveryAbility(mod, 101, FakeConnection);
  switched['networkRecoveryReady'] = false; // no async recovery: isolate the edge write
  (switched['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 202, 202);
  const changedArg = String(G['__NB_PHYSICAL_CHANGED_ARG'] ?? '');
  check('P5 the switch edge feeds the NEW list and carries it on the core change notification',
    String(G['__NB_SUPPLY_DNS_LAST'] ?? '') === '["192.0.2.20"]' &&
    Number(G['__NB_SUPPLY_DNS'] ?? 0) === 1 &&
    changedArg.indexOf('"dns_servers":["192.0.2.20"]') >= 0 &&
    changedArg.indexOf('"connect_addr"') >= 0,
    JSON.stringify({ last: G['__NB_SUPPLY_DNS_LAST'], arg: changedArg }));
  check('P6 the VPN_NETWORK_EVENT contract is unchanged by the DNS refresh',
    lastLine('VPN_NETWORK_EVENT|').indexOf('|event=netAvailable|netId=202|') >= 0 &&
    lastLine('VPN_NETWORK_EVENT|').indexOf('|switched=true|action=redial') > 0,
    lastLine('VPN_NETWORK_EVENT|'));
  if (physicalDnsOf !== undefined) {
    seedPhysicalDns({ 101: ['192.0.2.10'], 202: ['192.0.2.20'], 900: [] },
      900, [101, 202, 900], 900);
    check('P7 the switch invalidated the old DNS cache: the no-arg reader returns 202, not 101',
      JSON.stringify(physicalDnsOf()) === '["192.0.2.20"]', JSON.stringify(physicalDnsOf()));
  }

  // P8: an empty new list keeps the old list (D2) — no feed, no dns_servers field.
  seedPhysicalDns({ 101: ['192.0.2.10'], 303: [] }, 303, [101, 303]);
  resetSupply();
  G['__NB_SUPPLY_DNS_LAST'] = '["192.0.2.20"]';
  G['__NB_PHYSICAL_CHANGED_ARG'] = undefined;
  (switched['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 303, 303);
  const emptyArg = String(G['__NB_PHYSICAL_CHANGED_ARG'] ?? '');
  check('P8 an empty new DNS list is NOT fed and the old list is kept (D2)',
    Number(G['__NB_SUPPLY_DNS'] ?? 0) === 0 &&
    String(G['__NB_SUPPLY_DNS_LAST'] ?? '') === '["192.0.2.20"]' &&
    emptyArg.indexOf('"dns_servers"') < 0,
    JSON.stringify({ count: G['__NB_SUPPLY_DNS'], last: G['__NB_SUPPLY_DNS_LAST'], arg: emptyArg }));

  // P9: no netId edge, but the physical DNS list changed → feed + re-arm.
  seedPhysicalDns({ 404: ['192.0.2.40'] }, 404, [404]);
  const snap = recoveryAbility(mod, 404, FakeConnection);
  snap['physicalDnsSignature'] = '192.0.2.10';
  snap['networkDirty'] = false;
  snap['recoveryRetryArmed'] = false;
  resetSupply();
  resetLog();
  (snap['physicalNetworkAvailable'] as (e: string, en: number, n: number) => void)(
    'netAvailable', 404, 404);
  check('P9 without a switch edge a CHANGED physical DNS list is fed and re-arms the existing recovery',
    String(G['__NB_SUPPLY_DNS_LAST'] ?? '') === '["192.0.2.40"]' &&
    Number(G['__NB_SUPPLY_DNS'] ?? 0) === 1 &&
    snap['networkDirty'] === true && snap['recoveryRetryArmed'] === true &&
    linesWith('VPN_NETWORK_EVENT|').length === 0,
    JSON.stringify({ last: G['__NB_SUPPLY_DNS_LAST'], dirty: snap['networkDirty'],
      lines: linesWith('VPN_NETWORK_EVENT|') }));

  // P10–P14: the escalate gate — >=3, NOT connected, at most once per 10 min;
  // a connected tunnel is never restarted.
  G['__NB_PATH_STATE'] = { unusable: true, refuse_dns: false,
    reason: 'protected-path-unusable', generation: 0, age_ms: 100,
    protect_epoch: 1, rebuild_failed: 1, escalate: 3 };
  G['__NB_DNS_POLL'] = { ok: true, pending: false, ip: '203.0.113.7' };
  G['__NB_STATUS'] = { running: true, state: 'reconnecting', peer_count: 0,
    route_count: 0, reconnects: 0, terminal: false,
    wg: { device_up: false, ready: false } };
  resetLog();
  resetDiagEvents();
  resetSupply();
  const esc = recoveryAbility(mod, 101, FakeConnection);
  esc['connectorStartConfigJson'] = ''; // restart is entered, refused before any await
  const escTick = watcherTick(esc);
  escTick();
  await sleepMs(80);
  const escLogs = linesWith('socket-supply: escalate restart');
  check('P10 escalate>=3 on a NOT-connected connector triggers ONE connector restart and logs it',
    escLogs.length === 1 &&
    escLogs[0] === 'socket-supply: escalate restart escalate=3 reason=protected-rebuild-exhausted' &&
    Number(esc['lastEscalateRestartMs']) > 0 &&
    recoverySkipRecorded('restart-not-started'),
    JSON.stringify({ logs: escLogs, ms: esc['lastEscalateRestartMs'],
      skip: recoverySkipRecorded('restart-not-started') }));
  const msAfterFirst = Number(esc['lastEscalateRestartMs']);
  resetLog();
  resetDiagEvents();
  escTick();
  await sleepMs(50);
  check('P11 the 10-minute floor suppresses the second restart attempt',
    linesWith('socket-supply: escalate restart').length === 0 &&
    Number(esc['lastEscalateRestartMs']) === msAfterFirst,
    JSON.stringify({ logs: linesWith('socket-supply: escalate restart') }));
  esc['lastEscalateRestartMs'] = Date.now() - 610000;
  resetLog();
  resetDiagEvents();
  escTick();
  await sleepMs(50);
  check('P12 after the 10-minute floor it escalates again',
    linesWith('socket-supply: escalate restart').length === 1,
    JSON.stringify({ logs: linesWith('socket-supply: escalate restart') }));

  G['__NB_PATH_STATE'] = { unusable: true, refuse_dns: false,
    reason: 'protected-path-unusable', generation: 0, age_ms: 100,
    protect_epoch: 1, rebuild_failed: 1, escalate: 2 };
  G['__NB_STATUS'] = { running: true, state: 'reconnecting', peer_count: 0,
    route_count: 0, reconnects: 0, terminal: false,
    wg: { device_up: false, ready: false } };
  resetLog();
  const low = recoveryAbility(mod, 101, FakeConnection);
  low['connectorStartConfigJson'] = '';
  watcherTick(low)();
  await sleepMs(50);
  check('P13 escalate < 3 does not restart',
    linesWith('socket-supply: escalate restart').length === 0 &&
    Number(low['lastEscalateRestartMs']) === 0,
    JSON.stringify({ logs: linesWith('socket-supply: escalate restart') }));

  G['__NB_PATH_STATE'] = { unusable: true, refuse_dns: false,
    reason: 'protected-path-unusable', generation: 0, age_ms: 100,
    protect_epoch: 1, rebuild_failed: 1, escalate: 3 };
  G['__NB_STATUS'] = WATCHER_STATUS; // state=connected
  resetLog();
  resetDiagEvents();
  const conn = recoveryAbility(mod, 101, FakeConnection);
  conn['connectorStartConfigJson'] = '';
  watcherTick(conn)();
  await sleepMs(80);
  check('P14 an already-CONNECTED connector is never restarted by escalate (D3)',
    linesWith('socket-supply: escalate restart').length === 0 &&
    Number(conn['lastEscalateRestartMs']) === 0 &&
    !recoverySkipRecorded('restart-not-started'),
    JSON.stringify({ logs: linesWith('socket-supply: escalate restart'),
      ms: conn['lastEscalateRestartMs'] }));
} catch (error) {
  failedCount++;
  console.log(`FAIL harness — ${(error as Error).message}`);
} finally {
  rmSync(join(tmpdir(), 'nb-net-recovery-'), { recursive: true, force: true });
}

console.log('');
console.log(`${passed} passed, ${failedCount} failed`);
process.exit(failedCount === 0 ? 0 : 1);
