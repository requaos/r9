# Invalid envVar entry field type -> E_STARSHIP_MODULE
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

  programs.starship.settings.envVar.R9_TEST = {
    variable = "R9_TEST";
    disabled = "yes";
  };

  system.stateVersion = "2026.12";
}
