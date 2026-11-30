// SPDX-License-Identifier: AGPL-3.0-or-later
//! One-server DNS wire exchange with protected sockets only for physical DNS.
use crate::socket_supply::{Purpose, SocketKind, SocketSupply};
use hickory_proto::{
    op::{Header, MessageType, Query},
    serialize::binary::{BinDecodable, BinDecoder},
};
use std::{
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
}
fn read_error(error: io::Error) -> DnsUpstreamError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        DnsUpstreamError::Eof
    } else {
        DnsUpstreamError::Receive
    }
}
