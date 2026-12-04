import vpnExtension from '@ohos.net.vpnExtension';
import { CoreNetworkConfig, CoreRouteEntry } from './NetBirdConnector';
import { ExcludedRouteEntry, mergeExcludedRouteEntries } from './NetBirdEndpointExclusion';

// Client-side VPN tunnel configuration model + platform VpnConfig mapper.
//
// Source of truth (do NOT invent other API shapes — project rule):
// - Default-route expression follows the on-device-verified MR4 row of
//   spikes/n1b-disc-phys-hap (commit e8e2cf9): RouteInfo.isDefaultRoute
//   (@ohos.net.connection.d.ts, @since 8) on destination 0.0.0.0/0 and
//   RouteInfo.isExcludedRoute (@since 20) on the host-LAN exclusion.
// - Route `interface` follows fa819bf: the platform VPN interface name
//   'vpn-tun' (wlan0 was proven to bypass the tunnel).
// - dnsAddresses / mtu / addresses are SDK VpnConfig fields (@since 11, mtu
//   range [576,1500]). dnsAddresses is SDK-declared but has NO on-device
//   verification in any spike — TODO(未验证): physical N2b proof pending.
//
// Config source is a local fixed constant; loadVpnTunnelConfig() is the only
// read entry point and the single replacement site once the control plane
// (N3) is legally cleared to deliver per-client configuration. No control
// plane protocol is implemented here.
//
// MTU (2026-10-12 upstream alignment): the value is the OFFICIAL client's
// `iface.DefaultMTU = 1280` (`client/iface/iface.go:29` @67c2041), which is
// also what the Android app hands to `VpnService.Builder.setMtu`
// (`android-client tool/.../IFace.java:73`). Upstream precedence
// (`client/internal/connect.go:740` `selectMTU`): a locally configured MTU
// wins, else the management `PeerConfig.mtu`, else that default. This
// deployment has no user-set local MTU — the constant below IS the default —
// so an announced `PeerConfig.mtu` wins when it is usable; see
// selectTunnelMtu.

export interface VpnRouteConfig {
  destination: string;
  prefixLength: number;
  gateway: string;
  hasGateway: boolean;
  isDefaultRoute: boolean;
  isExcludedRoute: boolean;
  // S3 (IPv6 overlay): explicit address family of `destination` (and, for a
  // non-excluded overlay route, of the gateway derived from the tunnel's v6
  // address): 1 = IPv4, 2 = IPv6. OPTIONAL and written ONLY when the entry
  // really is a v6 overlay entry — an absent field keeps every pre-S3 route
  // literal byte-identical and falls back to the historical "destination text
  // contains ':' => family 2" inference (kept on purpose: run-exclusion-addr-
  // shape A5 pins that source substring).
  family?: number;
  // Provenance tag for the pre-create route truth log / fail-closed
  // validation (H1 diagnosis, docs/vpn-create-401-diagnosis-20260915.md
  // §3.2/§5): 'managed' is written ONLY by applyNetworkConfig for
  // core-snapshot-derived entries. Base-template and derived-exclusion
  // entries stay untagged (classified by shape in
  // NetBirdRouteValidation.routeEntrySource). Never mapped into the platform
  // VpnConfig — buildPlatformVpnConfig reads fixed fields only.
  source?: string;
}

export interface VpnTunnelConfig {
  // Tunnel interface address, e.g. '10.99.0.1' with prefixLength 32
  // (MR4-verified base shape).
  tunnelAddress: string;
  tunnelPrefixLength: number;
  // Platform VPN interface name used in every RouteInfo ('vpn-tun', fa819bf).
  interfaceName: string;
  // Ordered route list; must contain the default route (isDefaultRoute).
  routes: VpnRouteConfig[];
  // DNS servers declared to the platform (VpnConfig.dnsAddresses). An EMPTY
  // list means "declare none" (the mapper then omits the field): the N2
  // evidence generation uses that (NetBirdN2Evidence decision (a)).
  // TODO(未验证): placeholder until the control plane supplies real values;
  // on-device DNS behavior never verified in a spike.
  dnsServers: string[];
  searchDomains?: string[];
  // MTU in bytes, platform-accepted range [576,1500] (SDK VpnConfig.mtu,
  // @since 11; a value outside it makes create() fail, device-verified
  // 2026-09-15). The value is the official client's default 1280 — see the
  // header, and selectTunnelMtu for the announced-MTU override.
  mtu: number;
  // WireGuard peer endpoint 'host:port'. Shell-side data only: it is logged
  // and reserved for the native data plane; the platform VpnConfig has no
  // endpoint field.
  // TODO(未验证): placeholder value; real endpoint arrives via control plane.
  peerEndpoint: string;
  // --- S3 (IPv6 overlay) tail fields -------------------------------------
  // The tunnel's OWN IPv6 overlay address + prefix, written by
  // applyNetworkConfig ONLY when the core snapshot carries a v6 candidate
  // (`address_v6` / `address_v6_prefix_len`). Absent = no v6 input at all:
  // the platform object then stays byte-identical (no second LinkAddress, no
  // `isIPv6Accepted`). The interface address keeps its host bits (upstream
  // keeps address and subnet separate), which is why `ownV6Cidr` is a
  // SEPARATE field below.
  tunnelAddressV6?: string;
  tunnelPrefixLengthV6?: number;
  // The account's own v6 overlay network (core `own_v6_cidr`, e.g.
  // 'fd2a:85e7:f05b:9218::/64'). The ONLY source of the v6 tunnel-subnet
  // route (withTunnelSubnetRoute); absent = no such entry.
  ownV6Cidr?: string;
  // The core's v6 generation number (core `v6_gen`). Shell-side correlation
  // only: it rides the platform-accept/reject receipts, never the platform
  // object, and it never takes part in a rebuild decision.
  v6Gen?: number;
}

// ---------------------------------------------------------------------------
// MTU selection (2026-10-12 upstream alignment)
// ---------------------------------------------------------------------------

// The OFFICIAL client's default WireGuard interface MTU:
// `DefaultMTU = 1280` (`client/iface/iface.go:29` @67c2041) — the same value
// the Android app sets on the VpnService builder (`IFace.java:73`
// `builder.setMtu(mtu)` with the engine's MTU). It replaces this deployment's
// former 1420/1400.
export const DEFAULT_TUNNEL_MTU: number = 1280;
// The envelope HarmonyOS accepts on `VpnConfig.mtu` (SDK
// @ohos.net.vpnExtension.d.ts, @since 11, [576,1500]). A value outside it
// makes the platform reject the WHOLE VpnConfig at create() (device-verified
// 2026-09-15, NETMANAGER_EXT code 401), so an announced MTU is only usable
// inside it. Same envelope the Rust core enforces (`config::MTU_MIN/MTU_MAX`).
export const TUNNEL_MTU_MIN: number = 576;
export const TUNNEL_MTU_MAX: number = 1500;

// Upstream's MTU precedence (`client/internal/connect.go:740-752`
// `selectMTU(localMTU, peerMTU)` @67c2041): a locally configured MTU wins,
// otherwise the management peer config's `PeerConfig.mtu` (field 7),
// otherwise `iface.DefaultMTU`. This deployment has no user-set local MTU —
// the base template IS the default — so the announced value is selected when
// it is present and usable, and the base default stands otherwise. The
// announcement rides the core snapshot as `CoreNetworkConfig.mtu` (tail
// field; `null`/absent = nothing usable announced, the official server's
// normal answer — `toPeerConfig` never sets the field).
//
// Pure, never throws: a non-integer or out-of-envelope announcement falls
// back to the base value instead of being handed to the platform.
export function selectTunnelMtu(baseMtu: number, announced: number | undefined | null): number {
  if (announced === undefined || announced === null) {
    return baseMtu;
  }
  if (typeof announced !== 'number' || !Number.isInteger(announced)) {
    return baseMtu;
  }
  if (announced < TUNNEL_MTU_MIN || announced > TUNNEL_MTU_MAX) {
    return baseMtu;
  }
  return announced;
}

// The two provenance tokens of the effective tunnel MTU (device report §D,
// 2026-10-13: the applied MTU was verifiable only from `ifconfig`, because
// nothing logged it). `default` = the base template's own value stood (the
// official client's `iface.DefaultMTU`, or an announcement that is absent /
// malformed / outside the SDK envelope); `network-map` = the management map's
// announced `PeerConfig.mtu` was selected.
export const TUNNEL_MTU_SOURCE_DEFAULT: string = 'default';
export const TUNNEL_MTU_SOURCE_NETWORK_MAP: string = 'network-map';

