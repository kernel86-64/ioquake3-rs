//! Unit and integration tests for `ioq3_server::sv_game`.

use std::collections::HashMap;
use std::path::Path;

use ioq3_qcommon::cm_load::{
    CArea, CLeaf, CModel, CNode, CONTENTS_SOLID, CPlane, CShader, ClipMap,
};
use ioq3_qcommon::cm_test::{areas_connected, flood_area_connections};
use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::vm::{
    OP_ARG, OP_CALL, OP_CONST, OP_ENTER, OP_EQ, OP_LEAVE, OP_LOAD4, OP_LOCAL, OP_POP, OP_STORE4,
    VM_MAGIC,
};
use ioq3_server::sv_game::{
    AreaPortalState, ClientType, ConnectTiming, EXEC_APPEND, EntityShared, EntityTokenStream,
    GAME_API_VERSION, GameDataLayout, GameExport, GameImport, GameVmHost, GameVmRuntime, QTime,
    RestartMode, SHARED_ENTITY_SIZE, SVF_BOT, SVF_BROADCAST, SVF_CAPSULE, SVF_CLIENTMASK,
    SVF_NOCLIENT, SVF_NOSERVERINFO, SVF_NOTSINGLECLIENT, SVF_PORTAL, SVF_SINGLECLIENT,
    SVF_USE_CURRENT_ORIGIN, SharedEntity, TraceShape, VmCvarState, sv_adjust_area_portal_state,
    sv_entity_contact, sv_in_pvs, sv_in_pvs_ignore_portals, sv_link_entity, sv_set_brush_model,
    sv_unlink_entity,
};
use ioq3_server::sv_world::ServerWorld;

// ============================================================================
// Synthetic QVM bytecode builder for deterministic syscall tests
// ============================================================================

struct QvmAsm {
    code: Vec<u8>,
    instructions: i32,
}

impl QvmAsm {
    fn new() -> Self {
        Self {
            code: Vec::new(),
            instructions: 0,
        }
    }

    fn emit0(&mut self, op: i32) {
        self.code.push(u8::try_from(op).unwrap_or(0));
        self.instructions += 1;
    }

    fn emit1(&mut self, op: i32, arg: u8) {
        self.code.push(u8::try_from(op).unwrap_or(0));
        self.code.push(arg);
        self.instructions += 1;
    }

    fn emit4(&mut self, op: i32, arg: i32) {
        self.code.push(u8::try_from(op).unwrap_or(0));
        self.code.extend_from_slice(&arg.to_le_bytes());
        self.instructions += 1;
    }

    fn raw_syscall(&mut self, syscall_num: i32, args: &[i32]) {
        for (idx, &val) in args.iter().enumerate() {
            self.emit4(OP_CONST, val);
            let stack_off = u8::try_from(8 + idx * 4).unwrap_or(0);
            self.emit1(OP_ARG, stack_off);
        }
        self.emit4(OP_CONST, -1 - syscall_num);
        self.emit0(OP_CALL);
    }

    fn syscall(&mut self, import: GameImport, args: &[i32]) {
        self.raw_syscall(import.to_i32(), args);
    }

    fn finish(self, data_bytes: &[u8], bss_size: i32) -> Vec<u8> {
        let header_len = 32_i32;
        let code_len = i32::try_from(self.code.len()).unwrap_or(0);
        let padded_data_len = (data_bytes.len() + 3) & !3;
        let mut padded_data = vec![0_u8; padded_data_len];
        padded_data[..data_bytes.len()].copy_from_slice(data_bytes);
        let data_len = i32::try_from(padded_data.len()).unwrap_or(0);

        let mut out = Vec::new();
        out.extend_from_slice(&VM_MAGIC.to_le_bytes());
        out.extend_from_slice(&self.instructions.to_le_bytes());
        out.extend_from_slice(&header_len.to_le_bytes());
        out.extend_from_slice(&code_len.to_le_bytes());
        out.extend_from_slice(&(header_len + code_len).to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&0_i32.to_le_bytes()); // litLength
        out.extend_from_slice(&bss_size.to_le_bytes());
        out.extend_from_slice(&self.code);
        out.extend_from_slice(&padded_data);
        out
    }
}

fn put_cstr(buf: &mut [u8], offset: usize, text: &str) {
    let bytes = text.as_bytes();
    buf[offset..offset + bytes.len()].copy_from_slice(bytes);
    buf[offset + bytes.len()] = 0;
}

