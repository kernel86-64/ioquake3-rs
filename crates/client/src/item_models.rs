//! Mapping from Quake III item entity classnames to their pickup MD3 models
//! (mirrors `bg_itemlist` in `code/game/bg_misc.c`).

/// Return the MD3 model path for a Quake III item classname.
#[must_use]
pub(crate) fn model_for_classname(classname: &str) -> Option<&'static str> {
    match classname {
        "item_armor_shard" => Some("models/powerups/armor/shard.md3"),
        "item_armor_combat" => Some("models/powerups/armor/armor_yel.md3"),
        "item_armor_body" => Some("models/powerups/armor/armor_red.md3"),
        "item_health_small" => Some("models/powerups/health/small_cross.md3"),
        "item_health" => Some("models/powerups/health/medium_cross.md3"),
        "item_health_large" => Some("models/powerups/health/large_cross.md3"),
        "item_health_mega" => Some("models/powerups/health/mega_cross.md3"),
        "weapon_gauntlet" => Some("models/weapons2/gauntlet/gauntlet.md3"),
        "weapon_shotgun" => Some("models/weapons2/shotgun/shotgun.md3"),
        "weapon_machinegun" => Some("models/weapons2/machinegun/machinegun.md3"),
        "weapon_grenadelauncher" => Some("models/weapons2/grenadel/grenadel.md3"),
        "weapon_rocketlauncher" => Some("models/weapons2/rocketl/rocketl.md3"),
        "weapon_lightning" => Some("models/weapons2/lightning/lightning.md3"),
        "weapon_railgun" => Some("models/weapons2/railgun/railgun.md3"),
        "weapon_plasmagun" => Some("models/weapons2/plasma/plasma.md3"),
        "weapon_bfg" => Some("models/weapons2/bfg/bfg.md3"),
        "weapon_grapple" => Some("models/weapons2/grapple/grapple.md3"),
        "ammo_shells" => Some("models/powerups/ammo/shotgunam.md3"),
        "ammo_bullets" => Some("models/powerups/ammo/machinegunam.md3"),
        "ammo_grenades" => Some("models/powerups/ammo/grenadeam.md3"),
        "ammo_cells" => Some("models/powerups/ammo/plasmaam.md3"),
        "ammo_lightning" => Some("models/powerups/ammo/lightningam.md3"),
        "ammo_rockets" => Some("models/powerups/ammo/rocketam.md3"),
        "ammo_slugs" => Some("models/powerups/ammo/railgunam.md3"),
        "ammo_bfg" => Some("models/powerups/ammo/bfgam.md3"),
        _ => None,
    }
}

/// Return the optional attached barrel MD3 model path for a weapon pickup classname
/// (`CG_Item` in `code/cgame/cg_ents.c`).
#[must_use]
pub(crate) fn barrel_model_for_classname(classname: &str) -> Option<&'static str> {
    match classname {
        "weapon_gauntlet" => Some("models/weapons2/gauntlet/gauntlet_barrel.md3"),
        "weapon_machinegun" => Some("models/weapons2/machinegun/machinegun_barrel.md3"),
        "weapon_bfg" => Some("models/weapons2/bfg/bfg_barrel.md3"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

    use super::*;

    #[test]
    fn mapped_item_models_exist_in_assets() {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping item model asset test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        for classname in [
            "item_armor_shard",
            "item_armor_combat",
            "item_armor_body",
            "item_health_small",
            "item_health",
            "item_health_large",
            "item_health_mega",
            "weapon_gauntlet",
            "weapon_shotgun",
            "weapon_machinegun",
            "weapon_grenadelauncher",
            "weapon_rocketlauncher",
            "weapon_lightning",
            "weapon_railgun",
            "weapon_plasmagun",
            "weapon_bfg",
            "weapon_grapple",
            "ammo_shells",
            "ammo_bullets",
            "ammo_grenades",
            "ammo_cells",
            "ammo_lightning",
            "ammo_rockets",
            "ammo_slugs",
            "ammo_bfg",
        ] {
            let path = model_for_classname(classname).expect("mapped model path");
            let bytes = paks
                .read_file(path)
                .expect("read model file")
                .unwrap_or_else(|| panic!("missing item model {path}"));
            assert!(bytes.len() >= 108, "short MD3 header for {path}");
        }
    }

    #[test]
    fn known_item_classes_have_models() {
        assert_eq!(
            model_for_classname("item_health"),
            Some("models/powerups/health/medium_cross.md3")
        );
        assert_eq!(
            model_for_classname("weapon_plasmagun"),
            Some("models/weapons2/plasma/plasma.md3")
        );
        assert_eq!(
            model_for_classname("ammo_bullets"),
            Some("models/powerups/ammo/machinegunam.md3")
        );
        assert_eq!(model_for_classname("info_player_deathmatch"), None);
        assert_eq!(model_for_classname("misc_model"), None);
    }
}
