#[cfg(target_os = "linux")]
use std::{error::Error, str::FromStr};
#[cfg(target_os = "linux")]
use std::{path::PathBuf, process::Command};

#[cfg(target_os = "linux")]
use ioq3_game::{
    bg_pmove::{ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost, pmove},
    bg_public::*,
};
#[cfg(target_os = "linux")]
use ioq3_qcommon::{cm_trace::TraceResult, player_state::PlayerState, q_math::Vec3};

#[cfg(target_os = "linux")]
struct World {
    floor: bool,
    wall: bool,
    step: bool,
}
#[cfg(target_os = "linux")]
struct ReferenceRow {
    mode: i32,
    frame: i32,
    origin: Vec3,
    velocity: Vec3,
    flags: i32,
    ground: i32,
    event_sequence: i32,
    events: [i32; 2],
    event_parms: [i32; 2],
}

#[cfg(target_os = "linux")]
impl ReferenceRow {
    fn parse(line: &str) -> Result<Self, Box<dyn Error>> {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 15 {
            return Err("C pmove row must have 15 fields".into());
        }
        Ok(Self {
            mode: parse_field(&fields, 0)?,
            frame: parse_field(&fields, 1)?,
            origin: [
                parse_field(&fields, 2)?,
                parse_field(&fields, 3)?,
                parse_field(&fields, 4)?,
            ],
            velocity: [
                parse_field(&fields, 5)?,
                parse_field(&fields, 6)?,
                parse_field(&fields, 7)?,
            ],
            flags: parse_field(&fields, 8)?,
            ground: parse_field(&fields, 9)?,
            event_sequence: parse_field(&fields, 10)?,
            events: [parse_field(&fields, 11)?, parse_field(&fields, 13)?],
            event_parms: [parse_field(&fields, 12)?, parse_field(&fields, 14)?],
        })
    }
}

#[cfg(target_os = "linux")]
fn parse_field<T: FromStr>(fields: &[&str], index: usize) -> Result<T, Box<dyn Error>>
where
    T::Err: Error + 'static,
{
    Ok(fields[index].parse()?)
}

#[cfg(target_os = "linux")]
impl PmoveHost for World {
    fn trace(
        &mut self,
        start: Vec3,
        end: Vec3,
        mins: Vec3,
        _maxs: Vec3,
        _pass: i32,
        _mask: i32,
    ) -> (TraceResult, i32) {
        let mut t = TraceResult {
            fraction: 1.0,
            endpos: end,
            ..Default::default()
        };
        let mut entity = ENTITYNUM_NONE;
        if self.floor && start[2] + mins[2] >= 0.0 && end[2] + mins[2] < 0.0 {
            t.fraction = (start[2] + mins[2]) / (start[2] - end[2]);
            for i in 0..3 {
                t.endpos[i] = start[i] + t.fraction * (end[i] - start[i]);
            }
            t.plane.normal = [0.0, 0.0, 1.0];
            entity = ENTITYNUM_WORLD;
        }
        if self.wall && start[0] < 16.0 && end[0] > 16.0 {
            let fraction = (16.0 - start[0]) / (end[0] - start[0]);
            if fraction < t.fraction {
                t.fraction = fraction;
                t.endpos = start;
                t.endpos[0] = 16.0;
                t.plane.normal = [-1.0, 0.0, 0.0];
                entity = ENTITYNUM_WORLD;
            }
        }
        if self.step
            && start[2] + mins[2] < 8.0
            && end[2] + mins[2] < 8.0
            && start[0] < 16.0
            && end[0] > 16.0
        {
            let fraction = (16.0 - start[0]) / (end[0] - start[0]);
            if fraction < t.fraction {
                t.fraction = fraction;
                t.endpos = start;
                t.endpos[0] = 16.0;
                t.plane.normal = [-1.0, 0.0, 0.0];
                entity = ENTITYNUM_WORLD;
            }
        }
        if self.step && start[0] >= 16.0 && start[2] + mins[2] >= 8.0 && end[2] + mins[2] < 8.0 {
            let fraction = (start[2] + mins[2] - 8.0) / (start[2] - end[2]);
            if fraction < t.fraction {
                t.fraction = fraction;
                for i in 0..3 {
                    t.endpos[i] = start[i] + fraction * (end[i] - start[i]);
                }
                t.endpos[2] = 8.0 - mins[2];
                t.plane.normal = [0.0, 0.0, 1.0];
                entity = ENTITYNUM_WORLD;
            }
        }
        (t, entity)
    }
    fn point_contents(&mut self, _point: Vec3, _pass: i32) -> i32 {
        0
    }
}

