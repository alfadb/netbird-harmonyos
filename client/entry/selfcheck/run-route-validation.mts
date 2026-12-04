// Route-entry validation + pre-create truth log self-check (host-side, no
// device, no network, no build). H1 diagnosis:
// docs/vpn-create-401-diagnosis-20260915.md §3.2/§4/§5.
//
// Same principle as run.mts / run-relay-flag.mts: the REAL production
// modules are copied byte-for-byte into OS-temp fixtures (.ts) at run time —
// the code under test is the shipped code, never a hand-held mirror:
//   Part A  NetBirdRouteValidation.ets   (pure module, zero imports)
//   Part B  NetBirdVpnConfig.ets         (+ real siblings NetBirdConnector /
//           NetBirdEndpointExclusion; @ohos.* / libnetbird_core.so are
//           short-circuited to stubs by route-check-hooks.mjs — the tested
//           functions never touch them)
//
// Coverage (task mapping):
//   T1  valid entries -> validator ok + platform VpnConfig byte-identical to
//       the hand-derived baseline (per-field + key-set assertions); no
//       fail-closed. Pins "valid path unchanged" incl. the new `source`
//       provenance tag never leaking into the platform object.
//   T2  isDefaultRoute missing -> fail-closed, marker field=isDefaultRoute
//       kind=missing (incl. END-TO-END via a core snapshot JSON.parsed
//       WITHOUT the is_default key).
//   T3  prefixLength NaN -> kind=nan (end-to-end via network 'a.b.c.d/xyz');
//       Infinity -> range; string -> type; null -> missing.
//   T4  gateway missing -> kind=missing.
//   T5  family=3 -> kind=range.
//   T6  one valid + one violating entry -> the WHOLE config fails
//       (ok=false, nothing dropped/skipped: the merged list is untouched).
//   T7  truth-log field completeness: VPN_ROUTE_TABLE header + per-entry
//       VPN_ROUTE_ENTRY lines carry index/source/dest/prefix/family/
//       isDefaultRoute/isExcludedRoute/hasGateway/interface; raw undefined/
//       NaN stay visible; formatRouteViolation exact marker shape.
//   T8  N2-H I3a generation stamping (preregistration §2.1 C2 (1)/(2)/(2a)):
//       formatExclusionGeneration exact literal (requestId/gen/kind/
//       exclusions/wgPeerEndpoints/routes); the announced routes=/exclusions=
//       equal the rendered row counts (index unique + contiguous 0..r-1,
//       isExcludedRoute=="true" rows == m); every row carries the marker's
//       gen as its LAST field; a later generation is self-consistent.
//       (The monotonic +1 counter and both acceptance anchors live on the
//       real extension class — run-exclusion-generation.mts drives those.)
//   T9  route-disable fallback safety (2026-10-07): an explicit snapshot with
//       an EMPTY effective route list must not restore the base template's
//       0.0.0.0/0; base exclusions and the base non-default tunnel-subnet
//       entry survive, the base config itself is not mutated (the null-net
//       caller keeps it verbatim), a non-empty snapshot keeps the normal
//       managed list, and the later tunnel-subnet graft still adds
//       100.108.0.0/16 on a /16 tunnel address.
//
// Run: node client/entry/selfcheck/run-route-validation.mts
// Exit 0 = all assertions pass; exit 1 = fixture unreadable or any failure.

import { readFileSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { register } from 'node:module';

register(new URL('./route-check-hooks.mjs', import.meta.url).href);

const HERE = dirname(fileURLToPath(import.meta.url));
const REAL_DIR = join(HERE, '..', 'src', 'main', 'ets', 'vpnextensionability');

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

function deepEq(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function fixtureDir(prefix: string): string {
  return mkdtempSync(join(tmpdir(), prefix));
}

// Copy one real .ets as a byte-identical .ts fixture.
function stage(dir: string, name: string): void {
  writeFileSync(join(dir, name + '.ts'), readFileSync(join(REAL_DIR, name + '.ets')));
}

try {
  // ============================ Part A: pure validator =====================
  const dirA = fixtureDir('nb-route-validation-');
  stage(dirA, 'NetBirdRouteValidation');
  const v = await import(pathToFileURL(join(dirA, 'NetBirdRouteValidation.ts')).href);

  const iface = 'vpn-tun';
  const plain = { destination: '10.99.0.0', prefixLength: 24, gateway: '10.99.0.1',
    hasGateway: true, isDefaultRoute: false, isExcludedRoute: false };
  const def = { destination: '0.0.0.0', prefixLength: 0, gateway: '10.99.0.1',
    hasGateway: true, isDefaultRoute: true, isExcludedRoute: false };
  const lan = { destination: '192.168.50.0', prefixLength: 24, gateway: '10.99.0.1',
    hasGateway: true, isDefaultRoute: false, isExcludedRoute: true };

  // T1: valid entries (MR4 template shapes) -> ok, zero violations, no mutation
  const validSet = [
    { ...plain }, { ...def }, { ...lan },
    { destination: '172.16.0.0', prefixLength: 12, gateway: '10.99.0.1',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: false,
      source: 'managed' }
  ];
  const beforeJson = JSON.stringify(validSet);
  const okResult = v.validateRouteEntries(validSet, iface);
  check('T1 valid entries -> ok', okResult.ok === true && okResult.violations.length === 0,
    JSON.stringify(okResult));
  check('T1 validator is read-only (no mutation/repair)',
    JSON.stringify(validSet) === beforeJson, JSON.stringify(validSet));
  check('T1 source classification managed/exclusion/default/base',
    v.routeEntrySource(validSet[3]) === 'managed' && v.routeEntrySource(lan) === 'exclusion' &&
    v.routeEntrySource(def) === 'default' && v.routeEntrySource(plain) === 'base');

  // T2: isDefaultRoute missing (the H1 passthrough shape) -> missing
  const noDefault = [{ destination: '172.16.10.0', prefixLength: 24,
    gateway: '10.99.0.1', hasGateway: true, isExcludedRoute: false,
    source: 'managed' }];
  const r2 = v.validateRouteEntries(noDefault, iface);
  check('T2 missing isDefaultRoute -> fail-closed', r2.ok === false, JSON.stringify(r2));
  check('T2 marker index/source/field/kind',
    deepEq(r2.violations[0],
      { index: 0, source: 'managed', field: 'isDefaultRoute', kind: 'missing' }),
    JSON.stringify(r2.violations));
  const baseNoDefault = [{ destination: '10.20.0.0', prefixLength: 16,
    gateway: '10.99.0.1', hasGateway: true, isExcludedRoute: false }];
  const r2b = v.validateRouteEntries(baseNoDefault, iface);
  check('T2 untagged entry classifies source=base',
    r2b.ok === false && r2b.violations[0].source === 'base', JSON.stringify(r2b));

  // T3: prefixLength NaN / Infinity / string / null
  const r3nan = v.validateRouteEntries(
    [{ ...plain, prefixLength: NaN }], iface);
  check('T3 prefixLength NaN -> kind=nan',
    r3nan.ok === false && r3nan.violations[0].field === 'prefixLength' &&
    r3nan.violations[0].kind === 'nan', JSON.stringify(r3nan));
  const r3inf = v.validateRouteEntries(
    [{ ...plain, prefixLength: Infinity }], iface);
  check('T3 prefixLength Infinity -> kind=range',
    r3inf.violations[0].kind === 'range', JSON.stringify(r3inf));
  const r3str = v.validateRouteEntries(
    [{ ...plain, prefixLength: '24' }], iface);
  check('T3 prefixLength string -> kind=type',
    r3str.violations[0].kind === 'type', JSON.stringify(r3str));
  const r3null = v.validateRouteEntries(
    [{ ...plain, prefixLength: null }], iface);
  check('T3 prefixLength null -> kind=missing',
    r3null.violations[0].kind === 'missing', JSON.stringify(r3null));

  // T4: gateway missing / wrong type / empty
  const r4 = v.validateRouteEntries([{ ...plain, gateway: undefined }], iface);
  check('T4 gateway missing -> kind=missing',
    r4.ok === false && r4.violations[0].field === 'gateway' &&
    r4.violations[0].kind === 'missing', JSON.stringify(r4));
  const r4t = v.validateRouteEntries([{ ...plain, gateway: 5 }], iface);
  check('T4 gateway non-string -> kind=type',
    r4t.violations[0].field === 'gateway' && r4t.violations[0].kind === 'type',
    JSON.stringify(r4t));
  const r4e = v.validateRouteEntries([{ ...plain, gateway: '' }], iface);
  check('T4 gateway empty string -> kind=range',
    r4e.violations[0].kind === 'range', JSON.stringify(r4e));

  // T5: family, when present, must be 1 or 2
  const r5 = v.validateRouteEntries([{ ...plain, family: 3 }], iface);
  check('T5 family=3 -> kind=range',
    r5.ok === false && r5.violations[0].field === 'family' &&
    r5.violations[0].kind === 'range', JSON.stringify(r5));
  const r5t = v.validateRouteEntries([{ ...plain, family: '1' }], iface);
  check('T5 family string -> kind=type',
    r5t.violations[0].field === 'family' && r5t.violations[0].kind === 'type',
    JSON.stringify(r5t));
  const r5ok = v.validateRouteEntries([{ ...plain, family: 2 }], iface);
  check('T5 family 1|2 accepted, absent accepted',
    r5ok.ok === true && v.validateRouteEntries([plain], iface).ok === true,
    JSON.stringify(r5ok));

  // T5-V6 (rule-change: IPv6 overlay S3): the truth-log row renders the
  // EXPLICIT `family` when the entry carries one, and the historical
  // "destination contains ':'" rule only as the fallback for entries without
  // it. The explicit value wins even when the text would say otherwise — the
  // row must describe the SAME family the platform mapper used.
  const explicitFamilyRow = v.formatRouteTable('req-1', iface,
    [{ destination: 'fd2a:85e7:f05b:9218::', prefixLength: 64,
      gateway: 'fd2a:85e7:f05b:9218::2', hasGateway: true, isDefaultRoute: false,
      isExcludedRoute: false, family: 1 }], 0)[1];
  const fallbackFamilyRow = v.formatRouteTable('req-1', iface,
    [{ destination: 'fd2a:85e7:f05b:9218::', prefixLength: 64,
      gateway: 'fd2a:85e7:f05b:9218::2', hasGateway: true, isDefaultRoute: false,
      isExcludedRoute: false }], 0)[1];
  check('T5-V6 (rule-change: IPv6 overlay S3) explicit family wins, ' +
    "':' inference stays the fallback",
    explicitFamilyRow.indexOf('|family=1|') > 0 &&
    fallbackFamilyRow.indexOf('|family=2|') > 0,
    explicitFamilyRow + '\n' + fallbackFamilyRow);

  // T6: mixed valid + violating -> WHOLE config fails (no silent skip)
  const mixed = [plain, { destination: '10.60.0.0', prefixLength: 24,
    gateway: '10.99.0.1', hasGateway: true, isExcludedRoute: false,
    source: 'managed' }];
  const r6 = v.validateRouteEntries(mixed, iface);
  check('T6 mixed config fails as a whole (ok=false)',
    r6.ok === false, JSON.stringify(r6));
  check('T6 violation points at the offending entry only',
    r6.violations.length === 1 && r6.violations[0].index === 1 &&
    r6.violations[0].field === 'isDefaultRoute' && r6.violations[0].kind === 'missing',
    JSON.stringify(r6.violations));
  check('T6 entries untouched (no drop/repair of the invalid one)',
    mixed.length === 2 && JSON.stringify(mixed[1]).indexOf('isDefaultRoute') === -1,
    JSON.stringify(mixed));

  // extras: optional isExcludedRoute + required destination + config interface
  const rOpt = v.validateRouteEntries([{ ...plain, isExcludedRoute: undefined }], iface);
  check('optional isExcludedRoute absent accepted',
    rOpt.ok === true, JSON.stringify(rOpt));
  const rOptBad = v.validateRouteEntries([{ ...plain, isExcludedRoute: 'yes' }], iface);
  check('optional isExcludedRoute non-boolean -> type',
    rOptBad.violations[0].field === 'isExcludedRoute' &&
    rOptBad.violations[0].kind === 'type', JSON.stringify(rOptBad));
  const rDest = v.validateRouteEntries([{ ...plain, destination: '' }], iface);
  check('empty destination -> range',
    rDest.violations[0].field === 'destination' && rDest.violations[0].kind === 'range',
    JSON.stringify(rDest));
  const rIface = v.validateRouteEntries([plain], '');
  check('empty interface name -> config-level violation index=-1',
    rIface.ok === false && deepEq(rIface.violations[0],
      { index: -1, source: 'config', field: 'interface', kind: 'range' }),
    JSON.stringify(rIface));

  // T7: truth-log completeness + raw-truth rendering + exact marker shape
  const t7Entries = [
    { ...def }, { ...lan },
    { destination: '172.16.10.0', prefixLength: NaN, gateway: '10.99.0.1',
      hasGateway: true, isExcludedRoute: false, source: 'managed' }
  ];
  const lines: string[] = v.formatRouteTable('req-1', iface, t7Entries, 0);
  check('T7 header line shape',
    lines.length === 4 && lines[0] === 'VPN_ROUTE_TABLE|requestId=req-1|count=3|excluded=1',
    JSON.stringify(lines));
  const all = lines.join('\n');
  check('T7 every entry line carries all documented fields',
    lines.slice(1).every((l: string): boolean =>
      l.indexOf('VPN_ROUTE_ENTRY|requestId=req-1|') === 0 &&
      l.indexOf('|index=') > 0 && l.indexOf('|source=') > 0 &&
      l.indexOf('|interface=vpn-tun|') > 0 && l.indexOf('|dest=') > 0 &&
      l.indexOf('|prefix=') > 0 && l.indexOf('|family=') > 0 &&
      l.indexOf('|isDefaultRoute=') > 0 && l.indexOf('|isExcludedRoute=') > 0 &&
      l.indexOf('|hasGateway=') > 0),
    all);
  check('T7 raw truth stays visible (NaN/undefined not defaulted)',
    lines[3].indexOf('|prefix=NaN|') > 0 &&
    lines[3].indexOf('|isDefaultRoute=undefined|') > 0, lines[3]);
  check('T7 source classes rendered',
    lines[1].indexOf('|source=default|') > 0 &&
    lines[2].indexOf('|source=exclusion|') > 0 &&
    lines[3].indexOf('|source=managed|') > 0, all);
  check('T7 absent isExcludedRoute renders effective false',
    lines[1].indexOf('|isExcludedRoute=false|') > 0 &&
    lines[3].indexOf('|isExcludedRoute=false|') > 0, all);
  const dirty = v.formatRouteTable('req|2', 'vpn|tun',
    [{ ...plain, destination: '10.0.0.0|faked=1' }], 0);
  check('T7 pipe sanitization (no log-format injection)',
    dirty[0].indexOf('requestId=req/2') > 0 &&
    dirty[1].indexOf('|dest=10.0.0.0/faked=1|') > 0 &&
    dirty[1].indexOf('|interface=vpn/tun|') > 0, JSON.stringify(dirty));
  check('T7 violation marker exact shape',
    v.formatRouteViolation('req-1',
      { index: 2, source: 'managed', field: 'prefixLength', kind: 'nan' }) ===
    'VPN_ROUTE_ENTRY_INVALID|requestId=req-1|index=2|source=managed|' +
    'field=prefixLength|kind=nan');

  // T8: N2-H I3a (preregistration §2.1 C2 (1)/(2)/(2a), v3.1 R-1) — the
  // per-generation marker and the gen-stamped route rows. The marker's counts
  // are the JUDGE's row-count basis, so they must be computed from the very
  // list the rows are rendered from: routes=<r> (row count), exclusions=<m>
  // (rendered isExcludedRoute=="true" rows), and every row carries the SAME
  // gen as the marker.
  check('T8 kind tokens are the two frozen values',
    v.EXCLUSION_GENERATION_INITIAL === 'initial' &&
    v.EXCLUSION_GENERATION_RECREATE === 'recreate');
  const t8Entries = [
    { ...def }, { ...lan },
    { destination: '203.0.113.7', prefixLength: 32, gateway: '10.99.0.1',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: true }
  ];
  const genLine = v.formatExclusionGeneration('req-1', 0,
    v.EXCLUSION_GENERATION_INITIAL, t8Entries, 0);
  check('T8 generation line literal (requestId/gen/kind/exclusions/wgPeerEndpoints/routes)',
    genLine === 'VPN_EXCLUSION_GENERATION|requestId=req-1|gen=0|kind=initial|' +
    'exclusions=2|wgPeerEndpoints=0|routes=3', genLine);
  const gen0 = v.formatRouteTable('req-1', iface, t8Entries, 0);
  const rows0: string[] = gen0.slice(1);
  const fieldOf = (line: string, key: string): string => {
    const hit = line.split('|').find((f: string): boolean => f.indexOf(key + '=') === 0);
    return hit === undefined ? '' : hit.slice(key.length + 1);
  };
  check('T8 row count is exactly the announced routes=',
    rows0.length === 3 &&
    String(rows0.length) === fieldOf(genLine, 'routes'), JSON.stringify(rows0));
  check('T8 index is unique and covers 0..r-1 contiguously',
    JSON.stringify(rows0.map((l: string): string => fieldOf(l, 'index'))) ===
    JSON.stringify(['0', '1', '2']), JSON.stringify(rows0));
  check('T8 excluded row count is exactly the announced exclusions=',
    rows0.filter((l: string): boolean =>
      fieldOf(l, 'isExcludedRoute') === 'true').length === 2 &&
    String(rows0.filter((l: string): boolean =>
      fieldOf(l, 'isExcludedRoute') === 'true').length) === fieldOf(genLine, 'exclusions'),
    JSON.stringify(rows0));
  check('T8 every row carries the SAME gen as the generation line',
    rows0.every((l: string): boolean => fieldOf(l, 'gen') === fieldOf(genLine, 'gen')) &&
    rows0.every((l: string): boolean => l.endsWith('|gen=0')), JSON.stringify(rows0));
  check('T8 the appended gen= is the LAST field (pre-I3a shape stays a prefix)',
    rows0[0].indexOf('VPN_ROUTE_ENTRY|requestId=req-1|index=0|source=') === 0 &&
    rows0[0].indexOf('|hasGateway=true|gen=0') > 0, rows0[0]);
  // a SECOND generation announces its own gen and stamps its own rows (the
  // monotonic +1 sequence itself is driven on the REAL extension class by
  // run-exclusion-generation.mts, which owns the counter)
  const genLine1 = v.formatExclusionGeneration('req-1', 1,
    v.EXCLUSION_GENERATION_RECREATE, [t8Entries[0]], 2);
  const rows1: string[] = v.formatRouteTable('req-1', iface, [t8Entries[0]], 1).slice(1);
  check('T8 a later generation is self-consistent (gen=1, kind=recreate, r=1, m=0)',
    genLine1 === 'VPN_EXCLUSION_GENERATION|requestId=req-1|gen=1|kind=recreate|' +
    'exclusions=0|wgPeerEndpoints=2|routes=1' &&
    rows1.length === 1 && rows1[0].endsWith('|gen=1'), genLine1 + '\n' + rows1.join('\n'));
  // the header's excluded= count uses the SAME predicate as the marker (the
  // rendered literal), so a truthy-but-not-"true" value cannot split them
  const oddExcluded: string[] = v.formatRouteTable('req-1', iface,
    [{ ...plain, isExcludedRoute: 'yes' }], 0);
  check('T8 table header and marker share one excluded-count predicate',
    oddExcluded[0].endsWith('|excluded=0') &&
    v.formatExclusionGeneration('req-1', 0, v.EXCLUSION_GENERATION_INITIAL,
      [{ ...plain, isExcludedRoute: 'yes' }], 0).indexOf('|exclusions=0|') > 0,
    JSON.stringify(oddExcluded));

  // =============== Part B: real mapper pipeline over real siblings =========
  const dirB = fixtureDir('nb-vpnconfig-mapper-');
  stage(dirB, 'NetBirdVpnConfig');
  stage(dirB, 'NetBirdEndpointExclusion');
  // linker plumbing (see exclusion-dep.stub.ts + route-check-hooks.mjs):
  // re-exports the real fixture + shims the erased interface name.
  writeFileSync(join(dirB, 'NetBirdEndpointExclusion.dep.ts'),
    readFileSync(join(HERE, 'exclusion-dep.stub.ts')));
  const cfg = await import(pathToFileURL(join(dirB, 'NetBirdVpnConfig.ts')).href);

  // T1 (mapper): valid snapshot -> platform VpnConfig byte-identical baseline
  const derived32 = { destination: '203.0.113.7', prefixLength: 32,
    gateway: '10.99.0.1', hasGateway: true, isDefaultRoute: false,
    isExcludedRoute: true };
  const base = cfg.withEndpointExclusions(cfg.loadVpnTunnelConfig(), [derived32]);
  const snapshot = JSON.parse('{"available":true,"serial":7,"address":"10.99.0.1",' +
    '"address_prefix_len":32,"routes":[' +
    '{"network":"172.16.0.0/12","is_default":false},' +
    '{"network":"0.0.0.0/0","is_default":true}],' +
    '"dns":{"service_enable":true,"servers":[{"ip":"8.8.8.8","port":53}]}}') as never;
  const merged = cfg.applyNetworkConfig(base, snapshot);
  check('T1 merged route list matches baseline (managed tagged, exclusions kept)',
    deepEq(merged.routes, [
      { destination: '172.16.0.0', prefixLength: 12, gateway: '10.99.0.1',
        hasGateway: true, isDefaultRoute: false, isExcludedRoute: false,
        source: 'managed' },
      { destination: '0.0.0.0', prefixLength: 0, gateway: '10.99.0.1',
        hasGateway: true, isDefaultRoute: true, isExcludedRoute: false,
        source: 'managed' },
      { destination: '203.0.113.7', prefixLength: 32, gateway: '10.99.0.1',
        hasGateway: true, isDefaultRoute: false, isExcludedRoute: true }
    ]), JSON.stringify(merged.routes));
  const platform = cfg.buildPlatformVpnConfig(merged);
  const expectedPlatform =
    '{"addresses":[{"address":{"address":"10.99.0.1","family":1},"prefixLength":32}],' +
    '"routes":[' +
    '{"interface":"vpn-tun","destination":{"address":{"address":"172.16.0.0","family":1},' +
    '"prefixLength":12},"gateway":{"address":"10.99.0.1","family":1},' +
    '"hasGateway":true,"isDefaultRoute":false},' +
    '{"interface":"vpn-tun","destination":{"address":{"address":"0.0.0.0","family":1},' +
    '"prefixLength":0},"gateway":{"address":"10.99.0.1","family":1},' +
    '"hasGateway":true,"isDefaultRoute":true},' +
    '{"interface":"vpn-tun","destination":{"address":{"address":"203.0.113.7","family":1},' +
    '"prefixLength":32},"gateway":{"address":"10.99.0.1","family":1},' +
    '"hasGateway":true,"isDefaultRoute":false,"isExcludedRoute":true}],' +
    '"dnsAddresses":["8.8.8.8"],"mtu":1280}';
  check('T1 platform VpnConfig byte-identical to baseline',
    JSON.stringify(platform) === expectedPlatform, JSON.stringify(platform));
  check('T1 provenance tag never leaks into platform routes',
    platform.routes.every((r: Record<string, unknown>): boolean =>
      !('source' in r) && Object.keys(r).length === (r['isExcludedRoute'] !== undefined ? 6 : 5)),
    JSON.stringify(platform.routes.map((r: Record<string, unknown>): string[] =>
      Object.keys(r))));
  check('T1 (rule-change: IPv6 overlay S3) off state carries NO v6 key at all',
    !('isIPv6Accepted' in platform) && !('isIPv4Accepted' in platform) &&
    platform.addresses.length === 1,
    JSON.stringify(platform));

  // ---- T1-V6 (rule-change: IPv6 overlay S3 §3.5.2): dual-stack sample ------
  // The ORIGINAL v4-only byte assertions above are kept untouched; this is a
  // NEW sample. The old IPv6 endpoint exclusion coexists with the overlay and
  // must keep its original gateway AND its original (family 1) gateway family.
  // Every OVERLAY v6 route carries an in-/64 NON-LOCAL next hop with family 2
  // (fix: netmanager passes gateway.address as the next hop and the kernel
  // rejects local/`::` gateways — 2026-12-04; `::/0` and `0.0.0.0/0` still
  // share ONE gate). `isIPv4Accepted` is declared together with
  // `isIPv6Accepted` (fix: ParseAddrRouteParams overwrites isAcceptIPv4_).
  const v6Exclusion = { destination: '2001:db8::7', prefixLength: 128,
    gateway: '10.99.0.1', hasGateway: true, isDefaultRoute: false,
    isExcludedRoute: true };
  const baseV6 = cfg.withEndpointExclusions(cfg.loadVpnTunnelConfig(), [v6Exclusion]);
  const snapshotV6 = JSON.parse('{"available":true,"serial":8,' +
    '"address":"10.99.0.1","address_prefix_len":32,' +
    '"address_v6":"fd2a:85e7:f05b:9218::2","address_v6_prefix_len":64,' +
    '"own_v6_cidr":"fd2a:85e7:f05b:9218::/64","v6_gen":5,' +
    '"routes":[' +
    '{"network":"172.16.0.0/12","is_default":false,"family":1},' +
    '{"network":"fd2a:85e7:f05b:9218::/64","is_default":false,"family":2},' +
    '{"network":"0.0.0.0/0","is_default":true,"family":1},' +
    '{"network":"::/0","is_default":true,"family":2}],' +
    '"dns":{"service_enable":true,"servers":[{"ip":"8.8.8.8","port":53}]},' +
    '"default_route":{"allowed":true,"reason":"default-route-allowed:test"}}') as never;
  const mergedV6 = cfg.applyNetworkConfig(baseV6, snapshotV6);
  check('T1-V6 snapshot v6 tail fields reach the tunnel config verbatim',
    mergedV6.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    mergedV6.tunnelPrefixLengthV6 === 64 &&
    mergedV6.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' &&
    mergedV6.v6Gen === 5, JSON.stringify(mergedV6));
  const v6OverlayOf = (routes: Record<string, unknown>[], destination: string,
    prefixLength: number): Record<string, unknown> | undefined =>
    routes.find((r: Record<string, unknown>): boolean =>
      r['destination'] === destination && r['prefixLength'] === prefixLength &&
      r['isExcludedRoute'] !== true);
  const platformRouteOf = (routes: Record<string, unknown>[], address: string,
    prefixLength: number): Record<string, unknown> | undefined =>
    routes.find((r: Record<string, unknown>): boolean => {
      const dest = r['destination'] as Record<string, unknown>;
      const addr = dest['address'] as Record<string, unknown>;
      return addr['address'] === address && dest['prefixLength'] === prefixLength;
    });
  const mergedOverlayRoute = v6OverlayOf(mergedV6.routes as Record<string, unknown>[],
    'fd2a:85e7:f05b:9218::', 64);
  check('T1-V6 (rule-change: IPv6 overlay S3) v6 OVERLAY route maps gateway to the v6 tunnel address',
    mergedOverlayRoute !== undefined && mergedOverlayRoute['family'] === 2 &&
    mergedOverlayRoute['gateway'] === 'fd2a:85e7:f05b:9218::2',
    JSON.stringify(mergedV6.routes));
  const mergedExclRoute = (mergedV6.routes as Record<string, unknown>[]).find(
    (r: Record<string, unknown>): boolean => r['destination'] === '2001:db8::7');
  check('T1-V6 v6 EXCLUSION keeps its original gateway and does not gain a family',
    mergedExclRoute !== undefined && mergedExclRoute['gateway'] === '10.99.0.1' &&
    mergedExclRoute['family'] === undefined &&
    mergedExclRoute['isExcludedRoute'] === true, JSON.stringify(mergedV6.routes));
  const gateHeldV6 = cfg.gateDefaultRoutes(mergedV6, false);
  const heldDest = (routes: Record<string, unknown>[], dest: string, prefix: number): boolean =>
    routes.some((r: Record<string, unknown>): boolean =>
      r['destination'] === dest && r['prefixLength'] === prefix);
  check('T1-V6 (rule-change: IPv6 overlay S3) ::/0 and 0.0.0.0/0 are held TOGETHER',
    !heldDest(gateHeldV6.routes as Record<string, unknown>[], '0.0.0.0', 0) &&
    !heldDest(gateHeldV6.routes as Record<string, unknown>[], '::', 0) &&
    (gateHeldV6.routes as Record<string, unknown>[]).every(
      (r: Record<string, unknown>): boolean => r['isDefaultRoute'] !== true),
    JSON.stringify(gateHeldV6.routes));
  const gateAllowedV6 = cfg.gateDefaultRoutes(mergedV6, true);
  check('T1-V6 (rule-change: IPv6 overlay S3) both defaults pass the SAME gate together',
    heldDest(gateAllowedV6.routes as Record<string, unknown>[], '0.0.0.0', 0) &&
    heldDest(gateAllowedV6.routes as Record<string, unknown>[], '::', 0),
    JSON.stringify(gateAllowedV6.routes));
  const platformV6 = cfg.buildPlatformVpnConfig(mergedV6);
  check('T1-V6 (fix: netmanager passes gateway as next-hop; kernel rejects local/:: gateway ' +
    '2026-12-04) dual-stack platform: 2 addresses, family 2, BOTH accept flags',
    platformV6.addresses.length === 2 &&
    (platformV6.addresses[1] as Record<string, unknown>)['prefixLength'] === 64 &&
    (((platformV6.addresses[1] as Record<string, unknown>)['address'] as
      Record<string, unknown>)['address']) === 'fd2a:85e7:f05b:9218::2' &&
    (((platformV6.addresses[1] as Record<string, unknown>)['address'] as
      Record<string, unknown>)['family']) === 2 &&
    platformV6.isIPv6Accepted === true && platformV6.isIPv4Accepted === true,
    JSON.stringify(platformV6));
  const platformV6Routes = platformV6.routes as Record<string, unknown>[];
  const platformOverlay = platformRouteOf(platformV6Routes, 'fd2a:85e7:f05b:9218::', 64);
  check('T1-V6 (fix: netmanager passes gateway as next-hop; kernel rejects local/:: gateway ' +
    '2026-12-04) platform v6 overlay route: dest family 2, next hop is the in-/64 non-local ::1',
    platformOverlay !== undefined &&
    ((platformOverlay['destination'] as Record<string, unknown>)['address'] as
      Record<string, unknown>)['family'] === 2 &&
    platformOverlay['hasGateway'] === true &&
    ((platformOverlay['gateway'] as Record<string, unknown>)['address']) ===
    'fd2a:85e7:f05b:9218::1' &&
    ((platformOverlay['gateway'] as Record<string, unknown>)['family']) === 2,
    JSON.stringify(platformV6Routes));
  const platformExcl = platformV6Routes.find((r: Record<string, unknown>): boolean =>
    ((r['destination'] as Record<string, unknown>)['address'] as
      Record<string, unknown>)['address'] === '2001:db8::7');
  check('T1-V6 (rule-change: IPv6 overlay S3) platform v6 EXCLUSION: dest family 2, gateway unchanged family 1',
    platformExcl !== undefined && platformExcl['isExcludedRoute'] === true &&
    platformExcl['hasGateway'] === true &&
    ((platformExcl['destination'] as Record<string, unknown>)['address'] as
      Record<string, unknown>)['family'] === 2 &&
    ((platformExcl['gateway'] as Record<string, unknown>)['address']) === '10.99.0.1' &&
    ((platformExcl['gateway'] as Record<string, unknown>)['family']) === 1,
    JSON.stringify(platformExcl));
  const platformV4 = platformRouteOf(platformV6Routes, '172.16.0.0', 12);
  check('T1-V6 the v4 platform route is UNCHANGED',
    platformV4 !== undefined && platformV4['hasGateway'] === true &&
    ((platformV4['gateway'] as Record<string, unknown>)['address']) === '10.99.0.1' &&
    ((platformV4['gateway'] as Record<string, unknown>)['family']) === 1 &&
    ((platformV4['destination'] as Record<string, unknown>)['address'] as
      Record<string, unknown>)['family'] === 1,
    JSON.stringify(platformV4));
  check('T1-V6 (rule-change: IPv6 overlay S3) platform 0.0.0.0/0 stays family 1, ::/0 is family 2',
    platformV6Routes.some((r: Record<string, unknown>): boolean =>
      ((r['destination'] as Record<string, unknown>)['address'] as
        Record<string, unknown>)['address'] === '0.0.0.0' &&
      ((r['destination'] as Record<string, unknown>)['address'] as
        Record<string, unknown>)['family'] === 1 && r['isDefaultRoute'] === true) &&
    platformV6Routes.some((r: Record<string, unknown>): boolean =>
      ((r['destination'] as Record<string, unknown>)['address'] as
        Record<string, unknown>)['address'] === '::' &&
      ((r['destination'] as Record<string, unknown>)['address'] as
        Record<string, unknown>)['family'] === 2 && r['isDefaultRoute'] === true),
    JSON.stringify(platformV6Routes));
  // The v6 tunnel-subnet route is derived from `own_v6_cidr` when the map does
  // not already carry it: one family-2 entry, gateway = the v6 tunnel address.
  const mapNoV6Route = cfg.applyNetworkConfig(baseV6,
    JSON.parse('{"available":true,"serial":9,"address":"10.99.0.1",' +
      '"address_prefix_len":32,"address_v6":"fd2a:85e7:f05b:9218::2",' +
      '"address_v6_prefix_len":64,' +
      '"own_v6_cidr":"fd2a:85e7:f05b:9218::/64","v6_gen":5,' +
      '"routes":[{"network":"172.16.0.0/12","is_default":false,"family":1}]}') as never);
  const graftV6 = cfg.withTunnelSubnetRoute(mapNoV6Route);
  check('T1-V6 (rule-change: IPv6 overlay S3) own_v6_cidr yields the v6 tunnel-subnet route',
    graftV6.added === true && graftV6.network === 'fd2a:85e7:f05b:9218::' &&
    graftV6.reason === 'none' &&
    v6OverlayOf(graftV6.config.routes as Record<string, unknown>[],
      'fd2a:85e7:f05b:9218::', 64) !== undefined,
    JSON.stringify(graftV6));
  const graftV6Platform = cfg.buildPlatformVpnConfig(graftV6.config);
  const graftRoute = platformRouteOf(graftV6Platform.routes as Record<string, unknown>[],
    'fd2a:85e7:f05b:9218::', 64);
  check('T1-V6 (fix: netmanager passes gateway as next-hop; kernel rejects local/:: gateway ' +
    '2026-12-04) the grafted v6 route next hop is the in-/64 non-local ::1',
    graftRoute !== undefined &&
    ((graftRoute['destination'] as Record<string, unknown>)['address'] as
      Record<string, unknown>)['family'] === 2 &&
    graftRoute['hasGateway'] === true &&
    ((graftRoute['gateway'] as Record<string, unknown>)['address']) ===
    'fd2a:85e7:f05b:9218::1' &&
    ((graftRoute['gateway'] as Record<string, unknown>)['family']) === 2,
    JSON.stringify(graftRoute));

  // ---- T-MTU: upstream MTU alignment (2026-10-12) -------------------------
  // The template default is the OFFICIAL client's `iface.DefaultMTU = 1280`
  // (client/iface/iface.go:29) — the Android app's VpnService builder value —
  // and the announced `PeerConfig.mtu` (snapshot tail field, upstream
  // `selectMTU`'s peer input, client/internal/connect.go:740) replaces it when
  // it is usable. The platform accepts [576,1500] on VpnConfig.mtu; a value
  // outside it is never handed to the platform (device-verified create-401).
  check('T-MTU: the template default is upstream iface.DefaultMTU 1280',
    cfg.DEFAULT_TUNNEL_MTU === 1280 && base.mtu === 1280 &&
    cfg.TUNNEL_MTU_MIN === 576 && cfg.TUNNEL_MTU_MAX === 1500,
    String(base.mtu));
  const withAnnouncedMtu = (mtu: unknown): Record<string, unknown> =>
    cfg.applyNetworkConfig(base, JSON.parse('{"available":true,"serial":21,' +
      '"routes":[{"network":"172.16.0.0/12","is_default":false}],"mtu":' +
      JSON.stringify(mtu) + '}'));
  check('T-MTU: a usable announced MTU replaces the default',
    withAnnouncedMtu(1380).mtu === 1380 && withAnnouncedMtu(576).mtu === 576 &&
    withAnnouncedMtu(1500).mtu === 1500,
    JSON.stringify([withAnnouncedMtu(1380).mtu, withAnnouncedMtu(576).mtu,
      withAnnouncedMtu(1500).mtu]));
  check('T-MTU: an out-of-envelope or malformed announcement keeps the default',
    withAnnouncedMtu(1501).mtu === 1280 && withAnnouncedMtu(575).mtu === 1280 &&
    withAnnouncedMtu(8192).mtu === 1280 && withAnnouncedMtu(-1).mtu === 1280 &&
    withAnnouncedMtu(0).mtu === 1280 && withAnnouncedMtu(null).mtu === 1280 &&
    withAnnouncedMtu('1380').mtu === 1280 && withAnnouncedMtu(1380.5).mtu === 1280,
    JSON.stringify([withAnnouncedMtu(1501).mtu, withAnnouncedMtu(575).mtu,
      withAnnouncedMtu('1380').mtu, withAnnouncedMtu(1380.5).mtu]));
  check('T-MTU: a snapshot without the field keeps the default (no-network-map leg)',
    cfg.applyNetworkConfig(base, JSON.parse('{"available":false}')).mtu === 1280 &&
    merged.mtu === 1280, JSON.stringify([merged.mtu]));
  check('T-MTU: the selected MTU reaches the platform VpnConfig unchanged',
    cfg.buildPlatformVpnConfig(withAnnouncedMtu(1380)).mtu === 1380 &&
    cfg.buildPlatformVpnConfig(base).mtu === 1280);
  // T-MTU-SOURCE (2026-10-13 device report §D): the PROVENANCE of the effective
  // MTU, in the tokens the extension persists (`VPN_TUNNEL_MTU|…|source=`).
  // `tunnelMtuSource` reads the same `selectTunnelMtu` answer, so the token can
  // never describe an MTU other than the one in force; an announcement equal to
  // the base default reads `default` (documented: the value in force is the
  // default value either way).
  check('T-MTU-SOURCE: an announced MTU is attributed to the network map',
    cfg.tunnelMtuSource(1280, 1380) === 'network-map' &&
    cfg.tunnelMtuSource(1280, 576) === 'network-map' &&
    cfg.tunnelMtuSource(1280, 1500) === 'network-map' &&
    cfg.tunnelMtuSource(1400, 1380) === 'network-map' &&
    cfg.TUNNEL_MTU_SOURCE_NETWORK_MAP === 'network-map',
    String(cfg.tunnelMtuSource(1280, 1380)));
  check('T-MTU-SOURCE: absent / malformed / out-of-envelope stays the default',
    cfg.tunnelMtuSource(1280, null) === 'default' &&
    cfg.tunnelMtuSource(1280, undefined) === 'default' &&
    cfg.tunnelMtuSource(1280, 1501) === 'default' &&
    cfg.tunnelMtuSource(1280, 575) === 'default' &&
    cfg.tunnelMtuSource(1280, 8192) === 'default' &&
    cfg.tunnelMtuSource(1280, -1) === 'default' &&
    cfg.tunnelMtuSource(1280, 0) === 'default' &&
    cfg.tunnelMtuSource(1280, '1380' as never) === 'default' &&
    cfg.tunnelMtuSource(1280, 1380.5) === 'default' &&
    cfg.tunnelMtuSource(1280, 1280) === 'default' &&
    cfg.TUNNEL_MTU_SOURCE_DEFAULT === 'default',
    String(cfg.tunnelMtuSource(1280, 1501)));
  check('T-MTU-SOURCE: the token always agrees with the effective MTU',
    [null, undefined, 0, 575, 576, 1280, 1380, 1500, 1501, 8192, -1, 1380.5]
      .every((m: number | null | undefined): boolean => {
        const source: string = cfg.tunnelMtuSource(1280, m);
        const effective: number = cfg.selectTunnelMtu(1280, m);
        return source === 'network-map'
          ? effective !== 1280 && effective === m
          : effective === 1280;
      }));

  // T2/T3 end-to-end: core snapshot JSON passthrough -> validator verdict
  const snapMissing = JSON.parse('{"available":true,"address":"10.99.0.1",' +
    '"address_prefix_len":32,"routes":[{"network":"172.16.10.0/24"}],"dns":null}') as never;
  const mergedMissing = cfg.applyNetworkConfig(base, snapMissing);
  const vMissing = v.validateRouteEntries(mergedMissing.routes, mergedMissing.interfaceName);
  check('T2 end-to-end: snapshot without is_default -> isDefaultRoute missing, fail-closed',
    vMissing.ok === false && deepEq(vMissing.violations,
      [{ index: 0, source: 'managed', field: 'isDefaultRoute', kind: 'missing' }]),
    JSON.stringify(vMissing));
  const snapBadPrefix = JSON.parse('{"available":true,"routes":' +
    '[{"network":"10.9.9.0/xyz","is_default":false}]}') as never;
  const mergedBad = cfg.applyNetworkConfig(base, snapBadPrefix);
  const vBad = v.validateRouteEntries(mergedBad.routes, mergedBad.interfaceName);
  check('T3 end-to-end: non-numeric prefix segment -> prefixLength NaN, kind=nan',
    vBad.ok === false && vBad.violations.length === 1 &&
    vBad.violations[0].field === 'prefixLength' && vBad.violations[0].kind === 'nan',
    JSON.stringify(vBad));

  // T6 end-to-end: valid + violating in ONE snapshot -> whole config rejected
  const snapMixed = JSON.parse('{"available":true,"routes":[' +
    '{"network":"10.50.0.0/16","is_default":false},' +
    '{"network":"10.60.0.0/24"}]}') as never;
  const mergedMixed = cfg.applyNetworkConfig(base, snapMixed);
  const vMixed = v.validateRouteEntries(mergedMixed.routes, mergedMixed.interfaceName);
  check('T6 end-to-end: mixed snapshot fails whole config (ok=false)',
    vMixed.ok === false && vMixed.violations.length === 1 &&
    vMixed.violations[0].index === 1, JSON.stringify(vMixed));
  check('T6 end-to-end: no entry silently skipped (list kept intact for the dump)',
    mergedMixed.routes.length === 3 &&
    mergedMixed.routes[0].destination === '10.50.0.0' &&
    mergedMixed.routes[1].destination === '10.60.0.0',
    JSON.stringify(mergedMixed.routes));

  // fallback path unchanged: no snapshot -> base EXCLUDED entries kept
  // verbatim (existing behavior: managed list empty leaves only the base
  // isExcludedRoute entries — diagnosis §6-3), everything untagged.
  const base2 = cfg.withEndpointExclusions(cfg.loadVpnTunnelConfig(), [derived32]);
  const mergedFallback = cfg.applyNetworkConfig(base2,
    JSON.parse('{"available":false}') as never);
  check('fallback keeps base exclusion entries verbatim (same object references)',
    mergedFallback.routes.length === 1 &&
    mergedFallback.routes[0] === base2.routes[2],
    JSON.stringify(mergedFallback.routes));
  check('fallback classification exclusion',
    v.routeEntrySource(mergedFallback.routes[0]) === 'exclusion',
    JSON.stringify(mergedFallback.routes));
  const gated = cfg.gateDefaultRoutes(merged, false);
  check('gateDefaultRoutes strips only isDefaultRoute entries; rest stays valid',
    gated.routes.length === 2 && v.validateRouteEntries(gated.routes, gated.interfaceName).ok === true,
    JSON.stringify(gated.routes));

  // ---- T9: route-disable fallback safety (2026-10-07) ---------------------
  // An EXPLICIT snapshot (net !== null) whose effective route list is EMPTY
  // must not resurrect the base template's 0.0.0.0/0. The base WITHOUT any
  // exclusion is the only shape that reaches the fallback (with an exclusion
  // grafted, the carried exclusion list is already non-empty).
  const routeDest = (r: Record<string, unknown>): string =>
    String(r['destination']) + '/' + String(r['prefixLength']);
  const hasDefault = (routes: unknown[]): boolean => routes.some(
    (r: unknown): boolean => (r as Record<string, unknown>)['isDefaultRoute'] === true);
  const baseNoExcl = cfg.loadVpnTunnelConfig();
  const baseNoExclBefore = JSON.stringify(baseNoExcl.routes);
  const mergedNoRoutes = cfg.applyNetworkConfig(baseNoExcl,
    JSON.parse('{"available":true,"serial":11,"routes":[]}') as never);
  check('T9 empty effective routes -> NO default route in the merged list',
    !hasDefault(mergedNoRoutes.routes) &&
    !mergedNoRoutes.routes.some((r: Record<string, unknown>): boolean =>
      routeDest(r) === '0.0.0.0/0'), JSON.stringify(mergedNoRoutes.routes));
  check('T9 empty effective routes -> base NON-default entry (tunnel subnet) preserved',
    deepEq(mergedNoRoutes.routes, [{
      destination: '10.99.0.0', prefixLength: 24, gateway: '10.99.0.1',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: false
    }]), JSON.stringify(mergedNoRoutes.routes));
  check('T9 the merged list is still valid for the fail-closed route gate',
    v.validateRouteEntries(mergedNoRoutes.routes, mergedNoRoutes.interfaceName).ok === true,
    JSON.stringify(v.validateRouteEntries(mergedNoRoutes.routes, mergedNoRoutes.interfaceName)));
  check('T9 base config NOT mutated (null-net caller still gets 0/0 verbatim)',
    JSON.stringify(baseNoExcl.routes) === baseNoExclBefore &&
    hasDefault(baseNoExcl.routes), JSON.stringify(baseNoExcl.routes));
  const mergedExclNoRoutes = cfg.applyNetworkConfig(base2,
    JSON.parse('{"available":true,"serial":12,"routes":[]}') as never);
  check('T9 empty effective routes WITH base exclusions -> no 0/0, exclusions kept verbatim',
    mergedExclNoRoutes.routes.length === 1 &&
    mergedExclNoRoutes.routes[0] === base2.routes[2] &&
    !hasDefault(mergedExclNoRoutes.routes), JSON.stringify(mergedExclNoRoutes.routes));
  const mergedNonEmpty = cfg.applyNetworkConfig(baseNoExcl,
    JSON.parse('{"available":true,"serial":13,"routes":[' +
      '{"network":"172.16.0.0/12","is_default":false}]}') as never);
  check('T9 non-empty snapshot keeps the normal managed list (no base 0/0 mixed in)',
    deepEq(mergedNonEmpty.routes, [{
      destination: '172.16.0.0', prefixLength: 12, gateway: '10.99.0.1',
      hasGateway: true, isDefaultRoute: false, isExcludedRoute: false, source: 'managed'
    }]), JSON.stringify(mergedNonEmpty.routes));
  // The later tunnel-subnet graft (NetBirdVpnExtensionAbility.injectTunnelSubnetRoute)
  // is INDEPENDENT of this fallback: on a /16 tunnel address it still adds
  // 100.108.0.0/16 after the route-disable fallback, and adds no default route.
  const base16 = { tunnelAddress: '100.108.144.165', tunnelPrefixLength: 16,
    interfaceName: 'vpn-tun', routes: baseNoExcl.routes, dnsServers: baseNoExcl.dnsServers,
    mtu: baseNoExcl.mtu, peerEndpoint: baseNoExcl.peerEndpoint };
  const merged16 = cfg.applyNetworkConfig(base16,
    JSON.parse('{"available":true,"serial":14,"routes":[]}') as never);
  const grafted16 = cfg.withTunnelSubnetRoute(merged16);
  check('T9 after the empty-routes fallback the tunnel-subnet graft still adds 100.108.0.0/16',
    grafted16.added === true && grafted16.network === '100.108.0.0' &&
    grafted16.reason === 'none' && !hasDefault(grafted16.config.routes) &&
    grafted16.config.routes.some((r: Record<string, unknown>): boolean =>
      routeDest(r) === '100.108.0.0/16' && r['isExcludedRoute'] === false),
    JSON.stringify(grafted16));
} catch (error) {
  failedCount++;
  console.log('FAIL harness — ' + (error as Error).message);
}

console.log('');
console.log(String(passed) + ' passed, ' + String(failedCount) + ' failed');
process.exit(failedCount === 0 ? 0 : 1);
