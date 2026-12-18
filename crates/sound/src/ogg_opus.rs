//! Ogg container framing, Vorbis/Opus identification header parsing, and Mumble 3D
//! positional audio link (`code/client/snd_codec_ogg.c`, `code/client/snd_codec_opus.c`,
//! `code/client/libmumblelink.c`).

use std::fmt;

/// Four-byte Ogg page capture pattern (`"OggS"`).
pub const OGG_CAPTURE_PATTERN: [u8; 4] = *b"OggS";

/// Ogg page header flag indicating this page continues a packet from the previous page.
pub const OGG_HEADER_CONTINUATION: u8 = 0x01;

/// Ogg page header flag indicating the beginning of a logical bitstream (BOS).
pub const OGG_HEADER_BOS: u8 = 0x02;

/// Ogg page header flag indicating the end of a logical bitstream (EOS).
pub const OGG_HEADER_EOS: u8 = 0x04;

/// Fixed output sample rate for Ogg Opus streams in Hz (RFC 7845, `snd_codec_opus.c`).
pub const OPUS_OUTPUT_SAMPLE_RATE: u32 = 48_000;

/// Mumble Link protocol version (`LinkedMem::uiVersion` in `libmumblelink.c`).
pub const MUMBLE_UI_VERSION: u32 = 2;

/// Quake III world units (inches) per meter (`1 / 0.0254`).
pub const Q3_INCHES_PER_METER: f32 = 39.370_08;

/// Default ioq3 `cl_mumbleScale` cvar value converting Q3 units to meters (`code/client/cl_main.c`).
pub const Q3_MUMBLE_DEFAULT_SCALE: f32 = 0.0254;

/// Maximum number of `wchar_t` code units in `LinkedMem::name`.
pub const MUMBLE_NAME_CHARS: usize = 256;

/// Maximum number of `wchar_t` code units in `LinkedMem::identity`.
pub const MUMBLE_IDENTITY_CHARS: usize = 256;

/// Maximum byte length of `LinkedMem::context`.
pub const MUMBLE_CONTEXT_MAX_LEN: usize = 256;

/// Maximum number of `wchar_t` code units in `LinkedMem::description`.
pub const MUMBLE_DESCRIPTION_CHARS: usize = 2048;

/// Platform `wchar_t` width in bytes used by `LinkedMem` (`2` on Windows, `4` on Unix).
pub const MUMBLE_WCHAR_SIZE: usize = if cfg!(windows) { 2 } else { 4 };

/// Total serialized byte size of the C `LinkedMem` struct on this platform.
pub const MUMBLE_LINKED_MEM_SIZE: usize = 4 // uiVersion
    + 4 // uiTick
    + 12 // fAvatarPosition[3]
    + 12 // fAvatarFront[3]
    + 12 // fAvatarTop[3]
    + MUMBLE_NAME_CHARS * MUMBLE_WCHAR_SIZE
    + 12 // fCameraPosition[3]
    + 12 // fCameraFront[3]
    + 12 // fCameraTop[3]
    + MUMBLE_IDENTITY_CHARS * MUMBLE_WCHAR_SIZE
    + 4 // context_len
    + MUMBLE_CONTEXT_MAX_LEN
    + MUMBLE_DESCRIPTION_CHARS * MUMBLE_WCHAR_SIZE;

const OGG_PAGE_FIXED_HEADER_LEN: usize = 27;
const OGG_CHECKSUM_OFFSET: usize = 22;
const OGG_MAX_SEGMENTS: usize = 255;
const OGG_CRC_POLY: u32 = 0x04C1_1DB7;

const fn build_ogg_crc_table() -> [u32; 256] {
    let mut table = [0_u32; 256];
    let mut i: usize = 0;
    let mut i_u32: u32 = 0;
    while i < 256 {
        let mut reg = i_u32 << 24;
        let mut bit = 0;
        while bit < 8 {
            if (reg & 0x8000_0000) != 0 {
                reg = (reg << 1) ^ OGG_CRC_POLY;
            } else {
                reg <<= 1;
            }
            bit += 1;
        }
        table[i] = reg;
        i += 1;
        i_u32 += 1;
    }
    table
}

const OGG_CRC_TABLE: [u32; 256] = build_ogg_crc_table();

fn ogg_crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        let high = crc.to_be_bytes()[0];
        let idx = usize::from(high ^ byte);
        crc = (crc << 8) ^ OGG_CRC_TABLE[idx];
    }
    crc
}

/// Computes the authentic Ogg page CRC32 checksum.
///
/// Uses polynomial `0x04C11DB7`, MSB-first bit order, zero initial value, and zero final XOR,
/// matching `libogg`'s `ogg_page_checksum_set`.
pub fn ogg_crc32(data: &[u8]) -> u32 {
    ogg_crc32_update(0, data)
}

