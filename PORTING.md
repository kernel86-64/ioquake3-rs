# Porting notes — ioquake3 → Rust

The parity agreement is in [`PARITY-CONTRACT.md`](PARITY-CONTRACT.md); this
file records what the reviewer needs: correspondence, divergences, quirks,
follow-ups and verification.

## Thin-client track — HW0 window milestone

Prioritized to reach a visible window earlier: `crates/client` (`ioquake3`
binary) now opens an SDL2 window with an OpenGL context via system FFI
(`libSDL2`, `libGL`) and runs an animated clear/swap loop. This is milestone
HW0 (window spike), not game rendering yet.

```bash
cargo run -p ioquake3                  # opens the 1280x720 window, Esc/close to quit
cargo run -p ioquake3 -- --frames 120  # bounded smoke run
```

Smoke verification: `cargo run --offline -q -p ioquake3 -- --frames 5` exited 0
on the local display.

### HW1 — assets + real BSP map in the window

`crates/client` now reads `baseq3/pak*.pk3` with a minimal PK3/ZIP reader
(`assets.rs`, `flate2` for deflate), parses IBSP v46 geometry
(`bsp.rs`: draw vertices, indices, planar/triangle-soup surfaces, bounds),
and draws the map with legacy OpenGL vertex arrays in the SDL2 window
(`--map q3dm1` default, rotating overhead camera). Default `--basedir` is
`/mnt/TOSHIBA2TB/Games/q3a/baseq3/`; override with `--basedir DIR`.
### HW2 — textured BSP surfaces

`bsp.rs` now also parses the shader-name lump and draw-vertex `st` texture
coordinates; `assets.rs` resolves texture images (`.tga/.jpg/.png`) from the
PK3s and `platform.rs` uploads RGBA GL textures with a checker fallback,
draws with `GL_TEXTURE_2D` + texture coordinate arrays, and uses a Z-up
look-at orbit camera. q3dm1 loads 13,978 vertices / 1,984 renderable
surfaces with all direct texture images decoding; smoke run
`cargo run --offline -q -p ioquake3 -- --frames 10 --map q3dm1` exited 0.
### HW3 — spawn camera, fly controls, lightmaps

`bsp.rs` parses the entity lump for `info_player_*` spawn origin/yaw and the
lightmap lump + per-vertex lightmap UVs. The client starts at a map spawn,
supports WASD movement (Shift boost), mouse look, Space/Ctrl vertical
movement, Esc quit, and renders base textures multiplied by 128x128 BSP
lightmaps through GL multitexture (unit 1 combine: `PREVIOUS * TEXTURE`).
### HW4 — shader script resolution

`assets.rs` parses `scripts/*.shader` blocks for `qer_editorimage` fallback and
`surfaceparm nodraw`; `platform.rs` skips nodraw shaders (caulk/clip/hint/
weaponclip/donotenter) and resolves missing direct textures through the
editor-image fallback (transparent skin/liquid/sky/flame shaders). Smoke run
`--frames 10 --map q3dm1` exit 0; clippy clean; 10 differential tests green.
### HW5 — quadratic Bezier patches

`bsp.rs` tessellates surface type 2 (MST_PATCH): parses `patchWidth`/
`patchHeight`, evaluates each 3x3 quadratic Bezier control block at 4x4
subdivisions, appends tessellated positions / `st` / lightmap UVs and triangle
indices to the map mesh, and renders them with the same texture + lightmap
path. q3dm1 now reports 2,097 renderable surfaces (including patches); smoke
run `--frames 10 --map q3dm1` exit 0. ### HW6 — walking collision + texture mipmaps

Added a thin-client triangle mesh collider (`collision.rs`) built from the BSP
index buffer (17,383 triangles for q3dm1) with Moller-Trumbore ray tests:
WASD now walks with gravity/jump (Space), floor snapping / step-up (18u),
axis-separated wall sliding with 15u player radius, eye height 50u, and
respawn if falling out of the map. Base RGBA textures now generate GL mipmaps
(`GL_LINEAR_MIPMAP_LINEAR`); lightmaps stay GL_LINEAR. Smoke run
`--frames 20 --map q3dm1` exit 0. This triangle collider is a temporary
thin-client stand-in; the real `qcommon/cm_*` brush/BSP collision port is
still on the regular track. The remaining missing sky editor image
(`stars_red.tga`) uses the checker fallback. This thin track is a
temporary shortcut; qcommon `cmd`/`cvar`/`files` and normal waves resume
after the window is proven on real assets.

## Item correspondence (first vertical slice)

