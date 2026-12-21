# The x86_64 desktop as a person sits at it (boot-r9-desktop-x64): the
# desktop gate's node — the shared module, system.arch and
# boot.kernelProfile alone (contract 2) — and T7's client in the set.
#
# gfx05 is IN the image and started by hand: a shell window's
#   gfx05 --base '#G' --window hook      (or --window software)
# Nothing of the desktop session runs it.  The gate that drives it
# (gates/nix/gfx05-x64.nix) stages a window-shell hook into rcmain; this
# node does not, so rio's windows open on an ordinary shell.
{ ... }:
{
  imports = [ ./desktop-x64-node.nix ];

  programs.gfx05.enable = true;
}