/// Errors produced when parsing Ogg pages, packets, or Vorbis/Opus codec headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OggError {
    /// Input ended before the Ogg page, segment table, payload, or codec header completed.
    Truncated,
    /// Page does not begin with the `"OggS"` capture pattern.
    InvalidCapturePattern,
    /// Ogg stream structure version byte is not `0`.
    UnsupportedVersion,
    /// Computed page CRC32 did not match the checksum stored in the page header.
    ChecksumMismatch {
        /// Checksum stored in the page header.
        expected: u32,
        /// Checksum computed over the page bytes with the checksum field zeroed.
        actual: u32,
    },
    /// Codec identification header failed validation.
    InvalidCodecHeader(String),
    /// Codec header declared an unsupported channel count.
    UnsupportedChannels(u8),
}

impl fmt::Display for OggError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated Ogg page or codec header"),
            Self::InvalidCapturePattern => {
                write!(f, "invalid Ogg capture pattern (expected \"OggS\")")
            }
            Self::UnsupportedVersion => write!(f, "unsupported Ogg stream structure version"),
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "Ogg page checksum mismatch: expected 0x{expected:08x}, computed 0x{actual:08x}"
                )
            }
            Self::InvalidCodecHeader(reason) => write!(f, "invalid Ogg codec header: {reason}"),
            Self::UnsupportedChannels(channels) => {
                write!(f, "unsupported Ogg audio channel count: {channels}")
            }
        }
    }
}

impl std::error::Error for OggError {}

/// Parsed header of an Ogg container page (RFC 3533).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OggPageHeader {
    /// Stream structure version (always `0` for RFC 3533).
    pub version: u8,
    /// Header type bitfield (`0x01` continuation, `0x02` BOS, `0x04` EOS).
    pub header_type: u8,
    /// Absolute granule position (`-1` if no packets finish on this page).
    pub granule_position: i64,
    /// Bitstream serial number identifying the logical stream.
    pub serial_number: u32,
    /// Zero-based sequential page counter within the logical stream.
    pub page_sequence: u32,
    /// Little-endian Ogg CRC32 checksum stored in the header.
    pub checksum: u32,
    /// Segment lacing table (`0..=255` entries).
    pub segment_table: Vec<u8>,
}

impl OggPageHeader {
    /// Returns `true` if this page continues a packet started on the preceding page (`0x01`).
    pub const fn is_continuation(&self) -> bool {
        (self.header_type & OGG_HEADER_CONTINUATION) != 0
    }

    /// Returns `true` if this is the first (beginning-of-stream) page (`0x02`).
    pub const fn is_bos(&self) -> bool {
        (self.header_type & OGG_HEADER_BOS) != 0
    }

    /// Returns `true` if this is the final (end-of-stream) page (`0x04`).
    pub const fn is_eos(&self) -> bool {
        (self.header_type & OGG_HEADER_EOS) != 0
    }
}

