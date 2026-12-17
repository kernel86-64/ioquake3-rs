//! SDL2 + OpenGL system FFI window layer (thin-client track).

use image::{ImageFormat, ImageReader};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt;
use std::io::Cursor;

use crate::bsp::BspMap;
use crate::collision::Collider;
use crate::console::ConsoleState;
use crate::console_font::{
    COLOR_TABLE, SMALLCHAR_HEIGHT, SMALLCHAR_WIDTH, glyph_uv, parse_colored,
};
use crate::ui_present::{quad_vertices, texture_candidates};
use ioq3_q3ui::ui_vm::{UiVmHost, UiVmRuntime};
use ioq3_qcommon::pak::{PakSet, ShaderInfo};
use ioq3_qcommon::q_math::{
    angle_vectors, cross_product, dot_product, vector_add, vector_length, vector_normalize,
    vector_scale, vector_subtract,
};
use std::collections::HashMap;

const SDL_INIT_VIDEO: u32 = 0x20;
const SDL_INIT_EVENTS: u32 = 0x4000;
const SDL_WINDOW_OPENGL: u32 = 0x2;
const SDL_WINDOW_SHOWN: u32 = 0x4;
const SDL_WINDOWPOS_CENTERED: c_int = 0x2fff_0000;
const SDL_QUIT: u32 = 0x100;
const SDL_KEYDOWN: u32 = 0x300;
const SDL_KEYUP: u32 = 0x301;
const SDL_MOUSEMOTION: u32 = 0x400;
const SDL_MOUSEBUTTONDOWN: u32 = 0x401;
const SDL_MOUSEBUTTONUP: u32 = 0x402;
const SDL_TEXTINPUT: u32 = 0x303;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_DEPTH_BUFFER_BIT: u32 = 0x0100;
const GL_DEPTH_TEST: u32 = 0x0b71;
const GL_VERTEX_ARRAY: u32 = 0x8074;
const GL_PROJECTION: u32 = 0x1701;
const GL_MODELVIEW: u32 = 0x1700;
const GL_TRIANGLES: u32 = 0x0004;
const GL_BLEND: u32 = 0x0be2;
const GL_SRC_ALPHA: u32 = 0x0302;
const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const GL_LINES: u32 = 0x0001;
const GL_UNSIGNED_INT: u32 = 0x1405;
const GL_FLOAT: u32 = 0x1406;
const GL_TEXTURE_2D: u32 = 0x0de1;
const GL_TEXTURE_COORD_ARRAY: u32 = 0x8078;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: u32 = 0x2601;
const GL_LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
const GL_REPEAT: u32 = 0x2901;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_UNPACK_ALIGNMENT: u32 = 0x0cf5;
const GL_RGB: u32 = 0x1907;
const GL_TEXTURE0: u32 = 0x84c0;
const GL_TEXTURE1: u32 = 0x84c1;
const GL_TEXTURE_ENV: u32 = 0x2300;
const GL_TEXTURE_ENV_MODE: u32 = 0x2200;
const GL_COMBINE: u32 = 0x8570;
const GL_COMBINE_RGB: u32 = 0x8571;
const GL_SOURCE0_RGB: u32 = 0x8580;
const GL_SOURCE1_RGB: u32 = 0x8581;
const GL_OPERAND0_RGB: u32 = 0x8590;
const GL_OPERAND1_RGB: u32 = 0x8591;
const GL_PACK_ALIGNMENT: u32 = 0x0d05;
const GL_TEXTURE_SOURCE: u32 = 0x1702;
const GL_PREVIOUS: u32 = 0x8578;
const GL_MODULATE: u32 = 0x2100;
const GL_SRC_COLOR: u32 = 0x0300;
const FRAME_DELAY_MS: u32 = 16;
const SDL_SCANCODE_A: usize = 4;
const SDL_SCANCODE_C: usize = 6;
const SDL_SCANCODE_D: usize = 7;
const SDL_SCANCODE_F: usize = 9;
const SDL_SCANCODE_S: usize = 22;
const SDL_SCANCODE_W: usize = 26;
const SDL_SCANCODE_SPACE: usize = 44;
const SDL_SCANCODE_LCTRL: usize = 224;
const SDL_SCANCODE_LSHIFT: usize = 225;
const PLAYER_RADIUS: f32 = 15.0;
const PLAYER_EYE_HEIGHT: f32 = 50.0;
const CROUCH_EYE_HEIGHT: f32 = 26.0;
const CROUCH_SPEED: f32 = 170.0;
const CROUCH_EYE_SPEED: f32 = 240.0;
const STEP_HEIGHT: f32 = 18.0;
const MOVE_SPEED: f32 = 320.0;
const SPRINT_SPEED: f32 = 550.0;
const GRAVITY: f32 = 800.0;
const JUMP_SPEED: f32 = 270.0;

/// Error returned by the platform window layer.
#[derive(Debug)]
pub(crate) struct PlatformError(String);

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlatformError {}

#[repr(C, align(8))]
struct SdlEvent {
    kind: u32,
    data: [u8; 60],
}

impl Default for SdlEvent {
    fn default() -> Self {
        Self {
            kind: 0,
            data: [0; 60],
        }
    }
}

impl SdlEvent {
    fn data_bytes<const N: usize>(&self, offset: usize) -> Option<[u8; N]> {
        let start = offset.checked_sub(4)?;
        let end = start.checked_add(N)?;
        let slice = self.data.get(start..end)?;
        slice.try_into().ok()
    }

    fn data_i32(&self, offset: usize) -> i32 {
        self.data_bytes::<4>(offset).map_or(0, i32::from_ne_bytes)
    }

    fn data_u8(&self, offset: usize) -> u8 {
        self.data_bytes::<1>(offset).map_or(0, |byte| byte[0])
    }

    fn data_u16(&self, offset: usize) -> u16 {
        self.data_bytes::<2>(offset).map_or(0, u16::from_ne_bytes)
    }

    fn text_bytes(&self) -> &[u8] {
        let Some(text) = self.data.get(8..40) else {
            return &[];
        };
        let len = text
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(text.len());
        text.get(..len).unwrap_or(&[])
    }
}

#[link(name = "SDL2")]
unsafe extern "C" {
    fn SDL_Init(flags: u32) -> c_int;
    fn SDL_Quit();
    fn SDL_GetError() -> *const c_char;
    fn SDL_CreateWindow(
        title: *const c_char,
        x: c_int,
        y: c_int,
        w: c_int,
        h: c_int,
        flags: u32,
    ) -> *mut c_void;
    fn SDL_DestroyWindow(window: *mut c_void);
    fn SDL_GL_CreateContext(window: *mut c_void) -> *mut c_void;
    fn SDL_GL_DeleteContext(context: *mut c_void);
    fn SDL_GL_MakeCurrent(window: *mut c_void, context: *mut c_void) -> c_int;
    fn SDL_GL_SetSwapInterval(interval: c_int) -> c_int;
    fn SDL_GL_SwapWindow(window: *mut c_void);
    fn SDL_PollEvent(event: *mut SdlEvent) -> c_int;
    fn SDL_Delay(ms: u32);
    fn SDL_GetKeyboardState(numkeys: *mut c_int) -> *const u8;
    fn SDL_SetRelativeMouseMode(enabled: c_int) -> c_int;
    fn SDL_GetRelativeMouseState(x: *mut c_int, y: *mut c_int) -> u32;
    fn SDL_GetMouseState(x: *mut c_int, y: *mut c_int) -> u32;
    fn SDL_GetTicks() -> u32;
    fn SDL_SetWindowTitle(window: *mut c_void, title: *const c_char);
    fn SDL_StartTextInput();
}

#[link(name = "GL")]
unsafe extern "C" {
    fn glClearColor(red: f32, green: f32, blue: f32, alpha: f32);
    fn glClear(mask: u32);
    fn glViewport(x: c_int, y: c_int, width: c_int, height: c_int);
    fn glEnable(cap: u32);
    fn glEnableClientState(array: u32);
    fn glClientActiveTexture(texture: u32);
    fn glActiveTexture(texture: u32);
    fn glTexEnvi(target: u32, pname: u32, param: c_int);
    fn glMatrixMode(mode: u32);
    fn glLoadIdentity();
    fn glFrustum(left: f64, right: f64, bottom: f64, top: f64, z_near: f64, z_far: f64);
    fn glLoadMatrixf(matrix: *const f32);
    fn glVertexPointer(size: c_int, type_: u32, stride: c_int, pointer: *const c_void);
    fn glTexCoordPointer(size: c_int, type_: u32, stride: c_int, pointer: *const c_void);
    fn glDrawElements(mode: u32, count: c_int, type_: u32, indices: *const c_void);
    fn glDrawArrays(mode: u32, first: c_int, count: c_int);
    fn glColor3f(red: f32, green: f32, blue: f32);
    fn glColor4f(red: f32, green: f32, blue: f32, alpha: f32);
    fn glBlendFunc(source: u32, destination: u32);
    fn glTexCoord2f(s: f32, t: f32);
    fn glVertex2f(x: f32, y: f32);
    fn glOrtho(left: f64, right: f64, bottom: f64, top: f64, near: f64, far: f64);
    fn glPixelStorei(pname: u32, param: c_int);
    fn glReadPixels(
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        format: u32,
        kind: u32,
        pixels: *mut c_void,
    );
    fn glLineWidth(width: f32);
    fn glBegin(mode: u32);
    fn glEnd();
    fn glVertex3f(x: f32, y: f32, z: f32);
    fn glDisable(cap: u32);
    fn glDisableClientState(array: u32);
    fn glGenTextures(count: c_int, textures: *mut u32);
    fn glBindTexture(target: u32, texture: u32);
    fn glTexParameteri(target: u32, pname: u32, param: c_int);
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
}

