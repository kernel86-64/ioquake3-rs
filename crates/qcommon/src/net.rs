//! Port of the netchan packet/fragment layer in `code/qcommon/net_chan.c`.

use std::fmt;
use std::net::ToSocketAddrs;

use crate::msg::Msg;

pub const MAX_PACKETLEN: usize = 1400;
pub const FRAGMENT_SIZE: usize = MAX_PACKETLEN - 100;
const FRAGMENT_SIZE_I32: i32 = 1300;
pub const MAX_MSGLEN: usize = 16384;
pub const FRAGMENT_BIT: i32 = i32::MIN;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetSrc {
    #[default]
    Client,
    Server,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetAdrType {
    #[default]
    Bad,
    Bot,
    Loopback,
    Broadcast,
    Ip,
    Ip6,
    Multicast6,
    Unspec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetAdr {
    pub kind: NetAdrType,
    pub ip: [u8; 4],
    pub ip6: [u8; 16],
    pub port: u16,
    pub scope_id: u64,
}

impl Default for NetAdr {
    fn default() -> Self {
        Self {
            kind: NetAdrType::Bad,
            ip: [0; 4],
            ip6: [0; 16],
            port: 0,
            scope_id: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetChanError {
    LengthTooLong(i32),
}
impl fmt::Display for NetChanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LengthTooLong(len) => write!(f, "Netchan_Transmit: length = {len}"),
        }
    }
}
impl std::error::Error for NetChanError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetChanStats {
    pub dropped: i32,
    pub incoming_sequence: i32,
    pub outgoing_sequence: i32,
    pub fragment_sequence: i32,
    pub fragment_length: i32,
    pub unsent_fragments: bool,
    pub unsent_fragment_start: i32,
    pub unsent_length: i32,
    pub last_sent_time: i32,
    pub last_sent_size: i32,
}

pub struct NetChan {
    pub sock: NetSrc,
    pub dropped: i32,
    pub remote_address: NetAdr,
    pub qport: i32,
    pub incoming_sequence: i32,
    pub outgoing_sequence: i32,
    pub fragment_sequence: i32,
    pub fragment_length: i32,
    pub fragment_buffer: Vec<u8>,
    pub unsent_fragments: bool,
    pub unsent_fragment_start: i32,
    pub unsent_length: i32,
    pub unsent_buffer: Vec<u8>,
    pub challenge: i32,
    pub last_sent_time: i32,
    pub last_sent_size: i32,
    pub compat: bool,
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "16384-byte fragment/unsent packet buffers are intentionally omitted from Debug"
)]
impl fmt::Debug for NetChan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetChan")
            .field("sock", &self.sock)
            .field("dropped", &self.dropped)
            .field("qport", &self.qport)
            .field("incoming_sequence", &self.incoming_sequence)
            .field("outgoing_sequence", &self.outgoing_sequence)
            .field("fragment_sequence", &self.fragment_sequence)
            .field("fragment_length", &self.fragment_length)
            .field("unsent_fragments", &self.unsent_fragments)
            .field("unsent_fragment_start", &self.unsent_fragment_start)
            .field("unsent_length", &self.unsent_length)
            .field("challenge", &self.challenge)
            .field("last_sent_time", &self.last_sent_time)
            .field("last_sent_size", &self.last_sent_size)
            .field("compat", &self.compat)
            .finish()
    }
}

impl Default for NetChan {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use]
pub const fn gen_checksum(challenge: i32, sequence: i32) -> i32 {
    challenge ^ sequence.wrapping_mul(challenge)
}

impl NetChan {
    #[must_use]
    pub fn new() -> Self {
        Self {
            sock: NetSrc::Client,
            dropped: 0,
            remote_address: NetAdr::default(),
            qport: 0,
            incoming_sequence: 0,
            outgoing_sequence: 1,
            fragment_sequence: 0,
            fragment_length: 0,
            fragment_buffer: vec![0; MAX_MSGLEN],
            unsent_fragments: false,
            unsent_fragment_start: 0,
            unsent_length: 0,
            unsent_buffer: vec![0; MAX_MSGLEN],
            challenge: 0,
            last_sent_time: 0,
            last_sent_size: 0,
            compat: false,
        }
    }

