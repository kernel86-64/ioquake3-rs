//! In-process loopback network transport, out-of-band (OOB) datagram helpers,
//! deterministic fault-injection bus, and pure-server `.pk3` checksum comparison.
//!
//! This module ports the loopback ring buffers (`NET_SendLoopPacket`,
//! `NET_GetLoopPacket`), packet dispatch (`NET_SendPacket`), connectionless OOB
//! builders (`NET_OutOfBandPrint`, `NET_OutOfBandData`) from
//! `code/qcommon/net_chan.c`, together with the pure-server pak comparison and
//! `sv_paks` / `sv_pakNames` wire helpers (`FS_ComparePaks`,
//! `FS_LoadedPakChecksums`, `FS_LoadedPakNames`, `FS_PureServerSetLoadedPaks`)
//! from `code/qcommon/files.c`.
//!
//! All state is owned inside explicit structs ([`LoopbackBus`],
//! [`MockUdpTransport`]) rather than C file-scope globals, and network faults
//! are driven by a deterministic [`FaultProfile`] PRNG so protocol tests are
//! reproducible without touching OS sockets or wall-clock time.
//!
//! # Examples
//!
//! ```
//! use ioq3_qcommon::loopback::{LoopbackBus, build_oob_print, strip_oob_header};
//! use ioq3_qcommon::net::{NetAdr, NetSrc};
//!
//! let mut bus = LoopbackBus::new();
//! let ping = build_oob_print("getstatus");
//! bus.send_loop_packet(NetSrc::Client, &ping, 100)?;
//!
//! let Some((from, raw)) = bus.get_loop_packet(NetSrc::Server, 100) else {
//!     panic!("expected queued loopback packet");
//! };
//! assert_eq!(from, NetAdr::loopback());
//! assert_eq!(strip_oob_header(&raw), Some(b"getstatus".as_slice()));
//! # Ok::<(), ioq3_qcommon::loopback::LoopbackError>(())
//! ```

use std::collections::{HashSet, VecDeque};
use std::fmt::{self, Write as _};

use crate::files::{NUM_ID_PAKS, check_dir_traversal, is_id_pak};
use crate::huffman::{huff_compress, huff_decompress};
use crate::net::{MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetChanError, NetSrc};

/// Number of buffered datagrams per direction in a Quake III loopback ring
/// (`MAX_LOOPBACK` in `code/qcommon/net_chan.c`).
///
/// The original engine chose 16 slots so a complete maximum-size gamestate
/// fragmented into `FRAGMENT_SIZE` (1300-byte) datagrams fits in a single
/// loopback queue without overflowing.
pub const MAX_LOOPBACK: usize = 16;

/// Bitmask for the power-of-two [`MAX_LOOPBACK`] ring buffer (`MAX_LOOPBACK - 1`).
pub const MASK_LOOPBACK: usize = MAX_LOOPBACK - 1;

/// Maximum datagram size accepted by the loopback transport (`MAX_PACKETLEN`).
pub const MAX_PACKETLEN: usize = crate::net::MAX_PACKETLEN;

/// Four-byte connectionless (out-of-band) datagram prefix (`0xffffffff` / `-1`).
pub const OOB_HEADER: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Byte offset where `NET_OutOfBandData` begins adaptive Huffman compression.
///
/// `code/qcommon/net_chan.c` calls `Huff_Compress(&mbuf, 12)` so the 4-byte
/// [`OOB_HEADER`] plus the 8-byte `"connect "` command prefix stay uncompressed
/// for `SV_ConnectionlessPacket` to detect `"connect"` before calling
/// `Huff_Decompress(msg, 12)`.
pub const OOB_DATA_HUFF_OFFSET: usize = 12;

/// Denominator for permille fault rates in [`FaultProfile`] (1000 = 100%).
pub const PERMILLE_SCALE: u16 = 1000;

/// Default per-inbox packet capacity for [`MockUdpTransport`].
pub const DEFAULT_MOCK_UDP_CAPACITY: usize = 256;

/// Number of Mission Pack (Team Arena) official pak archives (`NUM_TA_PAKS`).
const NUM_TA_PAKS: i32 = 4;

/// Maximum extra bytes adaptive Huffman encoding can add over raw input length.
///
/// `Huffman::compress` writes a 2-byte big-endian length header, at most 256
/// 8-bit NYT escapes, and 1 trailing byte (`bloc += 8`), so 512 bytes of slack
/// guarantees no output truncation for any valid Q3 message.
const HUFF_COMPRESS_SLACK: usize = 512;

/// Distinct `SplitMix64` stream salt applied to the client-inbox PRNG so
/// symmetric client/server [`FaultProfile`]s do not drop packets in lockstep.
const CLIENT_INBOX_SEED_SALT: u64 = 0x517c_c1b7_2722_0a95;

impl NetAdr {
    /// Construct a Quake III in-process loopback address (`NA_LOOPBACK`).
    #[must_use]
    pub const fn loopback() -> Self {
        Self {
            kind: NetAdrType::Loopback,
            ip: [0; 4],
            ip6: [0; 16],
            port: 0,
            scope_id: 0,
        }
    }
}

