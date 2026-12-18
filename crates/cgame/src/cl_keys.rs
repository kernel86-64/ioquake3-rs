//! Client key codes, binding table, command parsing, and key-event routing
//! (`code/client/keycodes.h` and `code/client/cl_keys.c`).

use std::fmt::Write as _;

/// `K_TAB` — Tab key.
pub const K_TAB: i32 = 9;
/// `K_ENTER` — Return / Enter key.
pub const K_ENTER: i32 = 13;
/// `K_ESCAPE` — Escape key.
pub const K_ESCAPE: i32 = 27;
/// `K_SPACE` — Space bar.
pub const K_SPACE: i32 = 32;
/// `K_BACKSPACE` — Backspace key.
pub const K_BACKSPACE: i32 = 127;

/// `K_COMMAND` — Command / Meta key.
pub const K_COMMAND: i32 = 128;
/// `K_CAPSLOCK` — Caps Lock key.
pub const K_CAPSLOCK: i32 = 129;
/// `K_POWER` — Power key.
pub const K_POWER: i32 = 130;
/// `K_PAUSE` — Pause / Break key.
pub const K_PAUSE: i32 = 131;

/// `K_UPARROW` — Up arrow key.
pub const K_UPARROW: i32 = 132;
/// `K_DOWNARROW` — Down arrow key.
pub const K_DOWNARROW: i32 = 133;
/// `K_LEFTARROW` — Left arrow key.
pub const K_LEFTARROW: i32 = 134;
/// `K_RIGHTARROW` — Right arrow key.
pub const K_RIGHTARROW: i32 = 135;

/// `K_ALT` — Alt modifier key.
pub const K_ALT: i32 = 136;
/// `K_CTRL` — Control modifier key.
pub const K_CTRL: i32 = 137;
/// `K_SHIFT` — Shift modifier key.
pub const K_SHIFT: i32 = 138;
/// `K_INS` — Insert key.
pub const K_INS: i32 = 139;
/// `K_DEL` — Delete key.
pub const K_DEL: i32 = 140;
/// `K_PGDN` — Page Down key.
pub const K_PGDN: i32 = 141;
/// `K_PGUP` — Page Up key.
pub const K_PGUP: i32 = 142;
/// `K_HOME` — Home key.
pub const K_HOME: i32 = 143;
/// `K_END` — End key.
pub const K_END: i32 = 144;

/// `K_F1` — Function key 1.
pub const K_F1: i32 = 145;
/// `K_F2` — Function key 2.
pub const K_F2: i32 = 146;
/// `K_F3` — Function key 3.
pub const K_F3: i32 = 147;
/// `K_F4` — Function key 4.
pub const K_F4: i32 = 148;
/// `K_F5` — Function key 5.
pub const K_F5: i32 = 149;
/// `K_F6` — Function key 6.
pub const K_F6: i32 = 150;
/// `K_F7` — Function key 7.
pub const K_F7: i32 = 151;
/// `K_F8` — Function key 8.
pub const K_F8: i32 = 152;
/// `K_F9` — Function key 9.
pub const K_F9: i32 = 153;
/// `K_F10` — Function key 10.
pub const K_F10: i32 = 154;
/// `K_F11` — Function key 11.
pub const K_F11: i32 = 155;
/// `K_F12` — Function key 12.
pub const K_F12: i32 = 156;
/// `K_F13` — Function key 13.
pub const K_F13: i32 = 157;
/// `K_F14` — Function key 14.
pub const K_F14: i32 = 158;
/// `K_F15` — Function key 15.
pub const K_F15: i32 = 159;

/// `K_KP_HOME` — Keypad 7 / Home.
pub const K_KP_HOME: i32 = 160;
/// `K_KP_UPARROW` — Keypad 8 / Up.
pub const K_KP_UPARROW: i32 = 161;
/// `K_KP_PGUP` — Keypad 9 / Page Up.
pub const K_KP_PGUP: i32 = 162;
/// `K_KP_LEFTARROW` — Keypad 4 / Left.
pub const K_KP_LEFTARROW: i32 = 163;
/// `K_KP_5` — Keypad 5.
pub const K_KP_5: i32 = 164;
/// `K_KP_RIGHTARROW` — Keypad 6 / Right.
pub const K_KP_RIGHTARROW: i32 = 165;
/// `K_KP_END` — Keypad 1 / End.
pub const K_KP_END: i32 = 166;
/// `K_KP_DOWNARROW` — Keypad 2 / Down.
pub const K_KP_DOWNARROW: i32 = 167;
/// `K_KP_PGDN` — Keypad 3 / Page Down.
pub const K_KP_PGDN: i32 = 168;
/// `K_KP_ENTER` — Keypad Enter.
pub const K_KP_ENTER: i32 = 169;
/// `K_KP_INS` — Keypad 0 / Insert.
pub const K_KP_INS: i32 = 170;
/// `K_KP_DEL` — Keypad Period / Delete.
pub const K_KP_DEL: i32 = 171;
/// `K_KP_SLASH` — Keypad Divide (`/`).
pub const K_KP_SLASH: i32 = 172;
/// `K_KP_MINUS` — Keypad Minus (`-`).
pub const K_KP_MINUS: i32 = 173;
/// `K_KP_PLUS` — Keypad Plus (`+`).
pub const K_KP_PLUS: i32 = 174;
/// `K_KP_NUMLOCK` — Keypad Num Lock.
pub const K_KP_NUMLOCK: i32 = 175;
/// `K_KP_STAR` — Keypad Multiply (`*`).
pub const K_KP_STAR: i32 = 176;
/// `K_KP_EQUALS` — Keypad Equals (`=`).
pub const K_KP_EQUALS: i32 = 177;

/// `K_MOUSE1` — Primary mouse button.
pub const K_MOUSE1: i32 = 178;
/// `K_MOUSE2` — Secondary mouse button.
pub const K_MOUSE2: i32 = 179;
/// `K_MOUSE3` — Middle mouse button.
pub const K_MOUSE3: i32 = 180;
/// `K_MOUSE4` — Mouse button 4.
pub const K_MOUSE4: i32 = 181;
/// `K_MOUSE5` — Mouse button 5.
pub const K_MOUSE5: i32 = 182;

/// `K_MWHEELDOWN` — Mouse wheel scroll down.
pub const K_MWHEELDOWN: i32 = 183;
/// `K_MWHEELUP` — Mouse wheel scroll up.
pub const K_MWHEELUP: i32 = 184;

