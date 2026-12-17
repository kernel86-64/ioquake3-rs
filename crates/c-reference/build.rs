#[expect(
    clippy::too_many_lines,
    reason = "single build script assembling all C reference archives"
)]
fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let qcommon = root.join("../../code/qcommon");
    for file in [
        "../../code/qcommon/md4.c",
        "../../code/qcommon/md5.c",
        "../../code/qcommon/huffman.c",
        "../../code/qcommon/msg.c",
        "../../code/qcommon/q_math.c",
        "../../code/qcommon/q_shared.c",
        "../../code/qcommon/cmd.c",
        "../../code/qcommon/cvar.c",
        "../../code/qcommon/net_chan.c",
        "../../code/qcommon/cm_polylib.c",
        "../../code/botlib/l_crc.c",
        "../../code/botlib/l_libvar.c",
        "../../code/botlib/be_ai_gen.c",
        "../../code/qcommon/q_shared.h",
        "../../code/qcommon/qcommon.h",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    println!("cargo:rerun-if-changed=c/stubs.c");
    println!("cargo:rerun-if-changed=c/md4_ref.c");
    println!("cargo:rerun-if-changed=c/md5_ref.c");
    println!("cargo:rerun-if-changed=c/huffman_ref.c");
    println!("cargo:rerun-if-changed=c/msg_ref.c");
    println!("cargo:rerun-if-changed=c/q_math_ref.c");
    println!("cargo:rerun-if-changed=c/q_shared_ref.c");
    println!("cargo:rerun-if-changed=c/cmd_ref.c");
    println!("cargo:rerun-if-changed=c/cvar_ref.c");
    println!("cargo:rerun-if-changed=c/net_ref.c");
    println!("cargo:rerun-if-changed=c/poly_ref.c");
    println!("cargo:rerun-if-changed=c/netip_ref.c");
    println!("cargo:rerun-if-changed=c/files_ref.c");
    println!("cargo:rerun-if-changed=c/common_ref.c");
    println!("cargo:rerun-if-changed=c/vm_ref.c");
    println!("cargo:rerun-if-changed=../../code/qcommon/vm_interpreted.c");
    println!("cargo:rerun-if-changed=c/botlib_ref.c");
    println!("cargo:rustc-link-lib=m");

    cc::Build::new()
        .include(&qcommon)
        .include(root.join("../../code/botlib"))
        .warnings(false)
        .file("c/stubs.c")
        .file("c/md4_ref.c")
        .file("c/md5_ref.c")
        .file("c/huffman_ref.c")
        .file("c/msg_ref.c")
        .file("c/q_math_ref.c")
        .file("c/q_shared_ref.c")
        .file("../../code/qcommon/q_shared.c")
        .file("../../code/qcommon/cmd.c")
        .file("c/cmd_ref.c")
        .file("../../code/qcommon/cvar.c")
        .file("c/cvar_ref.c")
        .file("../../code/qcommon/net_chan.c")
        .file("../../code/qcommon/cm_polylib.c")
        .file("c/poly_ref.c")
        .file("c/net_ref.c")
        .file("../../code/botlib/l_crc.c")
        .file("../../code/botlib/l_libvar.c")
        .file("../../code/botlib/be_ai_gen.c")
        .file("c/botlib_ref.c")
        .file("../../code/qcommon/vm_interpreted.c")
        .file("c/vm_ref.c")
        .compile("ioq3_c_reference");

    let mut netip = cc::Build::new();
    netip
        .include(&qcommon)
        .warnings(false)
        .define("NET_CompareBaseAdrMask", "ref_real_NET_CompareBaseAdrMask")
        .define("NET_CompareAdr", "ref_real_NET_CompareAdr")
        .define("NET_IsLocalAddress", "ref_real_NET_IsLocalAddress")
        .define("Sys_SendPacket", "ref_ip_Sys_SendPacket")
        .define("NET_AdrToString", "ref_ip_NET_AdrToString")
        .define("Sys_StringToAdr", "ref_ip_Sys_StringToAdr")
        .file("../../code/qcommon/net_ip.c")
        .file("c/netip_ref.c")
        .compile("ioq3_netip_reference");

    let mut files = cc::Build::new();
    files
        .include(&qcommon)
        .warnings(false)
        .define(
            "FS_BaseDir_FOpenFileRead",
            "ref_files_FS_BaseDir_FOpenFileRead",
        )
        .define("FS_FCloseFile", "ref_files_FS_FCloseFile")
        .define("FS_FreeFile", "ref_files_FS_FreeFile")
        .define("FS_Read", "ref_files_FS_Read")
        .define("FS_ReadFile", "ref_files_FS_ReadFile")
        .define("FS_Write", "ref_files_FS_Write")
        .file("../../code/qcommon/files.c")
        .file("c/files_ref.c")
        .compile("ioq3_files_reference");

    let mut common = cc::Build::new();
    common
        .include(&qcommon)
        .warnings(false)
        .define("Hunk_AllocDebug", "ref_common_Hunk_AllocDebug")
        .define("Com_Filter", "ref_common_Com_Filter")
        .define("Com_FilterPath", "ref_common_Com_FilterPath")
        .define("Com_StringContains", "ref_common_Com_StringContains")
        .define("cl_packetdelay", "ref_common_cl_packetdelay")
        .define("com_cl_running", "ref_common_com_cl_running")
        .define("Com_DPrintf", "ref_common_Com_DPrintf")
        .define("Com_Error", "ref_common_Com_Error")
        .define("com_errorEntered", "ref_common_com_errorEntered")
        .define("com_legacyprotocol", "ref_common_com_legacyprotocol")
        .define("Com_Printf", "ref_common_Com_Printf")
        .define("com_protocol", "ref_common_com_protocol")
        .define("com_sv_running", "ref_common_com_sv_running")
        .define("com_timescale", "ref_common_com_timescale")
        .define("CopyString", "ref_common_CopyString")
        .define("demo_protocols", "ref_common_demo_protocols")
        .define("Field_CompleteCommand", "ref_common_Field_CompleteCommand")
        .define(
            "Field_CompleteFilename",
            "ref_common_Field_CompleteFilename",
        )
        .define("S_MallocDebug", "ref_common_S_MallocDebug")
        .define("sv_packetdelay", "ref_common_sv_packetdelay")
        .define("Z_Free", "ref_common_Z_Free")
        .define("Z_MallocDebug", "ref_common_Z_MallocDebug")
        .file("../../code/qcommon/common.c")
        .file("c/common_ref.c")
        .compile("ioq3_common_reference");
}
