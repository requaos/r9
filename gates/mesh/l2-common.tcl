# gates/mesh/l2-common.tcl — shared mesh procs adapted to nix/launch/prelude.expect.
# Sourced by the multi-guest mesh tails; every expect checks [bad] and calls
# prelude.expect's `fail` so QEMU is always reaped cleanly on failure.

proc start_progress {who path} {
    global startup_log startup_ms startup_who
    set startup_who $who
    set startup_ms [clock milliseconds]
    set startup_log [open $path w]
    fconfigure $startup_log -buffering line
    startup_progress ready
}

proc startup_progress {name} {
    global startup_log startup_ms startup_who
    if {[info exists startup_log]} {
        puts $startup_log "$startup_who: +[expr {[clock milliseconds] - $startup_ms}]ms $name"
    }
}

proc mesh_stage {who name re} {
    global expect_out
    startup_progress "waiting for $name"
    expect {
        -re $re { puts stderr "$who: ok $name" }
        -re [bad] {
            puts stderr "$who: panic or UART RX loss"
            fail "$who-$name" "panic, activation failure, or UART RX loss"
        }
        timeout {
            puts stderr "$who: TIMEOUT $name"
            fail "$who-$name" "timed out"
        }
        eof {
            puts stderr "$who: EOF $name"
            fail "$who-$name" "qemu exited early"
        }
    }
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
                send "echo -n '$chunk' > /tmp/k\r"
                set first 0
            } else {
                send "echo -n '$chunk' >> /tmp/k\r"
            }
            startup_progress "waiting for feed $n chunk [expr {$i / 91}] prompt"
            expect {
                -re {\n% } {}
                -re [bad] {
                    puts stderr "$who: panic or UART RX loss"
                    fail "$who-feed-chunk-$tag-$n" "panic or UART RX loss during feed chunk"
                }
                timeout {
                    puts stderr "$who: TIMEOUT feed-chunk-$tag-$n"
                    fail "$who-feed-chunk-$tag-$n" "feed chunk timeout"
                }
                eof {
                    puts stderr "$who: EOF feed-chunk-$tag-$n"
                    fail "$who-feed-chunk-$tag-$n" "qemu exited during feed chunk"
                }
            }
            incr i 91
        }
        send "cat /tmp/k > /mnt/factotum/ctl && echo $tag-$n\r"
        startup_progress "waiting for feed $n acknowledgement"
        expect {
            -re "\n$tag-$n\r" {}
            -re [bad] {
                puts stderr "$who: panic or UART RX loss"
                fail "$who-feed-$tag-$n" "panic or UART RX loss during feed load"
            }
            timeout {
                puts stderr "$who: TIMEOUT feed-$tag-$n"
                fail "$who-feed-$tag-$n" "feed write refused"
            }
            eof {
                puts stderr "$who: EOF feed-$tag-$n"
                fail "$who-feed-$tag-$n" "qemu exited during feed write"
            }
        }
        startup_progress "waiting for feed $n prompt"
        expect {
            -re {\n% } {}
            -re [bad] {
                puts stderr "$who: panic or UART RX loss"
                fail "$who-feed-prompt-$tag-$n" "panic or UART RX loss"
            }
            timeout {
                puts stderr "$who: TIMEOUT feed-prompt-$tag-$n"
                fail "$who-feed-prompt-$tag-$n" "feed prompt timeout"
            }
            eof {
                puts stderr "$who: EOF feed-prompt-$tag-$n"
                fail "$who-feed-prompt-$tag-$n" "qemu exited"
            }
        }
        incr n
    }
    send "echo rawoff > /dev/consctl\r"
    expect {
        -re {\n% } {}
        timeout { puts stderr "$who: rawoff prompt timeout"; exit 1 }
        eof { puts stderr "$who: rawoff EOF"; exit 1 }
    }
    send "cat /mnt/factotum/ctl\r"
    startup_progress "waiting for feed readback"
    set got 0
    expect {
        -re {\nkey } {
            incr got
            exp_continue
        }
        -re {\n% } {}
        -re [bad] {
            puts stderr "$who: panic or UART RX loss"
            fail "$who-feed-readback" "panic or UART RX loss during keyring readback"
        }
        timeout {
            puts stderr "$who: TIMEOUT feed-readback"
            fail "$who-feed-readback" "keyring readback timeout"
        }
        eof {
            puts stderr "$who: EOF feed-readback"
            fail "$who-feed-readback" "qemu exited during keyring readback"
        }
    }
    if {$got != $expected} {
        puts stderr "$who: feed $tag loaded $got/$expected keys — factotum refused a key"
        fail "$who-feed-count" "loaded $got/$expected keys"
    }
    puts stderr "$who: feed $tag loaded ($n keys, readback $got/$expected)"
}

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
        expect {
            -re {\n% } {}
            -re [bad] { fail "$who-load-file" "panic or UART RX loss loading $dst" }
            timeout { fail "$who-load-file" "file chunk $dst timeout" }
            eof { fail "$who-load-file" "qemu exited loading $dst" }
        }
        incr i 91
    }
    puts stderr "$who: file $dst loaded ($len bytes)"
}

proc wait_log {path re who what} {
    set waited 0
    while {1} {
        if {[file exists $path]} {
            set fh [open $path r]
            fconfigure $fh -translation binary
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
            fail "$who-wait-log" "$what missing from $path"
        }
    }
}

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
            fconfigure $fh -translation binary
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
            fail "$who-$what" "marker timeout"
        }
    }
}

proc wait_file {path} {
    global env
    startup_progress "waiting for [file tail $path]"
    set wait_seconds [expr {[info exists env(R9_ACCEL)] && $env(R9_ACCEL) eq "tcg" ? 300 : 60}]
    if {[info exists env(R9_FILE_WAIT_TIMEOUT)]} {
        set wait_seconds $env(R9_FILE_WAIT_TIMEOUT)
    }
    set deadline [expr {[clock seconds] + $wait_seconds}]
    while {![file exists $path]} {
        if {[info exists env(R9_STOP)] && [file exists $env(R9_STOP)]} {
            return 0
        }
        expect -timeout 1 {
            -re {.+} {}
            eof { fail "wait-file" "qemu exited while waiting for [file tail $path]" }
        }
        if {[clock seconds] > $deadline} {
            fail "wait-file" "$path never appeared"
        }
    }
    return 1
}

proc drain_until_stop {{tail_sec 1}} {
    global env
    while {![file exists $env(R9_STOP)]} {
        after 500
        catch { expect -timeout 0 -re {.+} }
    }
    catch { expect -timeout $tail_sec -re {.+} }
}
