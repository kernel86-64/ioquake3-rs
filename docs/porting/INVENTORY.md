# Phase 1 — inventory and seam

Source snapshot: ioq3 `2d3151f6` (`chore: upgrade Emscripten (#893)`), C99 +
CMake, 885 `.c`/`.h` files under `code/`, 568,923 lines including vendored
`code/thirdparty`.

## Modules and sizes

| Directory | C/H files | Lines | Role | Depends on |
|---|---:|---:|---|---|
| `code/qcommon` | 39 | 40,230 | shared engine core: math, strings, msg, cmd/cvar, files/pk3, net, collision, VM | `q_shared.h` platform layer |
| `code/server` | 11 | 10,969 | dedicated server: client lifecycle, snapshots, game interface, netchan | qcommon, game module ABI |
| `code/client` | 36 | 25,543 | client engine: input, console, parse, sound mixing/codecs, audio backends | qcommon, cgame/ui ABI, SDL/OpenAL |
| `code/game` | 51 | 46,207 | server game logic + shared BG physics/items | q_shared, syscall table |
| `code/cgame` | 23 | 25,862 | client game HUD/prediction/effects | q_shared, syscall table |
| `code/q3_ui` | 46 | 25,300 | Q3 menu UI | q_shared, syscall table |
| `code/ui` | 9 | 16,614 | Team Arena UI | q_shared, syscall table |
| `code/renderercommon` | 16 | 6,632 | image loaders, font, noise, common renderer code | qcommon, image codecs |
| `code/renderergl1` | 24 | 24,555 | OpenGL 1 renderer | renderercommon, qcommon, GL |
| `code/renderergl2` | 36 | 38,405 | OpenGL 2 renderer | renderercommon, qcommon, GL |
| `code/botlib` | 62 | 35,880 | AAS/chat/AI bot library | qcommon/q_shared |
| `code/sys` | 11 | 4,752 | OS layer, console, autoupdater | qcommon, platform APIs |
| `code/sdl` | 5 | 3,235 | SDL input/sound/GL window glue | client, SDL2 |
| `code/null` | 3 | 220 | null client/input/sound for dedicated/headless | client interfaces |
| `code/asm` | 3 | 217 | x86 VM/assem helpers | qcommon VM |
| `code/tools` | 53 | 21,059 | QVM tools: q3asm, q3lcc, q3rcc, q3cpp, lburg | QVM format |
| `code/thirdparty` | 457 | 243,243 | vendored zlib, jpeg, ogg/vorbis/opus, SDL2, OpenAL, curl | not ported by hand — Rust crates/system FFI |

Build targets from CMake (`cmake/identity.cmake`, `cmake/tools/CMakeLists.txt`,
`cmake/*.cmake`):

- Binaries: `ioq3ded` (dedicated server), `ioquake3` (client), `q3asm`,
  `q3lcc`, `q3rcc`, `q3cpp`, `lburg`.
- Shared libraries: `renderer_opengl1`, `renderer_opengl2`, and game modules
  `cgame`/`qagame`/`ui` for `baseq3` and `missionpack` (QVM builds also
  generated from the same game sources via `qvm_tools.cmake`).
- Source-list references: shared 68, server 3, client 29, renderer common 14,
  renderer GL1 23, renderer GL2 31, basegame 100, missionpack 9 (many shared
  files repeated across targets).

## Dependency direction (leaf-first order)

1. **Leaf:** `q_shared.h` constants/types, `q_math.c`, `q_shared.c` string/info
   helpers, `md4.c`, `md5.c`, `huffman.c`, `msg.c` primitives, `botlib` leaf
   utilities (`l_crc`, `l_libvar`, `l_memory`, `l_precomp`, `l_script`,
   `l_struct`, `l_utils`), the AAS v4/v5 header/table reader, typed record
   decoder and validator (`aas_file.rs`, `aas_data.rs`, `aas_validate.rs`),
   and the queryable `AasWorld` with BSP checksum verification and
   spatial/face/reachability/flag queries (`aas_world.rs`) plus AAS routing
   tables, caches, and path prediction (`aas_route.rs`); alternate routes
   (`be_aas_routealt.c`), entity linking (`be_aas_entity.c`), and bot AI remain
   deferred.