| C source | Rust item | Status |
|---|---|---|
| `code/game/bg_pmove.c` / `bg_slidemove.c` baseq3 shared player movement | `crates/game/src/bg_pmove.rs`, `bg_slidemove.rs`, `bg_pmove/{events,motion}.rs`; public `bg_pmove::{PmoveHost, pmove, pmove_single, pm_update_view_angles}` | Ported baseq3 command movement, sliding/step resolution, ground/allsolid correction, duck/water sampling, air/water/ground movement and predictable movement events; thin client supplies collision callbacks backed by qcommon `ClipMap` |
| `code/qcommon/md4.c` `struct mdfour`, `mdfour*`, `Com_BlockChecksum` | `crates/qcommon/src/md4.rs` `Md4State`, `md4_digest`, `block_checksum` (crate re-export `block_checksum`) | ported |
| `code/qcommon/md5.c` `MD5Init`/`MD5Update`/`MD5Final` | `crates/qcommon/src/md5.rs` `Md5` streaming context, `md5` | ported |
| `code/qcommon/md5.c` `Com_MD5File` | deferred with `FS_*` in the `files` slice | not in this slice |
| `code/qcommon/huffman.c` `Huff_*`, `huff_t`, `get_ppnode`/`free_ppnode`, `increment`, `Huff_addRef`, `Huff_Compress`, `Huff_Decompress` | `crates/qcommon/src/huffman.rs` `Huffman`, `MessageHuffman`, `huff_compress`, `huff_decompress` | ported (index-based tree/slot pool, no raw pointers) |
| `code/qcommon/msg.c` non-delta `MSG_*`, `MSG_HashKey`, `MSG_WriteDeltaUsercmdKey`, `MSG_ReadDeltaUsercmdKey`, usercmd key/float helpers | `crates/qcommon/src/msg.rs` `Msg`, `UserCmd`, `MsgError`, `hash_key` | ported |
| `code/qcommon/msg.c` delta entity/playerstate tables, `MSG_ReportChangeVectors_f`, `MSG_Copy` | deferred to the entity/playerstate / callers slice | not in this slice |
| `code/qcommon/q_math.c` (all scalar, angle, vector, matrix, bounds, plane and color helpers + `bytedirs` table) | `crates/qcommon/src/q_math.rs`, `q_math_tables.rs`: `Vec3`/`Vec4`/`Mat3`, `CPlane`, `q_rand`/`q_random`/`q_crandom`, `dir_to_byte`, `vectoangles`, `angle_vectors`, `vector_normalize`, `box_on_plane_side`, `q_rsqrt`, `q_isnan`, `q_acos`, etc. | ported |
| `code/qcommon/md5.c` `Com_MD5File` | `crates/qcommon/src/md5.rs` `md5_file` | ported (Rust returns `io::Error` for missing file vs C empty string) |
| `code/qcommon/cm_polylib.c` (`BaseWindingForPlane`, `ClipWindingEpsilon`, `ChopWindingInPlace`, `ChopWinding`, `WindingPlane/Area/Bounds/Center`, `ReverseWinding`, `WindingOnPlaneSide`, `AddWindingToConvexHull`, `RemoveColinearPoints`) | `crates/qcommon/src/cm_polylib.rs` (`Winding`, `base_winding_for_plane`, `clip_winding_epsilon`, `chop_*`, `winding_*`, `reverse_winding`, `add_winding_to_convex_hull`, `remove_colinear_points`) | ported; arena-count `AllocWinding`/`FreeWinding` bookkeeping not needed |
| `code/qcommon/common.c` string filters (`Com_StringContains`, `Com_Filter`, `Com_FilterPath`) | `crates/qcommon/src/filters.rs` | ported (wildcards `*`/`?`/`[a-z]`/`[[`, case folding, path normalization/MAX_QPATH; 190 C-UB past-NUL inputs skipped) |
| `code/qcommon/files.c` pure path helpers (`FS_FilenameCompare`, `FS_PathCmp`, `FS_IsExt`, `FS_ConvertPath`, `FS_CheckDirTraversal`, `FS_InvalidGameDir`, `FS_SortFileList`, `FS_IsDemoExt`, `FS_idPak`, `FS_FileInPathExists`) | `crates/qcommon/src/files.rs` | ported; C reference builds `files.c` in a separate renamed-symbol archive |
| `code/qcommon/net_ip.c` `NET_CompareBaseAdrMask`/`NET_CompareBaseAdr`/`NET_CompareAdr`/`NET_IsLocalAddress`/`NET_AdrToString`/`NET_AdrToStringwPort`/`Sys_IsLANAddress`, `Sys_StringToAdr` (numeric) | `crates/qcommon/src/net.rs` `NetAdr::{compare_base_adr_mask, compare_base_adr, compare_adr, is_local_address, adr_to_string, adr_to_string_with_port, is_lan_address, string_to_adr}` | ported for loopback/bot/IPv4/IPv6; C reference compiles `net_ip.c` in a separate renamed-symbol archive |
| `code/qcommon/q_shared.c` `Com_SkipCharset`/`Com_SkipTokens` | `crates/qcommon/src/q_shared.rs` `com_skip_charset`, `com_skip_tokens` | ported (offsets; C string terminates at NUL) |
| `code/botlib/be_ai_gen.c` (`GeneticSelection`, `GeneticParentsAndChildSelection`) | `crates/botlib/src/genetic.rs` | ported deterministic weighted selection; C's `random() * numranks` fallback is UB, Rust uses a caller-supplied fallback seed |
| `code/botlib/l_crc.c`, `l_libvar.c` (CCITT CRC + bot library variable list) | `crates/botlib/src/crc.rs`, `libvar.rs` (`crc_*`, `LibVarSystem`, `lib_var_string_value`) | ported; `l_memory`/`l_precomp`/`l_script`/`l_struct` ported in `memory.rs`, `precomp.rs`, `script.rs`, `structs.rs` |
| `code/botlib/aasfile.h` header/lump structs and header portion of `be_aas_file.c` `AAS_LoadAASFile` | `crates/botlib/src/aas_file.rs` (`AasFile`, `LumpKind`, checked descriptors and borrowed lump slices) | AAS v4/v5 header, checksum, XOR handling and 14-lump directory; C-sized record alignment checked. Filesystem loading and `aasworld` remain deferred. |
| AAS lump record layouts in `code/botlib/aasfile.h` and `AAS_SwapAASData` in `be_aas_file.c` | `crates/botlib/src/aas_data.rs` (`AasData::decode`, typed record structs) | Owns typed vectors for all fourteen lumps, decoding little-endian fields and preserving f32 bit patterns. Reachability `face_num` and `edge_num` stay raw/opaque; its `u16` travel time is read at byte 40 and the C alignment padding bytes are ignored. Cross-record validation is a separate `AasData::validate` API. |
| `code/qcommon/net_chan.c` (netchan setup/transmit/fragment assembly/checksum/out-of-order + compat) | `crates/qcommon/src/net.rs` `NetChan`, `NetAdr`, `NetChanStats`, `gen_checksum` | ported; Udp loopback/queue/string-to-adr deferred with net_ip |
| `code/qcommon/cvar.c` core (store/hash flags, Get/Set2, validation/range, latch/ROM/INIT/CHEAT, restart/unset, info strings, descriptions) | `crates/qcommon/src/cvar.rs` `CvarSystem`, `Cvar`, `CvarError`, `cvar_validate_string` | core ported; console command callbacks and VM handle Register/Update deferred |
| `code/qcommon/vm_interpreted.c` (`VM_PrepareInterpreter`, `VM_CallInterpreted`, 60 opcodes) | `crates/qcommon/src/vm.rs` (`Vm`, `prepare_interpreter`, `call_interpreted`) | ported portable QVM interpreter (bytecode expansion/jump translation, integer/float ops, branches, calls, syscalls, stack frames, block copy); native JIT path in `vm.c` remains deferred |
| Real `vm/ui.qvm` runtime (original UI bytecode on Rust QVM interpreter) | `crates/q3ui/src/ui_vm.rs` (`UiVmRuntime`, `UiVmHost`, `DrawCall`, cvars/FS/shaders/sounds/fonts/math/memory/CD-key/key/fullscreen/UI traps) | runs original `ui.qvm` from latest `.pk3`: `UI_GETAPIVERSION`=4, `UI_INIT` (33 arenas/32 bots parsed), Menu_Cache registration, CD-key validation, `UIMENU_MAIN` fullscreen flag, `UI_REFRESH` with per-draw colors; integration test asserts real main-menu draw traffic |
| Real `q3_ui` window presentation | `crates/client/src/platform.rs`, `ui_present.rs` | loads `vm/ui.qvm` into the SDL/GL client, uploads registered UI shader textures, renders draw calls as textured alpha-blended quads in 2D ortho with 640x480 UI scaling, forwards SDL keys/mouse/buttons to `UI_KEY_EVENT`/`UI_MOUSE_EVENT`, black-clears fullscreen menu, toggles in-game menu on Escape |
| Drop-down console (`~` / `Shift+Esc`) port | `crates/client/src/console.rs`, `console_font.rs`, `platform.rs` | SDL_TEXTINPUT/key routing, `KEYCATCH_CONSOLE`-style input capture, wrapped 512-line scrollback, notify toasts, blinking cursor, `con_scale`/`scr_conspeed`/`con_autoclear`/`con_notify*` cvars, 64-entry history, word editing, Tab completion (commands + cvars), builtins `echo/clear/set/seta/sets/setu/toggle/print/cmdlist/cvarlist/quit` + `CmdSystem` dispatch, UI-VM cvar/command bridge, textured `console` + `bigchars` rendering |
| `code/qcommon/qfiles.h` MD3 static meshes + `tr_model.c` `R_LoadMD3`, `tr_surface.c` lat/lng normals | `crates/client/src/md3.rs`, `md3_normal.rs` | safe frame-0 MD3 parsing (header/frame/surface chain bounds, shader, triangle/tri-st/xyz-normal streaming, degenerate triangle skipping, local index validation, `1/64` position scale, packed lat/lng normal decode) with synthetic rejection + asset-backed tests |
| `code/renderergl1/tr_bsp.c` lightmap overbright shift, `tr_shader.c` shader stage flags, `bg_itemlist` pickup model lookup | `crates/qcommon/src/pak.rs`, `crates/client/src/item_models.rs`, `platform.rs` | `R_ColorShiftLightingBytes` (shift 2) lightmap upload, shader `surfaceparm sky/trans`, `blendfunc` additive/alpha and `animMap`/second map parsing, transparent world pass with depth-mask/blend handling, item classname -> MD3 pickup model map and spinning textured item models, main-menu 3D banner5.md3 refentity render |
| `code/qcommon/bsp`/`tr_bsp.c` per-surface draw vertex/index ranges + `collision.rs` spawn floor | `crates/client/src/bsp.rs`, `collision.rs` | remaps local surface indexes by `firstVert`, validates vertex/index ranges before/after patch tessellation; q3dm1 spawn floor regression test confirms all `info_player_deathmatch` spawns have floors (fixes falling through map on load) |
| `code/q3_ui/ui_atoms.c` text rendering + lifecycle/primitives + init/event/refresh + argv/cvar/console dispatch, `ui_qmenu.c` menu framework + widget/menu drawing, `ui_mfield.c` field editing/drawing/init/key, `ui_gameinfo.c` memory pool + `UI_ParseInfos`, `ui_credits.c` credit draw layouts | `crates/q3ui` (`types.rs`, `text.rs`, `qmenu.rs`, `atoms.rs`, `field_menu.rs`, `gameinfo.rs`, `credits_draw.rs`) | ported foundation: text/style/color rendering, menu init/bounds/cursor/navigation/widget keys/draw, mfield init/key/edit/draw, `UiSys` trap boundary incl. argv/cvar/console dispatch, menu stack/lifecycle, init scaling, key/mouse/refresh, 2D primitives, 128K info pool + `{key value}` infos parser, credit-screen text draw functions; 65 unit tests (C-reference differential wiring for UI next) |
| `code/qcommon/vm.c` symbols/helpers (`ParseHex`, `VM_SymbolToValue`, `VM_ValueToSymbol`, `VM_ValueToFunctionSymbol`, `VM_BlockCopy`, `VM_Call` arg packing) | `crates/qcommon/src/vm.rs` (`parse_hex`, `VmSymbol`, `Vm::{load_symbols_text, symbol_to_value, value_to_symbol, value_to_function_symbol, block_copy, call}`) | ported; `.map` parser uses `COM_Parse` and instruction-index translation |
| `code/qcommon/vm.c` `VM_LoadQVM` | `crates/qcommon/src/vm.rs` `Vm::parse_qvm`, `Vm::from_qvm` | ported header validation, data/literal/bss power-of-two allocation and byte swap, VER2 jump-table targets, setup of programStack/stackBottom |
| `code/qcommon/msg.c` `MSG_Copy` | `crates/qcommon/src/msg.rs` `Msg::copy_from` | ported (state/used-bytes copy; too-small target returns `MsgError::CopyTooSmall`) |
| `code/qcommon/msg.c` delta keys/angle (`MSG_WriteDeltaKey`, `MSG_ReadDeltaKey`, `MSG_WriteDeltaKeyFloat`, `MSG_ReadDeltaKeyFloat`, `MSG_WriteAngle`) | `crates/qcommon/src/msg.rs` | ported (masked integer deltas, float xor-key deltas, 8-bit angle) |
| `code/qcommon/msg.c` entity delta (`MSG_WriteDeltaEntity`, `MSG_ReadDeltaEntity`, `entityStateFields`) | `crates/qcommon/src/entity_state.rs` `EntityState`, `Msg::{write_delta_entity, read_delta_entity}` | ported (remove/unchanged/force/delta, float int-bias/full encoding, 52-word C layout mirror) |
| `code/qcommon/msg.c` playerstate delta (`MSG_WriteDeltaPlayerstate`, `MSG_ReadDeltaPlayerstate`, `playerStateFields`) | `crates/qcommon/src/player_state.rs` `PlayerState`, `Msg::{write_delta_playerstate, read_delta_playerstate}` | ported (48 fields, stats/persistant/ammo/powerup arrays, signed bit widths, float bias/full encoding, 117-word C layout mirror) |
| `code/qcommon/cmd.c` core (Cbuf, tokenizer, args, command registry, wait, execute dispatch) | `crates/qcommon/src/cmd.rs` `CmdSystem` | core ported; builtins `exec`/`vstr`/`echo`/`cmdlist`/completion deferred with files/cvar/console |
| `code/qcommon/q_shared.c` (path helpers, byte-order swaps, char classes, string/info helpers, compress + parser/matrices/hex) | `crates/qcommon/src/q_shared.rs`: byte-oriented `q_str*`/`q_is*`/`com_*`/`info_*`, `QInt64`, `Parser` with `parse_ext`/`match_token`/`skip_*`/matrix parsers | ported (variadic `Com_sprintf`/`va`/`COM_ParseError` printing omitted: Rust formatting/errors replace them) |

## Test correspondence

- `crates/c-reference` compiles the untouched C sources (`md4.c`, `md5.c`,
  `huffman.c`, `msg.c`) with minimal stubs and exposes safe wrappers; tests in
  `crates/qcommon/tests/differential.rs` feed the same inputs to both sides
  and compare bytes/values/state flags.