    /// `Netchan_Setup`.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors the C qboolean compat parameter"
    )]
    pub fn setup(&mut self, sock: NetSrc, adr: NetAdr, qport: i32, challenge: i32, compat: bool) {
        *self = Self::new();
        self.sock = sock;
        self.remote_address = adr;
        self.qport = qport;
        self.incoming_sequence = 0;
        self.outgoing_sequence = 1;
        self.challenge = challenge;
        self.compat = compat;
    }

    #[must_use]
    pub const fn stats(&self) -> NetChanStats {
        NetChanStats {
            dropped: self.dropped,
            incoming_sequence: self.incoming_sequence,
            outgoing_sequence: self.outgoing_sequence,
            fragment_sequence: self.fragment_sequence,
            fragment_length: self.fragment_length,
            unsent_fragments: self.unsent_fragments,
            unsent_fragment_start: self.unsent_fragment_start,
            unsent_length: self.unsent_length,
            last_sent_time: self.last_sent_time,
            last_sent_size: self.last_sent_size,
        }
    }

    /// `Netchan_TransmitNextFragment`; returns the datagram via `sink`.
    pub fn transmit_next_fragment(
        &mut self,
        now_ms: i32,
        sink: &mut impl FnMut(NetSrc, &[u8], NetAdr),
    ) {
        let mut send = Msg::new_oob(MAX_PACKETLEN);
        let outgoing_sequence = self.outgoing_sequence | FRAGMENT_BIT;
        send.write_long(outgoing_sequence);
        if self.sock == NetSrc::Client {
            send.write_short(self.qport);
        }
        if !self.compat {
            send.write_long(gen_checksum(self.challenge, self.outgoing_sequence));
        }
        let mut fragment_length = FRAGMENT_SIZE_I32;
        if self.unsent_fragment_start + fragment_length > self.unsent_length {
            fragment_length = self.unsent_length - self.unsent_fragment_start;
        }
        send.write_short(self.unsent_fragment_start);
        send.write_short(fragment_length);
        let start = usize::try_from(self.unsent_fragment_start).unwrap_or(0);
        let len = usize::try_from(fragment_length).unwrap_or(0);
        if let Some(slice) = self.unsent_buffer.get(start..start + len) {
            send.write_data(slice);
        }
        let send_len = usize::try_from(send.cursize())
            .unwrap_or(0)
            .min(send.data().len());
        sink(self.sock, &send.data()[..send_len], self.remote_address);
        self.last_sent_time = now_ms;
        self.last_sent_size = send.cursize();
        self.unsent_fragment_start += fragment_length;
        if self.unsent_fragment_start == self.unsent_length && fragment_length != FRAGMENT_SIZE_I32
        {
            self.outgoing_sequence = self.outgoing_sequence.wrapping_add(1);
            self.unsent_fragments = false;
        }
    }

    /// `Netchan_Transmit`.
    ///
    /// # Errors
    ///
    /// Returns [`NetChanError::LengthTooLong`] when `length > MAX_MSGLEN`.
    pub fn transmit(
        &mut self,
        length: usize,
        data: &[u8],
        now_ms: i32,
        sink: &mut impl FnMut(NetSrc, &[u8], NetAdr),
    ) -> Result<(), NetChanError> {
        if length > MAX_MSGLEN {
            return Err(NetChanError::LengthTooLong(
                i32::try_from(length).unwrap_or(i32::MAX),
            ));
        }
        self.unsent_fragment_start = 0;
        if length >= FRAGMENT_SIZE {
            self.unsent_fragments = true;
            self.unsent_length = i32::try_from(length).unwrap_or(i32::MAX);
            let copy = length.min(self.unsent_buffer.len()).min(data.len());
            self.unsent_buffer[..copy].copy_from_slice(&data[..copy]);
            self.transmit_next_fragment(now_ms, sink);
            return Ok(());
        }
        let mut send = Msg::new_oob(MAX_PACKETLEN);
        send.write_long(self.outgoing_sequence);
        if self.sock == NetSrc::Client {
            send.write_short(self.qport);
        }
        if !self.compat {
            send.write_long(gen_checksum(self.challenge, self.outgoing_sequence));
        }
        self.outgoing_sequence = self.outgoing_sequence.wrapping_add(1);
        let copy = length.min(data.len());
        send.write_data(&data[..copy]);
        let send_len = usize::try_from(send.cursize())
            .unwrap_or(0)
            .min(send.data().len());
        sink(self.sock, &send.data()[..send_len], self.remote_address);
        self.last_sent_time = now_ms;
        self.last_sent_size = send.cursize();
        Ok(())
    }

    /// `Netchan_Process`.
    pub fn process(&mut self, msg: &mut Msg) -> bool {
        msg.begin_reading_oob();
        let mut sequence = msg.read_long();
        let fragmented = sequence & FRAGMENT_BIT != 0;
        if fragmented {
            sequence &= !FRAGMENT_BIT;
        }
        if self.sock == NetSrc::Server {
            let _ = msg.read_short();
        }
        if !self.compat {
            let checksum = msg.read_long();
            if gen_checksum(self.challenge, sequence) != checksum {
                return false;
            }
        }
        let (fragment_start, fragment_length) = if fragmented {
            (msg.read_short(), msg.read_short())
        } else {
            (0, 0)
        };
        if sequence <= self.incoming_sequence {
            return false;
        }
        self.dropped = sequence - (self.incoming_sequence + 1);
        if fragmented {
            if sequence != self.fragment_sequence {
                self.fragment_sequence = sequence;
                self.fragment_length = 0;
            }
            if fragment_start != self.fragment_length {
                return false;
            }
            let readcount = usize::try_from(msg.readcount()).unwrap_or(0);
            let flen = usize::try_from(fragment_length).unwrap_or(0);
            if fragment_length < 0
                || readcount.saturating_add(flen) > usize::try_from(msg.cursize()).unwrap_or(0)
                || usize::try_from(self.fragment_length)
                    .unwrap_or(0)
                    .saturating_add(flen)
                    > self.fragment_buffer.len()
            {
                return false;
            }
            if let Some(slice) = msg.data_slice(readcount, flen) {
                let start = usize::try_from(self.fragment_length).unwrap_or(0);
                self.fragment_buffer[start..start + flen].copy_from_slice(slice);
            }
            self.fragment_length += fragment_length;
            if fragment_length == FRAGMENT_SIZE_I32 {
                return false;
            }
            if self.fragment_length > msg.maxsize() {
                return false;
            }
            let mut assembled =
                Vec::with_capacity(4 + usize::try_from(self.fragment_length).unwrap_or(0));
            assembled.extend_from_slice(&sequence.to_le_bytes());
            let flen_total = usize::try_from(self.fragment_length).unwrap_or(0);
            if let Some(slice) = self.fragment_buffer.get(..flen_total) {
                assembled.extend_from_slice(slice);
            }
            msg.overwrite_packet(&assembled);
            msg.set_cursize(i32::try_from(assembled.len()).unwrap_or(i32::MAX));
            self.fragment_length = 0;
            msg.set_readcount(4);
            msg.set_bit(32);
            self.incoming_sequence = sequence;
            return true;
        }
        self.incoming_sequence = sequence;
        true
    }
}

