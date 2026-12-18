//! Server-side bot client slot bridge, debug polygon store, and RCON remote
//! administration handler ported from `code/server/sv_bot.c` and
//! `SVC_RemoteCommand` in `code/server/sv_main.c`.
//!
//! # Components
//!
//! - [`SvBotManager`] manages bot client slot allocation (`SV_BotAllocateClient`),
//!   slot teardown (`SV_BotFreeClient`), per-bot reliable console message FIFO
//!   queues (`SV_BotGetConsoleMessage`), snapshot entity enumeration
//!   (`SV_BotGetSnapshotEntity`), and the bounded 1-based debug polygon store
//!   (`BotImport_DebugPolygonCreate` / `Show` / `Delete`).
//! - [`RconServer`] implements `SVC_RemoteCommand` authentication with
//!   constant-time password comparison, Quake III Arena's 500 ms bad-password
//!   rate limit, and `MAX_RCON_PACKET` (`1024`-byte) out-of-band reply chunking.

use std::collections::VecDeque;
use std::fmt;
use std::hint::black_box;

use ioq3_qcommon::net::{NetAdr, NetAdrType};

/// Maximum number of simultaneously active bot debug polygons (`MAX_DEBUGPOLYS`).
pub const MAX_DEBUGPOLYS: usize = 4096;

/// Maximum number of 3D vertices allowed in one [`BotDebugPolygon`]
/// (`bot_debugpoly_t::points[128]` in `code/server/sv_bot.c`).
pub const MAX_DEBUGPOLY_VERTS: usize = 128;

/// Maximum queued reliable console messages per bot slot (`MAX_RELIABLE_COMMANDS`).
pub const MAX_BOT_CONSOLE_MESSAGES: usize = 64;

/// Quake III Arena bad-password RCON cooldown window in milliseconds
/// (`SVC_RemoteCommand` 500 ms delay).
pub const RCON_BAD_PASSWORD_DELAY_MS: i32 = 500;

/// Maximum total byte length of a single out-of-band RCON reply datagram,
/// including the `"\xff\xff\xff\xffprint\n"` header.
pub const MAX_RCON_PACKET: usize = 1024;

/// Ten-byte out-of-band print header prefixed to every RCON reply packet
/// (`NET_OutOfBandPrint(..., "print\n%s", ...)`).
pub const RCON_OOB_PRINT_PREFIX: &[u8] = b"\xff\xff\xff\xffprint\n";

const RCON_DISABLED_MSG: &str = "No rconpassword set on the server.\n";
const RCON_BAD_PASSWORD_MSG: &str = "Bad rconpassword.\n";
const RCON_EMPTY_COMMAND_MSG: &str = "Empty rcon command.\n";

// ============================================================================
// Server Bot Client Bridge (`code/server/sv_bot.c`)
// ============================================================================

/// Errors returned by [`SvBotManager`] bot slot and console message operations.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BotClientAllocError {
    /// No unoccupied public client slot is available (`SV_BotAllocateClient`).
    ServerFull,
    /// Client slot index was outside `0..max_clients` (`SV_BotFreeClient`).
    InvalidSlot,
    /// Target client slot is not currently allocated to an active bot (`NA_BOT`).
    NotABot,
    /// Bot slot's console message FIFO queue reached [`MAX_BOT_CONSOLE_MESSAGES`].
    MessageQueueFull,
}

impl fmt::Display for BotClientAllocError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ServerFull => f.write_str("SV_BotAllocateClient: server is full"),
            Self::InvalidSlot => f.write_str("SV_Bot: client slot index out of range"),
            Self::NotABot => f.write_str("SV_Bot: target client slot is not an active bot"),
            Self::MessageQueueFull => f.write_str("SV_Bot: bot console message queue is full"),
        }
    }
}

impl std::error::Error for BotClientAllocError {}

/// One debug polygon entry managed by [`SvBotManager`] (`bot_debugpoly_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct BotDebugPolygon {
    /// One-based polygon handle (`1..=MAX_DEBUGPOLYS`), mirroring `BotImport_DebugPolygonCreate`.
    pub id: usize,
    /// Color index forwarded to the debug polygon renderer.
    pub color: i32,
    /// World-space vertices (at most [`MAX_DEBUGPOLY_VERTS`] entries).
    pub points: Vec<[f32; 3]>,
    /// Whether this polygon is currently active and drawn (`inuse` in C).
    pub visible: bool,
}

