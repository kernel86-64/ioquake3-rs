//! OpenGL 1.x state machine, texture uploader, and backend draw executor
//! (`code/renderergl1/tr_backend.c`, `tr_shade.c`, `tr_image.c`, `tr_init.c`).

use std::cell::Cell;
#[cfg(any(target_os = "android", target_os = "ios"))]
use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicPtr, Ordering};

use crate::image_proc::{RgbaImageData, build_mip_chain};
use crate::shader::{
    CullType, GLS_ATEST_BITS, GLS_ATEST_GE_80, GLS_ATEST_GT_0, GLS_ATEST_LT_80, GLS_DEFAULT,
    GLS_DEPTHFUNC_EQUAL, GLS_DEPTHMASK_TRUE, GLS_DEPTHTEST_DISABLE, GLS_DSTBLEND_BITS,
    GLS_DSTBLEND_DST_ALPHA, GLS_DSTBLEND_ONE, GLS_DSTBLEND_ONE_MINUS_DST_ALPHA,
    GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA, GLS_DSTBLEND_ONE_MINUS_SRC_COLOR, GLS_DSTBLEND_SRC_ALPHA,
    GLS_DSTBLEND_SRC_COLOR, GLS_DSTBLEND_ZERO, GLS_POLYMODE_LINE, GLS_SRCBLEND_ALPHA_SATURATE,
    GLS_SRCBLEND_BITS, GLS_SRCBLEND_DST_ALPHA, GLS_SRCBLEND_DST_COLOR, GLS_SRCBLEND_ONE,
    GLS_SRCBLEND_ONE_MINUS_DST_ALPHA, GLS_SRCBLEND_ONE_MINUS_DST_COLOR,
    GLS_SRCBLEND_ONE_MINUS_SRC_ALPHA, GLS_SRCBLEND_SRC_ALPHA, GLS_SRCBLEND_ZERO,
};

// Clear buffer bits
pub const GL_DEPTH_BUFFER_BIT: u32 = 0x0100;
pub const GL_STENCIL_BUFFER_BIT: u32 = 0x0400;
pub const GL_COLOR_BUFFER_BIT: u32 = 0x4000;

// Primitive types
pub const GL_TRIANGLES: u32 = 0x0004;

// Depth / alpha comparison functions
pub const GL_LESS: u32 = 0x0201;
pub const GL_EQUAL: u32 = 0x0202;
pub const GL_LEQUAL: u32 = 0x0203;
pub const GL_GREATER: u32 = 0x0204;
pub const GL_GEQUAL: u32 = 0x0206;

// Blend factors
pub const GL_ZERO: u32 = 0x0000;
pub const GL_ONE: u32 = 0x0001;
pub const GL_SRC_COLOR: u32 = 0x0300;
pub const GL_ONE_MINUS_SRC_COLOR: u32 = 0x0301;
pub const GL_SRC_ALPHA: u32 = 0x0302;
pub const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
pub const GL_DST_ALPHA: u32 = 0x0304;
pub const GL_ONE_MINUS_DST_ALPHA: u32 = 0x0305;
pub const GL_DST_COLOR: u32 = 0x0306;
pub const GL_ONE_MINUS_DST_COLOR: u32 = 0x0307;
pub const GL_SRC_ALPHA_SATURATE: u32 = 0x0308;

// Face culling and winding
pub const GL_FRONT: u32 = 0x0404;
pub const GL_BACK: u32 = 0x0405;
pub const GL_FRONT_AND_BACK: u32 = 0x0408;
pub const GL_CW: u32 = 0x0900;
pub const GL_CCW: u32 = 0x0901;

// Server capabilities
pub const GL_CULL_FACE: u32 = 0x0b44;
pub const GL_DEPTH_TEST: u32 = 0x0b71;
pub const GL_ALPHA_TEST: u32 = 0x0bc0;
pub const GL_BLEND: u32 = 0x0be2;
pub const GL_SCISSOR_TEST: u32 = 0x0c11;
pub const GL_TEXTURE_2D: u32 = 0x0de1;
pub const GL_CLIP_PLANE0: u32 = 0x3000;
pub const GL_POLYGON_OFFSET_FILL: u32 = 0x8037;
pub const GL_MULTISAMPLE: u32 = 0x809d;

// Pixel storage modes
pub const GL_UNPACK_ALIGNMENT: u32 = 0x0cf5;
pub const GL_PACK_ALIGNMENT: u32 = 0x0d05;

// Data types
pub const GL_UNSIGNED_BYTE: u32 = 0x1401;
pub const GL_UNSIGNED_SHORT: u32 = 0x1403;
pub const GL_UNSIGNED_INT: u32 = 0x1405;
pub const GL_FLOAT: u32 = 0x1406;

// Matrix modes / texture combine source
pub const GL_MODELVIEW: u32 = 0x1700;
pub const GL_PROJECTION: u32 = 0x1701;
pub const GL_TEXTURE: u32 = 0x1702;

// Pixel formats
pub const GL_DEPTH_COMPONENT: u32 = 0x1902;
pub const GL_RGBA: u32 = 0x1908;
pub const GL_RGBA8: u32 = 0x8058;

// Polygon rasterization modes
pub const GL_LINE: u32 = 0x1b01;
pub const GL_FILL: u32 = 0x1b02;

// Texture environment parameters and combine modes
pub const GL_ADD: u32 = 0x0104;
pub const GL_REPLACE: u32 = 0x1e01;
pub const GL_MODULATE: u32 = 0x2100;
pub const GL_DECAL: u32 = 0x2101;
pub const GL_TEXTURE_ENV_MODE: u32 = 0x2200;
pub const GL_TEXTURE_ENV: u32 = 0x2300;
pub const GL_COMBINE: u32 = 0x8570;
pub const GL_COMBINE_RGB: u32 = 0x8571;
pub const GL_RGB_SCALE: u32 = 0x8573;
pub const GL_PREVIOUS: u32 = 0x8578;
pub const GL_SOURCE0_RGB: u32 = 0x8580;
pub const GL_SOURCE1_RGB: u32 = 0x8581;
pub const GL_OPERAND0_RGB: u32 = 0x8590;
pub const GL_OPERAND1_RGB: u32 = 0x8591;

// Texture filtering and wrap parameters
pub const GL_LINEAR: u32 = 0x2601;
#[cfg(all(target_os = "ios", target_pointer_width = "32"))]
pub const GL_LINEAR_MIPMAP_NEAREST: u32 = 0x2701;
pub const GL_LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
pub const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
pub const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
pub const GL_TEXTURE_WRAP_S: u32 = 0x2802;
pub const GL_TEXTURE_WRAP_T: u32 = 0x2803;
pub const GL_REPEAT: u32 = 0x2901;
pub const GL_CLAMP_TO_EDGE: u32 = 0x812f;

// Client-side vertex array capabilities
pub const GL_VERTEX_ARRAY: u32 = 0x8074;
pub const GL_COLOR_ARRAY: u32 = 0x8076;
pub const GL_TEXTURE_COORD_ARRAY: u32 = 0x8078;

// Multitexture unit identifiers
pub const GL_TEXTURE0: u32 = 0x84c0;
pub const GL_TEXTURE1: u32 = 0x84c1;

// Driver string and capability query enums (`glGetString` / `glGetIntegerv`)
pub const GL_MAX_TEXTURE_SIZE: u32 = 0x0d33;
pub const GL_VENDOR: u32 = 0x1f00;
pub const GL_RENDERER: u32 = 0x1f01;
pub const GL_VERSION: u32 = 0x1f02;
pub const GL_EXTENSIONS: u32 = 0x1f03;
pub const GL_MAX_TEXTURE_UNITS: u32 = 0x84e2;

/// Initial cached `GLS_*` state bits matching `GL_SetDefaultState` in `tr_init.c`.
pub const INITIAL_GL_STATE_BITS: u32 = GLS_DEPTHTEST_DISABLE | GLS_DEPTHMASK_TRUE;

/// State bits used for 2D orthographic HUD/UI rendering (`RB_SetGL2D`).
pub const GLS_2D_STATE_BITS: u32 =
    GLS_DEPTHTEST_DISABLE | GLS_SRCBLEND_SRC_ALPHA | GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA;

/// Depth-range upper bound used for `RF_DEPTHHACK` view models (`tr_backend.c`).
pub const DEPTH_HACK_FAR: f64 = 0.3;

/// Texture coordinate wrap policy for uploaded 2D textures.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TextureWrapMode {
    #[default]
    Repeat,
    ClampToEdge,
}

/// Mipmap generation and minification filter policy for uploaded 2D textures.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MipmapFilter {
    #[default]
    Mipmapped,
    NoMipmap,
}

/// Depth buffer range mode (`Normal` = `[0.0, 1.0]`, `DepthHack` = `[0.0, 0.3]`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DepthRangeMode {
    #[default]
    Normal,
    DepthHack,
}

/// Depth buffer write mask selector for `glDepthMask`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DepthWrite {
    #[default]
    Enabled,
    Disabled,
}

/// Face winding orientation mode for normal vs. mirrored portal views.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum WindingMode {
    #[default]
    Normal,
    Mirrored,
}

/// Hardware MSAA toggle (`GL_MULTISAMPLE`, `r_ext_multisample`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MultisampleMode {
    #[default]
    Disabled,
    Enabled,
}

impl MultisampleMode {
    /// Returns `true` when hardware multisampling is active.
    #[must_use]
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// Polygon depth-offset mode for decal surfaces (`shader->polygonOffset`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PolygonOffsetMode {
    #[default]
    Disabled,
    Enabled {
        factor: f32,
        units: f32,
    },
}

/// Abstraction over OpenGL 1.x fixed-function and multitexture calls.
///
/// Implemented by [`SystemGl`] (calling `libGL` on Linux/Unix, `OpenGL.framework` on
/// macOS, or `opengl32` + runtime `GlProcLoader` on Windows) and [`MockGl`] (recording
/// calls for headless tests).
pub trait GlApi {
    fn enable(&mut self, cap: u32);
    fn disable(&mut self, cap: u32);
    fn blend_func(&mut self, src: u32, dst: u32);
    fn color_mask(&mut self, rgba: [bool; 4]);
    fn stencil_func(&mut self, func: u32, ref_val: i32, mask: u32);
    fn stencil_op(&mut self, fail: u32, zfail: u32, zpass: u32);
    fn depth_mask(&mut self, write: DepthWrite);
    fn depth_func(&mut self, func: u32);
    fn depth_range(&mut self, near: f64, far: f64);
    fn alpha_func(&mut self, func: u32, ref_val: f32);
    fn cull_face(&mut self, mode: u32);
    fn front_face(&mut self, mode: u32);
    fn polygon_mode(&mut self, face: u32, mode: u32);
    fn polygon_offset(&mut self, factor: f32, units: f32);
    fn clip_plane(&mut self, plane_idx: u32, eq: [f64; 4]);
    fn viewport(&mut self, x: i32, y: i32, w: i32, h: i32);
    fn scissor(&mut self, x: i32, y: i32, w: i32, h: i32);
    fn clear_color(&mut self, rgba: [f32; 4]);
    fn clear(&mut self, mask: u32);
    fn matrix_mode(&mut self, mode: u32);
    fn load_identity(&mut self);
    fn load_matrix_f(&mut self, m: &[f32; 16]);
    fn ortho(&mut self, left: f64, right: f64, bottom: f64, top: f64, z_near: f64, z_far: f64);
    fn active_texture(&mut self, unit: u32);
    fn client_active_texture(&mut self, unit: u32);
    fn bind_texture_2d(&mut self, tex_id: u32);
    fn tex_env_i(&mut self, target: u32, pname: u32, param: i32);
    fn gen_texture(&mut self) -> u32;
    fn delete_texture(&mut self, tex_id: u32);
    fn tex_image_2d_rgba(&mut self, level: i32, width: i32, height: i32, rgba: &[u8]);
    fn tex_parameter_i(&mut self, pname: u32, param: i32);
    fn pixel_store_i(&mut self, pname: u32, param: i32);
    fn color4f(&mut self, rgba: [f32; 4]);
    fn draw_arrays_stage(
        &mut self,
        xyz: &[[f32; 3]],
        uv0: &[[f32; 2]],
        uv1: Option<&[[f32; 2]]>,
        colors: &[[u8; 4]],
        indices: &[u32],
    );
    fn read_pixels_rgba(&mut self, x: i32, y: i32, width: i32, height: i32) -> Vec<u8>;
    /// Read a single depth-buffer sample in `[0.0, 1.0]` at OpenGL window coordinates `(x, y)`
    /// (`RB_TestFlare` in `tr_flares.c`).
    fn read_depth_pixel(&mut self, _x: i32, _y: i32) -> f32 {
        1.0
    }
}

