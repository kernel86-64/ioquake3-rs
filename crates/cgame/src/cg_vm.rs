//! Client-game (`cgame`) QVM runtime and syscall host bridge (`code/client/cl_cgame.c`).

use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::entity_state::{EntityState, Trajectory};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::vm::{Vm, VmError};
use ioq3_renderer::types::{
    EntityLight, GlConfig, MAX_MAP_AREA_BYTES, MAX_RENDER_STRING_LENGTH, MAX_RENDER_STRINGS,
    MarkFragment, Orientation, PolyVert, QHandle, RefDef, RefEntity, RefEntityType, StereoFrame,
};

use crate::cg_public::{
    CgameExport, CgameGameState, CgameImport, CgameSnapshot, MAX_CONFIGSTRINGS,
    MAX_ENTITIES_IN_SNAPSHOT, MAX_GAMESTATE_CHARS,
};

/// Whether `CG_DRAW_ACTIVE_FRAME` is running during demo playback.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum DemoPlaybackMode {
    #[default]
    Normal = 0,
    DemoPlayback = 1,
}

impl DemoPlaybackMode {
    /// Convert to the QVM `qboolean` integer representation.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Normal => 0,
            Self::DemoPlayback => 1,
        }
    }
}

/// Collision shape selector for `CM_TempBoxModel` / `CM_BoxTrace` / `CM_TransformedBoxTrace`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TraceShape {
    #[default]
    Box,
    Capsule,
}

/// Mirrored `vmCvar_t` state exchanged across `CG_CVAR_REGISTER` / `CG_CVAR_UPDATE`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VmCvarState {
    pub handle: i32,
    pub modification_count: i32,
    pub value: f32,
    pub integer: i32,
    pub string: String,
}

/// Calendar time structure (`qtime_t`) for `CG_REAL_TIME`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QTime {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
}

/// Token returned by `CG_PC_READ_TOKEN` (`pc_token_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PcToken {
    pub token_type: i32,
    pub subtype: i32,
    pub intvalue: i32,
    pub floatvalue: f32,
    pub string: String,
}

/// Host interface implemented by the client engine to service `cgame` QVM syscalls.
pub trait CgameVmHost {
    fn print(&mut self, text: &str);
    fn error(&mut self, text: &str);
    fn milliseconds(&self) -> i32;
    fn real_time(&self) -> QTime {
        QTime::default()
    }
    fn memory_remaining(&self) -> i32 {
        1024 * 1024
    }
    fn update_screen(&mut self) {}

    // Cvars
    fn cvar_register(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState;
    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState>;
    fn cvar_set(&mut self, name: &str, value: &str);
    fn cvar_variable_string(&self, name: &str) -> String;

    // Commands and arguments
    fn argc(&self) -> i32;
    fn argv(&self, index: i32) -> String;
    fn args(&self) -> String {
        String::new()
    }
    fn send_console_command(&mut self, text: &str);
    fn add_command(&mut self, cmd_name: &str);
    fn remove_command(&mut self, _cmd_name: &str) {}
    fn send_client_command(&mut self, text: &str);

    // Filesystem
    fn fs_fopen_file(&mut self, path: &str, mode: i32) -> (i32, i32);
    fn fs_read(&mut self, handle: i32, len: usize) -> Vec<u8>;
    fn fs_write(&mut self, _handle: i32, _data: &[u8]) -> i32 {
        0
    }
    fn fs_fclose_file(&mut self, handle: i32);
    fn fs_seek(&mut self, _handle: i32, _offset: i32, _origin: i32) -> i32 {
        0
    }

    // Collision model (ClipMap)
    fn cm_load_map(&mut self, _name: &str) {}
    fn cm_num_inline_models(&self) -> i32 {
        0
    }
    fn cm_inline_model(&self, _index: i32) -> i32 {
        0
    }
    fn cm_temp_box_model(&mut self, _mins: [f32; 3], _maxs: [f32; 3], _shape: TraceShape) -> i32 {
        0
    }
    fn cm_point_contents(&self, _point: [f32; 3], _model: i32) -> i32 {
        0
    }
    fn cm_transformed_point_contents(
        &self,
        _point: [f32; 3],
        _model: i32,
        _origin: [f32; 3],
        _angles: [f32; 3],
    ) -> i32 {
        0
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors CM_BoxTrace 8-argument C signature"
    )]
    fn cm_box_trace(
        &self,
        _start: [f32; 3],
        end: [f32; 3],
        _mins: [f32; 3],
        _maxs: [f32; 3],
        _model: i32,
        _brushmask: i32,
        _shape: TraceShape,
    ) -> (TraceResult, i32) {
        (
            TraceResult {
                endpos: end,
                ..TraceResult::default()
            },
            1023,
        )
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors CM_TransformedBoxTrace 10-argument C signature"
    )]
    fn cm_transformed_box_trace(
        &self,
        _start: [f32; 3],
        end: [f32; 3],
        _mins: [f32; 3],
        _maxs: [f32; 3],
        _model: i32,
        _brushmask: i32,
        _origin: [f32; 3],
        _angles: [f32; 3],
        _shape: TraceShape,
    ) -> (TraceResult, i32) {
        (
            TraceResult {
                endpos: end,
                ..TraceResult::default()
            },
            1023,
        )
    }
    fn cm_mark_fragments(
        &self,
        _points: &[[f32; 3]],
        _projection: [f32; 3],
        _max_points: usize,
        _max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
        (Vec::new(), Vec::new())
    }

    // Sound stubs
    fn s_start_sound(
        &mut self,
        _origin: Option<[f32; 3]>,
        _entity_num: i32,
        _ent_channel: i32,
        _sfx: i32,
    ) {
    }
    fn s_start_local_sound(&mut self, _sfx: i32, _channel_num: i32) {}
    fn s_clear_looping_sounds(&mut self, _kill_all: i32) {}
    fn s_add_looping_sound(
        &mut self,
        _entity_num: i32,
        _origin: [f32; 3],
        _velocity: [f32; 3],
        _sfx: i32,
    ) {
    }
    fn s_add_real_looping_sound(
        &mut self,
        _entity_num: i32,
        _origin: [f32; 3],
        _velocity: [f32; 3],
        _sfx: i32,
    ) {
    }
    fn s_stop_looping_sound(&mut self, _entity_num: i32) {}
    fn s_update_entity_position(&mut self, _entity_num: i32, _origin: [f32; 3]) {}
    fn s_respatialize(
        &mut self,
        _entity_num: i32,
        _origin: [f32; 3],
        _axis: [[f32; 3]; 3],
        _inwater: i32,
    ) {
    }
    fn s_register_sound(&mut self, _sample: &str, _compressed: i32) -> i32 {
        0
    }
    fn s_start_background_track(&mut self, _intro: &str, _loop_track: &str) {}
    fn s_stop_background_track(&mut self) {}

    // Renderer (RefExport)
    fn r_load_world_map(&mut self, _mapname: &str) {}
    fn r_register_model(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn r_register_skin(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn r_register_shader(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn r_register_shader_no_mip(&mut self, _name: &str) -> QHandle {
        QHandle::INVALID
    }
    fn r_register_font(&mut self, _font_name: &str, _point_size: i32) {}
    fn r_clear_scene(&mut self) {}
    fn r_add_ref_entity_to_scene(&mut self, _entity: &RefEntity) {}
    fn r_add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert], _num_polys: i32) {}
    fn r_light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
        None
    }
    fn r_add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn r_add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn r_render_scene(&mut self, _refdef: &RefDef) {}
    fn r_set_color(&mut self, _rgba: Option<[f32; 4]>) {}
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors refexport_t::DrawStretchPic 9-parameter signature"
    )]
    fn r_draw_stretch_pic(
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
    fn r_model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }
    fn r_lerp_tag(
        &self,
        _model: QHandle,
        _start_frame: i32,
        _end_frame: i32,
        _frac: f32,
        _tag_name: &str,
    ) -> Option<Orientation> {
        None
    }
    fn r_remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}
    fn r_in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        true
    }
    fn get_entity_token(&mut self) -> Option<String> {
        None
    }

    // Client game state, snapshots, and usercmds
    fn get_glconfig(&self) -> GlConfig;
    fn get_game_state(&self) -> CgameGameState;
    fn get_current_snapshot_number(&self) -> (i32, i32);
    fn get_snapshot(&self, snapshot_number: i32) -> Option<CgameSnapshot>;
    fn get_server_command(&mut self, server_command_number: i32) -> bool;
    fn get_current_cmd_number(&self) -> i32;
    fn get_user_cmd(&self, cmd_number: i32) -> Option<UserCmd>;
    fn set_user_cmd_value(&mut self, user_cmd_value: i32, sensitivity_scale: f32);

    // Keys
    fn key_is_down(&self, _key: i32) -> bool {
        false
    }
    fn key_get_catcher(&self) -> i32 {
        0
    }
    fn key_set_catcher(&mut self, _catcher: i32) {}
    fn key_get_key(&self, _binding: &str) -> i32 {
        -1
    }

    // Botlib PC & cinematics (stubs)
    fn pc_add_global_define(&mut self, _define: &str) -> i32 {
        0
    }
    fn pc_load_source(&mut self, _filename: &str) -> i32 {
        0
    }
    fn pc_free_source(&mut self, _handle: i32) -> i32 {
        0
    }
    fn pc_read_token(&mut self, _handle: i32) -> Option<PcToken> {
        None
    }
    fn pc_source_file_and_line(&self, _handle: i32) -> Option<(String, i32)> {
        None
    }
    fn cin_play_cinematic(
        &mut self,
        _arg: &str,
        _x: i32,
        _y: i32,
        _w: i32,
        _h: i32,
        _bits: i32,
    ) -> i32 {
        -1
    }
    fn cin_stop_cinematic(&mut self, _handle: i32) -> i32 {
        0
    }
    fn cin_run_cinematic(&mut self, _handle: i32) -> i32 {
        0
    }
    fn cin_draw_cinematic(&mut self, _handle: i32) {}
    fn cin_set_extents(&mut self, _handle: i32, _x: i32, _y: i32, _w: i32, _h: i32) {}
}

