# GFX-05's program, on (plan 14-02's T7): programs.gfx05.enable auto-wires
# the gfx05 package and starts no unit.
{ ... }:
{
  networking = {
    sysname = "gfx";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.gfx05.enable = true;

  system.stateVersion = "2026.12";
}
