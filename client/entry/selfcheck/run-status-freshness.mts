// Host-side checks against the byte-identical production status policy.
// Run: node client/entry/selfcheck/run-status-freshness.mts
//
// 0.0.34 peer-status lag fix (device report `peer-status-lag/REPORT.md` §5
// F1/F3/F4): the same pure module now also owns the WRITER's publish debounce
// and the READER's change skip. Those two functions ARE the shell half of the
// fix, so they are exercised here byte-identically; the WIRING (the edge wake
// subscription, the retained heartbeat, the 1 s reader tick) is pinned against
// the real sources below.
import { readFileSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const source = join(here, '..', 'src', 'main', 'ets', 'vpnextensionability', 'NetBirdStatusPolicy.ets');
const dir = mkdtempSync(join(tmpdir(), 'nb-status-freshness-'));
let passed = 0;
let failed = 0;
function check(name: string, condition: boolean): void {
  console.log(`${condition ? 'ok  ' : 'FAIL'} ${name}`);
  if (condition) { passed++; } else { failed++; }
}
try {
  const fixture = join(dir, 'NetBirdStatusPolicy.ts');
  writeFileSync(fixture, readFileSync(source));
  const policy = await import(pathToFileURL(fixture).href);
  const now = 1800000000000;
  const connected = { updated_at_ms: now - 1000, request_id: 'ui-1', state: 'connected',
    peer_count: 1, route_count: 1, last_error_class: 'none', signal_registered: true,
    signal_reconnects: 0, wg_ready: true, wg_sessions: 1 };
  check('fresh connected stays connected', policy.currentPublishedStatus(connected, now)?.state === 'connected');
  check('the reader gate is the 25 s heartbeat window',
    policy.STATUS_MAX_AGE_MS === 25000);
  check('boundary at the 25 s reader gate stays connected',
    policy.currentPublishedStatus({ ...connected, updated_at_ms: now - 25000 }, now)?.state === 'connected');
  check('expired connected is not running',
    policy.currentPublishedStatus({ ...connected, updated_at_ms: now - 25001 }, now) === null);
  check('the 18 s heartbeat write keeps the document inside the 25 s gate',
    policy.currentPublishedStatus({ ...connected, updated_at_ms: now - 18000 }, now)?.state === 'connected');
  check('stopped stays stopped', policy.currentPublishedStatus({ ...connected, state: 'stopped' }, now)?.state === 'stopped');
  check('missing file means not running', policy.currentPublishedStatus(null, now) === null);
  check('legacy snapshot without timestamp is not running',
    policy.currentPublishedStatus({ ...connected, updated_at_ms: undefined }, now) === null);
  check('future snapshot is not running',
    policy.currentPublishedStatus({ ...connected, updated_at_ms: now + 1 }, now) === null);

  // -------------------------------------------------------------------------
  // 0.0.34 F4 — the WRITER's debounce (the extension's heartbeat tick)
  // -------------------------------------------------------------------------
  const cadence = 5000;                       // NetBirdConnector.STATUS_POLL_MS
  const maxAge = policy.statusHeartbeatMaxAgeMs(cadence);
  check('heartbeat: the mandatory-write age keeps the freshness gate armed',
    maxAge === policy.STATUS_MAX_AGE_MS - cadence - policy.STATUS_PUBLISH_FRESHNESS_SLACK_MS &&
    maxAge + cadence <= policy.STATUS_MAX_AGE_MS &&
    maxAge > 0);
  check('heartbeat: the vpn heartbeat threshold is 18 s',
    maxAge === 18000);
  check('heartbeat: a cadence longer than the gate clamps to "write every tick"',
    policy.statusHeartbeatMaxAgeMs(policy.STATUS_MAX_AGE_MS + 1) === 0);
  const pub = (changeKey: string, lastChangeKey: string, ageMs: number): boolean =>
    policy.shouldPublishStatus({ changeKey: changeKey, lastChangeKey: lastChangeKey,
      nowMs: now, lastPublishMs: now - ageMs, heartbeatMaxAgeMs: maxAge });
  // (a) wake -> publish: the core's revision moved (an edge the shell's wake
  //     just announced) => publish on the spot, however recent the last write.
  check('wake -> publish: a new core revision publishes immediately',
    pub('41|present|7', '40|present|7', 1));
  check('wake -> publish: a new vpn-tun verdict publishes immediately',
    pub('40|absent|7', '40|present|7', 1));
  check('wake -> publish: a new network-map serial publishes immediately',
    pub('40|present|8', '40|present|7', 1));
  // (b) nothing changed and the document is young => NO write (the redundant
  //     heartbeat right after an edge publication is exactly this case).
  check('no publish when nothing changed (young document)',
    pub('40|present|7', '40|present|7', 5000) === false &&
    pub('40|present|7', '40|present|7', 0) === false &&
    pub('40|present|7', '40|present|7', maxAge - 1) === false);
  // (c) nothing changed but the heartbeat is due => a write (the freshness gate
  //     the reader applies must never lapse).
  check('heartbeat still published when nothing changed',
    pub('40|present|7', '40|present|7', 18000) &&
    pub('40|present|7', '40|present|7', maxAge) &&
    pub('40|present|7', '40|present|7', maxAge + 1));
  // (d) the first publication of a process/session is never debounced away.
  check('the first publication always happens',
    policy.shouldPublishStatus({ changeKey: '9|present|1', lastChangeKey: '',
      nowMs: now, lastPublishMs: 0, heartbeatMaxAgeMs: maxAge }) &&
    policy.shouldPublishStatus({ changeKey: '9|present|1', lastChangeKey: '9|present|1',
      nowMs: now, lastPublishMs: 0, heartbeatMaxAgeMs: maxAge }));
  check('a broken clock publishes nothing (never a write with an unreadable stamp)',
    policy.shouldPublishStatus({ changeKey: 'a', lastChangeKey: 'b',
      nowMs: NaN, lastPublishMs: 1, heartbeatMaxAgeMs: maxAge }) === false);
  // (e) the change key: revision + iface verdict + map serial, absent = stable.
  check('change key covers revision/iface/serial and folds "absent" to -1',
    policy.statusPublishChangeKey(7, 'present', 3) === '7|present|3' &&
    policy.statusPublishChangeKey(undefined, 'unknown', undefined) === '-1|unknown|-1' &&
    policy.statusPublishChangeKey(7, 'present', 3) ===
      policy.statusPublishChangeKey(7, 'present', 3));

  // -------------------------------------------------------------------------
  // 0.0.34 F3 — the READER's change skip (the page's 1 s tick)
  // -------------------------------------------------------------------------
  check('reader stamp: document identity = write stamp + edge revision',
    policy.statusDocumentStamp({ updated_at_ms: 111, status_revision: 5 }) === '111|5' &&
    policy.statusDocumentStamp({ updated_at_ms: 111 }) === '111|-1' &&
    policy.statusDocumentStamp(null) === '' &&
    policy.statusDocumentStamp({ updated_at_ms: undefined }) === '' &&
    policy.statusDocumentStamp({ updated_at_ms: 0 }) === '');
  check('reader skip: the SAME document (idle screen) is not re-applied',
    policy.shouldReapplyPublishedStatus('111|5', '111|5') === false);
  check('reader re-apply: a new write stamp is applied at once',
    policy.shouldReapplyPublishedStatus('111|5', '112|5'));
  check('reader re-apply: two writes in the same millisecond are still seen',
    policy.shouldReapplyPublishedStatus('111|5', '111|6'));
  check('reader skip: an unreadable document never re-applies',
    policy.shouldReapplyPublishedStatus('111|5', '') === false);
  check('reader re-apply: the first document of a session is always applied',
    policy.shouldReapplyPublishedStatus('', '111|5'));

  // -------------------------------------------------------------------------
  // 0.0.67 log volume: ui_status_read is content-change or a 30 s summary
  // -------------------------------------------------------------------------
  const readDoc = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
    updated_at_ms: now, status_revision: 7, state: 'connected', peer_count: 2,
    route_count: 1, last_error_class: 'none', reconnects: 0,
    signal_registered: true, signal_reconnects: 0, wg_ready: true, wg_sessions: 2,
    iface_present: true, relay_state: 'connected', address: '100.64.0.1',
    fqdn: 'peer.example', ...over
  });
  const keyA = policy.statusReadContentKey(readDoc());
  check('reader log key ignores the write stamp and status revision (5 s heartbeat)',
    keyA === policy.statusReadContentKey(readDoc({ updated_at_ms: now + 5000,
      status_revision: 8 })));
  check('reader log key moves on every key content field',
    keyA !== policy.statusReadContentKey(readDoc({ state: 'reconnecting' })) &&
    keyA !== policy.statusReadContentKey(readDoc({ peer_count: 3 })) &&
    keyA !== policy.statusReadContentKey(readDoc({ reconnects: 1 })) &&
    keyA !== policy.statusReadContentKey(readDoc({ last_error_class: 'timeout' })) &&
    keyA !== policy.statusReadContentKey(readDoc({ route_count: 2 })) &&
    keyA !== policy.statusReadContentKey(readDoc({ signal_registered: false })) &&
    keyA !== policy.statusReadContentKey(readDoc({ signal_reconnects: 1 })) &&
    keyA !== policy.statusReadContentKey(readDoc({ wg_ready: false })) &&
    keyA !== policy.statusReadContentKey(readDoc({ wg_sessions: 1 })) &&
    keyA !== policy.statusReadContentKey(readDoc({ iface_present: false })) &&
    keyA !== policy.statusReadContentKey(readDoc({ relay_state: 'none' })) &&
    keyA !== policy.statusReadContentKey(readDoc({ address: '100.64.0.2' })) &&
    keyA !== policy.statusReadContentKey(readDoc({ fqdn: 'other.example' })));
  check('reader summary window is 30 s', policy.STATUS_READ_SUMMARY_MS === 30000);
  const firstRead = policy.decideQuietLog(policy.quietLogInitialState(), keyA, now);
  check('quiet log: the first key emits a change record, no summary',
    firstRead.emit === true && firstRead.summary === false &&
    firstRead.windowS === 30 && firstRead.unchanged === 0 &&
    firstRead.state.lastKey === keyA && firstRead.state.lastLogAtMs === now);
  const r1 = policy.decideQuietLog(firstRead.state, keyA, now + 5000);
  const r2 = policy.decideQuietLog(r1.state, keyA, now + 15000);
  const r3 = policy.decideQuietLog(r2.state, keyA, now + 29999);
  check('quiet log: unchanged reads inside 30 s emit nothing and count up',
    r1.emit === false && r2.emit === false && r3.emit === false &&
    r1.state.unchanged === 1 && r2.state.unchanged === 2 &&
    r3.state.unchanged === 3);
  const r4 = policy.decideQuietLog(r3.state, keyA, now + 30000);
  check('quiet log: at 30 s one summary carries unchanged=<n> window_s=30',
    r4.emit === true && r4.summary === true && r4.unchanged === 4 &&
    r4.windowS === 30 && r4.state.unchanged === 0 &&
    r4.state.lastLogAtMs === now + 30000);
  const r5 = policy.decideQuietLog(r4.state, keyA, now + 35000);
  const r6 = policy.decideQuietLog(r5.state, keyA, now + 45000);
  check('quiet log: the window restarts after the summary',
    r5.emit === false && r6.emit === false && r6.state.unchanged === 2);
  const changed = policy.decideQuietLog(r6.state,
    policy.statusReadContentKey(readDoc({ state: 'reconnecting' })), now + 46000);
  check('quiet log: a content change emits immediately and resets the counter',
    changed.emit === true && changed.summary === false && changed.unchanged === 0 &&
    changed.state.unchanged === 0 && changed.state.lastLogAtMs === now + 46000);

  // -------------------------------------------------------------------------
  // the WIRING: pin the real sources (byte-identical production files)
  // -------------------------------------------------------------------------
  const ets = join(here, '..', 'src', 'main', 'ets');
  const ext = readFileSync(join(ets, 'vpnextensionability', 'NetBirdVpnExtensionAbility.ets'), 'utf8');
  const page = readFileSync(join(ets, 'pages', 'Index.ets'), 'utf8');
  const connector = readFileSync(
    join(ets, 'vpnextensionability', 'NetBirdConnector.ets'), 'utf8');
  check('wiring: the extension subscribes the core edge wake and publishes on it',
    ext.includes('connectorStatusSubscribe((): void => {') &&
    ext.includes('this.statusEdgeWake();') &&
    ext.includes('private statusEdgeWake(): void {') &&
    ext.includes('this.publishStatusForUi(status, this.lastIfacePresence);'));
  check('wiring: the wake is subscribed with the watcher and detached with it',
    ext.includes('this.subscribeStatusWake();') &&
    ext.includes('this.stopStatusWake();') &&
    ext.indexOf('this.subscribeStatusWake();') < ext.indexOf('this.watcherTimer = setInterval'));
  check('wiring: the 5 s watcher tick is retained (the 18 s heartbeat rides it)',
    ext.includes('}, STATUS_POLL_MS);') &&
    ext.includes('connectorStatusSubscribe, connectorStatusUnsubscribe,'));
  check('wiring: the edge wake coalesces through ONE pending 250 ms timer',
    policy.STATUS_EDGE_COALESCE_MS === 250 &&
    ext.includes('STATUS_EDGE_COALESCE_MS') &&
    ext.includes('this.statusEdgePublishTimer') &&
    ext.includes('clearTimeout(this.statusEdgePublishTimer)'));
  check('wiring: the UI reader gate is the policy constant, not a 10 s literal',
    connector.includes('STATUS_MAX_AGE_MS') &&
    connector.includes('Date.now() - doc.updated_at_ms > STATUS_MAX_AGE_MS'));
  check('wiring: the heartbeat write goes through the debounce policy, never around it',
    ext.includes('shouldPublishStatus({') &&
    ext.includes('heartbeatMaxAgeMs: statusHeartbeatMaxAgeMs(STATUS_POLL_MS)') &&
    ext.includes('if (!force && !shouldPublishStatus({') &&
    ext.includes("this.publishStatusForUi(status, 'unknown', true, force);"));
  check('wiring: the debounce bookkeeping is updated only by a real write',
    ext.indexOf('this.lastStatusChangeKey = changeKey;') >
      ext.indexOf('fs.writeSync(file.fd, JSON.stringify(doc));'));
  check('wiring: the reader ticks at 1 s and skips an unchanged document',
    page.includes('const STATUS_POLL_MS: number = 1000;') &&
    page.includes('shouldReapplyPublishedStatus') &&
    page.includes('statusDocumentStamp(live)') &&
    page.indexOf('shouldReapplyPublishedStatus(this.appliedStatusStamp, nextStamp)') <
      page.indexOf('this.published = live;'));
  check('wiring: the connector exports the three core bindings',
    connector.includes("connector_status_subscribe") &&
    connector.includes("connector_status_unsubscribe") &&
    connector.includes("connector_status_revision") &&
    connector.includes('export function connectorStatusRevision(): number'));
  // -------------------------------------------------------------------------
  // 0.0.34 F5 — the two埋点 that measure the latency end to end (REPORT §3.5)
  // -------------------------------------------------------------------------
  check('wiring: the publish site records every REAL write, right after it',
    ext.indexOf('this.diagStatusPublish(doc);') >
      ext.indexOf('fs.writeSync(file.fd, JSON.stringify(doc));') &&
    ext.indexOf('this.diagStatusPublish(doc);') <
      ext.indexOf('this.lastStatusChangeKey = changeKey;') &&
    // the debounce gate is what keeps the record off the unchanged heartbeat,
    // so the call must sit BEHIND it (same as the write itself)
    ext.indexOf('this.diagStatusPublish(doc);') >
      ext.indexOf('if (!force && !shouldPublishStatus({') &&
    ext.includes("this.diagMilestone('vpn_status_publish', publishFields);"));
  check('wiring: the publish record carries the stamp, revision and the two peer counts',
    ext.includes("'detail': 'VPN_STATUS_PUBLISH'") &&
    ext.includes("'updated_at_ms': doc.updated_at_ms") &&
    ext.includes("'status_revision': typeof doc.status_revision === 'number'") &&
    ext.includes("'peers_online': online") &&
    ext.includes("'peers_relay': relay") &&
    ext.includes('peers[i].online === true') &&
    ext.includes("peers[i].connection === 'relay'"));
  check('wiring: the reader records a RE-DERIVE, never one record per 1 s tick',
    page.includes("event('ui_status_read', readFields);") &&
    page.includes('this.diagStatusReadApplied(live, nowMs);') &&
    page.indexOf('this.diagStatusReadApplied(live, nowMs);') >
      page.indexOf('this.appliedStatusStamp = nextStamp;') &&
    page.indexOf('this.diagStatusReadApplied(live, nowMs);') <
      page.indexOf('this.lastLiveState = live.state;') &&
    // the skip branch returns BEFORE the record, so an unchanged document can
    // never produce a record
    page.indexOf('shouldReapplyPublishedStatus(this.appliedStatusStamp, nextStamp)') <
      page.indexOf('this.diagStatusReadApplied(live, nowMs);'));
  check('wiring: the reader record carries stamp, revision, age and the derived flag',
    page.includes("'updated_at_ms': updatedAtMs") &&
    page.includes("'status_revision': revision") &&
    page.includes("'age_ms': ageMs") &&
    page.includes("'derived': derived"));
  check('wiring: the no-live-document read is latched to one record per episode',
    page.includes('private statusReadStaleLogged: boolean = false;') &&
    page.includes('this.diagStatusReadNoDocument(nowMs);') &&
    page.includes('if (this.statusReadStaleLogged) {') &&
    page.indexOf('this.diagStatusReadNoDocument(nowMs);') <
      page.indexOf('if (this.observedPublishedStatus) {'));
  check('wiring: the UI reader logs content changes or a 30 s summary, never a heartbeat',
    page.includes('private statusReadLog: QuietLogState = quietLogInitialState();') &&
    page.includes('statusReadContentKey(live)') &&
    page.includes('decideQuietLog(this.statusReadLog,') &&
    page.includes(', STATUS_READ_SUMMARY_MS)') &&
    page.includes("readFields['unchanged'] = unchanged") &&
    page.includes("readFields['window_s'] = windowS") &&
    page.indexOf('if (!decision.emit) {') <
      page.indexOf("event('ui_status_read', readFields);"));
  check('wiring: vpn_status_publish logs content changes or a 30 s summary',
    ext.includes('private statusPublishLogState: QuietLogState = quietLogInitialState();') &&
    ext.includes('statusPublishContentKey(doc.state,') &&
    ext.includes('decideQuietLog(this.statusPublishLogState,') &&
    ext.includes('STATUS_PUBLISH_SUMMARY_MS') &&
    ext.includes("publishFields['unchanged'] = decision.unchanged") &&
    ext.includes("publishFields['window_s'] = decision.windowS") &&
    ext.indexOf('if (!decision.emit) {') <
      ext.indexOf("this.diagMilestone('vpn_status_publish', publishFields);"));
  check('wiring: the watcher status lines are change-only, no unchanged 60 s heartbeat',
    !ext.includes('now - this.lastStatusLogAtMs >= 60000') &&
    !ext.includes('now - this.lastUiStatusLogAtMs >= 60000') &&
    ext.includes('if (statusSignature !== this.lastStatusLogSignature) {') &&
    ext.includes('if (uiSignature !== this.lastUiStatusLogSignature) {'));
} finally {
  rmSync(dir, { recursive: true, force: true });
}
console.log(`${passed} passed, ${failed} failed`);
if (failed > 0) { process.exitCode = 1; }
