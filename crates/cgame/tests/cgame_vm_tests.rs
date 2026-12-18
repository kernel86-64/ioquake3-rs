use std::collections::HashMap;
use std::path::Path;

use ioq3_cgame::cg_public::{
    CGAME_IMPORT_API_VERSION, CMD_BACKUP, CMD_MASK, CgameEvent, CgameExport, CgameGameState,
    CgameImport, CgameSnapshot, MAX_ENTITIES_IN_SNAPSHOT,
};
use ioq3_cgame::cg_vm::{CgameVmHost, CgameVmRuntime, DemoPlaybackMode, VmCvarState};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_renderer::types::{GlConfig, QHandle, RefDef, RefEntity, StereoFrame};

#[derive(Default)]
struct TestCgameHost {
    prints: Vec<String>,
    errors: Vec<String>,
    cvars: HashMap<String, VmCvarState>,
    cvar_handles: HashMap<i32, String>,
    next_cvar_handle: i32,
    commands_added: Vec<String>,
    console_commands: Vec<String>,
    client_commands: Vec<String>,
    models: Vec<String>,
    shaders: Vec<String>,
    skins: Vec<String>,
    sounds: Vec<String>,
    world_maps: Vec<String>,
    cm_maps: Vec<String>,
    ref_entities: Vec<RefEntity>,
    ref_defs: Vec<RefDef>,
    game_state: CgameGameState,
    snapshot: CgameSnapshot,
    user_cmds: Vec<UserCmd>,
    time_ms: i32,
    update_screen_calls: usize,
    next_handle: i32,
    paks: Option<PakSet>,
    files: HashMap<i32, (Vec<u8>, usize)>,
    next_file_handle: i32,
}

impl TestCgameHost {
    fn new(paks: Option<PakSet>) -> Self {
        let mut game_state = CgameGameState::new();
        game_state.set_configstring(0, "\\mapname\\q3dm1\\sv_maxclients\\16");
        game_state.set_configstring(1, "\\sv_serverid\\1");
        game_state.set_configstring(20, "baseq3-1");
        let mut snapshot = CgameSnapshot {
            server_time: 1000,
            ..CgameSnapshot::default()
        };
        snapshot.ps.command_time = 1000;
        snapshot.ps.origin = [0.0, 0.0, 24.0];
        Self {
            next_cvar_handle: 1,
            next_handle: 1,
            next_file_handle: 1,
            time_ms: 1000,
            game_state,
            snapshot,
            user_cmds: vec![UserCmd {
                server_time: 1000,
                ..UserCmd::default()
            }],
            paks,
            ..Self::default()
        }
    }

    fn alloc_handle(&mut self) -> QHandle {
        let h = self.next_handle;
        self.next_handle += 1;
        QHandle::new(h)
    }
}

impl CgameVmHost for TestCgameHost {
    fn print(&mut self, text: &str) {
        self.prints.push(text.to_string());
    }

    fn error(&mut self, text: &str) {
        self.errors.push(text.to_string());
    }

    fn milliseconds(&self) -> i32 {
        self.time_ms
    }

    fn update_screen(&mut self) {
        self.update_screen_calls += 1;
    }

