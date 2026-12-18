//! Unit and integration tests for `g_weapon`, `g_missile`, and `g_combat`.

use std::path::Path;

use ioq3_game::bg_misc::{TR_GRAVITY, TR_LINEAR, TR_STATIONARY};
use ioq3_game::bg_pmove::{ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost};
use ioq3_game::bg_public::{
    CONTENTS_BODY, CONTENTS_SOLID, EF_BOUNCE, EF_BOUNCE_HALF, ET_GENERAL, ET_GRAPPLE, ET_MISSILE,
    MOD_BFG, MOD_BFG_SPLASH, MOD_GRAPPLE, MOD_GRENADE, MOD_GRENADE_SPLASH, MOD_PLASMA,
    MOD_PLASMA_SPLASH, MOD_ROCKET, MOD_ROCKET_SPLASH, WP_BFG, WP_GRAPPLING_HOOK,
    WP_GRENADE_LAUNCHER, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER,
};
use ioq3_game::g_combat::{
    ARMOR_PROTECTION, DAMAGE_NO_ARMOR, DAMAGE_NO_KNOCKBACK, DAMAGE_NO_PROTECTION, DAMAGE_RADIUS,
    DamageOutcome, can_damage, check_armor, compute_damage, radius_damage_points,
};
use ioq3_game::g_missile::{
    MISSILE_PRESTEP_TIME, MissileSpec, MissileStepOutcome, bounce_missile, fire_bfg, fire_grapple,
    fire_grenade, fire_plasma, fire_rocket, step_missile,
};
use ioq3_game::g_spawn::spawn_map_entities;
use ioq3_game::g_weapon::{
    BULLET_RANGE, ClipMapHost, DEFAULT_SHOTGUN_COUNT, DEFAULT_SHOTGUN_DAMAGE,
    DEFAULT_SHOTGUN_SPREAD, GAUNTLET_DAMAGE, GAUNTLET_DISTANCE, LIGHTNING_DAMAGE, LIGHTNING_RANGE,
    MACHINEGUN_DAMAGE, MACHINEGUN_SPREAD, MACHINEGUN_TEAM_DAMAGE, MAX_RAIL_HITS, RAILGUN_DAMAGE,
    RAILGUN_RANGE, SURF_NOIMPACT, bounce_projectile, calc_muzzle_point, lightning_trace_endpoint,
    machinegun_spread_end, railgun_trace_endpoints, shotgun_pattern, snap_vector_towards,
};
use ioq3_qcommon::cm_load::{CPlane, ClipMap};
use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{Vec3, angle_vectors, vector_length};

fn assert_approx(actual: f32, expected: f32, tol: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: expected {expected}, got {actual} (diff {})",
        (actual - expected).abs()
    );
}

fn assert_vec_approx(actual: [f32; 3], expected: [f32; 3], tol: f32, label: &str) {
    for axis in 0..3 {
        assert_approx(
            actual[axis],
            expected[axis],
            tol,
            &format!("{label}[{axis}]"),
        );
    }
}

/// Synthetic `PmoveHost` supporting lined-up entity planes and an optional solid wall.
struct MockCombatHost {
    /// Entities ordered along +X: `(x_pos, entity_num, contents, surface_flags)`.
    targets: Vec<(f32, i32, i32, i32)>,
}

impl PmoveHost for MockCombatHost {
    fn trace(
        &mut self,
        start: Vec3,
        end: Vec3,
        _mins: Vec3,
        _maxs: Vec3,
        pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        let dx = end[0] - start[0];
        let mut best_frac = 1.0_f32;
        let mut best_hit: Option<(f32, i32, i32, i32)> = None;

        if dx.abs() > 1.0e-6 {
            for &(plane_x, entity_num, contents, surface_flags) in &self.targets {
                if entity_num == pass || (contents & mask) == 0 {
                    continue;
                }
                let frac = (plane_x - start[0]) / dx;
                if (0.0..best_frac).contains(&frac) {
                    best_frac = frac;
                    best_hit = Some((plane_x, entity_num, contents, surface_flags));
                }
            }
        }

        if let Some((plane_x, entity_num, contents, surface_flags)) = best_hit {
            let endpos = [
                plane_x,
                start[1] + best_frac * (end[1] - start[1]),
                start[2] + best_frac * (end[2] - start[2]),
            ];
            let tr = TraceResult {
                allsolid: false,
                startsolid: false,
                fraction: best_frac,
                endpos,
                plane: CPlane {
                    normal: [-1.0, 0.0, 0.0],
                    dist: -plane_x,
                    signbits: 1,
                },
                surface_flags,
                contents,
            };
            (tr, entity_num)
        } else {
            (
                TraceResult {
                    endpos: end,
                    ..TraceResult::default()
                },
                ENTITYNUM_NONE,
            )
        }
    }

    fn point_contents(&mut self, _point: Vec3, _pass: i32) -> i32 {
        0
    }
}

#[test]
fn weapon_constants_match_q3a() {
    assert_eq!(DEFAULT_SHOTGUN_SPREAD, 700, "shotgun spread");
    assert_eq!(DEFAULT_SHOTGUN_COUNT, 11, "shotgun count");
    assert_eq!(DEFAULT_SHOTGUN_DAMAGE, 10, "shotgun pellet damage");
    assert_approx(MACHINEGUN_SPREAD, 200.0, 1e-6, "machinegun spread");
    assert_eq!(MACHINEGUN_DAMAGE, 7, "machinegun damage");
    assert_eq!(MACHINEGUN_TEAM_DAMAGE, 5, "machinegun team damage");
    assert_eq!(RAILGUN_DAMAGE, 100, "railgun damage");
    assert_approx(RAILGUN_RANGE, 8192.0, 1e-6, "railgun range");
    assert_eq!(MAX_RAIL_HITS, 4, "max rail hits");
    assert_approx(LIGHTNING_RANGE, 768.0, 1e-6, "lightning range");
    assert_eq!(LIGHTNING_DAMAGE, 8, "lightning damage");
    assert_approx(GAUNTLET_DISTANCE, 32.0, 1e-6, "gauntlet distance");
    assert_eq!(GAUNTLET_DAMAGE, 50, "gauntlet damage");
    assert_approx(BULLET_RANGE, 131_072.0, 1e-6, "bullet range 8192*16");
}

