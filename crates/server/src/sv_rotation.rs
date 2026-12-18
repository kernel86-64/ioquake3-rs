//! Server map rotation script engine (`vstr` cycle), persistent CIDR IPv4/IPv6
//! banlist (`serverbans.dat`: `SV_WriteBans`, `SV_RehashBans_f`, `SV_IsBanned`),
//! and admin console table formatters (`SV_Status_f`, `SV_DumpUser_f`,
//! `SV_Serverinfo_f`) ported from `code/server/sv_ccmds.c` and
//! `code/server/sv_client.c`.

use std::fmt::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use ioq3_qcommon::common::info_print;
use ioq3_qcommon::net::{NetAdr, NetAdrType};
use ioq3_qcommon::q_shared::q_print_strlen;

/// Maximum number of persistent server IP ban and exception entries
/// (`SERVER_MAXBANS` in `code/server/server.h`).
pub const MAX_SERVER_BANS: usize = 1024;

/// Maximum ping value rendered in the `status` table (`SV_Status_f`).
const MAX_DISPLAY_PING: i32 = 9999;

/// Minimum visible width reserved for the player name column plus trailing space
/// in [`format_status_table`] (`SV_Status_f`).
const STATUS_NAME_COLUMN_WIDTH: usize = 16;

/// Minimum visible width reserved for the address column plus trailing space in
/// [`format_status_table`] (`SV_Status_f`).
const STATUS_ADDRESS_COLUMN_WIDTH: usize = 22;

// ============================================================================
// Persistent CIDR Ban & Exception List (`serverbans.dat`)
// ============================================================================

/// Policy action for a [`ServerBanEntry`] (`banaddr` vs. `exceptaddr`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BanAction {
    /// Reject connections whose IP address matches the CIDR prefix (`0` in `serverbans.dat`).
    Ban,
    /// Exempt matching IP addresses from broader subnet bans (`1` in `serverbans.dat`).
    Exception,
}

impl BanAction {
    /// Return the integer flag serialized to `serverbans.dat` (`0` for ban, `1` for exception).
    #[must_use]
    pub const fn as_dat_flag(self) -> u8 {
        match self {
            Self::Ban => 0,
            Self::Exception => 1,
        }
    }

    /// Parse the leading `0` or `1` flag from a `serverbans.dat` entry.
    ///
    /// # Errors
    ///
    /// Returns [`BanParseError::InvalidFormat`] if `token` is neither `"0"` nor `"1"`.
    pub fn from_dat_flag(token: &str) -> Result<Self, BanParseError> {
        match token {
            "0" => Ok(Self::Ban),
            "1" => Ok(Self::Exception),
            _ => Err(BanParseError::InvalidFormat),
        }
    }
}

/// Network-layer IPv4 or IPv6 address stored in [`ServerBanEntry`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BanIpAddr {
    /// Four-octet IPv4 address in network byte order (`NA_IP`).
    V4([u8; 4]),
    /// Sixteen-byte IPv6 address in network byte order (`NA_IP6`).
    V6([u8; 16]),
}

impl BanIpAddr {
    /// Return the full prefix width in bits (`32` for IPv4, `128` for IPv6).
    #[must_use]
    pub const fn max_subnet_bits(self) -> u8 {
        match self {
            Self::V4(_) => 32,
            Self::V6(_) => 128,
        }
    }

    /// Return whether `self` and `other` share the same address family and agree on
    /// their leading `subnet_bits` bits (`NET_CompareBaseAdrMask`).
    #[must_use]
    pub fn matches_prefix(self, other: Self, subnet_bits: u8) -> bool {
        let (bytes_a, bytes_b, max_bits): (&[u8], &[u8], u8) = match (&self, &other) {
            (Self::V4(a), Self::V4(b)) => (a, b, 32),
            (Self::V6(a), Self::V6(b)) => (a, b, 128),
            _ => return false,
        };

        let effective_bits = subnet_bits.min(max_bits);
        let full_bytes = usize::from(effective_bits / 8);
        if bytes_a[..full_bytes] != bytes_b[..full_bytes] {
            return false;
        }

        let rem_bits = effective_bits % 8;
        if rem_bits == 0 {
            return true;
        }

        let mask = u8::MAX << (8 - rem_bits);
        (bytes_a[full_bytes] & mask) == (bytes_b[full_bytes] & mask)
    }
}

