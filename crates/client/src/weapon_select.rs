//! Weapon loadout slot selection helpers for the thin client.

pub(crate) const WEAPON_SLOT_COUNT: usize = 9;
pub(crate) const DEFAULT_WEAPON_SLOT: usize = 7;

const WEAPON_PATHS: [&str; WEAPON_SLOT_COUNT] = [
    "models/weapons2/gauntlet/gauntlet.md3",
    "models/weapons2/machinegun/machinegun.md3",
    "models/weapons2/shotgun/shotgun.md3",
    "models/weapons2/grenadel/grenadel.md3",
    "models/weapons2/rocketl/rocketl.md3",
    "models/weapons2/railgun/railgun.md3",
    "models/weapons2/lightning/lightning.md3",
    "models/weapons2/plasma/plasma.md3",
    "models/weapons2/bfg/bfg.md3",
];

/// Map an SDL keycode symbol for digit keys '1'..'9' to a weapon slot 0..8.
pub(crate) fn slot_for_sym(sym: i32) -> Option<usize> {
    match sym {
        49..=57 => usize::try_from(sym - 49).ok(),
        _ => None,
    }
}

/// MD3 model path for a weapon slot; out-of-range slots fall back to plasma.
pub(crate) fn model_for_slot(slot: usize) -> &'static str {
    WEAPON_PATHS
        .get(slot)
        .copied()
        .unwrap_or("models/weapons2/plasma/plasma.md3")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_keycodes_map_to_slots() {
        assert_eq!(slot_for_sym(49), Some(0));
        assert_eq!(slot_for_sym(57), Some(8));
        assert_eq!(slot_for_sym(48), None);
        assert_eq!(slot_for_sym(58), None);
        assert_eq!(slot_for_sym(0), None);
    }

    #[test]
    fn slots_map_to_weapon_models() {
        assert_eq!(model_for_slot(0), "models/weapons2/gauntlet/gauntlet.md3");
        assert_eq!(
            model_for_slot(DEFAULT_WEAPON_SLOT),
            "models/weapons2/plasma/plasma.md3"
        );
        assert_eq!(model_for_slot(4), "models/weapons2/rocketl/rocketl.md3");
        assert_eq!(model_for_slot(99), "models/weapons2/plasma/plasma.md3");
        assert_eq!(WEAPON_PATHS.len(), WEAPON_SLOT_COUNT);
    }
}
