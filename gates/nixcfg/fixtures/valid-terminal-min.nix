# Minimal standalone graphical terminal: only the required topology and
# desktop role, so every remaining option resolves through its default rule.
{ ... }:
{
  networking = {
    sysname = "term01";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop.enable = true;

  system.stateVersion = "2026.12";
}