/// `K_JOY1` — Joystick button 1.
pub const K_JOY1: i32 = 185;
/// `K_JOY2` — Joystick button 2.
pub const K_JOY2: i32 = 186;
/// `K_JOY3` — Joystick button 3.
pub const K_JOY3: i32 = 187;
/// `K_JOY4` — Joystick button 4.
pub const K_JOY4: i32 = 188;
/// `K_JOY5` — Joystick button 5.
pub const K_JOY5: i32 = 189;
/// `K_JOY6` — Joystick button 6.
pub const K_JOY6: i32 = 190;
/// `K_JOY7` — Joystick button 7.
pub const K_JOY7: i32 = 191;
/// `K_JOY8` — Joystick button 8.
pub const K_JOY8: i32 = 192;
/// `K_JOY9` — Joystick button 9.
pub const K_JOY9: i32 = 193;
/// `K_JOY10` — Joystick button 10.
pub const K_JOY10: i32 = 194;
/// `K_JOY11` — Joystick button 11.
pub const K_JOY11: i32 = 195;
/// `K_JOY12` — Joystick button 12.
pub const K_JOY12: i32 = 196;
/// `K_JOY13` — Joystick button 13.
pub const K_JOY13: i32 = 197;
/// `K_JOY14` — Joystick button 14.
pub const K_JOY14: i32 = 198;
/// `K_JOY15` — Joystick button 15.
pub const K_JOY15: i32 = 199;
/// `K_JOY16` — Joystick button 16.
pub const K_JOY16: i32 = 200;
/// `K_JOY17` — Joystick button 17.
pub const K_JOY17: i32 = 201;
/// `K_JOY18` — Joystick button 18.
pub const K_JOY18: i32 = 202;
/// `K_JOY19` — Joystick button 19.
pub const K_JOY19: i32 = 203;
/// `K_JOY20` — Joystick button 20.
pub const K_JOY20: i32 = 204;
/// `K_JOY21` — Joystick button 21.
pub const K_JOY21: i32 = 205;
/// `K_JOY22` — Joystick button 22.
pub const K_JOY22: i32 = 206;
/// `K_JOY23` — Joystick button 23.
pub const K_JOY23: i32 = 207;
/// `K_JOY24` — Joystick button 24.
pub const K_JOY24: i32 = 208;
/// `K_JOY25` — Joystick button 25.
pub const K_JOY25: i32 = 209;
/// `K_JOY26` — Joystick button 26.
pub const K_JOY26: i32 = 210;
/// `K_JOY27` — Joystick button 27.
pub const K_JOY27: i32 = 211;
/// `K_JOY28` — Joystick button 28.
pub const K_JOY28: i32 = 212;
/// `K_JOY29` — Joystick button 29.
pub const K_JOY29: i32 = 213;
/// `K_JOY30` — Joystick button 30.
pub const K_JOY30: i32 = 214;
/// `K_JOY31` — Joystick button 31.
pub const K_JOY31: i32 = 215;
/// `K_JOY32` — Joystick button 32.
pub const K_JOY32: i32 = 216;

/// `K_AUX1` — Auxiliary button 1.
pub const K_AUX1: i32 = 217;
/// `K_AUX2` — Auxiliary button 2.
pub const K_AUX2: i32 = 218;
/// `K_AUX3` — Auxiliary button 3.
pub const K_AUX3: i32 = 219;
/// `K_AUX4` — Auxiliary button 4.
pub const K_AUX4: i32 = 220;
/// `K_AUX5` — Auxiliary button 5.
pub const K_AUX5: i32 = 221;
/// `K_AUX6` — Auxiliary button 6.
pub const K_AUX6: i32 = 222;
/// `K_AUX7` — Auxiliary button 7.
pub const K_AUX7: i32 = 223;
/// `K_AUX8` — Auxiliary button 8.
pub const K_AUX8: i32 = 224;
/// `K_AUX9` — Auxiliary button 9.
pub const K_AUX9: i32 = 225;
/// `K_AUX10` — Auxiliary button 10.
pub const K_AUX10: i32 = 226;
/// `K_AUX11` — Auxiliary button 11.
pub const K_AUX11: i32 = 227;
/// `K_AUX12` — Auxiliary button 12.
pub const K_AUX12: i32 = 228;
/// `K_AUX13` — Auxiliary button 13.
pub const K_AUX13: i32 = 229;
/// `K_AUX14` — Auxiliary button 14.
pub const K_AUX14: i32 = 230;
/// `K_AUX15` — Auxiliary button 15.
pub const K_AUX15: i32 = 231;
/// `K_AUX16` — Auxiliary button 16.
pub const K_AUX16: i32 = 232;

/// `K_WORLD_0` — First international/world keycode (`K_WORLD_0`..=`K_WORLD_95`).
pub const K_WORLD_0: i32 = 233;
/// `K_WORLD_95` — Last international/world keycode (`K_WORLD_0 + 95`).
pub const K_WORLD_95: i32 = 328;

/// `K_SUPER` — Super / Windows key (named `"WINDOWS"` in `keynames`).
pub const K_SUPER: i32 = 329;
/// `K_COMPOSE` — Compose key.
pub const K_COMPOSE: i32 = 330;
/// `K_MODE` — Mode switch key.
pub const K_MODE: i32 = 331;
/// `K_HELP` — Help key.
pub const K_HELP: i32 = 332;
/// `K_PRINT` — Print Screen key.
pub const K_PRINT: i32 = 333;
/// `K_SYSREQ` — `SysReq` key.
pub const K_SYSREQ: i32 = 334;
/// `K_SCROLLOCK` — Scroll Lock key.
pub const K_SCROLLOCK: i32 = 335;
/// `K_BREAK` — Break key.
pub const K_BREAK: i32 = 336;
/// `K_MENU` — Context Menu key.
pub const K_MENU: i32 = 337;
/// `K_EURO` — Euro currency key.
pub const K_EURO: i32 = 338;
/// `K_UNDO` — Undo key.
pub const K_UNDO: i32 = 339;

