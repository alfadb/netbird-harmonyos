// SPDX-License-Identifier: AGPL-3.0-or-later
// S3 (IPv6 overlay) shell-side self-check (host-only, no device, no build).
// Design: docs/ipv6-overlay-design.md v3.1 §3.5 (ArkTS platform config) and
// §3.7 (independent, non-gate platform probe).
//
// Same principle as run-route-validation.mts / run-n2-evidence.mts: the REAL
// production modules are copied byte-for-byte into OS-temp fixtures (.ts) at
// run time — the code under test is the shipped code, never a hand-held mirror:
//   NetBirdVpnConfig        (mapper + the v6 tail fields / probe / v4 fallback)
//   NetBirdEndpointExclusion, NetBirdN2Evidence, NetBirdN2Ring
// (@ohos.* / libnetbird_core.so are short-circuited to stubs by
// route-check-hooks.mjs — the tested functions never touch them.)
//
// Coverage:
//   V1 off state: the template's platform VpnConfig is BYTE-IDENTICAL to the
//      pinned pre-S3 baseline (one address, no isIPv6Accepted, no v6 route).
//   V2 the dual-stack platform document: 2 addresses (second family 2), BOTH
//      isIPv6Accepted and isIPv4Accepted true (fix: netmanager's
//      ParseAddrRouteParams overwrites isAcceptIPv4_ with the last address'
//      family flag); every v6 OVERLAY route carries an in-/64 NON-LOCAL next
//      hop (`<network>::1`; `::2` when the tunnel address is `::1`) with family
//      2 and hasGateway true (fix: netmanager passes gateway.address as the
//      next hop and the kernel rejects local/`::` gateways); the v4 routes are
//      unchanged, and the v6 EXCLUSION keeps its original gateway/family 1 and
//      hasGateway true (H3③).
//   V3 the 5+2 whole-config rebuild points each PROPAGATE the four v6 tail
//      fields (applyNetworkConfig, withEndpointExclusions, gateDefaultRoutes,
//      withTunnelSubnetRoute, withCaptureRoute, withoutN2ExcludedRoutes,
//      withN2EvidenceRoutes) — one check per point so a single silent drop is
//      named.
//   V4 default-route pairing: ::/0 and 0.0.0.0/0 are held and released by the
//      SAME gate call.
//   V5 probe: withV6ProbeConfig adds the fdff::1/64 address + the ONE
//      independently recognisable fdff:ffff::/64 route, adds NO ::/0 and is
//      idempotent; the default (probe never applied) keeps V1's bytes.
//   V6 v4-only fallback source: withoutV6NetworkConfig(snapshot) applied
//      through the SAME mapper is byte-identical to the off-state fixture —
//      no v6 address, no v6 route, no v6 tail field survives.
//
// Run: node client/entry/selfcheck/run-v6-overlay.mts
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

function stage(dir: string, name: string): void {
  writeFileSync(join(dir, name + '.ts'), readFileSync(join(REAL_DIR, name + '.ets')));
}

