# FFmpeg wiring (PATCH_NOTES)

`ffmpeg-integration.patch` is a real unified diff against **FFmpeg 7.1** (release tarball). It was verified to apply with
`patch -p1` to pristine files and the resulting tree was configured and built (see README, "Verification").
Apply: `cd ffmpeg-7.1 && patch -p1 < /path/to/ffmpeg-integration.patch`

New files (added by the patch): `libavformat/upadec.c`, `libavcodec/libunderpressuredec.c`.

| File | Change |
|---|---|
| `configure` | help line `--enable-libunderpressure`; `libunderpressure` added to `EXTERNAL_LIBRARY_LIST`; `libunderpressure_decoder_deps="libunderpressure"`; detection `require_pkg_config libunderpressure "underpressure >= 1.2.1" underpressure_ext.h upa_dec_open` |
| `libavformat/Makefile` | `OBJS-$(CONFIG_UPA_DEMUXER) += upadec.o` |
| `libavformat/allformats.c` | `extern const FFInputFormat ff_upa_demuxer;` |
| `libavcodec/Makefile` | `OBJS-$(CONFIG_LIBUNDERPRESSURE_DECODER) += libunderpressuredec.o` |
| `libavcodec/allcodecs.c` | `extern const FFCodec ff_libunderpressure_decoder;` (external-library section, after libuavs3d) |
| `libavcodec/codec_id.h` | `AV_CODEC_ID_UNDERPRESSURE` appended after `AV_CODEC_ID_LC3` (end of audio list, so no existing ID moves) |
| `libavcodec/codec_desc.c` | descriptor: name `underpressure`, "Under Pressure (UPA) lossless tree audio", `INTRA_ONLY \| LOSSLESS` |

## Not in the patch (needed before an upstream submission)
* `libavcodec/version.h` minor bump + `doc/APIchanges` entry for the new codec ID (maintainers usually ask for this in the patch itself).
* `Changelog`, `doc/general_contents.texi` ("External libraries" list), `doc/demuxers.texi` (document `upa_mode`, `upa_output`, `upa_channels`, `upa_preset`), `doc/decoders.texi`.
* FATE: `tests/fate/audio.mak` (+ `tests/ref/fate/upa-*`) - see README.
* `libavformat/mov.c`/`isom` etc. are **not** touched: no container tag is assigned, `.upa` is its own container.

## Static-library note
Because libunderpressure is a Rust `staticlib`, `underpressure.pc` carries `Libs.private: -lpthread -ldl -lm`; configure with
`--pkg-config-flags=--static` when linking statically (as FFmpeg does for most Rust-built libs).

## Design choices worth a reviewer's attention
* **Two exposures of the same container.** `upa_output=packet` (compressed "UPK1" packets + header as extradata -> `libunderpressure` decoder) is the upstream-shaped design: the demuxer is pure container code with **no external-library dependency**. `upa_output=pcm` lets the demuxer decode through libunderpressure so stock players work with only the demuxer; it is the default **until** the packet-decoder ABI (`upa_dec_*`, now native in libunderpressure 1.2.1) is adopted, and should flip to `packet` then.
* **Selective reads.** `upa_mode=stereo_root` (or `upa_channels`/`upa_preset`) makes the demuxer read only the needed branch byte ranges of each 1-s segment (the Level 1 root is typically ~18-31 % of the file, depending on channel count and inter-channel correlation) - the same rule libunderpressure uses (`need[0] = root selected || (root_pred && any channel selected)`).
* **Seeking** is segment granular (1 s, every packet is a keyframe); `AVSEEK_FLAG_BACKWARD` selects the containing segment, otherwise the next boundary.
