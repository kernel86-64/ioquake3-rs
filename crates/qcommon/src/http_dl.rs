//! Quake III Arena / ioquake3 HTTP/HTTPS redirect pak download state machine
//! and LAN broadcast / NAT discovery packet helpers.
//!
//! This module ports:
//! - The HTTP/HTTPS pak download policy (`cl_allowDownload` / `sv_allowDownload`
//!   bitmasks), URL validation, safe `.pk3` path enforcement, redirect tracking
//!   (`CURLOPT_MAXREDIRS = 5`), chunk accumulation, and pure MD4 checksum
//!   verification from `code/client/cl_http_curl.c` and `code/client/cl_main.c`.
//! - Out-of-band LAN discovery query framing (`getinfo` / `getstatus`), LAN
//!   port scan targets (`27960..=27963`), and RFC1918 / loopback / local IPv6
//!   address classification from `code/qcommon/net_ip.c` (`Sys_IsLANAddress`)
//!   and `code/client/cl_main.c` (`CL_LocalServers_f`).
//!
//! All state is held in explicit structs with no global mutable state, no
//! network sockets, and no filesystem side effects.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::files::{NUM_ID_PAKS, check_dir_traversal, invalid_game_dir, is_id_pak};
use crate::md4;

/// `cl_allowDownload` / `sv_allowDownload` flag enabling autodownloads (`DLF_ENABLE`).
pub const DLF_ENABLE: i32 = 1;

/// `cl_allowDownload` / `sv_allowDownload` flag disabling HTTP/HTTPS redirects (`DLF_NO_REDIRECT`).
pub const DLF_NO_REDIRECT: i32 = 2;

/// `cl_allowDownload` / `sv_allowDownload` flag disabling UDP downloads (`DLF_NO_UDP`).
pub const DLF_NO_UDP: i32 = 4;

/// `cl_allowDownload` / `sv_allowDownload` flag avoiding disconnect during HTTP downloads (`DLF_NO_DISCONNECT`).
pub const DLF_NO_DISCONNECT: i32 = 8;

/// Maximum number of HTTP redirects followed for a single pak download
/// (`CURLOPT_MAXREDIRS` in `code/client/cl_http_curl.c`).
pub const MAX_REDIRECTS: usize = 5;

/// Default base UDP port for Quake III game servers (`PORT_SERVER` in `code/qcommon/qcommon.h`).
pub const PORT_SERVER: u16 = 27960;

/// Four-byte connectionless out-of-band (OOB) packet header (`0xffffffff`).
pub const OOB_HEADER: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Maximum challenge string length accepted by ioquake3 `SVC_Info` and `SVC_Status`.
pub const MAX_OOB_CHALLENGE_LEN: usize = 128;

/// Official Quake III base game directory (`BASEGAME` in `code/qcommon/q_shared.h`).
const BASEGAME: &[u8] = b"baseq3";

/// Official Quake III Team Arena expansion directory (`BASETA` in `code/qcommon/q_shared.h`).
const BASETA: &[u8] = b"missionpack";

/// Number of protected official Team Arena pak archives (`NUM_TA_PAKS`).
const NUM_TA_PAKS: i32 = 4;

/// Cap initial buffer pre-allocation from untrusted `Content-Length` headers (1 MiB).
const MAX_INITIAL_RESERVE_BYTES: usize = 1024 * 1024;

/// Client download transport policy derived from the `cl_allowDownload` bitmask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DownloadPolicy {
    /// Autodownloading is disabled (`DLF_ENABLE` clear, or both HTTP and UDP disabled).
    #[default]
    Disabled,
    /// Download only over Quake III's built-in UDP download channel (`DLF_ENABLE | DLF_NO_REDIRECT`).
    UdpOnly,
    /// Prefer HTTP/HTTPS redirect downloads and fall back to UDP (`DLF_ENABLE`).
    HttpPreferred,
    /// Allow only HTTP/HTTPS redirect downloads and forbid UDP fallback (`DLF_ENABLE | DLF_NO_UDP`).
    HttpOnly,
}

impl DownloadPolicy {
    /// Decode a Quake III `cl_allowDownload` bitmask into a [`DownloadPolicy`].
    ///
    /// Mirrors `CL_InitDownloads` and `CL_NextDownload` in `code/client/cl_main.c`:
    /// - Clearing [`DLF_ENABLE`] disables all downloads.
    /// - Setting both [`DLF_NO_REDIRECT`] and [`DLF_NO_UDP`] leaves no usable
    ///   transport, so it also resolves to [`DownloadPolicy::Disabled`].
    /// - [`DLF_NO_DISCONNECT`] is orthogonal to transport selection and does not
    ///   alter the resolved variant.
    #[must_use]
    pub const fn from_cvar_flags(flags: i32) -> Self {
        if (flags & DLF_ENABLE) == 0 {
            return Self::Disabled;
        }
        let no_redirect = (flags & DLF_NO_REDIRECT) != 0;
        let no_udp = (flags & DLF_NO_UDP) != 0;
        match (no_redirect, no_udp) {
            (true, true) => Self::Disabled,
            (true, false) => Self::UdpOnly,
            (false, true) => Self::HttpOnly,
            (false, false) => Self::HttpPreferred,
        }
    }

    /// Encode this policy into its canonical `cl_allowDownload` bitmask.
    #[must_use]
    pub const fn to_cvar_flags(self) -> i32 {
        match self {
            Self::Disabled => 0,
            Self::UdpOnly => DLF_ENABLE | DLF_NO_REDIRECT,
            Self::HttpPreferred => DLF_ENABLE,
            Self::HttpOnly => DLF_ENABLE | DLF_NO_UDP,
        }
    }

