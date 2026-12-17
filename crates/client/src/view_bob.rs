//! First-person weapon bob and fire-kick helpers for the thin client.

/// Returns `[x_units, y_units, roll_degrees]` view bob for a movement amount.
/// `time_s` is seconds, `speed_frac` is clamped to `0.0..=1.0`.
pub(crate) fn weapon_bob(time_s: f32, speed_frac: f32) -> [f32; 3] {
    let amp = speed_frac.clamp(0.0, 1.0);
    if amp <= 0.0 {
        return [0.0, 0.0, 0.0];
    }
    let x = (time_s * 6.0).sin() * 2.0 * amp;
    let y = (time_s * 12.0).cos() * 1.2 * amp;
    let roll = (time_s * 6.0).sin() * 1.5 * amp;
    [x, y, roll]
}

/// Returns a `0.0..=1.0` fire-kick intensity decaying linearly over 0.18 s.
pub(crate) fn fire_kick(fire_age_s: f32) -> f32 {
    if fire_age_s < 0.0 || fire_age_s >= 0.18 {
        return 0.0;
    }
    let value = 1.0 - fire_age_s / 0.18;
    value.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_movement_has_no_bob() {
        assert_eq!(weapon_bob(1.25, 0.0), [0.0, 0.0, 0.0]);
        assert_eq!(weapon_bob(1.25, -1.0), [0.0, 0.0, 0.0]);
    }

    #[test]
    fn bob_is_bounded_and_works() {
        let a = weapon_bob(0.25, 1.0);
        assert!(a[0].abs() <= 2.0 + 1e-4);
        assert!(a[1].abs() <= 1.2 + 1e-4);
        assert!(a[2].abs() <= 1.5 + 1e-4);
        let b = weapon_bob(0.25, 0.5);
        assert!((a[0] - 2.0 * b[0]).abs() < 1e-4);
        assert!((a[1] - 2.0 * b[1]).abs() < 1e-4);
        assert!((a[2] - 2.0 * b[2]).abs() < 1e-4);
    }

    #[test]
    fn fire_kick_decays_and_clamps() {
        assert_eq!(fire_kick(-0.01), 0.0);
        assert_eq!(fire_kick(0.18), 0.0);
        assert_eq!(fire_kick(1.0), 0.0);
        assert!((fire_kick(0.0) - 1.0).abs() < 1e-6);
        assert!((fire_kick(0.09) - 0.5).abs() < 1e-5);
        assert!(fire_kick(0.05) > fire_kick(0.10));
    }
}