fn put_i32(buf: &mut [u8], offset: usize, value: i32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_f32(buf: &mut [u8], offset: usize, value: f32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_vec3(buf: &mut [u8], offset: usize, v: [f32; 3]) {
    put_f32(buf, offset, v[0]);
    put_f32(buf, offset + 4, v[1]);
    put_f32(buf, offset + 8, v[2]);
}

fn get_i32(buf: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn get_f32(buf: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn get_cstr(buf: &[u8], offset: usize) -> String {
    let tail = &buf[offset..];
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    String::from_utf8_lossy(&tail[..end]).into_owned()
}

fn f32_bits(v: f32) -> i32 {
    i32::from_ne_bytes(v.to_ne_bytes())
}

// ============================================================================
// Mock host for unit & integration tests
// ============================================================================

struct TestGameHost {
    prints: Vec<String>,
    errors: Vec<String>,
    time_ms: i32,
    real_time_stamp: i32,
    real_time_value: QTime,
    cvars: HashMap<String, VmCvarState>,
    cvar_handles: HashMap<i32, String>,
    next_cvar_handle: i32,
    argv_tokens: Vec<String>,
    console_commands: Vec<(i32, String)>,
    paks: Option<PakSet>,
    files: HashMap<i32, (Vec<u8>, usize)>,
    written_files: HashMap<i32, Vec<u8>>,
    next_file_handle: i32,
    file_list_override: Option<Vec<String>>,
    layouts: Vec<GameDataLayout>,
    dropped_clients: Vec<(i32, String)>,
    server_commands: Vec<(i32, String)>,
    configstrings: HashMap<i32, String>,
    userinfo: HashMap<i32, String>,
    serverinfo: String,
    cm: ClipMap,
    world: ServerWorld,
    token_stream: EntityTokenStream,
    usercmds: HashMap<i32, UserCmd>,
    last_portal_change: Option<(i32, AreaPortalState)>,
    brush_models_set: Vec<(i32, String)>,
    linked_entities: usize,
    unlinked_entities: usize,
    allocated_bots: Vec<i32>,
    freed_bots: Vec<i32>,
    debug_polygons: Vec<(i32, Vec<[f32; 3]>)>,
    deleted_polygons: Vec<i32>,
    unknown_syscalls: Vec<i32>,
}

impl TestGameHost {
    fn new(cm: ClipMap, paks: Option<PakSet>) -> Self {
        let mut world = ServerWorld::new();
        if let Some(world_model) = cm.models.first() {
            world.clear_world(world_model.mins, world_model.maxs);
        } else {
            world.clear_world([-4096.0; 3], [4096.0; 3]);
        }
        let token_stream = EntityTokenStream::new(&cm.entity_string);
        Self {
            prints: Vec::new(),
            errors: Vec::new(),
            time_ms: 1000,
            real_time_stamp: 1_700_000_000,
            real_time_value: QTime {
                tm_sec: 10,
                tm_min: 20,
                tm_hour: 14,
                tm_mday: 18,
                tm_mon: 11,
                tm_year: 126,
                tm_wday: 5,
                tm_yday: 351,
                tm_isdst: 0,
            },
            cvars: HashMap::new(),
            cvar_handles: HashMap::new(),
            next_cvar_handle: 1,
            argv_tokens: Vec::new(),
            console_commands: Vec::new(),
            paks,
            files: HashMap::new(),
            written_files: HashMap::new(),
            next_file_handle: 1,
            file_list_override: None,
            layouts: Vec::new(),
            dropped_clients: Vec::new(),
            server_commands: Vec::new(),
            configstrings: HashMap::new(),
            userinfo: HashMap::new(),
            serverinfo: "\\mapname\\q3dm1\\sv_maxclients\\16\\g_gametype\\0".to_owned(),
            cm,
            world,
            token_stream,
            usercmds: HashMap::new(),
            last_portal_change: None,
            brush_models_set: Vec::new(),
            linked_entities: 0,
            unlinked_entities: 0,
            allocated_bots: Vec::new(),
            freed_bots: Vec::new(),
            debug_polygons: Vec::new(),
            deleted_polygons: Vec::new(),
            unknown_syscalls: Vec::new(),
        }
    }

    fn seed_cvar(&mut self, name: &str, value: &str) {
        self.cvar_set(name, value);
    }
}

impl GameVmHost for TestGameHost {
    fn print(&mut self, text: &str) {
        self.prints.push(text.to_owned());
    }

    fn error(&mut self, text: &str) {
        self.errors.push(text.to_owned());
    }

    fn milliseconds(&self) -> i32 {
        self.time_ms
    }

    fn real_time(&self) -> (i32, QTime) {
        (self.real_time_stamp, self.real_time_value)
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
            string: default_value.to_owned(),
        };
        self.cvar_handles.insert(handle, name.to_owned());
        self.cvars.insert(name.to_owned(), state.clone());
        state
    }

    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        let name = self.cvar_handles.get(&handle)?;
        self.cvars.get(name).cloned()
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        let (handle, mod_count) = if let Some(existing) = self.cvars.get(name) {
            (existing.handle, existing.modification_count + 1)
        } else {
            let h = self.next_cvar_handle;
            self.next_cvar_handle += 1;
            self.cvar_handles.insert(h, name.to_owned());
            (h, 1)
        };
        self.cvars.insert(
            name.to_owned(),
            VmCvarState {
                handle,
                modification_count: mod_count,
                value: value.parse::<f32>().unwrap_or(0.0),
                integer: value.parse::<i32>().unwrap_or(0),
                string: value.to_owned(),
            },
        );
    }

    fn cvar_variable_integer_value(&self, name: &str) -> i32 {
        self.cvars.get(name).map_or(0, |c| c.integer)
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        self.cvars
            .get(name)
            .map_or_else(String::new, |c| c.string.clone())
    }

    fn argc(&self) -> i32 {
        i32::try_from(self.argv_tokens.len()).unwrap_or(0)
    }

    fn argv(&self, index: i32) -> String {
        usize::try_from(index)
            .ok()
            .and_then(|idx| self.argv_tokens.get(idx))
            .cloned()
            .unwrap_or_default()
    }

    fn send_console_command(&mut self, exec_when: i32, text: &str) {
        self.console_commands.push((exec_when, text.to_owned()));
    }

    fn fs_fopen_file(&mut self, path: &str, mode: i32) -> (i32, i32) {
        if mode == 0 {
            if let Some(paks) = &self.paks
                && let Ok(Some(data)) = paks.read_file(path)
            {
                let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
                let handle = self.next_file_handle;
                self.next_file_handle += 1;
                self.files.insert(handle, (data, 0));
                return (len, handle);
            }
            if path == "virtual.txt" {
                let data = b"hello-qvm".to_vec();
                let len = i32::try_from(data.len()).unwrap_or(0);
                let handle = self.next_file_handle;
                self.next_file_handle += 1;
                self.files.insert(handle, (data, 0));
                return (len, handle);
            }
            return (-1, 0);
        }
        let handle = self.next_file_handle;
        self.next_file_handle += 1;
        self.written_files.insert(handle, Vec::new());
        (0, handle)
    }

    fn fs_read(&mut self, handle: i32, len: usize) -> Vec<u8> {
        let Some((data, pos)) = self.files.get_mut(&handle) else {
            return Vec::new();
        };
        let avail = data.len().saturating_sub(*pos);
        let take = len.min(avail);
        let out = data[*pos..*pos + take].to_vec();
        *pos += take;
        out
    }

    fn fs_write(&mut self, handle: i32, data: &[u8]) -> i32 {
        if let Some(buf) = self.written_files.get_mut(&handle) {
            buf.extend_from_slice(data);
            return i32::try_from(data.len()).unwrap_or(0);
        }
        0
    }

    fn fs_fclose_file(&mut self, handle: i32) {
        self.files.remove(&handle);
    }

    fn fs_get_file_list(&self, path: &str, extension: &str) -> Vec<String> {
        if let Some(list) = &self.file_list_override {
            return list.clone();
        }
        if let Some(paks) = &self.paks {
            return paks.file_list(path, extension);
        }
        Vec::new()
    }

    fn fs_seek(&mut self, handle: i32, offset: i32, origin: i32) -> i32 {
        let Some((data, pos)) = self.files.get_mut(&handle) else {
            return -1;
        };
        let base = match origin {
            0 => i64::try_from(*pos).unwrap_or(0),
            1 => i64::try_from(data.len()).unwrap_or(0),
            2 => 0,
            _ => return -1,
        };
        let target = base + i64::from(offset);
        let Ok(next) = usize::try_from(target) else {
            return -1;
        };
        if next > data.len() {
            return -1;
        }
        *pos = next;
        0
    }

    fn locate_game_data(&mut self, layout: GameDataLayout) {
        self.layouts.push(layout);
    }

    fn drop_client(&mut self, client_num: i32, reason: &str) {
        self.dropped_clients.push((client_num, reason.to_owned()));
    }

    fn send_server_command(&mut self, client_num: i32, text: &str) {
        self.server_commands.push((client_num, text.to_owned()));
    }

    fn set_configstring(&mut self, index: i32, value: &str) {
        self.configstrings.insert(index, value.to_owned());
    }

    fn get_configstring(&self, index: i32) -> String {
        self.configstrings.get(&index).cloned().unwrap_or_default()
    }

    fn get_userinfo(&self, client_num: i32) -> String {
        self.userinfo.get(&client_num).cloned().unwrap_or_default()
    }

    fn set_userinfo(&mut self, client_num: i32, value: &str) {
        self.userinfo.insert(client_num, value.to_owned());
    }

    fn get_serverinfo(&self) -> String {
        self.serverinfo.clone()
    }

    fn set_brush_model(&mut self, ent: &mut SharedEntity, name: &str) {
        self.brush_models_set.push((ent.s.number, name.to_owned()));
        if let Err(msg) = sv_set_brush_model(&mut self.world, &self.cm, ent, name) {
            self.errors.push(msg);
        }
    }

    fn trace(
        &self,
        start: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        end: [f32; 3],
        pass_entity_num: i32,
        content_mask: i32,
        _shape: TraceShape,
    ) -> (TraceResult, i32) {
        self.world.trace(
            &self.cm,
            start,
            mins,
            maxs,
            end,
            pass_entity_num,
            content_mask,
        )
    }

    fn point_contents(&self, point: [f32; 3], pass_entity_num: i32) -> i32 {
        self.world.point_contents(&self.cm, point, pass_entity_num)
    }

    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs(&self.cm, p1, p2)
    }

    fn in_pvs_ignore_portals(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs_ignore_portals(&self.cm, p1, p2)
    }

    fn adjust_area_portal_state(&mut self, ent: &SharedEntity, state: AreaPortalState) {
        self.last_portal_change = Some((ent.s.number, state));
        sv_adjust_area_portal_state(&self.world, &mut self.cm, ent, state);
    }

    fn areas_connected(&self, area1: i32, area2: i32) -> bool {
        areas_connected(&self.cm, area1, area2)
    }

    fn link_entity(&mut self, ent: &mut SharedEntity) {
        self.linked_entities += 1;
        sv_link_entity(&mut self.world, &self.cm, ent);
    }

    fn unlink_entity(&mut self, ent: &mut SharedEntity) {
        self.unlinked_entities += 1;
        sv_unlink_entity(&mut self.world, ent);
    }

    fn entities_in_box(&self, mins: [f32; 3], maxs: [f32; 3], max_count: usize) -> Vec<i32> {
        self.world
            .area_entities(mins, maxs, max_count)
            .into_iter()
            .filter_map(|idx| i32::try_from(idx).ok())
            .collect()
    }

    fn entity_contact(
        &self,
        mins: [f32; 3],
        maxs: [f32; 3],
        ent: &SharedEntity,
        shape: TraceShape,
    ) -> bool {
        sv_entity_contact(&self.cm, mins, maxs, ent, shape)
    }

    fn bot_allocate_client(&mut self) -> i32 {
        let next = i32::try_from(self.allocated_bots.len()).unwrap_or(0);
        self.allocated_bots.push(next);
        next
    }

    fn bot_free_client(&mut self, client_num: i32) {
        self.freed_bots.push(client_num);
    }

    fn get_usercmd(&self, client_num: i32) -> Option<UserCmd> {
        self.usercmds.get(&client_num).copied()
    }

    fn get_entity_token(&mut self) -> Option<String> {
        self.token_stream.next_token()
    }

    fn debug_polygon_create(&mut self, color: i32, points: &[[f32; 3]]) -> i32 {
        self.debug_polygons.push((color, points.to_vec()));
        i32::try_from(self.debug_polygons.len()).unwrap_or(0)
    }

    fn debug_polygon_delete(&mut self, id: i32) {
        self.deleted_polygons.push(id);
    }

    fn unknown_syscall(&mut self, syscall_num: i32, _parms: &[i32; 16]) -> i32 {
        self.unknown_syscalls.push(syscall_num);
        77
    }
}

/// Host wrapper that encodes observed `G_TRACE`/`G_TRACECAPSULE` and
/// `G_ENTITY_CONTACT`/`G_ENTITY_CONTACTCAPSULE` parameters into its outputs.
struct RecordingTraceHost {
    inner: TestGameHost,
    trace_result: (TraceResult, i32),
}

impl RecordingTraceHost {
    fn new(cm: ClipMap) -> Self {
        Self {
            inner: TestGameHost::new(cm, None),
            trace_result: (TraceResult::default(), ENTITYNUM_NONE),
        }
    }
}

impl GameVmHost for RecordingTraceHost {
    fn print(&mut self, text: &str) {
        self.inner.print(text);
    }
    fn error(&mut self, text: &str) {
        self.inner.error(text);
    }
    fn milliseconds(&self) -> i32 {
        self.inner.milliseconds()
    }
    fn cvar_register(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState {
        self.inner.cvar_register(name, default_value, flags)
    }
    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        self.inner.cvar_update(handle)
    }
    fn cvar_set(&mut self, name: &str, value: &str) {
        self.inner.cvar_set(name, value);
    }
    fn cvar_variable_integer_value(&self, name: &str) -> i32 {
        self.inner.cvar_variable_integer_value(name)
    }
    fn cvar_variable_string(&self, name: &str) -> String {
        self.inner.cvar_variable_string(name)
    }
    fn argc(&self) -> i32 {
        self.inner.argc()
    }
    fn argv(&self, index: i32) -> String {
        self.inner.argv(index)
    }
    fn send_console_command(&mut self, exec_when: i32, text: &str) {
        self.inner.send_console_command(exec_when, text);
    }
    fn locate_game_data(&mut self, layout: GameDataLayout) {
        self.inner.locate_game_data(layout);
    }
    fn drop_client(&mut self, client_num: i32, reason: &str) {
        self.inner.drop_client(client_num, reason);
    }
    fn send_server_command(&mut self, client_num: i32, text: &str) {
        self.inner.send_server_command(client_num, text);
    }
    fn set_configstring(&mut self, index: i32, value: &str) {
        self.inner.set_configstring(index, value);
    }
    fn get_configstring(&self, index: i32) -> String {
        self.inner.get_configstring(index)
    }
    fn get_userinfo(&self, client_num: i32) -> String {
        self.inner.get_userinfo(client_num)
    }
    fn set_userinfo(&mut self, client_num: i32, value: &str) {
        self.inner.set_userinfo(client_num, value);
    }
    fn get_serverinfo(&self) -> String {
        self.inner.get_serverinfo()
    }
    fn set_brush_model(&mut self, ent: &mut SharedEntity, name: &str) {
        self.inner.set_brush_model(ent, name);
    }
    fn trace(
        &self,
        start: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        end: [f32; 3],
        pass_entity_num: i32,
        content_mask: i32,
        shape: TraceShape,
    ) -> (TraceResult, i32) {
        let mut res = self.trace_result.0;
        res.surface_flags = match shape {
            TraceShape::Box => 10,
            TraceShape::Capsule => 20,
        };
        res.contents = content_mask;
        res.endpos = [
            start[0] + mins[0] + maxs[0],
            end[1],
            f32::from(i16::try_from(pass_entity_num).unwrap_or(0)),
        ];
        (res, self.trace_result.1)
    }
    fn point_contents(&self, point: [f32; 3], pass_entity_num: i32) -> i32 {
        let _ = (point, pass_entity_num);
        CONTENTS_SOLID
    }
    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        self.inner.in_pvs(p1, p2)
    }
    fn in_pvs_ignore_portals(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        self.inner.in_pvs_ignore_portals(p1, p2)
    }
    fn adjust_area_portal_state(&mut self, ent: &SharedEntity, state: AreaPortalState) {
        self.inner.adjust_area_portal_state(ent, state);
    }
    fn areas_connected(&self, area1: i32, area2: i32) -> bool {
        self.inner.areas_connected(area1, area2)
    }
    fn link_entity(&mut self, ent: &mut SharedEntity) {
        self.inner.link_entity(ent);
    }
    fn unlink_entity(&mut self, ent: &mut SharedEntity) {
        self.inner.unlink_entity(ent);
    }
    fn entities_in_box(&self, mins: [f32; 3], maxs: [f32; 3], max_count: usize) -> Vec<i32> {
        self.inner.entities_in_box(mins, maxs, max_count)
    }
    fn entity_contact(
        &self,
        _mins: [f32; 3],
        _maxs: [f32; 3],
        ent: &SharedEntity,
        shape: TraceShape,
    ) -> bool {
        matches!(shape, TraceShape::Capsule) && ent.s.number == 1
    }
    fn get_usercmd(&self, client_num: i32) -> Option<UserCmd> {
        self.inner.get_usercmd(client_num)
    }
    fn get_entity_token(&mut self) -> Option<String> {
        self.inner.get_entity_token()
    }
}