impl fmt::Display for BanIpAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::V4(octets) => fmt::Display::fmt(&Ipv4Addr::from(octets), f),
            Self::V6(octets) => fmt::Display::fmt(&Ipv6Addr::from(octets), f),
        }
    }
}

impl FromStr for BanIpAddr {
    type Err = BanParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Ok(v4) = s.parse::<Ipv4Addr>() {
            return Ok(Self::V4(v4.octets()));
        }
        if let Ok(v6) = s.parse::<Ipv6Addr>() {
            return Ok(Self::V6(v6.octets()));
        }
        Err(BanParseError::InvalidIp)
    }
}

impl From<Ipv4Addr> for BanIpAddr {
    fn from(addr: Ipv4Addr) -> Self {
        Self::V4(addr.octets())
    }
}

impl From<Ipv6Addr> for BanIpAddr {
    fn from(addr: Ipv6Addr) -> Self {
        Self::V6(addr.octets())
    }
}

impl From<IpAddr> for BanIpAddr {
    fn from(addr: IpAddr) -> Self {
        match addr {
            IpAddr::V4(v4) => Self::V4(v4.octets()),
            IpAddr::V6(v6) => Self::V6(v6.octets()),
        }
    }
}

impl TryFrom<NetAdr> for BanIpAddr {
    type Error = BanParseError;

    fn try_from(adr: NetAdr) -> Result<Self, Self::Error> {
        match adr.kind {
            NetAdrType::Ip => Ok(Self::V4(adr.ip)),
            NetAdrType::Ip6 => Ok(Self::V6(adr.ip6)),
            _ => Err(BanParseError::InvalidIp),
        }
    }
}

/// One persisted CIDR ban or exception rule (`serverBan_t`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ServerBanEntry {
    /// Whether this entry bans matching clients or exempts them from bans.
    pub is_exception: BanAction,
    /// Network address prefix for the rule.
    pub ip: BanIpAddr,
    /// Prefix length in bits (`1..=32` for IPv4, `1..=128` for IPv6).
    pub subnet_bits: u8,
}

impl ServerBanEntry {
    /// Return whether `candidate` falls inside this entry's CIDR prefix.
    #[must_use]
    pub fn matches(&self, candidate: BanIpAddr) -> bool {
        self.ip.matches_prefix(candidate, self.subnet_bits)
    }
}

/// Errors produced while parsing `serverbans.dat` or adding CIDR ban entries.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BanParseError {
    /// Input line or CIDR expression had an invalid structure or unknown action flag.
    InvalidFormat,
    /// IP address portion was not a valid IPv4, IPv6, or trailing-wildcard IPv4 address.
    InvalidIp,
    /// Subnet prefix length was non-numeric or outside `1..=32` (IPv4) / `1..=128` (IPv6).
    InvalidSubnet,
    /// Banlist already contains [`MAX_SERVER_BANS`] entries.
    ListFull,
}

impl fmt::Display for BanParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat => f.write_str("invalid server ban format"),
            Self::InvalidIp => f.write_str("invalid IP address in server ban"),
            Self::InvalidSubnet => f.write_str("invalid CIDR subnet prefix length"),
            Self::ListFull => write!(
                f,
                "maximum number of server bans/exceptions ({MAX_SERVER_BANS}) exceeded"
            ),
        }
    }
}

impl std::error::Error for BanParseError {}

