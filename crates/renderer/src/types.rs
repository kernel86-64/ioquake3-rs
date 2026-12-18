//! Renderer public types and `RefExport` trait (`tr_types.h`, `tr_public.h`).

use std::fmt;

pub const MAX_DLIGHTS: usize = 32;
pub const REFENTITYNUM_BITS: u32 = 10;
pub const REFENTITYNUM_MASK: usize = (1 << REFENTITYNUM_BITS) - 1;
pub const MAX_REFENTITIES: usize = (1 << REFENTITYNUM_BITS) - 1;
pub const REFENTITYNUM_WORLD: usize = (1 << REFENTITYNUM_BITS) - 1;

// `renderfx` flags
pub const RF_MINLIGHT: i32 = 0x0001;
pub const RF_THIRD_PERSON: i32 = 0x0002;
pub const RF_FIRST_PERSON: i32 = 0x0004;
pub const RF_DEPTHHACK: i32 = 0x0008;
pub const RF_CROSSHAIR: i32 = 0x0010;
pub const RF_NOSHADOW: i32 = 0x0040;
pub const RF_LIGHTING_ORIGIN: i32 = 0x0080;
pub const RF_SHADOW_PLANE: i32 = 0x0100;
pub const RF_WRAP_FRAMES: i32 = 0x0200;

// `refdef` flags
pub const RDF_NOWORLDMODEL: i32 = 0x0001;
pub const RDF_HYPERSPACE: i32 = 0x0004;

pub const MAX_MAP_AREA_BYTES: usize = 32;
pub const MAX_RENDER_STRINGS: usize = 8;
pub const MAX_RENDER_STRING_LENGTH: usize = 32;

/// Opaque renderer handle (`qhandle_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct QHandle(pub i32);

impl QHandle {
    pub const INVALID: Self = Self(0);

    #[must_use]
    pub const fn new(raw: i32) -> Self {
        Self(raw)
    }

    #[must_use]
    pub const fn raw(self) -> i32 {
        self.0
    }

    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 > 0
    }
}

impl fmt::Display for QHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// Polygon vertex (`polyVert_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PolyVert {
    pub xyz: [f32; 3],
    pub st: [f32; 2],
    pub modulate: [u8; 4],
}

/// Render entity kind (`refEntityType_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum RefEntityType {
    #[default]
    Model = 0,
    Poly = 1,
    Sprite = 2,
    Beam = 3,
    RailCore = 4,
    RailRings = 5,
    Lightning = 6,
    PortalSurface = 7,
}

/// Scene entity descriptor (`refEntity_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefEntity {
    pub re_type: RefEntityType,
    pub renderfx: i32,
    pub h_model: QHandle,
    pub lighting_origin: [f32; 3],
    pub shadow_plane: f32,
    pub axis: [[f32; 3]; 3],
    pub non_normalized_axes: bool,
    pub origin: [f32; 3],
    pub frame: i32,
    pub oldorigin: [f32; 3],
    pub oldframe: i32,
    pub backlerp: f32,
    pub skin_num: i32,
    pub custom_skin: QHandle,
    pub custom_shader: QHandle,
    pub shader_rgba: [u8; 4],
    pub shader_tex_coord: [f32; 2],
    pub shader_time: f32,
    pub radius: f32,
    pub rotation: f32,
}

impl Default for RefEntity {
    fn default() -> Self {
        Self {
            re_type: RefEntityType::Model,
            renderfx: 0,
            h_model: QHandle::INVALID,
            lighting_origin: [0.0; 3],
            shadow_plane: 0.0,
            axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            non_normalized_axes: false,
            origin: [0.0; 3],
            frame: 0,
            oldorigin: [0.0; 3],
            oldframe: 0,
            backlerp: 0.0,
            skin_num: 0,
            custom_skin: QHandle::INVALID,
            custom_shader: QHandle::INVALID,
            shader_rgba: [255; 4],
            shader_tex_coord: [0.0; 2],
            shader_time: 0.0,
            radius: 0.0,
            rotation: 0.0,
        }
    }
}

/// Scene view definition (`refdef_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct RefDef {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub fov_x: f32,
    pub fov_y: f32,
    pub vieworg: [f32; 3],
    pub viewaxis: [[f32; 3]; 3],
    pub time: i32,
    pub rdflags: i32,
    pub areamask: [u8; MAX_MAP_AREA_BYTES],
    pub text: [String; MAX_RENDER_STRINGS],
}

impl Default for RefDef {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            fov_x: 90.0,
            fov_y: 73.739_79,
            vieworg: [0.0; 3],
            viewaxis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            time: 0,
            rdflags: 0,
            areamask: [0; MAX_MAP_AREA_BYTES],
            text: std::array::from_fn(|_| String::new()),
        }
    }
}

/// Tag transform (`orientation_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orientation {
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
}

impl Default for Orientation {
    fn default() -> Self {
        Self {
            origin: [0.0; 3],
            axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        }
    }
}

/// Decal fragment output (`markFragment_t`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MarkFragment {
    pub first_point: usize,
    pub num_points: usize,
}

/// Stereo frame selector (`stereoFrame_t`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StereoFrame {
    #[default]
    Center = 0,
    Left = 1,
    Right = 2,
}

/// OpenGL hardware/driver configuration (`glconfig_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GlConfig {
    pub renderer_string: String,
    pub vendor_string: String,
    pub version_string: String,
    pub max_texture_size: i32,
    pub num_texture_units: i32,
    pub color_bits: i32,
    pub depth_bits: i32,
    pub stencil_bits: i32,
    pub vid_width: i32,
    pub vid_height: i32,
    pub window_aspect: f32,
    pub display_frequency: i32,
    pub is_fullscreen: bool,
    pub stereo_enabled: bool,
}

/// Lighting sample returned by `RefExport::light_for_point`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityLight {
    pub ambient: [f32; 3],
    pub directed: [f32; 3],
    pub light_dir: [f32; 3],
}

/// Rust trait replacing `refexport_t` (`code/renderercommon/tr_public.h`).
pub trait RefExport {
    fn begin_registration(&mut self) -> GlConfig;
    fn register_model(&mut self, name: &str) -> QHandle;
    fn register_skin(&mut self, name: &str) -> QHandle;
    fn register_shader(&mut self, name: &str) -> QHandle;
    fn register_shader_no_mip(&mut self, name: &str) -> QHandle;
    fn load_world(&mut self, name: &str);
    fn end_registration(&mut self);

    fn clear_scene(&mut self);
    fn add_ref_entity_to_scene(&mut self, entity: &RefEntity);
    fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]);
    fn light_for_point(&self, point: [f32; 3]) -> Option<EntityLight>;
    fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]);
    fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]);
    fn render_scene(&mut self, refdef: &RefDef);

    fn set_color(&mut self, rgba: Option<[f32; 4]>);
    #[expect(
        clippy::too_many_arguments,
        reason = "matches refexport_t::DrawStretchPic 9-parameter signature"
    )]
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
    );

    fn begin_frame(&mut self, stereo_frame: StereoFrame);
    fn end_frame(&mut self) -> (i32, i32);

    fn mark_fragments(
        &self,
        points: &[[f32; 3]],
        projection: [f32; 3],
        max_points: usize,
        max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>);

    fn lerp_tag(
        &self,
        model: QHandle,
        start_frame: i32,
        end_frame: i32,
        frac: f32,
        tag_name: &str,
    ) -> Option<Orientation>;

    fn model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])>;
    fn remap_shader(&mut self, old_shader: &str, new_shader: &str, time_offset: &str);
    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool;
}
