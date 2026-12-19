//! Server client lifecycle, challenge/connect handshake, reliable command ring buffer,
//! gamestate serialization, and client packet decoding (`code/server/sv_client.c`).

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::BuildHasher;

use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES};
use ioq3_qcommon::msg::{Msg, MsgError, UserCmd, hash_key};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetSrc};
use ioq3_qcommon::q_shared::{
    MAX_INFO_STRING, info_set_value_for_key, info_value_for_key, q_isprint, q_print_strlen,
};

use crate::sv_snapshot::ClientSnapshot;
use crate::sv_voip::{
    CLC_VOIP_OPUS, CLC_VOIP_SPEEX, ClientVoipPacket, SVC_VOIP_OPUS, SVC_VOIP_SPEEX,
};

/// Maximum pending challenge slots (`MAX_CHALLENGES` in `code/server/server.h`).
pub const MAX_CHALLENGES: usize = 2048;
/// Maximum slots scanned when matching a duplicate address (`MAX_CHALLENGES_MULTI`).
pub const MAX_CHALLENGES_MULTI: usize = MAX_CHALLENGES / 2;
/// Reliable server/client command ring buffer capacity (`MAX_RELIABLE_COMMANDS`).
pub const MAX_RELIABLE_COMMANDS: usize = 64;
/// Number of client snapshot frames kept for delta compression and ping calculation (`PACKET_BACKUP`).
pub const PACKET_BACKUP: usize = 32;
/// Bitmask for indexing into [`PACKET_BACKUP`]-sized ring buffers (`PACKET_MASK`).
pub const PACKET_MASK: usize = PACKET_BACKUP - 1;
/// Maximum `UserCmd` entries permitted in a single client packet (`MAX_PACKET_USERCMDS`).
pub const MAX_PACKET_USERCMDS: usize = 32;
/// Classic Quake III network protocol version (`PROTOCOL_LEGACY_VERSION` / Q3 1.32).
pub const PROTOCOL_VERSION: i32 = 68;
/// Maximum byte length of a player name buffer including NUL (`MAX_NAME_LENGTH`).
pub const MAX_NAME_LENGTH: usize = 32;
/// Maximum number of configstrings (`MAX_CONFIGSTRINGS`).
pub const MAX_CONFIGSTRINGS: usize = 1024;
/// Maximum reliable server command text length (`SV_SendServerCommand` q3msgboom guard).
pub const MAX_RELIABLE_COMMAND_LEN: usize = 1022;

/// `clc_bad` — invalid client-to-server opcode.
pub const CLC_BAD: i32 = 0;
/// `clc_nop` — no-op client command.
pub const CLC_NOP: i32 = 1;
/// `clc_move` — delta-compressed `UserCmd` stream requesting delta snapshots.
pub const CLC_MOVE: i32 = 2;
/// `clc_moveNoDelta` — delta-compressed `UserCmd` stream requesting an uncompressed snapshot.
pub const CLC_MOVENODELTA: i32 = 3;
/// `clc_clientCommand` — reliable client command string.
pub const CLC_CLIENTCOMMAND: i32 = 4;
/// `clc_EOF` — end-of-message marker.
pub const CLC_EOF: i32 = 5;
/// `clc_voipSpeex` — legacy Speex `VoIP` packet (protocol 71, ignored).
pub const CLC_VOIP_SPEEX_OP: i32 = CLC_VOIP_SPEEX;
/// `clc_voipOpus` — Opus `VoIP` packet (protocol 71).
pub const CLC_VOIP_OPUS_OP: i32 = CLC_VOIP_OPUS;

/// `svc_bad` — invalid server-to-client opcode.
pub const SVC_BAD: i32 = 0;
/// `svc_nop` — no-op server command.
pub const SVC_NOP: i32 = 1;
/// `svc_gamestate` — full gamestate (configstrings, baselines, `client_num`, `checksum_feed`).
pub const SVC_GAMESTATE: i32 = 2;
/// `svc_configstring` — configstring entry inside `svc_gamestate`.
pub const SVC_CONFIGSTRING: i32 = 3;
/// `svc_baseline` — entity baseline inside `svc_gamestate`.
pub const SVC_BASELINE: i32 = 4;
/// `svc_serverCommand` — reliable server command string.
pub const SVC_SERVERCOMMAND: i32 = 5;
/// `svc_download` — file download block.
pub const SVC_DOWNLOAD: i32 = 6;
/// `svc_snapshot` — world snapshot.
pub const SVC_SNAPSHOT: i32 = 7;
/// `svc_EOF` — end-of-gamestate / end-of-message marker.
pub const SVC_EOF: i32 = 8;
/// `svc_voipSpeex` — legacy Speex `VoIP` server packet (protocol 71).
pub const SVC_VOIP_SPEEX_OP: i32 = SVC_VOIP_SPEEX;
/// `svc_voipOpus` — Opus `VoIP` server packet (protocol 71).
pub const SVC_VOIP_OPUS_OP: i32 = SVC_VOIP_OPUS;

/// Default client rate in bytes/second when `rate` is absent from userinfo.
pub const DEFAULT_RATE: i32 = 3000;
/// Minimum clamped client rate in bytes/second (`SV_UserinfoChanged`).
pub const MIN_RATE: i32 = 1000;
/// Maximum clamped internet client rate in bytes/second (`SV_UserinfoChanged`).
pub const MAX_RATE: i32 = 90_000;
/// Forced rate for LAN clients when `sv_lanForceRate` is enabled.
pub const LAN_RATE: i32 = 99_999;
/// Default snapshot interval in milliseconds (`50ms` = 20 snaps/sec).
pub const DEFAULT_SNAPSHOT_MSEC: i32 = 50;
/// Default server simulation frame rate (`sv_fps`).
pub const DEFAULT_SV_FPS: i32 = 20;
/// Default client `cl_maxpackets` value.
pub const DEFAULT_MAX_PACKETS: i32 = 30;
/// Minimum clamped `cl_maxpackets` value (`CL_ReadyToSendPacket`).
pub const MIN_MAX_PACKETS: i32 = 15;
/// Maximum clamped `cl_maxpackets` value (`CL_ReadyToSendPacket`).
pub const MAX_MAX_PACKETS: i32 = 125;
/// Default challenge validity window in milliseconds (30 seconds).
pub const DEFAULT_CHALLENGE_TIMEOUT_MS: i32 = 30_000;
/// Default per-address `getchallenge` leaky-bucket burst (`SVC_RateLimitAddress`).
pub const DEFAULT_ADDR_RATE_BURST: i32 = 10;
/// Default per-address `getchallenge` leaky-bucket period in milliseconds.
pub const DEFAULT_ADDR_RATE_PERIOD_MS: i32 = 1000;
/// Default global outbound `getchallenge` leaky-bucket burst (`outboundLeakyBucket`).
pub const DEFAULT_OUTBOUND_RATE_BURST: i32 = 10;
/// Default global outbound `getchallenge` leaky-bucket period in milliseconds.
pub const DEFAULT_OUTBOUND_RATE_PERIOD_MS: i32 = 100;
/// Fallback name used when userinfo `name` is empty after sanitization.
pub const UNNAMED_PLAYER: &str = "UnnamedPlayer";

const MAX_RELIABLE_COMMANDS_I32: i32 = 64;
const RELIABLE_COMMAND_MASK: i32 = MAX_RELIABLE_COMMANDS_I32 - 1;
const PACKET_MASK_I32: i32 = 31;
const MAX_PACKET_USERCMDS_I32: i32 = 32;
const MAX_RATE_BUCKETS: usize = 16_384;
const MAX_PING: i32 = 999;

/// Client slot lifecycle state (`clientState_t` in `code/server/server.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ClientState {
    /// Slot is unused and available for a new connection (`CS_FREE`).
    #[default]
    Free = 0,
    /// Client has disconnected; slot is held briefly to finish reliable delivery (`CS_ZOMBIE`).
    Zombie = 1,
    /// Client passed `connect` handshake but has not yet received a gamestate (`CS_CONNECTED`).
    Connected = 2,
    /// Gamestate has been sent; awaiting the client's first `UserCmd` (`CS_PRIMED`).
    Primed = 3,
    /// Client is actively participating in the game world (`CS_ACTIVE`).
    Active = 4,
}

