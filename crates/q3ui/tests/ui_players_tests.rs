use std::fmt::Write as _;
use std::path::Path;

use ioq3_q3ui::ui_players::{
    ANIM_TOGGLEBIT, AxisLock, JUMP_HEIGHT, MAX_ANIMATIONS, PITCH, ROLL, SWING_SPEED, SwingState,
    UI_TIMER_ATTACK, UI_TIMER_GESTURE, UI_TIMER_JUMP, UI_TIMER_LAND, UI_TIMER_MUZZLE_FLASH,
    UI_TIMER_WEAPON_DELAY, UI_TIMER_WEAPON_SWITCH, UiAnimDef, UiAnimParseError, UiChatState,
    UiLegsAction, UiLerpFrame, UiModelInitState, UiPlayerAnim, UiPlayerPreviewState, UiTorsoAction,
    UiWeaponId, YAW, compute_player_viewport, default_ui_animations, parse_ui_animation_cfg,
    parse_ui_animation_cfg_with_metadata, resolve_player_model_paths, swing_angles,
};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{angle_mod, angle_subtract, dot_product};

const REAL_PAK0_PATH: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3/pak0.pk3";
const REAL_BASEDIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";

fn assert_angle_near(actual: f32, expected: f32, eps: f32, context: &str) {
    let diff = angle_subtract(actual, expected).abs();
    assert!(
        diff <= eps,
        "{context}: expected angle near {expected}, got {actual} (diff {diff} > {eps})"
    );
}

fn assert_orthonormal_axis(axis: &[[f32; 3]; 3], context: &str) {
    for (i, row) in axis.iter().enumerate() {
        let len_sq = dot_product(row, row);
        assert!(
            (len_sq - 1.0).abs() < 1e-3,
            "{context}: axis row {i} should have unit length, got len_sq={len_sq}"
        );
    }
    assert!(
        dot_product(&axis[0], &axis[1]).abs() < 1e-3,
        "{context}: axis[0] and axis[1] must be orthogonal"
    );
    assert!(
        dot_product(&axis[0], &axis[2]).abs() < 1e-3,
        "{context}: axis[0] and axis[2] must be orthogonal"
    );
    assert!(
        dot_product(&axis[1], &axis[2]).abs() < 1e-3,
        "{context}: axis[1] and axis[2] must be orthogonal"
    );
}

fn build_synthetic_animation_cfg(header: &str, reversed_row: Option<usize>) -> String {
    let mut cfg = String::from(header);
    cfg.push('\n');
    for row in 0..MAX_ANIMATIONS {
        let first = row * 10;
        let num: i32 = if reversed_row == Some(row) { -8 } else { 8 };
        let loop_frames = if row >= UiPlayerAnim::LegsWalkCr.index() {
            8
        } else {
            0
        };
        let fps = if row == 0 { 0 } else { 20 };
        let _ = writeln!(cfg, "{first}\t{num}\t{loop_frames}\t{fps}\t// row {row}");
    }
    cfg
}

fn open_real_pak0() -> Option<PakSet> {
    if !Path::new(REAL_PAK0_PATH).is_file() {
        eprintln!("skipping real pak0.pk3 ui_players test: {REAL_PAK0_PATH} absent");
        return None;
    }
    let Ok(paks) = PakSet::open(Path::new(REAL_BASEDIR)) else {
        panic!("expected real baseq3 PakSet at {REAL_BASEDIR} to open");
    };
    Some(paks)
}

// =============================================================================
// 1. Model & Skin Path Resolution Tests
// =============================================================================

#[test]
fn resolve_player_model_paths_classic_models_and_skins() {
    let sarge = resolve_player_model_paths("sarge");
    assert_eq!(sarge.model_name, "sarge", "bare model keeps model_name");
    assert_eq!(sarge.skin_name, "default", "bare model defaults skin");
    assert_eq!(
        sarge.legs_model, "models/players/sarge/lower.md3",
        "sarge legs_model path"
    );
    assert_eq!(
        sarge.torso_model, "models/players/sarge/upper.md3",
        "sarge torso_model path"
    );
    assert_eq!(
        sarge.head_model, "models/players/sarge/head.md3",
        "sarge head_model path"
    );
    assert_eq!(
        sarge.legs_skin, "models/players/sarge/lower_default.skin",
        "sarge default legs_skin path"
    );
    assert_eq!(
        sarge.torso_skin, "models/players/sarge/upper_default.skin",
        "sarge default torso_skin path"
    );
    assert_eq!(
        sarge.head_skin, "models/players/sarge/head_default.skin",
        "sarge default head_skin path"
    );
    assert_eq!(
        sarge.animation_cfg, "models/players/sarge/animation.cfg",
        "sarge animation.cfg path"
    );

    let krusade = resolve_player_model_paths("sarge/krusade");
    assert_eq!(krusade.model_name, "sarge", "sarge/krusade model");
    assert_eq!(krusade.skin_name, "krusade", "sarge/krusade skin");
    assert_eq!(
        krusade.legs_skin, "models/players/sarge/lower_krusade.skin",
        "sarge/krusade legs skin"
    );
    assert_eq!(
        krusade.torso_skin, "models/players/sarge/upper_krusade.skin",
        "sarge/krusade torso skin"
    );
    assert_eq!(
        krusade.head_skin, "models/players/sarge/head_krusade.skin",
        "sarge/krusade head skin"
    );
    assert_eq!(
        krusade.default_skin_fallback(),
        sarge,
        "default_skin_fallback must reset skin to default while keeping model"
    );
}

