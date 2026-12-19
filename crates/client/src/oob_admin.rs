//! Non-blocking out-of-band (OOB) UDP client admin commands (`/rcon` and
//! `/serverstatus`).
//!
//! Mirrors authentic ioquake3 `code/client/cl_main.c` (`CL_Rcon_f`,
//! `CL_ServerStatus_f`, `CL_ServerStatusResponse`, and the `print` /
//! `statusResponse` branches of `CL_ConnectionlessPacket`) without blocking
//! the client frame loop.

use std::fmt::Write as _;
use std::io;
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, ToSocketAddrs, UdpSocket,
};

use ioq3_qcommon::master::{OOB_HEADER, SERVER_PORT, parse_status_response};
use ioq3_qcommon::net::MAX_MSGLEN;

/// Default Quake III Arena server UDP port (`PORT_SERVER`).
pub(crate) const DEFAULT_SERVER_PORT: u16 = SERVER_PORT;

/// Timeout in milliseconds before an unanswered `serverstatus` probe expires.
pub(crate) const SERVER_STATUS_TIMEOUT_MS: i32 = 2_500;

/// Authentic error printed when issuing `/rcon` with an empty `rconPassword` cvar.
pub(crate) const EMPTY_RCON_PASSWORD_MSG: &str =
    "You must set 'rconpassword' before issuing an rcon command.\n";

/// Authentic error printed when issuing `/rcon` while disconnected with an empty `rconAddress`.
pub(crate) const MISSING_RCON_TARGET_MSG: &str =
    "You must either be connected, or set the 'rconAddress' cvar to issue rcon commands.\n";

/// Usage string for `/serverstatus` matching `CL_ServerStatus_f`.
pub(crate) const SERVER_STATUS_USAGE_MSG: &str = "usage: serverstatus [-4|-6] <host[:port]>\n";

/// Maximum OOB `rcon` packet length (`MAX_RCON_MESSAGE` in `code/qcommon/qcommon.h`).
const MAX_RCON_MESSAGE: usize = 1024;

/// Maximum concurrent in-flight `serverstatus` requests (`MAX_SERVERSTATUSREQUESTS`).
const MAX_PENDING_STATUS_QUERIES: usize = 16;

/// Maximum incoming UDP datagrams drained per socket on each frame poll.
const MAX_RECV_PER_POLL: usize = 64;

/// Address family filter accepted by `/serverstatus [-4|-6] <host[:port]>`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum AddressFamily {
    #[default]
    Any,
    Ipv4,
    Ipv6,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PendingStatusQuery {
    target: SocketAddr,
    sent_ms: i32,
}

/// Non-blocking OOB UDP admin client for `/rcon` and `/serverstatus`.
///
/// Sockets are lazily bound on first send (separate IPv4 and IPv6 ephemeral
/// sockets) so idle clients consume zero file descriptors while supporting
/// both IPv4 and IPv6 remote servers.
#[derive(Debug, Default)]
pub(crate) struct OobAdminClient {
    sock_v4: Option<UdpSocket>,
    sock_v6: Option<UdpSocket>,
    recv_buf: Vec<u8>,
    last_rcon_addr: Option<SocketAddr>,
    pending_status: Vec<PendingStatusQuery>,
}

impl OobAdminClient {
    /// Create a new lazy-bound non-blocking OOB admin client.
    pub(crate) const fn new() -> Self {
        Self {
            sock_v4: None,
            sock_v6: None,
            recv_buf: Vec::new(),
            last_rcon_addr: None,
            pending_status: Vec::new(),
        }
    }

    /// Send an OOB `\xff\xff\xff\xffrcon <password> <command>\n` datagram to
    /// `target_addr` (`CL_Rcon_f`).
    ///
    /// Rejects empty passwords with [`EMPTY_RCON_PASSWORD_MSG`].
    pub(crate) fn send_rcon(
        &mut self,
        target_addr: SocketAddr,
        password: &str,
        command: &str,
    ) -> Result<(), String> {
        if password.is_empty() {
            return Err(EMPTY_RCON_PASSWORD_MSG.to_owned());
        }
        let packet = build_rcon_oob_packet(password, command);
        let sock = self.ensure_socket_for(target_addr)?;
        sock.send_to(&packet, target_addr)
            .map_err(|err| format!("rcon send failed ({target_addr}): {err}\n"))?;
        self.last_rcon_addr = Some(target_addr);
        Ok(())
    }