/// Netchan protocol compatibility mode (`compat` in `code/server/server.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ProtocolCompat {
    /// Modern ioquake3 netchan with per-packet checksum (`compat = qfalse`).
    #[default]
    Modern,
    /// Legacy protocol 68 compatibility mode (`compat = qtrue`).
    Legacy,
}

/// Whether LAN clients bypass the userinfo `rate` clamp (`sv_lanForceRate`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum LanForceRate {
    /// Always honor and clamp the `rate` userinfo key (`1000..=90000`).
    #[default]
    Disabled,
    /// Force [`LAN_RATE`] (`99999`) for LAN addresses.
    Enabled,
}

/// Whether a client movement command requests delta-compressed snapshots.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MoveDeltaMode {
    /// `CLC_MOVE`: delta-compress subsequent snapshots from `message_acknowledge`.
    Delta,
    /// `CLC_MOVENODELTA`: request a full uncompressed snapshot (`delta_message = -1`).
    NoDelta,
}

/// Configuration knobs for [`SvClient::update_userinfo_with_config`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UserinfoConfig {
    /// Server frame rate (`sv_fps`) used to cap client `snaps`.
    pub sv_fps: i32,
    /// Whether LAN addresses force [`LAN_RATE`].
    pub lan_force_rate: LanForceRate,
}

impl Default for UserinfoConfig {
    fn default() -> Self {
        Self {
            sv_fps: DEFAULT_SV_FPS,
            lan_force_rate: LanForceRate::Disabled,
        }
    }
}

/// Parameters for initializing an [`SvClient`] during `SV_DirectConnect`.
#[derive(Clone, Copy, Debug)]
pub struct ConnectParams<'a> {
    /// Remote client address.
    pub addr: NetAdr,
    /// Client `qport` value from userinfo.
    pub qport: i32,
    /// Verified handshake challenge number.
    pub challenge: i32,
    /// Raw `\key\value` userinfo string.
    pub userinfo: &'a str,
    /// Current server time in milliseconds.
    pub time_ms: i32,
    /// Netchan protocol compatibility mode.
    pub compat: ProtocolCompat,
}

/// Parsed fields from an incoming `connect` OOB userinfo string (`SV_DirectConnect`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectRequest {
    /// Protocol version advertised by the client.
    pub protocol: i32,
    /// Challenge token echoed by the client.
    pub challenge: i32,
    /// Client `qport` disambiguating clients behind NAT.
    pub qport: i32,
    /// Optional private-slot password.
    pub password: String,
    /// Raw userinfo string.
    pub userinfo: String,
}

/// Errors validating an incoming `connect` OOB request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConnectError {
    /// Client protocol version did not match the server's expected protocol.
    ProtocolMismatch {
        /// Server's expected protocol version.
        expected: i32,
        /// Protocol version reported by the client.
        got: i32,
    },
    /// Userinfo exceeded [`MAX_INFO_STRING`] once server-supplied fields were accounted for.
    UserinfoTooLong,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProtocolMismatch { expected, got } => {
                write!(
                    f,
                    "Server uses protocol version {expected} (yours is {got})."
                )
            }
            Self::UserinfoTooLong => f.write_str("Userinfo string length exceeded."),
        }
    }
}

impl std::error::Error for ConnectError {}

/// Parse and validate a `connect` userinfo string (`SV_DirectConnect`).
///
/// # Errors
///
/// Returns [`ConnectError::UserinfoTooLong`] if `userinfo` exceeds `MAX_INFO_STRING - 1`
/// bytes, or [`ConnectError::ProtocolMismatch`] if the `"protocol"` key does not equal
/// `expected_protocol`.
pub fn parse_connect_request(
    userinfo: &str,
    expected_protocol: i32,
) -> Result<ConnectRequest, ConnectError> {
    if userinfo.len() >= MAX_INFO_STRING {
        return Err(ConnectError::UserinfoTooLong);
    }
    let bytes = userinfo.as_bytes();
    let protocol = info_value_for_key(bytes, b"protocol").map_or(0, |val| c_atoi(&val));
    if protocol != expected_protocol {
        return Err(ConnectError::ProtocolMismatch {
            expected: expected_protocol,
            got: protocol,
        });
    }
    let challenge = info_value_for_key(bytes, b"challenge").map_or(0, |val| c_atoi(&val));
    let qport = info_value_for_key(bytes, b"qport").map_or(0, |val| c_atoi(&val));
    let password = info_value_for_key(bytes, b"password")
        .map_or_default(|val| String::from_utf8_lossy(&val).into_owned());

    Ok(ConnectRequest {
        protocol,
        challenge,
        qport,
        password,
        userinfo: userinfo.to_owned(),
    })
}

/// Pending connection challenge entry (`challenge_t` in `code/server/server.h`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Challenge {
    /// Remote client address.
    pub addr: NetAdr,
    /// Server-generated challenge number.
    pub challenge: i32,
    /// Client-supplied challenge nonce.
    pub client_challenge: i32,
    /// Server timestamp (ms) when this challenge was last issued/refreshed.
    pub time: i32,
    /// Server timestamp (ms) when the challenge response was sent (used for ping check).
    pub ping_time: i32,
    /// Server timestamp (ms) when this address first requested a challenge.
    pub first_time: i32,
    /// Whether this challenge was refused due to ping/policy rejection.
    pub was_refused: bool,
    /// Whether a client has already connected with this challenge.
    pub connected: bool,
}

/// Result returned by [`ChallengeTable::verify_challenge`] upon success.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedChallenge {
    /// Verified challenge record (with `connected == true`).
    pub challenge: Challenge,
    /// Measured challenge round-trip time in milliseconds (`now_ms - ping_time`).
    pub ping_ms: i32,
}

/// Errors returned by [`ChallengeTable`] operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChallengeError {
    /// Request rejected by per-address or outbound leaky-bucket rate limiting.
    RateLimited,
    /// Source address was invalid (`NetAdrType::Bad`).
    InvalidAddress,
    /// No challenge matching `(addr, challenge)` exists in the table.
    NotFound,
    /// Matching challenge has expired.
    Expired,
    /// Matching challenge was previously refused.
    Refused,
    /// Matching challenge was already consumed by an earlier `connect`.
    AlreadyConnected,
    /// Measured challenge ping fell below `sv_minPing`.
    PingTooLow {
        /// Measured ping in milliseconds.
        ping_ms: i32,
        /// Minimum allowed ping in milliseconds.
        min_ping: i32,
    },
    /// Measured challenge ping exceeded `sv_maxPing`.
    PingTooHigh {
        /// Measured ping in milliseconds.
        ping_ms: i32,
        /// Maximum allowed ping in milliseconds.
        max_ping: i32,
    },
}

impl fmt::Display for ChallengeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited => f.write_str("SV_GetChallenge: rate limit exceeded"),
            Self::InvalidAddress => f.write_str("SV_GetChallenge: invalid remote address"),
            Self::NotFound => f.write_str("No or bad challenge for your address."),
            Self::Expired => f.write_str("Challenge expired."),
            Self::Refused => f.write_str("Challenge previously refused."),
            Self::AlreadyConnected => f.write_str("Challenge already used."),
            Self::PingTooLow { ping_ms, min_ping } => {
                write!(
                    f,
                    "Server is for high pings only ({ping_ms}ms < {min_ping}ms)."
                )
            }
            Self::PingTooHigh { ping_ms, max_ping } => {
                write!(
                    f,
                    "Server is for low pings only ({ping_ms}ms > {max_ping}ms)."
                )
            }
        }
    }
}

impl std::error::Error for ChallengeError {}

/// Leaky-bucket rate-limit parameters (`SVC_RateLimit` in `code/server/sv_main.c`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RateLimitSpec {
    /// Maximum burst tokens allowed (`0` disables the limiter).
    pub burst: i32,
    /// Token refill period in milliseconds (`<= 0` disables the limiter).
    pub period_ms: i32,
}

impl RateLimitSpec {
    /// Disabled rate limiter (never rejects).
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            burst: 0,
            period_ms: 0,
        }
    }

    const fn is_enabled(self) -> bool {
        self.burst > 0 && self.period_ms > 0
    }
}