// The SOURCE of the value `selectTunnelMtu` returns for the SAME inputs — one
// call, so the token can never describe an MTU other than the one in force.
// Pure, never throws. An announcement that EQUALS the base default reads
// `default`: the value in force is the default value either way, and this
// function never claims a difference the effective MTU does not show.
export function tunnelMtuSource(baseMtu: number, announced: number | undefined | null): string {
  return announced !== undefined && announced !== null &&
    selectTunnelMtu(baseMtu, announced) !== baseMtu
    ? TUNNEL_MTU_SOURCE_NETWORK_MAP : TUNNEL_MTU_SOURCE_DEFAULT;
}

// MR4-verified default-route shape (e8e2cf9), expressed as configuration:
// route 1: tunnel subnet 10.99.0.0/24 (plain route);
// route 2: IPv4 default 0.0.0.0/0 with isDefaultRoute: true.
//
// The base host-LAN exclusion (previously the static route 3
// 192.168.50.0/24) is NOT part of this template anymore: it is DERIVED per
// create() from the physical default network's local IPv4 prefix
// (NetBirdEndpointExclusion.deriveLanExclusion +
// NetBirdConnector.physicalDefaultLanProbe; scenario-A roaming fix,
// LAN-ROUTE-ROAMING-ANALYSIS.md §4 step 1). Home Wi-Fi (local
// 192.168.50.x/24) reproduces exactly the retired static entry; cellular or
// an unusable probe yields NO LAN exclusion, so the managed route to the
// home subnet is not masked while away. The extension grafts it at assembly
// time (initial create AND every recreate leg) ahead of the frozen endpoint
// set via withEndpointExclusions — see NetBirdVpnExtensionAbility.
//
// N2-H (docs/native-nx-governance.md 追加登记; docs/n13-relay-increment-plan
// §3.4/§5): route 2 alone is NOT a sufficient outer-endpoint exclusion set.
// The remaining outer endpoints (management, signal, relay — all DDNS-able)
// are FROZEN and EXCLUDED per start at runtime: deriveEndpointExclusions
// (NetBirdVpnExtensionAbility) resolves the real endpoints shell-side and
// withEndpointExclusions below grafts the derived /32|/128 entries onto this
// base BEFORE create() (routes are fixed at create time). The N2 evidence
// mode strips every isExcludedRoute entry from this base
// (withoutN2ExcludedRoutes) and also goes without the derived LAN piece.
//
// N3-7: route 2 is a TEMPLATE entry only. The default-route safety gate
// (`gateDefaultRoutes` below + the core-side snapshot gate) decides whether
// it may actually be installed; installing 0.0.0.0/0 while the data plane
// cannot carry traffic is a traffic black hole, so the default is HOLD.
const DEFAULT_VPN_TUNNEL_CONFIG: VpnTunnelConfig = {
  tunnelAddress: '10.99.0.1',
  tunnelPrefixLength: 32,
  interfaceName: 'vpn-tun',
  routes: [
    {
      destination: '10.99.0.0',
      prefixLength: 24,
      gateway: '10.99.0.1',
      hasGateway: true,
      isDefaultRoute: false,
      isExcludedRoute: false
    },
    {
      destination: '0.0.0.0',
      prefixLength: 0,
      gateway: '10.99.0.1',
      hasGateway: true,
      isDefaultRoute: true,
      isExcludedRoute: false
    }
  ],
  dnsServers: ['8.8.8.8'],
  mtu: DEFAULT_TUNNEL_MTU,
  peerEndpoint: '192.0.2.10:51820'
};

// Single config read entry point. The control plane (N3, not implemented —
// legally gated) will replace this body; every consumer must go through it.
export function loadVpnTunnelConfig(): VpnTunnelConfig {
  return DEFAULT_VPN_TUNNEL_CONFIG;
}

// N3-6: overlay a core.connector_network_config() snapshot onto the base
// local config. Applied ONCE, at start, before connection.create() — the
// platform VpnConfig (addresses/routes/dnsAddresses) is FIXED at create()
// time and VpnConnection has no route/DNS update API, so later map changes
// CANNOT be applied at runtime (the extension logs them as explicitly
// NOT applied — see NetBirdVpnExtensionAbility watch loop). Empty/absent
// snapshot fields fall back to the base deployment values. The base config's
// isExcludedRoute entries are kept (the dynamically derived host-LAN entry
// the extension grafted at assembly time, plus the frozen outer-endpoint
// /32|/128 set) — the outer path (management/WG endpoint traffic) must stay
// out of our own tunnel regardless of what the map routes. The ROUTE list is
// the one field with a narrower fallback: an explicit snapshot whose effective
// route list is empty does NOT restore the base 0.0.0.0/0 template entry (see
// the route-disable safety note in the body) — it keeps only the base
// exclusions and non-default entries. The MTU follows upstream's precedence
// instead of "base always": an announced `PeerConfig.mtu` (snapshot tail field
// `mtu`, usable only inside [576,1500]) replaces the base default — see
// selectTunnelMtu.
// The network-config overlay documented above is implemented below this
// normalization helper.
// Core exports standard ASCII domains (IDNs must already be punycode).
// The shell canonicalizes case/root dots and removes duplicates for the SDK.
export function normalizeSearchDomains(domains: string[]): string[] {
  const result: string[] = [];
  for (let i = 0; i < domains.length; i++) {
    const domain: string = domains[i].trim().toLowerCase().replace(/\.+$/, '');
    if (domain.length === 0 || domain.length > 253 || result.indexOf(domain) >= 0) {
      continue;
    }
    const labels: string[] = domain.split('.');
    let valid: boolean = true;
    for (let j = 0; j < labels.length; j++) {
      if (labels[j].length > 63 || !/^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/.test(labels[j])) {
        valid = false;
        break;
      }
    }
    if (valid) {
      result.push(domain);
    }
  }
  return result;
}

