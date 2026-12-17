//! Port of the non-delta portions of `code/qcommon/msg.c`.

use std::fmt;

use crate::huffman::{Huffman, message_huffman};

/// Maximum string length for `MSG_WriteString` / `MSG_ReadString`.
pub const MAX_STRING_CHARS: usize = 1024;
/// Maximum string length for big info strings.
pub const BIG_INFO_STRING: usize = 8192;

const KBITMASK: [u32; 32] = [
    0x0000_0001,
    0x0000_0003,
    0x0000_0007,
    0x0000_000f,
    0x0000_001f,
    0x0000_003f,
    0x0000_007f,
    0x0000_00ff,
    0x0000_01ff,
    0x0000_03ff,
    0x0000_07ff,
    0x0000_0fff,
    0x0000_1fff,
    0x0000_3fff,
    0x0000_7fff,
    0x0000_ffff,
    0x0001_ffff,
    0x0003_ffff,
    0x0007_ffff,
    0x000f_ffff,
    0x001f_ffff,
    0x003f_ffff,
    0x007f_ffff,
    0x00ff_ffff,
    0x01ff_ffff,
    0x03ff_ffff,
    0x07ff_ffff,
    0x0fff_ffff,
    0x1fff_ffff,
    0x3fff_ffff,
    0x7fff_ffff,
    0xffff_ffff,
];

/// Errors from invalid message bit widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsgError {
    /// Bit width outside the supported range.
    BadBits(i32),
    /// Out-of-band messages only support 8, 16, or 32-bit values.
    UnsupportedOobBits(i32),
    /// `MSG_Copy` target buffer is smaller than the source `cursize`.
    CopyTooSmall { length: usize, cursize: usize },
}

impl fmt::Display for MsgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadBits(bits) => write!(f, "MSG_WriteBits: bad bits {bits}"),
            Self::UnsupportedOobBits(bits) => write!(f, "can't access {bits} bits in OOB message"),
            Self::CopyTooSmall { length, cursize } => {
                write!(f, "MSG_Copy: length {length} < cursize {cursize}")
            }
        }
    }
}

impl std::error::Error for MsgError {}

/// Rust port of `usercmd_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserCmd {
    /// Server time in milliseconds.
    pub server_time: i32,
    /// View angles.
    pub angles: [i32; 3],
    /// Button bitmask.
    pub buttons: i32,
    /// Selected weapon.
    pub weapon: u8,
    /// Forward movement.
    pub forward_move: i8,
    /// Right movement.
    pub right_move: i8,
    /// Up movement.
    pub up_move: i8,
}

/// Message buffer (port of `msg_t` and the non-delta `MSG_*` functions).
#[derive(Clone, Debug)]
pub struct Msg {
    data: Vec<u8>,
    maxsize: i32,
    cursize: i32,
    readcount: i32,
    bit: i32,
    overflowed: bool,
    oob: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StringStop {
    Nul,
    Newline,
}

impl Msg {
    /// Create an in-band message buffer with `maxsize` bytes.
    #[must_use]
    pub fn new(maxsize: usize) -> Self {
        let maxsize_i32 = i32::try_from(maxsize).unwrap_or(i32::MAX);
        let capacity = usize::try_from(maxsize_i32).unwrap_or(0);
        Self {
            data: vec![0_u8; capacity],
            maxsize: maxsize_i32,
            cursize: 0,
            readcount: 0,
            bit: 0,
            overflowed: false,
            oob: false,
        }
    }

    /// Create an out-of-band message buffer.
    #[must_use]
    pub fn new_oob(maxsize: usize) -> Self {
        let mut msg = Self::new(maxsize);
        msg.oob = true;
        msg
    }

    /// Wrap bytes for reading (capacity equals byte length).
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut msg = Self::new(bytes.len());
        msg.data[..bytes.len()].copy_from_slice(bytes);
        msg.cursize = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
        msg
    }

    /// Wrap an existing packet in a larger message buffer (netchan peer).
    #[must_use]
    pub fn from_packet(bytes: &[u8], maxsize: usize) -> Self {
        let mut msg = Self::new(maxsize);
        let len = bytes.len().min(msg.data.len());
        msg.data[..len].copy_from_slice(&bytes[..len]);
        msg.cursize = i32::try_from(len).unwrap_or(i32::MAX);
        msg
    }