fn sdl_error(prefix: &str) -> PlatformError {
    // SAFETY: SDL_GetError returns a valid NUL-terminated static string.
    let ptr = unsafe { SDL_GetError() };
    let message = if ptr.is_null() {
        String::new()
    } else {
        // SAFETY: ptr is a valid NUL-terminated C string from SDL.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    };
    PlatformError(format!("{prefix}: {message}"))
}

struct SdlGuard;
impl Drop for SdlGuard {
    fn drop(&mut self) {
        // SAFETY: balances the successful SDL_Init call.
        unsafe { SDL_Quit() };
    }
}

struct WindowGuard(*mut c_void);
impl Drop for WindowGuard {
    fn drop(&mut self) {
        // SAFETY: pointer came from SDL_CreateWindow and is destroyed once.
        unsafe { SDL_DestroyWindow(self.0) };
    }
}

struct ContextGuard(*mut c_void);
impl Drop for ContextGuard {
    fn drop(&mut self) {
        // SAFETY: pointer came from SDL_GL_CreateContext and is deleted once.
        unsafe { SDL_GL_DeleteContext(self.0) };
    }
}

struct MouseGuard {
    enabled: bool,
}
impl Drop for MouseGuard {
    fn drop(&mut self) {
        if self.enabled {
            // SAFETY: releases relative mouse capture on exit.
            unsafe { SDL_SetRelativeMouseMode(0) };
        }
    }
}

fn key_down(keys: &[u8], scancode: usize) -> bool {
    keys.get(scancode).is_some_and(|&value| value != 0)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small mouse/timer integer values converted to float for camera math"
)]
fn int_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "SDL millisecond ticks converted to float seconds for frame timing"
)]
fn ticks_to_seconds(ms: u32) -> f32 {
    ms as f32 / 1000.0_f32
}

fn base_color() -> [f32; 3] {
    [0.08_f32, 0.10_f32, 0.14_f32]
}

fn look_at(eye: &[f32; 3], target: &[f32; 3], up: &[f32; 3]) -> [f32; 16] {
    let mut forward = vector_subtract(target, eye);
    let _ = vector_normalize(&mut forward);
    let mut side = cross_product(&forward, up);
    let _ = vector_normalize(&mut side);
    let up2 = cross_product(&side, &forward);
    [
        side[0],
        up2[0],
        -forward[0],
        0.0,
        side[1],
        up2[1],
        -forward[1],
        0.0,
        side[2],
        up2[2],
        -forward[2],
        0.0,
        -dot_product(&side, eye),
        -dot_product(&up2, eye),
        dot_product(&forward, eye),
        1.0,
    ]
}

fn checker_texture() -> Vec<u8> {
    let size = 64_usize;
    let mut out = vec![0_u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let idx = (y * size + x) * 4;
            let shade = if ((x / 8) + (y / 8)) % 2 == 0 {
                120
            } else {
                90
            };
            out[idx] = shade;
            out[idx + 1] = shade;
            out[idx + 2] = shade;
            out[idx + 3] = 255;
        }
    }
    out
}

fn decode_texture(bytes: &[u8]) -> Option<(c_int, c_int, Vec<u8>)> {
    let mut decoded = None;
    for format in [ImageFormat::Tga, ImageFormat::Jpeg, ImageFormat::Png] {
        let reader = ImageReader::with_format(Cursor::new(bytes), format);
        if let Ok(img) = reader.decode() {
            decoded = Some(img);
            break;
        }
    }
    let rgba = decoded?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let w = c_int::try_from(w).ok()?;
    let h = c_int::try_from(h).ok()?;
    Some((w, h, rgba.into_raw()))
}

fn upload_texture(width: c_int, height: c_int, format: u32, pixels: &[u8]) -> u32 {
    let mipmapped = format == GL_RGBA;
    let mut id = 0_u32;
    // SAFETY: context is current and id is a writable GLuint.
    unsafe { glGenTextures(1, &raw mut id) };
    // SAFETY: context is current; bind our new texture.
    unsafe { glBindTexture(GL_TEXTURE_2D, id) };
    // SAFETY: unpack row alignment is a plain GL state set.
    unsafe { glPixelStorei(GL_UNPACK_ALIGNMENT, 1) };
    let min_filter = if mipmapped {
        GL_LINEAR_MIPMAP_LINEAR
    } else {
        GL_LINEAR
    };
    // SAFETY: texture filtering parameters are valid GL enums.
    unsafe {
        glTexParameteri(
            GL_TEXTURE_2D,
            GL_TEXTURE_MIN_FILTER,
            c_int::try_from(min_filter).unwrap_or(0),
        );
    };
    // SAFETY: texture filtering parameters are valid GL enums.
    unsafe {
        glTexParameteri(
            GL_TEXTURE_2D,
            GL_TEXTURE_MAG_FILTER,
            c_int::try_from(GL_LINEAR).unwrap_or(0),
        );
    };
    // SAFETY: texture wrap parameters are valid GL enums.
    unsafe {
        glTexParameteri(
            GL_TEXTURE_2D,
            GL_TEXTURE_WRAP_S,
            c_int::try_from(GL_REPEAT).unwrap_or(0),
        );
    };
    // SAFETY: texture wrap parameters are valid GL enums.
    unsafe {
        glTexParameteri(
            GL_TEXTURE_2D,
            GL_TEXTURE_WRAP_T,
            c_int::try_from(GL_REPEAT).unwrap_or(0),
        );
    };
    // SAFETY: pixels holds width*height*channels valid bytes for the upload.
    unsafe {
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            c_int::try_from(format).unwrap_or(0),
            width,
            height,
            0,
            format,
            GL_UNSIGNED_BYTE,
            pixels.as_ptr().cast::<c_void>(),
        );
    }
    if mipmapped && width > 0 && height > 0 {
        let channels = 4_usize;
        let mut w = usize::try_from(width).unwrap_or(1);
        let mut h = usize::try_from(height).unwrap_or(1);
        let mut current = pixels.to_vec();
        let mut level = 1_i32;
        while w > 1 || h > 1 {
            let nw = (w / 2).max(1);
            let nh = (h / 2).max(1);
            let mut next = vec![0_u8; nw * nh * channels];
            for y in 0..nh {
                for x in 0..nw {
                    for c in 0..channels {
                        let mut sum = 0_u32;
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let sx = (x * 2 + dx).min(w - 1);
                                let sy = (y * 2 + dy).min(h - 1);
                                let idx = (sy * w + sx) * channels + c;
                                sum += u32::from(current.get(idx).copied().unwrap_or(0));
                            }
                        }
                        next[(y * nw + x) * channels + c] = u8::try_from(sum / 4).unwrap_or(0);
                    }
                }
            }
            let target_w = c_int::try_from(nw).unwrap_or(1);
            let target_h = c_int::try_from(nh).unwrap_or(1);
            // SAFETY: next holds nw*nh*RGBA bytes for this mip level.
            unsafe {
                glTexImage2D(
                    GL_TEXTURE_2D,
                    level,
                    c_int::try_from(format).unwrap_or(0),
                    target_w,
                    target_h,
                    0,
                    format,
                    GL_UNSIGNED_BYTE,
                    next.as_ptr().cast::<c_void>(),
                );
            }
            current = next;
            w = nw;
            h = nh;
            level += 1;
        }
    }
    id
}

fn move_player_axis(collider: &Collider, pos: &mut [f32; 3], delta: f32, axis: usize) {
    if delta.abs() < 1.0e-6_f32 {
        return;
    }
    let distance = delta.abs();
    let sign = if delta > 0.0_f32 { 1.0_f32 } else { -1.0_f32 };
    let mut dir = [0.0_f32; 3];
    dir[axis] = sign;
    let mut allowed = distance;
    for height in [10.0_f32, 28.0_f32, 44.0_f32] {
        let origin = [pos[0], pos[1], pos[2] + height];
        if let Some(t) = collider.ray_cast(&origin, &dir, distance + PLAYER_RADIUS) {
            let limit = (t - PLAYER_RADIUS).max(0.0_f32);
            if limit < allowed {
                allowed = limit;
            }
        }
    }
    pos[axis] += sign * allowed;
}

#[expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "one glPixelStorei + glReadPixels back-buffer read for screenshots"
)]
fn capture_screenshot(
    width: u32,
    height: u32,
    path: &std::path::Path,
) -> Result<(), PlatformError> {
    let w = i32::try_from(width).map_err(|e| PlatformError(e.to_string()))?;
    let h = i32::try_from(height).map_err(|e| PlatformError(e.to_string()))?;
    let wu = usize::try_from(width).map_err(|e| PlatformError(e.to_string()))?;
    let hu = usize::try_from(height).map_err(|e| PlatformError(e.to_string()))?;
    let mut pixels = vec![0_u8; wu.saturating_mul(hu).saturating_mul(4)];
    // SAFETY: context is current; pixels has width*height*4 writable bytes.
    unsafe {
        glPixelStorei(GL_PACK_ALIGNMENT, 1);
        glReadPixels(
            0,
            0,
            w,
            h,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            pixels.as_mut_ptr().cast(),
        );
    }
    let stride = wu * 4;
    let mut flipped = vec![0_u8; pixels.len()];
    for row in 0..hu {
        let src = &pixels[(hu - 1 - row) * stride..(hu - row) * stride];
        flipped[row * stride..(row + 1) * stride].copy_from_slice(src);
    }
    image::save_buffer_with_format(
        path,
        &flipped,
        width,
        height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| PlatformError(format!("screenshot {}: {e}", path.display())))
}

