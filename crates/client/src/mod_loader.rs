//! `fs_game` mod overlay loader and live `game_restart` coordinator.
//!
//! Mirrors authentic ioquake3 `Com_GameRestart_f` (`code/qcommon/common.c`) and
//! `FS_ConditionalRestart` (`code/qcommon/files.c`):
//! - Startup `+set fs_game <mod>` mounts `<root>/<mod>` at higher priority over `baseq3`.
//! - Live `game_restart [mod]` (or `set fs_game <mod>; vid_restart` from the real
//!   `vm/ui.qvm` `MODS` menu) validates the target mod, re-opens [`PakSet`], updates
//!   `fs_game` and the writable game directory, reloads [`Q3Renderer`] assets/shaders,
//!   and restarts [`UiVmRuntime`] from the active mod's `vm/ui.qvm` (falling back to
//!   `baseq3`'s `vm/ui.qvm` when absent or incompatible).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ioq3_q3ui::ui_vm::{UiGlConfig, UiVmHost, UiVmRuntime};
use ioq3_qcommon::pak::{AssetError, PakSet, normalize_fs_game, resolve_writable_gamedir};
use ioq3_renderer::Q3Renderer;
use ioq3_renderer::gl_state::GlApi;
use ioq3_renderer::types::QHandle;

use crate::console::ConsoleState;

/// `UIMENU_MAIN` (`code/ui/ui_public.h`).
pub(crate) const UIMENU_MAIN_ID: i32 = 1;
const UI_VIRTUAL_WIDTH: i32 = 640;
const UI_VIRTUAL_HEIGHT: i32 = 480;

/// Error returned when switching `fs_game` fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModSwitchError {
    /// Active [`PakSet`] has no backing `baseq3` directory on disk.
    MissingBaseDir,
    /// Requested `fs_game` failed path validation (`FS_InvalidGameDir`).
    InvalidModName(String),
    /// Opening the target mod directory or its `.pk3` archives failed.
    OpenFailed(String),
}

impl fmt::Display for ModSwitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBaseDir => f.write_str("cannot switch fs_game: no basedir mounted"),
            Self::InvalidModName(msg) | Self::OpenFailed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ModSwitchError {}

/// Result of re-opening [`PakSet`] and updating console state for a mod switch.
#[derive(Debug)]
pub(crate) struct ModSwitchResult {
    /// Newly mounted [`PakSet`] (vanilla `baseq3` or `<fs_game>` overlaid on `baseq3`).
    pub(crate) paks: Arc<PakSet>,
    /// Active `fs_game` value (empty string for `baseq3`).
    pub(crate) fs_game: String,
    /// Resolved writable game directory for `q3config.cfg`, screenshots, and demos.
    pub(crate) write_gamedir: PathBuf,
}

/// Summary returned by [`apply_mod_switch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModSwitchOutcome {
    /// Active `fs_game` value after switching (empty string for `baseq3`).
    pub(crate) fs_game: String,
    /// Active writable game directory after switching.
    pub(crate) write_gamedir: PathBuf,
    /// Total `.pk3` archive count mounted in the active [`PakSet`].
    pub(crate) archive_count: usize,
    /// Whether `UiVmRuntime` was successfully restarted for the active mod.
    pub(crate) ui_restarted: bool,
    /// Whether restarting `UiVmRuntime` fell back to `baseq3`'s `vm/ui.qvm`.
    pub(crate) ui_used_base_fallback: bool,
}

/// Mutable client subsystem targets updated atomically by [`apply_mod_switch`].
pub(crate) struct ModReloadTargets<'a, G: GlApi> {
    pub(crate) paks: &'a mut Arc<PakSet>,
    pub(crate) write_gamedir: &'a mut PathBuf,
    pub(crate) renderer: &'a mut Q3Renderer<G>,
    pub(crate) ui_runtime: &'a mut Option<UiVmRuntime<'static>>,
    pub(crate) ui_shaders: &'a mut Vec<Option<QHandle>>,
    pub(crate) ui_fullscreen: &'a mut bool,
    pub(crate) gl_config: &'a UiGlConfig,
    pub(crate) console: &'a mut ConsoleState,
}

