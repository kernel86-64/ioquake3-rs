use ioq3_c_reference as c;
use ioq3_qcommon::msg::{Msg, MsgError};

#[test]
fn msg_copy_matches_c() {
    let mut cases = 0_usize;
    let mut diffs = 0_usize;
    for bytes in [&b""[..], b"a", b"hello world", &[0_u8; 40][..]] {
        let mut src = Msg::new(128);
        for &b in bytes {
            src.write_byte(i32::from(b));
        }
        src.begin_reading();
        let _ = src.read_byte();
        let mut csrc = c::RefMsg::new(128, false);
        for &b in bytes {
            csrc.write_byte(i32::from(b));
        }
        csrc.begin_reading();
        let _ = csrc.read_byte();
        let rdst = Msg::copy_from(&src, 128).expect("copy");
        let mut cdst = c::RefMsg::new(128, false);
        cdst.copy_from_msg(&csrc);
        cases += 1;
        if usize::try_from(rdst.cursize()).unwrap_or(0) != cdst.cursize()
            || rdst.readcount() != cdst.readcount()
            || rdst.bit() != cdst.bit()
            || rdst.overflowed() != cdst.overflowed()
            || rdst.oob() != cdst.oob()
            || rdst.data() != cdst.data()
        {
            diffs += 1;
            eprintln!("DIFF copy {bytes:?}");
        }
        let cur = usize::try_from(src.cursize()).unwrap_or(0);
        let too_small = Msg::copy_from(&src, cur.saturating_sub(1));
        if cur == 0 {
            assert!(too_small.is_ok());
        } else {
            assert!(matches!(too_small, Err(MsgError::CopyTooSmall { .. })));
        }
    }
    println!("msg copy: {cases} comparisons, {diffs} differences");
    assert_eq!(diffs, 0);
}