    /// Send an OOB `\xff\xff\xff\xffgetstatus\n` datagram to `target_addr`
    /// (`CL_ServerStatus_f`) and track its 2.5 s response timeout.
    pub(crate) fn send_serverstatus(
        &mut self,
        target_addr: SocketAddr,
        now_ms: i32,
    ) -> Result<(), String> {
        let packet = build_getstatus_oob_packet();
        let sock = self.ensure_socket_for(target_addr)?;
        sock.send_to(&packet, target_addr)
            .map_err(|err| format!("serverstatus send failed ({target_addr}): {err}\n"))?;

        if let Some(existing) = self
            .pending_status
            .iter_mut()
            .find(|entry| addrs_match(entry.target, target_addr))
        {
            existing.sent_ms = now_ms;
        } else {
            if self.pending_status.len() >= MAX_PENDING_STATUS_QUERIES {
                self.pending_status.remove(0);
            }
            self.pending_status.push(PendingStatusQuery {
                target: target_addr,
                sent_ms: now_ms,
            });
        }
        Ok(())
    }

    /// Drain incoming OOB `print` and `statusResponse` replies and expire any
    /// timed-out `serverstatus` queries, returning formatted console output strings.
    pub(crate) fn poll(&mut self, now_ms: i32) -> Vec<String> {
        let mut output = Vec::new();
        if self.sock_v4.is_none() && self.sock_v6.is_none() {
            self.expire_timed_out_queries(now_ms, &mut output);
            return output;
        }
        if self.recv_buf.len() < MAX_MSGLEN {
            self.recv_buf.resize(MAX_MSGLEN, 0);
        }

        if let Some(sock) = self.sock_v4.as_ref() {
            drain_socket(
                sock,
                &mut self.recv_buf,
                self.last_rcon_addr,
                &mut self.pending_status,
                &mut output,
            );
        }
        if let Some(sock) = self.sock_v6.as_ref() {
            drain_socket(
                sock,
                &mut self.recv_buf,
                self.last_rcon_addr,
                &mut self.pending_status,
                &mut output,
            );
        }

        self.expire_timed_out_queries(now_ms, &mut output);
        output
    }

    fn ensure_socket_for(&mut self, target: SocketAddr) -> Result<&UdpSocket, String> {
        if self.recv_buf.len() < MAX_MSGLEN {
            self.recv_buf.resize(MAX_MSGLEN, 0);
        }
        match target {
            SocketAddr::V4(_) => {
                if self.sock_v4.is_none() {
                    let sock = bind_nonblocking_udp(SocketAddr::V4(SocketAddrV4::new(
                        Ipv4Addr::UNSPECIFIED,
                        0,
                    )))
                    .map_err(|err| format!("failed to bind IPv4 UDP socket: {err}\n"))?;
                    self.sock_v4 = Some(sock);
                }
                self.sock_v4
                    .as_ref()
                    .ok_or_else(|| "IPv4 UDP socket unavailable\n".to_owned())
            }
            SocketAddr::V6(_) => {
                if self.sock_v6.is_none() {
                    let sock = bind_nonblocking_udp(SocketAddr::V6(SocketAddrV6::new(
                        Ipv6Addr::UNSPECIFIED,
                        0,
                        0,
                        0,
                    )))
                    .map_err(|err| format!("failed to bind IPv6 UDP socket: {err}\n"))?;
                    self.sock_v6 = Some(sock);
                }
                self.sock_v6
                    .as_ref()
                    .ok_or_else(|| "IPv6 UDP socket unavailable\n".to_owned())
            }
        }
    }

    fn expire_timed_out_queries(&mut self, now_ms: i32, output: &mut Vec<String>) {
        let mut idx = 0_usize;
        while idx < self.pending_status.len() {
            let entry = self.pending_status[idx];
            if now_ms.wrapping_sub(entry.sent_ms) >= SERVER_STATUS_TIMEOUT_MS {
                self.pending_status.remove(idx);
                output.push(format!(
                    "Server status request timed out ({}).\n",
                    entry.target
                ));
            } else {
                idx += 1;
            }
        }
    }

