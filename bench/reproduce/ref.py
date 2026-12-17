#!/usr/bin/env python3
"""Reference codecs on the 100-track set: FLAC (-5, -8, -8 -e -p) and WavPack (default, -h, -hhx6).

Usage: python3 ref.py [--wav-dir wav] [--threads 8] [--workers 1]
Same commands as the original v2 harness: flac -s -f <opts> -j<threads>, wavpack -q <opts> --threads=<threads> -y.
FLAC is skipped for #100 (FLAC supports at most 8 channels and no 32-bit float). Decoded output is compared with
the source PCM by MD5. Appends to results/res_ref.jsonl. Reference versions used for the published numbers:
flac 1.5.0, wavpack 5.8.1, ffmpeg 7.1.6.
"""
import os, sys, json, subprocess, time, hashlib, argparse
from concurrent.futures import ThreadPoolExecutor
HERE = os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0, HERE)
from wavinfo import wavinfo
ap = argparse.ArgumentParser(); ap.add_argument('--wav-dir', default=os.path.join(HERE, 'wav')); ap.add_argument('--threads', type=int, default=8); ap.add_argument('--workers', type=int, default=1)
A = ap.parse_args(); TH = str(A.threads)
CFG = [('flac5', ['flac', '-s', '-f', '-5', '-j' + TH]), ('flac8', ['flac', '-s', '-f', '-8', '-j' + TH]), ('flac8ep', ['flac', '-s', '-f', '-8', '-e', '-p', '-j' + TH]),
       ('wv_def', ['wavpack', '-q', '--threads=' + TH, '-y']), ('wv_h', ['wavpack', '-q', '-h', '--threads=' + TH, '-y']), ('wv_hhx6', ['wavpack', '-q', '-hhx6', '--threads=' + TH, '-y'])]
os.makedirs(os.path.join(HERE, 'results'), exist_ok=True); rf = os.path.join(HERE, 'results', 'res_ref.jsonl'); done = set()
if os.path.exists(rf):
    for l in open(rf): r = json.loads(l); done.add((r['n'], r['codec']))
def md5pcm(f):
    ch, sr, bits, off, n = wavinfo(f); m = hashlib.md5()
    with open(f, 'rb') as h:
        h.seek(off); left = n
        while left > 0:
            b = h.read(min(1 << 24, left))
            if not b: break
            m.update(b); left -= len(b)
    return m.hexdigest()
def job(a):
    n, name, cmd = a; src = f'{A.wav_dir}/t{n:03d}.wav'
    W = os.path.join(HERE, 'work', f'ref_{n:03d}_{name}'); os.makedirs(W, exist_ok=True)
    flac = name.startswith('flac'); o = W + ('/c.flac' if flac else '/c.wv'); d = W + '/d.wav'
    ch, sr, bits, off, pcm = wavinfo(src); dur = pcm / (ch * sr * (bits // 8))
    t = time.time(); q = subprocess.run(cmd + [src, '-o', o], capture_output=True, text=True); te = time.time() - t
    rec = dict(n=n, codec=name, pcm=pcm)
    if q.returncode or not os.path.exists(o): rec['err'] = q.stderr[-200:]
    else:
        rec['bytes'] = os.path.getsize(o)
        t = time.time()
        if flac: subprocess.run(['flac', '-s', '-d', '-f', o, '-o', d], capture_output=True)
        else: subprocess.run(['wvunpack', '-q', '--threads=' + TH, '-y', o, '-o', d], capture_output=True)
        td = time.time() - t
        rec.update(pct=100 * rec['bytes'] / pcm, enc_s=te, dec_s=td, enc_xrt=dur / te, dec_xrt=dur / max(td, 1e-9), md5=os.path.exists(d) and md5pcm(d) == md5pcm(src))
    subprocess.run(['rm', '-rf', W]); return rec
jobs = []
for n in range(1, 101):
    if not os.path.exists(f'{A.wav_dir}/t{n:03d}.wav'): continue
    for name, cmd in CFG:
        if name.startswith('flac') and n == 100: continue
        if (n, name) not in done: jobs.append((n, name, cmd))
out = open(rf, 'a')
with ThreadPoolExecutor(A.workers) as ex:
    for rec in ex.map(job, jobs):
        out.write(json.dumps(rec) + '\n'); out.flush(); print(rec['n'], rec['codec'], rec.get('bytes', rec.get('err')), rec.get('md5'), flush=True)
print('REFDONE')
