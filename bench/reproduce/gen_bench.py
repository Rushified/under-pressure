#!/usr/bin/env python3
# Builds bench/100_track_full_benchmark_v2.3.1.{csv,md} from results/res_v231.jsonl (+ t093 max retry) + results/res_v131.jsonl + reference/100_track_full_benchmark_v2.csv (v1.2.1, FLAC, WavPack).
import json,csv,os,sys,statistics
# Paths are relative to this directory (bench/reproduce). Optional: gen_bench.py [outdir] [v231_label] [v131_label]
E=os.path.dirname(os.path.abspath(__file__))
ORIG=os.path.join(E,'reference','100_track_full_benchmark_v2.csv')
OUT=sys.argv[1] if len(sys.argv)>1 else os.path.dirname(E)
L231=sys.argv[2] if len(sys.argv)>2 else 'v231'
L131=sys.argv[3] if len(sys.argv)>3 else 'v131'
def load(lbl):
    d={}
    p=f'{E}/results/res_{lbl}.jsonl'
    if os.path.exists(p):
        for l in open(p):
            r=json.loads(l); d[(r['n'],r['level'])]=r
    return d
new=load(L231); v131=load(L131)
# retry of n=93 max (original row was OOM-killed); originals stay untouched
if os.path.exists(f'{E}/results/res_{L231}_t093max_retry.jsonl'):
    for l in open(f'{E}/results/res_{L231}_t093max_retry.jsonl'):
        r=json.loads(l)
        if 'bytes' in r and r.get('verify') and r.get('md5'): new[(r['n'],r['level'])]=r
ofr={}
if os.path.exists(f'{E}/res_ofr.jsonl'):
    for l in open(f'{E}/res_ofr.jsonl'):
        r=json.loads(l); ofr[r['n']]=r
orig={int(x['n']):x for x in csv.DictReader(open(ORIG))}
LV=['fast','default','max']
def num(s):
    try: return float(s)
    except: return None
rows=[]
for n in range(1,101):
    o=orig[n]; row=dict(n=n,title=o['title'],category=o['category'],channels=o['channels'],bits=o['bits'],sample_rate=o['sample_rate'],duration_s=o['duration_s'],pcm_bytes=int(o['pcm_bytes']))
    for lv in LV:
        for tag,src in (('v231',new),('v131',v131)):
            r=src.get((n,lv))
            row[f'{tag}_{lv}_bytes']=r['bytes'] if r and 'bytes' in r else ''
            row[f'{tag}_{lv}_dec_xrt']=round(r['dec_xrt'],1) if r and 'dec_xrt' in r else ''
            row[f'{tag}_{lv}_enc_xrt']=round(r['enc_xrt'],1) if r and 'enc_xrt' in r else ''
            row[f'{tag}_{lv}_ok']=(bool(r.get('verify')) and bool(r.get('md5')) and r.get('spatial',True)) if r else ''
        row[f'v121_{lv}_bytes']=o[f'upa_{lv}_bytes']; row[f'v121_{lv}_dec_xrt']=o[f'upa_{lv}_dec_xrt']; row[f'v121_{lv}_ok']=o[f'upa_{lv}_bitexact']
    for c in ['flac8','flac8ep','wv_hhx6']:
        row[c+'_bytes']=o[c+'_bytes']
    if n in ofr: row['ofr_max_bytes']=ofr[n].get('bytes','')
    rows.append(row)
cols=list(rows[0].keys())
for r in rows:
    for k in r:
        if k not in cols: cols.append(k)
os.makedirs(OUT,exist_ok=True)
with open(f'{OUT}/100_track_full_benchmark_v2.3.1.csv','w',newline='') as f:
    w=csv.DictWriter(f,fieldnames=cols); w.writeheader(); [w.writerow(r) for r in rows]