/// `K_PAD0_A` — Gamepad A button.
pub const K_PAD0_A: i32 = 340;
/// `K_PAD0_B` — Gamepad B button.
pub const K_PAD0_B: i32 = 341;
/// `K_PAD0_X` — Gamepad X button.
pub const K_PAD0_X: i32 = 342;
/// `K_PAD0_Y` — Gamepad Y button.
pub const K_PAD0_Y: i32 = 343;
/// `K_PAD0_BACK` — Gamepad Back button.
pub const K_PAD0_BACK: i32 = 344;
/// `K_PAD0_GUIDE` — Gamepad Guide button.
pub const K_PAD0_GUIDE: i32 = 345;
/// `K_PAD0_START` — Gamepad Start button.
pub const K_PAD0_START: i32 = 346;
/// `K_PAD0_LEFTSTICK_CLICK` — Gamepad left stick press.
pub const K_PAD0_LEFTSTICK_CLICK: i32 = 347;
/// `K_PAD0_RIGHTSTICK_CLICK` — Gamepad right stick press.
pub const K_PAD0_RIGHTSTICK_CLICK: i32 = 348;
/// `K_PAD0_LEFTSHOULDER` — Gamepad left shoulder button.
pub const K_PAD0_LEFTSHOULDER: i32 = 349;
/// `K_PAD0_RIGHTSHOULDER` — Gamepad right shoulder button.
pub const K_PAD0_RIGHTSHOULDER: i32 = 350;
/// `K_PAD0_DPAD_UP` — Gamepad D-pad up.
pub const K_PAD0_DPAD_UP: i32 = 351;
/// `K_PAD0_DPAD_DOWN` — Gamepad D-pad down.
pub const K_PAD0_DPAD_DOWN: i32 = 352;
/// `K_PAD0_DPAD_LEFT` — Gamepad D-pad left.
pub const K_PAD0_DPAD_LEFT: i32 = 353;
/// `K_PAD0_DPAD_RIGHT` — Gamepad D-pad right.
pub const K_PAD0_DPAD_RIGHT: i32 = 354;
/// `K_PAD0_LEFTSTICK_LEFT` — Gamepad left stick left.
pub const K_PAD0_LEFTSTICK_LEFT: i32 = 355;
/// `K_PAD0_LEFTSTICK_RIGHT` — Gamepad left stick right.
pub const K_PAD0_LEFTSTICK_RIGHT: i32 = 356;
/// `K_PAD0_LEFTSTICK_UP` — Gamepad left stick up.
pub const K_PAD0_LEFTSTICK_UP: i32 = 357;
/// `K_PAD0_LEFTSTICK_DOWN` — Gamepad left stick down.
pub const K_PAD0_LEFTSTICK_DOWN: i32 = 358;
/// `K_PAD0_RIGHTSTICK_LEFT` — Gamepad right stick left.
pub const K_PAD0_RIGHTSTICK_LEFT: i32 = 359;
/// `K_PAD0_RIGHTSTICK_RIGHT` — Gamepad right stick right.
pub const K_PAD0_RIGHTSTICK_RIGHT: i32 = 360;
/// `K_PAD0_RIGHTSTICK_UP` — Gamepad right stick up.
pub const K_PAD0_RIGHTSTICK_UP: i32 = 361;
/// `K_PAD0_RIGHTSTICK_DOWN` — Gamepad right stick down.
pub const K_PAD0_RIGHTSTICK_DOWN: i32 = 362;
/// `K_PAD0_LEFTTRIGGER` — Gamepad left trigger.
pub const K_PAD0_LEFTTRIGGER: i32 = 363;
/// `K_PAD0_RIGHTTRIGGER` — Gamepad right trigger.
pub const K_PAD0_RIGHTTRIGGER: i32 = 364;
/// `K_PAD0_MISC1` — Gamepad Misc1 button.
pub const K_PAD0_MISC1: i32 = 365;
/// `K_PAD0_PADDLE1` — Gamepad Paddle 1.
pub const K_PAD0_PADDLE1: i32 = 366;
/// `K_PAD0_PADDLE2` — Gamepad Paddle 2.
pub const K_PAD0_PADDLE2: i32 = 367;
/// `K_PAD0_PADDLE3` — Gamepad Paddle 3.
pub const K_PAD0_PADDLE3: i32 = 368;
/// `K_PAD0_PADDLE4` — Gamepad Paddle 4.
pub const K_PAD0_PADDLE4: i32 = 369;
/// `K_PAD0_TOUCHPAD` — Gamepad touchpad press.
pub const K_PAD0_TOUCHPAD: i32 = 370;

/// `K_CONSOLE` — Pseudo-key that toggles the drop-down console.
pub const K_CONSOLE: i32 = 371;

/// `MAX_KEYS` — Total number of key slots in `code/client/keycodes.h` (`K_CONSOLE + 1`).
pub const MAX_KEYS: usize = 372;

/// `K_LAST_KEY` — Legacy Quake III maximum key count retained for mod compatibility.
pub const K_LAST_KEY: i32 = 256;

/// `K_CHAR_FLAG` — Bit OR'd into character events forwarded to the UI VM.
pub const K_CHAR_FLAG: i32 = 1024;

/// `KEYCATCH_CONSOLE` — Drop-down console captures keyboard input.
pub const KEYCATCH_CONSOLE: i32 = 0x0001;
/// `KEYCATCH_UI` — User interface VM captures keyboard input.
pub const KEYCATCH_UI: i32 = 0x0002;
/// `KEYCATCH_MESSAGE` — In-game talk/chat field captures keyboard input.
pub const KEYCATCH_MESSAGE: i32 = 0x0004;
/// `KEYCATCH_CGAME` — Client-game VM captures keyboard input.
pub const KEYCATCH_CGAME: i32 = 0x0008;

const MAX_KEYS_I32: i32 = 372;

