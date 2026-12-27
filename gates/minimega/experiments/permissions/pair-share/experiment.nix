{
  id = "perm.pair-share";
  title = "Pair sharing permissions with explicit no-leak oracle";
  kind = "experiment";
  status = "implemented-pending-live-gate";
  note = "Host driver validates frozen fixtures, prepares the canonical signed policy on fossil01 via domctl, and runs persona probes over native cc; live assertions fail closed by name until node images include the required 9P client, /net device bind, and mesh identity enrollment.";
}