/// Server-side state for one client slot tracked by [`SvBotManager`] (`code/server/sv_bot.c`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SvBotSlot {
    /// Zero-based client slot index (`0..max_clients`).
    pub client_num: usize,
    /// Whether this slot is currently occupied by an active bot (`CS_ACTIVE`).
    pub active: bool,
    /// Assigned network address (`NetAdrType::Bot` / `NA_BOT` while active).
    pub net_addr: NetAdr,
    /// FIFO queue of reliable console commands awaiting bot polling (`SV_BotGetConsoleMessage`).
    pub console_messages: VecDeque<String>,
    /// Entity numbers in the bot's latest world snapshot (`SV_BotGetSnapshotEntity`).
    pub snapshot_entities: Vec<i32>,
    /// Server clock timestamp in milliseconds of the bot's most recent frame (`lastPacketTime`).
    pub last_frame_time_ms: i32,
}

impl SvBotSlot {
    /// Construct an inactive, empty client slot for `client_num`.
    #[must_use]
    pub fn free(client_num: usize) -> Self {
        Self {
            client_num,
            active: false,
            net_addr: NetAdr::default(),
            console_messages: VecDeque::new(),
            snapshot_entities: Vec::new(),
            last_frame_time_ms: 0,
        }
    }
}

/// Server-side bot client slot bridge and debug polygon store (`code/server/sv_bot.c`).
///
/// # Examples
///
/// ```
/// use ioq3_server::sv_bot::SvBotManager;
///
/// let mut bots = SvBotManager::new(8, 2);
/// let humans = [false, false, true, false, false, false, false, false];
/// let slot = bots.allocate_client(&humans)?;
/// assert_eq!(slot, 3);
/// assert!(bots.is_bot_slot(slot));
/// # Ok::<(), ioq3_server::sv_bot::BotClientAllocError>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct SvBotManager {
    slots: Vec<SvBotSlot>,
    private_clients: usize,
    debug_polygons: Vec<Option<BotDebugPolygon>>,
    max_debug_polys: usize,
}

impl SvBotManager {
    /// Create a bot manager for `max_clients` total client slots where the first
    /// `private_clients` slots are reserved for private human connections.
    ///
    /// If `private_clients > max_clients`, it is clamped to `max_clients`.
    #[must_use]
    pub fn new(max_clients: usize, private_clients: usize) -> Self {
        Self::with_debug_poly_capacity(max_clients, private_clients, MAX_DEBUGPOLYS)
    }

    /// Create a bot manager with an explicit debug polygon pool capacity
    /// (clamped to [`MAX_DEBUGPOLYS`]).
    #[must_use]
    pub fn with_debug_poly_capacity(
        max_clients: usize,
        private_clients: usize,
        max_debug_polys: usize,
    ) -> Self {
        let slots = (0..max_clients).map(SvBotSlot::free).collect();
        Self {
            slots,
            private_clients: private_clients.min(max_clients),
            debug_polygons: Vec::new(),
            max_debug_polys: max_debug_polys.min(MAX_DEBUGPOLYS),
        }
    }

    /// Total configured client slot count (`sv_maxclients`).
    #[must_use]
    pub fn max_clients(&self) -> usize {
        self.slots.len()
    }

    /// Number of leading slots reserved for private human clients (`sv_privateClients`).
    #[must_use]
    pub const fn private_clients(&self) -> usize {
        self.private_clients
    }

    /// Inspect the [`SvBotSlot`] state at `client_num`, if in bounds.
    #[must_use]
    pub fn slot(&self, client_num: usize) -> Option<&SvBotSlot> {
        self.slots.get(client_num)
    }