    #[cfg(test)]
    fn has_bound_socket(&self) -> bool {
        self.sock_v4.is_some() || self.sock_v6.is_some()
    }
}

fn bind_nonblocking_udp(bind_addr: SocketAddr) -> io::Result<UdpSocket> {
    let sock = UdpSocket::bind(bind_addr)?;
    sock.set_nonblocking(true)?;
    Ok(sock)
}

fn drain_socket(
    sock: &UdpSocket,
    recv_buf: &mut [u8],
    last_rcon_addr: Option<SocketAddr>,
    pending_status: &mut Vec<PendingStatusQuery>,
    output: &mut Vec<String>,
) {
    for _ in 0..MAX_RECV_PER_POLL {
        match sock.recv_from(recv_buf) {
            Ok((len, from)) => {
                handle_incoming_packet(
                    from,
                    &recv_buf[..len],
                    last_rcon_addr,
                    pending_status,
                    output,
                );
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                break;
            }
            Err(_) => break,
        }
    }
}

fn handle_incoming_packet(
    from: SocketAddr,
    packet: &[u8],
    last_rcon_addr: Option<SocketAddr>,
    pending_status: &mut Vec<PendingStatusQuery>,
    output: &mut Vec<String>,
) {
    let Some(header) = oob_command_header(packet) else {
        return;
    };

    if header.eq_ignore_ascii_case(b"print") {
        if last_rcon_addr.is_some_and(|expected| addrs_match(expected, from))
            && let Some(text) = decode_print_response(packet)
        {
            output.push(text);
        }
    } else if header.eq_ignore_ascii_case(b"statusResponse")
        && let Some(pos) = pending_status
            .iter()
            .position(|entry| addrs_match(entry.target, from))
    {
        pending_status.remove(pos);
        if let Some(formatted) = format_server_status_response(packet) {
            output.push(formatted);
        }
    }
}

fn oob_command_header(packet: &[u8]) -> Option<&[u8]> {
    let body = strip_oob_and_nul(packet)?;
    let line = match body.iter().position(|&b| b == b'\n') {
        Some(pos) => &body[..pos],
        None => body,
    };
    Some(line.strip_suffix(b"\r").unwrap_or(line))
}

fn strip_oob_and_nul(packet: &[u8]) -> Option<&[u8]> {
    let after_header = packet.strip_prefix(&OOB_HEADER)?;
    let nul_pos = after_header
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(after_header.len());
    Some(&after_header[..nul_pos])
}

/// Build an out-of-band `\xff\xff\xff\xffrcon <password> <command>\n` datagram.
pub(crate) fn build_rcon_oob_packet(password: &str, command: &str) -> Vec<u8> {
    let mut body = format!("rcon {password} {command}");
    let max_body = MAX_RCON_MESSAGE.saturating_sub(OOB_HEADER.len() + 2);
    if body.len() > max_body {
        let cut = body.floor_char_boundary(max_body);
        body.truncate(cut);
    }
    let mut packet = Vec::with_capacity(OOB_HEADER.len() + body.len() + 1);
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(body.as_bytes());
    packet.push(b'\n');
    packet
}

/// Build an out-of-band `\xff\xff\xff\xffgetstatus\n` datagram.
pub(crate) fn build_getstatus_oob_packet() -> Vec<u8> {
    let mut packet = Vec::with_capacity(OOB_HEADER.len() + "getstatus\n".len());
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(b"getstatus\n");
    packet
}

