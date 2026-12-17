//! Port of `playerState_t` delta compression from `code/qcommon/msg.c`.

use crate::entity_state::{FLOAT_INT_BIAS, FLOAT_INT_BITS, GENTITYNUM_BITS};

/// `MAX_STATS`.
pub const MAX_STATS: usize = 16;
/// `MAX_PERSISTANT`.
pub const MAX_PERSISTANT: usize = 16;
/// `MAX_WEAPONS`.
pub const MAX_WEAPONS: usize = 16;
/// `MAX_POWERUPS`.
pub const MAX_POWERUPS: usize = 16;

/// `playerState_t` (all fields are 32-bit words; C layout mirrored for tests).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerState {
    pub command_time: i32,
    pub pm_type: i32,
    pub bob_cycle: i32,
    pub pm_flags: i32,
    pub pm_time: i32,
    pub origin: [f32; 3],
    pub velocity: [f32; 3],
    pub weapon_time: i32,
    pub gravity: i32,
    pub speed: i32,
    pub delta_angles: [i32; 3],
    pub ground_entity_num: i32,
    pub legs_timer: i32,
    pub legs_anim: i32,
    pub torso_timer: i32,
    pub torso_anim: i32,
    pub movement_dir: i32,
    pub grapple_point: [f32; 3],
    pub e_flags: i32,
    pub event_sequence: i32,
    pub events: [i32; 2],
    pub event_parms: [i32; 2],
    pub external_event: i32,
    pub external_event_parm: i32,
    pub external_event_time: i32,
    pub client_num: i32,
    pub weapon: i32,
    pub weaponstate: i32,
    pub viewangles: [f32; 3],
    pub viewheight: i32,
    pub damage_event: i32,
    pub damage_yaw: i32,
    pub damage_pitch: i32,
    pub damage_count: i32,
    pub stats: [i32; 16],
    pub persistant: [i32; 16],
    pub powerups: [i32; 16],
    pub ammo: [i32; 16],
    pub generic1: i32,
    pub loop_sound: i32,
    pub jumppad_ent: i32,
    pub ping: i32,
    pub pmove_framecount: i32,
    pub jumppad_frame: i32,
    pub entity_event_sequence: i32,
}

/// One `playerStateFields` entry (`name`, bit width, zero = float).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PsField {
    pub name: &'static str,
    pub bits: i32,
}

const PLAYER_STATE_FIELDS: [PsField; 48] = [
    PsField {
        name: "commandTime",
        bits: 32,
    },
    PsField {
        name: "origin[0]",
        bits: 0,
    },
    PsField {
        name: "origin[1]",
        bits: 0,
    },
    PsField {
        name: "bobCycle",
        bits: 8,
    },
    PsField {
        name: "velocity[0]",
        bits: 0,
    },
    PsField {
        name: "velocity[1]",
        bits: 0,
    },
    PsField {
        name: "viewangles[1]",
        bits: 0,
    },
    PsField {
        name: "viewangles[0]",
        bits: 0,
    },
    PsField {
        name: "weaponTime",
        bits: -16,
    },
    PsField {
        name: "origin[2]",
        bits: 0,
    },
    PsField {
        name: "velocity[2]",
        bits: 0,
    },
    PsField {
        name: "legsTimer",
        bits: 8,
    },
    PsField {
        name: "pm_time",
        bits: -16,
    },
    PsField {
        name: "eventSequence",
        bits: 16,
    },
    PsField {
        name: "torsoAnim",
        bits: 8,
    },
    PsField {
        name: "movementDir",
        bits: 4,
    },
    PsField {
        name: "events[0]",
        bits: 8,
    },
    PsField {
        name: "legsAnim",
        bits: 8,
    },
    PsField {
        name: "events[1]",
        bits: 8,
    },
    PsField {
        name: "pm_flags",
        bits: 16,
    },
    PsField {
        name: "groundEntityNum",
        bits: GENTITYNUM_BITS,
    },
    PsField {
        name: "weaponstate",
        bits: 4,
    },
    PsField {
        name: "eFlags",
        bits: 16,
    },
    PsField {
        name: "externalEvent",
        bits: 10,
    },
    PsField {
        name: "gravity",
        bits: 16,
    },
    PsField {
        name: "speed",
        bits: 16,
    },
    PsField {
        name: "delta_angles[1]",
        bits: 16,
    },
    PsField {
        name: "externalEventParm",
        bits: 8,
    },
    PsField {
        name: "viewheight",
        bits: -8,
    },
    PsField {
        name: "damageEvent",
        bits: 8,
    },
    PsField {
        name: "damageYaw",
        bits: 8,
    },
    PsField {
        name: "damagePitch",
        bits: 8,
    },
    PsField {
        name: "damageCount",
        bits: 8,
    },
    PsField {
        name: "generic1",
        bits: 8,
    },
    PsField {
        name: "pm_type",
        bits: 8,
    },
    PsField {
        name: "delta_angles[0]",
        bits: 16,
    },
    PsField {
        name: "delta_angles[2]",
        bits: 16,
    },
    PsField {
        name: "torsoTimer",
        bits: 12,
    },
    PsField {
        name: "eventParms[0]",
        bits: 8,
    },
    PsField {
        name: "eventParms[1]",
        bits: 8,
    },
    PsField {
        name: "clientNum",
        bits: 8,
    },
    PsField {
        name: "weapon",
        bits: 5,
    },
    PsField {
        name: "viewangles[2]",
        bits: 0,
    },
    PsField {
        name: "grapplePoint[0]",
        bits: 0,
    },
    PsField {
        name: "grapplePoint[1]",
        bits: 0,
    },
    PsField {
        name: "grapplePoint[2]",
        bits: 0,
    },
    PsField {
        name: "jumppad_ent",
        bits: GENTITYNUM_BITS,
    },
    PsField {
        name: "loopSound",
        bits: 16,
    },
];