    /// Allocate the first free public client slot for a bot (`SV_BotAllocateClient`).
    ///
    /// Scanning starts at `private_clients` and skips both active bot slots and
    /// indices marked `true` in `occupied_human_slots`. The reserved slot is
    /// marked active with `NetAdrType::Bot` (`NA_BOT`).
    ///
    /// # Errors
    ///
    /// Returns [`BotClientAllocError::ServerFull`] when every slot in
    /// `private_clients..max_clients` is already occupied by a human or bot.
    pub fn allocate_client(
        &mut self,
        occupied_human_slots: &[bool],
    ) -> Result<usize, BotClientAllocError> {
        let start = self.private_clients.min(self.slots.len());
        let slot = self
            .slots
            .iter_mut()
            .skip(start)
            .find(|slot| {
                !slot.active
                    && !occupied_human_slots
                        .get(slot.client_num)
                        .copied()
                        .unwrap_or(false)
            })
            .ok_or(BotClientAllocError::ServerFull)?;

        slot.active = true;
        slot.net_addr = NetAdr {
            kind: NetAdrType::Bot,
            ..NetAdr::default()
        };
        slot.console_messages.clear();
        slot.snapshot_entities.clear();
        slot.last_frame_time_ms = 0;

        Ok(slot.client_num)
    }

    /// Release an active bot client slot (`SV_BotFreeClient`).
    ///
    /// # Errors
    ///
    /// Returns [`BotClientAllocError::InvalidSlot`] when `client_num >= max_clients`,
    /// or [`BotClientAllocError::NotABot`] when the slot is not currently an active bot.
    pub fn free_client(&mut self, client_num: usize) -> Result<(), BotClientAllocError> {
        let slot = self.active_bot_slot_mut(client_num)?;
        *slot = SvBotSlot::free(client_num);
        Ok(())
    }

    /// Append a reliable console message to an active bot's FIFO queue.
    ///
    /// # Errors
    ///
    /// Returns [`BotClientAllocError::InvalidSlot`] when `client_num >= max_clients`,
    /// [`BotClientAllocError::NotABot`] when the slot is not an active bot, or
    /// [`BotClientAllocError::MessageQueueFull`] when the queue already holds
    /// [`MAX_BOT_CONSOLE_MESSAGES`] unread messages.
    pub fn push_console_message(
        &mut self,
        client_num: usize,
        msg: &str,
    ) -> Result<(), BotClientAllocError> {
        let slot = self.active_bot_slot_mut(client_num)?;
        if slot.console_messages.len() >= MAX_BOT_CONSOLE_MESSAGES {
            return Err(BotClientAllocError::MessageQueueFull);
        }
        slot.console_messages.push_back(msg.to_owned());
        Ok(())
    }

    /// Pop the next queued reliable console message for a bot in FIFO order
    /// (`SV_BotGetConsoleMessage`).
    ///
    /// Returns `None` if `client_num` is out of bounds, not an active bot, or has
    /// no pending messages.
    pub fn get_console_message(&mut self, client_num: usize) -> Option<String> {
        let slot = self.slots.get_mut(client_num)?;
        if !slot.active || slot.net_addr.kind != NetAdrType::Bot {
            return None;
        }
        slot.console_messages.pop_front()
    }

    /// Replace the snapshot entity number list cached for an active bot client.
    ///
    /// Calls targeting an out-of-range or non-bot slot are ignored.
    pub fn set_snapshot_entities(&mut self, client_num: usize, entities: Vec<i32>) {
        if let Some(slot) = self.slots.get_mut(client_num)
            && slot.active
            && slot.net_addr.kind == NetAdrType::Bot
        {
            slot.snapshot_entities = entities;
        }
    }

    /// Read the `sequence`-th snapshot entity number for a bot (`SV_BotGetSnapshotEntity`).
    ///
    /// Returns `-1` when `client_num` is invalid/inactive or `sequence` is past the
    /// end of the bot's snapshot entity list, matching Quake III Arena's C sentinel.
    #[must_use]
    pub fn get_snapshot_entity(&self, client_num: usize, sequence: usize) -> i32 {
        let Some(slot) = self.slots.get(client_num) else {
            return -1;
        };
        if !slot.active || slot.net_addr.kind != NetAdrType::Bot {
            return -1;
        }
        slot.snapshot_entities.get(sequence).copied().unwrap_or(-1)
    }

