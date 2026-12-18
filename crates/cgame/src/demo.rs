//! Quake III `.dm_68` demo stream reader and writer (`CL_ReadDemoMessage`,
//! `CL_WriteDemoMessage`, and `CL_StopRecord_f` in `code/client/cl_main.c`).

use std::fmt;

use ioq3_qcommon::net::MAX_MSGLEN;

/// Maximum serialized payload size of a single `.dm_68` demo packet (`MAX_MSGLEN`).
pub const MAX_DEMO_MSGLEN: usize = MAX_MSGLEN;

/// End-of-file sentinel written for both `sequence` and `msg_len` by `CL_StopRecord_f`.
pub const DEMO_EOF_MARKER: i32 = -1;

/// Size in bytes of the `.dm_68` per-packet frame header (`i32 LE sequence` + `i32 LE msg_len`).
const DEMO_HEADER_LEN: usize = 8;

/// One framed server message read from or written to a `.dm_68` demo stream.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DemoPacket {
    /// Server message sequence number (`clc.serverMessageSequence`).
    pub sequence: i32,
    /// Raw Huffman-bitstream server message payload (`CL_ParseServerMessage` input).
    pub data: Vec<u8>,
}

/// Errors produced when decoding or encoding a `.dm_68` demo stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemoError {
    /// Stream ended mid-header (fewer than 8 bytes remaining for `sequence` + `msg_len`).
    TruncatedHeader { available: usize, expected: usize },
    /// Frame declared a negative message length other than the `(-1, -1)` EOF marker.
    InvalidMessageLength(i32),
    /// Frame declared a payload larger than [`MAX_DEMO_MSGLEN`].
    MessageTooLarge { length: usize, max: usize },
    /// Stream ended before `expected` payload bytes could be read.
    TruncatedPayload { expected: usize, available: usize },
}

impl fmt::Display for DemoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader {
                available,
                expected,
            } => write!(
                f,
                "truncated demo packet header: got {available} bytes, expected {expected}"
            ),
            Self::InvalidMessageLength(len) => {
                write!(f, "invalid negative demo message length: {len}")
            }
            Self::MessageTooLarge { length, max } => {
                write!(f, "demo message length {length} exceeds maximum {max}")
            }
            Self::TruncatedPayload {
                expected,
                available,
            } => write!(
                f,
                "truncated demo packet payload: expected {expected} bytes, only {available} available"
            ),
        }
    }
}

impl std::error::Error for DemoError {}

/// Sequential reader for Quake III `.dm_68` demo byte streams (`CL_ReadDemoMessage`).
#[derive(Clone, Debug)]
pub struct DemoReader<'a> {
    data: &'a [u8],
    offset: usize,
    eof: bool,
}

impl<'a> DemoReader<'a> {
    /// Create a new `.dm_68` reader positioned at the start of `data`.
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            offset: 0,
            eof: false,
        }
    }

    /// Current byte offset into the input slice.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.offset
    }

    /// Number of unread bytes remaining in the input slice.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.offset)
    }

    /// Whether the reader has reached EOF (via the `(-1, -1)` marker or end of input).
    #[must_use]
    pub const fn is_eof(&self) -> bool {
        self.eof
    }

    /// Read the next [`DemoPacket`] from the stream.
    ///
    /// Returns `Ok(None)` when the `sequence == -1 && msg_len == -1` EOF marker
    /// is encountered or when no bytes remain at a frame boundary.
    ///
    /// # Errors
    ///
    /// Returns [`DemoError`] if the frame header or payload is truncated, or if
    /// `msg_len` is negative (and not the EOF marker) or exceeds [`MAX_DEMO_MSGLEN`].
    pub fn next_packet(&mut self) -> Result<Option<DemoPacket>, DemoError> {
        if self.eof {
            return Ok(None);
        }

        let rem = self.remaining();
        if rem == 0 {
            self.eof = true;
            return Ok(None);
        }
        if rem < DEMO_HEADER_LEN {
            return Err(DemoError::TruncatedHeader {
                available: rem,
                expected: DEMO_HEADER_LEN,
            });
        }

        let Some(header) = self.data.get(self.offset..self.offset + DEMO_HEADER_LEN) else {
            return Err(DemoError::TruncatedHeader {
                available: rem,
                expected: DEMO_HEADER_LEN,
            });
        };

        let sequence = i32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let msg_len = i32::from_le_bytes([header[4], header[5], header[6], header[7]]);

        if sequence == DEMO_EOF_MARKER && msg_len == DEMO_EOF_MARKER {
            self.offset += DEMO_HEADER_LEN;
            self.eof = true;
            return Ok(None);
        }

        let Ok(length) = usize::try_from(msg_len) else {
            return Err(DemoError::InvalidMessageLength(msg_len));
        };

        if length > MAX_DEMO_MSGLEN {
            return Err(DemoError::MessageTooLarge {
                length,
                max: MAX_DEMO_MSGLEN,
            });
        }

        let payload_start = self.offset + DEMO_HEADER_LEN;
        let available = self.data.len().saturating_sub(payload_start);
        if available < length {
            return Err(DemoError::TruncatedPayload {
                expected: length,
                available,
            });
        }

        let Some(payload) = self.data.get(payload_start..payload_start + length) else {
            return Err(DemoError::TruncatedPayload {
                expected: length,
                available,
            });
        };

        self.offset = payload_start + length;
        Ok(Some(DemoPacket {
            sequence,
            data: payload.to_vec(),
        }))
    }

    /// Read all remaining packets until EOF.
    ///
    /// # Errors
    ///
    /// Returns the first [`DemoError`] encountered while decoding the stream.
    pub fn read_all(&mut self) -> Result<Vec<DemoPacket>, DemoError> {
        let mut packets = Vec::new();
        while let Some(packet) = self.next_packet()? {
            packets.push(packet);
        }
        Ok(packets)
    }
}

