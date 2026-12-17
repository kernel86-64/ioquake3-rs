//! Port of `entityState_t` delta compression from `code/qcommon/msg.c`.
//!
//! The struct layout mirrors C `entityState_t` (52 32-bit words) so the C
//! reference wrapper can copy test words directly; accessors below are safe Rust.

use crate::msg::Msg;

/// `GENTITYNUM_BITS`.
pub const GENTITYNUM_BITS: i32 = 10;
/// `MAX_GENTITIES`.
pub const MAX_GENTITIES: i32 = 1 << GENTITYNUM_BITS;
/// `ENTITYNUM_NONE`.
pub const ENTITYNUM_NONE: i32 = MAX_GENTITIES - 1;
/// `FLOAT_INT_BITS`.
pub const FLOAT_INT_BITS: i32 = 13;
/// `FLOAT_INT_BIAS`.
pub const FLOAT_INT_BIAS: i32 = 1 << 12;
/// `MAX_POWERUPS`.
pub const MAX_POWERUPS: i32 = 16;

/// `trajectory_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Trajectory {
    pub tr_type: i32,
    pub tr_time: i32,
    pub tr_duration: i32,
    pub tr_base: [f32; 3],
    pub tr_delta: [f32; 3],
}

/// `entityState_t` (all fields are 32-bit; layout matches C).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityState {
    pub number: i32,
    pub e_type: i32,
    pub e_flags: i32,
    pub pos: Trajectory,
    pub apos: Trajectory,
    pub time: i32,
    pub time2: i32,
    pub origin: [f32; 3],
    pub origin2: [f32; 3],
    pub angles: [f32; 3],
    pub angles2: [f32; 3],
    pub other_entity_num: i32,
    pub other_entity_num2: i32,
    pub ground_entity_num: i32,
    pub constant_light: i32,
    pub loop_sound: i32,
    pub modelindex: i32,
    pub modelindex2: i32,
    pub client_num: i32,
    pub frame: i32,
    pub solid: i32,
    pub event: i32,
    pub event_parm: i32,
    pub powerups: i32,
    pub weapon: i32,
    pub legs_anim: i32,
    pub torso_anim: i32,
    pub generic1: i32,
}

/// One `entityStateFields` entry (`name`, bit width, zero = float).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetField {
    pub name: &'static str,
    pub bits: i32,
}

const ENTITY_FIELDS: [NetField; 51] = [
    NetField {
        name: "pos.trTime",
        bits: 32,
    },
    NetField {
        name: "pos.trBase[0]",
        bits: 0,
    },
    NetField {
        name: "pos.trBase[1]",
        bits: 0,
    },
    NetField {
        name: "pos.trDelta[0]",
        bits: 0,
    },
    NetField {
        name: "pos.trDelta[1]",
        bits: 0,
    },
    NetField {
        name: "pos.trBase[2]",
        bits: 0,
    },
    NetField {
        name: "apos.trBase[1]",
        bits: 0,
    },
    NetField {
        name: "pos.trDelta[2]",
        bits: 0,
    },
    NetField {
        name: "apos.trBase[0]",
        bits: 0,
    },
    NetField {
        name: "event",
        bits: 10,
    },
    NetField {
        name: "angles2[1]",
        bits: 0,
    },
    NetField {
        name: "eType",
        bits: 8,
    },
    NetField {
        name: "torsoAnim",
        bits: 8,
    },
    NetField {
        name: "eventParm",
        bits: 8,
    },
    NetField {
        name: "legsAnim",
        bits: 8,
    },
    NetField {
        name: "groundEntityNum",
        bits: GENTITYNUM_BITS,
    },
    NetField {
        name: "pos.trType",
        bits: 8,
    },
    NetField {
        name: "eFlags",
        bits: 19,
    },
    NetField {
        name: "otherEntityNum",
        bits: GENTITYNUM_BITS,
    },
    NetField {
        name: "weapon",
        bits: 8,
    },
    NetField {
        name: "clientNum",
        bits: 8,
    },
    NetField {
        name: "angles[1]",
        bits: 0,
    },
    NetField {
        name: "pos.trDuration",
        bits: 32,
    },
    NetField {
        name: "apos.trType",
        bits: 8,
    },
    NetField {
        name: "origin[0]",
        bits: 0,
    },
    NetField {
        name: "origin[1]",
        bits: 0,
    },
    NetField {
        name: "origin[2]",
        bits: 0,
    },
    NetField {
        name: "solid",
        bits: 24,
    },
    NetField {
        name: "powerups",
        bits: MAX_POWERUPS,
    },
    NetField {
        name: "modelindex",
        bits: 8,
    },
    NetField {
        name: "otherEntityNum2",
        bits: GENTITYNUM_BITS,
    },
    NetField {
        name: "loopSound",
        bits: 8,
    },
    NetField {
        name: "generic1",
        bits: 8,
    },
    NetField {
        name: "origin2[2]",
        bits: 0,
    },
    NetField {
        name: "origin2[0]",
        bits: 0,
    },
    NetField {
        name: "origin2[1]",
        bits: 0,
    },
    NetField {
        name: "modelindex2",
        bits: 8,
    },
    NetField {
        name: "angles[0]",
        bits: 0,
    },
    NetField {
        name: "time",
        bits: 32,
    },
    NetField {
        name: "apos.trTime",
        bits: 32,
    },
    NetField {
        name: "apos.trDuration",
        bits: 32,
    },
    NetField {
        name: "apos.trBase[2]",
        bits: 0,
    },
    NetField {
        name: "apos.trDelta[0]",
        bits: 0,
    },
    NetField {
        name: "apos.trDelta[1]",
        bits: 0,
    },
    NetField {
        name: "apos.trDelta[2]",
        bits: 0,
    },
    NetField {
        name: "time2",
        bits: 32,
    },
    NetField {
        name: "angles[2]",
        bits: 0,
    },
    NetField {
        name: "angles2[0]",
        bits: 0,
    },
    NetField {
        name: "angles2[2]",
        bits: 0,
    },
    NetField {
        name: "constantLight",
        bits: 32,
    },
    NetField {
        name: "frame",
        bits: 16,
    },
];

