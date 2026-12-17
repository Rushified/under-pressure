#!/bin/bash
# v2.4 verification: tests, conformance, ARM (NEON + scalar) and WASM cross-platform equality incl. a root-solved float file (s100)
# and a partner-entry int file (p095 = t095 30-50 s, 5.1 16-bit, solve side 2), and an ultra file with two-partner entries (u64 = 3 s of lm64).
export PATH=$HOME/.cargo/bin:$PATH
S=/workspace/under-pressure/plan-sandbox; R=$S/upa; V=$S/verify; mkdir -p $V; cd $R
cargo build --release --target-dir $S/tgt-dev 2>&1 | grep -E "^error" -A5
B=$S/tgt-dev/release/upa
echo "== tests"; cargo test --release --target-dir $S/tgt-dev 2>&1 | grep -E "test result|FAILED|panicked" | grep -v " 0 passed" | awk '{print $1,$2,$3,$4,$5,$6}' | sort | uniq -c
echo "== conformance"; bash conformance/verify.sh $B 2>&1 | tail -1
python3 - <<'PY'
import numpy as np, shutil
from scipy.io import wavfile
sr,x=wavfile.read('/tmp/upa_v231_bench/tracks/t100.wav', mmap=True)
wavfile.write('/workspace/under-pressure/plan-sandbox/verify/s100.wav', sr, np.ascontiguousarray(x[:sr*3]))
shutil.copy('/tmp/upa_v231_bench/tracks/t100.spatial.json','/workspace/under-pressure/plan-sandbox/verify/s100.spatial.json')
sr,x=wavfile.read('/tmp/upa_v231_bench/exp/r11/wav/t095.wav', mmap=True)
wavfile.write('/workspace/under-pressure/plan-sandbox/verify/p095.wav', sr, np.ascontiguousarray(x[sr*30:sr*50]))
import os
f='/workspace/under-pressure/plan-sandbox/probes/w_pt/lm64.wav'; d=open(f,'rb').read(1<<16); off=d.find(b'data')+8
raw=np.fromfile(f,np.uint8,48000*3*64*3,offset=off)
import wave
with wave.open('/workspace/under-pressure/plan-sandbox/verify/u64.wav','wb') as w: w.setnchannels(64); w.setsampwidth(3); w.setframerate(48000); w.writeframes(raw.tobytes())
PY
cd $V
$B encode s100.wav s100.upa --level default --spatial s100.spatial.json > /dev/null; $B info s100.upa | head -1
$B encode /tmp/upa_v231_bench/tracks/t073.wav t073.upa --level max > /dev/null
$B encode p095.wav p095.upa > /dev/null; UPA_NO_PARTNER=1 $B encode p095.wav p095_np.upa > /dev/null
$B encode s100.wav s100.upa --level default --spatial s100.spatial.json > /dev/null; UPA_NO_PARTNER=1 $B encode s100.wav s100_np.upa --level default --spatial s100.spatial.json > /dev/null; echo "s100 float partner entries in use: $(cmp -s s100.upa s100_np.upa && echo NO || echo yes) ($(stat -c%s s100_np.upa) -> $(stat -c%s s100.upa) B)"; rm -f s100_np.upa
echo "p095 partner entries in use: $(cmp -s p095.upa p095_np.upa && echo NO || echo yes) ($(stat -c%s p095_np.upa) -> $(stat -c%s p095.upa) B)"; rm -f p095_np.upa
$B encode u64.wav u64.upa -p ultra --root pair:0,1 > /dev/null; UPA_PARTNER2=99 $B encode u64.wav u64_np.upa -p ultra --root pair:0,1 > /dev/null; echo "u64 ultra two-partner entries in use: $(cmp -s u64.upa u64_np.upa && echo NO || echo yes) ($(stat -c%s u64_np.upa) -> $(stat -c%s u64.upa) B)"; rm -f u64_np.upa
echo "== ARM build"; (cd $R && CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc cargo build --release --target aarch64-unknown-linux-gnu --target-dir $S/tgt-arm 2>&1 | grep -E "^error|Finished")
A="qemu-aarch64 -L /usr/aarch64-linux-gnu $S/tgt-arm/aarch64-unknown-linux-gnu/release/upa"
for f in s100 t073 p095 u64; do
  case $f in s100) SRC=$V/s100.wav;; p095) SRC=$V/p095.wav;; u64) SRC=$V/u64.wav;; *) SRC=/tmp/upa_v231_bench/tracks/t073.wav;; esac
  $B decode $f.upa x_$f.wav >/dev/null 2>&1; UPA_NO_AVX2=1 $B decode $f.upa xs_$f.wav >/dev/null 2>&1
  timeout 900 $A decode $f.upa a_$f.wav >/dev/null 2>&1; UPA_NO_NEON=1 timeout 900 $A decode $f.upa as_$f.wav >/dev/null 2>&1
  echo "$f decode md5 distinct across x86/x86-noavx2/neon/arm-scalar (want 1): $(md5sum x_$f.wav xs_$f.wav a_$f.wav as_$f.wav | awk '{print $1}' | sort -u | wc -l); verify $($B verify $SRC $f.upa 2>/dev/null | grep -o '"bitexact":[a-z]*')"
done
timeout 1800 $A encode s100.wav a_s100.upa --level default --spatial s100.spatial.json >/dev/null 2>&1; cmp s100.upa a_s100.upa && echo "s100 default ARM_NEON_ENC_IDENTICAL"
echo "== WASM"; (cd $R/wasm && cargo build --release --target wasm32-unknown-unknown --target-dir $S/tgt-wasm 2>&1 | grep -E "^error|Finished")
cd $R; UPA_CLI=$B node wasm/test_node.js $S/tgt-wasm/wasm32-unknown-unknown/release/underpressure_wasm.wasm "[{\"upa\":\"$V/t073.upa\"},{\"upa\":\"$V/p095.upa\"},{\"upa\":\"$V/u64.upa\"}]" 2>&1 | grep -E "^PASS|^FAIL" | sed "s/^/int wasm (t073, p095 partner, u64 ultra): /"
# test_node.js is the integer harness (it reported a false "FAIL 2" when given the float s100); s100 is checked by test_float_node.js below.
node $R/wasm/test_float_node.js $S/tgt-wasm/wasm32-unknown-unknown/release/underpressure_wasm.wasm $V/s100.upa $B
rm -f $V/x_* $V/xs_* $V/a_*.wav $V/as_*
echo VERIFY_DONE
