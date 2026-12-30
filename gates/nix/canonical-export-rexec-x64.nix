# gates/nix/canonical-export-rexec-x64.nix — the canonical export/rexec
# two-guest fixture on Fossil roots.  Each guest boots the cpu manifest's tree
# from its own root disk through the launch base (r9-vm); the ISO form of this
# gate put the same tree in a boot module, which at 234 MB overran the
# kernel's 64 MiB stash and panicked on every boot.  The fixture material and
# the two guest rc scripts are staged per run through extraFiles (the programs
# they type are the tree's own): nix/gates/canonical-export-rexec-x64.sh
# writes the list (fresh profiles and keys every run) and hands this file to
# r9-vm.
#
# Node A exports; node B mounts it, rexeces through it and checks the
# revocations, asking A for its phases through files under the run directory
# (request-<phase>--<n> / done-<phase>--<n> in R9_PHASE_DIR), as the ISO
# gate's drivers did.
let
  env = name: builtins.getEnv name;
  tcg = env "R9_ACCEL" == "tcg";
in
{
  cluster.link = "stream";
  venue = {
    series = "canonical-export-rexec-x64";
    passMarker = "CANONICAL-EXPORT-REXEC-PASS";
    stageTimeout = if tcg then 1200 else 300;
    matchMax = 1048576;
    baseManifest = "cpu";
    imageSizeMiB = 512;
    imageBudgetMiB = 128;
    memory = "1024M";
    extraFiles = builtins.mapAttrs (_: source: /. + source)
      (import (builtins.toPath (env "R9_CANONICAL_FILES")));
    env = {
      R9_A_READY = "@RUN_DIR@/a-ready";
      R9_PHASE_DIR = "@RUN_DIR@/phase";
      # A phase B asks for can be long under TCG; the ISO drivers allowed 1200 s.
      R9_FILE_WAIT_TIMEOUT = "1200";
    };
  };
  nodes = [
    {
      name = "a";
      node = ./canonical-export-rexec-x64-node.nix;
      background = true;
      readyFile = "a-ready";
      readyGrep = "ce-a: SETUP-OK";
      readyTimeout = if tcg then 1200 else 300;
      venue = {
        netServer = true;
        netMac = "52:54:00:09:00:01";
        driver = ../mesh/canonical-export-rexec-a.tail;
      };
    }
    {
      name = "b";
      node = ./canonical-export-rexec-x64-node.nix;
      background = false;
      venue = {
        netServer = false;
        netMac = "52:54:00:09:00:02";
        driver = ../mesh/canonical-export-rexec-b.tail;
      };
    }
  ];
}
