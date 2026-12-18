//! Integration tests for `ioq3_cgame::cg_effects` (visual effects blueprints,
//! playerstate feedback/announcer rewards, and level loading screen).

use std::collections::HashSet;

use ioq3_cgame::cg_effects::{
    AmmoWarningLevel, BIG_EXPLODE_BASE_DURATION_MS, BIG_EXPLODE_EXTRA_DURATION_MS,
    BLEED_DURATION_MS, BLEED_RADIUS, BUBBLE_BASE_DURATION_MS, BUBBLE_EXTRA_DURATION_MS,
    BUBBLE_RADIUS, BUBBLE_TRAIL_SPACING, DamageKick, EXP_JUMP, EXP_VELOCITY, ExplosionPresentation,
    FeedbackSound, GIB_BASE_DURATION_MS, GIB_EXTRA_DURATION_MS, GIB_JUMP, GIB_MODEL_PATHS,
    GIB_VELOCITY, GT_CTF, GT_FFA, GT_TEAM, LoadingScreenInfo, MAX_REWARD_QUEUE, MatchPhase,
    PERS_ASSIST_COUNT, PERS_CAPTURES, PERS_DEFEND_COUNT, PERS_EXCELLENT_COUNT,
    PERS_GAUNTLET_FRAG_COUNT, PERS_HITS, PERS_IMPRESSIVE_COUNT, PERS_PLAYEREVENTS, PERS_RANK,
    PERS_SCORE, PERS_SPAWN_COUNT, PERS_TEAM, PLAYEREVENT_DENIEDREWARD, PLAYEREVENT_HOLYSHIT,
    PM_INTERMISSION, PW_REDFLAG, PlayerEventSource, PlayerFeedbackState, RANK_TIED_FLAG,
    SCORE_PLUM_DURATION_MS, SCORE_PLUM_RADIUS, STAT_HEALTH, STAT_WEAPONS, SpawnedEffectKind,
    TEAM_SPECTATOR, TELEPORT_EFFECT_DURATION_MS, TELEPORT_Z_OFFSET, WP_GAUNTLET, WP_MACHINEGUN,
    WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN, big_explode, bleed, bubble_trail,
    bubble_trail_with_spacing, check_ammo, damage_feedback, damage_feedback_with_health,
    draw_loading_screen, gametype_display_name, gib_player, make_explosion, pain_sound_for_health,
    score_plum, smoke_puff, spawn_teleport_effect,
};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RefDef, RefEntity,
    RefExport, StereoFrame,
};

// ---------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------

fn player_with_ample_ammo() -> PlayerState {
    let mut ps = PlayerState::default();
    ps.stats[STAT_HEALTH] = 100;
    ps.stats[STAT_WEAPONS] = (1 << WP_GAUNTLET) | (1 << WP_MACHINEGUN);
    ps.ammo[WP_MACHINEGUN] = 50; // 50 * 200 = 10_000 >= 5_000
    ps
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PicCall {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s1: f32,
    t1: f32,
    s2: f32,
    t2: f32,
    shader: QHandle,
    color: Option<[f32; 4]>,
}

#[derive(Debug, Default)]
struct MockRefExport {
    active_color: Option<[f32; 4]>,
    color_history: Vec<Option<[f32; 4]>>,
    pics: Vec<PicCall>,
}

impl MockRefExport {
    /// Reconstructs non-shadow characters rendered with `bigchars` in emission order.
    fn decode_foreground_text(&self, bigchars: QHandle) -> String {
        let mut out = String::new();
        for call in &self.pics {
            if call.shader != bigchars {
                continue;
            }
            // Skip drop-shadow pass (solid black `[0, 0, 0, _]`).
            if let Some([r, g, b, _]) = call.color
                && r == 0.0
                && g == 0.0
                && b == 0.0
            {
                continue;
            }
            let col_u8 = uv_to_cell(call.s1);
            let row_u8 = uv_to_cell(call.t1);
            let byte = (row_u8 << 4) | col_u8;
            out.push(char::from(byte));
        }
        out
    }
}

fn uv_to_cell(uv: f32) -> u8 {
    for cell in 0_u8..16 {
        let expected = f32::from(cell) * 0.0625;
        if (uv - expected).abs() < 0.001 {
            return cell;
        }
    }
    0
}

impl RefExport for MockRefExport {
    fn begin_registration(&mut self) -> GlConfig {
        GlConfig::default()
    }

    fn register_model(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }

    fn register_skin(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }

    fn register_shader(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }

    fn register_shader_no_mip(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }

    fn load_world(&mut self, _name: &str) {}

    fn end_registration(&mut self) {}

    fn clear_scene(&mut self) {}

    fn add_ref_entity_to_scene(&mut self, _entity: &RefEntity) {}

    fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}

    fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
        None
    }

    fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}

    fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}

    fn render_scene(&mut self, _refdef: &RefDef) {}

    fn set_color(&mut self, rgba: Option<[f32; 4]>) {
        self.active_color = rgba;
        self.color_history.push(rgba);
    }

    fn draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s1: f32,
        t1: f32,
        s2: f32,
        t2: f32,
        shader: QHandle,
    ) {
        self.pics.push(PicCall {
            x,
            y,
            w,
            h,
            s1,
            t1,
            s2,
            t2,
            shader,
            color: self.active_color,
        });
    }

    fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}

    fn end_frame(&mut self) -> (i32, i32) {
        (0, 0)
    }

    fn mark_fragments(
        &self,
        _points: &[[f32; 3]],
        _projection: [f32; 3],
        _max_points: usize,
        _max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
        (Vec::new(), Vec::new())
    }

    fn lerp_tag(
        &self,
        _model: QHandle,
        _start_frame: i32,
        _end_frame: i32,
        _frac: f32,
        _tag_name: &str,
    ) -> Option<Orientation> {
        None
    }

    fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }

    fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}

    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
}

// ---------------------------------------------------------------------------
// 1. Visual effects blueprint tests (`cg_effects.c`)
// ---------------------------------------------------------------------------

