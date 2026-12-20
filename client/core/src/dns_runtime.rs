//! Independent DNS worker. Connector owns DnsRuntime; WG keeps only Arc<DnsHandle>.
//! Call stop_and_join outside WG locks. This module never accepts a TUN fd.
use crate::{
    dns_resolver::{error_response, fit_udp_response, DnsDecision, DnsResolverSnapshot},
    dns_transport::{DnsProtocol, DnsRequest, DnsTransport},
    dns_upstream::{
        race_staggered, stagger_share, DnsUpstream, DnsUpstreamError, UpstreamOrder,
        EXCHANGE_TIMEOUT, GROUP_DEADLINE,
    },
    socket_supply::SocketSupply,
};
use hickory_proto::op::{Edns, Message, MessageType, ResponseCode};
use hickory_proto::rr::{DNSClass, RData, Record, RecordType};
use smoltcp::wire::{IpProtocol, Ipv4Packet, TcpPacket, UdpPacket};
use std::io::{Read, Write};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    io,
    net::{Ipv4Addr, SocketAddr},
    os::{
        fd::{AsRawFd, RawFd},
        unix::net::UnixStream,
    },
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, Notify},
    task::JoinSet,
};
const QUEUE_LIMIT: usize = 128;
const MAX_QUERIES: usize = 64;
#[derive(Debug)]
pub struct DnsOutput {
    pub generation: u64,
    pub frame: Vec<u8>,
}
/// Domain-free counters; no query names or wire data are logged.
#[derive(Debug, Clone, Copy, Default)]
pub struct DnsStats {
    pub accepted: u64,
    pub dropped_input: u64,
    pub dropped_output: u64,
    pub queries: u64,
    pub failures: u64,
    pub running: bool,
}
struct Input {
    epoch: u64,
    frame: Vec<u8>,
}
struct Queues {
    output: VecDeque<DnsOutput>,
    snapshot: Arc<DnsResolverSnapshot>,
    generation: u64,
    reset: u64,
    config_epoch: u64,
}
/// Nonblocking data-plane facade. Keep an Arc alive throughout poll(wake_fd).
/// Ingress capacity is independent of control and output queue contention.
pub struct DnsHandle {
    runtime_ip: Ipv4Addr,
    mtu: usize,
    ingress: mpsc::Sender<Input>,
    generation: AtomicU64,
    epoch: AtomicU64,
    queues: Mutex<Queues>,
    notify: Notify,
    wake_read: UnixStream,
    wake_write: UnixStream,
    running: AtomicBool,
    accepted: AtomicU64,
    dropped_input: AtomicU64,
    dropped_output: AtomicU64,
    queries: AtomicU64,
    failures: AtomicU64,
}
impl DnsHandle {
    /// Reliable queue-only TUN reset; never joins the runtime worker.
    pub fn reset_tun(&self, generation: u64) {
        let mut q = self.queues.lock().unwrap();
        q.generation = generation;
        q.reset = q.reset.wrapping_add(1);
        q.output.clear();
        self.generation.store(generation, Ordering::Release);
        self.epoch.store(q.reset, Ordering::Release);
        drop(q);
        self.notify.notify_one();
        self.signal();
    }

    pub fn is_dns_packet(&self, frame: &[u8]) -> bool {
        let Ok(ip) = Ipv4Packet::new_checked(frame) else {
            return false;
        };
        if ip.version() != 4
            || ip.dst_addr() != self.runtime_ip
            || ip.frag_offset() != 0
            || ip.more_frags()
        {
            return false;
        }
        match ip.next_header() {
            IpProtocol::Udp => {
                UdpPacket::new_checked(ip.payload()).is_ok_and(|p| p.dst_port() == 53)
            }
            IpProtocol::Tcp => {
                TcpPacket::new_checked(ip.payload()).is_ok_and(|p| p.dst_port() == 53)
            }
            _ => false,
        }
    }
    /// True means consumed DNS, including overload, stale generations and stop.
    pub fn try_ingest(&self, frame: &[u8], generation: u64) -> bool {
        if !self.is_dns_packet(frame) {
            return false;
        }
        // Read epoch first: observing a published reset also observes its generation.
        // A reset racing this send makes the old epoch stale at the worker.
        let epoch = self.epoch.load(Ordering::Acquire);
        if self.running.load(Ordering::Acquire)
            && frame.len() <= self.mtu
            && self.generation.load(Ordering::Acquire) == generation
            && self
                .ingress
                .try_send(Input {
                    epoch,
                    frame: frame.to_vec(),
                })
                .is_ok()
        {
            self.accepted.fetch_add(1, Ordering::Relaxed);
            self.notify.notify_one();
            return true;
        }
        self.dropped_input.fetch_add(1, Ordering::Relaxed);
        true
    }
    pub fn take_packets(&self, limit: usize) -> Vec<DnsOutput> {
        let Ok(mut q) = self.queues.try_lock() else {
            self.signal();
            return vec![];
        };
        let n = limit.min(q.output.len());
        let packets = q.output.drain(..n).collect();
        if !q.output.is_empty() {
            self.signal();
        }
        packets
    }
    pub fn wake_fd(&self) -> RawFd {
        self.wake_read.as_raw_fd()
    }
    fn signal(&self) {
        let byte = [1u8];
        // Both ends are owned by the handle; full means already readable.
        loop {
            match (&self.wake_write).write(&byte) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                _ => break,
            }
        }
    }
    /// Bounded even with continuous producers. Rearms remaining output.
    pub fn drain_wake(&self) {
        let mut bytes = [0u8; 256];
        for _ in 0..16 {
            if !matches!((&self.wake_read).read(&mut bytes), Ok(n) if n > 0) {
                break;
            }
        }
        match self.queues.try_lock() {
            Ok(q) if q.output.is_empty() => (),
            _ => self.signal(),
        }
    }
    pub fn stats(&self) -> DnsStats {
        DnsStats {
            accepted: self.accepted.load(Ordering::Relaxed),
            dropped_input: self.dropped_input.load(Ordering::Relaxed),
            dropped_output: self.dropped_output.load(Ordering::Relaxed),
            queries: self.queries.load(Ordering::Relaxed),
            failures: self.failures.load(Ordering::Relaxed),
            running: self.running.load(Ordering::Acquire),
        }
    }
}
/// Owner lives outside WG device locks. Drop joins as a leak-prevention backstop.
pub struct DnsRuntime {
    handle: Arc<DnsHandle>,
    worker: Option<JoinHandle<()>>,
}
impl DnsRuntime {
    pub fn start(
        runtime_ip: Ipv4Addr,
        mtu: usize,
        snapshot: Arc<DnsResolverSnapshot>,
        supply: Arc<SocketSupply>,
        generation: u64,
    ) -> io::Result<Self> {
        let transport = DnsTransport::new(runtime_ip, mtu, generation)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (wake_read, wake_write) = UnixStream::pair()?;
        wake_read.set_nonblocking(true)?;
        wake_write.set_nonblocking(true)?;
        let (ingress, input) = mpsc::channel(QUEUE_LIMIT);
        let handle = Arc::new(DnsHandle {
            runtime_ip,
            mtu,
            ingress,
            generation: AtomicU64::new(generation),
            epoch: AtomicU64::new(0),
            queues: Mutex::new(Queues {
                output: VecDeque::new(),
                snapshot,
                generation,
                reset: 0,
                config_epoch: 0,
            }),
            notify: Notify::new(),
            wake_read,
            wake_write,
            running: AtomicBool::new(true),
            accepted: AtomicU64::new(0),
            dropped_input: AtomicU64::new(0),
            dropped_output: AtomicU64::new(0),
            queries: AtomicU64::new(0),
            failures: AtomicU64::new(0),
        });
        let shared = handle.clone();
        let worker = std::thread::Builder::new()
            .name("dns-runtime".into())
            // 1 MiB bounds the DNS runtime thread's committed stack pages.
            .stack_size(1024 * 1024)
            .spawn(move || {
                runtime.block_on(worker(shared.clone(), transport, supply, input));
                shared.running.store(false, Ordering::Release);
                shared.signal();
            })?;
        Ok(Self {
            handle,
            worker: Some(worker),
        })
    }
    pub fn handle(&self) -> Arc<DnsHandle> {
        self.handle.clone()
    }
    /// New requests use this snapshot; in-flight tasks retain their old Arc.
    pub fn update(&self, snapshot: Arc<DnsResolverSnapshot>) {
        let mut queues = self.handle.queues.lock().unwrap();
        snapshot.inherit_order_from(&queues.snapshot);
        queues.snapshot = snapshot;
        queues.config_epoch = queues.config_epoch.wrapping_add(1);
        drop(queues);
        self.handle.notify.notify_one();
    }
    /// Reliable control, independent of data queue capacity. Also resets when the
    /// generation number is reused. Queued output is cleared immediately.
    pub fn reset_tun(&self, generation: u64) {
        self.handle.reset_tun(generation);
    }
    pub fn stop_and_join(&mut self) {
        self.handle.running.store(false, Ordering::Release);
        {
            let mut q = self.handle.queues.lock().unwrap();
            q.output.clear();
        }
        self.handle.notify.notify_one();
        self.handle.signal();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl Drop for DnsRuntime {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}
async fn worker(
    handle: Arc<DnsHandle>,
    mut transport: DnsTransport,
    supply: Arc<SocketSupply>,
    mut ingress: mpsc::Receiver<Input>,
) {
    let start = Instant::now();
    let now = || start.elapsed().as_millis().min(u64::MAX as u128) as u64;
    // ONE window-counter table for this worker's lifetime (never a process
    // global): the `dns:group-summary` cadence belongs to the runtime, and a
    // fresh runtime (a VPN reconnect) starts with empty windows.
    let summaries = Arc::new(Mutex::new(GroupSummaries::new()));
    let neg_cache = Arc::new(Mutex::new(NegativeCache::default()));
    let mut coalescer = Coalescer::default();
    let mut last_generation: Option<u64> = None;
    let mut last_config_epoch: Option<u64> = None;
    let mut last_physical_servers: Option<Vec<Ipv4Addr>> = None;
    let mut tasks = JoinSet::new();
    let mut epoch = 0;
    loop {
        // Drain before sampling control so a newly reset input cannot be mistaken
        // for stale data against an earlier control snapshot. Work stays bounded.
        let input: Vec<_> = (0..QUEUE_LIMIT)
            .map_while(|_| ingress.try_recv().ok())
            .collect();
        // No configuration/control lock survives resolution or an await.
        let (snapshot, generation, reset, config_epoch) = {
            let q = handle.queues.lock().unwrap();
            (q.snapshot.clone(), q.generation, q.reset, q.config_epoch)
        };
        if !handle.running.load(Ordering::Acquire) {
            break;
        }
        if epoch != reset {
            tasks.abort_all();
            tasks = JoinSet::new();
            transport.reset();
            epoch = reset;
            neg_cache.lock().unwrap().clear();
            coalescer.clear();
        }
        if last_generation != Some(generation) || last_config_epoch != Some(config_epoch) {
            neg_cache.lock().unwrap().clear();
            coalescer.clear();
        }
        last_generation = Some(generation);
        last_config_epoch = Some(config_epoch);
        let physical_servers = supply.dns_servers();
        if last_physical_servers.as_ref() != Some(&physical_servers) {
            neg_cache.lock().unwrap().clear();
            coalescer.clear();
            last_physical_servers = Some(physical_servers);
        }
        for input in input {
            if input.epoch == epoch {
                transport.ingest(&input.frame, now());
            } else {
                handle.dropped_input.fetch_add(1, Ordering::Relaxed);
            }
        }
        transport.poll(now(), 64);
        for request in transport.take_requests(QUEUE_LIMIT) {
            handle.queries.fetch_add(1, Ordering::Relaxed);
            let plan = match snapshot.resolve(&request.wire) {
                Ok(DnsDecision::Reply(wire)) => {
                    let reply = if valid_local_cnames(&wire) { Some(wire) } else { None };
                    respond(&handle, &mut transport, request, reply);
                    continue;
                }
                Ok(plan) => plan,
                Err(_) => {
                    respond(&handle, &mut transport, request, None);
                    continue;
                }
            };
            let now_ms = now();
            let cached = neg_cache.lock().unwrap().lookup(&request.wire, now_ms);
            if let Some(wire) = cached {
                summaries.lock().unwrap().note_neg_cache_hit(0);
                respond(&handle, &mut transport, request, Some(wire));
                continue;
            }
            let key = coalesce_key(&request.wire, request.protocol);
            if let Some(key_ref) = key.as_ref() {
                if let Some(grace_reply) = coalescer.take_grace(key_ref, now_ms) {
                    let reply = rewrite_reply_for(&grace_reply, &request.wire);
                    summaries.lock().unwrap().note_coalesced(0);
                    respond(&handle, &mut transport, request, reply);
                    continue;
                }
                if coalescer.can_attach(key_ref) {
                    coalescer.attach(key_ref, request);
                    summaries.lock().unwrap().note_coalesced(0);
                    continue;
                }
                if coalescer.inflight_contains(key_ref) {
                    respond(&handle, &mut transport, request, None);
                    continue;
                }
            }
            if tasks.len() >= MAX_QUERIES {
                respond(&handle, &mut transport, request, None);
                continue;
            }
            if let Some(key) = key {
                coalescer.start(key);
            }
            let snapshot = snapshot.clone();
            let supply = supply.clone();
            let ip = handle.runtime_ip;
            let summaries = summaries.clone();
            let cache = neg_cache.clone();
            let cache_generation = neg_cache.lock().unwrap().generation();
            tasks.spawn(async move {
                let reply = execute(
                    snapshot,
                    supply,
                    ip,
                    &request.wire,
                    request.protocol == DnsProtocol::Tcp,
                    plan,
                    summaries,
                    cache,
                    cache_generation,
                    start,
                )
                .await;
                (epoch, request, reply)
            });
        }
        transport.poll(now(), 64);
        let packets = transport.take_packets(QUEUE_LIMIT);
        let output_ready = {
            let mut q = handle.queues.lock().unwrap();
            if q.reset == epoch && handle.running.load(Ordering::Acquire) {
                for frame in packets {
                    if q.output.len() < QUEUE_LIMIT {
                        q.output.push_back(DnsOutput { generation, frame });
                    } else {
                        handle.dropped_output.fetch_add(1, Ordering::Relaxed);
                    }
                }
                !q.output.is_empty()
            } else {
                false
            }
        };
        if output_ready {
            handle.signal();
        }
        let delay = transport
            .next_poll_ms(now())
            .map(|deadline| Duration::from_millis(deadline.saturating_sub(now())));
        tokio::select! {
            _ = handle.notify.notified() => {},
            result = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Ok((e, request, reply))) = result {
                    let current = handle.queues.lock().unwrap().reset;
                    if e == current && handle.running.load(Ordering::Acquire) {
                        let now_ms = now();
                        let key = coalesce_key(&request.wire, request.protocol);
                        let waiters = key
                            .as_ref()
                            .map(|key| coalescer.take_waiters(key))
                            .unwrap_or_default();
                        if let Some(key) = key {
                            coalescer.store_grace(key, reply.as_deref(), now_ms);
                        }
                        for waiter in waiters {
                            let rewritten = reply
                                .as_deref()
                                .and_then(|raw| rewrite_reply_for(raw, &waiter.wire));
                            respond(&handle, &mut transport, waiter, rewritten);
                        }
                        respond(&handle, &mut transport, request, reply);
                    }
                }
            },
            _ = async { match delay { Some(d) => tokio::time::sleep(d).await, None => std::future::pending::<()>().await } } => {},
        }
    }
    ingress.close();
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    transport.reset();
}
fn respond(
    handle: &DnsHandle,
    transport: &mut DnsTransport,
    request: DnsRequest,
    reply: Option<Vec<u8>>,
) {
    let reply = reply.or_else(|| {
        handle.failures.fetch_add(1, Ordering::Relaxed);
        error_response(&request.wire, ResponseCode::ServFail).ok()
    });
    let Some(reply) = reply else { return };
    let reply = if request.protocol == DnsProtocol::Udp {
        let limit = hickory_proto::op::Message::from_vec(&request.wire)
            .ok()
            .map(|q| {
                q.extensions()
                    .as_ref()
                    .map(|e| usize::from(e.max_payload()).max(512))
                    .unwrap_or(512)
                    .min(handle.mtu.saturating_sub(28))
            });
        if limit.is_some_and(|n| reply.len() <= n) {
            // Keep opaque classified answers byte-for-byte when no fitting is needed.
            Some(reply)
        } else {
            fit_udp_response(&request.wire, &reply, handle.mtu.saturating_sub(28))
                .ok()
                .or_else(|| {
                    handle.failures.fetch_add(1, Ordering::Relaxed);
                    let failure = error_response(&request.wire, ResponseCode::ServFail).ok()?;
                    fit_udp_response(&request.wire, &failure, handle.mtu.saturating_sub(28)).ok()
                })
        }
    } else {
        Some(reply)
    };
    if let Some(reply) = reply {
        let _ = transport.respond(request.id, reply);
    }
}
fn valid_local_cnames(wire: &[u8]) -> bool {
    use hickory_proto::{op::Message, rr::RData};
    let Ok(reply) = Message::from_vec(wire) else { return false };
    let Some(question) = reply.queries().first() else { return true };
    // Explicit CNAME queries return records without following the chain.
    if question.query_type() == hickory_proto::rr::RecordType::CNAME {
        return true;
    }
    let mut owners = std::collections::HashSet::new();
    let mut hops = 0;
    for record in reply.answers() {
        if let RData::CNAME(target) = record.data() {
            hops += 1;
            if hops > 8 || !owners.insert(record.name().to_lowercase())
                || owners.contains(&target.0.to_lowercase()) {
                return false;
            }
        }
    }
    hops < 8 || reply.answers().iter().any(|r| r.record_type() == question.query_type())
}
async fn execute(
    snapshot: Arc<DnsResolverSnapshot>,
    supply: Arc<SocketSupply>,
    runtime_ip: Ipv4Addr,
    original: &[u8],
    tcp: bool,
    mut plan: DnsDecision,
    summaries: Arc<Mutex<GroupSummaries>>,
    neg_cache: Arc<Mutex<NegativeCache>>,
    cache_generation: u64,
    start: Instant,
) -> Option<Vec<u8>> {
    // Retain each question for non-authoritative fallthrough. Targets use the
    // same snapshot rather than OS getaddrinfo or an unconditional physical hop.
    let mut query = original.to_vec();
    let mut prefixes = Vec::new();
    let mut aliases = std::collections::HashSet::new();
    let mut hops = 0usize;
    loop {
        let reply = match plan {
            DnsDecision::Reply(wire) => {
                if !valid_local_cnames(&wire) { return None; }
                wire
            },
            DnsDecision::Forward {
                servers,
                mut server_groups,
                allow_physical_fallback,
            } => {
                if server_groups.is_empty() && !servers.is_empty() {
                    server_groups.push(servers);
                }
                let order = snapshot.upstream_order();
                let (wire, from_group) =
                    match race_groups(
                        supply.clone(),
                        server_groups,
                        &query,
                        tcp,
                        summaries.clone(),
                        order,
                    )
                    .await
                    {
                        Some(wire) => (wire, true),
                        None if allow_physical_fallback => {
                            (
                                physical(
                                    supply.clone(),
                                    runtime_ip,
                                    &query,
                                    tcp,
                                    summaries.clone(),
                                    snapshot.physical_order(),
                                )
                                .await?,
                                false,
                            )
                        }
                        None => return None,
                    };
                if from_group && prefixes.is_empty() {
                    let now_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    neg_cache.lock().unwrap().store_if_generation(
                        &query,
                        &wire,
                        now_ms,
                        Some(cache_generation),
                    );
                }
                if !prefixes.is_empty() {
                    use hickory_proto::{op::{Message, Query}, rr::RData};
                    let response = Message::from_vec(&wire).ok()?;
                    let question = response.queries().first()?;
                    let cnames: Vec<_> = response.answers().iter().filter_map(|r| {
                        if let RData::CNAME(target) = r.data() { Some((r, target)) } else { None }
                    }).collect();
                    if response.response_code() == ResponseCode::NoError && !cnames.is_empty() {
                        if !response.answers().iter().any(|r| r.record_type() == question.query_type()) {
                            let mut target = Message::new();
                            target.set_id(response.id()).set_recursion_desired(true).add_query(
                                Query::query(cnames.last()?.1.0.clone(), question.query_type()));
                            plan = DnsDecision::ExternalCname {
                                query: target.to_vec().ok()?, response_prefix: wire,
                            };
                            continue;
                        }
                        for (record, target) in cnames {
                            hops += 1;
                            if hops > 8 || !aliases.insert(record.name().to_lowercase())
                                || aliases.contains(&target.0.to_lowercase()) {
                                return None;
                            }
                        }
                    }
                }
                wire
            }
            DnsDecision::ExternalCname {
                query: target,
                response_prefix,
            } => {
                let prefix = hickory_proto::op::Message::from_vec(&response_prefix).ok()?;
                for record in prefix.answers() {
                    if record.record_type() == hickory_proto::rr::RecordType::CNAME {
                        hops += 1;
                        if hops > 8 || !aliases.insert(record.name().to_lowercase()) {
                            return None;
                        }
                    }
                }
                let target_message = hickory_proto::op::Message::from_vec(&target).ok()?;
                if aliases.contains(&target_message.queries().first()?.name().to_lowercase()) {
                    return None;
                }
                prefixes.push((query, response_prefix));
                query = target;
                plan = snapshot.resolve(&query).ok()?;
                continue;
            }
        };
        let Some((owner_query, prefix)) = prefixes.pop() else {
            return Some(reply);
        };
        query = owner_query;
        plan = snapshot.complete_external_cname(&prefix, &reply).ok()?;
        // Completion owns NXDOMAIN fallthrough and the original envelope. Its
        // address synthesis omits target-side aliases; retain those aliases and
        // their terminal owner when this continuation crossed another chain.
        if let DnsDecision::Reply(ref mut wire) = plan {
            use hickory_proto::{op::Message, rr::RecordType};
            let target = Message::from_vec(&reply).ok()?;
            let mut completed = Message::from_vec(wire).ok()?;
            let intermediate: Vec<_> = target.answers().iter()
                .filter(|r| r.record_type() == RecordType::CNAME).cloned().collect();
            if !intermediate.is_empty() {
                let mut answers = completed.take_answers();
                let mut terminal = answers.split_off(Message::from_vec(&prefix).ok()?.answers().len());
                let terminal_name = target.answers().iter().rev().find_map(|r| {
                    if let hickory_proto::rr::RData::CNAME(name) = r.data() {
                        Some(name.0.clone())
                    } else { None }
                })?;
                for record in &mut terminal { record.set_name(terminal_name.clone()); }
                answers.extend(intermediate);
                answers.extend(terminal);
                completed.add_answers(answers);
                *wire = completed.to_vec().ok()?;
            }
        }
    }
}
async fn physical(
    supply: Arc<SocketSupply>,
    runtime_ip: Ipv4Addr,
    query: &[u8],
    tcp: bool,
    summaries: Arc<Mutex<GroupSummaries>>,
    order: Arc<Mutex<UpstreamOrder>>,
) -> Option<Vec<u8>> {
    let servers = supply
        .dns_servers()
        .into_iter()
        .filter(|ip| *ip != runtime_ip)
        .map(|ip| SocketAddr::from((ip, 53)))
        .collect();
    race_groups(supply, vec![servers], query, tcp, summaries, order).await
}

