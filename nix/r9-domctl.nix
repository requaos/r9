# nix/r9-domctl.nix — host domctl binary for mesh domain generation.
{
  pkgs,
  lib,
  toolchain,
  root ? ./..,
  version ? "0",
}:

let
  domctlSrc = builtins.path {
    path = root;
    name = "r9-domctl-source";
    filter = path: _type:
      if toString path == toString root then true
      else
        let
          rel = lib.removePrefix ((toString root) + "/") (toString path);
          parts = lib.splitString "/" rel;
          base = lib.head parts;
        in
        !(base == "nix" || base == "gates" || base == "docs"
          || base == ".planning" || base == ".github" || base == ".claude"
          || rel == "flake.nix" || rel == "flake.lock"
          || builtins.any (c: c == "target" || c == ".git") parts);
  };
  cargoDeps = pkgs.rustPlatform.importCargoLock {
    lockFile = root + "/sys/src/libstd_r9/examples/domctl/Cargo.lock";
  };
in
pkgs.stdenv.mkDerivation {
  pname = "r9-domctl";
  inherit version;
  src = domctlSrc;

  nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ];
  cargoRoot = "sys/src/libstd_r9/examples/domctl";
  inherit cargoDeps;

  buildPhase = ''
    runHook preBuild
    cargo build --release --locked \
      --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/bin"
    install -m0755 sys/src/libstd_r9/examples/domctl/target/release/domctl \
      "$out/bin/domctl"
    runHook postInstall
  '';
}
