#!/usr/bin/env python3
"""Download and convert the 100-track full-length benchmark inputs.

Usage: python3 dl.py [--wav-dir wav] [--jobs 4] [--track100 PATH_TO_light_in_darkness_724.wav]
Tracks 1-99 are fetched from the public URLs in manifest_100.json and converted to WAV with ffmpeg
(bit-exact PCM copy: pcm_s16le / pcm_s24le / pcm_f32le, no metadata). Track 100 is copied from
--track100 (see REPRODUCING.md). Each WAV is checked against pcm_md5 in the manifest.
"""
import json, os, sys, subprocess, hashlib, shutil, argparse
from concurrent.futures import ThreadPoolExecutor
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from wavinfo import wavinfo
HERE = os.path.dirname(os.path.abspath(__file__))
ap = argparse.ArgumentParser(); ap.add_argument('--wav-dir', default=os.path.join(HERE, 'wav'))
ap.add_argument('--jobs', type=int, default=4); ap.add_argument('--track100')
A = ap.parse_args(); D = A.wav_dir; os.makedirs(D, exist_ok=True)
M = json.load(open(os.path.join(HERE, 'manifest_100.json')))

def pcm_md5(f):
    ch, sr, bits, off, n = wavinfo(f); m = hashlib.md5()
    with open(f, 'rb') as h:
        h.seek(off); left = n
        while left > 0:
            b = h.read(min(1 << 24, left))
            if not b: break
            m.update(b); left -= len(b)
    return m.hexdigest()

def job(t):
    n = t['n']; out = f'{D}/t{n:03d}.wav'
    if not (os.path.exists(out) and os.path.getsize(out) > 1000):
        if n == 100:
            if not A.track100 or not os.path.exists(A.track100): return n, 'SKIP #100 (pass --track100 PATH)'
            shutil.copyfile(A.track100, out)
            sp = os.path.join(HERE, 'light_in_darkness_724.spatial.json')
            shutil.copyfile(sp, f'{D}/t100.spatial.json')
        else:
            url = t['source_url']; ext = os.path.splitext(url.split('?')[0])[1].lower() or '.bin'; src = f'{D}/src{n:03d}{ext}'
            r = subprocess.run(['curl', '-sSfL', '--retry', '5', '--retry-delay', '5', '--retry-all-errors', '--connect-timeout', '30', '-o', src, url], capture_output=True, text=True)
            if r.returncode: return n, 'DLERR ' + r.stderr[-100:]
            bits = int(t['bit_depth']); flt = str(t.get('sample_format', '')).startswith('f32')
            codec = 'pcm_f32le' if flt else ('pcm_s16le' if bits == 16 else 'pcm_s24le')
            q = subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', src, '-map', '0:a:0', '-c:a', codec, '-rf64', 'auto', '-map_metadata', '-1', '-fflags', '+bitexact', '-flags:a', '+bitexact', out + '.tmp.wav'], capture_output=True, text=True)
            os.remove(src)
            if q.returncode: return n, 'FFERR ' + q.stderr[-100:]
            os.rename(out + '.tmp.wav', out)
    ok = pcm_md5(out) == t['pcm_md5']
    return n, 'ok' if ok else 'PCM_MD5_MISMATCH'
with ThreadPoolExecutor(A.jobs) as ex:
    res = list(ex.map(job, M))
for n, s in res: print(n, s)
print('DLDONE', sum(s == 'ok' for _, s in res), '/', len(res), 'match pcm_md5')
