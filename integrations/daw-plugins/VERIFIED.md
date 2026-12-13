# CLAP host harness run - Dec 12, 2026, v1.2.1 in-repo (Linux x86_64, gcc 14.2.0, CLAP 1.2.11)

Run from inside the libunderpressure repo (branch v1.1-tuning, based on ff98d5f, all components aligned to 1.2.1) with integrations/ and sdk/ in-tree.
Built: cd sdk && cargo build --release -p underpressure-sdk-c (libunderpressure = { path = ".." }), then
make -C integrations/daw-plugins CFLAGS="-O2 -Werror" -> 0 compiler warnings (-std=c11 -Wall -Wextra -Wpedantic -Werror); UnderPressurePlayer.clap 6.9 MB unstripped.
Command: make test = build/clap_host_test build/UnderPressurePlayer.clap ../../docs/samples/spatial_orbit_demo.upa ../../docs/samples/wtc_studio_11ch_24_96.upa
Samples: --level default encodes (codec profile 0x02) (spatial_orbit_demo.upa 4.02 MB, wtc_studio_11ch_24_96.upa 8.35 MB).

v1.1 engine fix (core/upa_daw_engine.c): v1.1 default segments are heavier to decode than v0.x, and a seek landing near the
end of a segment left only a short tail in the ring, so the next segment could underrun. The reader thread now also
pre-decodes the next segment after a late seek (staging buffer sized for 2 segments), so playback never underruns.
Effect visible below: wtc (96 kHz / 11 ch) re-lock after seek is ~148-151 ms, orbit (48 kHz / 12 ch) ~35-37 ms; every
non-silent block stays bit-exact, and 0 heap allocations happen on the audio thread.

process() calls are paced in real time (one block per block period). "bit-exact" = every float of every non-silent
block equals the reference decode (upa_stream_decode_segment_f32) at the host transport position. "re-lock" = silent blocks
while a mode switch or seek was serviced. Phase C blocks after the -6.02 dB gain change are checked as out == ref * 0.5 (max error 0).
Occasional max process() spikes (up to ~0.6 ms) were seen on this shared, non-RT-scheduled box; averages are 1.3-6.2 us.