    fn cvar_register(&mut self, name: &str, default_value: &str, _flags: i32) -> VmCvarState {
        if let Some(existing) = self.cvars.get(name) {
            return existing.clone();
        }
        let handle = self.next_cvar_handle;
        self.next_cvar_handle += 1;
        let state = VmCvarState {
            handle,
            modification_count: 1,
            value: default_value.parse::<f32>().unwrap_or(0.0),
            integer: default_value.parse::<i32>().unwrap_or(0),
            string: default_value.to_string(),
        };
        self.cvar_handles.insert(handle, name.to_string());
        self.cvars.insert(name.to_string(), state.clone());
        state
    }

    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        let name = self.cvar_handles.get(&handle)?;
        self.cvars.get(name).cloned()
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        let handle = if let Some(existing) = self.cvars.get(name) {
            existing.handle
        } else {
            let h = self.next_cvar_handle;
            self.next_cvar_handle += 1;
            self.cvar_handles.insert(h, name.to_string());
            h
        };
        self.cvars.insert(
            name.to_string(),
            VmCvarState {
                handle,
                modification_count: 2,
                value: value.parse::<f32>().unwrap_or(0.0),
                integer: value.parse::<i32>().unwrap_or(0),
                string: value.to_string(),
            },
        );
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        self.cvars
            .get(name)
            .map_or_else(String::new, |c| c.string.clone())
    }

    fn argc(&self) -> i32 {
        0
    }

    fn argv(&self, _index: i32) -> String {
        String::new()
    }

    fn send_console_command(&mut self, text: &str) {
        self.console_commands.push(text.to_string());
    }

    fn add_command(&mut self, cmd_name: &str) {
        self.commands_added.push(cmd_name.to_string());
    }

    fn send_client_command(&mut self, text: &str) {
        self.client_commands.push(text.to_string());
    }

    fn fs_fopen_file(&mut self, path: &str, _mode: i32) -> (i32, i32) {
        let Some(paks) = &self.paks else {
            return (0, 0);
        };
        let Ok(Some(data)) = paks.read_file(path) else {
            return (0, 0);
        };
        let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
        let handle = self.next_file_handle;
        self.next_file_handle += 1;
        self.files.insert(handle, (data, 0));
        (len, handle)
    }

    fn fs_read(&mut self, handle: i32, len: usize) -> Vec<u8> {
        let Some((data, pos)) = self.files.get_mut(&handle) else {
            return Vec::new();
        };
        let avail = data.len().saturating_sub(*pos);
        let take = len.min(avail);
        let slice = data[*pos..*pos + take].to_vec();
        *pos += take;
        slice
    }

    fn fs_fclose_file(&mut self, handle: i32) {
        self.files.remove(&handle);
    }

    fn cm_load_map(&mut self, name: &str) {
        self.cm_maps.push(name.to_string());
    }

    fn s_register_sound(&mut self, sample: &str, _compressed: i32) -> i32 {
        self.sounds.push(sample.to_string());
        self.alloc_handle().raw()
    }

    fn r_load_world_map(&mut self, mapname: &str) {
        self.world_maps.push(mapname.to_string());
    }

    fn r_register_model(&mut self, name: &str) -> QHandle {
        self.models.push(name.to_string());
        self.alloc_handle()
    }

    fn r_register_skin(&mut self, name: &str) -> QHandle {
        self.skins.push(name.to_string());
        self.alloc_handle()
    }

    fn r_register_shader(&mut self, name: &str) -> QHandle {
        self.shaders.push(name.to_string());
        self.alloc_handle()
    }

    fn r_register_shader_no_mip(&mut self, name: &str) -> QHandle {
        self.shaders.push(name.to_string());
        self.alloc_handle()
    }

    fn r_add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.ref_entities.push(*entity);
    }

    fn r_render_scene(&mut self, refdef: &RefDef) {
        self.ref_defs.push(refdef.clone());
    }

    fn get_glconfig(&self) -> GlConfig {
        GlConfig {
            vid_width: 640,
            vid_height: 480,
            window_aspect: 4.0 / 3.0,
            ..GlConfig::default()
        }
    }

    fn get_game_state(&self) -> CgameGameState {
        self.game_state.clone()
    }

    fn get_current_snapshot_number(&self) -> (i32, i32) {
        (1, self.time_ms)
    }

    fn get_snapshot(&self, snapshot_number: i32) -> Option<CgameSnapshot> {
        (snapshot_number == 1).then(|| self.snapshot.clone())
    }

    fn get_server_command(&mut self, _server_command_number: i32) -> bool {
        false
    }

    fn get_current_cmd_number(&self) -> i32 {
        i32::try_from(self.user_cmds.len()).unwrap_or(0)
    }

    fn get_user_cmd(&self, cmd_number: i32) -> Option<UserCmd> {
        let idx = usize::try_from(cmd_number.checked_sub(1)?).ok()?;
        self.user_cmds.get(idx).copied()
    }

    fn set_user_cmd_value(&mut self, _user_cmd_value: i32, _sensitivity_scale: f32) {}
}

