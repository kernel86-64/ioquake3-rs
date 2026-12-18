use ioq3_cgame::cg_main::{
    CG_CONSOLE_COMMANDS, CG_CVAR_TABLE, CG_SERVER_FORWARDED_COMMANDS, CgCommandContext,
    CgConsoleAction, CgCvars, CvarToggle, DEFAULT_MODEL, ForceModelChange, MAX_PARTICLES,
    MAX_TELL_COMMAND_LEN, MAX_VIEWSIZE, MIN_VIEWSIZE, PARTICLE_GRAVITY, PARTICLE_MAX_WEATHER_DIST,
    Particle, ParticlePool, ParticleType, ScoreToggle, TeamOverlaySync, ZoomToggle,
    dispatch_cg_console_command, lookup_cvar_def,
};
use ioq3_qcommon::cvar::{
    CVAR_ARCHIVE, CVAR_CHEAT, CVAR_ROM, CVAR_SYSTEMINFO, CVAR_USERINFO, CvarSystem,
};
use ioq3_qcommon::q_math::{
    AXIS_DEFAULT, angles_to_axis, dot_product, vector_length, vector_subtract,
};
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RefDef, RefEntity,
    RefExport, StereoFrame,
};

#[derive(Clone, Debug)]
struct RecordedPoly {
    shader: QHandle,
    verts: Vec<PolyVert>,
}

#[derive(Default)]
struct MockRefExport {
    polys: Vec<RecordedPoly>,
}

impl MockRefExport {
    fn clear_polys(&mut self) {
        self.polys.clear();
    }
}

impl RefExport for MockRefExport {
    fn begin_registration(&mut self) -> GlConfig {
        GlConfig::default()
    }

    fn register_model(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn register_skin(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn register_shader(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn register_shader_no_mip(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }

    fn load_world(&mut self, _name: &str) {}

    fn end_registration(&mut self) {}

    fn clear_scene(&mut self) {
        self.polys.clear();
    }

    fn add_ref_entity_to_scene(&mut self, _entity: &RefEntity) {}

    fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
        self.polys.push(RecordedPoly {
            shader,
            verts: verts.to_vec(),
        });
    }

    fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
        None
    }

    fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}

    fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}

    fn render_scene(&mut self, _refdef: &RefDef) {}

    fn set_color(&mut self, _rgba: Option<[f32; 4]>) {}

    fn draw_stretch_pic(
        &mut self,
        _x: f32,
        _y: f32,
        _w: f32,
        _h: f32,
        _s1: f32,
        _t1: f32,
        _s2: f32,
        _t2: f32,
        _shader: QHandle,
    ) {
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

fn approx_eq(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: actual={actual}, expected={expected}, eps={eps}"
    );
}

fn approx_vec3(actual: [f32; 3], expected: [f32; 3], eps: f32, label: &str) {
    for axis in 0..3 {
        approx_eq(actual[axis], expected[axis], eps, label);
    }
}

fn quad_centroid(verts: &[PolyVert]) -> [f32; 3] {
    assert_eq!(verts.len(), 4, "particle polygon must be a 4-vertex quad");
    [
        (verts[0].xyz[0] + verts[1].xyz[0] + verts[2].xyz[0] + verts[3].xyz[0]) * 0.25,
        (verts[0].xyz[1] + verts[1].xyz[1] + verts[2].xyz[1] + verts[3].xyz[1]) * 0.25,
        (verts[0].xyz[2] + verts[1].xyz[2] + verts[2].xyz[2] + verts[3].xyz[2]) * 0.25,
    ]
}

// ============================================================================
// Part 1: CGame Cvar Table & CgCvars tests
// ============================================================================

#[test]
fn cvar_table_contains_all_core_cvars_with_authentic_defaults_and_flags() {
    let archive = CVAR_ARCHIVE.cast_unsigned();
    let cheat = CVAR_CHEAT.cast_unsigned();
    let rom = CVAR_ROM.cast_unsigned();
    let userinfo = CVAR_USERINFO.cast_unsigned();
    let systeminfo = CVAR_SYSTEMINFO.cast_unsigned();

    let required: &[(&str, &str, u32)] = &[
        ("cg_autoswitch", "1", archive),
        ("cg_drawGun", "1", archive),
        ("cg_fov", "90", archive),
        ("cg_zoomfov", "22.5", archive),
        ("cg_viewsize", "100", archive),
        ("cg_shadows", "1", archive),
        ("cg_gibs", "1", archive),
        ("cg_draw2D", "1", archive),
        ("cg_drawStatus", "1", archive),
        ("cg_drawTimer", "0", archive),
        ("cg_drawFPS", "0", archive),
        ("cg_drawSnapshot", "0", archive),
        ("cg_draw3dIcons", "1", archive),
        ("cg_drawIcons", "1", archive),
        ("cg_drawAmmoWarning", "1", archive),
        ("cg_drawAttacker", "1", archive),
        ("cg_drawRewards", "1", archive),
        ("cg_drawCrosshair", "4", archive),
        ("cg_drawCrosshairNames", "1", archive),
        ("cg_crosshairSize", "24", archive),
        ("cg_crosshairHealth", "1", archive),
        ("cg_brassTime", "2500", archive),
        ("cg_marks", "1", archive),
        ("cg_lagometer", "1", archive),
        ("cg_railTrailTime", "400", archive),
        ("cg_thirdPerson", "0", 0),
        ("cg_thirdPersonRange", "40", cheat),
        ("cg_thirdPersonAngle", "0", cheat),
        ("cg_bobup", "0.005", cheat),
        ("cg_bobpitch", "0.002", archive),
        ("cg_bobroll", "0.002", archive),
        ("cg_runpitch", "0.002", archive),
        ("cg_runroll", "0.005", archive),
        ("cg_predictItems", "1", archive),
        ("cg_deferPlayers", "1", archive),
        ("cg_teamChatTime", "3000", archive),
        ("cg_teamChatHeight", "0", archive),
        ("cg_errordecay", "100", 0),
        ("teamoverlay", "0", rom | userinfo),
        ("cl_paused", "0", rom),
        ("pmove_fixed", "0", systeminfo),
        ("pmove_msec", "8", systeminfo),
    ];

    for &(name, expected_default, expected_flags) in required {
        let Some(def) = lookup_cvar_def(name) else {
            panic!("missing cvar {name} in CG_CVAR_TABLE");
        };
        assert_eq!(
            def.default_value, expected_default,
            "default mismatch for {name}"
        );
        assert_eq!(def.flags, expected_flags, "flags mismatch for {name}");
    }

    // Case-insensitive lookup parity (`cg_errorDecay` -> `cg_errordecay`).
    assert!(
        lookup_cvar_def("CG_ERRORDECAY").is_some(),
        "lookup_cvar_def must match ASCII case-insensitively"
    );

    // Ensure no duplicate names exist in CG_CVAR_TABLE.
    for (idx, a) in CG_CVAR_TABLE.iter().enumerate() {
        for b in CG_CVAR_TABLE.iter().skip(idx + 1) {
            assert!(
                !a.name.eq_ignore_ascii_case(b.name),
                "duplicate cvar in CG_CVAR_TABLE: {} and {}",
                a.name,
                b.name
            );
        }
    }
}

