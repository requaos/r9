# The aarch64 GFX-05 gate's node: the desktop configuration with gfx05 in the
# closure, booting to the headless rc escape on the desktop debug kernel.
{ lib, ... }:
{
  imports = [ ./desktop.nix ];

  system.arch = "arm64";
  boot.kernelProfile = lib.mkForce "virtdesktop-debug";
  boot.kernelParams = [ "desktop_autologin=1" ];
  programs.gfx05.enable = true;
}
