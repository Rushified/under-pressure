#!/usr/bin/env bash
# End-to-end test of the FFmpeg integration against libunderpressure's NATIVE v0.2 streaming ABI
# (upa_open_io / upa_decode_segment / upa_dec_*; no compat shim, no temp WAV).
#   FFSRC=/path/to/ffmpeg-7.1  [UPA_LIB=/path/to/libunderpressure]  ./run_tests.sh
# Builds a minimal FFmpeg (demuxer upa + libunderpressure decoder + pcm/wav/md5/framecrc), then checks:
#   1. C ABI test (test_abi_bridge.c) natively   2. pcm mode bit-exact vs 'upa decode' (all, stereo_root, subset)
#   3. segment seek (-ss 5 -t 2)   4. packet mode (-upa_output packet) decoded by the libunderpressure decoder, bit-exact
#   5. UPK1 packets vs an independent Python re-implementation   6. zero temp files   7. mutation fuzz (no signals)
# NOTE: only READS from the libunderpressure tree (headers, built .a, docs/samples, target/release/upa).
# Legacy (old v0.1 library only): UPA_SHIM=1 compiles compat/upa_ext_shim.c into the library and adds -DUPA_EXT_SHIM.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
FFSRC=${FFSRC:?set FFSRC to an FFmpeg 7.1 source tree}
UPA_LIB=${UPA_LIB:-$HERE/../..}
UPA_SHIM=${UPA_SHIM:-}
P=${P:-/tmp/upa-prefix}; T=${T:-/tmp/upat}
FAILS=0; ok() { echo "PASS $*"; }; bad() { echo "FAIL $*"; FAILS=$((FAILS+1)); }
rm -rf "$P" "$T"; mkdir -p "$P/include" "$P/lib/pkgconfig" "$T"
cp "$UPA_LIB/include/underpressure.h" "$HERE/include/underpressure_ext.h" "$P/include/"
cp "$UPA_LIB/target/release/libunderpressure.a" "$P/lib/"
sed -e "s|@prefix@|$P|" -e "s|@VERSION@|2.4.0|" "$HERE/underpressure.pc.in" > "$P/lib/pkgconfig/underpressure.pc"
SHIMDEF=
if [ -n "$UPA_SHIM" ]; then
  gcc -std=gnu99 -O2 -Wall -Wextra -Werror -I"$P/include" -c "$HERE/compat/upa_ext_shim.c" -o "$T/shim.o"
  ar r "$P/lib/libunderpressure.a" "$T/shim.o" 2>/dev/null
  sed -i 's|^Cflags: .*|Cflags: -I${includedir} -DUPA_EXT_SHIM|' "$P/lib/pkgconfig/underpressure.pc"; SHIMDEF=-DUPA_EXT_SHIM
fi
grep -q 'UPA_STREAMING_ABI' "$P/include/underpressure.h" && ok "libunderpressure exports the native streaming ABI (UPA_STREAMING_ABI)" || { [ -n "$UPA_SHIM" ] || bad "underpressure.h lacks the streaming ABI (set UPA_SHIM=1 for an old library)"; }
nm "$P/lib/libunderpressure.a" > "$T/nm.txt" 2>/dev/null || true
for s in upa_open_io upa_segment_count upa_segment_samples upa_decode_segment upa_dec_open upa_dec_close upa_dec_sample_rate upa_dec_format upa_dec_packet_info upa_dec_decode; do
  grep -q " T $s$" "$T/nm.txt" || bad "symbol $s missing from libunderpressure.a"; done
export PKG_CONFIG_PATH=$P/lib/pkgconfig
echo "== 1. C ABI test"
gcc -std=c99 -Wall -Wextra -Werror $SHIMDEF -I"$P/include" "$HERE/test/test_abi_bridge.c" -o "$T/test_abi_bridge" -L"$P/lib" -lunderpressure -lpthread -ldl -lm
"$T/test_abi_bridge" && ok "test_abi_bridge" || bad "test_abi_bridge"