/// Canonical named key table (`keynames[]` in `code/client/cl_keys.c`).
pub const KEY_NAMES: &[(&str, i32)] = &[
    ("TAB", K_TAB),
    ("ENTER", K_ENTER),
    ("ESCAPE", K_ESCAPE),
    ("SPACE", K_SPACE),
    ("BACKSPACE", K_BACKSPACE),
    ("UPARROW", K_UPARROW),
    ("DOWNARROW", K_DOWNARROW),
    ("LEFTARROW", K_LEFTARROW),
    ("RIGHTARROW", K_RIGHTARROW),
    ("ALT", K_ALT),
    ("CTRL", K_CTRL),
    ("SHIFT", K_SHIFT),
    ("COMMAND", K_COMMAND),
    ("CAPSLOCK", K_CAPSLOCK),
    ("F1", K_F1),
    ("F2", K_F2),
    ("F3", K_F3),
    ("F4", K_F4),
    ("F5", K_F5),
    ("F6", K_F6),
    ("F7", K_F7),
    ("F8", K_F8),
    ("F9", K_F9),
    ("F10", K_F10),
    ("F11", K_F11),
    ("F12", K_F12),
    ("F13", K_F13),
    ("F14", K_F14),
    ("F15", K_F15),
    ("INS", K_INS),
    ("DEL", K_DEL),
    ("PGDN", K_PGDN),
    ("PGUP", K_PGUP),
    ("HOME", K_HOME),
    ("END", K_END),
    ("MOUSE1", K_MOUSE1),
    ("MOUSE2", K_MOUSE2),
    ("MOUSE3", K_MOUSE3),
    ("MOUSE4", K_MOUSE4),
    ("MOUSE5", K_MOUSE5),
    ("MWHEELUP", K_MWHEELUP),
    ("MWHEELDOWN", K_MWHEELDOWN),
    ("JOY1", K_JOY1),
    ("JOY2", K_JOY2),
    ("JOY3", K_JOY3),
    ("JOY4", K_JOY4),
    ("JOY5", K_JOY5),
    ("JOY6", K_JOY6),
    ("JOY7", K_JOY7),
    ("JOY8", K_JOY8),
    ("JOY9", K_JOY9),
    ("JOY10", K_JOY10),
    ("JOY11", K_JOY11),
    ("JOY12", K_JOY12),
    ("JOY13", K_JOY13),
    ("JOY14", K_JOY14),
    ("JOY15", K_JOY15),
    ("JOY16", K_JOY16),
    ("JOY17", K_JOY17),
    ("JOY18", K_JOY18),
    ("JOY19", K_JOY19),
    ("JOY20", K_JOY20),
    ("JOY21", K_JOY21),
    ("JOY22", K_JOY22),
    ("JOY23", K_JOY23),
    ("JOY24", K_JOY24),
    ("JOY25", K_JOY25),
    ("JOY26", K_JOY26),
    ("JOY27", K_JOY27),
    ("JOY28", K_JOY28),
    ("JOY29", K_JOY29),
    ("JOY30", K_JOY30),
    ("JOY31", K_JOY31),
    ("JOY32", K_JOY32),
    ("AUX1", K_AUX1),
    ("AUX2", K_AUX2),
    ("AUX3", K_AUX3),
    ("AUX4", K_AUX4),
    ("AUX5", K_AUX5),
    ("AUX6", K_AUX6),
    ("AUX7", K_AUX7),
    ("AUX8", K_AUX8),
    ("AUX9", K_AUX9),
    ("AUX10", K_AUX10),
    ("AUX11", K_AUX11),
    ("AUX12", K_AUX12),
    ("AUX13", K_AUX13),
    ("AUX14", K_AUX14),
    ("AUX15", K_AUX15),
    ("AUX16", K_AUX16),
    ("KP_HOME", K_KP_HOME),
    ("KP_UPARROW", K_KP_UPARROW),
    ("KP_PGUP", K_KP_PGUP),
    ("KP_LEFTARROW", K_KP_LEFTARROW),
    ("KP_5", K_KP_5),
    ("KP_RIGHTARROW", K_KP_RIGHTARROW),
    ("KP_END", K_KP_END),
    ("KP_DOWNARROW", K_KP_DOWNARROW),
    ("KP_PGDN", K_KP_PGDN),
    ("KP_ENTER", K_KP_ENTER),
    ("KP_INS", K_KP_INS),
    ("KP_DEL", K_KP_DEL),
    ("KP_SLASH", K_KP_SLASH),
    ("KP_MINUS", K_KP_MINUS),
    ("KP_PLUS", K_KP_PLUS),
    ("KP_NUMLOCK", K_KP_NUMLOCK),
    ("KP_STAR", K_KP_STAR),
    ("KP_EQUALS", K_KP_EQUALS),
    ("PAUSE", K_PAUSE),
    ("SEMICOLON", 59), // ASCII ';' (raw semicolon separates commands)
    ("WORLD_0", K_WORLD_0),
    ("WORLD_1", K_WORLD_0 + 1),
    ("WORLD_2", K_WORLD_0 + 2),
    ("WORLD_3", K_WORLD_0 + 3),
    ("WORLD_4", K_WORLD_0 + 4),
    ("WORLD_5", K_WORLD_0 + 5),
    ("WORLD_6", K_WORLD_0 + 6),
    ("WORLD_7", K_WORLD_0 + 7),
    ("WORLD_8", K_WORLD_0 + 8),
    ("WORLD_9", K_WORLD_0 + 9),
    ("WORLD_10", K_WORLD_0 + 10),
    ("WORLD_11", K_WORLD_0 + 11),
    ("WORLD_12", K_WORLD_0 + 12),
    ("WORLD_13", K_WORLD_0 + 13),
    ("WORLD_14", K_WORLD_0 + 14),
    ("WORLD_15", K_WORLD_0 + 15),
    ("WORLD_16", K_WORLD_0 + 16),
    ("WORLD_17", K_WORLD_0 + 17),
    ("WORLD_18", K_WORLD_0 + 18),
    ("WORLD_19", K_WORLD_0 + 19),
    ("WORLD_20", K_WORLD_0 + 20),
    ("WORLD_21", K_WORLD_0 + 21),
    ("WORLD_22", K_WORLD_0 + 22),
    ("WORLD_23", K_WORLD_0 + 23),
    ("WORLD_24", K_WORLD_0 + 24),
    ("WORLD_25", K_WORLD_0 + 25),
    ("WORLD_26", K_WORLD_0 + 26),
    ("WORLD_27", K_WORLD_0 + 27),
    ("WORLD_28", K_WORLD_0 + 28),
    ("WORLD_29", K_WORLD_0 + 29),
    ("WORLD_30", K_WORLD_0 + 30),
    ("WORLD_31", K_WORLD_0 + 31),
    ("WORLD_32", K_WORLD_0 + 32),
    ("WORLD_33", K_WORLD_0 + 33),
    ("WORLD_34", K_WORLD_0 + 34),
    ("WORLD_35", K_WORLD_0 + 35),
    ("WORLD_36", K_WORLD_0 + 36),
    ("WORLD_37", K_WORLD_0 + 37),
    ("WORLD_38", K_WORLD_0 + 38),
    ("WORLD_39", K_WORLD_0 + 39),
    ("WORLD_40", K_WORLD_0 + 40),
    ("WORLD_41", K_WORLD_0 + 41),
    ("WORLD_42", K_WORLD_0 + 42),
    ("WORLD_43", K_WORLD_0 + 43),
    ("WORLD_44", K_WORLD_0 + 44),
    ("WORLD_45", K_WORLD_0 + 45),
    ("WORLD_46", K_WORLD_0 + 46),
    ("WORLD_47", K_WORLD_0 + 47),
    ("WORLD_48", K_WORLD_0 + 48),
    ("WORLD_49", K_WORLD_0 + 49),
    ("WORLD_50", K_WORLD_0 + 50),
    ("WORLD_51", K_WORLD_0 + 51),
    ("WORLD_52", K_WORLD_0 + 52),
    ("WORLD_53", K_WORLD_0 + 53),
    ("WORLD_54", K_WORLD_0 + 54),
    ("WORLD_55", K_WORLD_0 + 55),
    ("WORLD_56", K_WORLD_0 + 56),
    ("WORLD_57", K_WORLD_0 + 57),
    ("WORLD_58", K_WORLD_0 + 58),
    ("WORLD_59", K_WORLD_0 + 59),
    ("WORLD_60", K_WORLD_0 + 60),
    ("WORLD_61", K_WORLD_0 + 61),
    ("WORLD_62", K_WORLD_0 + 62),
    ("WORLD_63", K_WORLD_0 + 63),
    ("WORLD_64", K_WORLD_0 + 64),
    ("WORLD_65", K_WORLD_0 + 65),
    ("WORLD_66", K_WORLD_0 + 66),
    ("WORLD_67", K_WORLD_0 + 67),
    ("WORLD_68", K_WORLD_0 + 68),
    ("WORLD_69", K_WORLD_0 + 69),
    ("WORLD_70", K_WORLD_0 + 70),
    ("WORLD_71", K_WORLD_0 + 71),
    ("WORLD_72", K_WORLD_0 + 72),
    ("WORLD_73", K_WORLD_0 + 73),
    ("WORLD_74", K_WORLD_0 + 74),
    ("WORLD_75", K_WORLD_0 + 75),
    ("WORLD_76", K_WORLD_0 + 76),
    ("WORLD_77", K_WORLD_0 + 77),
    ("WORLD_78", K_WORLD_0 + 78),
    ("WORLD_79", K_WORLD_0 + 79),
    ("WORLD_80", K_WORLD_0 + 80),
    ("WORLD_81", K_WORLD_0 + 81),
    ("WORLD_82", K_WORLD_0 + 82),
    ("WORLD_83", K_WORLD_0 + 83),
    ("WORLD_84", K_WORLD_0 + 84),
    ("WORLD_85", K_WORLD_0 + 85),
    ("WORLD_86", K_WORLD_0 + 86),
    ("WORLD_87", K_WORLD_0 + 87),
    ("WORLD_88", K_WORLD_0 + 88),
    ("WORLD_89", K_WORLD_0 + 89),
    ("WORLD_90", K_WORLD_0 + 90),
    ("WORLD_91", K_WORLD_0 + 91),
    ("WORLD_92", K_WORLD_0 + 92),
    ("WORLD_93", K_WORLD_0 + 93),
    ("WORLD_94", K_WORLD_0 + 94),
    ("WORLD_95", K_WORLD_95),
    ("WINDOWS", K_SUPER),
    ("COMPOSE", K_COMPOSE),
    ("MODE", K_MODE),
    ("HELP", K_HELP),
    ("PRINT", K_PRINT),
    ("SYSREQ", K_SYSREQ),
    ("SCROLLOCK", K_SCROLLOCK),
    ("BREAK", K_BREAK),
    ("MENU", K_MENU),
    ("POWER", K_POWER),
    ("EURO", K_EURO),
    ("UNDO", K_UNDO),
    ("PAD0_A", K_PAD0_A),
    ("PAD0_B", K_PAD0_B),
    ("PAD0_X", K_PAD0_X),
    ("PAD0_Y", K_PAD0_Y),
    ("PAD0_BACK", K_PAD0_BACK),
    ("PAD0_GUIDE", K_PAD0_GUIDE),
    ("PAD0_START", K_PAD0_START),
    ("PAD0_LEFTSTICK_CLICK", K_PAD0_LEFTSTICK_CLICK),
    ("PAD0_RIGHTSTICK_CLICK", K_PAD0_RIGHTSTICK_CLICK),
    ("PAD0_LEFTSHOULDER", K_PAD0_LEFTSHOULDER),
    ("PAD0_RIGHTSHOULDER", K_PAD0_RIGHTSHOULDER),
    ("PAD0_DPAD_UP", K_PAD0_DPAD_UP),
    ("PAD0_DPAD_DOWN", K_PAD0_DPAD_DOWN),
    ("PAD0_DPAD_LEFT", K_PAD0_DPAD_LEFT),
    ("PAD0_DPAD_RIGHT", K_PAD0_DPAD_RIGHT),
    ("PAD0_LEFTSTICK_LEFT", K_PAD0_LEFTSTICK_LEFT),
    ("PAD0_LEFTSTICK_RIGHT", K_PAD0_LEFTSTICK_RIGHT),
    ("PAD0_LEFTSTICK_UP", K_PAD0_LEFTSTICK_UP),
    ("PAD0_LEFTSTICK_DOWN", K_PAD0_LEFTSTICK_DOWN),
    ("PAD0_RIGHTSTICK_LEFT", K_PAD0_RIGHTSTICK_LEFT),
    ("PAD0_RIGHTSTICK_RIGHT", K_PAD0_RIGHTSTICK_RIGHT),
    ("PAD0_RIGHTSTICK_UP", K_PAD0_RIGHTSTICK_UP),
    ("PAD0_RIGHTSTICK_DOWN", K_PAD0_RIGHTSTICK_DOWN),
    ("PAD0_LEFTTRIGGER", K_PAD0_LEFTTRIGGER),
    ("PAD0_RIGHTTRIGGER", K_PAD0_RIGHTTRIGGER),
    ("PAD0_MISC1", K_PAD0_MISC1),
    ("PAD0_PADDLE1", K_PAD0_PADDLE1),
    ("PAD0_PADDLE2", K_PAD0_PADDLE2),
    ("PAD0_PADDLE3", K_PAD0_PADDLE3),
    ("PAD0_PADDLE4", K_PAD0_PADDLE4),
    ("PAD0_TOUCHPAD", K_PAD0_TOUCHPAD),
];

