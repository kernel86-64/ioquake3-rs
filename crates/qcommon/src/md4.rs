//! Port of `code/qcommon/md4.c`.

const INITIAL_STATE: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];

#[derive(Clone, Copy, Debug)]
struct Md4State {
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    total_n: u32,
}

impl Md4State {
    const fn new() -> Self {
        Self {
            a: INITIAL_STATE[0],
            b: INITIAL_STATE[1],
            c: INITIAL_STATE[2],
            d: INITIAL_STATE[3],
            total_n: 0,
        }
    }

    #[expect(
        clippy::many_single_char_names,
        reason = "MD4 state words mirror the C source and RFC notation"
    )]
    fn process_block(&mut self, block: &[u8; 64]) {
        let mut x = [0_u32; 16];
        for (j, word) in x.iter_mut().enumerate() {
            let i = j * 4;
            *word = u32::from_le_bytes([block[i], block[i + 1], block[i + 2], block[i + 3]]);
        }

        let mut a = self.a;
        let mut b = self.b;
        let mut c = self.c;
        let mut d = self.d;
        let aa = a;
        let bb = b;
        let cc = c;
        let dd = d;

        round1(&mut a, b, c, d, x[0], 3);
        round1(&mut d, a, b, c, x[1], 7);
        round1(&mut c, d, a, b, x[2], 11);
        round1(&mut b, c, d, a, x[3], 19);
        round1(&mut a, b, c, d, x[4], 3);
        round1(&mut d, a, b, c, x[5], 7);
        round1(&mut c, d, a, b, x[6], 11);
        round1(&mut b, c, d, a, x[7], 19);
        round1(&mut a, b, c, d, x[8], 3);
        round1(&mut d, a, b, c, x[9], 7);
        round1(&mut c, d, a, b, x[10], 11);
        round1(&mut b, c, d, a, x[11], 19);
        round1(&mut a, b, c, d, x[12], 3);
        round1(&mut d, a, b, c, x[13], 7);
        round1(&mut c, d, a, b, x[14], 11);
        round1(&mut b, c, d, a, x[15], 19);

        round2(&mut a, b, c, d, x[0], 3);
        round2(&mut d, a, b, c, x[4], 5);
        round2(&mut c, d, a, b, x[8], 9);
        round2(&mut b, c, d, a, x[12], 13);
        round2(&mut a, b, c, d, x[1], 3);
        round2(&mut d, a, b, c, x[5], 5);
        round2(&mut c, d, a, b, x[9], 9);
        round2(&mut b, c, d, a, x[13], 13);
        round2(&mut a, b, c, d, x[2], 3);
        round2(&mut d, a, b, c, x[6], 5);
        round2(&mut c, d, a, b, x[10], 9);
        round2(&mut b, c, d, a, x[14], 13);
        round2(&mut a, b, c, d, x[3], 3);
        round2(&mut d, a, b, c, x[7], 5);
        round2(&mut c, d, a, b, x[11], 9);
        round2(&mut b, c, d, a, x[15], 13);

        round3(&mut a, b, c, d, x[0], 3);
        round3(&mut d, a, b, c, x[8], 9);
        round3(&mut c, d, a, b, x[4], 11);
        round3(&mut b, c, d, a, x[12], 15);
        round3(&mut a, b, c, d, x[2], 3);
        round3(&mut d, a, b, c, x[10], 9);
        round3(&mut c, d, a, b, x[6], 11);
        round3(&mut b, c, d, a, x[14], 15);
        round3(&mut a, b, c, d, x[1], 3);
        round3(&mut d, a, b, c, x[9], 9);
        round3(&mut c, d, a, b, x[5], 11);
        round3(&mut b, c, d, a, x[13], 15);
        round3(&mut a, b, c, d, x[3], 3);
        round3(&mut d, a, b, c, x[11], 9);
        round3(&mut c, d, a, b, x[7], 11);
        round3(&mut b, c, d, a, x[15], 15);

        self.a = a.wrapping_add(aa);
        self.b = b.wrapping_add(bb);
        self.c = c.wrapping_add(cc);
        self.d = d.wrapping_add(dd);
    }

    fn tail(&mut self, input: &[u8]) {
        let n = input.len();
        let mut buf = [0_u8; 128];
        self.total_n = self
            .total_n
            .wrapping_add(u32::try_from(n).unwrap_or(u32::MAX));
        let b = self.total_n.wrapping_mul(8);

        if n > 0 {
            buf[..n].copy_from_slice(input);
        }
        buf[n] = 0x80;

        if n <= 55 {
            buf[56..60].copy_from_slice(&b.to_le_bytes());
            let block: [u8; 64] = match buf[..64].try_into() {
                Ok(block) => block,
                Err(_) => return,
            };
            self.process_block(&block);
        } else {
            buf[120..124].copy_from_slice(&b.to_le_bytes());
            let first: [u8; 64] = match buf[..64].try_into() {
                Ok(block) => block,
                Err(_) => return,
            };
            self.process_block(&first);
            let second: [u8; 64] = match buf[64..128].try_into() {
                Ok(block) => block,
                Err(_) => return,
            };
            self.process_block(&second);
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        // Quirk preserved from C: `if (n == 0) mdfour_tail(in, 0);` followed
        // by the final `mdfour_tail(in, n);` processes the padding twice for
        // a zero-length update.
        if input.is_empty() {
            self.tail(&[]);
        }

        while input.len() >= 64 {
            let block: [u8; 64] = match input[..64].try_into() {
                Ok(block) => block,
                Err(_) => return,
            };
            self.process_block(&block);
            input = &input[64..];
            self.total_n = self.total_n.wrapping_add(64);
        }

        self.tail(input);
    }

    const fn result_words(&self) -> [u32; 4] {
        [self.a, self.b, self.c, self.d]
    }
}

