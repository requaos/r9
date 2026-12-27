# gates/minimega/topologies/mesh-13.nix — canonical 13-node superset topology.
#
# Data only (imported by gates/minimega/mm/eval.nix; no side effects).
# Every node joins the mesh VLAN 120 so any required node subset is connected;
# storage nodes additionally share VLAN 110 and terminals VLAN 130.
# Personas:
#   larry cpu01, curly cpu02, moe cpu03, bob cpu04, eve cpu05,
#   alice cpu06 (partner.r9), dan/glenda da01,
#   storage fossil01 + venti01..03, terminals term01/term02.
{
  name = "mesh-13";
  description = "Canonical 13-node superset; launch only requiredNodes.";
  domain = "lab.r9";

  canonicalNodes = [
    "da01"
    "fossil01"
    "venti01"
    "venti02"
    "venti03"
    "cpu01"
    "cpu02"
    "cpu03"
    "cpu04"
    "cpu05"
    "cpu06"
    "term01"
    "term02"
  ];

  vlans = {
    storage = 110;
    mesh = 120;
    display = 130;
  };

  networks = {
    storage = { vlanId = 110; role = "storage"; };
    mesh = { vlanId = 120; role = "mesh"; };
    display = { vlanId = 130; role = "display"; };
  };

  roles = {
    da01 = "da";
    fossil01 = "fossil";
    venti01 = "venti";
    venti02 = "venti";
    venti03 = "venti";
    cpu01 = "cpu";
    cpu02 = "cpu";
    cpu03 = "cpu";
    cpu04 = "cpu";
    cpu05 = "cpu";
    cpu06 = "cpu";
    term01 = "term";
    term02 = "term";
  };

  personas = {
    larry = { node = "cpu01"; domain = "lab.r9"; };
    curly = { node = "cpu02"; domain = "lab.r9"; };
    moe = { node = "cpu03"; domain = "lab.r9"; };
    bob = { node = "cpu04"; domain = "lab.r9"; };
    eve = { node = "cpu05"; domain = "lab.r9"; };
    alice = { node = "cpu06"; domain = "partner.r9"; };
    dan = { node = "da01"; domain = "lab.r9"; };
    glenda = { node = "da01"; domain = "lab.r9"; };
  };

  nodes = {
    da01 = {
      role = "da";
      imageRole = "minimega-da";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "mesh" ];
      personas = [ "dan" "glenda" ];
    };
    fossil01 = {
      role = "fossil";
      imageRole = "minimega-fossil";
      vcpus = 4;
      memoryMiB = 2048;
      networks = [ "storage" "mesh" ];
      personas = [ ];
    };
    venti01 = {
      role = "venti";
      imageRole = "minimega-venti";
      vcpus = 2;
      memoryMiB = 2048;
      networks = [ "storage" "mesh" ];
      personas = [ ];
    };
    venti02 = {
      role = "venti";
      imageRole = "minimega-venti";
      vcpus = 2;
      memoryMiB = 2048;
      networks = [ "storage" "mesh" ];
      personas = [ ];
    };
    venti03 = {
      role = "venti";
      imageRole = "minimega-venti";
      vcpus = 2;
      memoryMiB = 2048;
      networks = [ "storage" "mesh" ];
      personas = [ ];
    };
    cpu01 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "mesh" ];
      personas = [ "larry" ];
    };
    cpu02 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "mesh" ];
      personas = [ "curly" ];
    };
    cpu03 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "mesh" ];
      personas = [ "moe" ];
    };
    cpu04 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "mesh" ];
      personas = [ "bob" ];
    };
    cpu05 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "mesh" ];
      personas = [ "eve" ];
    };
    cpu06 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "mesh" ];
      personas = [ "alice" ];
    };
    term01 = {
      role = "term";
      imageRole = "minimega-term";
      vcpus = 2;
      memoryMiB = 1536;
      networks = [ "mesh" "display" ];
      personas = [ ];
    };
    term02 = {
      role = "term";
      imageRole = "minimega-term";
      vcpus = 2;
      memoryMiB = 1536;
      networks = [ "mesh" "display" ];
      personas = [ ];
    };
  };
}
