//! Client input state, `kbutton_t` tracking, view-angle accumulation, `UserCmd`
//! construction, and `CLC_MOVE` packet serialization (`code/client/cl_input.c`).

use ioq3_qcommon::msg::{Msg, MsgError, UserCmd, hash_key};
use ioq3_qcommon::q_math::clamp_char;

/// `CMD_BACKUP` — number of `UserCmd` entries retained in the ring buffer.
pub const CMD_BACKUP: usize = 64;

/// `CMD_MASK` — bitmask for indexing into the `CMD_BACKUP` ring buffer.
pub const CMD_MASK: usize = CMD_BACKUP - 1;

/// `MAX_PACKET_USERCMDS` — maximum number of `UserCmd` entries written per packet.
pub const MAX_PACKET_USERCMDS: usize = 32;

/// `MAX_MSGLEN` — maximum serialized client message size in bytes.
pub const MAX_MSGLEN: usize = 16_384;

/// Number of generic button slots (`in_buttons[16]`).
pub const NUM_BUTTONS: usize = 16;

/// Pitch angle index (`PITCH` — up / down).
pub const PITCH: usize = 0;

/// Yaw angle index (`YAW` — left / right).
pub const YAW: usize = 1;

/// Roll angle index (`ROLL`).
pub const ROLL: usize = 2;

/// Minimum clamped frame duration in milliseconds (`CL_CreateNewCommands`).
pub const MIN_FRAME_MSEC: i32 = 1;

/// Maximum clamped frame duration in milliseconds (`CL_CreateNewCommands`).
pub const MAX_FRAME_MSEC: i32 = 200;

/// `clc_bad` — invalid client-to-server opcode.
pub const CLC_BAD: i32 = 0;

/// `clc_nop` — no-op client-to-server opcode.
pub const CLC_NOP: i32 = 1;

/// `clc_move` — delta-compressed usercmd batch requesting delta snapshots.
pub const CLC_MOVE: i32 = 2;

/// `clc_moveNoDelta` — delta-compressed usercmd batch requesting a full snapshot.
pub const CLC_MOVENODELTA: i32 = 3;

/// `clc_clientCommand` — reliable client command string.
pub const CLC_CLIENTCOMMAND: i32 = 4;

/// `clc_EOF` — end-of-message marker.
pub const CLC_EOF: i32 = 5;

/// `BUTTON_ATTACK` — primary attack button bit (`+attack` / `+button0`).
pub const BUTTON_ATTACK: i32 = 1;

/// `BUTTON_TALK` — set when a UI/console/message key catcher is active.
pub const BUTTON_TALK: i32 = 2;

/// `BUTTON_USE_HOLDABLE` — use holdable item button bit (`+button2`).
pub const BUTTON_USE_HOLDABLE: i32 = 4;

/// `BUTTON_GESTURE` — taunt/gesture button bit (`+button3`).
pub const BUTTON_GESTURE: i32 = 8;

/// `BUTTON_WALKING` — indicates walking speed (`movespeed == 64`) rather than running.
pub const BUTTON_WALKING: i32 = 16;

/// `BUTTON_AFFIRMATIVE` — team radio affirmative (`+button5`).
pub const BUTTON_AFFIRMATIVE: i32 = 32;

/// `BUTTON_NEGATIVE` — team radio negative (`+button6`).
pub const BUTTON_NEGATIVE: i32 = 64;

/// `BUTTON_GETFLAG` — team radio get-flag (`+button7`).
pub const BUTTON_GETFLAG: i32 = 128;

/// `BUTTON_GUARDBASE` — team radio guard-base (`+button8`).
pub const BUTTON_GUARDBASE: i32 = 256;

/// `BUTTON_PATROL` — team radio patrol (`+button9`).
pub const BUTTON_PATROL: i32 = 512;

/// `BUTTON_FOLLOWME` — team radio follow-me (`+button10`).
pub const BUTTON_FOLLOWME: i32 = 1024;

/// `BUTTON_ANY` — set when any key is pressed while no key catcher is active.
pub const BUTTON_ANY: i32 = 2048;

/// `MOVE_RUN` — threshold above which movement is considered running.
pub const MOVE_RUN: i32 = 120;

const CMD_BACKUP_I32: i32 = 64;
const CMD_MASK_I32: i32 = CMD_BACKUP_I32 - 1;
const CMD_BUTTON_BITS: usize = 15;
const MAX_PITCH_DELTA_PER_FRAME: f32 = 90.0;
const MIN_MAXPACKETS: i32 = 15;
const MAX_MAXPACKETS: i32 = 125;
const MIN_PACKETDUP: i32 = 0;
const MAX_PACKETDUP: i32 = 5;
const HASH_KEY_MAXLEN: i32 = 32;

/// Pack a floating-point angle in degrees into an unsigned 16-bit Quake III wire
/// angle (`ANGLE2SHORT(x)` in `code/qcommon/q_shared.h`).
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C macro ANGLE2SHORT truncates float*65536/360 to int before masking to 16 bits"
)]
pub fn angle_to_short(angle: f32) -> i32 {
    ((angle * 65_536.0_f32 / 360.0_f32) as i32) & 0xffff
}

