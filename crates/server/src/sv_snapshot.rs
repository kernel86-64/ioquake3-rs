//! Server snapshot building and delta serialization
//! ported from `code/server/sv_snapshot.c`.

use std::collections::HashSet;

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_test::{areas_connected, cluster_pvs, write_area_bits};
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::vector_length_squared;

use crate::sv_world::SvEntity;

/// Entity should not be sent to any client (`SVF_NOCLIENT`).
pub const SVF_NOCLIENT: i32 = 0x0000_0001;
/// Entity uses `single_client` as a 32-bit client mask (`SVF_CLIENTMASK`).
pub const SVF_CLIENTMASK: i32 = 0x0000_0002;
/// Entity is always broadcast to all connected clients (`SVF_BROADCAST`).
pub const SVF_BROADCAST: i32 = 0x0000_0020;
/// Entity is a portal camera that merges a second PVS at `origin2` (`SVF_PORTAL`).
pub const SVF_PORTAL: i32 = 0x0000_0040;
/// Entity is sent only to `single_client` (`SVF_SINGLECLIENT`).
pub const SVF_SINGLECLIENT: i32 = 0x0000_0100;
/// Entity uses capsule collision instead of bbox (`SVF_CAPSULE`).
pub const SVF_CAPSULE: i32 = 0x0000_0400;
/// Entity is sent to everyone except `single_client` (`SVF_NOTSINGLECLIENT`).
pub const SVF_NOTSINGLECLIENT: i32 = 0x0000_0800;

/// Maximum entities allowed in a single snapshot (`MAX_SNAPSHOT_ENTITIES`).
pub const MAX_SNAPSHOT_ENTITIES: usize = 256;
/// Byte length of the portal-area visibility bitmask (`MAX_MAP_AREA_BYTES`).
pub const MAX_MAP_AREA_BYTES: usize = 32;

/// Server-to-client command byte for snapshots (`svc_snapshot`).
pub const SVC_SNAPSHOT: i32 = 7;
/// Snapshot flag: delayed due to rate limiting (`SNAPFLAG_RATE_DELAYED`).
pub const SNAPFLAG_RATE_DELAYED: i32 = 1;
/// Snapshot flag: client not active / zombie (`SNAPFLAG_NOT_ACTIVE`).
pub const SNAPFLAG_NOT_ACTIVE: i32 = 2;
/// Snapshot flag: toggled on map restart (`SNAPFLAG_SERVERCOUNT`).
pub const SNAPFLAG_SERVERCOUNT: i32 = 4;

const SENTINEL_ENTITY_NUM: i32 = 9999;

/// Input entity record for [`build_client_snapshot`].
#[derive(Clone, Copy, Debug)]
pub struct SnapshotEntityInput<'a> {
    /// Entity slot index.
    pub number: usize,
    /// Networked entity state.
    pub state: &'a EntityState,
    /// Server spatial/visibility metadata.
    pub sv_ent: &'a SvEntity,
    /// Target client number (or bitmask when `SVF_CLIENTMASK` is set).
    pub single_client: i32,
    /// Entity server flags (`SVF_*`).
    pub sv_flags: i32,
}

/// Built snapshot for one client (`clientSnapshot_t` + entity payload).
#[derive(Clone, Debug, PartialEq)]
pub struct ClientSnapshot {
    /// Server simulation timestamp (`sv.time`).
    pub server_time: i32,
    /// Snapshot flags (`SNAPFLAG_*`).
    pub snap_flags: i32,
    /// Inverted portal-area visibility mask (`areabits`).
    pub areamask: [u8; MAX_MAP_AREA_BYTES],
    /// Client player state for this snapshot.
    pub ps: PlayerState,
    /// Visible entities sorted by `EntityState::number`.
    pub entities: Vec<EntityState>,
}

impl Default for ClientSnapshot {
    fn default() -> Self {
        Self {
            server_time: 0,
            snap_flags: 0,
            areamask: [0; MAX_MAP_AREA_BYTES],
            ps: PlayerState::default(),
            entities: Vec::new(),
        }
    }
}

