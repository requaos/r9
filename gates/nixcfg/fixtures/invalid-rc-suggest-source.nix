# Duplicate rc autosuggest source -> E_RC_SUGGEST_SOURCE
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

  programs.rc.autosuggest.sources = [ "history" "history" ];

  system.stateVersion = "2026.12";
}