#[test]
fn snap_vector_towards_nudges_away_from_walls() {
    let cases = [
        // Positive wall at x=100, muzzle at 0 => floor to 99 (never 100 inside wall)
        ([99.875, 12.25, -4.75], [0.0, 0.0, 0.0], [99.0, 12.0, -4.0]),
        // Negative wall at x=-100, muzzle at 0 => ceil to -99 (never -100 inside wall)
        (
            [-99.875, -12.25, 4.75],
            [0.0, 0.0, 0.0],
            [-99.0, -12.0, 4.0],
        ),
        // Target greater than v => ceil; target less than v => floor
        ([1.2, -1.8, 0.5], [10.0, -10.0, 0.5], [2.0, -2.0, 0.0]),
        // Exact tie `to[i] == v[i]` floors (matching C `to[i] <= v[i]`)
        ([3.4, -3.4, 5.0], [3.4, -3.4, 5.0], [3.0, -4.0, 5.0]),
    ];

    for (initial, to, expected) in cases {
        let mut v = initial;
        snap_vector_towards(&mut v, to);
        assert_eq!(
            v, expected,
            "snap_vector_towards({initial:?}, {to:?}) should yield {expected:?}"
        );
    }
}

#[test]
fn calc_muzzle_point_applies_viewheight_forward_and_truncation() {
    let (fwd, right, up) = angle_vectors(&[0.0, 0.0, 0.0]);
    let standing = calc_muzzle_point([10.9, -5.8, 20.4], 26, fwd, right, up);
    // [10.9 + 14.0, -5.8, 20.4 + 26.0] = [24.9, -5.8, 46.4] => trunc => [24, -5, 46]
    assert_eq!(
        standing,
        [24.0, -5.0, 46.0],
        "standing muzzle snaps toward zero"
    );

    let crouched = calc_muzzle_point([-10.9, 0.0, 0.0], 12, [-1.0, 0.0, 0.0], right, up);
    // [-10.9 - 14.0, 0.0, 12.0] = [-24.9, 0.0, 12.0] => trunc => [-24, 0, 12]
    assert_eq!(
        crouched,
        [-24.0, 0.0, 12.0],
        "negative muzzle truncates toward zero"
    );

    let dead = calc_muzzle_point([0.0, 0.0, 100.0], -16, [0.0, 1.0, 0.0], right, up);
    assert_eq!(dead, [0.0, 14.0, 84.0], "dead viewheight -16");
}

#[test]
fn shotgun_pattern_is_deterministic_and_matches_c_reference() {
    let origin = [0.0, 0.0, 0.0];
    let origin2_scaled = [4096.0, 0.0, 0.0];
    let origin2_unit = [1.0, 0.0, 0.0];

    let pellets = shotgun_pattern(origin, origin2_scaled, 42);
    let pellets_repeat = shotgun_pattern(origin, origin2_unit, 42);
    let pellets_other_seed = shotgun_pattern(origin, origin2_scaled, 99);

    assert_eq!(pellets.len(), 11, "DEFAULT_SHOTGUN_COUNT pellets");
    assert_eq!(
        pellets, pellets_repeat,
        "deterministic and invariant to origin2 scaling"
    );
    assert_ne!(
        pellets, pellets_other_seed,
        "different seed yields different spread"
    );

    // Reference coordinates derived independently from C Q_crandom / ShotgunPattern for seed 42.
    let expected_first = [131_072.0, -5_281.787, -1_353.515_6];
    let expected_last = [131_072.0, 5_998.877, 3_632.617_2];
    assert_vec_approx(pellets[0], expected_first, 1e-2, "pellet 0 C reference");
    assert_vec_approx(pellets[10], expected_last, 1e-2, "pellet 10 C reference");

    let max_lateral = 700.0 * 16.0;
    for (idx, pellet) in pellets.iter().enumerate() {
        assert_approx(
            pellet[0],
            BULLET_RANGE,
            1e-2,
            &format!("pellet {idx} forward range"),
        );
        assert!(
            pellet[1].abs() <= max_lateral,
            "pellet {idx} right offset {} within {max_lateral}",
            pellet[1]
        );
        assert!(
            pellet[2].abs() <= max_lateral,
            "pellet {idx} up offset {} within {max_lateral}",
            pellet[2]
        );
    }
}

#[test]
fn machinegun_spread_end_and_bounce_projectile_math() {
    let muzzle = [10.0, 20.0, 30.0];
    let forward = [1.0, 0.0, 0.0];
    let right = [0.0, -1.0, 0.0];
    let up = [0.0, 0.0, 1.0];

    let center = machinegun_spread_end(muzzle, forward, right, up, MACHINEGUN_SPREAD, 0.0, 0.0);
    assert_vec_approx(center, [10.0 + BULLET_RANGE, 20.0, 30.0], 1e-3, "mg center");

    let offset = machinegun_spread_end(muzzle, forward, right, up, MACHINEGUN_SPREAD, 1.0, -0.5);
    // r * 200 * 16 = +3200 along right=[0,-1,0] => y = 20 - 3200 = -3180
    // u * 200 * 16 = -1600 along up=[0,0,1] => z = 30 - 1600 = -1570
    assert_vec_approx(
        offset,
        [10.0 + BULLET_RANGE, -3180.0, -1570.0],
        1e-3,
        "mg spread offset",
    );

    // 45-degree ray reflecting off wall normal [-1, 0, 0] at [100, 100, 0]
    let bounced = bounce_projectile([0.0, 0.0, 0.0], [100.0, 100.0, 0.0], [-1.0, 0.0, 0.0]);
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    assert_vec_approx(
        bounced,
        [
            100.0 - RAILGUN_RANGE * inv_sqrt2,
            100.0 + RAILGUN_RANGE * inv_sqrt2,
            0.0,
        ],
        1e-2,
        "bounce_projectile 45-deg reflection",
    );
}