#[test]
fn register_into_populates_cvar_system_and_model_cvars() {
    let mut sys = CvarSystem::new();
    let _ = CgCvars::register_into(&mut sys);

    for def in CG_CVAR_TABLE {
        assert!(
            sys.exists(def.name.as_bytes()),
            "cvar {} must be registered in CvarSystem",
            def.name
        );
        assert_eq!(
            sys.variable_string(def.name.as_bytes()),
            def.default_value.as_bytes(),
            "registered default string mismatch for {}",
            def.name
        );
    }

    // Player model cvars registered by CG_RegisterCvars.
    for model_cvar in ["model", "headmodel", "team_model", "team_headmodel"] {
        assert_eq!(
            sys.variable_string(model_cvar.as_bytes()),
            DEFAULT_MODEL.as_bytes(),
            "default value mismatch for player cvar {model_cvar}"
        );
        assert_ne!(
            sys.flags(model_cvar.as_bytes()) & (CVAR_USERINFO | CVAR_ARCHIVE),
            0,
            "{model_cvar} must carry USERINFO | ARCHIVE flags"
        );
    }
}

#[test]
fn register_into_populates_typed_cg_cvars_defaults() {
    let mut sys = CvarSystem::new();
    let cg = CgCvars::register_into(&mut sys);

    assert_eq!(
        cg.autoswitch,
        CvarToggle::Enabled,
        "cg_autoswitch defaults enabled"
    );
    assert_eq!(cg.draw_gun, 1, "cg_drawGun defaults to 1");
    approx_eq(cg.fov, 90.0, 1e-6, "cg_fov default");
    approx_eq(cg.zoom_fov, 22.5, 1e-6, "cg_zoomfov default");
    assert_eq!(cg.viewsize, 100, "cg_viewsize default");
    assert_eq!(cg.shadows, 1, "cg_shadows default");
    assert_eq!(cg.gibs, CvarToggle::Enabled, "cg_gibs default");
    assert_eq!(cg.draw_2d, CvarToggle::Enabled, "cg_draw2D default");
    assert_eq!(cg.draw_status, CvarToggle::Enabled, "cg_drawStatus default");
    assert_eq!(cg.draw_timer, CvarToggle::Disabled, "cg_drawTimer default");
    assert_eq!(cg.draw_fps, CvarToggle::Disabled, "cg_drawFPS default");
    assert_eq!(
        cg.draw_snapshot,
        CvarToggle::Disabled,
        "cg_drawSnapshot default"
    );
    assert_eq!(
        cg.draw_3d_icons,
        CvarToggle::Enabled,
        "cg_draw3dIcons default"
    );
    assert_eq!(cg.draw_icons, CvarToggle::Enabled, "cg_drawIcons default");
    assert_eq!(
        cg.draw_ammo_warning,
        CvarToggle::Enabled,
        "cg_drawAmmoWarning default"
    );
    assert_eq!(
        cg.draw_attacker,
        CvarToggle::Enabled,
        "cg_drawAttacker default"
    );
    assert_eq!(
        cg.draw_rewards,
        CvarToggle::Enabled,
        "cg_drawRewards default"
    );
    assert_eq!(cg.draw_crosshair, 4, "cg_drawCrosshair default");
    assert_eq!(
        cg.draw_crosshair_names,
        CvarToggle::Enabled,
        "cg_drawCrosshairNames default"
    );
    approx_eq(cg.crosshair_size, 24.0, 1e-6, "cg_crosshairSize default");
    assert_eq!(
        cg.crosshair_health,
        CvarToggle::Enabled,
        "cg_crosshairHealth default"
    );
    assert_eq!(cg.brass_time, 2500, "cg_brassTime default");
    assert_eq!(cg.add_marks, CvarToggle::Enabled, "cg_marks default");
    assert_eq!(cg.lagometer, CvarToggle::Enabled, "cg_lagometer default");
    approx_eq(cg.rail_trail_time, 400.0, 1e-6, "cg_railTrailTime default");
    assert_eq!(
        cg.third_person,
        CvarToggle::Disabled,
        "cg_thirdPerson default"
    );
    approx_eq(
        cg.third_person_range,
        40.0,
        1e-6,
        "cg_thirdPersonRange default",
    );
    approx_eq(
        cg.third_person_angle,
        0.0,
        1e-6,
        "cg_thirdPersonAngle default",
    );
    approx_eq(cg.bob_up, 0.005, 1e-6, "cg_bobup default");
    approx_eq(cg.bob_pitch, 0.002, 1e-6, "cg_bobpitch default");
    approx_eq(cg.bob_roll, 0.002, 1e-6, "cg_bobroll default");
    approx_eq(cg.run_pitch, 0.002, 1e-6, "cg_runpitch default");
    approx_eq(cg.run_roll, 0.005, 1e-6, "cg_runroll default");
    assert_eq!(
        cg.predict_items,
        CvarToggle::Enabled,
        "cg_predictItems default"
    );
    assert_eq!(
        cg.defer_players,
        CvarToggle::Enabled,
        "cg_deferPlayers default"
    );
    assert_eq!(cg.team_chat_time, 3000, "cg_teamChatTime default");
    assert_eq!(cg.team_chat_height, 0, "cg_teamChatHeight default");
    approx_eq(cg.error_decay, 100.0, 1e-6, "cg_errordecay default");
}

