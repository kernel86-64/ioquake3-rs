//! Client console model: scrollback, input editing, history, completion and
//! command/cvar dispatch. Rendering lives in the platform layer.
#![expect(
    unreachable_pub,
    reason = "the console API is consumed by the client binary root, not by other crates"
)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::cvar::{
    CVAR_ARCHIVE, CVAR_CHEAT, CVAR_INIT, CVAR_LATCH, CVAR_NONEXISTENT, CVAR_NORESTART,
    CVAR_PROTECTED, CVAR_ROM, CVAR_SERVERINFO, CVAR_SYSTEMINFO, CVAR_TEMP, CVAR_USER_CREATED,
    CVAR_USERINFO, CvarSystem,
};
use ioq3_qcommon::filters::com_filter;

/// Default number of console columns.
pub const CONSOLE_COLUMNS: usize = 78;
/// Maximum number of input history entries retained.
pub const MAX_HISTORY: usize = 64;
/// Maximum number of bytes in the input line.
pub const MAX_INPUT_LEN: usize = 255;

const MAX_LINES: usize = 512;
const MIN_COLUMNS: usize = 20;
const MAX_COLUMNS: usize = 512;
const OPEN_FRAC: f32 = 0.5;

const KEY_TAB: i32 = 9;
const KEY_ENTER: i32 = 13;
const KEY_ESCAPE: i32 = 27;
const KEY_BACKSPACE: i32 = 127;
const KEY_UPARROW: i32 = 132;
const KEY_DOWNARROW: i32 = 133;
const KEY_LEFTARROW: i32 = 134;
const KEY_RIGHTARROW: i32 = 135;
const KEY_DEL: i32 = 140;
const KEY_PGDN: i32 = 141;
const KEY_PGUP: i32 = 142;
const KEY_HOME: i32 = 143;
const KEY_END: i32 = 144;
const KEY_KP_ENTER: i32 = 169;
const KEY_L: i32 = 108; // 'l'
const KEY_N: i32 = 110; // 'n'
const KEY_P: i32 = 112; // 'p'

const MAX_VSTR_DEPTH: usize = 16;

/// Complete authentic Quake III Arena / ioquake3 console command inventory
/// (`code/qcommon/{cmd,cvar,common,files,net_ip}.c`, `code/client/{cl_main,cl_console,cl_keys,cl_input,snd_main}.c`,
/// `code/renderergl1/tr_init.c`, `code/server/sv_ccmds.c`, `code/cgame/cg_consolecmds.c`, `code/game/g_cmds.c`).
const BUILTIN_COMMANDS: &[&str] = &[
    "+attack",
    "+back",
    "+button0",
    "+button1",
    "+button10",
    "+button11",
    "+button12",
    "+button13",
    "+button14",
    "+button2",
    "+button3",
    "+button4",
    "+button5",
    "+button6",
    "+button7",
    "+button8",
    "+button9",
    "+forward",
    "+left",
    "+lookdown",
    "+lookup",
    "+mlook",
    "+movedown",
    "+moveleft",
    "+moveright",
    "+moveup",
    "+right",
    "+scores",
    "+speed",
    "+strafe",
    "+voiprecord",
    "+zoom",
    "-attack",
    "-back",
    "-button0",
    "-button1",
    "-button10",
    "-button11",
    "-button12",
    "-button13",
    "-button14",
    "-button2",
    "-button3",
    "-button4",
    "-button5",
    "-button6",
    "-button7",
    "-button8",
    "-button9",
    "-forward",
    "-left",
    "-lookdown",
    "-lookup",
    "-mlook",
    "-movedown",
    "-moveleft",
    "-moveright",
    "-moveup",
    "-right",
    "-scores",
    "-speed",
    "-strafe",
    "-voiprecord",
    "-zoom",
    "addbot",
    "banClient",
    "banUser",
    "bind",
    "bindlist",
    "callteamvote",
    "callvote",
    "centerview",
    "cinematic",
    "clear",
    "clientinfo",
    "clientkick",
    "cmd",
    "cmdlist",
    "condump",
    "configstrings",
    "connect",
    "cvar_modified",
    "cvar_restart",
    "cvarlist",
    "d1",
    "demo",
    "devmap",
    "dir",
    "disconnect",
    "dumpuser",
    "echo",
    "exec",
    "execq",
    "exit",
    "fdir",
    "find",
    "follow",
    "follownext",
    "followprev",
    "fs_openedList",
    "fs_referencedList",
    "game_restart",
    "gfxinfo",
    "give",
    "globalservers",
    "god",
    "heartbeat",
    "imagelist",
    "in_restart",
    "kick",
    "kickall",
    "kickbots",
    "kicknum",
    "kill",
    "killserver",
    "levelshot",
    "loaddeferred",
    "localservers",
    "map",
    "map_restart",
    "meminfo",
    "messagemode",
    "messagemode2",
    "messagemode3",
    "messagemode4",
    "minimize",
    "model",
    "modelist",
    "modellist",
    "music",
    "net_restart",
    "nextdemo",
    "nextframe",
    "nextskin",
    "noclip",
    "notarget",
    "path",
    "ping",
    "play",
    "prevframe",
    "prevskin",
    "print",
    "quit",
    "rcon",
    "reconnect",
    "record",
    "reset",
    "s_info",
    "s_list",
    "s_stop",
    "say",
    "say_team",
    "sayto",
    "score",
    "scoresDown",
    "scoresUp",
    "screenshot",
    "screenshotJPEG",
    "sectorlist",
    "serverinfo",
    "serverstatus",
    "set",
    "seta",
    "setenv",
    "sets",
    "setu",
    "setviewpos",
    "shaderlist",
    "showip",
    "sizedown",
    "sizeup",
    "skinlist",
    "snd_restart",
    "soundinfo",
    "soundlist",
    "spdevmap",
    "spmap",
    "startOrbit",
    "stats",
    "status",
    "stopdemo",
    "stopcinematic",
    "stopmusic",
    "stoprecord",
    "stopvideo",
    "systeminfo",
    "tcmd",
    "team",
    "teamtask",
    "teamvote",
    "tell",
    "tell_attacker",
    "tell_target",
    "testgun",
    "testmodel",
    "timedemo",
    "toggle",
    "toggleconsole",
    "togglemenu",
    "touchFile",
    "unbind",
    "unbindall",
    "unset",
    "userinfo",
    "version",
    "vid_restart",
    "video",
    "viewpos",
    "voip",
    "vote",
    "vsay",
    "vsay_team",
    "vstr",
    "vtaunt",
    "vtell",
    "wait",
    "weapnext",
    "weapon",
    "weapprev",
    "where",
    "which",
    "writeconfig",
];

