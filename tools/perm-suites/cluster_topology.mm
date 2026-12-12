# cluster_topology.mm — Plan r9 Phase 13 permission suites.
#
# 12 guest nodes: da01, fossil01, venti01..03, cpu01..06, term01.
# VLAN 10: storage fabric (Fossil <-> Venti).
# VLAN 20: mesh backbone (9P2000.aead, leases, federation).
# VLAN 30: terminal display fabric (term01 only).
#
# Personas:
#   cpu01 larry   cpu02 curly   cpu03 moe
#   cpu04 bob     cpu05 eve     cpu06 alice (partner.r9)
#   da01  dan / glenda authority
#   term01 larry's rio surface
#
# term02 from the full specification is an optional 13th node; the baseline
# 12-node run folds moe's interactive surface into cpu03.

clear vm config

# -----------------------------------------------------------------------------
# Venti CAS storage nodes
# -----------------------------------------------------------------------------
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-venti-base.qc2
vm config net 10
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -drive file=/var/lib/minimega/images/venti-arena.raw,if=none,id=arenadisk,format=raw -device nvme,drive=arenadisk,serial=VENTIARENA"
vm config snapshot true

vm launch kvm venti01
vm launch kvm venti02
vm launch kvm venti03

# -----------------------------------------------------------------------------
# Fossil mutable file server
# -----------------------------------------------------------------------------
clear vm config
vm config memory 4096
vm config vcpus 4
vm config disk /var/lib/minimega/images/r9-fossil-base.qc2
vm config net 10 20
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1 -drive file=/var/lib/minimega/images/fossil-cache.raw,if=none,id=fossilcache,format=raw -device virtio-blk-pci,drive=fossilcache"
vm config snapshot true

vm launch kvm fossil01

# -----------------------------------------------------------------------------
# Domain Authority
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-da-base.qc2
vm config net 20
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0"
vm config snapshot true

vm launch kvm da01

# -----------------------------------------------------------------------------
# Stateless compute nodes
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config kernel /var/lib/minimega/images/r9-9load
vm config initrd /var/lib/minimega/images/r9-bootproto.cpio
vm config net 20
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-net-pci,netdev=net0"
vm config snapshot false

vm launch kvm cpu01
vm launch kvm cpu02
vm launch kvm cpu03
vm launch kvm cpu04
vm launch kvm cpu05
vm launch kvm cpu06

# -----------------------------------------------------------------------------
# Interactive terminal
# -----------------------------------------------------------------------------
clear vm config
vm config memory 2048
vm config vcpus 2
vm config disk /var/lib/minimega/images/r9-term-base.qc2
vm config net 20 30
vm config qemu-append "-cpu host -machine q35,accel=kvm -device virtio-vga-gl -display egl-headless -device virtio-net-pci,netdev=net0 -device virtio-net-pci,netdev=net1"
vm config snapshot true

vm launch kvm term01

# -----------------------------------------------------------------------------
# Boot the mesh
# -----------------------------------------------------------------------------
vm start all