/// Errors returned by [`LoopbackBus`] and [`PacketTransport`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopbackError {
    /// Datagram length exceeded [`MAX_PACKETLEN`] (1400 bytes).
    PacketTooLarge {
        /// Submitted datagram length in bytes.
        len: usize,
        /// Maximum allowed datagram length in bytes.
        max: usize,
    },
    /// Destination address kind cannot be routed by this transport.
    UnsupportedAddress(NetAdrType),
    /// Destination address is not bound to any peer in [`MockUdpTransport`].
    UnknownEndpoint(NetAdr),
    /// A [`FaultProfile`] field fell outside its valid range.
    InvalidFaultProfile {
        /// Description of the invalid parameter.
        reason: &'static str,
    },
}

impl fmt::Display for LoopbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PacketTooLarge { len, max } => {
                write!(f, "loopback packet length {len} exceeds maximum {max}")
            }
            Self::UnsupportedAddress(kind) => {
                write!(f, "transport does not support address kind {kind:?}")
            }
            Self::UnknownEndpoint(adr) => {
                write!(
                    f,
                    "mock UDP transport has no peer bound at {}",
                    adr.adr_to_string_with_port()
                )
            }
            Self::InvalidFaultProfile { reason } => {
                write!(f, "invalid fault profile: {reason}")
            }
        }
    }
}

impl std::error::Error for LoopbackError {}

/// Combined error returned when transmitting a [`NetChan`] message through a
/// [`PacketTransport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetChanTransportError {
    /// Message framing failed inside [`NetChan`].
    NetChan(NetChanError),
    /// Underlying transport rejected the emitted datagram.
    Transport(LoopbackError),
}

impl fmt::Display for NetChanTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NetChan(err) => write!(f, "{err}"),
            Self::Transport(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for NetChanTransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NetChan(err) => Some(err),
            Self::Transport(err) => Some(err),
        }
    }
}

impl From<NetChanError> for NetChanTransportError {
    fn from(value: NetChanError) -> Self {
        Self::NetChan(value)
    }
}

impl From<LoopbackError> for NetChanTransportError {
    fn from(value: LoopbackError) -> Self {
        Self::Transport(value)
    }
}

/// Single queued datagram inside a loopback ring buffer with delivery timing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopPacket {
    /// Raw datagram payload bytes (at most [`MAX_PACKETLEN`]).
    pub data: Vec<u8>,
    /// Engine timestamp (milliseconds) when the packet was sent.
    pub sent_time_ms: i32,
    /// Earliest engine timestamp (milliseconds) when the packet may be delivered.
    pub deliver_at_ms: i32,
}

impl LoopPacket {
    /// Return whether this packet is eligible for delivery at `now_ms`.
    #[must_use]
    pub const fn is_ready(&self, now_ms: i32) -> bool {
        self.deliver_at_ms <= now_ms
    }
}

/// Per-inbox packet accounting counters for [`LoopbackBus`] and [`MockUdpTransport`].
///
/// For any single inbox queue, counters satisfy the conservation law:
/// `sent_packets + duplicated_simulated == dropped_simulated + dropped_overflow + received_packets + pending_count`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoopbackStats {
    /// Total packets submitted to this inbox (before simulated drops).
    pub sent_packets: u64,
    /// Total packets delivered out of this inbox.
    pub received_packets: u64,
    /// Oldest unread packets evicted because the ring buffer exceeded capacity.
    pub dropped_overflow: u64,
    /// Packets dropped on send by [`FaultProfile::drop_rate_permille`].
    pub dropped_simulated: u64,
    /// Extra duplicate copies injected by [`FaultProfile::duplicate_rate_permille`].
    pub duplicated_simulated: u64,
}

/// Deterministic network fault-injection profile for testing protocol resilience.
///
/// Rates are expressed in permille (`0..=1000`, where `1000` means 100%).
/// Jitter is applied symmetrically in `[-jitter_ms, +jitter_ms]` around
/// `latency_ms` and clamped so a packet is never delivered before `sent_time_ms`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaultProfile {
    /// Base one-way delivery latency in milliseconds (`>= 0`).
    pub latency_ms: i32,
    /// Maximum symmetric jitter in milliseconds around `latency_ms` (`>= 0`).
    pub jitter_ms: i32,
    /// Packet drop probability in parts per thousand (`0..=1000`).
    pub drop_rate_permille: u16,
    /// Surviving-packet duplication probability in parts per thousand (`0..=1000`).
    pub duplicate_rate_permille: u16,
    /// Explicit PRNG seed for reproducible fault sequences.
    pub seed: u64,
}

impl FaultProfile {
    /// Return a lossless, zero-latency fault profile.
    #[must_use]
    pub const fn clean() -> Self {
        Self {
            latency_ms: 0,
            jitter_ms: 0,
            drop_rate_permille: 0,
            duplicate_rate_permille: 0,
            seed: 0,
        }
    }

