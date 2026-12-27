# shellcheck shell=bash
# r9-vm — the launcher (LB-3, wave-3-image-venue-launcher.md Task 2;
# extended in LB-4 Step 5 for multi-guest clusters over slirp-hostfwd,
# stream, vde and vmnet).
#
#   r9-vm [--arch <arch>] [--set venue.<field>=<value>]... [--boot <n>]
#         [--run-dir <dir>] [--print] <configuration.nix>
#
# Environment overrides: R9_ACCEL, R9_CPU, R9_SMP, R9_MEM, R9_QEMU_ARGV,
# R9_ISO_APPEND, R9_REQUIRE, R9_UEFI, R9_GPU_DEVICE, R9_GPU_DISPLAY,
# R9_GPU_HOSTMEM, R9_XRES, R9_YRES, R9_AUDIODEV, R9_ROOT, R9_GATE_OUT.

usage() {
	cat <<'USAGE'
usage: r9-vm [--arch <arch>] [--set venue.<field>=<value>]... [--boot <n>]
             [--run-dir <dir>] [--print] <configuration.nix>
USAGE
}

err() {
	echo "r9-vm: error: $*" >&2
	exit 1
}

R9_ROOT="${R9_ROOT:-$PWD}"

arch=null
boot=0
print=0
run_dir_given=""
file=""
sets=()
while [ $# -gt 0 ]; do
	case "$1" in
	--arch)
		[ $# -ge 2 ] || err "--arch wants a value"
		arch="$2"
		shift 2
		;;
	--set)
		[ $# -ge 2 ] || err "--set wants venue.<field>=<value>"
		sets+=("$2")
		shift 2
		;;
	--boot)
		[ $# -ge 2 ] || err "--boot wants a number"
		boot="$2"
		shift 2
		;;
	--run-dir)
		[ $# -ge 2 ] || err "--run-dir wants a directory"
		run_dir_given="$2"
		shift 2
		;;
	--print | --dry-run)
		print=1
		shift
		;;
	-h | --help)
		usage
		exit 0
		;;
	-*)
		err "unknown option $1"
		;;
	*)
		[ -z "$file" ] || err "two configurations: $file and $1"
		file="$1"
		shift
		;;
	esac
done
[ -n "$file" ] || {
	usage >&2
	exit 2
}
[ -f "$file" ] || err "$file is not a file"
file=$(readlink -f "$file")
case "$arch" in
null | x86_64 | amd64 | aarch64 | arm64) ;;
*) err "--arch $arch: want x86_64, amd64, aarch64 or arm64" ;;
esac
case "$boot" in
'' | *[!0-9]*) err "--boot $boot: want a number" ;;
esac

# --- the venue's fields, from the environment and the command line ---
ov=()
add() {
	ov+=("$1=$2")
}
if [ -n "${R9_ACCEL:-}" ]; then add accel "$R9_ACCEL"; fi
if [ -n "${R9_CPU:-}" ]; then add cpu "$R9_CPU"; fi
if [ -n "${R9_SMP:-}" ]; then add smp "$R9_SMP"; fi
if [ -n "${R9_MEM:-}" ]; then add memory "$R9_MEM"; fi
if [ -n "${R9_QEMU_ARGV:-}" ]; then
	add qemuArgs "$(jq -Rn --arg s "$R9_QEMU_ARGV" '$s | split(" ") | map(select(length > 0))')"