/// Convert a key name, single ASCII character, or `0xNN` hex code into a key number
/// (`Key_StringToKeynum` in `code/client/cl_keys.c`).
///
/// Single ASCII characters are lowercased before returning. Named keys are matched
/// case-insensitively against [`KEY_NAMES`]. Hex literals must begin with `0x` and
/// resolve to `0..MAX_KEYS`.
#[must_use]
pub fn key_string_to_keynum(name: &str) -> Option<i32> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes[0] == 0 {
        return None;
    }
    if bytes.len() == 1 {
        return Some(i32::from(bytes[0].to_ascii_lowercase()));
    }

    if let Some(hex) = name.strip_prefix("0x")
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(val) = i32::from_str_radix(hex, 16)
        && (0..MAX_KEYS_I32).contains(&val)
    {
        return Some(val);
    }

    for &(entry_name, keynum) in KEY_NAMES {
        if name.eq_ignore_ascii_case(entry_name) {
            return Some(keynum);
        }
    }

    None
}

/// Convert a key number into its canonical string representation
/// (`Key_KeynumToString` in `code/client/cl_keys.c`).
///
/// Returns `"<KEY NOT FOUND>"` for `-1`, `"<OUT OF RANGE>"` for out-of-bounds
/// values, a single printable ASCII character (excluding space, `"` and `;`), a
/// canonical name from [`KEY_NAMES`], or a lowercase `0xNN` hex fallback.
#[must_use]
pub fn key_keynum_to_string(keynum: i32) -> String {
    if keynum == -1 {
        return String::from("<KEY NOT FOUND>");
    }
    if !(0..MAX_KEYS_I32).contains(&keynum) {
        return String::from("<OUT OF RANGE>");
    }

    if keynum > 32
        && keynum < 127
        && keynum != i32::from(b'"')
        && keynum != i32::from(b';')
        && let Ok(byte) = u8::try_from(keynum)
    {
        return String::from(char::from(byte));
    }

    for &(entry_name, entry_keynum) in KEY_NAMES {
        if keynum == entry_keynum {
            return String::from(entry_name);
        }
    }

    format!("0x{keynum:02x}")
}

