#!/usr/bin/env bash
# Canonical export/rexec host loopback gate.
#
# Generates fresh canonical fixture material (protected profiles, signed
# directory/policy, witnessed publication and revocation receipts) and drives
# the canonical host test targets for writable-root export, namespace unions,
# multi-client RBAC/quota/lease/successor/revocation/rebind, and canonical
# rx/rexec profile transport, records, admission, process isolation and
# revocation. Missing canonical targets fail clearly as pending dependencies;
# there is no skip-as-pass.
set -euo pipefail
R9_ROOT="${R9_ROOT:-$PWD}"
TAG=canonical-export-rexec-clients
GATE_OUT="${R9_GATE_OUT:-$R9_ROOT/target/gates/canonical-export-rexec-clients}"
PENDING=()
FAILED=0

mkdir -p "$GATE_OUT"
fail_stage() {
    FAILED=1
    echo "$TAG: FAILED — $*" >&2
}
pending() {
    PENDING+=("$1")
    echo "$TAG: PENDING — $1" >&2
}

[ -f "$R9_ROOT/Cargo.toml" ] || { echo "$TAG: $R9_ROOT is not an r9 checkout" >&2; exit 1; }
command -v cargo >/dev/null 2>&1 || { echo "$TAG: cargo not found" >&2; exit 1; }

FIXTURE_DIR=$(mktemp -d "$GATE_OUT/fixture.XXXXXX")
# shellcheck disable=SC2329
cleanup() {
    rm -rf "$FIXTURE_DIR"
}
trap cleanup EXIT

echo "== step 1/2: canonical protected-profile and witnessed-publication fixtures"
if ! bash "$R9_ROOT/gates/mesh/canonical-export-rexec-fixtures.sh" \
    "$R9_ROOT" "$FIXTURE_DIR/out" canonical.r9; then
    fail_stage "canonical fixture provisioning failed"
fi

# run_cargo_target LABEL FILE LANE MANIFEST PKG MODE VALUE [CASE ...]
# MODE is "test" (integration target VALUE) or "lib" (optional filter VALUE).
run_cargo_target() {
    local label="$1" file="$2" lane="$3" manifest="$4" pkg="$5" mode="$6" value="$7"
    shift 7
    local -a cases=("$@")
    if [ -n "$file" ] && [ ! -f "$file" ]; then
        pending "$label — missing $file (pending $lane)"
        return 0
    fi
    if [ ! -f "$manifest" ]; then
        pending "$label — missing manifest $manifest (pending $lane)"
        return 0
    fi
    local -a list_cmd=(cargo test --locked --manifest-path "$manifest")
    local -a run_cmd=(cargo test --locked --manifest-path "$manifest")
    if [ -n "$pkg" ]; then
        list_cmd+=(-p "$pkg")
        run_cmd+=(-p "$pkg")
    fi
    if [ "$mode" = test ]; then
        list_cmd+=(--test "$value")
        run_cmd+=(--test "$value")
    else
        list_cmd+=(--lib)
        run_cmd+=(--lib)
        if [ -n "$value" ]; then
            list_cmd+=("$value")
            run_cmd+=("$value")
        fi
    fi
    local list_out
    if ! list_out=$(cd "$R9_ROOT" && "${list_cmd[@]}" -- --list 2>&1); then
        fail_stage "$label — test target failed to list"
        printf '%s\n' "$list_out" >&2
        return 0
    fi
    local case_name
    for case_name in ${cases[@]+"${cases[@]}"}; do
        if ! grep -Eq "^(.*::)?${case_name}: test$" <<<"$list_out"; then
            pending "$label — missing canonical test $case_name (pending $lane)"
        fi
    done
    local out rc=0
    set +e
    out=$(cd "$R9_ROOT" && "${run_cmd[@]}" 2>&1)
    rc=$?
    set -e
    if [ "$rc" -ne 0 ]; then
        fail_stage "$label — suite failed (rc=$rc)"
        printf '%s\n' "$out" | tail -n 80 >&2
        return 0
    fi
    local passed
    passed=$(printf '%s\n' "$out" | awk '/^test result: ok\./ { sum += $4 } END { print sum + 0 }')
    if [ "$passed" -eq 0 ]; then
        fail_stage "$label — suite ran zero tests"
        printf '%s\n' "$out" | tail -n 40 >&2
        return 0
    fi
    echo "$TAG: ok — $label ($passed passed)"
}

echo "== step 2/2: canonical export/rexec host targets"
PORT_MANIFEST="$R9_ROOT/Cargo.toml"
NETTOOLS_MANIFEST="$R9_ROOT/sys/src/libstd_r9/examples/nettools/Cargo.toml"
CPUSRV_MANIFEST="$R9_ROOT/sys/src/libstd_r9/examples/cpusrv/Cargo.toml"
MESHSESSION_MANIFEST="$R9_ROOT/sys/src/libstd_r9/examples/meshsession/Cargo.toml"

run_cargo_target "port mesh::certified unit tests" \
    "$R9_ROOT/port/src/mesh/certified.rs" "WP-B/C" "$PORT_MANIFEST" port lib "mesh::certified"

