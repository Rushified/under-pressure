# Under Pressure v2.4.0

## Highlights
- New codec profile **0x05** for multichannel prediction: root-solved Level 2 channels (including the joint 2x2 root-solve) and partner-predicted channels (one or two partners, integer or float32). A 2.4 encoder writes 0x05 only when a file uses one of these tools; otherwise it writes 0x04. The 2.4 decoder reads profiles 0x01-0x05. Files written with profile 0x05 cannot be read by 2.3.1 decoders.
- CLI preset lineup **default / max / ultra** (`--level` or `-p`); `fast` is kept as an alias for `default`. `ultra` targets high channel counts (tested up to 128 channels) with bounded plans and two-partner prediction, and is never larger than `max`.
- **ADM BWF**: `bext` / `chna` / `axml` kept byte-exact, per-channel descriptor table (`upa_channels`) with hierarchical group presets, selective decode by channel or group name, and ADM `audioBlockFormat` position/gain keyframes stored as Level 3 spatial object series.
- **Stem and render bundling**: `upa encode --manifest` / `--render`, and `upa decode --manifest-out`.
- Decoder speed work (bit-exact, no format change): register-resident AVX2 / AVX-512 / VNNI LMS decode kernels, ARM NEON ports, fused rANS + adapt decode, order-specialised LPC restore, tiled PCM interleave, and parallel decode of solved channels in dependency waves.
- Encoder memory budget for `max` plans (`UPA_MEM_MB`), and multichannel float32 `max`/`ultra` skip the long-segment plans that never won (`UPA_LONGSEG_FLOAT=1` restores them).
- Parser hardening from the v2.4 fuzz pass: fixed an ADM `AT_` id UTF-8 char-boundary panic and malformed WAV `fmt` / block-align panics (now clean errors); new `tests/fuzz_v24_parsers.rs`. Also fixed spatial object series values past the end of the audio being dropped, and `upa decode` without arguments now prints usage instead of panicking.

## Benchmark: 100-track full-length gauntlet
Full-length inputs of the v2 100-track gauntlet. Weighted % = sum(compressed)/sum(PCM). The floor is the best real result per track among v2.4 and all earlier listed results. Negative deltas mean v2.4 is smaller. All 300 v2.4 runs (100 tracks x default, max, ultra) pass `upa verify` bit-exact plus decoded-PCM MD5. Full data: `bench/100_track_full_benchmark_v2.4.md` / `.csv`.

### Overall (100 tracks)

Floor: **53.526%**

| Config | Weighted % | Gap to floor (pp) | vs v2.3.1 same preset (pp) | vs WavPack -hhx6 (pp) | vs FLAC -8ep (pp, 99 tracks) |
|---|---:|---:|---:|---:|---:|
| UPA v2.4 default | 53.971 | +0.445 | -0.483 | -1.661 | -1.930 |
| UPA v2.4 max | 53.526 | +0.000 | -0.482 | -2.106 | -2.398 |
| UPA v2.4 ultra | 53.526 | +0.000 | -0.482 (vs max) | -2.106 | -2.398 |
| UPA v2.3.1 default | 54.454 | +0.928 | | | |
| UPA v2.3.1 max | 54.008 | +0.482 | | | |
| WavPack -hhx6 | 55.632 | +2.106 | | | |
| FLAC -8 -e -p | 56.513 | +2.398 | | | |

### By category (weighted %, gap to floor)

| Category | Floor | v2.4 default | v2.4 max / ultra | max vs v2.3.1 max | max vs WavPack -hhx6 | max vs FLAC -8ep |
|---|---:|---|---|---:|---:|---:|
| 24-bit stereo (40) | 56.311 | 56.727 (+0.417) | 56.311 (+0.000) | +0.000 | -0.910 | -1.114 |
| 16-bit stereo (35) | 55.566 | 55.827 (+0.261) | 55.566 (+0.000) | +0.000 | -1.194 | -2.062 |
| 16-bit mono (12) | 37.259 | 37.467 (+0.209) | 37.259 (+0.000) | +0.000 | -5.126 | -4.919 |
| 5.1 surround (12) | 47.128 | 48.029 (+0.901) | 47.128 (+0.000) | -0.422 | -6.156 | -6.996 |
| 7.2.4, 32-bit float, #100 (1) | 47.228 | 47.426 (+0.198) | 47.228 (+0.000) | -4.850 | -3.497 | n/a (FLAC cannot encode #100) |

