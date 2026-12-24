#!/usr/bin/env bash
# Offline host checks for the board-only SmolLM3 GGUF artifact.
set -euo pipefail

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/../.." && pwd)
manifest="$script_dir/smollm3-q8_0.manifest.json"
installer="$script_dir/install-smollm3.sh"
readme="$repo_root/docs/orangepi5pro-native-llm/README.md"
flake="$repo_root/flake.nix"

work=$(mktemp -d "${TMPDIR:-/tmp}/r9-model-check.XXXXXX")
cleanup() { rm -rf -- "$work"; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

pass() { echo "ok - $*"; }
fail() { echo "FAIL - $*" >&2; exit 1; }

manifest_get() {
  local key=$1
  sed -n "s/^[[:space:]]*\"$key\"[[:space:]]*:[[:space:]]*\"\{0,1\}\([^\",]*\)\"\{0,1\},\{0,1\}[[:space:]]*\$/\1/p" "$manifest" | head -n 1
}

sha256_file() {
  local file=$1 out
  if command -v sha256sum >/dev/null 2>&1; then
    out=$(sha256sum "$file")
  elif command -v shasum >/dev/null 2>&1; then
    out=$(shasum -a 256 "$file")
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$file" | sed 's/^.*= //'
    return 0
  else
    fail "no SHA-256 tool available"
  fi
  printf '%s\n' "${out%% *}"
}

file_mode() {
  if stat -c '%a' "$1" >/dev/null 2>&1; then
    stat -c '%a' "$1"
  else
    stat -f '%Lp' "$1"
  fi
}

file_inode() {
  if stat -c '%i' "$1" >/dev/null 2>&1; then
    stat -c '%i' "$1"
  else
    stat -f '%i' "$1"
  fi
}

make_board_root() {
  local root=$1 model=${2-}
  mkdir -p "$root/sys/firmware/devicetree/base"
  if [ -n "$model" ]; then
    printf '%s\0' "$model" > "$root/sys/firmware/devicetree/base/model"
  fi
}

write_test_manifest() {
  local path=$1 size=$2 sha=$3
  cat > "$path" <<EOF
{
  "schema": "r9.model-artifact.v1",
  "name": "SmolLM3-3B-GGUF",
  "file": "SmolLM3-Q8_0.gguf",
  "repository": "https://huggingface.co/ggml-org/SmolLM3-3B-GGUF",
  "revision": "4965cb60b150737b68a0408c36aeefb65078f894",
  "url": "https://huggingface.co/ggml-org/SmolLM3-3B-GGUF/resolve/4965cb60b150737b68a0408c36aeefb65078f894/SmolLM3-Q8_0.gguf",
  "size_bytes": $size,
  "sha256": "$sha",
  "license": "Apache-2.0",
  "canonical_path": "/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf"
}
EOF
}

echo "== manifest identity and data-only checks"
[ -f "$manifest" ] || fail "manifest missing: $manifest"
[ -f "$readme" ] || fail "README missing: $readme"

expected_repo="https://huggingface.co/ggml-org/SmolLM3-3B-GGUF"
expected_revision="4965cb60b150737b68a0408c36aeefb65078f894"
expected_file="SmolLM3-Q8_0.gguf"
expected_size="3275574624"
expected_sha="8aa8cc74656137174a1988d993b00828e65a86fd68773412b632a75aa1373248"
expected_license="Apache-2.0"
expected_canonical="/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf"
expected_url="$expected_repo/resolve/$expected_revision/$expected_file"

actual_repo=$(manifest_get repository)
actual_revision=$(manifest_get revision)
actual_file=$(manifest_get file)
actual_size=$(manifest_get size_bytes)
actual_sha=$(manifest_get sha256)
actual_license=$(manifest_get license)
actual_canonical=$(manifest_get canonical_path)
actual_url=$(manifest_get url)

[ "$actual_repo" = "$expected_repo" ] || fail "manifest repository mismatch: $actual_repo"
[ "$actual_revision" = "$expected_revision" ] || fail "manifest revision mismatch: $actual_revision"
[ "$actual_file" = "$expected_file" ] || fail "manifest file mismatch: $actual_file"
[ "$actual_size" = "$expected_size" ] || fail "manifest size mismatch: $actual_size"
[ "$actual_sha" = "$expected_sha" ] || fail "manifest sha256 mismatch: $actual_sha"
[ "$actual_license" = "$expected_license" ] || fail "manifest license mismatch: $actual_license"
[ "$actual_canonical" = "$expected_canonical" ] || fail "manifest canonical path mismatch: $actual_canonical"
[ "$actual_url" = "$expected_url" ] || fail "manifest URL mismatch: $actual_url"

grep -Fq "$expected_repo" "$readme" || fail "README does not pin repository"
grep -Fq "$expected_revision" "$readme" || fail "README does not pin revision"
grep -Fq "$expected_file" "$readme" || fail "README does not name file"
grep -Fq "3,275,574,624 bytes" "$readme" || fail "README does not pin size"
grep -Fq "$expected_sha" "$readme" || fail "README does not pin sha256"
grep -Fq "$expected_license" "$readme" || fail "README does not pin license"
grep -Fq "$expected_canonical" "$readme" || fail "README does not pin canonical path"

if grep -Eiq 'fetchurl|fetchzip|fetchgit|fetchTarball|fetchFromGitHub|builtins\.fetch|/nix/store' "$manifest"; then
  fail "manifest contains a Nix fetcher or store path"
fi
if grep -Eq 'builtins\.|derivation|import |pkgs\.|stdenv|let[[:space:]]+in' "$manifest"; then
  fail "manifest contains executable Nix expressions instead of pure data"
fi
if command -v nix >/dev/null 2>&1; then
  nix eval --offline --impure --json --expr "builtins.fromJSON (builtins.readFile \"$manifest\")" >/dev/null 2>&1 \
    || fail "manifest is not valid JSON"
fi
pass "manifest matches README identity and is pure data"

echo "== static flake and installer checks (no host model fetch)"
[ -f "$flake" ] || fail "flake.nix missing: $flake"
if grep -Eq 'fetchurl|fetchzip|fetchgit|fetchTarball|fetchFromGitHub|builtins\.fetch' "$flake"; then
  fail "flake.nix contains a Nix fetcher"
fi
if grep -Eq 'huggingface\.co|ggml-org|SmolLM3-Q8_0\.gguf|SmolLM3-3B-GGUF' "$flake"; then
  fail "flake.nix references the model source or file"
fi
grep -Fq 'r9-install-smollm3' "$flake" || fail "flake.nix does not expose the installer"
pass "flake.nix exposes the installer without a model fetch or model URL"
if [ -f "$installer" ]; then
  if grep -Eq 'fetchurl|fetchzip|fetchgit|fetchTarball|fetchFromGitHub|builtins\.fetch' "$installer"; then
    fail "installer references a Nix fetcher"
  fi
  if grep -Eq 'huggingface\.co|ggml-org' "$installer"; then
    fail "installer hardcodes the model URL instead of reading the manifest"
  fi
fi
pass "installer static checks"

echo "== installer positive test"
[ -x "$installer" ] || fail "installer missing or not executable: $installer"

fixture="$work/fixture.gguf"
printf 'r9 synthetic SmolLM3 GGUF fixture; not a real model\n' > "$fixture"
fixture_size=$(wc -c < "$fixture" | tr -d '[:space:]')
fixture_sha=$(sha256_file "$fixture")
ok_manifest="$work/test-ok.manifest.json"
write_test_manifest "$ok_manifest" "$fixture_size" "$fixture_sha"

stub_bin="$work/bin"
mkdir -p "$stub_bin"
cat > "$stub_bin/curl" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
out=""
url=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o|--output)
      [ "$#" -ge 2 ] || exit 2
      out="$2"
      shift 2
      ;;
    --output=*)
      out="${1#--output=}"
      shift
      ;;
    --proto)
      shift 2
      ;;
    --fail|--location|--silent|--show-error|-f|-L|-s|-S|--*)
      shift
      ;;
    *)
      url="$1"
      shift
      ;;
  esac
