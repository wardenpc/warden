#!/usr/bin/env bash
# Full-lockfile dependency audit with Warden's only advisory exception
# (docs/security-scanning.md, "Current exception"). The Windows build itself is
# audited with no exceptions by tools/audit-windows-graph.sh.
#
# EXCEPTION (approved by the owner, 2026-12-17)
#   Advisories: RUSTSEC-2026-0194, RUSTSEC-2026-0195 (quick-xml < 0.41.0)
#   Scope:      quick-xml 0.30.0 only, reached only through accesskit_unix (the
#               Linux AT-SPI screen-reader backend: zbus_xml 4.0.0 <- zbus-lockstep
#               <- atspi-common <- accesskit_atspi_common <- accesskit_unix
#               <- accesskit_winit <- egui-winit 0.31.1 <- eframe 0.31.1).
#   Why:        Windows never compiles it; no compatible patched version exists
#               for eframe 0.31 (fix needs zbus_xml 5+, i.e. a newer eframe).
#   Review:     by REVIEW_BY below, and at every eframe upgrade. Remove it when
#               quick-xml 0.30.0 leaves Cargo.lock (this script then fails until
#               the exception is deleted).
# The ignore applies only while every check below passes; otherwise the run
# fails with the reason.
#
# Usage: tools/audit-full-lockfile.sh [crate dir, default .]
set -euo pipefail

dir="${1:-.}"
cd "$dir"
EXCEPTION_IDS=(RUSTSEC-2026-0194 RUSTSEC-2026-0195)
EXCEPTION_CRATE="quick-xml"
EXCEPTION_VERSION="0.30.0"
PATCHED_MAJOR_MINOR="0.41"   # first patched release line
REVIEW_BY="2027-06-30"
WINDOWS_TARGET="x86_64-pc-windows-gnu"

fail() { echo "audit-full-lockfile: $*" >&2; exit 1; }

# quick-xml versions in this lockfile.
versions=$(awk -v c="$EXCEPTION_CRATE" '
  /^\[\[package\]\]$/ { n = ""; v = "" }
  /^name = / { n = $3; gsub(/"/, "", n) }
  /^version = / { v = $3; gsub(/"/, "", v); if (n == c) print v }
' Cargo.lock | sort -u)

args=()
if printf '%s\n' "$versions" | grep -qx "$EXCEPTION_VERSION"; then
  # 1. Review date not passed.
  today=$(date -u +%Y-%m-%d)
  [[ "$today" > "$REVIEW_BY" ]] && fail "the $EXCEPTION_CRATE $EXCEPTION_VERSION exception passed its review date ($REVIEW_BY): review it"
  # 2. The only unpatched version is the excepted one.
  for v in $versions; do
    [ "$v" = "$EXCEPTION_VERSION" ] && continue
    lowest=$(printf '%s\n%s\n' "$v" "$PATCHED_MAJOR_MINOR.0" | sort -V | head -1)
    [ "$lowest" = "$PATCHED_MAJOR_MINOR.0" ] || fail "$EXCEPTION_CRATE $v is unpatched and not covered by the exception"
  done
  # 3. Windows never builds it. Fails closed: if Cargo can't produce the
  # Windows graph, the exception doesn't apply.
  win_graph=$(cargo tree --locked --target "$WINDOWS_TARGET" -e normal,build --prefix none -f '{p}') \
    || fail "couldn't read the Windows build graph; the exception doesn't apply"
  printf '%s\n' "$win_graph" | grep -q '^warden v' || fail "the Windows build graph looks wrong; the exception doesn't apply"
  if printf '%s\n' "$win_graph" | grep -q "^$EXCEPTION_CRATE v$EXCEPTION_VERSION"; then
    fail "$EXCEPTION_CRATE $EXCEPTION_VERSION is now in the Windows build graph: the exception no longer applies"
  fi
  # 4. It still comes only through accesskit_unix.
  paths=$(cargo tree --locked -i "$EXCEPTION_CRATE@$EXCEPTION_VERSION" --target all -e normal,build --prefix none 2>/dev/null)
  printf '%s\n' "$paths" | grep -q '^accesskit_unix ' || fail "$EXCEPTION_CRATE $EXCEPTION_VERSION no longer comes through accesskit_unix"
  direct=$(cargo tree --locked -i "$EXCEPTION_CRATE@$EXCEPTION_VERSION" --target all -e normal,build --prefix none --depth 1 2>/dev/null \
    | sed -E 's/ .*//' | sort -u | grep -vx "$EXCEPTION_CRATE" || true)
  [ "$direct" = "zbus_xml" ] || fail "$EXCEPTION_CRATE $EXCEPTION_VERSION has new dependents: $(echo $direct)"
  for id in "${EXCEPTION_IDS[@]}"; do args+=(--ignore "$id"); done
  echo "audit-full-lockfile: exception active for $EXCEPTION_CRATE $EXCEPTION_VERSION (${EXCEPTION_IDS[*]}), review by $REVIEW_BY"
elif [ -f Cargo.lock ] && grep -q "accesskit_unix" Cargo.lock; then
  fail "$EXCEPTION_CRATE $EXCEPTION_VERSION is gone: delete the exception from this script and the docs"
fi

cargo audit --file Cargo.lock "${args[@]}"