#[test]
fn railgun_and_lightning_traces_through_pmove_host() {
    let muzzle = [0.0, 0.0, 50.0];
    let forward = [1.0, 0.0, 0.0];
    let right = [0.0, -1.0, 0.0];
    let up = [0.0, 0.0, 1.0];

    // Two players in line ahead of a solid wall at x=500.75.
    let mut host = MockCombatHost {
        targets: vec![
            (100.0, 1, CONTENTS_BODY, 0),
            (250.0, 2, CONTENTS_BODY, 0),
            (500.75, ENTITYNUM_WORLD, CONTENTS_SOLID, 0),
        ],
    };

    let rail = railgun_trace_endpoints(&mut host, muzzle, forward, right, up, 0);
    assert_eq!(rail.hit_entities, vec![1, 2], "rail pierces two players");
    assert_eq!(
        rail.end,
        [500.0, 0.0, 50.0],
        "rail endpoint snapped toward muzzle (500.75 -> 500)"
    );
    assert_eq!(
        rail.trail_start,
        [0.0, -4.0, 49.0],
        "rail trail_start offset +4*right - 1*up"
    );
    assert!(!rail.no_impact, "normal solid wall has impact mark");

    // Penetration stops after MAX_RAIL_HITS (4) targets even with 5 lined up.
    let mut five_players = MockCombatHost {
        targets: vec![
            (100.0, 1, CONTENTS_BODY, 0),
            (200.0, 2, CONTENTS_BODY, 0),
            (300.0, 3, CONTENTS_BODY, 0),
            (400.0, 4, CONTENTS_BODY, 0),
            (500.0, 5, CONTENTS_BODY, 0),
        ],
    };
    let capped = railgun_trace_endpoints(&mut five_players, muzzle, forward, right, up, 0);
    assert_eq!(
        capped.hit_entities.len(),
        MAX_RAIL_HITS,
        "railgun capped at MAX_RAIL_HITS"
    );
    assert_eq!(capped.hit_entities, vec![1, 2, 3, 4], "first four targets");

    // Sky surface sets no_impact.
    let mut sky_host = MockCombatHost {
        targets: vec![(1000.0, ENTITYNUM_WORLD, CONTENTS_SOLID, SURF_NOIMPACT)],
    };
    let sky_rail = railgun_trace_endpoints(&mut sky_host, muzzle, forward, right, up, 0);
    assert!(sky_rail.no_impact, "SURF_NOIMPACT sets no_impact");
    assert!(sky_rail.hit_entities.is_empty(), "sky is world, not entity");

    // Lightning hits target within 768 units, misses target beyond 768 units.
    let mut lg_hit_host = MockCombatHost {
        targets: vec![(500.0, 7, CONTENTS_BODY, 0)],
    };
    let lg_hit = lightning_trace_endpoint(&mut lg_hit_host, muzzle, forward, 0);
    assert_eq!(lg_hit.entity_num, 7, "lightning hit entity 7");
    assert_vec_approx(lg_hit.end, [500.0, 0.0, 50.0], 1e-3, "lightning hit pos");

    let mut lg_miss_host = MockCombatHost {
        targets: vec![(900.0, 7, CONTENTS_BODY, 0)],
    };
    let lg_miss = lightning_trace_endpoint(&mut lg_miss_host, muzzle, forward, 0);
    assert_eq!(
        lg_miss.entity_num, ENTITYNUM_NONE,
        "target beyond 768 missed"
    );
    assert_vec_approx(
        lg_miss.end,
        [LIGHTNING_RANGE, 0.0, 50.0],
        1e-3,
        "lightning max range endpoint",
    );
}

#[test]
fn projectile_rocket_plasma_and_bfg_match_q3a() {
    let start = [10.0, 20.0, 30.0];
    let diag = [3.0, 4.0, 0.0]; // normalized => [0.6, 0.8, 0.0]
    let level_time = 1000;

    let rocket = fire_rocket(2, start, diag, level_time);
    assert_eq!(rocket.classname, "rocket", "rocket classname");
    assert_eq!(rocket.s.e_type, ET_MISSILE, "rocket eType");
    assert_eq!(
        usize::try_from(rocket.s.weapon),
        Ok(WP_ROCKET_LAUNCHER),
        "rocket weapon"
    );
    assert_eq!(rocket.s.pos.tr_type, TR_LINEAR, "rocket linear trajectory");
    assert_eq!(rocket.s.e_flags, 0, "rocket no bounce");
    assert_eq!(
        rocket.s.pos.tr_time,
        level_time - MISSILE_PRESTEP_TIME,
        "rocket prestep 50ms"
    );
    assert_eq!(rocket.s.pos.tr_delta, [540.0, 720.0, 0.0], "rocket 900 u/s");
    assert_eq!(rocket.damage, 100, "rocket direct damage");
    assert_eq!(rocket.nextthink, 16_000, "rocket 15s lifetime");
    assert_eq!(MissileSpec::ROCKET.splash_damage, 100, "rocket splash dmg");
    assert_eq!(MissileSpec::ROCKET.splash_radius, 120, "rocket splash rad");
    assert_eq!(
        MissileSpec::ROCKET.method_of_death,
        MOD_ROCKET,
        "MOD_ROCKET"
    );
    assert_eq!(
        MissileSpec::ROCKET.splash_method_of_death,
        MOD_ROCKET_SPLASH,
        "MOD_ROCKET_SPLASH"
    );

    let plasma = fire_plasma(2, start, diag, level_time);
    assert_eq!(plasma.classname, "plasma", "plasma classname");
    assert_eq!(
        usize::try_from(plasma.s.weapon),
        Ok(WP_PLASMAGUN),
        "plasma weapon"
    );
    assert_eq!(plasma.s.pos.tr_type, TR_LINEAR, "plasma linear");
    assert_eq!(
        plasma.s.pos.tr_delta,
        [1200.0, 1600.0, 0.0],
        "plasma 2000 u/s"
    );
    assert_eq!(plasma.damage, 20, "plasma direct damage");
    assert_eq!(plasma.nextthink, 11_000, "plasma 10s lifetime");
    assert_eq!(MissileSpec::PLASMA.splash_damage, 15, "plasma splash dmg");
    assert_eq!(MissileSpec::PLASMA.splash_radius, 20, "plasma splash rad");
    assert_eq!(
        MissileSpec::PLASMA.method_of_death,
        MOD_PLASMA,
        "MOD_PLASMA"
    );
    assert_eq!(
        MissileSpec::PLASMA.splash_method_of_death,
        MOD_PLASMA_SPLASH,
        "MOD_PLASMA_SPLASH"
    );

    let bfg = fire_bfg(2, start, diag, level_time);
    assert_eq!(bfg.classname, "bfg", "bfg classname");
    assert_eq!(usize::try_from(bfg.s.weapon), Ok(WP_BFG), "bfg weapon");
    assert_eq!(bfg.s.pos.tr_type, TR_LINEAR, "bfg linear");
    assert_eq!(bfg.s.pos.tr_delta, [1200.0, 1600.0, 0.0], "bfg 2000 u/s");
    assert_eq!(bfg.damage, 100, "bfg direct damage");
    assert_eq!(bfg.nextthink, 11_000, "bfg 10s lifetime");
    assert_eq!(MissileSpec::BFG.splash_damage, 100, "bfg splash dmg");
    assert_eq!(MissileSpec::BFG.splash_radius, 120, "bfg splash rad");
    assert_eq!(MissileSpec::BFG.method_of_death, MOD_BFG, "MOD_BFG");
    assert_eq!(
        MissileSpec::BFG.splash_method_of_death,
        MOD_BFG_SPLASH,
        "MOD_BFG_SPLASH"
    );
}

