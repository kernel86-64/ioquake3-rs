//! Mover entity logic ported from `code/game/g_mover.c`.

use ioq3_qcommon::q_math::{dot_product, vector_length, vector_ma};

use crate::bg_misc::{
    TR_LINEAR, TR_LINEAR_STOP, TR_SINE, TR_STATIONARY, bg_evaluate_trajectory, eval,
};
use crate::bg_public::ET_MOVER;
use crate::g_spawn::{SpawnVars, spawn_float, spawn_int, spawn_vector};
use crate::g_utils::{GEntity, set_movedir};

/// Binary mover state (`moverState_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MoverState {
    /// At rest in position 1.
    #[default]
    Pos1,
    /// Activated in position 2.
    Pos2,
    /// Moving from position 1 to position 2.
    OneToTwo,
    /// Moving from position 2 to position 1.
    TwoToOne,
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts mover duration (ms) from int to float"
)]
fn int_to_float(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C truncates mover duration/time calculations to int"
)]
fn float_to_int(value: f32) -> i32 {
    value as i32
}

fn vec_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn vec_scale(v: [f32; 3], scale: f32) -> [f32; 3] {
    [v[0] * scale, v[1] * scale, v[2] * scale]
}

fn clamp_u8_color(v: f32) -> i32 {
    let scaled = float_to_int(v * 255.0);
    scaled.clamp(0, 255)
}

fn apply_constant_light(ent: &mut GEntity, vars: &SpawnVars) {
    let (light, has_light) = spawn_float(vars, "light", "100");
    let (color, has_color) = spawn_vector(vars, "color", "1 1 1");
    if has_light || has_color {
        let r = clamp_u8_color(color[0]);
        let g = clamp_u8_color(color[1]);
        let b = clamp_u8_color(color[2]);
        let intensity = float_to_int(light / 4.0).clamp(0, 255);
        ent.s.constant_light = r | (g << 8) | (b << 16) | (intensity << 24);
    }
}

fn init_mover(ent: &mut GEntity, vars: Option<&SpawnVars>) {
    if let Some(spawn_vars) = vars {
        apply_constant_light(ent, spawn_vars);
    }

    ent.mover_state = MoverState::Pos1;
    ent.s.e_type = ET_MOVER;
    ent.current_origin = ent.pos1;

    ent.s.pos.tr_type = TR_STATIONARY;
    ent.s.pos.tr_base = ent.pos1;

    let move_vec = vec_sub(ent.pos2, ent.pos1);
    let distance = vector_length(&move_vec);
    if ent.speed == 0.0 {
        ent.speed = 100.0;
    }
    ent.s.pos.tr_delta = vec_scale(move_vec, ent.speed);
    let duration = float_to_int(distance * 1000.0 / ent.speed);
    ent.s.pos.tr_duration = if duration <= 0 { 1 } else { duration };
}

/// `SetMoverState`: transitions a binary mover between `Pos1`, `Pos2`,
/// `OneToTwo`, and `TwoToOne`, updating its `Trajectory` and `current_origin`.
pub fn set_mover_state(ent: &mut GEntity, state: MoverState, time: i32) {
    ent.mover_state = state;
    ent.s.pos.tr_time = time;

    match state {
        MoverState::Pos1 => {
            ent.s.pos.tr_base = ent.pos1;
            ent.s.pos.tr_type = TR_STATIONARY;
        }
        MoverState::Pos2 => {
            ent.s.pos.tr_base = ent.pos2;
            ent.s.pos.tr_type = TR_STATIONARY;
        }
        MoverState::OneToTwo => {
            ent.s.pos.tr_base = ent.pos1;
            let delta = vec_sub(ent.pos2, ent.pos1);
            let f = if ent.s.pos.tr_duration != 0 {
                1000.0 / int_to_float(ent.s.pos.tr_duration)
            } else {
                0.0
            };
            ent.s.pos.tr_delta = vec_scale(delta, f);
            ent.s.pos.tr_type = TR_LINEAR_STOP;
        }
        MoverState::TwoToOne => {
            ent.s.pos.tr_base = ent.pos2;
            let delta = vec_sub(ent.pos1, ent.pos2);
            let f = if ent.s.pos.tr_duration != 0 {
                1000.0 / int_to_float(ent.s.pos.tr_duration)
            } else {
                0.0
            };
            ent.s.pos.tr_delta = vec_scale(delta, f);
            ent.s.pos.tr_type = TR_LINEAR_STOP;
        }
    }

    ent.current_origin = eval(&ent.s.pos, time);
}

/// `SP_func_door` core initialization.
pub fn init_func_door(ent: &mut GEntity, vars: &SpawnVars) {
    if ent.speed == 0.0 {
        ent.speed = 400.0;
    }
    if ent.wait == 0.0 {
        ent.wait = 2.0;
    }
    ent.wait *= 1000.0;

    let (lip, _) = spawn_float(vars, "lip", "8");
    let (damage, _) = spawn_int(vars, "dmg", "2");
    ent.damage = damage;

    ent.pos1 = ent.origin;

    ent.movedir = set_movedir(&mut ent.angles);
    ent.s.angles = ent.angles;

    let abs_movedir = [
        ent.movedir[0].abs(),
        ent.movedir[1].abs(),
        ent.movedir[2].abs(),
    ];
    let size = vec_sub(ent.maxs, ent.mins);
    let distance = dot_product(&abs_movedir, &size) - lip;
    ent.pos2 = vector_ma(&ent.pos1, distance, &ent.movedir);

    // START_OPEN reverses pos1 and pos2.
    if ent.spawnflags & 1 != 0 {
        let temp = ent.pos2;
        ent.pos2 = ent.origin;
        ent.pos1 = temp;
    }

    let (health, _) = spawn_int(vars, "health", "0");
    if health != 0 {
        ent.takedamage = true;
    }

    init_mover(ent, Some(vars));
}

