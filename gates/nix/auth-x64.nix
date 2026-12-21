# gates/nix/auth-x64.nix — x86_64 mesh identity gate (DRAFT — mounted leg
# blocked by port/src/mesh.rs:1278 RootVfs; x86_64-linux venue).
{
  cluster = {
    link = "stream";
    relayTag = "smoke-r9-auth-x64";
    passMarkerRefused = "smoke-r9-auth-x64: ALL STAGES PASS — domctl CA + MeshCerts, factotum noise_ik keyring readback, B's MeshCert verified in-guest, B revoked by A's CRL and refused before the mount";
    domain = {
      enable = true;
      dom = "mesh";
      kid = 1;
      epoch = 1;
      nodes = [
        { name = "a"; serial = 1; role = "server"; }
        { name = "b"; serial = 2; role = "client"; emitCertHex = true; }
      ];
      feeds = {
        a = { ca = true; id = "a"; psk = true; revokeOnRefused = 2; };
        b = { ca = true; id = "b"; peers = [ "a" ]; psk = true; };
      };
    };
  };
  venue = {
    series = "smoke-r9-auth-x64";
    passMarker = "smoke-r9-auth-x64: ALL STAGES PASS — domctl CA + MeshCerts, factotum noise_ik keyring readback, B's MeshCert verified in-guest, sealed 9P2000.aead mount of A and remote ELF64 exec";
    stageTimeout = 600;
    matchMax = 524288;
    baseManifest = "chain";
    imageSizeMiB = 192;
    imageBudgetMiB = 64;
    require = [ "mesh: bulkpage pager selftest ok faults=1 drained=1" ];
    env = {
      R9_RAMFS = "/amd64/bin/ramfs";
      R9_FACTOTUM = "/amd64/bin/factotum";
      R9_IPCONFIG = "/amd64/bin/hipconfig";
      R9_MOUNT = "/mnt";
      R9_BIN = "/mnt/amd64/bin/rhello";
      R9_RINGTEST = "";
      R9_A_IP = "169.254.9.1";
      R9_READY = "@RUN_DIR@/ready";
      R9_MESH_DOM = "mesh";
      R9_DOMCTL = "/amd64/bin/domctl";
    };
  };
  nodes = [
    {
      name = "a";
      node = ./mesh-x64-node.nix;
      background = true;
      readyFile = "ready";
      readyTimeout = 600;
      venue = {
        netServer = true;
        netMac = "52:54:00:09:00:01";
        driver = ../mesh/l2-a.tail;
      };
    }
    {
      name = "b";
      node = ./mesh-x64-node.nix;
      background = false;
      venue = {
        netServer = false;
        netMac = "52:54:00:09:00:02";
        driver = ../mesh/l2-b.tail;
        env = {
          R9_CLIENT_ID = "B";
          R9_CLIENT_IP = "169.254.9.2";
          R9_CLIENT_PORT = "564";
          R9_CERT_HEX = "@RUN_DIR@/keys/b.cert.hex";
          R9_CERT_SERIAL = "2";
        };
      };
    }
  ];
}
