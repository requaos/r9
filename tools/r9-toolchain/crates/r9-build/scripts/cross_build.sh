#!/bin/sh
# Cross-build r9-build itself for aarch64-unknown-r9 and x86_64-unknown-r9
# using the pinned r9 target specs, the libstd_r9 overlay, rust-lld and the
# user linker scripts.  Writes only under target/gates/selfhost-p2b/ (or
# R9_CROSS_OUT); never modifies source or upstream checkouts.
#
# Usage (inside the root devshell):
#   nix develop -c sh tools/r9-toolchain/crates/r9-build/scripts/cross_build.sh
set -eu

SELF_DIR=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
ROOT=$(CDPATH= cd -- "$SELF_DIR/../../../../.." && pwd)
OUT=${R9_CROSS_OUT:-$ROOT/target/gates/selfhost-p2b}
mkdir -p "$OUT"

command -v rustc >/dev/null 2>&1 || { echo "rustc not on PATH (enter the root devshell)" >&2; exit 2; }
command -v cargo >/dev/null 2>&1 || { echo "cargo not on PATH (enter the root devshell)" >&2; exit 2; }

SYSROOT=$(rustc --print sysroot)
OVERLAY="$OUT/overlay/library"
echo "== applying libstd_r9 overlay to a copy of $SYSROOT/lib/rustlib/src/rust/library"
mkdir -p "$OUT/overlay-helper"
cp "$ROOT/xtask/src/std_overlay.rs" "$OUT/overlay-helper/std_overlay.rs"
cat >"$OUT/overlay-helper/main.rs" <<'EOF'
mod std_overlay;
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let src = std_overlay::library_src(std::path::Path::new(&args[1]));
    std_overlay::apply(
        &src,
        std::path::Path::new(&args[2]),
        std::path::Path::new(&args[3]),
    )
    .expect("apply libstd_r9 overlay");
}
EOF
rustc --edition 2024 -O "$OUT/overlay-helper/main.rs" -o "$OUT/overlay-helper/apply"
"$OUT/overlay-helper/apply" "$SYSROOT" "$OVERLAY" "$ROOT/sys/src/libstd_r9/overlay/files"

echo "== building r9-elfcheck"
CARGO_TARGET_DIR="$OUT/elfcheck-target" \
	cargo build --manifest-path "$ROOT/tools/r9-toolchain/crates/r9-elfcheck/Cargo.toml" --quiet
ELFCHECK="$OUT/elfcheck-target/debug/r9-elfcheck"
[ -x "$ELFCHECK" ] || { echo "r9-elfcheck missing at $ELFCHECK" >&2; exit 2; }

for arch in aarch64 x86_64; do
	spec="$ROOT/tools/r9-toolchain/specs/$arch-unknown-r9.json"
	ld="$ROOT/sys/src/libstd_r9/ld/$arch-r9-user.ld"
	target_dir="$OUT/target-$arch"
	echo "== cross-building r9-build for $arch-unknown-r9"
	__CARGO_TESTS_ONLY_SRC_ROOT="$OVERLAY" \
	CARGO_TARGET_DIR="$target_dir" \
	cargo rustc --quiet \
		--manifest-path "$ROOT/tools/r9-toolchain/crates/r9-build/Cargo.toml" \
		--bin r9-build \
		--target "$spec" \
		-Zbuild-std=std,panic_abort \
		-Zbuild-std-features=compiler-builtins-mem \
		-- -Clink-arg="-T$ld"
	built="$target_dir/$arch-unknown-r9/debug/r9-build"
	[ -f "$built" ] || { echo "missing cross-built binary: $built" >&2; exit 1; }
	artifact_dir="$OUT/artifacts/$arch"
	mkdir -p "$artifact_dir"
	artifact="$artifact_dir/r9-build"
	cp "$built" "$artifact"
	log="$OUT/elfcheck-$arch.log"
	"$ELFCHECK" --deny-warnings "$artifact" | tee "$log"
done

echo "== cross-build artifacts under $OUT/artifacts"
