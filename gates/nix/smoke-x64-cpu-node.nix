# gates/nix/smoke-x64-cpu-node.nix — the x86_64 smoke gate's CPU leg's node
# (LB-4 Step 1).  The cpu manifest's tree (baseManifest = "cpu") on a
# Fossil root, cpu service: init boots -c through /rc/bin/r9-bootstrap
# (the launch base's cpu path), whose cpurc starts factotum and runs the
# activation — the retired root-tree cpurc's ladder, reproduced as one
# activation script whose marker prints only after its leg's own check
# passed (the launch base replaces that cpurc; wave-4 hard rule 1).
#
# The ladder (emission order, each leg gated on its predecessor):
#   ether     bind #I + #l0, then ipconfig the slirp NIC from the netaddr
#             seam (/lib/netaddr.rc — never a literal here), as the retired
#             fixture did
#   factotum  hfactotum -s factotum (the retired ladder's own leg, and the
#             only form this tree carries: the cpu manifest stages the
#             binary as /amd64/bin/hfactotum, so cpurc's own pre-activation
#             `/bin/factotum' cannot resolve before boot-activate binds the
#             generation); the marker waits for /mnt/factotum/ctl
#   cpusrv    /bin/cpu serve on tcp 17010 for $meshdom (default mesh), the
#             noise_ik responder; the leg passes once the announce shows in
#             /net/tcp/*/local
# Markers: cpurc: ETHER-OK, cpurc: FACTOTUM-OK, cpurc: CPUSRV-LISTEN,
# cpurc: DONE; a failed leg prints `cpurc: FAIL <leg>'.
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

  networking = { sysname = "smoke-cpu"; domain = "glenda.r9"; };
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

    # The certified cpu server's factotum: the domain's server profile and
    # keyblob staged at /mesh by r9-vm's single-guest domain provisioning.
    factstat=fail
    if($B/hfactotum -P /mesh/profiles/server.conf -m /mnt < /mesh/keys/server.keyblob){
      if(svc_waitpath 10 /mnt/factotum/rpc){
        factstat=ok
      }
    }
    if(~ $factstat ok) echo cpurc: FACTOTUM-OK
    if not echo cpurc: FAIL factotum

    # The certified cpu server: its arguments come from the provisioned /mesh
    # fixtures and it runs as the domain's service account, never the
    # hostowner -- `cpu seat` mints the capability and switches the child.
    cpustat=fail
    if(~ $factstat ok){
      . /mesh/server.rc
      sw=`{cat /mesh/witness.hex}
      sd=`{cat /mesh/node_digest.hex}
      $B/cpu seat $suser $B/cpu serve 'addr=0.0.0.0:17010' 'dom='^$sdom 'service=cpu' 'user='^$suser 'uid='^$suid 'profile='^$sprofile 'rpc=/mnt/factotum/rpc' 'publication=/mesh/publication/server' 'receipt=/mesh/receipt' 'witness='^$sw 'node_digest='^$sd 'epoch_floor=1' &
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
