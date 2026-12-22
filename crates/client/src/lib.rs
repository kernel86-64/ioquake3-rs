//! Rust Quake III Arena client library & Android `SDL_main` entry point backed by real
//! `ioq3-renderer` (`RefExport`).

mod audio;
mod avi_capture;
mod bots;
mod cgame_vm_bridge;
mod cinematic;
mod clipboard;
mod collision;
mod console;
mod console_font;
mod crossplay;
mod demo_play;
mod gamepad;
mod hud;
mod item_models;
mod keybinds;
mod listen_server;
mod mod_loader;
mod mp_world;
mod net_client;
mod oob_admin;
mod pak_downloader;
mod platform;
mod scoreboard;
mod server_browser;
mod touch;
mod ui_3d_scene;
mod view_bob;
mod voip;
mod weapon_select;
mod weapons;
mod world_sim;

use std::path::PathBuf;
use std::process::ExitCode;

use ioq3_qcommon::pak::discover_game_basedir;

#[derive(Clone, Debug)]
struct Options {
    width: u32,
    height: u32,
    size_override: platform::CliOverride,
    frames: Option<u32>,
    basedir: Option<PathBuf>,
    fs_game: Option<String>,
    map: Option<String>,
    pos: Option<[f32; 3]>,
    yaw: Option<f32>,
    pitch: Option<f32>,
    fov: f32,
    fov_override: platform::CliOverride,
    sensitivity: f32,
    sensitivity_override: platform::CliOverride,
    noclip: bool,
    screenshot: Option<PathBuf>,
    console_open: bool,
    console_cmd: Option<String>,
    no_ui: bool,
    weapon_slot: Option<usize>,
    auto_fire: platform::AutoFireMode,
    bots: usize,
    bot_skill: f32,
    connect: Option<String>,
    protocol: i32,
}