- Corpus results (full `cargo test -- --nocapture` output):

  | Area | Input cases / comparisons | Differences |
  |---|---|---:|
  | MD4 digest + `Com_BlockChecksum` | 156 inputs → 312 comparisons (fixed vectors, lengths 0..140, boundary lengths up to 8192) | 0 |
  | MD5 whole + streamed chunks | 156 inputs → 312 comparisons | 0 |
  | Adaptive Huffman compress/decompress | 530 input cases → 320 compared (210 skipped: C UB truncation/uninitialized byte), 1912 field comparisons over offsets 0/4/12 and 22 length classes | 0 on compared cases |
  | `msg delta extras`: integer/float key deltas across keys/widths/values, angle bytes | 2,059 comparisons | 0 |
  | `msg copy`: state/bytes copy for empty/short/40-byte messages | 4 comparisons | 0 |
  | `vm interpreter`: bytecode prepare/run, arithmetic/bit/float/branch/call/syscall/load/store/block-copy opcode matrix | 534 comparisons | 0 |
  | `vm qvm loader`: VER2/1.32b header, data/literal/bss layout, jump targets, end-to-end run, bad magic/truncated rejection | 7 comparisons | 0 |
  | `vm symbols/helpers`: `.map` token parsing, hex/symbol lookup, block copy bounds, `VM_Call` arg packing | 1 comparison + unit checks | 0 |
  | `q3_ui` foundation: text rendering, menu framework/navigation/widget keys+draw, mfield init/key/edit/draw, menu stack/lifecycle, init scaling, argv/cvar/console dispatch, key/mouse/refresh, 2D primitives, gameinfo pool/info parser, credits draw | 65 Rust unit tests (not differential yet) | 0 |
  | Real `vm/ui.qvm` runtime via Rust QVM interpreter: API v4, UI_INIT arena/bot parsing, Menu_Cache registration, CD-key validation, UIMENU_MAIN fullscreen, UI_REFRESH draw calls/colors | 2 asset-backed integration tests (real pak0/pak8 assets) + 3 host unit tests | 0 |
  | Client UI presentation: SDL key/mouse mapping, texture candidates, quad vertices, host shader handle lookup | 7 client unit tests + asset-backed window screenshot | 0 |
  | Client console: scrollback/wrap/colors, line editor, history, completion, builtins/cvars, notify/scrollback, SDL layout/mappings, console rendering | 22 client unit tests (16 console state + 4 font/color helpers + 2 platform mappings) + window screenshots (`--console`, `--console-cmd`) | 0 |
  | World/3D rendering: BSP surface-index remap + spawn-floor collision, MD3 parser + packed normal decoder, item pickup models, shader flags + lightmap overbright, model normal shading/blending | 14 new tests across client/qcommon (144 workspace tests debug+release) + real-asset q3dm1/q3dm7/menu screenshots | 0 |
  | Multi-stage shader parser + stage renderer, sky/trans blend modes, tcMod scroll/rotate/scale/turb, animMap cycling, first-person plasma viewmodel with bob/fire-kick | 8 new tests (4 pak shader parser, 3 view_bob, 1 viewmodel viewport/anim; 152 workspace tests debug+release) + real-asset screenshots | 0 |
  | Weapon slot switching (1..9) + `--weapon` and BSP PVS/leaf visibility culling | 5 new tests (2 weapon-select mapping, 3 BSP visibility synthetic/q3dm1; 157 workspace tests debug+release) + real-asset screenshots (`pvs_dm1`, `pvs_dm7`, rocket viewmodel) | 0 |
  | Collision BSP loader (`cm_load.c`) + bounds/vector helpers (`cm_test.c`/`cm_trace.c`) + VFS search-path/loose-file/pak writer (`files.c`/`pak.rs`) | 14 new tests (5 cm_load synthetic/q3dm1, 3 cm_bounds, 6 VFS/PakSet; 171 workspace tests debug+release) | 0 |
  | `cm_test`/`cm_trace`/`cm_patch` collision queries and patch integration, UDP socket/hostname networking, `common.c` command-line/frame-time helpers, real BSP collision in thin client, `--pitch` | 41 new qcommon/client tests; 258 workspace tests debug+release; q3dm1/q3dm7 real-asset screenshots | 0 |
  | `botlib` `l_log`/`l_memory`/`l_precomp`/`l_script`/`l_struct` parsers and tokenizers, `ioq3-game` crate (`bg_public`, `bg_misc`, `g_mem`) | 87 new tests (botlib 30, game 18, plus supporting tests); 258 workspace tests debug+release | 0 |
  | `entity delta`: remove/unchanged/force, int/float bias/full changes, encode bytes + read roundtrip | 148 comparisons | 0 |
  | `playerstate delta`: None/previous baselines, 10 targets, changed arrays/fields, encode bytes + read roundtrip | 44 comparisons | 0 |
  | MSG non-delta IO, OOB, bit-width matrix, overflow/truncation, lookahead, strings, `MSG_HashKey`, 200 usercmd delta roundtrips, Rust error paths | 4561 comparisons | 0 |
  | `q_math`: RNG/scalars, all angle helpers, vector/matrix/geometry/plane/bounds, `AngleVectors`, collision plane, `Q_rsqrt`/`Q_fabs`/`Q_isnan`/`Q_acos`, `ColorBytes` | 29,563 bit-exact comparisons | 0 |
  | `q_shared`: paths/extensions, byte-order swaps, char/string funcs, info strings, `COM_Compress`, parser tokens/lines/comments, skip braced/rest line, 1D/2D/3D matrices, hex | 413 comparisons | 0 |
  | `cmd` core: tokenizer quotes/comments/high bytes, args/argsFrom/argvBuffer/argsBuffer/sanitize, cbuf add/insert/execute/wait, command registry + execute dispatch, safe remove | 920 comparisons | 0 |
  | `cvar` core: init/cheats, Get/Set/Set2/SetValue, ROM/INIT/LATCH/CHEAT, range validation, user/VM/server flags, unset/restart, info strings, descriptions | 409 comparisons | 0 |
  | `netchan`: tx/fragments client/server compat both, rx fragment assembly, out-of-order/duplicate/bad-checksum, msg state & stats | 2,914 comparisons | 0 |
  | `md5_file`: files 0..5000 bytes, length limits, prefixes (incl NUL) | 140 comparisons | 0 |
  | `botlib` leaf: CRC init/byte/string/continue, libvar parser/CRUD, deterministic genetic selection/parents | 61 comparisons | 0 |
  | AAS header/lump reader: v4/v5 and XOR, 14 lump descriptors, record size alignment and malformed extents | Three asset-independent unit tests; separate q3dm1 C probe compares version/checksum/14 descriptors | 0 differences |
  | AAS typed records and graph validation: all fourteen C lump layouts, little-endian decode, float bit preservation, reference/span/index checks, root and node cycles | 2 decoder tests + 1 C differential fixture (69 scalar fields × v4/v5) + 8 validator tests, including 39 installed PK3 maps | 0 differences across 138 scalar comparisons |
  | `q_shared` skip charset/tokens (inputs/seps incl NUL, token counts -1..4; 47 C-UB past-NUL cases skipped) | 443 comparisons | 0 |
  | `cm_polylib`: base windings, clip/chop across planes/eps, plane/area/bounds/center/reverse/side/hull/colinear | 2,863 comparisons | 0 |
  | `net_ip`: 8 address types squared, IPv4/IPv6 bytes, masks -5..200, ports, local/string/LAN/numeric-parse checks | 25,131 comparisons | 0 |
  | `files` pure helpers: filename/path comparisons, extensions/namelen, conversion, traversal/gamedir checks, file-list sort, demo extensions/legacy protocols, id-pak/existence checks | 4,818 comparisons | 0 |
  | `filters`: string contains + wildcard filter/filter_path matrices (190 C-UB past-NUL inputs skipped) | 1,004 comparisons | 0 |
  | Baseq3 shared player movement: slide/free gravity and wall, holdable behavior, floor/wall/step fixtures and q3dm1 ClipMap checks | Six added movement/client regression tests; Linux C-reference fixture test; asset-gated q3dm1 checks | Fixture scenarios only; no broad gameplay corpus |

- Movement contract boundary: callers pass mutable `Pmove` state and a `PmoveHost` implementing trace and point-contents callbacks. The client adapter connects this API to `ioq3_qcommon::cm_load::ClipMap`; this is the current public Rust seam. It is not a production C ABI.

- The C reference is a test-support crate only; no production C/Rust FFI
  boundary was added.

## Intended divergences

- Global mutable state in C (`huffman.c` `bloc`, `msg.c` `msgHuff`) becomes
  local state and a `OnceLock` table in Rust; observable output is
  byte-identical on the covered corpus.
- **Source UB not reproduced:** `Huff_Compress` in C can write/read an
  uninitialized byte of its stack `seq[65536]` when the encoded stream lands
  on a byte boundary (`bloc += 8` copies an extra byte) or after the
  `maxoffset` truncation jump (`bloc = maxoffset + 1` is unaligned). The
  Rust port zero-initializes the scratch buffer and stays deterministic;
  tests compare only defined bytes and report the 210 skipped UB cases.
  Fixing the C bug is a follow-up, not part of this port.
- `ColorBytes3` in C leaves the high byte of its packed `unsigned` return
  uninitialized (`unsigned i;` then fills three bytes). Rust returns a
  zero high byte; the differential test compares the defined low 24 bits.
- On Linux/glibc, `q_shared.h`'s `#ifndef M_PI` is skipped because
  `<math.h>` already defines `M_PI` as a **double** macro. C therefore
  evaluates `DEG2RAD`, `AngleVectors`, `vectoangles` and `Q_acos` angle
  scaling in double precision before storing to `float`. The Rust port matches
  that actual C build behavior bit-for-bit (29,563 comparisons, 0 diffs);
  this is recorded so a future cleanup does not accidentally switch to f32
  `PI` and drift.
- `Com_Error` aborts on invalid programmer inputs (bad bit width, bad OOB
  width); `Msg::write_bits`/`Msg::read_bits` return `MsgError` instead, and
  `overflowed` is preserved on capacity overflow as the contract records.
- `Msg` owns its byte buffer (`Vec<u8>`) instead of borrowing a raw C buffer;
  the same `maxsize`/`cursize`/`readcount`/`bit` semantics are preserved.

## Quirks kept intact

- `q_math.c` uses `M_PI` promoted to double from glibc `math.h`; Rust helpers
  `deg_to_rad_c`/`angle_scale_c`/`atan2_deg`/`acos_c`/`sin_c`/`cos_c`/
  `sqrt_c` reproduce the double-precision libm call and final float rounding.
- `q_math.c` `AngleMod`/`AngleNormalize360` truncate a double-scaled angle to
  a signed int and mask with `& 65535`, including negative inputs.
- `Q_rsqrt` keeps the exact `0x5f3759df - (i >> 1)` bit hack and one Newton
  iteration; `Q_isnan` keeps the bit-trick implementation.
- `Q_acos` returns `+M_PI` for both `> M_PI` and `< -M_PI` conditions as in
  the source.
- `mdfour_update` zero-length double-tail path (`if n == 0` tail plus final
  tail); confirmed by the empty-input differential case matching the C
  output bit-for-bit.
- `Huff_Compress` header (`size` big-endian), `maxoffset = size << 3`,
  `bloc += 8` final padding byte, and NYT 8-bit MSB-first symbol emission.
- `MSG_ReadBits` sign-extension using the `bits` local mutated after partial
  byte handling.
- `MSG_WriteDeltaUsercmdKey` byte truncation and the `MSG_ReadDeltaUsercmdKey`
  `-128 -> -127` movement clamp for forward/right/up.
- `MSG_WriteString`/big-string sanitizing `%` and bytes >127 to `.` and
  writing an empty string on length overflow; `MSG_HashKey` uses the same
  sanitization weights.

## Follow-ups (not fixed during the port)

- Decide whether to fix the `mdfour` zero-length quirk after parity proof.
- Fix C `Huff_Compress` uninitialized-byte/maxoffset UB and then remove the
  skipped cases from the harness (or document the intended truncation rule).
- Port remaining `net_ip` hostname/socket helpers.
- Continue leaf-first with full `files`/FS VFS, `vm`, `cm_load`/`cm_trace`/
  `cm_patch`, remaining botlib parser/struct/AI modules, then server/game/
  client/renderer waves. Local Q3 assets are recorded in
  `docs/porting/ASSETS.md`.

## Verification

- `cargo build --offline --all-targets --all-features` — OK.
- `cargo test --offline --all-targets --all-features` — 267 passed (debug).
- `cargo test --offline --release --all-targets --all-features` — 267 passed.
- Differential corpora recorded above: 0 differences on compared cases; 210
  Huffman cases, 47 `Com_SkipTokens` cases, and 190 `Com_Filter` cases skipped
  because the C source has out-of-bounds/uninitialized behavior for those inputs.
- Client smoke (debug + release): q3dm1/q3dm7/q3tourney4/q3ctf1 exit 0;
  `--screenshot` emits 1280x720 PNG via glReadPixels + `image`.
- `cargo clippy --offline --all-targets --all-features` — zero warnings/errors.
### HW7 — item entity markers

`bsp.rs` now collects all BSP entities (classname + origin) during its
entity-lump parse (spawn selection unchanged). `platform.rs` draws colored
cube markers at weapon/ammo/armor/health/holdable/item origins using a
temporary white texturing path, then restores map vertex/texture arrays.
Smoke run `--frames 10 --map q3dm1` exit 0 (entity markers rendered in the
window). This is still a thin-client visual placeholder; game-module entity
logic comes with the `game`/`cgame` port.

- C `AngleVectors` uses function-static `sr/sp/sy/cr/cp/cy` temporaries (not
  re-entrant); the C reference wrapper serializes `AngleVectors`/`AnglesToAxis`
  calls with a mutex so parallel differential tests stay deterministic.
- `Com_SkipTokens` in `q_shared.c` post-increments `p` before the NUL check,
  reading one byte past the terminator when the loop starts at NUL or after a
  trailing separator run (UB); Rust treats NUL as terminator and the 47
  affected differential cases are skipped.

### HW8 — HUD crosshair + item pickup counter

Added a 2D crosshair overlay (GL_LINES after temporarily disabling depth/
texture/vertex arrays and restoring them), live window title with player
position / smoothed FPS / picked-up item count, and proximity item pickup:
walking near a weapon/ammo/armor/health/holdable/item marker removes it and
increments the counter. Smoke `--frames 20 --map q3dm1` exit 0.

