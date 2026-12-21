# Building and Running ioquake3-rs on Android

This guide covers device requirements, the Android launcher, building the universal APK locally on Linux (or downloading it from GitHub Actions), and installing Quake III Arena game data (`baseq3/*.pk3`).

## Requirements

- **Android version:** Android 7.0 (Nougat, API level 24) or higher
- **Graphics:** OpenGL ES 1.1+ capable GPU
- **Supported ABIs:** `arm64-v8a` (64-bit ARM) and `armeabi-v7a` (32-bit ARM), both bundled in the universal APK
- **Game data:** Legally obtained Quake III Arena `.pk3` files (`baseq3/pak0.pk3` through `pak8.pk3`)

## Material 3 Expressive Launcher Features

The Android wrapper includes a Material 3 Expressive launcher organized into three tabs:

- **Play:** Quick-launch presets (such as single-player skirmish, Arena / Q3DM17, or custom command-line arguments) and one-tap launch into the native SDL2/OpenGL ES engine.
- **Assets & Mods:** Storage Access Framework (SAF) import for individual `.pk3` archives or an entire `baseq3` / mod folder, plus mod directory selection (`+set fs_game <mod>`).
- **Config:** Live `q3config.cfg` editor with save/reload support for tuning bindings, sensitivity, renderer cvars, and audio settings directly on-device.

## Option 1: Download Prebuilt APK from GitHub Actions

1. Open the repository's **Actions** tab on GitHub and select the **Android APK** workflow (`.github/workflows/android.yml`).
2. Open the latest successful run (or trigger one manually via **Run workflow**).
3. Download the **`ioquake3-rs-android-universal-debug.apk`** artifact and extract it.
4. Sideload the APK on your device or install via ADB:
   ```bash
   adb install -r app-debug.apk
   ```

## Option 2: Build Locally on Linux

### Prerequisites

- **JDK 17** (e.g. Eclipse Temurin 17)
- **Android SDK** (platform 35 / build-tools) and **Android NDK** (r26+ recommended)
- **Rust toolchain** with Android targets:
  ```bash
  rustup target add aarch64-linux-android armv7-linux-androideabi
  ```
- **CMake**, **Ninja**, **curl**, and **Gradle 8.13**:
  ```bash
  sudo apt-get update && sudo apt-get install -y cmake ninja-build curl
  ```

Set `NDK` to your Android NDK installation path (for example `$ANDROID_HOME/ndk/<version>`):

```bash
export NDK="$ANDROID_HOME/ndk/27.2.12479018"
export LLVM_BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
export SYSROOT_LIB="$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib"
```

### 1. Build SDL2 2.32.10 and Copy Java Activity Sources

From the repository root:

```bash
SDL_VERSION="2.32.10"
curl -fsSL -o "SDL2-${SDL_VERSION}.tar.gz" \
  "https://github.com/libsdl-org/SDL/releases/download/release-${SDL_VERSION}/SDL2-${SDL_VERSION}.tar.gz"
tar -xzf "SDL2-${SDL_VERSION}.tar.gz"

mkdir -p android/app/src/main/java/org/libsdl/app
cp "SDL2-${SDL_VERSION}"/android-project/app/src/main/java/org/libsdl/app/*.java \
  android/app/src/main/java/org/libsdl/app/

for ABI in arm64-v8a armeabi-v7a; do
  cmake -S "SDL2-${SDL_VERSION}" -B "sdl2-build-${ABI}" -G Ninja \
    -DCMAKE_TOOLCHAIN_FILE="${NDK}/build/cmake/android.toolchain.cmake" \
    -DANDROID_ABI="${ABI}" \
    -DANDROID_PLATFORM=android-24 \
    -DCMAKE_BUILD_TYPE=Release \
    -DSDL_TEST=OFF \
    -DSDL_STATIC=OFF \
    -DSDL_SHARED=ON
  cmake --build "sdl2-build-${ABI}" --parallel

  mkdir -p "android/app/src/main/jniLibs/${ABI}"
  cp "sdl2-build-${ABI}/libSDL2.so" "android/app/src/main/jniLibs/${ABI}/libSDL2.so"
done
```

### 2. Build Rust `libmain.so` for Both ABIs

```bash
# arm64-v8a
CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="${LLVM_BIN}/aarch64-linux-android24-clang" \
SDL2_LIB_DIR="${PWD}/sdl2-build-arm64-v8a" \
  cargo build --release --locked --target aarch64-linux-android -p ioquake3 --lib
"${LLVM_BIN}/llvm-strip" target/aarch64-linux-android/release/libmain.so
cp target/aarch64-linux-android/release/libmain.so \
  android/app/src/main/jniLibs/arm64-v8a/libmain.so

# armeabi-v7a
CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER="${LLVM_BIN}/armv7a-linux-androideabi24-clang" \
SDL2_LIB_DIR="${PWD}/sdl2-build-armeabi-v7a" \
  cargo build --release --locked --target armv7-linux-androideabi -p ioquake3 --lib
"${LLVM_BIN}/llvm-strip" target/armv7-linux-androideabi/release/libmain.so
cp target/armv7-linux-androideabi/release/libmain.so \
  android/app/src/main/jniLibs/armeabi-v7a/libmain.so

# Copy libc++_shared.so if any native library links against it
for PAIR in "arm64-v8a:aarch64-linux-android" "armeabi-v7a:arm-linux-androideabi"; do
  ABI="${PAIR%%:*}"
  TRIPLE="${PAIR##*:}"
  if "${LLVM_BIN}/llvm-readelf" -d \
    "android/app/src/main/jniLibs/${ABI}/libSDL2.so" \
    "android/app/src/main/jniLibs/${ABI}/libmain.so" \
    | grep -q 'NEEDED.*libc++_shared\.so'; then
    cp "${SYSROOT_LIB}/${TRIPLE}/libc++_shared.so" \
      "android/app/src/main/jniLibs/${ABI}/libc++_shared.so"
  fi
done
```

### 3. Assemble the APK with Gradle

```bash
cd android
gradle assembleDebug --no-daemon
```

The resulting universal APK is written to:

```text
android/app/build/outputs/apk/debug/app-debug.apk
```

Verify that both ABIs are packaged inside the APK:

```bash
unzip -l android/app/build/outputs/apk/debug/app-debug.apk | grep '\.so$'
```

## Installing Game Data (`baseq3/pak0.pk3` .. `pak8.pk3`)

`ioquake3-rs` requires the Quake III Arena `.pk3` files (`pak0.pk3` from the retail game plus `pak1.pk3`..`pak8.pk3` from the 1.32 point release).

### Method A: Launcher Import Button (Recommended)

1. Copy your `baseq3` folder (or `.pk3` files) to your Android device (e.g., into `Downloads/`).
2. Open the **ioquake3-rs** launcher and switch to the **Assets & Mods** tab.
3. Tap **Import `.pk3`** or **Import Folder** and select your `baseq3` directory or individual `pak0.pk3`..`pak8.pk3` files via the Android Storage Access Framework (SAF) picker.
4. The launcher copies the archives into the app's external files directory under `baseq3/`.

### Method B: Push with `adb`

With USB debugging enabled, push your `baseq3/` directory directly to the app's external storage directory:

```bash
APP_ID="org.ioquake3.rs"
adb shell mkdir -p "/sdcard/Android/data/${APP_ID}/files/baseq3"
adb push /path/to/baseq3/pak*.pk3 "/sdcard/Android/data/${APP_ID}/files/baseq3/"
```

> **Note:** If you installed a build with a different application ID, replace `APP_ID` with the package name reported by `adb shell pm list packages | grep ioquake3`.