/// Complete Ogg container page containing a verified header and payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OggPage {
    /// Parsed and CRC-verified page header.
    pub header: OggPageHeader,
    /// Concatenated segment payload bytes.
    pub payload: Vec<u8>,
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, OggError> {
    let slice = bytes.get(offset..offset + 4).ok_or(OggError::Truncated)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Result<i32, OggError> {
    let slice = bytes.get(offset..offset + 4).ok_or(OggError::Truncated)?;
    Ok(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i64_le(bytes: &[u8], offset: usize) -> Result<i64, OggError> {
    let slice = bytes.get(offset..offset + 8).ok_or(OggError::Truncated)?;
    Ok(i64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, OggError> {
    let slice = bytes.get(offset..offset + 2).ok_or(OggError::Truncated)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_i16_le(bytes: &[u8], offset: usize) -> Result<i16, OggError> {
    let slice = bytes.get(offset..offset + 2).ok_or(OggError::Truncated)?;
    Ok(i16::from_le_bytes([slice[0], slice[1]]))
}

/// Parses a single Ogg page from the start of `bytes`, verifying its `"OggS"` capture
/// pattern, version byte, and CRC32 checksum.
///
/// Returns `(page, bytes_consumed)` on success.
///
/// # Errors
///
/// Returns [`OggError::Truncated`] if `bytes` ends before the header, segment table, or
/// payload finishes; [`OggError::InvalidCapturePattern`] if the page does not begin with
/// `"OggS"`; [`OggError::UnsupportedVersion`] if the version byte is non-zero; or
/// [`OggError::ChecksumMismatch`] if the page CRC32 does not match.
pub fn parse_ogg_page(bytes: &[u8]) -> Result<(OggPage, usize), OggError> {
    let Some(magic) = bytes.get(0..4) else {
        return Err(OggError::Truncated);
    };
    if magic != OGG_CAPTURE_PATTERN {
        return Err(OggError::InvalidCapturePattern);
    }
    if bytes.len() < OGG_PAGE_FIXED_HEADER_LEN {
        return Err(OggError::Truncated);
    }

    let version = bytes[4];
    if version != 0 {
        return Err(OggError::UnsupportedVersion);
    }

    let header_type = bytes[5];
    let granule_position = read_i64_le(bytes, 6)?;
    let serial_number = read_u32_le(bytes, 14)?;
    let page_sequence = read_u32_le(bytes, 18)?;
    let checksum = read_u32_le(bytes, OGG_CHECKSUM_OFFSET)?;
    let num_segments = usize::from(bytes[26]);

    let header_len = OGG_PAGE_FIXED_HEADER_LEN + num_segments;
    let Some(seg_slice) = bytes.get(OGG_PAGE_FIXED_HEADER_LEN..header_len) else {
        return Err(OggError::Truncated);
    };
    let payload_len: usize = seg_slice.iter().map(|&len| usize::from(len)).sum();
    let total_len = header_len
        .checked_add(payload_len)
        .ok_or(OggError::Truncated)?;
    let Some(page_bytes) = bytes.get(0..total_len) else {
        return Err(OggError::Truncated);
    };

    // Compute CRC32 with bytes 22..26 (checksum field) zeroed.
    let crc = ogg_crc32_update(0, &page_bytes[0..OGG_CHECKSUM_OFFSET]);
    let crc = ogg_crc32_update(crc, &[0_u8; 4]);
    let actual = ogg_crc32_update(crc, &page_bytes[OGG_CHECKSUM_OFFSET + 4..total_len]);
    if actual != checksum {
        return Err(OggError::ChecksumMismatch {
            expected: checksum,
            actual,
        });
    }

    let header = OggPageHeader {
        version,
        header_type,
        granule_position,
        serial_number,
        page_sequence,
        checksum,
        segment_table: seg_slice.to_vec(),
    };
    let payload = page_bytes[header_len..total_len].to_vec();

    Ok((OggPage { header, payload }, total_len))
}

/// Builds a checksummed Ogg page with an explicit segment lacing table.
///
/// # Errors
///
/// Returns [`OggError::InvalidCodecHeader`] if `segment_table` has more than 255 entries
/// or if the sum of lacing values does not equal `payload.len()`.
pub fn build_ogg_page_with_segments(
    serial: u32,
    seq: u32,
    granule: i64,
    header_type: u8,
    segment_table: &[u8],
    payload: &[u8],
) -> Result<Vec<u8>, OggError> {
    let Ok(num_segments) = u8::try_from(segment_table.len()) else {
        return Err(OggError::InvalidCodecHeader(
            "Ogg page cannot exceed 255 segments".to_owned(),
        ));
    };
    let declared_len: usize = segment_table.iter().map(|&s| usize::from(s)).sum();
    if declared_len != payload.len() {
        return Err(OggError::InvalidCodecHeader(format!(
            "Ogg segment table sum ({declared_len}) does not match payload length ({})",
            payload.len()
        )));
    }

    let mut page =
        Vec::with_capacity(OGG_PAGE_FIXED_HEADER_LEN + segment_table.len() + payload.len());
    page.extend_from_slice(&OGG_CAPTURE_PATTERN);
    page.push(0); // version
    page.push(header_type);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&seq.to_le_bytes());
    page.extend_from_slice(&0_u32.to_le_bytes()); // checksum placeholder
    page.push(num_segments);
    page.extend_from_slice(segment_table);
    page.extend_from_slice(payload);

    let checksum = ogg_crc32(&page);
    page[OGG_CHECKSUM_OFFSET..OGG_CHECKSUM_OFFSET + 4].copy_from_slice(&checksum.to_le_bytes());
    Ok(page)
}

/// Builds a valid, CRC32-checksummed Ogg page wrapping `payload`.
///
/// Per RFC 3533, payloads larger than 254 bytes are laced into 255-byte segments. When
/// `payload.len()` is a non-zero multiple of 255:
/// - If `granule >= 0`, a trailing `0` lacing value is emitted to terminate the packet on
///   this page.
/// - If `granule < 0` (RFC 3533 sentinel meaning no packet finishes on this page), no
///   trailing `0` is emitted so the packet continues onto the next page.
///
/// Payloads exceeding the single-page maximum (`255 * 255 = 65_025` bytes) are clamped to
/// fit within 255 lacing entries.
pub fn build_ogg_page(
    serial: u32,
    seq: u32,
    granule: i64,
    header_type: u8,
    payload: &[u8],
) -> Vec<u8> {
    let max_payload = OGG_MAX_SEGMENTS * 255;
    let clamped_payload = if payload.len() > max_payload {
        &payload[..max_payload]
    } else {
        payload
    };

    let mut segment_table = Vec::new();
    if !clamped_payload.is_empty() {
        let full_segments = clamped_payload.len() / 255;
        let remainder = clamped_payload.len() % 255;
        segment_table.resize(full_segments, 255_u8);
        if remainder > 0 {
            if let Ok(rem_u8) = u8::try_from(remainder) {
                segment_table.push(rem_u8);
            }
        } else if granule >= 0 && segment_table.len() < OGG_MAX_SEGMENTS {
            segment_table.push(0_u8);
        }
    }

    let num_segments = u8::try_from(segment_table.len()).unwrap_or(u8::MAX);
    let mut page =
        Vec::with_capacity(OGG_PAGE_FIXED_HEADER_LEN + segment_table.len() + clamped_payload.len());
    page.extend_from_slice(&OGG_CAPTURE_PATTERN);
    page.push(0); // stream_structure_version
    page.push(header_type);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&seq.to_le_bytes());
    page.extend_from_slice(&0_u32.to_le_bytes()); // checksum placeholder
    page.push(num_segments);
    page.extend_from_slice(&segment_table);
    page.extend_from_slice(clamped_payload);

    let checksum = ogg_crc32(&page);
    page[OGG_CHECKSUM_OFFSET..OGG_CHECKSUM_OFFSET + 4].copy_from_slice(&checksum.to_le_bytes());
    page
}

/// Extracts and reassembles all logical Ogg packets across pages and segments in `stream`.
///
/// Handles packets spanning multiple lacing segments (`> 255` bytes), packets whose length
/// is an exact multiple of 255 (`[255, ..., 0]`), multiple packets per page, and packets
/// spanning multiple pages via the continuation header flag (`0x01`).
///
/// # Errors
///
/// Returns an [`OggError`] if any page fails header/CRC validation or if a packet remains
/// unterminated when `stream` ends.
pub fn extract_ogg_packets(stream: &[u8]) -> Result<Vec<Vec<u8>>, OggError> {
    let mut packets = Vec::new();
    let mut current_packet = Vec::new();
    let mut in_progress = false;
    let mut offset = 0;

    while offset < stream.len() {
        let (page, consumed) = parse_ogg_page(&stream[offset..])?;
        offset += consumed;

        if !page.header.is_continuation() && in_progress {
            current_packet.clear();
            in_progress = false;
        }

        let mut payload_offset: usize = 0;
        for &seg_len in &page.header.segment_table {
            let len = usize::from(seg_len);
            let seg_end = payload_offset.checked_add(len).ok_or(OggError::Truncated)?;
            let Some(chunk) = page.payload.get(payload_offset..seg_end) else {
                return Err(OggError::Truncated);
            };
            current_packet.extend_from_slice(chunk);
            payload_offset = seg_end;
            in_progress = true;

            if seg_len < 255 {
                packets.push(std::mem::take(&mut current_packet));
                in_progress = false;
            }
        }
    }

    if in_progress {
        return Err(OggError::Truncated);
    }

    Ok(packets)
}

/// Parsed Vorbis I identification header packet (`\x01vorbis`, 30 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VorbisIdentHeader {
    /// Vorbis format version (must be `0`).
    pub version: u32,
    /// Number of audio channels (must be `> 0`).
    pub channels: u8,
    /// Audio sample rate in Hz (must be `> 0`).
    pub sample_rate: u32,
    /// Maximum bitrate in bits/sec (non-positive if unset).
    pub bitrate_max: i32,
    /// Nominal bitrate in bits/sec (non-positive if unset).
    pub bitrate_nominal: i32,
    /// Minimum bitrate in bits/sec (non-positive if unset).
    pub bitrate_min: i32,
    /// Short window blocksize in samples (`64..=8192`, power of two).
    pub blocksize_0: u16,
    /// Long window blocksize in samples (`64..=8192`, power of two, `>= blocksize_0`).
    pub blocksize_1: u16,
}

/// Parses and validates a Vorbis I identification header packet (`\x01vorbis`).
///
/// # Errors
///
/// Returns [`OggError::Truncated`] if `packet` is shorter than 30 bytes,
/// [`OggError::UnsupportedChannels`] if `channels == 0`, or
/// [`OggError::InvalidCodecHeader`] if the magic signature, version (`0`), sample rate,
/// blocksizes, or framing bit (`1`) are invalid.
pub fn parse_vorbis_ident(packet: &[u8]) -> Result<VorbisIdentHeader, OggError> {
    let Some(magic) = packet.get(0..7) else {
        return Err(OggError::Truncated);
    };
    if magic != b"\x01vorbis" {
        return Err(OggError::InvalidCodecHeader(
            "missing Vorbis identification magic (\\x01vorbis)".to_owned(),
        ));
    }
    if packet.len() < 30 {
        return Err(OggError::Truncated);
    }

    let version = read_u32_le(packet, 7)?;
    if version != 0 {
        return Err(OggError::InvalidCodecHeader(format!(
            "unsupported Vorbis version: {version}"
        )));
    }

    let channels = packet[11];
    if channels == 0 {
        return Err(OggError::UnsupportedChannels(0));
    }

    let sample_rate = read_u32_le(packet, 12)?;
    if sample_rate == 0 {
        return Err(OggError::InvalidCodecHeader(
            "Vorbis sample rate must be greater than zero".to_owned(),
        ));
    }

    let bitrate_max = read_i32_le(packet, 16)?;
    let bitrate_nominal = read_i32_le(packet, 20)?;
    let bitrate_min = read_i32_le(packet, 24)?;

    let blocksizes = packet[28];
    let exp0 = blocksizes & 0x0F;
    let exp1 = (blocksizes >> 4) & 0x0F;
    if !(6..=13).contains(&exp0) || !(6..=13).contains(&exp1) || exp0 > exp1 {
        return Err(OggError::InvalidCodecHeader(format!(
            "invalid Vorbis blocksize exponents: exp0={exp0}, exp1={exp1}"
        )));
    }
    let blocksize_0 = 1_u16 << exp0;
    let blocksize_1 = 1_u16 << exp1;

    if (packet[29] & 0x01) != 1 {
        return Err(OggError::InvalidCodecHeader(
            "Vorbis identification header framing bit must be 1".to_owned(),
        ));
    }

    Ok(VorbisIdentHeader {
        version,
        channels,
        sample_rate,
        bitrate_max,
        bitrate_nominal,
        bitrate_min,
        blocksize_0,
        blocksize_1,
    })
}

/// Parsed Ogg Opus identification header packet (`OpusHead`, RFC 7845 Section 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpusHead {
    /// Encapsulation version (must be `1`).
    pub version: u8,
    /// Number of output audio channels (`1..=255`).
    pub channels: u8,
    /// Number of 48 kHz samples to skip from the start of the decoded stream.
    pub pre_skip: u16,
    /// Original input sample rate in Hz (informational; Opus outputs at 48 kHz).
    pub input_sample_rate: u32,
    /// Output gain in Q7.8 decibels (little-endian signed 16-bit).
    pub output_gain_q8: i16,
    /// Channel mapping family (`0` = mono/stereo RTP, `1` = Vorbis order, `255` = discrete).
    pub channel_mapping_family: u8,
}

/// Parses and validates an Ogg Opus identification header packet (`OpusHead`).
///
/// # Errors
///
/// Returns [`OggError::Truncated`] if `packet` is shorter than 19 bytes (or shorter than
/// the channel mapping table when `channel_mapping_family != 0`),
/// [`OggError::UnsupportedChannels`] if `channels == 0` or if `channel_mapping_family == 0`
/// with more than 2 channels, or [`OggError::InvalidCodecHeader`] if the magic signature,
/// version (`1`), or channel mapping header is invalid.
pub fn parse_opus_head(packet: &[u8]) -> Result<OpusHead, OggError> {
    let Some(magic) = packet.get(0..8) else {
        return Err(OggError::Truncated);
    };
    if magic != b"OpusHead" {
        return Err(OggError::InvalidCodecHeader(
            "missing OpusHead magic signature".to_owned(),
        ));
    }
    if packet.len() < 19 {
        return Err(OggError::Truncated);
    }

    let version = packet[8];
    if version != 1 {
        return Err(OggError::InvalidCodecHeader(format!(
            "unsupported OpusHead version: {version}"
        )));
    }

    let channels = packet[9];
    if channels == 0 {
        return Err(OggError::UnsupportedChannels(0));
    }

    let pre_skip = read_u16_le(packet, 10)?;
    let input_sample_rate = read_u32_le(packet, 12)?;
    let output_gain_q8 = read_i16_le(packet, 16)?;
    let channel_mapping_family = packet[18];

    if channel_mapping_family == 0 {
        if channels > 2 {
            return Err(OggError::UnsupportedChannels(channels));
        }
    } else {
        let required_len = 21 + usize::from(channels);
        if packet.len() < required_len {
            return Err(OggError::Truncated);
        }
        let stream_count = packet[19];
        let coupled_count = packet[20];
        if stream_count == 0 || coupled_count > stream_count {
            return Err(OggError::InvalidCodecHeader(format!(
                "invalid Opus channel mapping table: streams={stream_count}, coupled={coupled_count}"
            )));
        }
    }

    Ok(OpusHead {
        version,
        channels,
        pre_skip,
        input_sample_rate,
        output_gain_q8,
        channel_mapping_family,
    })
}

/// Detected audio codec metadata from an Ogg logical bitstream's BOS packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OggAudioProbe {
    /// Ogg Vorbis audio stream.
    Vorbis(VorbisIdentHeader),
    /// Ogg Opus audio stream.
    Opus(OpusHead),
}

impl OggAudioProbe {
    /// Returns the playback sample rate in Hz (`48_000` for Opus).
    pub const fn sample_rate(&self) -> u32 {
        match self {
            Self::Vorbis(ident) => ident.sample_rate,
            Self::Opus(_) => OPUS_OUTPUT_SAMPLE_RATE,
        }
    }

    /// Returns the number of audio channels declared in the codec header.
    pub const fn channels(&self) -> u8 {
        match self {
            Self::Vorbis(ident) => ident.channels,
            Self::Opus(head) => head.channels,
        }
    }
}

fn extract_first_bos_packet(stream: &[u8]) -> Result<Vec<u8>, OggError> {
    let (first_page, mut offset) = parse_ogg_page(stream)?;
    if !first_page.header.is_bos() {
        return Err(OggError::InvalidCodecHeader(
            "first Ogg page is not marked BOS".to_owned(),
        ));
    }
    if first_page.header.segment_table.is_empty() {
        return Err(OggError::InvalidCodecHeader(
            "BOS page contains no packet segments".to_owned(),
        ));
    }

    let bos_serial = first_page.header.serial_number;
    let mut packet = Vec::new();
    let mut page = first_page;

    loop {
        let mut payload_offset: usize = 0;
        for &seg_len in &page.header.segment_table {
            let len = usize::from(seg_len);
            let seg_end = payload_offset.checked_add(len).ok_or(OggError::Truncated)?;
            let Some(chunk) = page.payload.get(payload_offset..seg_end) else {
                return Err(OggError::Truncated);
            };
            packet.extend_from_slice(chunk);
            payload_offset = seg_end;
            if seg_len < 255 {
                return Ok(packet);
            }
        }

        if offset >= stream.len() {
            return Err(OggError::Truncated);
        }
        let (next_page, consumed) = parse_ogg_page(&stream[offset..])?;
        offset += consumed;
        if next_page.header.serial_number != bos_serial || !next_page.header.is_continuation() {
            return Err(OggError::Truncated);
        }
        page = next_page;
    }
}

/// Auto-detects whether an Ogg stream contains Vorbis or Opus audio and parses its header.
///
/// # Errors
///
/// Returns an [`OggError`] if the BOS page is missing, corrupt, does not contain a complete
/// identification packet, or does not start with `\x01vorbis` or `OpusHead`.
pub fn probe_ogg_audio(stream: &[u8]) -> Result<OggAudioProbe, OggError> {
    let packet = extract_first_bos_packet(stream)?;
    if packet.starts_with(b"\x01vorbis") {
        parse_vorbis_ident(&packet).map(OggAudioProbe::Vorbis)
    } else if packet.starts_with(b"OpusHead") {
        parse_opus_head(&packet).map(OggAudioProbe::Opus)
    } else {
        Err(OggError::InvalidCodecHeader(
            "unrecognized Ogg audio codec (expected Vorbis or Opus)".to_owned(),
        ))
    }
}

/// Computes stream playback duration in milliseconds from the final EOS page's granule
/// position.
///
/// For Opus streams, subtracts `pre_skip` from the 48 kHz granule position (clamping at 0)
/// per RFC 7845 Section 4 (`op_pcm_total` in `snd_codec_opus.c`).
///
/// # Errors
///
/// Returns [`OggError::Truncated`] if `stream` has no EOS page for the initial logical
/// bitstream, or an [`OggError`] if any page fails validation or has a negative EOS granule
/// position.
pub fn compute_ogg_duration_ms(stream: &[u8], probe: &OggAudioProbe) -> Result<u64, OggError> {
    if stream.is_empty() {
        return Err(OggError::Truncated);
    }

    let mut offset = 0;
    let mut target_serial: Option<u32> = None;
    let mut eos_granule: Option<i64> = None;

    while offset < stream.len() {
        let (page, consumed) = parse_ogg_page(&stream[offset..])?;
        offset += consumed;

        let serial = *target_serial.get_or_insert(page.header.serial_number);
        if page.header.serial_number == serial && page.header.is_eos() {
            eos_granule = Some(page.header.granule_position);
        }
    }

    let Some(granule) = eos_granule else {
        return Err(OggError::Truncated);
    };
    let Ok(total_samples) = u64::try_from(granule) else {
        return Err(OggError::InvalidCodecHeader(format!(
            "negative EOS granule position: {granule}"
        )));
    };

    let (effective_samples, rate) = match probe {
        OggAudioProbe::Vorbis(ident) => {
            if ident.sample_rate == 0 {
                return Err(OggError::InvalidCodecHeader(
                    "Vorbis sample rate must be greater than zero".to_owned(),
                ));
            }
            (total_samples, ident.sample_rate)
        }
        OggAudioProbe::Opus(head) => (
            total_samples.saturating_sub(u64::from(head.pre_skip)),
            OPUS_OUTPUT_SAMPLE_RATE,
        ),
    };

    let duration_ms = (u128::from(effective_samples) * 1000) / u128::from(rate);
    let Ok(duration_ms_u64) = u64::try_from(duration_ms) else {
        return Err(OggError::InvalidCodecHeader(
            "computed Ogg duration overflows u64".to_owned(),
        ));
    };

    Ok(duration_ms_u64)
}

/// Snapshot of a Mumble 3D positional audio link frame (`LinkedMem` in `libmumblelink.c`).
#[derive(Debug, Clone, PartialEq)]
pub struct MumbleLinkedFrame {
    /// Mumble Link protocol version (`2`).
    pub ui_version: u32,
    /// Monotonically increasing update tick counter.
    pub ui_tick: u32,
    /// Avatar world position in Mumble left-handed Y-up meters.
    pub f_avatar_position: [f32; 3],
    /// Avatar forward unit vector in Mumble left-handed Y-up coordinates.
    pub f_avatar_front: [f32; 3],
    /// Avatar up unit vector in Mumble left-handed Y-up coordinates.
    pub f_avatar_top: [f32; 3],
    /// Camera world position in Mumble left-handed Y-up meters.
    pub f_camera_position: [f32; 3],
    /// Camera forward unit vector in Mumble left-handed Y-up coordinates.
    pub f_camera_front: [f32; 3],
    /// Camera up unit vector in Mumble left-handed Y-up coordinates.
    pub f_camera_top: [f32; 3],
    /// Application/game name (`wchar_t name[256]`).
    pub name: String,
    /// Player identity string (`wchar_t identity[256]`).
    pub identity: String,
    /// Opaque server/match context bytes (`context[256]`).
    pub context: Vec<u8>,
    /// Plugin description text (`wchar_t description[2048]`).
    pub description: String,
}

/// Converts a Quake III right-handed Z-up position (`[x, y, z]`) into Mumble's left-handed
/// Y-up meter coordinate space (`[x * scale, z * scale, y * scale]`), matching
/// `CL_UpdateMumble` in `code/client/cl_main.c`.
pub fn q3_to_mumble_coords(q3_pos: [f32; 3], scale: f32) -> [f32; 3] {
    [q3_pos[0] * scale, q3_pos[2] * scale, q3_pos[1] * scale]
}

/// Converts a Quake III right-handed Z-up direction vector (`[x, y, z]`) into Mumble's
/// left-handed Y-up coordinate space (`[x, z, y]`), matching `CL_UpdateMumble` in
/// `code/client/cl_main.c`.
///
/// This is an orthonormal transformation (`det = -1`) that preserves lengths and
/// orthogonality while converting right-handed Z-up into left-handed Y-up.
pub const fn q3_to_mumble_dir(q3_vec: [f32; 3]) -> [f32; 3] {
    [q3_vec[0], q3_vec[2], q3_vec[1]]
}

/// Active connection status of a [`MumbleLinkState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MumbleLinkStatus {
    /// Linked and accepting coordinate/metadata updates.
    Linked,
    /// Unlinked; updates are ignored until a new link is created.
    Unlinked,
}

