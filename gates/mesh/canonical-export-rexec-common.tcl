# Shared procs for the canonical export/rexec tails (the two guests' launch-base
# drivers).  Driver text enters only public paths and markers; secrets live in
# the per-run root image, staged from the private fixture directory.

# The legacy fields no capture may show (the ISO gate's evidence check).
proc ce_capture_clean {who path} {
    set fh [open $path r]
    set data [read $fh]
    close $fh
    if {[regexp {capuse|factotum_rpc=|required_groups=} $data]} {
        fail "$who-capture" "a legacy field or capuse appears in $path"
    }
}

# Run one mode of the guest's rc script and wait for its marker.
proc ce_b_run {mode marker} {
    send "/amd64/bin/rc /is4/canonical-export-rexec-guest-b.rc $mode\r"
    mesh_stage B $mode $marker
}

# Ask node A for a phase (the phase's argument is the request file's text) and
# wait until A has answered it.
proc ce_a_phase {name {arg ""}} {
    global env phase_seq
    incr phase_seq
    set dir $env(R9_PHASE_DIR)
    set key "${name}--${phase_seq}"
    set req "$dir/request-$key"
    set fh [open "$req.tmp" w]
    if {$arg ne ""} {
        puts -nonewline $fh $arg
    }
    close $fh
    file rename -force "$req.tmp" $req
    if {![wait_file "$dir/done-$key"]} {
        fail "phase-$name" "stopped while waiting for node a's phase $name"
    }
}