#[cfg(target_os = "linux")]
#[test]
fn c_reference_and_rust_match_world_trajectories() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../");
    let exe = std::env::temp_dir().join(format!("ioq3-pmove-ref-{}", std::process::id()));
    let compiler = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    let compilation = Command::new(compiler)
        .current_dir(&root)
        .args([
            "-O0",
            "-ffunction-sections",
            "-fdata-sections",
            "-Wl,--gc-sections",
            "-Icode",
            "-Icode/qcommon",
            "-Icode/game",
        ])
        .args([
            "crates/game/tests/pmove_ref.c",
            "code/game/bg_pmove.c",
            "code/game/bg_slidemove.c",
            "code/qcommon/q_math.c",
            "-lm",
            "-o",
        ])
        .arg(&exe)
        .output()
        .unwrap_or_else(|error| panic!("C reference compilation failed: {error}"));
    assert!(
        compilation.status.success(),
        "C reference compilation failed:\n{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("C reference execution failed: {error}"));
    let _ = std::fs::remove_file(&exe);
    assert!(output.status.success());
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostics.contains("floor_hits=") && !diagnostics.contains("floor_hits=0"),
        "floor fixture was not exercised: {diagnostics}"
    );
    assert!(
        diagnostics.contains("wall_hits=") && !diagnostics.contains("wall_hits=0"),
        "wall fixture was not exercised: {diagnostics}"
    );
    assert!(
        diagnostics.contains("step_hits=") && !diagnostics.contains("step_hits=0"),
        "step fixture was not exercised: {diagnostics}"
    );
    let reference = String::from_utf8(output.stdout)
        .unwrap_or_else(|error| panic!("C reference output was not UTF-8: {error}"));
    let rows: Vec<_> = reference
        .lines()
        .map(ReferenceRow::parse)
        .collect::<Result<_, _>>()
        .unwrap_or_else(|error| panic!("invalid C reference row: {error}"));
    assert_eq!(rows.len(), 720, "unexpected C reference output row count");
    compare_trajectories(&rows);
}

#[cfg(target_os = "linux")]
fn compare_trajectories(rows: &[ReferenceRow]) {
    let mut row = 0;
    let mut step_raised = false;
    let mut step_event = false;
    let mut jump_seen = false;
    for mode in 0..9 {
        let mut ps = PlayerState {
            pm_type: if mode == 4 { PM_NOCLIP } else { PM_NORMAL },
            gravity: 800,
            speed: 320,
            ground_entity_num: ENTITYNUM_NONE,
            origin: [0.0, 0.0, if mode == 7 || mode == 8 { 24.0 } else { 64.0 }],
            viewheight: 26,
            ..Default::default()
        };
        ps.stats[STAT_HEALTH] = 100;
        if mode == 7 || mode == 8 {
            ps.ground_entity_num = ENTITYNUM_WORLD;
        }
        for f in 1..=80 {
            let cmd = ioq3_qcommon::msg::UserCmd {
                server_time: f * 8,
                forward_move: if mode == 0 || mode == 1 || mode == 5 || mode == 6 || mode == 7 {
                    127
                } else if mode == 3 {
                    90
                } else {
                    0
                },
                right_move: if mode == 2 { 80 } else { 0 },
                up_move: if mode == 1 && f < 35 {
                    20
                } else if mode == 2 && f < 30 {
                    -20
                } else if mode == 4 {
                    40
                } else if mode == 8 && f < 20 {
                    20
                } else {
                    0
                },
                ..Default::default()
            };
            let mut pm = Pmove {
                ps,
                cmd,
                tracemask: MASK_PLAYERSOLID,
                pmove_fixed: 1,
                pmove_msec: 8,
                ..Default::default()
            };
            pmove(
                &mut pm,
                &mut World {
                    floor: mode >= 5,
                    wall: mode == 6,
                    step: mode == 7,
                },
            );
            ps = pm.ps;
            let expected = &rows[row];
            row += 1;
            assert_eq!(expected.mode, mode, "reference mode at frame {f}");
            assert_eq!(expected.frame, f, "reference frame in mode {mode}");
            assert_eq!(ps.origin, expected.origin, "origin mode {mode}, frame {f}");
            assert_eq!(
                ps.velocity, expected.velocity,
                "velocity mode {mode}, frame {f}"
            );
            assert_eq!(ps.pm_flags, expected.flags, "flags mode {mode}, frame {f}");
            assert_eq!(
                ps.ground_entity_num, expected.ground,
                "ground mode {mode}, frame {f}"
            );
            assert_eq!(
                ps.event_sequence, expected.event_sequence,
                "event sequence mode {mode}, frame {f}"
            );
            assert_eq!(ps.events, expected.events, "events mode {mode}, frame {f}");
            assert_eq!(
                ps.event_parms, expected.event_parms,
                "event parms mode {mode}, frame {f}"
            );
            step_raised |= mode == 7 && ps.origin[2] >= 32.0;
            step_event |= mode == 7
                && ps
                    .events
                    .iter()
                    .any(|e| (EV_STEP_4..=EV_STEP_16).contains(e));
            jump_seen |= mode == 8 && ps.velocity[2] > 0.0;
        }
    }
    assert!(
        step_raised,
        "step scenario never landed at least 8 units above floor"
    );
    assert!(step_event, "step scenario never emitted a step event");
    assert!(
        jump_seen,
        "grounded jump scenario never gained upward velocity"
    );
}
