# Under Pressure v2.3.1

## Highlights
- Three encoder presets with distinct roles: **fast** (16-bit specialist, fast decode), **default** (all-rounder), **max** (smallest files, slow encode).
- New codec profile **0x04**; the decoder remains backward compatible with profiles 0x01-0x03.
- Round 9: **long-segment plans at `max` for mono and multichannel** input (encoder-only, format unchanged, `UPA_NO_LONGSEG=1` to disable).

## Benchmark: 100-track full-length gauntlet
Full-length inputs of the v2 100-track gauntlet (identical PCM sizes, channels and sample rates). Weighted % = sum(compressed)/sum(PCM). The floor is the best real result per track among all listed codecs and versions, because no estimator lower bound exists for the full-length tracks; where v2.3.1 max is itself the best, its gap is 0.000. Speed is the median per-track multiple of real time; v2.3.1 and v1.3.1 ran at 4 threads, the original v1.2.1 run at 8 threads, so speeds are indicative only. All 300 v2.3.1 encodes (100 tracks x 3 presets) and all 300 v1.3.1 encodes pass `upa verify` bit-exact plus PCM MD5. #93 max (24-bit 5.1) was OOM-killed while encoding alongside another job; it was re-run alone with 4 threads and passed both checks (peak RSS about 7.78 GB). Full per-track data: `bench/100_track_full_benchmark_v2.3.1.csv`; details in `bench/100_track_full_benchmark_v2.3.1.md`.

### Overall

Floor: **53.860%**

| Config | Tracks | Weighted % | Gap to floor (pp) | Median enc xRT | Median dec xRT |
|---|---:|---:|---:|---:|---:|
| UPA v2.3.1 fast | 100 | 54.482 | +0.622 | 18.6 | 230 |
| UPA v2.3.1 default | 100 | 54.454 | +0.594 | 21.2 | 234 |
| UPA v2.3.1 max | 100 | 54.008 | +0.148 | 1.6 | 188 |
| UPA v1.3.1 fast | 100 | 56.869 | +3.009 | 183.8 | 553 |
| UPA v1.3.1 default | 100 | 55.702 | +1.842 | 52.5 | 371 |
| UPA v1.3.1 max | 100 | 55.522 | +1.662 | 11.2 | 295 |
| UPA v1.2.1 fast | 100 | 56.404 | +2.544 | — | 575 |
| UPA v1.2.1 default | 100 | 56.376 | +2.516 | — | 557 |
| UPA v1.2.1 max | 100 | 55.877 | +2.017 | — | 449 |
| FLAC -8 | 99 | 56.577 | +2.423 | — | — |
| FLAC -8 -e -p | 99 | 56.513 | +2.360 | — | — |
| WavPack -hhx6 | 100 | 55.632 | +1.772 | — | — |

### 24-bit stereo (40 tracks)

Floor: **56.311%**

| Config | Tracks | Weighted % | Gap to floor (pp) | Median enc xRT | Median dec xRT |
|---|---:|---:|---:|---:|---:|
| UPA v2.3.1 fast | 40 | 56.805 | +0.494 | 37.0 | 297 |
| UPA v2.3.1 default | 40 | 56.727 | +0.417 | 32.0 | 218 |
| UPA v2.3.1 max | 40 | 56.311 | +0.000 | 1.6 | 171 |
| UPA v1.3.1 fast | 40 | 57.232 | +0.922 | 143.5 | 416 |
| UPA v1.3.1 default | 40 | 56.593 | +0.282 | 43.8 | 235 |
| UPA v1.3.1 max | 40 | 56.458 | +0.147 | 10.3 | 220 |
| UPA v1.2.1 fast | 40 | 56.808 | +0.497 | — | 533 |
| UPA v1.2.1 default | 40 | 56.788 | +0.477 | — | 504 |
| UPA v1.2.1 max | 40 | 56.471 | +0.161 | — | 404 |
| FLAC -8 | 40 | 57.462 | +1.152 | — | — |
| FLAC -8 -e -p | 40 | 57.424 | +1.114 | — | — |
| WavPack -hhx6 | 40 | 57.221 | +0.910 | — | — |

### Native 16-bit stereo (35 tracks)

Floor: **55.566%**

| Config | Tracks | Weighted % | Gap to floor (pp) | Median enc xRT | Median dec xRT |
|---|---:|---:|---:|---:|---:|
| UPA v2.3.1 fast | 35 | 55.772 | +0.206 | 17.1 | 227 |
| UPA v2.3.1 default | 35 | 55.827 | +0.261 | 20.7 | 242 |
| UPA v2.3.1 max | 35 | 55.566 | +0.000 | 1.7 | 218 |
| UPA v1.3.1 fast | 35 | 59.795 | +4.228 | 199.2 | 642 |
| UPA v1.3.1 default | 35 | 56.714 | +1.148 | 56.6 | 399 |
| UPA v1.3.1 max | 35 | 56.407 | +0.841 | 11.8 | 330 |
| UPA v1.2.1 fast | 35 | 59.224 | +3.658 | — | 641 |
| UPA v1.2.1 default | 35 | 59.176 | +3.610 | — | 623 |
| UPA v1.2.1 max | 35 | 58.117 | +2.551 | — | 500 |
| FLAC -8 | 35 | 57.692 | +2.125 | — | — |
| FLAC -8 -e -p | 35 | 57.629 | +2.062 | — | — |
| WavPack -hhx6 | 35 | 56.760 | +1.194 | — | — |

