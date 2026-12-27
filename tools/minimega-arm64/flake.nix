{
  description = "One-command Ubuntu arm64 nested-KVM and minimega bringup";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      system = "aarch64-darwin";
      pkgs = import nixpkgs { inherit system; };
      minimegaArm64 = pkgs.writeShellApplication {
        name = "minimega-arm64";
        runtimeInputs = with pkgs; [
          bash
          coreutils
          curl
          gawk
          git
          gnugrep
          gnused
          jq
          lima
          openssh
          qemu
        ];
        text = builtins.readFile ./minimega-arm64.sh;
      };
    in
    {
      packages.${system}.minimega-arm64 = minimegaArm64;
      apps.${system}.minimega-arm64 = {
        type = "app";
        program = "${minimegaArm64}/bin/minimega-arm64";
      };
    };
}