/// Complete authentic Quake III Arena / ioquake3 cvar table (`name`, `default`, `flags`)
/// extracted directly from `a894800f`:
/// - `code/cgame/cg_main.c` (`cvarTable[]`)
/// - `code/client/{cl_main,cl_console,cl_input,snd_main,snd_dma}.c`
/// - `code/sdl/sdl_input.c`
/// - `code/renderergl1/tr_init.c`
/// - `code/server/sv_init.c`
/// - `code/game/{g_main,g_bot,ai_main}.c`
/// - `code/q3_ui/ui_main.c`
/// - `code/qcommon/{common,files,net_ip}.c`
const DEFAULT_CVARS: &[(&str, &str, i32)] = &[
    // --- Console & Common (cl_console.c, common.c, files.c) ---
    ("con_notifytime", "3", CVAR_ARCHIVE),
    ("con_notifylines", "3", CVAR_ARCHIVE),
    ("scr_conspeed", "3", CVAR_ARCHIVE),
    ("con_autoclear", "1", CVAR_ARCHIVE),
    ("con_scale", "1", CVAR_ARCHIVE),
    ("con_autochat", "1", CVAR_ARCHIVE),
    ("com_maxfps", "85", CVAR_ARCHIVE),
    ("com_maxfpsUnfocused", "0", CVAR_ARCHIVE),
    ("com_maxfpsMinimized", "0", CVAR_ARCHIVE),
    ("com_hunkMegs", "128", CVAR_ARCHIVE | CVAR_LATCH),
    ("com_zoneMegs", "24", CVAR_ARCHIVE | CVAR_LATCH),
    ("com_soundMegs", "8", CVAR_ARCHIVE | CVAR_LATCH),
    ("com_blood", "1", CVAR_ARCHIVE),
    ("com_introplayed", "0", CVAR_ARCHIVE),
    ("com_altivec", "1", CVAR_ARCHIVE),
    ("com_ansiColor", "0", CVAR_ARCHIVE),
    ("com_busyWait", "0", CVAR_ARCHIVE),
    ("com_speeds", "0", 0),
    ("com_showtrace", "0", CVAR_CHEAT),
    ("com_cameraMode", "0", CVAR_CHEAT),
    ("com_buildScript", "0", 0),
    ("com_unfocused", "0", CVAR_ROM),
    ("com_minimized", "0", CVAR_ROM),
    ("com_standalone", "0", CVAR_ROM),
    ("com_abnormalExit", "0", CVAR_ROM),
    ("com_errorMessage", "", CVAR_ROM | CVAR_NORESTART),
    ("com_gamename", "Quake3Arena", CVAR_SERVERINFO | CVAR_INIT),
    ("com_protocol", "71", CVAR_SERVERINFO | CVAR_INIT),
    ("com_legacyprotocol", "68", CVAR_INIT),
    ("protocol", "68", CVAR_ROM),
    (
        "version",
        "ioquake3-rs 1.36 linux-x86_64",
        CVAR_ROM | CVAR_SERVERINFO,
    ),
    ("developer", "0", CVAR_TEMP),
    ("dedicated", "0", CVAR_LATCH),
    ("journal", "0", CVAR_INIT),
    ("logfile", "0", CVAR_TEMP),
    ("timescale", "1", CVAR_CHEAT | CVAR_SYSTEMINFO),
    ("fixedtime", "0", CVAR_CHEAT),
    ("timedemo", "0", 0),
    ("cl_paused", "0", CVAR_ROM),
    ("sv_paused", "0", CVAR_ROM),
    ("cl_running", "1", CVAR_ROM),
    ("sv_running", "0", CVAR_ROM),
    ("fs_debug", "0", 0),
    ("fs_game", "", CVAR_INIT | CVAR_SYSTEMINFO),
    ("fs_basegame", "baseq3", CVAR_INIT),
    ("fs_basepath", "", CVAR_INIT | CVAR_PROTECTED),
    ("fs_homepath", "", CVAR_INIT | CVAR_PROTECTED),
    // --- Client, Input, Mouse, Network (cl_main.c, cl_input.c, sdl_input.c, net_ip.c) ---
    ("cl_protocol", "68", CVAR_ARCHIVE),
    ("cl_renderer", "opengl1", CVAR_ARCHIVE | CVAR_LATCH),
    ("cl_vm_cgame", "0", CVAR_ARCHIVE),
    ("cl_noprint", "0", 0),
    ("cl_motd", "1", 0),
    ("cl_motdString", "", CVAR_ROM),
    ("cl_timeout", "200", 0),
    ("cl_timeNudge", "0", CVAR_TEMP),
    ("cl_shownet", "0", CVAR_TEMP),
    ("cl_showSend", "0", CVAR_TEMP),
    ("cl_showTimeDelta", "0", CVAR_TEMP),
    ("cl_freezeDemo", "0", CVAR_TEMP),
    ("cl_nodelta", "0", 0),
    ("cl_debugMove", "0", 0),
    ("cl_yawspeed", "140", CVAR_ARCHIVE),
    ("cl_pitchspeed", "140", CVAR_ARCHIVE),
    ("cl_anglespeedkey", "1.5", 0),
    ("cl_maxpackets", "30", CVAR_ARCHIVE),
    ("cl_packetdup", "1", CVAR_ARCHIVE),
    ("cl_run", "1", CVAR_ARCHIVE),
    ("sensitivity", "5", CVAR_ARCHIVE),
    ("cl_mouseAccel", "0", CVAR_ARCHIVE),
    ("cl_mouseAccelStyle", "0", CVAR_ARCHIVE),
    ("cl_mouseAccelOffset", "5", CVAR_ARCHIVE),
    ("cl_showmouserate", "0", 0),
    ("cl_freelook", "1", CVAR_ARCHIVE),
    ("cl_allowDownload", "1", CVAR_ARCHIVE),
    ("cl_downloadName", "", CVAR_ROM),
    ("cl_downloadSize", "0", CVAR_ROM),
    ("cl_downloadCount", "0", CVAR_ROM),
    ("cl_downloadTime", "0", CVAR_ROM),
    ("cl_conXOffset", "0", 0),
    ("cl_serverStatusResendTime", "750", 0),
    ("cl_maxPing", "800", CVAR_ARCHIVE),
    ("cl_lanForcePackets", "1", CVAR_ARCHIVE),
    ("cl_guidServerUniq", "1", CVAR_ARCHIVE),
    ("cl_consoleKeys", "~ ` 0x7e 0x60", CVAR_ARCHIVE),
    ("cl_anonymous", "0", CVAR_USERINFO | CVAR_ARCHIVE),
    ("cl_autoRecordDemo", "0", CVAR_ARCHIVE),
    ("cl_aviFrameRate", "25", CVAR_ARCHIVE),
    ("cl_aviMotionJpeg", "1", CVAR_ARCHIVE),
    ("cl_forceavidemo", "0", 0),
    ("cl_timedemoLog", "", CVAR_ARCHIVE),
    ("cl_packetdelay", "0", CVAR_CHEAT),
    ("cl_guid", "", CVAR_USERINFO | CVAR_ROM),
    ("cl_voip", "1", CVAR_ARCHIVE),
    ("cl_voipSend", "0", 0),
    ("cl_voipShowMeter", "1", CVAR_ARCHIVE),
    ("cl_voipGainDuringCapture", "0.2", CVAR_ARCHIVE),
    ("cl_voipCaptureMult", "2.0", CVAR_ARCHIVE),
    ("cl_voipUseVAD", "0", CVAR_ARCHIVE),
    ("cl_voipVADThreshold", "0.25", CVAR_ARCHIVE),
    ("cl_voipSendTarget", "spatial", 0),
    ("cl_voipProtocol", "opus", CVAR_USERINFO | CVAR_ROM),
    ("rconAddress", "", 0),
    ("rconPassword", "", CVAR_TEMP),
    ("activeAction", "", CVAR_TEMP),
    ("m_pitch", "0.022", CVAR_ARCHIVE),
    ("m_yaw", "0.022", CVAR_ARCHIVE),
    ("m_forward", "0.25", CVAR_ARCHIVE),
    ("m_side", "0.25", CVAR_ARCHIVE),
    ("m_filter", "0", CVAR_ARCHIVE),
    ("in_mouse", "1", CVAR_ARCHIVE),
    ("in_nograb", "0", CVAR_ARCHIVE),
    ("in_joystick", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("in_joystickNo", "0", CVAR_ARCHIVE),
    ("in_joystickUseAnalog", "0", CVAR_ARCHIVE),
    ("in_keyboardDebug", "0", CVAR_ARCHIVE),
    ("in_availableJoysticks", "", CVAR_ROM),
    ("joy_threshold", "0.15", CVAR_ARCHIVE),
    ("j_forward", "1", CVAR_ARCHIVE),
    ("j_side", "1", CVAR_ARCHIVE),
    ("j_yaw", "180", CVAR_ARCHIVE),
    ("j_pitch", "140", CVAR_ARCHIVE),
    ("net_enabled", "3", CVAR_ARCHIVE | CVAR_LATCH),
    ("net_ip", "0.0.0.0", CVAR_LATCH),
    ("net_ip6", "::", CVAR_LATCH),
    ("net_port", "27960", CVAR_LATCH),
    ("net_port6", "27960", CVAR_LATCH),
    ("net_socksEnabled", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("net_socksServer", "", CVAR_ARCHIVE | CVAR_LATCH),
    ("net_socksPort", "1080", CVAR_ARCHIVE | CVAR_LATCH),
    ("net_socksUsername", "", CVAR_ARCHIVE | CVAR_LATCH),
    ("net_socksPassword", "", CVAR_ARCHIVE | CVAR_LATCH),
    ("net_dropsim", "", CVAR_TEMP),
    // --- Player Userinfo (cl_main.c) ---
    ("name", "UnnamedPlayer", CVAR_USERINFO | CVAR_ARCHIVE),
    ("rate", "25000", CVAR_USERINFO | CVAR_ARCHIVE),
    ("snaps", "20", CVAR_USERINFO | CVAR_ARCHIVE),
    ("model", "sarge", CVAR_USERINFO | CVAR_ARCHIVE),
    ("headmodel", "sarge", CVAR_USERINFO | CVAR_ARCHIVE),
    ("team_model", "james", CVAR_USERINFO | CVAR_ARCHIVE),
    ("team_headmodel", "*james", CVAR_USERINFO | CVAR_ARCHIVE),
    ("color1", "4", CVAR_USERINFO | CVAR_ARCHIVE),
    ("color2", "5", CVAR_USERINFO | CVAR_ARCHIVE),
    ("handicap", "100", CVAR_USERINFO | CVAR_ARCHIVE),
    ("sex", "male", CVAR_USERINFO | CVAR_ARCHIVE),
    ("teamtask", "0", CVAR_USERINFO),
    ("teamoverlay", "0", CVAR_ROM | CVAR_USERINFO),
    ("password", "", CVAR_USERINFO),
    // --- CGame (code/cgame/cg_main.c: complete cvarTable[]) ---
    ("cg_ignore", "0", 0),
    ("cg_autoswitch", "1", CVAR_ARCHIVE),
    ("cg_drawGun", "1", CVAR_ARCHIVE),
    ("cg_zoomfov", "22.5", CVAR_ARCHIVE),
    ("cg_fov", "90", CVAR_ARCHIVE),
    ("cg_viewsize", "100", CVAR_ARCHIVE),
    ("cg_shadows", "1", CVAR_ARCHIVE),
    ("cg_gibs", "1", CVAR_ARCHIVE),
    ("cg_draw2D", "1", CVAR_ARCHIVE),
    ("cg_drawStatus", "1", CVAR_ARCHIVE),
    ("cg_drawTimer", "0", CVAR_ARCHIVE),
    ("cg_drawFPS", "0", CVAR_ARCHIVE),
    ("r_perfOverlay", "0", CVAR_ARCHIVE),
    ("cg_drawSnapshot", "0", CVAR_ARCHIVE),
    ("cg_draw3dIcons", "1", CVAR_ARCHIVE),
    ("cg_drawIcons", "1", CVAR_ARCHIVE),
    ("cg_drawAmmoWarning", "1", CVAR_ARCHIVE),
    ("cg_drawAttacker", "1", CVAR_ARCHIVE),
    ("cg_drawCrosshair", "4", CVAR_ARCHIVE),
    ("cg_drawCrosshairNames", "1", CVAR_ARCHIVE),
    ("cg_drawRewards", "1", CVAR_ARCHIVE),
    ("cg_crosshairSize", "24", CVAR_ARCHIVE),
    ("cg_crosshairHealth", "1", CVAR_ARCHIVE),
    ("cg_crosshairX", "0", CVAR_ARCHIVE),
    ("cg_crosshairY", "0", CVAR_ARCHIVE),
    ("cg_brassTime", "2500", CVAR_ARCHIVE),
    ("cg_simpleItems", "0", CVAR_ARCHIVE),
    ("cg_marks", "1", CVAR_ARCHIVE),
    ("cg_lagometer", "1", CVAR_ARCHIVE),
    ("cg_railTrailTime", "400", CVAR_ARCHIVE),
    ("cg_gunX", "0", CVAR_CHEAT),
    ("cg_gunY", "0", CVAR_CHEAT),
    ("cg_gunZ", "0", CVAR_CHEAT),
    ("cg_centertime", "3", CVAR_CHEAT),
    ("cg_runpitch", "0.002", CVAR_ARCHIVE),
    ("cg_runroll", "0.005", CVAR_ARCHIVE),
    ("cg_bobup", "0.005", CVAR_CHEAT),
    ("cg_bobpitch", "0.002", CVAR_ARCHIVE),
    ("cg_bobroll", "0.002", CVAR_ARCHIVE),
    ("cg_swingSpeed", "0.3", CVAR_CHEAT),
    ("cg_animspeed", "1", CVAR_CHEAT),
    ("cg_debuganim", "0", CVAR_CHEAT),
    ("cg_debugposition", "0", CVAR_CHEAT),
    ("cg_debugevents", "0", CVAR_CHEAT),
    ("cg_errordecay", "100", 0),
    ("cg_nopredict", "0", 0),
    ("cg_noplayeranims", "0", CVAR_CHEAT),
    ("cg_showmiss", "0", 0),
    ("cg_footsteps", "1", CVAR_CHEAT),
    ("cg_tracerchance", "0.4", CVAR_CHEAT),
    ("cg_tracerwidth", "1", CVAR_CHEAT),
    ("cg_tracerlength", "100", CVAR_CHEAT),
    ("cg_thirdPersonRange", "40", CVAR_CHEAT),
    ("cg_thirdPersonAngle", "0", CVAR_CHEAT),
    ("cg_thirdPerson", "0", 0),
    ("cg_teamChatTime", "3000", CVAR_ARCHIVE),
    ("cg_teamChatHeight", "0", CVAR_ARCHIVE),
    ("cg_forceModel", "0", CVAR_ARCHIVE),
    ("cg_predictItems", "1", CVAR_USERINFO | CVAR_ARCHIVE),
    ("cg_deferPlayers", "1", CVAR_ARCHIVE),
    ("cg_drawTeamOverlay", "0", CVAR_ARCHIVE),
    ("cg_stats", "0", 0),
    ("cg_drawFriend", "1", CVAR_ARCHIVE),
    ("cg_teamChatsOnly", "0", CVAR_ARCHIVE),
    ("cg_cameraOrbit", "0", CVAR_CHEAT),
    ("cg_cameraOrbitDelay", "50", CVAR_ARCHIVE),
    ("cg_timescaleFadeEnd", "1", 0),
    ("cg_timescaleFadeSpeed", "0", 0),
    ("cg_scorePlums", "1", CVAR_USERINFO | CVAR_ARCHIVE),
    ("cg_smoothClients", "0", CVAR_USERINFO | CVAR_ARCHIVE),
    ("cg_noProjectileTrail", "0", CVAR_ARCHIVE),
    ("cg_oldRail", "1", CVAR_ARCHIVE),
    ("cg_oldRocket", "1", CVAR_ARCHIVE),
    ("cg_oldPlasma", "1", CVAR_ARCHIVE),
    ("cg_trueLightning", "0.0", CVAR_ARCHIVE),
    ("cg_noTaunt", "0", CVAR_ARCHIVE),
    // --- Renderer (code/renderergl1/tr_init.c: complete r_* inventory) ---
    ("r_allowExtensions", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_ext_compressed_textures", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_ext_multitexture", "1", CVAR_ARCHIVE | CVAR_LATCH),
    (
        "r_ext_compiled_vertex_array",
        "1",
        CVAR_ARCHIVE | CVAR_LATCH,
    ),
    ("r_ext_texture_env_add", "1", CVAR_ARCHIVE | CVAR_LATCH),
    (
        "r_ext_texture_filter_anisotropic",
        "0",
        CVAR_ARCHIVE | CVAR_LATCH,
    ),
    ("r_ext_max_anisotropy", "2", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_picmip", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_roundImagesDown", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_colorMipLevels", "0", CVAR_LATCH),
    ("r_detailtextures", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_texturebits", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_colorbits", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_stencilbits", "8", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_depthbits", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_ext_multisample", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_overBrightBits", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_ignorehwgamma", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_mode", "-2", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_fullscreen", "1", CVAR_ARCHIVE),
    ("r_noborder", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_customwidth", "1600", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_customheight", "1024", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_customPixelAspect", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_simpleMipMaps", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_vertexLight", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_uifullscreen", "0", 0),
    ("r_subdivisions", "4", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_stereoEnabled", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_ignoreFastPath", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_greyscale", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_displayRefresh", "0", CVAR_LATCH),
    ("r_fullbright", "0", CVAR_LATCH | CVAR_CHEAT),
    ("r_mapOverBrightBits", "2", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_intensity", "1", CVAR_LATCH),
    ("r_singleShader", "0", CVAR_CHEAT | CVAR_LATCH),
    ("r_lodCurveError", "250", CVAR_ARCHIVE | CVAR_CHEAT),
    ("r_lodbias", "0", CVAR_ARCHIVE),
    ("r_flares", "0", CVAR_ARCHIVE),
    ("r_znear", "4", CVAR_CHEAT),
    ("r_zproj", "64", CVAR_ARCHIVE),
    ("r_stereoSeparation", "64", CVAR_ARCHIVE),
    ("r_ignoreGLErrors", "1", CVAR_ARCHIVE),
    ("r_fastsky", "0", CVAR_ARCHIVE),
    ("r_inGameVideo", "1", CVAR_ARCHIVE),
    ("r_drawSun", "0", CVAR_ARCHIVE),
    ("r_dynamiclight", "1", CVAR_ARCHIVE),
    ("r_dlightBacks", "1", CVAR_ARCHIVE),
    ("r_finish", "0", CVAR_ARCHIVE),
    ("r_textureMode", "GL_LINEAR_MIPMAP_LINEAR", CVAR_ARCHIVE),
    ("r_swapInterval", "0", CVAR_ARCHIVE),
    ("r_gamma", "1", CVAR_ARCHIVE),
    ("r_facePlaneCull", "1", CVAR_ARCHIVE),
    ("r_railWidth", "16", CVAR_ARCHIVE),
    ("r_railCoreWidth", "6", CVAR_ARCHIVE),
    ("r_railSegmentLength", "32", CVAR_ARCHIVE),
    ("r_primitives", "0", CVAR_ARCHIVE),
    ("r_ambientScale", "0.6", CVAR_CHEAT),
    ("r_directedScale", "1", CVAR_CHEAT),
    ("r_anaglyphMode", "0", CVAR_ARCHIVE),
    ("r_showImages", "0", CVAR_TEMP),
    ("r_debuglight", "0", CVAR_TEMP),
    ("r_debugSort", "0", CVAR_CHEAT),
    ("r_printShaders", "0", 0),
    ("r_saveFontData", "0", 0),
    ("r_nocurves", "0", CVAR_CHEAT),
    ("r_drawworld", "1", CVAR_CHEAT),
    ("r_lightmap", "0", 0),
    ("r_portalOnly", "0", CVAR_CHEAT),
    ("r_flareSize", "40", CVAR_CHEAT),
    ("r_flareFade", "7", CVAR_CHEAT),
    ("r_flareCoeff", "150", CVAR_CHEAT),
    ("r_skipBackEnd", "0", CVAR_CHEAT),
    ("r_measureOverdraw", "0", CVAR_CHEAT),
    ("r_lodscale", "5", CVAR_CHEAT),
    ("r_norefresh", "0", CVAR_CHEAT),
    ("r_drawentities", "1", CVAR_CHEAT),
    ("r_ignore", "1", CVAR_CHEAT),
    ("r_nocull", "0", CVAR_CHEAT),
    ("r_novis", "0", CVAR_CHEAT),
    ("r_showcluster", "0", CVAR_CHEAT),
    ("r_speeds", "0", CVAR_CHEAT),
    ("r_verbose", "0", CVAR_CHEAT),
    ("r_logFile", "0", CVAR_CHEAT),
    ("r_debugSurface", "0", CVAR_CHEAT),
    ("r_nobind", "0", CVAR_CHEAT),
    ("r_showtris", "0", CVAR_CHEAT),
    ("r_showsky", "0", CVAR_CHEAT),
    ("r_shownormals", "0", CVAR_CHEAT),
    ("r_clear", "0", CVAR_CHEAT),
    ("r_offsetfactor", "-1", CVAR_CHEAT),
    ("r_offsetunits", "-2", CVAR_CHEAT),
    ("r_drawBuffer", "GL_BACK", CVAR_CHEAT),
    ("r_lockpvs", "0", CVAR_CHEAT),
    // --- OpenGL2 renderer cvars (renderergl2/tr_init.c) ---
    ("r_hdr", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_sunShadows", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_pshadowDist", "128", CVAR_ARCHIVE),
    ("r_normalMapping", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_specularMapping", "1", CVAR_ARCHIVE | CVAR_LATCH),
    ("r_autoExposure", "1", CVAR_ARCHIVE),
    ("r_noportals", "0", CVAR_CHEAT),
    ("r_marksOnTriangleMeshes", "0", CVAR_ARCHIVE),
    ("r_aviMotionJpegQuality", "90", CVAR_ARCHIVE),
    ("r_screenshotJpegQuality", "90", CVAR_ARCHIVE),
    ("r_maxpolys", "600", 0),
    ("r_maxpolyverts", "3000", 0),
    // --- Sound (code/client/snd_main.c, snd_dma.c) ---
    ("s_volume", "0.8", CVAR_ARCHIVE),
    ("s_musicvolume", "0.25", CVAR_ARCHIVE),
    ("s_muted", "0", CVAR_ROM),
    ("s_doppler", "1", CVAR_ARCHIVE),
    ("s_backend", "base", CVAR_ROM),
    ("s_muteWhenMinimized", "0", CVAR_ARCHIVE),
    ("s_muteWhenUnfocused", "0", CVAR_ARCHIVE),
    ("s_initsound", "1", 0),
    ("s_useOpenAL", "0", CVAR_ARCHIVE | CVAR_LATCH),
    ("s_mixahead", "0.2", CVAR_ARCHIVE),
    ("s_mixPreStep", "0.05", CVAR_ARCHIVE),
    ("s_show", "0", CVAR_CHEAT),
    ("s_testsound", "0", CVAR_CHEAT),
    // --- Server (code/server/sv_init.c) ---
    ("sv_hostname", "noname", CVAR_SERVERINFO | CVAR_ARCHIVE),
    (
        "sv_maxclients",
        "8",
        CVAR_SERVERINFO | CVAR_LATCH | CVAR_ARCHIVE,
    ),
    ("sv_privateClients", "0", CVAR_SERVERINFO),
    ("sv_privatePassword", "", CVAR_TEMP),
    ("sv_minRate", "0", CVAR_ARCHIVE | CVAR_SERVERINFO),
    ("sv_maxRate", "0", CVAR_ARCHIVE | CVAR_SERVERINFO),
    ("sv_dlRate", "100", CVAR_ARCHIVE | CVAR_SERVERINFO),
    ("sv_minPing", "0", CVAR_ARCHIVE | CVAR_SERVERINFO),
    ("sv_maxPing", "0", CVAR_ARCHIVE | CVAR_SERVERINFO),
    ("sv_floodProtect", "1", CVAR_ARCHIVE | CVAR_SERVERINFO),
    ("sv_keywords", "", CVAR_SERVERINFO),
    ("sv_pure", "1", CVAR_SYSTEMINFO),
    ("sv_voip", "1", CVAR_LATCH),
    ("sv_voipProtocol", "opus", CVAR_SYSTEMINFO | CVAR_ROM),
    ("sv_serverid", "0", CVAR_SYSTEMINFO | CVAR_ROM),
    ("sv_fps", "20", CVAR_TEMP),
    ("sv_timeout", "200", CVAR_TEMP),
    ("sv_zombietime", "2", CVAR_TEMP),
    ("sv_allowDownload", "0", CVAR_SERVERINFO),
    ("sv_dlURL", "", CVAR_SERVERINFO | CVAR_ARCHIVE),
    ("sv_wwwDownload", "0", CVAR_SYSTEMINFO),
    ("sv_wwwBaseURL", "", CVAR_SYSTEMINFO),
    ("sv_wwwDlDisconnected", "0", CVAR_SYSTEMINFO),
    ("sv_master1", "master.ioquake3.org", CVAR_ARCHIVE),
    ("sv_master2", "master.quake3arena.com", CVAR_ARCHIVE),
    ("sv_master3", "master.maverickservers.com", CVAR_ARCHIVE),
    ("sv_master4", "master.q3retro.com", CVAR_ARCHIVE),
    ("sv_master5", "", CVAR_ARCHIVE),
    ("sv_reconnectlimit", "3", 0),
    ("sv_showloss", "0", 0),
    ("sv_padPackets", "0", 0),
    ("sv_killserver", "0", 0),
    ("sv_mapChecksum", "", CVAR_ROM),
    ("sv_lanForceRate", "1", CVAR_ARCHIVE),
    ("sv_strictAuth", "1", CVAR_ARCHIVE),
    ("sv_banFile", "serverbans.dat", CVAR_ARCHIVE),
    ("sv_packetdelay", "0", CVAR_CHEAT),
    ("mapname", "nomap", CVAR_SERVERINFO | CVAR_ROM),
    ("nextmap", "", CVAR_TEMP),
    // --- Game, Bots & UI (code/game/g_main.c, g_bot.c, ai_main.c, code/q3_ui/ui_main.c) ---
    ("gamename", "baseq3", CVAR_SERVERINFO | CVAR_ROM),
    ("dmflags", "0", CVAR_SERVERINFO | CVAR_ARCHIVE),
    (
        "fraglimit",
        "20",
        CVAR_SERVERINFO | CVAR_ARCHIVE | CVAR_NORESTART,
    ),
    (
        "timelimit",
        "0",
        CVAR_SERVERINFO | CVAR_ARCHIVE | CVAR_NORESTART,
    ),
    (
        "capturelimit",
        "8",
        CVAR_SERVERINFO | CVAR_ARCHIVE | CVAR_NORESTART,
    ),
    (
        "g_gametype",
        "0",
        CVAR_SERVERINFO | CVAR_USERINFO | CVAR_LATCH,
    ),
    (
        "g_maxGameClients",
        "0",
        CVAR_SERVERINFO | CVAR_LATCH | CVAR_ARCHIVE,
    ),
    ("g_synchronousClients", "0", CVAR_SYSTEMINFO),
    ("g_friendlyFire", "0", CVAR_ARCHIVE),
    ("g_teamAutoJoin", "0", CVAR_ARCHIVE),
    ("g_teamForceBalance", "0", CVAR_ARCHIVE),
    ("g_warmup", "20", CVAR_ARCHIVE),
    ("g_doWarmup", "0", CVAR_ARCHIVE),
    ("g_log", "games.log", CVAR_ARCHIVE),
    ("g_logsync", "0", CVAR_ARCHIVE),
    ("g_password", "", CVAR_USERINFO),
    ("g_banIPs", "", CVAR_ARCHIVE),
    ("g_filterBan", "1", CVAR_ARCHIVE),
    ("g_needpass", "0", CVAR_SERVERINFO | CVAR_ROM),
    ("g_speed", "320", 0),
    ("g_gravity", "800", 0),
    ("g_knockback", "1000", 0),
    ("g_quadfactor", "3", 0),
    ("g_weaponrespawn", "5", 0),
    ("g_weaponTeamRespawn", "30", 0),
    ("g_forcerespawn", "20", CVAR_ARCHIVE),
    ("g_inactivity", "0", 0),
    ("g_debugMove", "0", 0),
    ("g_debugDamage", "0", 0),
    ("g_debugAlloc", "0", 0),
    ("g_motd", "", 0),
    ("g_podiumDist", "80", 0),
    ("g_podiumDrop", "70", 0),
    ("g_allowVote", "1", CVAR_ARCHIVE),
    ("g_listEntity", "0", 0),
    ("g_smoothClients", "1", 0),
    ("g_rankings", "0", 0),
    ("g_localTeamPref", "", 0),
    ("g_redTeam", "Stroggs", CVAR_SERVERINFO | CVAR_ARCHIVE),
    ("g_blueTeam", "Pagans", CVAR_SERVERINFO | CVAR_ARCHIVE),
    ("g_spSkill", "2", CVAR_ARCHIVE | CVAR_LATCH),
    ("g_spScores1", "", CVAR_ARCHIVE),
    ("g_spScores2", "", CVAR_ARCHIVE),
    ("g_spScores3", "", CVAR_ARCHIVE),
    ("g_spScores4", "", CVAR_ARCHIVE),
    ("g_spScores5", "", CVAR_ARCHIVE),
    ("g_spAwards", "", CVAR_ARCHIVE),
    ("g_spVideos", "", CVAR_ARCHIVE),
    ("g_arenasFile", "", CVAR_INIT | CVAR_ROM),
    ("g_botsFile", "", CVAR_INIT | CVAR_ROM),
    ("pmove_fixed", "1", CVAR_SYSTEMINFO),
    ("pmove_msec", "8", CVAR_SYSTEMINFO),
    ("bot_enable", "1", 0),
    ("bot_minplayers", "0", CVAR_SERVERINFO),
    ("bot_nochat", "0", 0),
    ("bot_challenge", "0", 0),
    ("bot_thinktime", "100", CVAR_CHEAT),
    ("bot_pause", "0", CVAR_CHEAT),
    ("bot_report", "0", CVAR_CHEAT),
    ("bot_developer", "0", CVAR_CHEAT),
    ("bot_fastchat", "0", 0),
    ("bot_rocketjump", "1", 0),
    ("bot_grapple", "0", 0),
    ("ui_ffa_fraglimit", "20", CVAR_ARCHIVE),
    ("ui_ffa_timelimit", "0", CVAR_ARCHIVE),
    ("ui_tourney_fraglimit", "0", CVAR_ARCHIVE),
    ("ui_tourney_timelimit", "15", CVAR_ARCHIVE),
    ("ui_team_fraglimit", "0", CVAR_ARCHIVE),
    ("ui_team_timelimit", "20", CVAR_ARCHIVE),
    ("ui_team_friendly", "1", CVAR_ARCHIVE),
    ("ui_ctf_capturelimit", "8", CVAR_ARCHIVE),
    ("ui_ctf_timelimit", "30", CVAR_ARCHIVE),
    ("ui_ctf_friendly", "0", CVAR_ARCHIVE),
    ("ui_browserMaster", "1", CVAR_ARCHIVE),
    ("ui_browserGameType", "0", CVAR_ARCHIVE),
    ("ui_browserSortKey", "4", CVAR_ARCHIVE),
    ("ui_browserShowFull", "1", CVAR_ARCHIVE),
    ("ui_browserShowEmpty", "1", CVAR_ARCHIVE),
    ("ui_cdkeychecked", "0", CVAR_ROM),
    ("ui_ioq3", "1", CVAR_ROM),
];

/// Maximum number of bytes in the in-game chat prompt (`MAX_SAY_TEXT - 1`).
pub const MAX_CHAT_INPUT_LEN: usize = 149;

/// Structured host-level command parsed from console command dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostCommand {
    /// Broadcast chat message (`say <text>`).
    Say(String),
    /// Team chat message (`say_team <text>`).
    SayTeam(String),
    /// Private message to a player (`tell <target> <text>`).
    Tell {
        /// Target player slot number or name.
        target: String,
        /// Message body.
        text: String,
    },
    /// Open the in-game `say: ` chat prompt (`messagemode`).
    MessageMode,
    /// Open the in-game `say_team: ` chat prompt (`messagemode2`).
    MessageMode2,
    /// Any other host-dispatched command string (e.g. `map`, `vid_restart`, `connect`).
    Raw(String),
}

impl HostCommand {
    /// Parse a queued host command string into a typed [`HostCommand`].
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        let (head, rest) = trimmed
            .split_once(char::is_whitespace)
            .map_or((trimmed, ""), |(c, r)| (c, r.trim()));
        if head.eq_ignore_ascii_case("say") {
            Self::Say(rest.to_owned())
        } else if head.eq_ignore_ascii_case("say_team") {
            Self::SayTeam(rest.to_owned())
        } else if head.eq_ignore_ascii_case("tell") {
            let (target, text) = rest
                .split_once(char::is_whitespace)
                .map_or((rest, ""), |(t, msg)| (t.trim(), msg.trim()));
            Self::Tell {
                target: target.to_owned(),
                text: text.to_owned(),
            }
        } else if head.eq_ignore_ascii_case("messagemode") {
            Self::MessageMode
        } else if head.eq_ignore_ascii_case("messagemode2") {
            Self::MessageMode2
        } else {
            Self::Raw(trimmed.to_owned())
        }
    }

    /// Format this host command back into a console host command line.
    #[must_use]
    pub fn to_command_string(&self) -> String {
        match self {
            Self::Say(text) => {
                if text.is_empty() {
                    "say".to_owned()
                } else {
                    format!("say {text}")
                }
            }
            Self::SayTeam(text) => {
                if text.is_empty() {
                    "say_team".to_owned()
                } else {
                    format!("say_team {text}")
                }
            }
            Self::Tell { target, text } => {
                if target.is_empty() {
                    "tell".to_owned()
                } else if text.is_empty() {
                    format!("tell {target}")
                } else {
                    format!("tell {target} {text}")
                }
            }
            Self::MessageMode => "messagemode".to_owned(),
            Self::MessageMode2 => "messagemode2".to_owned(),
            Self::Raw(raw) => raw.clone(),
        }
    }
}

/// Active in-game chat input prompt mode (`messagemode` / `messagemode2`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChatPromptMode {
    /// Global chat prompt (`messagemode` -> `say: `).
    Say,
    /// Team chat prompt (`messagemode2` -> `say_team: `).
    SayTeam,
}

impl ChatPromptMode {
    /// Authentic Quake III prompt label drawn at top-left (`Con_DrawNotify`).
    #[must_use]
    pub const fn prompt_label(self) -> &'static str {
        match self {
            Self::Say => "say: ",
            Self::SayTeam => "say_team: ",
        }
    }
}

/// Result of dispatching a key event to [`ChatPromptState`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChatPromptAction {
    /// Key was handled while the prompt stays open.
    Consumed,
    /// Prompt was cancelled (Escape or Enter on empty input) and cleared.
    Cancelled,
    /// Prompt was submitted via Enter with a non-empty message.
    Submit(HostCommand),
}

/// Interactive in-game chat input prompt (`messagemode` / `messagemode2`, `Message_Key`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ChatPromptState {
    mode: Option<ChatPromptMode>,
    input: Vec<u8>,
    cursor: usize,
}

