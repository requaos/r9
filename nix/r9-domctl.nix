# Host mesh provisioning binary (domctl by default, or meshsetup).
{
  pkgs,
  lib,
  toolchain,
  root ? ./..,
  version ? "0",
  program ? "domctl",
}:

let
  hostToolSrc = builtins.path {
    path = root;
    name = "r9-${program}-source";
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
    lockFile = root + "/sys/src/libstd_r9/examples/${program}/Cargo.lock";
  };
in
pkgs.stdenv.mkDerivation {
  pname = "r9-${program}";
  inherit version;
  src = hostToolSrc;

  nativeBuildInputs = [ toolchain pkgs.rustPlatform.cargoSetupHook ];
  cargoRoot = "sys/src/libstd_r9/examples/${program}";
  inherit cargoDeps;

  buildPhase = ''
    runHook preBuild
    cargo build --release --locked \
      --manifest-path sys/src/libstd_r9/examples/${program}/Cargo.toml
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/bin"
    install -m0755 sys/src/libstd_r9/examples/${program}/target/release/${program} \
      "$out/bin/${program}"
    runHook postInstall
  '';
}
