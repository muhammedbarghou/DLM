#!/usr/bin/env bash
# Usage: publish-crates.sh [--dry-run]
# Publishes dlm-core, then dlm-cli (which depends on it), at the workspace
# version. A version already on crates.io is skipped, so re-running after a
# half-finished release is safe.
set -euo pipefail

api="${CRATES_IO_API:-https://crates.io/api/v1}"
extra=()
if [ "${1:-}" = "--dry-run" ]; then
    extra=(--dry-run)
fi

for name in dlm-core dlm-cli; do
    version="$(cargo metadata --no-deps --format-version 1 \
        | jq -r --arg name "$name" '.packages[] | select(.name == $name) | .version')"
    # crates.io asks automated clients to say who they are.
    code="$(curl -s -o /dev/null -w '%{http_code}' \
        -A 'dlm-release-script (github.com/muhammedbarghou/DLM)' \
        "$api/crates/$name/$version")"
    case "$code" in
        200) echo "skip $name $version: already on crates.io" ;;
        404) cargo publish -p "$name" --locked "${extra[@]}" ;;
        *)
            echo "crates.io answered HTTP $code for $name $version; stopping" >&2
            exit 1
            ;;
    esac
done