    /// Validate that latency/jitter are non-negative and rates are in `0..=1000`.
    ///
    /// # Errors
    ///
    /// Returns [`LoopbackError::InvalidFaultProfile`] when any parameter is out
    /// of range.
    pub const fn validate(&self) -> Result<(), LoopbackError> {
        if self.latency_ms < 0 {
            return Err(LoopbackError::InvalidFaultProfile {
                reason: "latency_ms must be non-negative",
            });
        }
        if self.jitter_ms < 0 {
            return Err(LoopbackError::InvalidFaultProfile {
                reason: "jitter_ms must be non-negative",
            });
        }
        if self.drop_rate_permille > PERMILLE_SCALE {
            return Err(LoopbackError::InvalidFaultProfile {
                reason: "drop_rate_permille must be in 0..=1000",
            });
        }
        if self.duplicate_rate_permille > PERMILLE_SCALE {
            return Err(LoopbackError::InvalidFaultProfile {
                reason: "duplicate_rate_permille must be in 0..=1000",
            });
        }
        Ok(())
    }
}

/// Deterministic `SplitMix64` generator used by [`FaultProfile`] simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_permille(&mut self) -> u16 {
        u16::try_from(self.next_u64() % u64::from(PERMILLE_SCALE)).unwrap_or(0)
    }

    fn next_jitter_offset(&mut self, jitter_ms: i32) -> i32 {
        if jitter_ms <= 0 {
            return 0;
        }
        let jitter_u64 = u64::try_from(jitter_ms).unwrap_or(0);
        let span = jitter_u64.saturating_mul(2).saturating_add(1);
        let draw = self.next_u64() % span;
        let offset = i64::try_from(draw).unwrap_or(0) - i64::from(jitter_ms);
        i32::try_from(offset).unwrap_or(0)
    }
}

#[derive(Clone, Debug)]
struct QueuedDatagram {
    from: NetAdr,
    packet: LoopPacket,
}

/// Bounded ring queue with deterministic fault injection and delivery scheduling.
#[derive(Clone, Debug)]
struct PacketQueue {
    capacity: usize,
    queue: VecDeque<QueuedDatagram>,
    profile: FaultProfile,
    rng: SplitMix64,
    seed_salt: u64,
    stats: LoopbackStats,
}

impl PacketQueue {
    fn new(capacity: usize, profile: FaultProfile, seed_salt: u64) -> Self {
        let bounded = capacity.max(1);
        Self {
            capacity: bounded,
            queue: VecDeque::with_capacity(bounded),
            profile,
            rng: SplitMix64::new(profile.seed ^ seed_salt),
            seed_salt,
            stats: LoopbackStats::default(),
        }
    }

    fn set_profile(&mut self, profile: FaultProfile) {
        self.profile = profile;
        self.rng = SplitMix64::new(profile.seed ^ self.seed_salt);
    }

    fn compute_deliver_at(&mut self, now_ms: i32) -> i32 {
        let base = self.profile.latency_ms.max(0);
        let jitter = self.rng.next_jitter_offset(self.profile.jitter_ms);
        let delay = base.saturating_add(jitter).max(0);
        now_ms.saturating_add(delay)
    }

    fn push_bounded(&mut self, entry: QueuedDatagram) {
        if self.queue.len() >= self.capacity {
            let _ = self.queue.pop_front();
            self.stats.dropped_overflow = self.stats.dropped_overflow.saturating_add(1);
        }
        self.queue.push_back(entry);
    }

    fn enqueue(&mut self, from: NetAdr, data: &[u8], now_ms: i32) -> Result<(), LoopbackError> {
        if data.len() > MAX_PACKETLEN {
            return Err(LoopbackError::PacketTooLarge {
                len: data.len(),
                max: MAX_PACKETLEN,
            });
        }

        self.stats.sent_packets = self.stats.sent_packets.saturating_add(1);

        if self.profile.drop_rate_permille > 0
            && (self.profile.drop_rate_permille >= PERMILLE_SCALE
                || self.rng.next_permille() < self.profile.drop_rate_permille)
        {
            self.stats.dropped_simulated = self.stats.dropped_simulated.saturating_add(1);
            return Ok(());
        }

        let deliver_at_ms = self.compute_deliver_at(now_ms);
        self.push_bounded(QueuedDatagram {
            from,
            packet: LoopPacket {
                data: data.to_vec(),
                sent_time_ms: now_ms,
                deliver_at_ms,
            },
        });

        if self.profile.duplicate_rate_permille > 0
            && (self.profile.duplicate_rate_permille >= PERMILLE_SCALE
                || self.rng.next_permille() < self.profile.duplicate_rate_permille)
        {
            self.stats.duplicated_simulated = self.stats.duplicated_simulated.saturating_add(1);
            let dup_deliver_at_ms = self.compute_deliver_at(now_ms);
            self.push_bounded(QueuedDatagram {
                from,
                packet: LoopPacket {
                    data: data.to_vec(),
                    sent_time_ms: now_ms,
                    deliver_at_ms: dup_deliver_at_ms,
                },
            });
        }

        Ok(())
    }

    fn dequeue_ready(&mut self, now_ms: i32) -> Option<QueuedDatagram> {
        // Pick the ready packet with the earliest `deliver_at_ms`, breaking ties
        // by FIFO insertion order. When latency is uniform (including clean mode),
        // index 0 is always chosen in strict FIFO order.
        let mut best: Option<(usize, i32)> = None;
        for (idx, entry) in self.queue.iter().enumerate() {
            if entry.packet.is_ready(now_ms) {
                let replace = match best {
                    None => true,
                    Some((_, best_time)) => entry.packet.deliver_at_ms < best_time,
                };
                if replace {
                    best = Some((idx, entry.packet.deliver_at_ms));
                }
            }
        }
        let (idx, _) = best?;
        let removed = self.queue.remove(idx)?;
        self.stats.received_packets = self.stats.received_packets.saturating_add(1);
        Some(removed)
    }

