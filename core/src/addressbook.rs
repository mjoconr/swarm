//! Where peers have said they can be reached (`protocol::Notice::
//! Addresses`, sent by each side of a peer connection when it comes up
//! and whenever its addresses change), and where a dial last got
//! through. Kept apart from the peers list, which holds only what was
//! typed; both are dialled. So two peers who move one at a time keep
//! finding each other: whichever moves dials the other, says where it is
//! now, and the other can dial it there later.
//!
//! One file per peer (`~/.swarm/addresses/<key hex>`), one address per
//! line, most recently seen first, at most `MAX_PER_PEER`. Addresses are
//! literal IPs only (never a name to look up), in the peers file's form:
//! the bare IP on the default port, `[ip]:port` otherwise. Loopback,
//! link-local, multicast, unspecified and documentation addresses are
//! not kept: none of them reaches a peer across the routed network.
//!
//! What they last said they're at, and when, is a first line of its own
//! (`told <unix secs> <address>,<address>...`) — so their details can
//! show where they are now apart from where they've been. It isn't an
//! address, so a reader that doesn't know it skips it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;

pub const MAX_PER_PEER: usize = 64;

/// `text` as an address worth keeping, in its kept form — `None` for
/// anything that isn't a literal IP (or IP and port) someone could be
/// reached at.
pub fn checked(text: &str) -> Option<String> {
    let text = text.trim();
    let addr = match text.parse::<SocketAddr>() {
        Ok(addr) => addr,
        Err(_) => SocketAddr::new(text.split('%').next()?.parse::<IpAddr>().ok()?, crate::transport::DEFAULT_PORT),
    };
    if addr.port() == 0 || !candidate(addr) {
        return None;
    }
    Some(form(addr)).filter(|a| !a.is_empty())
}

/// Whether `addr` is somewhere a peer can be reached across the network
/// this device is on. Loopback, link-local, and the other ranges in
/// `usable_ip` are left out, including their IPv4-mapped forms.
pub fn candidate(addr: SocketAddr) -> bool {
    addr.port() != 0 && usable_ip(crate::transport::canonical(addr).ip())
}

/// Whether `ip` can be a peer's address. Same-link discovery still uses
/// multicast and link-local on the wire; those addresses are not kept
/// or dialled. A LAN peer is reached at its private IPv4, unique-local
/// IPv6, or global address.
pub fn usable_ip(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    if ip.is_unspecified() || ip.is_multicast() || ip.is_loopback() {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_broadcast() && !v4.is_documentation() && v4.octets()[0] != 0,
        IpAddr::V6(v6) => !v6.is_unicast_link_local() && !documentation_v6(v6),
    }
}

/// `2001:db8::/32`, the IPv6 documentation range.
fn documentation_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] == 0x2001 && s[1] == 0x0db8
}

/// `addrs` with every address that is not a candidate left out.
pub fn only_candidates(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    addrs.into_iter().filter(|addr| candidate(*addr)).collect()
}

/// Where a connection someone dialled came from, as somewhere to find
/// them again: only when it came from Swarm's own port. Anything else is
/// a port of the moment (a one-off connection's, from a fresh socket, or
/// one a NAT picked) that nothing listens on afterwards; dialled later it
/// only ever gets "port unreachable". They say where they are as soon as
/// the link's up anyway.
pub fn came_from(remote: SocketAddr) -> Vec<String> {
    if remote.port() != crate::transport::DEFAULT_PORT {
        return Vec::new();
    }
    let kept = form(remote);
    if kept.is_empty() { Vec::new() } else { vec![kept] }
}

/// The kept form of `addr` (see the module docs).
pub fn form(addr: SocketAddr) -> String {
    let addr = crate::transport::canonical(addr);
    if !usable_ip(addr.ip()) {
        return String::new();
    }
    let bare = match addr {
        SocketAddr::V6(mut v6) => {
            v6.set_scope_id(0);
            SocketAddr::V6(v6)
        }
        v4 => v4,
    };
    crate::peers::address_for(bare)
}

/// `key`'s addresses, most recently seen first.
pub fn load(dir: &Path, key: &[u8; 32]) -> Vec<String> {
    crate::store::read(crate::peerstore::file_for(dir, key)).unwrap_or_default().lines().filter_map(checked).collect()
}

/// What a peer last said it's at (`protocol::Notice::Addresses`), and
/// when (Unix seconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub at: u64,
    pub addresses: Vec<String>,
}

const TOLD: &str = "told ";

fn told_line(told: &Told) -> String {
    format!("{TOLD}{} {}\n", told.at, told.addresses.join(","))
}