/// Convert a 16-bit Quake III wire angle back to degrees (`SHORT2ANGLE(x)` in
/// `code/qcommon/q_shared.h`).
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C macro SHORT2ANGLE computes in double and narrows back to float"
)]
pub fn short_to_angle(short_angle: i32) -> f32 {
    (f64::from(short_angle) * (360.0_f64 / 65_536.0_f64)) as f32
}

/// Clamp a signed movement axis value to the wire-safe `[-127, 127]` range.
///
/// `MSG_ReadDeltaUsercmdKey` maps `-128` (`i8::MIN`) to `-127`, so clamping
/// client movement axes to `[-127, 127]` matches the exact network range.
#[must_use]
pub fn clamp_move_axis(value: i32) -> i8 {
    clamp_char(value).max(-127)
}

/// Clamp a frame delta in milliseconds to Quake III's `[1, 200]` range
/// (`CL_CreateNewCommands`).
#[must_use]
pub fn clamp_frame_msec(frame_msec: i32) -> i32 {
    frame_msec.clamp(MIN_FRAME_MSEC, MAX_FRAME_MSEC)
}

/// Selects whether a serialized move packet requests delta snapshots (`CLC_MOVE`)
/// or a full uncompressed snapshot (`CLC_MOVENODELTA`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MoveDeltaMode {
    /// Emit `CLC_MOVE` (normal delta-compressed snapshot request).
    #[default]
    Delta,
    /// Emit `CLC_MOVENODELTA` (request an uncompressed snapshot from the server).
    NoDelta,
}

impl MoveDeltaMode {
    /// Return the wire opcode byte (`CLC_MOVE` or `CLC_MOVENODELTA`).
    #[must_use]
    pub const fn opcode(self) -> i32 {
        match self {
            Self::Delta => CLC_MOVE,
            Self::NoDelta => CLC_MOVENODELTA,
        }
    }
}

/// Continuous key-button tracker (`kbutton_t` in `code/client/client.h`).
///
/// Tracks up to two simultaneous key bindings pressing the same logical button
/// and records millisecond event timestamps so sub-frame press/release fractions
/// remain accurate even at low framerates.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KeyButton {
    /// Up to two key numbers currently holding this button down (`0` = empty slot,
    /// `-1` = console-typed continuous press).
    pub down: [i32; 2],
    /// Millisecond timestamp of the most recent transition to active (or last frame sample).
    pub downtime: u32,
    /// Milliseconds accumulated from completed press-and-release intervals this frame.
    pub msec: u32,
    /// Whether the button is currently active (at least one key held).
    pub active: bool,
    /// Latched on press and cleared when sampled by `CL_CmdButtons`.
    pub was_pressed: bool,
}

impl KeyButton {
    /// Create a cleared, inactive `KeyButton`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            down: [0, 0],
            downtime: 0,
            msec: 0,
            active: false,
            was_pressed: false,
        }
    }

    /// Reset all key slots, timers, and flags to inactive.
    pub fn clear(&mut self) {
        *self = Self::new();
    }

    /// Record a key press event (`IN_KeyDown`).
    ///
    /// Pass `None` for a console-typed `+action` command without a key number
    /// (stored as `-1` for continuous hold). Pass `time_msec` as the event
    /// timestamp in milliseconds (`0` when no timestamp is provided).
    pub fn key_down(&mut self, key: Option<i32>, time_msec: u32) {
        let k = key.unwrap_or(-1);

        if k == self.down[0] || k == self.down[1] {
            return;
        }

        if self.down[0] == 0 {
            self.down[0] = k;
        } else if self.down[1] == 0 {
            self.down[1] = k;
        } else {
            // Three keys down for the same button — ignored, matching IN_KeyDown.
            return;
        }

        if self.active {
            return;
        }

        self.downtime = time_msec;
        self.active = true;
        self.was_pressed = true;
    }

    /// Record a key release event (`IN_KeyUp`).
    ///
    /// Pass `None` for a console-typed `-action` command to unstick and clear
    /// both key slots immediately. When `uptime_msec` is `0`, half of
    /// `frame_msec` is added to `self.msec`, matching `IN_KeyUp`.
    pub fn key_up(&mut self, key: Option<i32>, uptime_msec: u32, frame_msec: u32) {
        let Some(k) = key else {
            self.down = [0, 0];
            self.active = false;
            return;
        };

        if k == 0 {
            return;
        }

        if self.down[0] == k {
            self.down[0] = 0;
        } else if self.down[1] == k {
            self.down[1] = 0;
        } else {
            return;
        }

        if self.down[0] != 0 || self.down[1] != 0 {
            return;
        }

        self.active = false;

        if uptime_msec != 0 {
            self.msec = self
                .msec
                .wrapping_add(uptime_msec.wrapping_sub(self.downtime));
        } else {
            self.msec = self.msec.wrapping_add(frame_msec / 2);
        }
    }

    /// Compute and consume the `[0.0, 1.0]` fraction of the current frame that
    /// this button was held down (`CL_KeyState`).
    #[must_use]
    pub fn key_state(&mut self, frame_time: u32, frame_msec: u32) -> f32 {
        let mut msec = self.msec.cast_signed();
        self.msec = 0;

        if self.active {
            if self.downtime == 0 {
                msec = frame_time.cast_signed();
            } else {
                let delta = frame_time.wrapping_sub(self.downtime).cast_signed();
                msec = msec.wrapping_add(delta);
            }
            self.downtime = frame_time;
        }

        if frame_msec == 0 {
            return if msec > 0 { 1.0 } else { 0.0 };
        }

        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "CL_KeyState computes (float)msec / frame_msec in single-precision float"
        )]
        let val = (msec as f32) / (frame_msec as f32);
        val.clamp(0.0, 1.0)
    }
}