impl ChatPromptState {
    /// Create a closed, empty chat prompt.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: None,
            input: Vec::new(),
            cursor: 0,
        }
    }

    /// Open the chat prompt in `mode` (`Con_MessageMode_f` / `Con_MessageMode2_f`).
    pub fn open(&mut self, mode: ChatPromptMode) {
        self.mode = Some(mode);
        self.input.clear();
        self.cursor = 0;
    }

    /// Cancel and clear the chat prompt.
    pub fn cancel(&mut self) {
        self.mode = None;
        self.input.clear();
        self.cursor = 0;
    }

    /// Whether the chat prompt is currently capturing input (`KEYCATCH_MESSAGE`).
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.mode.is_some()
    }

    /// Active prompt mode, if open.
    #[must_use]
    pub const fn mode(&self) -> Option<ChatPromptMode> {
        self.mode
    }

    /// Current typed input bytes.
    #[must_use]
    pub fn input(&self) -> &[u8] {
        &self.input
    }

    /// Current cursor byte offset inside [`Self::input`].
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Insert a printable ASCII character into the active chat prompt (`Field_CharEvent`).
    pub fn handle_char(&mut self, ch: char) {
        if !self.is_active() || !(ch.is_ascii_graphic() || ch == ' ') {
            return;
        }
        if self.input.len() >= MAX_CHAT_INPUT_LEN {
            return;
        }
        let Ok(byte) = u8::try_from(ch) else {
            return;
        };
        let cursor = self.cursor.min(self.input.len());
        self.input.insert(cursor, byte);
        self.cursor = cursor + 1;
    }

    /// Insert sanitized single-line clipboard text at the cursor in the active chat prompt.
    pub fn paste_text(&mut self, text: &str) {
        if !self.is_active() {
            return;
        }
        let remaining = MAX_CHAT_INPUT_LEN.saturating_sub(self.input.len());
        if remaining == 0 {
            return;
        }
        let sanitized = crate::clipboard::sanitize_single_line_paste(text, remaining);
        for ch in sanitized.chars() {
            self.handle_char(ch);
        }
    }

    /// Handle a Quake key code while the chat prompt is active (`Message_Key`).
    pub fn handle_key(&mut self, key: i32) -> ChatPromptAction {
        let Some(mode) = self.mode else {
            return ChatPromptAction::Consumed;
        };
        match key {
            KEY_ESCAPE => {
                self.cancel();
                ChatPromptAction::Cancelled
            }
            KEY_ENTER | KEY_KP_ENTER => {
                let raw = std::mem::take(&mut self.input);
                self.mode = None;
                self.cursor = 0;
                let text = String::from_utf8_lossy(&raw).trim().to_owned();
                if text.is_empty() {
                    ChatPromptAction::Cancelled
                } else {
                    let cmd = match mode {
                        ChatPromptMode::Say => HostCommand::Say(text),
                        ChatPromptMode::SayTeam => HostCommand::SayTeam(text),
                    };
                    ChatPromptAction::Submit(cmd)
                }
            }
            KEY_BACKSPACE => {
                let cursor = self.cursor.min(self.input.len());
                if cursor > 0 {
                    self.input.remove(cursor - 1);
                    self.cursor = cursor - 1;
                }
                ChatPromptAction::Consumed
            }
            KEY_DEL => {
                let cursor = self.cursor.min(self.input.len());
                if cursor < self.input.len() {
                    self.input.remove(cursor);
                }
                ChatPromptAction::Consumed
            }
            KEY_LEFTARROW => {
                self.cursor = self.cursor.saturating_sub(1);
                ChatPromptAction::Consumed
            }
            KEY_RIGHTARROW => {
                self.cursor = (self.cursor + 1).min(self.input.len());
                ChatPromptAction::Consumed
            }
            KEY_HOME => {
                self.cursor = 0;
                ChatPromptAction::Consumed
            }
            KEY_END => {
                self.cursor = self.input.len();
                ChatPromptAction::Consumed
            }
            _ => ChatPromptAction::Consumed,
        }
    }
}

/// One line of console scrollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleLine {
    /// Raw line bytes (Quake color codes are preserved).
    pub text: Vec<u8>,
    /// Timestamp at which the line was printed, if it should be notified.
    pub notify_ms: Option<u32>,
}

#[derive(Debug)]
struct CompletionState {
    token_start: usize,
    matches: Vec<Vec<u8>>,
    index: Option<usize>,
    current: Vec<u8>,
}

/// Console model: scrollback, editing and command execution.
#[derive(Debug)]
pub struct ConsoleState {
    cmd: CmdSystem,
    cvars: CvarSystem,
    open: bool,
    display_frac: f32,
    final_frac: f32,
    columns: usize,
    input: Vec<u8>,
    cursor: usize,
    history: Vec<Vec<u8>>,
    history_pos: usize,
    history_draft: Vec<u8>,
    completion: Option<CompletionState>,
    scroll: usize,
    lines: Vec<ConsoleLine>,
    clock_ms: u32,
    quit_requested: bool,
    host_commands: Vec<String>,
    vstr_depth: usize,
    write_dir: Option<PathBuf>,
}

impl Default for ConsoleState {
    fn default() -> Self {
        Self::new()
    }
}

impl ConsoleState {
    /// Create a console with default cvars and an empty scrollback.
    #[must_use]
    pub fn new() -> Self {
        let mut cmd = CmdSystem::new();
        cmd.cbuf_init();
        let mut cvars = CvarSystem::new();
        cvars.init();
        for &(name, value, flags) in DEFAULT_CVARS {
            let _ = cvars.get(Some(name.as_bytes()), Some(value.as_bytes()), flags);
        }
        Self {
            cmd,
            cvars,
            open: false,
            display_frac: 0.0,
            final_frac: 0.0,
            columns: CONSOLE_COLUMNS,
            input: Vec::new(),
            cursor: 0,
            history: Vec::new(),
            history_pos: 0,
            history_draft: Vec::new(),
            completion: None,
            scroll: 0,
            lines: Vec::new(),
            clock_ms: 0,
            quit_requested: false,
            host_commands: Vec::new(),
            vstr_depth: 0,
            write_dir: None,
        }
    }

    /// Configure the writable game directory (`baseq3/` or `~/.q3a/baseq3/`) used for
    /// relative `condump` output paths.
    pub fn set_write_dir(&mut self, dir: PathBuf) {
        self.write_dir = Some(dir);
    }

    /// Flip the console open or closed.
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    /// Open the console (idempotent).
    pub fn open(&mut self) {
        if self.open {
            return;
        }
        self.open = true;
        self.final_frac = OPEN_FRAC;
        self.scroll = 0;
        self.history_pos = self.history.len();
        self.history_draft.clear();
        self.completion = None;
    }

