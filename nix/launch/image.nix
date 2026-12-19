# nix/launch/image.nix — r9Image: a Fossil root disk from an r9 Nix configuration.
#
# Interface (exposed as flake output `r9Image.<system>`):
#   r9Image.<system> { configuration, arch, kernelProfile, bootstrap ? false, ... }
#     -> derivation with $out/root.img (+ index.img when the configuration names
#        an index device) and $out/meta.json.
#   r9Image.<system>.pins -> verification derivations.
#
# TODO: implementation pending (RED).
{ lib, pkgs, toolchain, mkpaqfs, root ? ../.., system }:

let
  build = _args:
    throw "r9Image: implementation pending";
in
{
  __functor = _self: build;
  inherit build;

  pins = {
    singlePackageAarch64 = build {
      configuration = builtins.toFile "r9-pin-single-aarch64.nix" ''
        { config, lib, pkgs, ... }:
        {
          networking = { sysname = "pin01"; domain = "glenda.r9"; };
          mesh.join.enable = true;
          boot.initrd.packages = [ "boot" ];
          environment.systemPackages = [ "boot" ];
          system.stateVersion = "2026.12";
        }
      '';
      arch = "aarch64";
      kernelProfile = "virt";
    };
    singlePackageX86_64 = build {
      configuration = builtins.toFile "r9-pin-single-x86_64.nix" ''
        { config, lib, pkgs, ... }:
        {
          networking = { sysname = "pin01"; domain = "glenda.r9"; };
          mesh.join.enable = true;
          boot.initrd.packages = [ "boot" ];
          environment.systemPackages = [ "boot" ];
          system.stateVersion = "2026.12";
        }
      '';
      arch = "x86_64";
      kernelProfile = "q35";
    };
    missingBlobAarch64 = build {
      configuration = builtins.toFile "r9-pin-missing-blob.nix" ''
        { config, lib, pkgs, ... }:
        {
          networking = { sysname = "pin01"; domain = "glenda.r9"; };
          mesh.join.enable = true;
          boot.initrd.packages = [ "boot" ];
          environment.systemPackages = [ "boot" ];
          system.stateVersion = "2026.12";
        }
      '';
      arch = "aarch64";
      kernelProfile = "virt";
      _faultDeleteBlob = true;
    };
  };
}