#[test]
fn public_constants_and_enums_match_cg_public_h() {
    assert_eq!(CGAME_IMPORT_API_VERSION, 4);
    assert_eq!(MAX_ENTITIES_IN_SNAPSHOT, 256);
    assert_eq!(CMD_BACKUP, 64);
    assert_eq!(CMD_MASK, 63);

    for raw in 0..=8 {
        let exp = CgameExport::try_from(raw).expect("valid export");
        assert_eq!(exp.to_i32(), raw);
    }
    assert_eq!(CgameExport::try_from(9), Err(9));

    for raw in 0..=3 {
        let ev = CgameEvent::try_from(raw).expect("valid event");
        assert_eq!(ev.to_i32(), raw);
    }
    assert_eq!(CgameEvent::try_from(4), Err(4));

    for raw in 0..=89 {
        let imp = CgameImport::try_from(raw).expect("valid import 0..=89");
        assert_eq!(imp.to_i32(), raw);
    }
    for raw in 90..=99 {
        assert_eq!(CgameImport::try_from(raw), Err(raw));
    }
    for raw in 100..=111 {
        let imp = CgameImport::try_from(raw).expect("valid import 100..=111");
        assert_eq!(imp.to_i32(), raw);
    }
    assert_eq!(CgameImport::try_from(-1), Err(-1));
    assert_eq!(CgameImport::try_from(112), Err(112));
}

#[test]
fn gamestate_packs_and_updates_configstrings() {
    let mut gs = CgameGameState::new();
    assert_eq!(gs.data_count, 1);
    assert_eq!(gs.configstring(0), Some(""));

    assert!(gs.set_configstring(0, "\\mapname\\q3dm1"));
    assert!(gs.set_configstring(1, "\\sv_serverid\\42"));
    assert_eq!(gs.configstring(0), Some("\\mapname\\q3dm1"));
    assert_eq!(gs.configstring(1), Some("\\sv_serverid\\42"));

    assert!(gs.set_configstring(0, "\\mapname\\q3dm17"));
    assert_eq!(gs.configstring(0), Some("\\mapname\\q3dm17"));
    assert_eq!(gs.configstring(1), Some("\\sv_serverid\\42"));

    assert!(!gs.set_configstring(1024, "oob"));
}

#[test]
fn from_qvm_bytes_rejects_invalid_image() {
    let err = CgameVmRuntime::from_qvm_bytes(b"not a qvm");
    assert!(err.is_err());
}

#[test]
fn baseq3_cgame_qvm_loads_initializes_and_draws_frame() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!(
            "skipping baseq3 cgame QVM test: {} missing",
            basedir.display()
        );
        return;
    }

    let paks = PakSet::open(basedir).expect("open baseq3 paks");
    let qvm_bytes = paks
        .read_file("vm/cgame.qvm")
        .expect("read vm/cgame.qvm")
        .expect("vm/cgame.qvm present in baseq3");

    let mut runtime = CgameVmRuntime::from_qvm_bytes(&qvm_bytes).expect("load cgame.qvm");
    let mut host = TestCgameHost::new(Some(paks));

    runtime.init(&mut host, 0, 0, 0).expect("CG_INIT succeeds");

    assert!(
        !host.cvars.is_empty(),
        "expected cgame to register cvars during CG_INIT"
    );
    assert!(
        !host.commands_added.is_empty(),
        "expected cgame to register console commands during CG_INIT"
    );
    assert!(
        !host.shaders.is_empty(),
        "expected cgame to register shaders during CG_INIT"
    );
    assert_eq!(host.cm_maps, vec!["maps/q3dm1.bsp"]);
    assert_eq!(host.world_maps, vec!["maps/q3dm1.bsp"]);

    runtime
        .draw_active_frame(
            &mut host,
            1000,
            StereoFrame::Center,
            DemoPlaybackMode::Normal,
        )
        .expect("CG_DRAW_ACTIVE_FRAME succeeds");
    assert!(
        !host.ref_defs.is_empty(),
        "expected CG_DRAW_ACTIVE_FRAME to call R_RenderScene; errors={:?}, prints={:?}, ref_entities={}, update_screen_calls={}",
        host.errors,
        host.prints,
        host.ref_entities.len(),
        host.update_screen_calls
    );

    runtime.shutdown(&mut host).expect("CG_SHUTDOWN succeeds");
}
