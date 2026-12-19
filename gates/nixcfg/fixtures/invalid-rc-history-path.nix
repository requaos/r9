# Unnormalized rc history path -> E_RC_PATH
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

  programs.rc.history.path = "/usr/../glenda/hist";

  system.stateVersion = "2026.12";
}