fn parse_told(line: &str) -> Option<Told> {
    let (at, list) = line.strip_prefix(TOLD)?.split_once(' ')?;
    let addresses: Vec<String> = list.split(',').filter_map(checked).collect();
    Some(Told { at: at.parse().ok()?, addresses }).filter(|t| !t.addresses.is_empty())
}

/// What `key` last said it's at, if it ever has.
pub fn told(dir: &Path, key: &[u8; 32]) -> Option<Told> {
    parse_told(crate::store::read(crate::peerstore::file_for(dir, key)).ok()?.lines().next()?)
}

/// `key` saying it's at `list` now (at `at`): kept as what it last said,
/// and each address seen (see `see`). Whether that's different from what
/// it said before — it's moved, or it's the first time.
pub fn hear(dir: &Path, key: &[u8; 32], list: &[String], at: u64) -> std::io::Result<bool> {
    let addresses: Vec<String> = list.iter().filter_map(|a| checked(a)).collect();
    if addresses.is_empty() {
        return Ok(false);
    }
    see(dir, key, &addresses)?;
    let _guard = crate::store::lock();
    let path = crate::peerstore::file_for(dir, key);
    let text = crate::store::read(&path).unwrap_or_default();
    let before = text.lines().next().and_then(parse_told);
    let moved = before.as_ref().is_none_or(|b| b.addresses != addresses);
    let rest: String = text.lines().filter(|l| checked(l).is_some()).map(|l| format!("{l}\n")).collect();
    crate::store::write_atomic(&path, told_line(&Told { at, addresses }) + &rest)?;
    Ok(moved)
}

/// Puts `seen` at the front of `key`'s addresses, in the order given,
/// keeping the newest `MAX_PER_PEER`. Whether anything new came of it.
pub fn see(dir: &Path, key: &[u8; 32], seen: &[String]) -> std::io::Result<bool> {
    let seen: Vec<String> = seen.iter().filter_map(|a| checked(a)).filter(|a| !a.is_empty()).collect();
    if seen.is_empty() {
        return Ok(false);
    }
    let _guard = crate::store::lock();
    let old = load(dir, key);
    let told = told(dir, key);
    let mut all = seen.clone();
    for a in &old {
        if !all.contains(a) {
            all.push(a.clone());
        }
    }
    all.dedup();
    all.truncate(MAX_PER_PEER);
    if all == old {
        return Ok(false);
    }
    let new = seen.iter().any(|a| !old.contains(a));
    std::fs::create_dir_all(dir)?;
    let told = told.as_ref().map(told_line).unwrap_or_default();
    crate::store::write_atomic(&crate::peerstore::file_for(dir, key), told + &all.iter().map(|a| format!("{a}\n")).collect::<String>())?;
    Ok(new)
}

/// `key`'s addresses to dial: each kept candidate as a socket address.
/// Link-local addresses are not expanded onto `scopes`.
pub fn dialable(addresses: &[String], _scopes: &[u32]) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for a in addresses {
        for addr in crate::peers::literal_addresses(a) {
            if candidate(addr) && !out.contains(&addr) {
                out.push(addr);
            }
        }
    }
    out
}

/// How soon `addr` is worth trying, against the others: on this network
/// first (loopback, private or shared IPv4, unique-local IPv6), then a
/// global one, and a link-local one last — it only works on the right
/// interface, and a dial lists every interface.
fn dial_rank(addr: SocketAddr) -> u8 {
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_loopback() || ip.is_private() || is_shared_v4(ip) => 0,
        IpAddr::V6(ip) if ip.is_loopback() || is_ula(ip) => 0,
        IpAddr::V4(ip) if ip.is_link_local() => 2,
        IpAddr::V6(ip) if ip.is_unicast_link_local() => 2,
        _ => 1,
    }
}

/// `100.64/10`: a shared address, as CGNAT and some VPNs use.
fn is_shared_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// Unique-local IPv6 (`fc00::/7`).
fn is_ula(ip: Ipv6Addr) -> bool {
    ip.octets()[0] & 0xfe == 0xfc
}

/// Drop addresses that are this device itself. Dialling them never
/// reaches a peer, and on a Mac with many interfaces those tries pile
/// up as unanswered local and link-local handshakes.
///
/// Match IP and port, not IP alone: two Swarm nodes on one machine
/// share `::1` / `127.0.0.1` and are told apart by port. An IPv6
/// scope is ignored, since a kept link-local address has none.
pub fn without_own(addrs: Vec<SocketAddr>, own: &[String]) -> Vec<SocketAddr> {
    let mine: Vec<(IpAddr, u16)> = own
        .iter()
        .flat_map(|a| crate::peers::literal_addresses(a))
        .map(|a| {
            let a = crate::transport::canonical(a);
            (a.ip(), a.port())
        })
        .collect();
    if mine.is_empty() {
        return addrs;
    }
    addrs
        .into_iter()
        .filter(|addr| {
            let canon = crate::transport::canonical(*addr);
            !mine.contains(&(canon.ip(), canon.port()))
        })
        .collect()
}