impl EntityState {
    /// Number of `entityStateFields` entries.
    pub const NUM_FIELDS: usize = ENTITY_FIELDS.len();

    /// Field metadata table (same order as C `entityStateFields`).
    #[must_use]
    pub const fn fields() -> &'static [NetField] {
        &ENTITY_FIELDS
    }

    /// Raw 52-word memory image matching C `entityState_t`.
    #[must_use]
    pub fn to_words(&self) -> [i32; 52] {
        let mut w = [0_i32; 52];

        w[0] = self.number;
        w[1] = self.e_type;
        w[2] = self.e_flags;
        w[3] = self.pos.tr_type;
        w[4] = self.pos.tr_time;
        w[5] = self.pos.tr_duration;
        w[6] = f32_bits(self.pos.tr_base[0]);
        w[7] = f32_bits(self.pos.tr_base[1]);
        w[8] = f32_bits(self.pos.tr_base[2]);
        w[9] = f32_bits(self.pos.tr_delta[0]);
        w[10] = f32_bits(self.pos.tr_delta[1]);
        w[11] = f32_bits(self.pos.tr_delta[2]);
        w[12] = self.apos.tr_type;
        w[13] = self.apos.tr_time;
        w[14] = self.apos.tr_duration;
        w[15] = f32_bits(self.apos.tr_base[0]);
        w[16] = f32_bits(self.apos.tr_base[1]);
        w[17] = f32_bits(self.apos.tr_base[2]);
        w[18] = f32_bits(self.apos.tr_delta[0]);
        w[19] = f32_bits(self.apos.tr_delta[1]);
        w[20] = f32_bits(self.apos.tr_delta[2]);
        w[21] = self.time;
        w[22] = self.time2;
        w[23] = f32_bits(self.origin[0]);
        w[24] = f32_bits(self.origin[1]);
        w[25] = f32_bits(self.origin[2]);
        w[26] = f32_bits(self.origin2[0]);
        w[27] = f32_bits(self.origin2[1]);
        w[28] = f32_bits(self.origin2[2]);
        w[29] = f32_bits(self.angles[0]);
        w[30] = f32_bits(self.angles[1]);
        w[31] = f32_bits(self.angles[2]);
        w[32] = f32_bits(self.angles2[0]);
        w[33] = f32_bits(self.angles2[1]);
        w[34] = f32_bits(self.angles2[2]);
        w[35] = self.other_entity_num;
        w[36] = self.other_entity_num2;
        w[37] = self.ground_entity_num;
        w[38] = self.constant_light;
        w[39] = self.loop_sound;
        w[40] = self.modelindex;
        w[41] = self.modelindex2;
        w[42] = self.client_num;
        w[43] = self.frame;
        w[44] = self.solid;
        w[45] = self.event;
        w[46] = self.event_parm;
        w[47] = self.powerups;
        w[48] = self.weapon;
        w[49] = self.legs_anim;
        w[50] = self.torso_anim;
        w[51] = self.generic1;
        w
    }

    /// Build from a raw C-layout word image.
    #[must_use]
    #[expect(
        clippy::field_reassign_with_default,
        reason = "deserializes a 52-word C memory image field by field"
    )]
    pub fn from_words(w: &[i32; 52]) -> Self {
        let mut s = Self::default();

        s.number = w[0];
        s.e_type = w[1];
        s.e_flags = w[2];
        s.pos.tr_type = w[3];
        s.pos.tr_time = w[4];
        s.pos.tr_duration = w[5];
        s.pos.tr_base[0] = bits_f32(w[6]);
        s.pos.tr_base[1] = bits_f32(w[7]);
        s.pos.tr_base[2] = bits_f32(w[8]);
        s.pos.tr_delta[0] = bits_f32(w[9]);
        s.pos.tr_delta[1] = bits_f32(w[10]);
        s.pos.tr_delta[2] = bits_f32(w[11]);
        s.apos.tr_type = w[12];
        s.apos.tr_time = w[13];
        s.apos.tr_duration = w[14];
        s.apos.tr_base[0] = bits_f32(w[15]);
        s.apos.tr_base[1] = bits_f32(w[16]);
        s.apos.tr_base[2] = bits_f32(w[17]);
        s.apos.tr_delta[0] = bits_f32(w[18]);
        s.apos.tr_delta[1] = bits_f32(w[19]);
        s.apos.tr_delta[2] = bits_f32(w[20]);
        s.time = w[21];
        s.time2 = w[22];
        s.origin[0] = bits_f32(w[23]);
        s.origin[1] = bits_f32(w[24]);
        s.origin[2] = bits_f32(w[25]);
        s.origin2[0] = bits_f32(w[26]);
        s.origin2[1] = bits_f32(w[27]);
        s.origin2[2] = bits_f32(w[28]);
        s.angles[0] = bits_f32(w[29]);
        s.angles[1] = bits_f32(w[30]);
        s.angles[2] = bits_f32(w[31]);
        s.angles2[0] = bits_f32(w[32]);
        s.angles2[1] = bits_f32(w[33]);
        s.angles2[2] = bits_f32(w[34]);
        s.other_entity_num = w[35];
        s.other_entity_num2 = w[36];
        s.ground_entity_num = w[37];
        s.constant_light = w[38];
        s.loop_sound = w[39];
        s.modelindex = w[40];
        s.modelindex2 = w[41];
        s.client_num = w[42];
        s.frame = w[43];
        s.solid = w[44];
        s.event = w[45];
        s.event_parm = w[46];
        s.powerups = w[47];
        s.weapon = w[48];
        s.legs_anim = w[49];
        s.torso_anim = w[50];
        s.generic1 = w[51];
        s
    }
}

