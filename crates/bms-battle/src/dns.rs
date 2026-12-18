//! A tiny DNS client, only used to learn when a fresh `*.trycloudflare.com` name exists.
//!
//! cloudflared prints the name a couple of seconds before it can be resolved. A lookup through
//! the system resolver in that gap gets "no such name", which resolvers cache for up to a minute
//! (the zone's negative TTL), so every later probe would fail as well. This module asks the
//! zone's authoritative name servers directly (UDP, std/tokio only), which poisons nothing.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::Instant;

const ZONE: &str = "trycloudflare.com";
/// Public resolvers used once to find the zone's name servers.
const BOOTSTRAP_RESOLVERS: [Ipv4Addr; 2] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8)];
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Authoritative servers asked per round.
const MAX_SERVERS: usize = 2;
const TYPE_A: u16 = 1;
const TYPE_NS: u16 = 2;

/// Result of [`wait_for_record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordWait {
    /// An authoritative server answered with an address.
    Exists,
    /// DNS over UDP is not usable here (no answers at all); the caller falls back to a timer.
    Unusable,
    /// The deadline passed while the servers kept saying "no such name".
    Timeout,
}

/// Waits until an authoritative name server of the zone knows `host`, polling every 500 ms until
/// `deadline`.
pub async fn wait_for_record(host: &str, deadline: Instant) -> RecordWait {
    let servers = authoritative_servers().await;
    if servers.is_empty() {
        tracing::debug!("dns: no authoritative servers found");
        return RecordWait::Unusable;
    }
    tracing::debug!("dns: asking {} authoritative servers", servers.len());
    let mut answered = false;
    let started = Instant::now();
    let mut round = 0_u32;
    while Instant::now() < deadline {
        round += 1;
        for server in servers.iter().take(MAX_SERVERS) {
            match query(*server, host, TYPE_A).await {
                Some(reply) => {
                    answered = true;
                    if reply.rcode == 0 && reply.answers > 0 {
                        tracing::debug!(
                            "dns: {host} exists on {server} (round {round}, {:?} after the first query)",
                            started.elapsed()
                        );
                        return RecordWait::Exists;
                    }
                    tracing::debug!(
                        "dns: round {round} {server}: rcode {} answers {}",
                        reply.rcode,
                        reply.answers
                    );
                }
                None => tracing::debug!("dns: round {round} {server}: no answer"),
            }
        }
        if !answered && started.elapsed() > Duration::from_secs(4) {
            return RecordWait::Unusable;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    if answered { RecordWait::Timeout } else { RecordWait::Unusable }
}

/// IPv4 addresses of the zone's name servers (found once through a public resolver).
async fn authoritative_servers() -> Vec<SocketAddr> {
    let mut names = Vec::new();
    for resolver in BOOTSTRAP_RESOLVERS {
        let addr = SocketAddr::new(IpAddr::V4(resolver), 53);
        if let Some(reply) = query(addr, ZONE, TYPE_NS).await {
            names = reply.ns_names;
            if !names.is_empty() {
                break;
            }
        }
    }
    let mut servers = Vec::new();
    for name in names.into_iter().take(4) {
        let Ok(found) = tokio::net::lookup_host((name.as_str(), 53)).await else { continue };
        servers.extend(found.filter(|addr| addr.is_ipv4()).take(1));
    }
    servers
}

#[derive(Debug, Default)]
struct Reply {
    rcode: u8,
    answers: u16,
    ns_names: Vec<String>,
}

/// Sends one query and parses the answer; `None` on any network or format problem.
async fn query(server: SocketAddr, name: &str, qtype: u16) -> Option<Reply> {
    let id = (crate::random_u64() & 0xFFFF) as u16;
    let packet = build_query(id, name, qtype)?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
    socket.connect(server).await.ok()?;
    socket.send(&packet).await.ok()?;
    let mut buf = [0_u8; 1500];
    let received = tokio::time::timeout(QUERY_TIMEOUT, async {
        loop {
            let n = socket.recv(&mut buf).await.ok()?;
            if n >= 12 && u16::from_be_bytes([buf[0], buf[1]]) == id {
                return Some(n);
            }
        }
    })
    .await
    .ok()??;
    parse_reply(&buf[..received])
}

fn build_query(id: u16, name: &str, qtype: u16) -> Option<Vec<u8>> {
    let mut packet = Vec::with_capacity(32 + name.len());
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&[0x01, 0x00]); // recursion desired
    packet.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // one question
    for label in name.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return None;
        }
        packet.push(bytes.len() as u8);
        packet.extend_from_slice(bytes);
    }
    packet.push(0);
    packet.extend_from_slice(&qtype.to_be_bytes());
    packet.extend_from_slice(&[0, 1]); // class IN
    Some(packet)
}

