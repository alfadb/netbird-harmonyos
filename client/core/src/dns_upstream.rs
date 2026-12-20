// SPDX-License-Identifier: AGPL-3.0-or-later
//! One-server DNS wire exchange with protected sockets only for physical DNS.
use crate::socket_supply::{Purpose, SocketKind, SocketSupply};
use hickory_proto::{
    op::{Header, MessageType, Query},
    serialize::binary::{BinDecodable, BinDecoder},
};
use std::{
    collections::HashMap,
    future::Future,
    io,
    net::SocketAddr,
    os::fd::{FromRawFd, IntoRawFd},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, UdpSocket},
    task::JoinSet,
    time::Instant,
};

// Official upstream.go:92 UpstreamTimeout; shared by supply, I/O and TC retry.
// `pub(crate)` for the group-query observation: a lone member keeps ONLY this
// bound (Official upstream.go:407-425 tryRace), and its line must state it.
pub(crate) const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(4);
// Official upstream.go:100-107 (@v0.84.0, #8643): one race per group shares
// this deadline, and raceMinPerUpstreamTimeout floors the stagger between
// members so the first two never start back to back.
pub(crate) const GROUP_DEADLINE: Duration = Duration::from_secs(5);
const MIN_STAGGER: Duration = Duration::from_secs(2);
const MAX_WIRE: usize = u16::MAX as usize;

/// The stagger share of one group race: `max(deadline / len, 2 s)`
/// (Official upstream.go:100-107 `raceMinPerUpstreamTimeout`). Shared with the
/// group-start observation line so the reported `stagger_ms=` is exactly the
/// value the race uses — never a second, drifting copy of the formula.
pub(crate) fn stagger_share(len: usize, deadline: Duration) -> Duration {
    (deadline / len.max(1) as u32).max(MIN_STAGGER)
}

/// Within-group start order after failed upstreams were moved to the end
/// (Official upstream.go:479-523 @a417181c, #8813). State is kept PER GROUP,
/// keyed by the group's configured member list, so a failure in one group
/// cannot reorder the same address in another group. Inside a group `demoted`
/// maps an upstream to the sequence number of its LAST failure; a stable sort
/// by that number puts never-failed members first in configured order, then
/// demoted ones by failure order. A repeatedly failing upstream gets a new
/// sequence number and moves to the end again; success alone does not restore
/// it — it returns to the front only as the members ahead of it are demoted in
/// turn, or when the group's member list changes (see `DnsRuntime::update`).
#[derive(Debug, Default, Clone)]
pub(crate) struct UpstreamOrder {
    groups: HashMap<Vec<SocketAddr>, GroupOrder>,
    /// Physical fallback only (Official server.go:586-596, #8771): the server
    /// set this state belongs to. When the host-fed list changes, the old
    /// state is dropped like the re-registered fallback resolver; the same
    /// list keeps it. `None` for configured groups, whose state follows the
    /// group's member list across snapshot rebuilds.
    physical_servers: Option<Vec<SocketAddr>>,
}

#[derive(Debug, Default, Clone)]
struct GroupOrder {
    demoted: HashMap<SocketAddr, u64>,
    seq: u64,
}

impl UpstreamOrder {
    /// State for the physical fallback list; its first use records the set.
    pub(crate) fn physical() -> Self {
        Self {
            physical_servers: Some(Vec::new()),
            ..Self::default()
        }
    }

    /// The group's start order. Stable: members that were never demoted keep
    /// their configured order ahead of every demoted member.
    pub(crate) fn order(&mut self, group: &[SocketAddr]) -> Vec<SocketAddr> {
        if let Some(previous) = self.physical_servers.as_mut() {
            if previous.as_slice() != group {
                self.groups.clear();
                *previous = group.to_vec();
            }
        }
        let mut order = group.to_vec();
        if let Some(state) = self.groups.get(group) {
            if !state.demoted.is_empty() {
                order.sort_by_key(|server| state.demoted.get(server).copied().unwrap_or(0));
            }
        }
        order
    }

    /// Move one failed upstream to the end of its group. A loopback upstream
    /// (127.0.0.0/8, ::1) is exempt (Official 70d9f24a @v0.85.2): it is usually
    /// a local forwarder such as dnsmasq that knows names the others do not.
    pub(crate) fn demote(&mut self, group: &[SocketAddr], upstream: SocketAddr) {
        if upstream.ip().is_loopback() {
            return;
        }
        let state = self.groups.entry(group.to_vec()).or_default();
        state.seq = state.seq.wrapping_add(1);
        state.demoted.insert(upstream, state.seq);
    }

