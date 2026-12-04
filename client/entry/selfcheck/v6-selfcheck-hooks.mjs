// SPDX-License-Identifier: AGPL-3.0-or-later
// Loader-side hooks for run-v6-selfcheck.mts ONLY (host-side fixture).
//
// Same principle as route-check-hooks.mjs / keep-alive-hooks.mjs: the REAL
// production modules are staged BYTE-FOR-BYTE into one OS-temp directory and
// driven under plain node; only the platform seams are resolved here.
//
//   - @ohos.file.fs -> a FUNCTIONAL stub over the real node fs configured on
//     globalThis.__NB_V6, so NetBirdIpv6Store's whole atomic path (open / read /
//     write / fsync / close / rename / unlink and the missing-file business code
//     13900002) runs against real bytes in a real directory, and every path the
//     store asks for is recorded (the path-whitelist proof).
//   - @ohos.util -> the TextEncoder/TextDecoder pair backed by node's.
//   - libnetbird_core.so -> a FUNCTIONAL NAPI stub for the S4 exports under test
//     (connectorSetDisableIpv6 / connectorV6NoRoute): the test scripts their
//     answers and records the arguments, which is how the wrappers' projection
//     and the "missing export => null" contract are driven.
//   - @ohos.net.connection -> a FUNCTIONAL NetManager stub over the test's own
//     scripted networks (`__NB_V6.netmgr`): getAllNets / getConnectionProperties
//     are the two promise APIs the v6 self-check's read-back calls (the address
//     and routes the platform "installed" are scripted per netId, and every
//     call is recorded so "only /64 => no NetManager read" is observable).
//   - @ohos.hilog -> a recorder (no line is ever printed).
//   - './NetBirdConnector' and './NetBirdEndpointExclusion' -> the tiny shims
//     the staged modules need for their TYPE-ONLY named imports after node's
//     type stripping erases the interfaces (same trick as route-check-hooks).
//   - every other @ohos.* -> an empty module (never called by the paths tested).
//
// No module under test is ever rewritten.

import { existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const FS = 'data:text/javascript,' + encodeURIComponent(
  'const st = () => globalThis.__NB_V6;\n' +
  'const handles = new Map(); let nextFd = 10;\n' +
  'const modes = { READ_ONLY: 0, READ_WRITE: 2, CREATE: 64, TRUNC: 512 };\n' +
  'const api = { OpenMode: modes,\n' +
  // fix (0.0.63): the store gates its open behind accessSync, so the stub must
  // answer it from the REAL fs and every open must be countable (a missing
  // doorbell file must produce ZERO opens).
  ' accessSync(path) { return st().existsSync(path); },\n' +
  ' async open(path, mode) { st().paths.push(path);\n' +
  '  st().fsOpenCalls = (st().fsOpenCalls || 0) + 1;\n' +
  '  st().openPaths.push(path);\n' +
  '  const flags = mode === 0 ? "r" : "w+";\n' +
  '  try { const h = await st().nodeFs.open(path, flags); const fd = nextFd++;\n' +
  '   handles.set(fd, h); return { fd: fd }; }\n' +
  '  catch (e) { if (e.code === "ENOENT") { const err = new Error("no such file");\n' +
  '   err.code = 13900002; throw err; } throw e; } },\n' +
  ' async read(fd, arrayBuffer, opts) { const h = handles.get(fd);\n' +
  '  const target = Buffer.from(arrayBuffer);\n' +
  '  const r = await h.read(target, opts.offset, opts.length, opts.offset);\n' +
  '  return r.bytesRead; },\n' +
  ' async write(fd, bytes) { const h = handles.get(fd); const data = Buffer.from(bytes);\n' +
  '  const r = await h.write(data, 0, data.length, 0); return r.bytesWritten; },\n' +
  ' async fsync(fd) { await handles.get(fd).sync(); },\n' +
  ' async close(file) { const h = handles.get(file.fd); handles.delete(file.fd);\n' +
  '  if (h !== undefined) { await h.close(); } },\n' +
  ' async rename(from, to) { await st().nodeFs.rename(from, to); },\n' +
  ' async unlink(path) { try { await st().nodeFs.unlink(path); }\n' +
  '  catch (e) { if (e.code === "ENOENT") { const err = new Error("no such file");\n' +
  '   err.code = 13900002; throw err; } throw e; } }\n' +
  '};\nexport default api;');

const UTIL = 'data:text/javascript,' + encodeURIComponent(
  'class TextEncoder { encode(s) { return new globalThis.TextEncoder().encode(s); } }\n' +
  'class Decoder { constructor(enc, opts) { this.d = new globalThis.TextDecoder(enc, opts); }\n' +
  ' decodeToString(b) { return this.d.decode(b); } }\n' +
  'export default { TextEncoder, TextDecoder: { create(enc, opts) {\n' +
  ' return new Decoder(enc, opts); } } };');

// The S4 NAPI seams under test, plus the S3 receipt the fail sequence names (so
// the test can assert the documented "receipt(false) then fallback" order
// through the REAL wrapper). The answers are scripted per test.
const CORE = 'data:text/javascript,' + encodeURIComponent(
  'const st = () => globalThis.__NB_V6;\n' +
  'const api = {\n' +
  ' connectorSetDisableIpv6(disable) {\n' +
  '  const s = st(); s.setDisableCalls.push(disable);\n' +
  '  if (s.setDisableThrows) { throw new Error("missing-export"); }\n' +
  '  return s.setDisableAnswer; },\n' +
  ' connectorV6NoRoute() {\n' +
  '  const s = st(); s.noRouteCalls++;\n' +
  '  if (s.noRouteThrows) { throw new Error("missing-export"); }\n' +
  '  return s.noRouteAnswer; },\n' +
  ' connectorPlatformV6Receipt(gen, ok) {\n' +
  '  const s = st(); s.receiptCalls.push({ gen: gen, ok: ok });\n' +
  '  if (s.receiptThrows) { throw new Error("missing-export"); }\n' +
  '  return s.receiptAnswer; },\n' +
  ' connector_status() { return st().statusAnswer; }\n' +
  '};\nexport default api;');

const HILOG = 'data:text/javascript,' + encodeURIComponent(
  'const st = () => globalThis.__NB_V6;\n' +
  'const push = (level, domain, tag, format, ...args) => {\n' +
  ' st().hilog.push({ level: level, tag: tag, format: format, args: args }); };\n' +
  'export default { info: (...a) => push("info", ...a), warn: (...a) => push("warn", ...a),\n' +
  ' error: (...a) => push("error", ...a), debug: (...a) => push("debug", ...a) };');

// The NetManager read-back seam of NetBirdConnector.readVpnTunConnectionProps:
// the two PROMISE APIs the 2026-12-04 contract names (`getAllNets` ->
// `getConnectionProperties` per handle). The test scripts the handles and their
// ConnectionProperties; every call is recorded in order, so "no NetManager
// read" and "the vpn-tun net was the one looked at" are both observable.
const CONNECTION = 'data:text/javascript,' + encodeURIComponent(
  'const st = () => globalThis.__NB_V6;\n' +
  'const api = {\n' +
  ' async getAllNets() { const s = st(); s.netmgr.calls.push("getAllNets");\n' +
  '  if (s.netmgr.getAllNetsThrows) { const e = new Error("netmgr-api");\n' +
  '   e.code = 201; throw e; }\n' +
  '  return s.netmgr.handles; },\n' +
  ' async getConnectionProperties(handle) { const s = st();\n' +
  '  s.netmgr.calls.push("getConnectionProperties:" + handle.netId);\n' +
  '  if (s.netmgr.propsThrows) { const e = new Error("netmgr-api");\n' +
  '   e.code = 2100002; throw e; }\n' +
  '  const p = s.netmgr.props[handle.netId];\n' +
  '  if (p === undefined) { const e = new Error("netmgr-api");\n' +
  '   e.code = 2100001; throw e; }\n' +
  '  return p; }\n' +
  '};\nexport default api;');

// Type-only named imports survive as ESM bindings after node type-stripping, so
// the staged modules need these placeholder bindings (they are never called).
const CONNECTOR_SHIM = 'data:text/javascript,' + encodeURIComponent(
  'export const CoreNetworkConfig = undefined;\n' +
  'export const CoreRouteEntry = undefined;\n' +
  'export default { ConnectorStatusResult: undefined };');

const EXCLUSION_SHIM = 'data:text/javascript,' + encodeURIComponent(
  'export const DnsDerivationInput = undefined;\n' +
  'export const DnsDerivationResult = undefined;\n' +
  'export const DnsNetProbe = undefined;\n' +
  'export const DnsPlatformNetAddress = undefined;\n' +
  'export const StunUriEntry = undefined;\n' +
  'export const ExcludedRouteEntry = undefined;\n' +
  'export function deriveDnsEndpointExclusions() { return []; }\n' +
  'export function emptyDnsNetProbe() { return {}; }\n' +
  'export function isPhysicalNetEvidence() { return false; }\n' +
  'export function mergeExcludedRouteEntries(a) { return a; }');

const EMPTY = 'data:text/javascript,export%20default%20%7B%7D%3B';

const STUBS = new Map([
  ['@ohos.file.fs', FS],
  ['@ohos.util', UTIL],
  ['@ohos.hilog', HILOG],
  ['libnetbird_core.so', CORE],
  ['@ohos.net.vpnExtension', EMPTY],
  ['@ohos.net.connection', CONNECTION],
  ['@ohos.resourceManager', EMPTY],
  ['./NetBirdConnector', CONNECTOR_SHIM],
  ['./NetBirdEndpointExclusion', EXCLUSION_SHIM]
]);

// The staged modules import their siblings the ArkTS way (no file extension),
// which node's ESM resolver refuses; the staged directory is the only place this
// rule applies and the module under test stays byte-identical.
export function resolve(specifier, context, next) {
  const url = STUBS.get(specifier);
  if (url !== undefined) {
    return { url: url, shortCircuit: true };
  }
  if (specifier.startsWith('.') && typeof context.parentURL === 'string' &&
    context.parentURL.startsWith('file:')) {
    try {
      const candidate = join(dirname(fileURLToPath(context.parentURL)), specifier + '.ts');
      if (existsSync(candidate)) {
        return { url: pathToFileURL(candidate).href, shortCircuit: true };
      }
    } catch (ignored) {
      // fall through to the default resolver
    }
  }
  return next(specifier, context);
}