done
[ -n "$out" ] || { echo "stub curl: missing --output" >&2; exit 2; }
if [ -n "${R9_TEST_CURL_LOG:-}" ]; then
  printf '%s\n' "$url" >> "$R9_TEST_CURL_LOG"
fi
if [ -n "${R9_TEST_CURL_FAIL:-}" ]; then
  echo "stub curl: injected download failure" >&2
  exit 22
fi
[ -n "${R9_TEST_CURL_FIXTURE:-}" ] || { echo "stub curl: no fixture configured" >&2; exit 3; }
cp "$R9_TEST_CURL_FIXTURE" "$out"
STUB
chmod +x "$stub_bin/curl"

positive_root="$work/positive-root"
make_board_root "$positive_root" "Xunlong Orange Pi 5 Pro"
curl_log="$work/positive-curl.log"
if ! env R9_MODEL_MANIFEST="$ok_manifest" \
  R9_TEST_CURL_FIXTURE="$fixture" \
  R9_TEST_CURL_LOG="$curl_log" \
  PATH="$stub_bin:$PATH" \
  "$installer" --root "$positive_root" >"$work/positive.out" 2>"$work/positive.err"; then
  cat "$work/positive.out" "$work/positive.err" >&2
  fail "positive install failed"
fi

models_dir="$positive_root/var/lib/r9-infer/models"
dest="$models_dir/SmolLM3-Q8_0.gguf"
meta="$dest.meta.json"
[ -f "$dest" ] || fail "canonical GGUF not installed"
cmp -s "$fixture" "$dest" || fail "installed GGUF content differs from fixture"
[ -f "$meta" ] || fail "metadata sidecar not installed"
[ "$(file_mode "$models_dir")" = "755" ] || fail "model directory mode is not 0755"
[ "$(file_mode "$dest")" = "644" ] || fail "model file mode is not 0644"
[ "$(file_mode "$meta")" = "644" ] || fail "metadata file mode is not 0644"
[ "$(find "$models_dir" -maxdepth 1 -type f -name '*.gguf' | wc -l | tr -d '[:space:]')" = "1" ] \
  || fail "model directory does not hold exactly one GGUF"