    /// Returns `true` when HTTP/HTTPS redirect downloads are permitted.
    #[must_use]
    pub const fn allows_http(self) -> bool {
        matches!(self, Self::HttpPreferred | Self::HttpOnly)
    }

    /// Returns `true` when legacy UDP downloads are permitted.
    #[must_use]
    pub const fn allows_udp(self) -> bool {
        matches!(self, Self::UdpOnly | Self::HttpPreferred)
    }

    /// Returns `true` when `flags` instructs the client to disconnect from the
    /// game server before starting an HTTP download (`(flags & DLF_NO_DISCONNECT) == 0`).
    #[must_use]
    pub const fn disconnects_for_http(flags: i32) -> bool {
        (flags & DLF_NO_DISCONNECT) == 0
    }
}

/// Errors produced by HTTP/HTTPS redirect URL validation, pak path checks,
/// download state transitions, and checksum verification.
#[derive(Debug)]
pub enum HttpDlError {
    /// Redirect base URL or redirect `Location` target is malformed or uses a forbidden scheme.
    InvalidBaseUrl(String),
    /// Requested game directory or pak name failed path-safety or `.pk3` extension checks.
    UnsafePakPath(String),
    /// Requested pak matches a protected official id Software archive (`pak0`..`pak8` / TA `pak0`..`pak3`).
    ForbiddenIdPak(String),
    /// HTTP redirect chain exceeded [`MAX_REDIRECTS`] hops.
    TooManyRedirects {
        /// Maximum number of redirects allowed.
        max: usize,
        /// Target URL that exceeded the redirect limit.
        location: String,
    },
    /// Downloaded payload MD4 block checksum did not match the server's expected checksum.
    ChecksumMismatch {
        /// Expected signed 32-bit ioq3 checksum (`Com_BlockChecksum`).
        expected: i32,
        /// Computed signed 32-bit ioq3 checksum of the received payload.
        actual: i32,
    },
    /// Announced `Content-Length` or accumulated payload bytes exceeded the configured limit.
    SizeExceeded {
        /// Maximum permitted payload size in bytes.
        limit: u64,
        /// Announced or accumulated payload size in bytes.
        actual: u64,
    },
    /// HTTP server returned an error or unsupported status code (such as `403`, `404`, or `500`).
    HttpStatus {
        /// HTTP response status code.
        status_code: u16,
        /// Effective URL that produced the status code.
        url: String,
    },
    /// Operation is not permitted in the session's current state (or body was truncated).
    InvalidState(String),
    /// Underlying I/O error.
    Io(io::Error),
}

impl From<io::Error> for HttpDlError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for HttpDlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBaseUrl(detail) => write!(f, "invalid HTTP redirect URL: {detail}"),
            Self::UnsafePakPath(detail) => write!(f, "unsafe pak download path: {detail}"),
            Self::ForbiddenIdPak(pak) => {
                write!(f, "cannot autodownload protected official id pak \"{pak}\"")
            }
            Self::TooManyRedirects { max, location } => {
                write!(
                    f,
                    "HTTP redirect limit ({max}) exceeded while following \"{location}\""
                )
            }
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "downloaded pak MD4 checksum mismatch: expected {expected}, got {actual}"
                )
            }
            Self::SizeExceeded { limit, actual } => {
                write!(
                    f,
                    "downloaded pak size {actual} bytes exceeds limit of {limit} bytes"
                )
            }
            Self::HttpStatus { status_code, url } => {
                write!(f, "HTTP download error {status_code} for \"{url}\"")
            }
            Self::InvalidState(detail) => write!(f, "invalid HTTP download state: {detail}"),
            Self::Io(error) => write!(f, "HTTP download I/O error: {error}"),
        }
    }
}

impl std::error::Error for HttpDlError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueryPolicy {
    Reject,
    Allow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrailingSlashPolicy {
    Trim,
    Preserve,
}

/// Validate and normalize an HTTP/HTTPS redirect base URL (`sv_dlURL`).
///
/// Enforces:
/// - `http://` or `https://` scheme (normalized to lowercase).
/// - Non-empty valid hostname, IPv4 address, or bracketed IPv6 literal with
///   optional valid non-zero port.
/// - No whitespace, control characters, backslashes, userinfo credentials (`@`),
///   query strings (`?`), fragments (`#`), or `..` path traversal segments.
/// - Trailing `/` characters are stripped so joining `/<game_dir>/<pak>.pk3`
///   never introduces duplicate slashes.
///
/// # Errors
///
/// Returns [`HttpDlError::InvalidBaseUrl`] if `url` violates any of the above rules.
pub fn validate_redirect_base_url(url: &str) -> Result<String, HttpDlError> {
    validate_http_url(url, QueryPolicy::Reject, TrailingSlashPolicy::Trim)
}

fn validate_http_url(
    url: &str,
    query_policy: QueryPolicy,
    slash_policy: TrailingSlashPolicy,
) -> Result<String, HttpDlError> {
    if url.is_empty() {
        return Err(HttpDlError::InvalidBaseUrl("URL must not be empty".into()));
    }

    if url
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
    {
        return Err(HttpDlError::InvalidBaseUrl(
            "URL contains forbidden whitespace, control characters, or backslashes".into(),
        ));
    }

    let (scheme, rest) = if let Some(after) = strip_ascii_prefix_ignore_case(url, "http://") {
        ("http", after)
    } else if let Some(after) = strip_ascii_prefix_ignore_case(url, "https://") {
        ("https", after)
    } else {
        return Err(HttpDlError::InvalidBaseUrl(
            "URL must start with http:// or https://".into(),
        ));
    };

    if rest.contains('#') {
        return Err(HttpDlError::InvalidBaseUrl(
            "URL must not contain a fragment (#)".into(),
        ));
    }

    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let suffix = &rest[authority_end..];

    validate_authority(authority)?;

    let (path_part, query_part) = match suffix.split_once('?') {
        Some((path, query)) => {
            if matches!(query_policy, QueryPolicy::Reject) {
                return Err(HttpDlError::InvalidBaseUrl(
                    "base redirect URL must not contain a query string (?)".into(),
                ));
            }
            (path, Some(query))
        }
        None => (suffix, None),
    };

    for segment in path_part.split('/') {
        if segment == ".." || segment == "." {
            return Err(HttpDlError::InvalidBaseUrl(
                "URL path must not contain '.' or '..' segments".into(),
            ));
        }
    }

    let normalized_path = match slash_policy {
        TrailingSlashPolicy::Trim => path_part.trim_end_matches('/'),
        TrailingSlashPolicy::Preserve => path_part,
    };

    let mut out = String::with_capacity(scheme.len() + 3 + authority.len() + suffix.len());
    out.push_str(scheme);
    out.push_str("://");
    out.push_str(authority);
    out.push_str(normalized_path);
    if let Some(query) = query_part {
        out.push('?');
        out.push_str(query);
    }
    Ok(out)
}

fn strip_ascii_prefix_ignore_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        input.get(prefix.len()..)
    } else {
        None
    }
}

