# Shared desktop settings for the symmetric Rio living-window ornaments QEMU
# gates (x86_64 and aarch64).  Four labeled startup windows cover all four
# by-label ornament themes, stationary and separated so exterior art is
# visible without crossing another client's interior.  The stats window is
# focused and hosts the guest lifecycle driver; the lower-right moss window
# is the supporting ledge for the stats pillars.
{ ... }:
{
  # The ornament gate exercises the desktop, not the nvram vault; the
  # desktop-x64 image has no /dev/sdC0/r9nvram partition and boot-activate
  # fails before the session without the ephemeral vault (as in
  # gates/nix/desktop-appearance-base-node.nix).
  boot.nvram.partition = "ram-ephemeral";

  services.desktop = {
    autoLaunch = [ ];

    ornaments = {
      enable = true;
      dwellDelayMs = 4000;
      growthTickMs = 125;
      defaultTheme = "by-label";
      pillarLedges = "windows";
      pillarFade = "smooth-alpha";
      vineSway = false;
    };

    startupWindows = [
      {
        command = "rc";
        x = 560;
        y = 470;
        width = 360;
        height = 220;
        label = "moss";
        workspace = 0;
      }
      {
        command = "rc";
        x = 48;
        y = 470;
        width = 360;
        height = 220;
        label = "proof";
        workspace = 0;
      }
      {
        command = "rc";
        x = 48;
        y = 72;
        width = 360;
        height = 200;
        label = "acme";
        workspace = 0;
      }
      {
        command = "/cfg/r9/ornament-gate.rc >'#c/cons' >[2=1]";
        x = 560;
        y = 72;
        width = 360;
        height = 180;
        label = "stats";
        workspace = 0;
      }
    ];
  };
}
