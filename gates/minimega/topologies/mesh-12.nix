# gates/minimega/topologies/mesh-12.nix — named compatibility profile:
# canonical mesh-13 minus term02.  Data only.
let
  mesh13 = import ./mesh-13.nix;
in
mesh13 // {
  name = "mesh-12";
  description = "Compatibility profile: canonical 13 nodes without term02.";
  canonicalNodes = builtins.filter (n: n != "term02") mesh13.canonicalNodes;
  nodes = builtins.removeAttrs mesh13.nodes [ "term02" ];
  roles = builtins.removeAttrs mesh13.roles [ "term02" ];
}