/// Function pointer type matching `SDL_GL_GetProcAddress` / `wglGetProcAddress`
/// for runtime loading of OpenGL 1.2+ and ARB extension entry points.
pub type GlProcLoader = fn(*const c_char) -> *mut c_void;

type GlActiveTextureFn = unsafe extern "system" fn(u32);
type GlClientActiveTextureFn = unsafe extern "system" fn(u32);

/// Returns `true` when `ptr` is a usable OpenGL function pointer rather than NULL or
/// one of the Windows `wglGetProcAddress` error sentinel values (`1`, `2`, `3`, `-1`).
#[must_use]
pub fn is_valid_gl_proc_ptr(ptr: *mut c_void) -> bool {
    let addr = ptr.addr();
    !ptr.is_null() && addr > 3 && addr != usize::MAX
}

/// Runtime-resolved OpenGL 1.3 / `GL_ARB_multitexture` extension entry points.
///
/// Microsoft's `opengl32.dll` only statically exports OpenGL 1.1 symbols, so
/// `glActiveTexture` and `glClientActiveTexture` must be resolved via
/// `SDL_GL_GetProcAddress` / `wglGetProcAddress` after creating a GL context.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GlExtensionProcs {
    active_texture: Option<NonNull<c_void>>,
    active_texture_symbol: Option<&'static str>,
    client_active_texture: Option<NonNull<c_void>>,
    client_active_texture_symbol: Option<&'static str>,
}

fn probe_proc_pair(
    loader: GlProcLoader,
    primary: (&CStr, &'static str),
    fallback: (&CStr, &'static str),
) -> (Option<NonNull<c_void>>, Option<&'static str>) {
    let primary_ptr = loader(primary.0.as_ptr());
    if is_valid_gl_proc_ptr(primary_ptr)
        && let Some(nn) = NonNull::new(primary_ptr)
    {
        return (Some(nn), Some(primary.1));
    }
    let fallback_ptr = loader(fallback.0.as_ptr());
    if is_valid_gl_proc_ptr(fallback_ptr)
        && let Some(nn) = NonNull::new(fallback_ptr)
    {
        return (Some(nn), Some(fallback.1));
    }
    (None, None)
}

impl GlExtensionProcs {
    /// Probe OpenGL multitexture extension entry points using `loader`, trying core
    /// OpenGL 1.3 symbol names first and falling back to `ARB` extension names.
    #[must_use]
    pub fn probe(loader: GlProcLoader) -> Self {
        let (active_texture, active_texture_symbol) = probe_proc_pair(
            loader,
            (c"glActiveTexture", "glActiveTexture"),
            (c"glActiveTextureARB", "glActiveTextureARB"),
        );
        let (client_active_texture, client_active_texture_symbol) = probe_proc_pair(
            loader,
            (c"glClientActiveTexture", "glClientActiveTexture"),
            (c"glClientActiveTextureARB", "glClientActiveTextureARB"),
        );
        Self {
            active_texture,
            active_texture_symbol,
            client_active_texture,
            client_active_texture_symbol,
        }
    }

    /// Returns `true` if `glActiveTexture` (or `glActiveTextureARB`) was resolved.
    #[must_use]
    pub const fn has_active_texture(&self) -> bool {
        self.active_texture.is_some()
    }

    /// Returns `true` if `glClientActiveTexture` (or `glClientActiveTextureARB`) was resolved.
    #[must_use]
    pub const fn has_client_active_texture(&self) -> bool {
        self.client_active_texture.is_some()
    }

    /// Returns `true` if both multitexture entry points were resolved.
    #[must_use]
    pub const fn has_multitexture(&self) -> bool {
        self.active_texture.is_some() && self.client_active_texture.is_some()
    }

    /// Name of the resolved `glActiveTexture*` symbol, if any.
    #[must_use]
    pub const fn active_texture_symbol(&self) -> Option<&'static str> {
        self.active_texture_symbol
    }

    /// Name of the resolved `glClientActiveTexture*` symbol, if any.
    #[must_use]
    pub const fn client_active_texture_symbol(&self) -> Option<&'static str> {
        self.client_active_texture_symbol
    }

    /// Invoke the resolved `glActiveTexture*` entry point if present.
    ///
    /// Returns `true` if a runtime entry point was invoked, or `false` if unavailable.
    ///
    /// # Safety
    ///
    /// The pointer stored in `self` must have been returned by a valid OpenGL proc
    /// loader with signature `unsafe extern "system" fn(u32)` and must remain callable
    /// on the current thread.
    pub unsafe fn call_active_texture(&self, unit: u32) -> bool {
        let Some(ptr) = self.active_texture else {
            return false;
        };
        let tex_enum = texture_unit_enum(unit);
        // SAFETY: Caller guarantees `ptr` came from a valid OpenGL proc loader for
        // `glActiveTexture` / `glActiveTextureARB` with `extern "system" fn(u32)` ABI.
        let func: GlActiveTextureFn = unsafe { std::mem::transmute(ptr.as_ptr()) };
        // SAFETY: Caller guarantees `func` is valid and callable on the current thread.
        unsafe {
            func(tex_enum);
        }
        true
    }

    /// Invoke the resolved `glClientActiveTexture*` entry point if present.
    ///
    /// Returns `true` if a runtime entry point was invoked, or `false` if unavailable.
    ///
    /// # Safety
    ///
    /// The pointer stored in `self` must have been returned by a valid OpenGL proc
    /// loader with signature `unsafe extern "system" fn(u32)` and must remain callable
    /// on the current thread.
    pub unsafe fn call_client_active_texture(&self, unit: u32) -> bool {
        let Some(ptr) = self.client_active_texture else {
            return false;
        };
        let tex_enum = texture_unit_enum(unit);
        // SAFETY: Caller guarantees `ptr` came from a valid OpenGL proc loader for
        // `glClientActiveTexture` / `glClientActiveTextureARB` with `extern "system" fn(u32)` ABI.
        let func: GlClientActiveTextureFn = unsafe { std::mem::transmute(ptr.as_ptr()) };
        // SAFETY: Caller guarantees `func` is valid and callable on the current thread.
        unsafe {
            func(tex_enum);
        }
        true
    }
}

static GL_ACTIVE_TEXTURE_PROC: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static GL_CLIENT_ACTIVE_TEXTURE_PROC: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Resolve and register runtime OpenGL 1.2+/ARB entry points for [`SystemGl`].
///
/// Must be called after creating and making current an OpenGL context (for example with
/// `SDL_GL_GetProcAddress` in the SDL2 host). On Windows this loads `glActiveTexture`
/// and `glClientActiveTexture` (or their `ARB` aliases) which are absent from static
/// `opengl32.dll` exports.
///
/// # Safety
///
/// `loader` must return either null / a Windows `wglGetProcAddress` error sentinel or a
/// valid OpenGL function pointer matching the requested symbol's standard `extern "system"`
/// C ABI signature that remains valid for the lifetime of the active OpenGL context.
pub unsafe fn register_gl_proc_loader(loader: GlProcLoader) -> GlExtensionProcs {
    let procs = GlExtensionProcs::probe(loader);
    let active_ptr = procs
        .active_texture
        .map_or(std::ptr::null_mut(), NonNull::as_ptr);
    let client_active_ptr = procs
        .client_active_texture
        .map_or(std::ptr::null_mut(), NonNull::as_ptr);
    GL_ACTIVE_TEXTURE_PROC.store(active_ptr, Ordering::Release);
    GL_CLIENT_ACTIVE_TEXTURE_PROC.store(client_active_ptr, Ordering::Release);
    procs
}

/// Clear any previously registered runtime OpenGL extension function pointers.
pub fn clear_gl_proc_loader() {
    GL_ACTIVE_TEXTURE_PROC.store(std::ptr::null_mut(), Ordering::Release);
    GL_CLIENT_ACTIVE_TEXTURE_PROC.store(std::ptr::null_mut(), Ordering::Release);
}

fn has_multitexture_support() -> bool {
    let has_runtime = !GL_ACTIVE_TEXTURE_PROC.load(Ordering::Acquire).is_null()
        && !GL_CLIENT_ACTIVE_TEXTURE_PROC
            .load(Ordering::Acquire)
            .is_null();
    has_runtime || cfg!(unix)
}

fn dispatch_active_texture(tex_enum: u32) {
    let ptr = GL_ACTIVE_TEXTURE_PROC.load(Ordering::Acquire);
    if !ptr.is_null() {
        // SAFETY: Non-null pointers in `GL_ACTIVE_TEXTURE_PROC` were registered via
        // `register_gl_proc_loader` with the `glActiveTexture` `extern "system"` signature.
        let func: GlActiveTextureFn = unsafe { std::mem::transmute(ptr) };
        // SAFETY: `func` is a valid OpenGL entry point for the current GL context.
        unsafe {
            func(tex_enum);
        }
        return;
    }
    #[cfg(unix)]
    {
        // SAFETY: On Unix/macOS `glActiveTexture` is statically linked from libGL / OpenGL.framework.
        unsafe {
            glActiveTexture(tex_enum);
        }
    }
    #[cfg(not(unix))]
    let _ = tex_enum;
}

fn dispatch_client_active_texture(tex_enum: u32) {
    let ptr = GL_CLIENT_ACTIVE_TEXTURE_PROC.load(Ordering::Acquire);
    if !ptr.is_null() {
        // SAFETY: Non-null pointers in `GL_CLIENT_ACTIVE_TEXTURE_PROC` were registered via
        // `register_gl_proc_loader` with the `glClientActiveTexture` `extern "system"` signature.
        let func: GlClientActiveTextureFn = unsafe { std::mem::transmute(ptr) };
        // SAFETY: `func` is a valid OpenGL entry point for the current GL context.
        unsafe {
            func(tex_enum);
        }
        return;
    }
    #[cfg(unix)]
    {
        // SAFETY: On Unix/macOS `glClientActiveTexture` is statically linked from libGL / OpenGL.framework.
        unsafe {
            glClientActiveTexture(tex_enum);
        }
    }
    #[cfg(not(unix))]
    let _ = tex_enum;
}