    /// Update `last_frame_time_ms` for an active bot client.
    ///
    /// # Errors
    ///
    /// Returns [`BotClientAllocError::InvalidSlot`] when `client_num >= max_clients`,
    /// or [`BotClientAllocError::NotABot`] when the slot is not an active bot.
    pub fn set_last_frame_time_ms(
        &mut self,
        client_num: usize,
        time_ms: i32,
    ) -> Result<(), BotClientAllocError> {
        let slot = self.active_bot_slot_mut(client_num)?;
        slot.last_frame_time_ms = time_ms;
        Ok(())
    }

    /// Allocate a 1-based debug polygon handle and mark it visible
    /// (`BotImport_DebugPolygonCreate`).
    ///
    /// Reuses the lowest previously deleted handle before growing the store up to
    /// [`MAX_DEBUGPOLYS`]. Returns `None` if `points.len() > MAX_DEBUGPOLY_VERTS`
    /// or the debug polygon store is full.
    pub fn debug_polygon_create(&mut self, color: i32, points: &[[f32; 3]]) -> Option<usize> {
        if points.len() > MAX_DEBUGPOLY_VERTS {
            return None;
        }

        if let Some((idx, slot)) = self
            .debug_polygons
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.is_none())
        {
            let id = idx + 1;
            *slot = Some(BotDebugPolygon {
                id,
                color,
                points: points.to_vec(),
                visible: true,
            });
            return Some(id);
        }

        if self.debug_polygons.len() >= self.max_debug_polys {
            return None;
        }

        let id = self.debug_polygons.len() + 1;
        self.debug_polygons.push(Some(BotDebugPolygon {
            id,
            color,
            points: points.to_vec(),
            visible: true,
        }));
        Some(id)
    }

    /// Update color and vertices of an existing debug polygon and ensure it is visible
    /// (`BotImport_DebugPolygonShow`).
    ///
    /// Returns `false` if `id` is `0`, does not refer to an allocated polygon, or
    /// `points.len() > MAX_DEBUGPOLY_VERTS`.
    pub fn debug_polygon_show(&mut self, id: usize, color: i32, points: &[[f32; 3]]) -> bool {
        if points.len() > MAX_DEBUGPOLY_VERTS {
            return false;
        }
        let Some(idx) = id.checked_sub(1) else {
            return false;
        };
        let Some(Some(poly)) = self.debug_polygons.get_mut(idx) else {
            return false;
        };
        poly.color = color;
        poly.points.clear();
        poly.points.extend_from_slice(points);
        poly.visible = true;
        true
    }

    /// Delete an allocated debug polygon by its 1-based handle (`BotImport_DebugPolygonDelete`).
    ///
    /// Returns `true` if the handle was active and freed, or `false` if `id` was `0`,
    /// out of range, or already deleted.
    pub fn debug_polygon_delete(&mut self, id: usize) -> bool {
        let Some(idx) = id.checked_sub(1) else {
            return false;
        };
        let Some(slot) = self.debug_polygons.get_mut(idx) else {
            return false;
        };
        slot.take().is_some()
    }

    /// Look up an allocated debug polygon by its 1-based handle.
    #[must_use]
    pub fn debug_polygon(&self, id: usize) -> Option<&BotDebugPolygon> {
        let idx = id.checked_sub(1)?;
        self.debug_polygons.get(idx)?.as_ref()
    }

    /// Return references to all currently visible debug polygons in ascending handle order
    /// (`BotDrawDebugPolygons`).
    #[must_use]
    pub fn visible_debug_polygons(&self) -> Vec<&BotDebugPolygon> {
        self.debug_polygons
            .iter()
            .filter_map(Option::as_ref)
            .filter(|poly| poly.visible)
            .collect()
    }

    /// Return all currently active bot client slot indices in ascending order.
    #[must_use]
    pub fn active_bot_clients(&self) -> Vec<usize> {
        self.slots
            .iter()
            .filter(|slot| slot.active && slot.net_addr.kind == NetAdrType::Bot)
            .map(|slot| slot.client_num)
            .collect()
    }

    /// Return `true` when `client_num` is in bounds and currently holds an active bot (`NA_BOT`).
    #[must_use]
    pub fn is_bot_slot(&self, client_num: usize) -> bool {
        self.slots
            .get(client_num)
            .is_some_and(|slot| slot.active && slot.net_addr.kind == NetAdrType::Bot)
    }

    fn active_bot_slot_mut(
        &mut self,
        client_num: usize,
    ) -> Result<&mut SvBotSlot, BotClientAllocError> {
        let Some(slot) = self.slots.get_mut(client_num) else {
            return Err(BotClientAllocError::InvalidSlot);
        };
        if !slot.active || slot.net_addr.kind != NetAdrType::Bot {
            return Err(BotClientAllocError::NotABot);
        }
        Ok(slot)
    }
}