try {
  const dir = mkdtempSync(join(tmpdir(), 'nb-v6-overlay-'));
  for (const name of ['NetBirdVpnConfig', 'NetBirdEndpointExclusion',
    'NetBirdN2Evidence', 'NetBirdN2Ring']) {
    stage(dir, name);
  }
  // Same linker plumbing as run-n2-evidence.mts: NetBirdN2Evidence imports the
  // v4 mapper helpers from './NetBirdVpnConfig' and, through the shared
  // route-check-hooks resolve hook, lands on this dep module; the erased
  // interface names become inert consts (type positions only).
  writeFileSync(join(dir, 'NetBirdVpnConfig.dep.ts'),
    'export { withCaptureRoute, loadVpnTunnelConfig, buildPlatformVpnConfig } from "./NetBirdVpnConfig.ts";\n' +
    'export const CaptureRouteOutcome = undefined; export const VpnTunnelConfig = undefined;\n');
  writeFileSync(join(dir, 'NetBirdEndpointExclusion.dep.ts'),
    'export { mergeExcludedRouteEntries } from "./NetBirdEndpointExclusion.ts";\n' +
    'export const ExcludedRouteEntry = undefined;\n');
  const cfg = await import(pathToFileURL(join(dir, 'NetBirdVpnConfig.ts')).href) as
    Record<string, any>;
  const n2 = await import(pathToFileURL(join(dir, 'NetBirdN2Evidence.ts')).href) as
    Record<string, any>;

  const base = cfg.loadVpnTunnelConfig();

  // ---------------- V1: the off-state platform bytes ----------------------
  const offPlatform = cfg.buildPlatformVpnConfig(base);
  const OFF_BASELINE =
    '{"addresses":[{"address":{"address":"10.99.0.1","family":1},"prefixLength":32}],' +
    '"routes":[' +
    '{"interface":"vpn-tun","destination":{"address":{"address":"10.99.0.0","family":1},' +
    '"prefixLength":24},"gateway":{"address":"10.99.0.1","family":1},' +
    '"hasGateway":true,"isDefaultRoute":false},' +
    '{"interface":"vpn-tun","destination":{"address":{"address":"0.0.0.0","family":1},' +
    '"prefixLength":0},"gateway":{"address":"10.99.0.1","family":1},' +
    '"hasGateway":true,"isDefaultRoute":true}],' +
    '"dnsAddresses":["8.8.8.8"],"mtu":1280}';
  check('V1 off state: platform VpnConfig byte-identical to the pinned pre-S3 baseline',
    JSON.stringify(offPlatform) === OFF_BASELINE, JSON.stringify(offPlatform));
  check('V1 off state: NO v6 key and ONE address',
    !('isIPv6Accepted' in offPlatform) && !('isIPv4Accepted' in offPlatform) &&
    offPlatform.addresses.length === 1, JSON.stringify(Object.keys(offPlatform)));

  // ---------------- V2: dual-stack platform document ----------------------
  const exclusion = { destination: '2001:db8::7', prefixLength: 128,
    gateway: '10.99.0.1', hasGateway: true, isDefaultRoute: false,
    isExcludedRoute: true };
  const snap = JSON.parse('{"available":true,"serial":7,' +
    '"address":"10.99.0.1","address_prefix_len":32,' +
    '"address_v6":"fd2a:85e7:f05b:9218::2","address_v6_prefix_len":64,' +
    '"own_v6_cidr":"fd2a:85e7:f05b:9218::/64","v6_gen":11,' +
    '"routes":[' +
    '{"network":"172.16.0.0/12","is_default":false,"family":1},' +
    '{"network":"fd2a:85e7:f05b:9218::/64","is_default":false,"family":2},' +
    '{"network":"0.0.0.0/0","is_default":true,"family":1},' +
    '{"network":"::/0","is_default":true,"family":2}],' +
    '"default_route":{"allowed":true,"reason":"default-route-allowed:test"}}') as never;
  const withExcl = cfg.withEndpointExclusions(base, [exclusion]);
  const merged = cfg.applyNetworkConfig(withExcl, snap);
  check('V3.1 applyNetworkConfig propagates ALL four v6 tail fields',
    merged.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    merged.tunnelPrefixLengthV6 === 64 &&
    merged.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' && merged.v6Gen === 11,
    JSON.stringify(merged));
  const platform = cfg.buildPlatformVpnConfig(merged);
  check('V2 (fix: netmanager passes gateway as next-hop; kernel rejects local/:: gateway 2026-12-04) ' +
    'dual-stack: addresses = [v4, v6(family 2)] + BOTH accept flags',
    platform.addresses.length === 2 &&
    (((platform.addresses[1] as Record<string, any>)['address'] as
      Record<string, any>)['address']) === 'fd2a:85e7:f05b:9218::2' &&
    (((platform.addresses[1] as Record<string, any>)['address'] as
      Record<string, any>)['family']) === 2 &&
    (platform.addresses[1] as Record<string, any>)['prefixLength'] === 64 &&
    platform.isIPv6Accepted === true && platform.isIPv4Accepted === true,
    JSON.stringify(platform));
  const routeOf = (doc: Record<string, any>, address: string,
    prefix: number): Record<string, any> | undefined =>
    (doc['routes'] as Record<string, any>[]).find((r: Record<string, any>): boolean => {
      const dest = r['destination'] as Record<string, any>;
      const addr = dest['address'] as Record<string, any>;
      return addr['address'] === address && dest['prefixLength'] === prefix;
    });
  const overlayRoute = routeOf(platform, 'fd2a:85e7:f05b:9218::', 64);
  check('V2 (fix: netmanager passes gateway as next-hop; kernel rejects local/:: gateway ' +
    '2026-12-04) overlay v6 route next hop is the in-/64 non-local ::1',
    overlayRoute !== undefined &&
    overlayRoute['hasGateway'] === true &&
    (overlayRoute['gateway'] as Record<string, any>)['address'] ===
    'fd2a:85e7:f05b:9218::1' &&
    (overlayRoute['gateway'] as Record<string, any>)['family'] === 2,
    JSON.stringify(overlayRoute));
  const v4Route = routeOf(platform, '172.16.0.0', 12);
  check('V2 the v4 route is UNCHANGED (original gateway, family 1, hasGateway true)',
    v4Route !== undefined && v4Route['hasGateway'] === true &&
    (v4Route['gateway'] as Record<string, any>)['address'] === '10.99.0.1' &&
    (v4Route['gateway'] as Record<string, any>)['family'] === 1,
    JSON.stringify(v4Route));
  const exclusionRoute = routeOf(platform, '2001:db8::7', 128);
  check('V2 v6 EXCLUSION keeps its original gateway AND original family 1',
    exclusionRoute !== undefined && exclusionRoute['isExcludedRoute'] === true &&
    exclusionRoute['hasGateway'] === true &&
    (exclusionRoute['gateway'] as Record<string, any>)['address'] === '10.99.0.1' &&
    (exclusionRoute['gateway'] as Record<string, any>)['family'] === 1 &&
    ((exclusionRoute['destination'] as Record<string, any>)['address'] as
      Record<string, any>)['family'] === 2, JSON.stringify(exclusionRoute));

  // ---------------- V3: the 5+2 rebuild points (one check each) -----------
  const derivedV4 = { destination: '198.51.100.4', prefixLength: 32,
    gateway: '10.99.0.1', hasGateway: true, isDefaultRoute: false,
    isExcludedRoute: true };
  const withExclV6 = cfg.withEndpointExclusions(merged, [derivedV4]);
  check('V3.2 withEndpointExclusions propagates the v6 tail fields',
    withExclV6.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    withExclV6.tunnelPrefixLengthV6 === 64 &&
    withExclV6.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' && withExclV6.v6Gen === 11,
    JSON.stringify(withExclV6));
  const gated = cfg.gateDefaultRoutes(merged, false);
  check('V3.3 gateDefaultRoutes propagates the v6 tail fields',
    gated.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    gated.tunnelPrefixLengthV6 === 64 &&
    gated.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' && gated.v6Gen === 11,
    JSON.stringify(gated));
  // V4: the SAME gate holds ::/0 and 0.0.0.0/0 together (and releases both).
  const shellRouteOf = (routes: Record<string, any>[], destination: string,
    prefixLength: number): Record<string, any> | undefined =>
    routes.find((r: Record<string, any>): boolean =>
      r['destination'] === destination && r['prefixLength'] === prefixLength);
  check('V4 gate holds ::/0 and 0.0.0.0/0 TOGETHER (no per-family decision)',
    (gated.routes as Record<string, any>[]).every(
      (r: Record<string, any>): boolean => r['isDefaultRoute'] !== true) &&
    shellRouteOf(gated.routes as Record<string, any>[], '::', 0) === undefined &&
    shellRouteOf(gated.routes as Record<string, any>[], '0.0.0.0', 0) === undefined,
    JSON.stringify(gated.routes));
  const gatedOpen = cfg.gateDefaultRoutes(merged, true);
  check('V4 gate releases ::/0 and 0.0.0.0/0 TOGETHER',
    shellRouteOf(gatedOpen.routes as Record<string, any>[], '::', 0) !== undefined &&
    shellRouteOf(gatedOpen.routes as Record<string, any>[], '0.0.0.0', 0) !== undefined,
    JSON.stringify(gatedOpen.routes));
  const grafted = cfg.withTunnelSubnetRoute(gated);
  check('V3.4 withTunnelSubnetRoute propagates the v6 tail fields',
    grafted.config.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    grafted.config.tunnelPrefixLengthV6 === 64 &&
    grafted.config.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' &&
    grafted.config.v6Gen === 11, JSON.stringify(grafted));
  const captured = cfg.withCaptureRoute(grafted.config, '203.0.113.9:53');
  check('V3.5 withCaptureRoute propagates the v6 tail fields',
    captured.added === true &&
    captured.config.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    captured.config.tunnelPrefixLengthV6 === 64 &&
    captured.config.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' &&
    captured.config.v6Gen === 11, JSON.stringify(captured));
  const n2Base = n2.withoutN2ExcludedRoutes(captured.config);
  check('V3.6 withoutN2ExcludedRoutes propagates the v6 tail fields',
    n2Base.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    n2Base.tunnelPrefixLengthV6 === 64 &&
    n2Base.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' && n2Base.v6Gen === 11,
    JSON.stringify(n2Base));
  const n2Routed = n2.withN2EvidenceRoutes(n2Base, ['198.51.100.88']);
  check('V3.7 withN2EvidenceRoutes propagates the v6 tail fields',
    n2Routed.tunnelAddressV6 === 'fd2a:85e7:f05b:9218::2' &&
    n2Routed.tunnelPrefixLengthV6 === 64 &&
    n2Routed.ownV6Cidr === 'fd2a:85e7:f05b:9218::/64' && n2Routed.v6Gen === 11,
    JSON.stringify(n2Routed));

  // ---------------- V5: the v6 platform probe ----------------------------
  const probed = cfg.withV6ProbeConfig(base);
  check('V5 probe: no v6 input => no probe (default off keeps V1 bytes)',
    JSON.stringify(cfg.buildPlatformVpnConfig(base)) === OFF_BASELINE);
  check('V5 probe: fdff::1/64 is the added LinkAddress',
    probed.tunnelAddressV6 === 'fdff::1' && probed.tunnelPrefixLengthV6 === 64 &&
    cfg.V6_PROBE_ADDRESS === 'fdff::1' && cfg.V6_PROBE_PREFIX_LENGTH === 64);
  const probePlatform = cfg.buildPlatformVpnConfig(probed);
  check('V5 probe platform: second LinkAddress family 2, isIPv6Accepted true',
    probePlatform.addresses.length === 2 &&
    (((probePlatform.addresses[1] as Record<string, any>)['address'] as
      Record<string, any>)['address']) === 'fdff::1' &&
    (((probePlatform.addresses[1] as Record<string, any>)['address'] as
      Record<string, any>)['family']) === 2 &&
    (probePlatform.addresses[1] as Record<string, any>)['prefixLength'] === 64 &&
    probePlatform.isIPv6Accepted === true);
  const probeRoute = routeOf(probePlatform, 'fdff:ffff::', 64);
  check('V5 (fix: netmanager passes gateway as next-hop; kernel rejects local/:: gateway ' +
    '2026-12-04) probe route next hop is fdff::2 (own is fdff::1)',
    probeRoute !== undefined && probeRoute['isExcludedRoute'] === undefined &&
    probeRoute['isDefaultRoute'] === false &&
    probeRoute['hasGateway'] === true &&
    (probeRoute['gateway'] as Record<string, any>)['address'] === 'fdff::2' &&
    (probeRoute['gateway'] as Record<string, any>)['family'] === 2 &&
    cfg.V6_PROBE_ROUTE_DESTINATION === 'fdff:ffff::' &&
    cfg.V6_PROBE_ROUTE_PREFIX_LENGTH === 64 &&
    cfg.V6_PROBE_ROUTE_SOURCE === 'v6-probe', JSON.stringify(probeRoute));
  check('V5 probe adds NO v6 default route (no ::/0, no isDefaultRoute v6)',
    routeOf(probePlatform, '::', 0) === undefined &&
    (probePlatform.routes as Record<string, any>[]).every(
      (r: Record<string, any>): boolean =>
        r['isDefaultRoute'] !== true ||
        ((r['destination'] as Record<string, any>)['address'] as
          Record<string, any>)['family'] !== 2));
  const probedTwice = cfg.withV6ProbeConfig(probed);
  check('V5 probe merge is idempotent (one probe route, same platform bytes)',
    JSON.stringify(cfg.buildPlatformVpnConfig(probedTwice)) ===
    JSON.stringify(probePlatform));

  // V5b (fix: netmanager passes gateway as next-hop; kernel rejects local/::
  // gateway 2026-12-04): the next-hop helper itself — <network>::1, ::2 when
  // the tunnel address is that ::1, '' when no v6 input / no host room
  // (/128) / a /127 whose only host address IS the tunnel address.
  check('V5b v6OverlayGatewayOf: ::1 inside the /64, ::2 on collision, empty without host room',
    cfg.v6OverlayGatewayOf(merged) === 'fd2a:85e7:f05b:9218::1' &&
    cfg.v6OverlayGatewayOf(probed) === 'fdff::2' &&
    cfg.v6OverlayGatewayOf(base) === '' &&
    cfg.v6OverlayGatewayOf({ ...merged,
      ownV6Cidr: 'fd2a:85e7:f05b:9218::/128' } as never) === '' &&
    cfg.v6OverlayGatewayOf({ ...merged, ownV6Cidr: 'fd00::/127',
      tunnelAddressV6: 'fd00::1', tunnelPrefixLengthV6: 127 } as never) === '',
    JSON.stringify({
      merged: cfg.v6OverlayGatewayOf(merged),
      probed: cfg.v6OverlayGatewayOf(probed),
      base: cfg.v6OverlayGatewayOf(base)
    }));

  // ---------------- V6: the v4-only fallback source ----------------------
  const v4Snap = JSON.parse('{"available":true,"serial":7,' +
    '"address":"10.99.0.1","address_prefix_len":32,' +
    '"routes":[{"network":"172.16.0.0/12","is_default":false},' +
    '{"network":"0.0.0.0/0","is_default":true}],' +
    '"default_route":{"allowed":true,"reason":"default-route-allowed:test"}}') as never;
  const v4Only = cfg.withoutV6NetworkConfig(snap);
  check('V6 withoutV6NetworkConfig drops every v6 tail field and v6 route',
    v4Only.address_v6 === undefined && v4Only.address_v6_prefix_len === undefined &&
    v4Only.own_v6_cidr === undefined && v4Only.v6_gen === undefined &&
    (v4Only.routes as Record<string, any>[]).every((r: Record<string, any>): boolean =>
      r['family'] !== 2 && String(r['network']).indexOf(':') < 0),
    JSON.stringify(v4Only));
  const rebuilt = cfg.applyNetworkConfig(withExcl, v4Only);
  const rebuiltPlatform = cfg.buildPlatformVpnConfig(rebuilt);
  const baselineConfig = cfg.applyNetworkConfig(withExcl, v4Snap);
  const baselinePlatform = cfg.buildPlatformVpnConfig(baselineConfig);
  check('V6 the v4-only rebuild is byte-identical to the off-state fixture',
    JSON.stringify(rebuiltPlatform) === JSON.stringify(baselinePlatform) &&
    JSON.stringify(Object.keys(rebuilt)) === JSON.stringify(Object.keys(baselineConfig)) &&
    rebuilt.tunnelAddressV6 === undefined && rebuilt.ownV6Cidr === undefined &&
    rebuilt.v6Gen === undefined, JSON.stringify(rebuiltPlatform));

  // ---------------- V7: withoutV6Config ≡ the v4-only merge --------------
  // The recreate leg's in-place fallback strips the ALREADY-PIPELINED config
  // (withoutV6Config). That must equal re-running the SAME shared pipeline on
  // the v4-only snapshot (withoutV6NetworkConfig), otherwise the two fallback
  // entry points would submit different documents.
  const pipeline = (config: Record<string, any>): Record<string, any> =>
    cfg.buildPlatformVpnConfig(
      cfg.withTunnelSubnetRoute(cfg.gateDefaultRoutes(config, false)).config);
  const dualStackPipelined = pipeline(cfg.applyNetworkConfig(withExcl, snap));
  const strippedPipelined = pipeline(cfg.withoutV6Config(
    cfg.applyNetworkConfig(withExcl, snap)));
  const rebuiltPipelined = pipeline(
    cfg.applyNetworkConfig(withExcl, cfg.withoutV6NetworkConfig(snap)));
  check('V7 withoutV6Config after the pipeline ≡ withoutV6NetworkConfig + applyNetworkConfig + pipeline',
    JSON.stringify(strippedPipelined) === JSON.stringify(rebuiltPipelined) &&
    JSON.stringify(strippedPipelined) !== JSON.stringify(dualStackPipelined),
    JSON.stringify({ stripped: strippedPipelined, rebuilt: rebuiltPipelined }));
  const strippedExcl = routeOf(strippedPipelined, '2001:db8::7', 128);
  check('V7 the v6 EXCLUSION survives the strip (pre-S3 behaviour is not degraded)',
    strippedExcl !== undefined && strippedExcl['isExcludedRoute'] === true &&
    routeOf(strippedPipelined, 'fd2a:85e7:f05b:9218::', 64) === undefined &&
    routeOf(strippedPipelined, '::', 0) === undefined,
    JSON.stringify(strippedPipelined));
  const probeStripped = cfg.withoutV6Config(cfg.withV6ProbeConfig(base));
  check('V7 stripping the probe config removes its address AND its route',
    probeStripped.tunnelAddressV6 === undefined && probeStripped.ownV6Cidr === undefined &&
    (probeStripped.routes as Record<string, any>[]).every(
      (r: Record<string, any>): boolean => r['destination'] !== 'fdff:ffff::'),
    JSON.stringify(probeStripped));

  rmSync(dir, { recursive: true, force: true });
} catch (error) {
  failedCount++;
  console.log('FAIL harness — ' + (error as Error).message + '\n' +
    ((error as Error).stack ?? ''));
}

console.log('');
console.log(String(passed) + ' passed, ' + String(failedCount) + ' failed');
process.exit(failedCount === 0 ? 0 : 1);