- PK3 archive lookups are now ASCII case-insensitive (matching Quake FS),
  fixing `q3tourney4` `models/mapobjects/Skull/ribcage.tga` lookup.
- Shader `surfaceparm fog` is skipped like `nodraw` (no checker fog volumes
  in q3dm7/q3ctf1 until volumetric fog exists). Multi-map smoke q3dm1/6/7/11/17,
  q3tourney2/4, q3ctf1 all exit 0; release build succeeds.
- Added `--fov DEG` (default 60), `--sens FACTOR` (default 1.0) and `--noclip` free-fly options.
- Hold `Ctrl`/`C` to crouch (eye height eases 50→26u, movement speed 170).
- Added `--screenshot PATH` client option (glReadPixels + PNG via `image`).
- Added bottom-left 2D pickup category bars (weapon/ammo/armor/health/misc)
  and yellow crosshair flash for four frames on fire.
- Added `F` / left-mouse aim-pickup (ray/dot against nearest uncollected item marker within 4000u) and `--pos X Y Z` / `--yaw DEG` CLI options to start from an arbitrary pose.
- HUD title now breaks pickups down by item category (weapons, ammo,
  armor, health, misc).
- Pak reader moved from client into `qcommon::pak` (`PakSet`, `ShaderInfo`,
  `AssetError`, `DEFAULT_BASEDIR`) so the regular files/pk3 port can reuse it.
- Shader parser now also reads stage `map <path>` lines; missing editor images
  (`sky`, animated flame) resolve to their first non-`$lightmap` stage image.

- `cargo fmt --all -- --check` — OK (only port-created Rust files).
- `cargo run --offline -q -p ioquake3 -- --frames 5 --map q3dm1` — window/GL
  real-asset smoke test exited 0 on local display (q3dm1 from pak0.pk3).
  `--frames 8 --width 1280 --height 720 --screenshot PATH` renders the real
  `vm/ui.qvm` Quake III main menu (title art via cut_frame, items, copyright,
  cursor, 4:3 centered in widescreen with black bars) to PNG.
  `cargo clippy --all-targets --all-features` — 0 warnings/errors including
  the `ioquake3` client crate.

### HW9 — real `q3_ui` bytecode rendered in the client window

The SDL/GL thin client now loads `vm/ui.qvm` from the `.pk3` search path into
`ioq3_q3ui::ui_vm::UiVmRuntime` at startup, calls `UI_GETAPIVERSION`/`UI_INIT`/
`UI_SET_ACTIVE_MENU(UIMENU_MAIN)`, and refreshes the genuine Quake III UI
bytecode every frame. The host implements CD-key validation (`UI_GET_CDKEY` /
`UI_VERIFY_CDKEY`) so `UI_MainMenu` opens the real main menu instead of the CD
key prompt, tracks key states/overstrike/catcher, and records per-draw color in
`R_DrawStretchPic`. `crates/client/src/ui_present.rs` builds textured quad
vertices and resolves shader textures from `scripts/*.shader` + `.pk3` art;
`platform.rs` uploads/caches UI shader textures, draws the 2D ortho overlay
with alpha blending and 640x480 UI scaling, suppresses the 3D map/crosshair
while a fullscreen UI menu is active, and forwards SDL key/mouse/button events
(mapped to Q3 keycodes, scaled to 640x480 virtual units) to the UI VM. Escape
opens the in-game menu when the UI catcher is inactive. Verified by the
asset-backed integration test (`UI_MAIN` -> `UI_IS_FULLSCREEN` ->
`UI_REFRESH` >100 draw calls with colors) and a 1280x720 real-asset
screenshot showing the Quake III main menu. Known gap: the 3D banner model in
the main-menu header (`banner5.md3`) is captured as `R_AddRefEntityToScene` but
still requires an MD3/model renderer; UI sounds/cinematics also remain
host stubs. Null VM syscall pointer arguments now map to NULL (avoiding a
data-segment-0 clobber when `UI_CVAR_REGISTER` passes a null `vmCvar_t*`),
and LAN/ping/cinematic server-browser traps have zeroed host stubs so all
seven main-menu items open drawable submenus with no unhandled syscalls
(second asset-backed integration test traverses every item).
- Source-side sanitizer run (ASan/UBSan) on the full C build was not run in
  this session; the uninitialized `seq` byte is an MSan-class finding and is
  recorded above. The C reference library was compiled and exercised through
  the differential tests.

### HW10 — drop-down console (`~`) with commands, cvars, history and completion

`crates/client/src/console.rs` ports the console state machine from
`cl_console.c`/`cl_keys.c`: bounded wrapped scrollback with Q3 `^N` color
codes and notify timestamps, animated 0.5-screen drop-down using `scr_conspeed`,
`con_autoclear` toggle behavior, cursor/backspace/delete/arrow/Home/End/Ctrl
word movement, Ctrl+L clear, 64-entry command history with draft restore, and
Tab completion (longest common prefix + cycling) over commands and cvars.
Builtins `echo`, `clear`, `toggleconsole`, `togglemenu`, `quit`/`exit`,
`cmdlist`, `cvarlist`, `set`/`seta`/`sets`/`setu`, `toggle`, `print`, `map`,
`connect` and silent thin-client network/vid stubs execute through
`qcommon::cmd::CmdSystem` and `qcommon::cvar::CvarSystem`; unknown commands
print a diagnostic. `exec_ui_command` splits UI-generated commands
(newlines/semicolons) so the UI VM's `UI_CMD_EXECUTETEXT` output runs through
the same console, and UI/cvar state is synchronised both ways each frame
(`UI_CVAR_*`, `UI_PRINT`, `UI_CMD_EXECUTETEXT`).

`platform.rs` captures SDL2 `SDL_TEXTINPUT` for printable typing, detects
`` ` ``/`~` (symbol or grave scancode) and `Shift+Esc` as the console toggle
(with text-input swallowing so `~`/`` ` `` does not type into the line),
routes editing keys via Q3 keycodes, blocks game movement/mouse look while
the console is open, and draws the console in 2D GL using the real
`console` background shader and `gfx/2d/bigchars` 16x16 atlas with Q3 color
table, red separator line, prompt/cursor, version tag and translucent notify
toasts. `console_font.rs` holds glyph UV geometry and `^N` color parsing.
CLI helpers `--console` (open at startup) and `--console-cmd CMD` (execute
command(s) via `;`/newlines) are added for automation/screenshot verification.

Verified: 22 new client unit tests (130 workspace tests at that milestone);
`cargo clippy --offline --all-targets --all-features` zero warnings; 1280x720
real-asset screenshots with `--console --console-cmd "echo hello from quake
console; print con_scale"` and `--console-cmd "clear; set con_scale 2; echo
scaled console; print con_scale"` show scrollback, command output, prompt,
cursor, `con_scale` scaling and textures over the live Q3 main menu.

### HW11 — correct BSP world geometry, spawn floor, normal 3D rendering

Fixed the root BSP geometry bug: IBSP v46 `drawIndexes` are local to each
surface's `firstVert` vertex range, but the thin client had been drawing them
as global drawVert indexes. `bsp.rs` now keeps the raw index lump separate and
remaps planar/triangle-soup indexes (`global = firstVert + local`) while
keeping tessellated patch indexes global, validating vertex/index ranges,
triple alignment and final index bounds. `collision.rs` gains an asset-backed
q3dm1 regression test that every `info_player_deathmatch` spawn (and
`map.spawn`) has a floor within 0.5 units of `origin.z - 24` and >8000
collision triangles; the player no longer falls through the floor on map
load, and the world renders with its real gothic geometry.

World/3D rendering now matches Q3 gl1 more closely:
- lightmaps are uploaded through `R_ColorShiftLightingBytes` overbright shift
  (`shift = 2`, max-normalized) for correct windowed brightness;
- `ShaderInfo` captures `surfaceparm sky`/`trans`, `blendfunc` additive vs
  alpha, a second `map`/`animMap` target; transparent shader surfaces draw in
  a second pass with depth writes disabled and per-surface additive/alpha
  blending (grates, glass, flames, sky) while opaque surfaces draw first;
- added a safe MD3 static model parser (`md3.rs`) and packed-normal decoder
  (`md3_normal.rs`), with synthetic malformed-file rejection tests and
  asset-backed plasma/banner tests;
- item entities map to their real `bg_itemlist` pickup MD3 models
  (`item_models.rs`): health crosses, armor/shard, ammo boxes and weapons
  render as spinning, textured 3D models instead of placeholder cubes and
  disappear when collected; model shader names with extensions fall back to
  stripped shader-script names;
- the original UI VM's `R_AddRefEntityToScene` entity model handle is captured
  in `UiVmHost::entity_model`, and the real `models/mapobjects/banner/banner5.md3`
  "Quake III Arena" logo is rendered through a top 640x120 perspective viewport
  with gentle `Main_MenuDraw` yaw sway in the main menu;
- added `--no-ui` to bypass the VM menu for direct spawn/world screenshots.

Verified on real assets: q3dm1/q3dm7 load and render correctly (q3dm1 stays on
its spawn floor after 180 frames; q3dm7 3D wall torch model visible), main
menu renders the 3D banner logo, item models show textures/normal shading in
q3dm1/q3dm7, and `cargo fmt --check` / `cargo clippy --all-targets
--all-features` are clean (144 workspace tests debug+release).

### HW12 — multi-stage Q3 shader rendering + first-person weapon viewmodel

`crates/qcommon/src/pak.rs` now parses full multi-stage shader scripts with a
brace-aware state machine: `BlendFactor`, `RgbGen`, `AlphaGen`, `TcGen`,
`TcMod` (scroll/scale/rotate/turb/stretch), `ShaderStage` (map/animMap,
blendFunc aliases, depthWrite, lightmap/white/none special maps), `SkyParms`,
`cull`, `fog` and surfaceparm lists, while preserving the old fallback fields.

`crates/client/src/platform.rs` builds `PreparedShader`/`PreparedStage`
texture sets and renders BSP world surfaces through single-unit stage passes
(lightmap `$lightmap`, texture, additive/alpha/multiply blend functions,
`animMap` frame cycling, `tcMod` texture-matrix scrolling/rotation/scaling,
`GL_LEQUAL` coplanar passes) with opaque/transparent passes and per-stage
blend state. This restores real world textures under lightmaps and animated
sky/flame/liquid layers (`q3dm1`, `q3dm7` real-asset screenshots verified).

First-person 3D weapon viewmodel: `models/weapons2/plasma/plasma.md3` is
loaded with the existing MD3/texture pipeline and drawn in a dedicated
lower-right 3D viewport (`draw_viewmodel`) with textured/shaded/fire-blended
surfaces, movement bob/roll (`view_bob.rs`: `weapon_bob`, `fire_kick`), and
fire recoil; hidden while a fullscreen menu is active. The main menu continues
to show the 3D banner5.md3 logo. Added parser/shader/viewmodel/anim unit tests
(152 workspace tests debug+release), clippy/fmt clean.

### HW13 — weapon slot switching + PVS world culling

Added weapon loadout slots (`crates/client/src/weapon_select.rs`):
Q3 digit keys `1..9` map to gauntlet/machinegun/shotgun/grenade/rocket/rail/
lightning/plasma/bfg MD3 model paths (default plasma). `platform.rs` preloads
all nine viewmodels through `prepare_model_path`, switches `selected_weapon`
on digit key-down when gameplay input is active (UI/console inactive), resets
fire kick, and falls back to plasma if a slot fails to load. CLI `--weapon
1..9` selects the initial slot for automation/screenshots; real-asset
screenshot verified the rocket launcher viewmodel switching.