/// Return `"baseq3"` when `paks.fs_game()` is empty, or the active mod directory name.
#[must_use]
pub(crate) fn active_gamedir_name(paks: &PakSet) -> &str {
    if paks.fs_game().is_empty() {
        "baseq3"
    } else {
        paks.fs_game()
    }
}

/// Parse the optional `[mod]` argument of `game_restart [mod]`, matching `Cmd_Argv(1)`
/// in authentic ioquake3 `Com_GameRestart_f`.
///
/// Empty strings and `"baseq3"` (case-insensitive) return `None` (vanilla base game).
#[must_use]
pub(crate) fn parse_game_restart_arg(rest: &str) -> Option<&str> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return None;
    }
    let token = if let Some(after_quote) = trimmed.strip_prefix('"') {
        after_quote
            .split_once('"')
            .map_or(after_quote, |(inner, _)| inner)
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    let token = token.trim();
    if token.is_empty() || token.eq_ignore_ascii_case("baseq3") {
        None
    } else {
        Some(token)
    }
}

/// Requested `fs_game` transition detected during `vid_restart` (`FS_ConditionalRestart`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingFsGameChange {
    /// Active `PakSet` already matches console `fs_game`.
    Unchanged,
    /// Switch back to vanilla `baseq3`.
    BaseGame,
    /// Mount the named sibling mod over `baseq3`.
    Mod(String),
}

impl PendingFsGameChange {
    /// Convert a pending transition into the `Option<&str>` expected by [`switch_mod_paks`].
    #[must_use]
    pub(crate) fn requested_mod(&self) -> Option<&str> {
        match self {
            Self::Unchanged | Self::BaseGame => None,
            Self::Mod(name) => Some(name.as_str()),
        }
    }
}

/// Detect whether `console`'s `fs_game` cvar differs from the currently mounted
/// `paks.fs_game()` (used by `vid_restart` / `FS_ConditionalRestart` when clicking
/// `LOAD` in the real `vm/ui.qvm` `MODS` menu).
#[must_use]
pub(crate) fn pending_fs_game_change(paks: &PakSet, console: &ConsoleState) -> PendingFsGameChange {
    let raw = console.cvar_string("fs_game");
    let trimmed = raw.trim();
    let desired = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("baseq3") {
        ""
    } else {
        trimmed
    };
    if desired.eq_ignore_ascii_case(paks.fs_game()) {
        return PendingFsGameChange::Unchanged;
    }
    if desired.is_empty() {
        PendingFsGameChange::BaseGame
    } else {
        PendingFsGameChange::Mod(desired.to_owned())
    }
}

/// Open the startup [`PakSet`] for `baseq3_dir`, downloaded archive `extra_dirs`, and
/// optional `+set fs_game <mod>` overlay.
///
/// # Errors
///
/// Returns [`AssetError`] if `baseq3_dir` cannot be opened or `fs_game` is invalid/missing.
pub(crate) fn open_startup_paks(
    baseq3_dir: &Path,
    extra_dirs: &[&Path],
    fs_game: Option<&str>,
) -> Result<Arc<PakSet>, AssetError> {
    let paks = PakSet::open_with_extra_dirs_and_fs_game(baseq3_dir, extra_dirs, fs_game)?;
    Ok(Arc::new(paks))
}

