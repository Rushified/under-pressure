# Under Pressure (`.upa`) plugin for VLC

A native VLC **demux** module (`libupa_plugin.so`, module name `upa`) that plays and seeks
Under Pressure lossless tree-audio files. Step 2 of the adoption order (after FFmpeg).

* Targets **VLC 3.0.x** (built and tested against the Debian VLC 3.0.24 `vlc-plugin` SDK; ABI tag
  `vlc_entry__3_0_0ft64`). VLC 4.x changes the demux API (`vlc_tick_t`, `demux_t` = `stream_t`) and needs a port.
* Probes the `UPA1` magic (container v1) and validates the header, so it works for any file name; a
  `.upa` file without the magic is logged and left to other demuxers.
* Decodes through **libunderpressure**, one ~1 s segment at a time (`upa_decode_segment`), and hands VLC
  raw PCM: `s24l` for int24 files, `f32l` for float32 files, at the file's sample rate, with the
  channel count of the selection. VLC's stock `araw` decoder does the rest.
* Accurate duration (`total_samples / rate`), **segment seeking** (`DEMUX_SET_TIME`,
  `DEMUX_SET_POSITION`): the seek jumps straight to the independent segment holding the target and
  trims to the exact sample, so seeks are sample-accurate and bit-exact.
* Metadata: logged on open and exposed as VLC meta extras (*Tools > Media Information > Metadata*):
  `UPA_SAMPLE_RATE`, `UPA_BIT_DEPTH`, `UPA_FORMAT`, `UPA_CHANNELS`, `UPA_OUTPUT_CHANNELS`, `UPA_MODE`,
  `UPA_ROOT`, `UPA_SEGMENTS`, `UPA_SEGMENT_SAMPLES`, `UPA_TOTAL_SAMPLES`, `UPA_BRANCHES`,
  `UPA_SPATIAL_OBJECTS` (Level 3 leaves), `UPA_SPATIAL_SERIES`, `UPA_SPATIAL_METADATA_RATE`,
  `UPA_SPATIAL_TEMPLATE` (the spatial JSON skeleton), `UPA_PRESET_<name>`, `UPA_LIBRARY`.

## Options

| Option | Values | Meaning |
|---|---|---|
| `--upa-mode` | `all` (default), `root`, `auto` | `all`: every discrete channel (Level 2 bed). `root`: only the Level 1 stereo root (typically reads ~18–31% of the file, depending on channel count and inter-channel correlation). `auto`: `all` when VLC can render the channel count (<= 9 in VLC 3), otherwise `root`. |
| `--upa-channels` | e.g. `0,1,4-7`, `root,4-6,9`, `bed`, `objects` | Overrides `--upa-mode`: 0-based channel indices, ranges, `root` (2 channels), or a preset name stored in the file. |

VLC 3's audio output renders at most 9 channels; for the 11/12-channel samples `--upa-mode=all` is right
for transcoding/stream output, while listening on speakers is best with `root` or `auto` (VLC otherwise
drops the extra channels). Channels are delivered in file order (discrete mic/bed channels); when the
selection has <= 9 channels VLC maps them onto its standard layout for that count.

## Build

Requirements: a C compiler, `make`, `pkg-config`, the VLC plugin SDK, and a built libunderpressure.

```sh
# Debian/Ubuntu
sudo apt-get install build-essential pkg-config libvlccore-dev vlc-bin vlc-plugin-base   # + libvlc-dev for the test harness
(cd ../.. && cargo build --release)    # produces target/release/libunderpressure.a
make                                                     # -> build/libupa_plugin.so  (-Wall -Wextra, 0 warnings)
make strip                                               # optional: 4.8 MB -> ~0.57 MB
```

Overrides: `make UPA_LIB=/path/libunderpressure.a UPA_INC=/path/include UPA_EXT_INC=../ffmpeg/include`.

libunderpressure is linked **statically** and every symbol except `vlc_entry*` is hidden
(`src/libupa_plugin.map`), so the plugin has no runtime dependency beyond libc and libvlccore.

**True segment-by-segment streaming.** The plugin links libunderpressure's native streaming ABI (`UPA_STREAMING_ABI 1`, libunderpressure 1.2.1)
(`upa_open_io`, `upa_segment_count/samples`, `upa_decode_segment`, declared in `underpressure.h`); caller
I/O is wired to VLC's `stream_t`, so local files, HTTP and any other seekable VLC access work the same way.
Opening reads only the header + index (~1.1–2.2 KB for the samples) and each segment reads only the byte
ranges of the selected branches of that one segment. No bridge is compiled, no temp file is ever written
(the plugin does not even import `mkstemp`/`unlink`). `cvlc -vv` logs the running byte count per decoded
segment (`upa demux debug: segment N decoded natively: X bytes read ...`). The old temp-WAV bridge
(`../ffmpeg/compat/upa_ext_shim.c`) is only needed against an older library without `UPA_STREAMING_ABI`: `make UPA_SHIM=../ffmpeg/compat/upa_ext_shim.c`.

