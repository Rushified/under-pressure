# Changelog

## [2.4.0] - 2026-12-24

Profile 0x05 when root-solve is used; the decoder reads profiles 0x01-0x05.

### Format (profile 0x05)
- Root-solved Level 2 channels (SPEC 9.1): with a static downmix root, up to two channels are predicted from the root minus the other channels.
- Joint 2x2 root-solve (SPEC 9.1, side 3): when both solved channels contribute to both L and R (such as default +-30 deg downmix layouts where side 0/1 alone solved only 1 channel), the first entry solves from `a*L + b*R` with the second channel eliminated, then the second solves normally. Bit-exact real coded bytes: 16-ch f32 default 46.74 -> 44.08 % (-2.66 pt), 32-ch f32 default 49.36 -> 48.30 % (-1.05 pt), 16-ch int24 downmix default 43.07 -> 39.37 % (-3.70 pt), 7.2.4 #100 excerpt without spatial JSON 46.81 -> 44.63 % (-2.18 pt), with spatial JSON 44.80 -> 44.73 % (-0.07 pt).
  Full-length #100 (7.2.4 float 192 kHz): default 52.286 -> 47.962 %, max -> 47.785 % (WavPack -hhx6 50.725 %).

- Partner-predicted Level 2 channels (SPEC 9.4): solve entries with side 2 predict an integer or float32 channel from one other channel (e.g. L/R
  stems) when a pre-screen says it beats the root. Default preset: leadme128_60s (128 ch) 45.205 -> 42.461 %, t095 (5.1) -6.1 points,
  never larger on the 6-ch gauntlet tracks; decode time unchanged. UPA_NO_PARTNER=1 disables it.

- Two-partner entries (SPEC 9.4): a side 2 entry may name a second partner (gq = 2, root slot R): root predictor input [x_p, x_q].
- Float32 partner entries (SPEC 9.4): partner entries are valid in float32 files (int24 downmix root); partner samples are mapped to
  the float solved grid, s = round(v * 2^39). Default preset: #100 (13 ch f32 192 kHz) 47.962 -> 47.426 % (-0.54 pt), first 30 s of uni48
  (128 ch f32 48 kHz) 51.914 -> 49.577 % (-2.34 pt); decode 1t +2 % / ~+7 %, 8t unchanged; bit-exact, MD5 OK.

### Metadata, ADM BWF, & Stems/Renders (SPEC 9.6)
- ADM BWF `audioBlockFormat` position/gain keyframes (`rtime` decimal or fractional `S`, spherical or Cartesian `X/Y/Z`, linear or `dB` gain) are automatically extracted from `axml` and stored as Level 3 spatial `objects` series (10/20/50 Hz) when `"objects"` is not already supplied.
- Multi-file stem folders and derived renders: `upa encode --manifest <manifest.json> <out.upa>`, `--render <name>:<wav>`, and `upa decode <in.upa> --manifest-out <dir>` pack heterogeneous-length 16/24-bit and float32 stems + derived renders into one `.upa` (with `upa_manifest` metadata and `Renders/<name>` group presets) and extract every WAV bit-exact at its original frame count; `upa info` displays manifest summaries.

### Fixes
- Spatial metadata: object series values past the end of the audio (e.g. a final keyframe at t = end) were silently dropped; the last
  segment's leaf now carries them (SPEC 6). Files that round-tripped before decode identically.
- `upa decode` without arguments prints usage instead of panicking.
- ADM `chna` / `axml` parsing: a track format ID starting with `AT_` whose bytes 3..11 split a multi-byte UTF-8 character (possible with malformed or non-UTF-8 ADM metadata, via lossy UTF-8 decoding) made `parse_adm_descriptors` / `parse_adm_keyframes` panic on a char-boundary slice during encode of an ADM BWF input. The slice now uses `str::get`, which skips the fallback mapping instead of panicking; valid ASCII ADM IDs are unaffected. Found by the v2.4 parser fuzz pass (`tests/fuzz_v24_parsers.rs`).
- WAV reader (`wav::read_info` / `PcmReader::read_seg`), used by `upa encode` and `--manifest` assembly: malformed input WAVs could panic instead of failing cleanly. (1) A `fmt ` chunk declaring fewer than 16 bytes while the file continued indexed past the bytes read. (2) A `fmt ` chunk with block align smaller than channels x bytes-per-sample made `read_seg` index past its buffer (5 panics in 50,000 manifest mutations). (3) A zero block align would divide by zero. Such headers are now rejected with an error (`invalid WAV fmt chunk ...`); valid WAV/RF64/BW64 files always have block align = channels x bytes-per-sample (or larger) and are unaffected. Found by the v2.4 parser fuzz pass.

