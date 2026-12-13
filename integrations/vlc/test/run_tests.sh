#!/usr/bin/env bash
# End-to-end verification of the Under Pressure VLC demux plugin (VLC 3.0.x).
#
#   ./test/run_tests.sh                 # from integrations/vlc
#   UPA_SRC=/path/to/libunderpressure T=/tmp/xyz ./test/run_tests.sh
#
# Only READS the libunderpressure tree: it snapshots libunderpressure.a, the headers and the 'upa'
# CLI into $T/deps first, so a concurrent cargo rebuild cannot change the bits under test.
#
#  1. build libupa_plugin.so with -Wall -Wextra -Werror (zero warnings)
#  2. VLC sees the module (vlc --list)
#  3. in-process harness (real libvlccore module loader + stream layer): probe, ES format, metadata,
#     full decode, DEMUX_SET_TIME, DEMUX_SET_POSITION, backward seek -> bit-exact vs 'upa decode'
#     for --upa-mode=all, --upa-mode=root, --upa-channels lists/presets, --upa-mode=auto
#  4. cvlc stream output (no transcode) -> raw PCM, bit-exact, incl. --start-time/--stop-time seeking
#  5. cvlc real playback (araw -> aout -> afile) clean-playback check
#  6. robustness: non-.upa input is not claimed; 200 mutated/truncated files never crash
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
UPA_SRC=${UPA_SRC:-$HERE/../..}
FF=$HERE/../ffmpeg
T=${T:-/tmp/upa_vlc_test}
rm -rf "$T"; mkdir -p "$T/deps" "$T/plugins"
cp "$UPA_SRC/target/release/libunderpressure.a" "$UPA_SRC/include/underpressure.h" "$T/deps/"
cp "$FF/include/underpressure_ext.h" "$T/deps/"
cp "$UPA_SRC/target/release/upa" "$T/deps/upa_cli"
UPA=$T/deps/upa_cli
CMP="python3 $HERE/test/cmp_pcm.py"
FAILS=0
ok()   { echo "PASS $*"; }
bad()  { echo "FAIL $*"; FAILS=$((FAILS+1)); }
run()  { if "$@"; then :; else FAILS=$((FAILS+1)); fi; }

echo "== 1. build (VLC $(pkg-config --modversion vlc-plugin))"
cd "$HERE"
make clean >/dev/null
make UPA_INC="$T/deps" UPA_EXT_INC="$T/deps" UPA_LIB="$T/deps/libunderpressure.a" UPA_SHIM= \
     CFLAGS="-O2 -g -Werror" > "$T/build.log" 2>&1 || { cat "$T/build.log"; exit 1; }
W=$(grep -c -E 'warning:|error:' "$T/build.log" || true)
[ "$W" = 0 ] && ok "build: 0 warnings / 0 errors (-Wall -Wextra -Werror)" || bad "build: $W diagnostics"
gcc -std=gnu11 -Wall -Wextra -Werror -O1 -g -DMODULE_STRING=\"upa_harness\" test/harness.c -o build/upa_harness \
    $(pkg-config --cflags --libs vlc-plugin libvlc)
cp build/libupa_plugin.so "$T/plugins/"
strip --strip-unneeded -o "$T/libupa_plugin.stripped.so" build/libupa_plugin.so
echo "     size: $(stat -c %s build/libupa_plugin.so) bytes (stripped $(stat -c %s "$T/libupa_plugin.stripped.so"))"
echo "     exported symbols: $(nm -D --defined-only build/libupa_plugin.so | awk '{print $3}' | tr '\n' ' ')"
export VLC_PLUGIN_PATH=$T/plugins
grep -q upa_ext_shim "$T/build.log" && bad "build links upa_ext_shim.c" || ok "native libunderpressure streaming ABI: no upa_ext_shim.c compiled or linked"
if nm -D --undefined-only build/libupa_plugin.so | grep -q -E 'mkstemp|tmpfile|unlink'; then bad "plugin imports temp-file functions"
else ok "plugin imports no mkstemp/tmpfile/unlink (no temp-file code path exists)"; fi