    fn pending_count(&self) -> usize {
        self.queue.len()
    }

    fn ready_count(&self, now_ms: i32) -> usize {
        self.queue
            .iter()
            .filter(|entry| entry.packet.is_ready(now_ms))
            .count()
    }

    fn next_delivery_time_ms(&self) -> Option<i32> {
        self.queue
            .iter()
            .map(|entry| entry.packet.deliver_at_ms)
            .min()
    }

    fn clear(&mut self) {
        self.queue.clear();
    }

    fn reset_stats(&mut self) {
        self.stats = LoopbackStats::default();
    }
}

/// Return the peer endpoint (`sock ^ 1` in C `NET_SendLoopPacket`).
#[must_use]
pub const fn peer_net_src(sock: NetSrc) -> NetSrc {
    match sock {
        NetSrc::Client => NetSrc::Server,
        NetSrc::Server => NetSrc::Client,
    }
}

/// In-process bidirectional loopback bus mirroring `loopbacks[2]` in
/// `code/qcommon/net_chan.c`.
///
/// Sending from [`NetSrc::Client`] enqueues into the [`NetSrc::Server`] inbox
/// (`loopbacks[NS_SERVER]`), and sending from [`NetSrc::Server`] enqueues into
/// the [`NetSrc::Client`] inbox (`loopbacks[NS_CLIENT]`). Each inbox holds at
/// most [`MAX_LOOPBACK`] (16) packets; overflowing evicts the oldest unread
/// packet and increments [`LoopbackStats::dropped_overflow`].
#[derive(Clone, Debug)]
pub struct LoopbackBus {
    client_inbox: PacketQueue,
    server_inbox: PacketQueue,
}

impl Default for LoopbackBus {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopbackBus {
    /// Create a clean loopback bus with zero latency and zero packet loss.
    #[must_use]
    pub fn new() -> Self {
        Self::with_fault_profile(FaultProfile::clean())
    }

    /// Create a loopback bus applying `profile` to both directions.
    #[must_use]
    pub fn with_fault_profile(profile: FaultProfile) -> Self {
        Self::with_directional_faults(profile, profile)
    }

    /// Create a loopback bus with independent fault profiles for client-to-server
    /// (`NetSrc::Server` inbox) and server-to-client (`NetSrc::Client` inbox).
    #[must_use]
    pub fn with_directional_faults(
        client_to_server: FaultProfile,
        server_to_client: FaultProfile,
    ) -> Self {
        Self {
            client_inbox: PacketQueue::new(MAX_LOOPBACK, server_to_client, CLIENT_INBOX_SEED_SALT),
            server_inbox: PacketQueue::new(MAX_LOOPBACK, client_to_server, 0),
        }
    }

    /// Replace the fault profile for both directions and reseed both PRNGs.
    pub fn set_fault_profile(&mut self, profile: FaultProfile) {
        self.client_inbox.set_profile(profile);
        self.server_inbox.set_profile(profile);
    }

    /// Replace the fault profile for a specific receiver `inbox` and reseed its PRNG.
    pub fn set_inbox_fault_profile(&mut self, inbox: NetSrc, profile: FaultProfile) {
        self.inbox_mut(inbox).set_profile(profile);
    }

    /// Return the active [`FaultProfile`] for a receiver `inbox`.
    #[must_use]
    pub const fn fault_profile(&self, inbox: NetSrc) -> FaultProfile {
        self.inbox(inbox).profile
    }

    /// Enqueue a loopback datagram from `sock` into its peer's inbox
    /// (`NET_SendLoopPacket`).
    ///
    /// # Errors
    ///
    /// Returns [`LoopbackError::PacketTooLarge`] when `data.len() > MAX_PACKETLEN`.
    pub fn send_loop_packet(
        &mut self,
        sock: NetSrc,
        data: &[u8],
        now_ms: i32,
    ) -> Result<(), LoopbackError> {
        let target_inbox = peer_net_src(sock);
        self.inbox_mut(target_inbox)
            .enqueue(NetAdr::loopback(), data, now_ms)
    }

    /// Dequeue the next ready loopback datagram from `sock`'s inbox at `now_ms`
    /// (`NET_GetLoopPacket`), tagging the sender as [`NetAdr::loopback`].
    pub fn get_loop_packet(&mut self, sock: NetSrc, now_ms: i32) -> Option<(NetAdr, Vec<u8>)> {
        let entry = self.inbox_mut(sock).dequeue_ready(now_ms)?;
        Some((entry.from, entry.packet.data))
    }

    /// Dequeue the next ready loopback datagram along with its timing metadata.
    pub fn get_loop_packet_with_meta(
        &mut self,
        sock: NetSrc,
        now_ms: i32,
    ) -> Option<(NetAdr, LoopPacket)> {
        let entry = self.inbox_mut(sock).dequeue_ready(now_ms)?;
        Some((entry.from, entry.packet))
    }