impl PlayerState {
    /// Number of `playerStateFields` entries.
    pub const NUM_FIELDS: usize = PLAYER_STATE_FIELDS.len();

    /// Field metadata table (same order as C `playerStateFields`).
    #[must_use]
    pub const fn fields() -> &'static [PsField] {
        &PLAYER_STATE_FIELDS
    }

    /// Raw 117-word memory image matching C `playerState_t`.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "serializes the full 117-word C playerState_t image"
    )]
    pub fn to_words(&self) -> [i32; 117] {
        let mut w = [0_i32; 117];
        w[0] = self.command_time;
        w[1] = self.pm_type;
        w[2] = self.bob_cycle;
        w[3] = self.pm_flags;
        w[4] = self.pm_time;
        w[5] = f32_bits(self.origin[0]);
        w[6] = f32_bits(self.origin[1]);
        w[7] = f32_bits(self.origin[2]);
        w[8] = f32_bits(self.velocity[0]);
        w[9] = f32_bits(self.velocity[1]);
        w[10] = f32_bits(self.velocity[2]);
        w[11] = self.weapon_time;
        w[12] = self.gravity;
        w[13] = self.speed;
        w[14] = self.delta_angles[0];
        w[15] = self.delta_angles[1];
        w[16] = self.delta_angles[2];
        w[17] = self.ground_entity_num;
        w[18] = self.legs_timer;
        w[19] = self.legs_anim;
        w[20] = self.torso_timer;
        w[21] = self.torso_anim;
        w[22] = self.movement_dir;
        w[23] = f32_bits(self.grapple_point[0]);
        w[24] = f32_bits(self.grapple_point[1]);
        w[25] = f32_bits(self.grapple_point[2]);
        w[26] = self.e_flags;
        w[27] = self.event_sequence;
        w[28] = self.events[0];
        w[29] = self.events[1];
        w[30] = self.event_parms[0];
        w[31] = self.event_parms[1];
        w[32] = self.external_event;
        w[33] = self.external_event_parm;
        w[34] = self.external_event_time;
        w[35] = self.client_num;
        w[36] = self.weapon;
        w[37] = self.weaponstate;
        w[38] = f32_bits(self.viewangles[0]);
        w[39] = f32_bits(self.viewangles[1]);
        w[40] = f32_bits(self.viewangles[2]);
        w[41] = self.viewheight;
        w[42] = self.damage_event;
        w[43] = self.damage_yaw;
        w[44] = self.damage_pitch;
        w[45] = self.damage_count;
        w[46] = self.stats[0];
        w[47] = self.stats[1];
        w[48] = self.stats[2];
        w[49] = self.stats[3];
        w[50] = self.stats[4];
        w[51] = self.stats[5];
        w[52] = self.stats[6];
        w[53] = self.stats[7];
        w[54] = self.stats[8];
        w[55] = self.stats[9];
        w[56] = self.stats[10];
        w[57] = self.stats[11];
        w[58] = self.stats[12];
        w[59] = self.stats[13];
        w[60] = self.stats[14];
        w[61] = self.stats[15];
        w[62] = self.persistant[0];
        w[63] = self.persistant[1];
        w[64] = self.persistant[2];
        w[65] = self.persistant[3];
        w[66] = self.persistant[4];
        w[67] = self.persistant[5];
        w[68] = self.persistant[6];
        w[69] = self.persistant[7];
        w[70] = self.persistant[8];
        w[71] = self.persistant[9];
        w[72] = self.persistant[10];
        w[73] = self.persistant[11];
        w[74] = self.persistant[12];
        w[75] = self.persistant[13];
        w[76] = self.persistant[14];
        w[77] = self.persistant[15];
        w[78] = self.powerups[0];
        w[79] = self.powerups[1];
        w[80] = self.powerups[2];
        w[81] = self.powerups[3];
        w[82] = self.powerups[4];
        w[83] = self.powerups[5];
        w[84] = self.powerups[6];
        w[85] = self.powerups[7];
        w[86] = self.powerups[8];
        w[87] = self.powerups[9];
        w[88] = self.powerups[10];
        w[89] = self.powerups[11];
        w[90] = self.powerups[12];
        w[91] = self.powerups[13];
        w[92] = self.powerups[14];
        w[93] = self.powerups[15];
        w[94] = self.ammo[0];
        w[95] = self.ammo[1];
        w[96] = self.ammo[2];
        w[97] = self.ammo[3];
        w[98] = self.ammo[4];
        w[99] = self.ammo[5];
        w[100] = self.ammo[6];
        w[101] = self.ammo[7];
        w[102] = self.ammo[8];
        w[103] = self.ammo[9];
        w[104] = self.ammo[10];
        w[105] = self.ammo[11];
        w[106] = self.ammo[12];
        w[107] = self.ammo[13];
        w[108] = self.ammo[14];
        w[109] = self.ammo[15];
        w[110] = self.generic1;
        w[111] = self.loop_sound;
        w[112] = self.jumppad_ent;
        w[113] = self.ping;
        w[114] = self.pmove_framecount;
        w[115] = self.jumppad_frame;
        w[116] = self.entity_event_sequence;
        w
    }

    /// Build from a raw C-layout word image.
    #[must_use]
    #[expect(
        clippy::field_reassign_with_default,
        clippy::too_many_lines,
        reason = "deserializes a 117-word C memory image field by field"
    )]
    pub fn from_words(w: &[i32; 117]) -> Self {
        let mut s = Self::default();
        s.command_time = w[0];
        s.pm_type = w[1];
        s.bob_cycle = w[2];
        s.pm_flags = w[3];
        s.pm_time = w[4];
        s.origin[0] = bits_f32(w[5]);
        s.origin[1] = bits_f32(w[6]);
        s.origin[2] = bits_f32(w[7]);
        s.velocity[0] = bits_f32(w[8]);
        s.velocity[1] = bits_f32(w[9]);
        s.velocity[2] = bits_f32(w[10]);
        s.weapon_time = w[11];
        s.gravity = w[12];
        s.speed = w[13];
        s.delta_angles[0] = w[14];
        s.delta_angles[1] = w[15];
        s.delta_angles[2] = w[16];
        s.ground_entity_num = w[17];
        s.legs_timer = w[18];
        s.legs_anim = w[19];
        s.torso_timer = w[20];
        s.torso_anim = w[21];
        s.movement_dir = w[22];
        s.grapple_point[0] = bits_f32(w[23]);
        s.grapple_point[1] = bits_f32(w[24]);
        s.grapple_point[2] = bits_f32(w[25]);
        s.e_flags = w[26];
        s.event_sequence = w[27];
        s.events[0] = w[28];
        s.events[1] = w[29];
        s.event_parms[0] = w[30];
        s.event_parms[1] = w[31];
        s.external_event = w[32];
        s.external_event_parm = w[33];
        s.external_event_time = w[34];
        s.client_num = w[35];
        s.weapon = w[36];
        s.weaponstate = w[37];
        s.viewangles[0] = bits_f32(w[38]);
        s.viewangles[1] = bits_f32(w[39]);
        s.viewangles[2] = bits_f32(w[40]);
        s.viewheight = w[41];
        s.damage_event = w[42];
        s.damage_yaw = w[43];
        s.damage_pitch = w[44];
        s.damage_count = w[45];
        s.stats[0] = w[46];
        s.stats[1] = w[47];
        s.stats[2] = w[48];
        s.stats[3] = w[49];
        s.stats[4] = w[50];
        s.stats[5] = w[51];
        s.stats[6] = w[52];
        s.stats[7] = w[53];
        s.stats[8] = w[54];
        s.stats[9] = w[55];
        s.stats[10] = w[56];
        s.stats[11] = w[57];
        s.stats[12] = w[58];
        s.stats[13] = w[59];
        s.stats[14] = w[60];
        s.stats[15] = w[61];
        s.persistant[0] = w[62];
        s.persistant[1] = w[63];
        s.persistant[2] = w[64];
        s.persistant[3] = w[65];
        s.persistant[4] = w[66];
        s.persistant[5] = w[67];
        s.persistant[6] = w[68];
        s.persistant[7] = w[69];
        s.persistant[8] = w[70];
        s.persistant[9] = w[71];
        s.persistant[10] = w[72];
        s.persistant[11] = w[73];
        s.persistant[12] = w[74];
        s.persistant[13] = w[75];
        s.persistant[14] = w[76];
        s.persistant[15] = w[77];
        s.powerups[0] = w[78];
        s.powerups[1] = w[79];
        s.powerups[2] = w[80];
        s.powerups[3] = w[81];
        s.powerups[4] = w[82];
        s.powerups[5] = w[83];
        s.powerups[6] = w[84];
        s.powerups[7] = w[85];
        s.powerups[8] = w[86];
        s.powerups[9] = w[87];
        s.powerups[10] = w[88];
        s.powerups[11] = w[89];
        s.powerups[12] = w[90];
        s.powerups[13] = w[91];
        s.powerups[14] = w[92];
        s.powerups[15] = w[93];
        s.ammo[0] = w[94];
        s.ammo[1] = w[95];
        s.ammo[2] = w[96];
        s.ammo[3] = w[97];
        s.ammo[4] = w[98];
        s.ammo[5] = w[99];
        s.ammo[6] = w[100];
        s.ammo[7] = w[101];
        s.ammo[8] = w[102];
        s.ammo[9] = w[103];
        s.ammo[10] = w[104];
        s.ammo[11] = w[105];
        s.ammo[12] = w[106];
        s.ammo[13] = w[107];
        s.ammo[14] = w[108];
        s.ammo[15] = w[109];
        s.generic1 = w[110];
        s.loop_sound = w[111];
        s.jumppad_ent = w[112];
        s.ping = w[113];
        s.pmove_framecount = w[114];
        s.jumppad_frame = w[115];
        s.entity_event_sequence = w[116];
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
    reason = "C MSG_WriteDeltaPlayerstate casts float to int for truncation"
)]
fn f32_to_i32_c(x: f32) -> i32 {
    x as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts integer truncation value back to float"
)]
fn i32_to_f32_c(x: i32) -> f32 {
    x as f32
}

