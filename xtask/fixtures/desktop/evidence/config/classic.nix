# Evidence venue seed generation: an enabled desktop with every customization
# left at its default, so the resolved style is plan9-classic.
{ ... }:
{
  networking = {
    sysname = "evdesk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop.enable = true;

  system.stateVersion = "2026.12";
}