#[cfg_attr(
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ),
    link(name = "GL")
)]
#[cfg_attr(target_os = "android", link(name = "GLESv1_CM"))]
#[cfg_attr(target_os = "ios", link(name = "OpenGLES", kind = "framework"))]
#[cfg_attr(target_os = "macos", link(name = "OpenGL", kind = "framework"))]
#[cfg_attr(target_os = "windows", link(name = "opengl32"))]
unsafe extern "system" {
    fn glEnable(cap: u32);
    fn glDisable(cap: u32);
    fn glBlendFunc(sfactor: u32, dfactor: u32);
    fn glColorMask(red: u8, green: u8, blue: u8, alpha: u8);
    fn glStencilFunc(func: u32, ref_val: c_int, mask: u32);
    fn glStencilOp(fail: u32, zfail: u32, zpass: u32);
    fn glDepthMask(flag: u8);
    fn glDepthFunc(func: u32);
    fn glAlphaFunc(func: u32, ref_val: f32);
    fn glCullFace(mode: u32);
    fn glFrontFace(mode: u32);
    fn glPolygonOffset(factor: f32, units: f32);
    fn glViewport(x: c_int, y: c_int, width: c_int, height: c_int);
    fn glScissor(x: c_int, y: c_int, width: c_int, height: c_int);
    fn glClearColor(red: f32, green: f32, blue: f32, alpha: f32);
    fn glClear(mask: u32);
    fn glMatrixMode(mode: u32);
    fn glLoadIdentity();
    fn glLoadMatrixf(m: *const f32);
    fn glBindTexture(target: u32, texture: u32);
    fn glTexEnvi(target: u32, pname: u32, param: c_int);
    fn glGenTextures(n: c_int, textures: *mut u32);
    fn glDeleteTextures(n: c_int, textures: *const u32);
    fn glTexImage2D(
        target: u32,
        level: c_int,
        internal_format: c_int,
        width: c_int,
        height: c_int,
        border: c_int,
        format: u32,
        type_: u32,
        pixels: *const c_void,
    );
    fn glTexParameteri(target: u32, pname: u32, param: c_int);
    fn glPixelStorei(pname: u32, param: c_int);
    fn glColor4f(red: f32, green: f32, blue: f32, alpha: f32);
    fn glEnableClientState(cap: u32);
    fn glDisableClientState(cap: u32);
    fn glVertexPointer(size: c_int, type_: u32, stride: c_int, pointer: *const c_void);
    fn glTexCoordPointer(size: c_int, type_: u32, stride: c_int, pointer: *const c_void);
    fn glColorPointer(size: c_int, type_: u32, stride: c_int, pointer: *const c_void);
    fn glDrawElements(mode: u32, count: c_int, type_: u32, indices: *const c_void);
    fn glReadPixels(
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        format: u32,
        type_: u32,
        pixels: *mut c_void,
    );
    fn glGetString(name: u32) -> *const u8;
    fn glGetIntegerv(pname: u32, params: *mut c_int);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[cfg_attr(all(unix, not(target_os = "macos")), link(name = "GL"))]
#[cfg_attr(target_os = "macos", link(name = "OpenGL", kind = "framework"))]
#[cfg_attr(target_os = "windows", link(name = "opengl32"))]
unsafe extern "system" {
    fn glDepthRange(near_val: f64, far_val: f64);
    fn glPolygonMode(face: u32, mode: u32);
    fn glClipPlane(plane: u32, equation: *const f64);
    fn glOrtho(left: f64, right: f64, bottom: f64, top: f64, z_near: f64, z_far: f64);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[cfg_attr(target_os = "android", link(name = "GLESv1_CM"))]
#[cfg_attr(target_os = "ios", link(name = "OpenGLES", kind = "framework"))]
unsafe extern "system" {
    fn glDepthRangef(near_val: f32, far_val: f32);
    fn glClipPlanef(plane: u32, equation: *const f32);
    fn glOrthof(left: f32, right: f32, bottom: f32, top: f32, z_near: f32, z_far: f32);
}

#[cfg(unix)]
#[cfg_attr(
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ),
    link(name = "GL")
)]
#[cfg_attr(target_os = "android", link(name = "GLESv1_CM"))]
#[cfg_attr(target_os = "ios", link(name = "OpenGLES", kind = "framework"))]
#[cfg_attr(target_os = "macos", link(name = "OpenGL", kind = "framework"))]
unsafe extern "C" {
    fn glActiveTexture(texture: u32);
    fn glClientActiveTexture(texture: u32);
}

#[cfg(any(target_os = "android", target_os = "ios", test))]
#[expect(
    clippy::cast_possible_truncation,
    clippy::as_conversions,
    reason = "OpenGL ES 1.1 only provides single-precision f32 entry points (glDepthRangef, glClipPlanef, glOrthof)"
)]
const fn f64_to_f32_gles(v: f64) -> f32 {
    v as f32
}

#[cfg(test)]
fn convert_indices_u16(indices: &[u32]) -> Option<Vec<u16>> {
    let mut out = Vec::with_capacity(indices.len());
    for &idx in indices {
        out.push(u16::try_from(idx).ok()?);
    }
    Some(out)
}

#[cfg(any(target_os = "android", target_os = "ios"))]
thread_local! {
    static SCRATCH_INDICES_U16: RefCell<Vec<u16>> = RefCell::new(Vec::with_capacity(4096));
}

thread_local! {
    static CLIENT_ARRAYS_BASE_ENABLED: Cell<bool> = const { Cell::new(false) };
    static CLIENT_ARRAY_UV1_ENABLED: Cell<bool> = const { Cell::new(false) };
}

const fn texture_unit_enum(unit: u32) -> u32 {
    if unit >= GL_TEXTURE0 {
        unit
    } else {
        GL_TEXTURE0.saturating_add(unit)
    }
}

const fn clip_plane_enum(plane_idx: u32) -> u32 {
    if plane_idx >= GL_CLIP_PLANE0 {
        plane_idx
    } else {
        GL_CLIP_PLANE0.saturating_add(plane_idx)
    }
}

fn gl_enum_i32(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(0)
}

/// Queried OpenGL driver strings and hardware limits from an active context.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GlDriverInfo {
    pub vendor: String,
    pub renderer: String,
    pub version: String,
    pub extensions: String,
    pub max_texture_size: i32,
    pub max_texture_units: i32,
}

/// Real OpenGL 1.x backend forwarding [`GlApi`] calls to the linked system OpenGL library
/// (`libGL`, `OpenGL.framework`, or `opengl32.dll` + [`register_gl_proc_loader`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemGl;

impl SystemGl {
    /// Create a handle to the system OpenGL entry points.
    pub fn new() -> Self {
        CLIENT_ARRAYS_BASE_ENABLED.with(|c| c.set(false));
        CLIENT_ARRAY_UV1_ENABLED.with(|c| c.set(false));
        Self
    }

    /// Query a NUL-terminated OpenGL string (`GL_VENDOR`, `GL_RENDERER`,
    /// `GL_VERSION`, `GL_EXTENSIONS`) from the current OpenGL context.
    ///
    /// Returns an empty string if `glGetString` returns null (for example when
    /// no OpenGL context is current).
    #[must_use]
    pub fn get_string(&self, name: u32) -> String {
        // SAFETY: `glGetString` takes a scalar GLenum and returns either NULL or a
        // static, NUL-terminated string owned by the GL implementation.
        let ptr = unsafe { glGetString(name) };
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: `ptr` is non-null and points to a valid NUL-terminated string
        // returned by `glGetString` for the active GL context.
        let cstr = unsafe { CStr::from_ptr(ptr.cast::<c_char>()) };
        cstr.to_string_lossy().into_owned()
    }

    /// Query a single scalar integer parameter via `glGetIntegerv`
    /// (`GL_MAX_TEXTURE_SIZE`, `GL_MAX_TEXTURE_UNITS`, etc.).
    #[must_use]
    pub fn get_integer(&self, pname: u32) -> i32 {
        let mut value: c_int = 0;
        // SAFETY: `value` is a valid writable `c_int` pointer for single-value
        // `glGetIntegerv` queries (`GL_MAX_TEXTURE_SIZE`, `GL_MAX_TEXTURE_UNITS`).
        unsafe {
            glGetIntegerv(pname, &raw mut value);
        }
        value
    }

    /// Query `GL_VENDOR` from the current OpenGL context.
    #[must_use]
    pub fn vendor_string(&self) -> String {
        self.get_string(GL_VENDOR)
    }

    /// Query `GL_RENDERER` from the current OpenGL context (trimming any trailing
    /// newline, matching `GLimp_Init` in `code/sdl/sdl_glimp.c`).
    #[must_use]
    pub fn renderer_string(&self) -> String {
        self.get_string(GL_RENDERER)
            .trim_end_matches('\n')
            .to_owned()
    }

    /// Query `GL_VERSION` from the current OpenGL context.
    #[must_use]
    pub fn version_string(&self) -> String {
        self.get_string(GL_VERSION)
    }

    /// Query `GL_EXTENSIONS` from the current OpenGL context.
    #[must_use]
    pub fn extensions_string(&self) -> String {
        self.get_string(GL_EXTENSIONS)
    }

    /// Query `GL_MAX_TEXTURE_SIZE` from the current OpenGL context (clamped to `>= 0`).
    #[must_use]
    pub fn max_texture_size(&self) -> i32 {
        self.get_integer(GL_MAX_TEXTURE_SIZE).max(0)
    }

    /// Query `GL_MAX_TEXTURE_UNITS` from the current OpenGL context (clamped to `>= 0`).
    #[must_use]
    pub fn max_texture_units(&self) -> i32 {
        self.get_integer(GL_MAX_TEXTURE_UNITS).max(0)
    }

    /// Query all standard OpenGL driver strings and texture limits in one call.
    #[must_use]
    pub fn query_driver_info(&self) -> GlDriverInfo {
        GlDriverInfo {
            vendor: self.vendor_string(),
            renderer: self.renderer_string(),
            version: self.version_string(),
            extensions: self.extensions_string(),
            max_texture_size: self.max_texture_size(),
            max_texture_units: self.max_texture_units(),
        }
    }
}

#[inline(always)]
fn inhibit_thumb_tailcall() {
    #[cfg(all(target_os = "ios", target_pointer_width = "32"))]
    // SAFETY: Empty asm barrier emits zero instructions and prevents LLVM from
    // lowering the preceding OpenGL ES call into a Thumb-2 `b.w` tail-call to an
    // ARM-mode dylib stub (rejected by `ld64` on 32-bit `armv7s`).
    unsafe {
        core::arch::asm!("", options(nomem, nostack));
    }
}

impl GlApi for SystemGl {
    fn enable(&mut self, cap: u32) {
        // SAFETY: `glEnable` takes a scalar capability enum and requires only a current GL context.
        unsafe {
            glEnable(cap);
        }
        inhibit_thumb_tailcall();
    }

    fn disable(&mut self, cap: u32) {
        // SAFETY: `glDisable` takes a scalar capability enum and requires only a current GL context.
        unsafe {
            glDisable(cap);
        }
        inhibit_thumb_tailcall();
    }

    fn blend_func(&mut self, src: u32, dst: u32) {
        // SAFETY: `glBlendFunc` takes scalar enum factors and requires only a current GL context.
        unsafe {
            glBlendFunc(src, dst);
        }
        inhibit_thumb_tailcall();
    }

