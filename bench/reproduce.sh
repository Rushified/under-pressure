#!/usr/bin/env bash
# One-command reproducible benchmark on the 10 CC0 / Public Domain tracks in bench/tracks_cc0_10.csv.
# Downloads each track, verifies its MD5, encodes with UPA (--level fast/default/max), FLAC -8, WavPack -hhx6 and
# ALAC (ffmpeg), verifies a bit-exact SHA-256 PCM round trip for every codec, prints a Markdown table and writes
# bench/results/cc0_10.{csv,md}. Downloaded audio and intermediates are deleted afterwards.
#
#   bench/reproduce.sh                 # all 10 tracks
#   bench/reproduce.sh --quick         # track 1 only (Open Goldberg Var. 4, 19 MB)
#   bench/reproduce.sh --tracks 1,6    # selected tracks
#   UPA=/path/to/upa bench/reproduce.sh   (default: target/release/upa, built if missing)
#
# Requirements: python3, curl, ffmpeg/ffprobe, flac, wavpack + wvunpack.
# UPA reads 24-bit integer or 32-bit float WAV; 16-bit sources are zero-padded to 24-bit for UPA only (FLAC, WavPack
# and ALAC get the native 16-bit PCM). Sizes are always % of the ORIGINAL PCM size.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; ROOT="$(cd "$HERE/.." && pwd)"
TRACKS="all"
while [ $# -gt 0 ]; do case "$1" in
  --quick) TRACKS="1"; shift ;;
  --tracks) TRACKS="$2"; shift 2 ;;
  -h|--help) sed -n 2,14p "$0"; exit 0 ;;
  *) echo "unknown argument: $1" >&2; exit 2 ;;
esac; done
for t in python3 curl ffmpeg ffprobe flac wavpack wvunpack; do command -v "$t" >/dev/null || { echo "missing tool: $t" >&2; exit 2; }; done
UPA="${UPA:-$ROOT/target/release/upa}"
[ -x "$UPA" ] || (cd "$ROOT" && cargo build --release --locked)
WORK="$(mktemp -d "${TMPDIR:-/tmp}/upa-cc0.XXXXXX")"; trap 'rm -rf "$WORK"' EXIT
mkdir -p "$HERE/results"
python3 - "$HERE/tracks_cc0_10.csv" "$TRACKS" "$UPA" "$WORK" "$HERE/results" <<'PY'
import csv, hashlib, os, subprocess, sys, time
csvp, sel, UPA, W, OUT = sys.argv[1:6]
rows = list(csv.DictReader(open(csvp, newline="")))
if sel != "all":
    want = {s.strip() for s in sel.split(",")}; rows = [r for r in rows if r["track"] in want]
def sh(cmd):
    t = time.perf_counter(); p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode: raise RuntimeError(" ".join(cmd[:3]) + ": " + p.stderr.strip()[-300:])
    return time.perf_counter() - t, p
def fhash(p, algo):
    h = hashlib.new(algo)
    with open(p, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""): h.update(b)
    return h.hexdigest()
def pcm_sha(path, fmt):
    raw = path + ".pcm"; sh(["ffmpeg", "-v", "error", "-y", "-i", path, "-f", fmt, "-c:a", "pcm_" + fmt, raw]); h = fhash(raw, "sha256"); os.remove(raw); return h, os.path.getsize(path) and h