/// `addrs` in the order to dial them. One address on this network, then
/// one global address, then the rest of each, then link-local. The first
/// success is kept (`dial_any`), so the network you're on is taken when
/// it answers, and a global path — which used to be listed first, and
/// kept whenever its handshake finished before the LAN was even tried —
/// starts one step later instead of ahead of every LAN address. `prefer`
/// (the path that answered last time) stays the first of its kind, so it
/// is still tried first when nothing nearer is known, and does not go
/// ahead of a nearer address when one is.
pub fn order_dials(addrs: Vec<SocketAddr>, prefer: Option<SocketAddr>) -> Vec<SocketAddr> {
    let mut ranks: [Vec<SocketAddr>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for addr in addrs {
        let rank = dial_rank(addr) as usize;
        if !ranks[rank].contains(&addr) {
            ranks[rank].push(addr);
        }
    }
    if let Some(prefer) = prefer {
        let rank = dial_rank(prefer) as usize;
        ranks[rank].retain(|addr| *addr != prefer);
        ranks[rank].insert(0, prefer);
    }
    let [near, global, link_local] = ranks;
    let mut out = Vec::new();
    if let Some(addr) = near.first().copied() {
        out.push(addr);
    }
    if let Some(addr) = global.first().copied()
        && !out.contains(&addr)
    {
        out.push(addr);
    }
    for addr in near.into_iter().skip(1).chain(global.into_iter().skip(1)).chain(link_local) {
        if !out.contains(&addr) {
            out.push(addr);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_a_connection_came_from_is_kept_only_from_swarms_own_port() {
        assert_eq!(came_from("192.168.5.1:1977".parse().unwrap()), ["192.168.5.1"]);
        assert!(came_from("192.168.5.1:35024".parse().unwrap()).is_empty(), "a port of the moment");
        assert!(came_from("[2001:db9::1]:51234".parse().unwrap()).is_empty());
        assert!(came_from("[fe80::1]:1977".parse().unwrap()).is_empty(), "link-local is not somewhere to find them again");
        assert!(came_from("127.0.0.1:1977".parse().unwrap()).is_empty(), "loopback is not somewhere to find them again");
    }

    #[test]
    fn newest_first_capped_and_literal_only() {
        let dir = std::env::temp_dir().join(format!("swarm-addressbook-test-{}", std::process::id()));
        let key = [1u8; 32];
        assert!(see(&dir, &key, &["2001:db9::1".into(), "192.168.1.5".into()]).unwrap());
        assert!(see(&dir, &key, &["[2001:db9::2]:5000".into(), "example.com".into(), "0.0.0.0".into(), "ff02::1".into(), "fe80::1%3".into(), "127.0.0.1".into(), "169.254.1.1".into()]).unwrap());
        assert_eq!(load(&dir, &key), vec!["[2001:db9::2]:5000", "2001:db9::1", "192.168.1.5"]);
        assert!(!see(&dir, &key, &["192.168.1.5".into()]).unwrap());
        assert_eq!(load(&dir, &key)[0], "192.168.1.5");
        let many: Vec<String> = (0..100).map(|i| format!("2001:db9::{i:x}")).collect();
        see(&dir, &key, &many).unwrap();
        assert_eq!(load(&dir, &key).len(), MAX_PER_PEER);
        assert_eq!(load(&dir, &key)[0], "2001:db9::");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_they_last_said_is_kept_apart() {
        let dir = std::env::temp_dir().join(format!("swarm-addressbook-told-{}", std::process::id()));
        let key = [2u8; 32];
        assert!(told(&dir, &key).is_none());
        assert!(hear(&dir, &key, &["2001:db9:1::1".into(), "192.168.1.5".into()], 100).unwrap());
        assert!(!hear(&dir, &key, &["2001:db9:1::1".into(), "192.168.1.5".into()], 110).unwrap());
        assert_eq!(told(&dir, &key), Some(Told { at: 110, addresses: vec!["2001:db9:1::1".into(), "192.168.1.5".into()] }));
        assert!(hear(&dir, &key, &["fd06::1".into(), "fe80::9%3".into()], 200).unwrap());
        assert_eq!(told(&dir, &key).unwrap().addresses, vec!["fd06::1"]);
        assert_eq!(load(&dir, &key), vec!["fd06::1", "2001:db9:1::1", "192.168.1.5"]);
        see(&dir, &key, &["192.168.1.5".into()]).unwrap();
        assert_eq!(told(&dir, &key).unwrap().at, 200);
        assert_eq!(load(&dir, &key)[0], "192.168.1.5");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_lan_address_is_dialled_before_a_global_one_and_link_local_last() {
        let addrs = vec![
            "[2001:db8::1]:1977".parse().unwrap(),
            "192.168.1.5:1977".parse().unwrap(),
            "[fe80::1]:1977".parse().unwrap(),
            "8.8.8.8:1977".parse().unwrap(),
            "[fd00::1]:1977".parse().unwrap(),
        ];
        let shown: Vec<String> = order_dials(addrs, None).iter().map(|a| a.to_string()).collect();
        assert_eq!(shown, vec!["192.168.1.5:1977", "[2001:db8::1]:1977", "[fd00::1]:1977", "8.8.8.8:1977", "[fe80::1]:1977"]);
    }

    #[test]
    fn a_global_path_that_worked_does_not_go_ahead_of_a_lan_address() {
        let lan: SocketAddr = "192.168.1.5:1977".parse().unwrap();
        let global: SocketAddr = "[2001:db8::1]:1977".parse().unwrap();
        let ordered = order_dials(vec![global, lan], Some(global));
        assert_eq!(ordered[0], lan, "the LAN is tried first, even though the global path answered last time");
        assert_eq!(ordered[1], global, "and the global path is next, not after every other LAN address");
    }

    #[test]
    fn the_path_that_worked_stays_first_when_nothing_nearer_is_known() {
        let older: SocketAddr = "[2001:db8::2]:1977".parse().unwrap();
        let worked: SocketAddr = "[2001:db8::1]:1977".parse().unwrap();
        assert_eq!(order_dials(vec![older, worked], Some(worked))[0], worked);
    }

    #[test]
    fn link_local_is_not_dialled_on_any_interface() {
        let addrs = dialable(&["fe80::1".into(), "169.254.1.1".into(), "2001:db9::1".into()], &[2, 5]);
        let shown: Vec<String> = addrs.iter().map(|a| a.to_string()).collect();
        assert_eq!(shown, vec!["[2001:db9::1]:1977"]);
    }

    #[test]
    fn only_addresses_a_peer_can_be_reached_at_are_candidates() {
        let kept = [
            "192.168.1.5:1977",
            "10.0.0.8:1977",
            "100.64.1.2:1977",
            "8.8.8.8:1977",
            "[fd12:3456::1]:1977",
            "[2001:db9::1]:1977",
            "[::ffff:192.168.1.5]:1977",
        ];
        for text in kept {
            assert!(candidate(text.parse().unwrap()), "{text}");
            assert!(checked(text).is_some(), "{text}");
        }
        let dropped = [
            "127.0.0.1:1977",
            "[::1]:1977",
            "169.254.24.27:1977",
            "[fe80::1]:1977",
            "[fe80::1%4]:1977",
            "0.0.0.0:1977",
            "[::]:1977",
            "224.0.0.1:1977",
            "[ff02::1]:1977",
            "255.255.255.255:1977",
            "192.0.2.1:1977",
            "198.51.100.2:1977",
            "203.0.113.9:1977",
            "[2001:db8::1]:1977",
            "[::ffff:127.0.0.1]:1977",
            "[::ffff:169.254.1.1]:1977",
            "[::ffff:192.0.2.1]:1977",
        ];
        for text in dropped {
            assert!(!candidate(text.parse().unwrap()), "{text}");
            assert!(checked(text).is_none(), "{text}");
        }
        assert!(usable_ip("::ffff:192.168.1.5".parse().unwrap()));
    }

    #[test]
    fn this_devices_own_addresses_are_not_dialled() {
        let addrs = vec![
            "192.168.1.5:1977".parse().unwrap(),
            "192.168.1.9:1977".parse().unwrap(),
            "[fe80::1%4]:1977".parse().unwrap(),
        ];
        let kept = without_own(addrs, &["192.168.1.5".into(), "fe80::1".into()]);
        let shown: Vec<String> = kept.iter().map(|a| a.to_string()).collect();
        assert_eq!(shown, vec!["192.168.1.9:1977"]);

        let same_host = vec![
            "[::1]:4001".parse().unwrap(),
            "[::1]:4002".parse().unwrap(),
        ];
        let kept = without_own(same_host, &["[::1]:4001".into()]);
        let shown: Vec<String> = kept.iter().map(|a| a.to_string()).collect();
        assert_eq!(shown, vec!["[::1]:4002"]);
    }
}