/// Safe, platform-independent state machine for Mumble 3D positional audio linking
/// (`code/client/libmumblelink.c`).
#[derive(Debug, Clone, PartialEq)]
pub struct MumbleLinkState {
    status: MumbleLinkStatus,
    scale: f32,
    frame: MumbleLinkedFrame,
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}

fn write_wchar_field(out: &mut Vec<u8>, text: &str, total_slots: usize) {
    let max_text_slots = total_slots.saturating_sub(1);
    let mut written = 0;

    #[cfg(windows)]
    {
        for unit in text.encode_utf16().take(max_text_slots) {
            out.extend_from_slice(&unit.to_le_bytes());
            written += 1;
        }
        for _ in written..total_slots {
            out.extend_from_slice(&0_u16.to_le_bytes());
        }
    }

    #[cfg(not(windows))]
    {
        for ch in text.chars().take(max_text_slots) {
            out.extend_from_slice(&u32::from(ch).to_le_bytes());
            written += 1;
        }
        for _ in written..total_slots {
            out.extend_from_slice(&0_u32.to_le_bytes());
        }
    }
}

fn write_vec3_le(out: &mut Vec<u8>, vec: [f32; 3]) {
    for component in vec {
        out.extend_from_slice(&component.to_le_bytes());
    }
}