export function applyNetworkConfig(base: VpnTunnelConfig, net: CoreNetworkConfig): VpnTunnelConfig {
  const address: string =
    net.address !== undefined && net.address !== null && net.address.length > 0
      ? net.address
      : base.tunnelAddress;
  const prefixLength: number =
    net.address_prefix_len !== undefined && net.address_prefix_len !== null
      ? net.address_prefix_len
      : base.tunnelPrefixLength;
  // S3 (IPv6 overlay): the v6 candidate rides the snapshot's tail fields.
  // Only a COMPLETE pair is usable (a bare address without a prefix would
  // state a /128 the core never confirmed); anything else leaves the v6
  // fields absent, which is exactly the pre-S3 shape.
  // Each raw value is read ONCE into a local before it is narrowed: the strict
  // ArkTS checker is not always willing to narrow a repeated property read.
  const rawAddressV6: string | undefined = net.address_v6;
  const addressV6: string = typeof rawAddressV6 === 'string' ? rawAddressV6 : '';
  const rawPrefixV6: number | undefined = net.address_v6_prefix_len;
  const prefixV6: number = typeof rawPrefixV6 === 'number' &&
    Number.isInteger(rawPrefixV6) && rawPrefixV6 >= 0 && rawPrefixV6 <= 128
    ? rawPrefixV6 : -1;
  const hasV6Address: boolean = addressV6.length > 0 && prefixV6 >= 0;
  const rawOwnV6Cidr: string | undefined = net.own_v6_cidr;
  const ownV6Cidr: string = typeof rawOwnV6Cidr === 'string' ? rawOwnV6Cidr : '';
  const rawV6Gen: number | undefined = net.v6_gen;
  const v6Gen: number = typeof rawV6Gen === 'number' &&
    Number.isInteger(rawV6Gen) && rawV6Gen >= 0 ? rawV6Gen : -1;

  const routes: VpnRouteConfig[] = [];
  const managed: CoreRouteEntry[] = net.routes !== undefined && net.routes !== null
    ? net.routes
    : [];
  for (let i = 0; i < managed.length; i++) {
    const parts: string[] = managed[i].network.split('/');
    if (parts.length !== 2) {
      // core renders canonical 'a.b.c.d/prefix'; anything else is a
      // contract violation — skip it loudly rather than guess
      continue;
    }
    // S3: the explicit per-route `family` (tail-appended by the core together
    // with the v6 tail fields) decides; the historical "contains ':'" rule
    // stays the fallback so an older core document keeps its exact meaning.
    // Read it ONCE into a local: narrowing a repeated indexed access
    // (`managed[i].family`) does not survive into the true branch, so the
    // compiler would still see `number | undefined`.
    const explicitFamily: number | undefined = managed[i].family;
    const family: number = explicitFamily === 1 || explicitFamily === 2
      ? explicitFamily
      : (parts[0].indexOf(':') >= 0 ? 2 : 1);
    const route: VpnRouteConfig = {
      destination: parts[0],
      prefixLength: Number(parts[1]),
      // A v6 OVERLAY route is reached through the v6 tunnel address; a v4
      // route keeps the v4 tunnel address exactly as before.
      gateway: family === 2 && hasV6Address ? addressV6 : address,
      hasGateway: true,
      isDefaultRoute: managed[i].is_default,
      isExcludedRoute: false,
      // Provenance only (route truth log / H1 validation): marks the entry
      // as core-snapshot-derived. Values are untouched — the platform shape
      // produced by buildPlatformVpnConfig is unchanged.
      source: 'managed'
    };
    if (family === 2) {
      // Written ONLY for a v6 overlay entry: the v4 route literals (and the
      // v4-only platform object) keep their pre-S3 shape.
      route.family = 2;
    }
    routes.push(route);
  }
  for (let i = 0; i < base.routes.length; i++) {
    if (base.routes[i].isExcludedRoute) {
      routes.push(base.routes[i]);
    }
  }
  // Route-disable safety (2026-10-07): an EXPLICIT network config (net !==
  // null — the caller passes `base` verbatim when there is no snapshot at all)
  // whose effective route list came out EMPTY — every managed route disabled
  // or absent AND no base exclusion carried — must NOT be answered with the
  // base template's 0.0.0.0/0. `routes.length > 0 ? routes : base.routes`
  // restored it, so "no routes in the map" (the route-disable feature's whole
  // point) still submitted the default route: all traffic captured by the
  // tunnel, the exact opposite of the user's setting (and a black hole when
  // the data plane cannot carry it). The fallback keeps the base exclusions
  // (already carried above) and the base NON-default entries (the
  // tunnel-subnet template), and drops every isDefaultRoute entry. The
  // no-snapshot (net === null) legacy path never reaches this function, so it
  // keeps its base.routes verbatim — unchanged.
  if (routes.length === 0) {
    for (let i = 0; i < base.routes.length; i++) {
      if (!base.routes[i].isDefaultRoute) {
        routes.push(base.routes[i]);
      }
    }
  }

  const dnsServers: string[] = [];
  let searchDomains: string[] | undefined = base.searchDomains;
  if (net.dns !== undefined && net.dns !== null) {
    if (net.dns.local_resolver_ready === true) {
      const resolver: string = net.dns.local_resolver_ip ?? '';
      // Core supplies the official WG-network-derived address, never a port
      // or a peer route. Do not hand an unusable address to the platform.
      if (isStrictTargetIpv4(resolver)) {
        dnsServers.push(resolver);
        // Exact duplicates (including a conflicting /32 exclusion) are replaced
        // by one local-service route. Broader LAN exclusions remain untouched;
        // this /32 is more specific and must still enter TUN.
        for (let i = routes.length - 1; i >= 0; i--) {
          if (routes[i].destination === resolver && routes[i].prefixLength === 32) {
            routes.splice(i, 1);
          }
        }
        routes.push({
          destination: resolver, prefixLength: 32, gateway: address,
          hasGateway: true, isDefaultRoute: false, isExcludedRoute: false,
          source: 'local-dns'
        });
        searchDomains = normalizeSearchDomains(net.dns.search_domains ?? []);
      }
    } else if (net.dns.local_resolver_ready === undefined) {
      // Old schema only. Explicit ready=false retains base/current DNS and
      // never falls through to flattened upstreams or the advertised virtual IP.
      for (let i = 0; i < net.dns.servers.length; i++) {
        dnsServers.push(net.dns.servers[i].ip);
      }
    }
  }

  const merged: VpnTunnelConfig = {
    tunnelAddress: address,
    tunnelPrefixLength: prefixLength,
    interfaceName: base.interfaceName,
    routes: routes,
    dnsServers: dnsServers.length > 0 ? dnsServers : base.dnsServers,
    searchDomains: searchDomains,
    mtu: selectTunnelMtu(base.mtu, net.mtu),
    peerEndpoint: base.peerEndpoint
  };
  // S3: TAIL-append the v6 fields only when the snapshot carried them, in the
  // core's own order (address, prefix, cidr, gen). No v6 input => none of the
  // four keys exists and the returned config is byte-identical to pre-S3.
  if (hasV6Address) {
    merged.tunnelAddressV6 = addressV6;
    merged.tunnelPrefixLengthV6 = prefixV6;
  }
  if (ownV6Cidr.length > 0) {
    merged.ownV6Cidr = ownV6Cidr;
  }
  if (v6Gen >= 0) {
    merged.v6Gen = v6Gen;
  }
  return merged;
}

// N2-H: graft the endpoint-derived exclusion entries onto a tunnel config's
// route list BEFORE create(). Existing entries are kept verbatim (the
// host-LAN exclusion and the default-route template keep their semantics);
// derived /32|/128 entries are appended once, deduplicated against the
// existing set by destination+prefix (pure merge — unit-tested in
// client/entry/selfcheck via the NetBirdEndpointExclusion module).
// applyNetworkConfig carries every isExcludedRoute entry of the grafted base
// into the merged config, on the create() path AND through the fallback
// (no-network-map) path alike.
export function withEndpointExclusions(base: VpnTunnelConfig,
  derived: ExcludedRouteEntry[]): VpnTunnelConfig {
  if (derived.length === 0) {
    return base;
  }
  return copyV6TailFields({
    tunnelAddress: base.tunnelAddress,
    tunnelPrefixLength: base.tunnelPrefixLength,
    interfaceName: base.interfaceName,
    routes: mergeExcludedRouteEntries(base.routes, derived),
    dnsServers: base.dnsServers,
    searchDomains: base.searchDomains,
    mtu: base.mtu,
    peerEndpoint: base.peerEndpoint
  }, base);
}

// S3 (IPv6 overlay): copy the four OPTIONAL v6 tail fields from `source` onto
// `target`. Every whole-config rebuild point funnels through this ONE helper,
// so a v6 input can never be silently dropped by a later pipe stage (the
// documented 5+2 rebuild points). Absent fields stay absent — never an
// `undefined` key — which is what keeps the no-v6 object byte-identical.
function copyV6TailFields(target: VpnTunnelConfig, source: VpnTunnelConfig): VpnTunnelConfig {
  const addressV6: string | undefined = source.tunnelAddressV6;
  if (addressV6 !== undefined) {
    target.tunnelAddressV6 = addressV6;
  }
  const prefixV6: number | undefined = source.tunnelPrefixLengthV6;
  if (prefixV6 !== undefined) {
    target.tunnelPrefixLengthV6 = prefixV6;
  }
  const ownV6Cidr: string | undefined = source.ownV6Cidr;
  if (ownV6Cidr !== undefined) {
    target.ownV6Cidr = ownV6Cidr;
  }
  const v6Gen: number | undefined = source.v6Gen;
  if (v6Gen !== undefined) {
    target.v6Gen = v6Gen;
  }
  return target;
}

// N3-7 default-route safety gate (shell half — the deciding half lives in
// core, see ShellNetworkConfig::default_route_decision): while the data
// plane cannot carry traffic, 0.0.0.0/0 must NOT enter the platform
// VpnConfig, or every flow (including our own management dial) is sucked
// into a dead tunnel = traffic black hole. `allowed=false` strips every
// isDefaultRoute entry from the merged config; the caller logs the core
// reason token (e.g. `default-route-held:data-plane-not-ready`).
//
// S3 (D1): an exit node's IPv4 and IPv6 defaults are ONE pair. `::/0` and
// `0.0.0.0/0` share this single gate: when it is not allowed BOTH are held,
// when it is allowed BOTH pass — there is deliberately no per-family
// decision in the shell (the core decides once, see default_route_decision).
function isDefaultRouteEntry(route: VpnRouteConfig): boolean {
  if (route.isDefaultRoute === true) {
    return true;
  }
  // Defensive second reading of the SDK contract: the platform's own IPv6
  // default-route wording is "destination ::/0" (RouteInfo.isDefaultRoute),
  // so a zero-prefix destination is a default route for EITHER family even
  // if the flag did not survive the passthrough.
  if (route.prefixLength !== 0) {
    return false;
  }
  return route.destination === '0.0.0.0' || route.destination === '::';
}

export function gateDefaultRoutes(config: VpnTunnelConfig, allowed: boolean): VpnTunnelConfig {
  if (allowed) {
    return config;
  }
  const held: VpnRouteConfig[] = [];
  for (let i = 0; i < config.routes.length; i++) {
    if (!isDefaultRouteEntry(config.routes[i])) {
      held.push(config.routes[i]);
    }
  }
  return copyV6TailFields({
    tunnelAddress: config.tunnelAddress,
    tunnelPrefixLength: config.tunnelPrefixLength,
    interfaceName: config.interfaceName,
    routes: held,
    dnsServers: config.dnsServers,
    searchDomains: config.searchDomains,
    mtu: config.mtu,
    peerEndpoint: config.peerEndpoint
  }, config);
}