fn validate_authority(authority: &str) -> Result<(), HttpDlError> {
    if authority.is_empty() {
        return Err(HttpDlError::InvalidBaseUrl(
            "URL host must not be empty".into(),
        ));
    }
    if authority.contains('@') {
        return Err(HttpDlError::InvalidBaseUrl(
            "URL must not contain embedded userinfo credentials (@)".into(),
        ));
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_text, remainder)) = after_open.split_once(']') else {
            return Err(HttpDlError::InvalidBaseUrl(
                "unterminated IPv6 literal in URL host".into(),
            ));
        };
        if ipv6_text.parse::<Ipv6Addr>().is_err() {
            return Err(HttpDlError::InvalidBaseUrl(format!(
                "invalid IPv6 address \"{ipv6_text}\" in URL host"
            )));
        }
        if !remainder.is_empty() {
            let Some(port_text) = remainder.strip_prefix(':') else {
                return Err(HttpDlError::InvalidBaseUrl(
                    "unexpected characters after IPv6 literal in URL authority".into(),
                ));
            };
            validate_port(port_text)?;
        }
        return Ok(());
    }

    if authority.contains('[') || authority.contains(']') {
        return Err(HttpDlError::InvalidBaseUrl(
            "unexpected bracket in URL host".into(),
        ));
    }

    let (host, port_opt) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };

    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err(HttpDlError::InvalidBaseUrl(format!(
            "invalid hostname \"{host}\""
        )));
    }

    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err(HttpDlError::InvalidBaseUrl(format!(
            "hostname \"{host}\" contains invalid characters"
        )));
    }

    if let Some(port_text) = port_opt {
        validate_port(port_text)?;
    }

    Ok(())
}

fn validate_port(port_text: &str) -> Result<(), HttpDlError> {
    if port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HttpDlError::InvalidBaseUrl(format!(
            "invalid URL port \"{port_text}\""
        )));
    }
    match port_text.parse::<u16>() {
        Ok(port) if port > 0 => Ok(()),
        _ => Err(HttpDlError::InvalidBaseUrl(format!(
            "URL port \"{port_text}\" out of valid range 1..=65535"
        ))),
    }
}

fn url_origin(url: &str) -> Option<&str> {
    let scheme_end = url.find("://")?;
    let after_scheme = scheme_end + 3;
    let rest = url.get(after_scheme..)?;
    let auth_len = rest.find(['/', '?']).unwrap_or(rest.len());
    url.get(..after_scheme + auth_len)
}

/// Percent-encode a single URL path segment according to RFC 3986 unreserved characters.
fn percent_encode_segment(segment: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

/// Validate `game_dir` and `pak_name` and return `(game_dir, pak_stem)` without `.pk3`.
fn validate_pak_components<'a>(
    game_dir: &'a str,
    pak_name: &'a str,
) -> Result<(&'a str, &'a str), HttpDlError> {
    if game_dir.is_empty()
        || invalid_game_dir(game_dir.as_bytes())
        || check_dir_traversal(game_dir.as_bytes())
        || game_dir.contains("..")
        || game_dir.contains(':')
        || game_dir.contains('?')
        || game_dir.contains('#')
        || game_dir.bytes().any(|b| b == 0 || b.is_ascii_control())
    {
        return Err(HttpDlError::UnsafePakPath(format!(
            "invalid game directory \"{game_dir}\""
        )));
    }

    if pak_name.is_empty()
        || check_dir_traversal(pak_name.as_bytes())
        || pak_name.contains("..")
        || pak_name.contains('/')
        || pak_name.contains('\\')
        || pak_name.contains(':')
        || pak_name.contains('?')
        || pak_name.contains('#')
        || pak_name.bytes().any(|b| b == 0 || b.is_ascii_control())
    {
        return Err(HttpDlError::UnsafePakPath(format!(
            "invalid pak name \"{pak_name}\""
        )));
    }

    let stem = match pak_name.rsplit_once('.') {
        Some((stem, ext)) => {
            if !ext.eq_ignore_ascii_case("pk3") {
                return Err(HttpDlError::UnsafePakPath(format!(
                    "pak \"{pak_name}\" must have a .pk3 extension"
                )));
            }
            stem
        }
        None => pak_name,
    };

    if stem.is_empty() || stem == "." {
        return Err(HttpDlError::UnsafePakPath(format!(
            "empty or dot pak stem in \"{pak_name}\""
        )));
    }

    let pak_without_ext = format!("{game_dir}/{stem}");
    if is_id_pak(pak_without_ext.as_bytes(), BASEGAME, NUM_ID_PAKS)
        || is_id_pak(pak_without_ext.as_bytes(), BASETA, NUM_TA_PAKS)
    {
        return Err(HttpDlError::ForbiddenIdPak(format!(
            "{pak_without_ext}.pk3"
        )));
    }

    Ok((game_dir, stem))
}

