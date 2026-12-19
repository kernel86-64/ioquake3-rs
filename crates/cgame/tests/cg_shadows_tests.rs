//! Unit and integration tests for authentic Quake III Arena player shadows
//! (`cg_shadows 0/1/2/3`, `CG_PlayerShadow`).

use std::collections::HashMap;

use ioq3_cgame::cg_draw::HudToggle;
use ioq3_cgame::cg_ents::PW_INVIS;
use ioq3_cgame::cg_runtime::{CgRuntime, CgRuntimeConfig, ShadowMode};
use ioq3_cgame::cg_shadows::{
    PlayerShadowInput, SHADOW_DISTANCE, SHADOW_MAX_ALPHA, SHADOW_SHADER_NAME, player_shadow,
};
use ioq3_cgame::cg_snapshot::{CgSnapshot, ET_PLAYER, TR_INTERPOLATE};
use ioq3_cgame::cg_view::{CameraMode, DEFAULT_VIEWHEIGHT, PM_NORMAL, PmovePredictor, STAT_HEALTH};
use ioq3_cgame::cg_weapons::WP_ROCKET_LAUNCHER;
use ioq3_game::bg_public::{CONTENTS_SOLID, CONTENTS_WATER};
use ioq3_qcommon::cm_load::{CBrush, CBrushSide, CLeaf, CModel, CNode, CPlane, ClipMap};
use ioq3_qcommon::entity_state::{EntityState, Trajectory};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RF_NOSHADOW,
    RF_SHADOW_PLANE, RefDef, RefEntity, RefExport, StereoFrame,
};

const SURF_SKY: i32 = 0x4;
const SURF_NODRAW: i32 = 0x80;

struct NoOpPredictor;

impl PmovePredictor for NoOpPredictor {
    fn step(&mut self, _ps: &mut PlayerState, _cmd: &UserCmd, _clip_map: Option<&ClipMap>) {}
}

#[derive(Default)]
struct RecordingRefExport {
    next_handle: i32,
    shaders: HashMap<String, QHandle>,
    models: HashMap<String, QHandle>,
    entities: Vec<RefEntity>,
    polys: Vec<(QHandle, Vec<PolyVert>)>,
    canned_mark_points: Vec<[f32; 3]>,
    canned_mark_fragments: Vec<MarkFragment>,
}

impl RecordingRefExport {
    fn new() -> Self {
        Self {
            next_handle: 1,
            ..Self::default()
        }
    }

    fn alloc_handle(&mut self) -> QHandle {
        let h = QHandle::new(self.next_handle);
        self.next_handle += 1;
        h
    }

    fn shader_handle(&self, name: &str) -> Option<QHandle> {
        self.shaders.get(name).copied()
    }
}

impl RefExport for RecordingRefExport {
    fn begin_registration(&mut self) -> GlConfig {
        GlConfig::default()
    }

    fn register_model(&mut self, name: &str) -> QHandle {
        if let Some(&existing) = self.models.get(name) {
            return existing;
        }
        let h = self.alloc_handle();
        self.models.insert(name.to_owned(), h);
        h
    }

    fn register_skin(&mut self, _name: &str) -> QHandle {
        self.alloc_handle()
    }

    fn register_shader(&mut self, name: &str) -> QHandle {
        if let Some(&existing) = self.shaders.get(name) {
            return existing;
        }
        let h = self.alloc_handle();
        self.shaders.insert(name.to_owned(), h);
        h
    }

    fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
        self.register_shader(name)
    }

    fn load_world(&mut self, _name: &str) {}

    fn end_registration(&mut self) {}

    fn clear_scene(&mut self) {
        self.entities.clear();
        self.polys.clear();
    }

    fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.entities.push(*entity);
    }

    fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
        self.polys.push((shader, verts.to_vec()));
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
        (
            self.canned_mark_points.clone(),
            self.canned_mark_fragments.clone(),
        )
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

    fn remap_shader(&mut self, _old: &str, _new: &str, _time_offset: &str) {}

    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
}