/// Configuration for [`ChallengeTable`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChallengeConfig {
    /// Maximum challenge lifetime in milliseconds.
    pub timeout_ms: i32,
    /// Per-address leaky-bucket limit (default: 10 requests per 1000ms).
    pub per_addr_limit: RateLimitSpec,
    /// Global outbound leaky-bucket limit (default: 10 requests per 100ms).
    pub outbound_limit: RateLimitSpec,
    /// Optional `sv_minPing` rejection threshold (`0` disables check).
    pub min_ping: i32,
    /// Optional `sv_maxPing` rejection threshold (`0` disables check).
    pub max_ping: i32,
}

impl Default for ChallengeConfig {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_CHALLENGE_TIMEOUT_MS,
            per_addr_limit: RateLimitSpec {
                burst: DEFAULT_ADDR_RATE_BURST,
                period_ms: DEFAULT_ADDR_RATE_PERIOD_MS,
            },
            outbound_limit: RateLimitSpec {
                burst: DEFAULT_OUTBOUND_RATE_BURST,
                period_ms: DEFAULT_OUTBOUND_RATE_PERIOD_MS,
            },
            min_ping: 0,
            max_ping: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct LeakyBucket {
    last_time: i32,
    burst: i32,
}

impl LeakyBucket {
    /// Port of `SVC_RateLimit`; returns `true` when the request is rate-limited.
    fn check(&mut self, now_ms: i32, spec: RateLimitSpec) -> bool {
        if !spec.is_enabled() {
            return false;
        }
        let interval = now_ms.wrapping_sub(self.last_time);
        if interval < 0 {
            self.burst = 0;
            self.last_time = now_ms;
        } else {
            let expired = interval / spec.period_ms;
            let remainder = interval % spec.period_ms;
            if expired > self.burst {
                self.burst = 0;
                self.last_time = now_ms;
            } else {
                self.burst -= expired;
                self.last_time = now_ms.wrapping_sub(remainder);
            }
        }
        if self.burst < spec.burst {
            self.burst += 1;
            false
        } else {
            true
        }
    }

    fn is_expired(self, now_ms: i32, spec: RateLimitSpec) -> bool {
        if !spec.is_enabled() {
            return true;
        }
        let interval = now_ms.wrapping_sub(self.last_time);
        let window = spec.burst.saturating_mul(spec.period_ms);
        interval < 0 || interval > window
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum RateLimitKey {
    Ipv4([u8; 4]),
    Ipv6([u8; 16]),
    Loopback,
    Other,
}

impl RateLimitKey {
    const fn from_addr(addr: NetAdr) -> Self {
        match addr.kind {
            NetAdrType::Ip => Self::Ipv4(addr.ip),
            NetAdrType::Ip6 => Self::Ipv6(addr.ip6),
            NetAdrType::Loopback => Self::Loopback,
            _ => Self::Other,
        }
    }
}

/// Fixed-capacity challenge table (`svs.challenges[MAX_CHALLENGES]`) with expiry cleanup
/// and leaky-bucket rate limiting matching `SV_GetChallenge` and `SV_DirectConnect`.
#[derive(Clone, Debug)]
pub struct ChallengeTable {
    entries: Vec<Challenge>,
    config: ChallengeConfig,
    addr_buckets: HashMap<RateLimitKey, LeakyBucket>,
    outbound_bucket: LeakyBucket,
    rng_state: u64,
}

impl Default for ChallengeTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ChallengeTable {
    /// Create a challenge table with default ioquake3 rate limits and timeout.
    #[must_use]
    pub fn new() -> Self {
        let seed = RandomState::new().hash_one(0x517c_c1b7_2722_0a95_u64);
        Self::with_config(ChallengeConfig::default(), seed)
    }

    /// Create a challenge table with an explicit PRNG seed for deterministic testing.
    #[must_use]
    pub fn with_seed(seed: u64) -> Self {
        Self::with_config(ChallengeConfig::default(), seed)
    }

    /// Create a challenge table with custom configuration and explicit PRNG seed.
    #[must_use]
    pub fn with_config(config: ChallengeConfig, seed: u64) -> Self {
        let rng_state = if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        };
        Self {
            entries: vec![Challenge::default(); MAX_CHALLENGES],
            config,
            addr_buckets: HashMap::new(),
            outbound_bucket: LeakyBucket::default(),
            rng_state,
        }
    }

    /// Current challenge table configuration.
    #[must_use]
    pub const fn config(&self) -> ChallengeConfig {
        self.config
    }

    /// Read-only view of all [`MAX_CHALLENGES`] challenge slots.
    #[must_use]
    pub fn entries(&self) -> &[Challenge] {
        &self.entries
    }

    /// Number of currently populated challenge slots.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.addr.kind != NetAdrType::Bad)
            .count()
    }

    /// Look up the most recent challenge entry for `addr`.
    #[must_use]
    pub fn find_by_addr(&self, addr: NetAdr) -> Option<&Challenge> {
        if addr.kind == NetAdrType::Bad {
            return None;
        }
        self.entries
            .iter()
            .filter(|entry| {
                entry.addr.kind != NetAdrType::Bad && NetAdr::compare_adr(addr, entry.addr)
            })
            .max_by_key(|entry| entry.time)
    }

    /// Format the OOB `challengeResponse` payload sent to a client (`SV_GetChallenge`).
    #[must_use]
    pub fn format_challenge_response(challenge: &Challenge, protocol: i32) -> String {
        format!(
            "challengeResponse {} {} {}",
            challenge.challenge, challenge.client_challenge, protocol
        )
    }

    /// Allocate or refresh a challenge for `addr` (`SV_GetChallenge`).
    ///
    /// - Enforces per-address and global outbound leaky-bucket rate limits.
    /// - If a non-expired, unconnected challenge already exists for `addr`, refreshes it
    ///   in place with a brand new challenge token while preserving `first_time`.
    /// - Otherwise uses the first free/expired slot, or evicts the oldest slot if full.
    ///
    /// # Errors
    ///
    /// Returns [`ChallengeError::InvalidAddress`] if `addr.kind == NetAdrType::Bad`, or
    /// [`ChallengeError::RateLimited`] if either rate limiter rejects the request.
    pub fn get_challenge(
        &mut self,
        addr: NetAdr,
        client_challenge: i32,
        now_ms: i32,
    ) -> Result<Challenge, ChallengeError> {
        if addr.kind == NetAdrType::Bad {
            return Err(ChallengeError::InvalidAddress);
        }

        if self.check_per_addr_rate_limit(addr, now_ms) {
            return Err(ChallengeError::RateLimited);
        }
        if self
            .outbound_bucket
            .check(now_ms, self.config.outbound_limit)
        {
            return Err(ChallengeError::RateLimited);
        }

        // Refresh an existing active, unconnected challenge for this exact address.
        let mut existing_idx = None;
        let mut free_idx = None;
        let mut oldest_idx = 0_usize;
        let mut oldest_time = i32::MAX;

        for (idx, entry) in self.entries.iter().enumerate() {
            let is_empty_or_expired =
                entry.addr.kind == NetAdrType::Bad || self.is_entry_expired(entry, now_ms);
            if is_empty_or_expired {
                if free_idx.is_none() {
                    free_idx = Some(idx);
                }
                continue;
            }
            if !entry.connected && NetAdr::compare_adr(addr, entry.addr) {
                existing_idx = Some(idx);
                break;
            }
            if entry.time < oldest_time {
                oldest_time = entry.time;
                oldest_idx = idx;
            }
        }

        if let Some(idx) = existing_idx {
            let prev_token = self.entries[idx].challenge;
            let token = self.next_challenge_token(now_ms, Some(prev_token), addr);
            let entry = &mut self.entries[idx];
            entry.challenge = token;
            entry.client_challenge = client_challenge;
            entry.time = now_ms;
            entry.ping_time = now_ms;
            entry.was_refused = false;
            return Ok(*entry);
        }

        let target_idx = free_idx.unwrap_or(oldest_idx);
        let token = self.next_challenge_token(now_ms, None, addr);
        let new_entry = Challenge {
            addr,
            challenge: token,
            client_challenge,
            time: now_ms,
            ping_time: now_ms,
            first_time: now_ms,
            was_refused: false,
            connected: false,
        };
        if let Some(slot) = self.entries.get_mut(target_idx) {
            *slot = new_entry;
        }
        Ok(new_entry)
    }