// ---------------------------------------------------------------------------
// The tunnel's own subnet as an explicit managed route (DEFAULT behavior since
// 2026-09-26; formerly the opt-in S1 diagnostic switch).
//
// Huawei support (docs/n2h-huawei-support-replies-20260923.md §3.1(a), row
// 3.1(a)) states that whether a packet enters the VPN is decided ONLY by
// matching VpnConfig.routes (+ the trusted/blocked application lists) — there
// is NO implicit "the VPN app's own traffic / the tunnel subnet is handled
// anyway" rule. The on-device session of 0021 and the AUTH 0031 R0/R1 runs
// confirmed both directions: with the tunnel subnet absent from the submitted
// route list (0021: only 192.168.50.0/24 + the /32 exclusions, never
// 100.108.0.0/16, while the kernel main table had `vpn-tun 100.108.0.0/16`),
// a packet sent to a tunnel address from an unbound socket leaves over the
// physical network; with the entry present, it enters the tunnel. This helper
// derives exactly that one route from the tunnel address + prefix already
// present in the config (100.108.144.165/16 -> 100.108.0.0/16).
//
// Pure function, no side effects, never throws: the caller logs the outcome
// (`VPN_TUNNEL_SUBNET_ROUTE|…`) and the returned config is the only input to
// the downstream route logs / validation gate. It can only ADD a non-default,
// non-excluded route — it never removes, re-orders or relaxes an existing
// entry, and it is never a gate pass.
//
// The entry is skipped (with a reason token, never silently) when:
//   - the tunnel address is not a bare IPv4 literal (IPv6 / hostname /
//     'IPv4:port' dial shape / empty)   -> 'not-ipv4' | 'invalid-address',
//   - the prefix is 32 (a host route for the tunnel address itself, not a
//     subnet)                            -> 'prefix-32',
//   - the prefix is 0 or out of [1,32] (0.0.0.0/0 would be a default route,
//     which this entry's contract forbids) -> 'prefix-out-of-range',
//   - an entry with the same destination AND prefix is already present
//     (the tunnel network may already arrive from the core snapshot)
//                                        -> 'duplicate'.
//
// S3 (IPv6 overlay): when the config carries `ownV6Cidr` the SAME call also
// appends the IPv6 tunnel-subnet route (destination family 2, gateway = the
// v6 tunnel address with family 2, non-default, non-excluded). Its own skip
// tokens (registered here, the complete list for this helper):
//   - the cidr is not '<v6-literal>/<1..128>' (empty address, missing or
//     non-numeric prefix, prefix 0 or >128, an IPv4 literal)
//                                        -> 'v6-cidr-invalid',
//   - no usable v6 tunnel address to be the gateway
//                                        -> 'v6-address-missing',
//   - the same destination AND prefix is already present as a v6 route
//                                        -> 'duplicate'.
// The v4 half is evaluated first and never changes meaning: an added v4
// entry is reported even if the v6 half then skipped (the outcome's added/
// network/reason describe the route that WAS added).
export interface TunnelSubnetRouteOutcome {
  config: VpnTunnelConfig;
  added: boolean;
  // The computed network address, '' when the address/prefix could not yield
  // one (log truth only — never used to build a route in that case).
  network: string;
  // 'none' when added; otherwise one of the skip tokens above.
  reason: string;
}

// Strict dotted-quad parse (identical acceptance to the endpoint module's
// private isIPv4LiteralStr: 4 octets, 1-3 digits each, value <= 255).
// Returns [] for anything else. Local copy because that helper is not
// exported and this module must not grow an import cycle.
function parseIpv4Octets(address: string): number[] {
  const parts: string[] = address.split('.');
  if (parts.length !== 4) {
    return [];
  }
  const octets: number[] = [];
  for (let i = 0; i < parts.length; i++) {
    const part: string = parts[i];
    if (part.length === 0 || part.length > 3) {
      return [];
    }
    for (let c = 0; c < part.length; c++) {
      const code: number = part.charCodeAt(c);
      if (code < 0x30 || code > 0x39) {
        return [];
      }
    }
    const value: number = Number(part);
    if (value > 255) {
      return [];
    }
    octets.push(value);
  }
  return octets;
}

// Network address of `octets` under `prefix` (0..32), dotted-quad rendered.
function ipv4NetworkAddress(octets: number[], prefix: number): string {
  const value: number =
    ((octets[0] << 24) | (octets[1] << 16) | (octets[2] << 8) | octets[3]) >>> 0;
  const mask: number = prefix === 0 ? 0 : (0xffffffff << (32 - prefix)) >>> 0;
  const network: number = (value & mask) >>> 0;
  return `${(network >>> 24) & 0xff}.${(network >>> 16) & 0xff}.` +
    `${(network >>> 8) & 0xff}.${network & 0xff}`;
}

// S3: the family a shell-side route entry REALLY stands for. An explicit
// `family` (1|2) wins; the historical "destination text contains ':' => 2"
// inference is the fallback and stays the ONLY rule for entries that do not
// carry the field (every pre-S3 literal).
function routeFamilyOf(route: VpnRouteConfig): number {
  // Local copy for the same narrowing reason as applyNetworkConfig.
  const explicit: number | undefined = route.family;
  if (explicit === 1 || explicit === 2) {
    return explicit;
  }
  return route.destination.indexOf(':') >= 0 ? 2 : 1;
}

function addIpv4TunnelSubnetRoute(config: VpnTunnelConfig): TunnelSubnetRouteOutcome {
  const skipped = (network: string, reason: string): TunnelSubnetRouteOutcome => {
    return { config: config, added: false, network: network, reason: reason };
  };
  const address: string = config.tunnelAddress;
  const prefix: number = config.tunnelPrefixLength;
  // A 'IPv4:port' dial shape or a real IPv6 literal both carry ':' — neither
  // is a tunnel ADDRESS; the split below would misread the first as a subnet.
  if (address.indexOf(':') >= 0) {
    return skipped('', 'not-ipv4');
  }
  const octets: number[] = parseIpv4Octets(address);
  if (octets.length !== 4) {
    return skipped('', 'invalid-address');
  }
  if (!Number.isInteger(prefix) || prefix > 32 || prefix < 1) {
    return skipped('', 'prefix-out-of-range');
  }
  if (prefix === 32) {
    return skipped(ipv4NetworkAddress(octets, prefix), 'prefix-32');
  }
  const network: string = ipv4NetworkAddress(octets, prefix);
  for (let i = 0; i < config.routes.length; i++) {
    if (config.routes[i].destination === network &&
      config.routes[i].prefixLength === prefix) {
      return skipped(network, 'duplicate');
    }
  }
  const route: VpnRouteConfig = {
    destination: network,
    prefixLength: prefix,
    // Same gateway/interface shape as every managed route (applyNetworkConfig)
    // and the MR4-verified literals: explicitly non-default, non-excluded.
    gateway: address,
    hasGateway: true,
    isDefaultRoute: false,
    isExcludedRoute: false
  };
  const routes: VpnRouteConfig[] = config.routes.slice();
  routes.push(route);
  const withRoute: VpnTunnelConfig = copyV6TailFields({
    tunnelAddress: config.tunnelAddress,
    tunnelPrefixLength: config.tunnelPrefixLength,
    interfaceName: config.interfaceName,
    routes: routes,
    dnsServers: config.dnsServers,
    searchDomains: config.searchDomains,
    mtu: config.mtu,
    peerEndpoint: config.peerEndpoint
  }, config);
  return { config: withRoute, added: true, network: network, reason: 'none' };
}

