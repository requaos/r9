# Relative starship configPath -> E_STARSHIP_PATH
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

  programs.starship.configPath = "lib/starship.toml";

  system.stateVersion = "2026.12";
}
