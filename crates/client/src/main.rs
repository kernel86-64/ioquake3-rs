//! Rust client thin-track binary: window milestone HW1 (assets + BSP draw).

mod bsp;
mod collision;
mod console;
mod console_font;
mod item_models;
mod md3;
mod md3_normal;
mod platform;
mod ui_present;
mod view_bob;
mod weapon_select;

use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Clone, Debug)]
struct Options {
    width: u32,
    height: u32,
    frames: Option<u32>,
    basedir: PathBuf,
    map: String,
    pos: Option<[f32; 3]>,
    yaw: Option<f32>,
    pitch: Option<f32>,
    fov: f32,
    sensitivity: f32,
    noclip: bool,
    screenshot: Option<PathBuf>,
    console_open: bool,
    console_cmd: Option<String>,
    no_ui: bool,
    weapon_slot: usize,
}

#[expect(
    clippy::too_many_lines,
    reason = "CLI flag parser lists all thin-client options in one match"
)]
fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        width: 1280,
        height: 720,
        frames: None,
        basedir: PathBuf::from(ioq3_qcommon::pak::DEFAULT_BASEDIR),
        map: "q3dm1".to_string(),
        pos: None,
        yaw: None,
        pitch: None,
        fov: 60.0,
        sensitivity: 1.0,
        noclip: false,
        screenshot: None,
        console_open: false,
        console_cmd: None,
        no_ui: false,
        weapon_slot: crate::weapon_select::DEFAULT_WEAPON_SLOT,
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
            }
            "--height" => {
                let v = value("--height")?;
                options.height = v
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --height {v:?}: {e}"))?;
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
            }
            "--sens" => {
                let v = value("--sens")?;
                options.sensitivity = v
                    .parse::<f32>()
                    .map_err(|e| format!("invalid --sens {v:?}: {e}"))?;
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
                    "usage: ioquake3 [--basedir DIR] [--map NAME] [--width N] [--height N] [--frames N] [--pos X Y Z] [--yaw DEG] [--pitch DEG] [--fov DEG] [--sens FACTOR] [--noclip] [--console] [--console-cmd CMD] [--no-ui] [--weapon 1..9] [--screenshot PATH]"
                        .to_string(),
                );
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if options.width == 0 || options.height == 0 {
        return Err("width and height must be greater than zero".to_string());
    }
    if !(1.0..179.0).contains(&options.fov) {
        return Err(format!("fov {} out of range 1..179", options.fov));
    }
    if !(0.05..=20.0).contains(&options.sensitivity) {
        return Err(format!(
            "sensitivity {} out of range 0.05..20",
            options.sensitivity
        ));
    }
    Ok(options)
}

fn run(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let paks = ioq3_qcommon::pak::PakSet::open(&options.basedir)?;
    let bytes = paks.load_bsp(&options.map)?;
    let map = bsp::parse(&bytes)?;
    let collision = ioq3_qcommon::cm_load::ClipMap::load(&bytes)?;
    eprintln!(
        "ioquake3: loaded {} ({} vertices, {} renderable surfaces, {} entities, radius {:.0})",
        options.map,
        map.vertex_count,
        map.surfaces.len(),
        map.entities.len(),
        map.radius
    );
    platform::run_window(
        options.width,
        options.height,
        options.frames,
        &map,
        collision,
        &paks,
        options.pos,
        options.yaw,
        options.pitch,
        options.fov,
        options.sensitivity,
        options.noclip,
        options.screenshot.as_deref(),
        options.console_open,
        options.console_cmd.as_deref(),
        !options.no_ui,
        options.weapon_slot,
    )?;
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