impl MumbleLinkState {
    /// Creates a new linked Mumble positional audio state for the named application
    /// (mirrors `mumble_link(name)` in `libmumblelink.c`).
    pub fn new(name: impl Into<String>) -> Self {
        let truncated_name = truncate_chars(&name.into(), MUMBLE_NAME_CHARS - 1);
        Self {
            status: MumbleLinkStatus::Linked,
            scale: Q3_MUMBLE_DEFAULT_SCALE,
            frame: MumbleLinkedFrame {
                ui_version: MUMBLE_UI_VERSION,
                ui_tick: 0,
                f_avatar_position: [0.0; 3],
                f_avatar_front: [0.0; 3],
                f_avatar_top: [0.0; 3],
                f_camera_position: [0.0; 3],
                f_camera_front: [0.0; 3],
                f_camera_top: [0.0; 3],
                name: truncated_name,
                identity: String::new(),
                context: Vec::new(),
                description: String::new(),
            },
        }
    }

    /// Returns the current link status ([`MumbleLinkStatus::Linked`] or [`MumbleLinkStatus::Unlinked`]).
    pub const fn status(&self) -> MumbleLinkStatus {
        self.status
    }

    /// Returns `true` while linked (mirrors `mumble_islinked`).
    pub fn is_linked(&self) -> bool {
        self.status == MumbleLinkStatus::Linked
    }

