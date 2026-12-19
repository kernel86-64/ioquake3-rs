//! Weapon loadout slot selection helpers for the thin client.

pub(crate) const WEAPON_SLOT_COUNT: usize = 9;
pub(crate) const DEFAULT_WEAPON_SLOT: usize = 1;

/// Fallback first-person hand tag-carrier MD3 when a weapon's own `*_hand.md3`
/// is missing (`CG_RegisterWeapon` in `code/cgame/cg_weapons.c`).
pub(crate) const FALLBACK_HAND_MODEL: &str = "models/weapons2/shotgun/shotgun_hand.md3";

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

const HAND_PATHS: [&str; WEAPON_SLOT_COUNT] = [
    "models/weapons2/gauntlet/gauntlet_hand.md3",
    "models/weapons2/machinegun/machinegun_hand.md3",
    "models/weapons2/shotgun/shotgun_hand.md3",
    "models/weapons2/grenadel/grenadel_hand.md3",
    "models/weapons2/rocketl/rocketl_hand.md3",
    "models/weapons2/railgun/railgun_hand.md3",
    "models/weapons2/lightning/lightning_hand.md3",
    "models/weapons2/plasma/plasma_hand.md3",
    "models/weapons2/bfg/bfg_hand.md3",
];

const BARREL_PATHS: [&str; WEAPON_SLOT_COUNT] = [
    "models/weapons2/gauntlet/gauntlet_barrel.md3",
    "models/weapons2/machinegun/machinegun_barrel.md3",
    "models/weapons2/shotgun/shotgun_barrel.md3",
    "models/weapons2/grenadel/grenadel_barrel.md3",
    "models/weapons2/rocketl/rocketl_barrel.md3",
    "models/weapons2/railgun/railgun_barrel.md3",
    "models/weapons2/lightning/lightning_barrel.md3",
    "models/weapons2/plasma/plasma_barrel.md3",
    "models/weapons2/bfg/bfg_barrel.md3",
];

/// Map an SDL keycode symbol for digit keys '1'..'9' to a weapon slot 0..8.
pub(crate) fn slot_for_sym(sym: i32) -> Option<usize> {
    match sym {
        49..=57 => usize::try_from(sym - 49).ok(),
        _ => None,
    }
}

/// MD3 model path for a weapon slot; out-of-range slots fall back to machinegun.
pub(crate) fn model_for_slot(slot: usize) -> &'static str {
    WEAPON_PATHS
        .get(slot)
        .copied()
        .unwrap_or(WEAPON_PATHS[DEFAULT_WEAPON_SLOT])
}

/// First-person `*_hand.md3` tag-carrier path for a weapon slot (`CG_RegisterWeapon`).
pub(crate) fn hand_model_for_slot(slot: usize) -> &'static str {
    HAND_PATHS
        .get(slot)
        .copied()
        .unwrap_or(HAND_PATHS[DEFAULT_WEAPON_SLOT])
}

/// Optional spinning `*_barrel.md3` path for a weapon slot (`CG_RegisterWeapon`).
///
/// Matches C `CG_RegisterWeapon` which queries `<stem>_barrel.md3` for every weapon;
/// the renderer returns [`ioq3_renderer::QHandle::INVALID`] for weapons without a barrel mesh.
pub(crate) fn barrel_model_for_slot(slot: usize) -> &'static str {
    BARREL_PATHS
        .get(slot)
        .copied()
        .unwrap_or(BARREL_PATHS[DEFAULT_WEAPON_SLOT])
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
            "models/weapons2/machinegun/machinegun.md3"
        );
        assert_eq!(model_for_slot(4), "models/weapons2/rocketl/rocketl.md3");
        assert_eq!(
            model_for_slot(99),
            "models/weapons2/machinegun/machinegun.md3"
        );
        assert_eq!(WEAPON_PATHS.len(), WEAPON_SLOT_COUNT);
    }
}
