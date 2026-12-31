# gates/nix/smoke-x64-cpu.nix — the x86_64 smoke gate's CPU leg: the cpu
# manifest's tree on a Fossil root, cpu service (LB-4 Step 1).  bootstrap =
# true puts the launch base's cpu path in the boot string
# (init=/rc/bin/r9-bootstrap -c): the bootstrap execs init -c, whose cpurc
# runs the ladder as the node's activation script.  The retired leg's D-04
# hostfwd pair rides venue.qemuArgs (a second netdev; the venue's own n0
# stays the plain user stack), observed host-side by the tail.
{
  node = ./smoke-x64-cpu-node.nix;
  venue = {
    series = "smoke-r9-x64-cpu";
    passMarker = "SMOKE-R9-X64-CPU-PASS";
    boots = 1;
    stageTimeout = 600;
    bootstrap = true;
    imageBootstrap = false;
    baseManifest = "cpu";
    imageSizeMiB = 320;
    imageBudgetMiB = 128;
    memory = "1024M";
    network = "user";
    # The cpu node's canonical mesh domain: r9-vm mints it per run (meshsetup
    # create for the service account ada, a client invite, driver-fixtures.sh
    # stage) and stages the protected-profile/publication fixtures into the
    # node's root at /mesh; the activation's cpusrv leg reads /mesh and seats
    # the certified server as ada (never the hostowner).
    domain = {
      enable = true;
      dom = "mesh";
      user = "ada";
      uid = 1001;
      groups = "cpu_access,compute,import";
      clients = [
        { role = "b"; name = "glenda"; user = "glenda"; uid = 1002; groups = "cpu_access,compute,import"; }
      ];
    };
    qemuArgs = [
      "-netdev" "user,id=n1,hostfwd=tcp:127.0.0.1:17010-:17010"
      "-device" "virtio-net-pci-non-transitional,netdev=n1"
    ];
    driver = ../x86_64/smoke-x64-cpu.tail;
  };
}
