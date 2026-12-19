# extraToml control byte -> E_STARSHIP_TOML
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

  programs.starship.extraToml = "ab";

  system.stateVersion = "2026.12";
}
