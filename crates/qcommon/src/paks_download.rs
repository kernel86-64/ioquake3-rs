//! Quake III Arena UDP windowed file/pak download protocol.
//!
//! This module ports the server-side download validation, sliding-window block
//! scheduler, and `nextdl` acknowledgement handling from
//! `code/server/sv_client.c` (`SV_BeginDownload_f`, `SV_WriteDownloadToClient`,
//! `SV_NextDownload_f`, `SV_StopDownload_f`, `SV_DoneDownload_f`), together
//! with the client-side `svc_download` framing and sequential reassembly from
//! `code/client/cl_parse.c` (`CL_ParseDownload`) and `code/client/cl_main.c`
//! (`CL_InitDownload`, `CL_BeginDownload`, `CL_NextDownload`).
//!
//! All session state lives inside explicit [`ServerDownloadSession`] and
//! [`ClientDownloadSession`] values with no global mutable state or filesystem
//! I/O side effects, and wire frames serialize through [`Msg`] in both
//! compressed bitstream and out-of-band modes.
//!
//! # Examples
//!
//! ```
//! use ioq3_qcommon::msg::Msg;
//! use ioq3_qcommon::net::MAX_MSGLEN;
//! use ioq3_qcommon::paks_download::{
//!     ClientDownloadSession, ClientDownloadStatus, DownloadAckOutcome, DownloadBlock,
//!     DownloadPolicy, ServerDownloadSession, validate_download_request,
//! };
//!
//! validate_download_request("baseq3/custom_map.pk3", DownloadPolicy::AllowAllNonIdPaks)?;
//!
//! let payload = vec![0xA5_u8; 4096];
//! let mut server = ServerDownloadSession::new("baseq3/custom_map.pk3", payload.clone());
//! let mut client = ClientDownloadSession::new("baseq3/custom_map.pk3");
//!
//! let mut assembled = None;
//! while let Some(block) = server.next_block_to_send() {
//!     let mut msg = Msg::new(MAX_MSGLEN);
//!     block.write_to_msg(&mut msg)?;
//!     msg.begin_reading();
//!     let wire_block = DownloadBlock::read_from_msg(&mut msg)?;
//!
//!     match client.handle_block(&wire_block)? {
//!         ClientDownloadStatus::InProgress { next_ack_block, .. } => {
//!             assert_eq!(
//!                 server.acknowledge_block(next_ack_block),
//!                 DownloadAckOutcome::Advanced
//!             );
//!         }
//!         ClientDownloadStatus::Completed { data } => {
//!             let eof_ack = client.last_ack_block().unwrap_or(0);
//!             assert_eq!(
//!                 server.acknowledge_block(eof_ack),
//!                 DownloadAckOutcome::Completed
//!             );
//!             assembled = Some(data);
//!         }
//!         ClientDownloadStatus::ServerError(err) => panic!("unexpected server error: {err}"),
//!     }
//! }
//! assert_eq!(assembled, Some(payload));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::fmt;

use crate::files::{NUM_ID_PAKS, filename_compare, is_id_pak};
use crate::msg::{Msg, MsgError};
use crate::net::MAX_MSGLEN;

/// Classic Quake III Arena sliding ACK window size (`MAX_DOWNLOAD_WINDOW` in
/// Q3A 1.32b `qcommon.h`; later ioquake3 builds allow up to 48 blocks).
///
/// The server will not have more than this many unacknowledged blocks in flight
/// simultaneously, preventing clients from overflowing their 64-slot reliable
/// command buffer with `nextdl` acknowledgements.
pub const MAX_DOWNLOAD_WINDOW: usize = 8;

/// Classic Quake III Arena default download chunk size in bytes
/// (`MAX_DOWNLOAD_BLKSIZE` in Q3A 1.32b `qcommon.h`; later ioquake3 builds
/// default to 1024 bytes).
pub const MAX_DOWNLOAD_BLKSIZE: usize = 2048;

/// High-throughput download chunk size in bytes (`MAX_DOWNLOAD_BLKSIZE_FAST`
/// = 8192 bytes) used for LAN or fast-download configurations.
pub const MAX_DOWNLOAD_BLKSIZE_FAST: usize = 0x2000;

/// Server-to-client command opcode for download frames (`svc_download` in
/// `enum svc_ops_e`, `code/qcommon/qcommon.h`).
///
/// Matches `svc_bad=0, svc_nop=1, svc_gamestate=2, svc_configstring=3,
/// svc_baseline=4, svc_serverCommand=5, svc_download=6`.
pub const SVC_DOWNLOAD: i32 = 6;

/// Maximum permitted payload bytes in a single `svc_download` chunk
/// (`sizeof(data)` = `MAX_MSGLEN` in `CL_ParseDownload`).
pub const MAX_DOWNLOAD_CHUNK_SIZE: usize = MAX_MSGLEN;

/// Stall timeout in milliseconds before the server rewinds its sliding window
/// and begins retransmitting unacknowledged blocks (`svs.time - downloadSendTime > 1000`
/// in `SV_WriteDownloadToClient`).
pub const DOWNLOAD_RETRANSMIT_TIMEOUT_MS: i32 = 1000;

/// `sv_allowDownload` / `cl_allowDownload` flag enabling autodownloads (`DLF_ENABLE`).
pub const DLF_ENABLE: i32 = 1;

/// `sv_allowDownload` / `cl_allowDownload` flag disabling HTTP/FTP redirects (`DLF_NO_REDIRECT`).
pub const DLF_NO_REDIRECT: i32 = 2;

/// `sv_allowDownload` / `cl_allowDownload` flag disabling UDP downloads (`DLF_NO_UDP`).
pub const DLF_NO_UDP: i32 = 4;

/// `cl_allowDownload` flag avoiding disconnect during redirected downloads (`DLF_NO_DISCONNECT`).
pub const DLF_NO_DISCONNECT: i32 = 8;

/// Official Quake III base game directory (`BASEGAME` in `code/qcommon/q_shared.h`).
const BASEGAME: &[u8] = b"baseq3";

