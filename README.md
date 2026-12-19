# ioquake3-rs

A pure-Rust implementation of the *Quake III: Arena* / *Team Arena* engine, derived from [ioquake/ioq3](https://github.com/ioquake/ioq3) under the GNU General Public License v2 ([COPYING.txt](COPYING.txt)).

## Workspace Overview

The workspace consists of 9 pure-Rust crates (`crates/qcommon`, `crates/server`, `crates/game`, `crates/cgame`, `crates/q3ui`, `crates/renderer`, `crates/sound`, `crates/botlib`, `crates/client`) producing two binaries:

- **`ioquake3`** (`ioquake3-rs` client) — 3D OpenGL + SDL2 client with authentic Q3A HUD, 3D models & smooth MD3 player animations, all 9 weapons with ballistic projectiles, tracers, lightning beams, gibbing and impact marks, articulated bots, `ui.qvm` + Team Arena menus, drop-down console & live cvars (`r_picmip`, `cg_fov`, `r_fastsky`, `s_volume`, `q3config.cfg`, `bind`/`unbind`), 3D SDL2 audio & music, `.dm_68`/`.dm_71` demo playback, HTTP/UDP pk3 download, and UDP multiplayer.
- **`ioq3ded`** — standalone dedicated server supporting both QVM (`vm/qagame.qvm`) and native Rust game logic (`--native-game`), with simultaneous **Protocol 68** (Quake III Arena 1.32b/c) and **Protocol 71** (ioquake3) cross-play and `sv_pure 1` MD4 pak verification.

## Requirements

- Rust toolchain (edition 2024)
- System `SDL2` and `OpenGL` libraries (`libsdl2-dev`, `libgl-dev` on Debian/Ubuntu)
- Licensed *Quake III: Arena* `baseq3/*.pk3` game assets (source code is GPLv2; game data is not included)

## Building and Running

```bash
# Build release binaries
cargo build --release --bin ioquake3 --bin ioq3ded

# Run ioquake3-rs (auto-discovers baseq3/ next to the binary or in ~/.q3a)
./target/release/ioquake3

# Or pass an explicit game directory / launch straight into a map
./target/release/ioquake3 --basedir /path/to/q3a
./target/release/ioquake3 --basedir /path/to/q3a --map q3dm1 --no-ui --bots 4

# Connect directly to a multiplayer server (Protocol 68 or 71)
./target/release/ioquake3 --connect 127.0.0.1:27960

# Run the dedicated server (cross-play Protocol 68 + 71)
./target/release/ioq3ded --basedir /path/to/q3a --native-game +map q3dm1 --bots 4

# Run the test suite
cargo test --release --all-targets --all-features
```

## Configuration & Data Paths

`ioquake3-rs` searches for `baseq3/*.pk3` in order:

1. Explicit `--basedir <DIR>` or `+set fs_basepath <DIR>`
2. Current working directory (`./baseq3`) and the executable's directory
3. Standard user directories:
   - **Linux:** `~/.q3a`, `$XDG_DATA_HOME/ioquake3`
   - **macOS:** `~/Library/Application Support/Quake3`
   - **Windows:** `%APPDATA%\Quake3`

User configuration (`q3config.cfg`) and downloaded `.pk3` files are stored in `fs_homepath` (override with `+set fs_homepath <DIR>`).

## License & Attribution

`ioquake3-rs` is free software licensed under the GNU General Public License, version 2 — see [COPYING.txt](COPYING.txt). Based on [ioquake3](https://github.com/ioquake/ioq3) and the original id Software *Quake III: Arena* GPL source release ([docs/id-readme.txt](docs/id-readme.txt)).
