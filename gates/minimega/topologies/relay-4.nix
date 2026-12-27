# gates/minimega/topologies/relay-4.nix — four-node A-B-C-D discovery
# relay chain on cpu01..cpu04.  Three point-to-point VLAN links form a line
# (A-B, B-C, C-D) so relay/flood/hop-limit behavior is exercised.  Data only.
{
  name = "relay-4";
  description = "Four-node A-B-C-D discovery relay chain.";
  domain = "lab.r9";

  canonicalNodes = [
    "cpu01"
    "cpu02"
    "cpu03"
    "cpu04"
  ];

  vlans = {
    "link-ab" = 121;
    "link-bc" = 122;
    "link-cd" = 123;
  };

  networks = {
    "link-ab" = { vlanId = 121; role = "relay-ab"; };
    "link-bc" = { vlanId = 122; role = "relay-bc"; };
    "link-cd" = { vlanId = 123; role = "relay-cd"; };
  };

  roles = {
    cpu01 = "cpu";
    cpu02 = "cpu";
    cpu03 = "cpu";
    cpu04 = "cpu";
  };

  relayPositions = {
    cpu01 = "A";
    cpu02 = "B";
    cpu03 = "C";
    cpu04 = "D";
  };

  personas = {
    larry = { node = "cpu01"; domain = "lab.r9"; };
    curly = { node = "cpu02"; domain = "lab.r9"; };
    moe = { node = "cpu03"; domain = "lab.r9"; };
    bob = { node = "cpu04"; domain = "lab.r9"; };
  };

  nodes = {
    cpu01 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "link-ab" ];
      personas = [ "larry" ];
    };
    cpu02 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "link-ab" "link-bc" ];
      personas = [ "curly" ];
    };
    cpu03 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "link-bc" "link-cd" ];
      personas = [ "moe" ];
    };
    cpu04 = {
      role = "cpu";
      imageRole = "minimega-cpu";
      vcpus = 2;
      memoryMiB = 1024;
      networks = [ "link-cd" ];
      personas = [ "bob" ];
    };
  };
}