    /// Replace the whole packet buffer contents (netchan fragment assembly).
    pub fn overwrite_packet(&mut self, bytes: &[u8]) {
        let len = bytes.len().min(self.data.len());
        self.data[..len].copy_from_slice(&bytes[..len]);
    }

    pub fn set_cursize(&mut self, value: i32) {
        self.cursize = value;
    }
    pub fn set_readcount(&mut self, value: i32) {
        self.readcount = value;
    }
    pub fn set_bit(&mut self, value: i32) {
        self.bit = value;
    }
    pub fn data_slice(&self, start: usize, len: usize) -> Option<&[u8]> {
        self.data.get(start..start.checked_add(len)?)
    }

    /// Full backing buffer.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Current capacity.
    #[must_use]
    pub const fn maxsize(&self) -> i32 {
        self.maxsize
    }

    /// Current used byte size.
    #[must_use]
    pub const fn cursize(&self) -> i32 {
        self.cursize
    }

    /// Current read count.
    #[must_use]
    pub const fn readcount(&self) -> i32 {
        self.readcount
    }

    /// Current bit offset.
    #[must_use]
    pub const fn bit(&self) -> i32 {
        self.bit
    }

    /// Whether a write overflowed the buffer.
    #[must_use]
    pub const fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// Whether this is an out-of-band message.
    #[must_use]
    pub const fn oob(&self) -> bool {
        self.oob
    }

    /// `MSG_Clear`.
    pub fn clear(&mut self) {
        self.cursize = 0;
        self.overflowed = false;
        self.bit = 0;
    }

    /// `MSG_Bitstream`.
    pub fn bitstream(&mut self) {
        self.oob = false;
    }

    /// `MSG_BeginReading`.
    pub fn begin_reading(&mut self) {
        self.readcount = 0;
        self.bit = 0;
        self.oob = false;
    }

    /// `MSG_BeginReadingOOB`.
    pub fn begin_reading_oob(&mut self) {
        self.readcount = 0;
        self.bit = 0;
        self.oob = true;
    }

