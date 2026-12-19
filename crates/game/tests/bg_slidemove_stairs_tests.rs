//! Stair-climbing physics verification tests for `PM_StepSlideMove` / `PM_WalkMove`
//! on synthetic multi-step staircases and real Quake III Arena BSP maps (`q3dm1`, `q3dm6`).

use std::path::Path;

use ioq3_game::bg_pmove::{ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost, pmove};
use ioq3_game::bg_public::{
    EV_STEP_4, EV_STEP_8, EV_STEP_12, EV_STEP_16, PM_NORMAL, Pmove, STAT_HEALTH,
};
use ioq3_game::g_spawn::spawn_map_entities;
use ioq3_qcommon::cm_bounds::SURFACE_CLIP_EPSILON;
use ioq3_qcommon::cm_load::{CONTENTS_PLAYERCLIP, CONTENTS_SOLID, CPlane, ClipMap};
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::Vec3;

const PLAYER_MASK: i32 = CONTENTS_SOLID | CONTENTS_PLAYERCLIP;

/// Axis-aligned solid box used to build exact synthetic staircases.
#[derive(Clone, Copy)]
struct SolidBox {
    mins: Vec3,
    maxs: Vec3,
}

struct StaircaseHost {
    boxes: Vec<SolidBox>,
}

impl StaircaseHost {
    /// Floor at `z <= 0` plus `step_count` ascending steps along `+X`, each `step_height` tall
    /// and `step_depth` deep, starting at `first_step_x`, topped by a long landing.
    fn ascending(first_step_x: f32, step_count: u16, step_height: f32, step_depth: f32) -> Self {
        let mut boxes = vec![SolidBox {
            mins: [-1024.0, -512.0, -64.0],
            maxs: [4096.0, 512.0, 0.0],
        }];
        for i in 0..step_count {
            let x0 = first_step_x + f32::from(i) * step_depth;
            let x1 = if i + 1 == step_count {
                4096.0
            } else {
                x0 + step_depth
            };
            let z1 = f32::from(i + 1) * step_height;
            boxes.push(SolidBox {
                mins: [x0, -512.0, 0.0],
                maxs: [x1, 512.0, z1],
            });
        }
        Self { boxes }
    }
}

fn aabb_brush_planes(
    start: Vec3,
    end: Vec3,
    mins: Vec3,
    maxs: Vec3,
    solid: SolidBox,
) -> [(Vec3, f32, u8, f32, f32); 6] {
    [
        (
            [-1.0, 0.0, 0.0],
            -solid.mins[0],
            1,
            solid.mins[0] - (start[0] + maxs[0]),
            solid.mins[0] - (end[0] + maxs[0]),
        ),
        (
            [1.0, 0.0, 0.0],
            solid.maxs[0],
            0,
            (start[0] + mins[0]) - solid.maxs[0],
            (end[0] + mins[0]) - solid.maxs[0],
        ),
        (
            [0.0, -1.0, 0.0],
            -solid.mins[1],
            2,
            solid.mins[1] - (start[1] + maxs[1]),
            solid.mins[1] - (end[1] + maxs[1]),
        ),
        (
            [0.0, 1.0, 0.0],
            solid.maxs[1],
            0,
            (start[1] + mins[1]) - solid.maxs[1],
            (end[1] + mins[1]) - solid.maxs[1],
        ),
        (
            [0.0, 0.0, -1.0],
            -solid.mins[2],
            4,
            solid.mins[2] - (start[2] + maxs[2]),
            solid.mins[2] - (end[2] + maxs[2]),
        ),
        (
            [0.0, 0.0, 1.0],
            solid.maxs[2],
            0,
            (start[2] + mins[2]) - solid.maxs[2],
            (end[2] + mins[2]) - solid.maxs[2],
        ),
    ]
}