#[test]
fn resolve_player_model_paths_fallbacks_and_separators() {
    let visor_red = resolve_player_model_paths("visor/red");
    assert_eq!(visor_red.model_name, "visor", "visor/red model");
    assert_eq!(visor_red.skin_name, "red", "visor/red skin");
    assert_eq!(
        visor_red.legs_model, "models/players/visor/lower.md3",
        "visor legs_model"
    );
    assert_eq!(
        visor_red.torso_model, "models/players/visor/upper.md3",
        "visor torso_model"
    );
    assert_eq!(
        visor_red.head_model, "models/players/visor/head.md3",
        "visor head_model"
    );
    assert_eq!(
        visor_red.legs_skin, "models/players/visor/lower_red.skin",
        "visor red legs_skin"
    );
    assert_eq!(
        visor_red.torso_skin, "models/players/visor/upper_red.skin",
        "visor red torso_skin"
    );
    assert_eq!(
        visor_red.head_skin, "models/players/visor/head_red.skin",
        "visor red head_skin"
    );
    assert_eq!(
        visor_red.animation_cfg, "models/players/visor/animation.cfg",
        "visor animation.cfg"
    );

    let default_sarge = resolve_player_model_paths("sarge");
    assert_eq!(
        resolve_player_model_paths(""),
        default_sarge,
        "empty input falls back to sarge/default"
    );
    assert_eq!(
        resolve_player_model_paths("   /  "),
        default_sarge,
        "whitespace-only slash input falls back to sarge/default"
    );

    let trailing_slash = resolve_player_model_paths("visor/");
    assert_eq!(
        trailing_slash.model_name, "visor",
        "trailing slash preserves model"
    );
    assert_eq!(
        trailing_slash.skin_name, "default",
        "trailing slash defaults skin"
    );

    let backslash = resolve_player_model_paths("visor\\blue");
    assert_eq!(
        backslash.skin_name, "blue",
        "backslash separator resolves skin cleanly"
    );
}

// =============================================================================
// 2. Animation Config Parser Tests (`UI_ParseAnimationFile`)
// =============================================================================

#[test]
fn parse_ui_animation_cfg_applies_leg_skip_metadata_reversed_and_zero_fps() {
    let header = "\
// leading comment
/* block comment */
sex f
footsteps energy
headoffset -3 1.5 2
fixedlegs
fixedtorso
unknown_directive
";
    let cfg_text = build_synthetic_animation_cfg(header, Some(UiPlayerAnim::LegsBack.index()));
    let Ok(parsed) = parse_ui_animation_cfg_with_metadata(&cfg_text) else {
        panic!("synthetic animation.cfg should parse cleanly");
    };

    assert_eq!(
        parsed.metadata.sex.as_deref(),
        Some("f"),
        "sex directive should parse"
    );
    assert_eq!(
        parsed.metadata.footsteps.as_deref(),
        Some("energy"),
        "footsteps directive should parse"
    );
    assert_eq!(
        parsed.metadata.head_offset,
        [-3.0, 1.5, 2.0],
        "headoffset directive should parse 3 floats"
    );
    assert_eq!(
        parsed.metadata.fixed_legs,
        AxisLock::Fixed,
        "fixedlegs flag should lock legs"
    );
    assert_eq!(
        parsed.metadata.fixed_torso,
        AxisLock::Fixed,
        "fixedtorso flag should lock torso"
    );

    let anims = parsed.animations;
    assert_eq!(
        anims[UiPlayerAnim::BothDeath1.index()].frame_lerp,
        1000,
        "fps=0 must fall back to 1 fps (1000 ms frameLerp)"
    );
    assert_eq!(
        anims[UiPlayerAnim::TorsoGesture.index()].first_frame,
        60,
        "TORSO_GESTURE first_frame should remain unshifted"
    );
    assert_eq!(
        anims[UiPlayerAnim::TorsoStand2.index()].first_frame,
        120,
        "TORSO_STAND2 first_frame should remain unshifted"
    );

    // LEGS_WALKCR row is 13 (raw first_frame 130); TORSO_GESTURE row is 6 (60) => skip = 70.
    for (row, def) in anims
        .iter()
        .enumerate()
        .skip(UiPlayerAnim::LegsWalkCr.index())
    {
        let raw_first = i32::try_from(row * 10).unwrap_or(0);
        assert_eq!(
            def.first_frame,
            raw_first - 70,
            "leg animation row {row} must subtract skip=70"
        );
    }

    let back = anims[UiPlayerAnim::LegsBack.index()];
    assert!(back.reversed, "negative numFrames must set reversed = true");
    assert_eq!(
        back.num_frames, 8,
        "negative numFrames must store positive magnitude"
    );

    let Ok(table_only) = parse_ui_animation_cfg(&cfg_text) else {
        panic!("parse_ui_animation_cfg convenience wrapper should succeed");
    };
    assert_eq!(
        table_only, anims,
        "parse_ui_animation_cfg must match animations from parse_ui_animation_cfg_with_metadata"
    );
}

#[test]
fn parse_ui_animation_cfg_rejects_truncated_and_malformed_inputs() {
    let truncated = "sex m\n0 10 0 20\n";
    let err = parse_ui_animation_cfg(truncated);
    assert_eq!(
        err,
        Err(UiAnimParseError::UnexpectedEof {
            animation_index: 1,
            field: "first_frame",
        }),
        "truncated table must report UnexpectedEof at row 1"
    );

    let bad_headoffset = "headoffset 1.0 nope 0.0\n";
    let dir_err = parse_ui_animation_cfg(bad_headoffset);
    assert!(
        matches!(
            dir_err,
            Err(UiAnimParseError::InvalidDirective {
                directive: "headoffset",
                ..
            })
        ),
        "malformed headoffset must return InvalidDirective, got {dir_err:?}"
    );

    let mut bad_fps = String::new();
    for row in 0..MAX_ANIMATIONS {
        let fps = if row == 3 { "-15" } else { "20" };
        let _ = writeln!(bad_fps, "{} 5 0 {fps}", row * 5);
    }
    let fps_err = parse_ui_animation_cfg(&bad_fps);
    assert!(
        matches!(
            fps_err,
            Err(UiAnimParseError::InvalidNumber {
                animation_index: 3,
                field: "fps",
                ..
            })
        ),
        "negative fps must return InvalidNumber, got {fps_err:?}"
    );
}

// =============================================================================
// 3. `UiLerpFrame` & `swing_angles` Tests
// =============================================================================

