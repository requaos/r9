# r9term Android client

This directory is a standard Gradle Kotlin DSL / Jetpack Compose application.
The native library is built outside Gradle by `cargo-ndk`, because the Nix
flake supplies the SDK, NDK, JDK, Gradle, Rust toolchain, and Android Rust
targets as one pinned closure.

## Reproducible environment

From the repository root:

```sh
nix develop ./tools/r9term -c sh -c 'echo $ANDROID_NDK_ROOT && cargo ndk --version && java -version && gradle --version'
```

The shell exports `ANDROID_HOME`, `ANDROID_SDK_ROOT`, `ANDROID_NDK_HOME`,
`ANDROID_NDK_ROOT`, `JAVA_HOME`, both Android cross linkers, and the
`CC_*`/`AR_*` variables.

## Native library

```sh
nix develop ./tools/r9term -c cargo ndk -t arm64-v8a -t x86_64 \
  -o tools/r9term/android-app/app/src/main/jniLibs \
  build --manifest-path tools/r9term/Cargo.toml -p r9term-android-ffi
```

Or let Gradle invoke the same command:

```sh
nix develop ./tools/r9term -c gradle -p tools/r9term/android-app \
  :app:assembleDebug -Pr9term.buildNative=true
```

For the release variant, run:

```sh
nix develop ./tools/r9term -c gradle -p tools/r9term/android-app \
  :app:assembleRelease -Pr9term.buildNative=true
```

The native tasks use separate `build/native/debug` and `build/native/release` directories, ignoring manually staged JNI libraries when enabled. The release APK is unsigned until the [release signing step](../../../docs/releases.md#r9term).

## Gradle configuration check

```sh
nix develop ./tools/r9term -c gradle -p tools/r9term/android-app tasks
```

Gradle resolves the Android Gradle Plugin, Kotlin, Compose, CameraX, and
AndroidX artifacts from `google()` and `mavenCentral()`.  Those Maven
downloads are **outside** the Nix store and are not sandboxed; the Nix flake
pins the compiler/SDK side only.  Use `--offline` once
`~/.gradle/caches/modules-2` is populated.