    /// Inspect queued packets currently sitting in `sock`'s inbox in queue order.
    pub fn peek_inbox(&self, sock: NetSrc) -> impl Iterator<Item = &LoopPacket> {
        self.inbox(sock).queue.iter().map(|entry| &entry.packet)
    }

    /// Number of queued (including delayed) packets waiting in `sock`'s inbox.
    #[must_use]
    pub fn pending_count(&self, sock: NetSrc) -> usize {
        self.inbox(sock).pending_count()
    }

    /// Number of packets in `sock`'s inbox eligible for immediate delivery at `now_ms`.
    #[must_use]
    pub fn ready_count(&self, sock: NetSrc, now_ms: i32) -> usize {
        self.inbox(sock).ready_count(now_ms)
    }

    /// Earliest `deliver_at_ms` among queued packets in `sock`'s inbox, if any.
    #[must_use]
    pub fn next_delivery_time_ms(&self, sock: NetSrc) -> Option<i32> {
        self.inbox(sock).next_delivery_time_ms()
    }

    /// Discard all queued packets from both client and server inboxes without
    /// resetting lifetime statistics or fault profiles.
    pub fn clear(&mut self) {
        self.client_inbox.clear();
        self.server_inbox.clear();
    }

    /// Discard all queued packets from `sock`'s inbox.
    pub fn clear_inbox(&mut self, sock: NetSrc) {
        self.inbox_mut(sock).clear();
    }

    /// Return packet counters for `sock`'s inbound loopback queue.
    #[must_use]
    pub const fn stats(&self, sock: NetSrc) -> LoopbackStats {
        self.inbox(sock).stats
    }

    /// Zero out lifetime packet counters for both inboxes.
    pub fn reset_stats(&mut self) {
        self.client_inbox.reset_stats();
        self.server_inbox.reset_stats();
    }

    const fn inbox(&self, sock: NetSrc) -> &PacketQueue {
        match sock {
            NetSrc::Client => &self.client_inbox,
            NetSrc::Server => &self.server_inbox,
        }
    }

    const fn inbox_mut(&mut self, sock: NetSrc) -> &mut PacketQueue {
        match sock {
            NetSrc::Client => &mut self.client_inbox,
            NetSrc::Server => &mut self.server_inbox,
        }
    }
}

/// Unified datagram transport interface covering loopback and mock/UDP backends
/// (`NET_SendPacket` and non-blocking packet polling).
pub trait PacketTransport {
    /// Send a datagram from `sock` to `to` at engine timestamp `now_ms`
    /// (`NET_SendPacket`).
    ///
    /// # Errors
    ///
    /// Returns [`LoopbackError`] when `data.len() > MAX_PACKETLEN`, `to` uses an
    /// unsupported address kind, or `to` does not match a known endpoint.
    fn send_packet(
        &mut self,
        sock: NetSrc,
        to: NetAdr,
        data: &[u8],
        now_ms: i32,
    ) -> Result<(), LoopbackError>;

    /// Poll for the next ready datagram addressed to `sock` at `now_ms`.
    fn get_packet(&mut self, sock: NetSrc, now_ms: i32) -> Option<(NetAdr, Vec<u8>)>;

    /// Format and send an out-of-band text datagram (`NET_OutOfBandPrint`).
    ///
    /// # Errors
    ///
    /// Propagates any transport error from [`PacketTransport::send_packet`].
    fn send_oob_print(
        &mut self,
        sock: NetSrc,
        to: NetAdr,
        text: &str,
        now_ms: i32,
    ) -> Result<(), LoopbackError> {
        let packet = build_oob_print(text);
        self.send_packet(sock, to, &packet, now_ms)
    }

    /// Format and send a Huffman-compressed out-of-band data datagram
    /// (`NET_OutOfBandData`).
    ///
    /// # Errors
    ///
    /// Propagates any transport error from [`PacketTransport::send_packet`].
    fn send_oob_data(
        &mut self,
        sock: NetSrc,
        to: NetAdr,
        data: &[u8],
        now_ms: i32,
    ) -> Result<(), LoopbackError> {
        let packet = build_oob_data(data);
        self.send_packet(sock, to, &packet, now_ms)
    }
}

impl PacketTransport for LoopbackBus {
    fn send_packet(
        &mut self,
        sock: NetSrc,
        to: NetAdr,
        data: &[u8],
        now_ms: i32,
    ) -> Result<(), LoopbackError> {
        match to.kind {
            NetAdrType::Loopback => self.send_loop_packet(sock, data, now_ms),
            // Matches `NET_SendPacket`: bot and bad addresses are silent no-ops.
            NetAdrType::Bot | NetAdrType::Bad => Ok(()),
            other => Err(LoopbackError::UnsupportedAddress(other)),
        }
    }