```
loaded build/UnderPressurePlayer.clap: CLAP 1.2.11, plugin "Under Pressure Player" (com.underpressure.player) v1.2.1

== ../../docs/samples/spatial_orbit_demo.upa: 12 ch, 48000 Hz, 12.00 s (reference: 2-ch root, 12-ch bed)
   ports: "Main (L1 root / bed L-R)" 2 ch, "Bed (all channels)" 16 ch; 28 params (e.g. "Object 1 Azimuth" / "Level 3 Spatial/Object 1 Bell arpeggio"); latency 0 samples
-- block  64 (1.333 ms @ 48000 Hz) --
   A root (main port)   blocks  1125  bit-exact  1125/1125   re-lock  0 blk (0.0 ms)  nonzero   143995  process() avg    1.8 us max   11.7 us
   B mode->All (bed)    blocks  1125  bit-exact  1094/1094   re-lock 31 blk (41.3 ms)  nonzero   835387  process() avg    2.2 us max    9.3 us
   C seek+gain (bed)    blocks   750  bit-exact    20/20     re-lock 28 blk (37.3 ms)  nonzero   549693  process() avg    2.0 us max   11.2 us
   gain -6.02 dB: max |out - ref*0.500000| = 0 over 538368 samples; audio-thread heap allocs: 0; host position 8.441 s (seek target 7.4408 s)
   read-only param events 3495; Object 1 az/el/dist now = -163.2 / 17.8 / 1.00
-- block 128 (2.667 ms @ 48000 Hz) --
   A root (main port)   blocks   562  bit-exact   562/562    re-lock  0 blk (0.0 ms)  nonzero   143867  process() avg    3.1 us max   27.4 us
   B mode->All (bed)    blocks   562  bit-exact   548/548    re-lock 14 blk (37.3 ms)  nonzero   836923  process() avg    3.3 us max    9.5 us
   C seek+gain (bed)    blocks   375  bit-exact    20/20     re-lock 13 blk (34.7 ms)  nonzero   551229  process() avg    3.7 us max   13.5 us
   gain -6.02 dB: max |out - ref*0.500000| = 0 over 523776 samples; audio-thread heap allocs: 0; host position 8.441 s (seek target 7.4408 s)
   read-only param events 3489; Object 1 az/el/dist now = -163.2 / 17.8 / 1.00
-- block 256 (5.333 ms @ 48000 Hz) --
   A root (main port)   blocks   281  bit-exact   281/281    re-lock  0 blk (0.0 ms)  nonzero   143867  process() avg    5.2 us max   15.5 us
   B mode->All (bed)    blocks   281  bit-exact   274/274    re-lock  7 blk (37.3 ms)  nonzero   836923  process() avg    5.8 us max   25.1 us
   C seek+gain (bed)    blocks   187  bit-exact    20/20     re-lock  7 blk (37.3 ms)  nonzero   548157  process() avg    6.1 us max   17.1 us
   gain -6.02 dB: max |out - ref*0.500000| = 0 over 488448 samples; audio-thread heap allocs: 0; host position 8.438 s (seek target 7.4408 s)
   read-only param events 3481; Object 1 az/el/dist now = -162.9 / 17.8 / 1.00
   state round trip: OK (62 bytes; mode 1, gain -6.02 dB, file reloaded)

== ../../docs/samples/wtc_studio_11ch_24_96.upa: 11 ch, 96000 Hz, 9.50 s (reference: 2-ch root, 11-ch bed)
   ports: "Main (L1 root / bed L-R)" 2 ch, "Bed (all channels)" 16 ch; 28 params (e.g. "Object 1 Azimuth" / "Level 3 Spatial/Object 1"); latency 0 samples
-- block  64 (0.667 ms @ 96000 Hz) --
   A root (main port)   blocks  2250  bit-exact  2250/2250   re-lock  0 blk (0.0 ms)  nonzero   287985  process() avg    1.5 us max    9.5 us
   B mode->All (bed)    blocks  2250  bit-exact  2119/2119   re-lock 131 blk (87.3 ms)  nonzero  1491771  process() avg    1.6 us max    9.0 us
   C seek+gain (bed)    blocks  1500  bit-exact    20/20     re-lock 229 blk (152.7 ms)  nonzero   894784  process() avg    1.6 us max  340.3 us
   gain -6.02 dB: max |out - ref*0.500000| = 0 over 880000 samples; audio-thread heap allocs: 0; host position 6.890 s (seek target 5.8904 s)
   read-only param events 388; Object 1 az/el/dist now = 0.0 / 0.0 / 1.00
-- block 128 (1.333 ms @ 96000 Hz) --
   A root (main port)   blocks  1125  bit-exact  1125/1125   re-lock  0 blk (0.0 ms)  nonzero   287985  process() avg    2.3 us max   16.4 us
   B mode->All (bed)    blocks  1125  bit-exact  1062/1062   re-lock 63 blk (84.0 ms)  nonzero  1495291  process() avg    3.0 us max  828.5 us
   C seek+gain (bed)    blocks   750  bit-exact    20/20     re-lock 111 blk (148.0 ms)  nonzero   899712  process() avg    2.3 us max   10.3 us
   gain -6.02 dB: max |out - ref*0.500000| = 0 over 870144 samples; audio-thread heap allocs: 0; host position 6.890 s (seek target 5.8904 s)
   read-only param events 375; Object 1 az/el/dist now = 0.0 / 0.0 / 1.00
-- block 256 (2.667 ms @ 96000 Hz) --
   A root (main port)   blocks   562  bit-exact   562/562    re-lock  0 blk (0.0 ms)  nonzero   287729  process() avg    4.6 us max   15.5 us
   B mode->All (bed)    blocks   562  bit-exact   533/533    re-lock 29 blk (77.3 ms)  nonzero  1500923  process() avg    7.8 us max 1084.0 us
   C seek+gain (bed)    blocks   375  bit-exact    20/20     re-lock 87 blk (232.0 ms)  nonzero   811008  process() avg    4.2 us max   41.7 us
   gain -6.02 dB: max |out - ref*0.500000| = 0 over 751872 samples; audio-thread heap allocs: 0; host position 6.890 s (seek target 5.8904 s)
   read-only param events 375; Object 1 az/el/dist now = 0.0 / 0.0 / 1.00
   state round trip: OK (65 bytes; mode 1, gain -6.02 dB, file reloaded)

ALL CLAP HOST TESTS PASSED (0 failure(s))
```

## v1.2.1 stepped starts + multi-threaded seek (Dec 12, 2026, Linux, 8 cores)

make test ran the existing phases A-C in strict mode (Stepped Start off), all bit-exact, 0 audio-thread allocations. It also ran the new stepped-start test (All mode, block 128, real-time paced) on both demo files:

| File | Seek first audio, strict | Seek first audio, stepped | Full L2 bit-exact from (stepped) | Click-free | Audio-thread allocs |
|---|---|---|---|---|---|
| wtc_studio_11ch_24_96.upa (96 kHz) | 37.3 ms | **22.7 ms** | 81.3 ms (start: 80.0 ms) | yes (max step <= ref bound) | 0 |
| spatial_orbit_demo.upa (48 kHz) | 18.7 ms | **8.0 ms** | 66.7 ms (start: 53.3 ms) | yes | 0 |

Checks:
- Before promotion, the output is the Level 1 root, bit-exact.
- The crossfade lasts 12-13 blocks at 96 kHz and 6-7 at 48 kHz (15 ms).
- After promotion, every block is bit-exact against the full Level 2 reference.
- In strict mode, every block is full Level 2, bit-exact from the first sample.
- The start case shows 0 ms because load pre-buffers before the first process() call.