fi
if [ -n "${R9_UEFI:-}" ] && [ "$R9_UEFI" != 0 ]; then add firmware '"uefi"'; fi
case "${R9_GPU_DEVICE:-}" in
'') ;;
virtio-gpu-gl-pci) add gpu '"venus"' ;;
virtio-gpu-pci) add gpu '"2d"' ;;
*) err "R9_GPU_DEVICE=$R9_GPU_DEVICE: want virtio-gpu-gl-pci or virtio-gpu-pci" ;;
esac
if [ -n "${R9_GPU_DISPLAY:-}" ]; then add gpuDisplay "$R9_GPU_DISPLAY"; fi
if [ -n "${R9_GPU_HOSTMEM:-}" ]; then add gpuHostmem "$R9_GPU_HOSTMEM"; fi
if [ -n "${R9_XRES:-}" ]; then add gpuXres "$R9_XRES"; fi
if [ -n "${R9_YRES:-}" ]; then add gpuYres "$R9_YRES"; fi
if [ -n "${R9_AUDIODEV:-}" ]; then add audioBackend "$R9_AUDIODEV"; fi
for one in ${sets[@]+"${sets[@]}"}; do
	case "$one" in
	venue.*=*) ;;
	*) err "--set $one: want venue.<field>=<value>" ;;
	esac
	field=${one#venue.}
	add "${field%%=*}" "${one#*=}"
done
overrides=$(printf '%s\n' ${ov[@]+"${ov[@]}"} | jq -Rn '
	[ inputs | select(length > 0)
		| capture("^(?<k>[^=]+)=(?<v>.*)$")
		| .v as $text
		| { key: .k, value: (try ($text | fromjson) catch $text) } ]
	| from_entries')
extra='[]'
if [ -n "${R9_ISO_APPEND:-}" ]; then
	extra=$(jq -Rn --arg s "$R9_ISO_APPEND" '$s | split(" ") | map(select(length > 0))')
fi
required='[]'
if [ -n "${R9_REQUIRE:-}" ]; then
	required=$(jq -Rn --arg s "$R9_REQUIRE" '$s | split("|") | map(select(length > 0))')
fi

# --- the plan ---
R9_LAUNCH_FLAKE="${R9_LAUNCH_FLAKE:-.}"
[ "$R9_LAUNCH_FLAKE" = . ] && R9_LAUNCH_FLAKE=$PWD
case "$R9_LAUNCH_FLAKE" in
/*)
	[ -f "$R9_LAUNCH_FLAKE/flake.nix" ] ||
		err "$R9_LAUNCH_FLAKE carries no flake.nix: run from the checkout, or name the flake in R9_LAUNCH_FLAKE"
	if [ -e "$R9_LAUNCH_FLAKE/.git" ]; then
		R9_LAUNCH_FLAKE="git+file://$R9_LAUNCH_FLAKE"
	else
		R9_LAUNCH_FLAKE="path:$R9_LAUNCH_FLAKE"
	fi
	;;
esac
export R9_VM_FILE="$file" R9_VM_ARCH="$arch" R9_VM_OVERRIDES="$overrides" R9_VM_EXTRA="$extra" R9_VM_REQUIRE="$required"
plan_json=$(nix eval --impure --json --expr \
	"import $R9_LAUNCH_PLAN (import $R9_LAUNCH_LIB) (builtins.getFlake \"$R9_LAUNCH_FLAKE\")") \
	|| err "the launch plan of $file did not evaluate"

is_multi=$(jq -r '.multi // false' <<<"$plan_json")

# --- build supply and root images (skipped on --print) ---
if [ "$print" -eq 0 ]; then
	installs=()
	while IFS= read -r name; do
		[ -n "$name" ] && installs+=("$R9_LAUNCH_FLAKE#$name")
	done < <(jq -r '.build[]' <<<"$plan_json")
	[ "${#installs[@]}" -eq 0 ] || {
		built=$(nix build --no-link --print-out-paths "${installs[@]}") ||
			err "the plan's supply did not build: ${installs[*]}"
		if [ "$(sort <<<"$built")" != "$(jq -r '.buildPaths[]' <<<"$plan_json" | sort)" ]; then
			err "the supply built from $R9_LAUNCH_FLAKE is not the plan's — the tree moved under the run; run again"
		fi
	}
	if [ "$is_multi" = true ]; then
		while IFS= read -r img_line; do
			[ -n "$img_line" ] || continue
			image_drv=$(jq -r '.drv' <<<"$img_line")
			image_out=$(jq -r '.out' <<<"$img_line")
			built=$(nix build --no-link --print-out-paths "${image_drv}^out") ||
				err "the plan's root image did not build: $image_drv"
			if [ "$built" != "$image_out" ]; then
				err "the root image built is not the plan's — the tree moved under the run; run again"
			fi
		done < <(jq -c '.images[]' <<<"$plan_json")
	else
		image_drv=$(jq -r '.image.drv // empty' <<<"$plan_json")
		if [ -n "$image_drv" ]; then
			image_out=$(jq -r '.image.out' <<<"$plan_json")
			built=$(nix build --no-link --print-out-paths "${image_drv}^out") ||
				err "the plan's root image did not build: $image_drv"
			if [ "$built" != "$image_out" ]; then
				err "the root image built is not the plan's — the tree moved under the run; run again"
			fi
		fi
	fi
fi

# --- shared helpers ---
write_node_files() { # write_node_files NODE_PLAN_JSON NODE_DIR
	local np="$1" nd="$2"
	mkdir -p "$nd"
	printf '%s\n' "$np" >"$nd/plan.json"
	jq -r '.argv[]' <<<"$np" >"$nd/qemu.argv"
	jq -r 'to_entries[]
		| select((.value | type) == "string" or (.value | type) == "number" or (.value | type) == "boolean" or .value == null)
		| "set plan(\(.key)) \(.value | tojson)"' <<<"$np" >"$nd/plan.tcl"
	jq -r '.require[]' <<<"$np" >"$nd/require.list"
	jq -r '.artifact.append // .artifact.bootargs // ""' <<<"$np" >"$nd/bootargs"
}

compose_artifact() { # compose_artifact NODE_PLAN_JSON NODE_DIR
	local np="$1" nd="$2" kind builder append initrd dtb size start end
	kind=$(jq -r .artifact.kind <<<"$np")
	case "$kind" in
	iso)
		builder=$(jq -r .artifact.builder <<<"$np")
		append=$(jq -r .artifact.append <<<"$np")
		local append_args=() efi_args=()
		[ -z "$append" ] || append_args=("--append=$append")
		[ "$(jq -r .artifact.efi <<<"$np")" = true ] && efi_args+=(--efi)
		"$builder" "$(jq -r .artifact.kernel <<<"$np")" "$nd/boot" \
			${efi_args[@]+"${efi_args[@]}"} ${append_args[@]+"${append_args[@]}"} \
			"$(jq -r .artifact.initrd <<<"$np")" bootfs.paq \
			|| err "the iso-builder failed"
		[ -s "$nd/boot/boot.iso" ] || err "no $nd/boot/boot.iso"
		;;
	dtb)
		initrd=$(jq -r .artifact.initrd <<<"$np")
		dtb="$nd/virt-patched.dtb"
		cp "$(jq -r .artifact.dtbSource <<<"$np")" "$dtb"
		chmod u+w "$dtb"
		size=$(wc -c <"$initrd" | tr -d ' ')
		start=$((0x48000000))
		end=$((start + size))
		fdtput -t x "$dtb" /chosen linux,initrd-start \
			"$(printf '0x%x' $((start >> 32)))" "$(printf '0x%x' $((start & 0xffffffff)))" \
			|| err "fdtput linux,initrd-start failed"
		fdtput -t x "$dtb" /chosen linux,initrd-end \
			"$(printf '0x%x' $((end >> 32)))" "$(printf '0x%x' $((end & 0xffffffff)))" \
			|| err "fdtput linux,initrd-end failed"
		fdtput -t s "$dtb" /chosen bootargs "$(cat "$nd/bootargs")" \
			|| err "fdtput bootargs failed"
		;;
	*) err "artifact kind $kind: want iso or dtb" ;;
	esac
}

disk_copy() { # disk_copy IMAGE COPY PERSIST BOOT
	if [ "$4" -ne 1 ] && [ "$3" = true ] && [ -e "$2" ]; then
		return 0
	fi
	cp --reflink=auto "$1" "$2" || err "copying $1 to $2 failed"
	chmod u+w "$2" || err "making $2 writable failed"
}

disk_prepare() { # disk_prepare IMAGE SIZE COPY PERSIST INPLACE BOOT
	local image="$1" size="$2" copy="$3" persist="$4" inplace="$5" boot="$6"
	if [ "$inplace" = true ]; then
		[ -f "$copy" ] || err "in-place disk $copy does not exist"
		return 0
	fi
	if [ "$boot" -ne 1 ] && [ "$persist" = true ] && [ -e "$copy" ]; then
		return 0
	fi
	if [ -n "$image" ] && [ "$image" != null ]; then
		cp --reflink=auto "$image" "$copy" || err "copying $image to $copy failed"
		chmod u+w "$copy" || err "making $copy writable failed"
	elif [ -n "$size" ] && [ "$size" != null ]; then
		rm -f "$copy"
		if ! truncate -s "$size" "$copy" 2>"$run_dir/truncate.err"; then
			cat "$run_dir/truncate.err" >&2
			err "truncate -s $size $copy failed — this filesystem cannot back a $size sparse file"
		fi
	else
		err "disk $copy has neither image nor size"
	fi
}

series=$(jq -r .series <<<"$plan_json")
gate_out="${R9_GATE_OUT:-$R9_ROOT/$(jq -r .gateOut <<<"$plan_json")}"
tag="r9vm-$series-$$-$(date +%s)"
if [ -n "$run_dir_given" ]; then
	run_dir=$run_dir_given
	mkdir -p "$run_dir"
else
	mkdir -p "$gate_out"
	run_dir=$(mktemp -d "$gate_out/run.XXXXXX")
fi

# =====================================================================
# Single-guest path (unchanged contract)
# =====================================================================
if [ "$is_multi" != true ]; then
	plan_json=$(sed -e "s|@RUN_DIR@|$run_dir|g" -e "s|@RUN_TAG@|$tag|g" <<<"$plan_json")
	write_node_files "$plan_json" "$run_dir"

	boots=$(jq -r .boots <<<"$plan_json")
	if [ "$boot" -eq 0 ]; then
		first=1
		last=$boots
	else
		first=$boot
		last=$boot
	fi
	[ "$last" -le "$boots" ] || err "--boot $boot: the series boots $boots time(s)"

	if [ "$print" -eq 1 ]; then
		echo "== r9-vm: $series — the plan and QEMU's arguments, nothing booted"
		echo "== plan:  $run_dir/plan.json"
		echo "== argv:  $run_dir/qemu.argv"
		jq . <<<"$plan_json"
		echo "== qemu:"
		sed 's/^/   /' "$run_dir/qemu.argv"
		exit 0
	fi

	# shellcheck disable=SC2329
	cleanup() {
		rc=$?
		pkill -f "[q]emu-system-.*$tag" 2>/dev/null || true
		if [ "$rc" -eq 0 ] && [ -z "$run_dir_given" ]; then
			rm -rf "$run_dir"
		elif [ "$rc" -ne 0 ]; then
			echo "== r9-vm: run directory kept: $run_dir" >&2
		fi
		exit "$rc"
	}
	trap cleanup EXIT

	compose_artifact "$plan_json" "$run_dir"

	root_in_place=$(jq -r '.rootInPlace // false' <<<"$plan_json")
	if [ "$root_in_place" = true ]; then
		in_place_root=$(jq -r '.rootCopy' <<<"$plan_json")
		if [ ! -e "$in_place_root" ]; then
			seed_image=$(jq -r '.image.out // empty' <<<"$plan_json")
			[ -n "$seed_image" ] ||
				err "venue.rootInPlace: $in_place_root is missing and the plan built no image to seed it"
			cp --reflink=auto "$seed_image/root.img" "$in_place_root" ||
				err "seeding $in_place_root from $seed_image failed"
			chmod u+w "$in_place_root" || err "making $in_place_root writable failed"
		fi
	fi

	marker=$(jq -r .passMarker <<<"$plan_json")
	root_method=$(jq -r .rootMethod <<<"$plan_json")
	root_image=$(jq -r '.rootImage // empty' <<<"$plan_json")
	root_copy=$(jq -r .rootCopy <<<"$plan_json")
	persist_root=$(jq -r .persistRoot <<<"$plan_json")
	blank_mib=$(jq -r '.blankRootMiB // empty' <<<"$plan_json")
	boot_num_override="${R9_VM_BOOT_NUM:-0}"
	stage2=$(jq -r '.stage2 // empty' <<<"$plan_json")
	total_boots="${R9_VM_TOTAL_BOOTS:-$boots}"
	if [ -n "$stage2" ] && [ "$boot" -eq 0 ] && [ "$total_boots" -eq "$boots" ]; then
		total_boots=$((boots + 1))
	fi
	for n in $(seq "$first" "$last"); do
		log_n=$n
		if [ "$boot_num_override" -gt 0 ]; then
			log_n=$boot_num_override
		fi
		capture="$gate_out/$series-boot$log_n.log"
		rm -f "$capture"
		if [ "$root_in_place" = true ]; then
			:
		elif [ "$root_method" = fossil ] || [ -n "$root_image" ]; then
			disk_copy "$root_image" "$root_copy" "$persist_root" "$n"
		elif [ -n "$blank_mib" ]; then
			if [ "$n" -eq 1 ] || [ "$persist_root" != true ] || [ ! -e "$root_copy" ]; then
				rm -f "$root_copy"
				truncate -s "${blank_mib}M" "$root_copy" || err "creating blank ${blank_mib}M disk $root_copy failed"
			fi
		fi
		while IFS= read -r disk; do
			disk_prepare \
				"$(jq -r '.image // ""' <<<"$disk")" \
				"$(jq -r '.size // ""' <<<"$disk")" \
				"$(jq -r .copy <<<"$disk")" \
				"$(jq -r .persist <<<"$disk")" \
				"$(jq -r .inPlace <<<"$disk")" \
				"$n"
		done < <(jq -c '.disks[]' <<<"$plan_json")
		echo "== r9-vm: $series boot $log_n of $total_boots — capture $capture"
		set +e
		R9_VM_TOTAL_BOOTS="$total_boots" expect "$R9_LAUNCH_PRELUDE" "$run_dir" "$capture" "$log_n"
		rc=$?
		set -e
		if [ "$rc" -ne 0 ]; then
			err "$series FAILED at boot $log_n (capture: $capture, run directory: $run_dir)"
		fi
	done

	if [ -n "$stage2" ] && [ "$boot" -eq 0 ]; then
		stage2_args=()
		[ "$arch" = null ] || stage2_args+=(--arch "$arch")
		for one in ${sets[@]+"${sets[@]}"}; do
			stage2_args+=(--set "$one")
		done
		stage2_args+=(
			--set "venue.rootImage=$root_copy"
			--set "venue.series=$series"
			--set "venue.passMarker=$marker"
		)
		stage2_boot=$((last + 1))
		R9_GATE_OUT="$gate_out" R9_VM_BOOT_NUM="$stage2_boot" R9_VM_TOTAL_BOOTS="$total_boots" R9_VM_SUBSTAGE=1 \
			"$0" "${stage2_args[@]}" "$stage2" || err "$series FAILED at stage 2 ($stage2)"
		last=$stage2_boot
	fi

	if [ "${R9_VM_SUBSTAGE:-0}" -eq 0 ]; then
		echo "== $series PASS — captures: $gate_out/$series-boot{$first..$last}.log"
		echo "$marker"
	fi
	exit 0
fi

# =====================================================================
# Multi-guest cluster path (LB-4 Step 5)
# =====================================================================
link=$(jq -r .link <<<"$plan_json")
sock_dir=$(mktemp -d /tmp/r9m.XXXXXX)
mesh_port=0
if [ "$link" = slirp-hostfwd ]; then
	if [ -n "${R9_MESH_PORT:-}" ]; then
		mesh_port="$R9_MESH_PORT"
	else
		# shellcheck disable=SC2016
		mesh_port=$(expect -c 'set s [socket -server {apply {{c a p} {}}} -myaddr 127.0.0.1 0]; puts [lindex [fconfigure $s -sockname] 2]; close $s' | tr -d '\r\n')
		[ -n "$mesh_port" ] || err "failed to allocate ephemeral TCP port for slirp-hostfwd"
	fi
fi

plan_json=$(sed \
	-e "s|@RUN_DIR@|$run_dir|g" \
	-e "s|@SOCK_DIR@|$sock_dir|g" \
	-e "s|@RUN_TAG@|$tag|g" \
	-e "s|@MESH_PORT@|$mesh_port|g" \
	-e "s|@GATE_OUT@|$gate_out|g" \
	<<<"$plan_json")
printf '%s\n' "$plan_json" >"$run_dir/plan.json"

node_count=$(jq -r '.nodes | length' <<<"$plan_json")
for idx in $(seq 0 $((node_count - 1))); do
	n_name=$(jq -r ".nodes[$idx].name" <<<"$plan_json")
	n_plan=$(jq -c ".nodes[$idx].plan" <<<"$plan_json")
	write_node_files "$n_plan" "$run_dir/nodes/$n_name"
done

if [ "$print" -eq 1 ]; then
	echo "== r9-vm: $series (multi-guest, $link) — the plan and QEMU's arguments, nothing booted"
	echo "== plan:  $run_dir/plan.json"
	jq . <<<"$plan_json"
	for idx in $(seq 0 $((node_count - 1))); do
		n_name=$(jq -r ".nodes[$idx].name" <<<"$plan_json")
		echo "== qemu[$n_name]:"
		sed 's/^/   /' "$run_dir/nodes/$n_name/qemu.argv"
	done
	rm -rf "$sock_dir"
	exit 0
fi

bg_pids=()
vde_pid=""
# shellcheck disable=SC2329
cleanup_multi() {
	rc=$?
	for p in ${bg_pids[@]+"${bg_pids[@]}"}; do
		kill "$p" 2>/dev/null || true
	done
	pkill -f "[q]emu-system-.*$tag" 2>/dev/null || true
	if [ -n "$vde_pid" ]; then
		kill "$vde_pid" 2>/dev/null || true
	fi
	rm -rf "$sock_dir"
	if [ "$rc" -eq 0 ] && [ -z "$run_dir_given" ]; then
		rm -rf "$run_dir"
	elif [ "$rc" -ne 0 ]; then
		echo "== r9-vm: run directory kept: $run_dir" >&2
	fi
	exit "$rc"
}
trap cleanup_multi EXIT

# --- link setup ---
case "$link" in
stream)
	rm -f "$sock_dir/mesh.sock"
	;;
vde)
	vde_bin="${R9_VDE_SWITCH:-${R9_LAUNCH_VDE_SWITCH:-vde_switch}}"
	command -v "$vde_bin" >/dev/null || err "$vde_bin not in PATH"
	echo "== starting vde_switch at $sock_dir/vde.ctl"
	"$vde_bin" -d -s "$sock_dir/vde.ctl" -p "$sock_dir/vde.pid" >"$gate_out/vde.log" 2>&1 \
		|| err "vde_switch failed"
	waited=0
	while [ ! -S "$sock_dir/vde.ctl/ctl" ]; do
		sleep 1
		waited=$((waited + 1))
		[ "$waited" -lt 30 ] || err "vde_switch control socket never appeared"
	done
	vde_pid=$(cat "$sock_dir/vde.pid")
	;;
vmnet)
	[ "$(uname -s)" = Darwin ] || err "the vmnet venue is macOS-only"
	export R9_SOCKET_VMNET="${R9_SOCKET_VMNET:-/var/run/socket_vmnet}"
	export R9_SOCKET_VMNET_CLIENT="${R9_SOCKET_VMNET_CLIENT:-${R9_LAUNCH_SOCKET_VMNET_CLIENT:-socket_vmnet_client}}"
	[ -S "$R9_SOCKET_VMNET" ] || err "no socket_vmnet daemon at $R9_SOCKET_VMNET — start it (sudo brew services start socket_vmnet, or the bridged-en0 launchd job)"
	command -v "$R9_SOCKET_VMNET_CLIENT" >/dev/null || err "$R9_SOCKET_VMNET_CLIENT not in PATH"
	;;
slirp-hostfwd)
	;;
*)
	err "unknown cluster link: $link"
	;;
esac

relay_tag=$(jq -r '.relayTag // empty' <<<"$plan_json")
relay_lines() { # relay_lines FILE
	[ -n "$relay_tag" ] || return 0
	sed -nE \
		-e "s/^([ABC]): ok (.*)\$/$relay_tag: stage ok — \\1-\\2/p" \
		-e "s/^([ABC]): TIMEOUT (.*)\$/$relay_tag: TIMEOUT at stage: \\1-\\2/p" \
		-e "s/^([ABC]): EOF (.*)\$/$relay_tag: qemu exited (EOF) at stage: \\1-\\2/p" \
		-e "s/^([ABC]): panic or UART RX loss\$/$relay_tag: kernel panic marker on the wire (\\1)/p" \
		"$1" 2>/dev/null || true
}
# --- optional host-side domctl domain generation ---
keys_dir="$run_dir/keys"
has_domain=$(jq -r 'if .domain != null then "true" else "false" end' <<<"$plan_json")
if [ "$has_domain" = true ]; then
	domctl=$(jq -r '.domctl' <<<"$plan_json")
	[ -x "$domctl" ] || err "domctl missing at $domctl"
	mkdir -p "$keys_dir"
	chmod 700 "$keys_dir"
	dom=$(jq -r '.domain.dom // "mesh"' <<<"$plan_json")
	kid=$(jq -r '.domain.kid // 1' <<<"$plan_json")
	epoch=$(jq -r '.domain.epoch // 1' <<<"$plan_json")
	"$domctl" init-ca "dom=$dom" "kid=$kid" "epoch=$epoch" "out=$keys_dir" "ca_key=$keys_dir/ca.key" \
		>"$keys_dir/ca.out" || err "domctl init-ca failed"
	ca_line=$(grep '^key proto=mesh_ca ' "$keys_dir/ca.out")
	ca_pub=$(printf '%s\n' "$ca_line" | sed -n 's/.* pub=\([0-9a-f]*\).*/\1/p')
	psk=$(tr -d '\n' <"$keys_dir/dom.psk")
	[ -n "$ca_pub" ] && [ -n "$psk" ] || err "domctl init-ca output did not parse"
	printf '%s\n' "$ca_pub" >"$keys_dir/ca.pub"

	while IFS= read -r dnode; do
		dn=$(jq -r '.name' <<<"$dnode")
		dserial=$(jq -r '.serial' <<<"$dnode")
		drole=$(jq -r '.role // "client"' <<<"$dnode")
		duid=$(jq -r '.uid // empty' <<<"$dnode")
		dgroups=$(jq -r '.groups // empty' <<<"$dnode")
		dsign=$(jq -r '.signPub // false' <<<"$dnode")
		dcert=$(jq -r '.emitCertHex // false' <<<"$dnode")

		nout=$("$domctl" gen-node "out=$keys_dir/$dn.key") || err "gen-node $dn failed"
		npub=$(printf '%s\n' "$nout" | sed -n 's/^pub=//p')
		nnode=$(printf '%s\n' "$nout" | sed -n 's/^node=//p')
		[ -n "$npub" ] && [ -n "$nnode" ] || err "gen-node $dn output did not parse"
		printf '%s\n' "$npub" >"$keys_dir/$dn.pub"
		printf '%s\n' "$nnode" >"$keys_dir/$dn.node"
		if [ "$dsign" = true ]; then
			nsign=$("$domctl" sign-pub "priv_file=$keys_dir/$dn.key" | sed -n 's/^sign=//p')
			[ -n "$nsign" ] || err "sign-pub $dn failed"
			printf '%s\n' "$nsign" >"$keys_dir/$dn.sign"
		fi
		ic_args=("dom=$dom" "ca_key=$keys_dir/ca.key" "kid=$kid" "pub=$npub" "serial=$dserial")
		[ -z "$duid" ] || ic_args+=("uid=$duid")
		[ -z "$dgroups" ] || ic_args+=("groups=$dgroups")
		ic_args+=("out_dir=$keys_dir/peers" "priv_file=$keys_dir/$dn.key")
		iout=$("$domctl" issue-cert "${ic_args[@]}") || err "issue-cert $dn failed"
		id_client=$(printf '%s\n' "$iout" | grep '^key proto=mesh_id ')
		id_server=$(printf '%s\n' "$id_client" | sed 's/ role=client / role=server /')
		[ -n "$id_client" ] || err "issue-cert $dn emitted no mesh_id"
		printf '%s\n' "$id_client" >"$keys_dir/$dn.id.client"
		printf '%s\n' "$id_server" >"$keys_dir/$dn.id.server"
		if [ "$drole" = server ]; then
			cp "$keys_dir/$dn.id.server" "$keys_dir/$dn.id"
		else
			cp "$keys_dir/$dn.id.client" "$keys_dir/$dn.id"
		fi
		printf '%s\n' "$iout" | sed -n 's/^cert=//p' >"$keys_dir/$dn.cert"
		[ -s "$keys_dir/$dn.cert" ] || err "issue-cert $dn emitted no cert hex"
		if [ "$dcert" = true ]; then
			cp "$keys_dir/$dn.cert" "$keys_dir/$dn.cert.hex"
		fi
	done < <(jq -c '.domain.nodes[]' <<<"$plan_json")

	# A feed that asks for peer signing must have a signing public key on
	# every named peer; fail generation instead of silently dropping sign=.
	while IFS= read -r fentry; do
		fn=$(jq -r '.key' <<<"$fentry")
		fcfg=$(jq -c '.value' <<<"$fentry")
		if [ "$(jq -r '.peerSign // false' <<<"$fcfg")" = true ]; then
			while IFS= read -r p; do
				[ -n "$p" ] || continue
				if [ ! -s "$keys_dir/$p.sign" ]; then
					err "peerSign=true in feed $fn requires signPub=true for peer $p"
				fi
			done < <(jq -r '(.peers // [])[]' <<<"$fcfg")
		fi
	done < <(jq -c '.domain.feeds | to_entries[]' <<<"$plan_json")

	while IFS= read -r fentry; do
		fn=$(jq -r '.key' <<<"$fentry")
		fcfg=$(jq -c '.value' <<<"$fentry")
		feed_path="$keys_dir/$fn.feed"
		{
			if [ "$(jq -r '.ca // true' <<<"$fcfg")" = true ]; then
				echo "$ca_line"
			fi
			fid=$(jq -r '.id // empty' <<<"$fcfg")
			if [ -n "$fid" ]; then
				cat "$keys_dir/$fid.id"
			fi
			if [ "$(jq -r '.serverId // false' <<<"$fcfg")" = true ]; then
				cat "$keys_dir/$fn.id.server"
			fi
			peer_sign=$(jq -r '.peerSign // false' <<<"$fcfg")
			while IFS= read -r p; do
				[ -n "$p" ] || continue
				pnode=$(cat "$keys_dir/$p.node")
				ppub=$(cat "$keys_dir/$p.pub")
				if [ "$peer_sign" = true ] && [ -f "$keys_dir/$p.sign" ]; then
					psign=$(cat "$keys_dir/$p.sign")
					if [ -s "$keys_dir/$p.cert" ]; then
						pcert=$(cat "$keys_dir/$p.cert")
						echo "key proto=mesh_peer dom=$dom node=$pnode rs=$ppub sign=$psign cert=$pcert !psk=$psk"
					else
						echo "key proto=mesh_peer dom=$dom node=$pnode rs=$ppub sign=$psign !psk=$psk"
					fi
				else
					echo "key proto=mesh_peer dom=$dom node=$pnode rs=$ppub !psk=$psk"
				fi
			done < <(jq -r '(.peers // [])[]' <<<"$fcfg")
			if [ "$(jq -r '.psk // true' <<<"$fcfg")" = true ]; then
				echo "key proto=mesh_peer dom=$dom !psk=$psk"
			fi
			while IFS= read -r rs; do
				[ -n "$rs" ] || continue
				echo "key proto=mesh_crl dom=$dom serials=$rs floor=0"
			done < <(jq -r '(.revokeSerials // [])[]' <<<"$fcfg")
			rev_ref=$(jq -r '.revokeOnRefused // empty' <<<"$fcfg")
			if [ -n "$rev_ref" ] && [ "${R9_MESH_EXPECT:-mounted}" = refused ]; then
				echo "key proto=mesh_crl dom=$dom serials=$rev_ref floor=0"
			fi
		} >"$feed_path"
	done < <(jq -c '.domain.feeds | to_entries[]' <<<"$plan_json")
	chmod 600 "$keys_dir"/*.feed "$keys_dir"/*.key 2>/dev/null || true
	if [ -n "$relay_tag" ]; then
		echo "$relay_tag: stage ok — domain (CA kid=$kid, A serial=1, B serial=2, mode ${R9_MESH_EXPECT:-mounted})"
	fi
fi

# --- prepare every node's firmware artifact and writable disks ---
for idx in $(seq 0 $((node_count - 1))); do
	n_name=$(jq -r ".nodes[$idx].name" <<<"$plan_json")
	n_cap=$(jq -r ".nodes[$idx].captureName" <<<"$plan_json")
	n_plan=$(jq -c ".nodes[$idx].plan" <<<"$plan_json")
	n_dir="$run_dir/nodes/$n_name"
	rm -f "$gate_out/$n_cap" "$gate_out/node-$n_name.out"
	compose_artifact "$n_plan" "$n_dir"
	if [ "$(jq -r .rootMethod <<<"$n_plan")" = fossil ]; then
		disk_copy "$(jq -r .rootImage <<<"$n_plan")" "$(jq -r .rootCopy <<<"$n_plan")" \
			"$(jq -r .persistRoot <<<"$n_plan")" 1
	fi
	while IFS= read -r disk; do
		disk_prepare \
			"$(jq -r '.image // ""' <<<"$disk")" \
			"$(jq -r '.size // ""' <<<"$disk")" \
			"$(jq -r .copy <<<"$disk")" \
			"$(jq -r .persist <<<"$disk")" \
			"$(jq -r .inPlace <<<"$disk")" \
			1
	done < <(jq -c '.disks[]' <<<"$n_plan")
done

# --- launch helper for one node ---
launch_node() { # launch_node IDX
	local idx="$1" n_name n_cap n_dir n_plan
	n_name=$(jq -r ".nodes[$idx].name" <<<"$plan_json")
	n_cap=$(jq -r ".nodes[$idx].captureName" <<<"$plan_json")
	n_plan=$(jq -c ".nodes[$idx].plan" <<<"$plan_json")
	n_dir="$run_dir/nodes/$n_name"
	(
		export R9_RUN_DIR="$run_dir"
		export R9_SOCK_DIR="$sock_dir"
		export R9_GATE_OUT="$gate_out"
		export R9_STOP="$run_dir/stop"
		export R9_KEYS_DIR="$keys_dir"
		export R9_MESH_PORT="$mesh_port"
		export R9_MESH_VENUE="$link"
		if [ -f "$keys_dir/ca.pub" ]; then
			R9_CA_PUB=$(cat "$keys_dir/ca.pub")
			export R9_CA_PUB
		fi
		for j in $(seq 0 $((node_count - 1))); do
			jn=$(jq -r ".nodes[$j].name" <<<"$plan_json")
			jc=$(jq -r ".nodes[$j].captureName" <<<"$plan_json")
			ju=$(tr '[:lower:]' '[:upper:]' <<<"$jn")
			export "R9_${ju}_LOG=$gate_out/$jc"
			if [ -f "$keys_dir/$jn.node" ]; then
				jnv=$(cat "$keys_dir/$jn.node")
				export "R9_${ju}_NODE=$jnv"
			fi
			if [ -f "$keys_dir/$jn.feed" ]; then
				export "R9_${ju}_FEED=$keys_dir/$jn.feed"
			fi
		done
		while IFS= read -r kv; do
			[ -n "$kv" ] || continue
			ek=$(jq -r '.key' <<<"$kv")
			ev=$(jq -r '.value' <<<"$kv")
			export "$ek=$ev"
		done < <(jq -c '.nodeEnv | to_entries[]' <<<"$n_plan")
		exec expect "$R9_LAUNCH_PRELUDE" "$n_dir" "$gate_out/$n_cap" 1
	) >"$gate_out/node-$n_name.out" 2>&1
}

# --- orchestrate nodes in order ---
declare -a node_rc=()
for idx in $(seq 0 $((node_count - 1))); do
	node_rc[idx]=0
done
bg_indices=()
failed_early=0

i=0
while [ "$i" -lt "$node_count" ]; do
	n_name=$(jq -r ".nodes[$i].name" <<<"$plan_json")
	n_bg=$(jq -r ".nodes[$i].background" <<<"$plan_json")
	n_pg=$(jq -r ".nodes[$i].parallelGroup // empty" <<<"$plan_json")
	n_cap=$(jq -r ".nodes[$i].captureName" <<<"$plan_json")

	if [ "$n_bg" = true ]; then
		r_file=$(jq -r ".nodes[$i].readyFile // empty" <<<"$plan_json")
		r_grep=$(jq -r ".nodes[$i].readyGrep // empty" <<<"$plan_json")
		r_to=$(jq -r ".nodes[$i].readyTimeout // 600" <<<"$plan_json")
		echo "== r9-vm: $series node $n_name (background) — capture $gate_out/$n_cap"
		launch_node "$i" &
		pid=$!
		bg_pids+=("$pid")
		bg_indices+=("$i")
		waited=0
		while :; do
			ready_ok=1
			if [ -n "$r_file" ] && [ ! -f "$run_dir/$r_file" ]; then
				ready_ok=0
			fi
			if [ "$ready_ok" -eq 1 ] && [ -n "$r_grep" ] && ! grep -q "$r_grep" "$gate_out/$n_cap" 2>/dev/null; then
				ready_ok=0
			fi
			[ "$ready_ok" -eq 1 ] && break
			if ! kill -0 "$pid" 2>/dev/null; then
				wait "$pid" || node_rc[i]=$?
				relay_lines "$gate_out/node-$n_name.out"
				tail -n 40 "$gate_out/node-$n_name.out" >&2 || true
				err "$series: node $n_name exited before ready (capture: $gate_out/$n_cap, driver: $gate_out/node-$n_name.out)"
			fi
			if [ "$waited" -ge "$r_to" ]; then
				relay_lines "$gate_out/node-$n_name.out"
				tail -n 40 "$gate_out/node-$n_name.out" >&2 || true
				err "$series: node $n_name startup exceeded ${r_to}s (capture: $gate_out/$n_cap)"
			fi
			sleep 1
			waited=$((waited + 1))
		done
		i=$((i + 1))
	elif [ -n "$n_pg" ]; then
		grp_pids=()
		grp_indices=()
		while [ "$i" -lt "$node_count" ] && [ "$(jq -r ".nodes[$i].parallelGroup // empty" <<<"$plan_json")" = "$n_pg" ]; do
			gn=$(jq -r ".nodes[$i].name" <<<"$plan_json")
			gc=$(jq -r ".nodes[$i].captureName" <<<"$plan_json")
			echo "== r9-vm: $series node $gn (parallel:$n_pg) — capture $gate_out/$gc"
			launch_node "$i" &
			grp_pids+=("$!")
			grp_indices+=("$i")
			i=$((i + 1))
		done
		for gi in $(seq 0 $((${#grp_pids[@]} - 1))); do
			set +e
			wait "${grp_pids[$gi]}"
			grc=$?
			set -e
			node_rc[${grp_indices[$gi]}]=$grc
			[ "$grc" -eq 0 ] || failed_early=1
		done
	else
		echo "== r9-vm: $series node $n_name (foreground) — capture $gate_out/$n_cap"
		set +e
		launch_node "$i"
		frc=$?
		set -e
		node_rc[i]=$frc
		[ "$frc" -eq 0 ] || failed_early=1
		i=$((i + 1))
	fi
done

# Stop background nodes and collect their exit codes.
touch "$run_dir/stop"
if [ "${#bg_pids[@]}" -gt 0 ]; then
	for bi in $(seq 0 $((${#bg_pids[@]} - 1))); do
		set +e
		wait "${bg_pids[$bi]}"
		brc=$?
		set -e
		node_rc[${bg_indices[$bi]}]=$brc
		[ "$brc" -eq 0 ] || failed_early=1
	done
fi

# Relay stage lines (e.g. smoke-r9-auth-x64).
for idx in $(seq 0 $((node_count - 1))); do
	n_name=$(jq -r ".nodes[$idx].name" <<<"$plan_json")
	relay_lines "$gate_out/node-$n_name.out"
done

if [ "$failed_early" -ne 0 ]; then
	for idx in $(seq 0 $((node_count - 1))); do
		if [ "${node_rc[$idx]}" -ne 0 ]; then
			n_name=$(jq -r ".nodes[$idx].name" <<<"$plan_json")
			n_cap=$(jq -r ".nodes[$idx].captureName" <<<"$plan_json")
			echo "== r9-vm: node $n_name failed (rc=${node_rc[$idx]}, capture: $gate_out/$n_cap, driver: $gate_out/node-$n_name.out)" >&2
			tail -n 40 "$gate_out/node-$n_name.out" >&2 || true
		fi
	done
	err "$series FAILED (captures under $gate_out)"
fi

# --- post-run whole-cluster capture checks ---
while IFS= read -r chk; do
	[ -n "$chk" ] || continue
	cfile=$(jq -r '.file' <<<"$chk")
	cgrep=$(jq -r '.grep // empty' <<<"$chk")
	cngrep=$(jq -r '.notGrep // empty' <<<"$chk")
	cmsg=$(jq -r '.message' <<<"$chk")
	if [ -n "$cgrep" ]; then
		grep -q -- "$cgrep" "$gate_out/$cfile" || err "$series: $cmsg (capture: $gate_out/$cfile)"
	fi
	if [ -n "$cngrep" ]; then
		if grep -q -- "$cngrep" "$gate_out/$cfile"; then
			err "$series: $cmsg (capture: $gate_out/$cfile)"
		fi
	fi
done < <(jq -c '.postChecks[]' <<<"$plan_json")

marker=$(jq -r '.passMarker' <<<"$plan_json")
marker_ref=$(jq -r '.passMarkerRefused // empty' <<<"$plan_json")
if [ "${R9_MESH_EXPECT:-}" = refused ] && [ -n "$marker_ref" ]; then
	marker="$marker_ref"
fi
echo "$marker"