#[test]
fn lerp_frame_handles_looping_hold_reversed_flipflop_and_toggle_restart() {
    let mut anims = default_ui_animations();

    // Non-looping 4-frame sequence at 50ms/frame (20 fps).
    anims[UiPlayerAnim::TorsoDrop.index()] = UiAnimDef {
        first_frame: 142,
        num_frames: 4,
        loop_frames: 0,
        frame_lerp: 50,
        initial_lerp: 50,
        reversed: false,
        flipflop: false,
    };

    let mut lf = UiLerpFrame::default();
    let drop_raw = UiPlayerAnim::TorsoDrop.raw_number();

    lf.run_lerp_frame(&anims, drop_raw, 1000);
    assert_eq!(lf.frame, 142, "initial frame is first_frame");
    assert!(
        (0.0..=1.0).contains(&lf.backlerp),
        "backlerp must stay in 0.0..=1.0, got {}",
        lf.backlerp
    );

    // Step midway through frame 0 -> 1.
    lf.run_lerp_frame(&anims, drop_raw, 1075);
    assert_eq!(lf.old_frame, 142, "old_frame holds frame 0");
    assert_eq!(lf.frame, 143, "target frame advances to frame 1");
    assert!(
        (lf.backlerp - 0.5).abs() < 1e-4,
        "halfway through 50ms frame should give backlerp=0.5, got {}",
        lf.backlerp
    );

    // Advance well past end of 4-frame non-looping anim -> holds on frame 145.
    for step in 0..8 {
        lf.run_lerp_frame(&anims, drop_raw, 1100 + step * 50);
        assert!(
            (0.0..=1.0).contains(&lf.backlerp),
            "backlerp must stay in 0.0..=1.0 on hold"
        );
    }
    assert_eq!(
        lf.frame, 145,
        "non-looping animation must stick at final frame 145"
    );

    // Toggle ANIM_TOGGLEBIT to restart the exact same sequence from frame 142.
    let toggled_drop = drop_raw | ANIM_TOGGLEBIT;
    lf.run_lerp_frame(&anims, toggled_drop, 1500);
    assert_eq!(
        lf.animation_number, toggled_drop,
        "toggle bit must update animation_number"
    );
    assert_eq!(lf.frame, 142, "toggled animation must restart at frame 142");

    // Reversed animation plays from last frame down to first frame.
    anims[UiPlayerAnim::LegsBack.index()] = UiAnimDef {
        first_frame: 100,
        num_frames: 4,
        loop_frames: 4,
        frame_lerp: 50,
        initial_lerp: 50,
        reversed: true,
        flipflop: false,
    };
    let mut rev = UiLerpFrame::default();
    let back_raw = UiPlayerAnim::LegsBack.raw_number();
    rev.run_lerp_frame(&anims, back_raw, 0);
    assert_eq!(rev.frame, 103, "reversed animation starts at last frame");
    rev.run_lerp_frame(&anims, back_raw, 50);
    assert_eq!(rev.frame, 102, "reversed animation decrements frame");
    rev.run_lerp_frame(&anims, back_raw, 100);
    assert_eq!(rev.frame, 101, "reversed animation decrements again");

    // Flip-flop animation ping-pongs forward then backward.
    anims[UiPlayerAnim::LegsTurn.index()] = UiAnimDef {
        first_frame: 200,
        num_frames: 3,
        loop_frames: 0,
        frame_lerp: 50,
        initial_lerp: 50,
        reversed: false,
        flipflop: true,
    };
    let mut ff = UiLerpFrame::default();
    let turn_raw = UiPlayerAnim::LegsTurn.raw_number();
    let mut seen = Vec::new();
    for step in 0..6 {
        ff.run_lerp_frame(&anims, turn_raw, step * 50);
        seen.push(ff.frame);
    }
    assert_eq!(
        seen,
        vec![200, 201, 202, 202, 201, 200],
        "flipflop animation should ping-pong across 2*num_frames"
    );
}

#[test]
fn swing_angles_respects_deadzone_clamp_and_convergence() {
    let mut angle = 180.0_f32;
    let mut swinging = SwingState::Idle;

    // Within 25-degree dead-zone: stays idle and unmoved.
    swing_angles(
        200.0,
        25.0,
        90.0,
        SWING_SPEED,
        16,
        &mut angle,
        &mut swinging,
    );
    assert_eq!(
        swinging,
        SwingState::Idle,
        "delta <= swing_tolerance must remain idle"
    );
    assert_angle_near(angle, 180.0, 1e-3, "angle should not move in dead-zone");

    // Jump 140 degrees past clamp_tolerance (90): immediately starts swinging and clamps lag to 89 deg.
    swing_angles(
        320.0,
        25.0,
        90.0,
        SWING_SPEED,
        16,
        &mut angle,
        &mut swinging,
    );
    assert_eq!(
        swinging,
        SwingState::Swinging,
        "large delta must trigger swinging"
    );
    let lag = angle_subtract(320.0, angle).abs();
    assert!(
        lag <= 90.0,
        "swing_angles must clamp lag within clamp_tolerance (90), got {lag}"
    );

    // Repeated steps converge smoothly to destination and return to Idle.
    for _ in 0..40 {
        UiLerpFrame::swing_angles(
            320.0,
            25.0,
            90.0,
            SWING_SPEED,
            16,
            &mut angle,
            &mut swinging,
        );
    }
    assert_eq!(
        swinging,
        SwingState::Idle,
        "swing_angles must settle back to Idle upon reaching destination"
    );
    assert_angle_near(angle, 320.0, 0.05, "settled angle must match destination");
}

// =============================================================================
// 4. `UiPlayerPreviewState` Weapon Switch, Attack, Gesture, Jump & Angles Tests
// =============================================================================