/// Client input configuration cvars (`code/client/cl_main.c` & `cl_input.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputSettings {
    /// Mouse sensitivity multiplier (`sensitivity`, default `5.0`).
    pub sensitivity: f32,
    /// Horizontal mouse degrees per count (`m_yaw`, default `0.022`).
    pub m_yaw: f32,
    /// Vertical mouse degrees per count (`m_pitch`, default `0.022`).
    pub m_pitch: f32,
    /// Forward mouse movement scale when freelook is disabled (`m_forward`, default `0.25`).
    pub m_forward: f32,
    /// Strafe mouse movement scale when `+strafe` is active (`m_side`, default `0.25`).
    pub m_side: f32,
    /// Enable 2-frame mouse smoothing (`m_filter`, default `false`).
    pub m_filter: bool,
    /// Keyboard yaw turn rate in degrees per second (`cl_yawspeed`, default `140.0`).
    pub cl_yawspeed: f32,
    /// Keyboard pitch turn rate in degrees per second (`cl_pitchspeed`, default `140.0`).
    pub cl_pitchspeed: f32,
    /// Turn-rate multiplier while `+speed` is held (`cl_anglespeedkey`, default `1.5`).
    pub cl_anglespeedkey: f32,
    /// Always-run toggle (`cl_run`, default `true`).
    pub cl_run: bool,
    /// Maximum client command packets sent per second (`cl_maxpackets`, default `30`).
    pub cl_maxpackets: i32,
    /// Number of redundant command packets included for loss resilience (`cl_packetdup`, default `1`).
    pub cl_packetdup: i32,
    /// Free mouse pitch look (`cl_freelook`, default `true`).
    pub freelook: bool,
    /// Mouse acceleration factor (`cl_mouseAccel`, default `0.0`).
    pub cl_mouse_accel: f32,
    /// Mouse acceleration curve style (`0` = legacy linear, non-zero = power curve; `cl_mouseAccelStyle`).
    pub cl_mouse_accel_style: i32,
    /// Mouse acceleration offset for style 1 (`cl_mouseAccelOffset`, default `5.0`).
    pub cl_mouse_accel_offset: f32,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            sensitivity: 5.0,
            m_yaw: 0.022,
            m_pitch: 0.022,
            m_forward: 0.25,
            m_side: 0.25,
            m_filter: false,
            cl_yawspeed: 140.0,
            cl_pitchspeed: 140.0,
            cl_anglespeedkey: 1.5,
            cl_run: true,
            cl_maxpackets: 30,
            cl_packetdup: 1,
            freelook: true,
            cl_mouse_accel: 0.0,
            cl_mouse_accel_style: 0,
            cl_mouse_accel_offset: 5.0,
        }
    }
}

impl InputSettings {
    /// Return `cl_maxpackets` clamped to Quake III's `[15, 125]` range.
    #[must_use]
    pub const fn clamped_maxpackets(&self) -> i32 {
        if self.cl_maxpackets < MIN_MAXPACKETS {
            MIN_MAXPACKETS
        } else if self.cl_maxpackets > MAX_MAXPACKETS {
            MAX_MAXPACKETS
        } else {
            self.cl_maxpackets
        }
    }

