#!/usr/bin/env bash
# Runs the C SDK examples on real .upa files and checks bit-exactness against the reference `upa decode`.
set -euo pipefail
cd "$(dirname "$0")"
SAMPLES=${SAMPLES:-../../docs/samples}; UPA_CLI=${UPA_CLI:-../../target/release/upa}
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT; fail=0
for f in wtc_studio_11ch_24_96 spatial_orbit_demo; do
  for sel in all root; do
    bin/decode_wav "$SAMPLES/$f.upa" "$T/sdk.wav" $sel
    if [ $sel = root ]; then "$UPA_CLI" decode "$SAMPLES/$f.upa" "$T/ref.wav" --channels root >/dev/null; else "$UPA_CLI" decode "$SAMPLES/$f.upa" "$T/ref.wav" >/dev/null; fi
    echo "    sdk $(stat -c%s "$T/sdk.wav") B / ref $(stat -c%s "$T/ref.wav") B"
    # compare the PCM payload (the reference writer may use a different WAV header layout)
    n=$(( $(stat -c%s "$T/sdk.wav") - 44 ))
    if cmp -s <(tail -c $n "$T/sdk.wav") <(tail -c $n "$T/ref.wav"); then echo "  [bit-exact] $f $sel: $n PCM bytes identical to upa decode"; else echo "  [MISMATCH] $f $sel"; fail=1; fi
  done
done
bin/selective_stream "$SAMPLES/wtc_studio_11ch_24_96.upa" 5.25
bin/inspect_spatial "$SAMPLES/spatial_orbit_demo.upa" 3.0
exit $fail
