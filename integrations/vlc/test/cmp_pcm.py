#!/usr/bin/env python3
"""Compare raw PCM produced by VLC against a reference WAV decoded by 'upa decode'.

usage: cmp_pcm.py REF.wav OUT.raw LABEL [--start-sample N] [--min-samples M] [--allow-short K]
  - OUT must equal REF's data chunk byte-for-byte, starting at sample N (default 0).
  - OUT must contain at least M samples per channel (default: everything from N to the end, minus K).
Prints one PASS/FAIL line; exits non-zero on failure.
"""
import struct, sys, argparse, hashlib

def wav_data(path):
    with open(path, 'rb') as f:
        b = f.read()
    assert b[:4] == b'RIFF' and b[8:12] == b'WAVE', path
    p, fmt = 12, None
    while p + 8 <= len(b):
        cid, sz = b[p:p+4], struct.unpack('<I', b[p+4:p+8])[0]
        if cid == b'fmt ':
            fmt = struct.unpack('<HHIIHH', b[p+8:p+24])
        if cid == b'data':
            return fmt, b[p+8:p+8+sz]
        p += 8 + sz + (sz & 1)
    raise SystemExit('no data chunk in ' + path)

ap = argparse.ArgumentParser()
ap.add_argument('ref'); ap.add_argument('out'); ap.add_argument('label')
ap.add_argument('--start-sample', type=int, default=0)
ap.add_argument('--min-samples', type=int, default=None)
ap.add_argument('--allow-short', type=int, default=0)
a = ap.parse_args()
fmt, ref = wav_data(a.ref)
ch, bits = fmt[1], fmt[5]
frame = ch * bits // 8
with open(a.out, 'rb') as f:
    out = f.read()
total = len(ref) // frame
start = a.start_sample
want = a.min_samples if a.min_samples is not None else total - start - a.allow_short
got = len(out) // frame
seg = ref[start*frame : start*frame + len(out)]
ok = len(out) % frame == 0 and out == seg and got >= want
first_diff = next((i for i in range(min(len(out), len(seg))) if out[i] != seg[i]), None) if out != seg else None
print('%s %s: %d ch x %d-bit, start=%d, %d/%d samples, md5=%s%s' % (
    'PASS' if ok else 'FAIL', a.label, ch, bits, start, got, total - start,
    hashlib.md5(out).hexdigest()[:12],
    '' if first_diff is None else ', first diff at byte %d' % first_diff))
sys.exit(0 if ok else 1)
