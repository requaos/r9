{
  description = "APEX standalone cross-build devshell for r9";

  # Same nixpkgs revision as r9's root flake (flake.lock), restated here so
  # this directory builds without the root flake and without network drift.
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/1c89083e451e891152365b799595cf7790a43325";

  outputs = { self, nixpkgs }:
    let
      systems = [ "aarch64-darwin" "x86_64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      devShells = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
        in
        {
          default = pkgs.mkShellNoCC {
            packages = [
              pkgs.clang
              # Cross-target flags must reach Clang itself, not the host
              # cc-wrapper; the unwrapped binary goes first on PATH.
              pkgs.llvmPackages.clang-unwrapped
              pkgs.lld
              pkgs.llvm
              pkgs.gnumake
            ];
            shellHook = ''
              export PATH="${pkgs.llvmPackages.clang-unwrapped}/bin:$PATH"
              echo "apex devshell: $(clang --version | head -1)" >&2
              echo "apex devshell: $(ld.lld --version | head -1)" >&2
              echo "apex devshell: make x86_64 | make aarch64 | make check" >&2
            '';
          };
        });

      formatter = forAllSystems (system:
        let pkgs = import nixpkgs { inherit system; };
        in pkgs.nixfmt-rfc-style);
    };
}