#[expect(
    clippy::too_many_lines,
    reason = "CLI flag parser lists all client options in one match"
)]
fn parse_args_from<I>(mut args: I) -> Result<Options, String>
where
    I: Iterator<Item = String>,
{
    let mut options = Options {
        width: 1280,
        height: 720,
        size_override: platform::CliOverride::Default,
        frames: None,
        basedir: None,
        fs_game: None,
        map: None,
        pos: None,
        yaw: None,
        pitch: None,
        fov: 90.0,
        fov_override: platform::CliOverride::Default,
        sensitivity: 5.0,
        sensitivity_override: platform::CliOverride::Default,
        noclip: false,
        screenshot: None,
        console_open: false,
        console_cmd: None,
        no_ui: false,
        weapon_slot: None,
        auto_fire: platform::AutoFireMode::Disabled,
        bots: 0,
        bot_skill: 2.0,
        connect: None,
        protocol: crate::net_client::PROTOCOL_LEGACY_VERSION,
    };
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match arg.as_str() {
            "--width" => {
                let v = value("--width")?;
                options.width = v
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --width {v:?}: {e}"))?;
                options.size_override = platform::CliOverride::Explicit;
            }
            "--height" => {
                let v = value("--height")?;
                options.height = v
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --height {v:?}: {e}"))?;
                options.size_override = platform::CliOverride::Explicit;
            }
            "--frames" => {
                let v = value("--frames")?;
                options.frames = Some(
                    v.parse::<u32>()
                        .map_err(|e| format!("invalid --frames {v:?}: {e}"))?,
                );
            }
            "--basedir" => {
                options.basedir = Some(PathBuf::from(value("--basedir")?));
            }
            "--fs-game" => {
                options.fs_game = Some(value("--fs-game")?);
            }
            "+set" => {
                let cvar = value("+set")?;
                let val = value(&format!("+set {cvar}"))?;
                if cvar.eq_ignore_ascii_case("fs_basepath") {
                    options.basedir = Some(PathBuf::from(val));
                } else if cvar.eq_ignore_ascii_case("fs_game") {
                    options.fs_game = Some(val);
                } else {
                    let cmd = format!("set {cvar} \"{val}\"");
                    match options.console_cmd.as_mut() {
                        Some(existing) => {
                            existing.push(';');
                            existing.push_str(&cmd);
                        }
                        None => options.console_cmd = Some(cmd),
                    }
                }
            }
            "+map" | "+devmap" => {
                let map_name = value(&arg)?;
                options.map = Some(map_name);
            }
            "+connect" => {
                let target = value("+connect")?;
                options.connect = Some(target);
            }
            "+addbot" => {
                let bot_name = value("+addbot")?;
                let cmd = format!("addbot {bot_name}");
                match options.console_cmd.as_mut() {
                    Some(existing) => {
                        existing.push(';');
                        existing.push_str(&cmd);
                    }
                    None => options.console_cmd = Some(cmd),
                }
            }
            "--map" => {
                options.map = Some(value("--map")?);
            }
            "--fov" => {
                let v = value("--fov")?;
                options.fov = v
                    .parse::<f32>()
                    .map_err(|e| format!("invalid --fov {v:?}: {e}"))?;
                options.fov_override = platform::CliOverride::Explicit;
            }
            "--sens" => {
                let v = value("--sens")?;
                options.sensitivity = v
                    .parse::<f32>()
                    .map_err(|e| format!("invalid --sens {v:?}: {e}"))?;
                options.sensitivity_override = platform::CliOverride::Explicit;
            }
            "--noclip" => {
                options.noclip = true;
            }
            "--screenshot" => {
                options.screenshot = Some(PathBuf::from(value("--screenshot")?));
            }
            "--console" => {
                options.console_open = true;
            }
            "--console-cmd" => {
                options.console_cmd = Some(value("--console-cmd")?);
            }
            "--no-ui" => {
                options.no_ui = true;
            }
            "--fire" => {
                options.auto_fire = platform::AutoFireMode::Enabled;
            }
            "--bots" => {
                let v = value("--bots")?;
                let count = v
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --bots {v:?}: {e}"))?;
                if count > 16 {
                    return Err(format!("bots {count} out of range 0..=16"));
                }
                options.bots = count;
            }
            "--bot-skill" => {
                let v = value("--bot-skill")?;
                let skill = v
                    .parse::<f32>()
                    .map_err(|e| format!("invalid --bot-skill {v:?}: {e}"))?;
                if !(1.0..=5.0).contains(&skill) {
                    return Err(format!("bot-skill {skill} out of range 1.0..=5.0"));
                }
                options.bot_skill = skill;
            }
            "--connect" => {
                options.connect = Some(value("--connect")?);
            }
            "--protocol" => {
                let v = value("--protocol")?;
                let proto = v
                    .parse::<i32>()
                    .map_err(|e| format!("invalid --protocol {v:?}: {e}"))?;
                if proto != crate::net_client::PROTOCOL_LEGACY_VERSION
                    && proto != crate::net_client::PROTOCOL_IOQ3_VERSION
                {
                    return Err(format!(
                        "unsupported --protocol {proto} (expected 68 or 71)"
                    ));
                }
                options.protocol = proto;
            }
            "--weapon" => {
                let v = value("--weapon")?;
                let key = v
                    .parse::<u8>()
                    .map_err(|e| format!("invalid --weapon {v:?}: {e}"))?;
                if !(1..=9).contains(&key) {
                    return Err(format!("weapon {key} out of range 1..9"));
                }
                options.weapon_slot = Some(usize::from(key - 1));
            }
            "--yaw" => {
                let v = value("--yaw")?;
                options.yaw = Some(
                    v.parse::<f32>()
                        .map_err(|e| format!("invalid --yaw {v:?}: {e}"))?,
                );
            }
            "--pitch" => {
                let v = value("--pitch")?;
                let pitch = v
                    .parse::<f32>()
                    .map_err(|e| format!("invalid --pitch {v:?}: {e}"))?;
                options.pitch = Some(pitch.clamp(-89.0, 89.0));
            }
            "--pos" => {
                let mut coords = [0.0_f32; 3];
                for (axis, slot) in ["x", "y", "z"].iter().zip(coords.iter_mut()) {
                    let v = value("--pos")?;
                    *slot = v
                        .parse::<f32>()
                        .map_err(|e| format!("invalid --pos {axis} {v:?}: {e}"))?;
                }
                options.pos = Some(coords);
            }
            "--help" | "-h" => {
                return Err(
                    "usage: ioquake3-rs [--basedir DIR] [+set fs_basepath DIR] [+set fs_game MOD] [--fs-game MOD] [--map NAME] [--width N] [--height N] [--frames N] [--pos X Y Z] [--yaw DEG] [--pitch DEG] [--fov DEG] [--sens FACTOR] [--noclip] [--console] [--console-cmd CMD] [--no-ui] [--weapon 1..9] [--bots N] [--bot-skill 1..5] [--connect HOST[:PORT]] [--protocol 68|71] [--screenshot PATH]"
                        .to_string(),
                );
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if options.width == 0 || options.height == 0 {
        return Err("width and height must be greater than zero".to_string());
    }
    if !(1.0..=160.0).contains(&options.fov) {
        return Err(format!("fov {} out of range 1..=160", options.fov));
    }
    if !(0.05..=30.0).contains(&options.sensitivity) {
        return Err(format!(
            "sensitivity {} out of range 0.05..=30",
            options.sensitivity
        ));
    }
    Ok(options)
}

fn run(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let resolved_basedir = discover_game_basedir(options.basedir.as_deref())?;
    eprintln!("ioquake3-rs: using basedir {}", resolved_basedir.display());
    let download_fallback_root = pak_downloader::default_download_fallback_root();
    let paks = mod_loader::open_startup_paks(
        &resolved_basedir,
        &[download_fallback_root.as_path()],
        options.fs_game.as_deref(),
    )?;
    if !paks.fs_game().is_empty() {
        eprintln!(
            "ioquake3-rs: active fs_game '{}' ({} pk3 archives)",
            paks.fs_game(),
            paks.archive_count()
        );
    }
    let startup_map = options
        .map
        .as_deref()
        .or_else(|| options.no_ui.then_some("q3dm1"));
    let (bsp_bytes, collision) = if let Some(map_name) = startup_map {
        let bytes = paks.load_bsp(map_name)?;
        let clip = ioq3_qcommon::cm_load::ClipMap::load(&bytes)?;
        (Some(bytes), Some(clip))
    } else {
        (None, None)
    };
    let config = platform::WindowConfig {
        width: options.width,
        height: options.height,
        size_override: options.size_override,
        frames: options.frames,
        map_name: startup_map,
        bsp_bytes: bsp_bytes.as_deref(),
        start_pos: options.pos,
        start_yaw: options.yaw,
        start_pitch: options.pitch,
        fov: options.fov,
        fov_override: options.fov_override,
        sensitivity: options.sensitivity,
        sensitivity_override: options.sensitivity_override,
        noclip: options.noclip,
        screenshot: options.screenshot.as_deref(),
        console_open: options.console_open,
        console_cmd: options.console_cmd.as_deref(),
        ui_enabled: !options.no_ui,
        initial_weapon: options.weapon_slot,
        auto_fire: options.auto_fire,
        initial_bots: options.bots,
        bot_skill: options.bot_skill,
        initial_connect: options.connect.as_deref(),
        protocol_version: options.protocol,
    };
    platform::run_window(&config, collision, &paks)?;
    Ok(())
}

/// Run the client using process command-line arguments (`std::env::args().skip(1)`).
pub fn run_from_env() -> ExitCode {
    run_from_args(std::env::args().skip(1))
}

#[cfg(target_os = "android")]
fn log_android_error(msg: &str) {
    unsafe extern "C" {
        fn SDL_Log(fmt: *const std::ffi::c_char, ...);
    }
    if let Ok(c_msg) = std::ffi::CString::new(msg) {
        // SAFETY: `c_msg` is a valid NUL-terminated C string; `%s` matches the single argument.
        unsafe { SDL_Log(c"ioquake3-rs ERROR: %s".as_ptr(), c_msg.as_ptr()) };
    }
}

/// Run the client with an explicit sequence of CLI arguments (excluding `argv[0]`).
pub fn run_from_args<I: IntoIterator<Item = String>>(args: I) -> ExitCode {
    let options = match parse_args_from(args.into_iter()) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            #[cfg(target_os = "android")]
            log_android_error(&message);
            return ExitCode::from(2);
        }
    };
    match run(&options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let msg = format!("ioquake3-rs: {error}");
            eprintln!("{msg}");
            #[cfg(target_os = "android")]
            log_android_error(&msg);
            ExitCode::FAILURE
        }
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
unsafe fn parse_c_argv(argc: std::ffi::c_int, argv: *const *const std::ffi::c_char) -> Vec<String> {
    let mut args = Vec::new();
    if !argv.is_null() && argc > 1 {
        let count = usize::try_from(argc).unwrap_or(0);
        // SAFETY: Caller guarantees `argv` points to `argc` pointer entries.
        let raw_args = unsafe { std::slice::from_raw_parts(argv, count) };
        for &ptr in raw_args.iter().skip(1) {
            if !ptr.is_null() {
                // SAFETY: Non-null `argv[i]` entries are valid NUL-terminated C strings.
                let cstr = unsafe { std::ffi::CStr::from_ptr(ptr) };
                args.push(cstr.to_string_lossy().into_owned());
            }
        }
    }
    args
}

/// Android SDL2 native entry point invoked by `SDLActivity` (`libmain.so`).
///
/// # Safety
///
/// `argv` must either be null or point to at least `argc` readable C string pointers
/// (each either null or a valid NUL-terminated string) for the duration of this call.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SDL_main(
    argc: std::ffi::c_int,
    argv: *const *const std::ffi::c_char,
) -> std::ffi::c_int {
    // SAFETY: Caller guarantees `argv` satisfies `parse_c_argv` preconditions.
    let args = unsafe { parse_c_argv(argc, argv) };
    if run_from_args(args) == ExitCode::SUCCESS {
        0
    } else {
        1
    }
}