#[test]
fn projectile_grenade_grapple_spec_lookup_and_snap_match_q3a() {
    let start = [10.0, 20.0, 30.0];
    let diag = [3.0, 4.0, 0.0]; // normalized => [0.6, 0.8, 0.0]
    let level_time = 1000;

    let grenade = fire_grenade(2, start, diag, level_time);
    assert_eq!(grenade.classname, "grenade", "grenade classname");
    assert_eq!(
        usize::try_from(grenade.s.weapon),
        Ok(WP_GRENADE_LAUNCHER),
        "grenade weapon"
    );
    assert_eq!(grenade.s.pos.tr_type, TR_GRAVITY, "grenade gravity");
    assert_eq!(
        grenade.s.e_flags, EF_BOUNCE_HALF,
        "grenade EF_BOUNCE_HALF flag"
    );
    assert_eq!(
        grenade.s.pos.tr_delta,
        [420.0, 560.0, 0.0],
        "grenade 700 u/s"
    );
    assert_eq!(grenade.damage, 100, "grenade direct damage");
    assert_eq!(grenade.nextthink, 3_500, "grenade 2.5s fuse");
    assert_eq!(
        MissileSpec::GRENADE.splash_damage,
        100,
        "grenade splash dmg"
    );
    assert_eq!(
        MissileSpec::GRENADE.splash_radius,
        150,
        "grenade splash rad"
    );
    assert_eq!(
        MissileSpec::GRENADE.method_of_death,
        MOD_GRENADE,
        "MOD_GRENADE"
    );
    assert_eq!(
        MissileSpec::GRENADE.splash_method_of_death,
        MOD_GRENADE_SPLASH,
        "MOD_GRENADE_SPLASH"
    );

    let grapple = fire_grapple(5, start, diag, level_time);
    assert_eq!(grapple.classname, "hook", "grapple classname");
    assert_eq!(
        usize::try_from(grapple.s.weapon),
        Ok(WP_GRAPPLING_HOOK),
        "grapple weapon"
    );
    assert_eq!(grapple.s.pos.tr_type, TR_LINEAR, "grapple linear");
    assert_eq!(
        grapple.s.pos.tr_delta,
        [480.0, 640.0, 0.0],
        "grapple 800 u/s"
    );
    assert_eq!(grapple.damage, 0, "grapple zero direct damage");
    assert_eq!(grapple.s.other_entity_num, 5, "grapple beam owner");
    assert_eq!(
        MissileSpec::GRAPPLE.method_of_death,
        MOD_GRAPPLE,
        "MOD_GRAPPLE"
    );

    // Lookup table covers all 5 projectiles and rejects hitscan weapons.
    assert_eq!(
        MissileSpec::for_weapon(grenade.s.weapon),
        Some(MissileSpec::GRENADE),
        "spec lookup grenade"
    );
    assert_eq!(
        MissileSpec::for_weapon(grapple.s.weapon),
        Some(MissileSpec::GRAPPLE),
        "spec lookup grapple"
    );
    assert_eq!(
        MissileSpec::for_weapon(i32::try_from(WP_RAILGUN).expect("small weapon id")),
        None,
        "railgun has no missile spec"
    );

    // Non-exact diagonal launch snaps tr_delta components toward zero.
    let snapped_rocket = fire_rocket(0, [0.0; 3], [1.0, 1.0, 0.0], level_time);
    // 900 / sqrt(2) = 636.396... => trunc => 636.0
    assert_eq!(
        snapped_rocket.s.pos.tr_delta,
        [636.0, 636.0, 0.0],
        "launch velocity snapped to integers"
    );
}

