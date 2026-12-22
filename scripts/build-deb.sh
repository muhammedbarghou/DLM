#!/usr/bin/env bash
# Usage: build-deb.sh [DLM]
# Builds the package with the window, dlm-gui, and the program DLM as
# /usr/bin/dlm. Without DLM, builds that too. Prints the package's path.
# Needs libwebkit2gtk-4.1-dev and `cargo install tauri-cli --version 2.13.1`.
set -euo pipefail

cd "$(dirname "$0")/.."
dlm="${1:-}"
if [ -z "$dlm" ]; then
    cargo build --release --locked -p dlm-cli >&2
    dlm=target/release/dlm
fi
version="$("$dlm" --version | cut -d' ' -f2)"

# tauri.conf.json takes it from here.
mkdir -p target/deb
install -m755 "$dlm" target/deb/dlm

(cd crates/dlm-gui && cargo tauri build --bundles deb >&2)
package="dlm_${version}_amd64.deb"
cp "target/release/bundle/deb/$package" "target/deb/$package"

# Everything a user needs is in it, and it asks for the right libraries.
contents="$(dpkg-deb -c "target/deb/$package")"
for file in usr/bin/dlm usr/bin/dlm-gui usr/share/applications/dlm.desktop \
    usr/share/icons/hicolor/128x128/apps/dlm-gui.png usr/share/doc/dlm/copyright; do
    grep -q " \(\./\)\?$file\$" <<< "$contents" || {
        echo "$file is missing in the package:" >&2
        echo "$contents" >&2
        exit 1
    }
done
depends="$(dpkg-deb -f "target/deb/$package" Depends)"
grep -q libwebkit2gtk-4.1-0 <<< "$depends"
grep -q libc6 <<< "$depends"
echo "target/deb/$package"