/// Build a safe, percent-encoded HTTP/HTTPS download URL for a `.pk3` archive.
///
/// Validates `base_url` via [`validate_redirect_base_url`], rejects path
/// traversal (`..`, `/`, `\`, `:`, control chars), enforces the `.pk3`
/// extension when `pak_name` carries an extension (and appends `.pk3` when
/// given a bare stem), blocks official id Software archives (`baseq3/pak0`..`pak8`
/// and `missionpack/pak0`..`pak3` via [`crate::files::is_id_pak`]), percent-encodes
/// path segments, and returns `<base_url>/<game_dir>/<pak_stem>.pk3`.
///
/// # Errors
///
/// - [`HttpDlError::InvalidBaseUrl`] if `base_url` is malformed or uses a non-HTTP(S) scheme.
/// - [`HttpDlError::UnsafePakPath`] if `game_dir` or `pak_name` contains traversal sequences,
///   illegal path characters, or a non-`.pk3` extension.
/// - [`HttpDlError::ForbiddenIdPak`] if `<game_dir>/<pak_name>` names an official id Software pak.
pub fn build_pak_download_url(
    base_url: &str,
    game_dir: &str,
    pak_name: &str,
) -> Result<String, HttpDlError> {
    let normalized_base = validate_redirect_base_url(base_url)?;
    let (valid_dir, pak_stem) = validate_pak_components(game_dir, pak_name)?;
    let enc_dir = percent_encode_segment(valid_dir);
    let enc_stem = percent_encode_segment(pak_stem);
    Ok(format!("{normalized_base}/{enc_dir}/{enc_stem}.pk3"))
}

/// Compute the signed 32-bit ioquake3 MD4 block checksum (`Com_BlockChecksum`)
/// for a `.pk3` byte payload.
#[must_use]
pub fn pak_md4_checksum(bytes: &[u8]) -> i32 {
    let raw = md4::block_checksum(bytes);
    i32::from_ne_bytes(raw.to_ne_bytes())
}

/// Request parameters for downloading a single `.pk3` archive over HTTP/HTTPS.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PakDownloadRequest {
    /// Target game or mod directory (for example `"baseq3"` or `"cpma"`).
    pub game_dir: String,
    /// Archive name with or without the `.pk3` suffix (for example `"q3dm17.pk3"`).
    pub pak_name: String,
    /// Expected signed 32-bit ioq3 MD4 block checksum (`Com_BlockChecksum`).
    pub expected_checksum: i32,
    /// Maximum allowed response payload size in bytes.
    pub max_bytes: u64,
}

impl PakDownloadRequest {
    /// Construct a new [`PakDownloadRequest`].
    #[must_use]
    pub fn new(
        game_dir: impl Into<String>,
        pak_name: impl Into<String>,
        expected_checksum: i32,
        max_bytes: u64,
    ) -> Self {
        Self {
            game_dir: game_dir.into(),
            pak_name: pak_name.into(),
            expected_checksum,
            max_bytes,
        }
    }
}

/// FIFO download queue for pending `.pk3` requests.
///
/// Validates target paths on enqueue and deduplicates matching
/// `(game_dir, pak_stem)` entries case-insensitively.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PakDownloadQueue {
    pending: VecDeque<PakDownloadRequest>,
}

impl PakDownloadQueue {
    /// Create an empty pak download queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: VecDeque::new(),
        }
    }

    /// Validate and enqueue a pak download request if not already queued.
    ///
    /// Returns `Ok(true)` if the request was added, or `Ok(false)` if an
    /// equivalent `(game_dir, pak_stem)` request is already queued.
    ///
    /// # Errors
    ///
    /// Returns [`HttpDlError::UnsafePakPath`] or [`HttpDlError::ForbiddenIdPak`]
    /// if the request targets an unsafe path or a protected id Software pak.
    pub fn enqueue(&mut self, request: PakDownloadRequest) -> Result<bool, HttpDlError> {
        let (dir, stem) = validate_pak_components(&request.game_dir, &request.pak_name)?;
        let already_queued = self.pending.iter().any(|existing| {
            validate_pak_components(&existing.game_dir, &existing.pak_name).is_ok_and(
                |(ex_dir, ex_stem)| {
                    ex_dir.eq_ignore_ascii_case(dir) && ex_stem.eq_ignore_ascii_case(stem)
                },
            )
        });
        if already_queued {
            return Ok(false);
        }
        self.pending.push_back(request);
        Ok(true)
    }

    /// Pop the next queued download request in FIFO order.
    pub fn pop_next(&mut self) -> Option<PakDownloadRequest> {
        self.pending.pop_front()
    }

    /// Borrow the front request without removing it.
    #[must_use]
    pub fn peek(&self) -> Option<&PakDownloadRequest> {
        self.pending.front()
    }

    /// Number of queued download requests.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Returns `true` when no requests are queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Remove all queued requests.
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// Lifecycle state of an [`HttpDownloadSession`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HttpDownloadState {
    /// No download is active.
    #[default]
    Idle,
    /// Download is in progress against `url`.
    Downloading {
        /// Current effective HTTP/HTTPS URL (updated across redirects).
        url: String,
        /// Number of body bytes received so far.
        bytes_received: u64,
        /// Total body length declared by `Content-Length`, if provided.
        total_bytes: Option<u64>,
    },
    /// Download finished and passed MD4 checksum verification.
    Completed {
        /// Total payload size in bytes.
        bytes_received: u64,
        /// Verified signed 32-bit ioq3 MD4 block checksum.
        md4_checksum: i32,
    },
    /// Download failed with a human-readable diagnostic message.
    Failed(String),
}