/// Persistent server IPv4/IPv6 CIDR ban and exception list (`serverBans` / `serverbans.dat`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerBanList {
    entries: Vec<ServerBanEntry>,
}

impl ServerBanList {
    /// Create an empty banlist.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Return the number of stored ban and exception entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when the banlist contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Borrow all stored entries in file/insertion order.
    #[must_use]
    pub fn entries(&self) -> &[ServerBanEntry] {
        &self.entries
    }

    /// Remove all bans and exceptions (`SV_FlushBans_f`).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Parse an ioq3 `serverbans.dat` document (`SV_RehashBans_f`).
    ///
    /// Blank lines and lines starting with `#` or `//` are ignored. Every other line must
    /// follow the exact ioq3 layout `"<0|1> <ip> <subnet>"`.
    ///
    /// # Errors
    ///
    /// Returns [`BanParseError::InvalidFormat`] when a line does not contain three fields or
    /// its action flag is not `0`/`1`, [`BanParseError::InvalidIp`] when the IP fails to
    /// parse, [`BanParseError::InvalidSubnet`] when the subnet mask is out of range for the
    /// address family, or [`BanParseError::ListFull`] if the file holds more than
    /// [`MAX_SERVER_BANS`] entries.
    pub fn parse_serverbans_dat(text: &str) -> Result<Self, BanParseError> {
        let mut list = Self::new();

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }

            if list.entries.len() >= MAX_SERVER_BANS {
                return Err(BanParseError::ListFull);
            }

            let mut parts = line.split_whitespace();
            let (Some(flag_str), Some(ip_str), Some(subnet_str), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(BanParseError::InvalidFormat);
            };

            let is_exception = BanAction::from_dat_flag(flag_str)?;
            let ip = ip_str.parse::<BanIpAddr>()?;
            let subnet_bits = parse_subnet_bits(subnet_str, ip.max_subnet_bits())?;

            list.entries.push(ServerBanEntry {
                is_exception,
                ip,
                subnet_bits,
            });
        }

        Ok(list)
    }

    /// Serialize the banlist in the exact ioq3 `serverbans.dat` format (`SV_WriteBans`).
    ///
    /// Each entry is formatted as `"<0|1> <ip> <subnet>\n"` for exact round-trip fidelity
    /// with [`Self::parse_serverbans_dat`].
    #[must_use]
    pub fn format_serverbans_dat(&self) -> String {
        let mut out = String::new();
        for entry in &self.entries {
            let flag = entry.is_exception.as_dat_flag();
            let _ = writeln!(out, "{flag} {} {}", entry.ip, entry.subnet_bits);
        }
        out
    }

    /// Parse a CIDR, bare IP, or trailing IPv4 wildcard specification and append it to the
    /// banlist (`SV_AddBanToList`).
    ///
    /// Accepted forms include `"192.168.1.0/24"`, `"10.0.0.1"`, `"2001:db8::/32"`,
    /// `"2001:db8::1"`, and IPv4 wildcards such as `"192.168.1.*"` or `"10.*.*.*"`.
    ///
    /// # Errors
    ///
    /// Returns [`BanParseError::ListFull`] if [`MAX_SERVER_BANS`] entries are already stored,
    /// [`BanParseError::InvalidFormat`] if `cidr` is empty, contains whitespace, or has
    /// multiple `/` separators, [`BanParseError::InvalidIp`] if the IP or wildcard pattern is
    /// malformed, or [`BanParseError::InvalidSubnet`] if the prefix length is out of range.
    pub fn add_cidr(&mut self, cidr: &str, action: BanAction) -> Result<(), BanParseError> {
        if self.entries.len() >= MAX_SERVER_BANS {
            return Err(BanParseError::ListFull);
        }

        let (ip, subnet_bits) = parse_cidr_or_wildcard(cidr)?;
        self.entries.push(ServerBanEntry {
            is_exception: action,
            ip,
            subnet_bits,
        });
        Ok(())
    }

    /// Remove and return the entry at zero-based index `idx`, preserving order
    /// (`SV_DelBanEntryFromList`).
    ///
    /// Returns `None` when `idx` is out of bounds.
    pub fn remove_index(&mut self, idx: usize) -> Option<ServerBanEntry> {
        if idx < self.entries.len() {
            Some(self.entries.remove(idx))
        } else {
            None
        }
    }

    /// Check whether `ip` is currently banned (`SV_IsBanned` in `code/server/sv_client.c`).
    ///
    /// Matching [`BanAction::Exception`] entries are evaluated before [`BanAction::Ban`]
    /// entries so narrow `exceptaddr` rules override broader subnet bans regardless of order.
    #[must_use]
    pub fn is_ip_banned(&self, ip: BanIpAddr) -> bool {
        if self
            .entries
            .iter()
            .any(|entry| entry.is_exception == BanAction::Exception && entry.matches(ip))
        {
            return false;
        }

        self.entries
            .iter()
            .any(|entry| entry.is_exception == BanAction::Ban && entry.matches(ip))
    }
}