### Mono (12 tracks)

Floor: **37.259%**

| Config | Tracks | Weighted % | Gap to floor (pp) | Median enc xRT | Median dec xRT |
|---|---:|---:|---:|---:|---:|
| UPA v2.3.1 fast | 12 | 37.461 | +0.202 | 60.9 | 301 |
| UPA v2.3.1 default | 12 | 37.467 | +0.209 | 88.8 | 338 |
| UPA v2.3.1 max | 12 | 37.259 | +0.000 | 8.9 | 183 |
| UPA v1.3.1 fast | 12 | 41.824 | +4.566 | 404.0 | 1352 |
| UPA v1.3.1 default | 12 | 40.500 | +3.242 | 156.3 | 801 |
| UPA v1.3.1 max | 12 | 40.396 | +3.137 | 41.8 | 653 |
| UPA v1.2.1 fast | 12 | 41.208 | +3.949 | — | 1347 |
| UPA v1.2.1 default | 12 | 41.176 | +3.918 | — | 1259 |
| UPA v1.2.1 max | 12 | 40.434 | +3.176 | — | 1012 |
| FLAC -8 | 12 | 42.356 | +5.097 | — | — |
| FLAC -8 -e -p | 12 | 42.178 | +4.919 | — | — |
| WavPack -hhx6 | 12 | 42.384 | +5.126 | — | — |

### 5.1 surround (12 tracks)

Floor: **47.348%**

| Config | Tracks | Weighted % | Gap to floor (pp) | Median enc xRT | Median dec xRT |
|---|---:|---:|---:|---:|---:|
| UPA v2.3.1 fast | 12 | 48.424 | +1.076 | 5.6 | 76 |
| UPA v2.3.1 default | 12 | 48.451 | +1.103 | 5.3 | 71 |
| UPA v2.3.1 max | 12 | 47.551 | +0.203 | 0.0 | 51 |
| UPA v1.3.1 fast | 12 | 53.551 | +6.203 | 70.4 | 188 |
| UPA v1.3.1 default | 12 | 51.857 | +4.509 | 21.7 | 128 |
| UPA v1.3.1 max | 12 | 51.533 | +4.185 | 5.8 | 99 |
| UPA v1.2.1 fast | 12 | 52.839 | +5.491 | — | 208 |
| UPA v1.2.1 default | 12 | 52.791 | +5.443 | — | 213 |
| UPA v1.2.1 max | 12 | 51.835 | +4.487 | — | 174 |
| FLAC -8 | 12 | 54.264 | +6.917 | — | — |
| FLAC -8 -e -p | 12 | 54.124 | +6.777 | — | — |
| WavPack -hhx6 | 12 | 53.284 | +5.936 | — | — |

### Ultra High Quality (7.2.4) (1 tracks)

Floor: **50.725%**

| Config | Tracks | Weighted % | Gap to floor (pp) | Median enc xRT | Median dec xRT |
|---|---:|---:|---:|---:|---:|
| UPA v2.3.1 fast | 1 | 52.258 | +1.533 | 0.7 | 9 |
| UPA v2.3.1 default | 1 | 52.286 | +1.561 | 0.9 | 20 |
| UPA v2.3.1 max | 1 | 52.078 | +1.353 | 0.1 | 10 |
| UPA v1.3.1 fast | 1 | 59.012 | +8.287 | 6.7 | 19 |
| UPA v1.3.1 default | 1 | 58.974 | +8.249 | 2.8 | 17 |
| UPA v1.3.1 max | 1 | 58.974 | +8.249 | 1.1 | 18 |
| UPA v1.2.1 fast | 1 | 58.974 | +8.249 | — | 19 |
| UPA v1.2.1 default | 1 | 58.974 | +8.249 | — | 23 |
| UPA v1.2.1 max | 1 | 59.229 | +8.504 | — | 20 |
| FLAC -8 | 0 | n/a | | | |
| FLAC -8 -e -p | 0 | n/a | | | |
| WavPack -hhx6 | 1 | 50.725 | +0.000 | — | — |

## Verification
- `cargo test --release`: 12 suites, 24 passed, 0 failed.
- Conformance: 7/7 vectors bit-exact.
- ARM (aarch64 under qemu), NEON and scalar: max encodes of t082 and t051 byte-identical to x86; x86 without AVX2 identical; decoded output MD5 matches the source.
- WASM (wasm32-unknown-unknown, Node): 2 files decoded, 0 mismatched samples.
- Backward compatibility: v2.3.1 decoder output identical to the v1.2.1 decoder on profiles 0x01, 0x02 and 0x03 (6 files each); profile 0x04 output identical to the earlier v2.3.1 (R6) decoder on 12 files.
- 100-track gauntlet: 300/300 v2.3.1 encodes and 300/300 v1.3.1 encodes pass verify + PCM MD5.

## Compatibility
- Decoders of v2.3.1 read profiles 0x01-0x04. Files written with profile 0x04 are not readable by 1.2.1 decoders.

## Downloads and reproduction
- Prebuilt `upa` CLI: Linux x86_64 and Linux aarch64 (see assets).
- WebAssembly decoder: `underpressure-wasm-v2.3.1.zip`.
- Benchmark data: `100_track_full_benchmark_v2.3.1.csv` / `.md`.
- Reproduction kit: `under-pressure-v2.3.1-reproduce-kit.zip`, or `bench/reproduce/REPRODUCING.md` in the repository.
- Checksums: `SHA256SUMS`.