impl NetAdr {
    /// `NET_CompareBaseAdrMask`: compare addresses without ports, honoring a
    /// CIDR prefix length (`netmask < 0` or out of range means full length).
    #[must_use]
    pub fn compare_base_adr_mask(a: Self, b: Self, mut netmask: i32) -> bool {
        if a.kind != b.kind {
            return false;
        }
        if a.kind == NetAdrType::Loopback {
            return true;
        }
        let (bytes_a, bytes_b, max_bits): (&[u8], &[u8], i32) = match a.kind {
            NetAdrType::Ip => (&a.ip, &b.ip, 32),
            NetAdrType::Ip6 => (&a.ip6, &b.ip6, 128),
            _ => return false,
        };
        if !(0..=max_bits).contains(&netmask) {
            netmask = max_bits;
        }
        let curbyte = usize::try_from(netmask >> 3).unwrap_or(0);
        if curbyte > 0 && bytes_a[..curbyte] != bytes_b[..curbyte] {
            return false;
        }
        let bits = netmask & 0x07;
        if bits == 0 {
            return true;
        }
        let cmpmask = u8::try_from((1_i32 << bits) - 1).unwrap_or(0) << (8 - bits);
        (bytes_a[curbyte] & cmpmask) == (bytes_b[curbyte] & cmpmask)
    }

    /// `NET_CompareBaseAdr` (full 32/128-bit prefix, ignores port).
    #[must_use]
    pub fn compare_base_adr(a: Self, b: Self) -> bool {
        Self::compare_base_adr_mask(a, b, -1)
    }

    /// `NET_CompareAdr` (address plus port for IP/IP6).
    #[must_use]
    pub fn compare_adr(a: Self, b: Self) -> bool {
        if !Self::compare_base_adr(a, b) {
            return false;
        }
        match a.kind {
            NetAdrType::Ip | NetAdrType::Ip6 => a.port == b.port,
            _ => true,
        }
    }

    /// `NET_IsLocalAddress`.
    #[must_use]
    pub const fn is_local_address(self) -> bool {
        matches!(self.kind, NetAdrType::Loopback)
    }
}