/// Next step instructed by [`HttpDownloadSession::begin_response`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResponseAction {
    /// Server returned `200 OK`; stream response body chunks into [`HttpDownloadSession::push_chunk`].
    ReceiveBody,
    /// Server returned a `301`/`302`/`307`/`308` redirect; issue a follow-up request to `url`.
    FollowRedirect {
        /// Validated target URL for the next hop.
        url: String,
        /// 1-based redirect hop count (`1..=MAX_REDIRECTS`).
        redirect_count: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponsePhase {
    AwaitingHeaders,
    ReceivingBody,
}

/// Sans-I/O HTTP/HTTPS redirect pak download state machine.
///
/// Mirrors ioquake3's `CL_HTTP_BeginDownload` / `CL_cURL_CallbackWrite` /
/// `CL_cURL_CallbackProgress` / `FS_CompareZipChecksum` lifecycle without
/// coupling to `libcurl` or filesystem I/O.
#[derive(Clone, Debug, Default)]
pub struct HttpDownloadSession {
    state: HttpDownloadState,
    request: Option<PakDownloadRequest>,
    redirect_count: usize,
    phase: Option<ResponsePhase>,
    buffer: Vec<u8>,
}

impl HttpDownloadSession {
    /// Create a new idle [`HttpDownloadSession`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: HttpDownloadState::Idle,
            request: None,
            redirect_count: 0,
            phase: None,
            buffer: Vec::new(),
        }
    }

    /// Borrow the current [`HttpDownloadState`].
    #[must_use]
    pub const fn state(&self) -> &HttpDownloadState {
        &self.state
    }

    /// Number of HTTP redirects followed during the current or last session.
    #[must_use]
    pub const fn redirect_count(&self) -> usize {
        self.redirect_count
    }

    /// Borrow the active download request, if one has been started.
    #[must_use]
    pub const fn request(&self) -> Option<&PakDownloadRequest> {
        self.request.as_ref()
    }

    /// Return the current effective download URL while in [`HttpDownloadState::Downloading`].
    #[must_use]
    pub fn current_url(&self) -> Option<&str> {
        match &self.state {
            HttpDownloadState::Downloading { url, .. } => Some(url.as_str()),
            _ => None,
        }
    }

    /// Reset the session back to [`HttpDownloadState::Idle`], clearing buffered bytes.
    pub fn reset(&mut self) {
        self.state = HttpDownloadState::Idle;
        self.request = None;
        self.redirect_count = 0;
        self.phase = None;
        self.buffer.clear();
    }

    /// Start downloading `req` from `base_url`, returning the initial validated URL.
    ///
    /// May be called from [`HttpDownloadState::Idle`], [`HttpDownloadState::Completed`],
    /// or [`HttpDownloadState::Failed`]. Calling while another transfer is actively
    /// [`HttpDownloadState::Downloading`] returns [`HttpDlError::InvalidState`].
    ///
    /// # Errors
    ///
    /// - [`HttpDlError::InvalidState`] if a download is already active.
    /// - [`HttpDlError::InvalidBaseUrl`], [`HttpDlError::UnsafePakPath`], or
    ///   [`HttpDlError::ForbiddenIdPak`] if URL or pak validation fails.
    pub fn start(
        &mut self,
        base_url: &str,
        req: PakDownloadRequest,
    ) -> Result<String, HttpDlError> {
        if matches!(self.state, HttpDownloadState::Downloading { .. }) {
            return Err(HttpDlError::InvalidState(
                "cannot start a new download while one is already in progress".into(),
            ));
        }

        let url = match build_pak_download_url(base_url, &req.game_dir, &req.pak_name) {
            Ok(built) => built,
            Err(error) => {
                self.state = HttpDownloadState::Failed(error.to_string());
                self.request = None;
                self.phase = None;
                self.buffer.clear();
                return Err(error);
            }
        };

        self.buffer.clear();
        self.redirect_count = 0;
        self.request = Some(req);
        self.phase = Some(ResponsePhase::AwaitingHeaders);
        self.state = HttpDownloadState::Downloading {
            url: url.clone(),
            bytes_received: 0,
            total_bytes: None,
        };
        Ok(url)
    }

    /// Process HTTP response headers for the current request hop.
    ///
    /// Handles:
    /// - `200 OK`: validates optional `content_length` against `req.max_bytes`
    ///   and transitions to body reception ([`ResponseAction::ReceiveBody`]).
    /// - `301`, `302`, `307`, `308`: validates `location_header` (HTTP/HTTPS
    ///   only, no credentials/whitespace/control chars, supports origin-relative
    ///   paths), enforces [`MAX_REDIRECTS`] (5 hops), updates the active URL,
    ///   and returns [`ResponseAction::FollowRedirect`].
    /// - All other status codes (e.g. `403`, `404`, `500`): transitions to
    ///   [`HttpDownloadState::Failed`] and returns [`HttpDlError::HttpStatus`].
    ///
    /// # Errors
    ///
    /// Returns [`HttpDlError::InvalidState`], [`HttpDlError::InvalidBaseUrl`],
    /// [`HttpDlError::TooManyRedirects`], [`HttpDlError::SizeExceeded`], or
    /// [`HttpDlError::HttpStatus`].
    pub fn begin_response(
        &mut self,
        status_code: u16,
        content_length: Option<u64>,
        location_header: Option<&str>,
    ) -> Result<ResponseAction, HttpDlError> {
        let current_url = match (&self.state, self.phase) {
            (HttpDownloadState::Downloading { url, .. }, Some(ResponsePhase::AwaitingHeaders)) => {
                url.clone()
            }
            _ => {
                return Err(HttpDlError::InvalidState(
                    "begin_response is only valid while awaiting HTTP response headers".into(),
                ));
            }
        };

        let Some(max_bytes) = self.request.as_ref().map(|req| req.max_bytes) else {
            return Err(HttpDlError::InvalidState(
                "missing active PakDownloadRequest".into(),
            ));
        };

        match status_code {
            200 => {
                if let Some(len) = content_length
                    && len > max_bytes
                {
                    let err = HttpDlError::SizeExceeded {
                        limit: max_bytes,
                        actual: len,
                    };
                    self.fail_with(&err);
                    return Err(err);
                }

                self.buffer.clear();
                if let Some(len) = content_length {
                    let reserve = usize::try_from(len)
                        .unwrap_or(MAX_INITIAL_RESERVE_BYTES)
                        .min(MAX_INITIAL_RESERVE_BYTES);
                    self.buffer.reserve(reserve);
                }

                self.phase = Some(ResponsePhase::ReceivingBody);
                self.state = HttpDownloadState::Downloading {
                    url: current_url,
                    bytes_received: 0,
                    total_bytes: content_length,
                };
                Ok(ResponseAction::ReceiveBody)
            }
            301 | 302 | 307 | 308 => {
                self.handle_redirect(&current_url, status_code, location_header)
            }
            _ => {
                let err = HttpDlError::HttpStatus {
                    status_code,
                    url: current_url,
                };
                self.fail_with(&err);
                Err(err)
            }
        }
    }

    fn handle_redirect(
        &mut self,
        current_url: &str,
        status_code: u16,
        location_header: Option<&str>,
    ) -> Result<ResponseAction, HttpDlError> {
        let Some(raw_location) = location_header.filter(|loc| !loc.is_empty()) else {
            let err = HttpDlError::InvalidBaseUrl(format!(
                "HTTP {status_code} redirect missing Location header"
            ));
            self.fail_with(&err);
            return Err(err);
        };

        let next_url = match resolve_redirect_target(current_url, raw_location) {
            Ok(resolved) => resolved,
            Err(err) => {
                self.fail_with(&err);
                return Err(err);
            }
        };

        self.redirect_count = self.redirect_count.saturating_add(1);
        if self.redirect_count > MAX_REDIRECTS {
            let err = HttpDlError::TooManyRedirects {
                max: MAX_REDIRECTS,
                location: next_url,
            };
            self.fail_with(&err);
            return Err(err);
        }

        self.buffer.clear();
        self.phase = Some(ResponsePhase::AwaitingHeaders);
        self.state = HttpDownloadState::Downloading {
            url: next_url.clone(),
            bytes_received: 0,
            total_bytes: None,
        };
        Ok(ResponseAction::FollowRedirect {
            url: next_url,
            redirect_count: self.redirect_count,
        })
    }

    /// Append a received body chunk to the download buffer, enforcing both
    /// `req.max_bytes` and any server-announced `Content-Length`.
    ///
    /// # Errors
    ///
    /// - [`HttpDlError::InvalidState`] if `begin_response(200, ..)` has not succeeded.
    /// - [`HttpDlError::SizeExceeded`] if appending `bytes` would exceed
    ///   `req.max_bytes` or the announced `Content-Length`.
    pub fn push_chunk(&mut self, bytes: &[u8]) -> Result<(), HttpDlError> {
        let Some(max_bytes) = self.request.as_ref().map(|req| req.max_bytes) else {
            return Err(HttpDlError::InvalidState(
                "push_chunk called with no active download request".into(),
            ));
        };

        let (bytes_received, total_bytes) = match (&self.state, self.phase) {
            (
                HttpDownloadState::Downloading {
                    bytes_received,
                    total_bytes,
                    ..
                },
                Some(ResponsePhase::ReceivingBody),
            ) => (*bytes_received, *total_bytes),
            _ => {
                return Err(HttpDlError::InvalidState(
                    "push_chunk is only valid after a 200 OK begin_response".into(),
                ));
            }
        };

        let chunk_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let new_total = bytes_received.saturating_add(chunk_len);

        if new_total > max_bytes {
            let err = HttpDlError::SizeExceeded {
                limit: max_bytes,
                actual: new_total,
            };
            self.fail_with(&err);
            return Err(err);
        }

        if let Some(announced) = total_bytes
            && new_total > announced
        {
            let err = HttpDlError::SizeExceeded {
                limit: announced,
                actual: new_total,
            };
            self.fail_with(&err);
            return Err(err);
        }

        self.buffer.extend_from_slice(bytes);
        if let HttpDownloadState::Downloading {
            bytes_received: received_slot,
            ..
        } = &mut self.state
        {
            *received_slot = new_total;
        }
        Ok(())
    }

    /// Finalize the transfer and verify its ioq3 MD4 block checksum against
    /// `req.expected_checksum`.
    ///
    /// On success, transitions to [`HttpDownloadState::Completed`] and returns
    /// the verified `.pk3` bytes. On mismatch or truncated body, discards the
    /// buffered bytes, transitions to [`HttpDownloadState::Failed`], and returns
    /// an error.
    ///
    /// # Errors
    ///
    /// - [`HttpDlError::InvalidState`] if the session is not receiving a response
    ///   body or received fewer bytes than announced by `Content-Length`.
    /// - [`HttpDlError::ChecksumMismatch`] if the MD4 checksum does not match
    ///   `req.expected_checksum`.
    pub fn finish(&mut self) -> Result<Vec<u8>, HttpDlError> {
        let Some(expected_checksum) = self.request.as_ref().map(|req| req.expected_checksum) else {
            return Err(HttpDlError::InvalidState(
                "finish called with no active download request".into(),
            ));
        };

        let (bytes_received, total_bytes) = match (&self.state, self.phase) {
            (
                HttpDownloadState::Downloading {
                    bytes_received,
                    total_bytes,
                    ..
                },
                Some(ResponsePhase::ReceivingBody),
            ) => (*bytes_received, *total_bytes),
            _ => {
                return Err(HttpDlError::InvalidState(
                    "finish is only valid after receiving a 200 OK response".into(),
                ));
            }
        };

        if let Some(expected_len) = total_bytes
            && bytes_received != expected_len
        {
            let err = HttpDlError::InvalidState(format!(
                "truncated HTTP body: received {bytes_received} of {expected_len} bytes"
            ));
            self.fail_with(&err);
            return Err(err);
        }

        let actual_checksum = pak_md4_checksum(&self.buffer);
        if actual_checksum != expected_checksum {
            let err = HttpDlError::ChecksumMismatch {
                expected: expected_checksum,
                actual: actual_checksum,
            };
            self.fail_with(&err);
            return Err(err);
        }

        let payload = std::mem::take(&mut self.buffer);
        self.phase = None;
        self.state = HttpDownloadState::Completed {
            bytes_received,
            md4_checksum: actual_checksum,
        };
        Ok(payload)
    }

    /// Return transfer progress in the inclusive range `0.0..=1.0`.
    ///
    /// Returns `1.0` once [`HttpDownloadState::Completed`], `0.0` when idle,
    /// failed, or `total_bytes` is unknown/zero, and `bytes_received / total_bytes`
    /// while downloading with a known positive `Content-Length`.
    #[must_use]
    pub fn progress_fraction(&self) -> f32 {
        // Compute 24-bit fixed-point ratio in u128 so all 24 mantissa bits of f32
        // are populated without overflow or bare `as` casts.
        const SCALE: u32 = 1 << 24;

        match &self.state {
            HttpDownloadState::Completed { .. } => 1.0,
            HttpDownloadState::Idle | HttpDownloadState::Failed(_) => 0.0,
            HttpDownloadState::Downloading {
                bytes_received,
                total_bytes,
                ..
            } => {
                let Some(total) = *total_bytes else {
                    return 0.0;
                };
                if total == 0 {
                    return 0.0;
                }
                let clamped = (*bytes_received).min(total);
                let scaled_u128 = (u128::from(clamped) * u128::from(SCALE)) / u128::from(total);
                let scaled = u32::try_from(scaled_u128).unwrap_or(SCALE);
                if scaled >= SCALE {
                    return 1.0;
                }
                let hi = u16::try_from(scaled >> 12).unwrap_or(0);
                let lo = u16::try_from(scaled & 0x0fff).unwrap_or(0);
                (f32::from(hi) * 4096.0 + f32::from(lo)) / 16_777_216.0
            }
        }
    }

    fn fail_with(&mut self, error: &HttpDlError) {
        self.buffer.clear();
        self.phase = None;
        self.state = HttpDownloadState::Failed(error.to_string());
    }
}