fn push_box_brush(
    planes: &mut Vec<CPlane>,
    mins: [f32; 3],
    maxs: [f32; 3],
    contents: i32,
    surface_flags: i32,
) -> CBrush {
    let defs: [([f32; 3], f32); 6] = [
        ([-1.0, 0.0, 0.0], -mins[0]),
        ([1.0, 0.0, 0.0], maxs[0]),
        ([0.0, -1.0, 0.0], -mins[1]),
        ([0.0, 1.0, 0.0], maxs[1]),
        ([0.0, 0.0, -1.0], -mins[2]),
        ([0.0, 0.0, 1.0], maxs[2]),
    ];

    let mut sides = Vec::with_capacity(6);
    for (normal, dist) in defs {
        let signbits = u8::from(normal[0] < 0.0)
            | (u8::from(normal[1] < 0.0) << 1)
            | (u8::from(normal[2] < 0.0) << 2);
        let plane_index = planes.len();
        planes.push(CPlane {
            normal,
            dist,
            signbits,
        });
        sides.push(CBrushSide {
            plane_index,
            surface_flags,
            shader_num: 0,
        });
    }

    CBrush {
        shader_num: 0,
        contents,
        bounds_min: mins,
        bounds_max: maxs,
        sides,
        check_count: 0,
    }
}

fn synthetic_floor_clipmap(
    floor_contents: i32,
    floor_surface_flags: i32,
    extra_volume_contents: Option<i32>,
) -> ClipMap {
    let mins = [-500.0, -500.0, -32.0];
    let maxs = [500.0, 500.0, 0.0];
    let mut planes = Vec::new();
    let mut brushes = vec![push_box_brush(
        &mut planes,
        mins,
        maxs,
        floor_contents,
        floor_surface_flags,
    )];
    let mut leaf_brushes = vec![0];

    if let Some(vol_contents) = extra_volume_contents {
        brushes.push(push_box_brush(
            &mut planes,
            [-500.0, -500.0, -32.0],
            [500.0, 500.0, 64.0],
            vol_contents,
            0,
        ));
        leaf_brushes.push(1);
    }

    ClipMap {
        planes,
        nodes: vec![CNode {
            plane_index: 0,
            children: [-1, -1],
        }],
        leafs: vec![CLeaf {
            cluster: 0,
            area: 0,
            mins,
            maxs: [500.0, 500.0, 64.0],
            first_leaf_surface: 0,
            num_leaf_surfaces: 0,
            first_leaf_brush: 0,
            num_leaf_brushes: leaf_brushes.len(),
        }],
        leaf_brushes,
        brushes,
        models: vec![CModel::default()],
        num_clusters: 1,
        cluster_bytes: 1,
        visibility: vec![0xff],
        num_areas: 1,
        area_portals: vec![0],
        ..ClipMap::default()
    }
}

fn make_player_state(client_num: i32, origin: [f32; 3]) -> PlayerState {
    let mut ps = PlayerState {
        command_time: 1000,
        pm_type: PM_NORMAL,
        origin,
        viewangles: [0.0, 0.0, 0.0],
        viewheight: DEFAULT_VIEWHEIGHT,
        client_num,
        weapon: WP_ROCKET_LAUNCHER,
        ..PlayerState::default()
    };
    ps.stats[STAT_HEALTH] = 100;
    ps
}

fn make_player_entity(number: i32, origin: [f32; 3]) -> EntityState {
    EntityState {
        number,
        e_type: ET_PLAYER,
        pos: Trajectory {
            tr_type: TR_INTERPOLATE,
            tr_base: origin,
            ..Trajectory::default()
        },
        origin,
        client_num: number,
        weapon: WP_ROCKET_LAUNCHER,
        ..EntityState::default()
    }
}

#[test]
fn shadow_mode_cvar_mapping_and_default() {
    assert_eq!(
        ShadowMode::default(),
        ShadowMode::BlobMark,
        "Q3A default cg_shadows is 1 (BlobMark)"
    );
    let cases = [
        (0, ShadowMode::Off, 0),
        (1, ShadowMode::BlobMark, 1),
        (2, ShadowMode::Stencil, 2),
        (3, ShadowMode::Projected, 3),
        (-1, ShadowMode::Off, 0),
        (99, ShadowMode::Off, 0),
    ];
    for (raw, expected, roundtrip) in cases {
        let mode = ShadowMode::from_cvar_int(raw);
        assert_eq!(mode, expected, "cg_shadows={raw} mapping mismatch");
        assert_eq!(
            mode.to_cvar_int(),
            roundtrip,
            "cg_shadows={raw} round-trip mismatch"
        );
    }
}