fn build_two_area_clipmap() -> ClipMap {
    let mut cm = ClipMap {
        name: "two_area".to_owned(),
        shaders: vec![CShader {
            name: "textures/base/wall".to_owned(),
            surface_flags: 0,
            content_flags: CONTENTS_SOLID,
        }],
        planes: vec![CPlane {
            normal: [1.0, 0.0, 0.0],
            dist: 0.0,
            signbits: 0,
        }],
        nodes: vec![CNode {
            plane_index: 0,
            children: [-1, -2],
        }],
        leafs: vec![
            CLeaf {
                cluster: 0,
                area: 0,
                mins: [0.0, -512.0, -512.0],
                maxs: [512.0, 512.0, 512.0],
                ..CLeaf::default()
            },
            CLeaf {
                cluster: 1,
                area: 1,
                mins: [-512.0, -512.0, -512.0],
                maxs: [0.0, 512.0, 512.0],
                ..CLeaf::default()
            },
        ],
        models: vec![
            CModel {
                mins: [-512.0, -512.0, -512.0],
                maxs: [512.0, 512.0, 512.0],
                ..CModel::default()
            },
            CModel {
                mins: [-32.0, -16.0, -8.0],
                maxs: [32.0, 16.0, 64.0],
                ..CModel::default()
            },
        ],
        entity_string:
            "{\n\"classname\" \"worldspawn\"\n\"message\" \"Test Map\"\n\"empty\" \"\"\n}\n"
                .to_owned(),
        num_clusters: 2,
        cluster_bytes: 1,
        vised: true,
        visibility: vec![0x03, 0x03],
        num_areas: 2,
        areas: vec![CArea::default(), CArea::default()],
        area_portals: vec![0, 0, 0, 0],
        floodvalid: 0,
        ..ClipMap::default()
    };
    flood_area_connections(&mut cm);
    cm
}

