# Malformed rc syntax color -> E_RC_COLOR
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

  programs.rc.syntaxHighlight.colors.keyword = "#12345";

  system.stateVersion = "2026.12";
}