#[test]
fn bounce_missile_elasticity_and_ground_stop_threshold() {
    // High-speed bounce off floor (0.65 elasticity, stays TR_GRAVITY).
    let mut grenade = fire_grenade(0, [0.0, 0.0, 64.0], [1.0, 0.0, 0.0], 1000);
    grenade.s.pos.tr_time = 1000;
    grenade.s.pos.tr_delta = [200.0, 0.0, -200.0];
    bounce_missile(&mut grenade, [0.0, 0.0, 1.0], [50.0, 0.0, 0.0], 1000);

    assert_eq!(grenade.s.pos.tr_type, TR_GRAVITY, "still bouncing");
    assert_vec_approx(
        grenade.s.pos.tr_delta,
        [130.0, 0.0, 130.0],
        1e-4,
        "0.65 reflected velocity",
    );
    assert_eq!(
        grenade.current_origin,
        [50.0, 0.0, 1.0],
        "nudged 1 unit along plane normal"
    );
    assert_eq!(grenade.s.pos.tr_base, [50.0, 0.0, 1.0], "tr_base updated");
    assert_eq!(grenade.s.pos.tr_time, 1000, "tr_time updated");

    // Low-speed floor bounce stops (< 40 u/s after 0.65 scale, normal.z > 0.2).
    let mut slow_floor = fire_grenade(0, [0.0, 0.0, 10.0], [1.0, 0.0, 0.0], 2000);
    slow_floor.s.pos.tr_time = 2000;
    slow_floor.s.pos.tr_delta = [10.0, 0.0, -50.0]; // *0.65 => [6.5, 0, 32.5], len ~ 33.14 < 40
    bounce_missile(&mut slow_floor, [0.0, 0.0, 1.0], [80.0, 0.0, 0.0], 2000);

    assert_eq!(
        slow_floor.s.pos.tr_type, TR_STATIONARY,
        "stopped grenade becomes TR_STATIONARY"
    );
    assert_eq!(slow_floor.s.pos.tr_delta, [0.0; 3], "stopped delta zeroed");
    assert_eq!(
        slow_floor.current_origin,
        [80.0, 0.0, 0.0],
        "rests at hit_pos"
    );
    assert_eq!(slow_floor.s.time, 500, "s.time = level_time / 4");

    // Low-speed vertical wall bounce does NOT stop because normal.z == 0 <= 0.2.
    let mut slow_wall = fire_grenade(0, [0.0, 0.0, 50.0], [1.0, 0.0, 0.0], 2000);
    slow_wall.s.pos.tr_time = 2000;
    slow_wall.s.pos.tr_delta = [30.0, 0.0, 0.0]; // *0.65 => [-19.5, 0, 0], len < 40
    bounce_missile(&mut slow_wall, [-1.0, 0.0, 0.0], [100.0, 0.0, 50.0], 2000);

    assert_eq!(
        slow_wall.s.pos.tr_type, TR_GRAVITY,
        "vertical wall never triggers ground stop"
    );
    assert_vec_approx(
        slow_wall.s.pos.tr_delta,
        [-19.5, 0.0, 0.0],
        1e-4,
        "wall bounce keeps 0.65 velocity",
    );
    assert_eq!(
        slow_wall.current_origin,
        [99.0, 0.0, 50.0],
        "nudged off vertical wall"
    );

    // Full EF_BOUNCE (without EF_BOUNCE_HALF) retains 100% speed.
    let mut elastic = fire_grenade(0, [0.0, 0.0, 50.0], [1.0, 0.0, 0.0], 1000);
    elastic.s.e_flags = EF_BOUNCE;
    elastic.s.pos.tr_time = 1000;
    elastic.s.pos.tr_delta = [0.0, 0.0, -20.0];
    bounce_missile(&mut elastic, [0.0, 0.0, 1.0], [0.0, 0.0, 0.0], 1000);
    assert_eq!(elastic.s.pos.tr_type, TR_GRAVITY, "EF_BOUNCE never stops");
    assert_vec_approx(
        elastic.s.pos.tr_delta,
        [0.0, 0.0, 20.0],
        1e-4,
        "EF_BOUNCE 1.0 elasticity",
    );
}

/// Helper box room tracer: floor at `z = 0`, wall at `x = wall_x`.
fn trace_floor_and_wall(start: [f32; 3], end: [f32; 3], wall_x: f32) -> (TraceResult, i32) {
    let mut best_frac = 1.0_f32;
    let mut best_normal = [0.0_f32; 3];
    let mut best_dist = 0.0_f32;

    // Check floor z = 0 (crossed downward).
    if start[2] >= 0.0 && end[2] < 0.0 {
        let frac = start[2] / (start[2] - end[2]);
        if frac < best_frac {
            best_frac = frac;
            best_normal = [0.0, 0.0, 1.0];
            best_dist = 0.0;
        }
    }

    // Check wall x = wall_x (crossed in +X).
    if start[0] <= wall_x && end[0] > wall_x {
        let frac = (wall_x - start[0]) / (end[0] - start[0]);
        if frac < best_frac {
            best_frac = frac;
            best_normal = [-1.0, 0.0, 0.0];
            best_dist = -wall_x;
        }
    }

    if best_frac < 1.0 {
        let endpos = [
            start[0] + best_frac * (end[0] - start[0]),
            start[1] + best_frac * (end[1] - start[1]),
            start[2] + best_frac * (end[2] - start[2]),
        ];
        (
            TraceResult {
                allsolid: false,
                startsolid: false,
                fraction: best_frac,
                endpos,
                plane: CPlane {
                    normal: best_normal,
                    dist: best_dist,
                    signbits: 0,
                },
                surface_flags: 0,
                contents: CONTENTS_SOLID,
            },
            ENTITYNUM_WORLD,
        )
    } else {
        (
            TraceResult {
                endpos: end,
                ..TraceResult::default()
            },
            ENTITYNUM_NONE,
        )
    }
}