// ============================================================================
// 1. Constants, enums, token stream, and error-path tests
// ============================================================================

#[test]
fn public_constants_and_enums_match_g_public_h() {
    assert_eq!(GAME_API_VERSION, 8, "GAME_API_VERSION must be 8");
    assert_eq!(SHARED_ENTITY_SIZE, 516, "sharedEntity_t is 516 bytes");
    assert_eq!(SVF_NOCLIENT, 0x0000_0001, "SVF_NOCLIENT");
    assert_eq!(SVF_CLIENTMASK, 0x0000_0002, "SVF_CLIENTMASK");
    assert_eq!(SVF_BOT, 0x0000_0008, "SVF_BOT");
    assert_eq!(SVF_BROADCAST, 0x0000_0020, "SVF_BROADCAST");
    assert_eq!(SVF_PORTAL, 0x0000_0040, "SVF_PORTAL");
    assert_eq!(
        SVF_USE_CURRENT_ORIGIN, 0x0000_0080,
        "SVF_USE_CURRENT_ORIGIN"
    );
    assert_eq!(SVF_SINGLECLIENT, 0x0000_0100, "SVF_SINGLECLIENT");
    assert_eq!(SVF_NOSERVERINFO, 0x0000_0200, "SVF_NOSERVERINFO");
    assert_eq!(SVF_CAPSULE, 0x0000_0400, "SVF_CAPSULE");
    assert_eq!(SVF_NOTSINGLECLIENT, 0x0000_0800, "SVF_NOTSINGLECLIENT");

    for raw in 0..=10 {
        let exp = GameExport::try_from(raw).expect("valid GameExport");
        assert_eq!(exp.to_i32(), raw, "GameExport round-trip for {raw}");
    }
    assert_eq!(GameExport::try_from(-1), Err(-1), "negative export invalid");
    assert_eq!(GameExport::try_from(11), Err(11), "export 11 invalid");

    for raw in 0..=45 {
        let imp = GameImport::try_from(raw).expect("valid GameImport 0..=45");
        assert_eq!(imp.to_i32(), raw, "GameImport round-trip for {raw}");
    }
    for raw in 46..=99 {
        assert_eq!(GameImport::try_from(raw), Err(raw), "gap {raw} invalid");
    }
    for raw in 100..=113 {
        let imp = GameImport::try_from(raw).expect("valid shared trap 100..=113");
        assert_eq!(imp.to_i32(), raw, "shared trap round-trip for {raw}");
    }
    assert_eq!(GameImport::GMemset.to_i32(), 100, "G_MEMSET == 100");
    assert_eq!(GameImport::GSqrt.to_i32(), 106, "G_SQRT == 106");
    assert_eq!(GameImport::GFloor.to_i32(), 110, "G_FLOOR == 110");
    assert_eq!(GameImport::GCeil.to_i32(), 111, "G_CEIL == 111");
    assert_eq!(GameImport::try_from(-1), Err(-1), "negative import invalid");
    assert_eq!(GameImport::try_from(114), Err(114), "import 114 invalid");

    assert_eq!(RestartMode::try_from(0), Ok(RestartMode::Full), "restart 0");
    assert_eq!(
        RestartMode::try_from(1),
        Ok(RestartMode::MapRestart),
        "restart 1"
    );
    assert_eq!(RestartMode::try_from(2), Err(2), "restart 2 invalid");
    assert_eq!(ConnectTiming::Reconnect.to_i32(), 0, "reconnect == 0");
    assert_eq!(ConnectTiming::FirstTime.to_i32(), 1, "firstTime == 1");
    assert_eq!(ClientType::Human.to_i32(), 0, "human == 0");
    assert_eq!(ClientType::Bot.to_i32(), 1, "bot == 1");
    assert_eq!(
        AreaPortalState::from_qboolean(0),
        AreaPortalState::Closed,
        "0 -> Closed"
    );
    assert_eq!(
        AreaPortalState::from_qboolean(1),
        AreaPortalState::Open,
        "1 -> Open"
    );
}

#[test]
fn from_qvm_bytes_rejects_invalid_image() {
    let err = GameVmRuntime::from_qvm_bytes(b"not a valid qvm");
    assert!(err.is_err(), "corrupt bytes must fail QVM loading");
}

#[test]
fn entity_token_stream_parses_quoted_and_empty_tokens() {
    let mut stream = EntityTokenStream::new(
        "// header comment\n{\n\"classname\" \"worldspawn\"\n\"empty\" \"\"\n}\n",
    );
    let expected = ["{", "classname", "worldspawn", "empty", "", "}"];
    for exp in expected {
        assert_eq!(
            stream.next_token().as_deref(),
            Some(exp),
            "expected token {exp:?}"
        );
    }
    assert_eq!(stream.next_token(), None, "EOF must yield None");

    stream.reset();
    assert_eq!(
        stream.next_token().as_deref(),
        Some("{"),
        "reset must rewind to first token"
    );
}

// ============================================================================
// 2. Server-side ClipMap/ServerWorld helper tests
// ============================================================================

#[test]
fn sv_world_helpers_handle_bmodel_pvs_portals_and_contact() {
    let mut cm = build_two_area_clipmap();
    let mut world = ServerWorld::new();
    world.clear_world(cm.models[0].mins, cm.models[0].maxs);

    assert!(
        sv_in_pvs_ignore_portals(&cm, [64.0, 0.0, 0.0], [-64.0, 0.0, 0.0]),
        "PVS ignoring portals should be true when clusters see each other"
    );
    assert!(
        !sv_in_pvs(&cm, [64.0, 0.0, 0.0], [-64.0, 0.0, 0.0]),
        "PVS with portals should be false while areas 0 and 1 are disconnected"
    );

    let mut door = SharedEntity {
        s: EntityState {
            number: 12,
            ..EntityState::default()
        },
        r: EntityShared {
            current_origin: [0.0, 0.0, 0.0],
            ..EntityShared::default()
        },
    };
    sv_set_brush_model(&mut world, &cm, &mut door, "*1").expect("set inline bmodel *1");
    assert_eq!(door.s.modelindex, 1, "modelindex parsed from *1");
    assert!(door.r.bmodel, "r.bmodel set true");
    assert_eq!(door.r.contents, -1, "r.contents initialized to -1");
    assert_eq!(
        door.r.mins,
        [-32.0, -16.0, -8.0],
        "mins copied from cmodel 1"
    );
    assert_eq!(door.r.maxs, [32.0, 16.0, 64.0], "maxs copied from cmodel 1");
    assert!(door.r.linked, "SV_SetBrushModel links the entity");
    assert_eq!(door.r.link_count, 1, "link_count incremented");

    sv_adjust_area_portal_state(&world, &mut cm, &door, AreaPortalState::Open);
    assert!(
        sv_in_pvs(&cm, [64.0, 0.0, 0.0], [-64.0, 0.0, 0.0]),
        "opening door portal must connect areas in SV_inPVS"
    );

    let err = sv_set_brush_model(&mut world, &cm, &mut door, "models/not_a_bmodel.md3");
    assert!(err.is_err(), "non-'*' brush model name must fail");

    let box_ent = SharedEntity {
        s: EntityState {
            number: 20,
            ..EntityState::default()
        },
        r: EntityShared {
            bmodel: false,
            mins: [-16.0, -16.0, -16.0],
            maxs: [16.0, 16.0, 16.0],
            current_origin: [100.0, 0.0, 0.0],
            ..EntityShared::default()
        },
    };
    assert!(
        sv_entity_contact(
            &cm,
            [90.0, -5.0, -5.0],
            [110.0, 5.0, 5.0],
            &box_ent,
            TraceShape::Box
        ),
        "overlapping box must report contact"
    );
    assert!(
        !sv_entity_contact(
            &cm,
            [200.0, 0.0, 0.0],
            [220.0, 10.0, 10.0],
            &box_ent,
            TraceShape::Box
        ),
        "disjoint box must not report contact"
    );

    sv_unlink_entity(&mut world, &mut door);
    assert!(!door.r.linked, "unlink must clear r.linked");
}

