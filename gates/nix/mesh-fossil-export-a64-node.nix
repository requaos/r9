# Fossil-root certified export/probe guest with meshviz.
{ ... }:
{
  imports = [ ./mesh-a64-node.nix ];
  environment.systemPackages = [ "meshviz" ];
}