2. **Engine utilities:** `cmd.c`, `cvar.c`, `common.c`, `files.c`, `cm_*`
   collision, `net_*`, `vm*`, `qcommon` codecs (`unzip`/`ioapi` via crates).
3. **Game modules:** shared `bg_*` + `game`/`cgame`/`q3_ui`/`ui` behind the
   syscall table.
4. **Server and client cores:** `server/*`, `client/*` plus audio/sound.
5. **Renderers and platform:** `renderercommon`, `renderergl1`,
   `renderergl2`, `sdl/*`, `sys/*`, `tools/*`.

## Seam and call sites

- **Product seam (Phase 5 cut-over complete at HW30):** process/CLI for
  `ioq3ded` and `ioquake3`; network packets (Protocol 68 & 71 cross-play),
  demo/QVM bytecode, and on-disk formats (`pk3`, `bsp`, `md3`, `aas`,
  `q3config.cfg`) at the boundaries; the game module QVM/syscall ABI remains a
  product compatibility contract. The legacy C tree (`code/`), CMake/C build
  files, and `crates/c-reference` have been removed in HW30 (the final commit
  with the full C-vs-Rust differential harness passing 2,024/2,024 tests is
  preserved in git history at `a894800f`).
- **Incremental port seam (first slice):** a Rust test/reference seam: the
  untouched C modules are compiled into `ioq3-c-reference` (test-support
  crate) and exposed through safe wrappers; `ioq3-qcommon` exports the ported
  Rust equivalent, and the differential tests feed both the same corpus and
  compare bytes/values/flags. No production C/Rust FFI layer is added.
- **Cross-module call sites for the first slice** (occurrences in non-
  thirdparty `code/`, source + declarations):
  `Com_BlockChecksum` 7, `Com_MD5File` 3, `Huff_Compress` 3, `Huff_Decompress`
  3, `Huff_Init` 4, `MSG_Init` 16, `MSG_InitOOB` 4, `MSG_WriteBits` 63,
  `MSG_ReadBits` 41, `MSG_WriteString` 7, `MSG_ReadString` 14,
  `MSG_WriteDeltaUsercmdKey` 4, `MSG_ReadDeltaUsercmdKey` 4,
  `MSG_WriteDeltaEntity` 9, `MSG_ReadDeltaEntity` 5,
  `MSG_WriteDeltaPlayerstate` 5, `MSG_ReadDeltaPlayerstate` 5, `MSG_HashKey`
  4.

## Vertical slices

Ported so far (phase 2/3 start):

1. `md4` (`Com_BlockChecksum`, `Com_MD4File`), `md5` streaming digest +
   `Com_MD5File`, adaptive Huffman (`Huff_Compress`/`Huff_Decompress` and
   tree primitives), and `msg` bit/number/string IO, `MSG_HashKey`,
   usercmd key deltas, integer/float delta-key/angle helpers, entityState
   deltas and playerState deltas (48/51 C field tables mirrored in safe Rust).
2. `q_math.c` in full: RNG, scalar clamps, vertex-normal direction table,
   colors, plane/geometry, rotations, `vectoangles`, `AngleVectors`,
   matrices, bounds, projection, `Q_rsqrt`/`Q_fabs`/`Q_isnan`/`Q_acos`, and
   all vector macro/function forms.
3. `q_shared.c`: strings, paths/extensions, byte-order swaps, info strings,
   parser tokens/matrices, `COM_Compress`, hex, skip charset/tokens.
4. `cmd.c` core (tokenizer, cbuf, registry, args/args buffers, wait,
   dispatch, safe remove), `cvar.c` core (get/set/set2/value/safe, flags,
   cheat state, unset/restart, info strings, ranges, descriptions) and
   `net_chan.c` packet/fragment layer.
5. `cm_polylib.c` windings (base/clip/chop/plane/area/bounds/center/reverse/
   side/hull/colinear) and `net_ip.c` comparisons/string formatting/LAN
   classification.
6. `files.c` pure helpers (filename/path compare, extensions/demo protocol,
   path conversion/traversal/gamedir, file-list sort, id-pak/existence), and
   `common.c` `Com_StringContains`/`Com_Filter`/`Com_FilterPath`.