// ============================================================================
// 3. Synthetic QVM syscall marshaling tests
// ============================================================================

#[test]
fn qvm_syscalls_marshal_console_cvars_and_commands() {
    let mut data = vec![0_u8; 0x0800];
    put_cstr(&mut data, 0x0100, "hello from qvm");
    put_cstr(&mut data, 0x0120, "fatal msg");
    put_cstr(&mut data, 0x0140, "test_cvar");
    put_cstr(&mut data, 0x0160, "42");
    put_cstr(&mut data, 0x0180, "99");
    put_cstr(&mut data, 0x01a0, "gamename");
    put_cstr(&mut data, 0x01c0, "baseq3");
    put_cstr(&mut data, 0x01e0, "say hi\n");

    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 64);
    asm.syscall(GameImport::GPrint, &[0x0100]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GError, &[0x0120]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GCvarRegister, &[0x0200, 0x0140, 0x0160, 0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GCvarRegister, &[0, 0x01a0, 0x01c0, 0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GCvarSet, &[0x0140, 0x0180]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GCvarUpdate, &[0x0200]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GCvarVariableStringBuffer, &[0x0140, 0x0400, 64]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GArgv, &[1, 0x0500, 64]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GSendConsoleCommand, &[EXEC_APPEND, 0x01e0]);
    asm.emit0(OP_POP);
    asm.emit4(OP_CONST, 0x0580);
    asm.syscall(GameImport::GArgc, &[]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0584);
    asm.syscall(GameImport::GMilliseconds, &[]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0588);
    asm.syscall(GameImport::GRealTime, &[0x0600]);
    asm.emit0(OP_STORE4);
    asm.syscall(GameImport::GCvarVariableIntegerValue, &[0x0140]);
    asm.emit4(OP_LEAVE, 64);

    let qvm = asm.finish(&data, 0x8000);
    let mut runtime = GameVmRuntime::from_qvm_bytes(&qvm).expect("load synthetic QVM");
    let mut host = TestGameHost::new(build_two_area_clipmap(), None);
    host.argv_tokens = vec!["cmd".to_owned(), "arg_one".to_owned()];

    let ret = runtime
        .init(&mut host, 100, 1, RestartMode::Full)
        .expect("run synthetic GAME_INIT");
    assert_eq!(ret, 99, "G_CVAR_VARIABLE_INTEGER_VALUE must return 99");

    let mem = &runtime.vm().data_base;
    assert_eq!(host.prints, vec!["hello from qvm"], "G_PRINT captured");
    assert_eq!(host.errors, vec!["fatal msg"], "G_ERROR captured");
    assert_eq!(get_i32(mem, 0x0200 + 12), 99, "vmCvar.integer updated");
    assert_eq!(get_cstr(mem, 0x0200 + 16), "99", "vmCvar.string updated");
    assert_eq!(
        host.cvar_variable_string("gamename"),
        "baseq3",
        "NULL vmCvar register inserts host cvar"
    );
    assert_eq!(get_cstr(mem, 0x0400), "99", "cvar string buffer");
    assert_eq!(get_cstr(mem, 0x0500), "arg_one", "G_ARGV buffer");
    assert_eq!(get_i32(mem, 0x0580), 2, "G_ARGC returned 2");
    assert_eq!(get_i32(mem, 0x0584), 1000, "G_MILLISECONDS returned 1000");
    assert_eq!(
        get_i32(mem, 0x0588),
        1_700_000_000,
        "G_REAL_TIME returned timestamp"
    );
    assert_eq!(get_i32(mem, 0x0600), 10, "qtime.tm_sec");
    assert_eq!(get_i32(mem, 0x0600 + 20), 126, "qtime.tm_year");
    assert_eq!(
        host.console_commands,
        vec![(EXEC_APPEND, "say hi\n".to_owned())],
        "G_SEND_CONSOLE_COMMAND exec_when + text"
    );
}

#[test]
fn qvm_syscalls_marshal_filesystem_and_server_info() {
    let mut data = vec![0_u8; 0x0a00];
    put_cstr(&mut data, 0x0100, "virtual.txt");
    put_cstr(&mut data, 0x0120, "out.log");
    put_cstr(&mut data, 0x0140, "logline");
    put_cstr(&mut data, 0x0160, "scripts");
    put_cstr(&mut data, 0x0180, ".arena");
    put_cstr(&mut data, 0x01a0, "cs_val");
    put_cstr(&mut data, 0x01c0, "\\name\\Ranger");
    put_cstr(&mut data, 0x01e0, "kicked");
    put_cstr(&mut data, 0x0200, "print \"ok\"\n");

    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 64);
    // Probe existence with NULL handle ptr (must return len=9 and not leak handle)
    asm.emit4(OP_CONST, 0x0500);
    asm.syscall(GameImport::GFsFopenFile, &[0x0100, 0, 0]);
    asm.emit0(OP_STORE4);
    // Open for reading -> handle 2
    asm.syscall(GameImport::GFsFopenFile, &[0x0100, 0x0504, 0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GFsSeek, &[2, 6, 2]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GFsRead, &[0x0510, 3, 2]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GFsFcloseFile, &[2]);
    asm.emit0(OP_POP);
    // Open for writing -> handle 3
    asm.syscall(GameImport::GFsFopenFile, &[0x0120, 0x0508, 1]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GFsWrite, &[0x0140, 7, 3]);
    asm.emit0(OP_POP);
    // File list
    asm.emit4(OP_CONST, 0x050c);
    asm.syscall(GameImport::GFsGetFileList, &[0x0160, 0x0180, 0x0540, 64]);
    asm.emit0(OP_STORE4);
    // Configstring, userinfo, serverinfo, drop, server cmd, entity token
    asm.syscall(GameImport::GSetConfigstring, &[20, 0x01a0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GGetConfigstring, &[20, 0x0600, 64]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GSetUserinfo, &[0, 0x01c0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GGetUserinfo, &[0, 0x0640, 64]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GGetServerinfo, &[0x0680, 64]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GDropClient, &[3, 0x01e0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GSendServerCommand, &[-1, 0x0200]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GGetEntityToken, &[0x06c0, 64]);
    asm.emit4(OP_LEAVE, 64);

    let qvm = asm.finish(&data, 0x8000);
    let mut runtime = GameVmRuntime::from_qvm_bytes(&qvm).expect("load fs/info QVM");
    let mut host = TestGameHost::new(build_two_area_clipmap(), None);
    host.file_list_override = Some(vec!["a.arena".to_owned(), "b.arena".to_owned()]);

    let has_token = runtime
        .init(&mut host, 100, 1, RestartMode::Full)
        .expect("run fs/info QVM");
    assert_eq!(has_token, 1, "G_GET_ENTITY_TOKEN returned qtrue");

    let mem = &runtime.vm().data_base;
    assert_eq!(
        get_i32(mem, 0x0500),
        9,
        "NULL-handle FS_FOpenFile returned 9"
    );
    assert!(host.files.is_empty(), "all read file handles closed");
    assert_eq!(&mem[0x0510..0x0513], b"qvm", "FS_Seek + FS_Read bytes");
    assert_eq!(
        host.written_files.get(&3).map(Vec::as_slice),
        Some(&b"logline"[..]),
        "G_FS_WRITE recorded bytes"
    );
    assert_eq!(get_i32(mem, 0x050c), 2, "G_FS_GETFILELIST returned 2 files");
    assert_eq!(
        &mem[0x0540..0x0540 + 17],
        b"a.arena\0b.arena\0\0",
        "G_FS_GETFILELIST packed NUL-separated names"
    );
    assert_eq!(get_cstr(mem, 0x0600), "cs_val", "configstring round-trip");
    assert_eq!(
        get_cstr(mem, 0x0640),
        "\\name\\Ranger",
        "userinfo round-trip"
    );
    assert!(
        get_cstr(mem, 0x0680).contains("\\mapname\\q3dm1"),
        "serverinfo written"
    );
    assert_eq!(
        host.dropped_clients,
        vec![(3, "kicked".to_owned())],
        "drop client recorded"
    );
    assert_eq!(
        host.server_commands,
        vec![(-1, "print \"ok\"\n".to_owned())],
        "server command recorded"
    );
    assert_eq!(get_cstr(mem, 0x06c0), "{", "first entity token parsed");
}

#[test]
fn qvm_syscalls_marshal_locate_data_bmodel_link_and_unlink() {
    let mut data = vec![0_u8; 0x2000];
    put_cstr(&mut data, 0x0100, "*1");
    put_vec3(&mut data, 0x0130, [-1.0, -2.0, -3.0]);
    put_vec3(&mut data, 0x0140, [4.0, 5.0, 6.0]);

    let ent1_ptr = 0x0400_i32 + 600;
    put_i32(&mut data, 0x0400 + 600, 1);
    put_i32(&mut data, 0x1000, 777);

    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 64);
    asm.syscall(GameImport::GLocateGameData, &[0x0400, 2, 600, 0x1000, 512]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GSetBrushModel, &[ent1_ptr, 0x0100]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GEntitiesInBox, &[0x0130, 0x0140, 0x02c0, 4]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GLinkEntity, &[ent1_ptr]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GUnlinkEntity, &[ent1_ptr]);
    asm.emit4(OP_LEAVE, 64);

    let qvm = asm.finish(&data, 0x1_0000);
    let mut runtime = GameVmRuntime::from_qvm_bytes(&qvm).expect("load entity QVM");
    let mut host = TestGameHost::new(build_two_area_clipmap(), None);
    runtime
        .init(&mut host, 100, 7, RestartMode::Full)
        .expect("run entity QVM");

    let layout = runtime.game_data().expect("game data located");
    assert_eq!(layout.gentities_ptr, 0x0400, "gentities_ptr tracked");
    assert_eq!(runtime.num_entities(), 2, "num_entities tracked");
    assert_eq!(
        runtime.entity_num_for_ptr(ent1_ptr),
        Some(1),
        "entity_num_for_ptr recovers entity 1"
    );
    let ent1 = runtime.shared_entity(1).expect("read shared_entity(1)");
    assert_eq!(ent1.s.modelindex, 1, "bmodel modelindex written to VM");
    assert!(ent1.r.bmodel, "bmodel flag written to VM");
    assert!(!ent1.r.linked, "G_UNLINKENTITY cleared r.linked in VM");
    assert_eq!(
        ent1.r.link_count, 2,
        "set_brush_model + link_entity incremented link_count twice"
    );
    assert_eq!(
        runtime
            .player_state(0)
            .expect("player_state(0)")
            .command_time,
        777,
        "player_state read from VM memory"
    );
    assert_eq!(
        get_i32(&runtime.vm().data_base, 0x02c0),
        1,
        "G_ENTITIES_IN_BOX returned entity 1 while linked"
    );
}

#[test]
fn qvm_syscalls_marshal_traces_pvs_portals_and_contact() {
    let mut data = vec![0_u8; 0x1000];
    put_cstr(&mut data, 0x0100, "*1");
    put_vec3(&mut data, 0x0120, [10.0, 20.0, 30.0]);
    put_vec3(&mut data, 0x0130, [-1.0, -2.0, -3.0]);
    put_vec3(&mut data, 0x0140, [4.0, 5.0, 6.0]);
    put_vec3(&mut data, 0x0150, [100.0, 200.0, 300.0]);
    put_vec3(&mut data, 0x0160, [64.0, 0.0, 0.0]);
    put_vec3(&mut data, 0x0170, [-64.0, 0.0, 0.0]);
    let ent1_ptr = 0x0400_i32;
    put_i32(&mut data, 0x0400, 1);

    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 64);
    asm.syscall(GameImport::GSetBrushModel, &[ent1_ptr, 0x0100]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GTrace, &[0x0200, 0x0120, 0, 0, 0x0150, 5, 1]);
    asm.emit0(OP_POP);
    asm.syscall(
        GameImport::GTraceCapsule,
        &[0x0240, 0x0120, 0x0130, 0x0140, 0x0150, 7, 3],
    );
    asm.emit0(OP_POP);
    asm.emit4(OP_CONST, 0x0280);
    asm.syscall(GameImport::GPointContents, &[0x0160, ENTITYNUM_NONE]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0284);
    asm.syscall(GameImport::GInPvs, &[0x0160, 0x0170]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0288);
    asm.syscall(GameImport::GInPvsIgnorePortals, &[0x0160, 0x0170]);
    asm.emit0(OP_STORE4);
    asm.syscall(GameImport::GAdjustAreaPortalState, &[ent1_ptr, 1]);
    asm.emit0(OP_POP);
    asm.emit4(OP_CONST, 0x028c);
    asm.syscall(GameImport::GAreasConnected, &[0, 1]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0290);
    asm.syscall(GameImport::GEntityContact, &[0x0130, 0x0140, ent1_ptr]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0294);
    asm.syscall(
        GameImport::GEntityContactCapsule,
        &[0x0130, 0x0140, ent1_ptr],
    );
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0);
    asm.emit4(OP_LEAVE, 64);

    let qvm = asm.finish(&data, 0x1_0000);
    let mut runtime = GameVmRuntime::from_qvm_bytes(&qvm).expect("load trace QVM");
    let mut host = RecordingTraceHost::new(build_two_area_clipmap());
    host.trace_result = (
        TraceResult {
            fraction: 0.5,
            ..TraceResult::default()
        },
        42,
    );
    runtime
        .init(&mut host, 100, 7, RestartMode::Full)
        .expect("run trace QVM");

    let mem = &runtime.vm().data_base;
    assert_eq!(
        get_i32(mem, 0x0200 + 44),
        10,
        "G_TRACE used TraceShape::Box"
    );
    assert_eq!(get_i32(mem, 0x0200 + 52), 42, "trace.entityNum written");
    assert!(
        (get_f32(mem, 0x0200 + 12) - 10.0).abs() < 1e-6,
        "NULL mins/maxs defaulted to 0"
    );
    assert_eq!(
        get_i32(mem, 0x0240 + 44),
        20,
        "G_TRACECAPSULE used TraceShape::Capsule"
    );
    assert!(
        (get_f32(mem, 0x0240 + 12) - 13.0).abs() < 1e-6,
        "G_TRACECAPSULE passed mins/maxs"
    );
    assert_eq!(get_i32(mem, 0x0280), CONTENTS_SOLID, "G_POINT_CONTENTS");
    assert_eq!(
        get_i32(mem, 0x0284),
        0,
        "G_IN_PVS false before opening portal"
    );
    assert_eq!(get_i32(mem, 0x0288), 1, "G_IN_PVS_IGNORE_PORTALS true");
    assert_eq!(
        get_i32(mem, 0x028c),
        1,
        "G_AREAS_CONNECTED true after portal open"
    );
    assert_eq!(get_i32(mem, 0x0290), 0, "G_ENTITY_CONTACT used Box");
    assert_eq!(
        get_i32(mem, 0x0294),
        1,
        "G_ENTITY_CONTACTCAPSULE used Capsule"
    );
}

#[test]
fn qvm_syscalls_marshal_bots_usercmd_debug_polys_and_unknown() {
    let mut data = vec![0_u8; 0x0400];
    put_vec3(&mut data, 0x0100, [1.0, 2.0, 3.0]);
    put_vec3(&mut data, 0x010c, [4.0, 5.0, 6.0]);

    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 64);
    asm.emit4(OP_CONST, 0x0200);
    asm.syscall(GameImport::GBotAllocateClient, &[]);
    asm.emit0(OP_STORE4);
    asm.syscall(GameImport::GBotFreeClient, &[0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GGetUsercmd, &[0, 0x0240]);
    asm.emit0(OP_POP);
    asm.emit4(OP_CONST, 0x0204);
    asm.syscall(GameImport::GDebugPolygonCreate, &[3, 2, 0x0100]);
    asm.emit0(OP_STORE4);
    asm.syscall(GameImport::GDebugPolygonDelete, &[1]);
    asm.emit0(OP_POP);
    // BOTLIB_SETUP (200) routes through unknown_syscall fallback
    asm.raw_syscall(200, &[]);
    asm.emit4(OP_LEAVE, 64);

    let qvm = asm.finish(&data, 0x8000);
    let mut runtime = GameVmRuntime::from_qvm_bytes(&qvm).expect("load bot/cmd QVM");
    let mut host = TestGameHost::new(build_two_area_clipmap(), None);
    host.usercmds.insert(
        0,
        UserCmd {
            server_time: 1234,
            angles: [10, 20, 30],
            buttons: 5,
            weapon: 3,
            forward_move: -127,
            right_move: 64,
            up_move: -10,
        },
    );

    let botlib_ret = runtime
        .init(&mut host, 100, 1, RestartMode::Full)
        .expect("run bot/cmd QVM");
    assert_eq!(botlib_ret, 77, "unknown syscall 200 returned host fallback");
    assert_eq!(host.unknown_syscalls, vec![200], "unknown syscall recorded");
    assert_eq!(host.allocated_bots, vec![0], "bot allocated");
    assert_eq!(host.freed_bots, vec![0], "bot freed");
    assert_eq!(host.debug_polygons.len(), 1, "debug polygon created");
    assert_eq!(host.deleted_polygons, vec![1], "debug polygon deleted");

    let mem = &runtime.vm().data_base;
    assert_eq!(get_i32(mem, 0x0200), 0, "bot client num written");
    assert_eq!(get_i32(mem, 0x0204), 1, "debug polygon handle written");
    assert_eq!(get_i32(mem, 0x0240), 1234, "usercmd.serverTime");
    assert_eq!(get_i32(mem, 0x0240 + 16), 5, "usercmd.buttons");
    assert_eq!(mem[0x0240 + 20], 3, "usercmd.weapon");
    assert_eq!(i8::from_ne_bytes([mem[0x0240 + 21]]), -127, "forward_move");
    assert_eq!(i8::from_ne_bytes([mem[0x0240 + 22]]), 64, "right_move");
    assert_eq!(i8::from_ne_bytes([mem[0x0240 + 23]]), -10, "up_move");
}

#[test]
fn qvm_syscalls_marshal_shared_memory_and_math_traps() {
    let mut data = vec![0_u8; 0x0600];
    put_vec3(&mut data, 0x0100, [1.6, -2.4, 3.5]); // snap
    put_vec3(&mut data, 0x0120, [0.0, 90.0, 0.0]); // angles
    put_vec3(&mut data, 0x0150, [1.0, 0.0, 0.0]); // perp src
    // Identity * 2 matrix at 0x0200 and identity at 0x0240 -> out at 0x0280
    put_vec3(&mut data, 0x0200, [2.0, 0.0, 0.0]);
    put_vec3(&mut data, 0x020c, [0.0, 2.0, 0.0]);
    put_vec3(&mut data, 0x0218, [0.0, 0.0, 2.0]);
    put_vec3(&mut data, 0x0240, [1.0, 0.0, 0.0]);
    put_vec3(&mut data, 0x024c, [0.0, 1.0, 0.0]);
    put_vec3(&mut data, 0x0258, [0.0, 0.0, 1.0]);
    put_cstr(&mut data, 0x0300, "abcdef");

    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 64);
    asm.syscall(GameImport::GSnapVector, &[0x0100]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GAngleVectors, &[0x0120, 0x0130, 0, 0]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GPerpendicularVector, &[0x0160, 0x0150]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GMatrixMultiply, &[0x0200, 0x0240, 0x0280]);
    asm.emit0(OP_POP);
    asm.syscall(GameImport::GMemset, &[0x0320, 0x55, 8]);
    asm.emit0(OP_POP);
    // Overlapping memcpy inside 0x0300: copy "abcd" to offset +2 -> "ababcd"
    asm.syscall(GameImport::GMemcpy, &[0x0302, 0x0300, 4]);
    asm.emit0(OP_POP);
    // strncpy returns dst (0x0320)
    asm.emit4(OP_CONST, 0x0380);
    asm.syscall(GameImport::GStrncpy, &[0x0320, 0x0300, 8]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0384);
    asm.syscall(GameImport::GSin, &[f32_bits(0.0)]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0388);
    asm.syscall(GameImport::GCos, &[f32_bits(0.0)]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x038c);
    asm.syscall(GameImport::GAtan2, &[f32_bits(0.0), f32_bits(1.0)]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0390);
    asm.syscall(GameImport::GFloor, &[f32_bits(3.75)]);
    asm.emit0(OP_STORE4);
    asm.emit4(OP_CONST, 0x0394);
    asm.syscall(GameImport::GCeil, &[f32_bits(-1.25)]);
    asm.emit0(OP_STORE4);
    asm.syscall(GameImport::GSqrt, &[f32_bits(9.0)]);
    asm.emit4(OP_LEAVE, 64);

    let qvm = asm.finish(&data, 0x8000);
    let mut runtime = GameVmRuntime::from_qvm_bytes(&qvm).expect("load math QVM");
    let mut host = TestGameHost::new(build_two_area_clipmap(), None);

    let sqrt_bits = runtime
        .init(&mut host, 100, 1, RestartMode::Full)
        .expect("run math QVM");
    let sqrt_val = f32::from_ne_bytes(sqrt_bits.to_ne_bytes());
    assert!((sqrt_val - 3.0).abs() < 1e-6, "G_SQRT(9.0) == 3.0");

    let mem = &runtime.vm().data_base;
    assert!((get_f32(mem, 0x0100) - 2.0).abs() < 1e-6, "snap x");
    assert!((get_f32(mem, 0x0104) + 2.0).abs() < 1e-6, "snap y");
    assert!((get_f32(mem, 0x0108) - 4.0).abs() < 1e-6, "snap z");
    assert!(get_f32(mem, 0x0130).abs() < 1e-5, "forward.x ~= 0");
    assert!((get_f32(mem, 0x0134) - 1.0).abs() < 1e-5, "forward.y ~= 1");
    assert!(get_f32(mem, 0x0160).abs() < 1e-5, "perp dot [1,0,0] == 0");
    assert!((get_f32(mem, 0x0280) - 2.0).abs() < 1e-6, "mat[0][0] == 2");
    assert_eq!(get_i32(mem, 0x0380), 0x0320, "G_STRNCPY returns dst");
    assert_eq!(
        &mem[0x0320..0x0328],
        b"ababcd\0\0",
        "overlapping memcpy + NUL-padded strncpy"
    );
    assert!(get_f32(mem, 0x0384).abs() < 1e-6, "sin(0) == 0");
    assert!((get_f32(mem, 0x0388) - 1.0).abs() < 1e-6, "cos(0) == 1");
    assert!(get_f32(mem, 0x038c).abs() < 1e-6, "atan2(0, 1) == 0");
    assert!(
        (get_f32(mem, 0x0390) - 3.0).abs() < 1e-6,
        "floor(3.75) == 3"
    );
    assert!(
        (get_f32(mem, 0x0394) + 1.0).abs() < 1e-6,
        "ceil(-1.25) == -1"
    );
}

