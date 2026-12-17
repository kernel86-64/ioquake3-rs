//! Definitions shared by server game and client game modules, ported from
//! `code/game/bg_public.h`.

use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;

/// `MAX_CLIENTS` from `q_shared.h`.
pub const MAX_CLIENTS: i32 = 64;
/// `MAX_LOCATIONS` from `q_shared.h`.
pub const MAX_LOCATIONS: i32 = 64;
/// `MAX_MODELS` from `q_shared.h`.
pub const MAX_MODELS: i32 = 256;
/// `MAX_SOUNDS` from `q_shared.h`.
pub const MAX_SOUNDS: i32 = 256;
/// `MAX_CONFIGSTRINGS` from `q_shared.h`.
pub const MAX_CONFIGSTRINGS: i32 = 1024;
/// `MAX_STATS` from `q_shared.h`.
pub const MAX_STATS: usize = 16;
/// `MAX_PERSISTANT` from `q_shared.h`.
pub const MAX_PERSISTANT: usize = 16;
/// `MAX_POWERUPS` from `q_shared.h`.
pub const MAX_POWERUPS: usize = 16;
/// `MAX_WEAPONS` from `q_shared.h`.
pub const MAX_WEAPONS: usize = 16;
/// `MAX_PS_EVENTS` from `q_shared.h`.
pub const MAX_PS_EVENTS: i32 = 2;

