# Building `ioquake3-rs` for iOS

`ioquake3-rs` supports iOS 16.0+ (`arm64` / `aarch64-apple-ios`) with a native SwiftUI launcher (`ios/`) and the pure-Rust engine rendered over OpenGL ES 1.1 (`OpenGLES.framework`) + SDL2.

## Architecture

- **Rust static library (`libmain.a`):** built from `crates/client` (`crate-type = ["cdylib", "staticlib", "rlib"]`) targeting `aarch64-apple-ios`, exporting `ioq3_ios_main(argc, argv)`.
- **Native SwiftUI launcher (`ios/Ioquake3Launcher/`):** Apple HIG 3-tab interface (`Play`, `Assets`, `Settings`) with performance presets, launch targets (Main Menu / Skirmish / Direct Connect), `.pk3` / `baseq3` folder import, and full Apple **Files** app sharing (`UIFileSharingEnabled = true`).
- **Game data location:** `Documents/baseq3/` (visible in the iOS **Files** app under **On My iPhone → ioquake3-rs → baseq3**).

## Building via GitHub Actions (Unsigned IPA)

Trigger the **iOS IPA** workflow (`.github/workflows/ios.yml`) to build `ioquake3-rs-ios-arm64-unsigned.ipa` as a workflow artifact.

Sideload the unsigned `.ipa` onto an iPhone or iPad using **AltStore**, **SideStore**, **Sideloadly**, **TrollStore**, or **Xcode**.

## Building Locally on macOS

1. Install Xcode 16+, `cmake`, `ninja`, `xcodegen`, and the Rust target:
   ```bash
   rustup target add aarch64-apple-ios
   brew install cmake ninja xcodegen
   ```
2. Build `libSDL2.a` and `libmain.a` into `ios/Libs/arm64/` (see `.github/workflows/ios.yml` for the exact CMake and Cargo flags).
3. Generate and open the Xcode project:
   ```bash
   cd ios && xcodegen generate && open Ioquake3Rs.xcodeproj
   ```
4. Select your Apple Developer signing team and run on your device.