#[test]
fn gib_player_emits_all_10_distinct_gibs_with_upward_jump_impulse() {
    let origin = [128.0, -64.0, 48.0];
    let mut seed = 1337;
    let gibs = gib_player(origin, 5_000, &mut seed);

    assert_eq!(gibs.len(), 10, "CG_GibPlayer must emit all 10 Q3A gibs");
    assert_ne!(seed, 1337, "rng_seed must advance during gib generation");

    let mut seen_models = HashSet::new();
    let mut vz_sum = 0.0_f32;

    for gib in &gibs {
        assert_eq!(
            gib.kind,
            SpawnedEffectKind::Gib,
            "every spawned item must have kind Gib"
        );
        assert_eq!(gib.origin, origin, "every gib starts at player origin");
        assert_eq!(gib.start_time_ms, 5_000, "start_time_ms must match now_ms");
        assert!(
            (GIB_BASE_DURATION_MS..=GIB_BASE_DURATION_MS + GIB_EXTRA_DURATION_MS)
                .contains(&gib.duration_ms),
            "gib duration {} must lie in 5000..=8000 ms",
            gib.duration_ms
        );
        assert!(
            gib.velocity[0].abs() <= GIB_VELOCITY && gib.velocity[1].abs() <= GIB_VELOCITY,
            "horizontal velocity {:?} must lie within +/-GIB_VELOCITY",
            gib.velocity
        );
        assert!(
            gib.velocity[2] >= 0.0 && gib.velocity[2] <= GIB_JUMP + GIB_VELOCITY,
            "vertical velocity {} must include upward GIB_JUMP impulse in 0..=500",
            gib.velocity[2]
        );
        vz_sum += gib.velocity[2];

        let Some(model) = gib.model_hint else {
            panic!("gib must carry a model_hint");
        };
        assert!(
            seen_models.insert(model),
            "gib model {model} must be distinct"
        );
    }

    for expected in GIB_MODEL_PATHS {
        assert!(
            seen_models.contains(expected),
            "expected authentic Q3A gib model {expected} to be emitted"
        );
    }
    assert!(
        vz_sum / 10.0 > 100.0,
        "average vertical velocity {} should reflect upward GIB_JUMP = 250",
        vz_sum / 10.0
    );
}

#[test]
fn gib_player_is_deterministic_for_identical_seed() {
    let mut seed_a = 42;
    let mut seed_b = 42;
    let a = gib_player([10.0, 20.0, 30.0], 1_000, &mut seed_a);
    let b = gib_player([10.0, 20.0, 30.0], 1_000, &mut seed_b);
    assert_eq!(a, b, "same seed must yield identical gibs");
    assert_eq!(seed_a, seed_b, "final RNG state must match");
}

#[test]
fn bubble_trail_emits_roughly_one_bubble_per_32_units() {
    let mut seed = 0x1234;
    let start = [0.0, 0.0, 0.0];
    let end = [320.0, 0.0, 0.0];
    let bubbles = bubble_trail(start, end, 2_500, &mut seed);

    assert_eq!(
        bubbles.len(),
        10,
        "a 320-unit underwater bullet trail at 32u spacing should emit 10 bubbles"
    );

    let mut prev_x = -1.0_f32;
    for bubble in &bubbles {
        assert_eq!(
            bubble.kind,
            SpawnedEffectKind::Bubble,
            "bubble_trail must emit Bubble effects"
        );
        assert_eq!(bubble.radius, BUBBLE_RADIUS, "bubble radius must be 3.0");
        assert_eq!(
            bubble.shader_hint,
            Some("waterBubble"),
            "bubble shader must be waterBubble"
        );
        assert_eq!(bubble.start_time_ms, 2_500, "start time must match now_ms");
        assert!(
            (BUBBLE_BASE_DURATION_MS..=BUBBLE_BASE_DURATION_MS + BUBBLE_EXTRA_DURATION_MS)
                .contains(&bubble.duration_ms),
            "bubble duration {} must lie in 1000..=1250 ms",
            bubble.duration_ms
        );
        assert!(
            bubble.origin[0] >= 0.0 && bubble.origin[0] < 320.0,
            "bubble X {} must lie on the segment [0, 320)",
            bubble.origin[0]
        );
        if prev_x >= 0.0 {
            assert!(
                ((bubble.origin[0] - prev_x) - BUBBLE_TRAIL_SPACING).abs() < 1e-4,
                "consecutive bubbles must advance by 32u (got {} -> {})",
                prev_x,
                bubble.origin[0]
            );
        }
        prev_x = bubble.origin[0];
        assert!(
            bubble.velocity[2] >= 1.0 && bubble.velocity[2] <= 11.0,
            "bubble vertical velocity {} must be crandom()*5 + 6 in [1, 11]",
            bubble.velocity[2]
        );
    }
}

#[test]
fn bubble_trail_handles_degenerate_inputs() {
    let mut seed = 7;
    assert!(
        bubble_trail([5.0, 5.0, 5.0], [5.0, 5.0, 5.0], 100, &mut seed).is_empty(),
        "zero-length trail must emit no bubbles"
    );
    assert!(
        bubble_trail_with_spacing([0.0; 3], [100.0, 0.0, 0.0], 0.0, 100, &mut seed).is_empty(),
        "zero spacing must emit no bubbles"
    );
    assert!(
        bubble_trail_with_spacing([0.0; 3], [100.0, 0.0, 0.0], -16.0, 100, &mut seed).is_empty(),
        "negative spacing must emit no bubbles"
    );
    assert!(
        bubble_trail_with_spacing([0.0; 3], [100.0, 0.0, 0.0], f32::NAN, 100, &mut seed).is_empty(),
        "NaN spacing must emit no bubbles"
    );
}