    /// Returns the current Q3-units-to-meters scale factor (`cl_mumbleScale`).
    pub const fn scale(&self) -> f32 {
        self.scale
    }

    /// Sets the Q3-units-to-meters scale factor (`cl_mumbleScale`).
    pub const fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
    }

    /// Returns an immutable view of the current [`MumbleLinkedFrame`].
    pub const fn frame(&self) -> &MumbleLinkedFrame {
        &self.frame
    }

    /// Updates avatar and camera coordinates and orientation from Quake III space, advancing
    /// `ui_tick` monotonically (mirrors `CL_UpdateMumble` + `mumble_update_coordinates`).
    ///
    /// Does nothing if the state has been unlinked.
    pub fn update_position_and_axes(
        &mut self,
        q3_pos: [f32; 3],
        q3_front: [f32; 3],
        q3_top: [f32; 3],
    ) {
        if !self.is_linked() {
            return;
        }
        let pos = q3_to_mumble_coords(q3_pos, self.scale);
        let front = q3_to_mumble_dir(q3_front);
        let top = q3_to_mumble_dir(q3_top);

        self.frame.f_avatar_position = pos;
        self.frame.f_avatar_front = front;
        self.frame.f_avatar_top = top;
        self.frame.f_camera_position = pos;
        self.frame.f_camera_front = front;
        self.frame.f_camera_top = top;
        self.frame.ui_version = MUMBLE_UI_VERSION;
        self.frame.ui_tick = self.frame.ui_tick.wrapping_add(1);
    }

    /// Updates avatar and camera coordinates independently from Quake III space, advancing
    /// `ui_tick` monotonically (mirrors `mumble_update_coordinates2`).
    ///
    /// Does nothing if the state has been unlinked.
    pub fn update_avatar_and_camera(
        &mut self,
        q3_avatar_pos: [f32; 3],
        q3_avatar_front: [f32; 3],
        q3_avatar_top: [f32; 3],
        q3_camera_pos: [f32; 3],
        q3_camera_front: [f32; 3],
        q3_camera_top: [f32; 3],
    ) {
        if !self.is_linked() {
            return;
        }
        self.frame.f_avatar_position = q3_to_mumble_coords(q3_avatar_pos, self.scale);
        self.frame.f_avatar_front = q3_to_mumble_dir(q3_avatar_front);
        self.frame.f_avatar_top = q3_to_mumble_dir(q3_avatar_top);
        self.frame.f_camera_position = q3_to_mumble_coords(q3_camera_pos, self.scale);
        self.frame.f_camera_front = q3_to_mumble_dir(q3_camera_front);
        self.frame.f_camera_top = q3_to_mumble_dir(q3_camera_top);
        self.frame.ui_version = MUMBLE_UI_VERSION;
        self.frame.ui_tick = self.frame.ui_tick.wrapping_add(1);
    }

    /// Sets the player identity string, truncating to `MUMBLE_IDENTITY_CHARS - 1` characters
    /// (mirrors `mumble_set_identity`).
    pub fn set_identity(&mut self, identity: impl Into<String>) {
        if !self.is_linked() {
            return;
        }
        self.frame.identity = truncate_chars(&identity.into(), MUMBLE_IDENTITY_CHARS - 1);
    }

    /// Sets the opaque Mumble context byte buffer, clamping to `MUMBLE_CONTEXT_MAX_LEN` (256)
    /// bytes (mirrors `mumble_set_context`).
    pub fn set_context(&mut self, context: &[u8]) {
        if !self.is_linked() {
            return;
        }
        let clamped_len = context.len().min(MUMBLE_CONTEXT_MAX_LEN);
        self.frame.context.clear();
        self.frame
            .context
            .extend_from_slice(&context[..clamped_len]);
    }

    /// Sets the plugin description text, truncating to `MUMBLE_DESCRIPTION_CHARS - 1`
    /// characters (mirrors `mumble_set_description`).
    pub fn set_description(&mut self, description: impl Into<String>) {
        if !self.is_linked() {
            return;
        }
        self.frame.description = truncate_chars(&description.into(), MUMBLE_DESCRIPTION_CHARS - 1);
    }

    /// Serializes the current frame into the exact binary layout of C `LinkedMem` from
    /// `code/client/libmumblelink.c`.
    pub fn serialize_binary_header(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(MUMBLE_LINKED_MEM_SIZE);

        out.extend_from_slice(&self.frame.ui_version.to_le_bytes());
        out.extend_from_slice(&self.frame.ui_tick.to_le_bytes());
        write_vec3_le(&mut out, self.frame.f_avatar_position);
        write_vec3_le(&mut out, self.frame.f_avatar_front);
        write_vec3_le(&mut out, self.frame.f_avatar_top);
        write_wchar_field(&mut out, &self.frame.name, MUMBLE_NAME_CHARS);
        write_vec3_le(&mut out, self.frame.f_camera_position);
        write_vec3_le(&mut out, self.frame.f_camera_front);
        write_vec3_le(&mut out, self.frame.f_camera_top);
        write_wchar_field(&mut out, &self.frame.identity, MUMBLE_IDENTITY_CHARS);

        let context_len = self.frame.context.len().min(MUMBLE_CONTEXT_MAX_LEN);
        let context_len_u32 = u32::try_from(context_len).unwrap_or(256);
        out.extend_from_slice(&context_len_u32.to_le_bytes());
        out.extend_from_slice(&self.frame.context[..context_len]);
        out.resize(out.len() + (MUMBLE_CONTEXT_MAX_LEN - context_len), 0_u8);

        write_wchar_field(&mut out, &self.frame.description, MUMBLE_DESCRIPTION_CHARS);

        out
    }

    /// Unlinks the Mumble shared-memory session and resets coordinates and metadata
    /// (mirrors `mumble_unlink`).
    pub fn unlink(&mut self) {
        self.status = MumbleLinkStatus::Unlinked;
        self.frame.ui_version = 0;
        self.frame.ui_tick = 0;
        self.frame.f_avatar_position = [0.0; 3];
        self.frame.f_avatar_front = [0.0; 3];
        self.frame.f_avatar_top = [0.0; 3];
        self.frame.f_camera_position = [0.0; 3];
        self.frame.f_camera_front = [0.0; 3];
        self.frame.f_camera_top = [0.0; 3];
        self.frame.name.clear();
        self.frame.identity.clear();
        self.frame.context.clear();
        self.frame.description.clear();
    }
}