#[test]
fn client_connect_and_console_command_marshal_return_values() {
    let mut data = vec![0_u8; 0x200];
    put_cstr(&mut data, 0x0100, "Server is full");

    let mut asm = QvmAsm::new();
    asm.emit4(OP_ENTER, 32);
    asm.emit4(OP_LOCAL, 32 + 8);
    asm.emit0(OP_LOAD4);
    asm.emit4(OP_CONST, GameExport::GameConsoleCommand.to_i32());
    asm.emit4(OP_EQ, 16);
    asm.emit4(OP_LOCAL, 32 + 12);
    asm.emit0(OP_LOAD4);
    asm.emit4(OP_CONST, 0);
    asm.emit4(OP_EQ, 13);
    asm.emit4(OP_CONST, 0x0100);
    asm.emit4(OP_LEAVE, 32);
    asm.emit4(OP_CONST, 0);
    asm.emit4(OP_LEAVE, 32);
    asm.emit4(OP_CONST, 0);
    asm.emit4(OP_LEAVE, 32);
    asm.emit0(OP_POP);
    asm.emit4(OP_CONST, 1);
    asm.emit4(OP_LEAVE, 32);

    let qvm = asm.finish(&data, 0x4000);
    let mut runtime = GameVmRuntime::from_qvm_bytes(&qvm).expect("load connect QVM");
    let mut host = TestGameHost::new(build_two_area_clipmap(), None);

    let allowed = runtime
        .client_connect(&mut host, 0, ConnectTiming::FirstTime, ClientType::Human)
        .expect("client_connect(0)");
    assert_eq!(allowed, None, "client 0 should be allowed (NULL return)");

    let denied = runtime
        .client_connect(&mut host, 1, ConnectTiming::FirstTime, ClientType::Bot)
        .expect("client_connect(1)");
    assert_eq!(
        denied.as_deref(),
        Some("Server is full"),
        "client 1 should receive denial reason string from VM memory"
    );

    let handled = runtime.console_command(&mut host).expect("console_command");
    assert!(handled, "console_command returning 1 must yield true");
}