#[test]
fn sync_from_tracks_live_cvar_modifications() {
    let mut sys = CvarSystem::new();
    let mut cg = CgCvars::register_into(&mut sys);

    sys.set(b"cg_autoswitch", b"0");
    sys.set(b"cg_drawGun", b"2");
    sys.set(b"cg_fov", b"110.5");
    sys.set(b"cg_zoomfov", b"35.0");
    sys.set(b"cg_viewsize", b"80");
    sys.set(b"cg_shadows", b"2");
    sys.set(b"cg_gibs", b"0");
    sys.set(b"cg_draw2D", b"0");
    sys.set(b"cg_drawTimer", b"1");
    sys.set(b"cg_drawFPS", b"1");
    sys.set(b"cg_drawSnapshot", b"1");
    sys.set(b"cg_drawCrosshair", b"7");
    sys.set(b"cg_crosshairSize", b"32");
    sys.set(b"cg_crosshairHealth", b"0");
    sys.set(b"cg_brassTime", b"5000");
    sys.set(b"cg_marks", b"0");
    sys.set(b"cg_lagometer", b"0");
    sys.set(b"cg_railTrailTime", b"900");
    sys.set(b"cg_thirdPerson", b"1");
    sys.set(b"cg_thirdPersonRange", b"85");
    sys.set(b"cg_thirdPersonAngle", b"45");
    sys.set(b"cg_bobup", b"0.01");
    sys.set(b"cg_bobpitch", b"0.004");
    sys.set(b"cg_bobroll", b"0.006");
    sys.set(b"cg_runpitch", b"0.003");
    sys.set(b"cg_runroll", b"0.008");
    sys.set(b"cg_predictItems", b"0");
    sys.set(b"cg_deferPlayers", b"0");
    sys.set(b"cg_teamChatTime", b"6000");
    sys.set(b"cg_teamChatHeight", b"6");
    sys.set(b"cg_errorDecay", b"250");

    cg.sync_from(&sys);

    assert_eq!(cg.autoswitch, CvarToggle::Disabled, "autoswitch synced");
    assert_eq!(cg.draw_gun, 2, "draw_gun synced");
    approx_eq(cg.fov, 110.5, 1e-4, "fov synced");
    approx_eq(cg.zoom_fov, 35.0, 1e-4, "zoom_fov synced");
    assert_eq!(cg.viewsize, 80, "viewsize synced");
    assert_eq!(cg.shadows, 2, "shadows synced");
    assert_eq!(cg.gibs, CvarToggle::Disabled, "gibs synced");
    assert_eq!(cg.draw_2d, CvarToggle::Disabled, "draw_2d synced");
    assert_eq!(cg.draw_timer, CvarToggle::Enabled, "draw_timer synced");
    assert_eq!(cg.draw_fps, CvarToggle::Enabled, "draw_fps synced");
    assert_eq!(
        cg.draw_snapshot,
        CvarToggle::Enabled,
        "draw_snapshot synced"
    );
    assert_eq!(cg.draw_crosshair, 7, "draw_crosshair synced");
    approx_eq(cg.crosshair_size, 32.0, 1e-4, "crosshair_size synced");
    assert_eq!(
        cg.crosshair_health,
        CvarToggle::Disabled,
        "crosshair_health synced"
    );
    assert_eq!(cg.brass_time, 5000, "brass_time synced");
    assert_eq!(cg.add_marks, CvarToggle::Disabled, "add_marks synced");
    assert_eq!(cg.lagometer, CvarToggle::Disabled, "lagometer synced");
    approx_eq(cg.rail_trail_time, 900.0, 1e-4, "rail_trail_time synced");
    assert_eq!(cg.third_person, CvarToggle::Enabled, "third_person synced");
    approx_eq(
        cg.third_person_range,
        85.0,
        1e-4,
        "third_person_range synced",
    );
    approx_eq(
        cg.third_person_angle,
        45.0,
        1e-4,
        "third_person_angle synced",
    );
    approx_eq(cg.bob_up, 0.01, 1e-5, "bob_up synced");
    approx_eq(cg.bob_pitch, 0.004, 1e-5, "bob_pitch synced");
    approx_eq(cg.bob_roll, 0.006, 1e-5, "bob_roll synced");
    approx_eq(cg.run_pitch, 0.003, 1e-5, "run_pitch synced");
    approx_eq(cg.run_roll, 0.008, 1e-5, "run_roll synced");
    assert_eq!(
        cg.predict_items,
        CvarToggle::Disabled,
        "predict_items synced"
    );
    assert_eq!(
        cg.defer_players,
        CvarToggle::Disabled,
        "defer_players synced"
    );
    assert_eq!(cg.team_chat_time, 6000, "team_chat_time synced");
    assert_eq!(cg.team_chat_height, 6, "team_chat_height synced");
    approx_eq(cg.error_decay, 250.0, 1e-4, "error_decay synced");
}

#[test]
fn register_into_preserves_preexisting_user_cvar_values_and_enforces_flags() {
    let mut sys = CvarSystem::new();
    sys.init();
    sys.set(b"sv_cheats", b"0");
    sys.set_latched(b"cg_fov", b"115");
    sys.set_latched(b"cg_drawFPS", b"1");

    let mut cg = CgCvars::register_into(&mut sys);

    approx_eq(cg.fov, 115.0, 1e-5, "preexisting cg_fov must be preserved");
    assert!(
        cg.draw_fps.is_enabled(),
        "preexisting cg_drawFPS must be preserved"
    );
    assert_ne!(
        sys.flags(b"cg_fov") & CVAR_ARCHIVE,
        0,
        "register_into must merge CVAR_ARCHIVE onto user-created cvar"
    );

    // Non-forced updates to cheat/ROM cvars are blocked when sv_cheats == 0.
    sys.set_latched(b"cg_thirdPersonRange", b"120");
    sys.set_latched(b"cl_paused", b"1");
    cg.sync_from(&sys);
    approx_eq(
        cg.third_person_range,
        40.0,
        1e-5,
        "cheat-protected cg_thirdPersonRange must ignore unforced change when sv_cheats=0",
    );
    assert_eq!(
        cg.paused,
        CvarToggle::Disabled,
        "ROM cl_paused must ignore unforced change"
    );
}