    fn color_mask(&mut self, rgba: [bool; 4]) {
        // SAFETY: `glColorMask` takes four GLboolean flags (0 or 1) and requires only a current GL context.
        unsafe {
            glColorMask(
                u8::from(rgba[0]),
                u8::from(rgba[1]),
                u8::from(rgba[2]),
                u8::from(rgba[3]),
            );
        }
        inhibit_thumb_tailcall();
    }

    fn stencil_func(&mut self, func: u32, ref_val: i32, mask: u32) {
        // SAFETY: `glStencilFunc` takes scalar stencil test parameters and requires only a current GL context.
        unsafe {
            glStencilFunc(func, ref_val, mask);
        }
        inhibit_thumb_tailcall();
    }

    fn stencil_op(&mut self, fail: u32, zfail: u32, zpass: u32) {
        // SAFETY: `glStencilOp` takes scalar stencil op enums and requires only a current GL context.
        unsafe {
            glStencilOp(fail, zfail, zpass);
        }
        inhibit_thumb_tailcall();
    }

    fn depth_mask(&mut self, write: DepthWrite) {
        let flag = match write {
            DepthWrite::Enabled => 1_u8,
            DepthWrite::Disabled => 0_u8,
        };
        // SAFETY: `glDepthMask` takes a GLboolean (0 or 1) and requires only a current GL context.
        unsafe {
            glDepthMask(flag);
        }
        inhibit_thumb_tailcall();
    }

    fn depth_func(&mut self, func: u32) {
        // SAFETY: `glDepthFunc` takes a scalar comparison enum and requires only a current GL context.
        unsafe {
            glDepthFunc(func);
        }
        inhibit_thumb_tailcall();
    }

    fn depth_range(&mut self, near: f64, far: f64) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let near_f = f64_to_f32_gles(near);
            let far_f = f64_to_f32_gles(far);
            // SAFETY: `glDepthRangef` takes scalar f32 bounds and requires only a current GLES context.
            unsafe {
                glDepthRangef(near_f, far_f);
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        // SAFETY: `glDepthRange` takes scalar f64 bounds and requires only a current GL context.
        unsafe {
            glDepthRange(near, far);
        }
        inhibit_thumb_tailcall();
    }

    fn alpha_func(&mut self, func: u32, ref_val: f32) {
        // SAFETY: `glAlphaFunc` takes scalar parameters and requires only a current GL context.
        unsafe {
            glAlphaFunc(func, ref_val);
        }
        inhibit_thumb_tailcall();
    }

    fn cull_face(&mut self, mode: u32) {
        // SAFETY: `glCullFace` takes a scalar face enum and requires only a current GL context.
        unsafe {
            glCullFace(mode);
        }
        inhibit_thumb_tailcall();
    }

    fn front_face(&mut self, mode: u32) {
        // SAFETY: `glFrontFace` takes a scalar winding enum and requires only a current GL context.
        unsafe {
            glFrontFace(mode);
        }
        inhibit_thumb_tailcall();
    }