fn resolve_redirect_target(current_url: &str, location: &str) -> Result<String, HttpDlError> {
    if location.starts_with("//") {
        return Err(HttpDlError::InvalidBaseUrl(
            "protocol-relative redirect Location (//) is forbidden".into(),
        ));
    }

    if location.starts_with('/') {
        let Some(origin) = url_origin(current_url) else {
            return Err(HttpDlError::InvalidBaseUrl(
                "unable to derive origin for relative redirect Location".into(),
            ));
        };
        let combined = format!("{origin}{location}");
        return validate_http_url(&combined, QueryPolicy::Allow, TrailingSlashPolicy::Preserve);
    }

    validate_http_url(location, QueryPolicy::Allow, TrailingSlashPolicy::Preserve)
}

/// LAN broadcast discovery query parameters (`CL_LocalServers_f`, `SVC_Info`, `SVC_Status`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LanBroadcastQuery {
    /// Challenge token echoed back by responding servers to deter spoofed replies.
    pub challenge: String,
    /// Quake III protocol version (for example `68` for Q3A 1.32b or `71` for ioquake3).
    pub protocol: i32,
}

impl LanBroadcastQuery {
    /// Construct a new [`LanBroadcastQuery`].
    #[must_use]
    pub fn new(challenge: impl Into<String>, protocol: i32) -> Self {
        Self {
            challenge: challenge.into(),
            protocol,
        }
    }

