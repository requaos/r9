# gates/nix/mesh-two-vm-a64.nix — unprivileged two-guest mesh gate on aarch64
# (slirp + ephemeral hostfwd: Node A exports 564, Node B mounts and execs rhello).
{
  cluster = {
    link = "slirp-hostfwd";
  };
  venue = {
    series = "mesh-two-vm-a64";
    passMarker = "two-vm: PASS — exportfs accepted, sealed mount, remote ELF64 executed";
    stageTimeout = 300;
    baseManifest = "bootfs";
    imageSizeMiB = 320;
    imageBudgetMiB = 64;
    machine = "virt,gic-version=3";
    require = [ "mesh: bulkpage pager selftest ok faults=1 drained=1" ];
    env = {
      R9_IPCONFIG = "/arm64/bin/hipconfig";
      R9_MOUNT = "/mnt";
      R9_BIN = "/mnt/arm64/bin/rhello";
      R9_READY = "@RUN_DIR@/ready";
    };
  };
  nodes = [
    {
      name = "a";
      node = ./mesh-a64-node.nix;
      background = true;
      readyFile = "ready";
      readyTimeout = 300;
      venue = {
        netHostfwd = "tcp:127.0.0.1:@MESH_PORT@-:564";
        driver = ../mesh/two-vm-slirp-a.tail;
      };
    }
    {
      name = "b";
      node = ./mesh-a64-node.nix;
      background = false;
      venue = {
        driver = ../mesh/two-vm-slirp-b.tail;
      };
    }
  ];
}