// The S3 v6 half of withTunnelSubnetRoute (see the token list above).
function addIpv6TunnelSubnetRoute(config: VpnTunnelConfig,
  ownV6Cidr: string): TunnelSubnetRouteOutcome {
  const skipped = (network: string, reason: string): TunnelSubnetRouteOutcome => {
    return { config: config, added: false, network: network, reason: reason };
  };
  const slashAt: number = ownV6Cidr.indexOf('/');
  if (slashAt <= 0 || slashAt === ownV6Cidr.length - 1 ||
    ownV6Cidr.indexOf('/', slashAt + 1) >= 0) {
    return skipped('', 'v6-cidr-invalid');
  }
  const network: string = ownV6Cidr.substring(0, slashAt);
  const prefixText: string = ownV6Cidr.substring(slashAt + 1);
  if (network.indexOf(':') < 0 || prefixText.length > 3) {
    // An IPv4 literal (or a 'IP:port' dial shape) is not a v6 network.
    return skipped('', 'v6-cidr-invalid');
  }
  for (let c = 0; c < prefixText.length; c++) {
    const code: number = prefixText.charCodeAt(c);
    if (code < 0x30 || code > 0x39) {
      return skipped('', 'v6-cidr-invalid');
    }
  }
  const prefix: number = Number(prefixText);
  // /0 would be a default route, which this entry's contract forbids.
  if (!Number.isInteger(prefix) || prefix < 1 || prefix > 128) {
    return skipped('', 'v6-cidr-invalid');
  }
  const rawV6Gateway: string | undefined = config.tunnelAddressV6;
  const gateway: string = typeof rawV6Gateway === 'string' ? rawV6Gateway : '';
  if (gateway.length === 0) {
    return skipped(network, 'v6-address-missing');
  }
  for (let i = 0; i < config.routes.length; i++) {
    if (config.routes[i].destination === network &&
      config.routes[i].prefixLength === prefix &&
      routeFamilyOf(config.routes[i]) === 2) {
      return skipped(network, 'duplicate');
    }
  }
  const route: VpnRouteConfig = {
    destination: network,
    prefixLength: prefix,
    // Family 2 on BOTH the destination and the gateway: the v6 tunnel
    // address is the next hop of the overlay's own subnet.
    gateway: gateway,
    hasGateway: true,
    isDefaultRoute: false,
    isExcludedRoute: false,
    family: 2
  };
  const routes: VpnRouteConfig[] = config.routes.slice();
  routes.push(route);
  const withRoute: VpnTunnelConfig = copyV6TailFields({
    tunnelAddress: config.tunnelAddress,
    tunnelPrefixLength: config.tunnelPrefixLength,
    interfaceName: config.interfaceName,
    routes: routes,
    dnsServers: config.dnsServers,
    searchDomains: config.searchDomains,
    mtu: config.mtu,
    peerEndpoint: config.peerEndpoint
  }, config);
  return { config: withRoute, added: true, network: network, reason: 'none' };
}

export function withTunnelSubnetRoute(config: VpnTunnelConfig): TunnelSubnetRouteOutcome {
  // The v4 half first: every pre-S3 behaviour (tokens included) is preserved
  // byte for byte; the v6 half below can only ADD one more entry.
  const v4Outcome: TunnelSubnetRouteOutcome = addIpv4TunnelSubnetRoute(config);
  const ownV6Cidr: string = config.ownV6Cidr !== undefined ? config.ownV6Cidr : '';
  if (ownV6Cidr.length === 0) {
    return v4Outcome;
  }
  const v6Outcome: TunnelSubnetRouteOutcome =
    addIpv6TunnelSubnetRoute(v4Outcome.config, ownV6Cidr);
  if (v6Outcome.added) {
    return { config: v6Outcome.config, added: true, network: v6Outcome.network, reason: 'none' };
  }
  if (v4Outcome.added) {
    // The v4 entry landed; an unusable v6 cidr is not reported as the whole
    // outcome (the submitted list still gained the v4 route).
    return v4Outcome;
  }
  return { config: v6Outcome.config, added: false, network: '', reason: v6Outcome.reason };
}

// ---------------------------------------------------------------------------
// S6 diagnostic capture route (DEFAULT OFF; protect-bypass plan
// n2h-kit/protect-bypass-plan-20260926.md §3.1 + §6 item 1②).
//
// The bypass experiment needs ONE destination that is captured by the tunnel
// WITHOUT being masked by an endpoint exclusion, so the shell appends a single
// explicit non-excluded `<target>/32` route for the arm ticket's
// `protect_probe.target` while the `diag_capture_route` switch is on. Exactly
// one destination is affected (no default route, no exclusion set edit), which
// is what lets `/proc/net/route` decide whether the capture really landed.
//
// Pure function, no side effects, never throws: the caller logs the outcome
// (`N2H_DIAG_CAPTURE_ROUTE|…`) and the returned config is the only input to the
// downstream route logs / validation gate. It can only ADD one non-default,
// non-excluded host route — it never removes, re-orders or relaxes an existing
// entry, and it is never a gate pass.
//
// The entry is skipped (with a reason token, never silently) when:
//   - no string target was carried (absent `protect_probe` / wrong type)
//                                                          -> 'no-target',
//   - the target is not the core's strict `IPv4:port` acceptance (bare
//     dotted-quad without leading zeros + decimal 1..=65535 port without a
//     leading zero — the SAME rules `parse_protect_target` applies, so a
//     target the core would refuse never gets a capture route here)
//                                                          -> 'invalid-target',
//   - the target IP is ALREADY inside an isExcludedRoute entry (the derived
//     endpoint /32|/128 freezes AND the base LAN /24 alike — a /24 exclusion
//     puts the IP in the exclusion set just as much as a /32 does)
//                                                          -> 'target-excluded'
//     (the anti-masking precondition: an excluded target would re-create
//     exactly the masking this experiment exists to remove, and a longer-prefix
//     non-excluded /32 would silently shadow that exclusion).
export interface CaptureRouteOutcome {
  config: VpnTunnelConfig;
  added: boolean;
  // The bare target IPv4 the /32 was built from — '' when none could be
  // derived (log truth only; never used to build a route in that case).
  target: string;
  // 'none' when added; otherwise one of the skip tokens above.
  reason: string;
}

// The core's `parse_ipv4` acceptance (config.rs:408): 4 dot-separated parts,
// 1-3 digits each, value <= 255, and NO leading zero (so '010.1.1.1' and the
// short forms are refused on both sides alike).
function isStrictTargetIpv4(address: string): boolean {
  const octets: number[] = parseIpv4Octets(address);
  if (octets.length !== 4) {
    return false;
  }
  const parts: string[] = address.split('.');
  for (let i = 0; i < parts.length; i++) {
    if (parts[i].length > 1 && parts[i].charCodeAt(0) === 0x30) {
      return false;
    }
  }
  return true;
}

// The core's port acceptance (parse_protect_target): decimal digits only,
// 1..=65535, no leading zero.
function isStrictTargetPort(port: string): boolean {
  if (port.length === 0 || port.length > 5) {
    return false;
  }
  if (port.length > 1 && port.charCodeAt(0) === 0x30) {
    return false;
  }
  for (let i = 0; i < port.length; i++) {
    const code: number = port.charCodeAt(i);
    if (code < 0x30 || code > 0x39) {
      return false;
    }
  }
  const value: number = Number(port);
  return value >= 1 && value <= 65535;
}

// Is `address` (a bare IPv4) inside `route`'s destination/prefix? Only the
// two IPv4 shapes can contain an IPv4 target: a destination carrying ':' is an
// IPv6 freeze and never matches, and a non-IPv4 destination is not a route this
// helper can reason about (false = "not proven excluded", so the caller can
// still refuse earlier on its own shape checks).
function ipv4InRoute(address: string, route: VpnRouteConfig): boolean {
  const prefix: number = route.prefixLength;
  if (!Number.isInteger(prefix) || prefix < 0 || prefix > 32) {
    return false;
  }
  const octets: number[] = parseIpv4Octets(address);
  const destOctets: number[] = parseIpv4Octets(route.destination);
  if (octets.length !== 4 || destOctets.length !== 4) {
    return false;
  }
  const target: number =
    ((octets[0] << 24) | (octets[1] << 16) | (octets[2] << 8) | octets[3]) >>> 0;
  const dest: number =
    ((destOctets[0] << 24) | (destOctets[1] << 16) | (destOctets[2] << 8) | destOctets[3]) >>> 0;
  const mask: number = prefix === 0 ? 0 : (0xffffffff << (32 - prefix)) >>> 0;
  return ((target & mask) >>> 0) === ((dest & mask) >>> 0);
}