    fn get_packet(&mut self, sock: NetSrc, now_ms: i32) -> Option<(NetAdr, Vec<u8>)> {
        self.get_loop_packet(sock, now_ms)
    }
}

/// In-process mock UDP + loopback transport implementing [`PacketTransport`].
///
/// Routes [`NetAdrType::Loopback`] packets through an embedded [`LoopbackBus`],
/// silently ignores [`NetAdrType::Bot`] and [`NetAdrType::Bad`] (matching
/// `NET_SendPacket`), and routes [`NetAdrType::Ip`] / [`NetAdrType::Ip6`]
/// datagrams between bound client and server addresses with optional
/// deterministic [`FaultProfile`] simulation.
#[derive(Clone, Debug)]
pub struct MockUdpTransport {
    loopback: LoopbackBus,
    client_addr: NetAdr,
    server_addr: NetAdr,
    client_udp_inbox: PacketQueue,
    server_udp_inbox: PacketQueue,
}

impl MockUdpTransport {
    /// Create a clean mock UDP transport binding `client_addr` and `server_addr`.
    #[must_use]
    pub fn new(client_addr: NetAdr, server_addr: NetAdr) -> Self {
        Self::with_fault_profile(
            client_addr,
            server_addr,
            FaultProfile::clean(),
            DEFAULT_MOCK_UDP_CAPACITY,
        )
    }

    /// Create a mock UDP transport with a shared [`FaultProfile`] and per-inbox
    /// UDP queue capacity.
    #[must_use]
    pub fn with_fault_profile(
        client_addr: NetAdr,
        server_addr: NetAdr,
        profile: FaultProfile,
        udp_capacity: usize,
    ) -> Self {
        Self {
            loopback: LoopbackBus::with_fault_profile(profile),
            client_addr,
            server_addr,
            client_udp_inbox: PacketQueue::new(udp_capacity, profile, CLIENT_INBOX_SEED_SALT),
            server_udp_inbox: PacketQueue::new(udp_capacity, profile, 0),
        }
    }

    /// Return the bound local address for `sock`.
    #[must_use]
    pub const fn local_addr(&self, sock: NetSrc) -> NetAdr {
        match sock {
            NetSrc::Client => self.client_addr,
            NetSrc::Server => self.server_addr,
        }
    }

    /// Borrow the embedded [`LoopbackBus`].
    #[must_use]
    pub const fn loopback(&self) -> &LoopbackBus {
        &self.loopback
    }

    /// Mutably borrow the embedded [`LoopbackBus`].
    pub const fn loopback_mut(&mut self) -> &mut LoopbackBus {
        &mut self.loopback
    }

    /// Return UDP inbox counters for `sock`.
    #[must_use]
    pub const fn udp_stats(&self, sock: NetSrc) -> LoopbackStats {
        match sock {
            NetSrc::Client => self.client_udp_inbox.stats,
            NetSrc::Server => self.server_udp_inbox.stats,
        }
    }

    /// Number of queued UDP packets waiting in `sock`'s inbox.
    #[must_use]
    pub fn udp_pending_count(&self, sock: NetSrc) -> usize {
        match sock {
            NetSrc::Client => self.client_udp_inbox.pending_count(),
            NetSrc::Server => self.server_udp_inbox.pending_count(),
        }
    }

    /// Discard all queued loopback and UDP packets.
    pub fn clear(&mut self) {
        self.loopback.clear();
        self.client_udp_inbox.clear();
        self.server_udp_inbox.clear();
    }
}

impl PacketTransport for MockUdpTransport {
    fn send_packet(
        &mut self,
        sock: NetSrc,
        to: NetAdr,
        data: &[u8],
        now_ms: i32,
    ) -> Result<(), LoopbackError> {
        match to.kind {
            NetAdrType::Loopback => self.loopback.send_loop_packet(sock, data, now_ms),
            NetAdrType::Bot | NetAdrType::Bad => Ok(()),
            NetAdrType::Ip | NetAdrType::Ip6 => {
                let from = self.local_addr(sock);
                if NetAdr::compare_adr(to, self.server_addr) {
                    self.server_udp_inbox.enqueue(from, data, now_ms)
                } else if NetAdr::compare_adr(to, self.client_addr) {
                    self.client_udp_inbox.enqueue(from, data, now_ms)
                } else {
                    Err(LoopbackError::UnknownEndpoint(to))
                }
            }
            other => Err(LoopbackError::UnsupportedAddress(other)),
        }
    }