/// Official Quake III Team Arena mission pack directory (`BASETA` in `code/qcommon/q_shared.h`).
const BASETA: &[u8] = b"missionpack";

/// Number of protected Team Arena pak archives (`NUM_TA_PAKS` in `code/qcommon/qcommon.h`).
const NUM_TA_PAKS: i32 = 4;

/// Cap on initial `Vec::reserve` capacity in [`ClientDownloadSession`] so an
/// untrusted block-0 `total_size` header cannot trigger an out-of-memory abort.
const MAX_INITIAL_RESERVE_BYTES: usize = 1024 * 1024;

/// Server download authorization policy governing client `.pk3` requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DownloadPolicy {
    /// Permit non-id `.pk3` downloads while rejecting official id Software
    /// archives (`baseq3/pak0..8` and `missionpack/pak0..3`).
    #[default]
    AllowAllNonIdPaks,
    /// Reject all UDP download requests (`sv_allowDownload` disabled or `DLF_NO_UDP`).
    Disabled,
    /// Permit `.pk3` downloads including official id Software archives.
    AllowWithIdPaks,
}

impl DownloadPolicy {
    /// Convert a Quake III `sv_allowDownload` bitmask into a [`DownloadPolicy`].
    ///
    /// Matches `SV_WriteDownloadToClient`, which rejects UDP downloads whenever
    /// [`DLF_ENABLE`] is clear or [`DLF_NO_UDP`] is set.
    #[must_use]
    pub const fn from_allow_download_flags(flags: i32) -> Self {
        if (flags & DLF_ENABLE) == 0 || (flags & DLF_NO_UDP) != 0 {
            Self::Disabled
        } else {
            Self::AllowAllNonIdPaks
        }
    }
}

/// Reason a server rejected a client's pak download request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DownloadRejectReason {
    /// Server autodownload is disabled by [`DownloadPolicy::Disabled`].
    Disabled,
    /// Request path is empty, absolute, contains `\\`, `:`, control/NUL bytes,
    /// empty segments, `.` segments, or an empty filename stem.
    InvalidPath,
    /// Request path contains a `..` parent-directory traversal sequence.
    DirectoryTraversal,
    /// Requested file does not have a `.pk3` extension (case-insensitive).
    ExtensionNotAllowed,
    /// Requested archive is a protected id Software pak (`baseq3/pak0..8` or
    /// `missionpack/pak0..3`).
    IdPakForbidden,
    /// Requested archive does not exist or is not in the server's referenced pak list.
    NotFound,
}

impl DownloadRejectReason {
    /// Build a human-readable Quake III server error message suitable for an
    /// error [`DownloadBlock`] (`block = 0`, `total_size = -1`).
    #[must_use]
    pub fn server_error_message(self, remote_name: &str) -> String {
        match self {
            Self::Disabled => format!(
                "Could not download \"{remote_name}\" because autodownloading is disabled on the server."
            ),
            Self::InvalidPath => format!("Invalid download path \"{remote_name}\"."),
            Self::DirectoryTraversal => {
                format!("Directory traversal rejected for download \"{remote_name}\".")
            }
            Self::ExtensionNotAllowed => {
                format!("File \"{remote_name}\" is not a .pk3 archive and cannot be downloaded.")
            }
            Self::IdPakForbidden => format!("Cannot autodownload id pk3 file \"{remote_name}\""),
            Self::NotFound => {
                format!("File \"{remote_name}\" not found on server for autodownloading.")
            }
        }
    }
}

impl fmt::Display for DownloadRejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("autodownloading is disabled on the server"),
            Self::InvalidPath => f.write_str("invalid download path"),
            Self::DirectoryTraversal => f.write_str("directory traversal rejected"),
            Self::ExtensionNotAllowed => f.write_str("only .pk3 files may be downloaded"),
            Self::IdPakForbidden => f.write_str("cannot autodownload protected id pk3 file"),
            Self::NotFound => f.write_str("requested pak file not found on server"),
        }
    }
}

impl std::error::Error for DownloadRejectReason {}

/// Returns `true` when `pak_without_ext` names an official id Software pak
/// archive (`baseq3/pak0`..`baseq3/pak8` or `missionpack/pak0`..`missionpack/pak3`).
///
/// Mirrors the `FS_idPak` checks in `SV_WriteDownloadToClient`.
#[must_use]
pub fn is_protected_id_pak(pak_without_ext: &str) -> bool {
    let bytes = pak_without_ext.as_bytes();
    is_id_pak(bytes, BASEGAME, NUM_ID_PAKS) || is_id_pak(bytes, BASETA, NUM_TA_PAKS)
}

/// Validate a client's requested remote pak path against security guards and
/// server download policy (`SV_BeginDownload_f` / `SV_WriteDownloadToClient`).
///
/// Rejects disabled servers, `..` traversal sequences, backslashes (`\\`),
/// colons (`:`), leading or trailing slashes (`/`), empty or `.` path segments,
/// NUL or control characters, non-`.pk3` extensions, and official id Software
/// paks (`baseq3/pak0..8`, `missionpack/pak0..3`) unless
/// [`DownloadPolicy::AllowWithIdPaks`] is selected.
///
/// # Errors
///
/// Returns the matching [`DownloadRejectReason`] variant when the request fails
/// policy or path validation.
pub fn validate_download_request(
    remote_name: &str,
    policy: DownloadPolicy,
) -> Result<(), DownloadRejectReason> {
    if matches!(policy, DownloadPolicy::Disabled) {
        return Err(DownloadRejectReason::Disabled);
    }

    if remote_name.is_empty() || remote_name.bytes().any(|b| b == 0 || b.is_ascii_control()) {
        return Err(DownloadRejectReason::InvalidPath);
    }

    // Check `..` before `\` so Windows-style `..\secret.pk3` is classified as
    // directory traversal rather than a generic invalid path.
    if remote_name.contains("..") {
        return Err(DownloadRejectReason::DirectoryTraversal);
    }

    if remote_name.contains('\\')
        || remote_name.contains(':')
        || remote_name.starts_with('/')
        || remote_name.ends_with('/')
    {
        return Err(DownloadRejectReason::InvalidPath);
    }

    let mut filename = "";
    for segment in remote_name.split('/') {
        if segment.is_empty() || segment == "." {
            return Err(DownloadRejectReason::InvalidPath);
        }
        filename = segment;
    }

    let Some((file_stem, ext)) = filename.rsplit_once('.') else {
        return Err(DownloadRejectReason::ExtensionNotAllowed);
    };

    if !ext.eq_ignore_ascii_case("pk3") {
        return Err(DownloadRejectReason::ExtensionNotAllowed);
    }

    if file_stem.is_empty() {
        return Err(DownloadRejectReason::InvalidPath);
    }

    let stem_len = remote_name.len() - ext.len() - 1;
    let Some(pak_without_ext) = remote_name.get(..stem_len) else {
        return Err(DownloadRejectReason::InvalidPath);
    };

    if matches!(policy, DownloadPolicy::AllowAllNonIdPaks) && is_protected_id_pak(pak_without_ext) {
        return Err(DownloadRejectReason::IdPakForbidden);
    }

    Ok(())
}