    /// Verify a client's challenge during `connect` (`SV_DirectConnect`).
    ///
    /// Marks the matching challenge as `connected = true` on success and returns the
    /// verified record along with the measured challenge ping in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns [`ChallengeError::NotFound`] if no matching `(addr, challenge)` exists,
    /// [`ChallengeError::Refused`] if previously refused, [`ChallengeError::AlreadyConnected`]
    /// if already consumed, [`ChallengeError::Expired`] if past `timeout_ms`, or
    /// [`ChallengeError::PingTooLow`] / [`ChallengeError::PingTooHigh`] if ping limits fail
    /// for a non-LAN address.
    pub fn verify_challenge(
        &mut self,
        addr: NetAdr,
        challenge: i32,
        now_ms: i32,
    ) -> Result<VerifiedChallenge, ChallengeError> {
        if addr.kind == NetAdrType::Bad || challenge == 0 {
            return Err(ChallengeError::NotFound);
        }

        let Some(idx) = self.entries.iter().position(|entry| {
            entry.addr.kind != NetAdrType::Bad
                && NetAdr::compare_adr(addr, entry.addr)
                && entry.challenge == challenge
        }) else {
            return Err(ChallengeError::NotFound);
        };

        if self.entries[idx].was_refused {
            return Err(ChallengeError::Refused);
        }
        if self.entries[idx].connected {
            return Err(ChallengeError::AlreadyConnected);
        }
        if self.is_entry_expired(&self.entries[idx], now_ms) {
            self.entries[idx] = Challenge::default();
            return Err(ChallengeError::Expired);
        }

        let ping_ms = now_ms.saturating_sub(self.entries[idx].ping_time).max(0);
        if !addr.is_lan_address() {
            if self.config.min_ping > 0 && ping_ms < self.config.min_ping {
                self.entries[idx].was_refused = true;
                return Err(ChallengeError::PingTooLow {
                    ping_ms,
                    min_ping: self.config.min_ping,
                });
            }
            if self.config.max_ping > 0 && ping_ms > self.config.max_ping {
                self.entries[idx].was_refused = true;
                return Err(ChallengeError::PingTooHigh {
                    ping_ms,
                    max_ping: self.config.max_ping,
                });
            }
        }

        self.entries[idx].connected = true;
        Ok(VerifiedChallenge {
            challenge: self.entries[idx],
            ping_ms,
        })
    }

    /// Clear all challenge entries that have expired as of `now_ms`.
    /// Returns the number of slots reclaimed.
    pub fn purge_expired(&mut self, now_ms: i32) -> usize {
        let mut removed = 0_usize;
        let timeout = self.config.timeout_ms;
        for entry in &mut self.entries {
            if entry.addr.kind == NetAdrType::Bad {
                continue;
            }
            let age = now_ms.wrapping_sub(entry.time);
            if age < 0 || age > timeout {
                *entry = Challenge::default();
                removed += 1;
            }
        }
        let limit = self.config.per_addr_limit;
        self.addr_buckets
            .retain(|_, bucket| !bucket.is_expired(now_ms, limit));
        removed
    }

    /// Remove any challenge entry associated with `addr` (called during `SV_DropClient`).
    /// Returns `true` if at least one entry was cleared.
    pub fn remove_addr(&mut self, addr: NetAdr) -> bool {
        if addr.kind == NetAdrType::Bad {
            return false;
        }
        let mut removed = false;
        for entry in &mut self.entries {
            if entry.addr.kind != NetAdrType::Bad && NetAdr::compare_adr(addr, entry.addr) {
                *entry = Challenge::default();
                removed = true;
            }
        }
        removed
    }

    fn is_entry_expired(&self, entry: &Challenge, now_ms: i32) -> bool {
        let age = now_ms.wrapping_sub(entry.time);
        age < 0 || age > self.config.timeout_ms
    }

    fn check_per_addr_rate_limit(&mut self, addr: NetAdr, now_ms: i32) -> bool {
        let spec = self.config.per_addr_limit;
        if !spec.is_enabled() {
            return false;
        }
        let key = RateLimitKey::from_addr(addr);
        if !self.addr_buckets.contains_key(&key) && self.addr_buckets.len() >= MAX_RATE_BUCKETS {
            self.addr_buckets
                .retain(|_, bucket| !bucket.is_expired(now_ms, spec));
            if self.addr_buckets.len() >= MAX_RATE_BUCKETS {
                return true;
            }
        }
        let bucket = self.addr_buckets.entry(key).or_insert(LeakyBucket {
            last_time: now_ms,
            burst: 0,
        });
        bucket.check(now_ms, spec)
    }

    fn next_challenge_token(&mut self, now_ms: i32, prev: Option<i32>, addr: NetAdr) -> i32 {
        loop {
            self.rng_state = self.rng_state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.rng_state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            let low = u32::try_from(z & 0xffff_ffff).unwrap_or(0);
            let token = low.cast_signed() ^ now_ms;
            if token == 0 || Some(token) == prev {
                continue;
            }
            let collides = self.entries.iter().any(|entry| {
                entry.addr.kind != NetAdrType::Bad
                    && NetAdr::compare_adr(addr, entry.addr)
                    && entry.challenge == token
            });
            if !collides {
                return token;
            }
        }
    }
}

/// Errors returned by [`SvClient::add_server_command`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReliableCommandError {
    /// Client has not yet reached [`ClientState::Primed`] (commands cannot be queued).
    ClientNotReady(ClientState),
    /// Command exceeded [`MAX_RELIABLE_COMMAND_LEN`] bytes (`SV_SendServerCommand` guard).
    CommandTooLong {
        /// Byte length of the rejected command.
        len: usize,
        /// Maximum permitted byte length.
        max: usize,
    },
    /// Queueing the command would overwrite an unacknowledged reliable command; the client
    /// was dropped to [`ClientState::Zombie`] with `"Server command overflow"`.
    Overflow,
}

impl fmt::Display for ReliableCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClientNotReady(state) => {
                write!(
                    f,
                    "SV_AddServerCommand: client in state {state:?} is not ready"
                )
            }
            Self::CommandTooLong { len, max } => {
                write!(
                    f,
                    "SV_SendServerCommand: command length {len} exceeds {max}"
                )
            }
            Self::Overflow => f.write_str("SV_AddServerCommand: Server command overflow"),
        }
    }
}

impl std::error::Error for ReliableCommandError {}

/// Errors returned while decoding a client packet in [`SvClient::parse_client_message`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientParseError {
    /// Packet bitstream ended before the current header field, command, or `UserCmd` finished.
    ReadPastEnd,
    /// `messageAcknowledge` header field was negative.
    InvalidMessageAcknowledge(i32),
    /// `reliableAcknowledge` was outside `[reliable_sequence - MAX_RELIABLE_COMMANDS + 1, reliable_sequence]`.
    InvalidReliableAcknowledge {
        /// Acknowledged sequence sent by the client.
        reliable_acknowledge: i32,
        /// Current reliable server command sequence.
        reliable_sequence: i32,
    },
    /// Client reliable command sequence skipped ahead (`seq > last_client_command + 1`).
    LostClientCommands {
        /// Expected next reliable command sequence.
        expected: i32,
        /// Sequence number received from the client.
        got: i32,
    },
    /// `CLC_MOVE` / `CLC_MOVENODELTA` command count was `< 1` or `> MAX_PACKET_USERCMDS`.
    InvalidCommandCount(i32),
    /// Encountered an unknown or invalid `clc_*` opcode byte.
    BadClientCommand(i32),
}

impl fmt::Display for ClientParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadPastEnd => f.write_str("SV_ExecuteClientMessage: read past end of message"),
            Self::InvalidMessageAcknowledge(ack) => {
                write!(
                    f,
                    "SV_ExecuteClientMessage: invalid messageAcknowledge {ack}"
                )
            }
            Self::InvalidReliableAcknowledge {
                reliable_acknowledge,
                reliable_sequence,
            } => write!(
                f,
                "SV_ExecuteClientMessage: invalid reliableAcknowledge {reliable_acknowledge} (server at {reliable_sequence})"
            ),
            Self::LostClientCommands { expected, got } => write!(
                f,
                "SV_ClientCommand: lost reliable commands (expected {expected}, got {got})"
            ),
            Self::InvalidCommandCount(count) => {
                write!(f, "SV_UserMove: invalid cmdCount {count}")
            }
            Self::BadClientCommand(cmd) => {
                write!(f, "SV_ExecuteClientMessage: bad command byte {cmd}")
            }
        }
    }
}

impl std::error::Error for ClientParseError {}