echo "== build FFmpeg"
cd "$FFSRC"; patch -p1 -N < "$HERE/ffmpeg-integration.patch" >/dev/null || true
cp "$HERE/libavformat/upadec.c" libavformat/; cp "$HERE/libavcodec/libunderpressuredec.c" libavcodec/
STAMP="native:$UPA_SHIM:$(md5sum < "$P/lib/pkgconfig/underpressure.pc")"
if [ ! -f config.h ] || [ "$(cat .upa_test_stamp 2>/dev/null)" != "$STAMP" ]; then
  ./configure --disable-everything --disable-autodetect --disable-doc --disable-x86asm --disable-ffplay \
  --enable-libunderpressure --pkg-config-flags=--static --enable-demuxer=upa,wav,nut --enable-decoder=libunderpressure,pcm_s24le,pcm_f32le,pcm_s32le,pcm_s16le \
  --enable-protocol=file,pipe --enable-muxer=wav,nut,framecrc,md5,null --enable-encoder=pcm_s24le,pcm_f32le,pcm_s32le,pcm_s16le \
  --enable-filter=anull,aresample,aformat,anullsink > "$T/configure.log"
  echo "$STAMP" > .upa_test_stamp
fi
if grep -q -- '-DUPA_EXT_SHIM' ffbuild/config.mak && [ -z "$UPA_SHIM" ]; then bad "FFmpeg configured with -DUPA_EXT_SHIM"; fi
touch libavformat/upadec.c libavcodec/libunderpressuredec.c
make -j"$(nproc)" > "$T/make.log" 2>&1 || { tail -30 "$T/make.log"; exit 1; }
W=$(grep -E 'upadec\.c|libunderpressuredec\.c' "$T/make.log" | grep -c -E 'warning|error' || true)
[ "$W" = 0 ] && ok "FFmpeg build: upadec.c + libunderpressuredec.c compiled with 0 warnings, linked against native libunderpressure" || bad "$W diagnostics in upa sources"
F=$FFSRC/ffmpeg
nm "$F" > "$T/nm_ffmpeg.txt" 2>/dev/null || true
if grep -q -E 'upa_shim|mkstemp' "$T/nm_ffmpeg.txt"; then bad "ffmpeg binary contains shim/temp-file code"; else ok "ffmpeg binary: no upa_shim_* and no mkstemp (no temp-WAV path)"; fi