/// Validate a download request and confirm that the requested archive appears
/// in the server's referenced pak list (`FS_ReferencedPakNames` check in
/// `SV_WriteDownloadToClient`).
///
/// Each entry in `referenced_paks` should follow Quake III's pak naming form
/// without the `.pk3` extension (for example `"baseq3/custom_map"`).
///
/// # Errors
///
/// Returns any [`DownloadRejectReason`] produced by [`validate_download_request`],
/// or [`DownloadRejectReason::NotFound`] when the pak is not referenced.
pub fn validate_referenced_download_request(
    remote_name: &str,
    policy: DownloadPolicy,
    referenced_paks: &[&str],
) -> Result<(), DownloadRejectReason> {
    validate_download_request(remote_name, policy)?;

    let stem_len = remote_name.len().saturating_sub(4);
    let Some(pak_without_ext) = remote_name.get(..stem_len) else {
        return Err(DownloadRejectReason::InvalidPath);
    };

    let is_referenced = referenced_paks
        .iter()
        .any(|candidate| !filename_compare(candidate.as_bytes(), pak_without_ext.as_bytes()));

    if !is_referenced {
        return Err(DownloadRejectReason::NotFound);
    }

    Ok(())
}

/// Errors produced by download wire framing, session configuration, and client
/// block ingestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadError {
    /// Underlying [`MsgError`] returned while encoding or decoding a [`Msg`].
    Msg(MsgError),
    /// Wire command byte did not equal [`SVC_DOWNLOAD`].
    UnexpectedOpcode {
        /// Expected command byte ([`SVC_DOWNLOAD`]).
        expected: i32,
        /// Command byte actually read from the message.
        got: i32,
    },
    /// Incoming block sequence number did not match the client's expected block.
    ///
    /// Client session state is left untouched so a subsequent retransmission of
    /// `expected` can resume the transfer cleanly.
    UnexpectedBlock {
        /// Next sequential block index expected by the client.
        expected: i32,
        /// Block index received in the wire frame.
        got: i32,
    },
    /// Chunk payload exceeded [`MAX_DOWNLOAD_CHUNK_SIZE`] (`MAX_MSGLEN`).
    InvalidChunkSize {
        /// Chunk payload length in bytes.
        size: usize,
        /// Maximum permitted chunk length in bytes.
        max: usize,
    },
    /// Block `0` arrived without the mandatory `total_size` field.
    MissingTotalSize,
    /// Client received another block after the download had already finished.
    AlreadyCompleted,
    /// Client received another block after a server error already aborted the
    /// session.
    SessionFailed,
    /// Cumulative payload bytes exceeded the `total_size` declared in block `0`
    /// or overflowed `i32`.
    SizeExceeded {
        /// Total bytes accumulated including the rejected block.
        received: usize,
        /// Total file size announced in block `0`.
        declared_total: i32,
    },
    /// Session configuration parameter fell outside valid protocol bounds.
    InvalidConfig(&'static str),
}

impl From<MsgError> for DownloadError {
    fn from(err: MsgError) -> Self {
        Self::Msg(err)
    }
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Msg(err) => write!(f, "download message framing error: {err}"),
            Self::UnexpectedOpcode { expected, got } => {
                write!(
                    f,
                    "unexpected download opcode: expected {expected}, got {got}"
                )
            }
            Self::UnexpectedBlock { expected, got } => {
                write!(f, "CL_ParseDownload: expected block {expected}, got {got}")
            }
            Self::InvalidChunkSize { size, max } => {
                write!(
                    f,
                    "CL_ParseDownload: invalid size {size} for download chunk (max {max})"
                )
            }
            Self::MissingTotalSize => f.write_str("CL_ParseDownload: block 0 missing total_size"),
            Self::AlreadyCompleted => f.write_str("download session has already completed"),
            Self::SessionFailed => f.write_str("download session failed after server error"),
            Self::SizeExceeded {
                received,
                declared_total,
            } => write!(
                f,
                "download payload ({received} bytes) exceeds declared size ({declared_total} bytes)"
            ),
            Self::InvalidConfig(reason) => write!(f, "invalid download configuration: {reason}"),
        }
    }
}

impl std::error::Error for DownloadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Msg(err) => Some(err),
            _ => None,
        }
    }
}

/// A single Quake III `svc_download` wire frame carrying a file chunk, a
/// zero-length EOF terminator, or a block-0 server error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadBlock {
    /// Zero-based sequential block index (`i16`/`u16` on the wire).
    pub block: i32,
    /// Total file size in bytes (present on block `0`; negative `-1` denotes a
    /// server error carrying [`Self::error_message`]).
    pub total_size: Option<i32>,
    /// Raw chunk payload bytes (empty on EOF blocks and error blocks).
    pub data: Vec<u8>,
    /// Server-supplied NUL-terminated error message when `block == 0` and
    /// `total_size < 0`.
    pub error_message: Option<String>,
}