fn f(x: u32, y: u32, z: u32) -> u32 {
    (x & y) | (!x & z)
}

fn g(x: u32, y: u32, z: u32) -> u32 {
    (x & y) | (x & z) | (y & z)
}

fn h(x: u32, y: u32, z: u32) -> u32 {
    x ^ y ^ z
}

#[expect(
    clippy::many_single_char_names,
    reason = "MD4 round arguments mirror the C source and RFC notation"
)]
fn round1(a: &mut u32, b: u32, c: u32, d: u32, x: u32, s: u32) {
    *a = a.wrapping_add(f(b, c, d)).wrapping_add(x).rotate_left(s);
}

#[expect(
    clippy::many_single_char_names,
    reason = "MD4 round arguments mirror the C source and RFC notation"
)]
fn round2(a: &mut u32, b: u32, c: u32, d: u32, x: u32, s: u32) {
    *a = a
        .wrapping_add(g(b, c, d))
        .wrapping_add(x)
        .wrapping_add(0x5a82_7999)
        .rotate_left(s);
}

#[expect(
    clippy::many_single_char_names,
    reason = "MD4 round arguments mirror the C source and RFC notation"
)]
fn round3(a: &mut u32, b: u32, c: u32, d: u32, x: u32, s: u32) {
    *a = a
        .wrapping_add(h(b, c, d))
        .wrapping_add(x)
        .wrapping_add(0x6ed9_eba1)
        .rotate_left(s);
}

fn md4_digest_internal(buffer: &[u8]) -> [u32; 4] {
    let mut state = Md4State::new();
    state.update(buffer);
    state.result_words()
}

/// Compute the MD4 digest, returned as little-endian byte words matching
/// `mdfour()`'s output.
#[must_use]
pub fn md4_digest(buffer: &[u8]) -> [u8; 16] {
    let words = md4_digest_internal(buffer);
    let mut out = [0_u8; 16];
    for (i, word) in words.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// Port of `Com_BlockChecksum`: XOR-reduce the four little-endian digest words.
#[must_use]
pub fn block_checksum(buffer: &[u8]) -> u32 {
    let words = md4_digest_internal(buffer);
    words[0] ^ words[1] ^ words[2] ^ words[3]
}
