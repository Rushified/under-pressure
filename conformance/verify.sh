#!/usr/bin/env bash
# Decode every golden vector with 'upa decode --raw' (whole file, then Level 1 root only for the stereo pair vector) and
# compare the SHA-256 of the decoded PCM against conformance/SHA256SUMS. Usage: conformance/verify.sh [path/to/upa]
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; UPA="${1:-$HERE/../target/release/upa}"
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT; fail=0; n=0
while read -r want name; do
  [ -n "$name" ] || continue; n=$((n + 1))
  "$UPA" decode "$HERE/vectors/$name" "$T/out.raw" --raw 2>/dev/null
  got="$(python3 -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$T/out.raw")"
  if [ "$got" = "$want" ]; then echo "PASS $name"; else echo "FAIL $name ($got != $want)"; fail=1; fi
  case "$name" in stereo_*) "$UPA" decode "$HERE/vectors/$name" "$T/root.raw" --raw --channels root 2>/dev/null
    if cmp -s "$T/out.raw" "$T/root.raw"; then echo "PASS $name (Level 1 root == full decode)"; else echo "FAIL $name root"; fail=1; fi ;; esac
done < "$HERE/SHA256SUMS"
[ "$n" -gt 0 ] || { echo "no vectors"; exit 1; }
[ "$fail" = 0 ] && echo "conformance: $n/$n vectors bit-exact" || exit 1
