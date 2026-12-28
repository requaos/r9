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

# Only emit driver labels to CI. The serial stream includes the echoed feed.
proc start_progress {who path} {
    global startup_log startup_ms startup_who
    set startup_who $who
    set startup_ms [clock milliseconds]
    set startup_log [open $path w]
    fconfigure $startup_log -buffering line
    startup_progress spawning
}

proc startup_progress {name} {
    global startup_log startup_ms startup_who
    if {[info exists startup_log]} {
        puts $startup_log "$startup_who: +[expr {[clock milliseconds] - $startup_ms}]ms $name"
    }
}

proc stage {who name re} {
    global expect_out
    startup_progress "waiting for $name"
    expect -re $re { puts stderr "$who: ok $name" } \
        timeout { puts stderr "$who: TIMEOUT $name"; exit 1 } \
        eof { puts stderr "$who: EOF $name"; exit 1 }
}

proc load_feed {who feed tag} {
    set fh [open $feed r]
    set data [read $fh]
    close $fh
    set lines [split [string trim $data] "\n"]
    set expected 0
    foreach line $lines {
        if {[string trim $line] ne ""} {
            incr expected
        }
    }
    # Disable console echo while private feed lines cross the UART so the
    # generated seeds never appear in capture logs or transcripts.
    send "echo rawon > /dev/consctl\r"
    expect {
        -re {\n% } {}
        timeout { puts stderr "$who: rawon prompt timeout"; exit 1 }
        eof { puts stderr "$who: rawon EOF"; exit 1 }
    }
    set n 0
    foreach line $lines {
        if {[string trim $line] eq ""} {
            continue
        }
        set len [string length $line]
        set i 0
        set first 1
        while {$i < $len} {
            set chunk [string range $line $i [expr {$i + 90}]]
            if {$first} {
                send "echo -n '$chunk' > /tmp/k\n"
                set first 0
            } else {
                send "echo -n '$chunk' >> /tmp/k\n"
            }
            # TCG stretches every guest command; wait for the prompt
            # after each chunk instead of firing an unpaced 120 ms burst
            # that overruns the console RX ring while a prior command is
            # still running (the review §5 12/12 pacing proof).
            startup_progress "waiting for feed $n chunk [expr {$i / 91}] prompt"
            expect -re {\n% } { } \
                timeout { puts stderr "$who: feed chunk $tag-$n timeout"; exit 1 }
            incr i 91
        }
        # `&&` makes the key load's exit status part of the gate: a local
        # factotum refusal must never be mistaken for a clean load.
        send "cat /tmp/k > /mnt/factotum/ctl && echo $tag-$n\n"
        startup_progress "waiting for feed $n acknowledgement"
        expect -re "\n$tag-$n\r" { } \
            timeout { puts stderr "$who: feed $tag-$n write refused"; exit 1 }
        startup_progress "waiting for feed $n prompt"
        expect -re {\n% } { } \
            timeout { puts stderr "$who: feed prompt $tag-$n timeout"; exit 1 }
        incr n
    }
    send "echo rawoff > /dev/consctl\n"
    expect {
        -re {\n% } {}
        timeout { puts stderr "$who: rawoff prompt timeout"; exit 1 }
        eof { puts stderr "$who: rawoff EOF"; exit 1 }
    }
    # Read back the keyring: every feed line must have become one key.
    # This is the assertion that closes the hollow-CRL hole — a failed
    # load can no longer reach the mount stage and masquerade as a
    # server-side CRL refusal.  Count the `key ` lines from `cat` rather
    # than grep: the x86 chain image carries no grep, the bootfs does.
    send "cat /mnt/factotum/ctl\r"
    startup_progress "waiting for feed readback"
    set got 0
    expect {
        -re {\nkey } {
            incr got
            exp_continue
        }
        -re {\n% } { }
        timeout {
            puts stderr "$who: feed $tag keyring readback timeout"
            exit 1
        }
    }
    if {$got != $expected} {
        puts stderr "$who: feed $tag loaded $got/$expected keys — factotum refused a key"
        exit 1
    }
    puts stderr "$who: feed $tag loaded ($n keys, readback $got/$expected)"
}

proc wait_log {path re who what} {
    set waited 0
    while {1} {
        if {[file exists $path]} {
            set fh [open $path r]
            set data [read $fh]
            close $fh
            if {[regexp -- $re $data]} {
                return
            }
        }
        after 200
        incr waited
        if {$waited > 150} {
            puts stderr "$who: $what missing from $path"
            exit 1
        }
    }
}

# The discovery gate's ordered log reader: the console flood (relay and
# probe lines) makes the sequential PTY matcher fall a stage behind the
# guest, so each assertion reads the capture from the position after the
# previous match.  The PTY is still drained, which is what keeps qemu's
# console from blocking.
proc wait_marker {path re who what} {
    global log_pos
    startup_progress "waiting for marker $what"
    if {![info exists log_pos]} {
        set log_pos 0
    }
    set waited 0
    while {1} {
        catch { expect -timeout 0 -re {.+} }
        if {[file exists $path]} {
            set fh [open $path r]
            set data [read $fh]
            close $fh
            set window [string range $data $log_pos end]
            if {[regexp -indices -- $re $window match]} {
                set log_pos [expr {$log_pos + [lindex $match 1] + 1}]
                puts stderr "$who: ok $what"
                return
            }
        }
        after 200
        incr waited
        if {$waited > 6000} {
            puts stderr "$who: TIMEOUT $what"
            exit 1
        }
    }
}

# Copy one line of host text (a hex canonical credential or trust line) into a guest file through the
# console, in prompt-paced chunks: the console line buffer is 128 bytes.
proc load_file {who src dst} {
    set fh [open $src r]
    set line [string trim [read $fh]]
    close $fh
    set len [string length $line]
    set i 0
    set first 1
    while {$i < $len} {
        set chunk [string range $line $i [expr {$i + 90}]]
        if {$first} {
            send "echo -n '$chunk' > $dst\r"
            set first 0
        } else {
            send "echo -n '$chunk' >> $dst\r"
        }
        expect -re {\n% } { } \
            timeout { puts stderr "$who: file chunk $dst timeout"; exit 1 }
        incr i 91
    }
    puts stderr "$who: file $dst loaded ($len bytes)"
}
