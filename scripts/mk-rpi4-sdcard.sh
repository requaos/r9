#!/usr/bin/env bash
# Portable dispatcher for the Raspberry Pi 4B SD card builder/smart-flasher.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
case "$(uname -s)" in
    Darwin) exec "${SCRIPT_DIR}/mk-rpi4-sdcard-darwin.sh" "$@" ;;
    Linux)  exec "${SCRIPT_DIR}/mk-rpi4-sdcard-linux.sh" "$@" ;;
    *)
        echo "error: unsupported host OS '$(uname -s)' (want Darwin or Linux)" >&2
        exit 1
        ;;
esac
