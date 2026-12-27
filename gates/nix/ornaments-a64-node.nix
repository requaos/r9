# aarch64 node for the Rio living-window ornaments QEMU gate: the desktop
# node plus the shared four-window ornament configuration.
{ ... }:
{
  imports = [ ./desktop-a64-node.nix ./ornaments-desktop.nix ];
}
