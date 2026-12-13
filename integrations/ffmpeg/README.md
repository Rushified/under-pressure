# Under Pressure (.upa) - FFmpeg integration

First step of the adoption ladder (FFmpeg -> VLC -> VST3/AU/CLAP -> C/Rust SDK). Once `.upa` plays in FFmpeg, every FFmpeg/libavformat-based player gets it
(VLC's avformat/avcodec modules, mpv, Kodi, Plex, Jellyfin, Audacity, HandBrake, Chromium/Tesla media stacks built with FFmpeg ...).

License: new files are Apache-2.0 *and* offered under LGPL-2.1-or-later (FFmpeg's license) - file headers use the standard FFmpeg LGPL text.
Target: FFmpeg 7.1 API (`FFInputFormat`, `FFCodec`, `AVChannelLayout`).

## Contents

| Path | What |
|---|---|
| `libavformat/upadec.c` | `.upa` demuxer (`ff_upa_demuxer`): probe, header + tree-index parser (no library needed), segment packets, segment seek, AVOptions |
| `libavcodec/libunderpressuredec.c` | `libunderpressure` decoder wrapper (`ff_libunderpressure_decoder`), `AV_CODEC_ID_UNDERPRESSURE` -> S32 (24-bit, MSB aligned) / FLT, bit-exact |
| `underpressure.pc.in` | pkg-config template (`Libs.private: -lpthread -ldl -lm` for the Rust staticlib) |
| `include/underpressure_ext.h` | Streaming ABI contract (`UPA_EXT_API_VERSION 1`; caller-supplied I/O, per-segment decode, UPK1 packet decoder) - now implemented natively by libunderpressure and declared in `underpressure.h`; kept for compatibility |
| `compat/upa_ext_shim.c` | **Legacy only** (older libraries without `UPA_STREAMING_ABI`): temp-WAV bridge for the reader half; not built by default (`UPA_SHIM=1 test/run_tests.sh`) |
| `ffmpeg-integration.patch`, `PATCH_NOTES.md` | Exact wiring diffs (configure, Makefiles, allformats/allcodecs, codec_id.h, codec_desc.c) |
| `test/` | `test_abi_bridge.c`, `run_tests.sh`, `pktcheck.py` (independent UPK1 re-implementation), `cmp.py`, `fuzz.py` |

## Usage

```sh
ffprobe song.upa                                   # 11 channels, 96 kHz, 24-bit, presets/branches in stream tags
ffmpeg -i song.upa -c copy out.wav                 # bit-exact multichannel
ffmpeg -upa_mode stereo_root -i song.upa out.flac  # Level 1 root only: reads ~18-31 % of the file (phone/car)
ffmpeg -upa_preset bed -i orbit.upa out.wav        # preset stored in the file (7.1 bed => 8 ch, 7.1 layout)
ffmpeg -upa_channels 0,1,4-7 -i song.upa out.wav   # explicit channel list ("root" = stereo root)
ffmpeg -ss 5 -i song.upa ...                       # segment (1 s) granular seek
ffmpeg -upa_output packet -i song.upa -c:a flac out.flac   # compressed UPK1 packets -> libunderpressure decoder
```

| AVOption | Values | Meaning |
|---|---|---|
| `upa_mode` | `all` (default), `stereo_root` | which part of the tree is exposed |
| `upa_output` | `pcm` (default), `packet` | demuxer decodes with libunderpressure vs. compressed packets for the libunderpressure decoder (both native, bit-exact) |
| `upa_channels` | e.g. `0,1,4-7`, `root` | explicit selection (channel layout = N unordered channels) |
| `upa_preset` | preset name in the file | e.g. `bed`, `objects`, `mains`, `full`, `stereo-root` |

Stream facts: time base `1/sample_rate`, one packet per 1-s segment (`pts` = first sample, `duration` = samples, last one short), all packets are keyframes,
`duration`/`nb_frames` from the header, `bits_per_raw_sample` 24/32, metadata tags `upa_presets`, `upa_branches`, `upa_root`, `upa_frame_size`, `upa_segment_samples`, `upa_spatial_leaf_bytes`.
Channel layout: 1/2/6/8 channels of a whole file or preset get the native layout (stereo root = stereo, bed preset of the orbit demo = 7.1); anything else is *unordered N channels* (multi-mic masters, bed + objects).
Level 3 spatial leaves are not exported by FFmpeg (no stream type fits); use `upa_spatial_json()` (proposed, below) in players that render objects.

## "UPK1" packet (`upa_output=packet`)
extradata = the `.upa` header bytes `[0, header_len)` (contains branch table + presets). Packet, little endian:
`u8 version=1, u8 flags=0, u16 nsel, u32 segment, u32 samples, i16 sel[nsel] (-1 = root), u16 nbr, nbr x { u16 branch, u32 len, u32 checksum, bytes[len] }`.
Branches included = the selected ones plus the root when `root_pred` and any channel is selected. Spec lives in `underpressure_ext.h`.

## Build and test

```sh
# 1. library + pkg-config (libunderpressure 1.2.1 with the native streaming ABI: cargo build --release)
sed -e "s|@prefix@|/usr/local|" -e "s|@VERSION@|1.2.1|" underpressure.pc.in > /usr/local/lib/pkgconfig/underpressure.pc
# 2. FFmpeg
cd ffmpeg-7.1 && patch -p1 < ../ffmpeg-integration.patch
./configure --enable-libunderpressure --pkg-config-flags=--static && make -j
# 3. tests against the native library (no shim, no temp files; no root needed)
FFSRC=/path/to/ffmpeg-7.1 integrations/ffmpeg/test/run_tests.sh
```

## ABI status
libunderpressure 1.2.1 exports the whole streaming ABI (`UPA_STREAMING_ABI 1`) natively from `src/ffi.rs` / `include/underpressure.h`:
`upa_open_io`, `upa_segment_count`, `upa_segment_samples`, `upa_decode_segment`, `upa_bytes_read` and the UPK1 packet decoder
`upa_dec_open/close/sample_rate/format/packet_info/decode`. Both demuxer modes therefore run natively: `pcm` mode reads the header + index
through `AVIOContext` on open and then only the selected branches of each segment; `packet` mode feeds UPK1 packets to the
`libunderpressure` decoder, which verifies the same checksums and predictor chain (bit-exact, incl. profile 0x02 stateful mode 8).
No temp WAV, no shim. `compat/upa_ext_shim.c` is kept only for building against an older library without `UPA_STREAMING_ABI`.

## Verification performed (Dec 12, 2026, box: Debian 13, gcc 14, FFmpeg 7.1 source + 7.1.6 system libs)
* Patch applies to pristine 7.1; `./configure --enable-libunderpressure` detects the library through pkg-config; full make: **no warnings from upadec.c / libunderpressuredec.c**.
* pcm mode vs `upa decode`: **bit-identical** for both bundled demos, `all` (12 ch 24/48 and 11 ch 24/96) and `stereo_root`; channel subset `0,1,4-7` identical; segment seek (`-ss 5 -t 2`) identical to the exact byte slice.
* `upa_output=packet`: all packets of both demos in both modes match an independent Python implementation of UPK1 built from the file's index (size + adler32), seek lands on the right segment.
* 240 mutation runs (bit flips in header, truncation, random bytes) of both modes: 118 accepted, 122 rejected with errors, **0 signals**. (Not ASan; real OSS-Fuzz coverage is a TODO below.)

## Upstreaming checklist
1. **Freeze the bitstream**: container v1 + profiles 0x01/0x02 documented in a spec (`doc/` + RFC-style text); version fields reserved.
2. **Ship the streaming ABI** (`underpressure_ext.h`, native since libunderpressure 1.2.1), tag a `libunderpressure` release, install `underpressure.pc`, ship distro packages (Debian/Homebrew/vcpkg) - FFmpeg only accepts external libs people can install.
3. **Decide demuxer default**: `upa_dec_*` is now native, so `upa_output` can flip to `packet`; drop the pcm path (and the library dependency from the demuxer) before upstream review.
4. **Native decoder (long term)**: a pure-C `libavcodec/upa.c` (LPC + rANS) is what FFmpeg prefers over a wrapper (like flac/alac/wavpack/qoa); the wrapper gets us in sooner. A C reference decoder is ~1 kLoC given the Rust one.
5. **FATE** (`tests/fate/audio.mak`): add `fate-upa-stereo-root`, `fate-upa-multichannel`, `fate-upa-seek`, `fate-upa-pair-root`, `fate-upa-float32` with `-f framecrc`/`-f md5` refs. Test vectors (< 100 KB each, CC0/original): 2-ch int24 downmix root, 8-ch pair-root, 12-ch + spatial leaves, float32, silent frames, last short segment, 1 ms and 20 ms frames, profiles 0x01 and 0x02. Add a corrupt-checksum vector expecting `AVERROR_INVALIDDATA`.
6. **Fuzzing**: libFuzzer harness over `upa_read_header`+`upa_read_packet` (both modes) with ASan/UBSan, then enroll in **OSS-Fuzz** (FFmpeg already is; `tools/target_dem_fuzzer` covers new demuxers automatically once registered - confirm with `tools/target_dem_fuzzer` + `tools/target_dec_fuzzer -codec underpressure`).
7. Small review items: `libavcodec/version.h` minor bump + `doc/APIchanges`, `Changelog`, `doc/general_contents.texi`, `doc/demuxers.texi`; `git send-email` series split: (1) codec ID/desc, (2) demuxer, (3) decoder wrapper + configure, (4) FATE.
8. Post to ffmpeg-devel with spec link, benchmarks (28.70 % vs FLAC 28.76 % on 24/96, selective-read numbers), license (Apache-2.0 lib, LGPL wrapper).

## How this unlocks other players
* **VLC** (step 2): contrib/avcodec + avformat modules pick up `.upa` automatically when VLC ships an FFmpeg with the demuxer/decoder; a native VLC plugin can reuse `upadec.c` logic (UPK1) and call `upa_decode_segment` with a `stream_t` read callback (`UpaIO`).
* **mpv, Kodi, Plex/Jellyfin transcoders, Audacity (FFmpeg import), HandBrake, ffmpeg-based DAW importers**: no work beyond the FFmpeg release; selective read means `-upa_mode stereo_root` saves ~69-82 % I/O for phones and cars.
* **Chromium / Tesla browser**: only if their FFmpeg build enables the demuxer (Chromium whitelists formats) - keep the WebAssembly player for now.

## Further ABI suggestions (beyond underpressure_ext.h)
* `int32_t upa_spatial_json(UpaReader*, char **json, size_t *len)` (+ `upa_free`) - Level 3 leaves for object renderers (VLC/DAW); FFmpeg cannot carry them.
* Header introspection getters (`upa_root_mode`, `upa_branch_info(i, ...)`, `upa_preset_count/get`) so VLC/DAW plugins do not re-parse the header (the FFmpeg demuxer parses it itself on purpose, to stay library-free in packet mode).
* `upa_decode_segment_f32()` / `upa_decode_segment_s32()` deinterleaved or MSB-aligned variants so hosts (VST3/AU/CLAP use float planar) skip a conversion; and an optional checksum-verify flag.
* `upa_set_threads(r, n)` - hosts (audio threads) need to cap the internal thread pool; a no-allocation decode into caller scratch for real-time use.
* `UPA_ABI_VERSION` macro + `upa_abi_version()` so plugins can refuse mismatched libraries.
