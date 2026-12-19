# Desktop with starship auto-wires nerd fonts alongside r9-fonts.
{ ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop.enable = true;
  programs.starship.enable = true;

  system.stateVersion = "2026.12";
}