7. `botlib/l_crc.c` + `l_libvar.c` leaf modules.
8. `q3_ui` foundation crate (`crates/q3ui`): `ui_atoms.c` text/color/formatting, `UiSys` trap boundary, menu stack lifecycle, init scaling, key/mouse/refresh and 2D primitives; `ui_qmenu.c` menu framework, widget key logic and full menu/widget drawing; `ui_mfield.c` line editing/drawing/init/key routing, `ui_gameinfo.c` info pool/`UI_ParseInfos`, `ui_credits.c` draw layouts (65 unit tests), plus `ui_vm` host running the real `vm/ui.qvm` bytecode on the Rust QVM interpreter (3 host unit tests + 2 asset-backed integration tests); the SDL/GL client renders the real main menu (textured quads, UI textures, key/mouse input) with 7 client unit tests and a window screenshot.
9. `vm_interpreted.c` portable QVM interpreter (`Vm::prepare_interpreter`,
   `Vm::call_interpreted`, all 60 opcodes, syscall stack protocol).
10. Baseq3 shared player movement (`code/game/bg_pmove.c` and
    `bg_slidemove.c`) in `crates/game`: command state, ground/allsolid trace,
    duck and integer water sampling, timers, slide/step collision, base ground,
    air/water movement and predictable movement events. The `PmoveHost` API is
    the Rust boundary; the client adapter routes trace/contents calls through
    qcommon `ClipMap`. Six movement/client regression tests and a Linux
    C-reference fixture test cover selected cases; q3dm1 checks require local
    assets.