/// Owns the `cgame` QVM interpreter and dispatches `CG_*` syscalls to a [`CgameVmHost`].
#[derive(Debug)]
pub struct CgameVmRuntime {
    vm: Vm,
}

impl CgameVmRuntime {
    /// Load a `cgame` QVM image (`vm/cgame.qvm`) into the interpreter.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] if the QVM header or bytecode is invalid.
    pub fn from_qvm_bytes(bytes: &[u8]) -> Result<Self, VmError> {
        let vm = Vm::from_qvm(bytes)?;
        Ok(Self { vm })
    }

    /// Borrow the underlying QVM interpreter.
    #[must_use]
    pub fn vm(&self) -> &Vm {
        &self.vm
    }

    /// Mutably borrow the underlying QVM interpreter.
    pub fn vm_mut(&mut self) -> &mut Vm {
        &mut self.vm
    }

    /// Invoke a `cgame` QVM export (`vmMain(command, args...)`).
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn call(
        &mut self,
        host: &mut dyn CgameVmHost,
        command: CgameExport,
        args: &[i32; 12],
    ) -> Result<i32, VmError> {
        let mask = self.vm.data_mask;
        self.vm.call_mem(command.to_i32(), args, |parms, image| {
            dispatch_syscall(host, parms, image, mask)
        })
    }

    /// `CG_INIT(serverMessageNum, serverCommandSequence, clientNum)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn init(
        &mut self,
        host: &mut dyn CgameVmHost,
        server_msg_seq: i32,
        server_cmd_seq: i32,
        client_num: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = server_msg_seq;
        args[1] = server_cmd_seq;
        args[2] = client_num;
        self.call(host, CgameExport::CgInit, &args)
    }

    /// `CG_SHUTDOWN()`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn shutdown(&mut self, host: &mut dyn CgameVmHost) -> Result<i32, VmError> {
        self.call(host, CgameExport::CgShutdown, &[0; 12])
    }

    /// `CG_CONSOLE_COMMAND()`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn console_command(&mut self, host: &mut dyn CgameVmHost) -> Result<i32, VmError> {
        self.call(host, CgameExport::CgConsoleCommand, &[0; 12])
    }

    /// `CG_DRAW_ACTIVE_FRAME(serverTime, stereoView, demoPlayback)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn draw_active_frame(
        &mut self,
        host: &mut dyn CgameVmHost,
        server_time: i32,
        stereo: StereoFrame,
        demo_playback: DemoPlaybackMode,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = server_time;
        args[1] = stereo_to_i32(stereo);
        args[2] = demo_playback.to_i32();
        self.call(host, CgameExport::CgDrawActiveFrame, &args)
    }

    /// `CG_CROSSHAIR_PLAYER()`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn crosshair_player(&mut self, host: &mut dyn CgameVmHost) -> Result<i32, VmError> {
        self.call(host, CgameExport::CgCrosshairPlayer, &[0; 12])
    }

    /// `CG_LAST_ATTACKER()`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn last_attacker(&mut self, host: &mut dyn CgameVmHost) -> Result<i32, VmError> {
        self.call(host, CgameExport::CgLastAttacker, &[0; 12])
    }

    /// `CG_KEY_EVENT(key, down)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn key_event(
        &mut self,
        host: &mut dyn CgameVmHost,
        key: i32,
        down: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = key;
        args[1] = down;
        self.call(host, CgameExport::CgKeyEvent, &args)
    }

    /// `CG_MOUSE_EVENT(dx, dy)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn mouse_event(
        &mut self,
        host: &mut dyn CgameVmHost,
        dx: i32,
        dy: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = dx;
        args[1] = dy;
        self.call(host, CgameExport::CgMouseEvent, &args)
    }

    /// `CG_EVENT_HANDLING(type)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn event_handling(
        &mut self,
        host: &mut dyn CgameVmHost,
        event_type: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = event_type;
        self.call(host, CgameExport::CgEventHandling, &args)
    }
}

const fn stereo_to_i32(stereo: StereoFrame) -> i32 {
    match stereo {
        StereoFrame::Center => 0,
        StereoFrame::Left => 1,
        StereoFrame::Right => 2,
    }
}