#[test]
fn cg_shadows_zero_emits_zero_shadow_polys_and_sets_noshadow() {
    let clip = synthetic_floor_clipmap(CONTENTS_SOLID, 0, None);
    let mut renderer = RecordingRefExport::new();
    let shadow_shader = renderer.register_shader(SHADOW_SHADER_NAME);

    let res = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 45.0,
            powerups: 0,
            mode: ShadowMode::Off,
            shadow_shader,
        },
        Some(&clip),
        &mut renderer,
    );

    assert!(!res.has_shadow, "cg_shadows=0 must report no shadow");
    assert_eq!(
        res.polys_emitted, 0,
        "cg_shadows=0 must emit zero shadow polys"
    );
    assert!(
        renderer.polys.is_empty(),
        "cg_shadows=0 must not call add_poly_to_scene"
    );
    let mut ent = RefEntity::default();
    res.apply_to_entity(&mut ent);
    assert_ne!(
        ent.renderfx & RF_NOSHADOW,
        0,
        "cg_shadows=0 must set RF_NOSHADOW on player entities"
    );
}

#[test]
fn cg_shadows_one_traces_to_floor_emits_attenuated_alpha_and_skips_midair() {
    let clip = synthetic_floor_clipmap(CONTENTS_SOLID, 0, None);
    let mut renderer = RecordingRefExport::new();
    let shadow_shader = renderer.register_shader(SHADOW_SHADER_NAME);

    // 1. Standing close to the floor (24u above z=0): strong alpha near (1 - 24/128) * 0.6.
    let low = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&clip),
        &mut renderer,
    );
    assert!(low.has_shadow, "standing player must find floor shadow");
    assert_eq!(
        low.polys_emitted, 1,
        "cg_shadows=1 must emit one blob shadow poly"
    );
    assert!(
        (low.shadow_plane - 1.0).abs() < 0.25,
        "shadow_plane must sit ~1u above z=0 floor, got {}",
        low.shadow_plane
    );
    let expected_low_alpha = (1.0 - 24.0 / SHADOW_DISTANCE) * SHADOW_MAX_ALPHA;
    assert!(
        (low.alpha - expected_low_alpha).abs() < 0.02,
        "low alpha {} expected near {expected_low_alpha}",
        low.alpha
    );
    assert_eq!(
        renderer.polys.len(),
        1,
        "renderer must record 1 shadow poly for low player"
    );
    assert_eq!(
        renderer.polys[0].0, shadow_shader,
        "emitted shadow poly must use gfx/damage/shadow shader"
    );
    let low_alpha_u8 = renderer.polys[0].1[0].modulate[3];
    assert!(
        low_alpha_u8 > 100 && low_alpha_u8 <= 153,
        "low shadow alpha byte {low_alpha_u8} must reflect ~0.49 * 255"
    );

    // 2. Jumping higher (96u above z=0): still hits floor, strictly lower alpha.
    renderer.clear_scene();
    let high = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 96.0],
            legs_yaw_deg: 90.0,
            powerups: 0,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&clip),
        &mut renderer,
    );
    assert!(
        high.has_shadow,
        "player 96u above floor must still cast shadow"
    );
    assert_eq!(high.polys_emitted, 1, "high player must emit 1 shadow poly");
    assert!(
        high.alpha < low.alpha,
        "higher elevation alpha ({}) must be strictly lower than near-floor alpha ({})",
        high.alpha,
        low.alpha
    );
    let high_alpha_u8 = renderer.polys[0].1[0].modulate[3];
    assert!(
        high_alpha_u8 > 0 && high_alpha_u8 < low_alpha_u8,
        "attenuated alpha byte ({high_alpha_u8}) must be smaller than near-floor byte ({low_alpha_u8})"
    );

    // 3. Mid-air > SHADOW_DISTANCE (128u) above floor: skips completely.
    renderer.clear_scene();
    let midair = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, SHADOW_DISTANCE + 32.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&clip),
        &mut renderer,
    );
    assert!(
        !midair.has_shadow,
        "player >128u above floor must not cast shadow"
    );
    assert_eq!(
        midair.polys_emitted, 0,
        "mid-air player >128u above floor must emit zero shadow polys"
    );
    assert!(
        renderer.polys.is_empty(),
        "mid-air player >128u above floor must not submit polys to renderer"
    );
}