fn trace_aabb_brush(
    start: Vec3,
    end: Vec3,
    mins: Vec3,
    maxs: Vec3,
    solid: SolidBox,
) -> TraceResult {
    let planes = aabb_brush_planes(start, end, mins, maxs, solid);

    let mut result = TraceResult {
        endpos: end,
        ..TraceResult::default()
    };
    let mut enter_frac = -1.0_f32;
    let mut leave_frac = 1.0_f32;
    let mut clip_plane = None;
    let mut startout = false;
    let mut getout = false;

    for (normal, dist, signbits, d1, d2) in planes {
        if d2 > 0.0 {
            getout = true;
        }
        if d1 > 0.0 {
            startout = true;
        }
        if d1 > 0.0 && (d2 >= SURFACE_CLIP_EPSILON || d2 >= d1) {
            return result;
        }
        if d1 <= 0.0 && d2 <= 0.0 {
            continue;
        }
        if d1 > d2 {
            let frac = ((d1 - SURFACE_CLIP_EPSILON) / (d1 - d2)).max(0.0);
            if frac > enter_frac {
                enter_frac = frac;
                clip_plane = Some(CPlane {
                    normal,
                    dist,
                    signbits,
                });
            }
        } else {
            let frac = ((d1 + SURFACE_CLIP_EPSILON) / (d1 - d2)).min(1.0);
            if frac < leave_frac {
                leave_frac = frac;
            }
        }
    }

    if !startout {
        result.startsolid = true;
        if !getout {
            result.allsolid = true;
            result.fraction = 0.0;
            result.endpos = start;
            result.contents = CONTENTS_SOLID;
        }
        return result;
    }

    if enter_frac < leave_frac && enter_frac > -1.0 && enter_frac < result.fraction {
        let enter = enter_frac.max(0.0);
        result.fraction = enter;
        result.endpos = [
            start[0] + enter * (end[0] - start[0]),
            start[1] + enter * (end[1] - start[1]),
            start[2] + enter * (end[2] - start[2]),
        ];
        if let Some(plane) = clip_plane {
            result.plane = plane;
        }
        result.contents = CONTENTS_SOLID;
    }

    result
}

impl PmoveHost for StaircaseHost {
    fn trace(
        &mut self,
        start: Vec3,
        end: Vec3,
        mins: Vec3,
        maxs: Vec3,
        _pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        let mut best = TraceResult {
            endpos: end,
            ..TraceResult::default()
        };
        if mask & CONTENTS_SOLID == 0 {
            return (best, ENTITYNUM_NONE);
        }
        let mut hit = false;
        for &solid in &self.boxes {
            let tr = trace_aabb_brush(start, end, mins, maxs, solid);
            if tr.allsolid || tr.fraction < best.fraction {
                best = tr;
                hit = true;
            } else if tr.startsolid {
                best.startsolid = true;
            }
            if best.allsolid {
                break;
            }
        }
        (
            best,
            if hit || best.startsolid {
                ENTITYNUM_WORLD
            } else {
                ENTITYNUM_NONE
            },
        )
    }

    fn point_contents(&mut self, _point: Vec3, _pass: i32) -> i32 {
        0
    }
}

struct ClipMapHost<'a>(&'a ClipMap);

impl PmoveHost for ClipMapHost<'_> {
    fn trace(
        &mut self,
        start: Vec3,
        end: Vec3,
        mins: Vec3,
        maxs: Vec3,
        _pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        let tr = box_trace(self.0, start, end, mins, maxs, 0, mask, false);
        let ent = if tr.fraction < 1.0 || tr.startsolid {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };
        (tr, ent)
    }

    fn point_contents(&mut self, point: Vec3, _pass: i32) -> i32 {
        self.0.point_contents(point, 0)
    }
}

fn collect_new_events(prev_seq: i32, ps: &PlayerState) -> Vec<i32> {
    let mut out = Vec::new();
    let start = ps.event_sequence.wrapping_sub(2);
    for seq in start..ps.event_sequence {
        if seq >= prev_seq {
            let slot = usize::try_from(seq & 1).unwrap_or(0);
            out.push(ps.events[slot] & !0x0300);
        }
    }
    out
}

