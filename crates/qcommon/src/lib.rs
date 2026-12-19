//! Ported `qcommon` leaf modules from ioquake3.

pub mod cm_bounds;
pub mod cm_load;
pub mod cm_patch;
pub mod cm_polylib;
pub mod cm_test;
pub mod cm_trace;
pub mod cmd;
pub mod com_frame;
pub mod common;
pub mod config_io;
pub mod cvar;
pub mod entity_state;
pub mod files;
pub mod filters;
pub mod http_dl;
pub mod huffman;
pub mod hunk;
pub mod loopback;
pub mod master;
pub mod md4;
pub mod md5;
pub mod msg;
mod msg_hdata;
pub mod net;
pub mod net_ip;
pub mod pak;
pub mod paks_download;
pub mod player_state;
pub mod q3asm;
pub mod q3cpp;
pub mod q_math;
mod q_math_tables;
pub mod q_shared;
pub mod roq;
pub mod sys;
pub mod vfs;
pub mod vm;
pub mod vm_disasm;

/// Compute the ioq3 block checksum (MD4 digest XOR-reduced to 32 bits).
#[must_use]
pub fn block_checksum(buffer: &[u8]) -> u32 {
    md4::block_checksum(buffer)
}

/// Compute the ioq3 MD5 digest of a byte slice.
#[must_use]
pub fn md5_digest(data: &[u8]) -> [u8; 16] {
    md5::md5(data)
}