    fn get_packet(&mut self, sock: NetSrc, now_ms: i32) -> Option<(NetAdr, Vec<u8>)> {
        if let Some(loop_pkt) = self.loopback.get_loop_packet(sock, now_ms) {
            return Some(loop_pkt);
        }
        let inbox = match sock {
            NetSrc::Client => &mut self.client_udp_inbox,
            NetSrc::Server => &mut self.server_udp_inbox,
        };
        let entry = inbox.dequeue_ready(now_ms)?;
        Some((entry.from, entry.packet.data))
    }
}

/// Transmit a [`NetChan`] message through any [`PacketTransport`], forwarding
/// the emitted datagram (or initial fragment) to `transport`.
///
/// # Errors
///
/// Returns [`NetChanTransportError::NetChan`] if `data.len() > MAX_MSGLEN`, or
/// [`NetChanTransportError::Transport`] if the transport rejects the datagram.
pub fn netchan_transmit_via<T: PacketTransport + ?Sized>(
    chan: &mut NetChan,
    transport: &mut T,
    data: &[u8],
    now_ms: i32,
) -> Result<(), NetChanTransportError> {
    let mut send_err: Option<LoopbackError> = None;
    chan.transmit(data.len(), data, now_ms, &mut |sock, pkt, to| {
        if send_err.is_none()
            && let Err(err) = transport.send_packet(sock, to, pkt, now_ms)
        {
            send_err = Some(err);
        }
    })?;
    if let Some(err) = send_err {
        return Err(NetChanTransportError::Transport(err));
    }
    Ok(())
}

/// Transmit the next queued [`NetChan`] fragment through any [`PacketTransport`].
///
/// # Errors
///
/// Returns [`LoopbackError`] if the transport rejects the emitted fragment.
pub fn netchan_transmit_next_fragment_via<T: PacketTransport + ?Sized>(
    chan: &mut NetChan,
    transport: &mut T,
    now_ms: i32,
) -> Result<(), LoopbackError> {
    let mut send_err: Option<LoopbackError> = None;
    chan.transmit_next_fragment(now_ms, &mut |sock, pkt, to| {
        if send_err.is_none()
            && let Err(err) = transport.send_packet(sock, to, pkt, now_ms)
        {
            send_err = Some(err);
        }
    });
    if let Some(err) = send_err {
        return Err(err);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Out-of-Band (OOB) Datagram Helpers (`NET_OutOfBandPrint` / `NET_OutOfBandData`)
// ---------------------------------------------------------------------------

/// Build an uncompressed out-of-band text datagram (`NET_OutOfBandPrint`).
///
/// Prepends the 4-byte [`OOB_HEADER`] (`0xffffffff`) to `text`'s UTF-8 bytes.
#[must_use]
pub fn build_oob_print(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut packet = Vec::with_capacity(OOB_HEADER.len().saturating_add(bytes.len()));
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(bytes);
    packet
}

/// Build an out-of-band data datagram (`NET_OutOfBandData` in `code/qcommon/net_chan.c`).
///
/// Prepends [`OOB_HEADER`] (`0xffffffff`) to `data` and runs adaptive
/// [`huff_compress`] starting at [`OOB_DATA_HUFF_OFFSET`] (`12`), matching C
/// ioq3's `Huff_Compress(&mbuf, 12)` used by `connect "<userinfo>"`.
///
/// Payloads with total packet length `<= 12` (i.e. `data.len() <= 8`) are left
/// uncompressed after the header, matching `Huff_Compress`'s `size <= 0` early
/// return.
#[must_use]
pub fn build_oob_data(data: &[u8]) -> Vec<u8> {
    let raw_len = OOB_HEADER.len().saturating_add(data.len());
    let buf_len = raw_len.saturating_add(HUFF_COMPRESS_SLACK);
    let mut buf = vec![0_u8; buf_len];
    buf[..OOB_HEADER.len()].copy_from_slice(&OOB_HEADER);
    buf[OOB_HEADER.len()..raw_len].copy_from_slice(data);
    let compressed_len = huff_compress(&mut buf, OOB_DATA_HUFF_OFFSET, raw_len);
    buf.truncate(compressed_len.min(buf.len()));
    buf
}

/// Decompress a `NET_OutOfBandData` datagram and return its payload without the
/// 4-byte [`OOB_HEADER`].
///
/// Mirrors `SV_ConnectionlessPacket`'s `Huff_Decompress(msg, 12)`. Returns
/// `None` if `packet` does not begin with [`OOB_HEADER`].
#[must_use]
pub fn decode_oob_data(packet: &[u8]) -> Option<Vec<u8>> {
    if !is_oob_packet(packet) {
        return None;
    }
    let maxsize = MAX_MSGLEN.max(packet.len());
    let mut buf = vec![0_u8; maxsize];
    let copy_len = packet.len().min(maxsize);
    buf[..copy_len].copy_from_slice(&packet[..copy_len]);
    let decompressed_len = huff_decompress(&mut buf, maxsize, OOB_DATA_HUFF_OFFSET, copy_len);
    let end = decompressed_len.min(buf.len());
    buf.get(OOB_HEADER.len()..end).map(<[u8]>::to_vec)
}

/// Return whether `packet` starts with the 4-byte [`OOB_HEADER`] (`0xffffffff`).
#[must_use]
pub fn is_oob_packet(packet: &[u8]) -> bool {
    packet.starts_with(&OOB_HEADER)
}

/// Strip the leading 4-byte [`OOB_HEADER`] (`0xffffffff`) from an out-of-band
/// datagram, returning `None` if the prefix is missing.
#[must_use]
pub fn strip_oob_header(packet: &[u8]) -> Option<&[u8]> {
    packet.strip_prefix(&OOB_HEADER)
}

// ---------------------------------------------------------------------------
// Pure-Server Pak Checksum Comparison (`FS_ComparePaks` & `sv_paks` Helpers)
// ---------------------------------------------------------------------------

/// Identifier for a Quake III `.pk3` archive pairing its name and 32-bit checksum.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PakRef {
    /// Archive name (for example `"baseq3/pak0"` or `"pak0"`).
    pub name: String,
    /// Signed 32-bit archive checksum as serialized in `sv_paks`.
    pub checksum: i32,
}

impl PakRef {
    /// Construct a new [`PakRef`] from a name and 32-bit checksum.
    #[must_use]
    pub fn new(name: impl Into<String>, checksum: i32) -> Self {
        Self {
            name: name.into(),
            checksum,
        }
    }
}

/// Result of comparing server-required `.pk3` checksums against local archives
/// (`FS_ComparePaks`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PurePakComparison {
    /// Server-required archives whose checksums are absent from the local set.
    pub missing_paks: Vec<PakRef>,
    /// Server-required archives matched by checksum in the local set.
    pub matched_paks: Vec<PakRef>,
    /// `true` when every server-required archive is present locally.
    pub is_pure_satisfied: bool,
}

/// Output format for [`format_download_list`], replacing the C `qboolean dlstring`
/// parameter of `FS_ComparePaks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadListFormat {
    /// Machine-parsed `@remote.pk3@local.pk3` download specification (`dlstring == qtrue`).
    WireDownloadSpec,
    /// Human-readable newline-separated diagnostic list (`dlstring == qfalse`).
    HumanReadable,
}

