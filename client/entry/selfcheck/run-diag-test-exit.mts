// 2026-12-20 controlled test-exit hook (TEST ONLY) — host-side checks.
//
// Two halves, both against shipped sources, no device, no build:
//   A. the PURE request/decision module (NetBirdDiagTestExit.ets), imported
//      BYTE-IDENTICAL: want-parameter boundaries 10 / 86400, at_ms not reached
//      (leave the file alone), 24 h stale ignore, pid mismatch ignore, the
//      malformed shapes, and the ONE firing combination (due + fresh + pid ok +
//      marker open + connector connected);
//   B. the WIRING: the REAL EntryAbility writes the request (and is a no-op
//      without the parameter), and the REAL extension reads it on its EXISTING
//      500 ms mailbox tick — one accessSync when absent, no new timer, no
//      onDestroy/teardown/marker write, process.exit(137) after the bounded wait.
//
// Run: node client/entry/selfcheck/run-diag-test-exit.mts
// Exit 0 = all assertions pass.

import { readFileSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const ets = join(here, '..', 'src', 'main', 'ets');
const MODULE = join(ets, 'vpnextensionability', 'NetBirdDiagTestExit.ets');
const ENTRY = join(ets, 'entryability', 'EntryAbility.ets');
const EXT = join(ets, 'vpnextensionability', 'NetBirdVpnExtensionAbility.ets');
const MODULE_TEXT = readFileSync(MODULE, 'utf8');
const ENTRY_TEXT = readFileSync(ENTRY, 'utf8');
const EXT_TEXT = readFileSync(EXT, 'utf8');

let passed = 0;
let failed = 0;
function check(name: string, condition: boolean, detail?: string): void {
  console.log(`${condition ? 'ok  ' : 'FAIL'} ${name}`);
  if (condition) { passed++; } else {
    failed++;
    if (detail !== undefined) { console.log(`     ${detail}`); }
  }
}
function sliceFrom(src: string, begin: string, end: string): string {
  const at = src.indexOf(begin);
  if (at < 0) { return ''; }
  const stop = src.indexOf(end, at);
  return stop < 0 ? src.slice(at) : src.slice(at, stop);
}

const dir = mkdtempSync(join(tmpdir(), 'nb-diag-test-exit-'));
try {
  check('the module is pure: no @ohos import, no import statement, no clock read',
    !/@ohos\./.test(MODULE_TEXT) && !/^\s*import\b/m.test(MODULE_TEXT) &&
    MODULE_TEXT.indexOf('Date.now(') < 0);

  writeFileSync(join(dir, 'NetBirdDiagTestExit.ts'), stripTypeScriptTypes(MODULE_TEXT));
  const p = await import(pathToFileURL(join(dir, 'NetBirdDiagTestExit.ts')).href);

  const T0 = 1800000000000;
  const SELF = 4242;
  const want = (value: unknown): Record<string, Object> =>
    ({ [p.TEST_EXIT_WANT_PARAM]: value } as Record<string, Object>);
  const request = (overrides: object = {}): any =>
    Object.assign({ at_ms: T0, pid: SELF, requested_ms: T0 - 1000 }, overrides);

  // -- A. the pure module ----------------------------------------------------
  check('the delay bounds are 10 / 86400 and the age bound is 24 h',
    p.TEST_EXIT_MIN_DELAY_S === 10 && p.TEST_EXIT_MAX_DELAY_S === 86400 &&
    p.TEST_EXIT_MAX_AGE_MS === 86400000);
  check('the request filename and the want parameter are the documented literals',
    p.TEST_EXIT_REQUEST_FILE === 'netbird-diag-test-exit.request' &&
    p.TEST_EXIT_WANT_PARAM === 'netbirdTestExitVpn');
  check('10 and 86400 are accepted; 9 and 86401 are refused',
    p.parseTestExitDelaySeconds('10') === 10 &&
    p.parseTestExitDelaySeconds('86400') === 86400 &&
    p.parseTestExitDelaySeconds('9') === 0 &&
    p.parseTestExitDelaySeconds('86401') === 0);
  check('600 and the same value with surrounding whitespace are accepted',
    p.parseTestExitDelaySeconds('600') === 600 &&
    p.parseTestExitDelaySeconds(' 600 ') === 600);
  check('empty / negative / fractional / exponent / garbage are refused',
    p.parseTestExitDelaySeconds('') === 0 &&
    p.parseTestExitDelaySeconds('-10') === 0 &&
    p.parseTestExitDelaySeconds('10.5') === 0 &&
    p.parseTestExitDelaySeconds('1e3') === 0 &&
    p.parseTestExitDelaySeconds('abc') === 0 &&
    p.parseTestExitDelaySeconds('0') === 0);

  check('absent want parameters are zero behavior (no delay parsed)',
    p.parseTestExitWant(undefined) === 0 && p.parseTestExitWant(null) === 0 &&
    p.parseTestExitWant({}) === 0 && p.parseTestExitWant({ other: '600' }) === 0);
  check('a string or numeric netbirdTestExitVpn reaches the same delay',
    p.parseTestExitWant(want('600')) === 600 &&
    p.parseTestExitWant(want(600)) === 600);
  check('out-of-range / wrong-typed want values are zero behavior',
    p.parseTestExitWant(want('9')) === 0 &&
    p.parseTestExitWant(want('86401')) === 0 &&
    p.parseTestExitWant(want('abc')) === 0 &&
    p.parseTestExitWant(want(true)) === 0 &&
    p.parseTestExitWant(want({})) === 0);

  const built: string = p.buildTestExitRequest(T0, 600, SELF);
  check('the request is ONE JSON line with at_ms / pid / requested_ms in that order',
    built === '{"at_ms":' + String(T0 + 600000) + ',"pid":' + String(SELF) +
      ',"requested_ms":' + String(T0) + '}', built);
  const parsed: any = p.parseTestExitRequest(built);
  check('the built request parses back with the same three facts',
    parsed !== null && parsed.at_ms === T0 + 600000 && parsed.pid === SELF &&
    parsed.requested_ms === T0);
  check('a pid of 0 is a valid request (meaning "any :vpn instance")',
    p.parseTestExitRequest(p.buildTestExitRequest(T0, 10, 0)).pid === 0);

  check('malformed text / arrays / null / missing fields are null',
    p.parseTestExitRequest('') === null &&
    p.parseTestExitRequest('not-json') === null &&
    p.parseTestExitRequest('[]') === null &&
    p.parseTestExitRequest('null') === null &&
    p.parseTestExitRequest('{}') === null &&
    p.parseTestExitRequest('{"at_ms":1,"pid":1}') === null);
  check('wrong field types / non-positive times / a fractional or negative pid are null',
    p.parseTestExitRequest('{"at_ms":"1","pid":1,"requested_ms":1}') === null &&
    p.parseTestExitRequest('{"at_ms":0,"pid":1,"requested_ms":1}') === null &&
    p.parseTestExitRequest('{"at_ms":1,"pid":1,"requested_ms":0}') === null &&
    p.parseTestExitRequest('{"at_ms":1,"pid":-1,"requested_ms":1}') === null &&
    p.parseTestExitRequest('{"at_ms":1,"pid":1.5,"requested_ms":1}') === null);

  const decide = (req: any, nowMs: number, selfPid: number, markerOpen: boolean,
    connected: boolean): any => p.decideTestExit(req, nowMs, selfPid, markerOpen, connected);
  check('a null request is ignored with reason malformed',
    decide(null, T0, SELF, true, true).action === p.TEST_EXIT_ACTION_IGNORE &&
    decide(null, T0, SELF, true, true).reason === p.TEST_EXIT_REASON_MALFORMED);
  check('at_ms in the future is WAIT: the file is left alone',
    decide(request({ at_ms: T0 + 1 }), T0, SELF, true, true).action ===
      p.TEST_EXIT_ACTION_WAIT &&
    decide(request({ at_ms: T0 + 1 }), T0, SELF, true, true).reason === '');
  check('a request exactly due with every condition met FIRES',
    decide(request({ at_ms: T0 }), T0, SELF, true, true).action === p.TEST_EXIT_ACTION_FIRE);
  check('older than 24 h is STALE even when the pid matches and the VPN is up',
    decide(request({ at_ms: T0 - 1, requested_ms: T0 - 86400000 }), T0, SELF, true, true)
      .reason === p.TEST_EXIT_REASON_STALE &&
    decide(request({ at_ms: T0 - 1, requested_ms: T0 - 86400000 }), T0, SELF, true, true)
      .action === p.TEST_EXIT_ACTION_IGNORE);
  check('one ms younger than 24 h is still fresh',
    decide(request({ at_ms: T0, requested_ms: T0 - 86400000 + 1 }), T0, SELF, true, true)
      .action === p.TEST_EXIT_ACTION_FIRE);
  check('a pid that does not match this process is PID-MISMATCH',
    decide(request({ pid: SELF + 7 }), T0, SELF, true, true).reason ===
      p.TEST_EXIT_REASON_PID_MISMATCH &&
    decide(request({ pid: SELF + 7 }), T0, SELF, true, true).action ===
      p.TEST_EXIT_ACTION_IGNORE);
  check('pid 0 matches any :vpn instance',
    decide(request({ pid: 0 }), T0, SELF, true, true).action === p.TEST_EXIT_ACTION_FIRE);
  check('marker not open OR connector not connected is NOT-CONNECTED',
    decide(request(), T0, SELF, false, true).reason === p.TEST_EXIT_REASON_NOT_CONNECTED &&
    decide(request(), T0, SELF, true, false).reason === p.TEST_EXIT_REASON_NOT_CONNECTED &&
    decide(request(), T0, SELF, false, false).action === p.TEST_EXIT_ACTION_IGNORE);
  check('WAIT wins over not-connected; STALE wins over pid-mismatch',
    decide(request({ at_ms: T0 + 1 }), T0, SELF, false, false).action ===
      p.TEST_EXIT_ACTION_WAIT &&
    decide(request({ pid: SELF + 7, requested_ms: T0 - 86400000 }), T0, SELF, false, false)
      .reason === p.TEST_EXIT_REASON_STALE);
  check('the action and reason tokens are the documented closed literals',
    p.TEST_EXIT_ACTION_WAIT === 'wait' && p.TEST_EXIT_ACTION_FIRE === 'fire' &&
    p.TEST_EXIT_ACTION_IGNORE === 'ignore' &&
    p.TEST_EXIT_REASON_MALFORMED === 'malformed' &&
    p.TEST_EXIT_REASON_STALE === 'stale' &&
    p.TEST_EXIT_REASON_PID_MISMATCH === 'pid-mismatch' &&
    p.TEST_EXIT_REASON_NOT_CONNECTED === 'not-connected');

  // -- B. wiring --------------------------------------------------------------
  const scheduleBody = sliceFrom(ENTRY_TEXT, 'private scheduleDiagTestExit(want: Want): void {',
    'private currentVpnPid(): number {');
  const pidBody = sliceFrom(ENTRY_TEXT, 'private currentVpnPid(): number {',
    'private persistCredentialOverrides(');
  const onCreateBody = sliceFrom(ENTRY_TEXT, 'onCreate(want: Want, launchParam:',
    'onNewWant(want: Want, _launchParam:');
  const onNewWantBody = sliceFrom(ENTRY_TEXT, 'onNewWant(want: Want, _launchParam:',
    'onWindowStageCreate(windowStage: window.WindowStage)');
  check('the EntryAbility imports the pure parser/builder and the request filename',
    ENTRY_TEXT.indexOf("from '../vpnextensionability/NetBirdDiagTestExit'") >= 0 &&
    ENTRY_TEXT.indexOf('parseTestExitWant') >= 0 &&
    ENTRY_TEXT.indexOf('buildTestExitRequest') >= 0 &&
    ENTRY_TEXT.indexOf('TEST_EXIT_REQUEST_FILE') >= 0);
  check('the EntryAbility reaches the hook from BOTH onCreate and onNewWant',
    ENTRY_TEXT.split('this.scheduleDiagTestExit(want);').length === 3 &&
    onCreateBody.indexOf('this.scheduleDiagTestExit(want);') >= 0 &&
    onNewWantBody.indexOf('this.scheduleDiagTestExit(want);') >= 0);
  check('the want parameter is parsed FIRST and a zero/absent value returns with no file work',
    scheduleBody.indexOf('parseTestExitWant(want.parameters)') >= 0 &&
    scheduleBody.indexOf('if (delayS <= 0) {') >= 0 &&
    scheduleBody.indexOf('if (delayS <= 0) {') < scheduleBody.indexOf('fs.openSync(') &&
    scheduleBody.indexOf('return;') > scheduleBody.indexOf('if (delayS <= 0) {'));
  check('the request is written as the pure builder output into the shared filesDir',
    scheduleBody.indexOf('buildTestExitRequest(nowMs, delayS, pid)') >= 0 &&
    scheduleBody.indexOf('fs.writeSync(file.fd, body)') >= 0 &&
    scheduleBody.indexOf('${this.context.filesDir}/${TEST_EXIT_REQUEST_FILE}') >= 0);
  check('the scheduling line is the documented ui_diag token (and a durable event)',
    scheduleBody.indexOf('ui_diag test-exit scheduled delay_s=%{public}d pid=%{public}d') >= 0 &&
    scheduleBody.indexOf("diagnosticsEvent('ui_diag', fields)") >= 0);
  check('the current :vpn pid comes from the open VPN diagnostics marker, 0 otherwise',
    pidBody.indexOf("markerBasename('vpn')") >= 0 &&
    pidBody.indexOf('MARKER_STATE_OPEN') >= 0 &&
    pidBody.indexOf('parseMarker(') >= 0 && pidBody.indexOf('return 0;') >= 0);

  const tick = sliceFrom(EXT_TEXT, 'private startRouteApplyMailbox(): void {',
    '// 2026-12-20 controlled test-exit hook (TEST ONLY). Rides the EXISTING 500 ms');
  const hookBody = sliceFrom(EXT_TEXT, 'private maybeFireDiagTestExit(): void {',
    '// R2 (design `analysis-20261026-dns-structural` §4.2)');
  check('the extension imports the pure decision and reads the marker core',
    EXT_TEXT.indexOf("from './NetBirdDiagTestExit'") >= 0 &&
    EXT_TEXT.indexOf('parseTestExitRequest') >= 0 &&
    EXT_TEXT.indexOf('decideTestExit') >= 0 &&
    EXT_TEXT.indexOf('TEST_EXIT_ACTION_WAIT') >= 0 &&
    EXT_TEXT.indexOf('TEST_EXIT_ACTION_FIRE') >= 0 &&
    EXT_TEXT.indexOf('parseMarker') >= 0 && EXT_TEXT.indexOf('MARKER_STATE_OPEN') >= 0);
  check('the hook rides the EXISTING 500 ms mailbox tick and starts no interval of its own',
    tick.indexOf('this.maybeFireDiagTestExit();') >= 0 &&
    EXT_TEXT.split('this.maybeFireDiagTestExit();').length === 2 &&
    hookBody.indexOf('setInterval(') < 0);
  check('without the request file the tick does ONE accessSync and returns before reading',
    hookBody.indexOf('fs.accessSync(path)') >= 0 &&
    hookBody.indexOf('if (!present) {\n      return;\n    }') >= 0 &&
    hookBody.indexOf('if (!present) {') < hookBody.indexOf('fs.readTextSync(path)'));
  check('it reads the request and marker state, then asks the pure decision',
    hookBody.indexOf('parseTestExitRequest(text)') >= 0 &&
    hookBody.indexOf("recordPath(filesDir, markerBasename('vpn'))") >= 0 &&
    hookBody.indexOf('parseMarker(') >= 0 &&
    hookBody.indexOf('this.connectorStateNow === \'connected\'') >= 0 &&
    hookBody.indexOf('decideTestExit(request, Date.now(), process.pid,') >= 0);
  check('WAIT leaves the file; IGNORE logs its reason and deletes it',
    hookBody.indexOf('if (decision.action === TEST_EXIT_ACTION_WAIT) {\n      return;\n    }') >= 0 &&
    hookBody.indexOf('vpn_diag test-exit ignored reason=${decision.reason}') >= 0 &&
    hookBody.indexOf('fs.unlinkSync(path)') >= 0);
  check('FIRE logs the documented firing line, deletes the request, then exits 137',
    hookBody.indexOf('vpn_diag test-exit firing pid=') >= 0 &&
    hookBody.indexOf('at_ms=${request.at_ms}') >= 0 &&
    hookBody.indexOf('vpn_diag test-exit firing pid=') < hookBody.indexOf('fs.unlinkSync(path)') &&
    hookBody.indexOf('process.exit(137)') >= 0 &&
    hookBody.indexOf('setTimeout(') >= 0 &&
    hookBody.indexOf('TEST_EXIT_FLUSH_WAIT_MS') >= 0);
  check('the hook runs NO teardown: no onDestroy, no stop-marker write, no destroyOnce/stop',
    hookBody.indexOf('this.onDestroy(') < 0 &&
    hookBody.indexOf('writeStopMarkerSync(') < 0 &&
    hookBody.indexOf('destroyOnce(') < 0 &&
    hookBody.indexOf('stopStatusAndNetcfgWatcher(') < 0);
} finally {
  rmSync(dir, { recursive: true, force: true });
}

console.log(`${passed} passed, ${failed} failed`);
if (failed > 0) { process.exitCode = 1; }
