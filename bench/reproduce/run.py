#!/usr/bin/env python3
"""Run one UPA binary over the 100-track set and record sizes, timings and bit-exact checks.

Usage: python3 run.py <label> <upa-binary> <levels e.g. fast,default,max> <threads> <workers> [--wav-dir wav] [--only N]
Appends to results/res_<label>.jsonl. Rows already present (including error rows) are skipped, so delete or
rename a failed row's file before retrying it; --only N restricts the run to one track (use a separate label).
Each encode is checked with `upa verify` (bit-exact, plus identical spatial JSON for #100) and by comparing the
MD5 of the decoded PCM with the source PCM.
"""
import os, sys, json, subprocess, time, hashlib, argparse
from concurrent.futures import ThreadPoolExecutor
HERE = os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0, HERE)
from wavinfo import wavinfo
ap = argparse.ArgumentParser(); ap.add_argument('label'); ap.add_argument('bin'); ap.add_argument('levels'); ap.add_argument('threads', type=int); ap.add_argument('workers', type=int)
ap.add_argument('--wav-dir', default=os.path.join(HERE, 'wav')); ap.add_argument('--only', type=int)
A = ap.parse_args()
B = os.path.abspath(A.bin); levels = A.levels.split(','); ns = A.threads
RES = os.path.join(HERE, 'results'); os.makedirs(RES, exist_ok=True)
rf = f'{RES}/res_{A.label}.jsonl'; done = set()
if os.path.exists(rf):
    for l in open(rf): r = json.loads(l); done.add((r['n'], r['level']))
out = open(rf, 'a')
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
    n, lv = a
    src = f'{A.wav_dir}/t{n:03d}.wav'; sp = f'{A.wav_dir}/t{n:03d}.spatial.json'
    spf = ['--spatial', sp] if os.path.exists(sp) else []
    W = os.path.join(HERE, 'work', f'{A.label}_{n:03d}_{lv}'); os.makedirs(W, exist_ok=True); o = W + '/c.upa'
    ch, sr, bits, off, pcm = wavinfo(src); dur = pcm / (ch * sr * (bits // 8))
    t = time.time(); q = subprocess.run([B, 'encode', src, o, '--level', lv, '--threads', str(ns)] + spf, capture_output=True, text=True); te = time.time() - t
    rec = dict(label=A.label, n=n, level=lv, pcm=pcm, dur=dur, ch=ch)
    if q.returncode or not os.path.exists(o):
        rec['err'] = (q.stderr or '')[-200:] or f'returncode {q.returncode}'; subprocess.run(['rm', '-rf', W]); return rec
    rec['bytes'] = os.path.getsize(o)
    t = time.time(); subprocess.run([B, 'decode', o, W + '/d.wav', '--threads', str(ns)], capture_output=True, text=True); td = time.time() - t
    q3 = subprocess.run([B, 'verify', src, o, '--threads', str(ns)] + spf, capture_output=True, text=True)
    v = q3.stdout.replace(' ', '')
    md5ok = os.path.exists(W + '/d.wav') and md5pcm(W + '/d.wav') == md5pcm(src)
    rec.update(pct=100 * rec['bytes'] / pcm, enc_s=te, dec_s=td, enc_xrt=dur / te, dec_xrt=dur / max(td, 1e-9), verify=('"bitexact":true' in v), md5=md5ok)
    if spf: rec['spatial'] = ('"spatial_json_identical":true' in v)
    subprocess.run(['rm', '-rf', W])
    return rec
ns_range = [A.only] if A.only else range(1, 101)
jobs = [(n, lv) for n in ns_range for lv in levels if (n, lv) not in done and os.path.exists(f'{A.wav_dir}/t{n:03d}.wav')]
with ThreadPoolExecutor(A.workers) as ex:
    for rec in ex.map(job, jobs):
        out.write(json.dumps(rec) + '\n'); out.flush()
        print(rec['n'], rec['level'], rec.get('bytes', rec.get('err')), rec.get('verify'), rec.get('md5'), flush=True)
print('RUNDONE', A.label)