#[test]
fn smoke_puff_teleport_score_plum_and_bleed_blueprints() {
    let puff = smoke_puff(
        [1.0, 2.0, 3.0],
        [4.0, 5.0, 6.0],
        12.0,
        [0.8, 0.7, 0.6, 0.5],
        750,
        10_000,
    );
    assert_eq!(puff.kind, SpawnedEffectKind::SmokePuff, "kind is SmokePuff");
    assert_eq!(puff.origin, [1.0, 2.0, 3.0], "origin preserved");
    assert_eq!(puff.velocity, [4.0, 5.0, 6.0], "velocity preserved");
    assert_eq!(puff.radius, 12.0, "radius preserved");
    assert_eq!(puff.color, [0.8, 0.7, 0.6, 0.5], "color preserved");
    assert_eq!(puff.duration_ms, 750, "duration preserved");
    assert_eq!(
        puff.shader_hint,
        Some("smokePuff"),
        "smoke puff shader hint"
    );

    let clamped_puff = smoke_puff([0.0; 3], [0.0; 3], 4.0, [1.0; 4], 0, 100);
    assert_eq!(
        clamped_puff.duration_ms, 1,
        "non-positive smoke puff duration clamps to 1 ms"
    );

    let tele = spawn_teleport_effect([10.0, 20.0, 100.0], 3_000);
    assert_eq!(
        tele.kind,
        SpawnedEffectKind::TeleportEffect,
        "kind is TeleportEffect"
    );
    assert_eq!(
        tele.origin,
        [10.0, 20.0, 100.0 + TELEPORT_Z_OFFSET],
        "teleport shell shifts origin Z by -24 units"
    );
    assert_eq!(
        tele.duration_ms, TELEPORT_EFFECT_DURATION_MS,
        "teleport effect lasts 500 ms"
    );
    assert_eq!(
        tele.model_hint,
        Some("models/misc/telep.md3"),
        "teleport model path"
    );
    assert_eq!(
        tele.shader_hint,
        Some("teleportEffect"),
        "teleport shader path"
    );

    let plum = score_plum([0.0, 0.0, 64.0], -1, 4_000);
    assert_eq!(plum.kind, SpawnedEffectKind::ScorePlum, "kind is ScorePlum");
    assert_eq!(plum.score_value, Some(-1), "signed score preserved");
    assert_eq!(
        plum.duration_ms, SCORE_PLUM_DURATION_MS,
        "score plum lasts 4000 ms"
    );
    assert_eq!(plum.radius, SCORE_PLUM_RADIUS, "score plum radius is 16");

    let blood = bleed([5.0, 6.0, 7.0], 4_500);
    assert_eq!(
        blood.kind,
        SpawnedEffectKind::BloodSpurt,
        "kind is BloodSpurt"
    );
    assert_eq!(blood.radius, BLEED_RADIUS, "blood radius is 24");
    assert_eq!(
        blood.duration_ms, BLEED_DURATION_MS,
        "blood spurt lasts 500 ms"
    );
    assert_eq!(
        blood.shader_hint,
        Some("bloodExplosion"),
        "blood shader is bloodExplosion"
    );
}

