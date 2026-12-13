#!/usr/bin/env python3
"""Check VLC's real playback path (araw decoder -> audio output -> afile, float32 WAV) against the
int24 reference WAV.

usage: cmp_float_wav.py REF_int24.wav OUT_float32.wav LABEL [--min-snr-db 100]
VLC's audio output runs a clock-drift resampler, so this is NOT a bit-exactness check (that is done on
the demuxer output by the harness and the stream-output tests).  It checks clean playback: the full
duration was rendered with no gaps/glitches and matches the reference within the resampler's noise.
"""
import struct, sys, argparse, math
from array import array

def chunks(path):
    b = open(path, 'rb').read()
    p, fmt, data = 12, None, None
    while p + 8 <= len(b):
        cid, sz = b[p:p+4], struct.unpack('<I', b[p+4:p+8])[0]
        if cid == b'fmt ': fmt = struct.unpack('<HHIIHH', b[p+8:p+24])
        if cid == b'data': data = b[p+8:p+8+sz]; break
        p += 8 + sz + (sz & 1)
    return fmt, data

ap = argparse.ArgumentParser()
ap.add_argument('ref'); ap.add_argument('out'); ap.add_argument('label')
ap.add_argument('--min-snr-db', type=float, default=100.0)
a = ap.parse_args()
rf, rd = chunks(a.ref); of, od = chunks(a.out)
rch, och = rf[1], of[1]
n_ref = len(rd) // (3 * rch)
fl = array('f'); fl.frombytes(od[:len(od) - len(od) % 4])
n_out = len(fl) // och
cmpch = min(rch, och)
n = min(n_ref, n_out)
sig = err = 0.0; maxe = 0.0
for i in range(0, n, 7):
    rb = i * 3 * rch
    for c in range(cmpch):
        o = rb + 3 * c
        v = int.from_bytes(rd[o:o+3], 'little', signed=True) / 8388608.0
        d = fl[i * och + c] - v
        sig += v * v; err += d * d; maxe = max(maxe, abs(d))
snr = 10 * math.log10(sig / err) if err > 0 else float('inf')
short = n_ref - n_out
ok = snr >= a.min_snr_db and 0 <= short <= rf[2] // 25 + 64
print('%s %s: rendered %d ch (ref %d), %d/%d samples, SNR %.1f dB, max err %.2f LSB(24-bit)' % (
    'PASS' if ok else 'FAIL', a.label, och, rch, n_out, n_ref, snr, maxe * 8388608.0))
sys.exit(0 if ok else 1)
