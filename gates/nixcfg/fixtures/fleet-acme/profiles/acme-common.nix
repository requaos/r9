# Shared domain defaults imported by every acme.r9 fleet node.
{ lib, ... }:
{
  networking.domain = lib.mkDefault "acme.r9";
  boot.kernelParams = [ "console=0" ];
  system.stateVersion = "2026.12";
}