/// Build a PVS- and area-filtered [`ClientSnapshot`] for `ps` (`SV_BuildClientSnapshot`).
pub fn build_client_snapshot(
    cm: &ClipMap,
    ps: PlayerState,
    entities: &[SnapshotEntityInput<'_>],
    server_time: i32,
    snap_flags: i32,
) -> ClientSnapshot {
    let mut areamask = [0_u8; MAX_MAP_AREA_BYTES];
    let mut seen = HashSet::new();
    if let Ok(client_num) = usize::try_from(ps.client_num) {
        seen.insert(client_num);
    }

    let mut org = ps.origin;
    let viewheight = i16::try_from(ps.viewheight).map_or(0.0_f32, f32::from);
    org[2] += viewheight;

    let mut collected_indices = Vec::new();
    add_entities_visible_from_point(
        cm,
        org,
        ps.client_num,
        entities,
        &mut areamask,
        &mut seen,
        &mut collected_indices,
    );

    let mut snap_entities: Vec<EntityState> = collected_indices
        .into_iter()
        .filter_map(|idx| entities.get(idx))
        .map(|input| {
            let mut state = *input.state;
            if let Ok(num) = i32::try_from(input.number) {
                state.number = num;
            }
            state
        })
        .collect();
    snap_entities.sort_by_key(|state| state.number);

    for byte in &mut areamask {
        *byte = !*byte;
    }

    ClientSnapshot {
        server_time,
        snap_flags,
        areamask,
        ps,
        entities: snap_entities,
    }
}

fn add_entities_visible_from_point(
    cm: &ClipMap,
    origin: [f32; 3],
    client_num: i32,
    entities: &[SnapshotEntityInput<'_>],
    areamask: &mut [u8; MAX_MAP_AREA_BYTES],
    seen: &mut HashSet<usize>,
    collected_indices: &mut Vec<usize>,
) {
    let (client_area, client_cluster) = match cm.point_leaf(origin, 0) {
        Some(leaf_idx) => {
            let area = cm.leafs.get(leaf_idx).map_or(-1, |leaf| leaf.area);
            let cluster = cm.leaf_cluster(leaf_idx).unwrap_or(-1);
            (area, cluster)
        }
        None => (-1, -1),
    };

    let _ = write_area_bits(cm, areamask, client_area);
    let client_pvs = cluster_pvs(cm, client_cluster);

    for (idx, input) in entities.iter().enumerate() {
        if !input.sv_ent.linked {
            continue;
        }
        if (input.sv_flags & SVF_NOCLIENT) != 0 {
            continue;
        }
        if (input.sv_flags & SVF_SINGLECLIENT) != 0 && input.single_client != client_num {
            continue;
        }
        if (input.sv_flags & SVF_NOTSINGLECLIENT) != 0 && input.single_client == client_num {
            continue;
        }
        if (input.sv_flags & SVF_CLIENTMASK) != 0 {
            let Ok(shift) = u32::try_from(client_num) else {
                continue;
            };
            if shift >= 32 {
                continue;
            }
            if (!input.single_client & (1_i32 << shift)) != 0 {
                continue;
            }
        }
        if seen.contains(&input.number) {
            continue;
        }

        if (input.sv_flags & SVF_BROADCAST) != 0 {
            add_ent_to_snapshot(idx, input.number, seen, collected_indices);
            continue;
        }

        if !areas_connected(cm, client_area, input.sv_ent.areanum)
            && !areas_connected(cm, client_area, input.sv_ent.areanum2)
        {
            continue;
        }

        if input.sv_ent.num_clusters == 0 {
            continue;
        }

        let mut visible = false;
        let mut last_checked = 0_i32;
        for &cluster in input
            .sv_ent
            .clusternums
            .iter()
            .take(input.sv_ent.num_clusters)
        {
            last_checked = cluster;
            if is_cluster_visible(client_pvs, cluster) {
                visible = true;
                break;
            }
        }

        if !visible {
            if input.sv_ent.last_cluster > 0 {
                for cluster in last_checked..input.sv_ent.last_cluster {
                    if is_cluster_visible(client_pvs, cluster) {
                        visible = true;
                        break;
                    }
                }
            }
            if !visible {
                continue;
            }
        }

        add_ent_to_snapshot(idx, input.number, seen, collected_indices);

        if (input.sv_flags & SVF_PORTAL) != 0 {
            if input.state.generic1 != 0 {
                let max_dist = i16::try_from(input.state.generic1).map_or(f32::MAX, f32::from);
                let dir = [
                    input.state.origin[0] - origin[0],
                    input.state.origin[1] - origin[1],
                    input.state.origin[2] - origin[2],
                ];
                if vector_length_squared(&dir) > max_dist * max_dist {
                    continue;
                }
            }
            add_entities_visible_from_point(
                cm,
                input.state.origin2,
                client_num,
                entities,
                areamask,
                seen,
                collected_indices,
            );
        }
    }
}

fn add_ent_to_snapshot(
    input_idx: usize,
    ent_num: usize,
    seen: &mut HashSet<usize>,
    collected_indices: &mut Vec<usize>,
) {
    if !seen.insert(ent_num) {
        return;
    }
    if collected_indices.len() >= MAX_SNAPSHOT_ENTITIES {
        return;
    }
    collected_indices.push(input_idx);
}

fn is_cluster_visible(pvs: &[u8], cluster: i32) -> bool {
    let Ok(cluster_usize) = usize::try_from(cluster) else {
        return false;
    };
    let byte_idx = cluster_usize >> 3;
    let bit_idx = cluster_usize & 7;
    pvs.get(byte_idx)
        .is_some_and(|&byte| (byte & (1_u8 << bit_idx)) != 0)
}

/// Write a delta-compressed [`ClientSnapshot`] into `msg` (`SV_WriteSnapshotToClient`).
pub fn write_snapshot_to_msg(
    msg: &mut Msg,
    from: Option<&ClientSnapshot>,
    to: &ClientSnapshot,
    last_frame: i32,
    baselines: &[EntityState],
) {
    msg.write_byte(SVC_SNAPSHOT);
    msg.write_long(to.server_time);
    msg.write_byte(last_frame);
    msg.write_byte(to.snap_flags);

    let area_bytes = i32::try_from(to.areamask.len()).unwrap_or(0);
    msg.write_byte(area_bytes);
    msg.write_data(&to.areamask);

    msg.write_delta_playerstate(from.map(|snap| &snap.ps), &to.ps);
    emit_packet_entities(from, to, baselines, msg);
}

fn emit_packet_entities(
    from: Option<&ClientSnapshot>,
    to: &ClientSnapshot,
    baselines: &[EntityState],
    msg: &mut Msg,
) {
    let from_entities = from.map_or(&[][..], |snap| snap.entities.as_slice());
    let to_entities = to.entities.as_slice();
    let default_baseline = EntityState::default();

    let mut new_index = 0_usize;
    let mut old_index = 0_usize;

    while new_index < to_entities.len() || old_index < from_entities.len() {
        let new_num = to_entities
            .get(new_index)
            .map_or(SENTINEL_ENTITY_NUM, |ent| ent.number);
        let old_num = from_entities
            .get(old_index)
            .map_or(SENTINEL_ENTITY_NUM, |ent| ent.number);

        match new_num.cmp(&old_num) {
            std::cmp::Ordering::Equal => {
                msg.write_delta_entity(
                    &from_entities[old_index],
                    Some(&to_entities[new_index]),
                    false,
                );
                old_index += 1;
                new_index += 1;
            }
            std::cmp::Ordering::Less => {
                let baseline = usize::try_from(new_num)
                    .ok()
                    .and_then(|idx| baselines.get(idx))
                    .unwrap_or(&default_baseline);
                msg.write_delta_entity(baseline, Some(&to_entities[new_index]), true);
                new_index += 1;
            }
            std::cmp::Ordering::Greater => {
                msg.write_delta_entity(&from_entities[old_index], None, true);
                old_index += 1;
            }
        }
    }

    let _ = msg.write_bits(MAX_GENTITIES - 1, GENTITYNUM_BITS);
}

/// Read a delta-compressed [`ClientSnapshot`] from `msg` (`CL_ParseSnapshot`).
pub fn read_snapshot_from_msg(
    msg: &mut Msg,
    from: Option<&ClientSnapshot>,
    baselines: &[EntityState],
) -> Option<ClientSnapshot> {
    if msg.read_byte() != SVC_SNAPSHOT {
        return None;
    }
    let server_time = msg.read_long();
    let _last_frame = msg.read_byte();
    let snap_flags = msg.read_byte();

    let area_bytes = usize::try_from(msg.read_byte()).ok()?;
    if area_bytes > MAX_MAP_AREA_BYTES {
        return None;
    }
    let mut areamask = [0_u8; MAX_MAP_AREA_BYTES];
    msg.read_data(&mut areamask[..area_bytes]);

    let ps = msg.read_delta_playerstate(from.map(|snap| &snap.ps));
    let entities = parse_packet_entities(msg, from, baselines)?;

    Some(ClientSnapshot {
        server_time,
        snap_flags,
        areamask,
        ps,
        entities,
    })
}

fn parse_packet_entities(
    msg: &mut Msg,
    from: Option<&ClientSnapshot>,
    baselines: &[EntityState],
) -> Option<Vec<EntityState>> {
    let from_entities = from.map_or(&[][..], |snap| snap.entities.as_slice());
    let default_baseline = EntityState::default();
    let mut entities = Vec::new();
    let mut old_index = 0_usize;

    let mut old_num = from_entities
        .get(old_index)
        .map_or(SENTINEL_ENTITY_NUM, |ent| ent.number);

    loop {
        let new_num = msg.read_bits(GENTITYNUM_BITS).ok()?;
        if new_num == MAX_GENTITIES - 1 {
            break;
        }

        while old_num < new_num {
            if let Some(old_ent) = from_entities.get(old_index) {
                entities.push(*old_ent);
            }
            old_index += 1;
            old_num = from_entities
                .get(old_index)
                .map_or(SENTINEL_ENTITY_NUM, |ent| ent.number);
        }

        if old_num == new_num {
            if let Some(old_ent) = from_entities.get(old_index) {
                let ent = msg.read_delta_entity(old_ent, new_num);
                if ent.number != ENTITYNUM_NONE {
                    entities.push(ent);
                }
            }
            old_index += 1;
            old_num = from_entities
                .get(old_index)
                .map_or(SENTINEL_ENTITY_NUM, |ent| ent.number);
        } else {
            let baseline = usize::try_from(new_num)
                .ok()
                .and_then(|idx| baselines.get(idx))
                .unwrap_or(&default_baseline);
            let ent = msg.read_delta_entity(baseline, new_num);
            if ent.number != ENTITYNUM_NONE {
                entities.push(ent);
            }
        }
    }

    while old_num != SENTINEL_ENTITY_NUM {
        if let Some(old_ent) = from_entities.get(old_index) {
            entities.push(*old_ent);
        }
        old_index += 1;
        old_num = from_entities
            .get(old_index)
            .map_or(SENTINEL_ENTITY_NUM, |ent| ent.number);
    }

    Some(entities)
}
