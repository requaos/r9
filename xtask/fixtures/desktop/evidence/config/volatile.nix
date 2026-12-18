# Evidence venue fallback case: wallpaper and Plan 9 face live under the
# writable /cfg/r9/assets tree so `r9ev rmasset` can remove them and prove the
# solid-colour and builtin-font fallbacks.  Never use mutable paths otherwise.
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

  services.desktop = {
    enable = true;
    background = { image = "/cfg/r9/assets/test-volatile.png"; fit = "contain"; color = "#553344"; };
    theme.preset = "dark";
    shell.font = { source = "plan9"; family = "mono"; path = "/cfg/r9/assets/font/r9test.font"; size = 18; };
  };

  system.stateVersion = "2026.12";
}