#[test]
fn weapon_switch_plays_drop_then_swaps_then_raises_then_stands() {
    let mut state = UiPlayerPreviewState::new();
    let set_res = state.set_model("sarge/default", None);
    assert!(set_res.is_ok(), "default model setup should succeed");
    assert_eq!(
        state.new_model,
        UiModelInitState::Pending,
        "set_model must mark new_model pending"
    );

    state.set_info(
        UiPlayerAnim::LegsIdle,
        UiPlayerAnim::TorsoStand,
        [0.0, 180.0, 0.0],
        [0.0, 180.0, 0.0],
        Some(UiWeaponId::Machinegun),
        UiChatState::Inactive,
        1000,
    );
    assert_eq!(
        state.new_model,
        UiModelInitState::Initialized,
        "first set_info must clear new_model pending state"
    );

    let initial_pose = state.compute_frame(1000);
    assert_eq!(
        initial_pose.active_weapon,
        Some(UiWeaponId::Machinegun),
        "initial weapon is Machinegun"
    );
    assert_eq!(
        initial_pose.torso_action,
        Some(UiTorsoAction::Stand),
        "initial torso action is Stand"
    );

    // Initiate switch to RocketLauncher at t = 1000.
    state.trigger_weapon_switch(UiWeaponId::RocketLauncher, 1000);
    assert_eq!(
        state.current_weapon,
        UiWeaponId::Machinegun,
        "old weapon remains in hand while dropping"
    );
    assert_eq!(
        state.pending_weapon,
        Some(UiWeaponId::RocketLauncher),
        "pending_weapon tracks incoming weapon during drop"
    );
    assert_eq!(
        state.torso_animation_timer_ms, UI_TIMER_WEAPON_SWITCH,
        "drop phase lasts UI_TIMER_WEAPON_SWITCH ms"
    );

    // Mid-drop (t = 1150): still lowering Machinegun.
    let drop_mid = state.compute_frame(1150);
    assert_eq!(
        drop_mid.torso_action,
        Some(UiTorsoAction::Drop),
        "mid-drop pose should be TorsoDrop"
    );
    assert_eq!(
        drop_mid.active_weapon,
        Some(UiWeaponId::Machinegun),
        "Machinegun stays active during drop"
    );
    assert!(
        (0.0..=1.0).contains(&drop_mid.torso_backlerp),
        "torso_backlerp bounded during drop"
    );

    // End of drop (t = 1300): weapon swaps to RocketLauncher and Raise begins.
    let swap_frame = state.compute_frame(1000 + UI_TIMER_WEAPON_SWITCH);
    assert_eq!(
        state.current_weapon,
        UiWeaponId::RocketLauncher,
        "weapon must swap to RocketLauncher when Drop expires"
    );
    assert_eq!(
        state.pending_weapon, None,
        "pending_weapon clears once weapon swaps"
    );
    assert_eq!(
        swap_frame.active_weapon,
        Some(UiWeaponId::RocketLauncher),
        "rendered active_weapon updates immediately when Raise starts"
    );
    assert_eq!(
        swap_frame.torso_action,
        Some(UiTorsoAction::Raise),
        "torso must transition from Drop to Raise"
    );

    // End of raise (t = 1600): returns to Stand.
    let settled = state.compute_frame(1000 + UI_TIMER_WEAPON_SWITCH * 2);
    assert_eq!(
        settled.torso_action,
        Some(UiTorsoAction::Stand),
        "torso must settle to Stand after Raise completes"
    );
    assert_eq!(
        state.current_torso_anim(),
        UiPlayerAnim::TorsoStand,
        "RocketLauncher settles into TORSO_STAND"
    );
}

#[test]
fn weapon_switch_to_gauntlet_settles_into_melee_stance() {
    let mut state = UiPlayerPreviewState::new();
    state.set_info(
        UiPlayerAnim::LegsIdle,
        UiPlayerAnim::TorsoStand,
        [0.0, 180.0, 0.0],
        [0.0, 180.0, 0.0],
        Some(UiWeaponId::Machinegun),
        UiChatState::Inactive,
        1000,
    );

    state.trigger_weapon_switch(UiWeaponId::Gauntlet, 1000);
    let _ = state.compute_frame(1000 + UI_TIMER_WEAPON_SWITCH);
    let settled = state.compute_frame(1000 + UI_TIMER_WEAPON_SWITCH * 2);
    assert_eq!(
        settled.active_weapon,
        Some(UiWeaponId::Gauntlet),
        "Gauntlet becomes active after switch"
    );
    assert_eq!(
        state.current_torso_anim(),
        UiPlayerAnim::TorsoStand2,
        "Gauntlet settles into TORSO_STAND2"
    );

    state.trigger_attack(2000);
    assert_eq!(
        state.current_torso_anim(),
        UiPlayerAnim::TorsoAttack2,
        "Gauntlet attack selects TORSO_ATTACK2"
    );
}

#[test]
fn set_info_weapon_debounce_and_death_clear_active_weapon() {
    let mut state = UiPlayerPreviewState::new();
    state.set_info(
        UiPlayerAnim::LegsIdle,
        UiPlayerAnim::TorsoStand,
        [0.0, 150.0, 0.0],
        [0.0, 150.0, 0.0],
        Some(UiWeaponId::Machinegun),
        UiChatState::Inactive,
        1000,
    );

    // Request Railgun via set_info: debounced by UI_TIMER_WEAPON_DELAY (250ms).
    state.set_info(
        UiPlayerAnim::LegsIdle,
        UiPlayerAnim::TorsoStand,
        [0.0, 150.0, 0.0],
        [0.0, 150.0, 0.0],
        Some(UiWeaponId::Railgun),
        UiChatState::Active,
        1000,
    );
    assert_eq!(
        state.weapon_timer_ms,
        1000 + UI_TIMER_WEAPON_DELAY,
        "set_info must debounce weapon switch by UI_TIMER_WEAPON_DELAY"
    );

    let before_delay = state.compute_frame(1200);
    assert_eq!(
        before_delay.torso_action,
        Some(UiTorsoAction::Stand),
        "weapon must not drop before debounce delay elapses"
    );
    assert_eq!(
        before_delay.chat,
        UiChatState::Active,
        "chat balloon state must propagate to render pose"
    );

    let after_delay = state.compute_frame(1260);
    assert_eq!(
        after_delay.torso_action,
        Some(UiTorsoAction::Drop),
        "weapon switch enters Drop once debounce delay expires"
    );
    let swapped = state.compute_frame(1260 + UI_TIMER_WEAPON_SWITCH);
    assert_eq!(
        swapped.active_weapon,
        Some(UiWeaponId::Railgun),
        "Railgun equips after Drop finishes"
    );

    // Death animation hides weapon (`active_weapon == None`) and forces BothDeath1.
    state.set_info(
        UiPlayerAnim::BothDeath1,
        UiPlayerAnim::BothDeath1,
        [0.0, 150.0, 0.0],
        [0.0, 150.0, 0.0],
        None,
        UiChatState::Inactive,
        2000,
    );
    let dead_pose = state.compute_frame(2000);
    assert_eq!(
        dead_pose.active_weapon, None,
        "BOTH_DEATH1 must hide equipped weapon"
    );
    assert_eq!(
        state.current_legs_anim(),
        UiPlayerAnim::BothDeath1,
        "legs play BOTH_DEATH1"
    );
    assert_eq!(
        state.current_torso_anim(),
        UiPlayerAnim::BothDeath1,
        "torso plays BOTH_DEATH1"
    );
}