#[test]
fn update_cvars_syncs_teamoverlay_and_detects_force_model_changes() {
    let mut sys = CvarSystem::new();
    let mut cg = CgCvars::register_into(&mut sys);

    // First update syncs initial teamoverlay ("0") and sees no forceModel change.
    let first = cg.update_cvars(&mut sys);
    assert_eq!(
        first.team_overlay,
        TeamOverlaySync::Disabled,
        "initial teamoverlay sync disables overlay"
    );
    assert_eq!(
        first.force_model,
        ForceModelChange::Unchanged,
        "unchanged cg_forceModel must not trigger model reload"
    );
    assert_eq!(
        sys.variable_string(b"teamoverlay"),
        b"0",
        "teamoverlay cvar synced to 0"
    );

    // Second update with no changes is a no-op.
    let idle = cg.update_cvars(&mut sys);
    assert_eq!(
        idle.team_overlay,
        TeamOverlaySync::Unchanged,
        "unmodified cg_drawTeamOverlay does not re-sync"
    );
    assert_eq!(
        idle.force_model,
        ForceModelChange::Unchanged,
        "unmodified cg_forceModel stays unchanged"
    );

    // Enable team overlay and forceModel.
    sys.set(b"cg_drawTeamOverlay", b"1");
    sys.set(b"cg_forceModel", b"1");
    let changed = cg.update_cvars(&mut sys);
    assert_eq!(
        changed.team_overlay,
        TeamOverlaySync::Enabled,
        "enabling cg_drawTeamOverlay enables teamoverlay"
    );
    assert_eq!(
        changed.force_model,
        ForceModelChange::Changed,
        "toggling cg_forceModel reports ForceModelChange::Changed"
    );
    assert_eq!(
        sys.variable_string(b"teamoverlay"),
        b"1",
        "teamoverlay cvar synced to 1"
    );
    assert_eq!(
        cg.force_model,
        CvarToggle::Enabled,
        "CgCvars::force_model reflects updated value"
    );
}

// ============================================================================
// Part 2: CGame Console Command Dispatcher tests
// ============================================================================

#[test]
fn dispatch_scores_and_zoom_toggles() {
    let ctx = CgCommandContext::default();
    assert_eq!(
        dispatch_cg_console_command("+scores", &ctx),
        CgConsoleAction::ShowScores(ScoreToggle::Show),
        "+scores shows scoreboard"
    );
    assert_eq!(
        dispatch_cg_console_command("-scores", &ctx),
        CgConsoleAction::ShowScores(ScoreToggle::Hide),
        "-scores hides scoreboard"
    );
    assert_eq!(
        dispatch_cg_console_command("+SCORES", &ctx),
        CgConsoleAction::ShowScores(ScoreToggle::Show),
        "command matching is case-insensitive"
    );
    assert_eq!(
        dispatch_cg_console_command("+zoom", &ctx),
        CgConsoleAction::Zoom(ZoomToggle::ZoomIn),
        "+zoom engages zoom"
    );
    assert_eq!(
        dispatch_cg_console_command("-Zoom", &ctx),
        CgConsoleAction::Zoom(ZoomToggle::ZoomOut),
        "-zoom releases zoom"
    );
}

#[test]
fn dispatch_viewpos_formats_truncated_coordinates_and_yaw() {
    let ctx = CgCommandContext {
        view_origin: [128.9, -42.7, 64.2],
        view_yaw: 270.8,
        ..CgCommandContext::default()
    };
    assert_eq!(
        dispatch_cg_console_command("viewpos", &ctx),
        CgConsoleAction::ViewPos("(128 -42 64) : 270".to_owned()),
        "viewpos must match C CG_Viewpos_f integer truncation format"
    );

    let neg_ctx = CgCommandContext {
        view_origin: [-0.9, 0.0, 1024.5],
        view_yaw: -90.6,
        ..CgCommandContext::default()
    };
    assert_eq!(
        dispatch_cg_console_command("VIEWPOS", &neg_ctx),
        CgConsoleAction::ViewPos("(0 0 1024) : -90".to_owned()),
        "viewpos truncates toward zero for negative fractions"
    );
}

#[test]
fn dispatch_weapon_commands_and_slot_bounds() {
    let ctx = CgCommandContext::default();
    assert_eq!(
        dispatch_cg_console_command("weapnext", &ctx),
        CgConsoleAction::WeaponNext,
        "weapnext dispatches WeaponNext"
    );
    assert_eq!(
        dispatch_cg_console_command("weapprev", &ctx),
        CgConsoleAction::WeaponPrev,
        "weapprev dispatches WeaponPrev"
    );
    assert_eq!(
        dispatch_cg_console_command("weapon 7", &ctx),
        CgConsoleAction::WeaponSelect(7),
        "weapon 7 selects railgun slot 7"
    );
    assert_eq!(
        dispatch_cg_console_command("weapon 1", &ctx),
        CgConsoleAction::WeaponSelect(1),
        "weapon 1 is lowest valid weapon slot"
    );
    assert_eq!(
        dispatch_cg_console_command("weapon 15", &ctx),
        CgConsoleAction::WeaponSelect(15),
        "weapon 15 is highest valid weapon slot (MAX_WEAPONS - 1)"
    );

    for invalid in [
        "weapon",
        "weapon 0",
        "weapon -3",
        "weapon 16",
        "weapon rail",
    ] {
        let action = dispatch_cg_console_command(invalid, &ctx);
        assert_eq!(
            action,
            CgConsoleAction::NoOp,
            "out-of-range weapon command '{invalid}' must be handled as NoOp"
        );
        assert!(
            action.is_handled(),
            "recognized weapon command '{invalid}' must report is_handled() == true"
        );
    }
}