/// Reads a (possibly compressed) name starting at `pos`; returns it and the position after it
/// in the original stream.
fn read_name(packet: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut end = None;
    for _ in 0..32 {
        let len = *packet.get(pos)? as usize;
        if len == 0 {
            return Some((name, end.unwrap_or(pos + 1)));
        }
        if len & 0xC0 == 0xC0 {
            let low = *packet.get(pos + 1)? as usize;
            end.get_or_insert(pos + 2);
            pos = ((len & 0x3F) << 8) | low;
            continue;
        }
        let label = packet.get(pos + 1..pos + 1 + len)?;
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(std::str::from_utf8(label).ok()?);
        pos += 1 + len;
    }
    None
}

fn parse_reply(packet: &[u8]) -> Option<Reply> {
    if packet.len() < 12 {
        return None;
    }
    let rcode = packet[3] & 0x0F;
    let questions = u16::from_be_bytes([packet[4], packet[5]]);
    let answers = u16::from_be_bytes([packet[6], packet[7]]);
    let authority = u16::from_be_bytes([packet[8], packet[9]]);
    let mut pos = 12;
    for _ in 0..questions {
        pos = read_name(packet, pos)?.1 + 4;
    }
    let mut reply = Reply { rcode, answers, ns_names: Vec::new() };
    for _ in 0..(u32::from(answers) + u32::from(authority)).min(64) {
        let Some((_, after)) = read_name(packet, pos) else { break };
        let header = packet.get(after..after + 10)?;
        let rtype = u16::from_be_bytes([header[0], header[1]]);
        let rdlen = usize::from(u16::from_be_bytes([header[8], header[9]]));
        let data = after + 10;
        if rtype == TYPE_NS
            && let Some((ns, _)) = read_name(packet, data)
        {
            reply.ns_names.push(ns);
        }
        pos = data + rdlen;
    }
    Some(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_round_trips_through_the_parser() {
        let q = build_query(7, "abc-def.trycloudflare.com", TYPE_A).unwrap();
        assert_eq!(&q[..2], &[0, 7]);
        // A reply made of the query with QR set, no answers, NXDOMAIN.
        let mut r = q.clone();
        r[2] = 0x81;
        r[3] = 0x83;
        let parsed = parse_reply(&r).unwrap();
        assert_eq!(parsed.rcode, 3);
        assert_eq!(parsed.answers, 0);
    }

    #[test]
    fn ns_names_are_read_with_compression() {
        let mut p = build_query(1, "trycloudflare.com", TYPE_NS).unwrap();
        p[2] = 0x81;
        p[3] = 0x80;
        p[7] = 1; // one answer
        // name = pointer to offset 12, type NS, class IN, ttl, rdlength, rdata = "ns1" + pointer
        p.extend_from_slice(&[
            0xC0, 12, 0, 2, 0, 1, 0, 0, 0, 60, 0, 6, 3, b'n', b's', b'1', 0xC0, 12,
        ]);
        let parsed = parse_reply(&p).unwrap();
        assert_eq!(parsed.ns_names, vec!["ns1.trycloudflare.com".to_string()]);
    }

    #[test]
    fn malformed_packets_do_not_panic() {
        for len in 0..40 {
            let junk = vec![0xFF; len];
            let _ = parse_reply(&junk);
        }
        assert!(build_query(1, "a..b", TYPE_A).is_none());
    }

    /// Needs the internet (`cargo test -p bms-battle dns -- --ignored`): the zone's name servers
    /// are found and answer "no such name" for a made-up tunnel name.
    #[tokio::test]
    #[ignore = "uses the network"]
    async fn real_authoritative_servers_say_nxdomain_for_an_unknown_name() {
        let servers = authoritative_servers().await;
        assert!(!servers.is_empty(), "no authoritative servers found");
        let reply = query(servers[0], "no-such-name-for-bmz-test.trycloudflare.com", TYPE_A)
            .await
            .expect("an answer");
        assert_eq!(reply.rcode, 3, "expected NXDOMAIN");
        let started = Instant::now();
        let waited = wait_for_record(
            "no-such-name-for-bmz-test.trycloudflare.com",
            started + Duration::from_secs(2),
        )
        .await;
        assert_eq!(waited, RecordWait::Timeout);
    }
}
