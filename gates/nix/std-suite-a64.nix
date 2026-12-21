# gates/nix/std-suite-a64.nix — the aarch64 std suite gate's configuration
# and venue (LB-4 Step 2).  The series keeps its capture directory
# `std-suite-a64`; baseManifest selects xtask/manifests/arm64/suite.toml
# (bootfs's entries plus upstream's tests under /t).  The suite driver's
# interactive loop stays in gates/aarch64/std-suite-a64.tail; the host
# suite-args/suite-check commands run from the tail through the flake's
# toolchain (nix develop), since the launcher carries nix but no cargo.
{
  node = ./std-suite-a64-node.nix;
  venue = {
    series = "std-suite-a64";
    baseManifest = "suite";
    boots = 1;
    passMarker = "R9-VM-PASS";
    machine = "virt,gic-version=3";
    stageTimeout = 600;
    driver = ../aarch64/std-suite-a64.tail;
  };
}
