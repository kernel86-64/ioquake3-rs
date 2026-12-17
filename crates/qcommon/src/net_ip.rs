//! Safe UDP socket networking helpers ported from `code/qcommon/net_ip.c`.
//!
//! The C module mixes platform socket setup with the quake `netadr_t` type.
//! This Rust slice wraps `std::net::UdpSocket` and converts between socket
//! addresses and [`NetAdr`]; higher-level client/server loop code lives in the
//! ported engine modules.

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};

use crate::net::{NetAdr, NetAdrType};

/// Error converting a [`NetAdr`] to a socket address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetIpError {
    /// The address kind has no socket representation (bad/bot).
    UnsupportedAddress(NetAdrType),
}

impl fmt::Display for NetIpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedAddress(kind) => {
                write!(f, "NET: unsupported socket address kind {kind:?}")
            }
        }
    }
}

impl std::error::Error for NetIpError {}

/// `NET_ErrorString`: human-readable socket error text.
#[must_use]
pub fn net_error_string(error: &io::Error) -> String {
    error.to_string()
}

/// Convert a quake [`NetAdr`] into a `std::net::SocketAddr`.
///
/// # Errors
///
/// Returns [`NetIpError::UnsupportedAddress`] for `Bad`/`Bot` addresses.
pub fn net_adr_to_socket_addr(adr: NetAdr) -> Result<SocketAddr, NetIpError> {
    match adr.kind {
        NetAdrType::Bad | NetAdrType::Bot => Err(NetIpError::UnsupportedAddress(adr.kind)),
        NetAdrType::Loopback => Ok(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::LOCALHOST,
            adr.port,
        ))),
        NetAdrType::Broadcast => Ok(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::BROADCAST,
            adr.port,
        ))),
        NetAdrType::Ip | NetAdrType::Unspec => Ok(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::from(adr.ip),
            adr.port,
        ))),
        NetAdrType::Ip6 | NetAdrType::Multicast6 => Ok(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::from(adr.ip6),
            adr.port,
            0,
            u32::try_from(adr.scope_id).unwrap_or(0),
        ))),
    }
}

/// Convert a `std::net::SocketAddr` into a quake [`NetAdr`].
#[must_use]
pub fn socket_addr_to_net_adr(addr: SocketAddr) -> NetAdr {
    match addr {
        SocketAddr::V4(v4) => NetAdr {
            kind: NetAdrType::Ip,
            ip: v4.ip().octets(),
            port: v4.port(),
            ..NetAdr::default()
        },
        SocketAddr::V6(v6) => NetAdr {
            kind: NetAdrType::Ip6,
            ip6: v6.ip().octets(),
            port: v6.port(),
            scope_id: u64::from(v6.scope_id()),
            ..NetAdr::default()
        },
    }
}

/// Bound UDP socket carrying its quake address.
#[derive(Debug)]
pub struct NetSocket {
    socket: UdpSocket,
    local_adr: NetAdr,
}

impl NetSocket {
    /// Bind an IPv4 or IPv6 UDP socket at the given [`NetAdr`].
    ///
    /// # Errors
    ///
    /// Returns the underlying socket bind error or an address conversion
    /// error.
    pub fn bind(adr: NetAdr) -> Result<Self, io::Error> {
        let socket_addr = net_adr_to_socket_addr(adr)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let socket = UdpSocket::bind(socket_addr)?;
        let local = socket.local_addr()?;
        let local_adr = socket_addr_to_net_adr(local);
        Ok(Self { socket, local_adr })
    }

    /// Bind an IPv4 UDP socket on `port` (0 selects an ephemeral port).
    ///
    /// # Errors
    ///
    /// Returns the underlying socket bind error.
    pub fn bind_port(port: u16) -> Result<Self, io::Error> {
        Self::bind(NetAdr {
            kind: NetAdrType::Ip,
            ip: [0; 4],
            port,
            ..NetAdr::default()
        })
    }

    /// Bind an IPv6 UDP socket on `port` (`[::]:port`).
    ///
    /// # Errors
    ///
    /// Returns the underlying socket bind error.
    pub fn bind_v6_port(port: u16) -> Result<Self, io::Error> {
        Self::bind(NetAdr {
            kind: NetAdrType::Ip6,
            ip6: [0; 16],
            port,
            ..NetAdr::default()
        })
    }

    /// The bound local address.
    #[must_use]
    pub const fn local_addr(&self) -> NetAdr {
        self.local_adr
    }

    /// Borrow the underlying std socket.
    #[must_use]
    pub const fn socket(&self) -> &UdpSocket {
        &self.socket
    }

    /// Change blocking mode.
    ///
    /// # Errors
    ///
    /// Returns the underlying I/O error.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors std::net::UdpSocket::set_nonblocking flag"
    )]
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.socket.set_nonblocking(nonblocking)
    }

    /// Send a datagram to `to`.
    ///
    /// # Errors
    ///
    /// Returns the underlying send error or an invalid address error.
    pub fn send_to(&self, data: &[u8], to: NetAdr) -> io::Result<usize> {
        let socket_addr = net_adr_to_socket_addr(to)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        self.socket.send_to(data, socket_addr)
    }

    /// Receive a datagram; nonblocking `WouldBlock`/`TimedOut` yields `None`.
    ///
    /// # Errors
    ///
    /// Returns other underlying receive errors.
    pub fn recv_from(&self, buffer: &mut [u8]) -> io::Result<Option<(usize, NetAdr)>> {
        match self.socket.recv_from(buffer) {
            Ok((len, addr)) => Ok(Some((len, socket_addr_to_net_adr(addr)))),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adr_round_trips_socket_addresses() {
        let mut adr = NetAdr {
            kind: NetAdrType::Ip,
            ip: [192, 168, 1, 25],
            port: 27960,
            ..NetAdr::default()
        };
        let sock = net_adr_to_socket_addr(adr).expect("ipv4 socket addr");
        let back = socket_addr_to_net_adr(sock);
        assert_eq!(back.kind, NetAdrType::Ip);
        assert_eq!(back.ip, [192, 168, 1, 25]);
        assert_eq!(back.port, 27960);

        adr.kind = NetAdrType::Ip6;
        adr.ip6 = [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let sock6 = net_adr_to_socket_addr(adr).expect("ipv6 socket addr");
        let back6 = socket_addr_to_net_adr(sock6);
        assert_eq!(back6.kind, NetAdrType::Ip6);
        assert_eq!(back6.ip6, adr.ip6);
        assert_eq!(back6.port, 27960);

        assert!(net_adr_to_socket_addr(NetAdr::default()).is_err());
    }

    #[test]
    fn udp_socket_loopback_round_trip() {
        let receiver = NetSocket::bind_port(0).expect("bind receiver");
        let sender = NetSocket::bind_port(0).expect("bind sender");
        receiver.set_nonblocking(true).expect("nonblocking");
        let empty = receiver.recv_from(&mut [0_u8; 8]).expect("empty recv");
        assert!(empty.is_none(), "no datagram before send");

        let target = receiver.local_addr();
        sender.send_to(b"hello q3", target).expect("send");
        let (len, from) = receiver
            .recv_from(&mut [0_u8; 16])
            .expect("recv error")
            .expect("datagram");
        assert_eq!(len, 8, "datagram length");
        assert_eq!(from.port, sender.local_addr().port, "sender port");
        assert!(
            !net_error_string(&io::Error::from(io::ErrorKind::Other)).is_empty(),
            "error text should not be empty"
        );
    }
}