// ============================================================================
// RCON Remote Command Server (`SVC_RemoteCommand` in `code/server/sv_main.c`)
// ============================================================================

/// Reasons an incoming RCON request was rejected by [`RconServer`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RconError {
    /// Server has an empty `rcon_password`, disabling remote administration.
    Disabled,
    /// A failed password attempt arrived within [`RCON_BAD_PASSWORD_DELAY_MS`] of
    /// the previous failed attempt and was silently dropped.
    RateLimited,
    /// Supplied password did not match the server's configured `rcon_password`.
    BadPassword,
    /// Password matched, but the supplied command text was empty or whitespace-only.
    EmptyCommand,
}

impl fmt::Display for RconError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("No rconpassword set on the server."),
            Self::RateLimited => f.write_str("RCON bad-password rate limit exceeded."),
            Self::BadPassword => f.write_str("Bad rconpassword."),
            Self::EmptyCommand => f.write_str("Empty rcon command."),
        }
    }
}

impl std::error::Error for RconError {}

/// Outcome of [`RconServer::authenticate_and_extract`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RconAuthOutcome {
    /// Authentication succeeded and `command` is ready to execute on the server console.
    Authorized {
        /// Trimmed remote command text preserving internal quoting.
        command: String,
    },
    /// Authentication or command validation failed.
    Rejected {
        /// Specific failure cause.
        error: RconError,
        /// Out-of-band `"\xff\xff\xff\xffprint\n..."` reply packet to send to the
        /// caller, or empty when silently dropped (e.g. [`RconError::RateLimited`]).
        response_oob: Vec<u8>,
    },
}

/// Private secret wrapper so `#[derive(Debug)]` on [`RconServer`] never leaks passwords.
#[derive(Clone, Default, Eq, PartialEq)]
struct RedactedPassword(String);

impl fmt::Debug for RedactedPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\"<redacted>\"")
    }
}

/// Server-side RCON authenticator and out-of-band reply formatter
/// (`SVC_RemoteCommand` in `code/server/sv_main.c`).
///
/// # Examples
///
/// ```
/// use ioq3_server::sv_bot::{RconAuthOutcome, RconServer};
///
/// let mut rcon = RconServer::new("hunter2");
/// let outcome = rcon.authenticate_and_extract("hunter2", "status", 1_000);
/// assert_eq!(
///     outcome,
///     RconAuthOutcome::Authorized {
///         command: "status".to_owned()
///     }
/// );
/// ```
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RconServer {
    rcon_password: RedactedPassword,
    last_bad_time_ms: Option<i32>,
}

impl RconServer {
    /// Create an RCON server configured with `rcon_password`.
    ///
    /// Passing an empty password disables RCON until a non-empty password is set.
    #[must_use]
    pub fn new(rcon_password: impl Into<String>) -> Self {
        Self {
            rcon_password: RedactedPassword(rcon_password.into()),
            last_bad_time_ms: None,
        }
    }

    /// Replace the configured server RCON password.
    pub fn set_password(&mut self, rcon_password: impl Into<String>) {
        self.rcon_password = RedactedPassword(rcon_password.into());
    }