/// `GAME_VERSION`.
pub const GAME_VERSION: &str = "baseq3-1";
/// `DEFAULT_GRAVITY`.
pub const DEFAULT_GRAVITY: f32 = 800.0;
/// `GIB_HEALTH`.
pub const GIB_HEALTH: i32 = -40;
/// `ARMOR_PROTECTION`.
pub const ARMOR_PROTECTION: f32 = 0.66;
/// `MAX_ITEMS`.
pub const MAX_ITEMS: i32 = 256;
/// `RANK_TIED_FLAG`.
pub const RANK_TIED_FLAG: i32 = 0x4000;
/// `DEFAULT_SHOTGUN_SPREAD`.
pub const DEFAULT_SHOTGUN_SPREAD: i32 = 700;
/// `DEFAULT_SHOTGUN_COUNT`.
pub const DEFAULT_SHOTGUN_COUNT: i32 = 11;
/// `ITEM_RADIUS`.
pub const ITEM_RADIUS: f32 = 15.0;
/// `LIGHTNING_RANGE`.
pub const LIGHTNING_RANGE: f32 = 768.0;
/// `SCORE_NOT_PRESENT`.
pub const SCORE_NOT_PRESENT: i32 = -9999;
/// `VOTE_TIME`.
pub const VOTE_TIME: i32 = 30000;
/// `PLAYER_WIDTH`.
pub const PLAYER_WIDTH: f32 = 15.0;
/// `MINS_Z`.
pub const MINS_Z: f32 = -24.0;
/// `DEFAULT_HEIGHT`.
pub const DEFAULT_HEIGHT: f32 = 32.0;
/// `DEFAULT_VIEWHEIGHT`.
pub const DEFAULT_VIEWHEIGHT: f32 = 26.0;
/// `CROUCH_HEIGHT`.
pub const CROUCH_HEIGHT: f32 = 16.0;
/// `CROUCH_VIEWHEIGHT`.
pub const CROUCH_VIEWHEIGHT: f32 = 12.0;
/// `DEAD_HEIGHT`.
pub const DEAD_HEIGHT: f32 = -8.0;
/// `DEAD_VIEWHEIGHT`.
pub const DEAD_VIEWHEIGHT: f32 = -16.0;
/// `INVUL_RADIUS`.
pub const INVUL_RADIUS: f32 = 42.0;
/// `CS_MUSIC`.
pub const CS_MUSIC: i32 = 2;
/// `CS_MESSAGE`.
pub const CS_MESSAGE: i32 = 3;
/// `CS_MOTD`.
pub const CS_MOTD: i32 = 4;
/// `CS_WARMUP`.
pub const CS_WARMUP: i32 = 5;
/// `CS_SCORES1`.
pub const CS_SCORES1: i32 = 6;
/// `CS_SCORES2`.
pub const CS_SCORES2: i32 = 7;
/// `CS_VOTE_TIME`.
pub const CS_VOTE_TIME: i32 = 8;
/// `CS_VOTE_STRING`.
pub const CS_VOTE_STRING: i32 = 9;
/// `CS_VOTE_YES`.
pub const CS_VOTE_YES: i32 = 10;
/// `CS_VOTE_NO`.
pub const CS_VOTE_NO: i32 = 11;
/// `CS_TEAMVOTE_TIME`.
pub const CS_TEAMVOTE_TIME: i32 = 12;
/// `CS_TEAMVOTE_STRING`.
pub const CS_TEAMVOTE_STRING: i32 = 14;
/// `CS_TEAMVOTE_YES`.
pub const CS_TEAMVOTE_YES: i32 = 16;
/// `CS_TEAMVOTE_NO`.
pub const CS_TEAMVOTE_NO: i32 = 18;
/// `CS_GAME_VERSION`.
pub const CS_GAME_VERSION: i32 = 20;
/// `CS_LEVEL_START_TIME`.
pub const CS_LEVEL_START_TIME: i32 = 21;
/// `CS_INTERMISSION`.
pub const CS_INTERMISSION: i32 = 22;
/// `CS_FLAGSTATUS`.
pub const CS_FLAGSTATUS: i32 = 23;
/// `CS_SHADERSTATE`.
pub const CS_SHADERSTATE: i32 = 24;
/// `CS_BOTINFO`.
pub const CS_BOTINFO: i32 = 25;
/// `CS_ITEMS`.
pub const CS_ITEMS: i32 = 27;
/// `CS_MODELS`.
pub const CS_MODELS: i32 = 32;
/// `CS_SOUNDS`.
pub const CS_SOUNDS: i32 = CS_MODELS + MAX_MODELS;
/// `CS_PLAYERS`.
pub const CS_PLAYERS: i32 = CS_SOUNDS + MAX_SOUNDS;
/// `CS_LOCATIONS`.
pub const CS_LOCATIONS: i32 = CS_PLAYERS + MAX_CLIENTS;
/// `CS_PARTICLES`.
pub const CS_PARTICLES: i32 = CS_LOCATIONS + MAX_LOCATIONS;
/// `CS_MAX`.
pub const CS_MAX: i32 = CS_PARTICLES + MAX_LOCATIONS;
/// `PMF_DUCKED`.
pub const PMF_DUCKED: i32 = 1;
/// `PMF_JUMP_HELD`.
pub const PMF_JUMP_HELD: i32 = 2;
/// `PMF_BACKWARDS_JUMP`.
pub const PMF_BACKWARDS_JUMP: i32 = 8;
/// `PMF_BACKWARDS_RUN`.
pub const PMF_BACKWARDS_RUN: i32 = 16;
/// `PMF_TIME_LAND`.
pub const PMF_TIME_LAND: i32 = 32;
/// `PMF_TIME_KNOCKBACK`.
pub const PMF_TIME_KNOCKBACK: i32 = 64;
/// `PMF_TIME_WATERJUMP`.
pub const PMF_TIME_WATERJUMP: i32 = 256;
/// `PMF_RESPAWNED`.
pub const PMF_RESPAWNED: i32 = 512;
/// `PMF_USE_ITEM_HELD`.
pub const PMF_USE_ITEM_HELD: i32 = 1024;
/// `PMF_GRAPPLE_PULL`.
pub const PMF_GRAPPLE_PULL: i32 = 2048;
/// `PMF_FOLLOW`.
pub const PMF_FOLLOW: i32 = 4096;
/// `PMF_SCOREBOARD`.
pub const PMF_SCOREBOARD: i32 = 8192;
/// `PMF_INVULEXPAND`.
pub const PMF_INVULEXPAND: i32 = 16384;
/// `PMF_ALL_TIMES`.
pub const PMF_ALL_TIMES: i32 = PMF_TIME_WATERJUMP | PMF_TIME_LAND | PMF_TIME_KNOCKBACK;
/// `MAXTOUCH`.
pub const MAXTOUCH: i32 = 32;
/// `EF_DEAD`.
pub const EF_DEAD: i32 = 0x0000_0001;
/// `EF_TELEPORT_BIT`.
pub const EF_TELEPORT_BIT: i32 = 0x0000_0004;
/// `EF_AWARD_EXCELLENT`.
pub const EF_AWARD_EXCELLENT: i32 = 0x0000_0008;
/// `EF_PLAYER_EVENT`.
pub const EF_PLAYER_EVENT: i32 = 0x0000_0010;
/// `EF_BOUNCE`.
pub const EF_BOUNCE: i32 = 0x0000_0010;
/// `EF_BOUNCE_HALF`.
pub const EF_BOUNCE_HALF: i32 = 0x0000_0020;
/// `EF_AWARD_GAUNTLET`.
pub const EF_AWARD_GAUNTLET: i32 = 0x0000_0040;
/// `EF_NODRAW`.
pub const EF_NODRAW: i32 = 0x0000_0080;
/// `EF_FIRING`.
pub const EF_FIRING: i32 = 0x0000_0100;
/// `EF_KAMIKAZE`.
pub const EF_KAMIKAZE: i32 = 0x0000_0200;
/// `EF_MOVER_STOP`.
pub const EF_MOVER_STOP: i32 = 0x0000_0400;
/// `EF_AWARD_CAP`.
pub const EF_AWARD_CAP: i32 = 0x0000_0800;
/// `EF_TALK`.
pub const EF_TALK: i32 = 0x0000_1000;
/// `EF_CONNECTION`.
pub const EF_CONNECTION: i32 = 0x0000_2000;
/// `EF_VOTED`.
pub const EF_VOTED: i32 = 0x0000_4000;
/// `EF_AWARD_IMPRESSIVE`.
pub const EF_AWARD_IMPRESSIVE: i32 = 0x0000_8000;
/// `EF_AWARD_DEFEND`.
pub const EF_AWARD_DEFEND: i32 = 0x0001_0000;
/// `EF_AWARD_ASSIST`.
pub const EF_AWARD_ASSIST: i32 = 0x0002_0000;
/// `EF_AWARD_DENIED`.
pub const EF_AWARD_DENIED: i32 = 0x0004_0000;
/// `EF_TEAMVOTED`.
pub const EF_TEAMVOTED: i32 = 0x0008_0000;
/// `PLAYEREVENT_DENIEDREWARD`.
pub const PLAYEREVENT_DENIEDREWARD: i32 = 0x0001;
/// `PLAYEREVENT_GAUNTLETREWARD`.
pub const PLAYEREVENT_GAUNTLETREWARD: i32 = 0x0002;
/// `PLAYEREVENT_HOLYSHIT`.
pub const PLAYEREVENT_HOLYSHIT: i32 = 0x0004;
/// `EV_EVENT_BIT1`.
pub const EV_EVENT_BIT1: i32 = 0x0000_0100;
/// `EV_EVENT_BIT2`.
pub const EV_EVENT_BIT2: i32 = 0x0000_0200;
/// `EV_EVENT_BITS`.
pub const EV_EVENT_BITS: i32 = EV_EVENT_BIT1 | EV_EVENT_BIT2;
/// `EVENT_VALID_MSEC`.
pub const EVENT_VALID_MSEC: i32 = 300;
/// `ANIM_TOGGLEBIT`.
pub const ANIM_TOGGLEBIT: i32 = 128;
/// `TEAM_LOCATION_UPDATE_TIME`.
pub const TEAM_LOCATION_UPDATE_TIME: i32 = 1000;
/// `TEAM_MAXOVERLAY`.
pub const TEAM_MAXOVERLAY: i32 = 32;
/// `DF_NO_FALLING`.
pub const DF_NO_FALLING: i32 = 8;
/// `DF_FIXED_FOV`.
pub const DF_FIXED_FOV: i32 = 16;
/// `DF_NO_FOOTSTEPS`.
pub const DF_NO_FOOTSTEPS: i32 = 32;
/// `MAX_ITEM_MODELS`.
pub const MAX_ITEM_MODELS: i32 = 4;
/// `ARENAS_PER_TIER`.
pub const ARENAS_PER_TIER: i32 = 4;
/// `MAX_ARENAS`.
pub const MAX_ARENAS: i32 = 1024;
/// `MAX_ARENAS_TEXT`.
pub const MAX_ARENAS_TEXT: i32 = 8192;
/// `MAX_BOTS`.
pub const MAX_BOTS: i32 = 1024;
/// `MAX_BOTS_TEXT`.
pub const MAX_BOTS_TEXT: i32 = 8192;
/// `KAMI_SHOCKWAVE_STARTTIME`.
pub const KAMI_SHOCKWAVE_STARTTIME: i32 = 0;
/// `KAMI_SHOCKWAVEFADE_STARTTIME`.
pub const KAMI_SHOCKWAVEFADE_STARTTIME: i32 = 1500;
/// `KAMI_SHOCKWAVE_ENDTIME`.
pub const KAMI_SHOCKWAVE_ENDTIME: i32 = 2000;
/// `KAMI_EXPLODE_STARTTIME`.
pub const KAMI_EXPLODE_STARTTIME: i32 = 250;
/// `KAMI_IMPLODE_STARTTIME`.
pub const KAMI_IMPLODE_STARTTIME: i32 = 2000;
/// `KAMI_IMPLODE_ENDTIME`.
pub const KAMI_IMPLODE_ENDTIME: i32 = 2250;
/// `KAMI_SHOCKWAVE2_STARTTIME`.
pub const KAMI_SHOCKWAVE2_STARTTIME: i32 = 2000;
/// `KAMI_SHOCKWAVE2FADE_STARTTIME`.
pub const KAMI_SHOCKWAVE2FADE_STARTTIME: i32 = 2500;
/// `KAMI_SHOCKWAVE2_ENDTIME`.
pub const KAMI_SHOCKWAVE2_ENDTIME: i32 = 3000;
/// `KAMI_SHOCKWAVEMODEL_RADIUS`.
pub const KAMI_SHOCKWAVEMODEL_RADIUS: f32 = 88.0;
/// `KAMI_BOOMSPHEREMODEL_RADIUS`.
pub const KAMI_BOOMSPHEREMODEL_RADIUS: f32 = 72.0;
/// `KAMI_SHOCKWAVE_MAXRADIUS`.
pub const KAMI_SHOCKWAVE_MAXRADIUS: f32 = 1320.0;
/// `KAMI_BOOMSPHERE_MAXRADIUS`.
pub const KAMI_BOOMSPHERE_MAXRADIUS: f32 = 720.0;
/// `KAMI_SHOCKWAVE2_MAXRADIUS`.
pub const KAMI_SHOCKWAVE2_MAXRADIUS: f32 = 704.0;
/// `CONTENTS_SOLID`.
pub const CONTENTS_SOLID: i32 = 1;
/// `CONTENTS_LAVA`.
pub const CONTENTS_LAVA: i32 = 8;
/// `CONTENTS_SLIME`.
pub const CONTENTS_SLIME: i32 = 16;
/// `CONTENTS_WATER`.
pub const CONTENTS_WATER: i32 = 32;
/// `CONTENTS_BODY`.
pub const CONTENTS_BODY: i32 = 0x0200_0000;
/// `CONTENTS_CORPSE`.
pub const CONTENTS_CORPSE: i32 = 0x0400_0000;
/// `CONTENTS_PLAYERCLIP`.
pub const CONTENTS_PLAYERCLIP: i32 = 0x0001_0000;
/// `MASK_ALL`.
pub const MASK_ALL: i32 = -1;
/// `MASK_SOLID`.
pub const MASK_SOLID: i32 = CONTENTS_SOLID;
/// `MASK_PLAYERSOLID`.
pub const MASK_PLAYERSOLID: i32 = CONTENTS_SOLID | CONTENTS_PLAYERCLIP | CONTENTS_BODY;
/// `MASK_DEADSOLID`.
pub const MASK_DEADSOLID: i32 = CONTENTS_SOLID | CONTENTS_PLAYERCLIP;
/// `MASK_WATER`.
pub const MASK_WATER: i32 = CONTENTS_WATER | CONTENTS_LAVA | CONTENTS_SLIME;
/// `MASK_OPAQUE`.
pub const MASK_OPAQUE: i32 = CONTENTS_SOLID | CONTENTS_SLIME | CONTENTS_LAVA;
/// `MASK_SHOT`.
pub const MASK_SHOT: i32 = CONTENTS_SOLID | CONTENTS_BODY | CONTENTS_CORPSE;
/// `GT_FFA`.
pub const GT_FFA: i32 = 0;
/// `GT_TOURNAMENT`.
pub const GT_TOURNAMENT: i32 = 1;
/// `GT_SINGLE_PLAYER`.
pub const GT_SINGLE_PLAYER: i32 = 2;
/// `GT_TEAM`.
pub const GT_TEAM: i32 = 3;
/// `GT_CTF`.
pub const GT_CTF: i32 = 4;
/// `GT_1FCTF`.
pub const GT_1FCTF: i32 = 5;
/// `GT_OBELISK`.
pub const GT_OBELISK: i32 = 6;
/// `GT_HARVESTER`.
pub const GT_HARVESTER: i32 = 7;
/// `GT_MAX_GAME_TYPE`.
pub const GT_MAX_GAME_TYPE: i32 = 8;
/// `GENDER_MALE`.
pub const GENDER_MALE: i32 = 0;
/// `GENDER_FEMALE`.
pub const GENDER_FEMALE: i32 = 1;
/// `GENDER_NEUTER`.
pub const GENDER_NEUTER: i32 = 2;
/// `PM_NORMAL`.
pub const PM_NORMAL: i32 = 0;
/// `PM_NOCLIP`.
pub const PM_NOCLIP: i32 = 1;
/// `PM_SPECTATOR`.
pub const PM_SPECTATOR: i32 = 2;
/// `PM_DEAD`.
pub const PM_DEAD: i32 = 3;
/// `PM_FREEZE`.
pub const PM_FREEZE: i32 = 4;
/// `PM_INTERMISSION`.
pub const PM_INTERMISSION: i32 = 5;
/// `PM_SPINTERMISSION`.
pub const PM_SPINTERMISSION: i32 = 6;
/// `WEAPON_READY`.
pub const WEAPON_READY: i32 = 0;
/// `WEAPON_RAISING`.
pub const WEAPON_RAISING: i32 = 1;
/// `WEAPON_DROPPING`.
pub const WEAPON_DROPPING: i32 = 2;
/// `WEAPON_FIRING`.
pub const WEAPON_FIRING: i32 = 3;
/// `GTS_RED_CAPTURE`.
pub const GTS_RED_CAPTURE: i32 = 0;
/// `GTS_BLUE_CAPTURE`.
pub const GTS_BLUE_CAPTURE: i32 = 1;
/// `GTS_RED_RETURN`.
pub const GTS_RED_RETURN: i32 = 2;
/// `GTS_BLUE_RETURN`.
pub const GTS_BLUE_RETURN: i32 = 3;
/// `GTS_RED_TAKEN`.
pub const GTS_RED_TAKEN: i32 = 4;
/// `GTS_BLUE_TAKEN`.
pub const GTS_BLUE_TAKEN: i32 = 5;
/// `GTS_REDOBELISK_ATTACKED`.
pub const GTS_REDOBELISK_ATTACKED: i32 = 6;
/// `GTS_BLUEOBELISK_ATTACKED`.
pub const GTS_BLUEOBELISK_ATTACKED: i32 = 7;
/// `GTS_REDTEAM_SCORED`.
pub const GTS_REDTEAM_SCORED: i32 = 8;
/// `GTS_BLUETEAM_SCORED`.
pub const GTS_BLUETEAM_SCORED: i32 = 9;
/// `GTS_REDTEAM_TOOK_LEAD`.
pub const GTS_REDTEAM_TOOK_LEAD: i32 = 10;
/// `GTS_BLUETEAM_TOOK_LEAD`.
pub const GTS_BLUETEAM_TOOK_LEAD: i32 = 11;
/// `GTS_TEAMS_ARE_TIED`.
pub const GTS_TEAMS_ARE_TIED: i32 = 12;
/// `GTS_KAMIKAZE`.
pub const GTS_KAMIKAZE: i32 = 13;
/// `TEAM_FREE`.
pub const TEAM_FREE: i32 = 0;
/// `TEAM_RED`.
pub const TEAM_RED: i32 = 1;
/// `TEAM_BLUE`.
pub const TEAM_BLUE: i32 = 2;
/// `TEAM_SPECTATOR`.
pub const TEAM_SPECTATOR: i32 = 3;
/// `TEAM_NUM_TEAMS`.
pub const TEAM_NUM_TEAMS: i32 = 4;
/// `TEAMTASK_NONE`.
pub const TEAMTASK_NONE: i32 = 0;
/// `TEAMTASK_OFFENSE`.
pub const TEAMTASK_OFFENSE: i32 = 1;
/// `TEAMTASK_DEFENSE`.
pub const TEAMTASK_DEFENSE: i32 = 2;
/// `TEAMTASK_PATROL`.
pub const TEAMTASK_PATROL: i32 = 3;
/// `TEAMTASK_FOLLOW`.
pub const TEAMTASK_FOLLOW: i32 = 4;
/// `TEAMTASK_RETRIEVE`.
pub const TEAMTASK_RETRIEVE: i32 = 5;
/// `TEAMTASK_ESCORT`.
pub const TEAMTASK_ESCORT: i32 = 6;
/// `TEAMTASK_CAMP`.
pub const TEAMTASK_CAMP: i32 = 7;
/// `MOD_UNKNOWN`.
pub const MOD_UNKNOWN: i32 = 0;
/// `MOD_SHOTGUN`.
pub const MOD_SHOTGUN: i32 = 1;
/// `MOD_GAUNTLET`.
pub const MOD_GAUNTLET: i32 = 2;
/// `MOD_MACHINEGUN`.
pub const MOD_MACHINEGUN: i32 = 3;
/// `MOD_GRENADE`.
pub const MOD_GRENADE: i32 = 4;
/// `MOD_GRENADE_SPLASH`.
pub const MOD_GRENADE_SPLASH: i32 = 5;
/// `MOD_ROCKET`.
pub const MOD_ROCKET: i32 = 6;
/// `MOD_ROCKET_SPLASH`.
pub const MOD_ROCKET_SPLASH: i32 = 7;
/// `MOD_PLASMA`.
pub const MOD_PLASMA: i32 = 8;
/// `MOD_PLASMA_SPLASH`.
pub const MOD_PLASMA_SPLASH: i32 = 9;
/// `MOD_RAILGUN`.
pub const MOD_RAILGUN: i32 = 10;
/// `MOD_LIGHTNING`.
pub const MOD_LIGHTNING: i32 = 11;
/// `MOD_BFG`.
pub const MOD_BFG: i32 = 12;
/// `MOD_BFG_SPLASH`.
pub const MOD_BFG_SPLASH: i32 = 13;
/// `MOD_WATER`.
pub const MOD_WATER: i32 = 14;
/// `MOD_SLIME`.
pub const MOD_SLIME: i32 = 15;
/// `MOD_LAVA`.
pub const MOD_LAVA: i32 = 16;
/// `MOD_CRUSH`.
pub const MOD_CRUSH: i32 = 17;
/// `MOD_TELEFRAG`.
pub const MOD_TELEFRAG: i32 = 18;
/// `MOD_FALLING`.
pub const MOD_FALLING: i32 = 19;
/// `MOD_SUICIDE`.
pub const MOD_SUICIDE: i32 = 20;
/// `MOD_TARGET_LASER`.
pub const MOD_TARGET_LASER: i32 = 21;
/// `MOD_TRIGGER_HURT`.
pub const MOD_TRIGGER_HURT: i32 = 22;
/// `MOD_GRAPPLE`.
pub const MOD_GRAPPLE: i32 = 23;
/// `IT_BAD`.
pub const IT_BAD: i32 = 0;
/// `IT_WEAPON`.
pub const IT_WEAPON: i32 = 1;
/// `IT_AMMO`.
pub const IT_AMMO: i32 = 2;
/// `IT_ARMOR`.
pub const IT_ARMOR: i32 = 3;
/// `IT_HEALTH`.
pub const IT_HEALTH: i32 = 4;
/// `IT_POWERUP`.
pub const IT_POWERUP: i32 = 5;
/// `IT_HOLDABLE`.
pub const IT_HOLDABLE: i32 = 6;
/// `IT_PERSISTANT_POWERUP`.
pub const IT_PERSISTANT_POWERUP: i32 = 7;
/// `IT_TEAM`.
pub const IT_TEAM: i32 = 8;
/// `ET_GENERAL`.
pub const ET_GENERAL: i32 = 0;
/// `ET_PLAYER`.
pub const ET_PLAYER: i32 = 1;
/// `ET_ITEM`.
pub const ET_ITEM: i32 = 2;
/// `ET_MISSILE`.
pub const ET_MISSILE: i32 = 3;
/// `ET_MOVER`.
pub const ET_MOVER: i32 = 4;
/// `ET_BEAM`.
pub const ET_BEAM: i32 = 5;
/// `ET_PORTAL`.
pub const ET_PORTAL: i32 = 6;
/// `ET_SPEAKER`.
pub const ET_SPEAKER: i32 = 7;
/// `ET_PUSH_TRIGGER`.
pub const ET_PUSH_TRIGGER: i32 = 8;
/// `ET_TELEPORT_TRIGGER`.
pub const ET_TELEPORT_TRIGGER: i32 = 9;
/// `ET_INVISIBLE`.
pub const ET_INVISIBLE: i32 = 10;
/// `ET_GRAPPLE`.
pub const ET_GRAPPLE: i32 = 11;
/// `ET_TEAM`.
pub const ET_TEAM: i32 = 12;
/// `ET_EVENTS`.
pub const ET_EVENTS: i32 = 13;
/// `STAT_HEALTH`.
pub const STAT_HEALTH: usize = 0;
/// `STAT_HOLDABLE_ITEM`.
pub const STAT_HOLDABLE_ITEM: usize = 1;
/// `STAT_WEAPONS`.
pub const STAT_WEAPONS: usize = 2;
/// `STAT_ARMOR`.
pub const STAT_ARMOR: usize = 3;
/// `STAT_DEAD_YAW`.
pub const STAT_DEAD_YAW: usize = 4;
/// `STAT_CLIENTS_READY`.
pub const STAT_CLIENTS_READY: usize = 5;
/// `STAT_MAX_HEALTH`.
pub const STAT_MAX_HEALTH: usize = 6;
/// `PERS_SCORE`.
pub const PERS_SCORE: usize = 0;
/// `PERS_HITS`.
pub const PERS_HITS: usize = 1;
/// `PERS_RANK`.
pub const PERS_RANK: usize = 2;
/// `PERS_TEAM`.
pub const PERS_TEAM: usize = 3;
/// `PERS_SPAWN_COUNT`.
pub const PERS_SPAWN_COUNT: usize = 4;
/// `PERS_PLAYEREVENTS`.
pub const PERS_PLAYEREVENTS: usize = 5;
/// `PERS_ATTACKER`.
pub const PERS_ATTACKER: usize = 6;
/// `PERS_ATTACKEE_ARMOR`.
pub const PERS_ATTACKEE_ARMOR: usize = 7;
/// `PERS_KILLED`.
pub const PERS_KILLED: usize = 8;
/// `PERS_IMPRESSIVE_COUNT`.
pub const PERS_IMPRESSIVE_COUNT: usize = 9;
/// `PERS_EXCELLENT_COUNT`.
pub const PERS_EXCELLENT_COUNT: usize = 10;
/// `PERS_DEFEND_COUNT`.
pub const PERS_DEFEND_COUNT: usize = 11;
/// `PERS_ASSIST_COUNT`.
pub const PERS_ASSIST_COUNT: usize = 12;
/// `PERS_GAUNTLET_FRAG_COUNT`.
pub const PERS_GAUNTLET_FRAG_COUNT: usize = 13;
/// `PERS_CAPTURES`.
pub const PERS_CAPTURES: usize = 14;
/// `PW_NONE`.
pub const PW_NONE: usize = 0;
/// `PW_QUAD`.
pub const PW_QUAD: usize = 1;
/// `PW_BATTLESUIT`.
pub const PW_BATTLESUIT: usize = 2;
/// `PW_HASTE`.
pub const PW_HASTE: usize = 3;
/// `PW_INVIS`.
pub const PW_INVIS: usize = 4;
/// `PW_REGEN`.
pub const PW_REGEN: usize = 5;
/// `PW_FLIGHT`.
pub const PW_FLIGHT: usize = 6;
/// `PW_REDFLAG`.
pub const PW_REDFLAG: usize = 7;
/// `PW_BLUEFLAG`.
pub const PW_BLUEFLAG: usize = 8;
/// `PW_NEUTRALFLAG`.
pub const PW_NEUTRALFLAG: usize = 9;
/// `PW_SCOUT`.
pub const PW_SCOUT: usize = 10;
/// `PW_GUARD`.
pub const PW_GUARD: usize = 11;
/// `PW_DOUBLER`.
pub const PW_DOUBLER: usize = 12;
/// `PW_AMMOREGEN`.
pub const PW_AMMOREGEN: usize = 13;
/// `PW_INVULNERABILITY`.
pub const PW_INVULNERABILITY: usize = 14;
/// `PW_NUM_POWERUPS`.
pub const PW_NUM_POWERUPS: usize = 15;
/// `HI_NONE`.
pub const HI_NONE: usize = 0;
/// `HI_TELEPORTER`.
pub const HI_TELEPORTER: usize = 1;
/// `HI_MEDKIT`.
pub const HI_MEDKIT: usize = 2;
/// `HI_KAMIKAZE`.
pub const HI_KAMIKAZE: usize = 3;
/// `HI_PORTAL`.
pub const HI_PORTAL: usize = 4;
/// `HI_INVULNERABILITY`.
pub const HI_INVULNERABILITY: usize = 5;
/// `HI_NUM_HOLDABLE`.
pub const HI_NUM_HOLDABLE: usize = 6;
/// `WP_NONE`.
pub const WP_NONE: usize = 0;
/// `WP_GAUNTLET`.
pub const WP_GAUNTLET: usize = 1;
/// `WP_MACHINEGUN`.
pub const WP_MACHINEGUN: usize = 2;
/// `WP_SHOTGUN`.
pub const WP_SHOTGUN: usize = 3;
/// `WP_GRENADE_LAUNCHER`.
pub const WP_GRENADE_LAUNCHER: usize = 4;
/// `WP_ROCKET_LAUNCHER`.
pub const WP_ROCKET_LAUNCHER: usize = 5;
/// `WP_LIGHTNING`.
pub const WP_LIGHTNING: usize = 6;
/// `WP_RAILGUN`.
pub const WP_RAILGUN: usize = 7;
/// `WP_PLASMAGUN`.
pub const WP_PLASMAGUN: usize = 8;
/// `WP_BFG`.
pub const WP_BFG: usize = 9;
/// `WP_GRAPPLING_HOOK`.
pub const WP_GRAPPLING_HOOK: usize = 10;
/// `WP_NUM_WEAPONS`.
pub const WP_NUM_WEAPONS: usize = 11;
/// `EV_NONE`.
pub const EV_NONE: i32 = 0;
/// `EV_FOOTSTEP`.
pub const EV_FOOTSTEP: i32 = 1;
/// `EV_FOOTSTEP_METAL`.
pub const EV_FOOTSTEP_METAL: i32 = 2;
/// `EV_FOOTSPLASH`.
pub const EV_FOOTSPLASH: i32 = 3;
/// `EV_FOOTWADE`.
pub const EV_FOOTWADE: i32 = 4;
/// `EV_SWIM`.
pub const EV_SWIM: i32 = 5;
/// `EV_STEP_4`.
pub const EV_STEP_4: i32 = 6;
/// `EV_STEP_8`.
pub const EV_STEP_8: i32 = 7;
/// `EV_STEP_12`.
pub const EV_STEP_12: i32 = 8;
/// `EV_STEP_16`.
pub const EV_STEP_16: i32 = 9;
/// `EV_FALL_SHORT`.
pub const EV_FALL_SHORT: i32 = 10;
/// `EV_FALL_MEDIUM`.
pub const EV_FALL_MEDIUM: i32 = 11;
/// `EV_FALL_FAR`.
pub const EV_FALL_FAR: i32 = 12;
/// `EV_JUMP_PAD`.
pub const EV_JUMP_PAD: i32 = 13;
/// `EV_JUMP`.
pub const EV_JUMP: i32 = 14;
/// `EV_WATER_TOUCH`.
pub const EV_WATER_TOUCH: i32 = 15;
/// `EV_WATER_LEAVE`.
pub const EV_WATER_LEAVE: i32 = 16;
/// `EV_WATER_UNDER`.
pub const EV_WATER_UNDER: i32 = 17;
/// `EV_WATER_CLEAR`.
pub const EV_WATER_CLEAR: i32 = 18;
/// `EV_ITEM_PICKUP`.
pub const EV_ITEM_PICKUP: i32 = 19;
/// `EV_GLOBAL_ITEM_PICKUP`.
pub const EV_GLOBAL_ITEM_PICKUP: i32 = 20;
/// `EV_NOAMMO`.
pub const EV_NOAMMO: i32 = 21;
/// `EV_CHANGE_WEAPON`.
pub const EV_CHANGE_WEAPON: i32 = 22;
/// `EV_FIRE_WEAPON`.
pub const EV_FIRE_WEAPON: i32 = 23;
/// `EV_USE_ITEM0`.
pub const EV_USE_ITEM0: i32 = 24;
/// `EV_USE_ITEM1`.
pub const EV_USE_ITEM1: i32 = 25;
/// `EV_USE_ITEM2`.
pub const EV_USE_ITEM2: i32 = 26;
/// `EV_USE_ITEM3`.
pub const EV_USE_ITEM3: i32 = 27;
/// `EV_USE_ITEM4`.
pub const EV_USE_ITEM4: i32 = 28;
/// `EV_USE_ITEM5`.
pub const EV_USE_ITEM5: i32 = 29;
/// `EV_USE_ITEM6`.
pub const EV_USE_ITEM6: i32 = 30;
/// `EV_USE_ITEM7`.
pub const EV_USE_ITEM7: i32 = 31;
/// `EV_USE_ITEM8`.
pub const EV_USE_ITEM8: i32 = 32;
/// `EV_USE_ITEM9`.
pub const EV_USE_ITEM9: i32 = 33;
/// `EV_USE_ITEM10`.
pub const EV_USE_ITEM10: i32 = 34;
/// `EV_USE_ITEM11`.
pub const EV_USE_ITEM11: i32 = 35;
/// `EV_USE_ITEM12`.
pub const EV_USE_ITEM12: i32 = 36;
/// `EV_USE_ITEM13`.
pub const EV_USE_ITEM13: i32 = 37;
/// `EV_USE_ITEM14`.
pub const EV_USE_ITEM14: i32 = 38;
/// `EV_USE_ITEM15`.
pub const EV_USE_ITEM15: i32 = 39;
/// `EV_ITEM_RESPAWN`.
pub const EV_ITEM_RESPAWN: i32 = 40;
/// `EV_ITEM_POP`.
pub const EV_ITEM_POP: i32 = 41;
/// `EV_PLAYER_TELEPORT_IN`.
pub const EV_PLAYER_TELEPORT_IN: i32 = 42;
/// `EV_PLAYER_TELEPORT_OUT`.
pub const EV_PLAYER_TELEPORT_OUT: i32 = 43;
/// `EV_GRENADE_BOUNCE`.
pub const EV_GRENADE_BOUNCE: i32 = 44;
/// `EV_GENERAL_SOUND`.
pub const EV_GENERAL_SOUND: i32 = 45;
/// `EV_GLOBAL_SOUND`.
pub const EV_GLOBAL_SOUND: i32 = 46;
/// `EV_GLOBAL_TEAM_SOUND`.
pub const EV_GLOBAL_TEAM_SOUND: i32 = 47;
/// `EV_BULLET_HIT_FLESH`.
pub const EV_BULLET_HIT_FLESH: i32 = 48;
/// `EV_BULLET_HIT_WALL`.
pub const EV_BULLET_HIT_WALL: i32 = 49;
/// `EV_MISSILE_HIT`.
pub const EV_MISSILE_HIT: i32 = 50;
/// `EV_MISSILE_MISS`.
pub const EV_MISSILE_MISS: i32 = 51;
/// `EV_MISSILE_MISS_METAL`.
pub const EV_MISSILE_MISS_METAL: i32 = 52;
/// `EV_RAILTRAIL`.
pub const EV_RAILTRAIL: i32 = 53;
/// `EV_SHOTGUN`.
pub const EV_SHOTGUN: i32 = 54;
/// `EV_BULLET`.
pub const EV_BULLET: i32 = 55;
/// `EV_PAIN`.
pub const EV_PAIN: i32 = 56;
/// `EV_DEATH1`.
pub const EV_DEATH1: i32 = 57;
/// `EV_DEATH2`.
pub const EV_DEATH2: i32 = 58;
/// `EV_DEATH3`.
pub const EV_DEATH3: i32 = 59;
/// `EV_OBITUARY`.
pub const EV_OBITUARY: i32 = 60;
/// `EV_POWERUP_QUAD`.
pub const EV_POWERUP_QUAD: i32 = 61;
/// `EV_POWERUP_BATTLESUIT`.
pub const EV_POWERUP_BATTLESUIT: i32 = 62;
/// `EV_POWERUP_REGEN`.
pub const EV_POWERUP_REGEN: i32 = 63;
/// `EV_GIB_PLAYER`.
pub const EV_GIB_PLAYER: i32 = 64;
/// `EV_SCOREPLUM`.
pub const EV_SCOREPLUM: i32 = 65;
/// `EV_PROXIMITY_MINE_STICK`.
pub const EV_PROXIMITY_MINE_STICK: i32 = 66;
/// `EV_PROXIMITY_MINE_TRIGGER`.
pub const EV_PROXIMITY_MINE_TRIGGER: i32 = 67;
/// `EV_KAMIKAZE`.
pub const EV_KAMIKAZE: i32 = 68;
/// `EV_OBELISKEXPLODE`.
pub const EV_OBELISKEXPLODE: i32 = 69;
/// `EV_OBELISKPAIN`.
pub const EV_OBELISKPAIN: i32 = 70;
/// `EV_INVUL_IMPACT`.
pub const EV_INVUL_IMPACT: i32 = 71;
/// `EV_JUICED`.
pub const EV_JUICED: i32 = 72;
/// `EV_LIGHTNINGBOLT`.
pub const EV_LIGHTNINGBOLT: i32 = 73;
/// `EV_DEBUG_LINE`.
pub const EV_DEBUG_LINE: i32 = 74;
/// `EV_STOPLOOPINGSOUND`.
pub const EV_STOPLOOPINGSOUND: i32 = 75;
/// `EV_TAUNT`.
pub const EV_TAUNT: i32 = 76;
/// `EV_TAUNT_YES`.
pub const EV_TAUNT_YES: i32 = 77;
/// `EV_TAUNT_NO`.
pub const EV_TAUNT_NO: i32 = 78;
/// `EV_TAUNT_FOLLOWME`.
pub const EV_TAUNT_FOLLOWME: i32 = 79;
/// `EV_TAUNT_GETFLAG`.
pub const EV_TAUNT_GETFLAG: i32 = 80;
/// `EV_TAUNT_GUARDBASE`.
pub const EV_TAUNT_GUARDBASE: i32 = 81;
/// `EV_TAUNT_PATROL`.
pub const EV_TAUNT_PATROL: i32 = 82;

