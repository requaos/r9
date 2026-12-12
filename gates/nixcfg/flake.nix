{
  description = "Plan r9 nixcfg host-module parity gate (standalone)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "aarch64-darwin" "aarch64-linux" "x86_64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;

      # The flake lives in a subdirectory, so pure flake inputs cannot reach
      # ../../nix.  Callers set this and pass --impure; no network is used.
      repoRootEnv = builtins.getEnv "R9_NIXCFG_REPO_ROOT";
      repoRoot =
        if repoRootEnv == "" then
          throw "R9_NIXCFG_REPO_ROOT must be the r9 checkout root (run nix with --impure)"
        else
          /. + repoRootEnv;

      fleetLib = import (repoRoot + "/nix/lib/eval-r9-fleet.nix") { inherit (nixpkgs) lib; };
      fixtures = import ./parity-fixtures.nix { inherit fleetLib; };

      parityOutput = {
        matrix = {
          x86_64 = fixtures.matrixFor "x86_64";
          aarch64 = fixtures.matrixFor "aarch64";
        };

        fleet = {
          x86_64 = builtins.mapAttrs (_: spec: builtins.toJSON spec) (fixtures.fleetFor "x86_64").specs;
          aarch64 = builtins.mapAttrs (_: spec: builtins.toJSON spec) (fixtures.fleetFor "aarch64").specs;
        };

        fleetNegative = {
          x86_64 = fixtures.fleetNegativeFor "x86_64";
          aarch64 = fixtures.fleetNegativeFor "aarch64";
        };
      };
    in
    {
      lib = fleetLib;

      inherit (parityOutput) matrix fleet fleetNegative;
      parity = parityOutput;

      checks = forAllSystems (system: {
        nixcfg-module-schema = import ./check.nix {
          pkgs = nixpkgs.legacyPackages.${system};
          inherit fleetLib;
        };
      });
    };
}