### Compression
- **max / ultra**: smaller than WavPack `-hhx6` on **100/100** tracks and smaller than FLAC `-8 -e -p` on **99/99**. `max` is the floor on every track.
- **default**: smaller than WavPack on 87/100 (the 13 losses are all 24-bit stereo, worst #27 at +0.656 pp) and smaller than FLAC on 97/99 (#1 +0.047 pp, #27 +0.010 pp).
- Versus v2.3.1, v2.4 gains only on multichannel tracks: #94 (-0.193 pp), #95 (-6.061 pp, now ahead of WavPack) and #100 7.2.4 (-4.850 pp, now ahead of WavPack). Mono and stereo (#1-#87) are unchanged, with no regressions. `max` is 50.6 MB smaller than v2.3.1 `max` and 221.3 MB smaller than WavPack `-hhx6`.
- `ultra` output is byte-identical to `max` on all 100 tracks of this corpus (at most 13 channels).

### Decode speed (median per-track x real time)

| Config | All 100 | 24-bit stereo | 16-bit stereo | Mono | 5.1 | #100 7.2.4 |
|---|---:|---:|---:|---:|---:|---:|
| v2.4 default, 8 threads | 635.0 | 514.0 | 656.2 | 1192.3 | 325.4 | 39.5 |
| v2.4 default, 1 thread | 171.2 | 167.7 | 172.4 | 320.0 | 61.2 | 8.5 |
| v2.4 max, 8 threads | 396.4 | 334.6 | 504.0 | 259.3 | 177.6 | 22.8 |
| v2.4 max, 1 thread | 93.7 | 80.8 | 109.4 | 255.8 | 36.3 | 4.0 |
| v2.4 ultra, 8 threads | 391.1 | 337.0 | 504.0 | 259.3 | 164.8 | 21.9 |
| WavPack -hhx6, 8 threads | 871.7 | 783.5 | 937.7 | 1982.4 | 157.7 | 21.7 |
| FLAC -8ep, 1 thread (99 tracks) | 587.7 | 514.4 | 732.0 | 1529.9 | 227.2 | n/a |

- **Versus v2.3.1**: 8-thread decode is faster on 100/100 tracks, median per-track ratio 2.68x (`default`) and 2.14x (`max`). v2.3.1 was timed at 4 threads with 2 parallel jobs, so this is indicative only.
- **Versus WavPack -hhx6 (8 threads)**: v2.4 does **not** lead overall (WavPack median 871.7x; v2.4 `default` faster on 18/100, `max` on 9/100) and trails on stereo and mono. v2.4 does decode faster than WavPack on 5.1 surround (`default` 325.4x vs 157.7x, faster on 12/12; `max` 177.6x vs 157.7x, faster on 7/12) and on #100 7.2.4 (`default` 39.5x and `max` 22.8x vs 21.7x).
- **Versus FLAC -8ep (1 thread)**: v2.4 is slower on 99/99 tracks (`default` median ratio 0.29, `max` 0.16).
- Peak encode RAM across the gauntlet: `default` 628 MB, `max` 6,799 MB (#93), `ultra` 9,100 MB (#98). Some multichannel encode times show contention noise (for example #98 `max` 1,476 s vs `ultra` 983 s for identical output), so encode times are indicative.

## Compatibility
- The v2.4.0 decoder reads profiles 0x01-0x05. Profile 0x05 files are rejected by 2.3.1 and earlier decoders.
- The bundled web player WASM modules in `docs/` were last rebuilt for 1.2.1 and are unchanged in this release.

## Downloads
- See the assets attached to this release and `SHA256SUMS`.
