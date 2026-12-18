//! 4D Perlin-style value noise ported from `code/renderercommon/tr_noise.c`.

use ioq3_qcommon::q_math::q_rand;

const NOISE_SIZE: usize = 256;
const NOISE_MASK: usize = NOISE_SIZE - 1;

/// Lookup tables for `R_NoiseGet4f`.
#[derive(Clone, Debug, PartialEq)]
pub struct NoiseTable {
    table: [f32; NOISE_SIZE],
    perm: [u8; NOISE_SIZE],
}

impl Default for NoiseTable {
    fn default() -> Self {
        Self::new(0)
    }
}

impl NoiseTable {
    /// Initialize noise table deterministically using `ioq3_qcommon::q_math::q_rand` (`R_NoiseInit`).
    #[must_use]
    pub fn new(seed: i32) -> Self {
        let mut s = seed;
        let mut table = [0.0_f32; NOISE_SIZE];
        let mut perm = [0_u8; NOISE_SIZE];
        for i in 0..NOISE_SIZE {
            let r1 = q_rand(&mut s);
            let unit1 = f32::from(u16::try_from(r1 & 0x7fff).unwrap_or(0)) / 32767.0;
            table[i] = unit1 * 2.0 - 1.0;

            let r2 = q_rand(&mut s);
            let scaled = (r2 & 0x7fff) * 255 / 32767;
            perm[i] = u8::try_from(scaled).unwrap_or(0);
        }
        Self { table, perm }
    }

    /// Construct from explicit C tables (for differential parity testing).
    #[must_use]
    pub const fn from_tables(table: [f32; NOISE_SIZE], perm: [u8; NOISE_SIZE]) -> Self {
        Self { table, perm }
    }

    fn val(&self, a: i32) -> usize {
        let idx = usize::try_from(a & i32::try_from(NOISE_MASK).unwrap_or(255)).unwrap_or(0);
        usize::from(self.perm[idx])
    }

    fn get_noise_value(&self, x: i32, y: i32, z: i32, t: i32) -> f32 {
        let t_idx = self.val(t);
        let z_idx = self.val(z + i32::try_from(t_idx).unwrap_or(0));
        let y_idx = self.val(y + i32::try_from(z_idx).unwrap_or(0));
        let x_idx = self.val(x + i32::try_from(y_idx).unwrap_or(0));
        self.table[x_idx]
    }

    /// Sample 4D interpolated noise in `[-1.0, 1.0]` (`R_NoiseGet4f`).
    #[must_use]
    pub fn noise_get_4f(&self, x: f32, y: f32, z: f32, t: f64) -> f32 {
        let x_floor = f64::from(x).floor();
        let y_floor = f64::from(y).floor();
        let z_floor = f64::from(z).floor();
        let t_floor = t.floor();

        let ix = floor_to_i32(x_floor);
        let iy = floor_to_i32(y_floor);
        let iz = floor_to_i32(z_floor);
        let it = floor_to_i32(t_floor);

        let fx = x - f32_from_f64_lossy(x_floor);
        let fy = y - f32_from_f64_lossy(y_floor);
        let fz = z - f32_from_f64_lossy(z_floor);
        let ft = f32_from_f64_lossy(t - t_floor);

        let mut value = [0.0_f32; 2];
        for (i, slot) in value.iter_mut().enumerate() {
            let dt = it.wrapping_add(i32::try_from(i).unwrap_or(0));
            let front = [
                self.get_noise_value(ix, iy, iz, dt),
                self.get_noise_value(ix.wrapping_add(1), iy, iz, dt),
                self.get_noise_value(ix, iy.wrapping_add(1), iz, dt),
                self.get_noise_value(ix.wrapping_add(1), iy.wrapping_add(1), iz, dt),
            ];
            let back = [
                self.get_noise_value(ix, iy, iz.wrapping_add(1), dt),
                self.get_noise_value(ix.wrapping_add(1), iy, iz.wrapping_add(1), dt),
                self.get_noise_value(ix, iy.wrapping_add(1), iz.wrapping_add(1), dt),
                self.get_noise_value(
                    ix.wrapping_add(1),
                    iy.wrapping_add(1),
                    iz.wrapping_add(1),
                    dt,
                ),
            ];
            let fvalue = lerp(
                lerp(front[0], front[1], fx),
                lerp(front[2], front[3], fx),
                fy,
            );
            let bvalue = lerp(lerp(back[0], back[1], fx), lerp(back[2], back[3], fx), fy);
            *slot = lerp(fvalue, bvalue, fz);
        }

        lerp(value[0], value[1], ft)
    }
}

fn lerp(a: f32, b: f32, frac: f32) -> f32 {
    a + (b - a) * frac
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C (int)floor(x) conversion for finite noise coordinates"
)]
fn floor_to_i32(v: f64) -> i32 {
    v as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C float narrowing from double floor/time"
)]
fn f32_from_f64_lossy(v: f64) -> f32 {
    v as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_is_bounded_and_continuous() {
        let noise = NoiseTable::new(12345);
        for step in 0..50 {
            let x = f32::from(u8::try_from(step).unwrap_or(0)) * 0.17 - 3.0;
            let val = noise.noise_get_4f(x, 1.25, -0.5, f64::from(step) * 0.1);
            assert!(
                (-1.0001..=1.0001).contains(&val),
                "noise sample {val} out of range"
            );
        }
        let a = noise.noise_get_4f(2.0, 3.0, 4.0, 1.0);
        let b = noise.noise_get_4f(2.0001, 3.0, 4.0, 1.0);
        assert!(
            (a - b).abs() < 0.01,
            "expected smooth continuity: {a} vs {b}"
        );
    }
}
