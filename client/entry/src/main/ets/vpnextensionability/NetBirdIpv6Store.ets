/* SPDX-License-Identifier: AGPL-3.0-or-later */
// Copyright (C) 2026 NetBird HarmonyOS contributors
//
// S4 (IPv6 overlay) shell-side PERSISTENCE for the experimental IPv6 switch
// (`docs/ipv6-overlay-design.md` v3.1 §3.6 / §3.6.1, decision D2: the switch is
// PROVIDED and ships OFF).
//
// Two documents, both under the shared app-private filesDir (the UIAbility and
// the VpnExtension read the SAME bytes — the extension's start leg and the
// page's switch must never see different values):
//
//   netbird-ipv6-overlay.json          the persisted switch
//     {"v":1,"enabled":false}          absent/corrupt/wrong-type = OFF (default)
//     `enabled` is the product switch: true = IPv6 overlay requested. The core
//     start key is the NEGATION (`disable_ipv6 = !enabled`, omitted = true =
//     OFF, T0 D2).
//
//   netbird-ipv6-switch-request.json   UI -> VPE runtime-toggle doorbell
//     {"v":1,"id":"<unique>","management_url":"<server>","enabled":<bool>,
//      "ts":<unix-ms>}
//     A runtime change needs the process that HOLDS the connector (the VPE) to
//     call `connectorSetDisableIpv6`; the page only persists + rings. The
//     document is retained (no cross-process unlink race) and the reader
//     latches the id, exactly like the route-apply mailbox; `ts` bounds how long
//     a leftover from a previous session may be acted on.
//
// SCOPE RULES (same discipline as NetBirdKeepAliveStore):
// - nothing here touches the device config, the setup key or the route
//   documents; the path whitelist can only ever name the four files above
//   (each document plus its `.tmp` sibling);
// - a missing/unreadable/oversized/corrupt document is the DEFAULT (OFF) or
//   "no request" — never an error dialog;
// - writes are atomic (temp + fsync + rename) and report success as a boolean,
//   so a failed write can never break the switch's own runtime effect.

import fs from '@ohos.file.fs';
import util from '@ohos.util';

export const IPV6_OVERLAY_FILE: string = 'netbird-ipv6-overlay.json';
export const IPV6_SWITCH_REQUEST_FILE: string = 'netbird-ipv6-switch-request.json';
export const IPV6_OVERLAY_DOCUMENT_VERSION: number = 1;
export const IPV6_SWITCH_REQUEST_VERSION: number = 1;
// The documents are tiny; the bound only refuses an absurd file instead of
// allocating for it.
export const MAX_IPV6_DOCUMENT_BYTES: number = 4096;
// D2: first batch ships OFF. Never change this default without a product
// decision — the core's own `disable_ipv6` default is the same `true`.
export const IPV6_OVERLAY_DEFAULT_ENABLED: boolean = false;
// A runtime toggle request older than this is a leftover from a previous
// session: it is ignored (never replayed against a NEW connection). Same
// freshness discipline as the logout ticket.
export const IPV6_SWITCH_REQUEST_MAX_AGE_MS: number = 30000;
const TEMP_SUFFIX: string = '.tmp';

interface StoredIpv6Overlay {
  v: number;
  enabled: boolean;
}

export interface Ipv6SwitchRequest {
  v: number;
  id: string;
  management_url: string;
  enabled: boolean;
  ts: number;
}

// The path whitelist: only this module's own documents and their temp siblings.
function pathFor(filesDir: string, basename: string): string {
  if (filesDir.length === 0 || filesDir.endsWith('/') ||
    (basename !== IPV6_OVERLAY_FILE && basename !== IPV6_SWITCH_REQUEST_FILE &&
      basename !== IPV6_OVERLAY_FILE + TEMP_SUFFIX &&
      basename !== IPV6_SWITCH_REQUEST_FILE + TEMP_SUFFIX)) {
    throw new Error('ipv6-store-unavailable');
  }
  return `${filesDir}/${basename}`;
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const copy: Uint8Array = new Uint8Array(bytes.length);
  copy.set(bytes);
  return copy.buffer;
}

function decodeUtf8(bytes: Uint8Array): string {
  return util.TextDecoder.create('utf-8', { fatal: true }).decodeToString(bytes);
}

// Bounded read; null for "nothing to read" (absent, unreadable, oversized or
// not UTF-8) — every one of those means the caller's default, never an error.
async function readTextBounded(path: string): Promise<string | null> {
  let file: fs.File | null = null;
  const buffer: ArrayBuffer = new ArrayBuffer(MAX_IPV6_DOCUMENT_BYTES + 1);
  let total: number = 0;
  try {
    file = await fs.open(path, fs.OpenMode.READ_ONLY);
    while (total < buffer.byteLength) {
      const count: number = await fs.read(file.fd, buffer,
        { offset: total, length: buffer.byteLength - total });
      if (count <= 0) {
        break;
      }
      total += count;
    }
  } catch (error) {
    return null;
  } finally {
    if (file !== null) {
      try {
        await fs.close(file);
      } catch (ignored) {
        // The primary result is preserved; a close failure carries no data.
      }
    }
  }
  if (total > MAX_IPV6_DOCUMENT_BYTES) {
    return null;
  }
  try {
    return decodeUtf8(new Uint8Array(buffer, 0, total));
  } catch (error) {
    return null;
  }
}