#[test]
fn dispatch_sizeup_and_sizedown_clamp_to_30_through_100() {
    let cases: &[(i32, &str, i32)] = &[
        (80, "sizeup", 10),
        (80, "sizedown", -10),
        (MAX_VIEWSIZE, "sizeup", 0),
        (MAX_VIEWSIZE, "sizedown", -10),
        (MIN_VIEWSIZE, "sizedown", 0),
        (MIN_VIEWSIZE, "sizeup", 10),
        (95, "sizeup", 5),
        (35, "sizedown", -5),
        (120, "sizeup", -20),
        (10, "sizedown", 20),
    ];

    for &(initial, cmd, expected_delta) in cases {
        let ctx = CgCommandContext {
            view_size: initial,
            ..CgCommandContext::default()
        };
        let action = dispatch_cg_console_command(cmd, &ctx);
        assert_eq!(
            action,
            CgConsoleAction::ViewSizeDelta(expected_delta),
            "cmd '{cmd}' from view_size={initial} must yield delta {expected_delta}"
        );
        let resulting = initial + expected_delta;
        assert!(
            (MIN_VIEWSIZE..=MAX_VIEWSIZE).contains(&resulting),
            "resulting view_size {resulting} must remain within {MIN_VIEWSIZE}..={MAX_VIEWSIZE}"
        );
    }
}

#[test]
fn dispatch_tell_target_and_tell_attacker_commands() {
    let ctx = CgCommandContext {
        crosshair_client: Some(3),
        attacker_client: Some(7),
        ..CgCommandContext::default()
    };

    assert_eq!(
        dispatch_cg_console_command("tell_target watch out behind you", &ctx),
        CgConsoleAction::TellTarget("tell 3 watch out behind you".to_owned()),
        "tell_target formats tell <client> <msg>"
    );
    assert_eq!(
        dispatch_cg_console_command("tell_target \"incoming rocket\"", &ctx),
        CgConsoleAction::TellTarget("tell 3 incoming rocket".to_owned()),
        "tell_target unquotes single quoted argument via CmdSystem"
    );
    assert_eq!(
        dispatch_cg_console_command("tell_attacker nice rail shot", &ctx),
        CgConsoleAction::TellAttacker("tell 7 nice rail shot".to_owned()),
        "tell_attacker formats tell <client> <msg>"
    );

    // Long messages are truncated to MAX_TELL_COMMAND_LEN (127 bytes).
    let long_msg = format!("tell_target {}", "x".repeat(200));
    let CgConsoleAction::TellTarget(formatted) = dispatch_cg_console_command(&long_msg, &ctx)
    else {
        panic!("expected TellTarget action for long tell_target message");
    };
    assert_eq!(
        formatted.len(),
        MAX_TELL_COMMAND_LEN,
        "long tell command must be capped to C 128-byte buffer minus NUL"
    );

    // Missing or negative target/attacker yields handled NoOp.
    let empty_ctx = CgCommandContext {
        crosshair_client: None,
        attacker_client: Some(-1),
        ..CgCommandContext::default()
    };
    assert_eq!(
        dispatch_cg_console_command("tell_target hello", &empty_ctx),
        CgConsoleAction::NoOp,
        "tell_target with no crosshair player is a handled NoOp"
    );
    assert_eq!(
        dispatch_cg_console_command("tell_attacker hello", &empty_ctx),
        CgConsoleAction::NoOp,
        "tell_attacker with negative attacker is a handled NoOp"
    );
}

#[test]
fn dispatch_model_testing_orbit_deferred_tcmd_and_unknown_commands() {
    let ctx = CgCommandContext {
        crosshair_client: Some(4),
        ..CgCommandContext::default()
    };

    assert_eq!(
        dispatch_cg_console_command("testgun", &ctx),
        CgConsoleAction::TestGun,
        "testgun dispatches TestGun"
    );
    assert_eq!(
        dispatch_cg_console_command("testmodel", &ctx),
        CgConsoleAction::TestModel(None),
        "testmodel without argument clears test model"
    );
    assert_eq!(
        dispatch_cg_console_command("testmodel models/players/sarge/tris.md3", &ctx),
        CgConsoleAction::TestModel(Some("models/players/sarge/tris.md3".to_owned())),
        "testmodel with path returns Some(path)"
    );
    assert_eq!(
        dispatch_cg_console_command("nextframe", &ctx),
        CgConsoleAction::NextFrame,
        "nextframe dispatches NextFrame"
    );
    assert_eq!(
        dispatch_cg_console_command("prevframe", &ctx),
        CgConsoleAction::PrevFrame,
        "prevframe dispatches PrevFrame"
    );
    assert_eq!(
        dispatch_cg_console_command("nextskin", &ctx),
        CgConsoleAction::NextSkin,
        "nextskin dispatches NextSkin"
    );
    assert_eq!(
        dispatch_cg_console_command("prevskin", &ctx),
        CgConsoleAction::PrevSkin,
        "prevskin dispatches PrevSkin"
    );
    assert_eq!(
        dispatch_cg_console_command("startOrbit", &ctx),
        CgConsoleAction::StartOrbit,
        "startOrbit dispatches StartOrbit"
    );
    assert_eq!(
        dispatch_cg_console_command("loaddeferred", &ctx),
        CgConsoleAction::LoadDeferredPlayers,
        "loaddeferred dispatches LoadDeferredPlayers"
    );
    assert_eq!(
        dispatch_cg_console_command("tcmd 2", &ctx),
        CgConsoleAction::TargetCommand("gc 4 2".to_owned()),
        "tcmd formats gc <client> <num>"
    );

    // Every local command listed in CG_CONSOLE_COMMANDS must be handled.
    for cmd in CG_CONSOLE_COMMANDS {
        let action = dispatch_cg_console_command(cmd, &ctx);
        assert!(
            action.is_handled(),
            "registered command '{cmd}' in CG_CONSOLE_COMMANDS must be handled"
        );
    }

    // Server-forwarded commands and unknown/empty/comment lines are Unhandled.
    assert!(
        CG_SERVER_FORWARDED_COMMANDS.contains(&"say")
            && CG_SERVER_FORWARDED_COMMANDS.contains(&"kill"),
        "server-forwarded completion list includes core server commands"
    );
    for unknown in ["", "   ", "// viewpos", "say hello", "kill", "god"] {
        let action = dispatch_cg_console_command(unknown, &ctx);
        assert_eq!(
            action,
            CgConsoleAction::Unhandled,
            "non-cgame line '{unknown}' must return Unhandled"
        );
        assert!(
            !action.is_handled(),
            "Unhandled action must report is_handled() == false"
        );
    }
}

// ============================================================================
// Part 3: Particle Pool tests (`code/cgame/cg_particles.c`)
// ============================================================================