CATS=['24-bit stereo','Native 16-bit stereo','Mono','5.1 surround','Ultra High Quality (7.2.4)']
def configs():
    c=[]
    for lv in LV: c.append((f'UPA v2.3.1 {lv}',f'v231_{lv}_bytes'))
    for lv in LV: c.append((f'UPA v1.3.1 {lv}',f'v131_{lv}_bytes'))
    for lv in LV: c.append((f'UPA v1.2.1 {lv}',f'v121_{lv}_bytes'))
    c+= [('FLAC -8','flac8_bytes'),('FLAC -8 -e -p','flac8ep_bytes'),('WavPack -hhx6','wv_hhx6_bytes')]
    if ofr: c.append(('OptimFROG max','ofr_max_bytes'))
    return c
def val(r,k):
    v=r.get(k,''); 
    try: return float(v)
    except: return None
def table(rs):
    # floor per track = min bytes over all real codecs/versions available for that track (estimate not available for full-length tracks)
    fl={}
    for r in rs:
        c=[val(r,k) for _,k in configs() if val(r,k) is not None]
        fl[r['n']]=min(c)
    P=sum(r['pcm_bytes'] for r in rs); F=sum(fl[r['n']] for r in rs)
    out=[f'Floor (best real result per track, weighted): **{100*F/P:.3f}%**','', '| Config | Tracks | Weighted % | Gap to floor (pp) | Median enc xRT | Median dec xRT |','|---|---:|---:|---:|---:|---:|']
    for name,k in configs():
        ok=[r for r in rs if val(r,k) is not None]
        if not ok: out.append(f'| {name} | 0 | n/a | | | |'); continue
        pp=sum(r['pcm_bytes'] for r in ok); b=sum(val(r,k) for r in ok); ff=sum(fl[r['n']] for r in ok)
        dk=k.replace('_bytes','_dec_xrt'); ds=[val(r,dk) for r in ok if dk in r and val(r,dk) is not None]
        md=f'{statistics.median(ds):.0f}' if ds else '—'
        ek=k.replace('_bytes','_enc_xrt'); es=[val(r,ek) for r in ok if ek in r and val(r,ek) is not None]
        me=f'{statistics.median(es):.1f}' if es else '—'
        out.append(f'| {name} | {len(ok)} | {100*b/pp:.3f} | {100*(b-ff)/pp:+.3f} | {me} | {md} |')
    return out
md=['# Under Pressure v2.3.1 — 100-track full-length benchmark (v2 track set)','',
'Full-length inputs of the v2 gauntlet (same 100 tracks, identical PCM sizes/channels/rates as `100_track_full_benchmark_v2.csv`). v1.2.1, FLAC and WavPack columns are reused from that CSV (same inputs). v1.3.1 and v2.3.1 (`cfa1e8a`) were run with `bench/reproduce/run.py` (2 workers x 4 threads). Weighted % = sum(compressed)/sum(PCM).','',
'Speed columns are medians of per-track multiples of real time (xRT). v2.3.1/v1.3.1 were run at 2 workers x 4 threads; the original v2 run used its own harness (8 threads), and the original CSV has no v1.2.1/FLAC/WavPack encode times, so speeds are indicative only and not strictly comparable across versions. #93 max (24-bit 5.1) was OOM-killed in the parallel run and was re-encoded alone with 4 threads, bit-exact verified; its retry row is used here.','',
'Floor = best real result per track among all listed codecs/versions (no estimator lower bound exists for the full-length tracks).','']
allok=sum(1 for r in rows for lv in LV if r[f'v231_{lv}_ok'] is True)
md+= [f'v2.3.1 encodes passing verify + PCM MD5: **{allok}/300**.','', '## Overall','']+table(rows)+['']
for c in CATS:
    rs=[r for r in rows if r['category']==c]
    md+=[f'## {c} ({len(rs)} tracks)','']+table(rs)+['']
open(f'{OUT}/100_track_full_benchmark_v2.3.1.md','w').write('\n'.join(md)+'\n')
print('wrote',OUT,'v231 ok',allok)