/// `SP_func_plat` core initialization.
pub fn init_func_plat(ent: &mut GEntity, vars: &SpawnVars) {
    ent.angles = [0.0; 3];
    ent.s.angles = [0.0; 3];

    let (speed, _) = spawn_float(vars, "speed", "200");
    ent.speed = speed;
    let (damage, _) = spawn_int(vars, "dmg", "2");
    ent.damage = damage;
    ent.wait = 1000.0;
    let (lip, _) = spawn_float(vars, "lip", "8");

    let (parsed_height, has_height) = spawn_float(vars, "height", "0");
    let height = if has_height {
        parsed_height
    } else {
        (ent.maxs[2] - ent.mins[2]) - lip
    };

    ent.pos2 = ent.origin;
    ent.pos1 = ent.pos2;
    ent.pos1[2] -= height;

    init_mover(ent, Some(vars));
}

/// `SP_func_bobbing` core initialization.
pub fn init_func_bobbing(ent: &mut GEntity, vars: &SpawnVars) {
    let (speed, _) = spawn_float(vars, "speed", "4");
    ent.speed = speed;
    let (height, _) = spawn_float(vars, "height", "32");
    let (damage, _) = spawn_int(vars, "dmg", "2");
    ent.damage = damage;
    let (phase, _) = spawn_float(vars, "phase", "0");

    init_mover(ent, Some(vars));

    ent.s.pos.tr_base = ent.origin;
    ent.current_origin = ent.origin;

    ent.s.pos.tr_duration = float_to_int(ent.speed * 1000.0);
    ent.s.pos.tr_time = float_to_int(int_to_float(ent.s.pos.tr_duration) * phase);
    ent.s.pos.tr_type = TR_SINE;
    ent.s.pos.tr_delta = [0.0; 3];

    if ent.spawnflags & 1 != 0 {
        ent.s.pos.tr_delta[0] = height;
    } else if ent.spawnflags & 2 != 0 {
        ent.s.pos.tr_delta[1] = height;
    } else {
        ent.s.pos.tr_delta[2] = height;
    }
}

/// `SP_func_rotating` core initialization.
pub fn init_func_rotating(ent: &mut GEntity) {
    if ent.speed == 0.0 {
        ent.speed = 100.0;
    }

    ent.s.apos.tr_type = TR_LINEAR;
    ent.s.apos.tr_delta = [0.0; 3];
    if ent.spawnflags & 4 != 0 {
        ent.s.apos.tr_delta[2] = ent.speed;
    } else if ent.spawnflags & 8 != 0 {
        ent.s.apos.tr_delta[0] = ent.speed;
    } else {
        ent.s.apos.tr_delta[1] = ent.speed;
    }

    if ent.damage == 0 {
        ent.damage = 2;
    }

    init_mover(ent, None);

    ent.s.pos.tr_base = ent.origin;
    ent.current_origin = ent.origin;
    ent.current_angles = ent.s.apos.tr_base;
}

/// Advances a mover entity for `level_time` milliseconds: evaluates linear/sine
/// trajectories via `bg_misc::bg_evaluate_trajectory` and transitions binary
/// mover state on arrival (and return after `wait`).
pub fn run_mover_step(ent: &mut GEntity, level_time: i32) {
    if ent.s.pos.tr_type != TR_STATIONARY
        && let Ok(origin) = bg_evaluate_trajectory(&ent.s.pos, level_time)
    {
        ent.current_origin = origin;
    }

    if ent.s.apos.tr_type != TR_STATIONARY
        && let Ok(angles) = bg_evaluate_trajectory(&ent.s.apos, level_time)
    {
        ent.current_angles = angles;
    }

    if ent.s.pos.tr_type == TR_LINEAR_STOP
        && level_time >= ent.s.pos.tr_time.wrapping_add(ent.s.pos.tr_duration)
    {
        match ent.mover_state {
            MoverState::OneToTwo => {
                set_mover_state(ent, MoverState::Pos2, level_time);
                if ent.wait > 0.0 {
                    ent.nextthink = level_time.wrapping_add(float_to_int(ent.wait));
                }
            }
            MoverState::TwoToOne => {
                set_mover_state(ent, MoverState::Pos1, level_time);
                ent.nextthink = 0;
            }
            MoverState::Pos1 | MoverState::Pos2 => {}
        }
    } else if ent.mover_state == MoverState::Pos2
        && ent.wait > 0.0
        && ent.nextthink > 0
        && level_time >= ent.nextthink
    {
        ent.nextthink = 0;
        set_mover_state(ent, MoverState::TwoToOne, level_time);
    }
}