impl NetAdr {
    /// `NET_AdrToString` for loopback, bot, IPv4 and IPv6 addresses.
    #[must_use]
    pub fn adr_to_string(&self) -> String {
        match self.kind {
            NetAdrType::Loopback => "loopback".to_string(),
            NetAdrType::Bot => "bot".to_string(),
            NetAdrType::Ip => std::net::Ipv4Addr::from(self.ip).to_string(),
            NetAdrType::Ip6 => std::net::Ipv6Addr::from(self.ip6).to_string(),
            _ => String::new(),
        }
    }

    /// `NET_AdrToStringwPort`; C stores ports in network byte order and prints
    /// them with `ntohs`, matching `u16::from_be` here.
    #[must_use]
    pub fn adr_to_string_with_port(&self) -> String {
        match self.kind {
            NetAdrType::Loopback => "loopback".to_string(),
            NetAdrType::Bot => "bot".to_string(),
            NetAdrType::Ip => format!("{}:{}", self.adr_to_string(), u16::from_be(self.port)),
            NetAdrType::Ip6 => {
                format!("[{}]:{}", self.adr_to_string(), u16::from_be(self.port))
            }
            _ => String::new(),
        }
    }
}

impl NetAdr {
    /// `Sys_IsLANAddress` (RFC1918 IPv4, loopback, IPv6 link-local/ULA; the C
    /// version additionally checks discovered local interfaces).
    #[must_use]
    pub const fn is_lan_address(self) -> bool {
        match self.kind {
            NetAdrType::Loopback => true,
            NetAdrType::Ip => {
                if self.ip[0] == 10 || self.ip[0] == 127 {
                    return true;
                }
                if self.ip[0] == 172 && (self.ip[1] & 0xf0) == 16 {
                    return true;
                }
                self.ip[0] == 192 && self.ip[1] == 168
            }
            NetAdrType::Ip6 => {
                (self.ip6[0] == 0xfe && (self.ip6[1] & 0xc0) == 0x80)
                    || (self.ip6[0] & 0xfe) == 0xfc
            }
            _ => false,
        }
    }
}

impl NetAdr {
    /// `Sys_StringToAdr` for numeric IPv4/IPv6 addresses and explicit families
    /// (`NetAdrType::Ip` / `NetAdrType::Ip6`); hostnames resolve through
    /// `std::net::ToSocketAddrs` with the requested family.
    #[must_use]
    pub fn string_to_adr(s: &str, family: NetAdrType) -> Option<Self> {
        let parse_v4 = || {
            s.parse::<std::net::Ipv4Addr>().ok().map(|ip| Self {
                kind: NetAdrType::Ip,
                ip: ip.octets(),
                ip6: [0; 16],
                port: 0,
                scope_id: 0,
            })
        };
        let parse_v6 = || {
            s.parse::<std::net::Ipv6Addr>().ok().map(|ip| Self {
                kind: NetAdrType::Ip6,
                ip: [0; 4],
                ip6: ip.octets(),
                port: 0,
                scope_id: 0,
            })
        };
        let numeric = match family {
            NetAdrType::Ip => parse_v4(),
            NetAdrType::Ip6 => parse_v6(),
            _ => parse_v4().or_else(parse_v6),
        };
        if numeric.is_some() {
            return numeric;
        }
        // Hostname resolution through `getaddrinfo`-equivalent lookup; prefer
        // the requested family and otherwise IPv4 before IPv6 like Q3's
        // default NET_ENABLEV4 priority.
        let addrs = (s, 0_u16).to_socket_addrs().ok()?;
        let wants_ipv4 = matches!(
            family,
            NetAdrType::Ip | NetAdrType::Bad | NetAdrType::Unspec | NetAdrType::Broadcast
        );
        let mut ipv6_fallback = None;
        for addr in addrs {
            let resolved = crate::net_ip::socket_addr_to_net_adr(addr);
            if wants_ipv4 && resolved.kind == NetAdrType::Ip {
                return Some(resolved);
            }
            if family == NetAdrType::Ip6 && resolved.kind == NetAdrType::Ip6 {
                return Some(resolved);
            }
            if resolved.kind == NetAdrType::Ip6 && ipv6_fallback.is_none() {
                ipv6_fallback = Some(resolved);
            }
        }
        if family == NetAdrType::Ip
            || family == NetAdrType::Loopback
            || family == NetAdrType::Multicast6
        {
            None
        } else {
            ipv6_fallback
        }
    }
}