#[test]
fn make_explosion_and_big_explode_blueprints() {
    let mut seed = 99;
    let sprite_exp = make_explosion(
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        600,
        ExplosionPresentation::Sprite,
        8_000,
        &mut seed,
    );
    assert_eq!(
        sprite_exp.kind,
        SpawnedEffectKind::Explosion,
        "kind is Explosion"
    );
    assert_eq!(
        sprite_exp.origin,
        [0.0, 0.0, 16.0],
        "sprite explosion offsets 16u along surface normal"
    );
    assert_eq!(
        sprite_exp.model_hint, None,
        "sprite explosion has no MD3 model"
    );
    assert!(
        (8_000 - 63..=8_000).contains(&sprite_exp.start_time_ms),
        "explosion start time skew must lie within 0..=63 ms"
    );

    let model_exp = make_explosion(
        [10.0, 20.0, 30.0],
        [1.0, 0.0, 0.0],
        600,
        ExplosionPresentation::Model,
        8_000,
        &mut seed,
    );
    assert_eq!(
        model_exp.origin,
        [10.0, 20.0, 30.0],
        "model explosion stays at exact impact origin"
    );
    assert_eq!(
        model_exp.model_hint,
        Some("models/weaphits/boom01.md3"),
        "model explosion uses dish flash mesh"
    );

    let debris = big_explode([0.0, 0.0, 32.0], 9_000, &mut seed);
    assert_eq!(debris.len(), 5, "CG_BigExplode spawns 5 debris pieces");
    for piece in &debris {
        assert_eq!(
            piece.kind,
            SpawnedEffectKind::BigExplode,
            "debris kind is BigExplode"
        );
        assert!(
            piece.velocity[2] >= EXP_JUMP - EXP_VELOCITY
                && piece.velocity[2] <= EXP_JUMP + EXP_VELOCITY,
            "debris vertical velocity {} must lie in [50, 250]",
            piece.velocity[2]
        );
        assert!(
            (BIG_EXPLODE_BASE_DURATION_MS
                ..=BIG_EXPLODE_BASE_DURATION_MS + BIG_EXPLODE_EXTRA_DURATION_MS)
                .contains(&piece.duration_ms),
            "debris duration {} must lie in 10000..=16000 ms",
            piece.duration_ms
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Damage feedback & ammo check tests (`cg_playerstate.c`)
// ---------------------------------------------------------------------------

#[test]
fn damage_feedback_directional_signs_front_back_left_right_above_below() {
    let view = [0.0, 0.0, 0.0]; // looking +X, left is +Y, up is +Z

    // Hit from directly IN FRONT (projectile moving -X => yaw ≈ 180 deg => yaw_byte = 128).
    let front = damage_feedback(128, 0, 20, view, 1_000);
    assert!(
        front.v_dmg_pitch < -9.0,
        "front hit must kick pitch negatively (got {})",
        front.v_dmg_pitch
    );
    assert!(
        front.damage_x.abs() < 0.1,
        "straight-ahead hit should have near-zero damage_x (got {})",
        front.damage_x
    );
    assert_eq!(front.damage_value, 10.0, "damage 20 clamps kick to 10.0");
    assert_eq!(front.damage_time_ms, 1_000, "timestamp preserved");

    // Hit from directly BEHIND (projectile moving +X => yaw = 0 deg => yaw_byte = 0).
    let back = damage_feedback(0, 0, 20, view, 1_100);
    assert!(
        back.v_dmg_pitch > 9.0,
        "rear hit must kick pitch positively (got {})",
        back.v_dmg_pitch
    );
    assert!(
        back.damage_x.abs() < 1e-4,
        "straight-behind hit should have zero damage_x (got {})",
        back.damage_x
    );

    // Hit from the LEFT (attacker at +Y shooting -Y => yaw ≈ 270 deg => yaw_byte = 191).
    let left = damage_feedback(191, 0, 20, view, 1_200);
    assert!(
        left.damage_x < 0.0,
        "left-side hit must produce negative damage_x (got {})",
        left.damage_x
    );
    assert_eq!(left.damage_x, -1.0, "pure left hit clamps damage_x to -1.0");
    assert!(
        left.v_dmg_roll > 9.0,
        "left-side hit must produce positive roll kick (got {})",
        left.v_dmg_roll
    );

    // Hit from the RIGHT (attacker at -Y shooting +Y => yaw ≈ 90 deg => yaw_byte = 64).
    let right = damage_feedback(64, 0, 20, view, 1_300);
    assert!(
        right.damage_x > 0.0,
        "right-side hit must produce positive damage_x (got {})",
        right.damage_x
    );
    assert_eq!(
        right.damage_x, 1.0,
        "pure right hit clamps damage_x to +1.0"
    );
    assert!(
        right.v_dmg_roll < -9.0,
        "right-side hit must produce negative roll kick (got {})",
        right.v_dmg_roll
    );

    // Hit from ABOVE (projectile travelling -Z => pitch = 90 deg => pitch_byte = 64).
    let above = damage_feedback(0, 64, 20, view, 1_400);
    assert_eq!(
        above.damage_y, 1.0,
        "damage from above clamps damage_y to +1.0"
    );

    // Hit from BELOW (projectile travelling +Z => pitch = 270 deg => pitch_byte = 191).
    let below = damage_feedback(0, 191, 20, view, 1_500);
    assert_eq!(
        below.damage_y, -1.0,
        "damage from below clamps damage_y to -1.0"
    );

    // Centered world damage (falling/lava): yaw_byte = 255, pitch_byte = 255.
    let world = damage_feedback(255, 255, 7, view, 1_600);
    assert_eq!(
        world,
        DamageKick {
            damage_x: 0.0,
            damage_y: 0.0,
            damage_value: 7.0,
            damage_time_ms: 1_600,
            v_dmg_pitch: -7.0,
            v_dmg_roll: 0.0,
        },
        "centered world damage must zero X/Y/roll and apply -kick pitch"
    );
}

#[test]
fn damage_feedback_clamping_health_scaling_and_rotated_view() {
    // Low damage clamps up to 5.0; huge damage clamps down to 10.0.
    let tiny = damage_feedback(128, 0, 1, [0.0; 3], 100);
    assert_eq!(tiny.damage_value, 5.0, "minimum kick clamps to 5.0");

    let huge = damage_feedback(128, 0, 500, [0.0; 3], 200);
    assert_eq!(huge.damage_value, 10.0, "maximum kick clamps to 10.0");

    // Health scaling: at 100 HP, scale = 40/100 = 0.4 => 20 * 0.4 = 8.0.
    let healthy = damage_feedback_with_health(255, 255, 20, 100, [0.0; 3], 300);
    assert!(
        (healthy.damage_value - 8.0).abs() < 1e-5,
        "20 dmg at 100 HP must scale to 8.0 (got {})",
        healthy.damage_value
    );

    // Rotated player facing +Y (`viewangles = [0, 90, 0]`):
    // Attacker at +X (shooting -X, yaw_byte = 128) is now to the player's RIGHT!
    let rotated_right = damage_feedback(128, 0, 20, [0.0, 90.0, 0.0], 400);
    assert!(
        rotated_right.damage_x > 0.5 && rotated_right.v_dmg_roll < -5.0,
        "with view yaw=90, hit from +X must project onto player's right (got {rotated_right:?})"
    );
}

#[test]
fn check_ammo_computes_weighted_thresholds_for_heavy_and_light_weapons() {
    let mut ps = PlayerState::default();

    // No weapons owned -> NoAmmo.
    assert_eq!(
        check_ammo(&ps),
        Some(FeedbackSound::NoAmmo),
        "zero owned weapons must report NoAmmo"
    );

    // Gauntlet only (skipped by loop) -> NoAmmo.
    ps.stats[STAT_WEAPONS] = 1 << WP_GAUNTLET;
    assert_eq!(
        check_ammo(&ps),
        Some(FeedbackSound::NoAmmo),
        "gauntlet-only loadout must report NoAmmo"
    );

    // Rocket launcher (heavy, weight 1000): 4 rockets => 4000 < 5000 => LowAmmo.
    ps.stats[STAT_WEAPONS] = 1 << WP_ROCKET_LAUNCHER;
    ps.ammo[WP_ROCKET_LAUNCHER] = 4;
    assert_eq!(
        check_ammo(&ps),
        Some(FeedbackSound::LowAmmo),
        "4 rockets (4000 ms) must report LowAmmo"
    );

    // 5 rockets => 5000 >= 5000 => None (sufficient).
    ps.ammo[WP_ROCKET_LAUNCHER] = 5;
    assert_eq!(
        check_ammo(&ps),
        None,
        "5 rockets (5000 ms) must suppress ammo warning"
    );

    // Machinegun (light, weight 200): 24 bullets => 4800 => LowAmmo; 25 => 5000 => None.
    ps.stats[STAT_WEAPONS] = 1 << WP_MACHINEGUN;
    ps.ammo[WP_MACHINEGUN] = 24;
    assert_eq!(
        check_ammo(&ps),
        Some(FeedbackSound::LowAmmo),
        "24 machinegun bullets (4800 ms) must report LowAmmo"
    );
    ps.ammo[WP_MACHINEGUN] = 25;
    assert_eq!(
        check_ammo(&ps),
        None,
        "25 machinegun bullets (5000 ms) must be sufficient"
    );

    // Combined weapons: 3 rail slugs (3000) + 10 machinegun rounds (2000) = 5000 => None.
    ps.stats[STAT_WEAPONS] = (1 << WP_RAILGUN) | (1 << WP_MACHINEGUN);
    ps.ammo[WP_RAILGUN] = 3;
    ps.ammo[WP_MACHINEGUN] = 10;
    assert_eq!(
        check_ammo(&ps),
        None,
        "combined weighted ammo reaching 5000 ms must be sufficient"
    );

    // Negative ammo (-1 = infinite) is skipped, matching C `if (ammo[i] < 0) continue;`.
    ps.stats[STAT_WEAPONS] = 1 << WP_SHOTGUN;
    ps.ammo[WP_SHOTGUN] = -1;
    assert_eq!(
        check_ammo(&ps),
        Some(FeedbackSound::NoAmmo),
        "negative ammo entries must be ignored"
    );
}

// ---------------------------------------------------------------------------
// 3. PlayerFeedbackState transition tests (`CG_TransitionPlayerState`)
// ---------------------------------------------------------------------------

#[test]
fn transition_detects_rewards_hit_beeps_and_queues_announcer_medals() {
    let mut state = PlayerFeedbackState::new();
    let old_ps = player_with_ample_ammo();
    let mut new_ps = old_ps;
    new_ps.persistant[PERS_HITS] = 1;
    new_ps.persistant[PERS_IMPRESSIVE_COUNT] = 1;
    new_ps.persistant[PERS_EXCELLENT_COUNT] = 1;
    new_ps.persistant[PERS_GAUNTLET_FRAG_COUNT] = 1;
    new_ps.persistant[PERS_CAPTURES] = 1;
    new_ps.persistant[PERS_DEFEND_COUNT] = 1;
    new_ps.persistant[PERS_ASSIST_COUNT] = 1;
    new_ps.persistant[PERS_PLAYEREVENTS] = PLAYEREVENT_DENIEDREWARD;

    let ev = state.transition_player_state(&old_ps, &new_ps, 1_000);
    for expected in [
        FeedbackSound::HitBeep,
        FeedbackSound::Capture,
        FeedbackSound::Impressive,
        FeedbackSound::Excellent,
        FeedbackSound::Humiliation,
        FeedbackSound::Defend,
        FeedbackSound::Assist,
        FeedbackSound::Denied,
    ] {
        assert!(
            ev.sounds.contains(&expected),
            "expected {expected:?} in transition sounds {:?}",
            ev.sounds
        );
    }

    assert_eq!(
        state.last_reward_counts.impressive, 1,
        "impressive counter tracked"
    );
    assert_eq!(
        state.last_reward_counts.excellent, 1,
        "excellent counter tracked"
    );
    assert_eq!(
        state.last_reward_counts.gauntlet, 1,
        "gauntlet counter tracked"
    );
    assert_eq!(
        state.pop_reward(),
        Some(FeedbackSound::Capture),
        "reward queue preserves FIFO order"
    );
    assert_eq!(
        state.pop_reward(),
        Some(FeedbackSound::Impressive),
        "second queued reward is Impressive"
    );

    // Friendly fire hit decreases `PERS_HITS` -> HitTeam, and HolyShit bit toggle -> HolyShit.
    let mut next_ps = new_ps;
    next_ps.persistant[PERS_HITS] = 0;
    next_ps.persistant[PERS_PLAYEREVENTS] ^= PLAYEREVENT_HOLYSHIT;
    let ev2 = state.transition_player_state(&new_ps, &next_ps, 1_500);
    assert!(
        ev2.sounds.contains(&FeedbackSound::HitTeam),
        "decreased PERS_HITS must emit HitTeam"
    );
    assert!(
        ev2.sounds.contains(&FeedbackSound::HolyShit),
        "toggled PLAYEREVENT_HOLYSHIT must emit HolyShit"
    );

    // Reward queue enforces MAX_REWARD_QUEUE cap.
    for _ in 0..20 {
        state.push_reward(FeedbackSound::Excellent);
    }
    assert_eq!(
        state.reward_queue.len(),
        MAX_REWARD_QUEUE,
        "reward queue must cap at MAX_REWARD_QUEUE"
    );
}

#[test]
fn transition_detects_lead_taken_tied_lost_and_respects_suppression_rules() {
    let mut state = PlayerFeedbackState::new();
    let mut ps0 = player_with_ample_ammo();
    ps0.persistant[PERS_RANK] = 1; // 2nd place

    // 2nd -> 1st => TakenLead.
    let mut ps1 = ps0;
    ps1.persistant[PERS_RANK] = 0;
    ps1.persistant[PERS_SCORE] = 5;
    let ev_take = state.transition_player_state(&ps0, &ps1, 2_000);
    assert_eq!(
        ev_take.sounds,
        vec![FeedbackSound::TakenLead],
        "moving to rank 0 must emit TakenLead"
    );
    assert_eq!(state.last_rank, 0, "last_rank updated");
    assert_eq!(state.last_score, 5, "last_score updated");

    // 1st -> tied for 1st => TiedLead.
    let mut ps2 = ps1;
    ps2.persistant[PERS_RANK] = RANK_TIED_FLAG;
    let ev_tie = state.transition_player_state(&ps1, &ps2, 2_500);
    assert_eq!(
        ev_tie.sounds,
        vec![FeedbackSound::TiedLead],
        "moving to RANK_TIED_FLAG must emit TiedLead"
    );

    // Tied for 1st -> 2nd => LostLead.
    let mut ps3 = ps2;
    ps3.persistant[PERS_RANK] = 1;
    let ev_lost_from_tie = state.transition_player_state(&ps2, &ps3, 3_000);
    assert_eq!(
        ev_lost_from_tie.sounds,
        vec![FeedbackSound::LostLead],
        "dropping from tied 1st to 2nd must emit LostLead"
    );

    // 2nd -> 3rd => no lead change sound.
    let mut ps4 = ps3;
    ps4.persistant[PERS_RANK] = 2;
    let ev_mid = state.transition_player_state(&ps3, &ps4, 3_500);
    assert!(
        ev_mid.sounds.is_empty(),
        "moving between non-leading ranks must not emit lead sounds"
    );

    // Reward on the same frame suppresses lead announcement (matching `if (!reward)` in C).
    let mut ps5 = ps4;
    ps5.persistant[PERS_RANK] = 0;
    ps5.persistant[PERS_EXCELLENT_COUNT] = 1;
    let ev_suppressed = state.transition_player_state(&ps4, &ps5, 4_000);
    assert!(
        ev_suppressed.sounds.contains(&FeedbackSound::Excellent)
            && !ev_suppressed.sounds.contains(&FeedbackSound::TakenLead),
        "medal reward on same transition must suppress lead change voice"
    );

    // Warmup phase suppresses lead changes.
    let mut warmup_state = PlayerFeedbackState::new().with_match_phase(MatchPhase::Warmup);
    let ev_warmup = warmup_state.transition_player_state(&ps0, &ps1, 4_500);
    assert!(
        ev_warmup.sounds.is_empty(),
        "warmup must suppress lead announcements"
    );

    // Team games suppress individual FFA lead announcements and enable CTF flag pickup cue.
    let mut ctf_state = PlayerFeedbackState::new().with_gametype(GT_CTF);
    let mut ctf_old = ps0;
    let mut ctf_new = ps1;
    ctf_new.powerups[PW_REDFLAG] = 999_999;
    let ev_ctf = ctf_state.transition_player_state(&ctf_old, &ctf_new, 5_000);
    assert!(
        !ev_ctf.sounds.contains(&FeedbackSound::TakenLead),
        "team/CTF modes must not emit FFA TakenLead"
    );
    assert!(
        ev_ctf.sounds.contains(&FeedbackSound::YouHaveFlag),
        "CTF flag powerup pickup must emit YouHaveFlag"
    );
    ctf_old.persistant[PERS_TEAM] = TEAM_SPECTATOR;
    let mut spec_new = ctf_old;
    spec_new.persistant[PERS_HITS] = 5;
    let ev_spec = ctf_state.transition_player_state(&ctf_old, &spec_new, 5_100);
    assert!(
        ev_spec.sounds.is_empty(),
        "spectators must not receive local combat sounds"
    );
}

#[test]
fn transition_tracks_ammo_warning_hysteresis_without_spam() {
    let mut state = PlayerFeedbackState::new();
    let full = player_with_ample_ammo();

    let ev0 = state.transition_player_state(&full, &full, 1_000);
    assert_eq!(ev0.ammo_warning, None, "ample ammo produces no warning");
    assert_eq!(
        state.last_ammo_warning,
        AmmoWarningLevel::Sufficient,
        "state tracks Sufficient"
    );

    // Drop to low ammo -> emits LowAmmo once.
    let mut low = full;
    low.ammo[WP_MACHINEGUN] = 10;
    let ev1 = state.transition_player_state(&full, &low, 1_100);
    assert_eq!(
        ev1.ammo_warning,
        Some(FeedbackSound::LowAmmo),
        "transition to low ammo emits LowAmmo"
    );
    assert!(
        ev1.sounds.contains(&FeedbackSound::LowAmmo),
        "LowAmmo included in transition sounds"
    );
    assert_eq!(
        state.last_ammo_warning,
        AmmoWarningLevel::Low,
        "state tracks Low"
    );

    // Stay in low ammo -> must NOT spam LowAmmo.
    let mut lower = low;
    lower.ammo[WP_MACHINEGUN] = 5;
    let ev2 = state.transition_player_state(&low, &lower, 1_200);
    assert_eq!(
        ev2.ammo_warning, None,
        "staying in Low ammo must not re-trigger warning"
    );

    // Drop to 0 ammo -> emits NoAmmo once.
    let mut empty = lower;
    empty.ammo[WP_MACHINEGUN] = 0;
    let ev3 = state.transition_player_state(&lower, &empty, 1_300);
    assert_eq!(
        ev3.ammo_warning,
        Some(FeedbackSound::NoAmmo),
        "transition to 0 ammo emits NoAmmo"
    );
    assert_eq!(
        state.last_ammo_warning,
        AmmoWarningLevel::Empty,
        "state tracks Empty"
    );

    // Refill back to ample -> clears warning without sound, re-arming hysteresis.
    let ev4 = state.transition_player_state(&empty, &full, 1_400);
    assert_eq!(ev4.ammo_warning, None, "refilling ammo emits no warning");
    assert_eq!(
        state.last_ammo_warning,
        AmmoWarningLevel::Sufficient,
        "hysteresis resets to Sufficient"
    );
}

#[test]
fn transition_deduplicates_event_sequence_and_detects_changed_predictions() {
    let mut state = PlayerFeedbackState::new();
    let old_ps = player_with_ample_ammo();
    let mut new_ps = old_ps;
    new_ps.event_sequence = 2;
    new_ps.events = [14, 23]; // e.g., EV_JUMP (14), EV_FIRE_WEAPON (23)
    new_ps.event_parms = [0, 7];
    new_ps.external_event = 0x0029 | 0x0100; // EV_PLAYER_TELEPORT_IN (41) with toggle bit
    new_ps.external_event_parm = 3;

    // First transition emits both predictable events and the external event.
    let ev1 = state.transition_player_state(&old_ps, &new_ps, 1_000);
    assert_eq!(
        ev1.events.len(),
        3,
        "expected 1 external + 2 predictable events (got {:?})",
        ev1.events
    );
    assert_eq!(
        ev1.events[0].source,
        PlayerEventSource::External,
        "external event emitted first"
    );
    assert_eq!(
        ev1.events[0].event, 41,
        "EV_EVENT_BITS must be masked off base event ID"
    );
    assert_eq!(
        ev1.events[1].source,
        PlayerEventSource::Predictable { sequence: 0 },
        "sequence 0 emitted in order"
    );
    assert_eq!(ev1.events[1].event, 14, "seq 0 event ID");
    assert_eq!(
        ev1.events[2].source,
        PlayerEventSource::Predictable { sequence: 1 },
        "sequence 1 emitted in order"
    );
    assert_eq!(ev1.events[2].event, 23, "seq 1 event ID");
    assert_eq!(ev1.events[2].parm, 7, "seq 1 event parm");
    assert_eq!(
        state.last_event_sequence, 2,
        "last_event_sequence must advance to 2"
    );

    // Re-running with the EXACT SAME `(old_ps, new_ps)` must de-duplicate everything!
    let ev_dup = state.transition_player_state(&old_ps, &new_ps, 1_050);
    assert!(
        ev_dup.events.is_empty(),
        "re-processing the same event_sequence must emit zero duplicate events (got {:?})",
        ev_dup.events
    );

    // Advancing sequence 2 -> 3 emits ONLY seq 2 (ring buffer slot 0).
    let mut ps3 = new_ps;
    ps3.event_sequence = 3;
    ps3.events[0] = 6; // EV_STEP_4
    ps3.event_parms[0] = 9;
    let ev3 = state.transition_player_state(&new_ps, &ps3, 1_100);
    assert_eq!(ev3.events.len(), 1, "only new sequence 2 should fire");
    assert_eq!(
        ev3.events[0].source,
        PlayerEventSource::Predictable { sequence: 2 },
        "sequence 2 emitted"
    );
    assert_eq!(ev3.events[0].event, 6, "seq 2 event ID");
    assert_eq!(ev3.events[0].parm, 9, "seq 2 parm");
    assert_eq!(state.last_event_sequence, 3, "last_event_sequence == 3");

    // Server overrides previously predicted event at sequence 2 (same event_sequence = 3).
    let mut ps3_corrected = ps3;
    ps3_corrected.events[0] = 10; // EV_FALL_SHORT replaces EV_STEP_4
    let ev_corr = state.transition_player_state(&ps3, &ps3_corrected, 1_150);
    assert_eq!(
        ev_corr.events.len(),
        1,
        "changed predictable event in ring window must re-emit"
    );
    assert_eq!(
        ev_corr.events[0].event, 10,
        "corrected event ID must be dispatched"
    );
}

#[test]
fn transition_handles_damage_pain_and_duck_viewheight() {
    let mut state = PlayerFeedbackState::new();
    let old_ps = player_with_ample_ammo();
    let mut new_ps = old_ps;
    new_ps.damage_event = 1;
    new_ps.damage_yaw = 64; // hit from right
    new_ps.damage_pitch = 0;
    new_ps.damage_count = 30;
    new_ps.stats[STAT_HEALTH] = 70; // < 75 -> Pain75
    new_ps.viewheight = 12; // crouched from 0 -> +12

    let ev = state.transition_player_state(&old_ps, &new_ps, 2_000);
    let Some(kick) = ev.damage_kick else {
        panic!("damage_event increment with damage_count > 0 must yield a DamageKick");
    };
    assert!(
        kick.damage_x > 0.0,
        "hit from right yields positive damage_x"
    );
    assert_eq!(
        state.last_attacker_time, 2_000,
        "attacker time recorded on damage"
    );
    assert_eq!(state.last_damage_event, 1, "damage_event tracked");
    assert!(
        ev.sounds.contains(&FeedbackSound::Pain75),
        "drop to 70 HP must trigger Pain75"
    );
    assert_eq!(ev.duck_change, Some(12), "viewheight delta reported");

    // Pain cooldown (< 500 ms) suppresses rapid second pain sound.
    let mut rapid_ps = new_ps;
    rapid_ps.stats[STAT_HEALTH] = 40;
    let ev_rapid = state.transition_player_state(&new_ps, &rapid_ps, 2_300);
    assert!(
        !ev_rapid.sounds.contains(&FeedbackSound::Pain50),
        "pain within 500 ms cooldown must be suppressed"
    );

    // After 500 ms, pain fires with appropriate health tier.
    let mut later_ps = rapid_ps;
    later_ps.stats[STAT_HEALTH] = 20;
    let ev_later = state.transition_player_state(&rapid_ps, &later_ps, 2_600);
    assert!(
        ev_later.sounds.contains(&FeedbackSound::Pain25),
        "drop to 20 HP after cooldown must trigger Pain25"
    );
    assert_eq!(
        pain_sound_for_health(90),
        FeedbackSound::Pain100,
        "health >= 75 maps to Pain100"
    );
}

#[test]
fn transition_handles_respawn_follow_intermission_and_timelimit() {
    let mut state = PlayerFeedbackState::new();
    let base_ps = player_with_ample_ammo();

    // Respawn sets respawned, teleported, selected_weapon, and Respawn sound.
    let mut respawn_ps = base_ps;
    respawn_ps.persistant[PERS_SPAWN_COUNT] = 1;
    respawn_ps.weapon = 2;
    let ev_respawn = state.transition_player_state(&base_ps, &respawn_ps, 3_000);
    assert!(
        ev_respawn.respawned,
        "PERS_SPAWN_COUNT change sets respawned"
    );
    assert!(ev_respawn.teleported, "respawn sets teleported");
    assert_eq!(
        ev_respawn.selected_weapon,
        Some(2),
        "respawn selects server weapon"
    );
    assert!(
        ev_respawn.sounds.contains(&FeedbackSound::Respawn),
        "respawn emits Respawn cue"
    );

    // Follow-target client switch suppresses false transitions.
    let mut followed_ps = respawn_ps;
    followed_ps.client_num = 5;
    followed_ps.persistant[PERS_EXCELLENT_COUNT] = 9;
    followed_ps.damage_event = 77;
    followed_ps.damage_count = 50;
    let ev_follow = state.transition_player_state(&respawn_ps, &followed_ps, 3_500);
    assert!(ev_follow.teleported, "follow switch sets teleported");
    assert!(
        ev_follow.damage_kick.is_none(),
        "follow switch suppresses spurious damage kick"
    );
    assert!(
        !ev_follow.sounds.contains(&FeedbackSound::Excellent),
        "follow switch suppresses spurious awards"
    );

    // Intermission pm_type suppresses local combat sounds.
    let mut inter_ps = followed_ps;
    inter_ps.pm_type = PM_INTERMISSION;
    inter_ps.persistant[PERS_HITS] += 1;
    let ev_inter = state.transition_player_state(&followed_ps, &inter_ps, 4_000);
    assert!(
        ev_inter.sounds.is_empty(),
        "PM_INTERMISSION suppresses combat sounds"
    );

    // Timelimit warnings (10-minute match): 5 min -> 1 min -> sudden death, each once.
    assert_eq!(
        state.check_timelimit_warning(4 * 60 * 1_000, 10),
        None,
        "4 min elapsed in 10 min match has no warning"
    );
    assert_eq!(
        state.check_timelimit_warning(5 * 60 * 1_000 + 1, 10),
        Some(FeedbackSound::FiveMinuteWarning),
        "5 min remaining emits FiveMinuteWarning"
    );
    assert_eq!(
        state.check_timelimit_warning(6 * 60 * 1_000, 10),
        None,
        "5 min warning does not repeat"
    );
    assert_eq!(
        state.check_timelimit_warning(9 * 60 * 1_000 + 1, 10),
        Some(FeedbackSound::OneMinuteWarning),
        "1 min remaining emits OneMinuteWarning"
    );
    assert_eq!(
        state.check_timelimit_warning((10 * 60 + 3) * 1_000, 10),
        Some(FeedbackSound::SuddenDeath),
        "past timelimit + 2s emits SuddenDeath"
    );
    assert_eq!(
        state.last_timelimit_warning, 7,
        "all three timelimit warning bits set"
    );

    // Warmup countdown cues and asset paths.
    assert_eq!(
        PlayerFeedbackState::warmup_countdown_sound(3),
        Some(FeedbackSound::Count3),
        "3s -> Count3"
    );
    assert_eq!(
        PlayerFeedbackState::warmup_countdown_sound(2),
        Some(FeedbackSound::Count2),
        "2s -> Count2"
    );
    assert_eq!(
        PlayerFeedbackState::warmup_countdown_sound(1),
        Some(FeedbackSound::Count1),
        "1s -> Count1"
    );
    assert_eq!(
        PlayerFeedbackState::warmup_countdown_sound(0),
        Some(FeedbackSound::Fight),
        "0s -> Fight"
    );
    assert!(
        FeedbackSound::Excellent
            .sound_path()
            .ends_with("excellent.wav"),
        "sound_path points to authentic Q3A wav asset"
    );
}

// ---------------------------------------------------------------------------
// 4. Level loading information screen tests (`cg_info.c`)
// ---------------------------------------------------------------------------

#[test]
fn loading_screen_info_parses_serverinfo_and_systeminfo() {
    let serverinfo = concat!(
        "\\mapname\\q3dm17",
        "\\message\\The Longest Yard",
        "\\g_gametype\\0",
        "\\fraglimit\\20",
        "\\capturelimit\\8",
        "\\timelimit\\15",
        "\\g_motd\\Welcome to Arena!",
        "\\sv_hostname\\^1Quake ^3III ^7Server",
    );
    let systeminfo = "\\sv_pure\\1\\sv_cheats\\0";

    let info = LoadingScreenInfo::from_serverinfo(serverinfo, systeminfo);
    assert_eq!(info.map_name, "q3dm17", "map_name parsed");
    assert_eq!(info.long_name, "The Longest Yard", "long_name parsed");
    assert_eq!(info.gametype, GT_FFA, "gametype parsed");
    assert_eq!(info.frag_limit, 20, "frag_limit parsed");
    assert_eq!(info.capture_limit, 8, "capture_limit parsed");
    assert_eq!(info.time_limit, 15, "time_limit parsed");
    assert_eq!(info.motd, "Welcome to Arena!", "motd parsed");
    assert!(info.pure_server, "sv_pure=1 sets pure_server true");
    assert_eq!(
        info.hostname, "Quake III Server",
        "color escapes must be stripped from sv_hostname"
    );
    assert_eq!(
        info.levelshot_shader, "levelshots/q3dm17.tga",
        "levelshot shader formatted from mapname"
    );
    assert_eq!(
        info.gametype_name(),
        "Free For All",
        "FFA gametype label matches Q3A"
    );

    // Missing mapname falls back to unknownmap, sv_pure=0 sets pure_server false.
    let empty = LoadingScreenInfo::from_serverinfo("", "\\sv_pure\\0");
    assert_eq!(
        empty.levelshot_shader, "menu/art/unknownmap",
        "missing mapname falls back to menu/art/unknownmap"
    );
    assert!(!empty.pure_server, "sv_pure=0 sets pure_server false");
    assert_eq!(
        gametype_display_name(GT_TEAM),
        "Team Deathmatch",
        "GT_TEAM label"
    );
    assert_eq!(
        gametype_display_name(GT_CTF),
        "Capture The Flag",
        "GT_CTF label"
    );
    assert_eq!(
        gametype_display_name(99),
        "Unknown Gametype",
        "unknown gametype fallback"
    );
}

#[test]
fn draw_loading_screen_renders_levelshot_detail_backdrop_and_ffa_text() {
    let info = LoadingScreenInfo::from_serverinfo(
        concat!(
            "\\mapname\\q3dm17",
            "\\message\\The Longest Yard",
            "\\g_gametype\\0",
            "\\fraglimit\\20",
            "\\capturelimit\\8",
            "\\timelimit\\15",
            "\\g_motd\\Good luck!",
            "\\sv_hostname\\^2FragFest",
        ),
        "\\sv_pure\\1",
    );

    let levelshot = QHandle::new(10);
    let detail = QHandle::new(20);
    let bigchars = QHandle::new(30);
    let white = QHandle::new(40);
    let mut renderer = MockRefExport::default();

    draw_loading_screen(
        &info,
        levelshot,
        detail,
        bigchars,
        white,
        1280,
        960,
        &mut renderer,
    );

    assert!(
        renderer.pics.len() > 20,
        "loading screen must emit background quads and glyph quads"
    );

    // Call 0: full-screen levelshot with (0, 0, 1, 1) UVs.
    let shot_call = renderer.pics[0];
    assert_eq!(shot_call.shader, levelshot, "first draw is levelshot");
    assert_eq!(
        (shot_call.x, shot_call.y, shot_call.w, shot_call.h),
        (0.0, 0.0, 1280.0, 960.0),
        "levelshot covers full viewport"
    );
    assert_eq!(
        (shot_call.s1, shot_call.t1, shot_call.s2, shot_call.t2),
        (0.0, 0.0, 1.0, 1.0),
        "levelshot uses 0..1 UVs"
    );

    // Call 1: full-screen detail overlay tiled (0, 0, 2.5, 2.0).
    let detail_call = renderer.pics[1];
    assert_eq!(detail_call.shader, detail, "second draw is detail overlay");
    assert_eq!(
        (
            detail_call.s1,
            detail_call.t1,
            detail_call.s2,
            detail_call.t2
        ),
        (0.0, 0.0, 2.5, 2.0),
        "detail overlay uses Q3A 2.5x2.0 tiling"
    );

    // Call 2: translucent white backdrop panel.
    let panel_call = renderer.pics[2];
    assert_eq!(
        panel_call.shader, white,
        "third draw is translucent backdrop"
    );

    // Foreground text decoded from bigchars glyphs (spaces are not emitted as quads).
    let decoded_text = renderer.decode_foreground_text(bigchars);
    for expected in [
        "Loading...q3dm17",
        "FragFest",
        "PureServer",
        "Goodluck!",
        "TheLongestYard",
        "FreeForAll",
        "timelimit15",
        "fraglimit20",
    ] {
        assert!(
            decoded_text.contains(expected),
            "expected '{expected}' in rendered loading text '{decoded_text}'"
        );
    }
    assert!(
        !decoded_text.contains("capturelimit"),
        "FFA loading screen must not show capturelimit"
    );
    assert_eq!(
        renderer.color_history.last().copied(),
        Some(None),
        "draw_loading_screen must restore renderer color to None"
    );
}

#[test]
fn draw_loading_screen_renders_ctf_capturelimit_and_fallbacks() {
    let ctf_info = LoadingScreenInfo::from_serverinfo(
        "\\mapname\\q3ctf1\\g_gametype\\4\\fraglimit\\50\\capturelimit\\8\\timelimit\\20",
        "\\sv_pure\\0",
    );
    let levelshot = QHandle::new(1);
    let detail = QHandle::new(2);
    let bigchars = QHandle::new(3);
    let white = QHandle::new(4);
    let mut renderer = MockRefExport::default();

    draw_loading_screen(
        &ctf_info,
        levelshot,
        detail,
        bigchars,
        white,
        640,
        480,
        &mut renderer,
    );
    let decoded_text = renderer.decode_foreground_text(bigchars);
    assert!(
        decoded_text.contains("CaptureTheFlag"),
        "CTF screen shows Capture The Flag (got '{decoded_text}')"
    );
    assert!(
        decoded_text.contains("capturelimit8"),
        "CTF screen shows capturelimit 8 (got '{decoded_text}')"
    );
    assert!(
        !decoded_text.contains("fraglimit"),
        "CTF screen must not display fraglimit"
    );
    assert!(
        !decoded_text.contains("PureServer"),
        "non-pure server must not display Pure Server"
    );

    // Fallback when levelshot is invalid and map_name is empty.
    let empty_info = LoadingScreenInfo::default();
    let mut fallback_renderer = MockRefExport::default();
    draw_loading_screen(
        &empty_info,
        QHandle::INVALID,
        QHandle::INVALID,
        bigchars,
        white,
        640,
        480,
        &mut fallback_renderer,
    );
    assert_eq!(
        fallback_renderer.pics[0].shader, white,
        "invalid levelshot falls back to full-screen black quad via white shader"
    );
    let fallback_text = fallback_renderer.decode_foreground_text(bigchars);
    assert!(
        fallback_text.contains("Awaitingsnapshot..."),
        "empty map_name displays Awaiting snapshot... (got '{fallback_text}')"
    );

    // Zero or negative viewport dimensions draw nothing.
    let mut zero_renderer = MockRefExport::default();
    draw_loading_screen(
        &ctf_info,
        levelshot,
        detail,
        bigchars,
        white,
        0,
        480,
        &mut zero_renderer,
    );
    assert!(
        zero_renderer.pics.is_empty(),
        "zero-width viewport must emit no draw calls"
    );
}
