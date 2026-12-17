use ioq3_qcommon::pak::PakSet;

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn make_stored_zip(name: &str, data: &[u8]) -> Vec<u8> {
    let name_bytes = name.as_bytes();
    let mut out = Vec::new();
    let local_offset = 0_u32;
    // Local file header.
    push_u32(&mut out, 0x0403_4b50);
    push_u16(&mut out, 20);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u32(&mut out, 0);
    push_u32(&mut out, u32::try_from(data.len()).unwrap_or(0));
    push_u32(&mut out, u32::try_from(data.len()).unwrap_or(0));
    push_u16(&mut out, u16::try_from(name_bytes.len()).unwrap_or(0));
    push_u16(&mut out, 0);
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(data);
    // Central directory entry.
    let cd_offset = u32::try_from(out.len()).unwrap_or(0);
    push_u32(&mut out, 0x0201_4b50);
    push_u16(&mut out, 20);
    push_u16(&mut out, 20);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u32(&mut out, 0);
    push_u32(&mut out, u32::try_from(data.len()).unwrap_or(0));
    push_u32(&mut out, u32::try_from(data.len()).unwrap_or(0));
    push_u16(&mut out, u16::try_from(name_bytes.len()).unwrap_or(0));
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u32(&mut out, 0);
    push_u32(&mut out, local_offset);
    out.extend_from_slice(name_bytes);
    let cd_size = u32::try_from(out.len()).unwrap_or(0) - cd_offset;
    // End of central directory.
    push_u32(&mut out, 0x0605_4b50);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, 1);
    push_u16(&mut out, 1);
    push_u32(&mut out, cd_size);
    push_u32(&mut out, cd_offset);
    push_u16(&mut out, 0);
    out
}

#[test]
fn pak_lookup_is_case_insensitive() {
    let dir = std::env::temp_dir().join(format!("ioq3_pak_case_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let zip = make_stored_zip("Models/Skull/Ribcage.TGA", b"texture-data");
    std::fs::write(dir.join("pak0.pk3"), zip).expect("write pak");
    let paks = PakSet::open(&dir).expect("open pak set");
    assert_eq!(
        paks.read_file("models/skull/ribcage.tga").expect("read"),
        Some(b"texture-data".to_vec())
    );
    assert_eq!(
        paks.read_file("MODELS/SKULL/RIBCAGE.TGA").expect("read"),
        Some(b"texture-data".to_vec())
    );
    assert_eq!(
        paks.read_file("Models/Skull/Ribcage.TGA").expect("read"),
        Some(b"texture-data".to_vec())
    );
    assert_eq!(paks.read_file("missing.tga").expect("read"), None);
    let _ = std::fs::remove_dir_all(&dir);
}