/// Decoded contents of a single client packet returned by [`SvClient::parse_client_message`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClientPacketOutcome {
    /// Server map instance identifier echoed by the client (`serverId`).
    pub server_id: i32,
    /// Last outgoing server message sequence acknowledged by the client (`messageAcknowledge`).
    pub message_acknowledge: i32,
    /// Last reliable server command sequence acknowledged by the client (`reliableAcknowledge`).
    pub reliable_acknowledge: i32,
    /// Newly accepted `(sequence, command)` reliable client commands.
    pub client_commands: Vec<(i32, String)>,
    /// All decoded `UserCmd` entries contained in this packet (including packetdup backups).
    pub usercmds: Vec<UserCmd>,
    /// Non-duplicate `UserCmd` entries ready for `SV_ClientThink`.
    pub new_usercmds: Vec<UserCmd>,
    /// Delta compression mode requested by a movement block, if present.
    pub move_mode: Option<MoveDeltaMode>,
    /// Number of `CLC_NOP` bytes skipped.
    pub nop_count: usize,
    /// Protocol 71 `CLC_VOIP_OPUS` packets decoded from this client message.
    pub voip_packets: Vec<ClientVoipPacket>,
}

/// One entry in [`SvClient::frames`] (`clientSnapshot_t` history slot).
#[derive(Clone, Debug, PartialEq)]
pub struct ClientFrame {
    /// Snapshot data transmitted in this frame.
    pub snapshot: ClientSnapshot,
    /// Server time (ms) when this frame was sent (`messageSent`).
    pub message_sent: i32,
    /// Server time (ms) when the client acknowledged this frame (`messageAcked`), or `-1`.
    pub message_acked: i32,
    /// Wire length in bytes of the transmitted snapshot message (`messageSize`).
    pub message_size: i32,
}

impl Default for ClientFrame {
    fn default() -> Self {
        Self {
            snapshot: ClientSnapshot::default(),
            message_sent: 0,
            message_acked: -1,
            message_size: 0,
        }
    }
}

/// Server-side representation of a single client slot (`client_t` in `code/server/server.h`).
#[derive(Debug)]
pub struct SvClient {
    /// Lifecycle state (`Free`, `Zombie`, `Connected`, `Primed`, `Active`).
    pub state: ClientState,
    /// Remote client address.
    pub addr: NetAdr,
    /// Packet sequencing and fragmentation channel.
    pub netchan: NetChan,
    /// Raw `\key\value` userinfo string.
    pub userinfo: String,
    /// Sanitized player name extracted from userinfo.
    pub name: String,
    /// Clamped client download rate in bytes/second.
    pub rate: i32,
    /// Desired interval between snapshots in milliseconds (`1000 / snaps`).
    pub snapshot_msec: i32,
    /// Clamped client `cl_maxpackets` preference (`15..=125`).
    pub max_packets: i32,
    /// Server time (ms) of the last received packet (`lastPacketTime`).
    pub last_packet_time: i32,
    /// Server time (ms) when the connection started (`lastConnectTime`).
    pub last_connect_time: i32,
    /// Server time (ms) of the last sent snapshot (`lastSnapshotTime`).
    pub last_snapshot_time: i32,
    /// Server time (ms) when the next flood-protected reliable command is allowed.
    pub next_reliable_time: i32,
    /// Consecutive timeout check ticks exceeded.
    pub timeout_count: i32,
    /// 64-slot reliable server command ring buffer (`reliableCommands`).
    pub reliable_commands: Vec<String>,
    /// Sequence number of the last added reliable server command (`reliableSequence`).
    pub reliable_sequence: i32,
    /// Sequence number of the last acknowledged reliable server command (`reliableAcknowledge`).
    pub reliable_acknowledge: i32,
    /// Sequence number of the last sent reliable server command (`reliableSent`).
    pub reliable_sent: i32,
    /// Last outgoing server packet sequence acknowledged by the client (`messageAcknowledge`).
    pub message_acknowledge: i32,
    /// Frame sequence number used for snapshot delta compression, or `-1` (`deltaMessage`).
    pub delta_message: i32,
    /// Netchan outgoing sequence of the last sent gamestate, or `-1` (`gamestateMessageNum`).
    pub gamestate_message_num: i32,
    /// Handshake challenge value for this client.
    pub challenge: i32,
    /// Pure checksum feed sent in the client's gamestate (XOR key input for `UserCmd` decoding).
    pub checksum_feed: i32,
    /// Most recent executed movement command (`lastUsercmd`).
    pub last_usercmd: UserCmd,
    /// Sequence number of the last received reliable client command (`lastClientCommand`).
    pub last_client_command: i32,
    /// Text of the last received reliable client command (`lastClientCommandString`).
    pub last_client_command_string: String,
    /// 32-slot snapshot history ring buffer (`frames[PACKET_BACKUP]`).
    pub frames: Vec<ClientFrame>,
    /// Calculated client round-trip ping in milliseconds (`0..=999`).
    pub ping: i32,
    /// Pure client authentication state (`pureAuthentic`).
    pub pure_authentic: i32,
    /// Whether the client has sent a `cp` pure checksum verification command (`gotCP`).
    pub got_cp: bool,
    /// Whether the previous snapshot was rate-delayed (`rateDelayed`).
    pub rate_delayed: bool,
    has_received_usercmd: bool,
}

