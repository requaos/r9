# gates/nix/mesh-three-vm-vde-a64.nix — 3-host chain mesh gate over vde_switch
# on aarch64 (DRAFT — blocked by port/src/mesh.rs:1278 RootVfs).
{
  cluster = {
    link = "vde";
    domain = {
      enable = true;
      dom = "mesh";
      kid = 1;
      epoch = 1;
      nodes = [
        { name = "a"; serial = 1; role = "server"; }
        { name = "b"; serial = 2; role = "client"; }
        { name = "c"; serial = 3; role = "client"; }
      ];
      feeds = {
        a = { ca = true; id = "a"; psk = true; };
        b = { ca = true; id = "b"; serverId = true; peers = [ "a" ]; psk = true; };
        c = { ca = true; id = "c"; peers = [ "b" ]; psk = false; };
      };
    };
  };
  venue = {
    series = "mesh-three-vm-vde-a64";
    passMarker = "== mesh-three-vm-vde-a64 PASS (vde)";
    stageTimeout = 300;
    matchMax = 524288;
    baseManifest = "bootfs";
    imageSizeMiB = 320;
    imageBudgetMiB = 64;
    machine = "virt,gic-version=3";
    require = [ "mesh: bulkpage pager selftest ok faults=1 drained=1" ];
    env = {
      R9_RAMFS = "/arm64/bin/ramfs";
      R9_FACTOTUM = "/arm64/bin/factotum";
      R9_IPCONFIG = "/arm64/bin/hipconfig";
      R9_MOUNT = "/tmp";
      R9_BIN = "/tmp/arm64/bin/rhello";
      R9_RINGTEST = "/arm64/bin/ringtest";
      R9_READY = "@RUN_DIR@/ready";
      R9_B_READY = "@RUN_DIR@/b-ready";
      R9_MESH_EXPECT = "mounted";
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
        netMac = "52:54:00:09:00:01";
        driver = ../mesh/l2-a.tail;
        env = { R9_A_IP = "169.254.9.1"; };
      };
    }
    {
      name = "b";
      node = ./mesh-a64-node.nix;
      background = true;
      readyFile = "b-ready";
      readyTimeout = 300;
      venue = {
        netMac = "52:54:00:09:00:02";
        kernelParams = [ "debug=proc" ];
        driver = ../mesh/l2-b.tail;
        env = {
          R9_CLIENT_ID = "B";
          R9_CLIENT_IP = "169.254.9.2";
          R9_CLIENT_FEED = "@RUN_DIR@/keys/b.feed";
          R9_CLIENT_PORT = "564";
          R9_A_IP = "169.254.9.1";
          R9_CHAIN_EXPORT = "1";
          R9_CHAIN_PORT = "565";
        };
      };
    }
    {
      name = "c";
      node = ./mesh-a64-node.nix;
      background = false;
      venue = {
        netMac = "52:54:00:09:00:03";
        kernelParams = [ "debug=proc" ];
        driver = ../mesh/l2-b.tail;
        env = {
          R9_CLIENT_ID = "C";
          R9_CLIENT_IP = "169.254.9.3";
          R9_CLIENT_FEED = "@RUN_DIR@/keys/c.feed";
          R9_CLIENT_PORT = "565";
          R9_A_IP = "169.254.9.2";
          R9_A_NODE_FILE = "@RUN_DIR@/keys/b.node";
        };
      };
    }
  ];
}