#[test]
fn particle_kinematics_follows_exact_parabolic_equation() {
    let mut pool = ParticlePool::new();
    let shader = QHandle::new(11);
    let p = Particle {
        p_type: ParticleType::Smoke,
        shader,
        time_ms: 1_000,
        end_time_ms: 4_000,
        origin: [10.0, -20.0, 30.0],
        velocity: [40.0, -10.0, 50.0],
        accel: [2.0, -4.0, -20.0],
        color: [1.0, 1.0, 1.0, 1.0],
        width: 8.0,
        height: 8.0,
        end_width: 8.0,
        end_height: 8.0,
        roll: 0.0,
        alpha: 1.0,
        end_alpha: 1.0,
    };
    pool.spawn(p);

    let mut renderer = MockRefExport::default();
    for &(now_ms, dt) in &[(1_000, 0.0_f32), (1_500, 0.5_f32), (3_000, 2.0_f32)] {
        renderer.clear_polys();
        let count = pool.add_particles(now_ms, [0.0; 3], AXIS_DEFAULT, &mut renderer);
        assert_eq!(count, 1, "active particle must submit 1 quad at {now_ms}ms");
        assert_eq!(
            renderer.polys.len(),
            1,
            "renderer must record exactly 1 polygon"
        );
        assert_eq!(renderer.polys[0].shader, shader, "shader handle preserved");

        let expected = [
            10.0 + 40.0 * dt + 0.5 * 2.0 * dt * dt,
            -20.0 - 10.0 * dt + 0.5 * (-4.0) * dt * dt,
            30.0 + 50.0 * dt + 0.5 * (-20.0) * dt * dt,
        ];
        approx_vec3(
            p.evaluate_position(now_ms),
            expected,
            1e-4,
            "evaluate_position matches p = o + v*t + 0.5*a*t^2",
        );
        approx_vec3(
            quad_centroid(&renderer.polys[0].verts),
            expected,
            1e-4,
            "submitted quad centroid matches kinematic position",
        );
    }
}

#[test]
fn particle_interpolates_width_height_and_alpha_over_lifetime() {
    let mut pool = ParticlePool::new();
    let shader = QHandle::new(22);
    pool.spawn(Particle {
        p_type: ParticleType::Smoke,
        shader,
        time_ms: 1_000,
        end_time_ms: 2_000,
        origin: [100.0, 0.0, 0.0],
        velocity: [0.0; 3],
        accel: [0.0; 3],
        color: [0.5, 0.25, 1.0, 1.0],
        width: 4.0,
        height: 2.0,
        end_width: 20.0,
        end_height: 10.0,
        roll: 0.0,
        alpha: 1.0,
        end_alpha: 0.2,
    });

    let mut renderer = MockRefExport::default();
    let samples: &[(i32, f32, f32, u8)] = &[
        (1_000, 4.0, 2.0, 255),
        (1_250, 8.0, 4.0, 204),
        (1_500, 12.0, 6.0, 153),
        (1_750, 16.0, 8.0, 102),
    ];

    for &(now_ms, expected_w, expected_h, expected_a) in samples {
        renderer.clear_polys();
        let submitted = pool.add_particles(now_ms, [0.0; 3], AXIS_DEFAULT, &mut renderer);
        assert_eq!(submitted, 1, "expected 1 poly at {now_ms}ms");

        let verts = &renderer.polys[0].verts;
        assert_eq!(verts.len(), 4, "quad must have 4 vertices");

        let horiz_span = vector_length(&vector_subtract(&verts[1].xyz, &verts[0].xyz));
        let vert_span = vector_length(&vector_subtract(&verts[2].xyz, &verts[1].xyz));
        approx_eq(
            horiz_span,
            expected_w * 2.0,
            1e-4,
            "interpolated quad width",
        );
        approx_eq(
            vert_span,
            expected_h * 2.0,
            1e-4,
            "interpolated quad height",
        );

        // Verify exact Quake III particle UVs.
        approx_eq(verts[0].st[0], 0.0, 1e-6, "v0.s");
        approx_eq(verts[0].st[1], 0.0, 1e-6, "v0.t");
        approx_eq(verts[1].st[0], 0.0, 1e-6, "v1.s");
        approx_eq(verts[1].st[1], 1.0, 1e-6, "v1.t");
        approx_eq(verts[2].st[0], 1.0, 1e-6, "v2.s");
        approx_eq(verts[2].st[1], 1.0, 1e-6, "v2.t");
        approx_eq(verts[3].st[0], 1.0, 1e-6, "v3.s");
        approx_eq(verts[3].st[1], 0.0, 1e-6, "v3.t");

        for vert in verts {
            assert_eq!(vert.modulate[0], 127, "red byte matches 0.5 * 255");
            assert_eq!(vert.modulate[1], 63, "green byte matches 0.25 * 255");
            assert_eq!(vert.modulate[2], 255, "blue byte matches 1.0 * 255");
            assert!(
                vert.modulate[3].abs_diff(expected_a) <= 1,
                "alpha byte {} must match expected {expected_a} at {now_ms}ms",
                vert.modulate[3]
            );
        }
    }
}

