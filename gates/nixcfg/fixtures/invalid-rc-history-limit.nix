# rc history.maxEntries below range -> E_RC_HISTORY_LIMIT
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

  programs.rc.history.maxEntries = 99;

  system.stateVersion = "2026.12";
}
