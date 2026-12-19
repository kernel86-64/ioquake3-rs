//! Rust Quake III Arena client binary backed by real `ioq3-renderer` (`RefExport`).

mod audio;
mod bots;
mod collision;
mod console;
mod console_font;
mod crossplay;
mod demo_play;
mod hud;
mod item_models;
mod keybinds;
mod mp_world;
mod net_client;
mod pak_downloader;
mod platform;
mod scoreboard;
mod server_browser;
mod view_bob;
mod weapon_select;
mod weapons;
mod world_sim;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

#[derive(Clone, Debug)]
struct Options {
    width: u32,
    height: u32,
    size_override: platform::CliOverride,
    frames: Option<u32>,
    basedir: PathBuf,
    map: String,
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
    weapon_slot: usize,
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
fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        width: 1280,
        height: 720,
        size_override: platform::CliOverride::Default,
        frames: None,
        basedir: PathBuf::from(ioq3_qcommon::pak::DEFAULT_BASEDIR),
        map: "q3dm1".to_string(),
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
        weapon_slot: crate::weapon_select::DEFAULT_WEAPON_SLOT,
        auto_fire: platform::AutoFireMode::Disabled,
        bots: 0,
        bot_skill: 2.0,
        connect: None,
        protocol: crate::net_client::PROTOCOL_LEGACY_VERSION,
    };
    let mut args = std::env::args().skip(1);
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
                options.basedir = PathBuf::from(value("--basedir")?);
            }
            "--map" => {
                options.map = value("--map")?;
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
                options.weapon_slot = usize::from(key - 1);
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
                    "usage: ioquake3 [--basedir DIR] [--map NAME] [--width N] [--height N] [--frames N] [--pos X Y Z] [--yaw DEG] [--pitch DEG] [--fov DEG] [--sens FACTOR] [--noclip] [--console] [--console-cmd CMD] [--no-ui] [--weapon 1..9] [--bots N] [--bot-skill 1..5] [--connect HOST[:PORT]] [--protocol 68|71] [--screenshot PATH]"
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

fn dir_has_file_ci(dir: &Path, target_name: &str) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(target_name))
                && entry.path().is_file()
        })
    })
}

fn dir_has_any_pk3(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pk3"))
        })
    })
}

/// Resolve `--basedir` so passing either the Q3A install root (`/path/to/q3a`) or
/// its `baseq3` folder (`/path/to/q3a/baseq3`) opens the base game archives and
/// loose `baseq3/music/` assets cleanly.
fn resolve_game_basedir(basedir: &Path) -> PathBuf {
    if !dir_has_file_ci(basedir, "pak0.pk3") {
        let baseq3 = basedir.join("baseq3");
        if baseq3.is_dir() && dir_has_any_pk3(&baseq3) {
            return baseq3;
        }
    }
    basedir.to_path_buf()
}

fn run(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let resolved_basedir = resolve_game_basedir(&options.basedir);
    let paks = Arc::new(ioq3_qcommon::pak::PakSet::open_with_extra_dirs(
        &resolved_basedir,
        &[std::path::Path::new(
            pak_downloader::DEFAULT_DOWNLOAD_FALLBACK_DIR,
        )],
    )?);
    let bsp_bytes = paks.load_bsp(&options.map)?;
    let collision = ioq3_qcommon::cm_load::ClipMap::load(&bsp_bytes)?;
    let config = platform::WindowConfig {
        width: options.width,
        height: options.height,
        size_override: options.size_override,
        frames: options.frames,
        map_name: &options.map,
        bsp_bytes: &bsp_bytes,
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

fn main() -> ExitCode {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    match run(&options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ioquake3: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