fn bits_f32(v: i32) -> f32 {
    f32::from_ne_bytes(v.to_ne_bytes())
}

fn f32_bits(v: f32) -> i32 {
    i32::from_ne_bytes(v.to_ne_bytes())
}

fn masked(ptr: i32, mask: u32) -> usize {
    let raw = u32::from_ne_bytes(ptr.to_ne_bytes()) & mask;
    usize::try_from(raw).unwrap_or(0)
}

fn read_i32(image: &[u8], offset: usize) -> Option<i32> {
    let bytes = image.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_f32(image: &[u8], offset: usize) -> Option<f32> {
    let bytes = image.get(offset..offset.checked_add(4)?)?;
    Some(f32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_vec3(image: &[u8], ptr: i32, mask: u32) -> Option<[f32; 3]> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    Some([
        read_f32(image, base)?,
        read_f32(image, base + 4)?,
        read_f32(image, base + 8)?,
    ])
}

fn read_axis(image: &[u8], ptr: i32, mask: u32) -> Option<[[f32; 3]; 3]> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    let mut axis = [[0.0_f32; 3]; 3];
    for (row_idx, row) in axis.iter_mut().enumerate() {
        for (col_idx, slot) in row.iter_mut().enumerate() {
            let off = base + (row_idx * 3 + col_idx) * 4;
            *slot = read_f32(image, off)?;
        }
    }
    Some(axis)
}

fn read_cstr(image: &[u8], ptr: i32, mask: u32) -> String {
    if ptr == 0 {
        return String::new();
    }
    let start = masked(ptr, mask);
    let mut out = Vec::new();
    if let Some(bytes) = image.get(start..) {
        for &byte in bytes {
            if byte == 0 {
                break;
            }
            out.push(byte);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_cstr_at(image: &[u8], offset: usize, max_len: usize) -> String {
    let mut out = Vec::new();
    if let Some(bytes) = image.get(offset..offset.saturating_add(max_len)) {
        for &byte in bytes {
            if byte == 0 {
                break;
            }
            out.push(byte);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn write_bytes(image: &mut [u8], ptr: i32, mask: u32, data: &[u8]) {
    if ptr == 0 {
        return;
    }
    let start = masked(ptr, mask);
    let Some(slice) = image.get_mut(start..) else {
        return;
    };
    let n = data.len().min(slice.len());
    slice[..n].copy_from_slice(&data[..n]);
}

fn write_i32_at(image: &mut [u8], offset: usize, value: i32) {
    if let Some(dst) = image.get_mut(offset..offset.saturating_add(4)) {
        dst.copy_from_slice(&value.to_ne_bytes());
    }
}

fn write_f32_at(image: &mut [u8], offset: usize, value: f32) {
    if let Some(dst) = image.get_mut(offset..offset.saturating_add(4)) {
        dst.copy_from_slice(&value.to_ne_bytes());
    }
}

fn write_i32(image: &mut [u8], ptr: i32, mask: u32, value: i32) {
    write_bytes(image, ptr, mask, &value.to_ne_bytes());
}

fn write_str(image: &mut [u8], ptr: i32, mask: u32, cap: i32, text: &str) {
    let cap = usize::try_from(cap.max(0)).unwrap_or(0);
    if cap == 0 {
        return;
    }
    let mut bytes = text.as_bytes().to_vec();
    bytes.truncate(cap - 1);
    bytes.push(0);
    write_bytes(image, ptr, mask, &bytes);
}

fn write_str_at(image: &mut [u8], offset: usize, cap: usize, text: &str) {
    if cap == 0 {
        return;
    }
    let Some(dst) = image.get_mut(offset..offset.saturating_add(cap)) else {
        return;
    };
    dst.fill(0);
    let n = text.len().min(cap - 1);
    dst[..n].copy_from_slice(&text.as_bytes()[..n]);
}

fn write_vec3_at(image: &mut [u8], offset: usize, vec: [f32; 3]) {
    write_f32_at(image, offset, vec[0]);
    write_f32_at(image, offset + 4, vec[1]);
    write_f32_at(image, offset + 8, vec[2]);
}

fn write_vmcvar(image: &mut [u8], ptr: i32, mask: u32, cvar: &VmCvarState) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(slice) = image.get_mut(base..base.saturating_add(272)) else {
        return;
    };
    slice.fill(0);
    write_i32_at(image, base, cvar.handle);
    write_i32_at(image, base + 4, cvar.modification_count);
    write_f32_at(image, base + 8, cvar.value);
    write_i32_at(image, base + 12, cvar.integer);
    write_str_at(image, base + 16, 256, &cvar.string);
}

fn write_glconfig(image: &mut [u8], ptr: i32, mask: u32, cfg: &GlConfig) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(slice) = image.get_mut(base..base.saturating_add(11_332)) else {
        return;
    };
    slice.fill(0);
    write_str_at(image, base, 1024, &cfg.renderer_string);
    write_str_at(image, base + 1024, 1024, &cfg.vendor_string);
    write_str_at(image, base + 2048, 1024, &cfg.version_string);
    write_i32_at(image, base + 11_264, cfg.max_texture_size);
    write_i32_at(image, base + 11_268, cfg.num_texture_units);
    write_i32_at(image, base + 11_272, cfg.color_bits);
    write_i32_at(image, base + 11_276, cfg.depth_bits);
    write_i32_at(image, base + 11_280, cfg.stencil_bits);
    write_i32_at(image, base + 11_304, cfg.vid_width);
    write_i32_at(image, base + 11_308, cfg.vid_height);
    write_f32_at(image, base + 11_312, cfg.window_aspect);
    write_i32_at(image, base + 11_316, cfg.display_frequency);
    write_i32_at(image, base + 11_320, i32::from(cfg.is_fullscreen));
    write_i32_at(image, base + 11_324, i32::from(cfg.stereo_enabled));
}

fn write_gamestate(image: &mut [u8], ptr: i32, mask: u32, gs: &CgameGameState) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let total = MAX_CONFIGSTRINGS * 4 + MAX_GAMESTATE_CHARS + 4;
    let Some(slice) = image.get_mut(base..base.saturating_add(total)) else {
        return;
    };
    slice.fill(0);
    for (i, &offset) in gs.string_offsets.iter().enumerate() {
        write_i32_at(image, base + i * 4, offset);
    }
    let data_base = base + MAX_CONFIGSTRINGS * 4;
    let copy_len = gs.string_data.len().min(MAX_GAMESTATE_CHARS);
    if let Some(dst) = image.get_mut(data_base..data_base + copy_len) {
        dst.copy_from_slice(&gs.string_data[..copy_len]);
    }
    write_i32_at(image, data_base + MAX_GAMESTATE_CHARS, gs.data_count);
}

fn write_trajectory(image: &mut [u8], base: usize, tr: &Trajectory) {
    write_i32_at(image, base, tr.tr_type);
    write_i32_at(image, base + 4, tr.tr_time);
    write_i32_at(image, base + 8, tr.tr_duration);
    write_vec3_at(image, base + 12, tr.tr_base);
    write_vec3_at(image, base + 24, tr.tr_delta);
}

fn write_entity_state(image: &mut [u8], base: usize, ent: &EntityState) {
    write_i32_at(image, base, ent.number);
    write_i32_at(image, base + 4, ent.e_type);
    write_i32_at(image, base + 8, ent.e_flags);
    write_trajectory(image, base + 12, &ent.pos);
    write_trajectory(image, base + 48, &ent.apos);
    write_i32_at(image, base + 84, ent.time);
    write_i32_at(image, base + 88, ent.time2);
    write_vec3_at(image, base + 92, ent.origin);
    write_vec3_at(image, base + 104, ent.origin2);
    write_vec3_at(image, base + 116, ent.angles);
    write_vec3_at(image, base + 128, ent.angles2);
    write_i32_at(image, base + 140, ent.other_entity_num);
    write_i32_at(image, base + 144, ent.other_entity_num2);
    write_i32_at(image, base + 148, ent.ground_entity_num);
    write_i32_at(image, base + 152, ent.constant_light);
    write_i32_at(image, base + 156, ent.loop_sound);
    write_i32_at(image, base + 160, ent.modelindex);
    write_i32_at(image, base + 164, ent.modelindex2);
    write_i32_at(image, base + 168, ent.client_num);
    write_i32_at(image, base + 172, ent.frame);
    write_i32_at(image, base + 176, ent.solid);
    write_i32_at(image, base + 180, ent.event);
    write_i32_at(image, base + 184, ent.event_parm);
    write_i32_at(image, base + 188, ent.powerups);
    write_i32_at(image, base + 192, ent.weapon);
    write_i32_at(image, base + 196, ent.legs_anim);
    write_i32_at(image, base + 200, ent.torso_anim);
    write_i32_at(image, base + 204, ent.generic1);
}

fn write_player_state(image: &mut [u8], base: usize, ps: &PlayerState) {
    write_i32_at(image, base, ps.command_time);
    write_i32_at(image, base + 4, ps.pm_type);
    write_i32_at(image, base + 8, ps.bob_cycle);
    write_i32_at(image, base + 12, ps.pm_flags);
    write_i32_at(image, base + 16, ps.pm_time);
    write_vec3_at(image, base + 20, ps.origin);
    write_vec3_at(image, base + 32, ps.velocity);
    write_i32_at(image, base + 44, ps.weapon_time);
    write_i32_at(image, base + 48, ps.gravity);
    write_i32_at(image, base + 52, ps.speed);
    for (i, &ang) in ps.delta_angles.iter().enumerate() {
        write_i32_at(image, base + 56 + i * 4, ang);
    }
    write_i32_at(image, base + 68, ps.ground_entity_num);
    write_i32_at(image, base + 72, ps.legs_timer);
    write_i32_at(image, base + 76, ps.legs_anim);
    write_i32_at(image, base + 80, ps.torso_timer);
    write_i32_at(image, base + 84, ps.torso_anim);
    write_i32_at(image, base + 88, ps.movement_dir);
    write_vec3_at(image, base + 92, ps.grapple_point);
    write_i32_at(image, base + 104, ps.e_flags);
    write_i32_at(image, base + 108, ps.event_sequence);
    write_i32_at(image, base + 112, ps.events[0]);
    write_i32_at(image, base + 116, ps.events[1]);
    write_i32_at(image, base + 120, ps.event_parms[0]);
    write_i32_at(image, base + 124, ps.event_parms[1]);
    write_i32_at(image, base + 128, ps.external_event);
    write_i32_at(image, base + 132, ps.external_event_parm);
    write_i32_at(image, base + 136, ps.external_event_time);
    write_i32_at(image, base + 140, ps.client_num);
    write_i32_at(image, base + 144, ps.weapon);
    write_i32_at(image, base + 148, ps.weaponstate);
    write_vec3_at(image, base + 152, ps.viewangles);
    write_i32_at(image, base + 164, ps.viewheight);
    write_i32_at(image, base + 168, ps.damage_event);
    write_i32_at(image, base + 172, ps.damage_yaw);
    write_i32_at(image, base + 176, ps.damage_pitch);
    write_i32_at(image, base + 180, ps.damage_count);
    for i in 0..16 {
        write_i32_at(image, base + 184 + i * 4, ps.stats[i]);
        write_i32_at(image, base + 248 + i * 4, ps.persistant[i]);
        write_i32_at(image, base + 312 + i * 4, ps.powerups[i]);
        write_i32_at(image, base + 376 + i * 4, ps.ammo[i]);
    }
    write_i32_at(image, base + 440, ps.generic1);
    write_i32_at(image, base + 444, ps.loop_sound);
    write_i32_at(image, base + 448, ps.jumppad_ent);
    write_i32_at(image, base + 452, ps.ping);
    write_i32_at(image, base + 456, ps.pmove_framecount);
    write_i32_at(image, base + 460, ps.jumppad_frame);
    write_i32_at(image, base + 464, ps.entity_event_sequence);
}

fn write_snapshot(image: &mut [u8], ptr: i32, mask: u32, snap: &CgameSnapshot) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let total = 53_772;
    let Some(slice) = image.get_mut(base..base.saturating_add(total)) else {
        return;
    };
    slice.fill(0);
    write_i32_at(image, base, snap.snap_flags);
    write_i32_at(image, base + 4, snap.ping);
    write_i32_at(image, base + 8, snap.server_time);
    if let Some(area_dst) = image.get_mut(base + 12..base + 12 + MAX_MAP_AREA_BYTES) {
        area_dst.copy_from_slice(&snap.areamask);
    }
    write_player_state(image, base + 44, &snap.ps);
    let count = snap.entities.len().min(MAX_ENTITIES_IN_SNAPSHOT);
    write_i32_at(image, base + 512, i32::try_from(count).unwrap_or(0));
    for (i, ent) in snap.entities.iter().take(count).enumerate() {
        write_entity_state(image, base + 516 + i * 208, ent);
    }
    write_i32_at(image, base + 53_764, snap.num_server_commands);
    write_i32_at(image, base + 53_768, snap.server_command_sequence);
}

fn write_usercmd(image: &mut [u8], ptr: i32, mask: u32, cmd: &UserCmd) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(slice) = image.get_mut(base..base.saturating_add(24)) else {
        return;
    };
    slice.fill(0);
    write_i32_at(image, base, cmd.server_time);
    write_i32_at(image, base + 4, cmd.angles[0]);
    write_i32_at(image, base + 8, cmd.angles[1]);
    write_i32_at(image, base + 12, cmd.angles[2]);
    write_i32_at(image, base + 16, cmd.buttons);
    if let Some(tail) = image.get_mut(base + 20..base + 24) {
        tail[0] = cmd.weapon;
        tail[1] = cmd.forward_move.to_ne_bytes()[0];
        tail[2] = cmd.right_move.to_ne_bytes()[0];
        tail[3] = cmd.up_move.to_ne_bytes()[0];
    }
}

fn write_trace(image: &mut [u8], ptr: i32, mask: u32, tr: &TraceResult, entity_num: i32) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(slice) = image.get_mut(base..base.saturating_add(56)) else {
        return;
    };
    slice.fill(0);
    write_i32_at(image, base, i32::from(tr.allsolid));
    write_i32_at(image, base + 4, i32::from(tr.startsolid));
    write_f32_at(image, base + 8, tr.fraction);
    write_vec3_at(image, base + 12, tr.endpos);
    write_vec3_at(image, base + 24, tr.plane.normal);
    write_f32_at(image, base + 36, tr.plane.dist);
    if let Some(plane_meta) = image.get_mut(base + 40..base + 42) {
        let plane_type = if (tr.plane.normal[0] - 1.0).abs() < f32::EPSILON {
            0
        } else if (tr.plane.normal[1] - 1.0).abs() < f32::EPSILON {
            1
        } else if (tr.plane.normal[2] - 1.0).abs() < f32::EPSILON {
            2
        } else {
            3
        };
        plane_meta[0] = plane_type;
        plane_meta[1] = tr.plane.signbits;
    }
    write_i32_at(image, base + 44, tr.surface_flags);
    write_i32_at(image, base + 48, tr.contents);
    write_i32_at(image, base + 52, entity_num);
}

fn write_orientation(image: &mut [u8], ptr: i32, mask: u32, orient: &Orientation) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    if image.get(base..base.saturating_add(48)).is_none() {
        return;
    }
    write_vec3_at(image, base, orient.origin);
    for (row_idx, row) in orient.axis.iter().enumerate() {
        write_vec3_at(image, base + 12 + row_idx * 12, *row);
    }
}