    /// Carry configured-group state across a snapshot rebuild: a group keeps
    /// its learned order only when its member list is unchanged, and states of
    /// groups that disappeared are dropped.
    pub(crate) fn inherit_configured(&mut self, previous: &Self, groups: &[Vec<SocketAddr>]) {
        let mut inherited = HashMap::new();
        for group in groups {
            if let Some(state) = previous.groups.get(group) {
                inherited.insert(group.clone(), state.clone());
            }
        }
        self.groups = inherited;
    }

    /// Carry the physical fallback state across a snapshot rebuild. A changed
    /// server list still clears it in [`Self::order`].
    pub(crate) fn inherit_physical(&mut self, previous: &Self) {
        *self = previous.clone();
    }
}

#[derive(Debug)]
pub struct DnsExchange {
    pub wire: Vec<u8>,
    pub used_tcp: bool,
    pub protected: bool,
}
/// Domain-free categories suitable for counters; no packet is retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsUpstreamError {
    InvalidQuery,
    Supply,
    Connect,
    Send,
    Receive,
    Eof,
    Timeout,
}
impl std::fmt::Display for DnsUpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidQuery => "dns-invalid-query",
            Self::Supply => "dns-supply",
            Self::Connect => "dns-connect",
            Self::Send => "dns-send",
            Self::Receive => "dns-receive",
            Self::Eof => "dns-eof",
            Self::Timeout => "dns-timeout",
        })
    }
}
impl std::error::Error for DnsUpstreamError {}
pub struct DnsUpstream {
    supply: Arc<SocketSupply>,
}

