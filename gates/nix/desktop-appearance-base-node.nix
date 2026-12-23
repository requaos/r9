# Base node for the rio appearance live gate: the x86_64 desktop node with
# the boot-time r9nvram unlock bypassed as an ephemeral vault.  The main
# tree's default boot.nvram.partition (/dev/sdC0/r9nvram) names no device on
# this image and fails boot-activate before the desktop starts (the
# pre-existing standing red recorded in EXECUTION.md); the appearance work
# does not touch the vault, so the evidence gate keeps it out of the way.
{ ... }:
{
  imports = [ ./desktop-x64-node.nix ];

  boot.nvram.partition = "ram-ephemeral";
}
