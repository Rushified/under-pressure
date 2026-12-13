#!/usr/bin/env bash
# Decode every golden vector with 'upa decode --raw' (whole file, then Level 1 root only for the stereo pair vector) and
# compare the SHA-256 of the decoded PCM against conformance/SHA256SUMS. Usage: conformance/verify.sh [path/to/upa]
# Works on Linux, macOS and Git Bash on Windows (adds .exe when needed, tolerates CRLF in SHA256SUMS, converts paths for native exes).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; UPA="${1:-$HERE/../target/release/upa}"
if [ ! -f "$UPA" ] && [ -f "$UPA.exe" ]; then UPA="$UPA.exe"; fi
[ -f "$UPA" ] || { echo "upa binary not found: $UPA"; exit 1; }
# Git Bash (MSYS) paths -> native paths for a native Windows executable; identity elsewhere.
np() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  else python3 -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$1"; fi
}
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT; fail=0; n=0
while read -r want name; do
  want="${want%$'\r'}"; name="${name%$'\r'}"
  [ -n "$name" ] || continue; n=$((n + 1))
  if ! "$UPA" decode "$(np "$HERE/vectors/$name")" "$(np "$T/out.raw")" --raw 2>"$T/err.txt"; then echo "FAIL $name (decode error: $(cat "$T/err.txt"))"; fail=1; continue; fi
  got="$(sha256 "$T/out.raw")"
  if [ "$got" = "$want" ]; then echo "PASS $name"; else echo "FAIL $name ($got != $want)"; fail=1; fi
  case "$name" in stereo_*) "$UPA" decode "$(np "$HERE/vectors/$name")" "$(np "$T/root.raw")" --raw --channels root 2>/dev/null
    if cmp -s "$T/out.raw" "$T/root.raw"; then echo "PASS $name (Level 1 root == full decode)"; else echo "FAIL $name root"; fail=1; fi ;; esac
done < "$HERE/SHA256SUMS"
[ "$n" -gt 0 ] || { echo "no vectors"; exit 1; }
[ "$fail" = 0 ] && echo "conformance: $n/$n vectors bit-exact" || exit 1
