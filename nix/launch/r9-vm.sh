# shellcheck shell=bash
# r9-vm — the launcher (LB-3, wave-3-image-venue-launcher.md Task 2).
#
#   r9-vm [--arch <arch>] [--set venue.<field>=<value>]... [--boot <n>]
#         [--run-dir <dir>] [--print] <configuration.nix>
#
# Boots an r9 configuration on its venue.  The configuration is a node
# module, or { node = <node module>; venue = <nix/launch/venue.nix's
# options>; }.  Its launch plan is composed in Nix (nix/launch/plan.nix) and
# evaluated on the host — a configuration is a run-time argument — against the
# flake in the working directory: the kernel of its profile, its initrd and
# the ISO builder are that flake's packages, built by name.  The plan is
# written to a run directory (plan.json, plan.tcl, qemu.argv, bootargs,
# require.list); what the firmware loads is composed there; and each boot is
# driven by the prelude (nix/launch/prelude.expect) through the series' tail.
#
# Without --boot, the series' boots run in order over one run directory;
# with it, that boot alone.  The root disk is a fresh copy of the image each
# boot unless the venue says persistRoot.  Run from the checkout, or name the
# flake in R9_LAUNCH_FLAKE.
#
# The environment overrides the gates' scripts read today set the venue's
# fields: R9_ACCEL, R9_CPU, R9_SMP, R9_MEM, R9_QEMU_ARGV, R9_ISO_APPEND,
# R9_REQUIRE, R9_UEFI, R9_GPU_DEVICE, R9_GPU_DISPLAY, R9_GPU_HOSTMEM,
# R9_XRES, R9_YRES, R9_AUDIODEV.  R9_ROOT (default .) is where target/gates/
# goes; R9_GATE_OUT overrides the series' directory under it.
#
# --print writes the plan and QEMU's arguments to the run directory and
# stops: nothing boots.
#
# Built by nix/launch/vm.nix, which sets R9_LAUNCH_PLAN (the plan's entry
# file, a function of the flake's lib and of the flake itself),
# R9_LAUNCH_LIB (the flake's nixpkgs, for its lib), and R9_LAUNCH_PRELUDE
# (the prelude).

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
# Each entry is <field>=<value>, and a value is JSON when it parses as JSON
# and text otherwise.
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
# Its supply is the flake's packages, by name: the flake in the working
# directory (R9_LAUNCH_FLAKE) — where every gate runs, and where `nix run
# .#r9-vm` built this launcher.  A path it may be too; as `.` does for nix
# itself, a path in a git repository is its git tree (the tracked files
# alone) and any other path is a plain one.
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

# --- what the plan names of the supply, built and nothing more ---
# The kernel of the configuration's profile, its initrd, the ISO builder where
# one boots from an ISO: attributes of the flake (the plan's build), each
# built unless the store has it.  What comes out must be the paths the plan
# carries (buildPaths): else the tree moved between the plan's evaluation and
# this one, and the plan is not this flake's.  With --print nothing is built:
# the plan alone is wanted.
if [ "$print" -eq 0 ]; then
	installs=()
	while IFS= read -r name; do
		installs+=("$R9_LAUNCH_FLAKE#$name")
	done < <(jq -r '.build[]' <<<"$plan_json")
	[ "${#installs[@]}" -eq 0 ] || {
		built=$(nix build --no-link --print-out-paths "${installs[@]}") ||
			err "the plan's supply did not build: ${installs[*]}"
		if [ "$(sort <<<"$built")" != "$(jq -r '.buildPaths[]' <<<"$plan_json" | sort)" ]; then
			err "the supply built from $R9_LAUNCH_FLAKE is not the plan's — the tree moved under the run; run again"
		fi
	}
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
# The plan's place-holders — the run directory, the run tag — are this
# run's from here on.
plan_json=$(sed -e "s|@RUN_DIR@|$run_dir|g" -e "s|@RUN_TAG@|$tag|g" <<<"$plan_json")
printf '%s\n' "$plan_json" >"$run_dir/plan.json"
jq -r '.argv[]' <<<"$plan_json" >"$run_dir/qemu.argv"
jq -r 'to_entries[]
	| select((.value | type) == "string" or (.value | type) == "number" or (.value | type) == "boolean" or .value == null)
	| "set plan(\(.key)) \(.value | tojson)"' <<<"$plan_json" >"$run_dir/plan.tcl"
jq -r '.require[]' <<<"$plan_json" >"$run_dir/require.list"
jq -r '.artifact.append // .artifact.bootargs // ""' <<<"$plan_json" >"$run_dir/bootargs"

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

# --- what the firmware loads ---
kind=$(jq -r .artifact.kind <<<"$plan_json")
case "$kind" in
iso)
	builder=$(jq -r .artifact.builder <<<"$plan_json")
	append=$(jq -r .artifact.append <<<"$plan_json")
	append_args=()
	[ -z "$append" ] || append_args=("--append=$append")
	efi_args=()
	[ "$(jq -r .artifact.efi <<<"$plan_json")" = true ] && efi_args+=(--efi)
	"$builder" "$(jq -r .artifact.kernel <<<"$plan_json")" "$run_dir/boot" \
		${efi_args[@]+"${efi_args[@]}"} ${append_args[@]+"${append_args[@]}"} \
		"$(jq -r .artifact.initrd <<<"$plan_json")" bootfs.paq \
		|| err "the iso-builder failed"
	[ -s "$run_dir/boot/boot.iso" ] || err "no $run_dir/boot/boot.iso"
	;;
dtb)
	# The DTB with the initrd's cells and the boot string in /chosen.
	initrd=$(jq -r .artifact.initrd <<<"$plan_json")
	dtb="$run_dir/virt-patched.dtb"
	cp "$(jq -r .artifact.dtbSource <<<"$plan_json")" "$dtb"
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
	fdtput -t s "$dtb" /chosen bootargs "$(cat "$run_dir/bootargs")" \
		|| err "fdtput bootargs failed"
	;;
*) err "artifact kind $kind: want iso or dtb" ;;
esac

# --- the boots ---
# A root the venue boots in place (venue.rootInPlace) is the kept disk
# itself: seeded from the image the plan built when it does not exist yet,
# and written by every boot.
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
# A disk is a file in the run directory: a fresh copy of its image each
# boot, or the run's one copy when the venue says it persists.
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