run_cargo_target "certified export parity (writable roots, unions, FID VFS)" \
    "$R9_ROOT/port/tests/certified_export_parity.rs" "WP-B/C" "$PORT_MANIFEST" port test \
    "certified_export_parity" \
    export_control_requires_explicit_root_and_ordered_options \
    export_root_slash_and_arbitrary_nested_tree_resolve_under_mapped_user \
    namespace_blueprint_reconstructs_bind_device_and_union_under_mapped_user \
    namespace_blueprint_isolated_from_live_bind_unmount \
    same_qid_fids_keep_independent_modes_formats_offsets_and_leases \
    writable_file_create_write_append_truncate_rename_remove_and_sync_roundtrip \
    create_uses_full_perm_and_child_scope_permissions \
    directory_reads_offsets_and_mutations

run_cargo_target "multi-client export RBAC/quota/lease/successor/rebind" \
    "$R9_ROOT/port/tests/exportfs_multi_client.rs" "WP-C" "$PORT_MANIFEST" port test \
    "exportfs_multi_client" \
    successor_acl_and_quota_update_demotes_open_fids \
    successor_membership_or_effective_set_change_closes_session \
    successor_leaf_parent_uid_revocation_closes_affected_sessions \
    two_clients_shared_exclusive_lease_conflicts_and_revocation \
    two_clients_and_two_exports_share_domain_aggregate_bps_iops_fid_meters \
    listener_admits_32_clients_and_backpressures_33rd \
    rebind_adopts_unique_detached_session_with_open_writable_fids_and_streams \
    rebind_fences_old_writer_before_new_effect_and_preserves_debt_leases \
    live_swap_reclaim_remains_rejected \
    mount_writes_roundtrip_and_errors_propagate

run_cargo_target "meshsession canonical raw stream handoff" \
    "$R9_ROOT/sys/src/libstd_r9/examples/meshsession/src/segmented/stream_tests.rs" "WP-D" \
    "$MESHSESSION_MANIFEST" "" lib "segmented::stream_tests" \
    generic_rexec_handoff_returns_material_and_seals \
    generic_handoff_uses_maximum_33_17_1_50_fragments \
    server_handoff_rejects_wrong_service_user_zero_material_and_denial

run_cargo_target "nettools listen rexec supervision" \
    "$R9_ROOT/sys/src/libstd_r9/examples/nettools/src/remote/listen.rs" "WP-D/E" \
    "$NETTOOLS_MANIFEST" "" lib "remote::listen::tests" \
    listen_caps_32_children_reaps_and_backpressures \
    listen_call_watchdog_closes_blocked_handshake \
    listen_redirects_child_fd2_to_restricted_sink

run_cargo_target "nettools rx/rexexec strict CLI and records" \
    "$R9_ROOT/sys/src/libstd_r9/examples/nettools/src/remote/exec/tests.rs" "WP-E" \
    "$NETTOOLS_MANIFEST" "" lib "remote::exec::tests" \
    rx_cli_strict_parsing_and_claim_assertion \
    rexexec_server_strict_config_and_legacy_rejection \
    record_boundaries_and_malformed_records_reject \
    stdin_stdout_stderr_separation_exit_status_and_half_close

run_cargo_target "rexec parity (admission, protected profile, IO, revocation)" \
    "$R9_ROOT/sys/src/libstd_r9/examples/nettools/tests/rexec_parity.rs" "WP-D/E" \
    "$NETTOOLS_MANIFEST" "" test "rexec_parity" \
    rexec_service_admission_and_mapped_identity_roundtrip \
    rexec_import_only_and_missing_group_denied \
    real_protected_profile_command_io_and_exit_roundtrip \
    rexec_runs_rc_under_mapped_user_with_nolegacy_and_zero_capuse \
    concurrent_commands_have_independent_children_and_status \
    live_revocation_terminates_exact_call_before_exit_and_no_cleartext_fd2 \
    old_noise_static_key_mask_anonymous_rejected_without_spawn

# cpusrv admission must cover the rexec service handoff; keep the exact test
# names flexible but require a rexec/byte-session case to exist.
cpusrv_list=$(cd "$R9_ROOT" && cargo test --locked --quiet \
    --manifest-path "$CPUSRV_MANIFEST" --lib -- --list 2>&1 || true)
if ! grep -Eiq 'rexec|byte_session|handoff' <<<"$cpusrv_list"; then
    pending "cpusrv admission — missing rexec Service/byte-session admission tests (pending WP-D/E)"
fi
run_cargo_target "cpusrv admission" \
    "$R9_ROOT/sys/src/libstd_r9/examples/cpusrv/src/admission.rs" "WP-D" \
    "$CPUSRV_MANIFEST" "" lib "admission"

if [ "${#PENDING[@]}" -gt 0 ]; then
    echo "$TAG: FAIL — pending canonical dependencies (no pass claimed):" >&2
    for item in "${PENDING[@]}"; do
        echo "$TAG:   - $item" >&2
    done
fi
if [ "$FAILED" -ne 0 ] || [ "${#PENDING[@]}" -gt 0 ]; then
    exit 1
fi
echo "$TAG: ALL STAGES PASS — fresh canonical profiles/witnessed publication plus host canonical export/rexec suites passed"
exit 0
