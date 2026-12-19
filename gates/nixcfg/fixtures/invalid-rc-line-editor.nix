# Unknown rc lineEditor -> E_RC_LINE_EDITOR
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

  programs.rc.lineEditor = "vi";

  system.stateVersion = "2026.12";
}
