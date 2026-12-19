# Active palette missing from palettes -> E_STARSHIP_PALETTE
{ ... }:
{
  networking = {
    sysname = "prog";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  programs.starship.settings.palette = "missing";

  system.stateVersion = "2026.12";
}
