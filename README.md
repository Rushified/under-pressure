# Under Pressure (.upa)

**Original lossless hi-res & 360° spatial audio compression format — Rust/C codec library, streaming C ABI, and live WebAssembly player.**

> **Pre-production notice:** all releases currently on GitHub (v1.2.1, v2.3.1 and v2.4.0, i.e. v1.x through v2.4.0) are **pre-production proof-of-concept releases**. This is active R&D, and the format is not yet frozen for long-term archival use.


[▶ Live WebAssembly player](https://rushified.github.io/under-pressure/) · Apache-2.0 · pure Rust `std`, zero runtime dependencies · C ABI · v2.4.0 · [Release v2.4.0](https://github.com/Rushified/under-pressure/releases/tag/v2.4.0) · [100-track benchmark](bench/100_track_full_benchmark_v2.4.md) · [Reproduce the benchmark](bench/reproduce/REPRODUCING.md)

`libunderpressure` is the reference encoder/decoder. Every sample is restored **bit-exact** (16-bit or 24-bit integer, or 32-bit float), and per-segment checksums are verified on every decode.

## The 3-level tree

A `.upa` file is a tree, not a flat interleaved stream. A front-loaded byte-offset index (per 1-second segment × per branch: length + checksum) lets a player read **only the branches it needs**.

| Level | Name | Contents | Who reads it |
|---|---|---|---|
| **1** | **Stereo Root** | A lossless stereo signal: either a stereo downmix (static bed pans + dynamic object pans from the spatial metadata), or a chosen master pair (`--root pair:a,b`, for example the main L/R mics). **2-channel input defaults to `pair:0,1`** (the stereo signal *is* the root, no redundant Level 2 branches); mono and multichannel default to the downmix root (`--root auto|downmix|pair:a,b`) | Phones, car stereos, earbuds — anything stereo |
| **2** | **Primary Channel Branches** | One independently addressable branch per discrete channel (bed speakers, objects, extra mics). Integer branches may be predicted from the root | Surround rigs, DAWs, mixing and editing |
| **3** | **Spatial Leaves** | Per-object spatial metadata (azimuth, elevation, distance, gain… at the metadata frame rate) attached to its channel branch, plus a static template. The original spatial JSON is rebuilt byte-for-byte | Object renderers, binaural/HRTF, spatial radar |

**How big is Level 1?** The stereo root typically accounts for **~18–31% of the `.upa` file**, depending on channel count and inter-channel correlation: the more channels there are, and the less well Level 2 compresses relative to the root, the smaller the root's share. Examples: **18.8%** on the 11-ch 24/96 studio master clip (`wtc_studio_11ch_24_96.upa`, pair root) and **30.8% (~31%)** on the 12-ch `spatial_orbit_demo.upa` (downmix root), where the stateful LMS stage compresses the Level 2 channels so hard that the root becomes a larger share of a much smaller file. Stereo-only playback therefore reads roughly a fifth to a third of the bytes.

Codec profile 0x02 (v1.1): per (branch, 1 s segment) **stateful chains** (frame mode 8) — integer-exact LPC (order ≤ 32) with warm history and coefficient reuse, then one continuous **SIMD sign-sign LMS cascade** (Q14, up to 1024+256+16 taps, bit-identical on SSE2 / AVX2 / WASM SIMD128 / scalar), then adaptive-scale rANS with table reuse. State resets at every segment boundary, so 1 s seeking and Level 2 branch independence are unchanged. Float32 is bit-exact through a per-segment max-exponent split (mode 9). Current decoders read every v1.0 (profile 0x01) file.

## Encoder levels

| Level | CLI | Rust | C | LMS cascade presets searched | Frames |
|---|---|---|---|---|---|
| **Fast** | `--level fast` | `Level::Fast` | `UPA_LEVEL_FAST` | 1, 2, 3, 4, 5 | 20 ms × 50 per 1 s segment |
| **Default** | `--level default` (or omitted) | `Level::Default` | `UPA_LEVEL_DEFAULT` | 1–6 (up to 256+32+4 taps) | 20 ms × 50 |
| **Max** | `--level max` | `Level::Max` | `UPA_LEVEL_MAX` | 1–8 (adds 512+32+4 and 1024+256+16 taps) | 16384 samples @ 96 kHz (~170.7 ms) × 6 |

Every level writes the same bitstream and decodes with the same decoder; the level only bounds what the encoder searches (and therefore how much decode work a file can ask for). 32-bit float stems always use the short cascades 1, 2, 3, 5. `UPA_ST_PRESETS=1,2,…` (env) or `EncodeOptions::lms_presets` override the preset list; `--frame-ms` / `--seg-frames` still override the frame geometry.

### v2.4 presets and features

Since v2.4 the CLI preset lineup is **`default`**, **`max`** and **`ultra`** (`--level` or `-p`). `--level fast` is still accepted and means `default`; the library `Level::Fast` and C level 0 are unchanged for existing callers (deprecated).

| Preset | CLI | Rust | C level | Role |
|---|---|---|---|---|
| **Default** | `--level default` (or omitted) | `Level::Default` | 1 | All-rounder; fastest decode of the three |
| **Max** | `--level max` | `Level::Max` | 2 | Smallest files on this 100-track corpus; tries several encoder plans and keeps the smallest |
| **Ultra** | `--level ultra` | `Level::Ultra` | 3 | Aimed at high channel counts (up to 128 channels tested): bounded plans, LMS cascades of at most 512 taps, two-partner prediction. Never larger than `max`; on the 100-track corpus (at most 13 channels) its output is byte-identical to `max` |

- **Profile 0x05** (SPEC section 9): root-solved Level 2 channels, including the joint 2x2 root-solve, and partner-predicted channels (one or two partners, integer or float32). A 2.4 encoder writes 0x05 only when a file uses one of these tools; otherwise it writes 0x04. The 2.4 decoder reads profiles 0x01-0x05; 2.3.1 decoders cannot read 0x05 files.
- **ADM BWF**: `bext`, `chna` and `axml` chunks are kept byte-exact, `chna`/`axml` become a per-channel descriptor table (`upa_channels`: name, role, hierarchical group) with group presets, and ADM `audioBlockFormat` position/gain keyframes become Level 3 spatial object series. `upa decode`/`verify --channels` accept channel names and group names; `upa info` lists descriptors and ADM chunk sizes.
- **Stem and render bundling**: `upa encode --manifest <manifest.json> <out.upa>` and `--render <name>:<wav>` pack stems of different lengths and derived renders into one `.upa`; `upa decode <in.upa> --manifest-out <dir>` extracts each WAV bit-exact at its original frame count.
- **128 channels**: the format allows up to 4096 channels; v2.4 was exercised on 128-channel files, where `ultra` is the intended preset (leadme128 60 s: `max` 40.907% -> `ultra` 40.334%, encode 2977 s -> about 80 s).
- **Memory budget**: `max` plans start only when their estimated working set fits the budget (`UPA_MEM_MB`, default 80% of available memory); output bytes are unchanged.
## Benchmarks: v2.4 on the 100-track full-length gauntlet

Full-length inputs of the v2 100-track gauntlet (identical PCM sizes, channels and sample rates). Weighted % = sum(compressed)/sum(PCM). The floor is the best real result per track among v2.4 `default`/`max`/`ultra` and all earlier listed results (v2.3.1, v1.3.1, v1.2.1, FLAC, WavPack -hhx6), because no estimator lower bound exists for the full-length tracks; where v2.4 `max` is itself the best, its gap is 0.000. Deltas are percentage points of PCM; negative means smaller. All 300 v2.4 runs (100 tracks x `default`, `max`, `ultra`) pass `upa verify` bit-exact plus decoded-PCM MD5. `ultra` output is byte-identical to `max` on all 100 tracks of this corpus; its advantage shows above 12 channels (for example 128-channel files, see SPEC 9.5). Full per-track data: [`bench/100_track_full_benchmark_v2.4.csv`](bench/100_track_full_benchmark_v2.4.csv); details: [`bench/100_track_full_benchmark_v2.4.md`](bench/100_track_full_benchmark_v2.4.md). Previous release: [`bench/100_track_full_benchmark_v2.3.1.md`](bench/100_track_full_benchmark_v2.3.1.md); the input files can be rebuilt with [`bench/reproduce/REPRODUCING.md`](bench/reproduce/REPRODUCING.md).

**Summary.** At `max`/`ultra`, v2.4 is smaller than WavPack `-hhx6` on **100/100** tracks and smaller than FLAC `-8 -e -p` on **99/99** tracks. `default` is smaller than WavPack on 87/100 (all 13 losses are 24-bit stereo) and smaller than FLAC on 97/99 (#1 and #27). Compared with v2.3.1, the gains are on multichannel tracks only: #94 (-0.193 pp), #95 (-6.061 pp) and #100 7.2.4 (-4.850 pp); mono and stereo (#1-#87) are unchanged, with no regressions. `max` saved 50.6 MB versus v2.3.1 `max` and 221.3 MB versus WavPack `-hhx6`.

**Decode speed is not an overall lead.** Median per-track decode speed at 8 threads: v2.4 `default` 635.0x real time, `max` 396.4x, `ultra` 391.1x, versus WavPack `-hhx6` (8 threads) 871.7x. v2.4 `default` decodes faster than WavPack on 18/100 tracks and `max` on 9/100. v2.4 does decode faster than WavPack on 5.1 surround (`default` 325.4x vs 157.7x, faster on 12/12; `max` 177.6x vs 157.7x, faster on 7/12) and on #100 7.2.4 (`default` 39.5x and `max` 22.8x vs 21.7x), but trails WavPack on stereo and mono. At 1 thread, v2.4 (`default` 171.2x, `max` 93.7x) is slower than FLAC `-8 -e -p` (587.7x) on 99/99 tracks. Versus v2.3.1, 8-thread decode is faster on 100/100 tracks, with a median per-track ratio of 2.68x (`default`) and 2.14x (`max`); v2.3.1 was timed at 4 threads with 2 parallel jobs, so that comparison is indicative only.

### Overall (100 tracks)

Floor: **53.526%**

| Config | Tracks | Weighted % | Gap to floor (pp) | vs v2.3.1 same preset (pp) | vs WavPack -hhx6 (pp) | vs FLAC -8ep (pp) | Median dec xRT @8t | Median dec xRT @1t |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| UPA v2.4 default | 100 | 53.971 | +0.445 | -0.483 | -1.661 | -1.930 | 635.0 | 171.2 |
| UPA v2.4 max | 100 | **53.526** | **+0.000** | -0.482 | -2.106 | -2.398 | 396.4 | 93.7 |
| UPA v2.4 ultra | 100 | **53.526** | **+0.000** | -0.482 (vs max) | -2.106 | -2.398 | 391.1 | 93.7 |
| UPA v2.3.1 default | 100 | 54.454 | +0.928 | | | | | |
| UPA v2.3.1 max | 100 | 54.008 | +0.482 | | | | | |
| UPA v1.2.1 max | 100 | 55.877 | +2.351 | | | | | |
| FLAC -8 -e -p | 99 | 56.513 | +2.398 | | | | | |
| WavPack -hhx6 | 100 | 55.632 | +2.106 | | | | | |

### 24-bit stereo (40 tracks)

Floor: **56.311%**

| Config | Weighted % | Gap to floor (pp) | vs WavPack -hhx6 (pp) | vs FLAC -8ep (pp) |
|---|---:|---:|---:|---:|
| UPA v2.4 default | 56.727 | +0.417 | -0.493 | -0.697 |
| UPA v2.4 max / ultra | 56.311 | +0.000 | -0.910 | -1.114 |
| UPA v2.3.1 max | 56.311 | +0.000 | | |
| FLAC -8 -e -p | 57.424 | +1.114 | | |
| WavPack -hhx6 | 57.221 | +0.910 | | |

### Native 16-bit stereo (35 tracks)

Floor: **55.566%**

| Config | Weighted % | Gap to floor (pp) | vs WavPack -hhx6 (pp) | vs FLAC -8ep (pp) |
|---|---:|---:|---:|---:|
| UPA v2.4 default | 55.827 | +0.261 | -0.933 | -1.801 |
| UPA v2.4 max / ultra | 55.566 | +0.000 | -1.194 | -2.062 |
| UPA v2.3.1 max | 55.566 | +0.000 | | |
| FLAC -8 -e -p | 57.629 | +2.062 | | |
| WavPack -hhx6 | 56.760 | +1.194 | | |

### Mono (12 tracks)

Floor: **37.259%**

| Config | Weighted % | Gap to floor (pp) | vs WavPack -hhx6 (pp) | vs FLAC -8ep (pp) |
|---|---:|---:|---:|---:|
| UPA v2.4 default | 37.467 | +0.209 | -4.917 | -4.711 |
| UPA v2.4 max / ultra | 37.259 | +0.000 | -5.126 | -4.919 |
| UPA v2.3.1 max | 37.259 | +0.000 | | |
| FLAC -8 -e -p | 42.178 | +4.919 | | |
| WavPack -hhx6 | 42.384 | +5.126 | | |

### 5.1 surround (12 tracks)

Floor: **47.128%**

| Config | Weighted % | Gap to floor (pp) | vs v2.3.1 same preset (pp) | vs WavPack -hhx6 (pp) | vs FLAC -8ep (pp) |
|---|---:|---:|---:|---:|---:|
| UPA v2.4 default | 48.029 | +0.901 | -0.422 | -5.255 | -6.095 |
| UPA v2.4 max / ultra | 47.128 | +0.000 | -0.422 | -6.156 | -6.996 |
| UPA v2.3.1 max | 47.551 | +0.422 | | | |
| FLAC -8 -e -p | 54.124 | +6.996 | | | |
| WavPack -hhx6 | 53.284 | +6.156 | | | |

### Ultra High Quality (7.2.4, 32-bit float) (1 track, #100)

Floor: **47.228%**

| Config | Weighted % | Gap to floor (pp) | vs v2.3.1 same preset (pp) | vs WavPack -hhx6 (pp) |
|---|---:|---:|---:|---:|
| UPA v2.4 default | 47.426 | +0.198 | -4.860 | -3.299 |
| UPA v2.4 max / ultra | 47.228 | +0.000 | -4.850 | -3.497 |
| UPA v2.3.1 max | 52.078 | +4.850 | | |
| WavPack -hhx6 | 50.725 | +3.497 | | |

FLAC cannot encode #100 (13 channels, 32-bit float).

## Verified v1.2.1 benchmarks

**11-ch 24-bit / 96 kHz studio master** (Kimiko Ishizaka, *The Open Well-Tempered Clavier*, Public Domain), 603.50 MB PCM, 8 threads, `--root pair:0,1`. Every Under Pressure row is a 100% bit-exact round trip (all 201,168,000 samples compared, plus a root-only verify); decode = native `upa decode`, median of 3. WASM = the 9.5 s `wtc10` excerpt (11 ch) decoded in Node 24, 0 mismatched samples.

| Encoder | Size | % of PCM | Encode | Native decode | L1 root read | WASM SIMD L1 / L1+L2 | WASM baseline L1 / L1+L2 |
|---|---|---|---|---|---|---|---|
| **UPA `--level fast`** | **161.96 MB** | **26.84%** | **17.1 s** | **3.8 s** | 18.86% | 190 / 1,021 ms (9.3× RT) | 642 / 3,459 ms (2.7× RT) |
| **UPA `--level default`** | **161.47 MB** | **26.76%** | **18.3 s** | **4.1 s** | 18.84% | 213 / 1,178 ms (8.1× RT) | 656 / 3,608 ms (2.6× RT) |
| **UPA `--level max`** | **158.28 MB** | **26.23%** | **25.1 s** | **6.2 s** | 18.84% | 444 / 2,513 ms (3.8× RT) | 2,463 / 13,699 ms (0.7× RT) |
| FLAC `-8 -e -p` (8+3 ch split) | 173.55 MB | 28.76% | 282.4 s | 5.7 s | — | — | — |
| FLAC `-8` | 173.89 MB | 28.81% | 8.3 s | 4.2 s | — | — | — |
| FLAC `-5` | 180.94 MB | 29.98% | 4.2 s | 3.5 s | — | — | — |
| WavPack `-hhx6` | 177.53 MB | 29.42% | 424.3 s | 3.7 s | — | — | — |

`--level default` is 12.1 MB smaller than FLAC `-8 -e -p` with 15× faster encoding and faster decoding; `--level max` is 15.3 MB smaller. Level 1 (stereo root) playback reads 18.84–18.86% of this file; across files the Level 1 stereo root typically accounts for ~18–31% of a `.upa` file, depending on channel count and inter-channel correlation (see "How big is Level 1?" above). FLAC/WavPack numbers are from the same machine (`bench/`); FLAC caps at 8 channels, so the 11 channels are split 8 + 3.

**Dream clip**, 30 s, 128 channels (7.2.4 bed + 115 objects), 32-bit float / 384 kHz, 5.90 GB PCM, default level: **3,511.07 MB (59.53%)**, 103.1 s encode, 28.7 s decode, 100% bit-exact (1,474,560,000 samples) with the spatial JSON rebuilt byte-identical.

### Bundled web demo clips (`docs/samples/`, `--level default`)

| Clip | Format | Size (profile 0x01 → 0x02) | Level 1 root share | Of raw PCM | WASM SIMD decode, Node 24 (L1 / L1+L2) | Baseline WASM (L1 / L1+L2) |
|---|---|---|---|---|---|---|
| `wtc_studio_11ch_24_96.upa` — 9.5 s from 1:52 of the studio master, 50 ms fades, pair root = Main 1 L/R | 11 ch, 24-bit / 96 kHz | 9.88 MB → **8.35 MB** | 18.8% | 27.75% | 227 ms (42× RT) / 1,236 ms (7.7× RT) | 733 ms / 3,658 ms (2.6× RT) |
| `spatial_orbit_demo.upa` — original 12 s synth piece, 7.1 bed + 4 orbiting objects, 100 Hz spatial leaves | 12 ch, 24-bit / 48 kHz | 7.98 MB → **4.02 MB** | 30.8% | 19.40% | 97 ms (124× RT) / 707 ms (17× RT) | 173 ms / 1,914 ms (6.3× RT) |

Both clips decode through both wasm builds with **0 mismatched samples** against the source WAV, and the spatial JSON is rebuilt byte-identical (`wasm/test_node.js`).

## Tree-level stepped starts + multi-threaded seek (1.2.1)

- **Multi-threaded segment decode:** inside one 1-second segment, every Level 2 channel chain decodes on its own core, and the chains run **frame by frame right behind the Level 1 root that predicts them**. Before this, the whole root had to finish first. The work is spread over one task list with the pure-std pool in src/par.rs, with no new dependencies. wasm32 always runs it on one thread, in order. The output is bit-identical.
- **Root hint:** UpaFile::set_root_hint(seg, l, r) passes in a Level 1 root that is already decoded and verified. The next decode then skips reading the root bytes and skips the root chain.
- **Stepped starts:** a player decodes **only the Level 1 stereo root** of the target segment first. It starts audio at the native sample rate right away (no resampling, no clock change). It then decodes the full Level 2/3 selection, reusing that root, and crossfades into it. SDK: UpaStream::decode_segment_root_first and upa_stream_decode_segment_root_first_f32. DAW engine: upa_daw_set_stepped_start, plus the CLAP "Stepped Start" parameter (on by default; off = strict bit-exact). Web player: docs/app.js.

Segment decode time = what a player waits for after a start or seek (sdk/rust/examples/seek_latency.rs, 8 cores, median over every segment, Dec 12, 2026):

| File | Full L2, 1 thread | Full L2, 2 threads (old DAW setting) | Full L2, 8 threads | Stepped: L1 root first audio | Stepped: full L2 after root |
|---|---|---|---|---|---|
| wtc_studio_11ch_24_96.upa (11 ch, 96 kHz) | 112 ms | 74.2 ms -> **63.8 ms** | 44.7 ms -> **35.3 ms** | **19.4 ms** | 24.8 ms |
| spatial_orbit_demo.upa (12 ch, 48 kHz) | 57 ms | 35.4 ms -> **31.4 ms** | 20.0 ms -> 21.7 ms (same within noise) | **7.5 ms** | 15.1 ms |

Host-observed numbers through the real CLAP plugin (block 128, real-time paced, seek in All mode): wtc seek first audio dropped from **37.3 ms (strict, multi-threaded) to 22.7 ms (stepped)**, and the output is bit-exact full Level 2 from 81 ms. Orbit dropped from 18.7 ms to **8.0 ms**, bit-exact full Level 2 from 67 ms. Before 1.2.1, the plugin used 2 decode threads and the wtc seek resume was ~150 ms. Live WASM player (Node, per segment): root 22.6 ms SIMD / 69.4 ms baseline on wtc, 7.6 / 13.4 ms on orbit. Before, playback waited for the whole Level 2 decode (~1.2 s SIMD / ~3.6 s baseline on wtc).

## Install

**Prebuilt binaries:** download `upa-<tag>-<target>.tar.gz` (Linux x86_64, macOS arm64 / x86_64) or `.zip` (Windows x86_64)
from [GitHub Releases](https://github.com/Rushified/under-pressure/releases), unpack and put `upa` on your `PATH`. The CLAP plugin is attached to the same release.

**From source with Cargo** (Rust stable):

```sh
cargo install --git https://github.com/Rushified/under-pressure --locked   # installs the upa CLI
upa encode song.wav song.upa && upa decode song.upa roundtrip.wav
```

## Where UPA wins vs. where FLAC / WavPack still win

Measured on this machine (`bench/`); every row is a bit-exact round trip. Percentages are of the original PCM size.

| Case | UPA | FLAC `-8` | WavPack `-hhx6` | Verdict |
|---|---:|---:|---:|---|
| 11-ch 24/96 studio master (above) | **26.76%** (`default`) | 28.81% | 29.42% | UPA wins |
| 43 genuine 24-bit stereo tracks, 30 s each (50-track run) | **60.66%** (`max`) | 61.62% (`-8 -e -p`) | 61.31% | UPA smallest on 43/43 vs FLAC, 40/43 vs WavPack |
| 24/96 solo piano (CC0 #1, 30 s) | **47.83%** | 48.35% | — | UPA wins |
| 16-bit stereo in a 24-bit container (CC0 #6 taiko, 30 s) | 28.86% | **27.84%** | — | FLAC still ~1 pp smaller (UPA was 59.96% before 1.2.1) |
| Native 16-bit stereo, transient-heavy (CC0 #6 taiko, 30 s) | 43.29% | **41.72%** | — | FLAC wins by 1.6 pp |
| Native 16-bit mono (CC0 #4 a cappella, 30 s) | **53.17%** | 54.15% | — | UPA wins (new mono root) |
| 5.1 ambient (CC0 #10, 12 s), 1.2.1 auto front-pair root | **65.90%** | 66.81% | 67.05% | UPA wins (downmix root was 91.98%) |
| 5.1 film mixes with `--root downmix` / spatial files (50-track run) | 59.1–78.2% | **41.8–57.3%** (FLAC / WavPack) | | FLAC / WavPack win: a full stereo downmix root costs ~17–26 pp |
| Decode speed, 30 s stereo clips (50-track run) | ~300–420× RT | **~513–531× RT** | ~546× RT | FLAC / WavPack decode 1.4–1.8× faster |
| Encode speed (50-track median) | 63–84× RT | **148× RT** | 9.8× RT | FLAC `-8` encodes fastest; UPA ~12× faster than FLAC `-8 -e -p` |

What only UPA does: instant Level 1 stereo playback of any multichannel file, per-channel / per-segment random access over
HTTP ranges, and bit-exact spatial-object metadata in the same file.

## Build

```sh
cargo build --release          # target/release/upa, libunderpressure.{so,a}
cargo test --release           # unit, level, SIMD, streaming and fuzz tests
gcc -Iinclude ctest/test.c target/release/libunderpressure.a -lpthread -ldl -lm -o ctest/test_c && ctest/test_c
```

CLI:

```sh
upa encode in.wav out.upa [--level|-p default|max|ultra]   (fast = alias for default) [--root auto|downmix|pair:a,b] [--spatial in.spatial.json] [--preset "bed=0-7;objects=8-11"] [--threads N]
upa decode in.upa out.wav --channels root|all|0-7|preset:bed
upa verify in.wav in.upa [--channels root] [--spatial in.spatial.json]
upa info in.upa
```

Rust:

```rust
use underpressure::{encode_file, EncodeOptions, Level, RootMode};
let mut o = EncodeOptions::with_level(Level::Max);   // Level::Fast | Level::Default (== EncodeOptions::default())
o.root = RootMode::Pair(0, 1);
let st = encode_file("in.wav", "out.upa", &o)?;      // st.lms_preset_frames: frames per LMS preset chosen
```

Inputs are WAV / RF64 / WAVE_FORMAT_EXTENSIBLE, 16-bit or 24-bit integer or 32-bit float. 16-bit files decode back to 16-bit WAVs; 16-bit audio stored in a 24-bit container is detected and coded at its real depth (wasted-LSB shift). The bitstream is specified in [SPEC.md](SPEC.md).

### WebAssembly

The player ships two builds and picks one at load time:

| File | Build | Used by |
|---|---|---|
| `docs/underpressure-simd.wasm` | `+simd128` (default via `wasm/.cargo/config.toml`) | browsers that pass the SIMD probe (Chrome 91+, Firefox 89+, Safari 16.4+, Tesla Chromium) |
| `docs/underpressure.wasm` | baseline, no SIMD | older / non-SIMD browsers, or if the SIMD file fails to load |

```sh
rustup target add wasm32-unknown-unknown
cd wasm
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/underpressure_wasm.wasm ../docs/underpressure-simd.wasm
RUSTFLAGS="-C target-feature=-simd128" cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/underpressure_wasm.wasm ../docs/underpressure.wasm
node test_node.js ../docs/underpressure-simd.wasm '[{"upa":"…","wav":"…","json":"…"}]'
```

`docs/app.js` detects SIMD with `WebAssembly.validate()` on a 30-byte module that uses v128 ops, loads `underpressure-simd.wasm` when it validates, and falls back to `underpressure.wasm` otherwise (the badge shows "WASM SIMD" or "WASM baseline"). The module (about 155 KB, no imports, no wasm-bindgen) exports: `upa_alloc`, `upa_open(ptr,len)`, `upa_info()` (JSON: rate, depth, channels, duration, root/branch/spatial bytes, ratio), `upa_begin()`, `upa_decode_seg(mode, seg)` (mode 1 = Level 1 root only, mode 2 = every channel, planar f32 at `upa_out_ptr()`), `upa_spatial()` (Level 3 JSON), and `upa_bytes_read()` (exact bytes the decoder touched).

## C ABI

```c
#include "underpressure.h"   // link target/release/libunderpressure.a -lpthread -ldl -lm

upa_encode_file_level("in.wav", "out.upa", "in.spatial.json" /* or NULL */, UPA_LEVEL_DEFAULT, 0, 1 /* pair root; UPA_ROOT_AUTO (-1) = auto (stereo -> pair 0,1, else downmix); UPA_ROOT_DOWNMIX (-2) = force downmix */);
/* upa_encode_file(in, out, json, frame_ms, root_a, root_b) is kept and encodes at the default level */

UpaReader *r = upa_open("out.upa");
printf("%u ch @ %u Hz\n", upa_channels(r), upa_sample_rate(r));
int32_t root[] = { -1 };                     // -1 = Level 1 stereo root
uint64_t bytes = 0;
if (upa_decode_to_wav(r, "stereo.wav", root, 1, &bytes) != 0) puts(upa_last_error());
upa_close(r);
```

Only the byte ranges of the selected branches are read from disk. A C test (all three levels, bit-exact) lives in `ctest/test.c`.

### Native streaming ABI (`UPA_STREAMING_ABI`)

`underpressure.h` defines `UPA_STREAMING_ABI 1` and exports caller-supplied I/O, per-segment decode and a packet decoder for media frameworks (FFmpeg, VLC, DAWs, HTTP players) — no temp files, no whole-file decode:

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

Output is interleaved packed little-endian PCM exactly as in a WAV data chunk (3 bytes int24 / 4 bytes float32). `upa_segment_count`, `upa_segment_samples`, `upa_bytes_read`, and `upa_dec_open/upa_dec_packet_info/upa_dec_decode/upa_dec_close` (decoder for the "UPK1" segment packets produced by the FFmpeg demuxer; output: 32-bit words, int24 MSB-aligned or float) complete the set. Contract: `integrations/ffmpeg/include/underpressure_ext.h` (`UPA_EXT_API_VERSION 1`); tests: `tests/streaming.rs`. FFmpeg and VLC link this native ABI directly; the old temp-WAV bridge (`integrations/ffmpeg/compat/upa_ext_shim.c`) is only for older libraries without `UPA_STREAMING_ABI`.

## Project layout

```
libunderpressure/        this repository (repo root): codec (src/), CLI (src/bin/upa.rs), C header (include/), tests/,
                         ctest/, wasm/ (wasm32 decoder bindings), docs/ (live player, GitHub Pages), tools/ (sample generators)
integrations/            (in this repo)
  ffmpeg/                libavformat demuxer + libavcodec decoder, patch, test/run_tests.sh (native streaming ABI)
  vlc/                   VLC 3.0 demux plugin, test/run_tests.sh
  daw-plugins/           shared engine + CLAP plugin (Linux harness: make test), VST3 and AU wrappers
sdk/                     (in this repo) Cargo workspace; libunderpressure = { path = ".." }
  rust/                  idiomatic Rust SDK (underpressure-sdk), selective per-segment streaming
  c/                     C SDK (libunderpressure_sdk) with examples and run_tests.sh
```

`integrations/` and `sdk/` live inside this repository and build against the repo root by relative path (`../..` from `integrations/<name>` and `sdk/c`, `..` from the `sdk/` workspace). Their build outputs (`target/`, `build/`, `sdk/c/bin/`, `*.a`, `*.so`, `*.clap`) and fetched third-party trees (FFmpeg/VLC sources, VST3 SDK) are git-ignored; only the MIT CLAP 1.2.11 headers are vendored. Every suite runs from the repo root:

```sh
cargo test --release && gcc -Iinclude ctest/test.c target/release/libunderpressure.a -lpthread -ldl -lm -o ctest/test_c && ctest/test_c
(cd sdk && cargo test --release --workspace) && make -C sdk/c test
make -C integrations/daw-plugins test
FFSRC=/path/to/ffmpeg-7.1 integrations/ffmpeg/test/run_tests.sh
integrations/vlc/test/run_tests.sh
```

## Live player

`docs/` is a dependency-free page (GitHub Pages from `main /docs`) built for a Tesla touchscreen (landscape, dark, 56–96 px tap targets) and Android phones:

- Tracks: the Studio 11-ch piano master, the 360° Spatial Orbit demo, or **Load Local .upa File**
- Tree level: **Level 1 Stereo Root** (decodes only root bytes, shows the % of the file read), **Level 2 All Channels**, **Level 3 Spatial + Radar** (live top-down 360° radar and per-object panner automation from the spatial leaves)
- Listening rig: **Cybertruck Cabin** (equal-power speakers, cabin EQ and a short room), **WH-1000XM4** (HRTF binaural), **Basic Stereo**
- Telemetry: sample rate, bit depth, channels, raw PCM vs `.upa` vs selective bytes, ratio, WASM decode time and × real-time
- WebAssembly SIMD when the browser supports it, baseline WASM otherwise

## Versioning (`A.B.C`)

All components (codec crate, CLI, C headers, WASM build, Rust and C SDKs, FFmpeg/VLC integrations, DAW plugins, pkg-config/CMake packages) share one version, currently **2.4.0**:

| Part | Meaning | Now |
|---|---|---|
| **A** | Primary build: core functionality and file layout | 2 |
| **B** | Supporting build-outs and minor changes: major polish and refinements, added plugins / SDKs / compatibility | 4 |
| **C** | Minor fixes and polishes: slight adjustments, bug fixes and other small items | 0 |

Wire-format and ABI contract numbers are versioned separately and only change when the contract does: container `UPA1` version 1, codec profiles `0x01` / `0x02`, `UPA_STREAMING_ABI 1`, `UPA_EXT_API_VERSION 1`. The "v1.0 / v1.1" labels in the development history below name codec revisions (profile 0x01 / 0x02), not release versions.

## License

Apache License 2.0 (see `LICENSE`). The studio excerpt is from Kimiko Ishizaka's *The Open Well-Tempered Clavier* master tracks, released to the Public Domain. The orbit demo is original synthesized audio.

## Development history

### v1.0 (profile 0x01)

20 ms frames, integer LPC (order ≤ 12) + fixed predictors, per-frame L/R · L/S · R/S · M/S root, rANS over a 130-symbol bucket alphabet. Studio master 30.90% (186.50 MB) in 3.2 s; Dream clip 60.28% (3,555.30 MB).

### v1.1 first pass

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

The SIMD wasm module is built with `+simd128` (`wasm/.cargo/config.toml`); the baseline fallback build decodes `--level max` files slower than real time, which is one reason the default level stops at preset 6.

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


### 1.2.1: levels, integrations, SDKs, CI (release alignment)

- All components aligned to version 1.2.1 under the `A.B.C` scheme above; `integrations/` (FFmpeg, VLC, DAW plugins) and `sdk/` (Rust + C) moved into this repo; GitHub Actions CI (`.github/workflows/ci.yml`) on Linux and macOS.

- `--level fast|default|max` (`Level` enum, `EncodeOptions::with_level`, `upa_encode_file_level`) with the LMS preset ceilings 1-5 / 1-6 / 1-8; default drops the 512/1024-tap cascades for ~1.5x faster decode at +0.5 points of size (26.76% vs 26.23%).
- A high-order (up to 128) refined LPC experiment (covariance / IRLS fits, decode-cost-aware selection) saved <= 0.08% and was not adopted; it is archived on branch `archive/v1.1-high-lpc`.
- Live player: SIMD + baseline wasm with feature detection; demo clips re-encoded with v1.1.