fn parse_subnet_bits(raw: &str, max_bits: u8) -> Result<u8, BanParseError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BanParseError::InvalidSubnet);
    }
    let Ok(bits) = raw.parse::<u8>() else {
        return Err(BanParseError::InvalidSubnet);
    };
    if bits < 1 || bits > max_bits {
        return Err(BanParseError::InvalidSubnet);
    }
    Ok(bits)
}

fn parse_cidr_or_wildcard(input: &str) -> Result<(BanIpAddr, u8), BanParseError> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err(BanParseError::InvalidFormat);
    }

    if let Some((addr_part, suffix_part)) = trimmed.split_once('/') {
        if suffix_part.contains('/') {
            return Err(BanParseError::InvalidFormat);
        }
        let ip = addr_part.parse::<BanIpAddr>()?;
        let subnet_bits = parse_subnet_bits(suffix_part, ip.max_subnet_bits())?;
        return Ok((ip, subnet_bits));
    }

    if trimmed.contains('*') {
        return parse_ipv4_wildcard(trimmed);
    }

    let ip = trimmed.parse::<BanIpAddr>()?;
    Ok((ip, ip.max_subnet_bits()))
}

fn parse_ipv4_wildcard(pattern: &str) -> Result<(BanIpAddr, u8), BanParseError> {
    let mut parts = pattern.split('.');
    let mut octets = [0_u8; 4];
    let mut fixed_octets: u8 = 0;
    let mut seen_wildcard = false;

    for slot in &mut octets {
        let Some(part) = parts.next() else {
            return Err(BanParseError::InvalidIp);
        };
        if part == "*" {
            seen_wildcard = true;
            continue;
        }
        if seen_wildcard {
            // Non-trailing wildcards (e.g. `192.*.1.1`) are not contiguous CIDR prefixes.
            return Err(BanParseError::InvalidIp);
        }
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return Err(BanParseError::InvalidIp);
        }
        let Ok(value) = part.parse::<u8>() else {
            return Err(BanParseError::InvalidIp);
        };
        *slot = value;
        fixed_octets += 1;
    }

    if parts.next().is_some() {
        return Err(BanParseError::InvalidIp);
    }
    if fixed_octets == 0 {
        return Err(BanParseError::InvalidSubnet);
    }

    Ok((BanIpAddr::V4(octets), fixed_octets * 8))
}

// ============================================================================
// Map Rotation Script Engine (`vstr` cycle)
// ============================================================================

/// Single map stage within a [`MapRotation`] `vstr` cycle.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct MapRotationEntry {
    /// Map name passed to the server `map` command (e.g. `"q3dm17"`).
    pub map_name: String,
    /// Optional `g_gametype` cvar applied before loading this map.
    pub gametype: Option<i32>,
    /// Optional `fraglimit` cvar applied for this map.
    pub frag_limit: Option<i32>,
    /// Optional `timelimit` cvar applied for this map.
    pub time_limit: Option<i32>,
}