fn write_qtime(image: &mut [u8], ptr: i32, mask: u32, t: &QTime) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    if image.get(base..base.saturating_add(36)).is_none() {
        return;
    }
    write_i32_at(image, base, t.tm_sec);
    write_i32_at(image, base + 4, t.tm_min);
    write_i32_at(image, base + 8, t.tm_hour);
    write_i32_at(image, base + 12, t.tm_mday);
    write_i32_at(image, base + 16, t.tm_mon);
    write_i32_at(image, base + 20, t.tm_year);
    write_i32_at(image, base + 24, t.tm_wday);
    write_i32_at(image, base + 28, t.tm_yday);
    write_i32_at(image, base + 32, t.tm_isdst);
}

fn read_ref_entity(image: &[u8], ptr: i32, mask: u32) -> Option<RefEntity> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    image.get(base..base.checked_add(140)?)?;
    let re_type = match read_i32(image, base)? {
        1 => RefEntityType::Poly,
        2 => RefEntityType::Sprite,
        3 => RefEntityType::Beam,
        4 => RefEntityType::RailCore,
        5 => RefEntityType::RailRings,
        6 => RefEntityType::Lightning,
        7 => RefEntityType::PortalSurface,
        _ => RefEntityType::Model,
    };
    let mut axis = [[0.0_f32; 3]; 3];
    for (row_idx, row) in axis.iter_mut().enumerate() {
        for (col_idx, slot) in row.iter_mut().enumerate() {
            *slot = read_f32(image, base + 28 + (row_idx * 3 + col_idx) * 4)?;
        }
    }
    let rgba = image.get(base + 116..base + 120)?;
    Some(RefEntity {
        re_type,
        renderfx: read_i32(image, base + 4)?,
        h_model: QHandle::new(read_i32(image, base + 8)?),
        lighting_origin: [
            read_f32(image, base + 12)?,
            read_f32(image, base + 16)?,
            read_f32(image, base + 20)?,
        ],
        shadow_plane: read_f32(image, base + 24)?,
        axis,
        non_normalized_axes: read_i32(image, base + 64)? != 0,
        origin: [
            read_f32(image, base + 68)?,
            read_f32(image, base + 72)?,
            read_f32(image, base + 76)?,
        ],
        frame: read_i32(image, base + 80)?,
        oldorigin: [
            read_f32(image, base + 84)?,
            read_f32(image, base + 88)?,
            read_f32(image, base + 92)?,
        ],
        oldframe: read_i32(image, base + 96)?,
        backlerp: read_f32(image, base + 100)?,
        skin_num: read_i32(image, base + 104)?,
        custom_skin: QHandle::new(read_i32(image, base + 108)?),
        custom_shader: QHandle::new(read_i32(image, base + 112)?),
        shader_rgba: [rgba[0], rgba[1], rgba[2], rgba[3]],
        shader_tex_coord: [read_f32(image, base + 120)?, read_f32(image, base + 124)?],
        shader_time: read_f32(image, base + 128)?,
        radius: read_f32(image, base + 132)?,
        rotation: read_f32(image, base + 136)?,
    })
}