#[test]
fn cg_shadows_one_skips_sky_nodraw_water_and_invis() {
    let mut renderer = RecordingRefExport::new();
    let shadow_shader = renderer.register_shader(SHADOW_SHADER_NAME);

    let sky_clip = synthetic_floor_clipmap(CONTENTS_SOLID, SURF_SKY, None);
    let sky_res = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&sky_clip),
        &mut renderer,
    );
    assert!(
        !sky_res.has_shadow && sky_res.polys_emitted == 0,
        "sky floor must not receive player shadow"
    );

    let nodraw_clip = synthetic_floor_clipmap(CONTENTS_SOLID, SURF_NODRAW, None);
    let nodraw_res = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&nodraw_clip),
        &mut renderer,
    );
    assert!(
        !nodraw_res.has_shadow && nodraw_res.polys_emitted == 0,
        "nodraw floor must not receive player shadow"
    );

    let water_clip = synthetic_floor_clipmap(CONTENTS_SOLID, 0, Some(CONTENTS_WATER));
    let water_res = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&water_clip),
        &mut renderer,
    );
    assert!(
        !water_res.has_shadow && water_res.polys_emitted == 0,
        "submerged water floor must not receive player shadow"
    );

    let solid_clip = synthetic_floor_clipmap(CONTENTS_SOLID, 0, None);
    let invis_res = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 1 << PW_INVIS,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&solid_clip),
        &mut renderer,
    );
    assert!(
        !invis_res.has_shadow && invis_res.polys_emitted == 0,
        "invisible player (PW_INVIS) must not cast shadow"
    );
    assert!(
        renderer.polys.is_empty(),
        "none of sky/nodraw/water/invis cases may emit shadow polys"
    );
}

#[test]
fn cg_shadows_one_uses_renderer_mark_fragments_when_available() {
    let clip = synthetic_floor_clipmap(CONTENTS_SOLID, 0, None);
    let mut renderer = RecordingRefExport::new();
    let shadow_shader = renderer.register_shader(SHADOW_SHADER_NAME);
    renderer.canned_mark_points = vec![[-16.0, -16.0, 0.0], [16.0, -16.0, 0.0], [16.0, 16.0, 0.0]];
    renderer.canned_mark_fragments = vec![MarkFragment {
        first_point: 0,
        num_points: 3,
    }];

    let res = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::BlobMark,
            shadow_shader,
        },
        Some(&clip),
        &mut renderer,
    );

    assert!(res.has_shadow, "clipped fragment shadow must succeed");
    assert_eq!(res.polys_emitted, 1, "one clipped fragment poly emitted");
    assert_eq!(
        renderer.polys.len(),
        1,
        "renderer received clipped fragment poly"
    );
    assert_eq!(
        renderer.polys[0].1.len(),
        3,
        "clipped fragment vertex count preserved"
    );
    assert_eq!(
        renderer.polys[0].0, shadow_shader,
        "clipped fragment uses gfx/damage/shadow shader"
    );
}

#[test]
fn cg_shadows_stencil_and_projected_tag_entities_cleanly() {
    let clip = synthetic_floor_clipmap(CONTENTS_SOLID, 0, None);
    let mut renderer = RecordingRefExport::new();
    let shadow_shader = renderer.register_shader(SHADOW_SHADER_NAME);

    // Stencil mode (cg_shadows = 2): clears RF_NOSHADOW and emits zero blob polys.
    let stencil = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::Stencil,
            shadow_shader,
        },
        Some(&clip),
        &mut renderer,
    );
    assert_eq!(
        stencil.polys_emitted, 0,
        "cg_shadows=2 must emit zero blob shadow polys"
    );
    let mut stencil_ent = RefEntity {
        renderfx: RF_NOSHADOW | RF_SHADOW_PLANE,
        ..RefEntity::default()
    };
    stencil.apply_to_entity(&mut stencil_ent);
    assert_eq!(
        stencil_ent.renderfx & RF_NOSHADOW,
        0,
        "cg_shadows=2 must leave player RefEntity without RF_NOSHADOW"
    );
    assert_eq!(
        stencil_ent.renderfx & RF_SHADOW_PLANE,
        0,
        "cg_shadows=2 must not set RF_SHADOW_PLANE"
    );

    // Projected mode (cg_shadows = 3): sets RF_SHADOW_PLANE and shadow_plane = floor_z + 1.
    let projected = player_shadow(
        &PlayerShadowInput {
            origin: [0.0, 0.0, 24.0],
            legs_yaw_deg: 0.0,
            powerups: 0,
            mode: ShadowMode::Projected,
            shadow_shader,
        },
        Some(&clip),
        &mut renderer,
    );
    assert!(projected.has_shadow, "cg_shadows=3 must trace floor plane");
    assert_eq!(
        projected.polys_emitted, 0,
        "cg_shadows=3 must emit zero blob shadow polys"
    );
    let mut proj_ent = RefEntity::default();
    projected.apply_to_entity(&mut proj_ent);
    assert_ne!(
        proj_ent.renderfx & RF_SHADOW_PLANE,
        0,
        "cg_shadows=3 must set RF_SHADOW_PLANE"
    );
    assert!(
        (proj_ent.shadow_plane - 1.0).abs() < 0.25,
        "cg_shadows=3 must write floor shadow_plane"
    );
}

