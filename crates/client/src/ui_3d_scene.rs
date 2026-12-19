//! Generic 3D scene rendering for `vm/ui.qvm` menus (`banner5.md3`, player models,
//! weapons, skins, and dynamic accent lights) interleaved with 2D `DrawCall`s in
//! exact painter's order.

use ioq3_q3ui::ui_vm::{DrawCall, UiRefDef, UiRefEntity, UiRenderSceneCmd, UiVmHost, UiVmRuntime};
use ioq3_renderer::types::{
    QHandle, RDF_NOWORLDMODEL, RefDef, RefEntity, RefEntityType, RefExport,
};

pub(crate) const UI_VIRTUAL_WIDTH: i32 = 640;
pub(crate) const UI_VIRTUAL_HEIGHT: i32 = 480;
pub(crate) const UI_VIRTUAL_WIDTH_F: f32 = 640.0;
pub(crate) const UI_VIRTUAL_HEIGHT_F: f32 = 480.0;

const IDENTITY_AXIS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "screen dimensions and UI coordinates are small integers"
)]
const fn int_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "clamped UI pixel coordinate fits in i32"
)]
fn f32_to_i32_round(value: f32) -> i32 {
    value.round() as i32
}

/// Authentic `UI_Init` (`code/q3_ui/ui_atoms.c`) virtual `640x480` to screen pixel
/// transform, returning `(xscale, yscale, bias)`.
pub(crate) fn ui_virtual_transform(width: i32, height: i32) -> (f32, f32, f32) {
    let w = int_to_f32(width.max(1));
    let h = int_to_f32(height.max(1));
    let yscale = h / UI_VIRTUAL_HEIGHT_F;
    if i64::from(width) * i64::from(UI_VIRTUAL_HEIGHT)
        > i64::from(height) * i64::from(UI_VIRTUAL_WIDTH)
    {
        let bias = 0.5_f32 * (w - h * (UI_VIRTUAL_WIDTH_F / UI_VIRTUAL_HEIGHT_F));
        (yscale, yscale, bias)
    } else {
        let xscale = w / UI_VIRTUAL_WIDTH_F;
        (xscale, yscale, 0.0_f32)
    }
}

/// Map a `UiRefDef` viewport rect from `vm/ui.qvm`'s `gl_config` coordinate space
/// (including virtual `640x480`) to the target `(viewport_width, viewport_height)`
/// pillarboxed widescreen viewport matching [`ui_virtual_transform`].
pub(crate) fn map_ui_refdef_rect(
    refdef: &UiRefDef,
    vm_width: i32,
    vm_height: i32,
    viewport_width: i32,
    viewport_height: i32,
) -> (i32, i32, i32, i32) {
    let src_w = vm_width.max(1);
    let src_h = vm_height.max(1);
    let dst_w = viewport_width.max(1);
    let dst_h = viewport_height.max(1);

    if src_w == dst_w && src_h == dst_h {
        return (
            refdef.x,
            refdef.y,
            refdef.width.max(1),
            refdef.height.max(1),
        );
    }

    let (src_horiz, src_vert, src_bias) = ui_virtual_transform(src_w, src_h);
    let (dst_horiz, dst_vert, dst_bias) = ui_virtual_transform(dst_w, dst_h);

    let vx = (int_to_f32(refdef.x) - src_bias) / src_horiz;
    let vy = int_to_f32(refdef.y) / src_vert;
    let vw = int_to_f32(refdef.width.max(1)) / src_horiz;
    let vh = int_to_f32(refdef.height.max(1)) / src_vert;

    (
        f32_to_i32_round(vx.mul_add(dst_horiz, dst_bias)),
        f32_to_i32_round(vy * dst_vert),
        f32_to_i32_round(vw * dst_horiz).max(1),
        f32_to_i32_round(vh * dst_vert).max(1),
    )
}

/// Lazily resolved renderer handles mirroring `UiVmHost::{shaders, models, skins}`.
#[derive(Debug, Default)]
pub(crate) struct UiAssetCache {
    shaders: Vec<Option<QHandle>>,
    models: Vec<Option<QHandle>>,
    skins: Vec<Option<QHandle>>,
}