// ---------------------------------------------------------------------------
// Group-query observation (`dns:group-*`, P6 V6)
//
// P6 made one query race several upstreams at once (staggered starts, one 5 s
// group deadline, the first win cancels the rest). None of those decisions was
// observable on the device: this module emitted no line at all, so a PC capture
// could not tell one dead upstream from a whole group on its deadline, nor see a
// win cancel a member mid-flight.
//
// The lines are the DNS analogue of `DnsStats` above: INDEXES, RESULT TOKENS
// and DURATIONS, plus the queried domain (`name=`) and its record type
// (`qtype=`) on every detail line — the user-facing requirement that makes an
// `all-failed` readable. No server address and no reply content can ever reach
// one. `group=` is the group's position in the request's resolved group list
// (groups race concurrently). The window summary stays domain-free.
//
// RATE GATE (P6 V6, 2026-11-30): the detail lines are written ONLY for a slow or
// non-clean group. A healthy device answers every lookup in a few ms, so a
// per-member line per lookup would flush the ~1 minute hilog buffer with the
// boring case and bury the dead-group evidence this observation exists for.
// Healthy lookups are counted into a per-group window instead and reported as
// ONE `dns:group-summary` line per `GROUP_SUMMARY_MS` (see `GroupSummaries`).
// ---------------------------------------------------------------------------

/// A group at or above this total gets the detail lines even when every member
/// succeeded: past 250 ms the lookup is what a capture needs to explain.
const GROUP_SLOW_MS: u128 = 250;
/// The healthy group's aggregate cadence — the same 10 s window as
/// `peer_conn::HEALTH_SUMMARY_MS`. The window closes LAZILY on the first lookup
/// at least this far after the window's first one, so no timer is added.
const GROUP_SUMMARY_MS: u64 = 10_000;

/// One member attempt's domain-free outcome: the `result=` token of its line.
enum MemberOutcome<T> {
    /// A usable reply (not SERVFAIL/REFUSED): this member can win the group.
    Answer(T),
    /// The exchange's own 4 s bound elapsed (`DnsUpstreamError::Timeout`).
    Timeout,
    /// A plain retryable rcode, SERVFAIL/REFUSED without EDE Prohibited:
    /// failover happens, but the order is kept (Official upstream.go:571-576
    /// @a417181c, #8813).
    Servfail,
    /// The protected socket could not be supplied or the query was rejected
    /// before sending: this is our own path, not an upstream failure. Failover
    /// continues, but the order is kept.
    Local,
    /// A transport error before the exchange bound: failover and demotion.
    Transport,
    /// A retryable rcode carrying EDNS Extended Error Code 18 (Prohibited):
    /// failover and demotion (Official upstream.go:571-576 @a417181c, #8813).
    Prohibited,
}

impl<T> MemberOutcome<T> {
    /// The `result=` token of the member line.
    fn token(&self) -> &'static str {
        match self {
            Self::Answer(_) => "ok",
            Self::Timeout => "timeout",
            Self::Servfail | Self::Local | Self::Transport | Self::Prohibited => "servfail",
        }
    }

    /// The usable reply, if this member produced one.
    fn answer(self) -> Option<T> {
        match self {
            Self::Answer(value) => Some(value),
            Self::Timeout | Self::Servfail | Self::Local | Self::Transport | Self::Prohibited => None,
        }
    }

    /// Whether this member's failure moves it to the end of its group. A valid
    /// answer is never a failure; plain SERVFAIL/REFUSED keep the order.
    fn demote(&self) -> bool {
        matches!(self, Self::Timeout | Self::Transport | Self::Prohibited)
    }
}

/// Emit one group line on the frozen channel (+ test-only capture below).
/// Deliberately [`crate::hilog::emit`], not `emit_evidence`: these are per-query
/// diagnostics and must never spend the phone log's small evidence budget.
fn emit_group_line(line: &str) {
    crate::hilog::emit(line);
    #[cfg(test)]
    GROUP_LINES.with(|lines| lines.borrow_mut().push(line.to_string()));
}

