//! The home network's interface for multicast questions (mDNS, SSDP, WS-Discovery).
//!
//! A packet to a multicast group goes out on the interface the system chooses for
//! 224.0.0.0/4. On a machine with a VPN or virtual adapters (Tailscale, WireGuard, Hyper-V and
//! WSL on Windows) that is often not the home network, and no device hears the question. So a
//! question to a group is sent on the system's choice and once more on the interface of the
//! default route, which on such a machine is the home network's. That interface is found by
//! "connecting" a UDP socket to an address beyond the home network and reading the address the
//! system picked: nothing is sent. Where both are the same interface the question goes out
//! twice, and the answers are kept once by whoever asked.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use tokio::net::UdpSocket;

/// An address beyond the home network (TEST-NET-1, RFC 5737), to find the default route's
/// interface; nothing is sent to it.
const BEYOND: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 9);

/// The IPv4 address of the interface the default route leaves through, when there is one.
pub fn default_route_ipv4() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect(BEYOND).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

/// Sends `packet` to `to`. To a multicast group it goes out on the system's choice and once
/// more on the default route's interface; to one address, once.
pub async fn send(socket: &UdpSocket, packet: &[u8], to: SocketAddr) -> io::Result<()> {
    if !to.ip().is_multicast() {
        socket.send_to(packet, to).await?;
        return Ok(());
    }
    let sock = socket2::SockRef::from(socket);
    // The system's choice: also after an earlier question went out on the default route's.
    let _ = sock.set_multicast_if_v4(&Ipv4Addr::UNSPECIFIED);
    socket.send_to(packet, to).await?;
    if let Some(ip) = default_route_ipv4()
        && sock.set_multicast_if_v4(&ip).is_ok()
    {
        // The first went out; one that cannot go here too is not an error.
        let _ = socket.send_to(packet, to).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A question to one address goes out once, and its answer comes back.
    #[tokio::test]
    async fn a_question_to_one_address_goes_out_once() {
        let device = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let to = device.local_addr().unwrap();
        let asker = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        send(&asker, b"hello", to).await.unwrap();
        let mut buf = [0u8; 16];
        let (n, _) = device.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"hello");
        let again =
            tokio::time::timeout(std::time::Duration::from_millis(200), device.recv_from(&mut buf)).await;
        assert!(again.is_err(), "a question to one address went out twice");
    }
}
