//! Non-blocking UDP multiplayer server browser transport (`localservers`,
//! `globalservers`, `ping`, `getstatus`) wired into [`ServerBrowserState`].
//!
//! Mirrors authentic ioquake3 `code/client/cl_main.c` (`CL_LocalServers_f`,
//! `CL_GlobalServers_f`, `CL_ServersResponsePacket`, `CL_ServerInfoPacket`,
//! `CL_Ping_f`, `CL_ServerStatus`) without blocking the client render loop.

#![expect(
    unreachable_pub,
    reason = "server_browser is consumed inside the ioquake3 client binary crate"
)]

use std::fmt::Write as _;
use std::io;
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, ToSocketAddrs, UdpSocket,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use ioq3_q3ui::server_browser::{
    BrowserOutboxPacket, PROTOCOL_IOQ3_VERSION, ServerBrowserState, format_socket_addr,
};
use ioq3_qcommon::master::{
    DEFAULT_PROTOCOL, GAMENAME_FOR_MASTER, MASTER_PORT, NUM_SERVER_PORTS, OOB_HEADER, SERVER_PORT,
    build_getinfo_packet, build_getstatus_packet, build_lan_getinfo_packet,
};
use ioq3_qcommon::net::MAX_MSGLEN;

/// Default active Quake III Arena / ioquake3 master servers queried when
/// `sv_master1..sv_master5` are unset (`PORT_MASTER = 27950`).
pub const DEFAULT_MASTER_SERVERS: &[&str] = &[
    "master.ioquake3.org",
    "master.quake3arena.com",
    "master.maverickservers.com",
    "master.q3retro.com",
];

/// Maximum number of master server cvar slots (`MAX_MASTER_SERVERS` in `qcommon.h`).
pub const MAX_MASTER_SERVERS: usize = 5;

/// Maximum incoming UDP datagrams drained per socket on each frame poll.
const MAX_RECV_PER_POLL: usize = 256;

/// Summary of packets processed during a single non-blocking [`ServerBrowserNet::poll`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BrowserPollSummary {
    /// New global server addresses ingested from master `getserversResponse` packets.
    pub master_servers_added: usize,
    /// Valid `infoResponse` packets ingested (LAN discovery or ping replies).
    pub info_responses: usize,
    /// Valid `statusResponse` packets ingested.
    pub status_responses: usize,
}

#[derive(Debug)]
enum ResolvedJob {
    Master {
        targets: Vec<SocketAddr>,
        v4_packets: Vec<Vec<u8>>,
        v6_packets: Vec<Vec<u8>>,
    },
    Ping {
        slot_index: usize,
        addr: Option<SocketAddr>,
        challenge: String,
    },
}

/// Non-blocking UDP socket manager and async DNS dispatcher for the server browser.
#[derive(Debug)]
pub struct ServerBrowserNet {
    sock_v4: Option<UdpSocket>,
    sock_v6: Option<UdpSocket>,
    recv_buf: Vec<u8>,
    resolve_tx: Sender<ResolvedJob>,
    resolve_rx: Receiver<ResolvedJob>,
    pending_master_lookups: usize,
    master_packets_sent: usize,
}