[ "$(find "$models_dir" -maxdepth 1 -type f | wc -l | tr -d '[:space:]')" = "2" ] \
  || fail "unexpected extra files in model directory"
[ ! -e "$curl_log" ] && fail "curl stub was not invoked" || true
[ "$(cat "$curl_log")" = "$expected_url" ] || fail "installer fetched the wrong URL"
grep -Fq "\"source_url\": \"$expected_url\"" "$meta" || fail "metadata missing source_url"
grep -Fq "\"repository\": \"$expected_repo\"" "$meta" || fail "metadata missing repository"
grep -Fq "\"revision\": \"$expected_revision\"" "$meta" || fail "metadata missing revision"
grep -Fq "\"size_bytes\": $fixture_size" "$meta" || fail "metadata missing size_bytes"
grep -Fq "\"sha256\": \"$fixture_sha\"" "$meta" || fail "metadata missing sha256"
grep -Fq "\"license\": \"$expected_license\"" "$meta" || fail "metadata missing license"
pass "positive install verifies, installs atomically, and writes metadata"

echo "== negative tests"
expect_fail() {
  local name=$1 root=$2
  shift 2
  local out="$work/$name.out" err="$work/$name.err" rc=0
  env "$@" "$installer" --root "$root" >"$out" 2>"$err" || rc=$?
  if [ "$rc" -eq 0 ]; then
    cat "$out" "$err" >&2
    fail "$name: installer unexpectedly succeeded"
  fi
  printf '%s\n' "$err"
}

