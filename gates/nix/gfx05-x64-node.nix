# Gen-0001 node for the x86_64 gfx05 GL-grab gate (plan 14-02's T7).
#
# A terminal-shaped Fossil-root node on the desktop kernel (q35desktop: the
# shell's dev set plus gpu and audio, the kernel whose #G drives the GL
# device) with GFX-05's client and rio in the closure.  The gate's tail
# starts rio itself, with gfx05 as its window shell's program — the
# desktop session's own start is not part of this gate.
#
# baseManifest = "chain" in the gate file: the desktop base manifest has no
# amd64 side yet (T6's mirror owns it), so the image is packed on the chain
# tree, whose /dev/draw is shadowed and /mnt/wsys absent — the tail's
# preamble covers both, as the rig measured them.
{ ... }:
{
  system.arch = "x86_64";
  boot.loader.firmware = "bios";
  boot.kernelProfile = "q35desktop";

  networking = { sysname = "gfx05"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };
  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 36;
  };
  boot.initrd.packages = [ "boot" ];

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  # T7's client (D-05, D-07): the catalog package the role auto-wiring
  # adds.  rio for the window the frame is presented in; the base set
  # carries the preamble's ramfs, mkdir and bind.
  programs.gfx05.enable = true;
  environment.systemPackages = [ "rio" ];
  environment.variables.PATH = "/bin";
}
