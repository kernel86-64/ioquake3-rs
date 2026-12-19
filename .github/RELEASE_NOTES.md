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
> **Platform Testing Status:** Only the **Linux `x86_64`** build has been tested on real hardware against *Quake III: Arena* assets and live multiplayer servers. All **Windows** (`x86_64`, `ARM64`, `ARMv7`), **macOS** (`arm64`, `x86_64`), and **Linux `ARM64` / `ARMv7` / `i686`** builds are compiled in CI, **but have not yet been tested on real devices** — please report any platform-specific issues you encounter!

---

## Downloads & Installation

### Windows (untested)
All Windows zips have a **flat drop-in layout** (`ioquake3.exe`, `ioq3ded.exe`, `SDL2.dll`, `COPYING.txt`, `README.md` directly at the archive root with no subfolder):
- **`ioquake3-rs-windows-x86_64-1.36.0.zip`** — Windows 64-bit (`x86_64`)
- **`ioquake3-rs-windows-arm64-1.36.0.zip`** — Windows on ARM 64-bit (`ARM64` / `aarch64`)
- **`ioquake3-rs-windows-armv7-1.36.0.zip`** — Experimental Windows on ARM 32-bit (`ARMv7` / `thumbv7a`, e.g. Windows 10 ARM32 builds such as 15035 / Surface RT; requires OpenGL32 runtime or software/wrapper `opengl32.dll`)
- **Installation:** Extract the zip **directly into your Quake III Arena game directory** so that `ioquake3.exe`, `ioq3ded.exe`, and `SDL2.dll` sit right next to `quake3.exe` and the `baseq3\` folder, then launch `ioquake3.exe`.

### Linux
Portable archives (`.zip` / `.tar.gz`) containing `ioquake3`, `ioq3ded`, `start_server.sh`, docs, and icons, plus Debian/Ubuntu `.deb` packages (`/opt/ioquake3-rs` + `/usr/bin/ioquake3-rs`, `/usr/bin/ioq3ded-rs`):
- **`x86_64` (tested):** `ioquake3-rs-linux-x86_64-1.36.0.{zip,tar.gz,deb}`
- **`i686` / 32-bit x86 (untested):** `ioquake3-rs-linux-i686-1.36.0.{zip,tar.gz,deb}`
- **`ARM64` / `aarch64` (untested):** `ioquake3-rs-linux-arm64-1.36.0.{zip,tar.gz,deb}`
- **`ARMv7` / `armhf` (untested):** `ioquake3-rs-linux-armv7-1.36.0.{zip,tar.gz,deb}`
- Requires system `libsdl2-2.0-0` and OpenGL (`libgl1`). Place `baseq3/` next to the binaries or in `~/.q3a/baseq3/` (or pass `--basedir /path/to/q3a`).

### macOS (untested)
Each archive contains `ioquake3.app` (with `libSDL2-2.0.0.dylib` bundled inside the app), `ioq3ded`, `COPYING.txt`, and `README.md`:
- **Apple Silicon (`arm64`):** `ioquake3-rs-macOS-arm64-1.36.0.dmg` / `ioquake3-rs-macOS-arm64-1.36.0.zip`
- **Intel (`x86_64`):** `ioquake3-rs-macOS-x86_64-1.36.0.dmg` / `ioquake3-rs-macOS-x86_64-1.36.0.zip`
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
	+ Cross-platform builds for Linux (x86_64, i686, arm64, armv7), Windows (x86_64, arm64, experimental armv7),
		and macOS (arm64, x86_64)
	+ Verified with 2,392 automated tests across all workspace crates
```
