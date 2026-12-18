#![cfg(all(target_os = "linux", target_endian = "little"))]

use ioq3_botlib::aas_data::AasData;
use ioq3_botlib::aas_file::{AAS_HEADER_SIZE, AAS_IDENT, AasFile};
use std::{path::PathBuf, process::Command};

fn i32s(values: &[i32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn f32s(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_bits().to_le_bytes())
        .collect()
}

#[expect(
    clippy::expect_used,
    reason = "fixture offsets and header indices are statically bounded"
)]
fn fixture(version: u32) -> Vec<u8> {
    let lumps = [
        [
            i32s(&[0x1020_3040, -1_234_567]),
            f32s(&[-1.25, 2.5, -3.75, 4.125, -5.25, 6.5]),
        ]
        .concat(),
        f32s(&[7.25, -8.5, 9.75]),
        [f32s(&[-10.125, 11.25, -12.5, 13.75]), i32s(&[0x1234_5678])].concat(),
        i32s(&[-23_456_789, 1_987_654_321]),
        i32s(&[-0x123_4567]),
        i32s(&[
            0x1122_3344,
            -0x123_4567,
            0x234_5678,
            -0x345_6789,
            0x456_789a,
            -0x567_89ab,
        ]),
        i32s(&[-0x678_9abc]),
        [
            i32s(&[0x1234_5678, -0x123_4567, 0x234_5678]),
            f32s(&[
                -14.25, 15.5, -16.75, 17.125, -18.25, 19.5, -20.75, 21.875, -22.0,
            ]),
        ]
        .concat(),
        i32s(&[
            0x1234_5678,
            -0x123_4567,
            0x234_5678,
            -0x345_6789,
            0x456_789a,
            -0x567_89ab,
            0x678_9abc,
        ]),
        [
            i32s(&[0x1234_5678, -0x123_4567, 0x234_5678]),
            f32s(&[-23.125, 24.25, -25.5, 26.75, -27.875, 28.0]),
            i32s(&[-0x345_6789]),
            0xfedcu16.to_le_bytes().to_vec(),
            vec![0, 0],
        ]
        .concat(),
        i32s(&[0x1234_5678, -0x123_4567, 0x234_5678]),
        i32s(&[
            0x1234_5678,
            -0x123_4567,
            0x234_5678,
            -0x345_6789,
            0x456_789a,
        ]),
        i32s(&[-0x567_89ab]),
        i32s(&[0x1234_5678, -0x123_4567, 0x234_5678, -0x345_6789]),
    ];
    let mut bytes = vec![0; AAS_HEADER_SIZE];
    bytes[0..4].copy_from_slice(&AAS_IDENT.to_le_bytes());
    bytes[4..8].copy_from_slice(&version.to_le_bytes());
    bytes[8..12].copy_from_slice(&1234_i32.to_le_bytes());
    let mut offset = AAS_HEADER_SIZE;
    for (index, lump) in lumps.iter().enumerate() {
        let descriptor = 12 + index * 8;
        bytes[descriptor..descriptor + 4].copy_from_slice(
            &i32::try_from(offset)
                .expect("fixture field fits wire integer")
                .to_le_bytes(),
        );
        bytes[descriptor + 4..descriptor + 8].copy_from_slice(
            &i32::try_from(lump.len())
                .expect("fixture field fits wire integer")
                .to_le_bytes(),
        );
        bytes.extend_from_slice(lump);
        offset += lump.len();
    }
    if version == 5 {
        for (index, byte) in bytes[8..AAS_HEADER_SIZE].iter_mut().enumerate() {
            *byte ^= u8::try_from(index)
                .expect("fixture field fits wire integer")
                .wrapping_mul(119);
        }
    }
    bytes
}

fn push_int(out: &mut Vec<u32>, value: i32) {
    out.push(value.cast_unsigned());
}

fn push_float(out: &mut Vec<u32>, value: f32) {
    out.push(value.to_bits());
}