impl Default for SvClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SvClient {
    /// Create a freshly initialized [`ClientState::Free`] client slot with 64 reliable
    /// command slots and 32 snapshot history slots.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: ClientState::Free,
            addr: NetAdr::default(),
            netchan: NetChan::new(),
            userinfo: String::new(),
            name: String::new(),
            rate: DEFAULT_RATE,
            snapshot_msec: DEFAULT_SNAPSHOT_MSEC,
            max_packets: DEFAULT_MAX_PACKETS,
            last_packet_time: 0,
            last_connect_time: 0,
            last_snapshot_time: 0,
            next_reliable_time: 0,
            timeout_count: 0,
            reliable_commands: vec![String::new(); MAX_RELIABLE_COMMANDS],
            reliable_sequence: 0,
            reliable_acknowledge: 0,
            reliable_sent: 0,
            message_acknowledge: 0,
            delta_message: -1,
            gamestate_message_num: -1,
            challenge: 0,
            checksum_feed: 0,
            last_usercmd: UserCmd::default(),
            last_client_command: 0,
            last_client_command_string: String::new(),
            frames: vec![ClientFrame::default(); PACKET_BACKUP],
            ping: MAX_PING,
            pure_authentic: 0,
            got_cp: false,
            rate_delayed: false,
            has_received_usercmd: false,
        }
    }

    /// Initialize this client slot for a newly accepted connection (`SV_DirectConnect`).
    pub fn connect(&mut self, params: ConnectParams<'_>) {
        *self = Self::new();
        self.addr = params.addr;
        self.challenge = params.challenge;
        self.netchan.setup(
            NetSrc::Server,
            params.addr,
            params.qport,
            params.challenge,
            params.compat == ProtocolCompat::Legacy,
        );
        self.state = ClientState::Connected;
        self.last_snapshot_time = 0;
        self.last_packet_time = params.time_ms;
        self.last_connect_time = params.time_ms;
        self.gamestate_message_num = -1;
        self.delta_message = -1;
        self.update_userinfo(params.userinfo);
    }

    /// Transition a primed client into the game world (`SV_ClientEnterWorld`).
    pub fn enter_world(&mut self, initial_cmd: Option<UserCmd>) {
        self.state = ClientState::Active;
        self.delta_message = -1;
        self.last_snapshot_time = 0;
        if let Some(cmd) = initial_cmd {
            self.last_usercmd = cmd;
            self.has_received_usercmd = true;
        } else {
            self.last_usercmd = UserCmd::default();
            self.has_received_usercmd = false;
        }
    }

    /// Queue a reliable server command into the 64-slot ring buffer (`SV_AddServerCommand`).
    ///
    /// Bumps `reliable_sequence` and returns the assigned sequence number. If queueing would
    /// overwrite an unacknowledged command (`reliable_sequence - reliable_acknowledge == 65`),
    /// drops the client with `"Server command overflow"` and returns
    /// [`ReliableCommandError::Overflow`].
    ///
    /// # Errors
    ///
    /// Returns [`ReliableCommandError::ClientNotReady`] if `state < ClientState::Primed`,
    /// [`ReliableCommandError::CommandTooLong`] if `cmd.len() > MAX_RELIABLE_COMMAND_LEN`,
    /// or [`ReliableCommandError::Overflow`] if the reliable window is full.
    pub fn add_server_command(&mut self, cmd: &str) -> Result<i32, ReliableCommandError> {
        if self.state < ClientState::Primed {
            return Err(ReliableCommandError::ClientNotReady(self.state));
        }
        if cmd.len() > MAX_RELIABLE_COMMAND_LEN {
            return Err(ReliableCommandError::CommandTooLong {
                len: cmd.len(),
                max: MAX_RELIABLE_COMMAND_LEN,
            });
        }

        self.ensure_buffers();
        let next_seq = self.reliable_sequence.wrapping_add(1);
        let pending = next_seq.wrapping_sub(self.reliable_acknowledge);
        if !(1..=MAX_RELIABLE_COMMANDS_I32).contains(&pending) {
            self.drop_client("Server command overflow", self.last_packet_time);
            return Err(ReliableCommandError::Overflow);
        }

        self.reliable_sequence = next_seq;
        let slot = reliable_command_slot(next_seq);
        if let Some(entry) = self.reliable_commands.get_mut(slot) {
            cmd.clone_into(entry);
        }
        Ok(next_seq)
    }

    /// Return all currently unacknowledged reliable server commands in sequence order.
    #[must_use]
    pub fn pending_server_commands(&self) -> Vec<(i32, &str)> {
        let pending = self
            .reliable_sequence
            .wrapping_sub(self.reliable_acknowledge);
        if pending <= 0 {
            return Vec::new();
        }
        let count = pending.min(MAX_RELIABLE_COMMANDS_I32);
        let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for offset in 1..=count {
            let seq = self.reliable_acknowledge.wrapping_add(offset);
            let slot = reliable_command_slot(seq);
            let text = self.reliable_commands.get(slot).map_or("", String::as_str);
            out.push((seq, text));
        }
        out
    }

    /// Write all unacknowledged reliable server commands into `msg`
    /// (`SV_UpdateServerCommandsToClient`).
    pub fn write_server_commands_to_msg(&mut self, msg: &mut Msg) {
        let pending = self
            .reliable_sequence
            .wrapping_sub(self.reliable_acknowledge);
        if pending > 0 {
            let count = pending.min(MAX_RELIABLE_COMMANDS_I32);
            for offset in 1..=count {
                let seq = self.reliable_acknowledge.wrapping_add(offset);
                let slot = reliable_command_slot(seq);
                let text = self.reliable_commands.get(slot).map_or("", String::as_str);
                msg.write_byte(SVC_SERVERCOMMAND);
                msg.write_long(seq);
                msg.write_string(text);
            }
        }
        self.reliable_sent = self.reliable_sequence;
    }

    /// Parse and apply a userinfo string using default server settings (`SV_UserinfoChanged`).
    ///
    /// Extracts sanitized `name`, clamps `rate` (`1000..=90000`, default `3000`), converts
    /// `snaps` to `snapshot_msec` (`1000 / snaps.clamp(1, 20)`, default `50`), clamps
    /// `cl_maxpackets` (`15..=125`, default `30`), normalizes `handicap`, and preserves `ip`.
    pub fn update_userinfo(&mut self, info: &str) {
        self.update_userinfo_with_config(info, UserinfoConfig::default());
    }

    /// Parse and apply a userinfo string with explicit [`UserinfoConfig`].
    pub fn update_userinfo_with_config(&mut self, info: &str, config: UserinfoConfig) {
        let truncated = truncate_utf8(info, MAX_INFO_STRING - 1);
        let mut info_bytes = truncated.as_bytes().to_vec();

        // Sanitized display name.
        let raw_name = info_value_for_key(&info_bytes, b"name").unwrap_or_default();
        self.name = sanitize_player_name(&raw_name);

        // Downstream bandwidth rate.
        if config.lan_force_rate == LanForceRate::Enabled && self.addr.is_lan_address() {
            self.rate = LAN_RATE;
        } else {
            let rate_val = info_value_for_key(&info_bytes, b"rate").unwrap_or_default();
            if rate_val.is_empty() {
                self.rate = DEFAULT_RATE;
            } else {
                self.rate = c_atoi(&rate_val).clamp(MIN_RATE, MAX_RATE);
            }
        }

        // Normalize out-of-range handicap values (`SV_UserinfoChanged`).
        let handicap_val = info_value_for_key(&info_bytes, b"handicap").unwrap_or_default();
        if !handicap_val.is_empty() {
            let handicap = c_atoi(&handicap_val);
            if handicap <= 0 || handicap > 100 || handicap_val.len() > 4 {
                let _ = info_set_value_for_key(&mut info_bytes, b"handicap", b"100");
            }
        }

        // Snapshot interval from `snaps`.
        let max_snaps = config.sv_fps.max(1);
        let snaps_val = info_value_for_key(&info_bytes, b"snaps").unwrap_or_default();
        let new_snapshot_msec = if snaps_val.is_empty() {
            DEFAULT_SNAPSHOT_MSEC
        } else {
            let snaps = c_atoi(&snaps_val).clamp(1, max_snaps);
            1000 / snaps
        };
        if new_snapshot_msec != self.snapshot_msec {
            self.last_snapshot_time = 0;
            self.snapshot_msec = new_snapshot_msec;
        }

        // Client packet rate preference (`cl_maxpackets`).
        let maxpackets_val = info_value_for_key(&info_bytes, b"cl_maxpackets").unwrap_or_default();
        self.max_packets = if maxpackets_val.is_empty() {
            DEFAULT_MAX_PACKETS
        } else {
            c_atoi(&maxpackets_val).clamp(MIN_MAX_PACKETS, MAX_MAX_PACKETS)
        };

        // Maintain authoritative `ip` key when client has a valid address.
        if self.addr.kind != NetAdrType::Bad {
            let ip_str = if self.addr.is_local_address() {
                "localhost".to_owned()
            } else {
                self.addr.adr_to_string()
            };
            if !ip_str.is_empty() {
                let _ = info_set_value_for_key(&mut info_bytes, b"ip", ip_str.as_bytes());
            }
        }

        self.userinfo = String::from_utf8_lossy(&info_bytes).into_owned();
    }

    /// Serialize a full gamestate server message matching `SV_SendClientGameState` +
    /// `SV_Netchan_Transmit` (exact wire format consumed by `cl_parse::ClientMessageParser`).
    ///
    /// Transitions the client to [`ClientState::Primed`], records `gamestate_message_num`
    /// and `checksum_feed`, flushes any pending reliable server commands, and writes:
    /// 1. `last_client_command` (`long`)
    /// 2. Pending `SVC_SERVERCOMMAND` entries
    /// 3. `SVC_GAMESTATE`, `reliable_sequence` (`long`)
    /// 4. Non-empty `SVC_CONFIGSTRING` entries (`short` index + `big_string`)
    /// 5. Non-zero `SVC_BASELINE` entries (`write_delta_entity` from zero baseline, forced)
    /// 6. Gamestate terminator `SVC_EOF`
    /// 7. `client_num` (`long`) and `checksum_feed` (`long`)
    /// 8. Message terminator `SVC_EOF`
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::CopyTooSmall`] if the serialized gamestate overflows
    /// [`MAX_MSGLEN`].
    pub fn write_gamestate_message(
        &mut self,
        configstrings: &[(usize, &str)],
        baselines: &[EntityState],
        client_num: i32,
        checksum_feed: i32,
    ) -> Result<Vec<u8>, MsgError> {
        self.state = ClientState::Primed;
        self.pure_authentic = 0;
        self.got_cp = false;
        self.gamestate_message_num = self.netchan.outgoing_sequence;
        self.checksum_feed = checksum_feed;

        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();

        msg.write_long(self.last_client_command);
        self.write_server_commands_to_msg(&mut msg);

        msg.write_byte(SVC_GAMESTATE);
        msg.write_long(self.reliable_sequence);

        for &(index, value) in configstrings {
            if value.is_empty() || index >= MAX_CONFIGSTRINGS {
                continue;
            }
            let idx_i32 = i32::try_from(index).unwrap_or(0);
            msg.write_byte(SVC_CONFIGSTRING);
            msg.write_short(idx_i32);
            msg.write_big_string(value);
        }

        let null_state = EntityState::default();
        for base in baselines {
            if base.number <= 0 || base.number >= MAX_GENTITIES {
                continue;
            }
            msg.write_byte(SVC_BASELINE);
            msg.write_delta_entity(&null_state, Some(base), true);
        }

        msg.write_byte(SVC_EOF);
        msg.write_long(client_num);
        msg.write_long(checksum_feed);
        msg.write_byte(SVC_EOF);

        if msg.overflowed() {
            return Err(MsgError::CopyTooSmall {
                length: MAX_MSGLEN,
                cursize: MAX_MSGLEN + 1,
            });
        }

        let len = usize::try_from(msg.cursize())
            .unwrap_or(0)
            .min(msg.data().len());
        Ok(msg.data()[..len].to_vec())
    }

    /// Parse a client-to-server Huffman bitstream payload (`SV_ExecuteClientMessage`).
    ///
    /// Decodes the header (`server_id`, `message_acknowledge`, `reliable_acknowledge`),
    /// optional `CLC_CLIENTCOMMAND` reliable strings, and optional `CLC_MOVE` /
    /// `CLC_MOVENODELTA` delta-encoded `UserCmd` streams. On success, updates
    /// `message_acknowledge`, `reliable_acknowledge`, `last_client_command`,
    /// `last_client_command_string`, `delta_message`, and `last_usercmd`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientParseError`] if the bitstream is truncated, contains invalid
    /// acknowledgement numbers, skips client reliable command sequences, specifies an
    /// out-of-range `UserCmd` count, or contains an unrecognized `clc_*` opcode.
    /// Client state is left unchanged on error.
    pub fn parse_client_message(
        &mut self,
        payload: &[u8],
    ) -> Result<ClientPacketOutcome, ClientParseError> {
        self.ensure_buffers();

        let mut msg = Msg::from_bytes(payload);
        msg.begin_reading();

        let server_id = msg.read_long();
        check_msg_overrun(&msg)?;

        let message_acknowledge = msg.read_long();
        check_msg_overrun(&msg)?;
        if message_acknowledge < 0 {
            return Err(ClientParseError::InvalidMessageAcknowledge(
                message_acknowledge,
            ));
        }

        let reliable_acknowledge = msg.read_long();
        check_msg_overrun(&msg)?;
        let reliable_diff = self.reliable_sequence.wrapping_sub(reliable_acknowledge);
        if !(0..MAX_RELIABLE_COMMANDS_I32).contains(&reliable_diff) {
            return Err(ClientParseError::InvalidReliableAcknowledge {
                reliable_acknowledge,
                reliable_sequence: self.reliable_sequence,
            });
        }

        let mut outcome = ClientPacketOutcome {
            server_id,
            message_acknowledge,
            reliable_acknowledge,
            ..ClientPacketOutcome::default()
        };

        let mut last_client_cmd = self.last_client_command;
        let mut last_client_cmd_str: Option<String> = None;

        let cmd_byte = loop {
            if msg.readcount() > msg.cursize() {
                return Err(ClientParseError::ReadPastEnd);
            }
            let byte = msg.read_byte();
            check_msg_overrun(&msg)?;

            match byte {
                CLC_NOP => {
                    outcome.nop_count += 1;
                }
                CLC_CLIENTCOMMAND => {
                    let seq = msg.read_long();
                    check_msg_overrun(&msg)?;
                    let text = msg.read_string();
                    check_msg_overrun(&msg)?;

                    if seq <= last_client_cmd {
                        continue;
                    }
                    let expected = last_client_cmd.wrapping_add(1);
                    if seq > expected {
                        return Err(ClientParseError::LostClientCommands { expected, got: seq });
                    }
                    last_client_cmd = seq;
                    last_client_cmd_str = Some(text.clone());
                    outcome.client_commands.push((seq, text));
                }
                other => break other,
            }
        };

        let cmd_byte = read_optional_client_voip(&mut msg, cmd_byte, &mut outcome)?;

        let mut next_delta_message = self.delta_message;
        let mut next_last_usercmd = self.last_usercmd;
        let mut next_has_received_usercmd = self.has_received_usercmd;

        match cmd_byte {
            CLC_EOF => {}
            CLC_MOVE | CLC_MOVENODELTA => {
                let mode = if cmd_byte == CLC_MOVE {
                    MoveDeltaMode::Delta
                } else {
                    MoveDeltaMode::NoDelta
                };
                let moves = self.decode_user_moves(
                    &mut msg,
                    mode,
                    message_acknowledge,
                    reliable_acknowledge,
                )?;
                outcome.move_mode = Some(mode);
                outcome.usercmds = moves.usercmds;
                outcome.new_usercmds = moves.new_usercmds;
                next_delta_message = moves.delta_message;
                next_last_usercmd = moves.last_usercmd;
                next_has_received_usercmd = moves.has_received_usercmd;
            }
            other => return Err(ClientParseError::BadClientCommand(other)),
        }

        // Commit all parsed state transitions atomically.
        self.message_acknowledge = message_acknowledge;
        self.reliable_acknowledge = reliable_acknowledge;
        self.last_client_command = last_client_cmd;
        if let Some(cmd_str) = last_client_cmd_str {
            self.last_client_command_string = cmd_str;
        }
        self.delta_message = next_delta_message;
        self.last_usercmd = next_last_usercmd;
        self.has_received_usercmd = next_has_received_usercmd;

        Ok(outcome)
    }

    fn decode_user_moves(
        &self,
        msg: &mut Msg,
        mode: MoveDeltaMode,
        message_acknowledge: i32,
        reliable_acknowledge: i32,
    ) -> Result<DecodedMoves, ClientParseError> {
        let delta_message = match mode {
            MoveDeltaMode::Delta => message_acknowledge,
            MoveDeltaMode::NoDelta => -1,
        };

        let cmd_count = msg.read_byte();
        check_msg_overrun(msg)?;
        if !(1..=MAX_PACKET_USERCMDS_I32).contains(&cmd_count) {
            return Err(ClientParseError::InvalidCommandCount(cmd_count));
        }

        let ack_slot = reliable_command_slot(reliable_acknowledge);
        let ack_cmd = self
            .reliable_commands
            .get(ack_slot)
            .map_or(&[][..], String::as_bytes);
        let key = self.checksum_feed ^ message_acknowledge ^ hash_key(ack_cmd, 32);

        let count_usize = usize::try_from(cmd_count).unwrap_or(0);
        let mut usercmds = Vec::with_capacity(count_usize);
        let mut old_cmd = UserCmd::default();
        for _ in 0..count_usize {
            let mut cmd = UserCmd::default();
            msg.read_delta_usercmd_key(key, &old_cmd, &mut cmd);
            check_msg_overrun(msg)?;
            usercmds.push(cmd);
            old_cmd = cmd;
        }

        let mut last_usercmd = self.last_usercmd;
        let mut has_received_usercmd = self.has_received_usercmd;
        let mut new_usercmds = Vec::new();
        if let Some(latest_cmd) = usercmds.last().copied() {
            let latest_time = latest_cmd.server_time;
            // Handle client serverTime resets (e.g., `CL_FirstSnapshot` locking onto `sv.time`
            // after an out-of-sync `CA_PRIMED` command, `CL_AdjustTimeDelta <RESET>`, or
            // `map_restart 0` resetting `sv.time`). Because `NetChan` already discards
            // out-of-order packets, `latest_time` moving >200ms backwards means a clock reset.
            if has_received_usercmd && latest_time < last_usercmd.server_time.saturating_sub(200) {
                has_received_usercmd = false;
            }
            if !has_received_usercmd && let Some(&first_cmd) = usercmds.first() {
                last_usercmd = first_cmd;
                has_received_usercmd = true;
                new_usercmds.push(first_cmd);
            }
            for &cmd in &usercmds {
                if cmd.server_time > latest_time {
                    continue;
                }
                if cmd.server_time <= last_usercmd.server_time {
                    continue;
                }
                last_usercmd = cmd;
                new_usercmds.push(cmd);
            }
        }

        Ok(DecodedMoves {
            delta_message,
            usercmds,
            new_usercmds,
            last_usercmd,
            has_received_usercmd,
        })
    }

    /// Parse a client packet and record receipt/acknowledgement timestamps (`time_ms`).
    ///
    /// # Errors
    ///
    /// Propagates any [`ClientParseError`] from [`Self::parse_client_message`].
    pub fn parse_client_message_at(
        &mut self,
        payload: &[u8],
        time_ms: i32,
    ) -> Result<ClientPacketOutcome, ClientParseError> {
        let outcome = self.parse_client_message(payload)?;
        self.last_packet_time = time_ms;
        if outcome.move_mode.is_some() {
            self.acknowledge_frame(outcome.message_acknowledge, time_ms);
        }
        Ok(outcome)
    }

    /// Record a transmitted snapshot frame in the 32-slot `frames` ring buffer
    /// (`SV_SendMessageToClient`).
    pub fn record_sent_frame(
        &mut self,
        sequence: i32,
        snapshot: ClientSnapshot,
        sent_time_ms: i32,
        message_size: i32,
    ) {
        self.ensure_buffers();
        let slot = frame_slot(sequence);
        if let Some(frame) = self.frames.get_mut(slot) {
            *frame = ClientFrame {
                snapshot,
                message_sent: sent_time_ms,
                message_acked: -1,
                message_size,
            };
        }
    }

    /// Record the client acknowledgement time for a previously sent snapshot frame.
    pub fn acknowledge_frame(&mut self, sequence: i32, ack_time_ms: i32) {
        self.ensure_buffers();
        let slot = frame_slot(sequence);
        if let Some(frame) = self.frames.get_mut(slot) {
            frame.message_acked = ack_time_ms;
        }
    }

    /// Recompute `self.ping` from acknowledged entries in `self.frames` (`SV_CalcPings`).
    pub fn calculate_ping(&mut self) -> i32 {
        if self.state != ClientState::Active {
            self.ping = MAX_PING;
            return self.ping;
        }
        if self.addr.kind == NetAdrType::Bot {
            self.ping = 0;
            return 0;
        }

        let mut total = 0_i64;
        let mut count = 0_i64;
        for frame in &self.frames {
            if frame.message_acked <= 0 {
                continue;
            }
            let delta = i64::from(frame.message_acked) - i64::from(frame.message_sent);
            total += delta;
            count += 1;
        }

        self.ping = if count == 0 {
            MAX_PING
        } else {
            let avg = total / count;
            i32::try_from(avg.clamp(0, i64::from(MAX_PING))).unwrap_or(MAX_PING)
        };
        self.ping
    }

    /// Drop the client (`SV_DropClient`): resets the reliable window to `reliable_acknowledge`,
    /// queues a `disconnect "<reason>"` reliable command, clears userinfo, records `time_ms`,
    /// and transitions to [`ClientState::Zombie`] (or [`ClientState::Free`] for bots).
    pub fn drop_client(&mut self, reason: &str, time_ms: i32) {
        if matches!(self.state, ClientState::Free | ClientState::Zombie) {
            return;
        }

        self.ensure_buffers();
        self.reliable_sequence = self.reliable_acknowledge;
        self.gamestate_message_num = -1;

        let disconnect_cmd = format_disconnect_command(reason);
        let next_seq = self.reliable_sequence.wrapping_add(1);
        self.reliable_sequence = next_seq;
        let slot = reliable_command_slot(next_seq);
        if let Some(entry) = self.reliable_commands.get_mut(slot) {
            *entry = disconnect_cmd;
        }

        self.userinfo.clear();
        self.last_packet_time = time_ms;
        self.state = if self.addr.kind == NetAdrType::Bot {
            ClientState::Free
        } else {
            ClientState::Zombie
        };
    }

    /// Expire a [`ClientState::Zombie`] client back to [`ClientState::Free`] once
    /// `zombie_timeout_ms` has elapsed since disconnect (`SV_CheckTimeouts`).
    /// Returns `true` if the client transitioned to [`ClientState::Free`].
    pub fn check_zombie_expiry(&mut self, now_ms: i32, zombie_timeout_ms: i32) -> bool {
        if self.state != ClientState::Zombie {
            return false;
        }
        if self.last_packet_time > now_ms {
            self.last_packet_time = now_ms;
        }
        if now_ms.wrapping_sub(self.last_packet_time) > zombie_timeout_ms {
            self.state = ClientState::Free;
            return true;
        }
        false
    }

    fn ensure_buffers(&mut self) {
        if self.reliable_commands.len() != MAX_RELIABLE_COMMANDS {
            self.reliable_commands
                .resize(MAX_RELIABLE_COMMANDS, String::new());
        }
        if self.frames.len() != PACKET_BACKUP {
            self.frames.resize(PACKET_BACKUP, ClientFrame::default());
        }
    }
}