fn read_ref_def(image: &[u8], ptr: i32, mask: u32) -> Option<RefDef> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    image.get(base..base.checked_add(368)?)?;
    let mut viewaxis = [[0.0_f32; 3]; 3];
    for (row_idx, row) in viewaxis.iter_mut().enumerate() {
        for (col_idx, slot) in row.iter_mut().enumerate() {
            *slot = read_f32(image, base + 36 + (row_idx * 3 + col_idx) * 4)?;
        }
    }
    let mut areamask = [0_u8; MAX_MAP_AREA_BYTES];
    if let Some(src) = image.get(base + 80..base + 80 + MAX_MAP_AREA_BYTES) {
        areamask.copy_from_slice(src);
    }
    let text: [String; MAX_RENDER_STRINGS] = std::array::from_fn(|i| {
        read_cstr_at(
            image,
            base + 112 + i * MAX_RENDER_STRING_LENGTH,
            MAX_RENDER_STRING_LENGTH,
        )
    });
    Some(RefDef {
        x: read_i32(image, base)?,
        y: read_i32(image, base + 4)?,
        width: read_i32(image, base + 8)?,
        height: read_i32(image, base + 12)?,
        fov_x: read_f32(image, base + 16)?,
        fov_y: read_f32(image, base + 20)?,
        vieworg: [
            read_f32(image, base + 24)?,
            read_f32(image, base + 28)?,
            read_f32(image, base + 32)?,
        ],
        viewaxis,
        time: read_i32(image, base + 72)?,
        rdflags: read_i32(image, base + 76)?,
        areamask,
        text,
    })
}

fn read_poly_verts(image: &[u8], ptr: i32, mask: u32, count: usize) -> Vec<PolyVert> {
    if ptr == 0 || count == 0 {
        return Vec::new();
    }
    let base = masked(ptr, mask);
    let mut verts = Vec::with_capacity(count.min(4096));
    for i in 0..count {
        let off = base.saturating_add(i.saturating_mul(24));
        let Some(modulate) = image.get(off + 20..off + 24) else {
            break;
        };
        let (Some(px), Some(py), Some(pz), Some(st_s), Some(st_t)) = (
            read_f32(image, off),
            read_f32(image, off + 4),
            read_f32(image, off + 8),
            read_f32(image, off + 12),
            read_f32(image, off + 16),
        ) else {
            break;
        };
        verts.push(PolyVert {
            xyz: [px, py, pz],
            st: [st_s, st_t],
            modulate: [modulate[0], modulate[1], modulate[2], modulate[3]],
        });
    }
    verts
}

