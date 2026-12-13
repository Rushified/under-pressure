# Under Pressure DAW plugins: CLAP · VST3 · Audio Unit

Plays and monitors `.upa` files in a DAW. You can listen to the **Level 1 stereo root** or the **full multichannel bed**. Playback follows the host transport with sample-accurate seeks, and **Level 3 spatial objects** are exposed as read-only parameters that the host can read and record.

```
integrations/daw-plugins/
├── core/upa_daw_engine.{h,c}      shared real-time engine (C11 + pthreads, on top of sdk/c libunderpressure_sdk)
├── clap/upa_clap_plugin.c         CLAP 1.2 plugin (plain C)      -> UnderPressurePlayer.clap   [built + tested on Linux]
├── clap/upa_clap_ext.h            custom extension "com.underpressure.player.file/1" (load by path)
├── clap/test/clap_host_test.c     dlopen-based CLAP host harness                              [built + run on Linux]
├── clap/third_party/clap/         official CLAP headers 1.2.11 (free-audio/clap e0657772, MIT)
├── vst3/UnderPressurePlayerVST3.{h,cpp}   VST3 SingleComponentEffect wrapper                 [source only, not compiled]
├── au/UnderPressurePlayerAU.{h,mm}, UnderPressurePlayerAUFactory.mm, Info.plist.in  AUv3     [source only, not compiled]
├── CMakeLists.txt                 all targets (CLAP default, -DUPA_BUILD_VST3=ON, -DUPA_BUILD_AU=ON)
└── Makefile                       Linux build of engine + CLAP + harness without CMake
```

## Engine (`core/upa_daw_engine`)
- **Threads.** A background reader thread decodes 1-second segments through `libunderpressure_sdk`, reading only the selected branch bytes, into a wait-free SPSC ring sized for at least 1 segment. Everything the audio thread calls (`process`, `seek`, `set_mode`, `set_gain_db`, `sync_transport`, `objects_at`) takes no locks, allocates nothing, and does no I/O.
- **Modes.** `UPA_MON_ROOT`: outputs 0/1 = Level 1 root (typically ~18–31% of the bytes, depending on channel count and inter-channel correlation). `UPA_MON_ALL`: every master channel, up to 16.
- **Seeking.** `segment = sample / segment_samples` plus an exact offset. While a seek is pending, host time keeps moving. Once it is serviced, the engine drops exactly the frames the host has passed, so output stays sample-locked to the timeline. Mode switches use the same path.
- **Gain.** Ramped once per block; 0 dB passes samples through bit-for-bit.
- **Level 3 objects.** The spatial JSON is parsed at load (a few KB read). `objects_at(t)` returns azimuth, elevation, distance, and gain for up to 16 objects.

## CLAP plugin
- **Ports.** Out 0 "Main" is stereo: the root, or bed L/R in All mode. Out 1 "Bed" has 16 channels: all master channels in All mode, silent in Root mode. No inputs. Reported latency is 0.
- **Parameters (28).** Gain dB (-60…+12), Monitor (Root/All, enum), Host Sync, Position (s, read-only), and Object 1–8 Azimuth/Elevation/Distance (read-only). Read-only values reach the host as `CLAP_EVENT_PARAM_VALUE` output events. Each parameter's module is named after its object, for example "Level 3 Spatial/Object 1 Bell arpeggio".
- **Transport.** With Host Sync on, `song_pos_seconds` is converted to file samples, and the plugin seeks whenever the host jumps more than 1 sample.
- **File.** Load through `clap.state` (path + mode + gain + sync), the `com.underpressure.player.file/1` extension, or the `UPA_CLAP_FILE` env var.
- **Known limits.** There is no sample-rate conversion, so run the host at the file's rate (48 kHz for the orbit demo, 96 kHz for wtc). Parameter events are applied at block start, not at their exact sample position. There is no GUI yet, so load files through state, the extension, or the env var.

## Stepped starts (v1.2.1)

When playback starts, seeks, or switches into All (bed) mode, the reader thread works in three steps. All of it runs on the reader thread: the audio thread is untouched (wait-free, 0 allocations).

1. It decodes only the **Level 1 stereo root** of the target segment and publishes it right away on outputs 0/1, at the native rate.
2. It decodes the full Level 2 bed (multi-threaded, reusing the root).
3. It promotes with a 15 ms equal-power crossfade (UPA_DAW_XFADE_MS). Later segments stream the full bed directly.

How much root is buffered adapts to the measured decode time.

- Engine API: upa_daw_set_stepped_start(e, on) / upa_daw_stepped_start(e). The default is on. UpaDawStats adds last_first_audio_ms, last_promote_ms and promotions.
- CLAP: the "Stepped Start" parameter (id 28, default On). Off = strict full-branch, bit-exact output from the first sample.
- VST3 / AU use the engine default (on).
- The reader now decodes with all cores (it used 2 threads before).

## Build
```sh
# Linux, no CMake (what was verified), from the libunderpressure repo root:
cd sdk && cargo build --release -p underpressure-sdk-c
cd ../integrations/daw-plugins && make && make test && make install-user     # ~/.clap/UnderPressurePlayer.clap
# Any OS with CMake:
cmake -B build -DCMAKE_BUILD_TYPE=Release && cmake --build build && ctest --test-dir build
# VST3 (Windows/macOS/Linux) - needs a C++17 compiler and the Steinberg SDK:
git clone --recursive https://github.com/steinbergmedia/vst3sdk
cmake -B build -DUPA_BUILD_VST3=ON -DVST3_SDK_ROOT=$PWD/vst3sdk && cmake --build build --config Release
# Audio Unit v3 (macOS, Xcode):
cmake -B build-mac -G Xcode -DUPA_BUILD_AU=ON && cmake --build build-mac --config Release
auval -v augn upaP UPrs
```

## What was built and run vs. what is only ready to build (Dec 12, 2026)
| Target | Status |
|---|---|
| `core/upa_daw_engine` | **Compiled on Linux** (gcc 14, `-std=c11 -Wall -Wextra -Wpedantic`: 0 warnings). Exercised by the CLAP harness below. |
| `UnderPressurePlayer.clap` | **Compiled and tested on Linux** (0 warnings, `-shared -fPIC`, only the `clap_entry` symbol exported, 6.8 MB with libunderpressure linked in statically). |
| `clap_host_test` | **Compiled and run on Linux.** All checks passed. See `VERIFIED.md`. |
| VST3 wrapper | Source plus CMake (`smtg_add_vst3plugin`). **Not compiled.** The box has no C++ compiler and no VST3 SDK. Expect small API fixes on first build against vst3sdk 3.7.x. |
| AU v3 wrapper | Source, Info.plist, and CMake. **Not compiled**, because it needs macOS/Xcode. Validate with `auval`. The bed bus copies the channels rendered for bus 0 in the same cycle, which assumes the host pulls bus 0 first. |
| top-level `CMakeLists.txt` | Written but **not run**, because the box has no `cmake`. The Makefile path was verified instead. |