impl DownloadBlock {
    /// Construct a data-bearing [`DownloadBlock`].
    #[must_use]
    pub fn data_block(block: i32, total_size: Option<i32>, data: Vec<u8>) -> Self {
        Self {
            block,
            total_size,
            data,
            error_message: None,
        }
    }

    /// Construct a zero-length EOF [`DownloadBlock`].
    ///
    /// Pass `Some(0)` for `total_size` when terminating an empty 0-byte file at
    /// block `0`, and `None` for non-zero EOF blocks.
    #[must_use]
    pub fn eof(block: i32, total_size: Option<i32>) -> Self {
        Self {
            block,
            total_size,
            data: Vec::new(),
            error_message: None,
        }
    }

    /// Construct a block-0 server error [`DownloadBlock`] (`total_size = -1`).
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            block: 0,
            total_size: Some(-1),
            data: Vec::new(),
            error_message: Some(message.into()),
        }
    }

    /// Returns `true` when this frame represents a server download error
    /// (`total_size < 0` or an error message is attached).
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.error_message.is_some() || self.total_size.is_some_and(|size| size < 0)
    }

    /// Returns `true` when this frame is a zero-length EOF marker (and not an
    /// error block).
    #[must_use]
    pub fn is_eof(&self) -> bool {
        !self.is_error() && self.data.is_empty()
    }

    /// Serialize this block's wire payload into `msg` using the exact Quake III
    /// `svc_download` field layout (after the [`SVC_DOWNLOAD`] command byte).
    ///
    /// Layout:
    /// - `block: i16` (low 16 bits of [`Self::block`])
    /// - if `block == 0`: `total_size: i32`, and if `total_size < 0`, a
    ///   NUL-terminated error string (with no trailing length/payload)
    /// - otherwise: `data_len: i16` followed by `data_len` raw payload bytes
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::BadBits`] if [`Self::block`] is negative or an error
    /// payload is placed on a non-zero block, or [`MsgError::CopyTooSmall`] if
    /// [`Self::data`] exceeds [`MAX_DOWNLOAD_CHUNK_SIZE`] or overflows `msg`.
    pub fn write_to_msg(&self, msg: &mut Msg) -> Result<(), MsgError> {
        if self.block < 0 {
            return Err(MsgError::BadBits(self.block));
        }

        let is_err = self.is_error();
        if is_err && self.block != 0 {
            return Err(MsgError::BadBits(self.block));
        }

        if self.data.len() > MAX_DOWNLOAD_CHUNK_SIZE {
            return Err(MsgError::CopyTooSmall {
                length: MAX_DOWNLOAD_CHUNK_SIZE,
                cursize: self.data.len(),
            });
        }

        msg.write_short(self.block & 0xFFFF);

        if self.block == 0 {
            if is_err {
                let err_size = self.total_size.filter(|&size| size < 0).unwrap_or(-1);
                msg.write_long(err_size);
                msg.write_string(self.error_message.as_deref().unwrap_or(""));
                return check_msg_write_overflow(msg);
            }

            let fallback_size = i32::try_from(self.data.len()).unwrap_or(i32::MAX);
            msg.write_long(self.total_size.unwrap_or(fallback_size));
        }

        let Ok(data_len) = i32::try_from(self.data.len()) else {
            return Err(MsgError::CopyTooSmall {
                length: MAX_DOWNLOAD_CHUNK_SIZE,
                cursize: self.data.len(),
            });
        };
        msg.write_short(data_len);

        if !self.data.is_empty() {
            msg.write_data(&self.data);
        }

        check_msg_write_overflow(msg)
    }

    /// Deserialize a [`DownloadBlock`] from `msg` starting at `block: i16`
    /// (the exact point where `CL_ParseDownload` begins reading after
    /// `CL_ParseServerMessage` consumes [`SVC_DOWNLOAD`]).
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::CopyTooSmall`] if `msg` is truncated or declares a
    /// chunk larger than [`MAX_DOWNLOAD_CHUNK_SIZE`], or [`MsgError::BadBits`]
    /// if the encoded `data_len` is negative.
    pub fn read_from_msg(msg: &mut Msg) -> Result<Self, MsgError> {
        Self::read_from_msg_for_block(msg, 0)
    }

    /// Deserialize a [`DownloadBlock`] while taking the client's current
    /// `expected_block` counter into account for 16-bit wraparound past block
    /// `65535` (`if (!block && !clc.downloadBlock)` in `CL_ParseDownload`).
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::CopyTooSmall`] if `msg` is truncated or declares a
    /// chunk larger than [`MAX_DOWNLOAD_CHUNK_SIZE`], or [`MsgError::BadBits`]
    /// if the encoded `data_len` is negative.
    pub fn read_from_msg_for_block(msg: &mut Msg, expected_block: i32) -> Result<Self, MsgError> {
        let raw_block = msg.read_short();
        check_msg_read_bounds(msg)?;
        let block = raw_block & 0xFFFF;

        let total_size = if block == 0 && expected_block == 0 {
            let size = msg.read_long();
            check_msg_read_bounds(msg)?;
            if size < 0 {
                let err = msg.read_string();
                check_msg_read_bounds(msg)?;
                return Ok(Self {
                    block: 0,
                    total_size: Some(size),
                    data: Vec::new(),
                    error_message: Some(err),
                });
            }
            Some(size)
        } else {
            None
        };

        let raw_len = msg.read_short();
        check_msg_read_bounds(msg)?;
        if raw_len < 0 {
            return Err(MsgError::BadBits(raw_len));
        }

        let Ok(data_len) = usize::try_from(raw_len) else {
            return Err(MsgError::BadBits(raw_len));
        };
        if data_len > MAX_DOWNLOAD_CHUNK_SIZE {
            return Err(MsgError::CopyTooSmall {
                length: MAX_DOWNLOAD_CHUNK_SIZE,
                cursize: data_len,
            });
        }

        let mut data = vec![0_u8; data_len];
        if data_len > 0 {
            msg.read_data(&mut data);
            check_msg_read_bounds(msg)?;
        }

        Ok(Self {
            block,
            total_size,
            data,
            error_message: None,
        })
    }

    /// Write the leading [`SVC_DOWNLOAD`] command byte followed by the block
    /// payload (`SV_WriteDownloadToClient`).
    ///
    /// # Errors
    ///
    /// Propagates any [`MsgError`] returned by [`Self::write_to_msg`].
    pub fn write_svc_message(&self, msg: &mut Msg) -> Result<(), MsgError> {
        msg.write_byte(SVC_DOWNLOAD);
        check_msg_write_overflow(msg)?;
        self.write_to_msg(msg)
    }

    /// Read and verify the leading [`SVC_DOWNLOAD`] command byte, then decode
    /// the trailing [`DownloadBlock`].
    ///
    /// # Errors
    ///
    /// Returns [`DownloadError::Msg`] on buffer underflow or malformed length,
    /// or [`DownloadError::UnexpectedOpcode`] if the command byte does not
    /// equal [`SVC_DOWNLOAD`].
    pub fn read_svc_message(msg: &mut Msg) -> Result<Self, DownloadError> {
        let opcode = msg.read_byte();
        check_msg_read_bounds(msg)?;
        if opcode != SVC_DOWNLOAD {
            return Err(DownloadError::UnexpectedOpcode {
                expected: SVC_DOWNLOAD,
                got: opcode,
            });
        }
        Ok(Self::read_from_msg(msg)?)
    }
}

fn check_msg_write_overflow(msg: &Msg) -> Result<(), MsgError> {
    if msg.overflowed() {
        return Err(MsgError::CopyTooSmall {
            length: usize::try_from(msg.maxsize()).unwrap_or(0),
            cursize: usize::try_from(msg.cursize()).unwrap_or(usize::MAX),
        });
    }
    Ok(())
}

fn check_msg_read_bounds(msg: &Msg) -> Result<(), MsgError> {
    if msg.readcount() > msg.cursize() {
        return Err(MsgError::CopyTooSmall {
            length: usize::try_from(msg.cursize()).unwrap_or(0),
            cursize: usize::try_from(msg.readcount()).unwrap_or(usize::MAX),
        });
    }
    Ok(())
}

/// Outcome of processing a client's `nextdl <block>` acknowledgement on the
/// server (`SV_NextDownload_f`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DownloadAckOutcome {
    /// Expected in-order data block was acknowledged; the sliding window
    /// advanced by one block.
    Advanced,
    /// Client re-acknowledged an earlier block, signaling packet loss; the
    /// server rewound `xmit_block` to the returned block index for immediate
    /// retransmission.
    RetransmitFrom(i32),
    /// Client acknowledged the zero-length EOF block; the transfer is complete.
    Completed,
    /// Acknowledgement was negative, ahead of `client_block`, or referenced a
    /// block not yet transmitted (or session was aborted).
    OutOfOrder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EofState {
    Pending,
    Sent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerTransferState {
    Active,
    Completed,
    Aborted,
}

/// Server-side sliding-window download sender (`SV_WriteDownloadToClient` /
/// `SV_NextDownload_f` / `SV_StopDownload_f`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerDownloadSession {
    remote_name: String,
    file_data: Vec<u8>,
    total_size: i32,
    current_block: i32,
    client_block: i32,
    xmit_block: i32,
    block_size: usize,
    eof_state: EofState,
    window_size: usize,
    transfer_state: ServerTransferState,
    last_send_time_ms: i32,
}

impl ServerDownloadSession {
    /// Start a new download session using [`MAX_DOWNLOAD_BLKSIZE`] (2048 bytes)
    /// chunks and a [`MAX_DOWNLOAD_WINDOW`] (8 blocks) sliding window.
    #[must_use]
    pub fn new(remote_name: impl Into<String>, file_data: Vec<u8>) -> Self {
        let total_size = i32::try_from(file_data.len()).unwrap_or(i32::MAX);
        Self {
            remote_name: remote_name.into(),
            file_data,
            total_size,
            current_block: 0,
            client_block: 0,
            xmit_block: 0,
            block_size: MAX_DOWNLOAD_BLKSIZE,
            eof_state: EofState::Pending,
            window_size: MAX_DOWNLOAD_WINDOW,
            transfer_state: ServerTransferState::Active,
            last_send_time_ms: 0,
        }
    }

    /// Start a download session with custom `block_size` and `window_size`
    /// bounds (for example [`MAX_DOWNLOAD_BLKSIZE_FAST`] or ioq3's 48-block
    /// window).
    ///
    /// # Errors
    ///
    /// Returns [`DownloadError::InvalidConfig`] if `block_size` is `0` or
    /// exceeds [`MAX_DOWNLOAD_CHUNK_SIZE`], `window_size` is `0` or does not
    /// fit in `i32`, or `file_data.len()` exceeds `i32::MAX`.
    pub fn with_config(
        remote_name: impl Into<String>,
        file_data: Vec<u8>,
        block_size: usize,
        window_size: usize,
    ) -> Result<Self, DownloadError> {
        if block_size == 0 || block_size > MAX_DOWNLOAD_CHUNK_SIZE {
            return Err(DownloadError::InvalidConfig(
                "block_size must be in 1..=MAX_DOWNLOAD_CHUNK_SIZE",
            ));
        }
        if window_size == 0 || i32::try_from(window_size).is_err() {
            return Err(DownloadError::InvalidConfig(
                "window_size must be in 1..=i32::MAX",
            ));
        }
        let Ok(total_size) = i32::try_from(file_data.len()) else {
            return Err(DownloadError::InvalidConfig(
                "file_data length exceeds i32::MAX",
            ));
        };

        Ok(Self {
            remote_name: remote_name.into(),
            file_data,
            total_size,
            current_block: 0,
            client_block: 0,
            xmit_block: 0,
            block_size,
            eof_state: EofState::Pending,
            window_size,
            transfer_state: ServerTransferState::Active,
            last_send_time_ms: 0,
        })
    }

    /// Validate `remote_name` against `policy` and create a default
    /// [`ServerDownloadSession`] if permitted.
    ///
    /// # Errors
    ///
    /// Propagates any [`DownloadRejectReason`] from
    /// [`validate_download_request`].
    pub fn begin_validated(
        remote_name: impl Into<String>,
        file_data: Vec<u8>,
        policy: DownloadPolicy,
    ) -> Result<Self, DownloadRejectReason> {
        let name = remote_name.into();
        validate_download_request(&name, policy)?;
        Ok(Self::new(name, file_data))
    }

    /// Requested remote file path.
    #[must_use]
    pub fn remote_name(&self) -> &str {
        &self.remote_name
    }

    /// Underlying file payload bytes.
    #[must_use]
    pub fn file_data(&self) -> &[u8] {
        &self.file_data
    }

    /// Total file size in bytes announced on block `0`.
    #[must_use]
    pub const fn total_size(&self) -> i32 {
        self.total_size
    }

    /// Highest block index staged into the active window (exclusive upper bound).
    #[must_use]
    pub const fn current_block(&self) -> i32 {
        self.current_block
    }

    /// Next unacknowledged block index expected in a `nextdl` command.
    #[must_use]
    pub const fn client_block(&self) -> i32 {
        self.client_block
    }

    /// Next block index that [`Self::next_block_to_send`] will transmit.
    #[must_use]
    pub const fn xmit_block(&self) -> i32 {
        self.xmit_block
    }

    /// Configured payload chunk size in bytes.
    #[must_use]
    pub const fn block_size(&self) -> usize {
        self.block_size
    }

    /// Configured maximum number of unacknowledged blocks in flight.
    #[must_use]
    pub const fn window_size(&self) -> usize {
        self.window_size
    }

    /// Whether the trailing zero-length EOF block has been emitted at least once.
    #[must_use]
    pub const fn eof_sent(&self) -> bool {
        matches!(self.eof_state, EofState::Sent)
    }

    /// Whether the client has acknowledged the final EOF block.
    #[must_use]
    pub const fn is_completed(&self) -> bool {
        matches!(self.transfer_state, ServerTransferState::Completed)
    }

    /// Whether the session was aborted via [`Self::abort`] (`SV_StopDownload_f`).
    #[must_use]
    pub const fn is_aborted(&self) -> bool {
        matches!(self.transfer_state, ServerTransferState::Aborted)
    }

    /// Number of transmitted blocks currently awaiting acknowledgement.
    #[must_use]
    pub fn in_flight_blocks(&self) -> usize {
        usize::try_from(self.xmit_block.saturating_sub(self.client_block)).unwrap_or(0)
    }

    /// Zero-based index of the terminating zero-length EOF block.
    ///
    /// Equal to `0` for an empty file, and `ceil(file_data.len() / block_size)`
    /// otherwise.
    #[must_use]
    pub fn eof_block_index(&self) -> i32 {
        let eof_idx = self.file_data.len().div_ceil(self.block_size);
        i32::try_from(eof_idx).unwrap_or(i32::MAX)
    }

    /// Total number of blocks in this transfer including the trailing EOF block.
    #[must_use]
    pub fn total_blocks(&self) -> i32 {
        self.eof_block_index().saturating_add(1)
    }

    /// Abort the download session (`SV_StopDownload_f` / `SV_CloseDownload`).
    pub fn abort(&mut self) {
        self.transfer_state = ServerTransferState::Aborted;
    }

    /// Rewind `xmit_block` back to `client_block` so unacknowledged in-flight
    /// blocks are retransmitted on subsequent [`Self::next_block_to_send`] calls.
    ///
    /// Returns `Some(client_block)` when the session is active and has blocks
    /// remaining to transmit, or `None` when already completed or aborted.
    pub fn trigger_retransmit(&mut self) -> Option<i32> {
        if !matches!(self.transfer_state, ServerTransferState::Active) {
            return None;
        }
        self.xmit_block = self.client_block;
        Some(self.client_block)
    }

    /// Produce the next [`DownloadBlock`] permitted by the sliding window
    /// (`xmit_block - client_block < window_size`), or `None` when the window
    /// is full or the session has ended.
    ///
    /// Block `0` carries `total_size = Some(self.total_size)`, subsequent data
    /// blocks carry `total_size = None`, and the final block at
    /// [`Self::eof_block_index`] carries an empty payload (`data = Vec::new()`).
    pub fn next_block_to_send(&mut self) -> Option<DownloadBlock> {
        if !matches!(self.transfer_state, ServerTransferState::Active) {
            return None;
        }

        self.stage_window();

        let window_i32 = i32::try_from(self.window_size).unwrap_or(i32::MAX);
        if self.xmit_block.saturating_sub(self.client_block) >= window_i32 {
            return None;
        }
        if self.xmit_block >= self.current_block {
            return None;
        }

        let block_idx = self.xmit_block;
        let block = self.build_block(block_idx);
        self.xmit_block = self.xmit_block.saturating_add(1);
        if block_idx == self.eof_block_index() {
            self.eof_state = EofState::Sent;
        }
        Some(block)
    }

    /// Time-aware variant of [`Self::next_block_to_send`] matching
    /// `SV_WriteDownloadToClient`: if the sliding window is full and more than
    /// [`DOWNLOAD_RETRANSMIT_TIMEOUT_MS`] milliseconds have elapsed since the
    /// last transmission or acknowledgement, rewinds `xmit_block` to
    /// `client_block` and begins retransmitting automatically.
    pub fn next_block_to_send_at(&mut self, now_ms: i32) -> Option<DownloadBlock> {
        if !matches!(self.transfer_state, ServerTransferState::Active) {
            return None;
        }

        self.stage_window();

        if self.xmit_block == self.current_block && self.client_block < self.current_block {
            if now_ms.saturating_sub(self.last_send_time_ms) > DOWNLOAD_RETRANSMIT_TIMEOUT_MS {
                self.xmit_block = self.client_block;
            } else {
                return None;
            }
        }

        let block = self.next_block_to_send()?;
        self.last_send_time_ms = now_ms;
        Some(block)
    }

    /// Process a client `nextdl <acked_block>` acknowledgement
    /// (`SV_NextDownload_f`).
    ///
    /// - If `acked_block == client_block` (and was already transmitted):
    ///   completes the session when `acked_block` is the EOF block, otherwise
    ///   advances `client_block` and returns [`DownloadAckOutcome::Advanced`].
    /// - If `0 <= acked_block < client_block`: treats the duplicate ACK as a
    ///   retransmission signal, rewinds `xmit_block` to `client_block`, and
    ///   returns [`DownloadAckOutcome::RetransmitFrom`].
    /// - Otherwise returns [`DownloadAckOutcome::OutOfOrder`].
    pub fn acknowledge_block(&mut self, acked_block: i32) -> DownloadAckOutcome {
        match self.transfer_state {
            ServerTransferState::Aborted => return DownloadAckOutcome::OutOfOrder,
            ServerTransferState::Completed => {
                if acked_block == self.eof_block_index() {
                    return DownloadAckOutcome::Completed;
                }
                return DownloadAckOutcome::OutOfOrder;
            }
            ServerTransferState::Active => {}
        }

        if acked_block < 0 {
            return DownloadAckOutcome::OutOfOrder;
        }

        if acked_block == self.client_block {
            if acked_block >= self.xmit_block {
                return DownloadAckOutcome::OutOfOrder;
            }

            if acked_block == self.eof_block_index() {
                self.client_block = self.client_block.saturating_add(1);
                self.transfer_state = ServerTransferState::Completed;
                return DownloadAckOutcome::Completed;
            }

            self.client_block = self.client_block.saturating_add(1);
            self.stage_window();
            return DownloadAckOutcome::Advanced;
        }

        if acked_block < self.client_block {
            self.xmit_block = self.client_block;
            return DownloadAckOutcome::RetransmitFrom(self.client_block);
        }

        DownloadAckOutcome::OutOfOrder
    }

    /// Time-aware variant of [`Self::acknowledge_block`] that refreshes the
    /// server stall timer (`cl->downloadSendTime = svs.time`) whenever the
    /// window advances.
    pub fn acknowledge_block_at(&mut self, acked_block: i32, now_ms: i32) -> DownloadAckOutcome {
        let outcome = self.acknowledge_block(acked_block);
        if matches!(outcome, DownloadAckOutcome::Advanced) {
            self.last_send_time_ms = now_ms;
        }
        outcome
    }

    /// Parse a reliable client command of the form `"nextdl <block>"` into its
    /// integer block index (`SV_NextDownload_f`).
    #[must_use]
    pub fn parse_nextdl_command(command: &str) -> Option<i32> {
        let mut parts = command.split_ascii_whitespace();
        let verb = parts.next()?;
        if !verb.eq_ignore_ascii_case("nextdl") {
            return None;
        }
        let arg = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        arg.parse::<i32>().ok()
    }

    fn stage_window(&mut self) {
        let window_i32 = i32::try_from(self.window_size).unwrap_or(i32::MAX);
        let limit = self
            .client_block
            .saturating_add(window_i32)
            .min(self.total_blocks());
        if self.current_block < limit {
            self.current_block = limit;
        }
    }

    fn build_block(&self, block_idx: i32) -> DownloadBlock {
        let total_size = if block_idx == 0 {
            Some(self.total_size)
        } else {
            None
        };

        if block_idx >= self.eof_block_index() {
            return DownloadBlock::eof(block_idx, total_size);
        }

        let start = usize::try_from(block_idx)
            .ok()
            .and_then(|idx| idx.checked_mul(self.block_size))
            .unwrap_or(self.file_data.len());
        let end = start
            .saturating_add(self.block_size)
            .min(self.file_data.len());
        let data = self.file_data.get(start..end).unwrap_or(&[]).to_vec();

        DownloadBlock::data_block(block_idx, total_size, data)
    }
}

/// Result of processing a single [`DownloadBlock`] on the client
/// (`CL_ParseDownload`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientDownloadStatus {
    /// Chunk accepted in exact sequence; send `nextdl <next_ack_block>` to the
    /// server (see [`ClientDownloadSession::nextdl_command`]).
    InProgress {
        /// Block index just accepted and ready to acknowledge.
        next_ack_block: i32,
        /// Cumulative file bytes received so far.
        bytes_received: i32,
        /// Total file size announced in block `0`.
        total_size: i32,
    },
    /// Zero-length EOF block accepted; `data` contains the complete assembled
    /// file. Send the final [`ClientDownloadSession::nextdl_command`] so the
    /// server closes its session.
    Completed {
        /// Complete reassembled file bytes.
        data: Vec<u8>,
    },
    /// Server rejected the download on block `0` (`total_size < 0`) with the
    /// given diagnostic message.
    ServerError(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientTransferState {
    Receiving,
    Completed,
    Failed,
}

/// Client-side sequential download receiver (`CL_ParseDownload` /
/// `CL_BeginDownload` / `CL_NextDownload`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientDownloadSession {
    remote_name: String,
    expected_block: i32,
    total_size: i32,
    received_bytes: i32,
    buffer: Vec<u8>,
    last_ack_block: Option<i32>,
    state: ClientTransferState,
}

impl ClientDownloadSession {
    /// Create a new client download session awaiting block `0` of `remote_name`.
    #[must_use]
    pub fn new(remote_name: impl Into<String>) -> Self {
        Self {
            remote_name: remote_name.into(),
            expected_block: 0,
            total_size: 0,
            received_bytes: 0,
            buffer: Vec::new(),
            last_ack_block: None,
            state: ClientTransferState::Receiving,
        }
    }

    /// Requested remote file path.
    #[must_use]
    pub fn remote_name(&self) -> &str {
        &self.remote_name
    }

    /// Next sequential block index expected from the server.
    #[must_use]
    pub const fn expected_block(&self) -> i32 {
        self.expected_block
    }

    /// Total file size in bytes declared in block `0` (`0` before block `0`).
    #[must_use]
    pub const fn total_size(&self) -> i32 {
        self.total_size
    }

    /// Cumulative payload bytes accepted so far.
    #[must_use]
    pub const fn received_bytes(&self) -> i32 {
        self.received_bytes
    }

    /// Bytes accumulated so far in receive order.
    #[must_use]
    pub fn buffer(&self) -> &[u8] {
        &self.buffer
    }

    /// Whether the zero-length EOF block has been received.
    #[must_use]
    pub const fn is_completed(&self) -> bool {
        matches!(self.state, ClientTransferState::Completed)
    }

    /// Most recently accepted block index, if at least one block was accepted.
    #[must_use]
    pub const fn last_ack_block(&self) -> Option<i32> {
        self.last_ack_block
    }

    /// Reliable client command to request this download from the server
    /// (`CL_BeginDownload`).
    #[must_use]
    pub fn download_command(&self) -> String {
        format!("download {}", self.remote_name)
    }

    /// Reliable client command acknowledging the most recently accepted block
    /// (`"nextdl <block>"`), or `None` before block `0` has been accepted.
    #[must_use]
    pub fn nextdl_command(&self) -> Option<String> {
        self.last_ack_block.map(|block| format!("nextdl {block}"))
    }

    /// Reliable client command to abort an active download (`SV_StopDownload_f`).
    #[must_use]
    pub const fn stopdl_command() -> &'static str {
        "stopdl"
    }

    /// Reliable client command indicating all downloads are complete
    /// (`SV_DoneDownload_f`).
    #[must_use]
    pub const fn donedl_command() -> &'static str {
        "donedl"
    }

    /// Download completion percentage in `0.0..=100.0`.
    ///
    /// Returns `100.0` once completed (including for zero-byte files) and `0.0`
    /// before block `0` declares a positive [`Self::total_size`].
    #[must_use]
    pub fn progress_percent(&self) -> f32 {
        if self.is_completed() {
            return 100.0;
        }
        if self.total_size <= 0 {
            return 0.0;
        }
        let pct =
            (f64::from(self.received_bytes) * 100.0 / f64::from(self.total_size)).clamp(0.0, 100.0);
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "clamped percentage in 0.0..=100.0 fits cleanly within f32 range"
        )]
        {
            pct as f32
        }
    }

    /// Validate and ingest an incoming [`DownloadBlock`] (`CL_ParseDownload`).
    ///
    /// Verifies exact sequential block ordering (using 16-bit masked comparison
    /// `(expected_block & 0xFFFF) == (block.block & 0xFFFF)` just like C),
    /// records `total_size` or surfaces [`ClientDownloadStatus::ServerError`] on
    /// block `0`, appends non-empty chunk data, and finalizes on a zero-length
    /// EOF block.
    ///
    /// # Errors
    ///
    /// - [`DownloadError::AlreadyCompleted`] if the transfer has already ended.
    /// - [`DownloadError::SessionFailed`] if the session previously received a
    ///   server error.
    /// - [`DownloadError::UnexpectedBlock`] if `block.block` is negative or does
    ///   not match [`Self::expected_block`] (leaving session state unchanged).
    /// - [`DownloadError::MissingTotalSize`] if block `0` omitted `total_size`.
    /// - [`DownloadError::InvalidChunkSize`] if `block.data.len()` exceeds
    ///   [`MAX_DOWNLOAD_CHUNK_SIZE`].
    /// - [`DownloadError::SizeExceeded`] if total received bytes would exceed
    ///   the `total_size` declared in block `0` or `i32::MAX`.
    pub fn handle_block(
        &mut self,
        block: &DownloadBlock,
    ) -> Result<ClientDownloadStatus, DownloadError> {
        match self.state {
            ClientTransferState::Completed => return Err(DownloadError::AlreadyCompleted),
            ClientTransferState::Failed => return Err(DownloadError::SessionFailed),
            ClientTransferState::Receiving => {}
        }

        if block.block < 0 || (self.expected_block & 0xFFFF) != (block.block & 0xFFFF) {
            return Err(DownloadError::UnexpectedBlock {
                expected: self.expected_block,
                got: block.block,
            });
        }

        let effective_total_size = if self.expected_block == 0 {
            if block.is_error() {
                self.state = ClientTransferState::Failed;
                let msg = block.error_message.clone().unwrap_or_default();
                return Ok(ClientDownloadStatus::ServerError(msg));
            }

            let Some(declared_size) = block.total_size else {
                return Err(DownloadError::MissingTotalSize);
            };
            declared_size
        } else {
            self.total_size
        };

        if block.data.len() > MAX_DOWNLOAD_CHUNK_SIZE {
            return Err(DownloadError::InvalidChunkSize {
                size: block.data.len(),
                max: MAX_DOWNLOAD_CHUNK_SIZE,
            });
        }

        let Some(new_len) = self.buffer.len().checked_add(block.data.len()) else {
            return Err(DownloadError::SizeExceeded {
                received: usize::MAX,
                declared_total: effective_total_size,
            });
        };
        let Ok(new_len_i32) = i32::try_from(new_len) else {
            return Err(DownloadError::SizeExceeded {
                received: new_len,
                declared_total: effective_total_size,
            });
        };
        if new_len_i32 > effective_total_size {
            return Err(DownloadError::SizeExceeded {
                received: new_len,
                declared_total: effective_total_size,
            });
        }

        if self.expected_block == 0 {
            self.total_size = effective_total_size;
            let reserve_len = usize::try_from(effective_total_size)
                .unwrap_or(0)
                .min(MAX_INITIAL_RESERVE_BYTES);
            self.buffer.reserve(reserve_len);
        }

        if !block.data.is_empty() {
            self.buffer.extend_from_slice(&block.data);
        }

        let ack_block = self.expected_block;
        self.received_bytes = new_len_i32;
        self.last_ack_block = Some(ack_block);
        self.expected_block = self.expected_block.saturating_add(1);

        if block.data.is_empty() {
            self.state = ClientTransferState::Completed;
            // Clone once on EOF so `self.buffer()` remains inspectable after completion.
            return Ok(ClientDownloadStatus::Completed {
                data: self.buffer.clone(),
            });
        }

        Ok(ClientDownloadStatus::InProgress {
            next_ack_block: ack_block,
            bytes_received: self.received_bytes,
            total_size: self.total_size,
        })
    }
}
