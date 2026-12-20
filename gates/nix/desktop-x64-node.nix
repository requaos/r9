# The x86_64 desktop configuration (T6): the shared module,
# system.arch and boot.kernelProfile alone (contract 2).  desktop.nix
# states its (aarch64) kernel profile plainly, so the profile that
# differs takes the priority — still the one assignment.
{ lib, ... }:
{
  imports = [ ./desktop.nix ];

  system.arch = "x86_64";
  boot.kernelProfile = lib.mkForce "q35desktop";
}