echo "== 2. module registration"
cvlc --list 2>/dev/null | grep -q -E '^ +upa +Under Pressure' && ok "vlc --list shows 'upa'" || bad "module not listed"

cd "$T"
S=$UPA_SRC/docs/samples
cp "$S/wtc_studio_11ch_24_96.upa" wtc.upa
cp "$S/spatial_orbit_demo.upa" orbit.upa
FILES="wtc orbit"
V11=$UPA_SRC/../v11r/p2/wtc10_max.upa
if [ -f "$V11" ]; then cp "$V11" wtc_v11max.upa; FILES="$FILES wtc_v11max"; fi
# v1.1 third pass (6a3f156): segment-stateful frame mode 8, default 20 ms and --level max
for m in def max; do P3=$UPA_SRC/../v11r/p3/w10_$m.upa; if [ -f "$P3" ]; then cp "$P3" wtc_m8$m.upa; FILES="$FILES wtc_m8$m"; fi; done

total() { python3 -c "import struct,sys;b=open(sys.argv[1],'rb').read(48);print(struct.unpack('<Q',b[28:36])[0])" "$1"; }
rate()  { python3 -c "import struct,sys;b=open(sys.argv[1],'rb').read(48);print(struct.unpack('<I',b[12:16])[0])" "$1"; }

echo "== 3. in-process harness (Open/Demux/Control/SET_TIME/SET_POSITION/Close), bit-exact"
for f in $FILES; do
  N=$(total $f.upa); R=$(rate $f.upa); SEEK=3.25; SS=$(python3 -c "print(int(3.25*$R))")
  HALF=$(python3 -c "print(int(0.5*$N+0.5))")
  for m in all root list preset auto; do
    case $m in
      all)    va="--upa-mode=all";            rc="all" ;;
      root)   va="--upa-mode=root";           rc="root" ;;
      list)   va="--upa-channels=root,4-6,9"; rc="root,4,5,6,9" ;;
      preset) case $f in orbit) va="--upa-channels=objects"; rc="8,9,10,11" ;; wtc) va="--upa-channels=mains"; rc="0,1,2,3" ;; *) va="--upa-channels=full"; rc="all" ;; esac ;;
      auto)   va="--upa-mode=auto";           rc="root" ;;   # 11/12-channel files exceed VLC 3's 9-channel aout
    esac
    $UPA decode $f.upa ref.$f.$m.wav --channels $rc >/dev/null
    if "$HERE/build/upa_harness" $f.upa h.$f.$m $SEEK $va > h.$f.$m.log 2>&1; then
      grep -E '^(PASS|FAIL)' h.$f.$m.log | sed "s/^/     [$m] /"
    else bad "harness $f $m"; cat h.$f.$m.log; fi
    if [ $m = all ]; then grep -E '^(ES|LENGTH_US|META UPA_(SAMPLE_RATE|BIT_DEPTH|CHANNELS|SPATIAL_OBJECTS|SPATIAL_SERIES|ROOT|LIBRARY)=?)' h.$f.$m.log | sed 's/^/       /'; fi
    if [ $m = auto ]; then grep -E '^ES' h.$f.$m.log | sed 's/^/       /'; fi
    run $CMP ref.$f.$m.wav h.$f.$m.full.raw "$f $m full"
    run $CMP ref.$f.$m.wav h.$f.$m.time.raw "$f $m SET_TIME(3.25s)" --start-sample $SS
    run $CMP ref.$f.$m.wav h.$f.$m.pos.raw  "$f $m SET_POSITION(0.5)" --start-sample $HALF
    run $CMP ref.$f.$m.wav h.$f.$m.back.raw "$f $m back-seek 2s->1s" --start-sample $R --min-samples $R
    rm -f h.$f.$m.*.raw
  done
done