impl ServerBrowserNet {
    /// Create a new non-blocking server browser transport bound to ephemeral UDP ports.
    #[must_use]
    pub fn new() -> Self {
        let sock_v4 = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))
            .ok()
            .and_then(|sock| {
                sock.set_nonblocking(true).ok()?;
                let _ = sock.set_broadcast(true);
                Some(sock)
            });

        let sock_v6 = UdpSocket::bind(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::UNSPECIFIED,
            0,
            0,
            0,
        )))
        .ok()
        .and_then(|sock| {
            sock.set_nonblocking(true).ok()?;
            Some(sock)
        });

        let (resolve_tx, resolve_rx) = mpsc::channel();
        Self {
            sock_v4,
            sock_v6,
            recv_buf: vec![0_u8; MAX_MSGLEN],
            resolve_tx,
            resolve_rx,
            pending_master_lookups: 0,
            master_packets_sent: 0,
        }
    }

    /// Start a non-blocking LAN discovery scan (`CL_LocalServers_f`).
    ///
    /// Broadcasts `"\xff\xff\xff\xffgetinfo xxx"` twice across ports `27960..=27963`
    /// to both `255.255.255.255` and `127.0.0.1` (so local `ioq3ded` instances always
    /// appear in the LAN server browser), plus IPv6 loopback/link-local multicast
    /// when an IPv6 socket is available.
    pub fn start_local_servers(&mut self, state: &mut ServerBrowserState) {
        let mut targets = Vec::with_capacity(usize::from(NUM_SERVER_PORTS) * 4);
        for offset in 0..NUM_SERVER_PORTS {
            let port = SERVER_PORT.wrapping_add(offset);
            targets.push(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, port)));
            targets.push(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)));
            if self.sock_v6.is_some() {
                targets.push(SocketAddr::V6(SocketAddrV6::new(
                    Ipv6Addr::LOCALHOST,
                    port,
                    0,
                    0,
                )));
                targets.push(SocketAddr::V6(SocketAddrV6::new(
                    Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1),
                    port,
                    0,
                    0,
                )));
            }
        }
        self.start_local_servers_on_targets(state, &targets);
    }

    /// Start a non-blocking LAN discovery scan targeting explicit UDP addresses.
    pub fn start_local_servers_on_targets(
        &mut self,
        state: &mut ServerBrowserState,
        targets: &[SocketAddr],
    ) {
        state.begin_local_scan();
        let packet = build_lan_getinfo_packet();
        // Send each message twice in case a UDP datagram is dropped (matches `CL_LocalServers_f`).
        for _ in 0..2 {
            for &target in targets {
                let _ = self.send_raw(&packet, target);
            }
        }
    }

    /// Execute `globalservers <master# 0-5> <protocol> [keywords...]` (`CL_GlobalServers_f`).
    ///
    /// Resolves configured master servers asynchronously (or immediately for numeric
    /// `ip:port` addresses) and sends `getservers` / `getserversExt` queries without
    /// blocking the main loop.
    pub fn start_global_servers(
        &mut self,
        state: &mut ServerBrowserState,
        args: &str,
        configured_masters: &[String],
        default_protocol: i32,
    ) -> String {
        let (master_num, protocol, keywords) =
            match parse_global_servers_args(args, default_protocol) {
                Ok(parsed) => parsed,
                Err(usage) => return usage,
            };

        let master_specs = select_master_specs(master_num, configured_masters);
        if master_specs.is_empty() {
            state.begin_global_scan();
            state.finish_global_scan_if_waiting();
            return "CL_GlobalServers_f: Error: No master server addresses.\n".to_owned();
        }

        state.begin_global_scan();
        self.pending_master_lookups = 0;
        self.master_packets_sent = 0;

        let v6_mode = if self.sock_v4.is_some() {
            MasterV6QueryMode::DualStack
        } else {
            MasterV6QueryMode::Ipv6Only
        };

        let mut log = String::new();
        for spec in master_specs {
            let protocols = protocols_for_master(&spec, protocol);
            let v4_packets: Vec<Vec<u8>> = protocols
                .iter()
                .map(|&p| build_master_v4_query(p, &keywords))
                .collect();
            let v6_packets: Vec<Vec<u8>> = protocols
                .iter()
                .map(|&p| build_master_v6_query_with_mode(p, &keywords, v6_mode))
                .collect();

            if let Some(sock) = parse_master_numeric_addr(&spec) {
                let packets = match sock {
                    SocketAddr::V4(_) => &v4_packets,
                    SocketAddr::V6(_) => &v6_packets,
                };
                for pkt in packets {
                    if self.send_raw(pkt, sock).is_ok() {
                        self.master_packets_sent += 1;
                    }
                }
                let formatted = format_browser_addr(sock);
                let _ = writeln!(
                    log,
                    "Requesting servers from {spec} ({formatted}) [proto {protocols:?}]..."
                );
            } else {
                self.pending_master_lookups += 1;
                let tx = self.resolve_tx.clone();
                let spec_owned = spec.clone();
                thread::spawn(move || {
                    let targets = resolve_host_with_default_port(&spec_owned, MASTER_PORT);
                    let _ = tx.send(ResolvedJob::Master {
                        targets,
                        v4_packets,
                        v6_packets,
                    });
                });
                let _ = writeln!(
                    log,
                    "Resolving & requesting servers from {spec} [proto {protocols:?}]..."
                );
            }
        }

        if self.pending_master_lookups == 0 && self.master_packets_sent == 0 {
            state.finish_global_scan_if_waiting();
        }
        log
    }

    /// Execute a `ping [-4|-6] <addr>` command and immediately flush the UDP probe.
    pub fn ping_command(
        &mut self,
        state: &mut ServerBrowserState,
        args: &str,
        now_ms: i32,
    ) -> bool {
        let queued = state.queue_ping_command(args, now_ms);
        self.flush_outbox(state);
        queued
    }

    /// Transmit any outgoing `getinfo`, `getstatus`, or hostname-ping requests queued
    /// by `UiVmHost` syscalls (`UI_CMD_EXECUTETEXT`, `UI_LAN_UPDATEVISIBLEPINGS`,
    /// `UI_LAN_SERVERSTATUS`).
    pub fn flush_outbox(&mut self, state: &mut ServerBrowserState) {
        for item in state.drain_outbox() {
            match item {
                BrowserOutboxPacket::SendGetInfo { addr, challenge } => {
                    let pkt = build_getinfo_packet(&challenge);
                    let _ = self.send_raw(&pkt, addr);
                }
                BrowserOutboxPacket::SendGetStatus { addr } => {
                    let pkt = build_getstatus_packet(None);
                    let _ = self.send_raw(&pkt, addr);
                }
                BrowserOutboxPacket::ResolveAndPing {
                    slot_index,
                    host_spec,
                    challenge,
                } => {
                    let tx = self.resolve_tx.clone();
                    thread::spawn(move || {
                        let resolved = resolve_host_with_default_port(&host_spec, SERVER_PORT)
                            .into_iter()
                            .next();
                        let _ = tx.send(ResolvedJob::Ping {
                            slot_index,
                            addr: resolved,
                            challenge,
                        });
                    });
                }
            }
        }
    }

    /// Pump async DNS completions, flush outbox packets, and drain all pending
    /// non-blocking UDP responses into `state`.
    pub fn poll(&mut self, state: &mut ServerBrowserState, now_ms: i32) -> BrowserPollSummary {
        while let Ok(job) = self.resolve_rx.try_recv() {
            match job {
                ResolvedJob::Master {
                    targets,
                    v4_packets,
                    v6_packets,
                } => {
                    self.pending_master_lookups = self.pending_master_lookups.saturating_sub(1);
                    for target in targets {
                        let packets = match target {
                            SocketAddr::V4(_) => &v4_packets,
                            SocketAddr::V6(_) => &v6_packets,
                        };
                        for pkt in packets {
                            if self.send_raw(pkt, target).is_ok() {
                                self.master_packets_sent += 1;
                            }
                        }
                    }
                    if self.pending_master_lookups == 0 && self.master_packets_sent == 0 {
                        state.finish_global_scan_if_waiting();
                    }
                }
                ResolvedJob::Ping {
                    slot_index,
                    addr,
                    challenge,
                } => {
                    if let Some(sock) = addr {
                        state.bind_resolved_ping_slot(slot_index, sock, now_ms);
                        let pkt = build_getinfo_packet(&challenge);
                        let _ = self.send_raw(&pkt, sock);
                    }
                }
            }
        }

        self.flush_outbox(state);

        let mut summary = BrowserPollSummary::default();
        self.drain_socket_v4(state, now_ms, &mut summary);
        self.drain_socket_v6(state, now_ms, &mut summary);
        summary
    }

    fn drain_socket_v4(
        &mut self,
        state: &mut ServerBrowserState,
        now_ms: i32,
        summary: &mut BrowserPollSummary,
    ) {
        let Some(sock) = self.sock_v4.as_ref() else {
            return;
        };
        for _ in 0..MAX_RECV_PER_POLL {
            match sock.recv_from(&mut self.recv_buf) {
                Ok((len, from)) => {
                    dispatch_incoming_packet(&self.recv_buf[..len], from, state, now_ms, summary);
                }
                Err(err) if err.kind() == io::ErrorKind::ConnectionReset => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }

    fn drain_socket_v6(
        &mut self,
        state: &mut ServerBrowserState,
        now_ms: i32,
        summary: &mut BrowserPollSummary,
    ) {
        let Some(sock) = self.sock_v6.as_ref() else {
            return;
        };
        for _ in 0..MAX_RECV_PER_POLL {
            match sock.recv_from(&mut self.recv_buf) {
                Ok((len, from)) => {
                    dispatch_incoming_packet(&self.recv_buf[..len], from, state, now_ms, summary);
                }
                Err(err) if err.kind() == io::ErrorKind::ConnectionReset => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }

    fn send_raw(&self, packet: &[u8], target: SocketAddr) -> io::Result<usize> {
        match target {
            SocketAddr::V4(_) => self
                .sock_v4
                .as_ref()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotConnected, "no IPv4 browser socket")
                })
                .and_then(|s| s.send_to(packet, target)),
            SocketAddr::V6(_) => self
                .sock_v6
                .as_ref()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotConnected, "no IPv6 browser socket")
                })
                .and_then(|s| s.send_to(packet, target)),
        }
    }
}