#[test]
fn particle_billboard_is_camera_aligned_and_flat_smoke_is_horizontal() {
    let view_axis = angles_to_axis(&[30.0, 45.0, 15.0]);
    let forward = view_axis[0];
    let center = [50.0, 75.0, 20.0];

    let mut pool = ParticlePool::new();
    let smoke_shader = QHandle::new(31);
    let flat_shader = QHandle::new(32);

    // Rolled camera-facing billboard smoke particle.
    pool.spawn(Particle {
        p_type: ParticleType::Smoke,
        shader: smoke_shader,
        time_ms: 0,
        end_time_ms: 1_000,
        origin: center,
        width: 10.0,
        height: 6.0,
        end_width: 10.0,
        end_height: 6.0,
        roll: 45.0,
        alpha: 1.0,
        end_alpha: 1.0,
        ..Particle::default()
    });

    // Rolled horizontal ground-plane FlatSmoke particle.
    pool.spawn(Particle {
        p_type: ParticleType::FlatSmoke,
        shader: flat_shader,
        time_ms: 0,
        end_time_ms: 1_000,
        origin: center,
        width: 12.0,
        height: 8.0,
        end_width: 12.0,
        end_height: 8.0,
        roll: 30.0,
        alpha: 1.0,
        end_alpha: 1.0,
        ..Particle::default()
    });

    let mut renderer = MockRefExport::default();
    let submitted = pool.add_particles(500, [0.0; 3], view_axis, &mut renderer);
    assert_eq!(
        submitted, 2,
        "both billboard and FlatSmoke must be submitted"
    );

    // Verify billboard lies strictly in the camera plane (orthogonal to view_axis[0]).
    let billboard = &renderer.polys[0];
    assert_eq!(
        billboard.shader, smoke_shader,
        "first poly is billboard smoke"
    );
    for vert in &billboard.verts {
        let offset = vector_subtract(&vert.xyz, &center);
        approx_eq(
            dot_product(&offset, &forward),
            0.0,
            1e-4,
            "billboard vertex must lie in plane perpendicular to camera forward",
        );
    }
    approx_eq(
        vector_length(&vector_subtract(
            &billboard.verts[1].xyz,
            &billboard.verts[0].xyz,
        )),
        20.0,
        1e-4,
        "rolled billboard preserves width",
    );
    approx_eq(
        vector_length(&vector_subtract(
            &billboard.verts[2].xyz,
            &billboard.verts[1].xyz,
        )),
        12.0,
        1e-4,
        "rolled billboard preserves height",
    );

    // Verify FlatSmoke stays flat in the world XY plane at z == center[2].
    let flat = &renderer.polys[1];
    assert_eq!(flat.shader, flat_shader, "second poly is FlatSmoke");
    for vert in &flat.verts {
        approx_eq(
            vert.xyz[2],
            center[2],
            1e-5,
            "FlatSmoke vertex Z must stay fixed in horizontal plane",
        );
    }
    approx_eq(
        vector_length(&vector_subtract(&flat.verts[1].xyz, &flat.verts[0].xyz)),
        24.0,
        1e-4,
        "rolled FlatSmoke preserves width",
    );
    approx_eq(
        vector_length(&vector_subtract(&flat.verts[2].xyz, &flat.verts[1].xyz)),
        16.0,
        1e-4,
        "rolled FlatSmoke preserves height",
    );
}

#[test]
fn particle_expiry_and_invalid_shader_handling() {
    let mut pool = ParticlePool::new();
    let shader = QHandle::new(5);

    // Short-lived particle (0..500).
    pool.spawn(Particle {
        shader,
        time_ms: 0,
        end_time_ms: 500,
        alpha: 1.0,
        end_alpha: 0.5,
        ..Particle::default()
    });
    // Longer-lived particle (0..1500).
    pool.spawn(Particle {
        shader,
        time_ms: 0,
        end_time_ms: 1_500,
        alpha: 1.0,
        end_alpha: 0.5,
        ..Particle::default()
    });
    // Future particle (1000..2000).
    pool.spawn(Particle {
        shader,
        time_ms: 1_000,
        end_time_ms: 2_000,
        alpha: 1.0,
        end_alpha: 0.5,
        ..Particle::default()
    });
    // Invalid-shader particle (0..1500) must not be emitted.
    pool.spawn(Particle {
        shader: QHandle::INVALID,
        time_ms: 0,
        end_time_ms: 1_500,
        alpha: 1.0,
        end_alpha: 0.5,
        ..Particle::default()
    });

    let mut renderer = MockRefExport::default();

    // At 250ms: 4 active, 2 valid+born rendered.
    let n1 = pool.add_particles(250, [0.0; 3], AXIS_DEFAULT, &mut renderer);
    assert_eq!(pool.len(), 4, "no particles expired at 250ms");
    assert_eq!(
        n1, 2,
        "only born particles with valid shaders render at 250ms"
    );

    // At 500ms: first particle expires (now_ms >= end_time_ms).
    renderer.clear_polys();
    let n2 = pool.add_particles(500, [0.0; 3], AXIS_DEFAULT, &mut renderer);
    assert_eq!(pool.len(), 3, "short particle expired at 500ms");
    assert_eq!(n2, 1, "one valid active particle renders at 500ms");

    // At 1200ms: future particle is now born too.
    renderer.clear_polys();
    let n3 = pool.add_particles(1_200, [0.0; 3], AXIS_DEFAULT, &mut renderer);
    assert_eq!(pool.len(), 3, "three particles still active at 1200ms");
    assert_eq!(n3, 2, "two valid particles render at 1200ms");

    // At 2000ms: everything has expired.
    renderer.clear_polys();
    let n4 = pool.add_particles(2_000, [0.0; 3], AXIS_DEFAULT, &mut renderer);
    assert!(pool.is_empty(), "all particles expired by 2000ms");
    assert_eq!(n4, 0, "no polys emitted after all particles expire");
}

#[test]
fn particle_pool_recycles_oldest_at_max_particles() {
    let mut pool = ParticlePool::new();
    let shader = QHandle::new(7);

    // Insert MAX_PARTICLES particles where index 42 has the earliest timestamp (time_ms = 5),
    // and index 0 has time_ms = 100, proving recycling selects the true oldest timestamp.
    for i in 0..MAX_PARTICLES {
        let i_i32 = i32::try_from(i).unwrap_or(0);
        let time_ms = if i == 42 { 5 } else { 100 + i_i32 };
        pool.spawn(Particle {
            shader,
            time_ms,
            end_time_ms: 100_000,
            origin: [f32::from(u16::try_from(i).unwrap_or(0)), 0.0, 0.0],
            alpha: 1.0,
            end_alpha: 1.0,
            ..Particle::default()
        });
    }
    assert_eq!(
        pool.len(),
        MAX_PARTICLES,
        "pool reaches exact MAX_PARTICLES capacity"
    );

    // Spawn one more particle: the time_ms == 5 entry (index 42) must be evicted.
    pool.spawn(Particle {
        shader,
        time_ms: 50_000,
        end_time_ms: 100_000,
        origin: [9_999.0, 0.0, 0.0],
        alpha: 1.0,
        end_alpha: 1.0,
        ..Particle::default()
    });
    assert_eq!(
        pool.len(),
        MAX_PARTICLES,
        "pool length stays capped at MAX_PARTICLES"
    );
    assert!(
        !pool.iter().any(|p| p.time_ms == 5),
        "oldest particle (time_ms=5) must have been recycled"
    );
    assert!(
        pool.iter().any(|p| p.time_ms == 50_000),
        "newly spawned particle must be present in pool"
    );

    // Spawn another: now time_ms == 100 (the next oldest) must be evicted.
    pool.spawn(Particle {
        shader,
        time_ms: 50_001,
        end_time_ms: 100_000,
        origin: [10_000.0, 0.0, 0.0],
        alpha: 1.0,
        end_alpha: 1.0,
        ..Particle::default()
    });
    assert_eq!(pool.len(), MAX_PARTICLES, "pool remains capped at 1024");
    assert!(
        !pool.iter().any(|p| p.time_ms == 100),
        "second oldest particle (time_ms=100) must have been recycled"
    );
    assert!(
        pool.iter().any(|p| p.time_ms == 101),
        "newer particle (time_ms=101) must remain active"
    );
}