#[cfg(test)]
thread_local! {
    /// Test-only capture of the group lines emitted on this thread (repo idiom,
    /// cf. `n2h_collector`'s `CTX_LINES`). The paused-clock tests run every
    /// spawned member future on the test thread, so a thread-local capture
    /// cannot pick up another test's lines.
    static GROUP_LINES: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Drained capture of the group lines (test only).
#[cfg(test)]
fn take_group_lines() -> Vec<String> {
    GROUP_LINES.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
}

/// `dns:group-start|group=N|upstreams=i|stagger_ms=x|deadline_ms=y|name=…|qtype=…`
/// — the group shape ONCE per group, written together with the other detail
/// lines once the verdict says the group is worth reporting. `deadline_ms` is
/// the bound this path actually enforces: the shared 5 s group deadline for a
/// race, the member's own 4 s exchange bound for a lone upstream.
fn group_start_line(
    group: usize,
    name: &str,
    qtype: &str,
    upstreams: usize,
    stagger: Duration,
    deadline: Duration,
) -> String {
    format!(
        "dns:group-start|group={group}|upstreams={upstreams}|stagger_ms={}|deadline_ms={}|\
         name={name}|qtype={qtype}",
        stagger.as_millis(),
        deadline.as_millis()
    )
}

/// `dns:group-member|group=N|member=i|started_at_ms=x|result=…|elapsed_ms=y|
/// name=…|qtype=…` — ONE line per started member, in member order.
/// `started_at_ms` is measured from the group start, so the stagger is visible
/// without a second "started" line per member; `result` is
/// `ok|timeout|servfail|cancelled`.
fn group_member_line(
    group: usize,
    name: &str,
    qtype: &str,
    member: usize,
    started_at_ms: u128,
    result: &str,
    elapsed_ms: u128,
) -> String {
    format!(
        "dns:group-member|group={group}|member={member}|started_at_ms={started_at_ms}|\
         result={result}|elapsed_ms={elapsed_ms}|name={name}|qtype={qtype}"
    )
}

/// `dns:group-verdict|group=N|verdict=first-win|deadline|all-failed|total_ms=x`
/// plus `winner=i` ONLY for `first-win`: a fabricated winner index on a group
/// that had none would be worse than an absent field; then `name=…|qtype=…`.
fn group_verdict_line(
    group: usize,
    name: &str,
    qtype: &str,
    verdict: &str,
    total_ms: u128,
    winner: Option<usize>,
) -> String {
    match winner {
        Some(winner) => format!(
            "dns:group-verdict|group={group}|verdict={verdict}|total_ms={total_ms}|\
             winner={winner}|name={name}|qtype={qtype}"
        ),
        None => format!(
            "dns:group-verdict|group={group}|verdict={verdict}|total_ms={total_ms}|\
             name={name}|qtype={qtype}"
        ),
    }
}

fn group_agg_verdict_line(name: &str, qtype: &str, verdict: &str, count: u64) -> String {
    format!(
        "dns:group-agg|name={name}|qtype={qtype}|verdict={verdict}|count={count}|window_s=10"
    )
}

fn group_agg_member_line(name: &str, qtype: &str, result: &str, count: u64) -> String {
    format!(
        "dns:group-agg|name={name}|qtype={qtype}|member_result={result}|count={count}|window_s=10"
    )
}

/// The queried domain and record type of ONE query wire, as printed on the
/// group's detail lines. The name is the query's presentation form verbatim
/// (the user asked to see the domain as queried); a malformed wire falls back
/// to `?` so the field is still present.
fn query_question(query: &[u8]) -> (String, String) {
    use hickory_proto::op::Message;
    Message::from_vec(query)
        .ok()
        .and_then(|message| {
            message
                .queries()
                .first()
                .map(|question| (question.name().to_string(), question.query_type().to_string()))
        })
        .unwrap_or_else(|| ("?".into(), "?".into()))
}

/// One member's recorded exit — the per-member fields of its detail line.
/// The queried name and type are passed separately to the line builders.
struct MemberRecord {
    member: usize,
    started_at_ms: u128,
    result: &'static str,
    elapsed_ms: u128,
    /// Completion order inside the race: completed attempts first (in the
    /// order they finished), then unanswered members in start order — the
    /// order failures are reported and demoted (Official upstream.go:456-483).
    order: usize,
    /// Failure category that moves this member to the end of the group.
    demote: bool,
}

/// The members of ONE group's race. Every started member ends with exactly one
/// record: its attempt pushes the real outcome, and a member still in flight when
/// the race returns is recorded `cancelled` AT THAT INSTANT — so the verdict, the
/// detail lines and the summary counts all see the same complete member set,
/// independent of when the aborted futures are actually dropped.
#[derive(Default)]
struct GroupMembers {
    started: Vec<(usize, u128)>,
    records: Vec<MemberRecord>,
}

impl GroupMembers {
    fn started(&mut self, member: usize, started_at_ms: u128) {
        self.started.push((member, started_at_ms));
    }

    fn finished(
        &mut self,
        member: usize,
        started_at_ms: u128,
        result: &'static str,
        elapsed_ms: u128,
        demote: bool,
    ) {
        self.records.push(MemberRecord {
            member,
            started_at_ms,
            result,
            elapsed_ms,
            order: self.records.len(),
            demote,
        });
    }

    /// Complete the set at the verdict instant and return it in member order.
    fn complete(mut self, total_ms: u128) -> Vec<MemberRecord> {
        for (member, started_at_ms) in &self.started {
            if !self.records.iter().any(|record| record.member == *member) {
                self.records.push(MemberRecord {
                    member: *member,
                    started_at_ms: *started_at_ms,
                    result: "cancelled",
                    elapsed_ms: total_ms.saturating_sub(*started_at_ms),
                    order: self.records.len(),
                    demote: false,
                });
            }
        }
        self.records.sort_by_key(|record| record.member);
        self.records
    }
}

const GROUP_DEDUP_WINDOW_MS: u64 = 10_000;
const GROUP_DEDUP_MAX_KEYS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum DetailKey {
    Verdict { name: String, qtype: String, verdict: String },
    Member { name: String, qtype: String, result: String },
}

#[derive(Debug, Clone, Default)]
struct DetailWindow {
    first_ms: u64,
    /// Number of suppressed occurrences inside this key's 10 s window.
    suppressed: u64,
}

#[derive(Debug, Clone)]
struct DetailOutcome {
    seen_ms: u64,
    signature: String,
}

/// Log-volume reduction for the DNS group detail lines: per-key 10 s windows
/// suppress repeated `(name, qtype, verdict)` / `(name, qtype, member_result)`
/// emissions and emit one `dns:group-agg` line when an expired key reappears.
/// The key table is bounded (recent 10 s only, hard cap 256); over the cap the
/// caller falls back to the original per-line output.
#[derive(Debug, Default)]
struct GroupDetailDedup {
    entries: BTreeMap<DetailKey, DetailWindow>,
    outcomes: BTreeMap<(String, String), DetailOutcome>,
}

impl GroupDetailDedup {
    fn prune(&mut self, now_ms: u64) {
        self.entries
            .retain(|_, entry| now_ms.saturating_sub(entry.first_ms) < GROUP_DEDUP_WINDOW_MS);
        let domains: BTreeSet<(String, String)> = self
            .entries
            .keys()
            .map(|key| match key {
                DetailKey::Verdict { name, qtype, .. }
                | DetailKey::Member { name, qtype, .. } => (name.clone(), qtype.clone()),
            })
            .collect();
        self.outcomes
            .retain(|domain, outcome| {
                domains.contains(domain)
                    && now_ms.saturating_sub(outcome.seen_ms) < GROUP_DEDUP_WINDOW_MS
            });
    }

    fn remove_domain_entries(&mut self, name: &str, qtype: &str) -> Vec<(DetailKey, DetailWindow)> {
        let mut removed = Vec::new();
        let keys: Vec<DetailKey> = self
            .entries
            .keys()
            .filter(|key| match key {
                DetailKey::Verdict { name: n, qtype: q, .. }
                | DetailKey::Member { name: n, qtype: q, .. } => n == name && q == qtype,
            })
            .cloned()
            .collect();
        for key in keys {
            if let Some(window) = self.entries.remove(&key) {
                removed.push((key, window));
            }
        }
        removed
    }

    #[allow(clippy::too_many_arguments)]
    fn observe(
        &mut self,
        group: usize,
        name: &str,
        qtype: &str,
        len: usize,
        stagger: Duration,
        deadline: Duration,
        verdict: &str,
        total_ms: u128,
        winner: Option<usize>,
        members: &[MemberRecord],
        base_detailed: bool,
        now_ms: u64,
    ) -> (Vec<String>, u64) {
        let domain = (name.to_string(), qtype.to_string());
        let mut signature = verdict.to_string();
        signature.push('|');
        for member in members {
            signature.push_str(member.result);
            signature.push(',');
        }
        let result_changed = self
            .outcomes
            .get(&domain)
            .filter(|outcome| now_ms.saturating_sub(outcome.seen_ms) < GROUP_DEDUP_WINDOW_MS)
            .is_some_and(|outcome| outcome.signature != signature);
        let detailed = base_detailed || result_changed;
        if !detailed {
            if let Some(outcome) = self.outcomes.get_mut(&domain) {
                outcome.seen_ms = now_ms;
            }
            self.prune(now_ms);
            return (Vec::new(), 0);
        }

        let verdict_key = DetailKey::Verdict {
            name: name.to_string(),
            qtype: qtype.to_string(),
            verdict: verdict.to_string(),
        };
        let member_keys: Vec<DetailKey> = members
            .iter()
            .map(|member| DetailKey::Member {
                name: name.to_string(),
                qtype: qtype.to_string(),
                result: member.result.to_string(),
            })
            .collect();
        let mut lines = Vec::new();

        if result_changed {
            self.remove_domain_entries(name, qtype);
        } else if let Some(existing) = self.entries.get(&verdict_key) {
            if now_ms.saturating_sub(existing.first_ms) < GROUP_DEDUP_WINDOW_MS {
                // Same key within its 10 s window: count, emit nothing.
                if let Some(entry) = self.entries.get_mut(&verdict_key) {
                    entry.suppressed += 1;
                }
                for key in &member_keys {
                    if let Some(entry) = self.entries.get_mut(key) {
                        entry.suppressed += 1;
                    }
                }
                if let Some(outcome) = self.outcomes.get_mut(&domain) {
                    outcome.seen_ms = now_ms;
                }
                let suppressed = (2 + members.len()) as u64;
                self.prune(now_ms);
                return (lines, suppressed);
            }
            // Expired key reappears: emit the aggregate line(s) for the old
            // window, then the full detail block starts a new window.
            let removed = self.remove_domain_entries(name, qtype);
            for (key, window) in removed {
                if window.suppressed == 0 {
                    continue;
                }
                match key {
                    DetailKey::Verdict { verdict, .. } => lines.push(group_agg_verdict_line(
                        name,
                        qtype,
                        &verdict,
                        window.suppressed,
                    )),
                    DetailKey::Member { result, .. } => lines.push(group_agg_member_line(
                        name,
                        qtype,
                        &result,
                        window.suppressed,
                    )),
                }
            }
        }

        // First emission, result change, or post-expiry new window: keep the
        // original block (start + every member + verdict) unless the key table
        // is at its hard cap, in which case emit per line without dedup state.
        self.prune(now_ms);
        let mut unique_keys = Vec::with_capacity(1 + member_keys.len());
        unique_keys.push(verdict_key.clone());
        for key in &member_keys {
            if !unique_keys.contains(key) {
                unique_keys.push(key.clone());
            }
        }
        let missing = unique_keys
            .iter()
            .filter(|key| !self.entries.contains_key(*key))
            .count();
        let over_cap = self.entries.len().saturating_add(missing) > GROUP_DEDUP_MAX_KEYS;
        lines.push(group_start_line(group, name, qtype, len, stagger, deadline));
        for member in members {
            lines.push(group_member_line(
                group,
                name,
                qtype,
                member.member,
                member.started_at_ms,
                member.result,
                member.elapsed_ms,
            ));
        }
        lines.push(group_verdict_line(
            group,
            name,
            qtype,
            verdict,
            total_ms,
            if winner.is_some() { winner } else { None },
        ));
        if over_cap {
            self.prune(now_ms);
            return (lines, 0);
        }
        for key in unique_keys {
            self.entries
                .insert(key, DetailWindow { first_ms: now_ms, suppressed: 0 });
        }
        self.outcomes.insert(
            domain,
            DetailOutcome {
                seen_ms: now_ms,
                signature,
            },
        );
        self.prune(now_ms);
        (lines, 0)
    }
}

pub(crate) const NEG_CACHE_MAX_TTL: u64 = 120;
const NEG_CACHE_MAX_ENTRIES: usize = 256;
const COALESCE_WINDOW_MS: u64 = 100;
const COALESCE_MAX: usize = MAX_QUERIES;

/// Canonical query identity: lowercase qname, qtype, class and the EDNS DO bit.
fn canonical_query(wire: &[u8]) -> Option<(String, String, u16, bool)> {
    let message = Message::from_vec(wire).ok()?;
    let question = message.queries().first()?;
    let do_bit = message
        .extensions()
        .as_ref()
        .is_some_and(|edns| edns.flags().dnssec_ok);
    Some((
        question.name().to_lowercase().to_string(),
        question.query_type().to_string(),
        u16::from(question.query_class()),
        do_bit,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NegCacheKey {
    name: String,
    qtype: String,
    class: u16,
    do_bit: bool,
}

#[derive(Debug, Clone)]
struct NegEntry {
    rcode: ResponseCode,
    authority: Vec<Record>,
    written_ms: u64,
    ttl_ms: u64,
}

/// RFC 2308 negative cache for configured-group first-win answers. Keys are
/// `(qname, qtype, class, DO)`, values carry the rcode + SOA authority. Bounded
/// at 256 entries; expired entries are pruned on lookup/store.
#[derive(Debug, Default)]
struct NegativeCache {
    entries: BTreeMap<NegCacheKey, NegEntry>,
    generation: u64,
}

impl NegativeCache {
    fn generation(&self) -> u64 {
        self.generation
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn prune(&mut self, now_ms: u64) {
        self.entries
            .retain(|_, entry| now_ms.saturating_sub(entry.written_ms) < entry.ttl_ms);
    }

    fn lookup(&mut self, query: &[u8], now_ms: u64) -> Option<Vec<u8>> {
        let (name, qtype, class, do_bit) = canonical_query(query)?;
        if class != u16::from(DNSClass::IN) {
            return None;
        }
        let key = NegCacheKey { name, qtype, class, do_bit };
        let entry = self.entries.get(&key)?.clone();
        let elapsed_ms = now_ms.saturating_sub(entry.written_ms);
        if elapsed_ms >= entry.ttl_ms {
            self.entries.remove(&key);
            return None;
        }
        let elapsed_secs = elapsed_ms / 1000;
        let ttl_secs = entry.ttl_ms / 1000;
        let remaining = ttl_secs.saturating_sub(elapsed_secs);
        if remaining == 0 {
            self.entries.remove(&key);
            return None;
        }
        render_negative(query, entry.rcode, &entry.authority, remaining as u32)
    }

    fn store(&mut self, query: &[u8], response: &[u8], now_ms: u64) {
        self.store_if_generation(query, response, now_ms, None);
    }

    fn store_if_generation(
        &mut self,
        query: &[u8],
        response: &[u8],
        now_ms: u64,
        expected_generation: Option<u64>,
    ) {
        if expected_generation.is_some_and(|generation| generation != self.generation) {
            return;
        }
        let Some((name, qtype, class, do_bit)) = canonical_query(query) else { return };
        if class != u16::from(DNSClass::IN) {
            return;
        }
        let Ok(message) = Message::from_vec(response) else { return };
        let rcode = message.response_code();
        let negative = (rcode == ResponseCode::NoError && message.answers().is_empty())
            || rcode == ResponseCode::NXDomain;
        if !negative {
            return;
        }
        let authority: Vec<Record> = message
            .name_servers()
            .iter()
            .filter(|record| record.record_type() == RecordType::SOA)
            .cloned()
            .collect();
        if authority.is_empty() {
            return;
        }
        let mut ttl_secs: Option<u32> = None;
        for record in &authority {
            if let RData::SOA(soa) = record.data() {
                let ttl = record.ttl().min(soa.minimum());
                ttl_secs = Some(ttl_secs.map_or(ttl, |current| current.min(ttl)));
            }
        }
        let Some(ttl_secs) = ttl_secs else { return };
        if ttl_secs == 0 {
            return;
        }
        let ttl_secs = u64::from(ttl_secs).min(NEG_CACHE_MAX_TTL);
        let key = NegCacheKey { name, qtype, class, do_bit };
        self.prune(now_ms);
        if !self.entries.contains_key(&key) && self.entries.len() >= NEG_CACHE_MAX_ENTRIES {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.written_ms)
                .map(|(key, _)| key.clone())
            {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(
            key,
            NegEntry {
                rcode,
                authority,
                written_ms: now_ms,
                ttl_ms: ttl_secs * 1000,
            },
        );
    }
}

fn render_negative(
    query: &[u8],
    rcode: ResponseCode,
    authority: &[Record],
    remaining_ttl: u32,
) -> Option<Vec<u8>> {
    let request = Message::from_vec(query).ok()?;
    let mut response = Message::new();
    response
        .set_id(request.id())
        .set_message_type(MessageType::Response)
        .set_op_code(request.op_code())
        .set_recursion_desired(request.recursion_desired())
        .set_checking_disabled(request.checking_disabled())
        .set_recursion_available(true)
        .set_response_code(rcode)
        .add_queries(request.queries().iter().cloned());
    if let Some(request_edns) = request.extensions() {
        let mut edns = Edns::new();
        edns.set_version(0)
            .set_max_payload(request_edns.max_payload().max(512))
            .set_dnssec_ok(request_edns.flags().dnssec_ok);
        response.set_edns(edns);
    }
    for record in authority {
        let mut record = record.clone();
        record.set_ttl(remaining_ttl);
        response.add_name_server(record);
    }
    response.to_vec().ok()
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CoalesceKey {
    name: String,
    qtype: String,
    class: u16,
    do_bit: bool,
    tcp: bool,
}

fn coalesce_key(query: &[u8], protocol: DnsProtocol) -> Option<CoalesceKey> {
    let (name, qtype, class, do_bit) = canonical_query(query)?;
    Some(CoalesceKey {
        name,
        qtype,
        class,
        do_bit,
        tcp: matches!(protocol, DnsProtocol::Tcp),
    })
}

#[derive(Debug)]
struct GraceEntry {
    reply: Vec<u8>,
    expires_ms: u64,
}

/// Worker-local in-flight/grace coalescing table. A second same-key request
/// within the in-flight or 100 ms grace window attaches instead of spawning a
/// new upstream query; waiters get the first reply with their own ID/question.
#[derive(Debug, Default)]
struct Coalescer {
    inflight: BTreeMap<CoalesceKey, Vec<DnsRequest>>,
    grace: BTreeMap<CoalesceKey, GraceEntry>,
}

impl Coalescer {
    fn clear(&mut self) {
        self.inflight.clear();
        self.grace.clear();
    }

    fn prune(&mut self, now_ms: u64) {
        self.grace.retain(|_, entry| entry.expires_ms > now_ms);
    }

    fn waiters_len(&self) -> usize {
        self.inflight.values().map(Vec::len).sum()
    }

    fn inflight_contains(&self, key: &CoalesceKey) -> bool {
        self.inflight.contains_key(key)
    }

    fn can_attach(&self, key: &CoalesceKey) -> bool {
        self.inflight.contains_key(key) && self.waiters_len() < MAX_QUERIES
    }

    fn attach(&mut self, key: &CoalesceKey, request: DnsRequest) {
        if let Some(waiters) = self.inflight.get_mut(key) {
            waiters.push(request);
        }
    }

    fn start(&mut self, key: CoalesceKey) {
        if self.inflight.len() < COALESCE_MAX && !self.inflight.contains_key(&key) {
            self.inflight.insert(key, Vec::new());
        }
    }

    fn take_waiters(&mut self, key: &CoalesceKey) -> Vec<DnsRequest> {
        self.inflight.remove(key).unwrap_or_default()
    }

    fn take_grace(&mut self, key: &CoalesceKey, now_ms: u64) -> Option<Vec<u8>> {
        self.prune(now_ms);
        self.grace.get(key).map(|entry| entry.reply.clone())
    }

    fn store_grace(&mut self, key: CoalesceKey, reply: Option<&[u8]>, now_ms: u64) {
        let Some(reply) = reply else { return };
        self.prune(now_ms);
        if self.grace.len() >= COALESCE_MAX && !self.grace.contains_key(&key) {
            if let Some(oldest) = self
                .grace
                .iter()
                .min_by_key(|(_, entry)| entry.expires_ms)
                .map(|(key, _)| key.clone())
            {
                self.grace.remove(&oldest);
            }
        }
        self.grace.insert(
            key,
            GraceEntry {
                reply: reply.to_vec(),
                expires_ms: now_ms.saturating_add(COALESCE_WINDOW_MS),
            },
        );
    }
}

/// Rewrite a reply wire for another local request: the coalesced/grace cache
/// shares the answer content, but each waiter must see its own DNS ID and
/// question.
fn rewrite_reply_for(reply: &[u8], request_wire: &[u8]) -> Option<Vec<u8>> {
    let request = Message::from_vec(request_wire).ok()?;
    let mut message = Message::from_vec(reply).ok()?;
    message.set_id(request.id());
    message.set_recursion_desired(request.recursion_desired());
    message.queries_mut().clear();
    for question in request.queries() {
        message.add_query(question.clone());
    }
    message.to_vec().ok()
}

/// One window's counters for one group (`dns:group-summary`). `deadline` counts
/// verdicts; `member_*` count member exits inside those groups.
#[derive(Default)]
struct GroupWindow {
    lookups: u64,
    first_win: u64,
    deadline: u64,
    all_failed: u64,
    member_ok: u64,
    member_timeout: u64,
    member_servfail: u64,
    member_cancelled: u64,
    last_total_ms: u128,
    dedup: u64,
    neg_cache_hit: u64,
    coalesced: u64,
}

#[derive(Default)]
struct GroupSlot {
    window: GroupWindow,
    /// Start of the open window (ms since `GroupSummaries::origin`); `None`
    /// until this group's first lookup.
    window_start_ms: Option<u64>,
    /// The shape of the last lookup, so the summary states the configuration
    /// even when no `group-start` line was written.
    stagger_ms: u128,
    deadline_ms: u128,
}

/// Per-group window counters for the periodic `dns:group-summary` line. Owned by
/// ONE DNS worker, never a process global: a test builds a fresh one, so parallel
/// tests cannot share a window. The window clock is `tokio::time::Instant` so a
/// paused-clock test drives whole windows with zero real waiting.
struct GroupSummaries {
    origin: tokio::time::Instant,
    slots: Vec<GroupSlot>,
    detail: GroupDetailDedup,
}

impl GroupSummaries {
    fn new() -> Self {
        Self {
            origin: tokio::time::Instant::now(),
            slots: Vec::new(),
            detail: GroupDetailDedup::default(),
        }
    }

    fn ensure_slot(&mut self, group: usize) -> &mut GroupSlot {
        if self.slots.len() <= group {
            self.slots.resize_with(group + 1, GroupSlot::default);
        }
        &mut self.slots[group]
    }

    /// Record a negative-cache hit without advancing/opening the 10 s window
    /// and without counting it as an upstream `lookups` entry.
    fn note_neg_cache_hit(&mut self, group: usize) {
        self.ensure_slot(group).window.neg_cache_hit += 1;
    }

    /// Record a coalesced local request (in-flight waiter or grace hit).
    fn note_coalesced(&mut self, group: usize) {
        self.ensure_slot(group).window.coalesced += 1;
    }

    /// Count one group verdict into its window and run the detail dedup. Returns
    /// the detail/aggregate lines for this lookup plus the summary line when
    /// this lookup closes a full window: the summary reports the window that
    /// just ENDED (`window_ms` is measured, like `peer_conn`'s periodic lines)
    /// and this lookup opens the next one.
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        group: usize,
        name: &str,
        qtype: &str,
        verdict: &str,
        total_ms: u128,
        stagger: Duration,
        deadline: Duration,
        members: &[MemberRecord],
        len: usize,
        winner: Option<usize>,
        base_detailed: bool,
    ) -> (Vec<String>, Option<String>) {
        let now_ms = self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.ensure_slot(group);
        let mut summary = None;
        {
            let slot = &mut self.slots[group];
            slot.stagger_ms = stagger.as_millis();
            slot.deadline_ms = deadline.as_millis();
            match slot.window_start_ms {
                None => slot.window_start_ms = Some(now_ms),
                Some(start) if now_ms.saturating_sub(start) >= GROUP_SUMMARY_MS => {
                    summary = Some(group_summary_line(
                        group,
                        now_ms - start,
                        &slot.window,
                        slot.stagger_ms,
                        slot.deadline_ms,
                    ));
                    slot.window = GroupWindow::default();
                    slot.window_start_ms = Some(now_ms);
                }
                Some(_) => {}
            }
        }
        let (detail_lines, suppressed_lines) = self.detail.observe(
            group,
            name,
            qtype,
            len,
            stagger,
            deadline,
            verdict,
            total_ms,
            winner,
            members,
            base_detailed,
            now_ms,
        );
        {
            let slot = &mut self.slots[group];
            let window = &mut slot.window;
            window.dedup = window.dedup.saturating_add(suppressed_lines);
            window.lookups += 1;
            match verdict {
                "first-win" => window.first_win += 1,
                "deadline" => window.deadline += 1,
                _ => window.all_failed += 1,
            }
            for member in members {
                match member.result {
                    "ok" => window.member_ok += 1,
                    "timeout" => window.member_timeout += 1,
                    "servfail" => window.member_servfail += 1,
                    _ => window.member_cancelled += 1,
                }
            }
            window.last_total_ms = total_ms;
        }
        (detail_lines, summary)
    }
}

/// `dns:group-summary|group=N|window_ms=…|lookups=…|first_win=…|deadline=…|
/// all_failed=…|member_ok=…|member_timeout=…|member_servfail=…|
/// member_cancelled=…|last_total_ms=…|stagger_ms=…|deadline_ms=…|dedup=…|
/// neg_cache_hit=…|coalesced=…` — the ONLY line
/// a healthy group writes, so the device sees the 2-upstream group's first wins
/// and its configuration at a fixed ~1 line / 10 s per group instead of `2+len`
/// lines per lookup.
fn group_summary_line(
    group: usize,
    window_ms: u64,
    window: &GroupWindow,
    stagger_ms: u128,
    deadline_ms: u128,
) -> String {
    format!(
        "dns:group-summary|group={group}|window_ms={window_ms}|lookups={}|first_win={}|\
         deadline={}|all_failed={}|member_ok={}|member_timeout={}|member_servfail={}|\
         member_cancelled={}|last_total_ms={}|stagger_ms={stagger_ms}|deadline_ms={deadline_ms}|\
         dedup={}|neg_cache_hit={}|coalesced={}",
        window.lookups,
        window.first_win,
        window.deadline,
        window.all_failed,
        window.member_ok,
        window.member_timeout,
        window.member_servfail,
        window.member_cancelled,
        window.last_total_ms,
        window.dedup,
        window.neg_cache_hit,
        window.coalesced,
    )
}

/// One group's race, its gated detail lines and its window summary. Generic over
/// the member attempt so the paused-clock tests drive synthetic members with zero
/// real waiting; [`query_member`] is the production attempt.
///
/// Emission rules (P6 V6 rate gate):
/// - the three detail lines are written ONLY when the group was slow
///   (`total_ms >= GROUP_SLOW_MS`) or not clean (any member `!= ok`, or a
///   `deadline`/`all-failed` verdict) — a healthy fast first win writes none;
/// - every verdict is counted into its group's window, and the first lookup to
///   close a `GROUP_SUMMARY_MS` window emits ONE `dns:group-summary`.
///
/// The verdict is the race's OWN outcome, never re-derived from side channels: a
/// returned answer is `first-win`, `None` at the group deadline is `deadline`,
/// and `None` earlier is `all-failed`. A lone upstream has no group deadline, so
/// it can only be `first-win` or `all-failed`.
async fn race_observed<T, F, Fut>(
    group: usize,
    name: &str,
    qtype: &str,
    len: usize,
    deadline: Duration,
    summaries: Arc<Mutex<GroupSummaries>>,
    attempt: F,
) -> Option<T>
where
    T: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = MemberOutcome<T>> + Send + 'static,
{
    race_observed_inner(
        group, name, qtype, len, deadline, summaries, None, attempt,
    )
    .await
}

/// The production group race: apply the group's learned start order before the
/// race and record which members proved bad while another one answered
/// (Official upstream.go:390-523 @a417181c, #8813). Only a group of more than
/// one member can demote, and only when some member produced a usable answer.
async fn race_observed_group<T, F, Fut>(
    group: usize,
    name: &str,
    qtype: &str,
    order: Arc<Mutex<UpstreamOrder>>,
    servers: Vec<SocketAddr>,
    deadline: Duration,
    summaries: Arc<Mutex<GroupSummaries>>,
    mut attempt: F,
) -> Option<T>
where
    T: Send + 'static,
    F: FnMut(SocketAddr) -> Fut,
    Fut: Future<Output = MemberOutcome<T>> + Send + 'static,
{
    // Never hold the order lock across an await.
    let ordered = Arc::new(order.lock().unwrap().order(&servers));
    let len = ordered.len();
    let group_key = Arc::new(servers);
    let members = ordered.clone();
    race_observed_inner(
        group,
        name,
        qtype,
        len,
        deadline,
        summaries,
        Some((order, group_key, ordered)),
        move |idx| attempt(members[idx]),
    )
    .await
}

async fn race_observed_inner<T, F, Fut>(
    group: usize,
    name: &str,
    qtype: &str,
    len: usize,
    deadline: Duration,
    summaries: Arc<Mutex<GroupSummaries>>,
    demotion: Option<(
        Arc<Mutex<UpstreamOrder>>,
        Arc<Vec<SocketAddr>>,
        Arc<Vec<SocketAddr>>,
    )>,
    mut attempt: F,
) -> Option<T>
where
    T: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = MemberOutcome<T>> + Send + 'static,
{
    let started = tokio::time::Instant::now();
    // Official upstream.go:407-425 tryRace: a lone member has no group race, so
    // nothing is staggered and only its own exchange bound applies.
    let stagger = if len <= 1 { Duration::ZERO } else { stagger_share(len, deadline) };
    let collected = Arc::new(Mutex::new(GroupMembers::default()));
    let (answer, winner) = if len == 1 {
        collected.lock().unwrap().started(0, 0);
        let outcome = attempt(0).await;
        let elapsed_ms = started.elapsed().as_millis();
        collected
            .lock()
            .unwrap()
            .finished(0, 0, outcome.token(), elapsed_ms, outcome.demote());
        (outcome.answer(), Some(0))
    } else {
        // The attempt's payload carries its own index, so the winning member is
        // named exactly: a shared cell written by whichever future finished last
        // could disagree with the value the race actually returned when two
        // members answer in the same tick.
        let members = collected.clone();
        match race_staggered(len, deadline, move |idx| {
            let started_at_ms = started.elapsed().as_millis();
            members.lock().unwrap().started(idx, started_at_ms);
            let member = attempt(idx);
            let collected = members.clone();
            async move {
                let outcome = member.await;
                let elapsed_ms = started.elapsed().as_millis().saturating_sub(started_at_ms);
                collected
                    .lock()
                    .unwrap()
                    .finished(
                        idx,
                        started_at_ms,
                        outcome.token(),
                        elapsed_ms,
                        outcome.demote(),
                    );
                outcome.answer().map(|value| (idx, value))
            }
        })
        .await
        {
            Some((winner, value)) => (Some(value), Some(winner)),
            None => (None, None),
        }
    };
    let total_ms = started.elapsed().as_millis();
    let verdict = if answer.is_some() {
        "first-win"
    } else if len > 1 && total_ms >= deadline.as_millis() {
        // No answer and the group's whole deadline was spent: the members still
        // in flight were aborted, they did not exhaust their own bounds.
        "deadline"
    } else {
        "all-failed"
    };
    let members = std::mem::take(&mut *collected.lock().unwrap()).complete(total_ms);
    if answer.is_some() && len > 1 {
        if let Some((order, group_key, ordered)) = &demotion {
            // Official upstream.go:456-483: every demotable failure of this
            // race, plus the members still unanswered after at least one
            // stagger share, move to the end in failure-report order. A member
            // that answered, or a plain SERVFAIL/REFUSED, stays where it is.
            let stagger_ms = stagger.as_millis();
            let mut failed: Vec<(usize, SocketAddr)> = members
                .iter()
                .filter(|member| {
                    member.demote
                        || (member.result == "cancelled" && member.elapsed_ms >= stagger_ms)
                })
                .map(|member| (member.order, ordered[member.member]))
                .collect();
            failed.sort_by_key(|(completed, _)| *completed);
            let mut order = order.lock().unwrap();
            for (_, upstream) in failed {
                order.demote(group_key.as_slice(), upstream);
            }
        }
    }
    let base_detailed = total_ms >= GROUP_SLOW_MS
        || verdict != "first-win"
        || members.iter().any(|member| member.result != "ok");
    let (detail_lines, summary_line) = summaries.lock().unwrap().record(
        group,
        name,
        qtype,
        verdict,
        total_ms,
        stagger,
        deadline,
        &members,
        len,
        if answer.is_some() { winner } else { None },
        base_detailed,
    );
    for line in &detail_lines {
        emit_group_line(line);
    }
    if let Some(line) = summary_line {
        emit_group_line(&line);
    }
    answer
}

async fn race_groups(
    supply: Arc<SocketSupply>,
    groups: Vec<Vec<SocketAddr>>,
    query: &[u8],
    tcp: bool,
    summaries: Arc<Mutex<GroupSummaries>>,
    order: Arc<Mutex<UpstreamOrder>>,
) -> Option<Vec<u8>> {
    let mut tasks = JoinSet::new();
    let (name, qtype) = query_question(query);
    for (index, group) in groups.into_iter().enumerate() {
        let query = query.to_vec();
        let supply = supply.clone();
        let summaries = summaries.clone();
        let order = order.clone();
        let name = name.clone();
        let qtype = qtype.clone();
        // `group=` in every observation line is this index: groups of one
        // request race concurrently, so the index is what joins their lines.
        tasks.spawn(async move {
            race_group(index, supply, group, query, tcp, summaries, order, name, qtype).await
        });
    }
    while let Some(result) = tasks.join_next().await {
        if let Ok(Some(wire)) = result {
            return Some(wire);
        }
    }
    None
}
/// Official upstream.go:405-460 (@v0.84.0, #8643): the members of one group
/// race under a single 5 s deadline with staggered starts, instead of strictly
/// one after another at 4 s each (3 dead servers used to cost 12 s).
async fn race_group(
    group: usize,
    supply: Arc<SocketSupply>,
    servers: Vec<SocketAddr>,
    query: Vec<u8>,
    tcp: bool,
    summaries: Arc<Mutex<GroupSummaries>>,
    order: Arc<Mutex<UpstreamOrder>>,
    name: String,
    qtype: String,
) -> Option<Vec<u8>> {
    let len = servers.len();
    // Official upstream.go:407-425 tryRace: a lone member has no group race and
    // keeps the exchange's own 4 s bound (UpstreamTimeout).
    let deadline = if len == 1 { EXCHANGE_TIMEOUT } else { GROUP_DEADLINE };
    race_observed_group(
        group,
        &name,
        &qtype,
        order,
        servers,
        deadline,
        summaries,
        move |server| {
            let supply = supply.clone();
            let query = query.clone();
            async move { query_member(&DnsUpstream::new(supply), server, &query, tcp).await }
        },
    )
    .await
}
/// One member attempt; Official forward retries SERVFAIL/REFUSED and accepts
/// NXDOMAIN, so only those two rcodes and transport errors count as failures.
/// The failure category decides demotion too (Official upstream.go:549-576,
/// 635-645 @a417181c, #8813): timeout, transport error and EDE Prohibited are
/// bad; plain SERVFAIL/REFUSED keep the order.
async fn query_member(
    upstream: &DnsUpstream,
    server: SocketAddr,
    query: &[u8],
    tcp: bool,
) -> MemberOutcome<Vec<u8>> {
    match upstream.exchange(server, query, tcp).await {
        Ok(reply) => member_reply(reply.wire),
        Err(error) => member_error(error),
    }
}

/// Classify one failed exchange. Only an upstream that timed out, failed on
/// the wire or answered EDE Prohibited may be demoted (Official
/// upstream.go:549-576, 635-645 @a417181c, #8813). `Supply` (our protected
/// socket was not supplied) and `InvalidQuery` never left this process, so
/// they fail over without demotion.
fn member_error(error: DnsUpstreamError) -> MemberOutcome<Vec<u8>> {
    match error {
        DnsUpstreamError::Timeout => MemberOutcome::Timeout,
        DnsUpstreamError::Supply | DnsUpstreamError::InvalidQuery => MemberOutcome::Local,
        DnsUpstreamError::Connect
        | DnsUpstreamError::Send
        | DnsUpstreamError::Receive
        | DnsUpstreamError::Eof => MemberOutcome::Transport,
    }
}

/// Classify one reply wire: NXDOMAIN and every other non-retryable rcode is a
/// valid answer; SERVFAIL/REFUSED fail over and only EDE Prohibited demotes.
fn member_reply(wire: Vec<u8>) -> MemberOutcome<Vec<u8>> {
    if !matches!(wire.get(3).map(|b| b & 15), Some(2 | 5)) {
        return MemberOutcome::Answer(wire);
    }
    if has_prohibited_ede(&wire) {
        MemberOutcome::Prohibited
    } else {
        MemberOutcome::Servfail
    }
}

/// RFC 8914 Extended Error Code 18 (Prohibited), the one EDE that marks an
/// upstream bad (Official upstream.go:571-576 @a417181c, #8813;
/// `dns.ExtendedErrorCodeProhibited`). The forwarded wire is never re-encoded,
/// so this decodes only a retryable failure response, not the success path.
fn has_prohibited_ede(wire: &[u8]) -> bool {
    use hickory_proto::{
        op::Message,
        rr::rdata::opt::{EdnsCode, EdnsOption},
    };
    const EDE_OPTION: u16 = 15;
    const EDE_PROHIBITED: u16 = 18;
    let Ok(message) = Message::from_vec(wire) else {
        return false;
    };
    let Some(edns) = message.extensions() else {
        return false;
    };
    edns.options()
        .get_all(EdnsCode::Unknown(EDE_OPTION))
        .into_iter()
        .any(|option| {
            matches!(option, EdnsOption::Unknown(_, data)
                if data.len() >= 2 && u16::from_be_bytes([data[0], data[1]]) == EDE_PROHIBITED)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::op::Query;
    use hickory_proto::rr::Name;

    fn request() -> Vec<u8> {
        use hickory_proto::{
            op::{Message, Query},
            rr::{Name, RecordType},
        };
        let mut query = Message::new();
        query.set_id(7).add_query(Query::query(
            Name::from_ascii("host.test").unwrap(),
            RecordType::A,
        ));
        let wire = query.to_vec().unwrap();
        let mut frame = vec![0; 28 + wire.len()];
        let len = frame.len();
        let mut ip = Ipv4Packet::new_unchecked(&mut frame[..]);
        ip.set_version(4);
        ip.set_header_len(20);
        ip.set_total_len(len as u16);
        ip.set_hop_limit(64);
        ip.set_next_header(IpProtocol::Udp);
        ip.set_src_addr(Ipv4Addr::new(100, 64, 0, 2));
        ip.set_dst_addr(Ipv4Addr::new(100, 100, 0, 53));
        ip.fill_checksum();
        let mut udp = UdpPacket::new_unchecked(&mut frame[20..]);
        udp.set_src_port(41000);
        udp.set_dst_port(53);
        udp.set_len((8 + wire.len()) as u16);
        udp.payload_mut().copy_from_slice(&wire);
        // IPv4 UDP permits an omitted checksum.
        frame
    }

    #[test]
    fn full_and_closed_ingress_consume_and_count_drops() {
        let ip = Ipv4Addr::new(100, 100, 0, 53);
        let snapshot = Arc::new(DnsResolverSnapshot::new(None, ip).unwrap());
        let mut runtime =
            DnsRuntime::start(ip, 1280, snapshot, Arc::new(SocketSupply::new()), 1).unwrap();
        let handle = runtime.handle();
        let frame = request();
        let guard = handle.queues.lock().unwrap();
        // The worker may already have drained one batch before blocking on
        // control. It cannot drain another batch while this guard is held.
        for _ in 0..QUEUE_LIMIT * 2 {
            if handle.ingress.capacity() == 0 {
                break;
            }
            assert!(handle.try_ingest(&frame, 1));
        }
        assert_eq!(handle.ingress.capacity(), 0);
        let before = handle.stats();
        assert!(handle.try_ingest(&frame, 1));
        let after = handle.stats();
        drop(guard);
        assert_eq!(after.accepted, before.accepted);
        assert_eq!(after.dropped_input, before.dropped_input + 1);
        // Full ingress cannot prevent reliable control or shutdown.
        handle.reset_tun(1);
        runtime.stop_and_join();
        assert!(handle.ingress.is_closed());
        let before = handle.stats();
        assert!(handle.try_ingest(&frame, 1));
        assert_eq!(handle.stats().accepted, before.accepted);
        assert_eq!(handle.stats().dropped_input, before.dropped_input + 1);
    }

    #[test]
    fn reset_discards_delayed_data_even_when_generation_is_reused() {
        let ip = Ipv4Addr::new(100, 100, 0, 53);
        let snapshot = Arc::new(DnsResolverSnapshot::new(None, ip).unwrap());
        let mut runtime =
            DnsRuntime::start(ip, 1280, snapshot, Arc::new(SocketSupply::new()), 1).unwrap();
        let handle = runtime.handle();
        // Model a producer paused after reading the epoch, before try_send.
        let old = Input {
            epoch: handle.epoch.load(Ordering::Acquire),
            frame: request(),
        };
        handle.reset_tun(1);
        assert!(handle.ingress.try_send(old).is_ok());
        assert!(handle.try_ingest(&request(), 1));
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if !handle.take_packets(1).is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "new epoch request was not answered"
            );
            std::thread::yield_now();
        }
        assert_eq!(handle.stats().queries, 1);
        assert_eq!(handle.stats().dropped_input, 1);
        runtime.stop_and_join();
    }

    #[test]
    fn ingress_accepts_while_control_output_is_locked() {
        let ip = Ipv4Addr::new(100, 100, 0, 53);
        let snapshot = Arc::new(DnsResolverSnapshot::new(None, ip).unwrap());
        let mut runtime =
            DnsRuntime::start(ip, 1280, snapshot, Arc::new(SocketSupply::new()), 1).unwrap();
        let handle = runtime.handle();
        let guard = handle.queues.lock().unwrap();
        let input_handle = handle.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let sender = std::thread::spawn(move || {
            let consumed = input_handle.try_ingest(&request(), 1);
            tx.send((consumed, input_handle.stats())).unwrap();
        });
        let result = rx.recv_timeout(Duration::from_millis(250));
        // Always release the lock before asserting so failure can still join.
        drop(guard);
        sender.join().unwrap();
        let (consumed, stats) = result.expect("ingress waited for the control/output lock");
        assert!(consumed);
        assert_eq!(stats.accepted, 1);
        assert_eq!(stats.dropped_input, 0);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(packet) = handle.take_packets(1).pop() {
                let ip = Ipv4Packet::new_checked(&packet.frame[..]).unwrap();
                let udp = UdpPacket::new_checked(ip.payload()).unwrap();
                let reply = hickory_proto::op::Message::from_vec(udp.payload()).unwrap();
                assert_eq!(packet.generation, 1);
                assert_eq!(reply.id(), 7);
                assert_eq!(
                    reply.message_type(),
                    hickory_proto::op::MessageType::Response
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "accepted request was not answered"
            );
            std::thread::yield_now();
        }
        assert_eq!(handle.stats().queries, 1);
        runtime.stop_and_join();
    }

    /// One fresh window-counter table per test: [`GroupSummaries`] is owned by a
    /// runtime, never a process global, so parallel tests never share a window.
    fn summaries() -> Arc<Mutex<GroupSummaries>> {
        Arc::new(Mutex::new(GroupSummaries::new()))
    }

    /// P6 V6 rate gate, slow/failed half: three dead upstreams are exactly what
    /// the detail lines exist for, so all of them are written — the group shape
    /// once, every member's exit exactly once (in member order), one deadline
    /// verdict. Member 0 is a real dead upstream, so its own 4 s exchange bound
    /// fires first; members 1 and 2 are still in flight when the group deadline
    /// aborts them, and they are recorded `cancelled` AT the verdict instant.
    #[tokio::test(start_paused = true)]
    async fn a_dead_group_logs_one_start_three_members_and_the_deadline_verdict() {
        let _ = take_group_lines();
        let summaries = summaries();
        let start = tokio::time::Instant::now();
        let answer: Option<Vec<u8>> =
            race_observed(0, "host.test", "A", 3, GROUP_DEADLINE, summaries.clone(), |idx| async move {
                if idx == 0 {
                    tokio::time::sleep(EXCHANGE_TIMEOUT).await;
                    MemberOutcome::Timeout
                } else {
                    std::future::pending::<MemberOutcome<Vec<u8>>>().await
                }
            })
            .await;
        assert!(answer.is_none(), "no member answers");
        assert_eq!(
            tokio::time::Instant::now() - start,
            GROUP_DEADLINE,
            "the whole group shares one 5 s deadline"
        );
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=0|upstreams=3|stagger_ms=2000|deadline_ms=5000|name=host.test|qtype=A",
                "dns:group-member|group=0|member=0|started_at_ms=0|result=timeout|elapsed_ms=4000|name=host.test|qtype=A",
                "dns:group-member|group=0|member=1|started_at_ms=2000|result=cancelled|elapsed_ms=3000|name=host.test|qtype=A",
                "dns:group-member|group=0|member=2|started_at_ms=4000|result=cancelled|elapsed_ms=1000|name=host.test|qtype=A",
                "dns:group-verdict|group=0|verdict=deadline|total_ms=5000|name=host.test|qtype=A",
            ]
        );
    }

    /// A first win that cancelled a member is never "healthy fast": the 2.5 s
    /// group is both slow and non-clean, so its detail lines state the winner and
    /// the cancelled member.
    #[tokio::test(start_paused = true)]
    async fn a_first_win_logs_the_winner_and_the_cancelled_rest() {
        let _ = take_group_lines();
        let summaries = summaries();
        let start = tokio::time::Instant::now();
        let answer = race_observed(1, "host.test", "A", 2, GROUP_DEADLINE, summaries.clone(), |idx| async move {
            if idx == 1 {
                MemberOutcome::Answer(b"answer".to_vec())
            } else {
                std::future::pending::<MemberOutcome<Vec<u8>>>().await
            }
        })
        .await;
        assert_eq!(answer, Some(b"answer".to_vec()));
        assert_eq!(
            tokio::time::Instant::now() - start,
            Duration::from_millis(2500),
            "member 1 starts on its stagger share and answers at once"
        );
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=1|upstreams=2|stagger_ms=2500|deadline_ms=5000|name=host.test|qtype=A",
                "dns:group-member|group=1|member=0|started_at_ms=0|result=cancelled|elapsed_ms=2500|name=host.test|qtype=A",
                "dns:group-member|group=1|member=1|started_at_ms=2500|result=ok|elapsed_ms=0|name=host.test|qtype=A",
                "dns:group-verdict|group=1|verdict=first-win|total_ms=2500|winner=1|name=host.test|qtype=A",
            ]
        );
    }

    /// Official upstream.go:407-425 tryRace: a lone upstream does NOT enter
    /// `race_staggered` — it keeps only the exchange's own 4 s bound. The detail
    /// lines still use the same shape, and the fields stay honest: `stagger_ms=0`
    /// (nothing was staggered) and `deadline_ms=4000` (no group deadline was
    /// armed); a lone member that runs out of its bound is `all-failed`, never
    /// `deadline`.
    #[tokio::test(start_paused = true)]
    async fn a_single_upstream_group_reports_without_a_group_race() {
        let _ = take_group_lines();
        let summaries = summaries();
        let answer = race_observed(0, "host.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            MemberOutcome::Answer(b"one".to_vec())
        })
        .await;
        assert_eq!(answer, Some(b"one".to_vec()));
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=0|upstreams=1|stagger_ms=0|deadline_ms=4000|name=host.test|qtype=A",
                "dns:group-member|group=0|member=0|started_at_ms=0|result=ok|elapsed_ms=1000|name=host.test|qtype=A",
                "dns:group-verdict|group=0|verdict=first-win|total_ms=1000|winner=0|name=host.test|qtype=A",
            ]
        );

        let answer: Option<Vec<u8>> =
            race_observed(0, "host.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
                tokio::time::sleep(EXCHANGE_TIMEOUT).await;
                MemberOutcome::Timeout
            })
            .await;
        assert!(answer.is_none());
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=0|upstreams=1|stagger_ms=0|deadline_ms=4000|name=host.test|qtype=A",
                "dns:group-member|group=0|member=0|started_at_ms=0|result=timeout|elapsed_ms=4000|name=host.test|qtype=A",
                "dns:group-verdict|group=0|verdict=all-failed|total_ms=4000|name=host.test|qtype=A",
            ]
        );
    }

    /// P6 V6 rate gate, healthy half: an 8 ms first win writes NO detail line (a
    /// 2-upstream group used to cost 4 lines per lookup, and a healthy device
    /// flushes its ~1 minute hilog buffer with them). The lookup still lands in
    /// its group's window; the first lookup to close a 10 s window writes ONE
    /// `dns:group-summary` stating the 2-upstream configuration, so the device
    /// can still read the group's first wins without a per-query flood.
    #[tokio::test(start_paused = true)]
    async fn a_healthy_fast_first_win_writes_only_the_window_summary() {
        let _ = take_group_lines();
        let summaries = summaries();
        let answer = race_observed(0, "host.test", "A", 2, GROUP_DEADLINE, summaries.clone(), |idx| async move {
            if idx == 0 {
                tokio::time::sleep(Duration::from_millis(8)).await;
                MemberOutcome::Answer(b"fast".to_vec())
            } else {
                std::future::pending::<MemberOutcome<Vec<u8>>>().await
            }
        })
        .await;
        assert_eq!(answer, Some(b"fast".to_vec()));
        assert!(
            take_group_lines().is_empty(),
            "a healthy 8 ms first win writes no detail line"
        );

        // Exactly one window later, answered in the same millisecond: the closing
        // line reports the ENDED window (a measured `window_ms`) and this lookup
        // opens the next one.
        tokio::time::advance(Duration::from_secs(10)).await;
        let answer = race_observed(0, "host.test", "A", 2, GROUP_DEADLINE, summaries.clone(), |idx| async move {
            if idx == 0 {
                MemberOutcome::Answer(b"fast".to_vec())
            } else {
                std::future::pending::<MemberOutcome<Vec<u8>>>().await
            }
        })
        .await;
        assert_eq!(answer, Some(b"fast".to_vec()));
        let summary = "dns:group-summary|group=0|window_ms=10000|lookups=1|first_win=1|\
                       deadline=0|all_failed=0|member_ok=1|member_timeout=0|\
                       member_servfail=0|member_cancelled=0|last_total_ms=8|\
                       stagger_ms=2500|deadline_ms=5000|dedup=0|neg_cache_hit=0|coalesced=0";
        assert_eq!(take_group_lines(), vec![summary]);

        // The counters reset with the window: the next boundary reports only its
        // own window (this lookup answered in 0 ms).
        tokio::time::advance(Duration::from_secs(10)).await;
        let answer = race_observed(0, "host.test", "A", 2, GROUP_DEADLINE, summaries.clone(), |idx| async move {
            if idx == 0 {
                MemberOutcome::Answer(b"fast".to_vec())
            } else {
                std::future::pending::<MemberOutcome<Vec<u8>>>().await
            }
        })
        .await;
        assert_eq!(answer, Some(b"fast".to_vec()));
        assert_eq!(
            take_group_lines(),
            vec!["dns:group-summary|group=0|window_ms=10000|lookups=1|first_win=1|\
                  deadline=0|all_failed=0|member_ok=1|member_timeout=0|\
                  member_servfail=0|member_cancelled=0|last_total_ms=0|\
                  stagger_ms=2500|deadline_ms=5000|dedup=0|neg_cache_hit=0|coalesced=0"],
            "the counters reset with the window"
        );
    }

    /// A first win slower than [`GROUP_SLOW_MS`] is worth the detail lines even
    /// though every member succeeded; 249 ms stays in the aggregate.
    #[tokio::test(start_paused = true)]
    async fn a_slow_healthy_first_win_crosses_the_slow_gate() {
        let _ = take_group_lines();
        let summaries = summaries();
        let answer = race_observed(0, "host.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
            tokio::time::sleep(Duration::from_millis(249)).await;
            MemberOutcome::Answer(b"n".to_vec())
        })
        .await;
        assert_eq!(answer, Some(b"n".to_vec()));
        assert!(
            take_group_lines().is_empty(),
            "249 ms is still a healthy fast lookup"
        );

        let answer = race_observed(0, "host.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
            tokio::time::sleep(Duration::from_millis(250)).await;
            MemberOutcome::Answer(b"s".to_vec())
        })
        .await;
        assert_eq!(answer, Some(b"s".to_vec()));
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=0|upstreams=1|stagger_ms=0|deadline_ms=4000|name=host.test|qtype=A",
                "dns:group-member|group=0|member=0|started_at_ms=0|result=ok|elapsed_ms=250|name=host.test|qtype=A",
                "dns:group-verdict|group=0|verdict=first-win|total_ms=250|winner=0|name=host.test|qtype=A",
            ]
        );
    }

    /// The user-facing requirement: every DETAIL line (including a failure
    /// group) names the queried domain and record type; the window summary
    /// stays an aggregate without `name=`. No server address ever reaches
    /// either shape.
    #[tokio::test(start_paused = true)]
    async fn group_detail_lines_carry_the_queried_name_and_the_summary_does_not() {
        let _ = take_group_lines();
        let summaries = summaries();
        let answer: Option<Vec<u8>> =
            race_observed(0, "example.test", "AAAA", 3, GROUP_DEADLINE, summaries.clone(), |idx| async move {
                if idx == 0 {
                    tokio::time::sleep(EXCHANGE_TIMEOUT).await;
                    MemberOutcome::Timeout
                } else {
                    std::future::pending::<MemberOutcome<Vec<u8>>>().await
                }
            })
            .await;
        assert!(answer.is_none());
        // One window later, a healthy lookup closes the window: both line shapes
        // are checked, not just the gated detail ones.
        tokio::time::advance(Duration::from_secs(10)).await;
        let answer = race_observed(0, "example.test", "AAAA", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
            MemberOutcome::Answer(b"ok".to_vec())
        })
        .await;
        assert_eq!(answer, Some(b"ok".to_vec()));
        let lines = take_group_lines();
        assert!(
            lines.iter().any(|line| line.starts_with("dns:group-summary|")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.starts_with("dns:group-verdict|")),
            "{lines:?}"
        );
        let mut detail_lines = 0;
        for line in &lines {
            assert!(line.starts_with("dns:group-"), "{line}");
            assert!(!line.contains("223.5.5.5"), "{line}");
            assert!(!line.contains("114.114.114.114"), "{line}");
            if line.starts_with("dns:group-summary|") {
                assert!(!line.contains("name="), "{line}");
                assert!(!line.contains("qtype="), "{line}");
            } else {
                detail_lines += 1;
                assert!(line.ends_with("|name=example.test|qtype=AAAA"), "{line}");
            }
        }
        assert_eq!(detail_lines, 5, "{lines:?}");
    }

    /// A SERVFAIL member is a failure line too: `name=`/`qtype=` make the bad
    /// rcode attributable, and the failure group is emitted even though it is
    /// far below the slow gate (failures are never sampled away).
    #[tokio::test(start_paused = true)]
    async fn a_servfail_group_still_names_the_query() {
        let _ = take_group_lines();
        let summaries = summaries();
        let answer: Option<Vec<u8>> = race_observed(
            2,
            "servfail.test",
            "AAAA",
            1,
            EXCHANGE_TIMEOUT,
            summaries,
            |_| async { MemberOutcome::Servfail },
        )
        .await;
        assert!(answer.is_none());
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=2|upstreams=1|stagger_ms=0|deadline_ms=4000|name=servfail.test|qtype=AAAA",
                "dns:group-member|group=2|member=0|started_at_ms=0|result=servfail|elapsed_ms=0|name=servfail.test|qtype=AAAA",
                "dns:group-verdict|group=2|verdict=all-failed|total_ms=0|name=servfail.test|qtype=AAAA",
            ]
        );
    }

    /// The production path takes the name and type from the query wire itself,
    /// so the detail lines name what was actually asked, not a side channel.
    #[test]
    fn query_question_reads_name_and_type_from_the_wire() {
        use hickory_proto::{
            op::{Message, Query},
            rr::{Name, RecordType},
        };
        let mut query = Message::new();
        query.set_id(7).add_query(Query::query(
            Name::from_ascii("host.test").unwrap(),
            RecordType::A,
        ));
        assert_eq!(
            query_question(&query.to_vec().unwrap()),
            ("host.test.".into(), "A".into())
        );
        let mut query = Message::new();
        query.set_id(7).add_query(Query::query(
            Name::from_ascii("dual.test").unwrap(),
            RecordType::AAAA,
        ));
        assert_eq!(
            query_question(&query.to_vec().unwrap()),
            ("dual.test.".into(), "AAAA".into())
        );
        assert_eq!(
            query_question(b"not-a-dns-message"),
            ("?".into(), "?".into())
        );
    }

    fn addr(ip: &str) -> SocketAddr {
        format!("{ip}:53").parse().unwrap()
    }

    fn response_wire(
        code: hickory_proto::op::ResponseCode,
        ede_prohibited: bool,
    ) -> Vec<u8> {
        use hickory_proto::{
            op::{Edns, Message, MessageType, Query},
            rr::{
                rdata::opt::EdnsOption,
                Name, RecordType,
            },
        };
        let mut message = Message::new();
        message
            .set_id(7)
            .set_message_type(MessageType::Response)
            .set_response_code(code)
            .add_query(Query::query(
                Name::from_ascii("host.test").unwrap(),
                RecordType::A,
            ));
        if ede_prohibited {
            let mut edns = Edns::new();
            edns.options_mut().insert(EdnsOption::Unknown(15, vec![0, 18]));
            message.set_edns(edns);
        }
        message.to_vec().unwrap()
    }

    /// Official upstream.go:390-523 @a417181c (#8813): the first member is
    /// silent while the second answers; from the next query on the second is
    /// asked first and the silent member's stagger share is no longer paid.
    #[tokio::test(start_paused = true)]
    async fn a_silent_first_member_is_demoted_and_the_next_query_skips_its_stagger() {
        let _ = take_group_lines();
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let order = Arc::new(Mutex::new(UpstreamOrder::default()));
        let summaries = summaries();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let start = tokio::time::Instant::now();
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![a, b],
            GROUP_DEADLINE,
            summaries.clone(),
            {
                let seen = seen.clone();
                move |server| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        if server == a {
                            std::future::pending::<MemberOutcome<Vec<u8>>>().await
                        } else {
                            MemberOutcome::Answer(b"second".to_vec())
                        }
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"second".to_vec()));
        assert_eq!(
            tokio::time::Instant::now() - start,
            Duration::from_millis(2500),
            "the first query pays the silent member's stagger share"
        );
        assert_eq!(*seen.lock().unwrap(), vec![a, b]);

        seen.lock().unwrap().clear();
        let start = tokio::time::Instant::now();
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![a, b],
            GROUP_DEADLINE,
            summaries,
            {
                let seen = seen.clone();
                move |server| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        MemberOutcome::<Vec<u8>>::Answer(b"second".to_vec())
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"second".to_vec()));
        assert_eq!(
            tokio::time::Instant::now() - start,
            Duration::ZERO,
            "the second query starts with the answering member"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![b],
            "the silent member is tried last and is never started"
        );
    }

    /// Official 70d9f24a @v0.85.2 (with #8813): a loopback upstream is a local
    /// forwarder and is exempt from demotion.
    #[tokio::test(start_paused = true)]
    async fn a_loopback_member_is_never_moved_to_the_end() {
        let _ = take_group_lines();
        let loopback = addr("127.0.0.1");
        let b = addr("192.0.2.2");
        let order = Arc::new(Mutex::new(UpstreamOrder::default()));
        let summaries = summaries();
        let seen = Arc::new(Mutex::new(Vec::new()));
        for query in 0..2 {
            seen.lock().unwrap().clear();
            let start = tokio::time::Instant::now();
            let answer = race_observed_group(
                0,
                "host.test",
                "A",
                order.clone(),
                vec![loopback, b],
                GROUP_DEADLINE,
                summaries.clone(),
                {
                    let seen = seen.clone();
                    move |server| {
                        let seen = seen.clone();
                        async move {
                            seen.lock().unwrap().push(server);
                            if server == loopback {
                                std::future::pending::<MemberOutcome<Vec<u8>>>().await
                            } else {
                                MemberOutcome::Answer(b"second".to_vec())
                            }
                        }
                    }
                },
            )
            .await;
            assert_eq!(answer, Some(b"second".to_vec()));
            assert_eq!(
                tokio::time::Instant::now() - start,
                Duration::from_millis(2500),
                "query {query}: the loopback keeps its staggered position"
            );
            assert_eq!(
                *seen.lock().unwrap(),
                vec![loopback, b],
                "query {query}: the loopback still starts first"
            );
        }
    }

    /// Official 0c0c7d47a (#8771) + a417181c: the same physical server list
    /// keeps its order; a changed host-fed list clears it like a re-registered
    /// fallback resolver.
    #[test]
    fn a_changed_physical_server_list_clears_learned_order() {
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let c = addr("192.0.2.3");
        let mut order = UpstreamOrder::physical();
        assert_eq!(order.order(&[a, b]), vec![a, b]);
        order.demote(&[a, b], a);
        assert_eq!(order.order(&[a, b]), vec![b, a]);
        assert_eq!(order.order(&[a, b]), vec![b, a]);
        assert_eq!(order.order(&[b, c]), vec![b, c]);
        assert_eq!(order.order(&[a, b]), vec![a, b]);
    }

    /// Official upstream.go:479-523 @a417181c: a demoted member returns to the
    /// front when the members ahead of it are demoted in turn; only a resolver
    /// rebuild resets the whole order.
    #[tokio::test(start_paused = true)]
    async fn a_demoted_member_returns_ahead_after_the_members_ahead_fail() {
        let _ = take_group_lines();
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let order = Arc::new(Mutex::new(UpstreamOrder::default()));
        let summaries = summaries();

        // Query 1: a is silent, b answers -> order becomes [b, a].
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![a, b],
            GROUP_DEADLINE,
            summaries.clone(),
            move |server| async move {
                if server == a {
                    std::future::pending::<MemberOutcome<Vec<u8>>>().await
                } else {
                    MemberOutcome::Answer(b"b".to_vec())
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"b".to_vec()));
        assert_eq!(order.lock().unwrap().order(&[a, b]), vec![b, a]);

        // Query 2: b fails and a answers -> b is demoted behind a.
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![a, b],
            GROUP_DEADLINE,
            summaries.clone(),
            move |server| async move {
                if server == b {
                    MemberOutcome::Timeout
                } else {
                    MemberOutcome::Answer(b"a".to_vec())
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"a".to_vec()));
        assert_eq!(
            order.lock().unwrap().order(&[a, b]),
            vec![a, b],
            "a returns to the configured front once b failed"
        );

        // Query 3 asks a first again without paying b's stagger share.
        let seen = Arc::new(Mutex::new(Vec::new()));
        let start = tokio::time::Instant::now();
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order,
            vec![a, b],
            GROUP_DEADLINE,
            summaries,
            {
                let seen = seen.clone();
                move |server| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        MemberOutcome::<Vec<u8>>::Answer(b"a".to_vec())
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"a".to_vec()));
        assert_eq!(tokio::time::Instant::now() - start, Duration::ZERO);
        assert_eq!(*seen.lock().unwrap(), vec![a]);
    }

    /// A group of one never demotes (Official upstream.go:390-398, #8813: only
    /// a win from another member of the group moves a failure).
    #[tokio::test(start_paused = true)]
    async fn a_single_member_group_never_demotes() {
        let _ = take_group_lines();
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let order = Arc::new(Mutex::new(UpstreamOrder::default()));
        let summaries = summaries();
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![a],
            EXCHANGE_TIMEOUT,
            summaries,
            move |_| async { MemberOutcome::<Vec<u8>>::Timeout },
        )
        .await;
        assert!(answer.is_none());
        assert_eq!(
            order.lock().unwrap().order(&[a, b]),
            vec![a, b],
            "a lone member has no other member whose answer could demote it"
        );
    }

    /// Official upstream.go:549-576 @a417181c (#8813): NXDOMAIN is a valid
    /// answer, plain SERVFAIL/REFUSED keep the order, and only EDE Prohibited
    /// demotes among the retryable responses.
    #[test]
    fn reply_classification_keeps_nxdomain_and_plain_servfail_but_flags_ede_prohibited() {
        use hickory_proto::op::ResponseCode;
        let nxdomain = response_wire(ResponseCode::NXDomain, false);
        assert!(
            matches!(member_reply(nxdomain.clone()), MemberOutcome::Answer(wire) if wire == nxdomain),
            "NXDOMAIN is a usable answer"
        );
        assert!(matches!(
            member_reply(response_wire(ResponseCode::ServFail, false)),
            MemberOutcome::Servfail
        ));
        assert!(matches!(
            member_reply(response_wire(ResponseCode::Refused, false)),
            MemberOutcome::Servfail
        ));
        let prohibited = response_wire(ResponseCode::Refused, true);
        assert!(has_prohibited_ede(&prohibited));
        assert!(matches!(
            member_reply(prohibited),
            MemberOutcome::Prohibited
        ));
        assert!(!has_prohibited_ede(&response_wire(ResponseCode::Refused, false)));
    }

    /// NXDOMAIN from the first member wins and keeps the order; EDE Prohibited
    /// from the first member fails over and demotes it.
    #[tokio::test(start_paused = true)]
    async fn nxdomain_keeps_the_order_and_ede_prohibited_demotes() {
        let _ = take_group_lines();
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let c = addr("192.0.2.3");
        let d = addr("192.0.2.4");
        let order = Arc::new(Mutex::new(UpstreamOrder::default()));
        let summaries = summaries();
        let nxdomain = response_wire(hickory_proto::op::ResponseCode::NXDomain, false);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![a, b],
            GROUP_DEADLINE,
            summaries.clone(),
            {
                let seen = seen.clone();
                let nxdomain = nxdomain.clone();
                move |server| {
                    let seen = seen.clone();
                    let nxdomain = nxdomain.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        MemberOutcome::Answer(nxdomain)
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(nxdomain));
        assert_eq!(order.lock().unwrap().order(&[a, b]), vec![a, b]);
        assert_eq!(*seen.lock().unwrap(), vec![a]);

        let prohibited = response_wire(hickory_proto::op::ResponseCode::Refused, true);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![c, d],
            GROUP_DEADLINE,
            summaries,
            {
                let seen = seen.clone();
                move |server| {
                    let seen = seen.clone();
                    let prohibited = prohibited.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        if server == c {
                            member_reply(prohibited)
                        } else {
                            MemberOutcome::Answer(b"d".to_vec())
                        }
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"d".to_vec()));
        assert_eq!(
            order.lock().unwrap().order(&[c, d]),
            vec![d, c],
            "EDE Prohibited moves c to the end"
        );
        assert_eq!(*seen.lock().unwrap(), vec![c, d]);
    }

    fn test_group(domain: &str, ips: &[&str]) -> crate::network_map::NameServerGroup {
        use crate::network_map::{NameServer, NameServerGroup};
        NameServerGroup {
            primary: false,
            domains: vec![domain.into()],
            search_domains_enabled: false,
            name_servers: ips
                .iter()
                .map(|ip| NameServer {
                    ip: (*ip).into(),
                    port: 53,
                    ns_type: 1,
                })
                .collect(),
        }
    }

    /// DnsRuntime::update carries learned state across a rebuilt snapshot:
    /// unchanged groups keep it, a group whose members changed starts clean,
    /// and the other group is untouched.
    #[test]
    fn runtime_update_keeps_order_for_unchanged_groups_and_clears_a_changed_one() {
        use crate::network_map::DnsConfig;
        let config = DnsConfig {
            service_enable: true,
            custom_zones: vec![],
            name_server_groups: vec![
                test_group("one.test", &["192.0.2.1", "192.0.2.2"]),
                test_group("two.test", &["192.0.2.1", "192.0.2.3"]),
            ],
        };
        let runtime_ip = Ipv4Addr::new(100, 100, 0, 53);
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let c = addr("192.0.2.3");
        let d = addr("192.0.2.4");
        let first = Arc::new(DnsResolverSnapshot::new(Some(&config), runtime_ip).unwrap());
        let mut runtime = DnsRuntime::start(
            runtime_ip,
            1280,
            first.clone(),
            Arc::new(SocketSupply::new()),
            1,
        )
        .unwrap();
        {
            let order = first.upstream_order();
            let mut state = order.lock().unwrap();
            state.demote(&[a, b], a);
            state.demote(&[a, c], a);
            assert_eq!(state.order(&[a, b]), vec![b, a]);
            assert_eq!(state.order(&[a, c]), vec![c, a]);
        }

        runtime.update(Arc::new(
            DnsResolverSnapshot::new(Some(&config), runtime_ip).unwrap(),
        ));
        let current = runtime.handle().queues.lock().unwrap().snapshot.clone();
        {
            let order = current.upstream_order();
            let mut state = order.lock().unwrap();
            assert_eq!(
                state.order(&[a, b]),
                vec![b, a],
                "an unchanged group keeps its learned order"
            );
            assert_eq!(
                state.order(&[a, c]),
                vec![c, a],
                "the other unchanged group keeps its learned order"
            );
        }

        let mut changed = config.clone();
        changed.name_server_groups[1] =
            test_group("two.test", &["192.0.2.1", "192.0.2.4"]);
        runtime.update(Arc::new(
            DnsResolverSnapshot::new(Some(&changed), runtime_ip).unwrap(),
        ));
        let current = runtime.handle().queues.lock().unwrap().snapshot.clone();
        {
            let order = current.upstream_order();
            let mut state = order.lock().unwrap();
            assert_eq!(
                state.order(&[a, b]),
                vec![b, a],
                "the unchanged group keeps its learned order"
            );
            assert_eq!(
                state.order(&[a, d]),
                vec![a, d],
                "the group whose members changed starts clean"
            );
        }
        runtime.stop_and_join();
    }

    /// Physical fallback order survives a snapshot rebuild (a new network map
    /// with the same DNS config) and is cleared by a changed server list.
    #[test]
    fn runtime_update_keeps_physical_order_until_the_server_list_changes() {
        let runtime_ip = Ipv4Addr::new(100, 100, 0, 53);
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let c = addr("192.0.2.3");
        let first = Arc::new(DnsResolverSnapshot::new(None, runtime_ip).unwrap());
        let mut runtime = DnsRuntime::start(
            runtime_ip,
            1280,
            first.clone(),
            Arc::new(SocketSupply::new()),
            1,
        )
        .unwrap();
        {
            let order = first.physical_order();
            let mut state = order.lock().unwrap();
            assert_eq!(state.order(&[a, b]), vec![a, b]);
            state.demote(&[a, b], a);
            assert_eq!(state.order(&[a, b]), vec![b, a]);
        }

        runtime.update(Arc::new(
            DnsResolverSnapshot::new(None, runtime_ip).unwrap(),
        ));
        let current = runtime.handle().queues.lock().unwrap().snapshot.clone();
        {
            let order = current.physical_order();
            let mut state = order.lock().unwrap();
            assert_eq!(
                state.order(&[a, b]),
                vec![b, a],
                "a rebuilt snapshot keeps the physical fallback order"
            );
            assert_eq!(
                state.order(&[a, c]),
                vec![a, c],
                "a changed physical server list clears it"
            );
        }
        runtime.stop_and_join();
    }

    /// A failure in one group must not reorder the same address in another
    /// group (state is keyed by each group's member list).
    #[tokio::test(start_paused = true)]
    async fn a_failure_in_one_group_does_not_reorder_the_same_address_in_another() {
        let _ = take_group_lines();
        let x = addr("192.0.2.1");
        let y = addr("192.0.2.2");
        let z = addr("192.0.2.3");
        let order = Arc::new(Mutex::new(UpstreamOrder::default()));
        let summaries = summaries();
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![x, y],
            GROUP_DEADLINE,
            summaries.clone(),
            move |server| async move {
                if server == x {
                    MemberOutcome::Timeout
                } else {
                    MemberOutcome::Answer(b"y".to_vec())
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"y".to_vec()));
        assert_eq!(order.lock().unwrap().order(&[x, y]), vec![y, x]);

        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = race_observed_group(
            1,
            "host.test",
            "A",
            order.clone(),
            vec![x, z],
            GROUP_DEADLINE,
            summaries,
            {
                let seen = seen.clone();
                move |server| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        MemberOutcome::<Vec<u8>>::Answer(b"z".to_vec())
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"z".to_vec()));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![x],
            "x still starts first in the other group"
        );
    }

    /// Local failures keep the order; only upstream failures demote.
    #[test]
    fn local_failures_do_not_demote_while_upstream_failures_do() {
        assert!(matches!(
            member_error(DnsUpstreamError::Supply),
            MemberOutcome::Local
        ));
        assert!(!member_error(DnsUpstreamError::Supply).demote());
        assert!(!member_error(DnsUpstreamError::InvalidQuery).demote());
        assert!(member_error(DnsUpstreamError::Timeout).demote());
        assert!(member_error(DnsUpstreamError::Connect).demote());
        assert!(member_error(DnsUpstreamError::Send).demote());
        assert!(member_error(DnsUpstreamError::Receive).demote());
        assert!(member_error(DnsUpstreamError::Eof).demote());
    }

    /// A member whose protected socket could not be supplied fails over to the
    /// next member, but is not demoted: the request never left this process.
    #[tokio::test(start_paused = true)]
    async fn a_supply_failure_fails_over_but_keeps_the_order() {
        let _ = take_group_lines();
        let a = addr("192.0.2.1");
        let b = addr("192.0.2.2");
        let order = Arc::new(Mutex::new(UpstreamOrder::default()));
        let summaries = summaries();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order.clone(),
            vec![a, b],
            GROUP_DEADLINE,
            summaries.clone(),
            {
                let seen = seen.clone();
                move |server| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        if server == a {
                            member_error(DnsUpstreamError::Supply)
                        } else {
                            MemberOutcome::Answer(b"b".to_vec())
                        }
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"b".to_vec()));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![a, b],
            "the next member was tried immediately"
        );
        assert_eq!(
            order.lock().unwrap().order(&[a, b]),
            vec![a, b],
            "a local supply failure does not move a to the end"
        );

        seen.lock().unwrap().clear();
        let answer = race_observed_group(
            0,
            "host.test",
            "A",
            order,
            vec![a, b],
            GROUP_DEADLINE,
            summaries,
            {
                let seen = seen.clone();
                move |server| {
                    let seen = seen.clone();
                    async move {
                        seen.lock().unwrap().push(server);
                        MemberOutcome::<Vec<u8>>::Answer(b"a".to_vec())
                    }
                }
            },
        )
        .await;
        assert_eq!(answer, Some(b"a".to_vec()));
        assert_eq!(*seen.lock().unwrap(), vec![a], "a starts first again");
    }

    /// Same (name,qtype,verdict)/(name,qtype,member_result) key N times inside
    /// 10 s: only the first complete detail block (3 lines) is emitted; the
    /// rest are counted. When the key reappears after >=10 s, the old window is
    /// reported as `dns:group-agg` (count=N-1) and a fresh detail block starts;
    /// the summary line carries the suppressed-line count `dedup=`.
    #[tokio::test(start_paused = true)]
    async fn group_detail_dedup_same_key_window_and_agg() {
        let _ = take_group_lines();
        let summaries = summaries();
        for _ in 0..3 {
            let answer: Option<Vec<u8>> =
                race_observed(0, "dup.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
                    MemberOutcome::Servfail
                })
                .await;
            assert!(answer.is_none());
        }
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=0|upstreams=1|stagger_ms=0|deadline_ms=4000|name=dup.test|qtype=A",
                "dns:group-member|group=0|member=0|started_at_ms=0|result=servfail|elapsed_ms=0|name=dup.test|qtype=A",
                "dns:group-verdict|group=0|verdict=all-failed|total_ms=0|name=dup.test|qtype=A",
            ],
            "N same-key lookups in 10 s emit only the first block"
        );

        tokio::time::advance(Duration::from_secs(10)).await;
        let answer: Option<Vec<u8>> =
            race_observed(0, "dup.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
                MemberOutcome::Servfail
            })
            .await;
        assert!(answer.is_none());
        let lines = take_group_lines();
        assert_eq!(lines.len(), 6, "{lines:?}");
        assert_eq!(
            lines[0],
            "dns:group-agg|name=dup.test|qtype=A|verdict=all-failed|count=2|window_s=10"
        );
        assert_eq!(
            lines[1],
            "dns:group-agg|name=dup.test|qtype=A|member_result=servfail|count=2|window_s=10"
        );
        assert_eq!(
            lines[2],
            "dns:group-start|group=0|upstreams=1|stagger_ms=0|deadline_ms=4000|name=dup.test|qtype=A"
        );
        assert_eq!(
            lines[3],
            "dns:group-member|group=0|member=0|started_at_ms=0|result=servfail|elapsed_ms=0|name=dup.test|qtype=A"
        );
        assert_eq!(
            lines[4],
            "dns:group-verdict|group=0|verdict=all-failed|total_ms=0|name=dup.test|qtype=A"
        );
        assert_eq!(
            lines[5],
            "dns:group-summary|group=0|window_ms=10000|lookups=3|first_win=0|deadline=0|\
             all_failed=3|member_ok=0|member_timeout=0|member_servfail=3|member_cancelled=0|\
             last_total_ms=0|stagger_ms=0|deadline_ms=4000|dedup=6|neg_cache_hit=0|coalesced=0"
        );

        let answer: Option<Vec<u8>> =
            race_observed(0, "dup.test", "A", 1, EXCHANGE_TIMEOUT, summaries, |_| async {
                MemberOutcome::Servfail
            })
            .await;
        assert!(answer.is_none());
        assert!(
            take_group_lines().is_empty(),
            "the reopened window suppresses the repeated key again"
        );
    }

    /// A result/verdict change is emitted immediately even inside the 10 s
    /// window (including all-failed -> healthy first-win) and resets the window.
    #[tokio::test(start_paused = true)]
    async fn group_detail_dedup_result_change_emits_immediately() {
        let _ = take_group_lines();
        let summaries = summaries();
        let answer: Option<Vec<u8>> =
            race_observed(0, "flip.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
                MemberOutcome::Servfail
            })
            .await;
        assert!(answer.is_none());
        assert_eq!(take_group_lines().len(), 3);

        let answer = race_observed(0, "flip.test", "A", 1, EXCHANGE_TIMEOUT, summaries.clone(), |_| async {
            MemberOutcome::Answer(b"ok".to_vec())
        })
        .await;
        assert_eq!(answer, Some(b"ok".to_vec()));
        assert_eq!(
            take_group_lines(),
            vec![
                "dns:group-start|group=0|upstreams=1|stagger_ms=0|deadline_ms=4000|name=flip.test|qtype=A",
                "dns:group-member|group=0|member=0|started_at_ms=0|result=ok|elapsed_ms=0|name=flip.test|qtype=A",
                "dns:group-verdict|group=0|verdict=first-win|total_ms=0|winner=0|name=flip.test|qtype=A",
            ],
            "all-failed -> ok emits immediately"
        );

        let answer: Option<Vec<u8>> =
            race_observed(0, "flip.test", "A", 1, EXCHANGE_TIMEOUT, summaries, |_| async {
                MemberOutcome::Servfail
            })
            .await;
        assert!(answer.is_none());
        let lines = take_group_lines();
        assert_eq!(lines.len(), 3, "ok -> all-failed emits immediately: {lines:?}");
        assert!(lines.iter().any(|line| line.contains("verdict=all-failed")), "{lines:?}");
    }

    /// The key table keeps only keys from the last 10 s and is hard-capped at
    /// 256 keys; past the cap the original per-line detail output is used.
    #[test]
    fn group_detail_dedup_expires_keys_and_falls_back_at_the_cap() {
        fn member(idx: usize, result: &'static str) -> MemberRecord {
            MemberRecord {
                member: idx,
                started_at_ms: 0,
                result,
                elapsed_ms: 0,
                order: idx,
                demote: false,
            }
        }
        let m = [member(0, "servfail")];
        let mut dedup = GroupDetailDedup::default();
        let (lines, _) = dedup.observe(
            0, "a.test", "A", 1, Duration::ZERO, EXCHANGE_TIMEOUT,
            "all-failed", 0, None, &m, true, 0,
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(dedup.entries.len(), 2, "verdict + member key");
        let (lines, suppressed) = dedup.observe(
            0, "a.test", "A", 1, Duration::ZERO, EXCHANGE_TIMEOUT,
            "all-failed", 0, None, &m, true, 5_000,
        );
        assert!(lines.is_empty());
        assert_eq!(suppressed, 3);
        // A later lookup prunes the expired entries of a.test.
        let (lines, _) = dedup.observe(
            0, "b.test", "A", 1, Duration::ZERO, EXCHANGE_TIMEOUT,
            "all-failed", 0, None, &m, true, 10_001,
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(dedup.entries.len(), 2, "only the fresh b.test keys remain");
        assert!(dedup.entries.keys().all(|key| match key {
            DetailKey::Verdict { name, .. } | DetailKey::Member { name, .. } => name == "b.test",
        }));

        let mut dedup = GroupDetailDedup::default();
        for i in 0..300usize {
            let name = format!("d{i}.test");
            let (lines, _) = dedup.observe(
                0, &name, "A", 1, Duration::ZERO, EXCHANGE_TIMEOUT,
                "all-failed", 0, None, &m, true, 0,
            );
            assert_eq!(lines.len(), 3, "each distinct key emits a detail block: {name}");
            assert!(dedup.entries.len() <= GROUP_DEDUP_MAX_KEYS);
        }
        assert_eq!(dedup.entries.len(), GROUP_DEDUP_MAX_KEYS, "cap is a hard bound");
    }

    fn neg_query(id: u16, name: &str, qtype: RecordType, do_bit: bool) -> Vec<u8> {
        let mut query = Message::new();
        query
            .set_id(id)
            .set_recursion_desired(true)
            .add_query(Query::query(Name::from_ascii(name).unwrap(), qtype));
        if do_bit {
            let mut edns = Edns::new();
            edns.set_dnssec_ok(true);
            query.set_edns(edns);
        }
        query.to_vec().unwrap()
    }

    fn negative_reply(
        query: &[u8],
        rcode: ResponseCode,
        soa_ttl: u32,
        minimum: u32,
        with_soa: bool,
    ) -> Vec<u8> {
        use hickory_proto::rr::rdata::SOA;
        let request = Message::from_vec(query).unwrap();
        let mut reply = Message::new();
        reply
            .set_id(request.id())
            .set_message_type(MessageType::Response)
            .set_recursion_desired(true)
            .set_recursion_available(true)
            .set_response_code(rcode);
        for question in request.queries() {
            reply.add_query(question.clone());
        }
        if with_soa {
            let soa = SOA::new(
                Name::from_ascii("ns.test.").unwrap(),
                Name::from_ascii("hostmaster.test.").unwrap(),
                1,
                3600,
                600,
                86400,
                minimum,
            );
            reply.add_name_server(Record::from_rdata(
                Name::from_ascii("test.").unwrap(),
                soa_ttl,
                RData::SOA(soa),
            ));
        }
        reply.to_vec().unwrap()
    }

    fn soa_ttl_of(wire: &[u8]) -> (ResponseCode, u32, u16) {
        let message = Message::from_vec(wire).unwrap();
        let soa = message
            .name_servers()
            .iter()
            .find(|record| record.record_type() == RecordType::SOA)
            .expect("SOA authority");
        (message.response_code(), soa.ttl(), message.id())
    }

    #[test]
    fn negative_cache_nodata_nxdomain_ttl_cap_and_expiry() {
        let query = neg_query(7, "host.test", RecordType::A, false);
        let mut cache = NegativeCache::default();
        cache.store(&query, &negative_reply(&query, ResponseCode::NoError, 3600, 60, true), 0);
        assert_eq!(cache.len(), 1);
        let hit = cache.lookup(&query, 0).unwrap();
        assert_eq!(soa_ttl_of(&hit), (ResponseCode::NoError, 60, 7));
        let hit = cache.lookup(&query, 10_000).unwrap();
        assert_eq!(soa_ttl_of(&hit).1, 50);
        let hit = cache.lookup(&query, 59_000).unwrap();
        assert_eq!(soa_ttl_of(&hit).1, 1);
        assert!(cache.lookup(&query, 60_000).is_none(), "negative TTL expired");
        assert_eq!(cache.len(), 0);

        // SOA TTL/MINIMUM > 120 s is capped at 120 s.
        let capped = neg_query(8, "cap.test", RecordType::AAAA, false);
        cache.store(&capped, &negative_reply(&capped, ResponseCode::NoError, 3600, 3600, true), 0);
        assert_eq!(soa_ttl_of(&cache.lookup(&capped, 0).unwrap()).1, 120);
        assert_eq!(soa_ttl_of(&cache.lookup(&capped, 119_000).unwrap()).1, 1);
        assert!(cache.lookup(&capped, 120_000).is_none());

        // NXDOMAIN is cached the same way, with the request ID/question rewritten.
        let nx = neg_query(9, "missing.test", RecordType::A, false);
        cache.store(&nx, &negative_reply(&nx, ResponseCode::NXDomain, 120, 30, true), 0);
        let hit = cache.lookup(&nx, 0).unwrap();
        let (rcode, ttl, id) = soa_ttl_of(&hit);
        assert_eq!((rcode, ttl, id), (ResponseCode::NXDomain, 30, 9));
        let message = Message::from_vec(&hit).unwrap();
        assert_eq!(message.queries()[0].name().to_string(), "missing.test.");
        assert!(message.answers().is_empty());

        // DO is part of the key.
        let with_do = neg_query(10, "host.test", RecordType::A, true);
        assert!(cache.lookup(&with_do, 0).is_none());
    }

    #[test]
    fn negative_cache_rejects_non_negative_or_soa_less_answers() {
        let query = neg_query(7, "bad.test", RecordType::A, false);
        let mut cache = NegativeCache::default();
        for (rcode, soa_ttl, minimum, with_soa) in [
            (ResponseCode::ServFail, 60, 60, true),
            (ResponseCode::Refused, 60, 60, true),
            (ResponseCode::NoError, 60, 60, false),
            (ResponseCode::NXDomain, 60, 60, false),
            (ResponseCode::NoError, 0, 60, true),
            (ResponseCode::NoError, 60, 0, true),
        ] {
            cache.store(
                &query,
                &negative_reply(&query, rcode, soa_ttl, minimum, with_soa),
                0,
            );
            assert!(cache.lookup(&query, 0).is_none(), "{rcode:?} {soa_ttl} {minimum} {with_soa}");
        }
        assert_eq!(cache.len(), 0);
        // A NOERROR response carrying an answer is not NODATA.
        let mut positive = Message::from_vec(&negative_reply(
            &query,
            ResponseCode::NoError,
            60,
            60,
            true,
        ))
        .unwrap();
        positive.add_answer(Record::from_rdata(
            Name::from_ascii("bad.test.").unwrap(),
            60,
            RData::A("192.0.2.1".parse().unwrap()),
        ));
        cache.store(&query, &positive.to_vec().unwrap(), 0);
        assert!(cache.lookup(&query, 0).is_none());
    }

    #[test]
    fn negative_cache_is_bounded_and_generation_clear_drops_stale_stores() {
        let mut cache = NegativeCache::default();
        for index in 0..300u16 {
            let query = neg_query(index, &format!("n{index}.test"), RecordType::A, false);
            cache.store(
                &query,
                &negative_reply(&query, ResponseCode::NoError, 60, 60, true),
                u64::from(index),
            );
        }
        assert_eq!(cache.len(), NEG_CACHE_MAX_ENTRIES);
        let old = neg_query(0, "n0.test", RecordType::A, false);
        assert!(cache.lookup(&old, 300).is_none(), "oldest entry was evicted");
        let recent = neg_query(299, "n299.test", RecordType::A, false);
        assert!(cache.lookup(&recent, 300).is_some());

        let generation = cache.generation();
        cache.clear();
        assert_eq!(cache.len(), 0);
        let query = neg_query(1, "fresh.test", RecordType::A, false);
        cache.store_if_generation(
            &query,
            &negative_reply(&query, ResponseCode::NoError, 60, 60, true),
            300,
            Some(generation),
        );
        assert!(cache.lookup(&query, 300).is_none(), "stale generation store skipped");
    }

    #[test]
    fn coalescer_keys_grace_window_cap_and_reply_rewrite() {
        let q1 = neg_query(7, "Host.Test", RecordType::A, false);
        let q2 = neg_query(9, "host.test", RecordType::A, false);
        let k_udp = coalesce_key(&q1, DnsProtocol::Udp).unwrap();
        let k_tcp = coalesce_key(&q1, DnsProtocol::Tcp).unwrap();
        assert_ne!(k_udp, k_tcp, "UDP and TCP are separate keys");
        assert_eq!(k_udp, coalesce_key(&q2, DnsProtocol::Udp).unwrap(), "case-insensitive");

        let mut coalescer = Coalescer::default();
        coalescer.start(k_udp.clone());
        assert!(coalescer.can_attach(&k_udp));
        coalescer.attach(
            &k_udp,
            DnsRequest { id: 1, wire: q2.clone(), protocol: DnsProtocol::Udp },
        );
        assert_eq!(coalescer.take_waiters(&k_udp).len(), 1);
        assert!(!coalescer.can_attach(&k_udp));

        let reply = negative_reply(&q1, ResponseCode::NoError, 60, 60, true);
        coalescer.store_grace(k_udp.clone(), Some(&reply), 0);
        assert!(coalescer.take_grace(&k_udp, 99).is_some());
        assert!(coalescer.take_grace(&k_udp, 100).is_none(), "100 ms grace expires");
        let rewritten = rewrite_reply_for(&reply, &q2).unwrap();
        let message = Message::from_vec(&rewritten).unwrap();
        assert_eq!(message.id(), 9);
        assert_eq!(message.queries()[0].name().to_string(), "host.test.");

        let mut grace = Coalescer::default();
        for index in 0..70u16 {
            let query = neg_query(index, &format!("g{index}.test"), RecordType::A, false);
            let key = coalesce_key(&query, DnsProtocol::Udp).unwrap();
            let reply = negative_reply(&query, ResponseCode::NoError, 60, 60, true);
            grace.store_grace(key, Some(&reply), 0);
        }
        assert!(grace.grace.len() <= COALESCE_MAX, "grace table is bounded");
        assert_eq!(grace.grace.len(), COALESCE_MAX);
        let first = coalesce_key(
            &neg_query(0, "g0.test", RecordType::A, false),
            DnsProtocol::Udp,
        )
        .unwrap();
        assert!(!grace.grace.contains_key(&first), "oldest grace entry was evicted");
    }

    #[tokio::test(start_paused = true)]
    async fn group_summary_reports_neg_cache_hit_and_coalesced_tail_fields() {
        let _ = take_group_lines();
        let summaries = summaries();
        {
            let mut state = summaries.lock().unwrap();
            state.note_neg_cache_hit(0);
            state.note_neg_cache_hit(0);
            state.note_coalesced(0);
        }
        let _ = race_observed(
            0,
            "tail.test",
            "A",
            1,
            EXCHANGE_TIMEOUT,
            summaries.clone(),
            |_| async { MemberOutcome::Answer(b"x".to_vec()) },
        )
        .await;
        tokio::time::advance(Duration::from_secs(10)).await;
        let _ = race_observed(
            0,
            "tail.test",
            "A",
            1,
            EXCHANGE_TIMEOUT,
            summaries,
            |_| async { MemberOutcome::Answer(b"x".to_vec()) },
        )
        .await;
        let lines = take_group_lines();
        assert!(
            lines.iter().any(|line| line.ends_with("|dedup=0|neg_cache_hit=2|coalesced=1")),
            "{lines:?}"
        );
    }
}
