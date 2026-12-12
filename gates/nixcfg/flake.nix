{
  description = "Plan r9 nixcfg host-module parity gate (standalone)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      # The flake lives in a subdirectory, so pure flake inputs cannot reach
      # ../../nix.  Callers set this and pass --impure; no network is used.
      repoRootEnv = builtins.getEnv "R9_NIXCFG_REPO_ROOT";
      repoRoot =
        if repoRootEnv == "" then
          throw "R9_NIXCFG_REPO_ROOT must be the r9 checkout root (run nix with --impure)"
        else
          /. + repoRootEnv;

      fleetLib = import (repoRoot + "/nix/lib/eval-r9-fleet.nix") { inherit (nixpkgs) lib; };
    in
    {
      lib = fleetLib;

      checks.${builtins.currentSystem} = {
        nixcfg-module-schema = import ./check.nix {
          pkgs = nixpkgs.legacyPackages.${builtins.currentSystem};
          inherit fleetLib;
        };
      };
    };
}