### Encoder
- New ultra preset (`-p ultra`, Level::Ultra, FFI level 3; SPEC 9.5): one ~1 s-segment plan, LMS cascades <= 512 taps, two-partner
  prediction for integer files with >= 64 channels; 3-63 channels compete with the max plans (size <= max). leadme128_60s: max 40.907 % ->
  ultra 40.334 %, encode 2977 -> 79.6 s, RAM 9.70 GB -> 266 MB, decode 1t ~68 -> ~32 s, 8t ~16.3 -> ~4.8 s. 64 ch: 37.932 -> 36.847 %.
- 16-63 ch ultra bounded 2-plan path + long-segment batch RAM cap (SPEC 9.5): eliminates the 16/32-ch encode time & RAM cliff (int24 16ch 131.5 -> 36.8 s, 2.97 GB -> 487 MB; int24 32ch 248.9 -> 50.9 s, 4.23 GB -> 619 MB, 8t decode 3.45 -> 2.02 s; f32 16ch 59.2 -> 18.9 s, 481 MB; f32 32ch 109.0 -> 28.9 s, 493 MB).
- ultra now also applies to multichannel float32 (same channel-count rules; SPEC 9.5): first 30 s of uni48 (128 ch) max 48.539 ->
  ultra 47.880 %, encode 373 -> 41 s, RAM 7.75 GB -> 273 MB, decode 1t ~27 -> ~16 s, 8t ~5.7 -> ~2.6 s; #100 (13 ch) ultra = max =
  424,373,007 B (47.228 %, was 47.785 %).
- max plans run under a memory budget (UPA_MEM_MB; default 80% of MemAvailable). A plan starts only when its estimated working set fits
  next to the running ones; bytes are unchanged. Plans keep the v2.3.1 thread split, so a machine with enough RAM runs the same schedule.
