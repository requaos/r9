# Shared expect helpers for the canonical export/rexec two-guest fixture.
# Driver text enters only public paths and markers; secrets live in the
# per-run guest image staged from the private fixture directory.

proc ce_qemu_args {tag mac server} {
    global env
    set name $tag
    if {[info exists env(R9_RUN_TAG)]} {
        set name "$tag-$env(R9_RUN_TAG)"
    }
    set args [list -M $env(R9_MACHINE) -cpu $env(R9_CPU) -smp 2 -m 1024M \
        -accel $env(R9_ACCEL)]
    lappend args -netdev "stream,id=mesh0,server=$server,addr.type=unix,addr.path=$env(R9_MESH_SOCK)"
    lappend args -device "virtio-net-pci-non-transitional,netdev=mesh0,mac=$mac"
    lappend args -cdrom $env(R9_ISO) -nographic -name $name
    return $args
}

proc ce_stage {who name pattern} {
    global expect_out
    expect {
        -re $pattern { puts stderr "$who: ok $name" }
        -re {ce-[ab]: FAIL [^\r\n]+} {
            puts stderr "$who: guest refusal $expect_out(0,string)"
            exit 1
        }
        -re {panic|Unhandled interrupt|uart16550: WARNING: RX byte loss} {
            puts stderr "$who: panic or UART RX loss"
            exit 1
        }
        timeout {
            puts stderr "$who: TIMEOUT $name"
            exit 1
        }
        eof {
            puts stderr "$who: EOF $name"
            exit 1
        }
    }
}

proc ce_wait_file {who path limit} {
    set waited 0
    while {![file exists $path]} {
        after 500
        catch { expect -timeout 0 -re {.+} }
        incr waited
        if {$waited > $limit} {
            puts stderr "$who: TIMEOUT waiting for $path"
            exit 1
        }
    }
}