#[expect(
    clippy::fn_params_excessive_bools,
    clippy::multiple_unsafe_ops_per_block,
    reason = "immediate-mode GL overlay: crosshair, pickup bars and state restore in one pass"
)]
fn draw_crosshair(map: &BspMap, counts: [u32; 5], fire_flash: bool) {
    // SAFETY: context is current; toggle fixed-function state for a 2D overlay.
    unsafe { glDisable(GL_DEPTH_TEST) };
    // SAFETY: context is current; disable texture unit 1.
    unsafe { glActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glDisable(GL_TEXTURE_2D) };
    // SAFETY: context is current; disable texture unit 0.
    unsafe { glActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glDisable(GL_TEXTURE_2D) };
    // SAFETY: context is current.
    unsafe { glDisableClientState(GL_VERTEX_ARRAY) };
    // SAFETY: context is current.
    unsafe { glClientActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glDisableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: context is current.
    unsafe { glClientActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glDisableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: projection reset on current context.
    unsafe { glMatrixMode(GL_PROJECTION) };
    // SAFETY: projection reset on current context.
    unsafe { glLoadIdentity() };
    // SAFETY: 2D ortho volume for the crosshair.
    unsafe { glOrtho(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0) };
    // SAFETY: modelview reset on current context.
    unsafe { glMatrixMode(GL_MODELVIEW) };
    // SAFETY: modelview reset on current context.
    unsafe { glLoadIdentity() };
    // SAFETY: plain color/line state calls.
    let (cr, cg, cb) = if fire_flash {
        (1.0_f32, 0.85_f32, 0.2_f32)
    } else {
        (1.0_f32, 1.0_f32, 1.0_f32)
    };
    // SAFETY: plain color call.
    unsafe { glColor3f(cr, cg, cb) };
    // SAFETY: plain line width call.
    unsafe { glLineWidth(2.0_f32) };
    // SAFETY: immediate-mode crosshair geometry.
    unsafe {
        glBegin(GL_LINES);
        glVertex3f(-0.035_f32, 0.0_f32, 0.0_f32);
        glVertex3f(-0.012_f32, 0.0_f32, 0.0_f32);
        glVertex3f(0.012_f32, 0.0_f32, 0.0_f32);
        glVertex3f(0.035_f32, 0.0_f32, 0.0_f32);
        glVertex3f(0.0_f32, -0.055_f32, 0.0_f32);
        glVertex3f(0.0_f32, -0.018_f32, 0.0_f32);
        glVertex3f(0.0_f32, 0.018_f32, 0.0_f32);
        glVertex3f(0.0_f32, 0.055_f32, 0.0_f32);
        glEnd();
    }
    // Bottom-left pickup category bars: weapon, ammo, armor, health, misc.
    let colors = [
        [0.95_f32, 0.25_f32, 0.20_f32],
        [0.95_f32, 0.85_f32, 0.20_f32],
        [0.25_f32, 0.55_f32, 0.95_f32],
        [0.25_f32, 0.90_f32, 0.35_f32],
        [0.75_f32, 0.35_f32, 0.95_f32],
    ];
    for (idx, &count) in counts.iter().enumerate() {
        let width = 0.03_f32 + 0.03_f32 * f32::from(u8::try_from(count.min(20)).unwrap_or(0));
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "HUD row index 0..5 maps to a fixed f32 y position"
        )]
        let y = -0.90_f32 + idx as f32 * 0.055_f32;
        // SAFETY: plain color call.
        unsafe { glColor3f(colors[idx][0], colors[idx][1], colors[idx][2]) };
        // SAFETY: immediate-mode filled bar (two triangles).
        unsafe {
            glBegin(GL_TRIANGLES);
            for (tx, ty) in [
                (-0.95_f32, y),
                (-0.95_f32 + width, y),
                (-0.95_f32 + width, y + 0.025_f32),
                (-0.95_f32, y),
                (-0.95_f32 + width, y + 0.025_f32),
                (-0.95_f32, y + 0.025_f32),
            ] {
                glVertex3f(tx, ty, 0.0_f32);
            }
            glEnd();
        }
    }
    // Restore map rendering state for the next frame.
    // SAFETY: context is current.
    unsafe { glEnable(GL_DEPTH_TEST) };
    // SAFETY: context is current.
    unsafe { glClientActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_VERTEX_ARRAY) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: map positions live through the loop.
    unsafe { glVertexPointer(3, GL_FLOAT, 0, map.positions.as_ptr().cast::<c_void>()) };
    // SAFETY: map texcoords live through the loop.
    unsafe { glTexCoordPointer(2, GL_FLOAT, 0, map.texcoords.as_ptr().cast::<c_void>()) };
    // SAFETY: context is current.
    unsafe { glEnable(GL_TEXTURE_2D) };
    // SAFETY: context is current.
    unsafe { glActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glEnable(GL_TEXTURE_2D) };
    // SAFETY: context is current.
    unsafe { glClientActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: lightmap coords live through the loop.
    unsafe { glTexCoordPointer(2, GL_FLOAT, 0, map.lightcoords.as_ptr().cast::<c_void>()) };
    // SAFETY: restore base units.
    unsafe { glClientActiveTexture(GL_TEXTURE0) };
    // SAFETY: restore base units.
    unsafe { glActiveTexture(GL_TEXTURE0) };
}

type MarkerDraw = (i32, i32, [f32; 3]);
type MarkerMesh = (
    Vec<f32>,
    Vec<f32>,
    Vec<MarkerDraw>,
    Vec<([f32; 3], &'static str)>,
);

fn build_marker_mesh(map: &BspMap) -> MarkerMesh {
    const CORNERS: [[f32; 3]; 8] = [
        [-1.0, -1.0, -1.0],
        [1.0, -1.0, -1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
    ];
    const TRIS: [[usize; 3]; 12] = [
        [0, 1, 2],
        [0, 2, 3],
        [4, 6, 5],
        [4, 7, 6],
        [0, 4, 5],
        [0, 5, 1],
        [1, 5, 6],
        [1, 6, 2],
        [2, 6, 7],
        [2, 7, 3],
        [3, 7, 4],
        [3, 4, 0],
    ];
    let mut positions = Vec::new();
    let mut texcoords = Vec::new();
    let mut draws = Vec::new();
    let mut origins = Vec::new();
    for entity in &map.entities {
        let class = entity.classname.as_str();
        let (color, kind) = if class.contains("weapon") {
            ([0.95_f32, 0.25, 0.20], "weapon")
        } else if class.contains("ammo") {
            ([0.95_f32, 0.85, 0.20], "ammo")
        } else if class.contains("armor") {
            ([0.25_f32, 0.55, 0.95], "armor")
        } else if class.contains("health") {
            ([0.25_f32, 0.90, 0.35], "health")
        } else if class.contains("holdable") || class.contains("item") {
            ([0.75_f32, 0.35, 0.95], "item")
        } else {
            continue;
        };
        let start = i32::try_from(positions.len() / 3).unwrap_or(i32::MAX);
        let half = 11.0_f32;
        for tri in TRIS {
            for corner in tri {
                let c = CORNERS[corner];
                positions.extend_from_slice(&[
                    entity.origin[0] + c[0] * half,
                    entity.origin[1] + c[1] * half,
                    entity.origin[2] + c[2] * half,
                ]);
                texcoords.extend_from_slice(&[0.0, 0.0]);
            }
        }
        let count = i32::try_from(positions.len() / 3).unwrap_or(i32::MAX) - start;
        draws.push((start, count, color));
        origins.push((entity.origin, kind));
    }
    (positions, texcoords, draws, origins)
}

const KEYCATCH_UI: i32 = 0x02;
const Q3_KEY_ESCAPE: i32 = 27;
const Q3_MOUSE1: i32 = 178;

fn q3_key_from_sym(sym: i32) -> Option<i32> {
    match sym {
        8 => Some(127),
        9 | 13 | 27 => Some(sym),
        127 | 0x4000_004C => Some(140),
        0x4000_0039 => Some(129),
        0x4000_003A..=0x4000_0045 => Some(145 + (sym - 0x4000_003A)),
        0x4000_0049 => Some(139),
        0x4000_004A => Some(143),
        0x4000_004B => Some(142),
        0x4000_004D => Some(144),
        0x4000_004E => Some(141),
        0x4000_004F => Some(135),
        0x4000_0050 => Some(134),
        0x4000_0051 => Some(133),
        0x4000_0052 => Some(132),
        0x4000_0058 => Some(169),
        0x4000_00E0 | 0x4000_00E4 => Some(137),
        0x4000_00E1 | 0x4000_00E5 => Some(138),
        0x4000_00E2 | 0x4000_00E6 => Some(136),
        32..=126 => u8::try_from(sym)
            .ok()
            .map(|byte| i32::from(byte.to_ascii_lowercase())),
        _ => None,
    }
}

fn console_key_from_sym(sym: i32) -> Option<i32> {
    match sym {
        8 => Some(127),
        9 | 13 | 27 => Some(sym),
        127 | 0x4000_004C => Some(140),
        0x4000_004A => Some(143),
        0x4000_004B => Some(142),
        0x4000_004D => Some(144),
        0x4000_004E => Some(141),
        0x4000_004F => Some(135),
        0x4000_0050 => Some(134),
        0x4000_0051 => Some(133),
        0x4000_0052 => Some(132),
        0x4000_0058 => Some(169),
        _ => None,
    }
}

fn q3_mouse_key(button: u8) -> Option<i32> {
    match button {
        1 => Some(Q3_MOUSE1),
        2 => Some(180),
        3 => Some(179),
        4 => Some(181),
        5 => Some(182),
        _ => None,
    }
}

fn scale_mouse_delta(delta: i32, target: i32, actual: i32) -> i32 {
    if delta == 0 {
        return 0;
    }
    let actual = actual.max(1);
    let numerator = delta.saturating_mul(target);
    let half = actual / 2;
    let rounded = if numerator >= 0 {
        numerator.saturating_add(half) / actual
    } else {
        numerator.saturating_sub(half) / actual
    };
    if rounded == 0 {
        delta.signum()
    } else {
        rounded
    }
}

fn open_ui_runtime(paks: &PakSet, width: i32, height: i32) -> Option<UiVmRuntime<'_>> {
    let qvm = match paks.read_file("vm/ui.qvm") {
        Ok(Some(qvm)) => qvm,
        Ok(None) => {
            eprintln!("ioquake3: vm/ui.qvm not found; UI disabled");
            return None;
        }
        Err(error) => {
            eprintln!("ioquake3: vm/ui.qvm: {error}");
            return None;
        }
    };
    let mut runtime = match UiVmRuntime::new(&qvm, paks) {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("ioquake3: load vm/ui.qvm: {error}");
            return None;
        }
    };
    runtime.set_vid_size(width, height);
    runtime.set_time_ms(1000);
    match runtime.api_version() {
        Ok(version) => eprintln!("ioquake3: ui.qvm API version {version}"),
        Err(error) => {
            eprintln!("ioquake3: ui.qvm version: {error}");
            return None;
        }
    }
    if let Err(error) = runtime.init(0) {
        eprintln!("ioquake3: ui.qvm init: {error}");
        return None;
    }
    if let Err(error) = runtime.set_active_menu(1) {
        eprintln!("ioquake3: ui.qvm main menu: {error}");
        return None;
    }
    if let Err(error) = runtime.mouse_event(320, 240) {
        eprintln!("ioquake3: ui.qvm cursor center: {error}");
    }
    Some(runtime)
}

fn load_ui_shader_texture(
    name: &str,
    paks: &PakSet,
    shader_info: &HashMap<String, ShaderInfo>,
    white_texture: u32,
    fallback_id: u32,
) -> u32 {
    if name == "white" {
        return white_texture;
    }
    for candidate in texture_candidates(name, shader_info.get(name)) {
        match paks.load_texture(&candidate) {
            Ok(Some(bytes)) => {
                if let Some((w, h, rgba)) = decode_texture(&bytes) {
                    return upload_texture(w, h, GL_RGBA, &rgba);
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("ioquake3: ui texture {candidate}: {error}"),
        }
    }
    eprintln!("ioquake3: no UI texture found for shader {name:?}");
    fallback_id
}

fn ensure_ui_textures(
    runtime: &UiVmRuntime<'_>,
    paks: &PakSet,
    shader_info: &HashMap<String, ShaderInfo>,
    white_texture: u32,
    fallback_id: u32,
    cache: &mut Vec<Option<u32>>,
) {
    let handles = runtime.host.shaders.len();
    if cache.len() < handles {
        cache.resize(handles, None);
    }
    for (index, name) in runtime.host.shaders.iter().enumerate() {
        if cache.get(index).is_some_and(Option::is_none) {
            let texture =
                load_ui_shader_texture(name, paks, shader_info, white_texture, fallback_id);
            if let Some(slot) = cache.get_mut(index) {
                *slot = Some(texture);
            }
        }
    }
}

fn begin_2d_pass(width: i32, height: i32) {
    // SAFETY: context is current; fixed-function state for a 2D top-left overlay.
    unsafe { glDisable(GL_DEPTH_TEST) };
    // SAFETY: context is current; bind texture unit 1 and disable it for overlay.
    unsafe { glActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glDisable(GL_TEXTURE_2D) };
    // SAFETY: context is current; bind base texture unit.
    unsafe { glActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glEnable(GL_TEXTURE_2D) };
    // SAFETY: context is current; enable alpha blending for overlay art/text.
    unsafe { glEnable(GL_BLEND) };
    // SAFETY: context is current; standard alpha blend.
    unsafe { glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA) };
    // SAFETY: context is current; modulate texture by per-draw color.
    unsafe {
        glTexEnvi(
            GL_TEXTURE_ENV,
            GL_TEXTURE_ENV_MODE,
            c_int::try_from(GL_MODULATE).unwrap_or(0),
        );
    };
    // SAFETY: context is current; immediate mode requires client arrays disabled.
    unsafe { glClientActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glDisableClientState(GL_VERTEX_ARRAY) };
    // SAFETY: context is current.
    unsafe { glDisableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: context is current.
    unsafe { glClientActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glDisableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: context is current; projection reset on current context.
    unsafe { glMatrixMode(GL_PROJECTION) };
    // SAFETY: context is current.
    unsafe { glLoadIdentity() };
    // SAFETY: top-left origin pixel ortho volume for overlay coordinates.
    unsafe { glOrtho(0.0, f64::from(width), f64::from(height), 0.0, -1.0, 1.0) };
    // SAFETY: context is current; modelview reset.
    unsafe { glMatrixMode(GL_MODELVIEW) };
    // SAFETY: context is current.
    unsafe { glLoadIdentity() };
}

fn end_2d_pass(map: &BspMap) {
    // SAFETY: context is current; disable blending after overlay pass.
    unsafe { glDisable(GL_BLEND) };
    // SAFETY: context is current; restore opaque white for map rendering.
    unsafe { glColor4f(1.0_f32, 1.0_f32, 1.0_f32, 1.0_f32) };
    // SAFETY: context is current; restore depth testing.
    unsafe { glEnable(GL_DEPTH_TEST) };
    // SAFETY: context is current; re-enable lightmap unit 1.
    unsafe { glActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glEnable(GL_TEXTURE_2D) };
    // SAFETY: context is current; restore lightmap texcoord array.
    unsafe { glClientActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: lightcoords slice is a valid packed f32 uv array for the next frame.
    unsafe {
        glTexCoordPointer(2, GL_FLOAT, 0, map.lightcoords.as_ptr().cast::<c_void>());
    }
    // SAFETY: context is current; restore base texture unit.
    unsafe { glActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glEnable(GL_TEXTURE_2D) };
    // SAFETY: context is current; restore map client arrays for the next frame.
    unsafe { glClientActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_VERTEX_ARRAY) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: positions slice is a valid packed f32 xyz array for the next frame.
    unsafe {
        glVertexPointer(3, GL_FLOAT, 0, map.positions.as_ptr().cast::<c_void>());
    }
    // SAFETY: texcoords slice is a valid packed f32 st array for the next frame.
    unsafe {
        glTexCoordPointer(2, GL_FLOAT, 0, map.texcoords.as_ptr().cast::<c_void>());
    }
}

#[expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "background UI draw list pass: state setup, quads and restore"
)]
fn draw_ui_layer(
    runtime: &UiVmRuntime<'_>,
    textures: &[Option<u32>],
    fallback_id: u32,
    map: &BspMap,
    width: i32,
    height: i32,
) {
    if runtime.host.draws.is_empty() {
        return;
    }
    begin_2d_pass(width, height);
    for draw in &runtime.host.draws {
        let texture = draw
            .shader
            .checked_sub(1)
            .and_then(|value| usize::try_from(value).ok())
            .and_then(|index| textures.get(index).copied().flatten())
            .unwrap_or(fallback_id);
        // SAFETY: context is current and texture id was uploaded on this context.
        unsafe { glBindTexture(GL_TEXTURE_2D, texture) };
        // SAFETY: plain color call with UI draw color.
        unsafe {
            glColor4f(draw.color[0], draw.color[1], draw.color[2], draw.color[3]);
        };
        let vertices = quad_vertices(draw);
        // SAFETY: immediate-mode textured triangles; vertices are local data.
        unsafe {
            glBegin(GL_TRIANGLES);
            for vertex in &vertices {
                glTexCoord2f(vertex.u, vertex.v);
                glVertex2f(vertex.x, vertex.y);
            }
            glEnd();
        }
    }
    end_2d_pass(map);
}

#[expect(
    clippy::too_many_arguments,
    reason = "immediate-mode textured quad helper needs position, size and 4 UVs"
)]
fn draw_textured_quad(x: f32, y: f32, w: f32, h: f32, u0: f32, v0: f32, u1: f32, v1: f32) {
    let vertices = [
        (x, y, u0, v0),
        (x + w, y, u1, v0),
        (x + w, y + h, u1, v1),
        (x, y, u0, v0),
        (x + w, y + h, u1, v1),
        (x, y + h, u0, v1),
    ];
    // SAFETY: context is current; begins immediate-mode triangle batch.
    unsafe { glBegin(GL_TRIANGLES) };
    for (vx, vy, u, v) in vertices {
        // SAFETY: context is current; immediate-mode texture coordinate call.
        unsafe { glTexCoord2f(u, v) };
        // SAFETY: context is current; immediate-mode vertex call.
        unsafe { glVertex2f(vx, vy) };
    }
    // SAFETY: context is current; closes immediate-mode batch.
    unsafe { glEnd() };
}

fn draw_raw_glyphs(
    text: &[u8],
    x: f32,
    y: f32,
    char_w: f32,
    char_h: f32,
    font_texture: u32,
    color: [f32; 4],
) {
    // SAFETY: context is current; font atlas texture id uploaded on this context.
    unsafe { glBindTexture(GL_TEXTURE_2D, font_texture) };
    // SAFETY: plain color call.
    unsafe { glColor4f(color[0], color[1], color[2], color[3]) };
    let mut cursor_x = x;
    for &byte in text {
        if byte > 32 && byte != 127 {
            let (u0, v0, u1, v1) = glyph_uv(byte);
            draw_textured_quad(cursor_x, y, char_w, char_h, u0, v0, u1, v1);
        }
        cursor_x += char_w;
    }
}

fn draw_colored_glyphs(text: &[u8], x: f32, y: f32, char_w: f32, char_h: f32, font_texture: u32) {
    // SAFETY: context is current; font atlas texture id uploaded on this context.
    unsafe { glBindTexture(GL_TEXTURE_2D, font_texture) };
    let mut cursor_x = x;
    for cell in parse_colored(text) {
        if cell.ch > 32 && cell.ch != 127 {
            let color = COLOR_TABLE[usize::from(cell.color & 7)];
            // SAFETY: plain color call for current glyph.
            unsafe { glColor4f(color[0], color[1], color[2], color[3]) };
            let (u0, v0, u1, v1) = glyph_uv(cell.ch);
            draw_textured_quad(cursor_x, y, char_w, char_h, u0, v0, u1, v1);
        }
        cursor_x += char_w;
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "screen extent and positive scale are small non-negative values"
)]
fn console_columns(width: i32, scale: f32) -> usize {
    let char_w = f64::from(SMALLCHAR_WIDTH * scale.clamp(1.0, 4.0));
    let cols = (f64::from(width) / char_w).floor() as i64;
    usize::try_from(cols.saturating_sub(2).max(20)).unwrap_or(80)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "screen fraction 0..1 times positive pixel extent fits i32"
)]
fn frac_to_px(frac: f32, extent: i32) -> i32 {
    (frac * int_to_f32(extent)) as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "row capacity from non-negative pixel height and positive cell height"
)]
fn row_capacity(height_px: f32, char_h: f32) -> usize {
    if height_px <= 0.0 || char_h <= 0.0 {
        return 0;
    }
    let rows = (height_px / char_h).floor() as i64;
    usize::try_from(rows.max(0)).unwrap_or(0)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small console/glyph counts converted to f32 coordinates"
)]
fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[expect(
    clippy::fn_params_excessive_bools,
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "console overlay renderer needs console state, textures, target size and map for state restore"
)]
fn draw_console_layer(
    console: &ConsoleState,
    console_texture: u32,
    font_texture: u32,
    white_texture: u32,
    map: &BspMap,
    width: i32,
    height: i32,
    now_ms: u32,
    show_notify: bool,
) {
    let scale = console.cvar_float("con_scale").clamp(1.0, 4.0);
    let char_w = SMALLCHAR_WIDTH * scale;
    let char_h = SMALLCHAR_HEIGHT * scale;
    let width_f = int_to_f32(width);
    let frac = console.display_frac();
    if frac > 0.0 {
        let lines_px = frac_to_px(frac, height);
        if lines_px > 0 {
            let lines_f = int_to_f32(lines_px);
            begin_2d_pass(width, height);
            // SAFETY: context is current; console texture id uploaded on this context.
            unsafe { glBindTexture(GL_TEXTURE_2D, console_texture) };
            // SAFETY: plain color call with slight translucency.
            unsafe { glColor4f(1.0_f32, 1.0_f32, 1.0_f32, 0.94_f32) };
            draw_textured_quad(0.0, 0.0, width_f, lines_f, 0.0, 0.0, 1.0, 1.0);
            // SAFETY: context is current.
            unsafe { glBindTexture(GL_TEXTURE_2D, white_texture) };
            // SAFETY: red separator line under console.
            unsafe { glColor4f(1.0_f32, 0.0_f32, 0.0_f32, 1.0_f32) };
            draw_textured_quad(
                0.0,
                (lines_f - 2.0).max(0.0),
                width_f,
                2.0,
                0.0,
                0.0,
                0.0,
                0.0,
            );
            let input_y = lines_f - 2.0 * char_h;
            let scroll = console.scroll();
            if scroll > 0 {
                draw_raw_glyphs(
                    b"^^^^",
                    char_w,
                    input_y - char_h,
                    char_w,
                    char_h,
                    font_texture,
                    [1.0, 0.0, 0.0, 1.0],
                );
            }
            let text_bottom = if scroll > 0 {
                input_y - char_h
            } else {
                input_y
            };
            let rows = row_capacity(text_bottom, char_h);
            let visible = console.visible_lines(rows);
            let count = usize_to_f32(visible.len());
            for (index, line) in visible.iter().enumerate() {
                let y = text_bottom - (count - usize_to_f32(index)) * char_h;
                draw_colored_glyphs(line, char_w, y, char_w, char_h, font_texture);
            }
            draw_raw_glyphs(
                b"]",
                char_w,
                input_y,
                char_w,
                char_h,
                font_texture,
                [1.0, 1.0, 1.0, 1.0],
            );
            draw_raw_glyphs(
                console.input(),
                2.0 * char_w,
                input_y,
                char_w,
                char_h,
                font_texture,
                [1.0, 1.0, 1.0, 1.0],
            );
            if (now_ms / 400).is_multiple_of(2) {
                let cursor_x = 2.0 * char_w + usize_to_f32(console.cursor()) * char_w;
                // SAFETY: context is current.
                unsafe { glBindTexture(GL_TEXTURE_2D, white_texture) };
                // SAFETY: plain color call for cursor block.
                unsafe { glColor4f(1.0_f32, 1.0_f32, 1.0_f32, 0.85_f32) };
                draw_textured_quad(cursor_x, input_y, 2.0, char_h, 0.0, 0.0, 0.0, 0.0);
            }
            let version = b"Q3 1.32b";
            let version_x = width_f - (usize_to_f32(version.len()) + 1.0) * char_w;
            draw_raw_glyphs(
                version,
                version_x,
                lines_f - char_h,
                char_w,
                char_h,
                font_texture,
                [1.0, 0.0, 0.0, 1.0],
            );
            end_2d_pass(map);
            return;
        }
    }
    if !console.is_open() && show_notify {
        let notify = console.notify_lines(now_ms, 8);
        if !notify.is_empty() {
            let rows = notify.len();
            begin_2d_pass(width, height);
            // SAFETY: context is current.
            unsafe { glBindTexture(GL_TEXTURE_2D, white_texture) };
            // SAFETY: plain color call for translucent toast background.
            unsafe { glColor4f(0.0_f32, 0.0_f32, 0.0_f32, 0.35_f32) };
            draw_textured_quad(
                0.0,
                0.0,
                width_f,
                usize_to_f32(rows) * char_h + 8.0,
                0.0,
                0.0,
                0.0,
                0.0,
            );
            for (index, line) in notify.iter().enumerate() {
                draw_colored_glyphs(
                    line,
                    char_w,
                    4.0 + usize_to_f32(index) * char_h,
                    char_w,
                    char_h,
                    font_texture,
                );
            }
            end_2d_pass(map);
        }
    }
}