#[test]
fn attack_muzzle_flash_timing_barrel_spin_and_gesture_timer() {
    let mut state = UiPlayerPreviewState::new();
    state.set_info(
        UiPlayerAnim::LegsIdle,
        UiPlayerAnim::TorsoStand,
        [0.0, 180.0, 0.0],
        [0.0, 180.0, 0.0],
        Some(UiWeaponId::Machinegun),
        UiChatState::Inactive,
        0,
    );

    // Before any attack, t = 0 must NOT trigger a phantom muzzle flash.
    let t0_pose = state.compute_frame(0);
    assert!(
        !t0_pose.muzzle_flash_active,
        "muzzle flash must be inactive before any attack, even at t=0"
    );
    assert_eq!(
        t0_pose.flash_dlight_color(),
        None,
        "flash dlight must be None when muzzle flash is inactive"
    );

    // Trigger attack at t = 1000.
    state.trigger_attack(1000);
    assert_eq!(
        state.muzzle_flash_time_ms,
        Some(1000 + UI_TIMER_MUZZLE_FLASH),
        "muzzle_flash_time_ms should expire at now_ms + UI_TIMER_MUZZLE_FLASH"
    );
    assert_eq!(
        state.torso_animation_timer_ms, UI_TIMER_ATTACK,
        "attack sets torso_animation_timer_ms to UI_TIMER_ATTACK"
    );

    let flash_start = state.compute_frame(1000);
    assert!(
        flash_start.muzzle_flash_active,
        "muzzle flash active at attack timestamp"
    );
    assert_eq!(
        flash_start.torso_action,
        Some(UiTorsoAction::Attack),
        "torso action is Attack"
    );
    assert_eq!(
        flash_start.flash_dlight_color(),
        Some([1.0, 1.0, 0.0]),
        "machinegun muzzle flash color is yellow"
    );

    let flash_edge = state.compute_frame(1000 + UI_TIMER_MUZZLE_FLASH);
    assert!(
        flash_edge.muzzle_flash_active,
        "muzzle flash remains active at exact expiration millisecond"
    );

    let flash_expired = state.compute_frame(1000 + UI_TIMER_MUZZLE_FLASH + 1);
    assert!(
        !flash_expired.muzzle_flash_active,
        "muzzle flash deactivates 1ms after UI_TIMER_MUZZLE_FLASH"
    );
    assert_eq!(
        flash_expired.torso_action,
        Some(UiTorsoAction::Attack),
        "attack animation continues after muzzle flash ends"
    );

    let spin_mid = state.compute_frame(1250);
    assert!(
        spin_mid.barrel_roll_angle > flash_edge.barrel_roll_angle,
        "machinegun barrel must spin forward during attack"
    );

    let attack_done = state.compute_frame(1000 + UI_TIMER_ATTACK);
    assert_eq!(
        attack_done.torso_action,
        Some(UiTorsoAction::Stand),
        "attack returns to Stand after UI_TIMER_ATTACK ms"
    );

    // Gesture lasts UI_TIMER_GESTURE (2300ms) then returns to Stand.
    state.trigger_gesture(2000);
    assert_eq!(
        state.torso_animation_timer_ms, UI_TIMER_GESTURE,
        "gesture sets timer to UI_TIMER_GESTURE"
    );
    let gesture_almost_done = state.compute_frame(2000 + UI_TIMER_GESTURE - 1);
    assert_eq!(
        gesture_almost_done.torso_action,
        Some(UiTorsoAction::Gesture),
        "gesture remains active 1ms before expiration"
    );
    let gesture_done = state.compute_frame(2000 + UI_TIMER_GESTURE);
    assert_eq!(
        gesture_done.torso_action,
        Some(UiTorsoAction::Stand),
        "gesture transitions back to Stand at UI_TIMER_GESTURE"
    );
}

#[test]
fn jump_arc_transitions_jump_to_land_to_idle() {
    let mut state = UiPlayerPreviewState::new();
    state.set_info(
        UiPlayerAnim::LegsIdle,
        UiPlayerAnim::TorsoStand,
        [0.0, 180.0, 0.0],
        [0.0, 180.0, 0.0],
        Some(UiWeaponId::Machinegun),
        UiChatState::Inactive,
        1000,
    );

    state.trigger_jump(1000);
    assert_eq!(
        state.legs_animation_timer_ms, UI_TIMER_JUMP,
        "jump sets legs timer to UI_TIMER_JUMP"
    );

    let apex = state.compute_frame(1000 + UI_TIMER_JUMP / 2);
    assert_eq!(
        apex.legs_action,
        Some(UiLegsAction::Jump),
        "mid-air legs action is Jump"
    );
    assert!(
        (apex.jump_height - JUMP_HEIGHT).abs() < 1e-3,
        "halfway through jump must hit peak JUMP_HEIGHT={JUMP_HEIGHT}, got {}",
        apex.jump_height
    );

    let land = state.compute_frame(1000 + UI_TIMER_JUMP);
    assert_eq!(
        land.legs_action,
        Some(UiLegsAction::Land),
        "jump transitions to Land when UI_TIMER_JUMP expires"
    );
    assert!(
        land.jump_height.abs() < 1e-4,
        "jump_height resets to 0 on landing"
    );

    let idle = state.compute_frame(1000 + UI_TIMER_JUMP + UI_TIMER_LAND);
    assert_eq!(
        idle.legs_action,
        Some(UiLegsAction::Idle),
        "Land transitions back to Idle after UI_TIMER_LAND"
    );
}