/// Iterate over all named key strings for console tab-completion (`Key_KeynameCompletion`).
pub fn key_name_completions() -> impl Iterator<Item = &'static str> {
    KEY_NAMES.iter().map(|&(name, _)| name)
}

/// Per-key state tracked by [`KeySystem`] (`qkey_t` in `code/client/keys.h`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct KeyState {
    /// Whether the key is currently pressed down.
    pub down: bool,
    /// Autorepeat count while held (`1` on initial press, `> 1` while repeating, `0` when up).
    pub repeats: u32,
    /// Command string bound to this key, if any.
    pub binding: Option<String>,
}

/// Edge transition for a key event (replaces `qboolean down` in `CL_KeyEvent`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum KeyPress {
    /// Key pressed down (`qtrue`).
    Down,
    /// Key released (`qfalse`).
    Up,
}

/// Line-editing mode for console and chat fields (`key_overstrikeMode`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum EditMode {
    /// Insert characters at the cursor.
    #[default]
    Insert,
    /// Overwrite characters at the cursor.
    Overstrike,
}

/// Connection state summary required for key routing (`clc.state` and `clc.demoplaying`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ConnActiveState {
    /// Not connected to a server (`CA_DISCONNECTED`).
    #[default]
    Disconnected,
    /// Establishing a connection or loading a level (`CA_AUTHORIZING`..`CA_PRIMED`).
    Connecting,
    /// Playing back a demo (`clc.demoplaying`) or full-screen cinematic (`CA_CINEMATIC`).
    DemoOrCinematic,
    /// Actively playing in-game (`CA_ACTIVE && !clc.demoplaying`).
    Active,
}

/// Action produced by routing a key or character event through [`KeySystem`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyRouteAction {
    /// Execute one or more parsed binding commands in the command buffer.
    ExecCommands(Vec<String>),
    /// Toggle the drop-down console (`Con_ToggleConsole_f`).
    ToggleConsole,
    /// Toggle `r_fullscreen` (`Alt+Enter`, non-repeating).
    ToggleFullscreen,
    /// Forward a key or character event to the console (`Console_Key` / `Field_CharEvent`).
    SendToConsole(i32),
    /// Forward a key or character event to the chat message field (`Message_Key`).
    SendToMessage(i32),
    /// Forward a key event to the UI VM (`UI_KEY_EVENT`).
    SendToUi(i32, KeyPress),
    /// Forward a key event to the client-game VM (`CG_KEY_EVENT`).
    SendToCgame(i32, KeyPress),
    /// Open the in-game menu (`UI_SET_ACTIVE_MENU`, `UIMENU_INGAME`).
    OpenInGameMenu,
    /// Disconnect, stop sounds, and force the main menu (`UIMENU_MAIN`).
    ForceMainMenu,
    /// Close and clear the active chat message prompt (`Message_Key(K_ESCAPE)`).
    ClearMessage,
    /// Exit cgame modal event handling (`CG_EVENT_HANDLING`, `CGAME_EVENT_NONE`).
    ClearCgame,
    /// Event was consumed with no further dispatch action required.
    None,
}

/// Client keyboard state, binding registry, catcher mask, and event router
/// (`code/client/cl_keys.c`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeySystem {
    keys: Box<[KeyState]>,
    catcher: i32,
    any_key_down: u32,
    edit_mode: EditMode,
}

impl Default for KeySystem {
    fn default() -> Self {
        Self::new()
    }
}

impl KeySystem {
    /// Create a fresh key system with all keys released, unbound, and no catchers set.
    #[must_use]
    pub fn new() -> Self {
        Self {
            keys: vec![KeyState::default(); MAX_KEYS].into_boxed_slice(),
            catcher: 0,
            any_key_down: 0,
            edit_mode: EditMode::Insert,
        }
    }

    /// Return the current `KEYCATCH_*` bitmask (`Key_GetCatcher`).
    #[must_use]
    pub const fn catcher(&self) -> i32 {
        self.catcher
    }

    /// Set the `KEYCATCH_*` bitmask, clearing all key states if it changed (`Key_SetCatcher`).
    pub fn set_catcher(&mut self, catcher: i32) {
        if catcher != self.catcher {
            self.clear_states();
        }
        self.catcher = catcher;
    }

    /// Return the current line-editing mode (`Key_GetOverstrikeMode`).
    #[must_use]
    pub const fn edit_mode(&self) -> EditMode {
        self.edit_mode
    }

    /// Set the line-editing mode (`Key_SetOverstrikeMode`).
    pub const fn set_edit_mode(&mut self, mode: EditMode) {
        self.edit_mode = mode;
    }

    /// Number of distinct keys currently held down (`anykeydown`).
    #[must_use]
    pub const fn any_key_down(&self) -> u32 {
        self.any_key_down
    }

    /// Return whether `keynum` is currently held down (`Key_IsDown`).
    #[must_use]
    pub fn is_down(&self, keynum: i32) -> bool {
        self.key_state(keynum).is_some_and(|state| state.down)
    }

    /// Return the autorepeat counter for `keynum` (`0` if released or out of range).
    #[must_use]
    pub fn repeats(&self, keynum: i32) -> u32 {
        self.key_state(keynum).map_or(0, |state| state.repeats)
    }

    /// Inspect the [`KeyState`] slot for `keynum`, if in `0..MAX_KEYS`.
    #[must_use]
    pub fn key_state(&self, keynum: i32) -> Option<&KeyState> {
        let idx = key_index(keynum)?;
        self.keys.get(idx)
    }