// Only decode questions. Unknown records, EDNS and even TC-partial answer
// sections remain opaque; forwarding never reserializes the original wire.
fn identity(wire: &[u8]) -> Option<(Header, Vec<Query>)> {
    let mut decoder = BinDecoder::new(wire);
    let header = Header::read(&mut decoder).ok()?;
    let mut questions = Vec::new();
    for _ in 0..header.query_count() {
        questions.push(Query::read(&mut decoder).ok()?);
    }
    Some((header, questions))
}
fn matches(wire: &[u8], header: &Header, questions: &[Query]) -> bool {
    identity(wire).is_some_and(|(h, q)| {
        h.message_type() == MessageType::Response
            && h.id() == header.id()
            && h.op_code() == header.op_code()
            && q == questions
    })
}
impl DnsUpstream {
    pub fn new(supply: Arc<SocketSupply>) -> Self {
        Self { supply }
    }
    fn physical(&self, server: SocketAddr) -> bool {
        server.port() == 53
            && match server.ip() {
                std::net::IpAddr::V4(ip) => self.supply.dns_servers().contains(&ip),
                _ => false,
            }
    }
    pub async fn exchange(
        &self,
        server: SocketAddr,
        query: &[u8],
        tcp: bool,
    ) -> Result<DnsExchange, DnsUpstreamError> {
        if query.len() > MAX_WIRE {
            return Err(DnsUpstreamError::InvalidQuery);
        }
        let (header, questions) = identity(query).ok_or(DnsUpstreamError::InvalidQuery)?;
        if header.message_type() != MessageType::Query || questions.is_empty() {
            return Err(DnsUpstreamError::InvalidQuery);
        }
        tokio::time::timeout(EXCHANGE_TIMEOUT, async {
            let protected = self.physical(server);
            let mut used_tcp = tcp;
            let wire = if tcp {
                self.tcp(server, query, &header, &questions, protected)
                    .await?
            } else {
                let wire = self
                    .udp(server, query, &header, &questions, protected)
                    .await?;
                if wire[2] & 2 != 0 {
                    used_tcp = true;
                    self.tcp(server, query, &header, &questions, protected)
                        .await?
                } else {
                    wire
                }
            };
            Ok(DnsExchange {
                wire,
                used_tcp,
                protected,
            })
        })
        .await
        .map_err(|_| DnsUpstreamError::Timeout)?
    }
    async fn udp(
        &self,
        server: SocketAddr,
        query: &[u8],
        header: &Header,
        questions: &[Query],
        protected: bool,
    ) -> Result<Vec<u8>, DnsUpstreamError> {
        let socket = if protected {
            let fd = self
                .supply
                .request_socket(Purpose::Dns, SocketKind::Udp)
                .await
                .map_err(|_| DnsUpstreamError::Supply)?;
            let socket = std::net::UdpSocket::from(fd);
            socket
                .set_nonblocking(true)
                .map_err(|_| DnsUpstreamError::Connect)?;
            UdpSocket::from_std(socket).map_err(|_| DnsUpstreamError::Connect)?
        } else {
            let bind = if server.is_ipv4() {
                SocketAddr::from(([0, 0, 0, 0], 0))
            } else {
                SocketAddr::from(([0u16; 8], 0))
            };
            UdpSocket::bind(bind)
                .await
                .map_err(|_| DnsUpstreamError::Connect)?
        };
        socket
            .connect(server)
            .await
            .map_err(|_| DnsUpstreamError::Connect)?;
        if socket
            .send(query)
            .await
            .map_err(|_| DnsUpstreamError::Send)?
            != query.len()
        {
            return Err(DnsUpstreamError::Send);
        }
        let mut wire = vec![0; MAX_WIRE];
        loop {
            let len = socket
                .recv(&mut wire)
                .await
                .map_err(|_| DnsUpstreamError::Receive)?;
            if matches(&wire[..len], header, questions) {
                wire.truncate(len);
                return Ok(wire);
            }
        }
    }
    async fn tcp(
        &self,
        server: SocketAddr,
        query: &[u8],
        header: &Header,
        questions: &[Query],
        protected: bool,
    ) -> Result<Vec<u8>, DnsUpstreamError> {
        let socket = if protected {
            let fd = self
                .supply
                .request_socket(Purpose::Dns, SocketKind::Tcp)
                .await
                .map_err(|_| DnsUpstreamError::Supply)?;
            let stream = std::net::TcpStream::from(fd);
            stream
                .set_nonblocking(true)
                .map_err(|_| DnsUpstreamError::Connect)?;
            // Direct ownership transfer: every error/cancellation drops the fd.
            unsafe { TcpSocket::from_raw_fd(stream.into_raw_fd()) }
        } else {
            (if server.is_ipv4() {
                TcpSocket::new_v4()
            } else {
                TcpSocket::new_v6()
            })
            .map_err(|_| DnsUpstreamError::Connect)?
        };
        let mut stream = socket
            .connect(server)
            .await
            .map_err(|_| DnsUpstreamError::Connect)?;
        stream
            .write_all(&(query.len() as u16).to_be_bytes())
            .await
            .map_err(|_| DnsUpstreamError::Send)?;
        stream
            .write_all(query)
            .await
            .map_err(|_| DnsUpstreamError::Send)?;
        loop {
            let mut prefix = [0; 2];
            stream.read_exact(&mut prefix).await.map_err(read_error)?;
            let mut wire = vec![0; u16::from_be_bytes(prefix) as usize];
            stream.read_exact(&mut wire).await.map_err(read_error)?;
            if matches(&wire, header, questions) {
                return Ok(wire);
            }
        }
    }
}
/// Official upstream.go:405-460 (@v0.84.0, #8643) staggered group race.
///
/// The first member starts at once; each later one starts when its predecessor
/// fails or `max(deadline / len, raceMinPerUpstreamTimeout 2 s)` elapses. An
/// earlier member keeps waiting when a later one starts, so a reply slower than
/// its stagger share is still used; the first `Some` wins and cancels the rest.
/// `None` means the whole group spent `deadline` without a usable answer.
/// A group of one keeps only its per-exchange bound (callers skip this path).
pub(crate) async fn race_staggered<T, F, Fut>(
    len: usize,
    deadline: Duration,
    mut attempt: F,
) -> Option<T>
where
    T: Send + 'static,
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = Option<T>> + Send + 'static,
{
    if len == 0 {
        return None;
    }
    let deadline_at = Instant::now() + deadline;
    let stagger = stagger_share(len, deadline);
    let mut tasks = JoinSet::new();
    let mut next = 0usize;
    let mut next_start = Instant::now();
    loop {
        let now = Instant::now();
        if now >= deadline_at {
            // The group deadline ends the race even with members in flight.
            tasks.abort_all();
            return None;
        }
        if next < len && now >= next_start {
            tasks.spawn(attempt(next));
            next += 1;
            next_start = now + stagger;
            continue;
        }
        if tasks.is_empty() {
            return None;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(deadline_at) => {
                tasks.abort_all();
                return None;
            }
            _ = tokio::time::sleep_until(next_start), if next < len => {}
            result = tasks.join_next() => match result {
                Some(Ok(Some(answer))) => {
                    // First usable answer wins; the rest are cancelled.
                    tasks.abort_all();
                    return Some(answer);
                }
                // A failure frees the next slot immediately (upstream startNext).
                Some(Ok(None)) | Some(Err(_)) => next_start = Instant::now(),
                None => {}
            },
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_selection_is_exact_and_tracks_updates() {
        let supply = Arc::new(SocketSupply::new());
        supply.set_dns_servers(vec!["192.0.2.53".parse().unwrap()]);
        let upstream = DnsUpstream::new(supply.clone());
        assert!(upstream.physical("192.0.2.53:53".parse().unwrap()));
        for addr in [
            "192.0.2.53:5353",
            "8.8.8.8:53",
            "[::ffff:192.0.2.53]:53",
            "[::1]:53",
        ] {
            assert!(!upstream.physical(addr.parse().unwrap()));
        }
        supply.set_dns_servers(vec![]);
        assert!(!upstream.physical("192.0.2.53:53".parse().unwrap()));
    }

    fn server(ip: &str) -> SocketAddr {
        format!("{ip}:53").parse().unwrap()
    }

    /// Official upstream.go:479-523 @a417181c (#8813): a failed upstream goes
    /// behind the members that never failed, ordered by its last failure; a
    /// repeated failure (and another upstream's failure) moves it again.
    #[test]
    fn failed_upstreams_sort_stably_to_the_end_by_last_failure() {
        let a = server("192.0.2.1");
        let b = server("192.0.2.2");
        let c = server("192.0.2.3");
        let group = [a, b, c];
        let mut order = UpstreamOrder::default();
        assert_eq!(order.order(&group), vec![a, b, c]);

        order.demote(&group, a);
        assert_eq!(order.order(&group), vec![b, c, a]);

        // Two failures in one query keep configured order among themselves.
        order.demote(&group, a);
        order.demote(&group, b);
        assert_eq!(order.order(&group), vec![c, a, b]);

        // c now fails too: the members ahead of a are moved behind it.
        order.demote(&group, c);
        assert_eq!(order.order(&group), vec![a, b, c]);
    }

    /// Official 70d9f24a @v0.85.2 (with #8813): loopback upstreams are local
    /// forwarders and are never moved to the end of their group.
    #[test]
    fn loopback_upstreams_are_never_demoted() {
        let loopback = server("127.0.0.1");
        let other_loopback = server("127.9.8.7");
        let v6_loopback = "[::1]:53".parse().unwrap();
        let public = server("192.0.2.1");
        let group = [loopback, other_loopback, v6_loopback, public];
        let mut order = UpstreamOrder::default();
        order.demote(&group, loopback);
        order.demote(&group, other_loopback);
        order.demote(&group, v6_loopback);
        assert_eq!(
            order.order(&group),
            vec![loopback, other_loopback, v6_loopback, public]
        );
        let pair = [loopback, public];
        order.demote(&pair, public);
        assert_eq!(
            order.order(&pair),
            vec![loopback, public],
            "a loopback remains ahead of a demoted non-loopback"
        );
    }

    /// Physical fallback state tracks the shell-fed server set
    /// (Official server.go:586-596 #8771): the same list keeps the demotion,
    /// a changed list replaces it like a re-registered fallback resolver.
    #[test]
    fn physical_list_change_clears_demotion_but_the_same_list_keeps_it() {
        let a = server("192.0.2.1");
        let b = server("192.0.2.2");
        let c = server("192.0.2.3");
        let mut order = UpstreamOrder::physical();
        assert_eq!(order.order(&[a, b]), vec![a, b]);
        order.demote(&[a, b], a);
        assert_eq!(order.order(&[a, b]), vec![b, a]);
        assert_eq!(order.order(&[a, b]), vec![b, a], "same list keeps it");
        assert_eq!(order.order(&[b, c]), vec![b, c], "changed list clears it");
        assert_eq!(order.order(&[a, b]), vec![a, b]);
    }

    /// The state is per member list: demoting an address in one group leaves
    /// the same address in another group in configured order.
    #[test]
    fn groups_with_different_members_keep_separate_order_state() {
        let a = server("192.0.2.1");
        let b = server("192.0.2.2");
        let c = server("192.0.2.3");
        let first = [a, b];
        let second = [a, c];
        let mut order = UpstreamOrder::default();
        order.demote(&first, a);
        assert_eq!(order.order(&first), vec![b, a]);
        assert_eq!(order.order(&second), vec![a, c]);
        order.demote(&second, a);
        assert_eq!(order.order(&second), vec![c, a]);
        assert_eq!(order.order(&first), vec![b, a]);
    }
}
fn read_error(error: io::Error) -> DnsUpstreamError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        DnsUpstreamError::Eof
    } else {
        DnsUpstreamError::Receive
    }
}
