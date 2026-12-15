# nix/r9-mkpaqfs.nix — r9's pure-Rust paqfs writer as a host binary.
#
# tools/r9-mkpaqfs is the built-in default of `cargo xtask image`; this
# derivation packages the same writer for use outside xtask.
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
