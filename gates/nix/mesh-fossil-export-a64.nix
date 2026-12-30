# Certified export of a real Fossil DEV_MNT root, with authenticated probes.
let
  env = name: builtins.getEnv name;
in
{
  cluster.link = "stream";
  venue = {
    series = "mesh-fossil-export-a64";
    passMarker = "FOSSIL-EXPORT-PASS";
    stageTimeout = if env "R9_ACCEL" == "tcg" then 300 else 60;
    matchMax = 1048576;
    baseManifest = "bootfs";
    imageSizeMiB = 384;
    imageBudgetMiB = 64;
    machine = "virt,gic-version=3";
    kernelParams = [ "meshscale=10" ];
    require = [ "fossil..." ];
    extraFiles = builtins.mapAttrs (_: source: /. + source)
      (import (builtins.toPath (env "R9_FOSSIL_EXPORT_FILES")));
    env = {
      R9_RAMFS = "/arm64/bin/ramfs";
      R9_FACTOTUM = "/arm64/bin/factotum";
      R9_IPCONFIG = "/arm64/bin/hipconfig";
      R9_A_IP = "169.254.9.1";
      R9_B_IP = "169.254.9.2";
      R9_A_NODE = env "R9_A_NODE";
      R9_A_POLICY_KEY = env "R9_A_POLICY_KEY";
      R9_A_POLICY_HEX = env "R9_A_POLICY_HEX";
      R9_A_POLICY2_HEX = env "R9_A_POLICY2_HEX";
      R9_A_USERS_HEX = env "R9_A_USERS_HEX";
      R9_A_USERS_SIG_HEX = env "R9_A_USERS_SIG_HEX";
      R9_A_READY = "@RUN_DIR@/a-ready";
      R9_B_FIRST = "@RUN_DIR@/b-first";
      R9_A_REQUOTED = "@RUN_DIR@/a-requoted";
    };
  };
  nodes = [
    {
      name = "a";
      node = ./mesh-fossil-export-a64-node.nix;
      background = true;
      readyFile = "a-ready";
      readyGrep = "mesh: announce ok";
      readyTimeout = if env "R9_ACCEL" == "tcg" then 300 else 60;
      venue = {
        netServer = true;
        netMac = "52:54:00:09:20:01";
        driver = ../mesh/fossil-export-a.tail;
      };
    }
    {
      name = "b";
      node = ./mesh-fossil-export-a64-node.nix;
      background = false;
      venue = {
        netServer = false;
        netMac = "52:54:00:09:20:02";
        driver = ../mesh/fossil-export-b.tail;
      };
    }
  ];
}