impl MapRotationEntry {
    /// Create a rotation entry for `map_name` with no cvar overrides.
    #[must_use]
    pub fn new(map_name: impl Into<String>) -> Self {
        Self {
            map_name: map_name.into(),
            gametype: None,
            frag_limit: None,
            time_limit: None,
        }
    }
}

/// Cyclic server map rotation engine supporting classic Q3A `vstr` config export.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MapRotation {
    entries: Vec<MapRotationEntry>,
    current_index: usize,
}

impl MapRotation {
    /// Create a map rotation starting at the first entry of `entries`.
    #[must_use]
    pub const fn new(entries: Vec<MapRotationEntry>) -> Self {
        Self {
            entries,
            current_index: 0,
        }
    }

    /// Return the number of maps in the rotation.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return `true` when the rotation contains no maps.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Return the zero-based cursor index of the active map entry.
    #[must_use]
    pub const fn current_index(&self) -> usize {
        self.current_index
    }

    /// Borrow all rotation entries in configured order.
    #[must_use]
    pub fn entries(&self) -> &[MapRotationEntry] {
        &self.entries
    }

    /// Borrow the currently selected map entry, or `None` if the rotation is empty.
    #[must_use]
    pub fn current(&self) -> Option<&MapRotationEntry> {
        self.entries.get(self.current_index)
    }

    /// Advance to the next map in the cycle, wrapping from the last entry back to the
    /// first, and return the newly selected entry.
    pub fn advance(&mut self) -> Option<&MapRotationEntry> {
        if self.entries.is_empty() {
            return None;
        }
        self.current_index = (self.current_index + 1) % self.entries.len();
        self.entries.get(self.current_index)
    }

    /// Reset the rotation cursor back to the first map entry.
    pub const fn reset(&mut self) {
        self.current_index = 0;
    }

    /// Move the cursor to the first entry matching `map_name` (ASCII case-insensitive).
    ///
    /// Returns `true` if a matching map was found and selected; otherwise leaves the
    /// cursor unchanged and returns `false`.
    pub fn jump_to_map(&mut self, map_name: &str) -> bool {
        if let Some(idx) = self
            .entries
            .iter()
            .position(|entry| entry.map_name.eq_ignore_ascii_case(map_name))
        {
            self.current_index = idx;
            true
        } else {
            false
        }
    }

    /// Export a classic Quake III Arena `vstr` map rotation server configuration script.
    ///
    /// Emits `set d1 "map <m1> ; set nextmap vstr d2"` through `d<N>` wrapping back to `d1`,
    /// followed by `vstr d1` to kick off the cycle. Returns an empty string when the
    /// rotation contains no entries.
    #[must_use]
    pub fn export_vstr_cfg(&self) -> String {
        if self.entries.is_empty() {
            return String::new();
        }

        let total = self.entries.len();
        let mut out = String::new();

        for (idx, entry) in self.entries.iter().enumerate() {
            let cur_num = idx + 1;
            let next_num = (idx + 1) % total + 1;

            let mut cmds = Vec::with_capacity(5);
            if let Some(gt) = entry.gametype {
                cmds.push(format!("set g_gametype {gt}"));
            }
            if let Some(fl) = entry.frag_limit {
                cmds.push(format!("set fraglimit {fl}"));
            }
            if let Some(tl) = entry.time_limit {
                cmds.push(format!("set timelimit {tl}"));
            }
            cmds.push(format!("map {}", entry.map_name));
            cmds.push(format!("set nextmap vstr d{next_num}"));

            let _ = writeln!(out, "set d{cur_num} \"{}\"", cmds.join(" ; "));
        }

        out.push_str("vstr d1\n");
        out
    }
}