#[test]
fn compute_frame_idle_drift_and_feet_shuffle_hierarchy() {
    let mut state = UiPlayerPreviewState::new();
    state.set_info(
        UiPlayerAnim::LegsIdle,
        UiPlayerAnim::TorsoStand,
        [0.0, 180.0, 0.0],
        [0.0, 180.0, 0.0],
        Some(UiWeaponId::Machinegun),
        UiChatState::Inactive,
        1000,
    );

    // Small yaw turn (+20 deg, within 25-deg torso tolerance): only head turns.
    state.view_angles = [0.0, 200.0, 0.0];
    state.move_angles = [0.0, 200.0, 0.0];
    let drift_pose = state.compute_frame(1016);
    assert_angle_near(
        drift_pose.legs_angles[YAW],
        180.0,
        0.05,
        "legs stay planted during small yaw drift",
    );
    assert_angle_near(
        drift_pose.torso_angles[YAW],
        0.0,
        0.05,
        "relative torso yaw stays 0 during small yaw drift",
    );
    assert_angle_near(
        drift_pose.head_angles[YAW],
        20.0,
        0.05,
        "head absorbs full 20-deg relative yaw",
    );
    assert_eq!(
        drift_pose.legs_action,
        Some(UiLegsAction::Idle),
        "legs stay Idle when not turning"
    );

    // Large yaw turn (+70 deg, past 40-deg legs tolerance) + pitch down (+40 deg):
    // triggers feet shuffle (`LEGS_TURN`), splits pitch 75%/25%, and preserves hierarchy sum.
    state.view_angles = [40.0, 250.0, 0.0];
    state.move_angles = [40.0, 250.0, 0.0];
    let mut saw_turn_shuffle = false;
    let mut last_pose = drift_pose;
    for step in 1..=60 {
        let now = 1016 + step * 16;
        let pose = state.compute_frame(now);
        assert!(
            (0.0..=1.0).contains(&pose.legs_backlerp),
            "legs_backlerp out of range 0.0..=1.0 at step {step}: {}",
            pose.legs_backlerp
        );
        assert!(
            (0.0..=1.0).contains(&pose.torso_backlerp),
            "torso_backlerp out of range 0.0..=1.0 at step {step}: {}",
            pose.torso_backlerp
        );

        let total_yaw =
            angle_mod(pose.legs_angles[YAW] + pose.torso_angles[YAW] + pose.head_angles[YAW]);
        assert_angle_near(
            total_yaw,
            250.0,
            0.05,
            "hierarchical yaw chain must sum to view_angles[YAW]",
        );
        let total_pitch =
            pose.legs_angles[PITCH] + pose.torso_angles[PITCH] + pose.head_angles[PITCH];
        assert_angle_near(
            total_pitch,
            40.0,
            0.05,
            "hierarchical pitch chain must sum to view_angles[PITCH]",
        );

        if pose.legs_action == Some(UiLegsAction::Turn) {
            saw_turn_shuffle = true;
        }
        assert_orthonormal_axis(&pose.legs_axis(), "legs_axis");
        assert_orthonormal_axis(&pose.torso_axis(), "torso_axis");
        assert_orthonormal_axis(&pose.head_axis(), "head_axis");
        last_pose = pose;
    }

    assert!(
        saw_turn_shuffle,
        "turning past 40 degrees while idle must trigger LEGS_TURN feet shuffle"
    );
    assert_eq!(
        last_pose.legs_action,
        Some(UiLegsAction::Idle),
        "legs must settle back to Idle after yaw converges"
    );
    assert_angle_near(
        last_pose.torso_angles[PITCH],
        30.0,
        0.1,
        "torso absorbs 75% of 40-deg pitch (30 deg)",
    );
    assert_angle_near(
        last_pose.head_angles[PITCH],
        10.0,
        0.1,
        "head absorbs remaining 25% of 40-deg pitch (10 deg)",
    );
}

#[test]
fn compute_frame_respects_fixedlegs_and_fixedtorso_directives() {
    let fixed_cfg = build_synthetic_animation_cfg("fixedlegs\nfixedtorso\n", None);
    let mut locked = UiPlayerPreviewState::new();
    let set_res = locked.set_model("sarge/default", Some(&fixed_cfg));
    assert!(set_res.is_ok(), "fixedlegs/fixedtorso cfg should parse");
    assert_eq!(locked.fixed_legs(), AxisLock::Fixed, "fixedlegs locked");
    assert_eq!(locked.fixed_torso(), AxisLock::Fixed, "fixedtorso locked");

    locked.set_info(
        UiPlayerAnim::LegsRun,
        UiPlayerAnim::TorsoStand,
        [-45.0, 210.0, 0.0],
        [-45.0, 300.0, 0.0],
        Some(UiWeaponId::Shotgun),
        UiChatState::Inactive,
        0,
    );
    let locked_pose = locked.compute_frame(500);
    assert_angle_near(
        locked_pose.torso_angles[PITCH],
        0.0,
        1e-3,
        "fixedtorso forces torso pitch to 0",
    );
    assert_angle_near(
        locked_pose.torso_angles[YAW],
        0.0,
        1e-3,
        "fixedlegs locks legs yaw to torso yaw (zero relative torso yaw)",
    );
    assert_angle_near(
        locked_pose.legs_angles[ROLL],
        0.0,
        1e-3,
        "fixedlegs zeroes legs roll",
    );
}

#[test]
fn compute_player_viewport_returns_valid_fov_and_origin() {
    let vp = compute_player_viewport(200.0, 300.0, 1.0, 1.0);
    assert!(
        vp.fov_x > 0.0 && vp.fov_x < 90.0,
        "viewport fov_x must be positive and sensible, got {}",
        vp.fov_x
    );
    assert!(
        vp.fov_y > vp.fov_x,
        "tall 200x300 box should have fov_y > fov_x ({} vs {})",
        vp.fov_y,
        vp.fov_x
    );
    assert!(
        vp.model_origin[0] > 50.0 && vp.model_origin[0].is_finite(),
        "model distance must be positive and finite, got {:?}",
        vp.model_origin
    );
}

#[test]
fn strafe_movement_splits_legs_45_and_torso_11_25_degrees() {
    let mut state = UiPlayerPreviewState::new();
    // Strafe left while running (`move_angles[YAW] = view_angles[YAW] + 90` => +45 deg legs adjust).
    state.set_info(
        UiPlayerAnim::LegsRun,
        UiPlayerAnim::TorsoStand,
        [0.0, 180.0, 0.0],
        [0.0, 270.0, 0.0],
        Some(UiWeaponId::Machinegun),
        UiChatState::Inactive,
        0,
    );

    let mut pose = state.compute_frame(0);
    for step in 1..=30 {
        pose = state.compute_frame(step * 20);
    }

    assert_angle_near(
        pose.legs_angles[YAW],
        225.0,
        0.1,
        "strafing left rotates legs +45 deg from view yaw (180 -> 225)",
    );
    let world_torso_yaw = angle_mod(pose.legs_angles[YAW] + pose.torso_angles[YAW]);
    assert_angle_near(
        world_torso_yaw,
        191.25,
        0.1,
        "strafing left rotates torso +11.25 deg (0.25 * 45) from view yaw",
    );
    let world_head_yaw =
        angle_mod(pose.legs_angles[YAW] + pose.torso_angles[YAW] + pose.head_angles[YAW]);
    assert_angle_near(
        world_head_yaw,
        180.0,
        0.1,
        "head remains aimed at view_angles[YAW] = 180",
    );
}

#[test]
fn set_model_preserves_previous_state_on_invalid_animation_cfg() {
    let mut state = UiPlayerPreviewState::new();
    let ok = state.set_model("visor/red", None);
    assert!(ok.is_ok(), "initial valid model load succeeds");

    let err = state.set_model("broken/skin", Some("sex m\nnot_a_number\n"));
    assert!(
        err.is_err(),
        "malformed animation.cfg must return Err from set_model"
    );
    assert_eq!(
        state.paths.model_name, "visor",
        "failed set_model must preserve previous model_name"
    );
    assert_eq!(
        state.paths.skin_name, "red",
        "failed set_model must preserve previous skin_name"
    );
}