/// iOS native entry point invoked by the SwiftUI launcher (`libmain.a`).
///
/// # Safety
///
/// `argv` must either be null or point to at least `argc` readable C string pointers
/// (each either null or a valid NUL-terminated string) for the duration of this call.
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ioq3_ios_main(
    argc: std::ffi::c_int,
    argv: *const *const std::ffi::c_char,
) -> std::ffi::c_int {
    // SAFETY: Caller guarantees `argv` satisfies `parse_c_argv` preconditions.
    let args = unsafe { parse_c_argv(argc, argv) };
    if run_from_args(args) == ExitCode::SUCCESS {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ioq3_qcommon::pak::resolve_game_basedir;

    const EMPTY_ZIP_EOCD: [u8; 22] = [
        0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    #[test]
    fn resolve_game_basedir_handles_q3a_root_and_baseq3_directly() {
        let root = std::env::temp_dir().join(format!(
            "ioq3_basedir_resolve_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let baseq3 = root.join("baseq3");
        std::fs::create_dir_all(&baseq3).expect("create baseq3");
        // Even with a stray custom pk3 at the root, resolve_game_basedir picks baseq3/pak0.pk3.
        std::fs::write(root.join("custom_map.pk3"), EMPTY_ZIP_EOCD).expect("write root pk3");
        std::fs::write(baseq3.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write baseq3 pak0.pk3");

        assert_eq!(
            resolve_game_basedir(&root),
            baseq3,
            "Q3A install root must resolve to root/baseq3"
        );
        assert_eq!(
            resolve_game_basedir(&baseq3),
            baseq3,
            "direct baseq3 path must remain unchanged"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_args_supports_default_discovery_and_fs_basepath() {
        let default_opts = parse_args_from(std::iter::empty()).expect("default args");
        assert!(
            default_opts.basedir.is_none(),
            "without --basedir or +set fs_basepath, basedir must be auto-discovered"
        );
        assert!(
            default_opts.map.is_none(),
            "launching without --map must not preload q3dm1 in the main menu"
        );

        let map_opts = parse_args_from(["--map", "q3dm6"].into_iter().map(str::to_owned))
            .expect("--map q3dm6");
        assert_eq!(map_opts.map.as_deref(), Some("q3dm6"));

        let set_opts = parse_args_from(
            [
                "+set",
                "fs_basepath",
                "/games/q3a",
                "+set",
                "fs_game",
                "cpma",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .expect("+set fs_basepath +set fs_game");
        assert_eq!(set_opts.basedir, Some(PathBuf::from("/games/q3a")));
        assert_eq!(set_opts.fs_game.as_deref(), Some("cpma"));

        let flag_opts =
            parse_args_from(["--fs-game", "missionpack"].into_iter().map(str::to_owned))
                .expect("--fs-game missionpack");
        assert_eq!(flag_opts.fs_game.as_deref(), Some("missionpack"));
    }
}
