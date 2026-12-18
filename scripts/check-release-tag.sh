#!/usr/bin/env bash
# Usage: check-release-tag.sh TAG
# Succeeds, printing the version, only when TAG is "v" + the version of both
# crates, so a tag pushed without a version bump publishes nothing.
set -euo pipefail

tag="${1:?usage: check-release-tag.sh TAG}"
versions="$(cargo metadata --no-deps --format-version 1 \
    | jq -r '.packages[] | select(.name == "dlm-core" or .name == "dlm-cli") | .version' \
    | sort -u)"

# Both crates must share one version, and the tag must be exactly "v<version>".
if [ "$(wc -l <<< "$versions")" != 1 ] || [ "$tag" != "v$versions" ]; then
    echo "tag $tag does not match version $(tr '\n' ' ' <<< "$versions")" >&2
    exit 1
fi
echo "$versions"