fn read_vec3_array(image: &[u8], ptr: i32, mask: u32, count: usize) -> Vec<[f32; 3]> {
    if ptr == 0 || count == 0 {
        return Vec::new();
    }
    let base = masked(ptr, mask);
    let mut points = Vec::with_capacity(count.min(4096));
    for i in 0..count {
        let off = base.saturating_add(i.saturating_mul(12));
        let (Some(x), Some(y), Some(z)) = (
            read_f32(image, off),
            read_f32(image, off + 4),
            read_f32(image, off + 8),
        ) else {
            break;
        };
        points.push([x, y, z]);
    }
    points
}

#[expect(
    clippy::too_many_lines,
    reason = "central cgame syscall dispatcher mirrors CL_CgameSystemCalls"
)]
fn dispatch_syscall(
    host: &mut dyn CgameVmHost,
    parms: &mut [i32; 16],
    image: &mut [u8],
    mask: u32,
) -> i32 {
    let Ok(import) = CgameImport::try_from(parms[0]) else {
        return 0;
    };
    match import {
        CgameImport::CgPrint => {
            host.print(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgError => {
            host.error(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgMilliseconds => host.milliseconds(),
        CgameImport::CgCvarRegister => {
            let name = read_cstr(image, parms[2], mask);
            let default_value = read_cstr(image, parms[3], mask);
            let state = host.cvar_register(&name, &default_value, parms[4]);
            write_vmcvar(image, parms[1], mask, &state);
            0
        }
        CgameImport::CgCvarUpdate => {
            if parms[1] != 0
                && let Some(handle) = read_i32(image, masked(parms[1], mask))
                && let Some(state) = host.cvar_update(handle)
            {
                write_vmcvar(image, parms[1], mask, &state);
            }
            0
        }
        CgameImport::CgCvarSet => {
            let name = read_cstr(image, parms[1], mask);
            let value = read_cstr(image, parms[2], mask);
            host.cvar_set(&name, &value);
            0
        }
        CgameImport::CgCvarVariableStringBuffer => {
            let name = read_cstr(image, parms[1], mask);
            let value = host.cvar_variable_string(&name);
            write_str(image, parms[2], mask, parms[3], &value);
            0
        }
        CgameImport::CgArgc => host.argc(),
        CgameImport::CgArgv => {
            let text = host.argv(parms[1]);
            write_str(image, parms[2], mask, parms[3], &text);
            0
        }
        CgameImport::CgArgs => {
            let text = host.args();
            write_str(image, parms[1], mask, parms[2], &text);
            0
        }
        CgameImport::CgFsFopenFile => {
            let path = read_cstr(image, parms[1], mask);
            let (len, handle) = host.fs_fopen_file(&path, parms[3]);
            write_i32(image, parms[2], mask, handle);
            len
        }
        CgameImport::CgFsRead => {
            let cap = usize::try_from(parms[2].max(0)).unwrap_or(0);
            let data = host.fs_read(parms[3], cap);
            write_bytes(image, parms[1], mask, &data);
            0
        }
        CgameImport::CgFsWrite => {
            let len = usize::try_from(parms[2].max(0)).unwrap_or(0);
            let start = masked(parms[1], mask);
            let slice = image
                .get(start..start.saturating_add(len))
                .unwrap_or(&[][..]);
            host.fs_write(parms[3], slice)
        }
        CgameImport::CgFsFcloseFile => {
            host.fs_fclose_file(parms[1]);
            0
        }
        CgameImport::CgFsSeek => host.fs_seek(parms[1], parms[2], parms[3]),
        CgameImport::CgSendConsoleCommand => {
            host.send_console_command(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgAddCommand => {
            host.add_command(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgRemoveCommand => {
            host.remove_command(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgSendClientCommand => {
            host.send_client_command(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgUpdateScreen => {
            host.update_screen();
            0
        }
        CgameImport::CgCmLoadMap => {
            host.cm_load_map(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgCmNumInlineModels => host.cm_num_inline_models(),
        CgameImport::CgCmInlineModel => host.cm_inline_model(parms[1]),
        CgameImport::CgCmLoadModel => 0,
        CgameImport::CgCmTempBoxModel => {
            let mins = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let maxs = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            host.cm_temp_box_model(mins, maxs, TraceShape::Box)
        }
        CgameImport::CgCmTempCapsuleModel => {
            let mins = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let maxs = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            host.cm_temp_box_model(mins, maxs, TraceShape::Capsule)
        }
        CgameImport::CgCmPointContents => {
            let point = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            host.cm_point_contents(point, parms[2])
        }
        CgameImport::CgCmTransformedPointContents => {
            let point = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let origin = read_vec3(image, parms[3], mask).unwrap_or([0.0; 3]);
            let angles = read_vec3(image, parms[4], mask).unwrap_or([0.0; 3]);
            host.cm_transformed_point_contents(point, parms[2], origin, angles)
        }
        CgameImport::CgCmBoxTrace | CgameImport::CgCmCapsuleTrace => {
            let shape = if import == CgameImport::CgCmCapsuleTrace {
                TraceShape::Capsule
            } else {
                TraceShape::Box
            };
            let start = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let end = read_vec3(image, parms[3], mask).unwrap_or([0.0; 3]);
            let mins = read_vec3(image, parms[4], mask).unwrap_or([0.0; 3]);
            let maxs = read_vec3(image, parms[5], mask).unwrap_or([0.0; 3]);
            let (tr, ent) = host.cm_box_trace(start, end, mins, maxs, parms[6], parms[7], shape);
            write_trace(image, parms[1], mask, &tr, ent);
            0
        }
        CgameImport::CgCmTransformedBoxTrace | CgameImport::CgCmTransformedCapsuleTrace => {
            let shape = if import == CgameImport::CgCmTransformedCapsuleTrace {
                TraceShape::Capsule
            } else {
                TraceShape::Box
            };
            let start = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let end = read_vec3(image, parms[3], mask).unwrap_or([0.0; 3]);
            let mins = read_vec3(image, parms[4], mask).unwrap_or([0.0; 3]);
            let maxs = read_vec3(image, parms[5], mask).unwrap_or([0.0; 3]);
            let origin = read_vec3(image, parms[8], mask).unwrap_or([0.0; 3]);
            let angles = read_vec3(image, parms[9], mask).unwrap_or([0.0; 3]);
            let (tr, ent) = host.cm_transformed_box_trace(
                start, end, mins, maxs, parms[6], parms[7], origin, angles, shape,
            );
            write_trace(image, parms[1], mask, &tr, ent);
            0
        }
        CgameImport::CgCmMarkFragments => {
            let num_points = usize::try_from(parms[1].max(0)).unwrap_or(0);
            let points = read_vec3_array(image, parms[2], mask, num_points);
            let projection = read_vec3(image, parms[3], mask).unwrap_or([0.0; 3]);
            let max_points = usize::try_from(parms[4].max(0)).unwrap_or(0);
            let max_fragments = usize::try_from(parms[6].max(0)).unwrap_or(0);
            let (out_points, out_frags) =
                host.cm_mark_fragments(&points, projection, max_points, max_fragments);
            if parms[5] != 0 {
                let pt_base = masked(parms[5], mask);
                for (i, pt) in out_points.iter().take(max_points).enumerate() {
                    write_vec3_at(image, pt_base + i * 12, *pt);
                }
            }
            if parms[7] != 0 {
                let frag_base = masked(parms[7], mask);
                for (i, frag) in out_frags.iter().take(max_fragments).enumerate() {
                    write_i32_at(
                        image,
                        frag_base + i * 8,
                        i32::try_from(frag.first_point).unwrap_or(0),
                    );
                    write_i32_at(
                        image,
                        frag_base + i * 8 + 4,
                        i32::try_from(frag.num_points).unwrap_or(0),
                    );
                }
            }
            i32::try_from(out_frags.len()).unwrap_or(0)
        }
        CgameImport::CgSStartSound => {
            let origin = read_vec3(image, parms[1], mask);
            host.s_start_sound(origin, parms[2], parms[3], parms[4]);
            0
        }
        CgameImport::CgSStartLocalSound => {
            host.s_start_local_sound(parms[1], parms[2]);
            0
        }
        CgameImport::CgSClearLoopingSounds => {
            host.s_clear_looping_sounds(parms[1]);
            0
        }
        CgameImport::CgSAddLoopingSound => {
            let origin = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let velocity = read_vec3(image, parms[3], mask).unwrap_or([0.0; 3]);
            host.s_add_looping_sound(parms[1], origin, velocity, parms[4]);
            0
        }
        CgameImport::CgSAddRealLoopingSound => {
            let origin = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let velocity = read_vec3(image, parms[3], mask).unwrap_or([0.0; 3]);
            host.s_add_real_looping_sound(parms[1], origin, velocity, parms[4]);
            0
        }
        CgameImport::CgSStopLoopingSound => {
            host.s_stop_looping_sound(parms[1]);
            0
        }
        CgameImport::CgSUpdateEntityPosition => {
            let origin = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            host.s_update_entity_position(parms[1], origin);
            0
        }
        CgameImport::CgSRespatialize => {
            let origin = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let axis = read_axis(image, parms[3], mask).unwrap_or([
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ]);
            host.s_respatialize(parms[1], origin, axis, parms[4]);
            0
        }
        CgameImport::CgSRegisterSound => {
            let sample = read_cstr(image, parms[1], mask);
            host.s_register_sound(&sample, parms[2])
        }
        CgameImport::CgSStartBackgroundTrack => {
            let intro = read_cstr(image, parms[1], mask);
            let loop_track = read_cstr(image, parms[2], mask);
            host.s_start_background_track(&intro, &loop_track);
            0
        }
        CgameImport::CgSStopBackgroundTrack => {
            host.s_stop_background_track();
            0
        }
        CgameImport::CgRLoadWorldMap => {
            host.r_load_world_map(&read_cstr(image, parms[1], mask));
            0
        }
        CgameImport::CgRRegisterModel => host
            .r_register_model(&read_cstr(image, parms[1], mask))
            .raw(),
        CgameImport::CgRRegisterSkin => host
            .r_register_skin(&read_cstr(image, parms[1], mask))
            .raw(),
        CgameImport::CgRRegisterShader => host
            .r_register_shader(&read_cstr(image, parms[1], mask))
            .raw(),
        CgameImport::CgRRegisterShaderNoMip => host
            .r_register_shader_no_mip(&read_cstr(image, parms[1], mask))
            .raw(),
        CgameImport::CgRRegisterFont => {
            let name = read_cstr(image, parms[1], mask);
            host.r_register_font(&name, parms[2]);
            0
        }
        CgameImport::CgRClearScene => {
            host.r_clear_scene();
            0
        }
        CgameImport::CgRAddRefEntityToScene => {
            if let Some(ent) = read_ref_entity(image, parms[1], mask) {
                host.r_add_ref_entity_to_scene(&ent);
            }
            0
        }
        CgameImport::CgRAddPolyToScene => {
            let num_verts = usize::try_from(parms[2].max(0)).unwrap_or(0);
            let verts = read_poly_verts(image, parms[3], mask, num_verts);
            host.r_add_poly_to_scene(QHandle::new(parms[1]), &verts, 1);
            0
        }
        CgameImport::CgRAddPolysToScene => {
            let num_verts = usize::try_from(parms[2].max(0)).unwrap_or(0);
            let num_polys = parms[4].max(0);
            let total = num_verts.saturating_mul(usize::try_from(num_polys).unwrap_or(0));
            let verts = read_poly_verts(image, parms[3], mask, total);
            host.r_add_poly_to_scene(QHandle::new(parms[1]), &verts, num_polys);
            0
        }
        CgameImport::CgRLightForPoint => {
            let point = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            if let Some(light) = host.r_light_for_point(point) {
                if parms[2] != 0 {
                    write_vec3_at(image, masked(parms[2], mask), light.ambient);
                }
                if parms[3] != 0 {
                    write_vec3_at(image, masked(parms[3], mask), light.directed);
                }
                if parms[4] != 0 {
                    write_vec3_at(image, masked(parms[4], mask), light.light_dir);
                }
                1
            } else {
                0
            }
        }
        CgameImport::CgRAddLightToScene => {
            let org = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            host.r_add_light_to_scene(
                org,
                bits_f32(parms[2]),
                [bits_f32(parms[3]), bits_f32(parms[4]), bits_f32(parms[5])],
            );
            0
        }
        CgameImport::CgRAddAdditiveLightToScene => {
            let org = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            host.r_add_additive_light_to_scene(
                org,
                bits_f32(parms[2]),
                [bits_f32(parms[3]), bits_f32(parms[4]), bits_f32(parms[5])],
            );
            0
        }
        CgameImport::CgRRenderScene => {
            if let Some(refdef) = read_ref_def(image, parms[1], mask) {
                host.r_render_scene(&refdef);
            }
            0
        }
        CgameImport::CgRSetColor => {
            let rgba = if parms[1] == 0 {
                None
            } else {
                let base = masked(parms[1], mask);
                if let (Some(r), Some(g), Some(b), Some(a)) = (
                    read_f32(image, base),
                    read_f32(image, base + 4),
                    read_f32(image, base + 8),
                    read_f32(image, base + 12),
                ) {
                    Some([r, g, b, a])
                } else {
                    None
                }
            };
            host.r_set_color(rgba);
            0
        }
        CgameImport::CgRDrawStretchPic => {
            host.r_draw_stretch_pic(
                bits_f32(parms[1]),
                bits_f32(parms[2]),
                bits_f32(parms[3]),
                bits_f32(parms[4]),
                bits_f32(parms[5]),
                bits_f32(parms[6]),
                bits_f32(parms[7]),
                bits_f32(parms[8]),
                QHandle::new(parms[9]),
            );
            0
        }
        CgameImport::CgRModelBounds => {
            if let Some((mins, maxs)) = host.r_model_bounds(QHandle::new(parms[1])) {
                if parms[2] != 0 {
                    write_vec3_at(image, masked(parms[2], mask), mins);
                }
                if parms[3] != 0 {
                    write_vec3_at(image, masked(parms[3], mask), maxs);
                }
            }
            0
        }
        CgameImport::CgRLerpTag => {
            let tag_name = read_cstr(image, parms[6], mask);
            if let Some(orient) = host.r_lerp_tag(
                QHandle::new(parms[2]),
                parms[3],
                parms[4],
                bits_f32(parms[5]),
                &tag_name,
            ) {
                write_orientation(image, parms[1], mask, &orient);
                1
            } else {
                0
            }
        }
        CgameImport::CgRRemapShader => {
            let old = read_cstr(image, parms[1], mask);
            let new = read_cstr(image, parms[2], mask);
            let offset = read_cstr(image, parms[3], mask);
            host.r_remap_shader(&old, &new, &offset);
            0
        }
        CgameImport::CgRInPvs => {
            let p1 = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let p2 = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            i32::from(host.r_in_pvs(p1, p2))
        }
        CgameImport::CgGetEntityToken => {
            if let Some(token) = host.get_entity_token() {
                write_str(image, parms[1], mask, parms[2], &token);
                1
            } else {
                0
            }
        }
        CgameImport::CgGetGlconfig => {
            let cfg = host.get_glconfig();
            write_glconfig(image, parms[1], mask, &cfg);
            0
        }
        CgameImport::CgGetGameState => {
            let gs = host.get_game_state();
            write_gamestate(image, parms[1], mask, &gs);
            0
        }
        CgameImport::CgGetCurrentSnapshotNumber => {
            let (num, server_time) = host.get_current_snapshot_number();
            write_i32(image, parms[1], mask, num);
            write_i32(image, parms[2], mask, server_time);
            0
        }
        CgameImport::CgGetSnapshot => {
            if let Some(snap) = host.get_snapshot(parms[1]) {
                write_snapshot(image, parms[2], mask, &snap);
                1
            } else {
                0
            }
        }
        CgameImport::CgGetServerCommand => i32::from(host.get_server_command(parms[1])),
        CgameImport::CgGetCurrentCmdNumber => host.get_current_cmd_number(),
        CgameImport::CgGetUserCmd => {
            if let Some(cmd) = host.get_user_cmd(parms[1]) {
                write_usercmd(image, parms[2], mask, &cmd);
                1
            } else {
                0
            }
        }
        CgameImport::CgSetUserCmdValue => {
            host.set_user_cmd_value(parms[1], bits_f32(parms[2]));
            0
        }
        CgameImport::CgMemoryRemaining => host.memory_remaining(),
        CgameImport::CgKeyIsDown => i32::from(host.key_is_down(parms[1])),
        CgameImport::CgKeyGetCatcher => host.key_get_catcher(),
        CgameImport::CgKeySetCatcher => {
            host.key_set_catcher(parms[1]);
            0
        }
        CgameImport::CgKeyGetKey => host.key_get_key(&read_cstr(image, parms[1], mask)),
        CgameImport::CgPcAddGlobalDefine => {
            host.pc_add_global_define(&read_cstr(image, parms[1], mask))
        }
        CgameImport::CgPcLoadSource => host.pc_load_source(&read_cstr(image, parms[1], mask)),
        CgameImport::CgPcFreeSource => host.pc_free_source(parms[1]),
        CgameImport::CgPcReadToken => {
            if let Some(tok) = host.pc_read_token(parms[1]) {
                let base = masked(parms[2], mask);
                if image.get(base..base.saturating_add(1040)).is_some() {
                    write_i32_at(image, base, tok.token_type);
                    write_i32_at(image, base + 4, tok.subtype);
                    write_i32_at(image, base + 8, tok.intvalue);
                    write_f32_at(image, base + 12, tok.floatvalue);
                    write_str_at(image, base + 16, 1024, &tok.string);
                }
                1
            } else {
                0
            }
        }
        CgameImport::CgPcSourceFileAndLine => {
            if let Some((file, line)) = host.pc_source_file_and_line(parms[1]) {
                write_str(image, parms[2], mask, 128, &file);
                write_i32(image, parms[3], mask, line);
                1
            } else {
                0
            }
        }
        CgameImport::CgRealTime => {
            let t = host.real_time();
            write_qtime(image, parms[1], mask, &t);
            0
        }
        CgameImport::CgSnapVector => {
            if let Some(v) = read_vec3(image, parms[1], mask) {
                write_vec3_at(
                    image,
                    masked(parms[1], mask),
                    [v[0].trunc(), v[1].trunc(), v[2].trunc()],
                );
            }
            0
        }
        CgameImport::CgCinPlayCinematic => {
            let arg = read_cstr(image, parms[1], mask);
            host.cin_play_cinematic(&arg, parms[2], parms[3], parms[4], parms[5], parms[6])
        }
        CgameImport::CgCinStopCinematic => host.cin_stop_cinematic(parms[1]),
        CgameImport::CgCinRunCinematic => host.cin_run_cinematic(parms[1]),
        CgameImport::CgCinDrawCinematic => {
            host.cin_draw_cinematic(parms[1]);
            0
        }
        CgameImport::CgCinSetExtents => {
            host.cin_set_extents(parms[1], parms[2], parms[3], parms[4], parms[5]);
            0
        }
        CgameImport::CgMemset => {
            let base = masked(parms[1], mask);
            let value = u8::try_from(parms[2] & 0xff).unwrap_or(0);
            let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
            if let Some(slice) = image.get_mut(base..base.saturating_add(len)) {
                slice.fill(value);
            }
            0
        }
        CgameImport::CgMemcpy => {
            let dst = masked(parms[1], mask);
            let src = masked(parms[2], mask);
            let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
            if let (Some(copy), Some(dest)) = (
                image.get(src..src.saturating_add(len)).map(<[u8]>::to_vec),
                image.get_mut(dst..dst.saturating_add(len)),
            ) {
                dest.copy_from_slice(&copy);
            }
            0
        }
        CgameImport::CgStrncpy => {
            let dst = masked(parms[1], mask);
            let src = masked(parms[2], mask);
            let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
            if dst.saturating_add(len) <= image.len() {
                for i in 0..len {
                    let byte = image.get(src.saturating_add(i)).copied().unwrap_or(0);
                    image[dst + i] = byte;
                    if byte == 0 {
                        for slot in image.iter_mut().skip(dst + i + 1).take(len - i - 1) {
                            *slot = 0;
                        }
                        break;
                    }
                }
            }
            parms[1]
        }
        CgameImport::CgSin => f32_bits(bits_f32(parms[1]).sin()),
        CgameImport::CgCos => f32_bits(bits_f32(parms[1]).cos()),
        CgameImport::CgAtan2 => f32_bits(bits_f32(parms[1]).atan2(bits_f32(parms[2]))),
        CgameImport::CgSqrt => f32_bits(bits_f32(parms[1]).sqrt()),
        CgameImport::CgFloor => f32_bits(bits_f32(parms[1]).floor()),
        CgameImport::CgCeil => f32_bits(bits_f32(parms[1]).ceil()),
        CgameImport::CgAcos => f32_bits(bits_f32(parms[1]).clamp(-1.0, 1.0).acos()),
        CgameImport::CgTestPrintInt => {
            let label = read_cstr(image, parms[1], mask);
            host.print(&format!("{label}{}", parms[2]));
            0
        }
        CgameImport::CgTestPrintFloat => {
            let label = read_cstr(image, parms[1], mask);
            host.print(&format!("{label}{}", bits_f32(parms[2])));
            0
        }
    }
}