    /// Encode this query as a connectionless OOB `getinfo` packet
    /// (`"\xff\xff\xff\xffgetinfo <challenge>"`).
    #[must_use]
    pub fn encode_getinfo_query(&self) -> Vec<u8> {
        encode_getinfo_query(self)
    }

    /// Encode this query as a connectionless OOB `getstatus` packet
    /// (`"\xff\xff\xff\xffgetstatus <challenge>"`).
    #[must_use]
    pub fn encode_getstatus_query(&self) -> Vec<u8> {
        encode_getstatus_query(self)
    }

    /// Parse the OOB command and optional challenge token from a raw UDP datagram.
    #[must_use]
    pub fn parse_oob_query_header(packet: &[u8]) -> Option<OobQueryHeader<'_>> {
        parse_oob_query_header(packet)
    }
}

/// Decoded header fields of a connectionless out-of-band (`0xffffffff`) packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OobQueryHeader<'a> {
    /// Out-of-band command name (such as `"getinfo"` or `"getstatus"`).
    pub command: &'a str,
    /// Optional challenge argument following the command name.
    pub challenge: Option<&'a str>,
}

impl OobQueryHeader<'_> {
    /// Returns `true` when the optional challenge fits within ioquake3's
    /// [`MAX_OOB_CHALLENGE_LEN`] (128-byte) server limit.
    #[must_use]
    pub fn has_valid_challenge_len(&self) -> bool {
        self.challenge
            .is_none_or(|token| token.len() <= MAX_OOB_CHALLENGE_LEN)
    }
}