impl UiAssetCache {
    pub(crate) const fn new() -> Self {
        Self {
            shaders: Vec::new(),
            models: Vec::new(),
            skins: Vec::new(),
        }
    }

    /// Clear all cached handles (called when `ui.qvm` is restarted).
    pub(crate) fn clear(&mut self) {
        self.shaders.clear();
        self.models.clear();
        self.skins.clear();
    }

    /// Resolve any newly registered UI shaders, models, and skins against `renderer`.
    pub(crate) fn sync<R: RefExport>(&mut self, host: &UiVmHost, renderer: &mut R) {
        sync_handle_table(&host.shaders, &mut self.shaders, |name| {
            renderer.register_shader_no_mip(name)
        });
        sync_handle_table(&host.models, &mut self.models, |name| {
            renderer.register_model(name)
        });
        sync_handle_table(&host.skins, &mut self.skins, |name| {
            renderer.register_skin(name)
        });
    }

    pub(crate) fn resolve_shader(&self, vm_handle: i32) -> Option<QHandle> {
        lookup_handle(&self.shaders, vm_handle)
    }

    pub(crate) fn resolve_model(&self, vm_handle: i32) -> Option<QHandle> {
        lookup_handle(&self.models, vm_handle)
    }

    pub(crate) fn resolve_skin(&self, vm_handle: i32) -> Option<QHandle> {
        lookup_handle(&self.skins, vm_handle)
    }
}

fn sync_handle_table<F>(names: &[String], cache: &mut Vec<Option<QHandle>>, mut register: F)
where
    F: FnMut(&str) -> QHandle,
{
    if cache.len() < names.len() {
        cache.resize(names.len(), None);
    }
    for (index, name) in names.iter().enumerate() {
        if cache.get(index).is_some_and(Option::is_none) {
            let handle = register(name);
            if let Some(slot) = cache.get_mut(index) {
                *slot = Some(handle);
            }
        }
    }
}

fn lookup_handle(cache: &[Option<QHandle>], vm_handle: i32) -> Option<QHandle> {
    let index = usize::try_from(vm_handle.checked_sub(1)?).ok()?;
    cache.get(index).copied().flatten()
}

fn is_zero_axis(axis: &[[f32; 3]; 3]) -> bool {
    axis.iter()
        .flatten()
        .all(|&component| component.abs() <= f32::EPSILON)
}

fn convert_entity_type(raw: i32) -> RefEntityType {
    match raw {
        1 => RefEntityType::Poly,
        2 => RefEntityType::Sprite,
        3 => RefEntityType::Beam,
        4 => RefEntityType::RailCore,
        5 => RefEntityType::RailRings,
        6 => RefEntityType::Lightning,
        7 => RefEntityType::PortalSurface,
        _ => RefEntityType::Model,
    }
}

/// Convert a captured [`UiRefEntity`] into a renderer [`RefEntity`], resolving its
/// model, skin, and custom shader handles against [`UiAssetCache`].
pub(crate) fn resolve_ref_entity(ent: &UiRefEntity, assets: &UiAssetCache) -> Option<RefEntity> {
    let re_type = convert_entity_type(ent.re_type);
    let h_model = assets
        .resolve_model(ent.h_model)
        .unwrap_or(QHandle::INVALID);
    let custom_skin = assets
        .resolve_skin(ent.custom_skin)
        .unwrap_or(QHandle::INVALID);
    let custom_shader = assets
        .resolve_shader(ent.custom_shader)
        .unwrap_or(QHandle::INVALID);

    if re_type == RefEntityType::Model && !h_model.is_valid() {
        return None;
    }
    if re_type == RefEntityType::Sprite && !custom_shader.is_valid() {
        return None;
    }

    let shader_rgba = if re_type == RefEntityType::Sprite && ent.shader_rgba == [0, 0, 0, 0] {
        [255, 255, 255, 255]
    } else {
        ent.shader_rgba
    };
    let axis = if is_zero_axis(&ent.axis) {
        IDENTITY_AXIS
    } else {
        ent.axis
    };

    Some(RefEntity {
        re_type,
        renderfx: ent.renderfx,
        h_model,
        lighting_origin: ent.lighting_origin,
        shadow_plane: ent.shadow_plane,
        axis,
        non_normalized_axes: ent.non_normalized_axes,
        origin: ent.origin,
        frame: ent.frame,
        oldorigin: ent.oldorigin,
        oldframe: ent.oldframe,
        backlerp: ent.backlerp,
        skin_num: ent.skin_num,
        custom_skin,
        custom_shader,
        shader_rgba,
        shader_tex_coord: ent.shader_tex_coord,
        shader_time: ent.shader_time,
        radius: ent.radius,
        rotation: ent.rotation,
    })
}

