# gates/nix/cpu-session-x64-a-node.nix — server half of the x86_64 cpusrv
# session gate (cpu manifest on a Fossil root, boot.service = "cpu").
{ ... }:
{
  system.arch = "x86_64";
  boot.loader.firmware = "bios";
  boot.kernelProfile = "q35";
  boot.service = "cpu";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 96;
  };
  boot.initrd.packages = [ "boot" ];

  networking = { sysname = "cpu-session-a"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  system.activationScripts.cpu-ladder = ''
    B=/bin
    if(~ $#meshdom 0) meshdom=mesh

    fn svc_waitpath {
      n=()
      while(! $B/htest -e $2 && $B/htest $#n -lt $1){
        n=($n x)
        $B/hsleep 1
      }
      $B/htest -e $2
    }

    fn svc_waitport {
      n=()
      svcportfound='''
      while($B/htest $#n -lt $1 && ~ $svcportfound '''){
        for(d in /net/tcp/[0-9]*){
          loc=`{$B/hcat $d/local >[2]/dev/null}
          if(~ $"loc *!^$2)
            svcportfound=$d
        }
        if(~ $svcportfound '''){
          n=($n x)
          $B/hsleep 1
        }
      }
    }

    etherstat=fail
    if(bind -a '#I' /net){
      if(bind -a '#l0' /net){
        if($B/htest -e /lib/netaddr.rc){
          . /lib/netaddr.rc
          if($B/ip/ipconfig -g $slirp_gwv4 ether /net/ether0 add $slirp_guestv4 $slirp_maskv4){
            etherstat=ok
          }
        }
      }
    }
    if(~ $etherstat ok) echo cpurc: ETHER-OK
    if not echo cpurc: FAIL ether

    factstat=fail
    if($B/hfactotum -s factotum){
      if(svc_waitpath 10 /mnt/factotum/ctl){
        factstat=ok
      }
    }
    if(~ $factstat ok) echo cpurc: FACTOTUM-OK
    if not echo cpurc: FAIL factotum

    cpustat=fail
    if(~ $factstat ok){
      $B/cpu serve 'addr=0.0.0.0:17010' 'dom='^$meshdom 'factotum_rpc=/mnt/factotum/rpc' &
      svc_waitport 10 17010
      if(! ~ $svcportfound ''') cpustat=ok
    }
    if(~ $cpustat ok) echo cpurc: CPUSRV-LISTEN
    if not echo cpurc: FAIL cpusrv-listen

    if(~ $cpustat ok) echo cpurc: DONE
    if not echo cpurc: FAIL sweep
  '';

  environment.systemPackages = [
    "coreutils" "echo" "cat" "nettools" "factotum" "cpusrv" "bind" "mount"
  ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