Extended `crates/client/src/bsp.rs` to parse IBSP v46 planes/nodes/leafs/
leafsurfaces/visibility lumps, track raw BSP surface -> rendered surface
mapping, and expose `BspVisibility::{cluster_visible, point_leaf,
visible_surfaces_from_point}`. `platform.rs` computes the PVS surface mask
from the camera eye each frame and skips culled surfaces in both opaque and
transparent world passes; malformed/missing visibility falls back to drawing
all surfaces. Real-asset q3dm1/q3dm7 screenshots confirmed culling preserves
the rendered world while reducing submitted geometry.

Verified: 157 workspace tests debug+release, clippy/fmt zero warnings, real
screenshots (`pvs_dm1.png`, `pvs_dm7.png`, `pvs_rocket.png`). Subagent work
split: DeepSeek Flash PVS/leaf parser, DeepSeek Free weapon-switching
integration (completed before its free usage limit), Qwen weapon slot mapping.

### HW14 — collision BSP loader, bounds math and filesystem VFS

Ported `code/qcommon/cm_load.c` into `crates/qcommon/src/cm_load.rs`:
IBSP v46 header/lump validation, shaders, planes/signbits, nodes, leafs,
leaf surfaces/brushes, submodels, brushes (`CM_BoundBrush` bounds + side
resolution and content flags resolved from shader contentFlags), visibility
lump parsing with the C fallback (`num_clusters=1`, all-visible `0xff`), and
collision queries `leaf_cluster`, `cluster_pvs`, `point_leaf`,
`point_contents`, `model_bounds`, `inline_model_count`. Patch collision
tessellation (`cm_patch.c`) remains a documented follow-up. Asset-backed
`q3dm1` test validates 94 shaders, 987 brushes, 6443 brush sides and confirms
the deathmatch spawn is non-solid while solid/clip volumes report expected
contents.

Added `crates/qcommon/src/cm_bounds.rs` with `bounds_intersect`,
`bounds_intersect_point`, `project_point_onto_vector`,
`distance_from_line_squared`, `vector_distance_squared` and the
`SquareRootFloat` bit-trick approximation.

Extended `crates/qcommon/src/pak.rs` (`archive_count`, `archive_names`,
`contains_file`, `file_list`) and added `files::FileSystem` with search paths
(priority order), loose files overriding pk3s inside a search path, later
pk3s overriding earlier ones, `read_file`/`write_file`/`append_file`,
case-insensitive lookups/listings and traversal/symlink containment checks.
Asset tests read `scripts/arenas.txt`/`*.arena`/`*.shader` and synthetic
temp-dir tests cover precedence, listings and write/append round trips.

Verified: 171 workspace tests debug+release, clippy/fmt clean.

### HW15 — cubemap skybox rendering

`platform.rs` resolves the map's sky shader `skyparms` outer box via
`ShaderInfo`, loads six face textures (`_ft/_bk/_lf/_rt/_up/_dn`) through the
existing texture loader and draws a camera-centered sky cube before the world
pass (depth test/blend off, unit 0 modulate, restoring lightmap/client-array
state afterwards). Sky surfaces are skipped when the six faces are loaded;
maps without a valid outer environment (e.g. `blacksky`) keep the normal
shader path. Added `env/space1` and `env/xnight2` fallbacks when a declared
outer box is unavailable. Real-asset screenshot `skybox_dm8_view.png` shows
the asteroid skybox behind the arena geometry.

### HW16 — collision trace/queries, real BSP client collision and botlib log

Ported `code/qcommon/cm_trace.c` into `crates/qcommon/src/cm_trace.rs`:
brush box/sphere testing, position tests, brush/BSP tree sweeps, capsule
plane expansion, `box_trace` / `transformed_box_trace` (model origin/angle
transformation, plane transpose, world-space endpos), honoring `startsolid`,
`allsolid`, `fraction`, hit plane/surfaceFlags/contents. Patch and special
capsule/box model handles are documented follow-ups. Tests cover synthetic
floor/wall/inside/capsule/transformed traces plus q3dm1 spawn/floor traces.

Ported `code/qcommon/cm_test.c` helpers into `crates/qcommon/src/cm_test.rs`:
`box_leafnums`, `box_brushes`, `transformed_point_contents`, `cluster_pvs`,
area flood (`flood_area_connections`), `adjust_area_portal_state`,
`areas_connected`, `write_area_bits`; `ClipMap` now stores per-area flood
state (`CArea`) and floods areas at load time. Tests validate q3dm1 spawn
leaf/brush listings, transformed contents/PVS rows, and two-area portal
open/close flood graph + bitset writes.

Thin client real collision: `crates/client/src/collision.rs` now wraps the
real `qcommon::cm_load::ClipMap`, uses `box_trace` for player movement and
floor snapping (player box `[-15,-15,-24]..[15,15,32]`, `MASK_PLAYERSOLID`
without body entities), and `main.rs` loads the collision BSP from the same
asset bytes. The temporary triangle-mesh collider was removed; q3dm1
deathmatch spawn regression test and q3dm1/q3dm7 real-asset screenshots pass.
Also added `--pitch DEG` CLI camera pitch for skybox/ceiling inspection.

Ported `code/botlib/l_log.c` into `crates/botlib/src/log.rs` (`LogFile`
open/close/shutdown/write/timestamped write/flush/state, exact C timestamp
format quirk preserved) with temp-directory round-trip tests. Added new
`crates/game` crate for the background/game module wave (`bg_public`).

### HW17 — patch collision, UDP sockets and common helpers

Ported `code/qcommon/cm_patch.c` into `crates/qcommon/src/cm_patch.rs`:
grid transposition/subdivision, degenerate column removal, plane dedup with
`MAX_PATCH_PLANES` cap, facet/border/bevel generation, `PatchCollision` bounds,
point/box/capsule patch traces and position tests. `cm_load.rs` parses
`LUMP_SURFACES`/`LUMP_DRAWVERTS`, builds per-surface `CPatch` collision data in
`ClipMap::patches` (q3dm1 loads real map patches), and `cm_trace.rs` checks
patches in leaf position tests and sweeps with `surfaceFlags`/contents
updates. Tests: 4 patch synthetic/flat/dome/position cases, q3dm1 asset patch
presence, existing trace tests. (``cm_trace.rs`` now includes patch collision
described here; earlier HW16 text referred to it as a follow-up at that
milestone.)

Added `crates/qcommon/src/net_ip.rs`: `NetAdr` <-> `SocketAddr` conversion
(IPv4/IPv6/loopback/broadcast), `NetSocket` bind/send/recv/nonblocking wrapper
with loopback UDP round-trip tests, and `NetAdr::string_to_adr` hostname
resolution via `ToSocketAddrs` (preferring requested/IPv4 family).
Added `crates/qcommon/src/common.rs`: `parse_command_line`, `info_print`,
`modify_msec` (fixedtime/timescale/camera/dedicated/single-player clamp and
hitch warning) and `time_val`, with unit tests.

### HW18 — botlib parser/memory modules and initial game crate

Ported botlib leaf modules in `crates/botlib`:
- `l_precomp.c` -> `precomp.rs`: token heap/types, punctuation tables,
  comments/strings/numbers, `#include` virtual/file loader + include paths,
  `#define`/`#undef` macros (object/function-like, stringize `#`, paste `##`,
  recursion guard), conditionals and integer/float expression evaluator,
  builtins, `$eval*`/`#eval*`, expect/check/unread/skip helpers.
- `l_script.c` -> `script.rs`: legacy `Script` tokenizer/loader with
  punctuation table, whitespace/comments/escapes/string/name/number/literal/
  primitive tokenization, signed number readers, flags/reset/EOF/line/skip,
  unread/expect/check helpers, diagnostics.
- `l_struct.c` -> `structs.rs`: `FieldDef`/`StructDef` metadata with
  `FT_CHAR/INT/FLOAT/STRING/STRUCT/ARRAY/BOUNDED/UNSIGNED`, safe byte-buffer
  `read_structure` (bounds/type validation, nested structs, arrays) and
  C-format `write_structure`/`write_indent`/`write_float`, round-trip tests.
- `l_memory.c` -> `memory.rs`: safe handle-based `BotMemory` block tracker
  (`Zone`/`Hunk` kinds, stats, allocate/free/double-free guard, accessors).
- `l_log.c` -> `log.rs`: `LogFile` open/close/shutdown/write/timestamped
  write/flush with C timestamp formatting quirk and temp-dir tests.

Added `crates/game` crate: `bg_public.rs` (config strings, gametypes, PM/weapon/
powerup/stat/event/entity flags, item/team/mask constants, `GItem`/`Pmove`),
`bg_misc.rs` (complete baseq3 `bg_itemlist` table and lookups, item touch/grab
rules, trajectory evaluation/delta for all `TR_*` types, event ring, jump pad,
playerstate->entitystate normal/extrapolated with snap, eventnames),
and `g_mem.rs` (`GameMemory` 256 KiB 32-byte aligned pool with write/read/status).
The baseq3 shared movement slice is recorded in HW19 below.

The last recorded pre-movement milestone was **258 workspace tests** (debug
and release; qcommon 63, botlib 49 library tests, game 18, client 52). HW19
adds six movement/client regression tests; the workspace now passes 264 tests
in both profiles.

### HW19 — baseq3 shared player movement

Ported `bg_pmove.c`/`bg_slidemove.c` baseq3 movement through the Rust
`PmoveHost` trace/point-contents boundary. The slice includes command framing,
view-angle updates, ground tracing and allsolid recovery, duck bounds, integer
water sampling, timers, collision-plane sliding, step-slide movement, ground/air/
water movement dispatch and predictable movement events. The thin client uses
its qcommon `ClipMap` for those callbacks.

The direct slide tests cover free gravity and wall collision; two holdable tests
cover button latching and medkit behavior. Six movement/client regression tests
were added for this slice. The C-reference differential harness compares 720
frames/states across 9 fixture scenarios, including step/floor/wall movement,
with zero differences on that corpus. q3dm1 client
movement and spawn-floor checks use real `ClipMap` assets when installed. These
are scenario checks, not a broad gameplay corpus. The differential harness is
Linux-only and compiles its reference with `cc`/GNU linker tools; asset-backed
tests skip when local q3dm1 assets are absent. The production C implementation
remains in the repository; this Rust API is not a production C ABI and the
project has not cut over or deleted the C tree. This slice is baseq3 only;
missionpack movement is not included. For malformed or out-of-domain values,
the Rust boundary clamps command time to a 1 ms minimum and fixed quanta to at
least 1 ms (avoiding a zero-step loop), uses signed-byte `unsigned_abs` for
movement threshold checks, and bounds the weapon-array lookup with a safe
fallback instead of indexing out of range. These safety choices apply outside
normal game-state inputs. Offscreen q3dm1 client smoke passed with:

```sh
SDL_VIDEODRIVER=offscreen LIBGL_ALWAYS_SOFTWARE=1 cargo run --offline -p ioquake3 -- --map q3dm1 --frames 10 --no-ui
```

HW19 verification: `cargo build --offline --all-targets --all-features`,
`cargo fmt --all -- --check`, and the full debug and release workspace suites
pass. Both suites report 264 passing tests (0 failed, 0 ignored). The movement
differential reports 720 frame/state comparisons across 9 fixtures with 0
differences.

### HW20 — AAS v4/v5 header and lump directory