    /// Bind `keynum` to `binding` (`Key_SetBinding`).
    ///
    /// Passing an empty `binding` clears the binding. Out-of-range key numbers are ignored.
    pub fn set_binding(&mut self, keynum: i32, binding: &str) {
        let Some(idx) = key_index(keynum) else {
            return;
        };
        if let Some(slot) = self.keys.get_mut(idx) {
            slot.binding = if binding.is_empty() {
                None
            } else {
                Some(binding.to_owned())
            };
        }
    }

    /// Return the command bound to `keynum`, if any (`Key_GetBinding`).
    #[must_use]
    pub fn get_binding(&self, keynum: i32) -> Option<&str> {
        self.key_state(keynum)
            .and_then(|state| state.binding.as_deref())
    }

    /// Find the first key number bound to `binding`, matched case-insensitively (`Key_GetKey`).
    #[must_use]
    pub fn get_key(&self, binding: &str) -> Option<i32> {
        if binding.is_empty() {
            return None;
        }
        for (idx, state) in self.keys.iter().enumerate() {
            if state
                .binding
                .as_deref()
                .is_some_and(|existing| existing.eq_ignore_ascii_case(binding))
            {
                return i32::try_from(idx).ok();
            }
        }
        None
    }

    /// Bind a key specified by name (`Key_Bind_f`), returning the resolved key number on success.
    pub fn bind_name(&mut self, key_name: &str, binding: &str) -> Option<i32> {
        let keynum = key_string_to_keynum(key_name)?;
        self.set_binding(keynum, binding);
        Some(keynum)
    }

    /// Remove any binding from `keynum`.
    pub fn unbind(&mut self, keynum: i32) {
        self.set_binding(keynum, "");
    }

    /// Unbind a key specified by name (`Key_Unbind_f`), returning the resolved key number on success.
    pub fn unbind_name(&mut self, key_name: &str) -> Option<i32> {
        let keynum = key_string_to_keynum(key_name)?;
        self.unbind(keynum);
        Some(keynum)
    }

    /// Clear all bindings across every key (`Key_Unbindall_f`).
    pub fn unbind_all(&mut self) {
        for slot in &mut self.keys {
            slot.binding = None;
        }
    }