/// Render a single captured [`UiRenderSceneCmd`] into `renderer`.
pub(crate) fn render_ui_scene<R: RefExport>(
    cmd: &UiRenderSceneCmd,
    host: &UiVmHost,
    assets: &UiAssetCache,
    viewport_width: i32,
    viewport_height: i32,
    renderer: &mut R,
) {
    if viewport_width <= 0
        || viewport_height <= 0
        || cmd.refdef.width <= 0
        || cmd.refdef.height <= 0
    {
        return;
    }
    let (x, y, width, height) = map_ui_refdef_rect(
        &cmd.refdef,
        host.gl_config.vid_width,
        host.gl_config.vid_height,
        viewport_width,
        viewport_height,
    );

    renderer.clear_scene();
    for entity in &cmd.entities {
        if let Some(resolved) = resolve_ref_entity(entity, assets) {
            renderer.add_ref_entity_to_scene(&resolved);
        }
    }
    for light in &cmd.lights {
        renderer.add_light_to_scene(light.origin, light.intensity, light.rgb);
    }

    let viewaxis = if is_zero_axis(&cmd.refdef.viewaxis) {
        IDENTITY_AXIS
    } else {
        cmd.refdef.viewaxis
    };
    let fov_x = if cmd.refdef.fov_x > 0.0 {
        cmd.refdef.fov_x
    } else {
        90.0
    };
    let fov_y = if cmd.refdef.fov_y > 0.0 {
        cmd.refdef.fov_y
    } else {
        73.739_79
    };

    let refdef = RefDef {
        x,
        y,
        width,
        height,
        fov_x,
        fov_y,
        vieworg: cmd.refdef.vieworg,
        viewaxis,
        time: cmd.refdef.time,
        rdflags: cmd.refdef.rdflags | RDF_NOWORLDMODEL,
        ..RefDef::default()
    };
    renderer.render_scene(&refdef);
}