#[must_use]
fn read_field(s: &PlayerState, idx: usize) -> i32 {
    match idx {
        0 => s.command_time,
        1 => f32_bits(s.origin[0]),
        2 => f32_bits(s.origin[1]),
        3 => s.bob_cycle,
        4 => f32_bits(s.velocity[0]),
        5 => f32_bits(s.velocity[1]),
        6 => f32_bits(s.viewangles[1]),
        7 => f32_bits(s.viewangles[0]),
        8 => s.weapon_time,
        9 => f32_bits(s.origin[2]),
        10 => f32_bits(s.velocity[2]),
        11 => s.legs_timer,
        12 => s.pm_time,
        13 => s.event_sequence,
        14 => s.torso_anim,
        15 => s.movement_dir,
        16 => s.events[0],
        17 => s.legs_anim,
        18 => s.events[1],
        19 => s.pm_flags,
        20 => s.ground_entity_num,
        21 => s.weaponstate,
        22 => s.e_flags,
        23 => s.external_event,
        24 => s.gravity,
        25 => s.speed,
        26 => s.delta_angles[1],
        27 => s.external_event_parm,
        28 => s.viewheight,
        29 => s.damage_event,
        30 => s.damage_yaw,
        31 => s.damage_pitch,
        32 => s.damage_count,
        33 => s.generic1,
        34 => s.pm_type,
        35 => s.delta_angles[0],
        36 => s.delta_angles[2],
        37 => s.torso_timer,
        38 => s.event_parms[0],
        39 => s.event_parms[1],
        40 => s.client_num,
        41 => s.weapon,
        42 => f32_bits(s.viewangles[2]),
        43 => f32_bits(s.grapple_point[0]),
        44 => f32_bits(s.grapple_point[1]),
        45 => f32_bits(s.grapple_point[2]),
        46 => s.jumppad_ent,
        47 => s.loop_sound,
        _ => 0,
    }
}

