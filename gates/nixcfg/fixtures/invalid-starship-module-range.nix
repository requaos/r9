# Negative module integer field -> E_STARSHIP_MODULE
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

  programs.starship.settings.modules.directory.truncationLength = -1;

  system.stateVersion = "2026.12";
}