// ============================================================================
// Admin Table Formatters (`SV_Status_f`, `SV_DumpUser_f`, `SV_Serverinfo_f`)
// ============================================================================

/// Connection state rendered in the ping column of [`format_status_table`] (`SV_Status_f`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ClientRowState {
    /// Active/primed client showing numeric ping (clamped to `9999`).
    #[default]
    Active,
    /// Connecting client (`CS_CONNECTED`), rendered as `"CNCT"`.
    Connected,
    /// Disconnected zombie slot (`CS_ZOMBIE`), rendered as `"ZMBI"`.
    Zombie,
}

/// One client row formatted by [`format_status_table`] (`SV_Status_f`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StatusClientRow {
    /// Zero-based client slot number (`num`).
    pub slot: usize,
    /// Current player score (`ps->persistant[PERS_SCORE]`).
    pub score: i32,
    /// Client round-trip ping in milliseconds (`cl->ping`).
    pub ping: i32,
    /// Player display name, which may contain Q3 `^0`..`^7` color escapes.
    pub name: String,
    /// Formatted remote address string (e.g. `"192.168.1.5:27960"`, `"loopback"`, `"bot"`).
    pub address: String,
    /// Client netchan `qport` identifier.
    pub qport: u16,
    /// Configured bandwidth limit in bytes per second (`cl->rate`).
    pub rate: i32,
    /// Lifecycle state governing whether the ping column shows a number, `CNCT`, or `ZMBI`.
    pub is_zombie: ClientRowState,
}

/// Format the server `status` console table (`SV_Status_f`).
///
/// Emits the `map: <map_name>` header, aligned `num score ping name address qport rate`
/// columns, Q3 color-aware name padding (`SV_Strlen`), `^7` color reset before each address,
/// and a trailing blank line.
#[must_use]
pub fn format_status_table(map_name: &str, clients: &[StatusClientRow]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "map: {map_name}");
    out.push_str("num score ping name            address               qport rate\n");
    out.push_str("--- ----- ---- --------------- --------------------- ----- -----\n");

    for client in clients {
        let _ = write!(out, "{:>3} {:>5} ", client.slot, client.score);

        match client.is_zombie {
            ClientRowState::Connected => out.push_str("CNCT "),
            ClientRowState::Zombie => out.push_str("ZMBI "),
            ClientRowState::Active => {
                let ping = client.ping.min(MAX_DISPLAY_PING);
                let _ = write!(out, "{ping:>4} ");
            }
        }

        out.push_str(&client.name);
        let visible_name_len = usize::try_from(q_print_strlen(Some(client.name.as_bytes())))
            .unwrap_or(client.name.len());
        let name_pad = STATUS_NAME_COLUMN_WIDTH
            .saturating_sub(visible_name_len)
            .max(1);
        for _ in 0..name_pad {
            out.push(' ');
        }

        let _ = write!(out, "^7{}", client.address);
        let addr_pad = STATUS_ADDRESS_COLUMN_WIDTH
            .saturating_sub(client.address.len())
            .max(1);
        for _ in 0..addr_pad {
            out.push(' ');
        }

        let _ = writeln!(out, "{:>5} {:>5}", client.qport, client.rate);
    }

    out.push('\n');
    out
}

/// Format a titled Q3 info string table with a 20-character aligned key column
/// matching `Info_Print` for `dumpuser` (`SV_DumpUser_f`) and `serverinfo`
/// (`SV_Serverinfo_f`).
///
/// When `title` is non-empty, it is printed above a matching dashed divider line before the
/// formatted key/value rows.
#[must_use]
pub fn format_info_table(title: &str, info_string: &str) -> String {
    let mut out = String::new();
    if !title.is_empty() {
        let _ = writeln!(out, "{title}");
        for _ in 0..title.chars().count() {
            out.push('-');
        }
        out.push('\n');
    }
    out.push_str(&info_print(info_string.as_bytes()));
    out
}