Added `crates/botlib/src/aas_file.rs`, a borrowed byte-slice reader for the
AAS header, BSP checksum, and fourteen lump descriptors. It accepts versions
4 and 5, applies version 5 header XOR decoding, exposes checked raw lump slices
and record counts, and uses record sizes checked offline against the corresponding
C `sizeof` values. Record decoding, endian conversion of records, checksum policy,
filesystem loading, and the global `aasworld` loader remain deferred; this is
not a port of `AAS_LoadAASFile` beyond its header/directory handling.

Three asset-independent unit tests cover v4/v5 checksums, lump mapping, and
malformed headers/ranges: `reads_v4_and_v5_headers_and_checksum`,
`parses_real_lump_record_mapping`, and `rejects_bad_headers_and_lump_ranges`. A
separate C probe compared the q3dm1 AAS v5 version, checksum, and all fourteen
header descriptors with zero differences. It compares the C `aas_header_t`
layout and uses the `AAS_DData` XOR algorithm; it is not part of Cargo's test
suite.

For C behavior parity, overlapping nonempty lumps are accepted and zero-length
lump offsets are ignored; negative offsets on empty lumps are represented as
zero in Rust. Malformed nonempty out-of-file extents and partial records are
rejected instead of being read or silently truncated. This slice validates the
header and byte ranges only; it does not establish parity for AAS graph
interpretation or bot routing.

HW20 verification at that milestone: workspace build and debug/release suites
reported 267 passed each; Clippy and formatting checks passed. The separate
q3dm1 C probe compares 14 descriptors with 0 differences.

### HW21 — typed AAS record decoding

`crates/botlib/src/aas_data.rs` decodes all fourteen validated lumps into owned
Rust vectors with the C fields represented directly. Integer and float values
are read from little-endian bytes; `f32::from_bits` preserves NaN payloads and
signed zero. `AasReachability` retains `face_num` and `edge_num` as raw C fields
because their meaning depends on travel type; `travel_time` is decoded as
`u16`, and the two bytes of C struct alignment padding are ignored. Record
decoding is `AasData::decode(&AasFile)`; graph/index constraints are handled by
the distinct `AasData::validate` API rather than by decoding.

Validation requires a root node at index 1 and area-settings coverage for all
areas. It checks edge-to-vertex references; face planes, edge spans and signed
edge references, and nonzero front/back area references; area face spans and
signed face references; area-settings reachability spans and positive cluster /
negative portal references; nonzero reachability area references; portal
area/cluster references and nonnegative cluster ordinals; nonnegative cluster
counts, portal-index spans and direct positive portal references; and node
plane/child references plus cycles. Portal-index entries are ordinary direct
indices, not signed face/edge references. Node child zero remains
the C solid leaf, positive children reference nodes, and negative children
reference nonzero areas with corresponding area settings. Checks cover every
live record, including records not reachable from the root, and every stored
index entry is checked linearly. Tables with C dummy records skip record zero;
index arrays are checked at all offsets. Reachability `face_num` and `edge_num`
are intentionally opaque because travel types reuse them for non-index data.
Node cycles are detected iteratively.

Two asset-independent decoder tests cover all lump types and reachability
padding/float bit patterns. A generated v4/v5 fixture is compared to C
`AAS_SwapAASData`: 69 scalar values per version, 138 scalar comparisons total,
zero differences. Eight validation tests cover dummy/sentinel and reference
rules, spans, signed-index overflow, area/settings coverage, portal ordinals,
iterative cycle detection, and the asset-gated local PK3 corpus (39 AAS maps
decoded and validated). The C reference swap probe passed with ASan and UBSan
enabled, with leak detection disabled for the legacy C harness.

HW21 verification: targeted botlib tests, Clippy, workspace build, and format
checks pass. Full debug and release workspace suites each report 278 passed,
zero failed, and zero ignored.

## HW22 — queryable AasWorld and map loading

`crates/botlib/src/aas_world.rs` wraps validated [`AasData`] in [`AasWorld`]
with `AreaId` (`NonZeroU32` non-zero positive area handle), `AasAreaInfo`,
`BspChecksumCheck`, `MapChecksumMode`, and `AasWorldError`. Map loading
(`load_map_from_pak` / `load_map_from_fs`) normalizes map names to
`maps/<stem>.aas` and verifies the header `bsp_checksum` against
`Com_BlockChecksum` (`ioq3_qcommon::block_checksum`) of `maps/<stem>.bsp` when
`MapChecksumMode::VerifyAgainstBsp` is selected.

