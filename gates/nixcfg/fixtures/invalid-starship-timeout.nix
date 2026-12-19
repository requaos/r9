# starship commandTimeoutMs below range -> E_STARSHIP_TIMEOUT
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

  programs.starship.settings.commandTimeoutMs = 49;

  system.stateVersion = "2026.12";
}
