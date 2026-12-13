#!/usr/bin/env python3
"""Regenerate the golden conformance vectors (deterministic synthesized audio, ~0.25 s each).
Usage: python3 conformance/generate.py [path/to/upa]   -> writes conformance/vectors/*.upa + SHA256SUMS + manifest.json
Expected hashes are SHA-256 of the decoded PCM written by 'upa decode --raw' (interleaved little-endian,
2 bytes per sample for native 16-bit (format 3), 3 for int24, 4 for float32), which equals the source PCM bit-for-bit."""
import hashlib, json, math, os, struct, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__)); UPA = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "target", "release", "upa")
V = os.path.join(HERE, "vectors"); os.makedirs(V, exist_ok=True)
def wav(path, nch, sr, kind, n, seed):
    rnd = seed
    def rng():
        nonlocal rnd; rnd = (rnd * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF; return (rnd >> 33) / 2**31
    fl = kind == "f32"; bits = 32 if fl else 16 if kind == "i16" else 24; ba = nch * bits // 8
    fmt = struct.pack("<HHIIHHHHIH14s", 0xFFFE, nch, sr, sr * ba, ba, bits, 22, bits, 0, 3 if fl else 1, bytes([0,0,0,0,0x10,0,0x80,0,0,0xAA,0,0x38,0x9B,0x71]))
    data = bytearray()
    for t in range(n):
        for c in range(nch):
            s = 0.35 * math.sin(2 * math.pi * (110 * (c + 1)) * t / sr) + 0.1 * math.sin(2 * math.pi * 3001 * t / sr + c) + (rng() - 0.5) * 0.002
            if kind == "i16in24": v = (int(s * 32767) << 8)
            elif fl: data += struct.pack("<f", s if not (c == 1 and t == 100) else -0.0); continue
            elif kind == "i16": data += struct.pack("<h", int(s * 32767)); continue
            else: v = int(s * 8388607)
            data += (v & 0xFFFFFF).to_bytes(3, "little")
    with open(path, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 4 + 48 + 8 + len(data)) + b"WAVE" + b"fmt " + struct.pack("<I", 40) + fmt + b"data" + struct.pack("<I", len(data)) + data)
VECS = [("stereo_2ch_16_44k1", 2, 44100, "i16", "Native 16-bit stereo 44.1 kHz (format 3, pair root, wasted-LSB frames)"),
        ("stereo_2ch_16in24_44k1", 2, 44100, "i16in24", "16-bit content zero-padded into 24-bit stereo (wasted-LSB shift k = 8)"),
        ("mono_1ch_16_44k1", 1, 44100, "i16", "Native 16-bit mono 44.1 kHz (v1.2 mono root, no Level 2 branch)"),
        ("stereo_2ch_24_48k", 2, 48000, "i24", "Stereo 24/48, default auto root = pair:0,1 (root only, no Level 2)"),
        ("surround_6ch_24_48k", 6, 48000, "i24", "5.1 surround 24/48 (auto root = front pair ch0+ch1 + 4 root-predicted Level 2 branches)"),
        ("hires_8ch_24_96k", 8, 96000, "i24", "8-channel 24/96 (auto front-pair root + 6 Level 2 branches)"),
        ("float_4ch_f32_48k", 4, 48000, "f32", "4-channel 32-bit float / 48 kHz (incl. a -0.0 sample)")]
man = {"format": "UPA1 / codec profile 0x03", "encoder": "libunderpressure 1.2.1 --level default", "hash": "sha256 of 'upa decode --raw' output (interleaved LE PCM)", "vectors": []}
sums = []
with tempfile.TemporaryDirectory() as td:
    for name, nch, sr, kind, desc in VECS:
        n = int(sr * 0.25); w = os.path.join(td, name + ".wav"); wav(w, nch, sr, kind, n, 1234 + nch)
        u = os.path.join(V, name + ".upa"); subprocess.run([UPA, "encode", w, u], check=True, capture_output=True)
        raw = os.path.join(td, name + ".raw"); subprocess.run([UPA, "decode", u, raw, "--raw"], check=True, capture_output=True)
        src = open(w, "rb").read()[12 + 8 + 40 + 8:]; got = open(raw, "rb").read()
        assert src == got, name + ": decode is not bit-exact"
        h = hashlib.sha256(got).hexdigest(); sums.append(f"{h}  {name}.upa")
        man["vectors"].append({"file": f"vectors/{name}.upa", "description": desc, "channels": nch, "sample_rate": sr, "format": "float32" if kind == "f32" else "int16" if kind == "i16" else "int24", "samples_per_channel": n,
                               "upa_bytes": os.path.getsize(u), "upa_sha256": hashlib.sha256(open(u, "rb").read()).hexdigest(), "pcm_sha256": h})
open(os.path.join(HERE, "SHA256SUMS"), "w").write("\n".join(sums) + "\n")
json.dump(man, open(os.path.join(HERE, "manifest.json"), "w"), indent=2); print("\n".join(sums))