Ported queries correspond to `be_aas_file.c`, `be_aas_main.c`,
`be_aas_sample.c`, `be_aas_reach.c`, and `be_aas_route.c`:
- Point & spatial: `point_area_num` (`AAS_PointAreaNum`), `point_presence_type`
  (`AAS_PointPresenceType`), `bbox_areas` (`AAS_BBoxAreas` /
  `AAS_BoxOnPlaneSide2` with C's reverse-of-discovery list order), `trace_areas`
  (`AAS_TraceAreas`), `presence_type_bounding_box`
  (`AAS_PresenceTypeBoundingBox`).
- Area & face metadata: `area`, `area_settings`, `area_cluster`,
  `area_presence_type`, `area_info` (`AAS_AreaInfo`), `plane`
  (`AAS_PlaneFromNum`), `face_plane` (`AAS_FacePlane`), `point_inside_face`
  (`AAS_PointInsideFace`), `area_ground_face` (`AAS_AreaGroundFace`),
  `area_ground_face_area` (`AAS_AreaGroundFaceArea` + `AAS_FaceArea`).
- Reachabilities, clusters & flags: `area_reachabilities` (borrowed slice),
  `area_reachability_count` (`AAS_AreaReachability`), `reachability`,
  `cluster_portals` (borrowed slice), all 11 area flag/content predicates
  (`area_crouch`, `area_swim`, `area_liquid`, `area_lava`, `area_slime`,
  `area_grounded`, `area_ladder`, `area_jump_pad`, `area_teleporter`,
  `area_cluster_portal`, `area_do_not_enter`), `travel_flag_for_type`
  (`AAS_TravelFlagForType`), and `project_point_onto_vector`
  (`AAS_ProjectPointOntoVector`).

Recorded divergences & C quirks:
- `presence_type_bounding_box` returns `Option` instead of C's `PRT_FATAL` log +
  crouch fallback for unknown presence types.
- `bbox_areas` and `trace_areas` return an empty `Vec` when `max_areas == 0`
  instead of C's unconditional write to `areas[0]`.
- `area_ground_face_area` safely skips faces with `< 3` edges (`0.0`) and
  accumulates in `f32`.
- `AAS_PointReachabilityAreaIndex` remains deferred; note the C source bug in
  `be_aas_sample.c:287-291` where overwriting `cluster = portals[-cluster].frontcluster`
  causes a negative-index read `portals[-cluster]` on the following line for
  portal areas.

HW22 verification:
- `cargo fmt --all -- --check`: clean; `cargo clippy --offline --all-targets --all-features`: 0 warnings.
- Full debug and release workspace suites each passed **285 passed, 0 failed, 0 ignored**.
- Differential C probe (`crates/botlib/tests/aas_world_diff.rs` against
  `be_aas_sample.c`, `be_aas_file.c`, `be_aas_reach.c`, `be_aas_route.c`,
  `be_aas_main.c`, `q_math.c`): **244** synthetic + **1,562** real `q3dm1.aas` =
  **1,806 comparisons, 0 differences**.
- Local PK3 corpus: **38** maps verified against companion `.bsp`
  `Com_BlockChecksum` (`MapChecksumMode::VerifyAgainstBsp`); `q3ctf5.aas`
  verified `MissingBsp` and `MapChecksumMode::Ignore` load.
- C reference probe (`aas_world_ref.c`) compiled and executed against `q3dm1.aas`
  under ASan + UBSan + LSan with exit code 0.

## HW23 — botlib AAS routing tables, caches, and path prediction

Ported `code/botlib/be_aas_route.c` core into `crates/botlib/src/aas_route.rs`:
- `AasRouting::new(&AasWorld)` precomputes per-area content travel flags
  (`AAS_AreaContentsTravelFlags`), reversed reachability lists, intra-area
  travel time tables (`DISTANCEFACTOR_WALK = 0.33`, `CROUCH = 1.3`, `SWIM = 1.0`),
  portal maximum travel times, and reachability pass-through areas.
- Queries and routing caches: `area_travel_time`, `cluster_area_num`,
  `enable_routing_area` (`RoutingAreaState::Enabled | Disabled`), lazy
  intra-cluster area routing cache and inter-cluster portal routing cache,
  `area_route_to_goal_area`, `area_travel_time_to_goal_area`,
  `next_area_reachability`, and `predict_route` (`AasPredictRoute` + `RSE_*`).
- Differential C probe (`crates/botlib/tests/aas_route_diff.rs` +
  `aas_route_ref.c` against unmodified `be_aas_route.c`, `be_aas_sample.c`,
  `be_aas_file.c`, `be_aas_reach.c`, `be_aas_main.c`, `q_math.c`): **146**
  synthetic multi-cluster queries + **2,367** real `q3dm1.aas` queries =
  **2,513 queries, 0 differences**; ASan/UBSan/LSan passed with exit code 0.

## HW24 — `ioq3-renderer` foundation (`code/renderercommon` + `code/renderergl1`)

Created `crates/renderer` (`ioq3-renderer`) behind the safe `RefExport` trait
(`tr_public.h` / `tr_types.h`) with 12 foundation modules (zero `unsafe`, zero
`unwrap`/`expect` in `src/`):
- `types.rs` (`RefExport`, `RefEntity`, `RefDef`, `PolyVert`, `Orientation`,
  `MarkFragment`, `GlConfig`, `EntityLight`, `QHandle`) and `noise.rs`
  (`tr_noise.c` `NoiseTable::noise_get_4f`).
- `curve.rs` (`tr_curve.c`: `subdivide_patch_to_grid`, `put_points_on_curve`,
  `make_mesh_normals`, `grid_insert_column`/`row`, `lod_error_for_distance`,
  `tessellate_grid_at_lod`) and `light.rs` (`tr_light.c`: `LightGrid::from_lump`,
  8-corner trilinear `light_for_point`, `DLight`, `transform_dlights`,
  `setup_entity_lighting`). Verified differentially against unmodified
  `code/renderergl1/tr_curve.c` + `tr_light.c` on synthetic fixtures and all
  patches + `LUMP_LIGHTGRID` of real `maps/q3dm1.bsp` (`curve_light_diff.rs`).
- `shader.rs` (`tr_shader.c` full Q3 shader AST + `ShaderRegistry`, parsing all
  **1,476** shaders from baseq3 `scripts/*.shader`: 1,388 active + 88 editor/stage-less)
  and `shade_calc.rs` (`tr_shade_calc.c`: 1024-entry `WaveTables`, `tcMod`,
  `tcGen`, `rgbGen`, `alphaGen`, fog modulation, vertex deforms).
- `model.rs` (`tr_model.c`/`tr_mesh.c`: multi-frame MD3, `lerp_tag`,
  `model_bounds`, `lerp_surface_verts`, `.skin` parser, verified on real Q3A
  player/weapon/item MD3s) and `marks.rs` (`tr_marks.c` decal clipping/projection).
- `image_proc.rs` (`tr_image.c`: bilinear resample, mipmap chains, gamma/overbright
  LUTs, procedural `*white`/`*default`/`*dlight`/`*fog` 256x32 table, PAK/FS image
  loader) and `sky.rs` (`tr_sky.c`: 6-face skybox + cloud dome geometry & UV calc).
- `frustum.rs` (`tr_main.c`: frustum culling, Q3 projection/view/entity matrices,
  portal/mirror `mirror_view_by_surface`), `shadows.rs` (`tr_shadows.c`
  projection & stencil silhouette edges), and `font.rs` (`tr_font.c` `.dat` font
  metrics).

## HW25 — `cgame` QVM host, `server` world/snapshots, 3D `sound` mixer, and `game` map entities

- `crates/cgame` (`ioq3-cgame`): `cg_public.rs` (`CgameExport`, all 102 `CG_*`
  `CgameImport` syscalls, `CgameSnapshot`, `CgameGameState`) and `cg_vm.rs`
  (`CgameVmHost` + `CgameVmRuntime` running real `vm/cgame.qvm` through `CG_INIT`,
  `CG_DRAW_ACTIVE_FRAME`, and `CG_SHUTDOWN` in tests).
- `crates/server` (`ioq3-server`): `sv_world.rs` (`WorldSector` BSP sector tree,
  entity linking/unlinking, `area_entities`, `point_contents`, `trace`) and
  `sv_snapshot.rs` (PVS/area-portal `build_client_snapshot` + `Msg` delta
  encoding/decoding, verified on real `maps/q3dm1.bsp`).
- `crates/sound` (`ioq3-sound`): `wav.rs` (`parse_wav` 8/16-bit PCM +
  `resample_sfx`, verified on real `pak0.pk3` `.wav` assets) and `mixer.rs`
  (`SoundSystem` 96-channel 3D stereo spatializer + software mixer).
- `crates/game` (`ioq3-game`): `g_utils.rs`, `g_spawn.rs` (BSP entity lump parser
  and spawner), and `g_mover.rs` (door/plat/bobbing/rotating mover trajectories,
  verified on `q3dm1`, `q3dm7`, `q3dm17`).

HW23–HW25 workspace verification:
- `cargo fmt --all -- --check`: clean; `cargo clippy --offline --all-targets --all-features`: **0 warnings**.
- Debug and release workspace test suites each passed **350 passed, 0 failed, 0 ignored** (53 test binaries).

## HW26 — Full `renderergl1` world/tess/scene/GL backend + `botlib` AI/AAS + engine Wave 2

Ported 15 parallel subsystems across `renderer`, `botlib`, `cgame`, `server`, `sound`, and `game` (zero `unsafe` except isolated `SystemGl` FFI in `gl_state.rs`, zero `unwrap`/`expect` in `src/`, zero `bool` params):
- `crates/renderer`: `gl_state.rs` (`GlApi`, `SystemGl` via `#[link(name = "GL")]`, `GlStateTracker<G>`, `MockGl`, multitexture `GL_COMBINE`/`GL_RGB_SCALE` overbright, oblique clip planes, depth-hack, mipmap upload), `flares.rs` (`tr_flares.c` + IQM v2 skeletal parser), `world.rs` (`tr_bsp.c`/`tr_world.c` IBSP v46 loader, patch crack stitching, lightmaps, `LUMP_FOGS`, `LUMP_LIGHTGRID`, brush submodels `*0..*N`, PVS + frustum culling matching `ClipMap` 100% on `q3dm1`/`q3dm7`/`q3dm17`/`q3tourney1`), `tess.rs` (`ShaderCommands` deforms, stage eval, fog & dlight passes, MD3/grid/poly/sprite/beam/rail/lightning), and `scene.rs` (`DrawSurfKey` sorting, recursive portal/mirror views, 2D command queue).
- `crates/botlib`: `aas_entity.rs` (`be_aas_entity.c` + area linking), `aas_routealt.rs` (`be_aas_routealt.c` verified bit-exact against unmodified C across **594 queries / 2,853 goals = 0 diffs** on synthetic + `q3dm1.aas`, ASan/UBSan/LSan clean), `ai_weight.rs` + `ai_chat.rs` (fuzzy weights + full Q3A bot roster `42 *_i.c`, `43 *_w.c`, `44 *_c.c`), `ai_weap.rs` (`be_ai_weap.c` parsing real `botfiles/weapons.c`), and `aas_move.rs` (`be_aas_move.c` + `AAS_TraceClientBBox` on `q3dm1.aas`).
- `crates/cgame`: `demo.rs` (`.dm_68` framing reader/writer), `cl_parse.rs` (`CL_ParseServerMessage` decoding all 1,262 packets of real `pak8.pk3:demos/four.dm_68` into `vm/cgame.qvm`), and `cin.rs` (id Tech 3 RoQ video + DPCM audio decoder).
- `crates/server`: `sv_game.rs` (`g_public.h` + `sv_game.c` running real `vm/qagame.qvm` + `q3dm1.bsp` through full `INIT → CONNECT → BEGIN → THINK → RUN_FRAME → DISCONNECT → SHUTDOWN`).
- `crates/sound`: `adpcm.rs` (bit-exact IMA ADPCM verified against `snd_adpcm.c` on 5,001-sample LCG corpus) and `dma.rs` (96-channel priority allocator & spatialized 3D `SoundSystem` on real `pak0.pk3` `.wav` files).
- `crates/game`: `g_weapon.rs`, `g_missile.rs`, `g_combat.rs`, `g_items.rs`, and `g_trigger.rs` (including all 13 `q3dm17` jump pads, teleporters, pickups, and respawns).

## HW27 — `Q3Renderer<G: GlApi>` (`RefExport`) & real-3D `crates/client` cut-over

- Wired `crates/renderer/src/renderer.rs`: `Q3Renderer<G: GlApi>` implementing the full `RefExport` trait (`tr_init.c` + `tr_cmds.c` + `tr_main.c` + `tr_backend.c` + `tr_sky.c` + `tr_shade.c`), with `AssetSource` (`PakSet`/`FileSystem`/`MemoryAssets`), implicit BSP/MD3/2D image-backed shader resolution (`RenderWorld::load_with_images`), multitexture diffuse+lightmap collapsing, adaptive Bezier patch LOD, volumetric fog, dynamic lights, skybox + scrolling cloud dome, portal/mirror pre-pass, and painter's-order 2D/3D interleaving (`RDF_NOWORLDMODEL`). Verified headlessly via `MockGl` across real `q3dm1`, `q3dm7`, `q3dm17`, and `q3tourney1` (`crates/renderer/tests/renderer_tests.rs`).
- Cut `crates/client` (`ioquake3`) over from its thin-client ad-hoc OpenGL renderer to `ioq3_renderer::Q3Renderer<SystemGl>` via `RefExport`:
  - Removed all direct `#[link(name = "GL")]` FFI from `crates/client/src/platform.rs` and retired obsolete thin-client renderer files `crates/client/src/{bsp,md3,md3_normal,ui_present}.rs`.
  - Connected `ioq3_game::g_spawn::spawn_map_entities` + `bg_evaluate_trajectory` for visible brush submodels (`*1..*N`), portal/mirror entities (`misc_portal_surface`), LightGrid-lit MD3 pickups, `RF_DEPTHHACK` weapon viewmodels + muzzle flash dynamic lights, `ui.qvm` + 3D `banner5.md3` (`RDF_NOWORLDMODEL`), drop-down console, and `RefExport` framebuffer screenshot capture.
- Visual & full workspace verification:
  - Visually inspected 1280x720 release PNG screenshots rendered on real local Q3A assets: `q3dm1`, `q3dm6`, `q3dm7`, `q3dm17`, `q3tourney1`, `q3ctf1` (verified smooth Bezier patch arches, scrolling sky clouds, `animMap` flame torches, multitexture lightmaps, brush submodels, LightGrid-lit MD3s, `RF_DEPTHHACK` viewmodel), and the `ui.qvm` main menu + 3D flaming `banner5.md3` logo.
  - `cargo fmt --all -- --check`: clean; `cargo clippy --offline --all-targets --all-features -- -D warnings`: **0 warnings**.
  - Debug and release workspace test suites each passed **570 passed, 0 failed, 0 ignored** (69 test suites).

## HW28 — Full Core Engine Wave (75 Subagents), Playable HUD/Weapons/Bots/Audio, `ioq3ded`, Live Cvars & Cross-Play (Protocol 68/71)

Completed a massive 75-subagent parallel porting wave covering the core `baseq3` architecture across all 9 Rust crates (**329,670 Rust LOC**: `205,845 src/` + `123,825 tests/`, **86 small atomic commits** since HW27):
- **`crates/client` (`ioquake3` real-3D client)**:
  - Authentic Q3A 2D HUD (`hud.rs`: `gfx/2d/numbers/*`, status bar, 9-slot weapon bar, crosshair, timer/FPS/frags, 3s pickup banner, damage vignette, center-print frag announcements).
  - Real 9-weapon shooting (`weapons.rs`: hitscan Gauntlet/MG/SG/Railgun/LG + ballistic Rocket/Grenade/Plasma/BFG, explosions, rocket-jump knockback, wall impact marks via `mark_fragments`, `tag_flash` muzzle flashes — also fixed pre-existing `PLANE_NON_AXIAL` bug in `crates/renderer/src/marks.rs:273`).
  - Real map triggers/pickups (`world_sim.rs`: jump pads, teleporters, hurt volumes, timed respawns) + fixed ESC-in-main-menu bug (`CA_DISCONNECTED` keeps `UIMENU_MAIN`).
  - 3D SDL2 audio host (`audio.rs` backed by `ioq3-sound::dma::SoundSystem` with live `s_volume`).
  - Articulated 3D AI arena bots (`bots.rs`: `Sarge`, `Visor`, `Anarki`, `Major`, `Crash` with `lower`/`upper`/`head`+weapon MD3s via `tag_torso`/`tag_head`/`tag_weapon`, `bg_pmove`, LOS combat, hitscan/splash damage, frag scoring, 3s respawn; `--bots N`, `/addbot`, `/kick`).
  - Non-blocking UDP cross-play client (`net_client.rs` + `/connect <host[:port]>`): auto-negotiates **Protocol 68 (Quake III Arena 1.32b/c)** and **Protocol 71 (ioquake3)**, parses `sv_serverid`/`mapname` from `SVC_GAMESTATE`, sends keyed delta `CLC_MOVE` packets, verified live over localhost UDP against `ioq3ded` on `q3dm1.bsp` + `vm/qagame.qvm`.
  - Live interactive console & cvars (`console.rs`, `platform.rs`): bare `/cvar [value]` queries/assignments, Tab-completion for commands + cvars, live `r_picmip` texture downsampling (with `NoMipmap` HUD staying crisp), `r_fastsky`, `r_overBrightBits`/`r_mapOverBrightBits`, `cg_fov`, `sensitivity`, `s_volume`, `vid_restart`, `god`/`noclip`/`give`/`kill`/`status`/`say`, and `exec`/`writeconfig` (`q3config.cfg`). Visually verified 1280×720 `--release` screenshots (HUD, Railgun decals, Rockets, UI main menu, `r_picmip 5` + `cg_fov 110` + `addbot sarge` + `status`).
- **`crates/server` (`ioq3-server` + standalone `ioq3ded` binary)**: `sv_init`, `sv_ccmds`, `sv_client` (`ProtocolCompat::Legacy` 68 & `Modern` 71), `sv_main`, `sv_bot` (RCON), `sv_rotation` (CIDR `serverbans.dat` + `vstr` map rotation), `sv_loopback`, `dedicated` (live UDP runtime + master heartbeats), and `src/bin/ioq3ded.rs` (`--protocol 68|71`, `+map`, `--port`, `--ticks`).
- **`crates/cgame`**: `cl_keys`, `cl_input`, `cl_main`, `cg_draw`, `cg_localents`, `cg_weapons` (all 23 player `animation.cfg`s), `cg_view`, `cg_snapshot`, `cg_ents`, `cg_effects`, `cg_main`, `cl_avi`, `cl_demo_rec` (all 1,262 packets of `four.dm_68`), `cg_newdraw`, and unified native `cg_runtime::CgRuntime` (plays real `demos/four.dm_68` into `Q3Renderer<MockGl>` without `cgame.qvm`).
- **`crates/game`**: `g_active`, `g_client`, `g_team`, `g_main`, `g_bot`, `g_target`, `g_svcmds`, `ai_main`, `ai_team`, `ai_vcmd`, `g_holdables`, `g_cmd_handlers`, and `match_sim` (headless multi-bot FFA/CTF arena matches on `q3dm1`/`q3dm17`/`q3ctf1`).
- **`crates/botlib`**: `aas_reach` (all 39 `.aas` maps), `aas_debug`, `ai_char` (all 32 bots), `ai_chat_engine` (all 22 chat files), `ai_goal`, `ai_move`, `ai_evolution` (fuzzy-weight serialization + genetic evolution), and unified `botlib_api::BotlibExport`.
- **`crates/qcommon`**: `com_frame`, `vfs` (bit-exact `pak0..pak8` MD4 CRCs for `sv_pure 1`), `hunk`, `loopback`, `paks_download` (`SVC_DOWNLOAD = 6`), `master`, `config_io` (`q3config.cfg`), `vm_disasm` (QVM disassembler + static verifier verified on 588k+ real QVM instructions), and `sys`.
- **`crates/renderer`**: `effects`, `r_cmds`, `bsp_vis`, `animation`, `image_loaders`, `sky_portal`, `skin_tags`, plus live `Q3Renderer::set_picmip` and `Q3Renderer::set_fastsky`.
- **`crates/sound`**: `wavelet`, `music`, `openal` (`MockAl` + OpenAL 3D spatial backend), and `codec_stream` (streaming WAV/PCM + LRU cache).
- **`crates/q3ui`**: `menus`, `setup_menus`, `sp_menus`, `extra_menus`, and `ui_players` (3D player preview animator across all 23 baseq3 `animation.cfg`s).
- **Cross-play roadmap commitment**: First-class wire compatibility with original Quake III Arena 1.32b/c (protocol `68`) and ioquake3 (protocol `71`), including `sv_pure 1` pak checksums and live UDP `ioq3ded` ↔ original client / Rust `ioquake3` ↔ original server.
- **Full Workspace Verification Gate**:
  - `cargo fmt --all -- --check`: clean.
  - `cargo clippy --offline --all-targets --all-features -- -D warnings`: **0 warnings**.
  - Debug `cargo test --offline --all-targets --all-features`: **1,697 passed, 0 failed, 0 ignored** (139 test suites).
  - Release `cargo test --offline --release --all-targets --all-features`: **1,697 passed, 0 failed, 0 ignored** (139 test suites).

## HW29 — Final 20-Subagent Wave to Full Engine Coverage (2,024 Tests, 385k LOC, Live Multiplayer 3D, Native `ioq3ded`, GL2, Team Arena, `q3asm`/`q3cpp`)

Completed the final 20-subagent parallel wave (**24 small atomic commits**, bringing total workspace Rust LOC to **385,010**: `243,099 src/` + `141,911 tests/`):
- **Client Live Multiplayer, Demos, Keybinds & Cross-Play (`crates/client`)**:
  - `mp_world.rs`: Live UDP snapshot-to-3D bridge (`UdpClientSession → ClientMessageParser → CgRuntime → Q3Renderer`), verified live over localhost UDP against `ioq3ded` on `q3dm1` in both **Protocol 68** and **Protocol 71** rendering real 3D + 2D HUD frames.
  - `keybinds.rs`: Full `bind`/`unbind`/`unbindall`/`bindlist`, authentic Q3A default bindings, `HeldActions` 2-key-per-action `UserCmd` synthesis, SDL2 keycode mapping, and `q3config.cfg` save/load with bindings + archived cvars.
  - `crossplay.rs`: Protocol 68 (Quake III 1.32b/c) & 71 (ioquake3) cross-play verification (`sv_pure 1` `cp` pak0–pak8 MD4 verification, LAN `localservers` UDP scanner, 7 OOB wire-layout checks, 2 simultaneous clients live UDP match against `ioq3ded`).
  - `demo_play.rs`: Live `.dm_68`/`.dm_71` demo playback (`/demo four`, `/stopdemo`, `timedemo 1`) & recorder; visually verified `--release` 1280×720 screenshot playing `demos/four.dm_68` (`q3dm6`) natively in Rust without `cgame.qvm`.
- **100%-Native Zero-QVM Dedicated Server (`crates/server`)**:
  - `sv_native_game.rs` + `bin/ioq3ded.rs` (`--native-game`, `--bots N`): Full native Rust server game backend (`bg_pmove`, weapons, projectiles, pickups, jump pads, teleporters, bots, FFA/CTF, simultaneous Protocol 68 + 71 cross-play without `vm/qagame.qvm`).
- **Remaining `game` + Team Arena Missionpack (`crates/game`)**:
  - `g_session.rs` (`g_session.c`, `g_arenas.c` victory podium & `postgame`, `g_misc.c` shooters/portals/teleporter dests), `ai_dmq3.rs` (`ai_dmq3.c`/`ai_dmnet.c`/`ai_chat.c`/`ai_cmd.c`), `missionpack.rs` (`GT_1FCTF`, `GT_OBELISK`, `GT_HARVESTER`, all 4 runes, Nailgun, Proximity Mines, Chaingun, Kamikaze, Invulnerability Sphere), and `bg_lib.rs` (`Q_vsnprintf` + native `GameExport`/`GameImport` ABI).
- **`renderergl2` Pipeline (`crates/renderer`)**:
  - `gl2_math.rs` (IEEE-754 `f16`, packed normals/tangents, TBN, RGBM, full DDS/DXT1/DXT3/DXT5/BC4/BC5 decoder), `gl2_fbo.rs` (FBO registry, DSA cache, HDR auto-exposure, filmic tonemapping, SSAO/GodRays/Bokeh pass planner), `gl2_vbo.rs` (interleaved VAO/VBO builder & 11-family GLSL permutation synthesizer), and `gl2_shadows.rs` (4-cascade CSM sun shadows with texel snapping, `pshadow`, box-parallax cubemap probes, Cook-Torrance PBR BRDF).
- **Team Arena `code/ui` (`crates/q3ui`)**:
  - `ta_menu_parser.rs` (`.menu` script lexer/AST/`#include` parser) and `ta_menu_runtime.rs` (menu stack, UI script VM, feeders, input & `UiSys` painting).
- **QVM Toolchain, HTTP Downloads, Ogg/Opus/Mumble & BotLib `be_ea`/`be_interface`**:
  - `crates/qcommon/src/q3asm.rs`: Two-pass Q3A `.asm → .qvm` assembler (`VM_MAGIC` & `VM_MAGIC_VER2`), verified by `vm_disasm` (0 issues) and executed directly on `ioq3_qcommon::vm::Vm`.
  - `crates/qcommon/src/q3cpp.rs`: C99 preprocessor (`#define`/`#`/`##`/blue-paint recursion guard, full `#if`/`#elif` evaluator, `#include`).
  - `crates/qcommon/src/http_dl.rs`: HTTP/HTTPS redirect pak download state machine with MD4 pure verification + LAN discovery queries.
  - `crates/sound/src/ogg_opus.rs`: Ogg container framing/CRC32, Vorbis & Opus headers, and Mumble 3D positional audio `LinkedMem`.
  - `crates/botlib/src/aas_compiler.rs`: `be_ea.c` Elementary Actions + `BotInputToUserCommand` + `be_interface.c` lifecycle & AAS reachability connectivity audit.
- **Full Workspace Verification Gate**:
  - `cargo fmt --all -- --check`: clean.
  - `cargo clippy --offline --all-targets --all-features -- -D warnings`: **0 warnings**.
  - Debug `cargo test --offline --all-targets --all-features`: **2,024 passed, 0 failed, 0 ignored** (155 test suites).
  - Release `cargo test --offline --release --all-targets --all-features`: **2,024 passed, 0 failed, 0 ignored** (155 test suites).

## HW30 — Phase 5 Cut-Over: Pure-Rust Repository (Zero C Sources)

Completed the Phase 5 cut-over removing all legacy C sources, C-reference differential test harnesses, and CMake/C build infrastructure so the repository is a standalone 100%-Rust Quake III Arena engine (**375,173 Rust LOC**: `243,116 src/` + `132,057 tests/` across **329 `.rs` files** in **9 workspace crates**, **0 `.c`/`.h`/`.cpp`/`.m`/`.s` files**):
- **Removed legacy C & C-reference harnesses (6 atomic commits)**:
  - `test(qcommon)`: dropped 18 C-reference differential test files (`crates/qcommon/tests/*diff*.rs`, `*differential*.rs`), decoupled `crates/qcommon/tests/loopback_tests.rs` from `ioq3_c_reference` onto `ioq3_qcommon::huffman::huff_compress` (preserving all 1,226 lines of loopback tests), and removed `ioq3-c-reference` from `crates/qcommon/Cargo.toml`.
  - `test(botlib)`: dropped 6 C-diff test files + 4 `.c` probe fixtures (`aas_*_ref.c`) and removed `ioq3-c-reference` from `crates/botlib/Cargo.toml`.
  - `test(game,renderer)`: dropped `pmove_diff.rs`/`pmove_ref.c` and `curve_light_diff.rs`/`curve_light_ref.c`.
  - `chore`: deleted `crates/c-reference/` (30 files) and pruned `cc` from `Cargo.lock`.
  - `chore`: deleted the entire legacy C source tree `code/` (**955 files, 575,560 lines**).
  - `chore`: deleted `CMakeLists.txt`, `cmake/`, `ui/` (including `ui/menudef.h`), `.github/workflows/build.yml`, and C-only scripts in `misc/` (`COPYING.txt` GPLv2 license and icons/packaging assets preserved; system library FFI links to `libSDL2` and `libGL` retained).
- **Historical differential parity baseline**: The final commit containing the full C-vs-Rust differential test suite (**2,024/2,024** passing in debug & release against `code/`) is preserved in git history at `a894800f`.
- **Full Pure-Rust Verification Gate**:
  - `cargo fmt --all -- --check`: clean.
  - `cargo clippy --offline --all-targets --all-features -- -D warnings`: **0 warnings**.
  - Debug `cargo test --offline --all-targets --all-features`: **1,983 passed, 0 failed, 0 ignored** (128 test suites).
  - Release `cargo test --offline --release --all-targets --all-features`: **1,983 passed, 0 failed, 0 ignored** (128 test suites).
  - Live `--release` smoke tests on real `baseq3` assets:
    - `ioquake3 --basedir .../baseq3 --map q3dm1 --no-ui --bots 2 --frames 5`: loaded `q3dm1` (2,097 surfs, 9 lightmaps, 18 items, 987 brushes), exit `0`.
    - `ioq3ded --basedir .../baseq3 --native-game +map q3dm1 --bind 127.0.0.1 --port 0 --bots 2 --ticks 3`: listening on `protocol=68+71`, completed 3 ticks cleanly, exit `0`.
