{
  description = "r9term Android SDK/NDK/JDK/Gradle/Rust cross-target environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/1c89083e451e891152365b799595cf7790a43325";
    rust-overlay = {
      url = "github:oxalica/rust-overlay/c85ccd343087c57da6021cafa1647142ad03e32e";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, rust-overlay }:
    let
      systems = [ "aarch64-darwin" "x86_64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;

      pkgsFor = system: import nixpkgs {
        inherit system;
        config = {
          allowUnfree = true;
          android_sdk.accept_license = true;
        };
        overlays = [ rust-overlay.overlays.default ];
      };

      androidVersion = "26.1.10909125";
      androidApi = "34";

      mkShell = system:
        let
          pkgs = pkgsFor system;
          android = pkgs.androidenv.composeAndroidPackages {
            platformVersions = [ "34" ];
            buildToolsVersions = [ "34.0.0" ];
            includeNDK = true;
            ndkVersions = [ androidVersion ];
            includeEmulator = false;
            includeSystemImages = false;
          };
          sdk = android.androidsdk;
          ndk = android.ndk-bundle;
          rust = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain-android.toml;
          ndkHost =
            if pkgs.stdenv.hostPlatform.isDarwin then "darwin-x86_64" else "linux-x86_64";
        in
        pkgs.mkShell {
          packages = [
            rust
            pkgs.cargo-ndk
            pkgs.jdk17
            pkgs.gradle
            pkgs.pkg-config
            pkgs.cmake
            pkgs.ninja
          ];

          shellHook = ''
            export ANDROID_HOME="${sdk}/libexec/android-sdk"
            export ANDROID_SDK_ROOT="$ANDROID_HOME"
            export ANDROID_NDK_HOME="${ndk}/libexec/android-sdk/ndk/${androidVersion}"
            export ANDROID_NDK_ROOT="$ANDROID_NDK_HOME"
            export JAVA_HOME="${pkgs.jdk17}"
            export ANDROID_API=${androidApi}

            if [ ! -d "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/${ndkHost}" ]; then
              echo "r9term: expected NDK host toolchain at ${ndkHost}" >&2
              echo "r9term: available: $(ls "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" 2>/dev/null)" >&2
            fi

            export CC_aarch64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/${ndkHost}/bin/aarch64-linux-android${androidApi}-clang"
            export AR_aarch64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/${ndkHost}/bin/llvm-ar"
            export RANLIB_aarch64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/${ndkHost}/bin/llvm-ranlib"
            export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"

            export CC_x86_64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/${ndkHost}/bin/x86_64-linux-android${androidApi}-clang"
            export AR_x86_64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/${ndkHost}/bin/llvm-ar"
            export RANLIB_x86_64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/${ndkHost}/bin/llvm-ranlib"
            export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$CC_x86_64_linux_android"

            export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
            export CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
            export PKG_CONFIG_ALLOW_CROSS=1

            echo "r9term android shell: sdk=$ANDROID_HOME ndk=$ANDROID_NDK_HOME"
            echo "  rust: $(rustc --version)"
            echo "  cargo-ndk: $(cargo ndk --version)"
            echo "  java: $($JAVA_HOME/bin/java -version 2>&1 | head -1)"
          '';
        };
    in
    {
      devShells = forAllSystems (system: {
        default = mkShell system;
      });

      formatter = forAllSystems (system: (pkgsFor system).nixfmt-rfc-style);
    };
}