/// Item definition (`gitem_t`); model/pickup/precache strings are owned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GItem {
    /// Spawning classname (`item_...`).
    pub classname: String,
    /// Pickup sound path.
    pub pickup_sound: String,
    /// World model paths (up to [`MAX_ITEM_MODELS`]).
    pub world_model: Vec<String>,
    /// HUD icon path.
    pub icon: String,
    /// Pickup display name.
    pub pickup_name: String,
    /// Ammo amount or powerup duration.
    pub quantity: i32,
    /// `IT_*` item type.
    pub gi_type: i32,
    /// Item tag (weapon/ammo index etc).
    pub gi_tag: i32,
    /// Space-separated pre-cache list.
    pub precaches: String,
    /// Space-separated sound list.
    pub sounds: String,
}

/// Player movement state (`pmove_t` data fields; C trace/pointcontents
/// callbacks are supplied by the host rather than raw function pointers).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pmove {
    /// Player state, modified in place.
    pub ps: PlayerState,
    /// User command for this move.
    pub cmd: UserCmd,
    /// Collision contents mask.
    pub tracemask: i32,
    /// Diagnostic verbosity.
    pub debug_level: i32,
    /// Suppress footsteps.
    pub no_footsteps: bool,
    /// Gauntlet attack touched something.
    pub gauntlet_hit: bool,
    /// Frame counter.
    pub framecount: i32,
    /// Number of touched entities.
    pub numtouch: usize,
    /// Touched entity numbers.
    pub touchents: [i32; 32],
    /// Player bounding box minimum.
    pub mins: [f32; 3],
    /// Player bounding box maximum.
    pub maxs: [f32; 3],
    /// Water contents type.
    pub watertype: i32,
    /// Water immersion level.
    pub waterlevel: i32,
    /// Horizontal speed.
    pub xyspeed: f32,
    /// Fixed move mode.
    pub pmove_fixed: i32,
    /// Fixed move duration.
    pub pmove_msec: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_string_ranges_match_q3() {
        assert_eq!(CS_MODELS, 32);
        assert_eq!(CS_SOUNDS, 288);
        assert_eq!(CS_PLAYERS, 544);
        assert_eq!(CS_LOCATIONS, 608);
        assert_eq!(CS_PARTICLES, 672);
        assert_eq!(CS_MAX, 736);
        assert_eq!(MAX_CONFIGSTRINGS, 1024);
    }

    #[test]
    fn core_enum_values_match_c() {
        assert_eq!(GT_FFA, 0);
        assert_eq!(WP_GAUNTLET, 1);
        assert_eq!(WP_PLASMAGUN, 8);
        assert_eq!(WP_NUM_WEAPONS, 11);
        assert_eq!(ET_PLAYER, 1);
        assert_eq!(PMF_INVULEXPAND, 16384);
        assert_eq!(EV_TAUNT_PATROL, 82);
    }
}
