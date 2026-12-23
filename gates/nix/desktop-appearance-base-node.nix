# Base node for the rio appearance live gate: the x86_64 desktop node with
# the boot-time r9nvram unlock bypassed as an ephemeral vault.  The main
# tree's default boot.nvram.partition (/dev/sdC0/r9nvram) names no device on
# this image and fails boot-activate before the desktop starts (the
# pre-existing standing red recorded in EXECUTION.md); the appearance work
# does not touch the vault, so the evidence gate keeps it out of the way.
{ lib, ... }:
{
  imports = [ ./desktop-x64-node.nix ];

  boot.nvram.partition = "ram-ephemeral";

  # A slim desktop set for the appearance evidence: the session's own
  # programs (rio, rc, acme, fbcons, coreutils) and the activation/supervisor
  # units, without the image-filling games/guitools/sam multicall aliases.
  # Each generation realizes its package bins, so a 900 MiB generation takes
  # many minutes to write to the guest's Fossil root; the slim set keeps the
  # live switch/rollback legs fast.
  environment.systemPackages = lib.mkForce [
    "acme"
    "bind"
    "cat"
    "coreutils"
    "cpusrv"
    "crlsync"
    "echo"
    "factotum"
    "fbcons"
    "init"
    "ipconfig"
    "ls"
    "mount"
    "nettools"
    "plumber"
    "r9-starship"
    "ramfs"
    "rc"
    "rio"
    "webfs"
  ];
}