// ============================================================================
// 4. Real Q3A asset-gated integration tests (`vm/qagame.qvm` + `maps/q3dm1.bsp`)
// ============================================================================

fn load_baseq3_qagame_and_q3dm1() -> Option<(GameVmRuntime, TestGameHost)> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!(
            "skipping baseq3 qagame QVM test: {} missing",
            basedir.display()
        );
        return None;
    }
    let paks = PakSet::open(basedir).ok()?;
    let qvm_bytes = paks.read_file("vm/qagame.qvm").ok()??;
    let bsp_bytes = paks.load_bsp("q3dm1").ok()?;
    let mut cm = ClipMap::load(&bsp_bytes).ok()?;
    flood_area_connections(&mut cm);
    let runtime = GameVmRuntime::from_qvm_bytes(&qvm_bytes).ok()?;
    let mut host = TestGameHost::new(cm, Some(paks));
    host.seed_cvar("sv_maxclients", "16");
    host.seed_cvar("g_gametype", "0");
    host.seed_cvar("bot_enable", "0");
    host.seed_cvar("g_log", "");
    host.seed_cvar("mapname", "q3dm1");
    Some((runtime, host))
}

#[test]
fn baseq3_qagame_qvm_init_run_frame_and_shutdown() {
    let Some((mut runtime, mut host)) = load_baseq3_qagame_and_q3dm1() else {
        return;
    };

    runtime
        .init(&mut host, 100, 12_345, RestartMode::Full)
        .expect("GAME_INIT succeeds on real qagame.qvm");
    assert!(
        host.errors.is_empty(),
        "GAME_INIT reported G_ERROR: {:?}; prints={:?}",
        host.errors,
        host.prints
    );
    assert!(!host.cvars.is_empty(), "qagame.qvm must register cvars");

    let layout = runtime
        .game_data()
        .expect("qagame.qvm must call G_LOCATE_GAME_DATA");
    assert!(
        layout.gentity_size >= SHARED_ENTITY_SIZE,
        "gentity_t stride ({}) >= {SHARED_ENTITY_SIZE}",
        layout.gentity_size
    );
    assert!(
        layout.num_entities > 64,
        "expected spawned q3dm1 entities beyond 64 client slots, got {}",
        layout.num_entities
    );
    assert!(
        host.configstrings.contains_key(&20),
        "CS_GAME_VERSION (20) populated"
    );
    assert_eq!(
        host.configstrings.get(&21).map(String::as_str),
        Some("100"),
        "CS_LEVEL_START_TIME (21) matches level_time=100"
    );
    assert!(
        host.configstrings.len() >= 5,
        "expected multiple configstrings populated, got {}",
        host.configstrings.len()
    );

    for frame in 1..=6 {
        let level_time = 100 + frame * 50;
        host.time_ms = level_time;
        runtime
            .run_frame(&mut host, level_time)
            .expect("GAME_RUN_FRAME succeeds");
    }
    assert!(
        host.errors.is_empty(),
        "GAME_RUN_FRAME errors: {:?}",
        host.errors
    );
    assert!(
        host.linked_entities > 0,
        "q3dm1 entities linked into ServerWorld"
    );

    let linked_in_vm = (0..runtime.num_entities())
        .filter_map(|ent_num| runtime.shared_entity(ent_num).map(|e| (ent_num, e)))
        .filter(|(_, ent)| ent.r.linked)
        .inspect(|(ent_num, ent)| {
            assert_eq!(
                usize::try_from(ent.s.number).ok(),
                Some(*ent_num),
                "linked entity s.number must match slot index"
            );
        })
        .count();
    assert!(
        linked_in_vm > 0,
        "expected linked entities readable from VM memory"
    );

    runtime
        .shutdown(&mut host, RestartMode::Full)
        .expect("GAME_SHUTDOWN succeeds on real qagame.qvm");
    assert!(host.errors.is_empty(), "shutdown errors: {:?}", host.errors);
    assert!(
        host.prints.iter().any(|p| p.contains("ShutdownGame")),
        "expected ShutdownGame banner in prints"
    );
}

