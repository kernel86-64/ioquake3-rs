//! Client-game (`cgame`) QVM host and syscall bridge (`code/client/cl_cgame.c`).

pub mod cg_draw;
pub mod cg_effects;
pub mod cg_ents;
pub mod cg_localents;
pub mod cg_main;
pub mod cg_newdraw;
pub mod cg_obituary;
pub mod cg_public;
pub mod cg_runtime;
pub mod cg_shadows;
pub mod cg_snapshot;
pub mod cg_view;
pub mod cg_vm;
pub mod cg_weapons;
pub use ioq3_qcommon::roq as cin;
pub mod cl_avi;
pub mod cl_demo_rec;
pub mod cl_input;
pub mod cl_keys;
pub mod cl_main;
pub mod cl_parse;
pub mod demo;
