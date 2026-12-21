# gates/nix/mesh-two-vm-x64.nix — unprivileged two-guest mesh gate on x86_64
# (DRAFT — blocked by port/src/mesh.rs:1278 RootVfs; x86_64-linux venue).
{
  cluster = {
    link = "slirp-hostfwd";
  };
  venue = {
    series = "mesh-two-vm-x64";
    passMarker = "two-vm: PASS — exportfs accepted, sealed mount, remote ELF64 executed";
    stageTimeout = 600;
    baseManifest = "chain";
    imageSizeMiB = 192;
    imageBudgetMiB = 64;
    require = [ "mesh: bulkpage pager selftest ok faults=1 drained=1" ];
    env = {
      R9_IPCONFIG = "/amd64/bin/hipconfig";
      R9_MOUNT = "/mnt";
      R9_BIN = "/mnt/amd64/bin/rhello";
      R9_READY = "@RUN_DIR@/ready";
    };
  };
  nodes = [
    {
      name = "a";
      node = ./mesh-x64-node.nix;
      background = true;
      readyFile = "ready";
      readyTimeout = 600;
      venue = {
        netHostfwd = "tcp:127.0.0.1:@MESH_PORT@-:564";
        driver = ../mesh/two-vm-slirp-a.tail;
      };
    }
    {
      name = "b";
      node = ./mesh-x64-node.nix;
      background = false;
      venue = {
        driver = ../mesh/two-vm-slirp-b.tail;
      };
    }
  ];
}
