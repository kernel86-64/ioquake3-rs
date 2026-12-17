//! Port of `code/botlib/l_crc.c` (CCITT/XMODEM 16-bit CRC).

use crate::crc_table::CRC_TABLE;

pub const CRC_INIT_VALUE: u16 = 0xffff;
pub const CRC_XOR_VALUE: u16 = 0x0000;

/// `CRC_Init`.
#[must_use]
pub const fn crc_init() -> u16 {
    CRC_INIT_VALUE
}

/// `CRC_ProcessByte`.
#[must_use]
pub fn crc_process_byte(crc: u16, data: u8) -> u16 {
    let index = usize::from((crc >> 8) ^ u16::from(data));
    (crc << 8) ^ CRC_TABLE.get(index).copied().unwrap_or(0)
}

/// `CRC_Value`.
#[must_use]
pub const fn crc_value(crc: u16) -> u16 {
    crc ^ CRC_XOR_VALUE
}

/// `CRC_ProcessString`; `length` is taken in bytes.
#[must_use]
pub fn crc_process_string(data: &[u8], length: usize) -> u16 {
    let mut crc = crc_init();
    for &byte in data.iter().take(length) {
        let index = usize::from((crc >> 8) ^ u16::from(byte));
        crc = (crc << 8) ^ CRC_TABLE.get(index).copied().unwrap_or(0);
    }
    crc_value(crc)
}

/// `CRC_ContinueProcessString` (C takes signed `char*`; ASCII bytes match).
pub fn crc_continue_process_string(crc: &mut u16, data: &[u8], length: usize) {
    for &byte in data.iter().take(length) {
        let index = usize::from((*crc >> 8) ^ u16::from(byte));
        *crc = (*crc << 8) ^ CRC_TABLE.get(index).copied().unwrap_or(0);
    }
}
