/* SPDX-License-Identifier: AGPL-3.0-or-later */
// Copyright (C) 2026 NetBird HarmonyOS contributors
//
// 2026-12-20 controlled test-exit hook (TEST ONLY) — PURE LOGIC only.
//
// WHAT THIS FILE IS: the request document and the decision for a controlled
// experiment that needs the VPN extension to die like the system killed it
// (no onDestroy, no teardown, the marker stays `open`). It is NOT part of the
// normal VPN flow: without an explicit UI want parameter no request file is
// written and the extension's tick performs one fs.accessSync and returns.
//
// The UI side (EntryAbility) validates the want parameter
// `netbirdTestExitVpn=<seconds>` (10..86400), writes ONE JSON line to filesDir
// under TEST_EXIT_REQUEST_FILE and logs `ui_diag test-exit scheduled ...`.
// The extension side (NetBirdVpnExtensionAbility) reads that file on its
// EXISTING <=1 s mailbox tick. Only when
//   now >= at_ms, the request is younger than 24 h,
//   (pid is 0 or matches this process),
//   the VPN marker is open AND the connector state is `connected`
// does the extension log `vpn_diag test-exit firing ...`, delete the request
// and exit with process.exit(137). Every other condition is "ignored" (delete
// + reason token); a request that is not due yet is left alone.
//
// The module imports nothing and never reads a clock: every time is passed in,
// so the host selfcheck can drive every boundary at exact milliseconds.

export const TEST_EXIT_REQUEST_FILE: string = 'netbird-diag-test-exit.request';
export const TEST_EXIT_WANT_PARAM: string = 'netbirdTestExitVpn';
export const TEST_EXIT_MIN_DELAY_S: number = 10;
export const TEST_EXIT_MAX_DELAY_S: number = 86400;
export const TEST_EXIT_MAX_AGE_MS: number = 86400000;

export const TEST_EXIT_ACTION_WAIT: string = 'wait';
export const TEST_EXIT_ACTION_FIRE: string = 'fire';
export const TEST_EXIT_ACTION_IGNORE: string = 'ignore';

export const TEST_EXIT_REASON_MALFORMED: string = 'malformed';
export const TEST_EXIT_REASON_STALE: string = 'stale';
export const TEST_EXIT_REASON_PID_MISMATCH: string = 'pid-mismatch';
export const TEST_EXIT_REASON_NOT_CONNECTED: string = 'not-connected';

export interface TestExitRequest {
  at_ms: number;
  pid: number;
  requested_ms: number;
}

export interface TestExitDecision {
  action: string;
  reason: string;
}

// Runtime values are checked with typeof/Number.isInteger (the declared shape
// is only what a correct writer produces).
interface RawTestExitRequest {
  at_ms?: number;
  pid?: number;
  requested_ms?: number;
}

function waitDecision(): TestExitDecision {
  const d: TestExitDecision = { action: TEST_EXIT_ACTION_WAIT, reason: '' };
  return d;
}

function fireDecision(): TestExitDecision {
  const d: TestExitDecision = { action: TEST_EXIT_ACTION_FIRE, reason: '' };
  return d;
}

function ignoreDecision(reason: string): TestExitDecision {
  const d: TestExitDecision = { action: TEST_EXIT_ACTION_IGNORE, reason: reason };
  return d;
}

// `netbirdTestExitVpn` is a decimal integer string in [10, 86400]. Anything
// else (absent, empty, fractional, negative, a non-number, out of range) is 0
// and the UI schedules nothing.
export function parseTestExitDelaySeconds(raw: string): number {
  const text: string = raw.trim();
  if (text.length === 0 || !/^[0-9]+$/.test(text)) {
    return 0;
  }
  const value: number = Number(text);
  if (!Number.isFinite(value) || !Number.isInteger(value)) {
    return 0;
  }
  if (value < TEST_EXIT_MIN_DELAY_S || value > TEST_EXIT_MAX_DELAY_S) {
    return 0;
  }
  return value;
}

// The UIAbility's want parameters. Absent parameters, absent key, wrong type
// and invalid text all mean "no request" (0).
export function parseTestExitWant(params: Record<string, Object> | undefined | null): number {
  if (params === undefined || params === null) {
    return 0;
  }
  const raw: Object | undefined = params[TEST_EXIT_WANT_PARAM];
  if (raw === undefined || raw === null) {
    return 0;
  }
  if (typeof raw === 'string') {
    return parseTestExitDelaySeconds(raw);
  }
  if (typeof raw === 'number') {
    return parseTestExitDelaySeconds(String(raw));
  }
  return 0;
}

// ONE JSON line: {"at_ms":<now+delay*1000>,"pid":<pid>,"requested_ms":<now>}.
export function buildTestExitRequest(nowMs: number, delayS: number, pid: number): string {
  const doc: TestExitRequest = {
    at_ms: nowMs + delayS * 1000,
    pid: pid,
    requested_ms: nowMs
  };
  return JSON.stringify(doc);
}

// Strict parse: every field must be a finite integer and the two timestamps
// must be positive. Extra fields are ignored, never used. null = malformed.
export function parseTestExitRequest(text: string): TestExitRequest | null {
  if (text.length === 0) {
    return null;
  }
  let doc: RawTestExitRequest | null = null;
  try {
    doc = JSON.parse(text.trim()) as RawTestExitRequest | null;
  } catch (error) {
    return null;
  }
  if (doc === null || typeof doc !== 'object' || Array.isArray(doc)) {
    return null;
  }
  const atMs: number | undefined = doc.at_ms;
  const pid: number | undefined = doc.pid;
  const requestedMs: number | undefined = doc.requested_ms;
  if (typeof atMs !== 'number' || !Number.isFinite(atMs) || !Number.isInteger(atMs) ||
    atMs <= 0) {
    return null;
  }
  if (typeof requestedMs !== 'number' || !Number.isFinite(requestedMs) ||
    !Number.isInteger(requestedMs) || requestedMs <= 0) {
    return null;
  }
  if (typeof pid !== 'number' || !Number.isFinite(pid) || !Number.isInteger(pid) ||
    pid < 0) {
    return null;
  }
  const request: TestExitRequest = { at_ms: atMs, pid: pid, requested_ms: requestedMs };
  return request;
}

// The ONE decision. `markerOpen` is "the VPN diagnostics marker is open" and
// `connectorConnected` is "the connector's last observed state is connected";
// both are facts the extension already owns, passed in so this module stays pure.
//   malformed            request is null
//   stale                now - requested_ms >= 24 h (delete + log)
//   wait                 now < at_ms (leave the file for a later tick)
//   pid-mismatch         pid != 0 and != this process (delete + log)
//   not-connected        marker not open or connector not connected (delete + log)
//   fire                 everything matches
export function decideTestExit(request: TestExitRequest | null, nowMs: number,
  selfPid: number, markerOpen: boolean, connectorConnected: boolean): TestExitDecision {
  if (request === null) {
    return ignoreDecision(TEST_EXIT_REASON_MALFORMED);
  }
  if (nowMs - request.requested_ms >= TEST_EXIT_MAX_AGE_MS) {
    return ignoreDecision(TEST_EXIT_REASON_STALE);
  }
  if (nowMs < request.at_ms) {
    return waitDecision();
  }
  if (request.pid !== 0 && request.pid !== selfPid) {
    return ignoreDecision(TEST_EXIT_REASON_PID_MISMATCH);
  }
  if (!markerOpen || !connectorConnected) {
    return ignoreDecision(TEST_EXIT_REASON_NOT_CONNECTED);
  }
  return fireDecision();
}