    fn polygon_mode(&mut self, face: u32, mode: u32) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let _ = (face, mode);
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        // SAFETY: `glPolygonMode` takes scalar enums and requires only a current GL context.
        unsafe {
            glPolygonMode(face, mode);
        }
    }

    fn polygon_offset(&mut self, factor: f32, units: f32) {
        // SAFETY: `glPolygonOffset` takes scalar floats and requires only a current GL context.
        unsafe {
            glPolygonOffset(factor, units);
        }
        inhibit_thumb_tailcall();
    }

    fn clip_plane(&mut self, plane_idx: u32, eq: [f64; 4]) {
        let plane = clip_plane_enum(plane_idx);
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let eq_f32 = [
                f64_to_f32_gles(eq[0]),
                f64_to_f32_gles(eq[1]),
                f64_to_f32_gles(eq[2]),
                f64_to_f32_gles(eq[3]),
            ];
            // SAFETY: `eq_f32` is a live `[f32; 4]` array of 4 readable floats as required by `glClipPlanef`.
            unsafe {
                glClipPlanef(plane, eq_f32.as_ptr());
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        // SAFETY: `eq` is a live `[f64; 4]` array of 4 readable doubles as required by `glClipPlane`.
        unsafe {
            glClipPlane(plane, eq.as_ptr());
        }
        inhibit_thumb_tailcall();
    }

    fn viewport(&mut self, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: `glViewport` takes scalar integer rectangle coordinates and requires only a current GL context.
        unsafe {
            glViewport(x, y, w, h);
        }
        inhibit_thumb_tailcall();
    }

    fn scissor(&mut self, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: `glScissor` takes scalar integer rectangle coordinates and requires only a current GL context.
        unsafe {
            glScissor(x, y, w, h);
        }
        inhibit_thumb_tailcall();
    }

    fn clear_color(&mut self, rgba: [f32; 4]) {
        // SAFETY: `glClearColor` takes four scalar floats and requires only a current GL context.
        unsafe {
            glClearColor(rgba[0], rgba[1], rgba[2], rgba[3]);
        }
        inhibit_thumb_tailcall();
    }

    fn clear(&mut self, mask: u32) {
        // SAFETY: `glClear` takes a scalar bitmask and requires only a current GL context.
        unsafe {
            glClear(mask);
        }
        inhibit_thumb_tailcall();
    }

    fn matrix_mode(&mut self, mode: u32) {
        // SAFETY: `glMatrixMode` takes a scalar matrix mode enum and requires only a current GL context.
        unsafe {
            glMatrixMode(mode);
        }
        inhibit_thumb_tailcall();
    }

    fn load_identity(&mut self) {
        // SAFETY: `glLoadIdentity` takes no arguments and requires only a current GL context.
        unsafe {
            glLoadIdentity();
        }
        inhibit_thumb_tailcall();
    }

    fn load_matrix_f(&mut self, m: &[f32; 16]) {
        // SAFETY: `m` is a valid reference to 16 contiguous `f32` values as required by `glLoadMatrixf`.
        unsafe {
            glLoadMatrixf(m.as_ptr());
        }
        inhibit_thumb_tailcall();
    }

    fn ortho(&mut self, left: f64, right: f64, bottom: f64, top: f64, z_near: f64, z_far: f64) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            // SAFETY: `glOrthof` takes six scalar f32 planes and requires only a current GLES context.
            unsafe {
                glOrthof(
                    f64_to_f32_gles(left),
                    f64_to_f32_gles(right),
                    f64_to_f32_gles(bottom),
                    f64_to_f32_gles(top),
                    f64_to_f32_gles(z_near),
                    f64_to_f32_gles(z_far),
                );
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        // SAFETY: `glOrtho` takes six scalar f64 planes and requires only a current GL context.
        unsafe {
            glOrtho(left, right, bottom, top, z_near, z_far);
        }
        inhibit_thumb_tailcall();
    }

    fn active_texture(&mut self, unit: u32) {
        dispatch_active_texture(texture_unit_enum(unit));
        inhibit_thumb_tailcall();
    }

    fn client_active_texture(&mut self, unit: u32) {
        dispatch_client_active_texture(texture_unit_enum(unit));
        inhibit_thumb_tailcall();
    }

    fn bind_texture_2d(&mut self, tex_id: u32) {
        // SAFETY: `glBindTexture` takes scalar target and texture name and requires only a current GL context.
        unsafe {
            glBindTexture(GL_TEXTURE_2D, tex_id);
        }
        inhibit_thumb_tailcall();
    }

    fn tex_env_i(&mut self, target: u32, pname: u32, param: i32) {
        // SAFETY: `glTexEnvi` takes scalar parameters and requires only a current GL context.
        unsafe {
            glTexEnvi(target, pname, param);
        }
        inhibit_thumb_tailcall();
    }

    fn gen_texture(&mut self) -> u32 {
        let mut id = 0_u32;
        // SAFETY: `&raw mut id` points to a valid writable `u32` for `n = 1`.
        unsafe {
            glGenTextures(1, &raw mut id);
        }
        id
    }

    fn delete_texture(&mut self, tex_id: u32) {
        // SAFETY: `&raw const tex_id` points to a valid readable `u32` for `n = 1`.
        unsafe {
            glDeleteTextures(1, &raw const tex_id);
        }
        inhibit_thumb_tailcall();
    }

    fn tex_image_2d_rgba(&mut self, level: i32, width: i32, height: i32, rgba: &[u8]) {
        if level < 0 || width <= 0 || height <= 0 {
            return;
        }
        let (Ok(w), Ok(h)) = (usize::try_from(width), usize::try_from(height)) else {
            return;
        };
        let Some(required) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
            return;
        };
        if rgba.len() < required {
            return;
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let internal_format = gl_enum_i32(GL_RGBA);
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let internal_format = gl_enum_i32(GL_RGBA8);
        // SAFETY: Setting unpack alignment to 1 prevents row padding over-reads in `glTexImage2D`.
        unsafe {
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
        }
        // SAFETY: `width` and `height` are positive, `GL_UNPACK_ALIGNMENT` is 1, and
        // `rgba.len() >= width * height * 4`, so `rgba.as_ptr()` is valid for the entire upload.
        unsafe {
            glTexImage2D(
                GL_TEXTURE_2D,
                level,
                internal_format,
                width,
                height,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                rgba.as_ptr().cast::<c_void>(),
            );
        }
        inhibit_thumb_tailcall();
    }

    fn tex_parameter_i(&mut self, pname: u32, param: i32) {
        // SAFETY: `glTexParameteri` takes scalar parameters and requires only a current GL context.
        unsafe {
            glTexParameteri(GL_TEXTURE_2D, pname, param);
        }
        inhibit_thumb_tailcall();
    }

    fn pixel_store_i(&mut self, pname: u32, param: i32) {
        // SAFETY: `glPixelStorei` takes scalar parameters and requires only a current GL context.
        unsafe {
            glPixelStorei(pname, param);
        }
        inhibit_thumb_tailcall();
    }

    fn color4f(&mut self, rgba: [f32; 4]) {
        // SAFETY: `glColor4f` takes four scalar floats and requires only a current GL context.
        unsafe {
            glColor4f(rgba[0], rgba[1], rgba[2], rgba[3]);
        }
        inhibit_thumb_tailcall();
    }

    fn draw_arrays_stage(
        &mut self,
        xyz: &[[f32; 3]],
        uv0: &[[f32; 2]],
        uv1: Option<&[[f32; 2]]>,
        colors: &[[u8; 4]],
        indices: &[u32],
    ) {
        if indices.is_empty() || xyz.is_empty() {
            return;
        }
        let max_verts = xyz
            .len()
            .min(uv0.len())
            .min(colors.len())
            .min(uv1.map_or(usize::MAX, <[[f32; 2]]>::len));
        if max_verts == 0 {
            return;
        }
        if indices
            .iter()
            .any(|&idx| !usize::try_from(idx).is_ok_and(|i| i < max_verts))
        {
            return;
        }
        let Ok(index_count) = c_int::try_from(indices.len()) else {
            return;
        };

        let multitexture = has_multitexture_support();
        let base_enabled = CLIENT_ARRAYS_BASE_ENABLED.with(Cell::get);
        if !base_enabled {
            if multitexture {
                dispatch_client_active_texture(GL_TEXTURE0);
            }
            // SAFETY: Enabling `GL_VERTEX_ARRAY` requires only a current GL context.
            unsafe {
                glEnableClientState(GL_VERTEX_ARRAY);
            }
            // SAFETY: Enabling `GL_COLOR_ARRAY` requires only a current GL context.
            unsafe {
                glEnableClientState(GL_COLOR_ARRAY);
            }
            // SAFETY: Enabling `GL_TEXTURE_COORD_ARRAY` on unit 0 requires only a current GL context.
            unsafe {
                glEnableClientState(GL_TEXTURE_COORD_ARRAY);
            }
            CLIENT_ARRAYS_BASE_ENABLED.with(|c| c.set(true));
        } else if multitexture {
            dispatch_client_active_texture(GL_TEXTURE0);
        }

        // SAFETY: `xyz` is a valid tightly packed `[f32; 3]` slice covering every index in `indices`
        // and stays live through `glDrawElements` below.
        unsafe {
            glVertexPointer(3, GL_FLOAT, 0, xyz.as_ptr().cast::<c_void>());
        }
        // SAFETY: `colors` is a valid tightly packed `[u8; 4]` slice covering every index in `indices`
        // and stays live through `glDrawElements` below.
        unsafe {
            glColorPointer(4, GL_UNSIGNED_BYTE, 0, colors.as_ptr().cast::<c_void>());
        }
        // SAFETY: `uv0` is a valid tightly packed `[f32; 2]` slice covering every index in `indices`
        // and stays live through `glDrawElements` below.
        unsafe {
            glTexCoordPointer(2, GL_FLOAT, 0, uv0.as_ptr().cast::<c_void>());
        }

        let want_uv1 = uv1.is_some() && multitexture;
        let uv1_enabled = CLIENT_ARRAY_UV1_ENABLED.with(Cell::get);
        if let Some(uv1_slice) = uv1
            && multitexture
        {
            dispatch_client_active_texture(GL_TEXTURE1);
            if !uv1_enabled {
                // SAFETY: Enabling `GL_TEXTURE_COORD_ARRAY` on unit 1 requires only a current GL context.
                unsafe {
                    glEnableClientState(GL_TEXTURE_COORD_ARRAY);
                }
                CLIENT_ARRAY_UV1_ENABLED.with(|c| c.set(true));
            }
            // SAFETY: `uv1_slice` is a valid tightly packed `[f32; 2]` slice covering every index
            // in `indices` and stays live through `glDrawElements` below.
            unsafe {
                glTexCoordPointer(2, GL_FLOAT, 0, uv1_slice.as_ptr().cast::<c_void>());
            }
        } else if !want_uv1 && uv1_enabled && multitexture {
            dispatch_client_active_texture(GL_TEXTURE1);
            // SAFETY: Disabling `GL_TEXTURE_COORD_ARRAY` on unit 1 when single-textured.
            unsafe {
                glDisableClientState(GL_TEXTURE_COORD_ARRAY);
            }
            CLIENT_ARRAY_UV1_ENABLED.with(|c| c.set(false));
        }

        #[cfg(any(target_os = "android", target_os = "ios"))]
        SCRATCH_INDICES_U16.with(|cell| {
            let mut scratch = cell.borrow_mut();
            scratch.clear();
            scratch.reserve(indices.len());
            for &idx in indices {
                let Ok(idx_u16) = u16::try_from(idx) else {
                    return;
                };
                scratch.push(idx_u16);
            }
            // SAFETY: Every element of `scratch` was bounds-checked against `xyz`, `uv0`, `colors`,
            // and `uv1` (when present), and all client array slices remain live for this call.
            unsafe {
                glDrawElements(
                    GL_TRIANGLES,
                    index_count,
                    GL_UNSIGNED_SHORT,
                    scratch.as_ptr().cast::<c_void>(),
                );
            }
            inhibit_thumb_tailcall();
        });
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        // SAFETY: Every element of `indices` was bounds-checked against `xyz`, `uv0`, `colors`,
        // and `uv1` (when present), and all client array slices remain live for this call.
        unsafe {
            glDrawElements(
                GL_TRIANGLES,
                index_count,
                GL_UNSIGNED_INT,
                indices.as_ptr().cast::<c_void>(),
            );
        }
    }

    fn read_pixels_rgba(&mut self, x: i32, y: i32, width: i32, height: i32) -> Vec<u8> {
        let (Ok(w), Ok(h)) = (usize::try_from(width), usize::try_from(height)) else {
            return Vec::new();
        };
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let Some(byte_len) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
            return Vec::new();
        };
        let mut buf = Vec::new();
        if buf.try_reserve_exact(byte_len).is_err() {
            return Vec::new();
        }
        buf.resize(byte_len, 0_u8);
        // SAFETY: Setting pack alignment to 1 ensures `glReadPixels` writes tightly packed rows.
        unsafe {
            glPixelStorei(GL_PACK_ALIGNMENT, 1);
        }
        // SAFETY: `buf` has `width * height * 4` writable initialized bytes and `GL_PACK_ALIGNMENT`
        // is 1, so `glReadPixels` writes strictly within `buf`.
        unsafe {
            glReadPixels(
                x,
                y,
                width,
                height,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                buf.as_mut_ptr().cast::<c_void>(),
            );
        }
        buf
    }

    fn read_depth_pixel(&mut self, x: i32, y: i32) -> f32 {
        let mut depth = 1.0_f32;
        // SAFETY: `depth` is a valid writable `f32` for a 1x1 `GL_DEPTH_COMPONENT`/`GL_FLOAT`
        // `glReadPixels` query on the active OpenGL context.
        unsafe {
            glReadPixels(
                x,
                y,
                1,
                1,
                GL_DEPTH_COMPONENT,
                GL_FLOAT,
                (&raw mut depth).cast::<c_void>(),
            );
        }
        if depth.is_finite() {
            depth.clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

/// Recorded OpenGL call produced by [`MockGl`] for headless state-machine tests.
#[derive(Clone, Debug, PartialEq)]
pub enum GlCall {
    Enable(u32),
    Disable(u32),
    BlendFunc {
        src: u32,
        dst: u32,
    },
    ColorMask([bool; 4]),
    StencilFunc {
        func: u32,
        ref_val: i32,
        mask: u32,
    },
    StencilOp {
        fail: u32,
        zfail: u32,
        zpass: u32,
    },
    DepthMask(DepthWrite),
    DepthFunc(u32),
    DepthRange {
        near: f64,
        far: f64,
    },
    AlphaFunc {
        func: u32,
        ref_val: f32,
    },
    CullFace(u32),
    FrontFace(u32),
    PolygonMode {
        face: u32,
        mode: u32,
    },
    PolygonOffset {
        factor: f32,
        units: f32,
    },
    ClipPlane {
        plane_idx: u32,
        eq: [f64; 4],
    },
    Viewport {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    Scissor {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    ClearColor([f32; 4]),
    Clear(u32),
    MatrixMode(u32),
    LoadIdentity,
    LoadMatrixF([f32; 16]),
    Ortho {
        left: f64,
        right: f64,
        bottom: f64,
        top: f64,
        z_near: f64,
        z_far: f64,
    },
    ActiveTexture(u32),
    ClientActiveTexture(u32),
    BindTexture2d(u32),
    TexEnvI {
        target: u32,
        pname: u32,
        param: i32,
    },
    GenTexture(u32),
    DeleteTexture(u32),
    TexImage2dRgba {
        level: i32,
        width: i32,
        height: i32,
        rgba: Vec<u8>,
    },
    TexParameterI {
        pname: u32,
        param: i32,
    },
    PixelStoreI {
        pname: u32,
        param: i32,
    },
    Color4f([f32; 4]),
    DrawArraysStage {
        xyz: Vec<[f32; 3]>,
        uv0: Vec<[f32; 2]>,
        uv1: Option<Vec<[f32; 2]>>,
        colors: Vec<[u8; 4]>,
        indices: Vec<u32>,
    },
    ReadPixelsRgba {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    ReadDepthPixel {
        x: i32,
        y: i32,
    },
}

/// Headless mock OpenGL implementation recording every [`GlApi`] call in order.
#[derive(Clone, Debug)]
pub struct MockGl {
    calls: Vec<GlCall>,
    next_tex_id: u32,
    read_pixels_response: Vec<u8>,
    depth_pixel_response: f32,
}

impl Default for MockGl {
    fn default() -> Self {
        Self::new()
    }
}

impl MockGl {
    /// Create a fresh mock OpenGL recorder with texture IDs starting at `1`.
    pub const fn new() -> Self {
        Self {
            calls: Vec::new(),
            next_tex_id: 1,
            read_pixels_response: Vec::new(),
            depth_pixel_response: 1.0,
        }
    }

    /// Recorded GL calls in chronological order.
    pub fn calls(&self) -> &[GlCall] {
        &self.calls
    }

    /// Clear all recorded calls without resetting the texture ID counter.
    pub fn clear_calls(&mut self) {
        self.calls.clear();
    }

    /// Drain and return all recorded calls.
    pub fn take_calls(&mut self) -> Vec<GlCall> {
        std::mem::take(&mut self.calls)
    }

    /// Configure the RGBA bytes returned by subsequent [`GlApi::read_pixels_rgba`] calls.
    pub fn set_read_pixels_response(&mut self, pixels: Vec<u8>) {
        self.read_pixels_response = pixels;
    }

    /// Configure the depth sample returned by subsequent [`GlApi::read_depth_pixel`] calls.
    pub const fn set_depth_pixel_response(&mut self, depth: f32) {
        self.depth_pixel_response = depth;
    }
}

impl GlApi for MockGl {
    fn enable(&mut self, cap: u32) {
        self.calls.push(GlCall::Enable(cap));
    }

    fn disable(&mut self, cap: u32) {
        self.calls.push(GlCall::Disable(cap));
    }

    fn blend_func(&mut self, src: u32, dst: u32) {
        self.calls.push(GlCall::BlendFunc { src, dst });
    }

    fn color_mask(&mut self, rgba: [bool; 4]) {
        self.calls.push(GlCall::ColorMask(rgba));
    }

    fn stencil_func(&mut self, func: u32, ref_val: i32, mask: u32) {
        self.calls.push(GlCall::StencilFunc {
            func,
            ref_val,
            mask,
        });
    }

    fn stencil_op(&mut self, fail: u32, zfail: u32, zpass: u32) {
        self.calls.push(GlCall::StencilOp { fail, zfail, zpass });
    }

    fn depth_mask(&mut self, write: DepthWrite) {
        self.calls.push(GlCall::DepthMask(write));
    }

    fn depth_func(&mut self, func: u32) {
        self.calls.push(GlCall::DepthFunc(func));
    }

    fn depth_range(&mut self, near: f64, far: f64) {
        self.calls.push(GlCall::DepthRange { near, far });
    }

    fn alpha_func(&mut self, func: u32, ref_val: f32) {
        self.calls.push(GlCall::AlphaFunc { func, ref_val });
    }

    fn cull_face(&mut self, mode: u32) {
        self.calls.push(GlCall::CullFace(mode));
    }

    fn front_face(&mut self, mode: u32) {
        self.calls.push(GlCall::FrontFace(mode));
    }

    fn polygon_mode(&mut self, face: u32, mode: u32) {
        self.calls.push(GlCall::PolygonMode { face, mode });
    }

    fn polygon_offset(&mut self, factor: f32, units: f32) {
        self.calls.push(GlCall::PolygonOffset { factor, units });
    }

    fn clip_plane(&mut self, plane_idx: u32, eq: [f64; 4]) {
        self.calls.push(GlCall::ClipPlane { plane_idx, eq });
    }

    fn viewport(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.calls.push(GlCall::Viewport { x, y, w, h });
    }

    fn scissor(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.calls.push(GlCall::Scissor { x, y, w, h });
    }

    fn clear_color(&mut self, rgba: [f32; 4]) {
        self.calls.push(GlCall::ClearColor(rgba));
    }

    fn clear(&mut self, mask: u32) {
        self.calls.push(GlCall::Clear(mask));
    }

    fn matrix_mode(&mut self, mode: u32) {
        self.calls.push(GlCall::MatrixMode(mode));
    }

    fn load_identity(&mut self) {
        self.calls.push(GlCall::LoadIdentity);
    }

    fn load_matrix_f(&mut self, m: &[f32; 16]) {
        self.calls.push(GlCall::LoadMatrixF(*m));
    }

    fn ortho(&mut self, left: f64, right: f64, bottom: f64, top: f64, z_near: f64, z_far: f64) {
        self.calls.push(GlCall::Ortho {
            left,
            right,
            bottom,
            top,
            z_near,
            z_far,
        });
    }

    fn active_texture(&mut self, unit: u32) {
        self.calls.push(GlCall::ActiveTexture(unit));
    }

    fn client_active_texture(&mut self, unit: u32) {
        self.calls.push(GlCall::ClientActiveTexture(unit));
    }

    fn bind_texture_2d(&mut self, tex_id: u32) {
        self.calls.push(GlCall::BindTexture2d(tex_id));
    }

    fn tex_env_i(&mut self, target: u32, pname: u32, param: i32) {
        self.calls.push(GlCall::TexEnvI {
            target,
            pname,
            param,
        });
    }

    fn gen_texture(&mut self) -> u32 {
        let id = self.next_tex_id;
        self.next_tex_id = self.next_tex_id.saturating_add(1);
        self.calls.push(GlCall::GenTexture(id));
        id
    }

    fn delete_texture(&mut self, tex_id: u32) {
        self.calls.push(GlCall::DeleteTexture(tex_id));
    }

    fn tex_image_2d_rgba(&mut self, level: i32, width: i32, height: i32, rgba: &[u8]) {
        self.calls.push(GlCall::TexImage2dRgba {
            level,
            width,
            height,
            rgba: rgba.to_vec(),
        });
    }

    fn tex_parameter_i(&mut self, pname: u32, param: i32) {
        self.calls.push(GlCall::TexParameterI { pname, param });
    }

    fn pixel_store_i(&mut self, pname: u32, param: i32) {
        self.calls.push(GlCall::PixelStoreI { pname, param });
    }

    fn color4f(&mut self, rgba: [f32; 4]) {
        self.calls.push(GlCall::Color4f(rgba));
    }

    fn draw_arrays_stage(
        &mut self,
        xyz: &[[f32; 3]],
        uv0: &[[f32; 2]],
        uv1: Option<&[[f32; 2]]>,
        colors: &[[u8; 4]],
        indices: &[u32],
    ) {
        self.calls.push(GlCall::DrawArraysStage {
            xyz: xyz.to_vec(),
            uv0: uv0.to_vec(),
            uv1: uv1.map(<[[f32; 2]]>::to_vec),
            colors: colors.to_vec(),
            indices: indices.to_vec(),
        });
    }

    fn read_pixels_rgba(&mut self, x: i32, y: i32, width: i32, height: i32) -> Vec<u8> {
        self.calls.push(GlCall::ReadPixelsRgba {
            x,
            y,
            width,
            height,
        });
        if !self.read_pixels_response.is_empty() {
            return self.read_pixels_response.clone();
        }
        let (Ok(w), Ok(h)) = (usize::try_from(width), usize::try_from(height)) else {
            return Vec::new();
        };
        let Some(len) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
            return Vec::new();
        };
        let mut buf = Vec::new();
        if buf.try_reserve_exact(len).is_err() {
            return Vec::new();
        }
        buf.resize(len, 0_u8);
        buf
    }

    fn read_depth_pixel(&mut self, x: i32, y: i32) -> f32 {
        self.calls.push(GlCall::ReadDepthPixel { x, y });
        if self.depth_pixel_response.is_finite() {
            self.depth_pixel_response.clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

/// Cached unit-0 2D texturing enable state so `draw_single_stage` avoids redundant enables.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Tex2dCache {
    #[default]
    Unknown,
    Enabled,
}

/// OpenGL state tracker and backend draw executor (`glState` / `tr_backend.c`).
#[derive(Debug)]
pub struct GlStateTracker<G: GlApi> {
    gl: G,
    current_state_bits: u32,
    current_cull: Option<CullType>,
    bound_textures: [u32; 2],
    active_unit: usize,
    in_2d_mode: bool,
    current_depth_range: DepthRangeMode,
    mirror_winding: bool,
    unit0_tex_2d: Tex2dCache,
    tex_env_mode: [Option<i32>; 2],
    viewport_size: [i32; 2],
    multisample_enabled: bool,
}

impl<G: GlApi> GlStateTracker<G> {
    /// Create a state tracker wrapping `gl` without emitting immediate GL calls.
    ///
    /// Initial cached state matches `GL_SetDefaultState` (`GLS_DEPTHTEST_DISABLE |
    /// GLS_DEPTHMASK_TRUE`, no cached cull mode, textures unbound on units 0 and 1).
    pub const fn new(gl: G) -> Self {
        Self {
            gl,
            current_state_bits: INITIAL_GL_STATE_BITS,
            current_cull: None,
            bound_textures: [0, 0],
            active_unit: 0,
            in_2d_mode: false,
            current_depth_range: DepthRangeMode::Normal,
            mirror_winding: false,
            unit0_tex_2d: Tex2dCache::Unknown,
            tex_env_mode: [None, None],
            viewport_size: [0, 0],
            multisample_enabled: false,
        }
    }

    /// Borrow the underlying [`GlApi`] implementation.
    pub const fn gl(&self) -> &G {
        &self.gl
    }

    /// Mutably borrow the underlying [`GlApi`] implementation.
    pub const fn gl_mut(&mut self) -> &mut G {
        &mut self.gl
    }

    /// Consume the tracker and return the underlying [`GlApi`] implementation.
    pub fn into_inner(self) -> G {
        self.gl
    }

    /// Currently cached `GLS_*` state bitmask.
    pub const fn current_state_bits(&self) -> u32 {
        self.current_state_bits
    }

    /// Currently cached face culling mode, or `None` if invalidated.
    pub const fn current_cull(&self) -> Option<CullType> {
        self.current_cull
    }

    /// Currently bound texture IDs for texture units `[0, 1]`.
    pub const fn bound_textures(&self) -> [u32; 2] {
        self.bound_textures
    }

    /// Currently selected multitexture unit index (`0` or `1`).
    pub const fn active_texture_unit(&self) -> usize {
        self.active_unit
    }

    /// Whether the tracker is currently configured for 2D orthographic projection.
    pub const fn is_2d_mode(&self) -> bool {
        self.in_2d_mode
    }

    /// Current depth range mode (`Normal` or `DepthHack`).
    pub const fn current_depth_range(&self) -> DepthRangeMode {
        self.current_depth_range
    }

    /// Whether mirror winding inversion is currently active.
    pub const fn is_mirror_winding(&self) -> bool {
        self.mirror_winding
    }

    /// Whether hardware MSAA (`GL_MULTISAMPLE`) is enabled on this state tracker.
    pub const fn is_multisample_enabled(&self) -> bool {
        self.multisample_enabled
    }

    /// Enable or disable `GL_MULTISAMPLE` (`0x809D`) for hardware MSAA (`r_ext_multisample`).
    pub fn set_multisample(&mut self, mode: MultisampleMode) {
        self.multisample_enabled = mode.is_enabled();
        match mode {
            MultisampleMode::Enabled => self.gl.enable(GL_MULTISAMPLE),
            MultisampleMode::Disabled => self.gl.disable(GL_MULTISAMPLE),
        }
    }

    /// Push Quake III's default OpenGL state to the backend (`GL_SetDefaultState`).
    pub fn set_default_state(&mut self) {
        self.gl.cull_face(GL_FRONT);
        self.gl.color4f([1.0, 1.0, 1.0, 1.0]);

        self.gl.active_texture(1);
        self.gl.client_active_texture(1);
        self.gl.tex_env_i(
            GL_TEXTURE_ENV,
            GL_TEXTURE_ENV_MODE,
            gl_enum_i32(GL_MODULATE),
        );
        self.gl.disable(GL_TEXTURE_2D);

        self.gl.active_texture(0);
        self.gl.client_active_texture(0);
        self.gl.enable(GL_TEXTURE_2D);
        self.gl.tex_env_i(
            GL_TEXTURE_ENV,
            GL_TEXTURE_ENV_MODE,
            gl_enum_i32(GL_MODULATE),
        );

        self.gl.depth_func(GL_LEQUAL);
        self.gl.polygon_mode(GL_FRONT_AND_BACK, GL_FILL);
        self.gl.depth_mask(DepthWrite::Enabled);
        self.gl.disable(GL_DEPTH_TEST);
        self.gl.enable(GL_SCISSOR_TEST);
        self.gl.disable(GL_CULL_FACE);
        self.gl.disable(GL_BLEND);
        self.gl.disable(GL_ALPHA_TEST);
        self.gl.depth_range(0.0, 1.0);
        if self.multisample_enabled {
            self.gl.enable(GL_MULTISAMPLE);
        }

        self.current_state_bits = INITIAL_GL_STATE_BITS;
        self.current_cull = Some(CullType::TwoSided);
        self.bound_textures = [0, 0];
        self.active_unit = 0;
        self.in_2d_mode = false;
        self.current_depth_range = DepthRangeMode::Normal;
        self.mirror_winding = false;
        self.unit0_tex_2d = Tex2dCache::Enabled;
        self.tex_env_mode = [
            Some(gl_enum_i32(GL_MODULATE)),
            Some(gl_enum_i32(GL_MODULATE)),
        ];
    }

    /// Apply a `GLS_*` state bitmask, emitting GL calls only for changed bits (`GL_State`).
    pub fn set_gl_state(&mut self, state_bits: u32) {
        let diff = state_bits ^ self.current_state_bits;
        if diff == 0 {
            return;
        }

        if (diff & GLS_DEPTHFUNC_EQUAL) != 0 {
            if (state_bits & GLS_DEPTHFUNC_EQUAL) != 0 {
                self.gl.depth_func(GL_EQUAL);
            } else {
                self.gl.depth_func(GL_LEQUAL);
            }
        }

        if (diff & (GLS_SRCBLEND_BITS | GLS_DSTBLEND_BITS)) != 0 {
            if (state_bits & (GLS_SRCBLEND_BITS | GLS_DSTBLEND_BITS)) != 0 {
                let src = decode_src_blend(state_bits & GLS_SRCBLEND_BITS).unwrap_or(GL_ONE);
                let dst = decode_dst_blend(state_bits & GLS_DSTBLEND_BITS).unwrap_or(GL_ONE);
                self.gl.enable(GL_BLEND);
                self.gl.blend_func(src, dst);
            } else {
                self.gl.disable(GL_BLEND);
            }
        }

        if (diff & GLS_DEPTHMASK_TRUE) != 0 {
            let write = if (state_bits & GLS_DEPTHMASK_TRUE) != 0 {
                DepthWrite::Enabled
            } else {
                DepthWrite::Disabled
            };
            self.gl.depth_mask(write);
        }

        if (diff & GLS_POLYMODE_LINE) != 0 {
            if (state_bits & GLS_POLYMODE_LINE) != 0 {
                self.gl.polygon_mode(GL_FRONT_AND_BACK, GL_LINE);
            } else {
                self.gl.polygon_mode(GL_FRONT_AND_BACK, GL_FILL);
            }
        }

        if (diff & GLS_DEPTHTEST_DISABLE) != 0 {
            if (state_bits & GLS_DEPTHTEST_DISABLE) != 0 {
                self.gl.disable(GL_DEPTH_TEST);
            } else {
                self.gl.enable(GL_DEPTH_TEST);
            }
        }

        if (diff & GLS_ATEST_BITS) != 0 {
            match state_bits & GLS_ATEST_BITS {
                0 => self.gl.disable(GL_ALPHA_TEST),
                GLS_ATEST_GT_0 => {
                    self.gl.enable(GL_ALPHA_TEST);
                    self.gl.alpha_func(GL_GREATER, 0.0);
                }
                GLS_ATEST_LT_80 => {
                    self.gl.enable(GL_ALPHA_TEST);
                    self.gl.alpha_func(GL_LESS, 0.5);
                }
                GLS_ATEST_GE_80 => {
                    self.gl.enable(GL_ALPHA_TEST);
                    self.gl.alpha_func(GL_GEQUAL, 0.5);
                }
                _ => self.gl.disable(GL_ALPHA_TEST),
            }
        }

        self.current_state_bits = state_bits;
    }

    /// Set face culling (`GL_Cull`), automatically inverting front/back when
    /// mirror winding is active for portal/mirror views.
    pub fn set_cull(&mut self, cull: CullType) {
        if self.current_cull == Some(cull) {
            return;
        }
        self.current_cull = Some(cull);

        if cull == CullType::TwoSided {
            self.gl.disable(GL_CULL_FACE);
        } else {
            self.gl.enable(GL_CULL_FACE);
            let mut cull_front = cull == CullType::FrontSided;
            if self.mirror_winding {
                cull_front = !cull_front;
            }
            self.gl
                .cull_face(if cull_front { GL_FRONT } else { GL_BACK });
        }
    }

    /// Switch between normal and mirrored face winding for portal/mirror views.
    ///
    /// Invalidates cached face culling whenever the winding mode changes so the
    /// next [`Self::set_cull`] re-emits the inverted `glCullFace` call.
    pub const fn set_mirror_winding(&mut self, mode: WindingMode) {
        let mirrored = matches!(mode, WindingMode::Mirrored);
        if self.mirror_winding != mirrored {
            self.mirror_winding = mirrored;
            self.current_cull = None;
        }
    }

    /// Update the depth range (`[0.0, 1.0]` for `Normal`, `[0.0, 0.3]` for `DepthHack`).
    pub fn set_depth_range(&mut self, mode: DepthRangeMode) {
        if self.current_depth_range == mode {
            return;
        }
        self.current_depth_range = mode;
        match mode {
            DepthRangeMode::Normal => self.gl.depth_range(0.0, 1.0),
            DepthRangeMode::DepthHack => self.gl.depth_range(0.0, DEPTH_HACK_FAR),
        }
    }

    /// Enable or disable polygon depth offset for decal shaders.
    pub fn set_polygon_offset(&mut self, mode: PolygonOffsetMode) {
        match mode {
            PolygonOffsetMode::Disabled => self.gl.disable(GL_POLYGON_OFFSET_FILL),
            PolygonOffsetMode::Enabled { factor, units } => {
                self.gl.enable(GL_POLYGON_OFFSET_FILL);
                self.gl.polygon_offset(factor, units);
            }
        }
    }

    /// Clear framebuffer attachments, optionally updating the clear color first.
    pub fn clear_buffers(&mut self, mask: u32, clear_color: Option<[f32; 4]>) {
        if let Some(rgba) = clear_color {
            self.gl.clear_color(rgba);
        }
        self.gl.clear(mask);
    }

    /// Reset viewport and scissor to the full framebuffer `(0, 0, width, height)`,
    /// ensure color and depth writes are enabled with scissor testing disabled,
    /// and clear both color and depth buffers to `clear_color`.
    ///
    /// Restores `GL_SCISSOR_TEST` afterward with the full-viewport scissor box so
    /// subsequent 3D/2D passes inherit the `GL_SetDefaultState` contract while
    /// preventing any stale sub-viewport scissor from the previous frame (such as
    /// `banner5` or a 3D HUD icon) from clipping the frame clear.
    pub fn clear_full_viewport(&mut self, width: i32, height: i32, clear_color: [f32; 4]) {
        let w = width.max(1);
        let h = height.max(1);
        self.viewport_size = [w, h];
        self.gl.viewport(0, 0, w, h);
        self.gl.scissor(0, 0, w, h);
        self.gl.disable(GL_SCISSOR_TEST);
        self.gl.color_mask([true, true, true, true]);
        self.gl.depth_mask(DepthWrite::Enabled);
        self.gl.clear_color(clear_color);
        self.gl.clear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        self.gl.enable(GL_SCISSOR_TEST);
    }

    /// Bind `tex_id` to texture unit `unit` (`0` or `1`), skipping redundant binds (`GL_Bind`).
    pub fn bind_texture(&mut self, unit: usize, tex_id: u32) {
        if unit >= self.bound_textures.len() {
            return;
        }
        if self.bound_textures[unit] == tex_id {
            return;
        }
        self.select_texture_unit(unit);
        self.bound_textures[unit] = tex_id;
        self.gl.bind_texture_2d(tex_id);
    }

    /// Delete a texture and invalidate any cached binding that referenced it.
    pub fn delete_texture(&mut self, tex_id: u32) {
        for slot in &mut self.bound_textures {
            if *slot == tex_id {
                *slot = 0;
            }
        }
        self.gl.delete_texture(tex_id);
    }

    /// Upload an RGBA8 texture to OpenGL, generating a full mipmap chain via
    /// [`build_mip_chain`] when `mip` is [`MipmapFilter::Mipmapped`].
    ///
    /// Returns `0` if `img` has zero dimensions or insufficient pixel data.
    pub fn upload_rgba_texture(
        &mut self,
        img: &RgbaImageData,
        mip: MipmapFilter,
        wrap: TextureWrapMode,
    ) -> u32 {
        let (Ok(w_usize), Ok(h_usize)) = (usize::try_from(img.width), usize::try_from(img.height))
        else {
            return 0;
        };
        if w_usize == 0 || h_usize == 0 {
            return 0;
        }
        let Some(required_bytes) = w_usize
            .checked_mul(h_usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return 0;
        };
        if img.rgba.len() < required_bytes {
            return 0;
        }

        let tex_id = self.gl.gen_texture();
        self.select_texture_unit(0);
        self.bound_textures[0] = tex_id;
        self.gl.bind_texture_2d(tex_id);
        self.gl.pixel_store_i(GL_UNPACK_ALIGNMENT, 1);

        match mip {
            MipmapFilter::Mipmapped => {
                let chain = build_mip_chain(img);
                for (level_idx, level_img) in chain.iter().enumerate() {
                    let (Ok(level), Ok(w), Ok(h)) = (
                        i32::try_from(level_idx),
                        i32::try_from(level_img.width),
                        i32::try_from(level_img.height),
                    ) else {
                        break;
                    };
                    self.gl.tex_image_2d_rgba(level, w, h, &level_img.rgba);
                }
                #[cfg(all(target_os = "ios", target_pointer_width = "32"))]
                let min_filter = GL_LINEAR_MIPMAP_NEAREST;
                #[cfg(not(all(target_os = "ios", target_pointer_width = "32")))]
                let min_filter = GL_LINEAR_MIPMAP_LINEAR;
                self.gl
                    .tex_parameter_i(GL_TEXTURE_MIN_FILTER, gl_enum_i32(min_filter));
                self.gl
                    .tex_parameter_i(GL_TEXTURE_MAG_FILTER, gl_enum_i32(GL_LINEAR));
            }
            MipmapFilter::NoMipmap => {
                if let (Ok(w), Ok(h)) = (i32::try_from(img.width), i32::try_from(img.height)) {
                    self.gl.tex_image_2d_rgba(0, w, h, &img.rgba);
                }
                self.gl
                    .tex_parameter_i(GL_TEXTURE_MIN_FILTER, gl_enum_i32(GL_LINEAR));
                self.gl
                    .tex_parameter_i(GL_TEXTURE_MAG_FILTER, gl_enum_i32(GL_LINEAR));
            }
        }

        let wrap_param = match wrap {
            TextureWrapMode::Repeat => gl_enum_i32(GL_REPEAT),
            TextureWrapMode::ClampToEdge => gl_enum_i32(GL_CLAMP_TO_EDGE),
        };
        self.gl.tex_parameter_i(GL_TEXTURE_WRAP_S, wrap_param);
        self.gl.tex_parameter_i(GL_TEXTURE_WRAP_T, wrap_param);

        // Mirror `R_CreateImage` in `tr_image.c`: leave texture 0 unbound after upload.
        self.bound_textures[0] = 0;
        self.gl.bind_texture_2d(0);
        tex_id
    }

    /// Configure a 3D perspective view with viewport, scissor, projection/modelview
    /// matrices, default 3D state, and optional oblique portal clip plane
    /// (`SetViewportAndScissor` + `RB_BeginDrawingView`).
    pub fn set_3d_view(
        &mut self,
        viewport: [i32; 4],
        projection: &[f32; 16],
        modelview: &[f32; 16],
        clip_plane: Option<[f64; 4]>,
    ) {
        self.in_2d_mode = false;
        self.viewport_size = [viewport[2], viewport[3]];

        self.gl
            .viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
        self.gl
            .scissor(viewport[0], viewport[1], viewport[2], viewport[3]);
        self.gl.enable(GL_SCISSOR_TEST);

        self.gl.matrix_mode(GL_PROJECTION);
        self.gl.load_matrix_f(projection);
        self.gl.matrix_mode(GL_MODELVIEW);
        self.gl.load_matrix_f(modelview);

        self.set_gl_state(GLS_DEFAULT);
        self.set_depth_range(DepthRangeMode::Normal);
        self.current_cull = None;

        if let Some(eq) = clip_plane {
            self.gl.clip_plane(0, eq);
            self.gl.enable(GL_CLIP_PLANE0);
        } else {
            self.gl.disable(GL_CLIP_PLANE0);
        }
    }

    /// Configure a 2D orthographic view matching `RB_SetGL2D` (`tr_backend.c`).
    pub fn set_2d_view(&mut self, width: i32, height: i32) {
        self.in_2d_mode = true;
        self.viewport_size = [width, height];

        self.gl.viewport(0, 0, width, height);
        self.gl.scissor(0, 0, width, height);
        self.gl.matrix_mode(GL_PROJECTION);
        self.gl.load_identity();
        self.gl
            .ortho(0.0, f64::from(width), f64::from(height), 0.0, 0.0, 1.0);
        self.gl.matrix_mode(GL_MODELVIEW);
        self.gl.load_identity();

        self.set_gl_state(GLS_2D_STATE_BITS);
        self.set_cull(CullType::TwoSided);
        self.gl.disable(GL_CLIP_PLANE0);
    }

    /// Configure OpenGL bottom-up window-coordinate orthographic projection matching
    /// `RB_RenderFlares` (`tr_flares.c`) so [`crate::flares::FlareQuad`] vertices align with
    /// OpenGL viewport coordinates.
    pub fn set_flare_ortho(&mut self, viewport: [i32; 4]) {
        self.in_2d_mode = false;
        let left = f64::from(viewport[0]);
        let right = f64::from(viewport[0].saturating_add(viewport[2]));
        let bottom = f64::from(viewport[1]);
        let top = f64::from(viewport[1].saturating_add(viewport[3]));
        self.gl.matrix_mode(GL_PROJECTION);
        self.gl.load_identity();
        self.gl.ortho(left, right, bottom, top, -99999.0, 99999.0);
        self.gl.matrix_mode(GL_MODELVIEW);
        self.gl.load_identity();
        self.gl.disable(GL_CLIP_PLANE0);
    }

    /// Draw a single-texture shader stage on texture unit 0.
    #[expect(
        clippy::too_many_arguments,
        reason = "backend single-stage draw takes state bits, cull, texture ID, and vertex arrays directly"
    )]
    pub fn draw_single_stage(
        &mut self,
        state_bits: u32,
        cull: CullType,
        tex_id: u32,
        xyz: &[[f32; 3]],
        uv: &[[f32; 2]],
        colors: &[[u8; 4]],
        indices: &[u32],
    ) {
        if indices.is_empty() || xyz.is_empty() {
            return;
        }
        self.set_cull(cull);
        self.set_gl_state(state_bits);

        self.select_texture_unit(0);
        self.ensure_unit0_tex_2d();
        self.set_tex_env_mode(0, gl_enum_i32(GL_MODULATE));
        self.bind_texture(0, tex_id);

        self.gl.draw_arrays_stage(xyz, uv, None, colors, indices);
    }

    /// Draw a two-texture (base + lightmap) stage using `GL_COMBINE` `GL_MODULATE`
    /// and `GL_RGB_SCALE` (`1`, `2`, or `4`) for Quake III overbright lightmaps.
    #[expect(
        clippy::too_many_arguments,
        reason = "backend multitexture stage entry point passes state, two textures, overbright shift, and vertex arrays directly"
    )]
    pub fn draw_multitexture_stage(
        &mut self,
        state_bits: u32,
        cull: CullType,
        tex0: u32,
        tex1: u32,
        combine_overbright: u8,
        xyz: &[[f32; 3]],
        uv0: &[[f32; 2]],
        uv1: &[[f32; 2]],
        colors: &[[u8; 4]],
        indices: &[u32],
    ) {
        if indices.is_empty() || xyz.is_empty() {
            return;
        }
        self.set_cull(cull);
        self.set_gl_state(state_bits);

        // Unit 0: diffuse/base texture modulated with vertex colors.
        self.select_texture_unit(0);
        self.ensure_unit0_tex_2d();
        self.set_tex_env_mode(0, gl_enum_i32(GL_MODULATE));
        self.bind_texture(0, tex0);

        // Unit 1: lightmap combined with previous unit and scaled by 2^overbright.
        self.select_texture_unit(1);
        self.gl.enable(GL_TEXTURE_2D);
        let rgb_scale = 1_i32 << combine_overbright.min(2);
        self.gl
            .tex_env_i(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, gl_enum_i32(GL_COMBINE));
        self.gl
            .tex_env_i(GL_TEXTURE_ENV, GL_COMBINE_RGB, gl_enum_i32(GL_MODULATE));
        self.gl
            .tex_env_i(GL_TEXTURE_ENV, GL_SOURCE0_RGB, gl_enum_i32(GL_TEXTURE));
        self.gl
            .tex_env_i(GL_TEXTURE_ENV, GL_SOURCE1_RGB, gl_enum_i32(GL_PREVIOUS));
        self.gl
            .tex_env_i(GL_TEXTURE_ENV, GL_OPERAND0_RGB, gl_enum_i32(GL_SRC_COLOR));
        self.gl
            .tex_env_i(GL_TEXTURE_ENV, GL_OPERAND1_RGB, gl_enum_i32(GL_SRC_COLOR));
        self.gl.tex_env_i(GL_TEXTURE_ENV, GL_RGB_SCALE, rgb_scale);
        self.tex_env_mode[1] = Some(gl_enum_i32(GL_COMBINE));
        self.bind_texture(1, tex1);

        self.gl
            .draw_arrays_stage(xyz, uv0, Some(uv1), colors, indices);

        // Disable unit 1 texturing and return to unit 0 (`DrawMultitextured`).
        self.gl.disable(GL_TEXTURE_2D);
        self.select_texture_unit(0);
    }

    /// Draw a 2D textured quad (`RB_StretchPic`), where `rect = [x, y, w, h]`
    /// and `uv = [s1, t1, s2, t2]`.
    pub fn draw_stretch_pic_2d(
        &mut self,
        tex_id: u32,
        color: [f32; 4],
        rect: [f32; 4],
        uv: [f32; 4],
    ) {
        if !self.in_2d_mode && self.viewport_size[0] > 0 && self.viewport_size[1] > 0 {
            self.set_2d_view(self.viewport_size[0], self.viewport_size[1]);
        }

        let [x, y, w, h] = rect;
        let [s1, t1, s2, t2] = uv;
        let xyz = [
            [x, y, 0.0],
            [x + w, y, 0.0],
            [x + w, y + h, 0.0],
            [x, y + h, 0.0],
        ];
        let tex_coords = [[s1, t1], [s2, t1], [s2, t2], [s1, t2]];
        let rgba8 = [
            color_channel_to_u8(color[0]),
            color_channel_to_u8(color[1]),
            color_channel_to_u8(color[2]),
            color_channel_to_u8(color[3]),
        ];
        let colors = [rgba8; 4];
        let indices = [3_u32, 0, 2, 2, 0, 1];

        self.gl.color4f(color);
        self.draw_single_stage(
            GLS_2D_STATE_BITS,
            CullType::TwoSided,
            tex_id,
            &xyz,
            &tex_coords,
            &colors,
            &indices,
        );
    }

    /// Read back an RGBA8 rectangle from the framebuffer.
    pub fn read_pixels_rgba(&mut self, x: i32, y: i32, width: i32, height: i32) -> Vec<u8> {
        self.gl.read_pixels_rgba(x, y, width, height)
    }

    /// Read a single depth-buffer sample at OpenGL window coordinates `(x, y)` in `[0.0, 1.0]`.
    pub fn read_depth_pixel(&mut self, x: i32, y: i32) -> f32 {
        self.gl.read_depth_pixel(x, y)
    }

    fn select_texture_unit(&mut self, unit: usize) {
        if unit >= self.bound_textures.len() || self.active_unit == unit {
            return;
        }
        let Ok(unit_u32) = u32::try_from(unit) else {
            return;
        };
        self.gl.active_texture(unit_u32);
        self.gl.client_active_texture(unit_u32);
        self.active_unit = unit;
    }

    fn ensure_unit0_tex_2d(&mut self) {
        if self.unit0_tex_2d != Tex2dCache::Enabled {
            self.gl.enable(GL_TEXTURE_2D);
            self.unit0_tex_2d = Tex2dCache::Enabled;
        }
    }

    fn set_tex_env_mode(&mut self, unit: usize, mode: i32) {
        if unit >= self.tex_env_mode.len() || self.tex_env_mode[unit] == Some(mode) {
            return;
        }
        self.select_texture_unit(unit);
        self.gl.tex_env_i(GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, mode);
        self.tex_env_mode[unit] = Some(mode);
    }
}

const fn decode_src_blend(bits: u32) -> Option<u32> {
    match bits {
        GLS_SRCBLEND_ZERO => Some(GL_ZERO),
        GLS_SRCBLEND_ONE => Some(GL_ONE),
        GLS_SRCBLEND_DST_COLOR => Some(GL_DST_COLOR),
        GLS_SRCBLEND_ONE_MINUS_DST_COLOR => Some(GL_ONE_MINUS_DST_COLOR),
        GLS_SRCBLEND_SRC_ALPHA => Some(GL_SRC_ALPHA),
        GLS_SRCBLEND_ONE_MINUS_SRC_ALPHA => Some(GL_ONE_MINUS_SRC_ALPHA),
        GLS_SRCBLEND_DST_ALPHA => Some(GL_DST_ALPHA),
        GLS_SRCBLEND_ONE_MINUS_DST_ALPHA => Some(GL_ONE_MINUS_DST_ALPHA),
        GLS_SRCBLEND_ALPHA_SATURATE => Some(GL_SRC_ALPHA_SATURATE),
        _ => None,
    }
}

const fn decode_dst_blend(bits: u32) -> Option<u32> {
    match bits {
        GLS_DSTBLEND_ZERO => Some(GL_ZERO),
        GLS_DSTBLEND_ONE => Some(GL_ONE),
        GLS_DSTBLEND_SRC_COLOR => Some(GL_SRC_COLOR),
        GLS_DSTBLEND_ONE_MINUS_SRC_COLOR => Some(GL_ONE_MINUS_SRC_COLOR),
        GLS_DSTBLEND_SRC_ALPHA => Some(GL_SRC_ALPHA),
        GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA => Some(GL_ONE_MINUS_SRC_ALPHA),
        GLS_DSTBLEND_DST_ALPHA => Some(GL_DST_ALPHA),
        GLS_DSTBLEND_ONE_MINUS_DST_ALPHA => Some(GL_ONE_MINUS_DST_ALPHA),
        _ => None,
    }
}

/// Convert a normalized color channel in `[0.0, 1.0]` to `0..=255` with C truncation semantics.
fn color_channel_to_u8(channel: f32) -> u8 {
    if !channel.is_finite() || channel <= 0.0 {
        return 0;
    }
    let scaled = channel.clamp(0.0, 1.0) * 255.0;
    let mut result = 0_u8;
    let mut bit = 128_u8;
    while bit > 0 {
        let candidate = result | bit;
        if f32::from(candidate) <= scaled {
            result = candidate;
        }
        bit >>= 1;
    }
    result
}

#[cfg(test)]
mod gles_helper_tests {
    use super::*;

    #[test]
    fn f64_to_f32_gles_converts_depth_and_ortho_bounds() {
        assert!(
            (f64_to_f32_gles(0.3_f64) - 0.3_f32).abs() < 1e-6,
            "DEPTH_HACK_FAR must convert accurately to f32"
        );
        assert!(
            (f64_to_f32_gles(640.0_f64) - 640.0_f32).abs() < 1e-6,
            "ortho coordinate must convert accurately to f32"
        );
    }

    #[test]
    fn convert_indices_u16_succeeds_in_range_and_rejects_overflow() {
        assert_eq!(
            convert_indices_u16(&[0, 1, 2, u32::from(u16::MAX)]),
            Some(vec![0_u16, 1, 2, u16::MAX]),
            "indices within u16::MAX must narrow cleanly"
        );
        assert_eq!(
            convert_indices_u16(&[0, u32::from(u16::MAX) + 1]),
            None,
            "index exceeding u16::MAX must return None"
        );
    }
}