/// Compare a pure server's pak checksum and name lists against the client's
/// local `.pk3` archives (`FS_ComparePaks` checksum matching).
///
/// Matching is strictly by `checksum`, mirroring `code/qcommon/files.c`
/// (`sp->pack->checksum == fs_serverReferencedPaks[i]`): a local archive with
/// the same filename but a different checksum is treated as missing. If
/// `server_names` is shorter than `server_checksums`, missing names default to
/// an empty string.
#[must_use]
pub fn compare_server_paks(
    server_checksums: &[i32],
    server_names: &[&str],
    local_paks: &[PakRef],
) -> PurePakComparison {
    let local_checksums: HashSet<i32> = local_paks.iter().map(|pak| pak.checksum).collect();
    let mut missing_paks = Vec::new();
    let mut matched_paks = Vec::new();

    for (idx, &checksum) in server_checksums.iter().enumerate() {
        let name = server_names.get(idx).copied().unwrap_or("").to_owned();
        let entry = PakRef { name, checksum };
        if local_checksums.contains(&checksum) {
            matched_paks.push(entry);
        } else {
            missing_paks.push(entry);
        }
    }

    let is_pure_satisfied = missing_paks.is_empty();
    PurePakComparison {
        missing_paks,
        matched_paks,
        is_pure_satisfied,
    }
}

/// Format missing non-id, traversal-safe `.pk3` archives into either the
/// `@remote.pk3@local.pk3` auto-download list or a human-readable diagnostic
/// list, mirroring `FS_ComparePaks` in `code/qcommon/files.c`.
///
/// Official `baseq3/pak0..8` and `missionpack/pak0..3` archives, empty names,
/// and paths failing [`check_dir_traversal`] are skipped for download safety.
#[must_use]
pub fn format_download_list(
    comparison: &PurePakComparison,
    local_paks: &[PakRef],
    format: DownloadListFormat,
) -> String {
    let mut out = String::new();

    for pak in &comparison.missing_paks {
        if pak.name.is_empty() {
            continue;
        }
        let name_bytes = pak.name.as_bytes();
        if is_id_pak(name_bytes, b"baseq3", NUM_ID_PAKS)
            || is_id_pak(name_bytes, b"missionpack", NUM_TA_PAKS)
            || check_dir_traversal(name_bytes)
        {
            continue;
        }

        let name_collision = local_paks
            .iter()
            .any(|local| local.name.eq_ignore_ascii_case(&pak.name));

        match format {
            DownloadListFormat::WireDownloadSpec => {
                let _ = write!(out, "@{}.pk3@", pak.name);
                if name_collision {
                    let unsigned_sum = u32::from_ne_bytes(pak.checksum.to_ne_bytes());
                    let _ = write!(out, "{}.{unsigned_sum:08x}.pk3", pak.name);
                } else {
                    let _ = write!(out, "{}.pk3", pak.name);
                }
            }
            DownloadListFormat::HumanReadable => {
                let _ = write!(out, "{}.pk3", pak.name);
                if name_collision {
                    out.push_str(" (local file exists with wrong checksum)");
                }
                out.push('\n');
            }
        }
    }

    out
}

/// Serialize a slice of [`PakRef`] entries into the space-separated
/// `(sv_paks, sv_pakNames)` cvar string pair (`FS_LoadedPakChecksums` /
/// `FS_LoadedPakNames`).
#[must_use]
pub fn format_sv_pak_lists(paks: &[PakRef]) -> (String, String) {
    let checksums = paks
        .iter()
        .map(|pak| pak.checksum.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let names = paks
        .iter()
        .map(|pak| pak.name.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    (checksums, names)
}

/// Parse space-separated `sv_paks` checksum and `sv_pakNames` strings into a
/// vector of [`PakRef`] entries (`FS_PureServerSetLoadedPaks`).
///
/// Extra whitespace (including trailing spaces produced by C
/// `FS_LoadedPakChecksums`) is ignored. If `names_str` contains fewer tokens
/// than `checksums_str`, trailing entries receive an empty name. Non-integer
/// tokens in `checksums_str` are skipped while keeping remaining checksum/name
/// positions aligned.
#[must_use]
pub fn parse_sv_pak_lists(checksums_str: &str, names_str: &str) -> Vec<PakRef> {
    let mut names = names_str.split_whitespace();
    let mut paks = Vec::new();
    for token in checksums_str.split_whitespace() {
        let name = names.next().unwrap_or("");
        if let Ok(checksum) = token.parse::<i32>() {
            paks.push(PakRef {
                name: name.to_owned(),
                checksum,
            });
        }
    }
    paks
}