#[expect(
    clippy::too_many_lines,
    reason = "one ordered scalar manifest mirrors all AAS records"
)]
fn rust_scalars(data: &AasData) -> Vec<u32> {
    let mut out = Vec::new();
    for r in &data.bboxes {
        push_int(&mut out, r.presence_type);
        push_int(&mut out, r.flags);
        for v in r.mins.into_iter().chain(r.maxs) {
            push_float(&mut out, v);
        }
    }
    for r in &data.vertices {
        for v in r {
            push_float(&mut out, *v);
        }
    }
    for r in &data.planes {
        for v in r.normal {
            push_float(&mut out, v);
        }
        push_float(&mut out, r.dist);
        push_int(&mut out, r.plane_type);
    }
    for r in &data.edges {
        for v in r.vertices {
            push_int(&mut out, v);
        }
    }
    for v in &data.edge_index {
        push_int(&mut out, *v);
    }
    for r in &data.faces {
        for v in [
            r.plane_num,
            r.face_flags,
            r.num_edges,
            r.first_edge,
            r.front_area,
            r.back_area,
        ] {
            push_int(&mut out, v);
        }
    }
    for v in &data.face_index {
        push_int(&mut out, *v);
    }
    for r in &data.areas {
        for v in [r.area_num, r.num_faces, r.first_face] {
            push_int(&mut out, v);
        }
        for v in r.mins.into_iter().chain(r.maxs).chain(r.center) {
            push_float(&mut out, v);
        }
    }
    for r in &data.area_settings {
        for v in [
            r.contents,
            r.area_flags,
            r.presence_type,
            r.cluster,
            r.cluster_area_num,
            r.num_reachable_areas,
            r.first_reachable_area,
        ] {
            push_int(&mut out, v);
        }
    }
    for r in &data.reachability {
        for v in [r.area_num, r.face_num, r.edge_num] {
            push_int(&mut out, v);
        }
        for v in r.start.into_iter().chain(r.end) {
            push_float(&mut out, v);
        }
        push_int(&mut out, r.travel_type);
        out.push(u32::from(r.travel_time));
    }
    for r in &data.nodes {
        push_int(&mut out, r.plane_num);
        for v in r.children {
            push_int(&mut out, v);
        }
    }
    for r in &data.portals {
        for v in [
            r.area_num,
            r.front_cluster,
            r.back_cluster,
            r.cluster_area_num[0],
            r.cluster_area_num[1],
        ] {
            push_int(&mut out, v);
        }
    }
    for v in &data.portal_index {
        push_int(&mut out, *v);
    }
    for r in &data.clusters {
        for v in [
            r.num_areas,
            r.num_reachability_areas,
            r.num_portals,
            r.first_portal,
        ] {
            push_int(&mut out, v);
        }
    }
    out
}

#[test]
fn decoded_records_match_c_endian_swap_for_v4_and_v5() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../");
    let exe = std::env::temp_dir().join(format!("ioq3-aas-ref-{}", std::process::id()));
    let output = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
        .current_dir(&root)
        .args([
            "-O0",
            "-ffunction-sections",
            "-fdata-sections",
            "-Wl,--gc-sections",
            "-Icode",
            "-Icode/qcommon",
            "-Icode/botlib",
            "crates/botlib/tests/aas_swap_ref.c",
            "code/botlib/be_aas_file.c",
            "-o",
        ])
        .arg(&exe)
        .output()
        .expect("compile C AAS reference");
    assert!(
        output.status.success(),
        "C reference compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let c = Command::new(&exe).output().expect("run C AAS reference");
    let _ = std::fs::remove_file(exe);
    assert!(c.status.success());
    let expected: Vec<u32> = String::from_utf8(c.stdout)
        .expect("C reference output is UTF-8")
        .split_whitespace()
        .map(|word| u32::from_str_radix(word, 16).expect("C output contains hex scalar"))
        .collect();
    assert_eq!(expected.len(), 69, "C reference scalar count");
    for version in [4, 5] {
        let bytes = fixture(version);
        let decoded =
            AasData::decode(&AasFile::parse(&bytes).expect("valid synthetic AAS fixture"));
        assert_eq!(decoded.version, version);
        assert_eq!(decoded.bsp_checksum, 1234);
        let actual = rust_scalars(&decoded);
        assert_eq!(actual.len(), 69, "Rust scalar count for AAS v{version}");
        for (field, (actual, reference)) in actual.into_iter().zip(&expected).enumerate() {
            assert_eq!(
                actual, *reference,
                "decoded scalar {field} bits for AAS v{version}"
            );
        }
    }
}
