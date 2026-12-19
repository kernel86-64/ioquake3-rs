```
              ,--------------------------------------------------.
              |   _                     _       ____             |
              |  (_)___  __ _ _  _ __ _| |_____|__ /   _ __ ___  |
              |  | / _ \/ _` | || / _` | / / -_)|_ \__| '__/ __| |
              |  |_\___/\__, |\_,_\__,_|_\_\___|___/  |_|  \__ \ |
              |            |_|                             |___/ |
              `--- https://github.com/kernel86-64/ioquake3-rs ---'
```

# ioquake3-rs 1.36.0

First cross-platform release of **ioquake3-rs**, a 100% pure-Rust implementation of the *Quake III: Arena* and *Team Arena* engine derived from [ioquake/ioq3](https://github.com/ioquake/ioq3) under the GNU General Public License v2 (`COPYING.txt`).

> [!NOTE]
> **Game Data Required:** Just like upstream ioquake3, this release contains only the GPLv2 engine binaries (`ioquake3` and `ioq3ded`). To play *Quake III: Arena* or *Team Arena*, you still need your own copy of the `baseq3/*.pk3` (and optional `missionpack/*.pk3`) game data files.

> [!WARNING]
> **Platform Testing Status:** The **Linux** (`x86_64`) build has been tested extensively against real *Quake III: Arena* assets and live multiplayer servers. The **Windows** and **macOS** builds are compiled natively in CI, **but have not yet been tested on real Windows/macOS hardware** — please report any platform-specific issues you encounter!

---

## Downloads & Installation

### Windows (`x86_64`, untested)
- **`ioquake3-rs-windows-x86_64-1.36.0.zip`**
  - Contains `ioquake3.exe`, `ioq3ded.exe`, `SDL2.dll`, `COPYING.txt`, and `README.md` directly at the archive root (no nested subfolder).
  - **Installation:** Extract the zip **directly into your Quake III Arena game directory** so that `ioquake3.exe`, `ioq3ded.exe`, and `SDL2.dll` sit right next to `quake3.exe` and the `baseq3\` folder, then launch `ioquake3.exe`.

### Linux (`x86_64`)
- **`ioquake3-rs-linux-1.36.0.zip`** / **`ioquake3-rs-linux-1.36.0.tar.gz`**
  - Portable archive containing `ioquake3`, `ioq3ded`, `start_server.sh`, docs, and icons.
  - Requires system `libsdl2-2.0-0` and OpenGL (`libgl1`).
  - Place `baseq3/` next to the binaries or in `~/.q3a/baseq3/` (or pass `--basedir /path/to/q3a`).
- **`ioquake3-rs-linux-1.36.0.deb`**
  - Debian/Ubuntu package installing into `/opt/ioquake3-rs` with `/usr/bin/ioquake3-rs` and `/usr/bin/ioq3ded-rs`.

### macOS (`arm64`, untested)
- **`ioquake3-rs-macOS-arm64-1.36.0.dmg`** / **`ioquake3-rs-macOS-arm64-1.36.0.zip`**
  - Contains `ioquake3.app` (with `libSDL2-2.0.0.dylib` bundled inside the app), `ioq3ded`, `COPYING.txt`, and `README.md`.
  - Place `baseq3/` in `~/Library/Application Support/Quake3/baseq3/`, `/Applications/Quake3/baseq3/`, or directly beside `ioquake3.app`.
  - Because the app bundle is ad-hoc signed, you may need to right-click → *Open* or run `xattr -dr com.apple.quarantine ioquake3.app` on first launch.

### Checksums
- **`SHA256SUMS.txt`** — SHA-256 digests for all release archives.

---

## Major Features & Changes (ChangeLog)

```
2026-12-19 kernel86-64
	+ Complete pure-Rust implementation of the ioquake3 / Quake III: Arena & Team Arena engine (ioquake3-rs 1.36.0)
	+ Zero C/C++ source files remaining; builds both ioquake3 client and ioq3ded dedicated server
	+ OpenGL 1.x and OpenGL 2.x (cl_renderer opengl2) renderers with GLSL shaders, HDR/bloom,
		cascaded sun shadows, pshadows, lens flares (r_flares), MSAA (r_ext_multisample),
		software gamma/overbright, live videoMap RoQ textures, and player/entity shadows (cg_shadows 0-3, r_shadows)
	+ Full QVM interpreter for vm/ui.qvm, vm/cgame.qvm (cl_vm_cgame), and vm/qagame.qvm (sv_vm_game / --vm-game),
		alongside native Rust game, cgame, and botlib backends
	+ Team Arena (missionpack) gameplay: 1FCTF, Overload, Harvester; Nailgun, Prox Launcher, Chaingun;
		Scout, Guard, Doubler, Ammo Regen runes; Kamikaze & Invulnerability holdables; UI_PC_* menu parser
	+ Simultaneous Protocol 68 (Quake III Arena 1.32b/c) and Protocol 71 (ioquake3) cross-play,
		IPv6 client & server browser, sv_pure 1 MD4 verification, HTTP/UDP pk3 downloads, /rcon and /serverstatus
	+ Protocol 71 VoIP voice chat (sv_voip, SDL2 microphone capture, VAD, SCR_DrawVoipMeter)
	+ Live .dm_68 / .dm_71 demo recording (/record, /stoprecord) and playback, RoQ cinematics, and AVI capture (/video)
	+ fs_game mod overlay, MODS menu discovery ($modlist), and live game_restart / vid_restart switching
	+ Full 3D UI scenes and player model previews from vm/ui.qvm (banner5.md3, Setup -> Player)
	+ SDL2 3D audio mixer (looping music, Ogg Vorbis/Opus), SDL2 gamepad/joystick input,
		and SDL2 system clipboard support (Ctrl+V / Shift+Insert / Ctrl+C)
	+ Verified with 2,392 automated tests across all workspace crates
```
