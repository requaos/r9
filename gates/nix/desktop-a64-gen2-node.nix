# Gen-0002 node for the desktop-a64 D-33 step 2 live-switch leg: the shared
# desktop module plus a desktop appearance change (session-owned rio changes,
# the supervised daemon units stay kept).
{ ... }:
{
  imports = [ ./desktop-a64-node.nix ];

  services.desktop.theme.preset = "dark";
}
