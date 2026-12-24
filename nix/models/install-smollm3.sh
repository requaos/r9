#!/usr/bin/env bash
# Board-only SmolLM3 Q8_0 GGUF installer. Fetches only on the board, verifies
# exact size and SHA-256 from the manifest, and atomically installs one model.
set -euo pipefail
umask 022

die() { echo "r9-install-smollm3: $*" >&2; exit 1; }
usage() {
  cat <<'EOF'
usage: r9-install-smollm3.sh [--root DIR]
Fetches and atomically installs the pinned SmolLM3-Q8_0.gguf on an Orange Pi 5 Pro.
  --root DIR   root prefix for testing (default: /)
EOF
}

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
manifest=${R9_MODEL_MANIFEST:-}
if [ -z "$manifest" ]; then
  if [ -f "$script_dir/smollm3-q8_0.manifest.json" ]; then
    manifest="$script_dir/smollm3-q8_0.manifest.json"
  elif [ -f "$script_dir/../share/r9-models/smollm3-q8_0.manifest.json" ]; then
    manifest="$script_dir/../share/r9-models/smollm3-q8_0.manifest.json"
  else
    die "manifest not found; set R9_MODEL_MANIFEST or place smollm3-q8_0.manifest.json beside the installer"
  fi
fi
manifest=$(CDPATH= cd -- "$(dirname -- "$manifest")" && pwd)/$(basename -- "$manifest")
[ -r "$manifest" ] || die "manifest is not readable: $manifest"

manifest_get() {
  local key=$1
  sed -n "s/^[[:space:]]*\"$key\"[[:space:]]*:[[:space:]]*\"\{0,1\}\([^\",]*\)\"\{0,1\},\{0,1\}[[:space:]]*\$/\1/p" "$manifest" | head -n 1
}

schema=$(manifest_get schema)
file=$(manifest_get file)
repository=$(manifest_get repository)
revision=$(manifest_get revision)
url=$(manifest_get url)
size=$(manifest_get size_bytes)
sha=$(manifest_get sha256)
license=$(manifest_get license)
canonical_path=$(manifest_get canonical_path)

[ "$schema" = "r9.model-artifact.v1" ] || die "unsupported manifest schema: '$schema'"
[ -n "$file" ] || die "manifest missing file"
case "$file" in
  */*|.*) die "manifest file must be a plain filename: '$file'" ;;
esac
[ -n "$repository" ] || die "manifest missing repository"
[ -n "$revision" ] || die "manifest missing revision"
[ "${#revision}" -eq 40 ] || die "manifest revision must be a 40-character commit"
case "$revision" in
  *[!0-9a-f]*) die "manifest revision must be lowercase hex: '$revision'" ;;
esac
case "$url" in
  https://*) ;;
  *) die "manifest URL must be https: '$url'" ;;
esac
[ "$url" = "${repository%/}/resolve/${revision}/${file}" ] \
  || die "manifest URL does not match repository/revision/file"
case "$size" in
  ''|*[!0-9]*) die "manifest size_bytes is not an integer: '$size'" ;;
esac
[ "${#sha}" -eq 64 ] || die "manifest sha256 must be 64 hex characters"
case "$sha" in
  *[!0-9a-f]*) die "manifest sha256 must be lowercase hex: '$sha'" ;;
esac
[ "$license" = "Apache-2.0" ] || die "manifest license must be Apache-2.0: '$license'"
[ "$canonical_path" = "/var/lib/r9-infer/models/$file" ] \
  || die "manifest canonical_path is not the canonical board model path: '$canonical_path'"
case "$repository$url$file$canonical_path" in
  *'"'*|*'\'*|*$'\n'*) die "manifest contains unsafe JSON characters" ;;
esac

root=/
while [ "$#" -gt 0 ]; do
  case "$1" in
    --root)
      [ "$#" -ge 2 ] || die "--root requires a directory"
      root=$2
      shift 2
      ;;
    --root=*)
      root=${1#--root=}
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown argument: $1"
      ;;
  esac
done

refuse_nix_store() {
  local path=$1
  case "/$path/" in
    *"/nix/store/"*) die "refusing to install inside /nix/store: $path" ;;
  esac
}
[ -n "$root" ] || die "--root must not be empty"
refuse_nix_store "$root"
[ -d "$root" ] || die "root directory does not exist: $root"
root_abs=$(CDPATH= cd -- "$root" && pwd -P)
refuse_nix_store "$root_abs"

model_file=""
for candidate in "$root_abs/sys/firmware/devicetree/base/model" "$root_abs/proc/device-tree/model"; do
  if [ -r "$candidate" ]; then
    model_file=$candidate
    break
  fi
done
[ -n "$model_file" ] || die "cannot verify board identity: no device-tree model under $root_abs"
board_model=$(tr -d '\000' < "$model_file" | tr -d '\r\n')
board_model=$(printf '%s' "$board_model" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
case "$board_model" in
  "Orange Pi 5 Pro"|"Xunlong Orange Pi 5 Pro") ;;
  *) die "wrong board: device-tree model is '$board_model' (expected Orange Pi 5 Pro)" ;;
esac

dest="$root_abs/${canonical_path#/}"
model_dir=$(dirname -- "$dest")
meta="$dest.meta.json"
refuse_nix_store "$dest"
if [ -e "$model_dir" ] && [ ! -d "$model_dir" ]; then
  die "model directory path is not a directory: $model_dir"
fi
if [ -d "$dest" ]; then
  die "canonical model path is a directory: $dest"
fi

tmp_model=""
tmp_meta=""
cleanup() {
  if [ -n "${tmp_model:-}" ]; then rm -f -- "$tmp_model" || true; fi
  if [ -n "${tmp_meta:-}" ]; then rm -f -- "$tmp_meta" || true; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p -- "$model_dir"
chmod 0755 "$model_dir"

ensure_single_gguf() {
  local entry base
  shopt -s nullglob dotglob
  for entry in "$model_dir"/*.gguf; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    base=${entry##*/}
    if [ "$base" != "$file" ]; then
      die "refusing: model directory already contains another GGUF: $base"
    fi
  done
}
ensure_single_gguf