fn write_field(s: &mut PlayerState, idx: usize, value: i32) {
    match idx {
        0 => s.command_time = value,
        1 => s.origin[0] = bits_f32(value),
        2 => s.origin[1] = bits_f32(value),
        3 => s.bob_cycle = value,
        4 => s.velocity[0] = bits_f32(value),
        5 => s.velocity[1] = bits_f32(value),
        6 => s.viewangles[1] = bits_f32(value),
        7 => s.viewangles[0] = bits_f32(value),
        8 => s.weapon_time = value,
        9 => s.origin[2] = bits_f32(value),
        10 => s.velocity[2] = bits_f32(value),
        11 => s.legs_timer = value,
        12 => s.pm_time = value,
        13 => s.event_sequence = value,
        14 => s.torso_anim = value,
        15 => s.movement_dir = value,
        16 => s.events[0] = value,
        17 => s.legs_anim = value,
        18 => s.events[1] = value,
        19 => s.pm_flags = value,
        20 => s.ground_entity_num = value,
        21 => s.weaponstate = value,
        22 => s.e_flags = value,
        23 => s.external_event = value,
        24 => s.gravity = value,
        25 => s.speed = value,
        26 => s.delta_angles[1] = value,
        27 => s.external_event_parm = value,
        28 => s.viewheight = value,
        29 => s.damage_event = value,
        30 => s.damage_yaw = value,
        31 => s.damage_pitch = value,
        32 => s.damage_count = value,
        33 => s.generic1 = value,
        34 => s.pm_type = value,
        35 => s.delta_angles[0] = value,
        36 => s.delta_angles[2] = value,
        37 => s.torso_timer = value,
        38 => s.event_parms[0] = value,
        39 => s.event_parms[1] = value,
        40 => s.client_num = value,
        41 => s.weapon = value,
        42 => s.viewangles[2] = bits_f32(value),
        43 => s.grapple_point[0] = bits_f32(value),
        44 => s.grapple_point[1] = bits_f32(value),
        45 => s.grapple_point[2] = bits_f32(value),
        46 => s.jumppad_ent = value,
        47 => s.loop_sound = value,
        _ => {}
    }
}

