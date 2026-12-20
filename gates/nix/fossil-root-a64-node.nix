{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";

  networking = { sysname = "stor13"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };
  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    indexDevice = "#S/sdF1/data";
    budgetMiB = 36;
  };
  boot.debug.flags = [ "proc" ];
  boot.initrd.packages = [ "boot" ];

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  environment.systemPackages = [ "coreutils" "echo" "cat" ];
  environment.variables.PATH = "/bin";

  system.activationScripts.stor13 = "/arm64/bin/stacksmoke\nif(! /bin/test -e /usr/glenda/stor13.txt){\necho '% echo fossil-persist-ok > /usr/glenda/stor13.txt'\necho fossil-persist-ok > /usr/glenda/stor13.txt\necho '% cat /usr/glenda/stor13.txt'\ncat /usr/glenda/stor13.txt\necho '% echo stats > /usr/glenda/stor13-stats.txt'\necho stats > /usr/glenda/stor13-stats.txt\necho '% dd -if /usr/glenda/stor13-stats.txt -of /adm/ctl -trunc 0 -quiet 1'\ndd -if /usr/glenda/stor13-stats.txt -of /adm/ctl -trunc 0 -quiet 1\necho '% grep ''index=disk'' /adm/ctl'\ngrep 'index=disk' /adm/ctl\necho '% echo stor13-burst-01 alpha bravo charlie > /usr/glenda/burst-01.txt'\necho stor13-burst-01 alpha bravo charlie > /usr/glenda/burst-01.txt\necho '% echo stor13-burst-02 delta echo foxtrot > /usr/glenda/burst-02.txt'\necho stor13-burst-02 delta echo foxtrot > /usr/glenda/burst-02.txt\necho '% echo stor13-burst-03 golf hotel india > /usr/glenda/burst-03.txt'\necho stor13-burst-03 golf hotel india > /usr/glenda/burst-03.txt\necho '% echo stor13-burst-04 juliet kilo lima > /usr/glenda/burst-04.txt'\necho stor13-burst-04 juliet kilo lima > /usr/glenda/burst-04.txt\necho '% echo stor13-burst-05 mike november oscar > /usr/glenda/burst-05.txt'\necho stor13-burst-05 mike november oscar > /usr/glenda/burst-05.txt\necho '% echo stor13-burst-06 papa quebec romeo > /usr/glenda/burst-06.txt'\necho stor13-burst-06 papa quebec romeo > /usr/glenda/burst-06.txt\necho '% hsha1sum /usr/glenda/burst-01.txt /usr/glenda/burst-02.txt /usr/glenda/burst-03.txt /usr/glenda/burst-04.txt /usr/glenda/burst-05.txt /usr/glenda/burst-06.txt'\nhsha1sum /usr/glenda/burst-01.txt /usr/glenda/burst-02.txt /usr/glenda/burst-03.txt /usr/glenda/burst-04.txt /usr/glenda/burst-05.txt /usr/glenda/burst-06.txt\necho '% echo snap > /usr/glenda/stor13-ctl.txt'\necho snap > /usr/glenda/stor13-ctl.txt\necho '% dd -if /usr/glenda/stor13-ctl.txt -of /adm/ctl -trunc 0 -quiet 1'\ndd -if /usr/glenda/stor13-ctl.txt -of /adm/ctl -trunc 0 -quiet 1\necho '% echo stor13-tail-01 sierra tango uniform > /usr/glenda/tail-01.txt'\necho stor13-tail-01 sierra tango uniform > /usr/glenda/tail-01.txt\necho '% echo stor13-tail-02 victor whiskey xray > /usr/glenda/tail-02.txt'\necho stor13-tail-02 victor whiskey xray > /usr/glenda/tail-02.txt\necho '% echo BOOT1-OK'\necho BOOT1-OK\n}\nif not {\necho '% dd -if /usr/glenda/stor13-stats.txt -of /adm/ctl -trunc 0 -quiet 1'\ndd -if /usr/glenda/stor13-stats.txt -of /adm/ctl -trunc 0 -quiet 1\necho '% grep ''index=disk'' /adm/ctl'\ngrep 'index=disk' /adm/ctl\necho '% hsha1sum /usr/glenda/burst-01.txt /usr/glenda/burst-02.txt /usr/glenda/burst-03.txt /usr/glenda/burst-04.txt /usr/glenda/burst-05.txt /usr/glenda/burst-06.txt'\nhsha1sum /usr/glenda/burst-01.txt /usr/glenda/burst-02.txt /usr/glenda/burst-03.txt /usr/glenda/burst-04.txt /usr/glenda/burst-05.txt /usr/glenda/burst-06.txt\necho '% hsha1sum /usr/glenda/tail-01.txt /usr/glenda/tail-02.txt'\nhsha1sum /usr/glenda/tail-01.txt /usr/glenda/tail-02.txt\necho '% cat /usr/glenda/burst-01.txt'\ncat /usr/glenda/burst-01.txt\necho '% cat /usr/glenda/tail-02.txt'\ncat /usr/glenda/tail-02.txt\necho '% cat /usr/glenda/stor13.txt'\ncat /usr/glenda/stor13.txt\necho '% echo boot2-write-ok > /usr/glenda/stor13-b2.txt'\necho boot2-write-ok > /usr/glenda/stor13-b2.txt\necho '% cat /usr/glenda/stor13-b2.txt'\ncat /usr/glenda/stor13-b2.txt\n}\n";
}