/// Decode an OOB `\xff\xff\xff\xffprint\n<text>` response packet.
pub(crate) fn decode_print_response(packet: &[u8]) -> Option<String> {
    let body = strip_oob_and_nul(packet)?;
    let nl_pos = body.iter().position(|&b| b == b'\n')?;
    let header = body[..nl_pos]
        .strip_suffix(b"\r")
        .unwrap_or(&body[..nl_pos]);
    if !header.eq_ignore_ascii_case(b"print") {
        return None;
    }
    let raw_text = &body[nl_pos + 1..];
    if raw_text.is_empty() {
        return None;
    }
    let mut text = String::from_utf8_lossy(raw_text).replace("\r\n", "\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Some(text)
}

/// Parse an OOB `\xff\xff\xff\xffstatusResponse\n<infostring>\n<players...>`
/// datagram and format it into authentic `CL_ServerStatusResponse` console tables.
pub(crate) fn format_server_status_response(packet: &[u8]) -> Option<String> {
    if !packet.starts_with(&OOB_HEADER) {
        return None;
    }
    let status = parse_status_response(packet)?;

    let mut out = String::from("Server settings:\n");
    for (key, value) in &status.info {
        if key.len() < 24 {
            let _ = writeln!(out, "{key:<24}{value}");
        } else {
            let _ = writeln!(out, "{key} {value}");
        }
    }

    out.push_str("\nPlayers:\n");
    out.push_str("num: score: ping: name:\n");
    for (idx, player) in status.players.iter().enumerate() {
        let _ = writeln!(
            out,
            "{idx:<2}   {:<3}    {:<3}   \"{}\"",
            player.score, player.ping, player.name
        );
    }
    Some(out)
}

/// Parse optional `[-4|-6]` family flag and `<host[:port]>` target for `/serverstatus`.
///
/// Returns `Ok(None)` when `rest` is empty (caller should fall back to the
/// currently connected server).
pub(crate) fn parse_serverstatus_args(rest: &str) -> Result<Option<(AddressFamily, &str)>, String> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let mut parts = trimmed.split_whitespace();
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    let extra = parts.next();

    if extra.is_some() {
        return Err(SERVER_STATUS_USAGE_MSG.to_owned());
    }

    match (first, second) {
        ("-4", Some(host)) => Ok(Some((AddressFamily::Ipv4, strip_quotes(host)))),
        ("-6", Some(host)) => Ok(Some((AddressFamily::Ipv6, strip_quotes(host)))),
        ("-4" | "-6", None) | (_, Some(_)) => Err(SERVER_STATUS_USAGE_MSG.to_owned()),
        (host, None) => {
            let unquoted = strip_quotes(host);
            if unquoted.is_empty() {
                Ok(None)
            } else {
                Ok(Some((AddressFamily::Any, unquoted)))
            }
        }
    }
}

/// Resolve a `host[:port]` string (IPv4, IPv6, bracketed IPv6, or DNS hostname)
/// applying `default_port` when no port is explicitly given.
pub(crate) fn resolve_host_addr(
    spec: &str,
    family: AddressFamily,
    default_port: u16,
) -> Result<SocketAddr, String> {
    let trimmed = strip_quotes(spec.trim());
    if trimmed.is_empty() {
        return Err("Empty server address.\n".to_owned());
    }

    // 1. Direct SocketAddr (`127.0.0.1:27960`, `[::1]:27960`).
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return verify_family(sock, family, trimmed);
    }

    // 2. Bare IpAddr (`127.0.0.1`, `::1`).
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return verify_family(SocketAddr::new(ip, default_port), family, trimmed);
    }

    // 3. Bracketed IPv6 without port (`[::1]`).
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && let Ok(v6) = inner.parse::<Ipv6Addr>()
    {
        return verify_family(
            SocketAddr::V6(SocketAddrV6::new(v6, default_port, 0, 0)),
            family,
            trimmed,
        );
    }

    // 4. Hostname with or without explicit `:port`.
    let lookup = if trimmed.starts_with('[') {
        if trimmed.contains("]:") {
            trimmed.to_owned()
        } else {
            format!("{trimmed}:{default_port}")
        }
    } else if trimmed
        .rsplit_once(':')
        .is_some_and(|(host, port)| !host.contains(':') && port.parse::<u16>().is_ok())
    {
        trimmed.to_owned()
    } else {
        format!("{trimmed}:{default_port}")
    };

    let resolved: Vec<SocketAddr> = lookup
        .to_socket_addrs()
        .map_err(|err| format!("Couldn't resolve server address \"{trimmed}\": {err}\n"))?
        .collect();

    pick_addr_for_family(&resolved, family)
        .ok_or_else(|| format!("Couldn't resolve server address \"{trimmed}\".\n"))
}

fn strip_quotes(input: &str) -> &str {
    input.trim_matches('"').trim()
}

