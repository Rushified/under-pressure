# Reproducing the v2.3.1 100-track full-length benchmark

This directory has everything needed to repeat the benchmark behind
[`../100_track_full_benchmark_v2.3.1.csv`](../100_track_full_benchmark_v2.3.1.csv) and
[`../100_track_full_benchmark_v2.3.1.md`](../100_track_full_benchmark_v2.3.1.md).
No audio is committed. Tracks 1-99 come from public archive.org URLs listed in the manifest.

## Contents

| File | Purpose |
|---|---|
| `manifest_100.json` / `manifest_100.csv` | The 100 tracks: title, category, format, license, source URL and item page, and the expected PCM size and **PCM MD5** (plus WAV file MD5) of the exact input used |
| `dl.py` | Downloads tracks 1-99 and converts them to WAV with ffmpeg, then checks each against `pcm_md5` |
| `wavinfo.py` | WAV parser (handles JUNK chunks and RF64 sizes) used for PCM sizes and MD5s |
| `run.py` | Encodes every track at the chosen levels with a `upa` binary, decodes, and checks `upa verify` bit-exact (plus identical spatial JSON for #100) and the decoded-PCM MD5 |
| `ref.py` | Reference codecs: FLAC `-5`, `-8`, `-8 -e -p` and WavPack default, `-h`, `-hhx6`, with decode MD5 check |
| `gen_bench.py` | Builds `bench/100_track_full_benchmark_v2.3.1.{csv,md}`, including the floor and gap-to-floor tables |
| `results/res_v231.jsonl` | Raw per-track results for v2.3.1 (300 rows; #93 max is an OOM error row) |
| `results/res_v231_t093max_retry.jsonl` | The rerun of #93 max, alone, 4 threads (3 rows, identical bytes; `gen_bench.py` uses the successful row) |
| `results/res_v131.jsonl` | Raw per-track results for v1.3.1 (300 rows) |
| `reference/100_track_full_benchmark_v2.csv` | Copy of the original v2 benchmark (UPA v1.2.1, FLAC, WavPack columns reused because the inputs are identical) |
| `light_in_darkness_724.spatial.json` | Spatial sidecar for #100 (passed with `--spatial`) |
| `gen_light_in_darkness.py`, `prep_vox.py` | Generator for #100 (see "Track 100" below) |

## Requirements

- Linux x86_64 (the published run), Rust stable (`rustc 1.85.1` was used), `python3`, `curl`, `ffmpeg` (7.1.6)
- For the reference codecs: `flac` 1.5.0, `wavpack`/`wvunpack` 5.8.1
- Disk: about 10 GB for the WAV inputs (about 10.5 GB of PCM) plus temporary outputs
- RAM: at least 8 GB. **#93 max (24-bit 5.1, 318.9 s) peaks at about 7.8 GB RSS**; with 16 GB it was killed by the OOM killer when it ran alongside another encode, and it completed when run alone.
- Published run hardware: Intel Xeon, 8 vCPUs, 16 GB RAM.

## Steps

1. Build the encoder/decoder from the `v2.3.1` tag:
   ```sh
   git checkout v2.3.1
   cargo build --release --locked
   grep '^version' Cargo.toml                  # 2.3.1
   ```
   The published results used commit `cfa1e8a` (the codec is identical at the `v2.3.1` tag; later commits only add docs and this kit).

2. Get the inputs (run from this directory):
   ```sh
   cd bench/reproduce
   python3 dl.py --track100 /path/to/light_in_darkness_724.wav
   ```
   Expect `DLDONE 100 / 100 match pcm_md5`. Without `--track100`, #100 is skipped and 99 tracks are checked.

3. Run v2.3.1 (same settings as published: 4 threads per encode, 2 encodes at a time):
   ```sh
   python3 run.py v231 ../../target/release/upa fast,default,max 4 2
   ```
   Use 1 worker if memory is tight, especially for #93 max and #100 max. Each row prints `bytes verify md5`.

4. Optionally rerun the reference codecs, which replace the reused v2 columns:
   ```sh
   python3 ref.py --threads 8
   ```
   The original v2 run used 8 threads. FLAC output sizes do not depend on threads.

5. Rebuild the tables:
   ```sh
   mkdir -p out && python3 gen_bench.py out v231 v131
   ```
   With the committed raw results this regenerates the published CSV byte-for-byte. To use your own rerun, give it a new label in step 3 and pass that label here.

## v1.3.1 and v1.2.1

v1.2.1 columns come from the original v2 benchmark (`reference/100_track_full_benchmark_v2.csv`), made on the same inputs. Its source is the `v1.2.1` tag. v1.3.1 was run with the same `run.py` settings (4 threads, 2 workers); its source is not part of this repository's public branches, so use the committed `results/res_v131.jsonl` for comparison.

## How the numbers are computed

- **Weighted %** = sum(compressed bytes) / sum(PCM bytes) over the tracks in the group, per category and overall.
- **Floor** = the best real result per track among all listed codecs and versions (v2.3.1, v1.3.1, v1.2.1 at all presets, FLAC -8, FLAC -8 -e -p, WavPack -hhx6). No estimator lower bound exists for the full-length tracks, so where v2.3.1 max is itself the best, its gap is 0.000.
- **Gap to floor** = weighted % of the config minus the weighted floor, in percentage points, over the tracks where that config has a result.
- FLAC cannot encode #100 (13 channels, 32-bit float), so FLAC rows cover 99 tracks.

## Known caveats

- **Timings are not comparable across runs.** Encode/decode speeds depend on CPU, load, thread count and worker count. The v2.3.1 and v1.3.1 runs used 4 threads with 2 workers; the original v1.2.1 run used 8 threads. Compressed sizes are deterministic and are the comparable result.
- **#93 max needs about 7.8 GB RAM.** In the parallel run it was OOM-killed (`err: "Killed"` in `res_v231.jsonl`). It was rerun alone with 4 threads and passed `upa verify` and the PCM MD5 check with 167,554,422 bytes. Run it alone if you have limited memory: `python3 run.py v231_t093max ../../target/release/upa max 4 1 --only 93`.
- **The floor is the best real codec per track**, not a theoretical bound.
- **WavPack sizes can differ by a few hundred bytes between runs.** In a spot check, FLAC sizes matched the original v2 CSV exactly, while WavPack on #1 differed by 160-300 bytes with the same WavPack 5.8.1. UPA sizes matched exactly.
- **Track 100** ("Light in Darkness", 7.2.4, 13 ch, f32, 192 kHz) is an original CC0 piece and is not hosted publicly. `gen_light_in_darkness.py` regenerates it, but it also needs the vocal stems in a `src_vox/` folder, which are not included. Check any copy you get against `pcm_md5` in the manifest (`cf0ea0a715fde0203acae01114b05dd0`). Encode it with the sidecar: `run.py` adds `--spatial` automatically when `wav/t100.spatial.json` exists.
- Source files on archive.org can change or disappear. The `pcm_md5` column lets you confirm you have the same input.