echo "== 3b. true segment-by-segment streaming (cvlc -vv debug: bytes read through stream_t), zero temp files"
TMPS0=$(ls -A /tmp | grep -c -E '^upa_shim' || true)
for f in $FILES; do
  SZ=$(stat -c %s $f.upa)
  TMPDIR=$T/tmpdir_$f; mkdir -p $TMPDIR
  TMPDIR=$TMPDIR cvlc -vv --upa-mode=root --start-time=5 --stop-time=6 $f.upa --sout "#std{access=file,mux=raw,dst=st.$f.raw}" vlc://quit 2>&1 \
    | grep -E 'upa demux debug: (opened through|segment)' > st.$f.log || true
  OPEN=$(grep -o -E 'opened through stream_t: [0-9]+' st.$f.log | grep -o -E '[0-9]+$' | head -1)
  SEG5=$(grep -E "segment 5 decoded" st.$f.log | head -1 | sed -E "s/.*: ([0-9]+) bytes read.*/\1/")
  NT=$(ls -A $TMPDIR | wc -l)
  if [ -n "$OPEN" ] && [ -n "$SEG5" ] && [ "$NT" = 0 ]; then
    ok "$f: open read $OPEN B (header+index), after seeking to segment 5 (root) $SEG5 B total = $(python3 -c "print('%.2f' % (100*$SEG5/$SZ))")% of $SZ B; segments decoded: $(grep -c 'segment' st.$f.log | tr -d ' ')... first: $(grep -o -E 'segment [0-9]+ decoded' st.$f.log | head -1); TMPDIR empty"
  else bad "$f streaming proof (open=$OPEN seg5=$SEG5 tmpfiles=$NT)"; cat st.$f.log; fi
  SEGALL=$(TMPDIR=$TMPDIR cvlc -vv --upa-mode=all --start-time=5 --stop-time=6 $f.upa --sout "#std{access=file,mux=raw,dst=sa.$f.raw}" vlc://quit 2>&1 | grep -E 'segment 5 decoded' | head -1 | sed -E 's/.*: ([0-9]+) bytes read.*/\1/')
  [ -n "$SEGALL" ] && ok "$f: all channels, seek to segment 5: $SEGALL B read = $(python3 -c "print('%.2f' % (100*$SEGALL/$SZ))")% of file" || bad "$f all-channel seek proof"
done
TMPS1=$(ls -A /tmp | grep -c -E '^upa_shim' || true)
[ "$TMPS0" = "$TMPS1" ] && ok "no /tmp/upa_shim* temp files created ($TMPS0 before, $TMPS1 after)" || bad "temp files appeared in /tmp"

echo "== 4. cvlc stream output (demux -> ES passthrough -> raw file), bit-exact"
# VLC 3's stream-output path holds back the final block of an ES at EOF/stop (the same happens with
# VLC's own wav demuxer, measured below), so the tail allowance is one ~40 ms block.
for f in wtc orbit; do
  R=$(rate $f.upa); BLK=$((R/25))
  cvlc -q $f.upa --sout "#std{access=file,mux=raw,dst=s.$f.all.raw}" vlc://quit 2>/dev/null
  run $CMP ref.$f.all.wav s.$f.all.raw "cvlc $f all" --allow-short $BLK
  cvlc -q --upa-mode=root $f.upa --sout "#std{access=file,mux=raw,dst=s.$f.root.raw}" vlc://quit 2>/dev/null
  run $CMP ref.$f.root.wav s.$f.root.raw "cvlc $f --upa-mode=root" --allow-short $BLK
  cvlc -q --start-time=3.25 $f.upa --sout "#std{access=file,mux=raw,dst=s.$f.seek.raw}" vlc://quit 2>/dev/null
  run $CMP ref.$f.all.wav s.$f.seek.raw "cvlc $f --start-time=3.25" --start-sample $(python3 -c "print(int(3.25*$R))") --allow-short $BLK
  cvlc -q --upa-mode=root --start-time=2.5 --stop-time=5 $f.upa --sout "#std{access=file,mux=raw,dst=s.$f.win.raw}" vlc://quit 2>/dev/null
  run $CMP ref.$f.root.wav s.$f.win.raw "cvlc $f root --start-time=2.5 --stop-time=5" --start-sample $((R*5/2)) --min-samples $((R*5/2-BLK))
  cvlc -q --upa-channels=root,4-6,9 $f.upa --sout "#std{access=file,mux=raw,dst=s.$f.list.raw}" vlc://quit 2>/dev/null
  run $CMP ref.$f.list.wav s.$f.list.raw "cvlc $f --upa-channels=root,4-6,9" --allow-short $BLK
done
cvlc -q ref.orbit.root.wav --sout "#std{access=file,mux=raw,dst=ctl.raw}" vlc://quit 2>/dev/null
echo "     control: VLC's own wav demuxer through the same sout chain drops $(( (576000*6 - $(stat -c %s ctl.raw)) / 6 )) trailing samples"

echo "== 5. cvlc real playback: araw decoder -> audio output (afile capture)"
# The .upa played through the plugin must render byte-identically to VLC playing the reference WAV
# (decoded by 'upa decode') through its own wav demuxer with the same audio output chain.
play() { cvlc -q --aout=afile --audiofile-file="$1" --audiofile-wav --audiofile-format=float32 "${@:2}" vlc://quit 2>/dev/null; }
play p.orbit.root.wav --upa-mode=root orbit.upa;  play c.orbit.root.wav ref.orbit.root.wav
play p.wtc.auto.wav   --upa-mode=auto wtc.upa;    play c.wtc.root.wav   ref.wtc.root.wav
# (stereo only: for >2 channels the reference WAV's own channel mask makes VLC's wav demuxer pick a
#  different speaker layout than the plugin's file-order map, so the renders are not comparable.)
for k in orbit.root wtc.auto:wtc.root; do
  a=${k%%:*}; b=${k##*:}
  if cmp -s p.$a.wav c.$b.wav; then ok "playback $a: $(stat -c %s p.$a.wav) bytes rendered, byte-identical to VLC playing the reference WAV"
  else bad "playback $a differs from reference-WAV playback"; fi
done
python3 "$HERE/test/cmp_float_wav.py" ref.wtc.root.wav p.wtc.auto.wav "info: wtc root render vs int24 ref" --min-snr-db 0 || true

echo "== 6. robustness"
set +e; "$HERE/build/upa_harness" ref.orbit.root.wav hx 1 > hx.log 2>&1; set -e
if grep -q "MODULE upa" hx.log; then bad "WAV claimed by upa"; else ok "non-.upa input (WAV) not claimed by upa"; fi
python3 - <<'PY' > fuzz.list
import random
random.seed(1234)
src = open('orbit.upa', 'rb').read()
hl = int.from_bytes(src[8:12], 'little')
for i in range(200):
    b = bytearray(src)
    k = i % 4
    if k == 0:   b = b[:random.randrange(12, len(b))]                       # truncation
    elif k == 1:                                                           # header bit flips
        for _ in range(random.randint(1, 8)): b[random.randrange(12, hl)] ^= 1 << random.randrange(8)
    elif k == 2:                                                           # index / payload garbage
        for _ in range(random.randint(1, 64)): b[random.randrange(hl, len(b))] = random.randrange(256)
    else:        b[12:hl] = bytes(random.randrange(256) for _ in range(hl - 12))
    n = 'fz%03d.upa' % i; open(n, 'wb').write(b); print(n)
PY
SIG=0; CLAIM=0; OTHER=0
for z in $(cat fuzz.list); do
  set +e; timeout 60 "$HERE/build/upa_harness" $z fzout 1 > fz.log 2>&1; rc=$?; set -e
  if [ $rc -ge 124 ]; then SIG=$((SIG+1)); echo "     crash/timeout rc=$rc on $z"; fi
  if [ $rc = 3 ]; then OTHER=$((OTHER+1)); fi
  if grep -q "MODULE upa" fz.log; then CLAIM=$((CLAIM+1)); fi
  rm -f fzout.*
done
[ $SIG = 0 ] && ok "fuzz: 200 mutated/truncated .upa files, 0 crashes/timeouts ($CLAIM opened by upa and decoded/failed cleanly, $OTHER rejected by upa's probe and taken by another VLC demuxer)" || bad "fuzz: $SIG crashes"
rm -f fz*.upa

echo
[ $FAILS = 0 ] && echo "ALL TESTS PASSED" || echo "$FAILS FAILURE(S)"
exit $FAILS