struct DecodedMoves {
    delta_message: i32,
    usercmds: Vec<UserCmd>,
    new_usercmds: Vec<UserCmd>,
    last_usercmd: UserCmd,
    has_received_usercmd: bool,
}

fn reliable_command_slot(sequence: i32) -> usize {
    usize::try_from(sequence & RELIABLE_COMMAND_MASK).unwrap_or(0)
}

fn frame_slot(sequence: i32) -> usize {
    usize::try_from(sequence & PACKET_MASK_I32).unwrap_or(0)
}

fn check_msg_overrun(msg: &Msg) -> Result<(), ClientParseError> {
    if msg.readcount() > msg.cursize() {
        return Err(ClientParseError::ReadPastEnd);
    }
    Ok(())
}

fn format_disconnect_command(reason: &str) -> String {
    const PREFIX: &str = "disconnect \"";
    const SUFFIX: &str = "\"";
    let max_reason = MAX_RELIABLE_COMMAND_LEN.saturating_sub(PREFIX.len() + SUFFIX.len());
    let sanitized: String = reason
        .chars()
        .filter(|&c| c != '"' && c != '\n' && c != '\r')
        .collect();
    let trimmed = truncate_utf8(&sanitized, max_reason);
    format!("{PREFIX}{trimmed}{SUFFIX}")
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn sanitize_player_name(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(MAX_NAME_LENGTH - 1);
    let mut started = false;
    for &byte in raw {
        if byte == 0 {
            break;
        }
        if !q_isprint(i32::from(byte)) || matches!(byte, b'"' | b';' | b'\\') {
            continue;
        }
        if !started && byte == b' ' {
            continue;
        }
        started = true;
        if out.len() >= MAX_NAME_LENGTH - 1 {
            break;
        }
        out.push(byte);
    }
    while out.last().copied() == Some(b' ') {
        out.pop();
    }
    if out.is_empty() || q_print_strlen(Some(&out)) == 0 {
        return UNNAMED_PLAYER.to_owned();
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn c_atoi(bytes: &[u8]) -> i32 {
    let mut idx = 0_usize;
    while let Some(&b) = bytes.get(idx) {
        if b.is_ascii_whitespace() {
            idx += 1;
        } else {
            break;
        }
    }
    let mut negative = false;
    match bytes.get(idx).copied() {
        Some(b'-') => {
            negative = true;
            idx += 1;
        }
        Some(b'+') => {
            idx += 1;
        }
        _ => {}
    }
    let mut acc = 0_i64;
    while let Some(&b) = bytes.get(idx) {
        if !b.is_ascii_digit() {
            break;
        }
        acc = acc.saturating_mul(10).saturating_add(i64::from(b - b'0'));
        idx += 1;
    }
    let signed = if negative { -acc } else { acc };
    i32::try_from(signed.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0)
}

/// Read optional Protocol 71 `CLC_VOIP_SPEEX` (discarded) and `CLC_VOIP_OPUS` blocks
/// between `CLC_CLIENTCOMMAND` and `CLC_MOVE` (`SV_ExecuteClientMessage`).
fn read_optional_client_voip(
    msg: &mut Msg,
    mut cmd_byte: i32,
    outcome: &mut ClientPacketOutcome,
) -> Result<i32, ClientParseError> {
    if cmd_byte == CLC_VOIP_SPEEX {
        let _ = ClientVoipPacket::read_body_from_msg(msg);
        if msg.readcount() > msg.cursize() {
            return Err(ClientParseError::ReadPastEnd);
        }
        cmd_byte = msg.read_byte();
        check_msg_overrun(msg)?;
    }

    if cmd_byte == CLC_VOIP_OPUS {
        match ClientVoipPacket::read_body_from_msg(msg) {
            Ok(pkt) => outcome.voip_packets.push(pkt),
            Err(crate::sv_voip::VoipWireError::Truncated) => {
                return Err(ClientParseError::ReadPastEnd);
            }
            Err(_) => {}
        }
        cmd_byte = msg.read_byte();
        check_msg_overrun(msg)?;
    }

    Ok(cmd_byte)
}