impl Default for ServerBrowserNet {
    fn default() -> Self {
        Self::new()
    }
}

fn dispatch_incoming_packet(
    packet: &[u8],
    from: SocketAddr,
    state: &mut ServerBrowserState,
    now_ms: i32,
    summary: &mut BrowserPollSummary,
) {
    let Some(body) = packet.strip_prefix(&OOB_HEADER) else {
        return;
    };
    if body.starts_with(b"getserversResponse") || body.starts_with(b"getserversExtResponse") {
        if let Ok(added) = state.ingest_getservers_response(packet) {
            summary.master_servers_added += added;
        }
    } else if starts_with_ignore_ascii_case(body, b"infoResponse") {
        if state.ingest_info_response(from, packet, now_ms) {
            summary.info_responses += 1;
        }
    } else if starts_with_ignore_ascii_case(body, b"statusResponse")
        && state.ingest_status_response(from, packet)
    {
        summary.status_responses += 1;
    }
}

fn starts_with_ignore_ascii_case(haystack: &[u8], prefix: &[u8]) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

const fn normalize_protocol(proto: i32) -> i32 {
    if proto > 0 { proto } else { DEFAULT_PROTOCOL }
}

fn parse_global_servers_args(
    args: &str,
    default_protocol: i32,
) -> Result<(usize, i32, Vec<String>), String> {
    let usage =
        || format!("usage: globalservers <master# 0-{MAX_MASTER_SERVERS}> <protocol> [keywords]\n");
    let tokens: Vec<&str> = args.split_whitespace().collect();
    match tokens.as_slice() {
        [] => Ok((
            0,
            normalize_protocol(default_protocol),
            vec!["empty".to_owned(), "full".to_owned()],
        )),
        [m] => {
            let Ok(num) = m.parse::<usize>() else {
                return Err(usage());
            };
            if num > MAX_MASTER_SERVERS {
                return Err(usage());
            }
            Ok((
                num,
                normalize_protocol(default_protocol),
                vec!["empty".to_owned(), "full".to_owned()],
            ))
        }
        [m, proto, rest @ ..] => {
            let Ok(num) = m.parse::<usize>() else {
                return Err(usage());
            };
            if num > MAX_MASTER_SERVERS {
                return Err(usage());
            }
            let parsed_proto = proto.parse::<i32>().unwrap_or(default_protocol);
            Ok((
                num,
                normalize_protocol(parsed_proto),
                rest.iter().map(|s| (*s).to_owned()).collect(),
            ))
        }
    }
}

fn select_master_specs(master_num: usize, configured_masters: &[String]) -> Vec<String> {
    if master_num == 0 {
        let mut specs: Vec<String> = configured_masters
            .iter()
            .take(MAX_MASTER_SERVERS)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if specs.is_empty() {
            specs = DEFAULT_MASTER_SERVERS
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
        }
        specs
    } else {
        let idx = master_num - 1;
        if let Some(configured) = configured_masters
            .get(idx)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            vec![configured.to_owned()]
        } else if let Some(fallback) = DEFAULT_MASTER_SERVERS.get(idx) {
            vec![(*fallback).to_owned()]
        } else {
            Vec::new()
        }
    }
}