fn verify_family(
    addr: SocketAddr,
    family: AddressFamily,
    spec: &str,
) -> Result<SocketAddr, String> {
    let ok = match family {
        AddressFamily::Any => true,
        AddressFamily::Ipv4 => addr.is_ipv4(),
        AddressFamily::Ipv6 => addr.is_ipv6(),
    };
    if ok {
        Ok(addr)
    } else {
        Err(format!(
            "Address \"{spec}\" does not match requested IP family.\n"
        ))
    }
}

fn pick_addr_for_family(addrs: &[SocketAddr], family: AddressFamily) -> Option<SocketAddr> {
    match family {
        AddressFamily::Any => addrs
            .iter()
            .copied()
            .find(SocketAddr::is_ipv4)
            .or_else(|| addrs.first().copied()),
        AddressFamily::Ipv4 => addrs.iter().copied().find(SocketAddr::is_ipv4),
        AddressFamily::Ipv6 => addrs.iter().copied().find(SocketAddr::is_ipv6),
    }
}

fn addrs_match(expected: SocketAddr, actual: SocketAddr) -> bool {
    if expected == actual {
        return true;
    }
    if expected.port() != actual.port() {
        return false;
    }
    match (expected.ip(), actual.ip()) {
        (IpAddr::V4(a), IpAddr::V6(b)) | (IpAddr::V6(b), IpAddr::V4(a)) => {
            b.to_ipv4_mapped() == Some(a)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use ioq3_qcommon::master::OOB_HEADER;
    use ioq3_server::sv_loopback::CheatPolicy;

    use crate::console::ConsoleState;
    use crate::listen_server::{ListenServer, ListenServerConfig};

    use super::{
        AddressFamily, DEFAULT_SERVER_PORT, EMPTY_RCON_PASSWORD_MSG, MAX_RCON_MESSAGE,
        OobAdminClient, SERVER_STATUS_TIMEOUT_MS, build_getstatus_oob_packet,
        build_rcon_oob_packet, decode_print_response, format_server_status_response,
        parse_serverstatus_args, resolve_host_addr,
    };

    fn wait_for_poll_output(client: &mut OobAdminClient, now_ms: i32) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let out = client.poll(now_ms);
            if !out.is_empty() {
                return out;
            }
            thread::sleep(Duration::from_millis(5));
        }
        Vec::new()
    }

    #[test]
    fn rcon_packet_wire_format_and_truncation() {
        let pkt = build_rcon_oob_packet("secret123", "say \"hello arena\"");
        assert_eq!(
            pkt, b"\xff\xff\xff\xffrcon secret123 say \"hello arena\"\n",
            "rcon OOB packet must match \\xff\\xff\\xff\\xffrcon <password> <command>\\n"
        );

        let huge_cmd = "x".repeat(2048);
        let truncated = build_rcon_oob_packet("pw", &huge_cmd);
        assert!(
            truncated.len() < MAX_RCON_MESSAGE,
            "oversized rcon packet must stay below MAX_RCON_MESSAGE"
        );
        assert!(
            truncated.starts_with(b"\xff\xff\xff\xffrcon pw "),
            "truncated rcon packet must keep OOB header and password"
        );
        assert_eq!(
            truncated.last().copied(),
            Some(b'\n'),
            "truncated rcon packet must still end with newline"
        );

        assert_eq!(
            build_getstatus_oob_packet(),
            b"\xff\xff\xff\xffgetstatus\n",
            "getstatus OOB packet must match \\xff\\xff\\xff\\xffgetstatus\\n"
        );
    }

    #[test]
    fn send_rcon_rejects_empty_password_without_binding_socket() {
        let mut client = OobAdminClient::new();
        let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, DEFAULT_SERVER_PORT));
        let Err(err) = client.send_rcon(target, "", "status") else {
            panic!("empty rconPassword must be rejected");
        };
        assert_eq!(
            err, EMPTY_RCON_PASSWORD_MSG,
            "empty password error must match authentic CL_Rcon_f message"
        );
        assert!(
            !client.has_bound_socket(),
            "rejected send_rcon must keep UDP sockets lazily unbound"
        );
    }

    #[test]
    fn decode_print_response_handles_valid_nul_terminated_and_invalid_packets() {
        let valid = b"\xff\xff\xff\xffprint\nmap: q3dm17\r\nplayers: 2\0trailing garbage";
        assert_eq!(
            decode_print_response(valid).as_deref(),
            Some("map: q3dm17\nplayers: 2\n"),
            "print OOB packet must decode text up to NUL and normalize CRLF"
        );

        let no_nl = b"\xff\xff\xff\xffPRINT\nBad rconpassword.";
        assert_eq!(
            decode_print_response(no_nl).as_deref(),
            Some("Bad rconpassword.\n"),
            "print header must match case-insensitively and terminate output with newline"
        );

        assert_eq!(
            decode_print_response(b"\xff\xff\xff\xffprint\n"),
            None,
            "empty print body must produce None"
        );
        assert_eq!(
            decode_print_response(b"print\nmissing header\n"),
            None,
            "packet without 0xffffffff OOB header must be rejected"
        );
        assert_eq!(
            decode_print_response(b"\xff\xff\xff\xffstatusResponse\n\\mapname\\q3dm17\n"),
            None,
            "non-print OOB packet must not decode as print"
        );
    }

    #[test]
    fn format_server_status_response_matches_cl_serverstatusresponse_layout() {
        let raw = concat!(
            "statusResponse\n",
            "\\sv_hostname\\Arena Test\\mapname\\q3dm17\\g_gametype\\0\\sv_maxclients\\16\n",
            "15 24 \"Sarge\"\n",
            "-2 110 \"^1Visor\"\n",
        );
        let mut pkt = OOB_HEADER.to_vec();
        pkt.extend_from_slice(raw.as_bytes());

        let formatted = format_server_status_response(&pkt)
            .unwrap_or_else(|| panic!("expected valid statusResponse formatting"));
        let expected = concat!(
            "Server settings:\n",
            "sv_hostname             Arena Test\n",
            "mapname                 q3dm17\n",
            "g_gametype              0\n",
            "sv_maxclients           16\n",
            "\n",
            "Players:\n",
            "num: score: ping: name:\n",
            "0    15     24    \"Sarge\"\n",
            "1    -2     110   \"^1Visor\"\n",
        );
        assert_eq!(
            formatted, expected,
            "statusResponse table must match authentic CL_ServerStatusResponse columns"
        );
    }

    #[test]
    fn resolve_host_addr_and_serverstatus_arg_parsing() {
        assert_eq!(
            resolve_host_addr("127.0.0.1", AddressFamily::Any, DEFAULT_SERVER_PORT),
            Ok(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::LOCALHOST,
                27960
            ))),
            "IPv4 without port must default to 27960"
        );
        assert_eq!(
            resolve_host_addr("127.0.0.1:27965", AddressFamily::Ipv4, DEFAULT_SERVER_PORT),
            Ok(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::LOCALHOST,
                27965
            ))),
            "IPv4 with explicit port must preserve port"
        );
        assert_eq!(
            resolve_host_addr("::1", AddressFamily::Ipv6, DEFAULT_SERVER_PORT),
            Ok("[::1]:27960"
                .parse()
                .unwrap_or_else(|e| panic!("parse v6 addr: {e}"))),
            "bare IPv6 address must default to 27960"
        );
        assert_eq!(
            resolve_host_addr("\"[::1]:27970\"", AddressFamily::Any, DEFAULT_SERVER_PORT),
            Ok("[::1]:27970"
                .parse()
                .unwrap_or_else(|e| panic!("parse bracketed v6 addr: {e}"))),
            "quoted bracketed IPv6 address must preserve port"
        );
        assert!(
            resolve_host_addr("127.0.0.1", AddressFamily::Ipv6, DEFAULT_SERVER_PORT).is_err(),
            "-6 must reject IPv4 literal"
        );

        assert_eq!(
            parse_serverstatus_args(""),
            Ok(None),
            "empty serverstatus args must signal connected-server fallback"
        );
        assert_eq!(
            parse_serverstatus_args("-4 127.0.0.1:27961"),
            Ok(Some((AddressFamily::Ipv4, "127.0.0.1:27961"))),
            "-4 flag must select IPv4 family"
        );
        assert_eq!(
            parse_serverstatus_args("-6 [::1]:27962"),
            Ok(Some((AddressFamily::Ipv6, "[::1]:27962"))),
            "-6 flag must select IPv6 family"
        );
        assert!(
            parse_serverstatus_args("-4").is_err(),
            "bare -4 without host must return usage error"
        );
    }

    #[test]
    fn rcon_live_loopback_udp_roundtrip_and_spoof_rejection() {
        let server =
            UdpSocket::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("bind mock rcon server: {e}"));
        let server_addr = server
            .local_addr()
            .unwrap_or_else(|e| panic!("mock rcon local_addr: {e}"));
        server
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap_or_else(|e| panic!("set_read_timeout: {e}"));

        let spoofer =
            UdpSocket::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("bind spoof socket: {e}"));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let mut buf = [0_u8; 1024];
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((len, from)) = server.recv_from(&mut buf) {
                    assert_eq!(
                        &buf[..len],
                        b"\xff\xff\xff\xffrcon topsecret status\n",
                        "mock server must receive exact OOB rcon datagram"
                    );
                    let mut spoof_pkt = OOB_HEADER.to_vec();
                    spoof_pkt.extend_from_slice(b"print\nSPOOFED_REPLY\n");
                    let _ = spoofer.send_to(&spoof_pkt, from);

                    let mut reply = OOB_HEADER.to_vec();
                    reply.extend_from_slice(b"print\nmap: q3dm17\nnum score ping name\n");
                    let _ = server.send_to(&reply, from);
                    break;
                }
            }
        });

        let mut client = OobAdminClient::new();
        client
            .send_rcon(server_addr, "topsecret", "status")
            .unwrap_or_else(|e| panic!("send_rcon failed: {e}"));

        let replies = wait_for_poll_output(&mut client, 1_000);
        stop.store(true, Ordering::Relaxed);
        handle
            .join()
            .unwrap_or_else(|_| panic!("mock rcon server thread panicked"));

        assert_eq!(
            replies,
            vec!["map: q3dm17\nnum score ping name\n".to_owned()],
            "poll must return legitimate print reply and drop spoofed print datagrams"
        );
    }

    #[test]
    fn serverstatus_live_loopback_udp_mock_roundtrip_formats_cvars_and_players() {
        let server = UdpSocket::bind("127.0.0.1:0")
            .unwrap_or_else(|e| panic!("bind mock status server: {e}"));
        let server_addr = server
            .local_addr()
            .unwrap_or_else(|e| panic!("mock status local_addr: {e}"));
        server
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap_or_else(|e| panic!("set_read_timeout: {e}"));

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let mut buf = [0_u8; 1024];
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((len, from)) = server.recv_from(&mut buf) {
                    assert_eq!(
                        &buf[..len],
                        b"\xff\xff\xff\xffgetstatus\n",
                        "mock server must receive exact OOB getstatus datagram"
                    );
                    let mut reply = OOB_HEADER.to_vec();
                    reply.extend_from_slice(
                        concat!(
                            "statusResponse\n",
                            "\\sv_hostname\\Loopback Mock\\mapname\\q3dm6\\g_gametype\\3\\sv_maxclients\\8\n",
                            "22 14 \"Ranger\"\n",
                            "11 31 \"Crash\"\n",
                        )
                        .as_bytes(),
                    );
                    let _ = server.send_to(&reply, from);
                    break;
                }
            }
        });

        let mut client = OobAdminClient::new();
        client
            .send_serverstatus(server_addr, 500)
            .unwrap_or_else(|e| panic!("send_serverstatus failed: {e}"));

        let replies = wait_for_poll_output(&mut client, 600);
        stop.store(true, Ordering::Relaxed);
        handle
            .join()
            .unwrap_or_else(|_| panic!("mock status server thread panicked"));

        assert_eq!(
            replies.len(),
            1,
            "expected one formatted statusResponse output"
        );
        let table = &replies[0];
        assert!(
            table.contains("Server settings:\n"),
            "status table must include Server settings header: {table}"
        );
        assert!(
            table.contains("sv_hostname             Loopback Mock\n"),
            "status table must format sv_hostname row: {table}"
        );
        assert!(
            table.contains("mapname                 q3dm6\n"),
            "status table must format mapname row: {table}"
        );
        assert!(
            table.contains("g_gametype              3\n"),
            "status table must format g_gametype row: {table}"
        );
        assert!(
            table.contains("Players:\nnum: score: ping: name:\n"),
            "status table must include Players header: {table}"
        );
        assert!(
            table.contains("0    22     14    \"Ranger\"\n"),
            "status table must list player 0: {table}"
        );
        assert!(
            table.contains("1    11     31    \"Crash\"\n"),
            "status table must list player 1: {table}"
        );
    }

    #[test]
    fn serverstatus_timeout_emits_message_after_2500ms() {
        let blackhole =
            UdpSocket::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("bind silent socket: {e}"));
        let addr = blackhole
            .local_addr()
            .unwrap_or_else(|e| panic!("silent socket local_addr: {e}"));

        let mut client = OobAdminClient::new();
        client
            .send_serverstatus(addr, 1_000)
            .unwrap_or_else(|e| panic!("send_serverstatus: {e}"));

        assert!(
            client.poll(1_000 + SERVER_STATUS_TIMEOUT_MS - 1).is_empty(),
            "serverstatus must not time out before 2500 ms"
        );

        let timed_out = client.poll(1_000 + SERVER_STATUS_TIMEOUT_MS);
        assert_eq!(
            timed_out,
            vec![format!("Server status request timed out ({addr}).\n")],
            "serverstatus must emit timeout message at 2500 ms"
        );

        assert!(
            client.poll(1_000 + SERVER_STATUS_TIMEOUT_MS * 2).is_empty(),
            "expired query must not emit duplicate timeout messages"
        );
    }

    #[test]
    fn live_listen_server_roundtrip_for_rcon_and_serverstatus() {
        let bsp = crate::listen_server::test_arena_bsp();
        let mut console = ConsoleState::new();
        console.set_cvar_external("sv_hostname", "Live OOB Admin Arena");
        console.set_cvar_external("sv_maxclients", "8");
        console.set_cvar_external("g_gametype", "0");
        console.set_cvar_external("rconPassword", "arena_secret");

        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0;
        let mut server = ListenServer::start("q3dm17", &bsp, &cfg)
            .unwrap_or_else(|e| panic!("start listen server: {e}"));
        let server_addr =
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));

        let mut client = OobAdminClient::new();

        // 1. Live `getstatus` -> `statusResponse` against real ListenServer.
        client
            .send_serverstatus(server_addr, 100)
            .unwrap_or_else(|e| panic!("send_serverstatus to ListenServer: {e}"));

        let mut status_out = Vec::new();
        for step in 0..40 {
            let now = 100 + step * 16;
            let _ = server.poll_and_step(now, 16);
            status_out = client.poll(now);
            if !status_out.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            status_out.len(),
            1,
            "ListenServer must answer OOB getstatus"
        );
        assert!(
            status_out[0].contains("sv_hostname             Live OOB Admin Arena\n"),
            "ListenServer statusResponse must include sv_hostname: {}",
            status_out[0]
        );
        assert!(
            status_out[0].contains("mapname                 q3dm17\n"),
            "ListenServer statusResponse must include mapname: {}",
            status_out[0]
        );

        // 2. Live `rcon` with valid password against real ListenServer.
        client
            .send_rcon(server_addr, "arena_secret", "status")
            .unwrap_or_else(|e| panic!("send_rcon to ListenServer: {e}"));

        let mut rcon_out = Vec::new();
        for step in 0..40 {
            let now = 1_000 + step * 16;
            let _ = server.poll_and_step(now, 16);
            rcon_out = client.poll(now);
            if !rcon_out.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            rcon_out.len(),
            1,
            "ListenServer must answer authorized OOB rcon"
        );
        assert!(
            rcon_out[0].contains("map: q3dm17"),
            "authorized rcon status must report active map: {}",
            rcon_out[0]
        );

        // 3. Live `rcon` with wrong password against real ListenServer.
        client
            .send_rcon(server_addr, "wrong_pw", "status")
            .unwrap_or_else(|e| panic!("send bad-password rcon to ListenServer: {e}"));

        let mut bad_pw_out = Vec::new();
        for step in 0..40 {
            let now = 2_000 + step * 16;
            let _ = server.poll_and_step(now, 16);
            bad_pw_out = client.poll(now);
            if !bad_pw_out.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            bad_pw_out,
            vec!["Bad rconpassword.\n".to_owned()],
            "wrong rcon password must return authentic Bad rconpassword reply"
        );
    }
}