wrong_board_root="$work/wrong-board-root"
make_board_root "$wrong_board_root" "Raspberry Pi 4 Model B"
wrong_board_err=$(expect_fail wrong-board "$wrong_board_root" \
  R9_MODEL_MANIFEST="$ok_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$wrong_board_err" | grep -Eiq 'board|Orange Pi' || fail "wrong-board error does not identify board mismatch"
[ ! -e "$wrong_board_root/var/lib/r9-infer/models" ] || fail "wrong-board run created model directory"
[ ! -e "$wrong_board_root/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf.meta.json" ] || fail "wrong-board run created metadata"
pass "wrong board model fails closed without download"

near_board_root="$work/near-board-root"
make_board_root "$near_board_root" "Orange Pi 5"
near_board_err=$(expect_fail near-board "$near_board_root" \
  R9_MODEL_MANIFEST="$ok_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$near_board_err" | grep -Eiq 'board|Orange Pi' || fail "near-board error does not identify board mismatch"
[ ! -e "$near_board_root/var/lib/r9-infer/models" ] || fail "near-board run created model directory"
pass "near-board model string fails closed"

missing_board_root="$work/missing-board-root"
mkdir -p "$missing_board_root"
missing_board_err=$(expect_fail missing-board "$missing_board_root" \
  R9_MODEL_MANIFEST="$ok_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$missing_board_err" | grep -Eiq 'board|device-tree' || fail "missing-board error does not identify board identity"
pass "missing device-tree model fails closed"

wrong_size_root="$work/wrong-size-root"
make_board_root "$wrong_size_root" "Orange Pi 5 Pro"
wrong_size_manifest="$work/test-wrong-size.manifest.json"
write_test_manifest "$wrong_size_manifest" "$((fixture_size + 1))" "$fixture_sha"
wrong_size_err=$(expect_fail wrong-size "$wrong_size_root" \
  R9_MODEL_MANIFEST="$wrong_size_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$wrong_size_err" | grep -Eiq 'size' || fail "wrong-size error does not mention size"
ws_dir="$wrong_size_root/var/lib/r9-infer/models"
[ ! -e "$ws_dir/SmolLM3-Q8_0.gguf" ] || fail "wrong-size run installed canonical GGUF"
[ ! -e "$ws_dir/SmolLM3-Q8_0.gguf.meta.json" ] || fail "wrong-size run installed metadata"
[ -z "$(find "$ws_dir" -maxdepth 1 -type f -print -quit 2>/dev/null)" ] || fail "wrong-size run left temporary files"
pass "wrong byte size fails and cleans up"

wrong_sha_root="$work/wrong-sha-root"
make_board_root "$wrong_sha_root" "Orange Pi 5 Pro"
wrong_sha_manifest="$work/test-wrong-sha.manifest.json"
bad_sha="0000000000000000000000000000000000000000000000000000000000000000"
write_test_manifest "$wrong_sha_manifest" "$fixture_size" "$bad_sha"
wrong_sha_err=$(expect_fail wrong-sha "$wrong_sha_root" \
  R9_MODEL_MANIFEST="$wrong_sha_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$wrong_sha_err" | grep -Eiq 'sha|checksum|hash' || fail "wrong-sha error does not mention hash"
wsha_dir="$wrong_sha_root/var/lib/r9-infer/models"
[ ! -e "$wsha_dir/SmolLM3-Q8_0.gguf" ] || fail "wrong-sha run installed canonical GGUF"
[ ! -e "$wsha_dir/SmolLM3-Q8_0.gguf.meta.json" ] || fail "wrong-sha run installed metadata"
[ -z "$(find "$wsha_dir" -maxdepth 1 -type f -print -quit 2>/dev/null)" ] || fail "wrong-sha run left temporary files"
pass "wrong SHA-256 fails and cleans up"

curl_fail_root="$work/curl-fail-root"
make_board_root "$curl_fail_root" "Orange Pi 5 Pro"
curl_fail_err=$(expect_fail curl-fail "$curl_fail_root" \
  R9_MODEL_MANIFEST="$ok_manifest" R9_TEST_CURL_FAIL=1 PATH="$stub_bin:$PATH")
printf '%s\n' "$curl_fail_err" | grep -Eiq 'download|curl' || fail "curl failure error does not mention download"
cf_dir="$curl_fail_root/var/lib/r9-infer/models"
[ ! -e "$cf_dir/SmolLM3-Q8_0.gguf" ] || fail "curl-failure run installed canonical GGUF"
[ -z "$(find "$cf_dir" -maxdepth 1 -type f -print -quit 2>/dev/null)" ] || fail "curl-failure run left temporary files"
pass "download failure cleans up temporary file"

nix_store_root="/nix/store/r9-model-check-refused-$$"
nix_store_err=$(expect_fail nix-store "$nix_store_root" \
  R9_MODEL_MANIFEST="$ok_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$nix_store_err" | grep -Eiq '/nix/store|nix store' || fail "nix-store error does not mention /nix/store"
[ ! -e "$nix_store_root/var/lib/r9-infer/models" ] || fail "nix-store refusal wrote under /nix/store"
pass "destination under /nix/store is refused"

fake_nix_root="$work/nix/store/fake-root"
make_board_root "$fake_nix_root" "Xunlong Orange Pi 5 Pro"
fake_nix_err=$(expect_fail fake-nix-store "$fake_nix_root" \
  R9_MODEL_MANIFEST="$ok_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$fake_nix_err" | grep -Eiq '/nix/store|nix store' || fail "fake nix-store error does not mention /nix/store"
[ ! -e "$fake_nix_root/var/lib/r9-infer/models" ] || fail "fake nix-store refusal created model directory"
pass "rooted destination inside a nix/store path is refused"

second_gguf_root="$work/second-gguf-root"
make_board_root "$second_gguf_root" "Orange Pi 5 Pro"
second_models="$second_gguf_root/var/lib/r9-infer/models"
mkdir -p "$second_models"
other_gguf="$second_models/Other-Q4_K_M.gguf"
printf 'other synthetic gguf\n' > "$other_gguf"
second_log="$work/second-gguf-curl.log"
second_err=$(expect_fail second-gguf "$second_gguf_root" \
  R9_MODEL_MANIFEST="$ok_manifest" R9_TEST_CURL_FIXTURE="$fixture" R9_TEST_CURL_LOG="$second_log" PATH="$stub_bin:$PATH")
printf '%s\n' "$second_err" | grep -Eiq 'GGUF|model' || fail "second-GGUF error does not mention GGUF/model"
[ ! -e "$second_models/SmolLM3-Q8_0.gguf" ] || fail "second-GGUF run installed canonical GGUF"
[ ! -e "$second_models/SmolLM3-Q8_0.gguf.meta.json" ] || fail "second-GGUF run installed metadata"
[ -f "$other_gguf" ] && grep -Fq 'other synthetic gguf' "$other_gguf" || fail "second-GGUF run modified other model"
[ ! -e "$second_log" ] || fail "second-GGUF run downloaded before refusing"
[ -z "$(find "$second_models" -maxdepth 1 -type f -name '*tmp*' -print -quit)" ] || fail "second-GGUF run left temporary files"
pass "second GGUF is refused before download"

replace_root="$work/replace-root"
make_board_root "$replace_root" "Xunlong Orange Pi 5 Pro"
replace_log="$work/replace-curl.log"
if ! env R9_MODEL_MANIFEST="$ok_manifest" \
  R9_TEST_CURL_FIXTURE="$fixture" \
  R9_TEST_CURL_LOG="$replace_log" \
  PATH="$stub_bin:$PATH" \
  "$installer" --root "$replace_root" >"$work/replace1.out" 2>"$work/replace1.err"; then
  cat "$work/replace1.out" "$work/replace1.err" >&2
  fail "replace setup install failed"
fi
replace_dest="$replace_root/var/lib/r9-infer/models/SmolLM3-Q8_0.gguf"
replace_meta="$replace_dest.meta.json"
chmod 0644 "$replace_dest"
printf 'stale model bytes that must be replaced\n' > "$replace_dest"
chmod 0444 "$replace_dest"
printf 'stale metadata\n' > "$replace_meta"
old_inode=$(file_inode "$replace_dest")
if ! env R9_MODEL_MANIFEST="$ok_manifest" \
  R9_TEST_CURL_FIXTURE="$fixture" \
  R9_TEST_CURL_LOG="$replace_log" \
  PATH="$stub_bin:$PATH" \
  "$installer" --root "$replace_root" >"$work/replace2.out" 2>"$work/replace2.err"; then
  cat "$work/replace2.out" "$work/replace2.err" >&2
  fail "replacement install failed"
fi
cmp -s "$fixture" "$replace_dest" || fail "replacement did not install fixture atomically"
[ "$(file_mode "$replace_dest")" = "644" ] || fail "replacement did not restore 0644 mode"
[ "$(file_inode "$replace_dest")" != "$old_inode" ] || fail "replacement rewrote the existing inode instead of renaming"
grep -Fq "\"sha256\": \"$fixture_sha\"" "$replace_meta" || fail "replacement metadata was not refreshed"
[ "$(find "$replace_root/var/lib/r9-infer/models" -maxdepth 1 -type f -name '*.gguf' | wc -l | tr -d '[:space:]')" = "1" ] \
  || fail "replacement left multiple GGUFs"
[ -z "$(find "$replace_root/var/lib/r9-infer/models" -maxdepth 1 -type f -name '*tmp*' -print -quit)" ] \
  || fail "replacement left temporary files"

meta_before=$(cat "$replace_meta")
preserve_err=$(expect_fail preserve-existing "$replace_root" \
  R9_MODEL_MANIFEST="$wrong_sha_manifest" R9_TEST_CURL_FIXTURE="$fixture" PATH="$stub_bin:$PATH")
printf '%s\n' "$preserve_err" | grep -Eiq 'sha|checksum|hash' || fail "preserve-existing error does not mention hash"
cmp -s "$fixture" "$replace_dest" || fail "failed replacement changed existing canonical GGUF"
[ "$(cat "$replace_meta")" = "$meta_before" ] || fail "failed replacement changed existing metadata"
pass "existing canonical GGUF is replaced atomically and preserved on failure"

if [ -n "${R9_MODEL_CHECK_NIX_EVAL:-}" ]; then
  echo "== optional offline flake evaluation"
  system=$(nix eval --offline --raw --impure --expr builtins.currentSystem)
  package_name=$(nix eval --offline --raw ".#packages.${system}.r9-install-smollm3.name")
  [ "$package_name" = "r9-install-smollm3" ] || fail "offline flake eval returned unexpected package: $package_name"
  pass "offline flake evaluation resolves r9-install-smollm3"
fi

echo "PASS - all model artifact checks"