#[test]
fn composite_spawners_emit_expected_particles_and_clear_resets_pool() {
    let mut pool = ParticlePool::with_seed(42);
    let smoke_shader = QHandle::new(101);
    let spark_shader = QHandle::new(102);
    let blood_shader = QHandle::new(103);

    let smoke_n = pool.spawn_smoke_cloud(smoke_shader, [10.0, 20.0, 30.0], 1_000, 800, 6);
    let spark_n = pool.spawn_spark_burst(
        spark_shader,
        [0.0, 0.0, 50.0],
        [0.0, 0.0, 0.0],
        1_000,
        600,
        8,
    );
    let blood_n = pool.spawn_blood_spray(
        blood_shader,
        [5.0, 5.0, 40.0],
        [1.0, 0.0, 0.2],
        1_000,
        700,
        5,
    );

    assert_eq!(smoke_n, 6, "spawn_smoke_cloud returns spawned count");
    assert_eq!(spark_n, 8, "spawn_spark_burst returns spawned count");
    assert_eq!(blood_n, 5, "spawn_blood_spray returns spawned count");
    assert_eq!(
        pool.len(),
        19,
        "total active particles equals sum of bursts"
    );

    let mut smoke_seen = 0_usize;
    let mut spark_seen = 0_usize;
    let mut blood_seen = 0_usize;

    for p in &pool {
        match p.p_type {
            ParticleType::Smoke => {
                smoke_seen += 1;
                assert_eq!(p.shader, smoke_shader, "smoke shader matches");
                assert!(p.end_width > p.width, "smoke puff expands over lifetime");
                assert!(p.velocity[2] > 0.0, "smoke rises upward");
            }
            ParticleType::Spark => {
                spark_seen += 1;
                assert_eq!(p.shader, spark_shader, "spark shader matches");
                assert!(p.accel[2] < 0.0, "sparks fall under gravity");
                assert!(
                    p.velocity.iter().all(|v| v.is_finite()),
                    "zero-normal spark burst produces finite velocities"
                );
            }
            ParticleType::Blood => {
                blood_seen += 1;
                assert_eq!(p.shader, blood_shader, "blood shader matches");
                approx_eq(
                    p.accel[2],
                    -PARTICLE_GRAVITY,
                    1e-5,
                    "blood uses PARTICLE_GRAVITY",
                );
                approx_eq(p.color[0], 111.0 / 255.0, 1e-5, "authentic Q3 blood red");
                approx_eq(p.color[1], 19.0 / 255.0, 1e-5, "authentic Q3 blood green");
                approx_eq(p.color[2], 9.0 / 255.0, 1e-5, "authentic Q3 blood blue");
            }
            other => panic!("unexpected particle type {other:?}"),
        }
    }
    assert_eq!(smoke_seen, 6, "6 smoke particles active");
    assert_eq!(spark_seen, 8, "8 spark particles active");
    assert_eq!(blood_seen, 5, "5 blood particles active");

    // Submit all 19 particles to mock renderer mid-lifetime.
    let mut renderer = MockRefExport::default();
    let submitted = pool.add_particles(1_200, [0.0; 3], AXIS_DEFAULT, &mut renderer);
    assert_eq!(submitted, 19, "all 19 composite particles submit quads");
    assert_eq!(renderer.polys.len(), 19, "renderer receives 19 quads");

    // Clear empties the pool completely.
    pool.clear();
    assert!(pool.is_empty(), "clear() removes all active particles");
    renderer.clear_polys();
    assert_eq!(
        pool.add_particles(1_250, [0.0; 3], AXIS_DEFAULT, &mut renderer),
        0,
        "cleared pool submits zero polys"
    );
}

#[test]
fn weather_particles_cull_beyond_max_weather_distance() {
    let mut pool = ParticlePool::new();
    let shader = QHandle::new(55);

    // Near snow particle (within PARTICLE_MAX_WEATHER_DIST = 1024).
    pool.spawn(Particle {
        p_type: ParticleType::Snow,
        shader,
        time_ms: 0,
        end_time_ms: 1_000,
        origin: [500.0, 0.0, 0.0],
        alpha: 1.0,
        end_alpha: 1.0,
        ..Particle::default()
    });
    // Far bubble particle (beyond 1024 units).
    pool.spawn(Particle {
        p_type: ParticleType::Bubble,
        shader,
        time_ms: 0,
        end_time_ms: 1_000,
        origin: [PARTICLE_MAX_WEATHER_DIST + 200.0, 0.0, 0.0],
        alpha: 1.0,
        end_alpha: 1.0,
        ..Particle::default()
    });
    // Far smoke particle (not weather-culled).
    pool.spawn(Particle {
        p_type: ParticleType::Smoke,
        shader,
        time_ms: 0,
        end_time_ms: 1_000,
        origin: [PARTICLE_MAX_WEATHER_DIST + 500.0, 0.0, 0.0],
        alpha: 1.0,
        end_alpha: 1.0,
        ..Particle::default()
    });

    let mut renderer = MockRefExport::default();
    let submitted = pool.add_particles(200, [0.0; 3], AXIS_DEFAULT, &mut renderer);
    assert_eq!(
        submitted, 2,
        "near Snow and far Smoke render; far Bubble is distance-culled"
    );
}