fn f32_bits(v: f32) -> i32 {
    i32::from_ne_bytes(v.to_bits().to_ne_bytes())
}

fn bits_f32(v: i32) -> f32 {
    f32::from_ne_bytes(v.to_ne_bytes())
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C MSG_WriteDeltaEntity casts float to int for FLOAT_INT truncation"
)]
fn f32_to_i32_c(x: f32) -> i32 {
    x as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts integer truncation value back to float for comparison/storage"
)]
fn i32_to_f32_c(x: i32) -> f32 {
    x as f32
}

#[must_use]
fn read_field(s: &EntityState, idx: usize) -> i32 {
    match idx {
        0 => s.pos.tr_time,
        1 => f32_bits(s.pos.tr_base[0]),
        2 => f32_bits(s.pos.tr_base[1]),
        3 => f32_bits(s.pos.tr_delta[0]),
        4 => f32_bits(s.pos.tr_delta[1]),
        5 => f32_bits(s.pos.tr_base[2]),
        6 => f32_bits(s.apos.tr_base[1]),
        7 => f32_bits(s.pos.tr_delta[2]),
        8 => f32_bits(s.apos.tr_base[0]),
        9 => s.event,
        10 => f32_bits(s.angles2[1]),
        11 => s.e_type,
        12 => s.torso_anim,
        13 => s.event_parm,
        14 => s.legs_anim,
        15 => s.ground_entity_num,
        16 => s.pos.tr_type,
        17 => s.e_flags,
        18 => s.other_entity_num,
        19 => s.weapon,
        20 => s.client_num,
        21 => f32_bits(s.angles[1]),
        22 => s.pos.tr_duration,
        23 => s.apos.tr_type,
        24 => f32_bits(s.origin[0]),
        25 => f32_bits(s.origin[1]),
        26 => f32_bits(s.origin[2]),
        27 => s.solid,
        28 => s.powerups,
        29 => s.modelindex,
        30 => s.other_entity_num2,
        31 => s.loop_sound,
        32 => s.generic1,
        33 => f32_bits(s.origin2[2]),
        34 => f32_bits(s.origin2[0]),
        35 => f32_bits(s.origin2[1]),
        36 => s.modelindex2,
        37 => f32_bits(s.angles[0]),
        38 => s.time,
        39 => s.apos.tr_time,
        40 => s.apos.tr_duration,
        41 => f32_bits(s.apos.tr_base[2]),
        42 => f32_bits(s.apos.tr_delta[0]),
        43 => f32_bits(s.apos.tr_delta[1]),
        44 => f32_bits(s.apos.tr_delta[2]),
        45 => s.time2,
        46 => f32_bits(s.angles[2]),
        47 => f32_bits(s.angles2[0]),
        48 => f32_bits(s.angles2[2]),
        49 => s.constant_light,
        50 => s.frame,
        _ => 0,
    }
}

