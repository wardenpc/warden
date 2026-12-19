#!/usr/bin/env bash
# Target-specific dependency audit (docs/security-scanning.md).
#
# cargo-audit checks every package in Cargo.lock, including ones only built on
# Linux or macOS. Its --target-os/--target-arch flags filter by an advisory's
# own OS field, not by the dependency graph. This script audits exactly what
# the Windows build compiles: it asks Cargo for the Windows build graph
# (normal and build dependencies; dev-dependencies only build tests), keeps
# those packages from Cargo.lock, and runs cargo-audit on that copy with no
# exceptions. Any vulnerability in a crate Windows builds fails it.
#
# Usage: tools/audit-windows-graph.sh [crate dir, default .]
# Needs cargo and cargo-audit. Writes only to a temp folder.
set -euo pipefail

dir="${1:-.}"
target="x86_64-pc-windows-gnu"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cd "$dir"
# "name vX.Y.Z" for every package in the Windows build graph.
cargo tree --locked --target "$target" -e normal,build --prefix none --no-dedupe -f '{p}' \
  | sed -E 's/^([^ ]+) v([^ ]+).*/\1 \2/' | sort -u > "$work/graph.txt"
if [ ! -s "$work/graph.txt" ]; then
  echo "audit-windows-graph: cargo tree printed nothing" >&2
  exit 2
fi

# Copy Cargo.lock keeping only those packages (blocks start with [[package]]),
# and drop dependency entries that name a package left out (other platforms),
# so the copy still parses.
awk -v keep="$work/graph.txt" '
  BEGIN { while ((getline l < keep) > 0) { want[l] = 1; split(l, p, " "); wname[p[1]] = 1 } }
  function flush() { if (blk != "" && (inpkg == 0 || want[name " " ver])) printf "%s", blk; blk = "" }
  /^\[\[package\]\]$/ { flush(); inpkg = 1; name = ""; ver = ""; indeps = 0 }
  inpkg && /^name = / { name = $3; gsub(/"/, "", name) }
  inpkg && /^version = / { ver = $3; gsub(/"/, "", ver) }
  inpkg && /^dependencies = \[/ { indeps = 1; blk = blk $0 "\n"; next }
  indeps && /^\]/ { indeps = 0 }
  indeps {
    e = $0; gsub(/^[ \t]*"|",?[ \t]*$/, "", e); n = split(e, f, " ")
    if ((n == 1 && !wname[f[1]]) || (n >= 2 && !want[f[1] " " f[2]])) next
  }
  { blk = blk $0 "\n" }
  END { flush() }
' Cargo.lock > "$work/Cargo.lock"

total=$(grep -c '^\[\[package\]\]' Cargo.lock)
kept=$(grep -c '^\[\[package\]\]' "$work/Cargo.lock")
echo "audit-windows-graph: $kept of $total packages are in the $target build graph"
cargo audit --file "$work/Cargo.lock"