    /// Return `cl_packetdup` clamped to Quake III's `[0, 5]` range.
    #[must_use]
    pub const fn clamped_packetdup(&self) -> i32 {
        if self.cl_packetdup < MIN_PACKETDUP {
            MIN_PACKETDUP
        } else if self.cl_packetdup > MAX_PACKETDUP {
            MAX_PACKETDUP
        } else {
            self.cl_packetdup
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum MouseFrameState {
    #[default]
    Idle,
    EventQueued,
    AppliedThisFrame,
}

/// Complete client input state (`code/client/cl_input.c` & `clientActive_t` input fields).
#[derive(Clone, Debug, PartialEq)]
pub struct ClInputState {
    /// Turn left (`+left`).
    pub in_left: KeyButton,
    /// Turn right (`+right`).
    pub in_right: KeyButton,
    /// Move forward (`+forward`).
    pub in_forward: KeyButton,
    /// Move backward (`+back`).
    pub in_back: KeyButton,
    /// Look up (`+lookup`).
    pub in_lookup: KeyButton,
    /// Look down (`+lookdown`).
    pub in_lookdown: KeyButton,
    /// Strafe left (`+moveleft`).
    pub in_moveleft: KeyButton,
    /// Strafe right (`+moveright`).
    pub in_moveright: KeyButton,
    /// Strafe modifier (`+strafe`).
    pub in_strafe: KeyButton,
    /// Walk/run speed modifier (`+speed`).
    pub in_speed: KeyButton,
    /// Jump / swim up (`+moveup`).
    pub in_up: KeyButton,
    /// Crouch / swim down (`+movedown`).
    pub in_down: KeyButton,
    /// Generic action buttons (`+button0`..`+button15`; `+attack` aliases `in_buttons[0]`).
    pub in_buttons: [KeyButton; NUM_BUTTONS],
    /// Mouse-look modifier (`+mlook`).
    pub in_mlooking: bool,
    /// Whether any key is currently held down (drives `BUTTON_ANY` when `key_catcher == 0`).
    pub any_key_down: bool,
    /// Active key catcher bitmask (`KEYCATCH_*`; non-zero sets `BUTTON_TALK`).
    pub key_catcher: i32,
    /// Double-buffered raw mouse X deltas for 2-frame `m_filter` smoothing.
    pub mouse_dx: [i32; 2],
    /// Double-buffered raw mouse Y deltas for 2-frame `m_filter` smoothing.
    pub mouse_dy: [i32; 2],
    /// Active index (`0` or `1`) into `mouse_dx` / `mouse_dy`.
    pub mouse_index: usize,
    /// Current FOV sensitivity scale supplied by `cgame` (`cl.cgameSensitivity`, default `1.0`).
    pub cgame_sensitivity: f32,
    /// Client-tracked view angles `[PITCH, YAW, ROLL]` in degrees (`cl.viewangles`).
    pub viewangles: [f32; 3],
    /// Monotonically increasing command sequence number (`cl.cmdNumber`).
    pub cmd_number: i32,
    /// Ring buffer of the last `CMD_BACKUP` (64) generated `UserCmd`s (`cl.cmds`).
    pub cmds: [UserCmd; CMD_BACKUP],
    /// Command number of the most recently transmitted move packet.
    pub old_packet_cmd_num: i32,
    /// Current client frame timestamp in milliseconds (`com_frameTime`).
    pub frame_time: u32,
    /// Checksum feed from `SVC_GAMESTATE` (`clc.checksumFeed`), mixed into the usercmd XOR key.
    pub checksum_feed: i32,
    /// Most recently acknowledged server command string, hashed into the usercmd XOR key.
    pub last_server_command: String,
    old_frame_time: u32,
    pending_mouse_forward: f32,
    pending_mouse_right: f32,
    mouse_state: MouseFrameState,
}

impl Default for ClInputState {
    fn default() -> Self {
        Self::new()
    }
}

impl ClInputState {
    /// Create a freshly initialized `ClInputState` with cleared buttons, zeroed
    /// view angles, and an empty 64-entry `UserCmd` ring buffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            in_left: KeyButton::new(),
            in_right: KeyButton::new(),
            in_forward: KeyButton::new(),
            in_back: KeyButton::new(),
            in_lookup: KeyButton::new(),
            in_lookdown: KeyButton::new(),
            in_moveleft: KeyButton::new(),
            in_moveright: KeyButton::new(),
            in_strafe: KeyButton::new(),
            in_speed: KeyButton::new(),
            in_up: KeyButton::new(),
            in_down: KeyButton::new(),
            in_buttons: [KeyButton::new(); NUM_BUTTONS],
            in_mlooking: false,
            any_key_down: false,
            key_catcher: 0,
            mouse_dx: [0, 0],
            mouse_dy: [0, 0],
            mouse_index: 0,
            cgame_sensitivity: 1.0,
            viewangles: [0.0; 3],
            cmd_number: 0,
            cmds: [UserCmd::default(); CMD_BACKUP],
            old_packet_cmd_num: 0,
            frame_time: 0,
            checksum_feed: 0,
            last_server_command: String::new(),
            old_frame_time: 0,
            pending_mouse_forward: 0.0,
            pending_mouse_right: 0.0,
            mouse_state: MouseFrameState::Idle,
        }
    }

    /// Clear all held buttons and mouse accumulators (e.g., on disconnect or focus loss).
    pub fn clear_buttons(&mut self) {
        self.in_left.clear();
        self.in_right.clear();
        self.in_forward.clear();
        self.in_back.clear();
        self.in_lookup.clear();
        self.in_lookdown.clear();
        self.in_moveleft.clear();
        self.in_moveright.clear();
        self.in_strafe.clear();
        self.in_speed.clear();
        self.in_up.clear();
        self.in_down.clear();
        for button in &mut self.in_buttons {
            button.clear();
        }
        self.in_mlooking = false;
        self.any_key_down = false;
        self.mouse_dx = [0, 0];
        self.mouse_dy = [0, 0];
        self.pending_mouse_forward = 0.0;
        self.pending_mouse_right = 0.0;
        self.mouse_state = MouseFrameState::Idle;
    }

    /// Accumulate a raw relative mouse event into the active mouse buffer (`CL_MouseEvent`).
    pub fn mouse_event(&mut self, dx: i32, dy: i32) {
        let idx = self.mouse_index & 1;
        self.mouse_dx[idx] = self.mouse_dx[idx].wrapping_add(dx);
        self.mouse_dy[idx] = self.mouse_dy[idx].wrapping_add(dy);
        self.mouse_state = MouseFrameState::EventQueued;
    }

    /// Center the view pitch using the snapshot's `delta_angles[PITCH]` (`IN_CenterView`).
    pub fn center_view(&mut self, delta_pitch: i32) {
        self.viewangles[PITCH] = -short_to_angle(delta_pitch);
    }

    /// Activate mouse look (`IN_MLookDown`).
    pub fn mlook_down(&mut self) {
        self.in_mlooking = true;
    }

    /// Release mouse look and re-center pitch if `freelook` is disabled (`IN_MLookUp`).
    pub fn mlook_up(&mut self, delta_pitch: i32, settings: &InputSettings) {
        self.in_mlooking = false;
        if !settings.freelook {
            self.center_view(delta_pitch);
        }
    }

    /// Dispatch a standard Quake III `+/-` button console command (`CL_InitInput` bindings).
    ///
    /// Returns `true` if `command` matched a known input button command.
    pub fn execute_button_command(
        &mut self,
        command: &str,
        key: Option<i32>,
        time_msec: u32,
        frame_msec: u32,
    ) -> bool {
        let Some((prefix, name)) = command.split_at_checked(1) else {
            return false;
        };
        let is_down = match prefix {
            "+" => true,
            "-" => false,
            _ => return false,
        };

        let button = match name {
            "moveup" => &mut self.in_up,
            "movedown" => &mut self.in_down,
            "left" => &mut self.in_left,
            "right" => &mut self.in_right,
            "forward" => &mut self.in_forward,
            "back" => &mut self.in_back,
            "lookup" => &mut self.in_lookup,
            "lookdown" => &mut self.in_lookdown,
            "strafe" => &mut self.in_strafe,
            "moveleft" => &mut self.in_moveleft,
            "moveright" => &mut self.in_moveright,
            "speed" => &mut self.in_speed,
            "attack" | "button0" => &mut self.in_buttons[0],
            "button1" => &mut self.in_buttons[1],
            "button2" => &mut self.in_buttons[2],
            "button3" => &mut self.in_buttons[3],
            "button4" => &mut self.in_buttons[4],
            "button5" => &mut self.in_buttons[5],
            "button6" => &mut self.in_buttons[6],
            "button7" => &mut self.in_buttons[7],
            "button8" => &mut self.in_buttons[8],
            "button9" => &mut self.in_buttons[9],
            "button10" => &mut self.in_buttons[10],
            "button11" => &mut self.in_buttons[11],
            "button12" => &mut self.in_buttons[12],
            "button13" => &mut self.in_buttons[13],
            "button14" => &mut self.in_buttons[14],
            "button15" => &mut self.in_buttons[15],
            _ => return false,
        };

        if is_down {
            button.key_down(key, time_msec);
        } else {
            button.key_up(key, time_msec, frame_msec);
        }
        true
    }

    /// Apply keyboard turn/look angle changes (`CL_AdjustAngles`).
    ///
    /// Uses `self.frame_time` when explicitly updated by the caller; otherwise
    /// advances `self.frame_time` by `frame_msec.max(1)` so consecutive calls
    /// with `0`-timestamped keys integrate smoothly.
    pub fn adjust_angles(&mut self, frame_msec: i32, settings: &InputSettings) {
        let clamped_msec = frame_msec.max(MIN_FRAME_MSEC);
        let msec_u32 = clamped_msec.cast_unsigned();
        let frame_time = if self.frame_time == self.old_frame_time {
            self.frame_time = self.frame_time.wrapping_add(msec_u32);
            self.frame_time
        } else {
            self.frame_time
        };
        self.adjust_angles_at(frame_time, clamped_msec, settings);
        self.old_frame_time = frame_time;
    }

    fn adjust_angles_at(&mut self, frame_time: u32, frame_msec: i32, settings: &InputSettings) {
        let msec_u32 = frame_msec.max(MIN_FRAME_MSEC).cast_unsigned();

        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "CL_AdjustAngles computes 0.001 * frametime in f64 before narrowing to f32"
        )]
        let speed = if self.in_speed.active {
            (0.001_f64 * f64::from(frame_msec) * f64::from(settings.cl_anglespeedkey)) as f32
        } else {
            (0.001_f64 * f64::from(frame_msec)) as f32
        };