    /// List all currently bound keys as `(key_name, command)` pairs in ascending keynum order
    /// (`Key_Bindlist_f`).
    #[must_use]
    pub fn bind_list(&self) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        for (idx, state) in self.keys.iter().enumerate() {
            if let Some(binding) = state.binding.as_deref()
                && !binding.is_empty()
                && let Ok(keynum) = i32::try_from(idx)
            {
                entries.push((key_keynum_to_string(keynum), binding.to_owned()));
            }
        }
        entries
    }

    /// Serialize all bindings to Quake III `q3config.cfg` format (`Key_WriteBindings`).
    ///
    /// Always starts with `unbindall\n`, followed by `bind <KEY> "<cmd>"\n` lines in
    /// ascending keynum order.
    #[must_use]
    pub fn write_bindings(&self) -> String {
        let mut out = String::from("unbindall\n");
        for (idx, state) in self.keys.iter().enumerate() {
            if let Some(binding) = state.binding.as_deref()
                && !binding.is_empty()
                && let Ok(keynum) = i32::try_from(idx)
            {
                let _ = writeln!(out, "bind {} \"{binding}\"", key_keynum_to_string(keynum));
            }
        }
        out
    }

    /// Release all pressed keys and reset repeat counters (`Key_ClearStates`).
    ///
    /// Bindings are preserved.
    pub fn clear_states(&mut self) {
        self.any_key_down = 0;
        for slot in &mut self.keys {
            slot.down = false;
            slot.repeats = 0;
        }
    }

    /// Release all pressed keys and return any `-action` release commands that should be
    /// flushed to the command buffer (`Key_ClearStates` with release emission).
    #[must_use]
    pub fn clear_states_commands(&mut self, conn_active: ConnActiveState) -> Vec<String> {
        let mut commands = Vec::new();
        self.any_key_down = 0;
        for idx in 0..self.keys.len() {
            let was_down = self.keys.get(idx).is_some_and(|slot| slot.down);
            if was_down && let Ok(keynum) = i32::try_from(idx) {
                commands.extend(self.parse_binding(keynum, KeyPress::Up, 0, conn_active));
            }
            if let Some(slot) = self.keys.get_mut(idx) {
                slot.down = false;
                slot.repeats = 0;
            }
        }
        commands
    }

    /// Parse the binding string on `key` for a press or release event (`CL_ParseBinding`).
    ///
    /// - Multi-command bindings are split on `;`, stripping leading ASCII whitespace per command.
    /// - Button commands starting with `+` emit `+<cmd> <key> <time_ms>` on [`KeyPress::Down`]
    ///   and `-<cmd> <key> <time_ms>` on [`KeyPress::Up`].
    /// - Button release (`-`) commands still execute while a key catcher is active so long as
    ///   `conn_active != ConnActiveState::Disconnected`.
    /// - Normal (non-`+`) commands execute only on [`KeyPress::Down`], and while a non-console
    ///   catcher is active only `"toggleconsole"` and `"togglemenu"` are allowed
    ///   (`CL_BindUICommand`).
    #[must_use]
    pub fn parse_binding(
        &self,
        key: i32,
        press: KeyPress,
        time_ms: u32,
        conn_active: ConnActiveState,
    ) -> Vec<String> {
        if conn_active == ConnActiveState::Disconnected && self.catcher == 0 {
            return Vec::new();
        }
        let Some(binding) = self.get_binding(key) else {
            return Vec::new();
        };
        if binding.is_empty() {
            return Vec::new();
        }

        let all_commands = self.catcher == 0;
        let allow_up_cmds = conn_active != ConnActiveState::Disconnected;
        let mut commands = Vec::new();

        for raw_part in binding.split(';') {
            let part = raw_part.trim_start_matches(is_c_space);
            if part.is_empty() {
                continue;
            }

            if let Some(action) = part.strip_prefix('+') {
                match press {
                    KeyPress::Down if all_commands => {
                        commands.push(format!("+{action} {key} {time_ms}"));
                    }
                    KeyPress::Up if all_commands || allow_up_cmds => {
                        commands.push(format!("-{action} {key} {time_ms}"));
                    }
                    KeyPress::Down | KeyPress::Up => {}
                }
            } else if press == KeyPress::Down
                && (all_commands || is_bind_ui_command(part, self.catcher))
            {
                commands.push(part.to_owned());
            }
        }

        commands
    }

    /// Process a key down or key up event (`CL_KeyEvent` -> `CL_KeyDownEvent` / `CL_KeyUpEvent`).
    pub fn key_event(
        &mut self,
        key: i32,
        press: KeyPress,
        time_ms: u32,
        conn_active: ConnActiveState,
    ) -> KeyRouteAction {
        match press {
            KeyPress::Down => self.key_down_event(key, time_ms, conn_active),
            KeyPress::Up => self.key_up_event(key, time_ms, conn_active),
        }
    }

    /// Route a translated character event (`CL_CharEvent`).
    ///
    /// ASCII DEL (`127` / [`K_BACKSPACE`]) is ignored because it is handled on the key-down path.
    /// Characters sent to the UI have [`K_CHAR_FLAG`] OR'd in.
    #[must_use]
    pub const fn char_event(&self, ch: i32, conn_active: ConnActiveState) -> KeyRouteAction {
        if ch == K_BACKSPACE {
            return KeyRouteAction::None;
        }
        if self.catcher & KEYCATCH_CONSOLE != 0 {
            KeyRouteAction::SendToConsole(ch)
        } else if self.catcher & KEYCATCH_UI != 0 {
            KeyRouteAction::SendToUi(ch | K_CHAR_FLAG, KeyPress::Down)
        } else if self.catcher & KEYCATCH_MESSAGE != 0 {
            KeyRouteAction::SendToMessage(ch)
        } else if matches!(conn_active, ConnActiveState::Disconnected) {
            KeyRouteAction::SendToConsole(ch)
        } else {
            KeyRouteAction::None
        }
    }

    fn key_down_event(
        &mut self,
        key: i32,
        time_ms: u32,
        conn_active: ConnActiveState,
    ) -> KeyRouteAction {
        let Some(idx) = key_index(key) else {
            return KeyRouteAction::None;
        };

        let Some(slot) = self.keys.get_mut(idx) else {
            return KeyRouteAction::None;
        };
        slot.down = true;
        slot.repeats = slot.repeats.saturating_add(1);
        let repeats = slot.repeats;
        if repeats == 1 {
            self.any_key_down = self.any_key_down.saturating_add(1);
        }

        // Alt+Enter toggles fullscreen once per press (no autorepeat).
        if key == K_ENTER && self.is_down(K_ALT) {
            if repeats > 1 {
                return KeyRouteAction::None;
            }
            return KeyRouteAction::ToggleFullscreen;
        }

        // Console key and Shift+Escape are hardcoded so the user can never unbind them.
        if key == K_CONSOLE || (key == K_ESCAPE && self.is_down(K_SHIFT)) {
            self.clear_states();
            return KeyRouteAction::ToggleConsole;
        }

        // During demo playback or cinematics with no catcher, ASCII keys and MOUSE1 act as Escape.
        let routed_key = if (key < 128 || key == K_MOUSE1)
            && conn_active == ConnActiveState::DemoOrCinematic
            && self.catcher == 0
        {
            K_ESCAPE
        } else {
            key
        };

        if routed_key == K_ESCAPE {
            return self.handle_escape_down(conn_active);
        }

        let cmds = self.parse_binding(routed_key, KeyPress::Down, time_ms, conn_active);

        if self.catcher & KEYCATCH_CONSOLE != 0 {
            KeyRouteAction::SendToConsole(routed_key)
        } else if self.catcher & KEYCATCH_UI != 0 {
            if cmds.is_empty() {
                KeyRouteAction::SendToUi(routed_key, KeyPress::Down)
            } else {
                KeyRouteAction::ExecCommands(cmds)
            }
        } else if self.catcher & KEYCATCH_CGAME != 0 {
            if cmds.is_empty() {
                KeyRouteAction::SendToCgame(routed_key, KeyPress::Down)
            } else {
                KeyRouteAction::ExecCommands(cmds)
            }
        } else if self.catcher & KEYCATCH_MESSAGE != 0 {
            if cmds.is_empty() {
                KeyRouteAction::SendToMessage(routed_key)
            } else {
                KeyRouteAction::ExecCommands(cmds)
            }
        } else if conn_active == ConnActiveState::Disconnected {
            KeyRouteAction::SendToConsole(routed_key)
        } else if !cmds.is_empty() {
            KeyRouteAction::ExecCommands(cmds)
        } else {
            KeyRouteAction::None
        }
    }

    fn handle_escape_down(&mut self, conn_active: ConnActiveState) -> KeyRouteAction {
        if self.catcher & KEYCATCH_MESSAGE != 0 {
            self.set_catcher(self.catcher & !KEYCATCH_MESSAGE);
            return KeyRouteAction::ClearMessage;
        }

        if self.catcher & KEYCATCH_CGAME != 0 {
            self.set_catcher(self.catcher & !KEYCATCH_CGAME);
            return KeyRouteAction::ClearCgame;
        }

        if self.catcher & KEYCATCH_UI == 0 {
            return match conn_active {
                ConnActiveState::Active => KeyRouteAction::OpenInGameMenu,
                ConnActiveState::Connecting | ConnActiveState::DemoOrCinematic => {
                    KeyRouteAction::ForceMainMenu
                }
                ConnActiveState::Disconnected => KeyRouteAction::None,
            };
        }

        KeyRouteAction::SendToUi(K_ESCAPE, KeyPress::Down)
    }

    fn key_up_event(
        &mut self,
        key: i32,
        time_ms: u32,
        conn_active: ConnActiveState,
    ) -> KeyRouteAction {
        let Some(idx) = key_index(key) else {
            return KeyRouteAction::None;
        };

        if let Some(slot) = self.keys.get_mut(idx) {
            slot.repeats = 0;
            slot.down = false;
        }
        self.any_key_down = self.any_key_down.saturating_sub(1);

        // Don't process key-up events for the console key.
        if key == K_CONSOLE || (key == K_ESCAPE && self.is_down(K_SHIFT)) {
            return KeyRouteAction::None;
        }

        let cmds = self.parse_binding(key, KeyPress::Up, time_ms, conn_active);
        if !cmds.is_empty() {
            return KeyRouteAction::ExecCommands(cmds);
        }

        if self.catcher & KEYCATCH_UI != 0 {
            KeyRouteAction::SendToUi(key, KeyPress::Up)
        } else if self.catcher & KEYCATCH_CGAME != 0 {
            KeyRouteAction::SendToCgame(key, KeyPress::Up)
        } else {
            KeyRouteAction::None
        }
    }
}

fn key_index(keynum: i32) -> Option<usize> {
    let idx = usize::try_from(keynum).ok()?;
    (idx < MAX_KEYS).then_some(idx)
}

const fn is_c_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

fn is_bind_ui_command(cmd: &str, catcher: i32) -> bool {
    if catcher & KEYCATCH_CONSOLE != 0 {
        return false;
    }
    cmd.eq_ignore_ascii_case("toggleconsole") || cmd.eq_ignore_ascii_case("togglemenu")
}