/// Validate `requested_fs_game`, re-open [`PakSet`] with the requested mod overlaid on
/// `baseq3`, resolve the writable gamedir, and update `console`'s `fs_game` and write dir.
///
/// If validation or archive opening fails, `console` is left untouched (except callers
/// invoking this from `vid_restart` may restore `fs_game` to `current_paks.fs_game()`).
///
/// # Errors
///
/// Returns [`ModSwitchError`] if `current_paks` has no basedir, `requested_fs_game` is
/// invalid, or the mod directory cannot be opened.
pub(crate) fn switch_mod_paks(
    current_paks: &PakSet,
    extra_dirs: &[&Path],
    requested_fs_game: Option<&str>,
    console: &mut ConsoleState,
) -> Result<ModSwitchResult, ModSwitchError> {
    let Some(baseq3_dir) = current_paks.basedir() else {
        return Err(ModSwitchError::MissingBaseDir);
    };
    let normalized = normalize_fs_game(requested_fs_game)
        .map_err(|err| ModSwitchError::InvalidModName(err.to_string()))?;
    let new_paks =
        PakSet::open_with_extra_dirs_and_fs_game(baseq3_dir, extra_dirs, normalized.as_deref())
            .map_err(|err| ModSwitchError::OpenFailed(err.to_string()))?;
    let fs_game = new_paks.fs_game().to_owned();
    let gamedir_name = active_gamedir_name(&new_paks);
    let write_gamedir = resolve_writable_gamedir(new_paks.basedir(), gamedir_name);
    console.set_cvar_external("fs_game", &fs_game);
    console.set_write_dir(write_gamedir.clone());
    Ok(ModSwitchResult {
        paks: Arc::new(new_paks),
        fs_game,
        write_gamedir,
    })
}

fn sync_console_cvars_to_ui_host(console: &ConsoleState, host: &mut UiVmHost) {
    for name in console.cvar_names() {
        let value = console.cvar_string(&name);
        if let Some(default) = console.cvar_default(&name) {
            host.set_cvar_with_default(&name, &value, &default);
        } else {
            host.set_cvar_from_string(&name, &value);
        }
    }
}

fn try_init_ui_qvm(
    qvm: &[u8],
    paks: Arc<PakSet>,
    gl_config: UiGlConfig,
    console: Option<&ConsoleState>,
    initial_menu: i32,
) -> Result<UiVmRuntime<'static>, String> {
    let mut runtime =
        UiVmRuntime::with_shared_paks(qvm, paks).map_err(|err| format!("load vm/ui.qvm: {err}"))?;
    runtime.set_gl_config(gl_config);
    runtime.set_time_ms(1000);
    if let Some(con) = console {
        sync_console_cvars_to_ui_host(con, &mut runtime.host);
    }
    runtime
        .api_version()
        .map_err(|err| format!("ui.qvm version: {err}"))?;
    runtime
        .init(0)
        .map_err(|err| format!("ui.qvm init: {err}"))?;
    runtime
        .set_active_menu(initial_menu)
        .map_err(|err| format!("ui.qvm menu {initial_menu}: {err}"))?;
    if initial_menu == UIMENU_MAIN_ID {
        let _ = runtime.mouse_event(UI_VIRTUAL_WIDTH / 2, UI_VIRTUAL_HEIGHT / 2);
    }
    Ok(runtime)
}

/// Load and initialize [`UiVmRuntime`] from the active mod's `vm/ui.qvm`, falling back
/// to `baseq3`'s `vm/ui.qvm` when the mod does not ship one or when the mod's `vm/ui.qvm`
/// fails to initialize.
///
/// Returns `Some((runtime, used_base_fallback))` on success, or `None` if no valid
/// `vm/ui.qvm` exists anywhere in `paks`.
pub(crate) fn open_ui_runtime_with_fallback(
    paks: Arc<PakSet>,
    gl_config: UiGlConfig,
    console: Option<&ConsoleState>,
    initial_menu: i32,
) -> Option<(UiVmRuntime<'static>, bool)> {
    let active_qvm = paks.read_file("vm/ui.qvm").ok().flatten();
    if let Some(qvm) = active_qvm {
        match try_init_ui_qvm(
            &qvm,
            Arc::clone(&paks),
            gl_config.clone(),
            console,
            initial_menu,
        ) {
            Ok(runtime) => return Some((runtime, false)),
            Err(err) => {
                eprintln!("ioquake3-rs: active vm/ui.qvm failed ({err})");
            }
        }
    }
    if paks.fs_game().is_empty() {
        return None;
    }
    let base_qvm = paks.read_base_file("vm/ui.qvm").ok().flatten()?;
    match try_init_ui_qvm(&base_qvm, paks, gl_config, console, initial_menu) {
        Ok(runtime) => Some((runtime, true)),
        Err(err) => {
            eprintln!("ioquake3-rs: baseq3 fallback vm/ui.qvm failed ({err})");
            None
        }
    }
}