export function withCaptureRoute(config: VpnTunnelConfig, target: string): CaptureRouteOutcome {
  const skipped = (ip: string, reason: string): CaptureRouteOutcome => {
    return { config: config, added: false, target: ip, reason: reason };
  };
  if (typeof target !== 'string' || target.length === 0) {
    return skipped('', 'no-target');
  }
  const sep: number = target.lastIndexOf(':');
  if (sep <= 0 || sep === target.length - 1) {
    return skipped('', 'invalid-target');
  }
  const address: string = target.slice(0, sep);
  if (!isStrictTargetIpv4(address) || !isStrictTargetPort(target.slice(sep + 1))) {
    return skipped('', 'invalid-target');
  }
  for (let i = 0; i < config.routes.length; i++) {
    const route: VpnRouteConfig = config.routes[i];
    if (route.isExcludedRoute === true && ipv4InRoute(address, route)) {
      return skipped(address, 'target-excluded');
    }
  }
  const route: VpnRouteConfig = {
    destination: address,
    prefixLength: 32,
    // Same gateway/interface shape as every managed route (applyNetworkConfig)
    // and the tunnel-subnet entry: explicitly non-default, non-excluded.
    gateway: config.tunnelAddress,
    hasGateway: true,
    isDefaultRoute: false,
    isExcludedRoute: false
  };
  const routes: VpnRouteConfig[] = config.routes.slice();
  routes.push(route);
  const withRoute: VpnTunnelConfig = copyV6TailFields({
    tunnelAddress: config.tunnelAddress,
    tunnelPrefixLength: config.tunnelPrefixLength,
    interfaceName: config.interfaceName,
    routes: routes,
    dnsServers: config.dnsServers,
    searchDomains: config.searchDomains,
    mtu: config.mtu,
    peerEndpoint: config.peerEndpoint
  }, config);
  return { config: withRoute, added: true, target: address, reason: 'none' };
}

// --- S4 fix (2026-12-04): the v6 overlay NEXT HOP --------------------------
//
// OpenHarmony 7.0-Release `communication_netmanager_base` `network.cpp::
// UpdateNewRoutes` writes `gateway.address` into the VPN route table (table 98)
// UNCONDITIONALLY — it ignores `hasGateway` entirely — and the kernel
// (`fib6_nh_init`) then rejects a next hop that is the local address
// ("Gateway can not be a local address") or the unspecified address `::`
// ("Invalid gateway address"). netd sends the netlink message without reading
// the ACK, so the failure is SILENT and table 98 simply ends up without a v6
// route. The official Android/iOS VPN route APIs carry no gateway at all
// (on-link) and this platform cannot express that, so the only expressible
// next hop that both survives the kernel checks and stays inside the tunnel is
// a NON-LOCAL address of the tunnel /64: `<network>::1` — or `<network>::2`
// when the tunnel's own address is exactly `::1`.
//
// This is a LOCAL, minimal IPv6 parser/formatter (same acceptance as the
// self-check's pure module — 1..4 hex digits per group, one `::`, no zone id,
// no embedded IPv4). It is a local copy for the same reason as
// parseIpv4Octets above: this module stays import-free for the host fixtures.
function v6HexPart(text: string): number | null {
  if (text.length === 0 || text.length > 4) {
    return null;
  }
  let value: number = 0;
  for (let i = 0; i < text.length; i++) {
    const code: number = text.charCodeAt(i);
    let digit: number = -1;
    if (code >= 0x30 && code <= 0x39) {
      digit = code - 0x30;
    } else if (code >= 0x61 && code <= 0x66) {
      digit = code - 0x61 + 10;
    }
    if (digit < 0) {
      return null;
    }
    value = (value << 4) | digit;
  }
  return value & 0xffff;
}

function parseV6Address(text: string): number[] | null {
  const value: string = text.trim().toLowerCase();
  if (value.length === 0 || value.indexOf('%') >= 0 || value.indexOf('.') >= 0) {
    return null;
  }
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
  for (let i = 0; i < head.length; i++) {
    const group: number | null = v6HexPart(head[i]);
    if (group === null) {
      return null;
    }
    groups.push(group);
  }
  if (halves.length === 2) {
    const zeros: number = 8 - head.length - tail.length;
    if (zeros < 1) {
      return null;
    }
    for (let i = 0; i < zeros; i++) {
      groups.push(0);
    }
    for (let i = 0; i < tail.length; i++) {
      const group: number | null = v6HexPart(tail[i]);
      if (group === null) {
        return null;
      }
      groups.push(group);
    }
  }
  return groups.length === 8 ? groups : null;
}

// RFC 5952-ish rendering: lowercase, no leading zeros, longest zero run >= 2
// compressed. Only used for the next-hop text and comparisons.
function formatV6Groups(groups: number[]): string {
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
    hex.push((groups[g] & 0xffff).toString(16));
  }
  if (bestLen < 2) {
    return hex.join(':');
  }
  return `${hex.slice(0, bestStart).join(':')}::${hex.slice(bestStart + bestLen).join(':')}`;
}

function maskV6Groups(groups: number[], prefix: number): number[] {
  const out: number[] = [];
  for (let i = 0; i < 8; i++) {
    const base: number = i * 16;
    if (prefix <= base) {
      out.push(0);
    } else if (prefix >= base + 16) {
      out.push(groups[i] & 0xffff);
    } else {
      const keep: number = prefix - base;
      const mask: number = (0xffff << (16 - keep)) & 0xffff;
      out.push(groups[i] & mask);
    }
  }
  return out;
}

function v6PrefixLengthOf(text: string): number {
  if (text.length === 0 || text.length > 3) {
    return -1;
  }
  for (let i = 0; i < text.length; i++) {
    const code: number = text.charCodeAt(i);
    if (code < 0x30 || code > 0x39) {
      return -1;
    }
  }
  const value: number = Number(text);
  return value <= 128 ? value : -1;
}

function sameV6Text(a: string, b: string): boolean {
  const groupsA: number[] | null = parseV6Address(a);
  const groupsB: number[] | null = parseV6Address(b);
  if (groupsA !== null && groupsB !== null) {
    return formatV6Groups(groupsA) === formatV6Groups(groupsB);
  }
  return a.trim().toLowerCase() === b.trim().toLowerCase();
}

// The v6 overlay next hop (see the block comment above): a NON-LOCAL address
// inside the tunnel /64. '' when the config cannot yield one (no cidr/address,
// unparseable text, a /128 route with no host room, or a /127 whose only host
// address IS the tunnel address).
export function v6OverlayGatewayOf(config: VpnTunnelConfig): string {
  const cidr: string = typeof config.ownV6Cidr === 'string' ? config.ownV6Cidr : '';
  const tunnel: string = typeof config.tunnelAddressV6 === 'string' ? config.tunnelAddressV6 : '';
  const rawPrefix: number | undefined = config.tunnelPrefixLengthV6;
  const tunnelPrefix: number = typeof rawPrefix === 'number' &&
    Number.isInteger(rawPrefix) && rawPrefix >= 0 && rawPrefix <= 128
    ? rawPrefix : -1;
  let network: string = '';
  let prefix: number = -1;
  const slashAt: number = cidr.indexOf('/');
  if (slashAt > 0 && slashAt < cidr.length - 1) {
    const parsedPrefix: number = v6PrefixLengthOf(cidr.substring(slashAt + 1));
    if (parsedPrefix >= 0) {
      network = cidr.substring(0, slashAt);
      prefix = parsedPrefix;
    }
  }
  if (network.length === 0 && tunnel.length > 0) {
    network = tunnel;
    prefix = tunnelPrefix;
  }
  if (network.length === 0 || prefix < 0 || prefix >= 128) {
    return '';
  }
  const groups: number[] | null = parseV6Address(network);
  if (groups === null) {
    return '';
  }
  const masked: number[] = maskV6Groups(groups, prefix);
  const candidate: number[] = masked.slice();
  candidate[7] = candidate[7] | 1;
  const gateway: string = formatV6Groups(candidate);
  if (tunnel.length > 0 && sameV6Text(gateway, tunnel)) {
    // The tunnel address IS <network>::1: step to ::2 (a host bit only while
    // the prefix leaves bit 126 free).
    if (prefix >= 127) {
      return '';
    }
    const alt: number[] = masked.slice();
    alt[7] = alt[7] | 2;
    return formatV6Groups(alt);
  }
  return gateway;
}

// S4 (IPv6 overlay) — 2026-12-04 device trial: ON-LINK v6 overlay routes.
//
// Device evidence that motivated it: NetManager already registered the VPN
// network's v6 address and its connected /64 route (the read-back shows them),
// yet the application's own v6 traffic never entered the TUN (a browser fetch
// of fd2a:…:dead:beef produced ZERO v6 frames while the v4 control did), and
// the platform logged, at create time, "No same IPv6 address found and route
// not removed, remove IPv6 route by family". The one variable the shell still
// controls is the ROUTE SHAPE: the previous mapping declared every overlay v6
// route with a next hop (gateway = the v6 tunnel address). This constant
// switches every NON-excluded family-2 overlay route to the ON-LINK shape:
// `hasGateway: false` + the unspecified address `::` (NetAddress is a required
// field, so it is filled with the unspecified address, family 2).
//
// Scope: v4 routes and v6 EXCLUSION routes keep their ORIGINAL gateway and
// family (H3③ — the endpoint-freeze map predates the overlay). Set this to
// false for a one-line rollback to the gateway-bearing mapping.
//
// 2026-12-04 真机：on-link 形态同样不使应用 v6 流量进入 VPN（见
// docs/ipv6-overlay-design.md §3.7.2），故恢复带网关形态以与 v4 路由形状一致。
// 恢复后的“带网关”不是隧道地址本身：netmanager 无条件把 gateway.address 当
// 下一跳装进 table 98，内核拒绝本机地址与 `::`，所以下一跳取
// `v6OverlayGatewayOf(config)`（隧道 /64 内一个非本机地址，见上方 fix 段）。
export const V6_OVERLAY_ROUTE_ON_LINK: boolean = false;