### macOS

```sh
brew install pkg-config && brew install --cask vlc
# The VLC.app bundle has no SDK: point CFLAGS at a VLC 3.0.x source tree's include/ and link libvlccore:
make VLC_CFLAGS="-I$HOME/src/vlc-3.0/include -D__PLUGIN__ -D_FILE_OFFSET_BITS=64" \
     VLC_LIBS="-L/Applications/VLC.app/Contents/MacOS/lib -lvlccore" \
     LDFLAGS_ALL="-dynamiclib -undefined dynamic_lookup"
# Plugin file name on macOS: libupa_plugin.dylib
cp build/libupa_plugin.so /Applications/VLC.app/Contents/MacOS/plugins/libupa_plugin.dylib
```

### Windows (MSYS2 / mingw-w64)

```sh
# libunderpressure: cargo build --release --target x86_64-pc-windows-gnu
# VLC SDK: the "sdk" folder in the vlc-3.0.x-win64.7z release archive
make CC=x86_64-w64-mingw32-gcc VLC_CFLAGS="-I$VLC/sdk/include/vlc/plugins -D__PLUGIN__" \
     VLC_LIBS="-L$VLC/sdk/lib -lvlccore" UPA_LIB=.../x86_64-pc-windows-gnu/release/libunderpressure.a \
     LDFLAGS_ALL="-shared -static-libgcc -Wl,--version-script=src/libupa_plugin.map" \
     PLUGIN=build/libupa_plugin.dll
# then copy libupa_plugin.dll to "C:\Program Files\VideoLAN\VLC\plugins\demux\" (add -lws2_32 -luserenv -lbcrypt -lntdll for Rust std)
```
macOS and Windows recipes are provided but were not built on this Linux box.

## Install

```sh
sudo make install        # -> $(pkg-config --variable=pluginsdir vlc-plugin)/demux/ + refreshes the plugin cache
# or, without root:
make install-user        # -> ~/.local/lib/vlc/plugins/demux/
export VLC_PLUGIN_PATH=$HOME/.local/lib/vlc/plugins
```

(System install on Debian/Ubuntu: `/usr/lib/x86_64-linux-gnu/vlc/plugins/demux/`; then run
`/usr/lib/x86_64-linux-gnu/vlc/vlc-cache-gen /usr/lib/x86_64-linux-gnu/vlc/plugins`.)

## Use

```sh
VLC_PLUGIN_PATH=$PWD/build vlc --list | grep upa               # module registered
vlc song.upa                                                   # full bed
vlc --upa-mode=root song.upa                                   # instant Level 1 stereo root
vlc --upa-mode=auto hall_11ch.upa                              # root when VLC can't render all channels
vlc --upa-channels=bed orbit.upa                               # a preset stored in the file
cvlc --start-time=3.25 --stop-time=6 song.upa                  # seeking
cvlc -vv song.upa 2>&1 | grep "upa demux"                      # stream info log line
# lossless export through VLC (ES passthrough, no transcode):
cvlc --upa-mode=root song.upa --sout '#std{access=file,mux=raw,dst=root.s24le}' vlc://quit
# to WAV (via araw decode + transcode):
cvlc song.upa --sout '#transcode{acodec=s32l}:std{access=file,mux=wav,dst=out.wav}' vlc://quit
```

In the VLC GUI the options live in *Tools > Preferences > All > Input/Codecs > Demuxers > Under Pressure*.

## Tests

```sh
./test/run_tests.sh       # needs libvlc-dev, python3; T=/tmp/dir to choose the scratch dir
```

It snapshots libunderpressure (read-only) and checks: zero-warning `-Werror` build; `vlc --list`;
an in-process harness (`test/harness.c`: real libvlccore module loader + stream layer driving
Open/Demux/Control/Close) doing full decode, `DEMUX_SET_TIME`, `DEMUX_SET_POSITION` and a backward seek
for `all`/`root`/channel list/preset/`auto` on three files, each compared **bit-exactly** against
`upa decode` (`test/cmp_pcm.py`); `cvlc` stream output, bit-exact, incl. `--start-time/--stop-time`;
`cvlc` real playback through the audio output, byte-identical to VLC playing the reference WAV; and a
200-file mutation/truncation fuzz with no crashes.

Known VLC 3 behaviour: in stream-output mode (`--sout ... mux=raw/wav`) VLC holds back the last block
of an elementary stream at EOF (one ~40 ms block here; VLC's own wav demuxer loses 50 ms the same way),
so the tests allow one block of tail there. Playback and the in-process harness get every sample.

## Files

| Path | |
|---|---|
| `src/upa.c` | the demux module |
| `src/libupa_plugin.map` | export list (`vlc_entry*` only) |
| `Makefile` | build / install / test |
| `test/run_tests.sh` | end-to-end verification |
| `test/harness.c` | in-process libvlccore harness |
| `test/cmp_pcm.py`, `test/cmp_float_wav.py` | PCM comparators |