#[test]
fn enums_round_trip_and_action_mappings() {
    assert_eq!(
        UiPlayerAnim::ALL.len(),
        MAX_ANIMATIONS,
        "UiPlayerAnim::ALL must contain all 25 Q3A animations"
    );
    for (idx, anim) in UiPlayerAnim::ALL.iter().copied().enumerate() {
        assert_eq!(anim.index(), idx, "index must match ALL position");
        assert_eq!(
            UiPlayerAnim::from_index(idx),
            Some(anim),
            "from_index must round-trip"
        );
        assert_eq!(
            UiPlayerAnim::from_raw(anim.raw_number()),
            Some(anim),
            "from_raw must round-trip raw_number"
        );
        assert_eq!(
            UiPlayerAnim::from_raw(anim.raw_number() | ANIM_TOGGLEBIT),
            Some(anim),
            "from_raw must strip ANIM_TOGGLEBIT"
        );
    }
    assert_eq!(
        UiPlayerAnim::from_index(MAX_ANIMATIONS),
        None,
        "out-of-range index returns None"
    );
    assert_eq!(
        UiPlayerAnim::from_raw(-1),
        None,
        "negative raw animation returns None"
    );

    assert_eq!(UiWeaponId::ALL.len(), 9, "9 classic Q3A arena weapons");
    for weapon in UiWeaponId::ALL {
        assert_eq!(
            UiWeaponId::from_raw(weapon.raw_id()),
            Some(weapon),
            "UiWeaponId raw_id must round-trip"
        );
        assert_eq!(
            weapon.barrel_model_path().is_some(),
            weapon.has_spinning_barrel(),
            "barrel_model_path presence must match has_spinning_barrel"
        );
    }
    assert_eq!(
        UiWeaponId::from_raw(0),
        None,
        "WP_NONE (0) is represented via Option::None"
    );
    assert_eq!(
        UiWeaponId::from_raw(10),
        None,
        "out-of-range weapon id returns None"
    );

    assert_eq!(
        UiTorsoAction::Stand.to_anim(Some(UiWeaponId::Gauntlet)),
        UiPlayerAnim::TorsoStand2,
        "Gauntlet stand maps to TORSO_STAND2"
    );
    assert_eq!(
        UiTorsoAction::Attack.to_anim(Some(UiWeaponId::Gauntlet)),
        UiPlayerAnim::TorsoAttack2,
        "Gauntlet attack maps to TORSO_ATTACK2"
    );
    assert_eq!(
        UiTorsoAction::Stand.to_anim(Some(UiWeaponId::Railgun)),
        UiPlayerAnim::TorsoStand,
        "Railgun stand maps to TORSO_STAND"
    );
    assert_eq!(
        UiTorsoAction::from_anim(UiPlayerAnim::TorsoDrop),
        Some(UiTorsoAction::Drop),
        "TorsoDrop maps to Drop action"
    );
    assert_eq!(
        UiTorsoAction::from_anim(UiPlayerAnim::LegsIdle),
        None,
        "legs anim does not map to torso action"
    );

    for action in [
        UiLegsAction::Idle,
        UiLegsAction::Run,
        UiLegsAction::Jump,
        UiLegsAction::Land,
        UiLegsAction::Turn,
    ] {
        assert_eq!(
            UiLegsAction::from_anim(action.to_anim()),
            Some(action),
            "UiLegsAction must round-trip through UiPlayerAnim"
        );
    }
}

// =============================================================================
// 5. Real `pak0.pk3` Integration Tests (gracefully skipped if absent)
// =============================================================================

#[test]
fn real_pak0_player_and_weapon_asset_paths_exist() {
    let Some(paks) = open_real_pak0() else {
        return;
    };

    for model_skin in [
        "sarge/default",
        "sarge/krusade",
        "visor/default",
        "visor/red",
    ] {
        let paths = resolve_player_model_paths(model_skin);
        for asset in [
            &paths.legs_model,
            &paths.torso_model,
            &paths.head_model,
            &paths.legs_skin,
            &paths.torso_skin,
            &paths.head_skin,
            &paths.animation_cfg,
        ] {
            assert!(
                paks.contains_file(asset),
                "expected asset '{asset}' for '{model_skin}' to exist in pak0.pk3"
            );
        }
    }

    for weapon in UiWeaponId::ALL {
        assert!(
            paks.contains_file(weapon.world_model_path()),
            "weapon world model '{}' must exist in pak0.pk3",
            weapon.world_model_path()
        );
        assert!(
            paks.contains_file(weapon.flash_model_path()),
            "weapon flash model '{}' must exist in pak0.pk3",
            weapon.flash_model_path()
        );
        if let Some(barrel) = weapon.barrel_model_path() {
            assert!(
                paks.contains_file(barrel),
                "weapon barrel model '{barrel}' must exist in pak0.pk3"
            );
        }
    }
}