cp "$UPA_LIB"/docs/samples/*.upa "$T/"; cp "$UPA_LIB/target/release/upa" "$T/upa_cli"; cp "$HERE"/test/*.py "$T/"
FILES="spatial_orbit_demo wtc_studio_11ch_24_96"
for m in def max; do P3=$UPA_LIB/../v11r/p3/w10_$m.upa; if [ -f "$P3" ]; then cp "$P3" "$T/wtc_m8$m.upa"; FILES="$FILES wtc_m8$m"; fi; done
cd "$T"; mkdir -p tmpdir; export TMPDIR=$T/tmpdir
TMPS0=$(ls -A /tmp | grep -c -E '^upa_shim' || true)
cmp_ok() { local o; o=$(python3 cmp.py "$1" "$2" "$3"); echo "$o"; echo "$o" | grep -q 'identical=True' || FAILS=$((FAILS+1)); }
slice_ok() { # ref.wav ff.wav start_s dur_s label
  python3 - "$@" <<'PY' || FAILS=$((FAILS+1))
import sys,struct
def data(p):
    b=open(p,'rb').read(); i=12; fmt=None
    while i<len(b):
        cid=b[i:i+4]; sz=struct.unpack('<I',b[i+4:i+8])[0]
        if cid==b'fmt ': fmt=struct.unpack('<HHIIHH',b[i+8:i+24])
        if cid==b'data': return fmt,b[i+8:i+8+sz]
        i+=8+sz+(sz&1)
(fa,da),(fb,db)=data(sys.argv[1]),data(sys.argv[2]); sr,ba=fa[2],fa[4]
if len(sys.argv)>6:   # stream copy: packet = whole segment; output must be whole segments covering [ss, ss+t)
    seg=int(sys.argv[6]); t0=float(sys.argv[3])*sr; t1=t0+float(sys.argv[4])*sr
    k0=int(t0//seg); a=k0*seg*ba; n=len(db); ok=n%(seg*ba)==0 or a+n==len(da)
    ok=ok and db==da[a:a+n] and k0*seg<=t0 and (a+n)//ba>=min(t1,len(da)//ba)
    print("  %s  bytes=%d = segments %d..%d  identical-to-slice=%s"%(sys.argv[5],n,k0,k0+n//(seg*ba)-1,ok)); sys.exit(0 if ok else 1)
a=int(float(sys.argv[3])*sr)*ba; n=int(float(sys.argv[4])*sr)*ba
ok=db==da[a:a+n]
print("  %s  bytes=%d expected=%d  identical-to-slice=%s"%(sys.argv[5],len(db),n,ok)); sys.exit(0 if ok else 1)
PY
}
echo "== 2-5. bit-exact decode vs 'upa decode'"
for n in $FILES; do
  CH=$(python3 -c "import struct,sys;b=open(sys.argv[1],'rb').read(24);print(struct.unpack('<H',b[18:20])[0])" $n.upa)
  ./upa_cli decode $n.upa ref_all.wav --channels all >/dev/null; ./upa_cli decode $n.upa ref_root.wav --channels root >/dev/null
  ./upa_cli decode $n.upa ref_sub.wav --channels 0,1,4,5,6,7 >/dev/null
  $F -v error -y -i $n.upa -c copy ff_all.wav;                               cmp_ok ref_all.wav  ff_all.wav  "$n pcm all ($CH ch)"
  $F -v error -y -upa_mode stereo_root -i $n.upa -c copy ff_root.wav;        cmp_ok ref_root.wav ff_root.wav "$n pcm stereo_root"
  $F -v error -y -upa_channels 0,1,4-7 -i $n.upa -c copy ff_sub.wav;         cmp_ok ref_sub.wav  ff_sub.wav  "$n pcm subset 0,1,4-7"
  SS=$(python3 -c "import struct,sys;b=open(sys.argv[1],'rb').read(28);print(struct.unpack('<I',b[20:24])[0]*struct.unpack('<I',b[24:28])[0])" $n.upa)
  $F -v error -y -ss 5 -t 2 -i $n.upa -c:a pcm_s24le ff_seek.wav;            slice_ok ref_all.wav ff_seek.wav 5 2 "$n pcm -ss 5 -t 2 (sample-accurate)"
  $F -v error -y -ss 5 -t 2 -i $n.upa -c copy ff_seekc.wav;                  slice_ok ref_all.wav ff_seekc.wav 5 2 "$n pcm -ss 5 -t 2 -c copy (whole $SS-sample segments)" $SS
  $F -v error -y -upa_output packet -i $n.upa -c:a pcm_s24le pk_all.wav;     cmp_ok ref_all.wav  pk_all.wav  "$n packet->libunderpressure all"
  $F -v error -y -upa_output packet -upa_mode stereo_root -i $n.upa -c:a pcm_s24le pk_root.wav; cmp_ok ref_root.wav pk_root.wav "$n packet->libunderpressure stereo_root"
  $F -v error -y -upa_output packet -upa_channels 0,1,4-7 -i $n.upa -c:a pcm_s24le pk_sub.wav;  cmp_ok ref_sub.wav  pk_sub.wav  "$n packet->libunderpressure subset 0,1,4-7"
  $F -v error -y -upa_output packet -ss 5 -t 2 -i $n.upa -c:a pcm_s24le pk_seek.wav; slice_ok ref_all.wav pk_seek.wav 5 2 "$n packet -ss 5 -t 2"
  for m in all stereo_root; do python3 pktcheck.py $n.upa $m; done
done
echo "== 6. temp files"
TMPS1=$(ls -A /tmp | grep -c -E '^upa_shim' || true); NT=$(ls -A "$TMPDIR" | wc -l)
[ "$TMPS0" = "$TMPS1" ] && [ "$NT" = 0 ] && ok "zero temp files (/tmp/upa_shim*: $TMPS0 before, $TMPS1 after; TMPDIR empty)" || bad "temp files created ($TMPS0 -> $TMPS1, TMPDIR $NT)"
echo "== 7. fuzz"
FZ=$(python3 fuzz.py); echo "  $FZ"; echo "$FZ" | grep -q "'crash': 0" && ok "fuzz: 0 signals" || bad "fuzz crashes"
echo; [ $FAILS = 0 ] && echo "ALL TESTS PASSED" || echo "$FAILS FAILURE(S)"
exit $FAILS
