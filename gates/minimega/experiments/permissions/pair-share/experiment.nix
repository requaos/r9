{
  id = "perm.pair-share";
  title = "Pair sharing permissions with explicit no-leak oracle";
  kind = "experiment";
  status = "implemented-pending-live-gate";
  note = "Host driver seeds a per-run canonical Fossil image, compiles and signs the lab RBAC policy on fossil01 via domctl, starts authenticated 9P2000.aead fossilsrv over native cc background, waits for an authenticated sealed readiness session, runs persona BLAKE3 readhash digest probes over 9pcon, and reaps only the recorded server PID. Endpoint/domain/aname/expected-node/peer fields come from the rendered plan pairShare contract (or an explicit matching endpoint override); no plain 9P2000 listener or shared root image is used.";
}
