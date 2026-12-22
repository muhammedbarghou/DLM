#!/usr/bin/env bash
# Tests for the release scripts. Runs offline: fake `curl` and `cargo`
# commands go first on PATH, so nothing is published or fetched.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
real_cargo="$(command -v cargo)"
version="$("$real_cargo" metadata --no-deps --format-version 1 \
    | jq -r '.packages[] | select(.name == "dlm-core") | .version')"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# Fake curl: answers with the code FAKE_CODES gives the crate in the URL,
# e.g. FAKE_CODES="dlm-core=200,dlm-cli=404".
cat > "$work/bin/curl" <<'FAKE'
#!/usr/bin/env bash
url="${!#}"
name="${url#*/crates/}"; name="${name%%/*}"
echo "$url" >> "$LOG_DIR/curl.log"
code="$(tr ',' '\n' <<< "$FAKE_CODES" | sed -n "s/^$name=//p")"
printf '%s' "${code:-404}"
FAKE
# Fake cargo: logs what it was asked to do; `metadata` goes to the real one.
cat > "$work/bin/cargo" <<FAKE
#!/usr/bin/env bash
if [ "\$1" = metadata ]; then exec "$real_cargo" "\$@"; fi
echo "\$*" >> "\$LOG_DIR/cargo.log"
FAKE
chmod +x "$work/bin/curl" "$work/bin/cargo"

failures=0
pass() { echo "ok $1"; }
fail() { echo "FAIL $1: $2"; failures=$((failures + 1)); }

# Runs a command with the fakes; leaves its exit code in $status, its
# output in $out, and fresh logs in $LOG_DIR.
run() {
    export LOG_DIR="$work/logs"
    rm -rf "$LOG_DIR"; mkdir "$LOG_DIR"; touch "$LOG_DIR/cargo.log" "$LOG_DIR/curl.log"
    set +e
    out="$(PATH="$work/bin:$PATH" "$@" 2>&1)"
    status=$?
    set -e
}

# --- check-release-tag.sh ---
run scripts/check-release-tag.sh "v$version"
[ "$status" = 0 ] && [ "$out" = "$version" ] && pass "tag matches" || fail "tag matches" "$status: $out"

run scripts/check-release-tag.sh "$version"
[ "$status" = 1 ] && pass "tag without v" || fail "tag without v" "$status: $out"

run scripts/check-release-tag.sh "v99.0.0"
[ "$status" = 1 ] && [[ "$out" == *"does not match"* ]] && pass "tag ahead of version" || fail "tag ahead of version" "$status: $out"

run scripts/check-release-tag.sh "v$version-rc1"
[ "$status" = 1 ] && pass "prerelease tag" || fail "prerelease tag" "$status: $out"

# --- publish-crates.sh ---
FAKE_CODES="dlm-core=404,dlm-cli=404" run scripts/publish-crates.sh
expected="$(printf 'publish -p dlm-core --locked\npublish -p dlm-cli --locked')"
[ "$status" = 0 ] && [ "$(cat "$LOG_DIR/cargo.log")" = "$expected" ] \
    && pass "publish order is core then cli" || fail "publish order is core then cli" "$status: $(cat "$LOG_DIR/cargo.log")"

FAKE_CODES="dlm-core=200,dlm-cli=404" run scripts/publish-crates.sh
[ "$status" = 0 ] && [ "$(cat "$LOG_DIR/cargo.log")" = "publish -p dlm-cli --locked" ] \
    && [[ "$out" == *"skip dlm-core $version"* ]] \
    && pass "publish skips a version already on crates.io" || fail "publish skips a version already on crates.io" "$status: $out"

FAKE_CODES="dlm-core=404,dlm-cli=404" run scripts/publish-crates.sh --dry-run
[ "$status" = 0 ] && [ "$(grep -c -- '--dry-run$' "$LOG_DIR/cargo.log")" = 2 ] \
    && pass "dry run passes the flag" || fail "dry run passes the flag" "$(cat "$LOG_DIR/cargo.log")"

FAKE_CODES="dlm-core=500" run scripts/publish-crates.sh
[ "$status" = 1 ] && [ ! -s "$LOG_DIR/cargo.log" ] \
    && pass "unexpected status stops" || fail "unexpected status stops" "$status: $(cat "$LOG_DIR/cargo.log")"

FAKE_CODES="" run scripts/publish-crates.sh
grep -q "^https://crates.io/api/v1/crates/dlm-core/$version$" "$LOG_DIR/curl.log" \
    && pass "asks crates.io for the exact version" || fail "asks crates.io for the exact version" "$(cat "$LOG_DIR/curl.log")"

# --- release.yml ---
# Nothing is published or released unless the checks passed, and each job
# gets only the permissions it needs.
if out="$(python3 - 2>&1 <<'PY'
import yaml
w = yaml.safe_load(open(".github/workflows/release.yml"))
jobs = w["jobs"]
assert w["permissions"] == {"contents": "read"}, w.get("permissions")
# Publishing can't be undone: only publish once everything else built.
assert set(jobs["publish"]["needs"]) == {"check", "build", "deb"}, jobs["publish"].get("needs")
assert jobs["build"]["needs"] == ["check"], jobs["build"].get("needs")
# The package contains the static dlm from "build".
assert jobs["deb"]["needs"] == ["build"], jobs["deb"].get("needs")
assert set(jobs["release"]["needs"]) == {"publish", "build", "deb"}, jobs["release"].get("needs")
for name, job in jobs.items():
    perms = job.get("permissions", {})
    assert ("id-token" in perms) == (name == "publish"), f"id-token in {name}"
    assert (perms.get("contents") == "write") == (name == "release"), f"contents in {name}"
PY
)"; then pass "workflow jobs and permissions"; else fail "workflow jobs and permissions" "$out"; fi

if [ "$failures" -gt 0 ]; then
    echo "$failures failed"
    exit 1
fi
echo "all passed"