#[test]
fn step_missile_simulates_rocket_wall_hit_sky_and_grapple() {
    // Rocket fired from [0, 0, 32] toward wall at x = 200.5.
    let mut rocket = fire_rocket(0, [0.0, 0.0, 32.0], [1.0, 0.0, 0.0], 1000);

    // At t = 1000, MISSILE_PRESTEP_TIME = 50ms advances rocket by 45 units.
    let first = step_missile(&mut rocket, 1000, |s, e| trace_floor_and_wall(s, e, 200.5));
    assert_eq!(
        first,
        MissileStepOutcome::InFlight {
            pos: [45.0, 0.0, 32.0]
        },
        "rocket prestep advances 45 units on spawn frame"
    );

    // At t = 1200, trajectory reaches x = 225, colliding with wall at x = 200.5.
    let hit = step_missile(&mut rocket, 1200, |s, e| trace_floor_and_wall(s, e, 200.5));
    match hit {
        MissileStepOutcome::Impact {
            pos,
            normal,
            entity_num,
            ..
        } => {
            assert_eq!(
                pos,
                [200.0, 0.0, 32.0],
                "impact snapped toward tr_base (200.5 -> 200.0)"
            );
            assert_eq!(normal, [-1.0, 0.0, 0.0], "wall normal");
            assert_eq!(entity_num, ENTITYNUM_WORLD, "hit world wall");
        }
        other => panic!("expected Impact, got {other:?}"),
    }
    assert_eq!(rocket.s.e_type, ET_GENERAL, "exploded rocket is ET_GENERAL");
    assert_eq!(
        rocket.s.pos.tr_type, TR_STATIONARY,
        "exploded rocket trajectory stopped"
    );

    // Sky surface (SURF_NOIMPACT) removes rocket without exploding.
    let mut sky_rocket = fire_rocket(0, [0.0, 0.0, 32.0], [0.0, 0.0, 1.0], 1000);
    let sky_out = step_missile(&mut sky_rocket, 1100, |_s, _e| {
        (
            TraceResult {
                fraction: 0.5,
                endpos: [0.0, 0.0, 100.0],
                surface_flags: SURF_NOIMPACT,
                contents: CONTENTS_SOLID,
                ..TraceResult::default()
            },
            ENTITYNUM_WORLD,
        )
    });
    assert!(
        matches!(sky_out, MissileStepOutcome::NoImpact { .. }),
        "sky hit yields NoImpact"
    );
    assert!(!sky_rocket.inuse, "sky hit frees missile entity");

    // Grapple switches to ET_GRAPPLE on wall impact.
    let mut hook = fire_grapple(1, [0.0, 0.0, 32.0], [1.0, 0.0, 0.0], 1000);
    let hook_out = step_missile(&mut hook, 1500, |s, e| trace_floor_and_wall(s, e, 200.0));
    assert!(
        matches!(hook_out, MissileStepOutcome::Impact { .. }),
        "grapple impacts wall"
    );
    assert_eq!(hook.s.e_type, ET_GRAPPLE, "grapple switches to ET_GRAPPLE");
}

#[test]
fn step_missile_grenade_bounces_off_wall_and_floor_then_expires() {
    // 1. Full-speed grenade bounces off wall x=120 and floor z=0 until 2.5s fuse expires.
    let mut grenade = fire_grenade(0, [0.0, 0.0, 48.0], [1.0, 0.0, 0.0], 1000);
    let mut wall_bounces = 0_u32;
    let mut floor_bounces = 0_u32;
    let mut expired = false;

    for step in 1..=60 {
        let t = 1000 + step * 50;
        match step_missile(&mut grenade, t, |s, e| trace_floor_and_wall(s, e, 120.0)) {
            MissileStepOutcome::InFlight { .. } => {}
            MissileStepOutcome::Bounced { normal, .. } => {
                if normal[0] < -0.5 {
                    wall_bounces += 1;
                }
                if normal[2] > 0.5 {
                    floor_bounces += 1;
                }
            }
            MissileStepOutcome::Expired { .. } => {
                expired = true;
                assert_eq!(t, 3500, "grenade fuse expires at 1000 + 2500 = 3500ms");
                break;
            }
            other => panic!("unexpected grenade outcome at t={t}: {other:?}"),
        }
    }

    assert!(wall_bounces >= 1, "grenade bounced off wall at x=120");
    assert!(floor_bounces >= 1, "grenade bounced on floor z=0");
    assert!(expired, "grenade detonated when fuse expired");
    assert_eq!(
        grenade.s.e_type, ET_GENERAL,
        "expired grenade becomes ET_GENERAL"
    );

    // 2. Slower grenade settles to TR_STATIONARY on the floor and then expires on fuse.
    let mut settling = fire_grenade(0, [0.0, 0.0, 16.0], [1.0, 0.0, 0.0], 1000);
    settling.s.pos.tr_time = 1000;
    settling.s.pos.tr_delta = [20.0, 0.0, -100.0];
    let mut bounced_active = false;
    let mut stopped_on_floor = false;
    let mut settling_expired = false;

    for step in 1..=60 {
        let t = 1000 + step * 50;
        match step_missile(&mut settling, t, |s, e| trace_floor_and_wall(s, e, 500.0)) {
            MissileStepOutcome::InFlight { .. } => {}
            MissileStepOutcome::Bounced { stopped, .. } => {
                if stopped {
                    stopped_on_floor = true;
                } else {
                    bounced_active = true;
                }
            }
            MissileStepOutcome::Expired { .. } => {
                settling_expired = true;
                assert_eq!(t, 3500, "settled grenade expires at 3500ms");
                break;
            }
            other => panic!("unexpected settling outcome at t={t}: {other:?}"),
        }
    }

    assert!(bounced_active, "settling grenade bounced before stopping");
    assert!(stopped_on_floor, "settling grenade came to rest on floor");
    assert!(settling_expired, "settling grenade expired on fuse");

    // 3. Direct hit on a player entity (< ENTITYNUM_WORLD) detonates immediately.
    let mut direct_grenade = fire_grenade(0, [0.0, 0.0, 48.0], [1.0, 0.0, 0.0], 1000);
    let direct_hit = step_missile(&mut direct_grenade, 1100, |_s, _e| {
        (
            TraceResult {
                fraction: 0.4,
                endpos: [42.6, 0.0, 44.0],
                plane: CPlane {
                    normal: [-1.0, 0.0, 0.0],
                    dist: -42.6,
                    signbits: 1,
                },
                contents: CONTENTS_BODY,
                ..TraceResult::default()
            },
            3,
        )
    });
    match direct_hit {
        MissileStepOutcome::Impact {
            pos, entity_num, ..
        } => {
            assert_eq!(entity_num, 3, "direct hit player entity 3");
            assert_eq!(pos, [42.0, 0.0, 44.0], "direct hit snapped toward tr_base");
        }
        other => panic!("expected direct grenade Impact on player, got {other:?}"),
    }
}