#[test]
fn walking_up_four_16_unit_stairs_preserves_speed_zero_vz_and_emits_ev_step_16() {
    let mut host = StaircaseHost::ascending(128.0, 4, 16.0, 24.0);
    let mut pm = Pmove {
        ps: PlayerState {
            origin: [0.0, 0.0, 24.125],
            velocity: [320.0, 0.0, 0.0],
            gravity: 800,
            speed: 320,
            viewheight: 26,
            pm_type: PM_NORMAL,
            ground_entity_num: ENTITYNUM_WORLD,
            command_time: 1000,
            ..PlayerState::default()
        },
        tracemask: PLAYER_MASK,
        ..Pmove::default()
    };
    pm.ps.stats[STAT_HEALTH] = 100;

    let mut step16_count = 0_usize;
    let mut min_vx = f32::INFINITY;
    let mut max_abs_vz = 0.0_f32;
    let mut time_ms = 1000;

    for _ in 0..60 {
        time_ms += 16;
        let prev_seq = pm.ps.event_sequence;
        pm.cmd = UserCmd {
            server_time: time_ms,
            forward_move: 127,
            ..UserCmd::default()
        };
        pmove(&mut pm, &mut host);

        let events = collect_new_events(prev_seq, &pm.ps);
        for ev in events {
            if ev == EV_STEP_16 {
                step16_count += 1;
            }
        }
        min_vx = min_vx.min(pm.ps.velocity[0]);
        max_abs_vz = max_abs_vz.max(pm.ps.velocity[2].abs());
        assert_eq!(
            pm.ps.ground_entity_num, ENTITYNUM_WORLD,
            "player must stay grounded on stairs at x={:.1}, z={:.2}",
            pm.ps.origin[0], pm.ps.origin[2]
        );
    }

    assert_eq!(
        step16_count, 4,
        "4 steps of 16 units must emit exactly 4 EV_STEP_16 events"
    );
    assert!(
        (pm.ps.origin[2] - (64.0 + 24.125)).abs() < 0.25,
        "player must reach top of 64-unit staircase (origin z = {:.3})",
        pm.ps.origin[2]
    );
    assert!(
        min_vx >= 315.0,
        "horizontal speed must remain ~320 u/s without stalling on risers (min vx = {min_vx:.2})"
    );
    assert!(
        max_abs_vz <= 1.0,
        "vertical velocity must stay ~0 while walking up flat stairs (max |vz| = {max_abs_vz:.2})"
    );
}

#[test]
fn walking_up_4_8_12_16_unit_steps_emits_authentic_step_events() {
    for (height, expected_ev) in [
        (4.0_f32, EV_STEP_4),
        (8.0_f32, EV_STEP_8),
        (12.0_f32, EV_STEP_12),
        (16.0_f32, EV_STEP_16),
    ] {
        let mut host = StaircaseHost::ascending(48.0, 1, height, 64.0);
        let mut pm = Pmove {
            ps: PlayerState {
                origin: [0.0, 0.0, 24.125],
                velocity: [320.0, 0.0, 0.0],
                gravity: 800,
                speed: 320,
                viewheight: 26,
                pm_type: PM_NORMAL,
                ground_entity_num: ENTITYNUM_WORLD,
                command_time: 1000,
                ..PlayerState::default()
            },
            tracemask: PLAYER_MASK,
            ..Pmove::default()
        };
        pm.ps.stats[STAT_HEALTH] = 100;

        let mut matched = false;
        let mut time_ms = 1000;
        for _ in 0..20 {
            time_ms += 16;
            let prev_seq = pm.ps.event_sequence;
            pm.cmd = UserCmd {
                server_time: time_ms,
                forward_move: 127,
                ..UserCmd::default()
            };
            pmove(&mut pm, &mut host);
            if collect_new_events(prev_seq, &pm.ps).contains(&expected_ev) {
                matched = true;
            }
        }
        assert!(
            matched,
            "step of height {height} must emit expected EV_STEP event {expected_ev}"
        );
    }
}

