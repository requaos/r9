{ repoRoot }:

let
  gateLock = builtins.fromJSON (builtins.readFile (repoRoot + "/gates/nixcfg/flake.lock"));
  nixpkgsRev = gateLock.nodes.nixpkgs.locked.rev;
  nixpkgs = builtins.getFlake "github:NixOS/nixpkgs/${nixpkgsRev}";

  fleetLib = import (repoRoot + "/nix/lib/eval-r9-fleet.nix") { inherit (nixpkgs) lib; };
  fixtures = import (repoRoot + "/gates/nixcfg/parity-fixtures.nix") { inherit fleetLib; };
in
{
  matrix = {
    x86_64 = fixtures.matrixFor "x86_64";
    aarch64 = fixtures.matrixFor "aarch64";
  };

  isolated = {
    x86_64 = fixtures.isolatedFor "x86_64";
    aarch64 = fixtures.isolatedFor "aarch64";
  };

  inherit (fixtures) registry;

  fleet = {
    x86_64 = builtins.mapAttrs (_: spec: builtins.toJSON spec) (fixtures.fleetFor "x86_64").specs;
    aarch64 = builtins.mapAttrs (_: spec: builtins.toJSON spec) (fixtures.fleetFor "aarch64").specs;
  };

  fleetNegative = {
    x86_64 = fixtures.fleetNegativeFor "x86_64";
    aarch64 = fixtures.fleetNegativeFor "aarch64";
  };
}