11. Thin client (`crates/client`, binary `ioquake3`): PK3/BSP loader, textures
   and lightmaps, shader scripts, Bezier patches, walking collision/movement,
   item markers/pickup, crosshair/HUD, screenshot capture, SDL2/GL window,
   real `q3_ui` VM menu rendering, drop-down console (`~`) with scrollback,
   typing (`SDL_TEXTINPUT`), history, Tab completion, builtins and shared
   cvar/command execution, corrected BSP local surface index remapping and
   spawn-floor collision, overbright lightmaps, transparent shader pass,
   MD3 static model parser + textured spinning pickup item models, and the
   3D main-menu `banner5.md3` logo (16 console + 4 font/color + 7 md3 + 2
   md3-normal + item-map/lightmap/SDL/collision regression tests, full
   multi-stage shader parser/renderer (blend/tcMod/animMap/sky layers) and
   first-person plasma weapon viewmodel with bob/fire kick, weapon slot
   switching (1..9 / `--weapon`), BSP PVS/leaf visibility culling, cubemap
   skybox rendering from `skyparms`, `cm_load.c` collision BSP loader,
   `cm_bounds` vector math and `files::FileSystem` VFS, `cm_test.c` leaf /
   brush / PVS / area-portal queries, `cm_trace.c` brush/BSP sweep traces
   (now driving real client movement collision), `cm_patch.c` Bezier patch
   collision integrated into `ClipMap`, UDP socket/hostname helpers, botlib
   `l_log`/`l_memory`/`l_precomp`/`l_script`/`l_struct`, `common.c` helpers,
   and `crates/game` (`bg_public`, `bg_misc`, `bg_lib` + `GameExport`, `bg_pmove`/`bg_slidemove`, `g_mem`, `g_utils`, `g_spawn`, `g_mover`, `g_weapon`, `g_missile`, `g_combat`, `g_items`, `g_trigger`, `g_active`, `g_client`, `g_team`, `g_main`, `g_bot`, `g_target`, `g_svcmds`, `g_holdables`, `g_cmd_handlers`, `g_session`/`g_arenas`/`g_misc`, `ai_main`, `ai_team`, `ai_vcmd`, `ai_dmq3`/`ai_dmnet`, `missionpack` 1FCTF/Overload/Harvester/runes/weapons, `match_sim`), `crates/renderer` (`ioq3-renderer` complete `renderergl1` + `renderercommon` + `renderergl2` math/DDS/FBO/DSA/postprocess/VAO/GLSL/CSM/PBR behind `RefExport`, plus live `r_picmip`/`r_fastsky`), `crates/cgame` (`cgame.qvm` host + complete native `cl_*`/`cg_*` + `cg_runtime::CgRuntime`), `crates/server` (`sv_world`, `sv_snapshot`, `sv_game` running `qagame.qvm`, `sv_init`, `sv_ccmds`, `sv_client` protocol 68/71, `sv_main`, `sv_bot`/RCON, `sv_rotation`, `sv_loopback`, `dedicated`, `sv_native_game` zero-QVM native Rust game backend, standalone `ioq3ded` binary with `--native-game` & `--bots`), `crates/sound` (`wav`, `adpcm`, `mixer`, `dma`, `wavelet`, `music`, `openal`, `codec_stream`, `ogg_opus` + Mumble 3D link), `crates/botlib` (full AAS v4/v5 + routing/reachability/debug + AI char/chat/goal/move/weights/evolution + `be_ea.c`/`be_interface.c` + `BotlibExport`), `crates/qcommon` (+ `com_frame`, `vfs` pure MD4, `hunk`, `loopback`, `paks_download`, `http_dl`, `master`, `config_io`, `vm_disasm`, `q3asm`, `q3cpp`, `sys`), `crates/q3ui` (+ `menus`, `setup_menus`, `sp_menus`, `extra_menus`, `ui_players`, Team Arena `ta_menu_parser` + `ta_menu_runtime`), and `crates/client` (`ioquake3`: real 3D, Q3A 2D HUD, 9 weapons + decals, map triggers/pickups, 3D SDL2 audio, articulated 3D bots, live multiplayer `mp_world` UDP protocol 68/71 cross-play, `crossplay` `sv_pure 1` & LAN `localservers`, live `demo_play` `/demo four`, `keybinds` `bind`/`unbind` + `q3config.cfg`, live cvars `r_picmip`/`cg_fov`/`r_fastsky`/`s_volume`, cheats, ESC menu fix); see `PORTING.md` HW16–HW29 (**385,010 Rust LOC**, **2,024 tests passing** debug & release, 0 clippy warnings).

Phase 5 pure-Rust cut-over completed in HW30 (`code/`, `CMakeLists.txt`, `cmake/`, `ui/`, and `crates/c-reference/` removed — **0 `.c`/`.h` files**, **375,173 Rust LOC**, **1,983 pure-Rust tests passing** in debug & release, 0 clippy warnings). Optional future enhancements: live OpenGL 3.3+ backend execution hookup for `gl2_*` shaders (all GL2 data/math/FBO/VAO/GLSL/CSM/PBR/DDS modules are ported), x86 QVM native JIT (`vm_x86.c` — portable QVM interpreter runs all real baseq3 QVMs cleanly), C-compiler frontend (`q3lcc` — `q3cpp` preprocessor and `q3asm` QVM assembler are ported), and interop testing against external original Q3A 1.32b/c binaries.

## Known source quirks and contract notes

- `mdfour_update` calls `mdfour_tail` twice for `n == 0`; confirmed by the
  differential empty-input case (C output, not standard MD4). Kept for
  parity and listed as a follow-up.
- `Huff_Compress` passes `maxoffset = size << 3` to `Huff_transmit`; kept
  verbatim. C also reads an uninitialized `seq` byte when the encoded stream
  hits a byte boundary (`bloc += 8`) or the unaligned truncation jump
  (`bloc = maxoffset + 1`); this source UB is skipped in comparisons (210
  cases) and Rust zero-initializes its scratch buffer instead.
- `MSG_ReadBits` sign-extension uses the mutated `bits` local after partial
  byte handling; kept verbatim until a dated contract change (covered by the
  differential bit-width matrix).
- Global `bloc` in `huffman.c` and global `msgHuff` in `msg.c` become local
  state / a thread-safe `OnceLock` in Rust; this is an intended internal
  divergence with no observable byte/state difference.
- C `Com_Error` aborts on invalid `MSG_*` bit widths / bad buffer copies;
  Rust returns a typed error or preserves the `overflowed` flag (recorded in
  the contract as an intended divergence for invalid programmer input).

- `Com_SkipTokens` post-increments before its NUL check, reading one byte past
  the string when the loop starts at NUL or after a trailing separator run;
  Rust treats NUL as terminator and skips 47 affected C cases.
- `AngleVectors` stores `sr/sp/sy/cr/cp/cy` in function-static floats and is
  not re-entrant; the test-only C wrapper serializes calls with a mutex.
- `Com_Filter` can read past the name NUL for `?`/`[` classes when the name
  ends early; Rust clamps reads and skips 190 affected C cases.
- `FS_idPak` returns `i < numPaks` after the fixed 9-iteration loop even when
  nothing matched (`i == 9`), so `numPaks > 9` reports true for non-pak names;
  preserved for parity.
