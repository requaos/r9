# nix/r9-mkpaqfs.nix — r9's pure-Rust paqfs writer as a host binary.
#
# tools/r9-mkpaqfs is the built-in default of `cargo xtask image`; this
# derivation installs the same release binary as `bin/mkpaqfs`, so the
# devshell's R9_MKPAQFS and the gate wrappers use the Rust writer rather
# than Harvey's C mkpaqfs or a plan9port host build.
{
  pkgs,
  toolchain,
  cargoDeps,
  src,
  version ? "0",
}:

pkgs.stdenv.mkDerivation {
  pname = "r9-mkpaqfs";
  inherit version src;

  nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ];
  inherit cargoDeps;

  buildPhase = ''
    runHook preBuild
    cargo build --release --locked --manifest-path tools/r9-mkpaqfs/Cargo.toml
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/bin"
    cp tools/r9-mkpaqfs/target/release/r9-mkpaqfs "$out/bin/mkpaqfs"
    runHook postInstall
  '';
}
