# gates/nix/std-a64.nix — the aarch64 std gate's configuration and venue
# (LB-4 Step 2).  The series keeps its capture directory `std-r9-a64`; the
# bootfs base tree carries the std examples under /arm64/bin, and the
# driver's interactive venue setup and programs run in
# gates/aarch64/std-a64.tail.
{
  node = ./std-a64-node.nix;
  venue = {
    series = "std-r9-a64";
    baseManifest = "bootfs";
    boots = 1;
    passMarker = "R9-VM-PASS";
    machine = "virt,gic-version=3";
    stageTimeout = 900;
    driver = ../aarch64/std-a64.tail;
  };
}