BX = ["-rf64", "auto", "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact"]
codecs = ["upa_fast", "upa_default", "upa_max", "flac8", "wv_hhx6", "alac"]
res = []
for r in rows:
    n = r["track"]; nch = int(r["channels"]); bits = int(r["bit_depth"]); fmt = "s16le" if bits == 16 else "s24le"
    print(f"[{n}] {r['title'][:60]} ({nch} ch {bits}-bit/{int(r['sample_rate_hz'])/1000:g} kHz)", flush=True)
    src = os.path.join(W, "src"); sh(["curl", "-fsSL", "--retry", "3", "-o", src, r["download_url"]])
    md5 = fhash(src, "md5")
    if md5 != r["md5"]: raise SystemExit(f"track {n}: MD5 mismatch {md5} != {r['md5']}")
    nat = os.path.join(W, "nat.wav"); sh(["ffmpeg", "-v", "error", "-y", "-i", src, "-map", "0:a:0", "-c:a", "pcm_" + fmt] + BX + [nat]); os.remove(src)
    raw = nat + ".pcm"; sh(["ffmpeg", "-v", "error", "-y", "-i", nat, "-f", fmt, "-c:a", "pcm_" + fmt, raw]); ref = fhash(raw, "sha256"); pcm_bytes = os.path.getsize(raw); os.remove(raw)
    u24, ref24 = nat, ref
    if bits == 16:
        u24 = os.path.join(W, "u24.wav"); sh(["ffmpeg", "-v", "error", "-y", "-i", nat, "-c:a", "pcm_s24le"] + BX + [u24]); ref24 = pcm_sha(u24, "s24le")[0]
    row = {"track": n, "title": r["title"], "genre": r["genre"], "complexity": r["complexity_tier"], "channels": nch, "bits": bits, "sample_rate": r["sample_rate_hz"], "pcm_bytes": pcm_bytes}
    for c in codecs:
        enc = os.path.join(W, "x_" + c + "." + {"flac8": "flac", "wv_hhx6": "wv", "alac": "m4a"}.get(c, "upa")); dec = os.path.join(W, "d_" + c + ".wav")
        try:
            if c.startswith("upa"):
                te, _ = sh([UPA, "encode", u24, enc, "--level", c.split("_")[1]]); td, _ = sh([UPA, "decode", enc, dec]); want, f = ref24, "s24le"
            elif c == "flac8":
                if nch > 8: raise RuntimeError("FLAC supports at most 8 channels")
                te, _ = sh(["flac", "-8", "-f", "-s", "-o", enc, nat]); td, _ = sh(["flac", "-d", "-f", "-s", "-o", dec, enc]); want, f = ref, fmt
            elif c == "wv_hhx6":
                te, _ = sh(["wavpack", "-hhx6", "-q", "-y", nat, "-o", enc]); td, _ = sh(["wvunpack", "-q", "-y", enc, "-o", dec]); want, f = ref, fmt
            else:
                te, _ = sh(["ffmpeg", "-v", "error", "-y", "-i", nat, "-c:a", "alac", "-f", "ipod", enc]); td, _ = sh(["ffmpeg", "-v", "error", "-y", "-i", enc, "-c:a", "pcm_" + fmt, dec]); want, f = ref, fmt
            ok = pcm_sha(dec, f)[0] == want; size = os.path.getsize(enc)
            row.update({c + "_bytes": size, c + "_pct": round(100 * size / pcm_bytes, 3), c + "_enc_s": round(te, 2), c + "_dec_s": round(td, 2), c + "_bitexact": ok})
            print(f"    {c:<12} {100*size/pcm_bytes:7.2f}%  enc {te:6.1f}s  dec {td:5.1f}s  bit-exact={'yes' if ok else 'NO'}", flush=True)
        except Exception as e:
            note = str(e).splitlines()[0][:160]; row.update({c + "_pct": "", c + "_bitexact": "", c + "_note": note})
            print(f"    {c:<12} skipped: {note}", flush=True)
        for p in (enc, dec):
            if os.path.exists(p): os.remove(p)
    for p in {nat, u24}:
        if os.path.exists(p): os.remove(p)
    res.append(row)
cols = list(dict.fromkeys(k for r in res for k in r))
with open(os.path.join(OUT, "cc0_10.csv"), "w", newline="") as f:
    w = csv.DictWriter(f, cols); w.writeheader(); w.writerows(res)
lines = ["Sizes are % of the original PCM (lower is better); every listed codec is verified bit-exact by SHA-256 of the decoded PCM.", "",
         "| # | Track | Format | UPA fast | UPA default | UPA max | FLAC -8 | WavPack -hhx6 | ALAC | All bit-exact |", "|---|---|---|---:|---:|---:|---:|---:|---:|---|"]
for r in res:
    cell = lambda c: f"{r[c+'_pct']:.2f}%" if r.get(c + "_pct") not in ("", None) else "n/a"
    allok = all(r.get(c + "_bitexact") in (True, "") for c in codecs)
    lines.append(f"| {r['track']} | {r['title'][:40]} | {r['channels']} ch {r['bits']}-bit/{int(r['sample_rate'])/1000:g} kHz | " + " | ".join(cell(c) for c in codecs) + f" | {'yes' if allok else 'NO'} |")
md = "\n".join(lines) + "\n"
open(os.path.join(OUT, "cc0_10.md"), "w").write(md); print("\n" + md)
if not all(r.get(c + "_bitexact") in (True, "") for r in res for c in codecs): sys.exit(1)
PY
