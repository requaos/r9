# Unknown starship preset -> E_STARSHIP_PRESET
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

  programs.starship.preset = "bogus";

  system.stateVersion = "2026.12";
}
