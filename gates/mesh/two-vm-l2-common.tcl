# two-vm-l2-common.tcl — the shared procs for the certified two-guest
# mesh driver's A and B halves.  Each half runs in its own expect process
# so its serial capture is never interleaved with the other guest's.

set venue [expr {[info exists env(R9_MESH_VENUE)] ? $env(R9_MESH_VENUE) : "vmnet"}]
set expect_mode [expr {[info exists env(R9_MESH_EXPECT)] ? $env(R9_MESH_EXPECT) : "mounted"}]
if {$venue ni {vmnet stream vde}} {
    puts stderr "two-vm-l2: R9_MESH_VENUE=$venue: want vmnet|stream|vde"
    exit 2
}
if {$venue eq "vde" && ![info exists env(R9_VDE_CTL)]} {
    puts stderr "two-vm-l2: \$R9_VDE_CTL unset (vde venue)"
    exit 2
}
if {$expect_mode ni {mounted refused}} {
    puts stderr "two-vm-l2: R9_MESH_EXPECT=$expect_mode: want mounted|refused"
    exit 2
}
set nic [expr {[info exists env(R9_NIC)] ? $env(R9_NIC) : "virtio-net-pci-non-transitional"}]
set target [expr {[info exists env(R9_MOUNT)] ? $env(R9_MOUNT) : "/mnt"}]

proc qemu_args {tag mac server append} {
    global env nic venue
    set name $tag
    if {[info exists env(R9_RUN_TAG)]} {
        set name "$tag-$env(R9_RUN_TAG)"
    }
    set args [list -M $env(R9_MACHINE) -cpu $env(R9_CPU) -smp 2 -m 1024M \
        -accel $env(R9_ACCEL)]
    if {$venue eq "stream"} {
        lappend args -netdev "stream,id=mesh0,server=$server,addr.type=unix,addr.path=$env(R9_MESH_SOCK)"
    } elseif {$venue eq "vde"} {
        lappend args -netdev "vde,id=mesh0,sock=$env(R9_VDE_CTL)"
    } else {
        lappend args -netdev "socket,id=mesh0,fd=3"
    }
    lappend args -device "$nic,netdev=mesh0,mac=$mac"
    if {[info exists env(R9_ISO)] && $env(R9_ISO) ne ""} {
        lappend args -cdrom $env(R9_ISO)
    } else {
        lappend args -kernel $env(R9_KERNEL) -dtb $env(R9_DTB) \
            -device loader,file=$env(R9_INITRD),addr=0x48000000
        if {$append ne ""} {
            lappend args -append $append
        }
    }
    lappend args -nographic -name $name
    return $args
}

proc stage {who name re} {
    global expect_out
    expect -re $re { puts stderr "$who: ok $name" } \
        timeout { puts stderr "$who: TIMEOUT $name"; exit 1 } \
        eof { puts stderr "$who: EOF $name"; exit 1 }
}

proc load_feed {who feed tag} {
    set fh [open $feed r]
    set data [read $fh]
    close $fh
    set lines [split [string trim $data] "\n"]
    set n 0
    foreach line $lines {
        set len [string length $line]
        set i 0
        set first 1
        while {$i < $len} {
            set chunk [string range $line $i [expr {$i + 90}]]
            if {$first} {
                send "echo -n '$chunk' > /tmp/k\r"
                set first 0
            } else {
                send "echo -n '$chunk' >> /tmp/k\r"
            }
            expect -re {\n% } { } \
                timeout { puts stderr "$who: feed chunk $tag-$n timeout"; exit 1 }
            incr i 91
        }
        send "cat /tmp/k > /mnt/factotum/ctl; echo $tag-$n\r"
        expect -re "\n$tag-$n\r" { } \
            timeout { puts stderr "$who: feed $tag-$n timeout"; exit 1 }
        expect -re {\n% } { } \
            timeout { puts stderr "$who: feed prompt $tag-$n timeout"; exit 1 }
        incr n
    }
    puts stderr "$who: feed $tag loaded ($n keys)"
}