#[test]
fn check_armor_and_compute_damage_match_q3_rules() {
    let armor_cases = [
        (100, 100, 0, 66),
        (50, 100, 0, 50),
        (200, 150, 0, 99), // catches f32 150*0.66 = 99.00001 -> 100 drift
        (100, 10, 0, 7),
        (100, 7, 0, 5),
        (100, 1, 0, 1),
        (100, 0, 0, 0),
        (0, 100, 0, 0),
        (100, 100, DAMAGE_NO_ARMOR, 0),
        (100, 100, DAMAGE_NO_PROTECTION, 66),
    ];
    for (armor, damage, dflags, expected) in armor_cases {
        assert_eq!(
            check_armor(armor, damage, dflags),
            expected,
            "check_armor(armor={armor}, damage={damage}, dflags={dflags})"
        );
    }

    assert_approx(ARMOR_PROTECTION, 0.66, 1e-6, "ARMOR_PROTECTION constant");

    // Standard rocket hit on 100H / 100A player with mass 200.
    let std_hit = compute_damage(100, 100, 100, 100, [1.0, 0.0, 0.0], 0, 200);
    assert_eq!(
        std_hit,
        DamageOutcome {
            health_delta: -34,
            armor_delta: -66,
            knockback_vel: [500.0, 0.0, 0.0],
            killed: false,
        },
        "100 dmg against 100H/100A"
    );

    // Lethal hit with armor still intact.
    let lethal = compute_damage(30, 100, 100, 100, [0.0, 1.0, 0.0], 0, 200);
    assert_eq!(lethal.health_delta, -34, "health delta on lethal hit");
    assert_eq!(lethal.armor_delta, -66, "armor delta on lethal hit");
    assert!(lethal.killed, "30 - 34 = -4 kills player");

    // DAMAGE_NO_ARMOR | DAMAGE_NO_KNOCKBACK bypasses both armor and velocity kick.
    let raw = compute_damage(
        100,
        100,
        100,
        100,
        [1.0, 0.0, 0.0],
        DAMAGE_NO_ARMOR | DAMAGE_NO_KNOCKBACK,
        200,
    );
    assert_eq!(raw.armor_delta, 0, "DAMAGE_NO_ARMOR absorbs 0");
    assert_eq!(raw.health_delta, -100, "full 100 health damage");
    assert_eq!(raw.knockback_vel, [0.0; 3], "DAMAGE_NO_KNOCKBACK zero vel");
    assert!(raw.killed, "100 - 100 = 0 kills target");

    // Knockback clamped to 200 and direction normalized; lighter mass scales up.
    let clamped_kb = compute_damage(100, 0, 50, 500, [3.0, 4.0, 0.0], 0, 200);
    // kb clamped to 200 => speed = 1000 * 200 / 200 = 1000 along [0.6, 0.8, 0]
    assert_vec_approx(
        clamped_kb.knockback_vel,
        [600.0, 800.0, 0.0],
        1e-3,
        "clamped knockback normalized",
    );

    let light_kb = compute_damage(100, 0, 50, 100, [1.0, 0.0, 0.0], 0, 100);
    assert_vec_approx(
        light_kb.knockback_vel,
        [1000.0, 0.0, 0.0],
        1e-3,
        "half mass doubles knockback",
    );

    // Zero direction yields zero knockback even with positive knockback value.
    let zero_dir = compute_damage(100, 0, 20, 50, [0.0, 0.0, 0.0], 0, 200);
    assert_eq!(zero_dir.knockback_vel, [0.0; 3], "zero dir => zero kvel");

    // Minimum 1 damage rule (Q3 G_Damage clamps damage < 1 to 1).
    let min_dmg = compute_damage(10, 0, 0, 0, [0.0; 3], 0, 200);
    assert_eq!(min_dmg.health_delta, -1, "damage < 1 clamped to 1");

    // 1 damage fully absorbed by armor leaves health untouched and target alive.
    let absorbed = compute_damage(1, 10, 1, 0, [0.0; 3], 0, 200);
    assert_eq!(absorbed.armor_delta, -1, "armor absorbs 1 dmg");
    assert_eq!(absorbed.health_delta, 0, "no health taken");
    assert!(!absorbed.killed, "fully absorbed 1 dmg does not kill");

    // Overkill clamps resulting health at -999.
    let overkill = compute_damage(50, 0, 5000, 0, [0.0; 3], 0, 200);
    assert_eq!(
        50 + overkill.health_delta,
        -999,
        "resulting health clamped at -999"
    );
    assert!(overkill.killed, "overkill kills target");
}

