//! MD3 packed normal decoding helper.

/// Decode an MD3 packed normal into a unit vector. High byte = latitude,
/// low byte = longitude, each covering 256 steps of a full turn.
pub(crate) fn decode_normal(packed: u16) -> [f32; 3] {
    use std::f32::consts::TAU;
    let lat = f32::from((packed >> 8) & 0xff) * (TAU / 256.0);
    let lng = f32::from(packed & 0xff) * (TAU / 256.0);
    [lat.cos() * lng.sin(), lat.sin() * lng.sin(), lng.cos()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: [f32; 3], b: [f32; 3]) {
        for (x, y) in a.into_iter().zip(b) {
            assert!((x - y).abs() < 1e-5, "{a:?} != {b:?}");
        }
    }

    #[test]
    fn decode_cardinal_directions() {
        approx(decode_normal(0x0000), [0.0, 0.0, 1.0]);
        approx(decode_normal(0x0080), [0.0, 0.0, -1.0]);
        approx(decode_normal(0x0040), [1.0, 0.0, 0.0]);
        approx(decode_normal(0x00c0), [-1.0, 0.0, 0.0]);
        approx(decode_normal(0x4000), [0.0, 0.0, 1.0]);
        approx(decode_normal(0x4080), [0.0, 0.0, -1.0]);
    }

    #[test]
    fn decode_is_unit_length() {
        for packed in [0x0000_u16, 0x1234, 0x4040, 0x8080, 0xffff, 0x7f01] {
            let n = decode_normal(packed);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "len {len} for {packed:#x}");
        }
    }
}
