# Under Pressure SDK (v1.2.1)

C and Rust SDKs for **Under Pressure (.upa)**, the lossless 3-level tree codec (Level 1 stereo root → Level 2 master channels → Level 3 spatial leaves).

```
sdk/                           (inside the libunderpressure repo; repo root = ..)
├── Cargo.toml                 workspace; libunderpressure = path ".." (the repo root)
├── rust/                      crate underpressure-sdk (idiomatic Rust SDK)
│   ├── src/{lib,io,spatial,rt}.rs
│   ├── examples/{stream_decode,selective,spatial,realtime_callback}.rs
│   └── tests/sdk.rs
└── c/
    ├── native/                crate underpressure-sdk-c -> libunderpressure_sdk.{a,so} (C ABI)
    ├── include/underpressure_sdk.h   (includes underpressure.h, the v0.1 ABI, which the lib also exports)
    ├── include/underpressure.h
    ├── examples/{decode_wav,selective_stream,inspect_spatial}.c
    ├── CMakeLists.txt         target UnderPressure::underpressure, install rules, CMake package + pkg-config
    ├── underpressure.pc.in
    ├── Makefile, run_tests.sh plain-make build plus a bit-exact test against `upa decode`
```

## How the SDK reads a file

The SDK reads the header and the front-loaded tree index once. That takes 3 small reads, about 1.2 KB. After that it decodes **one 1-second segment at a time**, and it only fetches the bytes for **the branches you selected in that segment**. Adjacent branches are merged into a single request. libunderpressure does the decoding and checks every checksum. The SDK hands it a small in-memory container that holds just the branches you asked for. So any byte source works: a file, memory, an FFmpeg `AVIOContext`, a VLC `stream_t`, or an **HTTP client sending `Range:` requests**.

This is the native version of the reader API proposed in `integrations/ffmpeg/include/underpressure_ext.h` (`upa_open_io` / `upa_decode_segment`). The ffmpeg `compat/upa_ext_shim.c` bridge decodes the whole selection to a temporary WAV. The SDK does not. Names map like this: `upa_open_io → upa_stream_open_io`, `upa_segment_count/samples → upa_stream_info`, `upa_decode_segment → upa_stream_decode_segment` (same packed little-endian layout). `UpaStreamIO` uses the same layout as `UpaIO`. The packet decoder (`upa_dec_*`) is not in the SDK yet.

Measured on the repo samples in `docs/samples/` (`--level default`; wtc = 11 ch / 24-bit / 96 kHz, 9.5 s, **8.35 MB**; orbit = 12 ch / 48 kHz, 12 s, **4.02 MB**):

| Selection | Bytes read (whole file) | Requests for one segment |
|---|---|---|
| Level 1 stereo root | 1,568,333 (18.78%) | 1 (`bytes=4391095-4552169`, segment 5) |
| one channel (ch10, root-predicted) | 2,348,098 (28.11%) | 2 |
| all 11 channels | 8,350,155 (99.97%) | 1 |
| Level 3 spatial JSON (orbit demo) | 5,980 bytes of 4.02 MB (106,576-byte JSON rebuilt) | 1 per segment |

## C quickstart

```sh
# from the libunderpressure repo root
cd sdk && cargo build --release -p underpressure-sdk-c        # -> sdk/target/release/libunderpressure_sdk.a / .so
cd c && make && make test                                     # examples + bit-exact check vs upa decode
# CMake:
cmake -S sdk/c -B sdk/c/cmake-build -DCMAKE_BUILD_TYPE=Release && cmake --build sdk/c/cmake-build
cmake --install sdk/c/cmake-build --prefix /usr/local          # lib, headers, underpressure.pc, UnderPressureConfig.cmake
```
```cmake
find_package(UnderPressure 0.2 REQUIRED)          # or add_subdirectory(sdk/c)
target_link_libraries(app PRIVATE UnderPressure::underpressure)
```
```sh
cc app.c $(pkg-config --cflags --libs --static underpressure)   # -lunderpressure_sdk -lpthread -ldl -lm
```
```c
#include <underpressure_sdk.h>
UpaStream *s = upa_stream_open("song.upa");            /* or upa_stream_open_io(&(UpaStreamIO){ctx, size, read_at, NULL}) */
UpaStreamInfo in; upa_stream_info(s, &in);
int32_t root[1] = { UPA_SEL_ROOT };                     /* or master channel indices */
float *pcm = malloc(sizeof(float) * in.segment_samples * 2); uint64_t got;
for (uint32_t seg = 0; seg < in.segments; seg++)
    upa_stream_decode_segment_f32(s, seg, root, 1, pcm, in.segment_samples * 2, &got);   /* interleaved */
const char *json = upa_stream_spatial_json(s, NULL);   /* Level 3, byte-identical to the encoder input */
upa_stream_close(s);
```
Seeking to sample `n`: `seg = n / segment_samples`, `offset = n % segment_samples`. Plan HTTP Range requests with `upa_stream_segment_ranges()`.

Header-only helpers: `UpaSegmentCursor` (iterates segments on a worker thread) and `UpaRtRing`, a wait-free SPSC float ring built on C11 atomics (and `std::atomic` in C++).

## Rust quickstart

```toml
[dependencies]
underpressure-sdk = { path = "sdk/rust" }
```
```rust
use underpressure_sdk::{Selection, UpaStream, FnSource, rt::Player};
let mut st = UpaStream::open("song.upa")?;
for seg in st.segments(&Selection::Root) { let seg = seg?; /* seg.planes / interleave_f32 / interleave_le */ }
let scene = st.spatial_scene()?;                                   // bed + objects, scene.position(i, secs)
let http = FnSource::new(len, |off, buf| range_get(url, off, buf)); // any Range-capable client
let st = UpaStream::new(http)?;
let mut player = Player::spawn(st, Selection::All, 2 * 48_000)?;    // background decode -> SPSC ring
player.render(&mut interleaved_block);                              // in the audio callback: wait-free, no alloc
player.seek(sample);                                                // sample-accurate
```
Examples: `cargo run --release --example stream_decode -- in.upa out.wav root|all|0,3|preset:bed`, plus `selective`, `spatial`, and `realtime_callback`.