fn write_field(s: &mut EntityState, idx: usize, value: i32) {
    match idx {
        0 => s.pos.tr_time = value,
        1 => s.pos.tr_base[0] = bits_f32(value),
        2 => s.pos.tr_base[1] = bits_f32(value),
        3 => s.pos.tr_delta[0] = bits_f32(value),
        4 => s.pos.tr_delta[1] = bits_f32(value),
        5 => s.pos.tr_base[2] = bits_f32(value),
        6 => s.apos.tr_base[1] = bits_f32(value),
        7 => s.pos.tr_delta[2] = bits_f32(value),
        8 => s.apos.tr_base[0] = bits_f32(value),
        9 => s.event = value,
        10 => s.angles2[1] = bits_f32(value),
        11 => s.e_type = value,
        12 => s.torso_anim = value,
        13 => s.event_parm = value,
        14 => s.legs_anim = value,
        15 => s.ground_entity_num = value,
        16 => s.pos.tr_type = value,
        17 => s.e_flags = value,
        18 => s.other_entity_num = value,
        19 => s.weapon = value,
        20 => s.client_num = value,
        21 => s.angles[1] = bits_f32(value),
        22 => s.pos.tr_duration = value,
        23 => s.apos.tr_type = value,
        24 => s.origin[0] = bits_f32(value),
        25 => s.origin[1] = bits_f32(value),
        26 => s.origin[2] = bits_f32(value),
        27 => s.solid = value,
        28 => s.powerups = value,
        29 => s.modelindex = value,
        30 => s.other_entity_num2 = value,
        31 => s.loop_sound = value,
        32 => s.generic1 = value,
        33 => s.origin2[2] = bits_f32(value),
        34 => s.origin2[0] = bits_f32(value),
        35 => s.origin2[1] = bits_f32(value),
        36 => s.modelindex2 = value,
        37 => s.angles[0] = bits_f32(value),
        38 => s.time = value,
        39 => s.apos.tr_time = value,
        40 => s.apos.tr_duration = value,
        41 => s.apos.tr_base[2] = bits_f32(value),
        42 => s.apos.tr_delta[0] = bits_f32(value),
        43 => s.apos.tr_delta[1] = bits_f32(value),
        44 => s.apos.tr_delta[2] = bits_f32(value),
        45 => s.time2 = value,
        46 => s.angles[2] = bits_f32(value),
        47 => s.angles2[0] = bits_f32(value),
        48 => s.angles2[2] = bits_f32(value),
        49 => s.constant_light = value,
        50 => s.frame = value,
        _ => {}
    }
}