impl crate::msg::Msg {
    /// `MSG_WriteDeltaPlayerstate`; a `None` `from` is treated as all-zero.
    #[expect(
        clippy::float_cmp,
        clippy::too_many_lines,
        reason = "direct port of MSG_WriteDeltaPlayerstate and exact float equality"
    )]
    pub fn write_delta_playerstate(&mut self, from: Option<&PlayerState>, to: &PlayerState) {
        let zero = PlayerState::default();
        let from = from.unwrap_or(&zero);
        let len = PLAYER_STATE_FIELDS.len();
        let mut lc = 0_usize;
        for i in 0..len {
            if read_field(from, i) != read_field(to, i) {
                lc = i + 1;
            }
        }
        self.write_byte(i32::try_from(lc).unwrap_or(0));
        for (i, field) in PLAYER_STATE_FIELDS.iter().enumerate().take(lc) {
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
                let biased = trunc.saturating_add(FLOAT_INT_BIAS);
                if i32_to_f32_c(trunc) == full_float && (0..(1 << FLOAT_INT_BITS)).contains(&biased)
                {
                    let _ = self.write_bits(0, 1);
                    let _ = self.write_bits(biased, FLOAT_INT_BITS);
                } else {
                    let _ = self.write_bits(1, 1);
                    let _ = self.write_bits(to_raw, 32);
                }
            } else {
                let _ = self.write_bits(to_raw, field.bits);
            }
        }
        let mut statsbits = 0_i32;
        let mut persistantbits = 0_i32;
        let mut ammobits = 0_i32;
        let mut powerupbits = 0_i32;
        for i in 0..MAX_STATS {
            if to.stats[i] != from.stats[i] {
                statsbits |= 1 << i;
            }
            if to.persistant[i] != from.persistant[i] {
                persistantbits |= 1 << i;
            }
            if to.ammo[i] != from.ammo[i] {
                ammobits |= 1 << i;
            }
            if to.powerups[i] != from.powerups[i] {
                powerupbits |= 1 << i;
            }
        }
        if statsbits == 0 && persistantbits == 0 && ammobits == 0 && powerupbits == 0 {
            let _ = self.write_bits(0, 1);
            return;
        }
        let _ = self.write_bits(1, 1);
        if statsbits != 0 {
            let _ = self.write_bits(1, 1);
            let _ = self.write_bits(statsbits, i32::try_from(MAX_STATS).unwrap_or(16));
            for (i, &value) in to.stats.iter().enumerate() {
                if statsbits & (1 << i) != 0 {
                    self.write_short(value);
                }
            }
        } else {
            let _ = self.write_bits(0, 1);
        }
        if persistantbits != 0 {
            let _ = self.write_bits(1, 1);
            let _ = self.write_bits(persistantbits, i32::try_from(MAX_PERSISTANT).unwrap_or(16));
            for (i, &value) in to.persistant.iter().enumerate() {
                if persistantbits & (1 << i) != 0 {
                    self.write_short(value);
                }
            }
        } else {
            let _ = self.write_bits(0, 1);
        }
        if ammobits != 0 {
            let _ = self.write_bits(1, 1);
            let _ = self.write_bits(ammobits, i32::try_from(MAX_WEAPONS).unwrap_or(16));
            for (i, &value) in to.ammo.iter().enumerate() {
                if ammobits & (1 << i) != 0 {
                    self.write_short(value);
                }
            }
        } else {
            let _ = self.write_bits(0, 1);
        }
        if powerupbits != 0 {
            let _ = self.write_bits(1, 1);
            let _ = self.write_bits(powerupbits, i32::try_from(MAX_POWERUPS).unwrap_or(16));
            for (i, &value) in to.powerups.iter().enumerate() {
                if powerupbits & (1 << i) != 0 {
                    self.write_long(value);
                }
            }
        } else {
            let _ = self.write_bits(0, 1);
        }
    }

    /// `MSG_ReadDeltaPlayerstate`; returns the updated player state.
    pub fn read_delta_playerstate(&mut self, from: Option<&PlayerState>) -> PlayerState {
        let zero = PlayerState::default();
        let from = from.unwrap_or(&zero);
        let mut to = *from;
        let len = PLAYER_STATE_FIELDS.len();
        let lc = self.read_byte();
        let lc = usize::try_from(lc).unwrap_or(0).min(len);
        for (i, field) in PLAYER_STATE_FIELDS.iter().enumerate().take(lc) {
            if self.read_bits(1).unwrap_or(0) == 0 {
                write_field(&mut to, i, read_field(from, i));
                continue;
            }
            let raw = if field.bits == 0 {
                if self.read_bits(1).unwrap_or(0) == 0 {
                    let trunc = self.read_bits(FLOAT_INT_BITS).unwrap_or(0) - FLOAT_INT_BIAS;
                    f32_bits(i32_to_f32_c(trunc))
                } else {
                    self.read_bits(32).unwrap_or(0)
                }
            } else {
                self.read_bits(field.bits).unwrap_or(0)
            };
            write_field(&mut to, i, raw);
        }
        for i in lc..len {
            write_field(&mut to, i, read_field(from, i));
        }
        if self.read_bits(1).unwrap_or(0) != 0 {
            if self.read_bits(1).unwrap_or(0) != 0 {
                let bits = self
                    .read_bits(i32::try_from(MAX_STATS).unwrap_or(16))
                    .unwrap_or(0);
                for (i, slot) in to.stats.iter_mut().enumerate() {
                    if bits & (1 << i) != 0 {
                        *slot = self.read_short();
                    }
                }
            }
            if self.read_bits(1).unwrap_or(0) != 0 {
                let bits = self
                    .read_bits(i32::try_from(MAX_PERSISTANT).unwrap_or(16))
                    .unwrap_or(0);
                for (i, slot) in to.persistant.iter_mut().enumerate() {
                    if bits & (1 << i) != 0 {
                        *slot = self.read_short();
                    }
                }
            }
            if self.read_bits(1).unwrap_or(0) != 0 {
                let bits = self
                    .read_bits(i32::try_from(MAX_WEAPONS).unwrap_or(16))
                    .unwrap_or(0);
                for (i, slot) in to.ammo.iter_mut().enumerate() {
                    if bits & (1 << i) != 0 {
                        *slot = self.read_short();
                    }
                }
            }
            if self.read_bits(1).unwrap_or(0) != 0 {
                let bits = self
                    .read_bits(i32::try_from(MAX_POWERUPS).unwrap_or(16))
                    .unwrap_or(0);
                for (i, slot) in to.powerups.iter_mut().enumerate() {
                    if bits & (1 << i) != 0 {
                        *slot = self.read_long();
                    }
                }
            }
        }
        to
    }
}