## Streaming over HTTP and selective branches

1. To open the file, GET `bytes=0-11`, then the rest of the header, then the index. That is 3 requests and about 1–1.2 KB for the samples.
2. For each segment you play, call `upa_stream_segment_ranges()` or `segment_ranges()` and issue those ranges. That is usually 1 request (the root, or every channel) or 2 (root + one channel, because int24 channels are predicted from the root).
3. Start with `Selection::Root` for instant previews. The Level 1 stereo root typically accounts for ~18–31% of a `.upa` file, depending on channel count and inter-channel correlation (18.8% of the bytes on wtc, 30.8% on the orbit demo). To upgrade, request more channels for the next segment. Segments are independent, so you can switch at any 1-second boundary.
4. Level 3 metadata costs a few KB (`spatial_json`), so a renderer or radar can fetch it before any audio.

## Getting DAW latency under 5 ms

- Set the audio-device buffer to **≤ 5 ms**: 64/128/256 frames at 48 kHz = 1.33 / 2.67 / 5.33 ms; at 96 kHz = 0.67 / 1.33 / 2.67 ms. The plugin adds **0 samples** of latency because audio is decoded ahead.
- **Never decode on the audio thread.** One segment costs 5–45 ms to decode, which is longer than a 5 ms buffer. Decode on a worker thread (`rt::Player`, or `integrations/daw-plugins/core/upa_daw_engine`) into an SPSC ring holding at least 1 segment. The callback only pops.
- Allocate everything before processing starts (`prepare(max_frames)`, ring storage). The CLAP harness counted **0 heap allocations** on the audio thread.
- Seeks and root/all switches are serviced in **35–40 ms** at 48 kHz (orbit) and **75–150 ms** at 96 kHz / 11 ch (wtc) with `--level default` segments (one segment decode). During that time the engine outputs silence, keeps host time moving, and then drops exactly the frames the host has passed. Playback lines back up with the host timeline to the sample. To make jumps instant, keep a second engine pre-rolled at loop or cue points.
- Use `upa_stream_set_threads(s, 2)` for the bed (11–16 ch at 96 kHz) so a segment decodes well within 1 s of audio.

## Stepped starts and multi-threaded seek (v1.2.1)

UpaStream now uses all cores by default (set_threads(0) / upa_stream_set_threads(s, 0) = auto; wasm32 = 1). The Level 2 chains of a segment decode in parallel, pipelined behind the root.

**Rust**

    let full = stream.decode_segment_root_first(seg, &Selection::All, |root| {
        // root: 2-channel Level 1 segment, ready ~3-6x sooner than the full one -> start playback now
    })?;  // full: bit-identical to decode_segment(seg, &Selection::All)

**C**

    upa_stream_decode_segment_root_first_f32(s, seg, sel, n, root_buf, 2 * seg_samples, on_root, user, out, out_cap, &samples);

Decoding the root selection and then the full selection of the same segment back-to-back also reuses the cached root. The root bytes are fetched once, and the root chain is decoded once. The test stepped_start_root_first_bit_exact_and_threads in tests/sdk.rs checks this, along with bit-exactness against the single-threaded decode for every segment of both demo files.

Measured with cargo run --release --example seek_latency (8 cores):

| File | Full L2, 1 thread | Full L2, 2 threads (old DAW setting) | Full L2, 8 threads | Stepped: L1 root first audio | Stepped: full L2 after root |
|---|---|---|---|---|---|
| wtc_studio_11ch_24_96.upa (11 ch, 96 kHz) | 112 ms | 74.2 ms -> **63.8 ms** | 44.7 ms -> **35.3 ms** | **19.4 ms** | 24.8 ms |
| spatial_orbit_demo.upa (12 ch, 48 kHz) | 57 ms | 35.4 ms -> **31.4 ms** | 20.0 ms -> 21.7 ms (same within noise) | **7.5 ms** | 15.1 ms |

## How this was verified (Dec 12, 2026, v1.2.1, in-repo)

Run from inside the libunderpressure repo (branch `v1.1-tuning`, `sdk/` at the repo root, `libunderpressure = { path = ".." }`), against the `--level default` samples in `docs/samples/`.

- `cargo test --release --workspace`: 4/4 pass. Streamed decode is byte-identical to libunderpressure's whole-file decode for all channels, the root, and single channels on both samples. The spatial JSON matches the codec's rebuild. The SPSC ring passed a 1M-sample two-thread test. Seek offsets are exact.
- C SDK (`cd sdk/c && make && make test`): examples built with `-std=c11 -Wall -Wextra -Wpedantic`, **0 warnings**. `decode_wav` output is **bit-identical** to `upa decode` for all/root on both samples (30,096,000 / 5,472,000 / 20,736,000 / 3,456,000 PCM bytes); `selective_stream` and `inspect_spatial` run clean.
- CMake 4.5.1: `cmake -S sdk/c` configure + build (`-Wall -Wextra -Werror`, 0 warnings) + install to a staging prefix; the installed `underpressure.pc` reports `1.2.1`, and a test program built with `pkg-config --cflags --libs --static underpressure` prints `upa_sdk_version() = 1.2.1`. GitHub Actions (`.github/workflows/ci.yml`) repeats this on Linux and builds the SDK with CMake on macOS.
