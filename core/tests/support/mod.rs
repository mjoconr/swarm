//! A candidate address on this host, for tests that dial a peer.
//!
//! Nodes listen on every interface. Loopback is not a candidate, so
//! these tests reach each other at the address the default route uses.

use std::net::{IpAddr, SocketAddr, UdpSocket};

/// This host's IPv4 address on the default route.
pub fn local_ip() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").expect("a UDP socket");
    socket.connect("8.8.8.8:80").expect("a route off this host");
    let ip = socket.local_addr().expect("the route's source").ip();
    assert!(
        swarm_core::addressbook::usable_ip(ip),
        "{ip} is not a candidate address"
    );
    ip
}

/// `port` on [`local_ip`], in the peers file's form.
pub fn at(port: u16) -> String {
    swarm_core::peers::address_for(SocketAddr::new(local_ip(), port))
}

/// A candidate address nothing listens on.
#[allow(dead_code)]
pub fn nowhere() -> String {
    at(9)
}

/// A candidate address on another machine, so a call treats the change
/// as a move off the address the connection is on.
#[allow(dead_code)]
pub fn elsewhere() -> String {
    "1.1.1.1:9".to_string()
}
