{
  id = "disc.relay-flood";
  title = "Four-node discovery relay flood, hop limit, and duplicate suppression";
  kind = "experiment";
  status = "implemented-blocked";
  note = "M2.3 host/guest driver stages minimega.guest-api.v1 probes over native cc on cpu01..cpu04 and fails closed with named missing-required-leg/probe-unimplemented details: production discover relay preserves the wire hop_limit (no wire hop decrement or route shim) and has no observable duplicate drop at cpu03.";
}
