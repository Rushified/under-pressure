# Under Pressure (.upa)

**Original lossless hi-res & 360° spatial audio compression format — Rust/C codec library and live WebAssembly player.**

[▶ Live WebAssembly player](https://rushified.github.io/under-pressure/) · Apache-2.0 · pure Rust `std`, zero runtime dependencies · C ABI

`libunderpressure` is the reference v1 encoder/decoder. Every sample is restored **bit-exact** (24-bit integer or 32-bit float), and per-segment checksums are verified on every decode.

## The 3-level tree

A `.upa` file is a tree, not a flat interleaved stream. A front-loaded byte-offset index (per 1-second segment × per branch: length + checksum) lets a player read **only the branches it needs**.

| Level | Name | Contents | Who reads it |
|---|---|---|---|
| **1** | **Stereo Root** | A lossless stereo signal: either a stereo downmix (static bed pans + dynamic object pans from the spatial metadata), or a chosen master pair (`--root pair:a,b`, for example the main L/R mics) | Phones, car stereos, earbuds — anything stereo |
| **2** | **Primary Channel Branches** | One independently addressable branch per discrete channel (bed speakers, objects, extra mics). Integer branches may be predicted from the root | Surround rigs, DAWs, mixing and editing |
| **3** | **Spatial Leaves** | Per-object spatial metadata (azimuth, elevation, distance, gain… at the metadata frame rate) attached to its channel branch, plus a static template. The original spatial JSON is rebuilt byte-for-byte | Object renderers, binaural/HRTF, spatial radar |

Codec profile 0x01: 20 ms frames (configurable), a 1-byte flag for silent frames, integer-exact LPC (order ≤ 12, Levinson, Q15 coefficients) plus fixed predictors, per-frame L/R · L/S · R/S · M/S on the root, and rANS (32-bit state, 12-bit probabilities) over a 130-symbol exponent/half-octave bucket alphabet plus raw mantissa bits. Float32 is bit-exact through a per-frame max-exponent split.

## Verified v1 benchmarks

All results are bit-exact round trips (every sample compared).

| Material | Under Pressure | Comparison |
|---|---|---|
| **Dream clip**, 30 s, 128 channels (7.2.4 bed + 115 objects), 32-bit float / 384 kHz, 5.90 GB PCM | **60.28%** (3,555.30 MB; 31 s encode; 0.72 MB embedded spatial leaves) | Smaller than WavPack `-hh` (61.9%) and `-hhx6` (60.9%) |
| **11-ch 24-bit / 96 kHz studio master** (Kimiko Ishizaka, *The Open Well-Tempered Clavier*, Public Domain), 603.50 MB PCM | **30.90%** (186.50 MB) in **3.2 s** | FLAC `-8 -e -p` 28.76% in 282 s; WavPack `-hhx6` 29.42% in 424 s. Under Pressure trades about 1.5–2 points of size for **88×–132× faster** encoding |

Selective reads on the Dream clip: Level 1 stereo only = **1.37%** of the file, the 7.2.4 bed preset = **8.68%**.

### Bundled web demo clips (`docs/samples/`)

| Clip | Format | Size | Of raw PCM | Level 1 read | WASM decode in Node 24 (L1 / L1+L2 / L3 leaves) |
|---|---|---|---|---|---|
| `wtc_studio_11ch_24_96.upa` — 9.5 s from 1:52 of the studio master, 50 ms fades, pair root = Main 1 L/R | 11 ch, 24-bit / 96 kHz | 9.43 MB | 32.84% | 19.38% | 80 ms (119× RT) / 340 ms (28× RT) / 0.6 ms |
| `spatial_orbit_demo.upa` — original 12 s synth piece, 7.1 bed + 4 orbiting objects, 100 Hz spatial leaves | 12 ch, 24-bit / 48 kHz | 7.61 MB | 38.49% | 21.35% | 41 ms (294× RT) / 260 ms (46× RT) / 5.3 ms |

Both clips decode through `docs/underpressure.wasm` with **0 mismatched samples** against the source WAV, and the spatial JSON is rebuilt byte-identical (`wasm/test_node.js`).

## Build

```sh
cargo build --release          # target/release/upa, libunderpressure.{so,a}
cargo test --release
```

CLI:

```sh
upa encode in.wav out.upa [--root pair:0,1] [--spatial in.spatial.json] [--frame-ms 20] [--preset "bed=0-7;objects=8-11"]
upa decode in.upa out.wav --channels root|all|0-7|preset:bed
upa verify in.wav in.upa [--channels root] [--spatial in.spatial.json]
upa info in.upa
```

Inputs are WAV / RF64 / WAVE_FORMAT_EXTENSIBLE, 24-bit integer or 32-bit float.

### WebAssembly

```sh
rustup target add wasm32-unknown-unknown
cd wasm && cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/underpressure_wasm.wasm ../docs/underpressure.wasm
node test_node.js ../docs/underpressure.wasm '[{"upa":"…","wav":"…","json":"…"}]'
```

The wasm module (about 118 KB, no imports, no wasm-bindgen) exports: `upa_alloc`, `upa_open(ptr,len)`, `upa_info()` (JSON: rate, depth, channels, duration, root/branch/spatial bytes, ratio), `upa_begin()`, `upa_decode_seg(mode, seg)` (mode 1 = Level 1 root only, mode 2 = every channel, planar f32 at `upa_out_ptr()`), `upa_spatial()` (Level 3 JSON), and `upa_bytes_read()` (exact bytes the decoder touched).

## C ABI

```c
#include "underpressure.h"   // link target/release/libunderpressure.a -lpthread -ldl -lm

upa_encode_file("in.wav", "out.upa", "in.spatial.json" /* or NULL */, 20.0, 0, 1 /* pair root; -1,-1 = downmix */);

UpaReader *r = upa_open("out.upa");
printf("%u ch @ %u Hz\n", upa_channels(r), upa_sample_rate(r));
int32_t root[] = { -1 };                     // -1 = Level 1 stereo root
uint64_t bytes = 0;
if (upa_decode_to_wav(r, "stereo.wav", root, 1, &bytes) != 0) puts(upa_last_error());
upa_close(r);
```

Only the byte ranges of the selected branches are read from disk. A C test lives in `ctest/test.c`.

### Streaming ABI (v0.2, additive)

For media frameworks (FFmpeg, VLC, DAWs, HTTP players) the same header also exports caller-supplied I/O, per-segment decode and a packet decoder - no temp files, no whole-file decode:

```c
static int32_t my_read(void *o, uint64_t off, void *buf, size_t len) { /* pread / avio / stream_t / HTTP Range */ }
UpaIO io = { ctx, file_size, my_read, NULL };
UpaReader *r = upa_open_io(&io);                  // reads only the header + index
int32_t sel[] = { -1 };                           // Level 1 stereo root (or master channel indices)
uint64_t n;  size_t cap = (size_t)upa_segment_samples(r) * 2 * 3;  uint8_t *pcm = malloc(cap);
upa_decode_segment(r, 5, sel, 1, pcm, cap, &n);   // seek = pick a segment; reads only that segment's branches
printf("%llu bytes read so far", (unsigned long long)upa_bytes_read(r));
upa_close(r);
```

Output is interleaved packed little-endian PCM exactly as in a WAV data chunk (3 bytes int24 / 4 bytes float32). `upa_dec_open/upa_dec_packet_info/upa_dec_decode/upa_dec_close` decode the "UPK1" segment packets produced by the FFmpeg demuxer (output: 32-bit words, int24 MSB-aligned or float). Contract: `integrations/ffmpeg/include/underpressure_ext.h`; tests: `tests/streaming.rs`.

## Live player

`docs/` is a dependency-free page (GitHub Pages from `main /docs`) built for a Tesla touchscreen (landscape, dark, 56–96 px tap targets) and Android phones:

- Tracks: the Studio 11-ch piano master, the 360° Spatial Orbit demo, or **Load Local .upa File**
- Tree level: **Level 1 Stereo Root** (decodes only root bytes, shows the % of the file read), **Level 2 All Channels**, **Level 3 Spatial + Radar** (live top-down 360° radar and per-object panner automation from the spatial leaves)
- Listening rig: **Cybertruck Cabin** (equal-power speakers, cabin EQ and a short room), **WH-1000XM4** (HRTF binaural), **Basic Stereo**
- Telemetry: sample rate, bit depth, channels, raw PCM vs `.upa` vs selective bytes, ratio, WASM decode time and × real-time

## License

Apache License 2.0 (see `LICENSE`). The studio excerpt is from Kimiko Ishizaka's *The Open Well-Tempered Clavier* master tracks, released to the Public Domain. The orbit demo is original synthesized audio.

## v1.1 refinements (branch v1.1-tuning, not yet released)

- **Frame mode 6 - cascaded sign-sign LMS after LPC:** integer Q14 sign-sign LMS cascade on the LPC residual (6 presets, from 8 taps up to 256+32+4 taps), one preset byte of side info, chosen per frame only when it codes smaller.
- **Frame mode 5 - cross-root FIR for Level 2 branches:** taps 0..K on the Level 1 Stereo Root (L and R), whitened by the branch's own LPC filter; predicts from the root only, never from sibling branches.
- **Faster encoder:** LPC candidates ranked on a 1/8 subsample with exact cost on the top 4 (UPA_EXHAUSTIVE=1 restores the full search), plus a coordinate-descent adaptive-rANS parameter search.
- **Hardened decoder:** header size limits checked before allocation, 6,000-input malformed-file fuzz test (tests/edge_fuzz.rs), and edge-case suite (silence, impulses, clipped, ultrasonic, 5 ms frames).
- v1.1 decoders still read v1.0 (profile 0x01) files. Encoder switches: UPA_NO_LMS=1, UPA_NO_XFIR=1.

### v1.1 second pass (speed): frame mode 7 SIMD LMS

Frame mode 7 replaces mode 6 in the encoder: the same cascaded sign-sign LMS, redefined on saturated i16 history and wrapping i16 weights with a wrapping i32 dot product, so SSE2, AVX2 (runtime-detected), WASM SIMD128 and scalar builds are bit-identical (`tests/lms_simd.rs`). Presets sharing a first stage reuse its output during the encoder search, and two longer cascades were added (512+32+4 and 1024+256+16). Cross-root FIR (mode 5) is now opt-in (`UPA_XFIR=1`); modes 5 and 6 still decode.

| 11-ch 24/96 master (8 threads) | 6bfde2b | this pass |
|---|---|---|
| `--level max` size | 162,455,381 B (26.92%) | **162,110,408 B (26.86%)** |
| `--level max` encode / decode | 51.6 s / 15.9 s | **28.3 s / 6.2 s** |
| default 20 ms size | 178,393,829 B (29.56%) | **178,036,302 B (29.50%)** |
| default encode / decode | 26.6 s / 3.1 s | 24.3 s / 4.1 s (long LMS cascades now also run on 20 ms frames) |
| WASM L1+L2 decode, 9.5 s clip, max | 4,869 ms (2.0x RT) | **1,804 ms (5.3x RT)** |

The wasm module is built with `+simd128` (`wasm/.cargo/config.toml`). Without SIMD the 1024-tap preset decodes slower than real time (7.9 s for the 9.5 s clip).

### v1.1 third pass: segment-level stateful frames (modes 8 and 9)

Frame mode 8 carries state across the frames of one (branch, 1 s segment) chain and resets at every segment boundary, so 1 s seeking and Level 2 branch independence are unchanged:

- **Continuous SIMD sign-LMS**: one cascade preset per chain; weights and history continue frame to frame (no 20 ms cold start). Frame-by-frame decode is bit-identical to one pass over the segment (`tests/lms_simd.rs`).
- **Warm LPC history** (last 32 samples, root-prediction aware) and an optional 1-bit **LPC coefficient reuse**.
- **rANS table reuse** (1 flag bit) and a carried **adaptive-scale accumulator** (no per-frame mean).
- The Level 1 root picks one stereo mode per segment; each substream is a mode-8 chain.
- Float mode 9: one exponent per (branch, segment) so the integer part is continuous and coded as a mode-8 chain (short LMS cascades only).
- Decoders process chains in order and batch several segments to keep all threads busy. Every older mode (v1.0, modes 2-7) still decodes. Encoder switches: `UPA_NO_STATEFUL=1`, `UPA_NO_FLOAT_CHAIN=1`, `UPA_ST_PRESETS=1,2,...`.

| 11-ch 24/96 master (8 threads) | 5a4903e | this pass |
|---|---|---|
| default 20 ms size | 178,036,302 B (29.50%) | **160,017,229 B (26.51%)** |
| `--level max` size | 162,110,411 B (26.86%) | **158,276,756 B (26.23%)** |
| default encode / decode | 24.6 s / 4.0 s | 25.7 s / 6.0 s |
| `--level max` encode / decode | 25.3 s / 6.0 s | 25.1 s / 6.5 s |