async function writeAtomicText(filesDir: string, basename: string,
  text: string): Promise<void> {
  const path: string = pathFor(filesDir, basename);
  const tempPath: string = pathFor(filesDir, basename + TEMP_SUFFIX);
  const bytes: Uint8Array = new util.TextEncoder().encode(text);
  let file: fs.File | null = null;
  let renamed: boolean = false;
  try {
    file = await fs.open(tempPath, fs.OpenMode.READ_WRITE | fs.OpenMode.CREATE | fs.OpenMode.TRUNC);
    const written: number = await fs.write(file.fd, toArrayBuffer(bytes));
    if (written !== bytes.length) {
      throw new Error('ipv6-store-short-write');
    }
    await fs.fsync(file.fd);
    await fs.close(file);
    file = null;
    await fs.rename(tempPath, path);
    renamed = true;
  } finally {
    if (file !== null) {
      try {
        await fs.close(file);
      } catch (ignored) {
        // Preserve the write failure; never expose SDK paths or messages.
      }
    }
    if (!renamed) {
      try {
        await fs.unlink(tempPath);
      } catch (ignored) {
        // The temp path may never have existed (open failed); the write
        // failure itself is already reported to the caller.
      }
    }
  }
}

// The switch's stored value. Never throws: anything that is not the exact,
// known, well-formed document is the default (OFF).
export async function loadIpv6OverlayEnabled(filesDir: string): Promise<boolean> {
  let text: string | null = null;
  try {
    text = await readTextBounded(pathFor(filesDir, IPV6_OVERLAY_FILE));
  } catch (error) {
    return IPV6_OVERLAY_DEFAULT_ENABLED;
  }
  if (text === null) {
    return IPV6_OVERLAY_DEFAULT_ENABLED;
  }
  try {
    const doc: StoredIpv6Overlay = JSON.parse(text) as StoredIpv6Overlay;
    if (doc === null || doc === undefined) {
      return IPV6_OVERLAY_DEFAULT_ENABLED;
    }
    if (doc.v !== IPV6_OVERLAY_DOCUMENT_VERSION) {
      return IPV6_OVERLAY_DEFAULT_ENABLED;
    }
    if (typeof doc.enabled !== 'boolean') {
      return IPV6_OVERLAY_DEFAULT_ENABLED;
    }
    return doc.enabled;
  } catch (error) {
    return IPV6_OVERLAY_DEFAULT_ENABLED;
  }
}

// Persist the switch. true = the document is on disk (temp + fsync + rename);
// false = nothing was written and the previous document is untouched.
export async function saveIpv6OverlayEnabled(filesDir: string,
  enabled: boolean): Promise<boolean> {
  const text: string =
    `{"v":${IPV6_OVERLAY_DOCUMENT_VERSION},"enabled":${enabled ? 'true' : 'false'}}`;
  try {
    await writeAtomicText(filesDir, IPV6_OVERLAY_FILE, text);
    return true;
  } catch (error) {
    // A refused path (the whitelist above) and a device IO failure are the
    // same answer to the caller: the switch keeps its runtime effect.
    return false;
  }
}

// Serialize ONE runtime toggle request. Pure (no IO) so the page and the
// selfcheck build the identical document.
export function serializeIpv6SwitchRequest(id: string, managementUrl: string,
  enabled: boolean, ts: number): string {
  const doc: Ipv6SwitchRequest = {
    v: IPV6_SWITCH_REQUEST_VERSION,
    id: id,
    management_url: managementUrl,
    enabled: enabled,
    ts: ts
  };
  return JSON.stringify(doc);
}

// Write the runtime toggle doorbell (best-effort: false on any failure; the
// persisted switch is the truth and is applied at the next start either way).
export async function writeIpv6SwitchRequest(filesDir: string, id: string,
  managementUrl: string, enabled: boolean, ts: number): Promise<boolean> {
  try {
    await writeAtomicText(filesDir, IPV6_SWITCH_REQUEST_FILE,
      serializeIpv6SwitchRequest(id, managementUrl, enabled, ts));
    return true;
  } catch (error) {
    return false;
  }
}

// Read the retained request. null = no request / unreadable / malformed (the
// VPE answers "nothing to do" and never guesses a value). The caller owns the
// id latch and the freshness bound.
//
// fix (0.0.63, 2026-12-04): the VPE polls this doorbell every 500 ms, so a
// MISSING file must not reach fs.open — the platform then logs
// `file_api: Failed to open file for libuv error -2` on EVERY attempt and the
// device log fills up (device-verified: the phone produced it continuously
// until the user had opened the switch once, which created the file). Same
// access-before-open discipline as NetBirdConnector.readPublishedStatus /
// readConnectFailure (`if (!fs.accessSync(path)) return null;`). The bounded
// reader itself is deliberately NOT changed: other callers may legitimately
// open a path they expect to exist.
export async function readIpv6SwitchRequest(filesDir: string):
  Promise<Ipv6SwitchRequest | null> {
  let path: string = '';
  try {
    path = pathFor(filesDir, IPV6_SWITCH_REQUEST_FILE);
  } catch (error) {
    return null;
  }
  try {
    if (!fs.accessSync(path)) {
      return null;
    }
  } catch (error) {
    return null;
  }
  let text: string | null = null;
  try {
    text = await readTextBounded(path);
  } catch (error) {
    return null;
  }
  if (text === null) {
    return null;
  }
  try {
    const doc: Ipv6SwitchRequest = JSON.parse(text) as Ipv6SwitchRequest;
    if (doc === null || doc === undefined) {
      return null;
    }
    if (doc.v !== IPV6_SWITCH_REQUEST_VERSION) {
      return null;
    }
    if (typeof doc.id !== 'string' || doc.id.length === 0 ||
      doc.id.length > 128) {
      return null;
    }
    if (typeof doc.enabled !== 'boolean') {
      return null;
    }
    if (typeof doc.ts !== 'number' || !Number.isFinite(doc.ts)) {
      return null;
    }
    if (typeof doc.management_url !== 'string') {
      return null;
    }
    return doc;
  } catch (error) {
    return null;
  }
}