// Maps the client configuration onto the platform VpnConfig exactly in the
// spike-verified MR4 field shapes. Non-excluded routes omit isExcludedRoute
// (platform default false) to stay byte-shape identical to the verified MR4
// literals; excluded routes set it explicitly.
//
// S2 DIAGNOSTIC SWITCH (default OFF): `blockedApplications` is written ONLY
// when the caller passes a non-empty list — an absent switch leaves the field
// ABSENT (never an empty array), which keeps the submitted document
// byte-shape identical to the pre-switch mapper output. `trustedApplications`
// is never set (the two lists are mutually exclusive per the SDK); the
// Huawei-supported use is the SELF bundle name, see the caller
// (NetBirdVpnExtensionAbility.diagBlockedApplicationList).
export function buildPlatformVpnConfig(config: VpnTunnelConfig,
  blockedApplications?: string[], trustedApplications?: string[]): vpnExtension.VpnConfig {
  if (blockedApplications !== undefined && blockedApplications.length > 0 &&
    trustedApplications !== undefined && trustedApplications.length > 0) {
    throw new Error('trusted-and-blocked-applications-conflict');
  }
  const address: vpnExtension.LinkAddress = {
    address: { address: config.tunnelAddress, family: 1 },
    prefixLength: config.tunnelPrefixLength
  };
  // S3 (IPv6 overlay): the SECOND LinkAddress exists ONLY when the config
  // carries a usable v6 interface address + prefix. `isIPv6Accepted` is the
  // SDK's explicit IPv6 declaration (default false) and is set together with
  // it. No v6 input => addresses stays one entry and no new key appears
  // anywhere.
  const addresses: vpnExtension.LinkAddress[] = [address];
  let v6AddressAccepted: boolean = false;
  // Narrowed once (see the applyNetworkConfig note): the same typed locals
  // decide the second LinkAddress and whether the config is in v6 mode.
  const v6TunnelAddress: string =
    typeof config.tunnelAddressV6 === 'string' ? config.tunnelAddressV6 : '';
  const rawV6Prefix: number | undefined = config.tunnelPrefixLengthV6;
  const v6TunnelPrefix: number = typeof rawV6Prefix === 'number' &&
    Number.isInteger(rawV6Prefix) && rawV6Prefix >= 0 && rawV6Prefix <= 128
    ? rawV6Prefix : -1;
  if (v6TunnelAddress.length > 0 && v6TunnelPrefix >= 0) {
    const addressV6: vpnExtension.LinkAddress = {
      address: { address: v6TunnelAddress, family: 2 },
      prefixLength: v6TunnelPrefix
    };
    addresses.push(addressV6);
    v6AddressAccepted = true;
  }
  // S4 fix (2026-12-04): the v6 overlay next hop, computed ONCE. netmanager
  // passes `gateway.address` to table 98 as the next hop regardless of
  // `hasGateway`, and the kernel rejects a local address or `::` as a gateway —
  // so every overlay v6 route below uses an in-/64 NON-LOCAL address.
  const overlayV6Gateway: string = v6OverlayGatewayOf(config);
  const routes: vpnExtension.RouteInfo[] = [];
  for (let i = 0; i < config.routes.length; i++) {
    const routeConfig: VpnRouteConfig = config.routes[i];
    // N2-H: an IPv6 exclusion destination (a /128 freeze of a v6 endpoint)
    // must carry family 2 (NetAddress family: 1 = IPv4 default, 2 = IPv6).
    // S3: an explicit `family` now wins; the historical "destination text
    // contains ':'" rule stays as the fallback for every entry without it.
    const destinationFamily: number = routeFamilyOf(routeConfig);
    // S3 R5 — two v6 route classes, TWO different mappings:
    //  * EXCLUDED routes keep the ORIGINAL gateway and its family (today's
    //    literal `family: 1`): the endpoint-freeze set predates the overlay,
    //    and re-familising it would change the off-state v6 exclusion shape
    //    (H3③). The same holds for `hasGateway`.
    //  * OVERLAY routes (non-excluded) with family 2 take
    //    `v6OverlayGatewayOf(config)` — a NON-LOCAL address inside the tunnel
    //    /64 (`<network>::1`, or `::2` when the tunnel address is `::1`) —
    //    with family 2 and `hasGateway: true`. The fix (2026-12-04): netmanager
    //    writes gateway.address into table 98 as the next hop regardless of
    //    hasGateway, and the kernel rejects a local address / `::` as gateway,
    //    so neither the tunnel address nor `::` can be used. While
    //    V6_OVERLAY_ROUTE_ON_LINK is true the on-link shape (`hasGateway:
    //    false`, gateway `::`) stays available as a one-constant experiment.
    const excluded: boolean = routeConfig.isExcludedRoute === true;
    let gatewayAddress: string = routeConfig.gateway;
    let gatewayFamily: number = 1;
    let hasGateway: boolean = routeConfig.hasGateway;
    if (!excluded && destinationFamily === 2) {
      gatewayFamily = 2;
      if (V6_OVERLAY_ROUTE_ON_LINK) {
        gatewayAddress = '::';
        hasGateway = false;
      } else if (overlayV6Gateway.length > 0) {
        gatewayAddress = overlayV6Gateway;
        hasGateway = true;
      } else if (v6TunnelAddress.length > 0) {
        gatewayAddress = v6TunnelAddress;
      }
    }
    const route: vpnExtension.RouteInfo = {
      interface: config.interfaceName,
      destination: {
        address: { address: routeConfig.destination, family: destinationFamily },
        prefixLength: routeConfig.prefixLength
      },
      gateway: { address: gatewayAddress, family: gatewayFamily },
      hasGateway: hasGateway,
      isDefaultRoute: routeConfig.isDefaultRoute
    };
    if (excluded) {
      route.isExcludedRoute = true;
    }
    routes.push(route);
  }
  // Field insertion order is the submitted-document shape the host checks
  // pin (addresses, routes, dnsAddresses, mtu, …): declare the two mandatory
  // fields, then add `dnsAddresses` only when the config actually carries a
  // server. The N2 evidence generation carries none (NetBirdN2Evidence
  // decision (a)), so the field stays ABSENT there instead of submitting an
  // empty array; every ordinary config keeps at least the deployment default
  // (`8.8.8.8`), so its byte shape is unchanged.
  const vpnConfig: vpnExtension.VpnConfig = {
    addresses: addresses,
    routes: routes
  };
  if (config.dnsServers.length > 0) {
    vpnConfig.dnsAddresses = config.dnsServers;
  }
  if (config.searchDomains !== undefined && config.searchDomains.length > 0) {
    vpnConfig.searchDomains = config.searchDomains.slice();
  }
  vpnConfig.mtu = config.mtu;
  // S3: declared only for a submitted v6 interface address (tail position
  // keeps every pre-S3 key where it was).
  if (v6AddressAccepted) {
    vpnConfig.isIPv6Accepted = true;
    // S4 fix (2026-12-04): netmanager's ParseAddrRouteParams overwrites
    // `isAcceptIPv4_` with the LAST address' family flag, so declaring only
    // `isIPv6Accepted` leaves the IPv4 flag at false (the VPN would accept v6
    // only). Declare the v4 flag explicitly whenever a v6 interface address is
    // submitted; the v4-only / off path never sets it (byte shape unchanged).
    vpnConfig.isIPv4Accepted = true;
  }
  // S2 (see the doc comment): present ONLY when a non-empty list was passed.
  if (blockedApplications !== undefined && blockedApplications.length > 0) {
    vpnConfig.blockedApplications = blockedApplications;
  }
  if (trustedApplications !== undefined && trustedApplications.length > 0) {
    vpnConfig.trustedApplications = trustedApplications;
  }
  return vpnConfig;
}

// ---------------------------------------------------------------------------
// S3 (IPv6 overlay): v6 probe, v4-only fallback and small predicates.
// ---------------------------------------------------------------------------