impl Iterator for DemoReader<'_> {
    type Item = Result<DemoPacket, DemoError>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_packet() {
            Ok(Some(packet)) => Some(Ok(packet)),
            Ok(None) => None,
            Err(err) => {
                self.eof = true;
                Some(Err(err))
            }
        }
    }
}

/// Serializer for Quake III `.dm_68` demo byte streams (`CL_WriteDemoMessage` + `CL_StopRecord_f`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DemoWriter {
    buf: Vec<u8>,
}

impl DemoWriter {
    /// Create an empty `.dm_68` demo writer.
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Create a `.dm_68` demo writer with pre-allocated byte capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    /// Append a single framed demo message (`i32 LE sequence`, `i32 LE len`, payload bytes).
    ///
    /// # Errors
    ///
    /// Returns [`DemoError::MessageTooLarge`] if `data.len()` exceeds [`MAX_DEMO_MSGLEN`].
    pub fn write_frame(&mut self, sequence: i32, data: &[u8]) -> Result<(), DemoError> {
        if data.len() > MAX_DEMO_MSGLEN {
            return Err(DemoError::MessageTooLarge {
                length: data.len(),
                max: MAX_DEMO_MSGLEN,
            });
        }
        let Ok(len_i32) = i32::try_from(data.len()) else {
            return Err(DemoError::MessageTooLarge {
                length: data.len(),
                max: MAX_DEMO_MSGLEN,
            });
        };
        self.buf.extend_from_slice(&sequence.to_le_bytes());
        self.buf.extend_from_slice(&len_i32.to_le_bytes());
        self.buf.extend_from_slice(data);
        Ok(())
    }

    /// Append a [`DemoPacket`] frame to the stream.
    ///
    /// # Errors
    ///
    /// Returns [`DemoError::MessageTooLarge`] if `packet.data.len()` exceeds [`MAX_DEMO_MSGLEN`].
    pub fn write_packet(&mut self, packet: &DemoPacket) -> Result<(), DemoError> {
        self.write_frame(packet.sequence, &packet.data)
    }

    /// Append the `.dm_68` EOF terminator (`sequence = -1`, `msg_len = -1`).
    pub fn write_eof(&mut self) {
        self.buf.extend_from_slice(&DEMO_EOF_MARKER.to_le_bytes());
        self.buf.extend_from_slice(&DEMO_EOF_MARKER.to_le_bytes());
    }

    /// Append the `.dm_68` EOF terminator and return the serialized bytes.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        self.write_eof();
        self.buf
    }

    /// Borrow the bytes written so far (without appending an EOF terminator).
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Consume the writer and return the raw bytes written so far without an EOF terminator.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Convenience helper that serializes a slice of [`DemoPacket`]s plus the EOF marker.
    ///
    /// # Errors
    ///
    /// Returns [`DemoError::MessageTooLarge`] if any packet payload exceeds [`MAX_DEMO_MSGLEN`].
    pub fn encode_packets(packets: &[DemoPacket]) -> Result<Vec<u8>, DemoError> {
        let mut writer = Self::new();
        for packet in packets {
            writer.write_packet(packet)?;
        }
        Ok(writer.finish())
    }
}