fn sync_host_cvars_to_console(host: &UiVmHost, console: &mut ConsoleState) {
    for (name, value) in &host.cvars {
        console.set_cvar_external(name, &value.string);
    }
}

fn sync_console_cvars_to_host(console: &ConsoleState, host: &mut UiVmHost) {
    for name in console.cvar_names() {
        let value = console.cvar_string(&name);
        host.set_cvar_from_string(&name, &value);
    }
}

/// Open a window with an OpenGL context and render the parsed BSP map.
///
/// # Errors
///
/// Returns [`PlatformError`] when SDL cannot initialize, create the window or
/// context, or make the context current.
#[expect(
    clippy::fn_params_excessive_bools,
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "single thin-client render loop kept together while the real renderer is being ported"
)]
pub(crate) fn run_window(
    width: u32,
    height: u32,
    frames: Option<u32>,
    map: &BspMap,
    paks: &PakSet,
    start_pos: Option<[f32; 3]>,
    start_yaw: Option<f32>,
    fov: f32,
    sensitivity: f32,
    noclip: bool,
    screenshot: Option<&std::path::Path>,
    console_open: bool,
    console_cmd: Option<&str>,
) -> Result<(), PlatformError> {
    let width_i32 = c_int::try_from(width).unwrap_or(1280);
    let height_i32 = c_int::try_from(height).unwrap_or(720);
    let title = CString::new("ioquake3 (Rust port)").map_err(|e| PlatformError(e.to_string()))?;

    // SAFETY: SDL_Init takes a bitmask of subsystem flags.
    if unsafe { SDL_Init(SDL_INIT_VIDEO | SDL_INIT_EVENTS) } != 0 {
        return Err(sdl_error("SDL_Init"));
    }
    let _sdl = SdlGuard;

    // SAFETY: title is a valid CString and dimensions are valid ints.
    let window_ptr = unsafe {
        SDL_CreateWindow(
            title.as_ptr(),
            SDL_WINDOWPOS_CENTERED,
            SDL_WINDOWPOS_CENTERED,
            width_i32,
            height_i32,
            SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN,
        )
    };
    if window_ptr.is_null() {
        return Err(sdl_error("SDL_CreateWindow"));
    }
    let _window = WindowGuard(window_ptr);

    // SAFETY: window_ptr is a live SDL window.
    let context_ptr = unsafe { SDL_GL_CreateContext(window_ptr) };
    if context_ptr.is_null() {
        return Err(sdl_error("SDL_GL_CreateContext"));
    }
    let _context = ContextGuard(context_ptr);

    // SAFETY: both pointers are live SDL objects.
    if unsafe { SDL_GL_MakeCurrent(window_ptr, context_ptr) } != 0 {
        return Err(sdl_error("SDL_GL_MakeCurrent"));
    }
    // SAFETY: context is current; best-effort vsync request.
    let _ = unsafe { SDL_GL_SetSwapInterval(1) };
    // SAFETY: context is current and dimensions are valid.
    unsafe { glViewport(0, 0, width_i32, height_i32) };
    // SAFETY: SDL text input enables SDL_TEXTINPUT events for console typing.
    unsafe { SDL_StartTextInput() };

    let shader_info = paks
        .shader_info()
        .map_err(|error| PlatformError(format!("shader scripts: {error}")))?;
    let fallback_data = checker_texture();
    let fallback_id = upload_texture(64, 64, GL_RGBA, &fallback_data);
    let mut texture_ids: Vec<Option<u32>> = Vec::with_capacity(map.shaders.len());
    for shader in &map.shaders {
        let info = shader_info.get(shader);
        if info.is_some_and(|info| info.nodraw) || shader == "noshader" {
            texture_ids.push(None);
            continue;
        }
        let mut id = fallback_id;
        let mut loaded = false;
        match paks.load_texture(shader) {
            Ok(Some(bytes)) => {
                if let Some((w, h, rgba)) = decode_texture(&bytes) {
                    id = upload_texture(w, h, GL_RGBA, &rgba);
                    loaded = true;
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("ioquake3: texture {shader}: {error}"),
        }
        if !loaded && let Some(info) = info {
            let candidates = [info.editor_image.as_deref(), info.map_image.as_deref()];
            for candidate in candidates.into_iter().flatten() {
                match paks.load_texture(candidate) {
                    Ok(Some(bytes)) => {
                        if let Some((w, h, rgba)) = decode_texture(&bytes) {
                            id = upload_texture(w, h, GL_RGBA, &rgba);
                            loaded = true;
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("ioquake3: texture {candidate}: {error}"),
                }
            }
            if !loaded {
                eprintln!("ioquake3: no shader image found for {shader}");
            }
        }
        texture_ids.push(Some(id));
    }

    let white_lightmap = [255_u8, 255, 255];
    let fallback_lm = upload_texture(1, 1, GL_RGB, &white_lightmap);
    let lm_chunk = 128_usize * 128 * 3;
    let mut lightmap_ids = Vec::with_capacity(map.lightmaps.len() / lm_chunk);
    for chunk in map.lightmaps.chunks_exact(lm_chunk) {
        lightmap_ids.push(upload_texture(128, 128, GL_RGB, chunk));
    }
    let white_pixel = [255_u8, 255, 255, 255];
    let white_texture = upload_texture(1, 1, GL_RGBA, &white_pixel);
    let mut ui_runtime = open_ui_runtime(paks, width_i32, height_i32);
    let mut ui_textures: Vec<Option<u32>> = Vec::new();
    let mut console = ConsoleState::new();
    let console_texture =
        load_ui_shader_texture("console", paks, &shader_info, white_texture, fallback_id);
    let console_font_texture = load_ui_shader_texture(
        "gfx/2d/bigchars",
        paks,
        &shader_info,
        white_texture,
        fallback_id,
    );
    console.set_columns(console_columns(width_i32, console.cvar_float("con_scale")));
    console.print(&format!(
        "ioquake3 (Rust port) - map loaded: {} vertices, {} surfaces, {} entities\n",
        map.vertex_count,
        map.surfaces.len(),
        map.entities.len()
    ));
    console.print(
        "Press ~ or ` to open the console. Commands: echo, set, toggle, print, cvarlist, cmdlist, quit\n",
    );
    if let Some(runtime) = ui_runtime.as_mut() {
        sync_host_cvars_to_console(&runtime.host, &mut console);
        for line in runtime.host.prints.drain(..) {
            console.print(&line);
        }
        for command in runtime.host.commands.drain(..) {
            console.exec_ui_command(&command);
        }
        sync_console_cvars_to_host(&console, &mut runtime.host);
    }
    if console_open {
        console.open();
    }
    if let Some(command) = console_cmd {
        console.exec_ui_command(command);
        if let Some(runtime) = ui_runtime.as_mut() {
            sync_console_cvars_to_host(&console, &mut runtime.host);
        }
    }
    if console.take_quit() {
        return Ok(());
    }
    let (marker_positions, marker_texcoords, marker_draws, marker_origins) = build_marker_mesh(map);
    let mut collected = vec![false; marker_origins.len()];
    let mut fire_flash = 0_u32;
    let mut score = 0_u32;
    let mut weapon_count = 0_u32;
    let mut ammo_count = 0_u32;
    let mut armor_count = 0_u32;
    let mut health_count = 0_u32;
    let mut item_count = 0_u32;

    // Set up client vertex/texture-coordinate arrays for both texture units.
    // SAFETY: context is current; map positions are live for the whole loop.
    unsafe { glEnable(GL_DEPTH_TEST) };
    // SAFETY: context is current; bind base texture unit.
    unsafe { glActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current; enable 2D texturing on unit 0.
    unsafe { glEnable(GL_TEXTURE_2D) };
    // SAFETY: context is current; select client unit 0 for texcoords.
    unsafe { glClientActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_VERTEX_ARRAY) };
    // SAFETY: context is current.
    unsafe { glEnableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: positions slice is a valid packed f32 xyz array for the loop.
    unsafe {
        glVertexPointer(3, GL_FLOAT, 0, map.positions.as_ptr().cast::<c_void>());
    }
    // SAFETY: texcoords slice is a valid packed f32 st array for the loop.
    unsafe {
        glTexCoordPointer(2, GL_FLOAT, 0, map.texcoords.as_ptr().cast::<c_void>());
    }
    // Configure lightmap unit 1: modulate previous (base texture) by lightmap.
    // SAFETY: context is current; bind lightmap texture unit.
    unsafe { glActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current; enable 2D texturing on unit 1.
    unsafe { glEnable(GL_TEXTURE_2D) };
    // SAFETY: context is current; set combine env mode.
    unsafe {
        glTexEnvi(
            GL_TEXTURE_ENV,
            GL_TEXTURE_ENV_MODE,
            c_int::try_from(GL_COMBINE).unwrap_or(0),
        );
    };
    // SAFETY: context is current; set combine op.
    unsafe {
        glTexEnvi(
            GL_TEXTURE_ENV,
            GL_COMBINE_RGB,
            c_int::try_from(GL_MODULATE).unwrap_or(0),
        );
    };
    // SAFETY: context is current; set combine sources.
    unsafe {
        glTexEnvi(
            GL_TEXTURE_ENV,
            GL_SOURCE0_RGB,
            c_int::try_from(GL_TEXTURE_SOURCE).unwrap_or(0),
        );
    };
    // SAFETY: context is current; set combine sources.
    unsafe {
        glTexEnvi(
            GL_TEXTURE_ENV,
            GL_SOURCE1_RGB,
            c_int::try_from(GL_PREVIOUS).unwrap_or(0),
        );
    };
    // SAFETY: context is current; set source operands.
    unsafe {
        glTexEnvi(
            GL_TEXTURE_ENV,
            GL_OPERAND0_RGB,
            c_int::try_from(GL_SRC_COLOR).unwrap_or(0),
        );
    };
    // SAFETY: context is current; set source operands.
    unsafe {
        glTexEnvi(
            GL_TEXTURE_ENV,
            GL_OPERAND1_RGB,
            c_int::try_from(GL_SRC_COLOR).unwrap_or(0),
        );
    };
    // SAFETY: context is current; select client unit 1 for lightmap texcoords.
    unsafe { glClientActiveTexture(GL_TEXTURE1) };
    // SAFETY: context is current; enable texture coord array on unit 1.
    unsafe { glEnableClientState(GL_TEXTURE_COORD_ARRAY) };
    // SAFETY: lightcoords slice is a valid packed f32 uv array for the loop.
    unsafe {
        glTexCoordPointer(2, GL_FLOAT, 0, map.lightcoords.as_ptr().cast::<c_void>());
    }
    // SAFETY: restore active/client units to base texture for drawing.
    unsafe { glActiveTexture(GL_TEXTURE0) };
    // SAFETY: context is current.
    unsafe { glClientActiveTexture(GL_TEXTURE0) };
    // SAFETY: plain opaque white color modulation.
    unsafe { glColor3f(1.0_f32, 1.0_f32, 1.0_f32) };

    let aspect = f64::from(width.max(1)) / f64::from(height.max(1));
    let tan_half_fov = f64::from((fov.to_radians() * 0.5_f32).tan());
    let map_radius = f64::from(map.radius);
    let collider = Collider::from_map(map);
    eprintln!(
        "ioquake3: collision mesh {} triangles",
        collider.triangle_count()
    );

    let spawn_feet = map.spawn.map_or(
        [
            map.center[0] - map.radius * 1.2_f32,
            map.center[1],
            map.center[2] + map.radius * 0.4_f32,
        ],
        |spawn| [spawn.origin[0], spawn.origin[1], spawn.origin[2] - 24.0_f32],
    );
    let mut player = start_pos.unwrap_or(spawn_feet);
    let mut eye_height = PLAYER_EYE_HEIGHT;
    let mut vel_z = 0.0_f32;
    let mut on_ground = false;
    let mut yaw = start_yaw.unwrap_or_else(|| map.spawn.map_or(0.0_f32, |spawn| spawn.yaw));
    let mut pitch = 0.0_f32;
    let mut mouse = MouseGuard { enabled: false };
    if frames.is_none() {
        // SAFETY: SDL relative mouse mode toggle, valid before event loop.
        if unsafe { SDL_SetRelativeMouseMode(1) } == 0 {
            mouse.enabled = true;
        } else {
            eprintln!("ioquake3: relative mouse mode unavailable; keyboard-only controls");
        }
    }
    let mut prev_ticks = 0_u32;

    let mut event = SdlEvent::default();
    let mut frame = 0_u32;
    let mut fps = 60.0_f32;
    let mut ui_fullscreen = false;
    let mut swallow_text_input = false;
    loop {
        // SAFETY: event is a valid writable SDL_Event-sized buffer.
        while unsafe { SDL_PollEvent(&raw mut event) } != 0 {
            if event.kind == SDL_QUIT {
                return Ok(());
            }
            match event.kind {
                SDL_KEYDOWN | SDL_KEYUP => {
                    let down = event.kind == SDL_KEYDOWN;
                    let scancode = event.data_i32(16);
                    let sym = event.data_i32(20);
                    let mods = event.data_u16(24);
                    let shift = mods & 0x0003 != 0;
                    let ctrl = mods & 0x00C0 != 0;
                    if down && (sym == 96 || sym == 126 || scancode == 53 || (sym == 27 && shift)) {
                        console.toggle();
                        swallow_text_input = true;
                        continue;
                    }
                    if console.is_open() {
                        if down && sym == 27 {
                            console.close();
                            continue;
                        }
                        if down && let Some(key) = console_key_from_sym(sym) {
                            console.handle_key(key, ctrl, shift);
                        }
                        continue;
                    }
                    let Some(runtime) = ui_runtime.as_mut() else {
                        continue;
                    };
                    let ui_catcher = runtime.host.catcher & KEYCATCH_UI != 0;
                    if let Some(key) = q3_key_from_sym(sym) {
                        if ui_catcher {
                            if let Err(error) = runtime.key_event(key, i32::from(down)) {
                                eprintln!("ioquake3: UI key event: {error}");
                            }
                        } else if down
                            && key == Q3_KEY_ESCAPE
                            && let Err(error) = runtime.set_active_menu(2)
                        {
                            eprintln!("ioquake3: UI in-game menu: {error}");
                        }
                    }
                }
                SDL_TEXTINPUT => {
                    let text = event.text_bytes();
                    if swallow_text_input {
                        swallow_text_input = false;
                        if text == b"`" || text == b"~" {
                            continue;
                        }
                    }
                    if console.is_open() {
                        for &byte in text {
                            if (32..=126).contains(&byte) {
                                console.handle_char(char::from(byte));
                            }
                        }
                    }
                }
                SDL_MOUSEMOTION => {
                    if console.is_open() {
                        continue;
                    }
                    let Some(runtime) = ui_runtime.as_mut() else {
                        continue;
                    };
                    if runtime.host.catcher & KEYCATCH_UI == 0 {
                        continue;
                    }
                    let dx = scale_mouse_delta(event.data_i32(28), 640, width_i32);
                    let dy = scale_mouse_delta(event.data_i32(32), 480, height_i32);
                    if (dx != 0 || dy != 0)
                        && let Err(error) = runtime.mouse_event(dx, dy)
                    {
                        eprintln!("ioquake3: UI mouse event: {error}");
                    }
                }
                SDL_MOUSEBUTTONDOWN | SDL_MOUSEBUTTONUP => {
                    if console.is_open() {
                        continue;
                    }
                    let Some(runtime) = ui_runtime.as_mut() else {
                        continue;
                    };
                    if runtime.host.catcher & KEYCATCH_UI == 0 {
                        continue;
                    }
                    let down = event.kind == SDL_MOUSEBUTTONDOWN;
                    if let Some(key) = q3_mouse_key(event.data_u8(16))
                        && let Err(error) = runtime.key_event(key, i32::from(down))
                    {
                        eprintln!("ioquake3: UI mouse key: {error}");
                    }
                }
                _ => {}
            }
        }

        // SAFETY: SDL_GetTicks is a pure timer query after SDL_Init.
        let now = unsafe { SDL_GetTicks() };
        let dt = if prev_ticks == 0 {
            0.016_f32
        } else {
            ticks_to_seconds(now.wrapping_sub(prev_ticks)).min(0.1_f32)
        };
        prev_ticks = now;
        console.update(now, dt * 1000.0_f32);
        let console_scale = console.cvar_float("con_scale").clamp(1.0, 4.0);
        let columns = console_columns(width_i32, console_scale);
        if console.columns() != columns {
            console.set_columns(columns);
        }
        let now_i32 = i32::try_from(now & 0x7fff_ffff).unwrap_or(0);
        let mut refresh_error = None;
        if let Some(runtime) = ui_runtime.as_mut() {
            sync_console_cvars_to_host(&console, &mut runtime.host);
            runtime.set_time_ms(now_i32);
            match runtime.refresh(now_i32) {
                Ok(_) => {
                    ui_fullscreen = runtime.is_fullscreen().is_ok_and(|value| value != 0);
                    sync_host_cvars_to_console(&runtime.host, &mut console);
                    for line in runtime.host.prints.drain(..) {
                        console.print(&line);
                    }
                    for command in runtime.host.commands.drain(..) {
                        console.exec_ui_command(&command);
                    }
                    sync_console_cvars_to_host(&console, &mut runtime.host);
                }
                Err(error) => {
                    refresh_error = Some(error);
                }
            }
        }
        if let Some(error) = refresh_error {
            eprintln!("ioquake3: UI refresh: {error}");
            ui_runtime = None;
            ui_fullscreen = false;
        }
        if console.should_quit() {
            return Ok(());
        }
        if dt > 0.0_f32 {
            fps = fps * 0.9_f32 + (1.0_f32 / dt) * 0.1_f32;
        }
        for (i, (origin, kind)) in marker_origins.iter().enumerate() {
            if !collected[i] {
                let dx = player[0] - origin[0];
                let dy = player[1] - origin[1];
                let dz = (player[2] + 24.0_f32) - origin[2];
                if dx * dx + dy * dy + dz * dz < 40.0_f32 * 40.0_f32 {
                    collected[i] = true;
                    score = score.saturating_add(1);
                    match *kind {
                        "weapon" => weapon_count = weapon_count.saturating_add(1),
                        "ammo" => ammo_count = ammo_count.saturating_add(1),
                        "armor" => armor_count = armor_count.saturating_add(1),
                        "health" => health_count = health_count.saturating_add(1),
                        _ => item_count = item_count.saturating_add(1),
                    }
                }
            }
        }
        if frame.is_multiple_of(15) {
            let title = CString::new(format!(
                "ioquake3 (Rust port) - {:.0} {:.0} {:.0} - {:.0} fps - items {score} (w{weapon_count} a{ammo_count} r{armor_count} h{health_count} i{item_count})",
                player[0], player[1], player[2], fps
            ))
            .unwrap_or_default();
            // SAFETY: window_ptr live; title NUL-terminated for the call.
            unsafe { SDL_SetWindowTitle(window_ptr, title.as_ptr()) };
        }

        let mut numkeys = 0_i32;
        // SAFETY: SDL returns a static keyboard-state array of numkeys bytes.
        let keys_ptr = unsafe { SDL_GetKeyboardState(&raw mut numkeys) };
        let keys: &[u8] = if keys_ptr.is_null() {
            &[]
        } else {
            // SAFETY: pointer is valid for numkeys bytes while SDL is initialized.
            unsafe { std::slice::from_raw_parts(keys_ptr, usize::try_from(numkeys).unwrap_or(512)) }
        };
        let console_open = console.is_open();
        let game_key = |scancode: usize| !console_open && key_down(keys, scancode);
        if mouse.enabled && !console_open {
            let mut dx = 0_i32;
            let mut dy = 0_i32;
            // SAFETY: both pointers are valid writable ints.
            let _ = unsafe { SDL_GetRelativeMouseState(&raw mut dx, &raw mut dy) };
            let look = 0.12_f32 * sensitivity;
            yaw -= int_to_f32(dx) * look;
            pitch = (pitch + int_to_f32(dy) * look).clamp(-89.0_f32, 89.0_f32);
        }
        let (forward_h, right_h, _) = angle_vectors(&[0.0_f32, yaw, 0.0_f32]);
        let mut wish = [0.0_f32; 3];
        let mut mouse_x = 0_i32;
        let mut mouse_y = 0_i32;
        // SAFETY: pointers are valid writable ints while SDL is initialized.
        let mouse_buttons = unsafe { SDL_GetMouseState(&raw mut mouse_x, &raw mut mouse_y) };
        let firing = game_key(SDL_SCANCODE_F) || (!console_open && mouse_buttons & 1 != 0);
        if firing {
            let (aim, _, _) = angle_vectors(&[pitch, yaw, 0.0_f32]);
            let eye = [player[0], player[1], player[2] + 26.0_f32];
            let mut best: Option<(usize, f32)> = None;
            for (i, (origin, _)) in marker_origins.iter().enumerate() {
                if collected[i] {
                    continue;
                }
                let delta = [origin[0] - eye[0], origin[1] - eye[1], origin[2] - eye[2]];
                let dist = vector_length(&delta);
                if dist <= 1.0_f32 || dist > 4000.0_f32 {
                    continue;
                }
                let mut dir = delta;
                let _ = vector_normalize(&mut dir);
                let align = dot_product(&aim, &dir);
                if align > 0.995_f32 && best.is_none_or(|(_, d)| dist < d) {
                    best = Some((i, dist));
                }
            }
            if let Some((i, _)) = best {
                collected[i] = true;
                score = score.saturating_add(1);
                match marker_origins[i].1 {
                    "weapon" => weapon_count = weapon_count.saturating_add(1),
                    "ammo" => ammo_count = ammo_count.saturating_add(1),
                    "armor" => armor_count = armor_count.saturating_add(1),
                    "health" => health_count = health_count.saturating_add(1),
                    _ => item_count = item_count.saturating_add(1),
                }
            }
        }
        if firing {
            fire_flash = 4;
        } else {
            fire_flash = fire_flash.saturating_sub(1);
        }
        let crouching = game_key(SDL_SCANCODE_LCTRL) || game_key(SDL_SCANCODE_C);
        let target_eye = if crouching {
            CROUCH_EYE_HEIGHT
        } else {
            PLAYER_EYE_HEIGHT
        };
        let eye_step = CROUCH_EYE_SPEED * dt;
        eye_height += (target_eye - eye_height).clamp(-eye_step, eye_step);
        if noclip {
            let (fly_forward, fly_right, _) = angle_vectors(&[pitch, yaw, 0.0_f32]);
            let mut fly = [0.0_f32; 3];
            if game_key(SDL_SCANCODE_W) {
                fly = vector_add(&fly, &fly_forward);
            }
            if game_key(SDL_SCANCODE_S) {
                fly = vector_subtract(&fly, &fly_forward);
            }
            if game_key(SDL_SCANCODE_D) {
                fly = vector_add(&fly, &fly_right);
            }
            if game_key(SDL_SCANCODE_A) {
                fly = vector_subtract(&fly, &fly_right);
            }
            if game_key(SDL_SCANCODE_SPACE) {
                fly[2] += 1.0_f32;
            }
            if game_key(SDL_SCANCODE_LCTRL) || game_key(SDL_SCANCODE_C) {
                fly[2] -= 1.0_f32;
            }
            if vector_length(&fly) > 0.0_f32 {
                let _ = vector_normalize(&mut fly);
                let speed = if game_key(SDL_SCANCODE_LSHIFT) {
                    SPRINT_SPEED
                } else {
                    MOVE_SPEED
                };
                fly = vector_scale(&fly, speed * dt);
            }
            player[0] += fly[0];
            player[1] += fly[1];
            player[2] += fly[2];
            vel_z = 0.0_f32;
            on_ground = false;
        } else {
            if game_key(SDL_SCANCODE_W) {
                wish = vector_add(&wish, &forward_h);
            }
            if game_key(SDL_SCANCODE_S) {
                wish = vector_subtract(&wish, &forward_h);
            }
            if game_key(SDL_SCANCODE_D) {
                wish = vector_add(&wish, &right_h);
            }
            if game_key(SDL_SCANCODE_A) {
                wish = vector_subtract(&wish, &right_h);
            }
            if vector_length(&wish) > 0.0_f32 {
                let _ = vector_normalize(&mut wish);
                let speed = if crouching {
                    CROUCH_SPEED
                } else if game_key(SDL_SCANCODE_LSHIFT) {
                    SPRINT_SPEED
                } else {
                    MOVE_SPEED
                };
                wish = vector_scale(&wish, speed);
            }
            let dx = wish[0] * dt;
            let dy = wish[1] * dt;
            move_player_axis(&collider, &mut player, dx, 0);
            move_player_axis(&collider, &mut player, dy, 1);

            if game_key(SDL_SCANCODE_SPACE) && on_ground {
                vel_z = JUMP_SPEED;
            }
            let old_z = player[2];
            let floor =
                collider.floor_height(player[0], player[1], old_z + STEP_HEIGHT, 6000.0_f32);
            if let Some(floor_z) = floor
                && vel_z <= 0.0_f32
                && floor_z >= old_z - 0.01_f32
                && floor_z <= old_z + STEP_HEIGHT
            {
                player[2] = floor_z;
                vel_z = 0.0_f32;
                on_ground = true;
            } else {
                on_ground = false;
                vel_z = (vel_z - GRAVITY * dt).max(-2000.0_f32);
                player[2] += vel_z * dt;
                if let Some(floor_z) = floor
                    && player[2] <= floor_z
                {
                    player[2] = floor_z;
                    vel_z = 0.0_f32;
                    on_ground = true;
                }
            }
        }
        if player[2] < map.center[2] - map.radius * 2.0_f32 {
            if let Some(pos) = start_pos {
                player = pos;
            } else if let Some(spawn) = map.spawn {
                player = [spawn.origin[0], spawn.origin[1], spawn.origin[2] - 24.0_f32];
            } else {
                player = spawn_feet;
            }
            vel_z = 0.0_f32;
            on_ground = false;
        }

        let eye = [player[0], player[1], player[2] + eye_height];
        let (forward, _right, _up) = angle_vectors(&[pitch, yaw, 0.0_f32]);

        let clear = if ui_fullscreen {
            [0.0_f32, 0.0_f32, 0.0_f32]
        } else {
            base_color()
        };
        // SAFETY: context is current; plain GL state calls.
        unsafe {
            glClearColor(clear[0], clear[1], clear[2], 1.0_f32);
        }
        // SAFETY: context is current; clears color+depth buffers.
        unsafe { glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT) };

        // SAFETY: projection matrix setup on current context.
        unsafe { glMatrixMode(GL_PROJECTION) };
        // SAFETY: projection matrix setup on current context.
        unsafe { glLoadIdentity() };
        // SAFETY: valid frustum dimensions on current context.
        unsafe {
            glFrustum(
                -tan_half_fov * aspect,
                tan_half_fov * aspect,
                -tan_half_fov,
                tan_half_fov,
                1.0,
                map_radius * 12.0,
            );
        }
        // SAFETY: modelview matrix setup on current context.
        unsafe { glMatrixMode(GL_MODELVIEW) };
        let target = vector_add(&eye, &forward);
        let view = look_at(&eye, &target, &[0.0_f32, 0.0_f32, 1.0_f32]);
        // SAFETY: view is a valid column-major 4x4 matrix.
        unsafe { glLoadMatrixf(view.as_ptr()) };

        if !ui_fullscreen {
            for surface in &map.surfaces {
                let Some(texture) = texture_ids.get(surface.shader).copied().flatten() else {
                    continue;
                };
                let lightmap = surface
                    .lightmap
                    .and_then(|index| lightmap_ids.get(index).copied())
                    .unwrap_or(fallback_lm);
                // SAFETY: context is current; texture id belongs to our GL texture.
                unsafe { glActiveTexture(GL_TEXTURE0) };
                // SAFETY: context is current; bind base texture on unit 0.
                unsafe { glBindTexture(GL_TEXTURE_2D, texture) };
                // SAFETY: context is current; select lightmap unit.
                unsafe { glActiveTexture(GL_TEXTURE1) };
                // SAFETY: context is current; bind lightmap texture on unit 1.
                unsafe { glBindTexture(GL_TEXTURE_2D, lightmap) };
                let count = c_int::try_from(surface.num_indexes).unwrap_or(c_int::MAX);
                // SAFETY: parse validated first_index + num_indexes <= indices.len()
                // and all indices < vertex_count; positions stay live in the loop.
                let ptr = unsafe { map.indices.as_ptr().add(surface.first_index) }.cast::<c_void>();
                // SAFETY: indices and vertex/texture-coord arrays are valid for this draw call.
                unsafe { glDrawElements(GL_TRIANGLES, count, GL_UNSIGNED_INT, ptr) };
            }
        }

        if !ui_fullscreen && !marker_positions.is_empty() {
            // SAFETY: marker buffers live through the loop; restore map pointers after.
            unsafe { glVertexPointer(3, GL_FLOAT, 0, marker_positions.as_ptr().cast::<c_void>()) };
            // SAFETY: marker texcoords match marker vertices.
            unsafe {
                glTexCoordPointer(2, GL_FLOAT, 0, marker_texcoords.as_ptr().cast::<c_void>());
            };
            // SAFETY: context is current; bind white base texture.
            unsafe { glActiveTexture(GL_TEXTURE0) };
            // SAFETY: context is current; bind white texture on unit 0.
            unsafe { glBindTexture(GL_TEXTURE_2D, white_texture) };
            // SAFETY: context is current; bind white fallback lightmap on unit 1.
            unsafe { glActiveTexture(GL_TEXTURE1) };
            // SAFETY: context is current; bind fallback lightmap.
            unsafe { glBindTexture(GL_TEXTURE_2D, fallback_lm) };
            for (i, &(start, count, color)) in marker_draws.iter().enumerate() {
                if collected.get(i).copied().unwrap_or(false) {
                    continue;
                }
                // SAFETY: context is current; plain color call.
                unsafe { glColor3f(color[0], color[1], color[2]) };
                // SAFETY: marker positions contain start+count vertices.
                unsafe { glDrawArrays(GL_TRIANGLES, start, count) };
            }
            // SAFETY: plain white modulation for map.
            unsafe { glColor3f(1.0_f32, 1.0_f32, 1.0_f32) };
            // SAFETY: restore map vertex pointer for next frame.
            unsafe { glVertexPointer(3, GL_FLOAT, 0, map.positions.as_ptr().cast::<c_void>()) };
            // SAFETY: restore map texcoords.
            unsafe { glTexCoordPointer(2, GL_FLOAT, 0, map.texcoords.as_ptr().cast::<c_void>()) };
        }
        if !ui_fullscreen {
            draw_crosshair(
                map,
                [
                    weapon_count,
                    ammo_count,
                    armor_count,
                    health_count,
                    item_count,
                ],
                fire_flash > 0,
            );
        }
        if let Some(runtime) = ui_runtime.as_ref() {
            ensure_ui_textures(
                runtime,
                paks,
                &shader_info,
                white_texture,
                fallback_id,
                &mut ui_textures,
            );
            draw_ui_layer(
                runtime,
                &ui_textures,
                fallback_id,
                map,
                width_i32,
                height_i32,
            );
        }
        draw_console_layer(
            &console,
            console_texture,
            console_font_texture,
            white_texture,
            map,
            width_i32,
            height_i32,
            now,
            !ui_fullscreen,
        );
        if let Some(path) = screenshot
            && frame + 1 == frames.unwrap_or(1)
        {
            capture_screenshot(width, height, path)?;
        }
        // SAFETY: window_ptr is live and owns the current GL context.
        unsafe { SDL_GL_SwapWindow(window_ptr) };

        frame = frame.saturating_add(1);
        if let Some(limit) = frames
            && frame >= limit
        {
            return Ok(());
        }
        // SAFETY: SDL_Delay accepts milliseconds.
        unsafe { SDL_Delay(FRAME_DELAY_MS) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_sdl_keys_to_q3_keycodes() {
        assert_eq!(q3_key_from_sym(27), Some(27));
        assert_eq!(q3_key_from_sym(i32::from(b'A')), Some(i32::from(b'a')));
        assert_eq!(q3_key_from_sym(0x4000_0052), Some(132));
        assert_eq!(q3_key_from_sym(0x4000_0051), Some(133));
        assert_eq!(q3_key_from_sym(0x4000_003A), Some(145));
        assert_eq!(q3_key_from_sym(0x4000_0058), Some(169));
        assert_eq!(q3_key_from_sym(0x4000_00E1), Some(138));
        assert_eq!(q3_key_from_sym(0x7fff_ffff), None);
    }

    #[test]
    fn maps_sdl_backspace_delete_and_console_keys() {
        assert_eq!(q3_key_from_sym(8), Some(127));
        assert_eq!(q3_key_from_sym(127), Some(140));
        assert_eq!(console_key_from_sym(8), Some(127));
        assert_eq!(console_key_from_sym(127), Some(140));
        assert_eq!(console_key_from_sym(0x4000_004C), Some(140));
        assert_eq!(console_key_from_sym(0x4000_0052), Some(132));
        assert_eq!(console_key_from_sym(0x4000_0058), Some(169));
        assert_eq!(console_key_from_sym(96), None);
        assert_eq!(console_columns(1280, 1.0), 158);
        assert_eq!(console_columns(640, 4.0), 20);
    }

    #[test]
    fn sdl_event_accessors_match_sdl2_layout() {
        let mut event = SdlEvent::default();
        event.data[16..20].copy_from_slice(&0x4000_0052_i32.to_ne_bytes());
        event.data[20..22].copy_from_slice(&0x0003_u16.to_ne_bytes());
        event.data[8..14].copy_from_slice(b"hello\0");
        assert_eq!(event.data_i32(20), 0x4000_0052);
        assert_eq!(event.data_u16(24), 0x0003);
        assert_eq!(event.text_bytes(), b"hello");
        assert_eq!(event.data_u8(12), b'h');
        assert_eq!(event.data_u8(17), 0);
    }

    #[test]
    fn maps_sdl_mouse_buttons() {
        assert_eq!(q3_mouse_key(1), Some(178));
        assert_eq!(q3_mouse_key(2), Some(180));
        assert_eq!(q3_mouse_key(3), Some(179));
        assert_eq!(q3_mouse_key(4), Some(181));
        assert_eq!(q3_mouse_key(5), Some(182));
        assert_eq!(q3_mouse_key(9), None);
    }

    #[test]
    fn scales_mouse_delta_to_virtual_screen() {
        assert_eq!(scale_mouse_delta(0, 640, 1280), 0);
        assert_eq!(scale_mouse_delta(10, 640, 1280), 5);
        assert_eq!(scale_mouse_delta(-10, 640, 1280), -5);
        assert_eq!(scale_mouse_delta(1, 640, 1920), 1);
        assert_eq!(scale_mouse_delta(-1, 480, 1440), -1);
        assert_eq!(scale_mouse_delta(48, 480, 720), 32);
    }
}
