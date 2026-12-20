# gates/nix/std-suite-x64.nix — the std suite x86_64 gate's configuration
# and venue (LB-3 Task 6 measurement).  The image is built lazily by r9-vm
# from node; baseManifest selects xtask/manifests/amd64/suite.toml and the
# default imageBootstrap = false preinstalls gen-0001.
{
  node = ./std-suite-x64-node.nix;
  venue = {
    series = "std-suite-x64";
    baseManifest = "suite";
    boots = 1;
    passMarker = "R9-VM-PASS";
  };
}