    /// Close the console (idempotent). Clears the input when `con_autoclear`.
    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.final_frac = 0.0;
        if self.cvar_int("con_autoclear") != 0 {
            self.input.clear();
            self.cursor = 0;
            self.completion = None;
        }
    }

    /// Whether the console is logically open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Advance the drop-down animation and notification clock.
    pub fn update(&mut self, now_ms: u32, dt_ms: f32) {
        self.clock_ms = now_ms;
        self.final_frac = if self.open { OPEN_FRAC } else { 0.0 };
        if dt_ms <= 0.0 {
            return;
        }
        let speed = self.cvar_float("scr_conspeed").max(0.0);
        let step = speed * dt_ms / 1000.0;
        if self.display_frac < self.final_frac {
            self.display_frac = (self.display_frac + step).min(self.final_frac);
        } else {
            self.display_frac = (self.display_frac - step).max(self.final_frac);
        }
        self.display_frac = self.display_frac.clamp(0.0, 1.0);
    }

    /// Current drop-down fraction.
    #[must_use]
    pub const fn display_frac(&self) -> f32 {
        self.display_frac
    }

    /// Set the wrap width, clamped to a usable range.
    pub fn set_columns(&mut self, columns: usize) {
        self.columns = columns.clamp(MIN_COLUMNS, MAX_COLUMNS);
    }

    /// Current wrap width.
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// Append text to the scrollback, wrapping and splitting on line breaks.
    pub fn print(&mut self, text: &str) {
        let width = self.columns.max(MIN_COLUMNS);
        let was_scrolled = self.scroll > 0;
        let mut inserted = 0_usize;
        for segment in output_segments(text) {
            if segment.is_empty() {
                self.lines.push(ConsoleLine {
                    text: Vec::new(),
                    notify_ms: Some(self.clock_ms),
                });
                inserted += 1;
            } else {
                for chunk in segment.as_bytes().chunks(width) {
                    self.lines.push(ConsoleLine {
                        text: chunk.to_vec(),
                        notify_ms: Some(self.clock_ms),
                    });
                    inserted += 1;
                }
            }
        }
        if was_scrolled {
            self.scroll += inserted;
        }
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        if excess > 0 {
            self.lines.drain(0..excess);
        }
        self.scroll = self.scroll.min(self.lines.len());
    }

    /// Execute a console line, dispatching builtins before `CmdSystem`.
    pub fn execute_line(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let command_line = trimmed
            .strip_prefix('/')
            .or_else(|| trimmed.strip_prefix('\\'))
            .unwrap_or(trimmed)
            .trim();
        if command_line.is_empty() {
            return;
        }
        self.cmd.tokenize_string(Some(command_line.as_bytes()));
        let tokens: Vec<String> = (0..self.cmd.argc())
            .map(|index| String::from_utf8_lossy(self.cmd.argv(index)).into_owned())
            .collect();
        let Some(name) = tokens.first() else {
            return;
        };
        let lowered = name.to_ascii_lowercase();
        if self.run_builtin(&lowered, &tokens) {
            return;
        }
        if self.cmd.find_command(name.as_bytes()) {
            self.cmd.execute_string(command_line.as_bytes());
        } else if self.cvars.exists(name.as_bytes()) {
            self.exec_bare_cvar(name, &tokens[1..]);
        } else {
            self.print(&format!("Unknown command \"{name}\"\n"));
        }
    }

    /// Execute a batch of UI-produced commands separated by newlines or `;`
    /// while respecting double-quoted arguments.
    pub fn exec_ui_command(&mut self, text: &str) {
        let mut start = 0;
        let mut in_quotes = false;
        for (idx, ch) in text.char_indices() {
            match ch {
                '"' => in_quotes = !in_quotes,
                '\n' | '\r' | ';' if !in_quotes => {
                    if let Some(piece) = text.get(start..idx) {
                        let command = piece.trim();
                        if !command.is_empty() {
                            self.execute_line(command);
                        }
                    }
                    start = idx + ch.len_utf8();
                }
                _ => {}
            }
        }
        if let Some(tail) = text.get(start..) {
            let command = tail.trim();
            if !command.is_empty() {
                self.execute_line(command);
            }
        }
    }

    /// Handle a printable character.
    pub fn handle_char(&mut self, ch: char) {
        if !self.open || !(ch.is_ascii_graphic() || ch == ' ') {
            return;
        }
        if self.input.len() >= MAX_INPUT_LEN {
            return;
        }
        let Ok(byte) = u8::try_from(ch) else {
            return;
        };
        let cursor = self.cursor.min(self.input.len());
        self.input.insert(cursor, byte);
        self.cursor = cursor + 1;
        self.completion = None;
    }

    /// Insert sanitized single-line clipboard text at the current cursor position.
    pub fn paste_text(&mut self, text: &str) {
        if !self.open {
            return;
        }
        let remaining = MAX_INPUT_LEN.saturating_sub(self.input.len());
        if remaining == 0 {
            return;
        }
        let sanitized = crate::clipboard::sanitize_single_line_paste(text, remaining);
        for ch in sanitized.chars() {
            self.handle_char(ch);
        }
    }

    /// Submit an interactive console line using authentic `Console_Key` routing:
    ///
    /// - When **not in-game** (`in_game == false`, e.g., main menu / disconnected / connecting):
    ///   plain input without a leading `/` or `\` is treated as a command (conceptually
    ///   prepending `/`).
    /// - When **in-game** (`in_game == true`) and `con_autochat != 0`:
    ///   - Input starting with `/` or `\` strips the leading slash and executes as a command.
    ///   - Plain input NOT starting with `/` or `\` is sent as chat (`say <text>`) and is
    ///     never executed as a command or reported as `Unknown command`.
    /// - When `con_autochat == 0`: all input executes as a command regardless of `in_game`.
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "in_game reflects clc.state == CA_ACTIVE for authentic Console_Key autochat routing"
    )]
    pub fn submit_line_with_context(&mut self, line: &str, in_game: bool) {
        if line.is_empty() {
            return;
        }
        if line.starts_with('/') || line.starts_with('\\') {
            self.execute_line(line);
            return;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        if in_game && self.cvar_int("con_autochat") != 0 {
            self.push_host_command("say", trimmed);
        } else {
            self.execute_line(trimmed);
        }
    }

    /// Handle a Quake key code (main menu / non-in-game context).
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors Q3 key handling modifier flags"
    )]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "convenience wrapper for main-menu / test console input; platform uses handle_key_with_context"
        )
    )]
    pub fn handle_key(&mut self, key: i32, ctrl: bool, shift: bool) {
        self.handle_key_with_context(key, ctrl, shift, false);
    }

    /// Handle a Quake key code with explicit in-game connection context (`clc.state == CA_ACTIVE`).
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "mirrors Q3 key handling modifier flags plus active connection state"
    )]
    pub fn handle_key_with_context(&mut self, key: i32, ctrl: bool, _shift: bool, in_game: bool) {
        if !self.open {
            return;
        }
        if ctrl && key == KEY_L {
            self.lines.clear();
            self.scroll = 0;
            return;
        }
        if ctrl && key == KEY_P {
            self.history_up();
            return;
        }
        if ctrl && key == KEY_N {
            self.history_down();
            return;
        }
        match key {
            KEY_TAB => self.complete(),
            KEY_ENTER | KEY_KP_ENTER => self.submit_with_context(in_game),
            KEY_ESCAPE => self.close(),
            KEY_UPARROW => self.history_up(),
            KEY_DOWNARROW => self.history_down(),
            KEY_PGUP => {
                self.scroll = (self.scroll + 2).min(self.lines.len());
            }
            KEY_PGDN => {
                self.scroll = self.scroll.saturating_sub(2);
            }
            KEY_HOME => {
                if ctrl {
                    self.scroll = self.lines.len();
                } else {
                    self.cursor = 0;
                }
            }
            KEY_END => {
                if ctrl {
                    self.scroll = 0;
                } else {
                    self.cursor = self.input.len();
                }
            }
            KEY_LEFTARROW => self.move_left(ctrl),
            KEY_RIGHTARROW => self.move_right(ctrl),
            KEY_BACKSPACE => self.backspace(),
            KEY_DEL => self.delete(),
            _ => {}
        }
    }

    /// Current input bytes.
    #[must_use]
    pub fn input(&self) -> &[u8] {
        &self.input
    }

    /// Current input line as UTF-8 text.
    #[must_use]
    pub fn input_line(&self) -> &str {
        std::str::from_utf8(&self.input).unwrap_or("")
    }

    /// Current input cursor byte offset.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Scrollback lines.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "console inspection API kept for tests and future client tools"
        )
    )]
    pub fn lines(&self) -> &[ConsoleLine] {
        &self.lines
    }

    /// Lines scrolled up from the bottom.
    #[must_use]
    pub const fn scroll(&self) -> usize {
        self.scroll
    }

    /// Return the last `rows` lines before the scroll offset, chronologically.
    #[must_use]
    pub fn visible_lines(&self, rows: usize) -> Vec<&[u8]> {
        let end = self.lines.len().saturating_sub(self.scroll);
        let start = end.saturating_sub(rows);
        self.lines[start..end]
            .iter()
            .map(|line| line.text.as_slice())
            .collect()
    }

    /// Return recent notified lines, newest-last.
    #[must_use]
    pub fn notify_lines(&self, now_ms: u32, rows: usize) -> Vec<&[u8]> {
        let seconds = self.cvar_float("con_notifytime").max(0.0);
        let duration = notify_duration_ms(seconds);
        let configured = usize::try_from(self.cvar_int("con_notifylines").max(1)).unwrap_or(1);
        let limit = rows.min(configured);
        if limit == 0 {
            return Vec::new();
        }
        let mut lines: Vec<&[u8]> = self
            .lines
            .iter()
            .rev()
            .filter(|line| {
                line.notify_ms
                    .is_some_and(|stamp| now_ms.wrapping_sub(stamp) <= duration)
            })
            .take(limit)
            .map(|line| line.text.as_slice())
            .collect();
        lines.reverse();
        lines
    }

    /// Read a cvar as `f32`.
    #[must_use]
    pub fn cvar_float(&self, name: &str) -> f32 {
        self.cvars.variable_value(name.as_bytes())
    }

    /// Read a cvar as `i32`.
    #[must_use]
    pub fn cvar_int(&self, name: &str) -> i32 {
        self.cvars.variable_integer_value(name.as_bytes())
    }

    /// Configured AVI capture framerate (`cl_aviFrameRate`, default `25`).
    #[must_use]
    pub fn avi_frame_rate(&self) -> i32 {
        self.cvar_int("cl_aviFrameRate")
    }

    /// Whether Motion JPEG (`MJPG`) encoding is enabled for AVI capture (`cl_aviMotionJpeg`, default `1`).
    #[must_use]
    pub fn avi_motion_jpeg(&self) -> bool {
        self.cvar_int("cl_aviMotionJpeg") != 0
    }

    /// Motion JPEG quality (`r_aviMotionJpegQuality`, clamped to `1..=100`, default `90`).
    #[must_use]
    pub fn avi_motion_jpeg_quality(&self) -> u8 {
        u8::try_from(self.cvar_int("r_aviMotionJpegQuality").clamp(1, 100)).unwrap_or(90)
    }

    /// Read a cvar as a lossy UTF-8 string.
    #[must_use]
    pub fn cvar_string(&self, name: &str) -> String {
        let value = self.cvars.variable_string(name.as_bytes());
        String::from_utf8_lossy(&value).into_owned()
    }

    /// Read a cvar's registered default/reset string, if any.
    #[must_use]
    pub fn cvar_default(&self, name: &str) -> Option<String> {
        self.cvars
            .reset_string(name.as_bytes())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Read-only access to the underlying [`CvarSystem`] (used by `writeconfig`).
    #[must_use]
    pub const fn cvars(&self) -> &CvarSystem {
        &self.cvars
    }

    /// Mutable access to the underlying [`CvarSystem`] (used by `cgame.qvm` cvar registration).
    pub const fn cvars_mut(&mut self) -> &mut CvarSystem {
        &mut self.cvars
    }

    /// All cvar names as lossy UTF-8 strings.
    #[must_use]
    pub fn cvar_names(&self) -> Vec<String> {
        self.cvars
            .ordered_names()
            .into_iter()
            .map(|name| String::from_utf8_lossy(&name).into_owned())
            .collect()
    }

    /// All registered console command names (builtin + `CmdSystem`), sorted.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "command inventory inspection API used by tests and diagnostics"
        )
    )]
    pub fn command_names(&self) -> Vec<String> {
        let mut names: Vec<String> = BUILTIN_COMMANDS.iter().map(|&s| s.to_owned()).collect();
        names.extend(
            self.cmd
                .command_names()
                .into_iter()
                .map(|name| String::from_utf8_lossy(&name).into_owned()),
        );
        names.sort_by_key(|name| name.to_ascii_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        names
    }

    /// Set a cvar from outside the console (UI, config, ...).
    pub fn set_cvar_external(&mut self, name: &str, value: &str) {
        if !name.is_empty() {
            self.cvars.set(name.as_bytes(), value.as_bytes());
        }
    }

    /// Whether a quit has been requested.
    #[must_use]
    pub const fn should_quit(&self) -> bool {
        self.quit_requested
    }

    /// Take the quit request, resetting it.
    pub fn take_quit(&mut self) -> bool {
        let requested = self.quit_requested;
        self.quit_requested = false;
        requested
    }

    /// Drain pending host-level commands (`map`, `spmap`, `devmap`, `spdevmap`, `disconnect`,
    /// `say`, `say_team`, `tell`, `messagemode`, `messagemode2`, ...) queued from the console or `ui.qvm`.
    pub fn drain_host_commands(&mut self) -> Vec<String> {
        std::mem::take(&mut self.host_commands)
    }

    /// Drain pending host-level commands parsed as structured [`HostCommand`] values.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "structured host command drain API used by tests and chat dispatch"
        )
    )]
    pub fn drain_typed_host_commands(&mut self) -> Vec<HostCommand> {
        self.drain_host_commands()
            .into_iter()
            .map(|raw| HostCommand::parse(&raw))
            .collect()
    }

    /// Queue a structured [`HostCommand`] for execution by the platform host loop.
    pub fn queue_host_command(&mut self, cmd: &HostCommand) {
        self.host_commands.push(cmd.to_command_string());
    }

    fn push_line(&mut self, text: Vec<u8>) {
        let was_scrolled = self.scroll > 0;
        self.lines.push(ConsoleLine {
            text,
            notify_ms: Some(self.clock_ms),
        });
        if was_scrolled {
            self.scroll += 1;
        }
        let excess = self.lines.len().saturating_sub(MAX_LINES);
        if excess > 0 {
            self.lines.drain(0..excess);
        }
        self.scroll = self.scroll.min(self.lines.len());
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "in_game reflects clc.state == CA_ACTIVE for authentic Console_Key autochat routing"
    )]
    fn submit_with_context(&mut self, in_game: bool) {
        if self.input.is_empty() {
            return;
        }
        let input = self.input.clone();
        let mut echoed = Vec::with_capacity(input.len() + 1);
        echoed.push(b']');
        echoed.extend_from_slice(&input);
        self.push_line(echoed);
        self.history.push(input.clone());
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
        self.history_pos = self.history.len();
        self.history_draft.clear();
        self.input.clear();
        self.cursor = 0;
        self.completion = None;
        let line = String::from_utf8_lossy(&input).into_owned();
        self.submit_line_with_context(&line, in_game);
    }

    fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        if self.history_pos == self.history.len() {
            self.history_draft = self.input.clone();
        }
        if self.history_pos > 0 {
            self.history_pos -= 1;
            self.input = self.history[self.history_pos].clone();
            self.cursor = self.input.len();
            self.completion = None;
        }
    }

    fn history_down(&mut self) {
        if self.history_pos >= self.history.len() {
            return;
        }
        self.history_pos += 1;
        if self.history_pos == self.history.len() {
            self.input = self.history_draft.clone();
        } else {
            self.input = self.history[self.history_pos].clone();
        }
        self.cursor = self.input.len();
        self.completion = None;
    }

    fn backspace(&mut self) {
        if self.cursor > 0 {
            let cursor = self.cursor.min(self.input.len());
            if cursor > 0 {
                self.input.remove(cursor - 1);
                self.cursor = cursor - 1;
            }
        }
        self.completion = None;
    }

    fn delete(&mut self) {
        let cursor = self.cursor.min(self.input.len());
        if cursor < self.input.len() {
            self.input.remove(cursor);
        }
        self.completion = None;
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "ctrl selects word-wise cursor movement"
    )]
    fn move_left(&mut self, ctrl: bool) {
        if ctrl {
            let mut index = self.cursor.min(self.input.len());
            while index > 0 && self.input[index - 1].is_ascii_whitespace() {
                index -= 1;
            }
            while index > 0 && !self.input[index - 1].is_ascii_whitespace() {
                index -= 1;
            }
            self.cursor = index;
        } else {
            self.cursor = self.cursor.saturating_sub(1);
        }
        self.completion = None;
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "ctrl selects word-wise cursor movement"
    )]
    fn move_right(&mut self, ctrl: bool) {
        if ctrl {
            let mut index = self.cursor.min(self.input.len());
            while index < self.input.len() && !self.input[index].is_ascii_whitespace() {
                index += 1;
            }
            while index < self.input.len() && self.input[index].is_ascii_whitespace() {
                index += 1;
            }
            self.cursor = index;
        } else {
            self.cursor = (self.cursor + 1).min(self.input.len());
        }
        self.completion = None;
    }

    fn complete(&mut self) {
        let cursor = self.cursor.min(self.input.len());
        let raw_token_start = self.input[..cursor]
            .iter()
            .rposition(u8::is_ascii_whitespace)
            .map_or(0, |index| index + 1);
        let is_first = !self.input[..raw_token_start]
            .iter()
            .any(u8::is_ascii_whitespace);
        let token_start =
            if is_first && raw_token_start == 0 && matches!(self.input.first(), Some(b'/' | b'\\'))
            {
                1
            } else {
                raw_token_start
            };
        let prefix = String::from_utf8_lossy(&self.input[token_start..cursor]).into_owned();

        let mut cycle = None;
        if let Some(state) = &mut self.completion
            && state.token_start == token_start
            && state.current.as_slice() == &self.input[token_start..cursor]
        {
            let index = state
                .index
                .map_or(0, |current| (current + 1) % state.matches.len());
            let candidate = state.matches[index].clone();
            state.index = Some(index);
            state.current.clone_from(&candidate);
            cycle = Some(candidate);
        }
        if let Some(candidate) = cycle {
            self.replace_token(token_start, cursor, &candidate, false);
            return;
        }

        let candidates = if is_first {
            command_candidates(&self.cmd, &self.cvars)
        } else {
            let first = self.input[..raw_token_start]
                .split(u8::is_ascii_whitespace)
                .find(|part| !part.is_empty());
            let Some(first) = first else {
                return;
            };
            let first_clean = first
                .strip_prefix(b"/")
                .or_else(|| first.strip_prefix(b"\\"))
                .unwrap_or(first);
            let first_lower = String::from_utf8_lossy(first_clean).to_ascii_lowercase();
            if matches!(
                first_lower.as_str(),
                "set" | "seta" | "sets" | "setu" | "toggle" | "print" | "reset" | "unset" | "vstr"
            ) {
                let mut names = self.cvars.ordered_names();
                names.sort_by_key(|n| n.to_ascii_lowercase());
                names
            } else {
                return;
            }
        };
        let matches: Vec<Vec<u8>> = candidates
            .into_iter()
            .filter(|candidate| starts_with_ignore_case(candidate, prefix.as_bytes()))
            .collect();
        if matches.is_empty() {
            return;
        }
        if matches.len() == 1 {
            let candidate = matches[0].clone();
            self.replace_token(token_start, cursor, &candidate, true);
            self.completion = None;
            return;
        }
        let common = longest_common_prefix(&matches);
        if common.len() > prefix.len() {
            self.replace_token(token_start, cursor, &common, false);
            self.completion = Some(CompletionState {
                token_start,
                matches,
                index: None,
                current: common,
            });
        } else {
            self.completion = Some(CompletionState {
                token_start,
                matches,
                index: None,
                current: prefix.into_bytes(),
            });
        }
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "command completions append a separating space"
    )]
    fn replace_token(&mut self, start: usize, end: usize, candidate: &[u8], append_space: bool) {
        if start > end || end > self.input.len() {
            return;
        }
        self.input.splice(start..end, candidate.iter().copied());
        self.cursor = start + candidate.len();
        if append_space && self.cursor == self.input.len() {
            self.input.push(b' ');
            self.cursor += 1;
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "dispatches the complete authentic Q3A / ioquake3 console command table"
    )]
    fn run_builtin(&mut self, name: &str, tokens: &[String]) -> bool {
        match name {
            "echo" => {
                let message = tokens[1..].join(" ");
                self.print(&format!("{message}\n"));
                true
            }
            "clear" => {
                self.lines.clear();
                self.scroll = 0;
                true
            }
            "condump" => {
                self.builtin_condump(tokens);
                true
            }
            "toggleconsole" => {
                self.toggle();
                true
            }
            "quit" | "exit" => {
                self.quit_requested = true;
                true
            }
            "cmdlist" => {
                self.builtin_cmdlist(tokens.get(1).map(String::as_str));
                true
            }
            "cvarlist" => {
                self.builtin_cvarlist(tokens.get(1).map(String::as_str));
                true
            }
            "cvar_modified" => {
                self.builtin_cvar_modified();
                true
            }
            "find" => {
                self.builtin_find(tokens);
                true
            }
            "set" => {
                self.builtin_set_with_flags(tokens, 0);
                true
            }
            "seta" => {
                self.builtin_set_with_flags(tokens, CVAR_ARCHIVE);
                true
            }
            "sets" => {
                self.builtin_set_with_flags(tokens, CVAR_SERVERINFO);
                true
            }
            "setu" => {
                self.builtin_setu(tokens);
                true
            }
            "reset" => {
                self.builtin_reset(tokens);
                true
            }
            "unset" => {
                self.builtin_unset(tokens);
                true
            }
            "cvar_restart" => {
                self.cvars.restart(false);
                self.print("Cvars reset to default values.\n");
                true
            }
            "toggle" => {
                self.builtin_toggle(tokens);
                true
            }
            "vstr" => {
                self.builtin_vstr(tokens);
                true
            }
            "print" => {
                self.builtin_print(tokens);
                true
            }
            "version" => {
                let ver = self.cvar_string("version");
                self.print(&format!("\"version\" is:\"{ver}\"\n"));
                true
            }
            "meminfo" => {
                self.builtin_meminfo();
                true
            }
            "userinfo" | "clientinfo" => {
                self.builtin_print_info_bit("User info settings:", CVAR_USERINFO);
                true
            }
            "serverinfo" => {
                self.builtin_print_info_bit("Server info settings:", CVAR_SERVERINFO);
                true
            }
            "systeminfo" => {
                self.builtin_print_info_bit("System info settings:", CVAR_SYSTEMINFO);
                true
            }
            "model" => {
                if tokens.len() < 2 {
                    let current = self.cvar_string("model");
                    self.print(&format!("\"model\" is:\"{current}\"\n"));
                } else {
                    let chosen = tokens[1].trim();
                    self.cvars.set(b"model", chosen.as_bytes());
                    self.cvars.set(b"headmodel", chosen.as_bytes());
                    self.print(&format!("model = \"{chosen}\"\n"));
                }
                true
            }
            "timedemo" => {
                if tokens.len() < 2 {
                    self.print_cvar_value("timedemo");
                } else if matches!(tokens[1].as_str(), "0" | "1") {
                    self.cvars.set(b"timedemo", tokens[1].as_bytes());
                    self.print(&format!("timedemo = \"{}\"\n", tokens[1]));
                } else {
                    self.cvars.set(b"timedemo", b"1");
                    self.host_commands.push(format!("demo {}", tokens[1]));
                }
                true
            }
            "connect" => {
                if tokens.len() < 2 {
                    self.print("usage: connect <host[:port]>\n");
                } else {
                    self.host_commands.push(format!("connect {}", tokens[1]));
                }
                true
            }
            "map" | "spmap" => {
                if tokens.len() < 2 {
                    self.print(&format!("usage: {name} <mapname>\n"));
                } else {
                    self.cvars.set(b"sv_cheats", b"0");
                    self.host_commands.push(format!("{name} {}", tokens[1]));
                }
                true
            }
            "devmap" | "spdevmap" => {
                if tokens.len() < 2 {
                    self.print(&format!("usage: {name} <mapname>\n"));
                } else {
                    self.cvars.set(b"sv_cheats", b"1");
                    self.host_commands.push(format!("{name} {}", tokens[1]));
                }
                true
            }
            "music" => {
                if tokens.len() == 2 {
                    self.host_commands.push(format!("music {}", tokens[1]));
                } else if tokens.len() == 3 {
                    self.host_commands
                        .push(format!("music {} {}", tokens[1], tokens[2]));
                } else {
                    self.print("Usage: music <musicfile> [loopfile]\n");
                }
                true
            }
            "execq" => {
                let args = tokens[1..].join(" ");
                if args.is_empty() {
                    self.print("usage: execq <filename>\n");
                } else {
                    self.host_commands.push(format!("exec {args}"));
                }
                true
            }
            "+voiprecord" => {
                self.set_cvar_external("cl_voipSend", "1");
                self.host_commands.push("+voiprecord".to_owned());
                true
            }
            "-voiprecord" => {
                self.set_cvar_external("cl_voipSend", "0");
                self.host_commands.push("-voiprecord".to_owned());
                true
            }
            "disconnect" | "reconnect" | "vid_restart" | "snd_restart" | "in_restart"
            | "net_restart" | "game_restart" | "map_restart" | "god" | "noclip" | "notarget"
            | "kill" | "status" | "stopdemo" | "stopmusic" | "stoprecord" | "stopvideo"
            | "localservers" | "bindlist" | "unbindall" | "path" | "gfxinfo" | "imagelist"
            | "shaderlist" | "skinlist" | "modellist" | "modelist" | "s_list" | "soundlist"
            | "s_info" | "soundinfo" | "s_stop" | "viewpos" | "where" | "weapnext" | "weapprev"
            | "scoresup" | "scoresdown" | "sizeup" | "sizedown" | "levelshot" | "centerview"
            | "showip" | "configstrings" | "fs_openedlist" | "fs_referencedlist" | "kickbots"
            | "kickall" | "killserver" | "heartbeat" | "sectorlist" | "score" | "stats"
            | "follownext" | "followprev" | "minimize" | "loaddeferred" | "startorbit"
            | "nextframe" | "prevframe" | "nextskin" | "prevskin" | "+scores" | "-scores"
            | "+attack" | "-attack" | "+zoom" | "-zoom" | "messagemode" | "messagemode2" => {
                self.host_commands.push(name.to_owned());
                true
            }
            "addbot" | "kick" | "clientkick" | "rcon" => {
                self.push_host_command(name, &format_quoted_host_args(&tokens[1..]));
                true
            }
            "say" | "say_team" => {
                let text = tokens[1..].join(" ");
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    self.push_host_command(name, trimmed);
                }
                true
            }
            "tell" => {
                if tokens.len() < 3 {
                    self.print("Usage: tell <player id> <message>\n");
                } else {
                    self.push_host_command(name, &tokens[1..].join(" "));
                }
                true
            }
            "kicknum" | "banuser" | "banclient" | "dumpuser" | "give" | "exec" | "writeconfig"
            | "sayto" | "vsay" | "vsay_team" | "vtell" | "vtaunt" | "callvote" | "vote"
            | "callteamvote" | "teamvote" | "team" | "teamtask" | "follow" | "demo" | "record"
            | "cinematic" | "stopcinematic" | "ui_cinematics" | "video" | "bind" | "unbind"
            | "globalservers" | "ping" | "serverstatus" | "play" | "screenshot"
            | "screenshotjpeg" | "dir" | "fdir" | "which" | "touchfile" | "weapon"
            | "setviewpos" | "cmd" | "tcmd" | "tell_target" | "tell_attacker" | "testgun"
            | "testmodel" | "setenv" | "voip" => {
                self.push_host_command(name, &tokens[1..].join(" "));
                true
            }
            "togglemenu" | "d1" | "nextdemo" | "messagemode3" | "messagemode4" | "wait" => true,
            _ if is_movement_action_command(name) => true,
            _ => false,
        }
    }

    fn push_host_command(&mut self, name: &str, args: &str) {
        if args.is_empty() {
            self.host_commands.push(name.to_owned());
        } else {
            self.host_commands.push(format!("{name} {args}"));
        }
    }

    fn builtin_cmdlist(&mut self, filter: Option<&str>) {
        let mut names: Vec<Vec<u8>> = BUILTIN_COMMANDS
            .iter()
            .map(|name| name.as_bytes().to_vec())
            .collect();
        names.extend(self.cmd.command_names());
        names.sort_by_key(|name| name.to_ascii_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        let mut output = String::new();
        let mut count = 0_usize;
        for name in &names {
            if let Some(pattern) = filter
                && !com_filter(pattern.as_bytes(), name, false)
            {
                continue;
            }
            output.push_str(&String::from_utf8_lossy(name));
            output.push('\n');
            count += 1;
        }
        let _ = writeln!(output, "{count} commands");
        self.print(&output);
    }

    fn builtin_cvarlist(&mut self, filter: Option<&str>) {
        let mut names = self.cvars.ordered_names();
        names.sort_by_key(|name| name.to_ascii_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        let mut output = String::new();
        let mut count = 0_usize;
        for name in &names {
            if let Some(pattern) = filter
                && !com_filter(pattern.as_bytes(), name, false)
            {
                continue;
            }
            let flags = self.cvars.flags(name);
            let value = self.cvars.variable_string(name);
            let badge = format_cvar_flags(flags);
            output.push_str(&badge);
            output.push(' ');
            output.push_str(&String::from_utf8_lossy(name));
            output.push_str(" \"");
            output.push_str(&String::from_utf8_lossy(&value));
            output.push_str("\"\n");
            count += 1;
        }
        let _ = writeln!(output, "\n{count} total cvars");
        self.print(&output);
    }

    fn builtin_cvar_modified(&mut self) {
        let mut names = self.cvars.ordered_names();
        names.sort_by_key(|name| name.to_ascii_lowercase());
        let mut output = String::new();
        let mut count = 0_usize;
        for name in &names {
            let value = self.cvars.variable_string(name);
            if let Some(reset) = self.cvars.reset_string(name)
                && value != reset
            {
                let badge = format_cvar_flags(self.cvars.flags(name));
                let _ = writeln!(
                    output,
                    "{badge} {} \"{}\" (default \"{}\")",
                    String::from_utf8_lossy(name),
                    String::from_utf8_lossy(&value),
                    String::from_utf8_lossy(&reset),
                );
                count += 1;
            }
        }
        let _ = writeln!(output, "{count} modified cvars");
        self.print(&output);
    }

    fn builtin_find(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: find <substring>\n");
            return;
        }
        let needle = tokens[1].to_ascii_lowercase();
        let mut cmd_matches = Vec::new();
        for &cmd_name in BUILTIN_COMMANDS {
            if cmd_name.to_ascii_lowercase().contains(&needle) {
                cmd_matches.push(cmd_name.to_owned());
            }
        }
        for cmd_bytes in self.cmd.command_names() {
            let cmd_name = String::from_utf8_lossy(&cmd_bytes).into_owned();
            if cmd_name.to_ascii_lowercase().contains(&needle) {
                cmd_matches.push(cmd_name);
            }
        }
        cmd_matches.sort_by_key(|s| s.to_ascii_lowercase());
        cmd_matches.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

        let mut cvar_matches = Vec::new();
        for cvar_bytes in self.cvars.ordered_names() {
            let cvar_name = String::from_utf8_lossy(&cvar_bytes).into_owned();
            if cvar_name.to_ascii_lowercase().contains(&needle) {
                let val =
                    String::from_utf8_lossy(&self.cvars.variable_string(&cvar_bytes)).into_owned();
                cvar_matches.push((cvar_name, val));
            }
        }
        cvar_matches.sort_by_key(|(name, _)| name.to_ascii_lowercase());

        let mut output = String::new();
        if !cmd_matches.is_empty() {
            output.push_str("Commands:\n");
            for cmd in &cmd_matches {
                let _ = writeln!(output, "  {cmd}");
            }
        }
        if !cvar_matches.is_empty() {
            output.push_str("Cvars:\n");
            for (name, val) in &cvar_matches {
                let _ = writeln!(output, "  {name} = \"{val}\"");
            }
        }
        let _ = writeln!(
            output,
            "Found {} command(s) and {} cvar(s) matching \"{}\"",
            cmd_matches.len(),
            cvar_matches.len(),
            tokens[1]
        );
        self.print(&output);
    }

    fn builtin_set_with_flags(&mut self, tokens: &[String], extra_flags: i32) {
        if tokens.len() < 2 {
            self.print(&format!("usage: {} <variable> <value>\n", tokens[0]));
            return;
        }
        let name = &tokens[1];
        if tokens.len() == 2 {
            self.print_cvar_value(name);
            return;
        }
        let value = tokens[2..].join(" ");
        let value = value.trim();
        let existed = self.cvars.exists(name.as_bytes());
        if existed {
            self.cvars.set(name.as_bytes(), value.as_bytes());
            if extra_flags != 0 {
                let _ = self
                    .cvars
                    .get(Some(name.as_bytes()), Some(value.as_bytes()), extra_flags);
            }
        } else {
            let _ = self.cvars.get(
                Some(name.as_bytes()),
                Some(value.as_bytes()),
                CVAR_USER_CREATED | extra_flags,
            );
        }
        self.print(&format!("{name} = \"{value}\"\n"));
    }

    fn builtin_setu(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: setu <variable> [value]\n");
            return;
        }
        let name = &tokens[1];
        if tokens.len() == 2 {
            let _ = self.cvars.unset(name.as_bytes());
            self.print(&format!("{name} removed\n"));
            return;
        }
        self.builtin_set_with_flags(tokens, CVAR_USERINFO);
    }

    fn builtin_reset(&mut self, tokens: &[String]) {
        if tokens.len() != 2 {
            self.print("usage: reset <variable>\n");
            return;
        }
        let name = &tokens[1];
        let flags = self.cvars.flags(name.as_bytes());
        if flags == CVAR_NONEXISTENT {
            self.print(&format!("Cvar \"{name}\" does not exist.\n"));
            return;
        }
        if flags & CVAR_ROM != 0 {
            self.print(&format!("{name} is read only.\n"));
            return;
        }
        self.cvars.force_reset(name.as_bytes());
        let val = self.cvar_string(name);
        self.print(&format!("{name} = \"{val}\"\n"));
    }

    fn builtin_unset(&mut self, tokens: &[String]) {
        if tokens.len() != 2 {
            self.print("usage: unset <variable>\n");
            return;
        }
        let name = &tokens[1];
        if self.cvars.unset(name.as_bytes()) {
            self.print(&format!("{name} removed\n"));
        } else {
            self.print(&format!("Cvar \"{name}\" does not exist.\n"));
        }
    }

    fn builtin_vstr(&mut self, tokens: &[String]) {
        if tokens.len() != 2 {
            self.print("vstr <variablename> : execute a variable command\n");
            return;
        }
        if self.vstr_depth >= MAX_VSTR_DEPTH {
            self.print("^1vstr: maximum recursion depth exceeded\n");
            return;
        }
        let name = &tokens[1];
        if !self.cvars.exists(name.as_bytes()) {
            self.print(&format!("vstr: variable \"{name}\" does not exist\n"));
            return;
        }
        let script = self.cvar_string(name);
        if script.trim().is_empty() {
            return;
        }
        self.vstr_depth += 1;
        self.exec_ui_command(&script);
        self.vstr_depth = self.vstr_depth.saturating_sub(1);
    }

    fn builtin_condump(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: condump <filename>\n");
            return;
        }
        let path_str = tokens[1].trim();
        if path_str.is_empty() {
            self.print("usage: condump <filename>\n");
            return;
        }
        let raw_path = Path::new(path_str);
        let path = if raw_path.is_absolute() || path_str.contains('/') || path_str.contains('\\') {
            raw_path.to_path_buf()
        } else if let Some(dir) = self.write_dir.as_deref() {
            dir.join(path_str)
        } else {
            raw_path.to_path_buf()
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        let mut out = String::new();
        for line in &self.lines {
            out.push_str(&String::from_utf8_lossy(&line.text));
            out.push('\n');
        }
        match fs::write(&path, out) {
            Ok(()) => self.print(&format!("Dumped console text to {}.\n", path.display())),
            Err(err) => self.print(&format!("^1condump {} failed: {err}\n", path.display())),
        }
    }

    fn builtin_meminfo(&mut self) {
        let cvar_count = self.cvars.count();
        let cmd_count = BUILTIN_COMMANDS.len() + self.cmd.command_names().len();
        let scroll_lines = self.lines.len();
        let hunk = self.cvar_int("com_hunkMegs");
        let zone = self.cvar_int("com_zoneMegs");
        let sound = self.cvar_int("com_soundMegs");
        self.print(&format!(
            "Memory info:\n  com_hunkMegs: {hunk} MB, com_zoneMegs: {zone} MB, com_soundMegs: {sound} MB\n  cvars: {cvar_count}, commands: {cmd_count}, console lines: {scroll_lines}/{MAX_LINES}\n"
        ));
    }

    fn builtin_print_info_bit(&mut self, header: &str, bit: i32) {
        let mut names = self.cvars.ordered_names();
        names.sort_by_key(|name| name.to_ascii_lowercase());
        let mut output = format!("{header}\n");
        let mut count = 0_usize;
        for name in &names {
            let flags = self.cvars.flags(name);
            if flags != CVAR_NONEXISTENT && flags & bit != 0 {
                let value = self.cvars.variable_string(name);
                let _ = writeln!(
                    output,
                    "{:<20} {}",
                    String::from_utf8_lossy(name),
                    String::from_utf8_lossy(&value)
                );
                count += 1;
            }
        }
        if count == 0 {
            output.push_str("(none)\n");
        }
        self.print(&output);
    }

    fn builtin_toggle(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: toggle <variable> [value...]\n");
            return;
        }
        let name = &tokens[1];
        let current = self.cvar_string(name);
        let value = if tokens.len() == 2 {
            if current == "0" {
                "1".to_owned()
            } else {
                "0".to_owned()
            }
        } else {
            let values = &tokens[2..];
            let index = values
                .iter()
                .position(|candidate| candidate.as_str() == current.as_str());
            match index {
                Some(position) => values[(position + 1) % values.len()].clone(),
                None => values[0].clone(),
            }
        };
        self.cvars.set(name.as_bytes(), value.as_bytes());
        self.print(&format!("{name} = \"{value}\"\n"));
    }

    fn builtin_print(&mut self, tokens: &[String]) {
        if tokens.len() < 2 {
            self.print("usage: print <variable>\n");
            return;
        }
        self.print_cvar_value(&tokens[1]);
    }

    fn exec_bare_cvar(&mut self, name: &str, args: &[String]) {
        if args.is_empty() {
            self.print_cvar_value(name);
            return;
        }
        let value = args.join(" ");
        let value = value.trim();
        self.cvars.set(name.as_bytes(), value.as_bytes());
        self.print(&format!("{name} = \"{value}\"\n"));
    }

    fn print_cvar_value(&mut self, name: &str) {
        let value = self.cvar_string(name);
        match self.cvars.reset_string(name.as_bytes()) {
            Some(reset) => {
                let reset = String::from_utf8_lossy(&reset);
                self.print(&format!("\"{name}\" is:\"{value}\" default:\"{reset}\"\n"));
            }
            None => self.print(&format!("\"{name}\" is:\"{value}\"\n")),
        }
    }
}