    /// `MSG_Copy`: copy message state and used bytes into a new buffer of
    /// `length` bytes (C errors when `length < src->cursize`).
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::CopyTooSmall`] when `length` is shorter than the
    /// source `cursize`.
    pub fn copy_from(src: &Self, length: usize) -> Result<Self, MsgError> {
        let cursize = usize::try_from(src.cursize).unwrap_or(0);
        if length < cursize {
            return Err(MsgError::CopyTooSmall { length, cursize });
        }
        Ok(src.clone())
    }

    /// Write bits (`MSG_WriteBits`) with validation.
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::BadBits`] for a zero or out-of-range bit width, and
    /// [`MsgError::UnsupportedOobBits`] when an OOB message is given a width
    /// other than 8, 16, or 32.
    pub fn write_bits(&mut self, value: i32, bits: i32) -> Result<(), MsgError> {
        if bits == 0 || !(-31..=32).contains(&bits) {
            return Err(MsgError::BadBits(bits));
        }
        if self.oob && !matches!(bits.abs(), 8 | 16 | 32) {
            return Err(MsgError::UnsupportedOobBits(bits));
        }
        self.write_bits_valid(value, bits);
        Ok(())
    }

    fn write_bits_valid(&mut self, value: i32, bits: i32) {
        if self.overflowed {
            return;
        }
        let mut bits = bits;
        if bits < 0 {
            bits = -bits;
        }

        if self.oob {
            if self.cursize + (bits >> 3) > self.maxsize {
                self.overflowed = true;
                return;
            }
            let cur = usize::try_from(self.cursize).unwrap_or(0);
            match bits {
                8 => {
                    if let Some(slot) = self.data.get_mut(cur) {
                        *slot = u8::try_from(value & 0xff).unwrap_or(0);
                    }
                    self.cursize += 1;
                    self.bit += 8;
                }
                16 => {
                    let bytes = low_u16(value).to_le_bytes();
                    if let Some(slot) = self.data.get_mut(cur..cur + 2) {
                        slot.copy_from_slice(&bytes);
                    }
                    self.cursize += 2;
                    self.bit += 16;
                }
                32 => {
                    let bytes = value.to_le_bytes();
                    if let Some(slot) = self.data.get_mut(cur..cur + 4) {
                        slot.copy_from_slice(&bytes);
                    }
                    self.cursize += 4;
                    self.bit += 32;
                }
                _ => {}
            }
            return;
        }

        let mask = if bits >= 32 {
            u32::MAX
        } else {
            u32::MAX >> (32 - bits)
        };
        let mut v = value.cast_unsigned() & mask;
        let max_bits = self.maxsize.saturating_mul(8);

        if bits & 7 != 0 {
            let nbits = bits & 7;
            if self.bit + nbits >= max_bits {
                self.overflowed = true;
                return;
            }
            for _ in 0..nbits {
                Self::put_bit(v & 1, &mut self.data, &mut self.bit);
                v >>= 1;
            }
            bits -= nbits;
        }
        if bits != 0 {
            let table = message_huffman();
            for _ in (0..bits).step_by(8) {
                let byte = i32::try_from(v & 0xff).unwrap_or(0);
                table
                    .compressor
                    .offset_transmit(byte, &mut self.data, &mut self.bit, max_bits);
                v >>= 8;
                if self.bit >= max_bits {
                    self.overflowed = true;
                    return;
                }
            }
        }
        self.cursize = (self.bit >> 3) + 1;
    }

    fn put_bit(bit: u32, fout: &mut [u8], offset: &mut i32) {
        if *offset % 8 == 0 {
            let idx = usize::try_from(*offset >> 3).unwrap_or(usize::MAX);
            if let Some(byte) = fout.get_mut(idx) {
                *byte = 0;
            }
        }
        let idx = usize::try_from(*offset >> 3).unwrap_or(usize::MAX);
        if let Some(byte) = fout.get_mut(idx) {
            *byte |= u8::try_from(bit & 1).unwrap_or(0) << (*offset & 7);
        }
        *offset += 1;
    }

    /// Read bits (`MSG_ReadBits`) with validation.
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::BadBits`] for a zero or out-of-range bit width, and
    /// [`MsgError::UnsupportedOobBits`] when an OOB message is given a width
    /// other than 8, 16, or 32.
    pub fn read_bits(&mut self, bits: i32) -> Result<i32, MsgError> {
        let magnitude = bits.abs();
        if bits == 0 || !(-31..=32).contains(&bits) {
            return Err(MsgError::BadBits(bits));
        }
        if self.oob && !matches!(magnitude, 8 | 16 | 32) {
            return Err(MsgError::UnsupportedOobBits(bits));
        }
        Ok(self.read_bits_valid(bits))
    }

    fn read_bits_valid(&mut self, bits: i32) -> i32 {
        if self.readcount > self.cursize {
            return 0;
        }
        let mut value = 0_u32;
        let mut bits = bits;
        let mut sgn = false;
        if bits < 0 {
            bits = -bits;
            sgn = true;
        }

        if self.oob {
            if self.readcount + (bits >> 3) > self.cursize {
                self.readcount = self.cursize + 1;
                return 0;
            }
            let cur = usize::try_from(self.readcount).unwrap_or(0);
            match bits {
                8 => {
                    value = u32::from(self.data.get(cur).copied().unwrap_or(0));
                    self.readcount += 1;
                    self.bit += 8;
                }
                16 => {
                    let mut bytes = [0_u8; 2];
                    if let Some(slot) = self.data.get(cur..cur + 2) {
                        bytes.copy_from_slice(slot);
                    }
                    let temp = i16::from_le_bytes(bytes);
                    value = i32::from(temp).cast_unsigned();
                    self.readcount += 2;
                    self.bit += 16;
                }
                32 => {
                    let mut bytes = [0_u8; 4];
                    if let Some(slot) = self.data.get(cur..cur + 4) {
                        bytes.copy_from_slice(slot);
                    }
                    let temp = i32::from_le_bytes(bytes);
                    value = temp.cast_unsigned();
                    self.readcount += 4;
                    self.bit += 32;
                }
                _ => {}
            }
        } else {
            let mut nbits = 0;
            if bits & 7 != 0 {
                nbits = bits & 7;
                if self.bit + nbits > self.cursize.saturating_mul(8) {
                    self.readcount = self.cursize + 1;
                    return 0;
                }
                for i in 0..nbits {
                    let bit = Huffman::get_bit_static(&self.data, &mut self.bit);
                    value |= u32::try_from(bit).unwrap_or(0) << i;
                }
                bits -= nbits;
            }
            if bits != 0 {
                let table = message_huffman();
                let max_bits = self.cursize.saturating_mul(8);
                let mut i = 0_i32;
                while i < bits {
                    let mut get = 0_i32;
                    let Self { data, bit, .. } = self;
                    table
                        .decompressor
                        .offset_receive_root(&mut get, data, bit, max_bits);
                    let shift = i + nbits;
                    let get_u32 = u32::try_from(get).unwrap_or(0);
                    if shift < 32 {
                        value |= get_u32 << shift;
                    }
                    if self.bit > self.cursize.saturating_mul(8) {
                        self.readcount = self.cursize + 1;
                        return 0;
                    }
                    i += 8;
                }
            }
            self.readcount = (self.bit >> 3) + 1;
        }

        if sgn && bits > 0 && bits < 32 {
            let sign_bit = 1_u32 << (bits - 1);
            if value & sign_bit != 0 {
                value |= u32::MAX << bits;
            }
        }
        value.cast_signed()
    }

    /// `MSG_WriteChar`.
    pub fn write_char(&mut self, c: i32) {
        self.write_bits_valid(c, 8);
    }

    /// `MSG_WriteByte`.
    pub fn write_byte(&mut self, c: i32) {
        self.write_bits_valid(c, 8);
    }

    /// `MSG_WriteShort`.
    pub fn write_short(&mut self, c: i32) {
        self.write_bits_valid(c, 16);
    }

    /// `MSG_WriteLong`.
    pub fn write_long(&mut self, c: i32) {
        self.write_bits_valid(c, 32);
    }

    /// `MSG_WriteFloat`.
    pub fn write_float(&mut self, f: f32) {
        self.write_bits_valid(f.to_bits().cast_signed(), 32);
    }

    /// `MSG_WriteData`.
    pub fn write_data(&mut self, data: &[u8]) {
        for &byte in data {
            self.write_byte(i32::from(byte));
        }
    }

    fn write_string_bytes_n(&mut self, s: &[u8], max: usize) {
        let l = s.iter().position(|&b| b == 0).unwrap_or(s.len());
        if l >= max {
            self.write_data(&[0]);
            return;
        }
        let mut out = Vec::with_capacity(l + 1);
        for &byte in &s[..l] {
            if byte > 127 || byte == b'%' {
                out.push(b'.');
            } else {
                out.push(byte);
            }
        }
        out.push(0);
        self.write_data(&out);
    }

    /// `MSG_WriteString`.
    pub fn write_string(&mut self, s: &str) {
        self.write_string_bytes_n(s.as_bytes(), MAX_STRING_CHARS);
    }

    /// `MSG_WriteString` for raw byte strings.
    pub fn write_string_bytes(&mut self, s: &[u8]) {
        self.write_string_bytes_n(s, MAX_STRING_CHARS);
    }

    /// `MSG_WriteBigString`.
    pub fn write_big_string(&mut self, s: &str) {
        self.write_string_bytes_n(s.as_bytes(), BIG_INFO_STRING);
    }

    /// `MSG_WriteBigString` for raw byte strings.
    pub fn write_big_string_bytes(&mut self, s: &[u8]) {
        self.write_string_bytes_n(s, BIG_INFO_STRING);
    }

    /// `MSG_WriteAngle16`.
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "C macro ANGLE2SHORT truncates float to int before masking"
    )]
    pub fn write_angle16(&mut self, f: f32) {
        let encoded = (f * 65536.0_f32 / 360.0_f32) as i32 & 65535;
        self.write_short(encoded);
    }

    /// `MSG_ReadChar`.
    pub fn read_char(&mut self) -> i32 {
        let c = i32::from(low_i8(self.read_bits_valid(8)));
        if self.readcount > self.cursize {
            return -1;
        }
        c
    }

    /// `MSG_ReadByte`.
    pub fn read_byte(&mut self) -> i32 {
        let c = i32::from(low_byte(self.read_bits_valid(8)));
        if self.readcount > self.cursize {
            return -1;
        }
        c
    }

    /// `MSG_LookaheadByte`.
    pub fn lookahead_byte(&mut self) -> i32 {
        let readcount = self.readcount;
        let bit = self.bit;
        let c = self.read_byte();
        self.readcount = readcount;
        self.bit = bit;
        c
    }

    /// `MSG_ReadShort`.
    pub fn read_short(&mut self) -> i32 {
        let c = i32::from(low_i16(self.read_bits_valid(16)));
        if self.readcount > self.cursize {
            return -1;
        }
        c
    }

    /// `MSG_ReadLong`.
    pub fn read_long(&mut self) -> i32 {
        let c = self.read_bits_valid(32);
        if self.readcount > self.cursize {
            return -1;
        }
        c
    }

    /// `MSG_ReadFloat`.
    pub fn read_float(&mut self) -> f32 {
        let bits = self.read_bits_valid(32).cast_unsigned();
        if self.readcount > self.cursize {
            return -1.0;
        }
        f32::from_bits(bits)
    }

    fn read_string_limited(&mut self, max_len: usize, stop: StringStop) -> String {
        let mut string = String::new();
        let mut l = 0_usize;
        loop {
            let c = self.read_byte();
            if c == -1 || c == 0 || (stop == StringStop::Newline && c == i32::from(b'\n')) {
                break;
            }
            let c = if c == i32::from(b'%') || c > 127 {
                i32::from(b'.')
            } else {
                c
            };
            if l >= max_len - 1 {
                break;
            }
            if let Ok(byte) = u8::try_from(c) {
                string.push(char::from(byte));
            }
            l += 1;
        }
        string
    }

    /// `MSG_ReadString`.
    #[must_use]
    pub fn read_string(&mut self) -> String {
        self.read_string_limited(MAX_STRING_CHARS, StringStop::Nul)
    }

    /// `MSG_ReadBigString`.
    #[must_use]
    pub fn read_big_string(&mut self) -> String {
        self.read_string_limited(BIG_INFO_STRING, StringStop::Nul)
    }

    /// `MSG_ReadStringLine`.
    #[must_use]
    pub fn read_string_line(&mut self) -> String {
        self.read_string_limited(MAX_STRING_CHARS, StringStop::Newline)
    }

    /// `MSG_ReadAngle16`.
    #[must_use]
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "C macro SHORT2ANGLE computes in double and returns float"
    )]
    pub fn read_angle16(&mut self) -> f32 {
        let short = self.read_short();
        (f64::from(short) * (360.0_f64 / 65536.0_f64)) as f32
    }

    /// `MSG_ReadData`.
    pub fn read_data(&mut self, out: &mut [u8]) {
        for slot in out {
            *slot = low_byte(self.read_byte());
        }
    }

    /// `MSG_WriteDeltaKey`.
    pub fn write_delta_key(&mut self, key: i32, old_v: i32, new_v: i32, bits: i32) {
        if old_v == new_v {
            self.write_bits_valid(0, 1);
            return;
        }
        self.write_bits_valid(1, 1);
        self.write_bits_valid(new_v ^ key, bits);
    }

    /// `MSG_ReadDeltaKey`.
    pub fn read_delta_key(&mut self, key: i32, old_v: i32, bits: i32) -> i32 {
        if self.read_bits_valid(1) != 0 {
            let mask = KBITMASK
                .get(usize::try_from(bits - 1).unwrap_or(0))
                .copied()
                .unwrap_or(0);
            self.read_bits_valid(bits) ^ (key & mask.cast_signed())
        } else {
            old_v
        }
    }

    /// `MSG_WriteAngle`.
    pub fn write_angle(&mut self, f: f32) {
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "C MSG_WriteAngle truncates f*256/360 to int before masking"
        )]
        let angle = ((f * 256.0_f32 / 360.0_f32) as i32) & 255;
        self.write_byte(angle);
    }

    /// `MSG_WriteDeltaKeyFloat`.
    #[expect(
        clippy::float_cmp,
        reason = "C MSG_WriteDeltaKeyFloat compares floats with =="
    )]
    pub fn write_delta_key_float(&mut self, key: i32, old_v: f32, new_v: f32) {
        if old_v == new_v {
            self.write_bits_valid(0, 1);
            return;
        }
        let bits = i32::from_ne_bytes(new_v.to_bits().to_ne_bytes());
        self.write_bits_valid(1, 1);
        self.write_bits_valid(bits ^ key, 32);
    }

    /// `MSG_ReadDeltaKeyFloat`.
    pub fn read_delta_key_float(&mut self, key: i32, old_v: f32) -> f32 {
        if self.read_bits_valid(1) != 0 {
            let bits = self.read_bits_valid(32) ^ key;
            f32::from_ne_bytes(bits.to_ne_bytes())
        } else {
            old_v
        }
    }

    /// `MSG_WriteDeltaUsercmdKey`.
    pub fn write_delta_usercmd_key(&mut self, key: i32, from: &UserCmd, to: &UserCmd) {
        let delta_time = to.server_time.wrapping_sub(from.server_time);
        if delta_time < 256 {
            self.write_bits_valid(1, 1);
            self.write_bits_valid(delta_time, 8);
        } else {
            self.write_bits_valid(0, 1);
            self.write_bits_valid(to.server_time, 32);
        }
        if from.angles == to.angles
            && from.forward_move == to.forward_move
            && from.right_move == to.right_move
            && from.up_move == to.up_move
            && from.buttons == to.buttons
            && from.weapon == to.weapon
        {
            self.write_bits_valid(0, 1);
            return;
        }
        let key = key ^ to.server_time;
        self.write_bits_valid(1, 1);
        self.write_delta_key(key, from.angles[0], to.angles[0], 16);
        self.write_delta_key(key, from.angles[1], to.angles[1], 16);
        self.write_delta_key(key, from.angles[2], to.angles[2], 16);
        self.write_delta_key(
            key,
            i32::from(from.forward_move),
            i32::from(to.forward_move),
            8,
        );
        self.write_delta_key(key, i32::from(from.right_move), i32::from(to.right_move), 8);
        self.write_delta_key(key, i32::from(from.up_move), i32::from(to.up_move), 8);
        self.write_delta_key(key, from.buttons, to.buttons, 16);
        self.write_delta_key(key, i32::from(from.weapon), i32::from(to.weapon), 8);
    }

    /// `MSG_ReadDeltaUsercmdKey`.
    pub fn read_delta_usercmd_key(&mut self, key: i32, from: &UserCmd, to: &mut UserCmd) {
        if self.read_bits_valid(1) != 0 {
            to.server_time = from.server_time.wrapping_add(self.read_bits_valid(8));
        } else {
            to.server_time = self.read_bits_valid(32);
        }
        if self.read_bits_valid(1) != 0 {
            let key = key ^ to.server_time;
            to.angles[0] = self.read_delta_key(key, from.angles[0], 16);
            to.angles[1] = self.read_delta_key(key, from.angles[1], 16);
            to.angles[2] = self.read_delta_key(key, from.angles[2], 16);

            let forward = low_i8(self.read_delta_key(key, i32::from(from.forward_move), 8));
            to.forward_move = if forward == i8::MIN {
                i8::MIN + 1
            } else {
                forward
            };
            let right = low_i8(self.read_delta_key(key, i32::from(from.right_move), 8));
            to.right_move = if right == i8::MIN { i8::MIN + 1 } else { right };
            let up = low_i8(self.read_delta_key(key, i32::from(from.up_move), 8));
            to.up_move = if up == i8::MIN { i8::MIN + 1 } else { up };

            to.buttons = self.read_delta_key(key, from.buttons, 16);
            to.weapon = low_byte(self.read_delta_key(key, i32::from(from.weapon), 8));
        } else {
            to.angles = from.angles;
            to.forward_move = from.forward_move;
            to.right_move = from.right_move;
            to.up_move = from.up_move;
            to.buttons = from.buttons;
            to.weapon = from.weapon;
        }
    }
}

fn low_u16(value: i32) -> u16 {
    u16::try_from(value & 0xffff).unwrap_or(0)
}

fn low_byte(value: i32) -> u8 {
    u8::try_from(value & 0xff).unwrap_or(0)
}

fn low_i8(value: i32) -> i8 {
    i8::from_ne_bytes([low_byte(value)])
}

fn low_i16(value: i32) -> i16 {
    i16::from_ne_bytes(low_u16(value).to_ne_bytes())
}

/// `MSG_HashKey`: stable hash of a string as modified by legacy MSG IO.
#[must_use]
pub fn hash_key(string: &[u8], maxlen: i32) -> i32 {
    let mut hash = 0_i32;
    let limit = maxlen.max(0);
    let mut i = 0_i32;
    while i < limit {
        let idx = usize::try_from(i).unwrap_or(usize::MAX);
        let Some(&byte) = string.get(idx) else {
            break;
        };
        if byte == 0 {
            break;
        }
        let factor = 119_i32.wrapping_add(i);
        let term = if byte & 0x80 != 0 || byte == b'%' {
            i32::from(b'.').wrapping_mul(factor)
        } else {
            i32::from(byte).wrapping_mul(factor)
        };
        hash = hash.wrapping_add(term);
        i += 1;
    }
    hash ^ (hash >> 10) ^ (hash >> 20)
}