tmp_model=$(mktemp "$model_dir/.${file}.tmp.XXXXXX") \
  || die "cannot create temporary file in $model_dir"
curl --fail --location --silent --show-error --proto '=https' --output "$tmp_model" "$url" \
  || die "model download failed: $url"

actual_size=$(wc -c < "$tmp_model" | tr -d '[:space:]')
[ "$actual_size" = "$size" ] \
  || die "size mismatch for $file: expected $size bytes, got $actual_size"

sha256_of() {
  local file=$1 out
  if command -v sha256sum >/dev/null 2>&1; then
    out=$(sha256sum -- "$file")
    printf '%s\n' "${out%% *}"
  elif command -v shasum >/dev/null 2>&1; then
    out=$(shasum -a 256 -- "$file")
    printf '%s\n' "${out%% *}"
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$file" | sed 's/^.*= //'
  else
    die "no SHA-256 tool available (need sha256sum, shasum, or openssl)"
  fi
}
actual_sha=$(sha256_of "$tmp_model" | tr 'A-F' 'a-f')
[ "$actual_sha" = "$sha" ] \
  || die "SHA-256 mismatch for $file: expected $sha, got $actual_sha"

tmp_meta=$(mktemp "$model_dir/.${file}.meta.tmp.XXXXXX") \
  || die "cannot create metadata temporary file in $model_dir"
{
  printf '{\n'
  printf '  "schema": "r9.model-artifact.v1",\n'
  printf '  "file": "%s",\n' "$file"
  printf '  "source_url": "%s",\n' "$url"
  printf '  "repository": "%s",\n' "$repository"
  printf '  "revision": "%s",\n' "$revision"
  printf '  "size_bytes": %s,\n' "$size"
  printf '  "sha256": "%s",\n' "$sha"
  printf '  "license": "%s",\n' "$license"
  printf '  "canonical_path": "%s"\n' "$canonical_path"
  printf '}\n'
} > "$tmp_meta"

ensure_single_gguf
chmod 0644 "$tmp_model" "$tmp_meta"
mv -f -- "$tmp_model" "$dest"
tmp_model=""
mv -f -- "$tmp_meta" "$meta"
tmp_meta=""
printf 'installed %s (%s bytes, sha256 %s)\n' "$dest" "$size" "$sha"