fn encode_oob_query(command: &str, challenge: &str) -> Vec<u8> {
    let clean_challenge: String = challenge
        .chars()
        .filter(|ch| !ch.is_control() && !ch.is_whitespace())
        .take(MAX_OOB_CHALLENGE_LEN)
        .collect();
    let extra = if clean_challenge.is_empty() {
        0
    } else {
        1 + clean_challenge.len()
    };
    let mut packet = Vec::with_capacity(OOB_HEADER.len() + command.len() + extra);
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(command.as_bytes());
    if !clean_challenge.is_empty() {
        packet.push(b' ');
        packet.extend_from_slice(clean_challenge.as_bytes());
    }
    packet
}

/// Encode a [`LanBroadcastQuery`] as an out-of-band `getinfo` datagram
/// (`"\xff\xff\xff\xffgetinfo <challenge>"`).
#[must_use]
pub fn encode_getinfo_query(query: &LanBroadcastQuery) -> Vec<u8> {
    encode_oob_query("getinfo", &query.challenge)
}

/// Encode a [`LanBroadcastQuery`] as an out-of-band `getstatus` datagram
/// (`"\xff\xff\xff\xffgetstatus <challenge>"`).
#[must_use]
pub fn encode_getstatus_query(query: &LanBroadcastQuery) -> Vec<u8> {
    encode_oob_query("getstatus", &query.challenge)
}

/// Parse a connectionless out-of-band (`0xffffffff`) query header from `packet`.
///
/// Mirrors `SV_ConnectionlessPacket`'s `MSG_ReadStringLine` + command tokenization:
/// verifies the 4-byte `0xffffffff` prefix, reads up to the first `\0`, `\r`, or
/// `\n`, and extracts the command keyword and optional challenge token.
#[must_use]
pub fn parse_oob_query_header(packet: &[u8]) -> Option<OobQueryHeader<'_>> {
    let payload = packet.strip_prefix(&OOB_HEADER)?;
    let line_end = payload
        .iter()
        .position(|&byte| byte == 0 || byte == b'\n' || byte == b'\r')
        .unwrap_or(payload.len());
    let line = std::str::from_utf8(&payload[..line_end]).ok()?;
    let mut tokens = line.split_ascii_whitespace();
    let command = tokens.next()?;
    let challenge = tokens.next();
    Some(OobQueryHeader { command, challenge })
}

/// Returns `true` when `ip` is an RFC 1918 private address (`10.0.0.0/8`,
/// `172.16.0.0/12`, `192.168.0.0/16`), loopback (`127.0.0.0/8`), or RFC 3927
/// link-local address (`169.254.0.0/16`).
///
/// Matches the IPv4 classification in `Sys_IsLANAddress` (`code/qcommon/net_ip.c`),
/// extended with link-local `169.254.0.0/16` for zero-conf LANs.
#[must_use]
pub const fn is_rfc1918_or_local_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback() || ip.is_link_local()
}

/// Returns `true` when `ip` is a local IPv6 address: loopback (`::1`),
/// link-local unicast (`fe80::/10`), unique local address (`fc00::/7`, RFC 4193),
/// or an IPv4-mapped local/RFC 1918 address (`::ffff:a.b.c.d`).
///
/// Matches the IPv6 classification in `Sys_IsLANAddress` (`code/qcommon/net_ip.c`).
#[must_use]
pub const fn is_local_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    let octets = ip.octets();
    // Link-local unicast: fe80::/10
    if octets[0] == 0xfe && (octets[1] & 0xc0) == 0x80 {
        return true;
    }
    // Unique local address (ULA): fc00::/7
    if (octets[0] & 0xfe) == 0xfc {
        return true;
    }
    if let Some(mapped_v4) = ip.to_ipv4_mapped() {
        return is_rfc1918_or_local_ipv4(mapped_v4);
    }
    false
}

/// Return the four default UDP server ports probed during LAN server discovery
/// (`PORT_SERVER..PORT_SERVER + NUM_SERVER_PORTS` = `27960..=27963`).
#[must_use]
pub const fn default_lan_scan_ports() -> [u16; 4] {
    [
        PORT_SERVER,
        PORT_SERVER + 1,
        PORT_SERVER + 2,
        PORT_SERVER + 3,
    ]
}