#[test]
fn real_pak0_sarge_and_visor_animation_cfgs_exact_skip() {
    let Some(paks) = open_real_pak0() else {
        return;
    };

    let Ok(Some(sarge_bytes)) = paks.read_file("models/players/sarge/animation.cfg") else {
        panic!("failed to read models/players/sarge/animation.cfg from pak0.pk3");
    };
    let sarge_text = String::from_utf8_lossy(&sarge_bytes);
    let Ok(sarge_anims) = parse_ui_animation_cfg(&sarge_text) else {
        panic!("sarge/animation.cfg should parse cleanly");
    };
    assert_eq!(
        sarge_anims[UiPlayerAnim::TorsoGesture.index()].first_frame,
        90,
        "sarge TORSO_GESTURE starts at frame 90"
    );
    assert_eq!(
        sarge_anims[UiPlayerAnim::LegsWalkCr.index()].first_frame,
        90,
        "sarge LEGS_WALKCR (153 - skip 63) must adjust to frame 90"
    );
    assert_eq!(
        sarge_anims[UiPlayerAnim::LegsIdle.index()].first_frame,
        166,
        "sarge LEGS_IDLE (229 - skip 63) must adjust to frame 166"
    );
    assert_eq!(
        sarge_anims[UiPlayerAnim::LegsTurn.index()].first_frame,
        184,
        "sarge LEGS_TURN (247 - skip 63) must adjust to frame 184"
    );
    assert_eq!(
        sarge_anims,
        default_ui_animations(),
        "default_ui_animations must match real sarge/animation.cfg"
    );

    let Ok(Some(visor_bytes)) = paks.read_file("models/players/visor/animation.cfg") else {
        panic!("failed to read models/players/visor/animation.cfg from pak0.pk3");
    };
    let visor_text = String::from_utf8_lossy(&visor_bytes);
    let Ok(visor_parsed) = parse_ui_animation_cfg_with_metadata(&visor_text) else {
        panic!("visor/animation.cfg should parse cleanly");
    };
    assert_eq!(
        visor_parsed.metadata.sex.as_deref(),
        Some("m"),
        "visor sex should be 'm'"
    );
    assert_eq!(
        visor_parsed.metadata.footsteps.as_deref(),
        Some("normal"),
        "visor footsteps should be 'normal'"
    );
    assert_eq!(
        visor_parsed.animations[UiPlayerAnim::LegsWalkCr.index()].first_frame,
        90,
        "visor LEGS_WALKCR (153 - skip 63) must adjust to frame 90"
    );
    assert_eq!(
        visor_parsed.animations[UiPlayerAnim::LegsIdle.index()].first_frame,
        157,
        "visor LEGS_IDLE (220 - skip 63) must adjust to frame 157"
    );
    assert_eq!(
        visor_parsed.animations[UiPlayerAnim::LegsTurn.index()].first_frame,
        177,
        "visor LEGS_TURN (240 - skip 63) must adjust to frame 177"
    );
}

#[test]
fn real_pak0_all_23_classic_player_animation_cfgs_parse() {
    let Some(paks) = open_real_pak0() else {
        return;
    };

    for model in [
        "anarki",
        "biker",
        "bitterman",
        "bones",
        "crash",
        "doom",
        "grunt",
        "hunter",
        "keel",
        "klesk",
        "lucy",
        "major",
        "mynx",
        "orbb",
        "ranger",
        "razor",
        "sarge",
        "slash",
        "sorlag",
        "tankjr",
        "uriel",
        "visor",
        "xaero",
    ] {
        let paths = resolve_player_model_paths(model);
        let Ok(Some(bytes)) = paks.read_file(&paths.animation_cfg) else {
            panic!("expected to read {} from pak0.pk3", paths.animation_cfg);
        };
        let text = String::from_utf8_lossy(&bytes);
        let Ok(anims) = parse_ui_animation_cfg(&text) else {
            panic!(
                "real pak0 animation file '{}' failed to parse",
                paths.animation_cfg
            );
        };
        for (idx, def) in anims.iter().enumerate() {
            assert!(
                def.num_frames > 0 && def.frame_lerp > 0,
                "real anim '{}' row {idx} must have positive num_frames and frame_lerp",
                paths.animation_cfg
            );
        }
    }
}

#[test]
fn real_pak0_sarge_and_visor_50_frame_preview_simulation() {
    let Some(paks) = open_real_pak0() else {
        return;
    };

    let Ok(Some(sarge_bytes)) = paks.read_file("models/players/sarge/animation.cfg") else {
        panic!("failed to read sarge/animation.cfg");
    };
    let Ok(Some(visor_bytes)) = paks.read_file("models/players/visor/animation.cfg") else {
        panic!("failed to read visor/animation.cfg");
    };
    let sarge_text = String::from_utf8_lossy(&sarge_bytes);
    let visor_text = String::from_utf8_lossy(&visor_bytes);

    for (model_skin, cfg_text) in [
        ("sarge/krusade", sarge_text.as_ref()),
        ("visor/red", visor_text.as_ref()),
    ] {
        let mut preview = UiPlayerPreviewState::new();
        let set_res = preview.set_model(model_skin, Some(cfg_text));
        assert!(
            set_res.is_ok(),
            "set_model('{model_skin}') with real cfg should succeed"
        );
        preview.set_info(
            UiPlayerAnim::LegsIdle,
            UiPlayerAnim::TorsoStand,
            [0.0, 150.0, 0.0],
            [0.0, 150.0, 0.0],
            Some(UiWeaponId::Machinegun),
            UiChatState::Inactive,
            1000,
        );

        let mut saw_weapon_swap = false;
        let mut saw_flash = false;
        let mut saw_gesture = false;

        for frame_idx in 0_i32..50_i32 {
            let now_ms = 1000 + frame_idx * 40;
            if frame_idx == 5 {
                preview.view_angles = [15.0, 220.0, 0.0];
                preview.move_angles = [15.0, 220.0, 0.0];
            } else if frame_idx == 10 {
                preview.trigger_weapon_switch(UiWeaponId::Railgun, now_ms);
            } else if frame_idx == 30 {
                preview.trigger_attack(now_ms);
            } else if frame_idx == 45 {
                preview.trigger_gesture(now_ms);
            }

            let pose = preview.compute_frame(now_ms);
            assert!(
                (0.0..=1.0).contains(&pose.legs_backlerp),
                "{model_skin} frame {frame_idx}: legs_backlerp out of bounds: {}",
                pose.legs_backlerp
            );
            assert!(
                (0.0..=1.0).contains(&pose.torso_backlerp),
                "{model_skin} frame {frame_idx}: torso_backlerp out of bounds: {}",
                pose.torso_backlerp
            );
            assert!(
                pose.legs_frame >= 0 && pose.torso_frame >= 0,
                "{model_skin} frame {frame_idx}: frame indices must be non-negative"
            );
            assert_orthonormal_axis(&pose.legs_axis(), model_skin);
            assert_orthonormal_axis(&pose.torso_axis(), model_skin);
            assert_orthonormal_axis(&pose.head_axis(), model_skin);

            if pose.active_weapon == Some(UiWeaponId::Railgun) {
                saw_weapon_swap = true;
            }
            if pose.muzzle_flash_active {
                saw_flash = true;
            }
            if pose.torso_action == Some(UiTorsoAction::Gesture) {
                saw_gesture = true;
            }
        }

        assert!(
            saw_weapon_swap,
            "{model_skin}: 50-frame run must complete weapon switch to Railgun"
        );
        assert!(
            saw_flash,
            "{model_skin}: 50-frame run must observe active muzzle flash on attack"
        );
        assert!(
            saw_gesture,
            "{model_skin}: 50-frame run must observe Gesture state"
        );
    }
}
