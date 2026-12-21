# gates/nix/mesh-two-vm-stream-rekey-a64.nix — live in-band re-key gate on
# aarch64 over QEMU stream L2 (DRAFT — blocked by port/src/mesh.rs:1278 RootVfs).
{
  cluster = {
    link = "stream";
    domain = {
      enable = true;
      dom = "mesh";
      kid = 1;
      epoch = 1;
      nodes = [
        { name = "a"; serial = 1; role = "server"; }
        { name = "b"; serial = 2; role = "client"; }
      ];
      feeds = {
        a = { ca = true; id = "a"; psk = true; };
        b = { ca = true; id = "b"; serverId = true; peers = [ "a" ]; psk = true; };
      };
    };
    postChecks = [
      {
        file = "node-a.log";
        grep = "mesh: rekey server generation=";
        message = "Node A never reported the server re-key generation";
      }
    ];
  };
  venue = {
    series = "mesh-two-vm-stream-rekey-a64";
    passMarker = "== mesh-two-vm-stream-rekey-a64 PASS (stream)";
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
      R9_MOUNT = "/mnt";
      R9_BIN = "/mnt/arm64/bin/rhello";
      R9_RINGTEST = "/arm64/bin/ringtest";
      R9_A_IP = "169.254.9.1";
      R9_READY = "@RUN_DIR@/ready";
      R9_MESH_EXPECT = "mounted";
      R9_MESH_REKEY_AFTER = "8";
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
        netServer = true;
        netMac = "52:54:00:09:00:01";
        driver = ../mesh/l2-a.tail;
      };
    }
    {
      name = "b";
      node = ./mesh-a64-node.nix;
      background = false;
      venue = {
        netServer = false;
        netMac = "52:54:00:09:00:02";
        kernelParams = [ "mesh_rekey_after=8" "debug=proc" ];
        driver = ../mesh/l2-b.tail;
        env = {
          R9_CLIENT_ID = "B";
          R9_CLIENT_IP = "169.254.9.2";
          R9_CLIENT_PORT = "564";
        };
      };
    }
  ];
}