    /// Return `true` when a non-empty `rcon_password` is configured.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !self.rcon_password.0.is_empty()
    }

    /// Timestamp in milliseconds of the last recorded bad-password failure, if any.
    #[must_use]
    pub const fn last_bad_time_ms(&self) -> Option<i32> {
        self.last_bad_time_ms
    }

    /// Authenticate an RCON request and extract the command string (`SVC_RemoteCommand`).
    ///
    /// Decision order:
    /// 1. Empty configured server password -> [`RconError::Disabled`] with
    ///    `"No rconpassword set on the server.\n"`.
    /// 2. Wrong password (checked via constant-time byte comparison) arriving strictly
    ///    within [`RCON_BAD_PASSWORD_DELAY_MS`] (`500 ms`) of `last_bad_time_ms` ->
    ///    [`RconError::RateLimited`] with an empty `response_oob` (silently dropped).
    /// 3. Wrong password outside the cooldown window -> records `last_bad_time_ms = Some(now_ms)`
    ///    and returns [`RconError::BadPassword`] with `"Bad rconpassword.\n"`.
    /// 4. Valid password with empty/whitespace-only command -> [`RconError::EmptyCommand`].
    /// 5. Valid password with non-empty command -> [`RconAuthOutcome::Authorized`].
    pub fn authenticate_and_extract(
        &mut self,
        password: &str,
        command: &str,
        now_ms: i32,
    ) -> RconAuthOutcome {
        if self.rcon_password.0.is_empty() {
            return RconAuthOutcome::Rejected {
                error: RconError::Disabled,
                response_oob: format_single_oob_print(RCON_DISABLED_MSG),
            };
        }

        if !constant_time_eq(self.rcon_password.0.as_bytes(), password.as_bytes()) {
            if let Some(last_bad) = self.last_bad_time_ms {
                let elapsed = now_ms.wrapping_sub(last_bad).cast_unsigned();
                if elapsed < RCON_BAD_PASSWORD_DELAY_MS.cast_unsigned() {
                    return RconAuthOutcome::Rejected {
                        error: RconError::RateLimited,
                        response_oob: Vec::new(),
                    };
                }
            }
            self.last_bad_time_ms = Some(now_ms);
            return RconAuthOutcome::Rejected {
                error: RconError::BadPassword,
                response_oob: format_single_oob_print(RCON_BAD_PASSWORD_MSG),
            };
        }

        let trimmed = command.trim();
        if trimmed.is_empty() {
            return RconAuthOutcome::Rejected {
                error: RconError::EmptyCommand,
                response_oob: format_single_oob_print(RCON_EMPTY_COMMAND_MSG),
            };
        }

        RconAuthOutcome::Authorized {
            command: trimmed.to_owned(),
        }
    }

    /// Split an RCON text reply into out-of-band `"\xff\xff\xff\xffprint\n<chunk>"`
    /// datagrams, each at most [`MAX_RCON_PACKET`] (`1024`) bytes long.
    ///
    /// Chunk boundaries always align on UTF-8 character boundaries so multibyte
    /// characters are never split across packets. An empty reply produces a single
    /// empty `"\xff\xff\xff\xffprint\n"` packet matching `Com_EndRedirect`.
    #[must_use]
    pub fn format_rcon_reply(output: &str) -> Vec<Vec<u8>> {
        let max_payload = MAX_RCON_PACKET - RCON_OOB_PRINT_PREFIX.len();
        if output.is_empty() {
            return vec![RCON_OOB_PRINT_PREFIX.to_vec()];
        }

        let mut packets = Vec::new();
        let mut remaining = output;
        while !remaining.is_empty() {
            let split_at = if remaining.len() <= max_payload {
                remaining.len()
            } else {
                let candidate = remaining.floor_char_boundary(max_payload);
                if candidate == 0 {
                    remaining.ceil_char_boundary(1)
                } else {
                    candidate
                }
            };
            let (chunk, rest) = remaining.split_at(split_at);
            packets.push(format_single_oob_print(chunk));
            remaining = rest;
        }
        packets
    }
}

fn format_single_oob_print(body: &str) -> Vec<u8> {
    let mut packet = Vec::with_capacity(RCON_OOB_PRINT_PREFIX.len().saturating_add(body.len()));
    packet.extend_from_slice(RCON_OOB_PRINT_PREFIX);
    packet.extend_from_slice(body.as_bytes());
    packet
}

/// Constant-time byte slice equality without early exit on byte or length mismatch.
fn constant_time_eq(secret: &[u8], candidate: &[u8]) -> bool {
    let mut diff: u8 = u8::from(secret.len() != candidate.len());
    let max_len = secret.len().max(candidate.len());
    for idx in 0..max_len {
        let a = secret.get(idx).copied().unwrap_or(0);
        let b = candidate.get(idx).copied().unwrap_or(0);
        diff |= black_box(a ^ b);
    }
    black_box(diff) == 0
}