/// Replay all 2D `DrawCall`s and 3D `UiRenderSceneCmd`s emitted by `runtime` in
/// exact painter's order.
pub(crate) fn draw_ui_interleaved<R, F>(
    runtime: &UiVmRuntime<'_>,
    assets: &UiAssetCache,
    white_shader: QHandle,
    viewport_width: i32,
    viewport_height: i32,
    renderer: &mut R,
    resolve_draw_origin: F,
) where
    R: RefExport,
    F: Fn(&DrawCall) -> (f32, f32),
{
    let scenes = &runtime.host.scene_cmds;
    let mut scene_idx = 0_usize;

    for (draw_idx, draw) in runtime.host.draws.iter().enumerate() {
        while let Some(cmd) = scenes.get(scene_idx)
            && cmd.draw_order_index <= draw_idx
        {
            render_ui_scene(
                cmd,
                &runtime.host,
                assets,
                viewport_width,
                viewport_height,
                renderer,
            );
            scene_idx += 1;
        }
        let shader = assets
            .resolve_shader(draw.shader)
            .filter(|h| h.is_valid())
            .unwrap_or(white_shader);
        let (x, y) = resolve_draw_origin(draw);
        renderer.set_color(Some(draw.color));
        renderer.draw_stretch_pic(
            x, y, draw.w, draw.h, draw.s0, draw.t0, draw.s1, draw.t1, shader,
        );
    }

    while let Some(cmd) = scenes.get(scene_idx) {
        render_ui_scene(
            cmd,
            &runtime.host,
            assets,
            viewport_width,
            viewport_height,
            renderer,
        );
        scene_idx += 1;
    }

    renderer.set_color(None);
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_q3ui::ui_vm::{UiGlConfig, UiRefDef, UiRefEntity, UiRenderSceneCmd, UiSceneLight};
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::renderer::Q3Renderer;
    use ioq3_renderer::shader::ShaderRegistry;
    use ioq3_renderer::types::{
        EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, StereoFrame,
    };

    use super::*;

    #[derive(Debug)]
    enum RecordedEvent {
        StretchPic {
            shader: QHandle,
        },
        RenderScene {
            refdef: Box<RefDef>,
            entities: Vec<RefEntity>,
            lights: usize,
        },
    }

    #[derive(Debug, Default)]
    struct RecordingRefExport {
        next_shader: i32,
        next_model: i32,
        next_skin: i32,
        pending_entities: Vec<RefEntity>,
        pending_lights: usize,
        events: Vec<RecordedEvent>,
    }

    impl RefExport for RecordingRefExport {
        fn begin_registration(&mut self) -> GlConfig {
            GlConfig::default()
        }
        fn register_model(&mut self, name: &str) -> QHandle {
            if name.is_empty() {
                return QHandle::INVALID;
            }
            self.next_model += 1;
            QHandle::new(self.next_model)
        }
        fn register_skin(&mut self, name: &str) -> QHandle {
            if name.is_empty() {
                return QHandle::INVALID;
            }
            self.next_skin += 1;
            QHandle::new(self.next_skin)
        }
        fn register_shader(&mut self, _name: &str) -> QHandle {
            self.next_shader += 1;
            QHandle::new(self.next_shader)
        }
        fn register_shader_no_mip(&mut self, _name: &str) -> QHandle {
            self.next_shader += 1;
            QHandle::new(self.next_shader)
        }
        fn load_world(&mut self, _name: &str) {}
        fn end_registration(&mut self) {}
        fn clear_scene(&mut self) {
            self.pending_entities.clear();
            self.pending_lights = 0;
        }
        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.pending_entities.push(*entity);
        }
        fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}
        fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
            None
        }
        fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {
            self.pending_lights += 1;
        }
        fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {
        }
        fn render_scene(&mut self, refdef: &RefDef) {
            self.events.push(RecordedEvent::RenderScene {
                refdef: Box::new(refdef.clone()),
                entities: self.pending_entities.clone(),
                lights: self.pending_lights,
            });
        }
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
            shader: QHandle,
        ) {
            self.events.push(RecordedEvent::StretchPic { shader });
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

    #[test]
    fn map_ui_refdef_rect_pillarboxes_virtual_640x480_onto_widescreen() {
        let banner = UiRefDef {
            x: 0,
            y: 0,
            width: 640,
            height: 120,
            ..UiRefDef::default()
        };
        assert_eq!(
            map_ui_refdef_rect(&banner, 640, 480, 1280, 720),
            (160, 0, 960, 180),
            "640x120 virtual banner must map to pillarboxed (160, 0, 960, 180) at 1280x720"
        );
        assert_eq!(
            map_ui_refdef_rect(&banner, 640, 480, 1920, 1080),
            (240, 0, 1440, 270),
            "640x120 virtual banner must map to pillarboxed (240, 0, 1440, 270) at 1920x1080"
        );

        // When VM gl_config already matches target viewport, coordinates pass through unchanged.
        let already_scaled = UiRefDef {
            x: 760,
            y: 108,
            width: 360,
            height: 540,
            ..UiRefDef::default()
        };
        assert_eq!(
            map_ui_refdef_rect(&already_scaled, 1280, 720, 1280, 720),
            (760, 108, 360, 540),
            "already-scaled refdef must not be double-scaled or double-biased"
        );
    }

    fn build_interleaved_test_host() -> UiVmHost {
        let mut host = UiVmHost::new();
        host.gl_config = UiGlConfig {
            vid_width: 640,
            vid_height: 480,
            window_aspect: 640.0 / 480.0,
            ..UiGlConfig::default()
        };
        host.shaders.push("menuback".to_owned());
        host.shaders.push("menu/art/3_cursor2".to_owned());
        host.models
            .push("models/players/sarge/lower.md3".to_owned());
        host.skins
            .push("models/players/sarge/lower_default.skin".to_owned());

        let make_draw = |shader: i32| DrawCall {
            x: 0.0,
            y: 0.0,
            w: 640.0,
            h: 480.0,
            s0: 0.0,
            t0: 0.0,
            s1: 1.0,
            t1: 1.0,
            shader,
            color: [1.0; 4],
        };
        host.draws.push(make_draw(1));
        host.scene_cmds.push(UiRenderSceneCmd {
            refdef: UiRefDef {
                x: 400,
                y: 72,
                width: 240,
                height: 360,
                fov_x: 33.0,
                fov_y: 48.0,
                time: 2500,
                rdflags: RDF_NOWORLDMODEL,
                ..UiRefDef::default()
            },
            entities: vec![UiRefEntity {
                h_model: 1,
                custom_skin: 1,
                origin: [90.0, 0.0, -4.0],
                frame: 12,
                ..UiRefEntity::default()
            }],
            lights: vec![UiSceneLight {
                origin: [-10.0, 100.0, 96.0],
                intensity: 500.0,
                rgb: [1.0, 1.0, 1.0],
            }],
            draw_order_index: 1,
        });
        host.draws.push(make_draw(2));
        host
    }

    #[test]
    fn interleaved_ui_draw_preserves_exact_painters_order_between_2d_and_3d() {
        let host = build_interleaved_test_host();
        let mut renderer = RecordingRefExport::default();
        let mut assets = UiAssetCache::new();
        assets.sync(&host, &mut renderer);

        let scenes = &host.scene_cmds;
        let mut scene_idx = 0_usize;
        for (draw_idx, draw) in host.draws.iter().enumerate() {
            while let Some(cmd) = scenes.get(scene_idx)
                && cmd.draw_order_index <= draw_idx
            {
                render_ui_scene(cmd, &host, &assets, 1280, 720, &mut renderer);
                scene_idx += 1;
            }
            let shader = assets
                .resolve_shader(draw.shader)
                .unwrap_or(QHandle::new(99));
            renderer.draw_stretch_pic(
                draw.x, draw.y, draw.w, draw.h, draw.s0, draw.t0, draw.s1, draw.t1, shader,
            );
        }

        assert_eq!(renderer.events.len(), 3, "expected 2D -> 3D -> 2D sequence");
        assert!(
            matches!(renderer.events[0], RecordedEvent::StretchPic { shader } if shader == QHandle::new(1)),
            "background must render first, got {:?}",
            renderer.events[0]
        );
        match &renderer.events[1] {
            RecordedEvent::RenderScene {
                refdef,
                entities,
                lights,
            } => {
                assert_eq!(
                    (refdef.x, refdef.y, refdef.width, refdef.height),
                    (760, 108, 360, 540),
                    "player refdef must map to pillarboxed 1280x720 rect"
                );
                assert_eq!(entities.len(), 1, "expected 1 resolved player model entity");
                assert_eq!(
                    entities[0].h_model,
                    QHandle::new(1),
                    "model handle resolved"
                );
                assert_eq!(
                    entities[0].custom_skin,
                    QHandle::new(1),
                    "skin handle resolved"
                );
                assert_eq!(*lights, 1, "accent light forwarded");
            }
            other @ RecordedEvent::StretchPic { .. } => {
                panic!("expected 3D RenderScene at index 1, got {other:?}");
            }
        }
        assert!(
            matches!(renderer.events[2], RecordedEvent::StretchPic { shader } if shader == QHandle::new(2)),
            "cursor must render after 3D scene, got {:?}",
            renderer.events[2]
        );
    }

    fn open_real_ui_qvm_and_paks() -> Option<(Arc<PakSet>, UiVmRuntime<'static>)> {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping real ui.qvm 3D scene test: assets directory missing");
            return None;
        }
        let paks = Arc::new(PakSet::open(basedir).expect("open baseq3 pak set"));
        let pak8_path = basedir.join("pak8.pk3");
        let qvm = if pak8_path.is_file() {
            PakSet::read_file_from_pk3(&pak8_path, "vm/ui.qvm")
                .expect("read stock vm/ui.qvm")
                .expect("stock vm/ui.qvm missing in pak8.pk3")
        } else {
            paks.read_file("vm/ui.qvm")
                .expect("read vm/ui.qvm")
                .expect("vm/ui.qvm missing")
        };
        let mut runtime =
            UiVmRuntime::with_shared_paks(&qvm, Arc::clone(&paks)).expect("load vm/ui.qvm");
        runtime.set_vid_size(1280, 720);
        runtime.host.set_cvar_from_string("model", "sarge");
        runtime.host.set_cvar_from_string("headmodel", "sarge");
        assert_eq!(runtime.init(0), Ok(0), "UI_INIT must succeed");
        Some((paks, runtime))
    }

    #[test]
    fn real_ui_qvm_main_menu_banner5_renders_through_generic_3d_scene_path() {
        let Some((paks, mut runtime)) = open_real_ui_qvm_and_paks() else {
            return;
        };

        assert_eq!(runtime.set_active_menu(1), Ok(0), "open UIMENU_MAIN");
        assert_eq!(runtime.refresh(1_500), Ok(0), "refresh main menu");

        assert!(
            !runtime.host.scene_cmds.is_empty(),
            "main menu must emit at least one UiRenderSceneCmd for banner5.md3"
        );
        let banner_scene = &runtime.host.scene_cmds[0];
        assert!(
            banner_scene.draw_order_index > 0
                && banner_scene.draw_order_index < runtime.host.draws.len(),
            "banner5 3D scene must interleave AFTER menuback and BEFORE menu items/cursor: idx={} total_draws={}",
            banner_scene.draw_order_index,
            runtime.host.draws.len()
        );
        assert!(
            banner_scene.entities.iter().any(|ent| {
                runtime
                    .host
                    .model_name(ent.h_model)
                    .is_some_and(|name| name.contains("banner5"))
            }),
            "main menu 3D scene must contain banner5.md3"
        );

        let mut renderer = Q3Renderer::with_assets(
            MockGl::new(),
            ShaderRegistry::new(),
            Box::new(paks),
            1280,
            720,
        );
        let white = renderer.register_shader_no_mip("white");
        let mut assets = UiAssetCache::new();
        assets.sync(&runtime.host, &mut renderer);

        renderer.begin_frame(StereoFrame::Center);
        draw_ui_interleaved(&runtime, &assets, white, 1280, 720, &mut renderer, |d| {
            (d.x, d.y)
        });
        let _ = renderer.end_frame();

        let stats = renderer.last_frame_stats();
        assert!(
            stats.draw_surfs_rendered > 0,
            "generic 3D scene path must render banner5.md3 draw surfaces, got {stats:?}"
        );
        assert!(
            stats.cmds_2d_drawn > 50,
            "main menu must still draw 2D UI quads alongside banner5, got {stats:?}"
        );
    }

    #[test]
    fn real_ui_qvm_player_settings_renders_full_3d_player_model_with_skins() {
        let Some((paks, mut runtime)) = open_real_ui_qvm_and_paks() else {
            return;
        };

        // Main menu -> SETUP (2x DOWNARROW) -> ENTER -> PLAYER (ENTER).
        assert_eq!(runtime.set_active_menu(1), Ok(0), "open UIMENU_MAIN");
        assert_eq!(runtime.refresh(1_000), Ok(0), "refresh main menu");
        for step in 0..2 {
            assert_eq!(runtime.key_event(133, 1), Ok(0), "DOWNARROW down");
            assert_eq!(runtime.key_event(133, 0), Ok(0), "DOWNARROW up");
            assert_eq!(runtime.refresh(1_050 + step * 32), Ok(0), "refresh step");
        }
        assert_eq!(runtime.key_event(13, 1), Ok(0), "ENTER Setup down");
        assert_eq!(runtime.key_event(13, 0), Ok(0), "ENTER Setup up");
        assert_eq!(runtime.refresh(1_200), Ok(0), "refresh Setup menu");

        // First item in Setup menu is PLAYER.
        assert_eq!(runtime.key_event(13, 1), Ok(0), "ENTER Player down");
        assert_eq!(runtime.key_event(13, 0), Ok(0), "ENTER Player up");
        assert_eq!(runtime.refresh(1_400), Ok(0), "refresh Player Settings");

        assert!(
            runtime.host.unhandled.is_empty(),
            "Player Settings must trigger zero unhandled syscalls (including UI_CM_LERPTAG), got {:?}",
            runtime.host.unhandled
        );
        assert!(
            !runtime.host.scene_cmds.is_empty(),
            "Player Settings must emit a 3D player preview UiRenderSceneCmd"
        );

        let player_scene = &runtime.host.scene_cmds[0];
        let model_names: Vec<&str> = player_scene
            .entities
            .iter()
            .filter_map(|ent| runtime.host.model_name(ent.h_model))
            .collect();
        let skin_names: Vec<&str> = player_scene
            .entities
            .iter()
            .filter_map(|ent| runtime.host.skin_name(ent.custom_skin))
            .collect();

        for part in ["lower.md3", "upper.md3", "head.md3"] {
            assert!(
                model_names.iter().any(|name| name.ends_with(part)),
                "Player Settings 3D scene must include {part}, got models={model_names:?}"
            );
        }
        assert!(
            model_names
                .iter()
                .any(|name| name.contains("models/weapons2/")),
            "Player Settings 3D scene must include player weapon model, got models={model_names:?}"
        );
        for skin_part in ["lower_", "upper_", "head_"] {
            assert!(
                skin_names.iter().any(|name| name.contains(skin_part)),
                "Player Settings 3D scene must bind {skin_part}*.skin, got skins={skin_names:?}"
            );
        }
        assert!(
            player_scene.lights.len() >= 2,
            "Player Settings 3D scene must capture accent lights, got {:?}",
            player_scene.lights
        );

        // Verify UI_CM_LERPTAG positioned torso/head above legs (non-identical origins).
        let legs_ent = player_scene.entities.iter().find(|e| {
            runtime
                .host
                .model_name(e.h_model)
                .is_some_and(|n| n.ends_with("lower.md3"))
        });
        let head_ent = player_scene.entities.iter().find(|e| {
            runtime
                .host
                .model_name(e.h_model)
                .is_some_and(|n| n.ends_with("head.md3"))
        });
        let (Some(legs), Some(head)) = (legs_ent, head_ent) else {
            panic!("legs and head entities must exist");
        };
        assert!(
            head.origin[2] > legs.origin[2] + 5.0,
            "UI_CM_LERPTAG must attach head above legs (legs.z={}, head.z={})",
            legs.origin[2],
            head.origin[2]
        );

        let mut renderer = Q3Renderer::with_assets(
            MockGl::new(),
            ShaderRegistry::new(),
            Box::new(paks),
            1280,
            720,
        );
        let white = renderer.register_shader_no_mip("white");
        let mut assets = UiAssetCache::new();
        assets.sync(&runtime.host, &mut renderer);

        renderer.begin_frame(StereoFrame::Center);
        draw_ui_interleaved(&runtime, &assets, white, 1280, 720, &mut renderer, |d| {
            (d.x, d.y)
        });
        let _ = renderer.end_frame();

        let stats = renderer.last_frame_stats();
        assert!(
            stats.draw_surfs_rendered >= 4,
            "Player Settings 3D scene must render legs+torso+head+weapon surfaces, got {stats:?}"
        );
    }
}
