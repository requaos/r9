# Unknown starship mode -> E_STARSHIP_MODE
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

  programs.starship.mode = "interactive";

  system.stateVersion = "2026.12";
}