// The v6-overlay platform probe (diag ticket `v6_overlay_probe`, default
// false; NetBirdVpnExtensionAbility owns the switch and logs the lines). The
// values are deliberately obvious test literals — an address inside
// fd00::/8 (ULA) and a destination that is NOT the probe address's own /64,
// so the platform's auto-generated connected route cannot be mistaken for the
// explicitly submitted one. FIRST ROUND: no `::/0` (a v6 default route over a
// data plane that cannot carry v6 would black-hole all device v6 traffic).
export const V6_PROBE_ADDRESS: string = 'fdff::1';
export const V6_PROBE_PREFIX_LENGTH: number = 64;
export const V6_PROBE_ROUTE_DESTINATION: string = 'fdff:ffff::';
export const V6_PROBE_ROUTE_PREFIX_LENGTH: number = 64;
export const V6_PROBE_ROUTE_SOURCE: string = 'v6-probe';

// Does this config carry ANY v6 tunnel input? (The four tail fields are the
// only v6 inputs; an existing v6 EXCLUSION route alone is pre-S3 behaviour and
// must not count — it must not change a single log line or platform byte.)
export function hasV6Config(config: VpnTunnelConfig): boolean {
  return config.tunnelAddressV6 !== undefined ||
    config.tunnelPrefixLengthV6 !== undefined ||
    config.ownV6Cidr !== undefined ||
    config.v6Gen !== undefined;
}

// The number of v6 OVERLAY routes actually submitted (non-excluded entries
// whose family resolves to 2 — the `::/0` pair included). Exclusions are the
// separate endpoint-freeze map and are not counted here.
export function v6OverlayRouteCount(config: VpnTunnelConfig): number {
  let count: number = 0;
  for (let i = 0; i < config.routes.length; i++) {
    const route: VpnRouteConfig = config.routes[i];
    if (route.isExcludedRoute !== true && routeFamilyOf(route) === 2) {
      count++;
    }
  }
  return count;
}

// S4 (IPv6 overlay): the declared v6 OVERLAY routes of the config the shell is
// about to submit — the capture self-check's target set (one probe destination
// per entry). Same predicate as v6OverlayRouteCount (non-excluded + family 2);
// endpoint exclusions are NOT probed (they are the freeze map, not overlay
// forwarding), and the `::/0` exit pair entry IS probed (it is the one route
// that must capture a v6 default destination). `network` is the destination
// text exactly as submitted (`fd2a:…::` without the slash form), so the caller
// can pair it with `prefixLength`.
export interface V6OverlayRouteEntry {
  network: string;
  prefixLength: number;
}

export function v6OverlayRoutes(config: VpnTunnelConfig): V6OverlayRouteEntry[] {
  const out: V6OverlayRouteEntry[] = [];
  for (let i = 0; i < config.routes.length; i++) {
    const route: VpnRouteConfig = config.routes[i];
    if (route.isExcludedRoute === true || routeFamilyOf(route) !== 2) {
      continue;
    }
    out.push({ network: route.destination, prefixLength: route.prefixLength });
  }
  return out;
}

// Merge the v6 probe into `config` (S3 §3.7, independent non-gate diagnostic).
// Pure and idempotent: the probe address/prefix replace whatever v6 address
// the config carried (the probe is an isolated one-shot diagnosis, never a
// production dual-stack configuration) and the ONE probe route is appended
// once. It never adds a `::/0`.
export function withV6ProbeConfig(config: VpnTunnelConfig): VpnTunnelConfig {
  const routes: VpnRouteConfig[] = config.routes.slice();
  let present: boolean = false;
  for (let i = 0; i < routes.length; i++) {
    if (routes[i].destination === V6_PROBE_ROUTE_DESTINATION &&
      routes[i].prefixLength === V6_PROBE_ROUTE_PREFIX_LENGTH &&
      routeFamilyOf(routes[i]) === 2) {
      present = true;
      break;
    }
  }
  if (!present) {
    const probe: VpnRouteConfig = {
      destination: V6_PROBE_ROUTE_DESTINATION,
      prefixLength: V6_PROBE_ROUTE_PREFIX_LENGTH,
      gateway: V6_PROBE_ADDRESS,
      hasGateway: true,
      isDefaultRoute: false,
      isExcludedRoute: false,
      family: 2,
      source: V6_PROBE_ROUTE_SOURCE
    };
    routes.push(probe);
  }
  const probed: VpnTunnelConfig = {
    tunnelAddress: config.tunnelAddress,
    tunnelPrefixLength: config.tunnelPrefixLength,
    interfaceName: config.interfaceName,
    routes: routes,
    dnsServers: config.dnsServers,
    searchDomains: config.searchDomains,
    mtu: config.mtu,
    peerEndpoint: config.peerEndpoint
  };
  copyV6TailFields(probed, config);
  probed.tunnelAddressV6 = V6_PROBE_ADDRESS;
  probed.tunnelPrefixLengthV6 = V6_PROBE_PREFIX_LENGTH;
  return probed;
}

// H4 (no partial fallback): the v4-only rebuild source. Every v6 TAIL field
// is removed and every v6 desired route (explicit family 2, or the legacy
// ':' inference) is filtered out — the v6 interface address, the v6 subnet
// route, `::/0` AND any v6 overlay route the map rendered. Everything else is
// copied verbatim, so applying this snapshot yields the exact pre-S3 v4
// configuration (byte-identical to the off-state baseline).
export function withoutV6NetworkConfig(net: CoreNetworkConfig): CoreNetworkConfig {
  const out: CoreNetworkConfig = { available: net.available };
  if (net.reason !== undefined) { out.reason = net.reason; }
  if (net.serial !== undefined) { out.serial = net.serial; }
  if (net.address !== undefined) { out.address = net.address; }
  if (net.address_prefix_len !== undefined) { out.address_prefix_len = net.address_prefix_len; }
  if (net.interface_dns !== undefined) { out.interface_dns = net.interface_dns; }
  if (net.routes !== undefined && net.routes !== null) {
    const v4Routes: CoreRouteEntry[] = [];
    for (let i = 0; i < net.routes.length; i++) {
      const route: CoreRouteEntry = net.routes[i];
      const explicitFamily: number | undefined = route.family;
      const family: number = explicitFamily === 1 || explicitFamily === 2
        ? explicitFamily
        : (route.network.indexOf(':') >= 0 ? 2 : 1);
      if (family !== 2) {
        v4Routes.push(route);
      }
    }
    out.routes = v4Routes;
  }
  if (net.dns !== undefined) { out.dns = net.dns; }
  if (net.peer_count !== undefined) { out.peer_count = net.peer_count; }
  if (net.peers !== undefined) { out.peers = net.peers; }
  if (net.default_route !== undefined) { out.default_route = net.default_route; }
  if (net.signal !== undefined) { out.signal = net.signal; }
  if (net.stuns !== undefined) { out.stuns = net.stuns; }
  if (net.fqdn !== undefined) { out.fqdn = net.fqdn; }
  if (net.mtu !== undefined) { out.mtu = net.mtu; }
  return out;
}

// H4 (the recreate leg's in-place fallback): the TUNNEL-CONFIG-layer form of
// withoutV6NetworkConfig. The recreate leg's `merged` has already been through
// the shared merge + pipeline (default-route gate, tunnel-subnet route, probe),
// so stripping the four v6 tail fields and every NON-EXCLUDED family-2 route
// leaves EXACTLY the list that same pipeline would have produced from
// `applyNetworkConfig(base, withoutV6NetworkConfig(net))`: nothing else in the
// pipeline reads a v6 field, and every v4/exclusion entry is kept verbatim.
// (run-v6-overlay V7 pins that equivalence byte for byte.)
// Existing v6 EXCLUSION entries (endpoint freezes) are NOT touched: they are
// pre-S3 behaviour and must survive the degradation (H3③).
export function withoutV6Config(config: VpnTunnelConfig): VpnTunnelConfig {
  const routes: VpnRouteConfig[] = [];
  for (let i = 0; i < config.routes.length; i++) {
    const route: VpnRouteConfig = config.routes[i];
    if (route.isExcludedRoute !== true && routeFamilyOf(route) === 2) {
      continue; // v6 overlay route (v6 subnet / ::/0 / probe): no residual entry
    }
    routes.push(route);
  }
  const out: VpnTunnelConfig = {
    tunnelAddress: config.tunnelAddress,
    tunnelPrefixLength: config.tunnelPrefixLength,
    interfaceName: config.interfaceName,
    routes: routes,
    dnsServers: config.dnsServers,
    searchDomains: config.searchDomains,
    mtu: config.mtu,
    peerEndpoint: config.peerEndpoint
  };
  // The four v6 tail fields are deliberately NOT copied.
  return out;
}