        if !self.in_strafe.active {
            let right = self.in_right.key_state(frame_time, msec_u32);
            let left = self.in_left.key_state(frame_time, msec_u32);
            self.viewangles[YAW] -= speed * settings.cl_yawspeed * right;
            self.viewangles[YAW] += speed * settings.cl_yawspeed * left;
        }

        let lookup = self.in_lookup.key_state(frame_time, msec_u32);
        let lookdown = self.in_lookdown.key_state(frame_time, msec_u32);
        self.viewangles[PITCH] -= speed * settings.cl_pitchspeed * lookup;
        self.viewangles[PITCH] += speed * settings.cl_pitchspeed * lookdown;
    }

    /// Apply relative mouse movement to view angles (or pending move axes when
    /// strafing / freelook is disabled), including 2-frame `m_filter` smoothing,
    /// optional mouse acceleration, FOV sensitivity scaling, and single-frame
    /// pitch-wrap protection (`CL_MouseMove`).
    pub fn mouse_move(
        &mut self,
        dx: i32,
        dy: i32,
        frame_msec: i32,
        fov_sensitivity: f32,
        settings: &InputSettings,
    ) {
        let active_idx = self.mouse_index & 1;
        self.mouse_dx[active_idx] = self.mouse_dx[active_idx].wrapping_add(dx);
        self.mouse_dy[active_idx] = self.mouse_dy[active_idx].wrapping_add(dy);

        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "CL_MouseMove converts integer mouse deltas to single-precision float"
        )]
        let (mut mx, mut my) = if settings.m_filter {
            (
                (self.mouse_dx[0].wrapping_add(self.mouse_dx[1]) as f32) * 0.5_f32,
                (self.mouse_dy[0].wrapping_add(self.mouse_dy[1]) as f32) * 0.5_f32,
            )
        } else {
            (
                self.mouse_dx[active_idx] as f32,
                self.mouse_dy[active_idx] as f32,
            )
        };

        self.mouse_index = active_idx ^ 1;
        self.mouse_dx[self.mouse_index] = 0;
        self.mouse_dy[self.mouse_index] = 0;
        self.mouse_state = MouseFrameState::AppliedThisFrame;

        if mx == 0.0_f32 && my == 0.0_f32 {
            return;
        }

        let clamped_msec = frame_msec.max(MIN_FRAME_MSEC);
        #[expect(
            clippy::as_conversions,
            clippy::cast_precision_loss,
            reason = "CL_MouseMove divides mouse displacement by (float)frame_msec"
        )]
        let frame_msec_f = clamped_msec as f32;

        if settings.cl_mouse_accel == 0.0_f32 {
            mx *= settings.sensitivity;
            my *= settings.sensitivity;
        } else if settings.cl_mouse_accel_style == 0 {
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                reason = "C CL_MouseMove calls double sqrt then narrows rate to float"
            )]
            let rate = ((f64::from(mx) * f64::from(mx) + f64::from(my) * f64::from(my)).sqrt()
                / f64::from(frame_msec_f)) as f32;
            let accel_sensitivity = settings.sensitivity + rate * settings.cl_mouse_accel;
            mx *= accel_sensitivity;
            my *= accel_sensitivity;
        } else {
            let offset = settings
                .cl_mouse_accel_offset
                .clamp(0.001_f32, 50_000.0_f32);
            let rate_x = mx.abs() / frame_msec_f;
            let rate_y = my.abs() / frame_msec_f;
            let power_x = (rate_x / offset).powf(settings.cl_mouse_accel);
            let power_y = (rate_y / offset).powf(settings.cl_mouse_accel);
            let signed_pow_x = if mx < 0.0_f32 { -power_x } else { power_x };
            let signed_pow_y = if my < 0.0_f32 { -power_y } else { power_y };
            mx = settings.sensitivity * (mx + signed_pow_x * offset);
            my = settings.sensitivity * (my + signed_pow_y * offset);
        }

        mx *= fov_sensitivity;
        my *= fov_sensitivity;

        let old_pitch = self.viewangles[PITCH];

        if self.in_strafe.active {
            self.pending_mouse_right += settings.m_side * mx;
        } else {
            self.viewangles[YAW] -= settings.m_yaw * mx;
        }

        if (self.in_mlooking || settings.freelook) && !self.in_strafe.active {
            self.viewangles[PITCH] += settings.m_pitch * my;
        } else {
            self.pending_mouse_forward -= settings.m_forward * my;
        }

        clamp_pitch_delta(&mut self.viewangles[PITCH], old_pitch);
    }

    /// Build a complete `UserCmd` for the current frame, update `viewangles`,
    /// increment `cmd_number`, and store the command in the `CMD_BACKUP` ring
    /// buffer (`CL_CreateNewCommands` + `CL_CreateCmd` + `CL_CmdButtons` +
    /// `CL_KeyMove` + `CL_FinishMove`).
    pub fn create_cmd(
        &mut self,
        server_time: i32,
        frame_msec: i32,
        weapon: u8,
        settings: &InputSettings,
    ) -> UserCmd {
        let clamped_msec = clamp_frame_msec(frame_msec);
        let msec_u32 = clamped_msec.cast_unsigned();
        let frame_time = self.resolve_frame_time(server_time, msec_u32);
        let old_angles = self.viewangles;

        // Keyboard angle adjustments (CL_AdjustAngles).
        self.adjust_angles_at(frame_time, clamped_msec, settings);

        let mut cmd = UserCmd::default();

        // Action button bits (CL_CmdButtons).
        self.cmd_buttons(&mut cmd);

        // Keyboard movement axes and BUTTON_WALKING (CL_KeyMove).
        self.key_move_at(&mut cmd, frame_time, msec_u32, settings);

        // Drain any raw mouse events queued via mouse_event (or 2nd-frame m_filter tail).
        match self.mouse_state {
            MouseFrameState::EventQueued => {
                self.mouse_move(0, 0, clamped_msec, self.cgame_sensitivity, settings);
            }
            MouseFrameState::Idle => {
                let has_filtered_tail = settings.m_filter
                    && (self.mouse_dx[0] != 0
                        || self.mouse_dx[1] != 0
                        || self.mouse_dy[0] != 0
                        || self.mouse_dy[1] != 0);
                if has_filtered_tail {
                    self.mouse_move(0, 0, clamped_msec, self.cgame_sensitivity, settings);
                }
            }
            MouseFrameState::AppliedThisFrame => {}
        }
        self.mouse_state = MouseFrameState::Idle;

        // Apply any pending mouse forward/right movement (strafe / non-freelook).
        if self.pending_mouse_right != 0.0_f32 {
            cmd.right_move = clamp_move_axis(add_float_to_axis(
                i32::from(cmd.right_move),
                self.pending_mouse_right,
            ));
            self.pending_mouse_right = 0.0;
        }
        if self.pending_mouse_forward != 0.0_f32 {
            cmd.forward_move = clamp_move_axis(add_float_to_axis(
                i32::from(cmd.forward_move),
                self.pending_mouse_forward,
            ));
            self.pending_mouse_forward = 0.0;
        }

        // Prevent single-frame pitch wraparound (CL_CreateCmd).
        clamp_pitch_delta(&mut self.viewangles[PITCH], old_angles[PITCH]);

        // Pack final metadata and 16-bit wire angles (CL_FinishMove).
        cmd.weapon = weapon;
        cmd.server_time = server_time;
        cmd.angles = [
            angle_to_short(self.viewangles[PITCH]),
            angle_to_short(self.viewangles[YAW]),
            angle_to_short(self.viewangles[ROLL]),
        ];

        // Advance command sequence and store in 64-entry ring buffer.
        self.old_frame_time = frame_time;
        self.cmd_number = self.cmd_number.wrapping_add(1);
        let slot = cmd_slot(self.cmd_number);
        self.cmds[slot] = cmd;

        cmd
    }

    fn resolve_frame_time(&mut self, server_time: i32, clamped_msec: u32) -> u32 {
        if self.frame_time != self.old_frame_time {
            return self.frame_time;
        }
        let server_u32 = server_time.cast_unsigned();
        if server_time > 0 && server_u32 != self.old_frame_time {
            self.frame_time = server_u32;
        } else {
            self.frame_time = self.frame_time.wrapping_add(clamped_msec);
        }
        self.frame_time
    }

    fn cmd_buttons(&mut self, cmd: &mut UserCmd) {
        for (i, button) in self.in_buttons.iter_mut().take(CMD_BUTTON_BITS).enumerate() {
            if button.active || button.was_pressed {
                cmd.buttons |= 1_i32 << i;
            }
            button.was_pressed = false;
        }

        if self.key_catcher != 0 {
            cmd.buttons |= BUTTON_TALK;
        }

        if self.any_key_down && self.key_catcher == 0 {
            cmd.buttons |= BUTTON_ANY;
        }
    }

    fn key_move_at(
        &mut self,
        cmd: &mut UserCmd,
        frame_time: u32,
        frame_msec: u32,
        settings: &InputSettings,
    ) {
        let movespeed = if self.in_speed.active ^ settings.cl_run {
            cmd.buttons &= !BUTTON_WALKING;
            127_i32
        } else {
            cmd.buttons |= BUTTON_WALKING;
            64_i32
        };

        let mut forward = 0_i32;
        let mut side = 0_i32;
        let mut up = 0_i32;

        if self.in_strafe.active {
            side = add_scaled_axis(
                side,
                movespeed,
                self.in_right.key_state(frame_time, frame_msec),
            );
            side = add_scaled_axis(
                side,
                -movespeed,
                self.in_left.key_state(frame_time, frame_msec),
            );
        }

        side = add_scaled_axis(
            side,
            movespeed,
            self.in_moveright.key_state(frame_time, frame_msec),
        );
        side = add_scaled_axis(
            side,
            -movespeed,
            self.in_moveleft.key_state(frame_time, frame_msec),
        );

        up = add_scaled_axis(up, movespeed, self.in_up.key_state(frame_time, frame_msec));
        up = add_scaled_axis(
            up,
            -movespeed,
            self.in_down.key_state(frame_time, frame_msec),
        );

        forward = add_scaled_axis(
            forward,
            movespeed,
            self.in_forward.key_state(frame_time, frame_msec),
        );
        forward = add_scaled_axis(
            forward,
            -movespeed,
            self.in_back.key_state(frame_time, frame_msec),
        );

        cmd.forward_move = clamp_move_axis(forward);
        cmd.right_move = clamp_move_axis(side);
        cmd.up_move = clamp_move_axis(up);
    }

    /// Compute the delta-compression XOR key used by `CL_WritePacket` and
    /// `SV_UserMove`:
    /// `checksum_feed ^ message_acknowledge ^ MSG_HashKey(last_server_command, 32)`.
    #[must_use]
    pub fn usercmd_key(&self, message_acknowledge: i32) -> i32 {
        self.checksum_feed
            ^ message_acknowledge
            ^ hash_key(self.last_server_command.as_bytes(), HASH_KEY_MAXLEN)
    }

    /// Serialize a Quake III client command packet (`CL_WritePacket` +
    /// `CL_Netchan_Transmit`'s trailing `CLC_EOF`).
    ///
    /// Wire layout (Huffman-compressed bitstream):
    /// 1. `server_id` (`i32`, 32 bits)
    /// 2. `message_acknowledge` (`i32`, 32 bits)
    /// 3. `reliable_acknowledge` (`i32`, 32 bits)
    /// 4. Zero or more `(CLC_CLIENTCOMMAND, sequence: i32, text: string)` entries
    /// 5. If at least one `UserCmd` is available and `packet_count > 0`:
    ///    - `CLC_MOVE` or `CLC_MOVENODELTA` (8 bits)
    ///    - `count` (`1..=MAX_PACKET_USERCMDS`, 8 bits)
    ///    - `count` delta-encoded `UserCmd`s via `Msg::write_delta_usercmd_key`
    ///      from oldest to newest ending at `self.cmd_number`, XOR-keyed with
    ///      [`Self::usercmd_key`]
    /// 6. `CLC_EOF` (8 bits)
    ///
    /// # Errors
    ///
    /// Returns [`MsgError::CopyTooSmall`] if the serialized message overflows
    /// `MAX_MSGLEN` bytes.
    pub fn write_move_packet(
        &self,
        server_id: i32,
        message_acknowledge: i32,
        reliable_acknowledge: i32,
        reliable_cmds: &[(i32, &str)],
        packet_count: usize,
        delta_mode: MoveDeltaMode,
    ) -> Result<Vec<u8>, MsgError> {
        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();

        msg.write_long(server_id);
        msg.write_long(message_acknowledge);
        msg.write_long(reliable_acknowledge);

        for &(seq, text) in reliable_cmds {
            msg.write_byte(CLC_CLIENTCOMMAND);
            msg.write_long(seq);
            msg.write_string(text);
        }

        let available = usize::try_from(self.cmd_number)
            .unwrap_or(0)
            .min(CMD_BACKUP);
        let count = packet_count.min(MAX_PACKET_USERCMDS).min(available);

        if count >= 1 {
            msg.write_byte(delta_mode.opcode());
            let count_i32 = i32::try_from(count).unwrap_or(0);
            msg.write_byte(count_i32);

            let key = self.usercmd_key(message_acknowledge);
            let mut old_cmd = UserCmd::default();

            for i in 0..count {
                let offset = i32::try_from(i).unwrap_or(0);
                let cmd_num = self
                    .cmd_number
                    .wrapping_sub(count_i32)
                    .wrapping_add(offset)
                    .wrapping_add(1);
                let cmd = self.cmds[cmd_slot(cmd_num)];
                msg.write_delta_usercmd_key(key, &old_cmd, &cmd);
                old_cmd = cmd;
            }
        }

        msg.write_byte(CLC_EOF);

        if msg.overflowed() {
            return Err(MsgError::CopyTooSmall {
                length: MAX_MSGLEN,
                cursize: usize::try_from(msg.cursize()).unwrap_or(MAX_MSGLEN),
            });
        }

        let cursize = usize::try_from(msg.cursize()).unwrap_or(0);
        Ok(msg.data()[..cursize].to_vec())
    }

    /// Look up a previously generated `UserCmd` by its sequence number (`CL_GetUserCmd`).
    ///
    /// Returns `None` if `cmd_number` has not been created yet (`<= 0` or
    /// `> self.cmd_number`) or has already been overwritten in the 64-entry ring
    /// buffer (`<= self.cmd_number - CMD_BACKUP`).
    #[must_use]
    pub fn get_user_cmd(&self, cmd_number: i32) -> Option<UserCmd> {
        if cmd_number <= 0 || cmd_number > self.cmd_number {
            return None;
        }
        if cmd_number <= self.cmd_number.saturating_sub(CMD_BACKUP_I32) {
            return None;
        }
        Some(self.cmds[cmd_slot(cmd_number)])
    }

    /// Record that all commands up to `self.cmd_number` have been sent.
    pub fn mark_packet_sent(&mut self) {
        self.old_packet_cmd_num = self.cmd_number;
    }

    /// Return the number of commands created since `old_packet_cmd_num`,
    /// clamped to `0..=MAX_PACKET_USERCMDS`.
    #[must_use]
    pub fn pending_cmd_count(&self) -> usize {
        let delta = self.cmd_number.saturating_sub(self.old_packet_cmd_num);
        let max_i32 = i32::try_from(MAX_PACKET_USERCMDS).unwrap_or(32);
        usize::try_from(delta.clamp(0, max_i32)).unwrap_or(0)
    }
}

fn cmd_slot(cmd_number: i32) -> usize {
    usize::try_from(cmd_number & CMD_MASK_I32).unwrap_or(0)
}

fn clamp_pitch_delta(pitch: &mut f32, old_pitch: f32) {
    if *pitch - old_pitch > MAX_PITCH_DELTA_PER_FRAME {
        *pitch = old_pitch + MAX_PITCH_DELTA_PER_FRAME;
    } else if old_pitch - *pitch > MAX_PITCH_DELTA_PER_FRAME {
        *pitch = old_pitch - MAX_PITCH_DELTA_PER_FRAME;
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "CL_KeyMove accumulates float movespeed*fraction into an int with C truncation"
)]
fn add_scaled_axis(axis: i32, signed_movespeed: i32, key_fraction: f32) -> i32 {
    ((axis as f32) + (signed_movespeed as f32) * key_fraction) as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "CL_MouseMove adds float mouse movement to int axis with C truncation"
)]
fn add_float_to_axis(axis: i32, delta: f32) -> i32 {
    ((axis as f32) + delta) as i32
}