impl Msg {
    /// `MSG_WriteDeltaEntity` (writes entity number, remove bit, delta bit and fields).
    #[expect(
        clippy::fn_params_excessive_bools,
        clippy::float_cmp,
        reason = "mirrors C force flag and exact float equality in MSG_WriteDeltaEntity"
    )]
    pub fn write_delta_entity(
        &mut self,
        from: &EntityState,
        to: Option<&EntityState>,
        force: bool,
    ) {
        let len = ENTITY_FIELDS.len();
        let Some(to) = to else {
            let _ = self.write_bits(from.number, GENTITYNUM_BITS);
            let _ = self.write_bits(1, 1);
            return;
        };
        if !(0..MAX_GENTITIES).contains(&to.number) {
            return;
        }
        let mut lc = 0_usize;
        for i in 0..len {
            if read_field(from, i) != read_field(to, i) {
                lc = i + 1;
            }
        }
        if lc == 0 {
            if !force {
                return;
            }
            let _ = self.write_bits(to.number, GENTITYNUM_BITS);
            let _ = self.write_bits(0, 1);
            let _ = self.write_bits(0, 1);
            return;
        }
        let _ = self.write_bits(to.number, GENTITYNUM_BITS);
        let _ = self.write_bits(0, 1);
        let _ = self.write_bits(1, 1);
        self.write_byte(i32::try_from(lc).unwrap_or(0));
        for (i, field) in ENTITY_FIELDS.iter().enumerate().take(lc) {
            let from_raw = read_field(from, i);
            let to_raw = read_field(to, i);
            if from_raw == to_raw {
                let _ = self.write_bits(0, 1);
                continue;
            }
            let _ = self.write_bits(1, 1);
            if field.bits == 0 {
                let full_float = bits_f32(to_raw);
                let trunc = f32_to_i32_c(full_float);
                if full_float == 0.0_f32 {
                    let _ = self.write_bits(0, 1);
                } else {
                    let _ = self.write_bits(1, 1);
                    let biased = trunc.saturating_add(FLOAT_INT_BIAS);
                    if i32_to_f32_c(trunc) == full_float
                        && (0..(1 << FLOAT_INT_BITS)).contains(&biased)
                    {
                        let _ = self.write_bits(0, 1);
                        let _ = self.write_bits(biased, FLOAT_INT_BITS);
                    } else {
                        let _ = self.write_bits(1, 1);
                        let _ = self.write_bits(to_raw, 32);
                    }
                }
            } else if to_raw == 0 {
                let _ = self.write_bits(0, 1);
            } else {
                let _ = self.write_bits(1, 1);
                let _ = self.write_bits(to_raw, field.bits);
            }
        }
    }

    /// `MSG_ReadDeltaEntity`; returns the updated entity state.
    pub fn read_delta_entity(&mut self, from: &EntityState, number: i32) -> EntityState {
        if !(0..MAX_GENTITIES).contains(&number) {
            return EntityState::default();
        }
        if self.read_bits(1).unwrap_or(0) == 1 {
            return EntityState {
                number: ENTITYNUM_NONE,
                ..EntityState::default()
            };
        }
        if self.read_bits(1).unwrap_or(0) == 0 {
            let mut to = *from;
            to.number = number;
            return to;
        }
        let len = ENTITY_FIELDS.len();
        let lc = self.read_byte();
        let lc = usize::try_from(lc).unwrap_or(0).min(len);
        let mut to = EntityState {
            number,
            ..EntityState::default()
        };
        for (i, field) in ENTITY_FIELDS.iter().enumerate().take(lc) {
            if self.read_bits(1).unwrap_or(0) == 0 {
                write_field(&mut to, i, read_field(from, i));
                continue;
            }
            let raw = if field.bits == 0 {
                if self.read_bits(1).unwrap_or(0) == 0 {
                    0
                } else {
                    let is_int = self.read_bits(1).unwrap_or(0);
                    if is_int == 0 {
                        let trunc = self.read_bits(FLOAT_INT_BITS).unwrap_or(0) - FLOAT_INT_BIAS;
                        f32_bits(i32_to_f32_c(trunc))
                    } else {
                        self.read_bits(32).unwrap_or(0)
                    }
                }
            } else {
                let present = self.read_bits(1).unwrap_or(0);
                if present == 0 {
                    0
                } else {
                    self.read_bits(field.bits).unwrap_or(0)
                }
            };
            write_field(&mut to, i, raw);
        }
        for i in lc..len {
            write_field(&mut to, i, read_field(from, i));
        }
        to
    }
}