/// For `master.ioquake3.org` / `directory.ioquake3.org`, query both protocol 68 and
/// protocol 71 so original Q3A 1.32 `ui.qvm` (`protocol 68`) discovers modern ioq3
/// (`protocol 71`) servers too (and vice versa).
fn protocols_for_master(spec: &str, requested: i32) -> Vec<i32> {
    let host_only = strip_port_from_spec(spec);
    let is_ioq3_master = host_only.eq_ignore_ascii_case("master.ioquake3.org")
        || host_only.eq_ignore_ascii_case("directory.ioquake3.org");
    if is_ioq3_master {
        if requested == DEFAULT_PROTOCOL {
            return vec![DEFAULT_PROTOCOL, PROTOCOL_IOQ3_VERSION];
        }
        if requested == PROTOCOL_IOQ3_VERSION {
            return vec![PROTOCOL_IOQ3_VERSION, DEFAULT_PROTOCOL];
        }
    }
    vec![requested]
}

fn strip_port_from_spec(spec: &str) -> &str {
    let trimmed = spec.trim();
    if let Some(after_open) = trimmed.strip_prefix('[')
        && let Some((host, _)) = after_open.split_once(']')
    {
        return host;
    }
    match trimmed.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => host,
        _ => trimmed,
    }
}

fn build_master_v4_query(protocol: i32, keywords: &[String]) -> Vec<u8> {
    let mut text = format!("getservers {protocol}");
    for kw in keywords {
        if !kw.is_empty() {
            text.push(' ');
            text.push_str(kw);
        }
    }
    let mut pkt = Vec::with_capacity(OOB_HEADER.len() + text.len());
    pkt.extend_from_slice(&OOB_HEADER);
    pkt.extend_from_slice(text.as_bytes());
    pkt
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MasterV6QueryMode {
    DualStack,
    Ipv6Only,
}

fn build_master_v6_query_with_mode(
    protocol: i32,
    keywords: &[String],
    mode: MasterV6QueryMode,
) -> Vec<u8> {
    let mut text = format!("getserversExt {GAMENAME_FOR_MASTER} {protocol}");
    if mode == MasterV6QueryMode::Ipv6Only
        && !keywords.iter().any(|kw| kw.eq_ignore_ascii_case("ipv6"))
    {
        text.push_str(" ipv6");
    }
    for kw in keywords {
        if !kw.is_empty() {
            text.push(' ');
            text.push_str(kw);
        }
    }
    let mut pkt = Vec::with_capacity(OOB_HEADER.len() + text.len());
    pkt.extend_from_slice(&OOB_HEADER);
    pkt.extend_from_slice(text.as_bytes());
    pkt
}

#[cfg(test)]
fn build_master_v6_query(protocol: i32, keywords: &[String]) -> Vec<u8> {
    build_master_v6_query_with_mode(protocol, keywords, MasterV6QueryMode::DualStack)
}

/// Format a [`SocketAddr`] for server browser display (`a.b.c.d:port` or `[ipv6]:port`).
#[must_use]
pub fn format_browser_addr(addr: SocketAddr) -> String {
    format_socket_addr(addr)
}

/// Parse a numeric IPv4 or IPv6 server/master address (`a.b.c.d`, `a.b.c.d:port`,
/// `::1`, `[::1]`, `[::1]:port`, `[fe80::1%2]:port`) using `default_port` when no
/// explicit port is provided. Rejects port `0`.
#[must_use]
pub fn parse_browser_addr(spec: &str, default_port: u16) -> Option<SocketAddr> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return (sock.port() != 0).then_some(sock);
    }
    if default_port == 0 {
        return None;
    }
    if let Some(bracketed) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let (ip_str, scope_id) = match bracketed.split_once('%') {
            Some((addr, scope)) => (addr, scope.parse::<u32>().ok()?),
            None => (bracketed, 0),
        };
        let v6 = ip_str.parse::<Ipv6Addr>().ok()?;
        return Some(SocketAddr::V6(SocketAddrV6::new(
            v6,
            default_port,
            0,
            scope_id,
        )));
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, default_port));
    }
    None
}

fn parse_master_numeric_addr(spec: &str) -> Option<SocketAddr> {
    parse_browser_addr(spec, MASTER_PORT)
}