fn run_bsp_stair_probe(clip: &ClipMap, origin: Vec3, yaw_deg: f32) -> (usize, f32, f32, f32) {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "angle short conversion for UserCmd"
    )]
    let yaw_short = ((yaw_deg * 65536.0 / 360.0).round() as i32) & 0xffff;
    let mut pm = Pmove {
        ps: PlayerState {
            origin,
            gravity: 800,
            speed: 320,
            viewheight: 26,
            pm_type: PM_NORMAL,
            ground_entity_num: ENTITYNUM_NONE,
            command_time: 1000,
            ..PlayerState::default()
        },
        tracemask: PLAYER_MASK,
        ..Pmove::default()
    };
    pm.ps.stats[STAT_HEALTH] = 100;

    let mut host = ClipMapHost(clip);
    let mut time_ms = 1000;
    for _ in 0..10 {
        time_ms += 16;
        pm.cmd = UserCmd {
            server_time: time_ms,
            angles: [0, yaw_short, 0],
            ..UserCmd::default()
        };
        pmove(&mut pm, &mut host);
    }
    let start_z = pm.ps.origin[2];
    let mut step_events = 0_usize;
    let mut max_step_xy_speed = 0.0_f32;
    let mut max_step_abs_vz = 0.0_f32;

    for _ in 0..90 {
        time_ms += 16;
        let prev_seq = pm.ps.event_sequence;
        pm.cmd = UserCmd {
            server_time: time_ms,
            angles: [0, yaw_short, 0],
            forward_move: 127,
            ..UserCmd::default()
        };
        pmove(&mut pm, &mut host);
        for ev in collect_new_events(prev_seq, &pm.ps) {
            if matches!(ev, EV_STEP_4 | EV_STEP_8 | EV_STEP_12 | EV_STEP_16) {
                step_events += 1;
                max_step_xy_speed =
                    max_step_xy_speed.max(pm.ps.velocity[0].hypot(pm.ps.velocity[1]));
                max_step_abs_vz = max_step_abs_vz.max(pm.ps.velocity[2].abs());
            }
        }
    }
    (
        step_events,
        pm.ps.origin[2] - start_z,
        max_step_xy_speed,
        max_step_abs_vz,
    )
}

#[test]
fn asset_real_q3dm1_and_q3dm6_staircases_climb_smoothly_without_stalling() {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.is_dir() {
        eprintln!("skipping real BSP stair test: {DEFAULT_BASEDIR} missing");
        return;
    }
    let Ok(paks) = PakSet::open(basedir) else {
        panic!("failed to open pak set at {DEFAULT_BASEDIR}");
    };

    let mut total_real_stair_climbs = 0_usize;
    for map_name in ["q3dm1", "q3dm6"] {
        let Ok(bytes) = paks.load_bsp(map_name) else {
            panic!("failed to load {map_name}.bsp");
        };
        let Ok(clip) = ClipMap::load(&bytes) else {
            panic!("failed to load {map_name} clipmap");
        };
        let spawns: Vec<_> = spawn_map_entities(&clip.entity_string)
            .into_iter()
            .filter(|e| e.classname == "info_player_deathmatch")
            .collect();

        let mut best = (0_usize, 0.0_f32, 0.0_f32, f32::INFINITY);
        for sp in &spawns {
            for dir_idx in 0_u8..8 {
                let probe = run_bsp_stair_probe(&clip, sp.origin, f32::from(dir_idx) * 45.0);
                if probe.0 > best.0 || (probe.0 == best.0 && probe.1 > best.1) {
                    best = probe;
                }
            }
        }
        let (best_steps, best_rise, best_max_speed, best_max_abs_vz) = best;
        if best_steps >= 2 {
            total_real_stair_climbs += 1;
            assert!(
                best_rise > 16.0,
                "{map_name} staircase climb must gain height (rise={best_rise:.1})"
            );
            assert!(
                best_max_speed >= 300.0,
                "{map_name} staircase climb must reach full running speed (max={best_max_speed:.1})"
            );
            assert!(
                best_max_abs_vz <= 1.0,
                "{map_name} staircase climb must keep vz ~0 on flat steps (max |vz|={best_max_abs_vz:.2})"
            );
        }
    }
    assert!(
        total_real_stair_climbs >= 1,
        "expected to find and climb at least one real multi-step staircase across q3dm1/q3dm6"
    );
}
