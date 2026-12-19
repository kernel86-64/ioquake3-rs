use std::path::Path;

use ioq3_cgame::cg_weapons::{
    ANIM_TOGGLEBIT, AnimParseError, AnimationDef, CgameEffect, DEFAULT_SWING_SPEED,
    EV_BULLET_HIT_FLESH, EV_BULLET_HIT_WALL, EV_CHANGE_WEAPON, EV_DEATH1, EV_DEATH2, EV_DEATH3,
    EV_EVENT_BIT1, EV_EVENT_BIT2, EV_FALL_FAR, EV_FALL_MEDIUM, EV_FALL_SHORT, EV_FIRE_WEAPON,
    EV_FOOTSPLASH, EV_FOOTSTEP, EV_FOOTSTEP_METAL, EV_FOOTWADE, EV_GIB_PLAYER,
    EV_GLOBAL_ITEM_PICKUP, EV_ITEM_PICKUP, EV_JUMP, EV_JUMP_PAD, EV_MISSILE_HIT, EV_MISSILE_MISS,
    EV_MISSILE_MISS_METAL, EV_NOAMMO, EV_NONE, EV_PAIN, EV_PLAYER_TELEPORT_IN,
    EV_PLAYER_TELEPORT_OUT, EV_RAILTRAIL, EV_SHOTGUN, EV_SWIM, EV_WATER_CLEAR, EV_WATER_LEAVE,
    EV_WATER_TOUCH, EV_WATER_UNDER, EntityEventKind, FootstepKind, Gender, LAND_DEFLECT_TIME_MS,
    LAND_RETURN_TIME_MS, LerpFrame, MAX_ANIMATIONS, NUM_BASE_WEAPONS, PAIN_TWITCH_TIME_MS,
    PainTwitch, PainTwitchDirection, PlayerAnglesInput, PlayerAnim, PlayerAnimationConfig,
    PlayerLifeState, SwingState, WEAPON_VISUAL_TABLE, WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER,
    WP_LIGHTNING, WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
    apply_view_weapon_offset, calculate_weapon_bob_origin, calculate_weapon_position,
    compute_player_angles, dispatch_entity_event, map_torso_to_weapon_frame, parse_animation_cfg,
    swing_angles, weapon_visual_info,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::q_math::{AXIS_DEFAULT, angle_subtract, byte_to_dir, dir_to_byte};

const PAK0_PATH: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3/pak0.pk3";

const SAMPLE_ANIMATION_CFG: &str = r"
// Synthetic Quake III Arena animation.cfg modeled on Sarge
sex m
headoffset 1.5 -2.0 3.25
footsteps boot
fixedlegs
fixedtorso

/* block comment before table */
0   30  0   20  // BOTH_DEATH1
29  1   0   20  // BOTH_DEAD1
30  30  0   20  // BOTH_DEATH2
59  1   0   20  // BOTH_DEAD2
60  30  0   20  // BOTH_DEATH3
89  1   0   20  // BOTH_DEAD3

90  40  0   18  // TORSO_GESTURE
130 6   0   15  // TORSO_ATTACK
136 6   0   15  // TORSO_ATTACK2
142 5   0   20  // TORSO_DROP
147 4   0   20  // TORSO_RAISE
151 1   0   15  // TORSO_STAND
152 1   0   15  // TORSO_STAND2

153 8   8   20  // LEGS_WALKCR
161 12  12  20  // LEGS_WALK
173 11  11  21  // LEGS_RUN
184 -10 10  20  // LEGS_BACK (reversed negative frame count test)
194 10  10  15  // LEGS_SWIM
204 10  0   18  // LEGS_JUMP
214 6   0   20  // LEGS_LAND
220 8   0   15  // LEGS_JUMPB
228 1   0   15  // LEGS_LANDB
229 10  10  15  // LEGS_IDLE
239 8   8   15  // LEGS_IDLECR
247 7   7   0   // LEGS_TURN (fps == 0 clamps to 1)
";

fn parse_sample_cfg() -> PlayerAnimationConfig {
    match parse_animation_cfg(SAMPLE_ANIMATION_CFG) {
        Ok(cfg) => cfg,
        Err(err) => panic!("sample animation.cfg must parse cleanly: {err}"),
    }
}

fn open_paks_if_present() -> Option<PakSet> {
    if !Path::new(PAK0_PATH).exists() {
        return None;
    }
    match PakSet::open(Path::new(DEFAULT_BASEDIR)) {
        Ok(paks) => Some(paks),
        Err(err) => panic!("failed to open {DEFAULT_BASEDIR}: {err}"),
    }
}

fn read_pak_text(paks: &PakSet, entry: &str) -> String {
    let bytes = match paks.read_file(entry) {
        Ok(Some(data)) => data,
        Ok(None) => panic!("missing expected entry {entry} in baseq3 pk3s"),
        Err(err) => panic!("failed to read {entry} from baseq3 pk3s: {err}"),
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

fn assert_approx(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual}"
    );
}

#[test]
fn parse_synthetic_animation_cfg_directives_skip_reversed_and_zero_fps() {
    let cfg = parse_sample_cfg();
    assert_eq!(cfg.sex, Gender::Male, "sex directive");
    assert_eq!(cfg.footsteps, FootstepKind::Boot, "footsteps directive");
    assert_eq!(cfg.head_offset, [1.5, -2.0, 3.25], "headoffset directive");
    assert!(cfg.fixed_legs, "fixedlegs directive");
    assert!(cfg.fixed_torso, "fixedtorso directive");

    // Torso gesture starts at 90; raw LEGS_WALKCR is 153 -> skip = 63.
    let gesture = cfg.animation(PlayerAnim::TorsoGesture);
    assert_eq!(gesture.first_frame, 90, "TORSO_GESTURE first_frame");
    assert_eq!(gesture.num_frames, 40, "TORSO_GESTURE num_frames");
    assert_eq!(gesture.frame_lerp_ms, 55, "1000 / 18 truncates to 55 ms");

    let walkcr = cfg.animation(PlayerAnim::LegsWalkCr);
    assert_eq!(
        walkcr.first_frame, 90,
        "LEGS_WALKCR first_frame adjusted by skip=63"
    );
    assert_eq!(walkcr.num_frames, 8, "LEGS_WALKCR num_frames");
    assert_eq!(walkcr.loop_frames, 8, "LEGS_WALKCR loop_frames");
    assert_eq!(walkcr.frame_lerp_ms, 50, "1000 / 20 = 50 ms");

    let run = cfg.animation(PlayerAnim::LegsRun);
    assert_eq!(run.first_frame, 173 - 63, "LEGS_RUN adjusted first_frame");
    assert_eq!(run.frame_lerp_ms, 47, "1000 / 21 truncates to 47 ms");

    let back = cfg.animation(PlayerAnim::LegsBack);
    assert_eq!(back.first_frame, 184 - 63, "LEGS_BACK adjusted first_frame");
    assert_eq!(back.num_frames, 10, "negative num_frames becomes positive");
    assert!(back.reversed, "negative num_frames sets reversed flag");

    let turn = cfg.animation(PlayerAnim::LegsTurn);
    assert_eq!(turn.first_frame, 247 - 63, "LEGS_TURN adjusted first_frame");
    assert_eq!(
        turn.frame_lerp_ms, 1000,
        "fps == 0 clamps to 1 fps (1000 ms)"
    );
    assert_eq!(
        turn.initial_lerp_ms, 1000,
        "initial_lerp_ms matches frame_lerp_ms"
    );
}

#[test]
fn parse_animation_cfg_reports_errors_on_malformed_inputs() {
    let empty_err = parse_animation_cfg("");
    assert_eq!(
        empty_err,
        Err(AnimParseError::UnexpectedEof {
            animation_index: 0,
            field: "first_frame",
        }),
        "empty input must report UnexpectedEof on animation 0"
    );

    let truncated_row = parse_animation_cfg("0 30 0\n");
    assert_eq!(
        truncated_row,
        Err(AnimParseError::UnexpectedEof {
            animation_index: 0,
            field: "fps",
        }),
        "missing fps must report UnexpectedEof"
    );

    let bad_num = parse_animation_cfg("0 thirty 0 20\n");
    assert_eq!(
        bad_num,
        Err(AnimParseError::InvalidNumber {
            field: "num_frames",
            token: "thirty".to_string(),
        }),
        "non-numeric num_frames must report InvalidNumber"
    );

    let bad_headoffset = parse_animation_cfg("headoffset 1 2\n");
    assert_eq!(
        bad_headoffset,
        Err(AnimParseError::IncompleteHeadOffset),
        "two-component headoffset must report IncompleteHeadOffset"
    );

    let missing_sex = parse_animation_cfg("sex\n");
    assert_eq!(
        missing_sex,
        Err(AnimParseError::MissingDirectiveValue { directive: "sex" }),
        "bare sex directive must report MissingDirectiveValue"
    );

    let missing_footsteps = parse_animation_cfg("footsteps\n");
    assert_eq!(
        missing_footsteps,
        Err(AnimParseError::MissingDirectiveValue {
            directive: "footsteps",
        }),
        "bare footsteps directive must report MissingDirectiveValue"
    );
}

#[test]
fn parse_real_pak0_player_animation_cfgs_and_verify_legs_skip() {
    let Some(pak) = open_paks_if_present() else {
        return;
    };

    // Expected values independently read from baseq3/pak0.pk3 animation.cfg files.
    let cases = [
        (
            "models/players/sarge/animation.cfg",
            Gender::Male,
            FootstepKind::Normal,
            [0.0_f32, 0.0, 0.0],
            90_i32,  // TORSO_GESTURE first_frame
            153_i32, // raw LEGS_WALKCR -> skip = 63
            247_i32, // raw LEGS_TURN -> adjusted = 184
        ),
        (
            "models/players/visor/animation.cfg",
            Gender::Male,
            FootstepKind::Normal,
            [0.0_f32, 0.0, 0.0],
            90,
            153,
            240,
        ),
        (
            "models/players/major/animation.cfg",
            Gender::Female,
            FootstepKind::Boot,
            [0.0_f32, 0.0, 0.0],
            95,
            155,
            265,
        ),
        (
            "models/players/anarki/animation.cfg",
            Gender::Male,
            FootstepKind::Energy,
            [-3.0_f32, 0.0, 0.0],
            83,
            146,
            294,
        ),
        (
            "models/players/crash/animation.cfg",
            Gender::Female,
            FootstepKind::Normal,
            [-4.0_f32, 0.0, 0.0],
            70,
            133,
            254,
        ),
    ];

    for (entry, expected_sex, expected_steps, expected_head, gesture_first, raw_walkcr, raw_turn) in
        cases
    {
        let text = read_pak_text(&pak, entry);
        let cfg = match parse_animation_cfg(&text) {
            Ok(cfg) => cfg,
            Err(err) => panic!("failed to parse {entry}: {err}"),
        };
        assert_eq!(cfg.sex, expected_sex, "{entry}: sex mismatch");
        assert_eq!(cfg.footsteps, expected_steps, "{entry}: footsteps mismatch");
        assert_eq!(
            cfg.head_offset, expected_head,
            "{entry}: head_offset mismatch"
        );

        let skip = raw_walkcr - gesture_first;
        assert_eq!(
            cfg.animation(PlayerAnim::TorsoGesture).first_frame,
            gesture_first,
            "{entry}: TORSO_GESTURE first_frame"
        );
        assert_eq!(
            cfg.animation(PlayerAnim::LegsWalkCr).first_frame,
            gesture_first,
            "{entry}: LEGS_WALKCR first_frame must align to TORSO_GESTURE after skip={skip}"
        );
        assert_eq!(
            cfg.animation(PlayerAnim::LegsTurn).first_frame,
            raw_turn - skip,
            "{entry}: LEGS_TURN first_frame adjusted by skip={skip}"
        );
        for anim in PlayerAnim::ALL {
            let def = cfg.animation(anim);
            assert!(
                def.num_frames > 0 && def.frame_lerp_ms > 0,
                "{entry}: {anim:?} must have positive num_frames and frame_lerp_ms"
            );
        }
    }
}

#[test]
fn parse_all_23_pak0_player_models_animation_cfgs() {
    let Some(pak) = open_paks_if_present() else {
        return;
    };

    let all_models = [
        ("anarki", Gender::Male, FootstepKind::Energy),
        ("biker", Gender::Male, FootstepKind::Boot),
        ("bitterman", Gender::Male, FootstepKind::Boot),
        ("bones", Gender::Male, FootstepKind::Normal),
        ("crash", Gender::Female, FootstepKind::Normal),
        ("doom", Gender::Male, FootstepKind::Normal),
        ("grunt", Gender::Male, FootstepKind::Normal),
        ("hunter", Gender::Female, FootstepKind::Normal),
        ("keel", Gender::Male, FootstepKind::Mech),
        ("klesk", Gender::Neuter, FootstepKind::Flesh),
        ("lucy", Gender::Female, FootstepKind::Boot),
        ("major", Gender::Female, FootstepKind::Boot),
        ("mynx", Gender::Female, FootstepKind::Normal),
        ("orbb", Gender::Neuter, FootstepKind::Flesh),
        ("ranger", Gender::Male, FootstepKind::Normal),
        ("razor", Gender::Male, FootstepKind::Boot),
        ("sarge", Gender::Male, FootstepKind::Normal),
        ("slash", Gender::Female, FootstepKind::Energy),
        ("sorlag", Gender::Female, FootstepKind::Flesh),
        ("tankjr", Gender::Neuter, FootstepKind::Mech),
        ("uriel", Gender::Male, FootstepKind::Flesh),
        ("visor", Gender::Male, FootstepKind::Normal),
        ("xaero", Gender::Male, FootstepKind::Flesh),
    ];

    for (model, expected_sex, expected_steps) in all_models {
        let entry = format!("models/players/{model}/animation.cfg");
        let text = read_pak_text(&pak, &entry);
        let cfg = match parse_animation_cfg(&text) {
            Ok(cfg) => cfg,
            Err(err) => panic!("failed to parse {entry}: {err}"),
        };
        assert_eq!(cfg.sex, expected_sex, "{model}: sex");
        assert_eq!(cfg.footsteps, expected_steps, "{model}: footsteps");
        assert_eq!(
            cfg.animation(PlayerAnim::LegsWalkCr).first_frame,
            cfg.animation(PlayerAnim::TorsoGesture).first_frame,
            "{model}: LEGS_WALKCR skip must align lower.md3 legs frames to TORSO_GESTURE start"
        );
    }
}

#[test]
fn lerp_frame_advances_smoothly_for_looping_animation_with_backlerp_in_unit_range() {
    let cfg = parse_sample_cfg();
    let run_anim = PlayerAnim::LegsRun.as_i32();
    let run_def = cfg.animation(PlayerAnim::LegsRun);
    let mut lf = LerpFrame::new();
    lf.clear(&cfg, run_anim, 1000);

    let mut seen_frames = Vec::new();
    let mut wrapped = false;
    for t in (1000..=2500).step_by(10) {
        lf.run_lerp_frame(&cfg, run_anim, t, 1.0);
        assert!(
            (0.0..=1.0).contains(&lf.backlerp),
            "backlerp out of 0.0..=1.0 at t={t}: {}",
            lf.backlerp
        );
        assert!(
            lf.frame >= run_def.first_frame && lf.frame < run_def.first_frame + run_def.num_frames,
            "looping frame {} out of range {}..{}",
            lf.frame,
            run_def.first_frame,
            run_def.first_frame + run_def.num_frames
        );
        if let Some(&prev) = seen_frames.last()
            && lf.frame < prev
        {
            wrapped = true;
        }
        if seen_frames.last().copied() != Some(lf.frame) {
            seen_frames.push(lf.frame);
        }
    }
    assert!(
        wrapped,
        "looping LEGS_RUN must wrap back to start over 1500 ms; frames={seen_frames:?}"
    );
    assert!(
        seen_frames.len() > usize::try_from(run_def.num_frames).unwrap_or(0),
        "looping LEGS_RUN must visit more than one full cycle"
    );
}

#[test]
fn lerp_frame_partial_loop_loops_only_trailing_frames() {
    // Anarki's LEGS_RUN has num_frames = 26, loop_frames = 22 -> loops frames [first+4 .. first+26).
    let mut cfg = parse_sample_cfg();
    cfg.animations[PlayerAnim::LegsRun.index()] = AnimationDef {
        first_frame: 100,
        num_frames: 10,
        loop_frames: 6,
        frame_lerp_ms: 50,
        initial_lerp_ms: 50,
        reversed: false,
        flipflop: false,
    };

    let run = PlayerAnim::LegsRun.as_i32();
    let mut lf = LerpFrame::new();
    lf.clear(&cfg, run, 0);

    // Step across 25 frames (1250 ms) in 25 ms increments so every frame boundary fires.
    let mut frames_after_first_pass = Vec::new();
    for t in (0..=1500).step_by(25) {
        lf.run_lerp_frame(&cfg, run, t, 1.0);
        assert!(
            (0.0..=1.0).contains(&lf.backlerp),
            "backlerp in range at t={t}"
        );
        if t >= 600 {
            frames_after_first_pass.push(lf.frame);
        }
    }

    assert!(
        frames_after_first_pass
            .iter()
            .all(|&f| (104..110).contains(&f)),
        "after initial 10 frames, partial loop must stay in 104..110; got {frames_after_first_pass:?}"
    );
}

#[test]
fn lerp_frame_non_looping_holds_final_frame_and_restarts_on_toggle_bit() {
    let cfg = parse_sample_cfg();
    let attack = PlayerAnim::TorsoAttack.as_i32();
    let attack_def = cfg.animation(PlayerAnim::TorsoAttack);
    let last_frame = attack_def.first_frame + attack_def.num_frames - 1;

    let mut lf = LerpFrame::new();
    lf.clear(&cfg, attack, 1000);

    // Advance well past the 6-frame * 66ms = 396ms duration.
    for t in (1000..=2000).step_by(20) {
        lf.run_lerp_frame(&cfg, attack, t, 1.0);
        assert!(
            (0.0..=1.0).contains(&lf.backlerp),
            "non-looping backlerp in 0.0..=1.0 at t={t}"
        );
    }
    assert_eq!(
        lf.frame, last_frame,
        "non-looping TORSO_ATTACK must hold on its final frame"
    );
    assert_approx(
        lf.backlerp,
        0.0,
        1e-5,
        "held non-looping frame must have backlerp == 0",
    );

    // Toggle ANIM_TOGGLEBIT to restart the exact same animation.
    let restarted = attack | ANIM_TOGGLEBIT;
    lf.run_lerp_frame(&cfg, restarted, 2020, 1.0);
    assert_eq!(
        lf.animation_number, restarted,
        "animation_number must record toggle bit"
    );
    assert_eq!(
        lf.frame, attack_def.first_frame,
        "toggle bit flip must restart animation at first_frame"
    );
    assert!(
        (0.0..=1.0).contains(&lf.backlerp),
        "restarted frame backlerp must stay in 0.0..=1.0"
    );
}

#[test]
fn lerp_frame_handles_reversed_flipflop_and_haste_speed_scale() {
    let mut cfg = parse_sample_cfg();

    // LEGS_BACK in sample cfg is reversed (num_frames = 10, reversed = true).
    let back = PlayerAnim::LegsBack.as_i32();
    let back_def = cfg.animation(PlayerAnim::LegsBack);
    let mut lf = LerpFrame::new();
    lf.clear(&cfg, back, 0);
    lf.run_lerp_frame(&cfg, back, 50, 1.0);
    assert_eq!(
        lf.frame,
        back_def.first_frame + back_def.num_frames - 1,
        "reversed animation starts at last frame of range"
    );
    lf.run_lerp_frame(&cfg, back, 100, 1.0);
    assert_eq!(
        lf.frame,
        back_def.first_frame + back_def.num_frames - 2,
        "reversed animation steps downward"
    );

    // Flipflop animation oscillates forward then backward.
    cfg.animations[PlayerAnim::TorsoGesture.index()] = AnimationDef {
        first_frame: 200,
        num_frames: 4,
        loop_frames: 0,
        frame_lerp_ms: 50,
        initial_lerp_ms: 50,
        reversed: false,
        flipflop: true,
    };
    let gesture = PlayerAnim::TorsoGesture.as_i32();
    let mut ff = LerpFrame::new();
    ff.clear(&cfg, gesture, 0);
    let mut seq = Vec::new();
    for step in 1..=9 {
        ff.run_lerp_frame(&cfg, gesture, step * 50, 1.0);
        seq.push(ff.frame);
    }
    assert_eq!(
        seq,
        vec![200, 201, 202, 203, 203, 202, 201, 200, 200],
        "flipflop animation must go forward 0..3 then reverse 3..0 and hold"
    );

    // Haste (1.5x) advances farther than normal (1.0x) over the same elapsed time.
    let run = PlayerAnim::LegsRun.as_i32();
    let mut normal_lf = LerpFrame::new();
    let mut haste_lf = LerpFrame::new();
    normal_lf.clear(&cfg, run, 0);
    haste_lf.clear(&cfg, run, 0);
    for t in (0..=250).step_by(50) {
        normal_lf.run_lerp_frame(&cfg, run, t, 1.0);
        haste_lf.run_lerp_frame(&cfg, run, t, 1.5);
    }
    assert!(
        haste_lf.frame > normal_lf.frame,
        "1.5x speed_scale must advance farther than 1.0x ({} vs {})",
        haste_lf.frame,
        normal_lf.frame
    );
}

#[test]
fn swing_angles_respects_dead_zone_converges_and_clamps_across_wrap() {
    // 1. Inside swing_tolerance while Idle -> no movement.
    let mut angle = 100.0_f32;
    let mut state = SwingState::Idle;
    swing_angles(
        120.0,
        25.0,
        90.0,
        DEFAULT_SWING_SPEED,
        &mut angle,
        &mut state,
        0.05,
    );
    assert_eq!(state, SwingState::Idle, "within tolerance stays Idle");
    assert_approx(angle, 100.0, 1e-4, "within tolerance angle unchanged");

    // 2. Outside swing_tolerance -> begins swinging and settles at destination.
    swing_angles(
        140.0,
        25.0,
        90.0,
        DEFAULT_SWING_SPEED,
        &mut angle,
        &mut state,
        0.02,
    );
    assert_eq!(
        state,
        SwingState::Swinging,
        "delta 40 > 25 must start swinging"
    );
    assert!(
        angle > 100.0 && angle < 140.0,
        "angle must advance toward 140: got {angle}"
    );
    for _ in 0..40 {
        swing_angles(
            140.0,
            25.0,
            90.0,
            DEFAULT_SWING_SPEED,
            &mut angle,
            &mut state,
            0.02,
        );
    }
    assert_eq!(
        state,
        SwingState::Idle,
        "must settle to Idle at destination"
    );
    assert_approx(angle_subtract(140.0, angle), 0.0, 0.02, "converged to 140");

    // 3. Lagging beyond clamp_tolerance (across 0/360 boundary) -> clamped to clamp_tolerance - 1.
    let mut clamp_angle = 200.0_f32;
    let mut clamp_state = SwingState::Idle;
    swing_angles(
        0.0,
        25.0,
        90.0,
        DEFAULT_SWING_SPEED,
        &mut clamp_angle,
        &mut clamp_state,
        0.001,
    );
    let delta = angle_subtract(0.0, clamp_angle);
    assert_approx(
        delta,
        89.0,
        0.05,
        "angle trailing >90 deg behind 0 must clamp to 89 deg away (271 deg)",
    );
}

#[test]
fn compute_player_angles_splits_hierarchy_and_honors_fixed_flags_and_pain() {
    let mut cfg = parse_sample_cfg();
    cfg.fixed_legs = false;
    cfg.fixed_torso = false;

    let mut legs_lf = LerpFrame::new();
    let mut torso_lf = LerpFrame::new();

    // Moving forward-right (dir = 2 -> +45 deg legs offset, +11.25 deg torso offset).
    let input = PlayerAnglesInput {
        lerp_angles: [20.0, 90.0, 0.0],
        legs_anim: PlayerAnim::LegsRun.as_i32(),
        torso_anim: PlayerAnim::TorsoStand.as_i32(),
        movement_dir: 2,
        velocity: [0.0, 320.0, 0.0],
        life_state: PlayerLifeState::Alive,
        swing_speed: DEFAULT_SWING_SPEED,
        frametime_s: 0.5,
        pain: Some(PainTwitch {
            pain_time_ms: 1000,
            now_ms: 1000 + PAIN_TWITCH_TIME_MS / 2,
            direction: PainTwitchDirection::Right,
        }),
    };
    let out = compute_player_angles(&input, &cfg, &mut legs_lf, &mut torso_lf);

    // Hierarchy must reconstruct view angles: legs + torso + head == [20, 90, 0].
    let total_pitch = out.legs_angles[0] + out.torso_angles[0] + out.head_angles[0];
    let total_yaw = out.legs_angles[1] + out.torso_angles[1] + out.head_angles[1];
    let total_roll = out.legs_angles[2] + out.torso_angles[2] + out.head_angles[2];
    assert_approx(
        angle_subtract(20.0, total_pitch),
        0.0,
        0.05,
        "hierarchy pitch",
    );
    assert_approx(angle_subtract(90.0, total_yaw), 0.0, 0.05, "hierarchy yaw");
    assert_approx(angle_subtract(0.0, total_roll), 0.0, 0.05, "hierarchy roll");

    // Verify fixed_legs + fixed_torso lock behavior.
    cfg.fixed_legs = true;
    cfg.fixed_torso = true;
    let locked = compute_player_angles(&input, &cfg, &mut legs_lf, &mut torso_lf);
    assert_approx(
        locked.legs_angles[0],
        0.0,
        1e-4,
        "fixed_legs zeros legs pitch",
    );
    assert_approx(
        locked.legs_angles[2],
        0.0,
        1e-4,
        "fixed_legs zeros legs roll",
    );
    assert_approx(
        locked.torso_angles[1],
        0.0,
        0.05,
        "fixed_legs locks legs yaw to torso yaw (relative torso yaw == 0)",
    );
    assert_approx(
        locked.torso_angles[0],
        0.0,
        1e-4,
        "fixed_torso zeros torso pitch",
    );
}

#[test]
fn weapon_visual_info_covers_all_9_base_weapons_and_rejects_invalid_ids() {
    assert_eq!(
        WEAPON_VISUAL_TABLE.len(),
        NUM_BASE_WEAPONS,
        "table must contain exactly 9 weapons"
    );
    assert!(
        weapon_visual_info(WP_NONE).is_none(),
        "WP_NONE returns None"
    );
    assert!(weapon_visual_info(-1).is_none(), "negative ID returns None");
    assert!(
        weapon_visual_info(10).is_none(),
        "out-of-range ID returns None"
    );

    for wp_id in WP_GAUNTLET..=WP_BFG {
        let Some(info) = weapon_visual_info(wp_id) else {
            panic!("weapon_visual_info({wp_id}) must return Some");
        };
        assert_eq!(info.weapon_id, wp_id, "weapon_id field matches query");
        assert!(!info.hud_name.is_empty(), "wp {wp_id}: non-empty hud_name");
        assert!(
            !info.icon_path.is_empty(),
            "wp {wp_id}: non-empty icon_path"
        );
        assert!(
            Path::new(info.weapon_model)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md3")),
            "wp {wp_id}: weapon_model ends with .md3"
        );
        assert!(
            info.flash_model.ends_with("_flash.md3"),
            "wp {wp_id}: flash_model ends with _flash.md3"
        );
        assert!(
            info.hand_model.ends_with("_hand.md3"),
            "wp {wp_id}: hand_model ends with _hand.md3"
        );
        assert!(
            !info.firing_sounds.is_empty(),
            "wp {wp_id}: at least one firing sound"
        );
        for channel in info.flash_dlight_color {
            assert!(
                (0.0..=1.0).contains(&channel),
                "wp {wp_id}: flash dlight channel in 0..=1"
            );
        }
    }

    let Some(mg) = weapon_visual_info(WP_MACHINEGUN) else {
        panic!("WP_MACHINEGUN must exist");
    };
    assert_eq!(mg.firing_sounds.len(), 4, "machinegun has 4 firing sounds");
    assert!(mg.barrel_model.is_some(), "machinegun has spinning barrel");

    let Some(rl) = weapon_visual_info(WP_ROCKET_LAUNCHER) else {
        panic!("WP_ROCKET_LAUNCHER must exist");
    };
    assert_eq!(
        rl.missile_model,
        Some("models/ammo/rocket/rocket.md3"),
        "rocket missile model"
    );
    assert_eq!(
        rl.missile_sound,
        Some("sound/weapons/rocket/rockfly.wav"),
        "rocket flight sound"
    );

    let Some(sg) = weapon_visual_info(WP_SHOTGUN) else {
        panic!("WP_SHOTGUN must exist");
    };
    assert_eq!(sg.hud_name, "Shotgun", "shotgun HUD name");
    assert!(sg.barrel_model.is_none(), "shotgun has no spinning barrel");

    let Some(gl) = weapon_visual_info(WP_GRENADE_LAUNCHER) else {
        panic!("WP_GRENADE_LAUNCHER must exist");
    };
    assert_eq!(
        gl.missile_model,
        Some("models/ammo/grenade1.md3"),
        "grenade missile model"
    );

    let Some(lg) = weapon_visual_info(WP_LIGHTNING) else {
        panic!("WP_LIGHTNING must exist");
    };
    assert_eq!(
        lg.ready_sound,
        Some("sound/weapons/melee/fsthum.wav"),
        "lightning ready hum"
    );
    assert_eq!(
        lg.looping_firing_sound,
        Some("sound/weapons/lightning/lg_hum.wav"),
        "lightning firing hum"
    );

    let Some(bfg) = weapon_visual_info(WP_BFG) else {
        panic!("WP_BFG must exist");
    };
    assert_eq!(bfg.hud_name, "BFG10K", "BFG HUD name");
    assert!(bfg.barrel_model.is_some(), "BFG has barrel model");
    assert!(bfg.missile_model.is_some(), "BFG has missile model");
    assert!(bfg.ready_sound.is_some(), "BFG has ready hum");
}

#[test]
fn weapon_visual_assets_exist_in_pak0_when_present() {
    let Some(pak) = open_paks_if_present() else {
        return;
    };
    for info in WEAPON_VISUAL_TABLE {
        assert!(
            pak.contains_file(info.weapon_model),
            "missing weapon model in pak0: {}",
            info.weapon_model
        );
        assert!(
            pak.contains_file(info.flash_model),
            "missing flash model in pak0: {}",
            info.flash_model
        );
        assert!(
            pak.contains_file(info.hand_model),
            "missing hand model in pak0: {}",
            info.hand_model
        );
        if let Some(barrel) = info.barrel_model {
            assert!(
                pak.contains_file(barrel),
                "missing barrel model in pak0: {barrel}"
            );
        }
        if let Some(missile) = info.missile_model {
            assert!(
                pak.contains_file(missile),
                "missing missile model in pak0: {missile}"
            );
        }
        if let Some(sound) = info.missile_sound {
            assert!(
                pak.contains_file(sound),
                "missing missile sound in pak0: {sound}"
            );
        }
        if let Some(sound) = info.ready_sound {
            assert!(
                pak.contains_file(sound),
                "missing ready sound in pak0: {sound}"
            );
        }
        if let Some(sound) = info.looping_firing_sound {
            assert!(
                pak.contains_file(sound),
                "missing looping sound in pak0: {sound}"
            );
        }
        for &sound in info.firing_sounds {
            assert!(
                pak.contains_file(sound),
                "missing firing sound in pak0: {sound}"
            );
        }
    }
}

#[test]
fn weapon_bob_origin_landing_deflection_angles_fov_and_torso_mapping() {
    let base_origin = [10.0, 20.0, 50.0];
    let land_time = 1000;
    let land_change = -16.0_f32;

    // Start of landing (delta == 0): no deflection yet.
    let o0 = calculate_weapon_bob_origin(
        base_origin,
        AXIS_DEFAULT,
        0,
        0.5,
        320.0,
        land_time,
        land_change,
        land_time,
    );
    assert_approx(o0[2], 50.0, 1e-5, "delta == 0 has zero drop");

    // Peak deflection (delta == LAND_DEFLECT_TIME_MS = 150): drops by land_change * 0.25 = -4.0.
    let o_peak = calculate_weapon_bob_origin(
        base_origin,
        AXIS_DEFAULT,
        0,
        0.5,
        320.0,
        land_time,
        land_change,
        land_time + LAND_DEFLECT_TIME_MS,
    );
    assert_approx(o_peak[2], 46.0, 1e-5, "peak landing drop is -4.0 units");

    // Halfway through return (delta == 300): -2.0 units.
    let o_mid = calculate_weapon_bob_origin(
        base_origin,
        AXIS_DEFAULT,
        0,
        0.5,
        320.0,
        land_time,
        land_change,
        land_time + LAND_DEFLECT_TIME_MS + LAND_RETURN_TIME_MS / 2,
    );
    assert_approx(
        o_mid[2],
        48.0,
        1e-5,
        "mid-return landing drop is -2.0 units",
    );

    // Recovery complete (delta >= 450): back to 50.0.
    let o_done = calculate_weapon_bob_origin(
        base_origin,
        AXIS_DEFAULT,
        0,
        0.5,
        320.0,
        land_time,
        land_change,
        land_time + LAND_DEFLECT_TIME_MS + LAND_RETURN_TIME_MS,
    );
    assert_approx(o_done[2], 50.0, 1e-5, "post-recovery returns to base Z");

    // Even vs odd bob_cycle inverts roll and yaw angles while preserving pitch.
    let even = calculate_weapon_position(base_origin, [0.0; 3], 0, 1.0, 300.0, 0, 0.0, 0);
    let odd = calculate_weapon_position(base_origin, [0.0; 3], 1, 1.0, 300.0, 0, 0.0, 0);
    assert_approx(
        even.angles[0],
        odd.angles[0],
        1e-5,
        "pitch bob matches across legs",
    );
    assert_approx(
        even.angles[1],
        -odd.angles[1],
        1e-5,
        "yaw bob inverts on odd leg",
    );
    assert_approx(
        even.angles[2],
        -odd.angles[2],
        1e-5,
        "roll bob inverts on odd leg",
    );

    // High FOV drops gun along refdef up axis (-0.2 * (fov - 90)).
    let fov90 = apply_view_weapon_offset(base_origin, AXIS_DEFAULT, [2.0, -1.0, 0.0], 90.0);
    let fov110 = apply_view_weapon_offset(base_origin, AXIS_DEFAULT, [2.0, -1.0, 0.0], 110.0);
    assert_approx(fov90[0], 12.0, 1e-5, "gun_x offset");
    assert_approx(fov90[1], 19.0, 1e-5, "gun_y offset");
    assert_approx(fov90[2], 50.0, 1e-5, "fov <= 90 has no fov drop");
    assert_approx(fov110[2], 46.0, 1e-5, "fov 110 drops gun by -4.0");

    // Torso-to-weapon frame mapping.
    let cfg = parse_sample_cfg();
    assert_eq!(
        map_torso_to_weapon_frame(&cfg, cfg.animation(PlayerAnim::TorsoDrop).first_frame),
        6,
        "TORSO_DROP start maps to weapon frame 6"
    );
    assert_eq!(
        map_torso_to_weapon_frame(&cfg, cfg.animation(PlayerAnim::TorsoAttack).first_frame + 2),
        3,
        "TORSO_ATTACK + 2 maps to weapon frame 3"
    );
    assert_eq!(
        map_torso_to_weapon_frame(&cfg, cfg.animation(PlayerAnim::TorsoStand).first_frame),
        0,
        "TORSO_STAND maps to idle weapon frame 0"
    );
}

#[test]
fn dispatch_entity_event_weapon_fire_railtrail_and_missile_hits() {
    let origin = [100.0, 200.0, 300.0];
    let muzzle = [10.0, 20.0, 30.0];
    let up_byte = u8::try_from(dir_to_byte(Some(&[0.0, 0.0, 1.0]))).unwrap_or(0);
    let expected_normal = byte_to_dir(i32::from(up_byte));

    // EV_FIRE_WEAPON (with toggle bit set to test EV_EVENT_BITS masking).
    let fire_fx = dispatch_entity_event(
        EV_FIRE_WEAPON | EV_EVENT_BIT1,
        0,
        origin,
        muzzle,
        0,
        WP_ROCKET_LAUNCHER,
        3,
    );
    assert_eq!(
        fire_fx,
        vec![CgameEffect::PlaySound {
            path: "sound/weapons/rocket/rocklf1a.wav",
            origin,
            entity_num: 3,
        }],
        "EV_FIRE_WEAPON must strip EV_EVENT_BITS and play rocket fire sound"
    );

    // EV_RAILTRAIL hitting solid wall -> trail + explosion with ByteToDir normal + sound.
    let rail_hit = dispatch_entity_event(EV_RAILTRAIL, 0, origin, muzzle, up_byte, WP_RAILGUN, 2);
    assert_eq!(
        rail_hit,
        vec![
            CgameEffect::SpawnRailTrail {
                start: muzzle,
                end: origin,
            },
            CgameEffect::SpawnExplosion {
                origin,
                normal: expected_normal,
                weapon: WP_RAILGUN,
            },
            CgameEffect::PlaySound {
                path: "sound/weapons/plasma/plasmx1a.wav",
                origin,
                entity_num: 2,
            },
        ],
        "EV_RAILTRAIL with dir_byte != 255 spawns trail, explosion, and impact sound"
    );

    // EV_RAILTRAIL hitting sky/nomark (dir_byte == 255) -> trail only, no explosion.
    let rail_sky = dispatch_entity_event(EV_RAILTRAIL, 0, origin, muzzle, 255, WP_RAILGUN, 2);
    assert_eq!(
        rail_sky,
        vec![CgameEffect::SpawnRailTrail {
            start: muzzle,
            end: origin,
        }],
        "EV_RAILTRAIL with dir_byte == 255 must suppress wall explosion"
    );

    // EV_MISSILE_HIT -> SpawnExplosion with decoded normal + explosion sound.
    let missile_hit = dispatch_entity_event(
        EV_MISSILE_HIT | EV_EVENT_BIT2,
        0,
        origin,
        muzzle,
        up_byte,
        WP_ROCKET_LAUNCHER,
        7,
    );
    assert_eq!(
        missile_hit,
        vec![
            CgameEffect::SpawnExplosion {
                origin,
                normal: expected_normal,
                weapon: WP_ROCKET_LAUNCHER,
            },
            CgameEffect::PlaySound {
                path: "sound/weapons/rocket/rocklx1a.wav",
                origin,
                entity_num: 7,
            },
        ],
        "EV_MISSILE_HIT spawns explosion and rocket explosion sound"
    );
}

#[test]
fn dispatch_entity_event_pickups_and_jumppad() {
    let origin = [100.0, 200.0, 300.0];
    let muzzle = [10.0, 20.0, 30.0];

    // EV_JUMP_PAD -> world boing sound (-1) + player jump voice.
    let jump_pad = dispatch_entity_event(EV_JUMP_PAD, 0, origin, muzzle, 0, WP_NONE, 4);
    assert_eq!(
        jump_pad,
        vec![
            CgameEffect::PlaySound {
                path: "sound/world/jumppad.wav",
                origin,
                entity_num: -1,
            },
            CgameEffect::PlaySound {
                path: "*jump1.wav",
                origin,
                entity_num: 4,
            },
        ],
        "EV_JUMP_PAD emits both jumppad boing and player jump sound"
    );

    // EV_ITEM_PICKUP (item 12 = rocket launcher -> w_pkup.wav) & EV_GLOBAL_ITEM_PICKUP (28 = Quad).
    let pickup = dispatch_entity_event(EV_ITEM_PICKUP, 12, origin, muzzle, 0, WP_NONE, 1);
    assert_eq!(
        pickup,
        vec![
            CgameEffect::PlaySound {
                path: "sound/misc/w_pkup.wav",
                origin,
                entity_num: 1,
            },
            CgameEffect::TriggerPickup { item_index: 12 },
        ],
        "EV_ITEM_PICKUP plays item sound and triggers pickup"
    );
    let global_quad =
        dispatch_entity_event(EV_GLOBAL_ITEM_PICKUP, 28, origin, muzzle, 0, WP_NONE, 1);
    assert_eq!(
        global_quad,
        vec![
            CgameEffect::PlaySound {
                path: "sound/items/quaddamage.wav",
                origin,
                entity_num: 1,
            },
            CgameEffect::TriggerPickup { item_index: 28 },
        ],
        "EV_GLOBAL_ITEM_PICKUP plays global Quad announcement sound"
    );
    assert!(
        dispatch_entity_event(EV_ITEM_PICKUP, 0, origin, muzzle, 0, WP_NONE, 1).is_empty(),
        "invalid item index 0 must emit no effects"
    );
}

#[test]
fn dispatch_entity_event_pain_death_and_teleport() {
    let origin = [100.0, 200.0, 300.0];
    let muzzle = [10.0, 20.0, 30.0];

    // EV_PAIN across all four health tiers.
    let pain_tiers = [
        (10, "*pain25_1.wav"),
        (40, "*pain50_1.wav"),
        (65, "*pain75_1.wav"),
        (95, "*pain100_1.wav"),
    ];
    for (health, expected_sound) in pain_tiers {
        let pain_fx = dispatch_entity_event(EV_PAIN, health, origin, muzzle, 0, WP_NONE, 5);
        assert_eq!(
            pain_fx,
            vec![
                CgameEffect::PlaySound {
                    path: expected_sound,
                    origin,
                    entity_num: 5,
                },
                CgameEffect::TriggerPain { health },
            ],
            "EV_PAIN for health={health}"
        );
    }

    // EV_DEATH1..=EV_DEATH3.
    let deaths = [
        (EV_DEATH1, 1_u8, "*death1.wav"),
        (EV_DEATH2, 2_u8, "*death2.wav"),
        (EV_DEATH3, 3_u8, "*death3.wav"),
    ];
    for (ev, variant, expected_sound) in deaths {
        let death_fx = dispatch_entity_event(ev, 0, origin, muzzle, 0, WP_NONE, 6);
        assert_eq!(
            death_fx,
            vec![
                CgameEffect::PlaySound {
                    path: expected_sound,
                    origin,
                    entity_num: 6,
                },
                CgameEffect::TriggerDeath { variant },
            ],
            "death event variant {variant}"
        );
    }

    // EV_PLAYER_TELEPORT_IN and EV_PLAYER_TELEPORT_OUT.
    let tele_in = dispatch_entity_event(EV_PLAYER_TELEPORT_IN, 0, origin, muzzle, 0, WP_NONE, 8);
    assert_eq!(
        tele_in,
        vec![
            CgameEffect::PlaySound {
                path: "sound/world/telein.wav",
                origin,
                entity_num: 8,
            },
            CgameEffect::SpawnTeleportEffect { origin },
        ],
        "EV_PLAYER_TELEPORT_IN plays telein sound and spawns teleport effect"
    );
    let tele_out = dispatch_entity_event(EV_PLAYER_TELEPORT_OUT, 0, origin, muzzle, 0, WP_NONE, 8);
    assert_eq!(
        tele_out,
        vec![
            CgameEffect::PlaySound {
                path: "sound/world/teleout.wav",
                origin,
                entity_num: 8,
            },
            CgameEffect::SpawnTeleportEffect { origin },
        ],
        "EV_PLAYER_TELEPORT_OUT plays teleout sound and spawns teleport effect"
    );
}

#[test]
fn dispatch_entity_event_movement_and_water_sounds() {
    let origin = [1.0, 2.0, 3.0];
    let old_origin = [0.0, 0.0, 0.0];

    let sound_cases = [
        (EV_FOOTSTEP, "sound/player/footsteps/step1.wav"),
        (EV_FOOTSTEP_METAL, "sound/player/footsteps/clank1.wav"),
        (EV_FOOTSPLASH, "sound/player/footsteps/splash1.wav"),
        (EV_FOOTWADE, "sound/player/footsteps/splash1.wav"),
        (EV_SWIM, "sound/player/footsteps/splash1.wav"),
        (EV_FALL_SHORT, "sound/player/land1.wav"),
        (EV_FALL_MEDIUM, "*pain100_1.wav"),
        (EV_FALL_FAR, "*fall1.wav"),
        (EV_JUMP, "*jump1.wav"),
        (EV_WATER_TOUCH, "sound/player/watr_in.wav"),
        (EV_WATER_LEAVE, "sound/player/watr_out.wav"),
        (EV_WATER_UNDER, "sound/player/watr_un.wav"),
        (EV_WATER_CLEAR, "*gasp.wav"),
        (EV_NOAMMO, "sound/weapons/noammo.wav"),
        (EV_CHANGE_WEAPON, "sound/weapons/change.wav"),
        (EV_SHOTGUN, "sound/weapons/shotgun/sshotf1b.wav"),
    ];
    for (ev, expected_path) in sound_cases {
        let fx = dispatch_entity_event(ev, 0, origin, old_origin, 0, WP_NONE, 9);
        assert_eq!(
            fx,
            vec![CgameEffect::PlaySound {
                path: expected_path,
                origin,
                entity_num: 9,
            }],
            "event {ev} must emit expected sound {expected_path}"
        );
    }

    let gib_fx = dispatch_entity_event(EV_GIB_PLAYER, 0, origin, old_origin, 0, WP_NONE, 9);
    assert_eq!(
        gib_fx,
        vec![
            CgameEffect::PlaySound {
                path: "sound/player/gibsplt1.wav",
                origin,
                entity_num: 9,
            },
            CgameEffect::SpawnGibs { origin },
        ],
        "EV_GIB_PLAYER must emit gibsplt1.wav and SpawnGibs"
    );
}

#[test]
fn dispatch_entity_event_bullets_missile_miss_and_unknown() {
    let origin = [1.0, 2.0, 3.0];
    let old_origin = [0.0, 0.0, 0.0];
    let dir_byte = u8::try_from(dir_to_byte(Some(&[1.0, 0.0, 0.0]))).unwrap_or(0);
    let normal = byte_to_dir(i32::from(dir_byte));

    // Bullet impacts on wall vs flesh.
    let wall = dispatch_entity_event(
        EV_BULLET_HIT_WALL,
        0,
        origin,
        old_origin,
        dir_byte,
        WP_MACHINEGUN,
        0,
    );
    assert_eq!(
        wall,
        vec![
            CgameEffect::SpawnBulletImpact {
                origin,
                normal,
                flesh: false,
            },
            CgameEffect::PlaySound {
                path: "sound/weapons/machinegun/ric1.wav",
                origin,
                entity_num: 0,
            },
        ],
        "EV_BULLET_HIT_WALL emits non-flesh impact + ricochet sound"
    );

    let flesh = dispatch_entity_event(
        EV_BULLET_HIT_FLESH,
        2,
        origin,
        old_origin,
        dir_byte,
        WP_MACHINEGUN,
        0,
    );
    assert_eq!(
        flesh,
        vec![CgameEffect::SpawnBulletImpact {
            origin,
            normal,
            flesh: true,
        }],
        "EV_BULLET_HIT_FLESH emits flesh impact"
    );

    // Missile miss and metal miss decode surface normal and weapon impact sound.
    for ev in [EV_MISSILE_MISS, EV_MISSILE_MISS_METAL] {
        let fx = dispatch_entity_event(ev, 0, origin, old_origin, dir_byte, WP_PLASMAGUN, 0);
        assert_eq!(
            fx,
            vec![
                CgameEffect::SpawnExplosion {
                    origin,
                    normal,
                    weapon: WP_PLASMAGUN,
                },
                CgameEffect::PlaySound {
                    path: "sound/weapons/plasma/plasmx1a.wav",
                    origin,
                    entity_num: 0,
                },
            ],
            "event {ev} spawns plasma explosion and sound"
        );
    }

    // EV_NONE and unknown codes emit nothing and round-trip as EntityEventKind::Unknown.
    assert!(
        dispatch_entity_event(EV_NONE, 0, origin, old_origin, 0, WP_NONE, 0).is_empty(),
        "EV_NONE emits no effects"
    );
    assert!(
        dispatch_entity_event(250, 0, origin, old_origin, 0, WP_NONE, 0).is_empty(),
        "unknown event emits no effects"
    );
    assert_eq!(
        EntityEventKind::from_raw(EV_RAILTRAIL | EV_EVENT_BIT1 | EV_EVENT_BIT2),
        EntityEventKind::RailTrail,
        "EV_EVENT_BITS masked off cleanly"
    );
    assert_eq!(
        EntityEventKind::RailTrail.to_raw(),
        EV_RAILTRAIL,
        "to_raw returns EV_RAILTRAIL"
    );
    assert_eq!(
        EntityEventKind::from_raw(250),
        EntityEventKind::Unknown(250),
        "unknown code preserved in Unknown"
    );
    assert_eq!(
        PlayerAnim::ALL.len(),
        MAX_ANIMATIONS,
        "PlayerAnim::ALL covers MAX_ANIMATIONS"
    );
}
