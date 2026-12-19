# Relative rc completions directory -> E_RC_PATH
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

  programs.rc.completions.dirs = [ "relative/dir" ];

  system.stateVersion = "2026.12";
}