- Multichannel float32 long-segment plan pruning (SPEC 8.6 / 9.5): at `max` and `ultra`, float32 input with > 2 channels no longer tries
  the five R9 long / whole-file segment plans (they lost to the 20 ms x 50 plan on 7.2.4 #100 and each cost 2.5-2.7 GB RSS).
  Encoder-only, format unchanged; `UPA_LONGSEG_FLOAT=1` restores them. #100 excerpt (30 s, 8t): max encode 214.98 -> 72.94 s (-66 %),
  peak RSS 7,217.7 -> 436.9 MB (-94 %); ultra 243.54 -> 84.72 s (-65 %), 4,789.0 -> 555.1 MB (-88 %); both 132,959,982 B (44.391 %)
  before and after, 0 bytes compression loss, bit-exact. Mono (t079, t082), 5.1 int (t094) and leadme128 (default, ultra) byte-identical.

### Decoder speed (bit-exact; no format change)
- AVX2 LMS decode kernels: 8/16/32-tap stages keep weights and the a/h windows in registers (sliding one lane per sample) and take the
  newest lane in scalar, which removes store-forwarding stalls; longer stages (mu >= 0) keep older chunks in memory and only the last
  chunk in registers. Plus a single bit-reader call for adapt raw bits, a packed rANS slot table and a fixed-window LPC restore.
  1-thread decode: full #100 default 18.5 -> 13.2 s; uni48 (128 ch float) default 110.9 -> 76.0 s (P3 step 1 build). UPA_NO_UNDO2=1 /
  UPA_NO_REGLMS=1 switch the new kernels off.
- LPC restore with the order as a compile-time constant (orders 1-32, fully unrolled): 1-thread decode full #100 default 13.3 -> 12.5 s,
  leadme128_60s (128 ch int) 33.1 -> 30.5 s; bit-identical. UPA_NO_RESTFIX=1 uses the generic loop.
- Fused rANS + adapt raw-bit decode in one loop (the two dependency chains overlap), per-thread cached rANS slot table, branchless
  renormalisation: 1-thread decode full #100 default 12.4 -> 11.6 s (WavPack -hhx6 11.24 s), leadme128_60s 30.8 -> 28.9 s; bit-identical.
  UPA_NO_FUSE=1 uses the separate loops.
- PCM interleave in 256-sample time tiles (each channel pass stays in cache): 1-thread decode full #100 default 11.15 -> 10.84 s median
  of 5 (WavPack -hhx6 11.24 s), leadme128_60s 28.80 -> 27.91 s; same bytes.
- Solved channels (root-solve and partner entries) decode in dependency waves, each wave in parallel over (segment, entry); before,
  one segment's solved entries ran on one thread. leadme128_60s max (one segment, 61 partners) @8t 40.0-46.6 -> 14.5 s; default @8t
  4.3-5.8 -> 3.9-4.5 s; @1t unchanged within noise (62.1/63.6 vs 64.3/65.1 s). Same output.
- P3 step 8 (decoder-only, bit-identical): 4-tap scalar-register LMS decode kernel (presets 6/7/9 trailing stage, all architectures),
  AVX-512BW register-resident 256/512-tap (and general 32-multiple) LMS decode kernels (UPA_NO_AVX512=1 disables), whole-frame AVX2 JX
  restore with precomputed aux sums and register-resident orders 8/16, inline BitReader <= 56-bit fast path (cold EOF tail) fused with
  direct i64 unzigzag in rANS+adapt decode, single root_to_float_domain_f when both root slots alias, and removal of redundant zero-scan
  in LMS dispatch. Interleaved A/B (medians, MD5 OK): #100 default @1t 11.14 -> 10.24 s (-8.1 %, vs WavPack -hhx6 11.24 s) / @8t 1.81 ->
  1.64 s; leadme128_60s default @1t 27.55 -> 20.16 s (-26.8 %) / @8t 3.74 -> 3.61 s; t042 (16-bit) default @1t 0.306 -> 0.259 s (-15.4 %);
  t073 (24-bit) default @1t 0.420 -> 0.365 s (-13.1 %).
- Decode-speed pass (decoder-only, bit-identical; encoded bytes unchanged): branchless AVX2 16/32-tap undo2 (weight update always
  applied via sign, MAC path specialised by const generic), AVX-512BW + VNNI register-resident 256/512-tap decode kernel
  (UPA_NO_VNNI=1 falls back to the AVX-512BW kernel), branchless 4-tap undo_reg4 with off-critical-path partial dot that also writes
  carried frame state directly (no scratch copy), reuse of per-stage scratch buffers in stage_st, 4-way unrolled pre-resized LPC
  restore_fixed, and ARM NEON ports of undo2 (16/32 taps) and undo3 (>= 48 taps, multiple of 16). Interleaved 5-rep idle A/B vs
  6e08b94 (medians, MD5 OK): t004 default @1t 0.697 -> 0.620 s (-11.1 %) / @8t 0.146 -> 0.143 s (-2.0 %); t042 default @1t 0.265 ->
  0.255 s (-3.8 %) / @8t 0.065 -> 0.062 s (-4.6 %); leadme128_60s default @1t 21.883 -> 19.707 s (-9.9 %) / @8t 4.052 -> 3.630 s
  (-10.4 %); leadme128_60s ultra @1t 26.154 -> 25.384 s (-2.9 %) / @8t 3.833 -> 3.642 s (-5.0 %); t073 default @8t 0.086 -> 0.083 s
  (-3.5 %, 9-rep tiebreaker), @1t flat; #100 default flat. AVX-512 restore_w / restore_jx variants and 32-tap AVX-512 LMS were tried
  and dropped (7-16 % regressions from ZMM transition cost). 5-way MD5 parity (x86, x86 new, ARM NEON, ARM scalar, ARM NEON without
  undo2/3) across all 6 probe files.
- AVX-512BW + VNNI long-stage LMS decode kernel (`undo3_avx512_vnni<MAC>`, decoder-only, bit-exact; `UPA_NO_VNNI=1` falls back to
  `undo3_avx512`): extends VNNI `vpdpwssd` + 4-way accumulators + const-generic MAC specialisation to 1024/2048-tap stages (`max`
  decode). Idle 5-rep interleaved A/B vs 77540f2 (medians, all MD5 OK): t004 max @1t 1.953 -> 1.839 s (-5.8 %) / @8t 0.425 -> 0.386 s
  (-9.2 %); t061 max @1t 0.701 -> 0.641 s (-8.6 %); t073 max @1t 0.620 -> 0.562 s (-9.3 %); t094 max @1t 2.112 -> 1.989 s (-5.8 %) /
  @8t 0.460 -> 0.452 s (-1.7 %); t100 max @1t 9.369 -> 8.694 s (-7.2 %) / @8t 1.409 -> 1.333 s (-5.4 %).

### CLI
- ADM BWF and channel descriptors (SPEC 9.6): `upa encode` keeps `bext` / `chna` / `axml` byte-exact (static blob key `upa_adm`), maps
  `chna` + `axml` to a per-channel descriptor table `upa_channels` (name, role, hierarchical group) and adds every group prefix and role as a
  header preset. `--channel ch:name[:role[:group]]` (encode), `--group <g>`, `name:<n>` and bare names / groups in `--channels` (decode, verify;
  root and partner dependencies are decoded automatically); `upa info` lists descriptors and ADM chunk sizes. Full-channel WAV decode restores
  the chunks byte-for-byte. No bitstream change.
- Preset lineup: the CLI offers `--level default|max`; `fast` is kept as an alias for default and `-p` as a short form of `--level`
  (`-p fast` == default). The library `Level::Fast` and FFI level 0 are unchanged for existing callers (deprecated).
- `--channels` accepts group / preset names (e.g. `--channels strings,root`).


### CLI presets
- The v2.4 CLI preset lineup is `default`, `max` and `ultra` (`--level` or `-p`); `fast` remains accepted as an alias for `default`.

### Benchmark: 100-track full-length gauntlet (v2.4.0, commit 8dbf0b8)
See `bench/100_track_full_benchmark_v2.4.md` and `.csv`. Weighted % of PCM; floor = best real result per track among v2.4 and all earlier listed results (53.526% over all 100 tracks; 54.115% over the 99 FLAC-compatible tracks).

| Config | Weighted % | Gap to floor (pp) | vs v2.3.1 same preset | vs WavPack -hhx6 | vs FLAC -8ep (99 tracks) |
|---|---:|---:|---:|---:|---:|
| v2.4 default | 53.971 | +0.445 | -0.483 | -1.661 | -1.930 |
| v2.4 max | 53.526 | +0.000 | -0.482 | -2.106 | -2.398 |
| v2.4 ultra | 53.526 | +0.000 | -0.482 (vs v2.3.1 max) | -2.106 | -2.398 |

- `max` and `ultra` are smaller than WavPack -hhx6 on 100/100 tracks and smaller than FLAC -8ep on 99/99. `default` is smaller than WavPack on 87/100 (the 13 losses are all 24-bit stereo) and smaller than FLAC on 97/99 (#1 +0.047 pp, #27 +0.010 pp).
- v2.4 improves on v2.3.1 only on multichannel tracks #94 (-0.193 pp), #95 (-6.061 pp) and #100 7.2.4 (-4.850 pp); mono and stereo tracks #1-#87 are unchanged. `ultra` output is byte-identical to `max` on all 100 tracks of this corpus (its advantage appears above 12 channels, e.g. 128-channel files).
- 300/300 track x preset runs are bit-exact (`upa verify` and decoded-PCM MD5).
- Decode speed (median per-track x real time): `default` 635.0x at 8 threads / 171.2x at 1 thread; `max` 396.4x / 93.7x. At 8 threads v2.4 is faster than v2.3.1 on 100/100 tracks (median per-track ratio 2.68x for `default`, 2.14x for `max`), but v2.3.1 was timed at 4 threads with 2 parallel jobs, so this is not strictly apples-to-apples.
- v2.4 does not lead on decode speed overall: at 8 threads WavPack -hhx6 has a median of 871.7x, and v2.4 `default` is faster than it on 18/100 tracks and `max` on 9/100. v2.4 does decode faster than WavPack -hhx6 on 5.1 surround (`default` 325.4x vs 157.7x, faster on 12/12; `max` 177.6x vs 157.7x, faster on 7/12) and on #100 7.2.4 (`default` 39.5x and `max` 22.8x vs 21.7x). At 1 thread v2.4 is slower than FLAC -8ep on 99/99 tracks (`default` median ratio 0.29, `max` 0.16).
- Peak encode RAM: `default` 628 MB, `max` 6,799 MB (#93), `ultra` 9,100 MB (#98).

## [2.3.1] - 2026-12-17

Profile 0x04 (unreleased until now). The decoder still reads profiles 0x01-0x03.

### Presets
- **fast**: 16-bit specialist with fast decode (long 170.7 ms frames, LMS presets 1-8 plus the medium 256-tap magnitude-adaptive preset 13).
- **default**: all-rounder for all materials (16-bit uses the fast 16-bit path with presets 1-6 and 13; 24-bit uses 20 ms frames; float/spatial use float-chain stereo roots).
- **max**: smallest files; tries several encoder plans (frame geometries, LMS presets 1-15, stereo pairing search) and keeps the smallest. Slow to encode.

### Format (profile 0x04)
- Stereo-root wasted-LSB pre-shift, float stereo-root chains, stereo-root inter-channel prediction (JX), JX with both root channels, magnitude-adaptive LMS stages, sparse-value frame mode 12. See SPEC.md section 8.

### Encoder
- Material-targeted plans per level; int24 downmix root for float/spatial files.
- Round 9: at `max`, mono and multichannel input (channels == 1 or > 2) also tries long / whole-file segment plans. Encoder-only; the format is unchanged. `UPA_NO_LONGSEG=1` disables it. Stereo and `fast`/`default` are unchanged.

### Benchmarks
- See `bench/100_track_full_benchmark_v2.3.1.md` (full 100-track set). Overall weighted % (gap to floor, pp): v2.3.1 fast 54.482 (+0.622), default 54.454 (+0.594), max 54.008 (+0.148); v1.3.1 max 55.522 (+1.662); v1.2.1 max 55.877 (+2.017); WavPack -hhx6 55.632 (+1.772); FLAC -8 56.577 (+2.423, 99 tracks). Floor 53.860. 300/300 v2.3.1 encodes bit-exact (verify + PCM MD5).
