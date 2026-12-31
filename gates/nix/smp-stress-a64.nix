# gates/nix/smp-stress-a64.nix — the aarch64 two-CPU stress gate's
# configuration and venue (LB-4 Step 2).  The series keeps its capture
# directory `smp-stress-r9`; the retired script's boot stages are the
# prelude's plus the tail's whole-capture ordered marker checks, and the
# interactive stress sequence stays in gates/aarch64/smp-stress-a64.tail.
{
  node = ./smp-stress-a64-node.nix;
  venue = {
    series = "smp-stress-r9";
    baseManifest = "bootfs";
    boots = 1;
    passMarker = "R9-VM-PASS";
    machine = "virt,gic-version=3";
    stageTimeout = 1800; # TCG: the three-worker stress stage alone ran past 600 s
    driver = ../aarch64/smp-stress-a64.tail;
  };
}