#[test]
fn radius_damage_points_and_can_damage_match_q3_falloff() {
    let player_mins = [-15.0, -15.0, -24.0];
    let player_maxs = [15.0, 15.0, 32.0];
    let target_origin = [100.0, 0.0, 0.0];

    // Explosion inside bounding box => dist = 0, full damage, +24 Z lift gives [0,0,1].
    let (pts_inside, dir_inside) = radius_damage_points(
        target_origin,
        target_origin,
        player_mins,
        player_maxs,
        100.0,
        120.0,
    )
    .expect("explosion at origin hits target");
    assert_approx(pts_inside, 100.0, 1e-5, "full damage at dist 0");
    assert_vec_approx(
        dir_inside,
        [0.0, 0.0, 1.0],
        1e-5,
        "rocket jump directly at origin pushes straight up",
    );

    // Explosion at x=25: absmin.x = 85 => dist = 60 => 100 * (1 - 60/120) = 50.
    let (pts_half, dir_half) = radius_damage_points(
        [25.0, 0.0, 0.0],
        target_origin,
        player_mins,
        player_maxs,
        100.0,
        120.0,
    )
    .expect("explosion at half radius hits");
    assert_approx(pts_half, 50.0, 1e-5, "linear falloff at half radius");
    let expected_len = (75.0_f32 * 75.0 + 24.0 * 24.0).sqrt();
    assert_vec_approx(
        dir_half,
        [75.0 / expected_len, 0.0, 24.0 / expected_len],
        1e-5,
        "knockback dir includes +24 Z boost",
    );
    assert_approx(vector_length(&dir_half), 1.0, 1e-5, "unit knockback dir");

    // 3D corner distance: dx = 30 (from absmin.x=85 -> 55), dy = 40 (from absmax.y=15 -> 55) => dist = 50.
    let (pts_corner, _) = radius_damage_points(
        [55.0, 55.0, 0.0],
        target_origin,
        player_mins,
        player_maxs,
        120.0,
        120.0,
    )
    .expect("corner distance 50 < 120 hits");
    assert_approx(pts_corner, 70.0, 1e-4, "3-4-5 corner box distance 50");

    // Boundary dist == radius and dist > radius return None.
    assert!(
        radius_damage_points(
            [-35.0, 0.0, 0.0], // 85 - (-35) = 120 == radius
            target_origin,
            player_mins,
            player_maxs,
            100.0,
            120.0,
        )
        .is_none(),
        "dist == radius returns None"
    );
    assert!(
        radius_damage_points(
            [-100.0, 0.0, 0.0],
            target_origin,
            player_mins,
            player_maxs,
            100.0,
            120.0,
        )
        .is_none(),
        "dist > radius returns None"
    );

    // Radius < 1.0 is clamped to 1.0.
    let (pts_tiny_r, _) = radius_damage_points(
        [84.5, 0.0, 0.0], // dist 0.5 from absmin.x = 85
        target_origin,
        player_mins,
        player_maxs,
        100.0,
        0.0,
    )
    .expect("radius < 1 clamped to 1");
    assert_approx(pts_tiny_r, 50.0, 1e-5, "clamped radius 1 falloff");

    // Combine splash with compute_damage (DAMAGE_RADIUS).
    let outcome = compute_damage(100, 100, 50, 50, dir_half, DAMAGE_RADIUS, 200);
    assert_eq!(outcome.armor_delta, -33, "50 splash armor absorbs 33");
    assert_eq!(outcome.health_delta, -17, "50 splash health takes 17");
    assert!(
        outcome.knockback_vel[2] > 0.0,
        "splash knockback lifts target upward"
    );
}

#[test]
fn can_damage_checks_midpoint_and_corner_visibility() {
    let mut open_host = MockCombatHost { targets: vec![] };
    assert!(
        can_damage(
            &mut open_host,
            1,
            [85.0, -15.0, -24.0],
            [115.0, 15.0, 32.0],
            [0.0, 0.0, 0.0],
        ),
        "unobstructed target can be damaged"
    );

    let mut walled_host = MockCombatHost {
        targets: vec![(50.0, ENTITYNUM_WORLD, CONTENTS_SOLID, 0)],
    };
    assert!(
        !can_damage(
            &mut walled_host,
            1,
            [85.0, -15.0, -24.0],
            [115.0, 15.0, 32.0],
            [0.0, 0.0, 0.0],
        ),
        "solid wall blocks all 9 CanDamage rays"
    );

    // Startsolid missile re-traces at current_origin with fraction 0.
    let mut stuck_rocket = fire_rocket(0, [10.0, 20.0, 30.0], [1.0, 0.0, 0.0], 1000);
    let mut calls = 0_u32;
    let stuck_out = step_missile(&mut stuck_rocket, 1050, |s, e| {
        calls += 1;
        if calls == 1 {
            (
                TraceResult {
                    startsolid: true,
                    fraction: 0.0,
                    endpos: e,
                    ..TraceResult::default()
                },
                ENTITYNUM_NONE,
            )
        } else {
            assert_eq!(s, e, "startsolid retry traces point at current_origin");
            (
                TraceResult {
                    startsolid: true,
                    fraction: 0.0,
                    endpos: s,
                    contents: CONTENTS_BODY,
                    ..TraceResult::default()
                },
                4,
            )
        }
    });
    assert_eq!(calls, 2, "startsolid triggers point re-trace");
    assert!(
        matches!(
            stuck_out,
            MissileStepOutcome::Impact {
                pos: [10.0, 20.0, 30.0],
                entity_num: 4,
                ..
            }
        ),
        "stuck missile resolves impact at current_origin against entity 4"
    );
}

#[test]
fn asset_bsp_railgun_lightning_and_rocket_integration() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        return;
    };
    let Ok(bytes) = paks.load_bsp("q3dm1") else {
        return;
    };
    let Ok(cm) = ClipMap::load(&bytes) else {
        return;
    };

    let entities = spawn_map_entities(&cm.entity_string);
    let Some(spawn) = entities
        .iter()
        .find(|e| e.classname == "info_player_deathmatch")
    else {
        return;
    };

    let (fwd, right, up) = angle_vectors(&spawn.angles);
    let muzzle = calc_muzzle_point(spawn.origin, 26, fwd, right, up);
    let mut host = ClipMapHost::new(&cm);

    let rail = railgun_trace_endpoints(&mut host, muzzle, fwd, right, up, 0);
    assert!(
        rail.end.iter().all(|v| v.is_finite()),
        "q3dm1 railgun endpoint finite"
    );
    assert!(
        rail.final_trace.fraction < 1.0,
        "q3dm1 enclosed arena railgun hits geometry"
    );

    let lg = lightning_trace_endpoint(&mut host, muzzle, fwd, 0);
    assert!(
        lg.end.iter().all(|v| v.is_finite()),
        "q3dm1 lightning endpoint finite"
    );

    // Step a rocket fired straight down toward the floor beneath the spawn point.
    let mut rocket = fire_rocket(0, muzzle, [0.0, 0.0, -1.0], 1000);
    let mut hit_floor = false;
    for step in 0..40 {
        let t = 1000 + step * 50;
        let out = step_missile(&mut rocket, t, |start, end| {
            host.trace(
                start,
                end,
                [0.0; 3],
                [0.0; 3],
                0,
                MissileSpec::ROCKET.clipmask,
            )
        });
        if matches!(out, MissileStepOutcome::Impact { .. }) {
            hit_floor = true;
            break;
        }
    }
    assert!(hit_floor, "q3dm1 downward rocket impacts floor geometry");
}