fn format_quoted_host_args(tokens: &[String]) -> String {
    let mut out = String::new();
    for (idx, token) in tokens.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let needs_quotes = token.is_empty() || token.chars().any(char::is_whitespace);
        if needs_quotes {
            out.push('"');
            out.push_str(&token.replace('"', ""));
            out.push('"');
        } else {
            out.push_str(token);
        }
    }
    out
}

fn output_segments(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0_usize;
    let mut index = 0_usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                segments.push(&text[start..index]);
                start = index + 1;
            }
            b'\r' => {
                segments.push(&text[start..index]);
                if bytes.get(index + 1) == Some(&b'\n') {
                    index += 1;
                }
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    if start < bytes.len() {
        segments.push(&text[start..]);
    } else if segments.is_empty() {
        segments.push("");
    }
    segments
}

fn command_candidates(cmd: &CmdSystem, cvars: &CvarSystem) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = BUILTIN_COMMANDS
        .iter()
        .map(|name| name.as_bytes().to_vec())
        .collect();
    names.extend(cmd.command_names());
    names.extend(cvars.ordered_names());
    names.sort_by_key(|name| name.to_ascii_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

fn is_movement_action_command(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('+').or_else(|| name.strip_prefix('-')) else {
        return false;
    };
    matches!(
        rest,
        "forward"
            | "back"
            | "moveleft"
            | "moveright"
            | "moveup"
            | "movedown"
            | "left"
            | "right"
            | "lookup"
            | "lookdown"
            | "strafe"
            | "speed"
            | "mlook"
            | "button0"
            | "button1"
            | "button2"
            | "button3"
            | "button4"
            | "button5"
            | "button6"
            | "button7"
            | "button8"
            | "button9"
            | "button10"
            | "button11"
            | "button12"
            | "button13"
            | "button14"
    )
}

fn format_cvar_flags(flags: i32) -> String {
    let mut out = String::with_capacity(9);
    out.push(if flags & CVAR_SERVERINFO != 0 {
        'S'
    } else {
        ' '
    });
    out.push(if flags & CVAR_SYSTEMINFO != 0 {
        's'
    } else {
        ' '
    });
    out.push(if flags & CVAR_USERINFO != 0 { 'U' } else { ' ' });
    out.push(if flags & CVAR_ROM != 0 { 'R' } else { ' ' });
    out.push(if flags & CVAR_INIT != 0 { 'I' } else { ' ' });
    out.push(if flags & CVAR_ARCHIVE != 0 { 'A' } else { ' ' });
    out.push(if flags & CVAR_LATCH != 0 { 'L' } else { ' ' });
    out.push(if flags & CVAR_CHEAT != 0 { 'C' } else { ' ' });
    out.push(if flags & CVAR_USER_CREATED != 0 {
        '?'
    } else {
        ' '
    });
    out
}

fn starts_with_ignore_case(candidate: &[u8], prefix: &[u8]) -> bool {
    candidate.len() >= prefix.len() && candidate[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn longest_common_prefix(matches: &[Vec<u8>]) -> Vec<u8> {
    let Some(first) = matches.first() else {
        return Vec::new();
    };
    let mut length = first.len();
    for candidate in &matches[1..] {
        let max = length.min(candidate.len());
        let mut index = 0_usize;
        while index < max && first[index].eq_ignore_ascii_case(&candidate[index]) {
            index += 1;
        }
        length = index;
        if length == 0 {
            break;
        }
    }
    first[..length].to_vec()
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "notification seconds are clamped to a non-negative millisecond range"
)]
fn notify_duration_ms(seconds: f32) -> u32 {
    (seconds * 1000.0).clamp(0.0, 4_000_000_000.0) as u32
}

#[cfg(test)]
mod tests {
    use super::{
        ChatPromptAction, ChatPromptMode, ChatPromptState, ConsoleState, HostCommand,
        KEY_BACKSPACE, KEY_DEL, KEY_END, KEY_ENTER, KEY_ESCAPE, KEY_HOME, KEY_KP_ENTER,
        KEY_LEFTARROW, KEY_RIGHTARROW, MAX_HISTORY,
    };

    fn type_text(console: &mut ConsoleState, text: &str) {
        for ch in text.chars() {
            console.handle_char(ch);
        }
    }

    fn line_texts(console: &ConsoleState) -> Vec<String> {
        console
            .lines()
            .iter()
            .map(|line| String::from_utf8_lossy(&line.text).into_owned())
            .collect()
    }

    #[test]
    fn toggle_open_close_and_animation() {
        let mut console = ConsoleState::new();
        assert!(!console.is_open());
        assert!((console.display_frac() - 0.0).abs() < f32::EPSILON);
        console.toggle();
        assert!(console.is_open());
        console.update(100, 100.0);
        assert!((console.display_frac() - 0.3).abs() < 1.0e-4);
        console.update(200, 1000.0);
        assert!((console.display_frac() - 0.5).abs() < 1.0e-4);
        console.close();
        assert!(!console.is_open());
        console.update(300, 1000.0);
        assert!((console.display_frac() - 0.0).abs() < 1.0e-4);
        console.open();
        assert!(console.is_open());
        console.open();
        assert!(console.is_open());
    }

    #[test]
    fn print_wraps_preserves_colors_and_clear() {
        let mut console = ConsoleState::new();
        console.set_columns(20);
        console.print("^1abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ");
        assert_eq!(console.lines().len(), 3);
        assert_eq!(console.lines()[0].text, b"^1abcdefghijklmnopqr".to_vec());
        assert_eq!(console.lines()[1].text, b"stuvwxyz0123456789AB".to_vec());
        assert_eq!(console.lines()[2].text, b"CDEFGHIJ".to_vec());
        console.execute_line("clear");
        assert_eq!(console.lines().len(), 0);
        assert_eq!(console.scroll(), 0);
    }

    #[test]
    fn set_columns_clamps() {
        let mut console = ConsoleState::new();
        console.set_columns(1);
        assert_eq!(console.columns(), 20);
        console.set_columns(10_000);
        assert_eq!(console.columns(), 512);
    }

    #[test]
    fn editing_chars_backspace_delete_and_cursor() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "ac");
        console.handle_key(134, false, false);
        type_text(&mut console, "b");
        assert_eq!(console.input(), &b"abc"[..]);
        assert_eq!(console.cursor(), 2);
        console.handle_key(143, false, false);
        assert_eq!(console.cursor(), 0);
        console.handle_key(144, false, false);
        assert_eq!(console.cursor(), 3);
        console.handle_key(127, false, false);
        assert_eq!(console.input(), &b"ab"[..]);
        console.handle_key(143, false, false);
        console.handle_key(140, false, false);
        assert_eq!(console.input(), &b"b"[..]);
        assert_eq!(console.cursor(), 0);
    }

    #[test]
    fn submit_echo_and_history_navigation() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "echo hi");
        console.handle_key(13, false, false);
        assert_eq!(console.input(), &b""[..]);
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line == "]echo hi"));
        assert!(texts.iter().any(|line| line == "hi"));
        console.handle_key(132, false, false);
        assert_eq!(console.input(), &b"echo hi"[..]);
        console.handle_key(133, false, false);
        assert_eq!(console.input(), &b""[..]);

        type_text(&mut console, "draft");
        console.handle_key(132, false, false);
        assert_eq!(console.input(), &b"echo hi"[..]);
        console.handle_key(133, false, false);
        assert_eq!(console.input(), &b"draft"[..]);
    }

    #[test]
    fn history_is_bounded() {
        let mut console = ConsoleState::new();
        console.open();
        for index in 0..(MAX_HISTORY + 5) {
            type_text(&mut console, &format!("echo {index}"));
            console.handle_key(13, false, false);
        }
        assert_eq!(console.history.len(), MAX_HISTORY);
        console.handle_key(132, false, false);
        assert_eq!(console.input(), b"echo 68".as_slice());
    }

    #[test]
    fn set_print_and_toggle_cvars() {
        let mut console = ConsoleState::new();
        console.execute_line("set myvar 5");
        assert_eq!(console.cvar_int("myvar"), 5);
        console.execute_line("set greeting hello world");
        assert_eq!(console.cvar_string("greeting"), "hello world");
        console.execute_line("print myvar");
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line.contains("\"myvar\" is:\"5\"")));
        console.execute_line("toggle myvar");
        assert_eq!(console.cvar_int("myvar"), 0);
        console.execute_line("toggle myvar");
        assert_eq!(console.cvar_int("myvar"), 1);
        console.execute_line("setu myvar");
        assert!(!console.cvar_names().iter().any(|name| name == "myvar"));
    }

    #[test]
    fn tab_completes_command_and_cvar() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "ech");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"echo "[..]);
        assert_eq!(console.cursor(), 5);

        console.handle_key(143, false, false);
        for _ in 0..10 {
            console.handle_key(140, false, false);
        }
        type_text(&mut console, "set con_s");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"set con_scale "[..]);
        assert_eq!(console.cursor(), 14);
    }

    #[test]
    fn tab_completion_cycles_multiple_matches() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "set con_");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"set con_"[..]);
        console.handle_key(9, false, false);
        let first = String::from_utf8_lossy(console.input()).into_owned();
        assert!(first.starts_with("set con_"));
        assert!(first.len() > "set con_".len());
        console.handle_key(9, false, false);
        let second = String::from_utf8_lossy(console.input()).into_owned();
        assert!(second.starts_with("set con_"));
        assert_ne!(first, second);
    }

    #[test]
    fn scrollback_visible_lines_and_paging() {
        let mut console = ConsoleState::new();
        console.open();
        console.print("1\n2\n3\n4\n5");
        let visible: Vec<String> = console
            .visible_lines(2)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert_eq!(visible, vec!["4".to_string(), "5".to_string()]);
        console.handle_key(142, false, false);
        assert_eq!(console.scroll(), 2);
        let scrolled: Vec<String> = console
            .visible_lines(2)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert_eq!(scrolled, vec!["2".to_string(), "3".to_string()]);
        console.print("6");
        assert_eq!(console.scroll(), 3);
        let stable: Vec<String> = console
            .visible_lines(2)
            .into_iter()
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        assert_eq!(stable, vec!["2".to_string(), "3".to_string()]);
        console.handle_key(141, false, false);
        assert_eq!(console.scroll(), 1);
        console.handle_key(141, false, false);
        assert_eq!(console.scroll(), 0);
        console.handle_key(143, true, false);
        assert_eq!(console.scroll(), 6);
        assert_eq!(console.visible_lines(2).len(), 0);
        console.handle_key(144, true, false);
        assert_eq!(console.scroll(), 0);
    }

    #[test]
    fn notify_expiry_and_line_limit() {
        let mut console = ConsoleState::new();
        console.set_cvar_external("con_notifytime", "1");
        console.set_cvar_external("con_notifylines", "1");
        console.update(1000, 0.0);
        console.print("first\nsecond");
        assert_eq!(console.notify_lines(1500, 10).len(), 1);
        assert_eq!(console.notify_lines(1500, 10)[0], b"second");
        assert_eq!(console.notify_lines(3000, 10).len(), 0);
        assert_eq!(console.notify_lines(1500, 0).len(), 0);
    }

    #[test]
    fn unknown_command_and_quit() {
        let mut console = ConsoleState::new();
        console.execute_line("definitely_not_a_command");
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line.contains("Unknown command")));
        assert!(!console.should_quit());
        console.execute_line("quit");
        assert!(console.should_quit());
        assert!(console.take_quit());
        assert!(!console.should_quit());
        console.execute_line("exit");
        assert!(console.take_quit());
    }

    #[test]
    fn exec_ui_command_splits_lines_and_semicolons() {
        let mut console = ConsoleState::new();
        console.exec_ui_command("echo one;echo two\necho three");
        let texts = line_texts(&console);
        assert!(texts.iter().any(|line| line == "one"));
        assert!(texts.iter().any(|line| line == "two"));
        assert!(texts.iter().any(|line| line == "three"));
        assert!(!texts.iter().any(|line| line.starts_with(']')));
    }

    #[test]
    fn escape_respects_autoclear() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "abc");
        console.handle_key(27, false, false);
        assert!(!console.is_open());
        assert_eq!(console.input(), &b""[..]);

        console.set_cvar_external("con_autoclear", "0");
        console.open();
        type_text(&mut console, "abc");
        console.handle_key(27, false, false);
        assert!(!console.is_open());
        assert_eq!(console.input(), &b"abc"[..]);
    }

    #[test]
    fn word_movement_and_ctrl_l() {
        let mut console = ConsoleState::new();
        console.open();
        type_text(&mut console, "one two three");
        console.handle_key(134, true, false);
        assert_eq!(console.cursor(), 8);
        console.handle_key(134, true, false);
        assert_eq!(console.cursor(), 4);
        console.handle_key(135, true, false);
        assert_eq!(console.cursor(), 8);
        console.print("hello");
        assert_eq!(console.lines().len(), 1);
        console.handle_key(108, true, false);
        assert_eq!(console.lines().len(), 0);
    }

    #[test]
    fn cvar_external_and_defaults() {
        let mut console = ConsoleState::new();
        let names = console.cvar_names();
        assert!(names.iter().any(|name| name == "con_scale"));
        assert!(names.iter().any(|name| name == "con_notifytime"));
        assert!(names.iter().any(|name| name == "scr_conspeed"));
        console.set_cvar_external("external_var", "42");
        assert_eq!(console.cvar_int("external_var"), 42);
        console.set_cvar_external("", "ignored");
        assert_eq!(console.cvar_string(""), "");
    }

    #[test]
    fn bare_cvar_commands_and_tab_completion_work() {
        let mut console = ConsoleState::new();
        console.execute_line("/r_picmip");
        assert!(
            line_texts(&console)
                .iter()
                .any(|line| line.contains("\"r_picmip\" is:\"0\""))
        );
        console.execute_line("/r_picmip 4");
        assert_eq!(console.cvar_int("r_picmip"), 4);
        console.execute_line("/cg_fov 110");
        assert_eq!(console.cvar_int("cg_fov"), 110);

        console.open();
        type_text(&mut console, "r_pic");
        console.handle_key(9, false, false);
        assert_eq!(console.input(), &b"r_picmip "[..]);
    }

    #[test]
    fn queues_connect_bots_cheats_vid_restart_and_config_host_commands() {
        let mut console = ConsoleState::new();
        console.execute_line("/connect 127.0.0.1:27960");
        console.execute_line("/addbot sarge 3");
        console.execute_line("/god");
        console.execute_line("/noclip");
        console.execute_line("/give all");
        console.execute_line("/vid_restart");
        console.execute_line("/gfxinfo");
        console.execute_line("/writeconfig q3config.cfg");
        console.execute_line("/exec autoexec.cfg");
        let queued = console.drain_host_commands();
        assert_eq!(
            queued,
            vec![
                "connect 127.0.0.1:27960",
                "addbot sarge 3",
                "god",
                "noclip",
                "give all",
                "vid_restart",
                "gfxinfo",
                "writeconfig q3config.cfg",
                "exec autoexec.cfg",
            ]
        );
    }

    #[test]
    fn cl_run_defaults_to_one_archived_and_toggles_in_console() {
        let mut console = ConsoleState::new();
        assert_eq!(console.cvar_int("cl_run"), 1);
        assert_eq!(console.cvar_string("cl_run"), "1");
        assert!(console.cvar_names().iter().any(|name| name == "cl_run"));

        let snap = ioq3_qcommon::config_io::ConfigSnapshot::from_state(console.cvars(), &[]);
        assert!(
            snap.archived_cvars
                .contains(&("cl_run".to_owned(), "1".to_owned())),
            "cl_run must be registered with CVAR_ARCHIVE for q3config.cfg persistence"
        );

        console.execute_line("/cl_run 0");
        assert_eq!(console.cvar_int("cl_run"), 0);
        console.execute_line("/cl_run 1");
        assert_eq!(console.cvar_int("cl_run"), 1);
    }

    #[test]
    fn music_cvar_default_and_music_commands() {
        let mut console = ConsoleState::new();
        assert!(
            (console.cvar_float("s_musicvolume") - 0.25).abs() < 1e-6,
            "s_musicvolume must default to 0.25"
        );
        console.execute_line("/s_musicvolume 0.5");
        assert!((console.cvar_float("s_musicvolume") - 0.5).abs() < 1e-6);

        console.execute_line("/music");
        assert!(
            line_texts(&console)
                .iter()
                .any(|line| line.contains("Usage: music <musicfile> [loopfile]")),
            "bare music command must print usage"
        );
        assert_eq!(console.drain_host_commands(), Vec::<String>::new());

        console.execute_line("/music music/sonic1.wav");
        console.execute_line("/music music/intro.wav music/loop.wav");
        console.execute_line("/stopmusic");
        assert_eq!(
            console.drain_host_commands(),
            vec![
                "music music/sonic1.wav",
                "music music/intro.wav music/loop.wav",
                "stopmusic",
            ]
        );
    }

    #[test]
    fn cg_simple_items_and_core_gameplay_cvars_exist_and_toggle() {
        let mut console = ConsoleState::new();
        assert_eq!(
            console.cvar_string("cg_simpleItems"),
            "0",
            "cg_simpleItems must default to 0"
        );
        assert_eq!(
            console.cvar_int("cg_draw2D"),
            1,
            "cg_draw2D must default to 1"
        );
        assert_eq!(
            console.cvar_int("cg_marks"),
            1,
            "cg_marks must default to 1"
        );
        assert_eq!(
            console.cvar_int("com_maxfps"),
            85,
            "com_maxfps must default to 85"
        );

        console.execute_line("toggle cg_simpleItems");
        assert_eq!(
            console.cvar_int("cg_simpleItems"),
            1,
            "toggle cg_simpleItems must flip 0 -> 1"
        );
        console.execute_line("toggle cg_simpleItems");
        assert_eq!(
            console.cvar_int("cg_simpleItems"),
            0,
            "toggle cg_simpleItems must flip 1 -> 0"
        );
        console.execute_line("toggle cg_fov 90 100 110");
        assert_eq!(
            console.cvar_int("cg_fov"),
            100,
            "multi-value toggle must advance from current value"
        );
        console.execute_line("toggle cg_fov 90 100 110");
        assert_eq!(console.cvar_int("cg_fov"), 110);

        // Verify tab-completion finds cg_simpleItems uniquely.
        console.open();
        type_text(&mut console, "cg_simple");
        console.handle_key(9, false, false);
        assert_eq!(
            console.input(),
            &b"cg_simpleItems "[..],
            "tab completion must resolve cg_simple -> cg_simpleItems"
        );
    }

    #[test]
    fn authentic_cvar_inventory_is_comprehensive_and_completable() {
        let mut console = ConsoleState::new();
        let cvar_names = console.cvar_names();
        assert!(
            cvar_names.len() >= 150,
            "expected at least 150 authentic Q3A cvars, found {}",
            cvar_names.len()
        );
        for required_cvar in [
            "cg_simpleItems",
            "cg_draw2D",
            "cg_marks",
            "cg_fov",
            "cg_zoomfov",
            "cg_drawGun",
            "cg_railTrailTime",
            "cg_lagometer",
            "cg_thirdPerson",
            "cg_predictItems",
            "com_maxfps",
            "com_hunkMegs",
            "r_picmip",
            "r_gamma",
            "r_vertexLight",
            "r_fullscreen",
            "r_noborder",
            "r_mode",
            "r_fastsky",
            "s_volume",
            "s_musicvolume",
            "s_doppler",
            "sv_hostname",
            "sv_maxclients",
            "sv_pure",
            "g_gravity",
            "g_speed",
            "fraglimit",
            "timelimit",
            "capturelimit",
            "bot_minplayers",
            "cl_maxpackets",
            "cl_run",
            "m_pitch",
            "in_mouse",
            "rate",
            "snaps",
            "name",
            "model",
        ] {
            assert!(
                cvar_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(required_cvar)),
                "missing required Q3A cvar: {required_cvar}"
            );
        }

        // Verify 2nd-token tab completion works for reset/vstr as well.
        console.open();
        type_text(&mut console, "reset cg_simple");
        console.handle_key(9, false, false);
        assert_eq!(
            console.input(),
            &b"reset cg_simpleItems "[..],
            "tab completion must complete cvar after reset"
        );
    }

    const REQUIRED_Q3A_COMMANDS: &[&str] = &[
        "cmdlist",
        "cvarlist",
        "find",
        "echo",
        "toggle",
        "vstr",
        "set",
        "seta",
        "sets",
        "setu",
        "reset",
        "cvar_restart",
        "unset",
        "wait",
        "exec",
        "writeconfig",
        "clear",
        "condump",
        "path",
        "dir",
        "fdir",
        "meminfo",
        "version",
        "userinfo",
        "serverinfo",
        "systeminfo",
        "play",
        "snd_restart",
        "in_restart",
        "screenshot",
        "screenshotJPEG",
        "map",
        "devmap",
        "spmap",
        "spdevmap",
        "map_restart",
        "disconnect",
        "reconnect",
        "connect",
        "demo",
        "stopdemo",
        "record",
        "stoprecord",
        "video",
        "stopvideo",
        "timedemo",
        "addbot",
        "kick",
        "clientkick",
        "status",
        "serverstatus",
        "ping",
        "localservers",
        "globalservers",
        "rcon",
        "bind",
        "unbind",
        "unbindall",
        "bindlist",
        "music",
        "stopmusic",
        "vid_restart",
        "gfxinfo",
        "imagelist",
        "shaderlist",
        "modellist",
        "soundlist",
        "say",
        "say_team",
        "tell",
        "callvote",
        "vote",
        "team",
        "follow",
        "kill",
        "give",
        "god",
        "noclip",
        "notarget",
        "levelshot",
        "quit",
        "exit",
        "+scores",
        "-scores",
        "+attack",
        "+zoom",
        "weapnext",
        "weapprev",
        "weapon",
        "scoresUp",
        "scoresDown",
    ];

    #[test]
    fn authentic_command_inventory_is_comprehensive() {
        let console = ConsoleState::new();
        let cmd_names = console.command_names();
        assert!(
            cmd_names.len() >= 60,
            "expected at least 60 authentic Q3A commands, found {}",
            cmd_names.len()
        );
        for &required_cmd in REQUIRED_Q3A_COMMANDS {
            assert!(
                cmd_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(required_cmd)),
                "missing required Q3A command: {required_cmd}"
            );
        }
    }

    #[test]
    fn vstr_reset_unset_cvarlist_cmdlist_and_find_work() {
        let mut console = ConsoleState::new();

        console.execute_line("seta cg_fov 115");
        assert_eq!(console.cvar_int("cg_fov"), 115);
        console.execute_line("reset cg_fov");
        assert_eq!(
            console.cvar_int("cg_fov"),
            90,
            "reset cg_fov must restore default 90"
        );

        console.execute_line("set temp_flag 42");
        assert_eq!(console.cvar_int("temp_flag"), 42);
        console.execute_line("unset temp_flag");
        assert!(
            !console.cvar_names().iter().any(|n| n == "temp_flag"),
            "unset must remove temp_flag"
        );

        // vstr executes stored command chain and guards infinite recursion.
        console.execute_line("set mycombo \"set cg_simpleItems 1; echo combo_ok\"");
        console.execute_line("vstr mycombo");
        assert_eq!(
            console.cvar_int("cg_simpleItems"),
            1,
            "vstr must execute commands stored in cvar"
        );
        assert!(
            line_texts(&console).iter().any(|l| l == "combo_ok"),
            "vstr must run semicolon-separated echo"
        );
        console.execute_line("set inf_loop \"vstr inf_loop\"");
        console.execute_line("vstr inf_loop");
        assert!(
            line_texts(&console)
                .iter()
                .any(|l| l.contains("recursion depth")),
            "vstr must prevent infinite recursion"
        );

        // cvarlist <filter>
        console.execute_line("clear");
        console.execute_line("cvarlist cg_simple*");
        let list_out = line_texts(&console);
        assert!(
            list_out.iter().any(|l| l.contains("cg_simpleItems")),
            "cvarlist filter must include cg_simpleItems"
        );
        assert!(
            !list_out.iter().any(|l| l.contains("r_picmip")),
            "cvarlist cg_simple* must exclude unrelated cvars"
        );

        // cmdlist <filter>
        console.execute_line("clear");
        console.execute_line("cmdlist screenshot*");
        let cmd_out = line_texts(&console);
        assert!(
            cmd_out.iter().any(|l| l == "screenshot"),
            "cmdlist screenshot* must include screenshot"
        );
        assert!(
            cmd_out.iter().any(|l| l == "screenshotJPEG"),
            "cmdlist screenshot* must include screenshotJPEG"
        );
        assert!(
            !cmd_out.iter().any(|l| l == "quit"),
            "cmdlist screenshot* must exclude unrelated commands"
        );

        // find <substr>
        console.execute_line("clear");
        console.execute_line("find simpleitems");
        assert!(
            line_texts(&console)
                .iter()
                .any(|l| l.contains("cg_simpleItems")),
            "find must match cvars case-insensitively"
        );
    }

    #[test]
    fn version_info_condump_and_extended_host_commands_work() {
        let mut console = ConsoleState::new();

        console.execute_line("version");
        assert!(
            line_texts(&console)
                .iter()
                .any(|l| l.contains("ioquake3-rs")),
            "version must print engine version string"
        );
        console.execute_line("userinfo");
        assert!(
            line_texts(&console)
                .iter()
                .any(|l| l.contains("UnnamedPlayer")),
            "userinfo must include player name"
        );
        console.execute_line("serverinfo");
        assert!(
            line_texts(&console).iter().any(|l| l.contains("fraglimit")),
            "serverinfo must include fraglimit"
        );
        console.execute_line("systeminfo");
        assert!(
            line_texts(&console).iter().any(|l| l.contains("sv_cheats")),
            "systeminfo must include sv_cheats"
        );
        console.execute_line("meminfo");
        assert!(
            line_texts(&console)
                .iter()
                .any(|l| l.contains("com_hunkMegs")),
            "meminfo must report memory and table stats"
        );

        // condump writes scrollback cleanly to disk.
        let dump_path =
            std::env::temp_dir().join(format!("ioq3_condump_test_{}.txt", std::process::id()));
        console.execute_line(&format!("condump {}", dump_path.display()));
        let dumped = std::fs::read_to_string(&dump_path).expect("read condump output");
        assert!(
            dumped.contains("UnnamedPlayer"),
            "condump file must contain prior console scrollback"
        );
        let _ = std::fs::remove_file(&dump_path);

        // Host-queued extended commands
        let _ = console.drain_host_commands();
        console.execute_line("play sound/misc/menu1.wav");
        console.execute_line("screenshot");
        console.execute_line("screenshotJPEG shot_test");
        console.execute_line("map_restart");
        console.execute_line("reconnect");
        console.execute_line("dir maps bsp");
        console.execute_line("fdir *q3dm*.bsp");
        console.execute_line("path");
        console.execute_line("gfxinfo");
        console.execute_line("soundlist");
        console.execute_line("snd_restart");
        console.execute_line("in_restart");
        assert_eq!(
            console.drain_host_commands(),
            vec![
                "play sound/misc/menu1.wav",
                "screenshot",
                "screenshotjpeg shot_test",
                "map_restart",
                "reconnect",
                "dir maps bsp",
                "fdir *q3dm*.bsp",
                "path",
                "gfxinfo",
                "soundlist",
                "snd_restart",
                "in_restart",
            ]
        );
    }

    #[test]
    fn tracer_cvars_default_and_update_in_console() {
        let mut console = ConsoleState::new();
        assert!((console.cvar_float("cg_tracerChance") - 0.4).abs() < 1e-6);
        assert!((console.cvar_float("cg_tracerchance") - 0.4).abs() < 1e-6);
        assert!((console.cvar_float("cg_tracerWidth") - 1.0).abs() < 1e-6);
        assert!((console.cvar_float("cg_tracerLength") - 100.0).abs() < 1e-6);

        console.execute_line("/cg_tracerChance 1");
        console.execute_line("/cg_tracerWidth 2.5");
        console.execute_line("/cg_tracerLength 160");
        assert!((console.cvar_float("cg_tracerChance") - 1.0).abs() < 1e-6);
        assert!((console.cvar_float("cg_tracerWidth") - 2.5).abs() < 1e-6);
        assert!((console.cvar_float("cg_tracerLength") - 160.0).abs() < 1e-6);
    }

    #[test]
    fn queues_skirmish_batch_and_preserves_quotes_for_addbot_and_kick() {
        let mut console = ConsoleState::new();
        console
            .exec_ui_command("wait ; wait ; map q3dm1\nwait 3\naddbot Orbb 2\naddbot Hossman 2\n");
        console.execute_line("/addbot \"Tank Jr\" 2");
        console.execute_line("/kick \"Tank Jr\"");
        console.execute_line("/kick allbots");
        assert_eq!(
            console.drain_host_commands(),
            vec![
                "map q3dm1",
                "addbot Orbb 2",
                "addbot Hossman 2",
                "addbot \"Tank Jr\" 2",
                "kick \"Tank Jr\"",
                "kick allbots",
            ]
        );
    }

    #[test]
    fn g_forcerespawn_defaults_to_20_archived_and_updates_in_console() {
        let mut console = ConsoleState::new();
        assert_eq!(console.cvar_int("g_forcerespawn"), 20);
        assert_eq!(console.cvar_string("g_forcerespawn"), "20");
        assert!(
            console
                .cvar_names()
                .iter()
                .any(|name| name == "g_forcerespawn")
        );

        let snap = ioq3_qcommon::config_io::ConfigSnapshot::from_state(console.cvars(), &[]);
        assert!(
            snap.archived_cvars
                .contains(&("g_forcerespawn".to_owned(), "20".to_owned())),
            "g_forcerespawn must be registered with CVAR_ARCHIVE"
        );

        console.execute_line("/g_forcerespawn 0");
        assert_eq!(console.cvar_int("g_forcerespawn"), 0);
        console.execute_line("/g_forcerespawn 5");
        assert_eq!(console.cvar_int("g_forcerespawn"), 5);
    }

    #[test]
    fn main_menu_plain_and_slash_input_execute_as_commands() {
        let mut console = ConsoleState::new();
        assert_eq!(
            console.cvar_int("con_autochat"),
            1,
            "con_autochat must default to 1"
        );
        console.open();

        // Disconnected / main menu (in_game = false): plain `vid_restart` runs as command.
        type_text(&mut console, "vid_restart");
        console.handle_key_with_context(KEY_ENTER, false, false, false);
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![HostCommand::Raw("vid_restart".to_owned())],
            "plain vid_restart in main menu must execute as command"
        );

        // Explicit `/vid_restart` also executes as command.
        type_text(&mut console, "/vid_restart");
        console.handle_key_with_context(KEY_ENTER, false, false, false);
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![HostCommand::Raw("vid_restart".to_owned())],
            "/vid_restart in main menu must execute as command"
        );

        // Plain cvar assignment works in main menu without a leading slash.
        type_text(&mut console, "cg_fov 105");
        console.handle_key_with_context(KEY_ENTER, false, false, false);
        assert_eq!(console.cvar_int("cg_fov"), 105);
    }

    #[test]
    fn ingame_console_autochat_routes_plain_text_to_say_and_slashes_to_commands() {
        let mut console = ConsoleState::new();
        console.open();

        // Plain text in-game (con_autochat 1) emits HostCommand::Say, NEVER Unknown command.
        type_text(&mut console, "hello world");
        console.handle_key_with_context(KEY_ENTER, false, false, true);
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![HostCommand::Say("hello world".to_owned())],
            "plain console text in-game must emit HostCommand::Say"
        );
        assert!(
            !line_texts(&console)
                .iter()
                .any(|line| line.contains("Unknown command")),
            "chat messages typed in-game must never print Unknown command"
        );

        // Even a real command name without leading `/` is sent as chat in-game (authentic Console_Key).
        type_text(&mut console, "status");
        console.handle_key_with_context(KEY_ENTER, false, false, true);
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![HostCommand::Say("status".to_owned())],
            "unslashed command word in-game with con_autochat=1 must be sent as chat"
        );

        // Leading `/` or `\` executes as a console command / cvar assignment.
        type_text(&mut console, "/cg_fov 100");
        console.handle_key_with_context(KEY_ENTER, false, false, true);
        assert_eq!(console.cvar_int("cg_fov"), 100);
        assert_eq!(
            console.drain_typed_host_commands(),
            Vec::<HostCommand>::new()
        );

        type_text(&mut console, "\\cg_fov 110");
        console.handle_key_with_context(KEY_KP_ENTER, false, false, true);
        assert_eq!(console.cvar_int("cg_fov"), 110);
        assert_eq!(
            console.drain_typed_host_commands(),
            Vec::<HostCommand>::new()
        );

        type_text(&mut console, "\\vid_restart");
        console.handle_key_with_context(KEY_ENTER, false, false, true);
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![HostCommand::Raw("vid_restart".to_owned())]
        );

        // Explicit slash chat & messagemode commands parse to structured HostCommand variants.
        console.submit_line_with_context("/say hi there", true);
        console.submit_line_with_context("/say_team defend the base", true);
        console.submit_line_with_context("/tell 2 nice shot", true);
        console.submit_line_with_context("/messagemode", true);
        console.submit_line_with_context("/messagemode2", true);
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![
                HostCommand::Say("hi there".to_owned()),
                HostCommand::SayTeam("defend the base".to_owned()),
                HostCommand::Tell {
                    target: "2".to_owned(),
                    text: "nice shot".to_owned(),
                },
                HostCommand::MessageMode,
                HostCommand::MessageMode2,
            ]
        );

        // Turning off con_autochat reverts in-game plain console input back to commands.
        console.submit_line_with_context("/con_autochat 0", true);
        assert_eq!(console.cvar_int("con_autochat"), 0);
        type_text(&mut console, "cg_fov 95");
        console.handle_key_with_context(KEY_ENTER, false, false, true);
        assert_eq!(console.cvar_int("cg_fov"), 95);
        type_text(&mut console, "vid_restart");
        console.handle_key_with_context(KEY_ENTER, false, false, true);
        assert_eq!(
            console.drain_typed_host_commands(),
            vec![HostCommand::Raw("vid_restart".to_owned())],
            "con_autochat 0 must revert in-game plain text to console commands"
        );
    }

    #[test]
    fn tab_completion_works_with_leading_slash_and_backslash() {
        let mut console = ConsoleState::new();
        console.open();

        type_text(&mut console, "/cg_simple");
        console.handle_key_with_context(9, false, false, true);
        assert_eq!(console.input(), b"/cg_simpleItems ");

        console.close();
        console.open();
        type_text(&mut console, "\\r_pic");
        console.handle_key_with_context(9, false, false, true);
        assert_eq!(console.input(), b"\\r_picmip ");

        console.close();
        console.open();
        type_text(&mut console, "/set con_s");
        console.handle_key_with_context(9, false, false, true);
        assert_eq!(console.input(), b"/set con_scale ");
    }

    #[test]
    fn chat_prompt_messagemode_types_submits_and_cancels() {
        let mut prompt = ChatPromptState::new();
        assert!(!prompt.is_active());

        // `messagemode` (`t`): type text, edit cursor, submit on Enter -> HostCommand::Say.
        prompt.open(ChatPromptMode::Say);
        assert!(prompt.is_active());
        assert_eq!(prompt.mode(), Some(ChatPromptMode::Say));
        assert_eq!(ChatPromptMode::Say.prompt_label(), "say: ");
        for ch in "helo world!".chars() {
            prompt.handle_char(ch);
        }
        assert_eq!(prompt.handle_key(KEY_HOME), ChatPromptAction::Consumed);
        assert_eq!(
            prompt.handle_key(KEY_RIGHTARROW),
            ChatPromptAction::Consumed
        );
        assert_eq!(
            prompt.handle_key(KEY_RIGHTARROW),
            ChatPromptAction::Consumed
        );
        prompt.handle_char('l');
        assert_eq!(prompt.handle_key(KEY_END), ChatPromptAction::Consumed);
        assert_eq!(prompt.handle_key(KEY_BACKSPACE), ChatPromptAction::Consumed);
        assert_eq!(prompt.handle_key(KEY_LEFTARROW), ChatPromptAction::Consumed);
        assert_eq!(prompt.handle_key(KEY_DEL), ChatPromptAction::Consumed);
        prompt.handle_char('d');
        assert_eq!(prompt.input(), b"hello world");

        assert_eq!(
            prompt.handle_key(KEY_ENTER),
            ChatPromptAction::Submit(HostCommand::Say("hello world".to_owned()))
        );
        assert!(!prompt.is_active());
        assert_eq!(prompt.input(), b"");

        // `messagemode2` (`y`): submit on KP_ENTER -> HostCommand::SayTeam.
        prompt.open(ChatPromptMode::SayTeam);
        assert_eq!(ChatPromptMode::SayTeam.prompt_label(), "say_team: ");
        for ch in "incoming".chars() {
            prompt.handle_char(ch);
        }
        assert_eq!(
            prompt.handle_key(KEY_KP_ENTER),
            ChatPromptAction::Submit(HostCommand::SayTeam("incoming".to_owned()))
        );
        assert!(!prompt.is_active());

        // Escape cancels without emitting chat.
        prompt.open(ChatPromptMode::Say);
        for ch in "cancel me".chars() {
            prompt.handle_char(ch);
        }
        assert_eq!(prompt.handle_key(KEY_ESCAPE), ChatPromptAction::Cancelled);
        assert!(!prompt.is_active());
        assert_eq!(prompt.input(), b"");

        // Enter on empty / whitespace-only input cancels without emitting.
        prompt.open(ChatPromptMode::Say);
        prompt.handle_char(' ');
        assert_eq!(prompt.handle_key(KEY_ENTER), ChatPromptAction::Cancelled);
        assert!(!prompt.is_active());
    }

    #[test]
    fn console_clipboard_paste_inserts_at_cursor_sanitizes_and_clamps() {
        let mut console = ConsoleState::new();

        // Pasting while closed is ignored.
        console.paste_text("ignored");
        assert_eq!(console.input_line(), "");

        // Open console, type prefix+suffix, move cursor between them, and paste.
        console.open();
        type_text(&mut console, "/connect :27960");
        for _ in 0..6 {
            console.handle_key(KEY_LEFTARROW, false, false);
        }
        assert_eq!(console.cursor(), 9);
        console.paste_text("\r\n192.168.1.5\x03\x16\nquit");
        assert_eq!(console.input_line(), "/connect 192.168.1.5:27960");
        assert_eq!(console.cursor(), 9 + "192.168.1.5".len());

        // Oversized paste clamps cleanly to MAX_INPUT_LEN.
        let huge = "x".repeat(super::MAX_INPUT_LEN + 50);
        console.paste_text(&huge);
        assert_eq!(console.input().len(), super::MAX_INPUT_LEN);
        assert_eq!(console.input_line().len(), super::MAX_INPUT_LEN);
    }

    #[test]
    fn chat_prompt_clipboard_paste_inserts_at_cursor_and_clamps() {
        let mut prompt = ChatPromptState::new();

        // Pasting while closed is ignored.
        prompt.paste_text("ignored");
        assert_eq!(prompt.input(), b"");

        prompt.open(ChatPromptMode::Say);
        for ch in "gg !".chars() {
            prompt.handle_char(ch);
        }
        assert_eq!(prompt.handle_key(KEY_LEFTARROW), ChatPromptAction::Consumed);
        prompt.paste_text("wp\tteam\x07\r\n/quit");
        assert_eq!(prompt.input(), b"gg wp team!");
        assert_eq!(prompt.cursor(), 10);

        // Oversized paste clamps cleanly to MAX_CHAT_INPUT_LEN.
        let huge = "a".repeat(super::MAX_CHAT_INPUT_LEN + 20);
        prompt.paste_text(&huge);
        assert_eq!(prompt.input().len(), super::MAX_CHAT_INPUT_LEN);
    }

    #[test]
    fn avi_cvars_and_video_commands_queue_for_host() {
        let mut console = ConsoleState::new();
        assert_eq!(
            console.avi_frame_rate(),
            25,
            "cl_aviFrameRate must default to 25"
        );
        assert!(
            console.avi_motion_jpeg(),
            "cl_aviMotionJpeg must default to 1 (enabled)"
        );
        assert_eq!(
            console.avi_motion_jpeg_quality(),
            90,
            "r_aviMotionJpegQuality must default to 90"
        );

        console.exec_ui_command("set cl_aviFrameRate 30");
        console.exec_ui_command("set cl_aviMotionJpeg 0");
        console.exec_ui_command("set r_aviMotionJpegQuality 80");
        assert_eq!(console.avi_frame_rate(), 30, "cl_aviFrameRate updated");
        assert!(!console.avi_motion_jpeg(), "cl_aviMotionJpeg disabled");
        assert_eq!(
            console.avi_motion_jpeg_quality(),
            80,
            "r_aviMotionJpegQuality updated"
        );

        console.exec_ui_command("video");
        console.exec_ui_command("video fragmovie");
        console.exec_ui_command("stopvideo");
        assert_eq!(
            console.drain_host_commands(),
            vec![
                "video".to_owned(),
                "video fragmovie".to_owned(),
                "stopvideo".to_owned()
            ],
            "video and stopvideo commands must queue cleanly for the platform host"
        );
    }

    #[test]
    fn voip_cvars_and_record_commands_are_registered() {
        let mut console = ConsoleState::new();
        assert_eq!(console.cvar_int("cl_voip"), 1, "cl_voip defaults to 1");
        assert_eq!(
            console.cvar_int("cl_voipSend"),
            0,
            "cl_voipSend defaults to 0"
        );
        assert_eq!(
            console.cvar_int("cl_voipShowMeter"),
            1,
            "cl_voipShowMeter defaults to 1"
        );
        assert!(
            (console.cvar_float("cl_voipGainDuringCapture") - 0.2).abs() < 1e-4,
            "cl_voipGainDuringCapture defaults to 0.2"
        );
        assert!(
            (console.cvar_float("cl_voipCaptureMult") - 2.0).abs() < 1e-4,
            "cl_voipCaptureMult defaults to 2.0"
        );
        assert_eq!(
            console.cvar_int("cl_voipUseVAD"),
            0,
            "cl_voipUseVAD defaults to 0"
        );
        assert!(
            (console.cvar_float("cl_voipVADThreshold") - 0.25).abs() < 1e-4,
            "cl_voipVADThreshold defaults to 0.25"
        );
        assert_eq!(
            console.cvar_string("cl_voipSendTarget"),
            "spatial",
            "cl_voipSendTarget defaults to spatial"
        );
        assert_eq!(console.cvar_int("sv_voip"), 1, "sv_voip defaults to 1");

        console.execute_line("+voiprecord");
        assert_eq!(
            console.cvar_int("cl_voipSend"),
            1,
            "+voiprecord must set cl_voipSend to 1"
        );
        assert_eq!(
            console.drain_host_commands(),
            vec!["+voiprecord".to_owned()],
            "+voiprecord must queue host command"
        );

        console.execute_line("-voiprecord");
        assert_eq!(
            console.cvar_int("cl_voipSend"),
            0,
            "-voiprecord must reset cl_voipSend to 0"
        );
        assert_eq!(
            console.drain_host_commands(),
            vec!["-voiprecord".to_owned()],
            "-voiprecord must queue host command"
        );
    }
}
