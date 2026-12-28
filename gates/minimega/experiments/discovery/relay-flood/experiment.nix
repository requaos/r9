{
  id = "disc.relay-flood";
  title = "Four-node discovery relay flood, hop limit, and duplicate suppression";
  kind = "experiment";
  status = "implemented-blocked";
  note = "M2.3 host/guest driver generates per-run certified mesh feeds with domctl, runs production beacon/discover on cpu01..cpu04 over multi-interface relay-4 VLANs through native cc, and asserts real wire hop-limit (3/2/1/0), zero-shim drop, duplicate suppression at cpu03, unique-nonce no-loop behavior, and authenticated initial registration; live acceptance runs are still pending the venue.";
}