#[test]
fn cg_runtime_wires_player_shadows_across_modes_and_camera_perspectives() {
    let clip = synthetic_floor_clipmap(CONTENTS_SOLID, 0, None);
    let mut renderer = RecordingRefExport::new();
    let cfg = CgRuntimeConfig {
        draw_2d: HudToggle::Disabled,
        camera_mode: CameraMode::FirstPerson,
        ..CgRuntimeConfig::default()
    };
    let mut rt = CgRuntime::init(cfg, &mut renderer);

    let shadow_handle = renderer.shader_handle(SHADOW_SHADER_NAME);
    assert!(
        shadow_handle.is_some_and(QHandle::is_valid),
        "CgRuntime::init must register gfx/damage/shadow"
    );
    assert_eq!(
        rt.effect_media.shadow_mark,
        shadow_handle.unwrap_or(QHandle::INVALID),
        "CgEffectMedia::shadow_mark must hold registered gfx/damage/shadow handle"
    );
    assert_eq!(
        rt.shadow_mode,
        ShadowMode::BlobMark,
        "CgRuntime must default to ShadowMode::BlobMark"
    );

    // Snapshot with local player (0) and one remote player (1) standing on z=0 floor.
    let snap = CgSnapshot {
        server_time: 1000,
        ps: make_player_state(0, [0.0, 0.0, 24.0]),
        entities: vec![make_player_entity(1, [96.0, 0.0, 24.0])],
        ..CgSnapshot::default()
    };
    rt.snapshots.push_snapshot(snap);

    let mut predictor = NoOpPredictor;

    // 1. cg_shadows = 1 (BlobMark) in FirstPerson: remote player emits 1 shadow poly.
    rt.set_shadow_mode(ShadowMode::BlobMark);
    let _ = rt.draw_active_frame(1000, &[], Some(&clip), &mut predictor, &mut renderer);
    let first_person_shadow_polys = renderer
        .polys
        .iter()
        .filter(|(sh, _)| *sh == rt.effect_media.shadow_mark)
        .count();
    assert_eq!(
        first_person_shadow_polys, 1,
        "FirstPerson with 1 remote player must emit exactly 1 shadow poly"
    );

    // 2. cg_shadows = 1 (BlobMark) in ThirdPerson: remote + local third-person player emit 2 shadow polys.
    rt.set_camera_mode(CameraMode::ThirdPerson);
    let _ = rt.draw_active_frame(1016, &[], Some(&clip), &mut predictor, &mut renderer);
    let third_person_shadow_polys = renderer
        .polys
        .iter()
        .filter(|(sh, _)| *sh == rt.effect_media.shadow_mark)
        .count();
    assert_eq!(
        third_person_shadow_polys, 2,
        "ThirdPerson with 1 remote player + local player must emit 2 shadow polys"
    );

    // 3. cg_shadows = 0 (Off): zero shadow polys emitted.
    rt.set_shadow_mode(ShadowMode::Off);
    let _ = rt.draw_active_frame(1032, &[], Some(&clip), &mut predictor, &mut renderer);
    let off_shadow_polys = renderer
        .polys
        .iter()
        .filter(|(sh, _)| *sh == rt.effect_media.shadow_mark)
        .count();
    assert_eq!(
        off_shadow_polys, 0,
        "cg_shadows=0 in CgRuntime must emit zero shadow polys"
    );

    // 4. cg_shadows = 2 (Stencil): zero blob polys, player MD3 parts lack RF_NOSHADOW.
    rt.set_shadow_mode(ShadowMode::Stencil);
    let _ = rt.draw_active_frame(1048, &[], Some(&clip), &mut predictor, &mut renderer);
    let stencil_shadow_polys = renderer
        .polys
        .iter()
        .filter(|(sh, _)| *sh == rt.effect_media.shadow_mark)
        .count();
    assert_eq!(
        stencil_shadow_polys, 0,
        "cg_shadows=2 in CgRuntime must emit zero blob shadow polys"
    );
    assert!(
        !renderer.entities.is_empty(),
        "third-person + remote players must submit MD3 body RefEntities"
    );
    assert!(
        renderer
            .entities
            .iter()
            .all(|e| (e.renderfx & RF_NOSHADOW) == 0),
        "cg_shadows=2 must leave player RefEntities without RF_NOSHADOW for stencil volume rendering"
    );
}
