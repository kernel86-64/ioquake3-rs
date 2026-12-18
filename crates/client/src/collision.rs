//! BSP brush collision adapter for the thin client.
//!
//! Uses the ported `qcommon` collision map (`ClipMap`), brush/BSP trace
//! (`cm_trace`) and leaf queries (`cm_test`) instead of the earlier temporary
//! triangle-mesh collider.

use ioq3_qcommon::cm_load::{CONTENTS_PLAYERCLIP, CONTENTS_SOLID, ClipMap};
#[cfg(test)]
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};

/// Player collision box minimum (`MINS_Z`/`PLAYER_WIDTH` from `bg_public.h`).
#[cfg(test)]
pub(crate) const PLAYER_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
/// Player collision box maximum (`DEFAULT_HEIGHT` from `bg_public.h`).
#[cfg(test)]
pub(crate) const PLAYER_MAXS: [f32; 3] = [15.0, 15.0, 32.0];
/// Player movement contents mask (`MASK_PLAYERSOLID` without body entities).
pub(crate) const PLAYER_MASK: i32 = CONTENTS_SOLID | CONTENTS_PLAYERCLIP;

/// Collision world wrapping the loaded BSP collision map.
#[derive(Debug)]
pub(crate) struct Collider {
    map: ClipMap,
}

impl Collider {
    pub(crate) fn new(map: ClipMap) -> Self {
        Self { map }
    }

    pub(crate) fn brush_count(&self) -> usize {
        self.map.brushes.len()
    }

    pub(crate) fn map(&self) -> &ClipMap {
        &self.map
    }

    #[cfg(test)]
    pub(crate) fn trace_box(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        mask: i32,
    ) -> TraceResult {
        box_trace(&self.map, start, end, mins, maxs, 0, mask, false)
    }

    /// Highest floor at or below `start_feet_z` under `(x, y)` for the player
    /// box, returning the resulting feet height.
    #[cfg(test)]
    pub(crate) fn floor_height(
        &self,
        x: f32,
        y: f32,
        start_feet_z: f32,
        max_drop: f32,
    ) -> Option<f32> {
        let center_z = start_feet_z + 24.0_f32;
        let trace = self.trace_box(
            [x, y, center_z],
            [x, y, center_z - max_drop],
            PLAYER_MINS,
            PLAYER_MAXS,
            PLAYER_MASK,
        );
        if trace.fraction >= 1.0 {
            return None;
        }
        if trace.startsolid && trace.allsolid {
            return None;
        }
        Some(trace.endpos[2] - 24.0_f32)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ioq3_game::bg_pmove::{PmoveHost, pmove};
    use ioq3_game::bg_public::{PM_NORMAL, Pmove, STAT_HEALTH};
    use ioq3_qcommon::cm_load::ClipMap;
    use ioq3_qcommon::cm_trace::TraceResult;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::{msg::UserCmd, player_state::PlayerState};

    use super::Collider;
    use crate::bsp;

    struct MapHost<'a>(&'a Collider);

    impl PmoveHost for MapHost<'_> {
        fn trace(
            &mut self,
            start: [f32; 3],
            end: [f32; 3],
            mins: [f32; 3],
            maxs: [f32; 3],
            _pass: i32,
            mask: i32,
        ) -> (TraceResult, i32) {
            let trace = self.0.trace_box(start, end, mins, maxs, mask);
            let entity = if trace.fraction < 1.0 || trace.startsolid {
                1022
            } else {
                1023
            };
            (trace, entity)
        }

        fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
            self.0.map().point_contents(point, 0)
        }
    }

    #[test]
    fn shared_pmove_advances_on_q3dm1_collision_map() {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping q3dm1 movement test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        let bytes = paks.load_bsp("q3dm1").expect("load q3dm1");
        let map = bsp::parse(&bytes).expect("parse q3dm1");
        let collider = Collider::new(ClipMap::load(&bytes).expect("load collision map"));
        let spawn = map.spawn.expect("q3dm1 spawn");
        let mut pm = Pmove {
            ps: PlayerState {
                origin: spawn.origin,
                gravity: 800,
                speed: 320,
                ..PlayerState::default()
            },
            cmd: UserCmd {
                server_time: 100,
                forward_move: 127,
                ..UserCmd::default()
            },
            tracemask: super::PLAYER_MASK,
            ..Pmove::default()
        };
        pm.ps.stats[STAT_HEALTH] = 100;
        pm.ps.pm_type = PM_NORMAL;
        pmove(&mut pm, &mut MapHost(&collider));
        assert!(
            pm.ps.origin.iter().all(|coordinate| coordinate.is_finite()),
            "movement must keep finite coordinates"
        );
        assert_ne!(
            pm.ps.origin, spawn.origin,
            "shared movement should advance from the q3dm1 spawn"
        );
    }

    #[test]
    fn q3dm1_spawns_have_real_bsp_floor() {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping q3dm1 collision test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        let bytes = paks.load_bsp("q3dm1").expect("load q3dm1");
        let map = bsp::parse(&bytes).expect("parse q3dm1");
        let clip = ClipMap::load(&bytes).expect("load q3dm1 collision map");
        let collider = Collider::new(clip);

        let vertex_count = map.positions.len() / 3;
        assert!(
            map.indices
                .iter()
                .all(|&index| { usize::try_from(index).is_ok_and(|index| index < vertex_count) }),
            "every draw index must address a parsed vertex"
        );
        assert!(
            collider.brush_count() > 500,
            "q3dm1 should load hundreds of collision brushes, got {}",
            collider.brush_count()
        );

        let mut spawns: Vec<[f32; 3]> = map
            .entities
            .iter()
            .filter(|entity| entity.classname == "info_player_deathmatch")
            .map(|entity| entity.origin)
            .collect();
        assert!(
            !spawns.is_empty(),
            "q3dm1 should contain info_player_deathmatch entities"
        );
        if let Some(spawn) = map.spawn {
            spawns.push(spawn.origin);
        }

        for origin in spawns {
            let feet = origin[2] - 24.0;
            assert_eq!(
                collider.map().point_contents(origin, 0) & super::CONTENTS_SOLID,
                0,
                "spawn center should not be inside solid"
            );
            let Some(floor) = collider.floor_height(origin[0], origin[1], feet + 18.0, 6000.0)
            else {
                panic!(
                    "no floor under q3dm1 spawn at ({:.1}, {:.1}, {:.1})",
                    origin[0], origin[1], origin[2]
                );
            };
            assert!(
                (floor - feet).abs() <= 0.5,
                "q3dm1 spawn at {origin:?} has floor {floor:.3}, expected {feet:.3}"
            );
        }
    }
}
