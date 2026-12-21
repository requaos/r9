# gates/nix/mesh-discovery-x64.nix — two-guest mesh discovery, lifecycle and
# roaming gate on x86_64 (DRAFT — blocked by port/src/mesh.rs:1278 RootVfs;
# x86_64-linux venue).
{
  cluster = {
    link = "stream";
    domain = {
      enable = true;
      dom = "mesh";
      kid = 1;
      epoch = 1;
      nodes = [
        { name = "a"; serial = 1; role = "server"; groups = "0x4"; signPub = true; }
        { name = "b"; serial = 2; role = "client"; groups = "0x4"; signPub = true; }
      ];
      feeds = {
        a = { ca = true; id = "a"; psk = true; };
        b = { ca = true; id = "b"; peers = [ "a" ]; peerSign = true; psk = true; };
      };
    };
  };
  venue = {
    series = "mesh-discovery-x64";
    passMarker = "== mesh-discovery-x64 PASS";
    stageTimeout = 600;
    matchMax = 1048576;
    baseManifest = "chain";
    imageSizeMiB = 192;
    imageBudgetMiB = 64;
    kernelParams = [ "meshscale=10" ];
    env = {
      R9_RAMFS = "/amd64/bin/ramfs";
      R9_FACTOTUM = "/amd64/bin/factotum";
      R9_IPCONFIG = "/amd64/bin/hipconfig";
      R9_A_IP = "169.254.9.1";
      R9_B_IP = "169.254.9.2";
      R9_ROAM_IP = "169.254.9.11";
      R9_A_READY = "@RUN_DIR@/a-ready";
      R9_PHASE_MOUNTED = "@RUN_DIR@/phase-mounted";
      R9_PHASE_STOP1 = "@RUN_DIR@/phase-stop1";
      R9_PHASE_RESTART1 = "@RUN_DIR@/phase-restart1";
      R9_PHASE_STOP2 = "@RUN_DIR@/phase-stop2";
      R9_PHASE_RESTART2 = "@RUN_DIR@/phase-restart2";
      R9_PHASE_ROAM = "@RUN_DIR@/phase-roam";
      R9_PHASE_STOP = "@RUN_DIR@/phase-stop";
    };
  };
  nodes = [
    {
      name = "a";
      node = ./mesh-x64-node.nix;
      background = true;
      readyFile = "a-ready";
      readyGrep = "mesh: announce ok";
      readyTimeout = 600;
      venue = {
        netServer = true;
        netMac = "52:54:00:09:00:01";
        driver = ../mesh/discovery-a.tail;
      };
    }
    {
      name = "b";
      node = ./mesh-x64-node.nix;
      background = false;
      venue = {
        netServer = false;
        netMac = "52:54:00:09:00:02";
        driver = ../mesh/discovery-b.tail;
      };
    }
  ];
}