fn resolve_host_with_default_port(spec: &str, default_port: u16) -> Vec<SocketAddr> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(sock) = parse_browser_addr(trimmed, default_port) {
        return vec![sock];
    }

    let lookup_str = if trimmed.starts_with('[') {
        if trimmed.contains("]:") {
            trimmed.to_owned()
        } else {
            format!("{trimmed}:{default_port}")
        }
    } else if trimmed
        .rsplit_once(':')
        .is_some_and(|(h, p)| !h.contains(':') && p.parse::<u16>().is_ok())
    {
        trimmed.to_owned()
    } else {
        format!("{trimmed}:{default_port}")
    };

    let Ok(addrs) = lookup_str.to_socket_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for addr in addrs {
        if !out.contains(&addr) {
            out.push(addr);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use ioq3_q3ui::server_browser::{AS_GLOBAL, AS_LOCAL, StatusBufferMode, info_value_for_key};
    use ioq3_q3ui::ui_vm::UiVmHost;
    use ioq3_qcommon::master::{MasterProtocol, encode_getservers_response};
    use ioq3_qcommon::net::{NetAdr, NetAdrType};

    #[test]
    fn master_query_builders_and_protocol_expansion() {
        let q68 = build_master_v4_query(68, &["empty".to_owned(), "full".to_owned()]);
        assert_eq!(
            q68, b"\xff\xff\xff\xffgetservers 68 empty full",
            "IPv4 getservers query wire format matches cl_main.c"
        );
        let qv6 = build_master_v6_query(71, &["ffa".to_owned(), "empty".to_owned()]);
        assert_eq!(
            qv6, b"\xff\xff\xff\xffgetserversExt Quake3Arena 71 ffa empty",
            "IPv6 getserversExt query wire format matches cl_main.c"
        );
        assert_eq!(
            protocols_for_master("master.ioquake3.org", 68),
            vec![68, 71],
            "master.ioquake3.org queries both protocol 68 and 71"
        );
        assert_eq!(
            protocols_for_master("master.ioquake3.org:27950", 71),
            vec![71, 68],
            "master.ioquake3.org with port queries both protocol 71 and 68"
        );
        assert_eq!(
            protocols_for_master("master.quake3arena.com", 68),
            vec![68],
            "other masters query only requested protocol"
        );
    }

    fn spawn_mock_game_server(
        info_fields: &'static str,
        stop: &Arc<AtomicBool>,
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        let sock =
            UdpSocket::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("bind mock server: {e}"));
        let addr = sock
            .local_addr()
            .unwrap_or_else(|e| panic!("mock server local_addr: {e}"));
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap_or_else(|e| panic!("set_read_timeout: {e}"));
        let stop_bg = Arc::clone(stop);
        let handle = thread::spawn(move || {
            let mut buf = [0_u8; 1024];
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((len, from)) = sock.recv_from(&mut buf)
                    && let Some(payload) = buf[..len].strip_prefix(&OOB_HEADER)
                    && let Some(challenge) = payload.strip_prefix(b"getinfo ")
                {
                    let ch = String::from_utf8_lossy(challenge);
                    let resp = format!("infoResponse\n\\challenge\\{ch}{info_fields}");
                    let mut pkt = OOB_HEADER.to_vec();
                    pkt.extend_from_slice(resp.as_bytes());
                    let _ = sock.send_to(&pkt, from);
                }
            }
        });
        (addr, handle)
    }

    fn spawn_mock_master(
        server_addr: SocketAddr,
        stop: &Arc<AtomicBool>,
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        let sock =
            UdpSocket::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("bind mock master: {e}"));
        let addr = sock
            .local_addr()
            .unwrap_or_else(|e| panic!("master local_addr: {e}"));
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap_or_else(|e| panic!("set_read_timeout master: {e}"));
        let net_adr = match server_addr {
            SocketAddr::V4(v4) => NetAdr {
                kind: NetAdrType::Ip,
                ip: v4.ip().octets(),
                port: v4.port().to_be(),
                ..NetAdr::default()
            },
            SocketAddr::V6(_) => panic!("expected IPv4 server_addr"),
        };
        let stop_bg = Arc::clone(stop);
        let handle = thread::spawn(move || {
            let mut buf = [0_u8; 1024];
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((len, from)) = sock.recv_from(&mut buf)
                    && let Some(payload) = buf[..len].strip_prefix(&OOB_HEADER)
                    && payload.starts_with(b"getservers ")
                {
                    let reply = encode_getservers_response(&[net_adr], MasterProtocol::LegacyIpv4);
                    let _ = sock.send_to(&reply, from);
                }
            }
        });
        (addr, handle)
    }

    #[test]
    fn live_localhost_udp_localservers_and_ping_populates_ui_vm_host() {
        let stop = Arc::new(AtomicBool::new(false));
        let (server_addr, bg) = spawn_mock_game_server(
            "\\protocol\\68\\hostname\\^1Q3 Local DM\\mapname\\q3dm17\\clients\\4\\sv_maxclients\\12\\gametype\\0\\pure\\1\\g_needpass\\0",
            &stop,
        );

        let mut host = UiVmHost::new();
        let mut net = ServerBrowserNet::new();
        net.start_local_servers_on_targets(&mut host.server_browser, &[server_addr]);

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && host.server_browser.get_server_count(AS_LOCAL) == 0 {
            let _ = net.poll(&mut host.server_browser, 1000);
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            host.server_browser.get_server_count(AS_LOCAL),
            1,
            "localservers discovered the localhost mock UDP server"
        );
        let discovered_addr = host.server_browser.get_server_address_string(AS_LOCAL, 0);
        assert_eq!(
            discovered_addr,
            server_addr.to_string(),
            "AS_LOCAL address string matches mock server address"
        );

        assert!(
            net.ping_command(&mut host.server_browser, &discovered_addr, 1100),
            "ping command queued"
        );
        assert_eq!(
            host.server_browser.get_ping_queue_count(),
            1,
            "ping queue count is 1 before reply"
        );

        let ping_deadline = Instant::now() + Duration::from_secs(2);
        let mut got_ping = 0;
        while Instant::now() < ping_deadline && got_ping == 0 {
            let _ = net.poll(&mut host.server_browser, 1112);
            let (_, t) = host.server_browser.get_ping(0, 1112, 800);
            if t > 0 {
                got_ping = t;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        stop.store(true, Ordering::Relaxed);
        let _ = bg.join();

        assert!(got_ping >= 1, "ping completed with positive RTT");
        let ping_info = host.server_browser.get_ping_info(0);
        assert_eq!(
            info_value_for_key(&ping_info, "hostname"),
            Some("^1Q3 Local DM"),
            "ping info contains hostname"
        );
        assert_eq!(
            info_value_for_key(&ping_info, "mapname"),
            Some("q3dm17"),
            "ping info contains mapname"
        );
        assert_eq!(
            info_value_for_key(&ping_info, "clients"),
            Some("4"),
            "ping info contains client count"
        );
        assert_eq!(
            host.server_browser.get_server_ping(AS_LOCAL, 0),
            got_ping,
            "AS_LOCAL server table ping updated from ping response"
        );
    }

    #[test]
    fn live_localhost_udp_globalservers_and_ping_round_trip() {
        let stop = Arc::new(AtomicBool::new(false));
        let (game_addr, game_thread) = spawn_mock_game_server(
            "\\protocol\\71\\hostname\\Internet Q3 Server\\mapname\\q3dm6\\clients\\6\\sv_maxclients\\16\\gametype\\3\\pure\\1",
            &stop,
        );
        let (master_addr, master_thread) = spawn_mock_master(game_addr, &stop);

        let mut host = UiVmHost::new();
        let mut net = ServerBrowserNet::new();
        let masters = vec![master_addr.to_string()];
        let _log =
            net.start_global_servers(&mut host.server_browser, "0 68 empty full", &masters, 68);
        assert_eq!(
            host.server_browser.get_server_count(AS_GLOBAL),
            -1,
            "AS_GLOBAL starts at -1 waiting state before master replies"
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && host.server_browser.get_server_count(AS_GLOBAL) <= 0 {
            let _ = net.poll(&mut host.server_browser, 2000);
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            host.server_browser.get_server_count(AS_GLOBAL),
            1,
            "globalservers received 1 server from mock master"
        );
        let global_addr = host.server_browser.get_server_address_string(AS_GLOBAL, 0);
        assert_eq!(
            global_addr,
            game_addr.to_string(),
            "AS_GLOBAL server address matches mock game server"
        );

        assert!(
            net.ping_command(&mut host.server_browser, &global_addr, 2050),
            "ping queued for global server"
        );
        let ping_deadline = Instant::now() + Duration::from_secs(2);
        let mut rtt = 0;
        while Instant::now() < ping_deadline && rtt == 0 {
            let _ = net.poll(&mut host.server_browser, 2075);
            let (_, t) = host.server_browser.get_ping(0, 2075, 800);
            if t > 0 {
                rtt = t;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        stop.store(true, Ordering::Relaxed);
        let _ = master_thread.join();
        let _ = game_thread.join();

        assert!(rtt >= 1, "global server ping succeeded");
        let srv_info = host.server_browser.get_server_info(AS_GLOBAL, 0);
        assert_eq!(
            info_value_for_key(&srv_info, "hostname"),
            Some("Internet Q3 Server"),
            "AS_GLOBAL info populated with hostname"
        );
        assert_eq!(
            info_value_for_key(&srv_info, "mapname"),
            Some("q3dm6"),
            "AS_GLOBAL info populated with mapname"
        );
        assert_eq!(
            info_value_for_key(&srv_info, "clients"),
            Some("6"),
            "AS_GLOBAL info populated with clients"
        );
    }

    #[test]
    fn format_and_parse_ipv4_and_ipv6_browser_addresses() {
        let v4 = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 10), 27960));
        let v6_lo = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 27960, 0, 0));
        let v6_doc = SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 5),
            27965,
            0,
            0,
        ));

        assert_eq!(format_browser_addr(v4), "192.0.2.10:27960");
        assert_eq!(format_browser_addr(v6_lo), "[::1]:27960");
        assert_eq!(format_browser_addr(v6_doc), "[2001:db8::5]:27965");

        assert_eq!(
            parse_browser_addr("192.0.2.10:27960", SERVER_PORT),
            Some(v4)
        );
        assert_eq!(parse_browser_addr("192.0.2.10", SERVER_PORT), Some(v4));
        assert_eq!(parse_browser_addr("[::1]:27960", SERVER_PORT), Some(v6_lo));
        assert_eq!(parse_browser_addr("[::1]", SERVER_PORT), Some(v6_lo));
        assert_eq!(parse_browser_addr("::1", SERVER_PORT), Some(v6_lo));
        assert_eq!(
            parse_browser_addr("[2001:db8::5]:27965", SERVER_PORT),
            Some(v6_doc)
        );
        assert_eq!(
            parse_browser_addr("[::1]", MASTER_PORT),
            Some(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                MASTER_PORT,
                0,
                0
            )))
        );
        assert_eq!(
            parse_browser_addr("::1", MASTER_PORT),
            Some(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                MASTER_PORT,
                0,
                0
            )))
        );
        assert_eq!(parse_browser_addr("[::1]:0", SERVER_PORT), None);
        assert_eq!(parse_browser_addr("127.0.0.1:0", SERVER_PORT), None);
        assert_eq!(parse_browser_addr("", SERVER_PORT), None);

        // Ensure resolve_host_with_default_port respects MASTER_PORT for bare/bracketed IPv6.
        assert_eq!(
            resolve_host_with_default_port("::1", MASTER_PORT),
            vec![SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                MASTER_PORT,
                0,
                0
            ))]
        );
        assert_eq!(
            resolve_host_with_default_port("[::1]", MASTER_PORT),
            vec![SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                MASTER_PORT,
                0,
                0
            ))]
        );
        assert_eq!(
            resolve_host_with_default_port("[::1]:27955", MASTER_PORT),
            vec![SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                27955,
                0,
                0
            ))]
        );

        let v6_only_query = build_master_v6_query_with_mode(
            71,
            &["empty".to_owned(), "full".to_owned()],
            MasterV6QueryMode::Ipv6Only,
        );
        assert_eq!(
            v6_only_query, b"\xff\xff\xff\xffgetserversExt Quake3Arena 71 ipv6 empty full",
            "IPv6-only getserversExt query includes ipv6 keyword matching cl_main.c"
        );
    }

    #[test]
    fn getservers_ext_response_parses_mixed_ipv4_and_ipv6_entries() {
        // Authentic ioquake3 `CL_ServersResponsePacket` wire encoding:
        // `\` + 4-byte IPv4 + 2-byte BE port, `/` + 16-byte IPv6 + 2-byte BE port, `\EOT\0\0\0`.
        let v4_ip = [203_u8, 0, 113, 42];
        let v4_port = 27960_u16;
        let v6_ip = Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 5).octets();
        let v6_port = 27965_u16;

        let mut packet = Vec::new();
        packet.extend_from_slice(&OOB_HEADER);
        packet.extend_from_slice(b"getserversExtResponse");
        packet.push(b'\\');
        packet.extend_from_slice(&v4_ip);
        packet.extend_from_slice(&v4_port.to_be_bytes());
        packet.push(b'/');
        packet.extend_from_slice(&v6_ip);
        packet.extend_from_slice(&v6_port.to_be_bytes());
        packet.extend_from_slice(b"\\EOT\0\0\0");

        let mut state = ServerBrowserState::new();
        state.begin_global_scan();
        let mut summary = BrowserPollSummary::default();
        let master_from = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, MASTER_PORT, 0, 0));
        dispatch_incoming_packet(&packet, master_from, &mut state, 1_000, &mut summary);

        assert_eq!(summary.master_servers_added, 2);
        assert_eq!(state.get_server_count(AS_GLOBAL), 2);
        assert_eq!(
            state.get_server_address_string(AS_GLOBAL, 0),
            "203.0.113.42:27960"
        );
        assert_eq!(
            state.get_server_address_string(AS_GLOBAL, 1),
            "[2001:db8::5]:27965"
        );
        assert_eq!(
            info_value_for_key(&state.get_server_info(AS_GLOBAL, 0), "nettype"),
            Some("1")
        );
        assert_eq!(
            info_value_for_key(&state.get_server_info(AS_GLOBAL, 1), "nettype"),
            Some("2")
        );
    }

    fn spawn_mock_ipv6_game_server(
        info_fields: &'static str,
        status_players: &'static str,
        stop: &Arc<AtomicBool>,
    ) -> Option<(SocketAddr, thread::JoinHandle<()>)> {
        let sock = UdpSocket::bind(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::LOCALHOST,
            0,
            0,
            0,
        )))
        .ok()?;
        let addr = sock
            .local_addr()
            .unwrap_or_else(|e| panic!("IPv6 game server local_addr: {e}"));
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap_or_else(|e| panic!("IPv6 set_read_timeout: {e}"));
        let stop_bg = Arc::clone(stop);
        let handle = thread::spawn(move || {
            let mut buf = [0_u8; 1024];
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((len, from)) = sock.recv_from(&mut buf)
                    && let Some(payload) = buf[..len].strip_prefix(&OOB_HEADER)
                {
                    if let Some(challenge) = payload.strip_prefix(b"getinfo ") {
                        let ch = String::from_utf8_lossy(challenge);
                        let resp = format!("infoResponse\n\\challenge\\{ch}{info_fields}");
                        let mut pkt = OOB_HEADER.to_vec();
                        pkt.extend_from_slice(resp.as_bytes());
                        let _ = sock.send_to(&pkt, from);
                    } else if payload.starts_with(b"getstatus") {
                        let resp = format!("statusResponse\n{info_fields}\n{status_players}");
                        let mut pkt = OOB_HEADER.to_vec();
                        pkt.extend_from_slice(resp.as_bytes());
                        let _ = sock.send_to(&pkt, from);
                    }
                }
            }
        });
        Some((addr, handle))
    }

    fn socket_addr_to_master_net_adr(addr: SocketAddr) -> NetAdr {
        match addr {
            SocketAddr::V4(v4) => NetAdr {
                kind: NetAdrType::Ip,
                ip: v4.ip().octets(),
                port: v4.port().to_be(),
                ..NetAdr::default()
            },
            SocketAddr::V6(v6) => NetAdr {
                kind: NetAdrType::Ip6,
                ip6: v6.ip().octets(),
                port: v6.port().to_be(),
                ..NetAdr::default()
            },
        }
    }

    fn spawn_mock_ipv6_ext_master(
        servers: Vec<SocketAddr>,
        stop: &Arc<AtomicBool>,
    ) -> Option<(SocketAddr, thread::JoinHandle<()>)> {
        let sock = UdpSocket::bind(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::LOCALHOST,
            0,
            0,
            0,
        )))
        .ok()?;
        let addr = sock
            .local_addr()
            .unwrap_or_else(|e| panic!("IPv6 master local_addr: {e}"));
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap_or_else(|e| panic!("IPv6 master read timeout: {e}"));
        let net_adrs: Vec<NetAdr> = servers
            .into_iter()
            .map(socket_addr_to_master_net_adr)
            .collect();
        let stop_bg = Arc::clone(stop);
        let handle = thread::spawn(move || {
            let mut buf = [0_u8; 1024];
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((len, from)) = sock.recv_from(&mut buf)
                    && let Some(payload) = buf[..len].strip_prefix(&OOB_HEADER)
                    && payload.starts_with(b"getserversExt ")
                {
                    let reply =
                        encode_getservers_response(&net_adrs, MasterProtocol::ExtendedIpv4AndIpv6);
                    let _ = sock.send_to(&reply, from);
                }
            }
        });
        Some((addr, handle))
    }

    #[test]
    fn live_ipv6_loopback_globalservers_ext_getinfo_and_getstatus() {
        let stop = Arc::new(AtomicBool::new(false));
        let Some((v6_game_addr, v6_game_thread)) = spawn_mock_ipv6_game_server(
            "\\protocol\\71\\hostname\\^5IPv6 Arena\\mapname\\q3dm17\\clients\\2\\sv_maxclients\\12\\gametype\\0\\pure\\1",
            "15 24 \"Sarge\"\n",
            &stop,
        ) else {
            return;
        };
        let (v4_game_addr, v4_game_thread) = spawn_mock_game_server(
            "\\protocol\\68\\hostname\\IPv4 Arena\\mapname\\q3dm1\\clients\\1\\sv_maxclients\\8\\gametype\\0\\pure\\1",
            &stop,
        );
        let Some((master_addr, master_thread)) =
            spawn_mock_ipv6_ext_master(vec![v4_game_addr, v6_game_addr], &stop)
        else {
            stop.store(true, Ordering::Relaxed);
            let _ = v6_game_thread.join();
            let _ = v4_game_thread.join();
            return;
        };

        let mut host = UiVmHost::new();
        let mut net = ServerBrowserNet::new();
        let masters = vec![format_browser_addr(master_addr)];
        let _log =
            net.start_global_servers(&mut host.server_browser, "0 71 empty full", &masters, 71);

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && host.server_browser.get_server_count(AS_GLOBAL) < 2 {
            let _ = net.poll(&mut host.server_browser, 3_000);
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(host.server_browser.get_server_count(AS_GLOBAL), 2);
        assert_eq!(
            host.server_browser.get_server_address_string(AS_GLOBAL, 0),
            format_browser_addr(v4_game_addr)
        );
        let v6_addr_str = host.server_browser.get_server_address_string(AS_GLOBAL, 1);
        assert_eq!(v6_addr_str, format_browser_addr(v6_game_addr));

        // Probe IPv6 server via `getinfo` (`ping_command`) over IPv6 socket.
        assert!(net.ping_command(&mut host.server_browser, &v6_addr_str, 3_050));
        let ping_deadline = Instant::now() + Duration::from_secs(2);
        let mut rtt = 0;
        while Instant::now() < ping_deadline && rtt == 0 {
            let _ = net.poll(&mut host.server_browser, 3_070);
            let (_, t) = host.server_browser.get_ping(0, 3_070, 800);
            if t > 0 {
                rtt = t;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(rtt >= 1, "IPv6 server getinfo ping succeeded");
        let v6_info = host.server_browser.get_server_info(AS_GLOBAL, 1);
        assert_eq!(
            info_value_for_key(&v6_info, "hostname"),
            Some("^5IPv6 Arena")
        );
        assert_eq!(info_value_for_key(&v6_info, "nettype"), Some("2"));

        // Probe IPv6 server via `getstatus` (`server_status`) over IPv6 socket.
        let (ready_before, _) = host.server_browser.server_status(
            Some(&v6_addr_str),
            StatusBufferMode::WriteStatus,
            3_100,
        );
        assert!(!ready_before);
        let status_deadline = Instant::now() + Duration::from_secs(2);
        let mut status_text = String::new();
        while Instant::now() < status_deadline {
            let _ = net.poll(&mut host.server_browser, 3_120);
            let (ready, body) = host.server_browser.server_status(
                Some(&v6_addr_str),
                StatusBufferMode::WriteStatus,
                3_120,
            );
            if ready {
                status_text = body;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        stop.store(true, Ordering::Relaxed);
        let _ = master_thread.join();
        let _ = v6_game_thread.join();
        let _ = v4_game_thread.join();

        assert_eq!(
            info_value_for_key(&status_text, "mapname"),
            Some("q3dm17"),
            "IPv6 getstatus populated mapname: {status_text}"
        );
        assert!(
            status_text.contains("Sarge"),
            "IPv6 getstatus included player row: {status_text}"
        );
    }

    #[test]
    fn live_ipv6_loopback_localservers_discovery() {
        let stop = Arc::new(AtomicBool::new(false));
        let Some((v6_game_addr, bg)) = spawn_mock_ipv6_game_server(
            "\\protocol\\71\\hostname\\^6LAN IPv6 Server\\mapname\\q3dm7\\clients\\3\\sv_maxclients\\10\\gametype\\0\\pure\\1",
            "",
            &stop,
        ) else {
            return;
        };

        let mut host = UiVmHost::new();
        let mut net = ServerBrowserNet::new();
        net.start_local_servers_on_targets(&mut host.server_browser, &[v6_game_addr]);

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && host.server_browser.get_server_count(AS_LOCAL) == 0 {
            let _ = net.poll(&mut host.server_browser, 4_000);
            thread::sleep(Duration::from_millis(5));
        }

        stop.store(true, Ordering::Relaxed);
        let _ = bg.join();

        assert_eq!(host.server_browser.get_server_count(AS_LOCAL), 1);
        assert_eq!(
            host.server_browser.get_server_address_string(AS_LOCAL, 0),
            format_browser_addr(v6_game_addr)
        );
        let local_info = host.server_browser.get_server_info(AS_LOCAL, 0);
        assert_eq!(
            info_value_for_key(&local_info, "hostname"),
            Some("^6LAN IPv6 Server")
        );
        assert_eq!(info_value_for_key(&local_info, "nettype"), Some("2"));
    }
}
