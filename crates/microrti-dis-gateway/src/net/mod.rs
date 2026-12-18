//! The DIS side of the network: one UDP socket that receives the exercise and sends to it, by multicast,
//! broadcast or unicast.
//!
//! In broadcast and multicast, the socket is opened with `SO_REUSEADDR` (and `SO_REUSEPORT` where it
//! exists) so that the gateway can share the DIS port with the simulators that run on the same machine, as
//! DIS applications usually do.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};

use socket2::{Domain, Protocol, Socket, Type};

/// How the exercise is reached on the network.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NetMode {
    /// IPv4 broadcast to `broadcast_address`.
    Broadcast,
    /// IPv4 multicast to `multicast_group`, joined on `interface`.
    Multicast,
    /// Unicast to the listed destinations.
    Unicast,
}

/// Everything needed to open the socket and to know where to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint {
    /// How the exercise is reached.
    pub mode: NetMode,
    /// The local address to bind (usually `0.0.0.0` and the DIS port).
    pub bind: SocketAddr,
    /// The multicast group (mode `multicast`).
    pub multicast_group: Option<Ipv4Addr>,
    /// The interface of the multicast group and of outgoing multicast (`0.0.0.0`: chosen by the system).
    pub interface: Ipv4Addr,
    /// Time to live of outgoing multicast datagrams.
    pub multicast_ttl: u32,
    /// Whether this machine receives its own multicast datagrams (other DIS applications on the same
    /// machine need it; the gateway recognizes its own datagrams anyway).
    pub multicast_loopback: bool,
    /// Where datagrams are sent: the group, the broadcast address or the unicast destinations.
    pub destinations: Vec<SocketAddr>,
}

impl Endpoint {
    /// Opens the socket: reusable address, bound, joined to the group or allowed to broadcast,
    /// non-blocking, ready for tokio.
    pub fn open(&self) -> io::Result<tokio::net::UdpSocket> {
        let domain = if self.bind.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        // Sharing the port with the simulators of this machine: every socket gets a copy of broadcast and
        // multicast datagrams. Not in unicast, where some systems (Linux) would spread the datagrams among
        // the sockets instead.
        #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
        if self.mode != NetMode::Unicast {
            socket.set_reuse_port(true)?;
        }
        // A burst of entity states must not be lost to a small default receive buffer.
        let _ = socket.set_recv_buffer_size(4 * 1024 * 1024);
        match self.mode {
            NetMode::Broadcast => socket.set_broadcast(true)?,
            NetMode::Multicast => {
                let group = self.multicast_group.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "multicast mode needs a multicast group")
                })?;
                socket.set_multicast_ttl_v4(self.multicast_ttl)?;
                socket.set_multicast_loop_v4(self.multicast_loopback)?;
                if !self.interface.is_unspecified() {
                    socket.set_multicast_if_v4(&self.interface)?;
                }
                socket.bind(&self.bind.into())?;
                socket.join_multicast_v4(&group, &self.interface)?;
                return finish(socket);
            }
            NetMode::Unicast => {}
        }
        socket.bind(&self.bind.into())?;
        finish(socket)
    }

    /// The broadcast or multicast endpoint of the usual DIS defaults on `port`, for tests and examples.
    pub fn broadcast(port: u16) -> Self {
        Endpoint {
            mode: NetMode::Broadcast,
            bind: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)),
            multicast_group: None,
            interface: Ipv4Addr::UNSPECIFIED,
            multicast_ttl: 1,
            multicast_loopback: true,
            destinations: vec![SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, port))],
        }
    }

    /// A unicast endpoint bound to `bind` that sends to `destinations`, for tests on the loopback
    /// interface.
    pub fn unicast(bind: SocketAddr, destinations: Vec<SocketAddr>) -> Self {
        Endpoint {
            mode: NetMode::Unicast,
            bind,
            multicast_group: None,
            interface: Ipv4Addr::UNSPECIFIED,
            multicast_ttl: 1,
            multicast_loopback: true,
            destinations,
        }
    }
}

fn finish(socket: Socket) -> io::Result<tokio::net::UdpSocket> {
    socket.set_nonblocking(true)?;
    tokio::net::UdpSocket::from_std(socket.into())
}

/// A short description of where the endpoint sends, for the log.
pub fn describe(endpoint: &Endpoint) -> String {
    let targets: Vec<String> = endpoint.destinations.iter().map(ToString::to_string).collect();
    match endpoint.mode {
        NetMode::Multicast => format!(
            "multicast {} on {} (port {})",
            endpoint.multicast_group.map(IpAddr::V4).map(|ip| ip.to_string()).unwrap_or_default(),
            endpoint.interface,
            endpoint.bind.port()
        ),
        NetMode::Broadcast => format!("broadcast to {} (port {})", targets.join(", "), endpoint.bind.port()),
        NetMode::Unicast => format!("unicast to {} (bound to {})", targets.join(", "), endpoint.bind),
    }
}
