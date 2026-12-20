# gates/nix/smoke-a64-node.nix — the aarch64 composed smoke's node: the
# bootfs userland on a Fossil root with the launch-base termrc.  The
# deterministic command sweep the old driver typed at the prompt is
# boot.postBootCommands; the interactive DEL-safety, exit-sweep and
# restart legs stay in gates/aarch64/smoke-a64.tail.
{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";

  networking = { sysname = "smoke01"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };
  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 128;
  };
  boot.initrd.packages = [ "boot" ];
  boot.postBootCommands = [
    "/arm64/bin/stacksmoke"
    "echo '% echo r9shell7'"
    "echo r9shell7"
    "echo '% echo -n r9echo1^r9echo2; echo'"
    "echo -n r9echo1^r9echo2; echo"
    "echo '% ls /bin'"
    "ls /bin"
    "lsout=`{ls /bin}"
    "for(name in rc ls cat echo ps){"
    "\tfound=0"
    "\tfor(w in $lsout){"
    "\t\tif(~ $w $name */$name) found=1"
    "\t}"
    "\tif(! ~ $found 1){"
    "\t\techo SMOKE-FAIL ls-bin-$name"
    "\t\texit fail"
    "\t}"
    "}"
    "echo '% ls -l /bin/rc'"
    "ls -l /bin/rc"
    "echo '% clitest'"
    "if(! clitest){"
    "\techo SMOKE-FAIL clitest"
    "\texit fail"
    "}"
    "echo '% ps'"
    "ps"
    "psok=`{ps | hawk '/^glenda +[0-9]+/{n++; if($NF==\"rc\") r=1} END{ if(n>=3 && r) print \"ok\"}'}"
    "if(! ~ $\"psok ok){"
    "\techo SMOKE-FAIL ps"
    "\texit fail"
    "}"
    "echo '% cat /lib/namespace'"
    "cat /lib/namespace"
    "if(! grep -s 'bind -c #e /env' /lib/namespace){"
    "\techo SMOKE-FAIL lib-namespace"
    "\texit fail"
    "}"
    "echo '% cat /no/such'"
    "cat /no/such"
    "catstatus=$status"
    "echo '% echo $status'"
    "echo $catstatus"
    "echo '% x=`{cat ''#c/sysname''} && if(~ $#x 0) echo sysname-unset^-ok'"
    "x=`{cat '#c/sysname'} && if(~ $#x 0) echo sysname-unset^-ok"
    "echo '% echo r9sysname > ''#c/sysname'' && echo sysname-written^-ok'"
    "echo r9sysname > '#c/sysname' && echo sysname-written^-ok"
    "echo '% x=`{cat ''#c/sysname''} && echo sysname-read^-^$x'"
    "x=`{cat '#c/sysname'} && echo sysname-read^-^$x"
    "echo '% x=ok'"
    "x=ok"
    "echo '% /bin/rc -c ''echo rc-cflag-$x'''"
    "/bin/rc -c 'echo rc-cflag-$x'"
    "echo '% whatis sigexit'"
    "whatis sigexit"
    "echo '% whatis prompt'"
    "whatis prompt"
    "echo '% echo prompt-count $#prompt'"
    "echo prompt-count $#prompt"
  ];

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  environment.systemPackages = [
    "archivetools"
    "beacon"
    "bind"
    "boot"
    "cat"
    "coreutils"
    "devtools"
    "discover"
    "domctl"
    "echo"
    "enroll"
    "factotum"
    "init"
    "ls"
    "mount"
    "nettools"
    "paqfs"
    "ramfs"
    "rc"
    "wc"
  ];
  environment.variables.PATH = "/bin";
}
