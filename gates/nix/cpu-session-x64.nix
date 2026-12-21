# gates/nix/cpu-session-x64.nix — x86_64 cpusrv noise_ik remote session gate
# (DRAFT — unblocked by RootVfs; requires x86_64-linux venue for iso-builder).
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
        { name = "b"; serial = 2; role = "client"; uid = 1001; }
      ];
      feeds = {
        a = { ca = true; id = "a"; psk = true; };
        b = { ca = true; id = "b"; peers = [ "a" ]; psk = true; };
      };
    };
    postChecks = [
      {
        file = "node-a.log";
        grep = "cpusrv: authenticated uid=1001 serial=2 ";
        message = "cpusrv never logged B's authenticated identity (uid=1001 serial=2)";
      }
    ];
  };
  venue = {
    series = "cpu-session-x64";
    passMarker = "cpu-session-x64: ALL STAGES PASS — cpurc's cpusrv on 17010, mesh identities via factotum, B's cpu -h session authenticated (uid=1001 serial=2) and the remote command's output returned";
    stageTimeout = 600;
    matchMax = 524288;
    baseManifest = "cpu";
    imageSizeMiB = 320;
    imageBudgetMiB = 128;
    env = {
      R9_RAMFS = "/amd64/bin/ramfs";
      R9_FACTOTUM = "/amd64/bin/hfactotum";
      R9_IPCONFIG = "/amd64/bin/ip/ipconfig";
      R9_READY = "@RUN_DIR@/ready";
    };
  };
  nodes = [
    {
      name = "a";
      node = ./cpu-session-x64-a-node.nix;
      background = true;
      readyFile = "ready";
      readyTimeout = 900;
      venue = {
        netServer = true;
        netMac = "52:54:00:09:00:01";
        driver = ../mesh/cpu-session-a.tail;
      };
    }
    {
      name = "b";
      node = ./cpu-session-x64-b-node.nix;
      background = false;
      venue = {
        netServer = false;
        netMac = "52:54:00:09:00:02";
        driver = ../mesh/cpu-session-b.tail;
        env = {
          R9_B_IP = "10.0.2.16";
          R9_CPU_CMD = "/amd64/bin/cpu -h 10.0.2.15 -c 'echo CPU-SESSION-'^ok";
        };
      };
    }
  ];
}
