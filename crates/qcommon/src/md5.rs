//! Port of the MD5 implementation in `code/qcommon/md5.c`.

const S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const K: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

/// Streaming MD5 context matching `MD5_CTX`.
#[derive(Clone, Debug)]
pub struct Md5 {
    state: [u32; 4],
    count: u64,
    buffer: [u8; 64],
    buffer_len: usize,
}

impl Default for Md5 {
    fn default() -> Self {
        Self::new()
    }
}

impl Md5 {
    /// Create a new MD5 context.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            count: 0,
            buffer: [0_u8; 64],
            buffer_len: 0,
        }
    }

    /// Feed bytes into the digest.
    pub fn update(&mut self, mut data: &[u8]) {
        self.count = self
            .count
            .wrapping_add(u64::try_from(data.len()).unwrap_or(u64::MAX));

        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.transform(&block);
                self.buffer_len = 0;
            }
        }

        while data.len() >= 64 {
            let block: [u8; 64] = match data[..64].try_into() {
                Ok(block) => block,
                Err(_) => return,
            };
            self.transform(&block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    /// Finalize and return the 16-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 16] {
        let bit_len = self.count.wrapping_mul(8);
        let mut padding = [0_u8; 72];
        padding[0] = 0x80;

        let pad_len = if self.buffer_len < 56 {
            56 - self.buffer_len
        } else {
            120 - self.buffer_len
        };
        let mut message = [0_u8; 128];
        message[..self.buffer_len].copy_from_slice(&self.buffer[..self.buffer_len]);
        message[self.buffer_len..self.buffer_len + pad_len].copy_from_slice(&padding[..pad_len]);
        let len_pos = self.buffer_len + pad_len;
        message[len_pos..len_pos + 8].copy_from_slice(&bit_len.to_le_bytes());

        let total = len_pos + 8;
        if total == 64 {
            let block: [u8; 64] = match message[..64].try_into() {
                Ok(block) => block,
                Err(_) => return [0_u8; 16],
            };
            self.transform(&block);
        } else {
            let first: [u8; 64] = match message[..64].try_into() {
                Ok(block) => block,
                Err(_) => return [0_u8; 16],
            };
            self.transform(&first);
            let second: [u8; 64] = match message[64..128].try_into() {
                Ok(block) => block,
                Err(_) => return [0_u8; 16],
            };
            self.transform(&second);
        }

        let mut out = [0_u8; 16];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    #[expect(
        clippy::many_single_char_names,
        reason = "MD5 state words mirror the C source and RFC notation"
    )]
    fn transform(&mut self, block: &[u8; 64]) {
        let mut m = [0_u32; 16];
        for (j, word) in m.iter_mut().enumerate() {
            let i = j * 4;
            *word = u32::from_le_bytes([block[i], block[i + 1], block[i + 2], block[i + 3]]);
        }

        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];

        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let temp = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(temp.rotate_left(S[i]));
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
    }
}

/// Compute the MD5 digest of a byte slice.
#[must_use]
pub fn md5(data: &[u8]) -> [u8; 16] {
    let mut ctx = Md5::new();
    ctx.update(data);
    ctx.finalize()
}

/// Port of `Com_MD5File`: MD5 of up to `length` bytes of a file (all bytes
/// when `length == 0`), optionally prefixed, formatted as uppercase hex.
///
/// # Errors
///
/// Returns I/O errors when the file cannot be opened/read. A zero-length file
/// returns an empty string, matching the C function.
pub fn md5_file(path: &std::path::Path, length: usize, prefix: &[u8]) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let filelen = usize::try_from(file.metadata()?.len()).unwrap_or(usize::MAX);
    if filelen < 1 {
        return Ok(String::new());
    }
    let mut length = length;
    if filelen < length || length == 0 {
        length = filelen;
    }
    let mut ctx = Md5::new();
    if !prefix.is_empty() && prefix[0] != 0 {
        ctx.update(prefix);
    }
    let mut remaining = length;
    let mut buffer = [0_u8; 2048];
    while remaining > 0 {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let take = read.min(remaining);
        ctx.update(&buffer[..take]);
        remaining -= take;
        if read < buffer.len() {
            break;
        }
    }
    let digest = ctx.finalize();
    let mut out = String::with_capacity(32);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02X}");
    }
    Ok(out)
}