/// Apply a complete live `game_restart [fs_game]` across [`PakSet`], `write_gamedir`,
/// [`Q3Renderer`], [`UiVmRuntime`], and [`ConsoleState`].
///
/// If `requested_fs_game` is invalid or missing, returns `Err` without mutating any
/// subsystem state.
///
/// # Errors
///
/// Returns [`ModSwitchError`] when the requested mod cannot be validated or mounted.
pub(crate) fn apply_mod_switch<G: GlApi>(
    requested_fs_game: Option<&str>,
    extra_dirs: &[&Path],
    initial_menu: i32,
    targets: &mut ModReloadTargets<'_, G>,
) -> Result<ModSwitchOutcome, ModSwitchError> {
    let switched = switch_mod_paks(targets.paks, extra_dirs, requested_fs_game, targets.console)?;
    let archive_count = switched.paks.archive_count();
    *targets.paks = switched.paks;
    targets.write_gamedir.clone_from(&switched.write_gamedir);

    if let Err(err) = targets.renderer.set_assets(Arc::clone(targets.paks)) {
        targets
            .console
            .print(&format!("^3Renderer shader reload warning: {err}\n"));
    }
    let _ = targets.renderer.reload_picmip_textures();

    let mut ui_restarted = false;
    let mut ui_used_base_fallback = false;
    if let Some(prev_runtime) = targets.ui_runtime.as_mut() {
        let saved_browser = std::mem::take(&mut prev_runtime.host.server_browser);
        let saved_bindings = std::mem::take(&mut prev_runtime.host.key_bindings);
        if let Some((mut restarted, used_fallback)) = open_ui_runtime_with_fallback(
            Arc::clone(targets.paks),
            targets.gl_config.clone(),
            Some(targets.console),
            initial_menu,
        ) {
            restarted.host.server_browser = saved_browser;
            restarted.host.key_bindings = saved_bindings;
            *targets.ui_fullscreen = restarted.is_fullscreen().is_ok_and(|v| v != 0);
            *targets.ui_runtime = Some(restarted);
            targets.ui_shaders.clear();
            ui_restarted = true;
            ui_used_base_fallback = used_fallback;
        } else {
            prev_runtime.host.server_browser = saved_browser;
            prev_runtime.host.key_bindings = saved_bindings;
            prev_runtime.set_shared_paks(Arc::clone(targets.paks));
        }
    }

    Ok(ModSwitchOutcome {
        fs_game: switched.fs_game,
        write_gamedir: switched.write_gamedir,
        archive_count,
        ui_restarted,
        ui_used_base_fallback,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use ioq3_q3ui::ui_vm::UiGlConfig;
    use ioq3_qcommon::pak::PakSet;
    use ioq3_qcommon::vm::{OP_CONST, OP_ENTER, OP_LEAVE, VM_MAGIC};
    use ioq3_renderer::Q3Renderer;
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::types::RefExport;

    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, content) in entries {
            let local_off = u32::try_from(out.len()).expect("local offset");
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).expect("name len");
            let data_len = u32::try_from(content.len()).expect("data len");
            let sum = crc32(content);

            out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            out.extend_from_slice(&20_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&sum.to_le_bytes());
            out.extend_from_slice(&data_len.to_le_bytes());
            out.extend_from_slice(&data_len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(content);

            central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&sum.to_le_bytes());
            central.extend_from_slice(&data_len.to_le_bytes());
            central.extend_from_slice(&data_len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&local_off.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_off = u32::try_from(out.len()).expect("cd offset");
        let cd_len = u32::try_from(central.len()).expect("cd len");
        let count = u16::try_from(entries.len()).expect("count");
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    /// Build a minimal valid QVM image whose `vmMain` returns `return_value` for all commands.
    fn make_const_qvm(return_value: i32) -> Vec<u8> {
        let mut code = Vec::new();
        code.push(u8::try_from(OP_ENTER).expect("OP_ENTER"));
        code.extend_from_slice(&8_i32.to_le_bytes());
        code.push(u8::try_from(OP_CONST).expect("OP_CONST"));
        code.extend_from_slice(&return_value.to_le_bytes());
        code.push(u8::try_from(OP_LEAVE).expect("OP_LEAVE"));
        code.extend_from_slice(&8_i32.to_le_bytes());

        let header_len = 32_i32;
        let code_len = i32::try_from(code.len()).expect("code len");
        let mut img = Vec::new();
        img.extend_from_slice(&VM_MAGIC.to_le_bytes());
        img.extend_from_slice(&3_i32.to_le_bytes()); // instruction_count
        img.extend_from_slice(&header_len.to_le_bytes()); // code_offset
        img.extend_from_slice(&code_len.to_le_bytes()); // code_length
        img.extend_from_slice(&(header_len + code_len).to_le_bytes()); // data_offset
        img.extend_from_slice(&0_i32.to_le_bytes()); // data_length
        img.extend_from_slice(&0_i32.to_le_bytes()); // lit_length
        img.extend_from_slice(&0x10000_i32.to_le_bytes()); // bss_length
        img.extend_from_slice(&code);
        img
    }

    fn make_temp_q3_fixture(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "ioq3_mod_loader_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = fs::remove_dir_all(&root);
        let baseq3 = root.join("baseq3");
        let cpma = root.join("cpma");
        let mapmod = root.join("mapmod");
        let brokenui = root.join("brokenui");
        for dir in [&baseq3, &cpma, &mapmod, &brokenui] {
            fs::create_dir_all(dir).expect("create fixture dir");
        }

        let base_qvm = make_const_qvm(4);
        let cpma_qvm = make_const_qvm(6);
        let base_pak = make_stored_zip(&[
            ("vm/ui.qvm", &base_qvm),
            ("textures/base_only.tga", b"BASE_ONLY"),
            ("textures/shared.tga", b"BASE_SHARED"),
            (
                "scripts/base.shader",
                b"textures/base_shader\n{\n\t{\n\t\tmap textures/base_only.tga\n\t}\n}\n",
            ),
        ]);
        fs::write(baseq3.join("pak0.pk3"), &base_pak).expect("write base pak0");

        let cpma_pak = make_stored_zip(&[
            ("vm/ui.qvm", &cpma_qvm),
            ("textures/shared.tga", b"CPMA_SHARED"),
            (
                "scripts/cpma.shader",
                b"textures/cpma_exclusive\n{\n\t{\n\t\tmap textures/shared.tga\n\t}\n}\n",
            ),
        ]);
        fs::write(cpma.join("z-cpma.pk3"), &cpma_pak).expect("write cpma pk3");
        fs::write(cpma.join("description.txt"), b"Challenge ProMode Arena\n")
            .expect("write cpma description");

        let mapmod_pak = make_stored_zip(&[("maps/custom_arena.bsp", b"CUSTOM_BSP")]);
        fs::write(mapmod.join("z-maps.pk3"), &mapmod_pak).expect("write mapmod pk3");

        let broken_pak = make_stored_zip(&[("vm/ui.qvm", b"NOT_A_VALID_QVM")]);
        fs::write(brokenui.join("z-broken.pk3"), &broken_pak).expect("write brokenui pk3");

        (root, baseq3)
    }

    #[test]
    fn parse_game_restart_arg_and_pending_fs_game_change() {
        assert_eq!(parse_game_restart_arg(""), None);
        assert_eq!(parse_game_restart_arg("   "), None);
        assert_eq!(parse_game_restart_arg("baseq3"), None);
        assert_eq!(parse_game_restart_arg("BASEQ3"), None);
        assert_eq!(parse_game_restart_arg("\"baseq3\""), None);
        assert_eq!(parse_game_restart_arg("cpma"), Some("cpma"));
        assert_eq!(
            parse_game_restart_arg("\"missionpack\" extra"),
            Some("missionpack")
        );

        let (root, baseq3) = make_temp_q3_fixture("pending");
        let paks = PakSet::open(&baseq3).expect("open baseq3");
        let mut console = ConsoleState::new();
        assert_eq!(
            pending_fs_game_change(&paks, &console),
            PendingFsGameChange::Unchanged
        );

        console.set_cvar_external("fs_game", "baseq3");
        assert_eq!(
            pending_fs_game_change(&paks, &console),
            PendingFsGameChange::Unchanged
        );

        console.set_cvar_external("fs_game", "cpma");
        assert_eq!(
            pending_fs_game_change(&paks, &console),
            PendingFsGameChange::Mod("cpma".to_owned())
        );

        let cpma_paks = PakSet::open_with_fs_game(&baseq3, Some("cpma")).expect("open cpma");
        assert_eq!(
            pending_fs_game_change(&cpma_paks, &console),
            PendingFsGameChange::Unchanged
        );

        console.set_cvar_external("fs_game", "");
        assert_eq!(
            pending_fs_game_change(&cpma_paks, &console),
            PendingFsGameChange::BaseGame
        );

        let _ = fs::remove_dir_all(&root);
    }

    struct TestModHarness {
        root: PathBuf,
        baseq3: PathBuf,
        paks: Arc<PakSet>,
        write_gamedir: PathBuf,
        renderer: Q3Renderer<MockGl>,
        ui_runtime: Option<UiVmRuntime<'static>>,
        ui_shaders: Vec<Option<QHandle>>,
        ui_fullscreen: bool,
        gl_config: UiGlConfig,
        console: ConsoleState,
    }

    impl TestModHarness {
        fn new(tag: &str) -> Self {
            let (root, baseq3) = make_temp_q3_fixture(tag);
            let paks = open_startup_paks(&baseq3, &[], None).expect("open startup baseq3");
            let renderer = Q3Renderer::from_pak_set(MockGl::default(), Arc::clone(&paks), 640, 480)
                .expect("init renderer");
            let console = ConsoleState::new();
            let gl_config = UiGlConfig::default();
            let (initial_ui, initial_fallback) = open_ui_runtime_with_fallback(
                Arc::clone(&paks),
                gl_config.clone(),
                Some(&console),
                UIMENU_MAIN_ID,
            )
            .expect("init baseq3 ui");
            assert!(!initial_fallback);
            Self {
                root,
                write_gamedir: baseq3.clone(),
                baseq3,
                paks,
                renderer,
                ui_runtime: Some(initial_ui),
                ui_shaders: Vec::new(),
                ui_fullscreen: false,
                gl_config,
                console,
            }
        }

        fn restart(&mut self, requested: Option<&str>) -> Result<ModSwitchOutcome, ModSwitchError> {
            let mut targets = ModReloadTargets {
                paks: &mut self.paks,
                write_gamedir: &mut self.write_gamedir,
                renderer: &mut self.renderer,
                ui_runtime: &mut self.ui_runtime,
                ui_shaders: &mut self.ui_shaders,
                ui_fullscreen: &mut self.ui_fullscreen,
                gl_config: &self.gl_config,
                console: &mut self.console,
            };
            apply_mod_switch(requested, &[], UIMENU_MAIN_ID, &mut targets)
        }

        fn ui_api_version(&mut self) -> i32 {
            self.ui_runtime
                .as_mut()
                .expect("ui active")
                .api_version()
                .expect("api version")
        }
    }

    impl Drop for TestModHarness {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn game_restart_switches_fs_game_reloads_renderer_and_ui() {
        let mut h = TestModHarness::new("switch");
        assert_eq!(h.ui_api_version(), 4);

        let cpma = h.restart(Some("cpma")).expect("switch to cpma");
        assert_eq!(cpma.fs_game, "cpma");
        assert_eq!(cpma.write_gamedir, h.root.join("cpma"));
        assert!(cpma.ui_restarted && !cpma.ui_used_base_fallback);
        assert_eq!(h.paks.fs_game(), "cpma");
        assert_eq!(h.console.cvar_string("fs_game"), "cpma");
        assert_eq!(h.write_gamedir, h.root.join("cpma"));
        assert_eq!(
            h.paks.read_file("textures/shared.tga").expect("mod shared"),
            Some(b"CPMA_SHARED".to_vec())
        );
        assert_eq!(
            h.paks
                .read_file("textures/base_only.tga")
                .expect("base fallback"),
            Some(b"BASE_ONLY".to_vec())
        );
        assert_eq!(h.ui_api_version(), 6);
        assert!(h.renderer.register_shader("textures/cpma_exclusive").0 > 0);

        let base = h.restart(None).expect("return to baseq3");
        assert_eq!(base.fs_game, "");
        assert_eq!(base.write_gamedir, h.baseq3);
        assert_eq!(h.paks.fs_game(), "");
        assert_eq!(h.console.cvar_string("fs_game"), "");
        assert_eq!(h.ui_api_version(), 4);
        assert_eq!(
            h.paks
                .read_file("textures/shared.tga")
                .expect("base shared"),
            Some(b"BASE_SHARED".to_vec())
        );
    }

    #[test]
    fn game_restart_falls_back_to_baseq3_ui_and_rejects_bad_mods() {
        let mut h = TestModHarness::new("fallback_and_bad");
        h.restart(Some("cpma")).expect("switch to cpma");

        for bad in ["../escape", "bad/mod", "nonexistent_mod"] {
            assert!(
                h.restart(Some(bad)).is_err(),
                "invalid/missing mod '{bad}' must return Err"
            );
            assert_eq!(h.paks.fs_game(), "cpma");
            assert_eq!(h.console.cvar_string("fs_game"), "cpma");
            assert_eq!(h.write_gamedir, h.root.join("cpma"));
        }

        let mapmod = h.restart(Some("mapmod")).expect("switch to mapmod");
        assert_eq!(mapmod.fs_game, "mapmod");
        assert!(mapmod.ui_restarted);
        assert_eq!(h.ui_api_version(), 4);

        let broken = h.restart(Some("brokenui")).expect("switch to brokenui");
        assert!(broken.ui_restarted && broken.ui_used_base_fallback);
        assert_eq!(h.ui_api_version(), 4);
    }

    #[test]
    fn active_gamedir_name_maps_empty_fs_game_to_baseq3() {
        let (root, baseq3) = make_temp_q3_fixture("gamedir_name");
        let base_paks = PakSet::open(Path::new(&baseq3)).expect("open base");
        assert_eq!(active_gamedir_name(&base_paks), "baseq3");
        let mod_paks = PakSet::open_with_fs_game(&baseq3, Some("cpma")).expect("open cpma");
        assert_eq!(active_gamedir_name(&mod_paks), "cpma");
        let _ = fs::remove_dir_all(&root);
    }
}
