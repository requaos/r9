# Malformed palette color -> E_STARSHIP_COLOR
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

  programs.starship.settings.palettes.r9dark = {
    teal = "#65c5bb";
    coral = "red";
  };

  system.stateVersion = "2026.12";
}