#[test]
fn baseq3_qagame_qvm_client_connect_begin_think_and_disconnect() {
    let Some((mut runtime, mut host)) = load_baseq3_qagame_and_q3dm1() else {
        return;
    };

    runtime
        .init(&mut host, 100, 12_345, RestartMode::Full)
        .expect("GAME_INIT succeeds");
    host.set_userinfo(
        0,
        "\\name\\Ranger\\model\\sarge\\headmodel\\sarge\\rate\\25000\\snaps\\20\\ip\\localhost",
    );
    let denied = runtime
        .client_connect(&mut host, 0, ConnectTiming::FirstTime, ClientType::Human)
        .expect("GAME_CLIENT_CONNECT succeeds");
    assert_eq!(denied, None, "client 0 connect should succeed");

    runtime
        .client_begin(&mut host, 0)
        .expect("GAME_CLIENT_BEGIN succeeds");
    host.usercmds.insert(
        0,
        UserCmd {
            server_time: 150,
            forward_move: 127,
            ..UserCmd::default()
        },
    );
    runtime
        .client_think(&mut host, 0)
        .expect("GAME_CLIENT_THINK succeeds");
    runtime
        .run_frame(&mut host, 150)
        .expect("GAME_RUN_FRAME with active client succeeds");

    let ps0 = runtime
        .player_state(0)
        .expect("player_state(0) readable after spawn");
    assert_eq!(ps0.client_num, 0, "spawned playerState client_num == 0");
    assert!(
        ps0.stats[0] > 0,
        "spawned player should have positive health (STAT_HEALTH), got {}",
        ps0.stats[0]
    );

    runtime
        .client_disconnect(&mut host, 0)
        .expect("GAME_CLIENT_DISCONNECT succeeds");
    runtime
        .shutdown(&mut host, RestartMode::Full)
        .expect("GAME_SHUTDOWN succeeds");
    assert!(
        host.errors.is_empty(),
        "client lifecycle errors: {:?}",
        host.errors
    );
}
