# x86_64 node for the Rio living-window ornaments QEMU gate: the desktop
# node plus the shared four-window ornament configuration.
{ ... }:
{
  imports = [ ./desktop-x64-node.nix ./ornaments-desktop.nix ];
}
